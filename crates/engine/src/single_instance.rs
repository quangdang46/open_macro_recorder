//! Single-instance enforcement and second-instance file forwarding.
//!
//! C# compatibility (`MacroRecorder.WinForms/Program.cs`, `MainForm.ShowMe`):
//! - The original holds a named mutex for the process lifetime:
//!   `{F30BEA7B-EE07-4E01-BEED-7EBFE1A40097}` for the recorder and
//!   `{41758B52-13C1-49F8-A5E7-BEF3D74BAFC0}` for the launcher. A second
//!   launch cannot take the mutex, writes the `.mcr` argument (or `""`) to
//!   the `LastOpenFile` registry value under
//!   `HKCU\Software\OpenMacroRecorder\Macro Recorder`, broadcasts `WM_SHOWME` via
//!   `PostMessage(HWND_BROADCAST)`, and exits 0.
//! - The running instance's `ShowMe()` un-minimises, flickers topmost to
//!   the foreground, reads `LastOpenFile`, and loads it when non-empty
//!   (after the `"Are you sure? Changes are not saved!"` confirm when
//!   dirty). The value is cleared at startup.
//!
//! internal notes (cross-platform port, see docs/internal notes.md):
//! - Mutex -> advisory file lock at
//!   `<config dir>/OpenMacroRecorder/<kind>.instance.lock`. Like the
//!   named mutex the lock is released automatically when the process
//!   dies, so a crashed instance never leaves a stale lock. It is NOT
//!   interoperable with the original Windows binary's mutex; that only
//!   matters if both are run on the same machine, which the port does
//!   not support anyway.
//! - `LastOpenFile` registry value + `WM_SHOWME` broadcast -> a localhost
//!   TCP handshake on a fixed port derived from the mutex name. The
//!   payload is a small line-based [`ShowMeRequest`]; the first instance
//!   runs [`InstanceServer`] on a background thread and dispatches each
//!   request to a UI callback (un-minimise/foreground + load file).
//!   Windows `RegisterWindowMessage`/`PostMessage` cannot be reproduced
//!   portably from Rust, so the socket is the documented equivalent.

use std::collections::hash_map::DefaultHasher;
use std::fs::OpenOptions;
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use fd_lock::RwLock;

use crate::settings_store::config_dir;

/// Original recorder mutex name (`Program._mutex` / `Program.Main`).
pub const RECORDER_MUTEX_NAME: &str = "{F30BEA7B-EE07-4E01-BEED-7EBFE1A40097}";
/// Original launcher mutex name (reference-design `MacroLauncher`).
pub const LAUNCHER_MUTEX_NAME: &str = "{41758B52-13C1-49F8-A5E7-BEF3D74BAFC0}";

/// Which original binary the guard protects. Recorder and launcher use
/// different mutexes in C#, so they may run simultaneously.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InstanceKind {
    Recorder,
    Launcher,
}

impl InstanceKind {
    /// The original .NET mutex name for this instance kind.
    pub fn mutex_name(self) -> &'static str {
        match self {
            InstanceKind::Recorder => RECORDER_MUTEX_NAME,
            InstanceKind::Launcher => LAUNCHER_MUTEX_NAME,
        }
    }

    fn lock_file_name(self) -> &'static str {
        match self {
            InstanceKind::Recorder => "recorder.instance.lock",
            InstanceKind::Launcher => "launcher.instance.lock",
        }
    }
}

/// Failure modes of [`SingleInstanceGuard::try_acquire`].
#[derive(Debug)]
pub enum AcquireError {
    /// Another live process holds the instance lock.
    AlreadyRunning,
    /// The lock file could not be opened or locked (I/O error).
    Io(io::Error),
}

impl std::fmt::Display for AcquireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AcquireError::AlreadyRunning => write!(f, "another instance is already running"),
            AcquireError::Io(e) => write!(f, "instance lock I/O error: {e}"),
        }
    }
}

impl std::error::Error for AcquireError {}

impl From<io::Error> for AcquireError {
    fn from(e: io::Error) -> Self {
        AcquireError::Io(e)
    }
}

/// Process-lifetime handle on the single-instance lock. Dropping it
/// releases the lock (the fd-lock guard unlocks; closing the file would
/// release it anyway, matching mutex abandonment semantics).
///
/// The inner [`RwLock`] is intentionally leaked: fd-lock guards borrow
/// their lock, and the guard must be `'static` to live inside this
/// self-contained handle. At most one leak happens per acquire.
pub struct SingleInstanceGuard {
    _lock: fd_lock::RwLockWriteGuard<'static, std::fs::File>,
    path: PathBuf,
}

impl SingleInstanceGuard {
    /// Acquire the single-instance lock for `kind` in the platform config
    /// dir (`settings_store::config_dir`). Equivalent to the C#
    /// `Mutex.WaitOne(0)` check in `Program.Main`.
    pub fn try_acquire(kind: InstanceKind) -> Result<Self, AcquireError> {
        let dir = config_dir().ok_or_else(|| {
            AcquireError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "platform config dir unavailable",
            ))
        })?;
        Self::try_acquire_in(kind, &dir)
    }

    /// Acquire the lock with the lock file placed directly at `dir`
    /// (tests pass a temp dir; production passes `config_dir()`).
    pub fn try_acquire_in(kind: InstanceKind, dir: &Path) -> Result<Self, AcquireError> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(kind.lock_file_name());
        Self::try_acquire_at(kind, &path)
    }

    /// Acquire the lock at an explicit file `path`. Split out so tests
    /// can use arbitrary temp files.
    pub fn try_acquire_at(_kind: InstanceKind, path: &Path) -> Result<Self, AcquireError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        // Leaked so the write guard can be 'static inside the returned
        // handle; the process holds at most one guard per kind.
        let lock: &'static mut RwLock<std::fs::File> = Box::leak(Box::new(RwLock::new(file)));
        match lock.try_write() {
            Ok(guard) => Ok(SingleInstanceGuard {
                _lock: guard,
                path: path.to_path_buf(),
            }),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(AcquireError::AlreadyRunning),
            Err(e) => Err(AcquireError::Io(e)),
        }
    }

    /// Path of the lock file this guard holds.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

// ---------------------------------------------------------------------------
// Second-instance forwarding (C# LastOpenFile + WM_SHOWME equivalent)
// ---------------------------------------------------------------------------

/// What a second instance asks the running one to do. Mirrors the C#
/// `LastOpenFile` value plus the switches that influence playback; C#
/// only forwards the path, the extra flags are a documented superset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShowMeRequest {
    /// `.mcr` path to open, or `None`/empty for a plain "bring to front".
    pub path: Option<String>,
    /// `/a` or AutoPlayShellOpen — start playback immediately.
    pub autoplay: bool,
    /// `/c` or AutoCloseShellOpen — close after playback finishes.
    pub autoclose: bool,
    /// `/sched` — open the scheduler dialog.
    pub scheduler: bool,
}

impl ShowMeRequest {
    /// Wire encoding: three lines — path (possibly empty), flag bitmask
    /// as `key=value` pairs, reserved empty line. Kept trivially
    /// parseable so a future non-Rust client could speak it too.
    fn encode(&self) -> String {
        let path = self.path.as_deref().unwrap_or("");
        let mut flags = Vec::new();
        if self.autoplay {
            flags.push("autoplay");
        }
        if self.autoclose {
            flags.push("autoclose");
        }
        if self.scheduler {
            flags.push("scheduler");
        }
        format!("{}\n{}\n", path, flags.join(","))
    }

    fn decode(text: &str) -> Self {
        let mut lines = text.lines();
        let path = lines.next().unwrap_or("").trim();
        let flags = lines.next().unwrap_or("");
        ShowMeRequest {
            path: if path.is_empty() {
                None
            } else {
                Some(path.to_string())
            },
            autoplay: flags.split(',').any(|f| f == "autoplay"),
            autoclose: flags.split(',').any(|f| f == "autoclose"),
            scheduler: flags.split(',').any(|f| f == "scheduler"),
        }
    }
}

/// Hard cap on a forwarded request so a misbehaving client cannot make
/// the server allocate unboundedly. Real requests are a few hundred bytes.
const MAX_REQUEST_BYTES: u64 = 64 * 1024;

/// Connect timeout for the second-instance client. The server is on
/// loopback so this only guards against a hung accept backlog.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// Per-read timeout so a stalled client cannot park the accept loop.
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Deterministic loopback port for `kind`, derived from the original
/// mutex name. Collisions are possible in principle; on bind failure the
/// server reports the error and forwarding degrades to "second instance
/// exits without notifying" (same end state as C# when no window exists).
fn port_for_mutex(mutex_name: &str) -> u16 {
    const BASE: u32 = 49152; // IANA dynamic/private range start
    const RANGE: u32 = 16384;
    let mut h = DefaultHasher::new();
    mutex_name.hash(&mut h);
    (BASE + (h.finish() % RANGE as u64) as u32) as u16
}

/// Loopback address the first instance listens on and second instances
/// connect to.
pub fn instance_addr(kind: InstanceKind) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port_for_mutex(kind.mutex_name())))
}

/// Second-instance side: send `request` to the already-running instance
/// at `addr`. Returns `Ok(())` once the bytes are written; the caller
/// should then exit 0 regardless of later playback outcome — same as the
/// C# `return 0` after `PostMessage`.
pub fn send_request(addr: SocketAddr, request: &ShowMeRequest) -> io::Result<()> {
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let mut writer = stream;
    writer.write_all(request.encode().as_bytes())?;
    writer.shutdown(std::net::Shutdown::Both)?;
    Ok(())
}

/// Convenience wrapper: forward `request` to the running instance of
/// `kind` (the C# `LastOpenFile` + `WM_SHOWME` broadcast equivalent).
pub fn forward_to_instance(kind: InstanceKind, request: &ShowMeRequest) -> io::Result<()> {
    send_request(instance_addr(kind), request)
}

/// First-instance side: accepts [`ShowMeRequest`]s from second
/// instances on a background thread.
///
/// C# equivalent: `MainForm.WndProc` handling `WM_SHOWME` -> `ShowMe()`.
/// The UI layer should translate each request into "un-minimise,
/// foreground, then load `path` if present (with the dirty-confirm),
/// honouring `autoplay`/`autoclose`/`scheduler`".
pub struct InstanceServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl InstanceServer {
    /// Bind the fixed loopback port for `kind` and start the accept loop.
    /// Call after [`SingleInstanceGuard::try_acquire`] succeeds.
    pub fn bind(
        kind: InstanceKind,
        on_request: impl Fn(ShowMeRequest) + Send + 'static,
    ) -> io::Result<Self> {
        Self::bind_at(instance_addr(kind), on_request)
    }

    /// Bind an explicit address — used by tests to get an ephemeral port.
    pub fn bind_at(
        addr: SocketAddr,
        on_request: impl Fn(ShowMeRequest) + Send + 'static,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let actual = listener.local_addr()?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&shutdown);
        let thread = std::thread::Builder::new()
            .name("instance-server".into())
            .spawn(move || accept_loop(listener, flag, on_request))?;
        Ok(InstanceServer {
            addr: actual,
            shutdown,
            thread: Some(thread),
        })
    }

    /// Address this server is listening on (useful when bound to port 0).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stop the accept loop and join the thread. Idempotent; also runs on
    /// drop, though [`InstanceServer::shutdown`] is preferred so join
    /// errors surface during tests.
    pub fn shutdown(mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Nudge the loop: connect and immediately close so a blocking-free
        // poll cycle observes the flag promptly even mid-accept.
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for InstanceServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn accept_loop(
    listener: TcpListener,
    shutdown: Arc<AtomicBool>,
    on_request: impl Fn(ShowMeRequest),
) {
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                if let Err(e) = handle_client(stream, &on_request) {
                    // A malformed or truncated request is dropped; the
                    // original broadcast has no error channel either.
                    let _ = e;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn handle_client(stream: TcpStream, on_request: &impl Fn(ShowMeRequest)) -> io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_nodelay(true)?;
    // Read at most MAX_REQUEST_BYTES + 1; the client half-closes after
    // writing so EOF terminates the read.
    let mut buf = Vec::new();
    let mut limited = stream.take(MAX_REQUEST_BYTES + 1);
    limited.read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_REQUEST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request too large",
        ));
    }
    let text = String::from_utf8_lossy(&buf);
    on_request(ShowMeRequest::decode(&text));
    Ok(())
}

// ---------------------------------------------------------------------------
// Command-line argument parsing (C# Program.Main / CmdArgsList semantics)
// ---------------------------------------------------------------------------

/// Parsed view of the process command line, matching the switches the
/// original honours: a `.mcr` file argument, `/a`, `/c`, `/sched` and the
/// headless `--play <file>` scheduler path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    /// First `.mcr` argument found (quotes stripped), if any. C# checks
    /// `CmdArgsList[1]`; scanning all args is a safe superset since the
    /// original association always puts the file first anyway.
    pub file: Option<String>,
    /// `--play <file>`: run playback headless and exit (scheduler path).
    pub headless_play: Option<String>,
    /// `/a` present.
    pub autoplay_flag: bool,
    /// `/c` present.
    pub autoclose_flag: bool,
    /// `/sched` present.
    pub scheduler_flag: bool,
    /// All raw arguments, unmodified.
    pub raw: Vec<String>,
}

/// Parse `args` (typically `std::env::args().skip(1)`). Case-insensitive
/// `.mcr` suffix and `/a`, `/c`, `/sched` switches, matching C#
/// `EndsWith(".mcr", OrdinalIgnoreCase)` / `Contains("/a")`.
pub fn parse_launch_args<I, S>(args: I) -> LaunchArgs
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let raw: Vec<String> = args.into_iter().map(Into::into).collect();
    let lower: Vec<String> = raw.iter().map(|a| a.to_lowercase()).collect();

    let file = raw
        .iter()
        .find(|a| a.trim_matches('"').to_lowercase().ends_with(".mcr"))
        .map(|a| a.trim_matches('"').to_string());

    // C# headless path: args[0] == "--play" && args[1] exists.
    let headless_play = if lower.first().map(String::as_str) == Some("--play") {
        raw.get(1).cloned()
    } else {
        None
    };

    LaunchArgs {
        file,
        headless_play,
        autoplay_flag: lower.iter().any(|a| a == "/a"),
        autoclose_flag: lower.iter().any(|a| a == "/c"),
        scheduler_flag: lower.iter().any(|a| a == "/sched"),
        raw,
    }
}

/// Original `IsAutoPlayFileOnStart`: a `.mcr` arg plus (`/a` or the
/// `AutoPlayShellOpen` setting) and NOT `/sched`.
pub fn is_autoplay_file_on_start(args: &LaunchArgs, autoplay_shell_open: bool) -> bool {
    args.file.is_some() && (autoplay_shell_open || args.autoplay_flag) && !args.scheduler_flag
}

/// Original `_bAutoClose`: `AutoCloseShellOpen` setting or `/c`.
pub fn is_autoclose_after_playback(args: &LaunchArgs, autoclose_shell_open: bool) -> bool {
    autoclose_shell_open || args.autoclose_flag
}

/// What a *second* instance should forward. C# only writes the `.mcr`
/// path (or `""`) to `LastOpenFile`; the running instance then applies
/// its own settings (`AutoPlayShellOpen`, `AutoCloseShellOpen`) plus the
/// `/sched` check on the forwarded open. We carry the literal `/a`,
/// `/c`, `/sched` switches too so the receiver can reproduce
/// `IsAutoPlayFileOnStart`/`_bAutoClose` for the forwarded file; the
/// receiver still ORs in its own settings, matching C# where the first
/// instance's settings govern.
pub fn request_for_second_instance(args: &LaunchArgs) -> ShowMeRequest {
    ShowMeRequest {
        path: args.file.clone(),
        autoplay: args.autoplay_flag,
        autoclose: args.autoclose_flag,
        scheduler: args.scheduler_flag,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration as StdDuration;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "openrecorder-single-instance-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn guard_acquire_release_semantics() {
        let dir = temp_dir("guard");
        let path = dir.join("instance.lock");

        let g1 = SingleInstanceGuard::try_acquire_at(InstanceKind::Recorder, &path).unwrap();
        // Second acquire on the same file fails while the first lives.
        match SingleInstanceGuard::try_acquire_at(InstanceKind::Recorder, &path) {
            Err(AcquireError::AlreadyRunning) => {}
            other => panic!("expected AlreadyRunning, got {:?}", other.map(|_| ())),
        }
        // A different kind uses a different file name via try_acquire_in,
        // but at the same explicit path it is still the same lock — check
        // kind-level separation instead.
        let dir2 = temp_dir("guard-kind");
        let rec = SingleInstanceGuard::try_acquire_in(InstanceKind::Recorder, &dir2).unwrap();
        // Recorder and launcher coexist (different mutexes in C# too).
        let _launcher = SingleInstanceGuard::try_acquire_in(InstanceKind::Launcher, &dir2).unwrap();
        drop(rec);

        // After drop the lock is released and can be re-acquired.
        drop(g1);
        let g3 = SingleInstanceGuard::try_acquire_at(InstanceKind::Recorder, &path).unwrap();
        drop(g3);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn guard_different_paths_independent() {
        let d1 = temp_dir("indep-a");
        let d2 = temp_dir("indep-b");
        let _g1 = SingleInstanceGuard::try_acquire_in(InstanceKind::Recorder, &d1).unwrap();
        let _g2 = SingleInstanceGuard::try_acquire_in(InstanceKind::Recorder, &d2).unwrap();
        let _ = std::fs::remove_dir_all(&d1);
        let _ = std::fs::remove_dir_all(&d2);
    }

    #[test]
    fn server_client_roundtrip() {
        let (tx, rx) = mpsc::channel();
        let server = InstanceServer::bind_at(SocketAddr::from(([127, 0, 0, 1], 0)), move |req| {
            tx.send(req).unwrap();
        })
        .unwrap();
        let addr = server.addr();

        send_request(
            addr,
            &ShowMeRequest {
                path: Some("/tmp/macro.mcr".into()),
                autoplay: true,
                autoclose: false,
                scheduler: true,
            },
        )
        .unwrap();

        let got = rx.recv_timeout(StdDuration::from_secs(2)).unwrap();
        assert_eq!(got.path.as_deref(), Some("/tmp/macro.mcr"));
        assert!(got.autoplay);
        assert!(!got.autoclose);
        assert!(got.scheduler);
        server.shutdown();
    }

    #[test]
    fn server_empty_request_is_plain_showme() {
        let (tx, rx) = mpsc::channel();
        let server = InstanceServer::bind_at(SocketAddr::from(([127, 0, 0, 1], 0)), move |req| {
            tx.send(req).unwrap();
        })
        .unwrap();
        send_request(server.addr(), &ShowMeRequest::default()).unwrap();
        let got = rx.recv_timeout(StdDuration::from_secs(2)).unwrap();
        assert_eq!(got, ShowMeRequest::default());
        server.shutdown();
    }

    #[test]
    fn request_encode_decode_roundtrip() {
        let req = ShowMeRequest {
            path: Some("C:\\macros\\a b.mcr".into()),
            autoplay: true,
            autoclose: true,
            scheduler: false,
        };
        assert_eq!(ShowMeRequest::decode(&req.encode()), req);
        assert_eq!(ShowMeRequest::decode("\n\n"), ShowMeRequest::default());
    }

    #[test]
    fn port_is_deterministic_and_in_dynamic_range() {
        let p1 = port_for_mutex(RECORDER_MUTEX_NAME);
        let p2 = port_for_mutex(RECORDER_MUTEX_NAME);
        assert_eq!(p1, p2);
        assert!((49152..=65535).contains(&p1));
        // Recorder and launcher should (very likely) differ.
        assert_ne!(p1, port_for_mutex(LAUNCHER_MUTEX_NAME));
    }

    #[test]
    fn parse_args_table() {
        // No args.
        let a = parse_launch_args(Vec::<String>::new());
        assert_eq!(a, LaunchArgs::default());

        // Plain .mcr shell open.
        let a = parse_launch_args(["app", "C:\\m\\test.mcr"]);
        assert_eq!(a.file.as_deref(), Some("C:\\m\\test.mcr"));
        assert!(!is_autoplay_file_on_start(&a, false));
        assert!(!is_autoclose_after_playback(&a, false));

        // /a enables autoplay; /c autoclose; /sched blocks autoplay.
        let a = parse_launch_args(["app", "x.mcr", "/a", "/c"]);
        assert!(is_autoplay_file_on_start(&a, false));
        assert!(is_autoclose_after_playback(&a, false));

        let a = parse_launch_args(["app", "x.mcr", "/a", "/sched"]);
        assert!(!is_autoplay_file_on_start(&a, false));
        assert!(a.scheduler_flag);

        // AutoPlayShellOpen setting substitutes for /a.
        let a = parse_launch_args(["app", "x.MCR"]);
        assert!(is_autoplay_file_on_start(&a, true));

        // Quoted path and case-insensitive suffix.
        let a = parse_launch_args(["\"/tmp/My Macro.MCR\""]);
        assert_eq!(a.file.as_deref(), Some("/tmp/My Macro.MCR"));

        // Headless --play.
        let a = parse_launch_args(["--play", "/tmp/x.mcr"]);
        assert_eq!(a.headless_play.as_deref(), Some("/tmp/x.mcr"));

        // Second-instance forwarding request mirrors C# LastOpenFile.
        let a = parse_launch_args(["app", "d.mcr", "/a"]);
        let req = request_for_second_instance(&a);
        assert_eq!(req.path.as_deref(), Some("d.mcr"));
        assert!(req.autoplay);
        assert!(!req.autoclose);
        assert!(!req.scheduler);

        // Second instance with no .mcr -> empty path request.
        let a = parse_launch_args(["app"]);
        assert_eq!(request_for_second_instance(&a).path, None);
    }
}
