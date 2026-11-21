//! `PlatformHost` + `PlaybackHost` implementation that records every call
//! (method name, debug-formatted args, elapsed-ms timestamp) into a `Vec`
//! for test assertions, and serves configurable return values. Used by the
//! differential test harness (`eng-tests`).

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use crate::host::{InputWatch, PlatformHost, PlaybackHost, ScreenCaptureRgb24};
use crate::primitives::{HotkeyModifiers, KeyboardEventType, MouseEventCodes, Rect};

/// One recorded host call, in call order.
#[derive(Debug, Clone)]
pub struct RecordedCall {
    /// Trait method name, e.g. `"set_cursor_pos"`.
    pub name: &'static str,
    /// Debug-formatted argument list (callbacks recorded as `"<callback>"`).
    pub args: String,
    /// Milliseconds elapsed since the `MockHost` was created.
    pub at_ms: u64,
}

/// RAII token returned by `MockHost::watch_any_input`; dropping is a no-op.
#[derive(Debug)]
pub struct MockInputWatch;

/// Hotkey callback kept for tests to fire manually.
type MockHotkeyCallback = Box<dyn FnMut() + Send>;

/// Recording `PlatformHost` + `PlaybackHost` for tests and dev tooling.
///
/// All return values are plain configurable fields; mutate them between
/// calls to script host behaviour. Call history and the mutable state live
/// behind `Mutex`/atomics so `&self` trait methods can record and update —
/// `PlatformHost` requires `Send + Sync` (shared via `Arc` between the
/// playback worker and the mouse-poll thread).
///
/// `tick_count` is FROZEN at `tick_ms` (default 0): tests driving timed
/// waits — WAIT FOR / WAIT FOR PROCESS loops poll `tick_count()` — must
/// move the clock themselves, either by assigning `tick_ms` (needs
/// `&mut`/ownership) or [`advance_tick_ms`](Self::advance_tick_ms) (works
/// through a shared `Arc<MockHost>`).
pub struct MockHost {
    calls: Mutex<Vec<RecordedCall>>,
    started: Instant,

    // ---- PlatformHost configuration ----
    cursor_pos: Mutex<Option<(i32, i32)>>,
    clipboard_text: Mutex<Option<String>>,
    /// Return `Some` from `clipboard_snapshot_formats` (text-only fallback
    /// still applies when `false`).
    pub clipboard_formats_supported: bool,
    pub screen_size: (i32, i32),
    pub capture: Option<ScreenCaptureRgb24>,
    pub pixel_rgb: Option<u32>,
    pub foreground_rect: Option<Rect>,
    pub foreground_title: Option<String>,
    pub foreground_special: bool,
    pub titles: Vec<String>,
    pub window_exists_result: bool,
    pub process_exists_result: bool,
    pub wait_cursor: bool,
    pub buttons_swapped: bool,
    pub tick_ms: i64,
    /// Accumulated by [`advance_tick_ms`](Self::advance_tick_ms) and added
    /// to `tick_ms` in `tick_count` — the `&self` way to move the frozen
    /// clock through a shared `Arc<MockHost>`.
    tick_offset: AtomicI64,
    pub block_input_result: bool,
    last_injected_ms: AtomicI64,
    pub hotkey_registration_ok: bool,
    pub watch_supported: bool,

    // ---- PlaybackHost configuration ----
    is_stopped: AtomicBool,
    pub confirm_yes_no_result: bool,
    pub prompt_string_result: String,
    pub prompt_int_result: Option<i32>,

    // Callbacks handed to us, kept so tests can fire them.
    hotkeys: Mutex<Vec<(i32, HotkeyModifiers, MockHotkeyCallback)>>,
    /// Bumped by `unregister_hotkey(s)` so `press_registered_hotkey` can
    /// tell "the callback unregistered itself mid-press" (drop the entry)
    /// from "the press changed nothing" (reinsert — level-triggered).
    hotkey_epoch: AtomicU64,
    input_watches: Mutex<Vec<Box<dyn FnMut() + Send>>>,
}

impl Default for MockHost {
    fn default() -> Self {
        Self::new()
    }
}

impl MockHost {
    pub fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            started: Instant::now(),
            cursor_pos: Mutex::new(None),
            clipboard_text: Mutex::new(None),
            clipboard_formats_supported: false,
            screen_size: (0, 0),
            capture: None,
            pixel_rgb: None,
            foreground_rect: None,
            foreground_title: None,
            foreground_special: false,
            titles: Vec::new(),
            window_exists_result: false,
            process_exists_result: false,
            wait_cursor: false,
            buttons_swapped: false,
            tick_ms: 0,
            tick_offset: AtomicI64::new(0),
            block_input_result: false,
            last_injected_ms: AtomicI64::new(0),
            hotkey_registration_ok: false,
            watch_supported: false,
            is_stopped: AtomicBool::new(false),
            confirm_yes_no_result: false,
            prompt_string_result: String::new(),
            prompt_int_result: None,
            hotkeys: Mutex::new(Vec::new()),
            hotkey_epoch: AtomicU64::new(0),
            input_watches: Mutex::new(Vec::new()),
        }
    }

    fn record(&self, name: &'static str, args: String) {
        let at_ms = self.started.elapsed().as_millis() as u64;
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall { name, args, at_ms });
    }

    /// All recorded calls, in order.
    pub fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }

    /// Just the method names, in order — handy for `assert_eq!` on sequences.
    pub fn call_names(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().iter().map(|c| c.name).collect()
    }

    /// Recorded calls filtered to one method name.
    pub fn calls_named(&self, name: &str) -> Vec<RecordedCall> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.name == name)
            .cloned()
            .collect()
    }

    pub fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    pub fn set_is_stopped(&self, stopped: bool) {
        self.is_stopped.store(stopped, Ordering::SeqCst);
    }

    /// Advance the fake tick clock by `delta` ms — the `&self` counterpart
    /// of assigning `tick_ms`, for tests driving timed waits
    /// (WAIT FOR / WAIT FOR PROCESS loops read `tick_count()`) through a
    /// shared `Arc<MockHost>`. `tick_ms` itself is unchanged; the offset
    /// accumulates on top of it.
    pub fn advance_tick_ms(&self, delta: i64) {
        self.tick_offset.fetch_add(delta, Ordering::Relaxed);
    }

    /// Set the tick count `last_injected_input_ms` reports — drives the
    /// playback pause-on-mouse poller's `INJECTED_MOVE_GRACE_MS` branch
    /// (cursor moves within 100ms of "injected" input are ignored).
    pub fn set_last_injected_input_ms(&self, ms: i64) {
        self.last_injected_ms.store(ms, Ordering::SeqCst);
    }

    /// Fire the `on_press` callback of the most recent successful
    /// `try_register_hotkey` for `vk`, if any. Returns whether one ran.
    ///
    /// Matches on the VK code alone — kept for callers that only know
    /// the key. Two chords can share a vk with different modifiers
    /// (e.g. `F5` vs `Ctrl+F5`); prefer
    /// [`press_registered_hotkey_chord`](Self::press_registered_hotkey_chord),
    /// which mirrors real OS dispatch keyed on the full `(vk, mods)` pair.
    ///
    /// Hotkeys are LEVEL-TRIGGERED like the OS backends: the registration
    /// survives the press, so a second press of the same chord fires the
    /// callback again (previously the entry was consumed one-shot). The
    /// entry is dropped only when the callback itself unregisters during
    /// dispatch (the `hotkey_epoch` bump), e.g. an abort chord whose
    /// callback stops playback and unregisters.
    pub fn press_registered_hotkey(&self, vk: i32) -> bool {
        self.press_hotkey_inner(vk, None)
    }

    /// [`press_registered_hotkey`](Self::press_registered_hotkey) keyed on
    /// the full `(vk, mods)` chord — the pair the OS backends dispatch on
    /// (Win32 `RegisterHotKey` requires the exact modifier set; the macOS
    /// tap uses subset matching `(current & mods) == mods`, so this
    /// helper's exact match is the stricter of the two).
    pub fn press_registered_hotkey_chord(&self, vk: i32, mods: HotkeyModifiers) -> bool {
        self.press_hotkey_inner(vk, Some(mods))
    }

    fn press_hotkey_inner(&self, vk: i32, mods: Option<HotkeyModifiers>) -> bool {
        let epoch = self.hotkey_epoch.load(Ordering::SeqCst);
        let (pos, mods, mut cb) = {
            let mut hotkeys = self.hotkeys.lock().unwrap();
            match hotkeys
                .iter()
                .rposition(|(k, m, _)| *k == vk && mods.map_or(true, |want| *m == want))
            {
                Some(pos) => {
                    let (_, m, c) = hotkeys.remove(pos);
                    (pos, m, c)
                }
                None => return false,
            }
        };
        cb();
        if self.hotkey_epoch.load(Ordering::SeqCst) == epoch {
            let mut hotkeys = self.hotkeys.lock().unwrap();
            let ins = pos.min(hotkeys.len());
            hotkeys.insert(ins, (vk, mods, cb));
        }
        true
    }

    /// Fire the callback passed to `watch_any_input`, simulating user input.
    /// Returns whether a watch callback was pending.
    pub fn fire_input_watch(&self) -> bool {
        let cb = self.input_watches.lock().unwrap().pop();
        if let Some(mut cb) = cb {
            cb();
            true
        } else {
            false
        }
    }
}

impl PlatformHost for MockHost {
    // ---- cursor / mouse ----
    fn set_cursor_pos(&self, x: i32, y: i32) {
        self.record("set_cursor_pos", format!("({x}, {y})"));
        *self.cursor_pos.lock().unwrap() = Some((x, y));
    }

    fn get_cursor_pos(&self) -> Option<(i32, i32)> {
        self.record("get_cursor_pos", "()".into());
        *self.cursor_pos.lock().unwrap()
    }

    fn send_mouse_button(&self, code: MouseEventCodes, delta: i32) {
        self.record("send_mouse_button", format!("({code:?}, delta={delta})"));
    }

    fn mouse_buttons_swapped(&self) -> bool {
        self.record("mouse_buttons_swapped", "()".into());
        self.buttons_swapped
    }

    // ---- keyboard ----
    fn send_key(&self, vk: i32, event: KeyboardEventType) {
        self.record("send_key", format!("(vk={vk}, {event:?})"));
    }

    fn send_keybd_event(&self, vk: i32, event: KeyboardEventType) {
        self.record("send_keybd_event", format!("(vk={vk}, {event:?})"));
    }

    fn try_register_hotkey(
        &self,
        vk: i32,
        mods: HotkeyModifiers,
        on_press: Box<dyn FnMut() + Send>,
    ) -> bool {
        self.record("try_register_hotkey", format!("(vk={vk}, mods={mods:?})"));
        if self.hotkey_registration_ok {
            let mut hotkeys = self.hotkeys.lock().unwrap();
            // Win32 `RegisterHotKey` fails with ERROR_HOTKEY_ALREADY_REGISTERED
            // when the chord is already held — including by ourselves.
            if hotkeys.iter().any(|(k, m, _)| *k == vk && *m == mods) {
                return false;
            }
            hotkeys.push((vk, mods, on_press));
            true
        } else {
            false
        }
    }

    fn unregister_hotkey(&self, vk: i32, mods: HotkeyModifiers) {
        self.record("unregister_hotkey", format!("(vk={vk}, mods={mods:?})"));
        self.hotkey_epoch.fetch_add(1, Ordering::SeqCst);
        self.hotkeys
            .lock()
            .unwrap()
            .retain(|(k, m, _)| !(*k == vk && *m == mods));
    }

    fn unregister_hotkeys(&self) {
        self.record("unregister_hotkeys", "()".into());
        self.hotkey_epoch.fetch_add(1, Ordering::SeqCst);
        self.hotkeys.lock().unwrap().clear();
    }

    fn watch_any_input(&self, on_input: Box<dyn FnMut() + Send>) -> Option<Box<dyn InputWatch>> {
        self.record("watch_any_input", "<callback>".into());
        if self.watch_supported {
            self.input_watches.lock().unwrap().push(on_input);
            Some(Box::new(MockInputWatch))
        } else {
            None
        }
    }

    // ---- clipboard ----
    fn clipboard_get_text(&self) -> Option<String> {
        self.record("clipboard_get_text", "()".into());
        self.clipboard_text.lock().unwrap().clone()
    }

    fn clipboard_set_text(&self, text: &str) {
        self.record("clipboard_set_text", format!("({text:?})"));
        *self.clipboard_text.lock().unwrap() = Some(text.to_string());
    }

    fn clipboard_clear(&self) {
        self.record("clipboard_clear", "()".into());
        *self.clipboard_text.lock().unwrap() = None;
    }

    fn clipboard_snapshot_formats(&self) -> Option<Box<dyn Any + Send>> {
        self.record("clipboard_snapshot_formats", "()".into());
        self.clipboard_formats_supported
            .then(|| Box::new(Vec::<u8>::new()) as Box<dyn Any + Send>)
    }

    fn clipboard_restore_formats(&self, snapshot: Box<dyn Any + Send>) {
        self.record(
            "clipboard_restore_formats",
            format!("<{} bytes>", snapshot_size_hint(&snapshot)),
        );
    }

    // ---- screen ----
    fn screen_width(&self) -> i32 {
        self.record("screen_width", "()".into());
        self.screen_size.0
    }

    fn screen_height(&self) -> i32 {
        self.record("screen_height", "()".into());
        self.screen_size.1
    }

    fn capture_screen_rgb24(&self, rect: Rect) -> Option<ScreenCaptureRgb24> {
        self.record("capture_screen_rgb24", format!("({rect:?})"));
        self.capture.clone()
    }

    fn get_pixel_rgb(&self, x: i32, y: i32) -> Option<u32> {
        self.record("get_pixel_rgb", format!("({x}, {y})"));
        self.pixel_rgb
    }

    fn get_foreground_window_rect(&self) -> Option<Rect> {
        self.record("get_foreground_window_rect", "()".into());
        self.foreground_rect
    }

    fn is_foreground_window_special(&self) -> bool {
        self.record("is_foreground_window_special", "()".into());
        self.foreground_special
    }

    // ---- windows ----
    fn window_titles(&self) -> Vec<String> {
        self.record("window_titles", "()".into());
        self.titles.clone()
    }

    fn foreground_window_title(&self) -> Option<String> {
        self.record("foreground_window_title", "()".into());
        self.foreground_title.clone()
    }

    fn window_exists(&self, title: &str, treat_as_regex: bool) -> bool {
        self.record(
            "window_exists",
            format!("({title:?}, regex={treat_as_regex})"),
        );
        self.window_exists_result
    }

    fn close_window_by_title(&self, title: &str, treat_as_regex: bool) {
        self.record(
            "close_window_by_title",
            format!("({title:?}, regex={treat_as_regex})"),
        );
    }

    fn switch_to_window_by_title(&self, title: &str, treat_as_regex: bool) {
        self.record(
            "switch_to_window_by_title",
            format!("({title:?}, regex={treat_as_regex})"),
        );
    }

    fn set_window_rect_by_title(
        &self,
        title: &str,
        treat_as_regex: bool,
        state: i32,
        rect: Option<Rect>,
    ) {
        self.record(
            "set_window_rect_by_title",
            format!("({title:?}, regex={treat_as_regex}, state={state}, rect={rect:?})"),
        );
    }

    // ---- processes ----
    fn process_exists(&self, name: &str, treat_as_regex: bool) -> bool {
        self.record(
            "process_exists",
            format!("({name:?}, regex={treat_as_regex})"),
        );
        self.process_exists_result
    }

    // ---- misc ----
    fn is_wait_cursor(&self) -> bool {
        self.record("is_wait_cursor", "()".into());
        self.wait_cursor
    }

    fn open_url(&self, url: &str) {
        self.record("open_url", format!("({url:?})"));
    }

    fn open_file(&self, path: &str, arguments: &str, run_as_admin: bool) {
        self.record(
            "open_file",
            format!("({path:?}, args={arguments:?}, admin={run_as_admin})"),
        );
    }

    fn shutdown_system(&self, code: i32) {
        self.record("shutdown_system", format!("(code={code})"));
    }

    fn lock_workstation(&self) {
        self.record("lock_workstation", "()".into());
    }

    fn tick_count(&self) -> i64 {
        self.record("tick_count", "()".into());
        self.tick_ms
            .wrapping_add(self.tick_offset.load(Ordering::Relaxed))
    }

    fn time_begin_period(&self, ms: u32) {
        self.record("time_begin_period", format!("({ms})"));
    }

    fn time_end_period(&self, ms: u32) {
        self.record("time_end_period", format!("({ms})"));
    }

    fn block_input(&self, block: bool) -> bool {
        self.record("block_input", format!("(block={block})"));
        self.block_input_result
    }

    fn last_injected_input_ms(&self) -> i64 {
        self.record("last_injected_input_ms", "()".into());
        self.last_injected_ms.load(Ordering::Relaxed)
    }

    fn connect_vpn(&self, name: &str) {
        self.record("connect_vpn", format!("({name:?})"));
    }
}

/// Best-effort size hint for an opaque clipboard snapshot payload.
fn snapshot_size_hint(snapshot: &Box<dyn Any + Send>) -> usize {
    if let Some(v) = snapshot.downcast_ref::<Vec<u8>>() {
        v.len()
    } else {
        0
    }
}

impl PlaybackHost for MockHost {
    fn is_stopped(&self) -> bool {
        self.is_stopped.load(Ordering::SeqCst)
    }

    fn pause_playback(&mut self) {
        self.record("pause_playback", "()".into());
    }

    fn resume_playback(&mut self) {
        self.record("resume_playback", "()".into());
    }

    fn stop_playback(&mut self) {
        self.record("stop_playback", "()".into());
        self.is_stopped.store(true, Ordering::SeqCst);
    }

    fn pause_play_wait_for_user(&mut self) {
        self.record("pause_play_wait_for_user", "()".into());
    }

    fn resume_play_wait_for_user(&mut self) {
        self.record("resume_play_wait_for_user", "()".into());
    }

    fn show_message(&self, text: &str) {
        self.record("show_message", format!("({text:?})"));
    }

    fn confirm_yes_no(&self, text: &str) -> bool {
        self.record("confirm_yes_no", format!("({text:?})"));
        self.confirm_yes_no_result
    }

    fn prompt_string(&self, text: &str, multiline: bool) -> String {
        self.record(
            "prompt_string",
            format!("({text:?}, multiline={multiline})"),
        );
        self.prompt_string_result.clone()
    }

    fn prompt_int(&self, text: &str, default_value: i32) -> i32 {
        self.record("prompt_int", format!("({text:?}, default={default_value})"));
        self.prompt_int_result.unwrap_or(default_value)
    }

    /// Recorded, then executed inline — the mock has no UI thread to marshal to.
    fn run_on_ui_thread(&self, action: Box<dyn FnOnce() + Send>) {
        self.record("run_on_ui_thread", "<callback>".into());
        action();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::KeyboardEventType;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn records_calls_in_order() {
        let host = MockHost::new();
        host.set_cursor_pos(10, 20);
        host.send_key(0x41, KeyboardEventType::KeyDown);
        host.clipboard_set_text("hi");
        assert_eq!(
            host.call_names(),
            vec!["set_cursor_pos", "send_key", "clipboard_set_text"]
        );
        let first = &host.calls()[0];
        assert_eq!(first.name, "set_cursor_pos");
        assert!(first.args.contains("10"));
    }

    #[test]
    fn configurable_return_values() {
        let mut host = MockHost::new();
        host.screen_size = (1920, 1080);
        host.titles = vec!["a".into(), "b".into()];
        host.process_exists_result = true;
        host.pixel_rgb = Some(0x112233);
        *host.clipboard_text.lock().unwrap() = Some("clip".into());

        assert_eq!(host.screen_width(), 1920);
        assert_eq!(host.screen_height(), 1080);
        assert_eq!(host.window_titles(), vec!["a".to_string(), "b".to_string()]);
        assert!(host.process_exists("p", false));
        assert_eq!(host.get_pixel_rgb(0, 0), Some(0x112233));
        assert_eq!(host.clipboard_get_text().as_deref(), Some("clip"));
    }

    #[test]
    fn clipboard_set_updates_get() {
        let host = MockHost::new();
        host.clipboard_set_text("hello");
        assert_eq!(host.clipboard_get_text().as_deref(), Some("hello"));
        host.clipboard_clear();
        assert_eq!(host.clipboard_get_text(), None);
    }

    #[test]
    fn playback_state_and_prompts() {
        let mut host = MockHost::new();
        assert!(!host.is_stopped());
        host.set_is_stopped(true);
        assert!(host.is_stopped());

        host.confirm_yes_no_result = true;
        host.prompt_string_result = "answer".into();
        host.prompt_int_result = Some(42);
        assert!(host.confirm_yes_no("ok?"));
        assert_eq!(host.prompt_string("s?", false), "answer");
        assert_eq!(host.prompt_int("i?", 1), 42);
        assert_eq!(host.prompt_int("i?", 1), 42);
        host.prompt_int_result = None;
        assert_eq!(host.prompt_int("i?", 9), 9);

        host.stop_playback();
        assert!(host.is_stopped());
    }

    #[test]
    fn hotkey_registration_and_press() {
        let mut host = MockHost::new();
        host.hotkey_registration_ok = true;
        let fired = Arc::new(AtomicBool::new(false));
        let fired2 = fired.clone();
        let ok = host.try_register_hotkey(
            0x41,
            HotkeyModifiers::default(),
            Box::new(move || fired2.store(true, Ordering::SeqCst)),
        );
        assert!(ok);
        assert!(!fired.load(Ordering::SeqCst));
        assert!(host.press_registered_hotkey(0x41));
        assert!(fired.load(Ordering::SeqCst));
        // Level-triggered like the OS backends: the registration
        // survives the press, so a second press fires again.
        assert!(host.press_registered_hotkey(0x41));
        // Unregistering removes it for good.
        host.unregister_hotkey(0x41, HotkeyModifiers::default());
        assert!(!host.press_registered_hotkey(0x41));
    }

    #[test]
    fn chord_press_matches_vk_and_modifiers() {
        let mut host = MockHost::new();
        host.hotkey_registration_ok = true;
        let plain = Arc::new(AtomicBool::new(false));
        let ctrl = Arc::new(AtomicBool::new(false));
        let (p, c) = (plain.clone(), ctrl.clone());
        // Two chords sharing vk 0x70 (F1) with different modifiers —
        // like the OS backends, dispatch must pick by the full pair.
        assert!(host.try_register_hotkey(
            0x70,
            HotkeyModifiers::NONE,
            Box::new(move || p.store(true, Ordering::SeqCst)),
        ));
        assert!(host.try_register_hotkey(
            0x70,
            HotkeyModifiers::CONTROL,
            Box::new(move || c.store(true, Ordering::SeqCst)),
        ));
        assert!(host.press_registered_hotkey_chord(0x70, HotkeyModifiers::CONTROL));
        assert!(ctrl.load(Ordering::SeqCst));
        assert!(!plain.load(Ordering::SeqCst));
        // Wrong modifiers -> no press.
        assert!(!host.press_registered_hotkey_chord(0x70, HotkeyModifiers::SHIFT));
        // vk-only helper still fires the most recent registration for
        // the key (legacy behaviour for callers without a chord).
        assert!(host.press_registered_hotkey(0x70));
        assert!(plain.load(Ordering::SeqCst) || ctrl.load(Ordering::SeqCst));
    }

    #[test]
    fn watch_any_input_supported() {
        let mut host = MockHost::new();
        assert!(!host.watch_supported);
        assert!(host.watch_any_input(Box::new(|| {})).is_none());
        host.watch_supported = true;
        let fired = Arc::new(AtomicBool::new(false));
        let fired2 = fired.clone();
        let watch = host.watch_any_input(Box::new(move || fired2.store(true, Ordering::SeqCst)));
        assert!(watch.is_some());
        drop(watch);
        assert!(host.fire_input_watch());
        assert!(fired.load(Ordering::SeqCst));
        assert!(!host.fire_input_watch());
    }

    #[test]
    fn run_on_ui_thread_executes_inline() {
        let host = MockHost::new();
        let ran = Arc::new(AtomicBool::new(false));
        let ran2 = ran.clone();
        host.run_on_ui_thread(Box::new(move || ran2.store(true, Ordering::SeqCst)));
        assert!(ran.load(Ordering::SeqCst));
        assert_eq!(host.call_names(), vec!["run_on_ui_thread"]);
    }
}
