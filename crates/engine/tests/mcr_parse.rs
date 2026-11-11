//! Integration tests: every `.mcr` fixture in `tests/fixtures/mcr/` parses
//! through the global `mcr::parse_commands` registry (auto-registered by
//! `command_parsers::register_all`), plus malformed-line `ParseError`
//! coverage from `16-malformed-edge.mcr`.

use std::collections::HashSet;

use openrecorder_engine::command::SharedCommand;
use openrecorder_engine::mcr::{self, ParseError};

fn names(cmds: &[SharedCommand]) -> Vec<String> {
    cmds.iter()
        .map(|c| c.lock().unwrap().command_name().to_string())
        .collect()
}

fn parse(path: &str) -> Result<Vec<SharedCommand>, ParseError> {
    let text = std::fs::read_to_string(path).unwrap();
    mcr::parse_commands(&text)
}

const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/mcr");

/// Every valid fixture parses without error and yields commands.
#[test]
fn all_valid_fixtures_parse() {
    for entry in std::fs::read_dir(FIXTURE_DIR).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "mcr") {
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if name == "16-malformed-edge.mcr" {
                continue;
            }
            let cmds = parse(path.to_str().unwrap())
                .unwrap_or_else(|e| panic!("{name} failed to parse: {e}"));
            assert!(!cmds.is_empty(), "{name} produced no commands");
        }
    }
}

/// The union of `command_name()`s across the corpus covers every command
/// type in the manifest checklist.
#[test]
fn corpus_covers_all_command_types() {
    let mut seen = HashSet::new();
    for entry in std::fs::read_dir(FIXTURE_DIR).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "mcr")
            && path.file_name().unwrap().to_string_lossy() != "16-malformed-edge.mcr"
        {
            for n in names(&parse(path.to_str().unwrap()).unwrap()) {
                seen.insert(n);
            }
        }
    }
    for expected in [
        "DELAY",
        "MOUSE",
        "KEYBOARD",
        "TYPE TEXT",
        "TYPE DATE",
        "TYPE ENVIRONMENT",
        "SET CLIPBOARD",
        "IF CLIPBOARD EQUALS",
        "INCREMENT CLIPBOARD",
        "CLEAR CLIPBOARD",
        "PASTE",
        "WAIT FOR CURSOR",
        "MESSAGE BOX",
        "IF MESSAGE",
        "OPEN URL",
        "OPEN FILE",
        "IF FILE EXISTS",
        "DELETE FILE",
        "COPY FILE",
        "PLAY MACRO",
        "DIAL-UP/VPN",
        "SHUTDOWN",
        "WAIT FOR WINDOW",
        "WAIT FOR PROCESS",
        "WAIT FOR USER",
        "CLOSE WINDOW",
        "SWITCH TO WINDOW",
        "IF WINDOW EXISTS",
        "IF WINDOW IN FOCUS",
        "IF PROCESS EXISTS",
        "MOVE WINDOW",
        "REPEAT",
        "END REPEAT",
        "EXIT LOOP",
        "IF ITERATION EQUALS",
        "ELSE",
        "END IF",
        "BREAKPOINT",
        "PAUSE PLAYBACK",
        "LABEL",
        "COMMENT",
        "GOTO",
        "FIND PIXEL",
        "IF PIXEL FOUND",
        "IF PIXEL COLOR EQUALS",
        "FIND IMAGE",
        "IF IMAGE",
        "RUN CSHARP",
    ] {
        assert!(seen.contains(expected), "missing command type {expected}");
    }
}

/// `16-malformed-edge.mcr`: the first factory error is the bare `DELAY`
/// line (line 12) — `array[1]` missing.
#[test]
fn malformed_edge_aborts_at_first_bad_line() {
    let err = match parse(&format!("{FIXTURE_DIR}/16-malformed-edge.mcr")) {
        Err(e) => e,
        Ok(_) => panic!("expected parse error"),
    };
    assert_eq!(err.line, 12);
    assert_eq!(err.line_text, "DELAY");
}

/// Line-level outcomes for the malformed fixture, one line at a time via
/// `parse_commands` on single-line input.
#[test]
fn malformed_lines_behave_per_manifest() {
    // Unknown / case-mismatched / leading-whitespace lines -> empty.
    for line in [
        "BOGUS COMMAND : with fields",
        "UNKNOWNKEYWORD",
        "mouse : 1 : 2 : Click : 0 : 0 : 0",
        "MOUSE : 1 : 2 : Click : 0 : 0 : 0",
        " Keyboard : A : KeyPress",
        "ENDIF :",
        "ELSE :",
        "100 : NOT A REAL COMMAND", // delay prefix still emits DELAY
    ] {
        let r = mcr::parse_commands(line).unwrap();
        if line == "100 : NOT A REAL COMMAND" {
            assert_eq!(names(&r), vec!["DELAY".to_string()], "{line}");
        } else {
            assert!(r.is_empty(), "{line} should parse to nothing");
        }
    }

    // Bare keywords routed to factories that need fields -> ParseError.
    for line in ["DELAY", "LABEL", "COMMENT", "GOTO"] {
        assert!(mcr::parse_commands(line).is_err(), "{line} should error");
    }

    // Factory-level int.Parse / missing-field errors.
    for line in [
        "Mouse : 1 : 2 : Wheel",
        "DELAY : abc",
        "DELAY : 500 : 0",
        "FIND PIXEL : 255 : 0 : 0 : 1 : 2 : 3",
        "IF PIXEL COLOR EQUALS : C10 : C20 : 255 : 0",
        "IF PIXEL COLOR EQUALS : 10 : 20 : notanumber : 0",
        "REPEAT : x : 0 : 0 :  : 0 : 0",
        "DELAY : 50 : 1",
    ] {
        assert!(mcr::parse_commands(line).is_err(), "{line} should error");
    }

    // Manifest "valid" edge forms.
    for line in [
        "Mouse : 1 : 2 : BogusEvent : 0 : 0 : 0",
        "WAIT FOR USER : 88 : 3 : 0",
        "SET CLIPBOARD : text : 0",
    ] {
        let r = mcr::parse_commands(line).unwrap();
        assert_eq!(r.len(), 1, "{line}");
    }

    // Overflowing delay prefix is not a prefix -> whole line unknown.
    assert!(mcr::parse_commands("99999999999999999999 : DELAY")
        .unwrap()
        .is_empty());
}

/// Field-level spot checks via `to_line()` round-trip.
#[test]
fn parsed_commands_serialize_back() {
    let cmds = mcr::parse_commands(
        "Mouse : R10 : C20 : Wheel : -2 : 1 : 5\n\
         DELAY : 250 : 1 : 100\n\
         REPEAT : 5 : 0 : 0 :  : 0 : 0\n\
         TYPE TEXT : a{#crlf#}b :: c\n",
    )
    .unwrap();
    assert_eq!(cmds.len(), 4);
    // X's `R` prefix wins the single coordinates_mode -> both axes `R`.
    assert_eq!(
        cmds[0].lock().unwrap().to_line(),
        "Mouse : R10 : R20 : Wheel : -2 : 1 : 5"
    );
    assert_eq!(cmds[1].lock().unwrap().to_line(), "DELAY : 250 : 1 : 100");
    assert_eq!(
        cmds[2].lock().unwrap().to_line(),
        "REPEAT : 5 : 0 : 0 :  : 0 : 0"
    );
    assert_eq!(
        cmds[3].lock().unwrap().to_line(),
        "TYPE TEXT : a{#crlf#}b :: c"
    );
}

/// `PLAY MACRO` keeps the inlining marker through the detailed parse.
#[test]
fn play_macro_marker_and_fixture_pair() {
    let parent = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/mcr/playmacro_parent.mcr"
    ))
    .unwrap();
    let detailed = mcr::parse_commands_detailed(&parent).unwrap();
    let pm = detailed
        .iter()
        .find(|p| p.play_macro_file.is_some())
        .expect("PLAY MACRO marker missing");
    assert_eq!(pm.play_macro_file.as_deref(), Some("playmacro_child.mcr"));
    assert_eq!(names(&[pm.command.clone()]), vec!["PLAY MACRO".to_string()]);
}
