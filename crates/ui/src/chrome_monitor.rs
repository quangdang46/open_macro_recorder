//! macOS AppKit local-event monitor for borderless (`no-frame`) windows.
//!
//! winit cannot move/resize borderless windows on macOS
//! (`drag_window`/`drag_resize_window` are unsupported), so Slint's
//! `WindowMoveArea` and any client-side edge zones never see the events
//! they need. This monitor sits in front of the event stream and does
//! the work directly on `NSWindow`:
//!
//! - **Main window** (`main_window` argument): 8pt edges / 16pt corners
//!   resize with the specified `MinimumSize` floor; the caption bar itself is
//!   handled Slint-side via `caption-drag-begin`.
//! - **Registered dialog windows** (`DIALOG_CHROME_WINDOWS`): the top
//!   32pt is the custom caption — rightmost 46pt closes (when
//!   `has_close`), the rest arms `performWindowDragWithEvent`. Sizable
//!   dialogs (`sizable`) additionally get the same edge/corner resize,
//!   floored at the size captured at registration.
//!
//! Events the monitor consumes are swallowed (return null); everything
//! else passes through untouched.

#![cfg(target_os = "macos")]

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSScreen, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

/// Window-frame edge hit zone in points (Windows SM_CXSIZEFRAME ~8).
const EDGE: f64 = 8.0;
/// Corner hit zone in points.
const CORNER: f64 = 16.0;
/// Custom caption height in points.
const CAPTION_H: f64 = 32.0;
/// Caption close button width in points.
const CLOSE_W: f64 = 46.0;
/// Main-window caption button cluster width (min+max+close).
const MAIN_CAPTION_W: f64 = 140.0;
/// `MainForm.MinimumSize` 1114x816 outer px autoscaled ~0.667 -> 743x544.
const MAIN_MIN_W_PX: f64 = 743.0;
const MAIN_MIN_H_PX: f64 = 544.0;

/// dir bits shared by both resize paths: 1=top 2=bottom 4=left 8=right.
/// Approximation: the 16pt corner squares are generous vs Windows'
/// border-sized corner zones, which leaves a dead band — points
/// EDGE<d<=CORNER from an edge but >CORNER from both corners yield
/// dir==0. Left as-is: Windows' real sizing border is ~8px and the
/// extra corner reach is deliberate fat-finger generosity.
fn edge_dir(dt: f64, db: f64, dl: f64, dr: f64) -> i32 {
    let mut dir = 0i32;
    if dt <= CORNER && dl <= CORNER {
        dir |= 1 | 4;
    } else if dt <= CORNER && dr <= CORNER {
        dir |= 1 | 8;
    } else if db <= CORNER && dl <= CORNER {
        dir |= 2 | 4;
    } else if db <= CORNER && dr <= CORNER {
        dir |= 2 | 8;
    } else {
        if dt <= EDGE {
            dir |= 1;
        }
        if db <= EDGE {
            dir |= 2;
        }
        if dl <= EDGE {
            dir |= 4;
        }
        if dr <= EDGE {
            dir |= 8;
        }
    }
    dir
}

/// `(win_ptr, dir, start frame, start size, start mouse, min size)` —
/// the shared drag/resize state tuple.
type DragState = (usize, i32, f64, f64, f64, f64, f64, f64, f64, f64);

/// Body of the local event monitor installed by
/// [`install_caption_monitor`] — extracted so the ObjC block can wrap
/// it in `catch_unwind` (see the call site).
fn chrome_monitor_event(
    cap: &Rc<RefCell<Option<usize>>>,
    dst: &Rc<RefCell<Option<DragState>>>,
    our_addr_ev: &Rc<RefCell<usize>>,
    main_window_ptr: Option<usize>,
    event: NonNull<NSEvent>,
) -> *mut NSEvent {
    let pass = || event.as_ptr();
    let ev = unsafe { event.as_ref() };
    let et = ev.r#type();
    if et != NSEventType::LeftMouseDown
        && et != NSEventType::LeftMouseDragged
        && et != NSEventType::LeftMouseUp
    {
        return pass();
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return pass();
    };
    let Some(win_obj) = ev.window(mtm) else {
        return pass();
    };
    let win_ptr = Retained::as_ptr(&win_obj) as usize;
    let f = win_obj.frame();
    let screen_h = NSScreen::screens(mtm)
        .firstObject()
        .map(|s| s.frame().size.height)
        .unwrap_or(0.0);
    let mouse = NSEvent::mouseLocation();
    // Top-left origin, points — the space NSWindow frames get
    // converted into for the resize math.
    let mx = mouse.x;
    let my = screen_h - mouse.y;
    let fx = f.origin.x;
    let fy = screen_h - (f.origin.y + f.size.height);
    let fw = f.size.width;
    let fh = f.size.height;
    // Distances to each edge in top-left points.
    let dl = mx - fx;
    let dr = fx + fw - mx;
    let dt = my - fy;
    let db = fy + fh - my;

    if et == NSEventType::LeftMouseDragged {
        if cap.borrow().as_ref() == Some(&win_ptr) {
            win_obj.performWindowDragWithEvent(ev);
            return std::ptr::null_mut();
        }
        if let Some((dwin, dir, sfx, sfy, sfw, sfh, smx, smy, mw, mh)) = *dst.borrow() {
            if dwin == win_ptr {
                let dx = mx - smx;
                let dy = my - smy;
                let mut fx = sfx;
                let mut fy = sfy;
                let mut fw = sfw;
                let mut fh = sfh;
                if dir & 8 != 0 {
                    fw += dx;
                }
                if dir & 4 != 0 {
                    let right = sfx + sfw;
                    fw = right - (sfx + dx);
                    fx = right - fw;
                }
                if dir & 2 != 0 {
                    fh += dy;
                }
                if dir & 1 != 0 {
                    let bottom = sfy + sfh;
                    fh = bottom - (sfy + dy);
                    fy = bottom - fh;
                }
                fw = fw.max(mw.max(1.0));
                fh = fh.max(mh.max(1.0));
                if dir & 4 != 0 {
                    fx = sfx + sfw - fw;
                }
                if dir & 1 != 0 {
                    fy = sfy + sfh - fh;
                }
                // Back to bottom-left-origin NSRect points.
                let rect = NSRect::new(NSPoint::new(fx, screen_h - (fy + fh)), NSSize::new(fw, fh));
                win_obj.setFrame_display(rect, false);
                return std::ptr::null_mut();
            }
        }
        return pass();
    }
    if et == NSEventType::LeftMouseUp {
        if cap.borrow().as_ref() == Some(&win_ptr) {
            cap.borrow_mut().take();
        }
        dst.borrow_mut().take();
        return pass();
    }

    // LeftMouseDown
    if *our_addr_ev.borrow() == 0 {
        if let Some(main_window_ptr) = main_window_ptr {
            // SAFETY: `main_window_ptr` references the recorder's
            // main `slint::Window`, owned by the app-lifetime
            // component; this monitor is installed once and never
            // outlives it. The block only runs on the main thread.
            let w = unsafe { &*(main_window_ptr as *const slint::Window) };
            let h = w.window_handle();
            if let Ok(rwh) = h.window_handle() {
                if let RawWindowHandle::AppKit(appkit) = rwh.as_raw() {
                    unsafe {
                        let view = &*(appkit.ns_view.as_ptr() as *const NSView);
                        if let Some(win) = view.window() {
                            *our_addr_ev.borrow_mut() = Retained::as_ptr(&win) as usize;
                        }
                    }
                }
            }
        }
    }
    // A fresh press re-arms drag/resize — drop any stale state a
    // missed LeftMouseUp (release outside the app) could leave.
    dst.borrow_mut().take();
    cap.borrow_mut().take();
    if win_ptr == *our_addr_ev.borrow() {
        // Main window: edge/corner resize only. The caption
        // bar (drag + buttons) is Slint-side; presses there
        // must pass through.
        if win_obj.isZoomed() {
            return pass();
        }
        if dt <= CAPTION_H && dr <= MAIN_CAPTION_W {
            return pass();
        }
        let dir = edge_dir(dt, db, dl, dr);
        if dir == 0 {
            return pass();
        }
        // MAIN_MIN_* are already logical points (Slint px ==
        // macOS points) — dividing by backingScaleFactor would
        // halve the floor on Retina.
        *dst.borrow_mut() = Some((
            win_ptr,
            dir,
            fx,
            fy,
            fw,
            fh,
            mx,
            my,
            MAIN_MIN_W_PX,
            MAIN_MIN_H_PX,
        ));
        return std::ptr::null_mut();
    }

    // Registered no-frame dialog: the caption bar is the top
    // 32pt; its rightmost 46pt is the close button.
    let chrome = crate::strips::DIALOG_CHROME_WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&win_ptr)
        .map(|e| e.1);
    let Some(chrome) = chrome else {
        return pass();
    };
    // Stale-pointer guard: the map is keyed by raw NSWindow
    // address, which AppKit may recycle for a different window
    // after a dialog closes. Only trust an entry when the
    // event's window still looks like a custom-chrome dialog —
    // untitled (native-chrome dialogs keep their own titlebar
    // behavior) and at a level a dialog can occupy
    // (modal=8; normal=0 for the modeless UpdateProgress).
    // Strips float at level 3.
    if win_obj
        .styleMask()
        .contains(objc2_app_kit::NSWindowStyleMask::Titled)
    {
        return pass();
    }
    let lvl = win_obj.level();
    if lvl != objc2_app_kit::NSModalPanelWindowLevel && lvl != objc2_app_kit::NSNormalWindowLevel {
        return pass();
    }

    // Close button wins over everything (Windows gives the
    // caption buttons their own hit rect). `caption_h` is 23pt
    // for tool-window forms, 32pt otherwise.
    if chrome.has_close && dt <= chrome.caption_h && dr <= CLOSE_W {
        // Same path as the native X: winit CloseRequested ->
        // on_close_requested.
        win_obj.performClose(None);
        return std::ptr::null_mut();
    }
    // Caption button cluster width — min|max|close at 46pt each,
    // right-aligned (Windows order). Windows exempts the WHOLE
    // cluster from edge-resize (same as the main window's
    // MAIN_CAPTION_W band at ~210): without this a press on the
    // min/max buttons' top sliver arms a top-edge resize and the
    // click never reaches the Slint CaptionButtons.
    let btn_w =
        CLOSE_W * (chrome.has_close as u32 + chrome.has_min as u32 + chrome.has_max as u32) as f64;
    if chrome.sizable && !win_obj.isZoomed() {
        // Presses inside the caption-button cluster are button
        // clicks, never resizes — skip edge_dir entirely there.
        let in_caption_buttons = dt <= chrome.caption_h && dr <= btn_w;
        let dir = if in_caption_buttons {
            0
        } else {
            edge_dir(dt, db, dl, dr)
        };
        if dir != 0 {
            let (mw, mh) = if chrome.min_w > 0.0 {
                (chrome.min_w, chrome.min_h)
            } else {
                let cms = win_obj.contentMinSize();
                (cms.width, cms.height)
            };
            *dst.borrow_mut() = Some((win_ptr, dir, fx, fy, fw, fh, mx, my, mw, mh));
            return std::ptr::null_mut();
        }
    }
    // Caption drag arms everywhere in the top 32pt EXCEPT the
    // button cluster on the right — min/max presses must reach
    // the Slint CaptionButtons (46pt each, Windows order
    // min|max|close from the right edge).
    if dt <= chrome.caption_h && dr > btn_w {
        *cap.borrow_mut() = Some(win_ptr);
    }
    pass()
}

/// Install the monitor. `main_window` is the recorder's main Slint
/// window (edge-resize target); pass `None` from bins whose top-level
/// window is itself registered in `DIALOG_CHROME_WINDOWS` (the
/// launcher), so every event takes the dialog path.
pub fn install_caption_monitor(main_window: Option<&slint::Window>) {
    // Identity of the main NSWindow, resolved LAZILY on the first
    // LeftMouseDown: the winit window does not exist until the event
    // loop creates it. A `WindowHandle` sampled early freezes into
    // slint's `HandleByAdapter` variant which NEVER resolves
    // (`window_handle_06` is unsupported on the winit adapter), so we
    // keep the `slint::Window` itself and re-sample `window_handle()`
    // on every press until it yields `Ok`. The window outlives this
    // monitor (both are app-lifetime), so the raw pointer is safe —
    // same pattern as `strips.rs`' chrome re-arm.
    let main_window_ptr = main_window.map(|w| w as *const slint::Window as usize);
    let our_addr_ev = Rc::new(RefCell::new(0usize));
    // Caption-drag arming for registered no-frame dialog windows.
    let cap = Rc::new(RefCell::new(None::<usize>));
    // Sizable resize state: (win_ptr, dir, start frame top-left points,
    // start frame size points, start mouse top-left points, min size
    // points). Shared by the main window and sizable dialogs — the
    // resize itself is plain `NSWindow.setFrame` in both cases.
    let dst = Rc::new(RefCell::new(None::<DragState>));
    let block: RcBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent> =
        RcBlock::new(move |event: NonNull<NSEvent>| {
            // The block runs inside AppKit event dispatch — a panic
            // would unwind across the ObjC boundary and abort the
            // process. Pass the event through on any panic.
            let fallback = event.as_ptr();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                chrome_monitor_event(&cap, &dst, &our_addr_ev, main_window_ptr, event)
            }))
            .unwrap_or(fallback)
        });
    unsafe {
        // The returned `NSEventMonitor` is dropped — the monitor
        // self-retains for the app's lifetime through its block cycle
        // (the block holds `cap`/`dst`/`our_addr_ev`, and AppKit holds
        // the block), so no explicit retain is needed.
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::LeftMouseDown | NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp,
            &block,
        );
    }
    std::mem::forget(block);
}
