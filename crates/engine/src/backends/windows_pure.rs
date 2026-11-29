//! Pure helpers for the Windows backend (`backends/windows`).
//!
//! Everything here is platform-independent arithmetic/string logic so it can
//! be unit-tested on any host; the `windows` crate calls live in
//! `backends/windows/` behind `#[cfg(windows)]`.

use regex::{Regex, RegexBuilder};

use crate::command::like;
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

// ---- Clipboard format filter (ClipboardSnapshotAll / ClipboardRestoreAll) ----

/// GDI-handle clipboard formats that cannot round-trip through HGLOBAL
/// memory — skipped by the snapshot. C# `ClipboardHelper.GetClipboard`
/// enumerates ALL formats, but for these the "data" is a GDI handle, not
/// an HGLOBAL, so its `GlobalSize`/`GlobalLock`/`Marshal.Copy` produces
/// unusable bytes anyway; skipping is the practical equivalent.
/// (`CF_BITMAP`=2, `CF_PALETTE`=9, `CF_ENHMETAFILE`=14).
/// `CF_METAFILEPICT` (3) is NOT skipped: its clipboard payload is an
/// HGLOBAL `METAFILEPICT` struct, which copies/restores cleanly — the
/// reference original round-trips it.
pub const CLIPBOARD_SKIPPED_FORMATS: [u32; 3] = [2, 9, 14];

/// Whether `format` (a `EnumClipboardFormats` result) is copied into the
/// all-formats clipboard snapshot. Everything except the GDI-handle
/// formats in [`CLIPBOARD_SKIPPED_FORMATS`] is accepted.
pub fn clipboard_format_is_snapshotable(format: u32) -> bool {
    !CLIPBOARD_SKIPPED_FORMATS.contains(&format)
}

// ---- EnumDesktopWindows title matcher (FindWindowByTitle / WindowExists) ----

/// The `FindWindowByTitle`/`GetHWndByCaption` matcher: a literal pattern
/// (OrdinalIgnoreCase full-match, then `Ext.Like` wildcard) or a
/// case-insensitive regex when `treat_as_regex` is set.
pub struct TitleMatcher {
    pattern: String,
    regex: Option<Regex>,
    /// `Regex.IsMatch` threw `ArgumentException` on the first non-empty
    /// titled window — the C# enum callback has no catch, so an invalid
    /// pattern surfaces as a command error, not a wildcard fallback.
    /// Read by the enum callback in `backends/windows/window.rs`.
    pub invalid_regex: bool,
}

impl TitleMatcher {
    /// C# `FindWindowByTitle`: regex uses `RegexOptions.IgnoreCase`;
    /// an invalid pattern throws inside `Regex.IsMatch` (no catch in
    /// `EnumRegexWindowsProc`). Non-regex is
    /// `Equals(OrdinalIgnoreCase) || Like` (Like is itself
    /// case-insensitive).
    pub fn is_match(&self, title: &str) -> bool {
        if let Some(re) = &self.regex {
            return re.is_match(title);
        }
        // OrdinalIgnoreCase full-match, then Ext.Like wildcard.
        title.to_lowercase() == self.pattern.to_lowercase() || like(title, &self.pattern)
    }
}

pub fn build_matcher(title: &str, treat_as_regex: bool) -> TitleMatcher {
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
pub fn build_case_insensitive_regex(pattern: &str) -> Option<Regex> {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .ok()
}

// ---- WH_KEYBOARD_LL / WH_MOUSE_LL hook-message decoding ----
//
// The `extern "system"` procs in `backends/windows/input.rs` and the
// `dispatch_event` match in `backends/windows/recorder.rs` reduce to
// these pure decisions; the WM_* values are the winuser.h message ids.

/// `WM_KEYDOWN`.
#[allow(dead_code)] // referenced by tests + documents the message-id table
pub const WM_KEYDOWN_MSG: u32 = 0x0100;
/// `WM_KEYUP`.
#[allow(dead_code)]
pub const WM_KEYUP_MSG: u32 = 0x0101;
/// `WM_SYSKEYDOWN`.
pub const WM_SYSKEYDOWN_MSG: u32 = 0x0104;
/// `WM_SYSKEYUP`.
pub const WM_SYSKEYUP_MSG: u32 = 0x0105;
/// `WM_MOUSEMOVE`.
pub const WM_MOUSEMOVE_MSG: u32 = 0x0200;
/// `WM_LBUTTONDOWN`.
pub const WM_LBUTTONDOWN_MSG: u32 = 0x0201;
/// `WM_LBUTTONUP`.
pub const WM_LBUTTONUP_MSG: u32 = 0x0202;
/// `WM_RBUTTONDOWN`.
pub const WM_RBUTTONDOWN_MSG: u32 = 0x0204;
/// `WM_RBUTTONUP`.
pub const WM_RBUTTONUP_MSG: u32 = 0x0205;
/// `WM_MBUTTONDOWN`.
pub const WM_MBUTTONDOWN_MSG: u32 = 0x0207;
/// `WM_MBUTTONUP`.
pub const WM_MBUTTONUP_MSG: u32 = 0x0208;
/// `WM_MOUSEWHEEL`.
pub const WM_MOUSEWHEEL_MSG: u32 = 0x020A;
/// `WM_MOUSEHWHEEL`.
pub const WM_MOUSEHWHEEL_MSG: u32 = 0x020E;

/// Decoded `KBDLLHOOKSTRUCT` bits for one WH_KEYBOARD_LL callback —
/// the pure half of `kbd_hook_proc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KbdHookEvent {
    /// `LLKHF_UP` set — this is a key release.
    pub up: bool,
    /// `wParam` was `WM_SYSKEYDOWN`/`WM_SYSKEYUP` — C#
    /// `SysHook_KeyboardEvent` treats keyEventCode 261 differently from
    /// 257 (the empty-list/just-resumed skip only applies to 257).
    pub sys: bool,
}

/// `up`/`sys` for a keyboard hook callback: `up` is the `LLKHF_UP` flag
/// bit; `sys` is the wParam message being a `WM_SYSKEY*` message.
pub fn kbd_hook_event(flags: u32, msg: u32) -> KbdHookEvent {
    KbdHookEvent {
        up: flags & LLKHF_UP != 0,
        sys: matches!(msg, WM_SYSKEYDOWN_MSG | WM_SYSKEYUP_MSG),
    }
}

/// WH_MOUSE_LL `wParam` -> recorder dispatch decision — the pure half of
/// `WinInputRecorder::dispatch_event`'s mouse match (recorder.rs).
/// `Wheel` carries the resolved `MouseEventCodes` (`Wheel` for
/// `WM_MOUSEWHEEL`, `HorizontalWheel` for `WM_MOUSEHWHEEL`); every other
/// message is `Other(msg)` verbatim like the C# `(MouseEventCodes)` cast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedMouseDispatch {
    Move,
    Button(MouseEventCodes),
    Wheel(MouseEventCodes),
    Other(i32),
}

pub fn recorded_mouse_dispatch(msg: u32) -> RecordedMouseDispatch {
    match msg {
        WM_MOUSEMOVE_MSG => RecordedMouseDispatch::Move,
        WM_LBUTTONDOWN_MSG => RecordedMouseDispatch::Button(MouseEventCodes::LeftButtonDown),
        WM_LBUTTONUP_MSG => RecordedMouseDispatch::Button(MouseEventCodes::LeftButtonUp),
        WM_RBUTTONDOWN_MSG => RecordedMouseDispatch::Button(MouseEventCodes::RightButtonDown),
        WM_RBUTTONUP_MSG => RecordedMouseDispatch::Button(MouseEventCodes::RightButtonUp),
        WM_MBUTTONDOWN_MSG => RecordedMouseDispatch::Button(MouseEventCodes::MiddleButtonDown),
        WM_MBUTTONUP_MSG => RecordedMouseDispatch::Button(MouseEventCodes::MiddleButtonUp),
        WM_MOUSEWHEEL_MSG => RecordedMouseDispatch::Wheel(MouseEventCodes::Wheel),
        WM_MOUSEHWHEEL_MSG => RecordedMouseDispatch::Wheel(MouseEventCodes::HorizontalWheel),
        other => RecordedMouseDispatch::Other(other as i32),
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

    // ---- clipboard format filter ----

    #[test]
    fn clipboard_snapshot_filter_skips_gdi_handle_formats() {
        // CF_BITMAP=2, CF_PALETTE=9, CF_ENHMETAFILE=14 carry GDI handles,
        // not HGLOBALs — rejected.
        for f in [2u32, 9, 14] {
            assert!(!clipboard_format_is_snapshotable(f), "format {f}");
        }
        // Everything else round-trips: CF_TEXT=1, CF_METAFILEPICT=3
        // (an HGLOBAL METAFILEPICT struct — the reference original
        // round-trips it), CF_UNICODETEXT=13, and registered/private
        // formats.
        for f in [0u32, 1, 3, 8, 13, 17, 0xC000_0001] {
            assert!(clipboard_format_is_snapshotable(f), "format {f}");
        }
    }

    // ---- enum-window title matcher ----

    #[test]
    fn title_matcher_literal_is_case_insensitive() {
        let m = build_matcher("Notepad", false);
        assert!(!m.invalid_regex);
        assert!(m.is_match("notepad"));
        assert!(m.is_match("NOTEPAD"));
        // Ext.Like is UNANCHORED: the literal is a substring match too.
        assert!(m.is_match("Untitled - Notepad"));
        assert!(!m.is_match("Note pad"));
        assert!(!m.is_match("wordpad"));
    }

    #[test]
    fn title_matcher_literal_like_wildcards() {
        // Non-regex falls through to Ext.Like when the literal
        // OrdinalIgnoreCase compare fails — `*`/`?` are wildcards and the
        // match is unanchored + case-insensitive.
        let m = build_matcher("*notepad*", false);
        assert!(m.is_match("Untitled - Notepad"));
        assert!(m.is_match("NOTEPAD"));
        assert!(!m.is_match("wordpad"));
        let q = build_matcher("Notep?d", false);
        assert!(q.is_match("notepad"));
        assert!(!q.is_match("notead"));
    }

    #[test]
    fn title_matcher_regex_is_ignore_case_and_unanchored() {
        let m = build_matcher("note.*pad", true);
        assert!(!m.invalid_regex);
        assert!(m.is_match("Notepad"));
        // RegexOptions.IgnoreCase + unanchored IsMatch: matches inside a
        // longer title.
        assert!(m.is_match("NOTEPAD.exe - x"));
        assert!(!m.is_match("wordpad"));
    }

    #[test]
    fn title_matcher_invalid_regex_flags_instead_of_matching() {
        // C# `Regex.IsMatch` throws ArgumentException on the first titled
        // window — the matcher must flag `invalid_regex` (the enum proc
        // turns it into a post-enum panic), NOT degrade to wildcard.
        let m = build_matcher("([unclosed", true);
        assert!(m.invalid_regex);
        assert!(m.regex.is_none());
        // Non-regex mode never flags, even for regex-looking patterns.
        let lit = build_matcher("([unclosed", false);
        assert!(!lit.invalid_regex);
        // A VALID regex pattern does not flag.
        let ok = build_matcher("a+b", true);
        assert!(!ok.invalid_regex);
        assert!(ok.is_match("xxabbb"));
    }

    // ---- keyboard hook decoding ----

    #[test]
    fn kbd_hook_event_up_flag_and_sys_messages() {
        // LLKHF_UP alone decides `up`, regardless of the message.
        assert_eq!(
            kbd_hook_event(LLKHF_UP, WM_KEYDOWN_MSG),
            KbdHookEvent {
                up: true,
                sys: false
            }
        );
        // Injected/extended flag bits do not affect `up`.
        assert_eq!(
            kbd_hook_event(0x10 | 0x20, WM_KEYUP_MSG),
            KbdHookEvent {
                up: false,
                sys: false
            }
        );
        // WM_SYSKEY* messages mark `sys` for BOTH down and up.
        for msg in [WM_SYSKEYDOWN_MSG, WM_SYSKEYUP_MSG] {
            for flags in [0u32, LLKHF_UP] {
                let e = kbd_hook_event(flags, msg);
                assert!(e.sys, "msg {msg:#x} flags {flags:#x}");
                assert_eq!(e.up, flags & LLKHF_UP != 0);
            }
        }
        // Plain key messages are never `sys`.
        for msg in [WM_KEYDOWN_MSG, WM_KEYUP_MSG, 0x0201] {
            assert!(!kbd_hook_event(0, msg).sys, "msg {msg:#x}");
        }
    }

    // ---- mouse hook dispatch table ----

    #[test]
    fn recorded_mouse_dispatch_maps_all_known_messages() {
        assert_eq!(
            recorded_mouse_dispatch(WM_MOUSEMOVE_MSG),
            RecordedMouseDispatch::Move
        );
        for (msg, code) in [
            (WM_LBUTTONDOWN_MSG, MouseEventCodes::LeftButtonDown),
            (WM_LBUTTONUP_MSG, MouseEventCodes::LeftButtonUp),
            (WM_RBUTTONDOWN_MSG, MouseEventCodes::RightButtonDown),
            (WM_RBUTTONUP_MSG, MouseEventCodes::RightButtonUp),
            (WM_MBUTTONDOWN_MSG, MouseEventCodes::MiddleButtonDown),
            (WM_MBUTTONUP_MSG, MouseEventCodes::MiddleButtonUp),
        ] {
            assert_eq!(
                recorded_mouse_dispatch(msg),
                RecordedMouseDispatch::Button(code),
                "msg {msg:#x}"
            );
        }
        assert_eq!(
            recorded_mouse_dispatch(WM_MOUSEWHEEL_MSG),
            RecordedMouseDispatch::Wheel(MouseEventCodes::Wheel)
        );
        assert_eq!(
            recorded_mouse_dispatch(WM_MOUSEHWHEEL_MSG),
            RecordedMouseDispatch::Wheel(MouseEventCodes::HorizontalWheel)
        );
    }

    #[test]
    fn recorded_mouse_dispatch_passes_unknown_messages_verbatim() {
        // C# `(MouseEventCodes)mouseEventCode` — XBUTTON (523-525) and
        // any other unrecognized hook message survives as `Other(msg)`,
        // NOT filtered to a known button.
        for msg in [0x020Bu32, 0x020Cu32, 523, 524, 525, 0xFFFF_FFFF] {
            assert_eq!(
                recorded_mouse_dispatch(msg),
                RecordedMouseDispatch::Other(msg as i32),
                "msg {msg:#x}"
            );
        }
    }

    // ---- wheel delta (SystemHook.cs:147 whole-DWORD signed division) ----

    #[test]
    fn windows_wheel_field_delta_signed_division_edges() {
        use crate::recording::windows_wheel_field_delta;
        // Positive delta, clean low word: 120 << 16 / 65536 = 120.
        assert_eq!(windows_wheel_field_delta(0x0078_0000), 120);
        // Negative delta truncates toward zero like C# int division.
        assert_eq!(windows_wheel_field_delta(0xFF88_0000), -120);
        // The WHOLE DWORD is divided — the low MK_* word stays in, so a
        // negative delta with modifier flags records a different raw
        // value than the xplat's clean-high-word read.
        // 0xFF880008 as i32 = -7_864_312; /65536 = -119 (trunc toward 0).
        assert_eq!(windows_wheel_field_delta(0xFF88_0008), -119);
        assert_eq!(windows_wheel_field_delta(0xFF88_0000), -120);
        // Positive deltas are unaffected in practice (low word < 65536
        // can't push the quotient across a boundary the same way, but
        // the raw value DOES include it: 0x00780004 -> 120).
        assert_eq!(windows_wheel_field_delta(0x0078_0004), 120);
        // Zero and tiny magnitudes.
        assert_eq!(windows_wheel_field_delta(0), 0);
        assert_eq!(windows_wheel_field_delta(0x0000_FFFF), 0);
        // i32::MIN high word — the extreme negative delta.
        assert_eq!(windows_wheel_field_delta(0x8000_0000), -32768);
        // -1 / 65536 truncates toward zero (same as C# int division) -> 0.
        assert_eq!(windows_wheel_field_delta(0xFFFF_FFFF), 0);
    }

    // ---- keycode tables (primitives VK <-> name round-trips) ----

    #[test]
    fn vk_key_name_tables_round_trip_both_directions() {
        use crate::primitives::{key_name_by_vk, vk_by_key_name};
        // Every VK 0..=0xFF: key_name_by_vk emits either a table name
        // (all present in vk_by_key_name's inverse table, including the
        // Enter/PageUP/PageDOWN aliases) or "KeyCode<n>" which parses
        // back to n — the round-trip must be exact.
        for vk in 0..=0xFFi32 {
            let name = key_name_by_vk(vk);
            let back = vk_by_key_name(&name);
            assert_eq!(back, vk, "vk {vk} -> {name:?} -> {back}");
        }
        // Spot-check the documented alias pairs and table quirks.
        assert_eq!(vk_by_key_name("Enter"), 13);
        assert_eq!(vk_by_key_name("Return"), 13);
        assert_eq!(key_name_by_vk(13), "Enter");
        assert_eq!(vk_by_key_name("Prior"), 33);
        assert_eq!(vk_by_key_name("PageUP"), 33);
        assert_eq!(key_name_by_vk(33), "PageUP");
        assert_eq!(vk_by_key_name("Next"), 34);
        assert_eq!(key_name_by_vk(34), "PageDOWN");
        // Unknown names -> 0; unknown vks -> KeyCode<n> -> n.
        assert_eq!(vk_by_key_name("Bogus"), 0);
        assert_eq!(key_name_by_vk(200), "KeyCode200");
        assert_eq!(vk_by_key_name("KeyCode200"), 200);
    }

    // ---- DIB stride/pixel conversion odd widths (screen_iface) ----

    #[test]
    fn dib_stride_and_unpack_cover_odd_widths() {
        use crate::backends::screen_iface::{bgr24_dib_to_rgb24, bgr24_stride};
        // Odd widths pad each row to a 4-byte boundary: w*3 = 15 -> 16,
        // w*3 = 21 -> 24, w*3 = 27 -> 28.
        for (w, stride) in [(5i32, 16i32), (7, 24), (9, 28)] {
            assert_eq!(bgr24_stride(w), stride, "width {w}");
            // Build a w*h= w*1 BGR buffer + pad, verify unpack.
            let mut dib = vec![0u8; stride as usize];
            for x in 0..w as usize {
                dib[x * 3] = 10;
                dib[x * 3 + 1] = 20;
                dib[x * 3 + 2] = 30;
            }
            let rgb = bgr24_dib_to_rgb24(&dib, w, 1).unwrap();
            assert_eq!(rgb.len(), w as usize * 3);
            for px in rgb.chunks_exact(3) {
                assert_eq!(px, [30, 20, 10]); // BGR -> RGB
            }
        }
        // Width 1 is the maximal-padding case (3 -> 4).
        assert_eq!(bgr24_stride(1), 4);
    }
}
