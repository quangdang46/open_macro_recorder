use std::any::Any;

use crate::primitives::{HotkeyModifiers, KeyboardEventType, MouseEventCodes, Rect};

/// Result of `PlatformHost::capture_screen_rgb24`: packed 24bpp RGB bytes,
/// 3 bytes per pixel R,G,B, row-major, top-left origin (mirrors the C#
/// `(int Width, int Height, byte[] Rgb24)` tuple).
///
/// ORIGIN CONTRACT: pixel (0,0) of `rgb24` MUST be the top-left pixel of
/// the `Rect` passed to [`PlatformHost::capture_screen_rgb24`] — the
/// buffer carries no origin field, so `find_pixel`/`search_bitmap` label
/// matches as `requested_origin + index` and backends that cannot honor
/// the exact rect MUST return `None` rather than a clamped/shifted image
/// (a shifted capture would place the cursor at wrong coordinates with
/// no error). w9-low-triage screen-image F3: documented contract only —
/// chosen over adding an origin field or debug_assert (cheapest faithful
/// option; all engine call sites already pass regions the backends honor).
#[derive(Debug, Clone)]
pub struct ScreenCaptureRgb24 {
    pub width: i32,
    pub height: i32,
    pub rgb24: Vec<u8>,
}

/// RAII handle returned by `PlatformHost::watch_any_input`. Dropping it must
/// stop the watch (port of the `IDisposable` returned by `Host.WatchAnyInput`).
pub trait InputWatch: Send {}

impl<T: Send> InputWatch for T {}

/// Port of the `Host` static delegate bag (Host.cs): every OS service the
/// engine needs, with `None`-equivalent defaults so unsupported operations
/// are no-ops / empty results — matching the C# `?.Invoke()` null checks.
/// All coordinates are global screen pixels, top-left origin.
///
/// Every method takes `&self` (the C# bag is a static delegate set with no
/// locks): implementations keep mutable state behind interior mutability so
/// the engine can share one `Arc<dyn PlatformHost>` between the playback
/// worker and the mouse-poll thread without a mutex serialising them.
pub trait PlatformHost: Send + Sync {
    // ---- cursor / mouse ----
    fn set_cursor_pos(&self, _x: i32, _y: i32) {}
    fn get_cursor_pos(&self) -> Option<(i32, i32)> {
        None
    }
    /// Inject a mouse button/wheel event at the current cursor position.
    /// `delta` is the wheel delta in WHEEL_DELTA (120) units already applied.
    fn send_mouse_button(&self, _code: MouseEventCodes, _delta: i32) {}
    fn mouse_buttons_swapped(&self) -> bool {
        false
    }

    // ---- keyboard ----
    /// Inject a key event; `vk` is a Windows virtual-key code.
    fn send_key(&self, _vk: i32, _event: KeyboardEventType) {}
    /// Port of the Win32 `keybd_event` calls in `MacroCommand.SendControlV`
    /// (`WinApi.keybd_event(vk, 0, flags, 0)`): `KEYEVENTF_EXTENDEDKEY`
    /// (flags bit 0) is forced on EVERY event — including 'V' (0x56),
    /// which is NOT in the normal extended-VK ranges that
    /// [`send_key`](Self::send_key) uses — and the scan code argument is
    /// always 0 (`bScan=0`). `keybd_event` itself lowers to `SendInput`
    /// with `wScan = bScan` and no `KEYEVENTF_SCANCODE`, so the scan code
    /// is ignored by the system either way; 0 matches the original
    /// argument exactly.
    ///
    /// The default forwards to [`send_key`](Self::send_key): backends
    /// without a `keybd_event` distinction (macOS CGEvent posting already
    /// emits the equivalent modifier+key chord, headless, mock) keep
    /// working unchanged. The Windows backend overrides this to emit the
    /// forced-extended/zero-scan `KEYBDINPUT`s faithfully.
    fn send_keybd_event(&self, vk: i32, event: KeyboardEventType) {
        self.send_key(vk, event);
    }
    /// VK code of the "primary" shortcut modifier used by the clipboard
    /// chords (`SendControlV`: the C# original hardcodes VK_LCONTROL).
    /// Defaults to VK_LCONTROL; macOS overrides to VK_LWIN so the chord
    /// becomes Cmd+V (kVK_Command) — Control+V is not paste on macOS.
    fn shortcut_modifier_vk(&self) -> i32 {
        0xA2 // VK_LCONTROL
    }
    /// Register a global hotkey; callback fires on the host's input thread.
    /// Implementations MUST contain panics in the callback — it may run
    /// on an input-hook/tap thread where unwinding is UB (Windows/macOS
    /// backends already wrap dispatch in `catch_unwind`).
    fn try_register_hotkey(
        &self,
        _vk: i32,
        _mods: HotkeyModifiers,
        _on_press: Box<dyn FnMut() + Send>,
    ) -> bool {
        false
    }
    fn unregister_hotkey(&self, _vk: i32, _mods: HotkeyModifiers) {}
    fn unregister_hotkeys(&self) {}
    /// Watch for any user input; the callback fires once on the first event.
    /// Returning `None` means unsupported (C# `WatchAnyInput` null).
    fn watch_any_input(&self, _on_input: Box<dyn FnMut() + Send>) -> Option<Box<dyn InputWatch>> {
        None
    }

    // ---- clipboard (text) ----
    fn clipboard_get_text(&self) -> Option<String> {
        None
    }
    fn clipboard_set_text(&self, _text: &str) {}
    fn clipboard_clear(&self) {}
    /// Snapshot/restore of ALL clipboard formats (opaque payload). `None`
    /// means unsupported; ClipboardHelper falls back to text-only.
    fn clipboard_snapshot_formats(&self) -> Option<Box<dyn Any + Send>> {
        None
    }
    fn clipboard_restore_formats(&self, _snapshot: Box<dyn Any + Send>) {}

    // ---- screen ----
    /// Absolute right/bottom clamp bound. On Windows this is the PRIMARY
    /// display size (`Screen.PrimaryScreen.Bounds` compatibility); on macOS the
    /// monitor-union edge (documented C6/AE2 improvement). Engine clamps
    /// (`FIND PIXEL`/`IF PIXEL` full-screen defaults) consume this; UI
    /// placement code that needs primary-display semantics must use
    /// [`primary_screen_width`](Self::primary_screen_width) instead.
    fn screen_width(&self) -> i32 {
        0
    }
    fn screen_height(&self) -> i32 {
        0
    }
    /// C# `Screen.PrimaryScreen.Bounds` width/height — the MAIN display
    /// only, 0-origin. Window centering, strip placement and overlay
    /// sizing use these; they must NOT see secondary-monitor extents.
    /// Defaults to [`screen_width`](Self::screen_width) for backends
    /// where the primary display is the only display (Windows
    /// `GetSystemMetrics`, headless).
    fn primary_screen_width(&self) -> i32 {
        self.screen_width()
    }
    fn primary_screen_height(&self) -> i32 {
        self.screen_height()
    }
    /// Capture `rect` (global screen coords, top-left origin) as packed
    /// RGB24. See [`ScreenCaptureRgb24`] for the origin-preservation
    /// contract: the returned buffer's (0,0) pixel is `rect`'s top-left;
    /// partial/unhonorable captures return `None`, never a shifted image.
    fn capture_screen_rgb24(&self, _rect: Rect) -> Option<ScreenCaptureRgb24> {
        None
    }
    /// Single pixel as 0xRRGGBB.
    fn get_pixel_rgb(&self, _x: i32, _y: i32) -> Option<u32> {
        None
    }
    fn get_foreground_window_rect(&self) -> Option<Rect> {
        None
    }
    /// Tri-state port of the C# `GetForegroundWindow` + `GetWindowRect`
    /// pair: `None` = no foreground window (HWND 0), `Some(None)` = window
    /// exists but the rect query failed, `Some(Some(rect))` = success.
    /// `MouseCommand` needs the distinction: C# moves absolutely when there
    /// is no window but does NOT move at all when `GetWindowRect` fails.
    /// The default collapses both failure modes to `None`.
    fn foreground_window_rect_strict(&self) -> Option<Option<Rect>> {
        self.get_foreground_window_rect().map(Some)
    }
    /// True when the foreground window is the desktop, taskbar/Dock, or this
    /// app itself — recording falls back to absolute coords for those.
    fn is_foreground_window_special(&self) -> bool {
        false
    }

    // ---- windows ----
    /// Titles of visible top-level windows (window-picker combos).
    fn window_titles(&self) -> Vec<String> {
        Vec::new()
    }
    fn foreground_window_title(&self) -> Option<String> {
        None
    }
    /// True if a window whose title matches exists.
    fn window_exists(&self, _title: &str, _treat_as_regex: bool) -> bool {
        false
    }
    fn close_window_by_title(&self, _title: &str, _treat_as_regex: bool) {}
    fn switch_to_window_by_title(&self, _title: &str, _treat_as_regex: bool) {}
    /// `state`: 0 normal, 1 minimized, 2 maximized (original codes). `rect` is
    /// applied only for the normal state; `None` = change state without
    /// moving/resizing.
    fn set_window_rect_by_title(
        &self,
        _title: &str,
        _treat_as_regex: bool,
        _state: i32,
        _rect: Option<Rect>,
    ) {
    }
    /// `WinApi.GetHWndByCaption` + `GetWindowState` + `GetWndPosition` —
    /// the `EditMoveWndForm.btnGetWndPos` probe. `caption` uses the
    /// button's hardcoded non-regex match (OrdinalIgnoreCase equality or
    /// `Like` wildcard — NOT the dialog's TreatAsRegex checkbox).
    /// Returns `(state, rect)` with `state` in the stored
    /// `MoveWindowCommand.state` codes (0 normal, 1 minimized,
    /// 2 maximized); `rect` is the window bounds and is only applied
    /// for the normal state, like the C# early returns.
    /// `None` = no matching window.
    fn window_info_by_title(&self, _caption: &str) -> Option<(i32, Rect)> {
        None
    }

    // ---- processes ----
    fn process_exists(&self, _name: &str, _treat_as_regex: bool) -> bool {
        false
    }
    /// `btnTest_Click`-safe variant of [`process_exists`](Self::process_exists):
    /// `None` where the C# `FindProcessByName` throws (invalid regex
    /// pattern) — `BaseEditIfForm.btnTest_Click`'s catch-all maps it to
    /// "Error. Could not test the IF command." An empty stripped name
    /// does NOT throw: .NET's full-scan fallback matches every process
    /// (wave-39 BB-fix). The default wraps `process_exists` in
    /// `catch_unwind`; the real backends override with the
    /// non-panicking matcher so the panic hook stays silent.
    fn process_exists_checked(&self, name: &str, treat_as_regex: bool) -> Option<bool> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.process_exists(name, treat_as_regex)
        }))
        .ok()
    }
    /// Running process names without the ".exe" suffix — feeds the
    /// EditWaitProcessForm dropdown (C# `Process.GetProcesses().Select(
    /// p => p.ProcessName)`). Default empty like the other unsupported ops.
    fn process_names(&self) -> Vec<String> {
        Vec::new()
    }

    // ---- misc ----
    fn is_wait_cursor(&self) -> bool {
        false
    }
    fn open_url(&self, _url: &str) {}
    /// `OPEN WEBSITE` error surface: the C# `Process.Start(url)` throws
    /// `Win32Exception` on launch failure (unhandled -> engine error).
    /// Defaults to assuming success — UI link paths use `open_url` and
    /// don't need the check; only the command calls this.
    fn open_url_checked(&self, url: &str) -> Result<(), String> {
        self.open_url(url);
        Ok(())
    }
    /// `run_as_admin` is ignored on platforms without an equivalent.
    fn open_file(&self, _path: &str, _arguments: &str, _run_as_admin: bool) {}
    /// 1=shutdown 2=reboot 0=logout (original ShutdownSystem codes).
    fn shutdown_system(&self, _code: i32) {}
    fn lock_workstation(&self) {}
    /// Millisecond tick count; only deltas are meaningful. Defaults to a
    /// monotonic `Instant` clock — epoch millis can step backward on an
    /// NTP correction, which would corrupt recorded DELAYs on hosts that
    /// use this default (HeadlessHost/Linux, tests).
    fn tick_count(&self) -> i64 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_millis() as i64
    }
    /// winmm timeBeginPeriod/timeEndPeriod — raises timer resolution during
    /// playback. No-op on non-Windows.
    fn time_begin_period(&self, _ms: u32) {}
    fn time_end_period(&self, _ms: u32) {}
    /// Block/unblock physical keyboard+mouse input (Win32 BlockInput).
    /// Returns whether the call succeeded; default false = unsupported.
    fn block_input(&self, _block: bool) -> bool {
        false
    }
    /// Tick count of the last input event WE injected (playback). Used by the
    /// pause-on-mouse poller to ignore self-inflicted cursor moves.
    fn last_injected_input_ms(&self) -> i64 {
        0
    }
    /// Connect a dial-up/VPN entry by name (RASConnect command).
    fn connect_vpn(&self, _name: &str) {}
}

/// Port of `IPlaybackHost` (MacroCommand.cs): callbacks the playback engine
/// needs from the UI host. Kept separate from `PlatformHost` exactly like the
/// C# split between the static `Host` bag and `PlayList.Host`.
pub trait PlaybackHost: Send {
    fn is_stopped(&self) -> bool;
    fn pause_playback(&mut self);
    fn resume_playback(&mut self);
    fn stop_playback(&mut self);
    fn pause_play_wait_for_user(&mut self);
    fn resume_play_wait_for_user(&mut self);
    fn show_message(&self, _text: &str) {}
    /// `MessageBox.Show(text, caption)` — `show_message` with an explicit
    /// C# caption. Defaults to `show_message` (caption dropped) so mock
    /// hosts keep recording the text.
    fn show_message_captioned(&self, text: &str, _caption: &str) {
        self.show_message(text);
    }
    /// `TopMostMessageBox` — the C# `MESSAGE BOX` command's modal OK
    /// dialog BLOCKS the playback thread until dismissed. Hosts with a
    /// real UI should block on a reply channel like `confirm_yes_no`;
    /// the default falls back to the non-blocking `show_message`.
    fn show_message_blocking(&self, text: &str) {
        self.show_message(text);
    }
    /// Yes/No dialog; returns true on Yes.
    fn confirm_yes_no(&self, _text: &str) -> bool {
        false
    }
    fn prompt_string(&self, _text: &str, _multiline: bool) -> String {
        String::new()
    }
    fn prompt_int(&self, _text: &str, default_value: i32) -> i32 {
        default_value
    }
    /// Marshal work onto the UI thread (no-op if already there).
    fn run_on_ui_thread(&self, _action: Box<dyn FnOnce() + Send>) {}
}
