//! Windows GDI screen-capture primitives — the `#[cfg(windows)]` host-side
//! half of the `screen_match.rs` helpers (port of
//! `WindowsBackend.CaptureRegion` / `GetPixelRgb` / `ScreenWidth` /
//! `ScreenHeight` and the `GetForegroundWindowRect` delegate in
//! `reference-design/src/MacroEngine/Platform/WindowsBackend.cs`).
//!
//! wired by parent: add `pub mod screen;` inside `backends/windows` and
//! delegate the `PlatformHost` methods to these functions:
//!   `screen_width`  -> [`screen_width`]
//!   `screen_height` -> [`screen_height`]
//!   `capture_screen_rgb24` -> [`capture_screen_rgb24`]
//!   `get_pixel_rgb`       -> [`get_pixel_rgb`]
//!   `get_foreground_window_rect` -> [`foreground_window_rect`]
//! (`is_foreground_window_special` stays with the windows/system agent;
//!  cursor parking is already host-agnostic in `screen_match.rs`.)
//!
//! All coordinates are global screen pixels in virtual-screen space
//! (top-left origin of the *primary* monitor is (0,0); secondary monitors
//! to the left/above have negative origins — `GetDC(NULL)`/`BitBlt`
//! already operate in that space, so negative `rect` origins need no
//! special handling).
//!
//! DPI awareness: nothing here calls `SetProcessDpiAwareness*`; capture and
//! pixel reads use the same per-monitor coordinate space as
//! `GetCursorPos`/`SetCursorPos` once the host process declares awareness
//! (the C# app gets it from its manifest). If the Windows host ever runs
//! DPI-unaware, both capture and cursor APIs scale together, so the engine
//! stays self-consistent.

#[cfg(windows)]
use crate::host::ScreenCaptureRgb24;
#[cfg(windows)]
use crate::primitives::Rect;

#[cfg(windows)]
use super::screen_iface::{
    bgr24_dib_to_rgb24, bgr24_stride, capture_rect_within_limits, normalize_rect,
};

// ---------------------------------------------------------------------------
// Pure / metric helpers (compiled on every platform so `cargo check` stays
// green on macOS; only the Win32 FFI section below is cfg-gated).
// ---------------------------------------------------------------------------

/// `GetSystemMetrics` indices (winuser.h).
#[cfg(windows)]
mod metrics {
    pub const CXSCREEN: i32 = 0; // SM_CXSCREEN
    pub const CYSCREEN: i32 = 1; // SM_CYSCREEN
    pub const XVIRTUALSCREEN: i32 = 76; // SM_XVIRTUALSCREEN
    pub const YVIRTUALSCREEN: i32 = 77; // SM_YVIRTUALSCREEN
    pub const CXVIRTUALSCREEN: i32 = 78; // SM_CXVIRTUALSCREEN
    pub const CYVIRTUALSCREEN: i32 = 79; // SM_CYVIRTUALSCREEN
}

/// Virtual-screen rect `(left, top, right, bottom)` covering every monitor:
/// `SM_XVIRTUALSCREEN`, `SM_YVIRTUALSCREEN`, `+ SM_CX/CYVIRTUALSCREEN`.
/// `#[cfg(windows)]` only — on other platforms the metrics do not exist.
#[cfg(windows)]
fn virtual_screen_rect() -> Rect {
    // SAFETY: GetSystemMetrics has no preconditions and cannot fail.
    unsafe {
        Rect::new(
            win::GetSystemMetrics(metrics::XVIRTUALSCREEN),
            win::GetSystemMetrics(metrics::YVIRTUALSCREEN),
            win::GetSystemMetrics(metrics::XVIRTUALSCREEN)
                + win::GetSystemMetrics(metrics::CXVIRTUALSCREEN),
            win::GetSystemMetrics(metrics::YVIRTUALSCREEN)
                + win::GetSystemMetrics(metrics::CYVIRTUALSCREEN),
        )
    }
}

/// Primary-monitor width — port of `Host.ScreenWidth =
/// GetSystemMetrics(SM_CXSCREEN)` (WindowsBackend.cs:31). Note this is the
/// *primary* monitor only, matching the C# exactly; multi-monitor whole-
/// screen searches are bounded by it just like the original.
#[cfg(windows)]
pub fn screen_width() -> i32 {
    // SAFETY: GetSystemMetrics has no preconditions and cannot fail.
    unsafe { win::GetSystemMetrics(metrics::CXSCREEN) }
}

/// Primary-monitor height — `SM_CYSCREEN`, see [`screen_width`].
#[cfg(windows)]
pub fn screen_height() -> i32 {
    // SAFETY: GetSystemMetrics has no preconditions and cannot fail.
    unsafe { win::GetSystemMetrics(metrics::CYSCREEN) }
}

// ---------------------------------------------------------------------------
// Win32 FFI (minimal hand-rolled bindings — no `windows` crate dependency
// so this file adds zero Cargo.toml surface).
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use core::ffi::c_void;

    pub type Hwnd = *mut c_void;
    pub type Hdc = *mut c_void;
    pub type Hbitmap = *mut c_void;
    pub type Hgdiobj = *mut c_void;

    /// `COLORREF` failure sentinel returned by `GetPixel`.
    pub const CLR_INVALID: u32 = 0xFFFF_FFFF;
    /// `BitBlt` raster op `SRCCOPY`.
    pub const SRCCOPY: u32 = 0x00CC_0020;
    /// `GetDIBits` usage `DIB_RGB_COLORS`.
    pub const DIB_RGB_COLORS: u32 = 0;

    #[repr(C)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct BitmapInfoHeader {
        pub bi_size: u32,
        pub bi_width: i32,
        pub bi_height: i32, // negative => top-down rows
        pub bi_planes: u16,
        pub bi_bit_count: u16,
        pub bi_compression: u32, // BI_RGB = 0
        pub bi_size_image: u32,
        pub bi_x_pels_per_meter: i32,
        pub bi_y_pels_per_meter: i32,
        pub bi_clr_used: u32,
        pub bi_clr_important: u32,
    }

    #[repr(C)]
    pub struct BitmapInfo {
        pub bmi_header: BitmapInfoHeader,
        pub bmi_colors: [u32; 1],
    }

    extern "system" {
        pub fn GetDC(hwnd: Hwnd) -> Hdc;
        pub fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
        pub fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        pub fn CreateCompatibleBitmap(hdc: Hdc, width: i32, height: i32) -> Hbitmap;
        pub fn SelectObject(hdc: Hdc, obj: Hgdiobj) -> Hgdiobj;
        pub fn BitBlt(
            dst: Hdc,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            src: Hdc,
            src_x: i32,
            src_y: i32,
            rop: u32,
        ) -> i32;
        pub fn GetDIBits(
            hdc: Hdc,
            bitmap: Hbitmap,
            start_scan: u32,
            num_scans: u32,
            bits: *mut u8,
            info: *mut BitmapInfo,
            usage: u32,
        ) -> i32;
        pub fn DeleteObject(obj: Hgdiobj) -> i32;
        pub fn DeleteDC(hdc: Hdc) -> i32;
        pub fn GetPixel(hdc: Hdc, x: i32, y: i32) -> u32;
        pub fn GetSystemMetrics(index: i32) -> i32;
        pub fn GetForegroundWindow() -> Hwnd;
        pub fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    }

    pub fn is_null<T>(p: *mut T) -> bool {
        p.is_null()
    }
}

// ---------------------------------------------------------------------------
// Public host primitives.
// ---------------------------------------------------------------------------

/// Capture `rect` (global screen coords, any sign) as packed RGB24 —
/// port of `WindowsBackend.CaptureRegion` (WindowsBackend.cs:240).
///
/// Pipeline: `GetDC(NULL)` -> `CreateCompatibleDC` ->
/// `CreateCompatibleBitmap` -> `BitBlt(SRCCOPY)` -> `GetDIBits` requesting
/// 24bpp top-down (`biHeight = -h`) BI_RGB. Requesting 24bpp makes GDI do
/// the 32bpp-screen -> 24bpp conversion for us; the returned rows are BGR
/// with 4-byte-aligned stride, which [`bgr24_dib_to_rgb24`] unpacks.
///
/// Returns `None` for empty/inverted rects, allocation failure, or any GDI
/// error — the C# `catch { return null; }` equivalent. Like the original,
/// out-of-bounds edges are clipped by `BitBlt`, not pre-clamped.
#[cfg(windows)]
pub fn capture_screen_rgb24(rect: Rect) -> Option<ScreenCaptureRgb24> {
    // Guard BEFORE normalize_rect: an inverted SEARCH AREA/REGION must
    // yield NO capture — xplat `WindowsBackend.CaptureRegion` returns
    // null for `w <= 0 || h <= 0`, and normalizing first would silently
    // resurrect it into a real capture. The same check also enforces
    // MAX_CAPTURE_PIXELS so a crafted huge region can't drive the GDI
    // bitmap / `vec![0u8; stride*h]` / `w*h*3` allocations into an
    // uncatchable alloc abort (the C# threw OutOfMemoryException into
    // the command error path instead).
    if !capture_rect_within_limits(rect) {
        return None;
    }
    // Well-formed by the guard above; normalize is a defensive no-op.
    let rect = normalize_rect(rect);
    let (w, h) = (rect.width(), rect.height());

    // Safety: all calls below are plain Win32 GDI; every handle is checked
    // and released in the same order as the C# `finally`.
    unsafe {
        let screen_dc = win::GetDC(std::ptr::null_mut());
        if win::is_null(screen_dc) {
            return None;
        }
        let mut mem_dc = std::ptr::null_mut();
        let mut bmp: win::Hbitmap = std::ptr::null_mut();
        let mut old: win::Hgdiobj = std::ptr::null_mut();
        let result = (|| -> Option<ScreenCaptureRgb24> {
            mem_dc = win::CreateCompatibleDC(screen_dc);
            if win::is_null(mem_dc) {
                return None;
            }
            bmp = win::CreateCompatibleBitmap(screen_dc, w, h);
            if win::is_null(bmp) {
                return None;
            }
            old = win::SelectObject(mem_dc, bmp);
            if win::BitBlt(
                mem_dc,
                0,
                0,
                w,
                h,
                screen_dc,
                rect.left,
                rect.top,
                win::SRCCOPY,
            ) == 0
            {
                return None;
            }

            let mut info = win::BitmapInfo {
                bmi_header: win::BitmapInfoHeader {
                    bi_size: core::mem::size_of::<win::BitmapInfoHeader>() as u32,
                    bi_width: w,
                    bi_height: -h, // negative => top-down rows
                    bi_planes: 1,
                    bi_bit_count: 24,
                    bi_compression: 0, // BI_RGB
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                bmi_colors: [0],
            };
            let stride = bgr24_stride(w) as usize;
            let mut dib = vec![0u8; stride * h as usize];
            let lines = win::GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                dib.as_mut_ptr(),
                &mut info,
                win::DIB_RGB_COLORS,
            );
            if lines == 0 {
                return None;
            }
            let rgb24 = bgr24_dib_to_rgb24(&dib, w, h)?;
            Some(ScreenCaptureRgb24 {
                width: w,
                height: h,
                rgb24,
            })
        })();

        // Same release order as the C# `finally`.
        if !win::is_null(old) {
            win::SelectObject(mem_dc, old);
        }
        if !win::is_null(bmp) {
            win::DeleteObject(bmp);
        }
        if !win::is_null(mem_dc) {
            win::DeleteDC(mem_dc);
        }
        win::ReleaseDC(std::ptr::null_mut(), screen_dc);
        result
    }
}

/// 0xRRGGBB of one screen pixel via `GetPixel` — port of
/// `Host.GetPixelRgb` (WindowsBackend.cs:34). `GetPixel` returns a
/// `COLORREF` (`0x00BBGGRR`); only `CLR_INVALID` (-1) is a failure — 0 is a
/// valid black pixel.
#[cfg(windows)]
pub fn get_pixel_rgb(x: i32, y: i32) -> Option<u32> {
    unsafe {
        let dc = win::GetDC(std::ptr::null_mut());
        if win::is_null(dc) {
            return None;
        }
        let c = win::GetPixel(dc, x, y);
        win::ReleaseDC(std::ptr::null_mut(), dc);
        if c == win::CLR_INVALID {
            return None;
        }
        // BGR -> RGB (same bit math as the C#).
        Some(((c >> 16) & 0xFF) | ((c & 0xFF) << 16) | (c & 0xFF00))
    }
}

/// Rect of the foreground window via `GetForegroundWindow` +
/// `GetWindowRect` — port of `Host.GetForegroundWindowRect`
/// (WindowsBackend.cs:48). The screen_match foreground-window-only path
/// consumes this through `PlatformHost::get_foreground_window_rect`.
/// `None` when there is no foreground window or the rect query fails.
/// (The windows/system agent may already provide this for window ops;
/// delegating is trivial either way — keep one canonical impl.)
#[cfg(windows)]
pub fn foreground_window_rect() -> Option<Rect> {
    unsafe {
        let hwnd = win::GetForegroundWindow();
        if win::is_null(hwnd) {
            return None;
        }
        let mut r = win::Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if win::GetWindowRect(hwnd, &mut r) == 0 {
            return None;
        }
        Some(Rect::new(r.left, r.top, r.right, r.bottom))
    }
}

/// Tri-state variant of [`foreground_window_rect`] for
/// `PlatformHost::foreground_window_rect_strict`.
#[cfg(windows)]
pub fn foreground_window_rect_strict() -> Option<Option<Rect>> {
    unsafe {
        let hwnd = win::GetForegroundWindow();
        if win::is_null(hwnd) {
            return None;
        }
        let mut r = win::Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if win::GetWindowRect(hwnd, &mut r) == 0 {
            return Some(None);
        }
        Some(Some(Rect::new(r.left, r.top, r.right, r.bottom)))
    }
}

/// Convenience for callers that want the whole virtual screen as a capture
/// rect (all monitors, negative origins included). Not used by the trait
/// surface — `screen_match` builds its own regions — but handy for the
/// headless/scheduler "capture everything" case.
#[cfg(windows)]
pub fn virtual_screen_capture_rect() -> Rect {
    virtual_screen_rect()
}
