//! Pure helpers for the Windows backend (`backends/windows`).
//!
//! Everything here is platform-independent arithmetic/string logic so it can
//! be unit-tested on any host; the `windows` crate calls live in
//! `backends/windows/` behind `#[cfg(windows)]`.

use crate::primitives::{HotkeyModifiers, MouseEventCodes};

// ---- Win32 constant values (kept as plain ints so this file needs no
// `windows` crate on non-Windows targets) ----

pub const MOUSEEVENTF_MOVE: u32 = 0x0001;
pub const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
pub const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
pub const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
pub const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
pub const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
pub const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
pub const MOUSEEVENTF_WHEEL: u32 = 0x0800;
pub const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
pub const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
pub const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;

pub const KEYBD_EVENT_FLAG_EXTENDED: u32 = 0x0001;
pub const KEYBD_EVENT_FLAG_KEYUP: u32 = 0x0002;
pub const KEYBD_EVENT_FLAG_UNICODE: u32 = 0x0004;

/// KBDLLHOOKSTRUCT.flags bits.
pub const LLKHF_UP: u32 = 0x80;
#[allow(dead_code)]
pub const LLKHF_INJECTED: u32 = 0x10;

/// RegisterHotKey ids must fit in 0x0000..=0xBFFF.
pub const HOTKEY_ID_MAX: i32 = 0xBFFF;

/// `mouse_event` dwFlags for a `MouseEventCodes` playback event. Mirrors
/// `WindowsBackend.SendMouseButton`; `Move`/`Click`/`RightClick` return
/// `None` (the C# `default: return`).
pub fn mouse_button_dword_flags(code: MouseEventCodes) -> Option<u32> {
    match code {
        MouseEventCodes::LeftButtonDown => Some(MOUSEEVENTF_LEFTDOWN),
        MouseEventCodes::LeftButtonUp => Some(MOUSEEVENTF_LEFTUP),
        MouseEventCodes::RightButtonDown => Some(MOUSEEVENTF_RIGHTDOWN),
        MouseEventCodes::RightButtonUp => Some(MOUSEEVENTF_RIGHTUP),
        MouseEventCodes::MiddleButtonDown => Some(MOUSEEVENTF_MIDDLEDOWN),
        MouseEventCodes::MiddleButtonUp => Some(MOUSEEVENTF_MIDDLEUP),
        MouseEventCodes::Wheel => Some(MOUSEEVENTF_WHEEL),
        MouseEventCodes::HorizontalWheel => Some(MOUSEEVENTF_HWHEEL),
        _ => None,
    }
}

/// Port of the `SendKey` quirk: VK_SHIFT(16)/VK_LSHIFT(160) are sent as
/// VK_RSHIFT(161).
pub fn keyboard_send_vk(vk: i32) -> i32 {
    if vk == 16 || vk == 160 {
        161
    } else {
        vk
    }
}

/// `KEYEVENTF_EXTENDEDKEY` is set for VKs 33-46, 91-93, 96-105
/// (WindowsBackend.SendKey).
pub fn is_extended_vk(vk: i32) -> bool {
    (33..=46).contains(&vk) || (91..=93).contains(&vk) || (96..=105).contains(&vk)
}

/// `dwFlags` for one injected key event (before OR-ing in UNICODE).
pub fn keyboard_event_flags(vk: i32, key_up: bool) -> u32 {
    let mut flags = if is_extended_vk(vk) {
        KEYBD_EVENT_FLAG_EXTENDED
    } else {
        0
    };
    if key_up {
        flags |= KEYBD_EVENT_FLAG_KEYUP;
    }
    flags
}

/// `dwFlags` for one `keybd_event`-style injected key event — the
/// `MacroCommand.SendControlV` path. Unlike [`keyboard_event_flags`]
/// this FORCES `KEYEVENTF_EXTENDEDKEY` on every VK (the original passes
/// flags `1`/`3` unconditionally, so even 'V' goes out extended) and is
/// always paired with `wScan = 0` (`bScan = 0`).
pub fn keybd_event_flags(key_up: bool) -> u32 {
    let mut flags = KEYBD_EVENT_FLAG_EXTENDED;
    if key_up {
        flags |= KEYBD_EVENT_FLAG_KEYUP;
    }
    flags
}

/// Normalize a pixel coordinate into SendInput absolute space (0..=65535)
/// over a rect with the given `origin`/`extent`. `extent <= 1` yields 0.
pub fn abs_coord_65535(pos: i32, origin: i32, extent: i32) -> u32 {
    if extent <= 1 {
        return 0;
    }
    let span = i64::from(extent) - 1;
    let rel = i64::from(pos) - i64::from(origin);
    let v = rel * 65535 / span;
    v.clamp(0, 65535) as u32
}

/// `RegisterHotKey` fsModifiers: HotkeyModifiers bits already equal the
/// MOD_ALT/MOD_CONTROL/MOD_SHIFT/MOD_WIN values (1/2/4/8); pass through.
pub fn hotkey_fs_modifiers(mods: HotkeyModifiers) -> u32 {
    mods.0 as u32
}

/// RegisterHotKey id wrap-around for the hotkey pump's shared counter:
/// ids must stay in `0x0000..=0xBFFF`; reaching [`HOTKEY_ID_MAX`] wraps
/// back to 1 (id 0 is never issued). Pure so the wrap is testable
/// off-Windows; consumed by `backends/windows/input.rs`.
pub fn hotkey_next_id(next_id: i32) -> i32 {
    if next_id >= HOTKEY_ID_MAX {
        1
    } else {
        next_id + 1
    }
}

/// `Process.ProcessName` semantics for ENUMERATED names: .NET strips the
/// LAST extension whatever it is (`foo.com` -> `foo`), unlike the
/// query-side `.exe`-only strip in `process_match`. Only used by
/// `process_names()`.
///
/// Mirrors `Path.GetExtension`'s edge rules: a TRAILING dot is not an
/// extension (`"foo."` keeps its dot), and a leading-only dot makes the
/// whole name the extension (`".hidden"` -> `""`).
pub fn strip_process_name_extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => &name[..i],
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_flags_match_csharp_switch() {
        assert_eq!(
            mouse_button_dword_flags(MouseEventCodes::LeftButtonDown),
            Some(MOUSEEVENTF_LEFTDOWN)
        );
        assert_eq!(
            mouse_button_dword_flags(MouseEventCodes::MiddleButtonUp),
            Some(MOUSEEVENTF_MIDDLEUP)
        );
        assert_eq!(
            mouse_button_dword_flags(MouseEventCodes::HorizontalWheel),
            Some(MOUSEEVENTF_HWHEEL)
        );
        assert_eq!(mouse_button_dword_flags(MouseEventCodes::Move), None);
        assert_eq!(mouse_button_dword_flags(MouseEventCodes::Click), None);
    }

    #[test]
    fn shift_vk_quirk() {
        assert_eq!(keyboard_send_vk(16), 161);
        assert_eq!(keyboard_send_vk(160), 161);
        assert_eq!(keyboard_send_vk(65), 65);
        assert_eq!(keyboard_send_vk(162), 162);
    }

    #[test]
    fn extended_vk_ranges() {
        for vk in [33, 46, 91, 93, 96, 105] {
            assert!(is_extended_vk(vk), "vk {vk} should be extended");
        }
        for vk in [0, 32, 47, 90, 94, 95, 106, 144] {
            assert!(!is_extended_vk(vk), "vk {vk} should not be extended");
        }
    }

    #[test]
    fn key_flags() {
        assert_eq!(keyboard_event_flags(65, false), 0);
        assert_eq!(keyboard_event_flags(65, true), KEYBD_EVENT_FLAG_KEYUP);
        assert_eq!(keyboard_event_flags(46, false), KEYBD_EVENT_FLAG_EXTENDED);
        assert_eq!(
            keyboard_event_flags(46, true),
            KEYBD_EVENT_FLAG_EXTENDED | KEYBD_EVENT_FLAG_KEYUP
        );
        // VK_RETURN (13) is NOT in the extended ranges.
        assert_eq!(keyboard_event_flags(13, false), 0);
    }

    #[test]
    fn keybd_event_flags_always_extended() {
        // SendControlV passes flags 1 (down) / 3 (up) to keybd_event for
        // BOTH VK_LCONTROL and 'V' — extended is forced even for VKs
        // outside `is_extended_vk` ranges.
        assert_eq!(keybd_event_flags(false), KEYBD_EVENT_FLAG_EXTENDED);
        assert_eq!(
            keybd_event_flags(true),
            KEYBD_EVENT_FLAG_EXTENDED | KEYBD_EVENT_FLAG_KEYUP
        );
        // Down has no KEYUP bit.
        assert_eq!(keybd_event_flags(false) & KEYBD_EVENT_FLAG_KEYUP, 0);
    }

    #[test]
    fn abs_coord_normalization() {
        // Primary-monitor style: origin 0, width 100 -> edges map to 0/65535.
        assert_eq!(abs_coord_65535(0, 0, 100), 0);
        assert_eq!(abs_coord_65535(99, 0, 100), 65535);
        assert_eq!(abs_coord_65535(50, 0, 100), 50 * 65535 / 99);
        // Negative virtual origin (monitor left of primary).
        assert_eq!(abs_coord_65535(-1920, -1920, 3840), 0);
        assert_eq!(abs_coord_65535(1919, -1920, 3840), 65535);
        // Out-of-range clamps.
        assert_eq!(abs_coord_65535(-5000, 0, 100), 0);
        assert_eq!(abs_coord_65535(99999, 0, 100), 65535);
        assert_eq!(abs_coord_65535(10, 0, 1), 0);
    }

    #[test]
    fn hotkey_id_wrap() {
        assert_eq!(hotkey_next_id(1), 2);
        assert_eq!(hotkey_next_id(HOTKEY_ID_MAX - 1), HOTKEY_ID_MAX);
        assert_eq!(hotkey_next_id(HOTKEY_ID_MAX), 1);
        assert_eq!(hotkey_next_id(HOTKEY_ID_MAX + 5), 1);
    }

    #[test]
    fn strip_process_name_extension_matches_process_name() {
        assert_eq!(strip_process_name_extension("notepad.exe"), "notepad");
        assert_eq!(strip_process_name_extension("foo.com"), "foo");
        assert_eq!(strip_process_name_extension("foo.bar.exe"), "foo.bar");
        assert_eq!(strip_process_name_extension("chrome"), "chrome");
        assert_eq!(strip_process_name_extension(".hidden"), "");
        assert_eq!(strip_process_name_extension("foo."), "foo.");
        assert_eq!(strip_process_name_extension(".."), "..");
        assert_eq!(
            strip_process_name_extension("archive.tar.gz"),
            "archive.tar"
        );
    }
}
