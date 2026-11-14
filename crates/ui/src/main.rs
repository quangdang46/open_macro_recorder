//! `openrecorder` — the recorder application entry point: the Rust port of
//! `MacroRecorder/Program.cs` `Main` plus the `MainForm` startup argument
//! handling (`.mcr` positional, `/a`, `/c`, `/sched`, headless `--play`).
//!
//! Startup flow (mirrors the C# order):
//!
//! 1. `--play file.mcr` -> headless `PlaybackEngine` + `HeadlessHost`,
//!    exit when finished (scheduler path — the original has no headless
//!    mode; accepted divergence E4/F2, same flag as reference-design).
//! 2. Single-instance guard (C# named mutex -> engine file lock). A second
//!    instance forwards a [`ShowMeRequest`] to the running one (the
//!    `LastOpenFile` + `WM_SHOWME` equivalent) and exits 0.
//! 3. `.mcr` file association registration (C# `FileAssociate` HKCU
//!    writes on every first-instance start — internal notes.md E2).
//! 4. Interactive shell: load the `.mcr` argument, apply
//!    `IsAutoPlayFileOnStart` / `_bAutoClose`, open the scheduler for
//!    `/sched`, then run the Slint event loop.
//!
//! - `MenuOutcome` handling lives in [`ui::dialog_shell`]: every edit
//!   dialog (batches 1-4), misc dialog (settings/schedule/hotkey-bind/
//!   about/register/check-updates), prompt, file picker, playback
//!   request and confirm outcome is dispatched there. PLAY/RECORD
//!   *hotkeys* already work through [`RecorderApp`].
//! - The scheduler dialog's OK builds a [`app::scheduler::ScheduledMacro`]
//!   and registers the OS task through the `openrecorder-app` scheduler
//!   backend (`scheduled.json` store + launchd on macOS / `schtasks` on
//!   Windows — the reference-design `ScheduledMacros` port).

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use openrecorder_app as app;
use openrecorder_engine as eng;
use openrecorder_ui as ui;
use openrecorder_ui::dialog_shell::{self, ShellCtx};
use openrecorder_ui::edit_flow::{AppState, FileOutcome};
use openrecorder_ui::record_play::RecorderApp;
use raw_window_handle::HasWindowHandle;
use slint::{ComponentHandle, Model as _};

/// How often the shell timer drains forwarded-instance requests, playback
/// `UiRequest`s and the playback-finished edge. 50 ms keeps the
/// autoplay->autoclose exit prompt enough without busy-polling.
const SHELL_TICK: Duration = Duration::from_millis(50);

fn main() -> ExitCode {
    // `Environment.GetCommandLineArgs` minus argv[0] — C# `CmdArgsList[1]`
    // is `raw[0]` here (see `app::cli` docs for the exact semantics).
    let cli = app::cli::parse_cli_args(std::env::args().skip(1));

    // Headless `--play file.mcr` runs BEFORE the single-instance check —
    // reference-design `Program.Main` order; scheduled tasks must work while
    // the UI instance is up.
    if let Some(path) = &cli.headless_play {
        let path = path.trim_matches('"');
        return ExitCode::from(app::cli::play_file_headless(Path::new(path)) as u8);
    }

    let settings = eng::load_settings();
    let launch = app::cli::ui_launch(&cli, &settings);

    // `Program.Main`: named mutex -> SingleInstanceGuard. A second
    // instance forwards the file/flags (C# `LastOpenFile` + `WM_SHOWME`
    // broadcast equivalent) and exits 0.
    let guard = match eng::SingleInstanceGuard::try_acquire(eng::InstanceKind::Recorder) {
        Ok(g) => Some(g),
        Err(eng::AcquireError::AlreadyRunning) => {
            let request = eng::ShowMeRequest {
                path: cli.file.clone(),
                autoplay: cli.autoplay_flag,
                autoclose: cli.autoclose_flag,
                scheduler: cli.scheduler_flag,
            };
            if let Err(e) = eng::forward_to_instance(eng::InstanceKind::Recorder, &request) {
                eprintln!("openrecorder: cannot reach the running instance: {e}");
            }
            return ExitCode::SUCCESS;
        }
        Err(eng::AcquireError::Io(e)) => {
            // Degraded mode: the C# `WaitOne` failure path would treat this
            // as "second instance"; continuing without the guard is more
            // useful than silently forwarding to nobody.
            eprintln!("openrecorder: instance lock unavailable ({e}); continuing anyway");
            None
        }
    };
    // Held for the process lifetime — dropping releases the lock.
    let _guard = guard;

    // `Program.cs:51` — `FileAssociate.CreateAssociation(".mcr", ...)` on
    // every first-instance start. Windows writes the HKCU keys; other
    // platforms are documented no-ops (internal notes.md E2).
    if let Ok(exe) = std::env::current_exe() {
        if let Err(e) = app::file_assoc::register_mcr_association(&exe) {
            eprintln!("openrecorder: .mcr association failed: {e}");
        }
    }

    // `InstanceServer` — the `WM_SHOWME` receiver. Callbacks fire on the
    // server thread; requests are queued and drained on the UI thread by
    // the shell timer (see `run_ui`).
    let pending = Arc::new(Mutex::new(Vec::<eng::ShowMeRequest>::new()));
    let pending_cb = Arc::clone(&pending);
    let _server = eng::InstanceServer::bind(eng::InstanceKind::Recorder, move |req| {
        pending_cb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(req);
    })
    .map_err(|e| eprintln!("openrecorder: instance server unavailable: {e}"))
    .ok();

    // Bare binaries get the generic executable icon in the Dock /
    // Cmd-Tab — the C# app shows `MainForm.ico` (`Icons.app_icon`).
    #[cfg(target_os = "macos")]
    set_dock_icon();

    // C# `Program.Main` wraps the whole run in try/catch ->
    // `ExceptionForm.ShowDialog(ex.ToString())`. `catch_unwind` is the
    // Rust equivalent for panics escaping the UI loop.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_ui(launch, pending)
    }));
    match result {
        Ok(code) => code,
        Err(payload) => {
            let text = panic_text(&payload);
            ui::dialog_shell::show_exception_dialog(&text);
            ExitCode::FAILURE
        }
    }
}

/// `ex.ToString()` analogue: panic payload + location, matching the
/// multi-line detail the C# ExceptionForm displays.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        format!("panic: {s}")
    } else if let Some(s) = payload.downcast_ref::<String>() {
        format!("panic: {s}")
    } else {
        "panic: <non-string payload>".to_string()
    }
}

/// `NSApplication.setApplicationIconImage` with the recorder icon —
/// the same image the drawn caption shows (`app_icon.png`, derived
/// from `assets/recorder/app.ico`).
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;
    let Some(mtm) = MainThreadMarker::new() else { return };
    let bytes = include_bytes!("../../../assets/recorder/Icons/app_icon.png");
    let data = NSData::with_bytes(bytes);
    let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    // SAFETY: main thread, NSApp exists by the time `main` runs.
    unsafe {
        NSApplication::sharedApplication(mtm)
            .setApplicationIconImage(Some(&img));
    }
}

/// Interactive path: build the document state, load the `.mcr` argument,
/// start the autoplay once, then run the Slint shell.
fn run_ui(launch: app::cli::UiLaunch, pending: Arc<Mutex<Vec<eng::ShowMeRequest>>>) -> ExitCode {
    // reference-design `MainWindow` ctor: `ScheduledMacros.Load()` +
    // `ApplyAll()` — re-register every persisted schedule at startup.
    let _ = app::scheduler::ScheduledMacros::load_and_apply_all();

    let mut state = AppState::load();
    // `UpdateAdminMenu`/`IsAdmin` — drives "Restart as administrator"
    // visibility (`Visible = !IsAdmin()`).
    state.is_admin = dialog_shell::platform_is_admin();
    // macOS TCC prompts (platform addition — Windows needs none): the
    // request_* helpers trigger the async system prompts; the app works
    // without them but RECORD/PLAY/screen commands silently fail.
    #[cfg(target_os = "macos")]
    {
        use eng::backends::macos::permissions;
        permissions::request_accessibility();
        permissions::request_input_monitoring();
        permissions::request_screen_recording();
    }
    if let Some(file) = &launch.file {
        match state.open_file_startup(file) {
            // C# `LoadFile` returns silently on a missing file.
            FileOutcome::Loaded { .. } | FileOutcome::NotFound => {}
            FileOutcome::ParseError(e) => {
                // C# `LoadFile` throws out of `MainForm_Load` into
                // `Program.Main`'s catch -> modal `ExceptionForm` ->
                // process exits. (Ordering note: C# reaches this only
                // after the trial gate; the port parses early because
                // the autoplay decision needs the collection, so the
                // exception dialog precedes TrialForm here.)
                dialog_shell::show_exception_dialog(&format!(
                    "System.Exception: {e}"
                ));
                return ExitCode::FAILURE;
            }
        }
    }
    // `Rc<RefCell>`: every consumer (menu callback, timers) runs on the
    // Slint UI thread, so no locking is needed.
    // Snapshot for `MainForm_Load` geometry — applied once the OS window
    // is realised (see the shell tick).
    let startup_settings = state.settings().clone();
    let state = Rc::new(RefCell::new(state));

    // Record/play orchestrator — owns settings, the command collection,
    // the platform host, the `PlaybackEngine` and the input `Recorder`.
    // Its collection mirrors the document so PLAY/RECORD hotkeys work.
    let recorder = RecorderApp::new();
    dialog_shell::sync_recorder_collection(&state, &recorder);
    // `PlaybackForm.StopPlayback`: `Settings.AutoCloseShellOpen &&
    // Environment.GetCommandLineArgs().Length > 1` — `Length > 1` counts
    // argv[0], so any user argument (`/sched`, `/c`, `/a`, a file) arms it.
    recorder.set_launched_with_args(std::env::args().len() > 1);

    // Record strip (RecordForm port): the borderless topmost strip shown
    // while `RecorderApp::record_strip_visible()` — pause/resume and
    // trim+stop buttons wired to the same paths the hotkeys use.
    let record_strip = match ui::RecordStrip::new() {
        Ok(strip) => {
            let (pause_tip, stop_tip) = ui::strips::record_button_tips(&recorder.settings());
            strip.set_pause_tip(pause_tip.into());
            strip.set_stop_tip(stop_tip.into());
            {
                let recorder = recorder.clone();
                strip.on_toggle_pause(move || recorder.record_strip_pause_toggle());
            }
            {
                let recorder = recorder.clone();
                strip.on_stop(move || recorder.record_stop_from_strip());
            }
            // C# chrome: FormBorderStyle.None + TopMost + no taskbar.
            ui::strips::install_strip_chrome(&strip);
            let _ = strip.hide();
            Some(strip)
        }
        Err(e) => {
            eprintln!("openrecorder: cannot create record strip: {e}");
            None
        }
    };
    // `record_strip` itself must outlive `window.run()` — the tick only
    // holds a `Weak`, so dropping the handle here would close the strip.
    let record_strip_weak = record_strip.as_ref().map(|s| s.as_weak());

    // Playback strip (PlaybackForm port): the borderless topmost strip
    // shown while `RecorderApp::playback_strip_visible()` — pause/resume,
    // stop and close wired to the same paths the playback hotkeys use.
    let playback_strip = match ui::PlaybackStrip::new() {
        Ok(strip) => {
            let (pause_tip, stop_tip) = ui::strips::playback_button_tips(&recorder.settings());
            strip.set_pause_tip(pause_tip.into());
            strip.set_stop_tip(stop_tip.into());
            {
                let recorder = recorder.clone();
                strip.on_pause_resume(move || recorder.play_pause_toggle());
            }
            {
                let recorder = recorder.clone();
                strip.on_stop(move || recorder.play_stop());
            }
            {
                let recorder = recorder.clone();
                strip.on_close_strip(move || recorder.playback_strip_close());
            }
            // C# chrome: FormBorderStyle.None + TopMost + no taskbar.
            ui::strips::install_strip_chrome(&strip);
            let _ = strip.hide();
            Some(strip)
        }
        Err(e) => {
            eprintln!("openrecorder: cannot create playback strip: {e}");
            None
        }
    };
    let playback_strip_weak = playback_strip.as_ref().map(|s| s.as_weak());

    // Permanent keepalive anchor — Slint quits the event loop when the
    // last shown window hides; spy-mode recording hides every window.
    // Must outlive `window.run()` like the strips.
    let _anchor = ui::strips::spawn_keepalive_anchor();

    let window = match ui::MainWindow::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("openrecorder: cannot create main window: {e}");
            return ExitCode::FAILURE;
        }
    };

    // Context menu tree is static (BuildContextMenu — every item enabled
    // in the C#), so populate it once alongside the palette rail.
    {
        let (items, height, width) = ui::context_menu::slint_menu();
        window.set_context_menu_items(slint::ModelRc::new(slint::VecModel::from(items)));
        window.set_context_menu_height(height as f32);
        window.set_context_menu_width(width as f32);
    }

    // Palette rail (toolStrip2): the entry tree is static — it mirrors
    // `GetViewInsertSpec` and never changes at runtime, so populate it once
    // here instead of inside `refresh_window`.
    {
        let rows = ui::palette::palette_rows();
        window.set_palette_entries(slint::ModelRc::new(slint::VecModel::from(
            ui::palette::palette_slint_entries(),
        )));
        window.set_palette_entries_height(ui::palette::rail_content_height(&rows) as f32);
    }

    // `IsAutoPlayFileOnStart` -> `ReplayAll`, once — but NOT here: C#
    // `Program.Main` runs it from `MainForm_Shown`, strictly after the
    // trial gate resolves. Arm the flag on `ShellCtx`; the gate's
    // continuation (`dialog_shell::launch_pending_autoplay`) fires it.
    // `_bAutoPlayAlreadyLaunched` is a one-shot flag: forwarded opens
    // and later UI opens never re-autoplay (C# `ShowMe` only calls
    // `OpenFile`). An empty `.mcr` skips the launch — C#'s `Replay`
    // no-ops on an empty list but still hides the window, which would
    // strand the app; we keep the window.
    let autoplay_launched = launch.autoplay && !state.borrow().collection().is_empty();

    let refresh = Rc::new(Cell::new(true));
    let rows_sync = Rc::new(RefCell::new(RowsSync::default()));

    // Dialog context shared by every shell closure — see
    // `dialog_shell.rs` for the full `MenuOutcome` dispatch.
    let ctx = ShellCtx::new(
        Rc::clone(&state),
        recorder.clone(),
        Rc::clone(&refresh),
        &window,
        launch.autoclose,
    );
    ctx.pending_autoplay.set(autoplay_launched);

    // C# `MainForm_FormClosing` — the OS close paths (red button,
    // Cmd+Q, Alt+F4, WM_CLOSE) all funnel through winit's
    // `CloseRequested`, which Slint surfaces as `on_close_requested`.
    // A dirty document gets the same Yes/No/Cancel save prompt as
    // `file.exit`; allowing the close also quits the event loop —
    // `window.run()` alone does not exit when the last window hides.
    {
        let ctx = ctx.clone();
        let weak_win = window.as_weak();
        // `_bAutoClose` gates the FormClosing geometry write.
        let autoclose = launch.autoclose;
        window.window().on_close_requested(move || {
            let Some(win) = weak_win.upgrade() else {
                return slint::CloseRequestResponse::KeepWindowShown;
            };
            let win_window = win.window();
            if dialog_shell::close_app(&ctx, &win_window, autoclose) {
                slint::CloseRequestResponse::HideWindow
            } else {
                slint::CloseRequestResponse::KeepWindowShown
            }
        });
    }

    // Custom caption buttons (no-frame chrome): minimize/maximize/close
    // map to the same winit calls the OS caption buttons would make;
    // close funnels through the same `close_app` dirty-save gate as
    // `on_close_requested`.
    //
    // `saved_caption_rect` remembers the pre-maximize frame: winit's
    // unzoom restores `standardFrame`, which on borderless windows
    // clamps to the minimum size instead of the previous rect.
    let saved_caption_rect = Rc::new(std::cell::RefCell::new(
        None::<(slint::PhysicalPosition, slint::PhysicalSize)>,
    ));
    {
        let weak_cap = window.as_weak();
        window.on_caption_minimize(move || {
            if let Some(w) = weak_cap.upgrade() {
                w.window().set_minimized(true);
            }
        });
    }
    {
        let weak_cap = window.as_weak();
        let saved = Rc::clone(&saved_caption_rect);
        window.on_caption_maximize_toggle(move || {
            let Some(w) = weak_cap.upgrade() else { return };
            let win = w.window();
            // `is_maximized()` is unreliable on borderless NSWindows, so
            // the .slint property (fed by every toggle path) is the
            // primary source of truth; OR with the OS query for safety.
            let maximized = !(w.get_window_maximized() || win.is_maximized());
            if maximized {
                *saved.borrow_mut() = Some((win.position(), win.size()));
            }
            win.set_maximized(maximized);
            w.set_window_maximized(maximized);
            if !maximized {
                if let Some((pos, size)) = saved.borrow_mut().take() {
                    win.set_size(slint::WindowSize::Physical(size));
                    win.set_position(pos);
                }
            }
        });
    }
    {
        let weak_cap = window.as_weak();
        let saved = Rc::clone(&saved_caption_rect);
        window.on_caption_double_click(move || {
            if let Some(w) = weak_cap.upgrade() {
                let win = w.window();
                let maximized = !(w.get_window_maximized() || win.is_maximized());
                if maximized {
                    *saved.borrow_mut() = Some((win.position(), win.size()));
                }
                win.set_maximized(maximized);
                w.set_window_maximized(maximized);
                if !maximized {
                    if let Some((pos, size)) = saved.borrow_mut().take() {
                        win.set_size(slint::WindowSize::Physical(size));
                        win.set_position(pos);
                    }
                }
            }
        });
    }
    {
        let ctx = ctx.clone();
        let weak_cap = window.as_weak();
        let autoclose = launch.autoclose;
        window.on_caption_close(move || {
            let Some(w) = weak_cap.upgrade() else { return };
            let win_window = w.window();
            if dialog_shell::close_app(&ctx, &win_window, autoclose) {
                let _ = win_window.hide();
            }
        });
    }
    {
        let weak_cap = window.as_weak();
        window.on_caption_drag_begin(move || {
            // Slint's WindowMoveArea threshold never fires under winit on
            // macOS, so the .slint side calls this on the first
            // move-while-pressed. Handoff to AppKit's own window drag —
            // the same call winit's `drag_window()` makes — using the
            // event currently being dispatched.
            #[cfg(target_os = "macos")]
            {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                let Some(w) = weak_cap.upgrade() else { return };
                let win = w.window();
                let handle = win.window_handle();
                let Ok(rwh) = handle.window_handle() else { return };
                let RawWindowHandle::AppKit(appkit) = rwh.as_raw() else { return };
                unsafe {
                    let view =
                        &*(appkit.ns_view.as_ptr() as *const objc2_app_kit::NSView);
                    let Some(ns_window) = view.window() else { return };
                    let Some(mtm) = objc2::MainThreadMarker::new() else { return };
                    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
                    if let Some(ev) = app.currentEvent() {
                        ns_window.performWindowDragWithEvent(&ev);
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = &weak_cap;
        });
    }
    // Borderless edge/corner resize: winit's drag_resize_window is
    // NotSupported on macOS, so an AppKit local monitor hit-tests the
    // 8px edges / 16px corners itself and applies the frame math,
    // consuming the events so nothing underneath also reacts.
    #[cfg(target_os = "macos")]
    {
        use block2::RcBlock;
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSView, NSScreen};
        use raw_window_handle::RawWindowHandle;
        use std::cell::RefCell;
        use std::ptr::NonNull;
        use std::rc::Rc;

        // Identity of the main NSWindow, resolved once through the
        // winit handle (same path as the caption-drag handler).
        let our_addr = match window.window().window_handle().window_handle()
        {
            Ok(rwh) => {
                if let RawWindowHandle::AppKit(appkit) = rwh.as_raw() {
                    unsafe {
                        let view =
                            &*(appkit.ns_view.as_ptr() as *const NSView);
                        view.window()
                            .map(|w| objc2::rc::Retained::as_ptr(&w) as usize)
                            .unwrap_or(0)
                    }
                } else {
                    0
                }
            }
            Err(_) => 0,
        };
        let weak_rs = window.as_weak();
        let resize_drag = Rc::new(RefCell::new(
            None::<(i32, f64, f64, slint::PhysicalPosition, slint::PhysicalSize)>,
        ));
        let st = Rc::clone(&resize_drag);
        // Caption-drag arming for registered no-frame dialog windows.
        let cap = Rc::new(RefCell::new(None::<usize>));
        let block: RcBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent> =
            RcBlock::new(move |event: NonNull<NSEvent>| {
                let pass = || event.as_ptr();
                let ev = unsafe { event.as_ref() };
                let et = ev.r#type();
                if et != NSEventType::LeftMouseDown
                    && et != NSEventType::LeftMouseDragged
                    && et != NSEventType::LeftMouseUp
                {
                    return pass();
                }
                let Some(mtm) = MainThreadMarker::new() else {
                    return pass();
                };
                let Some(win_obj) = ev.window(mtm) else {
                    return pass();
                };
                let win_ptr = objc2::rc::Retained::as_ptr(&win_obj) as usize;
                if win_ptr != our_addr {
                    // Registered no-frame dialog: the caption bar is the
                    // top 32pt; its rightmost 46pt is the close button.
                    let Some(has_close) = openrecorder_ui::strips::DIALOG_CHROME_WINDOWS
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&win_ptr).copied())
                    else {
                        return pass();
                    };
                    // Stale-pointer guard: the map is keyed by raw
                    // NSWindow address, which AppKit may recycle for a
                    // different window after a dialog closes. Only
                    // trust an entry when the event's window still
                    // looks like a custom-chrome dialog — untitled
                    // (native-chrome dialogs keep their own titlebar
                    // behavior) and at a level a dialog can occupy
                    // (modal=8; normal=0 for the modeless
                    // UpdateProgress). Strips float at level 3.
                    if win_obj
                        .styleMask()
                        .contains(objc2_app_kit::NSWindowStyleMask::Titled)
                    {
                        return pass();
                    }
                    let lvl = win_obj.level();
                    if lvl != objc2_app_kit::NSModalPanelWindowLevel
                        && lvl != objc2_app_kit::NSNormalWindowLevel
                    {
                        return pass();
                    }
                    let f = win_obj.frame();
                    let mouse = NSEvent::mouseLocation();
                    let dt = f64::from(f.origin.y) + f64::from(f.size.height)
                        - f64::from(mouse.y);
                    let dr = f64::from(f.origin.x) + f64::from(f.size.width)
                        - f64::from(mouse.x);
                    if et == NSEventType::LeftMouseDown {
                        if dt <= 32.0 {
                            if has_close && dr <= 46.0 {
                                // Same path as the native X: winit
                                // CloseRequested -> on_close_requested.
                                win_obj.performClose(None);
                                return std::ptr::null_mut();
                            }
                            *cap.borrow_mut() = Some(win_ptr);
                        }
                        return pass();
                    }
                    if et == NSEventType::LeftMouseDragged {
                        if cap.borrow().as_ref() == Some(&win_ptr) {
                            win_obj.performWindowDragWithEvent(ev);
                            return std::ptr::null_mut();
                        }
                        return pass();
                    }
                    // LeftMouseUp
                    if cap.borrow().as_ref() == Some(&win_ptr) {
                        cap.borrow_mut().take();
                    }
                    return pass();
                }
                let Some(w) = weak_rs.upgrade() else {
                    return pass();
                };
                let win = w.window();
                let scale = f64::from(win.scale_factor());
                let mouse = NSEvent::mouseLocation();
                let screen_h = NSScreen::screens(mtm)
                    .firstObject()
                    .map(|s| f64::from(s.frame().size.height))
                    .unwrap_or(0.0);
                // Top-left origin, physical px — same space as
                // PhysicalPosition/PhysicalSize.
                let mx = f64::from(mouse.x) * scale;
                let my = (screen_h - f64::from(mouse.y)) * scale;

                if et == NSEventType::LeftMouseDown {
                    if st.borrow().is_some() {
                        return pass();
                    }
                    let f = win_obj.frame();
                    // Distances to each edge in screen points — the
                    // frame origin is bottom-left and y grows upward.
                    let dl = f64::from(mouse.x) - f64::from(f.origin.x);
                    let dr = f64::from(f.origin.x)
                        + f64::from(f.size.width)
                        - f64::from(mouse.x);
                    let db = f64::from(mouse.y) - f64::from(f.origin.y);
                    let dt = f64::from(f.origin.y)
                        + f64::from(f.size.height)
                        - f64::from(mouse.y);
                    const EDGE: f64 = 8.0;
                    const CORNER: f64 = 16.0;
                    let mut dir = 0i32;
                    if dt <= CORNER && dl <= CORNER {
                        dir |= 1 | 4;
                    } else if dt <= CORNER && dr <= CORNER {
                        dir |= 1 | 8;
                    } else if db <= CORNER && dl <= CORNER {
                        dir |= 2 | 4;
                    } else if db <= CORNER && dr <= CORNER {
                        dir |= 2 | 8;
                    } else {
                        if dt <= EDGE {
                            dir |= 1;
                        }
                        if db <= EDGE {
                            dir |= 2;
                        }
                        if dl <= EDGE {
                            dir |= 4;
                        }
                        if dr <= EDGE {
                            dir |= 8;
                        }
                    }
                    if dir == 0 || win_obj.isZoomed() {
                        return pass();
                    }
                    // The caption buttons own the top-right ~140x32pt —
                    // presses there must reach them, not resize.
                    if dt <= 32.0 && dr <= 140.0 {
                        return pass();
                    }
                    *st.borrow_mut() = Some((
                        dir,
                        mx,
                        my,
                        win.position(),
                        win.size(),
                    ));
                    return std::ptr::null_mut();
                }
                if et == NSEventType::LeftMouseDragged {
                    let Some((dir, sx, sy, start_pos, start_size)) =
                        *st.borrow()
                    else {
                        return pass();
                    };
                    let dx = mx - sx;
                    let dy = my - sy;
                    // C# MinimumSize 1114x848 (main_window.slint min-*).
                    const MIN_W: u32 = 1114;
                    const MIN_H: u32 = 848;
                    let mut pos = start_pos;
                    let mut size = start_size;
                    if dir & 8 != 0 {
                        size.width =
                            start_size.width.saturating_add_signed(dx as i32);
                    }
                    if dir & 4 != 0 {
                        let right = start_pos.x + start_size.width as i32;
                        size.width =
                            (right - (start_pos.x + dx as i32)).max(0) as u32;
                        pos.x = right - size.width as i32;
                    }
                    if dir & 2 != 0 {
                        size.height =
                            start_size.height.saturating_add_signed(dy as i32);
                    }
                    if dir & 1 != 0 {
                        let bottom = start_pos.y + start_size.height as i32;
                        size.height =
                            (bottom - (start_pos.y + dy as i32)).max(0) as u32;
                        pos.y = bottom - size.height as i32;
                    }
                    size.width = size.width.max(MIN_W);
                    size.height = size.height.max(MIN_H);
                    if dir & 4 != 0 {
                        pos.x =
                            start_pos.x + start_size.width as i32 - size.width as i32;
                    }
                    if dir & 1 != 0 {
                        pos.y = start_pos.y + start_size.height as i32
                            - size.height as i32;
                    }
                    win.set_size(slint::WindowSize::Physical(size));
                    win.set_position(pos);
                    return std::ptr::null_mut();
                }
                // LeftMouseUp
                if st.borrow_mut().take().is_some() {
                    return std::ptr::null_mut();
                }
                pass()
            });
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::LeftMouseDown
                    | NSEventMask::LeftMouseDragged
                    | NSEventMask::LeftMouseUp,
                &block,
            );
        }
        std::mem::forget(block);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = &window;
    }

    // Startup gate — C# `Program.Main` shows `TrialForm` before
    // `MainForm` while unlicensed (only "Evaluate" continues; any other
    // close exits). Licensed builds fall through to the Welcome screen,
    // which is the C# `MainForm_Shown` branch. The startup update probe
    // (`Program.Main`: `if (!IsAutoPlayFileOnStart)
    // new Updater().UpdateApplicationAsync()`) fires inside the gate's
    // resolve paths — after TrialForm closes, before MainForm runs.
    dialog_shell::maybe_show_startup_gate(&ctx);

    // `menu-action` — the shell's single dispatch point; every
    // `MenuOutcome` is handled by `dialog_shell`.
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let weak = window.as_weak();
        let ctx = ctx.clone();
        window.on_menu_action(move |id| {
            let Some(_win) = weak.upgrade() else { return };
            let id = id.to_string();
            let outcome = state.borrow_mut().menu_action(&id);
            dialog_shell::sync_recorder_collection(&state, &recorder);
            dialog_shell::handle_menu_outcome(&ctx, outcome, &id);
        });
    }

    // C# `ShortcutKeys` fallback — the configured app hotkeys keep
    // firing as menu shortcuts while the window is focused even when
    // global registration failed (MainForm.cs RegisterAllHotkeys).
    {
        let state = Rc::clone(&state);
        window.on_chord_action(move |text, control, alt, shift, meta| {
            state
                .borrow()
                .chord_action(&text, control, alt, shift, meta)
                .unwrap_or("")
                .into()
        });
    }

    // Toolbar buttons + caret dropdowns — same MenuOutcome dispatch as the
    // menus (`AppState::toolbar_action`/`toolbar_menu_action`).
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let weak = window.as_weak();
        let ctx = ctx.clone();
        window.on_toolbar_action(move |id| {
            let Some(_win) = weak.upgrade() else { return };
            let id = id.to_string();
            let outcome = state.borrow_mut().toolbar_action(&id);
            dialog_shell::sync_recorder_collection(&state, &recorder);
            dialog_shell::handle_menu_outcome(&ctx, outcome, &id);
        });
    }
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let weak = window.as_weak();
        let ctx = ctx.clone();
        window.on_toolbar_menu_action(move |id| {
            let Some(_win) = weak.upgrade() else { return };
            let id = id.to_string();
            let outcome = state.borrow_mut().toolbar_menu_action(&id);
            dialog_shell::sync_recorder_collection(&state, &recorder);
            dialog_shell::handle_menu_outcome(&ctx, outcome, &id);
        });
    }

    // Palette rail + Insert-menu commands (`insert-command` callback).
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let weak = window.as_weak();
        let ctx = ctx.clone();
        window.on_insert_command(move |id| {
            let Some(_win) = weak.upgrade() else { return };
            let id = id.to_string();
            let outcome = state.borrow_mut().insert_command(&id);
            dialog_shell::sync_recorder_collection(&state, &recorder);
            dialog_shell::handle_menu_outcome(&ctx, outcome, &id);
        });
    }

    // MenuStrip keyboard navigation (MainForm.cs `menuStrip1`): Alt/F10
    // toggles menu mode, arrows move the highlight skipping
    // sep/invisible/disabled rows, Enter dispatches the selected item
    // through the same `menu-action`/`insert-command` callbacks a click
    // would, Esc closes innermost-first. The state machine is
    // `ui::menu_nav`; this block only gathers the `menu-items-*` models,
    // applies the resulting `menu-*` properties and fires activation.
    {
        let weak = window.as_weak();
        window.on_menu_nav_key(move |code| {
            let Some(win) = weak.upgrade() else { return };
            let Some(key) = ui::menu_nav::NavKey::from_code(code) else {
                return;
            };
            let recent: Vec<String> = {
                let m = win.get_recent_files();
                (0..m.row_count())
                    .filter_map(|i| m.row_data(i))
                    .map(|s| s.to_string())
                    .collect()
            };
            let st = ui::menu_nav::MenuNavState {
                menu_kb: win.get_menu_kb(),
                open_index: win.get_menu_open_index(),
                sel_top: win.get_menu_sel_top(),
                sel_drop: win.get_menu_sel_drop(),
                sel_mid: win.get_menu_sel_mid(),
                sel_leaf: win.get_menu_sel_leaf(),
                sub1: win.get_menu_sub1(),
                sub2: win.get_menu_sub2(),
            };
            // Drop-level row sets for all seven titles (menu cycling).
            let models = [
                win.get_menu_items_file(),
                win.get_menu_items_edit(),
                win.get_menu_items_view(),
                win.get_menu_items_insert(),
                win.get_menu_items_actions(),
                win.get_menu_items_tools(),
                win.get_menu_items_help(),
            ];
            let menus: Vec<Vec<ui::menu_nav::NavRow>> = models
                .iter()
                .map(|m| ui::menu_nav::drop_rows(m, &recent))
                .collect();
            // Mid/leaf rows for the currently open sub1/sub2 popups.
            let drop_idx = if st.open_index >= 0 {
                st.open_index
            } else {
                st.sel_top.max(0)
            }
            .clamp(0, ui::menu_nav::TITLES as i32 - 1) as usize;
            let (mid, leaf): (Vec<ui::menu_nav::NavRow>, Vec<ui::menu_nav::NavRow>) =
                if st.sub1 >= 0 {
                    match models[drop_idx].row_data(st.sub1 as usize) {
                        Some(node) if node.recent => {
                            (ui::menu_nav::recent_rows(&recent), Vec::new())
                        }
                        Some(node) => {
                            let mid_model = node.children;
                            let mid_rows = ui::menu_nav::mid_rows(&mid_model);
                            let leaf_rows = if st.sub2 >= 0 {
                                mid_model
                                    .row_data(st.sub2 as usize)
                                    .map(|m| ui::menu_nav::leaf_rows(&m.children))
                                    .unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            (mid_rows, leaf_rows)
                        }
                        None => (Vec::new(), Vec::new()),
                    }
                } else {
                    (Vec::new(), Vec::new())
                };
            let ctx = ui::menu_nav::NavCtx {
                menus: &menus,
                mid: &mid,
                leaf: &leaf,
            };
            let res = ui::menu_nav::nav_key(&st, key, &ctx);
            let ns = res.state;
            win.set_menu_kb(ns.menu_kb);
            win.set_menu_open_index(ns.open_index);
            win.set_menu_sel_top(ns.sel_top);
            win.set_menu_sel_drop(ns.sel_drop);
            win.set_menu_sel_mid(ns.sel_mid);
            win.set_menu_sel_leaf(ns.sel_leaf);
            win.set_menu_sub1(ns.sub1);
            win.set_menu_sub2(ns.sub2);
            // Enter on a leaf fires the same callback a click would —
            // `invoke_*` runs the `on_menu_action`/`on_insert_command`
            // handlers registered above.
            if let Some((action, kind)) = res.activate {
                if kind == 0 {
                    win.invoke_menu_action(action.into());
                } else {
                    win.invoke_insert_command(action.into());
                }
            }
        });
    }

    // Right-click context menu — `"edit.*"` ids reuse the Edit-menu
    // handlers; insert_spec ids go through `insert-command`.
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let weak = window.as_weak();
        let ctx = ctx.clone();
        window.on_context_menu_action(move |id| {
            let Some(_win) = weak.upgrade() else { return };
            let id = id.to_string();
            let outcome = if ui::context_menu::is_edit_action(&id) {
                state.borrow_mut().menu_action(&id)
            } else {
                state.borrow_mut().insert_command(&id)
            };
            dialog_shell::sync_recorder_collection(&state, &recorder);
            dialog_shell::handle_menu_outcome(&ctx, outcome, &id);
        });
    }

    // Command list: selection / activate / delete. Selection state lives
    // in AppState; `refresh_window` re-flags the rows from `state.selection()`.
    {
        let state = Rc::clone(&state);
        let refresh = Rc::clone(&refresh);
        let weak = window.as_weak();
        window.on_command_selection_changed(move |i, c, s| {
            let Some(_win) = weak.upgrade() else { return };
            state.borrow_mut().on_selection_changed(i as usize, c, s);
            refresh.set(true);
        });
    }
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let weak = window.as_weak();
        let ctx = ctx.clone();
        window.on_command_activate(move |i| {
            let Some(_win) = weak.upgrade() else { return };
            let id = "command.activate".to_string();
            let outcome = state.borrow_mut().activate_command(i as usize);
            dialog_shell::sync_recorder_collection(&state, &recorder);
            dialog_shell::handle_menu_outcome(&ctx, outcome, &id);
        });
    }
    // `command-navigate-request` — native ListView arrow/Page/Home/End
    // navigation (WinForms moves focus+selection; Ctrl/Shift modify).
    {
        let state = Rc::clone(&state);
        let refresh = Rc::clone(&refresh);
        let weak = window.as_weak();
        window.on_command_navigate_request(move |key, mods, page| {
            let Some(_win) = weak.upgrade() else { return };
            state.borrow_mut().navigate_key(key, mods, page);
            refresh.set(true);
        });
    }
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let refresh = Rc::clone(&refresh);
        let weak = window.as_weak();
        window.on_command_delete_request(move || {
            let Some(_win) = weak.upgrade() else { return };
            state.borrow_mut().delete_selected(false);
            dialog_shell::sync_recorder_collection(&state, &recorder);
            refresh.set(true);
        });
    }
    // `command-drag-drop` — `listCommands_DragDrop`: reorder the selected
    // rows. Does NOT set dirty (C# quirk) and bypasses the undo engine.
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let refresh = Rc::clone(&refresh);
        let weak = window.as_weak();
        window.on_command_drag_drop(move |row, after| {
            let Some(_win) = weak.upgrade() else { return };
            state.borrow_mut().reorder_drag(row, after);
            dialog_shell::sync_recorder_collection(&state, &recorder);
            refresh.set(true);
        });
    }

    // `/sched` — `MainForm_Shown` runs `shedulerToolStripMenuItem_Click`
    // whenever the switch is present, with or without a `.mcr` arg. The
    // menu path applies the C# guards (unsaved/Untitled -> error message).
    // `sched_timer`/`tick` are bound in this scope so they outlive
    // `window.run()` — dropping a `Timer` cancels it.
    let sched_timer = launch.scheduler.then(|| {
        let state = Rc::clone(&state);
        let weak = window.as_weak();
        let ctx = ctx.clone();
        let timer = slint::Timer::default();
        // C# `MainForm_Shown`: the modal `WelcomeForm.ShowDialog` returns
        // BEFORE `shedulerToolStripMenuItem_Click` runs — a repeated
        // timer waits for the (modeless) Welcome dialog to close, then
        // fires exactly once.
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        timer.start(
            slint::TimerMode::Repeated,
            SHELL_TICK * 4,
            move || {
                if fired.load(std::sync::atomic::Ordering::SeqCst)
                    || dialog_shell::welcome_dialog_open()
                    || dialog_shell::trial_dialog_open()
                {
                    return;
                }
                fired.store(true, std::sync::atomic::Ordering::SeqCst);
                let Some(_win) = weak.upgrade() else { return };
                let outcome = state.borrow_mut().menu_action("tools.schedule");
                dialog_shell::handle_menu_outcome(&ctx, outcome, "tools.schedule");
            },
        );
        timer
    });

    // Shell tick: drain second-instance requests + playback UiRequests,
    // detect the playback-finished edge (autoclose exit / window re-show)
    // and apply pending window refreshes — all on the UI thread.
    let tick = {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let refresh = Rc::clone(&refresh);
        let rows_sync = Rc::clone(&rows_sync);
        let weak = window.as_weak();
        let ctx = ctx.clone();
        let autoclose = launch.autoclose;
        // `_bAutoPlayAlreadyLaunched` is one-shot: `frmPlay_PlaybackFinished`
        // resets it, so only the FIRST finished playback can autoclose.
        let autoplay_pending = Cell::new(autoplay_launched);
        let mut last_handled_result: Option<(usize, usize, ui::record_play::PlayMode)> = None;
        let mut window_visible: Option<bool> = None;
        let mut hide_ticks = 0u32;
        let mut strip_hide_ticks = 0u32;
        let mut playback_hide_ticks = 0u32;
        let mut was_recording = false;
        let mut strip_shown = false;
        let mut strip_paused: Option<bool> = None;
        let mut playback_strip_shown = false;
        let mut playback_state_pushed: Option<ui::strips::PlaybackStripState> = None;
        // Strip origins persist while the strip is shown: `set_position`
        // on a not-yet-realised winit window is dropped (the OS centres
        // it instead), so re-apply every tick until the window exists.
        // The strips are non-movable (no WindowMoveArea), so this cannot
        // fight a user drag — it only pins the C# ctor position.
        let mut record_strip_pos: Option<(i32, i32)> = None;
        let mut playback_strip_pos: Option<(i32, i32)> = None;
        // `preferred-width/height` alone opens at min-width under winit —
        // geometry must wait for the realised window. `MainForm_Load`
        // (`MainForm.cs:907-919`) applies StartMaximized or the saved
        // Top/Left/Width/Height; `window_handle()` only resolves once
        // winit has created the OS window, so poll it across ticks.
        let mut geometry_attempts = 0u8;
        let mut geometry_applied = false;
        let screen_w = recorder.host().screen_width();
        let screen_h = recorder.host().screen_height();
        let tick = slint::Timer::default();
        tick.start(slint::TimerMode::Repeated, SHELL_TICK, move || {
            let Some(win) = weak.upgrade() else { return };
            if !geometry_applied {
                geometry_attempts += 1;
                let handle = win.window().window_handle();
                if handle.window_handle().is_ok() {
                    apply_startup_geometry(
                        &win.window(),
                        &startup_settings,
                        screen_w,
                        screen_h,
                    );
                    if startup_settings.start_maximized {
                        win.window().set_maximized(true);
                        win.set_window_maximized(true);
                    }
                    geometry_applied = true;
                } else if geometry_attempts >= 40 {
                    // Never realised — fall back to the designer
                    // ClientSize so the window is still usable.
                    win.window()
                        .set_size(slint::WindowSize::Logical(slint::LogicalSize::new(
                            1476.0, 1172.0,
                        )));
                    geometry_applied = true;
                }
            }

            // Second-instance requests (C# `ShowMe`).
            let reqs: Vec<eng::ShowMeRequest> = pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
                .collect();
            for req in reqs {
                handle_show_me(req, &ctx, &win);
            }

            // `.mcr` file watcher (`InitFileSystemWatcher`): each queued
            // external change gets the C# "Reload?" Yes/No; Yes reloads
            // the *current* file — "Untitled" after New no-ops like the
            // C# `File.Exists("Untitled")` check.
            for _changed in ctx.state.borrow().take_file_watch_events() {
                let reload = dialog_shell::message_dialog()
                    .set_title("Reload")
                    .set_description("The macro was changed by another program. Reload?")
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show()
                    == rfd::MessageDialogResult::Yes;
                if reload {
                    let current = ctx.state.borrow().file_path().map(str::to_string);
                    if let Some(path) = current {
                        let _ = ctx.state.borrow_mut().open_file(&path);
                    }
                }
                refresh.set(true);
            }

            // `MacroCommandsCollection.ShowMessage` (duplicate LABEL
            // warning) — C# `MessageBox.Show(text, "Warning", OK, 64)`.
            for msg in ctx.state.borrow().take_pending_messages() {
                dialog_shell::message_dialog()
                    .set_title("Warning")
                    .set_description(&msg)
                    .show();
            }

            // Playback-host UI requests — real dialogs via dialog_shell.
            for req in recorder.take_ui_requests() {
                dialog_shell::service_ui_request(&ctx, req);
            }

            // Playback-finished edge: `last_playback_result` latches until
            // the next `start_playback` clears it, so polling cannot miss
            // a fast macro — compare against the last handled snapshot.
            let result = recorder.last_playback_result();
            let result_key = result.map(|r| (r.last_cmd_played, r.start_index, r.mode));
            if result.is_none() {
                last_handled_result = None;
            }
            let playing = recorder.is_playing();
            let finished_unhandled =
                !playing && result_key.is_some() && result_key != last_handled_result;
            if finished_unhandled {
                last_handled_result = result_key;
                if let Some(r) = result {
                    dialog_shell::on_playback_finished(
                        &ctx,
                        autoplay_pending.replace(false),
                        autoclose,
                        r.last_cmd_played,
                        r.start_index,
                        r.mode,
                        &win,
                    );
                }
                refresh.set(true);
            }

            // Recording-finished edge: `RecorderApp` merged into its own
            // collection (C# `BulkAddCommands` inside `RecordForm`);
            // adopt the result into the document state — dirty flag and
            // the `AddCommands` undo entry, verbatim. Take-and-clear so
            // each finished recording applies exactly once.
            if let Some(info) = recorder.take_last_record_merge() {
                let merged = recorder.with_collection(|c| c.commands().to_vec());
                state.borrow_mut().adopt_recording(
                    merged,
                    info.undo_index,
                    info.undo_payload,
                );
                refresh.set(true);
            }

            // Window visibility follows `main_window_visible` (the C#
            // `Hide()`/`Show()` around Replay) — but Slint's
            // `WindowInner::hide` calls `release_keepalive`, which posts
            // `quit_event_loop` when the LAST keepalive window hides.
            // Recording swaps main for RecordForm within one tick, so
            // every SHOW must run before every HIDE or the app exits
            // mid-transition (observed: RECORD click killed the process).
            let want_record_strip =
                record_strip_weak.is_some() && recorder.record_strip_visible();
            let want_playback_strip =
                playback_strip_weak.is_some() && recorder.playback_strip_visible();
            let visible = recorder.main_window_visible();

            // Show phase — strips first so their keepalive exists before
            // the main window can hide.
            if want_record_strip && !strip_shown {
                strip_shown = true;
                strip_paused = None;
                if let Some(strip) = record_strip_weak.as_ref().and_then(|w| w.upgrade()) {
                    // RecordForm placement: `Top = WorkingArea.Top`,
                    // `Left = WorkingArea.Left`, and the right-edge
                    // basis is `Bounds.Width` (the original quirk —
                    // full screen width, NOT the working-area width).
                    let s = recorder.settings();
                    let w = recorder.host().screen_width();
                    let (wa_left, wa_top, _) =
                        ui::strips::working_area_origin_extent(w);
                    let (x, y) = ui::strips::record_strip_origin(
                        wa_left,
                        wa_top,
                        w,
                        s.play_rec_forms_on_the_right,
                    );
                    let _ = strip.show();
                    // Position is re-applied every tick while shown —
                    // set_position before the winit window exists is
                    // dropped and the OS centres the strip instead.
                    record_strip_pos = Some((x, y));
                    // The OS window only exists after show() — the
                    // creation-time install_strip_chrome retries all
                    // fired while hidden. Re-arm now that it's real.
                    ui::strips::install_strip_chrome(&strip);
                }
            }
            if want_playback_strip && !playback_strip_shown {
                playback_strip_shown = true;
                playback_state_pushed = None;
                if let Some(strip) = playback_strip_weak.as_ref().and_then(|w| w.upgrade()) {
                    // PlaybackForm placement: `Top = WorkingArea.Top`,
                    // `Left = WorkingArea.Left`, right-edge basis is
                    // `WorkingArea.Width` (unlike RecordForm's
                    // Bounds.Width quirk).
                    let s = recorder.settings();
                    let w = recorder.host().screen_width();
                    let (wa_left, wa_top, wa_w) =
                        ui::strips::working_area_origin_extent(w);
                    let (x, y) = ui::strips::playback_strip_origin(
                        wa_left,
                        wa_top,
                        wa_w,
                        s.play_rec_forms_on_the_right,
                    );
                    let _ = strip.show();
                    // Same deferred-position pattern as the record
                    // strip — see `record_strip_pos` above.
                    playback_strip_pos = Some((x, y));
                    // Same as the record strip: chrome must be
                    // (re)applied after the window is realised.
                    ui::strips::install_strip_chrome(&strip);
                }
            }
            if visible && window_visible == Some(false) {
                window_visible = Some(true);
                let _ = win.show();
            }

            // Hide phase — runs after every show so the keepalive count
            // never reaches zero mid-swap. `hide()` before the winit
            // window exists is a no-op, so it is retried while unwanted
            // — but throttled: `hide()` on the transition plus every
            // 40 ticks. Calling it every 50 ms tick round-trips the
            // window server and starved the shell tick to ~1 Hz during
            // playback (the PlaybackForm strip never appeared).
            if !want_record_strip {
                strip_hide_ticks += 1;
                if strip_shown {
                    strip_shown = false;
                    strip_paused = None;
                    record_strip_pos = None;
                }
                if let Some(strip) = record_strip_weak.as_ref().and_then(|w| w.upgrade()) {
                    if strip_hide_ticks == 1 || strip_hide_ticks % 40 == 0 {
                        let _ = strip.hide();
                    }
                }
            } else {
                strip_hide_ticks = 0;
            }
            if !want_playback_strip {
                playback_hide_ticks += 1;
                if playback_strip_shown {
                    playback_strip_shown = false;
                    playback_state_pushed = None;
                    playback_strip_pos = None;
                }
                if let Some(strip) = playback_strip_weak.as_ref().and_then(|w| w.upgrade()) {
                    if playback_hide_ticks == 1 || playback_hide_ticks % 40 == 0 {
                        let _ = strip.hide();
                    }
                }
            } else {
                playback_hide_ticks = 0;
            }
            // Re-apply strip origins while shown: `set_position` is a
            // no-op until the winit window is realised, and the origin
            // is in logical points while `PhysicalPosition` wants
            // physical pixels (same `* scale_factor` as the main
            // window's geometry path).
            if let (Some((x, y)), Some(strip)) = (
                record_strip_pos,
                record_strip_weak.as_ref().and_then(|w| w.upgrade()),
            ) {
                let sf = strip.window().scale_factor();
                strip.window().set_position(slint::PhysicalPosition::new(
                    (x as f32 * sf) as i32,
                    (y as f32 * sf) as i32,
                ));
            }
            if let (Some((x, y)), Some(strip)) = (
                playback_strip_pos,
                playback_strip_weak.as_ref().and_then(|w| w.upgrade()),
            ) {
                let sf = strip.window().scale_factor();
                strip.window().set_position(slint::PhysicalPosition::new(
                    (x as f32 * sf) as i32,
                    (y as f32 * sf) as i32,
                ));
            }
            // Hide runs on the visible->hidden transition plus a slow
            // retry: the startup gate's `hide()` can land before the
            // winit window exists (a no-op), and a transition-only hide
            // would never recover. Calling `hide()` every 50 ms tick
            // round-trips the window server each time and starved the
            // tick to ~1 Hz during playback (PlaybackForm never
            // appeared) — once per 2 s is plenty for the race.
            if !visible {
                hide_ticks += 1;
                if window_visible != Some(false) || hide_ticks % 40 == 0 {
                    window_visible = Some(false);
                    let _ = win.hide();
                }
            } else {
                hide_ticks = 0;
            }

            // `RecordForm_FormClosing` (`RecordForm.cs:411-412`):
            // `_mainForm.Show() + Focus()` — foreground the window on
            // the recording-finished edge. Playback has its own
            // BringToFront path in `on_playback_finished`.
            let recording = recorder.is_recording();
            if was_recording && !recording && visible {
                ui::strips::foreground_window(win.window());
            }
            was_recording = recording;

            // Record strip (RecordForm): the pause caption follows
            // `RecordStripState`.
            if want_record_strip {
                let paused = recorder.record_state().paused;
                if strip_paused != Some(paused) {
                    strip_paused = Some(paused);
                    if let Some(strip) = record_strip_weak.as_ref().and_then(|w| w.upgrade()) {
                        strip
                            .set_pause_text(recorder.record_state().pause_button_text().into());
                    }
                }
            }

            // Playback strip (PlaybackForm): push the whole
            // `PlaybackStripState` only when it changed — engine events
            // arrive on the worker thread, so the 50 ms tick is the
            // marshalling point (same as the record strip).
            if want_playback_strip {
                let state = recorder.playback_state();
                if playback_state_pushed.as_ref() != Some(&state) {
                    playback_state_pushed = Some(state.clone());
                    if let Some(strip) = playback_strip_weak.as_ref().and_then(|w| w.upgrade()) {
                        strip.set_status_text(state.status_text.as_str().into());
                        // C# `StatusText` setter resizes the form to the
                        // AutoSize ToolStrip's content width — the strip
                        // grows with the status text, tail never clipped.
                        // Internal tail positions anchor to the Text
                        // element's real rendered width in Slint.
                        strip.set_strip_width(
                            ui::strips::playback_strip_width(
                                &state.status_text,
                                &state.play_count,
                            )
                            .into(),
                        );
                        strip.set_progress_value(state.progress_value);
                        strip.set_play_count(state.play_count.as_str().into());
                        strip.set_paused(state.paused);
                        strip.set_finished(state.finished);
                        strip.set_pause_enabled(state.pause_enabled);
                        strip.set_abort_enabled(state.abort_enabled);
                        strip.set_exit_enabled(state.exit_enabled);
                        // AutoToolTip = button Text: the pause button's
                        // verb tracks Pause/Resume/Play, stop is static,
                        // close has no hotkey suffix.
                        let s = recorder.settings();
                        strip.set_pause_tip(
                            ui::strips::playback_pause_tip(
                                state.paused,
                                state.finished,
                                &s,
                            )
                            .into(),
                        );
                        strip.set_stop_tip(
                            ui::strips::playback_button_tips(&s).1.into(),
                        );
                        strip.set_close_tip(ui::strips::PLAYBACK_CLOSE_TIP.into());
                    }
                }
            }

            if refresh.replace(false) {
                refresh_window(&win, &state.borrow(), &rows_sync);
            }
        });
        tick
    };
    let _timers = (sched_timer, tick);

    // C# `CloneDropDownItems` (`MainForm.cs:926-939`) copies the toolbar
    // dropdown items once at Load, freezing their shortcut text — only
    // the three real menu items track later rebinds.
    {
        let ms = state.borrow().menu_state();
        window.set_menu_hk_step_frozen(ms.hk_step.as_str().into());
    }

    // macOS dark mode would otherwise give every window a dark
    // titlebar/traffic lights — the original is a light-theme app.
    // Fires once the run loop (and NSApplication) exists.
    slint::Timer::single_shot(Duration::ZERO, ui::strips::force_light_appearance);

    match window.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("openrecorder: {e}");
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------------
// Window refresh (the `main_window.slint` in-property bundle)
// ---------------------------------------------------------------------------

/// Persistent command-row model. Selection-only refreshes mutate rows in
/// place via `VecModel::set_row_data` (`Model::row_changed`) instead of
/// swapping the `ModelRc`: a swap recreates every row delegate, which
/// would destroy the pressed `TouchArea` and kill an in-flight
/// press-drag — and selection now applies on mouse-down like WinForms.
#[derive(Default)]
struct RowsSync {
    model: Option<slint::ModelRc<ui::CommandRow>>,
    rows: Vec<ui::CommandRow>,
}

/// Push [`AppState::menu_state`] + the command rows into the Slint shell.
/// Palette rail rows are plain Rust data until the ui-shell bead maps them
/// onto the generated `PaletteEntry` types — left at defaults here.
fn refresh_window(
    window: &ui::MainWindow,
    state: &AppState,
    rows_sync: &RefCell<RowsSync>,
) {
    let ms = state.menu_state();
    window.set_undo_enabled(ms.undo_enabled);
    window.set_redo_enabled(ms.redo_enabled);
    window.set_has_commands(ms.has_commands);
    window.set_standard_toolbar_visible(ms.standard_toolbar_visible);
    window.set_insert_toolbar_visible(ms.insert_toolbar_visible);
    window.set_is_admin(ms.is_admin);
    window.set_is_licensed(ms.is_licensed);
    window.set_file_path(ms.file_path.as_str().into());
    window.set_title_set(ms.title_set);
    window.set_title_license_suffix(ms.title_license_suffix);
    // C# `MainForm` ctor: menu ShortcutKeys come from the configured
    // Hotkey objects, so the labels track Tools > Bind hotkeys.
    window.set_menu_hk_record(ms.hk_record.as_str().into());
    window.set_menu_hk_play(ms.hk_play.as_str().into());
    window.set_menu_hk_step(ms.hk_step.as_str().into());
    window.set_recent_files(slint::ModelRc::new(slint::VecModel::from(
        ms.recent_files
            .iter()
            .map(|s| s.as_str().into())
            .collect::<Vec<slint::SharedString>>(),
    )));
    let mut rows = ui::command_list::rows_from_collection(state.collection());
    ui::command_list::apply_selection(&mut rows, state.selection());
    let mut sync = rows_sync.borrow_mut();
    match &sync.model {
        Some(model) if model.row_count() == rows.len() => {
            for (i, row) in rows.iter().enumerate() {
                if sync.rows.get(i) != Some(row) {
                    model.set_row_data(i, row.clone());
                }
            }
        }
        _ => {
            let model = slint::ModelRc::new(slint::VecModel::from(rows.clone()));
            window.set_command_rows(model.clone());
            sync.model = Some(model);
        }
    }
    sync.rows = rows;
    window.set_command_current_index(state.current_index().map(|i| i as i32).unwrap_or(-1));
}

// ---------------------------------------------------------------------------
// Menu / ShowMe / playback-finished dispatch
// ---------------------------------------------------------------------------

/// Second-instance `ShowMe` (C# `MainForm.ShowMe`, `MainForm.cs:512-528`):
/// restore a minimised window (`WindowState = Normal`), pulse
/// TopMost/foreground, then `OpenFile(LastOpenFile)`. It does NOT call
/// `Show()` — a window hidden by playback/recording stays hidden — and
/// it ignores the second instance's `/sched` flag entirely.
fn handle_show_me(req: eng::ShowMeRequest, ctx: &ShellCtx, window: &ui::MainWindow) {
    let w = window.window();
    if w.is_minimized() {
        w.set_minimized(false);
    }
    ui::strips::foreground_window(w);
    if let Some(path) = req.path {
        // `OpenFile(filepath)`: the same dirty "Changes are not saved!"
        // Yes/No gate as the File>Open menu path.
        let proceed =
            !ctx.state.borrow().dirty() || dialog_shell::confirm_discard_open();
        if proceed {
            let outcome = ctx.state.borrow_mut().open_file(&path);
            if matches!(outcome, FileOutcome::Loaded { .. }) {
                dialog_shell::sync_recorder_collection(&ctx.state, &ctx.recorder);
                ctx.refresh.set(true);
            }
        }
    }
}

/// `MainForm_Load` geometry (`MainForm.cs:907-919`): `StartMaximized`
/// maximizes; otherwise `Top`/`Left`/`Width`/`Height` come from
/// settings. Unset (-1) maps to the C# `GetValue` defaults — 900x700
/// centred on the primary screen — and the `WindowTop`/`WindowLeft`
/// getters clamp out-of-range values to 0 (`Settings.cs:117-149`).
fn apply_startup_geometry(
    window: &slint::Window,
    settings: &eng::Settings,
    screen_w: i32,
    screen_h: i32,
) {
    if settings.start_maximized {
        return;
    }
    // C# asymmetry: the unset default centres on `Screen.Bounds`, but the
    // validity clamp uses `Screen.WorkingArea` (`Settings.cs:117-149`).
    let wa = openrecorder_ui::strips::primary_working_area()
        .map(|(_, _, w, h)| (w, h))
        .unwrap_or((screen_w, screen_h));
    let top = csharp_window_origin(settings.window_top, screen_h, wa.1, 700);
    let left = csharp_window_origin(settings.window_left, screen_w, wa.0, 900);
    let w = if settings.window_width > 0 {
        settings.window_width
    } else {
        900
    };
    let h = if settings.window_height > 0 {
        settings.window_height
    } else {
        700
    };
    // C# `Width`/`Height` are OUTER dims (frame included); Slint
    // `set_size` is the client area, so subtract the native frame
    // (titlebar + borders) measured from the realised NSWindow.
    let sf = window.scale_factor();
    let (ex, ey) = openrecorder_ui::strips::native_frame_extra(window);
    let client_w = (w as f32 - ex / sf).max(1.0);
    let client_h = (h as f32 - ey / sf).max(1.0);
    window.set_size(slint::WindowSize::Logical(slint::LogicalSize::new(
        client_w, client_h,
    )));
    window.set_position(slint::PhysicalPosition::new(
        (left as f32 * sf) as i32,
        (top as f32 * sf) as i32,
    ));
}

/// `Settings.WindowTop`/`WindowLeft` getter: the stored value wins when
/// it lies inside `[0, working_area - 50]`; the registry `GetValue`
/// default `(screen_bounds - default_size) / 2` applies when unset (-1);
/// anything else clamps to 0. `bounds` is `Screen.Bounds` (default
/// centre), `working` is `Screen.WorkingArea` (clamp) — the C# uses
/// different rectangles for each (`Settings.cs:121,138,673-674`).
fn csharp_window_origin(stored: i32, bounds: i32, working: i32, default_size: i32) -> i32 {
    let raw = if stored >= 0 {
        stored
    } else {
        (bounds - default_size) / 2
    };
    if raw >= 0 && raw <= working - 50 {
        raw
    } else {
        0
    }
}


