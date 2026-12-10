//! ENG-3 / w2 F1–F4: `.mcr` round-trip data losses that are C#-FAITHFUL.
//!
//! The reference original loses data the same way in all four cases
//! (`SetClipboardCommand.cs:39-42`, `IfWindowExistsCommand.cs:21-24`,
//! `IfProcessExistsCommand.cs:24-27`, `MacroCommand.cs:164-168` — see
//! `audit/w2-mcr-roundtrip.md`, verdict: "No Rust `to_line()` contradicts
//! the reference C# `ToString()`"). These tests PIN the lossy behaviour
//! so a future "fix" cannot silently diverge the port from the original:
//! each test asserts the save→load rewrite the original also performs.
//! No behaviour is changed here — only observability (w2 recommended
//! action 1: a field-level round-trip assertion for the IF PROCESS EXISTS
//! regex flag, which the `(command_name, describe, to_line)` corpus
//! signature cannot see, since `describe()` omits it too).

use openrecorder_engine::command::{EditDialogFields, SharedCommand};
use openrecorder_engine::commands::input::TypeTextCommand;
use openrecorder_engine::mcr;
use openrecorder_engine::mcr_write::serialize_commands;

fn parse_one(line: &str) -> SharedCommand {
    let cmds = mcr::parse_commands(line).unwrap_or_else(|e| panic!("{line:?} failed to parse: {e}"));
    assert_eq!(cmds.len(), 1, "{line:?} must parse to exactly one command");
    cmds.into_iter().next().unwrap()
}

/// `parse -> serialize -> re-parse`, returning the re-parsed command.
fn roundtrip(line: &str) -> SharedCommand {
    let first = parse_one(line);
    let serialized = serialize_commands(std::slice::from_ref(&first));
    parse_one(serialized.trim_end())
}

fn process_fields(cmd: &SharedCommand) -> (String, bool) {
    match cmd.lock().unwrap().edit_dialog_fields() {
        Some(EditDialogFields::ProcessName(f)) => (f.process_name, f.treat_as_regex),
        other => panic!("expected ProcessName dialog fields, got {other:?}"),
    }
}

fn window_fields(cmd: &SharedCommand) -> (String, bool) {
    match cmd.lock().unwrap().edit_dialog_fields() {
        Some(EditDialogFields::WindowCaption(f)) => (f.window_caption, f.treat_as_regex),
        other => panic!("expected WindowCaption dialog fields, got {other:?}"),
    }
}

fn set_clipboard_fields(cmd: &SharedCommand) -> (String, bool, String) {
    match cmd.lock().unwrap().edit_dialog_fields() {
        Some(EditDialogFields::SetClipboard(f)) => (f.text, f.prompt_for_value, f.prompt_text),
        other => panic!("expected SetClipboard dialog fields, got {other:?}"),
    }
}

fn plain_text(cmd: &SharedCommand) -> String {
    match cmd.lock().unwrap().edit_dialog_fields() {
        Some(EditDialogFields::PlainText(f)) => f.text,
        other => panic!("expected PlainText dialog fields, got {other:?}"),
    }
}

/// w2 F3: `IF PROCESS EXISTS` parses `TreatAsRegex` (field 2) but
/// `to_line()` drops it — save→load silently flips regex matching, and
/// `describe()` omits the flag so the corpus signature cannot see it.
#[test]
fn if_process_exists_regex_flag_dropped_on_save_like_csharp() {
    let cmd = parse_one("IF PROCESS EXISTS : notepad : 1");
    assert_eq!(process_fields(&cmd), ("notepad".to_string(), true));
    // `describe()` omits the flag (F6) — the corpus signature is blind.
    assert_eq!(
        cmd.lock().unwrap().describe(),
        vec!["IF PROCESS EXISTS".to_string(), "notepad".to_string()]
    );
    assert_eq!(cmd.lock().unwrap().to_line(), "IF PROCESS EXISTS : notepad");
    let reloaded = roundtrip("IF PROCESS EXISTS : notepad : 1");
    assert_eq!(process_fields(&reloaded), ("notepad".to_string(), false));
}

/// w2 F1: `SET CLIPBOARD` text containing literal `" : "` is emitted raw
/// but re-parsed with the full unescape chain, so save→load rewrites the
/// payload (the `" : "` inside the text becomes a field separator).
#[test]
fn set_clipboard_literal_separator_rewritten_on_reload_like_csharp() {
    let cmd = parse_one("SET CLIPBOARD : a :: b : 0 : ");
    assert_eq!(
        set_clipboard_fields(&cmd),
        ("a : b".to_string(), false, String::new())
    );
    assert_eq!(cmd.lock().unwrap().to_line(), "SET CLIPBOARD : a : b : 0 : ");
    let reloaded = roundtrip("SET CLIPBOARD : a :: b : 0 : ");
    // The raw `" : "` re-splits: text "a", flag from "b" (not "1"),
    // prompt text from the "0" field.
    assert_eq!(
        set_clipboard_fields(&reloaded),
        ("a".to_string(), false, "0".to_string())
    );
}

/// w2 F2: `IF WINDOW EXISTS` emits `window_name` fully raw (not even
/// `" :: "` escaped) while the parser unescapes — a stored caption
/// containing `" : "` re-splits fields on reload.
#[test]
fn if_window_exists_caption_separator_rewritten_on_reload_like_csharp() {
    let cmd = parse_one("IF WINDOW EXISTS : a :: b : 0");
    assert_eq!(window_fields(&cmd), ("a : b".to_string(), false));
    assert_eq!(cmd.lock().unwrap().to_line(), "IF WINDOW EXISTS : a : b : 0");
    let reloaded = roundtrip("IF WINDOW EXISTS : a :: b : 0");
    assert_eq!(window_fields(&reloaded), ("a".to_string(), false));
}

/// w2 F4: the parser strips one trailing `" :"` before splitting, so any
/// serialized line whose last field ends in literal `" :"` loses those
/// two chars on reparse (`escape_text` cannot repair it — it needs a
/// trailing space for `" : "`).
#[test]
fn trailing_separator_stripped_on_reload_like_csharp() {
    // A trailing `" :"` can only be built in-memory (e.g. typed in the
    // edit dialog): no parsed line can hold it, because `"foo : "` would
    // re-split and a bare `"foo :"` at end-of-line is stripped on parse.
    let cmd = mcr::shared_command(TypeTextCommand {
        text: "foo :".to_string(),
    });
    assert_eq!(plain_text(&cmd), "foo :");
    // `to_line` emits the trailing `" :"` with no trailing space — and
    // the re-parse strips it.
    assert_eq!(cmd.lock().unwrap().to_line(), "TYPE TEXT : foo :");
    let serialized = serialize_commands(std::slice::from_ref(&cmd));
    let reloaded = parse_one(serialized.trim_end());
    assert_eq!(plain_text(&reloaded), "foo");
}
