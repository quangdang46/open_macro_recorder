//! Integration tests: realistic `.mcr` fixtures from
//! `tests/fixtures/mcr/` (see `MANIFEST.md`) smoke-played end-to-end
//! through `PlaybackEngine` on a clone-shared recording host — the
//! `playback_semantics.rs` `Rig` pattern extended with screen capture,
//! pixel and window-state knobs.
//!
//! `Settings::playback_ignore_timeouts` is set for every run so the
//! fixtures' real-world `DELAY : 20000` pauses collapse to no-ops; the
//! waits that matter (WAIT FOR / WAIT FOR USER) are driven through the
//! host's `tick_count`, hotkey callbacks and input watches instead.
//!
//! Fixtures intentionally excluded from completion playback:
//! - `16-malformed-edge.mcr` / `21-edge-errors.mcr` — parse-level aborts
//!   (see `malformed_fixtures_abort_parse_and_must_not_play`).
//! - `10-labels-goto.mcr` — parses fine but `GOTO : start` at the top
//!   makes playback non-terminating by design (see
//!   `labels_goto_fixture_loops_until_stopped`).

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openrecorder_engine::host::{InputWatch, PlatformHost, PlaybackHost, ScreenCaptureRgb24};
use openrecorder_engine::mcr;
use openrecorder_engine::playback::{PlaybackEngine, PlaybackEvent};
use openrecorder_engine::primitives::{HotkeyModifiers, KeyboardEventType, MouseEventCodes, Rect};
use openrecorder_engine::settings::Settings;
use openrecorder_engine::SharedCommand;

const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/mcr");

// ---------- Rig: clone-shared recording host ----------

#[derive(Debug, Clone)]
struct Call {
    name: &'static str,
    args: String,
}

type HotkeyHandlers = Arc<Mutex<Vec<(i32, HotkeyModifiers, Box<dyn FnMut() + Send>)>>>;
type WatchHandlers = Arc<Mutex<Vec<Box<dyn FnMut() + Send>>>>;

#[derive(Clone)]
struct Rig {
    log: Arc<Mutex<Vec<Call>>>,
    cursor: Arc<Mutex<Option<(i32, i32)>>>,
    clipboard: Arc<Mutex<Option<String>>>,
    stopped: Arc<AtomicBool>,
    tick: Arc<AtomicI64>,
    screen_size: Arc<Mutex<(i32, i32)>>,
    /// Full-screen RGB24 image; `capture_screen_rgb24` crops `rect` out of
    /// it. `None` = capture unsupported (the headless failure path).
    capture: Arc<Mutex<Option<ScreenCaptureRgb24>>>,
    /// When `Some`, `get_pixel_rgb` returns it for every coordinate;
    /// otherwise the pixel is sampled out of `capture`.
    pixel_rgb: Arc<Mutex<Option<u32>>>,
    fg_rect: Arc<Mutex<Option<Rect>>>,
    fg_title: Arc<Mutex<Option<String>>>,
    fg_special: Arc<AtomicBool>,
    window_exists_result: Arc<AtomicBool>,
    process_exists_result: Arc<AtomicBool>,
    wait_cursor: Arc<AtomicBool>,
    buttons_swapped: Arc<AtomicBool>,
    confirm: Arc<AtomicBool>,
    prompt_int: Arc<Mutex<Option<i32>>>,
    prompt_string_result: Arc<Mutex<String>>,
    hotkeys: HotkeyHandlers,
    hotkey_epoch: Arc<AtomicI64>,
    watches: WatchHandlers,
    messages: Arc<Mutex<Vec<String>>>,
}

impl Rig {
    fn new() -> Self {
        Self {
            log: Arc::new(Mutex::new(Vec::new())),
            cursor: Arc::new(Mutex::new(None)),
            clipboard: Arc::new(Mutex::new(None)),
            stopped: Arc::new(AtomicBool::new(false)),
            tick: Arc::new(AtomicI64::new(0)),
            screen_size: Arc::new(Mutex::new((0, 0))),
            capture: Arc::new(Mutex::new(None)),
            pixel_rgb: Arc::new(Mutex::new(None)),
            fg_rect: Arc::new(Mutex::new(None)),
            fg_title: Arc::new(Mutex::new(None)),
            fg_special: Arc::new(AtomicBool::new(false)),
            window_exists_result: Arc::new(AtomicBool::new(false)),
            process_exists_result: Arc::new(AtomicBool::new(false)),
            wait_cursor: Arc::new(AtomicBool::new(false)),
            buttons_swapped: Arc::new(AtomicBool::new(false)),
            confirm: Arc::new(AtomicBool::new(false)),
            prompt_int: Arc::new(Mutex::new(None)),
            prompt_string_result: Arc::new(Mutex::new(String::new())),
            hotkeys: Arc::new(Mutex::new(Vec::new())),
            hotkey_epoch: Arc::new(AtomicI64::new(0)),
            watches: Arc::new(Mutex::new(Vec::new())),
            messages: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn rec(&self, name: &'static str, args: String) {
        self.log.lock().unwrap().push(Call { name, args });
    }

    fn has_call(&self, name: &str) -> bool {
        self.log.lock().unwrap().iter().any(|c| c.name == name)
    }

    fn call_count(&self, name: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.name == name)
            .count()
    }

    /// Some recorded call has `name` and its args contain `needle`.
    fn log_contains(&self, name: &str, needle: &str) -> bool {
        self.log
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.name == name && c.args.contains(needle))
    }

    fn advance_tick(&self, ms: i64) {
        self.tick.fetch_add(ms, Ordering::SeqCst);
    }

    /// Fire the most recent hotkey registered for `vk`; the registration
    /// survives the press unless the wait's tail unregistered it (tracked
    /// via `hotkey_epoch`, same scheme as `playback_semantics::Rig`).
    fn press_hotkey(&self, vk: i32) -> bool {
        let epoch = self.hotkey_epoch.load(Ordering::SeqCst);
        let (pos, mods, mut cb) = {
            let mut hotkeys = self.hotkeys.lock().unwrap();
            match hotkeys.iter().rposition(|(k, _, _)| *k == vk) {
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

    /// Fire the most recent `watch_any_input` callback (user input).
    fn fire_watch(&self) -> bool {
        let cb = self.watches.lock().unwrap().pop();
        if let Some(mut cb) = cb {
            cb();
            true
        } else {
            false
        }
    }
}

impl PlatformHost for Rig {
    fn set_cursor_pos(&self, x: i32, y: i32) {
        self.rec("set_cursor_pos", format!("({x}, {y})"));
        *self.cursor.lock().unwrap() = Some((x, y));
    }
    fn get_cursor_pos(&self) -> Option<(i32, i32)> {
        self.rec("get_cursor_pos", "()".into());
        *self.cursor.lock().unwrap()
    }
    fn send_mouse_button(&self, code: MouseEventCodes, delta: i32) {
        self.rec("send_mouse_button", format!("({code:?}, delta={delta})"));
    }
    fn mouse_buttons_swapped(&self) -> bool {
        self.buttons_swapped.load(Ordering::SeqCst)
    }
    fn send_key(&self, vk: i32, event: KeyboardEventType) {
        self.rec("send_key", format!("(vk={vk}, {event:?})"));
    }
    fn try_register_hotkey(
        &self,
        vk: i32,
        mods: HotkeyModifiers,
        on_press: Box<dyn FnMut() + Send>,
    ) -> bool {
        self.rec("try_register_hotkey", format!("(vk={vk}, mods={mods:?})"));
        self.hotkeys.lock().unwrap().push((vk, mods, on_press));
        true
    }
    fn unregister_hotkey(&self, vk: i32, mods: HotkeyModifiers) {
        self.hotkey_epoch.fetch_add(1, Ordering::SeqCst);
        self.rec("unregister_hotkey", format!("(vk={vk}, mods={mods:?})"));
        self.hotkeys
            .lock()
            .unwrap()
            .retain(|(k, m, _)| !(*k == vk && *m == mods));
    }
    fn unregister_hotkeys(&self) {
        self.hotkey_epoch.fetch_add(1, Ordering::SeqCst);
        self.rec("unregister_hotkeys", "()".into());
        self.hotkeys.lock().unwrap().clear();
    }
    fn watch_any_input(&self, on_input: Box<dyn FnMut() + Send>) -> Option<Box<dyn InputWatch>> {
        self.rec("watch_any_input", "<callback>".into());
        self.watches.lock().unwrap().push(on_input);
        Some(Box::new(()))
    }
    fn clipboard_get_text(&self) -> Option<String> {
        self.rec("clipboard_get_text", "()".into());
        self.clipboard.lock().unwrap().clone()
    }
    fn clipboard_set_text(&self, text: &str) {
        self.rec("clipboard_set_text", format!("({text:?})"));
        *self.clipboard.lock().unwrap() = Some(text.to_string());
    }
    fn clipboard_clear(&self) {
        self.rec("clipboard_clear", "()".into());
        *self.clipboard.lock().unwrap() = None;
    }
    fn screen_width(&self) -> i32 {
        self.rec("screen_width", "()".into());
        self.screen_size.lock().unwrap().0
    }
    fn screen_height(&self) -> i32 {
        self.rec("screen_height", "()".into());
        self.screen_size.lock().unwrap().1
    }
    /// `rect` edges are exclusive on right/bottom (callers pass `x1 + 1` /
    /// `y1 + 1`); crops the stored full-screen image.
    fn capture_screen_rgb24(&self, rect: Rect) -> Option<ScreenCaptureRgb24> {
        self.rec("capture_screen_rgb24", format!("({rect:?})"));
        let full = self.capture.lock().unwrap().clone()?;
        let x0 = rect.left.max(0);
        let y0 = rect.top.max(0);
        let x1 = rect.right.min(full.width);
        let y1 = rect.bottom.min(full.height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let w = full.width as usize;
        let mut rgb24 = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 3) as usize);
        for y in y0..y1 {
            let row = ((y as usize) * w + x0 as usize) * 3;
            let row_end = ((y as usize) * w + x1 as usize) * 3;
            rgb24.extend_from_slice(&full.rgb24[row..row_end]);
        }
        Some(ScreenCaptureRgb24 {
            width: x1 - x0,
            height: y1 - y0,
            rgb24,
        })
    }
    fn get_pixel_rgb(&self, x: i32, y: i32) -> Option<u32> {
        self.rec("get_pixel_rgb", format!("({x}, {y})"));
        if let Some(p) = *self.pixel_rgb.lock().unwrap() {
            return Some(p);
        }
        let cap = self.capture.lock().unwrap().clone()?;
        if x < 0 || y < 0 || x >= cap.width || y >= cap.height {
            return None;
        }
        let i = ((y * cap.width + x) * 3) as usize;
        let b = &cap.rgb24[i..i + 3];
        Some(((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32)
    }
    fn get_foreground_window_rect(&self) -> Option<Rect> {
        self.rec("get_foreground_window_rect", "()".into());
        *self.fg_rect.lock().unwrap()
    }
    fn is_foreground_window_special(&self) -> bool {
        self.fg_special.load(Ordering::SeqCst)
    }
    fn window_titles(&self) -> Vec<String> {
        self.rec("window_titles", "()".into());
        Vec::new()
    }
    fn foreground_window_title(&self) -> Option<String> {
        self.rec("foreground_window_title", "()".into());
        self.fg_title.lock().unwrap().clone()
    }
    fn window_exists(&self, title: &str, treat_as_regex: bool) -> bool {
        self.rec(
            "window_exists",
            format!("({title:?}, regex={treat_as_regex})"),
        );
        self.window_exists_result.load(Ordering::SeqCst)
    }
    fn close_window_by_title(&self, title: &str, treat_as_regex: bool) {
        self.rec(
            "close_window_by_title",
            format!("({title:?}, regex={treat_as_regex})"),
        );
    }
    fn switch_to_window_by_title(&self, title: &str, treat_as_regex: bool) {
        self.rec(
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
        self.rec(
            "set_window_rect_by_title",
            format!("({title:?}, regex={treat_as_regex}, state={state}, rect={rect:?})"),
        );
    }
    fn process_exists(&self, name: &str, treat_as_regex: bool) -> bool {
        self.rec(
            "process_exists",
            format!("({name:?}, regex={treat_as_regex})"),
        );
        self.process_exists_result.load(Ordering::SeqCst)
    }
    fn is_wait_cursor(&self) -> bool {
        self.rec("is_wait_cursor", "()".into());
        self.wait_cursor.load(Ordering::SeqCst)
    }
    fn tick_count(&self) -> i64 {
        self.tick.load(Ordering::SeqCst)
    }
    fn time_begin_period(&self, ms: u32) {
        self.rec("time_begin_period", format!("({ms})"));
    }
    fn time_end_period(&self, ms: u32) {
        self.rec("time_end_period", format!("({ms})"));
    }
    fn block_input(&self, block: bool) -> bool {
        self.rec("block_input", format!("(block={block})"));
        true
    }
    fn last_injected_input_ms(&self) -> i64 {
        0
    }
    fn set_last_injected_input_ms(&self, _ms: i64) {}
    fn open_url(&self, url: &str) {
        self.rec("open_url", format!("({url:?})"));
    }
    fn open_file(&self, path: &str, arguments: &str, run_as_admin: bool) {
        self.rec(
            "open_file",
            format!("({path:?}, args={arguments:?}, admin={run_as_admin})"),
        );
    }
    fn shutdown_system(&self, code: i32) {
        self.rec("shutdown_system", format!("(code={code})"));
    }
    fn lock_workstation(&self) {
        self.rec("lock_workstation", "()".into());
    }
    fn connect_vpn(&self, name: &str) {
        self.rec("connect_vpn", format!("({name:?})"));
    }
}

impl PlaybackHost for Rig {
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
    fn pause_playback(&mut self) {
        self.rec("pause_playback", "()".into());
    }
    fn resume_playback(&mut self) {
        self.rec("resume_playback", "()".into());
    }
    fn stop_playback(&mut self) {
        self.rec("stop_playback", "()".into());
        self.stopped.store(true, Ordering::SeqCst);
    }
    fn pause_play_wait_for_user(&mut self) {
        self.rec("pause_play_wait_for_user", "()".into());
    }
    fn resume_play_wait_for_user(&mut self) {
        self.rec("resume_play_wait_for_user", "()".into());
    }
    fn show_message(&self, text: &str) {
        self.rec("show_message", format!("({text:?})"));
        self.messages.lock().unwrap().push(text.to_string());
    }
    /// `TopMostMessageBox` blocks the worker on a real UI; the mock
    /// records and returns immediately like `show_message`.
    fn show_message_blocking(&self, text: &str) {
        self.show_message(text);
    }
    fn confirm_yes_no(&self, text: &str) -> bool {
        self.rec("confirm_yes_no", format!("({text:?})"));
        self.confirm.load(Ordering::SeqCst)
    }
    fn prompt_string(&self, text: &str, multiline: bool) -> String {
        self.rec(
            "prompt_string",
            format!("({text:?}, multiline={multiline})"),
        );
        self.prompt_string_result.lock().unwrap().clone()
    }
    fn prompt_int(&self, text: &str, default_value: i32) -> i32 {
        self.rec("prompt_int", format!("({text:?}, default={default_value})"));
        self.prompt_int.lock().unwrap().unwrap_or(default_value)
    }
    fn run_on_ui_thread(&self, action: Box<dyn FnOnce() + Send>) {
        self.rec("run_on_ui_thread", "<callback>".into());
        action();
    }
}

// ---------- helpers ----------

fn parse(text: &str) -> Vec<SharedCommand> {
    mcr::parse_commands(text).unwrap()
}

fn fixture_text(name: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURE_DIR}/{name}")).unwrap()
}

struct Fixture {
    engine: PlaybackEngine,
    rig: Rig,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
}

/// `playback_ignore_timeouts` collapses every DELAY to a no-op so the
/// fixtures' real-world 20s pauses don't stall the suite.
fn fast_settings() -> Settings {
    Settings {
        playback_ignore_timeouts: true,
        ..Default::default()
    }
}

fn play_text(settings: Settings, mcr_text: &str, configure: impl FnOnce(&Rig)) -> Fixture {
    let rig = Rig::new();
    configure(&rig);
    let engine = PlaybackEngine::new(Box::new(rig.clone()), Box::new(rig.clone()), settings);
    engine.load_commands(parse(mcr_text));
    let events = Arc::new(Mutex::new(Vec::new()));
    let events2 = events.clone();
    engine.add_event_handler(move |e| events2.lock().unwrap().push(e));
    engine.start();
    Fixture {
        engine,
        rig,
        events,
    }
}

fn play_fixture(name: &str) -> Fixture {
    play_text(fast_settings(), &fixture_text(name), |_| {})
}

fn play_fixture_with(name: &str, configure: impl FnOnce(&Rig)) -> Fixture {
    play_text(fast_settings(), &fixture_text(name), configure)
}

fn finished_count(events: &Arc<Mutex<Vec<PlaybackEvent>>>) -> usize {
    events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, PlaybackEvent::Finished { .. }))
        .count()
}

fn wait_finished(f: &Fixture, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if finished_count(&f.events) == 1 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    finished_count(&f.events) == 1
}

/// Spawn a driver that keeps releasing WAIT FOR USER waits: fires the
/// pending input watch and presses the fixture hotkeys (88=X, 65=A,
/// 19=Pause). Pressing an unregistered hotkey is a no-op, so one driver
/// covers every wait shape. `tick` stays 0, so ONLY input — never a
/// tick timeout — can release the waits.
fn spawn_wait_driver(rig: &Rig, done: &Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    let rig = rig.clone();
    let done = done.clone();
    std::thread::spawn(move || {
        while !done.load(Ordering::SeqCst) {
            for vk in [88, 65, 19] {
                rig.press_hotkey(vk);
            }
            rig.fire_watch();
            std::thread::sleep(Duration::from_millis(20));
        }
    })
}

/// Spawn a driver advancing the mock `tick_count` at ~10x real time so
/// tick-based WAIT FOR timeouts elapse quickly.
fn spawn_tick_driver(rig: &Rig, done: &Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    let rig = rig.clone();
    let done = done.clone();
    std::thread::spawn(move || {
        while !done.load(Ordering::SeqCst) {
            rig.advance_tick(100);
            std::thread::sleep(Duration::from_millis(10));
        }
    })
}

// ---------- recorded / verified samples ----------

/// `18-recorded-sample.mcr` and `19-verify-test.mcr` are both just
/// `DELAY : 20000 / COMMENT : compatibility / DELAY : 20000` — the canonical
/// recorded-macro shape. With `playback_ignore_timeouts` they finish
/// instantly.
#[test]
fn recorded_sample_fixtures_play_to_completion() {
    for name in ["18-recorded-sample.mcr", "19-verify-test.mcr"] {
        let f = play_fixture(name);
        assert!(wait_finished(&f, 5000), "{name} did not finish");
        assert_eq!(finished_count(&f.events), 1, "{name}");
    }
}

// ---------- kitchen sink ----------

/// `17-kitchen-sink.mcr` exercises ~40 command types. Host answers are
/// scripted so every conditional takes its "found/yes" branch:
/// `IF FILE EXISTS : C:\Windows\notepad.exe` is false on non-Windows
/// hosts, which makes the IF's ELSE/ENDIF scan run to the end of the
/// file — C#-faithful — so assertions only cover what BOTH paths share:
/// early input/clipboard/URL calls, `Finished`, and `SHUTDOWN` never
/// being reached (BREAKPOINT stops playback before it on the
/// Windows-like path; the scan skips it on the other).
#[test]
fn kitchen_sink_fixture_plays_to_completion() {
    let f = play_fixture_with("17-kitchen-sink.mcr", |rig| {
        rig.confirm.store(true, Ordering::SeqCst);
        rig.window_exists_result.store(true, Ordering::SeqCst);
        rig.process_exists_result.store(true, Ordering::SeqCst);
    });

    // WAIT FOR USER (: 1 : 60000) needs an input watch to release.
    let done = Arc::new(AtomicBool::new(false));
    let driver = spawn_wait_driver(&f.rig, &done);

    assert!(wait_finished(&f, 15_000), "kitchen sink did not finish");
    done.store(true, Ordering::SeqCst);
    driver.join().unwrap();

    assert_eq!(finished_count(&f.events), 1);
    // Early commands ran before any conditional could divert flow.
    assert!(f.rig.has_call("set_cursor_pos"), "mouse move/click");
    assert!(f.rig.has_call("send_mouse_button"));
    assert!(f.rig.log_contains("send_key", "vk=67"), "Ctrl+C chord");
    assert!(f.rig.has_call("clipboard_set_text"));
    assert!(f.rig.has_call("open_url"));
    assert!(f.rig.has_call("open_file"));
    assert!(f.rig.has_call("show_message"), "MESSAGE BOX ran");
    // SHUTDOWN : 4 is the last line but is unreachable: BREAKPOINT stops
    // playback before it (or the IF FILE EXISTS scan skips it).
    assert!(!f.rig.has_call("shutdown_system"));
}

// ---------- control flow / messages ----------

/// `09-control-flow.mcr`: bounded REPEATs (fixed, prompt->default 1,
/// clipboard, random 0..=50, nested with EXIT LOOP), IF ITERATION,
/// BREAKPOINT then a trailing PAUSE PLAYBACK that must never run.
#[test]
fn control_flow_fixture_plays_to_completion() {
    let f = play_fixture("09-control-flow.mcr");
    assert!(wait_finished(&f, 10_000), "control flow did not finish");
    assert_eq!(finished_count(&f.events), 1);
    // The prompt-sourced REPEAT went through PlaybackHost::prompt_int
    // (Rig returns the default -> 1 iteration).
    assert!(f.rig.has_call("prompt_int"));
    // The clipboard-sourced REPEAT read the clipboard INCREMENT CLIPBOARD
    // filled in earlier iterations.
    assert!(f.rig.call_count("clipboard_get_text") >= 1);
    assert!(f.rig.call_count("show_message") >= 1, "MESSAGE BOX ran");
    // BREAKPOINT precedes PAUSE PLAYBACK: the pause command is skipped.
    assert!(f.rig.has_call("stop_playback"));
    assert!(!f.rig.has_call("pause_playback"));
}

/// `05-messages.mcr`: three MESSAGE BOX + two IF MESSAGE. `confirm`
/// answers Yes (set before start) so both IFs fall through to the next
/// command.
#[test]
fn messages_fixture_plays_to_completion() {
    let f = play_fixture_with("05-messages.mcr", |rig| {
        rig.confirm.store(true, Ordering::SeqCst);
    });
    assert!(wait_finished(&f, 5000), "messages did not finish");
    assert_eq!(finished_count(&f.events), 1);
    assert_eq!(f.rig.call_count("show_message"), 3);
    assert_eq!(f.rig.call_count("confirm_yes_no"), 2);
}

// ---------- screen fixtures ----------

/// Build a `width`x`height` RGB24 capture that is black except for the
/// given `(x0, y0, x1, y1, 0xRRGGBB)` painted rects (x1/y1 exclusive).
fn painted_capture(
    width: i32,
    height: i32,
    rects: &[(i32, i32, i32, i32, u32)],
) -> ScreenCaptureRgb24 {
    let mut rgb24 = vec![0u8; (width * height * 3) as usize];
    for &(x0, y0, x1, y1, color) in rects {
        let (r, g, b) = (
            ((color >> 16) & 0xFF) as u8,
            ((color >> 8) & 0xFF) as u8,
            (color & 0xFF) as u8,
        );
        for y in y0.max(0)..y1.min(height) {
            for x in x0.max(0)..x1.min(width) {
                let i = ((y * width + x) * 3) as usize;
                rgb24[i] = r;
                rgb24[i + 1] = g;
                rgb24[i + 2] = b;
            }
        }
    }
    ScreenCaptureRgb24 {
        width,
        height,
        rgb24,
    }
}

/// `11-pixel-screen.mcr` with a scripted screen: every FIND PIXEL /
/// IF PIXEL FOUND / IF PIXEL COLOR EQUALS takes its TRUE branch (the
/// last one queries off-screen coords and documentedly fails), so all
/// eight commands execute.
#[test]
fn pixel_fixture_screen_commands_match_scripted_capture() {
    // Layout (0xRRGGBB): the blue block covers pixel (100,200) and the
    // IF PIXEL FOUND search rect; red/green blocks satisfy the two
    // FIND PIXELs; everything else stays black for the color-0 find.
    let capture = painted_capture(
        2048,
        1152,
        &[
            (30, 30, 210, 210, 0x0000FF),
            (300, 300, 400, 400, 0xFF0000),
            (250, 150, 350, 250, 0x00FF00),
        ],
    );
    let f = play_fixture_with("11-pixel-screen.mcr", |rig| {
        *rig.screen_size.lock().unwrap() = (2048, 1152);
        *rig.capture.lock().unwrap() = Some(capture);
        *rig.fg_rect.lock().unwrap() = Some(Rect::new(0, 0, 2048, 1152));
    });

    assert!(wait_finished(&f, 10_000), "pixel fixture did not finish");
    assert_eq!(finished_count(&f.events), 1);
    // All three FIND PIXELs matched -> cursor moved to each hit.
    assert_eq!(f.rig.call_count("set_cursor_pos"), 3);
    // IF PIXEL FOUND branches held -> execution reached the
    // IF PIXEL COLOR EQUALS commands, which sample get_pixel_rgb.
    assert!(f.rig.log_contains("get_pixel_rgb", "(100, 200)"));
    assert!(f.rig.call_count("capture_screen_rgb24") >= 3);
}

/// Same fixture with a screen size but NO capture: `find_pixel` reaches
/// `capture_screen_rgb24`, gets `None`, and the first IF PIXEL FOUND is
/// false — its ELSE/ENDIF scan runs off the end of the file. The
/// documented empty-capture failure path, still terminating cleanly.
#[test]
fn pixel_fixture_empty_capture_takes_failure_path() {
    let f = play_fixture_with("11-pixel-screen.mcr", |rig| {
        *rig.screen_size.lock().unwrap() = (100, 100);
    });
    assert!(wait_finished(&f, 10_000), "pixel fixture did not finish");
    assert_eq!(finished_count(&f.events), 1);
    // The capture was attempted and came back empty.
    assert!(f.rig.call_count("capture_screen_rgb24") >= 1);
    // No match -> no cursor moves, and the failed IF skipped the
    // IF PIXEL COLOR EQUALS tail (get_pixel_rgb never reached).
    assert!(!f.rig.has_call("set_cursor_pos"));
    assert!(!f.rig.has_call("get_pixel_rgb"));
}

/// `12-image-screen.mcr` with no capture support: FIND IMAGE / IF IMAGE
/// take the documented not-found path (capture attempted, condition
/// false, the first IF IMAGE's scan skips to end) and playback still
/// finishes.
#[test]
fn image_fixture_empty_capture_takes_failure_path() {
    let f = play_fixture_with("12-image-screen.mcr", |rig| {
        *rig.screen_size.lock().unwrap() = (100, 100);
        *rig.cursor.lock().unwrap() = Some((10, 10));
    });
    assert!(wait_finished(&f, 10_000), "image fixture did not finish");
    assert_eq!(finished_count(&f.events), 1);
    // capture_with_cursor_park ran and the capture came back empty.
    assert!(f.rig.call_count("capture_screen_rgb24") >= 1);
}

/// `13-run-csharp.mcr`: playback doesn't compile C# — each RUN CSHARP
/// surfaces the documented unsupported-execution message (internal notes
/// A1) through the playback host and continues.
#[test]
fn run_csharp_fixture_reports_unsupported() {
    let f = play_fixture("13-run-csharp.mcr");
    assert!(wait_finished(&f, 5000), "run csharp did not finish");
    assert_eq!(finished_count(&f.events), 1);
    assert_eq!(f.rig.call_count("show_message"), 3);
    assert!(f
        .rig
        .messages
        .lock()
        .unwrap()
        .iter()
        .all(|m| m.contains("RUN CSHARP execution is not supported")));
}

// ---------- wait / window fixtures ----------

/// `08-wait-for-user.mcr`: six WAIT FOR USER commands covering the
/// hotkey form (with and without modifiers, incl. 10s/5s tick timeouts
/// that never elapse at tick=0) and the wait-for-anything form (incl.
/// timeout 0 = forever). The driver presses the resume hotkeys and
/// fires the input watches; tick stays 0 so ONLY input releases the
/// waits — deterministic.
#[test]
fn wait_for_user_fixture_releases_on_scripted_input() {
    let f = play_fixture("08-wait-for-user.mcr");
    let done = Arc::new(AtomicBool::new(false));
    let driver = spawn_wait_driver(&f.rig, &done);
    assert!(wait_finished(&f, 15_000), "wait-for-user did not finish");
    done.store(true, Ordering::SeqCst);
    driver.join().unwrap();
    assert_eq!(finished_count(&f.events), 1);
    // Hotkey waits registered their resume chords and unregistered them.
    assert!(f.rig.call_count("try_register_hotkey") >= 3);
    assert!(f.rig.has_call("unregister_hotkey"));
    // Anything-waits armed input watches.
    assert!(f.rig.call_count("watch_any_input") >= 3);
    assert!(f.rig.has_call("pause_play_wait_for_user"));
    assert!(f.rig.has_call("resume_play_wait_for_user"));
}

/// `07-windows-processes.mcr`: the WAIT FOR appear waits pass instantly
/// (`window_exists` scripted true); the `disappear` waits (3s) elapse
/// via the tick driver. `IF WINDOW IN FOCUS` answers true for
/// "Notepad" then false for "Chrome : Canary" (single foreground
/// title), so the second IF's ELSE/ENDIF scan ends the file early —
/// still a clean finish exercising the window/process surface.
#[test]
fn windows_processes_fixture_plays_to_completion() {
    let f = play_fixture_with("07-windows-processes.mcr", |rig| {
        rig.window_exists_result.store(true, Ordering::SeqCst);
        rig.process_exists_result.store(true, Ordering::SeqCst);
        *rig.fg_title.lock().unwrap() = Some("Notepad".to_string());
    });

    let done = Arc::new(AtomicBool::new(false));
    let ticker = spawn_tick_driver(&f.rig, &done);
    assert!(wait_finished(&f, 15_000), "windows fixture did not finish");
    done.store(true, Ordering::SeqCst);
    ticker.join().unwrap();

    assert_eq!(finished_count(&f.events), 1);
    assert!(f.rig.has_call("window_exists"));
    assert!(f.rig.has_call("close_window_by_title"));
    assert!(f.rig.has_call("switch_to_window_by_title"));
    assert!(f.rig.has_call("foreground_window_title"));
}

/// `20-edge-fields.mcr`: all-valid field edge cases. Needs
/// `window_exists` true (two timeout-0 WAIT FORs) and one input watch
/// for the `WAIT FOR USER : x : y : 1 : 0` anything-wait. The first
/// IF PIXEL COLOR EQUALS fails on the empty screen and its scan runs
/// off the end — documented early-exit, still Finished.
#[test]
fn edge_fields_fixture_plays_to_completion() {
    let f = play_fixture_with("20-edge-fields.mcr", |rig| {
        rig.window_exists_result.store(true, Ordering::SeqCst);
    });
    let done = Arc::new(AtomicBool::new(false));
    let driver = spawn_wait_driver(&f.rig, &done);
    assert!(wait_finished(&f, 10_000), "edge fields did not finish");
    done.store(true, Ordering::SeqCst);
    driver.join().unwrap();
    assert_eq!(finished_count(&f.events), 1);
    assert!(f.rig.has_call("watch_any_input"));
    assert!(f.rig.has_call("window_exists"));
    // The Mouse commands before the first IF ran; everything after the
    // failed IF's scan (OPEN FILE, GOTO, tail Keyboard) is skipped.
    assert!(f.rig.has_call("send_mouse_button"));
}

// ---------- simple command fixtures ----------

/// The remaining realistic fixtures are pure input/clipboard/file-URL
/// command streams — every host call is recorded, nothing blocks.
/// `confirm = true` keeps the IF MESSAGE branches on their
/// fall-through path. NOTE: TYPE TEXT/DATE/ENVIRONMENT run the C#
/// clipboard dance with REAL sleeps (~1.7s each, unaffected by
/// `playback_ignore_timeouts`), so fixtures 04/14 need ~15s.
#[test]
fn simple_fixtures_play_to_completion() {
    for name in [
        "01-delays.mcr",
        "02-mouse.mcr",
        "03-keyboard.mcr",
        "04-text-clipboard.mcr",
        "14-escapes.mcr",
        "15-compiled-exe-trailer.mcr",
    ] {
        let f = play_fixture_with(name, |rig| {
            rig.confirm.store(true, Ordering::SeqCst);
        });
        assert!(wait_finished(&f, 60_000), "{name} did not finish");
        assert_eq!(finished_count(&f.events), 1, "{name}");
    }
}

/// `15-compiled-exe-trailer.mcr` parses to exactly the four real
/// commands — the `abortkey=...` trailer line is not a command.
#[test]
fn compiled_exe_trailer_line_is_not_a_command() {
    let cmds = parse(&fixture_text("15-compiled-exe-trailer.mcr"));
    assert_eq!(cmds.len(), 4);
    let names: Vec<String> = cmds
        .iter()
        .map(|c| c.lock().unwrap().command_name().to_string())
        .collect();
    assert_eq!(
        names,
        vec!["DELAY", "MOUSE", "KEYBOARD", "TYPE TEXT"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    );
}

// ---------- non-terminating / malformed ----------

/// `10-labels-goto.mcr` parses cleanly but is non-terminating BY DESIGN:
/// `LABEL : start` / `COMMENT` / `GOTO : start` is an infinite loop.
/// It must never be fed to a completion playback; the engine only ends
/// it via `stop()` (the abort hotkey in real use). This test documents
/// that contract: the worker stays alive until explicitly stopped.
#[test]
fn labels_goto_fixture_loops_until_stopped() {
    let f = play_fixture("10-labels-goto.mcr");
    std::thread::sleep(Duration::from_millis(300));
    assert!(f.engine.worker_alive(), "GOTO loop should still run");
    assert_eq!(finished_count(&f.events), 0);
    f.engine.stop();
    assert!(wait_finished(&f, 5000), "stop did not finish playback");
    assert_eq!(finished_count(&f.events), 1);
}

/// The two malformed fixtures abort the whole-file parse and must
/// never reach `load_commands`: `16-malformed-edge.mcr` fails at line
/// 12 (bare `DELAY` — `array[1]` missing) and `21-edge-errors.mcr` at
/// line 2 (`FIND IMAGE : Qk1G` — valid base64, undecodable image; the
/// C# ctor has no try/catch). Later malformed lines in `16` (bare
/// `LABEL`/`COMMENT`/`GOTO`, bad ints, `C`-prefixed coords) are masked
/// by the earlier abort — covered line-by-line in `mcr_parse.rs`.
#[test]
fn malformed_fixtures_abort_parse_and_must_not_play() {
    for (name, line, line_text) in [
        ("16-malformed-edge.mcr", 12, "DELAY"),
        ("21-edge-errors.mcr", 2, "FIND IMAGE : Qk1G : 0"),
    ] {
        let err = match mcr::parse_commands(&fixture_text(name)) {
            Err(e) => e,
            Ok(_) => panic!("{name} should fail to parse"),
        };
        assert_eq!(err.line, line, "{name}");
        assert_eq!(err.line_text, line_text, "{name}");
    }
}
