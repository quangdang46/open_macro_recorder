//! Runtime font registration for faces that ship with Windows but not
//! macOS. `main_window.slint` requests "Segoe UI" for the RECORD/PLAY
//! toolbar labels (designer Font overrides in `MainForm.cs`); without a
//! registered face the text falls back to an arbitrary system font.
//!
//! We probe well-known font dirs — including Wine prefixes and bundled
//! Wine `.app`s that carry the real `segoeui.ttf` — and register whatever
//! is found into Slint's shared fontique collection. Missing fonts are
//! not an error: the family simply stays unresolved and Slint falls back
//! exactly as before.

use std::path::PathBuf;
use std::sync::Arc;

/// Directories that may contain Windows font files, in probe order.
fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/Library/Fonts"),
        PathBuf::from("/System/Library/Fonts"),
        PathBuf::from("/System/Library/Fonts/Supplemental"),
    ];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join("Library/Fonts"));
        // Wine prefixes commonly carry the real Segoe UI files.
        dirs.push(home.join(".wine-mr/drive_c/windows/Fonts"));
        dirs.push(home.join(".wine/drive_c/windows/Fonts"));
    }
    // Bundled Wine builds keep Windows fonts under share/wine/fonts
    // inside the .app (e.g. MetaTrader's shared Wine ships segoeui.ttf).
    if let Ok(apps) = std::fs::read_dir("/Applications") {
        for app in apps.flatten() {
            let path = app.path();
            if path.extension().and_then(|e| e.to_str()) != Some("app") {
                continue;
            }
            dirs.push(path.join("Contents/SharedSupport/wine/share/wine/fonts"));
            dirs.push(path.join("Contents/Resources/wine/share/wine/fonts"));
        }
    }
    // The verification reference's Wine Staging build keeps its fonts here.
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(
            "Projects/OpenMacroRecorder-verify/Wine Staging.app/Contents/Resources/wine/share/wine/fonts",
        ));
    }
    dirs
}

/// Register every `segoe*.ttf` found on disk into Slint's shared font
/// collection. Returns the number of font files registered; 0 means the
/// family stays unresolved and Slint uses its normal fallback.
pub fn register_segoe_ui() -> usize {
    use slint::fontique_011::fontique;
    let mut registered = 0;
    for dir in candidate_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !name.to_ascii_lowercase().starts_with("segoe") || !name.ends_with(".ttf") {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            let blob = fontique::Blob::new(Arc::new(data));
            let mut collection = slint::fontique_011::shared_collection();
            collection.register_fonts(blob, None);
            registered += 1;
        }
    }
    registered
}

/// Whether a genuine `Microsoft Sans Serif`/`micross` face exists on
/// disk — checked by filename in the system font dirs (fontique family
/// queries can't run before registration completes).
fn real_ms_sans_serif_present() -> bool {
    const NAMES: &[&str] = &["microsoft sans serif.ttf", "micross.ttf", "microssbd.ttf"];
    // Same search space as `candidate_dirs` — a user- or Wine-installed
    // real face must also suppress the Tahoma override.
    let mut dirs = vec![
        PathBuf::from("/System/Library/Fonts/Supplemental"),
        PathBuf::from("/Library/Fonts"),
        PathBuf::from("/System/Library/Fonts"),
    ];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join("Library/Fonts"));
        dirs.push(home.join(".wine-mr/drive_c/windows/Fonts"));
        dirs.push(home.join(".wine/drive_c/windows/Fonts"));
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(|n| n.to_ascii_lowercase()) else {
                continue;
            };
            if NAMES.contains(&name.as_str()) {
                return true;
            }
        }
    }
    false
}

/// Register `tahoma*.ttf` faces under the family name "Microsoft Sans
/// Serif". WinForms dialogs and the command list request MS Sans Serif;
/// macOS has no such face so Slint was falling back to an unrelated
/// system font. Wine substitutes MS Sans Serif with Tahoma (matching
/// metrics), so presenting Tahoma under the requested family name makes
/// our rasterization track the reference's. `tahomabd` carries the bold
/// weight so fontique matches it for bold runs automatically.
///
/// Skipped entirely when the REAL `Microsoft Sans Serif` face is
/// present (macOS ships `MSSansSerif.ttf` under
/// `/System/Library/Fonts/Supplemental`): registering Tahoma under the
/// same family name would give fontique two claimants and could
/// silently re-break the round-24 font fix.
/// Returns the number of font files registered.
pub fn register_ms_sans_serif() -> usize {
    use slint::fontique_011::fontique::{self, FontInfoOverride};
    if real_ms_sans_serif_present() {
        return 0;
    }
    let mut registered = 0;
    for dir in candidate_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !name.to_ascii_lowercase().starts_with("tahoma") || !name.ends_with(".ttf") {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            let blob = fontique::Blob::new(Arc::new(data));
            let override_info = FontInfoOverride {
                family_name: Some("Microsoft Sans Serif"),
                ..Default::default()
            };
            let mut collection = slint::fontique_011::shared_collection();
            collection.register_fonts(blob, Some(override_info));
            registered += 1;
        }
    }
    registered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_dirs_are_absolute_and_unique() {
        let dirs = candidate_dirs();
        assert!(!dirs.is_empty());
        assert!(dirs.iter().all(|d| d.is_absolute()));
        let mut deduped = dirs.clone();
        deduped.sort();
        deduped.dedup();
        assert_eq!(deduped.len(), dirs.len());
    }
}
