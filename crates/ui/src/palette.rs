//! Glue between [`crate::insert_spec`] and `ui/palette_rail.slint`.
//!
//! The Slint component consumes `PaletteEntry`/`PaletteChild` structs whose
//! field names mirror [`PaletteEntryRow`]/[`PaletteChildRow`] below — the
//! ui-shell bead maps these rows onto the generated Slint types (loading
//! `icon` via [`icon_path`] + `slint::Image::load_from_path`).
//!
//! Row heights must stay in sync with `palette_rail.slint`:
//! rail rows are 28px (buttons/submenus) / 6px (separators), popup items
//! are 30px / 6px (WinForms `ToolStripMenuItem.Size.Height = 30`,
//! `ToolStripSeparator.Size.Height = 6` — `MainForm.cs` designer).

use crate::insert_spec::{clone_insert_spec, view_insert_spec, EntryKind, PaletteEntry};
use std::path::PathBuf;

/// Must match the `kind` ints in `ui/palette_rail.slint`.
pub const KIND_BUTTON: i32 = 0;
pub const KIND_SEPARATOR: i32 = 1;
pub const KIND_SUBMENU: i32 = 2;

// Row heights in px — keep in sync with palette_rail.slint.
// The C# rail is `LayoutStyle = (ToolStripLayoutStyle)2` = Flow: items
// that don't fit the strip height are clipped, not scrolled or overflowed.
// Separators are `ToolStripSeparator.Size = (57, 6)` in toolStrip2.
// MainForm AutoScaleDimensions 9x20 gives ~0.667 runtime scale, but
// ToolStrip item heights are image-driven (24px ImageScalingSize is not
// autoscaled) -> reference pitch measures ~31px; the 60px rail width is a
// real Control.Width and does scale -> ~40px.
pub const RAIL_ROW_HEIGHT: i32 = 31;
pub const RAIL_SEPARATOR_HEIGHT: i32 = 6;
pub const MENU_ITEM_HEIGHT: i32 = 30;
pub const MENU_SEPARATOR_HEIGHT: i32 = 6;

/// Row model for the rail's `entries` property (one per top-level spec entry).
#[derive(Clone, Debug)]
pub struct PaletteEntryRow {
    pub kind: i32,
    /// Empty for separators.
    pub label: String,
    /// `main_*` icon asset base name (no `.png`); empty => C# `icon00` default.
    pub icon_name: String,
    /// Verbatim tooltip text; empty => no tooltip.
    pub tip: String,
    /// Dispatch key for `insert-command`; empty for separators/submenus.
    pub action: String,
    /// Dropdown popup height in px (submenus only; see `menu_height`).
    pub menu_height: i32,
    /// Dropdown popup width in px — estimated from the longest child
    /// label (WinForms auto-sizes `ToolStripDropDownMenu` to content).
    pub menu_width: i32,
    pub children: Vec<PaletteChildRow>,
}

/// Row model for dropdown children (`PaletteChild` in the .slint file).
#[derive(Clone, Debug)]
pub struct PaletteChildRow {
    /// 0 = item, 1 = separator.
    pub kind: i32,
    pub label: String,
    pub tip: String,
    pub action: String,
}

fn entry_kind(e: &PaletteEntry) -> i32 {
    match e.kind {
        EntryKind::Button => KIND_BUTTON,
        EntryKind::Separator => KIND_SEPARATOR,
        EntryKind::Submenu => KIND_SUBMENU,
    }
}

fn menu_height(children: &[PaletteEntry]) -> i32 {
    // +2 for the popup's 1px border top+bottom (border-box): the C#
    // dropdown's designer height includes its own frame, and the rail
    // popup must match the menu popup heights (`sub-h` in main_window).
    children
        .iter()
        .map(|c| {
            if c.kind == EntryKind::Separator {
                MENU_SEPARATOR_HEIGHT
            } else {
                MENU_ITEM_HEIGHT
            }
        })
        .sum::<i32>()
        + 2
}

/// Popup width: the C# `ToolStripDropDownMenu` auto-sizes to content and
/// every designer child carries the measured `Size.Width` — carried on
/// `PaletteEntry::popup_w` verbatim. The char-count estimate remains only
/// as a fallback for entries without a recorded width.
fn menu_width(e: &PaletteEntry) -> i32 {
    if e.popup_w > 0 {
        return e.popup_w;
    }
    e.children
        .iter()
        .filter(|c| c.kind != EntryKind::Separator)
        .map(|c| c.label.unwrap_or_default().chars().count() as i32 * 7 + 52)
        .max()
        .unwrap_or(120)
        .clamp(120, 560)
}

fn child_row(c: &PaletteEntry) -> PaletteChildRow {
    PaletteChildRow {
        kind: if c.kind == EntryKind::Separator {
            KIND_SEPARATOR
        } else {
            KIND_BUTTON
        },
        label: c.label.unwrap_or_default().to_string(),
        tip: c.tip.unwrap_or_default().to_string(),
        action: c.action_id.unwrap_or_default().to_string(),
    }
}

fn entry_row(e: &PaletteEntry) -> PaletteEntryRow {
    PaletteEntryRow {
        kind: entry_kind(e),
        label: e.label.unwrap_or_default().to_string(),
        icon_name: e.icon.unwrap_or_default().to_string(),
        tip: e.tip.unwrap_or_default().to_string(),
        action: e.action_id.unwrap_or_default().to_string(),
        menu_height: menu_height(e.children),
        menu_width: menu_width(e),
        children: e.children.iter().map(child_row).collect(),
    }
}

/// Rows for the palette rail — `GetViewInsertSpec` (the rail shows the full
/// spec, including Image commands / Run C# code / Pause-Break).
pub fn palette_rows() -> Vec<PaletteEntryRow> {
    view_insert_spec().iter().map(entry_row).collect()
}

/// Rows for the Edit > Insert clone / context menu (`GetCloneInsertSpec`).
/// The menus bead consumes this for text labels; icons are unused there.
pub fn clone_rows() -> Vec<PaletteEntryRow> {
    clone_insert_spec().iter().map(entry_row).collect()
}

/// Total pixel height of the rail column — feed `PaletteRail.entries-height`
/// (the clipped column can't measure `for` delegates, slint#407).
pub fn rail_content_height(rows: &[PaletteEntryRow]) -> i32 {
    rows.iter()
        .map(|r| {
            if r.kind == KIND_SEPARATOR {
                RAIL_SEPARATOR_HEIGHT
            } else {
                RAIL_ROW_HEIGHT
            }
        })
        .sum()
}

/// Absolute path to a `main_*` icon asset (`assets/recorder/Icons/<name>.png`).
/// The C# `icon00` fallback has no `main_` asset; callers should substitute
/// a real asset or leave the image empty like the original does.
pub fn icon_path(icon_name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/recorder/Icons")
        .join(format!("{icon_name}.png"))
}

/// Rail-only icon path: prefers a pre-scaled `<name>_rail24.png` (24x24,
/// GDI+-matched resample of the 16x16 source) when present, else the 16px
/// source. Menus/toolbar/command list keep using [`icon_path`] directly.
fn rail_icon_path(icon_name: &str) -> PathBuf {
    let rail = icon_path(icon_name).with_file_name(format!("{icon_name}_rail24.png"));
    if rail.is_file() {
        rail
    } else {
        icon_path(icon_name)
    }
}

/// `MainWindow.palette-entries` model — the generated Slint `PaletteEntry`
/// structs with `main_*` icons decoded from `assets/recorder/Icons`. The
/// 24x24 `ImageScalingSize` equivalent happens in `palette_rail.slint`.
/// Icons are loaded once per call; callers should build this model once
/// and reuse the `ModelRc` rather than rebuilding per refresh.
pub fn palette_slint_entries() -> Vec<crate::PaletteEntry> {
    palette_rows()
        .iter()
        .map(|r| crate::PaletteEntry {
            kind: r.kind,
            label: r.label.as_str().into(),
            icon: if r.icon_name.is_empty() {
                slint::Image::default()
            } else {
                slint::Image::load_from_path(&rail_icon_path(&r.icon_name)).unwrap_or_default()
            },
            tip: r.tip.as_str().into(),
            action: r.action.as_str().into(),
            menu_height: r.menu_height,
            menu_width: r.menu_width,
            children: slint::ModelRc::new(slint::VecModel::from(
                r.children
                    .iter()
                    .map(|c| crate::PaletteChild {
                        kind: c.kind,
                        label: c.label.as_str().into(),
                        tip: c.tip.as_str().into(),
                        action: c.action.as_str().into(),
                    })
                    .collect::<Vec<_>>(),
            )),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rail_rows_match_spec_shape() {
        let rows = palette_rows();
        assert_eq!(rows.len(), 27);
        assert_eq!(rows.iter().filter(|r| r.kind != KIND_SEPARATOR).count(), 22);
        // Every dropdown carries a positive popup height.
        assert!(rows
            .iter()
            .filter(|r| r.kind == KIND_SUBMENU)
            .all(|r| r.menu_height > 0));
        // rail_content_height: 22*31 + 5*6 = 712px (separators are 6px —
        // ToolStripSeparator.Size = (57, 6) in toolStrip2).
        assert_eq!(rail_content_height(&rows), 712);
        // Clone drops Image group + following sep, Run C# code, Pause/Break.
        assert_eq!(clone_rows().len(), 23);
    }

    #[test]
    fn icon_assets_exist() {
        // Every icon name used by the spec must resolve to a real asset.
        for e in view_insert_spec()
            .iter()
            .flat_map(|e| std::iter::once(e).chain(e.children.iter()))
        {
            if let Some(icon) = e.icon {
                assert!(icon_path(icon).is_file(), "missing icon asset for {icon}");
            }
        }
    }
}
