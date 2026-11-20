//! Edge-case tests for the `settings.json` store (`settings_store`),
//! complementary to `settings_persistence.rs`: malformed files, `null`
//! values, wrong JSON types per field, unknown-key handling, and the
//! documented C# default table. Every assertion reflects verified actual
//! behavior of `load_settings_from` / `save_settings_to`.
//!
//! Load semantics under test (`settings_store.rs`):
//! - missing/unreadable file -> `Settings::default()`;
//! - parse error OR any field type error -> `Settings::default()` for the
//!   WHOLE file (`serde_json::from_str(...).unwrap_or_default()`), so one
//!   bad field discards every good one — `#[serde(default)]` only covers
//!   absent keys, not wrong-typed ones;
//! - unknown keys are ignored on load and dropped on save (the save path
//!   serializes `Settings`, not the input document).

use std::fs;
use std::path::PathBuf;

use openrecorder_engine::settings::Settings;
use openrecorder_engine::settings_store::{load_settings_from, save_settings_to};
use openrecorder_engine::HotkeyModifiers;

fn temp_file(name: &str) -> PathBuf {
    // Unique dir per test so parallel tests never share files.
    let dir = std::env::temp_dir().join(format!(
        "openrecorder-settings-edge-{}-{}",
        std::process::id(),
        name
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.join("settings.json")
}

fn as_json(s: &Settings) -> serde_json::Value {
    serde_json::to_value(s).unwrap()
}

/// 1) A missing file yields the full default table.
#[test]
fn missing_file_yields_defaults() {
    let path = temp_file("missing");
    // temp_file creates the dir but never writes settings.json.
    assert_eq!(
        as_json(&load_settings_from(&path)),
        as_json(&Settings::default())
    );
}

/// 2) Corrupt JSON — malformed text, binary garbage, and valid JSON whose
/// top level is not an object — all yield defaults (infallible load).
#[test]
fn corrupt_json_yields_defaults() {
    for (name, bytes) in [
        ("malformed", b"{ not json !!!".as_slice()),
        ("binary", b"\x00\x01\x02\xff\xfe".as_slice()),
        ("array", b"[1,2,3]".as_slice()),
        ("string", b"\"just a string\"".as_slice()),
        ("null", b"null".as_slice()),
        ("number", b"42".as_slice()),
    ] {
        let path = temp_file(name);
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            as_json(&load_settings_from(&path)),
            as_json(&Settings::default()),
            "case {name}"
        );
    }
}

/// 3) `"PlaybackSpeed": null` is a type error for `i32`, so the WHOLE
/// document fails to deserialize and every field — including valid ones
/// elsewhere in the same file — falls back to defaults. No panic.
#[test]
fn null_playback_speed_nukes_whole_file_to_defaults() {
    let path = temp_file("null-speed");
    fs::write(
        &path,
        br#"{"PlaybackSpeed":null,"NumberOfPlaybacks":42,"PauseOnMouse":true}"#,
    )
    .unwrap();
    let s = load_settings_from(&path);
    assert_eq!(s.playback_speed, 5);
    assert_eq!(s.number_of_playbacks, 1);
    assert!(!s.pause_on_mouse);
}

/// 4) Wrong types per field are STRICT: serde rejects the document and the
/// load path returns pure defaults — nothing is salvaged per-field.
/// Covers int<-string, bool<-string, bool<-int, int<-bool, and mod<-string.
#[test]
fn wrong_field_types_nuke_whole_file_to_defaults() {
    for (name, key, value) in [
        ("int-from-string", "PlaybackSpeed", r#""fast""#),
        ("int-from-float", "NumberOfPlaybacks", "2.5"),
        ("bool-from-string", "PauseOnMouse", r#""true""#),
        ("bool-from-int", "SpyMode", "1"),
        ("bool-from-null", "HidePlayWnd", "null"),
        ("mod-from-string", "AbortPlayKeyMod", r#""ctrl""#),
        ("mod-from-bool", "RecordKeyMod", "true"),
        ("window-from-string", "WindowTop", r#""100""#),
    ] {
        let path = temp_file(name);
        // A sentinel valid field proves the whole file is discarded, not
        // just the bad field.
        fs::write(
            &path,
            format!(r#"{{"NumberOfPlaybacks":42,"PlaybackSpeed":9,{key}:{value}}}"#),
        )
        .unwrap();
        let s = load_settings_from(&path);
        assert_eq!(
            as_json(&s),
            as_json(&Settings::default()),
            "case {name}: {key}={value}"
        );
    }
}

/// 4b) Conversely, missing fields merge onto defaults one-by-one — only
/// present-and-well-typed keys override (`#[serde(default)]`).
#[test]
fn absent_fields_merge_onto_defaults() {
    let path = temp_file("absent");
    fs::write(&path, br#"{"PlaybackSpeed":9}"#).unwrap();
    let s = load_settings_from(&path);
    assert_eq!(s.playback_speed, 9);
    assert_eq!(s.number_of_playbacks, 1); // absent -> default
    assert_eq!(s.pause_play_key, 0x50);
}

/// 5) Unknown keys are ignored on load and DROPPED on save: the store
/// serializes `Settings`, not the original document.
#[test]
fn unknown_keys_dropped_on_save() {
    let path = temp_file("unknown");
    fs::write(
        &path,
        r#"{"PlaybackSpeed":9,"NumberOfPlaybacks":42,"FutureKey":"ignored","Another":123}"#,
    )
    .unwrap();
    let s = load_settings_from(&path);
    assert_eq!(s.playback_speed, 9);
    assert_eq!(s.number_of_playbacks, 42);

    save_settings_to(&path, &s).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("FutureKey"), "{text}");
    assert!(!text.contains("Another"), "{text}");
    // And the surviving values round-trip.
    let reloaded = load_settings_from(&path);
    assert_eq!(reloaded.playback_speed, 9);
    assert_eq!(reloaded.number_of_playbacks, 42);
}

/// 6) Spot-check the documented C# defaults: playback_speed=5,
/// number_of_playbacks=1, hotkey modifier flags Alt=1 Ctrl=2 Shift=4
/// Win=8 — plus the full default table for completeness.
#[test]
fn defaults_match_documented_csharp_values() {
    let s = Settings::default();

    assert_eq!(s.playback_speed, 5);
    assert_eq!(s.number_of_playbacks, 1);

    assert_eq!(HotkeyModifiers::ALT.0, 1);
    assert_eq!(HotkeyModifiers::CONTROL.0, 2);
    assert_eq!(HotkeyModifiers::SHIFT.0, 4);
    assert_eq!(HotkeyModifiers::WIN.0, 8);
    assert_eq!(HotkeyModifiers::NONE.0, 0);

    // Full 37-field table (settings.rs `Default` impl).
    assert!(!s.pause_on_mouse);
    assert!(!s.block_input_on_playback);
    assert!(!s.dont_restore_mouse_position_after_playback);
    assert!(!s.hide_play_wnd);
    assert!(!s.playback_ignore_timeouts);
    assert!(s.enable_keyboard_recording);
    assert!(s.enable_mouse_recording);
    assert!(s.record_mouse_moves);
    assert!(!s.record_mouse_offsets);
    assert!(!s.record_relative_mouse_coords);
    assert!(!s.invert_mouse_buttons);
    assert!(!s.hide_recording_confirmation);
    assert_eq!(s.abort_play_key, 0x51); // Q
    assert_eq!(s.pause_play_key, 0x50); // P
    assert_eq!(s.record_key, 0x52); // R
    assert_eq!(s.abort_play_key_mod, HotkeyModifiers::CONTROL);
    assert_eq!(s.pause_play_key_mod, HotkeyModifiers::CONTROL);
    assert_eq!(s.record_key_mod, HotkeyModifiers::CONTROL);
    assert_eq!(
        s.step_by_step_play_key_mod,
        HotkeyModifiers::CONTROL | HotkeyModifiers::ALT // Ctrl+Alt = 3
    );
    assert_eq!(s.step_by_step_play_key, 0x79); // F10
    assert_eq!(s.abort_rec_key, 0x51); // Q
    assert_eq!(s.abort_rec_key_mod, HotkeyModifiers::CONTROL);
    assert!(!s.auto_close_shell_open);
    assert!(!s.play_rec_forms_on_the_right);
    assert!(!s.start_maximized);
    assert!(!s.disable_startup_screen);
    assert!(!s.spy_mode);
    assert!(!s.auto_play_shell_open);
    assert!(s.standart_toolbar); // preserved "StandartToolbar" spelling
    assert!(s.insert_toolbar);
    assert!(s.check_for_updates);
    assert_eq!(s.window_top, -1);
    assert_eq!(s.window_left, -1);
    assert_eq!(s.window_width, -1);
    assert_eq!(s.window_height, -1);
}

/// 7) save -> load round-trips EVERY field. All values chosen distinct
/// from defaults; `pause_play_key` avoids 19 so the load-time migration
/// does not fire.
#[test]
fn save_load_round_trip_preserves_every_field() {
    let path = temp_file("roundtrip-all");
    let s = Settings {
        number_of_playbacks: 0, // infinite
        playback_speed: 0,
        pause_on_mouse: true,
        block_input_on_playback: true,
        dont_restore_mouse_position_after_playback: true,
        hide_play_wnd: true,
        playback_ignore_timeouts: true,
        enable_keyboard_recording: false,
        enable_mouse_recording: false,
        record_mouse_moves: false,
        record_mouse_offsets: true,
        record_relative_mouse_coords: true,
        invert_mouse_buttons: true,
        hide_recording_confirmation: true,
        abort_play_key: 0x41,
        pause_play_key: 0x42, // != 19, no migration
        record_key: 0x43,
        abort_play_key_mod: HotkeyModifiers::ALT,
        pause_play_key_mod: HotkeyModifiers::WIN,
        record_key_mod: HotkeyModifiers::SHIFT | HotkeyModifiers::CONTROL,
        step_by_step_play_key_mod: HotkeyModifiers::NONE,
        step_by_step_play_key: 0x11,
        abort_rec_key: 0x12,
        abort_rec_key_mod: HotkeyModifiers::ALT | HotkeyModifiers::SHIFT | HotkeyModifiers::WIN,
        auto_close_shell_open: true,
        play_rec_forms_on_the_right: true,
        start_maximized: true,
        disable_startup_screen: true,
        spy_mode: true,
        auto_play_shell_open: true,
        standart_toolbar: false,
        insert_toolbar: false,
        check_for_updates: false,
        window_top: 10,
        window_left: 20,
        window_width: 800,
        window_height: 600,
    };

    save_settings_to(&path, &s).unwrap();
    let loaded = load_settings_from(&path);
    // serde_json::Value equality covers all 37 persisted fields at once.
    assert_eq!(as_json(&s), as_json(&loaded));
}
