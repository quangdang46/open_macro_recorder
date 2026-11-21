//! Window management for the Windows backend — port of the
//! `EnumWindows`/`FindWindowByTitle`/`ShowWindow`/`SetWindowPos`/`PostMessage`
//! half of `WindowsBackend.cs` plus `GetForegroundWindow*` queries and the
//! foreground-window "special" check (desktop / taskbar / own process).

use std::sync::atomic::{AtomicIsize, Ordering};

use regex::Regex;

use windows::core::{BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Threading::AttachThreadInput;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, FindWindowW, GetDesktopWindow, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow,
    ShowWindowAsync, SystemParametersInfoW, GWLP_HWNDPARENT, SPIF_SENDCHANGE,
    SPI_GETFOREGROUNDLOCKTIMEOUT, SPI_SETFOREGROUNDLOCKTIMEOUT, SWP_SHOWWINDOW, SW_RESTORE,
    SW_SHOW, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SW_SHOWNORMAL,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINDOWPLACEMENT,
};

use crate::command::like;
use crate::primitives::Rect;

/// `WM_CLOSE`.
const WM_CLOSE: u32 = 0x0010;
/// `Shell_TrayWnd` — the taskbar window class.
const TRAY_WND_CLASS: &str = "Shell_TrayWnd";
/// `WinApi.MAXTITLE` — GetWindowText buffer capacity. The C# built a
/// `StringBuilder(255)` and passed `Capacity + 1` as nMaxCount, so the
/// buffer is MAXTITLE+1 UTF-16 units and at most MAXTITLE chars survive.
const MAXTITLE: usize = 255;

/// The record strip's HWND — the C# `this.Handle` inside `RecordForm`.
/// `is_foreground_window_special` exempts ONLY this window (plus
/// desktop/taskbar/null), NOT every own-process window: with the main
/// window or a dialog focused, the original records foreground-RELATIVE
/// coords. Registered by the UI once the strip's OS window exists.
static RECORD_STRIP_HWND: AtomicIsize = AtomicIsize::new(0);

/// Called by the UI layer (Windows only) with the record strip's native
/// handle. `0` means "not registered yet" — own-process windows then
/// count as non-special, matching C# once `RecordForm.Handle` exists.
pub fn set_record_strip_hwnd(hwnd: isize) {
    RECORD_STRIP_HWND.store(hwnd, Ordering::Relaxed);
}

/// Callback context threaded through `EnumWindows` via LPARAM.
struct EnumCtx {
    matcher: Option<TitleMatcher>,
    /// Collect mode: every visible non-empty title.
    titles: Vec<String>,
    /// `WinApi._foundHwd` — the LAST matching window wins:
    /// `EnumRegexWindowsProc` always returns true and keeps overwriting
    /// the field, so enumeration never stops early.
    found: HWND,
    /// Set when the callback hits the first non-empty titled window with
    /// an invalid regex — the C# `ArgumentException` propagates out of
    /// `EnumWindows`, so we stop the enumeration and panic AFTER it
    /// returns (a panic inside the `extern "system"` callback would
    /// abort the process across the FFI boundary instead of reaching the
    /// playback engine's `catch_unwind`).
    invalid_regex_hit: bool,
}

struct TitleMatcher {
    pattern: String,
    regex: Option<Regex>,
    /// `Regex.IsMatch` threw `ArgumentException` on the first
    /// non-empty titled window — the C# enum callback has no catch, so
    /// an invalid pattern surfaces as a command error, not a
    /// wildcard fallback.
    invalid_regex: bool,
}

impl TitleMatcher {
    /// C# `FindWindowByTitle`: regex uses `RegexOptions.IgnoreCase`;
    /// an invalid pattern throws inside `Regex.IsMatch` (no catch in
    /// `EnumRegexWindowsProc`). Non-regex is
    /// `Equals(OrdinalIgnoreCase) || Like` (Like is itself
    /// case-insensitive).
    fn is_match(&self, title: &str) -> bool {
        if let Some(re) = &self.regex {
            return re.is_match(title);
        }
        // OrdinalIgnoreCase full-match, then Ext.Like wildcard.
        title.to_lowercase() == self.pattern.to_lowercase() || like(title, &self.pattern)
    }
}

fn build_matcher(title: &str, treat_as_regex: bool) -> TitleMatcher {
    let regex = if treat_as_regex {
        build_case_insensitive_regex(title)
    } else {
        None
    };
    TitleMatcher {
        invalid_regex: treat_as_regex && regex.is_none(),
        pattern: title.to_string(),
        regex,
    }
}

/// `new Regex(title, RegexOptions.IgnoreCase)`; invalid pattern -> None
/// (the C# `catch { match = false }`).
fn build_case_insensitive_regex(pattern: &str) -> Option<Regex> {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .ok()
}

/// `EnumWindows` callback: `lParam` is `*mut EnumCtx`.
unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // A panic unwinding out of an `extern "system"` callback is UB/abort —
    // contain it and keep enumerating (BOOL(1) = continue), matching the
    // C# callback which never throws except the flagged invalid-regex case
    // (handled via `invalid_regex_hit`, not a panic).
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        enum_windows_proc_inner(hwnd, lparam)
    }))
    .unwrap_or(BOOL(1))
}

unsafe fn enum_windows_proc_inner(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the EnumCtx pointer passed to EnumWindows.
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };
    // SAFETY: plain Win32 queries on a valid HWND.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        // C# resolves the exclusion handles INSIDE every callback
        // (WinApi.cs titles + regex procs): `FindWindow("Shell_TrayWnd")`,
        // `GetDesktopWindow()`, `FindWindow("Progman","Program Manager")`.
        // A missing taskbar yields a null handle — and C#'s
        // `owner == tray` then excludes every unowned top-level window;
        // `find_window_handle` returns the same null HWND, preserving
        // that quirk.
        let progman = find_window_handle("Progman", Some("Program Manager"));
        let desktop = GetDesktopWindow();
        let tray = find_window_handle(TRAY_WND_CLASS, None);
        // C# excludes the Progman window, the desktop window, and windows
        // whose owner is the taskbar (`GetWindowLong(hWnd, -8) == tray`).
        if hwnd == progman || hwnd == desktop {
            return BOOL(1);
        }
        if GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) == tray.0 as isize {
            return BOOL(1);
        }
        let mut buf = [0u16; MAXTITLE + 1];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if title.is_empty() {
            return BOOL(1);
        }
        if let Some(m) = &ctx.matcher {
            // C# `Regex.IsMatch` throws `ArgumentException` on the first
            // non-empty titled window; the exception unwinds through
            // `EnumWindows`. Flag it and stop — the panic is re-thrown
            // by the caller after `enum_windows` returns.
            if m.invalid_regex {
                ctx.invalid_regex_hit = true;
                return BOOL(0);
            }
            if m.is_match(&title) {
                // EnumRegexWindowsProc returns true unconditionally and
                // overwrites _foundHwd on every match — the last match
                // in EnumDesktopWindows order is the result.
                ctx.found = hwnd;
            }
        } else {
            ctx.titles.push(title);
        }
    }
    BOOL(1)
}

/// `FindWindow(className, windowText)` helper for the exclusion handles.
fn find_window_handle(class: &str, name: Option<&str>) -> HWND {
    let class = HSTRING::from(class);
    let name = name.map(HSTRING::from);
    // SAFETY: plain Win32 call; strings outlive the call.
    unsafe {
        FindWindowW(
            PCWSTR(class.as_ptr()),
            name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())),
        )
        .unwrap_or_default()
    }
}

/// Run `EnumWindows` with `ctx`, returning the raw success flag.
///
/// C# compatibility split (reference `WinApi.cs`):
/// - `GetHWndByCaption` (WinApi.cs:253) DISCARDS `EnumDesktopWindows`'s
///   return — CLOSE/SWITCH/MOVE WINDOW silently no-op on enum failure.
///   `find_window_by_title` therefore ignores this `Result`.
/// - `GetDesktopWindowsTitles` (WinApi.cs:355-360) THROWS
///   `Exception("EnumDesktopWindows failed with code N.")` — the
///   titles/`WindowExists` callers go through [`enum_windows_or_panic`].
fn enum_windows(ctx: &mut EnumCtx) -> Result<(), u32> {
    let ptr = ctx as *mut EnumCtx;
    // SAFETY: ctx outlives the call; the callback only touches it.
    let ok = unsafe { EnumWindows(Some(enum_windows_proc), LPARAM(ptr as isize)) };
    if ok.is_err() {
        // SAFETY: plain Win32 error query.
        let code = unsafe { GetLastError() }.0;
        return Err(code);
    }
    Ok(())
}

/// `WinApi.GetDesktopWindowsTitles`'s throw path: panic AFTER the call
/// returns (the callback already ran) so it reaches the playback
/// engine's `catch_unwind`, same pattern as the invalid-regex panic in
/// `find_window_by_title`.
fn enum_windows_or_panic(ctx: &mut EnumCtx) {
    if let Err(code) = enum_windows(ctx) {
        panic!("EnumDesktopWindows failed with code {code}.");
    }
}

/// Titles of all visible top-level windows with a non-empty title —
/// `Host.GetWindowTitles`.
pub fn window_titles() -> Vec<String> {
    let mut ctx = EnumCtx {
        matcher: None,
        titles: Vec::new(),
        found: HWND::default(),
        invalid_regex_hit: false,
    };
    enum_windows_or_panic(&mut ctx);
    ctx.titles
}

/// `Host.GetForegroundWindowTitle` — "" becomes `None` for the trait's
/// `Option<String>` (the C# returned "" but callers treat empty as absent).
pub fn foreground_window_title() -> Option<String> {
    // SAFETY: plain Win32 calls.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut buf = [0u16; MAXTITLE + 1];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if title.is_empty() {
            None
        } else {
            Some(title)
        }
    }
}

/// `Host.IsForegroundWindowSpecial` — true when the foreground window is
/// the desktop, the taskbar (`Shell_TrayWnd`), null, or the RECORD STRIP
/// itself. C# `RecordForm` compares `foregroundWindow == this.Handle` —
/// only the strip's own handle, NOT any own-process window: a focused
/// main window or dialog yields foreground-RELATIVE coords like any
/// other app window.
/// (The bead mentions fullscreen detection via SHQueryUserNotificationState;
/// the C# never did that — this port keeps the C# checks exactly.
/// Fullscreen detection, if ever wanted, belongs in `screen_match`.)
pub fn is_foreground_window_special() -> bool {
    // SAFETY: plain Win32 calls.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return true;
        }
        if hwnd == windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow() {
            return true;
        }
        let tray_class = HSTRING::from(TRAY_WND_CLASS);
        // `RecordForm.cs:285` — `WinApi.FindWindow("Shell_TrayWnd", "")`:
        // an EMPTY STRING title (a valid pointer to a NUL), not null.
        // (WinApi.cs:209/322 use `null` for the enum-exclusion lookups —
        // `find_window_handle` above already mirrors those.)
        const EMPTY_WSTR: &[u16] = &[0];
        let tray = FindWindowW(PCWSTR(tray_class.as_ptr()), PCWSTR(EMPTY_WSTR.as_ptr()));
        if let Ok(tray) = tray {
            if !tray.is_invalid() && hwnd == tray {
                return true;
            }
        }
        // C# `foregroundWindow == this.Handle` — the RecordForm strip
        // only. `0` (unregistered) matches nothing.
        hwnd.0 as isize == RECORD_STRIP_HWND.load(Ordering::Relaxed)
    }
}

/// `WinApi.WindowExists` — the IF WINDOW EXISTS / WAIT FOR WINDOW path.
/// Unlike `GetHWndByCaption` (used by Close/Switch/Move window), this
/// matches against `GetDesktopWindowsTitles` with `Trim()`-equality +
/// `Like`, and an invalid regex pattern returns `false` outright instead
/// of degrading to wildcard matching.
pub fn window_exists(title: &str, treat_as_regex: bool) -> bool {
    // C# `WindowExists` calls `GetDesktopWindowsTitles()` FIRST — an
    // enum failure throws before the regex is ever compiled — and only
    // then builds the pattern inside try/catch -> false. Keep that
    // order so an enum failure still panics on an invalid pattern.
    let mut ctx = EnumCtx {
        matcher: None,
        titles: Vec::new(),
        found: HWND::default(),
        invalid_regex_hit: false,
    };
    enum_windows_or_panic(&mut ctx);
    let regex = if treat_as_regex {
        match build_case_insensitive_regex(title) {
            Some(re) => Some(re),
            None => return false,
        }
    } else {
        None
    };
    ctx.titles
        .iter()
        .any(|item| crate::command::window_exists_item_match(item, title, regex.as_ref()))
}

/// `FindWindowByTitle` — `None` when nothing matches.
pub fn find_window_by_title(title: &str, treat_as_regex: bool) -> Option<HWND> {
    let mut ctx = EnumCtx {
        matcher: Some(build_matcher(title, treat_as_regex)),
        titles: Vec::new(),
        found: HWND::default(),
        invalid_regex_hit: false,
    };
    // C# `GetHWndByCaption` discards the `EnumDesktopWindows` return —
    // on enum failure `_foundHwd` stays 0 and the command silently
    // no-ops (WinApi.cs:253). Only the titles path throws.
    let _ = enum_windows(&mut ctx);
    // C# `Regex.IsMatch` throws `ArgumentException` on the first
    // non-empty titled window — surface it here (outside the FFI
    // callback) so it reaches the playback engine's `catch_unwind`.
    if ctx.invalid_regex_hit {
        panic!("parsing \"{title}\": Invalid pattern");
    }
    if ctx.found.is_invalid() {
        None
    } else {
        Some(ctx.found)
    }
}

/// `CloseWindowByTitle` — `PostMessage(WM_CLOSE)`.
pub fn close_window_by_title(title: &str, treat_as_regex: bool) {
    if let Some(hwnd) = find_window_by_title(title, treat_as_regex) {
        // SAFETY: posting to a valid top-level window handle.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// `SwitchToWndByCaption` — `WinApi.SwitchToWindow`.
pub fn switch_to_window_by_title(title: &str, treat_as_regex: bool) {
    if let Some(hwnd) = find_window_by_title(title, treat_as_regex) {
        switch_to_window(hwnd);
    }
}

/// `WinApi.SwitchToWindow` verbatim:
/// 1. `ShowWindow(SW_RESTORE)` ONLY when `IsIconic` (maximized windows
///    are left alone).
/// 2. `SetForegroundWindow` → `ShowWindowAsync(SW_SHOW)` →
///    `SetForegroundWindow`.
/// 3. `AttachThreadInput` our thread to the foreground window's thread,
///    `BringWindowToTop` + `SetForegroundWindow`, detach.
/// 4. If the foreground window still isn't the target, retry the
///    BringWindowToTop/SetForegroundWindow pair inside the
///    foreground-lock-timeout SPI_GET/SPI_SET calls the C# issued
///    (with NULL pvParam, ported verbatim — the GET is a no-op and the
///    SETs write timeout 0 / "restore" 0, exactly as the original).
fn switch_to_window(hwnd: HWND) {
    // SAFETY: `hwnd` is a live top-level window from EnumWindows; all
    // calls below are plain Win32 window-manager operations on it.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = ShowWindowAsync(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let prev_fg = GetForegroundWindow();
        // C# passed IntPtr.Zero for lpdwProcessId — we only need the
        // thread ids for AttachThreadInput.
        let fg_thread = GetWindowThreadProcessId(prev_fg, None);
        let target_thread = GetWindowThreadProcessId(hwnd, None);
        if AttachThreadInput(target_thread, fg_thread, true).as_bool() {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(target_thread, fg_thread, false);
        }
        // C#: `if (GetForegroundWindow() != hwnd)` — compares against the
        // TARGET window, not the previously captured foreground window.
        if GetForegroundWindow() != hwnd {
            let _ = SystemParametersInfoW(
                SPI_GETFOREGROUNDLOCKTIMEOUT,
                0,
                None,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let _ = SystemParametersInfoW(SPI_SETFOREGROUNDLOCKTIMEOUT, 0, None, SPIF_SENDCHANGE);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SystemParametersInfoW(SPI_SETFOREGROUNDLOCKTIMEOUT, 0, None, SPIF_SENDCHANGE);
        }
    }
}

/// `SetWindowRectByTitle` — original state codes: 2=Maximized, 1=Minimized,
/// anything else = normal. `rect` applies only to the normal state (the
/// C# `rect.HasValue` check happens after ShowWindow regardless of state —
/// preserved: rect is applied whenever provided).
///
/// `MoveWindowCommand` (State==Normal) runs TWO separate
/// `GetHWndByCaption`/`EnumDesktopWindows` passes in C#:
/// `SetWindowStateWindowByCaption` then `ResizeWindowByCaption`. The
/// `ShowWindow` between them can change z-order/visibility, so the
/// resize leg re-enumerates and may last-match a DIFFERENT same-titled
/// window — reproduced here: `rect.is_some()` is exactly the State==0
/// gate (the command layer only passes `Some` for state 0).
pub fn set_window_rect_by_title(title: &str, treat_as_regex: bool, state: i32, rect: Option<Rect>) {
    let Some(hwnd) = find_window_by_title(title, treat_as_regex) else {
        return;
    };
    // SAFETY: valid window handle.
    unsafe {
        let sw = match state {
            2 => SW_SHOWMAXIMIZED,
            1 => SW_SHOWMINIMIZED,
            _ => SW_SHOWNORMAL,
        };
        let _ = ShowWindow(hwnd, sw);
    }
    if let Some(r) = rect {
        // Second `EnumDesktopWindows` pass — see the doc comment.
        let Some(hwnd) = find_window_by_title(title, treat_as_regex) else {
            return;
        };
        // SAFETY: valid window handle.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.width(),
                r.height(),
                SWP_SHOWWINDOW,
            );
        }
    }
}

/// `WinApi.GetHWndByCaption` + `GetWindowState` + `GetWndPosition` —
/// `EditMoveWndForm.btnGetWndPos`. The button hardcodes
/// `treatAsRegex: false`, so the non-regex matcher applies.
/// `GetWindowState` reads `GetWindowPlacement.showCmd` and maps
/// 3->Maximized(2), 2->Minimized(1), else Normal(0) — verbatim, NOT
/// `IsIconic`/`IsZoomed` (which can disagree with the stored
/// `showCmd`, e.g. a window minimized while another app held
/// foreground).
/// `GetWndPosition` is `GetWindowRect` as (left, top, right, bottom)
/// edges. `None` when no window matches or the rect query fails.
pub fn window_info_by_title(caption: &str) -> Option<(i32, Rect)> {
    let hwnd = find_window_by_title(caption, false)?;
    // SAFETY: `hwnd` is a live top-level window from EnumWindows; all
    // three queries are plain Win32 reads.
    unsafe {
        // WinApi.cs GetWindowState: `lpwndpl.length =
        // Marshal.SizeOf(lpwndpl)` then `GetWindowPlacement`; a failed
        // call leaves showCmd 0 → Normal, like the C#'s zeroed struct.
        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let _ = GetWindowPlacement(hwnd, &mut wp);
        let state = match wp.showCmd {
            3 => 2, // SW_SHOWMAXIMIZED → FormWindowState.Maximized
            2 => 1, // SW_SHOWMINIMIZED → FormWindowState.Minimized
            _ => 0, // everything else → FormWindowState.Normal
        };
        let mut rc = RECT::default();
        // C# `GetWndPosition` returns `Rectangle.Empty` on failure —
        // the form then zeroes the numeric fields (not "leave them").
        let rect = if GetWindowRect(hwnd, &mut rc).is_ok() {
            Rect::new(rc.left, rc.top, rc.right, rc.bottom)
        } else {
            Rect::EMPTY
        };
        Some((state, rect))
    }
}
