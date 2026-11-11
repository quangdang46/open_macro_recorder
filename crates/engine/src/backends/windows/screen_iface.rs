// Platform-neutral helpers for the Windows GDI screen-capture path
// (`screen.rs`). Kept free of Win32 types so the byte/rect math can be
// unit-tested on any host OS.
//
// wired by parent: add `pub mod screen_iface;` next to `pub mod screen;`
// inside `backends/windows` (no `#[cfg(windows)]` needed on this file —
// it is pure Rust). NOTE: `//!` cannot be used here because the file is
// pulled in via `include!` inside an inline `mod`, where inner doc
// comments are rejected (E0753).

use crate::primitives::Rect;

/// Row stride (bytes) of a packed 24bpp DIB, padded to a 4-byte boundary —
/// `((width * 3) + 3) & !3`, exactly like the C# `CaptureRegion` buffer.
pub fn bgr24_stride(width: i32) -> i32 {
    (width * 3 + 3) & !3
}

/// Convert a padded bottom-up-or-top-down 24bpp **BGR** DIB payload (as
/// returned by `GetDIBits` with `biBitCount = 24`) into packed row-major
/// **RGB** bytes (`R,G,B` per pixel, `width * height * 3` bytes, no padding).
///
/// This is the pure half of `WindowsBackend.CaptureRegion`: GDI hands back
/// BGR-ordered, 4-byte-aligned rows; the engine's `ScreenCaptureRgb24`
/// contract is unpadded RGB.
///
/// `bgr` must contain at least `stride * height` bytes where
/// `stride = bgr24_stride(width)`. Pixels are read row by row in buffer
/// order — callers pass rows already in top-down order (the Windows path
/// requests a negative `biHeight` from `GetDIBits` for that).
pub fn bgr24_dib_to_rgb24(bgr: &[u8], width: i32, height: i32) -> Option<Vec<u8>> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    let stride = bgr24_stride(width) as usize;
    if bgr.len() < stride * h {
        return None;
    }
    let mut rgb = Vec::with_capacity(w * h * 3);
    for row in 0..h {
        let src = &bgr[row * stride..row * stride + w * 3];
        for px in src.chunks_exact(3) {
            // BGR -> RGB
            rgb.push(px[2]);
            rgb.push(px[1]);
            rgb.push(px[0]);
        }
    }
    Some(rgb)
}

/// Normalise a capture/search rect so `left <= right` and `top <= bottom`.
/// The original never needed this (its rects are always well-formed), but
/// multi-monitor negative origins make hand-built rects easy to flip; the
/// Windows path uses this before sizing the GDI bitmap so a swapped rect
/// cannot underflow `width()`/`height()` into a huge allocation.
pub fn normalize_rect(rect: Rect) -> Rect {
    Rect::new(
        rect.left.min(rect.right),
        rect.top.min(rect.bottom),
        rect.left.max(rect.right),
        rect.top.max(rect.bottom),
    )
}

/// Clamp `rect` into the virtual-screen bounds `(vx, vy, vw, vh)` — the
/// `SM_X/Y/CX/CYVIRTUALSCREEN` quad — used so callers can pass raw window or
/// cursor-derived rects without worrying about off-screen edges. Unlike the
/// C# (which relies on `BitBlt` clipping), an empty intersection returns
/// `None` here so the caller skips the capture entirely.
pub fn clamp_rect_to_screen(rect: Rect, screen: Rect) -> Option<Rect> {
    let r = Rect::new(
        rect.left.max(screen.left),
        rect.top.max(screen.top),
        rect.right.min(screen.right),
        rect.bottom.min(screen.bottom),
    );
    if r.width() > 0 && r.height() > 0 {
        Some(r)
    } else {
        None
    }
}

/// `0xRRGGBB` -> packed `R,G,B` triplet helper for tests/assertions.
#[cfg(test)]
pub fn rgb_triplet(color: u32) -> [u8; 3] {
    [
        ((color >> 16) & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        (color & 0xFF) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stride_pads_to_4_bytes() {
        // width 1 -> 3 bytes padded to 4; width 2 -> 6 padded to 8;
        // width 3 -> 9 padded to 12; width 4 -> 12 already aligned.
        assert_eq!(bgr24_stride(1), 4);
        assert_eq!(bgr24_stride(2), 8);
        assert_eq!(bgr24_stride(3), 12);
        assert_eq!(bgr24_stride(4), 12);
    }

    #[test]
    fn bgr_to_rgb_swaps_outer_channels_and_drops_padding() {
        // 2x1 image: two BGR pixels + 2 bytes row padding.
        // pixel0 BGR = (10, 20, 30) -> RGB (30, 20, 10)
        // pixel1 BGR = (40, 50, 60) -> RGB (60, 50, 40)
        let bgr = [10u8, 20, 30, 40, 50, 60, 0, 0];
        let rgb = bgr24_dib_to_rgb24(&bgr, 2, 1).unwrap();
        assert_eq!(rgb, vec![30, 20, 10, 60, 50, 40]);
    }

    #[test]
    fn bgr_to_rgb_multi_row_uses_stride() {
        // 1x2 image: stride 4, each row one BGR pixel + 1 pad byte.
        let bgr = [1u8, 2, 3, 0xFF, 4, 5, 6, 0xFF];
        let rgb = bgr24_dib_to_rgb24(&bgr, 1, 2).unwrap();
        assert_eq!(rgb, vec![3, 2, 1, 6, 5, 4]);
    }

    #[test]
    fn bgr_to_rgb_rejects_short_buffer_and_bad_dims() {
        assert!(bgr24_dib_to_rgb24(&[0; 3], 1, 1).is_none()); // needs 4
        assert!(bgr24_dib_to_rgb24(&[0; 8], 0, 1).is_none());
        assert!(bgr24_dib_to_rgb24(&[0; 8], 1, -1).is_none());
    }

    #[test]
    fn normalize_rect_swaps_flipped_edges() {
        assert_eq!(
            normalize_rect(Rect::new(50, 60, 10, 20)),
            Rect::new(10, 20, 50, 60)
        );
        assert_eq!(
            normalize_rect(Rect::new(-10, -5, 30, 40)),
            Rect::new(-10, -5, 30, 40) // negative origins preserved
        );
    }

    #[test]
    fn clamp_rect_to_screen_handles_negative_origin_monitors() {
        // Virtual screen covering a left-side secondary monitor: origin
        // (-1920, 0), size 2560x1080 -> right edge 640.
        let screen = Rect::new(-1920, 0, 640, 1080);
        // Rect fully inside the secondary monitor.
        assert_eq!(
            clamp_rect_to_screen(Rect::new(-100, 10, 50, 60), screen),
            Some(Rect::new(-100, 10, 50, 60))
        );
        // Rect straddling the primary/secondary boundary at x=0.
        assert_eq!(
            clamp_rect_to_screen(Rect::new(-50, 0, 100, 100), screen),
            Some(Rect::new(-50, 0, 100, 100))
        );
        // Rect fully off-screen -> None (skip capture).
        assert_eq!(
            clamp_rect_to_screen(Rect::new(1000, 0, 1100, 50), screen),
            None
        );
        // Rect inverted after clamping -> None.
        assert_eq!(
            clamp_rect_to_screen(Rect::new(-2000, 0, -1900, 10), screen),
            Some(Rect::new(-1920, 0, -1900, 10))
        );
    }
}
