//! System-tray icon for the Hotkey Macro Launcher — the `NotifyIcon` +
//! `ContextMenuStrip` port (reference-design `MainForm.cs`
//! `InitializeComponent`, lines ~299-322).
//!
//! C# compatibility:
//! - `_notifyIcon1.Text = "Hotkey Macro Launcher"` -> [`TRAY_TOOLTIP`].
//! - `_notifyIcon1.Icon = Icons.LoadAppIcon()` (the launcher `app.ico`)
//!   -> decoded to RGBA via the `image` crate (`ico` feature) and handed
//!   to `tray_icon::Icon::from_rgba`.
//! - `_contextMenuStrip1.Items`: `"Show Hotkey Macro Launcher tool"` /
//!   separator / `"Exit"` — verbatim, no shortcuts in C#.
//! - `notifyIcon1_DoubleClick` and the Show item both restore the window
//!   (`Show()` + `WindowState = Normal`); `Exit` -> `Application.Exit`,
//!   surfaced as [`TrayEvent::Exit`] for the host to map onto
//!   `LauncherRuntime::request_exit`.
//! - `MainForm_Resize`: minimise hides the form and sets
//!   `_notifyIcon1.Visible = true`; any restore hides the icon. The host
//!   maps that onto [`LauncherTray::set_visible`].
//!
//! Threading: `tray_icon::TrayIcon` is `!Send`, so the icon is created
//! and owned on the UI thread next to the Slint event loop. Menu and
//! tray-icon events are drained with [`LauncherTray::poll_events`] from
//! a `slint::Timer` tick — the same pattern `main.rs` uses for the
//! instance-server request queue. `LauncherRuntime::request_show` /
//! `request_exit` remain the contract; tray events and second-instance
//! `ShowMe` requests converge on the same host commands.
//!
//! Platform coverage: `tray-icon` is only a dependency on Windows and
//! macOS (on Linux it requires libappindicator/ksni, which we
//! deliberately don't pull). [`LauncherTray`] is therefore
//! `cfg(any(windows, target_os = "macos"))`; the menu model above is
//! platform-free so it stays unit-testable everywhere. On other
//! platforms the launcher still runs windowed — documented in
//! internal notes.md E6.

use std::path::{Path, PathBuf};

/// `_notifyIcon1.Text` — verbatim.
pub const TRAY_TOOLTIP: &str = "Hotkey Macro Launcher";

/// One `_contextMenuStrip1.Items` entry, in designer order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuItem {
    /// `showHotkeyMacroLauncherToolToolStripMenuItem` —
    /// `"Show Hotkey Macro Launcher tool"`.
    Show,
    /// `toolStripMenuItem1` — the 6px `ToolStripSeparator`.
    Separator,
    /// `exitToolStripMenuItem` — `"Exit"`.
    Exit,
}

/// `_contextMenuStrip1.Items.AddRange(...)` order (MainForm.cs:307-310).
pub fn tray_menu_items() -> [TrayMenuItem; 3] {
    [
        TrayMenuItem::Show,
        TrayMenuItem::Separator,
        TrayMenuItem::Exit,
    ]
}

/// `ToolStripMenuItem.Text` for the non-separator items, verbatim.
/// Returns `None` for [`TrayMenuItem::Separator`].
pub fn tray_menu_label(item: TrayMenuItem) -> Option<&'static str> {
    match item {
        TrayMenuItem::Show => Some("Show Hotkey Macro Launcher tool"),
        TrayMenuItem::Separator => None,
        TrayMenuItem::Exit => Some("Exit"),
    }
}

/// What the tray layer asks the host to do. The host maps
/// [`TrayEvent::ShowWindow`] onto `LauncherRuntime::request_show` and
/// [`TrayEvent::Exit`] onto `LauncherRuntime::request_exit` (then
/// `runtime.save()` + `slint::quit_event_loop()` — the C#
/// `Application.Exit` -> `MainForm_FormClosing` ->
/// `SaveHotkeysToRegistry` path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Tray-icon double-click or the "Show" menu item
    /// (`notifyIcon1_DoubleClick` / `showHotkeyMacroLauncherTool..._Click`).
    ShowWindow,
    /// The "Exit" menu item (`exitToolStripMenuItem_Click`).
    Exit,
}

/// `<repo>/assets/launcher/app.ico` — `Icons.LoadAppIcon()` reads the
/// same file in C# (`MainForm.ico` embedded resource; the port keeps the
/// extracted asset).
pub fn default_icon_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/launcher/app.ico")
}

/// Decode an `.ico`/image file to the RGBA buffer `tray_icon::Icon`
/// wants. WinForms `NotifyIcon` picks a size-appropriate frame (~16-32px
/// for the tray); `image` 0.25's `IcoDecoder::new` always selects the
/// highest-bpp/largest `DirEntry` (`best_entry` is private — no frame
/// selection API is exposed), so `load_from_memory` hands the tray a
/// larger frame than WinForms would. Residual: the OS downscales it;
/// picking a ~32px frame would need a hand-rolled ICO directory parse.
pub fn icon_rgba(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let image = image::load_from_memory(&bytes).map_err(|e| format!("decode icon: {e}"))?;
    let rgba = image.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((rgba.into_raw(), w, h))
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use super::{default_icon_path, icon_rgba, TrayEvent, TrayMenuItem, TRAY_TOOLTIP};
    use std::path::Path;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

    /// Live `NotifyIcon` equivalent. `!Send` — create, poll and drop it
    /// on the UI thread only.
    pub struct LauncherTray {
        icon: TrayIcon,
        show_item: MenuItem,
        exit_item: MenuItem,
    }

    impl LauncherTray {
        /// Build with the default `app.ico`. A missing/undecodable icon
        /// logs to stderr and builds without one rather than failing
        /// startup (the C# `Icons.LoadAppIcon` would throw, but a tray
        /// icon is non-essential chrome).
        pub fn new() -> Result<Self, String> {
            Self::with_icon_path(Some(&default_icon_path()))
        }

        /// `with_icon_path(None)` skips the icon entirely.
        pub fn with_icon_path(path: Option<&Path>) -> Result<Self, String> {
            let icon = match path {
                Some(p) => match icon_rgba(p).and_then(|(rgba, w, h)| {
                    Icon::from_rgba(rgba, w, h).map_err(|e| format!("icon rgba: {e}"))
                }) {
                    Ok(icon) => Some(icon),
                    Err(e) => {
                        eprintln!("openrecorder-launcher: tray icon unavailable: {e}");
                        None
                    }
                },
                None => None,
            };

            // `_contextMenuStrip1.Items` — verbatim order and labels.
            // `MenuItem::with_id` gives each item a stable id so
            // `MenuEvent`s can be matched without stringly text compares.
            let show_item = MenuItem::with_id(
                "launcher.show",
                super::tray_menu_label(TrayMenuItem::Show).unwrap_or_default(),
                true,
                None,
            );
            let exit_item = MenuItem::with_id(
                "launcher.exit",
                super::tray_menu_label(TrayMenuItem::Exit).unwrap_or_default(),
                true,
                None,
            );
            let menu = Menu::new();
            menu.append(&show_item).map_err(|e| e.to_string())?;
            menu.append(&PredefinedMenuItem::separator())
                .map_err(|e| e.to_string())?;
            menu.append(&exit_item).map_err(|e| e.to_string())?;

            // WinForms NotifyIcon shows its ContextMenuStrip on right-click
            // only; tray-icon's default also opens it on left-click.
            let mut builder = TrayIconBuilder::new()
                .with_tooltip(TRAY_TOOLTIP)
                .with_menu_on_left_click(false)
                .with_menu(Box::new(menu));
            if let Some(icon) = icon {
                builder = builder.with_icon(icon);
            }
            let icon = builder.build().map_err(|e| e.to_string())?;
            Ok(Self {
                icon,
                show_item,
                exit_item,
            })
        }

        /// `MainForm_Resize`: `_notifyIcon1.Visible = minimized`. The C#
        /// keeps the icon hidden while the window is shown.
        pub fn set_visible(&self, visible: bool) {
            let _ = self.icon.set_visible(visible);
        }

        /// Drain pending tray-icon + menu events. Call on the UI thread
        /// (e.g. from a `slint::Timer` tick); each returned event maps to
        /// one `LauncherRuntime::request_show`/`request_exit`.
        pub fn poll_events(&self) -> Vec<TrayEvent> {
            let mut events = Vec::new();
            // `notifyIcon1_DoubleClick` — WinForms `NotifyIcon.WndProc`
            // routes WM_L/R/MBUTTONDBLCLK to `WmMouseDown(_, 2)` ->
            // `OnDoubleClick` for ANY button, so right/middle
            // double-clicks restore the window too.
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if matches!(event, TrayIconEvent::DoubleClick { .. }) {
                    events.push(TrayEvent::ShowWindow);
                }
            }
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == *self.show_item.id() {
                    events.push(TrayEvent::ShowWindow);
                } else if event.id == *self.exit_item.id() {
                    events.push(TrayEvent::Exit);
                }
            }
            events
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub use imp::LauncherTray;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_model_is_verbatim() {
        assert_eq!(
            tray_menu_items(),
            [
                TrayMenuItem::Show,
                TrayMenuItem::Separator,
                TrayMenuItem::Exit
            ]
        );
        assert_eq!(
            tray_menu_label(TrayMenuItem::Show),
            Some("Show Hotkey Macro Launcher tool")
        );
        assert_eq!(tray_menu_label(TrayMenuItem::Exit), Some("Exit"));
        assert_eq!(tray_menu_label(TrayMenuItem::Separator), None);
        assert_eq!(TRAY_TOOLTIP, "Hotkey Macro Launcher");
    }
}
