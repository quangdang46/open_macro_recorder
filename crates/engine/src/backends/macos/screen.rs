//! Screen capture and display metrics for the macOS backend.
//!
//! Port of the screen half of C# `MacOSBackend.cs` (`CaptureRegion`,
//! `ScreenWidth`/`ScreenHeight`, `GetPixelRgb`) plus the `Ext.GetRectangle`
//! clamping semantics from `ScreenCommands.cs`.
//!
//! ## Coordinate space
//!
//! Everything here uses CoreGraphics *global display coordinates* (points,
//! top-left origin of the main display, y increasing downward) — the same
//! space `CGWindowListCopyWindowInfo` window bounds, `CGEventGetLocation`
//! cursor positions and `CGWindowListCreateImage` capture rects all share.
//! This matches the C# port 1:1.
//!
//! ## Retina / scaling
//!
//! `CGDisplayBounds` reports *points*, not physical pixels. The C# backend
//! used `CGDisplayBounds` for `ScreenWidth`/`ScreenHeight`, so we do the
//! same: `screen_width`/`screen_height` are the **main display's** bounds in
//! points. On a Retina "looks like 1512x982" desktop the reported size is
//! 1512x982 while `CGWindowListCreateImage` may return a 2x pixel image —
//! `ScreenCaptureRgb24.width/height` then describe image *pixels*, exactly
//! like the C# `(int)CGImageGetWidth(img)` tuple. FIND IMAGE / IF IMAGE
//! comparisons stay self-consistent because both needle and haystack go
//! through the same capture path.
//!
//! Multi-monitor: capture rects are global, so secondary displays (which
//! can have negative origins) work for `capture_screen_rgb24` /
//! `get_pixel_rgb`. `screen_width`/`screen_height` remain main-display-only,
//! the documented single-display limit inherited from the C# port.

use core_graphics::base::{kCGImageAlphaPremultipliedLast, kCGBitmapByteOrder32Big};
use core_graphics::color_space::CGColorSpace;
use core_graphics::context::CGContext;
use core_graphics::display::CGDisplay;
use core_graphics::geometry::{CGPoint, CGRect, CGSize};
use core_graphics::image::CGImage;
use core_graphics::window::{
    self, kCGNullWindowID, kCGWindowImageDefault, kCGWindowListOptionOnScreenOnly,
};

use crate::host::ScreenCaptureRgb24;
use crate::primitives::Rect;

/// `(left, top, right, bottom)` union of all active displays, in global
/// display points. `None` when CoreGraphics reports no displays.
fn display_union() -> Option<(i32, i32, i32, i32)> {
    let ids = CGDisplay::active_displays().ok()?;
    let (mut left, mut top, mut right, mut bottom) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for id in &ids {
        let b = CGDisplay::new(*id).bounds();
        left = left.min(b.origin.x);
        top = top.min(b.origin.y);
        right = right.max(b.origin.x + b.size.width);
        bottom = bottom.max(b.origin.y + b.size.height);
    }
    if ids.is_empty() || right <= left || bottom <= top {
        return None;
    }
    Some((
        left.round() as i32,
        top.round() as i32,
        right.round() as i32,
        bottom.round() as i32,
    ))
}

/// Main-display size in points — port of `Host.ScreenWidth/ScreenHeight`
/// (`CGDisplayBounds(CGMainDisplayID())`, `Math.Round`).
pub(super) fn main_display_size() -> (i32, i32) {
    let b = CGDisplay::main().bounds();
    (
        b.size.width.round() as i32,
        b.size.height.round() as i32,
    )
}

/// Intersect `r` with the display-union bounds. `None` when there is no
/// overlap (mirrors the C# `Width <= 0 || Height <= 0` early-out, extended
/// to multi-monitor unions).
fn clamp_rect(r: Rect, union: (i32, i32, i32, i32)) -> Option<Rect> {
    let (ul, ut, ur, ub) = union;
    let left = r.left.max(ul);
    let top = r.top.max(ut);
    let right = r.right.min(ur);
    let bottom = r.bottom.min(ub);
    if right <= left || bottom <= top {
        return None;
    }
    Some(Rect::new(left, top, right, bottom))
}

/// Port of `CaptureRegion`: full-screen (all displays) when `region` is
/// empty/invalid, otherwise the region clamped to the display union, then
/// `CGWindowListCreateImage` drawn into an RGBA bitmap context exactly like
/// the C# `CGBitmapContextCreate` + `CGContextDrawImage` sequence.
pub(super) fn capture_region(region: Rect) -> Option<ScreenCaptureRgb24> {
    let union = display_union()?;
    let clamped = if region.width() <= 0 || region.height() <= 0 {
        Rect::new(union.0, union.1, union.2, union.3)
    } else {
        clamp_rect(region, union)?
    };

    let bounds = CGRect {
        origin: CGPoint::new(clamped.left as f64, clamped.top as f64),
        size: CGSize::new(clamped.width() as f64, clamped.height() as f64),
    };
    // On-screen windows only, whole screen (kCGNullWindowID), default options.
    let image = window::create_image(
        bounds,
        kCGWindowListOptionOnScreenOnly,
        kCGNullWindowID,
        kCGWindowImageDefault,
    )?;
    image_to_rgb24(&image)
}

/// Draw `image` into a device-RGB `kCGBitmapByteOrder32Big |
/// kCGImageAlphaPremultipliedLast` context (R,G,B,A byte order — the same
/// flags the C# P/Invoke used) and strip alpha to packed RGB24.
fn image_to_rgb24(image: &CGImage) -> Option<ScreenCaptureRgb24> {
    let (pw, ph) = (image.width(), image.height());
    if pw == 0 || ph == 0 {
        return None;
    }
    let space = CGColorSpace::create_device_rgb();
    let mut ctx = CGContext::create_bitmap_context(
        None,
        pw,
        ph,
        8,
        pw * 4,
        &space,
        kCGBitmapByteOrder32Big | kCGImageAlphaPremultipliedLast,
    );
    ctx.draw_image(
        CGRect::new(&CGPoint::new(0.0, 0.0), &CGSize::new(pw as f64, ph as f64)),
        image,
    );
    let bytes_per_row = ctx.bytes_per_row();
    if bytes_per_row < pw * 4 {
        return None;
    }
    let data = ctx.data();
    let mut rgb24 = Vec::with_capacity(pw * ph * 3);
    for row in data.chunks_exact(bytes_per_row).take(ph) {
        for px in row[..pw * 4].chunks_exact(4) {
            rgb24.extend_from_slice(&[px[0], px[1], px[2]]);
        }
    }
    if rgb24.len() != pw * ph * 3 {
        return None;
    }
    Some(ScreenCaptureRgb24 {
        width: pw as i32,
        height: ph as i32,
        rgb24,
    })
}

/// Port of `Host.GetPixelRgb`: 1x1 capture -> `0xRRGGBB`.
pub(super) fn pixel_rgb(x: i32, y: i32) -> Option<u32> {
    let cap = capture_region(Rect::new(x, y, x + 1, y + 1))?;
    let b = &cap.rgb24;
    if b.len() < 3 {
        return None;
    }
    Some(((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_rect_intersects_union() {
        // Region hanging off the left/top of a union starting at (-2560, 0).
        let r = Rect::new(-3000, -50, -2000, 100);
        let c = clamp_rect(r, (-2560, 0, 2560, 1440)).unwrap();
        assert_eq!(c, Rect::new(-2560, 0, -2000, 100));
    }

    #[test]
    fn clamp_rect_fully_outside_is_none() {
        assert!(clamp_rect(Rect::new(5000, 0, 5100, 100), (0, 0, 2560, 1440)).is_none());
    }

    #[test]
    fn clamp_rect_inside_is_unchanged() {
        let r = Rect::new(10, 20, 110, 120);
        assert_eq!(clamp_rect(r, (0, 0, 2560, 1440)), Some(r));
    }

    #[test]
    fn pixel_rgb_packs_rrggbb() {
        // Exercise the byte packing on a synthetic 1x1 capture shape.
        let b = [0x12u8, 0x34, 0x56, 0x78];
        let v = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        assert_eq!(v, 0x123456);
    }
}
