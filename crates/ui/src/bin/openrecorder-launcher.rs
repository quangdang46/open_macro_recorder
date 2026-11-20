//! `openrecorder-launcher` — the Hotkey Macro Launcher executable, port of
//! reference-design `MacroLauncher.WinForms/Program.cs` + `MainForm.cs`.
//!
//! Startup flow (mirrors the C# order):
//!
//! 1. `LauncherRuntime::new()` — `LauncherStore::load()`
//!    (`launcher.json`) + platform backend + playback host, exactly like
//!    `Program.Main`'s `Settings.Load()` + `PlatformHost.Register()`.
//! 2. Single-instance mutex (`{41758B52-...}` -> `InstanceKind::Launcher`
//!    lock file). A second instance forwards `ShowMe` and exits 0 — the
//!    `WM_SHOWME2` broadcast equivalent.
//! 3. `register_all()` — `MainForm_Load`'s `RegisterAllHotkeys`.
//! 4. Tray icon (`NotifyIcon` port, `tray.rs`) + `LauncherWindow` Slint
//!    shell. `StartLauncherMinimized && arg[0] != "nominimize"` starts
//!    hidden with only the tray icon visible (`MainForm_Load`/`Shown`).
//! 5. Event loop. Window close -> `SaveHotkeysToRegistry` + exit
//!    (`MainForm_FormClosing` does NOT cancel the close — verified: the
//!    C# X button quits the app, only "Minimize to tray" hides).
//!
//! Threading: tray-icon events are polled on the UI thread via a
//! `slint::Timer` tick; `LauncherRuntime` show/exit handlers (fired by
//! the instance-server thread or tray thread) marshal through an
//! `mpsc` channel drained by the same tick.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::time::Duration;

use openrecorder_engine::single_instance::AcquireError;
use openrecorder_ui::launcher::{entry_order_for_sort, next_sort, HotkeyEntry, MAX_HOTKEYS};
use openrecorder_ui::launcher_dialogs::{
    self, commit_edit, commit_settings, settings_draft_from_form,
};
use openrecorder_ui::launcher_runtime::LauncherRuntime;
use openrecorder_ui::strips::{self, PlaybackStripState};
#[cfg(any(windows, target_os = "macos"))]
use openrecorder_ui::tray::TrayEvent;
use openrecorder_ui::{LauncherEditHotkeyForm, LauncherRow, LauncherSettingsForm, LauncherWindow};
use slint::{ComponentHandle, ModelRc, VecModel};

/// Shell tick — drains tray events, runtime show/exit requests and
/// playing-state changes (same cadence as `main.rs`'s `SHELL_TICK`).
const TICK: Duration = Duration::from_millis(50);

/// Commands marshalled onto the UI thread from `LauncherRuntime`'s
/// show/exit handlers (which may fire on the instance-server thread).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LauncherCmd {
    ShowWindow,
    Exit,
}

/// The platform tray slot contents. `LauncherTray` is `!Send` and only
/// exists on Windows/macOS (see `tray.rs`); elsewhere the slot is a
/// unit type so the same code compiles everywhere.
#[cfg(any(windows, target_os = "macos"))]
type PlatformTray = Option<openrecorder_ui::tray::LauncherTray>;
#[cfg(not(any(windows, target_os = "macos")))]
type PlatformTray = Option<()>;

/// Shared tray handle (`Rc` because `TrayIcon` is `!Send` and every
/// consumer runs on the UI thread).
type TraySlot = Rc<RefCell<PlatformTray>>;

/// UI-side state that isn't the Slint component itself: the runtime,
/// the view permutation (sort), multi-selection and change detection.
/// All UI-thread only (`Rc<RefCell>`), like `main.rs`'s `AppState`.
struct LauncherState {
    runtime: LauncherRuntime,
    /// `view_order[row]` = entry index shown at that row. Identity until
    /// the first `sort-requested` (C# `ListViewSorter.Order` starts
    /// `None`).
    view_order: Vec<usize>,
    /// Sorted state for `entry_order_for_sort`.
    sort_col: i32,
    sort_asc: bool,
    /// Selected ENTRY indices (not row indices — survives re-sort).
    selection: BTreeSet<usize>,
    /// Shift-range anchor (entry index), C# `ListView` anchor item.
    anchor: Option<usize>,
    /// Store indices whose `MacroHotkey` survived `btnDelete_Click` but
    /// whose `ListViewItem` was removed — the sorted-delete orphan.
    /// C# `HotkeyCollection.RemoveAt(val.Index)` removes the store entry
    /// at the VIEW position while `Items.Remove(val)` removes the row;
    /// under an active sort those differ, so the entry at the row's
    /// index stays in the collection (still holding OS registration)
    /// with NO ListViewItem — invisible until process restart. These
    /// indices are skipped by `refresh_rows` appends and re-sorts so
    /// the orphan stays hidden for the session, like C#.
    hidden: BTreeSet<usize>,
    /// Last seen `(entries.len(), playing_index)` for tick diffing.
    last_signature: (usize, Option<usize>),
    /// `PlaybackStripState` last pushed to the strip (C# `PlaybackForm`
    /// fields — updated from engine events each tick).
    playback_state: PlaybackStripState,
    /// Whether the strip window is currently shown.
    playback_strip_shown: bool,
    /// `is_playing` edge detector — `PlaybackForm.NotifyStarted` runs
    /// once per `Replay()` (form ctor), NOT on every
    /// `playback_strip_visible` false→true transition (pause under
    /// `HidePlayWnd` would otherwise re-fire it and reset the strip).
    playback_was_playing: bool,
    /// C# `ShowDialog` modality: while an edit/settings dialog is up the
    /// owner window cannot be clicked — no New/Delete/Play/Edit/sort/
    /// checkbox/selection until it closes.
    dialog_open: bool,
    /// ListView incremental-search buffer + last keystroke time.
    type_buf: String,
    type_at: std::time::Instant,
}

impl LauncherState {
    fn new(runtime: LauncherRuntime) -> Self {
        let len = runtime.entries().len();
        let playing = runtime.playing_index();
        Self {
            runtime,
            view_order: (0..len).collect(),
            sort_col: -1,
            sort_asc: true,
            dialog_open: false,
            selection: BTreeSet::new(),
            anchor: None,
            hidden: BTreeSet::new(),
            last_signature: (len, playing),
            playback_state: PlaybackStripState {
                visible: false,
                ..PlaybackStripState::default()
            },
            playback_strip_shown: false,
            playback_was_playing: false,
            type_buf: String::new(),
            type_at: std::time::Instant::now() - std::time::Duration::from_secs(60),
        }
    }

    /// Recompute `view_order` from the current sort state and rebuild
    /// the `rows` model (`AddHotkeyToListView` + `ListView.Sort`).
    fn refresh_rows(&mut self, window: &LauncherWindow) {
        let entries = self.runtime.entries();
        // C# `ListView.Sort()` runs ONLY inside `ColumnClick` — the view
        // order is sticky afterwards: `Items.Add` appends at the end
        // even under an active sort and edits update rows in place.
        // `view_order` therefore persists; shrink remaps happen at the
        // delete site and unseen store indices append here — EXCEPT
        // `hidden` orphans, which have a store entry but no ListViewItem
        // (C# leaves them invisible until restart).
        let n = entries.len();
        self.view_order.retain(|&i| i < n);
        self.hidden.retain(|&i| i < n);
        for i in 0..n {
            if !self.view_order.contains(&i) && !self.hidden.contains(&i) {
                self.view_order.push(i);
            }
        }
        let playing = self.runtime.playing_index();
        let rows: Vec<LauncherRow> = self
            .view_order
            .iter()
            .map(|&idx| {
                let e = &entries[idx];
                LauncherRow {
                    hotkey: e.hotkey_display().into(),
                    macro_path: e.path.as_str().into(),
                    enabled: e.enabled,
                    selected: self.selection.contains(&idx),
                    playing: playing == Some(idx),
                }
            })
            .collect();
        window.set_rows(ModelRc::new(VecModel::from(rows)));
        self.last_signature = (entries.len(), playing);
    }

    /// Whether the tick should rebuild rows (entry count or playing row
    /// changed since the last refresh).
    fn needs_refresh(&self) -> bool {
        (self.runtime.entries().len(), self.runtime.playing_index()) != self.last_signature
    }
}

fn main() -> ExitCode {
    // Same `Program.Main` catch-all as the recorder, covering the whole
    // body: prologue panics (runtime init, instance lock, window/tray
    // construction) get ExceptionForm treatment too, not just
    // `run_event_loop` panics.
    openrecorder_ui::dialog_shell::install_panic_hook();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(main_inner));
    match result {
        Ok(code) => code,
        Err(payload) => {
            let text = openrecorder_ui::dialog_shell::panic_text(&payload);
            eprintln!("{text}");
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                openrecorder_ui::dialog_shell::show_exception_dialog(&text);
            }));
            ExitCode::SUCCESS
        }
    }
}

fn main_inner() -> ExitCode {
    // Snapshot the OS dark-mode flag before any appearance override —
    // caption chrome follows the system appearance.
    openrecorder_ui::strips::init_chrome_dark();

    // `Program.Main`: only `nominimize` is meaningful (checked as
    // `GetCommandLineArgs()[1]` in C# — first real arg here).
    let args: Vec<String> = openrecorder_app::cli::env_args_lossy().skip(1).collect();

    let runtime = LauncherRuntime::new();

    // Named mutex -> SingleInstanceGuard; second instance broadcasts
    // ShowMe (WM_SHOWME2) and exits 0.
    match LauncherRuntime::try_acquire_instance() {
        Ok(guard) => {
            // Held for the process lifetime — dropping releases the lock.
            let _guard = guard;
            run_launcher(runtime, args)
        }
        Err(AcquireError::AlreadyRunning) => {
            if let Err(e) = LauncherRuntime::forward_show_me() {
                eprintln!("openrecorder-launcher: cannot reach the running instance: {e}");
            }
            ExitCode::SUCCESS
        }
        Err(AcquireError::Io(e)) => {
            // Same degraded-mode choice as the recorder's main.rs: an
            // FS-level lock failure must not silently duplicate a
            // running launcher — try forwarding first, run unguarded
            // only when no instance server answers.
            eprintln!("openrecorder-launcher: instance lock unavailable ({e}); trying forward");
            if LauncherRuntime::forward_show_me().is_ok() {
                return ExitCode::SUCCESS;
            }
            run_launcher(runtime, args)
        }
    }
}

/// Panic boundary for Slint callback/timer bodies: a panic unwinding
/// through the i-slint trampoline would abort the process, so every
/// `on_*`/tick body runs inside [`guard_ui_action`] /
/// [`guard_ui_callback`] and surfaces the payload via the ExceptionForm
/// (same contract as the recorder's `main.rs` helpers). `None` lets
/// value-returning callbacks fall back to a caller-chosen default.
fn guard_ui_callback<T>(f: impl FnOnce() -> T) -> Option<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(v) => Some(v),
        Err(e) => {
            // The ExceptionForm path is itself panic-capable — a second
            // fault must not unwind through the trampoline either.
            let text = openrecorder_ui::dialog_shell::panic_text(&*e);
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                openrecorder_ui::dialog_shell::show_exception_dialog_in_loop(&text);
            }));
            None
        }
    }
}

/// Unit-returning variant — keeps the `Option` out of callback tails.
fn guard_ui_action(f: impl FnOnce()) {
    let _ = guard_ui_callback(f);
}

fn run_launcher(runtime: LauncherRuntime, args: Vec<String>) -> ExitCode {
    // `StartMinimized && arg[1] != "nominimize"` — computed before the
    // tray icon exists so `NotifyIcon.Visible` starts hidden instead of
    // flashing visible until the post-window `set_visible` below.
    let minimized = runtime.starts_minimized(&args);

    // Bare binaries get the generic executable icon in the Dock /
    // Cmd-Tab — the C# launcher shows its own `MainForm.ico`.
    #[cfg(target_os = "macos")]
    set_dock_icon();

    // macOS TCC prompts — the launcher needs the same grants as the
    // recorder (global hotkeys + playback injection are CGEventTap work).
    #[cfg(target_os = "macos")]
    {
        use openrecorder_engine::backends::macos::permissions;
        permissions::request_accessibility();
        permissions::request_input_monitoring();
        permissions::request_screen_recording();
    }

    // `InstanceServer` — the WM_SHOWME2 receiver; routes to
    // `request_show`, which our handler marshals onto the UI thread.
    let _server = match LauncherRuntime::bind_instance_server(&runtime) {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("openrecorder-launcher: instance server unavailable: {e}");
            None
        }
    };

    // `MainForm_Load`: RegisterAllHotkeys.
    runtime.register_all();

    // `MainForm_Resize` hides the window on minimise — and tray-mode
    // means *every* Slint window can be hidden, which would drop
    // Slint's keepalive count to zero and quit the event loop (same
    // bug class as the recorder's record/play swap). The invisible
    // anchor holds one keepalive for the app's lifetime; real exit
    // still goes through `quit_event_loop`/`on_close_requested`.
    let _anchor = strips::spawn_keepalive_anchor();

    let window = match LauncherWindow::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("openrecorder-launcher: cannot create launcher window: {e}");
            return ExitCode::FAILURE;
        }
    };
    window.set_chrome_dark(openrecorder_ui::strips::chrome_dark());

    // `.mcr` parse failure inside `Replay` -> C# `Program.Main` catch ->
    // modal `ExceptionForm` -> process exit. Replay can fire on the
    // hotkey input thread, so marshal the dialog onto the UI loop; its
    // close handler quits the event loop like the recorder path.
    {
        let weak = window.as_weak();
        runtime.set_on_fatal(move |text| {
            if weak.upgrade().is_none() {
                return;
            }
            let _ = slint::invoke_from_event_loop(move || {
                // In-loop variant — the nested `run_event_loop` inside
                // `show_exception_dialog` would panic on the already
                // running loop. The dialog builder is itself
                // panic-capable, so this is the last unguarded
                // event-loop closure — wrap it like every other site.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    openrecorder_ui::dialog_shell::show_exception_dialog_in_loop(&text);
                }));
            });
        });
    }
    // `FormStartPosition.CenterParent` anchor for the launcher dialogs
    // (EditHotkeyForm/SettingsForm) — same mechanism the recorder uses.
    openrecorder_ui::dialog_shell::set_launcher_dialog_parent(&window);

    // Custom WinForms caption on the launcher window itself: register
    // its NSWindow for the AppKit monitor (drag/close/edge-resize) and
    // install the monitor — this bin has no recorder main window, so
    // every chrome event takes the registered-dialog path.
    #[cfg(target_os = "macos")]
    {
        strips::install_custom_caption_window(&window);
        openrecorder_ui::chrome_monitor::install_caption_monitor(None);
    }

    // Caption min/max (C# MainForm keeps all three buttons): the
    // monitor only consumes close + drag; min/max reach these Slint
    // callbacks on every platform.
    {
        let weak_cap = window.as_weak();
        window.on_minimize(move || {
            guard_ui_action(|| {
                if let Some(w) = weak_cap.upgrade() {
                    w.window().set_minimized(true);
                }
            });
        });
    }
    {
        let weak_cap = window.as_weak();
        window.on_maximize_toggle(move || {
            guard_ui_action(|| {
                if let Some(w) = weak_cap.upgrade() {
                    let maximized =
                        strips::toggle_window_maximize(w.window(), w.get_window_maximized());
                    w.set_window_maximized(maximized);
                }
            });
        });
    }

    // ---- tray icon (NotifyIcon port) ---------------------------------------
    // `TrayIcon` is `!Send`: created and polled on this UI thread only.
    #[cfg(any(windows, target_os = "macos"))]
    let tray_inner: PlatformTray = match openrecorder_ui::tray::LauncherTray::new() {
        Ok(t) => {
            // `MainForm_Resize` compatibility applied at construction: the
            // NotifyIcon starts `Visible = minimized` — no visible flash.
            t.set_visible(minimized);
            Some(t)
        }
        Err(e) => {
            eprintln!("openrecorder-launcher: tray icon unavailable: {e}");
            None
        }
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let tray_inner: PlatformTray = None;
    let tray: TraySlot = Rc::new(RefCell::new(tray_inner));

    // ---- runtime show/exit handlers -> UI thread ---------------------------
    let (cmd_tx, cmd_rx) = channel::<LauncherCmd>();
    runtime.set_show_handler({
        let tx = cmd_tx.clone();
        move || {
            let _ = tx.send(LauncherCmd::ShowWindow);
        }
    });
    runtime.set_exit_handler({
        let tx = cmd_tx.clone();
        move || {
            let _ = tx.send(LauncherCmd::Exit);
        }
    });

    let state = Rc::new(RefCell::new(LauncherState::new(runtime)));

    // ---- playback strip (PlaybackForm port) -------------------------------
    // The launcher's `Replay` shows the same borderless top-most strip the
    // recorder uses; engine events are marshalled onto the tick below.
    let playback_strip = match openrecorder_ui::PlaybackStrip::new() {
        Ok(strip) => {
            let s = state.borrow().runtime.engine_settings();
            let (pause_tip, stop_tip) = strips::playback_button_tips(&s);
            strip.set_pause_tip(pause_tip.into());
            strip.set_stop_tip(stop_tip.into());
            {
                let runtime = state.borrow().runtime.clone();
                strip.on_pause_resume(move || guard_ui_action(|| runtime.play_pause_toggle()));
            }
            {
                let runtime = state.borrow().runtime.clone();
                strip.on_stop(move || guard_ui_action(|| runtime.play_stop()));
            }
            {
                let runtime = state.borrow().runtime.clone();
                strip.on_close_strip(move || guard_ui_action(|| runtime.playback_strip_close()));
            }
            strips::install_strip_chrome(&strip);
            let _ = strip.hide();
            Some(strip)
        }
        Err(e) => {
            eprintln!("openrecorder-launcher: cannot create playback strip: {e}");
            None
        }
    };
    let playback_strip_weak = playback_strip.as_ref().map(|s| s.as_weak());

    // ---- shared actions ------------------------------------------------------
    fn show_window(window: &LauncherWindow, tray: &TraySlot, pulse_topmost: bool) {
        // `ShowMe`/`showHotkey..._Click`/`notifyIcon1_DoubleClick`:
        // Show() + WindowState.Normal + NotifyIcon.Visible=false.
        let _ = tray; // unused where no tray backend exists
        window.set_hidden(false);
        // C# `ShowMe` sets `WindowState = FormWindowState.Normal`
        // unconditionally — clear any minimized state a ShowMe/tray
        // event could land in during the OS-minimize tick gap.
        window.window().set_minimized(false);
        let _ = window.show();
        // C# lstHotKeys (TabIndex 1) is the default-focused control —
        // arrows/Space/type-ahead work before the first click.
        window.invoke_focus_list();
        // Only `ShowMe` pulses `TopMost` in C# (`TopMost = true` then
        // restore — a z-order flicker that never activates or steals
        // key status) — the tray double-click and menu-item paths do a
        // plain Show() and must not raise the window above other
        // topmost windows.
        if pulse_topmost {
            let _ = strips::pulse_topmost(window.window());
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            if let Some(t) = tray.borrow().as_ref() {
                t.set_visible(false);
            }
        }
    }

    fn exit_app(state: &Rc<RefCell<LauncherState>>) {
        // `exitToolStripMenuItem_Click` -> Application.Exit ->
        // MainForm_FormClosing -> SaveHotkeysToRegistry. Application.Exit
        // also closes PlaybackForm, whose FormClosing runs `_engine.Stop()`
        // (restores the cursor, releases modifier KeyUps, stops the mouse
        // pause poll) before unregistering the playback hotkeys — stop
        // the engine first, same ordering as `playback_strip_close`.
        let runtime = state.borrow().runtime.clone();
        runtime.playback_strip_close();
        if let Err(e) = runtime.save() {
            eprintln!("openrecorder-launcher: cannot save hotkeys: {e}");
        }
        let _ = slint::quit_event_loop();
    }

    // `MainForm_FormClosing`: the C# close does NOT cancel — the app
    // exits (only "Minimize to tray" hides). Application.Exit closes
    // PlaybackForm too, so `_engine.Stop()` runs here as well before
    // SaveHotkeysToRegistry + quit.
    {
        let runtime = state.borrow().runtime.clone();
        window.window().on_close_requested(move || {
            guard_ui_callback(|| {
                runtime.playback_strip_close();
                if let Err(e) = runtime.save() {
                    eprintln!("openrecorder-launcher: cannot save hotkeys: {e}");
                }
                let _ = slint::quit_event_loop();
                slint::CloseRequestResponse::HideWindow
            })
            // A panic keeps the window up rather than losing the close.
            .unwrap_or(slint::CloseRequestResponse::KeepWindowShown)
        });
    }

    // ---- toolbar callbacks ---------------------------------------------------
    {
        let weak = window.as_weak();
        #[cfg(any(windows, target_os = "macos"))]
        let tray = Rc::clone(&tray);
        window.on_minimize_to_tray(move || {
            // btnMin_Click -> WindowState.Minimized -> MainForm_Resize:
            // Hide() + _notifyIcon1.Visible = true. (The .slint side
            // already set `hidden = true`.)
            guard_ui_action(|| {
                let Some(win) = weak.upgrade() else { return };
                let _ = win.hide();
                #[cfg(any(windows, target_os = "macos"))]
                {
                    if let Some(t) = tray.borrow().as_ref() {
                        t.set_visible(true);
                    }
                }
            });
        });
    }
    {
        let weak = window.as_weak();
        let tray = Rc::clone(&tray);
        window.on_show_requested(move || {
            guard_ui_action(|| {
                if let Some(win) = weak.upgrade() {
                    // Tray-layer restore — C# tray paths do a plain
                    // Show(), no TopMost pulse.
                    show_window(&win, &tray, false);
                }
            });
        });
    }
    {
        let state = Rc::clone(&state);
        window.on_exit_requested(move || guard_ui_action(|| exit_app(&state)));
    }

    // ---- list callbacks -------------------------------------------------------
    {
        let weak = window.as_weak();
        let state = Rc::clone(&state);
        window.on_new_hotkey(move || {
            guard_ui_action(|| {
                let Some(win) = weak.upgrade() else { return };
                if state.borrow().dialog_open {
                    return;
                }
                let index = {
                    let st = state.borrow_mut();
                    // btnNew_Click -> MacroHotkeyCollection.Add + OpenForEditing.
                    st.runtime.add_entry(HotkeyEntry::default())
                };
                match index {
                    Some(index) => {
                        state.borrow_mut().refresh_rows(&win);
                        // `btnNew_Click`: a non-OK `OpenForEditing` removes the
                        // just-added entry — `open_edit_dialog` handles it via
                        // `is_new`.
                        open_edit_dialog(&state, index, true, win.as_weak());
                    }
                    None => {
                        eprintln!("openrecorder-launcher: hotkey limit ({MAX_HOTKEYS}) reached")
                    }
                }
            });
        });
    }
    {
        let weak = window.as_weak();
        let state = Rc::clone(&state);
        window.on_delete_request(move || {
            guard_ui_action(|| {
                let Some(win) = weak.upgrade() else { return };
                if state.borrow().dialog_open {
                    return;
                }
                delete_selected(&state, &win);
            });
        });
    }
    {
        let state = Rc::clone(&state);
        window.on_play_request(move || {
            guard_ui_action(|| {
                // btnPlay_Click -> SelectedItems[0].Replay — first selected
                // row in VIEW order.
                let st = state.borrow();
                if st.dialog_open {
                    return;
                }
                let Some(&entry_idx) = st.view_order.iter().find(|idx| st.selection.contains(idx))
                else {
                    return;
                };
                st.runtime.replay_index(entry_idx);
            });
        });
    }
    {
        let state = Rc::clone(&state);
        window.on_settings_request(move || {
            guard_ui_action(|| {
                if !state.borrow().dialog_open {
                    open_settings_dialog(&state);
                }
            });
        });
    }
    {
        let weak = window.as_weak();
        let state = Rc::clone(&state);
        window.on_selection_changed(move |row, ctrl, shift| {
            guard_ui_action(|| {
                let Some(win) = weak.upgrade() else { return };
                if state.borrow().dialog_open {
                    return;
                }
                selection_changed(&state, &win, row, ctrl, shift);
            });
        });
    }
    {
        let weak = window.as_weak();
        let state = Rc::clone(&state);
        window.on_row_toggled(move |row, enabled| {
            guard_ui_action(|| {
                let Some(win) = weak.upgrade() else { return };
                let mut st = state.borrow_mut();
                if st.dialog_open {
                    return;
                }
                if let Some(&idx) = st.view_order.get(row.max(0) as usize) {
                    st.runtime.set_enabled(idx, enabled);
                    // C# lstHotKeys_ItemChecked repaints the row via
                    // FormatListItem — refresh so the tick/enabled state
                    // shows without waiting for an unrelated refresh.
                    st.refresh_rows(&win);
                }
            });
        });
    }
    {
        let state = Rc::clone(&state);
        let weak_win = window.as_weak();
        window.on_edit_requested(move |_row| {
            guard_ui_action(|| {
                let st = state.borrow();
                if st.dialog_open {
                    return;
                }
                // `lstHotKeys_DoubleClick` opens `SelectedItems[0]` — the
                // first selected item in VIEW order, not necessarily the
                // clicked row under a multi-selection — and does NOTHING on
                // an empty selection (`IsListEmpty` guard). The row index
                // is only a hint for which item was clicked; it must not
                // substitute for a missing selection.
                let idx = st
                    .view_order
                    .iter()
                    .find(|e| st.selection.contains(e))
                    .copied();
                if let Some(idx) = idx {
                    open_edit_dialog(&state, idx, false, weak_win.clone());
                }
            });
        });
    }
    {
        let weak = window.as_weak();
        let state = Rc::clone(&state);
        window.on_sort_requested(move |col| {
            guard_ui_action(|| {
                let Some(win) = weak.upgrade() else { return };
                if state.borrow().dialog_open {
                    return;
                }
                let mut st = state.borrow_mut();
                // lstHotKeys_ColumnClick -> ListViewSorter + Sort() — the
                // sort is applied to the CURRENT items right here; later
                // refreshes keep this order until the next click.
                (st.sort_col, st.sort_asc) = next_sort(st.sort_col, st.sort_asc, col);
                let entries = st.runtime.entries();
                if st.sort_col >= 0 {
                    st.view_order = entry_order_for_sort(&entries, st.sort_col, st.sort_asc);
                } else {
                    st.view_order = (0..entries.len()).collect();
                }
                // `ListView.Sort` reorders existing Items only — hidden
                // orphans have no ListViewItem, so a re-sort must not
                // resurrect them (C# keeps them invisible until restart).
                let hidden = st.hidden.clone();
                st.view_order.retain(|i| !hidden.contains(i));
                st.refresh_rows(&win);
            });
        });
    }
    {
        let weak = window.as_weak();
        let state = Rc::clone(&state);
        window.on_key_navigate(move |key, mods| {
            guard_ui_action(|| {
                let Some(win) = weak.upgrade() else { return };
                if state.borrow().dialog_open {
                    return;
                }
                key_navigate(&state, &win, key, mods);
            });
        });
    }
    {
        let state = Rc::clone(&state);
        let weak_win = window.as_weak();
        window.on_key_toggle(move || {
            guard_ui_action(|| {
                let Some(win) = weak_win.upgrade() else {
                    return;
                };
                if state.borrow().dialog_open {
                    return;
                }
                key_toggle(&state, &win);
            });
        });
    }
    {
        let state = Rc::clone(&state);
        let weak_win = window.as_weak();
        window.on_type_ahead(move |text| {
            guard_ui_callback(|| {
                let Some(win) = weak_win.upgrade() else {
                    return false;
                };
                if state.borrow().dialog_open {
                    return false;
                }
                type_ahead(&state, &win, &text)
            })
            .unwrap_or(false)
        });
    }

    // ---- initial rows + start visibility -------------------------------------
    state.borrow_mut().refresh_rows(&window);
    #[cfg(any(windows, target_os = "macos"))]
    {
        // MainForm_Resize compatibility: icon visible iff the form is hidden.
        if let Some(t) = tray.borrow().as_ref() {
            t.set_visible(minimized);
        }
    }
    if !minimized {
        // Initial show — a normal Show(), not a ShowMe pulse.
        show_window(&window, &tray, false);
    } else {
        window.set_hidden(true);
        let _ = window.hide();
    }

    // ---- tick: tray events + runtime commands + playing diff ------------------
    {
        let weak = window.as_weak();
        let state = Rc::clone(&state);
        let tray = Rc::clone(&tray);
        // Strip origin persisted while shown — `set_position`/`hide`
        // are no-ops until the winit window is realised, so both are
        // retried every tick (see main.rs `record_strip_pos`).
        let mut playback_strip_pos: Option<(i32, i32)> = None;
        let mut playback_hide_ticks = 0u32;
        let tick = slint::Timer::default();
        tick.start(slint::TimerMode::Repeated, TICK, move || {
            guard_ui_action(|| {
                let Some(win) = weak.upgrade() else { return };

                // Tray-icon double-click / "Show" / "Exit" menu.
                #[cfg(any(windows, target_os = "macos"))]
                {
                    if let Some(t) = tray.borrow().as_ref() {
                        for event in t.poll_events() {
                            match event {
                                TrayEvent::ShowWindow => show_window(&win, &tray, false),
                                TrayEvent::Exit => exit_app(&state),
                            }
                        }
                    }
                }

                // `MainForm_Resize`: ANY minimise — titlebar button, Win+Down,
                // taskbar — `Hide()`s the form and shows the tray icon. Slint
                // exposes no minimise event, so poll `is_minimized` on the
                // tick; unminimize first so `hide()` leaves a clean state
                // (same end state as the C# `Hide()` — not iconic).
                // Windows/macOS only: without a tray backend (Linux) hiding
                // the window would leave no restore path.
                #[cfg(any(windows, target_os = "macos"))]
                if !win.get_hidden()
                    && (win.window().is_minimized()
                        || strips::native_window_minimized(win.window()))
                {
                    win.window().set_minimized(false);
                    win.set_hidden(true);
                    let _ = win.hide();
                    if let Some(t) = tray.borrow().as_ref() {
                        t.set_visible(true);
                    }
                }

                // Runtime handlers (instance-server ShowMe, request_exit).
                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        LauncherCmd::ShowWindow => show_window(&win, &tray, true),
                        LauncherCmd::Exit => exit_app(&state),
                    }
                }

                // Playing-state / entry-count diff -> row tint refresh.
                if state.borrow().needs_refresh() {
                    state.borrow_mut().refresh_rows(&win);
                }

                // PlaybackForm strip: drain engine events into
                // `PlaybackStripState`, then show/hide + push on change —
                // same 50 ms marshalling point as `main.rs`.
                {
                    let mut st = state.borrow_mut();
                    // `IPlaybackHost` UI requests (MESSAGE BOX / IF MESSAGE /
                    // prompts) — service with real dialogs, same as the
                    // recorder's `service_ui_request` but without ShellCtx.
                    for req in st.runtime.drain_ui_requests() {
                        // WAIT FOR USER strip transition — the launcher
                        // owns its PlaybackStripState here (the recorder
                        // applies it inside its host callback instead).
                        if let openrecorder_ui::record_play::UiRequest::PlaybackWaitUser {
                            waiting,
                        } = req
                        {
                            if waiting {
                                st.playback_state.pause_play_wait_for_user();
                            } else {
                                let status = st.runtime.play_status();
                                st.playback_state.resume_play_wait_for_user(&status);
                            }
                            continue;
                        }
                        // Panic inside a Slint callback would abort across
                        // the i-slint trampoline — route to the ExceptionForm.
                        if let Err(e) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                openrecorder_ui::dialog_shell::service_playback_ui_request(req)
                            }))
                        {
                            openrecorder_ui::dialog_shell::show_exception_dialog_in_loop(
                                &openrecorder_ui::dialog_shell::panic_text(&*e),
                            );
                        }
                    }
                    // `NotifyStarted` fires once per playback run — on the
                    // `playing` false→true edge, matching the C# form being
                    // constructed fresh inside `Replay()`. It must run
                    // BEFORE this tick's events are applied: `notify_started`
                    // resets play_count/progress to the designer defaults,
                    // and the run's first `IterationChanged` arrives in the
                    // same drain — applying it first would leave the strip
                    // stuck at "-" for the whole playback.
                    let playing_now = st.runtime.is_playing();
                    if playing_now && !st.playback_was_playing {
                        // C# `PlaybackForm.NotifyStarted` on `Replay`.
                        let env = st.runtime.playback_env();
                        let play_status = st.runtime.play_status();
                        st.playback_state
                            .notify_started(&play_status, env.hide_play_wnd);
                    }
                    st.playback_was_playing = playing_now;
                    for event in st.runtime.drain_playback_events() {
                        let env = st.runtime.playback_env();
                        st.playback_state.apply_event(&event, &env);
                    }
                    // `AutoCloseAfterPlayback = true` (MacroHotkey.cs:119) —
                    // `playback_strip_visible` already returns false once
                    // `playing` flips, so the strip hides on Finished.
                    let want = st.runtime.playback_strip_visible();
                    if want != st.playback_strip_shown {
                        st.playback_strip_shown = want;
                        st.playback_state.visible = want;
                        if let Some(strip) = playback_strip_weak.as_ref().and_then(|w| w.upgrade())
                        {
                            if want {
                                // PlaybackForm ctor placement: WorkingArea
                                // top/left, WorkingArea.Width right basis.
                                // `set_position` before the winit window is
                                // realised is dropped — the origin is stored
                                // and re-applied every tick while shown.
                                let w = st.runtime.screen_width();
                                let (wa_left, wa_top, wa_w) = strips::working_area_origin_extent(w);
                                let (x, y) = strips::playback_strip_origin(
                                    wa_left,
                                    wa_top,
                                    wa_w,
                                    st.runtime.play_rec_forms_on_the_right(),
                                );
                                playback_strip_pos = Some((x, y));
                                let _ = strip.show();
                                strips::install_strip_chrome(&strip);
                            }
                        }
                    }
                    if want {
                        // Re-apply the strip origin — see `record_strip_pos`
                        // in main.rs for why this runs every tick.
                        if let (Some((x, y)), Some(strip)) = (
                            playback_strip_pos,
                            playback_strip_weak.as_ref().and_then(|w| w.upgrade()),
                        ) {
                            let (px, py) =
                                strips::strip_position_pixels(x, y, strip.window().scale_factor());
                            strip
                                .window()
                                .set_position(slint::PhysicalPosition::new(px, py));
                        }
                    } else {
                        // `hide()` before the winit window exists is a
                        // no-op — retry while unwanted, but throttled:
                        // every-tick `hide()` round-trips the window
                        // server and starved the tick during playback
                        // (same fix as `main.rs`'s shell tick).
                        playback_strip_pos = None;
                        playback_hide_ticks += 1;
                        if playback_hide_ticks == 1 || playback_hide_ticks.is_multiple_of(40) {
                            if let Some(strip) =
                                playback_strip_weak.as_ref().and_then(|w| w.upgrade())
                            {
                                let _ = strip.hide();
                            }
                        }
                    }
                    if want {
                        playback_hide_ticks = 0;
                        if let Some(strip) = playback_strip_weak.as_ref().and_then(|w| w.upgrade())
                        {
                            let s = &st.playback_state;
                            strip.set_status_text(s.status_text.as_str().into());
                            // C# `StatusText` setter resizes the form to the
                            // AutoSize ToolStrip's content width — same width
                            // push as `main.rs`'s shell tick. Tail positions
                            // anchor to the Text element's real width.
                            strip.set_progress_value(s.progress_value);
                            strip.set_play_count(s.play_count.as_str().into());
                            strip.set_paused(s.paused);
                            strip.set_finished(s.finished);
                            strip.set_pause_enabled(s.pause_enabled);
                            strip.set_abort_enabled(s.abort_enabled);
                            strip.set_exit_enabled(s.exit_enabled);
                            // AutoToolTip compatibility — same dynamic tips as the
                            // recorder strip (Pause/Resume/Play verb).
                            let settings = st.runtime.engine_settings();
                            strip.set_pause_tip(
                                strips::playback_pause_tip(s.pause_text, &settings).into(),
                            );
                            strip.set_stop_tip(strips::playback_button_tips(&settings).1.into());
                            strip.set_close_tip(strips::PLAYBACK_CLOSE_TIP.into());
                        }
                    }
                }
            });
        });
        // `run_event_loop` (not `ComponentHandle::run`) so the window can
        // start hidden for `StartLauncherMinimized` — `run()` always
        // calls `show()` first. `tick` must outlive the loop.
        let _tick = tick;
        // macOS dark mode would otherwise give every window a dark
        // titlebar/traffic lights — the original is a light-theme app.
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            guard_ui_action(strips::force_light_appearance)
        });
        // Same `Program.Main` catch-all the recorder has: a panic
        // escaping the event loop -> `ExceptionForm` -> exit 0.
        openrecorder_ui::dialog_shell::install_panic_hook();
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| slint::run_event_loop()));
        match result {
            Ok(Ok(())) => ExitCode::SUCCESS,
            Ok(Err(e)) => {
                eprintln!("openrecorder-launcher: {e}");
                ExitCode::FAILURE
            }
            Err(payload) => {
                let text = openrecorder_ui::dialog_shell::panic_text(&payload);
                openrecorder_ui::dialog_shell::show_exception_dialog(&text);
                ExitCode::SUCCESS
            }
        }
    }
}

/// `lstHotKeys_ItemChecked`-adjacent selection logic — plain click
/// selects only, Ctrl toggles, Shift extends from the anchor (WinForms
/// `ListView` semantics, approximated: shift replaces with the range).
fn selection_changed(
    state: &Rc<RefCell<LauncherState>>,
    window: &LauncherWindow,
    row: i32,
    ctrl: bool,
    shift: bool,
) {
    let mut st = state.borrow_mut();
    let Some(&idx) = st.view_order.get(row.max(0) as usize) else {
        return;
    };
    if shift {
        if let Some(anchor) = st.anchor {
            // WinForms selects the contiguous VIEW range between the
            // anchor item and the clicked item — under a sort that is a
            // position range in `view_order`, not an entry-index range.
            let anchor_pos = st.view_order.iter().position(|&e| e == anchor);
            match anchor_pos {
                Some(ap) => {
                    let clicked_pos = row.max(0) as usize;
                    let (lo, hi) = if ap <= clicked_pos {
                        (ap, clicked_pos)
                    } else {
                        (clicked_pos, ap)
                    };
                    let hi = hi.min(st.view_order.len().saturating_sub(1));
                    st.selection = st.view_order[lo..=hi].iter().copied().collect();
                }
                None => st.selection = BTreeSet::from([idx]),
            }
        } else {
            st.selection = BTreeSet::from([idx]);
        }
    } else if ctrl {
        // WinForms Ctrl+click toggles selection WITHOUT moving the
        // anchor — a following Shift+click still ranges from the last
        // plain-clicked item.
        if !st.selection.remove(&idx) {
            st.selection.insert(idx);
        }
    } else {
        st.selection = BTreeSet::from([idx]);
        st.anchor = Some(idx);
    }
    st.refresh_rows(window);
}

/// C# `ListView` keyboard navigation (`lstHotKeys` has no KeyDown handler —
/// the grid's native arrow/space processing applies): plain arrows collapse
/// the selection onto the moved item, Shift extends the range from the
/// anchor, Ctrl moves only the focus item. We have no separate focus rect,
/// so Ctrl+arrow moves the anchor (selection untouched) — the closest
/// observable equivalent. PageUp/PageDown step by the visible row count.
fn key_navigate(state: &Rc<RefCell<LauncherState>>, window: &LauncherWindow, key: i32, mods: i32) {
    let (new_row, ctrl, shift) = {
        let st = state.borrow();
        if st.view_order.is_empty() {
            return;
        }
        // Focus position = anchor, else first selected. With neither,
        // WinForms has no focused item yet: the first arrow press lands
        // ON row 0 (not row 1) — model that with `has_focus` below.
        let focus_pos = st
            .anchor
            .and_then(|a| st.view_order.iter().position(|&e| e == a))
            .or_else(|| {
                st.selection
                    .iter()
                    .find_map(|s| st.view_order.iter().position(|&e| e == *s))
            });
        let has_focus = focus_pos.is_some();
        let cur = focus_pos.unwrap_or(0) as i32;
        // Page step = visible rows (17px pitch — WinForms ListView
        // font-driven item height, same as command_list.slint).
        let page = (window.get_list_viewport_h() / 17.0).floor().max(1.0) as i32;
        let len = st.view_order.len() as i32;
        let new = if !has_focus {
            // No focused item: arrows/Home land on row 0, End/Page on last.
            if key == 4 {
                0
            } else if key == 5 || matches!(key, 2 | 3) {
                len - 1
            } else {
                0
            }
        } else {
            match key {
                0 => cur - 1,
                1 => cur + 1,
                2 => cur - page,
                3 => cur + page,
                4 => 0,
                _ => len - 1,
            }
            .clamp(0, len - 1)
        };
        (new, mods == 1, mods == 2)
    };
    window.set_scroll_request(new_row);
    if ctrl {
        // Focus-rect-only move: shift the anchor, leave the selection alone.
        let idx = state.borrow().view_order[new_row as usize];
        state.borrow_mut().anchor = Some(idx);
        return;
    }
    selection_changed(state, window, new_row, false, shift);
}

/// C# `ListView` with `CheckBoxes=true`: Space toggles the focused item's
/// state image (`ItemChecked` -> `IsEnabled` setter).
fn key_toggle(state: &Rc<RefCell<LauncherState>>, window: &LauncherWindow) {
    let idx = {
        let st = state.borrow();
        let pos = st
            .anchor
            .and_then(|a| st.view_order.iter().position(|&e| e == a))
            .or_else(|| {
                st.selection
                    .iter()
                    .find_map(|s| st.view_order.iter().position(|&e| e == *s))
            });
        pos.and_then(|p| st.view_order.get(p).copied())
    };
    let Some(idx) = idx else { return };
    let enabled = state
        .borrow()
        .runtime
        .entries()
        .get(idx)
        .map(|e| e.enabled)
        .unwrap_or(true);
    state.borrow().runtime.set_enabled(idx, !enabled);
    state.borrow_mut().refresh_rows(window);
}

/// C# `ListView` incremental search (type-ahead): printable chars build a
/// prefix buffer that resets after a pause, and each keystroke selects the
/// next row (wrapping, starting after the current item) whose Hotkey or
/// Macro column text starts with the buffer, case-insensitively.
/// Returns true when the key text was printable and consumed — Slint
/// only accepts the key event on true, so arrows/Space/Enter (which
/// arrive as PUA/control text) still reach the KeyBindings.
fn type_ahead(state: &Rc<RefCell<LauncherState>>, window: &LauncherWindow, text: &str) -> bool {
    // WinForms incremental search matches the item text (column 0 =
    // Hotkey) and accepts any typed char. Reject control chars and the
    // private-use strings Slint emits for named keys.
    let chars: Vec<char> = text
        .chars()
        .filter(|c| !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(c))
        .collect();
    if chars.is_empty() {
        return false;
    }
    let text: String = chars.into_iter().collect();
    let mut st = state.borrow_mut();
    if st.view_order.is_empty() {
        return true;
    }
    if st.type_at.elapsed() > std::time::Duration::from_millis(1000) {
        st.type_buf.clear();
    }
    st.type_at = std::time::Instant::now();
    // A repeated final char restarts the search so "sss" cycles
    // S-items (WinForms incremental-search behaviour).
    let ch = text
        .chars()
        .next()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .unwrap_or_default();
    if st.type_buf.chars().all(|b| b == ch) {
        st.type_buf.clear();
    }
    st.type_buf.push(ch);
    let needle = st.type_buf.clone();
    let entries = st.runtime.entries();
    // Start searching AFTER the focused/anchored row, wrap around.
    let cur = st
        .anchor
        .and_then(|a| st.view_order.iter().position(|&e| e == a))
        .or_else(|| {
            st.selection
                .iter()
                .find_map(|s| st.view_order.iter().position(|&e| e == *s))
        })
        .unwrap_or(0);
    let n = st.view_order.len();
    for off in 1..=n {
        let row = (cur + off) % n;
        let e = &entries[st.view_order[row]];
        let hit = e.hotkey_display().to_lowercase().starts_with(&needle);
        if hit {
            drop(st);
            window.set_scroll_request(row as i32);
            selection_changed(state, window, row as i32, false, false);
            return true;
        }
    }
    true
}

/// `btnDelete_Click`: one "Are you sure?" confirm for the whole
/// selection, then `HotkeyCollection.RemoveAt(val.Index)` per selected
/// `ListViewItem` iterated BACKWARDS. `val.Index` is the position in
/// the (possibly sorted) ListView — NOT the entry index — so under a
/// non-default sort C# deletes whichever entries sit at those INSERTION
/// positions. Replicated bug-for-bug: descending view positions keep
/// the insertion indices valid as rows are removed.
fn delete_selected(state: &Rc<RefCell<LauncherState>>, window: &LauncherWindow) {
    let positions: Vec<usize> = {
        let st = state.borrow();
        let mut v: Vec<usize> = st
            .selection
            .iter()
            .filter_map(|e| st.view_order.iter().position(|x| x == e))
            .collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v
    };
    if positions.is_empty() {
        return;
    }
    // `MessageBox.Show("Are you sure?", "Confirm", YesNo, Question)` —
    // the C# icon is Question (32); rfd has no Question level, so
    // Warning is the closest available (internal notes.md). rfd runs a
    // nested run loop on macOS — mark the owner modal so a second
    // Delete keypress can't stack another confirm.
    state.borrow_mut().dialog_open = true;
    let confirmed = openrecorder_ui::dialog_shell::message_dialog()
        .set_title("Confirm")
        .set_description("Are you sure?")
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    state.borrow_mut().dialog_open = false;
    if confirmed != rfd::MessageDialogResult::Yes {
        return;
    }
    let mut st = state.borrow_mut();
    // `LauncherRuntime` is cheaply cloneable (shared inner) — clone it
    // so the field destructure below can mutably borrow the view state
    // for the whole loop.
    let runtime = st.runtime.clone();
    let mut store_len = st.runtime.entries().len();
    let LauncherState {
        view_order,
        hidden,
        selection,
        anchor,
        ..
    } = &mut *st;
    for &pos in &positions {
        // `HotkeyCollection.RemoveAt(val.Index)`: `val.Index` is the
        // ListView ROW index, used directly as a HotkeyCollection index
        // — under a non-default sort this removes whichever entry sits
        // at that insertion position (the documented C# bug, kept
        // bug-for-bug; positions are descending view rows).
        runtime.remove_entry(pos);
        store_len = store_len.saturating_sub(1);
        // `_lstHotKeys.Items.Remove(val)` removes the ListViewItem at
        // view position `pos` — `apply_delete_remap` drops that
        // `view_order` slot, shifts every surviving entry index above
        // the removed store index `pos` down by one (the collection
        // shifted even though the rows didn't), and records the orphan
        // in `hidden` when the row's entry survives in the store.
        apply_delete_remap(view_order, hidden, selection, anchor, pos, store_len);
    }
    st.refresh_rows(window);
}

/// One `btnDelete_Click` iteration's index bookkeeping
/// (`HotkeyCollection.RemoveAt(val.Index)` + `Items.Remove(val)`),
/// factored out for unit tests.
///
/// `pos` is BOTH the store index removed from the collection (the C#
/// `val.Index` bug — a view position used as a collection index) AND
/// the view position whose `ListViewItem` is removed. `view_order[pos]`
/// is the entry index of that removed row: when it differs from `pos`,
/// the entry survives in the store with no `ListViewItem` — C# leaves
/// that `MacroHotkey` invisible (still holding its OS registration)
/// until process restart, so its post-shift index goes into `hidden`
/// and `refresh_rows`/re-sorts keep it hidden for the session.
///
/// `selection`/`anchor` hold ENTRY indices and get the same store-index
/// shift. C# `Items.Remove(val)` deselects the removed item, so both
/// the deleted store index `pos` and the removed row's entry `victim`
/// leave the selection/anchor; an anchor on a removed row becomes
/// `None` (focus then falls back to the selection via
/// `key_navigate`/`type_ahead`). `store_len` is the entry count AFTER
/// `remove_entry` — a stale `victim >= store_len` (a row still pointing
/// at an entry an earlier iteration already deleted) is not an orphan.
fn apply_delete_remap(
    view_order: &mut Vec<usize>,
    hidden: &mut BTreeSet<usize>,
    selection: &mut BTreeSet<usize>,
    anchor: &mut Option<usize>,
    pos: usize,
    store_len: usize,
) {
    debug_assert!(pos < view_order.len());
    // `val` — the ListViewItem at view position `pos` — wraps entry
    // index `view_order[pos]`, captured BEFORE the store-index shift.
    let victim = view_order[pos];
    view_order.remove(pos);
    for i in view_order.iter_mut() {
        if *i > pos {
            *i -= 1;
        }
    }
    // Same store-index shift for the hidden set: the deleted slot drops
    // out (a later delete CAN remove an orphan for real — `RemoveAt`
    // doesn't care whether the entry had a row), survivors above it
    // move down.
    *hidden = hidden
        .iter()
        .filter_map(|&h| {
            if h == pos {
                None
            } else if h > pos {
                Some(h - 1)
            } else {
                Some(h)
            }
        })
        .collect();
    selection.retain(|&i| i != pos && i != victim);
    *selection = selection
        .iter()
        .map(|&i| if i > pos { i - 1 } else { i })
        .collect();
    *anchor = anchor.and_then(|a| {
        if a == pos || a == victim {
            None
        } else if a > pos {
            Some(a - 1)
        } else {
            Some(a)
        }
    });
    // The row at view position `pos` lost its ListViewItem. If its entry
    // isn't the store entry just deleted (`victim != pos`) and still
    // exists in the store (`victim' < store_len`), the entry is now an
    // orphan — record its POST-shift index so refresh/sort keep it
    // hidden until restart, like C#.
    if victim != pos {
        let orphan = if victim > pos { victim - 1 } else { victim };
        if orphan < store_len {
            hidden.insert(orphan);
        }
    }
}

/// `btnNew_Click`'s / `lstHotKeys_DoubleClick`'s `OpenForEditing` ->
/// `EditHotkeyForm.ShowDialog`. `is_new` marks the `btnNew_Click` path:
/// C# removes the just-added `MacroHotkey` when the dialog result isn't
/// OK — Cancel AND the window's X button both count (ShowDialog X =
/// Cancel).
fn open_edit_dialog(
    state: &Rc<RefCell<LauncherState>>,
    index: usize,
    is_new: bool,
    window_weak: slint::Weak<LauncherWindow>,
) {
    let form = match LauncherEditHotkeyForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder-launcher: cannot create edit dialog: {e}");
            return;
        }
    };
    form.set_chrome_dark(openrecorder_ui::strips::chrome_dark());
    let entry = state
        .borrow()
        .runtime
        .entries()
        .get(index)
        .cloned()
        .unwrap_or_default();
    launcher_dialogs::HotkeyDraft::load_entry(&entry, &form);

    // `MacroHotkey.OpenForEditing`: `UnregisterAllHotkeys()` before
    // `ShowDialog`, `RegisterAllHotkeys()` after — hotkeys must not fire
    // while the edit dialog is open.
    state.borrow_mut().dialog_open = true;
    state.borrow().runtime.unregister_all();

    {
        let weak = form.as_weak();
        let state = Rc::clone(state);
        let window_weak = window_weak.clone();
        form.on_ok(move || {
            guard_ui_action(|| {
                let Some(form) = weak.upgrade() else { return };
                let draft = launcher_dialogs::HotkeyDraft::from_form(&form);
                let runtime = state.borrow().runtime.clone();
                match commit_edit(&runtime, index, &draft) {
                    Ok(()) => {
                        let _ = form.hide();
                        state.borrow_mut().dialog_open = false;
                        runtime.register_all();
                        // `MacroHotkey.OpenForEditing` OK path calls
                        // `FormatListItem(item)` unconditionally — the row
                        // refreshes for edits too, not just `btnNew_Click`.
                        // Only the New path also does
                        // `SelectedItems.Clear()` + `val.Selected = true` +
                        // `FocusedItem = val`.
                        let mut st = state.borrow_mut();
                        if is_new {
                            st.selection.clear();
                            st.selection.insert(index);
                            st.anchor = Some(index);
                        }
                        if let Some(win) = window_weak.upgrade() {
                            st.refresh_rows(&win);
                        }
                    }
                    Err(message) => {
                        // `btnOK_Click` assigns the fields BEFORE the
                        // preventClosing check cancels the close — the
                        // invalid values stick on the entry (no re-register;
                        // hotkeys stay down until the dialog closes).
                        let mut mutated = runtime.entries().get(index).cloned().unwrap_or_default();
                        draft.apply_unchecked(&mut mutated);
                        runtime.store_entry(index, mutated);
                        // `MessageBox.Show("Please enter a valid path.")` —
                        // the single-arg overload: empty caption, no icon,
                        // OK only. rfd has no icon-less level, so Warning is
                        // the closest available (internal notes.md).
                        openrecorder_ui::dialog_shell::message_dialog()
                            .set_title("")
                            .set_description(message)
                            .set_level(rfd::MessageLevel::Warning)
                            .show();
                        form.invoke_focus_path();
                    }
                }
            });
        });
    }
    {
        let weak = form.as_weak();
        let state = Rc::clone(state);
        let window_weak = window_weak.clone();
        form.on_cancel(move || {
            guard_ui_action(|| {
                if let Some(form) = weak.upgrade() {
                    let _ = form.hide();
                }
                state.borrow_mut().dialog_open = false;
                state.borrow().runtime.register_all();
                cancel_new_entry(&state, index, is_new, &window_weak);
            });
        });
    }
    {
        // The window's X button is a `ShowDialog` Cancel in WinForms.
        let state = Rc::clone(state);
        let window_weak = window_weak.clone();
        form.window().on_close_requested(move || {
            guard_ui_callback(|| {
                state.borrow_mut().dialog_open = false;
                state.borrow().runtime.register_all();
                cancel_new_entry(&state, index, is_new, &window_weak);
                slint::CloseRequestResponse::HideWindow
            })
            .unwrap_or(slint::CloseRequestResponse::KeepWindowShown)
        });
    }
    {
        let weak = form.as_weak();
        form.on_browse(move || {
            guard_ui_action(|| {
                // `btnBrowse_Click`: InitialDirectory =
                // GetDirectoryName(tbPath.Text), filter "Macro files|*.mcr".
                let Some(form) = weak.upgrade() else { return };
                let dir = launcher_dialogs::browse_initial_dir(form.get_path_text().as_ref());
                let mut dialog = rfd::FileDialog::new()
                    .add_filter("Macro files", &["mcr"])
                    .set_file_name(launcher_dialogs::MACRO_FILE_DEFAULT_EXT);
                if let Some(dir) = dir {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(path) = dialog.pick_file() {
                    form.set_path_text(path.to_string_lossy().as_ref().into());
                }
            });
        });
    }
    match form.show() {
        Ok(()) => {
            // `ShowDialog` + `StartPosition.CenterParent` compatibility —
            // centre on the launcher window and raise to modal level.
            openrecorder_ui::dialog_shell::center_dialog(&form);
            strips::install_fixed_dialog_chrome(&form);
            // WinForms focuses the first tabbable control on open —
            // `tbPath` (TabIndex 1; label1 is non-focusable).
            form.invoke_focus_path();
        }
        Err(e) => {
            eprintln!("openrecorder-launcher: cannot show edit dialog: {e}");
            state.borrow_mut().dialog_open = false;
            state.borrow().runtime.register_all();
            // Same cleanup the Cancel/X paths run — without it the
            // `btnNew_Click` placeholder entry would survive as a
            // stray empty row.
            cancel_new_entry(&state, index, is_new, &window_weak);
        }
    }
}

/// `btnNew_Click`'s `else` branch: `OpenForEditing != OK` removes the
/// appended `MacroHotkey` (`lstHotKeys.Items.Remove` +
/// `HotkeyCollection.RemoveAt(Count - 1)`) — only for the New path;
/// editing an existing entry never deletes it.
fn cancel_new_entry(
    state: &Rc<RefCell<LauncherState>>,
    index: usize,
    is_new: bool,
    window_weak: &slint::Weak<LauncherWindow>,
) {
    if !is_new {
        return;
    }
    let mut st = state.borrow_mut();
    st.runtime.remove_entry(index);
    st.selection.retain(|&i| i != index);
    if let Some(win) = window_weak.upgrade() {
        st.refresh_rows(&win);
    }
}

/// `toolStripButton1_Click` -> `SettingsForm.ShowDialog`.
fn open_settings_dialog(state: &Rc<RefCell<LauncherState>>) {
    state.borrow_mut().dialog_open = true;
    let form = match LauncherSettingsForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder-launcher: cannot create settings dialog: {e}");
            state.borrow_mut().dialog_open = false;
            return;
        }
    };
    form.set_chrome_dark(openrecorder_ui::strips::chrome_dark());
    let draft = launcher_dialogs::settings_draft_for_runtime(&state.borrow().runtime);
    launcher_dialogs::apply_settings_draft_to_form(&draft, &form);

    {
        let weak = form.as_weak();
        let state = Rc::clone(state);
        form.on_ok(move || {
            guard_ui_action(|| {
                let Some(form) = weak.upgrade() else { return };
                let draft = settings_draft_from_form(&form);
                let runtime = state.borrow().runtime.clone();
                if let Err(e) = commit_settings(&runtime, &draft) {
                    eprintln!("openrecorder-launcher: cannot save settings: {e}");
                }
                let _ = form.hide();
                state.borrow_mut().dialog_open = false;
            });
        });
    }
    {
        let weak = form.as_weak();
        let state = Rc::clone(state);
        form.on_cancel(move || {
            guard_ui_action(|| {
                if let Some(form) = weak.upgrade() {
                    let _ = form.hide();
                }
                state.borrow_mut().dialog_open = false;
            });
        });
    }
    {
        let state = Rc::clone(state);
        form.window().on_close_requested(move || {
            guard_ui_callback(|| {
                state.borrow_mut().dialog_open = false;
                slint::CloseRequestResponse::HideWindow
            })
            .unwrap_or(slint::CloseRequestResponse::KeepWindowShown)
        });
    }
    match form.show() {
        Ok(()) => {
            openrecorder_ui::dialog_shell::center_dialog(&form);
            // C# SettingsForm does NOT set ShowInTaskbar=false (unlike
            // EditHotkeyForm) — keep it on the taskbar.
            strips::install_fixed_taskbar_dialog_chrome(&form);
            // WinForms focuses the first tabbable control — `cbAutoStart`.
            form.invoke_focus_primary();
        }
        Err(e) => {
            eprintln!("openrecorder-launcher: cannot show settings dialog: {e}");
            state.borrow_mut().dialog_open = false;
        }
    }
}

/// `NSApplication.setApplicationIconImage` with the launcher icon —
/// the same image the caption and tray show (`app_icon.png`, converted
/// from `assets/launcher/app.ico`).
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let bytes = include_bytes!("../../../../assets/launcher/Icons/app_icon.png");
    let data = NSData::with_bytes(bytes);
    let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    // SAFETY: main thread, NSApp exists by the time `main` runs.
    unsafe {
        NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&img));
    }
}

#[cfg(test)]
mod tests {
    use super::apply_delete_remap;
    use std::collections::BTreeSet;

    /// Sorted-view delete: view row 4 wraps entry index 2 while store
    /// index 4 is removed (`RemoveAt(val.Index)` bug). Entry 2 survives
    /// orphaned -> `hidden`; the deleted store index and the removed
    /// row's entry both leave `selection`/`anchor`.
    #[test]
    fn sorted_delete_hides_orphan_and_deselects_removed_row() {
        let mut view_order = vec![3, 1, 4, 0, 2];
        let mut hidden = BTreeSet::new();
        let mut selection = BTreeSet::from([2, 4]);
        let mut anchor = Some(4);
        // pos=4: victim = view_order[4] = 2; store_len after removal = 4.
        apply_delete_remap(
            &mut view_order,
            &mut hidden,
            &mut selection,
            &mut anchor,
            4,
            4,
        );
        assert_eq!(view_order, vec![3, 1, 4, 0]);
        assert_eq!(hidden, BTreeSet::from([2]));
        // i==pos (4) and i==victim (2) both leave; nothing left to shift.
        assert!(selection.is_empty());
        assert_eq!(anchor, None);
    }

    /// Identity order: the row's entry IS the deleted store entry —
    /// no orphan, `hidden` stays empty.
    #[test]
    fn identity_delete_leaves_no_orphan() {
        let mut view_order: Vec<usize> = (0..5).collect();
        let mut hidden = BTreeSet::new();
        let mut selection = BTreeSet::from([2, 4]);
        let mut anchor = Some(4);
        apply_delete_remap(
            &mut view_order,
            &mut hidden,
            &mut selection,
            &mut anchor,
            2,
            4,
        );
        // Slot 2 drops; surviving entry indices above store idx 2
        // shift down: rows now show entries {0,1,2,3} = old {0,1,3,4}.
        assert_eq!(view_order, vec![0, 1, 2, 3]);
        assert!(hidden.is_empty());
        // Entry 2 deleted (was selected + anchor candidate); entry 4
        // survives and shifts down to 3.
        assert_eq!(selection, BTreeSet::from([3]));
        assert_eq!(anchor, Some(3));
    }

    /// Hidden indices ride the same store-index shift: a hidden slot at
    /// the deleted index dies with it, survivors above shift down, and
    /// the new orphan joins at its post-shift index.
    #[test]
    fn hidden_indices_shift_with_store_index() {
        // Store len 5, rows for entries {0,2,4}; entries 1 and 3 are
        // already hidden orphans.
        let mut view_order = vec![0, 2, 4];
        let mut hidden = BTreeSet::from([1, 3]);
        let mut selection = BTreeSet::new();
        let mut anchor = None;
        // pos=1 removes store idx 1 — which happens to BE a hidden
        // orphan, so it leaves `hidden`; the row at view pos 1 wraps
        // entry 2 -> new orphan at post-shift index 1; old hidden 3 -> 2.
        apply_delete_remap(
            &mut view_order,
            &mut hidden,
            &mut selection,
            &mut anchor,
            1,
            4,
        );
        assert_eq!(view_order, vec![0, 3]);
        assert_eq!(hidden, BTreeSet::from([1, 2]));
    }

    /// A `victim` already deleted by an earlier iteration (stale
    /// view_order value >= store_len) must NOT create a phantom hidden
    /// index that would swallow a live entry.
    #[test]
    fn stale_victim_does_not_hide_live_entry() {
        // After a prior delete, view_order can still hold an index that
        // fell off the store (refresh_rows' retain cleans it later).
        // pos=2 removes store idx 2; the row's stale victim=4 is gone.
        let mut view_order = vec![3, 1, 4, 0];
        let mut hidden = BTreeSet::new();
        let mut selection = BTreeSet::new();
        let mut anchor = None;
        apply_delete_remap(
            &mut view_order,
            &mut hidden,
            &mut selection,
            &mut anchor,
            2,
            3,
        );
        assert_eq!(view_order, vec![2, 1, 0]);
        assert!(hidden.is_empty());
    }
}
