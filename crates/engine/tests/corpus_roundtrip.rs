//! Integration tests: the whole `.mcr` fixture corpus
//! (`tests/fixtures/mcr/*.mcr`, see `MANIFEST.md`) round-trips through the
//! serializer — `parse -> serialize -> re-parse` preserves every command's
//! `(command_name, describe, to_line)` signature, and serialization reaches
//! a fixpoint. Intentional, documented normalizations (delay-prefix folding,
//! the compiled-EXE trailer, lossy `to_line`s) are asserted per fixture
//! below rather than duplicated from `mcr_write`'s unit tests.

use openrecorder_engine::command::SharedCommand;
use openrecorder_engine::mcr::{self, ParseError};
use openrecorder_engine::mcr_write::{
    serialize_commands, serialize_commands_with_delay_prefixes,
};

const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/mcr");

/// `(command_name, describe, to_line)` per command — the observable
/// identity of a parsed command list.
fn signature(cmds: &[SharedCommand]) -> Vec<(String, Vec<String>, String)> {
    cmds.iter()
        .map(|c| {
            let c = c.lock().unwrap();
            (
                c.command_name().to_string(),
                c.describe(),
                c.to_line(),
            )
        })
        .collect()
}

fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(FIXTURE_DIR)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".mcr"))
        .collect();
    names.sort();
    names
}

fn parse_fixture(name: &str) -> Vec<SharedCommand> {
    let text = std::fs::read_to_string(format!("{FIXTURE_DIR}/{name}")).unwrap();
    mcr::parse_commands(&text).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Every valid fixture: parse -> serialize (both variants) -> re-parse
/// yields the identical command signature, and each serializer output is
/// a fixpoint (`serialize(parse(serialize(x))) == serialize(x)`).
#[test]
fn every_fixture_round_trips_through_both_serializers() {
    openrecorder_engine::register_command_parsers();
    let mut checked = 0;
    for name in fixture_names() {
        if name == "16-malformed-edge.mcr" {
            continue; // covered by malformed_edge_fixture_aborts_at_line_12
        }
        let cmds = parse_fixture(&name);
        assert!(!cmds.is_empty(), "{name} produced no commands");

        for (variant, serialized) in [
            ("plain", serialize_commands(&cmds)),
            (
                "delay-prefix",
                serialize_commands_with_delay_prefixes(&cmds),
            ),
        ] {
            let reparsed = mcr::parse_commands(&serialized)
                .unwrap_or_else(|e| panic!("{name} ({variant}) re-parse failed: {e}\n{serialized}"));
            assert_eq!(
                signature(&cmds),
                signature(&reparsed),
                "{name} ({variant}) round-trip changed commands\n{serialized}"
            );
            // Fixpoint: serializing the re-parsed list reproduces the same text.
            let reserialized = match variant {
                "plain" => serialize_commands(&reparsed),
                _ => serialize_commands_with_delay_prefixes(&reparsed),
            };
            assert_eq!(
                serialized, reserialized,
                "{name} ({variant}) serialization is not a fixpoint"
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 18, "expected 18 valid fixtures");
}

/// `16-malformed-edge.mcr` aborts the whole-file parse at the first bad
/// line (bare `DELAY`, line 12) — `ReadCommandsFromFile` throws rather
/// than skipping, unlike unknown commands which yield nothing.
#[test]
fn malformed_edge_fixture_aborts_at_line_12() {
    openrecorder_engine::register_command_parsers();
    let text = std::fs::read_to_string(format!("{FIXTURE_DIR}/16-malformed-edge.mcr")).unwrap();
    match mcr::parse_commands(&text) {
        Err(ParseError { line, line_text, .. }) => {
            assert_eq!(line, 12);
            assert_eq!(line_text, "DELAY");
        }
        Ok(cmds) => panic!("expected ParseError, got {} commands", cmds.len()),
    }
}

/// Documented intentional normalizations — cases where the serialized
/// text deliberately differs from the source while staying parse-equivalent
/// (see `MANIFEST.md` and `mcr_write` module docs).
#[test]
fn documented_serialization_normalizations() {
    openrecorder_engine::register_command_parsers();

    // `01-delays.mcr`: `"<int> : "` prefixes and `"500 : DELAY"` are source
    // sugar. Plain serialization emits canonical `DELAY : <ms>` lines; the
    // delay-prefix variant folds a delay into the next command's prefix.
    // `0 : DELAY` / `-5 : DELAY` produced no commands at all, and the
    // `100 : NOT A REAL COMMAND` quirk yields a lone `DelayCommand(100)`.
    let cmds = parse_fixture("01-delays.mcr");
    assert_eq!(cmds.len(), 11);
    let plain = serialize_commands(&cmds);
    assert!(plain.contains("DELAY : 500\n"), "{plain}");
    assert!(plain.contains("DELAY : 250 : 1 : 100\n"), "{plain}");
    // No folded prefixes survive in the plain form.
    assert!(!plain.lines().any(|l| l.starts_with("100 : ")), "{plain}");
    let prefixed = serialize_commands_with_delay_prefixes(&cmds);
    assert!(prefixed.contains("250 : Keyboard : Enter : KeyPress\n"), "{prefixed}");
    assert!(prefixed.contains("500 : DELAY : 0\n"), "{prefixed}");

    // `10-labels-goto.mcr`: `LABEL`/`COMMENT` are StartsWith+Substring
    // prefix matches — the boundary characters are eaten — while
    // `GOTO :no_space...` lacks the `" : "` separator and parses to nothing.
    // `LABEL :no_space...` (space before the colon) -> Substring(8) lands
    // on 'o' -> label `o_space_after_keyword`; `COMMENT:no_space...` ->
    // Substring(10) lands on '_' -> comment text `_space_after_keyword`.
    // `GOTO :no_space...` has no `" : "` separator and parses to nothing.
    let cmds = parse_fixture("10-labels-goto.mcr");
    let labels: Vec<String> = cmds
        .iter()
        .filter_map(|c| {
            let c = c.lock().unwrap();
            c.label_name().map(str::to_string)
        })
        .collect();
    assert_eq!(
        labels,
        vec![
            "start".to_string(),
            "loop_begin".to_string(),
            "done".to_string(),
            "o_space_after_keyword".to_string()
        ]
    );
    let comments: Vec<String> = cmds
        .iter()
        .filter(|c| c.lock().unwrap().command_name() == "COMMENT")
        .map(|c| c.lock().unwrap().describe()[1].clone())
        .collect();
    assert!(comments.contains(&"_space_after_keyword".to_string()), "{comments:?}");
    // Only the three well-formed GOTO lines survived.
    let gotos: Vec<String> = cmds
        .iter()
        .filter(|c| c.lock().unwrap().command_name() == "GOTO")
        .map(|c| c.lock().unwrap().describe()[1].clone())
        .collect();
    assert_eq!(
        gotos,
        vec!["start".to_string(), "done".to_string(), "loop_begin".to_string()]
    );

    // `15-compiled-exe-trailer.mcr`: the `abortkey=…` trailer parses to
    // null and is never re-emitted by the command serializer.
    let cmds = parse_fixture("15-compiled-exe-trailer.mcr");
    assert_eq!(cmds.len(), 4);
    let plain = serialize_commands(&cmds);
    assert_eq!(plain.lines().count(), 4);
    assert!(!plain.contains("abortkey"), "{plain}");

    // `14-escapes.mcr`: `SET CLIPBOARD`'s `to_line` writes the payload RAW
    // (no ` :: ` escaping — the asymmetric quirk), so its serialized line
    // keeps literal `" : "` sequences inside the text fields.
    let plain = serialize_commands(&parse_fixture("14-escapes.mcr"));
    assert!(
        plain.contains("SET CLIPBOARD :  :: leading and trailing  ::  : 0 : p\n"),
        "{plain}"
    );

    // `17-kitchen-sink.mcr` / `18-recorded-sample.mcr` / `19-verify-test.mcr`:
    // representative multi-type macros — covered by the generic round-trip
    // test; here we pin command counts so a parser regression that silently
    // drops a line is caught.
    assert_eq!(parse_fixture("17-kitchen-sink.mcr").len(), 52);
    assert_eq!(parse_fixture("18-recorded-sample.mcr").len(), 3);
    assert_eq!(parse_fixture("19-verify-test.mcr").len(), 3);
}

/// The in-crate `tests/fixtures/mcr/playmacro_*.mcr` pair: parent inlines
/// the child via `PLAY MACRO` at collection level (parser fixture only —
/// playback-level inlining is covered in `playback_semantics.rs`).
#[test]
fn playmacro_fixture_pair_parses() {
    openrecorder_engine::register_command_parsers();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/mcr");
    for name in ["playmacro_child.mcr", "playmacro_parent.mcr"] {
        let text = std::fs::read_to_string(format!("{dir}/{name}")).unwrap();
        let cmds = mcr::parse_commands(&text).unwrap();
        assert!(!cmds.is_empty(), "{name}");
        // Round-trip holds for these too.
        let serialized = serialize_commands(&cmds);
        let reparsed = mcr::parse_commands(&serialized).unwrap();
        assert_eq!(signature(&cmds), signature(&reparsed), "{name}");
    }
}
