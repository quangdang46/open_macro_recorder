//! Rust-side helpers for the `HotkeyControl` Slint component.
//!
//! These mirror the logic inside `hotkey_control.slint` for consumers that
//! only deal with the `(vk_code, modifiers)` pair outside of the UI, e.g.
//! serialising a hotkey or comparing chords. The component itself keeps its
//! state in the `vk-code` / `modifier-flags` properties.

/// `HotkeyModifiers.Alt` from the engine (`MacroRecorder.Hotkey.HotkeyModifiers`).
pub const MOD_ALT: i32 = 1;
/// `HotkeyModifiers.Control`.
pub const MOD_CTRL: i32 = 2;
/// `HotkeyModifiers.Shift`.
pub const MOD_SHIFT: i32 = 4;
/// `HotkeyModifiers.Win` (recorder variant only).
pub const MOD_WIN: i32 = 8;

/// Windows virtual-key codes used by the component (subset of `winapi`/`windows`
/// VK constants, kept as plain `i32` so the engine does not need a Win32 dep).
pub mod vk {
    pub const BACK: i32 = 0x08;
    pub const TAB: i32 = 0x09;
    pub const RETURN: i32 = 0x0D;
    pub const SHIFT: i32 = 0x10;
    pub const CONTROL: i32 = 0x11;
    pub const MENU: i32 = 0x12;
    pub const PAUSE: i32 = 0x13;
    pub const CAPITAL: i32 = 0x14;
    pub const ESCAPE: i32 = 0x1B;
    pub const SPACE: i32 = 0x20;
    pub const PRIOR: i32 = 0x21; // PageUp
    pub const NEXT: i32 = 0x22; // PageDown
    pub const END: i32 = 0x23;
    pub const HOME: i32 = 0x24;
    pub const LEFT: i32 = 0x25;
    pub const UP: i32 = 0x26;
    pub const RIGHT: i32 = 0x27;
    pub const DOWN: i32 = 0x28;
    pub const SELECT: i32 = 0x29;
    pub const PRINT: i32 = 0x2A;
    pub const EXECUTE: i32 = 0x2B;
    pub const SNAPSHOT: i32 = 0x2C; // PrintScreen
    pub const INSERT: i32 = 0x2D;
    pub const DELETE: i32 = 0x2E;
    pub const HELP: i32 = 0x2F;
    pub const LWIN: i32 = 0x5B;
    pub const RWIN: i32 = 0x5C;
    pub const APPS: i32 = 0x5D;
    pub const NUMPAD0: i32 = 0x60;
    pub const F1: i32 = 0x70;
    pub const OEM_1: i32 = 0xBA; // ;:
    pub const OEM_PLUS: i32 = 0xBB; // =+
    pub const OEM_COMMA: i32 = 0xBC; // ,<
    pub const OEM_MINUS: i32 = 0xBD; // -_
    pub const OEM_PERIOD: i32 = 0xBE; // .>
    pub const OEM_2: i32 = 0xBF; // /?
    pub const OEM_3: i32 = 0xC0; // `~
    pub const OEM_4: i32 = 0xDB; // [{
    pub const OEM_5: i32 = 0xDC; // \|
    pub const OEM_6: i32 = 0xDD; // ]}
    pub const OEM_7: i32 = 0xDE; // '"
    pub const ATTN: i32 = 0xF6;
    pub const CRSEL: i32 = 0xF7;
    pub const EXSEL: i32 = 0xF8;
    pub const EREOF: i32 = 0xF9;
    pub const PLAY: i32 = 0xFA;
    pub const ZOOM: i32 = 0xFB;
    pub const NONAME: i32 = 0xFC;
    pub const PA1: i32 = 0xFD;
    pub const OEM_CLEAR: i32 = 0xFE;
}

/// `true` when the chord carries no key (vk_code == 0), matching
/// `Hotkey.Empty` in the C# code (`(int)KeyCode == 0`).
pub fn is_empty(vk_code: i32) -> bool {
    vk_code == 0
}

/// Display name for a VK code — mirrors the xplat reference
/// `HotkeyBindings.KeyName` (`reference-design/src/MacroRecorder.App/
/// HotkeyBindings.cs:40-64`), which approximates
/// `Hotkey.GetStringRepresentation`: `vk <= 0x39` loses its first char
/// (`Back` -> `"ack"`, `Return` -> `"eturn"`), digits render bare, and
/// unknown VKs fall back to `"0x{vk:X2}"`.
pub fn key_name(vk_code: i32) -> String {
    let name = match vk_code {
        0x70..=0x87 => format!("F{}", vk_code - 0x6F),
        0x30..=0x39 => format!("D{}", (b'0' + (vk_code - 0x30) as u8) as char),
        0x41..=0x5A => ((b'A' + (vk_code - 0x41) as u8) as char).to_string(),
        vk::BACK => "Back".to_string(),
        vk::TAB => "Tab".to_string(),
        vk::RETURN => "Return".to_string(),
        vk::ESCAPE => "Escape".to_string(),
        vk::SPACE => "Space".to_string(),
        vk::PRIOR => "PageUp".to_string(),
        vk::NEXT => "PageDown".to_string(),
        vk::END => "End".to_string(),
        vk::HOME => "Home".to_string(),
        vk::LEFT => "Left".to_string(),
        vk::UP => "Up".to_string(),
        vk::RIGHT => "Right".to_string(),
        vk::DOWN => "Down".to_string(),
        vk::SNAPSHOT => "PrintScreen".to_string(),
        vk::INSERT => "Insert".to_string(),
        vk::DELETE => "Delete".to_string(),
        0x60 => "NumPad0".to_string(),
        0x61 => "NumPad1".to_string(),
        0x62 => "NumPad2".to_string(),
        0x63 => "NumPad3".to_string(),
        0x64 => "NumPad4".to_string(),
        0x65 => "NumPad5".to_string(),
        0x66 => "NumPad6".to_string(),
        0x67 => "NumPad7".to_string(),
        0x68 => "NumPad8".to_string(),
        0x69 => "NumPad9".to_string(),
        0x6A => "Multiply".to_string(),
        0x6B => "Add".to_string(),
        0x6C => "Separator".to_string(),
        0x6D => "Subtract".to_string(),
        0x6E => "Decimal".to_string(),
        0x6F => "Divide".to_string(),
        0xBA => "Oem1".to_string(),
        0xBB => "OemPlus".to_string(),
        0xBC => "OemComma".to_string(),
        0xBD => "OemMinus".to_string(),
        0xBE => "OemPeriod".to_string(),
        0xBF => "Oem2".to_string(),
        0xC0 => "Oem3".to_string(),
        0xDB => "Oem4".to_string(),
        0xDC => "Oem5".to_string(),
        0xDD => "Oem6".to_string(),
        0xDE => "Oem7".to_string(),
        0xDF => "Oem8".to_string(),
        0xE2 => "Oem102".to_string(),
        _ => format!("0x{vk_code:02X}"),
    };
    // `vk <= 0x39 && name.Length > 1` -> `name[1..]` (Substring(1) quirk).
    if vk_code <= 0x39 && name.chars().count() > 1 {
        name.chars().skip(1).collect()
    } else {
        name
    }
}

/// `event.text` for special keys carries the key CHAR, not the `Key`
/// variant name: editing keys arrive as control codes, the rest as PUA
/// chars (i-slint-common `key_codes.rs`). Maps those chars to VK;
/// `None` for printable/unknown chars (handled by the ASCII table).
fn slint_key_char_vk(c: char) -> Option<i32> {
    let vk = match c {
        '\u{0008}' => 8,                              // Backspace
        '\u{0009}' | '\u{0019}' => 9,                 // Tab / Backtab
        '\u{000a}' => 13,                             // Return
        '\u{001b}' => 27,                             // Escape
        '\u{007f}' => 46,                             // Delete
        '\u{0010}' | '\u{0015}' => 16,                // Shift / ShiftR -> ShiftKey
        '\u{0011}' | '\u{0016}' => 17,                // Control / ControlR -> ControlKey
        '\u{0012}' => 18,                             // Alt -> Menu
        '\u{0013}' => 165,                            // AltGr -> RMenu
        '\u{0014}' => 20,                             // CapsLock
        '\u{0017}' => 91,                             // Meta -> LWin
        '\u{0018}' => 92,                             // MetaR -> RWin
        '\u{0020}' => 32,                             // Space
        '\u{f700}' => 38,                             // UpArrow
        '\u{f701}' => 40,                             // DownArrow
        '\u{f702}' => 37,                             // LeftArrow
        '\u{f703}' => 39,                             // RightArrow
        '\u{f704}'..='\u{f71b}' => c as i32 - 0xF694, // F1..F24 -> 112..135
        '\u{f727}' => 45,                             // Insert
        '\u{f729}' => 36,                             // Home
        '\u{f72b}' => 35,                             // End
        '\u{f72c}' => 33,                             // PageUp
        '\u{f72d}' => 34,                             // PageDown
        '\u{f72f}' => 145,                            // ScrollLock
        '\u{f730}' => 19,                             // Pause
        '\u{f731}' => 44,                             // SysReq / PrintScreen
        '\u{f735}' => 93,                             // Menu / Apps
        '\u{f748}' => 166,                            // BrowserBack
        _ => return None,
    };
    Some(vk)
}

/// `event.text` (a Slint `Key` name or printable char) -> Windows VK.
/// Mirrors `vk-for-text` in `hotkey_control.slint` — the two must stay in
/// sync; -1 means unmapped (IME, media keys, ...).
pub fn vk_for_text(t: &str) -> i32 {
    let vk = match t {
        "Backspace" => 8,
        "Tab" | "Backtab" => 9,
        "Return" => 13,
        "Escape" => 27,
        "Delete" => 46,
        // WinForms `KeyEventArgs.KeyCode` reports the GENERIC
        // ShiftKey/ControlKey/Menu (16/17/18) for BOTH left and right
        // physical modifier presses — verified under the reference's .NET
        // Framework 4.x (VK_LSHIFT and VK_RSHIFT both give KeyCode 16).
        // AltGr keeps VK_RMENU 165 for the `needNonAltGrModifier` lists.
        "Shift" | "ShiftR" => 16,     // -> Keys.ShiftKey
        "Control" | "ControlR" => 17, // -> Keys.ControlKey
        "Alt" => 18,                  // VK_MENU -> Keys.Menu
        "AltGr" => 165,               // VK_RMENU -> Keys.RMenu
        "CapsLock" => 20,
        "Meta" => 91,  // VK_LWIN
        "MetaR" => 92, // VK_RWIN
        "Space" => 32,
        "UpArrow" => 38,
        "DownArrow" => 40,
        "LeftArrow" => 37,
        "RightArrow" => 39,
        "F1" => 112,
        "F2" => 113,
        "F3" => 114,
        "F4" => 115,
        "F5" => 116,
        "F6" => 117,
        "F7" => 118,
        "F8" => 119,
        "F9" => 120,
        "F10" => 121,
        "F11" => 122,
        "F12" => 123,
        "F13" => 124,
        "F14" => 125,
        "F15" => 126,
        "F16" => 127,
        "F17" => 128,
        "F18" => 129,
        "F19" => 130,
        "F20" => 131,
        "F21" => 132,
        "F22" => 133,
        "F23" => 134,
        "F24" => 135,
        "Insert" => 45,
        "Home" => 36,
        "End" => 35,
        "PageUp" => 33,
        "PageDown" => 34,
        "ScrollLock" => 145,
        "Pause" => 19,
        "SysReq" => 44, // PrintScreen
        "Menu" => 93,   // Apps / ContextMenu
        "Back" => 166,  // BrowserBack
        _ => {
            // Production `event.text` delivers the key CHAR for special
            // keys (control codes / PUA), not the `Key` variant name
            // matched above — without this every non-printable chord
            // (F-keys, arrows, Tab, Enter, ...) returns -1.
            let mut it = t.chars();
            if let (Some(c), None) = (it.next(), it.next()) {
                if let Some(vk) = slint_key_char_vk(c) {
                    return vk;
                }
            }
            // Printable keys -> VK (US layout, shifted variants too).
            let b = t.as_bytes();
            if b.len() == 1 {
                let c = b[0];
                match c {
                    b'a' | b'A' => 65,
                    b'b' | b'B' => 66,
                    b'c' | b'C' => 67,
                    b'd' | b'D' => 68,
                    b'e' | b'E' => 69,
                    b'f' | b'F' => 70,
                    b'g' | b'G' => 71,
                    b'h' | b'H' => 72,
                    b'i' | b'I' => 73,
                    b'j' | b'J' => 74,
                    b'k' | b'K' => 75,
                    b'l' | b'L' => 76,
                    b'm' | b'M' => 77,
                    b'n' | b'N' => 78,
                    b'o' | b'O' => 79,
                    b'p' | b'P' => 80,
                    b'q' | b'Q' => 81,
                    b'r' | b'R' => 82,
                    b's' | b'S' => 83,
                    b't' | b'T' => 84,
                    b'u' | b'U' => 85,
                    b'v' | b'V' => 86,
                    b'w' | b'W' => 87,
                    b'x' | b'X' => 88,
                    b'y' | b'Y' => 89,
                    b'z' | b'Z' => 90,
                    b'0' | b')' => 48,
                    b'1' | b'!' => 49,
                    b'2' | b'@' => 50,
                    b'3' | b'#' => 51,
                    b'4' | b'$' => 52,
                    b'5' | b'%' => 53,
                    b'6' | b'^' => 54,
                    b'7' | b'&' => 55,
                    b'8' | b'*' => 56,
                    b'9' | b'(' => 57,
                    b'`' | b'~' => 192,
                    b'-' | b'_' => 189,
                    b'=' | b'+' => 187,
                    b'[' | b'{' => 219,
                    b']' | b'}' => 221,
                    b'\\' | b'|' => 220,
                    b';' | b':' => 186,
                    b'\'' | b'"' => 222,
                    b',' | b'<' => 188,
                    b'.' | b'>' => 190,
                    b'/' | b'?' => 191,
                    _ => -1,
                }
            } else {
                -1
            }
        }
    };
    vk
}

/// Menu `ShortcutKeys` label: "" when the hotkey is empty (C# leaves
/// `ShortcutKeys = Keys.None`, which renders no shortcut text).
///
/// The reference assigns `Hotkey.GetKeyWithModifiers()` to
/// `ToolStripMenuItem.ShortcutKeys`, whose text is rendered through
/// `System.Windows.Forms.KeysConverter` — NOT `Hotkey.GetStringRepresentation`
/// (that format is only for the hotkey editor). Verified against the real
/// .NET Framework 4.x `KeysConverter` in the Wine reference prefix: modifiers
/// emit in display-table order Ctrl, Alt, Shift; key names come from the
/// converter's table with `Enum.GetName` fallback; a Win-modified chord
/// collapses degenerately because `Keys.LWin` (0x5B) is OR'd into the
/// low 16 bits (e.g. Win+X -> "LWin", Win+F1 -> "F12").
pub fn menu_label(vk_code: i32, modifiers: i32) -> String {
    if is_empty(vk_code) {
        return String::new();
    }
    // GetKeyWithModifiers: keyCode | Keys.Shift/Control/Alt/LWin.
    let mut key: i32 = vk_code & 0xFFFF;
    if modifiers & MOD_WIN != 0 {
        key |= vk::LWIN;
    }
    if modifiers & MOD_SHIFT != 0 {
        key |= 0x0001_0000; // Keys.Shift
    }
    if modifiers & MOD_CTRL != 0 {
        key |= 0x0002_0000; // Keys.Control
    }
    if modifiers & MOD_ALT != 0 {
        key |= 0x0004_0000; // Keys.Alt
    }

    let mut out = String::new();
    for (flag, name) in [
        (0x0002_0000, "Ctrl"),
        (0x0004_0000, "Alt"),
        (0x0001_0000, "Shift"),
    ] {
        if key & flag != 0 {
            out.push_str(name);
            out.push('+');
        }
    }
    push_keys_converter_name(&mut out, key & 0xFFFF);
    out
}

/// `KeysConverter.ConvertToString` key-term lookup for the low 16 bits of a
/// `Keys` value, probed verbatim from .NET Framework 4.x (`Framework64
/// v4.0.30319\System.Windows.Forms.dll` in the reference Wine prefix).
/// VKs with no `Keys` member append nothing (leaving e.g. a trailing "Ctrl+").
fn push_keys_converter_name(out: &mut String, key_only: i32) {
    let name = match key_only {
        0x01 => "LButton",
        0x02 => "RButton",
        0x03 => "Cancel",
        0x04 => "MButton",
        0x05 => "XButton1",
        0x06 => "XButton2",
        0x08 => "Back",
        0x09 => "Tab",
        0x0A => "LineFeed",
        0x0C => "Clear",
        0x0D => "Enter",
        0x10 => "ShiftKey",
        0x11 => "ControlKey",
        0x12 => "Menu",
        0x13 => "Pause",
        0x14 => "Capital",
        0x15 => "KanaMode",
        0x17 => "JunjaMode",
        0x18 => "FinalMode",
        0x19 => "HanjaMode",
        0x1B => "Escape",
        0x1C => "IMEConvert",
        0x1D => "IMENonconvert",
        0x1E => "IMEAceept",
        0x1F => "IMEModeChange",
        0x20 => "Space",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x29 => "Select",
        0x2A => "Print",
        0x2B => "Execute",
        0x2C => "PrintScreen",
        0x2D => "Ins",
        0x2E => "Del",
        0x2F => "Help",
        0x30..=0x39 => {
            out.push((b'0' + (key_only - 0x30) as u8) as char);
            return;
        }
        0x41..=0x5A => {
            out.push((b'A' + (key_only - 0x41) as u8) as char);
            return;
        }
        0x5B => "LWin",
        0x5C => "RWin",
        0x5D => "Apps",
        0x5F => "Sleep",
        0x60..=0x69 => {
            out.push_str("NumPad");
            out.push((b'0' + (key_only - 0x60) as u8) as char);
            return;
        }
        0x6A => "Multiply",
        0x6B => "Add",
        0x6C => "Separator",
        0x6D => "Subtract",
        0x6E => "Decimal",
        0x6F => "Divide",
        0x70..=0x87 => {
            out.push('F');
            out.push_str(&(key_only - 0x6F).to_string());
            return;
        }
        0x90 => "NumLock",
        0x91 => "Scroll",
        0xA0 => "LShiftKey",
        0xA1 => "RShiftKey",
        0xA2 => "LControlKey",
        0xA3 => "RControlKey",
        0xA4 => "LMenu",
        0xA5 => "RMenu",
        0xA6 => "BrowserBack",
        0xA7 => "BrowserForward",
        0xA8 => "BrowserRefresh",
        0xA9 => "BrowserStop",
        0xAA => "BrowserSearch",
        0xAB => "BrowserFavorites",
        0xAC => "BrowserHome",
        0xAD => "VolumeMute",
        0xAE => "VolumeDown",
        0xAF => "VolumeUp",
        0xB0 => "MediaNextTrack",
        0xB1 => "MediaPreviousTrack",
        0xB2 => "MediaStop",
        0xB3 => "MediaPlayPause",
        0xB4 => "LaunchMail",
        0xB5 => "SelectMedia",
        0xB6 => "LaunchApplication1",
        0xB7 => "LaunchApplication2",
        0xBA => "Oem1",
        0xBB => "Oemplus",
        0xBC => "Oemcomma",
        0xBD => "OemMinus",
        0xBE => "OemPeriod",
        0xBF => "OemQuestion",
        0xC0 => "Oemtilde",
        0xDB => "OemOpenBrackets",
        0xDC => "Oem5",
        0xDD => "Oem6",
        0xDE => "Oem7",
        0xDF => "Oem8",
        0xE2 => "OemBackslash",
        0xE5 => "ProcessKey",
        0xE7 => "Packet",
        0xF6 => "Attn",
        0xF7 => "Crsel",
        0xF8 => "Exsel",
        0xF9 => "EraseEof",
        0xFA => "Play",
        0xFB => "Zoom",
        0xFC => "NoName",
        0xFD => "Pa1",
        0xFE => "OemClear",
        _ => return,
    };
    out.push_str(name);
}

#[cfg(test)]
mod tests {
    use super::*;

    // `event.text` delivers the key CHAR for special keys — control
    // codes for editing keys, PUA chars for the rest (i-slint-common
    // key_codes.rs). Regression: the name-only match left every
    // non-printable chord unmapped (-1) in production.
    #[test]
    fn vk_for_text_maps_slint_key_chars() {
        assert_eq!(vk_for_text("\u{0008}"), 8); // Backspace
        assert_eq!(vk_for_text("\u{0009}"), 9); // Tab
        assert_eq!(vk_for_text("\u{000a}"), 13); // Return
        assert_eq!(vk_for_text("\u{001b}"), 27); // Escape
        assert_eq!(vk_for_text("\u{0017}"), 91); // Meta -> LWin
        assert_eq!(vk_for_text("\u{0018}"), 92); // MetaR -> RWin
        assert_eq!(vk_for_text("\u{007f}"), 46); // Delete
        assert_eq!(vk_for_text(" "), 32); // Space (was -1 before)
        assert_eq!(vk_for_text("\u{f700}"), 38); // UpArrow
        assert_eq!(vk_for_text("\u{f703}"), 39); // RightArrow
        assert_eq!(vk_for_text("\u{f704}"), 112); // F1
        assert_eq!(vk_for_text("\u{f70d}"), 121); // F10
        assert_eq!(vk_for_text("\u{f71b}"), 135); // F24
        assert_eq!(vk_for_text("\u{f72c}"), 33); // PageUp
        assert_eq!(vk_for_text("\u{f72d}"), 34); // PageDown
        assert_eq!(vk_for_text("\u{f729}"), 36); // Home
        assert_eq!(vk_for_text("\u{f72b}"), 35); // End
        assert_eq!(vk_for_text("\u{f727}"), 45); // Insert
        assert_eq!(vk_for_text("a"), 65);
        assert_eq!(vk_for_text("F10"), 121); // Key-name form still works
        assert_eq!(vk_for_text(""), -1);
        assert_eq!(vk_for_text("ab"), -1); // multi-char -> unmapped
    }

    // menu_label mirrors KeysConverter.ConvertToString, probed from the
    // reference's .NET Framework 4.x System.Windows.Forms.dll.
    #[test]
    fn menu_label_matches_keysconverter() {
        assert_eq!(menu_label(0, 0), "");
        assert_eq!(menu_label(0x58, MOD_CTRL), "Ctrl+X");
        // Modifier order is Ctrl, Alt, Shift — not Shift, Ctrl, Alt.
        assert_eq!(
            menu_label(0x58, MOD_SHIFT | MOD_CTRL | MOD_ALT),
            "Ctrl+Alt+Shift+X"
        );
        assert_eq!(menu_label(0x0D, MOD_CTRL | MOD_ALT), "Ctrl+Alt+Enter");
        assert_eq!(menu_label(0x70, MOD_SHIFT), "Shift+F1");
        // Converter key names differ from the editor's GetStringRepresentation.
        assert_eq!(menu_label(0x0D, 0), "Enter");
        assert_eq!(menu_label(0x2D, 0), "Ins");
        assert_eq!(menu_label(0x2E, 0), "Del");
        assert_eq!(menu_label(0x21, 0), "PgUp");
        assert_eq!(menu_label(0x22, 0), "PgDn");
        assert_eq!(menu_label(0x14, 0), "Capital");
        assert_eq!(menu_label(0x2C, 0), "PrintScreen");
        assert_eq!(menu_label(0xBA, 0), "Oem1");
        assert_eq!(menu_label(0xDB, 0), "OemOpenBrackets");
        assert_eq!(menu_label(0xDC, 0), "Oem5");
        assert_eq!(menu_label(0x6A, 0), "Multiply");
        assert_eq!(menu_label(0x6E, 0), "Decimal");
        assert_eq!(menu_label(0xA0, 0), "LShiftKey");
        assert_eq!(menu_label(0xB5, 0), "SelectMedia");
        // Win modifier ORs Keys.LWin (0x5B) into the low bits — degenerate.
        assert_eq!(menu_label(0x58, MOD_WIN), "LWin");
        assert_eq!(menu_label(0x70, MOD_WIN), "F12"); // 0x5B|0x70 = 0x7B
        assert_eq!(menu_label(0x58, MOD_WIN | MOD_CTRL), "Ctrl+LWin");
        // VKs with no Keys member leave a trailing '+' after modifiers.
        assert_eq!(menu_label(0x07, MOD_CTRL), "Ctrl+");
    }
}
