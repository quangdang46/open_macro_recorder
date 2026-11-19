//! OS-backend implementations of `PlatformHost` / `PlaybackHost`.
//!
//! - [`MockHost`]: recording fake for tests and dev tooling.
//! - [`HeadlessHost`]: `--play` / scheduled-run backend (C# `HeadlessHost.cs`).
//! - [`MacosHost`]: real macOS backend (input inject, hotkeys, capture,
//!   windows, clipboard — port of `MacOSBackend.cs`).
//! - [`create_host`]: factory for the real per-OS backend.

mod headless;
#[cfg(target_os = "macos")]
pub mod macos;
mod mock;
/// Shared `Host.ProcessExists` name matching used by the Windows and
/// macOS backends — compiled everywhere so the matcher is unit-testable
/// off both platforms.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub(crate) mod process_match;
#[cfg(windows)]
pub mod windows;
/// Pure helpers for the Windows backend — compiled on every OS so the
/// logic is unit-testable off-Windows (the Win32 calls stay cfg-gated in
/// `backends/windows/`). Consumers only exist on Windows, so silence
/// dead-code warnings elsewhere.
#[cfg_attr(not(windows), allow(dead_code))]
mod windows_pure;

pub use headless::HeadlessHost;
#[cfg(target_os = "macos")]
pub use macos::{
    MacInputRecorder, MacOsPlaybackHost, MacosHost, RecordedInputEvent, RecordedMouseButton,
    MACOS_SCROLL_UNITS_PER_NOTCH,
};
pub use mock::{MockHost, MockInputWatch, RecordedCall};
#[cfg(windows)]
pub use windows::{InputHook, RecordedInput, WinInputRecorder, WindowsHost};

use crate::host::{PlatformHost, PlaybackHost};

/// Factory for the platform backend used by the recorder UI and `--play`.
///
/// macOS returns [`MacosHost`]; other OSes still get a panic stub until
/// their backend beads land.
#[cfg(target_os = "macos")]
pub fn create_host() -> Box<dyn PlatformHost> {
    Box::new(MacosHost::new())
}

/// Factory for OSes without a real backend (Linux et al.) — the
/// original never shipped there, so any behavior is a port extension;
/// `HeadlessHost` keeps the UI alive with no-op OS services instead of
/// aborting at startup.
#[cfg(all(not(target_os = "macos"), not(windows)))]
pub fn create_host() -> Box<dyn PlatformHost> {
    Box::new(HeadlessHost::new())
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

/// .NET on Unix splits `ProcessStartInfo.Arguments` itself
/// (`ParseArgumentsIntoList`): whitespace separates, `"` groups, `\"` is a
/// literal quote, other backslashes are literal. An argument is emitted
/// even when it ends up empty (`a "" b` -> `["a", "", "b"]`), and an
/// unbalanced quote carries `inQuotes` into the next argument.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
pub(crate) fn split_arguments(args: &str) -> Vec<String> {
    let chars: Vec<char> = args.chars().collect();
    let mut out = Vec::new();
    let mut in_quotes = false;
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i == chars.len() {
            break;
        }
        let mut cur = String::new();
        while i < chars.len() && (in_quotes || !chars[i].is_whitespace()) {
            let c = chars[i];
            if c == '"' {
                in_quotes = !in_quotes;
            } else if c == '\\' && i + 1 < chars.len() && chars[i + 1] == '"' {
                cur.push('"');
                i += 1;
            } else {
                cur.push(c);
            }
            i += 1;
        }
        out.push(cur);
    }
    out
}
