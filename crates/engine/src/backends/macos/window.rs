//! Window enumeration and window management for the macOS backend.
//!
//! Port of the window half of C# `MacOSBackend.cs`: `GetOnscreenWindows`
//! (`CGWindowListCopyWindowInfo`, on-screen only), `GetFrontWindow`,
//! `WindowTitleExists`/`FindWindow` (`Equals(OrdinalIgnoreCase)` or
//! `Ext.Like`, regex via `RegexOptions.IgnoreCase`), `GetWindowTitles`,
//! `CloseWindow`/`SwitchToWindow`/`SetWindowRect` (activate owning app via
//! System Events AppleScript, then Cmd+W / set position+size).
//!
//! Layer filtering matches C#: only `kCGWindowLayer == 0` windows with a
//! non-empty `kCGWindowName` count as real windows — this skips the menu
//! bar, Dock, desktop picture and other chrome layers.
//!
//! "Special" foreground detection (desktop/taskbar equivalent) is handled
//! in `mod.rs`: the C# port has no fullscreen-space detection, so a missing
//! front window or the recorder's own app counts as special, nothing else.

use std::ffi::c_void;
use std::process::Command;

use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::window::{
    self, kCGNullWindowID, kCGWindowListOptionOnScreenOnly,
};
use regex::Regex;

use crate::command::like;
use crate::primitives::Rect;

/// One row of `CGWindowListCopyWindowInfo`, mirroring the C# `WindowInfo`.
#[derive(Debug, Clone)]
pub(super) struct WindowInfo {
    pub layer: i32,
    pub owner: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

fn cf_key(key: CFStringRef) -> CFString {
    // The kCGWindow* constants are immortal CFStringRefs; retaining them via
    // wrap_under_get_rule is harmless and keeps the safe wrapper API.
    unsafe { CFString::wrap_under_get_rule(key) }
}

fn dict_string(dict: &CFDictionary<CFString, CFType>, key: CFStringRef) -> Option<String> {
    dict.find(&cf_key(key))?
        .downcast::<CFString>()
        .map(|s| s.to_string())
}

fn dict_f64(dict: &CFDictionary<CFString, CFType>, key: CFStringRef) -> Option<f64> {
    dict.find(&cf_key(key))?
        .downcast::<CFNumber>()
        .and_then(|n| n.to_f64())
}

/// `kCGWindowBounds` is itself a `CFDictionary` of CFNumbers keyed by
/// "X"/"Y"/"Width"/"Height". The concrete `CFDictionary<CFString, CFNumber>`
/// type isn't `ConcreteCFType`, so read it as the untyped dictionary and
/// pass raw `CFStringRef` pointers as keys.
fn bounds_f64(bounds: &CFDictionary, key: &'static str) -> f64 {
    let k = CFString::from_static_string(key);
    let key_ptr = k.as_concrete_TypeRef() as *const c_void;
    let Some(item) = bounds.find(key_ptr) else {
        return 0.0;
    };
    let value_ptr = *item;
    if value_ptr.is_null() {
        return 0.0;
    }
    let value = unsafe { CFType::wrap_under_get_rule(value_ptr as CFTypeRef) };
    value
        .downcast::<CFNumber>()
        .and_then(|n| n.to_f64())
        .unwrap_or(0.0)
}

fn parse_window(dict: &CFDictionary<CFString, CFType>) -> WindowInfo {
    let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
    if let Some(bounds) = dict
        .find(&cf_key(unsafe { window::kCGWindowBounds }))
        .and_then(|v| v.downcast::<CFDictionary>())
    {
        x = bounds_f64(&bounds, "X");
        y = bounds_f64(&bounds, "Y");
        w = bounds_f64(&bounds, "Width");
        h = bounds_f64(&bounds, "Height");
    }
    WindowInfo {
        layer: dict_f64(dict, unsafe { window::kCGWindowLayer })
            .map(|v| v.round() as i32)
            .unwrap_or(0),
        owner: dict_string(dict, unsafe { window::kCGWindowOwnerName }).unwrap_or_default(),
        name: dict_string(dict, unsafe { window::kCGWindowName }).unwrap_or_default(),
        x,
        y,
        width: w,
        height: h,
    }
}

/// Port of `GetOnscreenWindows`: `kCGWindowListOptionOnScreenOnly` +
/// `kCGNullWindowID`, front-to-back order preserved.
fn onscreen_windows() -> Vec<WindowInfo> {
    let Some(list) = window::copy_window_info(kCGWindowListOptionOnScreenOnly, kCGNullWindowID)
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(list.len() as usize);
    for item in list.iter() {
        let raw = *item;
        if raw.is_null() {
            continue;
        }
        // Each element is a CFDictionaryRef; wrap without consuming.
        let dict = unsafe {
            CFDictionary::<CFString, CFType>::wrap_under_get_rule(raw as CFDictionaryRef)
        };
        out.push(parse_window(&dict));
    }
    out
}

/// Port of `GetFrontWindow`: first layer-0 window with a non-empty name in
/// front-to-back z-order.
pub(super) fn front_window() -> Option<WindowInfo> {
    onscreen_windows()
        .into_iter()
        .find(|w| w.layer == 0 && !w.name.is_empty())
}

/// Port of `Host.GetWindowTitles`: distinct names of layer-0 windows.
pub(super) fn window_titles() -> Vec<String> {
    let mut titles: Vec<String> = Vec::new();
    for w in onscreen_windows() {
        if w.layer == 0 && !w.name.is_empty() && !titles.contains(&w.name) {
            titles.push(w.name);
        }
    }
    titles
}

/// Port of the `WindowTitleExists`/`FindWindow` match: exact
/// case-insensitive equality OR `Ext.Like` wildcard; with `treat_as_regex`,
/// `(?i)` + unanchored `IsMatch` (invalid patterns never match, like the
/// C# `try/catch`).
fn title_matches(window_name: &str, title: &str, treat_as_regex: bool) -> bool {
    if window_name.is_empty() {
        return false;
    }
    if treat_as_regex {
        return Regex::new(&format!("(?i){title}"))
            .map(|re| re.is_match(window_name))
            .unwrap_or(false);
    }
    window_name.to_lowercase() == title.to_lowercase() || like(window_name, title)
}

fn find_window(title: &str, treat_as_regex: bool) -> Option<WindowInfo> {
    onscreen_windows()
        .into_iter()
        .find(|w| title_matches(&w.name, title, treat_as_regex))
}

pub(super) fn window_exists(title: &str, treat_as_regex: bool) -> bool {
    find_window(title, treat_as_regex).is_some()
}

/// Port of `GetFrontWindowBounds` -> `Host.GetForegroundWindowRect`.
pub(super) fn front_window_rect() -> Option<Rect> {
    let w = front_window()?;
    Some(Rect::new(
        w.x as i32,
        w.y as i32,
        (w.x + w.width) as i32,
        (w.y + w.height) as i32,
    ))
}

/// C# `Quote`: wrap in double quotes, escape `\` then `"`.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Port of `AppleScript`: `osascript -e <script>`, errors swallowed.
fn apple_script(script: &str) {
    let _ = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .output();
}

/// Port of `ActivateApp`.
fn activate_app(owner: &str) {
    apple_script(&format!(
        "tell application \"System Events\" to set frontmost of (first process whose name is {}) to true",
        quote(owner)
    ));
}

/// Port of `CloseWindow`: activate the owning app, then Cmd+W. Requires
/// Accessibility permission for System Events (same as the C# version).
pub(super) fn close_window_by_title(title: &str, treat_as_regex: bool) {
    let Some(w) = find_window(title, treat_as_regex) else {
        return;
    };
    activate_app(&w.owner);
    apple_script(&format!(
        "tell application \"System Events\" to tell (first process whose name is {}) to keystroke \"w\" using command down",
        quote(&w.owner)
    ));
}

/// Port of `SwitchToWindow`: just activates the owning app.
pub(super) fn switch_to_window_by_title(title: &str, treat_as_regex: bool) {
    if let Some(w) = find_window(title, treat_as_regex) {
        activate_app(&w.owner);
    }
}

/// Port of `SetWindowRect`. NOTE: like the C# version, `state` is accepted
/// for signature compatibility but ignored — macOS only applies `position`/`size`
/// when `rect` is `Some` (the "normal" state in the original).
pub(super) fn set_window_rect_by_title(
    title: &str,
    treat_as_regex: bool,
    _state: i32,
    rect: Option<Rect>,
) {
    let Some(w) = find_window(title, treat_as_regex) else {
        return;
    };
    activate_app(&w.owner);
    let Some(rect) = rect else { return };
    let pos = format!("{{{}, {}}}", rect.left, rect.top);
    let size = format!("{{{}, {}}}", rect.width(), rect.height());
    apple_script(&format!(
        "tell application \"System Events\" to tell (first process whose name is {}) to tell window {} to set {{position, size}} to {{{}, {}}}",
        quote(&w.owner),
        quote(&w.name),
        pos,
        size
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_exact_case_insensitive() {
        assert!(title_matches("My Document", "my document", false));
        assert!(!title_matches("My Document", "Other", false));
    }

    #[test]
    fn title_like_wildcards() {
        assert!(title_matches("My Document - Edited", "*Document*", false));
        assert!(title_matches("abc", "A?C", false));
        assert!(!title_matches("abc", "a*d*z", false));
    }

    #[test]
    fn title_regex_is_case_insensitive_unanchored() {
        assert!(title_matches("My Document", "doc", true));
        assert!(title_matches("My Document", "^my doc", true));
        assert!(!title_matches("My Document", "nomatch", true));
        // Invalid regex never matches (C# try/catch compatibility).
        assert!(!title_matches("My Document", "([", true));
    }

    #[test]
    fn title_empty_name_never_matches() {
        assert!(!title_matches("", "*", false));
        assert!(!title_matches("", "x", true));
    }

    #[test]
    fn quote_escapes() {
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }
}
