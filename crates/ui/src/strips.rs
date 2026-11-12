//! Glue between the engine (`PlaybackEngine` / `Recorder`) and the
//! `PlaybackStrip` / `RecordStrip` Slint windows — ports the UI-side state
//! updates `PlaybackForm.cs` and `RecordForm.cs` perform.
//!
//! The `.slint` files own pixels and callbacks; this module owns the
//! verbatim strings, the progress/count math and the button-state machine,
//! all unit-testable without a running engine or a display.
//!
//! C# references (xplat ports, which mirror the original reference code):
//! - `PlaybackForm.cs`: `NotifyStarted`, `PauseResume`, `OnEngineStopped`,
//!   `UpdatePlayCount`, the `ProgressChanged`/`PlaybackIterationChanged`/
//!   `StatusChanged`/`PlaybackFinished` handlers and `IPlaybackHost`.
//! - `RecordForm.cs`: `TogglePause`, `UpdatePauseText`, `StopRecording`
//!   (MouseUp -> trim clicks -> owner stop) and the tooltip strings.

use openrecorder_engine::{hotkey_string, PlaybackEvent, Settings};

/// Caption maximize state for the borderless main window. Maximizing
/// is implemented manually (work-area frame + saved restore rect)
/// because winit's macOS `zoom:` computes a wrong frame for borderless
/// windows and `isZoomed` constrains later `setFrame:` calls — so the
/// OS-level maximized flag is never set and this static +
/// `MainWindow.caption-max` carry the state instead.
pub static CAPTION_MAXIMIZED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// `playbackProgress.Maximum = 50` (PlaybackForm designer).
pub const PLAYBACK_PROGRESS_MAX: i32 = 50;
/// PlaybackForm: `ClientSize 547x44`, `Height = toolStrip1.Height` (31) on
/// Load; `Width = toolStrip1.Width` on every StatusText set. The bead's
/// verified effective size is 547x31.
pub const PLAYBACK_STRIP_WIDTH: i32 = 547;
pub const PLAYBACK_STRIP_HEIGHT: i32 = 31;
/// RecordForm: `ClientSize 268x30`, then `Width = toolStrip1.Width` (282)
/// and `Height = toolStrip1.Height` (31) on Load -> effective 282x31.
pub const RECORD_STRIP_WIDTH: i32 = 282;
pub const RECORD_STRIP_HEIGHT: i32 = 31;
/// RecordForm ctor runs BEFORE Load: `Left = Bounds.Width - Width` still
/// sees the designer `Width` (268), then Load grows the form to 282 —
/// the strip's right edge lands 14px past `Bounds.Width` (quirk kept).
pub const RECORD_STRIP_DESIGNER_WIDTH: i32 = 268;

// ---------- PlaybackForm progress / count math ----------

/// Port of the `engine.ProgressChanged` handler:
/// `num = total > 0 ? cur * Maximum / total + 1 : 0`, applied only while
/// `num <= Maximum` (otherwise the bar keeps its previous value — hence
/// `Option`: `None` means "don't touch the bar").
pub fn playback_progress_value(current: usize, total: usize) -> Option<i32> {
    // u128 so `current * 50` can't overflow on 32-bit targets — and the
    // compare stays in u128 so huge quotients can't wrap negative.
    let num = if total > 0 {
        current as u128 * PLAYBACK_PROGRESS_MAX as u128 / total as u128 + 1
    } else {
        0
    };
    (num <= PLAYBACK_PROGRESS_MAX as u128).then_some(num as i32)
}

/// Port of `PlaybackForm.UpdatePlayCount` / `lblPlayCount`:
/// `(PlaybackCount + 1)` plus `" of N"` when `NumberOfPlaybacks > 1`.
/// `playback_count` is the engine's 0-based `PlaybackCount`.
pub fn play_count_text(playback_count: i64, number_of_playbacks: i32) -> String {
    let mut text = (playback_count + 1).to_string();
    if number_of_playbacks > 1 {
        text += &format!(" of {number_of_playbacks}");
    }
    text
}

/// Same label for `PlaybackEvent::IterationChanged`, whose `iteration`
/// field is already the 1-based `PlaybackCount + 1` the engine emits.
pub fn iteration_count_text(iteration: usize, total_playbacks: i32) -> String {
    let mut text = iteration.to_string();
    if total_playbacks > 1 {
        text += &format!(" of {total_playbacks}");
    }
    text
}

// ---------- Strip placement (both forms share the ctor pattern) ----------

/// Shared strip origin: `Top = wa.Top`,
/// `Left = PlayRecFormsOnTheRight ? width_basis - strip_width : wa.Left`.
/// `width_basis` differs per form — see the wrappers below.
pub fn strip_origin(
    top: i32,
    left: i32,
    width_basis: i32,
    strip_width: i32,
    on_the_right: bool,
) -> (i32, i32) {
    let x = if on_the_right {
        width_basis - strip_width
    } else {
        left
    };
    (x, top)
}

/// PlaybackForm ctor: the right-edge basis is
/// `Screen.PrimaryScreen.WorkingArea.Width` (`wa.Width`), `Top = wa.Top`,
/// `Left = wa.Left` when not on the right.
pub fn playback_strip_origin(
    wa_left: i32,
    wa_top: i32,
    wa_width: i32,
    on_the_right: bool,
) -> (i32, i32) {
    strip_origin(
        wa_top,
        wa_left,
        wa_width,
        PLAYBACK_STRIP_WIDTH,
        on_the_right,
    )
}

/// `Screen.PrimaryScreen.WorkingArea` — `(left, top, width, height)` in
/// top-left-origin coordinates, the same units `screen_width()`
/// returns. `None` on unsupported platforms; callers then fall back to
/// the full screen rect (the previous approximation).
#[cfg(target_os = "macos")]
pub fn primary_working_area() -> Option<(i32, i32, i32, i32)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;
    // `mainScreen` is main-thread-only; callers run on the UI thread.
    let mtm = MainThreadMarker::new()?;
    let screen = NSScreen::mainScreen(mtm)?;
    let visible = screen.visibleFrame();
    let frame = screen.frame();
    // Cocoa screen coordinates are bottom-left origin; flip Y using the
    // main screen's full height (primary display, like C#
    // `Screen.PrimaryScreen`).
    let top = frame.size.height - visible.origin.y - visible.size.height;
    Some((
        visible.origin.x as i32,
        top as i32,
        visible.size.width as i32,
        visible.size.height as i32,
    ))
}

/// `SystemParametersInfo(SPI_GETWORKAREA)` — primary-monitor work area
/// (excludes the taskbar), top-left origin like `GetSystemMetrics`.
#[cfg(windows)]
pub fn primary_working_area() -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETWORKAREA,
    };
    let mut rc = RECT::default();
    // SAFETY: `rc` is a valid out-pointer; SPI_GETWORKAREA has no
    // preconditions and cannot meaningfully fail.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut rc as *mut RECT as *mut _, 0)
    };
    (ok != 0).then_some((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn primary_working_area() -> Option<(i32, i32, i32, i32)> {
    None
}

/// `(left, top, width)` for strip placement — `primary_working_area()`
/// with the full screen width as fallback. `screen_w` is the
/// `PlatformHost::screen_width()` value.
pub fn working_area_origin_extent(screen_w: i32) -> (i32, i32, i32) {
    primary_working_area()
        .map(|(l, t, w, _)| (l, t, w))
        .unwrap_or((0, 0, screen_w.max(0)))
}

/// RecordForm ctor — same shape but the right-edge basis is the quirk:
/// `Screen.PrimaryScreen.Bounds.Width` (FULL screen width, not the
/// working area). Preserved verbatim from the original.
pub fn record_strip_origin(
    wa_left: i32,
    wa_top: i32,
    screen_bounds_width: i32,
    on_the_right: bool,
) -> (i32, i32) {
    strip_origin(
        wa_top,
        wa_left,
        screen_bounds_width,
        // The ctor reads `Width` before Load resizes the form to 282.
        RECORD_STRIP_DESIGNER_WIDTH,
        on_the_right,
    )
}

// ---------- Tooltips ("Stop (Ctrl+Q)" style, xplat RecordForm/PlaybackForm) --

/// PlaybackForm tooltips: the C# `AutoToolTip` shows the button `Text`,
/// which `PlaybackForm_Load` mutates to `"<verb>(<hotkey>)"` — NO space
/// before the paren. The verb follows state: `"Pause"` while playing,
/// `"Resume"` while paused, `"Play"` after StopPlayback's
/// `Replace("Pause","Play")`.
pub fn playback_button_tips(settings: &Settings) -> (String, String) {
    (
        playback_pause_tip(false, false, settings),
        format!(
            "Stop({})",
            hotkey_string(settings.abort_play_key, settings.abort_play_key_mod)
        ),
    )
}

/// The play/pause button's tooltip for a given strip state — see
/// [`playback_button_tips`].
pub fn playback_pause_tip(paused: bool, finished: bool, settings: &Settings) -> String {
    let verb = if finished {
        "Play"
    } else if paused {
        "Resume"
    } else {
        "Pause"
    };
    format!(
        "{verb}({})",
        hotkey_string(settings.pause_play_key, settings.pause_play_key_mod)
    )
}

/// `tbtnExit.Text` = `"Close"` — its AutoToolTip is just `"Close"`.
pub const PLAYBACK_CLOSE_TIP: &str = "Close";

/// RecordForm tooltips: `"Pause recording (<record hotkey>)"` and
/// `"Stop recording (<abort-rec hotkey>)"`.
pub fn record_button_tips(settings: &Settings) -> (String, String) {
    (
        format!(
            "Pause recording ({})",
            hotkey_string(settings.record_key, settings.record_key_mod)
        ),
        format!(
            "Stop recording ({})",
            hotkey_string(settings.abort_rec_key, settings.abort_rec_key_mod)
        ),
    )
}

// ---------- PlaybackStripState ----------

/// Engine snapshot `PlaybackForm` reads live while handling events
/// (`IsPaused`, `PlaybackCount`, `Settings.NumberOfPlaybacks`,
/// `Settings.HidePlayWnd`). Passing it in keeps `apply_event` testable
/// without a `PlaybackEngine`.
#[derive(Debug, Clone)]
pub struct StripEnv {
    /// `Settings.NumberOfPlaybacks` (0 = infinite, >1 appends " of N").
    pub number_of_playbacks: i32,
    /// `PlaybackEngine.playback_count()` — 0-based iteration counter.
    pub playback_count: i64,
    /// `PlaybackEngine.is_paused()`.
    pub is_paused: bool,
    /// `PlaybackEngine.is_stopped()`.
    pub is_stopped: bool,
    /// `Settings.HidePlayWnd` — visibility while running/resumed.
    pub hide_play_wnd: bool,
}

impl StripEnv {
    /// Snapshot for tests / one-shot updates.
    pub fn new(number_of_playbacks: i32) -> Self {
        Self {
            number_of_playbacks,
            playback_count: 0,
            is_paused: false,
            is_stopped: false,
            hide_play_wnd: false,
        }
    }
}

/// Every dynamic `PlaybackStrip` property — mirrors the fields
/// `PlaybackForm` mutates. Feed it to the `.slint` component's in-properties.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackStripState {
    /// lblStatus.Text.
    pub status_text: String,
    /// playbackProgress.Value, 0..=50.
    pub progress_value: i32,
    /// lblPlayCount.Text ("-" until the first iteration event).
    pub play_count: String,
    /// `_engine.IsPaused` — with `finished`, drives the pause/play icon
    /// swap (`_btnPause.Image = _pauseImg` / `_playImg`).
    pub paused: bool,
    /// `OnEngineStopped` ran — pause button shows the "Play" icon and a
    /// click restarts playback (C# tbtnPlayPause_Click -> PauseResume ->
    /// Start). Cleared by `notify_started` / a fresh `StatusChanged`.
    pub finished: bool,
    /// tbtnPlayPause.Enabled.
    pub pause_enabled: bool,
    /// tbtnAbort.Enabled.
    pub abort_enabled: bool,
    /// tbtnExit.Enabled.
    pub exit_enabled: bool,
    /// Form Visible — C# toggles it on start/pause/resume/finish.
    pub visible: bool,
}

impl Default for PlaybackStripState {
    /// Designer defaults: status "Playing...", count "-", all buttons
    /// enabled, bar empty.
    fn default() -> Self {
        Self {
            status_text: "Playing...".to_string(),
            progress_value: 0,
            play_count: "-".to_string(),
            paused: false,
            finished: false,
            pause_enabled: true,
            abort_enabled: true,
            exit_enabled: true,
            visible: true,
        }
    }
}

impl PlaybackStripState {
    /// `PlaybackForm.NotifyStarted` — called by the glue when playback
    /// begins (C# `MainForm.Play`). `play_status` is `engine.play_status()`.
    pub fn notify_started(&mut self, play_status: &str, hide_play_wnd: bool) {
        self.status_text = play_status.to_string();
        self.pause_enabled = true;
        self.exit_enabled = false;
        self.abort_enabled = true;
        self.paused = false;
        self.finished = false;
        self.progress_value = 0;
        self.visible = !hide_play_wnd;
    }

    /// `IPlaybackHost.PausePlayWaitForUser` — status text, pause button and
    /// playback hotkeys disabled while a WAIT FOR USER command blocks.
    pub fn pause_play_wait_for_user(&mut self) {
        self.status_text = "Waiting for user...".to_string();
        self.pause_enabled = false;
    }

    /// `IPlaybackHost.ResumePlayWaitForUser`.
    pub fn resume_play_wait_for_user(&mut self, play_status: &str) {
        self.status_text = play_status.to_string();
        self.pause_enabled = true;
    }

    /// Apply one `PlaybackEvent` — ports the four `engine.* +=` handlers in
    /// the PlaybackForm ctor plus `OnEngineStopped` for `Finished`.
    /// `env` supplies the engine/settings reads the C# does inline.
    pub fn apply_event(&mut self, event: &PlaybackEvent, env: &StripEnv) {
        match event {
            PlaybackEvent::ProgressChanged { current, total } => {
                if let Some(value) = playback_progress_value(*current, *total) {
                    self.progress_value = value;
                }
            }
            PlaybackEvent::IterationChanged {
                iteration,
                total_playbacks,
            } => {
                self.play_count = iteration_count_text(*iteration, *total_playbacks);
            }
            PlaybackEvent::StatusChanged(status) => {
                self.status_text = status.clone();
                if self.finished {
                    // C# PauseResumePlayback -> StartPlayback resets the
                    // whole strip: progress bar, button enables and the
                    // pause icon (play_count is NOT reset — lblPlayCount
                    // only updates on the next iteration).
                    self.progress_value = 0;
                    self.pause_enabled = true;
                    self.abort_enabled = true;
                    self.exit_enabled = false;
                }
                // A live status means playback is running again — clears the
                // finished "Play" state (C# NotifyStarted/PauseResume paths).
                self.finished = false;
                self.paused = env.is_paused;
                // C# PausePlayback sets Visible = true, ResumePlayback sets
                // Visible = !HidePlayWnd — StatusChanged is the engine-side
                // signal for both (pause() emits PauseStatus, resume() emits
                // PlayStatus).
                self.visible = if env.is_paused {
                    true
                } else {
                    !env.hide_play_wnd
                };
            }
            PlaybackEvent::Finished { .. } => {
                // OnEngineStopped/StopPlayback: abort off, "Stopped.", play
                // icon, exit on, visible. lblPlayCount is NOT recomputed —
                // C# leaves the last iteration's text in place.
                self.abort_enabled = false;
                self.status_text = "Stopped.".to_string();
                self.paused = false;
                self.finished = true;
                self.exit_enabled = true;
                self.visible = true;
            }
        }
    }
}

// ---------- Native window chrome (PlaybackForm/RecordForm compatibility) ----------
//
// Both C# forms share the same chrome: `FormBorderStyle.None`,
// `TopMost = true`, `ShowInTaskbar = false`. Slint windows have no
// borderless/topmost/taskbar flags, so this goes through the platform
// window handle exposed by `slint::Window::window_handle()`
// (`raw-window-handle-06` feature, enabled in the workspace `slint`
// dependency).
//
// IMPORTANT: the raw handle only exists after the window manager has
// created the window — i.e. after at least one event-loop iteration
// following `show()`. Call [`apply_strip_chrome`] from a one-shot
// `slint::Timer` (see [`install_strip_chrome`]) rather than right after
// `ComponentHandle::new()`, or it will return `false`.

/// How long [`install_strip_chrome`] waits before the first attempt and
/// between retries — comfortably past the first event-loop iteration.
const CHROME_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(100);
/// Max deferred attempts — the handle should exist well before this.
const CHROME_MAX_ATTEMPTS: u8 = 10;

/// Apply the C# strip chrome (`FormBorderStyle.None` + `TopMost` +
/// `ShowInTaskbar=false`) to `window`'s native window. Returns `true`
/// when the platform chrome was applied, `false` when the raw handle is
/// unavailable (window not yet realised, unsupported platform/backend).
///
/// - Windows: clears `WS_CAPTION|WS_THICKFRAME|WS_MINIMIZEBOX|
///   WS_MAXIMIZEBOX|WS_SYSMENU` from `GWL_STYLE`, adds
///   `WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE|WS_EX_TOPMOST` to
///   `GWL_EXSTYLE`, then `SetWindowPos(..., SWP_FRAMECHANGED)`.
///   `WS_EX_TOOLWINDOW` is the `ShowInTaskbar=false` equivalent and
///   `WS_EX_NOACTIVATE` keeps the strip from stealing focus
///   (PlaybackForm/RecordForm never take activation).
/// - macOS: `NSWindow.styleMask = NSWindowStyleMaskBorderless |
///   NSWindowStyleMaskNonactivatingPanel` (the `CreateParams.ExStyle |=
///   WS_EX_NOACTIVATE` equivalent — the strip never activates the app)
///   and `NSWindow.level = NSFloatingWindowLevel` (the `TopMost`
///   equivalent; there is no taskbar concept). `ShowInTaskbar` is a
///   no-op.
/// - Other platforms: no-op returning `false`.
pub fn apply_strip_chrome(window: &slint::Window) -> bool {
    apply_strip_chrome_handle(&window.window_handle())
}

/// Deferred variant of [`apply_strip_chrome`]: retries on chained
/// `slint::Timer::single_shot`s until the raw window handle exists (or
/// [`CHROME_MAX_ATTEMPTS`] is exhausted). This is the form callers
/// should use — it must run on the UI thread, which `slint::Timer`
/// guarantees. Single-shots delete themselves after firing, so nothing
/// leaks or needs keeping alive.
pub fn install_strip_chrome<T: slint::ComponentHandle + 'static>(form: &T) {
    schedule_chrome_attempt(
        form.as_weak(),
        apply_strip_chrome_window,
        std::rc::Rc::new(std::cell::Cell::new(0)),
    );
}

fn schedule_chrome_attempt<T: slint::ComponentHandle + 'static>(
    weak: slint::Weak<T>,
    apply: fn(&slint::Window) -> bool,
    attempts: std::rc::Rc<std::cell::Cell<u8>>,
) {
    slint::Timer::single_shot(CHROME_RETRY_DELAY, move || {
        // Re-fetch `window().window_handle()` on every attempt: a
        // `WindowHandle` captured before the OS window exists resolves
        // to `HandleError::Unavailable` forever (the winit backend only
        // exposes the raw handle through the `HandleByRcRWH` fast path,
        // which is sampled once at `Window::window_handle()` time).
        let applied = weak
            .upgrade()
            .is_some_and(|form| apply(form.window()));
        if applied {
            return;
        }
        let n = attempts.get() + 1;
        attempts.set(n);
        if n < CHROME_MAX_ATTEMPTS {
            schedule_chrome_attempt(weak, apply, attempts);
        }
    });
}

fn apply_strip_chrome_window(window: &slint::Window) -> bool {
    apply_strip_chrome_handle(&window.window_handle())
}

fn apply_dialog_chrome_window(window: &slint::Window) -> bool {
    apply_dialog_chrome_handle(&window.window_handle(), false)
}

fn apply_fixed_dialog_chrome_window(window: &slint::Window) -> bool {
    apply_dialog_chrome_handle(&window.window_handle(), true)
}

/// Core of [`apply_strip_chrome`], split out so [`install_strip_chrome`]
/// can retry against a captured [`slint::WindowHandle`] (which is
/// `Clone` and does not borrow the window).
#[cfg(any(windows, target_os = "macos"))]
fn apply_strip_chrome_handle(handle: &slint::WindowHandle) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(rwh) = handle.window_handle() else {
        return false;
    };
    match rwh.as_raw() {
        #[cfg(windows)]
        RawWindowHandle::Win32(win) => chrome_win32(win.hwnd.get() as *mut core::ffi::c_void),
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(appkit) => chrome_appkit(appkit.ns_view.as_ptr()),
        _ => false,
    }
}

#[cfg(windows)]
fn chrome_win32(hwnd: *mut core::ffi::c_void) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE,
        SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CAPTION, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
    };
    let hwnd = hwnd as HWND;
    unsafe {
        // Borderless: FormBorderStyle.None drops caption + sizing frame
        // + the min/max/sysmenu buttons (a borderless WinForms form has
        // no non-client area at all).
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let new_style =
            style & !(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU);
        SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
        // TopMost + no-taskbar + no-activate.
        let exstyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let new_exstyle = exstyle | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_exstyle as isize);
        // SWP_FRAMECHANGED applies the new style/exstyle; NOZORDER keeps
        // the current z-order (WS_EX_TOPMOST alone raises it).
        SetWindowPos(
            hwnd,
            core::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
    true
}

#[cfg(target_os = "macos")]
fn chrome_appkit(ns_view: *mut core::ffi::c_void) -> bool {
    use objc2_app_kit::{NSFloatingWindowLevel, NSView, NSWindowStyleMask};
    // raw-window-handle exposes the NSView*, not the NSWindow* — walk up
    // via `-[NSView window]` (borrowed references only; both objects
    // outlive this call).
    unsafe {
        let view = &*(ns_view as *const NSView);
        let Some(window) = view.window() else {
            return false;
        };
        window.setStyleMask(
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        );
        window.setLevel(NSFloatingWindowLevel);
    }
    true
}

#[cfg(not(any(windows, target_os = "macos")))]
fn apply_strip_chrome_handle(_handle: &slint::WindowHandle) -> bool {
    // No portable chrome API on Linux (no taskbar concept; CSD
    // decorations are the window manager's). Documented in F4.
    false
}

// ---------- Dialog modal chrome ----------
//
// The C# edit/misc dialogs are `ShowDialog()` — modal: they sit above
// the owner and take keyboard focus. Slint windows are all modeless and
// share the normal window level, so a centred dialog can render *behind*
// the main window (observed: Welcome centred inside the main bounds was
// fully occluded — clicks/Esc never reached it). [`install_dialog_chrome`]
// approximates modality: raise the dialog above normal-level windows and
// give it key focus. It does NOT disable the owner window — that part of
// `ShowDialog` remains a documented gap.

/// Deferred [`apply_dialog_chrome`] with the same retry pattern as
/// [`install_strip_chrome`]. Call once per dialog `show()`.
///
/// Takes the component handle (not a `slint::Window`) because the raw
/// window handle is only obtainable *after* the OS window exists — a
/// `WindowHandle` captured before then permanently resolves to
/// `HandleError::Unavailable`. Each retry re-fetches
/// `window().window_handle()` on the upgraded handle so the
/// `HandleByRcRWH` fast path engages once winit has created the window.
pub fn install_dialog_chrome<T: slint::ComponentHandle + 'static>(form: &T) {
    schedule_chrome_attempt(
        form.as_weak(),
        apply_dialog_chrome_window,
        std::rc::Rc::new(std::cell::Cell::new(0)),
    );
}

/// [`install_dialog_chrome`] for the FixedDialog family — every C#
/// dialog except `EditCSharpForm` (the only `Sizable` form). See
/// [`apply_fixed_dialog_chrome`].
pub fn install_fixed_dialog_chrome<T: slint::ComponentHandle + 'static>(form: &T) {
    schedule_chrome_attempt(
        form.as_weak(),
        apply_fixed_dialog_chrome_window,
        std::rc::Rc::new(std::cell::Cell::new(0)),
    );
}

/// Apply modal-equivalent chrome to `window`'s native window. Returns
/// `true` when applied, `false` when the handle/backend is unavailable.
///
/// - macOS: `NSWindow.level = NSModalPanelWindowLevel` (8 — above
///   normal windows *and* the floating strips at level 3) then
///   `makeKeyAndOrderFront:` so the dialog takes keyboard focus, which
///   is what makes `DialogKeyScope` Esc/Enter bindings reachable.
/// - Windows: `HWND_TOPMOST` via `SetWindowPos` + `SetForegroundWindow`
///   (the closest cheap equivalent of a modal dialog's z-order/focus;
///   owner-disable is not replicated).
/// - Other platforms: `false`.
///
/// This is the *resizable* variant — for the one C# form whose
/// `FormBorderStyle` is `Sizable` (`EditCSharpForm`). Every other
/// dialog is FixedDialog/FixedSingle/FixedToolWindow and must go
/// through [`install_fixed_dialog_chrome`] instead.
pub fn apply_dialog_chrome(window: &slint::Window) -> bool {
    apply_dialog_chrome_handle(&window.window_handle(), false)
}

/// Fixed-size variant of [`apply_dialog_chrome`] — the C#
/// `FormBorderStyle.FixedDialog` equivalent (`FixedSingle` and
/// `FixedToolWindow` behave the same for our purposes): the window
/// loses its resize edge and min/max buttons, and `ShowInTaskbar=false`
/// maps to `WS_EX_TOOLWINDOW` on Windows.
///
/// - Windows: `GWL_STYLE` loses `WS_THICKFRAME|WS_MAXIMIZEBOX|
///   WS_MINIMIZEBOX`; `GWL_EXSTYLE` gains `WS_EX_TOOLWINDOW` (in
///   addition to the TOPMOST/foreground raise).
/// - macOS: `styleMask` loses `NSWindowStyleMaskResizable` and
///   `NSWindowStyleMaskMiniaturizable` (no green/yellow buttons), then
///   the same modal-level raise.
pub fn apply_fixed_dialog_chrome(window: &slint::Window) -> bool {
    apply_dialog_chrome_handle(&window.window_handle(), true)
}

#[cfg(any(windows, target_os = "macos"))]
fn apply_dialog_chrome_handle(handle: &slint::WindowHandle, fixed_size: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(rwh) = handle.window_handle() else {
        return false;
    };
    match rwh.as_raw() {
        #[cfg(windows)]
        RawWindowHandle::Win32(win) => {
            chrome_dialog_win32(win.hwnd.get() as *mut core::ffi::c_void, fixed_size)
        }
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(appkit) => {
            chrome_dialog_appkit(appkit.ns_view.as_ptr(), fixed_size)
        }
        _ => false,
    }
}

#[cfg(windows)]
fn chrome_dialog_win32(hwnd: *mut core::ffi::c_void, fixed_size: bool) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE,
        SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_EX_TOOLWINDOW,
        WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_THICKFRAME, HWND_TOPMOST, SetForegroundWindow,
    };
    let hwnd = hwnd as HWND;
    unsafe {
        if fixed_size {
            // FixedDialog/FixedSingle/FixedToolWindow: no sizing frame,
            // no min/max boxes. WS_CAPTION stays (the dialog still has a
            // title bar and close button).
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let new_style =
                style & !(WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX);
            SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
        }
        // HWND_TOPMOST = -1 (windows_sys exposes it as a constant).
        SetWindowPos(
            hwnd,
            HWND_TOPMOST as HWND,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let _ = SetForegroundWindow(hwnd);
        if fixed_size {
            // ShowInTaskbar=false -> tool window. Applied after the
            // TOPMOST raise; FRAMECHANGED re-reads both style words.
            let exstyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                (exstyle | WS_EX_TOOLWINDOW) as isize,
            );
            SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
    }
    true
}

#[cfg(target_os = "macos")]
fn chrome_dialog_appkit(ns_view: *mut core::ffi::c_void, fixed_size: bool) -> bool {
    use objc2_app_kit::{
        NSModalPanelWindowLevel, NSView, NSWindowStyleMask,
    };
    unsafe {
        let view = &*(ns_view as *const NSView);
        let Some(window) = view.window() else {
            return false;
        };
        if fixed_size {
            // FixedDialog & friends: MinimizeBox/MaximizeBox=false and a
            // non-sizable border. `styleMask` keeps Titled|Closable and
            // drops Resizable (green zoom) + Miniaturizable (yellow
            // minimize).
            let mask = window.styleMask()
                & !(NSWindowStyleMask::Resizable | NSWindowStyleMask::Miniaturizable);
            window.setStyleMask(mask);
        }
        window.setLevel(NSModalPanelWindowLevel);
        // `makeKeyAndOrderFront:` both raises and makes the dialog the
        // key window — required for key events (Esc/Enter) to reach the
        // DialogKeyScope inside it.
        window.makeKeyAndOrderFront(None);
    }
    true
}

#[cfg(not(any(windows, target_os = "macos")))]
fn apply_dialog_chrome_handle(_handle: &slint::WindowHandle, _fixed_size: bool) -> bool {
    false
}

/// C# `ShowMe`'s `TopMost` pulse (`MainForm.cs:520-522`): raise the
/// window and activate the app so a second-instance launch visibly
/// brings the recorder forward. Best-effort — returns `false` where no
/// native handle is available.
pub fn foreground_window(window: &slint::Window) -> bool {
    foreground_window_handle(&window.window_handle())
}

#[cfg(any(windows, target_os = "macos"))]
fn foreground_window_handle(handle: &slint::WindowHandle) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(rwh) = handle.window_handle() else {
        return false;
    };
    match rwh.as_raw() {
        #[cfg(windows)]
        RawWindowHandle::Win32(win) => foreground_win32(win.hwnd.get() as *mut core::ffi::c_void),
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(appkit) => foreground_appkit(appkit.ns_view.as_ptr()),
        _ => false,
    }
}

#[cfg(windows)]
fn foreground_win32(hwnd: *mut core::ffi::c_void) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, SetForegroundWindow,
    };
    let hwnd = hwnd as HWND;
    unsafe {
        // ASFW_ANY = (uint)-1: permit the foreground grab — the C#
        // TopMost pulse achieves the same via the z-order flicker.
        AllowSetForegroundWindow(u32::MAX);
        let _ = SetForegroundWindow(hwnd);
    }
    true
}

#[cfg(target_os = "macos")]
fn foreground_appkit(ns_view: *mut core::ffi::c_void) -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSView};
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    unsafe {
        let view = &*(ns_view as *const NSView);
        if let Some(window) = view.window() {
            window.makeKeyAndOrderFront(None);
        }
        // `activate` (the modern `activateIgnoringOtherApps: YES`
        // equivalent) — the C# TopMost toggle activates the app.
        NSApplication::sharedApplication(mtm).activate();
    }
    true
}

#[cfg(not(any(windows, target_os = "macos")))]
fn foreground_window_handle(_handle: &slint::WindowHandle) -> bool {
    false
}

/// Native minimize probe for the launcher's `MainForm_Resize` compatibility.
/// `slint::Window::is_minimized` is fed by winit, which does not report
/// miniaturize on macOS — read `NSWindow.isMiniaturized` directly there.
/// Windows already reports through `is_minimized`, so this is a no-op.
pub fn native_window_minimized(window: &slint::Window) -> bool {
    native_window_minimized_handle(&window.window_handle())
}

#[cfg(target_os = "macos")]
fn native_window_minimized_handle(handle: &slint::WindowHandle) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(rwh) = handle.window_handle() else {
        return false;
    };
    let RawWindowHandle::AppKit(appkit) = rwh.as_raw() else {
        return false;
    };
    unsafe {
        let view = &*(appkit.ns_view.as_ptr() as *const objc2_app_kit::NSView);
        view.window().is_some_and(|w| w.isMiniaturized())
    }
}

#[cfg(not(target_os = "macos"))]
fn native_window_minimized_handle(_handle: &slint::WindowHandle) -> bool {
    false
}

/// Non-client chrome (titlebar + borders) of a window in *physical* px.
/// `slint::Window::size()` reports the content size for natively-framed
/// windows but the whole rect for `no-frame` ones, so CenterParent-style
/// math must add this back or the dialog lands half a titlebar low.
/// macOS reads `NSWindow.frame` (points × scale factor); borderless
/// windows naturally measure 0. Other platforms return 0 until their
/// frame metrics are wired.
pub fn native_frame_extra(window: &slint::Window) -> (f32, f32) {
    native_frame_extra_handle(&window.window_handle(), window.size(), window.scale_factor())
}

#[cfg(target_os = "macos")]
fn native_frame_extra_handle(
    handle: &slint::WindowHandle,
    content: slint::PhysicalSize,
    scale_factor: f32,
) -> (f32, f32) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(rwh) = handle.window_handle() else {
        return (0.0, 0.0);
    };
    let RawWindowHandle::AppKit(appkit) = rwh.as_raw() else {
        return (0.0, 0.0);
    };
    // SAFETY: winit guarantees `ns_view` is a live NSView for the
    // lifetime of the window handle.
    unsafe {
        let view = &*(appkit.ns_view.as_ptr() as *const objc2_app_kit::NSView);
        let Some(nswin) = view.window() else {
            return (0.0, 0.0);
        };
        let f = nswin.frame().size;
        (
            f.width as f32 * scale_factor - content.width as f32,
            f.height as f32 * scale_factor - content.height as f32,
        )
    }
}

#[cfg(not(target_os = "macos"))]
fn native_frame_extra_handle(
    _handle: &slint::WindowHandle,
    _content: slint::PhysicalSize,
    _scale_factor: f32,
) -> (f32, f32) {
    (0.0, 0.0)
}

// ---------- RecordStripState ----------

/// Dynamic `RecordStrip` state — the original has no status text, only the
/// pause button's label follows `recorder.IsPaused`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RecordStripState {
    /// `_recorder.IsPaused` — drives `UpdatePauseText`.
    pub paused: bool,
}

impl RecordStripState {
    /// `RecordForm.UpdatePauseText` — verbatim button captions.
    pub fn pause_button_text(&self) -> &'static str {
        if self.paused {
            "Resume recording"
        } else {
            "Pause recording"
        }
    }

    /// `RecordForm.TogglePause`: paused -> `Resume()`, else
    /// `Pause()` + `TrimLastMouseClicks()` — returns the trim flag so the
    /// caller knows whether to call `trim_last_mouse_clicks` before pausing.
    /// (The actual recorder calls stay in the glue; this only encodes the
    /// branch + caption.)
    pub fn toggle_pause(&mut self) -> RecordPauseAction {
        if self.paused {
            self.paused = false;
            RecordPauseAction::Resume
        } else {
            self.paused = true;
            RecordPauseAction::PauseAndTrimClicks
        }
    }
}

/// What `RecordStripState::toggle_pause` decided — mirrors
/// `RecordForm.TogglePause`'s two branches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordPauseAction {
    /// `_recorder.Resume()`.
    Resume,
    /// `_recorder.Pause()` then `_recorder.TrimLastMouseClicks()`.
    PauseAndTrimClicks,
}

// ---------- Keepalive anchor ----------
//
// Slint quits the event loop when the last shown window hides:
// `WindowInner::hide` -> `release_keepalive` -> `quit_event_loop` when
// the keepalive count reaches zero. Legitimate flows hide EVERY window
// at once — spy-mode recording (`record_strip_visible == false` while
// `main_window_visible == false`) and the record/play window swap —
// so a permanent 1x1 anchor holds one keepalive for the app's lifetime.
// Its OS window is ordered out / hidden so nothing is visible; real
// exits still go through `quit_event_loop` (`close_app`), never through
// keepalive exhaustion.

slint::slint! {
    export component KeepAliveAnchor inherits Window {
        width: 1px;
        height: 1px;
    }
}

/// Show [`KeepAliveAnchor`] and hide its OS window while keeping the
/// Slint-side "shown" state (and therefore its keepalive). Returns the
/// component handle — the caller must keep it alive for the event
/// loop's lifetime. `None` when the window can't be created.
pub fn spawn_keepalive_anchor() -> Option<KeepAliveAnchor> {
    use slint::ComponentHandle;
    let anchor = KeepAliveAnchor::new().ok()?;
    anchor.show().ok()?;
    schedule_chrome_attempt(
        anchor.as_weak(),
        hide_anchor_window,
        std::rc::Rc::new(std::cell::Cell::new(0)),
    );
    Some(anchor)
}

/// Order the anchor's OS window out without touching Slint's
/// `strong_component_ref` — `Window::hide()` would release the
/// keepalive this window exists to hold.
#[cfg(any(windows, target_os = "macos"))]
fn hide_anchor_window(window: &slint::Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle();
    let Ok(rwh) = handle.window_handle() else {
        return false;
    };
    match rwh.as_raw() {
        #[cfg(windows)]
        RawWindowHandle::Win32(win) => hide_anchor_win32(win.hwnd.get() as *mut core::ffi::c_void),
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(appkit) => hide_anchor_appkit(appkit.ns_view.as_ptr()),
        _ => false,
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn hide_anchor_window(_window: &slint::Window) -> bool {
    // No portable "hide OS window only" API — on Linux the anchor stays
    // a 1x1 window (documented divergence; the keepalive still works).
    false
}

#[cfg(windows)]
fn hide_anchor_win32(hwnd: *mut core::ffi::c_void) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, SWP_FRAMECHANGED,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    let hwnd = hwnd as HWND;
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
        let exstyle = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
        ) as u32;
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (exstyle | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
        );
        SetWindowPos(
            hwnd,
            core::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
    true
}

#[cfg(target_os = "macos")]
fn hide_anchor_appkit(ns_view: *mut core::ffi::c_void) -> bool {
    use objc2_app_kit::{NSView, NSWindowStyleMask};
    unsafe {
        let view = &*(ns_view as *const NSView);
        let Some(window) = view.window() else {
            return false;
        };
        window.setStyleMask(NSWindowStyleMask::Borderless);
        window.setAlphaValue(0.0);
        window.setIgnoresMouseEvents(true);
        window.orderOut(None);
    }
    true
}

// ---------- Caption maximize geometry (shared main window + sizable dialogs) ----------

/// Apply the manual-maximize work-area rect. On macOS we go through
/// `NSWindow.setFrame` directly: `slint::Window::set_size` lost the
/// request for this borderless window and AppKit move/resize
/// notifications keep winit/Slint bookkeeping in sync. Elsewhere the
/// normal position/size calls are enough.
#[cfg(target_os = "macos")]
pub fn apply_max_rect(w: &slint::Window, x: f32, y: f32, pw: f32, ph: f32) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;
    let Some(nswin) = ns_window_of(w) else { return };
    let Some(mtm) = MainThreadMarker::new() else { return };
    let screens = NSScreen::screens(mtm);
    if screens.count() == 0 {
        return;
    }
    // `x/y/w/h` are logical points in top-left-origin space; AppKit
    // frames are bottom-left origin relative to the primary screen.
    let primary_h = screens.objectAtIndex(0).frame().size.height as f32;
    let cocoa_y = primary_h as f64 - (y as f64 + ph as f64);
    let frame = objc2_foundation::NSRect::new(
        objc2_foundation::NSPoint::new(x as f64, cocoa_y),
        objc2_foundation::NSSize::new(pw as f64, ph as f64),
    );
    nswin.setFrame_display(frame, true);
}

#[cfg(not(target_os = "macos"))]
pub fn apply_max_rect(w: &slint::Window, x: f32, y: f32, pw: f32, ph: f32) {
    let sf = w.scale_factor();
    w.set_position(slint::PhysicalPosition::new(
        (x * sf) as i32,
        (y * sf) as i32,
    ));
    w.set_size(slint::WindowSize::Logical(slint::LogicalSize::new(
        pw, ph,
    )));
}

/// Resolve the backing `NSWindow` for native frame control.
#[cfg(target_os = "macos")]
fn ns_window_of(
    w: &slint::Window,
) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = w.window_handle();
    let Ok(h) = handle.window_handle() else {
        return None;
    };
    if let RawWindowHandle::AppKit(a) = h.as_raw() {
        // SAFETY: winit guarantees `ns_view` is a live NSView for the
        // lifetime of the window handle.
        let view = unsafe { &*(a.ns_view.as_ptr() as *const objc2_app_kit::NSView) };
        view.window()
    } else {
        None
    }
}

/// `NSScreen.visibleFrame` (menu bar / dock excluded) of the display
/// containing the window center, in logical top-left-origin coords —
/// the target rect for a Windows-style maximize. Returns `None` off
/// macOS or when AppKit is unavailable.
#[cfg(target_os = "macos")]
fn work_area_logical(w: &slint::Window) -> Option<(f32, f32, f32, f32)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;
    let mtm = MainThreadMarker::new()?;
    let pos = w.position();
    let size = w.size();
    let sf = w.scale_factor();
    let cx = pos.x as f32 / sf + size.width as f32 / sf / 2.0;
    let cy = pos.y as f32 / sf + size.height as f32 / sf / 2.0;
    let screens = NSScreen::screens(mtm);
    let n = screens.count();
    if n == 0 {
        return None;
    }
    // Cocoa y is bottom-left origin relative to the primary display;
    // index 0 of `NSScreen.screens` is the primary (menu bar) screen.
    let primary_h = screens.objectAtIndex(0).frame().size.height;
    for i in 0..n {
        let s = screens.objectAtIndex(i);
        let vf = s.visibleFrame();
        let top = primary_h - vf.origin.y - vf.size.height;
        let (x0, y0) = (vf.origin.x, top);
        let (x1, y1) = (x0 + vf.size.width, y0 + vf.size.height);
        if cx >= x0 as f32 && cx < x1 as f32 && cy >= y0 as f32 && cy < y1 as f32
        {
            return Some((
                x0 as f32,
                y0 as f32,
                vf.size.width as f32,
                vf.size.height as f32,
            ));
        }
    }
    None
}

#[cfg(not(any(target_os = "macos", windows)))]
fn work_area_logical(_w: &slint::Window) -> Option<(f32, f32, f32, f32)> {
    None
}

/// Work-area rect `(x, y, w, h)` in logical top-left-origin coords for
/// the caption maximize target — the display containing the window
/// center on macOS, the primary-monitor work area on Windows.
pub fn caption_work_area(w: &slint::Window) -> Option<(f32, f32, f32, f32)> {
    #[cfg(target_os = "macos")]
    {
        work_area_logical(w)
    }
    #[cfg(windows)]
    {
        let _ = w;
        primary_working_area().map(|(l, t, ww, hh)| (l as f32, t as f32, ww as f32, hh as f32))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = w;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openrecorder_engine::HotkeyModifiers;

    fn settings() -> Settings {
        Settings::default()
    }

    // ---- progress math (PlaybackForm ProgressChanged handler) ----

    #[test]
    fn progress_value_scales_to_fifty() {
        // cur=5,total=10 -> 5*50/10+1 = 26
        assert_eq!(playback_progress_value(5, 10), Some(26));
        // cur=0 -> 1 (the +1 quirk)
        assert_eq!(playback_progress_value(0, 10), Some(1));
        // cur=total -> 51 > Maximum -> don't update
        assert_eq!(playback_progress_value(10, 10), None);
        // total == 0 -> 0
        assert_eq!(playback_progress_value(3, 0), Some(0));
    }

    #[test]
    fn progress_value_never_exceeds_max() {
        assert_eq!(playback_progress_value(1, 1), None);
        assert_eq!(playback_progress_value(usize::MAX, 1), None);
    }

    // ---- play count label (UpdatePlayCount) ----

    #[test]
    fn play_count_single_playback() {
        assert_eq!(play_count_text(0, 1), "1");
        assert_eq!(play_count_text(4, 1), "5");
        // NumberOfPlaybacks <= 1 -> no suffix (0 = infinite, 1 = once)
        assert_eq!(play_count_text(2, 0), "3");
        assert_eq!(play_count_text(2, -3), "3");
    }

    #[test]
    fn play_count_looping_appends_total() {
        assert_eq!(play_count_text(0, 3), "1 of 3");
        assert_eq!(play_count_text(2, 3), "3 of 3");
    }

    #[test]
    fn iteration_count_uses_event_iteration() {
        // IterationChanged.iteration is already count+1.
        assert_eq!(iteration_count_text(1, 1), "1");
        assert_eq!(iteration_count_text(2, 5), "2 of 5");
    }

    // ---- placement ----

    #[test]
    fn playback_origin_left_and_right() {
        // wa: left=0, top=0, width=1920; not on right -> (0,0)
        assert_eq!(playback_strip_origin(0, 0, 1920, false), (0, 0));
        // on right -> 1920 - 547 = 1373 (WorkingArea.Width basis)
        assert_eq!(playback_strip_origin(0, 0, 1920, true), (1373, 0));
        // non-zero working-area origin is preserved on the left side
        // (wa_left=30, wa_top=40 -> x=30, y=40)
        assert_eq!(playback_strip_origin(30, 40, 1880, false), (30, 40));
    }

    #[test]
    fn record_origin_uses_screen_bounds_quirk() {
        // RecordForm basis is Bounds.Width (full screen), e.g. 1920 even
        // though the working area is narrower (taskbar/dock). The ctor
        // subtracts the DESIGNER width (268) — Load later grows the form
        // to 282, so the right edge lands 14px past the screen edge.
        assert_eq!(record_strip_origin(0, 0, 1920, true), (1920 - 268, 0));
        assert_eq!(record_strip_origin(0, 0, 1920, false), (0, 0));
    }

    // ---- tooltips ----

    #[test]
    fn playback_tips_include_hotkeys() {
        let s = settings(); // defaults: pause=Ctrl+P, abort=Ctrl+Q
        let (pause, stop) = playback_button_tips(&s);
        // C# `Text + "(" + hk + ")"` — no space before the paren.
        assert_eq!(pause, "Pause(Ctrl+P)");
        assert_eq!(stop, "Stop(Ctrl+Q)");
    }

    #[test]
    fn record_tips_include_hotkeys() {
        let mut s = settings(); // record=Ctrl+R, abort_rec=Ctrl+Q
        let (pause, stop) = record_button_tips(&s);
        assert_eq!(pause, "Pause recording (Ctrl+R)");
        assert_eq!(stop, "Stop recording (Ctrl+Q)");
        s.record_key_mod = HotkeyModifiers::NONE;
        assert_eq!(record_button_tips(&s).0, "Pause recording (R)");
    }

    // ---- PlaybackStripState ----

    #[test]
    fn notify_started_resets_and_hides() {
        let mut st = PlaybackStripState {
            abort_enabled: false,
            exit_enabled: true,
            progress_value: 42,
            paused: true,
            finished: true,
            visible: true,
            ..Default::default()
        };
        st.notify_started("Playing... Ctrl+Q to abort, Ctrl+P to pause", true);
        assert_eq!(
            st.status_text,
            "Playing... Ctrl+Q to abort, Ctrl+P to pause"
        );
        assert!(st.pause_enabled && st.abort_enabled);
        assert!(!st.exit_enabled);
        assert!(!st.paused && !st.finished);
        assert_eq!(st.progress_value, 0);
        assert!(!st.visible); // HidePlayWnd
    }

    #[test]
    fn apply_progress_and_iteration_events() {
        let mut st = PlaybackStripState::default();
        let env = StripEnv::new(3);
        st.apply_event(
            &PlaybackEvent::ProgressChanged {
                current: 1,
                total: 4,
            },
            &env,
        );
        assert_eq!(st.progress_value, 13); // 1*50/4+1
        st.apply_event(
            &PlaybackEvent::IterationChanged {
                iteration: 2,
                total_playbacks: 3,
            },
            &env,
        );
        assert_eq!(st.play_count, "2 of 3");
        st.apply_event(
            &PlaybackEvent::StatusChanged("Paused. Ctrl+P to resume, Ctrl+Q to abort".into()),
            &StripEnv {
                is_paused: true,
                ..StripEnv::new(3)
            },
        );
        assert_eq!(st.status_text, "Paused. Ctrl+P to resume, Ctrl+Q to abort");
        assert!(st.paused); // paused -> play icon via slint `paused` prop
        assert!(st.visible); // paused -> Visible = true

        // Resume clears the icon state again (C# Image = _pauseImg).
        st.apply_event(
            &PlaybackEvent::StatusChanged("Playing... Ctrl+Q to abort, Ctrl+P to pause".into()),
            &StripEnv::new(3),
        );
        assert!(!st.paused && !st.finished);
    }

    #[test]
    fn finished_event_runs_on_engine_stopped() {
        let mut st = PlaybackStripState::default();
        st.notify_started("Playing...", false);
        let env = StripEnv {
            playback_count: 2,
            number_of_playbacks: 5,
            is_stopped: true,
            ..StripEnv::new(5)
        };
        st.apply_event(&PlaybackEvent::Finished { last_cmd_played: 7 }, &env);
        assert_eq!(st.status_text, "Stopped.");
        assert!(!st.abort_enabled);
        assert!(st.exit_enabled);
        assert!(st.finished && !st.paused); // -> play icon
        assert!(st.visible);
        // C# StopPlayback never calls UpdatePlayCount — the label keeps
        // the last iteration's text ("-" here since none ran).
        assert_eq!(st.play_count, "-");
    }

    #[test]
    fn wait_for_user_disables_pause_button() {
        let mut st = PlaybackStripState::default();
        st.pause_play_wait_for_user();
        assert_eq!(st.status_text, "Waiting for user...");
        assert!(!st.pause_enabled);
        st.resume_play_wait_for_user("Playing...");
        assert_eq!(st.status_text, "Playing...");
        assert!(st.pause_enabled);
    }

    // ---- RecordStripState ----

    #[test]
    fn record_pause_text_follows_state() {
        let mut st = RecordStripState::default();
        assert_eq!(st.pause_button_text(), "Pause recording");
        assert_eq!(st.toggle_pause(), RecordPauseAction::PauseAndTrimClicks);
        assert_eq!(st.pause_button_text(), "Resume recording");
        assert_eq!(st.toggle_pause(), RecordPauseAction::Resume);
        assert_eq!(st.pause_button_text(), "Pause recording");
    }
}
