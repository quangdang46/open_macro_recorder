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
//! ## Interim seams (owned by in-flight beads)
//!
//! - `MenuOutcome::Play`/`PickOpenFile`/edit dialogs/etc. are reported on
//!   stderr — the ui-shell/dialogs beads own those bindings. PLAY/RECORD
//!   *hotkeys* already work through [`RecorderApp`].
//! - Blocking `UiRequest`s (playback Yes/No + text/int prompts) are
//!   auto-answered with their C#-empty defaults until the dialog shell
//!   lands; `ShowMessage`/`RunOnUiThread` are serviced for real.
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
use openrecorder_ui::edit_flow::{AppState, FileOutcome, MenuOutcome, MiscDialog};
use openrecorder_ui::record_play::{RecordStartOutcome, RecorderApp, UiRequest};
use slint::ComponentHandle;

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

    run_ui(launch, pending)
}

/// Interactive path: build the document state, load the `.mcr` argument,
/// start the autoplay once, then run the Slint shell.
fn run_ui(launch: app::cli::UiLaunch, pending: Arc<Mutex<Vec<eng::ShowMeRequest>>>) -> ExitCode {
    // reference-design `MainWindow` ctor: `ScheduledMacros.Load()` +
    // `ApplyAll()` — re-register every persisted schedule at startup.
    let _ = app::scheduler::ScheduledMacros::load_and_apply_all();

    let mut state = AppState::load();
    if let Some(file) = &launch.file {
        match state.open_file(file) {
            // C# `LoadFile` returns silently on a missing file.
            FileOutcome::Loaded { .. } | FileOutcome::NotFound => {}
            FileOutcome::ParseError(e) => {
                eprintln!("openrecorder: cannot parse {file}: {e}");
            }
        }
    }
    // `Rc<RefCell>`: every consumer (menu callback, timers) runs on the
    // Slint UI thread, so no locking is needed.
    let state = Rc::new(RefCell::new(state));

    // Record/play orchestrator — owns settings, the command collection,
    // the platform host, the `PlaybackEngine` and the input `Recorder`.
    // Its collection mirrors the document so PLAY/RECORD hotkeys work.
    let recorder = RecorderApp::new();
    sync_recorder_collection(&state, &recorder);

    let window = match ui::MainWindow::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("openrecorder: cannot create main window: {e}");
            return ExitCode::FAILURE;
        }
    };

    // `IsAutoPlayFileOnStart` -> `ReplayAll`, once. `_bAutoPlayAlreadyLaunched`
    // is a one-shot flag: forwarded opens and later UI opens never
    // re-autoplay (C# `ShowMe` only calls `OpenFile`). An empty `.mcr`
    // skips the launch — C#'s `Replay` no-ops on an empty list but still
    // hides the window, which would strand the app; we keep the window.
    let autoplay_launched = launch.autoplay && !state.borrow().collection().is_empty();
    if autoplay_launched {
        recorder.play_all();
    }
    // C# `MainForm_Shown`: the main window hides while the autoplay runs
    // (`if (_bAutoPlayAlreadyLaunched) Hide()`); the tick re-shows it on
    // finish when `_bAutoClose` is false.
    if autoplay_launched {
        let _ = window.hide();
    }

    let refresh = Rc::new(Cell::new(true));

    // `menu-action` — the shell's single dispatch point. Full
    // `MenuOutcome` handling is the ui-shell bead's job; this wires the
    // outcomes that are already implementable headlessly plus the
    // scheduler entry `/sched` needs (`tools.schedule`).
    {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let refresh = Rc::clone(&refresh);
        let weak = window.as_weak();
        window.on_menu_action(move |id| {
            let Some(win) = weak.upgrade() else { return };
            let id = id.to_string();
            let outcome = state.borrow_mut().menu_action(&id);
            sync_recorder_collection(&state, &recorder);
            handle_menu_outcome(outcome, &id, &state, &recorder, &win, &refresh);
        });
    }

    // `/sched` — `MainForm_Shown` runs `shedulerToolStripMenuItem_Click`
    // whenever the switch is present, with or without a `.mcr` arg. The
    // menu path applies the C# guards (unsaved/Untitled -> error message).
    // `sched_timer`/`tick` are bound in this scope so they outlive
    // `window.run()` — dropping a `Timer` cancels it.
    let sched_timer = launch.scheduler.then(|| {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let refresh = Rc::clone(&refresh);
        let weak = window.as_weak();
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, SHELL_TICK * 4, move || {
            let Some(win) = weak.upgrade() else { return };
            let outcome = state.borrow_mut().menu_action("tools.schedule");
            handle_menu_outcome(outcome, "tools.schedule", &state, &recorder, &win, &refresh);
        });
        timer
    });

    // Shell tick: drain second-instance requests + playback UiRequests,
    // detect the playback-finished edge (autoclose exit / window re-show)
    // and apply pending window refreshes — all on the UI thread.
    let tick = {
        let state = Rc::clone(&state);
        let recorder = recorder.clone();
        let refresh = Rc::clone(&refresh);
        let weak = window.as_weak();
        let autoclose = launch.autoclose;
        let autoplay = autoplay_launched;
        let mut last_handled_result: Option<(usize, usize, ui::record_play::PlayMode)> = None;
        let mut window_visible: Option<bool> = None;
        let tick = slint::Timer::default();
        tick.start(slint::TimerMode::Repeated, SHELL_TICK, move || {
            let Some(win) = weak.upgrade() else { return };

            // Second-instance requests (C# `ShowMe`).
            let reqs: Vec<eng::ShowMeRequest> = pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
                .collect();
            for req in reqs {
                handle_show_me(req, &state, &recorder, &win, &refresh);
            }

            // Playback-host UI requests.
            for req in recorder.take_ui_requests() {
                service_ui_request(req);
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
                on_playback_finished(autoplay, autoclose, &win);
                refresh.set(true);
            }

            // Window visibility follows `main_window_visible` (the C#
            // `Hide()`/`Show()` around Replay).
            let visible = recorder.main_window_visible();
            if window_visible != Some(visible) {
                window_visible = Some(visible);
                if visible {
                    let _ = win.show();
                } else {
                    let _ = win.hide();
                }
            }

            if refresh.replace(false) {
                refresh_window(&win, &state.borrow());
            }
        });
        tick
    };
    let _timers = (sched_timer, tick);

    match window.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("openrecorder: {e}");
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------------
// Document <-> record/play mirror
// ---------------------------------------------------------------------------

/// Copy the document collection into the [`RecorderApp`] collection so
/// PLAY/RECORD hotkeys and menu playback act on the loaded `.mcr`.
///
/// The recorder collection has no file parser, so PLAY MACRO commands are
/// kept verbatim — the document collection already inlined them at load,
/// producing the same flattened command list the C# `_commands` holds.
fn sync_recorder_collection(state: &Rc<RefCell<AppState>>, recorder: &RecorderApp) {
    let commands: Vec<eng::SharedCommand> = state.borrow().collection().commands().to_vec();
    recorder.with_collection_mut(|c| {
        c.clear();
        for cmd in commands {
            c.add(cmd);
        }
    });
}

// ---------------------------------------------------------------------------
// Window refresh (the `main_window.slint` in-property bundle)
// ---------------------------------------------------------------------------

/// Push [`AppState::menu_state`] + the command rows into the Slint shell.
/// Palette rail rows are plain Rust data until the ui-shell bead maps them
/// onto the generated `PaletteEntry` types — left at defaults here.
fn refresh_window(window: &ui::MainWindow, state: &AppState) {
    let ms = state.menu_state();
    window.set_undo_enabled(ms.undo_enabled);
    window.set_redo_enabled(ms.redo_enabled);
    window.set_has_commands(ms.has_commands);
    window.set_standard_toolbar_visible(ms.standard_toolbar_visible);
    window.set_insert_toolbar_visible(ms.insert_toolbar_visible);
    window.set_is_admin(ms.is_admin);
    window.set_is_licensed(ms.is_licensed);
    window.set_file_path(ms.file_path.as_str().into());
    window.set_recent_files(slint::ModelRc::new(slint::VecModel::from(
        ms.recent_files
            .iter()
            .map(|s| s.as_str().into())
            .collect::<Vec<slint::SharedString>>(),
    )));
    let rows = ui::command_list::rows_from_collection(state.collection());
    window.set_command_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
}

// ---------------------------------------------------------------------------
// Menu / ShowMe / playback-finished dispatch
// ---------------------------------------------------------------------------

/// Handle a [`MenuOutcome`]. Outcomes owned by the ui-shell/dialogs beads
/// are reported on stderr (they are unreachable dead-ends today, not silent
/// no-ops); the rest are wired.
fn handle_menu_outcome(
    outcome: MenuOutcome,
    action: &str,
    state: &Rc<RefCell<AppState>>,
    recorder: &RecorderApp,
    _window: &ui::MainWindow,
    refresh: &Rc<Cell<bool>>,
) {
    match outcome {
        MenuOutcome::Handled => refresh.set(true),
        MenuOutcome::Notify(text) => {
            eprintln!("openrecorder: {text}");
            refresh.set(true);
        }
        MenuOutcome::ShowMiscDialog(MiscDialog::Schedule) => {
            open_schedule_dialog(state);
        }
        MenuOutcome::Exit => {
            // C# `file.exit` runs the dirty-close prompt itself; the
            // confirm dialog is shell-bead work, so don't lose data.
            if state.borrow().dirty() {
                eprintln!(
                    "openrecorder: unsaved changes; close-confirm dialog pending (shell bead)"
                );
            } else {
                let _ = slint::quit_event_loop();
            }
        }
        MenuOutcome::Record(mode) => {
            // `begin_record_confirmed` already ran inside `menu_action`;
            // a pending overwrite confirm has no dialog yet — decline it
            // rather than leaving the recorder armed.
            if recorder.record_start(mode, None) == RecordStartOutcome::AwaitingConfirmation {
                recorder.cancel_record_start();
                eprintln!("openrecorder: record-overwrite confirm pending (shell bead)");
            }
            refresh.set(true);
        }
        MenuOutcome::ConfirmRecordOverwrite(_) => {
            // The AppState-level overwrite confirm has no dialog yet —
            // decline (C# default-safe answer is No/Cancel anyway).
            eprintln!("openrecorder: record-overwrite confirm pending (shell bead)");
        }
        MenuOutcome::ConfirmDiscard(_) => {
            eprintln!("openrecorder: discard-changes confirm pending (shell bead); cancelling");
        }
        _ => {
            eprintln!("openrecorder: menu action `{action}` needs the ui-shell/dialogs bead");
        }
    }
}

/// Second-instance `ShowMe` (C# `MainForm.ShowMe`): un-minimise/foreground
/// approximation via `show()`, then `OpenFile(LastOpenFile)` when a path
/// was forwarded. `autoplay`/`autoclose` are deliberately ignored —
/// `ShowMe` never replays — while `scheduler` is honoured as a documented
/// superset of the C# `LastOpenFile`-only payload.
fn handle_show_me(
    req: eng::ShowMeRequest,
    state: &Rc<RefCell<AppState>>,
    recorder: &RecorderApp,
    window: &ui::MainWindow,
    refresh: &Rc<Cell<bool>>,
) {
    let _ = window.show();
    if let Some(path) = req.path {
        if matches!(
            state.borrow_mut().open_file(&path),
            FileOutcome::Loaded { .. }
        ) {
            sync_recorder_collection(state, recorder);
            refresh.set(true);
        }
    }
    if req.scheduler {
        let outcome = state.borrow_mut().menu_action("tools.schedule");
        handle_menu_outcome(outcome, "tools.schedule", state, recorder, window, refresh);
    }
}

/// `frmPlay_PlaybackFinished` tail for the autoplay path: `_bAutoClose`
/// posts `WM_CLOSE` (-> `quit_event_loop`); otherwise the main window is
/// re-shown (`if (!_bAutoClose) this.Show()`).
fn on_playback_finished(autoplay: bool, autoclose: bool, window: &ui::MainWindow) {
    if autoplay && autoclose {
        let _ = slint::quit_event_loop();
    } else {
        let _ = window.show();
    }
}

/// Drain `PlaybackHost` requests. Blocking prompts get their C#-empty
/// defaults until the dialog shell lands (HeadlessHost answers identically:
/// `confirm -> false`, `prompt -> ""`/`default`).
fn service_ui_request(req: UiRequest) {
    match req {
        UiRequest::ShowMessage(text) => println!("{text}"),
        // Already on the UI thread (timer callback) — running inline is
        // exactly what `RunOnUiThread` means here.
        UiRequest::RunOnUiThread(action) => action(),
        UiRequest::ConfirmYesNo { text, reply } => {
            eprintln!(
                "openrecorder: playback confirm auto-declined (dialog shell pending): {text}"
            );
            let _ = reply.send(false);
        }
        UiRequest::PromptString { text, reply, .. } => {
            eprintln!("openrecorder: playback prompt auto-empty (dialog shell pending): {text}");
            let _ = reply.send(String::new());
        }
        UiRequest::PromptInt {
            text,
            default_value,
            reply,
        } => {
            eprintln!("openrecorder: playback prompt auto-default (dialog shell pending): {text}");
            let _ = reply.send(default_value);
        }
    }
}

// ---------------------------------------------------------------------------
// Scheduler entry (`/sched` and `tools.schedule`)
// ---------------------------------------------------------------------------

/// Port of `shedulerToolStripMenuItem_Click` -> `ScheduleForm.ShowDialog`
/// -> `SchedulerDialog` OK. The dialog's OK builds a
/// [`app::scheduler::ScheduledMacro`] from the [`ui::dialogs_misc::ScheduleSpec`]
/// and registers it: persisted to `scheduled.json` and applied through the
/// platform backend (launchd plist on macOS, `schtasks /create` on Windows —
/// the reference-design `ScheduledMacros` port; the original uses TaskService
/// COM, which has no Rust equivalent).
fn open_schedule_dialog(state: &Rc<RefCell<AppState>>) {
    let file_path = state.borrow().file_path().map(str::to_string);
    let form = match ui::ScheduleForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create schedule dialog: {e}");
            return;
        }
    };
    form.set_macro_file_path(file_path.unwrap_or_default().as_str().into());

    {
        let weak = form.as_weak();
        form.on_ok(move || {
            let Some(form) = weak.upgrade() else { return };
            let draft = ui::dialogs_misc::schedule_draft_from_form(&form);
            match draft.to_spec() {
                Ok(spec) => create_scheduled_task(&spec, &form.get_macro_file_path().to_string()),
                Err(e) => eprintln!("openrecorder: cannot schedule macro: {e:?}"),
            }
            let _ = form.hide();
        });
    }
    {
        let weak = form.as_weak();
        form.on_cancel(move || {
            if let Some(form) = weak.upgrade() {
                let _ = form.hide();
            }
        });
    }
    {
        let weak = form.as_weak();
        form.on_open_task_scheduler(move || {
            // C# `Process.Start("control.exe", "schedtasks")` /
            // xplat `open -a 'System Settings'` on macOS.
            #[cfg(windows)]
            {
                let _ = std::process::Command::new("control.exe")
                    .arg("schedtasks")
                    .spawn();
            }
            #[cfg(target_os = "macos")]
            {
                let _ = std::process::Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.loginitems")
                    .spawn();
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                eprintln!("openrecorder: no task scheduler on this platform");
            }
            if let Some(form) = weak.upgrade() {
                let _ = form.hide();
            }
        });
    }

    if let Err(e) = form.show() {
        eprintln!("openrecorder: cannot show schedule dialog: {e}");
    }
}

/// `tools.schedule` frequency -> the store's `Frequency` strings
/// (`Every` is the Hourly interval choice, like xplat `SchedulerDialog`).
fn scheduler_frequency(f: ui::dialogs_misc::ScheduleFrequency) -> app::scheduler::Frequency {
    use app::scheduler::Frequency as F;
    match f {
        ui::dialogs_misc::ScheduleFrequency::Daily => F::Daily,
        ui::dialogs_misc::ScheduleFrequency::Weekly => F::Weekly,
        ui::dialogs_misc::ScheduleFrequency::Monthly => F::Monthly,
        ui::dialogs_misc::ScheduleFrequency::OneTime => F::OneTime,
        ui::dialogs_misc::ScheduleFrequency::Every => F::Hourly,
    }
}

/// Create the scheduled task for `spec`: build the [`app::scheduler::ScheduledMacro`]
/// entry (the `SchedulerDialog` OK-click mapping), then `register` it —
/// upsert into `scheduled.json` by file path and apply the OS backend.
fn create_scheduled_task(spec: &ui::dialogs_misc::ScheduleSpec, macro_file_path: &str) {
    use app::scheduler::{ApplyOutcome, ScheduledMacro, ScheduledMacros, SchedulerEnv};

    if let Err(e) = spec.validate(macro_file_path) {
        eprintln!("openrecorder: cannot schedule macro: {e:?}");
        return;
    }
    let fr = spec.first_run;
    let entry = ScheduledMacro::at_first_run(
        macro_file_path,
        scheduler_frequency(spec.frequency),
        fr.year,
        fr.month,
        fr.day,
        fr.hour,
        fr.minute,
        spec.hours,
        spec.minutes,
    );
    let Some(mut store) = ScheduledMacros::platform_default() else {
        eprintln!("openrecorder: no config directory for scheduled macros");
        return;
    };
    store.load();
    match store.register(&entry, &SchedulerEnv::platform_default()) {
        ApplyOutcome::Applied => {}
        ApplyOutcome::SkippedMissingFile => {
            eprintln!("openrecorder: cannot schedule {}: file not found", entry.file)
        }
        ApplyOutcome::UnsupportedPlatform => {
            eprintln!("openrecorder: scheduled tasks unsupported on this platform")
        }
    }
}
