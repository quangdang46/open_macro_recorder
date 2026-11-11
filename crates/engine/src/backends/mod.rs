//! OS-backend implementations of `PlatformHost` / `PlaybackHost`.
//!
//! - [`MockHost`]: recording fake for tests and dev tooling.
//! - [`HeadlessHost`]: `--play` / scheduled-run backend (C# `HeadlessHost.cs`).
//! - [`MacosHost`]: real macOS backend (input inject, hotkeys, capture,
//!   windows, clipboard — port of `MacOSBackend.cs`).
//! - [`create_host`]: factory for the real per-OS backend.

mod headless;
mod mock;
/// Pure helpers for the Windows backend — compiled on every OS so the
/// logic is unit-testable off-Windows (the Win32 calls stay cfg-gated in
/// `backends/windows/`). Consumers only exist on Windows, so silence
/// dead-code warnings elsewhere.
#[cfg_attr(not(windows), allow(dead_code))]
mod windows_pure;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

pub use headless::HeadlessHost;
pub use mock::{MockHost, MockInputWatch, RecordedCall};
#[cfg(target_os = "macos")]
pub use macos::{
    MacInputRecorder, MacOsPlaybackHost, MacosHost, RecordedInputEvent, RecordedMouseButton,
    MACOS_SCROLL_UNITS_PER_NOTCH,
};
#[cfg(windows)]
pub use windows::{InputHook, RecordedInput, WinInputRecorder, WindowsHost};

use crate::host::{PlaybackHost, PlatformHost};

/// Factory for the platform backend used by the recorder UI and `--play`.
///
/// macOS returns [`MacosHost`]; other OSes still get a panic stub until
/// their backend beads land.
#[cfg(target_os = "macos")]
pub fn create_host() -> Box<dyn PlatformHost> {
    Box::new(MacosHost::new())
}

/// Factory for the platform backend on OSes without a backend yet.
#[cfg(all(not(target_os = "macos"), not(windows)))]
pub fn create_host() -> Box<dyn PlatformHost> {
    unimplemented!(
        "{} backend not yet implemented",
        std::env::consts::OS
    )
}

/// Factory for the platform backend used by the recorder UI and `--play`.
#[cfg(windows)]
pub fn create_host() -> Box<dyn PlatformHost> {
    Box::new(WindowsHost::new())
}

/// Playback-side host for runs without the recorder UI (`--play`, scheduled
/// tasks). The UI shell supplies its own `PlaybackHost` implementation;
/// this is the platform default.
#[cfg(target_os = "macos")]
pub fn create_playback_host() -> Box<dyn PlaybackHost> {
    Box::new(MacOsPlaybackHost::new())
}

/// Playback-side host for non-macOS platforms (headless default).
#[cfg(not(target_os = "macos"))]
pub fn create_playback_host() -> Box<dyn PlaybackHost> {
    Box::new(HeadlessHost::new())
}
