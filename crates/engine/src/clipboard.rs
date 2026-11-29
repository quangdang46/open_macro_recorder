//! Port of `ClipboardHelper.cs` plus the clipboard-touching command helpers
//! (`TypeTextCommand`, `TypeDateCommand`, `TypeEnvirVar`, `PasteCommand`,
//! `ClearClipboardCommand`, `SetClipboardCommand`, `IncrementClpbrdCommand`,
//! `IfClipboardCommand`). All OS calls go through `PlatformHost`; the UI-thread
//! marshalling the C# does via `IPlaybackHost.RunOnUiThread` is the host
//! implementation's concern (the trait has no way to lend `&host` into a
//! `Send` closure — `run_on_ui_thread`'s `Box<dyn FnOnce() + Send>` is
//! `'static`, so even `type_text_via_clipboard`, which does hold
//! `&mut dyn PlaybackHost`, cannot capture the borrowed `&dyn PlatformHost`
//! into a marshal closure).

use std::any::Any;
use std::time::Duration;

use crate::command::{parse_integer, parse_numeric, pause_execution};
use crate::host::{PlatformHost, PlaybackHost};
use crate::primitives::{culture_contains, ClipboardCompareType, KeyboardEventType};

/// `Clipboard.SetDataObject(value, copy, 20, 150)` (`ClipboardHelper.cs:126`):
/// WinForms retries the WRITE up to 20 times at 150 ms intervals (~3 s)
/// when the set fails. The port detects a failed write via read-back
/// (the trait has no fallible set), so these constants bound the
/// write-retry loop — NOT a read-only verify poll (the original has none).
const SET_CLIPBOARD_RETRIES: u32 = 20;
const SET_CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(150);

/// Opaque clipboard snapshot — port of the `object` returned by
/// `ClipboardHelper.Snapshot()`. `Formats` wraps whatever
/// `PlatformHost::clipboard_snapshot_formats` produced (the Windows backend
/// skips the handle-backed formats CF_BITMAP/CF_PALETTE/CF_ENHMETAFILE —
/// their GlobalLock fails anyway; CF_METAFILEPICT(3) is HGLOBAL-backed
/// and DOES round-trip, matching the reference original which skips
/// nothing); `Text` is the text-only
/// fallback used when all-formats snapshots are unsupported.
pub enum ClipboardSnapshot {
    Formats(Box<dyn Any + Send>),
    /// `None` mirrors a null C# snapshot (`ClipboardGetText` returned null):
    /// `restore` is then a no-op, exactly like `Restore(null)`.
    Text(Option<String>),
}

/// Port of `ClipboardHelper.Snapshot()`: prefer the all-formats snapshot,
/// fall back to the current clipboard text.
pub fn snapshot_all(host: &dyn PlatformHost) -> ClipboardSnapshot {
    if let Some(snap) = host.clipboard_snapshot_formats() {
        return ClipboardSnapshot::Formats(snap);
    }
    ClipboardSnapshot::Text(host.clipboard_get_text())
}

/// Port of `ClipboardHelper.Restore()`: string snapshots go back through
/// `clipboard_set_text`; format snapshots through `clipboard_restore_formats`.
pub fn restore(snapshot: ClipboardSnapshot, host: &dyn PlatformHost) {
    match snapshot {
        ClipboardSnapshot::Formats(snap) => host.clipboard_restore_formats(snap),
        ClipboardSnapshot::Text(Some(text)) => host.clipboard_set_text(&text),
        ClipboardSnapshot::Text(None) => {}
    }
}

/// Port of `ClipboardHelper.SetClipboardValue`
/// (`ClipboardHelper.cs:109-132`): the C# first waits out clipboard
/// contention (the `GetOpenClipboardWindow` gate — `Thread.Sleep(50)` +
/// `DoEvents` up to 20 rounds, ~1 s, then gives up WITHOUT writing) and
/// then marshals `Clipboard.SetDataObject(value, copy, 20, 150)` onto the
/// UI thread via `Control.Invoke`. WinForms' `SetDataObject` retries the
/// WRITE itself — up to 20 attempts at 150 ms intervals (~3 s) — when a
/// set fails, and returns as soon as one lands. There is NO read-back
/// verify anywhere in the original.
///
/// The port's `PlatformHost` exposes neither the open-clipboard-window
/// query nor a fallible set (`clipboard_set_text` returns `()`; the
/// backends already burn their own `open_clipboard` retries inside each
/// call), so the write-retry is driven by a read-back check: after each
/// `clipboard_set_text`, a clipboard that reads back but doesn't reflect
/// `text` means the write didn't land and is re-issued — the observable
/// equivalent of WinForms' retry-on-failure. A host that can't read the
/// clipboard back at all (`None`, e.g. the headless default) returns
/// right after the first set, like the original's fire-and-forget
/// `SetDataObject`; real backends return `Some("")` on failure so the
/// retry loop still runs (C# `ClipboardGet` never yields null on the
/// read side either — `GetText` returns null only when the format is
/// absent, which the trait maps to `Some("")`/`None` per backend).
pub fn set_clipboard_value(text: &str, host: &dyn PlatformHost) {
    host.clipboard_set_text(text);
    if host.clipboard_get_text().is_none() {
        return;
    }
    // `SetDataObject(value, copy, 20, 150)`: up to 20 write retries at
    // 150 ms. Each iteration re-checks the read-back FIRST (a reflecting
    // clipboard ends the loop like WinForms' success path), then sleeps
    // and re-issues the write.
    for _ in 0..SET_CLIPBOARD_RETRIES {
        // `(GetText() ?? "") == (text ?? "")`
        if host.clipboard_get_text().unwrap_or_default() == text {
            return;
        }
        std::thread::sleep(SET_CLIPBOARD_RETRY_DELAY);
        host.clipboard_set_text(text);
    }
    // WinForms returns after the last retry regardless of outcome — the
    // port does the same (no trailing read-back check).
}

/// Port of `MacroCommand.SendControlV` for callers that don't have a
/// `CommandContext` — same modifier/'V' sequence with 100ms gaps. The
/// modifier VK comes from `host.shortcut_modifier_vk()` (VK_LCONTROL on
/// Windows, VK_LWIN/Command on macOS). Events go through
/// `host.send_keybd_event` — the `keybd_event` port (forced EXTENDEDKEY,
/// scan 0) — matching the original's `WinApi.keybd_event` calls.
fn send_control_v(host: &dyn PlatformHost, _playback: &mut dyn PlaybackHost) {
    let mod_vk = host.shortcut_modifier_vk();
    host.send_keybd_event(mod_vk, KeyboardEventType::KeyDown);
    // C# `MacroCommand.SendControlV` calls the form-less `PauseExecution(100)`
    // overload — no stop check, the gaps always run to completion.
    pause_execution(100, 0, None);
    host.send_keybd_event(0x56, KeyboardEventType::KeyDown); // 'V'
    pause_execution(100, 0, None);
    host.send_keybd_event(0x56, KeyboardEventType::KeyUp);
    pause_execution(100, 0, None);
    host.send_keybd_event(mod_vk, KeyboardEventType::KeyUp);
}

/// The exact clipboard dance shared by TYPE TEXT / TYPE DATE / TYPE
/// ENVIRONMENT (SimpleCommands.cs:202-214, 225-236, 247-259):
/// snapshot -> pause 300ms -> clear -> set text (with poll) -> pause 100ms ->
/// Ctrl+V -> pause 1000ms -> restore snapshot.
///
/// `text` is a `FnOnce` evaluated INSIDE the dance — after the clear,
/// exactly where the C# evaluates its `SetClipboardValue` argument
/// (`DateTime.Now.ToString(FormatString)` for TYPE DATE and compiled
/// TYPE ENVIRONMENT must read the clock ~400ms later than the command
/// entry, not at snapshot time). A panic inside `text()` propagates like
/// the C# `FormatException`: the clipboard is left CLEARED and the
/// snapshot is NOT restored (the C# has no `finally` around the dance).
///
/// Callers keep their own guards: TYPE TEXT returns early on empty text
/// while TYPE ENVIRONMENT pastes even an empty value (raw env value in
/// app mode, `ToString("")` -> "G" date in compiled-runner mode) — the
/// helper performs the full sequence unconditionally.
pub fn type_text_via_clipboard(
    text: impl FnOnce() -> String,
    host: &dyn PlatformHost,
    playback: &mut dyn PlaybackHost,
) {
    let snapshot = snapshot_all(host);
    // The TYPE * commands call the form-less `PauseExecution` overload —
    // these sleeps ignore the stop flag exactly like the C#.
    pause_execution(300, 0, None);
    host.clipboard_clear();
    let text = text();
    set_clipboard_value(&text, host);
    pause_execution(100, 0, None);
    send_control_v(host, playback);
    pause_execution(1000, 0, None);
    restore(snapshot, host);
}

/// Port of `PasteCommand.ProcessCommand` — just the Ctrl+V sequence.
pub fn paste(host: &dyn PlatformHost, playback: &mut dyn PlaybackHost) {
    send_control_v(host, playback);
}

/// Port of `ClearClipboardCommand.ProcessCommand` /
/// `ClipboardHelper.EmptyClipboard`.
pub fn empty_clipboard(host: &dyn PlatformHost) {
    host.clipboard_clear();
}

/// Port of `IncrementClpbrdCommand.ProcessCommand`: parse the clipboard text
/// as an integer; on success write back `text + value` through
/// `set_clipboard_value` (with the same write-retry), on failure do nothing.
/// Returns whether the clipboard was updated.
///
/// The C# uses `int.TryParse` + unchecked `int` addition, so the parse is
/// i32-scoped and the sum wraps.
pub fn increment_clipboard(value: i32, host: &dyn PlatformHost) -> bool {
    let Some(text) = host.clipboard_get_text() else {
        return false;
    };
    let Some(result) = parse_integer(&text) else {
        return false;
    };
    let result = (result as i32).wrapping_add(value);
    set_clipboard_value(&result.to_string(), host);
    true
}

/// Port of `ClipboardHelper.GetText` for the IF/INCREMENT commands.
pub fn clipboard_text(host: &dyn PlatformHost) -> Option<String> {
    host.clipboard_get_text()
}

/// Evaluate the `IfClipboardCommand.CompareType` flag (the part before the
/// `NOTEquals` inversion in `EvaluateCondition`, SimpleCommands.cs:323-338).
/// `text` is the raw clipboard text (`None` = C# null).
pub fn clipboard_value_matches(
    text: Option<&str>,
    compared_text: &str,
    compare_type: ClipboardCompareType,
) -> bool {
    // `string.IsNullOrEmpty(text)` — null or "".
    if compare_type == ClipboardCompareType::Empty {
        return text.is_none_or(str::is_empty);
    }
    // All other compare types require a non-empty clipboard text.
    let Some(t) = text.filter(|s| !s.is_empty()) else {
        return false;
    };
    match compare_type {
        ClipboardCompareType::Equals => t == compared_text,
        // C# `text.IndexOf(ComparedText) > -1` — culture-sensitive
        // (CurrentCulture): collation-ignorable chars are skipped on both
        // sides, so `"a\u{AD}b"` contains `"ab"` and vice versa.
        ClipboardCompareType::Contains => culture_contains(t, compared_text),
        ClipboardCompareType::GreaterThan => {
            // `text.IsNumeric() && ComparedText.IsNumeric()` then `double.Parse` compare.
            match (parse_numeric(t), parse_numeric(compared_text)) {
                (Some(a), Some(b)) => a > b,
                _ => false,
            }
        }
        ClipboardCompareType::Empty => unreachable!(),
    }
}

/// Same as `clipboard_value_matches` but reads the text from the host —
/// drop-in for `IfClipboardCommand.EvaluateCondition`'s flag computation.
pub fn clipboard_matches(
    host: &dyn PlatformHost,
    compared_text: &str,
    compare_type: ClipboardCompareType,
) -> bool {
    clipboard_value_matches(
        host.clipboard_get_text().as_deref(),
        compared_text,
        compare_type,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::is_numeric;
    use crate::primitives::KeyboardEventType;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Instant;

    /// Records every clipboard/keyboard call in order.
    struct MockHost {
        log: Mutex<Vec<String>>,
        text: Mutex<String>,
        formats_supported: bool,
        /// When false, `clipboard_set_text` does NOT update `text`, so
        /// every write "fails" and the SetDataObject(20,150) retry loop
        /// runs to its full ~3 s budget.
        set_updates_text: bool,
        /// Number of upcoming `clipboard_set_text` calls that log but do
        /// NOT update `text` — models a transiently-failing write so the
        /// retry loop's stop-on-success is observable.
        fail_sets: AtomicUsize,
        reads: AtomicU64,
    }

    impl MockHost {
        fn new(formats_supported: bool) -> Self {
            Self {
                log: Mutex::new(Vec::new()),
                text: Mutex::new(String::new()),
                formats_supported,
                set_updates_text: true,
                fail_sets: AtomicUsize::new(0),
                reads: AtomicU64::new(0),
            }
        }
        fn with_text(self, text: &str) -> Self {
            *self.text.lock().unwrap() = text.to_string();
            self
        }
        fn not_updating(mut self) -> Self {
            self.set_updates_text = false;
            self
        }
        fn failing_sets(self, n: usize) -> Self {
            self.fail_sets.store(n, Ordering::Relaxed);
            self
        }
        fn entries(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl PlatformHost for MockHost {
        fn clipboard_get_text(&self) -> Option<String> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            Some(self.text.lock().unwrap().clone())
        }
        fn clipboard_set_text(&self, text: &str) {
            self.log.lock().unwrap().push(format!("set_text({text})"));
            if self.set_updates_text {
                if self.fail_sets.load(Ordering::Relaxed) > 0 {
                    self.fail_sets.fetch_sub(1, Ordering::Relaxed);
                } else {
                    *self.text.lock().unwrap() = text.to_string();
                }
            }
        }
        fn clipboard_clear(&self) {
            self.log.lock().unwrap().push("clear".to_string());
            self.text.lock().unwrap().clear();
        }
        fn clipboard_snapshot_formats(&self) -> Option<Box<dyn Any + Send>> {
            if !self.formats_supported {
                return None;
            }
            self.log
                .lock()
                .unwrap()
                .push("snapshot_formats".to_string());
            Some(Box::new("snap".to_string()) as Box<dyn Any + Send>)
        }
        fn clipboard_restore_formats(&self, snapshot: Box<dyn Any + Send>) {
            self.log.lock().unwrap().push("restore_formats".to_string());
            if let Ok(saved) = snapshot.downcast::<String>() {
                *self.text.lock().unwrap() = *saved;
            }
        }
        fn send_key(&self, vk: i32, event: KeyboardEventType) {
            self.log
                .lock()
                .unwrap()
                .push(format!("key({vk},{event:?})"));
        }
        fn send_keybd_event(&self, vk: i32, event: KeyboardEventType) {
            self.log
                .lock()
                .unwrap()
                .push(format!("keybd_event({vk},{event:?})"));
        }
    }

    struct MockPlayback {
        stopped: AtomicBool,
    }

    impl MockPlayback {
        fn running() -> Self {
            Self {
                stopped: AtomicBool::new(false),
            }
        }
    }

    impl PlaybackHost for MockPlayback {
        fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::Relaxed)
        }
        fn pause_playback(&mut self) {}
        fn resume_playback(&mut self) {}
        fn stop_playback(&mut self) {}
        fn pause_play_wait_for_user(&mut self) {}
        fn resume_play_wait_for_user(&mut self) {}
    }

    fn ctrl_v_keys() -> Vec<String> {
        // SendControlV must route through `send_keybd_event` (the
        // keybd_event port), NOT the generic `send_key` path.
        vec![
            "keybd_event(162,KeyDown)".to_string(),
            "keybd_event(86,KeyDown)".to_string(),
            "keybd_event(86,KeyUp)".to_string(),
            "keybd_event(162,KeyUp)".to_string(),
        ]
    }

    #[test]
    fn type_text_dance_exact_sequence_and_timings() {
        let host = MockHost::new(true).with_text("old");
        // Pretend the snapshot captured "old" for restore purposes.
        // (snapshot_formats is opaque; restore just logs.)
        let mut playback = MockPlayback::running();

        let start = Instant::now();
        type_text_via_clipboard(|| "hi".to_string(), &host, &mut playback);
        let elapsed = start.elapsed();

        // 300 + 100 + (3x100 ctrl-v) + 1000 = ~1700ms of pauses.
        assert!(
            elapsed >= Duration::from_millis(1600),
            "elapsed {elapsed:?}"
        );

        let expected = [
            "snapshot_formats".to_string(),
            "clear".to_string(),
            "set_text(hi)".to_string(),
            "restore_formats".to_string(),
        ];
        // Filter out the interleaved Ctrl+V key events and compare the
        // clipboard-side skeleton.
        let entries = host.entries();
        let clipboard_calls: Vec<&String> =
            entries.iter().filter(|e| !e.starts_with("key")).collect();
        assert_eq!(clipboard_calls, expected.iter().collect::<Vec<_>>());

        // Ctrl+V sits between set_text and restore_formats.
        let keys = &entries;
        let set_pos = keys.iter().position(|e| e == "set_text(hi)").unwrap();
        let restore_pos = keys.iter().position(|e| e == "restore_formats").unwrap();
        assert_eq!(&keys[set_pos + 1..restore_pos], &ctrl_v_keys()[..]);
    }

    #[test]
    fn type_text_dance_text_only_fallback_restores_text() {
        let host = MockHost::new(false).with_text("keep me");
        let mut playback = MockPlayback::running();

        type_text_via_clipboard(|| "typed".to_string(), &host, &mut playback);

        let entries = host.entries();
        // No all-formats calls at all.
        assert!(!entries.iter().any(|e| e.contains("formats")));
        // The typed text was set mid-dance, then the snapshot text restored.
        assert!(entries.contains(&"set_text(typed)".to_string()));
        let last_set = entries
            .iter()
            .rposition(|e| e.starts_with("set_text("))
            .unwrap();
        assert_eq!(entries[last_set], "set_text(keep me)");
        assert_eq!(host.text.lock().unwrap().clone(), "keep me");
    }

    #[test]
    fn type_text_dance_evaluates_text_after_clear_before_set() {
        // The `FnOnce` runs where the C# evaluates the SetClipboardValue
        // argument: post-clear, pre-set — and a panic there leaves the
        // clipboard CLEARED with no snapshot restore (no C# `finally`).
        let host = MockHost::new(false).with_text("old");
        let mut playback = MockPlayback::running();
        type_text_via_clipboard(
            || {
                // The snapshot+300ms pause already ran; clipboard is cleared.
                assert_eq!(host.text.lock().unwrap().clone(), "");
                "fresh".to_string()
            },
            &host,
            &mut playback,
        );
        let entries = host.entries();
        let clear_pos = entries.iter().position(|e| e == "clear").unwrap();
        let set_pos = entries.iter().position(|e| e == "set_text(fresh)").unwrap();
        assert!(clear_pos < set_pos);

        // Panic inside the producer: propagates, clipboard stays cleared,
        // snapshot never restored (text stays "" — no trailing set_text).
        let host2 = MockHost::new(false).with_text("keep");
        let mut playback2 = MockPlayback::running();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            type_text_via_clipboard(|| panic!("boom"), &host2, &mut playback2)
        }));
        assert!(r.is_err());
        assert_eq!(host2.text.lock().unwrap().clone(), "");
        assert!(
            !host2.entries().iter().any(|e| e == "set_text(keep)"),
            "no restore after mid-dance panic"
        );
    }

    #[test]
    fn set_clipboard_value_returns_fast_when_reflected() {
        let host = MockHost::new(false);
        let start = Instant::now();
        set_clipboard_value("abc", &host);
        assert!(start.elapsed() < Duration::from_millis(500));
        assert_eq!(host.text.lock().unwrap().clone(), "abc");
        // One set + at least one confirming read.
        assert!(host.reads.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn set_clipboard_value_retries_the_write_like_setdataobject() {
        // Reference `Clipboard.SetDataObject(value, copy, 20, 150)`
        // (`ClipboardHelper.cs:126`): when every set fails the WRITE is
        // retried 20×150 ms (~3 s) — there is no read-back-only verify
        // poll and no 1 s give-up in the original.
        let host = MockHost::new(false).not_updating();
        let start = Instant::now();
        set_clipboard_value("never lands", &host);
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(2900), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_millis(4500), "elapsed {elapsed:?}");
        // 1 initial set + 20 retries = 21 set attempts, each preceded by
        // a read-back check — NOT a single write + read-only poll.
        let sets = host
            .entries()
            .iter()
            .filter(|e| e.starts_with("set_text("))
            .count();
        assert_eq!(sets, 21, "set attempts {sets}");
        // 1 unsupported-read probe + 20 in-loop read-back checks.
        assert_eq!(host.reads.load(Ordering::Relaxed), 21);
    }

    #[test]
    fn set_clipboard_value_stops_retrying_once_write_lands() {
        // `SetDataObject` returns as soon as a set succeeds — a write
        // that lands on the 3rd attempt ends the loop (~2×150 ms of
        // retries), it does not burn the whole budget.
        let host = MockHost::new(false).failing_sets(2);
        let start = Instant::now();
        set_clipboard_value("late", &host);
        let elapsed = start.elapsed();
        let sets = host
            .entries()
            .iter()
            .filter(|e| e.starts_with("set_text("))
            .count();
        assert_eq!(sets, 3, "set attempts {sets}");
        assert!(elapsed >= Duration::from_millis(250), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_millis(1500), "elapsed {elapsed:?}");
        assert_eq!(host.text.lock().unwrap().clone(), "late");
    }

    #[test]
    fn set_clipboard_value_returns_after_set_when_readback_unsupported() {
        // `clipboard_get_text` -> None (headless default): read-back is
        // impossible so the write can't be verified — single fire-and-
        // forget set, like the original's `SetDataObject` call which has
        // no verify step of its own either.
        struct WriteOnly;
        impl PlatformHost for WriteOnly {
            fn clipboard_set_text(&self, _text: &str) {}
        }
        let start = Instant::now();
        set_clipboard_value("abc", &WriteOnly);
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn paste_sends_ctrl_v_sequence() {
        let host = MockHost::new(false);
        let mut playback = MockPlayback::running();
        paste(&host, &mut playback);
        assert_eq!(host.entries(), ctrl_v_keys());
    }

    #[test]
    fn increment_clipboard_adds_and_writes_back() {
        let host = MockHost::new(false).with_text("41");
        assert!(increment_clipboard(1, &host));
        assert_eq!(host.text.lock().unwrap().clone(), "42");
        assert!(host.entries().contains(&"set_text(42)".to_string()));

        // Negative values work too.
        assert!(increment_clipboard(-50, &host));
        assert_eq!(host.text.lock().unwrap().clone(), "-8");
    }

    #[test]
    fn increment_clipboard_parse_failure_writes_nothing() {
        for bad in ["abc", "", "12.5", "  "] {
            let host = MockHost::new(false).with_text(bad);
            assert!(!increment_clipboard(1, &host), "input {bad:?}");
            assert!(
                !host.entries().iter().any(|e| e.starts_with("set_text(")),
                "input {bad:?} must not write"
            );
            assert_eq!(host.text.lock().unwrap().clone(), bad);
        }
        // None clipboard text also does nothing.
        struct NoClipboard;
        impl PlatformHost for NoClipboard {}
        let host = NoClipboard;
        assert!(!increment_clipboard(1, &host));
    }

    #[test]
    fn snapshot_restore_roundtrip_text_fallback() {
        let host = MockHost::new(false).with_text("original");
        let snap = snapshot_all(&host);
        host.clipboard_clear();
        *host.text.lock().unwrap() = "changed".to_string();
        restore(snap, &host);
        assert_eq!(host.text.lock().unwrap().clone(), "original");
    }

    #[test]
    fn clipboard_value_matches_all_compare_types() {
        use ClipboardCompareType::*;
        // Empty: null or "" only.
        assert!(clipboard_value_matches(None, "x", Empty));
        assert!(clipboard_value_matches(Some(""), "x", Empty));
        assert!(!clipboard_value_matches(Some("a"), "x", Empty));
        // Non-empty text required for the rest.
        assert!(!clipboard_value_matches(None, "x", Equals));
        assert!(!clipboard_value_matches(Some(""), "x", Equals));
        // Equals / Contains are ordinal, case-sensitive.
        assert!(clipboard_value_matches(Some("abc"), "abc", Equals));
        assert!(!clipboard_value_matches(Some("Abc"), "abc", Equals));
        assert!(clipboard_value_matches(Some("xxabcxx"), "abc", Contains));
        assert!(!clipboard_value_matches(Some("ABC"), "abc", Contains));
        // GreaterThan is numeric double compare.
        assert!(clipboard_value_matches(Some("2.5"), "2", GreaterThan));
        assert!(!clipboard_value_matches(Some("2"), "2.5", GreaterThan));
        assert!(!clipboard_value_matches(Some("abc"), "1", GreaterThan));
        assert!(!clipboard_value_matches(Some("10"), "abc", GreaterThan));
    }

    #[test]
    fn clipboard_matches_reads_host() {
        let host = MockHost::new(false).with_text("hello world");
        assert!(clipboard_matches(
            &host,
            "world",
            ClipboardCompareType::Contains
        ));
        assert!(!clipboard_matches(
            &host,
            "bye",
            ClipboardCompareType::Equals
        ));
    }

    #[test]
    fn is_numeric_helper_used_by_greater_than() {
        // .NET `double.TryParse` accepts group separators and whitespace.
        assert!(is_numeric("1e3"));
        assert!(is_numeric("-4.5"));
        assert!(is_numeric("1,000"));
        assert!(is_numeric(" 5 "));
        assert!(!is_numeric("abc"));
        assert!(!is_numeric(""));
    }
}
