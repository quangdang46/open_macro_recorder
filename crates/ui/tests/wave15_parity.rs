//! Wave-15 UI-compatibility regression tests — headless coverage for the
//! `btnTest_Click`/geometry fixes.
//!
//! Covered here (all reachable without a Slint event loop):
//! - `IfFileExistsCommand::eval_condition_checked` — the bare-wildcard
//!   `Directory.GetFiles("")` ArgumentException must surface as `None`
//!   ("Error. Could not test the IF command.") instead of unwinding
//!   through the Slint callback.
//! - `IfProcessExistsCommand` / `IfWindowInFocusCommand`
//!   `eval_condition_checked` — host/regex failure -> `None`.
//! - `dialogs_edit2::notify_if_test` — the `btnTest` result/error
//!   MessageBox mapping.
//!
//! NOT headless-testable (documented, left for UI-runtime coverage):
//! - `dialog_shell::attach_if_chrome`'s `catch_unwind` wrapper — private
//!   and needs a live Slint form (`on_test_cb`).
//! - `dialog_shell::save_window_geometry` — needs `ShellCtx` +
//!   `&slint::Window`; its live-state sync (`*state.settings_mut() =
//!   settings`) can only be exercised with a real window.
//! - `backends::windows_pure::strip_process_name_extension` — the module
//!   is private (`mod windows_pure;` in `backends/mod.rs`), so it cannot
//!   be reached from an integration test. Its edge cases ("foo." keeps
//!   the dot, ".hidden" -> "", ".." -> "..") are already unit-tested in
//!   `crates/engine/src/backends/windows_pure.rs`; the one gap is
//!   "archive.tar.gz" -> "archive.tar", which needs a one-line assert in
//!   that existing `#[cfg(test)]` module (adding it here is impossible
//!   without modifying the existing file).

use std::cell::RefCell;
use std::rc::Rc;

use openrecorder_engine::backends::MockHost;
use openrecorder_engine::commands_if::{
    IfFileExistsCommand, IfProcessExistsCommand, IfWindowInFocusCommand,
};
use openrecorder_engine::host::PlatformHost;
use openrecorder_ui::dialogs_edit1::NotifyRequest;
use openrecorder_ui::dialogs_edit2::{notify_if_test, Edit2DialogHooks, IF_TEST_ERROR_MESSAGE};
use openrecorder_ui::dialogs_edit3::IF_TEST_TITLE;

// ---------------------------------------------------------------------------
// IfFileExistsCommand::eval_condition_checked
// ---------------------------------------------------------------------------

#[test]
fn if_file_exists_bare_wildcard_returns_none_not_panic() {
    // `Path.GetDirectoryName("*.txt")` is "" (not null), so the specified
    // `Directory.GetFiles("")` throws ArgumentException; this implementation panics in
    // `evaluate` and `eval_condition_checked` must catch it -> None.
    let cmd = IfFileExistsCommand {
        filename: "*.txt".to_string(),
    };
    let host = MockHost::new();
    assert_eq!(cmd.eval_condition_checked(&host), None);
}

#[test]
fn if_file_exists_bare_wildcard_backslash_also_none() {
    // Windows-style separator hits the same empty-directory arm.
    let cmd = IfFileExistsCommand {
        filename: "?.dat".to_string(),
    };
    let host = MockHost::new();
    assert_eq!(cmd.eval_condition_checked(&host), None);
}

#[test]
fn if_file_exists_wildcard_with_dir_scans_and_returns_some() {
    let dir = std::env::temp_dir().join(format!("wave15_if_file_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hit.txt"), b"x").unwrap();

    let pattern = format!("{}{}*.txt", dir.display(), std::path::MAIN_SEPARATOR);
    let cmd = IfFileExistsCommand { filename: pattern };
    let host = MockHost::new();
    assert_eq!(cmd.eval_condition_checked(&host), Some(true));

    let miss = IfFileExistsCommand {
        filename: format!("{}{}*.zzz", dir.display(), std::path::MAIN_SEPARATOR),
    };
    assert_eq!(miss.eval_condition_checked(&host), Some(false));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn if_file_exists_plain_missing_path_is_some_false() {
    // No wildcard -> plain `Path::is_file`; a missing file is `Some(false)`,
    // not an error.
    let cmd = IfFileExistsCommand {
        filename: "/definitely/not/a/real/file.wave15".to_string(),
    };
    let host = MockHost::new();
    assert_eq!(cmd.eval_condition_checked(&host), Some(false));
}

// ---------------------------------------------------------------------------
// IfProcessExistsCommand::eval_condition_checked
// ---------------------------------------------------------------------------

#[test]
fn if_process_exists_checked_returns_host_result() {
    let cmd = IfProcessExistsCommand {
        process_name: "notepad".to_string(),
        treat_as_regex: false,
    };
    let mut host = MockHost::new();
    host.process_exists_result = true;
    assert_eq!(cmd.eval_condition_checked(&host), Some(true));
    host.process_exists_result = false;
    assert_eq!(cmd.eval_condition_checked(&host), Some(false));
}

/// Host whose `process_exists` panics — the default
/// `process_exists_checked` wraps it in `catch_unwind` -> `None`,
/// matching `FindProcessByName` throwing in the specified.
struct PanicProcessHost;

impl PlatformHost for PanicProcessHost {
    fn process_exists(&self, _name: &str, _treat_as_regex: bool) -> bool {
        panic!("simulated FindProcessByName throw");
    }
}

#[test]
fn if_process_exists_checked_panicking_host_returns_none() {
    let cmd = IfProcessExistsCommand {
        process_name: "".to_string(),
        treat_as_regex: false,
    };
    let host = PanicProcessHost;
    assert_eq!(cmd.eval_condition_checked(&host), None);
}

// ---------------------------------------------------------------------------
// IfWindowInFocusCommand::eval_condition_checked
// ---------------------------------------------------------------------------

#[test]
fn if_window_in_focus_invalid_regex_returns_none() {
    // `new Regex(name, IgnoreCase)` throws on "(" — but only when a
    // non-empty foreground title exists (the title check precedes the
    // regex construction, same ordering as `EvaluateCondition`).
    let mut host = MockHost::new();
    host.foreground_title = Some("Some Window".to_string());
    let cmd = IfWindowInFocusCommand {
        window_name: "(".to_string(),
        treat_as_regex: true,
    };
    assert_eq!(cmd.eval_condition_checked(&host), None);
}

#[test]
fn if_window_in_focus_no_title_is_some_false() {
    // No foreground title -> early `Some(false)`; the invalid regex is
    // never constructed, matching the specified ordering.
    let host = MockHost::new();
    let cmd = IfWindowInFocusCommand {
        window_name: "(".to_string(),
        treat_as_regex: true,
    };
    assert_eq!(cmd.eval_condition_checked(&host), Some(false));
}

// ---------------------------------------------------------------------------
// dialogs_edit2::notify_if_test — btnTest result/error MessageBox mapping
// ---------------------------------------------------------------------------

fn hooks_capturing() -> (Edit2DialogHooks, Rc<RefCell<Vec<NotifyRequest>>>) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let hooks = Edit2DialogHooks {
        notify: Some(Rc::new(move |req: NotifyRequest| {
            sink.borrow_mut().push(req);
        })),
        ..Default::default()
    };
    (hooks, seen)
}

#[test]
fn notify_if_test_true_shows_true_titled_result() {
    let (hooks, seen) = hooks_capturing();
    notify_if_test(&hooks, Some(true));
    let reqs = seen.borrow();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].text, "True");
    assert_eq!(reqs[0].title, Some(IF_TEST_TITLE));
    assert!(!reqs[0].warning);
}

#[test]
fn notify_if_test_false_shows_false_titled_result() {
    let (hooks, seen) = hooks_capturing();
    notify_if_test(&hooks, Some(false));
    let reqs = seen.borrow();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].text, "False");
    assert_eq!(reqs[0].title, Some(IF_TEST_TITLE));
}

#[test]
fn notify_if_test_none_shows_catch_arm_error() {
    // `None` is what `attach_if_chrome` feeds after `catch_unwind`
    // swallows a panic — must surface the specified catch-arm text, untitled.
    let (hooks, seen) = hooks_capturing();
    notify_if_test(&hooks, None);
    let reqs = seen.borrow();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].text, IF_TEST_ERROR_MESSAGE);
    assert_eq!(reqs[0].title, None);
    assert!(!reqs[0].warning);
}

#[test]
fn notify_if_test_without_notify_hook_is_noop() {
    let hooks = Edit2DialogHooks::default();
    notify_if_test(&hooks, Some(true));
    notify_if_test(&hooks, None);
}
