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
/// `Hotkey.Empty` in the C# code.
pub fn is_empty(vk_code: i32) -> bool {
    vk_code <= 0
}

/// Display name for a VK code, mirroring `key-name` in `hotkey_control.slint`
/// and `Keys.ToString()` in WinForms (digits render as "0".."9").
pub fn key_name(vk_code: i32) -> String {
    let name = match vk_code {
        vk::BACK => "Back",
        vk::TAB => "Tab",
        vk::RETURN => "Return",
        vk::SHIFT => "Shift",
        vk::CONTROL => "Control",
        vk::MENU => "Menu",
        vk::PAUSE => "Pause",
        vk::CAPITAL => "CapsLock",
        vk::ESCAPE => "Escape",
        vk::SPACE => "Space",
        vk::PRIOR => "PageUp",
        vk::NEXT => "PageDown",
        vk::END => "End",
        vk::HOME => "Home",
        vk::LEFT => "Left",
        vk::UP => "Up",
        vk::RIGHT => "Right",
        vk::DOWN => "Down",
        vk::SNAPSHOT => "PrintScreen",
        vk::INSERT => "Insert",
        vk::DELETE => "Delete",
        vk::HELP => "Help",
        vk::LWIN => "LWin",
        vk::RWIN => "RWin",
        vk::APPS => "Apps",
        0x60..=0x69 => return format!("NumPad{}", vk_code - 0x60),
        0x6A => "NumPad*",
        0x6B => "NumPad+",
        0x6D => "NumPad-",
        0x6E => "NumPad.",
        0x6F => "NumPad/",
        0x70..=0x87 => return format!("F{}", vk_code - 0x6F),
        0x90 => "NumLock",
        0x91 => "Scroll",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        0xA0 => "LShift",
        0xA1 => "RShift",
        0xA2 => "LCtrl",
        0xA3 => "RCtrl",
        0xA4 => "LAlt",
        0xA5 => "RAlt",
        0xA6 => "BrowserBack",
        _ => "",
    };
    if !name.is_empty() {
        return name.to_string();
    }
    if (0x30..=0x39).contains(&vk_code) {
        // VK '0'..'9' display as the digit itself (Hotkey.GetStringRepresentation
        // strips the leading 'D' from Keys.D0..D9).
        return ((b'0' + (vk_code - 0x30) as u8) as char).to_string();
    }
    if (0x41..=0x5A).contains(&vk_code) {
        return ((b'A' + (vk_code - 0x41) as u8) as char).to_string();
    }
    "Unknown".to_string()
}

/// Formats `(vk_code, modifiers)` like `Hotkey.GetStringRepresentation`:
/// "None" when empty, otherwise e.g. "Ctrl+Alt+X".
pub fn hotkey_string(vk_code: i32, modifiers: i32) -> String {
    if is_empty(vk_code) {
        return "None".to_string();
    }
    let mut prefix = String::new();
    if modifiers & MOD_SHIFT != 0 {
        prefix.push_str("Shift+");
    }
    if modifiers & MOD_CTRL != 0 {
        prefix.push_str("Ctrl+");
    }
    if modifiers & MOD_ALT != 0 {
        prefix.push_str("Alt+");
    }
    if modifiers & MOD_WIN != 0 {
        prefix.push_str("Windows+");
    }
    format!("{}{}", prefix, key_name(vk_code))
}

/// Menu `ShortcutKeys` label: "" when the hotkey is empty (C# leaves
/// `ShortcutKeys = Keys.None`, which renders no shortcut text).
pub fn menu_label(vk_code: i32, modifiers: i32) -> String {
    if is_empty(vk_code) {
        String::new()
    } else {
        hotkey_string(vk_code, modifiers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_chords() {
        assert_eq!(hotkey_string(0, 0), "None");
        assert_eq!(hotkey_string(0x58, 0), "X");
        assert_eq!(hotkey_string(0x58, MOD_CTRL | MOD_ALT), "Ctrl+Alt+X");
        assert_eq!(
            hotkey_string(0x5A, MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_WIN),
            "Shift+Ctrl+Alt+Windows+Z"
        );
        assert_eq!(hotkey_string(0x70, MOD_CTRL), "Ctrl+F1");
        assert_eq!(hotkey_string(0x35, 0), "5");
    }
}
