//! OS-backend implementations of `PlatformHost` / `PlaybackHost`.
//!
//! - [`MockHost`]: recording fake for tests and dev tooling.
//! - [`HeadlessHost`]: `--play` / scheduled-run backend (C# `HeadlessHost.cs`).
//! - [`create_host`]: factory for the real per-OS backend (stub until the
//!   macOS/Windows backend beads land).

mod headless;
mod mock;

pub use headless::HeadlessHost;
pub use mock::{MockHost, MockInputWatch, RecordedCall};

use crate::host::{PlaybackHost, PlatformHost};

/// Factory for the platform backend used by the recorder UI and `--play`.
///
/// Per-OS backends (macOS screen/input, Windows LL hooks, …) are delivered
/// by their own beads; until then every OS gets a panic stub so callers can
/// be wired up against the trait surface today.
pub fn create_host() -> Box<dyn PlatformHost> {
    unimplemented!(
        "{} backend not yet implemented",
        std::env::consts::OS
    )
}

/// Playback-side host for runs without the recorder UI (`--play`, scheduled
/// tasks). The UI shell supplies its own `PlaybackHost` implementation; this
/// is the headless default.
pub fn create_playback_host() -> Box<dyn PlaybackHost> {
    Box::new(HeadlessHost::new())
}
