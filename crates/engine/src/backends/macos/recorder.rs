//! Input recorder tap: a `CGEventTap` listener that converts raw
//! `CGEvent`s into a minimal [`RecordedInputEvent`] stream.
//!
//! INTEGRATION POINT: `crate::recording` now exists — [`Recorder`]
//! implements the `InputRecorder` trait and platform backends feed it via
//! `on_key_event` / `on_mouse_move` / `on_mouse_button` / `on_mouse_wheel`.
//! The glue (UI or a `MacOsInputRecorder` adapter bead) should drain
//! [`MacInputRecorder::drain_events`] — typically on the UI thread — or
//! install [`MacInputRecorder::set_event_handler`] for per-event delivery
//! on the tap thread — and map each [`RecordedInputEvent`]:
//!
//! - `Key { vk, down }` -> `Recorder::on_key_event_macos` (the C#
//!   `MacInputRecorder` keyup-skip clears `_justResumed`)
//! - `UnmappedKey { key_up }` -> a just-resumed-clearing `Recorder` call
//!   that records NOTHING — the reference clears `_justResumed` on unmapped
//!   keyDown/flagsChanged before the `vk == 0` early return, and inside
//!   the keyup skip arm (see the variant docs for the exact contract)
//! - `Modifier { vk, down }` -> same (C# `RecordModifier` emits a plain
//!   KeyboardCommand; `flagsChanged` inference already done here)
//! - `MouseMove { x, y }` -> `Recorder::on_mouse_move`
//! - `MouseButton { button, down, x, y }` -> `Recorder::on_mouse_button`;
//!   EVERY `OtherMouse*` event maps to `Middle` unconditionally (the
//!   reference `MacInput.RecordMouseButton` has no button-number check)
//! - `Scroll { delta_y, delta_x }` -> `Recorder::on_mouse_wheel` with
//!   `WheelScroll { code: Wheel, raw_delta: delta_y,
//!   units_per_notch: MACOS_SCROLL_UNITS_PER_NOTCH, use_current_position: true }`
//!   (note the C# `Math.Round` vs truncating `wheel_delta_units` caveat on
//!   [`MACOS_SCROLL_UNITS_PER_NOTCH`])
//!
//! Events injected by this process (playback) are filtered out via
//! [`is_injected_event`] — an improvement over the C# tap, which recorded
//! its own injected events.

use std::sync::{Arc, Mutex};

use core_graphics::event::{CGEvent, CGEventFlags, CGEventType, EventField};

use crate::primitives::MouseEventCodes;

use super::input::{
    all_input_event_types, is_injected_event, mac_keycode_to_vk, spawn_event_tap, InputTap,
};

/// Mouse button identity for recorded events (macOS has no separate
/// "swapped buttons" concept — Left/Right are physical).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedMouseButton {
    Left,
    Right,
    Middle,
    /// Currently unreachable — `convert_event` maps every
    /// `OtherMouse*` to `Middle` like the reference. Retained because its
    /// `event_code` documents the Windows `WM_XBUTTONDOWN/UP` ids
    /// (523/524) that `MouseEventCodes::Other` would carry on Windows.
    Extra,
}

impl RecordedMouseButton {
    /// Engine `MouseEventCodes` for a down/up transition (raw, unswapped —
    /// `RecordingMouse::create` applies the L/R swap).
    pub fn event_code(self, down: bool) -> MouseEventCodes {
        match (self, down) {
            (Self::Left, true) => MouseEventCodes::LeftButtonDown,
            (Self::Left, false) => MouseEventCodes::LeftButtonUp,
            (Self::Right, true) => MouseEventCodes::RightButtonDown,
            (Self::Right, false) => MouseEventCodes::RightButtonUp,
            (Self::Middle, true) => MouseEventCodes::MiddleButtonDown,
            (Self::Middle, false) => MouseEventCodes::MiddleButtonUp,
            // WM_XBUTTONDOWN = 523 / WM_XBUTTONUP = 524.
            (Self::Extra, true) => MouseEventCodes::Other(523),
            (Self::Extra, false) => MouseEventCodes::Other(524),
        }
    }
}

/// Scroll units per wheel notch for [`RecordedInputEvent::Scroll`].
/// Port of `MacInputRecorder.RecordScroll`: the recorded `WheelDelta` is
/// `round(delta / 3)` — playback sends `WheelDelta * 120` WHEEL_DELTA
/// units, the injector maps that to `WheelDelta * 3` scroll lines, so /3
/// round-trips faithfully. NOTE: the C# used `Math.Round`; the shared
/// `recording::wheel_delta_units` truncates — glue code should round
/// explicitly to match.
pub const MACOS_SCROLL_UNITS_PER_NOTCH: i32 = 3;

/// Minimal recorded-input vocabulary, decoupled from the (future)
/// `recording.rs` `InputEvent` type. `vk` fields are Windows VK codes,
/// matching the rest of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedInputEvent {
    /// Non-modifier key down/up. `vk` is a Win32 VK code.
    Key { vk: i32, down: bool },
    /// Modifier (Shift/Ctrl/Option/Cmd) state change inferred from a
    /// `flagsChanged` event; `vk` is the mapped VK (left or right variant,
    /// like `MacKeyMap.MacKeyCodeToVk`).
    Modifier { vk: i32, down: bool },
    /// Absolute cursor position (global points).
    MouseMove { x: i32, y: i32 },
    /// Button down/up at absolute position `x`,`y` (global points).
    MouseButton {
        button: RecordedMouseButton,
        down: bool,
        x: i32,
        y: i32,
    },
    /// Scroll wheel. `delta_y` is the raw
    /// `kCGScrollWheelEventDeltaAxis1` value; convert with
    /// `round(delta / MACOS_SCROLL_UNITS_PER_NOTCH)` and record with
    /// `UseCurrentPositionIgnoreXY` semantics (C# `RecordScroll`).
    /// Only Axis1 is read — horizontal scroll (Axis2) is never
    /// recorded, matching the reference (`delta_x` is always 0).
    Scroll { delta_y: i32, delta_x: i32 },
    /// Keyboard event whose macOS keycode has no VK mapping
    /// (`mac_keycode_to_vk` returned `None`, including keycodes outside
    /// the `u16` range — the C# `(int)` cast simply fails the
    /// `MacKeyMap` lookup the same way).
    ///
    /// The reference `MacInputRecorder.OnEvent` does NOT drop these before
    /// touching `_justResumed`:
    /// - case 10 (keyDown): `_justResumed = false` runs BEFORE
    ///   `RecordKey` early-returns on `vk == 0`;
    /// - case 12 (flagsChanged): `_justResumed = false` runs BEFORE
    ///   `RecordModifier` early-returns on `vk == 0`;
    /// - case 11 (keyUp): the `_justResumed || _commands.Count == 0`
    ///   skip arm clears `_justResumed` BEFORE `RecordKey`'s `vk == 0`
    ///   return (when the list is non-empty and not just-resumed the
    ///   reference records nothing either way).
    ///
    /// No command and NO delay (`AddDelay` sits after the `vk == 0`
    /// return) is ever recorded for an unmapped key — the ONLY
    /// observable effect is the `just_resumed` bookkeeping, which the
    /// `Recorder` owns. The consumer MUST therefore route this variant
    /// to a just-resumed-clearing `Recorder` call behind the same gates
    /// as `OnEvent` (`recording && !paused && EnableKeyboardRecording`
    /// — i.e. `Recorder::accepts_events` + `enable_keyboard_recording`)
    /// rather than to `on_key_event_macos`/`on_macos_modifier_event`,
    /// both of which would record a phantom `key_code == 0` command.
    ///
    /// `key_up` selects the reference's case-11 semantics (clear
    /// `just_resumed` only when it is set or the command list is
    /// empty); `false` covers BOTH keyDown and flagsChanged, whose
    /// `_justResumed = false` effect is identical. Pending consumer
    /// support: `Inner::feed_recorded_event` needs an arm plus a
    /// clear-only `Recorder` entry point (e.g.
    /// `Recorder::on_macos_unmapped_key`).
    UnmappedKey { key_up: bool },
}

/// CGEventFlags bit for a modifier VK. Left and right variants share the
/// same flag bit (the engine's `HotkeyModifiers` has no left/right
/// distinction anyway).
fn modifier_flag_for_vk(vk: i32) -> Option<CGEventFlags> {
    match vk {
        0xA0 | 0xA1 => Some(CGEventFlags::CGEventFlagShift),
        0xA2 | 0xA3 => Some(CGEventFlags::CGEventFlagControl),
        0xA4 | 0xA5 => Some(CGEventFlags::CGEventFlagAlternate),
        0x5B => Some(CGEventFlags::CGEventFlagCommand),
        _ => None,
    }
}

fn convert_event(etype: CGEventType, event: &CGEvent) -> Option<RecordedInputEvent> {
    let pos = event.location();
    match etype {
        CGEventType::KeyDown | CGEventType::KeyUp => {
            let key_up = matches!(etype, CGEventType::KeyUp);
            // `as u16` would alias keycodes >= 65536 onto valid ones —
            // same guard as the hotkey path in `mod.rs`. Out-of-range
            // AND unmapped keycodes both take the reference's `vk == 0`
            // path: `OnEvent` still clears `_justResumed` first, so
            // emit `UnmappedKey` instead of dropping the event.
            let vk =
                u16::try_from(event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE))
                    .ok()
                    .and_then(mac_keycode_to_vk);
            match vk {
                Some(vk) => Some(RecordedInputEvent::Key { vk, down: !key_up }),
                None => Some(RecordedInputEvent::UnmappedKey { key_up }),
            }
        }
        CGEventType::FlagsChanged => {
            // flagsChanged carries no down/up; infer from the event's
            // modifier flags (same approach as the C# MacInputRecorder).
            let vk =
                u16::try_from(event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE))
                    .ok()
                    .and_then(mac_keycode_to_vk);
            let Some(vk) = vk else {
                // Reference case 12 clears `_justResumed` BEFORE
                // `RecordModifier` returns on `vk == 0`.
                return Some(RecordedInputEvent::UnmappedKey { key_up: false });
            };
            // Reference `IsModifierDown` defaults `false` for unmapped
            // keycodes (e.g. Caps Lock) — a `flagsChanged` there records
            // a KeyUp, not a dropped event.
            let down = modifier_flag_for_vk(vk)
                .map(|flag| event.get_flags().contains(flag))
                .unwrap_or(false);
            Some(RecordedInputEvent::Modifier { vk, down })
        }
        CGEventType::MouseMoved
        | CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => Some(RecordedInputEvent::MouseMove {
            x: pos.x.round_ties_even() as i32,
            y: pos.y.round_ties_even() as i32,
        }),
        CGEventType::LeftMouseDown | CGEventType::LeftMouseUp => {
            Some(RecordedInputEvent::MouseButton {
                button: RecordedMouseButton::Left,
                down: matches!(etype, CGEventType::LeftMouseDown),
                x: pos.x.round_ties_even() as i32,
                y: pos.y.round_ties_even() as i32,
            })
        }
        CGEventType::RightMouseDown | CGEventType::RightMouseUp => {
            Some(RecordedInputEvent::MouseButton {
                button: RecordedMouseButton::Right,
                down: matches!(etype, CGEventType::RightMouseDown),
                x: pos.x.round_ties_even() as i32,
                y: pos.y.round_ties_even() as i32,
            })
        }
        CGEventType::OtherMouseDown | CGEventType::OtherMouseUp => {
            // Reference `MacInput.RecordMouseButton`: EVERY `OtherMouse*`
            // event maps to `MiddleButtonDown/Up` unconditionally — no
            // `kCGMouseEventButtonNumber` check. CG button 2 is center;
            // 3+ are extras, but the reference records them as Middle too.
            Some(RecordedInputEvent::MouseButton {
                button: RecordedMouseButton::Middle,
                down: matches!(etype, CGEventType::OtherMouseDown),
                x: pos.x.round_ties_even() as i32,
                y: pos.y.round_ties_even() as i32,
            })
        }
        CGEventType::ScrollWheel => {
            // Reference `MacInput.RecordScroll` reads ONLY
            // `kCGScrollWheelEventDeltaAxis1` and returns when it is 0 —
            // horizontal scroll (Axis2) is never recorded.
            let delta_y =
                event.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_1);
            if delta_y == 0 {
                return None;
            }
            Some(RecordedInputEvent::Scroll {
                delta_y: delta_y as i32,
                delta_x: 0,
            })
        }
        _ => None,
    }
}

/// RAII recorder: starts a `CGEventTap` on creation-via-`start`, buffers
/// converted events, `stop()` (or drop) tears the tap down.
///
/// Requires Accessibility + Input Monitoring permission; `start` returns
/// `false` when the tap cannot be created.
pub struct MacInputRecorder {
    tap: Option<InputTap>,
    events: Arc<Mutex<Vec<RecordedInputEvent>>>,
    /// Optional per-event sink installed via [`Self::set_event_handler`].
    /// When set it replaces the `events` buffer — the handler runs on the
    /// tap's runloop thread, so it must be cheap; `Send + Sync` because
    /// the tap callback is shared.
    handler: Option<Arc<dyn Fn(RecordedInputEvent) + Send + Sync>>,
}

impl MacInputRecorder {
    pub fn new() -> Self {
        Self {
            tap: None,
            events: Arc::new(Mutex::new(Vec::new())),
            handler: None,
        }
    }

    /// Route each converted event to `handler` instead of buffering it for
    /// [`Self::drain_events`]. Call before `start`; in handler mode
    /// `drain_events` always returns empty.
    pub fn set_event_handler(
        &mut self,
        handler: impl Fn(RecordedInputEvent) + Send + Sync + 'static,
    ) {
        self.handler = Some(Arc::new(handler));
    }

    /// Start recording. Returns `false` on permission failure.
    pub fn start(&mut self) -> bool {
        if self.tap.is_some() {
            return true;
        }
        // Drain-mode buffer: events buffered by a previous session's
        // `drain_events`-less teardown would otherwise leak into the
        // next session's first drain.
        if let Ok(mut buf) = self.events.lock() {
            buf.clear();
        }
        let events = Arc::clone(&self.events);
        let handler = self.handler.clone();
        match spawn_event_tap(all_input_event_types(), move |etype, event| {
            if is_injected_event(event) {
                return true;
            }
            if let Some(ev) = convert_event(etype, event) {
                if let Some(handler) = &handler {
                    handler(ev);
                } else if let Ok(mut buf) = events.lock() {
                    buf.push(ev);
                }
            }
            true
        }) {
            Ok(tap) => {
                self.tap = Some(tap);
                true
            }
            Err(_) => false,
        }
    }

    /// Drain buffered events (order preserved).
    pub fn drain_events(&self) -> Vec<RecordedInputEvent> {
        self.events
            .lock()
            .map(|mut buf| std::mem::take(&mut *buf))
            .unwrap_or_default()
    }

    pub fn stop(&mut self) {
        if let Some(tap) = self.tap.take() {
            tap.stop(); // stops the runloop and joins the listener thread.
        }
    }
}

impl Default for MacInputRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MacInputRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_flag_map() {
        assert_eq!(
            modifier_flag_for_vk(0xA0),
            Some(CGEventFlags::CGEventFlagShift)
        );
        assert_eq!(
            modifier_flag_for_vk(0xA1),
            Some(CGEventFlags::CGEventFlagShift)
        );
        assert_eq!(
            modifier_flag_for_vk(0xA2),
            Some(CGEventFlags::CGEventFlagControl)
        );
        assert_eq!(
            modifier_flag_for_vk(0xA3),
            Some(CGEventFlags::CGEventFlagControl)
        );
        assert_eq!(
            modifier_flag_for_vk(0xA4),
            Some(CGEventFlags::CGEventFlagAlternate)
        );
        assert_eq!(
            modifier_flag_for_vk(0xA5),
            Some(CGEventFlags::CGEventFlagAlternate)
        );
        assert_eq!(
            modifier_flag_for_vk(0x5B),
            Some(CGEventFlags::CGEventFlagCommand)
        );
        assert_eq!(modifier_flag_for_vk(0x41), None);
    }

    #[test]
    fn drain_empty_recorder() {
        let rec = MacInputRecorder::new();
        assert!(rec.drain_events().is_empty());
    }

    /// `start()` is idempotent: a second call while the tap is installed
    /// must early-return WITHOUT clearing the buffered event list or
    /// spawning a second tap (the buffer-clear exists only for the
    /// first real start).
    #[test]
    fn double_start_preserves_buffered_events() {
        let mut rec = MacInputRecorder::new();
        if !rec.start() {
            // No Accessibility/Input Monitoring permission on this host —
            // `spawn_event_tap` failed so `tap` is still `None` and the
            // early-return path is unreachable; nothing to assert.
            return;
        }
        // Seed the drain buffer the way tap delivery would leave it.
        rec.events
            .lock()
            .unwrap()
            .push(RecordedInputEvent::MouseMove { x: 7, y: 9 });
        // Second start returns true immediately and must not wipe it.
        assert!(rec.start());
        assert_eq!(
            rec.drain_events(),
            vec![RecordedInputEvent::MouseMove { x: 7, y: 9 }]
        );
        rec.stop();
        // After stop() the tap is gone, so a fresh start() takes the
        // real spawn path again (and re-clears the buffer) — assert it
        // doesn't panic and reports the spawn result honestly.
        let _ = rec.start();
        rec.stop();
    }

    #[test]
    fn extra_button_maps_to_xbutton_message_ids() {
        assert_eq!(
            RecordedMouseButton::Extra.event_code(true),
            MouseEventCodes::Other(523)
        );
        assert_eq!(
            RecordedMouseButton::Extra.event_code(false),
            MouseEventCodes::Other(524)
        );
        // .mcr round-trip: `name()` renders the decimal discriminant and
        // `from_event_name` parses it back to the same `Other` code.
        assert_eq!(
            MouseEventCodes::from_event_name("523").unwrap(),
            MouseEventCodes::Other(523)
        );
    }
}
