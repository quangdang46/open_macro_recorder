//! Integration test: an EMPTY command collection still runs the specified
//! outer playback-count loop — `worker_main_inner`'s `cmd_len == 0`
//! branch emits one `IterationChanged` per pass for a finite
//! `NumberOfPlaybacks`, then `Finished`. Regression coverage for the
//! degenerate-finish path (the in-crate unit test
//! `empty_command_list_runs_degenerate_finish` only checks the finish,
//! not the per-iteration events).
//!
//! Harness: the public `MockHost` (implements both `PlatformHost` and
//! `PlaybackHost`) via `PlaybackEngine::new_shared`, same pattern as
//! `playback_resume.rs`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openrecorder_engine::backends::MockHost;
use openrecorder_engine::collection::MacroCommandsCollection;
use openrecorder_engine::playback::{PlaybackEngine, PlaybackEvent};
use openrecorder_engine::settings::Settings;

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

/// `number_of_playbacks = 3` + zero commands -> exactly three
/// `IterationChanged { iteration: 1..=3, total_playbacks: 3 }` events,
/// then one `Finished`. Mirrors the specified `lblPlayCount` updates the empty
/// `ProcessCommandChain` outer loop still performs.
#[test]
fn empty_collection_emits_iteration_changed_per_playback() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let events2 = events.clone();
    let engine = PlaybackEngine::new_shared(
        Arc::new(MockHost::new()),
        Box::new(MockHost::new()),
        Settings {
            number_of_playbacks: 3,
            ..Default::default()
        },
    );
    // A genuinely empty collection (not `load_commands(vec![])` — this
    // exercises the collection-level load path too).
    let collection = MacroCommandsCollection::new();
    assert!(collection.is_empty());
    engine.load_collection(&collection);
    engine.add_event_handler(move |e| events2.lock().unwrap().push(e));
    engine.start();

    assert!(wait_for(
        || engine.is_stopped() && !engine.worker_alive(),
        5000
    ));

    let events = events.lock().unwrap();
    let iterations: Vec<(usize, i32)> = events
        .iter()
        .filter_map(|e| match e {
            PlaybackEvent::IterationChanged {
                iteration,
                total_playbacks,
            } => Some((*iteration, *total_playbacks)),
            _ => None,
        })
        .collect();
    assert_eq!(
        iterations,
        vec![(1, 3), (2, 3), (3, 3)],
        "empty collection must emit one IterationChanged per playback pass"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, PlaybackEvent::Finished { .. }))
            .count(),
        1
    );
    // `last_cmd_played` reports 0 for an empty list (C#
    // `PlaybackFinished(0)`).
    assert!(matches!(
        events
            .iter()
            .find(|e| matches!(e, PlaybackEvent::Finished { .. })),
        Some(PlaybackEvent::Finished { last_cmd_played: 0 })
    ));
    // `Finished` is the terminal event — nothing may be emitted after it.
    assert!(
        matches!(events.last(), Some(PlaybackEvent::Finished { .. })),
        "Finished must be the last event, got {events:?}"
    );
    assert_eq!(engine.playback_count(), 3);
}

/// `number_of_playbacks = 1` (the default) on an empty collection emits
/// exactly ONE `IterationChanged` — the loop bound is `count < N`, not
/// "skip when empty".
#[test]
fn empty_collection_single_playback_emits_one_iteration() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let events2 = events.clone();
    let engine = PlaybackEngine::new_shared(
        Arc::new(MockHost::new()),
        Box::new(MockHost::new()),
        Settings::default(),
    );
    engine.load_collection(&MacroCommandsCollection::new());
    engine.add_event_handler(move |e| events2.lock().unwrap().push(e));
    engine.start();

    assert!(wait_for(
        || engine.is_stopped() && !engine.worker_alive(),
        5000
    ));
    let events = events.lock().unwrap();
    let iterations = events
        .iter()
        .filter(|e| matches!(e, PlaybackEvent::IterationChanged { .. }))
        .count();
    assert_eq!(iterations, 1);
    // One playback pass -> exactly one Finished, and it reports
    // `last_cmd_played: 0` for the empty list (`PlaybackFinished(0)`).
    let finished: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, PlaybackEvent::Finished { .. }))
        .collect();
    assert_eq!(
        finished.len(),
        1,
        "expected exactly one Finished, got {events:?}"
    );
    assert!(matches!(
        finished[0],
        PlaybackEvent::Finished { last_cmd_played: 0 }
    ));
    assert!(
        matches!(events.last(), Some(PlaybackEvent::Finished { .. })),
        "Finished must be the last event, got {events:?}"
    );
    assert_eq!(engine.playback_count(), 1);
}
