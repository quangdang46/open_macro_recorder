//! Direct `CGWindowListCopyWindowInfo` access — a port of xplat
//! `MacOSBackend.GetOnscreenWindows`/`WindowInfo`. xcap's `Window` API
//! does not expose `kCGWindowLayer` (needed for the C#
//! `GetFrontWindow`/`GetWindowTitles` layer-0 filter) and its capture
//! path uses `kCGWindowListOptionAll` instead of the C#'
//! `kCGWindowListOptionOnScreenOnly`.

use std::ffi::c_void;

use core_foundation::base::TCFType;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::display::CGDisplay;
use core_graphics::window::kCGWindowListOptionOnScreenOnly;

/// One `CGWindowListCopyWindowInfo` row — xplat `WindowInfo`.
#[derive(Debug, Clone)]
pub struct WindowEntry {
    /// `kCGWindowOwnerName` (the app name used by activate/AppleScript).
    pub owner: String,
    /// `kCGWindowName` — may be empty.
    pub name: String,
    /// `kCGWindowLayer` — 0 for ordinary app windows.
    pub layer: i32,
    /// `kCGWindowBounds` as `(x, y, width, height)` in points; `None`
    /// when the key is absent (the C# `WindowInfo` defaults all four
    /// fields to 0 in that case).
    pub bounds: Option<(f64, f64, f64, f64)>,
}

impl WindowEntry {
    /// C# `GetFrontWindowBounds`: `(int)X, (int)Y, (int)(X+Width),
    /// (int)(Y+Height)` — each component truncated independently, and a
    /// missing bounds dict yields the all-zero rect, not `None`.
    pub fn bounds_rect(&self) -> crate::primitives::Rect {
        let (x, y, w, h) = self.bounds.unwrap_or((0.0, 0.0, 0.0, 0.0));
        crate::primitives::Rect::new(x as i32, y as i32, (x + w) as i32, (y + h) as i32)
    }
}

fn dict_value(dict: &CFDictionary, key: &str) -> Option<*const c_void> {
    let k = CFString::new(key);
    dict.find(k.as_concrete_TypeRef() as *const c_void)
        .map(|item| *item)
}

fn number_f64(dict: &CFDictionary, key: &str) -> Option<f64> {
    let ptr = dict_value(dict, key)?;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: window-info values for these keys are always CFNumber.
    let n = unsafe { CFNumber::wrap_under_get_rule(ptr as _) };
    n.to_f64()
}

fn string_value(dict: &CFDictionary, key: &str) -> String {
    let Some(ptr) = dict_value(dict, key) else {
        return String::new();
    };
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: name/owner values are CFString (or absent).
    let s = unsafe { CFString::wrap_under_get_rule(ptr as _) }.to_string();
    // C# reads titles through `CFStringGetCString(..., bufferSize=1024,
    // kCFStringEncodingUTF8)` into a `StringBuilder(1024)` — the budget
    // is UTF-8 BYTES (not UTF-16 units): ~350 CJK chars (~1050 UTF-8
    // bytes) already fail and yield "".
    if s.len() > 1023 {
        return String::new();
    }
    s
}

fn parse_entry(dict: &CFDictionary) -> WindowEntry {
    let bounds = dict_value(dict, "kCGWindowBounds").and_then(|ptr| {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: kCGWindowBounds is a CFDictionary of X/Y/Width/Height.
        let b = unsafe { CFDictionary::wrap_under_get_rule(ptr as _) };
        // C# `CFDictGetDouble` defaults each missing key to 0 — a
        // partial bounds dict keeps the present components, it does
        // NOT collapse the whole rect to all-zero.
        Some((
            number_f64(&b, "X").unwrap_or(0.0),
            number_f64(&b, "Y").unwrap_or(0.0),
            number_f64(&b, "Width").unwrap_or(0.0),
            number_f64(&b, "Height").unwrap_or(0.0),
        ))
    });
    WindowEntry {
        owner: string_value(dict, "kCGWindowOwnerName"),
        name: string_value(dict, "kCGWindowName"),
        // C# `(int)CFDictGetDouble(...)` — truncate like `as i32`.
        layer: number_f64(dict, "kCGWindowLayer").unwrap_or(0.0) as i32,
        bounds,
    }
}

/// `GetOnscreenWindows` — every on-screen window in z-order
/// (front-to-back), all layers.
pub fn onscreen_windows() -> Vec<WindowEntry> {
    let Some(arr) = CGDisplay::window_list_info(kCGWindowListOptionOnScreenOnly, None) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let ptr = *item;
            if ptr.is_null() {
                return None;
            }
            // SAFETY: each element is a CFDictionaryRef.
            let dict = unsafe { CFDictionary::wrap_under_get_rule(ptr as _) };
            Some(parse_entry(&dict))
        })
        .collect()
}

/// `GetFrontWindow` — first z-order window with `Layer == 0` and a
/// non-empty name.
pub fn front_window() -> Option<WindowEntry> {
    onscreen_windows()
        .into_iter()
        .find(|w| w.layer == 0 && !w.name.is_empty())
}

/// `GetWindowTitles` — layer-0 named windows, distinct titles in
/// z-order.
pub fn window_titles() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in onscreen_windows() {
        if w.layer == 0 && !w.name.is_empty() && !out.contains(&w.name) {
            out.push(w.name);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariants that hold even on a headless/minimal session: every
    /// parsed entry has sane geometry and the layer-0 filters behave.
    #[test]
    fn window_list_parses_and_filters() {
        let all = onscreen_windows();
        for w in &all {
            assert!(w.bounds.is_none_or(|(_, _, wd, ht)| wd >= 0.0 && ht >= 0.0));
        }
        // `front_window` is the first layer-0 named window in z-order.
        let expected = all.iter().find(|w| w.layer == 0 && !w.name.is_empty());
        let front = front_window();
        match (front.as_ref(), expected) {
            (Some(f), Some(e)) => assert_eq!(
                (f.owner.as_str(), f.name.as_str()),
                (e.owner.as_str(), e.name.as_str())
            ),
            (None, None) => {}
            _ => panic!(
                "front_window mismatch: {:?} vs {:?}",
                front.as_ref().map(|w| w.name.as_str()),
                expected.map(|w| w.name.as_str())
            ),
        }
        let titles = window_titles();
        assert_eq!(titles.len(), {
            let mut d = titles.clone();
            d.sort();
            d.dedup();
            d.len()
        });
        assert!(titles.iter().all(|t| !t.is_empty()));
    }
}
