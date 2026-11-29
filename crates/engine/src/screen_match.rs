//! Port of the screen/image helpers in C# `ScreenCommands.cs`:
//! `ScreenCapture.CaptureWithCursorPark`, `FindPixelCommand.GetPixelColor` /
//! `FindPixel`, and `FindImageCommand.DecodeToRgb24` / `GetBitmapAsBase64` /
//! `SearchBitmap` plus the cursor-to-match formula shared by FIND IMAGE and
//! IF IMAGE. All coordinates are global screen pixels, top-left origin.

use base64::{
    alphabet,
    engine::general_purpose::STANDARD as BASE64,
    engine::{
        general_purpose::{GeneralPurpose, GeneralPurposeConfig},
        Engine as _,
    },
};
use image::{DynamicImage, ImageFormat};

use crate::command::pause_execution;
use crate::host::{PlatformHost, ScreenCaptureRgb24};
use crate::primitives::Rect;

/// Packed 24bpp RGB image: 3 bytes per pixel R,G,B, row-major, top-down —
/// the same layout as `ScreenCaptureRgb24`/`DecodeToRgb24` in the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb24Image {
    pub width: i32,
    pub height: i32,
    pub rgb24: Vec<u8>,
}

/// Anything `search_bitmap` can scan — implemented for both the decoded
/// needle/haystack type and the host's capture type.
pub trait Rgb24Data {
    fn width(&self) -> i32;
    fn height(&self) -> i32;
    fn rgb24(&self) -> &[u8];
}

impl Rgb24Data for Rgb24Image {
    fn width(&self) -> i32 {
        self.width
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn rgb24(&self) -> &[u8] {
        &self.rgb24
    }
}

impl Rgb24Data for ScreenCaptureRgb24 {
    fn width(&self) -> i32 {
        self.width
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn rgb24(&self) -> &[u8] {
        &self.rgb24
    }
}

impl From<&ScreenCaptureRgb24> for Rgb24Image {
    fn from(cap: &ScreenCaptureRgb24) -> Self {
        Self {
            width: cap.width,
            height: cap.height,
            rgb24: cap.rgb24.clone(),
        }
    }
}

/// Port of `FindImageCommand.DecodeToRgb24`: decode BMP/PNG/etc. bytes to
/// packed RGB24 (alpha dropped, like the original's Rgba32 -> R,G,B reads).
/// Returns `None` on empty input or decode failure.
pub fn decode_to_rgb24(encoded: &[u8]) -> Option<Rgb24Image> {
    if encoded.is_empty() {
        return None;
    }
    let img = image::load_from_memory(encoded).ok()?;
    let rgb = img.to_rgb8();
    let (width, height) = (rgb.width() as i32, rgb.height() as i32);
    Some(Rgb24Image {
        width,
        height,
        rgb24: rgb.into_raw(),
    })
}

/// Port of `FindImageCommand.GetBitmapAsBase64`: re-encode the image as a
/// canonical BMP (System.Drawing.Bitmap.SaveAsBmp equivalent) and base64 it.
/// On decode/encode failure falls back to base64 of the raw input, like the
/// C# `catch`.
pub fn get_bitmap_as_base64(bmp: &[u8]) -> String {
    if bmp.is_empty() {
        return String::new();
    }
    let encoded = image::load_from_memory(bmp)
        .ok()
        .and_then(|img: DynamicImage| {
            // The reference's ImageSharp `SaveAsBmp` writes a 24bpp BMP:
            // alpha is dropped and indexed palettes expand to true
            // colors. Re-encode via RGB8 so `image`'s 32bpp BITMAPV4
            // output for Rgba8 payloads can't leak through and any
            // indexed BMP's palette-applied colors survive verbatim.
            let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
            let mut buf = std::io::Cursor::new(Vec::new());
            rgb.write_to(&mut buf, ImageFormat::Bmp).ok()?;
            Some(buf.into_inner())
        })
        .unwrap_or_else(|| bmp.to_vec());
    BASE64.encode(encoded)
}

/// Decode a base64 image payload (the on-disk FIND IMAGE / IF IMAGE format)
/// straight to RGB24. `None` on bad base64 or undecodable bytes.
pub fn decode_base64_image(base64_image: &str) -> Option<Rgb24Image> {
    let bytes = decode_base64_payload(base64_image)?;
    decode_to_rgb24(&bytes)
}

/// `.NET Convert.FromBase64String` silently ignores non-canonical
/// trailing bits in the final quantum (forgiving-base64 style), while
/// the strict `STANDARD` engine rejects them with
/// `InvalidLastSymbol`. Decode with this engine so foreign/crafted
/// .mcr payloads that the original accepts don't fail the whole parse.
const DOTNET_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

/// `Convert.FromBase64String` semantics for the FIND IMAGE / IF IMAGE
/// payload: it ignores exactly `' '`, `'\t'`, `'\r'`, `'\n'` — NOT the
/// other C0 controls (`\x0b`, `\x0c`, NUL … make the original throw
/// `FormatException`). Strip only those four before the strict decode.
/// `None` on bad base64 (the C# ctor's catch stores null).
pub(crate) fn decode_base64_payload(base64_image: &str) -> Option<Vec<u8>> {
    let cleaned: String = base64_image
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .collect();
    DOTNET_BASE64.decode(cleaned).ok()
}

/// Port of `FindPixelCommand.GetPixelColor`: 0xRRGGBB of one pixel via
/// `get_pixel_rgb`, falling back to a 1x1 capture when unsupported.
pub fn get_pixel_color(x: i32, y: i32, host: &dyn PlatformHost) -> Option<u32> {
    if let Some(c) = host.get_pixel_rgb(x, y) {
        return Some(c);
    }
    // `x + 1`/`y + 1` would overflow-panic in debug builds on i32::MAX
    // coords from crafted .mcr files — wrap like the C# unchecked math.
    let cap = host.capture_screen_rgb24(Rect::new(x, y, x.wrapping_add(1), y.wrapping_add(1)))?;
    let b = cap.rgb24;
    if b.len() < 3 {
        return None;
    }
    Some(((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32)
}

/// Port of `FindPixelCommand.FindPixel`: scan row-major for the first pixel
/// exactly equal to `color` (0xRRGGBB) and return absolute screen coords.
/// Region: foreground-window rect when `foreground_window_only`, else the
/// explicit `search_rect` when `search_in_rect`, else the whole screen
/// (clamped to `screen_width`/`screen_height`).
pub fn find_pixel(
    color: u32,
    foreground_window_only: bool,
    search_in_rect: bool,
    search_rect: Rect,
    host: &dyn PlatformHost,
) -> Option<(i32, i32)> {
    let w = host.screen_width();
    let h = host.screen_height();
    if w <= 0 || h <= 0 {
        return None;
    }

    // Inclusive edge semantics exactly like the C# (x1/y1 are the last
    // scanned pixel; the capture rect is x1+1/y1+1).
    let (mut x0, mut y0, mut x1, mut y1) = if foreground_window_only {
        // C# `if (!fg.HasValue) return null` — no foreground window means
        // the command never matches (the original's unchecked
        // `GetWindowRect` scanned pixel (0,0) instead; the reference fixed it).
        let fg = host.get_foreground_window_rect()?;
        (fg.left, fg.top, fg.right, fg.bottom)
    } else if search_in_rect {
        (
            search_rect.left,
            search_rect.top,
            search_rect.right,
            search_rect.bottom,
        )
    } else {
        (0, 0, w - 1, h - 1)
    };

    x0 = x0.max(0);
    y0 = y0.max(0);
    x1 = x1.min(w - 1);
    y1 = y1.min(h - 1);
    if x1 < x0 || y1 < y0 {
        return None;
    }

    let cap = host.capture_screen_rgb24(Rect::new(x0, y0, x1 + 1, y1 + 1))?;
    let (cw, ch, rgb) = (cap.width, cap.height, cap.rgb24);
    // i128 math: crafted regions can carry absurd capture dims where the
    // i32 `cw * ch * 3` would overflow-panic in debug builds (the C#
    // unchecked int wraps; either way the length check fails safely).
    if (rgb.len() as i128) < cw as i128 * ch as i128 * 3 {
        return None;
    }

    for y in 0..ch {
        for x in 0..cw {
            let i = ((y as i64 * cw as i64 + x as i64) * 3) as usize;
            let c = ((rgb[i] as u32) << 16) | ((rgb[i + 1] as u32) << 8) | rgb[i + 2] as u32;
            if c == color {
                return Some((x0 + x, y0 + y));
            }
        }
    }
    None
}

/// Port of `FindImageCommand.SearchBitmap`: naive template match scanning
/// top-left to bottom-right. Per-channel tolerance is `1 + similarity`
/// (similarity 0-100 -> tol 1-101). Returns the match rect in haystack
/// coordinates (top-left origin), `None` when there is no match or the
/// needle is larger than the haystack.
pub fn search_bitmap(
    needle: &impl Rgb24Data,
    haystack: &impl Rgb24Data,
    similarity: i32,
    playback: Option<&dyn crate::host::PlaybackHost>,
) -> Option<Rect> {
    let (sw, sh) = (needle.width(), needle.height());
    let (bw, bh) = (haystack.width(), haystack.height());
    if sw <= 0 || sh <= 0 || sw > bw || sh > bh {
        return None;
    }
    let (small, big) = (needle.rgb24(), haystack.rgb24());
    // i128 length checks — same reason as `find_pixel`: unclamped parsed
    // dims must not overflow-panic before the comparison can fail.
    if (small.len() as i128) < sw as i128 * sh as i128 * 3
        || (big.len() as i128) < bw as i128 * bh as i128 * 3
    {
        return None;
    }
    // C# `1 + similarity` is unchecked int arithmetic — wraps on
    // i32::MAX exactly like `wrapping_add` (debug builds must not panic).
    let tol = similarity.wrapping_add(1);
    let (sw_u, bw_u) = (sw as usize, bw as usize);

    for y in 0..=(bh - sh) {
        // C# `FindImageCommand.SearchBitmap` checks `playbackForm.IsStopped`
        // once per screen row and breaks — a huge scan stays abortable.
        if playback.is_some_and(|p| p.is_stopped()) {
            return None;
        }
        for x in 0..=(bw - sw) {
            let mut match_found = true;
            'rows: for j in 0..sh as usize {
                let s_base = j * sw_u * 3;
                let b_base = ((y as usize + j) * bw_u + x as usize) * 3;
                for i in (0..sw_u * 3).step_by(3) {
                    let dr = (small[s_base + i] as i32 - big[b_base + i] as i32).abs();
                    let dg = (small[s_base + i + 1] as i32 - big[b_base + i + 1] as i32).abs();
                    let db = (small[s_base + i + 2] as i32 - big[b_base + i + 2] as i32).abs();
                    if dr > tol || dg > tol || db > tol {
                        match_found = false;
                        break 'rows;
                    }
                }
            }
            if match_found {
                return Some(Rect::new(x, y, x + sw, y + sh));
            }
        }
    }
    None
}

/// Port of `ScreenCapture.CaptureWithCursorPark`: when the cursor is inside
/// `region` it is parked out of the way (left edge -100, or right edge +100
/// when that would go off-screen; vertically it stays at `region.top` unless
/// that is off-screen, then `region.bottom / 2`), the engine pauses 200ms,
/// the region is captured, and the cursor is ALWAYS restored afterwards —
/// even when it was never parked, matching the C# `finally`.
///
/// `region` uses EXCLUSIVE right/bottom bounds (`Rect::new(l, t, l+w, t+h)`),
/// identical to the C# `Rectangle`'s `Right = X + Width` / `Bottom = Y +
/// Height`. The C# park test `IsPointWihtinRect` is `pt <= rect.Right`, so
/// the one-past-edge pixel (cursor exactly at `region.right`/`region.bottom`)
/// DOES park — `Rect::contains`' inclusive edges reproduce that exactly, and
/// the park fallbacks `region.right + 100` / `region.bottom / 2` line up with
/// C# `rectangle.Right + 100` / `rectangle.Bottom / 2` with no ±1.
pub fn capture_with_cursor_park(
    region: Rect,
    host: &dyn PlatformHost,
) -> Option<ScreenCaptureRgb24> {
    let cursor = host.get_cursor_pos();
    let parked = cursor.is_some_and(|(cx, cy)| region.contains(cx, cy));
    if parked {
        // wrapping like the C# unchecked int math — an unclamped parsed
        // region can carry i32::MIN/huge edges that would overflow-panic
        // in debug builds.
        let mut nx = region.left.wrapping_sub(100);
        let mut ny = region.top;
        if nx < 0 {
            nx = region.right.wrapping_add(100);
        }
        if ny < 0 {
            ny = region.bottom / 2;
        }
        host.set_cursor_pos(nx, ny);
        pause_execution(200, 0, None);
    }
    // C# wraps only the capture in `try`/`finally`: a panic inside
    // `capture_screen_rgb24` must still restore the cursor (the
    // `finally`), then propagate — `resume_unwind` keeps the panic
    // payload intact so the engine's `catch_unwind` sees it unchanged.
    let cap = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        host.capture_screen_rgb24(region)
    }));
    // Original restores unconditionally after the capture. The restore
    // itself is best-effort: a panicking host `set_cursor_pos` must not
    // mask the capture result or the capture panic about to be resumed.
    // Deliberate divergence: when `get_cursor_pos` fails we skip the
    // restore — the C# `Cursor.Position` round-trip can't express that
    // failure and its unconditional `SetCursorPos` would warp the cursor
    // to (0,0); the path is effectively unreachable.
    if let Some((cx, cy)) = cursor {
        let _ =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host.set_cursor_pos(cx, cy)));
    }
    match cap {
        Ok(c) => c,
        Err(p) => std::panic::resume_unwind(p),
    }
}

/// Port of the UNCLAMPED region `FindImageCommand.ProcessCommand`
/// builds: the foreground-window rect (`Right`/`Bottom` inclusive edges
/// widened by +1 exactly like the C# `Width = Right - Left + 1`), else
/// `SearchRegion` or the full primary screen. `None` mirrors the ONLY
/// C# early `return null`: no foreground window. Right/bottom are
/// exclusive bounds matching `Rect.Width`/`Height`.
///
/// The original NEVER clamps this rect — `GetScreenshotFromRect` hands
/// it straight to `Graphics.CopyFromScreen`, which operates in
/// virtual-screen coordinates (negative origins and secondary monitors
/// included), and the bitmap search runs over the whole capture.
/// FIND IMAGE therefore uses this raw rect end-to-end; the
/// [`clamp_image_search_region`] helper below is retained only for its
/// unit tests (it models the FIND PIXEL primary-screen clamp, which the
/// original DOES apply — `FindPixelCommand.FindPixel`).
pub fn image_search_region_raw(
    foreground_window_only: bool,
    search_region: Option<Rect>,
    host: &dyn PlatformHost,
) -> Option<Rect> {
    if foreground_window_only {
        // C# `if (!fg.HasValue) return null` — no foreground window means
        // the command no-ops before any capture.
        let r = host.get_foreground_window_rect()?;
        // wrapping like the C# unchecked `+1` — a host returning i32::MAX
        // edges wraps identically instead of debug-panicking.
        Some(Rect::new(
            r.left,
            r.top,
            r.right.wrapping_add(1),
            r.bottom.wrapping_add(1),
        ))
    } else {
        Some(
            search_region
                .unwrap_or_else(|| Rect::new(0, 0, host.screen_width(), host.screen_height())),
        )
    }
}

/// `[0, screen]` clamp on all four edges — the FIND PIXEL semantics
/// (`FindPixelCommand.FindPixel`'s `Math.Max(0, …)`/`Math.Min(…,
/// ScreenWidth/Height)`), NOT the image path: the reference
/// `FindImageCommand`/`IfImageCommand` never clamp (audit w8-multimonitor
/// F1). `None` when nothing of `region` remains on-screen.
pub fn clamp_image_search_region(region: Rect, host: &dyn PlatformHost) -> Option<Rect> {
    let left = region.left.max(0);
    let top = region.top.max(0);
    let right = region.right.min(host.screen_width());
    let bottom = region.bottom.min(host.screen_height());
    if right <= left || bottom <= top {
        return None;
    }
    Some(Rect::new(left, top, right, bottom))
}

/// Port of the `FindImageCommand.ProcessCommand` region selection:
/// foreground-window rect, else `SearchRegion` or the full primary
/// screen — then CLAMPED to `[0, screen]`. This is NOT what FIND IMAGE
/// does anymore (the reference leaves the image region unclamped — see
/// [`image_search_region_raw`]); kept for API compatibility and its
/// unit tests. `None` mirrors a C# early `return null`: no foreground
/// window, or a region that clamps to empty. Right/bottom are exclusive
/// bounds matching `Rect.Width`/`Height`.
pub fn image_search_region(
    foreground_window_only: bool,
    search_region: Option<Rect>,
    host: &dyn PlatformHost,
) -> Option<Rect> {
    let region = image_search_region_raw(foreground_window_only, search_region, host)?;
    clamp_image_search_region(region, host)
}

/// Absolute screen position for the cursor-to-match move shared by FIND
/// IMAGE and IF IMAGE (`PositionMouseToImg`): match centre plus the region
/// offset, i.e. C# `found.X + found.Width / 2 + region.Left` (and same for Y).
/// `found` is in capture/haystack coordinates.
pub fn match_center_screen_pos(found: Rect, region: Rect) -> (i32, i32) {
    // wrapping like the C# unchecked int math — `region` is unclamped
    // for IF IMAGE, so crafted .mcr edges can overflow i32 (debug panic
    // vs C# wrap; release already wraps).
    (
        found
            .left
            .wrapping_add(found.width() / 2)
            .wrapping_add(region.left),
        found
            .top
            .wrapping_add(found.height() / 2)
            .wrapping_add(region.top),
    )
}

/// Move the cursor to the centre of a `search_bitmap` hit (see
/// `match_center_screen_pos`). No-op-safe: hosts without cursor support
/// simply ignore `set_cursor_pos`.
pub fn set_cursor_to_match(found: Rect, region: Rect, host: &dyn PlatformHost) {
    let (x, y) = match_center_screen_pos(found, region);
    host.set_cursor_pos(x, y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Mock screen: a `w`x`h` RGB buffer plus cursor state and an event log
    /// so tests can assert park/capture/restore ordering.
    struct MockHost {
        width: i32,
        height: i32,
        pixels: Vec<u8>, // w*h*3
        cursor: Mutex<Option<(i32, i32)>>,
        pixel_rgb: Option<u32>,
        events: Mutex<Vec<String>>,
    }

    impl MockHost {
        fn new(width: i32, height: i32, fill: u8) -> Self {
            Self {
                width,
                height,
                pixels: vec![fill; (width * height * 3) as usize],
                cursor: Mutex::new(None),
                pixel_rgb: None,
                events: Mutex::new(Vec::new()),
            }
        }

        fn set_pixel(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8) {
            let i = ((y * self.width + x) * 3) as usize;
            self.pixels[i] = r;
            self.pixels[i + 1] = g;
            self.pixels[i + 2] = b;
        }
    }

    impl PlatformHost for MockHost {
        fn set_cursor_pos(&self, x: i32, y: i32) {
            *self.cursor.lock().unwrap() = Some((x, y));
            self.events.lock().unwrap().push(format!("cursor:{x},{y}"));
        }
        fn get_cursor_pos(&self) -> Option<(i32, i32)> {
            *self.cursor.lock().unwrap()
        }
        fn screen_width(&self) -> i32 {
            self.width
        }
        fn screen_height(&self) -> i32 {
            self.height
        }
        fn get_pixel_rgb(&self, x: i32, y: i32) -> Option<u32> {
            self.pixel_rgb.inspect(|_| {
                let _ = (x, y);
            })
        }
        fn capture_screen_rgb24(&self, rect: Rect) -> Option<ScreenCaptureRgb24> {
            self.events
                .lock()
                .unwrap()
                .push(format!("capture:{}", rect.left));
            let w = rect.width();
            let h = rect.height();
            if w <= 0
                || h <= 0
                || rect.left < 0
                || rect.top < 0
                || rect.right > self.width
                || rect.bottom > self.height
            {
                return None;
            }
            let mut rgb24 = Vec::with_capacity((w * h * 3) as usize);
            for y in rect.top..rect.bottom {
                for x in rect.left..rect.right {
                    let i = ((y * self.width + x) * 3) as usize;
                    rgb24.extend_from_slice(&self.pixels[i..i + 3]);
                }
            }
            Some(ScreenCaptureRgb24 {
                width: w,
                height: h,
                rgb24,
            })
        }
    }

    fn img(width: i32, height: i32, rgb24: Vec<u8>) -> Rgb24Image {
        Rgb24Image {
            width,
            height,
            rgb24,
        }
    }

    /// 4x4 haystack of zeros with a solid 2x2 red block at (1,2).
    fn haystack_with_block() -> Rgb24Image {
        let mut h = img(4, 4, vec![0; 4 * 4 * 3]);
        for y in 2..4 {
            for x in 1..3 {
                let i = ((y * 4 + x) * 3) as usize;
                h.rgb24[i] = 255;
                h.rgb24[i + 1] = 0;
                h.rgb24[i + 2] = 0;
            }
        }
        h
    }

    #[test]
    fn search_bitmap_exact_match() {
        let needle = img(2, 2, vec![255, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0]);
        let found = search_bitmap(&needle, &haystack_with_block(), 0, None).unwrap();
        assert_eq!(found, Rect::new(1, 2, 3, 4));
    }

    #[test]
    fn search_bitmap_tolerance_boundary() {
        // similarity 0 -> tol 1: per-channel diff of 1 still matches, 2 fails.
        let mut hay = haystack_with_block();
        // nudge one needle pixel channel by +1 inside the block region.
        let i = ((2 * 4 + 1) * 3) as usize;
        hay.rgb24[i] = 254; // was 255 -> diff 1
        let needle = img(2, 2, vec![255, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0]);
        assert!(search_bitmap(&needle, &hay, 0, None).is_some());
        hay.rgb24[i] = 253; // diff 2 > tol 1
        assert!(search_bitmap(&needle, &hay, 0, None).is_none());
        // similarity 50 -> tol 51 covers the diff.
        assert!(search_bitmap(&needle, &hay, 50, None).is_some());
    }

    #[test]
    fn search_bitmap_no_match_and_oversized_needle() {
        let needle = img(1, 1, vec![1, 2, 3]);
        assert!(search_bitmap(&needle, &haystack_with_block(), 0, None).is_none());
        let big = img(5, 5, vec![0; 5 * 5 * 3]);
        assert!(search_bitmap(&big, &haystack_with_block(), 0, None).is_none());
        let empty = img(0, 0, Vec::new());
        assert!(search_bitmap(&empty, &haystack_with_block(), 0, None).is_none());
    }

    #[test]
    fn search_bitmap_first_match_scan_order() {
        // Two identical 1x1 grey pixels: (3,0) and (0,3). Row-major scans y
        // first, so the earlier row wins -> (3,0).
        let mut h = img(4, 4, vec![0; 4 * 4 * 3]);
        for (x, y) in [(3, 0), (0, 3)] {
            let i = ((y * 4 + x) * 3) as usize;
            h.rgb24[i] = 9;
            h.rgb24[i + 1] = 9;
            h.rgb24[i + 2] = 9;
        }
        let needle = img(1, 1, vec![9, 9, 9]);
        assert_eq!(
            search_bitmap(&needle, &h, 0, None),
            Some(Rect::new(3, 0, 4, 1))
        );
    }

    #[test]
    fn find_pixel_scans_capture_row_major() {
        let mut host = MockHost::new(4, 3, 0);
        host.set_pixel(2, 1, 0x12, 0x34, 0x56);
        // 0x123456 == 0x12<<16 | 0x34<<8 | 0x56
        assert_eq!(
            find_pixel(0x123456, false, false, Rect::EMPTY, &host),
            Some((2, 1))
        );
        assert_eq!(find_pixel(0xFFFFFF, false, false, Rect::EMPTY, &host), None);
    }

    #[test]
    fn find_pixel_explicit_rect_and_screen_clamp() {
        let mut host = MockHost::new(4, 4, 0);
        host.set_pixel(3, 3, 1, 2, 3);
        // Outside the explicit rect -> not found.
        assert_eq!(
            find_pixel(0x010203, false, true, Rect::new(0, 0, 2, 2), &host),
            None
        );
        // Rect covering it, but clamped: bottom 99 -> still finds at (3,3).
        assert_eq!(
            find_pixel(0x010203, false, true, Rect::new(0, 0, 99, 99), &host),
            Some((3, 3))
        );
    }

    #[test]
    fn get_pixel_color_prefers_host_then_capture() {
        let mut host = MockHost::new(2, 2, 0);
        host.pixel_rgb = Some(0xAABBCC);
        assert_eq!(get_pixel_color(0, 0, &host), Some(0xAABBCC));
        host.pixel_rgb = None;
        host.set_pixel(1, 0, 0x10, 0x20, 0x30);
        assert_eq!(get_pixel_color(1, 0, &host), Some(0x102030));
    }

    #[test]
    fn cursor_park_moves_out_and_restores() {
        let host = MockHost::new(100, 100, 0);
        // Cursor inside region (10,10)-(50,50): parked to left-100 = -90 <0
        // -> right+100 = 150, ny = top = 10.
        *host.cursor.lock().unwrap() = Some((20, 20));
        let region = Rect::new(10, 10, 50, 50);
        let cap = capture_with_cursor_park(region, &host).unwrap();
        assert_eq!((cap.width, cap.height), (40, 40));
        let events = host.events.lock().unwrap();
        // park -> capture -> restore ordering.
        assert_eq!(events[0], "cursor:150,10");
        assert_eq!(events[1], "capture:10");
        assert_eq!(events[2], "cursor:20,20");
        assert_eq!(*host.cursor.lock().unwrap(), Some((20, 20)));
    }

    #[test]
    fn cursor_park_left_side_when_room() {
        let host = MockHost::new(300, 100, 0);
        *host.cursor.lock().unwrap() = Some((200, 30));
        let region = Rect::new(150, 10, 250, 60);
        capture_with_cursor_park(region, &host).unwrap();
        let events = host.events.lock().unwrap();
        assert_eq!(events[0], "cursor:50,10"); // left-100
        assert_eq!(events[2], "cursor:200,30");
    }

    #[test]
    fn cursor_outside_region_not_parked_but_restored() {
        let host = MockHost::new(100, 100, 0);
        *host.cursor.lock().unwrap() = Some((5, 5));
        let region = Rect::new(50, 50, 90, 90);
        capture_with_cursor_park(region, &host).unwrap();
        let events = host.events.lock().unwrap();
        // No park move: first cursor event is the restore to the same pos.
        assert_eq!(events[0], "capture:50");
        assert_eq!(events[1], "cursor:5,5");
    }

    #[test]
    fn cursor_park_far_edge_pixel_parks_like_csharp() {
        // C# `IsPointWihtinRect` is `pt.X <= rect.Right` where `Right =
        // X + Width` is the EXCLUSIVE edge — the cursor sitting exactly on
        // `region.right`/`region.bottom` still counts as inside and parks.
        // `Rect::contains` reproduces that deliberately (primitives.rs);
        // region (150,10)-(250,60) has exclusive bounds, so (250,60) is the
        // last pixel the original treats as inside.
        let host = MockHost::new(300, 100, 0);
        *host.cursor.lock().unwrap() = Some((250, 60));
        capture_with_cursor_park(Rect::new(150, 10, 250, 60), &host).unwrap();
        let events = host.events.lock().unwrap();
        // nx = left-100 = 50 >= 0 -> park at (50, top=10), capture, restore.
        assert_eq!(events[0], "cursor:50,10");
        assert_eq!(events[1], "capture:150");
        assert_eq!(events[2], "cursor:250,60");
    }

    #[test]
    fn cursor_park_one_px_past_far_edge_does_not_park() {
        // One pixel beyond the exclusive edge is outside in C# too
        // (`pt.X <= rect.Right` fails at Right+1) — no park, no 200 ms.
        let host = MockHost::new(300, 100, 0);
        *host.cursor.lock().unwrap() = Some((251, 60));
        capture_with_cursor_park(Rect::new(150, 10, 250, 60), &host).unwrap();
        let events = host.events.lock().unwrap();
        assert_eq!(events[0], "capture:150");
        // Unconditional C# `SetCursorPos(pt)` restore still runs.
        assert_eq!(events[1], "cursor:251,60");
        assert_eq!(events.len(), 2);
    }

    /// Host whose `capture_screen_rgb24` panics — mirrors the
    /// `CaptureLog` pattern in `tests/if_image_capture.rs`: the cursor is
    /// parked inside the region, the capture panics, and the parked
    /// cursor must STILL be restored (the C# `finally`) before the
    /// panic propagates via `resume_unwind`.
    struct PanicCapture {
        cursor: Mutex<Option<(i32, i32)>>,
        sets: Mutex<Vec<(i32, i32)>>,
    }

    impl PlatformHost for PanicCapture {
        fn set_cursor_pos(&self, x: i32, y: i32) {
            *self.cursor.lock().unwrap() = Some((x, y));
            self.sets.lock().unwrap().push((x, y));
        }
        fn get_cursor_pos(&self) -> Option<(i32, i32)> {
            *self.cursor.lock().unwrap()
        }
        fn screen_width(&self) -> i32 {
            100
        }
        fn screen_height(&self) -> i32 {
            100
        }
        fn capture_screen_rgb24(&self, _rect: Rect) -> Option<ScreenCaptureRgb24> {
            panic!("injected capture panic");
        }
    }

    #[test]
    fn cursor_park_restores_cursor_and_propagates_capture_panic() {
        let host = PanicCapture {
            cursor: Mutex::new(Some((20, 20))),
            sets: Mutex::new(Vec::new()),
        };
        let region = Rect::new(10, 10, 50, 50);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            capture_with_cursor_park(region, &host)
        }));
        // The capture panic must propagate out of capture_with_cursor_park.
        assert!(result.is_err(), "capture panic must propagate");
        // Cursor was parked (left-100 = -90 <0 -> right+100 = 150,
        // ny = top = 10), then restored to (20,20) despite the panic.
        assert_eq!(*host.cursor.lock().unwrap(), Some((20, 20)));
        assert_eq!(
            *host.sets.lock().unwrap(),
            vec![(150, 10), (20, 20)],
            "park then restore, in order"
        );
    }

    #[test]
    fn match_center_and_cursor_to_match() {
        // found (10,20)-(14,24) in a region at (100,200):
        // x = 10 + 4/2 + 100 = 112, y = 20 + 4/2 + 200 = 222.
        let found = Rect::new(10, 20, 14, 24);
        let region = Rect::new(100, 200, 300, 300);
        assert_eq!(match_center_screen_pos(found, region), (112, 222));

        let host = MockHost::new(400, 400, 0);
        set_cursor_to_match(found, region, &host);
        assert_eq!(*host.cursor.lock().unwrap(), Some((112, 222)));
    }

    #[test]
    fn image_search_region_clamps_and_prefers_fg() {
        struct FgHost {
            inner: MockHost,
            fg: Option<Rect>,
        }
        impl PlatformHost for FgHost {
            fn screen_width(&self) -> i32 {
                self.inner.width
            }
            fn screen_height(&self) -> i32 {
                self.inner.height
            }
            fn get_foreground_window_rect(&self) -> Option<Rect> {
                self.fg
            }
        }
        let host = FgHost {
            inner: MockHost::new(100, 80, 0),
            fg: Some(Rect::new(-5, -5, 500, 500)),
        };
        // fg rect +1 edges then clamped to the screen (reference
        // `Math.Max/Min` pass) -> the whole 100x80 screen.
        assert_eq!(
            image_search_region(true, None, &host),
            Some(Rect::new(0, 0, 100, 80))
        );
        // explicit region inside the screen -> verbatim.
        assert_eq!(
            image_search_region(false, Some(Rect::new(10, 10, 90, 70)), &host),
            Some(Rect::new(10, 10, 90, 70))
        );
        // explicit region hanging off-screen -> clamped.
        assert_eq!(
            image_search_region(false, Some(Rect::new(-20, -20, 50, 200)), &host),
            Some(Rect::new(0, 0, 50, 80))
        );
        // region fully off-screen -> None (C# `return null`).
        assert_eq!(
            image_search_region(false, Some(Rect::new(500, 500, 600, 600)), &host),
            None
        );
        // no region -> fullscreen.
        assert_eq!(
            image_search_region(false, None, &host),
            Some(Rect::new(0, 0, 100, 80))
        );
        // no foreground window -> None (C# `if (!fg.HasValue) return null`).
        let no_fg = FgHost {
            inner: MockHost::new(100, 80, 0),
            fg: None,
        };
        assert_eq!(image_search_region(true, None, &no_fg), None);
    }

    #[test]
    fn decode_to_rgb24_roundtrip_png_and_bmp() {
        // Encode a 2x1 PNG and a BMP through the image crate, decode back.
        let mut rgb = image::RgbImage::new(2, 1);
        rgb.put_pixel(0, 0, image::Rgb([10, 20, 30]));
        rgb.put_pixel(1, 0, image::Rgb([200, 100, 50]));
        for format in [ImageFormat::Png, ImageFormat::Bmp] {
            let mut buf = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(rgb.clone())
                .write_to(&mut buf, format)
                .unwrap();
            let decoded = decode_to_rgb24(&buf.into_inner()).unwrap();
            assert_eq!((decoded.width, decoded.height), (2, 1));
            assert_eq!(decoded.rgb24, vec![10, 20, 30, 200, 100, 50]);
        }
        assert!(decode_to_rgb24(b"not an image").is_none());
        assert!(decode_to_rgb24(&[]).is_none());
    }

    #[test]
    fn bitmap_base64_roundtrip() {
        let mut rgb = image::RgbImage::new(1, 1);
        rgb.put_pixel(0, 0, image::Rgb([1, 2, 3]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        let b64 = get_bitmap_as_base64(&buf.into_inner());
        // Re-encoded BMP must decode back to the same pixel.
        let decoded = decode_base64_image(&b64).unwrap();
        assert_eq!(decoded.rgb24, vec![1, 2, 3]);
        assert_eq!(get_bitmap_as_base64(&[]), "");
    }

    /// Minimal 1x1 8bpp paletted BMP (BITMAPINFOHEADER, BI_RGB, 2-entry
    /// palette: black + red, pixel index 1). Hand-built because the
    /// `image` BMP encoder only writes 24/32bpp — never indexed.
    fn paletted_bmp_1x1() -> Vec<u8> {
        let mut v = Vec::new();
        let data_offset = 14u32 + 40 + 8; // file hdr + info hdr + 2 palette entries
        let image_size = 4u32; // one row padded to a 4-byte boundary
        let file_size = data_offset + image_size;
        v.extend_from_slice(b"BM");
        v.extend_from_slice(&file_size.to_le_bytes());
        v.extend_from_slice(&[0; 4]); // reserved
        v.extend_from_slice(&data_offset.to_le_bytes());
        v.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER size
        v.extend_from_slice(&1i32.to_le_bytes()); // width
        v.extend_from_slice(&1i32.to_le_bytes()); // height (bottom-up)
        v.extend_from_slice(&1u16.to_le_bytes()); // planes
        v.extend_from_slice(&8u16.to_le_bytes()); // bpp
        v.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        v.extend_from_slice(&image_size.to_le_bytes());
        v.extend_from_slice(&0i32.to_le_bytes()); // x ppm
        v.extend_from_slice(&0i32.to_le_bytes()); // y ppm
        v.extend_from_slice(&2u32.to_le_bytes()); // colors used
        v.extend_from_slice(&0u32.to_le_bytes()); // important colors
                                                  // Palette entries are BGRA: entry 0 = black, entry 1 = red.
        v.extend_from_slice(&[0, 0, 0, 0, 0, 0, 255, 0]);
        v.extend_from_slice(&[1, 0, 0, 0]); // pixel index 1 + row padding
        v
    }

    #[test]
    fn paletted_bmp_keeps_palette_colors_through_base64() {
        let bmp = paletted_bmp_1x1();
        // Sanity: the indexed source decodes to the palette color, not a
        // grayscale ramp of the raw index byte.
        let decoded = decode_to_rgb24(&bmp).unwrap();
        assert_eq!(decoded.rgb24, vec![255, 0, 0]);

        // to_line's re-encode must preserve the palette color — a
        // grayscale re-encode would yield [1,1,1].
        let b64 = get_bitmap_as_base64(&bmp);
        let round = decode_base64_image(&b64).unwrap();
        assert_eq!(round.rgb24, vec![255, 0, 0]);
    }

    #[test]
    fn rgba_payload_reencodes_as_24bpp_bmp() {
        // PNG with alpha decodes to Rgba8; the reference's ImageSharp
        // SaveAsBmp (SupportTransparency=false) emits 24bpp, so the
        // re-encoded BMP must be BITMAPINFOHEADER/24bpp — not the 32bpp
        // BITMAPV4HEADER the `image` encoder writes for Rgba8.
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            1,
            image::Rgba([10, 20, 30, 128]),
        ));
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();

        let b64 = get_bitmap_as_base64(&buf.into_inner());
        let bytes = BASE64.decode(b64).unwrap();
        // DIB header size at offset 14, biBitCount at offset 28.
        assert_eq!(
            u32::from_le_bytes(bytes[14..18].try_into().unwrap()),
            40,
            "expected BITMAPINFOHEADER (24bpp), got V4/V5 header"
        );
        assert_eq!(u16::from_le_bytes(bytes[28..30].try_into().unwrap()), 24);
        // Alpha dropped, RGB kept.
        let rgb = decode_to_rgb24(&bytes).unwrap();
        assert_eq!(rgb.rgb24, vec![10, 20, 30, 10, 20, 30]);
    }

    #[test]
    fn base64_payload_ignores_only_ascii_whitespace() {
        // Unpadded so payload+payload stays valid base64 after the
        // whitespace is stripped.
        let payload = BASE64.encode(b"abc");
        assert!(!payload.contains('='));
        // `Convert.FromBase64String` ignores exactly these four.
        for ws in [' ', '\t', '\n', '\r'] {
            let spaced = format!("{payload}{ws}{payload}");
            assert!(
                decode_base64_payload(&spaced).is_some(),
                "ASCII {ws:?} should be ignored"
            );
        }
        // Other C0 controls are NOT skipped — .NET throws FormatException.
        for bad in ['\x0b', '\x0c', '\x01', '\0'] {
            let spaced = format!("{payload}{bad}{payload}");
            assert!(
                decode_base64_payload(&spaced).is_none(),
                "control {bad:?} must not be ignored"
            );
        }
        // U+00A0 is not in the four-char set either — rejected.
        let nbsp = format!("{payload}\u{a0}{payload}");
        assert!(decode_base64_payload(&nbsp).is_none());
    }

    #[test]
    fn base64_payload_allows_noncanonical_trailing_bits() {
        // "QR==" decodes to b"A" but 'R' has non-zero bits in the 4
        // unused low bits of the last quantum — .NET
        // `Convert.FromBase64String` ignores them; strict STANDARD
        // base64 rejects the payload entirely.
        assert_eq!(
            BASE64.decode("QR=="),
            Err(base64::DecodeError::InvalidLastSymbol(1, b'R'))
        );
        assert_eq!(decode_base64_payload("QR=="), Some(b"A".to_vec()));
        // Two-byte tail: "QUJ=" decodes to b"AB" — canonical is "QUI=";
        // the stray low bit in 'J' is likewise ignored.
        assert_eq!(decode_base64_payload("QUJ="), Some(b"AB".to_vec()));
    }
}
