// Platform-neutral helpers for the Windows GDI screen-capture path
// (`windows/screen.rs`). Kept free of Win32 types and compiled on every
// OS (`backends/mod.rs`) so the byte/rect math is unit-testable
// off-Windows.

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

/// Hard ceiling on a single capture, in pixels (2^28 ≈ 268 Mpx). The
/// C# `new Bitmap(w, h)` + `new byte[]` buffers throw
/// `OutOfMemoryException` on absurd regions — surfaced as a command
/// error — while Rust allocation failure is an uncatchable abort, so
/// oversized rects must be rejected BEFORE any buffer is sized. ~800
/// MiB of RGB24 (plus the DIB working buffer) is far beyond any real
/// monitor union while still allowing every plausible multi-monitor
/// capture.
pub const MAX_CAPTURE_PIXELS: i64 = 1 << 28;

/// Pre-allocation validity check for a capture/search rect: well-formed
/// (positive width AND height — an inverted rect must yield NO capture,
/// like xplat `WindowsBackend.CaptureRegion`'s `w <= 0 || h <= 0` null)
/// and within [`MAX_CAPTURE_PIXELS`]. Call BEFORE `normalize_rect`,
/// which would silently resurrect an inverted rect into a real capture.
pub fn capture_rect_within_limits(rect: Rect) -> bool {
    rect.width() > 0
        && rect.height() > 0
        && i64::from(rect.width()) * i64::from(rect.height()) <= MAX_CAPTURE_PIXELS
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
#[allow(dead_code)]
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

/// Port of `Extensions.SwitchColorFormatBGRRGB` (Extensions.cs:31-34):
/// swaps the outer bytes of a `COLORREF`-style value
/// (`0x00BBGGRR` -> `0x00RRGGBB`). The C# `uint` arithmetic wraps; the
/// operands here can never exceed `u32` (`num <= 0xFFFF`,
/// `num * 65537 <= 0xFFFFFFFF`), so plain ops match exactly.
///
/// IMPORTANT: the reference applies this to `GetPixel`'s raw return
/// *unchecked* — `CLR_INVALID` (`0xFFFFFFFF`) swaps to `0x00FF00FF`,
/// which is what `IF PIXEL COLOR EQUALS` compares against for
/// off-screen/invalid reads (IfPixelColorCommand.cs:47).
pub fn switch_color_format_bgr_rgb(color: u32) -> u32 {
    let num = (color & 0xFF) ^ (color / 65536);
    color ^ num.wrapping_mul(65537)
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
    fn switch_color_format_bgr_rgb_swaps_outer_bytes() {
        // COLORREF 0x00BBGGRR -> 0x00RRGGBB.
        assert_eq!(switch_color_format_bgr_rgb(0x00112233), 0x00332211);
        assert_eq!(switch_color_format_bgr_rgb(0x00FFFFFF), 0x00FFFFFF);
        assert_eq!(switch_color_format_bgr_rgb(0x00000000), 0x00000000);
    }

    #[test]
    fn switch_color_format_bgr_rgb_clr_invalid_is_00ff00ff() {
        // GetPixel's failure sentinel flows through unchecked in the
        // reference (WinApi.GetPixelUintColor -> SwitchColorFormatBGRRGB):
        // 0xFFFFFFFF -> 0x00FF00FF, the value IF PIXEL COLOR EQUALS
        // compares against for off-screen reads.
        assert_eq!(switch_color_format_bgr_rgb(0xFFFF_FFFF), 0x00FF_00FF);
    }

    #[test]
    fn capture_rect_rejects_inverted_and_oversized() {
        // Well-formed rect passes.
        assert!(capture_rect_within_limits(Rect::new(10, 20, 50, 60)));
        // Inverted edges -> NO capture (xplat CaptureRegion null), even
        // though normalize_rect would happily swap them.
        assert!(!capture_rect_within_limits(Rect::new(50, 60, 10, 20)));
        assert!(!capture_rect_within_limits(Rect::new(10, 20, 50, 10)));
        // Zero-area edges -> NO capture.
        assert!(!capture_rect_within_limits(Rect::new(10, 20, 10, 60)));
        assert!(!capture_rect_within_limits(Rect::new(10, 20, 50, 20)));
        // A crafted `.mcr` region like `0;0;100000;100000` requests
        // 1e10 px — far over the cap (and would overflow i32 pixel math).
        assert!(!capture_rect_within_limits(Rect::new(0, 0, 100000, 100000)));
        // Exactly at the cap passes; one row over does not.
        let side = 16384; // 2^14 -> 2^28 px == MAX_CAPTURE_PIXELS
        assert!(capture_rect_within_limits(Rect::new(0, 0, side, side)));
        assert!(!capture_rect_within_limits(Rect::new(0, 0, side + 1, side)));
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
        // Rect straddling the screen's left edge clamps to the origin
        // rather than being rejected.
        assert_eq!(
            clamp_rect_to_screen(Rect::new(-2000, 0, -1900, 10), screen),
            Some(Rect::new(-1920, 0, -1900, 10))
        );
    }
}
