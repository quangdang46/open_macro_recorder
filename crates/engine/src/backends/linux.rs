//! Real Linux backend (ENG-10): X11 input injection + clipboard +
//! screen geometry + screen capture/pixel reads + EWMH/ICCCM window
//! enumeration/manipulation, delegating everything else to
//! [`HeadlessHost`] (which already has real Linux `/proc` process
//! scans and `xdg-open`/exec launchers).
//!
//! Scope, honestly: this is an X11 backend (via `enigo`'s x11rb
//! transport, `arboard`'s X11 clipboard, and a direct x11rb
//! `GetImage` on the root window for capture). On a Wayland session
//! it reaches XWayland clients only — native Wayland windows cannot
//! be injected into or read without the portal/libei path, which
//! stays out of scope (docs/internal notes.md B1/BJ1). With no
//! `DISPLAY` (headless `--play`, cron, CI) every X11 operation
//! degrades to the previous no-op behaviour, but LOUDLY: one stderr
//! warning per process, never a silent pretend-success.
//!
//! Still unsupported on Linux (trait-default no-ops, documented in
//! BJ1): input recording / global hotkeys / `watch_any_input`,
//! `block_input`.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, ImageFormat,
    ImageOrder, InputFocus, MapState, StackMode,
};
use x11rb::rust_connection::RustConnection;

use super::headless::HeadlessHost;
use super::screen_iface::capture_rect_within_limits;
use crate::host::{PlatformHost, ScreenCapture, ScreenCaptureRgb24};
use crate::primitives::{KeyboardEventType, MouseEventCodes, Rect};

pub struct LinuxHost {
    /// Process scan / open-url / open-file / tick clock.
    inner: HeadlessHost,
    /// Lazily-connected X11 injector. Outer `None` = not tried yet,
    /// `Some(None)` = tried and unavailable (warned once, do not
    /// retry on every command of a macro).
    enigo: Mutex<Option<Option<Enigo>>>,
    /// Lazily-opened clipboard, kept alive for the host's lifetime:
    /// on X11 the selection owner must stay connected or the copied
    /// text vanishes with it.
    clipboard: Mutex<Option<Option<arboard::Clipboard>>>,
    /// Lazily-connected x11rb connection for screen capture, cached
    /// like `enigo` (outer `None` = not tried, `Some(None)` = tried
    /// and unavailable). Kept separate from enigo's connection:
    /// enigo does not expose its transport, and FIND PIXEL/IMAGE
    /// loops must not reconnect per capture.
    x11: Mutex<Option<Option<X11Capture>>>,
    /// Sub-notch wheel remainders (vertical, horizontal) in
    /// WHEEL_DELTA units, so repeated small deltas accumulate into
    /// whole enigo scroll clicks instead of being rounded away.
    wheel_residual: Mutex<(i32, i32)>,
    last_injected_ms: AtomicI64,
}

impl LinuxHost {
    pub fn new() -> Self {
        Self {
            inner: HeadlessHost::new_without_backend_warning(),
            enigo: Mutex::new(None),
            clipboard: Mutex::new(None),
            x11: Mutex::new(None),
            wheel_residual: Mutex::new((0, 0)),
            last_injected_ms: AtomicI64::new(0),
        }
    }

    fn stamp_injected(&self) {
        self.last_injected_ms
            .store(self.inner.tick_count(), Ordering::SeqCst);
    }

    /// Run `f` against the X11 injector, connecting on first use.
    /// `None` when there is no usable X11 display.
    fn with_enigo<T>(&self, f: impl FnOnce(&mut Enigo) -> T) -> Option<T> {
        let mut slot = self.enigo.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(connect_enigo());
        }
        slot.as_mut().and_then(|o| o.as_mut()).map(f)
    }

    fn with_clipboard<T>(&self, f: impl FnOnce(&mut arboard::Clipboard) -> T) -> Option<T> {
        let mut slot = self.clipboard.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(match arboard::Clipboard::new() {
                Ok(c) => Some(c),
                Err(e) => {
                    warn_once(&format!(
                        "openrecorder: warning: Linux clipboard unavailable ({e}) — \
                         clipboard commands will be no-ops"
                    ));
                    None
                }
            });
        }
        slot.as_mut().and_then(|o| o.as_mut()).map(f)
    }

    fn with_x11<T>(&self, f: impl FnOnce(&X11Capture) -> T) -> Option<T> {
        let mut slot = self.x11.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(connect_x11());
        }
        slot.as_ref().and_then(|o| o.as_ref()).map(f)
    }
}

/// One x11rb connection plus the root-window facts capture needs,
/// resolved once at connect time (root geometry/masks do not change
/// for the life of a connection in practice; a resize mid-macro is
/// picked up by the next host, same as enigo's cached display size).
struct X11Capture {
    conn: RustConnection,
    screen_num: usize,
    /// EWMH/ICCCM atoms for the window operations, interned once at
    /// connect. `None` (interning failed) disables window ops only;
    /// capture keeps working.
    atoms: Option<Atoms>,
}

/// Atoms the window operations need. Interned with
/// `only_if_exists = false` so a bare X server (Xvfb, no WM) still
/// resolves them — presence of the atoms says nothing about a WM;
/// that is detected per-call via `_NET_SUPPORTING_WM_CHECK`.
#[derive(Clone, Copy)]
struct Atoms {
    net_client_list: u32,
    net_active_window: u32,
    net_wm_name: u32,
    utf8_string: u32,
    net_close_window: u32,
    net_moveresize_window: u32,
    net_wm_state: u32,
    net_wm_state_hidden: u32,
    net_wm_state_maximized_vert: u32,
    net_wm_state_maximized_horz: u32,
    net_wm_window_type: u32,
    net_wm_window_type_desktop: u32,
    net_wm_window_type_dock: u32,
    net_frame_extents: u32,
    net_wm_pid: u32,
    net_supporting_wm_check: u32,
    wm_protocols: u32,
    wm_delete_window: u32,
    wm_state: u32,
    wm_change_state: u32,
}

fn intern_atoms(conn: &RustConnection) -> Option<Atoms> {
    let one = |name: &str| -> Option<u32> {
        conn.intern_atom(false, name.as_bytes())
            .ok()?
            .reply()
            .ok()
            .map(|r| r.atom)
    };
    Some(Atoms {
        net_client_list: one("_NET_CLIENT_LIST")?,
        net_active_window: one("_NET_ACTIVE_WINDOW")?,
        net_wm_name: one("_NET_WM_NAME")?,
        utf8_string: one("UTF8_STRING")?,
        net_close_window: one("_NET_CLOSE_WINDOW")?,
        net_moveresize_window: one("_NET_MOVERESIZE_WINDOW")?,
        net_wm_state: one("_NET_WM_STATE")?,
        net_wm_state_hidden: one("_NET_WM_STATE_HIDDEN")?,
        net_wm_state_maximized_vert: one("_NET_WM_STATE_MAXIMIZED_VERT")?,
        net_wm_state_maximized_horz: one("_NET_WM_STATE_MAXIMIZED_HORZ")?,
        net_wm_window_type: one("_NET_WM_WINDOW_TYPE")?,
        net_wm_window_type_desktop: one("_NET_WM_WINDOW_TYPE_DESKTOP")?,
        net_wm_window_type_dock: one("_NET_WM_WINDOW_TYPE_DOCK")?,
        net_frame_extents: one("_NET_FRAME_EXTENTS")?,
        net_wm_pid: one("_NET_WM_PID")?,
        net_supporting_wm_check: one("_NET_SUPPORTING_WM_CHECK")?,
        wm_protocols: one("WM_PROTOCOLS")?,
        wm_delete_window: one("WM_DELETE_WINDOW")?,
        wm_state: one("WM_STATE")?,
        wm_change_state: one("WM_CHANGE_STATE")?,
    })
}

fn connect_x11() -> Option<X11Capture> {
    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        warn_once(
            "openrecorder: warning: no X11 DISPLAY — Linux input injection, \
             cursor, screen-size and screen-capture commands will be no-ops \
             (Wayland-native windows are not reachable; see internal notes BJ1)",
        );
        return None;
    }
    match x11rb::connect(None) {
        Ok((conn, screen_num)) => {
            let atoms = intern_atoms(&conn);
            Some(X11Capture {
                conn,
                screen_num,
                atoms,
            })
        }
        Err(e) => {
            warn_once(&format!(
                "openrecorder: warning: cannot connect to X11 display ({e}) — \
                 Linux screen-capture commands will be no-ops"
            ));
            None
        }
    }
}

impl X11Capture {
    /// Capture `rect` (global coords) via `GetImage(ZPixmap)` on the
    /// root window, clamped to the root bounds like the macOS
    /// monitor-union clamp; the returned origin is the clamped
    /// top-left, never silently shifted. `None` for inverted/empty
    /// rects, rects with no on-screen intersection, unsupported
    /// pixel formats, or any X11 error (a failed capture must route
    /// `get_pixel_color` to its sentinel, not invent black pixels).
    fn capture(&self, rect: Rect) -> Option<ScreenCapture> {
        if rect.width() <= 0 || rect.height() <= 0 {
            return None;
        }
        let setup = self.conn.setup();
        let screen = setup.roots.get(self.screen_num)?;
        let clamped = clamp_to_root(
            rect,
            i32::from(screen.width_in_pixels),
            i32::from(screen.height_in_pixels),
        )?;
        if !capture_rect_within_limits(clamped) {
            return None;
        }
        let (w, h) = (clamped.width(), clamped.height());
        let reply = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                screen.root,
                i16::try_from(clamped.left).ok()?,
                i16::try_from(clamped.top).ok()?,
                u16::try_from(w).ok()?,
                u16::try_from(h).ok()?,
                u32::MAX, // all planes
            )
            .ok()?
            .reply()
            .ok()?;
        let format = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == reply.depth)?;
        let masks = visual_masks(screen, reply.depth, reply.visual)?;
        let rgb24 = zpixmap_to_rgb24(
            &reply.data,
            w as usize,
            h as usize,
            format.bits_per_pixel,
            format.scanline_pad,
            setup.image_byte_order == ImageOrder::LSB_FIRST,
            masks,
        )?;
        Some(ScreenCapture {
            origin_x: clamped.left,
            origin_y: clamped.top,
            image: ScreenCaptureRgb24 {
                width: w,
                height: h,
                rgb24,
            },
        })
    }
}

// ---- window operations (EWMH primary, ICCCM/plain-X fallback) ----
//
// Semantics mirror the Windows backend (the reference): titled
// top-level windows only, desktop/taskbar analogues excluded,
// `window_exists` matches `GetDesktopWindowsTitles` style
// (Trim-equality + Like, invalid regex = false), and
// close/switch/move/info use the `GetHWndByCaption` matcher
// (case-insensitive full-match + Like, or IgnoreCase regex; an
// invalid regex panics like the C# `Regex.IsMatch` throw, a
// .NET-only-but-unevaluatable pattern logs and matches nothing).
// One ordering difference: `_NET_CLIENT_LIST` is bottom-to-top
// stacking order, so "last match wins" (the Windows enum
// overwrite) selects the TOPMOST match here, where
// `EnumDesktopWindows`' top-down order makes it the bottommost —
// topmost is also what the macOS first-match scan returns.
//
// With a WM, requests go through EWMH client messages to the root
// (`_NET_CLOSE_WINDOW`, `_NET_ACTIVE_WINDOW`, `_NET_WM_STATE`,
// `_NET_MOVERESIZE_WINDOW`, ICCCM `WM_CHANGE_STATE` to iconify).
// Without one (Xvfb, bare X) the same operations fall back to
// direct X requests: `WM_DELETE_WINDOW` protocol message,
// map/raise/`SetInputFocus`, `ConfigureWindow`, unmap to
// "minimize". Enumeration likewise falls back from
// `_NET_CLIENT_LIST` to the root's mapped, non-override-redirect
// children. Wayland-native windows stay unreachable (BJ1).

impl X11Capture {
    fn root(&self) -> Option<u32> {
        self.conn.setup().roots.get(self.screen_num).map(|s| s.root)
    }

    /// Raw property value, `None` when absent or the query fails
    /// (window died mid-scan is routine, never an error worth
    /// surfacing — `EnumDesktopWindows` races the same way).
    fn prop(&self, window: u32, atom: u32) -> Option<(u32, u8, Vec<u8>)> {
        // 1024 * 4 bytes is far beyond any title/client list we
        // honour (titles truncate at 255 chars like MAXTITLE).
        let reply = self
            .conn
            .get_property(false, window, atom, AtomEnum::ANY, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        (reply.type_ != 0).then_some((reply.type_, reply.format, reply.value))
    }

    fn prop_u32s(&self, window: u32, atom: u32) -> Option<Vec<u32>> {
        let (_, format, value) = self.prop(window, atom)?;
        Some(parse_u32s(&value, format))
    }

    /// True when an EWMH WM is actually running: the root's
    /// `_NET_SUPPORTING_WM_CHECK` names a window that carries the
    /// same property pointing at itself (a stale property left by
    /// a dead WM fails the second check).
    fn has_wm(&self, atoms: &Atoms) -> bool {
        let Some(root) = self.root() else {
            return false;
        };
        let Some(check) = self
            .prop_u32s(root, atoms.net_supporting_wm_check)
            .and_then(|v| v.first().copied())
        else {
            return false;
        };
        check != 0
            && self
                .prop_u32s(check, atoms.net_supporting_wm_check)
                .and_then(|v| v.first().copied())
                == Some(check)
    }

    fn title_of(&self, atoms: &Atoms, window: u32) -> Option<String> {
        if let Some((type_, _, value)) = self.prop(window, atoms.net_wm_name) {
            if let Some(t) = decode_title(&value, type_ == atoms.utf8_string) {
                return Some(t);
            }
        }
        let (_, _, value) = self.prop(window, u32::from(AtomEnum::WM_NAME))?;
        decode_title(&value, false)
    }

    /// Desktop/dock windows — the Progman/`Shell_TrayWnd` analogue
    /// the Windows enum excludes.
    fn is_desktop_or_dock(&self, atoms: &Atoms, window: u32) -> bool {
        self.prop_u32s(window, atoms.net_wm_window_type)
            .is_some_and(|types| {
                types.contains(&atoms.net_wm_window_type_desktop)
                    || types.contains(&atoms.net_wm_window_type_dock)
            })
    }

    /// Titled top-level windows as `(window, title)`, stacking
    /// order bottom-to-top. `_NET_CLIENT_LIST` when a WM publishes
    /// it (includes minimized windows, like `EnumDesktopWindows` +
    /// `IsWindowVisible` seeing iconic ones); otherwise the root's
    /// mapped non-override-redirect children (no WM = no iconic
    /// state, unmapped means hidden).
    fn list_windows(&self) -> Vec<(u32, String)> {
        let (Some(atoms), Some(root)) = (self.atoms, self.root()) else {
            return Vec::new();
        };
        let (candidates, from_client_list) = match self.prop_u32s(root, atoms.net_client_list) {
            Some(list) => (list, true),
            None => (
                self.conn
                    .query_tree(root)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|r| r.children)
                    .unwrap_or_default(),
                false,
            ),
        };
        let mut out = Vec::new();
        for window in candidates {
            if window == 0 || window == root {
                continue;
            }
            if !from_client_list {
                let Some(attrs) = self
                    .conn
                    .get_window_attributes(window)
                    .ok()
                    .and_then(|c| c.reply().ok())
                else {
                    continue;
                };
                if attrs.override_redirect || attrs.map_state != MapState::VIEWABLE {
                    continue;
                }
            }
            if self.is_desktop_or_dock(&atoms, window) {
                continue;
            }
            if let Some(title) = self.title_of(&atoms, window) {
                out.push((window, title));
            }
        }
        out
    }

    /// `GetHWndByCaption` analogue: last match in enumeration
    /// order wins (topmost here — see the module note above).
    fn find_window(&self, title: &str, treat_as_regex: bool) -> Option<u32> {
        let matcher = super::windows_pure::build_matcher(title, treat_as_regex);
        let windows = self.list_windows();
        if matcher.invalid_regex && !windows.is_empty() {
            // C# `Regex.IsMatch` throws on the first titled window;
            // surface it for the playback engine's `catch_unwind`,
            // exactly like the Windows backend.
            panic!("parsing \"{title}\": Invalid pattern");
        }
        if matcher.unsupported_dotnet {
            eprintln!(
                "openrecorder: window title pattern uses .NET-only regex syntax; treating as no match (internal notes AC20)"
            );
            return None;
        }
        windows
            .into_iter()
            .rev()
            .find(|(_, t)| matcher.is_match(t))
            .map(|(w, _)| w)
    }

    /// Foreground window: `_NET_ACTIVE_WINDOW` when a WM
    /// maintains it, else the input-focus window walked up to the
    /// top-level child of root. `None` = no foreground window
    /// (focus is root/None/PointerRoot), the `HWND 0` case.
    fn foreground_window(&self) -> Option<u32> {
        let (atoms, root) = (self.atoms?, self.root()?);
        if let Some(active) = self
            .prop_u32s(root, atoms.net_active_window)
            .and_then(|v| v.first().copied())
            .filter(|w| *w != 0 && *w != root)
        {
            // Stale property naming a dead window must not win
            // over the real focus.
            if self
                .conn
                .get_window_attributes(active)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some()
            {
                return Some(active);
            }
        }
        let focus = self.conn.get_input_focus().ok()?.reply().ok()?.focus;
        if focus == 0 || focus == 1 || focus == root {
            return None; // None / PointerRoot / root itself
        }
        let mut window = focus;
        for _ in 0..32 {
            let tree = self.conn.query_tree(window).ok()?.reply().ok()?;
            if tree.parent == root || tree.parent == 0 {
                return Some(window);
            }
            window = tree.parent;
        }
        None
    }

    /// `GetWindowRect` analogue: client geometry translated to
    /// root coordinates, expanded by the border and by
    /// `_NET_FRAME_EXTENTS` so the rect covers the WM frame like
    /// the Windows rect does. Without extents (no WM) it is the
    /// exact window rect.
    fn rect_of(&self, window: u32) -> Option<Rect> {
        let root = self.root()?;
        let geo = self.conn.get_geometry(window).ok()?.reply().ok()?;
        let origin = self
            .conn
            .translate_coordinates(window, root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        let border = i32::from(geo.border_width);
        let mut rect = Rect::new(
            i32::from(origin.dst_x) - border,
            i32::from(origin.dst_y) - border,
            i32::from(origin.dst_x) + i32::from(geo.width) + border,
            i32::from(origin.dst_y) + i32::from(geo.height) + border,
        );
        if let Some(atoms) = self.atoms {
            if let Some(ext) = self.prop_u32s(window, atoms.net_frame_extents) {
                if ext.len() >= 4 {
                    rect = apply_frame_extents(rect, [ext[0], ext[1], ext[2], ext[3]]);
                }
            }
        }
        Some(rect)
    }

    /// Stored state codes: 1 minimized, 2 maximized, else 0 —
    /// `_NET_WM_STATE_HIDDEN` / ICCCM `WM_STATE` iconic first
    /// (a minimized maximized window reports minimized, like
    /// `GetWindowPlacement.showCmd`), maximized needs both axes.
    fn state_of(&self, window: u32) -> i32 {
        let Some(atoms) = self.atoms else { return 0 };
        let states = self
            .prop_u32s(window, atoms.net_wm_state)
            .unwrap_or_default();
        let iconic = self
            .prop_u32s(window, atoms.wm_state)
            .and_then(|v| v.first().copied())
            == Some(3); // ICCCM IconicState
        window_state_code(
            states.contains(&atoms.net_wm_state_hidden),
            states.contains(&atoms.net_wm_state_maximized_vert),
            states.contains(&atoms.net_wm_state_maximized_horz),
            iconic,
        )
    }

    fn send_client_message(
        &self,
        destination: u32,
        window: u32,
        type_: u32,
        data: [u32; 5],
        mask: EventMask,
    ) {
        let event = ClientMessageEvent {
            response_type: 33, // ClientMessage
            format: 32,
            sequence: 0,
            window,
            type_,
            data: data.into(),
        };
        let _ = self.conn.send_event(false, destination, mask, event);
        let _ = self.conn.flush();
    }

    /// EWMH request to the WM via the root window.
    fn send_to_wm(&self, window: u32, type_: u32, data: [u32; 5]) {
        if let Some(root) = self.root() {
            self.send_client_message(
                root,
                window,
                type_,
                data,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            );
        }
    }

    fn close_window(&self, window: u32) {
        let Some(atoms) = self.atoms else { return };
        if self.has_wm(&atoms) {
            // _NET_CLOSE_WINDOW: [timestamp, source indication, ..]
            self.send_to_wm(window, atoms.net_close_window, [0, 1, 0, 0, 0]);
        } else {
            // ICCCM polite close, the WM_CLOSE analogue. Sent
            // whether or not WM_PROTOCOLS lists it — an app that
            // does not support it ignores it, like a Win32 app
            // ignoring WM_CLOSE.
            self.send_client_message(
                window,
                window,
                atoms.wm_protocols,
                [atoms.wm_delete_window, 0, 0, 0, 0],
                EventMask::NO_EVENT,
            );
        }
    }

    fn switch_to_window(&self, window: u32) {
        let Some(atoms) = self.atoms else { return };
        if self.has_wm(&atoms) {
            // _NET_ACTIVE_WINDOW: [source, timestamp, active, ..];
            // the WM restores iconic windows on this request, the
            // SW_RESTORE-when-iconic leg of the Windows switch.
            self.send_to_wm(window, atoms.net_active_window, [1, 0, 0, 0, 0]);
        } else {
            let _ = self.conn.map_window(window);
            let _ = self.conn.configure_window(
                window,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            );
            let _ = self
                .conn
                .set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME);
            let _ = self.conn.flush();
        }
    }

    fn set_window_state(&self, window: u32, state: i32) {
        let Some(atoms) = self.atoms else { return };
        let wm = self.has_wm(&atoms);
        match state {
            1 => {
                if wm {
                    // ICCCM WM_CHANGE_STATE -> IconicState.
                    self.send_to_wm(window, atoms.wm_change_state, [3, 0, 0, 0, 0]);
                } else {
                    let _ = self.conn.unmap_window(window);
                    let _ = self.conn.flush();
                }
            }
            2 => {
                if wm {
                    self.send_to_wm(
                        window,
                        atoms.net_wm_state,
                        net_wm_state_data(
                            1,
                            atoms.net_wm_state_maximized_vert,
                            atoms.net_wm_state_maximized_horz,
                        ),
                    );
                } else if let Some(screen) = self.conn.setup().roots.get(self.screen_num) {
                    let _ = self.conn.map_window(window);
                    let _ = self.conn.configure_window(
                        window,
                        &ConfigureWindowAux::new()
                            .x(0)
                            .y(0)
                            .width(u32::from(screen.width_in_pixels))
                            .height(u32::from(screen.height_in_pixels)),
                    );
                    let _ = self.conn.flush();
                }
            }
            _ => {
                if wm {
                    self.send_to_wm(
                        window,
                        atoms.net_wm_state,
                        net_wm_state_data(0, atoms.net_wm_state_hidden, 0),
                    );
                    self.send_to_wm(
                        window,
                        atoms.net_wm_state,
                        net_wm_state_data(
                            0,
                            atoms.net_wm_state_maximized_vert,
                            atoms.net_wm_state_maximized_horz,
                        ),
                    );
                }
                let _ = self.conn.map_window(window);
                let _ = self.conn.flush();
            }
        }
    }

    fn move_resize(&self, window: u32, rect: Rect) {
        let Some(atoms) = self.atoms else { return };
        if self.has_wm(&atoms) {
            self.send_to_wm(window, atoms.net_moveresize_window, moveresize_data(rect));
        } else {
            let _ = self.conn.map_window(window);
            let _ = self.conn.configure_window(
                window,
                &ConfigureWindowAux::new()
                    .x(rect.left)
                    .y(rect.top)
                    .width(rect.width().max(1) as u32)
                    .height(rect.height().max(1) as u32),
            );
            let _ = self.conn.flush();
        }
    }
}

/// Title bytes -> `String`: UTF-8 for `_NET_WM_NAME`, Latin-1 for
/// the ICCCM `WM_NAME` STRING type (COMPOUND_TEXT is approximated
/// the same way — its escape sequences survive as visible junk
/// rather than dropping the window). Trailing NULs stripped,
/// empty = no title, truncated to 255 chars like the Windows
/// backend's MAXTITLE buffer.
fn decode_title(bytes: &[u8], utf8: bool) -> Option<String> {
    let bytes = match bytes.iter().rposition(|b| *b != 0) {
        Some(end) => &bytes[..=end],
        None => return None,
    };
    let title: String = if utf8 {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        bytes.iter().map(|b| char::from(*b)).collect()
    };
    let title: String = title.chars().take(255).collect();
    (!title.is_empty()).then_some(title)
}

/// Format-32 property payload as CARD32s (native byte order, the
/// order x11rb hands property data back in). Other formats yield
/// nothing — every property read here is format 32 by spec.
fn parse_u32s(value: &[u8], format: u8) -> Vec<u32> {
    if format != 32 {
        return Vec::new();
    }
    value
        .chunks_exact(4)
        .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn window_state_code(
    hidden: bool,
    maximized_vert: bool,
    maximized_horz: bool,
    iconic: bool,
) -> i32 {
    if hidden || iconic {
        1
    } else if maximized_vert && maximized_horz {
        2
    } else {
        0
    }
}

/// `_NET_WM_STATE` client-message payload: action 0=remove,
/// 1=add, 2=toggle; up to two state atoms; source 1 = application.
fn net_wm_state_data(action: u32, first: u32, second: u32) -> [u32; 5] {
    [action, first, second, 1, 0]
}

/// `_NET_MOVERESIZE_WINDOW` payload: NorthWest gravity, x/y/w/h
/// all present, source = application. Note the EWMH size is the
/// client size while `rect` is frame-inclusive (the Windows
/// `SetWindowPos` rect) — WMs differ on frame accounting here,
/// so the frame-extent difference is a documented approximation,
/// not silently exact.
fn moveresize_data(rect: Rect) -> [u32; 5] {
    let flags = 1 // gravity: NorthWest
        | (1 << 8) // x present
        | (1 << 9) // y present
        | (1 << 10) // width present
        | (1 << 11) // height present
        | (1 << 12); // source: application
    [
        flags,
        rect.left as u32,
        rect.top as u32,
        rect.width().max(1) as u32,
        rect.height().max(1) as u32,
    ]
}

/// Expand a client rect by `_NET_FRAME_EXTENTS`
/// `[left, right, top, bottom]`.
fn apply_frame_extents(rect: Rect, extents: [u32; 4]) -> Rect {
    Rect::new(
        rect.left - extents[0] as i32,
        rect.top - extents[2] as i32,
        rect.right + extents[1] as i32,
        rect.bottom + extents[3] as i32,
    )
}

/// Intersect `rect` with the root window `(0, 0, root_w, root_h)`.
/// `None` when the intersection is empty (fully off-screen).
fn clamp_to_root(rect: Rect, root_w: i32, root_h: i32) -> Option<Rect> {
    let r = Rect::new(
        rect.left.clamp(0, root_w),
        rect.top.clamp(0, root_h),
        rect.right.clamp(0, root_w),
        rect.bottom.clamp(0, root_h),
    );
    (r.width() > 0 && r.height() > 0).then_some(r)
}

/// (red, green, blue) masks for the visual a `GetImage` reply came
/// from. Falls back to the root visual when the reply carries no
/// visual id, then to the de-facto standard 24/32bpp masks; `None`
/// for palette visuals we cannot honestly convert (depth < 15 or
/// zero masks would produce wrong colours, not an error the caller
/// can see).
fn visual_masks(
    screen: &x11rb::protocol::xproto::Screen,
    depth: u8,
    visual: u32,
) -> Option<(u32, u32, u32)> {
    let want = if visual != 0 {
        visual
    } else {
        screen.root_visual
    };
    for d in &screen.allowed_depths {
        if d.depth != depth {
            continue;
        }
        if let Some(v) = d.visuals.iter().find(|v| v.visual_id == want) {
            if v.red_mask != 0 && v.green_mask != 0 && v.blue_mask != 0 {
                return Some((v.red_mask, v.green_mask, v.blue_mask));
            }
            return None;
        }
    }
    (depth >= 24).then_some((0x00ff_0000, 0x0000_ff00, 0x0000_00ff))
}

/// One colour component of `pixel` scaled to 8 bits: extract by
/// mask, then rescale the mask's range onto 0..=255 (identity for
/// the usual 8-bit masks, correct 5/6-bit expansion for depth 16).
fn component8(pixel: u32, mask: u32) -> Option<u8> {
    if mask == 0 {
        return None;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    if max == 0 || (max + 1) & max != 0 {
        return None; // non-contiguous mask: not a TrueColor visual
    }
    let v = (pixel & mask) >> shift;
    Some(((v * 255 + max / 2) / max) as u8)
}

/// Convert an X11 `ZPixmap` payload to packed RGB24 (the engine's
/// `ScreenCaptureRgb24` contract). Handles the formats real servers
/// return for depth 16/24/32 (16/24/32 bits per pixel), both image
/// byte orders, and scanline padding. Anything else is `None`.
fn zpixmap_to_rgb24(
    data: &[u8],
    width: usize,
    height: usize,
    bits_per_pixel: u8,
    scanline_pad_bits: u8,
    lsb_first: bool,
    masks: (u32, u32, u32),
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || !matches!(bits_per_pixel, 16 | 24 | 32) {
        return None;
    }
    let bytes_pp = usize::from(bits_per_pixel) / 8;
    let pad_bits = usize::from(scanline_pad_bits).max(8);
    let stride = (width * usize::from(bits_per_pixel)).div_ceil(pad_bits) * pad_bits / 8;
    // Last row need not carry its padding in the payload.
    if data.len() < stride * (height - 1) + width * bytes_pp {
        return None;
    }
    let mut rgb = Vec::with_capacity(width * height * 3);
    for row in 0..height {
        let row_data = &data[row * stride..row * stride + width * bytes_pp];
        for px in row_data.chunks_exact(bytes_pp) {
            let mut pixel: u32 = 0;
            if lsb_first {
                for (i, b) in px.iter().enumerate() {
                    pixel |= u32::from(*b) << (8 * i);
                }
            } else {
                for b in px {
                    pixel = (pixel << 8) | u32::from(*b);
                }
            }
            rgb.push(component8(pixel, masks.0)?);
            rgb.push(component8(pixel, masks.1)?);
            rgb.push(component8(pixel, masks.2)?);
        }
    }
    Some(rgb)
}

impl Default for LinuxHost {
    fn default() -> Self {
        Self::new()
    }
}

fn warn_once(msg: &str) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| eprintln!("{msg}"));
}

fn connect_enigo() -> Option<Enigo> {
    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        warn_once(
            "openrecorder: warning: no X11 DISPLAY — Linux input injection, \
             cursor, screen-size and screen-capture commands will be no-ops \
             (Wayland-native windows are not reachable; see internal notes BJ1)",
        );
        return None;
    }
    match Enigo::new(&Settings::default()) {
        Ok(e) => Some(e),
        Err(e) => {
            warn_once(&format!(
                "openrecorder: warning: cannot connect to X11 display ({e:?}) — \
                 Linux input injection, cursor and screen-size commands will be no-ops"
            ));
            None
        }
    }
}

/// Whole enigo scroll clicks contained in `residual + delta`
/// (WHEEL_DELTA units, 120 per notch) plus the new remainder.
/// Sign conversion is the caller's job.
fn wheel_clicks(residual: i32, delta: i32) -> (i32, i32) {
    let total = residual + delta;
    (total / 120, total % 120)
}

/// Windows VK code -> enigo key. Letters/digits go through
/// `Key::Unicode` (layout-aware keysym lookup in enigo's X11
/// transport); named keys use enigo's variants; OEM punctuation VKs
/// (US-layout positions, as in the C# original) map to their US
/// characters. `None` = no Linux equivalent (media/browser/IME VKs
/// the original could send on Windows) — the caller no-ops, matching
/// the macOS backend's unmapped-VK behaviour.
fn vk_to_key(vk: i32) -> Option<Key> {
    Some(match vk {
        0x08 => Key::Backspace,
        0x09 => Key::Tab,
        0x0C => Key::Clear, // VK_CLEAR (numpad 5 with NumLock off)
        0x0D => Key::Return,
        0x10 => Key::Shift,
        0x11 => Key::Control,
        0x12 => Key::Alt,
        0x13 => Key::Pause,
        0x14 => Key::CapsLock,
        0x1B => Key::Escape,
        0x20 => Key::Space,
        0x21 => Key::PageUp,
        0x22 => Key::PageDown,
        0x23 => Key::End,
        0x24 => Key::Home,
        0x25 => Key::LeftArrow,
        0x26 => Key::UpArrow,
        0x27 => Key::RightArrow,
        0x28 => Key::DownArrow,
        0x2C => Key::PrintScr, // VK_SNAPSHOT
        0x2D => Key::Insert,
        0x2E => Key::Delete,
        0x30..=0x39 => Key::Unicode(char::from_digit((vk - 0x30) as u32, 10)?),
        0x41..=0x5A => Key::Unicode((b'a' + (vk - 0x41) as u8) as char),
        0x5B => Key::Meta,          // VK_LWIN -> Super
        0x5C => Key::Other(0xFFEC), // VK_RWIN -> Super_R keysym (no enigo variant on X11)
        0x5D => Key::Other(0xFF67), // VK_APPS -> Menu keysym
        0x60..=0x69 => match vk - 0x60 {
            0 => Key::Numpad0,
            1 => Key::Numpad1,
            2 => Key::Numpad2,
            3 => Key::Numpad3,
            4 => Key::Numpad4,
            5 => Key::Numpad5,
            6 => Key::Numpad6,
            7 => Key::Numpad7,
            8 => Key::Numpad8,
            _ => Key::Numpad9,
        },
        0x6A => Key::Multiply,
        0x6B => Key::Add,
        0x6C => Key::Unicode(','), // VK_SEPARATOR (numpad comma)
        0x6D => Key::Subtract,
        0x6E => Key::Decimal,
        0x6F => Key::Divide,
        0x70..=0x87 => match vk - 0x70 {
            0 => Key::F1,
            1 => Key::F2,
            2 => Key::F3,
            3 => Key::F4,
            4 => Key::F5,
            5 => Key::F6,
            6 => Key::F7,
            7 => Key::F8,
            8 => Key::F9,
            9 => Key::F10,
            10 => Key::F11,
            11 => Key::F12,
            12 => Key::F13,
            13 => Key::F14,
            14 => Key::F15,
            15 => Key::F16,
            16 => Key::F17,
            17 => Key::F18,
            18 => Key::F19,
            19 => Key::F20,
            20 => Key::F21,
            21 => Key::F22,
            22 => Key::F23,
            _ => Key::F24,
        },
        0x90 => Key::Numlock,
        0x91 => Key::ScrollLock,
        0xA0 => Key::LShift,
        0xA1 => Key::RShift,
        0xA2 => Key::LControl,
        0xA3 => Key::RControl,
        0xA4 => Key::LMenu,
        0xA5 => Key::Other(0xFFEA), // VK_RMENU -> Alt_R keysym (RMenu is Windows-only in enigo)
        0xAD => Key::VolumeMute,
        0xAE => Key::VolumeDown,
        0xAF => Key::VolumeUp,
        0xB0 => Key::MediaNextTrack,
        0xB1 => Key::MediaPrevTrack,
        0xB2 => Key::MediaStop,
        0xB3 => Key::MediaPlayPause,
        // OEM punctuation (US layout positions).
        0xBA => Key::Unicode(';'),
        0xBB => Key::Unicode('='),
        0xBC => Key::Unicode(','),
        0xBD => Key::Unicode('-'),
        0xBE => Key::Unicode('.'),
        0xBF => Key::Unicode('/'),
        0xC0 => Key::Unicode('`'),
        0xDB => Key::Unicode('['),
        0xDC => Key::Unicode('\\'),
        0xDD => Key::Unicode(']'),
        0xDE => Key::Unicode('\''),
        _ => return None,
    })
}

/// `ShutdownSystem` codes (1=shutdown 2=reboot 0=logout) -> argv.
/// systemd is the near-universal init on desktop Linux; logout goes
/// through loginctl. Pure so the mapping is unit-testable — actually
/// running these in a test would be a very bad day.
fn shutdown_argv(code: i32) -> Option<&'static [&'static str]> {
    match code {
        1 => Some(&["systemctl", "poweroff"]),
        2 => Some(&["systemctl", "reboot"]),
        0 => Some(&["loginctl", "terminate-session", "self"]),
        _ => None,
    }
}

fn spawn_detached(argv: &[&str]) {
    if let Some((prog, args)) = argv.split_first() {
        if let Err(e) = std::process::Command::new(prog).args(args).spawn() {
            eprintln!("openrecorder: warning: failed to run {prog}: {e}");
        }
    }
}

impl PlatformHost for LinuxHost {
    // ---- cursor / mouse ----
    fn set_cursor_pos(&self, x: i32, y: i32) {
        self.stamp_injected();
        self.with_enigo(|e| {
            let _ = e.move_mouse(x, y, Coordinate::Abs);
        });
    }
    fn get_cursor_pos(&self) -> Option<(i32, i32)> {
        self.with_enigo(|e| e.location().ok()).flatten()
    }
    fn send_mouse_button(&self, code: MouseEventCodes, delta: i32) {
        self.stamp_injected();
        match code {
            MouseEventCodes::Wheel | MouseEventCodes::HorizontalWheel => {
                let vertical = code == MouseEventCodes::Wheel;
                let clicks = {
                    let mut res = self
                        .wheel_residual
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let slot = if vertical { &mut res.0 } else { &mut res.1 };
                    let (clicks, rem) = wheel_clicks(*slot, delta);
                    *slot = rem;
                    clicks
                };
                if clicks == 0 {
                    return;
                }
                // Windows: positive vertical delta = wheel up/away;
                // enigo: positive = scroll down. Horizontal agrees
                // (positive = right) on both.
                let (length, axis) = if vertical {
                    (-clicks, Axis::Vertical)
                } else {
                    (clicks, Axis::Horizontal)
                };
                self.with_enigo(|e| {
                    let _ = e.scroll(length, axis);
                });
            }
            MouseEventCodes::Move | MouseEventCodes::Other(_) => {}
            _ => {
                let (button, direction) = match code {
                    MouseEventCodes::LeftButtonDown => (Button::Left, Direction::Press),
                    MouseEventCodes::LeftButtonUp => (Button::Left, Direction::Release),
                    MouseEventCodes::RightButtonDown => (Button::Right, Direction::Press),
                    MouseEventCodes::RightButtonUp => (Button::Right, Direction::Release),
                    MouseEventCodes::MiddleButtonDown => (Button::Middle, Direction::Press),
                    MouseEventCodes::MiddleButtonUp => (Button::Middle, Direction::Release),
                    MouseEventCodes::Click => (Button::Left, Direction::Click),
                    MouseEventCodes::RightClick => (Button::Right, Direction::Click),
                    _ => unreachable!("wheel/move/other handled above"),
                };
                self.with_enigo(|e| {
                    let _ = e.button(button, direction);
                });
            }
        }
    }

    // ---- keyboard ----
    fn send_key(&self, vk: i32, event: KeyboardEventType) {
        let Some(key) = vk_to_key(vk) else {
            return;
        };
        self.stamp_injected();
        let direction = match event {
            KeyboardEventType::KeyDown => Direction::Press,
            KeyboardEventType::KeyUp => Direction::Release,
            KeyboardEventType::KeyPress => Direction::Click,
        };
        self.with_enigo(|e| {
            let _ = e.key(key, direction);
        });
    }

    // ---- clipboard ----
    fn clipboard_get_text(&self) -> Option<String> {
        self.with_clipboard(|c| c.get_text().ok()).flatten()
    }
    fn clipboard_set_text(&self, text: &str) {
        self.with_clipboard(|c| {
            let _ = c.set_text(text.to_owned());
        });
    }
    fn clipboard_clear(&self) {
        self.with_clipboard(|c| {
            let _ = c.clear();
        });
    }
    fn clipboard_try_set_text(&self, text: &str) -> bool {
        self.with_clipboard(|c| c.set_text(text.to_owned()).is_ok())
            .unwrap_or(false)
    }

    // ---- screen geometry + capture ----
    fn screen_width(&self) -> i32 {
        self.with_enigo(|e| e.main_display().map(|(w, _)| w).unwrap_or(0))
            .unwrap_or(0)
    }
    fn screen_height(&self) -> i32 {
        self.with_enigo(|e| e.main_display().map(|(_, h)| h).unwrap_or(0))
            .unwrap_or(0)
    }
    /// Strict variant: a rect that had to be clamped to the root
    /// window would shift the buffer origin, which this method's
    /// contract forbids — return `None` and let origin-aware
    /// callers use `capture_screen_rgb24_located`.
    fn capture_screen_rgb24(&self, rect: Rect) -> Option<ScreenCaptureRgb24> {
        let cap = self.capture_screen_rgb24_located(rect)?;
        (cap.origin_x == rect.left
            && cap.origin_y == rect.top
            && cap.image.width == rect.width()
            && cap.image.height == rect.height())
        .then_some(cap.image)
    }
    fn capture_screen_rgb24_located(&self, rect: Rect) -> Option<ScreenCapture> {
        self.with_x11(|x| x.capture(rect)).flatten()
    }
    /// 1x1 capture -> 0xRRGGBB, like the macOS backend. Off-screen
    /// coordinates yield `None` (the clamp intersection is empty),
    /// which routes `get_pixel_color` to its sentinel instead of a
    /// fake black pixel.
    fn get_pixel_rgb(&self, x: i32, y: i32) -> Option<u32> {
        let cap = self.capture_screen_rgb24_located(Rect::new(
            x,
            y,
            x.wrapping_add(1),
            y.wrapping_add(1),
        ))?;
        if cap.origin_x != x || cap.origin_y != y || cap.image.rgb24.len() < 3 {
            return None;
        }
        let b = &cap.image.rgb24;
        Some((u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]))
    }

    // ---- windows (EWMH/ICCCM, see X11Capture window ops) ----
    fn get_foreground_window_rect(&self) -> Option<Rect> {
        self.with_x11(|x| x.foreground_window().and_then(|w| x.rect_of(w)))
            .flatten()
    }
    fn foreground_window_rect_strict(&self) -> Option<Option<Rect>> {
        self.with_x11(|x| x.foreground_window().map(|w| x.rect_of(w)))
            .flatten()
    }
    fn is_foreground_window_special(&self) -> bool {
        // No foreground window, desktop/dock, or our own process
        // (the macOS backend's pid analogue of the strip-HWND
        // check; narrowing to the strip window needs the same
        // UI<->engine plumbing macOS lacks).
        match self.with_x11(|x| {
            x.foreground_window().map(|w| {
                let special_type = x.atoms.is_some_and(|a| x.is_desktop_or_dock(&a, w));
                let own = x.atoms.is_some_and(|a| {
                    x.prop_u32s(w, a.net_wm_pid)
                        .and_then(|v| v.first().copied())
                        == Some(std::process::id())
                });
                special_type || own
            })
        }) {
            Some(Some(special)) => special,
            // No X11 at all: no foreground window exists, which
            // the Windows check also reports as special.
            _ => true,
        }
    }
    fn window_titles(&self) -> Vec<String> {
        self.with_x11(|x| x.list_windows().into_iter().map(|(_, t)| t).collect())
            .unwrap_or_default()
    }
    fn foreground_window_title(&self) -> Option<String> {
        self.with_x11(|x| {
            let atoms = x.atoms?;
            x.title_of(&atoms, x.foreground_window()?)
        })
        .flatten()
    }
    fn window_exists(&self, title: &str, treat_as_regex: bool) -> bool {
        // Windows `WindowExists` semantics exactly: match against
        // the titles list, invalid regex = false (never a panic
        // on this path, unlike close/switch/move).
        let titles = self.window_titles();
        let regex = if treat_as_regex {
            match super::windows_pure::build_case_insensitive_regex(title) {
                Some(re) => Some(re),
                None => return false,
            }
        } else {
            None
        };
        titles
            .iter()
            .any(|item| crate::command::window_exists_item_match(item, title, regex.as_ref()))
    }
    fn close_window_by_title(&self, title: &str, treat_as_regex: bool) {
        self.with_x11(|x| {
            if let Some(w) = x.find_window(title, treat_as_regex) {
                x.close_window(w);
            }
        });
    }
    fn switch_to_window_by_title(&self, title: &str, treat_as_regex: bool) {
        self.with_x11(|x| {
            if let Some(w) = x.find_window(title, treat_as_regex) {
                x.switch_to_window(w);
            }
        });
    }
    fn set_window_rect_by_title(
        &self,
        title: &str,
        treat_as_regex: bool,
        state: i32,
        rect: Option<Rect>,
    ) {
        // Two enumeration passes like the Windows backend / C#
        // (`SetWindowStateWindowByCaption` then
        // `ResizeWindowByCaption`): the state change can alter
        // stacking, so the rect leg re-finds its window.
        self.with_x11(|x| {
            if let Some(w) = x.find_window(title, treat_as_regex) {
                x.set_window_state(w, state);
            }
            if let Some(r) = rect {
                if let Some(w) = x.find_window(title, treat_as_regex) {
                    x.move_resize(w, r);
                }
            }
        });
    }
    fn window_info_by_title(&self, caption: &str) -> Option<(i32, Rect)> {
        self.with_x11(|x| {
            let w = x.find_window(caption, false)?;
            Some((x.state_of(w), x.rect_of(w).unwrap_or(Rect::EMPTY)))
        })
        .flatten()
    }

    // ---- processes / launchers: real already in HeadlessHost ----
    fn process_exists(&self, name: &str, treat_as_regex: bool) -> bool {
        self.inner.process_exists(name, treat_as_regex)
    }
    fn process_exists_checked(&self, name: &str, treat_as_regex: bool) -> Option<bool> {
        self.inner.process_exists_checked(name, treat_as_regex)
    }
    fn process_names(&self) -> Vec<String> {
        self.inner.process_names()
    }
    fn open_url(&self, url: &str) {
        self.inner.open_url(url);
    }
    fn open_url_checked(&self, url: &str) -> Result<(), String> {
        self.inner.open_url_checked(url)
    }
    fn open_file(&self, path: &str, arguments: &str, run_as_admin: bool) {
        self.inner.open_file(path, arguments, run_as_admin);
    }

    // ---- misc ----
    fn shutdown_system(&self, code: i32) {
        if let Some(argv) = shutdown_argv(code) {
            spawn_detached(argv);
        }
    }
    fn lock_workstation(&self) {
        spawn_detached(&["loginctl", "lock-session"]);
    }
    fn connect_vpn(&self, name: &str) {
        // NetworkManager is the Linux analogue of the RAS phonebook.
        spawn_detached(&["nmcli", "connection", "up", name]);
    }
    fn tick_count(&self) -> i64 {
        self.inner.tick_count()
    }
    fn last_injected_input_ms(&self) -> i64 {
        self.last_injected_ms.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vk_mapping_letters_digits() {
        assert_eq!(vk_to_key(0x41), Some(Key::Unicode('a')));
        assert_eq!(vk_to_key(0x5A), Some(Key::Unicode('z')));
        assert_eq!(vk_to_key(0x30), Some(Key::Unicode('0')));
        assert_eq!(vk_to_key(0x39), Some(Key::Unicode('9')));
    }

    #[test]
    fn vk_mapping_named_and_modifiers() {
        assert_eq!(vk_to_key(0x0D), Some(Key::Return));
        assert_eq!(vk_to_key(0x1B), Some(Key::Escape));
        assert_eq!(vk_to_key(0xA2), Some(Key::LControl));
        assert_eq!(vk_to_key(0xA3), Some(Key::RControl));
        assert_eq!(vk_to_key(0xA4), Some(Key::LMenu));
        assert_eq!(vk_to_key(0x5B), Some(Key::Meta));
        assert_eq!(vk_to_key(0x25), Some(Key::LeftArrow));
        assert_eq!(vk_to_key(0x70), Some(Key::F1));
        assert_eq!(vk_to_key(0x7B), Some(Key::F12));
        assert_eq!(vk_to_key(0x87), Some(Key::F24));
        assert_eq!(vk_to_key(0x60), Some(Key::Numpad0));
        assert_eq!(vk_to_key(0x69), Some(Key::Numpad9));
        assert_eq!(vk_to_key(0xBA), Some(Key::Unicode(';')));
        assert_eq!(vk_to_key(0xDE), Some(Key::Unicode('\'')));
    }

    #[test]
    fn vk_mapping_unmapped_is_none() {
        assert_eq!(vk_to_key(0x00), None);
        assert_eq!(vk_to_key(0x88), None); // F25: beyond enigo/Windows range here
        assert_eq!(vk_to_key(999), None);
        assert_eq!(vk_to_key(-1), None);
    }

    #[test]
    fn wheel_sub_notch_deltas_accumulate() {
        // 3 x 40 = one notch, remainder carries.
        let (c, r) = wheel_clicks(0, 40);
        assert_eq!((c, r), (0, 40));
        let (c, r) = wheel_clicks(r, 40);
        assert_eq!((c, r), (0, 80));
        let (c, r) = wheel_clicks(r, 40);
        assert_eq!((c, r), (1, 0));
        // Negative direction, and a multi-notch delta.
        assert_eq!(wheel_clicks(0, -120), (-1, 0));
        assert_eq!(wheel_clicks(30, 360), (3, 30));
        assert_eq!(wheel_clicks(-30, -360), (-3, -30));
    }

    #[test]
    fn shutdown_codes_map_to_systemd_argv() {
        assert_eq!(shutdown_argv(1), Some(&["systemctl", "poweroff"][..]));
        assert_eq!(shutdown_argv(2), Some(&["systemctl", "reboot"][..]));
        assert_eq!(
            shutdown_argv(0),
            Some(&["loginctl", "terminate-session", "self"][..])
        );
        assert_eq!(shutdown_argv(3), None);
        assert_eq!(shutdown_argv(-1), None);
    }

    const MASKS_888: (u32, u32, u32) = (0x00ff_0000, 0x0000_ff00, 0x0000_00ff);

    #[test]
    fn zpixmap_32bpp_lsb_first_bgrx_to_rgb() {
        // Depth-24-in-32bpp, LSBFirst: bytes are B,G,R,X per pixel.
        let data = [0x30, 0x20, 0x10, 0xff, 0x03, 0x02, 0x01, 0x00];
        let rgb = zpixmap_to_rgb24(&data, 2, 1, 32, 32, true, MASKS_888).unwrap();
        assert_eq!(rgb, [0x10, 0x20, 0x30, 0x01, 0x02, 0x03]);
    }

    #[test]
    fn zpixmap_32bpp_msb_first_to_rgb() {
        // MSBFirst: bytes are X,R,G,B per pixel.
        let data = [0xff, 0x10, 0x20, 0x30];
        let rgb = zpixmap_to_rgb24(&data, 1, 1, 32, 32, false, MASKS_888).unwrap();
        assert_eq!(rgb, [0x10, 0x20, 0x30]);
    }

    #[test]
    fn zpixmap_24bpp_packed_rows_with_scanline_padding() {
        // 24bpp, pad 32: each 1px row is 3 bytes + 1 pad byte.
        let data = [0x30, 0x20, 0x10, 0xee, 0x03, 0x02, 0x01, 0xee];
        let rgb = zpixmap_to_rgb24(&data, 1, 2, 24, 32, true, MASKS_888).unwrap();
        assert_eq!(rgb, [0x10, 0x20, 0x30, 0x01, 0x02, 0x03]);
        // Unpadded last row is accepted too.
        let rgb = zpixmap_to_rgb24(&data[..7], 1, 2, 24, 32, true, MASKS_888).unwrap();
        assert_eq!(rgb, [0x10, 0x20, 0x30, 0x01, 0x02, 0x03]);
    }

    #[test]
    fn zpixmap_16bpp_565_scales_components() {
        let masks = (0xf800, 0x07e0, 0x001f);
        // Pure red, pure green, mid grey (16,32,16 -> 132,130,132).
        let px: [u16; 3] = [0xf800, 0x07e0, (16 << 11) | (32 << 5) | 16];
        let data: Vec<u8> = px.iter().flat_map(|p| p.to_le_bytes()).collect();
        let rgb = zpixmap_to_rgb24(&data, 3, 1, 16, 32, true, masks).unwrap();
        assert_eq!(rgb, [255, 0, 0, 0, 255, 0, 132, 130, 132]);
    }

    #[test]
    fn zpixmap_rejects_unsupported_or_short_payloads() {
        assert_eq!(
            zpixmap_to_rgb24(&[0; 8], 2, 1, 8, 32, true, MASKS_888),
            None
        );
        assert_eq!(
            zpixmap_to_rgb24(&[0; 4], 2, 1, 32, 32, true, MASKS_888),
            None
        );
        assert_eq!(zpixmap_to_rgb24(&[], 0, 1, 32, 32, true, MASKS_888), None);
        assert_eq!(
            zpixmap_to_rgb24(&[0; 4], 1, 1, 32, 32, true, (0, 0xff00, 0xff)),
            None
        );
        // Non-contiguous mask is not a TrueColor visual.
        assert_eq!(
            zpixmap_to_rgb24(&[0; 4], 1, 1, 32, 32, true, (0xff00ff, 0xff00, 0xff)),
            None
        );
    }

    #[test]
    fn clamp_to_root_intersects_and_rejects_offscreen() {
        assert_eq!(
            clamp_to_root(Rect::new(-10, -5, 100, 50), 1280, 800),
            Some(Rect::new(0, 0, 100, 50))
        );
        assert_eq!(
            clamp_to_root(Rect::new(1200, 700, 2000, 900), 1280, 800),
            Some(Rect::new(1200, 700, 1280, 800))
        );
        assert_eq!(clamp_to_root(Rect::new(-50, 0, -1, 10), 1280, 800), None);
        assert_eq!(clamp_to_root(Rect::new(0, 800, 10, 900), 1280, 800), None);
        assert_eq!(clamp_to_root(Rect::new(10, 10, 10, 20), 1280, 800), None);
    }

    #[test]
    fn decode_title_utf8_latin1_nul_and_truncation() {
        assert_eq!(
            decode_title("caf\u{e9} \u{2615}".as_bytes(), true).as_deref(),
            Some("caf\u{e9} \u{2615}")
        );
        // WM_NAME STRING is Latin-1: 0xe9 is é, not invalid UTF-8.
        assert_eq!(
            decode_title(b"caf\xe9", false).as_deref(),
            Some("caf\u{e9}")
        );
        assert_eq!(decode_title(b"Title\0\0", true).as_deref(), Some("Title"));
        assert_eq!(decode_title(b"", true), None);
        assert_eq!(decode_title(b"\0\0", false), None);
        let long = vec![b'a'; 300];
        assert_eq!(decode_title(&long, true).unwrap().chars().count(), 255);
    }

    #[test]
    fn parse_u32s_format32_only() {
        let mut bytes = Vec::new();
        for v in [1u32, 0xdead_beef, 42] {
            bytes.extend_from_slice(&v.to_ne_bytes());
        }
        bytes.push(0xff); // trailing partial CARD32 is dropped
        assert_eq!(parse_u32s(&bytes, 32), [1, 0xdead_beef, 42]);
        assert!(parse_u32s(&bytes, 8).is_empty());
        assert!(parse_u32s(&[], 32).is_empty());
    }

    #[test]
    fn window_state_code_minimized_beats_maximized() {
        assert_eq!(window_state_code(true, true, true, false), 1);
        assert_eq!(window_state_code(false, false, false, true), 1);
        assert_eq!(window_state_code(false, true, true, false), 2);
        // One axis only is a snap, not maximized.
        assert_eq!(window_state_code(false, true, false, false), 0);
        assert_eq!(window_state_code(false, false, false, false), 0);
    }

    #[test]
    fn moveresize_and_state_message_payloads() {
        let data = moveresize_data(Rect::new(10, 20, 110, 70));
        assert_eq!(data[1..], [10, 20, 100, 50]);
        assert_eq!(data[0] & 0xff, 1, "NorthWest gravity");
        assert_eq!(data[0] >> 8 & 0xf, 0xf, "x/y/w/h present");
        assert_eq!(data[0] >> 12 & 0xf, 1, "source = application");
        // Degenerate sizes clamp to 1 (X rejects 0 geometry).
        assert_eq!(moveresize_data(Rect::new(0, 0, 0, -5))[3..], [1, 1]);
        assert_eq!(net_wm_state_data(1, 7, 8), [1, 7, 8, 1, 0]);
        assert_eq!(net_wm_state_data(0, 7, 0), [0, 7, 0, 1, 0]);
    }

    #[test]
    fn frame_extents_expand_client_rect() {
        assert_eq!(
            apply_frame_extents(Rect::new(100, 100, 300, 200), [5, 5, 30, 5]),
            Rect::new(95, 70, 305, 205)
        );
        assert_eq!(
            apply_frame_extents(Rect::new(0, 0, 10, 10), [0, 0, 0, 0]),
            Rect::new(0, 0, 10, 10)
        );
    }

    #[test]
    fn headless_degradation_is_safe_without_display() {
        // In CI / this VM there is no DISPLAY: every X11 op must be a
        // safe no-op / empty result, never a panic or hang. (If a
        // developer runs this on a real desktop the same calls are
        // harmless queries; injection calls are avoided here.)
        let host = LinuxHost::new();
        if std::env::var_os("DISPLAY").is_none() {
            assert_eq!(host.get_cursor_pos(), None);
            assert_eq!(host.screen_width(), 0);
            assert_eq!(host.screen_height(), 0);
            assert_eq!(host.clipboard_get_text(), None);
            assert!(!host.clipboard_try_set_text("x"));
            assert!(host.capture_screen_rgb24(Rect::new(0, 0, 10, 10)).is_none());
            assert!(host
                .capture_screen_rgb24_located(Rect::new(0, 0, 10, 10))
                .is_none());
            assert_eq!(host.get_pixel_rgb(0, 0), None);
            assert!(host.window_titles().is_empty());
            assert_eq!(host.foreground_window_title(), None);
            assert!(!host.window_exists("anything", false));
            assert_eq!(host.get_foreground_window_rect(), None);
            assert_eq!(host.foreground_window_rect_strict(), None);
            assert!(host.is_foreground_window_special());
            assert_eq!(host.window_info_by_title("anything"), None);
            host.close_window_by_title("anything", false);
            host.switch_to_window_by_title("anything", false);
            host.set_window_rect_by_title("anything", false, 0, Some(Rect::new(0, 0, 10, 10)));
            host.send_key(0x41, KeyboardEventType::KeyPress);
            host.send_mouse_button(MouseEventCodes::Click, 0);
            host.set_cursor_pos(10, 10);
        }
        // Delegated real ops work regardless of display.
        assert!(!host.process_exists("zzz_no_such_process_zzz", false));
        assert!(host.tick_count() >= 0);
    }
    /// Real X11 round-trip — run under a virtual display:
    /// `xvfb-run -a cargo test -p openrecorder-engine --lib -- --ignored linux_host_x11`
    #[test]
    #[ignore = "needs an X11 DISPLAY (xvfb-run)"]
    fn linux_host_x11_round_trip() {
        assert!(std::env::var_os("DISPLAY").is_some(), "DISPLAY required");
        let host = LinuxHost::new();
        assert!(host.screen_width() > 0, "main_display width");
        assert!(host.screen_height() > 0, "main_display height");
        host.set_cursor_pos(123, 45);
        assert_eq!(host.get_cursor_pos(), Some((123, 45)));
        assert!(host.clipboard_try_set_text("openrecorder-linux-test"));
        assert_eq!(
            host.clipboard_get_text().as_deref(),
            Some("openrecorder-linux-test")
        );
        host.clipboard_clear();
        // Injection calls must not panic/error out the host.
        host.send_key(0x41, KeyboardEventType::KeyPress);
        host.send_mouse_button(MouseEventCodes::Click, 0);
        host.send_mouse_button(MouseEventCodes::Wheel, 120);
        assert!(host.last_injected_input_ms() > 0 || host.tick_count() == 0);
    }

    /// Real X11 capture round-trip — paint a known colour and read
    /// it back: `xvfb-run -a cargo test -p openrecorder-engine --lib
    /// -- --ignored linux_host_x11_capture`
    #[test]
    #[ignore = "needs an X11 DISPLAY (xvfb-run)"]
    fn linux_host_x11_capture_round_trip() {
        use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};
        assert!(std::env::var_os("DISPLAY").is_some(), "DISPLAY required");
        // Paint a solid red override-redirect window at (50,50).
        let (conn, screen_num) = x11rb::connect(None).unwrap();
        let screen = &conn.setup().roots[screen_num];
        // Full-red raw pixel for whatever depth the server runs
        // (0x00ff0000 at depth 24, 0xf800 at depth 16, ...).
        let red_pixel = visual_masks(screen, screen.root_depth, screen.root_visual)
            .map(|(r, _, _)| r)
            .unwrap_or(0x00ff_0000);
        let win = conn.generate_id().unwrap();
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            win,
            screen.root,
            50,
            50,
            40,
            40,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new()
                .background_pixel(red_pixel)
                .override_redirect(1),
        )
        .unwrap();
        conn.map_window(win).unwrap();
        // Round-trip a request so the map + background fill are done.
        conn.get_input_focus().unwrap().reply().unwrap();

        let host = LinuxHost::new();
        // Region capture: dims, origin, buffer size, known colour.
        let cap = host
            .capture_screen_rgb24_located(Rect::new(50, 50, 90, 90))
            .expect("capture painted window");
        assert_eq!((cap.origin_x, cap.origin_y), (50, 50));
        assert_eq!((cap.image.width, cap.image.height), (40, 40));
        assert_eq!(cap.image.rgb24.len(), 40 * 40 * 3);
        assert_eq!(&cap.image.rgb24[..3], [0xff, 0x00, 0x00]);
        // Single-pixel read agrees with the capture.
        assert_eq!(host.get_pixel_rgb(55, 55), Some(0x00ff_0000));
        // Plain capture of a fully on-screen rect works; a partially
        // off-screen one is refused (no shifted origin), while the
        // located variant reports the clamp.
        assert!(host
            .capture_screen_rgb24(Rect::new(50, 50, 90, 90))
            .is_some());
        assert!(host
            .capture_screen_rgb24(Rect::new(-10, 50, 90, 90))
            .is_none());
        let clamped = host
            .capture_screen_rgb24_located(Rect::new(-10, 50, 90, 90))
            .expect("clamped capture");
        assert_eq!((clamped.origin_x, clamped.image.width), (0, 90));
        // Fully off-screen / inverted: None, never fake black.
        assert!(host
            .capture_screen_rgb24_located(Rect::new(-100, -100, -1, -1))
            .is_none());
        assert!(host
            .capture_screen_rgb24(Rect::new(90, 90, 50, 50))
            .is_none());
        assert_eq!(host.get_pixel_rgb(-1, -1), None);
        assert_eq!(host.get_pixel_rgb(i32::MAX, i32::MAX), None);
        conn.destroy_window(win).unwrap();
    }

    /// Real X11 window-ops round-trip, both legs: no WM (Xvfb
    /// plain-X fallback) and a simulated EWMH WM (root properties
    /// + SubstructureRedirect selection on the test connection, so
    /// the client messages the host sends are received and
    /// asserted). `xvfb-run -a cargo test -p openrecorder-engine
    /// --lib -- --ignored linux_host_x11_window`
    #[test]
    #[ignore = "needs an X11 DISPLAY (xvfb-run)"]
    fn linux_host_x11_window_round_trip() {
        use x11rb::protocol::xproto::{
            ChangeWindowAttributesAux, CreateWindowAux, PropMode, WindowClass,
        };
        use x11rb::protocol::Event;
        assert!(std::env::var_os("DISPLAY").is_some(), "DISPLAY required");
        let (conn, screen_num) = x11rb::connect(None).unwrap();
        let root = conn.setup().roots[screen_num].root;
        let atom = |name: &str| {
            conn.intern_atom(false, name.as_bytes())
                .unwrap()
                .reply()
                .unwrap()
                .atom
        };
        let set_prop32 = |window: u32, name: &str, values: &[u32]| {
            let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_ne_bytes()).collect();
            conn.change_property(
                PropMode::REPLACE,
                window,
                atom(name),
                AtomEnum::CARDINAL,
                32,
                values.len() as u32,
                &bytes,
            )
            .unwrap();
        };
        let set_title = |window: u32, name: &str, value: &str, type_: u32| {
            conn.change_property(
                PropMode::REPLACE,
                window,
                atom(name),
                type_,
                8,
                value.len() as u32,
                value.as_bytes(),
            )
            .unwrap();
        };
        let make_window = |x: i16, y: i16, w: u16, h: u16, override_redirect: bool| {
            let win = conn.generate_id().unwrap();
            conn.create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                win,
                root,
                x,
                y,
                w,
                h,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().override_redirect(u32::from(override_redirect)),
            )
            .unwrap();
            conn.map_window(win).unwrap();
            win
        };
        // Drain pending events; return the next ClientMessage.
        let next_client_message = |conn: &RustConnection| {
            for _ in 0..200 {
                match conn.poll_for_event().unwrap() {
                    Some(Event::ClientMessage(e)) => return e,
                    Some(_) => continue,
                    None => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            }
            panic!("no ClientMessage received");
        };
        let sync = |conn: &RustConnection| {
            conn.get_input_focus().unwrap().reply().unwrap();
        };

        let alpha = make_window(10, 10, 100, 50, false);
        set_title(
            alpha,
            "WM_NAME",
            "Alpha Window",
            u32::from(AtomEnum::STRING),
        );
        let beta = make_window(200, 100, 120, 60, false);
        set_title(beta, "WM_NAME", "Beta WM Name", u32::from(AtomEnum::STRING));
        set_title(beta, "_NET_WM_NAME", "Beta Window", atom("UTF8_STRING"));
        let ghost = make_window(0, 300, 50, 50, true);
        set_title(
            ghost,
            "WM_NAME",
            "Ghost Window",
            u32::from(AtomEnum::STRING),
        );
        sync(&conn);

        let host = LinuxHost::new();
        // Enumeration (fallback): titled, mapped, non-override only;
        // _NET_WM_NAME beats WM_NAME.
        let titles = host.window_titles();
        assert!(titles.iter().any(|t| t == "Alpha Window"), "{titles:?}");
        assert!(titles.iter().any(|t| t == "Beta Window"), "{titles:?}");
        assert!(!titles.iter().any(|t| t == "Ghost Window"), "{titles:?}");
        assert!(host.window_exists("Alpha Window", false));
        assert!(host.window_exists("Alpha*", false));
        assert!(host.window_exists("^beta", true));
        assert!(!host.window_exists("(", true), "invalid regex = false");
        assert!(!host.window_exists("No Such Window", false));

        // Foreground via input focus (no WM): title + exact rect.
        conn.set_input_focus(InputFocus::PARENT, beta, x11rb::CURRENT_TIME)
            .unwrap();
        sync(&conn);
        assert_eq!(
            host.foreground_window_title().as_deref(),
            Some("Beta Window")
        );
        assert_eq!(
            host.get_foreground_window_rect(),
            Some(Rect::new(200, 100, 320, 160))
        );
        assert_eq!(
            host.foreground_window_rect_strict(),
            Some(Some(Rect::new(200, 100, 320, 160)))
        );
        assert!(!host.is_foreground_window_special());
        assert_eq!(
            host.window_info_by_title("alpha window"),
            Some((0, Rect::new(10, 10, 110, 60)))
        );

        // Move/resize (fallback ConfigureWindow), then switch
        // (map/raise/focus), then close (WM_DELETE_WINDOW).
        host.set_window_rect_by_title("Alpha Window", false, 0, Some(Rect::new(30, 40, 230, 140)));
        sync(&conn);
        assert_eq!(
            host.window_info_by_title("Alpha Window"),
            Some((0, Rect::new(30, 40, 230, 140)))
        );
        host.switch_to_window_by_title("Alpha Window", false);
        sync(&conn);
        assert_eq!(
            conn.get_input_focus().unwrap().reply().unwrap().focus,
            alpha
        );
        host.close_window_by_title("Beta Window", false);
        let msg = next_client_message(&conn);
        assert_eq!(msg.window, beta);
        assert_eq!(msg.type_, atom("WM_PROTOCOLS"));
        assert_eq!(msg.data.as_data32()[0], atom("WM_DELETE_WINDOW"));

        // Minimize without a WM unmaps.
        host.set_window_rect_by_title("Alpha Window", false, 1, None);
        sync(&conn);
        let attrs = conn.get_window_attributes(alpha).unwrap().reply().unwrap();
        assert_eq!(attrs.map_state, MapState::UNMAPPED);
        conn.map_window(alpha).unwrap();
        sync(&conn);

        // Simulate an EWMH WM: supporting-check window, client
        // list, active window, and this connection selecting
        // SubstructureRedirect on root to receive requests.
        let wm_check = make_window(0, 0, 1, 1, true);
        set_prop32(wm_check, "_NET_SUPPORTING_WM_CHECK", &[wm_check]);
        set_prop32(root, "_NET_SUPPORTING_WM_CHECK", &[wm_check]);
        set_prop32(root, "_NET_CLIENT_LIST", &[alpha, beta]);
        set_prop32(root, "_NET_ACTIVE_WINDOW", &[beta]);
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY),
        )
        .unwrap();
        sync(&conn);
        // _NET_ACTIVE_WINDOW wins over the input focus (alpha).
        assert_eq!(
            host.foreground_window_title().as_deref(),
            Some("Beta Window")
        );
        let titles = host.window_titles();
        assert_eq!(titles, ["Alpha Window", "Beta Window"]);

        host.close_window_by_title("Alpha Window", false);
        let msg = next_client_message(&conn);
        assert_eq!((msg.window, msg.type_), (alpha, atom("_NET_CLOSE_WINDOW")));
        host.set_window_rect_by_title("Alpha Window", false, 2, None);
        let msg = next_client_message(&conn);
        assert_eq!((msg.window, msg.type_), (alpha, atom("_NET_WM_STATE")));
        assert_eq!(msg.data.as_data32()[0], 1, "add maximized");
        host.set_window_rect_by_title("Alpha Window", false, 0, Some(Rect::new(5, 6, 105, 56)));
        // Normal-state leg sends two _NET_WM_STATE removes first.
        let _ = next_client_message(&conn);
        let _ = next_client_message(&conn);
        let msg = next_client_message(&conn);
        assert_eq!(
            (msg.window, msg.type_),
            (alpha, atom("_NET_MOVERESIZE_WINDOW"))
        );
        assert_eq!(msg.data.as_data32()[1..], [5, 6, 100, 50]);
        host.switch_to_window_by_title("Beta Window", false);
        let msg = next_client_message(&conn);
        assert_eq!((msg.window, msg.type_), (beta, atom("_NET_ACTIVE_WINDOW")));

        // Clean up the simulated WM so other tests see a bare X.
        for name in [
            "_NET_SUPPORTING_WM_CHECK",
            "_NET_CLIENT_LIST",
            "_NET_ACTIVE_WINDOW",
        ] {
            conn.delete_property(root, atom(name)).unwrap();
        }
        for win in [alpha, beta, ghost, wm_check] {
            conn.destroy_window(win).unwrap();
        }
        sync(&conn);
    }
}
