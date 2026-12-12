//! Integration tests: compiled-EXE trailer edge cases — raw-CRLF bool
//! compares, lenient-vs-skipping key handling, missing/unknown keys,
//! key order, trailer-line extraction, and `apply_compiled_exe_trailer`
//! isolation from unrelated settings. Complements the unit tests in
//! `mcr_write.rs` by driving the public API the way `MacroRunner/
//! the specification` does: `split('\n')` lines with NO trim, so a `\r` left by
//! a `\r\n` payload survives into the `Substring == "1"` bool compares.

use openrecorder_engine::{
    apply_compiled_exe_trailer, compiled_exe_trailer_line, extract_compiled_exe_trailer,
    parse_compiled_exe_trailer, CompiledExeSettings, HotkeyModifiers, Settings,
};

// ---------- (1) raw CRLF: bool keys must NOT trim ----------

#[test]
fn trailer_line_ending_cr_makes_bool_false() {
    // The realistic case: payload split on '\n' leaves a single trailing
    // '\r' on the LAST ';'-segment of the trailer line.
    let line = "abortkey=1;abortkeymod=2;pausekey=80;pausekeymod=2;hideplaybox=0;blockinput=1\r";
    let s = parse_compiled_exe_trailer(line).unwrap();
    assert!(!s.hide_play_wnd); // "0" != "1"
                               // blockinput is the last segment: value is "1\r" -> Substring=="1" false.
    assert!(!s.block_input_on_playback);

    // Same for hideplaybox when it carries the '\r' (not last key).
    let s = parse_compiled_exe_trailer("abortkey=1;hideplaybox=1\r;blockinput=1").unwrap();
    assert!(!s.hide_play_wnd); // "1\r" != "1"
    assert!(s.block_input_on_playback); // "1" == "1"

    // Numeric keys tolerate the '\r' via int.TryParse whitespace rules.
    let s = parse_compiled_exe_trailer("abortkey=65\r;pausekey=80").unwrap();
    assert_eq!(s.abort_play_key, 65);
    assert_eq!(s.pause_play_key, 80);
}

#[test]
fn apply_trailer_crlf_bool_assigns_false_over_true() {
    let mut settings = Settings::default();
    settings.hide_play_wnd = true;
    settings.block_input_on_playback = true;
    apply_compiled_exe_trailer(&mut settings, "abortkey=1;hideplaybox=1\r;blockinput=1\r");
    // "1\r" != "1" — assigns false, does not skip.
    assert!(!settings.hide_play_wnd);
    assert!(!settings.block_input_on_playback);
}

#[test]
fn extract_trailer_preserves_cr_in_parsed_settings() {
    // A CRLF-terminated payload: the trailer line keeps its '\r' through
    // split('\n') -> parse; the '\r' lands on the last ';'-segment only.
    let payload = "DELAY : 5\nabortkey=1;hideplaybox=1;blockinput=1\r\n";
    let (text, settings) = extract_compiled_exe_trailer(payload);
    assert_eq!(text, "DELAY : 5\n");
    let s = settings.unwrap();
    // Only the LAST ';'-segment carries the '\r' — hideplaybox=1 is
    // mid-line so it still compares true; blockinput=1\r is false.
    assert!(s.hide_play_wnd);
    assert!(!s.block_input_on_playback);
}

// ---------- (2) non-numeric bool values assign false ----------

#[test]
fn trailer_bool_keys_assign_false_on_non_numeric() {
    // `Substring == "1"` has no int.TryParse gate: "abc" still ASSIGNS
    // false. Proven on parse via a duplicate key (last wins): "1" then
    // "abc" must end false, which a skip would leave true.
    let s = parse_compiled_exe_trailer("abortkey=1;hideplaybox=1;hideplaybox=abc").unwrap();
    assert!(!s.hide_play_wnd);
    let s = parse_compiled_exe_trailer("abortkey=1;blockinput=1;blockinput=xyz").unwrap();
    assert!(!s.block_input_on_playback);

    // Directly: non-numeric is simply != "1".
    let s = parse_compiled_exe_trailer("abortkey=1;hideplaybox=abc;blockinput=xyz").unwrap();
    assert!(!s.hide_play_wnd);
    assert!(!s.block_input_on_playback);
}

#[test]
fn apply_bool_keys_assign_false_on_non_numeric() {
    let mut settings = Settings::default();
    settings.hide_play_wnd = true;
    settings.block_input_on_playback = true;
    apply_compiled_exe_trailer(&mut settings, "abortkey=1;hideplaybox=abc;blockinput=xyz");
    // Assigned false — NOT skipped (a skip would leave them true).
    assert!(!settings.hide_play_wnd);
    assert!(!settings.block_input_on_playback);
}

// ---------- (3) non-numeric NUMERIC keys keep skip behavior ----------

#[test]
fn trailer_numeric_keys_skip_on_non_numeric() {
    // int.TryParse fails -> `continue`, the field keeps its prior value.
    let s = parse_compiled_exe_trailer("abortkey=abc;pausekey=xx;abortkeymod=;pausekeymod=2.5")
        .unwrap();
    let d = CompiledExeSettings::default();
    assert_eq!(s.abort_play_key, d.abort_play_key);
    assert_eq!(s.pause_play_key, d.pause_play_key);
    assert_eq!(s.abort_play_key_mod, d.abort_play_key_mod);
    // "2.5" fails int.TryParse too — skipped, not truncated to 2.
    assert_eq!(s.pause_play_key_mod, d.pause_play_key_mod);
}

#[test]
fn apply_numeric_keys_skip_on_non_numeric() {
    let mut settings = Settings::default();
    settings.abort_play_key = 77;
    settings.pause_play_key = 66;
    settings.abort_play_key_mod = HotkeyModifiers(8);
    settings.pause_play_key_mod = HotkeyModifiers(4);
    apply_compiled_exe_trailer(
        &mut settings,
        "abortkey=abc;pausekey=xx;abortkeymod=;pausekeymod=zzz",
    );
    assert_eq!(settings.abort_play_key, 77);
    assert_eq!(settings.pause_play_key, 66);
    assert_eq!(settings.abort_play_key_mod, HotkeyModifiers(8));
    assert_eq!(settings.pause_play_key_mod, HotkeyModifiers(4));
}

// ---------- (4) missing keys leave settings untouched ----------

#[test]
fn trailer_missing_keys_keep_existing_settings() {
    // apply_ contract: only keys present in the line are overwritten.
    let mut settings = Settings::default();
    settings.abort_play_key = 90;
    settings.pause_play_key = 80;
    settings.hide_play_wnd = true;
    settings.block_input_on_playback = true;
    apply_compiled_exe_trailer(&mut settings, "abortkey=65");
    assert_eq!(settings.abort_play_key, 65);
    assert_eq!(settings.pause_play_key, 80);
    assert!(settings.hide_play_wnd);
    assert!(settings.block_input_on_playback);

    // parse_ contract: missing keys keep CompiledExeSettings::default.
    let s = parse_compiled_exe_trailer("abortkey=65").unwrap();
    let d = CompiledExeSettings::default();
    assert_eq!(s.abort_play_key, 65);
    assert_eq!(s.pause_play_key, d.pause_play_key);
    assert_eq!(s.pause_play_key_mod, d.pause_play_key_mod);
    assert_eq!(s.hide_play_wnd, d.hide_play_wnd);
    assert_eq!(s.block_input_on_playback, d.block_input_on_playback);
}

// ---------- (5) extra/unknown keys ignored ----------

#[test]
fn trailer_unknown_keys_and_segments_ignored() {
    let s = parse_compiled_exe_trailer(
        "abortkey=65;bogus=1;extra=;also-unknown;pausekey=81=90;hideplaybox=1",
    )
    .unwrap();
    assert_eq!(s.abort_play_key, 65);
    // "81=90" fails int.TryParse (Split('=',2) keeps the '=' in the
    // value) -> skipped, default 80 kept.
    assert_eq!(
        s.pause_play_key,
        CompiledExeSettings::default().pause_play_key
    );
    assert!(s.hide_play_wnd);
}

#[test]
fn apply_unknown_keys_ignored() {
    let mut settings = Settings::default();
    settings.abort_play_key = 77;
    apply_compiled_exe_trailer(&mut settings, "abortkey=65;bogus=99;playbackspeed=0");
    assert_eq!(settings.abort_play_key, 65);
    // "playbackspeed" is not a trailer key — nothing else moves.
    assert_eq!(settings.playback_speed, Settings::default().playback_speed);
}

// ---------- (6) key order permutations ----------

#[test]
fn trailer_key_order_after_first_key_does_not_matter() {
    // The `starts_with("abortkey=")` gate is positional — abortkey must
    // lead the line (the writer always emits it first), but the
    // remaining keys may appear in any order.
    let canonical = parse_compiled_exe_trailer(
        "abortkey=81;abortkeymod=2;pausekey=80;pausekeymod=2;hideplaybox=0;blockinput=1",
    )
    .unwrap();
    let permuted = parse_compiled_exe_trailer(
        "abortkey=81;blockinput=1;pausekeymod=2;hideplaybox=0;pausekey=80;abortkeymod=2",
    )
    .unwrap();
    assert_eq!(canonical, permuted);

    // A line whose FIRST key is not abortkey= is not a trailer at all.
    assert_eq!(
        parse_compiled_exe_trailer(
            "blockinput=1;hideplaybox=0;pausekeymod=2;pausekey=80;abortkeymod=2;abortkey=81"
        ),
        None
    );
    assert_eq!(parse_compiled_exe_trailer("pausekey=80;abortkey=81"), None);
}

// ---------- (7) compiled_exe_trailer_line / extract extraction ----------

#[test]
fn trailer_line_picks_last_abortkey_line() {
    // 'abortkey=' inside command text earlier in the payload loses to
    // the real trailer — rfind takes the LAST matching line.
    let payload = "DELAY : 1\nabortkey=99;hideplaybox=1\nDELAY : 2\nabortkey=81;blockinput=1";
    assert_eq!(
        compiled_exe_trailer_line(payload).as_deref(),
        Some("abortkey=81;blockinput=1")
    );

    // extract consumes EVERY abortkey= line as settings; the last wins
    // wholesale and none of them remain in the macro text.
    let (text, settings) = extract_compiled_exe_trailer(payload);
    assert_eq!(text, "DELAY : 1\nDELAY : 2");
    let s = settings.unwrap();
    assert_eq!(s.abort_play_key, 81);
    assert!(s.block_input_on_playback);
    // The earlier fake trailer's values are discarded entirely.
    assert!(!s.hide_play_wnd);
}

#[test]
fn trailer_line_returns_raw_line_including_cr() {
    let payload = "DELAY : 1\nabortkey=1;blockinput=1\r\n";
    assert_eq!(
        compiled_exe_trailer_line(payload).as_deref(),
        Some("abortkey=1;blockinput=1\r")
    );
    // No abortkey= line -> None.
    assert_eq!(compiled_exe_trailer_line("DELAY : 1\nENDIF\n"), None);
    // Gate is starts_with on the raw line: leading space disqualifies.
    assert_eq!(compiled_exe_trailer_line(" abortkey=1"), None);
}

// ---------- (8) apply_ leaves unrelated settings untouched ----------

#[test]
fn apply_trailer_does_not_touch_unrelated_settings() {
    let mut settings = Settings {
        playback_speed: 9,
        number_of_playbacks: 3,
        record_key: 0x52,
        spy_mode: true,
        window_top: 42,
        ..Default::default()
    };
    let before = settings.clone();
    apply_compiled_exe_trailer(
        &mut settings,
        "abortkey=81;abortkeymod=2;pausekey=80;pausekeymod=2;hideplaybox=1;blockinput=1",
    );
    // Trailer fields applied.
    assert_eq!(settings.abort_play_key, 81);
    assert_eq!(settings.abort_play_key_mod, HotkeyModifiers(2));
    assert_eq!(settings.pause_play_key, 80);
    assert_eq!(settings.pause_play_key_mod, HotkeyModifiers(2));
    assert!(settings.hide_play_wnd);
    assert!(settings.block_input_on_playback);
    // Everything else identical.
    assert_eq!(settings.playback_speed, before.playback_speed);
    assert_eq!(settings.number_of_playbacks, before.number_of_playbacks);
    assert_eq!(settings.record_key, before.record_key);
    assert_eq!(settings.spy_mode, before.spy_mode);
    assert_eq!(settings.window_top, before.window_top);
}
