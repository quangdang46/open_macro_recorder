//! App-shell dialog wiring — the consumer half of `edit_flow`'s
//! [`MenuOutcome`]s. Every `ShowEditDialog`/`ShowMiscDialog`/prompt/
//! playback-request outcome produced by [`AppState`] is turned into the
//! matching Slint dialog here, and dialog results are fed back through
//! `confirm_dialog`/`cancel_dialog`/`replace_command` exactly like the
//! C# `ShowDialog` + `DialogResult` flow.
//!
//! Structure:
//!
//! - [`ShellCtx`] bundles the UI-thread state the shell closures need
//!   (`AppState`, [`RecorderApp`], the refresh flag and the main-window
//!   weak handle for the F3 hide-recorder hook).
//! - [`handle_menu_outcome`] is the single dispatch point `main.rs`
//!   calls; it recurses for outcomes that produce further outcomes
//!   (`ConfirmDiscard` -> `menu_action_confirmed`, `PromptInteger` ->
//!   `play_x_times`, record-overwrite -> `Record`).
//! - Edit dialogs go through the batch openers: edit1/edit4 take an
//!   `on_closed(DialogOutcome)`; edit3 takes
//!   `on_closed(DialogOutcome, Option<SharedCommand>)` because those
//!   commands build fresh instances (no `EditDialogFields` variant) —
//!   the replacement is applied via `AppState::replace_command` before
//!   `confirm_dialog`, mirroring the C# `edited != cmd` path.
//! - Batch-2 openers return the form handle without chrome wiring (the
//!   `edit2_*.slint` forwarders landed with this bead), so
//!   [`attach_ok_cancel`]/[`attach_if_chrome`] subscribe
//!   `on_ok_pressed`/`on_cancel_pressed`/`on_test_pressed`/
//!   `on_help_pressed` here.
//!
//! internal notes (all documented, none silent):
//!
//! - `MessageBox.Show` is `rfd::MessageDialog` (modal, blocks the UI
//!   thread like WinForms); `OpenFileDialog`/`SaveFileDialog` are
//!   `rfd::FileDialog`. On a headless Linux without GTK/portal the rfd
//!   calls degrade to `None`/`false`.
//! - Playback `UiRequest::ConfirmYesNo` uses the same rfd Yes/No dialog;
//!   `PromptString`/`PromptInt` show the non-blocking `InputBoxForm`/
//!   `PromptForm` and answer the worker's channel on OK/cancel.
//! - `EditMoveWndForm.btnGetWndPos` has no `PlatformHost` GetSize
//!   equivalent, so `Edit2DialogHooks::window_probe` stays `None` (the
//!   button is a no-op until the engine grows a window-rect query).
//! - `EditRasForm`'s connection list is Windows-only
//!   (`RASHelper.GetRASConnectionsFromFile`); `ras_values` is empty.
//! - `tools.check-updates` has no updater backend; it shows
//!   `UpdateFailForm` directly (the "new version detected" sheet) with
//!   the documented choice handling.
//! - `file.compile-exe` compiles the live collection via
//!   [`app::compile_commands`] (trial cap + reminder/build dialogs).
//! - `tools.restart-admin` is a best-effort OS relaunch; failure is
//!   logged, not fatal.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use openrecorder_app as app;
use openrecorder_engine as eng;
use openrecorder_engine::command::SharedCommand;
use openrecorder_engine::host::PlaybackHost;
use slint::ComponentHandle;

use crate::dialogs_edit1::{self, DialogOutcome, DialogReject, EditDialogHooks};
use crate::dialogs_edit2::{
    self, BrowseTarget, CopyFileDraft, DelFileDraft, Edit2DialogHooks, FileOpenDraft,
    IfFileExistsDraft, IfProcessDraft, IncrClipDraft, MoveWndDraft, SetClipDraft, TypeDateDraft,
    TypeEnvirDraft, TypeTextDraft, WindowTitleDraft,
};
use crate::dialogs_edit3;
use crate::dialogs_edit4;
use crate::dialogs_misc::{self, UpdateFailChoice};
use crate::edit_flow::{
    AppState, DialogKind, FileOutcome, IntegerPrompt, MenuOutcome, MiscDialog, PlayRequest,
};
use crate::record_play::{PlayMode, RecorderApp, UiRequest};
use crate::{
    AboutForm, BulkEditTimeoutsForm, HotkeyBindDialog, LauncherWindow, MainWindow, PromptForm,
    SettingsForm,
    TrialForm, UpdateFailForm, UpdateProgressForm, WelcomeForm,
};

// ===========================================================================
// Context + shared helpers
// ===========================================================================

/// Everything a dialog closure needs, all UI-thread confined.
#[derive(Clone)]
pub struct ShellCtx {
    pub state: Rc<RefCell<AppState>>,
    pub recorder: RecorderApp,
    pub refresh: Rc<Cell<bool>>,
    /// Weak main-window handle — the mouse dialog's F3
    /// (`WinApi.HideMacroRecorder`) and window hide/show helpers.
    window: slint::Weak<MainWindow>,
    /// `IPlaybackHost` for the IF MESSAGE test button (rfd Yes/No).
    playback: Arc<dyn PlaybackHost>,
}

impl ShellCtx {
    pub fn new(
        state: Rc<RefCell<AppState>>,
        recorder: RecorderApp,
        refresh: Rc<Cell<bool>>,
        window: &MainWindow,
    ) -> Self {
        // Register the `CenterParent` anchor — idempotent.
        set_main_dialog_parent(window);
        Self {
            state,
            recorder,
            refresh,
            window: window.as_weak(),
            playback: Arc::new(ShellPlaybackHost),
        }
    }
}

/// `IPlaybackHost` for dialog-side `EvaluateCondition` calls (IF MESSAGE
/// test). Only `confirm_yes_no`/`show_message` are reachable from an
/// edit-dialog test; the rest answer like `HeadlessHost`.
struct ShellPlaybackHost;

impl PlaybackHost for ShellPlaybackHost {
    fn is_stopped(&self) -> bool {
        true
    }
    fn pause_playback(&mut self) {}
    fn resume_playback(&mut self) {}
    fn stop_playback(&mut self) {}
    fn pause_play_wait_for_user(&mut self) {}
    fn resume_play_wait_for_user(&mut self) {}
    fn show_message(&self, text: &str) {
        notify_user(text);
    }
    fn confirm_yes_no(&self, text: &str) -> bool {
        confirm_yes_no(text)
    }
    fn prompt_string(&self, _text: &str, _multiline: bool) -> String {
        String::new()
    }
    fn prompt_int(&self, _text: &str, default_value: i32) -> i32 {
        default_value
    }
    fn run_on_ui_thread(&self, action: Box<dyn FnOnce() + Send>) {
        // The IF-MESSAGE eval only reaches this from the UI thread.
        action();
    }
}

/// Copy the document collection into the [`RecorderApp`] collection —
/// moved here from `main.rs` so dialog callbacks can re-sync after
/// insert/edit/record mutations.
pub fn sync_recorder_collection(state: &Rc<RefCell<AppState>>, recorder: &RecorderApp) {
    let commands: Vec<SharedCommand> = state.borrow().collection().commands().to_vec();
    recorder.with_collection_mut(|c| {
        c.clear();
        for cmd in commands {
            c.add(cmd);
        }
    });
}

/// Push the document settings into the recorder (hotkeys, playback
/// count, record options) — `AppState` and `RecorderApp` keep separate
/// `Settings` copies, so every settings mutation re-syncs.
fn sync_settings(ctx: &ShellCtx) {
    ctx.recorder
        .set_settings(ctx.state.borrow().settings().clone());
}

/// Post-dialog bookkeeping shared by every edit outcome: mirror the
/// collection into the recorder and request a window refresh.
fn post_dialog(ctx: &ShellCtx) {
    sync_recorder_collection(&ctx.state, &ctx.recorder);
    sync_settings(ctx);
    ctx.refresh.set(true);
}

/// `CenterParent` anchor for dialog placement — the recorder's
/// [`MainWindow`] or the launcher's [`LauncherWindow`]. `slint::Window`
/// is not `Clone`, so the anchor stores the component weak and reads
/// geometry through `window()`.
enum DialogParent {
    Main(slint::Weak<MainWindow>),
    Launcher(slint::Weak<LauncherWindow>),
}

thread_local! {
    /// Set once by [`ShellCtx::new`] / [`set_launcher_dialog_parent`];
    /// `None` before then.
    static PARENT_WINDOW: RefCell<Option<DialogParent>> =
        const { RefCell::new(None) };
    /// `WelcomeForm.ShowDialog` blocks `MainForm_Shown` — `/sched` must
    /// wait for the dialog to close. Modeless Slint can't block, so the
    /// scheduler timer polls this flag instead.
    static WELCOME_OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Register the recorder main window as the `CenterParent` anchor —
/// called by [`ShellCtx::new`].
pub fn set_main_dialog_parent(window: &MainWindow) {
    PARENT_WINDOW.with(|p| *p.borrow_mut() = Some(DialogParent::Main(window.as_weak())));
}

/// Register the launcher window as the `CenterParent` anchor so
/// `EditHotkeyForm`/`SettingsForm` get `FormStartPosition.CenterParent`
/// placement. Called once by `openrecorder-launcher`.
pub fn set_launcher_dialog_parent(window: &LauncherWindow) {
    PARENT_WINDOW.with(|p| {
        *p.borrow_mut() = Some(DialogParent::Launcher(window.as_weak()))
    });
}

/// Whether the startup Welcome dialog is currently open.
pub fn welcome_dialog_open() -> bool {
    WELCOME_OPEN.with(Cell::get)
}

fn set_welcome_open(open: bool) {
    WELCOME_OPEN.with(|f| f.set(open));
}

/// `FormStartPosition.CenterParent` compatibility: move `form`'s window to the
/// centre of the main window. No-op when no parent is registered.
/// Retries briefly after `show()` — the OS window (and a real size)
/// only exists once the event loop has realised it; centring against a
/// 0x0 parent produces negative coordinates that the WM clamps to the
/// screen corner (observed: Welcome at 0,30 instead of centred).
pub fn center_dialog<T: ComponentHandle + 'static>(form: &T) {
    center_dialog_retry(form.as_weak(), 0, None);
}

fn center_dialog_retry<T: ComponentHandle + 'static>(
    weak: slint::Weak<T>,
    attempt: u8,
    last_parent_size: Option<(u32, u32)>,
) {
    // ~3s of retries covers the startup resize (the main window opens at
    // min-width and the tick grows it to 1476 over the first ~2s).
    const MAX_ATTEMPTS: u8 = 60;
    const RETRY: std::time::Duration = std::time::Duration::from_millis(50);
    let Some(form) = weak.upgrade() else {
        return;
    };
    // Read the parent's geometry while the component upgrade is alive —
    // `ComponentHandle::window()` borrows the component.
    let parent_geom = PARENT_WINDOW.with(|p| {
        let guard = p.borrow();
        let geom = |win: &slint::Window| (win.position(), win.size());
        match guard.as_ref() {
            Some(DialogParent::Main(w)) => w.upgrade().map(|c| geom(c.window())),
            Some(DialogParent::Launcher(w)) => w.upgrade().map(|c| geom(c.window())),
            None => None,
        }
    });
    let Some((parent_pos, parent_size)) = parent_geom else {
        return;
    };
    let child = form.window();
    // `size()` is the *content* size for decorated windows — the
    // CenterParent target is the outer frame, so add the native
    // titlebar/border extras (0 for `no-frame` windows).
    let inner = child.size();
    let (ex, ey) = crate::strips::native_frame_extra(child);
    let child_size = slint::PhysicalSize::new(
        inner.width.saturating_add(ex.max(0.0).round() as u32),
        inner.height.saturating_add(ey.max(0.0).round() as u32),
    );
    let dims = (parent_size.width, parent_size.height);
    let ready = dims.0 != 0 && dims.1 != 0 && child_size.width != 0 && child_size.height != 0;
    if ready {
        let x = parent_pos.x + (parent_size.width as i32 - child_size.width as i32) / 2;
        let y = parent_pos.y + (parent_size.height as i32 - child_size.height as i32) / 2;
        child.set_position(slint::PhysicalPosition::new(x, y));
    }
    // Stop once the parent size is stable across two readings — the
    // retry loop exists for the startup resize, not to fight a user
    // dragging the dialog after it is placed.
    let stable = ready && last_parent_size == Some(dims);
    if attempt < MAX_ATTEMPTS && !stable {
        let weak = weak.clone();
        slint::Timer::single_shot(RETRY, move || {
            center_dialog_retry(weak, attempt + 1, Some(dims));
        });
    }
}

/// `show()` + [`center_dialog`] + fixed-dialog chrome in one call so
/// every FixedDialog-family opener gets `CenterParent` placement and
/// the C# non-resizable/no-taskbar chrome without repeating the trio.
/// (Every C# dialog is a FixedDialog/FixedSingle/FixedToolWindow and
/// goes through here.)
pub(crate) fn show_centered<T: ComponentHandle + 'static>(
    form: &T,
) -> Result<(), slint::PlatformError> {
    form.show()?;
    center_dialog(form);
    crate::strips::install_fixed_dialog_chrome(form);
    register_dialog_caption_drag(form);
    Ok(())
}

/// Resizable variant of [`show_centered`] — `EditCSharpForm` is the
/// only C# `Sizable` dialog and the only caller.
pub(crate) fn show_centered_resizable<T: ComponentHandle + 'static>(
    form: &T,
) -> Result<(), slint::PlatformError> {
    form.show()?;
    center_dialog(form);
    crate::strips::install_dialog_chrome(form);
    register_dialog_caption_drag(form);
    Ok(())
}

// ---------- Borderless-dialog caption drag ----------
//
// `WindowMoveArea` routes to winit `drag_window()`, which is a no-op on
// the macOS backend (`currentEvent` is nil by the time Slint sees the
// move). Same workaround as the main caption: a ~12ms tick polls the
// global mouse state and drags the OS window natively while the left
// button is held inside a registered dialog's caption band (top 32px,
// excluding the 46px close button — matching `WindowMoveArea`'s rect).

struct CaptionDragWindow {
    /// Re-resolves a fresh `WindowHandle` per tick — a handle captured
    /// before the winit window is realized falls back to the adapter
    /// variant, which cannot produce an `NSWindow`.
    resolve: Box<dyn Fn() -> Option<slint::WindowHandle>>,
    /// Physical-px scale — only the Windows hit-test needs it (macOS
    /// works in points throughout).
    #[allow(dead_code)]
    scale: f32,
}

fn caption_window_resolver<T: ComponentHandle + 'static>(
    form: &T,
) -> Box<dyn Fn() -> Option<slint::WindowHandle>> {
    let weak = form.as_weak();
    Box::new(move || weak.upgrade().map(|c| c.window().window_handle()))
}

#[derive(Clone)]
struct CaptionDrag {
    handle: slint::WindowHandle,
    /// Cursor position at press, in the platform's screen space.
    grab_x: f64,
    grab_y: f64,
    /// Window origin at press, same space.
    orig_x: f64,
    orig_y: f64,
}

thread_local! {
    static CAPTION_WINDOWS: RefCell<Vec<CaptionDragWindow>> = const { RefCell::new(Vec::new()) };
    static CAPTION_DRAG: RefCell<Option<CaptionDrag>> = const { RefCell::new(None) };
    static CAPTION_WAS_DOWN: Cell<bool> = const { Cell::new(false) };
}

static CAPTION_TIMER_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn register_dialog_caption_drag<T: ComponentHandle + 'static>(form: &T) {
    CAPTION_WINDOWS.with(|ws| {
        ws.borrow_mut().push(CaptionDragWindow {
            resolve: caption_window_resolver(form),
            scale: form.window().scale_factor(),
        });
    });
    if !CAPTION_TIMER_STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(12),
            caption_drag_tick,
        );
        // The timer must outlive the dialogs it serves — leak it.
        Box::leak(Box::new(timer));
    }
}

#[cfg(target_os = "macos")]
fn caption_drag_tick() {
    use objc2_app_kit::{NSEvent, NSView, NSWindow};
    use objc2_foundation::NSPoint;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let down = NSEvent::pressedMouseButtons() & 1 != 0;
    let was_down = CAPTION_WAS_DOWN.with(|c| c.replace(down));
    let cursor = NSEvent::mouseLocation();
    let (cx, cy) = (cursor.x, cursor.y);

    // Resolve a WindowHandle to its NSWindow (borrowed; winit owns it).
    let ns_window_of = |handle: &slint::WindowHandle| -> Option<*mut NSWindow> {
        let rwh = handle.window_handle().ok()?;
        let RawWindowHandle::AppKit(appkit) = rwh.as_raw() else {
            return None;
        };
        // SAFETY: `ns_view` is a live NSView for the window's lifetime.
        unsafe {
            let view = &*(appkit.ns_view.as_ptr() as *const NSView);
            view.window()
                .map(|w| &*w as *const NSWindow as *mut NSWindow)
        }
    };

    // Drag in progress: follow the cursor in Cocoa screen points.
    if let Some(drag) = CAPTION_DRAG.with(|c| c.borrow().clone()) {
        if !down {
            CAPTION_DRAG.with(|c| *c.borrow_mut() = None);
        } else if let Some(nswin) = ns_window_of(&drag.handle) {
            // SAFETY: pointer came from a live NSWindow this tick.
            unsafe {
                (*nswin).setFrameOrigin(NSPoint::new(
                    drag.orig_x + (cx - drag.grab_x),
                    drag.orig_y + (cy - drag.grab_y),
                ));
            }
        }
        return;
    }

    // Rising edge: hit-test caption bands of visible dialogs.
    if down && !was_down {
        let mut hit: Option<CaptionDrag> = None;
        CAPTION_WINDOWS.with(|ws| {
            for w in ws.borrow().iter().rev() {
                let Some(handle) = (w.resolve)() else { continue };
                let Some(nswin) = ns_window_of(&handle) else {
                    continue;
                };
                // SAFETY: live NSWindow.
                let (visible, frame) = unsafe {
                    let win = &*nswin;
                    (win.isVisible(), win.frame())
                };
                if !visible {
                    continue;
                }
                // Cocoa coords: y grows upward; caption = top 32pt,
                // minus the 46pt close button on the right.
                let top = frame.origin.y + frame.size.height;
                let in_caption = cx >= frame.origin.x
                    && cx <= frame.origin.x + frame.size.width - 46.0
                    && cy >= top - 32.0
                    && cy <= top;
                if in_caption {
                    hit = Some(CaptionDrag {
                        handle,
                        grab_x: cx,
                        grab_y: cy,
                        orig_x: frame.origin.x,
                        orig_y: frame.origin.y,
                    });
                    break;
                }
            }
        });
        if let Some(d) = hit {
            CAPTION_DRAG.with(|c| *c.borrow_mut() = Some(d));
        }
    }
}

#[cfg(windows)]
fn caption_drag_tick() {
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, IsWindowVisible, SetWindowPos, SWP_NOACTIVATE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    };

    let down = unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0;
    let was_down = CAPTION_WAS_DOWN.with(|c| c.replace(down));
    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid out-pointer.
    let (cx, cy) = unsafe {
        if GetCursorPos(&mut pt) == 0 {
            (0.0, 0.0)
        } else {
            (pt.x as f64, pt.y as f64)
        }
    };

    let hwnd_of = |handle: &slint::WindowHandle| -> Option<HWND> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let rwh = handle.window_handle().ok()?;
        let RawWindowHandle::Win32(win) = rwh.as_raw() else {
            return None;
        };
        Some(win.hwnd.get() as *mut core::ffi::c_void as HWND)
    };

    if let Some(drag) = CAPTION_DRAG.with(|c| c.borrow().clone()) {
        if !down {
            CAPTION_DRAG.with(|c| *c.borrow_mut() = None);
        } else if let Some(hwnd) = hwnd_of(&drag.handle) {
            // SAFETY: valid HWND while the dialog lives.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    core::ptr::null_mut(),
                    (drag.orig_x + (cx - drag.grab_x)) as i32,
                    (drag.orig_y + (cy - drag.grab_y)) as i32,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
        return;
    }

    if down && !was_down {
        let mut hit: Option<CaptionDrag> = None;
        CAPTION_WINDOWS.with(|ws| {
            for w in ws.borrow().iter().rev() {
                let Some(handle) = (w.resolve)() else { continue };
                let Some(hwnd) = hwnd_of(&handle) else { continue };
                // SAFETY: valid HWND.
                let rect = unsafe {
                    let mut r = RECT::default();
                    let ok = GetWindowRect(hwnd, &mut r);
                    if IsWindowVisible(hwnd) != 0 && ok != 0 {
                        Some(r)
                    } else {
                        None
                    }
                };
                let Some(rect) = rect else { continue };
                // Screen coords are physical px, y down; caption band =
                // top 32 * scale px, minus the 46 * scale px close button.
                let cap_h = 32.0 * w.scale as f64;
                let btn_w = 46.0 * w.scale as f64;
                let in_caption = (cx as i32) >= rect.left
                    && (cx as i32) <= rect.right - btn_w as i32
                    && (cy as i32) >= rect.top
                    && (cy as i32) <= rect.top + cap_h as i32;
                if in_caption {
                    hit = Some(CaptionDrag {
                        handle,
                        grab_x: cx,
                        grab_y: cy,
                        orig_x: rect.left as f64,
                        orig_y: rect.top as f64,
                    });
                    break;
                }
            }
        });
        if let Some(d) = hit {
            CAPTION_DRAG.with(|c| *c.borrow_mut() = Some(d));
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn caption_drag_tick() {}

// ---------- Sizable-dialog caption buttons (EditCSharpForm) ----------
//
// The only C# `Sizable` dialog gets min/max like the main caption.
// Maximize is the same manual work-area path (`strips::apply_max_rect`
// + `caption_work_area`) because winit's macOS zoom mis-frames
// borderless windows. Only one sizable dialog can be open at a time,
// so a single saved-rect slot suffices.

static SIZABLE_SAVED_RECT: std::sync::Mutex<Option<(f32, f32, f32, f32)>> =
    std::sync::Mutex::new(None);

/// Caption minimize — `NSWindow.miniaturize` / winit `set_minimized`.
pub(crate) fn sizable_dialog_minimize<T: ComponentHandle>(form: &T) {
    form.window().set_minimized(true);
}

/// Caption maximize-toggle — maximize to the work area, or restore the
/// pre-maximize rect. Mirrors the main window's `CAPTION_MAXIMIZED`
/// flow; the dialog's `caption-max` property is the glyph's source of
/// truth. Concrete type: only `EditCSharpForm` is a sizable dialog.
pub(crate) fn sizable_dialog_maximize_toggle(form: &crate::EditCSharpForm) {
    let w = form.window();
    if form.get_caption_max() {
        let saved = SIZABLE_SAVED_RECT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((x, y, pw, ph)) = saved {
            let sf = w.scale_factor();
            w.set_position(slint::PhysicalPosition::new(
                (x * sf) as i32,
                (y * sf) as i32,
            ));
            w.set_size(slint::WindowSize::Logical(slint::LogicalSize::new(
                pw, ph,
            )));
        }
        form.set_caption_max(false);
        return;
    }
    let pos = w.position();
    let size = w.size();
    let sf = w.scale_factor();
    *SIZABLE_SAVED_RECT.lock().unwrap_or_else(|e| e.into_inner()) = Some((
        pos.x as f32 / sf,
        pos.y as f32 / sf,
        size.width as f32 / sf,
        size.height as f32 / sf,
    ));
    if let Some((ax, ay, aw, ah)) = crate::strips::caption_work_area(&w) {
        crate::strips::apply_max_rect(&w, ax, ay, aw, ah);
    }
    form.set_caption_max(true);
}

// ===========================================================================
// Native dialogs (rfd)
// ===========================================================================

/// `MessageBox.Show(text)` — modal info box (the C# default icon/button).
fn notify_user(text: &str) {
    rfd::MessageDialog::new()
        .set_title("Macro Recorder")
        .set_description(text)
        .show();
}

/// Yes/No `MessageBox` — `true` on Yes. `title` is the C# caption
/// (`"Confirmation"` for the dirty/record prompts, app name elsewhere).
fn confirm_yes_no(text: &str) -> bool {
    confirm_yes_no_titled(text, "Macro Recorder")
}

fn confirm_yes_no_titled(text: &str, title: &str) -> bool {
    rfd::MessageDialog::new()
        .set_title(title)
        .set_description(text)
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}

/// The C# `ConfirmDiscard` text (`MainForm.ConfirmDiscard`).
const DISCARD_MESSAGE: &str = "Are you sure? Changes are not saved!";

/// The shared dirty-document Yes/No prompt — C# `OpenFile`/`LoadFile`
/// guard (`MainForm.cs:1282,1298`): "Are you sure? Changes are not
/// saved!", title "Confirmation". `true` = proceed.
pub fn confirm_discard_open() -> bool {
    confirm_yes_no_titled(DISCARD_MESSAGE, "Confirmation")
}

/// The C# record-overwrite text (`MainForm.Record`, `MainForm.cs:721`).
const RECORD_OVERWRITE_MESSAGE: &str =
    "Are you sure? The recording will overwrite your existing macro!";

fn pick_open_file() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Macro files", &["mcr"])
        .pick_file()
}

fn pick_save_file() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Macro files", &["mcr"])
        .save_file()
}

fn pick_browse_file(target: BrowseTarget) -> Option<String> {
    let dialog = rfd::FileDialog::new();
    let path = match target {
        // `btnBrowseTo` on COPY FILE is a SaveFileDialog in C#.
        BrowseTarget::CopyFileTo => dialog.save_file(),
        _ => dialog.pick_file(),
    }?;
    Some(path.to_string_lossy().into_owned())
}

// ===========================================================================
// Edit-dialog dispatch
// ===========================================================================

fn command_at(ctx: &ShellCtx, index: usize) -> Option<SharedCommand> {
    ctx.state.borrow().collection().get(index).cloned()
}

/// `EditDialogBase` hooks for the batch-1/4 openers.
fn edit1_hooks(ctx: &ShellCtx) -> EditDialogHooks {
    EditDialogHooks {
        notify: Some(Rc::new(|msg| notify_user(&msg))),
        hide_recorder: {
            let weak = ctx.window.clone();
            Some(Rc::new(move || {
                if let Some(win) = weak.upgrade() {
                    let _ = win.hide();
                }
            }))
        },
    }
}

/// Batch-2 hooks: notify + the browse file picker. `window_probe` stays
/// `None` — no `PlatformHost` window-rect query exists yet.
fn edit2_hooks(_ctx: &ShellCtx) -> Edit2DialogHooks {
    Edit2DialogHooks {
        notify: Some(Rc::new(|msg| notify_user(&msg))),
        pick_file: Some(Rc::new(|target| pick_browse_file(target))),
        window_probe: None,
    }
}

/// `on_closed` for the batch-1/4 openers — `DialogResult.OK` runs
/// `confirm_dialog`, `Cancel` runs `cancel_dialog` (insert-cancel
/// removes the pending row, edit-cancel is a no-op — all inside
/// `AppState`).
fn finish_edit(ctx: &ShellCtx, outcome: DialogOutcome) {
    // C# `OpenSelectedItemForEditing` re-registers hotkeys after the
    // edit form closes (insert dialogs never suspended them).
    let cycle_hotkeys = ctx.state.borrow().pending_dialog_is_edit();
    {
        let mut state = ctx.state.borrow_mut();
        match outcome {
            DialogOutcome::Confirmed => {
                state.confirm_dialog();
            }
            DialogOutcome::Cancelled => {
                state.cancel_dialog();
            }
        }
    }
    if cycle_hotkeys {
        ctx.recorder.register_main_hotkeys_pub();
    }
    post_dialog(ctx);
}

/// `on_closed` for the batch-3 openers — `Confirmed` first swaps in the
/// freshly built command (edit3 commands can't be mutated through the
/// trait object), then runs the same confirm/cancel bookkeeping.
fn finish_edit3(
    ctx: &ShellCtx,
    index: usize,
    outcome: DialogOutcome,
    replacement: Option<SharedCommand>,
) {
    let cycle_hotkeys = ctx.state.borrow().pending_dialog_is_edit();
    {
        let mut state = ctx.state.borrow_mut();
        match outcome {
            DialogOutcome::Confirmed => {
                if let Some(new_cmd) = replacement {
                    state.replace_command(index, new_cmd);
                }
                state.confirm_dialog();
            }
            DialogOutcome::Cancelled => {
                state.cancel_dialog();
            }
        }
    }
    if cycle_hotkeys {
        ctx.recorder.register_main_hotkeys_pub();
    }
    post_dialog(ctx);
}

/// `Rc<dyn Fn(DialogOutcome)>` shared by the batch-2 chrome wiring.
fn closed_cb(ctx: &ShellCtx) -> Rc<dyn Fn(DialogOutcome)> {
    let ctx = ctx.clone();
    Rc::new(move |outcome| finish_edit(&ctx, outcome))
}

/// Callback-registration surface the batch-2 `.slint` forwarders
/// expose (`ok-pressed`/`cancel-pressed` on every form, `test-pressed`/
/// `help-pressed` on the four IF forms). `ComponentHandle` alone does
/// not carry them, so the helpers below are bounded by these traits.
trait Edit2Chrome {
    fn on_ok_cb(&self, f: impl FnMut() + 'static);
    fn on_cancel_cb(&self, f: impl FnMut() + 'static);
}

/// `BaseEditIfForm` chrome subset.
trait Edit2IfChrome: Edit2Chrome {
    fn on_test_cb(&self, f: impl FnMut() + 'static);
    fn on_help_cb(&self, f: impl FnMut() + 'static);
}

macro_rules! impl_edit2_chrome {
    ($($t:ty),+ $(,)?) => {$(
        impl Edit2Chrome for $t {
            fn on_ok_cb(&self, f: impl FnMut() + 'static) {
                self.on_ok_pressed(f);
            }
            fn on_cancel_cb(&self, f: impl FnMut() + 'static) {
                self.on_cancel_pressed(f);
            }
        }
    )+};
}

impl_edit2_chrome!(
    crate::EditFileOpenForm,
    crate::EditCopyFileForm,
    crate::EditDelFileForm,
    crate::EditIfFileExistsForm,
    crate::EditCloseWindowForm,
    crate::EditSwitchToWindowForm,
    crate::EditMoveWndForm,
    crate::EditIfWindowExistsForm,
    crate::EditIfWndInFocusForm,
    crate::EditIfProcessForm,
    crate::EditSetClipForm,
    crate::EditIncrClipForm,
    crate::EditTypeTextForm,
    crate::EditTypeDateForm,
    crate::EditTypeEnvirForm,
);

macro_rules! impl_edit2_if_chrome {
    ($($t:ty),+ $(,)?) => {$(
        impl Edit2IfChrome for $t {
            fn on_test_cb(&self, f: impl FnMut() + 'static) {
                self.on_test_pressed(f);
            }
            fn on_help_cb(&self, f: impl FnMut() + 'static) {
                self.on_help_pressed(f);
            }
        }
    )+};
}

impl_edit2_if_chrome!(
    crate::EditIfFileExistsForm,
    crate::EditIfWindowExistsForm,
    crate::EditIfWndInFocusForm,
    crate::EditIfProcessForm,
);

/// Batch-2 `btnOK`/`btnCancel` wiring — the `edit2_*.slint` forwarders
/// expose `on_ok_pressed`/`on_cancel_pressed`; `commit` is the draft's
/// `from_form(..).commit(&cmd)` pair captured per kind.
fn attach_ok_cancel<C>(
    form: &C,
    notify: Option<Rc<dyn Fn(String)>>,
    closed: &Rc<dyn Fn(DialogOutcome)>,
    commit: impl Fn(&C) -> Result<(), DialogReject> + 'static,
) where
    C: Edit2Chrome + ComponentHandle + 'static,
{
    let weak = form.as_weak();
    let closed_ok = closed.clone();
    let hooks = EditDialogHooks {
        notify: notify.clone(),
        hide_recorder: None,
    };
    form.on_ok_cb(move || {
        let Some(f) = weak.upgrade() else {
            return;
        };
        match commit(&f) {
            Ok(()) => {
                let _ = f.hide();
                closed_ok(DialogOutcome::Confirmed);
            }
            Err(reject) => dialogs_edit2::notify_reject(&hooks, &reject),
        }
    });
    let weak = form.as_weak();
    let closed_cancel = closed.clone();
    form.on_cancel_cb(move || {
        if let Some(f) = weak.upgrade() {
            let _ = f.hide();
            closed_cancel(DialogOutcome::Cancelled);
        }
    });
}

/// Batch-2 `BaseEditIfForm` chrome — `btnTest` runs the draft's
/// best-effort commit + `eval_condition` (the `test` closure captures
/// the command/host/hooks), `lblHelp` shows the IF help text.
fn attach_if_chrome<C>(
    form: &C,
    hooks: &Edit2DialogHooks,
    test: impl Fn(&C) -> Option<bool> + 'static,
) where
    C: Edit2IfChrome + ComponentHandle + 'static,
{
    let weak = form.as_weak();
    let hooks2 = hooks.clone();
    form.on_test_cb(move || {
        let Some(f) = weak.upgrade() else {
            return;
        };
        dialogs_edit2::notify_if_test(&hooks2, test(&f));
    });
    let weak = form.as_weak();
    let notify = hooks.notify.clone();
    form.on_help_cb(move || {
        if weak.upgrade().is_some() {
            if let Some(n) = &notify {
                n(dialogs_edit3::IF_HELP_MESSAGE.to_string());
            }
        }
    });
}

/// Open the edit dialog for `DialogKind` at `index`. Every kind is
/// dispatched; an unknown/missing command reports through the same
/// `Cancelled` path the openers use for non-editable commands.
fn open_edit_dialog(ctx: &ShellCtx, index: usize, kind: DialogKind) {
    // C# `OpenSelectedItemForEditing` wraps the edit form in
    // `UnregisterHotKeys()`/`RegisterHotKeys()` — insert dialogs
    // (`AddNewCommandToList`) never suspend them.
    if ctx.state.borrow().pending_dialog_is_edit() {
        ctx.recorder.unregister_all_hotkeys();
    }
    let Some(cmd) = command_at(ctx, index) else {
        ctx.refresh.set(true);
        return;
    };
    let host = ctx.recorder.host().clone();
    let hooks1 = edit1_hooks(ctx);
    let hooks2 = edit2_hooks(ctx);
    let closed = closed_cb(ctx);
    let notify = hooks2.notify.clone();

    // Batch-3 on_closed carries the replacement command.
    macro_rules! edit3 {
        ($open:expr) => {{
            let ctx2 = ctx.clone();
            let result = $open(move |outcome, replacement| {
                finish_edit3(&ctx2, index, outcome, replacement);
            });
            if let Err(e) = result {
                eprintln!("openrecorder: cannot open edit dialog: {e}");
            }
        }};
    }

    // Batch-1/4 on_closed is outcome-only.
    macro_rules! edit14 {
        ($open:expr) => {{
            let ctx2 = ctx.clone();
            let result = $open(move |outcome| finish_edit(&ctx2, outcome));
            if let Err(e) = result {
                eprintln!("openrecorder: cannot open edit dialog: {e}");
            }
        }};
    }

    // Batch-2: opener returns the form; chrome is wired here.
    macro_rules! edit2 {
        ($open:expr, $commit:expr) => {{
            match $open {
                Ok(Some(form)) => {
                    let cmd2 = cmd.clone();
                    let commit = $commit;
                    attach_ok_cancel(&form, notify.clone(), &closed, move |f| commit(f, &cmd2));
                }
                Ok(None) => finish_edit(ctx, DialogOutcome::Cancelled),
                Err(e) => eprintln!("openrecorder: cannot open edit dialog: {e}"),
            }
        }};
    }

    match kind {
        // ---------------- batch 1 (dialogs_edit1) ----------------
        DialogKind::EditMouse => edit14!(|cb| {
            dialogs_edit1::open_edit_mouse(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),
        DialogKind::EditKeyboard => {
            edit14!(|cb| { dialogs_edit1::open_edit_keyboard(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditDelay => {
            edit14!(|cb| { dialogs_edit1::open_edit_delay(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditWaitForWindow => edit14!(|cb| {
            dialogs_edit1::open_edit_wait_for_window(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),
        DialogKind::EditWaitForUser => edit14!(|cb| {
            dialogs_edit1::open_edit_wait_for_user(cmd.clone(), hooks1.clone(), cb)
        }),
        DialogKind::EditWaitProcess => edit14!(|cb| {
            dialogs_edit1::open_edit_wait_process(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),

        // ---------------- batch 2 (dialogs_edit2) ----------------
        DialogKind::EditFileOpen => edit2!(
            dialogs_edit2::open_edit_file_open(&cmd, &host, hooks2.clone()),
            |f: &crate::EditFileOpenForm, c: &SharedCommand| {
                FileOpenDraft::from_form(f).commit(c)
            }
        ),
        DialogKind::EditCopyFile => edit2!(
            dialogs_edit2::open_edit_copy_file(&cmd, hooks2.clone()),
            |f: &crate::EditCopyFileForm, c: &SharedCommand| {
                CopyFileDraft::from_form(f).commit(c)
            }
        ),
        DialogKind::EditDelFile => edit2!(
            dialogs_edit2::open_edit_del_file(&cmd, hooks2.clone()),
            |f: &crate::EditDelFileForm, c: &SharedCommand| {
                DelFileDraft::from_form(f).commit(c)
            }
        ),
        DialogKind::EditIfFileExists => {
            match dialogs_edit2::open_edit_if_file_exists(&cmd, hooks2.clone()) {
                Ok(Some(form)) => {
                    let cmd2 = cmd.clone();
                    let host2 = host.clone();
                    let hooks3 = hooks2.clone();
                    attach_ok_cancel(&form, notify.clone(), &closed, move |f| {
                        IfFileExistsDraft::from_form(f).commit(&cmd2)
                    });
                    let cmd3 = cmd.clone();
                    let hooks4 = hooks2.clone();
                    attach_if_chrome(&form, &hooks4, move |f| {
                        IfFileExistsDraft::from_form(f).test(&cmd3, &*host2, &hooks3)
                    });
                }
                Ok(None) => finish_edit(ctx, DialogOutcome::Cancelled),
                Err(e) => eprintln!("openrecorder: cannot open edit dialog: {e}"),
            }
        }
        DialogKind::EditCloseWindow => edit2!(
            dialogs_edit2::open_edit_close_window(&cmd, &host, hooks2.clone()),
            |f: &crate::EditCloseWindowForm, c: &SharedCommand| {
                WindowTitleDraft::from_close_window_form(f).commit(c)
            }
        ),
        DialogKind::EditSwitchToWindow => edit2!(
            dialogs_edit2::open_edit_switch_to_window(&cmd, &host, hooks2.clone()),
            |f: &crate::EditSwitchToWindowForm, c: &SharedCommand| {
                WindowTitleDraft::from_switch_to_window_form(f).commit(c)
            }
        ),
        DialogKind::EditMoveWnd => edit2!(
            dialogs_edit2::open_edit_move_wnd(&cmd, &host, hooks2.clone()),
            |f: &crate::EditMoveWndForm, c: &SharedCommand| {
                MoveWndDraft::from_form(f).commit(c)
            }
        ),
        DialogKind::EditIfWindowExists => {
            match dialogs_edit2::open_edit_if_window_exists(&cmd, &host, hooks2.clone()) {
                Ok(Some(form)) => {
                    let cmd2 = cmd.clone();
                    attach_ok_cancel(&form, notify.clone(), &closed, move |f| {
                        WindowTitleDraft::from_if_window_exists_form(f).commit(&cmd2)
                    });
                    let cmd3 = cmd.clone();
                    let host2 = host.clone();
                    let hooks3 = hooks2.clone();
                    let hooks4 = hooks2.clone();
                    attach_if_chrome(&form, &hooks4, move |f| {
                        WindowTitleDraft::from_if_window_exists_form(f)
                            .test_if_window_exists(&cmd3, &*host2, &hooks3)
                    });
                }
                Ok(None) => finish_edit(ctx, DialogOutcome::Cancelled),
                Err(e) => eprintln!("openrecorder: cannot open edit dialog: {e}"),
            }
        }
        DialogKind::EditIfWndInFocus => {
            match dialogs_edit2::open_edit_if_wnd_in_focus(&cmd, &host, hooks2.clone()) {
                Ok(Some(form)) => {
                    let cmd2 = cmd.clone();
                    attach_ok_cancel(&form, notify.clone(), &closed, move |f| {
                        WindowTitleDraft::from_if_wnd_in_focus_form(f).commit(&cmd2)
                    });
                    let cmd3 = cmd.clone();
                    let host2 = host.clone();
                    let hooks3 = hooks2.clone();
                    let hooks4 = hooks2.clone();
                    attach_if_chrome(&form, &hooks4, move |f| {
                        WindowTitleDraft::from_if_wnd_in_focus_form(f)
                            .test_if_wnd_in_focus(&cmd3, &*host2, &hooks3)
                    });
                }
                Ok(None) => finish_edit(ctx, DialogOutcome::Cancelled),
                Err(e) => eprintln!("openrecorder: cannot open edit dialog: {e}"),
            }
        }
        DialogKind::EditIfProcess => {
            match dialogs_edit2::open_edit_if_process(&cmd, &host, hooks2.clone()) {
                Ok(Some(form)) => {
                    let cmd2 = cmd.clone();
                    attach_ok_cancel(&form, notify.clone(), &closed, move |f| {
                        IfProcessDraft::from_form(f).commit(&cmd2)
                    });
                    let cmd3 = cmd.clone();
                    let host2 = host.clone();
                    let hooks3 = hooks2.clone();
                    let hooks4 = hooks2.clone();
                    attach_if_chrome(&form, &hooks4, move |f| {
                        IfProcessDraft::from_form(f).test(&cmd3, &*host2, &hooks3)
                    });
                }
                Ok(None) => finish_edit(ctx, DialogOutcome::Cancelled),
                Err(e) => eprintln!("openrecorder: cannot open edit dialog: {e}"),
            }
        }
        DialogKind::EditSetClip => edit2!(
            dialogs_edit2::open_edit_set_clip(&cmd, hooks2.clone()),
            |f: &crate::EditSetClipForm, c: &SharedCommand| {
                SetClipDraft::from_form(f).commit(c)
            }
        ),
        DialogKind::EditIncrClip => edit2!(
            dialogs_edit2::open_edit_incr_clip(&cmd, hooks2.clone()),
            |f: &crate::EditIncrClipForm, c: &SharedCommand| {
                IncrClipDraft::from_form(f).commit(c)
            }
        ),
        DialogKind::EditTypeText => edit2!(
            dialogs_edit2::open_edit_type_text(&cmd, hooks2.clone()),
            |f: &crate::EditTypeTextForm, c: &SharedCommand| {
                TypeTextDraft::from_form(f).commit(c)
            }
        ),
        DialogKind::EditTypeDate => edit2!(
            dialogs_edit2::open_edit_type_date(&cmd, hooks2.clone()),
            |f: &crate::EditTypeDateForm, c: &SharedCommand| {
                TypeDateDraft::from_form(f).commit(c)
            }
        ),
        DialogKind::EditTypeEnvir => edit2!(
            dialogs_edit2::open_edit_type_envir(&cmd, hooks2.clone()),
            |f: &crate::EditTypeEnvirForm, c: &SharedCommand| {
                TypeEnvirDraft::from_form(f).commit(c)
            }
        ),

        // ---------------- batch 3 (dialogs_edit3) ----------------
        DialogKind::EditFindPixel => edit3!(|cb| {
            dialogs_edit3::open_edit_find_pixel(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),
        DialogKind::EditIfPixelFound => edit3!(|cb| {
            dialogs_edit3::open_edit_if_pixel_found(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),
        DialogKind::EditIfPixel => edit3!(|cb| {
            dialogs_edit3::open_edit_if_pixel(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),
        DialogKind::EditFindImage => edit3!(|cb| {
            dialogs_edit3::open_edit_find_image(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),
        DialogKind::EditIfImage => edit3!(|cb| {
            dialogs_edit3::open_edit_if_image(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),

        // ---------------- batch 4 (dialogs_edit4) ----------------
        DialogKind::EditComment => {
            edit14!(|cb| { dialogs_edit4::open_edit_comment(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditCSharp => {
            edit14!(|cb| { dialogs_edit4::open_edit_csharp(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditGoto => {
            let label_values = {
                let state = ctx.state.borrow();
                dialogs_edit4::label_values_for_dialog(state.collection())
            };
            edit14!(|cb| {
                dialogs_edit4::open_edit_goto(cmd.clone(), label_values.clone(), hooks1.clone(), cb)
            })
        }
        DialogKind::EditIfClip => edit14!(|cb| {
            dialogs_edit4::open_edit_if_clip(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),
        DialogKind::EditIfCurIter => {
            edit14!(|cb| { dialogs_edit4::open_edit_if_cur_iter(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditIfMessage => {
            let playback = ctx.playback.clone();
            edit14!(|cb| {
                dialogs_edit4::open_edit_if_message(
                    cmd.clone(),
                    playback.clone(),
                    hooks1.clone(),
                    cb,
                )
            })
        }
        DialogKind::EditLabel => {
            edit14!(|cb| { dialogs_edit4::open_edit_label(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditMessageBox => {
            edit14!(|cb| { dialogs_edit4::open_edit_message_box(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditPlayMacro => {
            let browse: Rc<dyn Fn() -> Option<String>> =
                Rc::new(|| pick_open_file().map(|p| p.to_string_lossy().into_owned()));
            edit14!(|cb| {
                dialogs_edit4::open_edit_play_macro(
                    cmd.clone(),
                    Some(browse.clone()),
                    hooks1.clone(),
                    cb,
                )
            })
        }
        DialogKind::EditRas => {
            // `RASHelper.GetRASConnectionsFromFile` is Windows-only —
            // empty list on every platform here (documented divergence).
            let ras_values: Vec<String> = Vec::new();
            edit14!(|cb| {
                dialogs_edit4::open_edit_ras(cmd.clone(), ras_values.clone(), hooks1.clone(), cb)
            })
        }
        DialogKind::EditRepeat => {
            edit14!(|cb| { dialogs_edit4::open_edit_repeat(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditShutdown => {
            edit14!(|cb| { dialogs_edit4::open_edit_shutdown(cmd.clone(), hooks1.clone(), cb) })
        }
        DialogKind::EditURL => edit14!(|cb| {
            dialogs_edit4::open_edit_url(cmd.clone(), host.clone(), hooks1.clone(), cb)
        }),
    }
}

// ===========================================================================
// Misc dialogs
// ===========================================================================

/// `SettingsForm` — load, OK commits through `save_settings_form`
/// (hotkey conflicts keep the dialog open with the C# message), then
/// settings are persisted and pushed into the recorder.
fn open_settings_dialog(ctx: &ShellCtx) {
    // C# `settingsToolStripMenuItem_Click` wraps `SettingsForm.ShowDialog`
    // in `UnregisterHotKeys()`/`RegisterHotKeys()` too.
    ctx.recorder.unregister_all_hotkeys();
    let form = match SettingsForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create settings dialog: {e}");
            ctx.recorder.register_main_hotkeys_pub();
            return;
        }
    };
    dialogs_misc::load_settings_form(&form, ctx.state.borrow().settings());

    {
        let weak = form.as_weak();
        form.on_smart_rec_info(move || {
            if let Some(f) = weak.upgrade() {
                let _ = f;
                notify_user(dialogs_misc::SMART_REC_INFO_TEXT);
            }
        });
    }
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_ok(move || {
            let Some(f) = weak.upgrade() else {
                return;
            };
            let result = {
                let mut state = ctx2.state.borrow_mut();
                dialogs_misc::save_settings_form(&f, state.settings_mut())
            };
            match result {
                Ok(()) => {
                    let _ = f.hide();
                    sync_settings(&ctx2);
                    ctx2.recorder.save_settings();
                    ctx2.recorder.register_main_hotkeys_pub();
                    ctx2.refresh.set(true);
                }
                Err(conflict) => {
                    // C# shows conflict.message and keeps the dialog open.
                    notify_user(&conflict.message);
                }
            }
        });
    }
    {
        let weak = form.as_weak();
        let ctx3 = ctx.clone();
        form.on_cancel(move || {
            if let Some(f) = weak.upgrade() {
                let _ = f.hide();
                ctx3.recorder.register_main_hotkeys_pub();
            }
        });
    }
    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show settings dialog: {e}");
        ctx.recorder.register_main_hotkeys_pub();
    }
}

/// `tools.schedule` — moved here from `main.rs` so all misc dispatch
/// lives in one place. Port of `shedulerToolStripMenuItem_Click` ->
/// `ScheduleForm.ShowDialog` -> `SchedulerDialog` OK.
fn open_schedule_dialog(ctx: &ShellCtx) {
    let file_path = ctx.state.borrow().file_path().map(str::to_string);
    // `shedulerToolStripMenuItem_Click`: non-admin relaunches elevated as
    // `" <file>" /sched` and exits (`Environment.Exit(0)`) — the elevated
    // instance then opens the scheduler itself. Windows-only in C#.
    #[cfg(windows)]
    if !ctx.state.borrow().is_admin {
        if let Some(f) = &file_path {
            restart_elevated(Some(&format!(" \"{f}\" /sched")));
        }
        return;
    }
    let form = match crate::ScheduleForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create schedule dialog: {e}");
            return;
        }
    };
    form.set_macro_file_path(file_path.unwrap_or_default().as_str().into());

    {
        let weak = form.as_weak();
        form.on_ok(move || {
            let Some(form) = weak.upgrade() else { return };
            let draft = dialogs_misc::schedule_draft_from_form(&form);
            match draft.to_spec() {
                Ok(spec) => create_scheduled_task(&spec, &form.get_macro_file_path().to_string()),
                Err(e) => eprintln!("openrecorder: cannot schedule macro: {e:?}"),
            }
            let _ = form.hide();
        });
    }
    {
        let weak = form.as_weak();
        form.on_cancel(move || {
            if let Some(form) = weak.upgrade() {
                let _ = form.hide();
            }
        });
    }
    {
        form.on_open_task_scheduler(move || {
            // C# `Process.Start("control.exe", "schedtasks")` /
            // xplat `open -a 'System Settings'` on macOS.
            #[cfg(windows)]
            {
                let _ = std::process::Command::new("control.exe")
                    .arg("schedtasks")
                    .spawn();
            }
            #[cfg(target_os = "macos")]
            {
                let _ = std::process::Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.loginitems")
                    .spawn();
            }
            // C# `linkLabel1_LinkClicked` only runs
            // `Process.Start("control.exe", "schedtasks")` — it does NOT
            // set DialogResult, so the form stays open.
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                eprintln!("openrecorder: no task scheduler on this platform");
            }
        });
    }

    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show schedule dialog: {e}");
    }
}

/// `tools.bind-hotkeys` — C# `ShowHotkeyBind`: when the sibling
/// `openrecorder-launcher` binary exists next to the current exe, spawn
/// it with `nominimize` and exit (spawn errors are swallowed, exit still
/// happens); otherwise fall back to the display-only `HotkeyBindDialog`.
fn launch_hotkey_launcher(ctx: &ShellCtx) {
    let exe_name = format!("openrecorder-launcher{}", std::env::consts::EXE_SUFFIX);
    let launcher = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(&exe_name)));
    if let Some(path) = launcher {
        if path.is_file() {
            let _ = std::process::Command::new(&path).arg("nominimize").spawn();
            let _ = slint::quit_event_loop();
            return;
        }
    }
    open_hotkey_bind_dialog(ctx);
}

/// `file.compile-exe` — C# `CompileToEXE` (`MainForm.cs:1128`):
/// SaveFileDialog (DefaultExt `exe`, filter `"EXE files|*.exe"`),
/// trial-cap reminder when unlicensed (>30 commands), then
/// `"Build successful"`/`"Build complete"`.
fn compile_to_exe(ctx: &ShellCtx) {
    let Some(output) = rfd::FileDialog::new()
        .add_filter("EXE files", &["exe"])
        .save_file()
    else {
        return; // Cancel — C# `fileName == ""` returns silently.
    };
    // `saveFileDialog1.DefaultExt = "exe"` — WinForms appends it when the
    // typed name has no extension; rfd does not.
    let output = if output.extension().is_none() {
        let mut name = output
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new(""))
            .to_os_string();
        name.push(".exe");
        output.with_file_name(name)
    } else {
        output
    };

    let (commands, compile_settings, licensed) = {
        let state = ctx.state.borrow();
        (
            state.collection().commands().to_vec(),
            eng::CompiledExeSettings::from(state.settings()),
            state.is_licensed,
        )
    };

    // C# `num > 30 && verifyResult != OK` — the reminder only shows for
    // unlicensed builds over the cap.
    if !licensed && commands.len() > app::TRIAL_COMMAND_LIMIT {
        rfd::MessageDialog::new()
            .set_title("Reminder")
            .set_description(app::TRIAL_LIMIT_MESSAGE)
            .show();
    }

    let Some(runner) = app::default_runner_template() else {
        notify_user("cannot find `openrecorder-run` next to this executable");
        return;
    };
    match app::compile_commands(&commands, &output, &runner, &compile_settings, licensed) {
        Ok(_) => {
            rfd::MessageDialog::new()
                .set_title("Build complete")
                .set_description("Build successful")
                .show();
        }
        Err(e) => notify_user(&format!("{e:#}")),
    }
}

/// `tools.bind-hotkeys` — xplat `HotkeyBindDialog` (display-only grid)
/// fed from the persisted launcher hotkey store.
fn open_hotkey_bind_dialog(ctx: &ShellCtx) {
    let entries: Vec<dialogs_misc::HotkeyBindEntry> = crate::launcher::LauncherStore::load()
        .entries
        .iter()
        .map(|e| dialogs_misc::HotkeyBindEntry {
            file: e.path.clone(),
            vk: e.vk,
            modifier: e.modifier,
        })
        .collect();
    let form = match HotkeyBindDialog::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create hotkey-bind dialog: {e}");
            return;
        }
    };
    dialogs_misc::apply_hotkey_bind_rows(&form, &entries);
    {
        let weak = form.as_weak();
        form.on_closed(move || {
            if let Some(f) = weak.upgrade() {
                let _ = f.hide();
            }
        });
    }
    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show hotkey-bind dialog: {e}");
    }
    let _ = ctx;
}

/// `help.about` — `AboutForm` + `load_about_form` (licensing stub text).
fn open_about_dialog() {
    let form = match AboutForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create about dialog: {e}");
            return;
        }
    };
    dialogs_misc::load_about_form(&form);
    {
        let weak = form.as_weak();
        form.on_ok(move || {
            if let Some(f) = weak.upgrade() {
                let _ = f.hide();
            }
        });
    }
    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show about dialog: {e}");
    }
}

/// `help.register` — `TrialForm` with Evaluate disabled (the licensing
/// stub). Register always yields `Invalid`; purchase opens the URL.
fn open_register_dialog(ctx: &ShellCtx) {
    let form = match TrialForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create register dialog: {e}");
            return;
        }
    };
    let view = dialogs_misc::register_trial_view();
    dialogs_misc::load_trial_form(&form, &view);

    {
        let weak = form.as_weak();
        let host = ctx.recorder.host().clone();
        form.on_purchase(move || {
            // C# `btnPurchase_Click` only opens the URL — the dialog
            // stays open.
            host.open_url(dialogs_misc::TRIAL_PURCHASE_URL);
            let _ = weak.upgrade();
        });
    }
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_register(move || {
            let Some(f) = weak.upgrade() else {
                return;
            };
            let draft = dialogs_misc::trial_draft_from_form(&f);
            match dialogs_misc::trial_register_attempt(&draft) {
                // C# `Register() == Expired` -> Yes/No "Serial expired";
                // Yes opens the upgrade URL. `Invalid` is silent.
                dialogs_misc::LicenseVerify::Expired => {
                    if confirm_yes_no_titled(
                        "Gosh, sorry, your serial number is not valid for this version. Would you like to purchase an upgrade? It's only half the price for you.",
                        "Serial expired",
                    ) {
                        ctx2.recorder
                            .host()
                            .open_url(dialogs_misc::TRIAL_UPGRADE_URL);
                    }
                }
                _ => {}
            }
        });
    }
    {
        let weak = form.as_weak();
        form.on_evaluate(move || {
            // Disabled under the stub (`evaluate-enabled: false`); kept
            // wired so a future license backend can fill it in.
            let _ = weak.upgrade();
        });
    }
    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show register dialog: {e}");
    }
}

/// `Updater.UpdateApplication` + `PromptAndInstallUpdates` reduced to
/// its UI steps (`licensing::check_for_updates`). `show_latest_ver_msg`
/// is `Updater.ShowLatestVerMsg` — `true` only for the manual
/// Help > Check for updates path.
pub fn run_update_check(ctx: &ShellCtx, show_latest_ver_msg: bool) {
    use crate::licensing::{self, LicenseState, UpdateCheck, UpdatePromptChoice};
    let check_for_updates = ctx.state.borrow().settings().check_for_updates;
    // `Updater` ctor reads `LastUpdateCheck` — never written in the C#,
    // so days-since is always 0 and the <5-day gate only engages when
    // updates are disabled.
    if licensing::update_check_skipped(check_for_updates, 0) {
        return;
    }
    match licensing::check_for_updates(&LicenseState::STUB, show_latest_ver_msg) {
        UpdateCheck::Silent => {}
        UpdateCheck::LatestVersion => {
            // `MessageBox.Show("You are using the latest version!")` —
            // plain OK box, no icon.
            rfd::MessageDialog::new()
                .set_description(licensing::UPDATE_LATEST_VERSION_MESSAGE)
                .show();
        }
        UpdateCheck::ExpiredLicense => open_update_fail_dialog(ctx),
        UpdateCheck::NewVersionPrompt => {
            // `PromptAndInstallUpdates`: YesNoCancel; Yes would download
            // + launch the installer and `Environment.Exit(0)` — stubbed
            // (no network), documented in licensing.rs.
            let choice = rfd::MessageDialog::new()
                .set_title(licensing::UPDATE_PROMPT_TITLE)
                .set_description(licensing::UPDATE_PROMPT_MESSAGE)
                .set_buttons(rfd::MessageButtons::YesNoCancel)
                .show();
            let mapped = match choice {
                rfd::MessageDialogResult::Yes => UpdatePromptChoice::Yes,
                rfd::MessageDialogResult::No => UpdatePromptChoice::No,
                _ => UpdatePromptChoice::Cancel,
            };
            let mut state = ctx.state.borrow_mut();
            if licensing::apply_update_prompt(mapped, state.settings_mut()) {
                drop(state);
                // `UpdateProgressForm` is shown while the (stubbed)
                // download "runs"; the C# then exits the app — the port
                // must not.
                let form = match UpdateProgressForm::new() {
                    Ok(f) => f,
                    Err(e) => {
                        eprintln!("openrecorder: cannot create update progress: {e}");
                        return;
                    }
                };
                dialogs_misc::apply_update_progress_status(
                    &form,
                    dialogs_misc::UPDATE_PROGRESS_DEFAULT_STATUS,
                );
                // UpdateProgress is FixedSingle — fixed chrome, no
                // taskbar entry (C# `ShowInTaskbar=false`).
                let _ = form.show();
                crate::strips::install_fixed_dialog_chrome(&form);
                std::thread::sleep(std::time::Duration::from_millis(1200));
                let _ = form.hide();
            } else {
                state.persist_settings_now();
            }
        }
    }
}

/// `Program.Main`: `if (!IsAutoPlayFileOnStart) new Updater().UpdateApplicationAsync()`
/// — the startup probe. Under the licensing stub this always resolves
/// to `Silent` (probe=false, `ShowLatestVerMsg=false`), but the gate,
/// skip logic and prompt paths are wired for a real backend.
pub fn maybe_run_startup_update_check(ctx: &ShellCtx, autoplay: bool) {
    if !autoplay {
        run_update_check(ctx, false);
    }
}

/// `help.check-updates` — `Settings.CheckForUpdates = true` then
/// `Updater{ShowLatestVerMsg=true}.UpdateApplication()`.
fn open_check_updates_dialog(ctx: &ShellCtx) {
    {
        let mut state = ctx.state.borrow_mut();
        state.settings_mut().check_for_updates = true;
        state.persist_settings_now();
    }
    run_update_check(ctx, true);
}

/// The `UpdateFailForm` sheet — shown for `UpdateCheck::ExpiredLicense`
/// and reachable through the licensing stub's fail paths. Choice
/// handling: Dismiss persists `CheckForUpdates=false`, CheckPricing
/// opens the purchase URL, EnterSerial opens the register dialog.
fn open_update_fail_dialog(ctx: &ShellCtx) {
    let form = match UpdateFailForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create update dialog: {e}");
            return;
        }
    };
    dialogs_misc::apply_update_fail_to_form(&form, UpdateFailChoice::CheckPricing, "", "");
    {
        // Caption X — C# `Updater` ignores `ShowDialog()`'s result, so
        // dismissing must not apply `choice` (no CancelButton either).
        let weak = form.as_weak();
        form.on_dismissed(move || {
            if let Some(f) = weak.upgrade() {
                let _ = f.hide();
            }
        });
    }
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_ok(move || {
            let Some(f) = weak.upgrade() else {
                return;
            };
            let (choice, _username, _serial) = dialogs_misc::update_fail_draft_from_form(&f);
            let _ = f.hide();
            {
                let mut state = ctx2.state.borrow_mut();
                dialogs_misc::update_fail_apply_choice(choice, state.settings_mut());
                state.persist_settings_now();
            }
            match choice {
                UpdateFailChoice::CheckPricing => {
                    ctx2.recorder
                        .host()
                        .open_url(dialogs_misc::TRIAL_PURCHASE_URL);
                }
                UpdateFailChoice::EnterSerial => open_register_dialog(&ctx2),
                UpdateFailChoice::Dismiss => {}
            }
            ctx2.refresh.set(true);
        });
    }
    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show update dialog: {e}");
    }
}

/// `Program.Main` shows `TrialForm`/`WelcomeForm` BEFORE `MainForm` —
/// the main window stays hidden until the gate resolves.
fn release_main_window(ctx: &ShellCtx) {
    ctx.recorder.set_main_window_visible(true);
    ctx.refresh.set(true);
    if let Some(win) = ctx.window.upgrade() {
        let _ = win.window().show();
    }
}

/// C# `Program.Main` startup gate (`Program.cs:52-67`): while
/// `VerifySerialNumber() != OK` a modal `TrialForm` precedes `MainForm`
/// — only `DialogResult.OK` ("Evaluate") continues into the normal
/// startup (Welcome etc.); closing it any other way exits the app
/// (`Application.Exit` before `Application.Run`). Licensed builds skip
/// the gate. Under the licensing stub `is_licensed` is always false,
/// so the trial dialog shows on every launch — the same nag the
/// original gives unlicensed users.
pub fn maybe_show_startup_gate(ctx: &ShellCtx) {
    if ctx.state.borrow().is_licensed {
        release_main_window(ctx);
        maybe_show_welcome(ctx);
        return;
    }
    // C# `Program.Main`: `TrialForm.ShowDialog()` precedes `MainForm` —
    // only "Evaluate" continues, so the main window must not appear
    // behind the trial dialog.
    ctx.recorder.set_main_window_visible(false);
    ctx.refresh.set(true);
    if let Some(win) = ctx.window.upgrade() {
        let _ = win.window().hide();
    }
    let form = match TrialForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create trial dialog: {e}");
            release_main_window(ctx);
            maybe_show_welcome(ctx);
            return;
        }
    };
    // Normal trial state: "N trial days left" caption, Evaluate enabled.
    let view = dialogs_misc::trial_view(dialogs_misc::TRIAL_LENGTH_DAYS, false);
    dialogs_misc::load_trial_form(&form, &view);

    {
        let weak = form.as_weak();
        let host = ctx.recorder.host().clone();
        form.on_purchase(move || {
            // `btnPurchase_Click` opens the URL; the dialog stays open.
            host.open_url(dialogs_misc::TRIAL_PURCHASE_URL);
            let _ = weak.upgrade();
        });
    }
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_register(move || {
            let Some(f) = weak.upgrade() else {
                return;
            };
            let draft = dialogs_misc::trial_draft_from_form(&f);
            match dialogs_misc::trial_register_attempt(&draft) {
                dialogs_misc::LicenseVerify::Expired => {
                    if confirm_yes_no_titled(
                        "Gosh, sorry, your serial number is not valid for this version. Would you like to purchase an upgrade? It's only half the price for you.",
                        "Serial expired",
                    ) {
                        ctx2.recorder
                            .host()
                            .open_url(dialogs_misc::TRIAL_UPGRADE_URL);
                    }
                }
                _ => {}
            }
        });
    }
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_evaluate(move || {
            // DialogResult.OK — the only result that continues startup.
            if let Some(f) = weak.upgrade() {
                let _ = f.hide();
            }
            // C# `MainForm` is created+shown now; Welcome overlays it.
            release_main_window(&ctx2);
            maybe_show_welcome(&ctx2);
        });
    }
    {
        // Any other close (caption X; the window is `no-frame` so the OS
        // close path never fires) -> `ShowDialog() != OK` ->
        // `Application.Exit` before MainForm ever runs.
        let weak = form.as_weak();
        form.on_closed(move || {
            if let Some(f) = weak.upgrade() {
                let _ = f.hide();
            }
            let _ = slint::quit_event_loop();
        });
    }
    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show trial dialog: {e}");
        release_main_window(ctx);
        maybe_show_welcome(ctx);
    }
}

/// `WelcomeForm_FormClosed` tail shared by the Close button, Esc and the
/// window chrome: persist `DisableStartupScreen`, hide, sync, refresh.
fn finish_welcome(ctx: &ShellCtx, form: &WelcomeForm) {
    let draft = dialogs_misc::welcome_draft_from_form(form);
    {
        let mut state = ctx.state.borrow_mut();
        draft.commit_disable_startup(state.settings_mut());
    }
    let _ = form.hide();
    set_welcome_open(false);
    sync_settings(ctx);
    ctx.recorder.save_settings();
    ctx.refresh.set(true);
}

/// Welcome screen — shown once at startup while
/// `Settings.DisableStartupScreen` is false (the C# `MainForm_Shown`
/// welcome branch). `record` starts a Replace recording, `recent-picked`
/// opens the file, `closed` persists the disable checkbox.
pub fn maybe_show_welcome(ctx: &ShellCtx) {
    // C# `MainForm_Shown`: `!DisableStartupScreen && listCommands.Items
    // .IsListEmpty()` — a `.mcr` loaded at startup suppresses Welcome.
    {
        let state = ctx.state.borrow();
        if state.settings().disable_startup_screen || !state.collection().is_empty() {
            return;
        }
    }
    let form = match WelcomeForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create welcome dialog: {e}");
            return;
        }
    };
    let recent = ctx.state.borrow().recent_files().to_vec();
    let draft = dialogs_misc::WelcomeDraft::from_recent_files(&recent);
    dialogs_misc::apply_welcome_draft_to_form(&draft, &form);

    // C# `WelcomeForm_FormClosed` writes `DisableStartupScreen` on EVERY
    // close path — record, recent-pick and Close alike.
    let commit_disable = |ctx: &ShellCtx, form: &WelcomeForm| {
        let disable = form.get_disable_startup();
        ctx.state
            .borrow_mut()
            .settings_mut()
            .disable_startup_screen = disable;
        sync_settings(ctx);
        ctx.recorder.save_settings();
    };
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_record(move || {
            if let Some(f) = weak.upgrade() {
                commit_disable(&ctx2, &f);
                set_welcome_open(false);
                let _ = f.hide();
            }
            handle_menu_outcome(
                &ctx2,
                MenuOutcome::Record(eng::RecordMergeMode::Replace),
                "welcome.record",
            );
        });
    }
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_recent_picked(move |path| {
            if let Some(f) = weak.upgrade() {
                commit_disable(&ctx2, &f);
                set_welcome_open(false);
                let _ = f.hide();
            }
            let path = path.to_string();
            if matches!(
                ctx2.state.borrow_mut().open_file(&path),
                FileOutcome::Loaded { .. }
            ) {
                post_dialog(&ctx2);
            }
        });
    }
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_closed(move || {
            let Some(f) = weak.upgrade() else {
                return;
            };
            finish_welcome(&ctx2, &f);
        });
    }
    {
        // Window chrome close (X) — C# `FormClosed` fires identically.
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.window().on_close_requested(move || {
            if let Some(f) = weak.upgrade() {
                finish_welcome(&ctx2, &f);
            }
            slint::CloseRequestResponse::HideWindow
        });
    }
    set_welcome_open(true);
    if let Err(e) = show_centered(&form) {
        set_welcome_open(false);
        eprintln!("openrecorder: cannot show welcome dialog: {e}");
    }
}

// ===========================================================================
// Prompts (PromptFind / bulk / integer / playback UiRequests)
// ===========================================================================

/// Show a [`PromptForm`] configured by `spec`; `on_ok` receives the
/// read-back spec. The form has only an OK button (C# compatibility); closing
/// via the window chrome is not wired.
fn show_prompt_form(
    spec: &dialogs_misc::PromptSpec,
    on_ok: impl Fn(dialogs_misc::PromptSpec) + 'static,
) {
    let form = match PromptForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create prompt dialog: {e}");
            return;
        }
    };
    dialogs_misc::apply_prompt_spec_to_form(spec, &form);
    {
        // Caption X — C# PromptForm has AcceptButton=btnOK and NO
        // CancelButton: X yields DialogResult.Cancel and callers
        // discard the value, so dismiss must not fire `on_ok`.
        let weak = form.as_weak();
        form.on_dismissed(move || {
            if let Some(f) = weak.upgrade() {
                let _ = f.hide();
            }
        });
    }
    {
        let weak = form.as_weak();
        form.on_ok(move || {
            let Some(f) = weak.upgrade() else {
                return;
            };
            let spec = dialogs_misc::prompt_spec_from_form(&f);
            let _ = f.hide();
            on_ok(spec);
        });
    }
    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show prompt dialog: {e}");
    }
}

/// `edit.find` — `FindCommand` string prompt -> `AppState::find`.
fn open_find_prompt(ctx: &ShellCtx) {
    let ctx = ctx.clone();
    show_prompt_form(&dialogs_misc::PromptSpec::for_find(), move |spec| {
        ctx.state.borrow_mut().find(&spec.string_result());
        ctx.refresh.set(true);
    });
}

/// `edit.bulk-delays` — `BulkEditTimeoutsForm` -> `bulk_set_delays`.
fn open_bulk_timeouts_dialog(ctx: &ShellCtx) {
    let form = match BulkEditTimeoutsForm::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("openrecorder: cannot create bulk-timeouts dialog: {e}");
            return;
        }
    };
    dialogs_misc::apply_bulk_draft_to_form(
        &dialogs_misc::BulkTimeoutsDraft {
            mode: 0,
            milliseconds: 0,
        },
        &form,
    );
    {
        let weak = form.as_weak();
        let ctx2 = ctx.clone();
        form.on_ok(move || {
            let Some(f) = weak.upgrade() else {
                return;
            };
            let draft = dialogs_misc::bulk_draft_from_form(&f);
            let (mode, value) = draft.to_result();
            let _ = f.hide();
            ctx2.state.borrow_mut().bulk_set_delays(mode, value);
            post_dialog(&ctx2);
        });
    }
    {
        let weak = form.as_weak();
        form.on_cancel(move || {
            if let Some(f) = weak.upgrade() {
                let _ = f.hide();
            }
        });
    }
    if let Err(e) = show_centered(&form) {
        eprintln!("openrecorder: cannot show bulk-timeouts dialog: {e}");
    }
}

/// `PromptInteger` — bulk X/Y delta or "Play X times".
fn open_integer_prompt(ctx: &ShellCtx, prompt: IntegerPrompt) {
    match prompt {
        IntegerPrompt::BulkCoordDelta { is_x } => {
            let spec = dialogs_misc::PromptSpec::for_bulk_coord_delta(is_x);
            let ctx = ctx.clone();
            show_prompt_form(&spec, move |spec| {
                ctx.state
                    .borrow_mut()
                    .bulk_shift_coords(is_x, spec.int_result());
                ctx.refresh.set(true);
            });
        }
        IntegerPrompt::PlayCount => {
            let spec = dialogs_misc::PromptSpec::for_play_count();
            let ctx2 = ctx.clone();
            show_prompt_form(&spec, move |spec| {
                let outcome = ctx2.state.borrow_mut().play_x_times(spec.int_result());
                handle_menu_outcome(&ctx2, outcome, "play.x-times");
            });
        }
    }
}

// ===========================================================================
// Playback UiRequests
// ===========================================================================

/// Drain `PlaybackHost` requests with real dialogs where a Slint form
/// exists: `ConfirmYesNo` -> rfd Yes/No, `PromptString`/`PromptInt` ->
/// `PromptForm` in string/integer mode (the C# `PlaybackForm.Prompt*`
/// helpers both show `PromptForm`). `ShowMessage` prints,
/// `RunOnUiThread` runs inline (the drain already runs on the UI
/// thread).
pub fn service_ui_request(_ctx: &ShellCtx, req: UiRequest) {
    match req {
        UiRequest::ShowMessage(text) => println!("{text}"),
        UiRequest::RunOnUiThread(action) => action(),
        UiRequest::ConfirmYesNo { text, reply } => {
            let _ = reply.send(confirm_yes_no(&text));
        }
        UiRequest::PromptString {
            text,
            multiline,
            reply,
        } => {
            let spec = dialogs_misc::PromptSpec::for_playback_string(&text, multiline);
            show_prompt_form(&spec, move |spec| {
                let _ = reply.send(spec.string_result());
            });
        }
        UiRequest::PromptInt {
            text,
            default_value,
            reply,
        } => {
            let spec = dialogs_misc::PromptSpec::for_playback_int(&text, default_value);
            show_prompt_form(&spec, move |spec| {
                let _ = reply.send(spec.int_result());
            });
        }
    }
}

// ===========================================================================
// MenuOutcome dispatch
// ===========================================================================

/// Handle a [`MenuOutcome`] — the single entry point `main.rs` calls for
/// `menu-action`, `toolbar-action`, forwarded `ShowMe` requests and
/// scheduler auto-open. Recurses for chained outcomes.
pub fn handle_menu_outcome(ctx: &ShellCtx, outcome: MenuOutcome, action: &str) {
    match outcome {
        MenuOutcome::Handled => {
            // Keep the recorder's settings clone in step — it persists
            // its own copy via `recorder.save_settings()`, so a stale
            // clone would clobber direct `Settings` writes (toolbar
            // toggles, X-times, CheckForUpdates).
            sync_settings(ctx);
            ctx.refresh.set(true);
        }
        MenuOutcome::Unhandled => {}
        MenuOutcome::Notify(msg) => {
            // C# callers use `MessageBox.Show` — a modal box, not a log.
            let mut dialog = rfd::MessageDialog::new()
                .set_title(msg.title.as_deref().unwrap_or("Macro Recorder"))
                .set_description(&msg.text);
            if msg.warning {
                dialog = dialog.set_level(rfd::MessageLevel::Warning);
            }
            dialog.show();
            ctx.refresh.set(true);
        }
        MenuOutcome::ConfirmDiscard(payload) => {
            // C# `ConfirmDiscard` -> "Are you sure? Changes are not
            // saved!" Yes/No; Yes re-dispatches the original action.
            if confirm_discard_open() {
                let next = ctx.state.borrow_mut().menu_action_confirmed(&payload);
                handle_menu_outcome(ctx, next, &payload);
            }
        }
        MenuOutcome::PickOpenFile => {
            if let Some(path) = pick_open_file() {
                let outcome = ctx.state.borrow_mut().open_file(&path.to_string_lossy());
                match outcome {
                    FileOutcome::Loaded { .. } => post_dialog(ctx),
                    FileOutcome::NotFound => ctx.refresh.set(true),
                    FileOutcome::ParseError(e) => {
                        eprintln!("openrecorder: cannot parse {}: {e}", path.display());
                        ctx.refresh.set(true);
                    }
                }
            }
        }
        MenuOutcome::PickSaveFile => {
            if let Some(path) = pick_save_file() {
                match ctx.state.borrow_mut().save_file(&path.to_string_lossy()) {
                    Ok(()) => post_dialog(ctx),
                    Err(e) => eprintln!("openrecorder: cannot save {}: {e}", path.display()),
                }
            }
        }
        MenuOutcome::PickImportFile => {
            if let Some(path) = pick_open_file() {
                let outcome = ctx.state.borrow_mut().import_file(&path.to_string_lossy());
                match outcome {
                    FileOutcome::Loaded { .. } => post_dialog(ctx),
                    FileOutcome::NotFound => ctx.refresh.set(true),
                    FileOutcome::ParseError(e) => {
                        eprintln!("openrecorder: cannot import {}: {e}", path.display());
                        ctx.refresh.set(true);
                    }
                }
            }
        }
        MenuOutcome::ShowEditDialog { index, kind } => {
            open_edit_dialog(ctx, index, kind);
        }
        MenuOutcome::PromptFind => open_find_prompt(ctx),
        MenuOutcome::ShowBulkTimeouts => open_bulk_timeouts_dialog(ctx),
        MenuOutcome::PromptInteger(prompt) => open_integer_prompt(ctx, prompt),
        MenuOutcome::Play(request) => dispatch_play(ctx, &request),
        MenuOutcome::Record(mode) => start_record(ctx, mode),
        MenuOutcome::ConfirmRecordOverwrite(mode) => {
            // C# "recording will overwrite your existing macro!" —
            // Yes -> `begin_record_confirmed`, No -> stay idle.
            if confirm_yes_no_titled(RECORD_OVERWRITE_MESSAGE, "Confirmation") {
                let next = ctx.state.borrow_mut().begin_record_confirmed(mode);
                handle_menu_outcome(ctx, next, action);
            }
        }
        MenuOutcome::ShowMiscDialog(misc) => match misc {
            MiscDialog::Settings => open_settings_dialog(ctx),
            MiscDialog::Schedule => open_schedule_dialog(ctx),
            MiscDialog::HotkeyBind => open_hotkey_bind_dialog(ctx),
            MiscDialog::About => open_about_dialog(),
            MiscDialog::Register => open_register_dialog(ctx),
            MiscDialog::CheckUpdates => open_check_updates_dialog(ctx),
        },
        MenuOutcome::OpenUrl(url) => ctx.recorder.host().open_url(&url),
        MenuOutcome::OpenExternal(path) => {
            // `edit.in-notepad` — `Process.Start(file)` opens the
            // associated editor; `PlatformHost::open_file` is the same
            // shell-out on every backend.
            ctx.recorder.host().open_file(&path, "", false);
        }
        MenuOutcome::RestartAsAdmin => restart_as_admin(ctx),
        MenuOutcome::LaunchHotkeyLauncher => launch_hotkey_launcher(ctx),
        MenuOutcome::CompileExe => compile_to_exe(ctx),
        MenuOutcome::Exit => {
            if confirm_app_close(ctx) {
                let _ = slint::quit_event_loop();
            }
        }
    }
}

/// C# `MainForm_FormClosing` (`MainForm.cs:1076-1116`): a dirty document
/// gets `"Changes are not saved! Would you like to save your changes?"`
/// (title `"Confirm"`, YesNoCancel, Question icon, default Yes).
/// Yes -> `Save()` then close anyway; No -> close without saving;
/// Cancel -> abort the close. Shared by `file.exit` and the macOS
/// `windowShouldClose:` guard so both quit paths behave identically.
/// Returns `true` when the app may exit.
pub fn confirm_app_close(ctx: &ShellCtx) -> bool {
    if !ctx.state.borrow().dirty() {
        return true;
    }
    let choice = rfd::MessageDialog::new()
        .set_title("Confirm")
        .set_description("Changes are not saved! Would you like to save your changes?")
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNoCancel)
        .show();
    match choice {
        rfd::MessageDialogResult::Yes => {
            save_for_close(ctx);
            true
        }
        rfd::MessageDialogResult::No => true,
        _ => false, // Cancel — FormClosing sets e.Cancel = true.
    }
}

/// C# `Save()` inside `FormClosing`: named file writes directly;
/// Untitled + non-empty raises SaveAs (a cancelled picker still lets
/// the close proceed — the C# Yes branch has already been consumed);
/// Untitled + empty is a no-op.
fn save_for_close(ctx: &ShellCtx) {
    let (named, empty) = {
        let state = ctx.state.borrow();
        (state.file_path().map(str::to_string), state.collection().is_empty())
    };
    if let Some(path) = named {
        let _ = ctx.state.borrow_mut().save_file(&path);
    } else if !empty {
        if let Some(path) = pick_save_file() {
            let _ = ctx
                .state
                .borrow_mut()
                .save_file(&path.to_string_lossy());
        }
    }
}

/// `MainForm_FormClosing` tail (`MainForm.cs:1103-1112`): `StartMaximized`
/// reflects `WindowState == Maximized`; otherwise `Top`/`Left`/`Width`/
/// `Height` are written back. C# stores them in the registry — the port
/// persists through the JSON settings store like every other setting.
pub fn save_window_geometry(ctx: &ShellCtx, window: &slint::Window) {
    let mut settings = ctx.state.borrow().settings().clone();
    let sf = window.scale_factor();
    let pos = window.position();
    let size = window.size();
    // C# `FormClosing`: `StartMaximized` reflects `WindowState ==
    // Maximized`; the Top/Left/Width/Height write-back only happens in
    // the else branch. The borderless caption's manual maximize lives
    // in `strips::CAPTION_MAXIMIZED` (the OS flag is never set).
    let maximized = window.is_maximized()
        || crate::strips::CAPTION_MAXIMIZED.load(std::sync::atomic::Ordering::Relaxed);
    if !maximized {
        settings.window_left = (pos.x as f32 / sf) as i32;
        settings.window_top = (pos.y as f32 / sf) as i32;
        // With `no-frame` chrome `size()` is already the outer rect C#
        // Width/Height describe — no frame delta to add back.
        settings.window_width = (size.width as f32 / sf) as i32;
        settings.window_height = ((size.height as f32 / sf) as i32).max(1);
    }
    settings.start_maximized = maximized;
    if let Err(e) = eng::save_settings(&settings) {
        eprintln!("openrecorder: cannot persist window geometry: {e}");
    }
}

/// The accepted-close tail shared by `file.exit`, the OS
/// `on_close_requested` paths and the playback-finished autoclose
/// `WM_CLOSE` (`frmPlay_PlaybackFinished` posts message 16, which runs
/// `FormClosing` — dirty prompt + geometry save + exit). `autoclose`
/// is `_bAutoClose`: geometry persists only for `args==1 || !_bAutoClose`.
/// Returns `true` when the app may exit.
pub fn close_app(ctx: &ShellCtx, window: &slint::Window, autoclose: bool) -> bool {
    if !confirm_app_close(ctx) {
        return false;
    }
    if std::env::args().count() == 1 || !autoclose {
        save_window_geometry(ctx, window);
    }
    let _ = slint::quit_event_loop();
    true
}

/// `MenuOutcome::Play` -> the matching `RecorderApp::play_*` entry.
/// `PlayRequest` carries only the sliced command list, so the variant
/// is recovered by comparing `Arc` identities against the document
/// collection (the slices share the same `SharedCommand`s).
fn dispatch_play(ctx: &ShellCtx, request: &PlayRequest) {
    if request.commands.is_empty() {
        return;
    }
    // X-times / settings mutations live on `AppState`; keep the
    // recorder's copy in step before playback reads it.
    sync_settings(ctx);

    let coll = ctx.state.borrow().collection().commands().to_vec();
    let same = |a: &SharedCommand, b: &SharedCommand| Arc::ptr_eq(a, b);

    if request.is_current {
        if let Some(i) = coll.iter().position(|c| same(c, &request.commands[0])) {
            ctx.recorder.play_at_cursor(&[i]);
        }
        return;
    }
    // Whole list -> Play All (also covers PlayThenRecord: the deferred
    // record start comes back through `playback_finished`).
    if coll.len() == request.commands.len()
        && coll.iter().zip(&request.commands).all(|(a, b)| same(a, b))
    {
        ctx.recorder.play_all();
        return;
    }
    // Suffix -> Play From Cursor.
    if request.commands.len() < coll.len() {
        let start = coll.len() - request.commands.len();
        if coll[start..]
            .iter()
            .zip(&request.commands)
            .all(|(a, b)| same(a, b))
        {
            ctx.recorder.play_from_cursor(&[start]);
            return;
        }
        // Prefix -> Play To Cursor.
        if coll[..request.commands.len()]
            .iter()
            .zip(&request.commands)
            .all(|(a, b)| same(a, b))
        {
            ctx.recorder.play_to_cursor(&[request.commands.len() - 1]);
            return;
        }
    }
    // Arbitrary subset -> Play Selection (indices recovered by identity).
    let indices: Vec<usize> = request
        .commands
        .iter()
        .filter_map(|c| coll.iter().position(|x| same(x, c)))
        .collect();
    if !indices.is_empty() {
        ctx.recorder.play_selection(&indices);
    }
}

/// `MenuOutcome::Record` — start the input recorder; a pending
/// overwrite confirm gets the C# Yes/No dialog.
fn start_record(ctx: &ShellCtx, mode: eng::RecordMergeMode) {
    // C# `recordAtCursorinsert` anchors `RecordAt` at
    // `SelectedItems[0].Index` at click time; the merge adds +1 itself.
    let at_index = if mode == eng::RecordMergeMode::InsertAtCursor {
        ctx.state.borrow().selection().iter().min().copied()
    } else {
        None
    };
    if ctx.recorder.record_start(mode, at_index)
        == crate::record_play::RecordStartOutcome::AwaitingConfirmation
    {
        if confirm_yes_no_titled(RECORD_OVERWRITE_MESSAGE, "Confirmation") {
            let outcome = ctx.recorder.confirm_record_start();
            if outcome == crate::record_play::RecordStartOutcome::AwaitingConfirmation {
                // Defensive: a second pending confirm can't happen, but
                // don't leave the recorder armed on an anomaly.
                ctx.recorder.cancel_record_start();
            }
        } else {
            ctx.recorder.cancel_record_start();
        }
    }
    ctx.refresh.set(true);
}

/// `VistaSecurity.IsAdmin()` — Windows checks the elevated token. Other
/// platforms return `false` so the "Restart as administrator" item stays
/// visible (the original is Windows-only; the port keeps the item as a
/// best-effort `osascript`/`pkexec` relaunch there).
#[cfg(windows)]
pub fn platform_is_admin() -> bool {
    // `net session` only succeeds for an elevated token — the same
    // Administrator-role check `WindowsPrincipal.IsInRole` performs.
    std::process::Command::new("net")
        .args(["session"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(windows))]
pub fn platform_is_admin() -> bool {
    false
}

/// `VistaSecurity.RestartElevated(arguments, exitOriginal: true)` —
/// relaunch the binary elevated, then exit this instance like
/// `Environment.Exit(0)` (no `FormClosing`, no dirty prompt, no geometry
/// save — matching the original exactly).
fn restart_elevated(arguments: Option<&str>) {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("openrecorder: cannot relaunch as admin: {e}");
            return;
        }
    };
    #[cfg(windows)]
    {
        let args = arguments.unwrap_or("");
        let command = if args.is_empty() {
            format!("Start-Process -FilePath '{}' -Verb RunAs", exe.display())
        } else {
            format!(
                "Start-Process -FilePath '{}' -ArgumentList '{}' -Verb RunAs",
                exe.display(),
                args
            )
        };
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &command])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        // `osascript ... with administrator privileges` is the macOS
        // equivalent of `runas`; it prompts for the user's password.
        let inner = match arguments {
            Some(a) if !a.is_empty() => format!("\"{}\" {}", exe.display(), a),
            _ => format!("\"{}\"", exe.display()),
        };
        let script = format!("do shell script \"{}\" with administrator privileges", inner.replace('"', "\\\""));
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut cmd = std::process::Command::new("pkexec");
        cmd.arg(&exe);
        if let Some(a) = arguments {
            // pkexec takes a single command string — pass args through sh.
            if !a.is_empty() {
                cmd = std::process::Command::new("sh");
                cmd.arg("-c").arg(format!("exec pkexec {} {}", exe.display(), a));
            }
        }
        let _ = cmd.spawn();
    }
    let _ = slint::quit_event_loop();
}

/// `file.exit`/`ConfirmDiscard` share the dirty prompt;
/// `restartAsAdministratorToolStripMenuItem_Click` restarts elevated —
/// with `" \"<file>\""` when a file is saved (`_strCurrentFile !=
/// "Untitled"`), bare otherwise.
fn restart_as_admin(ctx: &ShellCtx) {
    let file_arg = ctx
        .state
        .borrow()
        .file_path()
        .filter(|p| *p != "Untitled")
        .map(|p| format!(" \"{p}\""));
    restart_elevated(file_arg.as_deref());
}

// ===========================================================================
// Scheduler backend (moved from main.rs)
// ===========================================================================

/// `tools.schedule` frequency -> the store's `Frequency` strings
/// (`Every` is the Hourly interval choice, like xplat `SchedulerDialog`).
fn scheduler_frequency(f: dialogs_misc::ScheduleFrequency) -> app::scheduler::Frequency {
    use app::scheduler::Frequency as F;
    match f {
        dialogs_misc::ScheduleFrequency::Daily => F::Daily,
        dialogs_misc::ScheduleFrequency::Weekly => F::Weekly,
        dialogs_misc::ScheduleFrequency::Monthly => F::Monthly,
        dialogs_misc::ScheduleFrequency::OneTime => F::OneTime,
        dialogs_misc::ScheduleFrequency::Every => F::Hourly,
    }
}

/// Create the scheduled task for `spec`: build the
/// [`app::scheduler::ScheduledMacro`] entry (the `SchedulerDialog`
/// OK-click mapping), then `register` it — upsert into `scheduled.json`
/// by file path and apply the OS backend.
fn create_scheduled_task(spec: &dialogs_misc::ScheduleSpec, macro_file_path: &str) {
    use app::scheduler::{ApplyOutcome, ScheduledMacro, ScheduledMacros, SchedulerEnv};

    if let Err(e) = spec.validate(macro_file_path) {
        eprintln!("openrecorder: cannot schedule macro: {e:?}");
        return;
    }
    let fr = spec.first_run;
    let entry = ScheduledMacro::at_first_run(
        macro_file_path,
        scheduler_frequency(spec.frequency),
        fr.year,
        fr.month,
        fr.day,
        fr.hour,
        fr.minute,
        spec.hours,
        spec.minutes,
    );
    let Some(mut store) = ScheduledMacros::platform_default() else {
        eprintln!("openrecorder: no config directory for scheduled macros");
        return;
    };
    store.load();
    match store.register(&entry, &SchedulerEnv::platform_default()) {
        ApplyOutcome::Applied => {}
        ApplyOutcome::SkippedMissingFile => {
            eprintln!(
                "openrecorder: cannot schedule {}: file not found",
                entry.file
            )
        }
        ApplyOutcome::UnsupportedPlatform => {
            eprintln!("openrecorder: scheduled tasks unsupported on this platform")
        }
    }
}

// ===========================================================================
// Playback-finished tail (moved from main.rs)
// ===========================================================================

/// `OnPlaybackBarClosed` tail for EVERY playback (not just autoplay):
/// feeds `AppState::playback_finished` (selection restore + X-times
/// restore + deferred PlayThenRecord) and reports whether the shell
/// should re-show/hide the main window for the autoplay+autoclose case.
pub fn on_playback_finished(
    ctx: &ShellCtx,
    autoplay: bool,
    autoclose: bool,
    last_cmd_played: usize,
    start_index: usize,
    mode: PlayMode,
    window: &MainWindow,
) {
    let is_current = matches!(mode, PlayMode::Current);
    let done = ctx
        .state
        .borrow_mut()
        .playback_finished(last_cmd_played, start_index, is_current);
    if let Some(record_mode) = done.record_mode {
        // PlayThenRecord -> Append (the C# converts the mode on finish).
        let next = ctx.state.borrow_mut().begin_record(record_mode);
        handle_menu_outcome(ctx, next, "play.play-then-record");
    }
    ctx.refresh.set(true);

    // `frmPlay_PlaybackFinished` tail (`MainForm.cs:596-638`). `autoplay`
    // is the one-shot `_bAutoPlayAlreadyLaunched` (consumed by the caller
    // on the first finish), `autoclose` is `_bAutoClose`.
    if done.record_mode.is_some() {
        // `Record(count); return;` — BeginRecording keeps the main
        // window hidden behind the RecordForm; no Show/BringToFront.
        return;
    }
    if autoplay && autoclose {
        // `PostMessage(WM_CLOSE)` — runs `FormClosing`: the dirty
        // prompt, geometry save and exit all apply. A cancelled close
        // leaves the window hidden (`Show()` is gated on `!_bAutoClose`).
        if !close_app(ctx, window.window(), autoclose) {
            ctx.recorder.set_main_window_visible(false);
        }
        return;
    }
    if autoclose {
        // `if (!_bAutoClose) Show()` skipped — a manual play under `/c`
        // leaves the main window hidden (C# quirk).
        ctx.recorder.set_main_window_visible(false);
        return;
    }
    // `Show()` then `if (!HidePlayWnd) BringToFront + SetForegroundWindow`.
    let _ = window.show();
    if !ctx.state.borrow().settings().hide_play_wnd {
        crate::strips::foreground_window(window.window());
    }
}
