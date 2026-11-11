//! Low-level macOS input primitives: VK<->macOS keycode mapping (port of
//! `MacKeyMap.cs`), `CGEvent` injection, a `CGEventTap` listener thread and
//! `global-hotkey` chord conversion.
//!
//! Unlike the enigo spike path, everything here posts `CGEvent`s directly —
//! the same mechanism as the C# `MacOSBackend`. `CGEventPost`,
//! `CGWarpMouseCursorPosition` and `CGEventCreate*` are thread-safe and do
//! NOT require the main thread (the enigo SIGTRAP was an enigo/HIToolbox
//! layout lookup, not a CoreGraphics restriction), so no UI-thread dispatch
//! is needed. The only thread-affine piece is the `CGEventTap` listener,
//! which runs its own `CFRunLoop` on a dedicated thread.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use core_foundation::runloop::CFRunLoop;
use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType, CGMouseButton, CallbackResult, EventField,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};

use crate::primitives::{HotkeyModifiers, KeyboardEventType, MouseEventCodes};

/// Marker written into `kCGEventSourceUserData` on every event we inject.
/// The event tap (see [`spawn_event_tap`]) can skip events carrying it so
/// the recorder never records playback's own synthetic input — the macOS
/// equivalent of the C# injected-event policy.
pub const INJECTED_EVENT_MARKER: i64 = 0x4f52_4356_544d_0001; // "ORCVTM\0\1"

fn event_source() -> Option<CGEventSource> {
    CGEventSource::new(CGEventSourceStateID::CombinedSessionState).ok()
}

fn stamp_injected(event: &CGEvent) {
    event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, INJECTED_EVENT_MARKER);
}

/// True when `event` was posted by this process's injector.
pub fn is_injected_event(event: &CGEvent) -> bool {
    event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == INJECTED_EVENT_MARKER
}

// ---------------------------------------------------------------- cursor --

/// Current cursor position in global display points (top-left origin),
/// matching `CGEventGetLocation` semantics used by the C# backend.
pub fn cursor_pos() -> Option<(i32, i32)> {
    let source = event_source()?;
    let event = CGEvent::new(source).ok()?;
    let p = event.location();
    Some((p.x.round() as i32, p.y.round() as i32))
}

/// `CGWarpMouseCursorPosition` — moves the cursor without posting events.
pub fn warp_cursor(x: i32, y: i32) -> bool {
    CGDisplay::warp_mouse_cursor_position(CGPoint::new(x as f64, y as f64)).is_ok()
}

// ------------------------------------------------------------ injection --

fn mouse_event_kind(code: MouseEventCodes) -> Option<(CGEventType, CGMouseButton)> {
    Some(match code {
        MouseEventCodes::LeftButtonDown => (CGEventType::LeftMouseDown, CGMouseButton::Left),
        MouseEventCodes::LeftButtonUp => (CGEventType::LeftMouseUp, CGMouseButton::Left),
        MouseEventCodes::RightButtonDown => (CGEventType::RightMouseDown, CGMouseButton::Right),
        MouseEventCodes::RightButtonUp => (CGEventType::RightMouseUp, CGMouseButton::Right),
        MouseEventCodes::MiddleButtonDown => (CGEventType::OtherMouseDown, CGMouseButton::Center),
        MouseEventCodes::MiddleButtonUp => (CGEventType::OtherMouseUp, CGMouseButton::Center),
        MouseEventCodes::Move => (CGEventType::MouseMoved, CGMouseButton::Left),
        _ => return None,
    })
}

/// Post a mouse button (or move) event at the CURRENT cursor position,
/// exactly like `MacOSBackend.SendMouseButton`. `delta` is in WHEEL_DELTA
/// (120) units; wheel deltas are converted to scroll lines
/// (`round(delta / 120 * 3)`), matching the C# conversion.
///
/// Divergence from C#: `HorizontalWheel` scrolls the horizontal axis
/// (`wheel2`); the original passed the delta as `wheel1` for both codes.
pub fn post_mouse_button(code: MouseEventCodes, delta: i32) -> bool {
    let Some(source) = event_source() else {
        return false;
    };
    let Some(pos) = cursor_pos() else {
        return false;
    };
    let point = CGPoint::new(pos.0 as f64, pos.1 as f64);

    match code {
        MouseEventCodes::Wheel | MouseEventCodes::HorizontalWheel => {
            // ~3 lines per notch, same conversion as the C# backend.
            let lines = ((delta as f64) / 120.0 * 3.0).round() as i32;
            if lines == 0 {
                return true;
            }
            // wheel1 = vertical, wheel2 = horizontal.
            let (w1, w2) = if code == MouseEventCodes::Wheel {
                (lines, 0)
            } else {
                (0, lines)
            };
            let Ok(event) = CGEvent::new_scroll_event(
                source,
                core_graphics::event::ScrollEventUnit::LINE,
                2,
                w1,
                w2,
                0,
            ) else {
                return false;
            };
            event.set_location(point);
            stamp_injected(&event);
            event.post(CGEventTapLocation::HID);
            return true;
        }
        _ => {}
    }

    let Some((event_type, button)) = mouse_event_kind(code) else {
        return false;
    };
    let Ok(event) = CGEvent::new_mouse_event(source, event_type, point, button) else {
        return false;
    };
    stamp_injected(&event);
    event.post(CGEventTapLocation::HID);
    true
}

/// Inject a key event. `vk` is a Windows virtual-key code; unmapped codes
/// are ignored (C# `VkToMacKeyCode < 0 -> return`). `KeyPress` maps to a
/// key-down, matching `MacOSBackend.SendKey` (`down = type != KeyUp`).
pub fn post_key(vk: i32, event_type: KeyboardEventType) -> bool {
    let Some(keycode) = vk_to_mac_keycode(vk) else {
        return false;
    };
    let Some(source) = event_source() else {
        return false;
    };
    let Ok(event) =
        CGEvent::new_keyboard_event(source, keycode, event_type != KeyboardEventType::KeyUp)
    else {
        return false;
    };
    stamp_injected(&event);
    event.post(CGEventTapLocation::HID);
    true
}

// ------------------------------------------------------- VK <-> keycode --
// Port of MacKeyMap.cs (ANSI layout). Values are macOS `kVK_*` virtual
// keycodes (u16), identical to `core_graphics::event::KeyCode` constants.

/// VK code -> macOS virtual keycode. `None` when unmapped (C# returns -1).
pub fn vk_to_mac_keycode(vk: i32) -> Option<u16> {
    let kc = match vk {
        // Modifiers — left/right collapse exactly like the C# table.
        0xA0 | 0x10 => 0x38, // VK_LSHIFT / VK_SHIFT -> kVK_Shift
        0xA1 => 0x3C,        // VK_RSHIFT -> kVK_RightShift
        0xA2 | 0x11 => 0x3B, // VK_LCONTROL / VK_CONTROL -> kVK_Control
        0xA3 => 0x3E,        // VK_RCONTROL -> kVK_RightControl
        0xA4 | 0x12 => 0x3A, // VK_LMENU / VK_MENU -> kVK_Option
        0xA5 => 0x3D,        // VK_RMENU -> kVK_RightOption
        0x5B | 0x5C => 0x37, // VK_LWIN / VK_RWIN -> kVK_Command
        // Misc keys.
        0x08 => 0x33, // Backspace -> kVK_Delete (backspace key)
        0x09 => 0x30, // Tab
        0x0D => 0x24, // Enter -> kVK_Return
        0x1B => 0x35, // Escape
        0x20 => 0x31, // Space
        0x21 => 0x74, // PageUp
        0x22 => 0x79, // PageDown
        0x23 => 0x77, // End
        0x24 => 0x73, // Home
        0x25 => 0x7B, // Left
        0x26 => 0x7E, // Up
        0x27 => 0x7C, // Right
        0x28 => 0x7D, // Down
        0x2E => 0x75, // VK_DELETE (Del) -> kVK_ForwardDelete
        0x14 => 0x39, // CapsLock
        0x13 => 0x72, // VK_PAUSE -> kVK_Help
        // Digits 0-9 (VK 0x30..=0x39).
        0x30 => 0x1D,
        0x31 => 0x12,
        0x32 => 0x13,
        0x33 => 0x14,
        0x34 => 0x15,
        0x35 => 0x17,
        0x36 => 0x16,
        0x37 => 0x1A,
        0x38 => 0x1C,
        0x39 => 0x19,
        // Numpad.
        0x60 => 0x52, // NumPad0
        0x61 => 0x53,
        0x62 => 0x54,
        0x63 => 0x55,
        0x64 => 0x56,
        0x65 => 0x57,
        0x66 => 0x58,
        0x67 => 0x59,
        0x68 => 0x5B,
        0x69 => 0x5C,
        0x6A => 0x5D,
        0x6B => 0x45, // Add
        0x6C => 0x4E, // Separator
        0x6D => 0x4B, // Subtract
        0x6E => 0x4F, // Decimal
        0x6F => 0x4C, // Divide
        // Letters A-Z (VK 0x41..=0x5A).
        0x41 => 0x00,
        0x42 => 0x0B,
        0x43 => 0x08,
        0x44 => 0x02,
        0x45 => 0x0E,
        0x46 => 0x03,
        0x47 => 0x05,
        0x48 => 0x04,
        0x49 => 0x22,
        0x4A => 0x26,
        0x4B => 0x28,
        0x4C => 0x25,
        0x4D => 0x2E,
        0x4E => 0x2D,
        0x4F => 0x1F,
        0x50 => 0x23,
        0x51 => 0x0C,
        0x52 => 0x0F,
        0x53 => 0x01,
        0x54 => 0x11,
        0x55 => 0x20,
        0x56 => 0x09,
        0x57 => 0x0D,
        0x58 => 0x07,
        0x59 => 0x10,
        0x5A => 0x06,
        // OEM keys.
        0xBA => 0x29, // ;
        0xBB => 0x18, // =
        0xBC => 0x2B, // ,
        0xBD => 0x1B, // -
        0xBE => 0x2F, // .
        0xBF => 0x2C, // /
        0xC0 => 0x32, // `
        0xDB => 0x21, // [
        0xDC => 0x2A, // backslash
        0xDD => 0x1E, // ]
        0xDE => 0x27, // '
        _ => {
            // F-keys VK_F1..F20 (0x70..=0x83) -> ANSI kVK_F* table.
            if (0x70..=0x83).contains(&vk) {
                // kVK codes for F1..F20 (C# K_F* constants).
                const F_CODES: [u16; 20] = [
                    0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, // F1..F10
                    0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A, 0x40, 0x41, 0x42, 0x43, // F11..F20
                ];
                return F_CODES.get((vk - 0x70) as usize).copied();
            }
            return None;
        }
    };
    Some(kc)
}

/// macOS virtual keycode -> VK code. Reverse of [`vk_to_mac_keycode`] with
/// the C# `MacToVk` first-wins rule (e.g. kVK_Shift -> VK_LSHIFT). `None`
/// when unmapped (C# returns 0).
pub fn mac_keycode_to_vk(keycode: u16) -> Option<i32> {
    let vk = match keycode {
        // Modifiers (left variants win, like C#).
        0x38 => 0xA0, // kVK_Shift -> VK_LSHIFT
        0x3C => 0xA1, // kVK_RightShift
        0x3B => 0xA2, // kVK_Control
        0x3E => 0xA3, // kVK_RightControl
        0x3A => 0xA4, // kVK_Option -> VK_LMENU
        0x3D => 0xA5, // kVK_RightOption
        0x37 => 0x5B, // kVK_Command -> VK_LWIN
        // Misc.
        0x33 => 0x08,
        0x30 => 0x09,
        0x24 => 0x0D,
        0x35 => 0x1B,
        0x31 => 0x20,
        0x74 => 0x21,
        0x79 => 0x22,
        0x77 => 0x23,
        0x73 => 0x24,
        0x7B => 0x25,
        0x7E => 0x26,
        0x7C => 0x27,
        0x7D => 0x28,
        0x75 => 0x2E,
        0x39 => 0x14,
        0x72 => 0x13,
        // Digits.
        0x1D => 0x30,
        0x12 => 0x31,
        0x13 => 0x32,
        0x14 => 0x33,
        0x15 => 0x34,
        0x17 => 0x35,
        0x16 => 0x36,
        0x1A => 0x37,
        0x1C => 0x38,
        0x19 => 0x39,
        // Numpad.
        0x52 => 0x60,
        0x53 => 0x61,
        0x54 => 0x62,
        0x55 => 0x63,
        0x56 => 0x64,
        0x57 => 0x65,
        0x58 => 0x66,
        0x59 => 0x67,
        0x5B => 0x68,
        0x5C => 0x69,
        0x5D => 0x6A,
        0x45 => 0x6B,
        0x4E => 0x6C,
        0x4B => 0x6D,
        0x4F => 0x6E,
        0x4C => 0x6F,
        // Letters.
        0x00 => 0x41, // A
        0x01 => 0x53, // S
        0x02 => 0x44, // D
        0x03 => 0x46, // F
        0x04 => 0x48, // H
        0x05 => 0x47, // G
        0x06 => 0x5A, // Z
        0x07 => 0x58, // X
        0x08 => 0x43, // C
        0x09 => 0x56, // V
        0x0B => 0x42, // B
        0x0C => 0x51, // Q
        0x0D => 0x57, // W
        0x0E => 0x45, // E
        0x0F => 0x52, // R
        0x10 => 0x59, // Y
        0x11 => 0x54, // T
        0x20 => 0x55, // U
        0x1F => 0x4F, // O
        0x22 => 0x49, // I
        0x23 => 0x50, // P
        0x25 => 0x4C, // L
        0x26 => 0x4A, // J
        0x28 => 0x4B, // K
        0x2B => 0xBC, // comma
        0x2C => 0xBF, // slash
        0x2D => 0x4E, // N
        0x2E => 0x4D, // M
        0x2F => 0xBE, // period
        0x32 => 0xC0, // grave
        // F-keys.
        0x7A => 0x70, // F1
        0x78 => 0x71, // F2
        0x63 => 0x72, // F3
        0x76 => 0x73, // F4
        0x60 => 0x74, // F5
        0x61 => 0x75, // F6
        0x62 => 0x76, // F7
        0x64 => 0x77, // F8
        0x65 => 0x78, // F9
        0x6D => 0x79, // F10
        0x67 => 0x7A, // F11
        0x6F => 0x7B, // F12
        0x69 => 0x7C, // F13
        0x6B => 0x7D, // F14
        0x71 => 0x7E, // F15
        0x6A => 0x7F, // F16
        0x40 => 0x80, // F17
        0x41 => 0x81, // F18
        0x42 => 0x82, // F19
        0x43 => 0x83, // F20
        // OEM.
        0x18 => 0xBB, // =
        0x1B => 0xBD, // -
        0x1E => 0xDD, // ]
        0x21 => 0xDB, // [
        0x27 => 0xDE, // '
        0x29 => 0xBA, // ;
        0x2A => 0xDC, // backslash
        _ => return None,
    };
    Some(vk)
}

// ------------------------------------------------------------- hotkeys --

/// `HotkeyModifiers` (Win=8) -> `global_hotkey` modifiers. Win maps to
/// Command/Super on macOS, matching `MacKeyMap.FlagsToModifiers` where
/// `kCGEventFlagCommand -> HotkeyModifiers.Win`.
pub fn hotkey_modifiers(mods: HotkeyModifiers) -> Modifiers {
    let mut out = Modifiers::empty();
    if mods.contains(HotkeyModifiers::SHIFT) {
        out |= Modifiers::SHIFT;
    }
    if mods.contains(HotkeyModifiers::CONTROL) {
        out |= Modifiers::CONTROL;
    }
    if mods.contains(HotkeyModifiers::ALT) {
        out |= Modifiers::ALT;
    }
    if mods.contains(HotkeyModifiers::WIN) {
        out |= Modifiers::SUPER;
    }
    out
}

/// VK code -> `global_hotkey` `Code` for hotkey registration. Covers the
/// same key set as `vk_to_mac_keycode` minus pure modifiers (a hotkey
/// needs a non-modifier key). `None` -> registration fails, like the C#
/// `TryRegister` returning false for unmappable chords.
pub fn code_by_vk(vk: i32) -> Option<Code> {
    let code = match vk {
        0x08 => Code::Backspace,
        0x09 => Code::Tab,
        0x0D => Code::Enter,
        0x1B => Code::Escape,
        0x20 => Code::Space,
        0x21 => Code::PageUp,
        0x22 => Code::PageDown,
        0x23 => Code::End,
        0x24 => Code::Home,
        0x25 => Code::ArrowLeft,
        0x26 => Code::ArrowUp,
        0x27 => Code::ArrowRight,
        0x28 => Code::ArrowDown,
        0x2D => Code::Insert,
        0x2E => Code::Delete, // Del -> forward delete ~ Delete on macOS kbd model
        0x14 => Code::CapsLock,
        0x13 => Code::Pause,
        0x30 => Code::Digit0,
        0x31 => Code::Digit1,
        0x32 => Code::Digit2,
        0x33 => Code::Digit3,
        0x34 => Code::Digit4,
        0x35 => Code::Digit5,
        0x36 => Code::Digit6,
        0x37 => Code::Digit7,
        0x38 => Code::Digit8,
        0x39 => Code::Digit9,
        _ => {
            if (0x41..=0x5A).contains(&vk) {
                return letter_code(vk);
            }
            if (0x70..=0x87).contains(&vk) {
                return f_key_code(vk);
            }
            if (0x60..=0x6F).contains(&vk) {
                return numpad_code(vk);
            }
            return oem_code(vk);
        }
    };
    Some(code)
}

fn letter_code(vk: i32) -> Option<Code> {
    Some(match vk {
        0x41 => Code::KeyA,
        0x42 => Code::KeyB,
        0x43 => Code::KeyC,
        0x44 => Code::KeyD,
        0x45 => Code::KeyE,
        0x46 => Code::KeyF,
        0x47 => Code::KeyG,
        0x48 => Code::KeyH,
        0x49 => Code::KeyI,
        0x4A => Code::KeyJ,
        0x4B => Code::KeyK,
        0x4C => Code::KeyL,
        0x4D => Code::KeyM,
        0x4E => Code::KeyN,
        0x4F => Code::KeyO,
        0x50 => Code::KeyP,
        0x51 => Code::KeyQ,
        0x52 => Code::KeyR,
        0x53 => Code::KeyS,
        0x54 => Code::KeyT,
        0x55 => Code::KeyU,
        0x56 => Code::KeyV,
        0x57 => Code::KeyW,
        0x58 => Code::KeyX,
        0x59 => Code::KeyY,
        0x5A => Code::KeyZ,
        _ => return None,
    })
}

fn f_key_code(vk: i32) -> Option<Code> {
    // VK_F1..F24 (0x70..=0x87).
    const F: [Code; 24] = [
        Code::F1,
        Code::F2,
        Code::F3,
        Code::F4,
        Code::F5,
        Code::F6,
        Code::F7,
        Code::F8,
        Code::F9,
        Code::F10,
        Code::F11,
        Code::F12,
        Code::F13,
        Code::F14,
        Code::F15,
        Code::F16,
        Code::F17,
        Code::F18,
        Code::F19,
        Code::F20,
        Code::F21,
        Code::F22,
        Code::F23,
        Code::F24,
    ];
    F.get((vk - 0x70) as usize).copied()
}

fn numpad_code(vk: i32) -> Option<Code> {
    Some(match vk {
        0x60 => Code::Numpad0,
        0x61 => Code::Numpad1,
        0x62 => Code::Numpad2,
        0x63 => Code::Numpad3,
        0x64 => Code::Numpad4,
        0x65 => Code::Numpad5,
        0x66 => Code::Numpad6,
        0x67 => Code::Numpad7,
        0x68 => Code::Numpad8,
        0x69 => Code::Numpad9,
        0x6A => Code::NumpadMultiply,
        0x6B => Code::NumpadAdd,
        0x6C => Code::NumpadComma, // VK_SEPARATOR -> numpad comma
        0x6D => Code::NumpadSubtract,
        0x6E => Code::NumpadDecimal,
        0x6F => Code::NumpadDivide,
        _ => return None,
    })
}

fn oem_code(vk: i32) -> Option<Code> {
    Some(match vk {
        0xBA => Code::Semicolon,
        0xBB => Code::Equal,
        0xBC => Code::Comma,
        0xBD => Code::Minus,
        0xBE => Code::Period,
        0xBF => Code::Slash,
        0xC0 => Code::Backquote,
        0xDB => Code::BracketLeft,
        0xDC => Code::Backslash,
        0xDD => Code::BracketRight,
        0xDE => Code::Quote,
        0x90 => Code::NumpadDecimal, // VK_DECIMAL
        _ => return None,
    })
}

/// Build the `global_hotkey::HotKey` for a (vk, modifiers) chord.
pub fn hotkey_for(vk: i32, mods: HotkeyModifiers) -> Option<HotKey> {
    let key = code_by_vk(vk)?;
    Some(HotKey::new(Some(hotkey_modifiers(mods)), key))
}

// --------------------------------------------------------- event tap -----

/// All event types the recorder / `watch_any_input` care about.
pub fn all_input_event_types() -> Vec<CGEventType> {
    vec![
        CGEventType::KeyDown,
        CGEventType::KeyUp,
        CGEventType::FlagsChanged,
        CGEventType::MouseMoved,
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseUp,
        CGEventType::RightMouseDown,
        CGEventType::RightMouseUp,
        CGEventType::OtherMouseDown,
        CGEventType::OtherMouseUp,
        CGEventType::LeftMouseDragged,
        CGEventType::RightMouseDragged,
        CGEventType::OtherMouseDragged,
        CGEventType::ScrollWheel,
    ]
}

/// RAII guard for a running `CGEventTap` listener. Dropping stops the
/// runloop and joins the listener thread.
pub struct InputTap {
    runloop: Option<CFRunLoop>,
    handle: Option<JoinHandle<()>>,
}

impl InputTap {
    /// Stop the tap and wait for the listener thread to exit.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(rl) = self.runloop.take() {
            rl.stop();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for InputTap {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Spawn a `CGEventTap` listener on a dedicated thread with its own
/// `CFRunLoop`. `on_event` returns `false` to stop the tap after the
/// current event (used by `watch_any_input`).
///
/// Requires Accessibility (and on newer macOS, Input Monitoring)
/// permission; returns `Err` when the tap cannot be created — e.g. the
/// process is not trusted, in which case `CGEventTapCreate` returns NULL.
pub fn spawn_event_tap<F>(
    events_of_interest: Vec<CGEventType>,
    on_event: F,
) -> Result<InputTap, String>
where
    F: FnMut(CGEventType, &CGEvent) -> bool + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<CFRunLoop>();
    // CGEventTap callbacks are `Fn`, so the FnMut user callback is
    // serialised behind a mutex (the tap delivers events on one thread).
    let on_event = std::sync::Mutex::new(on_event);
    let callback = move |_: CGEventTapProxy, etype: CGEventType, event: &CGEvent| {
        let keep_going = on_event.lock().map(|mut f| f(etype, event)).unwrap_or(true);
        if keep_going {
            CallbackResult::Keep
        } else {
            // Stop our own runloop from inside the tap callback — the
            // callback runs on the runloop thread.
            CFRunLoop::get_current().stop();
            CallbackResult::Keep
        }
    };
    let handle = std::thread::spawn(move || {
        // with_enabled installs the tap, adds its source to the current
        // runloop's common modes, then runs `with_fn` — which blocks in
        // CFRunLoop::run_current until stopped.
        let _ = CGEventTap::with_enabled(
            CGEventTapLocation::HID,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::ListenOnly,
            events_of_interest,
            callback,
            || {
                let rl = CFRunLoop::get_current();
                // Hand the runloop to the guard so Drop can stop it even
                // when no input event ever arrives.
                let _ = tx.send(rl);
                CFRunLoop::run_current();
            },
        );
    });

    // Wait until the tap thread has installed the tap and published its
    // runloop (or died trying — tx drops -> RecvError/timeout).
    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(runloop) => Ok(InputTap {
            runloop: Some(runloop),
            handle: Some(handle),
        }),
        Err(e) => {
            let _ = handle.join();
            Err(format!(
                "CGEventTap setup failed: {e} (Accessibility/Input Monitoring permission?)"
            ))
        }
    }
}

// ------------------------------------------------------------- tests -----

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vk_to_keycode_letters() {
        assert_eq!(vk_to_mac_keycode(0x41), Some(0x00)); // A
        assert_eq!(vk_to_mac_keycode(0x5A), Some(0x06)); // Z
        assert_eq!(vk_to_mac_keycode(0x4B), Some(0x28)); // K
    }

    #[test]
    fn vk_to_keycode_modifiers_and_misc() {
        assert_eq!(vk_to_mac_keycode(0xA0), Some(0x38)); // LShift
        assert_eq!(vk_to_mac_keycode(0x10), Some(0x38)); // generic Shift
        assert_eq!(vk_to_mac_keycode(0xA1), Some(0x3C)); // RShift
        assert_eq!(vk_to_mac_keycode(0xA4), Some(0x3A)); // LAlt -> Option
        assert_eq!(vk_to_mac_keycode(0x5B), Some(0x37)); // LWin -> Command
        assert_eq!(vk_to_mac_keycode(0x0D), Some(0x24)); // Enter
        assert_eq!(vk_to_mac_keycode(0x1B), Some(0x35)); // Esc
        assert_eq!(vk_to_mac_keycode(0x08), Some(0x33)); // Backspace
    }

    #[test]
    fn vk_to_keycode_digits_fkeys_oem_numpad() {
        assert_eq!(vk_to_mac_keycode(0x30), Some(0x1D)); // '0'
        assert_eq!(vk_to_mac_keycode(0x39), Some(0x19)); // '9'
        assert_eq!(vk_to_mac_keycode(0x70), Some(0x7A)); // F1
        assert_eq!(vk_to_mac_keycode(0x83), Some(0x43)); // F20
        assert_eq!(vk_to_mac_keycode(0x7F), Some(0x6A)); // F16
        assert_eq!(vk_to_mac_keycode(0x84), None); // F21+ unmapped (C# compatibility)
        assert_eq!(vk_to_mac_keycode(0xBA), Some(0x29)); // ;
        assert_eq!(vk_to_mac_keycode(0xC0), Some(0x32)); // `
        assert_eq!(vk_to_mac_keycode(0x60), Some(0x52)); // NumPad0
        assert_eq!(vk_to_mac_keycode(0x6F), Some(0x4C)); // NumPadDivide
        assert_eq!(vk_to_mac_keycode(0x00), None);
        assert_eq!(vk_to_mac_keycode(999), None);
    }

    #[test]
    fn keycode_to_vk_roundtrip_canonical() {
        // Vks that are the first-wins winners of the reverse map round-trip
        // exactly; collapsed aliases (0x10->0x38->0xA0) intentionally don't.
        for vk in [
            0x41, 0x5A, 0x30, 0x39, 0x0D, 0x1B, 0x08, 0x20, 0x21, 0x70, 0x7F, 0x60, 0x6F, 0xBA,
            0xC0,
        ] {
            let kc = vk_to_mac_keycode(vk).expect("vk should map");
            assert_eq!(mac_keycode_to_vk(kc), Some(vk), "vk {vk:#x}");
        }
        // Collapsed aliases map to the left-generic VK.
        assert_eq!(
            vk_to_mac_keycode(0x10).and_then(mac_keycode_to_vk),
            Some(0xA0)
        );
        assert_eq!(
            vk_to_mac_keycode(0x5C).and_then(mac_keycode_to_vk),
            Some(0x5B)
        );
    }

    #[test]
    fn keycode_to_vk_known_values() {
        assert_eq!(mac_keycode_to_vk(0x00), Some(0x41)); // A
        assert_eq!(mac_keycode_to_vk(0x38), Some(0xA0)); // Shift -> LShift
        assert_eq!(mac_keycode_to_vk(0x37), Some(0x5B)); // Command -> LWin
        assert_eq!(mac_keycode_to_vk(0x3A), Some(0xA4)); // Option -> LAlt
        assert_eq!(mac_keycode_to_vk(0x24), Some(0x0D)); // Return
        assert_eq!(mac_keycode_to_vk(0x7A), Some(0x70)); // F1
        assert_eq!(mac_keycode_to_vk(0xFFFF), None);
    }

    #[test]
    fn hotkey_modifiers_win_maps_to_super() {
        let m = hotkey_modifiers(HotkeyModifiers::WIN | HotkeyModifiers::CONTROL);
        assert!(m.contains(Modifiers::SUPER));
        assert!(m.contains(Modifiers::CONTROL));
        assert!(!m.contains(Modifiers::ALT));
    }

    #[test]
    fn code_by_vk_common() {
        assert_eq!(code_by_vk(0x4B), Some(Code::KeyK));
        assert_eq!(code_by_vk(0x30), Some(Code::Digit0));
        assert_eq!(code_by_vk(0x70), Some(Code::F1));
        assert_eq!(code_by_vk(0x0D), Some(Code::Enter));
        assert_eq!(code_by_vk(0x25), Some(Code::ArrowLeft));
        assert_eq!(code_by_vk(0xA0), None); // pure modifier: no hotkey
        assert_eq!(code_by_vk(0x00), None);
    }

    #[test]
    fn hotkey_for_builds() {
        let hk = hotkey_for(0x4B, HotkeyModifiers::CONTROL | HotkeyModifiers::ALT).unwrap();
        assert!(hk.mods.contains(Modifiers::CONTROL));
        assert!(hk.mods.contains(Modifiers::ALT));
        assert_eq!(hk.key, Code::KeyK);
        assert!(hotkey_for(0xA0, HotkeyModifiers::NONE).is_none());
    }
}
