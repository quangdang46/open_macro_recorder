//! `.mcr` file watcher — C# `InitFileSystemWatcher`
//! (`MainForm.cs:464-482`).
//!
//! - Armed by `LoadFile(insert: false)` and `SaveAS`/`SaveFile` — i.e.
//!   only for a real on-disk path; "Untitled" never arms it, and `New`
//!   deliberately does NOT disarm (the C# watcher keeps pointing at the
//!   last real file, so its prompt can still fire afterwards).
//! - `Changed` events queue a reload prompt; the shell tick drains the
//!   queue and shows `"The macro was changed by another program.
//!   Reload?"` (title `"Reload"`, Yes/No). Yes reloads the *current*
//!   file (`LoadFile(_strCurrentFile)`) — after `New` that is
//!   `"Untitled"`, which `File.Exists` rejects, so the reload silently
//!   no-ops while the prompt still appeared.
//! - C# sets `EnableRaisingEvents = false` around the `SaveFile` write;
//!   the port mirrors that with two mechanisms:
//!   [`FileWatch::begin_self_write`] sets a `writing` flag for the
//!   duration of the write (events in flight are dropped, like FSW
//!   events raised while events are disabled) and records the exact
//!   bytes being written. The post-write echo — which `notify` can
//!   deliver after the write returns — is recognised because the file
//!   still holds precisely those bytes. An external write landing
//!   between our write and its echo changes the content, so its event
//!   always fires; timestamp collisions cannot suppress it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use notify::event::ModifyKind;
use notify::{EventKind, RecursiveMode, Watcher};

/// Canonicalize so watcher event paths, `begin_self_write` keys and the
/// `watched_path` comparison all agree — macOS `/tmp`, `/var` are
/// symlinks and `notify` reports resolved paths.
fn canon(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// How long a self-write suppression entry stays valid — echoes arrive
/// within milliseconds; anything older is treated as external.
const SELF_WRITE_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// Owns the `notify` watcher plus the queues shared with the UI thread.
pub struct FileWatch {
    /// Keeps the OS watch alive; events flow through `pending`.
    _watcher: notify::RecommendedWatcher,
    /// Canonical paths with unhandled `Changed` events, in order.
    pending: Arc<Mutex<Vec<PathBuf>>>,
    /// Canonical path -> (bytes of our last write, write time); a
    /// `Changed` event is our own echo while the file still holds
    /// exactly those bytes. Entries expire — an external program that
    /// later writes byte-identical content must still prompt (C# would).
    self_writes: Arc<Mutex<HashMap<PathBuf, (Vec<u8>, std::time::Instant)>>>,
    /// `EnableRaisingEvents = false` window — true while our write runs.
    writing: Arc<AtomicBool>,
    /// The file currently being watched (for tests/diagnostics).
    watched: PathBuf,
}

/// notify watcher body — extracted so `watch` can wrap it in
/// `catch_unwind` (the callback may run on FSEvents' C-callback
/// thread). Mirrors C# `MainForm.InitFileSystemWatcher` subscribing
/// ONLY `Changed`: Created/Deleted/Renamed produce no prompt, so an
/// atomic delete+recreate or rename-over is silently missed there
/// too. Within Modify, FSW `Changed` covers data/size/timestamp
/// writes; notify's `Name` (rename-to/from) and `Metadata`
/// (chmod/attrib) kinds have no FSW `Changed` counterpart — a
/// rename-over or attribute touch must not prompt.
#[allow(clippy::too_many_arguments)]
fn notify_cb(
    res: notify::Result<notify::Event>,
    file_name: &std::ffi::OsStr,
    pending: &Mutex<Vec<PathBuf>>,
    self_writes: &Mutex<HashMap<PathBuf, (Vec<u8>, std::time::Instant)>>,
    writing: &AtomicBool,
) {
    let Ok(event) = res else { return };
    if !matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any | ModifyKind::Other)
    ) {
        return;
    }
    // `EnableRaisingEvents = false` around `SaveFile`: events
    // observed while our write is in flight are dropped.
    if writing.load(Ordering::Relaxed) {
        return;
    }
    for p in event.paths {
        // Only react to the watched file itself (the watcher
        // covers the whole directory, like FSW's Filter).
        if p.file_name() != Some(file_name) {
            continue;
        }
        // Drop our own save echo: the file's bytes still equal
        // what we wrote. An external write — even one landing
        // between our write and this event — changes the bytes
        // and therefore always prompts.
        let is_self_write = {
            let writes = self_writes.lock().unwrap_or_else(|e| e.into_inner());
            let stored = writes
                .get(&p)
                .or_else(|| writes.get(&canon(&p)))
                .filter(|(_, at)| at.elapsed() < SELF_WRITE_TTL);
            match stored {
                Some((bytes, _)) => std::fs::read(&p).map(|cur| cur == *bytes).unwrap_or(false),
                None => false,
            }
        };
        if is_self_write {
            continue;
        }
        // C# `FileSystemWatcher.Changed` raises one modal
        // per event with NO debounce — queue every event.
        pending.lock().unwrap_or_else(|e| e.into_inner()).push(p);
    }
}

impl FileWatch {
    /// `InitFileSystemWatcher` — watch `path`'s parent directory and
    /// filter events down to `path` itself (FSW's `Filter` semantics).
    /// Returns `None` when there is no parent to watch.
    pub fn watch(path: &Path) -> Option<Self> {
        let path = &canon(path);
        let parent = path.parent()?;
        if parent.as_os_str().is_empty() {
            return None;
        }
        let file_name = path.file_name()?.to_os_string();

        let pending: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
        let self_writes: Arc<Mutex<HashMap<PathBuf, (Vec<u8>, std::time::Instant)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let writing = Arc::new(AtomicBool::new(false));

        let pending_cb = Arc::clone(&pending);
        let self_writes_cb = Arc::clone(&self_writes);
        let writing_cb = Arc::clone(&writing);
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            // The callback can run on notify's FSEvents backend thread —
            // a panic must not unwind across that boundary.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                notify_cb(res, &file_name, &pending_cb, &self_writes_cb, &writing_cb)
            }));
        })
        .ok()?;
        watcher.watch(parent, RecursiveMode::NonRecursive).ok()?;
        Some(Self {
            _watcher: watcher,
            pending,
            self_writes,
            writing,
            watched: path.to_path_buf(),
        })
    }

    /// Arm self-write suppression — call BEFORE writing `path` with
    /// `content`, and pair with [`FileWatch::end_self_write`] after the
    /// write attempt (success or failure). Events during the write are
    /// dropped (`EnableRaisingEvents = false`); the post-write echo is
    /// dropped while the file still holds exactly `content`.
    pub fn begin_self_write(&self, path: &Path, content: &[u8]) {
        self.self_writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(canon(path), (content.to_vec(), std::time::Instant::now()));
        self.writing.store(true, Ordering::Relaxed);
    }

    /// Re-arm event delivery after [`FileWatch::begin_self_write`].
    pub fn end_self_write(&self) {
        self.writing.store(false, Ordering::Relaxed);
    }

    /// Drain queued change events (called from the shell tick).
    pub fn take_pending(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn watched_path(&self) -> &Path {
        &self.watched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn watch_arms_and_reports_external_modify() {
        let dir = std::env::temp_dir().join(format!("orw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("watch-me.mcr");
        std::fs::write(&file, "DELAY : 1\n").unwrap();

        let w = FileWatch::watch(&file).expect("watcher");
        // Our own write: arm suppression, echo must not queue.
        w.begin_self_write(&file, b"DELAY : 2\n");
        std::fs::write(&file, "DELAY : 2\n").unwrap();
        w.end_self_write();
        std::thread::sleep(Duration::from_millis(500));
        assert!(w.take_pending().is_empty(), "self write echoed");

        // External write -> queues (C# raises one Changed event per
        // notification with no debounce, so a single write can
        // legitimately produce several prompts).
        std::fs::write(&file, "DELAY : 3\n").unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let pending = w.take_pending();
        assert!(!pending.is_empty());
        assert!(pending
            .iter()
            .all(|p| p == &std::fs::canonicalize(&file).unwrap_or_else(|_| file.clone())));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_write_echo_does_not_swallow_external_overwrite() {
        let dir = std::env::temp_dir().join(format!("orw3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("race.mcr");
        std::fs::write(&file, "DELAY : 1\n").unwrap();

        let w = FileWatch::watch(&file).expect("watcher");
        // Our write, then an external overwrite before the echo is
        // processed — the content compare must still fire.
        w.begin_self_write(&file, b"DELAY : 2\n");
        std::fs::write(&file, "DELAY : 2\n").unwrap();
        w.end_self_write();
        std::fs::write(&file, "DELAY : 9\n").unwrap();
        std::thread::sleep(Duration::from_millis(700));
        assert!(!w.take_pending().is_empty(), "external overwrite missed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_ignores_other_files_in_same_dir() {
        let dir = std::env::temp_dir().join(format!("orw2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.mcr");
        let other = dir.join("b.mcr");
        std::fs::write(&file, "DELAY : 1\n").unwrap();
        std::fs::write(&other, "DELAY : 1\n").unwrap();

        let w = FileWatch::watch(&file).expect("watcher");
        std::fs::write(&other, "DELAY : 9\n").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(w.take_pending().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
