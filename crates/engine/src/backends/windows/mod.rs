//! Windows backend for `PlatformHost` (+ `InputRecorder` via [`WinInputRecorder`]).
//!
//! Port of `WindowsBackend.cs` / `WindowsInput.cs`:
//! - input injection: `SendInput` `INPUT` structs (`input.rs`)
//! - global hotkeys: `RegisterHotKey` on a dedicated message-pump thread
//! - recording hooks: WH_KEYBOARD_LL + WH_MOUSE_LL -> [`Recorder`]
//!   (`recorder.rs`, `input::InputHook`)
//! - clipboard: CF_UNICODETEXT + all-formats HGLOBAL snapshot (`clipboard.rs`)
//! - screen: GDI BitBlt -> RGB24 (`screen.rs`, written by the screen bead)
//! - windows/processes: EnumWindows/Toolhelp32 (`window.rs`, `process.rs`)

mod clipboard;
mod input;
mod process;
mod recorder;
mod screen;
mod screen_iface;
mod window;

pub use input::{watch_any_input, HotkeyManager, InputHook, RecordedInput};
pub use recorder::WinInputRecorder;

use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::BlockInput;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorInfo, GetSystemMetrics, LoadCursorW, CURSORINFO, SM_SWAPBUTTON, SW_SHOWNORMAL,
};

use crate::host::{InputWatch, PlatformHost, ScreenCaptureRgb24};
use crate::primitives::{HotkeyModifiers, KeyboardEventType, MouseEventCodes, Rect};

/// The real Windows backend. Stateless apart from the hotkey manager and
/// the last-injected-input timestamp (read by the pause-on-mouse poller).
pub struct WindowsHost {
    hotkeys: HotkeyManager,
    last_injected_ms: AtomicI64,
}

impl WindowsHost {
    pub fn new() -> Self {
        // Declare per-monitor-v2 DPI awareness once so capture, cursor and
        // input injection all share physical-pixel coordinates (the C# app
        // got this from its manifest). Best-effort: an already-set
        // awareness context makes this fail harmlessly.
        static DPI_ONCE: std::sync::Once = std::sync::Once::new();
        DPI_ONCE.call_once(|| {
            // SAFETY: plain Win32 call; failure is ignored like the C#
            // manifest path which simply wouldn't apply.
            unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }
        });
        Self {
            hotkeys: HotkeyManager::new(),
            last_injected_ms: AtomicI64::new(0),
        }
    }

    /// Extra surface (not in `PlatformHost`): type `text` as UTF-16
    /// `KEYEVENTF_UNICODE` key events. The C# original always pasted via
    /// clipboard; exposed for future direct-text needs.
    pub fn send_text(&self, text: &str) {
        input::send_text(text);
        self.touch_injected();
    }

    /// `Host.LastInjectedInputMs = Environment.TickCount` — stamped after
    /// every input event WE inject.
    fn touch_injected(&self) {
        self.last_injected_ms.store(tick_count(), Ordering::Relaxed);
    }
}

impl Default for WindowsHost {
    fn default() -> Self {
        Self::new()
    }
}

/// `Environment.TickCount64` / `GetTickCount64` — milliseconds since boot.
fn tick_count() -> i64 {
    // SAFETY: pure query.
    (unsafe { GetTickCount64() }) as i64
}

/// `timeBeginPeriod`/`timeEndPeriod` via winmm.
fn time_begin_period(ms: u32) {
    // SAFETY: plain winmm call.
    unsafe {
        windows::Win32::Media::timeBeginPeriod(ms);
    }
}

fn time_end_period(ms: u32) {
    // SAFETY: plain winmm call.
    unsafe {
        windows::Win32::Media::timeEndPeriod(ms);
    }
}

/// `Host.IsWaitCursor` — `GetCursorInfo().hCursor == LoadCursor(IDC_WAIT)`.
fn is_wait_cursor() -> bool {
    // SAFETY: plain Win32 calls.
    unsafe {
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_err() {
            return false;
        }
        // IDC_WAIT = MAKEINTRESOURCE(32514).
        let wait = LoadCursorW(None, PCWSTR(32514usize as *const u16));
        match wait {
            Ok(wait) => ci.hCursor == wait,
            Err(_) => false,
        }
    }
}

/// `ShellExecuteW` wrapper — `open` verb for URLs, file verbs for `open_file`.
fn shell_execute(verb: &str, file: &str, params: Option<&str>, dir: Option<&str>) {
    let verb = HSTRING::from(verb);
    let file = HSTRING::from(file);
    let params = params.map(HSTRING::from);
    let dir = dir.map(HSTRING::from);
    let params_pc = params
        .as_ref()
        .map(|p| PCWSTR(p.as_ptr()))
        .unwrap_or_else(PCWSTR::null);
    let dir_pc = dir
        .as_ref()
        .map(|d| PCWSTR(d.as_ptr()))
        .unwrap_or_else(PCWSTR::null);
    // SAFETY: all strings outlive the call; hwnd NULL.
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            params_pc,
            dir_pc,
            SW_SHOWNORMAL,
        );
    }
}

impl PlatformHost for WindowsHost {
    // ---- cursor / mouse ----

    fn set_cursor_pos(&self, x: i32, y: i32) {
        input::set_cursor_pos(x, y);
        self.touch_injected();
    }
    fn get_cursor_pos(&self) -> Option<(i32, i32)> {
        input::cursor_pos()
    }
    fn send_mouse_button(&self, code: MouseEventCodes, delta: i32) {
        input::send_mouse_button(code, delta);
        self.touch_injected();
    }
    /// `GetSystemMetrics(SM_SWAPBUTTON) != 0`.
    fn mouse_buttons_swapped(&self) -> bool {
        // SAFETY: pure query.
        (unsafe { GetSystemMetrics(SM_SWAPBUTTON) }) != 0
    }

    // ---- keyboard ----

    fn send_key(&self, vk: i32, event: KeyboardEventType) {
        input::send_key(vk, event);
        self.touch_injected();
    }
    fn try_register_hotkey(
        &self,
        vk: i32,
        mods: HotkeyModifiers,
        on_press: Box<dyn FnMut() + Send>,
    ) -> bool {
        self.hotkeys.try_register(vk, mods, on_press)
    }
    fn unregister_hotkey(&self, vk: i32, mods: HotkeyModifiers) {
        self.hotkeys.unregister(vk, mods);
    }
    fn unregister_hotkeys(&self) {
        self.hotkeys.unregister_all();
    }
    fn watch_any_input(&self, on_input: Box<dyn FnMut() + Send>) -> Option<Box<dyn InputWatch>> {
        input::watch_any_input(on_input)
    }

    // ---- clipboard ----

    fn clipboard_get_text(&self) -> Option<String> {
        clipboard::clipboard_get_text()
    }
    fn clipboard_set_text(&self, text: &str) {
        clipboard::clipboard_set_text(text);
    }
    fn clipboard_clear(&self) {
        clipboard::clipboard_clear();
    }
    fn clipboard_snapshot_formats(&self) -> Option<Box<dyn std::any::Any + Send>> {
        Some(Box::new(clipboard::clipboard_snapshot_formats()))
    }
    fn clipboard_restore_formats(&self, snapshot: Box<dyn std::any::Any + Send>) {
        match snapshot.downcast::<clipboard::ClipboardSnapshot>() {
            Ok(list) => clipboard::clipboard_restore_formats(*list),
            // Foreign snapshot payload — the C# `is not List<ClipFormat>`
            // guard equivalent: silently ignore.
            Err(_) => {}
        }
    }

    // ---- screen ----

    /// Primary-monitor width (`SM_CXSCREEN`) — C# compatibility; see `screen.rs`.
    fn screen_width(&self) -> i32 {
        screen::screen_width()
    }
    fn screen_height(&self) -> i32 {
        screen::screen_height()
    }
    fn capture_screen_rgb24(&self, rect: Rect) -> Option<ScreenCaptureRgb24> {
        screen::capture_screen_rgb24(rect)
    }
    fn get_pixel_rgb(&self, x: i32, y: i32) -> Option<u32> {
        screen::get_pixel_rgb(x, y)
    }
    fn get_foreground_window_rect(&self) -> Option<Rect> {
        screen::foreground_window_rect()
    }
    fn foreground_window_rect_strict(&self) -> Option<Option<Rect>> {
        screen::foreground_window_rect_strict()
    }
    /// C# compatibility: desktop / taskbar (`Shell_TrayWnd`) / own-process window.
    /// No `SHQueryUserNotificationState` fullscreen check — the C# never
    /// had one (see `window.rs` docs).
    fn is_foreground_window_special(&self) -> bool {
        window::is_foreground_window_special()
    }

    // ---- windows ----

    fn window_titles(&self) -> Vec<String> {
        window::window_titles()
    }
    fn foreground_window_title(&self) -> Option<String> {
        window::foreground_window_title()
    }
    fn window_exists(&self, title: &str, treat_as_regex: bool) -> bool {
        window::window_exists(title, treat_as_regex)
    }
    fn close_window_by_title(&self, title: &str, treat_as_regex: bool) {
        window::close_window_by_title(title, treat_as_regex);
    }
    fn switch_to_window_by_title(&self, title: &str, treat_as_regex: bool) {
        window::switch_to_window_by_title(title, treat_as_regex);
    }
    fn set_window_rect_by_title(
        &self,
        title: &str,
        treat_as_regex: bool,
        state: i32,
        rect: Option<Rect>,
    ) {
        window::set_window_rect_by_title(title, treat_as_regex, state, rect);
    }
    /// `WinApi.GetHWndByCaption` + `GetWindowState` + `GetWndPosition`.
    fn window_info_by_title(&self, caption: &str) -> Option<(i32, Rect)> {
        window::window_info_by_title(caption)
    }

    // ---- processes ----

    /// `IfProcessExistsCommand.FindProcessByName` via Toolhelp32 snapshot.
    fn process_exists(&self, name: &str, treat_as_regex: bool) -> bool {
        process::process_exists(name, treat_as_regex)
    }
    /// `Process.GetProcesses().Select(p => p.ProcessName)` — EditWaitProcessForm.
    fn process_names(&self) -> Vec<String> {
        process::process_names()
    }

    // ---- misc ----

    fn is_wait_cursor(&self) -> bool {
        is_wait_cursor()
    }
    /// `Process.Start(UseShellExecute)` -> `ShellExecuteW("open")`.
    fn open_url(&self, url: &str) {
        shell_execute("open", url, None, None);
    }
    /// `Process.Start(file, args, UseShellExecute, WorkingDirectory=cwd,
    /// Verb="runas" when admin)` -> `ShellExecuteW`.
    fn open_file(&self, path: &str, arguments: &str, run_as_admin: bool) {
        let cwd = std::env::current_dir()
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        shell_execute(
            if run_as_admin { "runas" } else { "open" },
            path,
            Some(arguments),
            cwd.as_deref(),
        );
    }
    /// C# `ShutdownCommand.DoExitWin` calls `ExitWindowsEx` directly
    /// (LogOff=0, ShutDown=5=EWX_SHUTDOWN|EWX_FORCE, Reboot=6=EWX_REBOOT|
    /// EWX_FORCE) after enabling `SeShutdownPrivilege`. `shutdown.exe`
    /// is the documented equivalent: `/l` logoff, `/s /f /t 0` shutdown,
    /// `/r /f /t 0` reboot (host codes 0/other/2).
    fn shutdown_system(&self, code: i32) {
        let args: &[&str] = match code {
            2 => &["/r", "/f", "/t", "0"],
            0 => &["/l"],
            _ => &["/s", "/f", "/t", "0"],
        };
        let _ = Command::new("shutdown").args(args).spawn();
    }
    /// `LockWorkStation()`.
    fn lock_workstation(&self) {
        // SAFETY: plain Win32 call.
        unsafe {
            let _ = LockWorkStation();
        }
    }
    /// `GetTickCount64` — only deltas are meaningful.
    fn tick_count(&self) -> i64 {
        tick_count()
    }
    /// winmm `timeBeginPeriod`/`timeEndPeriod` (Original
    /// `WinApi.TimeBeginPeriod(2)` during record/playback).
    fn time_begin_period(&self, ms: u32) {
        time_begin_period(ms);
    }
    fn time_end_period(&self, ms: u32) {
        time_end_period(ms);
    }
    /// Win32 `BlockInput` — requires the process to have UI access;
    /// returns the API result like the C# `Native.BlockInput(b)`.
    fn block_input(&self, block: bool) -> bool {
        // SAFETY: plain Win32 call.
        unsafe { BlockInput(block) }.is_ok()
    }
    fn last_injected_input_ms(&self) -> i64 {
        self.last_injected_ms.load(Ordering::Relaxed)
    }
    fn set_last_injected_input_ms(&self, ms: i64) {
        self.last_injected_ms.store(ms, Ordering::Relaxed);
    }
    /// `rasdial <name>` — C# spawned it with the name wrapped in literal
    /// quotes; `Command` quotes arguments itself when needed.
    fn connect_vpn(&self, name: &str) {
        let _ = Command::new("rasdial").arg(name).spawn();
    }
}
