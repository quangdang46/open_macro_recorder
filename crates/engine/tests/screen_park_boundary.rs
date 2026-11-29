//! Integration-level pin for the `capture_with_cursor_park` boundary
//! semantics (the unit tests live in `screen_match.rs`'s `#[cfg(test)]`
//! module; this file exercises the same public API so the behavior is
//! covered even when the lib-test target is unavailable).
//!
//! C# `FindImageCommand.IsPointWihtinRect` is `pt.X <= rect.Right` where
//! `Rectangle.Right = X + Width` is the EXCLUSIVE edge — a cursor sitting
//! exactly on `region.right`/`region.bottom` still counts as inside and
//! gets parked. `Rect::contains` reproduces that deliberately
//! (primitives.rs); one pixel beyond does not park.

use std::sync::Mutex;

use openrecorder_engine::host::{PlatformHost, ScreenCaptureRgb24};
use openrecorder_engine::primitives::Rect;
use openrecorder_engine::screen_match::capture_with_cursor_park;

struct ParkLog {
    cursor: Mutex<Option<(i32, i32)>>,
    events: Mutex<Vec<String>>,
}

impl ParkLog {
    fn new(cursor: (i32, i32)) -> Self {
        Self {
            cursor: Mutex::new(Some(cursor)),
            events: Mutex::new(Vec::new()),
        }
    }
}

impl PlatformHost for ParkLog {
    fn screen_width(&self) -> i32 {
        300
    }
    fn screen_height(&self) -> i32 {
        100
    }
    fn get_cursor_pos(&self) -> Option<(i32, i32)> {
        *self.cursor.lock().unwrap()
    }
    fn set_cursor_pos(&self, x: i32, y: i32) {
        *self.cursor.lock().unwrap() = Some((x, y));
        self.events.lock().unwrap().push(format!("cursor:{x},{y}"));
    }
    fn capture_screen_rgb24(&self, rect: Rect) -> Option<ScreenCaptureRgb24> {
        self.events
            .lock()
            .unwrap()
            .push(format!("capture:{}", rect.left));
        Some(ScreenCaptureRgb24 {
            width: rect.width(),
            height: rect.height(),
            rgb24: vec![0; (rect.width() * rect.height() * 3).max(0) as usize],
        })
    }
}

#[test]
fn cursor_on_exclusive_far_edge_parks() {
    // Region (150,10)-(250,60), exclusive bounds: (250,60) is the last
    // pixel C# `IsPointWihtinRect` treats as inside -> park + restore.
    let host = ParkLog::new((250, 60));
    capture_with_cursor_park(Rect::new(150, 10, 250, 60), &host).unwrap();
    let events = host.events.lock().unwrap();
    assert_eq!(events[0], "cursor:50,10"); // left-100 park
    assert_eq!(events[1], "capture:150");
    assert_eq!(events[2], "cursor:250,60"); // restore
}

#[test]
fn cursor_one_px_past_far_edge_does_not_park() {
    let host = ParkLog::new((251, 60));
    capture_with_cursor_park(Rect::new(150, 10, 250, 60), &host).unwrap();
    let events = host.events.lock().unwrap();
    assert_eq!(events[0], "capture:150");
    assert_eq!(events[1], "cursor:251,60"); // unconditional restore only
    assert_eq!(events.len(), 2);
}
