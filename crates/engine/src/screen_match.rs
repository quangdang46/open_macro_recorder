//! Port of the screen/image helpers in C# `ScreenCommands.cs`:
//! `ScreenCapture.CaptureWithCursorPark`, `FindPixelCommand.GetPixelColor` /
//! `FindPixel`, and `FindImageCommand.DecodeToRgb24` / `GetBitmapAsBase64` /
//! `SearchBitmap` plus the cursor-to-match formula shared by FIND IMAGE and
//! IF IMAGE. All coordinates are global screen pixels, top-left origin.

use std::sync::{Arc, Mutex, OnceLock};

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
use crate::host::{PlatformHost, ScreenCapture, ScreenCaptureRgb24};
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
///
/// Strict decode (`image::load_from_memory`) runs first so complete
/// payloads behave exactly as before. Three lenient fallbacks mirror
/// C# `Image.FromStream` header/lazy acceptance (AC27, ENG-4
/// remainder): ICO containers (whose PNG entries the `image` crate
/// rejects unless RGBA, and whose BMP entries are bare DIBs), PNGs
/// cut short mid-IDAT (rows decoded before the cut are kept, the
/// rest read black), and BMPs with a valid header but a truncated
/// raster (missing rows read black, as GDI+ yields a header-valid
/// bitmap and zero-fills the unread rows).
pub fn decode_to_rgb24(encoded: &[u8]) -> Option<Rgb24Image> {
    if encoded.is_empty() {
        return None;
    }
    if let Ok(img) = image::load_from_memory(encoded) {
        let rgb = img.to_rgb8();
        let (width, height) = (rgb.width() as i32, rgb.height() as i32);
        return Some(Rgb24Image {
            width,
            height,
            rgb24: rgb.into_raw(),
        });
    }
    decode_ico_to_rgb24(encoded)
        .or_else(|| decode_png_lenient(encoded))
        .or_else(|| decode_bmp_lenient(encoded))
}

/// Whether `bytes` decode to an image under the same lenient rules as
/// [`decode_to_rgb24`] — the parse-path validation for FIND IMAGE /
/// IF IMAGE payloads, matching the C# ctor's `Image.FromStream`
/// acceptance instead of the strict `image`-crate set.
pub fn is_decodable_image(bytes: &[u8]) -> bool {
    decode_to_rgb24(bytes).is_some()
}

/// ICO container: ICONDIR + one ICONDIRENTRY per image. GDI+
/// `Image.FromStream` accepts ICO; the `image` crate's ICO decoder
/// rejects PNG entries that are not RGBA (`PngNotRgba`) and only ever
/// yields one entry, so parse the container here and decode the best
/// entry (largest area, then highest bit depth) by recursing into
/// [`decode_to_rgb24`]. BMP entries are bare DIBs (no `BM` file header,
/// height doubled to cover the AND mask) — halve the height and hand
/// them to the lenient BMP decoder.
fn decode_ico_to_rgb24(encoded: &[u8]) -> Option<Rgb24Image> {
    if encoded.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([encoded[0], encoded[1]]);
    let kind = u16::from_le_bytes([encoded[2], encoded[3]]);
    let count = u16::from_le_bytes([encoded[4], encoded[5]]);
    // Type 1 = icon, 2 = cursor (same entry layout; hotspot replaces
    // planes). GDI+ loads both through `Image.FromStream`.
    if reserved != 0 || (kind != 1 && kind != 2) || count == 0 {
        return None;
    }
    let entries_len = 6usize.checked_add(count as usize * 16)?;
    if encoded.len() < entries_len {
        return None;
    }
    let mut best: Option<(i64, u16, &[u8])> = None;
    for i in 0..count as usize {
        let e = &encoded[6 + i * 16..6 + (i + 1) * 16];
        let w = if e[0] == 0 { 256 } else { e[0] as i64 };
        let h = if e[1] == 0 { 256 } else { e[1] as i64 };
        let bit_count = u16::from_le_bytes([e[6], e[7]]);
        let size = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let offset = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        let Some(bytes) = encoded.get(offset..offset.checked_add(size)?) else {
            continue;
        };
        let area = w * h;
        let replace = match best {
            None => true,
            Some((best_area, best_bits, _)) => {
                area > best_area || (area == best_area && bit_count > best_bits)
            }
        };
        if replace {
            best = Some((area, bit_count, bytes));
        }
    }
    let (_, _, bytes) = best?;
    if bytes.starts_with(b"\x89PNG") {
        return decode_to_rgb24(bytes);
    }
    // Bare DIB: header size 40/108/124 at offset 0, height doubled.
    if bytes.len() >= 40 {
        let header_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if matches!(header_size, 40 | 108 | 124) {
            let height = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
            let mut dib = bytes.to_vec();
            dib[8..12].copy_from_slice(&(height / 2).to_le_bytes());
            return decode_bmp_lenient_dib(&dib);
        }
    }
    None
}

/// Cap on lenient-BMP pixels: a hostile header must not make the
/// decoder allocate unbounded memory (100 MB RGB24 at the cap).
const LENIENT_BMP_MAX_PIXELS: i64 = 1 << 25;

/// Lenient BMP decode for a `BM` file or a bare DIB (see
/// [`decode_ico_to_rgb24`]): the header must be fully present and
/// sane, but the raster may be cut short — rows past the end of the
/// buffer decode as black, matching GDI+ loading a header-valid
/// bitmap and zero-filling unread rows. Returns `None` when the bytes
/// are not a BMP at all, so the caller keeps the strict failure.
fn decode_bmp_lenient(encoded: &[u8]) -> Option<Rgb24Image> {
    if encoded.starts_with(b"BM") && encoded.len() >= 14 {
        decode_bmp_lenient_dib(&encoded[14..])
    } else {
        None
    }
}

/// DIB form of [`decode_bmp_lenient`]: `dib` starts at the
/// BITMAPINFOHEADER (or COREHEADER) — no `BM` file header. Used for
/// bare DIBs extracted from ICO entries (height already halved) and,
/// via [`decode_bmp_lenient`], for `BM` files.
fn decode_bmp_lenient_dib(dib: &[u8]) -> Option<Rgb24Image> {
    if dib.len() < 4 {
        return None;
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    let (width, height, bpp, compression, palette, data_start);
    if header_size == 12 {
        // BITMAPCOREHEADER: width/height u16, planes/bpp u16, no
        // compression field (always BI_RGB), 3-byte BGR palette.
        if dib.len() < 12 {
            return None;
        }
        width = u16::from_le_bytes([dib[4], dib[5]]) as i32;
        height = u16::from_le_bytes([dib[6], dib[7]]) as i32;
        bpp = u16::from_le_bytes([dib[10], dib[11]]) as u32;
        compression = 0;
        let count = if bpp <= 8 { 1usize << bpp } else { 0 };
        palette = read_palette(dib, 12, count, 3);
        data_start = 12 + count * 3;
    } else if matches!(header_size, 40 | 108 | 124) {
        if dib.len() < 40 {
            return None;
        }
        width = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
        height = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
        bpp = u16::from_le_bytes([dib[14], dib[15]]) as u32;
        compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
        let colors_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]);
        // Cap at the palette size for the bit depth: a hostile
        // `colors_used` must not force a giant allocation.
        let count = if bpp <= 8 {
            if colors_used == 0 {
                1usize << bpp
            } else {
                (colors_used as usize).min(1usize << bpp)
            }
        } else {
            0
        };
        // BI_BITFIELDS masks follow the header (or live in it for
        // V4/V5); palette starts after them.
        let masks_len = if compression == 3 && matches!(bpp, 16 | 32) && header_size < 108 {
            12
        } else {
            0
        };
        palette = read_palette(dib, header_size as usize + masks_len, count, 4);
        data_start = header_size as usize + masks_len + count * 4;
    } else {
        return None;
    }
    if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    if compression != 0 && !(compression == 3 && matches!(bpp, 16 | 32)) {
        return None; // RLE etc. need a full codec; strict path owns those.
    }
    let top_down = height < 0;
    let height = height.unsigned_abs() as i64;
    let width = width as i64;
    if width <= 0 || height <= 0 || width * height > LENIENT_BMP_MAX_PIXELS {
        return None;
    }
    let row_bytes = ((width * bpp as i64 + 31) / 32) * 4;
    let (r_mask, g_mask, b_mask) = bitfield_masks(dib, header_size, compression, bpp);
    let mut rgb24 = vec![0u8; (width * height * 3) as usize];
    for y in 0..height {
        // Bottom-up files store the bottom row first.
        let file_row = if top_down { y } else { height - 1 - y };
        let row_off = data_start as i64 + file_row * row_bytes;
        // A row cut short by truncation still decodes the bytes that
        // are there; missing bytes read 0 (black), like GDI+.
        let row: &[u8] = if row_off < 0 {
            &[]
        } else {
            dib.get(row_off as usize..)
                .map(|s| &s[..s.len().min(row_bytes as usize)])
                .unwrap_or(&[])
        };
        // Byte reader that yields 0 past the end of a truncated row.
        let byte = |o: usize| row.get(o).copied().unwrap_or(0);
        for x in 0..width {
            let (r, g, b) = match bpp {
                24 => {
                    let o = (x * 3) as usize;
                    (byte(o + 2), byte(o + 1), byte(o))
                }
                32 => {
                    let o = (x * 4) as usize;
                    if compression == 3 {
                        let v =
                            u32::from_le_bytes([byte(o), byte(o + 1), byte(o + 2), byte(o + 3)]);
                        (
                            extract_channel(v, r_mask),
                            extract_channel(v, g_mask),
                            extract_channel(v, b_mask),
                        )
                    } else {
                        (byte(o + 2), byte(o + 1), byte(o))
                    }
                }
                16 => {
                    let o = (x * 2) as usize;
                    let v = u16::from_le_bytes([byte(o), byte(o + 1)]) as u32;
                    if compression == 3 {
                        (
                            extract_channel(v, r_mask),
                            extract_channel(v, g_mask),
                            extract_channel(v, b_mask),
                        )
                    } else {
                        // BI_RGB 16bpp is 5-5-5.
                        (
                            extract_channel(v, 0x7C00),
                            extract_channel(v, 0x03E0),
                            extract_channel(v, 0x001F),
                        )
                    }
                }
                8 => palette
                    .get(byte(x as usize) as usize)
                    .copied()
                    .unwrap_or((0, 0, 0)),
                4 => {
                    let b = byte((x / 2) as usize);
                    let idx = if x % 2 == 0 { b >> 4 } else { b & 0x0F } as usize;
                    palette.get(idx).copied().unwrap_or((0, 0, 0))
                }
                _ => {
                    let b = byte((x / 8) as usize);
                    let idx = ((b >> (7 - (x % 8))) & 1) as usize;
                    palette.get(idx).copied().unwrap_or((0, 0, 0))
                }
            };
            let o = ((y * width + x) * 3) as usize;
            rgb24[o] = r;
            rgb24[o + 1] = g;
            rgb24[o + 2] = b;
        }
    }
    Some(Rgb24Image {
        width: width as i32,
        height: height as i32,
        rgb24,
    })
}

/// Lenient PNG decode: a PNG whose IDAT stream is cut short (or
/// whose trailing chunks/CRC are damaged) fails the strict
/// whole-frame decode, but GDI+ `Image.FromStream` yields a bitmap
/// with the rows decoded so far. Decode row-by-row with the `png`
/// crate (the same decoder `image` wraps, used directly because
/// `image` exposes no partial-row API), keep every complete row,
/// and leave rows past the cut black — the same zero-fill the
/// lenient BMP path applies. At least one complete row is required:
/// a header with no pixel data at all stays a decode failure (the
/// fuzz-72 truncated-header payload must keep aborting the parse;
/// whether GDI+ accepts a zero-row PNG is unverified, DOC-20).
/// WMF/EMF metafiles remain unsupported — they carry no raster and
/// would need a metafile renderer (AC27 residual).
fn decode_png_lenient(encoded: &[u8]) -> Option<Rgb24Image> {
    if !encoded.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(encoded));
    // 8-bit samples, palette/tRNS expanded: output is one of
    // Grayscale/GrayscaleAlpha/Rgb/Rgba at BitDepth::Eight.
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = reader.info().size();
    if width == 0 || height == 0 || width as i64 * height as i64 > LENIENT_BMP_MAX_PIXELS {
        return None;
    }
    let (color, depth) = reader.output_color_type();
    if depth != png::BitDepth::Eight {
        return None;
    }
    let samples = color.samples();
    let stride = width as usize * samples;
    let mut pixels = vec![0u8; stride * height as usize];
    let mut rows = 0usize;
    let mut y = 0usize;
    loop {
        match reader.next_interlaced_row() {
            Ok(Some(row)) => {
                rows += 1;
                match *row.interlace() {
                    png::InterlaceInfo::Adam7(info) => {
                        png::expand_interlaced_row(
                            &mut pixels,
                            stride,
                            row.data(),
                            &info,
                            (samples * 8) as u8,
                        );
                    }
                    png::InterlaceInfo::Null(_) => {
                        if y < height as usize {
                            let dst = &mut pixels[y * stride..(y + 1) * stride];
                            let n = dst.len().min(row.data().len());
                            dst[..n].copy_from_slice(&row.data()[..n]);
                        }
                        y += 1;
                    }
                }
            }
            // End of frame, or the cut/corruption point: either way
            // the rows already collected are the lenient result.
            Ok(None) | Err(_) => break,
        }
    }
    if rows == 0 {
        return None;
    }
    let mut rgb24 = vec![0u8; width as usize * height as usize * 3];
    for (src, dst) in pixels.chunks_exact(samples).zip(rgb24.chunks_exact_mut(3)) {
        match samples {
            1 | 2 => dst.fill(src[0]),           // gray (+alpha dropped)
            _ => dst.copy_from_slice(&src[..3]), // rgb (+alpha dropped)
        }
    }
    Some(Rgb24Image {
        width: width as i32,
        height: height as i32,
        rgb24,
    })
}

/// Read `count` palette entries of `entry_size` bytes starting at
/// `offset`; each entry is B,G,R (COREHEADER) or B,G,R,reserved
/// (INFOHEADER). Entries past the end of the buffer read black —
/// a truncated palette must not fail a header-valid bitmap.
fn read_palette(dib: &[u8], offset: usize, count: usize, entry_size: usize) -> Vec<(u8, u8, u8)> {
    let mut palette = Vec::with_capacity(count);
    for i in 0..count {
        let o = offset + i * entry_size;
        match dib.get(o..o + entry_size) {
            Some(e) => palette.push((e[2], e[1], e[0])),
            None => palette.push((0, 0, 0)),
        }
    }
    palette
}

/// BI_BITFIELDS channel masks: V4/V5 headers carry them at offsets
/// 40/44/48; plain INFOHEADERs carry them right after the 40-byte
/// header — offset 40 either way. Defaults are the 5-5-5 / 8-8-8
/// masks the strict decoder assumes.
fn bitfield_masks(dib: &[u8], _header_size: u32, compression: u32, bpp: u32) -> (u32, u32, u32) {
    if compression != 3 {
        return if bpp == 32 {
            (0x00FF0000, 0x0000FF00, 0x000000FF)
        } else {
            (0x7C00, 0x03E0, 0x001F)
        };
    }
    let mask = |off: usize| {
        dib.get(off..off + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .unwrap_or(0)
    };
    (mask(40), mask(44), mask(48))
}

/// Extract one channel from a packed pixel value via its bit mask,
/// scaled to 8 bits.
fn extract_channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones();
    let raw = (value & mask) >> shift;
    if bits >= 8 {
        (raw >> (bits - 8)) as u8
    } else {
        (raw * 255 / ((1u32 << bits) - 1)) as u8
    }
}

/// Port of `FindImageCommand.GetBitmapAsBase64`: re-encode the image as a
/// canonical BMP (System.Drawing.Bitmap.SaveAsBmp equivalent) and base64 it.
/// Decode goes through [`decode_to_rgb24`] so ICO/truncated-BMP payloads
/// the C# ctor accepts also re-encode (AC27); on decode failure falls
/// back to base64 of the raw input, like the C# `catch`.
pub fn get_bitmap_as_base64(bmp: &[u8]) -> String {
    if bmp.is_empty() {
        return String::new();
    }
    let encoded = decode_to_rgb24(bmp)
        .and_then(|img| {
            // The reference's ImageSharp `SaveAsBmp` writes a 24bpp BMP:
            // alpha is dropped and indexed palettes expand to true
            // colors. Re-encode via RGB8 so `image`'s 32bpp BITMAPV4
            // output for Rgba8 payloads can't leak through and any
            // indexed BMP's palette-applied colors survive verbatim.
            let mut buf = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_raw(img.width as u32, img.height as u32, img.rgb24).and_then(
                |rgb| {
                    DynamicImage::ImageRgb8(rgb)
                        .write_to(&mut buf, ImageFormat::Bmp)
                        .ok()
                },
            )?;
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

/// Decoded-needle cache for the FIND IMAGE / IF IMAGE execution paths
/// (bead open-recorder-rs-fci / W8-M13). The C# commands decode
/// `ImageToFind` ONCE in the ctor (`Image.FromStream`) and reuse the
/// `Bitmap` for every execution; the port stores `image_bytes` on the
/// command (the struct shape is fixed by `.mcr`/UI literals) and would
/// otherwise pay `image::load_from_memory` + the RGB conversion on EVERY
/// `process`/`EvaluateCondition`. Keyed by the encoded payload bytes so
/// distinct commands sharing a needle share one decode — a superset of
/// the C# per-command caching that yields identical pixels. Failures
/// (`None`) are cached too, so a lenient-path undecodable payload isn't
/// re-attempted every execution.
///
/// Bounded: past [`NEEDLE_CACHE_CAP`] entries the whole map is cleared —
/// a `.mcr` full of unique payloads can't grow it without limit, and a
/// wholesale clear is simpler than LRU bookkeeping for a cache this
/// cheap to repopulate. `Arc` keeps cache hits allocation-free.
const NEEDLE_CACHE_CAP: usize = 32;

fn needle_cache() -> &'static Mutex<std::collections::HashMap<Vec<u8>, Option<Arc<Rgb24Image>>>> {
    static CACHE: OnceLock<Mutex<std::collections::HashMap<Vec<u8>, Option<Arc<Rgb24Image>>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// [`decode_to_rgb24`] with the per-payload cache described above.
pub(crate) fn decode_needle_cached(encoded: &[u8]) -> Option<Arc<Rgb24Image>> {
    let mut map = needle_cache().lock().unwrap();
    if let Some(hit) = map.get(encoded) {
        return hit.clone();
    }
    let decoded = decode_to_rgb24(encoded).map(Arc::new);
    if map.len() >= NEEDLE_CACHE_CAP {
        map.clear();
    }
    map.insert(encoded.to_vec(), decoded.clone());
    decoded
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
/// The fallback reads the pixel at `(x - origin_x, y - origin_y)` inside
/// the located capture — `(0,0)` for backends honoring the exact-rect
/// contract, and still correct if a backend ever returns a larger
/// shifted capture containing the point (bead open-recorder-rs-74h).
pub fn get_pixel_color(x: i32, y: i32, host: &dyn PlatformHost) -> Option<u32> {
    if let Some(c) = host.get_pixel_rgb(x, y) {
        return Some(c);
    }
    // C# `GetPixel` returns CLR_INVALID for coords outside the screen
    // (0xFFFFFFFF -> 0x00FF00FF after the BGR->RGB swap, fed to the IF
    // PIXEL COLOR comparison by callers' `unwrap_or`). The 1x1 fallback
    // below must not mask that: a backend that clamps/shifts its
    // capture can hand back a real on-screen pixel (black, usually) for
    // an off-screen probe. A point outside `screen_bounds()` — the
    // region screen searches may cover, possibly negative-origin on a
    // multi-monitor macOS union — can never be read, so return None
    // here and let the caller feed the sentinel. The fast path above
    // stays unclamped like the original (Windows `GetPixel` never fails;
    // macOS's 1x1 capture already returns None off-screen); only this
    // port-invented fallback is gated (ENG-4, audit
    // runtime-image-commands #7).
    let b = host.screen_bounds();
    if x < b.left || x >= b.right || y < b.top || y >= b.bottom {
        return None;
    }
    // `x + 1`/`y + 1` would overflow-panic in debug builds on i32::MAX
    // coords from crafted .mcr files — wrap like the C# unchecked math.
    let cap =
        host.capture_screen_rgb24_located(Rect::new(x, y, x.wrapping_add(1), y.wrapping_add(1)))?;
    let px = x.wrapping_sub(cap.origin_x);
    let py = y.wrapping_sub(cap.origin_y);
    let (w, h) = (i64::from(cap.image.width), i64::from(cap.image.height));
    if px < 0 || py < 0 || i64::from(px) >= w || i64::from(py) >= h {
        return None;
    }
    // i64 index math — a hostile backend could report dims whose
    // w*h*3 overflows i32; the byte-length check below still gates.
    let i = (i64::from(py) * w + i64::from(px)) * 3;
    let b = &cap.image.rgb24;
    if i + 3 > b.len() as i64 {
        return None;
    }
    let i = i as usize;
    Some(((b[i] as u32) << 16) | ((b[i + 1] as u32) << 8) | b[i + 2] as u32)
}

/// Port of `FindPixelCommand.FindPixel`: scan row-major for the first pixel
/// exactly equal to `color` (0xRRGGBB) and return absolute screen coords.
/// Region: foreground-window rect when `foreground_window_only`, else the
/// explicit `search_rect` when `search_in_rect`, else the whole searchable
/// screen — [`PlatformHost::screen_bounds`], which on macOS is the
/// monitor-union rect and can have a NEGATIVE origin (bead
/// open-recorder-rs-0uv / internal notes BJ3; the reference's
/// `Screen.PrimaryScreen.Bounds` is always 0-origin primary-only).
pub fn find_pixel(
    color: u32,
    foreground_window_only: bool,
    search_in_rect: bool,
    search_rect: Rect,
    host: &dyn PlatformHost,
) -> Option<(i32, i32)> {
    // `screen_bounds` is the C6 union rect: `right`/`bottom` are the
    // same absolute edges `screen_width`/`screen_height` report, but
    // `left`/`top` carry the true (possibly negative) origin the old
    // `max(0)` clamps used to discard.
    let bounds = host.screen_bounds();
    if bounds.width() <= 0 || bounds.height() <= 0 {
        return None;
    }
    let (bx0, by0) = (bounds.left, bounds.top);
    // Inclusive last-scanned pixel on each axis.
    let (bx1, by1) = (bounds.right - 1, bounds.bottom - 1);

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
        (bx0, by0, bx1, by1)
    };

    // C# `Math.Max(0, …)`/`Math.Min(…, Width-1)` generalized to the
    // union bounds: on Windows/macOS-single-display `bounds` is
    // `(0,0,w,h)` so this is byte-identical to the reference's clamps;
    // on a negative-origin union the clamp edges move with it.
    x0 = x0.max(bx0);
    y0 = y0.max(by0);
    x1 = x1.min(bx1);
    y1 = y1.min(by1);
    if x1 < x0 || y1 < y0 {
        return None;
    }

    // The located capture reports where its pixel (0,0) actually is —
    // `x0`/`y0` for backends honoring the exact-rect contract, the true
    // clamped origin for shifting backends (bead open-recorder-rs-74h).
    let cap = host.capture_screen_rgb24_located(Rect::new(x0, y0, x1 + 1, y1 + 1))?;
    let (cw, ch, rgb) = (cap.image.width, cap.image.height, &cap.image.rgb24);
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
                return Some((cap.origin_x.wrapping_add(x), cap.origin_y.wrapping_add(y)));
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
    capture_with_cursor_park_located(region, host).map(|cap| cap.image)
}

/// Origin-aware variant of [`capture_with_cursor_park`] (bead
/// open-recorder-rs-74h): identical park/capture/restore behavior, but
/// the returned [`ScreenCapture`] also reports the global-screen
/// coordinates of the buffer's pixel (0,0), so FIND IMAGE / IF IMAGE
/// can offset a `search_bitmap` hit by the TRUE capture origin instead
/// of assuming it equals `region.left`/`region.top` (which a clamping
/// backend like the macOS monitor-union path violates for
/// partially off-screen regions — internal notes BH1(a)).
pub fn capture_with_cursor_park_located(
    region: Rect,
    host: &dyn PlatformHost,
) -> Option<ScreenCapture> {
    let cursor = host.get_cursor_pos();
    let parked = cursor.is_some_and(|(cx, cy)| region.contains(cx, cy));
    if parked {
        // wrapping like the C# unchecked int math — an unclamped parsed
        // region can carry i32::MIN/huge edges that would overflow-panic
        // in debug builds.
        //
        // The C# off-screen tests are `num < 0` / `num2 < 0` against the
        // primary display's 0 origin. The port generalizes them to
        // `screen_bounds().left`/`.top` (bead open-recorder-rs-0uv): on a
        // negative-origin monitor union a park target inside the union
        // but left of x=0 is still ON screen, so `region.left - 100`
        // should not trigger the `right + 100` fallback there. For
        // 0-origin bounds this is byte-identical to the C#.
        let bounds = host.screen_bounds();
        let mut nx = region.left.wrapping_sub(100);
        let mut ny = region.top;
        if nx < bounds.left {
            nx = region.right.wrapping_add(100);
        }
        if ny < bounds.top {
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
        host.capture_screen_rgb24_located(region)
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
/// `SearchRegion` or the full primary screen. `None` is a PORT
/// divergence, NOT a C# early-out (internal notes BI1): the reference
/// `ProcessCommand` calls `GetWindowRect` unconditionally and ignores
/// its return — a NULL/failed foreground window leaves
/// `lpRect=(0,0,0,0)` → `rectangle=(0,0,1,1)` and the cursor-park
/// check, 1×1 capture and `SearchBitmap` all still run. The port
/// no-ops instead (deliberate robustness choice, same class as the
/// FIND PIXEL "reference fixed it" divergence). Right/bottom are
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
        // PORT divergence (internal notes BI1): the reference original has
        // NO early-out here — `GetWindowRect`'s failure still produces a
        // degenerate 1×1 rect that gets parked/captured/searched. The
        // port treats "no foreground window" as a no-op instead.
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
        // C# `new Rectangle(0, 0, PrimaryScreen.Bounds.W/H)` — the port's
        // C6 union equivalent is `screen_bounds`, whose origin can be
        // negative on multi-monitor macOS (bead open-recorder-rs-0uv).
        Some(search_region.unwrap_or_else(|| host.screen_bounds()))
    }
}

/// Clamp on all four edges against [`PlatformHost::screen_bounds`] — the
/// FIND PIXEL semantics generalized to the union rect (`FindPixelCommand.
/// FindPixel`'s `Math.Max(0, …)`/`Math.Min(…, ScreenWidth/Height)` on a
/// 0-origin primary), NOT the image path: the reference
/// `FindImageCommand`/`IfImageCommand` never clamp (audit w8-multimonitor
/// F1). `None` when nothing of `region` remains inside the bounds.
pub fn clamp_image_search_region(region: Rect, host: &dyn PlatformHost) -> Option<Rect> {
    let b = host.screen_bounds();
    let left = region.left.max(b.left);
    let top = region.top.max(b.top);
    let right = region.right.min(b.right);
    let bottom = region.bottom.min(b.bottom);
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
/// unit tests. `None` mirrors a PORT early-out (no foreground window —
/// internal notes BI1, the original has no such check) or a region that
/// clamps to empty. Right/bottom are exclusive bounds matching
/// `Rect.Width`/`Height`.
pub fn image_search_region(
    foreground_window_only: bool,
    search_region: Option<Rect>,
    host: &dyn PlatformHost,
) -> Option<Rect> {
    let region = image_search_region_raw(foreground_window_only, search_region, host)?;
    clamp_image_search_region(region, host)
}

/// Absolute screen position for the cursor-to-match move shared by FIND
/// IMAGE and IF IMAGE (`PositionMouseToImg`): match centre plus the
/// CAPTURE origin, i.e. C# `found.X + found.Width / 2 + rectangle.X`
/// (and same for Y) where `rectangle.X/Y` is the region's top-left —
/// which equals the capture origin for every backend honoring the
/// exact-rect contract. `capture_origin` is the located capture's
/// `(origin_x, origin_y)` (bead open-recorder-rs-74h): on a backend
/// that clamps/shifts the capture (macOS monitor-union) the true origin
/// — not `region.left`/`region.top` — is what maps buffer coords to
/// screen coords, fixing the BH1(a) off-union offset residual.
/// `found` is in capture/haystack coordinates.
pub fn match_center_screen_pos(found: Rect, capture_origin: (i32, i32)) -> (i32, i32) {
    // wrapping like the C# unchecked int math — the region is unclamped
    // for IF IMAGE, so crafted .mcr edges can overflow i32 (debug panic
    // vs C# wrap; release already wraps).
    (
        found
            .left
            .wrapping_add(found.width() / 2)
            .wrapping_add(capture_origin.0),
        found
            .top
            .wrapping_add(found.height() / 2)
            .wrapping_add(capture_origin.1),
    )
}

/// Move the cursor to the centre of a `search_bitmap` hit (see
/// `match_center_screen_pos`). `capture_origin` is the located
/// capture's `(origin_x, origin_y)` — pass `(region.left, region.top)`
/// equivalently when the backend honors the exact-rect contract.
/// No-op-safe: hosts without cursor support simply ignore
/// `set_cursor_pos`.
pub fn set_cursor_to_match(found: Rect, capture_origin: (i32, i32), host: &dyn PlatformHost) {
    let (x, y) = match_center_screen_pos(found, capture_origin);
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
        // found (10,20)-(14,24) in a capture whose origin is (100,200):
        // x = 10 + 4/2 + 100 = 112, y = 20 + 4/2 + 200 = 222.
        let found = Rect::new(10, 20, 14, 24);
        assert_eq!(match_center_screen_pos(found, (100, 200)), (112, 222));

        let host = MockHost::new(400, 400, 0);
        set_cursor_to_match(found, (100, 200), &host);
        assert_eq!(*host.cursor.lock().unwrap(), Some((112, 222)));
    }

    /// Backend that honors `capture_screen_rgb24_located` by reporting a
    /// SHIFTED origin — models the macOS monitor-union clamp (bead
    /// open-recorder-rs-74h): the requested rect's top-left is off the
    /// capturable union, so the returned buffer starts further right/
    /// down. Match coordinates must be labeled from the TRUE origin,
    /// not the requested rect.
    struct ShiftedCapture {
        inner: MockHost,
        shift: (i32, i32),
    }

    impl PlatformHost for ShiftedCapture {
        fn screen_width(&self) -> i32 {
            self.inner.width
        }
        fn screen_height(&self) -> i32 {
            self.inner.height
        }
        fn get_cursor_pos(&self) -> Option<(i32, i32)> {
            self.inner.get_cursor_pos()
        }
        fn set_cursor_pos(&self, x: i32, y: i32) {
            self.inner.set_cursor_pos(x, y);
        }
        fn capture_screen_rgb24_located(&self, rect: Rect) -> Option<ScreenCapture> {
            // Simulate a clamp: the buffer covers rect shifted by `shift`,
            // i.e. its pixel (0,0) is global (rect.left + shift.0, ...).
            let origin_x = rect.left.wrapping_add(self.shift.0);
            let origin_y = rect.top.wrapping_add(self.shift.1);
            let w = rect.width();
            let h = rect.height();
            if w <= 0 || h <= 0 {
                return None;
            }
            Some(ScreenCapture {
                origin_x,
                origin_y,
                image: ScreenCaptureRgb24 {
                    width: w,
                    height: h,
                    rgb24: vec![0; (w * h * 3) as usize],
                },
            })
        }
    }

    #[test]
    fn find_pixel_labels_from_true_capture_origin() {
        // Requested region (10,10)-(20,20) but the backend's buffer
        // actually starts at (15,18) — a hit at buffer (0,0) is global
        // (15,18), NOT (10,10).
        let host = ShiftedCapture {
            inner: MockHost::new(100, 100, 0),
            shift: (5, 8),
        };
        // color 0 matches the zeroed buffer's first pixel.
        assert_eq!(
            find_pixel(0, false, true, Rect::new(10, 10, 20, 20), &host),
            Some((15, 18))
        );
    }

    #[test]
    fn get_pixel_color_reads_at_capture_origin_offset() {
        // 4x1 capture whose origin is shifted +2 in x: global (10,0)
        // sits at buffer index 2.
        struct OffsetHost {
            inner: MockHost,
        }
        impl PlatformHost for OffsetHost {
            fn screen_width(&self) -> i32 {
                self.inner.width
            }
            fn screen_height(&self) -> i32 {
                self.inner.height
            }
            fn capture_screen_rgb24_located(&self, rect: Rect) -> Option<ScreenCapture> {
                let _ = rect;
                Some(ScreenCapture {
                    origin_x: 8, // requested x=10 -> buffer x=2
                    origin_y: 0,
                    image: ScreenCaptureRgb24 {
                        width: 4,
                        height: 1,
                        rgb24: vec![0, 0, 0, 0, 0, 0, 0xAA, 0xBB, 0xCC, 0, 0, 0],
                    },
                })
            }
        }
        // The fixture screen must cover the probed point: `get_pixel_color`
        // gates its 1x1-capture fallback on `screen_bounds()`, so a
        // 4-wide screen would make the (10,0) probe off-screen (ENG-4).
        let host = OffsetHost {
            inner: MockHost::new(12, 1, 0),
        };
        assert_eq!(get_pixel_color(10, 0, &host), Some(0xAABBCC));
        // A point outside the shifted buffer's coverage -> None.
        assert_eq!(get_pixel_color(7, 0, &host), None);
    }

    #[test]
    fn get_pixel_color_off_screen_probe_returns_none() {
        // ENG-4 / audit runtime-image-commands #7: the reference's failed
        // `GetPixel` yields the 0x00FF00FF sentinel for off-screen
        // coords, so the 1x1-capture fallback must not mask it with a
        // black pixel from a clamping/shifting backend. The probe is
        // outside `screen_bounds()`, so the fallback returns None and
        // callers feed the sentinel via `unwrap_or(0x00FF00FF)`.
        struct ScriptedCaptureHost {
            inner: MockHost,
        }
        impl PlatformHost for ScriptedCaptureHost {
            fn screen_width(&self) -> i32 {
                self.inner.width
            }
            fn screen_height(&self) -> i32 {
                self.inner.height
            }
            fn capture_screen_rgb24_located(&self, rect: Rect) -> Option<ScreenCapture> {
                // Scripted black pixel "at" the requested point, like a
                // backend that clamps an off-screen 1x1 rect onto the
                // screen instead of failing the capture.
                Some(ScreenCapture {
                    origin_x: rect.left,
                    origin_y: rect.top,
                    image: ScreenCaptureRgb24 {
                        width: 1,
                        height: 1,
                        rgb24: vec![0, 0, 0],
                    },
                })
            }
        }
        let host = ScriptedCaptureHost {
            inner: MockHost::new(2, 2, 0),
        };
        assert_eq!(get_pixel_color(99, 99, &host), None);
        assert_eq!(get_pixel_color(-1, 0, &host), None);
        // y == bottom edge is outside: bounds are half-open.
        assert_eq!(get_pixel_color(0, 2, &host), None);
        // In-bounds still reads the (scripted) pixel — a real black
        // pixel is not the sentinel.
        assert_eq!(get_pixel_color(1, 1, &host), Some(0x000000));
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
        // Short `BM` prefixes must not panic in the lenient fallback
        // (fixture corpus: `Qk1G` = "BMF" must stay a parse error).
        assert!(decode_to_rgb24(b"BM").is_none());
        assert!(decode_to_rgb24(b"BMF").is_none());
        assert!(decode_to_rgb24(b"BM\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00").is_none());
    }

    /// Wrap `image` bytes in a minimal ICO container (ICONDIR + one
    /// entry). C# `Image.FromStream` accepts ICO; a `.mcr` carrying one
    /// must load, not fail the whole parse (AC27).
    fn wrap_ico(image: &[u8], width: u8, height: u8) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&0u16.to_le_bytes()); // reserved
        v.extend_from_slice(&1u16.to_le_bytes()); // type: icon
        v.extend_from_slice(&1u16.to_le_bytes()); // count
        v.push(width);
        v.push(height);
        v.push(0); // palette colors
        v.push(0); // reserved
        v.extend_from_slice(&1u16.to_le_bytes()); // planes
        v.extend_from_slice(&24u16.to_le_bytes()); // bit count
        v.extend_from_slice(&(image.len() as u32).to_le_bytes());
        v.extend_from_slice(&22u32.to_le_bytes()); // offset: 6 + 16
        v.extend_from_slice(image);
        v
    }

    #[test]
    fn decode_to_rgb24_accepts_ico_with_png_entry() {
        let mut rgb = image::RgbImage::new(2, 1);
        rgb.put_pixel(0, 0, image::Rgb([10, 20, 30]));
        rgb.put_pixel(1, 0, image::Rgb([200, 100, 50]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        let ico = wrap_ico(&buf.into_inner(), 2, 1);
        let decoded = decode_to_rgb24(&ico).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.rgb24, vec![10, 20, 30, 200, 100, 50]);
    }

    /// ICO entry holding a bare DIB (BITMAPINFOHEADER + pixels, height
    /// doubled for the AND mask) instead of a PNG.
    #[test]
    fn decode_to_rgb24_accepts_ico_with_bmp_entry() {
        // 2x1 24bpp DIB: header height 2 (image + mask), one XOR row
        // (BGR pixels, padded to 8 bytes) + one AND-mask row (4 bytes).
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes()); // header size
        dib.extend_from_slice(&2i32.to_le_bytes()); // width
        dib.extend_from_slice(&2i32.to_le_bytes()); // height (doubled)
        dib.extend_from_slice(&1u16.to_le_bytes()); // planes
        dib.extend_from_slice(&24u16.to_le_bytes()); // bpp
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&8u32.to_le_bytes()); // image size
        dib.extend_from_slice(&0i32.to_le_bytes()); // x ppm
        dib.extend_from_slice(&0i32.to_le_bytes()); // y ppm
        dib.extend_from_slice(&0u32.to_le_bytes()); // colors used
        dib.extend_from_slice(&0u32.to_le_bytes()); // important colors
        dib.extend_from_slice(&[30, 20, 10, 50, 100, 200, 0, 0]); // BGR row
        dib.extend_from_slice(&[0, 0, 0, 0]); // AND mask row
        let ico = wrap_ico(&dib, 2, 1);
        let decoded = decode_to_rgb24(&ico).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.rgb24, vec![10, 20, 30, 200, 100, 50]);
    }

    /// A 2x2 24bpp BMP whose raster is cut after the first file row
    /// (bottom image row). C# `Image.FromStream` is header/lazy: the
    /// bitmap loads and the missing rows read as black, so the `.mcr`
    /// parse must not fail (AC27). The port must decode leniently with
    /// the missing rows zero-padded.
    #[test]
    fn decode_to_rgb24_accepts_truncated_bmp_raster() {
        let mut rgb = image::RgbImage::new(2, 2);
        rgb.put_pixel(0, 0, image::Rgb([10, 20, 30]));
        rgb.put_pixel(1, 0, image::Rgb([40, 50, 60]));
        rgb.put_pixel(0, 1, image::Rgb([70, 80, 90]));
        rgb.put_pixel(1, 1, image::Rgb([100, 110, 120]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut buf, ImageFormat::Bmp)
            .unwrap();
        let full = buf.into_inner();
        // BMP raster: 2 rows x 8 bytes (6 px bytes + 2 pad). Keep the
        // header + first file row only (the bottom image row).
        let data_offset = u32::from_le_bytes(full[10..14].try_into().unwrap()) as usize;
        let truncated = &full[..data_offset + 8];
        let decoded = decode_to_rgb24(truncated).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 2));
        // Top row (missing in file) reads black; bottom row is intact.
        assert_eq!(
            decoded.rgb24,
            vec![0, 0, 0, 0, 0, 0, 70, 80, 90, 100, 110, 120]
        );
    }

    /// A PNG cut mid-IDAT: GDI+ `Image.FromStream` yields the rows
    /// decoded before the cut, so the `.mcr` parse must not fail
    /// (AC27). The port keeps complete rows and zero-fills the rest,
    /// like the lenient BMP path. Incompressible pixels keep IDAT
    /// large enough that a mid-stream cut lands between rows.
    #[test]
    fn decode_to_rgb24_accepts_truncated_png_idat() {
        let (w, h) = (16u32, 16u32);
        let mut rgb = image::RgbImage::new(w, h);
        let mut state = 0x2545_F491u32;
        for px in rgb.pixels_mut() {
            let mut ch = [0u8; 3];
            for c in &mut ch {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *c = (state >> 24) as u8;
            }
            *px = image::Rgb(ch);
        }
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgb.clone())
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        let full = buf.into_inner();
        let row = (w * 3) as usize;
        // Find a cut that keeps the first row, loses the last, and
        // leaves every kept row byte-identical to the original with
        // only black rows after it (no partial-row garbage).
        let mut partial = None;
        for cut in (full.len() / 3..full.len()).rev() {
            let Some(decoded) = decode_to_rgb24(&full[..cut]) else {
                continue;
            };
            assert_eq!((decoded.width, decoded.height), (w as i32, h as i32));
            if decoded.rgb24[..row] == rgb.as_raw()[..row]
                && decoded.rgb24[(h as usize - 1) * row..]
                    .iter()
                    .all(|&b| b == 0)
            {
                partial = Some(decoded);
                break;
            }
        }
        let decoded = partial.expect("no truncation point yielded a partial-row decode");
        let kept = decoded
            .rgb24
            .chunks_exact(row)
            .zip(rgb.as_raw().chunks_exact(row))
            .take_while(|(got, want)| got == want)
            .count();
        assert!(kept >= 1 && kept < h as usize, "kept {kept} rows");
        assert!(
            decoded.rgb24[kept * row..].iter().all(|&b| b == 0),
            "rows past the cut must read black"
        );
        // Header with no pixel data at all stays a failure (fuzz-72
        // line 9 shape: signature + IHDR + IDAT chunk header only).
        assert!(decode_to_rgb24(&full[..40]).is_none());
        assert!(!is_decodable_image(&full[..40]));
        assert!(is_decodable_image(&full[..full.len() - 20]));
    }

    /// Trailing damage after a complete IDAT (bad CRC / missing
    /// IEND) also fails the strict decode; the lenient path returns
    /// the full image instead of failing the parse.
    #[test]
    fn decode_to_rgb24_accepts_png_with_damaged_tail() {
        let mut rgb = image::RgbImage::new(2, 2);
        rgb.put_pixel(0, 0, image::Rgb([10, 20, 30]));
        rgb.put_pixel(1, 1, image::Rgb([100, 110, 120]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        let full = buf.into_inner();
        // Drop IEND (12 bytes) and corrupt the IDAT CRC before it.
        let mut damaged = full[..full.len() - 12].to_vec();
        let n = damaged.len();
        damaged[n - 1] ^= 0xFF;
        let decoded = decode_to_rgb24(&damaged).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(decoded.rgb24[..3], [10, 20, 30]);
        assert_eq!(decoded.rgb24[9..], [100, 110, 120]);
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

    // ---- negative-origin monitor union (bead open-recorder-rs-0uv) ----

    /// Simulates the macOS C6 monitor union with a NEGATIVE origin:
    /// displays span global `(-200,-100)..(300,200)`. Like `MacosHost`,
    /// `screen_width`/`screen_height` report the union's right/bottom
    /// EDGES (300/200) while `screen_bounds` carries the true origin —
    /// the exact shape that used to make left-of/above-primary displays
    /// unreachable through the 0-origin clamps.
    struct UnionHost {
        /// Backing buffer covering the whole union; pixel (gx,gy) lives
        /// at `((gy - UY0) * UW + (gx - UX0)) * 3`.
        pixels: Vec<u8>,
        cursor: Mutex<Option<(i32, i32)>>,
        events: Mutex<Vec<String>>,
    }

    const UX0: i32 = -200;
    const UY0: i32 = -100;
    const UX1: i32 = 300;
    const UY1: i32 = 200;
    const UW: usize = (UX1 - UX0) as usize;
    const UH: usize = (UY1 - UY0) as usize;

    impl UnionHost {
        fn new() -> Self {
            Self {
                pixels: vec![0; UW * UH * 3],
                cursor: Mutex::new(None),
                events: Mutex::new(Vec::new()),
            }
        }

        fn set_pixel(&mut self, gx: i32, gy: i32, r: u8, g: u8, b: u8) {
            let i = (((gy - UY0) as usize) * UW + (gx - UX0) as usize) * 3;
            self.pixels[i] = r;
            self.pixels[i + 1] = g;
            self.pixels[i + 2] = b;
        }
    }

    impl PlatformHost for UnionHost {
        fn set_cursor_pos(&self, x: i32, y: i32) {
            *self.cursor.lock().unwrap() = Some((x, y));
            self.events.lock().unwrap().push(format!("cursor:{x},{y}"));
        }
        fn get_cursor_pos(&self) -> Option<(i32, i32)> {
            *self.cursor.lock().unwrap()
        }
        fn screen_width(&self) -> i32 {
            UX1 // right edge, like MacosHost::screen_width
        }
        fn screen_height(&self) -> i32 {
            UY1
        }
        fn screen_bounds(&self) -> Rect {
            Rect::new(UX0, UY0, UX1, UY1)
        }
        fn capture_screen_rgb24(&self, rect: Rect) -> Option<ScreenCaptureRgb24> {
            self.capture_screen_rgb24_located(rect).map(|c| c.image)
        }
        fn capture_screen_rgb24_located(&self, rect: Rect) -> Option<ScreenCapture> {
            // macOS-style clamp: intersect the request with the union
            // and report the clamped top-left as the true origin.
            let left = rect.left.max(UX0);
            let top = rect.top.max(UY0);
            let right = rect.right.min(UX1);
            let bottom = rect.bottom.min(UY1);
            if right <= left || bottom <= top {
                return None;
            }
            let (w, h) = ((right - left) as usize, (bottom - top) as usize);
            let mut rgb24 = Vec::with_capacity(w * h * 3);
            for gy in top..bottom {
                let row = ((gy - UY0) as usize) * UW + (left - UX0) as usize;
                rgb24.extend_from_slice(&self.pixels[row * 3..(row + w) * 3]);
            }
            Some(ScreenCapture {
                origin_x: left,
                origin_y: top,
                image: ScreenCaptureRgb24 {
                    width: w as i32,
                    height: h as i32,
                    rgb24,
                },
            })
        }
    }

    #[test]
    fn find_pixel_full_scan_reaches_negative_origin() {
        let mut host = UnionHost::new();
        host.set_pixel(-150, -50, 0x12, 0x34, 0x56);
        // Default (no rect) scan must cover the WHOLE union, including
        // the negative-origin monitor — the old `(0,0,w,h)` default
        // could never see it.
        assert_eq!(
            find_pixel(0x123456, false, false, Rect::EMPTY, &host),
            Some((-150, -50))
        );
    }

    #[test]
    fn find_pixel_explicit_rect_clamps_to_union_edges() {
        let mut host = UnionHost::new();
        host.set_pixel(-190, 10, 1, 2, 3);
        // Rect straddling the union's left edge: the negative part is
        // searched (old `max(0)` clamp would have missed it) and the
        // right edge clamps at UX1.
        assert_eq!(
            find_pixel(0x010203, false, true, Rect::new(-500, 0, 9999, 50), &host),
            Some((-190, 10))
        );
        // Region entirely left of the union -> nothing to scan.
        assert_eq!(
            find_pixel(0x010203, false, true, Rect::new(-900, 0, -300, 50), &host),
            None
        );
    }

    #[test]
    fn image_search_region_raw_default_is_union_bounds() {
        let host = UnionHost::new();
        assert_eq!(
            image_search_region_raw(false, None, &host),
            Some(Rect::new(UX0, UY0, UX1, UY1))
        );
        // Explicit negative-origin region passes through unclamped,
        // like the C# `SearchRegion`/`GetScreenshotFromRect` path.
        assert_eq!(
            image_search_region_raw(false, Some(Rect::new(-150, -60, 100, 100)), &host),
            Some(Rect::new(-150, -60, 100, 100))
        );
    }

    #[test]
    fn clamp_image_search_region_uses_union_edges() {
        let host = UnionHost::new();
        assert_eq!(
            clamp_image_search_region(Rect::new(-500, -500, 9999, 9999), &host),
            Some(Rect::new(UX0, UY0, UX1, UY1))
        );
        assert_eq!(
            clamp_image_search_region(Rect::new(-900, 0, -300, 50), &host),
            None
        );
    }

    #[test]
    fn cursor_park_uses_union_origin_not_zero() {
        let host = UnionHost::new();
        // Cursor inside region (-50,0)-(50,50): park target
        // left-100 = -150 is INSIDE the union (>= UX0=-200) even though
        // it's < 0 — the C# `< 0` test would have fallen back to
        // right+100 = 150; the union-aware test keeps -150.
        *host.cursor.lock().unwrap() = Some((0, 25));
        let region = Rect::new(-50, 0, 50, 50);
        let cap = capture_with_cursor_park_located(region, &host).unwrap();
        assert_eq!((cap.origin_x, cap.origin_y), (-50, 0));
        let events = host.events.lock().unwrap();
        assert_eq!(events[0], "cursor:-150,0");
        assert_eq!(events[1], "cursor:0,25"); // restore
    }

    #[test]
    fn cursor_park_top_edge_uses_union_top() {
        let host = UnionHost::new();
        // Region near the union's top: ny = top = -90 >= UY0=-100 stays
        // (old `ny < 0` would have jumped to bottom/2 = -5).
        *host.cursor.lock().unwrap() = Some((-20, -80));
        let region = Rect::new(-50, -90, 50, -10);
        capture_with_cursor_park_located(region, &host).unwrap();
        let events = host.events.lock().unwrap();
        assert_eq!(events[0], "cursor:-150,-90");
        assert_eq!(events[1], "cursor:-20,-80");
    }

    #[test]
    fn cursor_park_still_falls_back_beyond_union_edge() {
        let host = UnionHost::new();
        // Region at the union's left edge: left-100 = -300 < UX0=-200
        // -> fallback right+100, exactly like the C# `num < 0` branch.
        *host.cursor.lock().unwrap() = Some((UX0 + 10, 0));
        let region = Rect::new(UX0, 0, UX0 + 40, 40);
        capture_with_cursor_park_located(region, &host).unwrap();
        let events = host.events.lock().unwrap();
        assert_eq!(events[0], format!("cursor:{},0", UX0 + 140));
        assert_eq!(events[1], format!("cursor:{},0", UX0 + 10));
    }
}
