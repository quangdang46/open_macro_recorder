//! Regression tests for the wave-15 playback fixes in `playback.rs`:
//!
//! 1. `worker_done` is set on EVERY worker exit (normal finish, abort,
//!    pause-teardown, panic) in the `worker_main` epilogue — `resume()` /
//!    `start()` must not stall or misread liveness during teardown.
//! 2. `resume()` calls `block_input(true)` BEFORE clearing `is_paused`,
//!    matching the specified `ResumePlayback` order.
//!
//! Harness: `MockHost` records every host call in order (`calls()` /
//! `call_names()` / `calls_named()`), so `block_input` ordering and the
//! input-block lifecycle are directly assertable. The platform side is
//! shared via `Arc<MockHost>` + `PlaybackEngine::new_shared`; the playback
//! side gets its own `MockHost` (its log is not needed — engine state is
//! observed through `PlaybackEvent`s and `PlaybackEngine` getters).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openrecorder_engine::commands::input::{DelayCommand, KeyboardCommand};
use openrecorder_engine::host::PlaybackHost;
use openrecorder_engine::playback::{PlaybackEngine, PlaybackEvent};
use openrecorder_engine::primitives::KeyboardEventType;
use openrecorder_engine::settings::Settings;
use openrecorder_engine::{MockHost, SharedCommand};

// ---------- helpers ----------

fn delay(ms: i32) -> SharedCommand {
    Arc::new(Mutex::new(DelayCommand {
        pause_in_milliseconds: ms,
        randomize: false,
        randomize_milliseconds: 0,
    }))
}

fn key(vk: i32) -> SharedCommand {
    Arc::new(Mutex::new(KeyboardCommand {
        key_code: vk,
        key_event_type: KeyboardEventType::KeyDown,
    }))
}

fn wait_for(mut cond: impl FnMut() -> bool, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

fn finished_count(events: &Arc<Mutex<Vec<PlaybackEvent>>>) -> usize {
    events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, PlaybackEvent::Finished { .. }))
        .count()
}

struct Fixture {
    engine: PlaybackEngine,
    platform: Arc<MockHost>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
}

fn fixture(settings: Settings, commands: Vec<SharedCommand>) -> Fixture {
    let platform = Arc::new(MockHost::new());
    let engine = PlaybackEngine::new_shared(platform.clone(), Box::new(MockHost::new()), settings);
    engine.load_commands(commands);
    let events = Arc::new(Mutex::new(Vec::new()));
    let events2 = events.clone();
    engine.add_event_handler(move |e| events2.lock().unwrap().push(e));
    Fixture {
        engine,
        platform,
        events,
    }
}

/// `block_input` args (`"(block=true)"` / `"(block=false)"`) in call order.
fn block_input_args(host: &MockHost) -> Vec<String> {
    host.calls_named("block_input")
        .iter()
        .map(|c| c.args.clone())
        .collect()
}

/// Count `send_key` calls for `vk` with the given event kind.
fn send_key_count(host: &MockHost, vk: i32, kind: &str) -> usize {
    host.calls_named("send_key")
        .iter()
        .filter(|c| c.args.contains(&format!("vk={vk}")) && c.args.contains(kind))
        .count()
}

// ---------- tests ----------

/// pause -> resume -> pause -> resume in rapid succession: the first
/// resume lands while the specified behaviour worker is still alive inside a DELAY
/// (must NOT spawn a second worker — the live worker observes
/// `is_paused == false` at its next boundary), the second pause lets the
/// worker exit and the second resume respawns exactly one worker. The
/// whole macro must still finish once, with every key injected exactly
/// once (a double-spawn would double the `send_key` stream).
#[test]
fn rapid_pause_resume_cycles_do_not_stall_or_double_play() {
    let s = Settings {
        block_input_on_playback: true,
        ..Default::default()
    };
    let f = fixture(
        s,
        vec![
            delay(2000),
            key(65),
            delay(2000),
            key(66),
            delay(2000),
            key(67),
        ],
    );
    f.engine.start();
    // Land inside DELAY 0 (2s at the default speed coefficient 1.0 — wide
    // enough that worker starvation can't carry the delay past its end
    // before the pause lands).
    std::thread::sleep(Duration::from_millis(80));

    // Cycle 1: pause then resume while the worker is still sleeping in
    // DELAY 0. `worker_done` is false and the worker is alive, so resume
    // must not spawn — the in-flight worker continues after the delay.
    f.engine.pause();
    assert!(f.engine.is_paused());
    f.engine.resume();
    assert!(!f.engine.is_paused());
    assert!(f.engine.worker_alive());

    // Cycle 2: pause again inside the same delay window; the worker exits
    // at the next command boundary (~2s mark). Resume only after the
    // worker is gone so the respawn path is exercised too.
    std::thread::sleep(Duration::from_millis(80));
    f.engine.pause();
    assert!(f.engine.is_paused());
    assert!(wait_for(|| !f.engine.worker_alive(), 8000));
    // Drive the hotkey entry point this time (pause_resume -> resume).
    f.engine.pause_resume();
    assert!(!f.engine.is_paused());

    // No stall: playback runs to completion and emits Finished once.
    // ~4s of delay remain after the respawn — generous CI slack.
    assert!(
        wait_for(|| finished_count(&f.events) == 1, 20000),
        "playback did not finish after pause/resume cycles"
    );
    assert!(f.engine.is_stopped());
    assert!(wait_for(|| !f.engine.worker_alive(), 5000));
    assert_eq!(finished_count(&f.events), 1);

    // Each key injected exactly once — a duplicate worker would replay
    // the already-run prefix (DELAY 0 was consumed before cycle 2's pause,
    // so curr resumes at command 1).
    for vk in [65, 66, 67] {
        assert_eq!(
            send_key_count(&f.platform, vk, "KeyDown"),
            1,
            "vk {vk} KeyDown count"
        );
    }
    // Input-block lifecycle: start(T), pause1(F), resume1(T), pause2(F),
    // resume2(T), finish(F) — in that exact order.
    assert_eq!(
        block_input_args(&f.platform),
        vec![
            "(block=true)".to_string(),
            "(block=false)".to_string(),
            "(block=true)".to_string(),
            "(block=false)".to_string(),
            "(block=true)".to_string(),
            "(block=false)".to_string(),
        ]
    );
}

/// `ResumePlayback` order: `BlockInput(true)` runs BEFORE `_bPause =
/// false` and the worker spawn. Observable proxy in the MockHost log:
/// resume's `block_input(true)` is recorded synchronously before
/// `resume()` returns, and it precedes both the first injected key of the
/// resumed run and the final `block_input(false)` from `finish()`.
#[test]
fn resume_reblocks_input_before_unpausing() {
    let s = Settings {
        block_input_on_playback: true,
        ..Default::default()
    };
    let f = fixture(s, vec![delay(2000), key(65), key(66)]);
    f.engine.start();
    std::thread::sleep(Duration::from_millis(100));

    f.engine.pause();
    assert!(f.engine.is_paused());
    f.engine.resume();
    // resume() is synchronous through the re-block: by the time it
    // returns, block_input(true) is already in the host log — i.e. input
    // was re-blocked before `is_paused` was cleared and before any new
    // worker could be spawned.
    assert_eq!(block_input_args(&f.platform).len(), 3);
    assert_eq!(block_input_args(&f.platform)[2], "(block=true)".to_string());

    // The worker is still inside the 2s DELAY (pause/resume landed at
    // ~100ms), observes is_paused == false, and continues — no respawn.
    assert!(wait_for(|| finished_count(&f.events) == 1, 8000));

    let calls = f.platform.calls();
    // Indices of the four block_input calls: start, pause, resume, finish.
    let block_positions: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name == "block_input")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(block_positions.len(), 4);
    let first_key = calls
        .iter()
        .position(|c| c.name == "send_key")
        .expect("expected injected keys after resume");
    // Resume's re-block (3rd block_input) precedes the first key the
    // resumed playback injects.
    assert!(
        block_positions[2] < first_key,
        "resume block_input must precede first send_key: {calls:?}"
    );
    // ...and the final unblock (finish) comes after playback ended.
    assert!(first_key < *block_positions.last().unwrap());
    assert_eq!(
        block_input_args(&f.platform),
        vec![
            "(block=true)".to_string(),
            "(block=false)".to_string(),
            "(block=true)".to_string(),
            "(block=false)".to_string(),
        ]
    );
}

/// `stop()` landing while a paused worker is still alive (inside its
/// in-flight DELAY — the pause flag is only checked at command
/// boundaries) must still finish cleanly: the worker observes `is_stopped`
/// via the playback proxy, runs `finish()` itself, and `Finished` fires
/// exactly once (stop() did not inline-finish because the worker was
/// alive and `worker_done` was still false).
#[test]
fn stop_during_pause_teardown_window_finishes_once() {
    let s = Settings {
        block_input_on_playback: true,
        ..Default::default()
    };
    let f = fixture(s, vec![delay(2000), key(65)]);
    f.engine.start();
    std::thread::sleep(Duration::from_millis(60));

    f.engine.pause();
    assert!(f.engine.is_paused());
    // Worker is still sleeping in DELAY 0 — this is the pause-teardown
    // window: is_paused is set but the worker hasn't reached a boundary.
    f.engine.stop();
    assert!(f.engine.is_stopped());

    assert!(
        wait_for(|| finished_count(&f.events) == 1, 5000),
        "stop() during pause teardown did not emit Finished"
    );
    assert!(wait_for(|| !f.engine.worker_alive(), 5000));
    assert_eq!(finished_count(&f.events), 1);
    // The command after the delay never ran.
    assert_eq!(send_key_count(&f.platform, 65, "KeyDown"), 0);
    // Input was released (pause's unblock plus stop/finish cleanup).
    assert!(block_input_args(&f.platform)
        .iter()
        .any(|a| a == "(block=false)"));
}

/// Companion case: the paused worker has ALREADY exited (`worker_done`
/// set, thread possibly still tearing down) when `stop()` runs — stop()
/// must run `finish()` inline so `Finished` still fires exactly once, and
/// a later `resume()` must not resurrect playback.
#[test]
fn stop_after_paused_worker_exited_finishes_once() {
    let s = Settings {
        block_input_on_playback: true,
        ..Default::default()
    };
    let f = fixture(s, vec![delay(2000), key(65)]);
    f.engine.start();
    std::thread::sleep(Duration::from_millis(50));

    f.engine.pause();
    // Wait for the worker to observe the pause and exit (the in-flight
    // DELAY completes first — pause_execution only checks is_stopped).
    assert!(wait_for(|| !f.engine.worker_alive(), 8000));
    assert!(f.engine.is_paused());

    f.engine.stop();
    assert!(f.engine.is_stopped());
    // stop() sees worker_done / dead worker -> finish() inline, on this
    // thread — Finished is already observable without waiting.
    assert_eq!(finished_count(&f.events), 1);
    assert_eq!(send_key_count(&f.platform, 65, "KeyDown"), 0);

    // resume() on a stopped engine is a no-op — no second Finished, no
    // respawned worker. Give a wrongly-respawned worker a window to run,
    // then positively confirm the settled state: still exactly one
    // Finished and no live worker.
    f.engine.resume();
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        wait_for(
            || finished_count(&f.events) == 1 && !f.engine.worker_alive(),
            3000
        ),
        "resume() on a stopped engine must not respawn playback"
    );
    assert_eq!(finished_count(&f.events), 1);
    assert!(!f.engine.worker_alive());
}

/// PlaybackHost wrapper that panics inside `run_on_ui_thread` on the
/// worker's FIRST loop iteration. `run_on_ui_thread` is called once by
/// `start()` on the calling thread (call #1 — must not panic) and once per
/// outer worker iteration (call #2 — the panic escapes
/// `worker_main_inner` into `worker_main`'s outer `catch_unwind`, the only
/// path that exercises `worker_done` on a panic exit).
struct PanicPlayback {
    inner: MockHost,
    ui_calls: Arc<AtomicUsize>,
}

impl PlaybackHost for PanicPlayback {
    fn is_stopped(&self) -> bool {
        self.inner.is_stopped()
    }
    fn pause_playback(&mut self) {
        self.inner.pause_playback();
    }
    fn resume_playback(&mut self) {
        self.inner.resume_playback();
    }
    fn stop_playback(&mut self) {
        self.inner.stop_playback();
    }
    fn pause_play_wait_for_user(&mut self) {
        self.inner.pause_play_wait_for_user();
    }
    fn resume_play_wait_for_user(&mut self) {
        self.inner.resume_play_wait_for_user();
    }
    fn show_message(&self, text: &str) {
        self.inner.show_message(text);
    }
    fn run_on_ui_thread(&self, action: Box<dyn FnOnce() + Send>) {
        if self.ui_calls.fetch_add(1, Ordering::SeqCst) == 1 {
            panic!("injected worker panic");
        }
        self.inner.run_on_ui_thread(action);
    }
}

/// A worker panic must still set `worker_done` (worker_main epilogue) and
/// run `finish()` — `Finished` fires exactly once, the engine reports
/// stopped, and a `start()` issued while the panicked worker is still
/// inside `finish()` (the Finished event handler below sleeps to hold
/// that window open) must NOT be vetoed by a stale "worker alive" read.
#[test]
fn worker_panic_sets_worker_done_and_finish_still_runs() {
    let platform = Arc::new(MockHost::new());
    let ui_calls = Arc::new(AtomicUsize::new(0));
    let engine = PlaybackEngine::new_shared(
        platform.clone(),
        Box::new(PanicPlayback {
            inner: MockHost::new(),
            ui_calls: ui_calls.clone(),
        }),
        Settings::default(),
    );
    engine.load_commands(vec![key(65)]);
    let events = Arc::new(Mutex::new(Vec::new()));
    let events2 = events.clone();
    // Sleep inside the Finished handler: the panicked worker is still
    // unwinding `finish()` (thread not yet `is_finished`) while the test
    // thread reacts to the event — exactly the teardown window where a
    // missing `worker_done` would make `start()` veto the respawn.
    engine.add_event_handler(move |e| {
        if matches!(e, PlaybackEvent::Finished { .. }) {
            std::thread::sleep(Duration::from_millis(300));
        }
        events2.lock().unwrap().push(e);
    });

    engine.start();
    assert!(
        wait_for(|| finished_count(&events) == 1, 5000),
        "panicked worker did not emit Finished"
    );
    assert!(engine.is_stopped());
    // The panic hit before the first command — the only send_key calls
    // are finish()'s modifier KeyUps, never the macro's KeyDown.
    assert_eq!(send_key_count(&platform, 65, "KeyDown"), 0);

    // Restart while the old worker may still be inside finish():
    // worker_done must read true so start() spawns a fresh worker
    // instead of stalling. The second run's run_on_ui_thread calls
    // (#3 start, #4 worker) don't panic, so playback completes.
    engine.start();
    assert!(
        wait_for(|| finished_count(&events) == 2, 8000),
        "start() after worker panic stalled — worker_done not set on panic exit"
    );
    assert!(wait_for(|| !engine.worker_alive(), 5000));
    assert_eq!(send_key_count(&platform, 65, "KeyDown"), 1);
}
