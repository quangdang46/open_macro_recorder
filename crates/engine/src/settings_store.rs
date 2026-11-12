//! Persistence for [`Settings`] and the recent-files list.
//!
//! internal notes.md E1: JSON store on all platforms at
//! `<config dir>/OpenMacroRecorder/` (`settings.json` + `recent.json`),
//! keeping the C# `SettingsData` key names. On Windows a one-time
//! `HKCU\Software\OpenMacroRecorder\Macro Recorder` import should run before the first
//! JSON load — see [`import_windows_registry_settings`].
//!
//! C# compatibility notes (`Settings.Load`/`Save`, `MainForm.AddRecent`):
//! - Missing or corrupt files fall back to defaults / an empty list; the
//!   original swallows all I/O errors, so loads are infallible here.
//! - `WindowTop/Left/Width/Height` persist in JSON like every other
//!   setting — C# keeps them in the same registry key as the rest of
//!   `Settings`, and JSON is our single store (see the field comment on
//!   [`Settings`]).
//! - The `PausePlayKey == 19 -> P+Ctrl` migration is a registry-path quirk
//!   in C#; we apply it on every JSON load since JSON is our only store.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::settings::Settings;
use crate::HotkeyModifiers;

/// Registry key the original and the C# port use on Windows; the JSON
/// store mirrors its layout under the platform config dir.
const APP_DIR_NAME: &str = "OpenMacroRecorder";
const SETTINGS_FILE: &str = "settings.json";
const RECENT_FILE: &str = "recent.json";

/// Original recent-files cap (`RecentFile1..5`).
pub const MAX_RECENT_FILES: usize = 5;

/// `<config>/OpenMacroRecorder` — `BaseDirs::config_dir()` maps to
/// `%AppData%` (Roaming) on Windows, `~/Library/Application Support` on
/// macOS and `$XDG_CONFIG_HOME`/`~/.config` on Linux, matching
/// `Environment.SpecialFolder.ApplicationData` semantics.
pub fn config_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.config_dir().join(APP_DIR_NAME))
}

pub fn settings_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join(SETTINGS_FILE))
}

pub fn recent_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join(RECENT_FILE))
}

/// Load settings from the platform path. Missing file, unreadable file or
/// parse error all yield [`Settings::default`] (C# `Load` catches
/// everything and keeps defaults; no backup is kept).
pub fn load_settings() -> Settings {
    match settings_path() {
        Some(path) => load_settings_from(&path),
        None => Settings::default(),
    }
}

/// Load settings from `path` with the same fallbacks as [`load_settings`].
pub fn load_settings_from(path: &Path) -> Settings {
    let mut settings = match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<Settings>(&text).unwrap_or_default(),
        Err(_) => Settings::default(),
    };
    apply_pause_play_key_migration(&mut settings);
    settings
}

/// Write `settings` as JSON to the platform path, creating the config
/// directory. Returns the I/O error instead of swallowing it like the C#
/// `Save` does, so callers can log failures.
pub fn save_settings(settings: &Settings) -> io::Result<()> {
    match settings_path() {
        Some(path) => save_settings_to(&path, settings),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no platform config directory",
        )),
    }
}

/// Write `settings` to `path` as compact JSON (same shape as C#
/// `JsonSerializer.Serialize(new SettingsData { .. })`).
pub fn save_settings_to(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string(settings)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(path, json)
}

/// Original migration (Settings.cs static ctor, registry path): a stored
/// `PausePlayKey == 19` (Pause/Break) is reset to `P` + Ctrl.
fn apply_pause_play_key_migration(settings: &mut Settings) {
    if settings.pause_play_key == 19 {
        settings.pause_play_key = 0x50; // P
        settings.pause_play_key_mod = HotkeyModifiers::CONTROL;
    }
}

// ---------------- recent files ----------------

/// Recent files in menu order (`RecentFile1..5`). Missing or corrupt
/// storage yields an empty list; entries beyond [`MAX_RECENT_FILES`] are
/// dropped.
pub fn load_recent_files() -> Vec<String> {
    match recent_path() {
        Some(path) => load_recent_files_from(&path),
        None => Vec::new(),
    }
}

pub fn load_recent_files_from(path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut files: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
    files.truncate(MAX_RECENT_FILES);
    files
}

pub fn save_recent_files(files: &[String]) -> io::Result<()> {
    match recent_path() {
        Some(path) => save_recent_files_to(&path, files),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no platform config directory",
        )),
    }
}

pub fn save_recent_files_to(path: &Path, files: &[String]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let json =
        serde_json::to_string(files).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(path, json)
}

/// Port of `MainForm.AddRecent`'s `MoveToTop` quirk — NOT a true MRU:
/// - already first: unchanged;
/// - present at index `idx > 0`: **swap** slots 0 and `idx`;
/// - absent: appended at the end, or — when the list is full — the last
///   entry is dropped and the path inserted at index 0.
pub fn add_recent_file(files: &mut Vec<String>, path: &str) {
    match files.iter().position(|f| f == path) {
        Some(0) => {}
        Some(idx) => files.swap(0, idx),
        None => {
            if files.len() >= MAX_RECENT_FILES {
                files.pop();
                files.insert(0, path.to_string());
            } else {
                files.push(path.to_string());
            }
        }
    }
}

/// Convenience: load, record `path`, save. I/O errors are swallowed like
/// the C# `AddRecent` (the in-memory list is still updated).
pub fn record_recent_file(path: &str) {
    let mut files = load_recent_files();
    add_recent_file(&mut files, path);
    let _ = save_recent_files(&files);
}

/// E1 one-time import: on Windows, copy `HKCU\Software\OpenMacroRecorder\Macro
/// Recorder` values into the JSON store before first load. Implemented by
/// the Windows backend bead (needs `winreg`); until then Windows uses the
/// JSON path like every other platform.
#[cfg(windows)]
pub fn import_windows_registry_settings(_settings: &mut Settings) {
    // TODO(windows-backend): read HKCU values once, mark imported.
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(name: &str) -> PathBuf {
        // `name` must be unique per test: the dir is keyed on it so
        // parallel tests never share a file.
        let dir = std::env::temp_dir().join(format!(
            "openrecorder-engine-test-{}-{}",
            std::process::id(),
            name
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("data.json")
    }

    #[test]
    fn defaults_match_csharp_table() {
        let s = Settings::default();
        assert_eq!(s.number_of_playbacks, 1);
        assert_eq!(s.playback_speed, 5);
        assert!(!s.pause_on_mouse && !s.block_input_on_playback);
        assert!(!s.dont_restore_mouse_position_after_playback);
        assert!(!s.hide_play_wnd && !s.playback_ignore_timeouts);
        assert!(s.enable_keyboard_recording && s.enable_mouse_recording);
        assert!(s.record_mouse_moves);
        assert!(!s.record_mouse_offsets && !s.record_relative_mouse_coords);
        assert!(!s.invert_mouse_buttons && !s.hide_recording_confirmation);
        assert_eq!(s.abort_play_key, 0x51);
        assert_eq!(s.pause_play_key, 0x50);
        assert_eq!(s.record_key, 0x52);
        assert_eq!(s.abort_play_key_mod, HotkeyModifiers::CONTROL);
        assert_eq!(s.pause_play_key_mod, HotkeyModifiers::CONTROL);
        assert_eq!(s.record_key_mod, HotkeyModifiers::CONTROL);
        assert_eq!(
            s.step_by_step_play_key_mod,
            HotkeyModifiers::CONTROL | HotkeyModifiers::ALT
        );
        assert_eq!(s.step_by_step_play_key, 0x79);
        assert_eq!(s.abort_rec_key, 0x51);
        assert_eq!(s.abort_rec_key_mod, HotkeyModifiers::CONTROL);
        assert!(!s.auto_close_shell_open && !s.play_rec_forms_on_the_right);
        assert!(!s.start_maximized && !s.disable_startup_screen);
        assert!(!s.spy_mode && !s.auto_play_shell_open);
        assert!(s.standart_toolbar && s.insert_toolbar && s.check_for_updates);
        assert_eq!(s.window_top, -1);
        assert_eq!(s.window_left, -1);
        assert_eq!(s.window_width, -1);
        assert_eq!(s.window_height, -1);
    }

    #[test]
    fn missing_file_yields_defaults() {
        // temp_file creates the dir but never writes data.json.
        let path = temp_file("missing");
        assert_eq!(
            serde_json::to_string(&load_settings_from(&path)).unwrap(),
            serde_json::to_string(&Settings::default()).unwrap()
        );
    }

    #[test]
    fn corrupt_file_yields_defaults() {
        let path = temp_file("corrupt");
        fs::write(&path, b"{ not json !!!").unwrap();
        let loaded = load_settings_from(&path);
        assert_eq!(loaded.playback_speed, Settings::default().playback_speed);
        assert_eq!(loaded.pause_play_key, 0x50);
    }

    #[test]
    fn pause_play_key_19_migration() {
        let path = temp_file("migration");
        fs::write(&path, br#"{"PausePlayKey":19,"PausePlayKeyMod":0}"#).unwrap();
        let loaded = load_settings_from(&path);
        assert_eq!(loaded.pause_play_key, 0x50);
        assert_eq!(loaded.pause_play_key_mod, HotkeyModifiers::CONTROL);
        // Other keys untouched by the migration.
        assert_eq!(loaded.abort_play_key, 0x51);
    }

    #[test]
    fn json_round_trip_persists_window_geometry() {
        let mut s = Settings::default();
        s.playback_speed = 9;
        s.window_top = 100;
        s.window_width = 800;
        let path = temp_file("roundtrip");
        save_settings_to(&path, &s).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"WindowTop\":100"));
        assert!(text.contains("\"WindowWidth\":800"));
        assert!(text.contains("\"PlaybackSpeed\":9"));

        let loaded = load_settings_from(&path);
        assert_eq!(loaded.playback_speed, 9);
        assert_eq!(loaded.window_top, 100);
        assert_eq!(loaded.window_width, 800);
    }

    #[test]
    fn serde_default_keeps_window_defaults_on_empty_object() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.window_top, -1);
        assert_eq!(s.window_height, -1);
        assert_eq!(s.number_of_playbacks, 1);
    }

    #[test]
    fn recent_files_swap_to_front_quirk() {
        let mut files = vec![
            "a".to_string(),
            "b".to_string(),
            "c".to_string(),
            "d".to_string(),
            "e".to_string(),
        ];
        // Present at idx>0: swap slots 0 and idx — not a true move-to-front.
        add_recent_file(&mut files, "d");
        assert_eq!(files, vec!["d", "b", "c", "a", "e"]);
        // Already first: no-op.
        add_recent_file(&mut files, "d");
        assert_eq!(files[0], "d");
        // Full list + new path: last entry ("e") dropped, insert at 0.
        add_recent_file(&mut files, "new");
        assert_eq!(files, vec!["new", "d", "b", "c", "a"]);
        // Not full + new path: appended at END.
        let mut short = vec!["x".to_string(), "y".to_string()];
        add_recent_file(&mut short, "z");
        assert_eq!(short, vec!["x", "y", "z"]);
    }

    #[test]
    fn recent_files_round_trip_and_corrupt() {
        let path = temp_file("recent");
        assert!(load_recent_files_from(&path).is_empty());
        let files = vec!["/a.mcr".to_string(), "/b.mcr".to_string()];
        save_recent_files_to(&path, &files).unwrap();
        assert_eq!(load_recent_files_from(&path), files);
        // Corrupt -> empty.
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(b"garbage").unwrap();
        assert!(load_recent_files_from(&path).is_empty());
        // Over-cap lists are truncated to 5.
        let many: Vec<String> = (0..8).map(|i| format!("f{i}")).collect();
        save_recent_files_to(&path, &many).unwrap();
        assert_eq!(load_recent_files_from(&path).len(), MAX_RECENT_FILES);
    }
}
