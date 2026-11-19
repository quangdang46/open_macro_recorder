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
//! - C# sets `EnableRaisingEvents = false` around `SaveFile`; the port
//!   records the post-write mtime and drops events whose file still
//!   carries it, so our own `std::fs::write` echo never prompts while a
//!   genuinely external edit (different mtime) always does.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use notify::event::ModifyKind;
use notify::{EventKind, RecursiveMode, Watcher};

/// Canonicalize so watcher event paths, `note_self_write` keys and the
/// `watched_path` comparison all agree — macOS `/tmp`, `/var` are
/// symlinks and `notify` reports resolved paths.
fn canon(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Owns the `notify` watcher plus the queues shared with the UI thread.
pub struct FileWatch {
    /// Keeps the OS watch alive; events flow through `pending`.
    _watcher: notify::RecommendedWatcher,
    /// Canonical paths with unhandled `Changed` events, in order.
    pending: Arc<Mutex<Vec<PathBuf>>>,
    /// path -> mtime of our last write; events matching it are echoes.
    self_writes: Arc<Mutex<HashMap<PathBuf, SystemTime>>>,
    /// The file currently being watched (for tests/diagnostics).
    watched: PathBuf,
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
        let self_writes: Arc<Mutex<HashMap<PathBuf, SystemTime>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let pending_cb = Arc::clone(&pending);
        let self_writes_cb = Arc::clone(&self_writes);
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else { return };
            // C# `MainForm.InitFileSystemWatcher` subscribes ONLY
            // `Changed` — Created/Deleted/Renamed produce no prompt,
            // so an atomic delete+recreate or rename-over is silently
            // missed there too. Match that exactly. Within Modify,
            // FSW `Changed` covers data/size/timestamp writes; notify's
            // `Name` (rename-to/from) and `Metadata` (chmod/attrib)
            // kinds have no FSW `Changed` counterpart — a rename-over
            // or attribute touch must not prompt.
            if !matches!(
                event.kind,
                EventKind::Modify(
                    ModifyKind::Data(_) | ModifyKind::Any | ModifyKind::Other
                )
            ) {
                return;
            }
            for p in event.paths {
                // Only react to the watched file itself (the watcher
                // covers the whole directory, like FSW's Filter).
                if p.file_name() != Some(file_name.as_os_str()) {
                    continue;
                }
                // Drop our own save echo: the file's mtime still
                // equals the one recorded after our write.
                let is_self_write = {
                    let writes = self_writes_cb.lock().unwrap_or_else(|e| e.into_inner());
                    match (writes.get(&p), std::fs::metadata(&p)) {
                        (Some(&mtime), Ok(meta)) => meta.modified().ok() == Some(mtime),
                        _ => false,
                    }
                };
                if is_self_write {
                    continue;
                }
                // C# `FileSystemWatcher.Changed` raises one modal
                // per event with NO debounce — queue every event.
                pending_cb.lock().unwrap_or_else(|e| e.into_inner()).push(p);
            }
        })
        .ok()?;
        watcher.watch(parent, RecursiveMode::NonRecursive).ok()?;
        Some(Self {
            _watcher: watcher,
            pending,
            self_writes,
            watched: path.to_path_buf(),
        })
    }

    /// Record `path`'s post-write mtime — call AFTER `std::fs::write`
    /// succeeds. Events arriving while the file still carries that
    /// mtime are our own echo (`EnableRaisingEvents = false` analogue).
    pub fn note_self_write(&self, path: &Path) {
        let abs = canon(path);
        let Ok(mtime) = std::fs::metadata(&abs).and_then(|m| m.modified()) else {
            return;
        };
        self.self_writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(abs, mtime);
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
        // Our own write: note the post-write mtime, echo must not queue.
        std::fs::write(&file, "DELAY : 2\n").unwrap();
        w.note_self_write(&file);
        std::thread::sleep(Duration::from_millis(500));
        assert!(w.take_pending().is_empty(), "self write echoed");

        // External write changes the mtime -> queues (C# raises one
        // Changed event per notification with no debounce, so a single
        // write can legitimately produce several prompts).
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
