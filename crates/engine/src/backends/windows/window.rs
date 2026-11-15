//! Window management for the Windows backend — port of the
//! `EnumWindows`/`FindWindowByTitle`/`ShowWindow`/`SetWindowPos`/`PostMessage`
//! half of `WindowsBackend.cs` plus `GetForegroundWindow*` queries and the
//! foreground-window "special" check (desktop / taskbar / own process).

use regex::Regex;

use windows::core::{BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetDesktopWindow, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed,
    PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, GWLP_HWNDPARENT, SWP_SHOWWINDOW,
    SW_RESTORE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SW_SHOWNORMAL,
};

use crate::command::like;
use crate::primitives::Rect;

/// `WM_CLOSE`.
const WM_CLOSE: u32 = 0x0010;
/// `Shell_TrayWnd` — the taskbar window class.
const TRAY_WND_CLASS: &str = "Shell_TrayWnd";

/// Callback context threaded through `EnumWindows` via LPARAM.
struct EnumCtx {
    /// When set, enumeration stops at the first window whose title
    /// satisfies `matches`.
    matcher: Option<TitleMatcher>,
    /// Collect mode: every visible non-empty title.
    titles: Vec<String>,
    found: HWND,
    /// C# `EnumWindowsProc`/`EnumRegexWindowsProc` exclusions, resolved
    /// once per enumeration: the `Progman` "Program Manager" window, the
    /// desktop window, and any window parented to `Shell_TrayWnd`.
    progman: HWND,
    desktop: HWND,
    tray: HWND,
}

struct TitleMatcher {
    pattern: String,
    regex: Option<Regex>,
}

impl TitleMatcher {
    /// C# `FindWindowByTitle`: regex uses `RegexOptions.IgnoreCase`;
    /// invalid patterns never match. Non-regex is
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
    // SAFETY: lparam is the EnumCtx pointer passed to EnumWindows.
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };
    // SAFETY: plain Win32 queries on a valid HWND.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        // C# excludes the Progman window, the desktop window, and windows
        // whose owner is the taskbar (`GetWindowLong(hWnd, -8) == tray`).
        if hwnd == ctx.progman || hwnd == ctx.desktop {
            return BOOL(1);
        }
        if GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) == ctx.tray.0 as isize {
            return BOOL(1);
        }
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if title.is_empty() {
            return BOOL(1);
        }
        if let Some(m) = &ctx.matcher {
            if m.is_match(&title) {
                ctx.found = hwnd;
                return BOOL(0); // stop enumeration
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

/// Run `EnumWindows` with `ctx`; enumeration errors are ignored like the
/// C# (the callback return value is the only control flow).
fn enum_windows(ctx: &mut EnumCtx) {
    // The C# resolves the exclusion handles inside the callback on every
    // window; resolving once up front is observationally identical.
    ctx.progman = find_window_handle("Progman", Some("Program Manager"));
    // SAFETY: plain Win32 call.
    ctx.desktop = unsafe { GetDesktopWindow() };
    ctx.tray = find_window_handle(TRAY_WND_CLASS, None);
    let ptr = ctx as *mut EnumCtx;
    // SAFETY: ctx outlives the call; the callback only touches it.
    unsafe {
        let _ = EnumWindows(Some(enum_windows_proc), LPARAM(ptr as isize));
    }
}

/// Titles of all visible top-level windows with a non-empty title —
/// `Host.GetWindowTitles`.
pub fn window_titles() -> Vec<String> {
    let mut ctx = EnumCtx {
        matcher: None,
        titles: Vec::new(),
        found: HWND::default(),
        progman: HWND::default(),
        desktop: HWND::default(),
        tray: HWND::default(),
    };
    enum_windows(&mut ctx);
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
        let mut buf = [0u16; 512];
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
/// the desktop, the taskbar (`Shell_TrayWnd`), or owned by this process.
/// (The bead mentions fullscreen detection via SHQueryUserNotificationState;
/// the C# never did that — this port keeps the C# three-way check exactly.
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
        // C# `FindWindow("Shell_TrayWnd", null)` — class name, not title.
        let tray = FindWindowW(PCWSTR(tray_class.as_ptr()), PCWSTR::null());
        if let Ok(tray) = tray {
            if !tray.is_invalid() && hwnd == tray {
                return true;
            }
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == std::process::id()
    }
}

/// `WinApi.WindowExists` — the IF WINDOW EXISTS / WAIT FOR WINDOW path.
/// Unlike `GetHWndByCaption` (used by Close/Switch/Move window), this
/// matches against `GetDesktopWindowsTitles` with `Trim()`-equality +
/// `Like`, and an invalid regex pattern returns `false` outright instead
/// of degrading to wildcard matching.
pub fn window_exists(title: &str, treat_as_regex: bool) -> bool {
    let regex = if treat_as_regex {
        match build_case_insensitive_regex(title) {
            Some(re) => Some(re),
            None => return false,
        }
    } else {
        None
    };
    let mut ctx = EnumCtx {
        matcher: None,
        titles: Vec::new(),
        found: HWND::default(),
        progman: HWND::default(),
        desktop: HWND::default(),
        tray: HWND::default(),
    };
    enum_windows(&mut ctx);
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
        progman: HWND::default(),
        desktop: HWND::default(),
        tray: HWND::default(),
    };
    enum_windows(&mut ctx);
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

/// `SwitchToWindowByTitle` — SW_RESTORE + SetForegroundWindow.
pub fn switch_to_window_by_title(title: &str, treat_as_regex: bool) {
    if let Some(hwnd) = find_window_by_title(title, treat_as_regex) {
        // SAFETY: valid window handle.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// `SetWindowRectByTitle` — original state codes: 2=Maximized, 1=Minimized,
/// anything else = normal. `rect` applies only to the normal state (the
/// C# `rect.HasValue` check happens after ShowWindow regardless of state —
/// preserved: rect is applied whenever provided).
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
        if let Some(r) = rect {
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
/// `GetWindowState` maps `GetWindowPlacement.showCmd` 2->Minimized,
/// 3->Maximized, else Normal — `IsIconic`/`IsZoomed` report the same
/// states in the stored `MoveWindowCommand.state` codes (0/1/2).
/// `GetWndPosition` is `GetWindowRect` as (left, top, right, bottom)
/// edges. `None` when no window matches or the rect query fails.
pub fn window_info_by_title(caption: &str) -> Option<(i32, Rect)> {
    let hwnd = find_window_by_title(caption, false)?;
    // SAFETY: `hwnd` is a live top-level window from EnumWindows; all
    // three queries are plain Win32 reads.
    unsafe {
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return None;
        }
        let state = if IsIconic(hwnd).as_bool() {
            1
        } else if IsZoomed(hwnd).as_bool() {
            2
        } else {
            0
        };
        Some((state, Rect::new(rc.left, rc.top, rc.right, rc.bottom)))
    }
}
