//! Fixture coverage manifest: every `.mcr` file in
//! `tests/fixtures/mcr/` must be ACCOUNTED FOR — either named explicitly
//! in the test sources (a regression pin, a playback smoke test, a
//! dedicated edge-case test) or listed in [`UNREFERENCED_FIXTURES`]
//! below with a reason. A new fixture dropped into the corpus without a
//! named test reference and without an allowlist entry fails here, so
//! corpus growth can't silently bypass targeted coverage.
//!
//! "Referenced" means the literal filename (e.g. `"01-delays.mcr"`)
//! appears in any `.rs` file under `crates/engine/tests/` or
//! `crates/engine/src/` — directory-enumerating sweeps
//! (`corpus_roundtrip.rs`, `mcr_parse.rs`, `playback_fixtures.rs`,
//! `mcr_write::fixture_corpus_roundtrip_fixpoint`) cover every fixture
//! generically but do NOT count as a named reference.

use std::path::{Path, PathBuf};

const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/mcr");
const TESTS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
const SRC_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

/// Fixtures never named verbatim in test/engine sources, each with the
/// reason it needs no named reference. Keep this list empty whenever
/// possible — a named pin is always better than an exemption.
///
/// History: the four `27-type-formats-*` fixtures briefly lived here
/// (their `TYPE DATE`/`TYPE ENVIRONMENT` semantics are covered by
/// `tests/type_date_env.rs`), but the whole-corpus command-count table
/// in `corpus_roundtrip.rs` now names every fixture, so no exemptions
/// remain.
const UNREFERENCED_FIXTURES: &[&str] = &[];

fn fixture_names() -> Vec<String> {
    // Recurse: a `.mcr` dropped into a subdirectory of the fixture dir
    // must still be accounted for. Names are basenames — test sources
    // reference fixtures by filename literal (`"foo.mcr"`).
    fn walk(dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".mcr"))
            {
                out.push(path.file_name().unwrap().to_string_lossy().to_string());
            }
        }
    }
    let mut names = Vec::new();
    walk(Path::new(FIXTURE_DIR), &mut names);
    names.sort();
    names
}

/// Recursively collect `.rs` file contents under `dir`.
fn rs_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rs_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            // This file names every allowlisted fixture in
            // `UNREFERENCED_FIXTURES` — counting it would make the
            // anti-rot check below tautological.
            if path.file_name().is_some_and(|n| n != "corpus_manifest.rs") {
                out.push(path);
            }
        }
    }
}

#[test]
fn every_fixture_is_referenced_or_allowlisted() {
    let mut sources = Vec::new();
    rs_sources(Path::new(TESTS_DIR), &mut sources);
    rs_sources(Path::new(SRC_DIR), &mut sources);
    let corpus: String = sources
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect();

    let mut unaccounted = Vec::new();
    for name in fixture_names() {
        if UNREFERENCED_FIXTURES.contains(&name.as_str()) {
            continue;
        }
        // A "named reference" is the filename as a quoted string literal
        // (`"01-delays.mcr"`) — a bare substring match would let
        // `x01-delays.mcr` satisfy `01-delays.mcr`.
        if !corpus.contains(&format!("\"{name}\"")) {
            unaccounted.push(name);
        }
    }
    assert!(
        unaccounted.is_empty(),
        "fixtures with no named test reference and no allowlist entry: {unaccounted:?}\n\
         Add a test naming the file, or document it in UNREFERENCED_FIXTURES."
    );

    // The allowlist must not rot: every entry must still exist and still
    // be unreferenced (a newly added named test should shrink the list).
    let names = fixture_names();
    for name in UNREFERENCED_FIXTURES {
        assert!(
            names.iter().any(|n| n == name),
            "stale allowlist entry {name}"
        );
        assert!(
            !corpus.contains(&format!("\"{name}\"")),
            "{name} is now referenced by name — remove it from UNREFERENCED_FIXTURES"
        );
    }
}
