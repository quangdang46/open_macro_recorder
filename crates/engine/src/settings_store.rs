//! Persistence for [`Settings`] and the recent-files list.
//!
//! internal notes.md E1: JSON store on all platforms at
//! `<config dir>/OpenMacroRecorder/` (`settings.json` + `recent.json`),
//! keeping the C# `SettingsData` key names. On Windows a one-time
//! `HKCU\Software\OpenMacroRecorder\Macro Recorder` import runs when the JSON files
//! do not exist yet (see the "Windows registry import" section).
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
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::settings::Settings;
use crate::HotkeyModifiers;

/// Registry key the original and the C# port use on Windows; the JSON
/// store mirrors its layout under the platform config dir.
const APP_DIR_NAME: &str = "OpenMacroRecorder";
const SETTINGS_FILE: &str = "settings.json";
const RECENT_FILE: &str = "recent.json";
const LICENSE_FILE: &str = "license.json";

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

pub fn license_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join(LICENSE_FILE))
}

/// Load settings from the platform path. Missing file, unreadable file or
/// parse error all yield [`Settings::default`] (C# `Load` catches
/// everything and keeps defaults; no backup is kept).
pub fn load_settings() -> Settings {
    match settings_path() {
        Some(path) => {
            // E1 one-time import: a missing JSON store on Windows means
            // first run of the port — pull `HKCU\Software\OpenMacroRecorder\Macro
            // Recorder` once and persist it so later loads stay JSON.
            // A present-but-CORRUPT file also triggers the import: the
            // xplat non-atomic save could leave torn JSON that would
            // otherwise shadow the HKCU values forever.
            #[cfg(windows)]
            let registry_shadowed = match fs::read_to_string(&path) {
                Ok(text) => serde_json::from_str::<Settings>(&text).is_err(),
                Err(_) => true,
            };
            #[cfg(windows)]
            if registry_shadowed {
                if let Some(mut imported) = import_windows_registry_settings() {
                    apply_pause_play_key_migration(&mut imported);
                    let _ = save_settings_to(&path, &imported);
                    return imported;
                }
            }
            load_settings_from(&path)
        }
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

/// Write `json` to `path` via a UNIQUE sibling tmp file + rename — a
/// crash mid-write leaves the previous store intact instead of a torn
/// JSON file (the original's per-value registry writes were crash-safe
/// per value; the JSON stores need the same guarantee). The tmp name is
/// unique per writer (pid + counter + nanos): a fixed `<name>.tmp`
/// sibling lets two concurrent writers interleave tmp content -> torn
/// JSON -> full defaults on next load.
pub fn write_json_atomic(path: &Path, json: &str) -> io::Result<()> {
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(
        ".tmp.{}.{:x}.{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let tmp = PathBuf::from(tmp);
    // Owner-only on unix: license.json holds Email+Code — the analogue
    // of the C# HKCU per-user ACL. Applied uniformly to every JSON store
    // (harmless for settings/recent); `mode` only applies at creation,
    // which the unique tmp name guarantees.
    let mut opts = fs::OpenOptions::new();
    // `create_new` not `create`: a (theoretical) tmp-name collision must
    // error rather than silently truncate another writer's tmp file.
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    let write_result = file
        .write_all(json.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    // Any failure leaves an orphaned tmp file — remove it so repeated
    // failures can't accumulate litter in the config dir.
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
        write_result?;
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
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
    write_json_atomic(path, &json)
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
        Some(path) => {
            // Same shadowing guard as `load_settings`/`load_license`: a
            // present-but-corrupt recent.json must not hide valid HKCU
            // `RecentFile1..5` values forever.
            #[cfg(windows)]
            let registry_shadowed = match fs::read_to_string(&path) {
                Ok(text) => serde_json::from_str::<Vec<String>>(&text).is_err(),
                Err(_) => true,
            };
            #[cfg(windows)]
            if registry_shadowed {
                let files = import_windows_registry_recent_files();
                if !files.is_empty() {
                    let _ = save_recent_files_to(&path, &files);
                    return files;
                }
            }
            load_recent_files_from(&path)
        }
        None => Vec::new(),
    }
}

pub fn load_recent_files_from(path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut files: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
    // C# `RecentFiles()` skips `IsNullOrEmpty` entries — a hand-edited
    // `[""]` must not produce a phantom menu row.
    files.retain(|f| !f.is_empty());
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
    write_json_atomic(path, &json)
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

// ---------------- license record ----------------
//
// C# `LicenseChecker` persists `Email`/`Code` as values under
// `HKCU\Software\OpenMacroRecorder\Macro Recorder` — the SAME registry key the
// settings import reads, but a separate JSON file here so the
// `SettingsData` schema stays untouched. JSON keys keep the C# value
// names (`Email`/`Code`).

/// Stored license credentials (`LicenseChecker._username`/`_serial`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct LicenseRecord {
    pub email: String,
    pub code: String,
}

/// Load the stored license. Missing/corrupt file -> empty record
/// (unregistered). On Windows a missing OR corrupt `license.json`
/// triggers a one-time `Email`/`Code` import from the HKCU key,
/// mirroring the settings/recent-files import (a torn file must not
/// shadow valid registry credentials forever).
pub fn load_license() -> LicenseRecord {
    match license_path() {
        Some(path) => {
            // Same shadowing guard as `load_settings`: a present-but-
            // CORRUPT license.json would otherwise hide valid HKCU
            // `Email`/`Code` values forever.
            #[cfg(windows)]
            let registry_shadowed = match fs::read_to_string(&path) {
                Ok(text) => serde_json::from_str::<LicenseRecord>(&text).is_err(),
                Err(_) => true,
            };
            #[cfg(windows)]
            if registry_shadowed {
                if let Some(imported) = import_windows_registry_license() {
                    let _ = save_license_to(&path, &imported);
                    return imported;
                }
            }
            load_license_from(&path)
        }
        None => LicenseRecord::default(),
    }
}

pub fn load_license_from(path: &Path) -> LicenseRecord {
    let Ok(text) = fs::read_to_string(path) else {
        return LicenseRecord::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_license(record: &LicenseRecord) -> io::Result<()> {
    match license_path() {
        Some(path) => save_license_to(&path, record),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no platform config directory",
        )),
    }
}

pub fn save_license_to(path: &Path, record: &LicenseRecord) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let json =
        serde_json::to_string(record).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    // Email+Code credentials: `write_json_atomic` creates the tmp file
    // mode 0600 on unix (HKCU per-user ACL analogue) before the rename.
    write_json_atomic(path, &json)
}

// ---------------- Windows registry import (E1) ----------------

/// `HKCU\Software\OpenMacroRecorder\Macro Recorder` — the original's only store.
#[cfg(windows)]
const REGISTRY_SUBKEY: &str = r"Software\OpenMacroRecorder\Macro Recorder";

#[cfg(windows)]
fn registry_key() -> Option<winreg::RegKey> {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(REGISTRY_SUBKEY)
        .ok()
}

/// `RegistryKey.GetValue(name, default)` + `(int)` cast — .NET stores
/// ints as REG_DWORD; REG_SZ numerals are accepted for foreign writers.
#[cfg(windows)]
fn reg_i32(key: &winreg::RegKey, name: &str, default: i32) -> i32 {
    reg_i32_opt(key, name).unwrap_or(default)
}

#[cfg(windows)]
fn reg_i32_opt(key: &winreg::RegKey, name: &str) -> Option<i32> {
    if let Ok(v) = key.get_value::<u32, _>(name) {
        return Some(v as i32);
    }
    if let Ok(v) = key.get_value::<u64, _>(name) {
        return i32::try_from(v).ok();
    }
    key.get_value::<String, _>(name)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
}

/// `Convert.ToBoolean(GetValue(name, default))` — bools land as
/// REG_DWORD 0/1 via `SetValue`; REG_SZ "true"/"false" also parses.
#[cfg(windows)]
fn reg_bool(key: &winreg::RegKey, name: &str, default: bool) -> bool {
    if let Some(v) = reg_i32_opt(key, name) {
        return v != 0;
    }
    if let Ok(s) = key.get_value::<String, _>(name) {
        return matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes");
    }
    default
}

/// Read `Settings.Load`'s registry table verbatim — every `GetValue`
/// default mirrored, including the `HideRecordingConfimation` typo and
/// the `PausePlayKey == 19` migration. Window geometry uses `-1` (unset)
/// for missing values: the C# screen-relative defaults are computed at
/// apply time, which our `-1` sentinel already reproduces.
#[cfg(windows)]
fn import_windows_registry_settings() -> Option<Settings> {
    let key = registry_key()?;
    let ctrl = HotkeyModifiers::CONTROL.0;
    let alt_ctrl = HotkeyModifiers::ALT.0 | HotkeyModifiers::CONTROL.0;
    let mut s = Settings {
        playback_speed: reg_i32(&key, "PlaybackSpeed", 5),
        record_mouse_moves: reg_bool(&key, "RecordMouseMoves", true),
        number_of_playbacks: reg_i32(&key, "NumberOfPlaybacks", 1),
        auto_play_shell_open: reg_bool(&key, "AutoPlayShellOpen", false),
        enable_keyboard_recording: reg_bool(&key, "EnableKeyboardRecording", true),
        enable_mouse_recording: reg_bool(&key, "EnableMouseRecording", true),
        auto_close_shell_open: reg_bool(&key, "AutoCloseShellOpen", false),
        start_maximized: reg_bool(&key, "StartMaximized", false),
        abort_play_key: reg_i32(&key, "AbortPlayKey", 81),
        abort_play_key_mod: HotkeyModifiers(reg_i32(&key, "AbortPlayKeyMod", ctrl)),
        abort_rec_key: reg_i32(&key, "AbortRecKey", 81),
        abort_rec_key_mod: HotkeyModifiers(reg_i32(&key, "AbortRecKeyMod", ctrl)),
        pause_play_key: reg_i32(&key, "PausePlayKey", 80),
        pause_play_key_mod: HotkeyModifiers(reg_i32(&key, "PausePlayKeyMod", ctrl)),
        record_key: reg_i32(&key, "RecordKey", 82),
        record_key_mod: HotkeyModifiers(reg_i32(&key, "RecordKeyMod", ctrl)),
        step_by_step_play_key: reg_i32(&key, "StepByStepPlayKey", 121),
        step_by_step_play_key_mod: HotkeyModifiers(reg_i32(&key, "StepByStepPlayKeyMod", alt_ctrl)),
        spy_mode: reg_bool(&key, "SpyMode", false),
        standart_toolbar: reg_bool(&key, "StandartToolbar", true),
        insert_toolbar: reg_bool(&key, "InsertToolbar", true),
        playback_ignore_timeouts: reg_bool(&key, "PlaybackIgnoreTimeouts", false),
        hide_play_wnd: reg_bool(&key, "HidePlayWnd", false),
        dont_restore_mouse_position_after_playback: reg_bool(
            &key,
            "DontRestoreMousePositionAfterPlayback",
            false,
        ),
        record_relative_mouse_coords: reg_bool(&key, "RecordRelativeMouseCoords", false),
        record_mouse_offsets: reg_bool(&key, "RecordMouseOffsets", false),
        invert_mouse_buttons: reg_bool(&key, "InvertMouseButtons", false),
        pause_on_mouse: reg_bool(&key, "PauseOnMouse", false),
        block_input_on_playback: reg_bool(&key, "BlockInputOnPlayback", false),
        disable_startup_screen: reg_bool(&key, "DisableStartupScreen", false),
        check_for_updates: reg_bool(&key, "CheckForUpdates", true),
        play_rec_forms_on_the_right: reg_bool(&key, "PlayRecFormsOnTheRight", false),
        // Registry keeps the original "Confimation" typo; JSON does not.
        hide_recording_confirmation: reg_bool(&key, "HideRecordingConfimation", false),
        window_top: reg_i32_opt(&key, "WindowTop").unwrap_or(-1),
        window_left: reg_i32_opt(&key, "WindowLeft").unwrap_or(-1),
        window_width: reg_i32_opt(&key, "WindowWidth").unwrap_or(-1),
        window_height: reg_i32_opt(&key, "WindowHeight").unwrap_or(-1),
        ..Settings::default()
    };
    // `Settings.Load` migrates PausePlayKey==19 right after reading.
    apply_pause_play_key_migration(&mut s);
    Some(s)
}

/// One `Hotkey{n}` row as read by the launcher's
/// `LoadHotkeysFromRegistry` — `(key VK, modifiers, path, enabled)`.
pub type LauncherHotkeyRow = (i32, i32, String, bool);

/// `MacroHotkeyCollection.LoadHotkeysFromRegistry` — reads
/// `Hotkey{n}key/modifier/path/enabled` under the same HKCU key until
/// `Hotkey{n}key` is missing or `-1` (the C# `for(;;num++)` break).
/// `None` off Windows or when the subkey is absent. The reference
/// `MacroHotkeyCollection.LoadHotkeysFromRegistry` calls
/// `OpenSubKey(...).GetValue(...)` UNGUARDED — an absent subkey NREs
/// there; we return `None` instead (callers treat `None` as "no
/// import" and fall back to the JSON/default store, equivalent for
/// the empty case).
#[cfg(windows)]
pub fn import_windows_launcher_hotkeys() -> Option<Vec<LauncherHotkeyRow>> {
    let key = registry_key()?;
    let mut rows = Vec::new();
    for num in 1usize.. {
        let vk = reg_i32(&key, &format!("Hotkey{num}key"), -1);
        if vk == -1 {
            break;
        }
        // C# `GetValue(name, -1)` + `Convert.ToInt32` — missing or
        // non-numeric modifier lands as -1 (all modifier bits set).
        let modifier = reg_i32(&key, &format!("Hotkey{num}modifier"), -1);
        // Tolerant divergence: C# `GetValue(name)` + `.ToString()` keeps
        // non-string values (e.g. a DWORD path); `get_value::<String>`
        // drops them to "" — garbage-in edge only.
        let path = key
            .get_value::<String, _>(&format!("Hotkey{num}path"))
            .unwrap_or_default();
        let enabled = reg_i32(&key, &format!("Hotkey{num}enabled"), 1) == 1;
        rows.push((vk, modifier, path, enabled));
    }
    Some(rows)
}

#[cfg(not(windows))]
pub fn import_windows_launcher_hotkeys() -> Option<Vec<LauncherHotkeyRow>> {
    None
}

/// `MacroHotkeyCollection.SaveHotkeysToRegistry` — deletes
/// `Hotkey1`–`Hotkey255` values, then writes the current entries at
/// `Hotkey{n}` (n = index+1, `enabled` as DWORD 1/0 like C#'s int
/// `SetValue`). No-op off Windows or when the key can't be created.
#[cfg(windows)]
pub fn export_windows_launcher_hotkeys(rows: &[LauncherHotkeyRow]) {
    let Ok((key, _)) =
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(REGISTRY_SUBKEY)
    else {
        return;
    };
    for num in 1..256usize {
        for suffix in ["key", "modifier", "path", "enabled"] {
            let _ = key.delete_value(format!("Hotkey{num}{suffix}"));
        }
    }
    for (i, (vk, mods, path, enabled)) in rows.iter().enumerate() {
        let n = i + 1;
        // C# `SetValue(name, int)` writes REG_DWORD; VK/modifier values
        // are non-negative in practice (`as u32` preserves the bits).
        let _ = key.set_value(format!("Hotkey{n}key"), &(*vk as u32));
        let _ = key.set_value(format!("Hotkey{n}modifier"), &(*mods as u32));
        let _ = key.set_value(format!("Hotkey{n}path"), path);
        let _ = key.set_value(format!("Hotkey{n}enabled"), &(*enabled as u32));
    }
}

#[cfg(not(windows))]
pub fn export_windows_launcher_hotkeys(_rows: &[LauncherHotkeyRow]) {}

/// Launcher `Settings` static ctor (reference
/// `MacroLauncher/MacroRecorder/Settings.cs`): `_startMinimized =
/// Convert.ToBoolean(GetValue("StartLauncherMinimized", true))` —
/// REG_DWORD 0/1 like every other C# bool value, default **true**.
/// `None` off Windows or when the subkey is absent; a present key with
/// no value yields `Some(true)` (the `GetValue` default).
#[cfg(windows)]
pub fn import_windows_launcher_minimized() -> Option<bool> {
    let key = registry_key()?;
    Some(reg_bool(&key, "StartLauncherMinimized", true))
}

#[cfg(not(windows))]
pub fn import_windows_launcher_minimized() -> Option<bool> {
    None
}

/// `Settings.StartMinimized` setter — `SetValue("StartLauncherMinimized",
/// value)` writes a C# bool as REG_DWORD 0/1, same as the other bool
/// values in this store. No-op off Windows or when the key can't be
/// created (the C# `CreateSubKey`+`SetValue` errors propagate; our
/// callers already log-and-continue like `export_windows_launcher_hotkeys`).
#[cfg(windows)]
pub fn export_windows_launcher_minimized(minimized: bool) {
    let Ok((key, _)) =
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(REGISTRY_SUBKEY)
    else {
        return;
    };
    // C# `SetValue(name, bool)` infers REG_DWORD; `as u32` keeps the
    // 0/1 bits identical to the `Hotkey{n}enabled` export above.
    let _ = key.set_value("StartLauncherMinimized", &(minimized as u32));
}

#[cfg(not(windows))]
pub fn export_windows_launcher_minimized(_minimized: bool) {}

/// `LicenseChecker` ctor: `GetValue("Email", "")` / `GetValue("Code", "")`
/// under the same `HKCU\Software\OpenMacroRecorder\Macro Recorder` key.
#[cfg(windows)]
fn import_windows_registry_license() -> Option<LicenseRecord> {
    let key = registry_key()?;
    let rec = LicenseRecord {
        email: key.get_value::<String, _>("Email").unwrap_or_default(),
        code: key.get_value::<String, _>("Code").unwrap_or_default(),
    };
    // Both empty -> nothing to import. Returning `None` avoids writing an
    // empty `license.json` that would shadow a later registry write.
    if rec.email.is_empty() && rec.code.is_empty() {
        return None;
    }
    Some(rec)
}

/// `RecentFiles.LoadFromRegistry` — `RecentFile1..5` in order, empties
/// skipped, cap [`MAX_RECENT_FILES`].
#[cfg(windows)]
fn import_windows_registry_recent_files() -> Vec<String> {
    let Some(key) = registry_key() else {
        return Vec::new();
    };
    (1..=MAX_RECENT_FILES as u32)
        .filter_map(|i| {
            // Same tolerant divergence as Hotkey{n}path above: C#
            // `GetValue(...).ToString()` accepts non-string values.
            key.get_value::<String, _>(&format!("RecentFile{i}"))
                .ok()
                .filter(|s| !s.is_empty())
        })
        .collect()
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
        let s = Settings {
            playback_speed: 9,
            window_top: 100,
            window_width: 800,
            ..Default::default()
        };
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
    fn license_record_round_trip() {
        let path = temp_file("license");
        assert_eq!(load_license_from(&path), LicenseRecord::default());
        let rec = LicenseRecord {
            email: "jane@example.com".to_string(),
            code: "QUJD-REVGRw==".to_string(),
        };
        save_license_to(&path, &rec).unwrap();
        // JSON keys mirror the C# registry value names.
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"Email\":\"jane@example.com\""));
        assert!(text.contains("\"Code\":\"QUJD-REVGRw==\""));
        assert_eq!(load_license_from(&path), rec);
        // Corrupt -> empty.
        fs::write(&path, b"garbage").unwrap();
        assert_eq!(load_license_from(&path), LicenseRecord::default());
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

    #[test]
    fn atomic_write_leaves_no_tmp_files() {
        let path = temp_file("atomic");
        save_settings_to(&path, &Settings::default()).unwrap();
        save_settings_to(&path, &Settings::default()).unwrap();
        // Unique per-writer tmp names are renamed away — no `.tmp*`
        // siblings may linger in the store dir.
        let leftovers = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        // Target is still valid JSON after repeated saves.
        assert_eq!(
            load_settings_from(&path).playback_speed,
            Settings::default().playback_speed
        );
    }

    #[cfg(unix)]
    #[test]
    fn json_stores_are_owner_only_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let settings = temp_file("mode-settings");
        save_settings_to(&settings, &Settings::default()).unwrap();
        let license = temp_file("mode-license");
        save_license_to(&license, &LicenseRecord::default()).unwrap();
        for p in [settings, license] {
            let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} mode {:o}", p.display(), mode);
        }
    }

    /// The `StartLauncherMinimized` registry round-trip can't touch HKCU
    /// in tests, so this asserts the cross-platform stub contract only:
    /// off Windows import is `None` (callers keep the JSON/default
    /// `start_minimized`) and export is a no-op that never fails.
    /// Windows-runtime verification needs a real HKCU key.
    #[test]
    fn launcher_minimized_import_export_stub_contract() {
        #[cfg(not(windows))]
        {
            assert_eq!(import_windows_launcher_minimized(), None);
            export_windows_launcher_minimized(false);
            export_windows_launcher_minimized(true);
        }
        // On Windows the functions exist with the same signatures; the
        // registry path itself is verified manually (HKCU writes are
        // process-global and unsafe to scribble on in unit tests).
    }

    /// `write_json_atomic` uses `create_new` on a unique tmp sibling —
    /// a SECOND write to the same path must still succeed (tmp names
    /// never collide with the just-renamed-away first tmp) and the
    /// target must hold the latest payload.
    #[test]
    fn atomic_second_write_to_same_path_succeeds() {
        let path = temp_file("atomic-second");
        write_json_atomic(&path, "{\"a\":1}").unwrap();
        write_json_atomic(&path, "{\"a\":2}").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"a\":2}");
        // And once more for good measure — the tmp counter keeps
        // incrementing across calls.
        write_json_atomic(&path, "{\"a\":3}").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"a\":3}");
    }
}
