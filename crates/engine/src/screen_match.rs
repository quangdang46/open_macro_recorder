//! Port of the screen/image helpers in C# `ScreenCommands.cs`:
//! `ScreenCapture.CaptureWithCursorPark`, `FindPixelCommand.GetPixelColor` /
//! `FindPixel`, and `FindImageCommand.DecodeToRgb24` / `GetBitmapAsBase64` /
//! `SearchBitmap` plus the cursor-to-match formula shared by FIND IMAGE and
//! IF IMAGE. All coordinates are global screen pixels, top-left origin.

use std::collections::HashSet;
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
/// payloads behave exactly as before. Lenient fallbacks mirror
/// C# `Image.FromStream` header/lazy acceptance (AC27, ENG-4
/// remainder): ICO containers (whose PNG entries the `image` crate
/// rejects unless RGBA, and whose BMP entries are bare DIBs), PNGs
/// cut short mid-IDAT (rows decoded before the cut are kept, the
/// rest read black), BMPs with a valid header but a truncated
/// raster (missing rows read black, as GDI+ yields a header-valid
/// bitmap and zero-fills the unread rows), and WMF/EMF metafiles
/// whose only drawing operations blit embedded DIBs (see
/// [`decode_metafile_to_rgb24`]).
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
        .or_else(|| decode_metafile_to_rgb24(encoded))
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
/// Palette argument for DIB decoding: `None` is DIB_RGB_COLORS
/// (colour table holds RGB entries); `Some(palette)` is
/// DIB_PAL_COLORS (colour table holds 16-bit indices into the
/// selected logical palette, or the default palette when
/// `palette` is `None`).
type DibPal<'a> = Option<Option<&'a MetafilePalette>>;

/// Logical palette entries: RGB plus the PALETTEENTRY flags
/// byte (PC_RESERVED gates AnimatePalette).
type MetafilePalette = Vec<([u8; 3], u8)>;

/// Resolve a palette index against the selected palette, or
/// the default palette's 20 static system colours when none is
/// selected. An index the palette does not define fails rather
/// than guessing a colour.
fn resolve_palette_index(palette: Option<&MetafilePalette>, index: u16) -> Option<(u8, u8, u8)> {
    if let Some(palette) = palette {
        let (rgb, _) = palette.get(index as usize)?;
        return Some((rgb[0], rgb[1], rgb[2]));
    }
    // Default palette static colours (indices 0..=9, 246..=255).
    let rgb: [u8; 3] = match index {
        0 => [0, 0, 0],
        1 => [128, 0, 0],
        2 => [0, 128, 0],
        3 => [128, 128, 0],
        4 => [0, 0, 128],
        5 => [128, 0, 128],
        6 => [0, 128, 128],
        7 => [192, 192, 192],
        8 => [192, 220, 192],
        9 => [166, 202, 240],
        246 => [255, 251, 240],
        247 => [160, 160, 164],
        248 => [128, 128, 128],
        249 => [255, 0, 0],
        250 => [0, 255, 0],
        251 => [255, 255, 0],
        252 => [0, 0, 255],
        253 => [255, 0, 255],
        254 => [0, 255, 255],
        255 => [255, 255, 255],
        _ => return None,
    };
    Some((rgb[0], rgb[1], rgb[2]))
}

/// Colour table of a DIB_PAL_COLORS DIB: `count` 16-bit palette
/// indices resolved through `palette`. A truncated table reads
/// index 0 for the missing entries, matching the lenient RGB
/// palette path; an index the palette does not define fails.
fn read_pal_palette(
    dib: &[u8],
    offset: usize,
    count: usize,
    palette: Option<&MetafilePalette>,
) -> Option<Vec<(u8, u8, u8)>> {
    (0..count)
        .map(|i| {
            let index = rd_u16(dib, offset + i * 2).unwrap_or(0);
            resolve_palette_index(palette, index)
        })
        .collect()
}

fn decode_bmp_lenient_dib(dib: &[u8]) -> Option<Rgb24Image> {
    decode_bmp_lenient_dib_pal(dib, None)
}

fn decode_bmp_lenient_dib_pal(dib: &[u8], pal: DibPal) -> Option<Rgb24Image> {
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
        match pal {
            // DIB_PAL_COLORS entries are 16-bit indices even
            // under a core header.
            Some(palette_sel) => {
                palette = read_pal_palette(dib, 12, count, palette_sel)?;
                data_start = 12 + count * 2;
            }
            None => {
                palette = read_palette(dib, 12, count, 3);
                data_start = 12 + count * 3;
            }
        }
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
        match pal {
            Some(palette_sel) => {
                palette =
                    read_pal_palette(dib, header_size as usize + masks_len, count, palette_sel)?;
                data_start = header_size as usize + masks_len + count * 2;
            }
            None => {
                palette = read_palette(dib, header_size as usize + masks_len, count, 4);
                data_start = header_size as usize + masks_len + count * 4;
            }
        }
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

/// One embedded-DIB blit extracted from a metafile: the decoded
/// bitmap plus source/destination rectangles (signed sizes carry
/// mirror flips, as in GDI).
struct MetafileBlit {
    img: Rgb24Image,
    src: (i64, i64, i64, i64),  // x, y, w, h
    dest: (i64, i64, i64, i64), // x, y, w, h (parallelogram bbox when affine)
    op: MetafileOp,
    /// MaskBlt/PlgBlt mask bitmap; `org` is the mask pixel
    /// aligned with the dest (MaskBlt) or source (PlgBlt)
    /// rectangle origin.
    mask: Option<MetafileMask>,
    /// Per-pixel alpha plane (AC_SRC_ALPHA), same dimensions
    /// as `img`, row-major top-down.
    alpha: Option<Vec<u8>>,
    /// Dest parallelogram for PlgBlt and for a blit under a
    /// rotated/sheared world transform; `None` is the plain
    /// dest-rect blit.
    affine: Option<MetafileAffine>,
    /// Current brush paint, the pattern pixel source for
    /// pattern-dependent ROPs (unused otherwise).
    pattern: MetafilePattern,
    /// Stretch-blit mode snapshot at record time
    /// (BLACKONWHITE 1, WHITEONBLACK 2, COLORONCOLOR 3,
    /// HALFTONE 4).
    stretch_mode: u32,
    /// Clip snapshot at record time (device coords).
    clip: Option<MetafileClip>,
}

/// Affine dest parallelogram of a blit: corners (origin,
/// origin + logical width, origin + logical height) in
/// device coordinates, inverse-mapped per dest pixel.
/// `mask_skip` is PlgBlt semantics (mask aligned with the
/// source rect, bit 0 leaves the dest untouched); a rotated
/// MaskBlt instead aligns its mask with the logical dest
/// rect (`dest_size`, absolute logical units) and selects
/// the ROP4 half by the bit. `filter` applies the stretch
/// mode's footprint filtering when the map shrinks the
/// source (PlgBlt and SetDIBitsToDevice sample nearest, as
/// in GDI).
#[derive(Clone, Copy)]
struct MetafileAffine {
    corners: [(i64, i64); 3],
    dest_size: (i64, i64),
    mask_skip: bool,
    filter: bool,
}

/// Brush paint snapshot for a pattern-dependent ROP: the brush
/// plus the bk/text state and brush origin that resolve a
/// hatched or monochrome pattern brush to a per-pixel pattern
/// colour. A hatched brush is only snapshotted under OPAQUE bk
/// mode (see `pattern_for`), so the pattern pixel is always
/// defined.
#[derive(Clone)]
struct MetafilePattern {
    brush: MetafileBrush,
    bk_color: [u8; 3],
    text_color: [u8; 3],
    org: (i64, i64),
}

impl MetafilePattern {
    fn pixel(&self, x: i64, y: i64) -> [u8; 3] {
        // bk mode was validated OPAQUE when the snapshot was
        // taken, so a hatched brush always resolves.
        brush_pixel(
            &self.brush,
            self.bk_color,
            self.text_color,
            2,
            self.org,
            x,
            y,
        )
        .map(|(color, _)| color)
        .unwrap_or([0, 0, 0])
    }
}

/// Monochrome mask bitmap of a MaskBlt/PlgBlt record: 0/1
/// bits, row-major top-down.
struct MetafileMask {
    width: i64,
    height: i64,
    bits: Vec<u8>,
    org: (i64, i64),
}

impl MetafileMask {
    fn bit(&self, x: i64, y: i64) -> Option<bool> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        Some(self.bits[(y * self.width + x) as usize] != 0)
    }
}

/// How one metafile blit combines with the canvas.
#[derive(Clone, Copy)]
enum MetafileOp {
    /// Ternary raster operation (see
    /// [`metafile_rop_supported`]).
    Rop(u32),
    /// MaskBlt ROP4: foreground truth table in bits 16..24
    /// (mask bit 1), background in bits 24..32 (mask bit 0);
    /// the low word is ignored, as in GDI.
    Rop4(u32),
    /// EMR_ALPHABLEND with a constant alpha (AC_SRC_OVER, no
    /// per-pixel alpha).
    Alpha(u8),
    /// EMR_ALPHABLEND with AC_SRC_ALPHA: premultiplied source
    /// with a per-pixel alpha plane, scaled by this constant
    /// alpha.
    AlphaPerPixel(u8),
    /// EMR_TRANSPARENTBLT: source pixels equal to this RGB color
    /// leave the canvas untouched.
    Transparent([u8; 3]),
}

/// SRCCOPY ternary raster operation.
const ROP_SRCCOPY: u32 = 0x00CC_0020;

/// Whether a metafile escape (WMF META_ESCAPE / EMF
/// EMR_EXTESCAPE, MS-WMF MetafileEscapes) cannot affect the
/// raster GDI+ playback produces, so it is skipped: printer
/// queries and configuration, document framing, and plain
/// MFCOMMENT metadata. Anything that could draw, clip,
/// recolour, or feed raw data to a printer (DRAWPATTERNRECT,
/// PASSTHROUGH and the PostScript data escapes,
/// SETCOLORTABLE, SETLINECAP/JOIN/MITERLIMIT, SETPENWIDTH,
/// SETDIBSCALING, EPSPRINTING, EXTTEXTOUT, DOWNLOADFACE,
/// BEGIN/CLIP_TO/END_PATH, channel/header/injection escapes)
/// and every unknown function fail the decode cleanly, as
/// does an MFCOMMENT carrying an embedded EMF
/// (META_ESCAPE_ENHANCED_METAFILE: CommentIdentifier
/// 0x43464D57), whose chunks do draw.
fn metafile_escape_inert(function: u32, data: &[u8]) -> bool {
    if function == 15 {
        // MFCOMMENT: inert unless it is the embedded-EMF form.
        return rd_u32(data, 0) != Some(0x4346_4D57);
    }
    matches!(
        function,
        // NEWFRAME, ABORTDOC, NEXTBAND, GETCOLORTABLE,
        // FLUSHOUT, DRAFTMODE, QUERYESCSUPPORT, SETABORTPROC,
        // STARTDOC, ENDDOC, GETPHYSPAGESIZE,
        // GETPRINTINGOFFSET, GETSCALINGFACTOR, SETCOPYCOUNT,
        // SETPAPERSOURCE, GETTECHNOLOGY, BANDINFO,
        // GETVECTORPENSIZE, GETVECTORBRUSHSIZE,
        // ENABLEDUPLEX, GETSETPAPERBINS, GETSETPRINTORIENT,
        // ENUMPAPERBINS, ENUMPAPERMETRICS,
        // GETSETPAPERMETRICS, POSTSCRIPT_IGNORE, MOUSETRAILS.
        1 | 2 | 3 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 17 | 18 | 20 | 24 | 26 | 27
            | 28 | 29 | 30 | 31 | 34 | 35 | 38 | 39
            // GETEXTENDEDTEXTMETRICS, GETPAIRKERNTABLE,
            // GETFACENAME, QUERYDIBSUPPORT, OPEN_CHANNEL,
            // CLOSE_CHANNEL, POSTSCRIPT_IDENTIFY,
            // CHECKJPEGFORMAT, CHECKPNGFORMAT,
            // GET_PS_FEATURESETTING.
            | 256 | 257 | 513 | 3073 | 4110 | 4112 | 4117 | 4119 | 4120 | 4121
    )
}

/// Ternary ROPs reproduced (MS-WMF TernaryRasterOperation):
/// the pattern-free set (SRCCOPY, SRCPAINT, SRCAND, SRCINVERT,
/// SRCERASE, NOTSRCCOPY, NOTSRCERASE, MERGEPAINT, DSTINVERT,
/// BLACKNESS, WHITENESS) plus the pattern-dependent set
/// (MERGECOPY, PATCOPY, PATINVERT, PATPAINT), whose pattern
/// pixel is the current solid/hatched/pattern brush paint. A
/// pattern ROP with a null brush (or a hatched brush under
/// TRANSPARENT bk mode) still fails the decode.
fn metafile_rop_supported(rop: u32) -> bool {
    matches!(
        rop,
        0x00CC_0020
            | 0x00EE_0086
            | 0x0088_00C6
            | 0x0066_0046
            | 0x0044_0328
            | 0x0033_0008
            | 0x0011_00A6
            | 0x00BB_0226
            | 0x0055_0009
            | 0x0000_0042
            | 0x00FF_0062
            | 0x00C0_00CA
            | 0x00F0_0021
            | 0x005A_0049
            | 0x00FB_0A09
    )
}

/// Whether a supported ROP reads the source bitmap at all
/// (DSTINVERT / BLACKNESS / WHITENESS / PATCOPY / PATINVERT do
/// not, so their records may carry no DIB).
fn metafile_rop_needs_source(rop: u32) -> bool {
    !matches!(
        rop,
        0x0055_0009 | 0x0000_0042 | 0x00FF_0062 | 0x00F0_0021 | 0x005A_0049
    )
}

/// Whether a supported ROP reads the brush pattern.
fn metafile_rop_needs_pattern(rop: u32) -> bool {
    matches!(rop, 0x00C0_00CA | 0x00F0_0021 | 0x005A_0049 | 0x00FB_0A09)
}

/// Whether a ROP truth table is one of the supported set
/// (the high byte of the supported ternary ROPs). MaskBlt
/// ROP4 halves carry only truth tables, so they validate
/// against this.
fn metafile_rop_table_supported(table: u8) -> bool {
    matches!(
        table,
        0xCC | 0xEE
            | 0x88
            | 0x66
            | 0x44
            | 0x33
            | 0x11
            | 0xBB
            | 0x55
            | 0x00
            | 0xFF
            | 0xC0
            | 0xF0
            | 0x5A
            | 0xFB
    )
}

/// Whether a ROP truth table's result depends on the source
/// (bit `(P<<2)|(S<<1)|D` varies with S for some P, D).
fn metafile_rop_table_needs_source(table: u8) -> bool {
    (0..4).any(|pd| {
        let p = (pd >> 1) & 1;
        let d = pd & 1;
        ((table >> ((p << 2) | d)) & 1) != ((table >> ((p << 2) | 2 | d)) & 1)
    })
}

/// Whether a ROP truth table's result depends on the pattern.
fn metafile_rop_table_needs_pattern(table: u8) -> bool {
    (0..4).any(|sd| ((table >> sd) & 1) != ((table >> (4 | sd)) & 1))
}

/// Apply a ROP truth table per channel (see
/// [`apply_metafile_rop`]).
fn apply_metafile_rop_table(table: u8, pattern: u8, src: u8, dest: u8) -> u8 {
    let mut out = 0u8;
    for bit in 0..8 {
        let p = (pattern >> bit) & 1;
        let s = (src >> bit) & 1;
        let d = (dest >> bit) & 1;
        out |= ((table >> ((p << 2) | (s << 1) | d)) & 1) << bit;
    }
    out
}

/// Apply a ternary ROP per channel. The high byte is the truth
/// table: bit `(P<<2)|(S<<1)|D` is the result bit for
/// pattern/source/dest bits P/S/D.
fn apply_metafile_rop(rop: u32, pattern: u8, src: u8, dest: u8) -> u8 {
    apply_metafile_rop_table((rop >> 16) as u8, pattern, src, dest)
}

fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}
fn rd_i16(b: &[u8], off: usize) -> Option<i16> {
    rd_u16(b, off).map(|v| v as i16)
}
fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn rd_i32(b: &[u8], off: usize) -> Option<i32> {
    rd_u32(b, off).map(|v| v as i32)
}

/// Decode a bare DIB (BITMAPINFO + bits) extracted from a metafile
/// record. `BI_JPEG`/`BI_PNG` compression (allowed in EMF bitmap
/// records) carries a JPEG/PNG stream instead of pixels.
fn decode_metafile_dib(dib: &[u8], pal: DibPal) -> Option<Rgb24Image> {
    if dib.len() >= 40 {
        let header_size = rd_u32(dib, 0)? as usize;
        let compression = rd_u32(dib, 16)?;
        if matches!(compression, 4 | 5) && matches!(header_size, 40 | 108 | 124) {
            let stream = dib.get(header_size..)?;
            if stream.starts_with(b"\x89PNG") || stream.starts_with(b"\xFF\xD8") {
                return decode_to_rgb24(stream);
            }
            return None;
        }
    }
    decode_bmp_lenient_dib_pal(dib, pal)
}

/// Byte length of BITMAPINFO (header + masks + palette) for the
/// DIB header in `bmi`, mirroring [`decode_bmp_lenient_dib`]'s
/// data-start computation. EMF records store BMI and bits as
/// separate buffers, so the BMI is padded/truncated to this length
/// before the bits are appended to rebuild a contiguous DIB.
fn dib_info_len(bmi: &[u8], pal_colors: bool) -> Option<usize> {
    let header_size = rd_u32(bmi, 0)?;
    if header_size == 12 {
        let bpp = rd_u16(bmi, 10)? as u32;
        let count = if bpp <= 8 { 1usize << bpp } else { 0 };
        Some(12 + count * if pal_colors { 2 } else { 3 })
    } else if matches!(header_size, 40 | 108 | 124) {
        if bmi.len() < 40 {
            return None;
        }
        let bpp = rd_u16(bmi, 14)? as u32;
        let compression = rd_u32(bmi, 16)?;
        let colors_used = rd_u32(bmi, 32)?;
        let count = if bpp <= 8 {
            if colors_used == 0 {
                1usize << bpp
            } else {
                (colors_used as usize).min(1usize << bpp)
            }
        } else {
            0
        };
        let masks_len = if compression == 3 && matches!(bpp, 16 | 32) && header_size < 108 {
            12
        } else {
            0
        };
        Some(header_size as usize + masks_len + count * if pal_colors { 2 } else { 4 })
    } else {
        None
    }
}

/// Extract and decode the DIB from an EMF bitmap record's separate
/// BMI/bits buffers (offsets are from the record start).
fn decode_emf_dib(
    record: &[u8],
    off_bmi: u32,
    cb_bmi: u32,
    off_bits: u32,
    cb_bits: u32,
    pal: DibPal,
) -> Option<Rgb24Image> {
    if cb_bmi == 0 || cb_bits == 0 {
        return None; // no source bitmap (pattern-only ROP form)
    }
    let bmi = record.get(off_bmi as usize..(off_bmi as usize).checked_add(cb_bmi as usize)?)?;
    let bits = record.get(off_bits as usize..(off_bits as usize).checked_add(cb_bits as usize)?)?;
    if bmi.len() >= 40 && matches!(rd_u32(bmi, 16)?, 4 | 5) {
        // BI_JPEG / BI_PNG: the bits buffer is the encoded stream.
        if bits.starts_with(b"\x89PNG") || bits.starts_with(b"\xFF\xD8") {
            return decode_to_rgb24(bits);
        }
        return None;
    }
    let info_len = dib_info_len(bmi, pal.is_some())?;
    let mut dib = Vec::with_capacity(info_len + bits.len());
    dib.extend_from_slice(&bmi[..bmi.len().min(info_len)]);
    dib.resize(info_len, 0); // short palette reads black, as lenient BMP
    dib.extend_from_slice(bits);
    decode_bmp_lenient_dib_pal(&dib, pal)
}

/// A SetDIBitsToDevice scanline band: the decoded bits buffer,
/// which holds only scans `start_scan..start_scan + scans` of
/// the full DIB. Scan lines are numbered from the DIB origin —
/// scan 0 is the bottom row of a bottom-up DIB and the top row
/// of a top-down one — and the bits array holds them in scan
/// order, so decoding it as a DIB of height `scans` (same
/// orientation) yields exactly the band's rows.
struct MetafileBandDib {
    img: Rgb24Image,
    full_height: i64,
    top_down: bool,
    start_scan: i64,
    scans: i64,
}

/// (full height, top-down) from a DIB header; core headers are
/// always bottom-up.
fn dib_header_height(bmi: &[u8]) -> Option<(i64, bool)> {
    match rd_u32(bmi, 0)? {
        12 => {
            let h = rd_u16(bmi, 6)? as i64;
            (h > 0).then_some((h, false))
        }
        40 | 108 | 124 => {
            let h = rd_i32(bmi, 8)? as i64;
            (h != 0).then_some((h.abs(), h < 0))
        }
        _ => None,
    }
}

/// Rewrite a DIB header's height to a band of `scans` rows,
/// keeping the orientation, so the lenient decoder reads the
/// band bits as a complete (shorter) DIB.
fn patch_dib_height(bmi: &mut [u8], scans: i64, top_down: bool) {
    if rd_u32(bmi, 0) == Some(12) {
        bmi[6..8].copy_from_slice(&(scans as u16).to_le_bytes());
    } else {
        let h = if top_down { -scans } else { scans } as i32;
        bmi[8..12].copy_from_slice(&h.to_le_bytes());
    }
}

/// The part of a requested band that lies inside the DIB, as
/// (start_scan, scans); `None` when the band is empty (no
/// scans, or starting past the last scan line), which GDI
/// draws as a no-op. Scans past the end of the DIB are dropped:
/// the bits array cannot hold rows the DIB does not have.
fn effective_band(full_height: i64, start_scan: i64, scans: i64) -> Option<(i64, i64)> {
    if scans <= 0 || start_scan < 0 || start_scan >= full_height {
        return None;
    }
    Some((start_scan, scans.min(full_height - start_scan)))
}

/// Whether a DIB header carries a BI_JPEG/BI_PNG stream, whose
/// bits are a whole encoded image rather than scan lines, so a
/// partial band of it cannot be reproduced.
fn dib_is_jpeg_png(bmi: &[u8]) -> bool {
    bmi.len() >= 40 && matches!(rd_u32(bmi, 16), Some(4 | 5))
}

/// Decode the scanline band of an EMR_SETDIBITSTODEVICE record.
/// The outer `None` is a malformed/unsupported record; the
/// inner `None` is an empty band (a no-op draw).
fn decode_emf_dib_band(
    record: &[u8],
    off_bmi: u32,
    cb_bmi: u32,
    off_bits: u32,
    cb_bits: u32,
    pal: DibPal,
    start_scan: u32,
    scans: u32,
) -> Option<Option<MetafileBandDib>> {
    if cb_bmi == 0 || cb_bits == 0 {
        return None;
    }
    let bmi = record.get(off_bmi as usize..(off_bmi as usize).checked_add(cb_bmi as usize)?)?;
    let (full_height, top_down) = dib_header_height(bmi)?;
    if dib_is_jpeg_png(bmi) {
        if start_scan != 0 || (scans as i64) < full_height {
            return None; // partial band of an encoded stream
        }
        let img = decode_emf_dib(record, off_bmi, cb_bmi, off_bits, cb_bits, pal)?;
        let height = img.height as i64;
        return Some(Some(MetafileBandDib {
            img,
            full_height: height,
            top_down,
            start_scan: 0,
            scans: height,
        }));
    }
    let Some((start_scan, scans)) = effective_band(full_height, start_scan as i64, scans as i64)
    else {
        return Some(None);
    };
    let bits = record.get(off_bits as usize..(off_bits as usize).checked_add(cb_bits as usize)?)?;
    let info_len = dib_info_len(bmi, pal.is_some())?;
    let mut dib = Vec::with_capacity(info_len + bits.len());
    dib.extend_from_slice(&bmi[..bmi.len().min(info_len)]);
    dib.resize(info_len, 0); // short palette reads black, as lenient BMP
    patch_dib_height(&mut dib, scans, top_down);
    dib.extend_from_slice(bits);
    let img = decode_bmp_lenient_dib_pal(&dib, pal)?;
    Some(Some(MetafileBandDib {
        img,
        full_height,
        top_down,
        start_scan,
        scans,
    }))
}

/// Decode the scanline band of a WMF META_SETDIBTODEV record,
/// whose DIB is contiguous after the parameters. Same
/// outer/inner `None` convention as [`decode_emf_dib_band`];
/// negative scan fields are malformed (the API takes UINTs).
fn decode_wmf_dib_band(
    dib: &[u8],
    pal: DibPal,
    start_scan: i64,
    scans: i64,
) -> Option<Option<MetafileBandDib>> {
    if start_scan < 0 || scans < 0 {
        return None;
    }
    let (full_height, top_down) = dib_header_height(dib)?;
    if dib_is_jpeg_png(dib) {
        if start_scan != 0 || scans < full_height {
            return None; // partial band of an encoded stream
        }
        let img = decode_metafile_dib(dib, pal)?;
        let height = img.height as i64;
        return Some(Some(MetafileBandDib {
            img,
            full_height: height,
            top_down,
            start_scan: 0,
            scans: height,
        }));
    }
    let Some((start_scan, scans)) = effective_band(full_height, start_scan, scans) else {
        return Some(None);
    };
    let mut owned = dib.to_vec();
    patch_dib_height(&mut owned, scans, top_down);
    let img = decode_metafile_dib(&owned, pal)?;
    Some(Some(MetafileBandDib {
        img,
        full_height,
        top_down,
        start_scan,
        scans,
    }))
}

/// Source rect (inside the band image) and logical dest rect
/// for a SetDIBitsToDevice band copy, or `None` when the band
/// and the source rectangle do not intersect (a no-op draw).
/// `y_src` is measured from the DIB origin like the scan
/// numbers, so the source rectangle covers scans
/// `y_src..y_src + cy` in both orientations; only the rows the
/// band actually holds are drawn, at their offset inside the
/// destination rectangle.
fn dib_band_geometry(
    band: &MetafileBandDib,
    x_dest: i64,
    y_dest: i64,
    x_src: i64,
    y_src: i64,
    cx: i64,
    cy: i64,
) -> Option<((i64, i64, i64, i64), (i64, i64, i64, i64))> {
    let lo = y_src.max(band.start_scan).max(0);
    let hi = (y_src + cy)
        .min(band.start_scan + band.scans)
        .min(band.full_height);
    if hi <= lo {
        return None;
    }
    let height = hi - lo;
    let (src_y, dest_y) = if band.top_down {
        // Scan lo is the topmost drawn row.
        (lo - band.start_scan, y_dest + (lo - y_src))
    } else {
        // Scan hi - 1 is the topmost drawn row; in the band
        // image it sits scans - (hi - start) rows down.
        (
            band.start_scan + band.scans - hi,
            y_dest + (y_src + cy - hi),
        )
    };
    Some(((x_src, src_y, cx, height), (x_dest, dest_y, cx, height)))
}

/// Extract the mask bitmap of an EMR_MASKBLT / EMR_PLGBLT
/// record. The outer `None` is a malformed record; the inner
/// `None` is an absent mask (both buffers empty), which GDI
/// treats as an all-ones mask. A present mask must be a 1bpp
/// uncompressed DIB; its colour table is irrelevant (the bits
/// are the mask), so DIB_PAL_COLORS usage is accepted as-is.
fn decode_emf_mask(
    record: &[u8],
    usage: u32,
    off_bmi: u32,
    cb_bmi: u32,
    off_bits: u32,
    cb_bits: u32,
    org: (i64, i64),
) -> Option<Option<MetafileMask>> {
    if cb_bmi == 0 && cb_bits == 0 {
        return Some(None);
    }
    if usage > 1 || cb_bmi == 0 || cb_bits == 0 {
        return None;
    }
    let bmi = record.get(off_bmi as usize..(off_bmi as usize).checked_add(cb_bmi as usize)?)?;
    let bits = record.get(off_bits as usize..(off_bits as usize).checked_add(cb_bits as usize)?)?;
    let (width, height, bottom_up) = match rd_u32(bmi, 0)? {
        12 if rd_u16(bmi, 10)? == 1 => (rd_u16(bmi, 4)? as i64, rd_u16(bmi, 6)? as i64, true),
        40 | 108 | 124 if rd_u16(bmi, 14)? == 1 && rd_u32(bmi, 16)? == 0 => {
            let h = rd_i32(bmi, 8)? as i64;
            (rd_i32(bmi, 4)? as i64, h.abs(), h > 0)
        }
        _ => return None,
    };
    if width <= 0 || height <= 0 || width * height > LENIENT_BMP_MAX_PIXELS {
        return None;
    }
    let stride = ((width + 31) / 32 * 4) as usize;
    // The mask bits must actually be present; zero-filling a
    // truncated mask would invent background pixels.
    if bits.len() < stride * (height as usize - 1) + (width as usize).div_ceil(8) {
        return None;
    }
    let mut out = vec![0u8; (width * height) as usize];
    for row in 0..height {
        let src_row = if bottom_up { height - 1 - row } else { row } as usize;
        let line = &bits[src_row * stride..];
        for col in 0..width {
            out[(row * width + col) as usize] = (line[col as usize / 8] >> (7 - col % 8)) & 1;
        }
    }
    Some(Some(MetafileMask {
        width,
        height,
        bits: out,
        org,
    }))
}

/// Per-pixel alpha plane of a 32bpp EMF source DIB
/// (AC_SRC_ALPHA), row-major top-down, matching the RGB image
/// [`decode_emf_dib`] returns for the same buffers. BI_RGB
/// stores alpha in the fourth byte; BI_BITFIELDS takes it from
/// the V4/V5 alpha mask (a 40-byte header has none, so the
/// source is opaque). Rows past a truncated bits buffer read
/// alpha 0, matching the lenient RGB path's black rows.
fn decode_emf_dib_alpha(
    record: &[u8],
    off_bmi: u32,
    cb_bmi: u32,
    off_bits: u32,
    cb_bits: u32,
) -> Option<Vec<u8>> {
    let bmi = record.get(off_bmi as usize..(off_bmi as usize).checked_add(cb_bmi as usize)?)?;
    let bits = record.get(off_bits as usize..(off_bits as usize).checked_add(cb_bits as usize)?)?;
    let header_size = rd_u32(bmi, 0)?;
    if !matches!(header_size, 40 | 108 | 124) || rd_u16(bmi, 14)? != 32 {
        return None; // AC_SRC_ALPHA requires a 32bpp source
    }
    let compression = rd_u32(bmi, 16)?;
    if !matches!(compression, 0 | 3) {
        return None;
    }
    let width = rd_i32(bmi, 4)? as i64;
    let height_signed = rd_i32(bmi, 8)? as i64;
    let height = height_signed.abs();
    if width <= 0 || height <= 0 || width * height > LENIENT_BMP_MAX_PIXELS {
        return None;
    }
    let alpha_mask = if compression == 3 && header_size >= 108 {
        rd_u32(bmi, 52).unwrap_or(0)
    } else if compression == 3 {
        0
    } else {
        0xFF00_0000
    };
    let stride = (width * 4) as usize;
    let mut alpha = vec![0u8; (width * height) as usize];
    for row in 0..height {
        let src_row = if height_signed < 0 {
            row
        } else {
            height - 1 - row
        } as usize;
        let line = bits.get(src_row * stride..).unwrap_or(&[]);
        for col in 0..width as usize {
            let o = col * 4;
            let v = u32::from_le_bytes([
                line.get(o).copied().unwrap_or(0),
                line.get(o + 1).copied().unwrap_or(0),
                line.get(o + 2).copied().unwrap_or(0),
                line.get(o + 3).copied().unwrap_or(0),
            ]);
            alpha[row as usize * width as usize + col] = if alpha_mask == 0 {
                255
            } else {
                extract_channel(v, alpha_mask)
            };
        }
    }
    Some(alpha)
}

/// Dummy source for ROPs that never read it (DSTINVERT /
/// BLACKNESS / WHITENESS records may carry no DIB at all).
fn metafile_dummy_img() -> Rgb24Image {
    Rgb24Image {
        width: 1,
        height: 1,
        rgb24: vec![0, 0, 0],
    }
}

/// Source-pixel span one dest pixel covers on one axis under
/// a filtering stretch mode: `(start, end, lo, hi)` with
/// start..=end the image pixels the continuous footprint
/// `[lo, hi)` overlaps (clamped to the image; `None` when it
/// misses entirely). An axis that does not shrink keeps the
/// single nearest pixel, as GDI eliminates no pixels there.
fn metafile_stretch_axis(
    src_o: i64,
    src_s: i64,
    dest_o: i64,
    dest_s: i64,
    d: i64,
    img_len: i64,
) -> Option<(i64, i64, f64, f64)> {
    if src_s.abs() <= dest_s {
        let c = src_o + (((d - dest_o) * 2 + 1) * src_s).div_euclid(2 * dest_s);
        if c < 0 || c >= img_len {
            return None;
        }
        return Some((c, c, c as f64, c as f64 + 1.0));
    }
    let a = src_o as f64 + (d - dest_o) as f64 * src_s as f64 / dest_s as f64;
    let b = src_o as f64 + (d - dest_o + 1) as f64 * src_s as f64 / dest_s as f64;
    let (lo, hi) = (a.min(b), a.max(b));
    let start = (lo.floor() as i64).max(0);
    let end = (hi.ceil() as i64 - 1).min(img_len - 1);
    if start > end {
        return None;
    }
    Some((start, end, lo, hi))
}

/// Filtered source pixel (and per-pixel alpha, when the blit
/// carries an alpha plane) for dest pixel `(dx, dy)` under
/// BLACKONWHITE (1: bitwise AND of the footprint, preserving
/// black), WHITEONBLACK (2: OR, preserving white), or
/// HALFTONE (4: area-weighted average of the footprint — an
/// approximation of GDI's halftone blocks, exact for whole
/// pixel ratios). `None` when the footprint misses the image.
fn metafile_stretch_pixel(b: &MetafileBlit, dx: i64, dy: i64) -> Option<([u8; 3], Option<u8>)> {
    let (x0, x1, xlo, xhi) =
        metafile_stretch_axis(b.src.0, b.src.2, b.dest.0, b.dest.2, dx, b.img.width as i64)?;
    let (y0, y1, ylo, yhi) = metafile_stretch_axis(
        b.src.1,
        b.src.3,
        b.dest.1,
        b.dest.3,
        dy,
        b.img.height as i64,
    )?;
    let mut and = [255u8; 3];
    let mut or = [0u8; 3];
    let (mut and_a, mut or_a) = (255u8, 0u8);
    let mut sum = [0f64; 3];
    let (mut sum_a, mut wsum) = (0f64, 0f64);
    for sy in y0..=y1 {
        let wy = (yhi.min(sy as f64 + 1.0) - ylo.max(sy as f64)).max(0.0);
        for sx in x0..=x1 {
            let wx = (xhi.min(sx as f64 + 1.0) - xlo.max(sx as f64)).max(0.0);
            let w = wx * wy;
            let idx = (sy * b.img.width as i64 + sx) as usize;
            for c in 0..3 {
                let v = b.img.rgb24[idx * 3 + c];
                and[c] &= v;
                or[c] |= v;
                sum[c] += v as f64 * w;
            }
            if let Some(plane) = &b.alpha {
                let a = plane[idx];
                and_a &= a;
                or_a |= a;
                sum_a += a as f64 * w;
            }
            wsum += w;
        }
    }
    let avg = |s: f64| (s / wsum + 0.5).floor().clamp(0.0, 255.0) as u8;
    Some(match b.stretch_mode {
        1 => (and, b.alpha.as_ref().map(|_| and_a)),
        2 => (or, b.alpha.as_ref().map(|_| or_a)),
        _ => (
            [avg(sum[0]), avg(sum[1]), avg(sum[2])],
            b.alpha.as_ref().map(|_| avg(sum_a)),
        ),
    })
}

/// Filtered source pixel for an affine blit at parallelogram
/// coordinates `(u, v)` (pixel centre), under the same
/// stretch modes as [`metafile_stretch_pixel`]: the device
/// pixel's footprint in source space is the parallelogram
/// the inverse Jacobian maps the unit square to, approximated
/// by its axis-aligned bounding box (exact for a 90-degree
/// rotation, where the footprint stays axis-aligned). An
/// axis that does not shrink keeps the single nearest pixel.
fn metafile_affine_stretch_pixel(
    b: &MetafileBlit,
    affine: &MetafileAffine,
    u: f64,
    v: f64,
) -> Option<([u8; 3], Option<u8>)> {
    let [p0, p1, p2] = affine.corners;
    let (ax, ay) = ((p1.0 - p0.0) as f64, (p1.1 - p0.1) as f64);
    let (bx, by) = ((p2.0 - p0.0) as f64, (p2.1 - p0.1) as f64);
    let det = ax * by - ay * bx;
    if det == 0.0 {
        return None;
    }
    // Source-space offset per device pixel step, per axis.
    let dsx = |dx: f64, dy: f64| (dx * by - dy * bx) / det * b.src.2 as f64;
    let dsy = |dx: f64, dy: f64| (ax * dy - ay * dx) / det * b.src.3 as f64;
    let hx = 0.5 * (dsx(1.0, 0.0).abs() + dsx(0.0, 1.0).abs());
    let hy = 0.5 * (dsy(1.0, 0.0).abs() + dsy(0.0, 1.0).abs());
    let (cx, cy) = (
        b.src.0 as f64 + u * b.src.2 as f64,
        b.src.1 as f64 + v * b.src.3 as f64,
    );
    // An axis eliminates source pixels only when the source
    // extent exceeds the dest edge's device length; the
    // other axis keeps the single nearest pixel, as the
    // rect-blit filtering does (the footprint bbox alone
    // would widen it under shear).
    let shrink_x = (b.src.2 as f64).abs() > (ax * ax + ay * ay).sqrt() * (1.0 + 1e-9);
    let shrink_y = (b.src.3 as f64).abs() > (bx * bx + by * by).sqrt() * (1.0 + 1e-9);
    let axis = |c: f64, h: f64, shrink: bool, img_len: i64| -> Option<(i64, i64, f64, f64)> {
        let (lo, hi) = if !shrink || 2.0 * h <= 1.0 {
            (c.floor(), c.floor() + 1.0)
        } else {
            (c - h, c + h)
        };
        let start = (lo.floor() as i64).max(0);
        let end = (hi.ceil() as i64 - 1).min(img_len - 1);
        (start <= end).then_some((start, end, lo, hi))
    };
    let (x0, x1, xlo, xhi) = axis(cx, hx, shrink_x, b.img.width as i64)?;
    let (y0, y1, ylo, yhi) = axis(cy, hy, shrink_y, b.img.height as i64)?;
    let mut and = [255u8; 3];
    let mut or = [0u8; 3];
    let (mut and_a, mut or_a) = (255u8, 0u8);
    let mut sum = [0f64; 3];
    let (mut sum_a, mut wsum) = (0f64, 0f64);
    for sy in y0..=y1 {
        let wy = (yhi.min(sy as f64 + 1.0) - ylo.max(sy as f64)).max(0.0);
        for sx in x0..=x1 {
            let wx = (xhi.min(sx as f64 + 1.0) - xlo.max(sx as f64)).max(0.0);
            let w = wx * wy;
            let idx = (sy * b.img.width as i64 + sx) as usize;
            for c in 0..3 {
                let val = b.img.rgb24[idx * 3 + c];
                and[c] &= val;
                or[c] |= val;
                sum[c] += val as f64 * w;
            }
            if let Some(plane) = &b.alpha {
                let a = plane[idx];
                and_a &= a;
                or_a |= a;
                sum_a += a as f64 * w;
            }
            wsum += w;
        }
    }
    let avg = |s: f64| (s / wsum + 0.5).floor().clamp(0.0, 255.0) as u8;
    Some(match b.stretch_mode {
        1 => (and, b.alpha.as_ref().map(|_| and_a)),
        2 => (or, b.alpha.as_ref().map(|_| or_a)),
        _ => (
            [avg(sum[0]), avg(sum[1]), avg(sum[2])],
            b.alpha.as_ref().map(|_| avg(sum_a)),
        ),
    })
}

/// Composite drawing operations, in record order, onto a black
/// canvas. `canvas` is (x, y, w, h) in destination coordinates
/// (EMF header bounds, WMF placeable frame); without it the
/// canvas is the union of the drawing bounds. With
/// `expand_canvas` (WMF placeable frame) drawing outside the
/// frame grows the canvas instead of clipping, matching the
/// lenient stance elsewhere; EMF keeps its strict bounds.
/// Blit scaling follows the DC stretch mode snapshotted into
/// each blit (see [`metafile_stretch_pixel`]); COLORONCOLOR
/// and PlgBlt sample nearest-neighbour.
fn composite_metafile_draws(
    draws: Vec<MetafileDraw>,
    canvas: Option<(i64, i64, i64, i64)>,
    expand_canvas: bool,
) -> Option<Rgb24Image> {
    if draws.is_empty() {
        return None;
    }
    // Normalize negative blit dest sizes into origin + source flip.
    let mut norm: Vec<MetafileDraw> = Vec::with_capacity(draws.len());
    for draw in draws {
        match draw {
            MetafileDraw::Blit(mut b) => {
                if b.dest.2 == 0 || b.dest.3 == 0 || b.src.2 == 0 || b.src.3 == 0 {
                    return None;
                }
                if b.dest.2 < 0 {
                    if let Some(mask) = &mut b.mask {
                        mask.org.0 += b.dest.2;
                    }
                    b.dest.0 += b.dest.2;
                    b.dest.2 = -b.dest.2;
                    b.src.0 += b.src.2;
                    b.src.2 = -b.src.2;
                }
                if b.dest.3 < 0 {
                    if let Some(mask) = &mut b.mask {
                        mask.org.1 += b.dest.3;
                    }
                    b.dest.1 += b.dest.3;
                    b.dest.3 = -b.dest.3;
                    b.src.1 += b.src.3;
                    b.src.3 = -b.src.3;
                }
                norm.push(MetafileDraw::Blit(b));
            }
            shape => norm.push(shape),
        }
    }
    let union = |seed: Option<(i64, i64, i64, i64)>| -> Option<(i64, i64, i64, i64)> {
        let bounds: Vec<(i64, i64, i64, i64)> = norm
            .iter()
            .map(|d| d.bounds())
            .filter(|b| b.2 > 0 && b.3 > 0)
            .chain(seed)
            .collect();
        let x0 = bounds.iter().map(|b| b.0).min()?;
        let y0 = bounds.iter().map(|b| b.1).min()?;
        let x1 = bounds.iter().map(|b| b.0 + b.2).max()?;
        let y1 = bounds.iter().map(|b| b.1 + b.3).max()?;
        Some((x0, y0, x1 - x0, y1 - y0))
    };
    let (cx, cy, cw, ch) = match canvas {
        Some(c) if c.2 > 0 && c.3 > 0 && c.2 * c.3 <= LENIENT_BMP_MAX_PIXELS => {
            if expand_canvas {
                union(Some(c))?
            } else {
                c
            }
        }
        _ => union(None)?,
    };
    if cw <= 0 || ch <= 0 || cw * ch > LENIENT_BMP_MAX_PIXELS {
        return None;
    }
    let mut rgb24 = vec![0u8; (cw * ch * 3) as usize];
    for draw in &norm {
        let b = match draw {
            MetafileDraw::Shape(shape) => {
                rasterize_metafile_shape(shape, &mut rgb24, (cx, cy, cw, ch))?;
                continue;
            }
            MetafileDraw::Blit(b) => b,
        };
        // Clip the dest rect to the canvas before iterating, so a
        // hostile dest size cannot force unbounded work.
        let dx0 = b.dest.0.max(cx);
        let dy0 = b.dest.1.max(cy);
        let dx1 = (b.dest.0 + b.dest.2).min(cx + cw);
        let dy1 = (b.dest.1 + b.dest.3).min(cy + ch);
        // Source-free ROPs (DSTINVERT/BLACKNESS/WHITENESS/
        // PATCOPY/PATINVERT, or a ROP4 whose halves are both
        // source-free) may carry a dummy 1x1 image; their
        // source pixel is never read.
        let no_source = match b.op {
            MetafileOp::Rop(rop) => !metafile_rop_needs_source(rop),
            MetafileOp::Rop4(rop4) => {
                !metafile_rop_table_needs_source((rop4 >> 16) as u8)
                    && !metafile_rop_table_needs_source((rop4 >> 24) as u8)
            }
            _ => false,
        };
        // Filtering stretch modes visit the whole source
        // footprint per dest pixel; cap that work so a hostile
        // shrink ratio cannot force unbounded filtering (the
        // decode fails cleanly instead).
        if !no_source && matches!(b.stretch_mode, 1 | 2 | 4) {
            let footprint = match &b.affine {
                // Source pixels per device pixel of the
                // parallelogram, plus the footprint border.
                Some(affine) if affine.filter => {
                    let [p0, p1, p2] = affine.corners;
                    let det = ((p1.0 - p0.0) * (p2.1 - p0.1) - (p1.1 - p0.1) * (p2.0 - p0.0))
                        .abs()
                        .max(1) as i128;
                    (b.src.2.abs() as i128 * b.src.3.abs() as i128) / det + 4
                }
                Some(_) => 1,
                None => {
                    let fx = if b.src.2.abs() > b.dest.2 {
                        b.src.2.abs() / b.dest.2 + 2
                    } else {
                        1
                    };
                    let fy = if b.src.3.abs() > b.dest.3 {
                        b.src.3.abs() / b.dest.3 + 2
                    } else {
                        1
                    };
                    fx as i128 * fy as i128
                }
            };
            let visits = (dx1 - dx0).max(0) as i128 * (dy1 - dy0).max(0) as i128 * footprint;
            if visits > 1 << 28 {
                return None;
            }
        }
        for dy in dy0..dy1 {
            for dx in dx0..dx1 {
                if let Some(clip) = &b.clip {
                    if !clip_contains(clip, dx, dy) {
                        continue;
                    }
                }
                // Source pixel and mask bit for this dest pixel.
                // Rect blits scale the source rect onto the dest
                // rect; an affine blit (PlgBlt, or a dest rect
                // under a rotated/sheared transform) inverse-maps
                // the pixel centre through the parallelogram.
                let (sx, sy, mask_bit, affine_uv) = if let Some(affine) = &b.affine {
                    let [p0, p1, p2] = affine.corners;
                    let (ax, ay) = ((p1.0 - p0.0) as f64, (p1.1 - p0.1) as f64);
                    let (bx, by) = ((p2.0 - p0.0) as f64, (p2.1 - p0.1) as f64);
                    let det = ax * by - ay * bx;
                    if det == 0.0 {
                        return None; // degenerate parallelogram
                    }
                    let (px, py) = (dx as f64 + 0.5 - p0.0 as f64, dy as f64 + 0.5 - p0.1 as f64);
                    let u = (px * by - py * bx) / det;
                    let v = (ax * py - ay * px) / det;
                    if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                        continue; // outside the parallelogram
                    }
                    let iu = (u * b.src.2 as f64).floor() as i64;
                    let iv = (v * b.src.3 as f64).floor() as i64;
                    let mask_bit = match &b.mask {
                        Some(mask) if affine.mask_skip => {
                            Some(mask.bit(mask.org.0 + iu, mask.org.1 + iv)?)
                        }
                        // Rotated MaskBlt: the mask aligns with
                        // the logical dest rect.
                        Some(mask) => Some(mask.bit(
                            mask.org.0 + (u * affine.dest_size.0 as f64).floor() as i64,
                            mask.org.1 + (v * affine.dest_size.1 as f64).floor() as i64,
                        )?),
                        None => None,
                    };
                    (b.src.0 + iu, b.src.1 + iv, mask_bit, Some((u, v)))
                } else {
                    let sx =
                        b.src.0 + (((dx - b.dest.0) * 2 + 1) * b.src.2).div_euclid(2 * b.dest.2);
                    let sy =
                        b.src.1 + (((dy - b.dest.1) * 2 + 1) * b.src.3).div_euclid(2 * b.dest.3);
                    let mask_bit = match &b.mask {
                        Some(mask) => {
                            Some(mask.bit(mask.org.0 + dx - b.dest.0, mask.org.1 + dy - b.dest.1)?)
                        }
                        None => None,
                    };
                    (sx, sy, mask_bit, None)
                };
                // PlgBlt mask bit 0 leaves the dest untouched.
                if b.affine.is_some_and(|a| a.mask_skip) && mask_bit == Some(false) {
                    continue;
                }
                let d = (((dy - cy) * cw + (dx - cx)) * 3) as usize;
                // Filtering stretch modes combine the whole
                // source footprint; COLORONCOLOR, PlgBlt,
                // SetDIBitsToDevice, and source-free ROPs take
                // the nearest pixel.
                let filtered = if no_source || !matches!(b.stretch_mode, 1 | 2 | 4) {
                    None
                } else if let (Some(affine), Some((u, v))) = (&b.affine, affine_uv) {
                    affine
                        .filter
                        .then(|| metafile_affine_stretch_pixel(b, affine, u, v))
                } else {
                    Some(metafile_stretch_pixel(b, dx, dy))
                };
                let (src_px, src_alpha) = if let Some(filtered) = filtered {
                    match filtered {
                        Some(v) => v,
                        None => continue,
                    }
                } else {
                    if !no_source
                        && (sx < 0
                            || sx >= b.img.width as i64
                            || sy < 0
                            || sy >= b.img.height as i64)
                    {
                        continue;
                    }
                    let s_idx = (sy.clamp(0, b.img.height as i64 - 1) * b.img.width as i64
                        + sx.clamp(0, b.img.width as i64 - 1))
                        as usize;
                    let s = s_idx * 3;
                    (
                        [b.img.rgb24[s], b.img.rgb24[s + 1], b.img.rgb24[s + 2]],
                        b.alpha.as_ref().map(|plane| plane[s_idx]),
                    )
                };
                match b.op {
                    MetafileOp::Rop(rop) => {
                        let pattern = b.pattern.pixel(dx, dy);
                        for c in 0..3 {
                            rgb24[d + c] =
                                apply_metafile_rop(rop, pattern[c], src_px[c], rgb24[d + c]);
                        }
                    }
                    MetafileOp::Rop4(rop4) => {
                        // No mask bitmap: foreground everywhere.
                        let table = if mask_bit == Some(false) {
                            (rop4 >> 24) as u8
                        } else {
                            (rop4 >> 16) as u8
                        };
                        let pattern = b.pattern.pixel(dx, dy);
                        for c in 0..3 {
                            rgb24[d + c] = apply_metafile_rop_table(
                                table,
                                pattern[c],
                                src_px[c],
                                rgb24[d + c],
                            );
                        }
                    }
                    MetafileOp::Alpha(a) => {
                        let a = a as u32;
                        for c in 0..3 {
                            rgb24[d + c] =
                                ((src_px[c] as u32 * a + rgb24[d + c] as u32 * (255 - a) + 127)
                                    / 255) as u8;
                        }
                    }
                    MetafileOp::AlphaPerPixel(sca) => {
                        // Premultiplied source: colour already
                        // scaled by its alpha; the constant alpha
                        // scales colour and alpha alike.
                        let alpha = src_alpha.unwrap_or(255) as u32;
                        let sca = sca as u32;
                        let eff = (alpha * sca + 127) / 255;
                        for c in 0..3 {
                            let src_scaled = (src_px[c] as u32 * sca + 127) / 255;
                            let dest_part = (rgb24[d + c] as u32 * (255 - eff) + 127) / 255;
                            rgb24[d + c] = (src_scaled + dest_part).min(255) as u8;
                        }
                    }
                    MetafileOp::Transparent(key) => {
                        if src_px != key {
                            rgb24[d..d + 3].copy_from_slice(&src_px);
                        }
                    }
                }
            }
        }
    }
    Some(Rgb24Image {
        width: cw as i32,
        height: ch as i32,
        rgb24,
    })
}

/// Pen as tracked for metafile vector drawing. Solid, null,
/// dashed cosmetic, PS_USERSTYLE, and wide geometric dashed
/// pens are reproduced (`dash` is the on/off run lengths,
/// empty for a solid pen: device pixels for a cosmetic pen,
/// logical units for a geometric pen, converted with the
/// mapping when drawn). Anything else stays `Unsupported` and
/// fails the decode if actually drawn with, rather than
/// rendering a wrong bitmap.
#[derive(Clone, PartialEq)]
enum MetafilePen {
    Solid {
        color: [u8; 3],
        /// Source-over alpha (EMF+ pen colour); 255 for
        /// every GDI pen, which is always opaque.
        alpha: u8,
        width: i64,
        dash: Arc<[i64]>,
        widen: MetafilePenWiden,
        style: MetafilePenStyle,
    },
    Null,
    Unsupported,
}

/// Pen attributes EMR_WIDENPATH needs: whether the pen is
/// geometric (ExtCreatePen PS_GEOMETRIC) and its end-cap /
/// join styles (PS_ENDCAP_* / PS_JOIN_* low values: round 0,
/// square/bevel 1, flat/miter 2). WidenPath succeeds only for
/// a geometric pen or a CreatePen pen wider than 1 device
/// unit; the latter has round caps and joins. Stroke
/// rasterization itself still uses the square pen stamp (the
/// exact-edge residual, AC27).
#[derive(Clone, Copy, PartialEq)]
struct MetafilePenWiden {
    geometric: bool,
    cap: u32,
    join: u32,
    /// Width is already in device units (stock pens and
    /// ExtCreatePen PS_COSMETIC): the mapping does not scale
    /// it. CreatePen widths are logical units and do scale.
    device_width: bool,
}

/// EMF+ optional pen data as resolved to device units:
/// the dash offset (device pixels; a positive offset
/// shifts the first dash forward along the figure), the
/// LineJoinType (0 miter, 1 bevel, 2 round, 3
/// miter-clipped) with its miter limit (maximum miter
/// length to line width ratio), the PenAlignment
/// (0 centre, 1 inset, 2 left, 3 outset, 4 right), the
/// LineCapType start/end caps (0 flat, 1 square, 2
/// round, 3 triangle; SquareAnchor is stored as square,
/// the shape MS-EMFPLUS gives it), and the
/// DashedLineCapType (0 flat, 2 round, 3 triangle), and
/// the compound-line fractions. An
/// EMF+ pen without the optional fields carries the
/// GDI+ defaults (miter join, limit 10, flat caps); a
/// GDI pen carries an infinite limit, so its joins and
/// caps never cut.
#[derive(Clone, PartialEq)]
struct MetafilePenStyle {
    dash_offset: i64,
    join: u32,
    miter_limit: f64,
    alignment: u32,
    start_cap: u32,
    end_cap: u32,
    dash_cap: u32,
    /// Compound-line fractions across the pen width
    /// (EmfPlusCompoundLineData: alternating line/space
    /// starting points, the final value ending the last
    /// line; empty for a plain pen). Fraction 0 is the
    /// left of the direction of travel (the spec does not
    /// state the orientation; DOC-20).
    compound: Arc<[f64]>,
}

impl Default for MetafilePenStyle {
    fn default() -> Self {
        Self {
            dash_offset: 0,
            join: 0,
            miter_limit: f64::INFINITY,
            alignment: 0,
            start_cap: 0,
            end_cap: 0,
            dash_cap: 0,
            compound: Arc::default(),
        }
    }
}

impl MetafilePenWiden {
    const COSMETIC: Self = Self {
        geometric: false,
        cap: 0,
        join: 0,
        device_width: true,
    };
}

/// Brush as tracked for metafile vector drawing / pattern ROPs.
/// Solid, null, hatched, and pattern brushes are reproduced.
#[derive(Clone, PartialEq)]
enum MetafileBrush {
    Solid {
        color: [u8; 3],
        /// Source-over alpha (EMF+ solid brush colour);
        /// 255 for every GDI brush, which is opaque.
        alpha: u8,
    },
    /// BS_HATCHED: foreground colour plus an HS_* hatch style
    /// (0..=5). The background is the DC bk colour under OPAQUE
    /// bk mode and untouched under TRANSPARENT.
    Hatched {
        color: [u8; 3],
        hatch: u32,
    },
    /// Pattern brush (WMF META_CREATEPATTERNBRUSH /
    /// META_DIBCREATEPATTERNBRUSH, EMF EMR_CREATEMONOBRUSH /
    /// EMR_CREATEDIBPATTERNBRUSHPT): the bitmap tiled from the
    /// brush origin at its natural size. A monochrome pattern
    /// (`mono`, stored as a 0/255 mask) paints 0 bits with the
    /// DC text colour and 1 bits with the bk colour, as GDI
    /// does; a colour pattern paints its own pixels.
    Pattern {
        img: Arc<Rgb24Image>,
        mono: bool,
    },
    /// EMF+ linear gradient brush (BrushType 4), resolved
    /// into device space at fill time: the normalised brush
    /// coordinates of a device pixel centre are
    /// `s = s[0]*px + s[1]*py + s[2]` across the gradient
    /// rect's width and `r` likewise across its height
    /// (zero coefficients on a degenerate axis), and the
    /// gradient parameter is the projection
    /// `(s*w2 + r*h2) / (w2 + h2)` of the brush-space point
    /// onto the rect diagonal, `w2`/`h2` being the squared
    /// rect width/height. `wrap` is the WrapMode
    /// (0 Tile, 1 TileFlipX, 2 TileFlipY, 3 TileFlipXY,
    /// 4 Clamp) applied per axis before projecting, except
    /// Clamp, which clamps the parameter itself to the
    /// boundary lines. The parameter then maps through
    /// `stops` (preset colours, or the plain start/end
    /// pair) or, when `blend` is present, through its
    /// (position, factor) table to a factor of the ending
    /// colour between `start` and `end`; `gamma`
    /// interpolates colour channels in gamma space (alpha
    /// linearly). Alpha composites source-over unless
    /// `copy` (CompositingMode SourceCopy overwrites).
    LinearGradient {
        s: [f64; 3],
        r: [f64; 3],
        w2: f64,
        h2: f64,
        wrap: u32,
        start: ([u8; 3], u8),
        end: ([u8; 3], u8),
        stops: Arc<Vec<(f64, ([u8; 3], u8))>>,
        blend: Option<Arc<Vec<(f64, f64)>>>,
        gamma: bool,
        copy: bool,
    },
    /// EMF+ hatch brush (BrushType 1): an 8x8 GDI+ pattern
    /// (HatchStyle 0..=52) in device space, fore colour on
    /// the pattern bits and back colour elsewhere, anchored
    /// at the rendering origin (the shape's brush origin).
    /// The diagonal styles anti-alias (see
    /// [`hatch_plus_pixel`], which blends fore/back RGBA
    /// by the anti-alias weight). Alpha composites
    /// source-over unless `copy` (SourceCopy overwrites).
    HatchPlus {
        style: u32,
        fore: ([u8; 3], u8),
        back: ([u8; 3], u8),
        copy: bool,
    },
    /// EMF+ texture brush (BrushType 2), resolved into
    /// device space at fill time: the image coordinates of
    /// a device pixel centre are `u = u[0]*px + u[1]*py +
    /// u[2]` and `v` likewise (the inverse of the composed
    /// world/page and brush transforms), sampled nearest
    /// (floor) after the WrapMode (0 Tile, 1 TileFlipX,
    /// 2 TileFlipY, 3 TileFlipXY, 4 Clamp to the edge
    /// pixel) is applied per axis. `pixels` is row-major
    /// RGBA; alpha composites source-over unless `copy`
    /// (CompositingMode SourceCopy overwrites).
    Texture {
        pixels: Arc<Vec<u8>>,
        width: i64,
        height: i64,
        u: [f64; 3],
        v: [f64; 3],
        wrap: u32,
        copy: bool,
    },
    /// EMF+ path-gradient brush (BrushType 3, WrapMode
    /// Clamp), resolved into device space at fill time:
    /// a device pixel centre maps to brush space by
    /// `bx = inv[0]*px + inv[1]*py + inv[2]` (and `by`
    /// likewise), and its colour interpolates between
    /// the surrounding colour at the boundary polygon
    /// and the centre colour by the distance along the
    /// ray from `center_point` through the pixel to the
    /// boundary (position 0 at the boundary, 1 at the
    /// centre; outside the boundary Clamp holds the
    /// boundary colour). `stops` (preset colours) or
    /// `blend` (blend factors, the fraction of the
    /// centre colour) remap that position when present,
    /// `focus` scales an inner boundary inside which the
    /// centre colour is solid, and `gamma` interpolates
    /// channels in gamma space. Alpha interpolates with
    /// the colour and composites source-over unless
    /// `copy`.
    PathGradient {
        boundary: Arc<Vec<(f64, f64)>>,
        center_point: (f64, f64),
        center: ([u8; 3], u8),
        surround: ([u8; 3], u8),
        stops: Option<Arc<Vec<(f64, ([u8; 3], u8))>>>,
        blend: Option<Arc<Vec<(f64, f64)>>>,
        focus: Option<(f64, f64)>,
        gamma: bool,
        inv: [f64; 6],
        copy: bool,
    },
    /// EMF+ DrawImage / DrawImagePoints image, resolved
    /// into device space at draw time like `Texture`, but
    /// bounded by the SrcRect (`src` x/y/w/h in image
    /// pixels): a pixel centre mapping outside it paints
    /// nothing. Inside the SrcRect but outside the image
    /// (a SrcRect larger than the image) the
    /// ImageAttributes `wrap` decides: `None` (no
    /// attributes object named; the SrcRect is then
    /// inside the image) paints nothing, Tile/TileFlipX/
    /// TileFlipY/TileFlipXY (0..=3) tile or mirror per
    /// axis like `Texture`, and Clamp (4) paints the
    /// ClampColor. `pixels` is row-major RGBA; alpha
    /// composites source-over unless `copy`.
    Image {
        pixels: Arc<Vec<u8>>,
        width: i64,
        height: i64,
        u: [f64; 3],
        v: [f64; 3],
        src: (f64, f64, f64, f64),
        wrap: Option<(u32, ([u8; 3], u8))>,
        copy: bool,
    },
    Null,
    Unsupported,
}

/// The 8x8 GDI+ hatch patterns by HatchStyle (0..=52,
/// MS-EMFPLUS HatchStyle), as the pattern surfaces Wine's
/// gdiplus `HatchBrushes` table lists them (bottom row
/// first, bit 7 the rightmost pixel of a row in device
/// space; [`hatch_plus_pixel`] applies that orientation).
/// Styles 2, 3 and 5 (ForwardDiagonal, BackwardDiagonal,
/// DiagonalCross) additionally anti-alias.
const HATCH_PLUS_PATTERNS: [[u8; 8]; 53] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff], // Horizontal
    [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80], // Vertical
    [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80], // ForwardDiagonal
    [0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01], // BackwardDiagonal
    [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0xff], // LargeGrid
    [0x81, 0x42, 0x24, 0x18, 0x18, 0x24, 0x42, 0x81], // DiagonalCross
    [0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x80], // 05Percent
    [0x00, 0x08, 0x00, 0x80, 0x00, 0x08, 0x00, 0x80], // 10Percent
    [0x00, 0x22, 0x00, 0x88, 0x00, 0x22, 0x00, 0x88], // 20Percent
    [0x22, 0x88, 0x22, 0x88, 0x22, 0x88, 0x22, 0x88], // 25Percent
    [0x11, 0xaa, 0x44, 0xaa, 0x11, 0xaa, 0x44, 0xaa], // 30Percent
    [0x15, 0xaa, 0x55, 0xaa, 0x51, 0xaa, 0x55, 0xaa], // 40Percent
    [0x55, 0xaa, 0x55, 0xaa, 0x55, 0xaa, 0x55, 0xaa], // 50Percent
    [0x55, 0xbb, 0x55, 0xee, 0x55, 0xbb, 0x55, 0xee], // 60Percent
    [0xdd, 0x77, 0xdd, 0x77, 0xdd, 0x77, 0xdd, 0x77], // 70Percent
    [0xff, 0xdd, 0xff, 0x77, 0xff, 0xdd, 0xff, 0x77], // 75Percent
    [0xff, 0xfe, 0xff, 0xef, 0xff, 0xfe, 0xff, 0xef], // 80Percent
    [0x7f, 0xff, 0xff, 0xff, 0xf7, 0xff, 0xff, 0xff], // 90Percent
    [0x11, 0x22, 0x44, 0x88, 0x11, 0x22, 0x44, 0x88], // LightDownwardDiagonal
    [0x88, 0x44, 0x22, 0x11, 0x88, 0x44, 0x22, 0x11], // LightUpwardDiagonal
    [0x99, 0x33, 0x66, 0xcc, 0x99, 0x33, 0x66, 0xcc], // DarkDownwardDiagonal
    [0x99, 0xcc, 0x66, 0x33, 0x99, 0xcc, 0x66, 0x33], // DarkUpwardDiagonal
    [0x83, 0x07, 0x0e, 0x1c, 0x38, 0x70, 0xe0, 0xc1], // WideDownwardDiagonal
    [0xc1, 0xe0, 0x70, 0x38, 0x1c, 0x0e, 0x07, 0x83], // WideUpwardDiagonal
    [0x88, 0x88, 0x88, 0x88, 0x88, 0x88, 0x88, 0x88], // LightVertical
    [0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0xff], // LightHorizontal
    [0x55, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55], // NarrowVertical
    [0x00, 0xff, 0x00, 0xff, 0x00, 0xff, 0x00, 0xff], // NarrowHorizontal
    [0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc], // DarkVertical
    [0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0xff, 0xff], // DarkHorizontal
    [0x00, 0x00, 0x11, 0x22, 0x44, 0x88, 0x00, 0x00], // DashedDownwardDiagonal
    [0x00, 0x00, 0x88, 0x44, 0x22, 0x11, 0x00, 0x00], // DashedUpwardDiagonal
    [0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0xf0], // DashedHorizontal
    [0x08, 0x08, 0x08, 0x08, 0x80, 0x80, 0x80, 0x80], // DashedVertical
    [0x04, 0x20, 0x01, 0x10, 0x02, 0x40, 0x08, 0x80], // SmallConfetti
    [0x8d, 0x0c, 0xc0, 0xd8, 0x1b, 0x03, 0x30, 0xb1], // LargeConfetti
    [0x18, 0x24, 0x42, 0x81, 0x18, 0x24, 0x42, 0x81], // ZigZag
    [0xc0, 0x25, 0x18, 0x00, 0xc0, 0x25, 0x18, 0x00], // Wave
    [0x81, 0x42, 0x24, 0x18, 0x08, 0x04, 0x02, 0x01], // DiagonalBrick
    [0x08, 0x08, 0x08, 0xff, 0x80, 0x80, 0x80, 0xff], // HorizontalBrick
    [0x51, 0x22, 0x14, 0x88, 0x45, 0x22, 0x54, 0x88], // Weave
    [0xf0, 0xf0, 0xf0, 0xf0, 0x55, 0xaa, 0x55, 0xaa], // Plaid
    [0x80, 0x01, 0x80, 0x00, 0x10, 0x08, 0x10, 0x00], // Divot
    [0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0x00, 0xaa], // DottedGrid
    [0x00, 0x22, 0x00, 0x08, 0x00, 0x22, 0x00, 0x80], // DottedDiamond
    [0x01, 0x01, 0x02, 0x0c, 0x30, 0x48, 0x84, 0x03], // Shingle
    [0x99, 0xff, 0x66, 0xff, 0x99, 0xff, 0x66, 0xff], // Trellis
    [0xf8, 0xf8, 0x98, 0x77, 0x8f, 0x8f, 0x89, 0x77], // Sphere
    [0x88, 0x88, 0x88, 0xff, 0x88, 0x88, 0x88, 0xff], // SmallGrid
    [0x99, 0x66, 0x66, 0x99, 0x99, 0x66, 0x66, 0x99], // SmallCheckerBoard
    [0x0f, 0x0f, 0x0f, 0x0f, 0xf0, 0xf0, 0xf0, 0xf0], // LargeCheckerBoard
    [0x01, 0x82, 0x44, 0x28, 0x10, 0x28, 0x44, 0x82], // OutlinedDiamond
    [0x00, 0x10, 0x38, 0x7c, 0xfe, 0x7c, 0x38, 0x10], // SolidDiamond
];

/// Colour an EMF+ hatch brush paints at device pixel
/// (x, y) for rendering origin `org`, following Wine's
/// gdiplus hatch fill: the pattern row is
/// `~(y - org.1) & 7` (the table is bottom-up), the row
/// byte repeats across x shifted by `org.0`, and the
/// diagonal styles anti-alias — a pixel on the line blends
/// sqrt(2)-1/2 toward the fore colour (a 1-wide 45-degree
/// line covers that much of its pixel), a pixel beside the
/// line blends 1/4, the rest is the back colour. Blends
/// quantise the fore weight to 1/256 steps, truncating,
/// as Wine's palette does (white/black give 191 and 21).
fn hatch_plus_pixel(
    style: u32,
    fore: ([u8; 3], u8),
    back: ([u8; 3], u8),
    org: (i64, i64),
    x: i64,
    y: i64,
) -> ([u8; 3], u8) {
    let data = &HATCH_PLUS_PATTERNS[style as usize];
    let hy = ((7 - (y - org.1)).rem_euclid(8)) as usize;
    let row = (0x10101u32 * data[hy] as u32) >> (org.0.rem_euclid(8) as u32);
    let srow = row >> ((7 - x).rem_euclid(8) as u32);
    let weight = if matches!(style, 2 | 3 | 5) {
        if srow & 1 != 0 {
            234 // round((sqrt(2)-1/2) * 256)
        } else if srow & 0x82 != 0 {
            64 // 1/4 * 256
        } else {
            0
        }
    } else if srow & 1 != 0 {
        256
    } else {
        0
    };
    (
        std::array::from_fn(|i| {
            ((back.0[i] as u32 * (256 - weight) + fore.0[i] as u32 * weight) / 256) as u8
        }),
        ((back.1 as u32 * (256 - weight) + fore.1 as u32 * weight) / 256) as u8,
    )
}

/// Whether the 8x8 GDI hatch pattern is foreground at device
/// pixel (x, y) for a brush origin `org`. The pattern cell is
/// the GDI hatch surface (ReactOS win32ss/gdi/eng/engbrush.c
/// `gaulHatchBrushes`): the foreground line is row 4 for
/// HS_HORIZONTAL, column 4 for HS_VERTICAL, both for
/// HS_CROSS, and the diagonals run corner to corner —
/// HS_FDIAGONAL downward and HS_BDIAGONAL upward as MS-WMF's
/// HatchStyle enumeration defines them. The cell's upper-left
/// pixel anchors at the brush origin (MS-RDPEGDI
/// BrushOrgX/Y), so the pattern index is `(x - org) mod 8`;
/// the phase is pinned pixel-exact for all six styles by the
/// hatched-brush fixture.
fn hatch_on(hatch: u32, org: (i64, i64), x: i64, y: i64) -> bool {
    let dx = (x - org.0).rem_euclid(8);
    let dy = (y - org.1).rem_euclid(8);
    match hatch {
        0 => dy == 4,                  // HS_HORIZONTAL
        1 => dx == 4,                  // HS_VERTICAL
        2 => dx == dy,                 // HS_FDIAGONAL (\)
        3 => dx + dy == 7,             // HS_BDIAGONAL (/)
        4 => dx == 4 || dy == 4,       // HS_CROSS
        _ => dx == dy || dx + dy == 7, // HS_DIAGCROSS
    }
}

/// Resolve a brush to the colour it paints at device pixel
/// (x, y), or `None` when it paints nothing there (null brush,
/// or a hatched background under TRANSPARENT bk mode). Callers
/// validate `bk_mode` is TRANSPARENT (1) or OPAQUE (2) whenever
/// a hatched brush can be resolved.
fn brush_pixel(
    brush: &MetafileBrush,
    bk_color: [u8; 3],
    text_color: [u8; 3],
    bk_mode: u32,
    org: (i64, i64),
    x: i64,
    y: i64,
) -> Option<([u8; 3], u8)> {
    match brush {
        MetafileBrush::Solid { color, alpha } => Some((*color, *alpha)),
        MetafileBrush::Hatched { color, hatch } => {
            if hatch_on(*hatch, org, x, y) {
                Some((*color, 255))
            } else if bk_mode == 1 {
                None // TRANSPARENT: background untouched
            } else {
                Some((bk_color, 255)) // OPAQUE
            }
        }
        MetafileBrush::Pattern { img, mono } => {
            let w = img.width as i64;
            let h = img.height as i64;
            if w <= 0 || h <= 0 {
                return None;
            }
            let px = (x - org.0).rem_euclid(w) as usize;
            let py = (y - org.1).rem_euclid(h) as usize;
            let i = (py * img.width as usize + px) * 3;
            let rgb = [
                *img.rgb24.get(i)?,
                *img.rgb24.get(i + 1)?,
                *img.rgb24.get(i + 2)?,
            ];
            if *mono {
                // 0 bit = text colour, 1 bit = bk colour.
                Some((if rgb[0] == 0 { text_color } else { bk_color }, 255))
            } else {
                Some((rgb, 255))
            }
        }
        MetafileBrush::LinearGradient {
            s,
            r,
            w2,
            h2,
            wrap,
            start,
            end,
            stops,
            blend,
            gamma,
            copy,
        } => {
            // Sample at the pixel centre, as the shape
            // rasterizer's fill rule does.
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let (sv, rv) = (s[0] * px + s[1] * py + s[2], r[0] * px + r[1] * py + r[2]);
            let tile = |v: f64| v - v.floor();
            let mirror = |v: f64| {
                let f = tile(v);
                if (v.floor() as i64) % 2 != 0 {
                    1.0 - f
                } else {
                    f
                }
            };
            let t = match wrap {
                4 => ((sv * w2 + rv * h2) / (w2 + h2)).clamp(0.0, 1.0),
                _ => {
                    let ls = if wrap & 1 != 0 { mirror(sv) } else { tile(sv) };
                    let lr = if wrap & 2 != 0 { mirror(rv) } else { tile(rv) };
                    (ls * w2 + lr * h2) / (w2 + h2)
                }
            };
            if !t.is_finite() {
                return None;
            }
            // Piecewise-linear segment of a (position,
            // value) table at t; tables span 0..=1 with
            // non-decreasing positions, so t outside a
            // segment clamps to its end values and a
            // zero-width segment takes the later value.
            let segment = |table: &[(f64, f64)]| -> f64 {
                let mut prev = table[0];
                for &next in &table[1..] {
                    if t <= next.0 {
                        if next.0 <= prev.0 {
                            return next.1;
                        }
                        let u = (t - prev.0) / (next.0 - prev.0);
                        return prev.1 + (next.1 - prev.1) * u.clamp(0.0, 1.0);
                    }
                    prev = next;
                }
                prev.1
            };
            let lerp = |a: ([u8; 3], u8), b: ([u8; 3], u8), u: f64| -> ([u8; 3], u8) {
                let rgb = std::array::from_fn(|i| {
                    let v = if *gamma {
                        let ga = (a.0[i] as f64 / 255.0).powf(2.2);
                        let gb = (b.0[i] as f64 / 255.0).powf(2.2);
                        (ga + (gb - ga) * u).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0
                    } else {
                        a.0[i] as f64 + (b.0[i] as f64 - a.0[i] as f64) * u
                    };
                    v.round().clamp(0.0, 255.0) as u8
                });
                let alpha = (a.1 as f64 + (b.1 as f64 - a.1 as f64) * u)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                (rgb, if *copy { 255 } else { alpha })
            };
            if let Some(blend) = blend {
                // The factor is the percentage of the
                // ending colour (SetBlend semantics).
                return Some(lerp(*start, *end, segment(blend)));
            }
            let mut prev = stops[0];
            for &next in &stops[1..] {
                if t <= next.0 {
                    if next.0 <= prev.0 {
                        let (rgb, alpha) = next.1;
                        return Some((rgb, if *copy { 255 } else { alpha }));
                    }
                    let u = ((t - prev.0) / (next.0 - prev.0)).clamp(0.0, 1.0);
                    return Some(lerp(prev.1, next.1, u));
                }
                prev = next;
            }
            let (rgb, alpha) = prev.1;
            Some((rgb, if *copy { 255 } else { alpha }))
        }
        MetafileBrush::HatchPlus {
            style,
            fore,
            back,
            copy,
        } => {
            let (rgb, alpha) = hatch_plus_pixel(*style, *fore, *back, org, x, y);
            Some((rgb, if *copy { 255 } else { alpha }))
        }
        MetafileBrush::Texture {
            pixels,
            width,
            height,
            u,
            v,
            wrap,
            copy,
        } => {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let axis = |value: f64, size: i64, flip: bool| -> Option<usize> {
                if !value.is_finite() {
                    return None;
                }
                let index = value.floor() as i64;
                Some(match wrap {
                    4 => index.clamp(0, size - 1) as usize,
                    _ if flip => {
                        let period = 2 * size;
                        let m = index.rem_euclid(period);
                        if m < size {
                            m as usize
                        } else {
                            (period - 1 - m) as usize
                        }
                    }
                    _ => index.rem_euclid(size) as usize,
                })
            };
            let sx = axis(u[0] * px + u[1] * py + u[2], *width, wrap & 1 != 0)?;
            let sy = axis(v[0] * px + v[1] * py + v[2], *height, wrap & 2 != 0)?;
            let i = (sy * *width as usize + sx) * 4;
            Some((
                [*pixels.get(i)?, *pixels.get(i + 1)?, *pixels.get(i + 2)?],
                if *copy { 255 } else { *pixels.get(i + 3)? },
            ))
        }
        MetafileBrush::PathGradient {
            boundary,
            center_point,
            center,
            surround,
            stops,
            blend,
            focus,
            gamma,
            inv,
            copy,
        } => {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let point = (
                inv[0] * px + inv[1] * py + inv[2],
                inv[3] * px + inv[4] * py + inv[5],
            );
            if !point.0.is_finite() || !point.1.is_finite() {
                return None;
            }
            // Smallest positive s where center + s*dir
            // meets the boundary polygon (the pixel itself
            // is s = 1 for dir = point - center).
            let ray = |dir: (f64, f64)| -> Option<f64> {
                let mut best: Option<f64> = None;
                for i in 0..boundary.len() {
                    let a = boundary[i];
                    let b = boundary[(i + 1) % boundary.len()];
                    let edge = (b.0 - a.0, b.1 - a.1);
                    let det = dir.0 * edge.1 - dir.1 * edge.0;
                    if det == 0.0 {
                        continue;
                    }
                    let rel = (a.0 - center_point.0, a.1 - center_point.1);
                    let s = (rel.0 * edge.1 - rel.1 * edge.0) / det;
                    let t = (rel.0 * dir.1 - rel.1 * dir.0) / det;
                    if s > 0.0 && (0.0..=1.0).contains(&t) {
                        best = Some(best.map_or(s, |prev: f64| prev.min(s)));
                    }
                }
                best
            };
            let dir = (point.0 - center_point.0, point.1 - center_point.1);
            // Position 0 at the boundary, 1 at the centre;
            // Clamp holds 0 outside the boundary.
            let u = if dir == (0.0, 0.0) {
                1.0
            } else {
                match ray(dir) {
                    Some(outer) => {
                        // The focus inner boundary is the
                        // boundary scaled about the centre,
                        // so along this ray it is met where
                        // the anisotropically stretched ray
                        // meets the outer boundary.
                        let inner = match focus {
                            Some((fx, fy)) => ray((dir.0 / fx, dir.1 / fy)).unwrap_or(0.0),
                            None => 0.0,
                        };
                        if outer > inner {
                            ((outer - 1.0) / (outer - inner)).clamp(0.0, 1.0)
                        } else {
                            0.0
                        }
                    }
                    None => 0.0,
                }
            };
            // Snap float noise so exact fractions land on
            // their rounding boundary.
            let u = (u * 1.0e9).round() / 1.0e9;
            let lerp = |a: ([u8; 3], u8), b: ([u8; 3], u8), t: f64| -> ([u8; 3], u8) {
                let rgb = std::array::from_fn(|i| {
                    let v = if *gamma {
                        let ga = (a.0[i] as f64 / 255.0).powf(2.2);
                        let gb = (b.0[i] as f64 / 255.0).powf(2.2);
                        (ga + (gb - ga) * t).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0
                    } else {
                        a.0[i] as f64 + (b.0[i] as f64 - a.0[i] as f64) * t
                    };
                    v.round().clamp(0.0, 255.0) as u8
                });
                let alpha = (a.1 as f64 + (b.1 as f64 - a.1 as f64) * t)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                (rgb, if *copy { 255 } else { alpha })
            };
            // Piecewise-linear segment of a (position,
            // value) table at u, as in the linear gradient.
            let segment = |table: &[(f64, f64)]| -> f64 {
                let mut prev = table[0];
                for &next in &table[1..] {
                    if u <= next.0 {
                        if next.0 <= prev.0 {
                            return next.1;
                        }
                        let t = (u - prev.0) / (next.0 - prev.0);
                        return prev.1 + (next.1 - prev.1) * t.clamp(0.0, 1.0);
                    }
                    prev = next;
                }
                prev.1
            };
            if let Some(blend) = blend {
                // The factor is the fraction of the centre
                // colour (SetBlend semantics).
                return Some(lerp(*surround, *center, segment(blend)));
            }
            if let Some(stops) = stops {
                let mut prev = stops[0];
                for &next in &stops[1..] {
                    if u <= next.0 {
                        if next.0 <= prev.0 {
                            let (rgb, alpha) = next.1;
                            return Some((rgb, if *copy { 255 } else { alpha }));
                        }
                        let t = ((u - prev.0) / (next.0 - prev.0)).clamp(0.0, 1.0);
                        return Some(lerp(prev.1, next.1, t));
                    }
                    prev = next;
                }
                let (rgb, alpha) = prev.1;
                return Some((rgb, if *copy { 255 } else { alpha }));
            }
            Some(lerp(*surround, *center, u))
        }
        MetafileBrush::Image {
            pixels,
            width,
            height,
            u,
            v,
            src,
            wrap,
            copy,
        } => {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let (su, sv) = (u[0] * px + u[1] * py + u[2], v[0] * px + v[1] * py + v[2]);
            // Inside the SrcRect (either orientation);
            // nearest pixel by floor.
            let inside = |value: f64, start: f64, size: f64| {
                value >= start.min(start + size) && value < start.max(start + size)
            };
            if !su.is_finite()
                || !sv.is_finite()
                || !inside(su, src.0, src.2)
                || !inside(sv, src.1, src.3)
            {
                return None;
            }
            let (mut sx, mut sy) = (su.floor() as i64, sv.floor() as i64);
            if sx < 0 || sy < 0 || sx >= *width || sy >= *height {
                // Inside the SrcRect but outside the image:
                // the ImageAttributes WrapMode decides (see
                // the variant doc). Clamp paints the
                // ClampColor; the tile modes wrap per axis
                // exactly as the texture brush does.
                let (mode, clamp) = (*wrap)?;
                if mode == 4 {
                    let (rgb, alpha) = clamp;
                    return Some((rgb, if *copy { 255 } else { alpha }));
                }
                let axis = |index: i64, size: i64, flip: bool| -> i64 {
                    if flip {
                        let period = 2 * size;
                        let m = index.rem_euclid(period);
                        if m < size {
                            m
                        } else {
                            period - 1 - m
                        }
                    } else {
                        index.rem_euclid(size)
                    }
                };
                sx = axis(sx, *width, mode & 1 != 0);
                sy = axis(sy, *height, mode & 2 != 0);
            }
            let i = (sy as usize * *width as usize + sx as usize) * 4;
            Some((
                [*pixels.get(i)?, *pixels.get(i + 1)?, *pixels.get(i + 2)?],
                if *copy { 255 } else { *pixels.get(i + 3)? },
            ))
        }
        MetafileBrush::Null | MetafileBrush::Unsupported => None,
    }
}

/// Monochrome pattern mask as a 0/255 grayscale image from raw
/// 1bpp rows (`stride` bytes per row, MSB first), top-down or
/// bottom-up. Hostile dimensions fail rather than allocating.
fn mono_pattern_image(
    width: i64,
    height: i64,
    stride: usize,
    bits: &[u8],
    bottom_up: bool,
) -> Option<Rgb24Image> {
    if width <= 0 || height <= 0 || width * height > LENIENT_BMP_MAX_PIXELS {
        return None;
    }
    if stride < (width as usize).div_ceil(8) {
        return None;
    }
    let mut rgb24 = vec![0u8; (width * height * 3) as usize];
    for row in 0..height {
        let src_row = if bottom_up { height - 1 - row } else { row } as usize;
        let line = bits.get(src_row * stride..src_row * stride + stride)?;
        for col in 0..width {
            let bit = (line[col as usize / 8] >> (7 - col % 8)) & 1;
            let v = if bit == 1 { 255 } else { 0 };
            let i = ((row * width + col) * 3) as usize;
            rgb24[i..i + 3].fill(v);
        }
    }
    Some(Rgb24Image {
        width: width as i32,
        height: height as i32,
        rgb24,
    })
}

/// Pattern brush from an EMF EMR_CREATEMONOBRUSH (93) /
/// EMR_CREATEDIBPATTERNBRUSHPT (94) record: ihBrush, iUsage,
/// off/cb Bmi, off/cb Bits, then the BMI and bits buffers.
/// DIB_PAL_COLORS resolves through the palette selected at
/// creation time, as in GDI; malformed DIBs stay
/// `Unsupported`, failing only if actually drawn with. The
/// mono form reads the raw 1bpp bits (its colour table does
/// not decide the paint; text/bk colours do).
fn emf_pattern_brush(rec: &[u8], mono: bool, palette: Option<&MetafilePalette>) -> MetafileBrush {
    let unsupported = MetafileBrush::Unsupported;
    let (Some(usage), Some(off_bmi), Some(cb_bmi), Some(off_bits), Some(cb_bits)) = (
        rd_u32(rec, 12),
        rd_u32(rec, 16),
        rd_u32(rec, 20),
        rd_u32(rec, 24),
        rd_u32(rec, 28),
    ) else {
        return unsupported;
    };
    if usage > 1 {
        return unsupported;
    }
    if !mono {
        let pal = if usage == 1 { Some(palette) } else { None };
        return match decode_emf_dib(rec, off_bmi, cb_bmi, off_bits, cb_bits, pal) {
            Some(img) => MetafileBrush::Pattern {
                img: Arc::new(img),
                mono: false,
            },
            None => unsupported,
        };
    }
    let (Some(bmi), Some(bits)) = (
        rec.get(off_bmi as usize..(off_bmi as usize).saturating_add(cb_bmi as usize)),
        rec.get(off_bits as usize..(off_bits as usize).saturating_add(cb_bits as usize)),
    ) else {
        return unsupported;
    };
    let (width, height, bottom_up) = match rd_u32(bmi, 0) {
        Some(12) if rd_u16(bmi, 10) == Some(1) => (
            rd_u16(bmi, 4).map(|v| v as i64),
            rd_u16(bmi, 6).map(|v| v as i64),
            true,
        ),
        Some(40 | 108 | 124) if rd_u16(bmi, 14) == Some(1) && rd_u32(bmi, 16) == Some(0) => {
            let h = rd_i32(bmi, 8).map(|v| v as i64);
            (
                rd_i32(bmi, 4).map(|v| v as i64),
                h.map(|v| v.abs()),
                h.is_some_and(|v| v > 0),
            )
        }
        _ => return unsupported,
    };
    let (Some(width), Some(height)) = (width, height) else {
        return unsupported;
    };
    let stride = ((width + 31) / 32 * 4).max(0) as usize;
    match mono_pattern_image(width, height, stride, bits, bottom_up) {
        Some(img) => MetafileBrush::Pattern {
            img: Arc::new(img),
            mono: true,
        },
        None => unsupported,
    }
}

/// Pattern brush from a WMF META_CREATEPATTERNBRUSH Bitmap16:
/// type, width, height, widthBytes, planes, bitsPixel, then
/// top-down device-dependent bits. Monochrome (1bpp) and
/// 24/32bpp colour bitmaps are reproduced; other depths stay
/// `Unsupported`.
fn wmf_pattern_brush(rec: &[u8]) -> MetafileBrush {
    let unsupported = MetafileBrush::Unsupported;
    let (Some(width), Some(height), Some(stride)) = (
        rd_u16(rec, 8).map(|v| v as i64),
        rd_u16(rec, 10).map(|v| v as i64),
        rd_u16(rec, 12).map(|v| v as usize),
    ) else {
        return unsupported;
    };
    let (Some(&planes), Some(&bpp)) = (rec.get(14), rec.get(15)) else {
        return unsupported;
    };
    if planes != 1 || width <= 0 || height <= 0 || width * height > LENIENT_BMP_MAX_PIXELS {
        return unsupported;
    }
    let bits = &rec[16.min(rec.len())..];
    if bpp == 1 {
        return match mono_pattern_image(width, height, stride, bits, false) {
            Some(img) => MetafileBrush::Pattern {
                img: Arc::new(img),
                mono: true,
            },
            None => unsupported,
        };
    }
    if !matches!(bpp, 24 | 32) {
        return unsupported;
    }
    let bytes = (bpp / 8) as usize;
    if stride < width as usize * bytes {
        return unsupported;
    }
    let mut rgb24 = vec![0u8; (width * height * 3) as usize];
    for row in 0..height as usize {
        let Some(line) = bits.get(row * stride..row * stride + stride) else {
            return unsupported;
        };
        for col in 0..width as usize {
            let src = col * bytes;
            let dst = (row * width as usize + col) * 3;
            // Device-dependent bits are BGR(A), top-down.
            rgb24[dst] = line[src + 2];
            rgb24[dst + 1] = line[src + 1];
            rgb24[dst + 2] = line[src];
        }
    }
    MetafileBrush::Pattern {
        img: Arc::new(Rgb24Image {
            width: width as i32,
            height: height as i32,
            rgb24,
        }),
        mono: false,
    }
}

/// Whether a dashed pen is in an "on" run at `distance` device
/// pixels from the start of the figure. `dash` alternates
/// on/off run lengths starting with on; empty means solid.
/// Whether a compound line paints at `fraction` across
/// the pen width: inside a line stripe
/// `[compound[2k], compound[2k + 1])`, the final stripe
/// also including its end at 1.0.
fn compound_on(compound: &[f64], fraction: f64) -> bool {
    compound.chunks_exact(2).any(|stripe| {
        fraction >= stripe[0] && (fraction < stripe[1] || (stripe[1] == 1.0 && fraction == 1.0))
    })
}

fn dash_on(dash: &[i64], distance: f64) -> bool {
    if dash.is_empty() {
        return true;
    }
    let period: i64 = dash.iter().sum();
    let mut at = distance.rem_euclid(period as f64);
    for (i, run) in dash.iter().enumerate() {
        if at < *run as f64 {
            return i % 2 == 0;
        }
        at -= *run as f64;
    }
    true
}

/// Cumulative arc length of an ellipse outline by parametric
/// angle, for measuring a dashed pen's phase along a curved
/// outline the way GDI does (dash runs are device units along
/// the curve, continuing around it). Built only for a dashed
/// curved outline; the table is Simpson-integrated and capped,
/// so a hostile huge ellipse cannot force unbounded work —
/// past the cap the phase resolution coarsens instead.
struct EllipseArcLength {
    /// `cum[i]` is the arc length from angle 0 to
    /// `i * TAU / steps`, `cum[steps]` the full perimeter.
    cum: Vec<f64>,
}

impl EllipseArcLength {
    fn new(rx: f64, ry: f64) -> Self {
        let steps = ((std::f64::consts::TAU * rx.max(ry) * 2.0).ceil() as usize).clamp(64, 8192);
        let speed = |t: f64| (rx * t.sin()).hypot(ry * t.cos());
        let h = std::f64::consts::TAU / steps as f64;
        let mut cum = Vec::with_capacity(steps + 1);
        cum.push(0.0);
        for i in 0..steps {
            let t = i as f64 * h;
            let seg = h / 6.0 * (speed(t) + 4.0 * speed(t + h / 2.0) + speed(t + h));
            cum.push(cum[i] + seg);
        }
        Self { cum }
    }

    fn perimeter(&self) -> f64 {
        *self.cum.last().unwrap()
    }

    /// Arc length from angle 0 to `theta` in `[0, TAU]`.
    fn at(&self, theta: f64) -> f64 {
        let steps = self.cum.len() - 1;
        let pos = theta / std::f64::consts::TAU * steps as f64;
        let i = (pos.floor() as usize).min(steps - 1);
        let frac = pos - i as f64;
        self.cum[i] + (self.cum[i + 1] - self.cum[i]) * frac
    }

    /// Arc length traversed from `start` by the signed angle
    /// `delta` (positive = clockwise in y-down coordinates,
    /// matching `MetafileArc::sweep`); always non-negative.
    fn traversed(&self, start: f64, delta: f64) -> f64 {
        let tau = std::f64::consts::TAU;
        let full = (delta.abs() / tau).floor();
        let rest = delta.abs() - full * tau;
        let from = if delta >= 0.0 {
            start.rem_euclid(tau)
        } else {
            (-start).rem_euclid(tau)
        };
        let end = from + rest;
        let partial = if end <= tau {
            self.at(end) - self.at(from)
        } else {
            self.perimeter() - self.at(from) + self.at(end - tau)
        };
        full * self.perimeter() + partial
    }
}

enum MetafileObject {
    Pen(MetafilePen),
    Brush(MetafileBrush),
    /// Logical palette (CREATEPALETTE), shared with the DC
    /// when selected so entry updates apply to both.
    Palette(Arc<MetafilePalette>),
    /// WMF region object: rect list in logical coordinates,
    /// converted with the mapping at use time (selecting it, or
    /// META_SELECTCLIPREGION, makes it the clip region).
    Region(MetafileRects),
    /// Font/colorspace: selecting it cannot change how the
    /// reproduced records rasterize (text records fail).
    Other,
    /// Bitmap, or a malformed region object: selecting it
    /// redirects drawing, which is not reproduced.
    Unsupported,
}

/// COLORREF to RGB. The high byte is a flag: 0 = plain RGB,
/// 2 = PALETTERGB (nearest palette colour; on a true-colour
/// rasterizer that is the colour itself). 1 = palette index
/// into the selected palette (low word).
fn metafile_color(colorref: u32, palette: Option<&MetafilePalette>) -> Option<[u8; 3]> {
    match colorref >> 24 {
        0 | 2 => Some([
            colorref as u8,
            (colorref >> 8) as u8,
            (colorref >> 16) as u8,
        ]),
        // Palette index in the low word, resolved through the
        // palette selected when the colour is recorded.
        1 => resolve_palette_index(palette, colorref as u16).map(|(r, g, b)| [r, g, b]),
        _ => None,
    }
}

/// Parse a LOGPALETTE (palVersion, palNumEntries, then
/// PALETTEENTRY r/g/b/flags quads) at the start of `bytes`.
fn parse_log_palette(bytes: &[u8]) -> Option<MetafilePalette> {
    let count = rd_u16(bytes, 2)? as usize;
    parse_palette_entries(bytes.get(4..)?, count)
}

/// Parse `count` PALETTEENTRY quads at the start of `bytes`.
fn parse_palette_entries(bytes: &[u8], count: usize) -> Option<MetafilePalette> {
    if bytes.len() < count.checked_mul(4)? {
        return None;
    }
    Some(
        (0..count)
            .map(|i| {
                let e = &bytes[i * 4..i * 4 + 4];
                ([e[0], e[1], e[2]], e[3])
            })
            .collect(),
    )
}

/// Build a tracked pen from a LOGPEN/EXTLOGPEN style, width,
/// and colour. `geometric` is the ExtCreatePen PS_GEOMETRIC
/// type; plain CreatePen pens are cosmetic. `user_style` is
/// the PS_USERSTYLE dash/gap array (ExtCreatePen only, at most
/// 16 entries; an odd count reverses dash/gap on each repeat,
/// normalised here by duplicating the array). Dashed styles
/// are cosmetic-only in CreatePen (width > 1 ends up solid),
/// but a geometric pen keeps its dash at any width, and a
/// cosmetic ExtCreatePen pen must be width 1. Predefined
/// dash runs are the GDI style-unit tables (PS_DASH {6, 2},
/// PS_DOT {1, 1}, PS_DASHDOT {3, 2, 1, 2}, PS_DASHDOTDOT
/// {3, 1, 1, 1, 1, 1}) at the display style unit of 3 device
/// pixels, i.e. 18/6, 3/3, 9/6/3/6, 9/3/3/3/3/3; a cosmetic
/// PS_USERSTYLE array is likewise in style units (ExtCreatePen
/// documents style units for cosmetic pens, logical units
/// for geometric ones), so its entries also scale by 3,
/// while PS_ALTERNATE ignores the style unit and sets every
/// other pixel. A geometric pen's runs are logical units,
/// converted with the mapping at draw time.
fn metafile_pen(
    style: u32,
    width: i64,
    colorref: u32,
    geometric: bool,
    device_width: bool,
    user_style: &[u32],
    palette: Option<&MetafilePalette>,
) -> MetafilePen {
    // Low nibble is the line style. End-cap/join bits only
    // exist on geometric pens and only change WIDENPATH's
    // outline; an out-of-range value is a pen ExtCreatePen
    // would have refused, so it stays unsupported.
    let widen = if geometric {
        let (cap, join) = ((style >> 8) & 0xF, (style >> 12) & 0xF);
        if cap > 2 || join > 2 {
            return MetafilePen::Unsupported;
        }
        MetafilePenWiden {
            geometric,
            cap,
            join,
            device_width: false,
        }
    } else {
        MetafilePenWiden {
            device_width,
            ..MetafilePenWiden::COSMETIC
        }
    };
    // The style array exists only for PS_USERSTYLE, and
    // ExtCreatePen limits it to 16 entries.
    if (style & 0xF == 7) != !user_style.is_empty() || user_style.len() > 16 {
        return MetafilePen::Unsupported;
    }
    let dash: Arc<[i64]> = match style & 0xF {
        1 => Arc::from(&[18, 6][..]),            // PS_DASH
        2 => Arc::from(&[3, 3][..]),             // PS_DOT
        3 => Arc::from(&[9, 6, 3, 6][..]),       // PS_DASHDOT
        4 => Arc::from(&[9, 3, 3, 3, 3, 3][..]), // PS_DASHDOTDOT
        7 => {
            // PS_USERSTYLE: dash/gap lengths as recorded
            // (logical units geometric, style units cosmetic,
            // at 3 device pixels per style unit).
            let unit = if geometric { 1 } else { 3 };
            let mut runs: Vec<i64> = user_style.iter().map(|&n| n as i64 * unit).collect();
            if runs.len() % 2 == 1 {
                let repeat = runs.clone();
                runs.extend_from_slice(&repeat);
            }
            if runs.iter().sum::<i64>() <= 0 {
                return MetafilePen::Unsupported;
            }
            Arc::from(runs)
        }
        8 => Arc::from(&[1, 1][..]), // PS_ALTERNATE
        _ => Arc::default(),
    };
    match style & 0xF {
        // PS_SOLID, PS_INSIDEFRAME (solid; the frame placement
        // difference only matters for wide pens on closed shapes).
        0 | 6 => match metafile_color(colorref, palette) {
            Some(color) => MetafilePen::Solid {
                color,
                alpha: 255,
                width: width.max(1),
                dash: Arc::default(),
                widen,
                style: MetafilePenStyle::default(),
            },
            None => MetafilePen::Unsupported,
        },
        // PS_ALTERNATE is cosmetic-only.
        8 if geometric => MetafilePen::Unsupported,
        1..=4 | 7 | 8 => match metafile_color(colorref, palette) {
            // Geometric: dash at any width (logical units).
            // Cosmetic ExtCreatePen: width must be 1.
            // CreatePen: width <= 1 keeps the dash.
            Some(color) if geometric || width <= 1 => MetafilePen::Solid {
                color,
                alpha: 255,
                width: width.max(1),
                dash,
                widen,
                style: MetafilePenStyle::default(),
            },
            // CreatePen with width > 1 drops the dash style;
            // a wide cosmetic ExtCreatePen pen is invalid.
            Some(color) if !device_width => MetafilePen::Solid {
                color,
                alpha: 255,
                width,
                dash: Arc::default(),
                widen,
                style: MetafilePenStyle::default(),
            },
            _ => MetafilePen::Unsupported,
        },
        5 => MetafilePen::Null, // PS_NULL
        _ => MetafilePen::Unsupported,
    }
}

fn metafile_brush(
    style: u32,
    colorref: u32,
    hatch: u32,
    palette: Option<&MetafilePalette>,
) -> MetafileBrush {
    match style {
        // BS_SOLID / BS_HATCHED (HS_* hatch 0..=5).
        0 | 2 if style == 0 || hatch <= 5 => match metafile_color(colorref, palette) {
            Some(color) if style == 0 => MetafileBrush::Solid { color, alpha: 255 },
            Some(color) => MetafileBrush::Hatched { color, hatch },
            None => MetafileBrush::Unsupported,
        },
        1 => MetafileBrush::Null, // BS_NULL
        _ => MetafileBrush::Unsupported,
    }
}

/// EMF stock brush by index (WHITE_BRUSH..NULL_BRUSH, plus
/// DC_BRUSH). DC_BRUSH (18) paints with the playback DC's
/// brush colour ([`MetafileDc::dc_brush_color`], white by
/// default). There is no EMR_SETDCBRUSHCOLOR record (EMR_MAX
/// is 122, EMR_CREATECOLORSPACEW): a GDI recorder turns
/// SetDCBrushColor/SetDCPenColor into ordinary
/// EMR_CREATEBRUSHINDIRECT/EMR_CREATEPEN + EMR_SELECTOBJECT
/// records, so a colour change arrives as a normal brush/pen
/// object and only the stock selection itself needs the DC
/// colour state. WMF likewise has no stock-object selection
/// or SetDC*Color record; its recorder synthesises ordinary
/// META_CREATEBRUSHINDIRECT/META_CREATEPENINDIRECT objects.
fn stock_brush(index: u32, dc_brush_color: [u8; 3]) -> Option<MetafileBrush> {
    let gray = |v: u8| MetafileBrush::Solid {
        color: [v, v, v],
        alpha: 255,
    };
    Some(match index {
        0 => gray(255), // WHITE_BRUSH
        1 => gray(192), // LTGRAY_BRUSH
        2 => gray(128), // GRAY_BRUSH
        3 => gray(64),  // DKGRAY_BRUSH
        4 => gray(0),   // BLACK_BRUSH
        5 => MetafileBrush::Null,
        18 => MetafileBrush::Solid {
            color: dc_brush_color,
            alpha: 255,
        },
        _ => return None,
    })
}

/// Rect list `(left, top, right, bottom)` (right/bottom
/// exclusive): region objects in logical coordinates, and the
/// rect leaves of a device clip region.
type MetafileRects = Vec<(i64, i64, i64, i64)>;

/// Clip region in device coordinates. `None` in the DC means
/// no clip region (drawing unbounded); an empty leaf is an
/// empty clip (nothing draws). Axis-aligned regions stay rect
/// lists, whose algebra covers IntersectClipRect /
/// ExcludeClipRect / OffsetClipRgn, EMR_EXTSELECTCLIPRGN
/// combine modes, region objects (WMF scan bands, EMF
/// RGNDATA rect lists), and the filled area of an
/// EMR_SELECTCLIPPATH path as scanline spans. A region or
/// clip rect taken under a rotated/sheared world transform is
/// a union of device polygons instead, and combining it with
/// the current clip builds a predicate tree over the leaves
/// (pixel-centre membership, the polygon fill rule).
#[derive(Clone)]
enum MetafileClip {
    Rects(MetafileRects),
    Polys(Vec<Vec<(i64, i64)>>),
    /// Filled area of a path (EMF+ SetClipPath): every
    /// figure casts together, so a nested figure is a hole
    /// under the alternate rule and fills under winding —
    /// unlike `Polys`, a union of separate polygons.
    Path {
        polys: Vec<Vec<(i64, i64)>>,
        winding: bool,
    },
    And(Box<MetafileClip>, Box<MetafileClip>),
    Or(Box<MetafileClip>, Box<MetafileClip>),
    Not(Box<MetafileClip>),
}

impl MetafileClip {
    fn contains(&self, x: i64, y: i64) -> bool {
        match self {
            Self::Rects(rects) => rects
                .iter()
                .any(|&(l, t, r, b)| x >= l && x < r && y >= t && y < b),
            Self::Polys(polys) => polys.iter().any(|poly| {
                // Even-odd ray cast at the pixel centre, with
                // polygon_spans' half-open edge rule: crossings
                // at or left of the centre toggle membership.
                let (xc, yc) = (x as f64 + 0.5, y as f64 + 0.5);
                let mut inside = false;
                for i in 0..poly.len() {
                    let (x1, y1) = poly[i];
                    let (x2, y2) = poly[(i + 1) % poly.len()];
                    let (y1f, y2f) = (y1 as f64, y2 as f64);
                    if (y1f <= yc && yc < y2f) || (y2f <= yc && yc < y1f) {
                        let cross = x1 as f64 + (yc - y1f) * (x2 - x1) as f64 / (y2f - y1f);
                        if cross <= xc {
                            inside = !inside;
                        }
                    }
                }
                inside
            }),
            Self::Path { polys, winding } => {
                // Same pixel-centre ray cast as Polys, but
                // crossings accumulate across every figure:
                // alternate toggles, winding counts direction.
                let (xc, yc) = (x as f64 + 0.5, y as f64 + 0.5);
                let mut crossings = 0i64;
                for poly in polys {
                    for i in 0..poly.len() {
                        let (x1, y1) = poly[i];
                        let (x2, y2) = poly[(i + 1) % poly.len()];
                        let (y1f, y2f) = (y1 as f64, y2 as f64);
                        if (y1f <= yc && yc < y2f) || (y2f <= yc && yc < y1f) {
                            let cross = x1 as f64 + (yc - y1f) * (x2 - x1) as f64 / (y2f - y1f);
                            if cross <= xc {
                                crossings += if y2f > y1f { 1 } else { -1 };
                            }
                        }
                    }
                }
                if *winding {
                    crossings != 0
                } else {
                    crossings % 2 != 0
                }
            }
            Self::And(a, b) => a.contains(x, y) && b.contains(x, y),
            Self::Or(a, b) => a.contains(x, y) || b.contains(x, y),
            Self::Not(a) => !a.contains(x, y),
        }
    }

    /// Definitely empty (a leaf with no area, or an And with
    /// an empty side); conservative for the tree forms.
    fn is_empty(&self) -> bool {
        match self {
            Self::Rects(rects) => rects.iter().all(|r| r.2 <= r.0 || r.3 <= r.1),
            Self::Polys(polys) => polys.iter().all(|p| p.len() < 3),
            Self::Path { polys, .. } => polys.iter().all(|p| p.len() < 3),
            Self::And(a, b) => a.is_empty() || b.is_empty(),
            Self::Or(a, b) => a.is_empty() && b.is_empty(),
            Self::Not(_) => false,
        }
    }

    /// Bounding rect `(left, top, right, bottom)`, or `None`
    /// when unbounded (a Not node) or empty.
    fn bbox(&self) -> Option<(i64, i64, i64, i64)> {
        let union = |a: Option<(i64, i64, i64, i64)>, b: Option<(i64, i64, i64, i64)>| match (a, b)
        {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))),
            (a, None) => a,
            (None, b) => b,
        };
        match self {
            Self::Rects(rects) => rects
                .iter()
                .filter(|r| r.2 > r.0 && r.3 > r.1)
                .fold(None, |acc, &r| union(acc, Some(r))),
            Self::Polys(polys) | Self::Path { polys, .. } => polys
                .iter()
                .flatten()
                .fold(None, |acc, &(x, y)| union(acc, Some((x, y, x + 1, y + 1)))),
            Self::And(a, b) => match (a.bbox(), b.bbox()) {
                (Some(a), Some(b)) => clip_rect_intersect(a, b),
                // An unbounded side does not bound the And;
                // the other side does. Both unbounded: None.
                (a, b) => a.or(b),
            },
            Self::Or(a, b) => match (a.bbox(), b.bbox()) {
                (Some(a), Some(b)) => union(Some(a), Some(b)),
                _ => None,
            },
            Self::Not(_) => None,
        }
    }

    /// Predicate-tree size, capped so hostile clip records
    /// cannot force unbounded per-pixel evaluation.
    fn nodes(&self) -> usize {
        match self {
            Self::Rects(_) | Self::Polys(_) | Self::Path { .. } => 1,
            Self::And(a, b) | Self::Or(a, b) => 1 + a.nodes() + b.nodes(),
            Self::Not(a) => 1 + a.nodes(),
        }
    }

    fn offset(&mut self, dx: i64, dy: i64) {
        match self {
            Self::Rects(rects) => {
                for r in rects.iter_mut() {
                    r.0 = r.0.saturating_add(dx).clamp(-CLIP_INF, CLIP_INF);
                    r.2 = r.2.saturating_add(dx).clamp(-CLIP_INF, CLIP_INF);
                    r.1 = r.1.saturating_add(dy).clamp(-CLIP_INF, CLIP_INF);
                    r.3 = r.3.saturating_add(dy).clamp(-CLIP_INF, CLIP_INF);
                }
                rects.retain(|r| r.2 > r.0 && r.3 > r.1);
            }
            Self::Polys(polys) | Self::Path { polys, .. } => {
                for poly in polys.iter_mut() {
                    for pt in poly.iter_mut() {
                        pt.0 = pt.0.saturating_add(dx).clamp(-CLIP_INF, CLIP_INF);
                        pt.1 = pt.1.saturating_add(dy).clamp(-CLIP_INF, CLIP_INF);
                    }
                }
            }
            Self::And(a, b) | Self::Or(a, b) => {
                a.offset(dx, dy);
                b.offset(dx, dy);
            }
            Self::Not(a) => a.offset(dx, dy),
        }
    }
}

/// One path figure: device-coordinate points (converted with the
/// mapping at record time, as GDI stores paths in device space)
/// and whether CloseFigure closed it. Filling closes every
/// figure implicitly; stroking closes only closed figures.
#[derive(Clone)]
struct MetafilePathFigure {
    points: Vec<(i64, i64)>,
    closed: bool,
}

/// EMF path bracket state (EMR_BEGINPATH..EMR_ENDPATH plus the
/// completed path awaiting Fill/Stroke/SelectClip). Curves are
/// flattened to line segments as they are recorded, so
/// EMR_FLATTENPATH is a no-op. WMF has no path records.
struct MetafilePath {
    figures: Vec<MetafilePathFigure>,
    /// Inside BeginPath..EndPath (recording) vs completed.
    open: bool,
    /// Figure MoveTo/LineTo/PolyBezierTo/PolyDraw append to.
    current: Option<usize>,
    /// Logical start of the current figure (CloseFigure leaves
    /// the current position there).
    current_start: Option<(i64, i64)>,
    total_points: usize,
}

/// Hostile-record cap on flattened path points.
const MAX_PATH_POINTS: usize = 1_000_000;

/// Stand-in for the unbounded region an exclude/combine starts
/// from; far outside any i32 record coordinate, small enough
/// that bounds arithmetic cannot overflow.
const CLIP_INF: i64 = 1 << 40;

/// Hostile-record cap on clip rects; past it the decode fails
/// rather than doing unbounded region algebra.
const MAX_CLIP_RECTS: usize = 4096;

fn clip_unbounded(bound: Option<(i64, i64, i64, i64)>) -> MetafileClip {
    // The initial clip region is the playback surface: finite
    // for EMF (header-bounds canvas), unbounded for WMF (no
    // pixel-space canvas in the header). The distinction is
    // observable when OffsetClipRgn shifts a region derived
    // from excluding part of the surface.
    MetafileClip::Rects(vec![
        bound.unwrap_or((-CLIP_INF, -CLIP_INF, CLIP_INF, CLIP_INF))
    ])
}

fn clip_contains(clip: &MetafileClip, x: i64, y: i64) -> bool {
    clip.contains(x, y)
}

/// Hostile-record cap on clip predicate-tree nodes.
const MAX_CLIP_NODES: usize = 1024;

fn clip_rect_intersect(
    a: (i64, i64, i64, i64),
    b: (i64, i64, i64, i64),
) -> Option<(i64, i64, i64, i64)> {
    let r = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (r.2 > r.0 && r.3 > r.1).then_some(r)
}

/// `rects` minus one hole rect, splitting overlapped rects
/// into at most four strips each.
fn clip_subtract(rects: MetafileRects, hole: (i64, i64, i64, i64)) -> Option<MetafileRects> {
    if hole.2 <= hole.0 || hole.3 <= hole.1 {
        return Some(rects);
    }
    let mut out = Vec::new();
    for a in rects {
        if clip_rect_intersect(a, hole).is_none() {
            out.push(a);
            continue;
        }
        let strips = [
            (a.0, a.1, hole.0, a.3),                         // left
            (hole.2, a.1, a.2, a.3),                         // right
            (a.0.max(hole.0), a.1, a.2.min(hole.2), hole.1), // top
            (a.0.max(hole.0), hole.3, a.2.min(hole.2), a.3), // bottom
        ];
        out.extend(strips.into_iter().filter(|r| r.2 > r.0 && r.3 > r.1));
        if out.len() > MAX_CLIP_RECTS {
            return None;
        }
    }
    Some(out)
}

fn clip_intersect_lists(a: &MetafileRects, b: &MetafileRects) -> Option<MetafileRects> {
    let mut out = Vec::new();
    for &ra in a {
        for &rb in b {
            if let Some(r) = clip_rect_intersect(ra, rb) {
                out.push(r);
                if out.len() > MAX_CLIP_RECTS {
                    return None;
                }
            }
        }
    }
    Some(out)
}

/// Device-context state the vector subset tracks. Defaults are
/// the GDI defaults: black solid pen, white solid brush, white
/// background colour, black text colour, OPAQUE bk mode,
/// R2_COPYPEN, ALTERNATE polyfill.
#[derive(Clone)]
struct MetafileDc {
    pen: MetafilePen,
    brush: MetafileBrush,
    /// Background colour/mode: the hatched-brush background and
    /// the dashed-pen gap fill (OPAQUE), or untouched gaps
    /// (TRANSPARENT).
    bk_color: [u8; 3],
    text_color: [u8; 3],
    /// DC_BRUSH/DC_PEN colours (SetDCBrushColor/SetDCPenColor
    /// state): white brush, black pen by default. Saved and
    /// restored with the DC like every other field here. No
    /// metafile record sets them (see [`stock_brush`]), so in
    /// playback they hold their defaults unless a future
    /// record form appears.
    dc_brush_color: [u8; 3],
    dc_pen_color: [u8; 3],
    bk_mode: u32,
    rop2: u32,
    polyfill: u32,
    /// Stretch-blit mode (SetStretchBltMode); the GDI default
    /// is BLACKONWHITE (1). Saved/restored with the DC.
    stretch_mode: u32,
    /// AD_COUNTERCLOCKWISE (1, the GDI default) or AD_CLOCKWISE
    /// (2); validated when an arc/pie/chord is drawn.
    arc_direction: u32,
    /// Miter limit (EMR_SETMITERLIMIT, GDI default 10): a
    /// PS_JOIN_MITER join whose miter ratio exceeds it is
    /// beveled, in WIDENPATH's outline.
    miter_limit: f64,
    cur: (i64, i64),
    /// Brush origin the hatch pattern tiles from, in logical
    /// units (EMF EMR_SETBRUSHORGEX, WMF META_SETBRUSHORG);
    /// saved/restored with the DC.
    brush_org: (i64, i64),
    /// A bitmap is selected: drawing would go somewhere other
    /// than the canvas.
    blocked: bool,
    /// Current clip region in device coordinates (see
    /// [`MetafileClip`]); saved/restored with the DC.
    clip: Option<MetafileClip>,
    /// Selected logical palette; `None` is the default
    /// palette. Saved/restored with the DC.
    palette: Option<Arc<MetafilePalette>>,
    /// Mapping mode / window+viewport extents and origins /
    /// world transform: DC state, saved/restored with it.
    mapping: MetafileMapping,
}

impl Default for MetafileDc {
    fn default() -> Self {
        Self {
            pen: MetafilePen::Solid {
                color: [0, 0, 0],
                alpha: 255,
                width: 1,
                dash: Arc::default(),
                widen: MetafilePenWiden::COSMETIC,
                style: MetafilePenStyle::default(),
            },
            brush: MetafileBrush::Solid {
                color: [255, 255, 255],
                alpha: 255,
            },
            bk_color: [255, 255, 255],
            text_color: [0, 0, 0],
            dc_brush_color: [255, 255, 255],
            dc_pen_color: [0, 0, 0],
            bk_mode: 2,       // OPAQUE
            rop2: 13,         // R2_COPYPEN
            polyfill: 1,      // ALTERNATE
            stretch_mode: 1,  // BLACKONWHITE (GDI default)
            arc_direction: 1, // AD_COUNTERCLOCKWISE
            miter_limit: 10.0,
            cur: (0, 0),
            brush_org: (0, 0),
            blocked: false,
            clip: None,
            palette: None,
            mapping: MetafileMapping::default(),
        }
    }
}

/// Device width of a pen under `xform`: a device-width
/// (stock / PS_COSMETIC) pen is unscaled; a logical width
/// scales by the transform's uniform scale, and a transform
/// without one (anisotropic or sheared — an elliptical pen)
/// is not reproduced. `None` xform (unreproduced mapping)
/// only passes for a device-width pen.
fn pen_device_width(
    width: i64,
    widen: MetafilePenWiden,
    xform: Option<MetafileXform>,
) -> Option<i64> {
    if widen.device_width {
        return Some(width.max(1));
    }
    let scale = xform?.similarity_scale()?;
    MetafileXform::coord(width.max(1) as f64 * scale).map(|w| w.max(1))
}

/// DC state plus the metafile object table and saved-DC stack.
#[derive(Default)]
struct MetafileState {
    dc: MetafileDc,
    saved: Vec<MetafileDc>,
    objects: Vec<Option<MetafileObject>>,
    /// Playback-surface rect bounding the initial clip region
    /// (EMF header canvas; `None` for WMF). Surface property,
    /// not DC state: SaveDC/RestoreDC do not touch it.
    clip_bound: Option<(i64, i64, i64, i64)>,
    /// Meta region (EMR_SETMETARGN): intersected with the DC
    /// clip region for every draw. Not saved/restored with the
    /// DC, matching GDI.
    meta_clip: Option<MetafileClip>,
    /// Path bracket / completed path (EMF only).
    path: Option<MetafilePath>,
}

impl MetafileState {
    /// WMF creation allocates the lowest free table slot.
    fn alloc(&mut self, object: MetafileObject) {
        match self.objects.iter().position(|slot| slot.is_none()) {
            Some(i) => self.objects[i] = Some(object),
            None => self.objects.push(Some(object)),
        }
    }

    /// EMF creation names its handle-table index explicitly.
    fn set(&mut self, index: usize, object: MetafileObject) -> Option<()> {
        if index > 0x10000 {
            return None; // hostile handle index
        }
        if index >= self.objects.len() {
            self.objects.resize_with(index + 1, || None);
        }
        self.objects[index] = Some(object);
        Some(())
    }

    /// Select an object into the DC. Selecting a region makes
    /// it the clip region (GDI SelectObject semantics), so the
    /// caller passes the current mapping transform to convert
    /// its logical rects to device coordinates; `None` (an
    /// unreproduced mapping) fails only when a region is
    /// actually selected.
    fn select(&mut self, index: usize, region_xform: Option<MetafileXform>) -> Option<()> {
        match self.objects.get(index).and_then(|slot| slot.as_ref())? {
            MetafileObject::Pen(pen) => self.dc.pen = pen.clone(),
            MetafileObject::Brush(brush) => self.dc.brush = brush.clone(),
            MetafileObject::Region(rects) => {
                let xform = region_xform?;
                self.dc.clip = Some(xform.region_clip(rects)?);
            }
            MetafileObject::Palette(palette) => self.dc.palette = Some(palette.clone()),
            MetafileObject::Other => {}
            MetafileObject::Unsupported => self.dc.blocked = true,
        }
        Some(())
    }

    /// The brush object at `index` (FillRgn/FrameRgn name their
    /// brush instead of using the DC brush); anything else in
    /// the slot fails.
    fn brush_object(&self, index: usize) -> Option<MetafileBrush> {
        match self.objects.get(index).and_then(|slot| slot.as_ref())? {
            MetafileObject::Brush(brush) => Some(brush.clone()),
            _ => None,
        }
    }

    /// The region object at `index`, in logical coordinates.
    fn region_object(&self, index: usize) -> Option<MetafileRects> {
        match self.objects.get(index).and_then(|slot| slot.as_ref())? {
            MetafileObject::Region(rects) => Some(rects.clone()),
            _ => None,
        }
    }

    /// DIB colour-table interpretation for a blit usage value
    /// against the currently selected palette; an unknown
    /// usage fails.
    fn dib_pal(&self, usage: u32) -> Option<DibPal<'_>> {
        match usage {
            0 => Some(None),
            1 => Some(Some(self.dc.palette.as_deref())),
            _ => None,
        }
    }

    /// Select the palette object at `index` into the DC
    /// (SELECTPALETTE); anything else in the slot fails.
    fn select_palette(&mut self, index: usize) -> Option<()> {
        match self.objects.get(index).and_then(|slot| slot.as_ref())? {
            MetafileObject::Palette(palette) => {
                self.dc.palette = Some(palette.clone());
                Some(())
            }
            _ => None,
        }
    }

    /// Replace a palette's entries (SETPALETTEENTRIES /
    /// ANIMATEPALETTE): `index` names the object (EMF), or
    /// `None` targets the DC palette (WMF). Animate only
    /// replaces entries flagged PC_RESERVED. The DC copy is
    /// kept in sync when it shares the object.
    fn set_palette_entries(
        &mut self,
        index: Option<usize>,
        start: usize,
        entries: MetafilePalette,
        animate: bool,
    ) -> Option<()> {
        let current = match index {
            Some(i) => match self.objects.get(i).and_then(|slot| slot.as_ref())? {
                MetafileObject::Palette(palette) => palette.clone(),
                _ => return None,
            },
            None => self
                .dc
                .palette
                .clone()
                .unwrap_or_else(|| Arc::new(Vec::new())),
        };
        let mut next = (*current).clone();
        if start.checked_add(entries.len())? > next.len() {
            return None;
        }
        for (i, entry) in entries.into_iter().enumerate() {
            if !animate || next[start + i].1 & 1 != 0 {
                next[start + i] = entry;
            }
        }
        let next = Arc::new(next);
        if let Some(i) = index {
            self.objects[i] = Some(MetafileObject::Palette(next.clone()));
        }
        if index.is_none()
            || self
                .dc
                .palette
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, &current))
        {
            self.dc.palette = Some(next);
        }
        Some(())
    }

    /// Resize a palette (RESIZEPALETTE), truncating or
    /// extending with black entries.
    fn resize_palette(&mut self, index: Option<usize>, count: usize) -> Option<()> {
        if count > 0x10000 {
            return None; // hostile palette size
        }
        let current = match index {
            Some(i) => match self.objects.get(i).and_then(|slot| slot.as_ref())? {
                MetafileObject::Palette(palette) => palette.clone(),
                _ => return None,
            },
            None => self
                .dc
                .palette
                .clone()
                .unwrap_or_else(|| Arc::new(Vec::new())),
        };
        let mut next = (*current).clone();
        next.resize(count, ([0, 0, 0], 0));
        let next = Arc::new(next);
        if let Some(i) = index {
            self.objects[i] = Some(MetafileObject::Palette(next.clone()));
        }
        if index.is_none()
            || self
                .dc
                .palette
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, &current))
        {
            self.dc.palette = Some(next);
        }
        Some(())
    }

    /// EMF stock objects, selected with the 0x80000000 flag.
    /// DC_BRUSH/DC_PEN are 18/19 (17 is DEFAULT_GUI_FONT) and
    /// paint with the DC brush/pen colours.
    fn select_stock(&mut self, index: u32) -> Option<()> {
        match index {
            0..=5 | 18 => self.dc.brush = stock_brush(index, self.dc.dc_brush_color)?,
            19 => {
                self.dc.pen = MetafilePen::Solid {
                    color: self.dc.dc_pen_color,
                    alpha: 255,
                    width: 1,
                    dash: Arc::default(),
                    widen: MetafilePenWiden::COSMETIC,
                    style: MetafilePenStyle::default(),
                }
            }
            6 => {
                self.dc.pen = MetafilePen::Solid {
                    color: [255, 255, 255],
                    alpha: 255,
                    width: 1,
                    dash: Arc::default(),
                    widen: MetafilePenWiden::COSMETIC,
                    style: MetafilePenStyle::default(),
                }
            }
            7 => {
                self.dc.pen = MetafilePen::Solid {
                    color: [0, 0, 0],
                    alpha: 255,
                    width: 1,
                    dash: Arc::default(),
                    widen: MetafilePenWiden::COSMETIC,
                    style: MetafilePenStyle::default(),
                }
            }
            8 => self.dc.pen = MetafilePen::Null,
            // Fonts cannot affect the reproduced records.
            // (9 is not a stock object; 17 is DEFAULT_GUI_FONT.)
            10..=14 | 16 | 17 => {}
            15 => self.dc.palette = None, // DEFAULT_PALETTE
            _ => return None,
        }
        Some(())
    }

    fn delete(&mut self, index: usize) {
        if let Some(slot) = self.objects.get_mut(index) {
            *slot = None;
        }
    }

    fn save_dc(&mut self) {
        self.saved.push(self.dc.clone());
    }

    /// RestoreDC semantics: negative is relative to the most
    /// recent save, positive is the absolute saved level.
    fn restore_dc(&mut self, level: i64) -> Option<()> {
        let keep = if level < 0 {
            self.saved.len().checked_sub((-level) as usize)?
        } else if level > 0 {
            (level as usize).checked_sub(1)?
        } else {
            return None;
        };
        if keep >= self.saved.len() {
            return None;
        }
        self.dc = self.saved[keep].clone();
        self.saved.truncate(keep);
        Some(())
    }

    /// IntersectClipRect: clip := clip ∩ region (device
    /// coords; a rect, or its rotated polygon form).
    fn clip_intersect(&mut self, region: MetafileClip) -> Option<()> {
        let cur = self
            .dc
            .clip
            .take()
            .unwrap_or_else(|| clip_unbounded(self.clip_bound));
        self.dc.clip = Some(match (cur, region) {
            (MetafileClip::Rects(a), MetafileClip::Rects(b)) => {
                MetafileClip::Rects(clip_intersect_lists(&a, &b)?)
            }
            (cur, region) => {
                let out = MetafileClip::And(Box::new(cur), Box::new(region));
                if out.nodes() > MAX_CLIP_NODES {
                    return None;
                }
                out
            }
        });
        Some(())
    }

    /// ExcludeClipRect: clip := clip \ region (device coords).
    fn clip_exclude(&mut self, region: MetafileClip) -> Option<()> {
        let cur = self
            .dc
            .clip
            .take()
            .unwrap_or_else(|| clip_unbounded(self.clip_bound));
        self.dc.clip = Some(match (cur, region) {
            (MetafileClip::Rects(mut a), MetafileClip::Rects(b)) => {
                for &hole in &b {
                    a = clip_subtract(a, hole)?;
                }
                MetafileClip::Rects(a)
            }
            (cur, region) => {
                let out =
                    MetafileClip::And(Box::new(cur), Box::new(MetafileClip::Not(Box::new(region))));
                if out.nodes() > MAX_CLIP_NODES {
                    return None;
                }
                out
            }
        });
        Some(())
    }

    /// OffsetClipRgn: translate the clip; no clip is a no-op.
    fn clip_offset(&mut self, dx: i64, dy: i64) {
        if let Some(clip) = &mut self.dc.clip {
            clip.offset(dx, dy);
        }
    }

    /// EMR_EXTSELECTCLIPRGN / EMR_SELECTCLIPPATH combine:
    /// `region` (device coords) combined with the current
    /// clip by RGN_AND/OR/XOR/DIFF/COPY (1..=5). An unbounded
    /// current clip participates as the infinite region.
    /// Rect lists combine by rect algebra; a polygon region
    /// (rotated/sheared) combines as a predicate tree.
    fn clip_combine(&mut self, mode: u32, region: MetafileClip) -> Option<()> {
        if !matches!(mode, 1..=5) {
            return None;
        }
        let cur = self
            .dc
            .clip
            .take()
            .unwrap_or_else(|| clip_unbounded(self.clip_bound));
        let out = match (cur, region) {
            (MetafileClip::Rects(cur), MetafileClip::Rects(region)) => {
                if region.len() > MAX_CLIP_RECTS {
                    return None;
                }
                MetafileClip::Rects(match mode {
                    1 => clip_intersect_lists(&cur, &region)?, // RGN_AND
                    2 => {
                        // RGN_OR
                        let mut out = cur;
                        out.extend(region);
                        if out.len() > MAX_CLIP_RECTS {
                            return None;
                        }
                        out
                    }
                    3 => {
                        // RGN_XOR: (cur \ region) ∪ (region \ cur)
                        let mut a = cur.clone();
                        for &hole in &region {
                            a = clip_subtract(a, hole)?;
                        }
                        let mut b = region;
                        for &hole in &cur {
                            b = clip_subtract(b, hole)?;
                        }
                        a.extend(b);
                        if a.len() > MAX_CLIP_RECTS {
                            return None;
                        }
                        a
                    }
                    4 => {
                        // RGN_DIFF
                        let mut out = cur;
                        for &hole in &region {
                            out = clip_subtract(out, hole)?;
                        }
                        out
                    }
                    _ => region, // RGN_COPY
                })
            }
            (cur, region) => {
                let not = |c: MetafileClip| MetafileClip::Not(Box::new(c));
                let and =
                    |a: MetafileClip, b: MetafileClip| MetafileClip::And(Box::new(a), Box::new(b));
                match mode {
                    1 => and(cur, region),
                    2 => MetafileClip::Or(Box::new(cur), Box::new(region)),
                    3 => MetafileClip::Or(
                        Box::new(and(cur.clone(), not(region.clone()))),
                        Box::new(and(not(cur), region)),
                    ),
                    4 => and(cur, not(region)),
                    _ => region,
                }
            }
        };
        if out.nodes() > MAX_CLIP_NODES {
            return None;
        }
        self.dc.clip = Some(out);
        Some(())
    }

    /// Clip snapshot for a draw: the DC clip region intersected
    /// with the meta region. `None` (outer) only when the
    /// intersection exceeds the rect/node cap.
    fn effective_clip(&self) -> Option<Option<MetafileClip>> {
        match (&self.meta_clip, &self.dc.clip) {
            (None, clip) => Some(clip.clone()),
            (Some(meta), None) => Some(Some(meta.clone())),
            (Some(MetafileClip::Rects(meta)), Some(MetafileClip::Rects(clip))) => {
                clip_intersect_lists(meta, clip).map(|r| Some(MetafileClip::Rects(r)))
            }
            (Some(meta), Some(clip)) => {
                let out = MetafileClip::And(Box::new(meta.clone()), Box::new(clip.clone()));
                (out.nodes() <= MAX_CLIP_NODES).then_some(Some(out))
            }
        }
    }

    /// EMR_SETMETARGN: meta := meta ∩ clip, clip := null. The
    /// effective region is unchanged; later clip operations
    /// start from a null clip but stay bounded by the meta.
    fn set_meta_rgn(&mut self) -> Option<()> {
        let meta = self
            .meta_clip
            .take()
            .unwrap_or_else(|| clip_unbounded(self.clip_bound));
        let clip = self
            .dc
            .clip
            .take()
            .unwrap_or_else(|| clip_unbounded(self.clip_bound));
        self.meta_clip = Some(match (meta, clip) {
            (MetafileClip::Rects(a), MetafileClip::Rects(b)) => {
                MetafileClip::Rects(clip_intersect_lists(&a, &b)?)
            }
            (meta, clip) => {
                let out = MetafileClip::And(Box::new(meta), Box::new(clip));
                if out.nodes() > MAX_CLIP_NODES {
                    return None;
                }
                out
            }
        });
        Some(())
    }

    fn path_open(&self) -> bool {
        self.path.as_ref().is_some_and(|path| path.open)
    }

    /// Append points to the path under construction, enforcing
    /// the hostile-record point cap.
    fn path_extend(&mut self, figure: usize, points: &[(i64, i64)]) -> Option<()> {
        let path = self.path.as_mut()?;
        path.total_points = path.total_points.checked_add(points.len())?;
        if path.total_points > MAX_PATH_POINTS {
            return None;
        }
        path.figures[figure].points.extend_from_slice(points);
        Some(())
    }

    /// Start a new current figure at a device point whose
    /// logical form is `logical`.
    fn path_move_to(&mut self, device: (i64, i64), logical: (i64, i64)) -> Option<()> {
        let path = self.path.as_mut()?;
        path.figures.push(MetafilePathFigure {
            points: Vec::new(),
            closed: false,
        });
        path.current = Some(path.figures.len() - 1);
        path.current_start = Some(logical);
        let figure = path.current.unwrap();
        self.path_extend(figure, &[device])
    }

    /// Append to the current figure, starting one at the current
    /// position (`cur_device`/`cur_logical`) when there is none.
    fn path_line_to(
        &mut self,
        device: (i64, i64),
        cur_device: (i64, i64),
        cur_logical: (i64, i64),
    ) -> Option<()> {
        if self.path.as_ref()?.current.is_none() {
            self.path_move_to(cur_device, cur_logical)?;
        }
        let figure = self.path.as_ref()?.current.unwrap();
        self.path_extend(figure, &[device])
    }

    /// Add a standalone figure (polygon/rect/ellipse/arc/...);
    /// it does not become the current figure.
    fn path_add_figure(&mut self, points: Vec<(i64, i64)>, closed: bool) -> Option<()> {
        let path = self.path.as_mut()?;
        path.figures.push(MetafilePathFigure {
            points: Vec::new(),
            closed,
        });
        let figure = path.figures.len() - 1;
        path.current = None;
        path.current_start = None;
        self.path_extend(figure, &points)
    }

    /// EMR_CLOSEFIGURE: close the current figure; returns its
    /// logical start for the current position. No current
    /// figure is a no-op inside the bracket.
    fn path_close_figure(&mut self) -> Option<Option<(i64, i64)>> {
        let path = self.path.as_mut()?;
        if !path.open {
            return None;
        }
        if let Some(figure) = path.current.take() {
            path.figures[figure].closed = true;
        }
        Some(path.current_start.take())
    }

    /// Take the completed path's figures for Fill/Stroke/
    /// SelectClip (each discards the path, as in GDI). Fails
    /// when there is no path or the bracket is still open.
    fn take_completed_path(&mut self) -> Option<Vec<MetafilePathFigure>> {
        if self.path.as_ref().is_none_or(|path| path.open) {
            return None;
        }
        Some(self.path.take().unwrap().figures)
    }

    /// EMR_WIDENPATH: redefine the completed path as the area
    /// stroking it with the selected pen would paint. GDI
    /// succeeds only for a geometric pen or a CreatePen pen
    /// wider than 1 device unit; with a cosmetic width-1 pen
    /// (dashed or not) the call fails and the path is left
    /// unchanged, which playback reproduces as a no-op. A
    /// dashed geometric pen widens only its dash-on portions,
    /// each dash becoming its own figure with the pen's caps
    /// at the dash ends and joins at the vertices inside it;
    /// the dash phase starts at each figure's start and runs
    /// along its arc length, as when stroking. A null pen and
    /// an unsupported pen fail the decode rather than
    /// guessing. No completed path is malformed, as with
    /// EMR_FLATTENPATH.
    fn widen_path(&mut self, xform: Option<MetafileXform>) -> Option<()> {
        let path = self.path.as_ref().filter(|path| !path.open)?;
        // The path is in device coordinates, so the pen width
        // (and a geometric pen's dash runs) convert with the
        // current mapping; a device-width-1 cosmetic pen stays
        // the GDI WidenPath failure (no-op).
        let (width, dash, cap, join) = match self.pen_device(xform)? {
            MetafilePen::Solid {
                width, dash, widen, ..
            } => {
                if !widen.geometric && width <= 1 {
                    return Some(());
                }
                (width, dash, widen.cap, widen.join)
            }
            MetafilePen::Null | MetafilePen::Unsupported => return None,
        };
        let h = width.max(1) as f64 / 2.0;
        let mut figures = Vec::new();
        let mut total_points = 0usize;
        for figure in &path.figures {
            // Solid: the figure itself. Dashed: its dash-on
            // runs (a closed figure the dash covers whole
            // widens as the solid ring).
            let runs: Vec<(Vec<(f64, f64)>, bool)> = if dash.is_empty() {
                let mut points: Vec<(f64, f64)> = Vec::new();
                for &(x, y) in &figure.points {
                    let point = (x as f64, y as f64);
                    if points.last() != Some(&point) {
                        points.push(point);
                    }
                }
                vec![(points, figure.closed)]
            } else {
                dash_on_runs(figure, &dash)?
            };
            for (points, closed) in runs {
                for widened in widen_polyline(points, closed, h, cap, join, self.dc.miter_limit) {
                    total_points = total_points.checked_add(widened.points.len())?;
                    if total_points > MAX_PATH_POINTS {
                        return None;
                    }
                    figures.push(widened);
                }
            }
        }
        let path = self.path.as_mut().unwrap();
        path.figures = figures;
        path.total_points = total_points;
        path.current = None;
        path.current_start = None;
        Some(())
    }

    fn ensure_drawable(&self) -> Option<()> {
        if self.dc.blocked {
            None
        } else {
            Some(())
        }
    }

    /// Pattern paint for a ternary ROP, validating that drawing
    /// is not blocked and that a pattern-dependent ROP has a
    /// solid, hatched, or pattern brush to take the pattern
    /// from. A hatched pattern operand is only defined under
    /// OPAQUE bk mode; TRANSPARENT fails rather than guessing
    /// whether the background pixels participate in the ROP.
    fn pattern_for(&self, rop: u32, xform: MetafileXform) -> Option<MetafilePattern> {
        self.ensure_drawable()?;
        if metafile_rop_needs_pattern(rop) {
            match self.dc.brush {
                MetafileBrush::Solid { .. } | MetafileBrush::Pattern { .. } => {}
                MetafileBrush::Hatched { .. } if self.dc.bk_mode == 2 => {}
                _ => return None,
            }
        }
        Some(MetafilePattern {
            brush: self.dc.brush.clone(),
            bk_color: self.dc.bk_color,
            text_color: self.dc.text_color,
            org: xform.point(self.dc.brush_org)?,
        })
    }

    /// Validate the current pen for a draw: supported, ROP2 in
    /// range, and bk mode valid when dash gaps consult it.
    /// Dashed pens stroke curved outlines too, the dash phase
    /// measured along the curve's arc length.
    fn validate_pen(&self) -> Option<()> {
        if self.dc.pen == MetafilePen::Unsupported {
            return None;
        }
        if let MetafilePen::Solid { dash, .. } = &self.dc.pen {
            if !(1..=16).contains(&self.dc.rop2) {
                return None;
            }
            if !dash.is_empty() && !matches!(self.dc.bk_mode, 1 | 2) {
                return None;
            }
        }
        Some(())
    }

    /// Brush origin in device coordinates. Only a hatched or
    /// pattern brush reads it, so an unreproduced mapping
    /// (`None`) passes for solid/null fills.
    fn brush_org_device(
        &self,
        brush: &MetafileBrush,
        xform: Option<MetafileXform>,
    ) -> Option<(i64, i64)> {
        match brush {
            MetafileBrush::Hatched { .. } | MetafileBrush::Pattern { .. } => {
                xform?.point(self.dc.brush_org)
            }
            _ => Some(xform.map_or((0, 0), |x| x.point(self.dc.brush_org).unwrap_or((0, 0)))),
        }
    }

    /// Current pen with its width converted to device units.
    /// A geometric pen's dash runs are logical units too, so
    /// they scale with the mapping (rounded, a positive run
    /// staying at least 1 device pixel); a cosmetic pen's
    /// runs are already device units.
    fn pen_device(&self, xform: Option<MetafileXform>) -> Option<MetafilePen> {
        Some(match &self.dc.pen {
            MetafilePen::Solid {
                color,
                alpha,
                width,
                dash,
                widen,
                style,
            } => {
                let device_width = pen_device_width(*width, *widen, xform)?;
                let dash = if widen.geometric && !dash.is_empty() {
                    // pen_device_width already required a
                    // uniform scale for a logical width.
                    let scale = xform?.similarity_scale()?;
                    if (scale - 1.0).abs() < 1e-12 {
                        dash.clone()
                    } else {
                        Arc::from(
                            dash.iter()
                                .map(|&run| {
                                    if run <= 0 {
                                        Some(0)
                                    } else {
                                        MetafileXform::coord(run as f64 * scale).map(|n| n.max(1))
                                    }
                                })
                                .collect::<Option<Vec<i64>>>()?,
                        )
                    }
                } else {
                    dash.clone()
                };
                MetafilePen::Solid {
                    color: *color,
                    alpha: *alpha,
                    width: device_width,
                    dash,
                    widen: *widen,
                    style: style.clone(),
                }
            }
            other => other.clone(),
        })
    }

    fn shape_snapshot(
        &self,
        geom: MetafileGeom,
        pen: MetafilePen,
        brush_org: (i64, i64),
    ) -> Option<MetafileDraw> {
        Some(MetafileDraw::Shape(MetafileShape {
            geom,
            fill: self.dc.brush.clone(),
            pen,
            rop2: self.dc.rop2,
            polyfill: self.dc.polyfill,
            bk_color: self.dc.bk_color,
            text_color: self.dc.text_color,
            bk_mode: self.dc.bk_mode,
            brush_org,
            clip: self.effective_clip()?,
        }))
    }

    /// Build a filled/outlined shape draw from the current DC,
    /// with logical geometry converted by the mapping `xform`.
    /// Fails when the current pen/brush/ROP2/fill-rule is
    /// outside the reproduced subset.
    fn shape(&self, geom: MetafileGeom, xform: MetafileXform) -> Option<MetafileDraw> {
        self.ensure_drawable()?;
        if matches!(geom, MetafileGeom::Pixel(..)) {
            if !(1..=16).contains(&self.dc.rop2) {
                return None;
            }
            return self.shape_snapshot(
                geom.transformed(xform)?,
                self.dc.pen.clone(),
                self.brush_org_device(&self.dc.brush, Some(xform))?,
            );
        }
        let pen_only_arc = matches!(
            geom,
            MetafileGeom::Arc(MetafileArc {
                kind: MetafileArcKind::Arc,
                ..
            })
        );
        self.validate_pen()?;
        if !pen_only_arc {
            // Arc/ArcTo/AngleArc draw with the pen only; the
            // brush (even an unsupported one) cannot affect them.
            if matches!(self.dc.brush, MetafileBrush::Unsupported) {
                return None;
            }
            if matches!(self.dc.brush, MetafileBrush::Hatched { .. })
                && !matches!(self.dc.bk_mode, 1 | 2)
            {
                return None;
            }
        }
        // A rect-like shape under a rotated/sheared transform
        // fills as a polygon, so the polyfill rule must be a
        // reproduced one there too.
        let fills_as_polygon = matches!(geom, MetafileGeom::Polygons(_))
            || (!xform.is_diagonal()
                && matches!(
                    geom,
                    MetafileGeom::Rect(..)
                        | MetafileGeom::Ellipse(..)
                        | MetafileGeom::RoundRect(..)
                        | MetafileGeom::Arc(MetafileArc {
                            kind: MetafileArcKind::Pie | MetafileArcKind::Chord,
                            ..
                        })
                ));
        if fills_as_polygon
            && matches!(
                self.dc.brush,
                MetafileBrush::Solid { .. }
                    | MetafileBrush::Hatched { .. }
                    | MetafileBrush::Pattern { .. }
            )
            && !matches!(self.dc.polyfill, 1 | 2)
        {
            return None;
        }
        self.shape_snapshot(
            geom.transformed(xform)?,
            self.pen_device(Some(xform))?,
            self.brush_org_device(&self.dc.brush, Some(xform))?,
        )
    }

    /// Build a pen-only polyline draw from the current DC.
    fn lines(&self, polylines: Vec<Vec<(i64, i64)>>, xform: MetafileXform) -> Option<MetafileDraw> {
        self.ensure_drawable()?;
        self.validate_pen()?;
        let mut draw = self.shape_snapshot(
            MetafileGeom::Lines(polylines).transformed(xform)?,
            self.pen_device(Some(xform))?,
            self.brush_org_device(&self.dc.brush, Some(xform))?,
        )?;
        if let MetafileDraw::Shape(shape) = &mut draw {
            shape.fill = MetafileBrush::Null;
        }
        Some(draw)
    }

    /// Build a region draw (FillRgn/FrameRgn/PaintRgn/InvertRgn)
    /// from rects already in device coordinates. `brush` is the
    /// brush the record names, or `None` for the DC brush
    /// (PaintRgn); InvertRgn ignores the brush. The mapping
    /// `xform` only converts the brush origin, keeping hatch /
    /// pattern phase aligned with shapes drawn under it.
    fn region_draw(
        &self,
        rects: MetafileClip,
        op: MetafileRegionOp,
        brush: Option<MetafileBrush>,
        xform: Option<MetafileXform>,
    ) -> Option<MetafileDraw> {
        self.ensure_drawable()?;
        let fill = brush.unwrap_or_else(|| self.dc.brush.clone());
        if op != MetafileRegionOp::Invert {
            if matches!(fill, MetafileBrush::Unsupported) {
                return None;
            }
            if matches!(fill, MetafileBrush::Hatched { .. }) && !matches!(self.dc.bk_mode, 1 | 2) {
                return None;
            }
        }
        let brush_org = self.brush_org_device(&fill, xform)?;
        Some(MetafileDraw::Shape(MetafileShape {
            geom: MetafileGeom::Region(rects, op),
            fill,
            pen: MetafilePen::Null,
            rop2: 13, // region ops ignore ROP2 (invert always XORs)
            polyfill: self.dc.polyfill,
            bk_color: self.dc.bk_color,
            text_color: self.dc.text_color,
            bk_mode: self.dc.bk_mode,
            brush_org,
            clip: self.effective_clip()?,
        }))
    }

    /// Build the ETO_OPAQUE rectangle fill of a zero-character
    /// text record: the bk colour over the logical rect,
    /// honouring the clip and ROP2 as text output does. The
    /// pen and brush cannot affect it.
    fn opaque_text_rect(
        &self,
        rect: (i64, i64, i64, i64),
        xform: MetafileXform,
    ) -> Option<MetafileDraw> {
        self.ensure_drawable()?;
        if !(1..=16).contains(&self.dc.rop2) {
            return None;
        }
        Some(MetafileDraw::Shape(MetafileShape {
            geom: MetafileGeom::Rect(rect.0, rect.1, rect.2, rect.3).transformed(xform)?,
            fill: MetafileBrush::Solid {
                color: self.dc.bk_color,
                alpha: 255,
            },
            pen: MetafilePen::Null,
            rop2: self.dc.rop2,
            polyfill: self.dc.polyfill,
            bk_color: self.dc.bk_color,
            text_color: self.dc.text_color,
            bk_mode: self.dc.bk_mode,
            brush_org: (0, 0),
            clip: self.effective_clip()?,
        }))
    }

    /// Build a path draw (FillPath / StrokePath /
    /// StrokeAndFillPath, and pen-only PolyBezier/PolyDraw
    /// outside a bracket). Figures are already in device
    /// coordinates; `xform` (the current mapping, `None` when
    /// unreproduced) only converts the brush origin and the
    /// pen width, keeping hatch/pattern phase aligned with
    /// shapes drawn under the mapping.
    fn path_draw(
        &self,
        figures: Vec<MetafilePathFigure>,
        fill: bool,
        stroke: bool,
        xform: Option<MetafileXform>,
    ) -> Option<MetafileDraw> {
        self.ensure_drawable()?;
        if fill {
            if matches!(self.dc.brush, MetafileBrush::Unsupported) {
                return None;
            }
            if matches!(self.dc.brush, MetafileBrush::Hatched { .. })
                && !matches!(self.dc.bk_mode, 1 | 2)
            {
                return None;
            }
            if matches!(
                self.dc.brush,
                MetafileBrush::Solid { .. }
                    | MetafileBrush::Hatched { .. }
                    | MetafileBrush::Pattern { .. }
            ) && !matches!(self.dc.polyfill, 1 | 2)
            {
                return None;
            }
        }
        if stroke {
            self.validate_pen()?;
        }
        let fill_brush = if fill {
            self.dc.brush.clone()
        } else {
            MetafileBrush::Null
        };
        Some(MetafileDraw::Shape(MetafileShape {
            geom: MetafileGeom::Path(figures),
            brush_org: self.brush_org_device(&fill_brush, xform)?,
            fill: fill_brush,
            pen: if stroke {
                self.pen_device(xform)?
            } else {
                MetafilePen::Null
            },
            rop2: self.dc.rop2,
            polyfill: self.dc.polyfill,
            bk_color: self.dc.bk_color,
            text_color: self.dc.text_color,
            bk_mode: self.dc.bk_mode,
            clip: self.effective_clip()?,
        }))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum MetafileArcKind {
    Arc,
    Pie,
    Chord,
}

/// Elliptical arc sector: `start` is the parametric angle of
/// the start radial (point = centre + (rx cos t, ry sin t) in
/// y-down coordinates, so t increasing is visually clockwise)
/// and `sweep` the signed angle traversed from it (negative =
/// counterclockwise, the GDI default direction; magnitude
/// 2*PI = the complete ellipse GDI draws when the start and
/// end radials coincide). `connect` is the current position an
/// ArcTo/AngleArc line is drawn from to the arc start.
struct MetafileArc {
    rect: (i64, i64, i64, i64),
    start: f64,
    sweep: f64,
    kind: MetafileArcKind,
    connect: Option<(i64, i64)>,
}

impl MetafileArc {
    fn centre_radii(&self) -> (f64, f64, f64, f64) {
        let (l, t, r, b) = self.rect;
        let (l, r) = (l.min(r) as f64, l.max(r) as f64);
        let (t, b) = (t.min(b) as f64, t.max(b) as f64);
        ((l + r) / 2.0, (t + b) / 2.0, (r - l) / 2.0, (b - t) / 2.0)
    }

    fn point_at(&self, t: f64) -> (f64, f64) {
        let (cx, cy, rx, ry) = self.centre_radii();
        (cx + rx * t.cos(), cy + ry * t.sin())
    }

    /// Arc endpoint as a pixel coordinate (for the connecting /
    /// radial / chord segments and the ArcTo current position).
    fn endpoint_px(&self, t: f64) -> (i64, i64) {
        let (x, y) = self.point_at(t);
        (x.round() as i64, y.round() as i64)
    }

    fn angle_in_sweep(&self, t: f64) -> bool {
        let magnitude = self.sweep.abs();
        if magnitude >= std::f64::consts::TAU {
            return true;
        }
        let delta = if self.sweep >= 0.0 {
            (t - self.start).rem_euclid(std::f64::consts::TAU)
        } else {
            (self.start - t).rem_euclid(std::f64::consts::TAU)
        };
        delta <= magnitude + 1e-9
    }

    /// Parametric angle of a pixel centre, in ellipse space.
    fn pixel_angle(&self, x: i64, y: i64) -> f64 {
        let (cx, cy, rx, ry) = self.centre_radii();
        ((y as f64 + 0.5 - cy) / ry).atan2((x as f64 + 0.5 - cx) / rx)
    }
}

/// Build an arc/pie/chord geometry from the GDI radial start/end
/// points (only the direction from the centre matters) and the
/// DC arc direction. Returns the geometry plus the arc end
/// point (the ArcTo current position). A radial point at the
/// centre has no direction: fail rather than guess.
fn metafile_arc_geom(
    rect: (i64, i64, i64, i64),
    start_pt: (i64, i64),
    end_pt: (i64, i64),
    kind: MetafileArcKind,
    arc_direction: u32,
    connect: Option<(i64, i64)>,
) -> Option<(MetafileGeom, (i64, i64))> {
    let counterclockwise = match arc_direction {
        1 => true,  // AD_COUNTERCLOCKWISE
        2 => false, // AD_CLOCKWISE
        _ => return None,
    };
    let mut arc = MetafileArc {
        rect,
        start: 0.0,
        sweep: 0.0,
        kind,
        connect,
    };
    let (cx, cy, rx, ry) = arc.centre_radii();
    if rx <= 0.0 || ry <= 0.0 {
        // Degenerate ellipse: GDI draws nothing.
        return Some((MetafileGeom::Arc(arc), end_pt));
    }
    let angle_of = |pt: (i64, i64)| {
        let dx = (pt.0 as f64 - cx) / rx;
        let dy = (pt.1 as f64 - cy) / ry;
        if dx == 0.0 && dy == 0.0 {
            None
        } else {
            Some(dy.atan2(dx))
        }
    };
    arc.start = angle_of(start_pt)?;
    let end = angle_of(end_pt)?;
    let tau = std::f64::consts::TAU;
    arc.sweep = if counterclockwise {
        let delta = (arc.start - end).rem_euclid(tau);
        if delta == 0.0 {
            -tau
        } else {
            -delta
        }
    } else {
        let delta = (end - arc.start).rem_euclid(tau);
        if delta == 0.0 {
            tau
        } else {
            delta
        }
    };
    let end_px = arc.endpoint_px(arc.start + arc.sweep);
    Some((MetafileGeom::Arc(arc), end_px))
}

/// EMR_ANGLEARC geometry: centre + radius, start/sweep angles
/// in degrees counterclockwise from the positive x-axis (the
/// sweep sign picks the direction, not the DC arc direction).
fn metafile_angle_arc_geom(
    centre: (i64, i64),
    radius: u32,
    start_deg: f32,
    sweep_deg: f32,
    connect: Option<(i64, i64)>,
) -> Option<(MetafileGeom, (i64, i64))> {
    if radius == 0 || !start_deg.is_finite() || !sweep_deg.is_finite() {
        return None;
    }
    let r = radius as i64;
    // y-down parametric angle runs clockwise, hence the sign
    // flip from GDI's counterclockwise degrees.
    let sweep =
        (-(sweep_deg as f64).to_radians()).clamp(-std::f64::consts::TAU, std::f64::consts::TAU);
    let arc = MetafileArc {
        rect: (centre.0 - r, centre.1 - r, centre.0 + r, centre.1 + r),
        start: -(start_deg as f64).to_radians(),
        sweep,
        kind: MetafileArcKind::Arc,
        connect,
    };
    let end_px = arc.endpoint_px(arc.start + arc.sweep);
    Some((MetafileGeom::Arc(arc), end_px))
}

/// What a region record does with its rect list.
#[derive(Clone, Copy, PartialEq)]
enum MetafileRegionOp {
    /// FillRgn / PaintRgn: fill with the shape's brush.
    Fill,
    /// InvertRgn: XOR every pixel in the region.
    Invert,
    /// FrameRgn: border inside the region, filled with the
    /// shape's brush. The stroke (width, height) in logical
    /// units is carried as the device vectors of the logical
    /// x and y axes, so a rotated/sheared frame erodes along
    /// the transformed axes.
    Frame((i64, i64), (i64, i64)),
}

enum MetafileGeom {
    /// (left, top, right, bottom), right/bottom exclusive.
    Rect(i64, i64, i64, i64),
    /// Region (device coords: rect list, or polygons under a
    /// rotated/sheared transform) and its operation.
    Region(MetafileClip, MetafileRegionOp),
    Ellipse(i64, i64, i64, i64),
    /// Rect plus corner-ellipse (width, height).
    RoundRect(i64, i64, i64, i64, i64, i64),
    Polygons(Vec<Vec<(i64, i64)>>),
    Lines(Vec<Vec<(i64, i64)>>),
    /// Path figures: fill (when the brush paints) closes each
    /// figure implicitly, stroke honours the closed flag.
    Path(Vec<MetafilePathFigure>),
    Pixel(i64, i64, [u8; 3]),
    Arc(MetafileArc),
}

impl MetafileGeom {
    /// Logical geometry to device geometry under `xform`.
    /// Diagonal: rect-like bounds normalize under mirroring;
    /// an arc's parametric angles mirror with the axes (sweep
    /// flips sign when exactly one axis mirrors).
    /// Rotated/sheared: points convert through the full
    /// affine; a rect becomes its corner polygon, and
    /// ellipse/roundrect/arc outlines are sampled in logical
    /// space (about one sample per device pixel of arc,
    /// capped) and converted, so fills are the polygon
    /// pixel-centre rule and strokes the sampled polyline —
    /// an approximation of GDI's transformed conic, where
    /// the decode previously failed outright.
    fn transformed(self, xform: MetafileXform) -> Option<Self> {
        let pt = |p: (i64, i64)| xform.point(p);
        let pts = |groups: Vec<Vec<(i64, i64)>>| -> Option<Vec<Vec<(i64, i64)>>> {
            groups
                .into_iter()
                .map(|g| g.into_iter().map(pt).collect())
                .collect()
        };
        if !xform.is_diagonal() {
            // Sampled boundary of the ellipse in `rect` over
            // the parametric range start..start+sweep,
            // converted to device points.
            let sample_arc = |arc: &MetafileArc| -> Option<Vec<(i64, i64)>> {
                let (_, _, rx, ry) = arc.centre_radii();
                let steps = ((arc.sweep.abs() * rx.max(ry) * xform.max_scale()).ceil() as i64)
                    .clamp(8, 2048);
                (0..=steps)
                    .map(|i| {
                        xform.point_f64(
                            arc.point_at(arc.start + arc.sweep * i as f64 / steps as f64),
                        )
                    })
                    .collect()
            };
            return Some(match self {
                Self::Rect(l, t, r, b) => {
                    if r <= l || b <= t {
                        Self::Polygons(Vec::new())
                    } else {
                        Self::Polygons(pts(vec![vec![(l, t), (r, t), (r, b), (l, b)]])?)
                    }
                }
                Self::Region(region, op) => Self::Region(xform.clip(region)?, op),
                Self::Ellipse(l, t, r, b) => {
                    let arc = MetafileArc {
                        rect: (l, t, r, b),
                        start: 0.0,
                        sweep: std::f64::consts::TAU,
                        kind: MetafileArcKind::Arc,
                        connect: None,
                    };
                    let (_, _, rx, ry) = arc.centre_radii();
                    if rx <= 0.0 || ry <= 0.0 {
                        Self::Polygons(Vec::new())
                    } else {
                        let mut points = sample_arc(&arc)?;
                        points.pop(); // last point repeats the first
                        Self::Polygons(vec![points])
                    }
                }
                Self::RoundRect(l, t, r, b, cx, cy) => {
                    if r <= l || b <= t {
                        Self::Polygons(Vec::new())
                    } else {
                        Self::Polygons(pts(vec![flatten_roundrect(l, t, r, b, cx, cy)])?)
                    }
                }
                Self::Polygons(polys) => Self::Polygons(pts(polys)?),
                Self::Lines(lines) => Self::Lines(pts(lines)?),
                Self::Path(figures) => Self::Path(
                    figures
                        .into_iter()
                        .map(|figure| {
                            Some(MetafilePathFigure {
                                points: figure.points.into_iter().map(pt).collect::<Option<_>>()?,
                                closed: figure.closed,
                            })
                        })
                        .collect::<Option<_>>()?,
                ),
                Self::Pixel(x, y, color) => {
                    let (x, y) = pt((x, y))?;
                    Self::Pixel(x, y, color)
                }
                Self::Arc(arc) => {
                    let (cx, cy, rx, ry) = arc.centre_radii();
                    if rx <= 0.0 || ry <= 0.0 {
                        // Degenerate ellipse: GDI draws nothing.
                        match arc.kind {
                            MetafileArcKind::Arc => Self::Lines(Vec::new()),
                            _ => Self::Polygons(Vec::new()),
                        }
                    } else {
                        let points = sample_arc(&arc)?;
                        match arc.kind {
                            MetafileArcKind::Arc => {
                                let mut line = Vec::new();
                                if let Some(from) = arc.connect {
                                    line.push(pt(from)?);
                                }
                                line.extend(points);
                                Self::Lines(vec![line])
                            }
                            MetafileArcKind::Pie => {
                                let mut polygon = vec![xform.point_f64((cx, cy))?];
                                polygon.extend(points);
                                Self::Polygons(vec![polygon])
                            }
                            MetafileArcKind::Chord => Self::Polygons(vec![points]),
                        }
                    }
                }
            });
        }
        Some(match self {
            Self::Rect(l, t, r, b) => {
                let (l, t, r, b) = xform.rect((l, t, r, b))?;
                Self::Rect(l, t, r, b)
            }
            Self::Region(region, op) => Self::Region(xform.clip(region)?, op),
            Self::Ellipse(l, t, r, b) => {
                let (l, t, r, b) = xform.rect((l, t, r, b))?;
                Self::Ellipse(l, t, r, b)
            }
            Self::RoundRect(l, t, r, b, cx, cy) => {
                let (l, t, r, b) = xform.rect((l, t, r, b))?;
                let (cx, cy) = xform.size((cx, cy))?;
                Self::RoundRect(l, t, r, b, cx, cy)
            }
            Self::Polygons(polys) => Self::Polygons(pts(polys)?),
            Self::Lines(lines) => Self::Lines(pts(lines)?),
            Self::Path(figures) => Self::Path(
                figures
                    .into_iter()
                    .map(|figure| {
                        Some(MetafilePathFigure {
                            points: figure.points.into_iter().map(pt).collect::<Option<_>>()?,
                            closed: figure.closed,
                        })
                    })
                    .collect::<Option<_>>()?,
            ),
            Self::Pixel(x, y, color) => {
                let (x, y) = pt((x, y))?;
                Self::Pixel(x, y, color)
            }
            Self::Arc(mut arc) => {
                arc.rect = xform.rect(arc.rect)?;
                arc.connect = match arc.connect {
                    Some(p) => Some(pt(p)?),
                    None => None,
                };
                let (gx, gy) = (xform.a.signum(), xform.d.signum());
                arc.start = (gy * arc.start.sin()).atan2(gx * arc.start.cos());
                arc.sweep *= gx * gy;
                Self::Arc(arc)
            }
        })
    }

    /// Inclusive-exclusive bounds (x, y, w, h) before pen width.
    fn bounds(&self) -> (i64, i64, i64, i64) {
        let points_bounds = |groups: &[Vec<(i64, i64)>]| {
            let mut it = groups.iter().flatten();
            match it.next() {
                None => (0, 0, 0, 0),
                Some(&(x0, y0)) => {
                    let (mut lo_x, mut lo_y, mut hi_x, mut hi_y) = (x0, y0, x0, y0);
                    for &(x, y) in it {
                        lo_x = lo_x.min(x);
                        lo_y = lo_y.min(y);
                        hi_x = hi_x.max(x);
                        hi_y = hi_y.max(y);
                    }
                    (lo_x, lo_y, hi_x - lo_x + 1, hi_y - lo_y + 1)
                }
            }
        };
        match self {
            Self::Region(region, _) => match region.bbox() {
                Some((l, t, r, b)) => (l, t, r - l, b - t),
                None => (0, 0, 0, 0),
            },
            Self::Rect(l, t, r, b)
            | Self::Ellipse(l, t, r, b)
            | Self::RoundRect(l, t, r, b, ..) => {
                let (l, r) = (*l.min(r), *l.max(r));
                let (t, b) = (*t.min(b), *t.max(b));
                (l, t, r - l, b - t)
            }
            Self::Polygons(polys) => {
                let (x, y, w, h) = points_bounds(polys);
                (x, y, (w - 1).max(0), (h - 1).max(0))
            }
            Self::Path(figures) => {
                let groups: Vec<Vec<(i64, i64)>> =
                    figures.iter().map(|figure| figure.points.clone()).collect();
                let (x, y, w, h) = points_bounds(&groups);
                (x, y, (w - 1).max(0), (h - 1).max(0))
            }
            Self::Lines(lines) => points_bounds(lines),
            Self::Pixel(x, y, _) => (*x, *y, 1, 1),
            Self::Arc(arc) => {
                let (cx, cy, rx, ry) = arc.centre_radii();
                if rx <= 0.0 || ry <= 0.0 {
                    return (0, 0, 0, 0);
                }
                // Continuous extent of the swept sector: arc
                // endpoints, any axis extremum inside the sweep,
                // the centre for a pie, and the connect point.
                let mut pts = vec![arc.point_at(arc.start), arc.point_at(arc.start + arc.sweep)];
                for t in [
                    0.0,
                    std::f64::consts::FRAC_PI_2,
                    std::f64::consts::PI,
                    3.0 * std::f64::consts::FRAC_PI_2,
                ] {
                    if arc.angle_in_sweep(t) {
                        pts.push(arc.point_at(t));
                    }
                }
                if arc.kind == MetafileArcKind::Pie {
                    pts.push((cx, cy));
                }
                if let Some((x, y)) = arc.connect {
                    pts.push((x as f64, y as f64));
                }
                let lo_x = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
                let hi_x = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
                let lo_y = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
                let hi_y = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
                // Epsilon so a computed 1.9999999999999996 for an
                // exact 2 does not widen the canvas by a pixel.
                let (x0, y0) = ((lo_x + 1e-9).floor() as i64, (lo_y + 1e-9).floor() as i64);
                (
                    x0,
                    y0,
                    (hi_x - 1e-9).ceil() as i64 - x0,
                    (hi_y - 1e-9).ceil() as i64 - y0,
                )
            }
        }
    }
}

struct MetafileShape {
    geom: MetafileGeom,
    fill: MetafileBrush,
    pen: MetafilePen,
    rop2: u32,
    polyfill: u32,
    /// Bk/text state + brush origin snapshot resolving a
    /// hatched or monochrome-pattern fill and dashed-pen gaps.
    bk_color: [u8; 3],
    text_color: [u8; 3],
    bk_mode: u32,
    brush_org: (i64, i64),
    /// Clip snapshot at record time (device coords).
    clip: Option<MetafileClip>,
}

/// One drawing operation, in record order: DIB blits and vector
/// shapes composite interleaved exactly as recorded.
enum MetafileDraw {
    Blit(MetafileBlit),
    Shape(MetafileShape),
}

impl MetafileDraw {
    fn bounds(&self) -> (i64, i64, i64, i64) {
        let base = self.unclipped_bounds();
        // A clipped draw cannot paint outside its clip's
        // bounding box, so it must not inflate the WMF canvas
        // union; a fully clipped draw contributes nothing.
        let clip = match self {
            Self::Blit(b) => &b.clip,
            Self::Shape(s) => &s.clip,
        };
        let Some(clip) = clip else { return base };
        if clip.is_empty() || base.2 <= 0 || base.3 <= 0 {
            return (0, 0, 0, 0);
        }
        let Some(bbox) = clip.bbox() else {
            return base; // unbounded clip (a Not node)
        };
        match clip_rect_intersect((base.0, base.1, base.0 + base.2, base.1 + base.3), bbox) {
            Some((l, t, r, b)) => (l, t, r - l, b - t),
            None => (0, 0, 0, 0),
        }
    }

    fn unclipped_bounds(&self) -> (i64, i64, i64, i64) {
        match self {
            Self::Blit(b) => {
                let (x, y, w, h) = b.dest;
                (
                    if w < 0 { x + w } else { x },
                    if h < 0 { y + h } else { y },
                    w.abs(),
                    h.abs(),
                )
            }
            Self::Shape(s) => {
                let (width, aligned) = match s.pen {
                    MetafilePen::Solid {
                        width, ref style, ..
                    } => (width.min(0x10000), style.alignment != 0),
                    _ => (0, false),
                };
                // Pen stamp extent around a drawn pixel:
                // [-(width/2), width - width/2) on each axis,
                // plus the half-width shift of a non-centre
                // PenAlignment.
                let shift = if aligned { width / 2 } else { 0 };
                let (pad_lo, pad_hi) = (width / 2 + shift, (width - width / 2 - 1).max(0) + shift);
                match &s.geom {
                    // Line bounds from the pixels actually drawn
                    // (segment endpoints excluded), so a WMF
                    // canvas union stays tight. Hostile segment
                    // lengths fall back to the point bbox.
                    MetafileGeom::Lines(lines) => {
                        let mut extent: Option<(i64, i64, i64, i64)> = None;
                        let mut grow = |x: i64, y: i64| {
                            extent = Some(match extent {
                                None => (x, y, x, y),
                                Some((lo_x, lo_y, hi_x, hi_y)) => {
                                    (lo_x.min(x), lo_y.min(y), hi_x.max(x), hi_y.max(y))
                                }
                            });
                        };
                        for line in lines {
                            for pair in line.windows(2) {
                                let (a, b) = (pair[0], pair[1]);
                                let steps = (b.0 - a.0).abs().max((b.1 - a.1).abs());
                                if steps == 0 {
                                    continue;
                                }
                                if steps > 1_000_000 {
                                    grow(a.0.min(b.0), a.1.min(b.1));
                                    grow(a.0.max(b.0), a.1.max(b.1));
                                    continue;
                                }
                                for i in 0..steps {
                                    let t = i as f64 / steps as f64;
                                    grow(
                                        (a.0 as f64 + (b.0 - a.0) as f64 * t).round() as i64,
                                        (a.1 as f64 + (b.1 - a.1) as f64 * t).round() as i64,
                                    );
                                }
                            }
                        }
                        match extent {
                            None => (0, 0, 0, 0),
                            Some((lo_x, lo_y, hi_x, hi_y)) => (
                                lo_x - pad_lo,
                                lo_y - pad_lo,
                                hi_x - lo_x + 1 + pad_lo + pad_hi,
                                hi_y - lo_y + 1 + pad_lo + pad_hi,
                            ),
                        }
                    }
                    // Polygon outline vertices are drawn pixels,
                    // one past the fill extent on the max sides.
                    MetafileGeom::Polygons(_) | MetafileGeom::Path(_) if width > 0 => {
                        let (x, y, w, h) = s.geom.bounds();
                        (
                            x - pad_lo,
                            y - pad_lo,
                            w + 1 + pad_lo + pad_hi,
                            h + 1 + pad_lo + pad_hi,
                        )
                    }
                    _ => {
                        let (x, y, w, h) = s.geom.bounds();
                        (
                            x - pad_lo,
                            y - pad_lo,
                            w + pad_lo + pad_hi,
                            h + pad_lo + pad_hi,
                        )
                    }
                }
            }
        }
    }
}

/// Binary ROP2 (pen vs dest) per channel, codes 1..=16.
fn apply_rop2(rop2: u32, pen: u8, dest: u8) -> u8 {
    match rop2 {
        1 => 0,              // R2_BLACK
        2 => !(pen | dest),  // R2_NOTMERGEPEN
        3 => !pen & dest,    // R2_MASKNOTPEN
        4 => !pen,           // R2_NOTCOPYPEN
        5 => pen & !dest,    // R2_MASKPENNOT
        6 => !dest,          // R2_NOT
        7 => pen ^ dest,     // R2_XORPEN
        8 => !(pen & dest),  // R2_NOTMASKPEN
        9 => pen & dest,     // R2_MASKPEN
        10 => !(pen ^ dest), // R2_NOTXORPEN
        11 => dest,          // R2_NOP
        12 => !pen | dest,   // R2_MERGENOTPEN
        13 => pen,           // R2_COPYPEN
        14 => pen | !dest,   // R2_MERGEPENNOT
        15 => pen | dest,    // R2_MERGEPEN
        _ => 0xFF,           // R2_WHITE
    }
}

/// Pen paint snapshot for rasterizing one shape: colour/width/
/// dash plus the bk state filling dash gaps and the ROP2.
#[derive(Clone)]
struct MetafilePenPaint<'a> {
    color: [u8; 3],
    alpha: u8,
    width: i64,
    dash: &'a [i64],
    style: MetafilePenStyle,
    bk_color: [u8; 3],
    bk_mode: u32,
    rop2: u32,
}

/// Outer-corner cut of one polyline vertex under a
/// bevel/round/miter-clipped join (or a miter join past
/// its limit): pen pixels in the miter triangle beyond
/// the join boundary do not paint. `dirs` are the
/// incoming/outgoing segment directions, `bisector` the
/// normalized sum of the outer wall normals, and `limit` the
/// boundary the mode measures against (the bevel plane's
/// bisector distance, the round radius, or the clipped
/// miter distance).
#[derive(Clone, Copy)]
struct MetafileJoinCut {
    vertex: (f64, f64),
    dirs: [(f64, f64); 2],
    bisector: (f64, f64),
    mode: u32,
    limit: f64,
}

impl MetafileJoinCut {
    fn cuts(&self, x: i64, y: i64) -> bool {
        let rel = (
            x as f64 + 0.5 - self.vertex.0,
            y as f64 + 0.5 - self.vertex.1,
        );
        let along = rel.0 * self.bisector.0 + rel.1 * self.bisector.1;
        if along <= 0.0 {
            return false;
        }
        // Only the join quadrant (past the vertex along
        // the incoming segment, before it along the
        // outgoing one) is subject to the join; the
        // segment walls themselves always paint.
        if rel.0 * self.dirs[0].0 + rel.1 * self.dirs[0].1 <= 0.0
            || rel.0 * self.dirs[1].0 + rel.1 * self.dirs[1].1 >= 0.0
        {
            return false;
        }
        match self.mode {
            // Round: keep the disc of radius half the width.
            2 => rel.0.hypot(rel.1) > self.limit,
            // Bevel / miter-clipped: keep up to the plane
            // perpendicular to the bisector at `limit`.
            _ => along > self.limit,
        }
    }
}

/// End-cap cut of one open polyline figure under an
/// EMF+ pen: pen pixels past the endpoint (`s > 0` along
/// the outward direction, in pixel offsets from the
/// endpoint pixel) paint only inside the cap shape —
/// nothing for Flat (the line ends at its last point),
/// the width-sized square for Square, the disc of
/// diameter the line width for Round, and the isosceles
/// triangle of base the line width (height half the
/// width) for Triangle (MS-EMFPLUS LineCapType). The
/// perpendicular offset `t` is measured from the stamp
/// centre, so the cap spans the same rows as the line
/// body; `lo..=hi` is the stamp's perpendicular range.
#[derive(Clone, Copy)]
struct MetafileCapCut {
    endpoint: (i64, i64),
    outward: (f64, f64),
    /// True at the figure's start (outward is against the
    /// direction of travel), for compound fractions.
    start: bool,
    cap: u32,
    half: f64,
    lo: f64,
    hi: f64,
}

impl MetafileCapCut {
    /// Whether the pixel offset `(dx, dy)` from the
    /// endpoint lies inside the cap shape past the
    /// endpoint.
    fn contains(&self, dx: f64, dy: f64) -> bool {
        let s = dx * self.outward.0 + dy * self.outward.1;
        if s <= 0.0 {
            return false;
        }
        // Perpendicular offset measured to the right of
        // travel (the outward axis flips at the start), so
        // the cap spans the stamp's `lo..=hi` rows at both
        // ends even for an even pen width.
        let mut t = -dx * self.outward.1 + dy * self.outward.0;
        if self.start {
            t = -t;
        }
        if t < self.lo || t > self.hi {
            return false;
        }
        let t = t - (self.lo + self.hi) / 2.0;
        match self.cap {
            1 => s <= self.half,
            2 => s * s + t * t <= self.half * self.half,
            3 => s <= self.half - t.abs(),
            _ => false,
        }
    }

    fn cuts(&self, x: i64, y: i64) -> bool {
        let (dx, dy) = ((x - self.endpoint.0) as f64, (y - self.endpoint.1) as f64);
        dx * self.outward.0 + dy * self.outward.1 > 0.0 && !self.contains(dx, dy)
    }
}

/// Raster target for vector shapes, clipped to the canvas.
struct MetafileCanvas<'a> {
    rgb24: &'a mut [u8],
    cx: i64,
    cy: i64,
    cw: i64,
    ch: i64,
    /// Clip snapshot of the shape being rasterized.
    clip: Option<&'a MetafileClip>,
    /// Pixels already composited by this shape's alpha
    /// pen: a wide pen's overlapping stamps (and outline
    /// joints) cover a pixel once in GDI+, so the
    /// source-over blend must not apply twice.
    pen_seen: HashSet<(i64, i64)>,
    /// Join cuts of the polyline being stroked (empty for
    /// a miter join within its limit and for every GDI
    /// pen).
    join_cuts: Vec<MetafileJoinCut>,
    /// End-cap cuts of the open polyline being stroked
    /// (empty for closed figures and every GDI pen).
    cap_cuts: Vec<MetafileCapCut>,
}

/// Source-over blend of a solid EMF+ colour over the
/// opaque canvas (CompositingMode.SourceOver, the GDI+
/// default): `src*a/255 + dst*(255-a)/255` per channel,
/// the non-premultiplied ARGB colour scaled by its alpha
/// at composite time. Rounding is to nearest, as the
/// AlphaBlend path does; GDI+'s exact rounding is
/// unverified (DOC-20).
fn blend_over(dst: &mut [u8], color: [u8; 3], alpha: u8) {
    let a = alpha as u32;
    for c in 0..3 {
        dst[c] = ((color[c] as u32 * a + dst[c] as u32 * (255 - a) + 127) / 255) as u8;
    }
}

impl MetafileCanvas<'_> {
    fn plot(&mut self, x: i64, y: i64, color: [u8; 3], rop2: u32) {
        self.plot_alpha(x, y, color, 255, rop2);
    }

    /// Pen plot with source-over alpha: below 255 the
    /// colour blends over the canvas (ROP2 is COPYPEN for
    /// every EMF+ shape, the only alpha source) once per
    /// pixel per shape (see `pen_seen`); alpha 0 paints
    /// nothing.
    fn plot_alpha(&mut self, x: i64, y: i64, color: [u8; 3], alpha: u8, rop2: u32) {
        if x < self.cx || y < self.cy || x >= self.cx + self.cw || y >= self.cy + self.ch {
            return;
        }
        if let Some(clip) = self.clip {
            if !clip_contains(clip, x, y) {
                return;
            }
        }
        if self.join_cuts.iter().any(|cut| cut.cuts(x, y)) {
            return;
        }
        if self.cap_cuts.iter().any(|cut| cut.cuts(x, y)) {
            return;
        }
        if alpha < 255 && !self.pen_seen.insert((x, y)) {
            return;
        }
        let d = (((y - self.cy) * self.cw + (x - self.cx)) * 3) as usize;
        if alpha == 255 {
            for c in 0..3 {
                self.rgb24[d + c] = apply_rop2(rop2, color[c], self.rgb24[d + c]);
            }
        } else if alpha > 0 {
            blend_over(&mut self.rgb24[d..d + 3], color, alpha);
        }
    }

    fn fill_span(&mut self, y: i64, x0: i64, x1: i64, color: [u8; 3], alpha: u8) {
        if y < self.cy || y >= self.cy + self.ch {
            return;
        }
        let x0 = x0.max(self.cx);
        let x1 = x1.min(self.cx + self.cw);
        for x in x0..x1 {
            if let Some(clip) = self.clip {
                if !clip_contains(clip, x, y) {
                    continue;
                }
            }
            let d = (((y - self.cy) * self.cw + (x - self.cx)) * 3) as usize;
            if alpha == 255 {
                self.rgb24[d..d + 3].copy_from_slice(&color);
            } else if alpha > 0 {
                blend_over(&mut self.rgb24[d..d + 3], color, alpha);
            }
        }
    }

    /// Square pen stamp centred on (x, y). The stamp range is
    /// intersected with the canvas, so a hostile pen width
    /// cannot force unbounded work.
    fn stamp(&mut self, x: i64, y: i64, width: i64, color: [u8; 3], alpha: u8, rop2: u32) {
        let lo = -(width / 2);
        let hi = lo + width;
        for sy in (y + lo).max(self.cy)..(y + hi).min(self.cy + self.ch) {
            for sx in (x + lo).max(self.cx)..(x + hi).min(self.cx + self.cw) {
                self.plot_alpha(sx, sy, color, alpha, rop2);
            }
        }
    }

    /// One pen segment. GDI LineTo/Polyline exclude the final
    /// endpoint (`include_end` only for a closed figure's last
    /// vertex, which the next segment would otherwise cover).
    /// The segment is clipped to the canvas (expanded by the pen
    /// width) before stepping, bounding the work. `phase` is
    /// the dash distance already traversed in this figure; it
    /// advances by the full segment length (clipped or not) so
    /// the dash pattern continues across polyline vertices.
    /// Dash gaps paint the bk colour under OPAQUE bk mode and
    /// stay untouched under TRANSPARENT.
    fn segment(
        &mut self,
        a: (i64, i64),
        b: (i64, i64),
        paint: &MetafilePenPaint<'_>,
        include_end: bool,
        phase: &mut f64,
    ) {
        let (width, color, rop2) = (paint.width, paint.color, paint.rop2);
        let pad = (width / 2 + 1) as f64;
        let (mut x0, mut y0) = (a.0 as f64, a.1 as f64);
        let (mut x1, mut y1) = (b.0 as f64, b.1 as f64);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let seg_len = dx.hypot(dy);
        let start_phase = *phase;
        *phase += seg_len;
        let stamp_at = |cv: &mut Self, x: i64, y: i64, distance: f64| {
            if paint.dash.is_empty() && paint.style.compound.is_empty() {
                cv.stamp(x, y, width, color, paint.alpha, rop2);
                return;
            }
            if seg_len == 0.0 {
                // A degenerate segment has no direction to
                // measure compound fractions across; its
                // stamp paints nothing under a compound pen.
                if !paint.style.compound.is_empty() {
                    return;
                }
                if dash_on(paint.dash, distance - paint.style.dash_offset as f64) {
                    cv.stamp(x, y, width, color, paint.alpha, rop2);
                } else if paint.bk_mode == 2 {
                    cv.stamp(x, y, width, paint.bk_color, 255, rop2);
                }
                return;
            }
            // A wide dashed pen's dash ends are cut
            // perpendicular to the segment, not square-stamp
            // shaped: each stamp pixel takes the dash state at
            // its projection onto the segment direction, so a
            // gap stamp cannot bleed bk colour into the dash
            // (or vice versa) along the line.
            let (ux, uy) = (dx / seg_len, dy / seg_len);
            let lo = -(width / 2);
            let hi = lo + width;
            for sy in (y + lo).max(cv.cy)..(y + hi).min(cv.cy + cv.ch) {
                for sx in (x + lo).max(cv.cx)..(x + hi).min(cv.cx + cv.cw) {
                    let at = distance + (sx - x) as f64 * ux + (sy - y) as f64 * uy
                        - paint.style.dash_offset as f64;
                    // A round/triangle DashedLineCap paints
                    // into the gap at both ends of each dash:
                    // the semicircle of diameter the line
                    // width, or the isosceles triangle of
                    // base the line width, centred on the
                    // dash boundary. `t` is the pixel's
                    // perpendicular offset from the stamp
                    // centre, as for the line caps.
                    // Compound line: the pixel paints only
                    // inside a line stripe, by its centre's
                    // fraction across the pen width from the
                    // left of travel (`t` as for the dash
                    // cap below).
                    let compound_on = paint.style.compound.is_empty() || {
                        // Signed distance of the pixel centre
                        // from the centreline, positive to the
                        // right of travel, so fraction 0 is
                        // the left edge and a reversed line
                        // mirrors its stripes.
                        let t = -((sx - x) as f64 + 0.5) * uy + ((sy - y) as f64 + 0.5) * ux;
                        compound_on(
                            &paint.style.compound,
                            (t + width as f64 / 2.0) / width as f64,
                        )
                    };
                    let dash_cap = paint.style.dash_cap != 0 && {
                        let period: i64 = paint.dash.iter().sum();
                        let mut pos = at.rem_euclid(period as f64);
                        let mut gap = None;
                        for (i, run) in paint.dash.iter().enumerate() {
                            if pos < *run as f64 {
                                if i % 2 == 1 {
                                    gap = Some((pos, *run as f64 - pos));
                                }
                                break;
                            }
                            pos -= *run as f64;
                        }
                        match gap {
                            Some((before, after)) => {
                                let t = -((sx - x) as f64) * uy + (sy - y) as f64 * ux
                                    - (2 * lo + width - 1) as f64 / 2.0;
                                let half = width as f64 / 2.0;
                                let covers = |d: f64| match paint.style.dash_cap {
                                    2 => d * d + t * t <= half * half,
                                    3 => d <= half - t.abs(),
                                    _ => false,
                                };
                                // The preceding dash must have
                                // started inside this figure; a
                                // boundary before its start is
                                // the line cap's business.
                                (distance - before >= 0.0 && covers(before)) || covers(after)
                            }
                            None => false,
                        }
                    };
                    if compound_on && (dash_on(paint.dash, at) || dash_cap) {
                        cv.plot_alpha(sx, sy, color, paint.alpha, rop2);
                    } else if paint.bk_mode == 2 && !paint.dash.is_empty() {
                        cv.plot(sx, sy, paint.bk_color, rop2);
                    }
                }
            }
        };
        let (lo_x, hi_x) = (self.cx as f64 - pad, (self.cx + self.cw) as f64 + pad);
        let (lo_y, hi_y) = (self.cy as f64 - pad, (self.cy + self.ch) as f64 + pad);
        let (mut t0, mut t1) = (0.0f64, 1.0f64);
        for (p, q) in [
            (-dx, x0 - lo_x),
            (dx, hi_x - x0),
            (-dy, y0 - lo_y),
            (dy, hi_y - y0),
        ] {
            if p == 0.0 {
                if q < 0.0 {
                    return;
                }
            } else {
                let t = q / p;
                if p < 0.0 {
                    t0 = t0.max(t);
                } else {
                    t1 = t1.min(t);
                }
            }
        }
        if t0 > t1 {
            return;
        }
        x1 = x0 + dx * t1;
        y1 = y0 + dy * t1;
        x0 += dx * t0;
        y0 += dy * t0;
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).ceil() as i64;
        if steps == 0 {
            if include_end {
                stamp_at(self, a.0, a.1, start_phase);
            }
            return;
        }
        let last = if include_end && t1 == 1.0 {
            steps
        } else {
            steps - 1
        };
        for i in 0..=last {
            let t = i as f64 / steps as f64;
            let x = (x0 + (x1 - x0) * t).round() as i64;
            let y = (y0 + (y1 - y0) * t).round() as i64;
            let distance = start_phase + seg_len * (t0 + (t1 - t0) * t);
            stamp_at(self, x, y, distance);
        }
    }

    fn polyline(&mut self, points: &[(i64, i64)], closed: bool, paint: &MetafilePenPaint) {
        if points.len() < 2 {
            return;
        }
        // A non-centre PenAlignment shifts the centreline
        // by half the pen width: Inset/Outset toward or
        // away from a closed figure's interior (an open
        // figure has no interior and keeps the centre),
        // Left/Right to the named side of the direction
        // of travel. Each vertex moves along its angle
        // bisector so both adjoining walls shift by the
        // half width; a near-reversal vertex falls back
        // to the plain bisector shift.
        let aligned;
        let points = if paint.style.alignment != 0 && paint.width > 1 {
            let shift = (paint.width / 2) as f64;
            let mut area2 = 0.0f64;
            for i in 0..points.len() {
                let a = points[i];
                let b = points[(i + 1) % points.len()];
                area2 += a.0 as f64 * b.1 as f64 - b.0 as f64 * a.1 as f64;
            }
            // Left of travel in device coordinates (y
            // down) is (dy, -dx); a closed figure traversed
            // with positive signed area keeps its interior
            // on the right.
            let side = match paint.style.alignment {
                1 if closed => {
                    if area2 > 0.0 {
                        -1.0
                    } else {
                        1.0
                    }
                }
                3 if closed => {
                    if area2 > 0.0 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                2 => 1.0,
                4 => -1.0,
                _ => 0.0,
            };
            if side == 0.0 {
                points
            } else {
                let normal = |a: (i64, i64), b: (i64, i64)| {
                    let (dx, dy) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
                    let len = dx.hypot(dy);
                    if len == 0.0 {
                        (0.0, 0.0)
                    } else {
                        (side * dy / len, -side * dx / len)
                    }
                };
                let n = points.len();
                aligned = (0..n)
                    .map(|i| {
                        let prev = if i == 0 {
                            if closed {
                                normal(points[n - 1], points[0])
                            } else {
                                normal(points[0], points[1])
                            }
                        } else {
                            normal(points[i - 1], points[i])
                        };
                        let next = if i + 1 == n {
                            if closed {
                                normal(points[n - 1], points[0])
                            } else {
                                normal(points[n - 2], points[n - 1])
                            }
                        } else {
                            normal(points[i], points[i + 1])
                        };
                        let sum = (prev.0 + next.0, prev.1 + next.1);
                        let len = sum.0.hypot(sum.1);
                        let offset = if len < 1e-9 {
                            (prev.0 * shift, prev.1 * shift)
                        } else {
                            let unit = (sum.0 / len, sum.1 / len);
                            let denom = unit.0 * prev.0 + unit.1 * prev.1;
                            let scale = if denom > 0.25 { shift / denom } else { shift };
                            (unit.0 * scale, unit.1 * scale)
                        };
                        (
                            (points[i].0 as f64 + offset.0).round() as i64,
                            (points[i].1 as f64 + offset.1).round() as i64,
                        )
                    })
                    .collect::<Vec<_>>();
                &aligned
            }
        } else {
            points
        };
        // Join cuts at every vertex where the figure turns
        // (closed corners included): Bevel and Round cut
        // the miter triangle to their boundary, a Miter
        // join past its limit bevels, and MiterClipped
        // truncates the miter point at the limit.
        let saved_cuts = std::mem::take(&mut self.join_cuts);
        if paint.style.miter_limit.is_finite() {
            let n = points.len();
            let half = paint.width as f64 / 2.0;
            let vertices: Vec<usize> = if closed {
                (0..n).collect()
            } else {
                (1..n - 1).collect()
            };
            for i in vertices {
                let a = points[(i + n - 1) % n];
                let v = points[i];
                let b = points[(i + 1) % n];
                let unit = |p: (i64, i64), q: (i64, i64)| {
                    let (dx, dy) = ((q.0 - p.0) as f64, (q.1 - p.1) as f64);
                    let len = dx.hypot(dy);
                    (len > 0.0).then(|| (dx / len, dy / len))
                };
                let (Some(u), Some(w)) = (unit(a, v), unit(v, b)) else {
                    continue;
                };
                let cross = u.0 * w.1 - u.1 * w.0;
                if cross.abs() < 1e-9 {
                    continue;
                }
                // The outer wall is on the left of travel
                // when the figure turns right (cross > 0 in
                // device coordinates), and vice versa.
                let side = cross.signum();
                let normals = [(side * u.1, -side * u.0), (side * w.1, -side * w.0)];
                let sum = (normals[0].0 + normals[1].0, normals[0].1 + normals[1].1);
                let len = sum.0.hypot(sum.1);
                if len < 1e-9 {
                    continue;
                }
                let bisector = (sum.0 / len, sum.1 / len);
                // Miter length / line width for the turn:
                // 1 / cos(half the angle between segments).
                let cos_half = ((1.0 + u.0 * w.0 + u.1 * w.1) / 2.0).max(0.0).sqrt();
                if cos_half < 1e-9 {
                    continue;
                }
                let ratio = 1.0 / cos_half;
                let bevel_plane = half * cos_half;
                let (mode, limit) = match paint.style.join {
                    1 => (1, bevel_plane),
                    2 => (2, half),
                    3 if ratio > paint.style.miter_limit => (
                        3,
                        (paint.style.miter_limit * paint.width as f64 - half / cos_half)
                            .max(bevel_plane),
                    ),
                    0 if ratio > paint.style.miter_limit => (1, bevel_plane),
                    _ => continue,
                };
                self.join_cuts.push(MetafileJoinCut {
                    vertex: (v.0 as f64, v.1 as f64),
                    dirs: [u, w],
                    bisector,
                    mode,
                    limit,
                });
            }
        }
        // End caps of an open figure under an EMF+ pen
        // (finite miter limit): the square stamp's
        // overshoot past each endpoint is cut to the cap
        // shape, and the shape's extension past the
        // endpoint is painted after the segments. A cap
        // whose dash run is off at that end of the figure
        // paints no extension.
        let saved_caps = std::mem::take(&mut self.cap_cuts);
        let mut cap_paints: Vec<MetafileCapCut> = Vec::new();
        if !closed && paint.style.miter_limit.is_finite() {
            let unit = |p: (i64, i64), q: (i64, i64)| {
                let (dx, dy) = ((q.0 - p.0) as f64, (q.1 - p.1) as f64);
                let len = dx.hypot(dy);
                (len > 0.0).then(|| (dx / len, dy / len))
            };
            let first = points.windows(2).find_map(|pair| unit(pair[0], pair[1]));
            let last = points
                .windows(2)
                .rev()
                .find_map(|pair| unit(pair[0], pair[1]));
            let total: f64 = points
                .windows(2)
                .map(|pair| ((pair[1].0 - pair[0].0) as f64).hypot((pair[1].1 - pair[0].1) as f64))
                .sum();
            let lo = -(paint.width / 2);
            let ends = [
                (
                    points[0],
                    first.map(|u| (-u.0, -u.1)),
                    paint.style.start_cap,
                    0.0,
                    true,
                ),
                (
                    *points.last().unwrap(),
                    last,
                    paint.style.end_cap,
                    total,
                    false,
                ),
            ];
            for (endpoint, outward, cap, at, start) in ends {
                let Some(outward) = outward else { continue };
                let cut = MetafileCapCut {
                    endpoint,
                    outward,
                    start,
                    cap,
                    half: paint.width as f64 / 2.0,
                    lo: lo as f64,
                    hi: (lo + paint.width - 1) as f64,
                };
                self.cap_cuts.push(cut);
                if cap != 0
                    && (paint.dash.is_empty()
                        || dash_on(
                            paint.dash,
                            at - paint.style.dash_offset as f64 - if at > 0.0 { 0.5 } else { 0.0 },
                        ))
                {
                    cap_paints.push(cut);
                }
            }
        }
        // One dash phase per figure, continuing across vertices.
        let mut phase = 0.0;
        for pair in points.windows(2) {
            self.segment(pair[0], pair[1], paint, false, &mut phase);
        }
        if closed {
            self.segment(*points.last().unwrap(), points[0], paint, false, &mut phase);
        }
        for cut in cap_paints {
            let reach = cut.half.ceil() as i64 + 1;
            for y in cut.endpoint.1 - reach..=cut.endpoint.1 + reach {
                for x in cut.endpoint.0 - reach..=cut.endpoint.0 + reach {
                    let (dx, dy) = ((x - cut.endpoint.0) as f64, (y - cut.endpoint.1) as f64);
                    // The cap extension paints only the
                    // compound line stripes, fraction from
                    // the left of travel as in `segment`
                    // (the outward axis flips at the start).
                    let compound_on = paint.style.compound.is_empty() || {
                        let travel = if cut.start {
                            (-cut.outward.0, -cut.outward.1)
                        } else {
                            cut.outward
                        };
                        let t = -(dx + 0.5) * travel.1 + (dy + 0.5) * travel.0;
                        compound_on(
                            &paint.style.compound,
                            (t + paint.width as f64 / 2.0) / paint.width as f64,
                        )
                    };
                    if compound_on && cut.contains(dx, dy) {
                        self.plot_alpha(x, y, paint.color, paint.alpha, paint.rop2);
                    }
                }
            }
        }
        self.cap_cuts = saved_caps;
        self.join_cuts = saved_cuts;
    }

    /// One curved-outline ring pixel at dash distance
    /// `distance` along the outline: pen colour in an on run,
    /// bk colour in a gap under OPAQUE bk mode, untouched in a
    /// gap under TRANSPARENT — the same rule `segment` applies
    /// along a straight line. A pixel's distance comes from
    /// its centre's parametric angle, so a wide pen's dash ends
    /// are cut across the ring (perpendicular to the curve),
    /// not square-stamp shaped.
    fn dash_plot(&mut self, x: i64, y: i64, paint: &MetafilePenPaint<'_>, distance: f64) {
        if dash_on(paint.dash, distance - paint.style.dash_offset as f64) {
            self.plot_alpha(x, y, paint.color, paint.alpha, paint.rop2);
        } else if paint.bk_mode == 2 {
            self.plot(x, y, paint.bk_color, paint.rop2);
        }
    }
}

/// Dash distance of a roundrect outline pixel: arc length
/// along the perimeter from the left-middle point `(l, t+ry)`
/// clockwise (the same start/direction `flatten_roundrect`
/// records for a path figure), straight edges measured along
/// the edge and corners along their quarter ellipse. A
/// degenerate corner ellipse (`cx` or `cy` zero) is a plain
/// rectangle, measured from the top-left corner clockwise.
fn roundrect_dash_distance(
    corner: &EllipseArcLength,
    l: i64,
    t: i64,
    r: i64,
    b: i64,
    cx: i64,
    cy: i64,
    x: i64,
    y: i64,
) -> f64 {
    let (l, r) = (l.min(r) as f64, l.max(r) as f64);
    let (t, b) = (t.min(b) as f64, t.max(b) as f64);
    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
    let rx = (cx as f64 / 2.0).min((r - l) / 2.0).max(0.0);
    let ry = (cy as f64 / 2.0).min((b - t) / 2.0).max(0.0);
    if rx == 0.0 || ry == 0.0 {
        // Rectangle perimeter from (l, t) clockwise; classify
        // by the nearest edge so wide-pen ring pixels inside
        // the rect still measure along their own edge.
        let (w, h) = (r - l, b - t);
        let nearest = [
            (py - t, px - l),
            (r - px, w + (py - t)),
            (b - py, w + h + (r - px)),
            (px - l, 2.0 * w + h + (b - py)),
        ];
        return nearest
            .into_iter()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap()
            .1;
    }
    let quarter = corner.traversed(0.0, std::f64::consts::FRAC_PI_2);
    let top = (r - l) - 2.0 * rx;
    let side = (b - t) - 2.0 * ry;
    // Corner-centre-relative parametric angle, in [0, TAU).
    let angle = |ccx: f64, ccy: f64| {
        ((py - ccy) / ry)
            .atan2((px - ccx) / rx)
            .rem_euclid(std::f64::consts::TAU)
    };
    if px < l + rx && py < t + ry {
        // TL corner, from angle PI (the start point) clockwise.
        corner.traversed(
            std::f64::consts::PI,
            angle(l + rx, t + ry) - std::f64::consts::PI,
        )
    } else if px > r - rx && py < t + ry {
        quarter
            + top
            + corner.traversed(
                1.5 * std::f64::consts::PI,
                angle(r - rx, t + ry) - 1.5 * std::f64::consts::PI,
            )
    } else if px > r - rx && py > b - ry {
        2.0 * quarter + top + side + corner.traversed(0.0, angle(r - rx, b - ry))
    } else if px < l + rx && py > b - ry {
        3.0 * quarter
            + top
            + side
            + top
            + corner.traversed(
                std::f64::consts::FRAC_PI_2,
                angle(l + rx, b - ry) - std::f64::consts::FRAC_PI_2,
            )
    } else if py < t + ry {
        quarter + (px - (l + rx))
    } else if py > b - ry {
        3.0 * quarter + top + side + ((r - rx) - px)
    } else if px > r - rx {
        2.0 * quarter + top + (py - (t + ry))
    } else {
        // Left edge, running up toward the start point.
        4.0 * quarter + 2.0 * top + 2.0 * side - (py - (t + ry))
    }
}

/// Pixel-centre inclusion for an ellipse inscribed in the rect
/// (right/bottom exclusive, as in GDI).
fn ellipse_contains(l: i64, t: i64, r: i64, b: i64, x: i64, y: i64) -> bool {
    let (l, r) = (l.min(r) as f64, l.max(r) as f64);
    let (t, b) = (t.min(b) as f64, t.max(b) as f64);
    let (rx, ry) = ((r - l) / 2.0, (b - t) / 2.0);
    if rx <= 0.0 || ry <= 0.0 {
        return false;
    }
    let dx = (x as f64 + 0.5 - (l + r) / 2.0) / rx;
    let dy = (y as f64 + 0.5 - (t + b) / 2.0) / ry;
    dx * dx + dy * dy <= 1.0
}

/// Pixel-centre inclusion for a rounded rect with corner
/// ellipse (cx, cy).
fn roundrect_contains(l: i64, t: i64, r: i64, b: i64, cx: i64, cy: i64, x: i64, y: i64) -> bool {
    let (l, r) = (l.min(r) as f64, l.max(r) as f64);
    let (t, b) = (t.min(b) as f64, t.max(b) as f64);
    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
    if px < l || px >= r || py < t || py >= b {
        return false;
    }
    let rx = (cx as f64 / 2.0).min((r - l) / 2.0).max(0.0);
    let ry = (cy as f64 / 2.0).min((b - t) / 2.0).max(0.0);
    if rx == 0.0 || ry == 0.0 {
        return true;
    }
    let qx = px.clamp(l + rx, r - rx);
    let qy = py.clamp(t + ry, b - ry);
    let dx = (px - qx) / rx;
    let dy = (py - qy) / ry;
    dx * dx + dy * dy <= 1.0
}

/// Scanline fill spans `(y, x0, x1)` for polygon groups under
/// the polyfill rule (1 ALTERNATE, 2 WINDING), pixel-centre
/// sampling, rows `y0..y1`. Shared by polygon/path fills and by
/// EMR_SELECTCLIPPATH's rect-list conversion. `None` when the
/// row x edge work exceeds the hostile-record cap.
fn polygon_spans(
    groups: &[&[(i64, i64)]],
    polyfill: u32,
    y0: i64,
    y1: i64,
) -> Option<Vec<(i64, i64, i64)>> {
    let edges: Vec<((i64, i64), (i64, i64))> = groups
        .iter()
        .flat_map(|poly| {
            poly.iter()
                .copied()
                .zip(poly.iter().copied().cycle().skip(1))
                .take(poly.len())
        })
        .collect();
    let rows = (y1 - y0).max(0);
    if rows.saturating_mul(edges.len() as i64) > 64_000_000 {
        return None;
    }
    let mut spans = Vec::new();
    for y in y0..y1 {
        let yc = y as f64 + 0.5;
        let mut crossings: Vec<(f64, i64)> = Vec::new();
        for &((x1, y1e), (x2, y2e)) in &edges {
            let (y1f, y2f) = (y1e as f64, y2e as f64);
            if (y1f <= yc && yc < y2f) || (y2f <= yc && yc < y1f) {
                let x = x1 as f64 + (yc - y1f) * (x2 - x1) as f64 / (y2f - y1f);
                crossings.push((x, if y2e > y1e { 1 } else { -1 }));
            }
        }
        crossings.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let mut winding = 0i64;
        let mut span_start: Option<f64> = None;
        for (x, delta) in crossings {
            let was_inside = if polyfill == 2 {
                winding != 0
            } else {
                winding % 2 != 0
            };
            winding += delta;
            let is_inside = if polyfill == 2 {
                winding != 0
            } else {
                winding % 2 != 0
            };
            match (was_inside, is_inside, span_start) {
                (false, true, _) => span_start = Some(x),
                (true, false, Some(start)) => {
                    spans.push((y, (start - 0.5).ceil() as i64, (x - 0.5).ceil() as i64));
                    span_start = None;
                }
                _ => {}
            }
        }
    }
    Some(spans)
}

/// Filled-path area as a rect list for EMR_SELECTCLIPPATH:
/// scanline spans merged vertically where consecutive rows
/// share a span. `None` past the clip rect cap.
fn path_fill_rects(figures: &[MetafilePathFigure], polyfill: u32) -> Option<MetafileClip> {
    let groups: Vec<&[(i64, i64)]> = figures.iter().map(|f| f.points.as_slice()).collect();
    let (mut lo_y, mut hi_y) = (i64::MAX, i64::MIN);
    for figure in figures {
        for &(_, y) in &figure.points {
            lo_y = lo_y.min(y);
            hi_y = hi_y.max(y);
        }
    }
    if lo_y > hi_y {
        return Some(MetafileClip::Rects(Vec::new()));
    }
    let mut rects: MetafileRects = Vec::new();
    for (y, x0, x1) in polygon_spans(&groups, polyfill, lo_y, hi_y)? {
        if x1 <= x0 {
            continue;
        }
        match rects.last_mut() {
            Some(last) if last.0 == x0 && last.2 == x1 && last.3 == y => last.3 = y + 1,
            _ => {
                rects.push((x0, y, x1, y + 1));
                if rects.len() > MAX_CLIP_RECTS {
                    return None;
                }
            }
        }
    }
    Some(MetafileClip::Rects(rects))
}

/// Arc points (endpoints included) of radius `h` around
/// `centre`, from angle `start` sweeping `delta` radians.
fn widen_arc(centre: (f64, f64), h: f64, start: f64, delta: f64) -> Vec<(f64, f64)> {
    let steps = ((delta.abs() * h).ceil() as i64).clamp(4, 128);
    (0..=steps)
        .map(|i| {
            let angle = start + delta * i as f64 / steps as f64;
            (centre.0 + h * angle.cos(), centre.1 + h * angle.sin())
        })
        .collect()
}

/// One side (`sign` +1/-1 along the segment normals) of a
/// widened figure: the offset polyline, with the join style
/// applied on the outer side of each bend and the offset-line
/// intersection on the inner side.
fn widen_side(
    points: &[(f64, f64)],
    dirs: &[(f64, f64)],
    closed: bool,
    sign: f64,
    h: f64,
    join: u32,
    miter_limit: f64,
) -> Vec<(f64, f64)> {
    let normal = |d: (f64, f64)| (-d.1, d.0);
    let mut out = Vec::new();
    for (i, &p) in points.iter().enumerate() {
        let prev = if i > 0 {
            Some(dirs[i - 1])
        } else if closed {
            Some(*dirs.last().unwrap())
        } else {
            None
        };
        let next = if i < dirs.len() {
            Some(dirs[i])
        } else if closed {
            Some(dirs[0])
        } else {
            None
        };
        let (Some(d_prev), Some(d_next)) = (prev, next) else {
            // Open-figure endpoint: one offset point; the cap
            // is added when the outline is assembled.
            let d = prev.or(next).unwrap();
            let n = normal(d);
            out.push((p.0 + sign * n.0 * h, p.1 + sign * n.1 * h));
            continue;
        };
        let (n_prev, n_next) = (normal(d_prev), normal(d_next));
        let a = (p.0 + sign * n_prev.0 * h, p.1 + sign * n_prev.1 * h);
        let b = (p.0 + sign * n_next.0 * h, p.1 + sign * n_next.1 * h);
        let cross = d_prev.0 * d_next.1 - d_prev.1 * d_next.0;
        let dot = d_prev.0 * d_next.0 + d_prev.1 * d_next.1;
        if cross.abs() < 1e-12 && dot > 0.0 {
            out.push(a); // straight through
            continue;
        }
        if dot < -0.9999 {
            // Reversal: the stroke doubles back; bevel both
            // sides rather than spiking to a distant miter.
            out.push(a);
            out.push(b);
            continue;
        }
        // Offset-line intersection (the miter point). The
        // miter ratio |offset| / h is 2 / |n_prev + n_next|.
        let avg = (n_prev.0 + n_next.0, n_prev.1 + n_next.1);
        let avg_len_sq = avg.0 * avg.0 + avg.1 * avg.1;
        let miter = (
            p.0 + sign * avg.0 * 2.0 * h / avg_len_sq,
            p.1 + sign * avg.1 * 2.0 * h / avg_len_sq,
        );
        // The outer side of the bend is opposite the turn.
        let outer = cross * sign < 0.0;
        if !outer {
            out.push(miter);
        } else {
            match join {
                // PS_JOIN_BEVEL, or PS_JOIN_MITER past the
                // miter limit (ratio = 2 / |n_prev + n_next|).
                1 => {
                    out.push(a);
                    out.push(b);
                }
                2 if 2.0 / avg_len_sq.sqrt() <= miter_limit => out.push(miter),
                2 => {
                    out.push(a);
                    out.push(b);
                }
                // PS_JOIN_ROUND: arc around the vertex.
                _ => {
                    let start = (sign * n_prev.1).atan2(sign * n_prev.0);
                    let delta = cross.atan2(dot);
                    out.extend(widen_arc(p, h, start, delta));
                }
            }
        }
    }
    out
}

/// The dash-on runs of one path figure under a dashed pen,
/// as open polylines in device coordinates: the phase starts
/// at the figure's start, runs along arc length across
/// vertices (and around a closed figure, a dash wrapping the
/// start corner staying one run through it), and each run
/// keeps the vertices inside it so widening applies the join
/// style there. A closed figure the dash covers whole comes
/// back as itself with `closed` set, widening to the solid
/// ring. `None` past the hostile-work cap: a tiny dash period
/// over a huge figure would mint unbounded dash figures.
fn dash_on_runs(figure: &MetafilePathFigure, dash: &[i64]) -> Option<Vec<(Vec<(f64, f64)>, bool)>> {
    let mut points: Vec<(f64, f64)> = Vec::new();
    for &(x, y) in &figure.points {
        let point = (x as f64, y as f64);
        if points.last() != Some(&point) {
            points.push(point);
        }
    }
    if figure.closed && points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    if points.len() < 2 {
        // A lone point paints its cap only in an on run.
        return Some(if dash_on(dash, 0.0) {
            vec![(points, figure.closed)]
        } else {
            Vec::new()
        });
    }
    let segments = if figure.closed {
        points.len()
    } else {
        points.len() - 1
    };
    let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut current: Vec<(f64, f64)> = Vec::new();
    // Position in the dash pattern: run index (even = on) and
    // the length left in it. Zero-length runs are skipped; the
    // pattern's total is positive (checked at pen creation,
    // and scaling keeps a positive run at least 1).
    let mut run = 0usize;
    let mut left = dash[0] as f64;
    while left <= 0.0 {
        run = (run + 1) % dash.len();
        left = dash[run] as f64;
    }
    let mut splits = 0usize;
    for i in 0..segments {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        let seg_len = (b.0 - a.0).hypot(b.1 - a.1);
        let mut travelled = 0.0;
        while travelled < seg_len {
            let step = left.min(seg_len - travelled);
            let from = (
                a.0 + (b.0 - a.0) * travelled / seg_len,
                a.1 + (b.1 - a.1) * travelled / seg_len,
            );
            travelled += step;
            left -= step;
            if run % 2 == 0 {
                if current.last() != Some(&from) {
                    current.push(from);
                }
                let to = (
                    a.0 + (b.0 - a.0) * travelled / seg_len,
                    a.1 + (b.1 - a.1) * travelled / seg_len,
                );
                if current.last() != Some(&to) {
                    current.push(to);
                }
            }
            if left <= 0.0 {
                if run % 2 == 0 && !current.is_empty() {
                    runs.push(std::mem::take(&mut current));
                }
                loop {
                    run = (run + 1) % dash.len();
                    left = dash[run] as f64;
                    if left > 0.0 {
                        break;
                    }
                }
                splits += 1;
                if splits > MAX_PATH_POINTS {
                    return None;
                }
            }
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    if figure.closed {
        if runs.len() == 1 && runs[0].first() == points.first() && runs[0].last() == points.first()
        {
            // The dash never turns off: the solid ring.
            return Some(vec![(points, true)]);
        }
        // A dash wrapping the start corner is one run through
        // it, not two capped ends meeting there.
        if runs.len() > 1
            && runs.first().unwrap().first() == points.first()
            && runs.last().unwrap().last() == points.first()
        {
            let mut wrapped = runs.pop().unwrap();
            wrapped.extend(runs.remove(0).into_iter().skip(1));
            runs.push(wrapped);
        }
    }
    Some(runs.into_iter().map(|run| (run, false)).collect())
}

/// Widen one polyline by a pen of half-width `h`: an open
/// figure becomes one closed outline (offset sides plus end
/// caps), a closed figure becomes a ring — the two offset
/// outlines in opposite directions, so the hole stays empty
/// under both ALTERNATE and WINDING fill. Outline points are
/// rounded to device pixels, the same approximation class as
/// the rest of the vector rasterizer (AC27).
fn widen_polyline(
    mut points: Vec<(f64, f64)>,
    closed: bool,
    h: f64,
    cap: u32,
    join: u32,
    miter_limit: f64,
) -> Vec<MetafilePathFigure> {
    points.dedup();
    if closed && points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    let finish = |outline: Vec<(f64, f64)>| {
        let mut rounded: Vec<(i64, i64)> = Vec::new();
        for (x, y) in outline {
            let p = (x.round() as i64, y.round() as i64);
            if rounded.last() != Some(&p) {
                rounded.push(p);
            }
        }
        if rounded.len() > 1 && rounded.first() == rounded.last() {
            rounded.pop();
        }
        MetafilePathFigure {
            points: rounded,
            closed: true,
        }
    };
    if points.is_empty() {
        return Vec::new();
    }
    if points.len() == 1 {
        // A lone point paints only its cap (open figure).
        if closed || cap == 2 {
            return Vec::new(); // closed, or PS_ENDCAP_FLAT
        }
        let p = points[0];
        let outline = if cap == 1 {
            // PS_ENDCAP_SQUARE
            vec![
                (p.0 - h, p.1 - h),
                (p.0 + h, p.1 - h),
                (p.0 + h, p.1 + h),
                (p.0 - h, p.1 + h),
            ]
        } else {
            widen_arc(p, h, 0.0, std::f64::consts::TAU)
        };
        return vec![finish(outline)];
    }
    if closed && points.len() == 2 {
        // A two-point closed figure strokes forth and back;
        // its end joins act as caps (round stays round,
        // bevel/miter flatten).
        return widen_polyline(
            points,
            false,
            h,
            u32::from(join != 0) * 2,
            join,
            miter_limit,
        );
    }
    let segments = if closed {
        points.len()
    } else {
        points.len() - 1
    };
    let dirs: Vec<(f64, f64)> = (0..segments)
        .map(|i| {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            ((b.0 - a.0) / len, (b.1 - a.1) / len)
        })
        .collect();
    let left = widen_side(&points, &dirs, closed, 1.0, h, join, miter_limit);
    let right = widen_side(&points, &dirs, closed, -1.0, h, join, miter_limit);
    if closed {
        let mut inner = right;
        inner.reverse();
        return vec![finish(left), finish(inner)];
    }
    // Open outline: left side forward, end cap, right side
    // back, start cap.
    let cap_points = |p: (f64, f64), d: (f64, f64), end: bool| -> Vec<(f64, f64)> {
        let n = (-d.1, d.0);
        match cap {
            1 => {
                // PS_ENDCAP_SQUARE: extend by h along the
                // segment (outward at the end, backward at
                // the start), left corner first at the end,
                // right corner first at the start.
                let s = if end { 1.0 } else { -1.0 };
                let c = (p.0 + s * d.0 * h, p.1 + s * d.1 * h);
                if end {
                    vec![
                        (c.0 + n.0 * h, c.1 + n.1 * h),
                        (c.0 - n.0 * h, c.1 - n.1 * h),
                    ]
                } else {
                    vec![
                        (c.0 - n.0 * h, c.1 - n.1 * h),
                        (c.0 + n.0 * h, c.1 + n.1 * h),
                    ]
                }
            }
            2 => Vec::new(), // PS_ENDCAP_FLAT
            // PS_ENDCAP_ROUND: semicircle through the outward
            // direction; intermediates only (the side outlines
            // already carry the endpoints).
            _ => {
                let start = if end {
                    n.1.atan2(n.0)
                } else {
                    (-n.1).atan2(-n.0)
                };
                let arc = widen_arc(p, h, start, -std::f64::consts::PI);
                arc[1..arc.len() - 1].to_vec()
            }
        }
    };
    let mut outline = left;
    outline.extend(cap_points(
        *points.last().unwrap(),
        *dirs.last().unwrap(),
        true,
    ));
    outline.extend(right.into_iter().rev());
    outline.extend(cap_points(points[0], dirs[0], false));
    vec![finish(outline)]
}

/// Flatten one cubic Bezier segment into line points (start
/// excluded, end included), segment count scaled by the
/// control-polygon length and capped.
fn flatten_bezier(
    p0: (i64, i64),
    p1: (i64, i64),
    p2: (i64, i64),
    p3: (i64, i64),
) -> Vec<(i64, i64)> {
    let dist = |a: (i64, i64), b: (i64, i64)| ((b.0 - a.0) as f64).hypot((b.1 - a.1) as f64);
    let length = dist(p0, p1) + dist(p1, p2) + dist(p2, p3);
    let steps = ((length / 4.0).ceil() as i64).clamp(8, 256);
    let mut points = Vec::new();
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let u = 1.0 - t;
        let x = u * u * u * p0.0 as f64
            + 3.0 * u * u * t * p1.0 as f64
            + 3.0 * u * t * t * p2.0 as f64
            + t * t * t * p3.0 as f64;
        let y = u * u * u * p0.1 as f64
            + 3.0 * u * u * t * p1.1 as f64
            + 3.0 * u * t * t * p2.1 as f64
            + t * t * t * p3.1 as f64;
        let point = (x.round() as i64, y.round() as i64);
        if points.last() != Some(&point) {
            points.push(point);
        }
    }
    points
}

/// Sample an arc's parametric curve into line points (both
/// endpoints included).
fn flatten_arc(arc: &MetafileArc) -> Vec<(i64, i64)> {
    let (_, _, rx, ry) = arc.centre_radii();
    let steps = ((arc.sweep.abs() * rx.max(ry)).ceil() as i64).clamp(8, 1024);
    (0..=steps)
        .map(|i| arc.endpoint_px(arc.start + arc.sweep * i as f64 / steps as f64))
        .collect()
}

/// Ellipse boundary as a closed-figure point list.
fn flatten_ellipse(l: i64, t: i64, r: i64, b: i64) -> Vec<(i64, i64)> {
    let arc = MetafileArc {
        rect: (l, t, r, b),
        start: 0.0,
        sweep: std::f64::consts::TAU,
        kind: MetafileArcKind::Arc,
        connect: None,
    };
    let mut points = flatten_arc(&arc);
    points.pop(); // last point repeats the first
    points
}

/// Rounded-rect boundary as a closed-figure point list.
fn flatten_roundrect(l: i64, t: i64, r: i64, b: i64, cx: i64, cy: i64) -> Vec<(i64, i64)> {
    let (l, r) = (l.min(r), l.max(r));
    let (t, b) = (t.min(b), t.max(b));
    let rx = (cx as f64 / 2.0).min((r - l) as f64 / 2.0).max(0.0);
    let ry = (cy as f64 / 2.0).min((b - t) as f64 / 2.0).max(0.0);
    if rx == 0.0 || ry == 0.0 {
        return vec![(l, t), (r, t), (r, b), (l, b)];
    }
    // Corner centres with their quarter-ellipse start angles
    // (y-down parametric, clockwise from the top-left corner).
    let corners = [
        (l as f64 + rx, t as f64 + ry, std::f64::consts::PI),
        (r as f64 - rx, t as f64 + ry, 1.5 * std::f64::consts::PI),
        (r as f64 - rx, b as f64 - ry, 0.0),
        (l as f64 + rx, b as f64 - ry, std::f64::consts::FRAC_PI_2),
    ];
    let mut points = Vec::new();
    for (ccx, ccy, start) in corners {
        for i in 0..=8 {
            let angle = start + std::f64::consts::FRAC_PI_2 * i as f64 / 8.0;
            let point = (
                (ccx + rx * angle.cos()).round() as i64,
                (ccy + ry * angle.sin()).round() as i64,
            );
            if points.last() != Some(&point) {
                points.push(point);
            }
        }
    }
    points
}

/// Rasterize one vector shape. Returns `None` only when a
/// hostile polygon would need unbounded scanline work, failing
/// the whole decode instead of returning a partial image.
fn rasterize_metafile_shape(
    shape: &MetafileShape,
    rgb24: &mut [u8],
    canvas: (i64, i64, i64, i64),
) -> Option<()> {
    let mut cv = MetafileCanvas {
        rgb24,
        cx: canvas.0,
        cy: canvas.1,
        cw: canvas.2,
        ch: canvas.3,
        clip: shape.clip.as_ref(),
        pen_seen: HashSet::new(),
        join_cuts: Vec::new(),
        cap_cuts: Vec::new(),
    };
    let has_fill = matches!(
        shape.fill,
        MetafileBrush::Solid { .. }
            | MetafileBrush::Hatched { .. }
            | MetafileBrush::Pattern { .. }
            | MetafileBrush::LinearGradient { .. }
            | MetafileBrush::HatchPlus { .. }
            | MetafileBrush::Texture { .. }
            | MetafileBrush::PathGradient { .. }
            | MetafileBrush::Image { .. }
    );
    let fill_at = |x: i64, y: i64| {
        brush_pixel(
            &shape.fill,
            shape.bk_color,
            shape.text_color,
            shape.bk_mode,
            shape.brush_org,
            x,
            y,
        )
    };
    let pen = match &shape.pen {
        MetafilePen::Solid {
            color,
            alpha,
            width,
            dash,
            style,
            ..
        } => Some(MetafilePenPaint {
            color: *color,
            alpha: *alpha,
            width: *width,
            dash,
            style: style.clone(),
            bk_color: shape.bk_color,
            bk_mode: shape.bk_mode,
            rop2: shape.rop2,
        }),
        _ => None,
    };
    match &shape.geom {
        MetafileGeom::Rect(l, t, r, b) => {
            if has_fill {
                let (l, r) = (*l.min(r), *l.max(r));
                let (t, b) = (*t.min(b), *t.max(b));
                for y in t.max(cv.cy)..b.min(cv.cy + cv.ch) {
                    for x in l.max(cv.cx)..r.min(cv.cx + cv.cw) {
                        if let Some((color, alpha)) = fill_at(x, y) {
                            cv.fill_span(y, x, x + 1, color, alpha);
                        }
                    }
                }
            }
            if let Some(paint) = pen {
                let (l, r) = (*l.min(r), *l.max(r));
                let (t, b) = (*t.min(b), *t.max(b));
                if r > l && b > t {
                    cv.polyline(
                        &[(l, t), (r - 1, t), (r - 1, b - 1), (l, b - 1)],
                        true,
                        &paint,
                    );
                }
            }
        }
        MetafileGeom::Ellipse(l, t, r, b) => {
            let (l, r) = (*l.min(r), *l.max(r));
            let (t, b) = (*t.min(b), *t.max(b));
            if has_fill {
                for y in t.max(cv.cy)..b.min(cv.cy + cv.ch) {
                    for x in l.max(cv.cx)..r.min(cv.cx + cv.cw) {
                        if ellipse_contains(l, t, r, b, x, y) {
                            if let Some((color, alpha)) = fill_at(x, y) {
                                cv.fill_span(y, x, x + 1, color, alpha);
                            }
                        }
                    }
                }
            }
            if let Some(paint) = pen {
                let width = paint.width;
                // Ring between the ellipse and itself shrunk by
                // the pen width (pixel-centre sampling; GDI's
                // exact edge rule is a documented residual):
                // Centre/Inset stroke inside the ellipse rect,
                // Outset strokes in the ring outside it, and
                // Left/Right alignment is not reproduced. A
                // dashed pen's phase is the arc length from
                // angle 0 (the rightmost point) clockwise, as
                // `flatten_ellipse` records the figure. A
                // round/triangle dashed-line cap on the
                // curved outline is not reproduced.
                if (!paint.dash.is_empty() && paint.style.dash_cap != 0)
                    || !paint.style.compound.is_empty()
                {
                    return None;
                }
                let (outer, inner) = match paint.style.alignment {
                    0 | 1 => ((l, t, r, b), (l + width, t + width, r - width, b - width)),
                    3 => ((l - width, t - width, r + width, b + width), (l, t, r, b)),
                    _ => return None,
                };
                let arc_len = (!paint.dash.is_empty())
                    .then(|| EllipseArcLength::new((r - l) as f64 / 2.0, (b - t) as f64 / 2.0));
                let pad = width + 1;
                for y in (t - pad).max(cv.cy)..(b + pad).min(cv.cy + cv.ch) {
                    for x in (l - pad).max(cv.cx)..(r + pad).min(cv.cx + cv.cw) {
                        if ellipse_contains(outer.0, outer.1, outer.2, outer.3, x, y)
                            && !ellipse_contains(inner.0, inner.1, inner.2, inner.3, x, y)
                        {
                            match &arc_len {
                                None => cv.plot_alpha(x, y, paint.color, paint.alpha, shape.rop2),
                                Some(arc_len) => {
                                    let (cx, cy) = ((l + r) as f64 / 2.0, (t + b) as f64 / 2.0);
                                    let theta = ((y as f64 + 0.5 - cy) / ((b - t) as f64 / 2.0))
                                        .atan2((x as f64 + 0.5 - cx) / ((r - l) as f64 / 2.0));
                                    let distance = arc_len
                                        .traversed(0.0, theta.rem_euclid(std::f64::consts::TAU));
                                    cv.dash_plot(x, y, &paint, distance);
                                }
                            }
                        }
                    }
                }
            }
        }
        MetafileGeom::RoundRect(l, t, r, b, cx, cy) => {
            let (l, r) = (*l.min(r), *l.max(r));
            let (t, b) = (*t.min(b), *t.max(b));
            if has_fill {
                for y in t.max(cv.cy)..b.min(cv.cy + cv.ch) {
                    for x in l.max(cv.cx)..r.min(cv.cx + cv.cw) {
                        if roundrect_contains(l, t, r, b, *cx, *cy, x, y) {
                            if let Some((color, alpha)) = fill_at(x, y) {
                                cv.fill_span(y, x, x + 1, color, alpha);
                            }
                        }
                    }
                }
            }
            if let Some(paint) = pen {
                let width = paint.width;
                // As the ellipse ring: Centre/Inset inside
                // the rect, Outset in the ring outside it
                // (corner ellipse grown by the width on
                // each side), Left/Right not reproduced.
                // Dashed phase: perimeter arc length from the
                // left-middle point clockwise (see
                // `roundrect_dash_distance`). A
                // round/triangle dashed-line cap on the
                // curved outline is not reproduced.
                if (!paint.dash.is_empty() && paint.style.dash_cap != 0)
                    || !paint.style.compound.is_empty()
                {
                    return None;
                }
                let (outer, inner) = match paint.style.alignment {
                    0 | 1 => (
                        (l, t, r, b, *cx, *cy),
                        (l + width, t + width, r - width, b - width, *cx, *cy),
                    ),
                    3 => (
                        (
                            l - width,
                            t - width,
                            r + width,
                            b + width,
                            cx + 2 * width,
                            cy + 2 * width,
                        ),
                        (l, t, r, b, *cx, *cy),
                    ),
                    _ => return None,
                };
                let corner = (!paint.dash.is_empty()).then(|| {
                    let rx = (*cx as f64 / 2.0).min((r - l) as f64 / 2.0).max(0.0);
                    let ry = (*cy as f64 / 2.0).min((b - t) as f64 / 2.0).max(0.0);
                    EllipseArcLength::new(rx, ry)
                });
                let pad = width + 1;
                for y in (t - pad).max(cv.cy)..(b + pad).min(cv.cy + cv.ch) {
                    for x in (l - pad).max(cv.cx)..(r + pad).min(cv.cx + cv.cw) {
                        if roundrect_contains(
                            outer.0, outer.1, outer.2, outer.3, outer.4, outer.5, x, y,
                        ) && !roundrect_contains(
                            inner.0, inner.1, inner.2, inner.3, inner.4, inner.5, x, y,
                        ) {
                            match &corner {
                                None => cv.plot_alpha(x, y, paint.color, paint.alpha, shape.rop2),
                                Some(corner) => {
                                    let distance =
                                        roundrect_dash_distance(corner, l, t, r, b, *cx, *cy, x, y);
                                    cv.dash_plot(x, y, &paint, distance);
                                }
                            }
                        }
                    }
                }
            }
        }
        MetafileGeom::Polygons(polys) => {
            if has_fill {
                let groups: Vec<&[(i64, i64)]> = polys.iter().map(|poly| poly.as_slice()).collect();
                let (_, by, _, bh) = shape.geom.bounds();
                let spans = polygon_spans(
                    &groups,
                    shape.polyfill,
                    by.max(cv.cy),
                    (by + bh).min(cv.cy + cv.ch),
                )?;
                for (y, x0, x1) in spans {
                    for fx in x0..x1 {
                        if let Some((color, alpha)) = fill_at(fx, y) {
                            cv.fill_span(y, fx, fx + 1, color, alpha);
                        }
                    }
                }
            }
            if let Some(paint) = pen {
                for poly in polys {
                    cv.polyline(poly, true, &paint);
                }
            }
        }
        MetafileGeom::Path(figures) => {
            if has_fill {
                let groups: Vec<&[(i64, i64)]> = figures
                    .iter()
                    .map(|figure| figure.points.as_slice())
                    .collect();
                let (_, by, _, bh) = shape.geom.bounds();
                let spans = polygon_spans(
                    &groups,
                    shape.polyfill,
                    by.max(cv.cy),
                    (by + bh).min(cv.cy + cv.ch),
                )?;
                for (y, x0, x1) in spans {
                    for fx in x0..x1 {
                        if let Some((color, alpha)) = fill_at(fx, y) {
                            cv.fill_span(y, fx, fx + 1, color, alpha);
                        }
                    }
                }
            }
            if let Some(paint) = pen {
                for figure in figures {
                    cv.polyline(&figure.points, figure.closed, &paint);
                }
            }
        }
        MetafileGeom::Lines(lines) => {
            if let Some(paint) = pen {
                for line in lines {
                    cv.polyline(line, false, &paint);
                }
            }
        }
        MetafileGeom::Arc(arc) => {
            let (l, t, r, b) = arc.rect;
            let (l, r) = (l.min(r), l.max(r));
            let (t, b) = (t.min(b), t.max(b));
            // Pie/chord fill: pixel centres inside the ellipse
            // and inside the sector (pie) or on the arc side of
            // the chord line (chord; boundary centres included).
            if arc.kind != MetafileArcKind::Arc {
                if has_fill {
                    let a = arc.point_at(arc.start);
                    let end = arc.point_at(arc.start + arc.sweep);
                    let mid = arc.point_at(arc.start + arc.sweep / 2.0);
                    let cross =
                        |p: (f64, f64)| (end.0 - a.0) * (p.1 - a.1) - (end.1 - a.1) * (p.0 - a.0);
                    let mid_cross = cross(mid);
                    for y in t.max(cv.cy)..b.min(cv.cy + cv.ch) {
                        for x in l.max(cv.cx)..r.min(cv.cx + cv.cw) {
                            if !ellipse_contains(l, t, r, b, x, y) {
                                continue;
                            }
                            let inside = match arc.kind {
                                MetafileArcKind::Pie => arc.angle_in_sweep(arc.pixel_angle(x, y)),
                                _ => {
                                    arc.sweep.abs() >= std::f64::consts::TAU
                                        || cross((x as f64 + 0.5, y as f64 + 0.5)) * mid_cross
                                            >= -1e-9
                                }
                            };
                            if inside {
                                if let Some((color, alpha)) = fill_at(x, y) {
                                    cv.fill_span(y, x, x + 1, color, alpha);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(paint) = pen {
                // PenAlignment, a non-miter join, non-flat
                // line caps and a round/triangle dashed-line
                // cap are not reproduced on an arc/pie/chord
                // outline.
                if paint.style.alignment != 0
                    || !paint.style.compound.is_empty()
                    || paint.style.join != 0
                    || paint.style.start_cap != 0
                    || paint.style.end_cap != 0
                    || (!paint.dash.is_empty() && paint.style.dash_cap != 0)
                {
                    return None;
                }
                let width = paint.width;
                let start_px = arc.endpoint_px(arc.start);
                let end_px = arc.endpoint_px(arc.start + arc.sweep);
                // One dash phase for the whole figure: an
                // ArcTo/AngleArc connecting line runs into the
                // arc, and a pie/chord closing outline continues
                // after it. The arc's own phase is its arc
                // length from the start radial along the sweep.
                let mut phase = 0.0;
                if let Some(from) = arc.connect {
                    cv.segment(from, start_px, &paint, false, &mut phase);
                }
                let arc_len = (!paint.dash.is_empty())
                    .then(|| EllipseArcLength::new((r - l) as f64 / 2.0, (b - t) as f64 / 2.0));
                // Arc outline: the ellipse ring (as for Ellipse)
                // restricted to the sweep.
                let pad = width / 2 + 1;
                for y in (t - pad).max(cv.cy)..(b + pad).min(cv.cy + cv.ch) {
                    for x in (l - pad).max(cv.cx)..(r + pad).min(cv.cx + cv.cw) {
                        if ellipse_contains(l, t, r, b, x, y)
                            && !ellipse_contains(l + width, t + width, r - width, b - width, x, y)
                            && arc.angle_in_sweep(arc.pixel_angle(x, y))
                        {
                            match &arc_len {
                                None => cv.plot_alpha(x, y, paint.color, paint.alpha, shape.rop2),
                                Some(arc_len) => {
                                    let theta = arc.pixel_angle(x, y);
                                    let delta = if arc.sweep >= 0.0 {
                                        (theta - arc.start).rem_euclid(std::f64::consts::TAU)
                                    } else {
                                        -((arc.start - theta).rem_euclid(std::f64::consts::TAU))
                                    };
                                    let distance = phase + arc_len.traversed(arc.start, delta);
                                    cv.dash_plot(x, y, &paint, distance);
                                }
                            }
                        }
                    }
                }
                if let Some(arc_len) = &arc_len {
                    phase += arc_len.traversed(arc.start, arc.sweep);
                }
                // Closing outline, drawn as one path so joints
                // are not double-plotted under XOR ROP2: pie goes
                // end -> centre (centre excluded), then centre ->
                // start (arc covers start); chord goes end ->
                // start. A complete ellipse needs neither.
                if arc.sweep.abs() < std::f64::consts::TAU {
                    match arc.kind {
                        MetafileArcKind::Pie => {
                            let (cx, cy, _, _) = arc.centre_radii();
                            let centre_px = (cx.floor() as i64, cy.floor() as i64);
                            cv.segment(end_px, centre_px, &paint, false, &mut phase);
                            cv.segment(centre_px, start_px, &paint, false, &mut phase);
                        }
                        MetafileArcKind::Chord => {
                            cv.segment(end_px, start_px, &paint, false, &mut phase);
                        }
                        MetafileArcKind::Arc => {}
                    }
                }
            }
        }
        MetafileGeom::Region(region, op) => {
            let (bx, by, bw, bh) = shape.geom.bounds();
            let x0 = bx.max(cv.cx);
            let x1 = (bx + bw).min(cv.cx + cv.cw);
            let y0 = by.max(cv.cy);
            let y1 = (by + bh).min(cv.cy + cv.ch);
            // Per-pixel region tests are O(leaves); cap the
            // total work like the polygon scanline cap.
            let leaves = match region {
                MetafileClip::Rects(rects) => rects.len(),
                MetafileClip::Polys(polys) => polys.iter().map(|p| p.len()).sum(),
                _ => region.nodes(),
            };
            let work = (x1 - x0).max(0).saturating_mul((y1 - y0).max(0));
            if work.saturating_mul(leaves.max(1) as i64) > 64_000_000 {
                return None;
            }
            for y in y0..y1 {
                for x in x0..x1 {
                    if !clip_contains(region, x, y) {
                        continue;
                    }
                    match *op {
                        MetafileRegionOp::Fill => {
                            if let Some((color, alpha)) = fill_at(x, y) {
                                cv.fill_span(y, x, x + 1, color, alpha);
                            }
                        }
                        // R2_NOT inverts regardless of the colour.
                        MetafileRegionOp::Invert => cv.plot(x, y, [0, 0, 0], 6),
                        MetafileRegionOp::Frame(vx, vy) => {
                            // Interior pixels have their whole
                            // stroke neighbourhood inside the
                            // region; the rest is border. For a
                            // rect list the subset test (not
                            // per-rect erosion) keeps seams
                            // between abutting rects from
                            // drawing. A polygon region (rotated
                            // frame) samples the neighbourhood
                            // corners/edge midpoints along the
                            // transformed logical axes.
                            let interior = match region {
                                MetafileClip::Rects(rects) if vx.1 == 0 && vy.0 == 0 => {
                                    let (fw, fh) = (vx.0.abs(), vy.1.abs());
                                    let test = vec![(x - fw, y - fh, x + fw + 1, y + fh + 1)];
                                    let mut rest = Some(test);
                                    for &hole in rects {
                                        rest = rest.and_then(|r| clip_subtract(r, hole));
                                        if rest.as_ref().is_none_or(|r| r.is_empty()) {
                                            break;
                                        }
                                    }
                                    match rest {
                                        None => return None, // rect cap hit
                                        Some(r) => r.is_empty(),
                                    }
                                }
                                _ => [-1i64, 0, 1].iter().all(|&i| {
                                    [-1i64, 0, 1].iter().all(|&j| {
                                        clip_contains(
                                            region,
                                            x + i * vx.0 + j * vy.0,
                                            y + i * vx.1 + j * vy.1,
                                        )
                                    })
                                }),
                            };
                            if !interior {
                                if let Some((color, alpha)) = fill_at(x, y) {
                                    cv.fill_span(y, x, x + 1, color, alpha);
                                }
                            }
                        }
                    }
                }
            }
        }
        MetafileGeom::Pixel(x, y, color) => {
            cv.plot(*x, *y, *color, shape.rop2);
        }
    }
    Some(())
}

/// Logical-to-device affine transform
/// `device = (a*x + c*y + tx, b*x + d*y + ty)` (the XFORM
/// convention: eM11=a, eM12=b, eM21=c, eM22=d), composed
/// from the world transform under the diagonal page mapping.
/// Coordinates round to the nearest device pixel, as LPtoDP
/// does. A diagonal transform (b = c = 0, negative scales
/// mirror) keeps every consumer in axis-aligned form; a
/// rotated/sheared one converts point/line/polygon/path
/// geometry and rect-like shapes as polygons, DIB blit dest
/// rects as parallelograms (inverse-mapped per pixel), and
/// clip/region rect lists as device polygons.
#[derive(Clone, Copy)]
struct MetafileXform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl MetafileXform {
    const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    fn coord(v: f64) -> Option<i64> {
        let r = v.round();
        (r.is_finite() && r.abs() <= (1i64 << 40) as f64).then_some(r as i64)
    }

    fn is_diagonal(&self) -> bool {
        self.b == 0.0 && self.c == 0.0
    }

    fn point_f64(&self, (x, y): (f64, f64)) -> Option<(i64, i64)> {
        Some((
            Self::coord(x * self.a + y * self.c + self.tx)?,
            Self::coord(x * self.b + y * self.d + self.ty)?,
        ))
    }

    fn point(&self, (x, y): (i64, i64)) -> Option<(i64, i64)> {
        self.point_f64((x as f64, y as f64))
    }

    /// Uniform scale of a similarity transform (rotation /
    /// mirroring plus one scale: the x and y basis images
    /// orthogonal and equal in length), or `None` for an
    /// anisotropic/sheared one, whose logical pen width has
    /// no single device width (an elliptical pen).
    fn similarity_scale(&self) -> Option<f64> {
        let (nx, ny) = (
            self.a * self.a + self.b * self.b,
            self.c * self.c + self.d * self.d,
        );
        let tol = 1e-9 * nx.max(ny);
        if nx == 0.0 || (nx - ny).abs() > tol || (self.a * self.c + self.b * self.d).abs() > tol {
            return None;
        }
        Some(nx.sqrt())
    }

    /// Upper bound on the length scale, for sizing curve
    /// sampling in device pixels.
    fn max_scale(&self) -> f64 {
        (self.a * self.a + self.b * self.b + self.c * self.c + self.d * self.d).sqrt()
    }

    /// Logical rect (right/bottom exclusive) to device rect,
    /// normalized so left <= right and top <= bottom even
    /// under a mirroring scale. Diagonal transforms only: a
    /// rotated rect is not a device rect.
    fn rect(&self, (l, t, r, b): (i64, i64, i64, i64)) -> Option<(i64, i64, i64, i64)> {
        if !self.is_diagonal() {
            return None;
        }
        let (x0, y0) = self.point((l, t))?;
        let (x1, y1) = self.point((r, b))?;
        Some((x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)))
    }

    /// Logical dest rect `(x, y, w, h)` to its device form:
    /// a signed dest rect under a diagonal transform (a
    /// mirroring scale or negative logical size keeps the
    /// size signed so the blit compositor flips the source,
    /// as GDI mirroring does), or the dest parallelogram's
    /// bounding box plus the affine corners under a
    /// rotated/sheared transform. `filter` is the stretch
    /// mode footprint filtering (off for SetDIBitsToDevice).
    fn blit_dest(
        &self,
        (x, y, w, h): (i64, i64, i64, i64),
        filter: bool,
    ) -> Option<((i64, i64, i64, i64), Option<MetafileAffine>)> {
        if self.is_diagonal() {
            let (x0, y0) = self.point((x, y))?;
            let (x1, y1) = self.point((x.checked_add(w)?, y.checked_add(h)?))?;
            return Some(((x0, y0, x1 - x0, y1 - y0), None));
        }
        let corners = [
            self.point((x, y))?,
            self.point((x.checked_add(w)?, y))?,
            self.point((x, y.checked_add(h)?))?,
        ];
        let (ax, ay) = (corners[1].0 - corners[0].0, corners[1].1 - corners[0].1);
        let (bx, by) = (corners[2].0 - corners[0].0, corners[2].1 - corners[0].1);
        if ax * by - ay * bx == 0 {
            return None; // degenerate dest parallelogram
        }
        let p3 = (corners[1].0 + bx, corners[1].1 + by);
        let xs = [corners[0].0, corners[1].0, corners[2].0, p3.0];
        let ys = [corners[0].1, corners[1].1, corners[2].1, p3.1];
        let dest = (
            *xs.iter().min().unwrap(),
            *ys.iter().min().unwrap(),
            xs.iter().max().unwrap() - xs.iter().min().unwrap(),
            ys.iter().max().unwrap() - ys.iter().min().unwrap(),
        );
        Some((
            dest,
            Some(MetafileAffine {
                corners,
                dest_size: (w.abs(), h.abs()),
                mask_skip: false,
                filter,
            }),
        ))
    }

    /// Device vector of a logical size (frame-region stroke
    /// axes, brush-origin-style offsets): the linear part
    /// only, rounded like a point.
    fn vector(&self, (x, y): (i64, i64)) -> Option<(i64, i64)> {
        Some((
            Self::coord(x as f64 * self.a + y as f64 * self.c)?,
            Self::coord(x as f64 * self.b + y as f64 * self.d)?,
        ))
    }

    /// Logical rect as a device clip region: the rect itself
    /// under a diagonal transform, its corner polygon under a
    /// rotated/sheared one. A degenerate rect is empty.
    fn rect_clip(&self, rect: (i64, i64, i64, i64)) -> Option<MetafileClip> {
        if rect.2 == rect.0 || rect.3 == rect.1 {
            return Some(MetafileClip::Rects(Vec::new()));
        }
        if self.is_diagonal() {
            return Some(MetafileClip::Rects(vec![self.rect(rect)?]));
        }
        let (l, t, r, b) = rect;
        Some(MetafileClip::Polys(vec![vec![
            self.point((l, t))?,
            self.point((r, t))?,
            self.point((r, b))?,
            self.point((l, b))?,
        ]]))
    }

    /// Logical region rect list as a device clip region.
    fn region_clip(&self, rects: &MetafileRects) -> Option<MetafileClip> {
        if rects.len() > MAX_CLIP_RECTS {
            return None;
        }
        if self.is_diagonal() {
            return Some(MetafileClip::Rects(
                rects.iter().map(|&r| self.rect(r)).collect::<Option<_>>()?,
            ));
        }
        let mut polys = Vec::new();
        for &rect in rects {
            if let MetafileClip::Polys(mut p) = self.rect_clip(rect)? {
                polys.append(&mut p);
            }
        }
        Some(MetafileClip::Polys(polys))
    }

    /// Transform a clip region's leaves (region geometry
    /// recorded in logical coordinates).
    fn clip(&self, clip: MetafileClip) -> Option<MetafileClip> {
        Some(match clip {
            MetafileClip::Rects(rects) => self.region_clip(&rects)?,
            MetafileClip::Polys(polys) => MetafileClip::Polys(
                polys
                    .into_iter()
                    .map(|poly| poly.into_iter().map(|pt| self.point(pt)).collect())
                    .collect::<Option<_>>()?,
            ),
            MetafileClip::Path { polys, winding } => MetafileClip::Path {
                polys: polys
                    .into_iter()
                    .map(|poly| poly.into_iter().map(|pt| self.point(pt)).collect())
                    .collect::<Option<_>>()?,
                winding,
            },
            MetafileClip::And(a, b) => {
                MetafileClip::And(Box::new(self.clip(*a)?), Box::new(self.clip(*b)?))
            }
            MetafileClip::Or(a, b) => {
                MetafileClip::Or(Box::new(self.clip(*a)?), Box::new(self.clip(*b)?))
            }
            MetafileClip::Not(a) => MetafileClip::Not(Box::new(self.clip(*a)?)),
        })
    }

    /// Device size of a logical size (roundrect corner ellipse).
    /// Diagonal transforms only.
    fn size(&self, (w, h): (i64, i64)) -> Option<(i64, i64)> {
        if !self.is_diagonal() {
            return None;
        }
        Some((
            Self::coord(w as f64 * self.a.abs())?,
            Self::coord(h as f64 * self.d.abs())?,
        ))
    }
}

/// Mapping state shared by the WMF/EMF walks, held in the DC
/// so SaveDC/RestoreDC save and restore it as in GDI:
/// MM_TEXT (extents ignored, 1 unit = 1 pixel), the fixed
/// metric modes (MM_LOMETRIC/MM_HIMETRIC/MM_LOENGLISH/
/// MM_HIENGLISH/MM_TWIPS: extents ignored, logical unit
/// scaled at the 96-dpi playback device this rasterizer
/// assumes throughout, y axis up), MM_ANISOTROPIC scaled
/// window/viewport extents, MM_ISOTROPIC with the viewport
/// extent adjusted at set time to the smaller axis scale
/// (as GDI does, so the adjusted extent is what a later
/// mode switch or Scale*Ext sees), and a world transform
/// (scale/translate/mirroring, rotation, shear) composed
/// under the page mapping. The window/viewport origins
/// apply in every mode. A rotated/sheared world transform
/// converts vector geometry through the full affine, blit
/// dest rects as inverse-mapped parallelograms, and
/// clip/region rect lists as device polygons. Approximations vs
/// GDI: the
/// adjusted viewport extent is kept fractional (GDI stores
/// integer extents, so its adjustment rounds), and with
/// only one extent ever set the page scale stays identity
/// instead of using GDI's default extent for the other.
#[derive(Clone)]
struct MetafileMapping {
    mode: u32,
    window_ext: Option<(f64, f64)>,
    viewport_ext: Option<(f64, f64)>,
    window_org: (i64, i64),
    viewport_org: (i64, i64),
    /// XFORM eM11, eM12, eM21, eM22, eDx, eDy.
    world: [f64; 6],
}

impl Default for MetafileMapping {
    fn default() -> Self {
        Self {
            mode: 1, // MM_TEXT
            window_ext: None,
            viewport_ext: None,
            window_org: (0, 0),
            viewport_org: (0, 0),
            world: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }
}

impl MetafileMapping {
    /// SetWindowExtEx/SetViewportExtEx with a zero component
    /// fail in GDI and leave the extent unchanged.
    fn set_window_ext(&mut self, x: i64, y: i64) {
        if x != 0 && y != 0 {
            self.window_ext = Some((x as f64, y as f64));
            self.fix_isotropic();
        }
    }

    fn set_viewport_ext(&mut self, x: i64, y: i64) {
        if x != 0 && y != 0 {
            self.viewport_ext = Some((x as f64, y as f64));
            self.fix_isotropic();
        }
    }

    /// SetMapMode: switching to MM_ISOTROPIC adjusts the
    /// viewport extent already in place, as GDI does.
    fn set_mode(&mut self, mode: u32) {
        self.mode = mode;
        self.fix_isotropic();
    }

    /// MM_ISOTROPIC adjustment: shrink the viewport extent
    /// component with the larger axis scale so both axes
    /// scale by the smaller of |vx/wx| and |vy/wy|, signs
    /// preserved. Runs at extent/mode set time (not at draw
    /// time), so a later MM_ANISOTROPIC switch or Scale*Ext
    /// operates on the adjusted extent, matching GDI. No-op
    /// outside MM_ISOTROPIC or before both extents are set.
    fn fix_isotropic(&mut self) {
        if self.mode != 7 {
            return;
        }
        let (Some(w), Some(v)) = (self.window_ext, self.viewport_ext) else {
            return;
        };
        let (sx, sy) = ((v.0 / w.0).abs(), (v.1 / w.1).abs());
        if !sx.is_finite() || !sy.is_finite() || sx == 0.0 || sy == 0.0 {
            return;
        }
        let scale = sx.min(sy);
        self.viewport_ext = Some((
            v.0.signum() * w.0.abs() * scale,
            v.1.signum() * w.1.abs() * scale,
        ));
    }

    /// ScaleWindowExtEx/ScaleViewportExtEx: multiply the
    /// extent by (x_num/x_denom, y_num/y_denom). A zero
    /// denominator or numerator fails in GDI (no change).
    /// An extent never set starts from the GDI default
    /// (1, 1), and the other extent is pinned to that
    /// default so the scale is not lost.
    fn scale_ext(&mut self, window: bool, xn: i64, xd: i64, yn: i64, yd: i64) {
        if xn == 0 || xd == 0 || yn == 0 || yd == 0 {
            return;
        }
        let (rx, ry) = (xn as f64 / xd as f64, yn as f64 / yd as f64);
        {
            let (ext, other) = if window {
                (&mut self.window_ext, &mut self.viewport_ext)
            } else {
                (&mut self.viewport_ext, &mut self.window_ext)
            };
            let (ex, ey) = ext.unwrap_or((1.0, 1.0));
            *ext = Some((ex * rx, ey * ry));
            if other.is_none() {
                *other = Some((1.0, 1.0));
            }
        }
        self.fix_isotropic();
    }

    fn set_world(&mut self, m: [f32; 6]) {
        if m.iter().all(|v| v.is_finite()) {
            self.world = m.map(|v| v as f64);
        }
    }

    /// ModifyWorldTransform: MWT_IDENTITY resets (matrix
    /// ignored), MWT_LEFTMULTIPLY applies the specified
    /// transform first, then the current one;
    /// MWT_RIGHTMULTIPLY applies the current one first.
    /// An unknown mode fails in GDI and changes nothing.
    fn modify_world(&mut self, m: [f32; 6], mode: u32) {
        if !m.iter().all(|v| v.is_finite()) {
            return;
        }
        let spec = m.map(|v| v as f64);
        // second ∘ first for row-vector XFORMs.
        let compose = |first: [f64; 6], second: [f64; 6]| {
            [
                first[0] * second[0] + first[1] * second[2],
                first[0] * second[1] + first[1] * second[3],
                first[2] * second[0] + first[3] * second[2],
                first[2] * second[1] + first[3] * second[3],
                first[4] * second[0] + first[5] * second[2] + second[4],
                first[4] * second[1] + first[5] * second[3] + second[5],
            ]
        };
        self.world = match mode {
            1 => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            2 => compose(spec, self.world),
            3 => compose(self.world, spec),
            _ => return,
        };
    }

    /// The current logical-to-device transform, or `None`
    /// when the mapping is outside the reproduced subset.
    /// With only one of window/viewport extents set the page
    /// scale stays identity (the recorder sets both when it
    /// scales); the origins always apply.
    fn xform(&self) -> Option<MetafileXform> {
        let (px, py) = match self.mode {
            1 => (1.0, 1.0), // MM_TEXT ignores the extents
            // Fixed metric modes ignore the extents too: the
            // logical unit is a physical size, scaled at the
            // 96-dpi playback device (the same assumption as
            // the placeable-WMF frame canvas), and positive y
            // is up, so the y scale is negative.
            2 => (96.0 / 254.0, -96.0 / 254.0), // MM_LOMETRIC: 0.1mm
            3 => (96.0 / 2540.0, -96.0 / 2540.0), // MM_HIMETRIC: 0.01mm
            4 => (0.96, -0.96),                 // MM_LOENGLISH: 0.01in
            5 => (0.096, -0.096),               // MM_HIENGLISH: 0.001in
            6 => (96.0 / 1440.0, -96.0 / 1440.0), // MM_TWIPS: 1/1440in
            7 | 8 => match (self.window_ext, self.viewport_ext) {
                (Some(w), Some(v)) => (v.0 / w.0, v.1 / w.1),
                _ => (1.0, 1.0),
            },
            _ => return None,
        };
        // MM_ISOTROPIC extents were adjusted to equal axis
        // scales at set time (fix_isotropic), so px/py here
        // already share a magnitude when both extents are set.
        // The world transform applies first (XFORM row-vector
        // form), then the diagonal page mapping: device_x =
        // viewport_org.x + (x*eM11 + y*eM21 + eDx -
        // window_org.x) * px, and likewise for y.
        let xform = MetafileXform {
            a: self.world[0] * px,
            b: self.world[1] * py,
            c: self.world[2] * px,
            d: self.world[3] * py,
            tx: self.viewport_org.0 as f64 + (self.world[4] - self.window_org.0 as f64) * px,
            ty: self.viewport_org.1 as f64 + (self.world[5] - self.window_org.1 as f64) * py,
        };
        (xform.a * xform.d - xform.b * xform.c != 0.0
            && [xform.a, xform.b, xform.c, xform.d, xform.tx, xform.ty]
                .iter()
                .all(|v| v.is_finite()))
        .then_some(xform)
    }
}

/// WMF/EMF metafile rasterization (the shape GDI+
/// `Image.FromStream` renders): embedded-DIB blits plus a GDI
/// vector subset, composited in record order. Reproduced:
/// ternary ROPs (pattern ROPs take the current solid/hatched/
/// pattern brush paint), EMR_MASKBLT (ROP4 foreground/
/// background selected by the mask bit; no mask is a plain
/// foreground blit), EMR_PLGBLT (affine source-to-parallelogram
/// map, mask bit 0 leaves the dest), EMR_ALPHABLEND (constant
/// alpha and AC_SRC_ALPHA premultiplied per-pixel alpha),
/// EMR_TRANSPARENTBLT, SetDIBitsToDevice including partial
/// scanline bands (only the scans in the bits buffer draw, at
/// their offset in the source rectangle),
/// DIB_PAL_COLORS colour tables and palette-index COLORREFs
/// resolved through the selected logical palette
/// (CREATEPALETTE/SELECTPALETTE/SETPALETTEENTRIES/
/// RESIZEPALETTE/ANIMATEPALETTE in both formats; the default
/// palette's static colours when none is selected), solid/null/
/// dashed-cosmetic, PS_USERSTYLE, and wide geometric dashed pen and solid/null/hatched/pattern brush
/// creation (mono patterns paint 0 bits with the text colour
/// and 1 bits with the bk colour; colour patterns tile their
/// own pixels from the brush origin)
/// and selection (incl. EMF stock objects, DC_BRUSH/DC_PEN
/// painting with the DC brush/pen colours; font creation/
/// selection and font-mapper state are inert, and a
/// zero-character text record only fills its ETO_OPAQUE
/// rectangle with the bk colour), SaveDC/RestoreDC,
/// bk/text colour, bk mode (hatched background and dashed-pen
/// gaps), brush origin, ROP2, polyfill mode, MoveTo/LineTo/
/// Polyline/PolylineTo, Rectangle/Ellipse/RoundRect, Polygon/
/// PolyPolygon (ALTERNATE and WINDING), Arc/Pie/Chord (WMF and
/// EMF, honouring EMR_SETARCDIRECTION; start == end radial is
/// the complete ellipse), EMR_ARCTO and EMR_ANGLEARC (line
/// from the current position to the arc start, current
/// position left at the arc end), SetPixel, WMF PatBlt, rect clipping (IntersectClipRect / ExcludeClipRect / OffsetClipRgn in both formats, EMR_EXTSELECTCLIPRGN rect-list regions in all combine modes, clip saved/restored with the DC and honoured by shapes, PatBlt, and DIB blits), and region objects (WMF META_CREATEREGION scan bands with META_FILLREGION / META_FRAMEREGION / META_INVERTREGION / META_PAINTREGION / META_SELECTCLIPREGION and select-region clipping; EMF EMR_FILLRGN / EMR_FRAMERGN / EMR_INVERTRGN / EMR_PAINTRGN over RGNDATA rect lists, fill/frame with the named brush), and EMF paths (EMR_BEGINPATH/ENDPATH/CLOSEFIGURE/ABORTPATH recording MoveTo/LineTo/Polyline/PolylineTo/Polygon/PolyPolygon/PolyPolyline, Rectangle/Ellipse/RoundRect, Arc/Chord/Pie/ArcTo/AngleArc, PolyBezier/PolyBezierTo and PolyDraw figures flattened to line segments in device coordinates; EMR_FILLPATH/STROKEPATH/STROKEANDFILLPATH with the current brush/pen, EMR_FLATTENPATH as a no-op, EMR_WIDENPATH redefining the path as its stroke area under a geometric or wider-than-1 pen (cap/join/miter-limit honoured, a dashed geometric pen widening only its dash-on portions as separate figures, a cosmetic width-1 pen leaves it unchanged as GDI's failure does), EMR_SELECTCLIPPATH combining the filled path area in all modes, EMR_SETMETARGN folding the clip into the meta region; PolyBezier/PolyDraw also draw pen-only outside a bracket; WMF has no path records), and scaled mappings (MM_TEXT and the fixed metric modes MM_LOMETRIC/MM_HIMETRIC/MM_LOENGLISH/MM_HIENGLISH/MM_TWIPS with extents ignored — metric units scaled at 96 dpi, y up — MM_ANISOTROPIC window/viewport extents incl. ScaleWindowExt/ScaleViewportExt and mirroring negative extents, MM_ISOTROPIC with the viewport extent adjusted at set time to the smaller axis scale (signs preserved, re-adjusted on later extent/scale/mode changes, adjusted extent kept across a later MM_ANISOTROPIC switch), EMR_SETWORLDTRANSFORM/EMR_MODIFYWORLDTRANSFORM in all MWT modes incl. rotated/sheared world transforms (vector geometry converts through the full affine, rect-like shapes as polygons and curved outlines sampled; a blit dest rect becomes an inverse-mapped parallelogram with ROP/mask/alpha and stretch-mode footprint filtering, clip/region rect lists become device polygons combined as a predicate tree, and a frame stroke erodes along the transformed logical axes), mapping saved/restored with the DC; shapes, blits, clip/region rects, path recording, brush origin, and logical pen widths (uniform-scale transforms) convert through it), and placeable-WMF header frames (bbox/inch sized to a 96-dpi pixel canvas, bbox origin at (0, 0), playback starting from that mapping; bare WMF keeps the drawing-bounds union). Vector rasterization uses pixel-centre sampling for
/// curved/polygon fills and DDA pen segments with the GDI
/// endpoint-exclusion rule; exact GDI edge rules for wide pens,
/// ellipse outlines and dash origin on a
/// closed figure are a residual (predefined dash run lengths,
/// the cosmetic style unit, and the exact hatch-pattern phase
/// within the 8x8 cell are reproduced). An EMF+ payload
/// plays through a bounded subset (header, solid brush/pen
/// objects, Clear, FillRects/DrawRects/FillEllipse/
/// DrawEllipse/DrawLines/FillPolygon/FillPie/DrawPie/
/// DrawArc, world/page transforms,
/// rect clipping, Save/Restore and graphics containers;
/// the GDI fallback records of
/// a dual metafile are suppressed unless an EmfPlusGetDC
/// record asks for them). Anything else drawing — text with characters
/// (including text recorded into a path), drawing escapes, the
/// a malformed embedded-WMF comment (a well-formed
/// EMR_COMMENT_WINDOWS_METAFILE is inert archival data with
/// no output rectangle; an EMR_COMMENT_MULTIFORMATS comment
/// plays its embedded-EMF definition into OutputRect; an
/// EPS-only one fails), EMF+ records/objects
/// outside that subset,
/// anisotropic (elliptical) pen widths — fails
/// the decode rather than returning a partial
/// image (AC27 residual). A malformed/truncated tail after at
/// least one complete drawing operation is tolerated, matching
/// the lenient BMP/PNG paths.
fn decode_metafile_to_rgb24(encoded: &[u8]) -> Option<Rgb24Image> {
    let _depth = metafile_depth_guard()?;
    decode_emf_to_rgb24(encoded).or_else(|| decode_wmf_to_rgb24(encoded))
}

/// Concurrent metafile decode frames on this thread. An
/// EMF+ metafile image embeds a whole metafile, which may
/// itself embed one, so decoding recurses; the cap keeps a
/// crafted nesting from exhausting the stack (each level
/// also carries a byte-size cap in `emf_plus_metafile_image`).
/// Eight frames allow seven nested metafile images below
/// the outermost metafile.
const MAX_METAFILE_DEPTH: usize = 8;

thread_local! {
    static METAFILE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct MetafileDepthGuard;

impl Drop for MetafileDepthGuard {
    fn drop(&mut self) {
        METAFILE_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

fn metafile_depth_guard() -> Option<MetafileDepthGuard> {
    METAFILE_DEPTH.with(|depth| {
        if depth.get() >= MAX_METAFILE_DEPTH {
            return None;
        }
        depth.set(depth.get() + 1);
        Some(MetafileDepthGuard)
    })
}

/// Opaque rectangles of an EMF text record that draws no
/// glyphs. Text itself is not reproduced (AC27), so a record
/// with any characters fails the decode; a zero-character
/// record (the ETO_OPAQUE background-fill idiom, or a plain
/// no-op) yields its ETO_OPAQUE rects in logical coordinates.
/// ETO_NO_RECT (0x100) omits the rectangle from EMRTEXT /
/// EMR_SMALLTEXTOUT, so opaque-without-rect is malformed.
fn emf_empty_text_rects(rec: &[u8], kind: u32) -> Option<Vec<(i64, i64, i64, i64)>> {
    const ETO_OPAQUE: u32 = 0x2;
    const ETO_NO_RECT: u32 = 0x100;
    // One EMRTEXT at `off`: (chars, options, rect, byte size).
    let emr_text = |off: usize| -> Option<(u32, u32, Option<(i64, i64, i64, i64)>, usize)> {
        let chars = rd_u32(rec, off + 8)?;
        let options = rd_u32(rec, off + 16)?;
        if options & ETO_NO_RECT != 0 {
            return Some((chars, options, None, 24));
        }
        let rect = (
            rd_i32(rec, off + 20)? as i64,
            rd_i32(rec, off + 24)? as i64,
            rd_i32(rec, off + 28)? as i64,
            rd_i32(rec, off + 32)? as i64,
        );
        Some((chars, options, Some(rect), 40))
    };
    let mut rects = Vec::new();
    let mut take = |chars: u32, options: u32, rect: Option<(i64, i64, i64, i64)>| {
        if chars > 0 {
            return None; // glyphs are not reproduced
        }
        if options & ETO_OPAQUE != 0 {
            rects.push(rect?);
        }
        Some(())
    };
    match kind {
        // EMR_EXTTEXTOUTA/W: bounds, mode, scales, EMRTEXT.
        83 | 84 => {
            let (chars, options, rect, _) = emr_text(36)?;
            take(chars, options, rect)?;
        }
        // EMR_POLYTEXTOUTA/W: bounds, mode, scales, cStrings,
        // then that many EMRTEXTs back to back.
        96 | 97 => {
            let count = rd_u32(rec, 36)? as usize;
            if count > 4096 {
                return None; // hostile string count
            }
            let mut off = 40usize;
            for _ in 0..count {
                let (chars, options, rect, size) = emr_text(off)?;
                take(chars, options, rect)?;
                off = off.checked_add(size)?;
            }
        }
        // EMR_SMALLTEXTOUT: x, y, nChars, fOptions, mode,
        // scales, then the rect unless ETO_NO_RECT.
        108 => {
            let chars = rd_u32(rec, 16)?;
            let options = rd_u32(rec, 20)?;
            let rect = if options & ETO_NO_RECT != 0 {
                None
            } else {
                Some((
                    rd_i32(rec, 36)? as i64,
                    rd_i32(rec, 40)? as i64,
                    rd_i32(rec, 44)? as i64,
                    rd_i32(rec, 48)? as i64,
                ))
            };
            take(chars, options, rect)?;
        }
        _ => return None,
    }
    Some(rects)
}

/// EMR_COMMENT_MULTIFORMATS (MS-EMF 2.3.3.4.3) as a blit:
/// OutputRect (logical), CountFormats, then that many
/// EmrFormat objects (2.2.4: Signature, Version, SizeData,
/// offData from the CommentIdentifier, dword-aligned) in
/// order of preference, then the format data. The embedded
/// EMF definition (ENHMETA_SIGNATURE) is rasterized through
/// the metafile decoder and blitted SRCCOPY into OutputRect
/// under the current mapping/clip, even when an EPS
/// definition (EPS_SIGNATURE, Version 1) is preferred first
/// — multiple definitions exist so a playback that cannot
/// use one format falls back to another, and PostScript is
/// only rendered by a supporting printer driver. EPS-only,
/// an unknown signature, a degenerate OutputRect, or a
/// malformed format table (count, alignment, offset/size
/// outside the record) fails the decode cleanly.
fn emf_multiformats_draw(data: &[u8], state: &MetafileState) -> Option<MetafileDraw> {
    const MAX_MULTIFORMAT_BYTES: usize = 1 << 26;
    let rect = (
        rd_i32(data, 8)? as i64,
        rd_i32(data, 12)? as i64,
        rd_i32(data, 16)? as i64,
        rd_i32(data, 20)? as i64,
    );
    let (w, h) = (rect.2 - rect.0, rect.3 - rect.1);
    if w <= 0 || h <= 0 {
        return None;
    }
    let count = rd_u32(data, 24)? as usize;
    if count == 0 || count > 64 {
        return None;
    }
    let header = 28usize.checked_add(count.checked_mul(16)?)?;
    if data.len() < header {
        return None;
    }
    let mut embedded: Option<&[u8]> = None;
    for i in 0..count {
        let o = 28 + i * 16;
        let (sig, version) = (rd_u32(data, o)?, rd_u32(data, o + 4)?);
        let (size, off) = (
            rd_u32(data, o + 8)? as usize,
            rd_u32(data, o + 12)? as usize,
        );
        if size == 0 || size > MAX_MULTIFORMAT_BYTES || off % 4 != 0 || off < header {
            return None;
        }
        let blob = data.get(off..off.checked_add(size)?)?;
        match sig {
            // ENHMETA_SIGNATURE " EMF": embedded EMF.
            0x464D_4520 => {
                if embedded.is_none() {
                    embedded = Some(blob);
                }
            }
            // EPS_SIGNATURE "EPSF": Version must be 1; the
            // PostScript itself is not rendered here.
            0x4653_5045 if version == 1 => {}
            _ => return None,
        }
    }
    let _depth = metafile_depth_guard()?;
    let img = decode_emf_to_rgb24(embedded?)?;
    if img.width <= 0
        || img.height <= 0
        || img.width as i64 * img.height as i64 > LENIENT_BMP_MAX_PIXELS
    {
        return None;
    }
    let src = (0, 0, img.width as i64, img.height as i64);
    let xform = state.dc.mapping.xform()?;
    let (dest, affine) = xform.blit_dest((rect.0, rect.1, w, h), true)?;
    Some(MetafileDraw::Blit(MetafileBlit {
        img,
        src,
        dest,
        op: MetafileOp::Rop(ROP_SRCCOPY),
        mask: None,
        alpha: None,
        affine,
        pattern: state.pattern_for(ROP_SRCCOPY, xform)?,
        stretch_mode: state.dc.stretch_mode,
        clip: state.effective_clip()?,
    }))
}

/// Whether an EMR_COMMENT_WINDOWS_METAFILE public comment
/// (MS-EMF 2.3.3.4.4) is well-formed. The record specifies an
/// image in an embedded WMF — Version (MS-WMF MetafileVersion:
/// 0x0100 without DIB support, 0x0300 with), Reserved and
/// Flags (both MUST be 0 and MUST be ignored), a Checksum
/// whose algorithm the spec does not state, WinMetafileSize,
/// then the WMF buffer — but carries no output rectangle:
/// it is the archival original a WMF-to-EMF conversion keeps
/// so the WMF can be recovered, and playback draws the
/// converted EMF records around it. A well-formed comment is
/// therefore inert here (blitting the embedded WMF would
/// double-draw); Reserved/Flags/Checksum never gate. A
/// malformed one (unknown Version, size outside the record,
/// trailing bytes beyond dword padding, or a buffer that is
/// not a WMF header agreeing with Version) fails the decode
/// cleanly rather than being silently skipped.
fn emf_windows_metafile_comment_valid(data: &[u8]) -> bool {
    const MAX_WIN_METAFILE_BYTES: usize = 1 << 26;
    let Some(version) = rd_u16(data, 8) else {
        return false;
    };
    if !matches!(version, 0x0100 | 0x0300) {
        return false;
    }
    let Some(size) = rd_u32(data, 20).map(|n| n as usize) else {
        return false;
    };
    if size == 0 || size > MAX_WIN_METAFILE_BYTES {
        return false;
    }
    let Some(wmf) = data.get(24..24usize.saturating_add(size)) else {
        return false;
    };
    if data.len() - (24 + size) > 3 {
        return false; // beyond alignment padding
    }
    // Standard WMF header, optionally behind the 22-byte
    // placeable header (key 0x9AC6CDD7): type memory/disk,
    // header size 9 WORDs, version agreeing with the comment.
    let header = if rd_u32(wmf, 0) == Some(0x9AC6_CDD7) {
        22
    } else {
        0
    };
    wmf.len() >= header + 18
        && matches!(rd_u16(wmf, header), Some(1 | 2))
        && rd_u16(wmf, header + 2) == Some(9)
        && rd_u16(wmf, header + 4) == Some(version)
}

/// RGNDATA rect list (32-byte header + RECTs) converted to
/// a device clip region with the mapping transform (rects,
/// or polygons under a rotated/sheared transform). Only
/// RDH_RECTANGLES data is reproduced.
fn emf_rgn_data(data: &[u8], xform: MetafileXform) -> Option<MetafileClip> {
    if data.len() < 32 || rd_u32(data, 0)? < 32 || rd_u32(data, 4)? != 1 {
        return None; // not RDH_RECTANGLES region data
    }
    let count = rd_u32(data, 8)? as usize;
    if count > MAX_CLIP_RECTS || data.len() < 32usize.checked_add(count.checked_mul(16)?)? {
        return None;
    }
    let rects: MetafileRects = (0..count)
        .map(|i| {
            let o = 32 + i * 16;
            Some((
                rd_i32(data, o)? as i64,
                rd_i32(data, o + 4)? as i64,
                rd_i32(data, o + 8)? as i64,
                rd_i32(data, o + 12)? as i64,
            ))
        })
        .collect::<Option<_>>()?;
    xform.region_clip(&rects)
}

/// Brush named by an EMF record: handle-table index, or a stock
/// brush with the 0x80000000 flag.
fn emf_brush(state: &MetafileState, index: u32) -> Option<MetafileBrush> {
    if index & 0x8000_0000 != 0 {
        stock_brush(index & 0x7FFF_FFFF, state.dc.dc_brush_color)
    } else {
        state.brush_object(index as usize)
    }
}

/// Point list of an EMF polygon/polyline/bezier record:
/// rclBounds, count, then POINTL (or POINTS for the 16-bit
/// forms) at offset 28.
fn emf_points(rec: &[u8], sixteen: bool) -> Option<Vec<(i64, i64)>> {
    let count = rd_u32(rec, 24)? as usize;
    let point_size = if sixteen { 4 } else { 8 };
    if rec.len() < 28usize.checked_add(count.checked_mul(point_size)?)? {
        return None;
    }
    (0..count)
        .map(|i| {
            let o = 28 + i * point_size;
            Some(if sixteen {
                (rd_i16(rec, o)? as i64, rd_i16(rec, o + 2)? as i64)
            } else {
                (rd_i32(rec, o)? as i64, rd_i32(rec, o + 4)? as i64)
            })
        })
        .collect()
}

/// Flatten a cubic Bezier chain: `start` plus groups of three
/// control/end points, returning the polyline including `start`.
/// A trailing partial group is malformed.
fn bezier_chain(start: (i64, i64), points: &[(i64, i64)]) -> Option<Vec<(i64, i64)>> {
    if points.is_empty() || points.len() % 3 != 0 {
        return None;
    }
    let mut line = vec![start];
    let mut from = start;
    for group in points.chunks_exact(3) {
        line.extend(flatten_bezier(from, group[0], group[1], group[2]));
        from = group[2];
    }
    Some(line)
}

/// EMF+ subset (MS-EMFPLUS) rasterized inside an EMF: the
/// header, solid, hatch, linear-gradient, texture and
/// path-gradient (WrapMode Clamp, one surrounding
/// colour, centre inside the boundary) brush, solid
/// and dashed pen (LineStyle / custom dash pattern, dash
/// offset, join/miter limit, pen alignment, flat/square/
/// round/triangle line caps and flat/round/triangle
/// dashed-line caps and compound lines on straight
/// figures; a similarity pen transform scaling the
/// effective width, custom caps only at GDI+
/// defaults),
/// path, region
/// and bitmap image objects, uncompressed or compressed
/// (64-slot object table, continued objects reassembled),
/// Clear, FillRects /
/// DrawRects / FillEllipse / DrawEllipse / DrawLines /
/// FillPolygon / FillPie / DrawPie / DrawArc / FillRegion /
/// FillPath /
/// DrawPath / FillClosedCurve /
/// DrawClosedCurve / DrawCurve / DrawBeziers (cardinal
/// splines flattened through their Bezier form) /
/// DrawImage / DrawImagePoints (nearest sampling, no
/// effect; an ImageAttributes object contributes its
/// WrapMode/ClampColor for a SrcRect larger than the
/// image — the GDI+ colour adjustments are not
/// serialised in EMF+), brush/pen colours at any
/// alpha composited source-over onto the opaque canvas
/// (CompositingMode SourceCopy overwrites instead; Clear
/// writes its RGB outright, alpha untracked),
/// world/page transforms, rect, path and
/// region clipping
/// (every CombineMode), Save/Restore, graphics containers
/// (BeginContainer/BeginContainerNoParams/EndContainer:
/// a nested world transform and clip inside the outer
/// ones, sharing the Save stack), and the inert
/// property records. Anything
/// else — text, a malformed image-attributes object,
/// path-gradient brushes outside that subset (tiling
/// WrapMode, differing surrounding colours, centre
/// outside the boundary), anchor/custom pen caps, a
/// anisotropic/sheared pen transform, compound lines on a
/// curved outline or with a non-centre alignment, caps on
/// an arc outline or dashed-line caps on a curved
/// outline, the reserved
/// MultiFormat records (0x4005..0x4007) —
/// fails the decode cleanly rather
/// than drawing a partial image (AC27 residual). Anti-alias
/// and pixel-offset modes are accepted but not reproduced:
/// edges take the same pixel-centre rule as the GDI subset.
#[derive(Clone)]
enum EmfPlusObject {
    Brush(EmfPlusBrush),
    Pen {
        /// Embedded solid brush colour and its alpha.
        color: ([u8; 3], u8),
        width: f64,
        unit: u32,
        /// Dash on/off run lengths as multiples of the pen
        /// width (empty for a solid pen), resolved to
        /// device pixels at draw time.
        dash: Arc<[f64]>,
        /// DashOffset as a multiple of the pen width, like
        /// the dash runs; resolved at draw time.
        dash_offset: f64,
        join: u32,
        miter_limit: f64,
        alignment: u32,
        start_cap: u32,
        end_cap: u32,
        dash_cap: u32,
        /// Compound-line fractions (empty for a plain pen).
        compound: Arc<[f64]>,
    },
    Path {
        points: Vec<(f64, f64)>,
        types: Vec<u8>,
        winding: bool,
    },
    Region(EmfPlusRegionNode),
    /// EmfPlusImage holding a bitmap (uncompressed or
    /// compressed) or a metafile rasterized through the
    /// metafile decoder (the texture-brush subset),
    /// row-major RGBA.
    Image {
        pixels: Arc<Vec<u8>>,
        width: i64,
        height: i64,
    },
    /// EmfPlusImageAttributes (MS-EMFPLUS 2.2.1.5, 24
    /// bytes): the WrapMode and ClampColor a DrawImage
    /// naming it samples a too-large SrcRect by, or
    /// `None` for a malformed object (wrong length,
    /// WrapMode > 4, ObjectClamp > 1), which fails
    /// cleanly when named and is inert otherwise.
    ImageAttributes(Option<(u32, ([u8; 3], u8))>),
    Unsupported,
}

/// Brush object as recorded, in world/page coordinates;
/// a linear gradient resolves against the transform in
/// effect at each fill.
#[derive(Clone)]
enum EmfPlusBrush {
    Solid(([u8; 3], u8)),
    Hatch {
        style: u32,
        fore: ([u8; 3], u8),
        back: ([u8; 3], u8),
    },
    LinearGradient {
        wrap: u32,
        rect: (f64, f64, f64, f64),
        start: ([u8; 3], u8),
        end: ([u8; 3], u8),
        /// Brush transform (BrushDataTransform): maps
        /// brush-local coordinates into world space, so it
        /// composes inside the fill's world transform.
        transform: Option<[f64; 6]>,
        stops: Arc<Vec<(f64, ([u8; 3], u8))>>,
        blend: Option<Arc<Vec<(f64, f64)>>>,
        gamma: bool,
    },
    Texture {
        wrap: u32,
        transform: Option<[f64; 6]>,
        pixels: Arc<Vec<u8>>,
        width: i64,
        height: i64,
    },
    PathGradient {
        center: ([u8; 3], u8),
        surround: ([u8; 3], u8),
        center_point: (f64, f64),
        /// Boundary polygon in brush space (a path figure
        /// flattened, or closed-cardinal-spline boundary
        /// points flattened at the GDI+ default tension).
        boundary: Arc<Vec<(f64, f64)>>,
        transform: Option<[f64; 6]>,
        stops: Option<Arc<Vec<(f64, ([u8; 3], u8))>>>,
        blend: Option<Arc<Vec<(f64, f64)>>>,
        focus: Option<(f64, f64)>,
        gamma: bool,
    },
}

/// One EmfPlusRegionNode: a combine op (RegionNodeDataType
/// 1..5 = And/Or/Xor/Exclude/Complement) over left/right
/// children, or a terminal rect / path / empty / infinite
/// node. A path node (0x10000001) carries an inline
/// EmfPlusPath (RLE point types included, via the shared
/// `parse_path`).
#[derive(Clone)]
enum EmfPlusRegionNode {
    Combine(u32, Box<EmfPlusRegionNode>, Box<EmfPlusRegionNode>),
    Rect(f64, f64, f64, f64),
    Path {
        points: Vec<(f64, f64)>,
        types: Vec<u8>,
        winding: bool,
    },
    Empty,
    Infinite,
    Unsupported,
}

#[derive(Clone)]
struct EmfPlusGraphics {
    /// World transform, GDI+ matrix order (m11, m12, m21,
    /// m22, dx, dy): x' = m11*x + m21*y + dx,
    /// y' = m12*x + m22*y + dy.
    world: [f64; 6],
    page_unit: u32,
    page_scale: f64,
    clip: Option<MetafileClip>,
    /// Rendering origin (EmfPlusSetRenderingOrigin): the
    /// device-space anchor of hatch patterns, (0, 0) by
    /// default, saved/restored with the graphics state.
    origin: (i64, i64),
    /// CompositingMode SourceCopy (EmfPlusSetCompositingMode
    /// 1): solid colours overwrite instead of blending,
    /// saved/restored with the graphics state. The default
    /// SourceOver (0) blends by the colour's alpha.
    compositing_copy: bool,
    /// InterpolationMode explicitly set by
    /// EmfPlusSetInterpolationMode, if any. DrawImage
    /// sampling here is nearest-neighbour, so a mode other
    /// than NearestNeighbor (5) fails cleanly at draw
    /// time; unset keeps the nearest model (the GDI+
    /// default filtering is unverified, DOC-20).
    interpolation: Option<u32>,
}

impl Default for EmfPlusGraphics {
    fn default() -> Self {
        Self {
            world: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            page_unit: 2, // UnitTypePixel
            page_scale: 1.0,
            clip: None,
            origin: (0, 0),
            compositing_copy: false,
            interpolation: None,
        }
    }
}

enum EmfPlusSaved {
    Save(u16, Vec<EmfPlusGraphics>),
    Container(u32, Vec<EmfPlusGraphics>),
}

struct EmfPlusState {
    seen: bool,
    /// GDI records are being played (after EmfPlusGetDC,
    /// until the next EMF+ comment); otherwise the GDI
    /// records of a dual metafile are the fallback rendering
    /// of the same content and must not draw over the EMF+.
    gdi_play: bool,
    dpi: (f64, f64),
    objects: Vec<Option<EmfPlusObject>>,
    /// Continued object being reassembled:
    /// (object id, object type, total size, bytes so far).
    pending: Option<(usize, u32, usize, Vec<u8>)>,
    /// Graphics state levels, outermost first: the base
    /// level plus one per open container. Each level has
    /// its own world transform, page unit/scale and clip;
    /// the effective transform composes the levels
    /// outer-after-inner and the effective clip is their
    /// intersection.
    levels: Vec<EmfPlusGraphics>,
    /// Save and container blocks on one stack, as in GDI+:
    /// each holds the levels snapshot to restore, and
    /// restoring a block discards every block above it.
    saved: Vec<EmfPlusSaved>,
    canvas: (i64, i64, i64, i64),
}

/// EmfPlusARGB is AARRGGBB, a non-premultiplied colour
/// with its alpha; solid brush/pen colours composite
/// source-over at draw time (see `blend_over`).
fn emf_plus_argb(value: u32) -> ([u8; 3], u8) {
    (
        [(value >> 16) as u8, (value >> 8) as u8, value as u8],
        (value >> 24) as u8,
    )
}

fn emf_plus_f32(b: &[u8], off: usize) -> Option<f64> {
    let v = f32::from_bits(rd_u32(b, off)?) as f64;
    v.is_finite().then_some(v)
}

/// Device pixels per unit of a UnitType value at `dpi`
/// (the header LogicalDpi, 96 when absent). World units are
/// scaled by the world transform instead, so they report 1.
fn emf_plus_unit_scale(unit: u32, dpi: f64) -> Option<f64> {
    Some(match unit {
        0 | 1 | 2 => 1.0, // World / Display / Pixel
        3 => dpi / 72.0,  // Point
        4 => dpi,         // Inch
        5 => dpi / 300.0, // Document (1/300 inch)
        6 => dpi / 25.4,  // Millimeter
        _ => return None,
    })
}

impl EmfPlusState {
    fn new(canvas: (i64, i64, i64, i64)) -> Self {
        Self {
            seen: false,
            gdi_play: false,
            dpi: (96.0, 96.0),
            objects: vec![None; 64],
            pending: None,
            levels: vec![EmfPlusGraphics::default()],
            saved: Vec::new(),
            canvas,
        }
    }

    /// The innermost graphics level (the open container,
    /// or the base level).
    fn graphics(&self) -> &EmfPlusGraphics {
        self.levels.last().expect("base level always present")
    }

    fn graphics_mut(&mut self) -> &mut EmfPlusGraphics {
        self.levels.last_mut().expect("base level always present")
    }

    /// Matrix composition in GDI+ order: `inner` applies
    /// to points first, then `outer`.
    fn compose(outer: [f64; 6], inner: [f64; 6]) -> [f64; 6] {
        [
            outer[0] * inner[0] + outer[2] * inner[1],
            outer[1] * inner[0] + outer[3] * inner[1],
            outer[0] * inner[2] + outer[2] * inner[3],
            outer[1] * inner[2] + outer[3] * inner[3],
            outer[0] * inner[4] + outer[2] * inner[5] + outer[4],
            outer[1] * inner[4] + outer[3] * inner[5] + outer[5],
        ]
    }

    /// World -> device transform of the innermost level:
    /// each level's world matrix then its page unit/scale,
    /// composed so inner levels apply first and outer
    /// levels (the container's parent) after them.
    fn xform(&self) -> Option<[f64; 6]> {
        let mut m = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        for level in &self.levels {
            let sx = emf_plus_unit_scale(level.page_unit, self.dpi.0)? * level.page_scale;
            let sy = emf_plus_unit_scale(level.page_unit, self.dpi.1)? * level.page_scale;
            let w = level.world;
            m = Self::compose(
                m,
                [
                    w[0] * sx,
                    w[1] * sy,
                    w[2] * sx,
                    w[3] * sy,
                    w[4] * sx,
                    w[5] * sy,
                ],
            );
        }
        (m.iter().all(|v| v.is_finite()) && m[0] * m[3] - m[1] * m[2] != 0.0).then_some(m)
    }

    /// Effective clip: the intersection of every level's
    /// clip, so a container clip Replace/Reset still
    /// intersects the outer clip.
    fn effective_clip(&self) -> Option<MetafileClip> {
        let mut clip: Option<MetafileClip> = None;
        for level in &self.levels {
            if let Some(level_clip) = &level.clip {
                clip = Some(match clip {
                    Some(current) => {
                        MetafileClip::And(Box::new(current), Box::new(level_clip.clone()))
                    }
                    None => level_clip.clone(),
                });
            }
        }
        clip
    }

    fn point(m: [f64; 6], x: f64, y: f64) -> Option<(i64, i64)> {
        let dx = m[0] * x + m[2] * y + m[4];
        let dy = m[1] * x + m[3] * y + m[5];
        if !dx.is_finite() || !dy.is_finite() || dx.abs() > 1.0e7 || dy.abs() > 1.0e7 {
            return None;
        }
        Some((dx.round() as i64, dy.round() as i64))
    }

    fn shape(
        &self,
        geom: MetafileGeom,
        fill: Option<MetafileBrush>,
        pen: Option<(([u8; 3], u8), i64, Arc<[i64]>, MetafilePenStyle)>,
    ) -> MetafileDraw {
        MetafileDraw::Shape(MetafileShape {
            geom,
            fill: fill.unwrap_or(MetafileBrush::Null),
            pen: match pen {
                Some(((color, alpha), width, dash, style)) => MetafilePen::Solid {
                    color,
                    alpha,
                    width,
                    dash,
                    widen: MetafilePenWiden::COSMETIC,
                    style,
                },
                None => MetafilePen::Null,
            },
            rop2: 13,
            polyfill: 1, // alternate, the GDI+ default
            bk_color: [255, 255, 255],
            text_color: [0, 0, 0],
            // TRANSPARENT: GDI+ dash gaps paint nothing
            // (no bk colour, unlike a GDI dashed pen).
            bk_mode: 1,
            brush_org: self.graphics().origin,
            clip: self.effective_clip(),
        })
    }

    /// Brush named by a fill record: inline ARGB when the S
    /// flag (0x8000) is set, else an object-table brush. A
    /// linear gradient resolves its rect against the
    /// transform `m` in effect for the fill, into the
    /// device-space coefficients `brush_pixel` samples.
    fn brush(&self, flags: u16, brush_id: u32, m: [f64; 6]) -> Option<MetafileBrush> {
        // SourceCopy overwrites the canvas, which on the
        // opaque raster is an alpha-255 fill.
        let copy = self.graphics().compositing_copy;
        if flags & 0x8000 != 0 {
            let (color, alpha) = emf_plus_argb(brush_id);
            return Some(MetafileBrush::Solid {
                color,
                alpha: if copy { 255 } else { alpha },
            });
        }
        if brush_id > 63 {
            return None;
        }
        match self.objects.get(brush_id as usize)? {
            Some(EmfPlusObject::Brush(EmfPlusBrush::Solid((color, alpha)))) => {
                Some(MetafileBrush::Solid {
                    color: *color,
                    alpha: if copy { 255 } else { *alpha },
                })
            }
            // A hatch pattern is device-space: it resolves
            // against the rendering origin at fill time
            // (carried as the shape's brush origin), not
            // the world transform.
            Some(EmfPlusObject::Brush(EmfPlusBrush::Hatch { style, fore, back })) => {
                Some(MetafileBrush::HatchPlus {
                    style: *style,
                    fore: *fore,
                    back: *back,
                    copy,
                })
            }
            Some(EmfPlusObject::Brush(EmfPlusBrush::LinearGradient {
                wrap,
                rect,
                start,
                end,
                transform,
                stops,
                blend,
                gamma,
            })) => {
                let (rx, ry, w, h) = *rect;
                // The brush transform maps brush-local
                // coordinates into world space, inside the
                // fill's world/page transform.
                let m = match transform {
                    Some(t) => Self::compose(m, *t),
                    None => m,
                };
                let det = m[0] * m[3] - m[1] * m[2];
                if det == 0.0 || !det.is_finite() {
                    return None;
                }
                // Brush-space point of a device point is
                // M^-1 (p - d); s/r normalise it by the rect.
                let s = if w != 0.0 {
                    [
                        m[3] / (det * w),
                        -m[2] / (det * w),
                        (-m[3] * m[4] + m[2] * m[5]) / (det * w) - rx / w,
                    ]
                } else {
                    [0.0; 3]
                };
                let r = if h != 0.0 {
                    [
                        -m[1] / (det * h),
                        m[0] / (det * h),
                        (m[1] * m[4] - m[0] * m[5]) / (det * h) - ry / h,
                    ]
                } else {
                    [0.0; 3]
                };
                if !s.iter().chain(r.iter()).all(|v| v.is_finite()) {
                    return None;
                }
                Some(MetafileBrush::LinearGradient {
                    s,
                    r,
                    w2: w * w,
                    h2: h * h,
                    wrap: *wrap,
                    start: *start,
                    end: *end,
                    stops: stops.clone(),
                    blend: blend.clone(),
                    gamma: *gamma,
                    copy,
                })
            }
            Some(EmfPlusObject::Brush(EmfPlusBrush::Texture {
                wrap,
                transform,
                pixels,
                width,
                height,
            })) => {
                // As the gradient: the brush transform maps
                // image coordinates into world space, inside
                // the fill's world/page transform; a device
                // point samples the image at M^-1 (p - d).
                let m = match transform {
                    Some(t) => Self::compose(m, *t),
                    None => m,
                };
                let det = m[0] * m[3] - m[1] * m[2];
                if det == 0.0 || !det.is_finite() {
                    return None;
                }
                let u = [m[3] / det, -m[2] / det, (-m[3] * m[4] + m[2] * m[5]) / det];
                let v = [-m[1] / det, m[0] / det, (m[1] * m[4] - m[0] * m[5]) / det];
                if !u.iter().chain(v.iter()).all(|value| value.is_finite()) {
                    return None;
                }
                Some(MetafileBrush::Texture {
                    pixels: pixels.clone(),
                    width: *width,
                    height: *height,
                    u,
                    v,
                    wrap: *wrap,
                    copy,
                })
            }
            Some(EmfPlusObject::Brush(EmfPlusBrush::PathGradient {
                center,
                surround,
                center_point,
                boundary,
                transform,
                stops,
                blend,
                focus,
                gamma,
            })) => {
                // As the other brushes: the brush transform
                // maps brush space into world space, inside
                // the fill's world/page transform; a device
                // point samples the gradient at M^-1 (p - d).
                let m = match transform {
                    Some(t) => Self::compose(m, *t),
                    None => m,
                };
                let det = m[0] * m[3] - m[1] * m[2];
                if det == 0.0 || !det.is_finite() {
                    return None;
                }
                let inv = [
                    m[3] / det,
                    -m[2] / det,
                    (-m[3] * m[4] + m[2] * m[5]) / det,
                    -m[1] / det,
                    m[0] / det,
                    (m[1] * m[4] - m[0] * m[5]) / det,
                ];
                if !inv.iter().all(|value| value.is_finite()) {
                    return None;
                }
                Some(MetafileBrush::PathGradient {
                    boundary: boundary.clone(),
                    center_point: *center_point,
                    center: *center,
                    surround: *surround,
                    stops: stops.clone(),
                    blend: blend.clone(),
                    focus: *focus,
                    gamma: *gamma,
                    inv,
                    copy,
                })
            }
            _ => None,
        }
    }

    /// Pen named by a draw record's low flag byte, as a
    /// device colour/width. A world-unit width scales with
    /// the transform; other units convert at the header DPI.
    fn pen(
        &self,
        flags: u16,
        m: [f64; 6],
    ) -> Option<(([u8; 3], u8), i64, Arc<[i64]>, MetafilePenStyle)> {
        self.pen_by_id((flags & 0xFF) as usize, m)
    }

    fn pen_by_id(
        &self,
        id: usize,
        m: [f64; 6],
    ) -> Option<(([u8; 3], u8), i64, Arc<[i64]>, MetafilePenStyle)> {
        if id > 63 {
            return None;
        }
        match self.objects.get(id)? {
            Some(EmfPlusObject::Pen {
                color,
                width,
                unit,
                dash,
                dash_offset,
                join,
                miter_limit,
                alignment,
                start_cap,
                end_cap,
                dash_cap,
                compound,
            }) => {
                let scale = if *unit == 0 {
                    (m[0] * m[3] - m[1] * m[2]).abs().sqrt()
                } else {
                    emf_plus_unit_scale(*unit, self.dpi.0)?
                };
                let device = (width * scale).round();
                if !device.is_finite() || device > 0x10000 as f64 {
                    return None;
                }
                // Dash runs are multiples of the pen width
                // in the pen's units, so they scale with
                // the width (a zero width is GDI+'s
                // 1-device-pixel hairline). A run that
                // rounds below one device pixel is not
                // reproduced; fail cleanly instead.
                let multiplier = if *width == 0.0 { 1.0 } else { width * scale };
                let mut runs = Vec::with_capacity(dash.len());
                for run in dash.iter() {
                    let device_run = (run * multiplier).round();
                    if !(1.0..=0x10_0000 as f64).contains(&device_run) {
                        return None;
                    }
                    runs.push(device_run as i64);
                }
                // The dash offset scales with the width
                // like the dash runs.
                let offset = (dash_offset * multiplier).round();
                if !offset.is_finite() || offset.abs() > 0x10_0000 as f64 {
                    return None;
                }
                let (rgb, alpha) = *color;
                let alpha = if self.graphics().compositing_copy {
                    255
                } else {
                    alpha
                };
                Some((
                    (rgb, alpha),
                    (device as i64).max(1),
                    Arc::from(runs),
                    MetafilePenStyle {
                        dash_offset: offset as i64,
                        join: *join,
                        miter_limit: *miter_limit,
                        alignment: *alignment,
                        start_cap: *start_cap,
                        end_cap: *end_cap,
                        dash_cap: *dash_cap,
                        compound: compound.clone(),
                    },
                ))
            }
            _ => None,
        }
    }

    /// EmfPlusDrawImage (0x401A) / EmfPlusDrawImagePoints
    /// (0x401B): ImageAttributesID, SrcUnit, SrcRect, then
    /// the destination RectData (compressed with C) or
    /// Count + three parallelogram PointData (C/P forms).
    /// The image object id is the low flag byte. Only the
    /// bitmap image subset, a SrcRect in UnitPixel (either
    /// orientation; inside the image, or larger than it
    /// when an ImageAttributes object is named, sampled
    /// by its WrapMode/ClampColor), no effect (E flag),
    /// and nearest (or unset) interpolation are
    /// reproduced, sampled nearest at pixel centres under
    /// the world transform and clip; anything else
    /// returns `None` and fails the decode cleanly.
    fn draw_image(&self, kind: u16, flags: u16, body: &[u8]) -> Option<MetafileDraw> {
        let attributes = rd_u32(body, 0)?;
        if rd_u32(body, 4)? != 2 {
            return None; // SrcUnit must be UnitTypePixel
        }
        // An ImageAttributesID naming a recorded
        // attributes object contributes its wrap/clamp; a
        // malformed one fails cleanly. Any other value
        // (the no-attributes recording) draws unadjusted
        // and keeps the SrcRect-inside-the-image rule.
        let wrap = match self.objects.get(attributes as usize) {
            Some(Some(EmfPlusObject::ImageAttributes(attrs))) if attributes <= 63 => {
                Some((*attrs)?)
            }
            _ => None,
        };
        if self.graphics().interpolation.is_some_and(|mode| mode != 5) {
            return None; // only NearestNeighbor sampling
        }
        let src = (
            emf_plus_f32(body, 8)?,
            emf_plus_f32(body, 12)?,
            emf_plus_f32(body, 16)?,
            emf_plus_f32(body, 20)?,
        );
        let id = (flags & 0xFF) as usize;
        if id > 63 {
            return None;
        }
        let (pixels, width, height) = match self.objects.get(id)? {
            Some(EmfPlusObject::Image {
                pixels,
                width,
                height,
            }) => (pixels.clone(), *width, *height),
            _ => return None,
        };
        let inside = |start: f64, size: f64, limit: i64| {
            size != 0.0 && start.min(start + size) >= 0.0 && start.max(start + size) <= limit as f64
        };
        if src.2 == 0.0 || src.3 == 0.0 {
            return None;
        }
        if wrap.is_none() && (!inside(src.0, src.2, width) || !inside(src.1, src.3, height)) {
            return None;
        }
        let m = self.xform()?;
        // World coordinates of a device point, as affine
        // coefficients (the inverse transform, as in the
        // texture brush resolution).
        let det = m[0] * m[3] - m[1] * m[2];
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let wx = [m[3] / det, -m[2] / det, (-m[3] * m[4] + m[2] * m[5]) / det];
        let wy = [-m[1] / det, m[0] / det, (m[1] * m[4] - m[0] * m[5]) / det];
        // Source coordinates as alpha*wx + beta*wy + gamma.
        let (geom, u_of, v_of) = if kind == 0x401A {
            let rect_size = if flags & 0x4000 != 0 { 8 } else { 16 };
            if body.len() != 24 + rect_size {
                return None;
            }
            let dest = Self::rects(flags, body.get(24..)?, 1)?[0];
            if dest.2 == 0.0 || dest.3 == 0.0 {
                return None;
            }
            let geom = Self::rect_geom(
                m,
                (
                    dest.0.min(dest.0 + dest.2),
                    dest.1.min(dest.1 + dest.3),
                    dest.2.abs(),
                    dest.3.abs(),
                ),
                false,
            )?;
            let (au, bu) = (src.2 / dest.2, src.3 / dest.3);
            (
                geom,
                (au, 0.0, src.0 - au * dest.0),
                (0.0, bu, src.1 - bu * dest.1),
            )
        } else {
            if flags & 0x2000 != 0 || rd_u32(body, 24)? != 3 {
                return None; // effect, or not three points
            }
            let points = Self::points(flags, body.get(28..)?, 3, 0xFFFF)?;
            let (p0, p1, p2) = (points[0], points[1], points[2]);
            let e1 = (p1.0 - p0.0, p1.1 - p0.1);
            let e2 = (p2.0 - p0.0, p2.1 - p0.1);
            let basis = e1.0 * e2.1 - e1.1 * e2.0;
            if basis == 0.0 || !basis.is_finite() {
                return None;
            }
            let corners = [p0, p1, (p1.0 + e2.0, p1.1 + e2.1), p2];
            let poly = corners
                .iter()
                .map(|&(x, y)| Self::point(m, x, y))
                .collect::<Option<Vec<_>>>()?;
            // Parallelogram parameters s (along e1) and t
            // (along e2) of a world point.
            let s = (e2.1 / basis, -e2.0 / basis);
            let t = (-e1.1 / basis, e1.0 / basis);
            (
                MetafileGeom::Polygons(vec![poly]),
                (
                    src.2 * s.0,
                    src.2 * s.1,
                    src.0 - src.2 * (s.0 * p0.0 + s.1 * p0.1),
                ),
                (
                    src.3 * t.0,
                    src.3 * t.1,
                    src.1 - src.3 * (t.0 * p0.0 + t.1 * p0.1),
                ),
            )
        };
        let compose = |(alpha, beta, gamma): (f64, f64, f64)| {
            [
                alpha * wx[0] + beta * wy[0],
                alpha * wx[1] + beta * wy[1],
                alpha * wx[2] + beta * wy[2] + gamma,
            ]
        };
        let (u, v) = (compose(u_of), compose(v_of));
        if !u.iter().chain(v.iter()).all(|value| value.is_finite()) {
            return None;
        }
        Some(self.shape(
            geom,
            Some(MetafileBrush::Image {
                pixels,
                width,
                height,
                u,
                v,
                src,
                wrap,
                copy: self.graphics().compositing_copy,
            }),
            None,
        ))
    }

    /// Rectangles of a FillRects/DrawRects record (data after
    /// the fixed fields): compressed EmfPlusRect (i16) when
    /// the C flag (0x4000) is set, else EmfPlusRectF.
    fn rects(flags: u16, data: &[u8], count: usize) -> Option<Vec<(f64, f64, f64, f64)>> {
        if count == 0 || count > 0x10000 {
            return None;
        }
        let compressed = flags & 0x4000 != 0;
        let size = if compressed { 8 } else { 16 };
        if data.len() < count.checked_mul(size)? {
            return None;
        }
        (0..count)
            .map(|i| {
                let o = i * size;
                if compressed {
                    Some((
                        rd_i16(data, o)? as f64,
                        rd_i16(data, o + 2)? as f64,
                        rd_i16(data, o + 4)? as f64,
                        rd_i16(data, o + 6)? as f64,
                    ))
                } else {
                    Some((
                        emf_plus_f32(data, o)?,
                        emf_plus_f32(data, o + 4)?,
                        emf_plus_f32(data, o + 8)?,
                        emf_plus_f32(data, o + 12)?,
                    ))
                }
            })
            .collect()
    }

    /// Points of a point-array record. The form is taken
    /// from the data size (8 bytes float, 4 compressed i16,
    /// 2 relative i8 per point) and cross-checked against
    /// the C (0x4000) / P (0x0800) flags; any flag bit
    /// outside the record's `known` mask is outside the
    /// subset and fails cleanly.
    fn points(flags: u16, data: &[u8], count: usize, known: u16) -> Option<Vec<(f64, f64)>> {
        if count == 0 || count > 0x10000 {
            return None;
        }
        if flags & !known != 0 {
            return None;
        }
        let per = data.len() / count;
        if per * count > data.len() || data.len() - per * count >= 4 {
            return None;
        }
        let mut points = Vec::with_capacity(count);
        let mut at = (0.0f64, 0.0f64);
        for i in 0..count {
            let o = i * per;
            let point = match per {
                8 => (emf_plus_f32(data, o)?, emf_plus_f32(data, o + 4)?),
                4 => (rd_i16(data, o)? as f64, rd_i16(data, o + 2)? as f64),
                2 => {
                    at.0 += *data.get(o)? as i8 as f64;
                    at.1 += *data.get(o + 1)? as i8 as f64;
                    at
                }
                _ => return None,
            };
            points.push(point);
        }
        // The flags must agree with the form the size implies.
        let compressed = flags & 0x4000 != 0;
        let relative = flags & 0x0800 != 0;
        let agrees = match per {
            8 => !compressed && !relative,
            4 => compressed && !relative,
            _ => relative,
        };
        agrees.then_some(points)
    }

    /// One rect/ellipse geometry in device coordinates:
    /// axis-aligned transforms keep the exact Rect/Ellipse
    /// rasterizer, rotated/sheared ones become a polygon
    /// (ellipse sampled at ~1 point per device pixel).
    fn rect_geom(m: [f64; 6], rect: (f64, f64, f64, f64), ellipse: bool) -> Option<MetafileGeom> {
        let (x, y, w, h) = rect;
        if ![x, y, w, h].iter().all(|v| v.is_finite()) {
            return None;
        }
        if m[1] == 0.0 && m[2] == 0.0 {
            let (l, t) = Self::point(m, x, y)?;
            let (r, b) = Self::point(m, x + w, y + h)?;
            return Some(if ellipse {
                MetafileGeom::Ellipse(l, t, r, b)
            } else {
                MetafileGeom::Rect(l, t, r, b)
            });
        }
        let corners = if ellipse {
            let steps = 64usize;
            (0..steps)
                .map(|i| {
                    let t = i as f64 / steps as f64 * std::f64::consts::TAU;
                    (
                        x + w / 2.0 + w / 2.0 * t.cos(),
                        y + h / 2.0 + h / 2.0 * t.sin(),
                    )
                })
                .collect::<Vec<_>>()
        } else {
            vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        };
        let poly = corners
            .into_iter()
            .map(|(px, py)| Self::point(m, px, py))
            .collect::<Option<Vec<_>>>()?;
        Some(MetafileGeom::Polygons(vec![poly]))
    }

    /// One pie/arc geometry in device coordinates from the
    /// GDI+ angles (degrees clockwise from the x-axis in
    /// y-down space, start modulo 360, sweep clamped to
    /// +/-360 with a negative sweep running
    /// counterclockwise, per MS-EMFPLUS). Axis-aligned
    /// transforms keep the exact Arc sector rasterizer
    /// (mirroring flips the sweep); rotated/sheared ones
    /// sample the arc into a polygon (pie, centre first) or
    /// polyline (arc). A zero sweep or degenerate rect draws
    /// nothing, except a DrawPie radius line.
    fn arc_geom(
        m: [f64; 6],
        rect: (f64, f64, f64, f64),
        start_deg: f64,
        sweep_deg: f64,
        kind: MetafileArcKind,
    ) -> Option<MetafileGeom> {
        let (x, y, w, h) = rect;
        if ![x, y, w, h, start_deg, sweep_deg]
            .iter()
            .all(|v| v.is_finite())
            || w < 0.0
            || h < 0.0
        {
            return None;
        }
        let start = start_deg.rem_euclid(360.0).to_radians();
        let sweep = sweep_deg.clamp(-360.0, 360.0).to_radians();
        if w == 0.0 || h == 0.0 || sweep == 0.0 {
            // A zero-sweep DrawPie still strokes the radius
            // to the start point; the fill form ignores the
            // line geometry, so one shape serves both.
            if kind == MetafileArcKind::Pie && w > 0.0 && h > 0.0 {
                let centre = Self::point(m, x + w / 2.0, y + h / 2.0)?;
                let at = Self::point(
                    m,
                    x + w / 2.0 + w / 2.0 * start.cos(),
                    y + h / 2.0 + h / 2.0 * start.sin(),
                )?;
                return Some(MetafileGeom::Lines(vec![vec![centre, at]]));
            }
            return Some(match kind {
                MetafileArcKind::Arc => MetafileGeom::Lines(Vec::new()),
                _ => MetafileGeom::Polygons(Vec::new()),
            });
        }
        if m[1] == 0.0 && m[2] == 0.0 {
            let (l, t) = Self::point(m, x, y)?;
            let (r, b) = Self::point(m, x + w, y + h)?;
            let (gx, gy) = (m[0].signum(), m[3].signum());
            return Some(MetafileGeom::Arc(MetafileArc {
                rect: (l, t, r, b),
                start: (gy * start.sin()).atan2(gx * start.cos()),
                sweep: sweep * gx * gy,
                kind,
                connect: None,
            }));
        }
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let device_r =
            ((m[0] * w / 2.0).hypot(m[1] * w / 2.0)).max((m[2] * h / 2.0).hypot(m[3] * h / 2.0));
        let steps = ((sweep.abs() * device_r).ceil() as i64).clamp(8, 2048);
        let mut points = (0..=steps)
            .map(|i| {
                let t = start + sweep * i as f64 / steps as f64;
                Self::point(m, cx + w / 2.0 * t.cos(), cy + h / 2.0 * t.sin())
            })
            .collect::<Option<Vec<_>>>()?;
        Some(match kind {
            MetafileArcKind::Arc => MetafileGeom::Lines(vec![points]),
            _ => {
                let mut polygon = vec![Self::point(m, cx, cy)?];
                polygon.append(&mut points);
                MetafileGeom::Polygons(vec![polygon])
            }
        })
    }

    /// Device figures of the path object named by a
    /// FillPath/DrawPath record's low flag byte, plus its
    /// winding fill mode. Point types (PathPointType): low
    /// three bits 0 start / 1 line / 3 bezier (in threes from
    /// the current point), 0x80 closes the subpath; the dash
    /// (0x10) and marker (0x20) bits do not move geometry.
    /// Anything else fails cleanly.
    fn path_figures(&self, flags: u16, m: [f64; 6]) -> Option<(Vec<MetafilePathFigure>, bool)> {
        let id = (flags & 0xFF) as usize;
        if id > 63 {
            return None;
        }
        let (points, types, winding) = match self.objects.get(id)? {
            Some(EmfPlusObject::Path {
                points,
                types,
                winding,
            }) => (points, types, *winding),
            _ => return None,
        };
        Some((Self::figures_from(points, types, m)?, winding))
    }

    /// Device figures of parsed path points/types under
    /// transform `m` (see `path_figures` for the point-type
    /// rules); shared with region path nodes.
    fn figures_from(
        points: &[(f64, f64)],
        types: &[u8],
        m: [f64; 6],
    ) -> Option<Vec<MetafilePathFigure>> {
        let device = points
            .iter()
            .map(|&(x, y)| Self::point(m, x, y))
            .collect::<Option<Vec<_>>>()?;
        let mut figures: Vec<MetafilePathFigure> = Vec::new();
        let mut current: Option<MetafilePathFigure> = None;
        let mut i = 0;
        while i < types.len() {
            let kind = types[i];
            if kind & 0x40 != 0 {
                return None;
            }
            match kind & 0x07 {
                0 => {
                    if let Some(figure) = current.take() {
                        figures.push(figure);
                    }
                    current = Some(MetafilePathFigure {
                        points: vec![device[i]],
                        closed: kind & 0x80 != 0,
                    });
                    i += 1;
                }
                1 => {
                    let figure = current.as_mut()?;
                    figure.points.push(device[i]);
                    if kind & 0x80 != 0 {
                        figure.closed = true;
                        figures.push(current.take()?);
                    }
                    i += 1;
                }
                3 => {
                    if kind & 0x80 != 0
                        || i + 2 >= types.len()
                        || types[i + 1] & 0x47 != 3
                        || types[i + 2] & 0x07 != 3
                    {
                        return None;
                    }
                    let figure = current.as_mut()?;
                    let from = *figure.points.last()?;
                    figure.points.extend(flatten_bezier(
                        from,
                        device[i],
                        device[i + 1],
                        device[i + 2],
                    ));
                    if types[i + 2] & 0x80 != 0 {
                        figure.closed = true;
                        figures.push(current.take()?);
                    }
                    i += 3;
                }
                _ => return None,
            }
        }
        if let Some(figure) = current.take() {
            figures.push(figure);
        }
        Some(figures)
    }

    /// Device-space point without rounding, for curve
    /// control points (flattening rounds the samples).
    fn point_f(m: [f64; 6], x: f64, y: f64) -> Option<(f64, f64)> {
        let dx = m[0] * x + m[2] * y + m[4];
        let dy = m[1] * x + m[3] * y + m[5];
        (dx.is_finite() && dy.is_finite() && dx.abs() <= 1.0e7 && dy.abs() <= 1.0e7)
            .then_some((dx, dy))
    }

    fn device_points(m: [f64; 6], points: Vec<(f64, f64)>) -> Option<Vec<(f64, f64)>> {
        points
            .into_iter()
            .map(|(x, y)| Self::point_f(m, x, y))
            .collect()
    }

    /// Flatten connected cubic Bezier segments (each
    /// start/control/control/end, the next start equal to
    /// the previous end) into a device polyline. Sample
    /// density matches `flatten_bezier`; the total is
    /// capped like the other hostile-record limits.
    fn bezier_line(segments: &[[(f64, f64); 4]]) -> Option<Vec<(i64, i64)>> {
        let mut line: Vec<(i64, i64)> = Vec::new();
        for [p0, p1, p2, p3] in segments {
            if ![p0, p1, p2, p3].iter().all(|p| {
                p.0.is_finite() && p.1.is_finite() && p.0.abs() <= 1.0e7 && p.1.abs() <= 1.0e7
            }) {
                return None;
            }
            if line.is_empty() {
                line.push((p0.0.round() as i64, p0.1.round() as i64));
            }
            let dist = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).hypot(b.1 - a.1);
            let length = dist(*p0, *p1) + dist(*p1, *p2) + dist(*p2, *p3);
            let steps = ((length / 4.0).ceil() as i64).clamp(8, 256);
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                let u = 1.0 - t;
                let x = u * u * u * p0.0
                    + 3.0 * u * u * t * p1.0
                    + 3.0 * u * t * t * p2.0
                    + t * t * t * p3.0;
                let y = u * u * u * p0.1
                    + 3.0 * u * u * t * p1.1
                    + 3.0 * u * t * t * p2.1
                    + t * t * t * p3.1;
                let point = (x.round() as i64, y.round() as i64);
                if line.last() != Some(&point) {
                    line.push(point);
                    if line.len() > 0x40000 {
                        return None;
                    }
                }
            }
        }
        Some(line)
    }

    /// Cardinal spline through device `points` as a device
    /// polyline: each segment becomes a Bezier whose
    /// control points offset by tension/3 of the tangent
    /// vector (the neighbour difference, or the adjacent
    /// segment at an open end), so tension 0 is straight
    /// lines and the GDI+ default 0.5 is Catmull-Rom.
    /// `closed` wraps the neighbours and the last segment;
    /// otherwise segments `offset..offset + segments` of
    /// the array draw, with tangents still taken from the
    /// whole array. Exact GDI+ curve flattening/edges are
    /// unverified (DOC-20), like the rest of the subset.
    fn cardinal_line(
        points: &[(f64, f64)],
        tension: f64,
        closed: bool,
        offset: usize,
        segments: usize,
    ) -> Option<Vec<(i64, i64)>> {
        if !tension.is_finite() || !(0.0..=1.0e6).contains(&tension) {
            return None;
        }
        let n = points.len();
        let k = tension / 3.0;
        let tangent = |i: usize| -> (f64, f64) {
            if closed {
                let prev = points[(i + n - 1) % n];
                let next = points[(i + 1) % n];
                (next.0 - prev.0, next.1 - prev.1)
            } else if i == 0 {
                (points[1].0 - points[0].0, points[1].1 - points[0].1)
            } else if i + 1 == n {
                (
                    points[n - 1].0 - points[n - 2].0,
                    points[n - 1].1 - points[n - 2].1,
                )
            } else {
                (
                    points[i + 1].0 - points[i - 1].0,
                    points[i + 1].1 - points[i - 1].1,
                )
            }
        };
        let mut beziers = Vec::with_capacity(segments);
        for s in 0..segments {
            let i = if closed { s } else { offset + s };
            let j = if closed { (i + 1) % n } else { i + 1 };
            let (a, b) = (points[i], points[j]);
            let (ta, tb) = (tangent(i), tangent(j));
            beziers.push([
                a,
                (a.0 + k * ta.0, a.1 + k * ta.1),
                (b.0 - k * tb.0, b.1 - k * tb.1),
                b,
            ]);
        }
        Self::bezier_line(&beziers)
    }

    /// Open a graphics container: snapshot the current
    /// levels on the shared Save/container stack under
    /// `id`, then push the container's fresh level. A
    /// duplicate open id, nesting past the cap, or a full
    /// stack fails cleanly.
    fn begin_container(&mut self, id: u32, level: EmfPlusGraphics) -> Option<()> {
        if self.levels.len() >= 64
            || self.saved.len() >= 1024
            || self.saved.iter().any(
                |saved| matches!(saved, EmfPlusSaved::Container(saved_id, _) if *saved_id == id),
            )
        {
            return None;
        }
        self.saved
            .push(EmfPlusSaved::Container(id, self.levels.clone()));
        self.levels.push(level);
        Some(())
    }

    /// Combine the current clip (`None` is the unbounded
    /// clip) with `new` under a CombineMode value: Replace
    /// 0, Intersect 1, Union 2, Xor 3, Exclude 4 (current
    /// minus new), Complement 5 (new minus current).
    /// Anything else fails cleanly.
    fn combine_clip(&mut self, mode: u16, new: MetafileClip) -> Option<()> {
        let and = |a: MetafileClip, b: MetafileClip| MetafileClip::And(Box::new(a), Box::new(b));
        let or = |a: MetafileClip, b: MetafileClip| MetafileClip::Or(Box::new(a), Box::new(b));
        let not = |a: MetafileClip| MetafileClip::Not(Box::new(a));
        self.graphics_mut().clip = match (mode, self.graphics_mut().clip.take()) {
            (0, _) => Some(new),
            (1, Some(current)) => Some(and(current, new)),
            (1, None) => Some(new),
            (2, Some(current)) => Some(or(current, new)),
            (2, None) => None,
            (3, Some(current)) => Some(or(
                and(current.clone(), not(new.clone())),
                and(not(current), new),
            )),
            (3, None) => Some(not(new)),
            (4, Some(current)) => Some(and(current, not(new))),
            (4, None) => Some(not(new)),
            (5, Some(current)) => Some(and(new, not(current))),
            (5, None) => Some(MetafileClip::Rects(Vec::new())),
            _ => return None,
        };
        // Xor clones the current tree; cap repeated combines
        // like the GDI clip algebra.
        if self
            .graphics()
            .clip
            .as_ref()
            .is_some_and(|clip| clip.nodes() > MAX_CLIP_NODES)
        {
            return None;
        }
        Some(())
    }

    /// Device-space clip predicate of the region object
    /// named by a FillRegion/SetClipRegion record's low flag
    /// byte, under transform `m`. Rect nodes convert like
    /// SetClipRect (rotated/sheared ones become polygons);
    /// combine nodes fold through the same And/Or/Not
    /// algebra as `combine_clip` (Exclude is left minus
    /// right, Complement right minus left); a path node
    /// converts to its filled area like SetClipPath. An
    /// unsupported node, a missing/non-region object, or a
    /// predicate past the clip-node cap fails cleanly.
    fn region_clip(&self, flags: u16, m: [f64; 6]) -> Option<MetafileClip> {
        let id = (flags & 0xFF) as usize;
        if id > 63 {
            return None;
        }
        let node = match self.objects.get(id)? {
            Some(EmfPlusObject::Region(node)) => node,
            _ => return None,
        };
        fn convert(node: &EmfPlusRegionNode, m: [f64; 6]) -> Option<MetafileClip> {
            let and =
                |a: MetafileClip, b: MetafileClip| MetafileClip::And(Box::new(a), Box::new(b));
            let or = |a: MetafileClip, b: MetafileClip| MetafileClip::Or(Box::new(a), Box::new(b));
            let not = |a: MetafileClip| MetafileClip::Not(Box::new(a));
            Some(match node {
                EmfPlusRegionNode::Rect(x, y, w, h) => {
                    match EmfPlusState::rect_geom(m, (*x, *y, *w, *h), false)? {
                        MetafileGeom::Rect(l, t, r, b) => MetafileClip::Rects(vec![(l, t, r, b)]),
                        MetafileGeom::Polygons(polys) => MetafileClip::Polys(polys),
                        _ => return None,
                    }
                }
                EmfPlusRegionNode::Path {
                    points,
                    types,
                    winding,
                } => {
                    let figures = EmfPlusState::figures_from(points, types, m)?;
                    let polys: Vec<Vec<(i64, i64)>> =
                        figures.into_iter().map(|figure| figure.points).collect();
                    // Clip membership is evaluated per pixel;
                    // cap the total figure points like
                    // SetClipPath.
                    if polys.iter().map(|poly| poly.len()).sum::<usize>() > 0x10000 {
                        return None;
                    }
                    MetafileClip::Path {
                        polys,
                        winding: *winding,
                    }
                }
                EmfPlusRegionNode::Empty => MetafileClip::Rects(Vec::new()),
                EmfPlusRegionNode::Infinite => not(MetafileClip::Rects(Vec::new())),
                EmfPlusRegionNode::Combine(op, left, right) => {
                    let (left, right) = (convert(left, m)?, convert(right, m)?);
                    match op {
                        1 => and(left, right),
                        2 => or(left, right),
                        3 => or(and(left.clone(), not(right.clone())), and(not(left), right)),
                        4 => and(left, not(right)),
                        5 => and(right, not(left)),
                        _ => return None,
                    }
                }
                EmfPlusRegionNode::Unsupported => return None,
            })
        }
        let clip = convert(node, m)?;
        (clip.nodes() <= MAX_CLIP_NODES).then_some(clip)
    }

    /// Parse one EmfPlusRegionNode at `*off` in `data`
    /// (preorder: a combine node's left child, then its
    /// right), counting nodes into `*nodes`. Depth and node
    /// count are capped like the other hostile-record
    /// limits; a path node's PathLength bounds its inline
    /// EmfPlusPath data (trailing alignment padding inside
    /// PathLength is ignored), an unknown node type (whose
    /// length cannot be known) fails cleanly.
    fn region_node(
        data: &[u8],
        off: &mut usize,
        depth: usize,
        nodes: &mut usize,
    ) -> Option<EmfPlusRegionNode> {
        if depth > 64 {
            return None;
        }
        *nodes += 1;
        if *nodes > MAX_CLIP_NODES {
            return None;
        }
        let kind = rd_u32(data, *off)?;
        *off += 4;
        Some(match kind {
            1..=5 => {
                let left = Self::region_node(data, off, depth + 1, nodes)?;
                let right = Self::region_node(data, off, depth + 1, nodes)?;
                EmfPlusRegionNode::Combine(kind, Box::new(left), Box::new(right))
            }
            0x1000_0000 => {
                let rect = (
                    emf_plus_f32(data, *off)?,
                    emf_plus_f32(data, *off + 4)?,
                    emf_plus_f32(data, *off + 8)?,
                    emf_plus_f32(data, *off + 12)?,
                );
                *off += 16;
                EmfPlusRegionNode::Rect(rect.0, rect.1, rect.2, rect.3)
            }
            0x1000_0001 => {
                let len = rd_u32(data, *off)? as usize;
                let start = off.checked_add(4)?;
                let end = start.checked_add(len)?;
                let path = data.get(start..end)?;
                *off = end;
                match Self::parse_path(path)? {
                    EmfPlusObject::Path {
                        points,
                        types,
                        winding,
                    } => EmfPlusRegionNode::Path {
                        points,
                        types,
                        winding,
                    },
                    _ => EmfPlusRegionNode::Unsupported,
                }
            }
            0x1000_0002 => EmfPlusRegionNode::Empty,
            0x1000_0003 => EmfPlusRegionNode::Infinite,
            _ => return None,
        })
    }

    /// Parse EmfPlusPath object data (a path object, or the
    /// inline path of a region path node): version,
    /// PathPointCount, PathPointFlags, PathPoints,
    /// PathPointTypes. Flags: C 0x4000 compressed i16
    /// points, F 0x2000 winding fill (clear: alternate),
    /// R 0x1000 RLE point types, P 0x0800 relative i8
    /// points; otherwise float points. With R set the
    /// types array mixes plain EmfPlusPathPointType bytes
    /// with EmfPlusPathPointTypeRLE pairs (MS-EMFPLUS
    /// 2.2.2.32: header byte with the 0x40 bit set, 0x80
    /// marking a Bezier run, low six bits the run count,
    /// then the point-type byte repeated run-count times);
    /// expansion must land exactly on PathPointCount, so a
    /// zero or overflowing run, a truncated pair, or a
    /// short expansion fails cleanly, as do unknown flag
    /// bits, an over-large count, and data shorter than
    /// the points/types. Trailing alignment padding (at
    /// most three bytes) is ignored.
    fn parse_path(data: &[u8]) -> Option<EmfPlusObject> {
        rd_u32(data, 0)?;
        let count = rd_u32(data, 4)? as usize;
        let flags = rd_u32(data, 8)?;
        if count > 0x100000 || flags & !0x7800 != 0 {
            return None;
        }
        let per = if flags & 0x0800 != 0 {
            2
        } else if flags & 0x4000 != 0 {
            4
        } else {
            8
        };
        let types_at = 12usize.checked_add(count.checked_mul(per)?)?;
        if data.len() < types_at {
            return None;
        }
        let types = if flags & 0x1000 != 0 {
            let mut types = Vec::with_capacity(count);
            let mut at = types_at;
            while types.len() < count {
                let byte = *data.get(at)?;
                at += 1;
                if byte & 0x40 != 0 {
                    let run = (byte & 0x3F) as usize;
                    if run == 0 || types.len() + run > count {
                        return None;
                    }
                    let point_type = *data.get(at)?;
                    at += 1;
                    types.resize(types.len() + run, point_type);
                } else {
                    types.push(byte);
                }
            }
            if data.len() - at > 3 {
                return None;
            }
            types
        } else {
            if data.len() < types_at.checked_add(count)? {
                return None;
            }
            data[types_at..types_at + count].to_vec()
        };
        let mut points = Vec::with_capacity(count);
        let mut at = (0.0f64, 0.0f64);
        for i in 0..count {
            let o = 12 + i * per;
            let point = match per {
                8 => (emf_plus_f32(data, o)?, emf_plus_f32(data, o + 4)?),
                4 => (rd_i16(data, o)? as f64, rd_i16(data, o + 2)? as f64),
                _ => {
                    at.0 += *data.get(o)? as i8 as f64;
                    at.1 += *data.get(o + 1)? as i8 as f64;
                    at
                }
            };
            points.push(point);
        }
        Some(EmfPlusObject::Path {
            points,
            types,
            winding: flags & 0x2000 != 0,
        })
    }

    /// EmfPlusLinearGradientBrushData after the version and
    /// BrushType dwords: BrushDataFlags, WrapMode, RectF
    /// (upper-left is the gradient start, lower-right the
    /// end), StartColor, EndColor, two reserved dwords,
    /// then EmfPlusLinearGradientBrushOptionalData in
    /// MS-EMFPLUS order: TransformMatrix (flag 0x02, six
    /// floats m11/m12/m21/m22/dx/dy), then the blend
    /// pattern — EmfPlusBlendColors (preset colours,
    /// 0x04) or EmfPlusBlendFactors (blend factors H 0x08
    /// / V 0x10), each PositionCount, positions, then
    /// colours/factors — with gamma correction (0x80)
    /// carrying no data. Blend factors are the percentage
    /// of the ending colour, as SetBlend defines them and
    /// GDI+ records them (the MS-EMFPLUS BlendFactors
    /// wording states the inverse). Preset colours and
    /// blend factors together, H and V together (two
    /// tables, semantics unverified), an unknown flag or
    /// WrapMode, a degenerate rect, a singular transform,
    /// a malformed table (count outside 2..=1024,
    /// positions not spanning 0..=1 non-decreasing,
    /// factors outside 0..=1), or trailing optional bytes
    /// returns `None`, stored unsupported
    /// and failing cleanly if the brush is used.
    fn linear_gradient_brush(data: &[u8]) -> Option<EmfPlusBrush> {
        let flags = rd_u32(data, 8)?;
        if flags & !0x9E != 0 || (flags & 0x04 != 0 && flags & 0x18 != 0) || flags & 0x18 == 0x18 {
            return None;
        }
        let wrap = rd_u32(data, 12)?;
        if wrap > 4 {
            return None;
        }
        let rect = (
            emf_plus_f32(data, 16)?,
            emf_plus_f32(data, 20)?,
            emf_plus_f32(data, 24)?,
            emf_plus_f32(data, 28)?,
        );
        if rect.2 == 0.0 && rect.3 == 0.0 {
            return None;
        }
        // Reserved1/Reserved2 are ignored, as MS-EMFPLUS
        // requires; they must still be present.
        rd_u32(data, 40)?;
        rd_u32(data, 44)?;
        let start = emf_plus_argb(rd_u32(data, 32)?);
        let end = emf_plus_argb(rd_u32(data, 36)?);
        let mut off = 48usize;
        let transform = if flags & 0x02 != 0 {
            let mut matrix = [0.0f64; 6];
            for (i, value) in matrix.iter_mut().enumerate() {
                *value = emf_plus_f32(data, off + i * 4)?;
            }
            off += 24;
            let det = matrix[0] * matrix[3] - matrix[1] * matrix[2];
            if det == 0.0 || !det.is_finite() {
                return None;
            }
            Some(matrix)
        } else {
            None
        };
        let mut stops = vec![(0.0, start), (1.0, end)];
        let mut blend = None;
        if flags & 0x1C != 0 {
            let count = rd_u32(data, off)? as usize;
            if !(2..=1024).contains(&count) {
                return None;
            }
            off += 4;
            let mut positions = Vec::with_capacity(count);
            for i in 0..count {
                positions.push(emf_plus_f32(data, off + i * 4)?);
            }
            off += count * 4;
            if positions[0] != 0.0
                || positions[count - 1] != 1.0
                || positions
                    .windows(2)
                    .any(|pair| pair[0] > pair[1] || !(0.0..=1.0).contains(&pair[0]))
            {
                return None;
            }
            if flags & 0x04 != 0 {
                let mut preset = Vec::with_capacity(count);
                for (i, &position) in positions.iter().enumerate() {
                    preset.push((position, emf_plus_argb(rd_u32(data, off + i * 4)?)));
                }
                stops = preset;
            } else {
                let mut factors = Vec::with_capacity(count);
                for (i, &position) in positions.iter().enumerate() {
                    let factor = emf_plus_f32(data, off + i * 4)?;
                    if !(0.0..=1.0).contains(&factor) {
                        return None;
                    }
                    factors.push((position, factor));
                }
                blend = Some(Arc::new(factors));
            }
            off += count * 4;
        }
        if flags != 0 && off != data.len() {
            return None;
        }
        Some(EmfPlusBrush::LinearGradient {
            wrap,
            rect,
            start,
            end,
            transform,
            stops: Arc::new(stops),
            blend,
            gamma: flags & 0x80 != 0,
        })
    }

    /// EmfPlusTextureBrushData after the version and
    /// BrushType (2) dwords: BrushDataFlags, WrapMode, then
    /// EmfPlusTextureBrushOptionalData — the transform
    /// matrix when BrushDataTransform (0x02) is set, then
    /// the EmfPlusImage (version, ImageDataType, data).
    /// The image is an EmfPlusImage as `emf_plus_image`
    /// reproduces it (uncompressed 32bppARGB / 32bppRGB /
    /// 24bppRGB, compressed, or a metafile image), stored
    /// row-major RGBA. Another pixel
    /// format (indexed/palette, premultiplied, 16/48/64bpp),
    /// a negative stride, an unknown flag or WrapMode, a
    /// singular transform, hostile dimensions, or pixel
    /// data short of / longer than the stride rows (bar
    /// alignment padding) returns `None`, stored
    /// unsupported and failing cleanly if the brush is used.
    fn texture_brush(data: &[u8]) -> Option<EmfPlusBrush> {
        let flags = rd_u32(data, 8)?;
        if flags & !0x02 != 0 {
            return None;
        }
        let wrap = rd_u32(data, 12)?;
        if wrap > 4 {
            return None;
        }
        let mut off = 16usize;
        let transform = if flags & 0x02 != 0 {
            let mut matrix = [0.0f64; 6];
            for (i, value) in matrix.iter_mut().enumerate() {
                *value = emf_plus_f32(data, off + i * 4)?;
            }
            off += 24;
            let det = matrix[0] * matrix[3] - matrix[1] * matrix[2];
            if det == 0.0 || !det.is_finite() {
                return None;
            }
            Some(matrix)
        } else {
            None
        };
        let (pixels, width, height) = Self::emf_plus_image(data, off)?;
        Some(EmfPlusBrush::Texture {
            wrap,
            transform,
            pixels,
            width,
            height,
        })
    }

    /// EmfPlusImage at `off`: version, Type (1 = bitmap,
    /// 2 = metafile), then the EmfPlusBitmap (Width, Height,
    /// Stride, PixelFormat, Type, BitmapData) or the
    /// EmfPlusMetafileData, stored row-major RGBA. A
    /// metafile image rasterizes through
    /// `emf_plus_metafile_image`. An uncompressed bitmap
    /// (BitmapDataTypePixel)
    /// is reproduced in PixelFormat32bppARGB / 32bppRGB /
    /// 24bppRGB with a positive multiple-of-four stride
    /// (32bppRGB/24bppRGB opaque). A compressed bitmap
    /// (BitmapDataTypeCompressed) ignores Width/Height/
    /// Stride/PixelFormat (undefined per MS-EMFPLUS) and
    /// decodes the raw EmfPlusCompressedImage bytes —
    /// PNG/GIF/JPEG (incl. EXIF)/TIFF, BMP accepted as
    /// GDI+ records it too — with alpha preserved (first
    /// frame/page); a truncated PNG/BMP falls back to the
    /// lenient decoders (opaque, missing rows black). An
    /// unknown image Type or BitmapDataType, another
    /// pixel format (indexed/palette, premultiplied,
    /// 16/48/64bpp), a negative stride, hostile
    /// dimensions, undecodable compressed bytes, or pixel
    /// data short of / longer than the stride rows (bar
    /// alignment padding) returns `None`.
    fn emf_plus_image(data: &[u8], off: usize) -> Option<(Arc<Vec<u8>>, i64, i64)> {
        rd_u32(data, off)?;
        match rd_u32(data, off + 4)? {
            1 => {}
            2 => return Self::emf_plus_metafile_image(data.get(off + 8..)?),
            _ => return None,
        }
        match rd_u32(data, off + 24)? {
            0 => {}
            1 => return Self::emf_plus_compressed_image(data.get(off + 28..)?),
            _ => return None,
        }
        let width = rd_i32(data, off + 8)? as i64;
        let height = rd_i32(data, off + 12)? as i64;
        let stride = rd_i32(data, off + 16)? as i64;
        let format = rd_u32(data, off + 20)?;
        let bytes_per_pixel: i64 = match format {
            0x0026_200A | 0x0002_2009 => 4, // 32bppARGB / 32bppRGB
            0x0002_1808 => 3,               // 24bppRGB
            _ => return None,
        };
        if width <= 0
            || height <= 0
            || width.checked_mul(height)? > LENIENT_BMP_MAX_PIXELS
            || stride % 4 != 0
            || stride < width.checked_mul(bytes_per_pixel)?
        {
            return None;
        }
        let pixels_at = off + 28;
        let row_bytes = (width * bytes_per_pixel) as usize;
        let needed = (stride as usize)
            .checked_mul(height as usize - 1)?
            .checked_add(row_bytes)?;
        let available = data.len().checked_sub(pixels_at)?;
        if available < needed || available > (stride as usize) * height as usize + 3 {
            return None;
        }
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for row in 0..height as usize {
            let src = pixels_at + row * stride as usize;
            for col in 0..width as usize {
                let at = src + col * bytes_per_pixel as usize;
                let out = (row * width as usize + col) * 4;
                // Stored BGR(A); 32bppRGB's fourth byte is
                // unused, so only 32bppARGB carries alpha.
                pixels[out] = *data.get(at + 2)?;
                pixels[out + 1] = *data.get(at + 1)?;
                pixels[out + 2] = *data.get(at)?;
                pixels[out + 3] = if format == 0x0026_200A {
                    *data.get(at + 3)?
                } else {
                    255
                };
            }
        }
        Some((Arc::new(pixels), width, height))
    }

    /// EmfPlusCompressedImage bytes to row-major RGBA:
    /// only the compressed formats MS-EMFPLUS names (PNG,
    /// GIF, JPEG/EXIF, TIFF) plus BMP, identified by magic
    /// so metafile or other bytes never reach a decoder.
    /// Dimensions are checked against the pixel cap before
    /// decoding, so a hostile header cannot force a huge
    /// allocation. A strict decode keeps alpha; a
    /// truncated PNG/BMP the strict decoder rejects falls
    /// back to the lenient row decoders as opaque.
    fn emf_plus_compressed_image(bytes: &[u8]) -> Option<(Arc<Vec<u8>>, i64, i64)> {
        let format = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            ImageFormat::Png
        } else if bytes.starts_with(&[0xFF, 0xD8]) {
            ImageFormat::Jpeg
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            ImageFormat::Gif
        } else if bytes.starts_with(b"BM") {
            ImageFormat::Bmp
        } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
            ImageFormat::Tiff
        } else {
            return None;
        };
        let reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        if let Ok((width, height)) = reader.into_dimensions() {
            if width == 0 || height == 0 || width as i64 * height as i64 > LENIENT_BMP_MAX_PIXELS {
                return None;
            }
            let reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
            if let Ok(img) = reader.decode() {
                let rgba = img.to_rgba8();
                let (width, height) = (rgba.width() as i64, rgba.height() as i64);
                if width > 0 && height > 0 && width * height <= LENIENT_BMP_MAX_PIXELS {
                    return Some((Arc::new(rgba.into_raw()), width, height));
                }
                return None;
            }
        }
        let img = decode_png_lenient(bytes).or_else(|| decode_bmp_lenient(bytes))?;
        let (width, height) = (img.width as i64, img.height as i64);
        if width <= 0 || height <= 0 || width * height > LENIENT_BMP_MAX_PIXELS {
            return None;
        }
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for (dst, src) in pixels.chunks_exact_mut(4).zip(img.rgb24.chunks_exact(3)) {
            dst[..3].copy_from_slice(src);
            dst[3] = 255;
        }
        Some((Arc::new(pixels), width, height))
    }

    /// EmfPlusMetafileData (MS-EMFPLUS 2.2.2) to row-major
    /// RGBA: MetafileDataType (1 = WMF, 2 = placeable WMF,
    /// 3 = EMF, 4 = EMF+ only, 5 = EMF+ dual; 2.1.1.20),
    /// MetafileDataSize, then that many bytes of embedded
    /// metafile, rasterized by the same decoder as a
    /// top-level metafile (dispatch is by the declared
    /// type, so bytes of the other family fail cleanly).
    /// The size must account for the object data bar
    /// alignment padding and stay under a byte cap, and
    /// the shared depth guard bounds nesting; the raster
    /// is opaque, like every metafile decode here.
    fn emf_plus_metafile_image(data: &[u8]) -> Option<(Arc<Vec<u8>>, i64, i64)> {
        const MAX_METAFILE_IMAGE_BYTES: usize = 1 << 26;
        let mtype = rd_u32(data, 0)?;
        let size = rd_u32(data, 4)? as usize;
        if size == 0 || size > MAX_METAFILE_IMAGE_BYTES {
            return None;
        }
        let bytes = data.get(8..8usize.checked_add(size)?)?;
        if data.len() - 8 - size > 3 {
            return None; // trailing bytes past padding
        }
        let _depth = metafile_depth_guard()?;
        let img = match mtype {
            1 | 2 => decode_wmf_to_rgb24(bytes)?,
            3..=5 => decode_emf_to_rgb24(bytes)?,
            _ => return None,
        };
        let (width, height) = (img.width as i64, img.height as i64);
        if width <= 0 || height <= 0 || width * height > LENIENT_BMP_MAX_PIXELS {
            return None;
        }
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for (dst, src) in pixels.chunks_exact_mut(4).zip(img.rgb24.chunks_exact(3)) {
            dst[..3].copy_from_slice(src);
            dst[3] = 255;
        }
        Some((Arc::new(pixels), width, height))
    }

    /// EmfPlusPathGradientBrushData after the version and
    /// BrushType (3) dwords: BrushDataFlags, WrapMode,
    /// CenterColor, CenterPointF, SurroundingColorCount,
    /// the surrounding colours, BoundaryData (an
    /// EmfPlusBoundaryPathData — size plus an EmfPlusPath
    /// — when BrushDataPath 0x01 is set, else an
    /// EmfPlusBoundaryPointData closed cardinal spline),
    /// then EmfPlusPathGradientBrushOptionalData in
    /// MS-EMFPLUS order: TransformMatrix (0x02), the blend
    /// pattern — EmfPlusBlendColors preset colours (0x04)
    /// or EmfPlusBlendFactors blend factors (0x08), each
    /// PositionCount, positions, then colours/factors —
    /// and EmfPlusFocusScaleData (0x40: count 2, scales
    /// in (0, 1)), with gamma correction (0x80) carrying
    /// no data. Preset/blend positions run 0 at the
    /// boundary to 1 at the centre, and a blend factor is
    /// the fraction of the centre colour. Only WrapMode
    /// Clamp (4), a single surrounding colour (several
    /// equal ones collapse), a single-figure boundary,
    /// and a centre inside the boundary are reproduced;
    /// a tiling WrapMode, differing surrounding colours,
    /// preset colours with blend factors, an unknown flag,
    /// a malformed table or focus scale, a singular
    /// transform, or trailing optional bytes returns
    /// `None`, stored unsupported and failing cleanly if
    /// the brush is used. Colours may carry alpha.
    fn path_gradient_brush(data: &[u8]) -> Option<EmfPlusBrush> {
        let flags = rd_u32(data, 8)?;
        if flags & !0xCF != 0 || flags & 0x0C == 0x0C {
            return None;
        }
        if rd_u32(data, 12)? != 4 {
            return None; // WrapMode Clamp only
        }
        let center = emf_plus_argb(rd_u32(data, 16)?);
        let center_point = (emf_plus_f32(data, 20)?, emf_plus_f32(data, 24)?);
        let count = rd_u32(data, 28)? as usize;
        if !(1..=1024).contains(&count) {
            return None;
        }
        let surround = emf_plus_argb(rd_u32(data, 32)?);
        for i in 1..count {
            if emf_plus_argb(rd_u32(data, 32 + i * 4)?) != surround {
                return None;
            }
        }
        let mut off = 32 + count * 4;
        // Flatten one cubic Bezier (brush space, unrounded)
        // onto `line`, at the density `bezier_line` uses.
        fn bezier(
            line: &mut Vec<(f64, f64)>,
            p0: (f64, f64),
            p1: (f64, f64),
            p2: (f64, f64),
            p3: (f64, f64),
        ) -> Option<()> {
            let dist = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).hypot(b.1 - a.1);
            let length = dist(p0, p1) + dist(p1, p2) + dist(p2, p3);
            let steps = ((length / 4.0).ceil() as i64).clamp(8, 256);
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                let u = 1.0 - t;
                let point = (
                    u * u * u * p0.0
                        + 3.0 * u * u * t * p1.0
                        + 3.0 * u * t * t * p2.0
                        + t * t * t * p3.0,
                    u * u * u * p0.1
                        + 3.0 * u * u * t * p1.1
                        + 3.0 * u * t * t * p2.1
                        + t * t * t * p3.1,
                );
                if line.last() != Some(&point) {
                    line.push(point);
                    if line.len() > 0x40000 {
                        return None;
                    }
                }
            }
            Some(())
        }
        let boundary: Vec<(f64, f64)> = if flags & 0x01 != 0 {
            let size = rd_i32(data, off)? as usize;
            off += 4;
            let path = data.get(off..off.checked_add(size)?)?;
            off += size;
            let EmfPlusObject::Path { points, types, .. } = Self::parse_path(path)? else {
                return None;
            };
            // One figure only: a second start (or a marker
            // bit) is outside the subset.
            let mut line: Vec<(f64, f64)> = Vec::new();
            let mut i = 0;
            while i < types.len() {
                let kind = types[i];
                if kind & 0x40 != 0 {
                    return None;
                }
                match kind & 0x07 {
                    0 if line.is_empty() && i == 0 => {
                        line.push(points[i]);
                        i += 1;
                    }
                    1 if !line.is_empty() => {
                        if line.last() != Some(&points[i]) {
                            line.push(points[i]);
                        }
                        i += 1;
                    }
                    3 if !line.is_empty() => {
                        if i + 2 >= types.len()
                            || types[i + 1] & 0x47 != 3
                            || types[i + 2] & 0x07 != 3
                        {
                            return None;
                        }
                        let from = *line.last()?;
                        bezier(&mut line, from, points[i], points[i + 1], points[i + 2])?;
                        i += 3;
                    }
                    _ => return None,
                }
            }
            line
        } else {
            let count = rd_u32(data, off)? as usize;
            off += 4;
            if !(3..=4096).contains(&count) {
                return None;
            }
            let mut points = Vec::with_capacity(count);
            for i in 0..count {
                points.push((
                    emf_plus_f32(data, off + i * 8)?,
                    emf_plus_f32(data, off + i * 8 + 4)?,
                ));
            }
            off += count * 8;
            // Closed cardinal spline at the GDI+ default
            // tension 0.5, as `cardinal_line` flattens it.
            let k = 0.5 / 3.0;
            let tangent = |i: usize| {
                let prev = points[(i + count - 1) % count];
                let next = points[(i + 1) % count];
                (next.0 - prev.0, next.1 - prev.1)
            };
            let mut line = vec![points[0]];
            for i in 0..count {
                let j = (i + 1) % count;
                let (a, b) = (points[i], points[j]);
                let (ta, tb) = (tangent(i), tangent(j));
                bezier(
                    &mut line,
                    a,
                    (a.0 + k * ta.0, a.1 + k * ta.1),
                    (b.0 - k * tb.0, b.1 - k * tb.1),
                    b,
                )?;
            }
            line
        };
        if boundary.len() < 3
            || !boundary.iter().all(|p| {
                p.0.is_finite() && p.1.is_finite() && p.0.abs() <= 1.0e7 && p.1.abs() <= 1.0e7
            })
        {
            return None;
        }
        // The centre must lie strictly inside the boundary
        // (even-odd); on or outside it the radial mapping
        // is not reproduced.
        let mut inside = false;
        for i in 0..boundary.len() {
            let a = boundary[i];
            let b = boundary[(i + 1) % boundary.len()];
            let cross = (center_point.0 - a.0) * (b.1 - a.1) - (center_point.1 - a.1) * (b.0 - a.0);
            if cross == 0.0
                && center_point.0 >= a.0.min(b.0)
                && center_point.0 <= a.0.max(b.0)
                && center_point.1 >= a.1.min(b.1)
                && center_point.1 <= a.1.max(b.1)
            {
                return None;
            }
            if (a.1 > center_point.1) != (b.1 > center_point.1)
                && center_point.0 < a.0 + (center_point.1 - a.1) / (b.1 - a.1) * (b.0 - a.0)
            {
                inside = !inside;
            }
        }
        if !inside {
            return None;
        }
        let transform = if flags & 0x02 != 0 {
            let mut matrix = [0.0f64; 6];
            for (i, value) in matrix.iter_mut().enumerate() {
                *value = emf_plus_f32(data, off + i * 4)?;
            }
            off += 24;
            let det = matrix[0] * matrix[3] - matrix[1] * matrix[2];
            if det == 0.0 || !det.is_finite() {
                return None;
            }
            Some(matrix)
        } else {
            None
        };
        let mut stops = None;
        let mut blend = None;
        if flags & 0x0C != 0 {
            let count = rd_u32(data, off)? as usize;
            if !(2..=1024).contains(&count) {
                return None;
            }
            off += 4;
            let mut positions = Vec::with_capacity(count);
            for i in 0..count {
                positions.push(emf_plus_f32(data, off + i * 4)?);
            }
            off += count * 4;
            if positions[0] != 0.0
                || positions[count - 1] != 1.0
                || positions
                    .windows(2)
                    .any(|pair| pair[0] > pair[1] || !(0.0..=1.0).contains(&pair[0]))
            {
                return None;
            }
            if flags & 0x04 != 0 {
                let mut preset = Vec::with_capacity(count);
                for (i, &position) in positions.iter().enumerate() {
                    preset.push((position, emf_plus_argb(rd_u32(data, off + i * 4)?)));
                }
                stops = Some(Arc::new(preset));
            } else {
                let mut factors = Vec::with_capacity(count);
                for (i, &position) in positions.iter().enumerate() {
                    let factor = emf_plus_f32(data, off + i * 4)?;
                    if !(0.0..=1.0).contains(&factor) {
                        return None;
                    }
                    factors.push((position, factor));
                }
                blend = Some(Arc::new(factors));
            }
            off += count * 4;
        }
        let focus = if flags & 0x40 != 0 {
            if rd_u32(data, off)? != 2 {
                return None;
            }
            let scales = (emf_plus_f32(data, off + 4)?, emf_plus_f32(data, off + 8)?);
            off += 12;
            if !(0.0 < scales.0 && scales.0 < 1.0 && 0.0 < scales.1 && scales.1 < 1.0) {
                return None;
            }
            Some(scales)
        } else {
            None
        };
        // Trailing alignment padding only.
        if data.len() - off >= 4 {
            return None;
        }
        Some(EmfPlusBrush::PathGradient {
            center,
            surround,
            center_point,
            boundary: Arc::new(boundary),
            transform,
            stops,
            blend,
            focus,
            gamma: flags & 0x80 != 0,
        })
    }

    /// EmfPlusHatchBrushData after the version and
    /// BrushType dwords: HatchStyle, ForeColor, BackColor
    /// (alpha composited source-over). Unlike the
    /// gradient/texture forms it has no BrushDataFlags or
    /// optional data. An unknown HatchStyle (past
    /// SolidDiamond, 52) or a truncated object returns
    /// `None`, stored
    /// unsupported and failing cleanly if the brush is used.
    fn hatch_brush(data: &[u8]) -> Option<EmfPlusBrush> {
        let style = rd_u32(data, 8)?;
        if style > 52 {
            return None;
        }
        Some(EmfPlusBrush::Hatch {
            style,
            fore: emf_plus_argb(rd_u32(data, 12)?),
            back: emf_plus_argb(rd_u32(data, 16)?),
        })
    }

    /// EmfPlusPen: version, type, then EmfPlusPenData
    /// (PenDataFlags, PenUnit, PenWidth, optional data,
    /// embedded brush type+data; only a solid embedded
    /// brush is reproduced). Optional data is walked in
    /// the MS-EMFPLUS EmfPlusPenOptionalData order
    /// (transform, start/end cap, join, miter limit, line
    /// style, dashed-line cap, dash offset, dashed-line
    /// data, pen alignment, compound line, custom caps).
    /// A dashed LineStyle (Dash/Dot/DashDot/DashDotDot:
    /// space and dot one pen width, dash two) or a custom
    /// EmfPlusDashedLineData pattern (even count, positive
    /// lengths, each a multiple of the pen width) is
    /// reproduced, as are Join (miter/bevel/round/
    /// miter-clipped) with its MiterLimit, a DashOffset
    /// (a multiple of the pen width like the dash runs;
    /// a positive offset shifts the first dash forward),
    /// PenAlignment (centre/inset/left/outset/right),
    /// StartCap/EndCap (flat/square/round/triangle, plus
    /// SquareAnchor, which MS-EMFPLUS sizes exactly like
    /// Square), DashedLineCap (flat/round/triangle) and a
    /// compound line (EmfPlusCompoundLineData: an even
    /// count of strictly increasing fractions in 0..=1,
    /// alternating line/space starting points with the
    /// final value ending the last line; centre alignment
    /// only — GDI+ forbids combining it with Inset).
    /// The transform is reproduced for a similarity
    /// matrix (uniform scale with rotation/reflection,
    /// translation ignored, as Pen.Transform defines the
    /// pen tip), scaling the effective width; anything
    /// else — an anisotropic/sheared transform, custom
    /// caps, the wider-than-the-line anchor caps
    /// (round/diamond/arrow, whose size the spec leaves
    /// at SHOULD), NoAnchor, an unknown cap/join/
    /// alignment/dashed-line cap, a non-positive miter
    /// limit, an odd custom pattern, a non-solid embedded
    /// brush — returns `None`, stored unsupported and
    /// failing cleanly if the pen is used.
    fn pen_object(&self, data: &[u8]) -> Option<EmfPlusObject> {
        let flags = rd_u32(data, 8)?;
        let unit = rd_u32(data, 12)?;
        let mut width = emf_plus_f32(data, 16)?;
        if flags & !0x1FFF != 0
            || flags & 0x1800 != 0 // custom caps
            || !(0.0..=1.0e6).contains(&width)
            || emf_plus_unit_scale(unit, self.dpi.0).is_none()
        {
            return None;
        }
        let mut off = 20usize;
        fn dword(data: &[u8], off: &mut usize, present: bool) -> Option<Option<u32>> {
            if !present {
                return Some(None);
            }
            let value = rd_u32(data, *off)?;
            *off += 4;
            Some(Some(value))
        }
        if flags & 0x01 != 0 {
            // TransformMatrix (m11/m12/m21/m22/dx/dy):
            // Pen.Transform defines an elliptical pen tip
            // obtained by applying the matrix to the
            // default circular tip, the translation
            // portion ignored. A similarity matrix
            // (uniform scale with rotation/reflection:
            // orthogonal columns of equal norm) keeps the
            // tip circular, so it only scales the
            // effective width — dash runs, cap extensions
            // and compound stripes are width-relative and
            // follow. An anisotropic or sheared matrix (a
            // truly elliptical tip), a singular or huge
            // one, or scaling the zero-width hairline is
            // not reproduced.
            let mut matrix = [0.0f64; 6];
            for (i, value) in matrix.iter_mut().enumerate() {
                *value = emf_plus_f32(data, off + i * 4)?;
            }
            off += 24;
            let (a, b, c, d) = (matrix[0], matrix[1], matrix[2], matrix[3]);
            let norm_a = a * a + b * b;
            let norm_c = c * c + d * d;
            let scale = norm_a.sqrt();
            if !(0.0 < scale && scale <= 1.0e6)
                || (norm_a - norm_c).abs() > 1.0e-5 * norm_a.max(norm_c)
                || (a * c + b * d).abs() > 1.0e-5 * norm_a
                || (width == 0.0 && scale != 1.0)
            {
                return None;
            }
            width *= scale;
        }
        // StartCap / EndCap: LineCapType Flat/Square/
        // Round/Triangle (0..3) and SquareAnchor (0x11,
        // stored as Square — same centre and size).
        let cap = |value: Option<u32>| match value {
            None | Some(0) => Some(0),
            Some(1) | Some(0x11) => Some(1),
            Some(v @ (2 | 3)) => Some(v),
            _ => None,
        };
        let start_cap = cap(dword(data, &mut off, flags & 0x02 != 0)?)?;
        let end_cap = cap(dword(data, &mut off, flags & 0x04 != 0)?)?;
        // Join: LineJoinType Miter/Bevel/Round/
        // MiterClipped (0..3), default Miter.
        let join = dword(data, &mut off, flags & 0x08 != 0)?.unwrap_or(0);
        if join > 3 {
            return None;
        }
        // MiterLimit: maximum miter length to line width
        // ratio, default 10.
        let miter_limit = if flags & 0x10 != 0 {
            let limit = emf_plus_f32(data, off)?;
            off += 4;
            if !(0.0 < limit && limit <= 1.0e6) {
                return None;
            }
            limit
        } else {
            10.0
        };
        // LineStyle: Solid/Dash/Dot/DashDot/DashDotDot/Custom.
        let style = dword(data, &mut off, flags & 0x20 != 0)?;
        if style.is_some_and(|v| v > 5) {
            return None;
        }
        // DashedLineCapType: Flat/Round/Triangle (0/2/3).
        let dash_cap = match dword(data, &mut off, flags & 0x40 != 0)? {
            None | Some(0) => 0,
            Some(v @ (2 | 3)) => v,
            _ => return None,
        };
        // DashOffset: distance from the start of the line
        // to the start of the first space, in pen-width
        // multiples like the dash runs (the unit is not
        // stated in MS-EMFPLUS; DOC-20).
        let dash_offset = if flags & 0x80 != 0 {
            let offset = emf_plus_f32(data, off)?;
            off += 4;
            if offset.abs() > 1.0e6 {
                return None;
            }
            offset
        } else {
            0.0
        };
        let custom = if flags & 0x100 != 0 {
            // EmfPlusDashedLineData: count, then that many
            // dash/space lengths in pen-width multiples.
            let count = rd_u32(data, off)? as usize;
            off += 4;
            if !(2..=1024).contains(&count) || count % 2 != 0 {
                return None;
            }
            let mut pattern = Vec::with_capacity(count);
            for i in 0..count {
                let run = emf_plus_f32(data, off + i * 4)?;
                if !(0.0 < run && run <= 1.0e6) {
                    return None;
                }
                pattern.push(run);
            }
            off += count * 4;
            Some(pattern)
        } else {
            None
        };
        // PenAlignment: Center/Inset/Left/Outset/Right
        // (0..4), default Center.
        let alignment = dword(data, &mut off, flags & 0x200 != 0)?.unwrap_or(0);
        if alignment > 4 {
            return None;
        }
        let compound: Arc<[f64]> = if flags & 0x400 != 0 {
            // EmfPlusCompoundLineData: count, then that many
            // fractions in increasing order within 0..=1.
            if alignment != 0 {
                return None;
            }
            let count = rd_u32(data, off)? as usize;
            off += 4;
            if !(2..=1024).contains(&count) || count % 2 != 0 {
                return None;
            }
            let mut fractions = Vec::with_capacity(count);
            for i in 0..count {
                let fraction = emf_plus_f32(data, off + i * 4)?;
                if !(0.0..=1.0).contains(&fraction)
                    || fractions.last().is_some_and(|last| fraction <= *last)
                {
                    return None;
                }
                fractions.push(fraction);
            }
            off += count * 4;
            Arc::from(fractions)
        } else {
            Arc::default()
        };
        let dash: Arc<[f64]> = match (style, custom) {
            (Some(0..=4), Some(_)) => return None,
            (_, Some(pattern)) => Arc::from(pattern),
            (Some(1), None) => Arc::from(&[2.0, 1.0][..]),
            (Some(2), None) => Arc::from(&[1.0, 1.0][..]),
            (Some(3), None) => Arc::from(&[2.0, 1.0, 1.0, 1.0][..]),
            (Some(4), None) => Arc::from(&[2.0, 1.0, 1.0, 1.0, 1.0, 1.0][..]),
            // Solid, Custom without a pattern (solid in
            // GDI+), or no LineStyle field at all.
            _ => Arc::default(),
        };
        if rd_u32(data, off)? != 0 {
            return None; // embedded brush must be solid
        }
        Some(EmfPlusObject::Pen {
            color: emf_plus_argb(rd_u32(data, off + 4)?),
            width,
            unit,
            dash,
            dash_offset,
            join,
            miter_limit,
            alignment,
            start_cap,
            end_cap,
            dash_cap,
            compound,
        })
    }

    fn object(&mut self, object_type: u32, data: &[u8]) -> Option<EmfPlusObject> {
        // Every graphics object starts with a version dword.
        rd_u32(data, 0)?;
        Some(match object_type {
            // EmfPlusBrush: version, BrushType, BrushData.
            // Solid (0), hatch (1), texture (2),
            // path-gradient (3, Clamp subset) and linear
            // gradient (4) are reproduced, including
            // their optional data.
            1 => match rd_u32(data, 4)? {
                0 => EmfPlusObject::Brush(EmfPlusBrush::Solid(emf_plus_argb(rd_u32(data, 8)?))),
                1 => Self::hatch_brush(data)
                    .map(EmfPlusObject::Brush)
                    .unwrap_or(EmfPlusObject::Unsupported),
                2 => Self::texture_brush(data)
                    .map(EmfPlusObject::Brush)
                    .unwrap_or(EmfPlusObject::Unsupported),
                3 => Self::path_gradient_brush(data)
                    .map(EmfPlusObject::Brush)
                    .unwrap_or(EmfPlusObject::Unsupported),
                4 => Self::linear_gradient_brush(data)
                    .map(EmfPlusObject::Brush)
                    .unwrap_or(EmfPlusObject::Unsupported),
                _ => EmfPlusObject::Unsupported,
            },
            // EmfPlusPen (see pen_object): solid embedded
            // brush, dashed LineStyle / custom dash pattern,
            // other optional data only at GDI+ defaults.
            2 => self.pen_object(data).unwrap_or(EmfPlusObject::Unsupported),
            3 => Self::parse_path(data)?,
            // EmfPlusRegion: version, RegionNodeCount, then
            // RegionNodeCount + 1 preorder region nodes
            // filling the rest of the object data exactly.
            4 => {
                let count = rd_u32(data, 4)? as usize;
                let mut off = 8usize;
                let mut nodes = 0usize;
                let node = Self::region_node(data, &mut off, 0, &mut nodes)?;
                if nodes != count.checked_add(1)? || off != data.len() {
                    return None;
                }
                EmfPlusObject::Region(node)
            }
            // EmfPlusImage: the bitmap (uncompressed or
            // compressed) or metafile subset shared with
            // the texture brush; anything outside it stays
            // unsupported and fails cleanly if drawn.
            5 => match Self::emf_plus_image(data, 0) {
                Some((pixels, width, height)) => EmfPlusObject::Image {
                    pixels,
                    width,
                    height,
                },
                None => EmfPlusObject::Unsupported,
            },
            // EmfPlusImageAttributes: Version, Reserved1,
            // WrapMode, ClampColor, ObjectClamp, Reserved2
            // (24 bytes exactly; the reserved fields are
            // ignored). ObjectClamp RectClamp (0) /
            // BitmapClamp (1) is validated but its
            // distinction is not reproduced (unverified
            // against GDI+, DOC-20).
            8 => EmfPlusObject::ImageAttributes(
                (data.len() == 24)
                    .then(|| {
                        let wrap = rd_u32(data, 8)?;
                        let clamp = emf_plus_argb(rd_u32(data, 12)?);
                        let object_clamp = rd_u32(data, 16)?;
                        (wrap <= 4 && object_clamp <= 1).then_some((wrap, clamp))
                    })
                    .flatten(),
            ),
            _ => EmfPlusObject::Unsupported,
        })
    }

    /// Play one EMR_GDICOMMENT EMF+ payload (the bytes after
    /// the "EMF+" identifier), appending draws in order.
    fn play(&mut self, data: &[u8], draws: &mut Vec<MetafileDraw>) -> Option<()> {
        self.seen = true;
        self.gdi_play = false;
        let mut off = 0usize;
        while off < data.len() {
            let rec = data.get(off..)?;
            if rec.len() < 12 {
                return None;
            }
            let kind = rd_u16(rec, 0)?;
            let flags = rd_u16(rec, 2)?;
            let size = rd_u32(rec, 4)? as usize;
            if size < 12 || size % 4 != 0 || size > rec.len() {
                return None;
            }
            let rec = &rec[..size];
            off += size;
            // EmfPlusObject with the continue bit (0x8000), and
            // every fragment of a continued object, carries a
            // TotalObjectSize dword before DataSize.
            let continued = kind == 0x4008 && (flags & 0x8000 != 0 || self.pending.is_some());
            let (data_size, body) = if continued {
                (rd_u32(rec, 12)? as usize, rec.get(16..)?)
            } else {
                (rd_u32(rec, 8)? as usize, rec.get(12..)?)
            };
            if data_size > body.len() {
                return None;
            }
            let body = &body[..data_size];
            match kind {
                // EmfPlusHeader: version, flags, logical DPI.
                // The dual bit (flags & 1) needs no action:
                // EMF+ content plays either way and the GDI
                // fallback is suppressed unless GetDC asks.
                0x4001 => {
                    let dpi_x = rd_u32(body, 8)?;
                    let dpi_y = rd_u32(body, 12)?;
                    if dpi_x > 0 && dpi_y > 0 && dpi_x <= 10000 && dpi_y <= 10000 {
                        self.dpi = (dpi_x as f64, dpi_y as f64);
                    }
                }
                // EmfPlusEndOfFile / EmfPlusComment: inert.
                0x4002 | 0x4003 => {}
                // EmfPlusGetDC: following GDI records play.
                0x4004 => self.gdi_play = true,
                // EmfPlusObject: flags hold the continue bit,
                // the object type (bits 8..14) and the object
                // id (low byte, 0..63).
                0x4008 => {
                    let id = (flags & 0xFF) as usize;
                    let object_type = ((flags >> 8) & 0x7F) as u32;
                    if id > 63 {
                        return None;
                    }
                    if continued || self.pending.is_some() {
                        let total = rd_u32(rec, 8)? as usize;
                        if total > 1 << 24 {
                            return None;
                        }
                        let entry = self
                            .pending
                            .get_or_insert_with(|| (id, object_type, total, Vec::new()));
                        if entry.0 != id || entry.1 != object_type || entry.2 != total {
                            return None;
                        }
                        entry.3.extend_from_slice(body);
                        if entry.3.len() > total {
                            return None;
                        }
                        if entry.3.len() == total {
                            let (_, _, _, bytes) = self.pending.take()?;
                            let object = self.object(object_type, &bytes)?;
                            self.objects[id] = Some(object);
                        }
                    } else {
                        let object = self.object(object_type, body)?;
                        self.objects[id] = Some(object);
                    }
                }
                // EmfPlusClear: fill the whole canvas,
                // ignoring clip/transform/compositing mode.
                // Clear sets every pixel to the ARGB colour;
                // the raster here is opaque, so the RGB is
                // written outright and the alpha is not
                // tracked (a later source-over draw blends
                // against the cleared RGB).
                0x4009 => {
                    let (color, _alpha) = emf_plus_argb(rd_u32(body, 0)?);
                    let (cx, cy, cw, ch) = self.canvas;
                    let mut draw = self.shape(
                        MetafileGeom::Rect(cx, cy, cx + cw, cy + ch),
                        Some(MetafileBrush::Solid { color, alpha: 255 }),
                        None,
                    );
                    if let MetafileDraw::Shape(shape) = &mut draw {
                        shape.clip = None;
                    }
                    draws.push(draw);
                }
                // EmfPlusFillRects: BrushId, Count, RectData.
                0x400A => {
                    let count = rd_u32(body, 4)? as usize;
                    let m = self.xform()?;
                    let brush = self.brush(flags, rd_u32(body, 0)?, m)?;
                    for rect in Self::rects(flags, body.get(8..)?, count)? {
                        draws.push(self.shape(
                            Self::rect_geom(m, rect, false)?,
                            Some(brush.clone()),
                            None,
                        ));
                    }
                }
                // EmfPlusDrawRects: Count, RectData; pen in flags.
                0x400B => {
                    let count = rd_u32(body, 0)? as usize;
                    let m = self.xform()?;
                    let pen = self.pen(flags, m)?;
                    for rect in Self::rects(flags, body.get(4..)?, count)? {
                        draws.push(self.shape(
                            Self::rect_geom(m, rect, false)?,
                            None,
                            Some(pen.clone()),
                        ));
                    }
                }
                // EmfPlusFillPolygon: BrushId, Count, PointData.
                // Flags are S/C/P only; unlike FillClosedCurve
                // there is no winding flag, the fill is always
                // alternate, and the reserved bits must be
                // ignored.
                0x400C => {
                    let count = rd_u32(body, 4)? as usize;
                    if count < 3 {
                        return None;
                    }
                    let m = self.xform()?;
                    let brush = self.brush(flags, rd_u32(body, 0)?, m)?;
                    let poly = Self::points(flags, body.get(8..)?, count, 0xFFFF)?
                        .into_iter()
                        .map(|(x, y)| Self::point(m, x, y))
                        .collect::<Option<Vec<_>>>()?;
                    draws.push(self.shape(MetafileGeom::Polygons(vec![poly]), Some(brush), None));
                }
                // EmfPlusDrawLines: Count, PointData; pen in flags.
                0x400D => {
                    let count = rd_u32(body, 0)? as usize;
                    if count < 2 {
                        return None;
                    }
                    let m = self.xform()?;
                    let pen = self.pen(flags, m)?;
                    let line = Self::points(flags, body.get(4..)?, count, 0x48FF)?
                        .into_iter()
                        .map(|(x, y)| Self::point(m, x, y))
                        .collect::<Option<Vec<_>>>()?;
                    draws.push(self.shape(MetafileGeom::Lines(vec![line]), None, Some(pen)));
                }
                // EmfPlusFillEllipse / EmfPlusDrawEllipse: one
                // rect (BrushId first for the fill).
                0x400E | 0x400F => {
                    let m = self.xform()?;
                    if kind == 0x400E {
                        let brush = self.brush(flags, rd_u32(body, 0)?, m)?;
                        let rect = Self::rects(flags, body.get(4..)?, 1)?[0];
                        draws.push(self.shape(Self::rect_geom(m, rect, true)?, Some(brush), None));
                    } else {
                        let pen = self.pen(flags, m)?;
                        let rect = Self::rects(flags, body, 1)?[0];
                        draws.push(self.shape(Self::rect_geom(m, rect, true)?, None, Some(pen)));
                    }
                }
                // EmfPlusFillPie: BrushId, StartAngle,
                // SweepAngle, RectData (S inline brush, C
                // compressed rect). EmfPlusDrawPie /
                // EmfPlusDrawArc: StartAngle, SweepAngle,
                // RectData, pen in the low flag byte. The
                // DataSize is fixed per form; anything else
                // is malformed.
                0x4010..=0x4012 => {
                    let m = self.xform()?;
                    let rect_size = if flags & 0x4000 != 0 { 8 } else { 16 };
                    if kind == 0x4010 {
                        if flags & !0xC000 != 0 || body.len() != 12 + rect_size {
                            return None;
                        }
                        let brush = self.brush(flags, rd_u32(body, 0)?, m)?;
                        let rect = Self::rects(flags, body.get(12..)?, 1)?[0];
                        let geom = Self::arc_geom(
                            m,
                            rect,
                            emf_plus_f32(body, 4)?,
                            emf_plus_f32(body, 8)?,
                            MetafileArcKind::Pie,
                        )?;
                        draws.push(self.shape(geom, Some(brush), None));
                    } else {
                        if flags & !0x40FF != 0 || body.len() != 8 + rect_size {
                            return None;
                        }
                        let pen = self.pen(flags, m)?;
                        let rect = Self::rects(flags, body.get(8..)?, 1)?[0];
                        let geom = Self::arc_geom(
                            m,
                            rect,
                            emf_plus_f32(body, 0)?,
                            emf_plus_f32(body, 4)?,
                            if kind == 0x4011 {
                                MetafileArcKind::Pie
                            } else {
                                MetafileArcKind::Arc
                            },
                        )?;
                        draws.push(self.shape(geom, None, Some(pen)));
                    }
                }
                // EmfPlusFillRegion: region id in the low flag
                // byte, S flag + BrushId as FillRects. The
                // region predicate clips a canvas-sized fill,
                // intersected with the current clip, so empty
                // and infinite regions need no special casing.
                0x4013 => {
                    if flags & !0x80FF != 0 || body.len() != 4 {
                        return None;
                    }
                    let m = self.xform()?;
                    let brush = self.brush(flags, rd_u32(body, 0)?, m)?;
                    let region = self.region_clip(flags, m)?;
                    let (cx, cy, cw, ch) = self.canvas;
                    let mut draw = self.shape(
                        MetafileGeom::Rect(cx, cy, cx + cw, cy + ch),
                        Some(brush),
                        None,
                    );
                    if let MetafileDraw::Shape(shape) = &mut draw {
                        shape.clip = Some(match shape.clip.take() {
                            Some(current) => MetafileClip::And(Box::new(current), Box::new(region)),
                            None => region,
                        });
                    }
                    draws.push(draw);
                }
                // EmfPlusFillPath: path id in the low flag
                // byte, S flag + BrushId as FillRects. Figures
                // close implicitly; the path's winding flag
                // picks the fill rule.
                0x4014 => {
                    if flags & !0x80FF != 0 {
                        return None;
                    }
                    let m = self.xform()?;
                    let brush = self.brush(flags, rd_u32(body, 0)?, m)?;
                    let (figures, winding) = self.path_figures(flags, m)?;
                    let mut draw = self.shape(MetafileGeom::Path(figures), Some(brush), None);
                    if winding {
                        if let MetafileDraw::Shape(shape) = &mut draw {
                            shape.polyfill = 2; // WINDING
                        }
                    }
                    draws.push(draw);
                }
                // EmfPlusDrawPath: path id in the low flag
                // byte, PenId (object-table index) in the body.
                // Open figures stay open.
                0x4015 => {
                    if flags & !0x00FF != 0 {
                        return None;
                    }
                    let m = self.xform()?;
                    let pen = self.pen_by_id(rd_u32(body, 0)? as usize, m)?;
                    let (figures, _) = self.path_figures(flags, m)?;
                    draws.push(self.shape(MetafileGeom::Path(figures), None, Some(pen)));
                }
                // EmfPlusFillClosedCurve: BrushId, Tension,
                // Count, PointData. Flags: S inline brush,
                // C compressed, F (0x2000) winding fill,
                // P relative points.
                0x4016 => {
                    let tension = emf_plus_f32(body, 4)?;
                    let count = rd_u32(body, 8)? as usize;
                    if count < 3 {
                        return None;
                    }
                    let m = self.xform()?;
                    let brush = self.brush(flags, rd_u32(body, 0)?, m)?;
                    let points = Self::device_points(
                        m,
                        Self::points(flags, body.get(12..)?, count, 0xE800)?,
                    )?;
                    let mut poly = Self::cardinal_line(&points, tension, true, 0, count)?;
                    // The closing segment ends back at the
                    // start; the polygon fill closes itself.
                    if poly.len() > 1 && poly.first() == poly.last() {
                        poly.pop();
                    }
                    let mut draw =
                        self.shape(MetafileGeom::Polygons(vec![poly]), Some(brush), None);
                    if flags & 0x2000 != 0 {
                        if let MetafileDraw::Shape(shape) = &mut draw {
                            shape.polyfill = 2; // WINDING
                        }
                    }
                    draws.push(draw);
                }
                // EmfPlusDrawClosedCurve: Tension, Count,
                // PointData; pen in flags (C/P as DrawLines).
                0x4017 => {
                    let tension = emf_plus_f32(body, 0)?;
                    let count = rd_u32(body, 4)? as usize;
                    if count < 3 {
                        return None;
                    }
                    let m = self.xform()?;
                    let pen = self.pen(flags, m)?;
                    let points = Self::device_points(
                        m,
                        Self::points(flags, body.get(8..)?, count, 0x48FF)?,
                    )?;
                    let line = Self::cardinal_line(&points, tension, true, 0, count)?;
                    draws.push(self.shape(MetafileGeom::Lines(vec![line]), None, Some(pen)));
                }
                // EmfPlusDrawCurve: Tension, Offset,
                // NumSegments, Count, PointData; pen in
                // flags. No relative point form (only C).
                0x4018 => {
                    let tension = emf_plus_f32(body, 0)?;
                    let offset = rd_i32(body, 4)?;
                    let segments = rd_i32(body, 8)?;
                    let count = rd_u32(body, 12)? as usize;
                    if count < 2
                        || offset < 0
                        || segments < 1
                        || offset as usize + segments as usize > count - 1
                    {
                        return None;
                    }
                    let m = self.xform()?;
                    let pen = self.pen(flags, m)?;
                    let points = Self::device_points(
                        m,
                        Self::points(flags, body.get(16..)?, count, 0x40FF)?,
                    )?;
                    let line = Self::cardinal_line(
                        &points,
                        tension,
                        false,
                        offset as usize,
                        segments as usize,
                    )?;
                    draws.push(self.shape(MetafileGeom::Lines(vec![line]), None, Some(pen)));
                }
                // EmfPlusDrawBeziers: Count, PointData; pen
                // in flags. Count is 3n+1 (start, then
                // control/control/end per segment).
                0x4019 => {
                    let count = rd_u32(body, 0)? as usize;
                    if count < 4 || (count - 1) % 3 != 0 {
                        return None;
                    }
                    let m = self.xform()?;
                    let pen = self.pen(flags, m)?;
                    let points = Self::device_points(
                        m,
                        Self::points(flags, body.get(4..)?, count, 0x48FF)?,
                    )?;
                    let segments: Vec<[(f64, f64); 4]> = (0..count - 1)
                        .step_by(3)
                        .map(|i| [points[i], points[i + 1], points[i + 2], points[i + 3]])
                        .collect();
                    let line = Self::bezier_line(&segments)?;
                    draws.push(self.shape(MetafileGeom::Lines(vec![line]), None, Some(pen)));
                }
                // EmfPlusDrawImage / EmfPlusDrawImagePoints:
                // an uncompressed-bitmap image object scaled
                // from SrcRect into the destination rect or
                // parallelogram (see draw_image).
                0x401A | 0x401B => {
                    draws.push(self.draw_image(kind, flags, body)?);
                }
                // EmfPlusSetRenderingOrigin: X, Y (signed)
                // anchor hatch patterns in device space.
                0x401D => {
                    if body.len() != 8 {
                        return None;
                    }
                    self.graphics_mut().origin = (
                        rd_u32(body, 0)? as i32 as i64,
                        rd_u32(body, 4)? as i32 as i64,
                    );
                }
                // Property records: anti-alias, text
                // hint/contrast, pixel offset and
                // compositing quality are accepted (see the
                // subset note); compositing mode must be
                // SourceOver (0) or SourceCopy (1) and is
                // tracked, as it decides whether an alpha
                // solid colour blends or overwrites, and
                // interpolation mode is tracked, as
                // DrawImage sampling is nearest only.
                0x401E..=0x4024 => {
                    if kind == 0x4023 {
                        if flags & 0xFF > 1 {
                            return None;
                        }
                        self.graphics_mut().compositing_copy = flags & 0xFF == 1;
                    }
                    // EmfPlusSetInterpolationMode: tracked,
                    // as DrawImage sampling is nearest only.
                    if kind == 0x4021 {
                        self.graphics_mut().interpolation = Some(flags as u32 & 0xFF);
                    }
                }
                // EmfPlusSave / EmfPlusRestore: the stack id is
                // the low flag byte. Save and container blocks
                // share the stack, so restoring either discards
                // every block pushed after it.
                0x4025 => {
                    let id = flags & 0xFF;
                    if self.saved.len() >= 1024 {
                        return None;
                    }
                    self.saved
                        .retain(|saved| !matches!(saved, EmfPlusSaved::Save(saved_id, _) if *saved_id == id));
                    self.saved.push(EmfPlusSaved::Save(id, self.levels.clone()));
                }
                0x4026 => {
                    let id = flags & 0xFF;
                    let pos = self.saved.iter().position(
                        |saved| matches!(saved, EmfPlusSaved::Save(saved_id, _) if *saved_id == id),
                    )?;
                    if let EmfPlusSaved::Save(_, levels) = &self.saved[pos] {
                        self.levels = levels.clone();
                    }
                    self.saved.truncate(pos);
                }
                // EmfPlusBeginContainer: DestRect, SrcRect,
                // StackIndex; the PageUnit is the low flag
                // byte. The new level's world transform maps
                // SrcRect onto DestRect (drawing in SrcRect
                // coordinates lands in DestRect), in that page
                // unit; its clip starts unbounded, still
                // intersected with the outer clip.
                0x4027 => {
                    if flags >> 8 != 0 || body.len() != 36 {
                        return None;
                    }
                    let unit = flags as u32 & 0xFF;
                    if emf_plus_unit_scale(unit, self.dpi.0).is_none() {
                        return None;
                    }
                    let dest = (
                        emf_plus_f32(body, 0)?,
                        emf_plus_f32(body, 4)?,
                        emf_plus_f32(body, 8)?,
                        emf_plus_f32(body, 12)?,
                    );
                    let src = (
                        emf_plus_f32(body, 16)?,
                        emf_plus_f32(body, 20)?,
                        emf_plus_f32(body, 24)?,
                        emf_plus_f32(body, 28)?,
                    );
                    if src.2 == 0.0 || src.3 == 0.0 || dest.2 == 0.0 || dest.3 == 0.0 {
                        return None;
                    }
                    let (sx, sy) = (dest.2 / src.2, dest.3 / src.3);
                    let level = EmfPlusGraphics {
                        world: [sx, 0.0, 0.0, sy, dest.0 - src.0 * sx, dest.1 - src.1 * sy],
                        page_unit: unit,
                        page_scale: 1.0,
                        clip: None,
                        origin: (0, 0),
                        // A container inherits the
                        // compositing mode.
                        compositing_copy: self.graphics().compositing_copy,
                        interpolation: self.graphics().interpolation,
                    };
                    self.begin_container(rd_u32(body, 32)?, level)?;
                }
                // EmfPlusBeginContainerNoParams: StackIndex
                // only; flags must be ignored. The new level
                // starts at the identity world transform in
                // pixel units, so the outer transform and page
                // unit still apply to its coordinates.
                0x4028 => {
                    if body.len() != 4 {
                        return None;
                    }
                    let level = EmfPlusGraphics {
                        compositing_copy: self.graphics().compositing_copy,
                        interpolation: self.graphics().interpolation,
                        ..EmfPlusGraphics::default()
                    };
                    self.begin_container(rd_u32(body, 0)?, level)?;
                }
                // EmfPlusEndContainer: StackIndex of the
                // container to close; flags must be ignored.
                // Restores the levels from before it opened
                // and discards blocks pushed inside it.
                0x4029 => {
                    if body.len() != 4 {
                        return None;
                    }
                    let id = rd_u32(body, 0)?;
                    let pos = self.saved.iter().position(
                        |saved| matches!(saved, EmfPlusSaved::Container(saved_id, _) if *saved_id == id),
                    )?;
                    if let EmfPlusSaved::Container(_, levels) = &self.saved[pos] {
                        self.levels = levels.clone();
                    }
                    self.saved.truncate(pos);
                }
                // World transform records. The A flag (0x2000)
                // post-multiplies; without it the new transform
                // is pre-multiplied (applied to points first).
                0x402A => {
                    let mut m = [0.0; 6];
                    for (i, slot) in m.iter_mut().enumerate() {
                        *slot = emf_plus_f32(body, i * 4)?;
                    }
                    self.graphics_mut().world = m;
                }
                0x402B => self.graphics_mut().world = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                0x402C..=0x402F => {
                    let m = match kind {
                        0x402C => {
                            let mut m = [0.0; 6];
                            for (i, slot) in m.iter_mut().enumerate() {
                                *slot = emf_plus_f32(body, i * 4)?;
                            }
                            m
                        }
                        0x402D => [
                            1.0,
                            0.0,
                            0.0,
                            1.0,
                            emf_plus_f32(body, 0)?,
                            emf_plus_f32(body, 4)?,
                        ],
                        0x402E => [
                            emf_plus_f32(body, 0)?,
                            0.0,
                            0.0,
                            emf_plus_f32(body, 4)?,
                            0.0,
                            0.0,
                        ],
                        _ => {
                            let angle = emf_plus_f32(body, 0)?.to_radians();
                            let (sin, cos) = angle.sin_cos();
                            [cos, sin, -sin, cos, 0.0, 0.0]
                        }
                    };
                    let compose = |outer: [f64; 6], inner: [f64; 6]| {
                        [
                            outer[0] * inner[0] + outer[2] * inner[1],
                            outer[1] * inner[0] + outer[3] * inner[1],
                            outer[0] * inner[2] + outer[2] * inner[3],
                            outer[1] * inner[2] + outer[3] * inner[3],
                            outer[0] * inner[4] + outer[2] * inner[5] + outer[4],
                            outer[1] * inner[4] + outer[3] * inner[5] + outer[5],
                        ]
                    };
                    let world = self.graphics().world;
                    self.graphics_mut().world = if flags & 0x2000 != 0 {
                        compose(m, world)
                    } else {
                        compose(world, m)
                    };
                }
                // EmfPlusSetPageTransform: unit in the low flag
                // byte, page scale in the body.
                0x4030 => {
                    let unit = flags as u32 & 0xFF;
                    let scale = emf_plus_f32(body, 0)?;
                    if emf_plus_unit_scale(unit, self.dpi.0).is_none()
                        || scale <= 0.0
                        || scale > 1.0e6
                    {
                        return None;
                    }
                    self.graphics_mut().page_unit = unit;
                    self.graphics_mut().page_scale = scale;
                }
                // EmfPlusResetClip.
                0x4031 => self.graphics_mut().clip = None,
                // EmfPlusSetClipRect: combine mode in flag bits
                // 8..11, then an EmfPlusRectF.
                0x4032 => {
                    let mode = (flags >> 8) & 0xF;
                    let rect = (
                        emf_plus_f32(body, 0)?,
                        emf_plus_f32(body, 4)?,
                        emf_plus_f32(body, 8)?,
                        emf_plus_f32(body, 12)?,
                    );
                    let m = self.xform()?;
                    let clip = match Self::rect_geom(m, rect, false)? {
                        MetafileGeom::Rect(l, t, r, b) => MetafileClip::Rects(vec![(l, t, r, b)]),
                        MetafileGeom::Polygons(polys) => MetafileClip::Polys(polys),
                        _ => return None,
                    };
                    self.combine_clip(mode, clip)?;
                }
                // EmfPlusSetClipPath: combine mode in flag bits
                // 8..11, path object id in the low byte, no
                // body. The clip is the path's filled area
                // (figures implicitly closed, the path's
                // alternate/winding rule) under the current
                // transform.
                0x4033 => {
                    let mode = (flags >> 8) & 0xF;
                    let m = self.xform()?;
                    let (figures, winding) = self.path_figures(flags, m)?;
                    let polys: Vec<Vec<(i64, i64)>> =
                        figures.into_iter().map(|figure| figure.points).collect();
                    // Clip membership is evaluated per pixel;
                    // cap the total figure points like the
                    // other hostile-record limits.
                    if polys.iter().map(|poly| poly.len()).sum::<usize>() > 0x10000 {
                        return None;
                    }
                    self.combine_clip(mode, MetafileClip::Path { polys, winding })?;
                }
                // EmfPlusSetClipRegion: combine mode in flag
                // bits 8..11, region object id in the low byte,
                // no body. The region predicate under the
                // current transform combines with the current
                // clip like SetClipPath's filled area.
                0x4034 => {
                    if !body.is_empty() {
                        return None;
                    }
                    let mode = (flags >> 8) & 0xF;
                    let m = self.xform()?;
                    let region = self.region_clip(flags, m)?;
                    self.combine_clip(mode, region)?;
                }
                // EmfPlusOffsetClip: dx, dy in world units.
                0x4035 => {
                    let m = self.xform()?;
                    let (dx, dy) = (emf_plus_f32(body, 0)?, emf_plus_f32(body, 4)?);
                    let ox = (m[0] * dx + m[2] * dy).round() as i64;
                    let oy = (m[1] * dx + m[3] * dy).round() as i64;
                    fn offset(clip: &mut MetafileClip, ox: i64, oy: i64) {
                        match clip {
                            MetafileClip::Rects(rects) => {
                                for rect in rects {
                                    rect.0 += ox;
                                    rect.1 += oy;
                                    rect.2 += ox;
                                    rect.3 += oy;
                                }
                            }
                            MetafileClip::Polys(polys) | MetafileClip::Path { polys, .. } => {
                                for poly in polys {
                                    for point in poly {
                                        point.0 += ox;
                                        point.1 += oy;
                                    }
                                }
                            }
                            MetafileClip::And(a, b) | MetafileClip::Or(a, b) => {
                                offset(a, ox, oy);
                                offset(b, ox, oy);
                            }
                            MetafileClip::Not(a) => offset(a, ox, oy),
                        }
                    }
                    if let Some(clip) = &mut self.graphics_mut().clip {
                        offset(clip, ox, oy);
                    }
                }
                // Everything else draws or states in ways this
                // subset does not reproduce.
                _ => return None,
            }
        }
        Some(())
    }
}

fn decode_emf_to_rgb24(encoded: &[u8]) -> Option<Rgb24Image> {
    if encoded.len() < 88 || rd_u32(encoded, 0)? != 1 {
        return None;
    }
    // ENHMETAHEADER signature " EMF" at offset 40.
    if rd_u32(encoded, 40)? != 0x464D_4520 {
        return None;
    }
    let header_size = rd_u32(encoded, 4)? as usize;
    if header_size < 88 || header_size > encoded.len() {
        return None;
    }
    let bounds = (
        rd_i32(encoded, 8)? as i64,
        rd_i32(encoded, 12)? as i64,
        rd_i32(encoded, 16)? as i64,
        rd_i32(encoded, 20)? as i64,
    );
    let canvas = (
        bounds.0,
        bounds.1,
        bounds.2 - bounds.0 + 1,
        bounds.3 - bounds.1 + 1,
    );
    let mut state = MetafileState::default();
    if canvas.2 > 0 && canvas.3 > 0 {
        state.clip_bound = Some((canvas.0, canvas.1, canvas.0 + canvas.2, canvas.1 + canvas.3));
    }
    let mut draws: Vec<MetafileDraw> = Vec::new();
    let mut emf_plus = EmfPlusState::new(canvas);
    let mut off = header_size;
    while off + 8 <= encoded.len() {
        let kind = rd_u32(encoded, off)?;
        let size = rd_u32(encoded, off + 4)? as usize;
        if size < 8 || off.checked_add(size).is_none_or(|end| end > encoded.len()) {
            break; // truncated tail: keep blits already collected
        }
        let rec = &encoded[off..off + size];
        off += size;
        // Once EMF+ content has been seen, GDI records are
        // the dual-mode fallback rendering of the same
        // content and are not played, except the ones after
        // an EmfPlusGetDC record (MS-EMFPLUS metafile
        // structure). Comment and EOF records always pass.
        if emf_plus.seen && !emf_plus.gdi_play && !matches!(kind, 14 | 70) {
            continue;
        }
        // Inside BeginPath..EndPath only path-construction and
        // state records may appear; a drawing/clipping record
        // there is malformed (GDI would not have recorded it).
        if state.path_open()
            && matches!(
                kind,
                15 | 26
                    | 28
                    | 29
                    | 30
                    | 53
                    | 59
                    | 62
                    | 63
                    | 64
                    | 65
                    | 66
                    | 67
                    | 71
                    | 72
                    | 73
                    | 74
                    | 75
                    | 76
                    | 77
                    | 78
                    | 79
                    | 80
                    | 81
                    | 114
                    | 116
            )
        {
            return None;
        }
        match kind {
            // EMR_EOF
            14 => break,
            // State records that cannot draw on their own:
            // SETMAPPERFLAGS, SETTEXTALIGN,
            // SETCOLORADJUSTMENT, REALIZEPALETTE, SETICMMODE,
            // SETCOLORSPACE, DELETECOLORSPACE, PIXELFORMAT,
            // FORCEUFIMAPPING, SETICMPROFILEA/W, SETLINKEDUFIS,
            // SETTEXTJUSTIFICATION, COLORMATCHTOTARGETW. (Font
            // mapping state only matters for text, which fails
            // below when it has characters.)
            16 | 22 | 23 | 52 | 98 | 100 | 101 | 104 | 109 | 112 | 113 | 119 | 120 => {}
            // EMR_SETSTRETCHBLTMODE: iMode. An out-of-range
            // mode is a failed SetStretchBltMode call and
            // leaves the mode unchanged.
            21 => {
                let mode = rd_u32(rec, 8)?;
                if (1..=4).contains(&mode) {
                    state.dc.stretch_mode = mode;
                }
            }
            // EMR_SETMITERLIMIT: eMiterLimit (FLOAT). Below
            // 1.0 SetMiterLimit fails and the limit is kept.
            58 => {
                let limit = f32::from_le_bytes(rec.get(8..12)?.try_into().ok()?) as f64;
                if limit.is_finite() && limit >= 1.0 {
                    state.dc.miter_limit = limit;
                }
            }
            // EMR_CREATEPALETTE: ihPal, then a LOGPALETTE.
            49 => {
                let palette = parse_log_palette(rec.get(12..)?)?;
                state.set(
                    rd_u32(rec, 8)? as usize,
                    MetafileObject::Palette(Arc::new(palette)),
                )?;
            }
            // EMR_SELECTPALETTE: ihPal (stock flag selects the
            // default palette).
            48 => {
                let index = rd_u32(rec, 8)?;
                if index & 0x8000_0000 != 0 {
                    if index & 0x7FFF_FFFF != 15 {
                        return None;
                    }
                    state.dc.palette = None;
                } else {
                    state.select_palette(index as usize)?;
                }
            }
            // EMR_SETPALETTEENTRIES: ihPal, iStart, cEntries,
            // then PALETTEENTRY quads.
            50 => {
                let count = rd_u32(rec, 16)? as usize;
                let entries = parse_palette_entries(rec.get(20..)?, count)?;
                state.set_palette_entries(
                    Some(rd_u32(rec, 8)? as usize),
                    rd_u32(rec, 12)? as usize,
                    entries,
                    false,
                )?;
            }
            // EMR_RESIZEPALETTE: ihPal, cEntries.
            51 => {
                state.resize_palette(Some(rd_u32(rec, 8)? as usize), rd_u32(rec, 12)? as usize)?;
            }
            // Object creation that cannot affect the reproduced
            // records: EXTCREATEFONTINDIRECTW,
            // CREATECOLORSPACE, CREATECOLORSPACEW.
            82 | 99 | 121 => {
                state.set(rd_u32(rec, 8)? as usize, MetafileObject::Other)?;
            }
            // EMR_CREATEMONOBRUSH / EMR_CREATEDIBPATTERNBRUSHPT:
            // pattern brushes tiling from the brush origin.
            93 | 94 => {
                state.set(
                    rd_u32(rec, 8)? as usize,
                    MetafileObject::Brush(emf_pattern_brush(
                        rec,
                        kind == 93,
                        state.dc.palette.as_deref(),
                    )),
                )?;
            }
            // EMR_CREATEPEN: ihPen, style, width point, colour.
            38 => {
                state.set(
                    rd_u32(rec, 8)? as usize,
                    MetafileObject::Pen(metafile_pen(
                        rd_u32(rec, 12)?,
                        rd_i32(rec, 16)? as i64,
                        rd_u32(rec, 24)?,
                        false,
                        false, // CreatePen width is logical
                        &[],
                        state.dc.palette.as_deref(),
                    )),
                )?;
            }
            // EMR_EXTCREATEPEN: ihPen, off/cb Bmi, off/cb Bits,
            // then EXTLOGPEN style, width, brush style, colour,
            // hatch, style-entry count, style entries. Only a
            // solid brush style is reproduced; a hatched/pattern
            // pen brush stays unsupported. PS_USERSTYLE entries
            // are read from the record (a count running past it
            // is malformed).
            95 => {
                let style = rd_u32(rec, 28)?;
                let brush_style = rd_u32(rec, 36)?;
                let count = rd_u32(rec, 48)? as usize;
                let mut entries = Vec::new();
                let mut malformed = false;
                for i in 0..count.min(17) {
                    match rd_u32(rec, 52 + i * 4) {
                        Some(entry) => entries.push(entry),
                        None => malformed = true,
                    }
                }
                let pen = if brush_style == 0 && !malformed {
                    metafile_pen(
                        style,
                        rd_i32(rec, 32)? as i64,
                        rd_u32(rec, 40)?,
                        style & 0x1_0000 != 0, // PS_GEOMETRIC
                        style & 0x1_0000 == 0, // PS_COSMETIC: device width
                        &entries,
                        state.dc.palette.as_deref(),
                    )
                } else {
                    MetafilePen::Unsupported
                };
                state.set(rd_u32(rec, 8)? as usize, MetafileObject::Pen(pen))?;
            }
            // EMR_CREATEBRUSHINDIRECT: ihBrush, style, colour, hatch.
            39 => {
                state.set(
                    rd_u32(rec, 8)? as usize,
                    MetafileObject::Brush(metafile_brush(
                        rd_u32(rec, 12)?,
                        rd_u32(rec, 16)?,
                        rd_u32(rec, 20)?,
                        state.dc.palette.as_deref(),
                    )),
                )?;
            }
            // EMR_SELECTOBJECT (stock objects carry 0x80000000).
            37 => {
                let index = rd_u32(rec, 8)?;
                if index & 0x8000_0000 != 0 {
                    state.select_stock(index & 0x7FFF_FFFF)?;
                } else {
                    // EMF has no region objects to convert.
                    state.select(index as usize, Some(MetafileXform::IDENTITY))?;
                }
            }
            // EMR_DELETEOBJECT
            40 => state.delete(rd_u32(rec, 8)? as usize),
            // EMR_SAVEDC / EMR_RESTOREDC
            33 => state.save_dc(),
            34 => state.restore_dc(rd_i32(rec, 8)? as i64)?,
            // EMR_SETARCDIRECTION
            57 => state.dc.arc_direction = rd_u32(rec, 8)?,
            // EMR_SETBKMODE / SETPOLYFILLMODE / SETROP2 /
            // SETTEXTCOLOR / SETBKCOLOR / SETBRUSHORGEX
            18 => state.dc.bk_mode = rd_u32(rec, 8)?,
            19 => state.dc.polyfill = rd_u32(rec, 8)?,
            20 => state.dc.rop2 = rd_u32(rec, 8)?,
            24 => {
                if let Some(color) = metafile_color(rd_u32(rec, 8)?, state.dc.palette.as_deref()) {
                    state.dc.text_color = color;
                }
            }
            25 => {
                if let Some(color) = metafile_color(rd_u32(rec, 8)?, state.dc.palette.as_deref()) {
                    state.dc.bk_color = color;
                }
            }
            13 => {
                state.dc.brush_org = (rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64);
            }

            // EMR_OFFSETCLIPRGN (device-unit offset) /
            // EMR_EXCLUDECLIPRECT / EMR_INTERSECTCLIPRECT: clip
            // rects are logical and convert with the current
            // mapping, then stay in device coordinates (later
            // mapping changes do not move them, as in GDI).
            26 => {
                state.clip_offset(rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64);
            }
            29 | 30 => {
                let xform = state.dc.mapping.xform()?;
                let rect = xform.rect_clip((
                    rd_i32(rec, 8)? as i64,
                    rd_i32(rec, 12)? as i64,
                    rd_i32(rec, 16)? as i64,
                    rd_i32(rec, 20)? as i64,
                ))?;
                if kind == 29 {
                    state.clip_exclude(rect)?;
                } else {
                    state.clip_intersect(rect)?;
                }
            }
            // EMR_EXTSELECTCLIPRGN: cbRgnData, iMode, then
            // RGNDATA (32-byte header + RECT list). Empty data
            // with RGN_COPY removes the clip region.
            75 => {
                let cb = rd_u32(rec, 8)? as usize;
                let mode = rd_u32(rec, 12)?;
                if cb == 0 {
                    if mode != 5 {
                        return None;
                    }
                    state.dc.clip = None;
                } else {
                    let data = rec.get(16..16usize.checked_add(cb)?)?;
                    let xform = state.dc.mapping.xform()?;
                    let region = emf_rgn_data(data, xform)?;
                    state.clip_combine(mode, region)?;
                }
            }
            // EMR_FILLRGN (71) / EMR_FRAMERGN (72) /
            // EMR_INVERTRGN (73) / EMR_PAINTRGN (74): rclBounds,
            // cbRgnData, then ihBrush (fill/frame only), szlStroke
            // (frame only), and the RGNDATA rect list. Fill/frame
            // use the named brush (handle-table or stock), paint
            // the DC brush, invert XORs.
            71 | 72 | 73 | 74 => {
                let cb = rd_u32(rec, 24)? as usize;
                let (brush, data_off, op): (_, usize, _) = match kind {
                    71 => (
                        Some(emf_brush(&state, rd_u32(rec, 28)?)?),
                        32,
                        MetafileRegionOp::Fill,
                    ),
                    72 => {
                        let (fw, fh) = (rd_i32(rec, 32)? as i64, rd_i32(rec, 36)? as i64);
                        if fw < 0 || fh < 0 {
                            return None;
                        }
                        (
                            Some(emf_brush(&state, rd_u32(rec, 28)?)?),
                            40,
                            MetafileRegionOp::Frame((fw, 0), (0, fh)),
                        )
                    }
                    73 => (None, 28, MetafileRegionOp::Invert),
                    _ => (None, 28, MetafileRegionOp::Fill),
                };
                let xform = state.dc.mapping.xform()?;
                let op = match op {
                    MetafileRegionOp::Frame(vx, vy) => {
                        MetafileRegionOp::Frame(xform.vector(vx)?, xform.vector(vy)?)
                    }
                    other => other,
                };
                let rects = if cb == 0 {
                    MetafileClip::Rects(Vec::new())
                } else {
                    emf_rgn_data(rec.get(data_off..data_off.checked_add(cb)?)?, xform)?
                };
                draws.push(state.region_draw(rects, op, brush, Some(xform))?);
            }
            // EMR_SETMETARGN: fold the clip into the meta region.
            28 => state.set_meta_rgn()?,
            // Path bracket: BEGINPATH (59) discards any previous
            // path and starts recording; ENDPATH (60) completes
            // it; CLOSEFIGURE (61) closes the current figure;
            // FILLPATH (62) / STROKEANDFILLPATH (63) /
            // STROKEPATH (64) draw and discard it;
            // FLATTENPATH (65) is a no-op (curves flatten as
            // recorded); WIDENPATH (66) redefines the path as
            // its stroke area under the selected pen;
            // SELECTCLIPPATH (67) clips by the filled path in
            // the given combine mode and discards it;
            // ABORTPATH (68) discards bracket or path.
            59 => {
                if state.path_open() {
                    return None;
                }
                state.path = Some(MetafilePath {
                    figures: Vec::new(),
                    open: true,
                    current: None,
                    current_start: None,
                    total_points: 0,
                });
            }
            60 => {
                let path = state.path.as_mut().filter(|path| path.open);
                match path {
                    Some(path) => {
                        path.open = false;
                        path.current = None;
                        path.current_start = None;
                    }
                    None => return None,
                }
            }
            61 => {
                if let Some(start) = state.path_close_figure()? {
                    state.dc.cur = start;
                }
            }
            62 | 63 | 64 => {
                let figures = state.take_completed_path()?;
                if !figures.is_empty() {
                    let xform = state.dc.mapping.xform();
                    draws.push(state.path_draw(figures, kind != 64, kind != 62, xform)?);
                }
            }
            65 => {
                if state.path.as_ref().is_none_or(|path| path.open) {
                    return None;
                }
            }
            66 => state.widen_path(state.dc.mapping.xform())?,
            67 => {
                let mode = rd_u32(rec, 8)?;
                if !matches!(state.dc.polyfill, 1 | 2) {
                    return None;
                }
                let figures = state.take_completed_path()?;
                let region = path_fill_rects(&figures, state.dc.polyfill)?;
                state.clip_combine(mode, region)?;
            }
            68 => state.path = None,
            // EMR_MOVETOEX / EMR_LINETO
            27 => {
                let to = (rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64);
                if state.path_open() {
                    let xform = state.dc.mapping.xform()?;
                    state.path_move_to(xform.point(to)?, to)?;
                }
                state.dc.cur = to;
            }
            54 => {
                let to = (rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64);
                let xform = state.dc.mapping.xform()?;
                if state.path_open() {
                    let cur = state.dc.cur;
                    state.path_line_to(xform.point(to)?, xform.point(cur)?, cur)?;
                } else {
                    draws.push(state.lines(vec![vec![state.dc.cur, to]], xform)?);
                }
                state.dc.cur = to;
            }
            // EMR_SETPIXELV: point, colour.
            15 => {
                let color = metafile_color(rd_u32(rec, 16)?, state.dc.palette.as_deref())?;
                let xform = state.dc.mapping.xform()?;
                draws.push(state.shape(
                    MetafileGeom::Pixel(rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64, color),
                    xform,
                )?);
            }
            // EMR_ELLIPSE / EMR_RECTANGLE / EMR_ROUNDRECT
            42 | 43 | 44 => {
                let (l, t, r, b) = (
                    rd_i32(rec, 8)? as i64,
                    rd_i32(rec, 12)? as i64,
                    rd_i32(rec, 16)? as i64,
                    rd_i32(rec, 20)? as i64,
                );
                let xform = state.dc.mapping.xform()?;
                let geom = match kind {
                    42 => MetafileGeom::Ellipse(l, t, r, b),
                    43 => MetafileGeom::Rect(l, t, r, b),
                    _ => MetafileGeom::RoundRect(
                        l,
                        t,
                        r,
                        b,
                        rd_i32(rec, 24)? as i64,
                        rd_i32(rec, 28)? as i64,
                    ),
                };
                if state.path_open() {
                    // Closed figure, flattened in device coords.
                    let points = match geom.transformed(xform)? {
                        MetafileGeom::Ellipse(l, t, r, b) => flatten_ellipse(l, t, r, b),
                        MetafileGeom::Rect(l, t, r, b) => {
                            vec![(l, t), (r, t), (r, b), (l, b)]
                        }
                        MetafileGeom::RoundRect(l, t, r, b, cx, cy) => {
                            flatten_roundrect(l, t, r, b, cx, cy)
                        }
                        // Rotated/sheared: already a sampled
                        // device polygon.
                        MetafileGeom::Polygons(mut polys) => polys.pop().unwrap_or_default(),
                        _ => return None,
                    };
                    state.path_add_figure(points, true)?;
                } else {
                    draws.push(state.shape(geom, xform)?);
                }
            }
            // EMR_ARC / EMR_CHORD / EMR_PIE / EMR_ARCTO: rclBox,
            // ptlStart, ptlEnd (radial points). ArcTo also draws
            // a line from the current position to the arc start
            // and leaves the current position at the arc end;
            // the others do not touch it.
            45 | 46 | 47 | 55 => {
                let arc_kind = match kind {
                    46 => MetafileArcKind::Chord,
                    47 => MetafileArcKind::Pie,
                    _ => MetafileArcKind::Arc,
                };
                let connect = if kind == 55 { Some(state.dc.cur) } else { None };
                let (geom, end_px) = metafile_arc_geom(
                    (
                        rd_i32(rec, 8)? as i64,
                        rd_i32(rec, 12)? as i64,
                        rd_i32(rec, 16)? as i64,
                        rd_i32(rec, 20)? as i64,
                    ),
                    (rd_i32(rec, 24)? as i64, rd_i32(rec, 28)? as i64),
                    (rd_i32(rec, 32)? as i64, rd_i32(rec, 36)? as i64),
                    arc_kind,
                    state.dc.arc_direction,
                    connect,
                )?;
                let xform = state.dc.mapping.xform()?;
                if state.path_open() {
                    let points = match geom.transformed(xform)? {
                        MetafileGeom::Arc(arc) => {
                            let mut points = Vec::new();
                            if let Some(from) = arc.connect {
                                points.push(from);
                            }
                            if arc.kind == MetafileArcKind::Pie {
                                let (cx, cy, _, _) = arc.centre_radii();
                                points.push((cx.round() as i64, cy.round() as i64));
                            }
                            points.extend(flatten_arc(&arc));
                            points
                        }
                        // Rotated/sheared: already sampled
                        // device points (connect/centre
                        // included).
                        MetafileGeom::Polygons(mut polys) => polys.pop().unwrap_or_default(),
                        MetafileGeom::Lines(mut lines) => lines.pop().unwrap_or_default(),
                        _ => return None,
                    };
                    if kind == 55 {
                        // ArcTo continues the current figure.
                        let cur = state.dc.cur;
                        for point in points {
                            state.path_line_to(point, xform.point(cur)?, cur)?;
                        }
                    } else {
                        let closed = arc_kind != MetafileArcKind::Arc;
                        state.path_add_figure(points, closed)?;
                    }
                } else {
                    draws.push(state.shape(geom, xform)?);
                }
                if kind == 55 {
                    state.dc.cur = end_px;
                }
            }
            // EMR_ANGLEARC: ptlCenter, nRadius, eStartAngle,
            // eSweepAngle (degrees, counterclockwise). Like
            // ArcTo, it connects from and updates the current
            // position.
            41 => {
                let (geom, end_px) = metafile_angle_arc_geom(
                    (rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64),
                    rd_u32(rec, 16)?,
                    f32::from_bits(rd_u32(rec, 20)?),
                    f32::from_bits(rd_u32(rec, 24)?),
                    Some(state.dc.cur),
                )?;
                let xform = state.dc.mapping.xform()?;
                if state.path_open() {
                    let points = match geom.transformed(xform)? {
                        MetafileGeom::Arc(arc) => {
                            let mut points = Vec::new();
                            if let Some(from) = arc.connect {
                                points.push(from);
                            }
                            points.extend(flatten_arc(&arc));
                            points
                        }
                        // Rotated/sheared: already sampled
                        // device points (connect included).
                        MetafileGeom::Lines(mut lines) => lines.pop().unwrap_or_default(),
                        _ => return None,
                    };
                    // AngleArc continues the current figure.
                    let cur = state.dc.cur;
                    for point in points {
                        state.path_line_to(point, xform.point(cur)?, cur)?;
                    }
                } else {
                    draws.push(state.shape(geom, xform)?);
                }
                state.dc.cur = end_px;
            }
            // EMR_POLYGON / POLYLINE / POLYLINETO (POINTL) and
            // the 16-bit forms: bounds, count, points. Inside a
            // path bracket they record figures instead of drawing.
            3 | 4 | 6 | 86 | 87 | 89 => {
                let points = emf_points(rec, matches!(kind, 86 | 87 | 89))?;
                let xform = state.dc.mapping.xform()?;
                if state.path_open() {
                    let device: Vec<(i64, i64)> = points
                        .iter()
                        .map(|&p| xform.point(p))
                        .collect::<Option<_>>()?;
                    match kind {
                        3 | 86 => state.path_add_figure(device, true)?,
                        4 | 87 => state.path_add_figure(device, false)?,
                        _ => {
                            let cur = state.dc.cur;
                            for point in device {
                                state.path_line_to(point, xform.point(cur)?, cur)?;
                            }
                            if let Some(&last) = points.last() {
                                state.dc.cur = last;
                            }
                        }
                    }
                } else {
                    match kind {
                        3 | 86 => {
                            draws.push(state.shape(MetafileGeom::Polygons(vec![points]), xform)?)
                        }
                        4 | 87 => draws.push(state.lines(vec![points], xform)?),
                        _ => {
                            // POLYLINETO starts at the current position
                            // and leaves it at the last point.
                            let mut line = vec![state.dc.cur];
                            line.extend_from_slice(&points);
                            if let Some(&last) = points.last() {
                                state.dc.cur = last;
                            }
                            draws.push(state.lines(vec![line], xform)?);
                        }
                    }
                }
            }
            // EMR_POLYPOLYLINE / POLYPOLYGON and 16-bit forms:
            // bounds, group count, total points, per-group
            // counts, then all points.
            7 | 8 | 90 | 91 => {
                let groups = rd_u32(rec, 24)? as usize;
                let total = rd_u32(rec, 28)? as usize;
                let counts_off = 32usize;
                let points_off = counts_off.checked_add(groups.checked_mul(4)?)?;
                let point_size = if matches!(kind, 90 | 91) { 4 } else { 8 };
                if rec.len() < points_off.checked_add(total.checked_mul(point_size)?)? {
                    return None;
                }
                let mut all: Vec<(i64, i64)> = Vec::with_capacity(total);
                for i in 0..total {
                    let o = points_off + i * point_size;
                    all.push(if point_size == 4 {
                        (rd_i16(rec, o)? as i64, rd_i16(rec, o + 2)? as i64)
                    } else {
                        (rd_i32(rec, o)? as i64, rd_i32(rec, o + 4)? as i64)
                    });
                }
                let mut split: Vec<Vec<(i64, i64)>> = Vec::with_capacity(groups);
                let mut at = 0usize;
                for g in 0..groups {
                    let n = rd_u32(rec, counts_off + g * 4)? as usize;
                    if at.checked_add(n).is_none_or(|end| end > total) {
                        return None;
                    }
                    split.push(all[at..at + n].to_vec());
                    at += n;
                }
                let xform = state.dc.mapping.xform()?;
                if state.path_open() {
                    for group in split {
                        let device: Vec<(i64, i64)> = group
                            .into_iter()
                            .map(|p| xform.point(p))
                            .collect::<Option<_>>()?;
                        state.path_add_figure(device, matches!(kind, 8 | 91))?;
                    }
                } else if matches!(kind, 8 | 91) {
                    draws.push(state.shape(MetafileGeom::Polygons(split), xform)?);
                } else {
                    draws.push(state.lines(split, xform)?);
                }
            }
            // EMR_POLYBEZIER (2) / EMR_POLYBEZIERTO (5) and the
            // 16-bit forms (85/88): bounds, count, points in
            // groups of three control/end points. Flattened to
            // line segments; pen-only outside a path bracket,
            // recorded into the current figure inside one.
            2 | 5 | 85 | 88 => {
                let points = emf_points(rec, matches!(kind, 85 | 88))?;
                let xform = state.dc.mapping.xform()?;
                let (start, rest): ((i64, i64), &[(i64, i64)]) = if matches!(kind, 2 | 85) {
                    match points.split_first() {
                        Some((&first, rest)) => (first, rest),
                        None => return None,
                    }
                } else {
                    (state.dc.cur, &points)
                };
                let device_rest: Vec<(i64, i64)> = rest
                    .iter()
                    .map(|&p| xform.point(p))
                    .collect::<Option<_>>()?;
                let line = bezier_chain(xform.point(start)?, &device_rest)?;
                if let Some(&last) = points.last() {
                    if matches!(kind, 5 | 88) {
                        state.dc.cur = last;
                    }
                }
                if state.path_open() {
                    if matches!(kind, 2 | 85) {
                        state.path_move_to(xform.point(start)?, start)?;
                    }
                    let cur = start;
                    for &point in line.iter().skip(1) {
                        state.path_line_to(point, xform.point(cur)?, cur)?;
                    }
                } else {
                    let figure = MetafilePathFigure {
                        points: line,
                        closed: false,
                    };
                    draws.push(state.path_draw(vec![figure], false, true, Some(xform))?);
                }
            }
            // EMR_POLYDRAW (56): bounds, count, points, then one
            // type byte per point (PT_CLOSEFIGURE 1, PT_LINETO 2,
            // PT_BEZIERTO 4, PT_MOVETO 6; close may combine with
            // line/bezier). First point must be PT_MOVETO.
            56 => {
                let points = emf_points(rec, false)?;
                let types_off = 28usize.checked_add(points.len().checked_mul(8)?)?;
                let types = rec.get(types_off..types_off.checked_add(points.len())?)?;
                let xform = state.dc.mapping.xform()?;
                let mut figures: Vec<MetafilePathFigure> = Vec::new();
                let mut i = 0usize;
                while i < points.len() {
                    match types[i] {
                        6 => {
                            // PT_MOVETO starts a figure.
                            figures.push(MetafilePathFigure {
                                points: vec![points[i]],
                                closed: false,
                            });
                            i += 1;
                        }
                        2 | 3 => {
                            // PT_LINETO, optionally closing.
                            let figure = figures.last_mut()?;
                            if figure.closed {
                                return None;
                            }
                            figure.points.push(points[i]);
                            figure.closed = types[i] == 3;
                            i += 1;
                        }
                        4 | 5 => {
                            // PT_BEZIERTO: three points per segment,
                            // only the last may carry PT_CLOSEFIGURE.
                            if i + 2 >= points.len()
                                || types[i] != 4
                                || types[i + 1] != 4
                                || !matches!(types[i + 2], 4 | 5)
                            {
                                return None;
                            }
                            let figure = figures.last_mut()?;
                            if figure.closed {
                                return None;
                            }
                            let from = *figure.points.last()?;
                            let segment =
                                flatten_bezier(from, points[i], points[i + 1], points[i + 2]);
                            figure.points.extend(segment);
                            figure.closed = types[i + 2] == 5;
                            i += 3;
                        }
                        1 => {
                            // PT_CLOSEFIGURE alone.
                            let figure = figures.last_mut()?;
                            if figure.closed {
                                return None;
                            }
                            figure.closed = true;
                            i += 1;
                        }
                        _ => return None,
                    }
                }
                if figures.is_empty() || types.first() != Some(&6) {
                    return None;
                }
                if let Some(last) = figures.last() {
                    state.dc.cur = if last.closed {
                        last.points[0]
                    } else {
                        *last.points.last().unwrap()
                    };
                }
                let figures: Vec<MetafilePathFigure> = figures
                    .into_iter()
                    .map(|figure| {
                        Some(MetafilePathFigure {
                            points: figure
                                .points
                                .into_iter()
                                .map(|p| xform.point(p))
                                .collect::<Option<_>>()?,
                            closed: figure.closed,
                        })
                    })
                    .collect::<Option<_>>()?;
                if state.path_open() {
                    for figure in figures {
                        state.path_add_figure(figure.points, figure.closed)?;
                    }
                } else {
                    draws.push(state.path_draw(figures, false, true, Some(xform))?);
                }
            }
            // EMR_SETWINDOWEXTEX / SETVIEWPORTEXTEX / orgs:
            // (cx, cy)/(x, y). EMR_SCALEWINDOWEXTEX (31) /
            // EMR_SCALEVIEWPORTEXTEX (32): xNum, xDenom, yNum,
            // yDenom ratios multiplying the extent.
            9 => state
                .dc
                .mapping
                .set_window_ext(rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64),
            11 => state
                .dc
                .mapping
                .set_viewport_ext(rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64),
            10 => state.dc.mapping.window_org = (rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64),
            12 => state.dc.mapping.viewport_org = (rd_i32(rec, 8)? as i64, rd_i32(rec, 12)? as i64),
            31 | 32 => state.dc.mapping.scale_ext(
                kind == 31,
                rd_i32(rec, 8)? as i64,
                rd_i32(rec, 12)? as i64,
                rd_i32(rec, 16)? as i64,
                rd_i32(rec, 20)? as i64,
            ),
            // EMR_SETMAPMODE: an out-of-range mode fails in GDI
            // and leaves the mode unchanged.
            17 => {
                let mode = rd_u32(rec, 8)?;
                if (1..=8).contains(&mode) {
                    state.dc.mapping.set_mode(mode);
                }
            }
            // EMR_SETWORLDTRANSFORM / EMR_MODIFYWORLDTRANSFORM
            // (matrix, then the MWT_* mode).
            35 | 36 => {
                let m: [f32; 6] = (0..6)
                    .map(|i| rd_u32(rec, 8 + i * 4).map(f32::from_bits))
                    .collect::<Option<Vec<_>>>()?
                    .try_into()
                    .ok()?;
                if kind == 35 {
                    state.dc.mapping.set_world(m);
                } else {
                    state.dc.mapping.modify_world(m, rd_u32(rec, 32)?);
                }
            }
            // Text records: EXTTEXTOUTA/W, POLYTEXTOUTA/W,
            // SMALLTEXTOUT. Glyphs are not reproduced, so any
            // characters fail the decode (including text into
            // a path bracket); a zero-character record only
            // fills its ETO_OPAQUE rectangle(s) with the bk
            // colour, and inside a path bracket it adds no
            // figure and fills nothing.
            83 | 84 | 96 | 97 | 108 => {
                let rects = emf_empty_text_rects(rec, kind)?;
                if !state.path_open() && !rects.is_empty() {
                    let xform = state.dc.mapping.xform()?;
                    for rect in rects {
                        draws.push(state.opaque_text_rect(rect, xform)?);
                    }
                }
            }
            // EMR_GDICOMMENT: plain/private comments and the
            // EMFSPOOL font-definition form (identifier 0) are
            // inert; an EMF+ payload plays through the EMF+
            // subset (see EmfPlusState); of the public
            // comments (CommentIdentifier 0x43494447) the
            // grouping/unicode ones are skipped,
            // EMR_COMMENT_MULTIFORMATS (0x40000004) plays its
            // embedded-EMF definition into OutputRect (see
            // emf_multiformats_draw), and a well-formed
            // EMR_COMMENT_WINDOWS_METAFILE (0x80000001) is inert
            // (see emf_windows_metafile_comment_valid); a
            // malformed one and an unknown public identifier
            // fail cleanly.
            70 => {
                let data_len = rd_u32(rec, 8)? as usize;
                let data = rec.get(12..12usize.checked_add(data_len)?)?;
                if data.starts_with(b"EMF+") {
                    emf_plus.play(&data[4..], &mut draws)?;
                }
                if rd_u32(data, 0) == Some(0x4349_4447) {
                    match rd_u32(data, 4) {
                        Some(2 | 3 | 0x40 | 0x80) => {}
                        Some(0x4000_0004) => {
                            draws.push(emf_multiformats_draw(data, &state)?);
                        }
                        Some(0x8000_0001) if emf_windows_metafile_comment_valid(data) => {}
                        _ => return None,
                    }
                }
            }
            // EMR_EXTESCAPE: iEscape, cjIn, data. By intent it
            // does not draw, but only the escapes that cannot
            // affect the raster are skipped (see
            // metafile_escape_inert); EMR_DRAWESCAPE (105)
            // and EMR_NAMEDESCAPE (110) pass arbitrary driver
            // data meant to draw and stay unsupported.
            106 => {
                let function = rd_u32(rec, 8)?;
                let data_len = rd_u32(rec, 12)? as usize;
                let data = rec.get(16..16usize.checked_add(data_len)?)?;
                if !metafile_escape_inert(function, data) {
                    return None;
                }
            }
            // EMR_SETLAYOUT: LAYOUT_RTL mirrors drawing.
            115 => {
                if rd_u32(rec, 8)? != 0 {
                    return None;
                }
            }
            // EMR_BITBLT (76) / EMR_STRETCHBLT (77) /
            // EMR_ALPHABLEND (114) / EMR_TRANSPARENTBLT (116):
            // shared layout; BITBLT omits cxSrc/cySrc at the end,
            // and the field at offset 40 is the ROP, the
            // BLENDFUNCTION, or crTransparent respectively.
            76 | 77 | 114 | 116 => {
                if rec.len() < if kind == 76 { 100 } else { 108 } {
                    return None;
                }
                let pal = state.dib_pal(rd_u32(rec, 80)?)?;
                let field40 = rd_u32(rec, 40)?;
                let op = match kind {
                    76 | 77 => {
                        if !metafile_rop_supported(field40) {
                            return None;
                        }
                        MetafileOp::Rop(field40)
                    }
                    114 => {
                        // BLENDFUNCTION bytes: BlendOp (AC_SRC_OVER
                        // = 0), BlendFlags (0), SourceConstantAlpha,
                        // AlphaFormat (0 = constant alpha only,
                        // AC_SRC_ALPHA = 1 = per-pixel alpha too).
                        let b = field40.to_le_bytes();
                        if b[0] != 0 || b[1] != 0 || b[3] > 1 {
                            return None;
                        }
                        if b[3] == 1 {
                            MetafileOp::AlphaPerPixel(b[2])
                        } else {
                            MetafileOp::Alpha(b[2])
                        }
                    }
                    _ => {
                        // crTransparent COLORREF, palette-index
                        // form resolved through the selected
                        // palette.
                        MetafileOp::Transparent(metafile_color(
                            field40,
                            state.dc.palette.as_deref(),
                        )?)
                    }
                };
                // xformSrc must be identity.
                let m: Vec<f32> = (0..6)
                    .map(|i| rd_u32(rec, 52 + i * 4).map(f32::from_bits))
                    .collect::<Option<_>>()?;
                if m != [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] {
                    return None;
                }
                let xform = state.dc.mapping.xform()?;
                let logical_dest = (
                    rd_i32(rec, 24)? as i64,
                    rd_i32(rec, 28)? as i64,
                    rd_i32(rec, 32)? as i64,
                    rd_i32(rec, 36)? as i64,
                );
                let (dest, affine) = xform.blit_dest(logical_dest, true)?;
                let src = if kind == 76 {
                    // BitBlt source size is the logical dest size.
                    (
                        rd_i32(rec, 44)? as i64,
                        rd_i32(rec, 48)? as i64,
                        logical_dest.2,
                        logical_dest.3,
                    )
                } else {
                    (
                        rd_i32(rec, 44)? as i64,
                        rd_i32(rec, 48)? as i64,
                        rd_i32(rec, 100)? as i64,
                        rd_i32(rec, 104)? as i64,
                    )
                };
                // MS-EMF requires positive dest/src sizes for
                // AlphaBlend/TransparentBlt (no mirroring).
                if matches!(kind, 114 | 116)
                    && (logical_dest.2 <= 0 || logical_dest.3 <= 0 || src.2 <= 0 || src.3 <= 0)
                {
                    return None;
                }
                let img = match decode_emf_dib(
                    rec,
                    rd_u32(rec, 84)?,
                    rd_u32(rec, 88)?,
                    rd_u32(rec, 92)?,
                    rd_u32(rec, 96)?,
                    pal,
                ) {
                    Some(img) => img,
                    None if matches!(op, MetafileOp::Rop(rop) if !metafile_rop_needs_source(rop)) => {
                        metafile_dummy_img()
                    }
                    None => return None,
                };
                let alpha = if matches!(op, MetafileOp::AlphaPerPixel(_)) {
                    let plane = decode_emf_dib_alpha(
                        rec,
                        rd_u32(rec, 84)?,
                        rd_u32(rec, 88)?,
                        rd_u32(rec, 92)?,
                        rd_u32(rec, 96)?,
                    )?;
                    if plane.len() != img.width as usize * img.height as usize {
                        return None;
                    }
                    Some(plane)
                } else {
                    None
                };
                let pattern = match op {
                    MetafileOp::Rop(rop) => state.pattern_for(rop, xform)?,
                    _ => state.pattern_for(ROP_SRCCOPY, xform)?,
                };
                draws.push(MetafileDraw::Blit(MetafileBlit {
                    img,
                    src,
                    dest,
                    op,
                    mask: None,
                    alpha,
                    affine,
                    pattern,
                    stretch_mode: state.dc.stretch_mode,
                    clip: state.effective_clip()?,
                }));
            }
            // EMR_MASKBLT (78) / EMR_PLGBLT (79): source DIB plus
            // an optional monochrome mask DIB. MaskBlt applies
            // the ROP4 foreground where the mask bit is 1 and
            // the background where it is 0 (no mask = foreground
            // everywhere); PlgBlt affine-maps the source rect
            // onto the dest parallelogram and mask bit 0 leaves
            // the dest untouched.
            78 | 79 => {
                let fixed = if kind == 78 { 128 } else { 140 };
                if rec.len() < fixed {
                    return None;
                }
                // xformSrc must be identity (offset 52 MaskBlt,
                // 64 PlgBlt).
                let xform_off = if kind == 78 { 52 } else { 64 };
                let m: Vec<f32> = (0..6)
                    .map(|i| rd_u32(rec, xform_off + i * 4).map(f32::from_bits))
                    .collect::<Option<_>>()?;
                if m != [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] {
                    return None;
                }
                let xform = state.dc.mapping.xform()?;
                let (op, src, dest, affine, cover) = if kind == 78 {
                    let rop4 = rd_u32(rec, 40)?;
                    let (fore, back) = ((rop4 >> 16) as u8, (rop4 >> 24) as u8);
                    if !metafile_rop_table_supported(fore) || !metafile_rop_table_supported(back) {
                        return None;
                    }
                    let logical_dest = (
                        rd_i32(rec, 24)? as i64,
                        rd_i32(rec, 28)? as i64,
                        rd_i32(rec, 32)? as i64,
                        rd_i32(rec, 36)? as i64,
                    );
                    let (dest, affine) = xform.blit_dest(logical_dest, true)?;
                    let src = (
                        rd_i32(rec, 44)? as i64,
                        rd_i32(rec, 48)? as i64,
                        logical_dest.2,
                        logical_dest.3,
                    );
                    (
                        MetafileOp::Rop4(rop4),
                        src,
                        dest,
                        affine,
                        (logical_dest.2.abs(), logical_dest.3.abs()),
                    )
                } else {
                    let points = [
                        xform.point((rd_i32(rec, 24)? as i64, rd_i32(rec, 28)? as i64))?,
                        xform.point((rd_i32(rec, 32)? as i64, rd_i32(rec, 36)? as i64))?,
                        xform.point((rd_i32(rec, 40)? as i64, rd_i32(rec, 44)? as i64))?,
                    ];
                    let src = (
                        rd_i32(rec, 48)? as i64,
                        rd_i32(rec, 52)? as i64,
                        rd_i32(rec, 56)? as i64,
                        rd_i32(rec, 60)? as i64,
                    );
                    if src.2 <= 0 || src.3 <= 0 {
                        return None;
                    }
                    // Degenerate parallelogram: GDI fails the
                    // blit, so the decode fails.
                    let (ax, ay) = (points[1].0 - points[0].0, points[1].1 - points[0].1);
                    let (bx, by) = (points[2].0 - points[0].0, points[2].1 - points[0].1);
                    if ax * by - ay * bx == 0 {
                        return None;
                    }
                    let p3 = (points[1].0 + bx, points[1].1 + by);
                    let xs = [points[0].0, points[1].0, points[2].0, p3.0];
                    let ys = [points[0].1, points[1].1, points[2].1, p3.1];
                    let dest = (
                        *xs.iter().min().unwrap(),
                        *ys.iter().min().unwrap(),
                        xs.iter().max().unwrap() - xs.iter().min().unwrap(),
                        ys.iter().max().unwrap() - ys.iter().min().unwrap(),
                    );
                    (
                        MetafileOp::Rop(ROP_SRCCOPY),
                        src,
                        dest,
                        Some(MetafileAffine {
                            corners: points,
                            dest_size: (src.2, src.3),
                            mask_skip: true,
                            filter: false,
                        }),
                        (src.2, src.3),
                    )
                };
                // Source/mask buffer fields (usage, off/cb Bmi,
                // off/cb Bits, xMask, yMask, then mask buffers).
                let base = if kind == 78 { 80 } else { 92 };
                let pal = state.dib_pal(rd_u32(rec, base)?)?;
                let img = match decode_emf_dib(
                    rec,
                    rd_u32(rec, base + 4)?,
                    rd_u32(rec, base + 8)?,
                    rd_u32(rec, base + 12)?,
                    rd_u32(rec, base + 16)?,
                    pal,
                ) {
                    Some(img) => img,
                    None if matches!(op, MetafileOp::Rop4(rop4)
                        if !metafile_rop_table_needs_source((rop4 >> 16) as u8)
                            && !metafile_rop_table_needs_source((rop4 >> 24) as u8)) =>
                    {
                        metafile_dummy_img()
                    }
                    None => return None,
                };
                let mask = decode_emf_mask(
                    rec,
                    rd_u32(rec, base + 28)?,
                    rd_u32(rec, base + 32)?,
                    rd_u32(rec, base + 36)?,
                    rd_u32(rec, base + 40)?,
                    rd_u32(rec, base + 44)?,
                    (
                        rd_i32(rec, base + 20)? as i64,
                        rd_i32(rec, base + 24)? as i64,
                    ),
                )?;
                // GDI fails the blit when the mask rectangle does
                // not cover the dest (MaskBlt) / source (PlgBlt)
                // rectangle.
                if let Some(mask) = &mask {
                    if mask.org.0 < 0
                        || mask.org.1 < 0
                        || mask.org.0 + cover.0 > mask.width
                        || mask.org.1 + cover.1 > mask.height
                    {
                        return None;
                    }
                }
                let needs_pattern = matches!(op, MetafileOp::Rop4(rop4)
                    if metafile_rop_table_needs_pattern((rop4 >> 16) as u8)
                        || metafile_rop_table_needs_pattern((rop4 >> 24) as u8));
                let pattern = state.pattern_for(
                    if needs_pattern {
                        0x00F0_0021
                    } else {
                        ROP_SRCCOPY
                    },
                    xform,
                )?;
                draws.push(MetafileDraw::Blit(MetafileBlit {
                    img,
                    src,
                    dest,
                    op,
                    mask,
                    alpha: None,
                    affine,
                    pattern,
                    stretch_mode: state.dc.stretch_mode,
                    clip: state.effective_clip()?,
                }));
            }
            // EMR_SETDIBITSTODEVICE (80): xDest, yDest, xSrc, ySrc,
            // cxSrc, cySrc, off/cb Bmi, off/cb Bits, UsageSrc,
            // iStartScan, cScans. The bits buffer holds only the
            // cScans scan lines starting at iStartScan (numbered
            // from the DIB origin); the rows of the source
            // rectangle inside that band are copied.
            80 => {
                if rec.len() < 76 {
                    return None;
                }
                let pal = state.dib_pal(rd_u32(rec, 64)?)?;
                let (cx, cy) = (rd_i32(rec, 40)? as i64, rd_i32(rec, 44)? as i64);
                if cx <= 0 || cy <= 0 {
                    return None;
                }
                let band = decode_emf_dib_band(
                    rec,
                    rd_u32(rec, 48)?,
                    rd_u32(rec, 52)?,
                    rd_u32(rec, 56)?,
                    rd_u32(rec, 60)?,
                    pal,
                    rd_u32(rec, 68)?,
                    rd_u32(rec, 72)?,
                )?;
                if let Some(band) = band {
                    if let Some((src, dest)) = dib_band_geometry(
                        &band,
                        rd_i32(rec, 24)? as i64,
                        rd_i32(rec, 28)? as i64,
                        rd_i32(rec, 32)? as i64,
                        rd_i32(rec, 36)? as i64,
                        cx,
                        cy,
                    ) {
                        let xform = state.dc.mapping.xform()?;
                        let (dest, affine) = xform.blit_dest(dest, false)?;
                        draws.push(MetafileDraw::Blit(MetafileBlit {
                            img: band.img,
                            src,
                            dest,
                            op: MetafileOp::Rop(ROP_SRCCOPY),
                            mask: None,
                            alpha: None,
                            affine,
                            pattern: state.pattern_for(ROP_SRCCOPY, xform)?,
                            stretch_mode: state.dc.stretch_mode,
                            clip: state.effective_clip()?,
                        }));
                    }
                }
            }
            // EMR_STRETCHDIBITS (81)
            81 => {
                if rec.len() < 80 {
                    return None;
                }
                let pal = state.dib_pal(rd_u32(rec, 64)?)?;
                let rop = rd_u32(rec, 68)?;
                if !metafile_rop_supported(rop) {
                    return None;
                }
                let img = match decode_emf_dib(
                    rec,
                    rd_u32(rec, 48)?,
                    rd_u32(rec, 52)?,
                    rd_u32(rec, 56)?,
                    rd_u32(rec, 60)?,
                    pal,
                ) {
                    Some(img) => img,
                    None if !metafile_rop_needs_source(rop) => metafile_dummy_img(),
                    None => return None,
                };
                let xform = state.dc.mapping.xform()?;
                let (dest, affine) = xform.blit_dest(
                    (
                        rd_i32(rec, 24)? as i64,
                        rd_i32(rec, 28)? as i64,
                        rd_i32(rec, 72)? as i64,
                        rd_i32(rec, 76)? as i64,
                    ),
                    true,
                )?;
                draws.push(MetafileDraw::Blit(MetafileBlit {
                    img,
                    src: (
                        rd_i32(rec, 32)? as i64,
                        rd_i32(rec, 36)? as i64,
                        rd_i32(rec, 40)? as i64,
                        rd_i32(rec, 44)? as i64,
                    ),
                    dest,
                    op: MetafileOp::Rop(rop),
                    mask: None,
                    alpha: None,
                    affine,
                    pattern: state.pattern_for(rop, xform)?,
                    stretch_mode: state.dc.stretch_mode,
                    clip: state.effective_clip()?,
                }));
            }
            // Any other record draws, clips, or escapes in ways
            // this subset does not reproduce.
            _ => return None,
        }
    }
    if state.path_open() || emf_plus.pending.is_some() {
        return None; // BeginPath / continued object without its end
    }
    composite_metafile_draws(draws, Some(canvas), false)
}

/// META_CREATEREGION params: a Region Object — 22-byte header
/// (nextInChain, ObjectType 6, ObjectCount, RegionSize,
/// ScanCount, maxScan, bounding rect) then scan bands, each
/// Count, Top, Bottom, Count x-coordinates as (left, right)
/// pairs, Count2. Rects stay in logical coordinates. A
/// malformed object allocates as unsupported, like a malformed
/// pattern brush.
fn wmf_region_object(rec: &[u8]) -> MetafileObject {
    let parse = || -> Option<MetafileRects> {
        let params = rec.get(6..)?;
        if params.len() < 22 || rd_u16(params, 2)? != 6 {
            return None;
        }
        let mut rects = Vec::new();
        let mut off = 22usize;
        // A trailing padding WORD may follow the last band.
        while params.len() - off >= 8 {
            let count = rd_u16(params, off)? as usize;
            if count % 2 != 0 {
                return None;
            }
            let top = rd_i16(params, off + 2)? as i64;
            let bottom = rd_i16(params, off + 4)? as i64;
            let pairs_off = off + 6;
            let count2_off = pairs_off.checked_add(count.checked_mul(2)?)?;
            if rd_u16(params, count2_off)? as usize != count {
                return None;
            }
            for i in 0..count / 2 {
                rects.push((
                    rd_i16(params, pairs_off + i * 4)? as i64,
                    top,
                    rd_i16(params, pairs_off + i * 4 + 2)? as i64,
                    bottom,
                ));
                if rects.len() > MAX_CLIP_RECTS {
                    return None;
                }
            }
            off = count2_off + 2;
        }
        if params.len() - off > 2 {
            return None; // trailing junk, not just padding
        }
        Some(rects)
    };
    match parse() {
        Some(rects) => MetafileObject::Region(rects),
        None => MetafileObject::Unsupported,
    }
}

fn decode_wmf_to_rgb24(encoded: &[u8]) -> Option<Rgb24Image> {
    // Optional 22-byte placeable header (key 0x9AC6CDD7), then the
    // 18-byte standard header: type, header size (9 WORDs), version.
    let placeable = rd_u32(encoded, 0) == Some(0x9AC6_CDD7);
    let header_off = if placeable { 22 } else { 0 };
    let header = encoded.get(header_off..header_off + 18)?;
    let kind = rd_u16(header, 0)?;
    if !matches!(kind, 1 | 2) || rd_u16(header, 2)? != 9 {
        return None;
    }
    if !matches!(rd_u16(header, 4)?, 0x0100 | 0x0300) {
        return None;
    }
    let mut state = MetafileState::default();
    // GDI+ sizes a placeable WMF from its header frame: the
    // bbox (logical units, `inch` units per inch) becomes a
    // pixel canvas at 96 dpi with the bbox origin at (0, 0),
    // and playback starts with that window/viewport mapping
    // (records may still replace it). A malformed frame (zero
    // inch, empty bbox, canvas past the pixel cap) fails
    // cleanly; the checksum word is not validated (lenient).
    let mut frame_canvas = None;
    if placeable {
        let (l, t, r, b) = (
            rd_i16(encoded, 6)? as i64,
            rd_i16(encoded, 8)? as i64,
            rd_i16(encoded, 10)? as i64,
            rd_i16(encoded, 12)? as i64,
        );
        let inch = rd_u16(encoded, 14)? as i64;
        if inch == 0 || r <= l || b <= t {
            return None;
        }
        let px = |units: i64| ((units * 96 + inch / 2) / inch).max(1);
        let (pw, ph) = (px(r - l), px(b - t));
        if pw * ph > LENIENT_BMP_MAX_PIXELS {
            return None;
        }
        let mapping = &mut state.dc.mapping;
        mapping.mode = 8; // MM_ANISOTROPIC
        mapping.window_ext = Some(((r - l) as f64, (b - t) as f64));
        mapping.viewport_ext = Some((pw as f64, ph as f64));
        mapping.window_org = (l, t);
        frame_canvas = Some((0, 0, pw, ph));
    }
    let mut draws: Vec<MetafileDraw> = Vec::new();
    let mut off = header_off + 18;
    while off + 6 <= encoded.len() {
        let size_words = rd_u32(encoded, off)? as usize;
        let function = rd_u16(encoded, off + 4)?;
        let size = size_words.checked_mul(2)?;
        if size < 6 || off.checked_add(size).is_none_or(|end| end > encoded.len()) {
            break; // truncated tail: keep blits already collected
        }
        let rec = &encoded[off..off + size];
        off += size;
        // i16 params after the 6-byte record header.
        let p = |i: usize| rd_i16(rec, 6 + i * 2).map(|v| v as i64);
        match function {
            // META_EOF
            0x0000 => break,
            // State records that cannot draw on their own:
            // REALIZEPALETTE, SETRELABS, SETTEXTCHAREXTRA,
            // SETTEXTALIGN, SETTEXTJUSTIFICATION,
            // SETMAPPERFLAGS (font mapper; text with characters
            // fails below).
            0x0035 | 0x0105 | 0x0108 | 0x012E | 0x020A | 0x0231 => {}
            // META_SETSTRETCHBLTMODE: mode word; out of range
            // is a failed call, mode unchanged (as EMF).
            0x0107 => {
                let mode = rd_u16(rec, 6)? as u32;
                if (1..=4).contains(&mode) {
                    state.dc.stretch_mode = mode;
                }
            }
            // META_SELECTPALETTE: palette object index.
            0x0234 => state.select_palette(rd_u16(rec, 6)? as usize)?,
            // META_SETPALENTRIES / META_ANIMATEPALETTE: start,
            // count, then PALETTEENTRY quads, applied to the DC
            // palette (animate only PC_RESERVED entries).
            0x0037 | 0x0436 => {
                let count = rd_u16(rec, 8)? as usize;
                let entries = parse_palette_entries(rec.get(10..)?, count)?;
                state.set_palette_entries(
                    None,
                    rd_u16(rec, 6)? as usize,
                    entries,
                    function == 0x0436,
                )?;
            }
            // META_RESIZEPALETTE: new entry count for the DC
            // palette.
            0x0139 => state.resize_palette(None, rd_u16(rec, 6)? as usize)?,
            // Object creation allocates the lowest free slot.
            // CREATEFONTINDIRECT cannot affect the reproduced
            // records; CREATEBITMAP / CREATEBITMAPINDIRECT
            // select into a memory DC (blocked).
            0x00F7 => state.alloc(match rec.get(6..).and_then(parse_log_palette) {
                Some(palette) => MetafileObject::Palette(Arc::new(palette)),
                None => MetafileObject::Unsupported,
            }),
            0x02FB => state.alloc(MetafileObject::Other),
            0x02FD | 0x06FE => state.alloc(MetafileObject::Unsupported),
            // META_DIBCREATEPATTERNBRUSH: usage word, then a
            // packed DIB; DIB_PAL_COLORS resolves through the
            // palette selected at creation time.
            0x0142 => state.alloc(MetafileObject::Brush(
                match (rd_u16(rec, 6), rec.get(8..)) {
                    (Some(usage @ (0 | 1)), Some(dib)) => match decode_metafile_dib(
                        dib,
                        if usage == 1 {
                            Some(state.dc.palette.as_deref())
                        } else {
                            None
                        },
                    ) {
                        Some(img) => MetafileBrush::Pattern {
                            img: Arc::new(img),
                            mono: false,
                        },
                        None => MetafileBrush::Unsupported,
                    },
                    _ => MetafileBrush::Unsupported,
                },
            )),
            // META_CREATEPATTERNBRUSH: a Bitmap16.
            0x01F9 => state.alloc(MetafileObject::Brush(wmf_pattern_brush(rec))),
            // META_CREATEPENINDIRECT: style, width point, colour.
            0x02FA => state.alloc(MetafileObject::Pen(metafile_pen(
                rd_u16(rec, 6)? as u32,
                p(1)?,
                rd_u32(rec, 12)?,
                false,
                false, // CreatePen width is logical
                &[],
                state.dc.palette.as_deref(),
            ))),
            // META_CREATEBRUSHINDIRECT: style, colour, hatch.
            0x02FC => state.alloc(MetafileObject::Brush(metafile_brush(
                rd_u16(rec, 6)? as u32,
                rd_u32(rec, 8)?,
                rd_u16(rec, 12)? as u32,
                state.dc.palette.as_deref(),
            ))),
            // META_CREATEREGION: scan-band Region Object.
            0x06FF => state.alloc(wmf_region_object(rec)),
            // META_SELECTOBJECT / META_DELETEOBJECT. Selecting a
            // region clips to it, converted with the mapping.
            0x012D => state.select(rd_u16(rec, 6)? as usize, state.dc.mapping.xform())?,
            0x01F0 => state.delete(rd_u16(rec, 6)? as usize),
            // META_SELECTCLIPREGION: region becomes the clip.
            0x012C => {
                let rects = state.region_object(rd_u16(rec, 6)? as usize)?;
                let xform = state.dc.mapping.xform()?;
                state.dc.clip = Some(xform.region_clip(&rects)?);
            }
            // META_FILLREGION (region, brush) / META_FRAMEREGION
            // (region, brush, height, width) / META_INVERTREGION
            // / META_PAINTREGION (region; DC brush).
            0x0228 | 0x0429 | 0x012A | 0x012B => {
                let rects = state.region_object(rd_u16(rec, 6)? as usize)?;
                let (brush, op) = match function {
                    0x0228 => (
                        Some(state.brush_object(rd_u16(rec, 8)? as usize)?),
                        MetafileRegionOp::Fill,
                    ),
                    0x0429 => {
                        let (fh, fw) = (p(2)?, p(3)?);
                        if fw < 0 || fh < 0 {
                            return None;
                        }
                        (
                            Some(state.brush_object(rd_u16(rec, 8)? as usize)?),
                            MetafileRegionOp::Frame((fw, 0), (0, fh)),
                        )
                    }
                    0x012A => (None, MetafileRegionOp::Invert),
                    _ => (None, MetafileRegionOp::Fill),
                };
                let xform = state.dc.mapping.xform()?;
                let op = match op {
                    MetafileRegionOp::Frame(vx, vy) => {
                        MetafileRegionOp::Frame(xform.vector(vx)?, xform.vector(vy)?)
                    }
                    other => other,
                };
                let rects = xform.region_clip(&rects)?;
                draws.push(state.region_draw(rects, op, brush, Some(xform))?);
            }
            // META_SAVEDC / META_RESTOREDC
            0x001E => state.save_dc(),
            0x0127 => state.restore_dc(p(0)?)?,
            // META_SETBKMODE / SETROP2 / SETPOLYFILLMODE /
            // SETBKCOLOR / SETTEXTCOLOR / SETBRUSHORG (params
            // y, x; logical units like EMR_SETBRUSHORGEX, so
            // hatch/pattern phase converts with the mapping at
            // draw time and anchors to device coordinates, not
            // shape bounds)
            0x0207 => state.dc.brush_org = (p(1)?, p(0)?),
            0x0102 => state.dc.bk_mode = rd_u16(rec, 6)? as u32,
            0x0104 => state.dc.rop2 = rd_u16(rec, 6)? as u32,
            0x0106 => state.dc.polyfill = rd_u16(rec, 6)? as u32,
            0x0201 => {
                if let Some(color) = metafile_color(rd_u32(rec, 6)?, state.dc.palette.as_deref()) {
                    state.dc.bk_color = color;
                }
            }
            0x0209 => {
                if let Some(color) = metafile_color(rd_u32(rec, 6)?, state.dc.palette.as_deref()) {
                    state.dc.text_color = color;
                }
            }

            // META_OFFSETCLIPRGN: params (yOffset, xOffset).
            // META_EXCLUDECLIPRECT / META_INTERSECTCLIPRECT:
            // (bottom, right, top, left). As in EMF, clip rects
            // convert with the current mapping and then stay in
            // device coordinates.
            0x0220 => {
                state.clip_offset(p(1)?, p(0)?);
            }
            0x0415 | 0x0416 => {
                let xform = state.dc.mapping.xform()?;
                let rect = xform.rect_clip((p(3)?, p(2)?, p(1)?, p(0)?))?;
                if function == 0x0415 {
                    state.clip_exclude(rect)?;
                } else {
                    state.clip_intersect(rect)?;
                }
            }
            // META_MOVETO / META_LINETO: params are (y, x).
            0x0214 => state.dc.cur = (p(1)?, p(0)?),
            0x0213 => {
                let to = (p(1)?, p(0)?);
                let xform = state.dc.mapping.xform()?;
                draws.push(state.lines(vec![vec![state.dc.cur, to]], xform)?);
                state.dc.cur = to;
            }
            // META_SETPIXEL: colour, y, x.
            0x041F => {
                let color = metafile_color(rd_u32(rec, 6)?, state.dc.palette.as_deref())?;
                let xform = state.dc.mapping.xform()?;
                draws.push(state.shape(MetafileGeom::Pixel(p(3)?, p(2)?, color), xform)?);
            }
            // META_ELLIPSE / META_RECTANGLE: bottom, right, top,
            // left. META_ROUNDRECT: ellipse height/width first.
            0x0418 | 0x041B => {
                let geom = if function == 0x0418 {
                    MetafileGeom::Ellipse(p(3)?, p(2)?, p(1)?, p(0)?)
                } else {
                    MetafileGeom::Rect(p(3)?, p(2)?, p(1)?, p(0)?)
                };
                let xform = state.dc.mapping.xform()?;
                draws.push(state.shape(geom, xform)?);
            }
            0x061C => {
                let xform = state.dc.mapping.xform()?;
                draws.push(state.shape(
                    MetafileGeom::RoundRect(p(5)?, p(4)?, p(3)?, p(2)?, p(1)?, p(0)?),
                    xform,
                )?);
            }
            // META_ARC / META_PIE / META_CHORD: yEnd, xEnd,
            // yStart, xStart, bottom, right, top, left. WMF has
            // no arc-direction record; playback uses the GDI
            // default counterclockwise.
            0x0817 | 0x081A | 0x0830 => {
                let kind = match function {
                    0x081A => MetafileArcKind::Pie,
                    0x0830 => MetafileArcKind::Chord,
                    _ => MetafileArcKind::Arc,
                };
                let (geom, _) = metafile_arc_geom(
                    (p(7)?, p(6)?, p(5)?, p(4)?),
                    (p(3)?, p(2)?),
                    (p(1)?, p(0)?),
                    kind,
                    1,
                    None,
                )?;
                let xform = state.dc.mapping.xform()?;
                draws.push(state.shape(geom, xform)?);
            }
            // META_POLYGON / META_POLYLINE: count, then (x, y)
            // point pairs.
            0x0324 | 0x0325 => {
                let count = p(0)?;
                if count < 0 || rec.len() < 8usize.checked_add((count as usize).checked_mul(4)?)? {
                    return None;
                }
                let points: Vec<(i64, i64)> = (0..count as usize)
                    .map(|i| Some((p(1 + i * 2)?, p(2 + i * 2)?)))
                    .collect::<Option<_>>()?;
                let xform = state.dc.mapping.xform()?;
                if function == 0x0324 {
                    draws.push(state.shape(MetafileGeom::Polygons(vec![points]), xform)?);
                } else {
                    draws.push(state.lines(vec![points], xform)?);
                }
            }
            // META_POLYPOLYGON: polygon count, per-polygon point
            // counts, then all points.
            0x0538 => {
                let groups = p(0)?;
                if groups < 0 {
                    return None;
                }
                let mut split: Vec<Vec<(i64, i64)>> = Vec::new();
                let mut at = 1 + groups as usize;
                for g in 0..groups as usize {
                    let n = p(1 + g)?;
                    if n < 0 {
                        return None;
                    }
                    let mut poly = Vec::with_capacity(n as usize);
                    for i in 0..n as usize {
                        poly.push((p(at + i * 2)?, p(at + i * 2 + 1)?));
                    }
                    at += n as usize * 2;
                    split.push(poly);
                }
                let xform = state.dc.mapping.xform()?;
                draws.push(state.shape(MetafileGeom::Polygons(split), xform)?);
            }
            // META_PATBLT: rop, height, width, y, x. Only the
            // PatBlt ROP set (PATCOPY/PATINVERT/DSTINVERT/
            // BLACKNESS/WHITENESS) is valid here.
            0x0225 => {
                let rop = rd_u32(rec, 6)?;
                if !matches!(
                    rop,
                    0x00F0_0021 | 0x005A_0049 | 0x0055_0009 | 0x0000_0042 | 0x00FF_0062
                ) {
                    return None;
                }
                let xform = state.dc.mapping.xform()?;
                let (dest, affine) = xform.blit_dest((p(5)?, p(4)?, p(3)?, p(2)?), true)?;
                draws.push(MetafileDraw::Blit(MetafileBlit {
                    img: metafile_dummy_img(),
                    src: (0, 0, 1, 1),
                    dest,
                    op: MetafileOp::Rop(rop),
                    mask: None,
                    alpha: None,
                    affine,
                    pattern: state.pattern_for(rop, xform)?,
                    stretch_mode: state.dc.stretch_mode,
                    clip: state.effective_clip()?,
                }));
            }
            // META_SETMAPMODE: as EMF, an out-of-range mode is
            // a failed call (no change).
            0x0103 => {
                let mode = rd_u16(rec, 6)? as u32;
                if (1..=8).contains(&mode) {
                    state.dc.mapping.set_mode(mode);
                }
            }
            // META_SETLAYOUT: LAYOUT_RTL mirrors drawing.
            0x0149 => {
                if rd_u16(rec, 6).is_some_and(|v| v != 0) {
                    return None;
                }
            }
            // META_ESCAPE: escape function, byte count, data.
            // Printer escapes and plain MFCOMMENT metadata
            // that cannot affect the raster are skipped;
            // escapes that could draw/recolour and malformed
            // records fail cleanly (metafile_escape_inert).
            0x0626 => {
                let function = rd_u16(rec, 6)? as u32;
                let data_len = rd_u16(rec, 8)? as usize;
                let data = rec.get(10..10usize.checked_add(data_len)?)?;
                if !metafile_escape_inert(function, data) {
                    return None;
                }
            }
            // Window/viewport org/ext params are (y, x).
            // META_SCALEWINDOWEXT (0x0410) / META_SCALEVIEWPORTEXT
            // (0x0412) params are (yDenom, yNum, xDenom, xNum).
            0x020B => state.dc.mapping.window_org = (p(1)?, p(0)?),
            0x020C => state.dc.mapping.set_window_ext(p(1)?, p(0)?),
            0x020D => state.dc.mapping.viewport_org = (p(1)?, p(0)?),
            0x020E => state.dc.mapping.set_viewport_ext(p(1)?, p(0)?),
            0x0410 | 0x0412 => {
                state
                    .dc
                    .mapping
                    .scale_ext(function == 0x0410, p(3)?, p(2)?, p(1)?, p(0)?)
            }
            0x020F => {
                state.dc.mapping.window_org.0 += p(1)?;
                state.dc.mapping.window_org.1 += p(0)?;
            }
            0x0211 => {
                state.dc.mapping.viewport_org.0 += p(1)?;
                state.dc.mapping.viewport_org.1 += p(0)?;
            }
            // META_STRETCHDIB: rop, usage, srcH, srcW, ySrc, xSrc,
            // destH, destW, yDest, xDest, DIB.
            0x0F43 => {
                if rec.len() < 28 {
                    return None;
                }
                let pal = state.dib_pal(rd_u16(rec, 10)? as u32)?;
                let rop = rd_u32(rec, 6)?;
                if !metafile_rop_supported(rop) {
                    return None;
                }
                let img = match decode_metafile_dib(&rec[28..], pal) {
                    Some(img) => img,
                    None if !metafile_rop_needs_source(rop) => metafile_dummy_img(),
                    None => return None,
                };
                let xform = state.dc.mapping.xform()?;
                let (dest, affine) = xform.blit_dest((p(10)?, p(9)?, p(8)?, p(7)?), true)?;
                draws.push(MetafileDraw::Blit(MetafileBlit {
                    img,
                    src: (p(6)?, p(5)?, p(4)?, p(3)?),
                    dest,
                    op: MetafileOp::Rop(rop),
                    mask: None,
                    alpha: None,
                    affine,
                    pattern: state.pattern_for(rop, xform)?,
                    stretch_mode: state.dc.stretch_mode,
                    clip: state.effective_clip()?,
                }));
            }
            // META_DIBSTRETCHBLT: rop, srcH, srcW, ySrc, xSrc,
            // destH, destW, yDest, xDest, DIB (RGB colors implied).
            0x0B41 => {
                if rec.len() < 26 {
                    return None;
                }
                let rop = rd_u32(rec, 6)?;
                if !metafile_rop_supported(rop) {
                    return None;
                }
                let img = match decode_metafile_dib(&rec[26..], None) {
                    Some(img) => img,
                    None if !metafile_rop_needs_source(rop) => metafile_dummy_img(),
                    None => return None,
                };
                let xform = state.dc.mapping.xform()?;
                let (dest, affine) = xform.blit_dest((p(9)?, p(8)?, p(7)?, p(6)?), true)?;
                draws.push(MetafileDraw::Blit(MetafileBlit {
                    img,
                    src: (p(5)?, p(4)?, p(3)?, p(2)?),
                    dest,
                    op: MetafileOp::Rop(rop),
                    mask: None,
                    alpha: None,
                    affine,
                    pattern: state.pattern_for(rop, xform)?,
                    stretch_mode: state.dc.stretch_mode,
                    clip: state.effective_clip()?,
                }));
            }
            // META_DIBBITBLT: rop, ySrc, xSrc, height, width,
            // yDest, xDest, DIB. The no-DIB form is reproduced
            // only for source-free ROPs (DSTINVERT etc.); a
            // pattern/device source is not.
            0x0940 => {
                if rec.len() < 22 {
                    return None;
                }
                let rop = rd_u32(rec, 6)?;
                if !metafile_rop_supported(rop) {
                    return None;
                }
                let img = match decode_metafile_dib(&rec[22..], None) {
                    Some(img) => img,
                    None if !metafile_rop_needs_source(rop) => metafile_dummy_img(),
                    None => return None,
                };
                let xform = state.dc.mapping.xform()?;
                let (dest, affine) = xform.blit_dest((p(7)?, p(6)?, p(5)?, p(4)?), true)?;
                draws.push(MetafileDraw::Blit(MetafileBlit {
                    img,
                    src: (p(3)?, p(2)?, p(5)?, p(4)?),
                    dest,
                    op: MetafileOp::Rop(rop),
                    mask: None,
                    alpha: None,
                    affine,
                    pattern: state.pattern_for(rop, xform)?,
                    stretch_mode: state.dc.stretch_mode,
                    clip: state.effective_clip()?,
                }));
            }
            // META_SETDIBTODEV: usage, numscans, startscan, srcY,
            // srcX, extY, extX, destY, destX, DIB (reverse API
            // order). Partial scanline bands as with EMF.
            0x0D33 => {
                if rec.len() < 24 {
                    return None;
                }
                let pal = state.dib_pal(rd_u16(rec, 6)? as u32)?;
                let (cx, cy) = (p(6)?, p(5)?);
                if cx <= 0 || cy <= 0 {
                    return None;
                }
                let band = decode_wmf_dib_band(&rec[24..], pal, p(2)?, p(1)?)?;
                if let Some(band) = band {
                    if let Some((src, dest)) =
                        dib_band_geometry(&band, p(8)?, p(7)?, p(4)?, p(3)?, cx, cy)
                    {
                        let xform = state.dc.mapping.xform()?;
                        let (dest, affine) = xform.blit_dest(dest, false)?;
                        draws.push(MetafileDraw::Blit(MetafileBlit {
                            img: band.img,
                            src,
                            dest,
                            op: MetafileOp::Rop(ROP_SRCCOPY),
                            mask: None,
                            alpha: None,
                            affine,
                            pattern: state.pattern_for(ROP_SRCCOPY, xform)?,
                            stretch_mode: state.dc.stretch_mode,
                            clip: state.effective_clip()?,
                        }));
                    }
                }
            }
            // META_TEXTOUT: count, string, y, x. Glyphs are
            // not reproduced; a zero count draws nothing.
            0x0521 => {
                if p(0)? != 0 || rec.len() < 12 {
                    return None;
                }
            }
            // META_EXTTEXTOUT: y, x, count, options, then the
            // rectangle (left, top, right, bottom) when
            // ETO_CLIPPED/ETO_OPAQUE is set, then the string.
            // A zero count only fills the ETO_OPAQUE rectangle
            // with the bk colour, as in EMF.
            0x0A32 => {
                if p(2)? != 0 {
                    return None;
                }
                let options = rd_u16(rec, 12)?;
                if options & 0x2 != 0 {
                    let rect = (p(4)?, p(5)?, p(6)?, p(7)?);
                    let xform = state.dc.mapping.xform()?;
                    draws.push(state.opaque_text_rect(rect, xform)?);
                }
            }
            // Any other record draws, clips, or escapes in ways
            // this subset does not reproduce.
            _ => return None,
        }
    }
    // Placeable WMF: the header frame is the canvas (drawing
    // outside it grows the canvas, leniently, instead of
    // clipping as GDI+ would). Bare WMF has no frame, so the
    // canvas is the union of the drawing bounds.
    composite_metafile_draws(draws, frame_canvas, true)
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

    /// 2x1 24bpp bare DIB (BITMAPINFOHEADER + one BGR row, padded):
    /// pixels (10,20,30) and (200,100,50). The raster a metafile
    /// blit record would embed.
    fn dib_2x1() -> Vec<u8> {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes()); // header size
        dib.extend_from_slice(&2i32.to_le_bytes()); // width
        dib.extend_from_slice(&1i32.to_le_bytes()); // height
        dib.extend_from_slice(&1u16.to_le_bytes()); // planes
        dib.extend_from_slice(&24u16.to_le_bytes()); // bpp
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&8u32.to_le_bytes()); // image size
        dib.extend_from_slice(&0i32.to_le_bytes()); // x ppm
        dib.extend_from_slice(&0i32.to_le_bytes()); // y ppm
        dib.extend_from_slice(&0u32.to_le_bytes()); // colors used
        dib.extend_from_slice(&0u32.to_le_bytes()); // important colors
        dib.extend_from_slice(&[30, 20, 10, 50, 100, 200, 0, 0]); // BGR row + pad
        dib
    }

    /// One WMF record: size in WORDs, function, then params.
    fn wmf_record(function: u16, params: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&(((6 + params.len()) / 2) as u32).to_le_bytes());
        v.extend_from_slice(&function.to_le_bytes());
        v.extend_from_slice(params);
        v
    }

    /// Placeable WMF wrapping `records`: 22-byte placeable header
    /// (bbox 0,0..2,1 at 96 dpi) + 18-byte standard header + records
    /// + META_EOF.
    fn wrap_wmf(records: &[u8]) -> Vec<u8> {
        wrap_wmf_frame((0, 0, 2, 1), 96, records)
    }

    /// Placeable WMF with an explicit frame bbox (l, t, r, b)
    /// and units-per-inch.
    fn wrap_wmf_frame(bbox: (i16, i16, i16, i16), inch: u16, records: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&2u16.to_le_bytes()); // type: disk metafile
        body.extend_from_slice(&9u16.to_le_bytes()); // header size in WORDs
        body.extend_from_slice(&0x0300u16.to_le_bytes()); // version
        let total_words = (22 + 18 + records.len() + 6) / 2;
        body.extend_from_slice(&(total_words as u32).to_le_bytes()); // file size WORDs
        body.extend_from_slice(&0u16.to_le_bytes()); // num objects
        body.extend_from_slice(&0u32.to_le_bytes()); // max record WORDs
        body.extend_from_slice(&0u16.to_le_bytes()); // num params
        body.extend_from_slice(records);
        body.extend_from_slice(&wmf_record(0x0000, &[])); // META_EOF
        let mut v = Vec::new();
        v.extend_from_slice(&0x9AC6_CDD7u32.to_le_bytes()); // placeable key
        v.extend_from_slice(&0u16.to_le_bytes()); // handle
        for n in [bbox.0, bbox.1, bbox.2, bbox.3] {
            v.extend_from_slice(&n.to_le_bytes()); // bbox l,t,r,b
        }
        v.extend_from_slice(&inch.to_le_bytes()); // units per inch
        v.extend_from_slice(&0u32.to_le_bytes()); // reserved
        let checksum = v
            .chunks_exact(2)
            .fold(0u16, |a, w| a ^ u16::from_le_bytes([w[0], w[1]]));
        v.extend_from_slice(&checksum.to_le_bytes());
        v.extend_from_slice(&body);
        v
    }

    /// META_STRETCHDIB (0x0F43) blitting `dib` src (0,0,2,1) to
    /// dest (0,0,dest_w,dest_h) with SRCCOPY.
    fn wmf_stretch_dib(dib: &[u8], dest_w: i16, dest_h: i16) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
        p.extend_from_slice(&0u16.to_le_bytes()); // DIB_RGB_COLORS
        for n in [1i16, 2, 0, 0, dest_h, dest_w, 0, 0] {
            // srcH, srcW, ySrc, xSrc, destH, destW, yDest, xDest
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(dib);
        wmf_record(0x0F43, &p)
    }

    /// C# `Image.FromStream` rasterizes WMF; a metafile whose only
    /// drawing op blits an embedded DIB must decode to that bitmap,
    /// not fail the whole `.mcr` parse (AC27).
    #[test]
    fn decode_to_rgb24_accepts_wmf_wrapping_dib() {
        let wmf = wrap_wmf(&wmf_stretch_dib(&dib_2x1(), 2, 1));
        let decoded = decode_to_rgb24(&wmf).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.rgb24, vec![10, 20, 30, 200, 100, 50]);
        assert!(is_decodable_image(&wmf));
    }

    /// A stretched dest rect scales the embedded DIB (nearest
    /// neighbour) instead of returning it at natural size.
    #[test]
    fn decode_to_rgb24_wmf_stretch_scales_dib() {
        let wmf = wrap_wmf(&wmf_stretch_dib(&dib_2x1(), 4, 2));
        let decoded = decode_to_rgb24(&wmf).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 2));
        let row = vec![10, 20, 30, 10, 20, 30, 200, 100, 50, 200, 100, 50];
        assert_eq!(decoded.rgb24, [row.clone(), row].concat());
    }

    /// Stretch-blit mode (META_SETSTRETCHBLTMODE /
    /// EMR_SETSTRETCHBLTMODE) filters a shrinking blit as in
    /// GDI: BLACKONWHITE ANDs the eliminated pixels,
    /// WHITEONBLACK ORs them, COLORONCOLOR deletes them
    /// (nearest), HALFTONE averages them. The GDI default is
    /// BLACKONWHITE. An out-of-range mode is a failed call and
    /// leaves the mode unchanged; SaveDC/RestoreDC restore it.
    #[test]
    fn decode_to_rgb24_metafile_stretch_mode_filtering() {
        // 4x1 24bpp DIB: black, white, (200,100,50), (10,20,30).
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&4i32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&12u32.to_le_bytes());
        for _ in 0..4 {
            dib.extend_from_slice(&0u32.to_le_bytes());
        }
        // BGR row: black, white, (50,100,200), (30,20,10).
        dib.extend_from_slice(&[0, 0, 0, 255, 255, 255, 50, 100, 200, 30, 20, 10]);
        // META_STRETCHDIB src (0,0,4,1) -> dest (0,0,2,1).
        let blit = {
            let mut p = Vec::new();
            p.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
            p.extend_from_slice(&0u16.to_le_bytes()); // DIB_RGB_COLORS
            for n in [1i16, 4, 0, 0, 1, 2, 0, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p.extend_from_slice(&dib);
            wmf_record(0x0F43, &p)
        };
        let set_mode = |mode: i16| wmf_record(0x0107, &mode.to_le_bytes());
        let decode = |records: &[u8]| {
            let decoded = decode_to_rgb24(&wrap_wmf(records)).unwrap();
            assert_eq!((decoded.width, decoded.height), (2, 1));
            decoded.rgb24
        };
        // Default BLACKONWHITE: AND of each eliminated pair.
        assert_eq!(decode(&blit), vec![0, 0, 0, 8, 4, 18]);
        for (mode, want) in [
            (1i16, vec![0, 0, 0, 8, 4, 18]),        // BLACKONWHITE
            (2, vec![255, 255, 255, 202, 116, 62]), // WHITEONBLACK
            (3, vec![255, 255, 255, 10, 20, 30]),   // COLORONCOLOR
            (4, vec![128, 128, 128, 105, 60, 40]),  // HALFTONE
        ] {
            let mut records = set_mode(mode);
            records.extend_from_slice(&blit);
            assert_eq!(decode(&records), want, "mode {mode}");
        }
        // Out-of-range mode leaves COLORONCOLOR in place.
        let mut records = set_mode(3);
        records.extend_from_slice(&set_mode(99));
        records.extend_from_slice(&blit);
        assert_eq!(decode(&records), vec![255, 255, 255, 10, 20, 30]);
        // SaveDC/RestoreDC restore the mode: HALFTONE inside,
        // default BLACKONWHITE after restore.
        let mut records = wmf_record(0x001E, &[]); // SAVEDC
        records.extend_from_slice(&set_mode(4));
        records.extend_from_slice(&wmf_record(0x0127, &(-1i16).to_le_bytes()));
        records.extend_from_slice(&blit);
        assert_eq!(decode(&records), vec![0, 0, 0, 8, 4, 18]);
        // EMF EMR_SETSTRETCHBLTMODE (21) + EMR_STRETCHDIBITS
        // shrinking the same DIB to dest (1,1) 2x1 in the 4x3
        // header canvas.
        let (bmi, bits) = dib.split_at(40);
        let mut emf_blit = Vec::new();
        emf_blit.extend_from_slice(&81u32.to_le_bytes());
        emf_blit.extend_from_slice(&((80 + dib.len()) as u32).to_le_bytes());
        for n in [1i32, 1, 2, 1, 1, 1, 0, 0, 4, 1] {
            emf_blit.extend_from_slice(&n.to_le_bytes());
        }
        emf_blit.extend_from_slice(&80u32.to_le_bytes());
        emf_blit.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
        emf_blit.extend_from_slice(&((80 + bmi.len()) as u32).to_le_bytes());
        emf_blit.extend_from_slice(&(bits.len() as u32).to_le_bytes());
        emf_blit.extend_from_slice(&0u32.to_le_bytes());
        emf_blit.extend_from_slice(&0x00CC_0020u32.to_le_bytes());
        for n in [2i32, 1] {
            emf_blit.extend_from_slice(&n.to_le_bytes());
        }
        emf_blit.extend_from_slice(bmi);
        emf_blit.extend_from_slice(bits);
        let mut records = Vec::new();
        records.extend_from_slice(&21u32.to_le_bytes());
        records.extend_from_slice(&12u32.to_le_bytes());
        records.extend_from_slice(&4u32.to_le_bytes()); // HALFTONE
        records.extend_from_slice(&emf_blit);
        let decoded = decode_to_rgb24(&wrap_emf(&records)).unwrap();
        assert_eq!(&decoded.rgb24[15..21], &[128, 128, 128, 105, 60, 40]);
    }

    /// GDI+ sizes a placeable WMF from its header frame:
    /// bbox logical units at `inch` units per inch become
    /// pixels at 96 dpi, the bbox origin maps to (0, 0), and
    /// undrawn frame area stays black. A bare (non-placeable)
    /// WMF keeps the drawing-bounds union canvas, and a
    /// malformed frame (zero inch, empty bbox) fails cleanly.
    #[test]
    fn decode_to_rgb24_wmf_placeable_frame_canvas() {
        // Frame 4x3 at 96/inch, 2x1 blit at the origin: black
        // margin right and below.
        let wmf = wrap_wmf_frame((0, 0, 4, 3), 96, &wmf_stretch_dib(&dib_2x1(), 2, 1));
        let decoded = decode_to_rgb24(&wmf).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let mut expected = vec![10, 20, 30, 200, 100, 50];
        expected.resize(4 * 3 * 3, 0);
        assert_eq!(decoded.rgb24, expected);
        // Bare header: no frame, tight union canvas.
        let bare = decode_to_rgb24(&wmf[22..]).unwrap();
        assert_eq!((bare.width, bare.height), (2, 1));
        // Twips frame 1440x720 at 1440/inch is 96x48 px; a
        // blit covering the whole frame in logical units
        // scales down to fill it.
        let wmf = wrap_wmf_frame(
            (0, 0, 1440, 720),
            1440,
            &wmf_stretch_dib(&dib_2x1(), 1440, 720),
        );
        let decoded = decode_to_rgb24(&wmf).unwrap();
        assert_eq!((decoded.width, decoded.height), (96, 48));
        assert_eq!(&decoded.rgb24[0..3], &[10, 20, 30]);
        assert_eq!(&decoded.rgb24[95 * 3..96 * 3], &[200, 100, 50]);
        // Offset bbox: drawing at the bbox origin lands at
        // pixel (0, 0) of the 4x3 frame.
        let mut p = Vec::new();
        p.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
        p.extend_from_slice(&0u16.to_le_bytes()); // DIB_RGB_COLORS
        for n in [1i16, 2, 0, 0, 1, 2, 20, 10] {
            // srcH, srcW, ySrc, xSrc, destH, destW, yDest, xDest
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(&dib_2x1());
        let wmf = wrap_wmf_frame((10, 20, 14, 23), 96, &wmf_record(0x0F43, &p));
        let decoded = decode_to_rgb24(&wmf).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        assert_eq!(&decoded.rgb24[0..6], &[10, 20, 30, 200, 100, 50]);
        // Malformed frames fail instead of guessing a canvas.
        let rec = wmf_stretch_dib(&dib_2x1(), 2, 1);
        assert!(decode_to_rgb24(&wrap_wmf_frame((0, 0, 2, 1), 0, &rec)).is_none());
        assert!(decode_to_rgb24(&wrap_wmf_frame((2, 0, 2, 1), 96, &rec)).is_none());
        assert!(decode_to_rgb24(&wrap_wmf_frame((0, 1, 2, 1), 96, &rec)).is_none());
    }

    /// Metafile escapes/comments that cannot affect the raster
    /// (printer queries, MFCOMMENT/GDICOMMENT metadata, doc
    /// framing) are skipped like GDI+ playback, while escapes
    /// that could draw or recolour (DRAWPATTERNRECT,
    /// PASSTHROUGH, SETCOLORTABLE, embedded EMF/WMF comments,
    /// DRAWESCAPE/NAMEDESCAPE) still fail the decode cleanly
    /// instead of returning a partial image (AC27).
    #[test]
    fn decode_to_rgb24_metafile_escapes() {
        // WMF META_ESCAPE (0x0626): escape function, byte
        // count, data.
        let wmf_escape = |function: u16, data: &[u8]| {
            let mut p = Vec::new();
            p.extend_from_slice(&function.to_le_bytes());
            p.extend_from_slice(&(data.len() as u16).to_le_bytes());
            p.extend_from_slice(data);
            if p.len() % 2 == 1 {
                p.push(0);
            }
            wmf_record(0x0626, &p)
        };
        let mut records = wmf_stretch_dib(&dib_2x1(), 2, 1);
        // MFCOMMENT, QUERYESCSUPPORT, STARTDOC, ENDDOC,
        // GETPHYSPAGESIZE, POSTSCRIPT_IGNORE, CHECKPNGFORMAT,
        // QUERYDIBSUPPORT: no raster effect.
        for (function, data) in [
            (15u16, &b"hello\0"[..]),
            (8, &[25, 0]),
            (10, b"doc\0"),
            (11, &[]),
            (12, &[]),
            (38, b"%!PS ignored\0"),
            (4120, &[0, 0, 0, 0]),
            (3073, &[0, 0]),
        ] {
            records.extend_from_slice(&wmf_escape(function, data));
        }
        let decoded = decode_to_rgb24(&wrap_wmf(&records)).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.rgb24, vec![10, 20, 30, 200, 100, 50]);
        // Escapes that could alter output, an unknown escape,
        // an MFCOMMENT carrying an embedded EMF
        // (CommentIdentifier 0x43464D57, CommentType 1), and
        // malformed escape records all fail cleanly.
        let mut embedded_emf = 0x4346_4D57u32.to_le_bytes().to_vec();
        embedded_emf.extend_from_slice(&1u32.to_le_bytes());
        embedded_emf.extend_from_slice(&[0u8; 26]);
        for escape in [
            wmf_escape(25, &[0u8; 12]),            // DRAWPATTERNRECT
            wmf_escape(19, b"raw printer data\0"), // PASSTHROUGH
            wmf_escape(4, &[0u8; 8]),              // SETCOLORTABLE
            wmf_escape(21, &[0, 0]),               // SETLINECAP
            wmf_escape(9999, &[0, 0]),             // unknown
            wmf_escape(15, &embedded_emf),
            // ByteCount past the record data.
            wmf_record(0x0626, &[15, 0, 100, 0, 1, 2]),
            // No ByteCount field at all.
            wmf_record(0x0626, &[15, 0]),
        ] {
            let mut mixed = wmf_stretch_dib(&dib_2x1(), 2, 1);
            mixed.extend_from_slice(&escape);
            assert!(decode_to_rgb24(&wrap_wmf(&mixed)).is_none());
        }
        // EMF EMR_GDICOMMENT (70): data size, then data.
        let emf_comment = |data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let public_comment = |id: u32| {
            let mut data = 0x4349_4447u32.to_le_bytes().to_vec(); // "GDIC"
            data.extend_from_slice(&id.to_le_bytes());
            emf_comment(&data)
        };
        // EMR_EXTESCAPE (106): iEscape, cjIn, data.
        let emf_ext_escape = |function: u32, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&106u32.to_le_bytes());
            v.extend_from_slice(&((16 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&function.to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let mut records = emf_stretch_dibits(&dib_2x1());
        records.extend_from_slice(&emf_comment(b"plain comment\0\0\0"));
        // BEGINGROUP / ENDGROUP / UNICODE_STRING public
        // comments and an inert EXTESCAPE are skipped.
        records.extend_from_slice(&public_comment(2));
        records.extend_from_slice(&public_comment(3));
        records.extend_from_slice(&public_comment(0x40));
        records.extend_from_slice(&emf_ext_escape(8, &[25, 0, 0, 0]));
        let decoded = decode_to_rgb24(&wrap_emf(&records)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        // A bare embedded-WMF public comment (no Version/WMF
        // buffer) and a bare
        // multiformats comment (no OutputRect/formats) are
        // malformed, an unknown public comment may draw, and
        // DRAWESCAPE (105) /
        // NAMEDESCAPE (110) pass arbitrary driver data: all
        // fail cleanly, as does a drawing EXTESCAPE.
        let mut draw_escape = emf_ext_escape(8, &[25, 0, 0, 0]);
        draw_escape[0..4].copy_from_slice(&105u32.to_le_bytes());
        let mut named_escape = emf_ext_escape(8, &[25, 0, 0, 0]);
        named_escape[0..4].copy_from_slice(&110u32.to_le_bytes());
        for escape in [
            public_comment(0x8000_0001), // WINDOWS_METAFILE
            public_comment(0x4000_0004), // MULTIFORMATS
            public_comment(0x1234_5678), // unknown public id
            emf_ext_escape(25, &[0u8; 12]),
            draw_escape,
            named_escape,
        ] {
            let mut mixed = emf_stretch_dibits(&dib_2x1());
            mixed.extend_from_slice(&escape);
            assert!(decode_to_rgb24(&wrap_emf(&mixed)).is_none());
        }
    }

    /// EMR_COMMENT_MULTIFORMATS (MS-EMF 2.3.3.4.3): the
    /// embedded-EMF definition (ENHMETA_SIGNATURE) plays into
    /// OutputRect even when an EPS definition is preferred
    /// first; EPS-only, unknown signatures and malformed
    /// format tables fail cleanly. The EMF+ MultiFormat
    /// records (0x4005..0x4007) are reserved and fail too.
    #[test]
    fn decode_to_rgb24_metafile_multiformats() {
        let embedded = wrap_emf(&emf_stretch_dibits(&dib_2x1()));
        let eps = b"%!PS-Adobe-3.0 EPSF-3.0\n%%EOF\n".to_vec();
        // formats: (signature, version, blob); blobs follow the
        // header, padded to a dword boundary, offData measured
        // from the CommentIdentifier.
        let multiformats = |rect: [i32; 4], formats: &[(u32, u32, &[u8])]| {
            let mut data = Vec::new();
            data.extend_from_slice(&0x4349_4447u32.to_le_bytes());
            data.extend_from_slice(&0x4000_0004u32.to_le_bytes());
            for n in rect {
                data.extend_from_slice(&n.to_le_bytes());
            }
            data.extend_from_slice(&(formats.len() as u32).to_le_bytes());
            let mut off = 28 + formats.len() * 16;
            for (sig, version, blob) in formats {
                for n in [*sig, *version, blob.len() as u32, off as u32] {
                    data.extend_from_slice(&n.to_le_bytes());
                }
                off += (blob.len() + 3) & !3;
            }
            for (_, _, blob) in formats {
                data.extend_from_slice(blob);
                while data.len() % 4 != 0 {
                    data.push(0);
                }
            }
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        const ENHMETA: u32 = 0x464D_4520;
        const EPS: u32 = 0x4653_5045;
        let mut want = vec![0u8; 4 * 3 * 3];
        want[15..21].copy_from_slice(&[10, 20, 30, 200, 100, 50]);
        // Embedded EMF alone, OutputRect covering the canvas.
        let rec = multiformats([0, 0, 4, 3], &[(ENHMETA, 0, &embedded)]);
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        assert_eq!(decoded.rgb24, want);
        // EPS preferred first: the EMF definition still plays.
        let rec = multiformats([0, 0, 4, 3], &[(EPS, 1, &eps), (ENHMETA, 0, &embedded)]);
        assert_eq!(decode_to_rgb24(&wrap_emf(&rec)).unwrap().rgb24, want);
        // OutputRect offset past the canvas edge clips: the
        // embedded row 1 lands on canvas row 2, columns 2..4.
        let rec = multiformats([1, 1, 5, 4], &[(ENHMETA, 0, &embedded)]);
        let mut want = vec![0u8; 4 * 3 * 3];
        want[(2 * 4 + 2) * 3..(2 * 4 + 2) * 3 + 6].copy_from_slice(&[10, 20, 30, 200, 100, 50]);
        assert_eq!(decode_to_rgb24(&wrap_emf(&rec)).unwrap().rgb24, want);
        // EPS-only, unknown signature, empty/degenerate rect,
        // zero formats, and a truncated format table all fail.
        for rec in [
            multiformats([0, 0, 4, 3], &[(EPS, 1, &eps)]),
            multiformats([0, 0, 4, 3], &[(0x1234_5678, 0, &embedded)]),
            multiformats([0, 0, 0, 3], &[(ENHMETA, 0, &embedded)]),
            multiformats([4, 3, 0, 0], &[(ENHMETA, 0, &embedded)]),
            multiformats([0, 0, 4, 3], &[]),
        ] {
            assert!(decode_to_rgb24(&wrap_emf(&rec)).is_none());
        }
        // offData into the header, unaligned offData, and
        // SizeData past the record all fail.
        let good = multiformats([0, 0, 4, 3], &[(ENHMETA, 0, &embedded)]);
        for (off, size) in [(8u32, embedded.len() as u32), (45, 8), (44, u32::MAX)] {
            let mut bad = good.clone();
            // EmrFormat[0] SizeData/offData in the comment data.
            bad[12 + 28 + 8..12 + 28 + 12].copy_from_slice(&size.to_le_bytes());
            bad[12 + 28 + 12..12 + 28 + 16].copy_from_slice(&off.to_le_bytes());
            assert!(decode_to_rgb24(&wrap_emf(&bad)).is_none());
        }
        // EMF+ MultiFormatStart/Section/End are reserved
        // (MS-EMFPLUS RecordType): a stream carrying one fails.
        let plus = |kind: u16, data: &[u32]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes());
            v.extend_from_slice(&((12 + data.len() * 4) as u32).to_le_bytes());
            v.extend_from_slice(&((data.len() * 4) as u32).to_le_bytes());
            for n in data {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        for kind in [0x4005u16, 0x4006, 0x4007] {
            let mut stream = plus(0x4001, &[0xDBC0_1002, 1, 96, 96]);
            stream.extend_from_slice(&plus(kind, &[]));
            stream.extend_from_slice(&plus(0x4002, &[]));
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(&stream);
            let mut rec = Vec::new();
            rec.extend_from_slice(&70u32.to_le_bytes());
            rec.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            rec.extend_from_slice(&(data.len() as u32).to_le_bytes());
            rec.extend_from_slice(&data);
            assert!(decode_to_rgb24(&wrap_emf(&rec)).is_none());
        }
    }

    /// EMR_COMMENT_WINDOWS_METAFILE (MS-EMF 2.3.3.4.4): the
    /// record carries an embedded WMF but no output rectangle;
    /// it is the archival copy a WMF-to-EMF conversion keeps
    /// for round-tripping, and playback draws the converted
    /// EMF records around it, not the comment. A well-formed
    /// comment is therefore inert (never double-drawn), while
    /// a malformed one fails cleanly.
    #[test]
    fn decode_to_rgb24_metafile_windows_metafile_comment() {
        // data: CommentIdentifier, PublicCommentIdentifier,
        // Version, Reserved, Checksum, Flags, WinMetafileSize,
        // WinMetafile.
        let comment = |version: u16, wmf: &[u8]| {
            let mut data = Vec::new();
            data.extend_from_slice(&0x4349_4447u32.to_le_bytes());
            data.extend_from_slice(&0x8000_0001u32.to_le_bytes());
            data.extend_from_slice(&version.to_le_bytes());
            data.extend_from_slice(&0u16.to_le_bytes()); // Reserved
            data.extend_from_slice(&0u32.to_le_bytes()); // Checksum
            data.extend_from_slice(&0u32.to_le_bytes()); // Flags
            data.extend_from_slice(&(wmf.len() as u32).to_le_bytes());
            data.extend_from_slice(wmf);
            while data.len() % 4 != 0 {
                data.push(0);
            }
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let placeable = wrap_wmf(&wmf_stretch_dib(&dib_2x1(), 2, 1));
        let bare = placeable[22..].to_vec();
        let mut want = vec![0u8; 4 * 3 * 3];
        want[15..21].copy_from_slice(&[10, 20, 30, 200, 100, 50]);
        // Comment plus the converted drawing record: exactly
        // the drawing record's pixels, no second copy blitted
        // from the embedded WMF.
        for wmf in [&placeable, &bare] {
            let mut records = comment(0x0300, wmf);
            records.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
            let decoded = decode_to_rgb24(&wrap_emf(&records)).unwrap();
            assert_eq!((decoded.width, decoded.height), (4, 3));
            assert_eq!(decoded.rgb24, want);
        }
        // Comment alone draws nothing, so it stays under the
        // standing no-drawing-operation rule: decode None,
        // never a fabricated blank or the embedded image.
        assert!(decode_to_rgb24(&wrap_emf(&comment(0x0300, &bare))).is_none());
        // Reserved/Flags MUST be ignored and the Checksum
        // algorithm is unspecified, so none of them gate.
        let mut rec = comment(0x0300, &bare);
        rec[12 + 10..12 + 12].copy_from_slice(&0xFFFFu16.to_le_bytes());
        rec[12 + 12..12 + 16].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        rec[12 + 16..12 + 20].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        let mut records = rec;
        records.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
        assert_eq!(decode_to_rgb24(&wrap_emf(&records)).unwrap().rgb24, want);
        // METAVERSION100 (no DIB support) is equally inert.
        let mut old = bare.clone();
        old[4..6].copy_from_slice(&0x0100u16.to_le_bytes());
        let mut records = comment(0x0100, &old);
        records.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
        assert_eq!(decode_to_rgb24(&wrap_emf(&records)).unwrap().rgb24, want);
        // Malformed: unknown Version, Version disagreeing with
        // the embedded header, garbage instead of a WMF header.
        for rec in [
            comment(0x0200, &bare),
            comment(0x0100, &bare),
            comment(0x0300, &[0xABu8; 40]),
            comment(0x0300, &[]),
        ] {
            let mut records = rec;
            records.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
            assert!(decode_to_rgb24(&wrap_emf(&records)).is_none());
        }
        // WinMetafileSize past the record, and trailing garbage
        // beyond dword alignment padding, both fail.
        let good = comment(0x0300, &bare);
        let mut bad = good.clone();
        bad[12 + 20..12 + 24].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_to_rgb24(&wrap_emf(&bad)).is_none());
        let mut bad = comment(0x0300, &bare[..bare.len() - 8]);
        bad.extend_from_slice(&[0u8; 8]);
        let size = bad.len() as u32;
        bad[4..8].copy_from_slice(&size.to_le_bytes());
        let data_len = (bad.len() - 12) as u32;
        bad[8..12].copy_from_slice(&data_len.to_le_bytes());
        assert!(decode_to_rgb24(&wrap_emf(&bad)).is_none());
    }

    /// EMF+ subset (ENG-4): header, solid brush/pen objects,
    /// Clear, FillRects/DrawRects/FillEllipse/DrawLines/
    /// FillPolygon and world/page transforms rasterize inside
    /// the EMF header canvas; the GDI fallback records of a
    /// dual metafile are not played over the EMF+ content
    /// (only GDI records after EmfPlusGetDC are), and records
    /// or objects outside the subset (text, a degenerate
    /// gradient brush) fail the decode cleanly
    /// (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus() {
        // One EMF+ record: type, flags, size, data size, data.
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        // EMR_GDICOMMENT carrying "EMF+" plus EMF+ records.
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Brush object 0: solid ARGB (17,34,51). Pen object 1:
        // width 1 world unit, solid ARGB (200,0,0).
        let brush = plus(0x4008, 0x0100, &dwords(&[0xDBC0_1002, 0, 0xFF11_2233]));
        let mut pen_data = dwords(&[0xDBC0_1002, 0, 0, 0]);
        pen_data.extend_from_slice(&floats(&[1.0]));
        pen_data.extend_from_slice(&dwords(&[0, 0xFFC8_0000]));
        let pen = plus(0x4008, 0x0201, &pen_data);
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        // FillRects, compressed rect (1,0,2,2) with brush 0.
        let mut fill_rects_data = dwords(&[0, 1]);
        for n in [1i16, 0, 2, 2] {
            fill_rects_data.extend_from_slice(&n.to_le_bytes());
        }
        let fill_rects = plus(0x400A, 0x4000, &fill_rects_data);
        // DrawRects, compressed rect (0,2,3,1) with pen 1.
        let mut draw_rects_data = dwords(&[1]);
        for n in [0i16, 2, 3, 1] {
            draw_rects_data.extend_from_slice(&n.to_le_bytes());
        }
        let draw_rects = plus(0x400B, 0x4001, &draw_rects_data);
        // FillEllipse, inline ARGB (0,200,0), rect (3,0,1,1).
        let mut ellipse_data = dwords(&[0xFF00_C800]);
        ellipse_data.extend_from_slice(&floats(&[3.0, 0.0, 1.0, 1.0]));
        let fill_ellipse = plus(0x400E, 0x8000, &ellipse_data);
        // DrawLines with pen 1: (3,1) -> (3,3), endpoint excluded.
        let mut lines_data = dwords(&[2]);
        lines_data.extend_from_slice(&floats(&[3.0, 1.0, 3.0, 3.0]));
        let draw_lines = plus(0x400D, 0x0001, &lines_data);
        // FillPolygon, inline ARGB (0,0,200), the unit square
        // at (0,1).
        let mut polygon_data = dwords(&[0xFF00_00C8, 4]);
        polygon_data.extend_from_slice(&floats(&[0.0, 1.0, 1.0, 1.0, 1.0, 2.0, 0.0, 2.0]));
        let fill_polygon = plus(0x400C, 0x8000, &polygon_data);
        // Translate the world transform by (1,0), then fill
        // the compressed rect (2,2,1,1) inline (0,200,200):
        // it lands on device pixel (3,2).
        let translate = plus(0x402A, 0, &floats(&[1.0, 0.0, 0.0, 1.0, 1.0, 0.0]));
        let mut moved_data = dwords(&[0xFF00_C8C8, 1]);
        for n in [2i16, 2, 1, 1] {
            moved_data.extend_from_slice(&n.to_le_bytes());
        }
        let moved = plus(0x400A, 0xC000, &moved_data);
        let eof = plus(0x4002, 0, &[]);
        let mut stream = Vec::new();
        for rec in [
            &header,
            &brush,
            &pen,
            &clear,
            &fill_rects,
            &draw_rects,
            &fill_ellipse,
            &draw_lines,
            &fill_polygon,
            &translate,
            &moved,
            &eof,
        ] {
            stream.extend_from_slice(rec);
        }
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let px = |x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [decoded.rgb24[i], decoded.rgb24[i + 1], decoded.rgb24[i + 2]]
        };
        assert_eq!(px(0, 0), [255, 255, 255]); // Clear
        assert_eq!(px(1, 0), [17, 34, 51]); // FillRects brush object
        assert_eq!(px(2, 1), [17, 34, 51]);
        assert_eq!(px(3, 0), [0, 200, 0]); // FillEllipse inline
        assert_eq!(px(0, 1), [0, 0, 200]); // FillPolygon inline
        assert_eq!(px(3, 1), [200, 0, 0]); // DrawLines pen object
        assert_eq!(px(0, 2), [200, 0, 0]); // DrawRects pen object
        assert_eq!(px(2, 2), [200, 0, 0]);
        assert_eq!(px(3, 2), [0, 200, 200]); // world-translated fill
                                             // Page transform: unit Pixel (2) at scale 2 doubles
                                             // the filled rect.
        let mut stream = header.clone();
        stream.extend_from_slice(&plus(0x4030, 2, &floats(&[2.0])));
        let mut data = dwords(&[0xFF11_2233, 1]);
        for n in [0i16, 0, 1, 1] {
            data.extend_from_slice(&n.to_le_bytes());
        }
        stream.extend_from_slice(&plus(0x400A, 0xC000, &data));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(&decoded.rgb24[0..6], &[17, 34, 51, 17, 34, 51]);
        assert_eq!(&decoded.rgb24[12..18], &[17, 34, 51, 17, 34, 51]);
        // A GDI fallback rectangle after the EMF+ content is
        // not played; the same rectangle after EmfPlusGetDC
        // is. EMR_RECTANGLE (43): bounds, then the rect.
        let mut gdi_rect = Vec::new();
        gdi_rect.extend_from_slice(&43u32.to_le_bytes());
        gdi_rect.extend_from_slice(&40u32.to_le_bytes());
        for n in [0i32, 0, 4, 3, 0, 0, 4, 3] {
            gdi_rect.extend_from_slice(&n.to_le_bytes());
        }
        let mut records = comment(&stream);
        records.extend_from_slice(&gdi_rect);
        let decoded = decode_to_rgb24(&wrap_emf(&records)).unwrap();
        assert_eq!(&decoded.rgb24[24..27], &[0, 0, 0]); // untouched
        let mut stream2 = header.clone();
        stream2.extend_from_slice(&plus(0x4004, 0, &[])); // GetDC
        let mut records = comment(&stream2);
        records.extend_from_slice(&gdi_rect);
        let decoded = decode_to_rgb24(&wrap_emf(&records)).unwrap();
        assert_eq!(&decoded.rgb24[15..18], &[255, 255, 255]); // GDI fill
                                                              // Outside the subset: DrawString and a gradient
                                                              // brush object used by a fill fail cleanly
                                                              // instead of drawing something wrong.
        for bad in [plus(0x401C, 0, &dwords(&[0, 0, 0, 0])), {
            let mut s = plus(
                0x4008,
                0x0100,
                &dwords(&[0xDBC0_1002, 4, 0, 0, 0, 0, 0, 0, 0, 0]),
            );
            s.extend_from_slice(&fill_rects);
            s
        }] {
            let mut stream = header.clone();
            stream.extend_from_slice(&bad);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ alpha compositing (ENG-4): a solid brush/pen
    /// colour below alpha 255 (inline, brush object, pen
    /// embedded brush) composites source-over onto the
    /// opaque canvas, `src*a/255 + dst*(255-a)/255` per
    /// channel rounded to nearest; stacked alpha fills
    /// blend in record order, alpha 0 paints nothing, a
    /// wide alpha pen blends each covered pixel once
    /// despite overlapping stamps, and
    /// CompositingMode SourceCopy overwrites instead.
    /// Hatch and linear-gradient alpha composite the same
    /// way; Clear writes its RGB outright (alpha untracked
    /// on the opaque raster).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_alpha() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        // FillRects one compressed rect, inline ARGB (S flag)
        // or brush object 0.
        let fill = |argb: Option<u32>, rect: [i16; 4]| {
            let mut data = dwords(&[argb.unwrap_or(0), 1]);
            for n in rect {
                data.extend_from_slice(&n.to_le_bytes());
            }
            plus(0x400A, if argb.is_some() { 0xC000 } else { 0x4000 }, &data)
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let mut stream = header.clone();
        stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]))); // Clear white
                                                                             // Brush object 0: alpha-128 red; pen object 1: width
                                                                             // 3, alpha-128 black.
        stream.extend_from_slice(&plus(
            0x4008,
            0x0100,
            &dwords(&[0xDBC0_1002, 0, 0x80C8_0000]),
        ));
        let mut pen_data = dwords(&[0xDBC0_1002, 0, 0, 0]);
        pen_data.extend_from_slice(&floats(&[3.0]));
        pen_data.extend_from_slice(&dwords(&[0, 0x8000_0000]));
        stream.extend_from_slice(&plus(0x4008, 0x0201, &pen_data));
        stream.extend_from_slice(&fill(Some(0x8000_0000), [0, 0, 1, 1])); // inline alpha black
        stream.extend_from_slice(&fill(None, [1, 0, 1, 1])); // brush-object alpha red
        stream.extend_from_slice(&fill(Some(0x8000_00C8), [1, 0, 1, 1])); // alpha blue over it
        stream.extend_from_slice(&fill(Some(0x0000_C800), [2, 0, 1, 1])); // alpha 0: nothing
                                                                          // Wide alpha pen along the bottom row: overlapping
                                                                          // stamps must blend each pixel only once.
        let mut lines = dwords(&[2]);
        lines.extend_from_slice(&floats(&[0.0, 2.0, 3.0, 2.0]));
        stream.extend_from_slice(&plus(0x400D, 0x0001, &lines));
        // SourceCopy overwrites; back to SourceOver blends.
        stream.extend_from_slice(&plus(0x4023, 1, &[]));
        stream.extend_from_slice(&fill(Some(0x8000_0000), [3, 0, 1, 1]));
        stream.extend_from_slice(&plus(0x4023, 0, &[]));
        stream.extend_from_slice(&fill(Some(0x80FF_FFFF), [3, 0, 1, 1]));
        stream.extend_from_slice(&plus(0x4002, 0, &[]));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        let px = |x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [decoded.rgb24[i], decoded.rgb24[i + 1], decoded.rgb24[i + 2]]
        };
        // (0*128 + 255*127 + 127) / 255 = 127.
        assert_eq!(px(0, 0), [127, 127, 127]); // inline alpha fill
                                               // Red over white, then blue over that, in order.
        assert_eq!(px(1, 0), [113, 63, 164]); // stacked alpha fills
        assert_eq!(px(2, 0), [255, 255, 255]); // alpha 0
        assert_eq!(px(1, 1), [127, 127, 127]); // wide alpha pen, once
        assert_eq!(px(1, 2), [127, 127, 127]);
        // SourceCopy wrote black, then SourceOver alpha
        // white blended over it: 128, not white.
        assert_eq!(px(3, 0), [128, 128, 128]);
        // Alpha hatch: Horizontal fore alpha-128 black on
        // opaque white back, over a white Clear — the fore
        // row blends to 127, the back row stays white.
        let mut stream = header.clone();
        stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0xFFFF_FFFF])));
        stream.extend_from_slice(&plus(
            0x4008,
            0x0100,
            &dwords(&[0xDBC0_1002, 1, 0, 0x8000_0000, 0xFFFF_FFFF]),
        ));
        stream.extend_from_slice(&fill(None, [0, 0, 2, 2]));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        let px = |x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        assert_eq!(px(0, 0), [127, 127, 127]);
        assert_eq!(px(0, 1), [255, 255, 255]);
        // Alpha linear gradient: alpha-128 black to
        // alpha-128 white, Clamp over x 0.5..3.5, on white.
        let mut stream = header.clone();
        stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0xFFFF_FFFF])));
        let mut data = dwords(&[0xDBC0_1002, 4, 0, 4]);
        data.extend_from_slice(&floats(&[0.5, 0.0, 3.0, 0.0]));
        data.extend_from_slice(&dwords(&[0x8000_0000, 0x80FF_FFFF, 0, 0]));
        stream.extend_from_slice(&plus(0x4008, 0x0100, &data));
        stream.extend_from_slice(&fill(None, [0, 0, 4, 1]));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        let px = |x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        assert_eq!(
            [px(0, 0), px(1, 0), px(2, 0), px(3, 0)],
            [
                [127, 127, 127],
                [170, 170, 170],
                [212, 212, 212],
                [255, 255, 255]
            ]
        );
        // Alpha Clear overwrites the RGB outright.
        let mut stream = header.clone();
        stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0xFFFF_FFFF])));
        stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0x80FF_0000])));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(&img.rgb24[..3], &[255, 0, 0]);
    }

    /// EMF+ dashed pen (ENG-4): PenData optional data with a
    /// LineStyle (Dash/Dot/DashDot/DashDotDot/Custom) and
    /// EmfPlusDashedLineData rasterizes, dash/space lengths
    /// being multiples of the pen width (space = width, dot
    /// = width, dash = 2*width) and gaps leaving the
    /// background untouched. Default-valued cap/join/miter
    /// optional fields are walked over; an unknown
    /// DashedLineCap or an odd custom pattern stays
    /// unsupported and fails cleanly if used (AC27).
    /// DashOffset/join/alignment have their own fixture.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_dashed_pen() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFF00_C800])); // green
                                                              // Pen object 0 from flags/width/optional data/ARGB,
                                                              // then DrawLines (0,1) -> (16,1) on a 16x3 canvas.
                                                              // Returns row 1, or None when the decode fails.
        let row = |flags: u32, width: f32, optional: &[u8], argb: u32| {
            let mut pen_data = dwords(&[0xDBC0_1002, 0, flags, 0]);
            pen_data.extend_from_slice(&floats(&[width]));
            pen_data.extend_from_slice(optional);
            pen_data.extend_from_slice(&dwords(&[0, argb]));
            let mut lines_data = dwords(&[2]);
            lines_data.extend_from_slice(&floats(&[0.0, 1.0, 16.0, 1.0]));
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4008, 0x0200, &pen_data));
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(&plus(0x400D, 0x0000, &lines_data));
            let mut img = wrap_emf(&comment(&stream));
            img[16..20].copy_from_slice(&15i32.to_le_bytes()); // rclBounds right
            let decoded = decode_to_rgb24(&img)?;
            assert_eq!((decoded.width, decoded.height), (16, 3));
            Some(
                (0..16)
                    .map(|x| {
                        let i = (16 + x) * 3;
                        [decoded.rgb24[i], decoded.rgb24[i + 1], decoded.rgb24[i + 2]]
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let (red, green, blue) = ([200, 0, 0], [0, 200, 0], [0, 0, 200]);
        let pattern = |on: [u8; 3], runs: &[usize]| {
            let mut v = Vec::new();
            let mut i = 0;
            while v.len() < 16 {
                v.extend(std::iter::repeat_n(
                    if i % 2 == 0 { on } else { green },
                    runs[i % runs.len()],
                ));
                i += 1;
            }
            v.truncate(16);
            v
        };
        // LineStyle Dash (1), width 1: 2 on, 1 gap, gaps
        // keep the green Clear colour (transparent, no bk).
        assert_eq!(
            row(0x20, 1.0, &dwords(&[1]), 0xFFC8_0000),
            Some(pattern(red, &[2, 1]))
        );
        // Dot (2) and DashDotDot (4), width 1.
        assert_eq!(
            row(0x20, 1.0, &dwords(&[2]), 0xFFC8_0000),
            Some(pattern(red, &[1, 1]))
        );
        assert_eq!(
            row(0x20, 1.0, &dwords(&[4]), 0xFFC8_0000),
            Some(pattern(red, &[2, 1, 1, 1, 1, 1]))
        );
        // Custom (5) pattern {2, 1} at width 2: runs scale
        // by the pen width, 4 on, 2 gap.
        let mut optional = dwords(&[5]);
        optional.extend_from_slice(&dwords(&[2]));
        optional.extend_from_slice(&floats(&[2.0, 1.0]));
        assert_eq!(
            row(0x120, 2.0, &optional, 0xFF00_00C8),
            Some(pattern(blue, &[4, 2]))
        );
        // Default StartCap/EndCap/Join/MiterLimit fields
        // before LineStyle are walked over.
        let mut optional = dwords(&[0, 0, 0]);
        optional.extend_from_slice(&floats(&[10.0]));
        optional.extend_from_slice(&dwords(&[1]));
        assert_eq!(
            row(0x3E, 1.0, &optional, 0xFFC8_0000),
            Some(pattern(red, &[2, 1]))
        );
        // Unsupported optional data fails cleanly: an
        // unknown DashedLineCap, an odd custom pattern.
        assert_eq!(row(0x60, 1.0, &dwords(&[1, 1]), 0xFFC8_0000), None);
        let mut optional = dwords(&[5, 3]);
        optional.extend_from_slice(&floats(&[2.0, 1.0, 1.0]));
        assert_eq!(row(0x120, 1.0, &optional, 0xFFC8_0000), None);
    }

    /// EMF+ non-default optional pen data (ENG-4):
    /// DashOffset shifts the dash pattern (positive shifts
    /// the first dash forward, in pen-width multiples like
    /// the dash runs), Join Bevel/Round/MiterClipped cuts
    /// the outer corner of a polyline vertex (a Miter join
    /// past its MiterLimit bevels), and PenAlignment
    /// Inset/Outset/Left/Right offsets the stroke by half
    /// the pen width. Anchor caps, an anisotropic pen
    /// transform, compound lines and custom caps stay
    /// unsupported and fail cleanly if used (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_pen_optional_data() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFF00_C800])); // green
                                                              // Red pen object 0 (flags/width/optional data), Clear,
                                                              // then one draw record, on a 16x12 canvas.
        let draw = |flags: u32, width: f32, optional: &[u8], record: &[u8]| {
            let mut pen_data = dwords(&[0xDBC0_1002, 0, flags, 0]);
            pen_data.extend_from_slice(&floats(&[width]));
            pen_data.extend_from_slice(optional);
            pen_data.extend_from_slice(&dwords(&[0, 0xFFC8_0000]));
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4008, 0x0200, &pen_data));
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(record);
            let mut img = wrap_emf(&comment(&stream));
            img[16..20].copy_from_slice(&15i32.to_le_bytes());
            img[20..24].copy_from_slice(&11i32.to_le_bytes());
            let decoded = decode_to_rgb24(&img)?;
            assert_eq!((decoded.width, decoded.height), (16, 12));
            Some(decoded)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 16 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let (red, green) = ([200, 0, 0], [0, 200, 0]);
        let lines = |points: &[(f32, f32)]| {
            let mut data = dwords(&[points.len() as u32]);
            for (x, y) in points {
                data.extend_from_slice(&floats(&[*x, *y]));
            }
            plus(0x400D, 0, &data)
        };
        let row = |img: &Rgb24Image, y: usize| (0..16).map(|x| px(img, x, y)).collect::<Vec<_>>();
        // DashOffset +1 (LineStyle Dash, width 1): the first
        // dash shifts one pixel forward, a gap comes first.
        let mut optional = dwords(&[1]);
        optional.extend_from_slice(&floats(&[1.0]));
        let img = draw(0xA0, 1.0, &optional, &lines(&[(0.0, 1.0), (16.0, 1.0)])).unwrap();
        let expected: Vec<_> = (0..16)
            .map(|x| if x % 3 == 0 { green } else { red })
            .collect();
        assert_eq!(row(&img, 1), expected);
        // DashOffset -1: the pattern starts one pixel in.
        let mut optional = dwords(&[1]);
        optional.extend_from_slice(&floats(&[-1.0]));
        let img = draw(0xA0, 1.0, &optional, &lines(&[(0.0, 1.0), (16.0, 1.0)])).unwrap();
        let expected: Vec<_> = (0..16)
            .map(|x| if x % 3 == 1 { green } else { red })
            .collect();
        assert_eq!(row(&img, 1), expected);
        // DashOffset is in pen-width multiples like the dash
        // runs: custom {2, 1} at width 2 (device runs 4/2)
        // with offset 1 shifts by two device pixels.
        let mut optional = dwords(&[5]);
        optional.extend_from_slice(&floats(&[1.0]));
        optional.extend_from_slice(&dwords(&[2]));
        optional.extend_from_slice(&floats(&[2.0, 1.0]));
        let img = draw(0x1A0, 2.0, &optional, &lines(&[(0.0, 1.0), (16.0, 1.0)])).unwrap();
        let expected: Vec<_> = (0..16)
            .map(|x| if x % 6 < 2 { green } else { red })
            .collect();
        assert_eq!(row(&img, 1), expected);
        // Join at the (5, 5) vertex of a width-7 polyline
        // turning from northbound to eastbound: the outer
        // corner is top-left. Miter keeps it, Bevel cuts
        // past the line between the outer wall ends, Round
        // keeps only the disc of radius half the width.
        let corner = lines(&[(5.0, 11.0), (5.0, 5.0), (11.0, 5.0)]);
        let joined = |join: u32, limit: Option<f32>| {
            let mut optional = dwords(&[join]);
            let mut flags = 0x08;
            if let Some(limit) = limit {
                flags |= 0x10;
                optional.extend_from_slice(&floats(&[limit]));
            }
            draw(flags, 7.0, &optional, &corner).unwrap()
        };
        let img = joined(0, None); // Miter
        assert_eq!((px(&img, 2, 2), px(&img, 2, 3)), (red, red));
        let img = joined(1, None); // Bevel
        assert_eq!(
            (px(&img, 2, 2), px(&img, 2, 3), px(&img, 3, 2)),
            (green, green, green)
        );
        let img = joined(2, None); // Round
        assert_eq!(
            (px(&img, 2, 2), px(&img, 2, 3), px(&img, 3, 2)),
            (green, red, red)
        );
        // Miter past its limit (ratio sqrt(2) > 1) bevels;
        // MiterClipped truncates the miter point instead.
        let img = joined(0, Some(1.0));
        assert_eq!((px(&img, 2, 2), px(&img, 2, 3)), (green, green));
        let img = joined(3, Some(1.2));
        assert_eq!((px(&img, 2, 2), px(&img, 2, 3)), (green, red));
        let img = joined(0, Some(10.0));
        assert_eq!(px(&img, 2, 2), red);
        // PenAlignment on a width-3 DrawRects (2,2,7,7):
        // Centre straddles the outline, Inset strokes
        // inside it, Outset outside it.
        let rect = {
            let mut data = dwords(&[1]);
            data.extend_from_slice(&floats(&[2.0, 2.0, 7.0, 7.0]));
            plus(0x400B, 0, &data)
        };
        let aligned = |alignment: u32, record: &[u8]| {
            draw(0x200, 3.0, &dwords(&[alignment]), record).unwrap()
        };
        let img = aligned(0, &rect);
        assert_eq!((px(&img, 1, 1), px(&img, 0, 0)), (red, green));
        let img = aligned(1, &rect); // Inset
        assert_eq!(
            (px(&img, 1, 1), px(&img, 2, 2), px(&img, 5, 5)),
            (green, red, green)
        );
        let img = aligned(3, &rect); // Outset
        assert_eq!((px(&img, 0, 0), px(&img, 5, 5)), (red, green));
        // Left/Right offset an open line by half the width
        // to the named side of its direction.
        let east = lines(&[(2.0, 5.0), (10.0, 5.0)]);
        let img = aligned(2, &east); // Left: north of eastbound
        assert_eq!((px(&img, 5, 3), px(&img, 5, 6)), (red, green));
        let img = aligned(4, &east); // Right: south
        assert_eq!((px(&img, 5, 7), px(&img, 5, 3)), (red, green));
        // Outset ellipse strokes outside the ellipse rect;
        // Left alignment on an ellipse is not reproduced.
        let ellipse = plus(0x400F, 0, &floats(&[4.0, 4.0, 4.0, 4.0]));
        let img = draw(0x200, 2.0, &dwords(&[3]), &ellipse).unwrap();
        assert_eq!(px(&img, 4, 2), red);
        let img = draw(0x200, 2.0, &dwords(&[1]), &ellipse).unwrap();
        assert_eq!(px(&img, 4, 2), green);
        assert!(draw(0x200, 2.0, &dwords(&[2]), &ellipse).is_none());
        // Malformed / unsupported optional data fails
        // cleanly: unknown Join or PenAlignment, a
        // non-positive MiterLimit, an infinite DashOffset,
        // an anchor StartCap, an unknown DashedLineCap, a
        // an anisotropic pen transform.
        assert!(draw(0x08, 1.0, &dwords(&[4]), &east).is_none());
        assert!(draw(0x200, 1.0, &dwords(&[5]), &east).is_none());
        assert!(draw(0x10, 1.0, &floats(&[0.0]), &east).is_none());
        assert!(draw(0x10, 1.0, &floats(&[-1.0]), &east).is_none());
        let mut optional = dwords(&[1]);
        optional.extend_from_slice(&floats(&[f32::INFINITY]));
        assert!(draw(0xA0, 1.0, &optional, &east).is_none());
        assert!(draw(0x02, 1.0, &dwords(&[0x12]), &east).is_none());
        assert!(draw(0x60, 1.0, &dwords(&[1, 1]), &east).is_none());
        assert!(draw(0x01, 1.0, &floats(&[2.0, 0.0, 0.0, 1.0, 0.0, 0.0]), &east).is_none());
    }

    /// EMF+ pen caps (ENG-4): StartCap/EndCap
    /// Flat/Square/Round/Triangle (plus SquareAnchor,
    /// sized like Square) shape the ends of an open line
    /// — flat ends at the last point, square extends half
    /// the width, round is the disc of diameter the
    /// width, triangle the isosceles triangle of base the
    /// width — and a Round/Triangle DashedLineCap paints
    /// that shape into the gap at both ends of each dash.
    /// The wider anchor caps, NoAnchor, Custom and unknown
    /// cap values stay unsupported and fail cleanly if
    /// used, as do caps on an arc outline and a
    /// dashed-line cap on a curved outline (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_pen_caps() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFF00_C800])); // green
                                                              // Red pen object 0 (flags/width/optional data),
                                                              // Clear, then one draw record, on a 16x12 canvas.
        let draw = |flags: u32, width: f32, optional: &[u8], record: &[u8]| {
            let mut pen_data = dwords(&[0xDBC0_1002, 0, flags, 0]);
            pen_data.extend_from_slice(&floats(&[width]));
            pen_data.extend_from_slice(optional);
            pen_data.extend_from_slice(&dwords(&[0, 0xFFC8_0000]));
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4008, 0x0200, &pen_data));
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(record);
            let mut img = wrap_emf(&comment(&stream));
            img[16..20].copy_from_slice(&15i32.to_le_bytes());
            img[20..24].copy_from_slice(&11i32.to_le_bytes());
            let decoded = decode_to_rgb24(&img)?;
            assert_eq!((decoded.width, decoded.height), (16, 12));
            Some(decoded)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 16 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let (red, green) = ([200, 0, 0], [0, 200, 0]);
        let lines = |points: &[(f32, f32)]| {
            let mut data = dwords(&[points.len() as u32]);
            for (x, y) in points {
                data.extend_from_slice(&floats(&[*x, *y]));
            }
            plus(0x400D, 0, &data)
        };
        // Width-5 eastbound line (4,6)-(12,6): body rows
        // 4..8. StartCap+EndCap flags 0x06.
        let east = lines(&[(4.0, 6.0), (12.0, 6.0)]);
        let capped = |start: u32, end: u32| draw(0x06, 5.0, &dwords(&[start, end]), &east).unwrap();
        // Flat: nothing past either endpoint.
        let img = capped(0, 0);
        assert_eq!(
            (
                px(&img, 3, 6),
                px(&img, 4, 6),
                px(&img, 12, 4),
                px(&img, 13, 6)
            ),
            (green, red, red, green)
        );
        // Square: half the width past each endpoint, the
        // body's rows only.
        let img = capped(1, 1);
        assert_eq!(
            (
                px(&img, 2, 4),
                px(&img, 1, 6),
                px(&img, 14, 8),
                px(&img, 15, 6),
                px(&img, 14, 3)
            ),
            (red, green, red, green, green)
        );
        // SquareAnchor start, Flat end.
        let img = capped(0x11, 0);
        assert_eq!((px(&img, 2, 6), px(&img, 13, 6)), (red, green));
        // Round: disc of diameter the width at each end.
        let img = capped(2, 2);
        assert_eq!(
            (
                px(&img, 2, 5),
                px(&img, 2, 4),
                px(&img, 3, 4),
                px(&img, 14, 6),
                px(&img, 14, 4),
                px(&img, 13, 4)
            ),
            (red, green, red, red, green, red)
        );
        // Triangle: base the width at the endpoint, apex
        // half the width past it.
        let img = capped(3, 3);
        assert_eq!(
            (
                px(&img, 2, 6),
                px(&img, 2, 5),
                px(&img, 3, 5),
                px(&img, 3, 4),
                px(&img, 14, 6),
                px(&img, 14, 5),
                px(&img, 13, 5),
                px(&img, 13, 4)
            ),
            (red, green, red, green, red, green, red, green)
        );
        // DashedLineCap on a custom {1, 1} pattern at
        // width 5 (5 on, 5 gap), line (1,6)-(15,6): the
        // first gap spans x 6..10. Flags LineStyle |
        // DashedLineCap | DashedLineData = 0x160.
        let dashed = |dash_cap: u32| {
            let mut optional = dwords(&[5, dash_cap, 2]);
            optional.extend_from_slice(&floats(&[1.0, 1.0]));
            draw(0x160, 5.0, &optional, &lines(&[(1.0, 6.0), (15.0, 6.0)])).unwrap()
        };
        // Flat dash cap: the gap stays green.
        let img = dashed(0);
        assert_eq!(
            (px(&img, 5, 6), px(&img, 6, 6), px(&img, 11, 6)),
            (red, green, red)
        );
        // Round: semicircles reach two pixels into the
        // gap on the centre row, one at the outer rows.
        let img = dashed(2);
        assert_eq!(
            (
                px(&img, 7, 4),
                px(&img, 8, 6),
                px(&img, 8, 4),
                px(&img, 9, 6),
                px(&img, 10, 4)
            ),
            (red, red, green, red, red)
        );
        // Triangle: points reach the gap centre only on
        // the centre row.
        let img = dashed(3);
        assert_eq!(
            (
                px(&img, 7, 5),
                px(&img, 7, 4),
                px(&img, 8, 6),
                px(&img, 8, 5),
                px(&img, 9, 6)
            ),
            (red, green, red, green, red)
        );
        // Unsupported caps fail cleanly: NoAnchor, the
        // wider anchors, Custom, an unknown value, an
        // unknown DashedLineCap.
        for cap in [0x10, 0x12, 0x13, 0x14, 0xFF, 4] {
            assert!(
                draw(0x02, 5.0, &dwords(&[cap]), &east).is_none(),
                "cap {cap:#x}"
            );
        }
        assert!(draw(0x04, 5.0, &dwords(&[0x12]), &east).is_none());
        assert!(draw(0x40, 5.0, &dwords(&[1]), &east).is_none());
        assert!(draw(0x40, 5.0, &dwords(&[4]), &east).is_none());
        // A square cap on a DrawArc outline and a round
        // dashed-line cap on a dashed DrawEllipse are not
        // reproduced.
        let arc = plus(0x4012, 0, &floats(&[0.0, 180.0, 2.0, 2.0, 8.0, 8.0]));
        assert!(draw(0x06, 2.0, &dwords(&[1, 1]), &arc).is_none());
        assert!(draw(0x06, 2.0, &dwords(&[0, 0]), &arc).is_some());
        let ellipse = plus(0x400F, 0, &floats(&[2.0, 2.0, 8.0, 8.0]));
        let mut optional = dwords(&[5, 2, 2]);
        optional.extend_from_slice(&floats(&[1.0, 1.0]));
        assert!(draw(0x160, 2.0, &optional, &ellipse).is_none());
    }

    /// EMF+ compound line (ENG-4): EmfPlusCompoundLineData
    /// fractions across the pen width paint parallel line
    /// stripes separated by spaces on straight figures
    /// (fraction 0 at the left of travel), including under
    /// a dash pattern and inside a square cap extension.
    /// A compound pen on a curved outline, with a
    /// non-centre alignment, or with malformed fractions
    /// (odd count, out of 0..=1, not increasing) fails
    /// cleanly if used (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_pen_compound() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFF00_C800])); // green
        let draw = |flags: u32, width: f32, optional: &[u8], record: &[u8]| {
            let mut pen_data = dwords(&[0xDBC0_1002, 0, flags, 0]);
            pen_data.extend_from_slice(&floats(&[width]));
            pen_data.extend_from_slice(optional);
            pen_data.extend_from_slice(&dwords(&[0, 0xFFC8_0000]));
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4008, 0x0200, &pen_data));
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(record);
            let mut img = wrap_emf(&comment(&stream));
            img[16..20].copy_from_slice(&15i32.to_le_bytes());
            img[20..24].copy_from_slice(&11i32.to_le_bytes());
            let decoded = decode_to_rgb24(&img)?;
            assert_eq!((decoded.width, decoded.height), (16, 12));
            Some(decoded)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 16 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let (red, green) = ([200, 0, 0], [0, 200, 0]);
        let lines = |points: &[(f32, f32)]| {
            let mut data = dwords(&[points.len() as u32]);
            for (x, y) in points {
                data.extend_from_slice(&floats(&[*x, *y]));
            }
            plus(0x400D, 0, &data)
        };
        let compound = |fractions: &[f32]| {
            let mut optional = dwords(&[fractions.len() as u32]);
            optional.extend_from_slice(&floats(fractions));
            optional
        };
        // Width-8 eastbound line (2,6)-(14,6), body rows
        // 2..9 at fractions .0625.. .9375: {0, .25, .75, 1}
        // paints the outer two rows on each side only.
        let east = lines(&[(2.0, 6.0), (14.0, 6.0)]);
        let img = draw(0x400, 8.0, &compound(&[0.0, 0.25, 0.75, 1.0]), &east).unwrap();
        let column: Vec<_> = (0..12).map(|y| px(&img, 8, y)).collect();
        let expected: Vec<_> = (0..12)
            .map(|y| {
                if (2..4).contains(&y) || (8..10).contains(&y) {
                    red
                } else {
                    green
                }
            })
            .collect();
        assert_eq!(column, expected);
        // Asymmetric {0, .5, .75, 1}: the wide stripe is
        // on the left of travel (north eastbound), and a
        // westbound line mirrors it to the south.
        let img = draw(0x400, 8.0, &compound(&[0.0, 0.5, 0.75, 1.0]), &east).unwrap();
        assert_eq!(
            (px(&img, 8, 5), px(&img, 8, 6), px(&img, 8, 8)),
            (red, green, red)
        );
        let west = lines(&[(14.0, 6.0), (2.0, 6.0)]);
        let img = draw(0x400, 8.0, &compound(&[0.0, 0.5, 0.75, 1.0]), &west).unwrap();
        assert_eq!(
            (px(&img, 8, 3), px(&img, 8, 5), px(&img, 8, 6)),
            (red, green, red)
        );
        // A stripe that starts mid-width {0.25, 0.75}
        // paints only the middle rows.
        let img = draw(0x400, 8.0, &compound(&[0.25, 0.75]), &east).unwrap();
        assert_eq!(
            (
                px(&img, 8, 3),
                px(&img, 8, 4),
                px(&img, 8, 7),
                px(&img, 8, 8)
            ),
            (green, red, red, green)
        );
        // Compound under a dash pattern (LineStyle Dash,
        // width 2: 4 on, 2 gap; flags 0x420) and inside a
        // square cap extension (StartCap/EndCap Square,
        // flags 0x406): the space rows stay green there too.
        let mut optional = dwords(&[1]);
        optional.extend_from_slice(&compound(&[0.0, 0.5]));
        let img = draw(0x420, 2.0, &optional, &lines(&[(0.0, 6.0), (16.0, 6.0)])).unwrap();
        assert_eq!(
            (px(&img, 1, 5), px(&img, 1, 6), px(&img, 5, 5)),
            (red, green, green)
        );
        let mut optional = dwords(&[1, 1]);
        optional.extend_from_slice(&compound(&[0.0, 0.25, 0.75, 1.0]));
        let img = draw(0x406, 8.0, &optional, &east).unwrap();
        assert_eq!(
            (
                px(&img, 0, 2),
                px(&img, 0, 5),
                px(&img, 15, 9),
                px(&img, 15, 6)
            ),
            (red, green, red, green)
        );
        // Malformed / unsupported compound data fails
        // cleanly: odd or zero count, a fraction outside
        // 0..=1, equal or decreasing fractions, a
        // non-centre alignment, a curved outline.
        for fractions in [
            &[0.0f32][..],
            &[0.0, 0.5, 1.0][..],
            &[-0.1, 0.5][..],
            &[0.5, 1.1][..],
            &[0.25, 0.25][..],
            &[0.75, 0.25][..],
        ] {
            assert!(
                draw(0x400, 8.0, &compound(fractions), &east).is_none(),
                "{fractions:?}"
            );
        }
        let mut optional = dwords(&[1]); // PenAlignment Inset
        optional.extend_from_slice(&compound(&[0.0, 0.25, 0.75, 1.0]));
        assert!(draw(0x600, 8.0, &optional, &east).is_none());
        let ellipse = plus(0x400F, 0, &floats(&[2.0, 2.0, 8.0, 8.0]));
        assert!(draw(0x400, 2.0, &compound(&[0.0, 0.5]), &ellipse).is_none());
        let arc = plus(0x4012, 0, &floats(&[0.0, 180.0, 2.0, 2.0, 8.0, 8.0]));
        assert!(draw(0x400, 2.0, &compound(&[0.0, 0.5]), &arc).is_none());
    }

    /// EMF+ pen transform, similarity subset (ENG-4):
    /// Pen.Transform defines an elliptical pen tip obtained
    /// by applying the matrix to the default circular tip,
    /// the translation portion ignored (Microsoft Learn,
    /// Pen.Transform). A similarity matrix (uniform scale
    /// with rotation/reflection) therefore keeps the tip
    /// circular and scales the effective pen width — and
    /// with it the dash runs, cap extensions and compound
    /// stripes, which are all width-relative. An
    /// anisotropic or sheared matrix (a truly elliptical
    /// tip), a singular matrix, or scaling the zero-width
    /// hairline fails cleanly if used (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_pen_transform() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFF00_C800])); // green
        let draw = |flags: u32, width: f32, optional: &[u8], record: &[u8]| {
            let mut pen_data = dwords(&[0xDBC0_1002, 0, flags, 0]);
            pen_data.extend_from_slice(&floats(&[width]));
            pen_data.extend_from_slice(optional);
            pen_data.extend_from_slice(&dwords(&[0, 0xFFC8_0000]));
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4008, 0x0200, &pen_data));
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(record);
            let mut img = wrap_emf(&comment(&stream));
            img[16..20].copy_from_slice(&15i32.to_le_bytes());
            img[20..24].copy_from_slice(&11i32.to_le_bytes());
            let decoded = decode_to_rgb24(&img)?;
            assert_eq!((decoded.width, decoded.height), (16, 12));
            Some(decoded)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 16 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let (red, green) = ([200, 0, 0], [0, 200, 0]);
        let lines = |points: &[(f32, f32)]| {
            let mut data = dwords(&[points.len() as u32]);
            for (x, y) in points {
                data.extend_from_slice(&floats(&[*x, *y]));
            }
            plus(0x400D, 0, &data)
        };
        let east = lines(&[(2.0, 6.0), (14.0, 6.0)]);
        // Scale 2 on a width-2 pen: effective width 4,
        // body rows 4..8 (the even-width stamp, as for a
        // plain width-4 pen).
        let img = draw(0x01, 2.0, &floats(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]), &east).unwrap();
        assert_eq!(
            (
                px(&img, 8, 3),
                px(&img, 8, 4),
                px(&img, 8, 7),
                px(&img, 8, 8)
            ),
            (green, red, red, green)
        );
        // Scale 1/2 on a width-4 pen: effective width 2,
        // body rows 5..6. A pure translation is ignored.
        let img = draw(0x01, 4.0, &floats(&[0.5, 0.0, 0.0, 0.5, 0.0, 0.0]), &east).unwrap();
        assert_eq!(
            (
                px(&img, 8, 4),
                px(&img, 8, 5),
                px(&img, 8, 6),
                px(&img, 8, 7)
            ),
            (green, red, red, green)
        );
        let img = draw(0x01, 2.0, &floats(&[1.0, 0.0, 0.0, 1.0, 5.0, -3.0]), &east).unwrap();
        assert_eq!(
            (
                px(&img, 8, 4),
                px(&img, 8, 5),
                px(&img, 8, 6),
                px(&img, 8, 7)
            ),
            (green, red, red, green)
        );
        // Rotation by 90 degrees with scale 2, reflection
        // with scale 2, and a pure 45-degree rotation all
        // keep the tip circular: same body as the plain
        // scale (width 2 -> 4, resp. width 4 unchanged).
        for (width, matrix) in [
            (2.0, [0.0, 2.0, -2.0, 0.0, 100.0, -50.0]),
            (2.0, [-2.0, 0.0, 0.0, 2.0, 0.0, 0.0]),
            (
                4.0,
                [
                    std::f32::consts::FRAC_1_SQRT_2,
                    std::f32::consts::FRAC_1_SQRT_2,
                    -std::f32::consts::FRAC_1_SQRT_2,
                    std::f32::consts::FRAC_1_SQRT_2,
                    0.0,
                    0.0,
                ],
            ),
        ] {
            let img = draw(0x01, width, &floats(&matrix), &east).unwrap();
            assert_eq!(
                (
                    px(&img, 8, 3),
                    px(&img, 8, 4),
                    px(&img, 8, 7),
                    px(&img, 8, 8)
                ),
                (green, red, red, green),
                "{matrix:?}"
            );
        }
        // Dash runs scale with the effective width:
        // LineStyle Dash (flags 0x21) at width 1 scaled by
        // 2 dashes 4 on / 2 off at device width 2.
        let mut optional = floats(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
        optional.extend_from_slice(&dwords(&[1]));
        let img = draw(0x21, 1.0, &optional, &lines(&[(0.0, 6.0), (16.0, 6.0)])).unwrap();
        assert_eq!(
            (
                px(&img, 3, 6),
                px(&img, 4, 6),
                px(&img, 6, 6),
                px(&img, 1, 5),
                px(&img, 1, 4)
            ),
            (red, green, red, red, green)
        );
        // Compound stripes span the effective width:
        // width 4 scaled by 2, fractions {0, .25, .75, 1}
        // paint rows 2..3 and 8..9 (flags 0x401).
        let mut optional = floats(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
        optional.extend_from_slice(&dwords(&[4]));
        optional.extend_from_slice(&floats(&[0.0, 0.25, 0.75, 1.0]));
        let img = draw(0x401, 4.0, &optional, &east).unwrap();
        assert_eq!(
            (
                px(&img, 8, 2),
                px(&img, 8, 5),
                px(&img, 8, 9),
                px(&img, 8, 10)
            ),
            (red, green, red, green)
        );
        // Square cap extensions reach half the effective
        // width past the endpoints (flags 0x07).
        let mut optional = floats(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
        optional.extend_from_slice(&dwords(&[1, 1]));
        let img = draw(0x07, 2.0, &optional, &lines(&[(4.0, 6.0), (12.0, 6.0)])).unwrap();
        assert_eq!(
            (
                px(&img, 1, 6),
                px(&img, 2, 6),
                px(&img, 14, 6),
                px(&img, 15, 6)
            ),
            (green, red, red, green)
        );
        // Anisotropic, sheared, singular, near-similarity
        // and huge matrices, and scaling the zero-width
        // hairline, fail cleanly.
        for matrix in [
            [2.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            [1.0, 0.0, 1.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0, 2.1, 0.0, 0.0],
            [1.0e7, 0.0, 0.0, 1.0e7, 0.0, 0.0],
        ] {
            assert!(
                draw(0x01, 2.0, &floats(&matrix), &east).is_none(),
                "{matrix:?}"
            );
        }
        assert!(draw(0x01, 0.0, &floats(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]), &east).is_none());
    }

    /// EMF+ linear gradient brush (ENG-4): BrushType 4 with
    /// BrushDataFlags 0 rasterizes for every WrapMode
    /// (Tile/TileFlipX/TileFlipY/TileFlipXY/Clamp), the
    /// gradient running from the RectF upper-left corner
    /// (StartColor) to its lower-right corner (EndColor),
    /// sampled at pixel centres and interpolated per channel
    /// rounded to nearest, under the world transform
    /// (optional data has its own fixture below). A
    /// preset-colours flag without its table, an unknown
    /// wrap mode, a degenerate rect,
    /// or a path gradient brush stays unsupported and
    /// fails cleanly if used (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_linear_gradient() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Gradient brush object 0: version, BrushType 4,
        // BrushDataFlags, WrapMode, RectF, StartColor,
        // EndColor, Reserved1, Reserved2.
        let gradient = |flags: u32, wrap: u32, rect: [f32; 4], start: u32, end: u32| {
            let mut data = dwords(&[0xDBC0_1002, 4, flags, wrap]);
            data.extend_from_slice(&floats(&rect));
            data.extend_from_slice(&dwords(&[start, end, 0, end]));
            plus(0x4008, 0x0100, &data)
        };
        // FillRects (float rect) with brush object 0.
        let fill = |rect: [f32; 4]| {
            let mut data = dwords(&[0, 1]);
            data.extend_from_slice(&floats(&rect));
            plus(0x400A, 0, &data)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let gray = |v: u8| [v, v, v];
        // Clamp, horizontal black -> white over x 0.5..3.5:
        // pixel centres land on t = 0, 1/3, 2/3, 1 exactly.
        // Tile and TileFlipX over x 0.5..2.5 repeat/mirror
        // past the end boundary (t = 0, 1/2, 1->0 or 1, 3/2).
        let mut stream = header.clone();
        stream.extend_from_slice(&gradient(
            0,
            4,
            [0.5, 0.0, 3.0, 0.0],
            0xFF00_0000,
            0xFFFF_FFFF,
        ));
        stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 1.0]));
        stream.extend_from_slice(&gradient(
            0,
            0,
            [0.5, 0.0, 2.0, 0.0],
            0xFF00_0000,
            0xFFFF_FFFF,
        ));
        stream.extend_from_slice(&fill([0.0, 1.0, 4.0, 1.0]));
        stream.extend_from_slice(&gradient(
            0,
            1,
            [0.5, 0.0, 2.0, 0.0],
            0xFF00_0000,
            0xFFFF_FFFF,
        ));
        stream.extend_from_slice(&fill([0.0, 2.0, 4.0, 1.0]));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(
            [
                px(&img, 0, 0),
                px(&img, 1, 0),
                px(&img, 2, 0),
                px(&img, 3, 0)
            ],
            [gray(0), gray(85), gray(170), gray(255)]
        );
        assert_eq!(
            [
                px(&img, 0, 1),
                px(&img, 1, 1),
                px(&img, 2, 1),
                px(&img, 3, 1)
            ],
            [gray(0), gray(128), gray(0), gray(128)]
        );
        assert_eq!(
            [
                px(&img, 0, 2),
                px(&img, 1, 2),
                px(&img, 2, 2),
                px(&img, 3, 2)
            ],
            [gray(0), gray(128), gray(255), gray(128)]
        );
        // TileFlipY / TileFlipXY, vertical black -> white
        // over y 0.5..2.5: centres land on r = 0, 1/2, 1,
        // the last mirrored back to the end colour (the
        // horizontal flip has no axis to act on).
        for wrap in [2, 3] {
            let mut stream = header.clone();
            stream.extend_from_slice(&gradient(
                0,
                wrap,
                [0.0, 0.5, 0.0, 2.0],
                0xFF00_0000,
                0xFFFF_FFFF,
            ));
            stream.extend_from_slice(&fill([0.0, 0.0, 1.0, 3.0]));
            let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            assert_eq!(
                [px(&img, 0, 0), px(&img, 0, 1), px(&img, 0, 2)],
                [gray(0), gray(128), gray(255)]
            );
        }
        // Diagonal gradient under a world translate, filled
        // through FillPolygon: rect (0.5,0,2,2), polygon
        // (0,0)-(2,1) shifted +1 in x, so device centres
        // (1.5,0.5)/(2.5,0.5) are brush-space (0.5,0.5)/
        // (1.5,0.5): s = 0/1/2, r = 1/4, t = (s+r)/2.
        let mut stream = header.clone();
        stream.extend_from_slice(&gradient(
            0,
            4,
            [0.5, 0.0, 2.0, 2.0],
            0xFF00_0000,
            0xFFFF_FFFF,
        ));
        stream.extend_from_slice(&plus(0x402A, 0, &floats(&[1.0, 0.0, 0.0, 1.0, 1.0, 0.0])));
        let mut poly = dwords(&[0, 4]);
        poly.extend_from_slice(&floats(&[0.0, 0.0, 2.0, 0.0, 2.0, 1.0, 0.0, 1.0]));
        stream.extend_from_slice(&plus(0x400C, 0, &poly));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&img, 1, 0), gray(32)); // t = 1/8
        assert_eq!(px(&img, 2, 0), gray(96)); // t = 3/8
                                              // Unsupported gradient forms fail cleanly when used:
                                              // optional-data flags, unknown wrap mode,
                                              // degenerate rect, and a path gradient (BrushType 3).
        for bad in [
            gradient(4, 4, [0.5, 0.0, 3.0, 0.0], 0xFF00_0000, 0xFFFF_FFFF),
            gradient(0, 5, [0.5, 0.0, 3.0, 0.0], 0xFF00_0000, 0xFFFF_FFFF),
            gradient(0, 4, [0.5, 0.0, 0.0, 0.0], 0xFF00_0000, 0xFFFF_FFFF),
            plus(0x4008, 0x0100, &dwords(&[0xDBC0_1002, 3, 0, 4, 0, 0, 0, 0])),
        ] {
            let mut stream = header.clone();
            stream.extend_from_slice(&bad);
            stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 1.0]));
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ linear gradient optional data (ENG-4):
    /// EmfPlusLinearGradientBrushOptionalData after the
    /// fixed BrushType 4 fields — TransformMatrix (flag
    /// 0x02), then a BlendPattern: EmfPlusBlendColors for
    /// preset colours (0x04) or one EmfPlusBlendFactors
    /// for blend factors H (0x08) / V (0x10), plus gamma
    /// correction (0x80, no data). Blend factors are the
    /// percentage of the ending colour, as
    /// LinearGradientBrush::SetBlend defines them and
    /// GDI+ records them. Preset+blend together, H+V
    /// together, unknown flags, malformed tables, alpha
    /// preset colours, and a singular transform stay
    /// unsupported and fail cleanly if used (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_linear_gradient_optional() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Gradient brush object 0, Clamp, horizontal
        // black -> white over x 0.5..3.5 (pixel centres on
        // t = 0, 1/3, 2/3, 1), with optional data appended.
        let gradient = |flags: u32, optional: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, 4, flags, 4]);
            data.extend_from_slice(&floats(&[0.5, 0.0, 3.0, 0.0]));
            data.extend_from_slice(&dwords(&[0xFF00_0000, 0xFFFF_FFFF, 0, 0xFFFF_FFFF]));
            data.extend_from_slice(optional);
            plus(0x4008, 0x0100, &data)
        };
        let fill = plus(0x400A, 0, &{
            let mut data = dwords(&[0, 1]);
            data.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 1.0]));
            data
        });
        let row = |brush: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(brush);
            stream.extend_from_slice(&fill);
            let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            [0usize, 1, 2, 3].map(|x| img.rgb24[x * 3])
        };
        // Preset colours black -> white -> black at
        // 0 / 0.5 / 1: t = 1/3 and 2/3 sit 2/3 along a leg.
        let mut preset = dwords(&[3]);
        preset.extend_from_slice(&floats(&[0.0, 0.5, 1.0]));
        preset.extend_from_slice(&dwords(&[0xFF00_0000, 0xFFFF_FFFF, 0xFF00_0000]));
        assert_eq!(row(&gradient(0x04, &preset)), [0, 170, 170, 0]);
        // Blend factors (H, then V alone): factor held at
        // 0 until t = 0.5, then rising to 1 at t = 1, so
        // t = 2/3 blends 1/3 of the ending colour.
        let mut blend = dwords(&[3]);
        blend.extend_from_slice(&floats(&[0.0, 0.5, 1.0, 0.0, 0.0, 1.0]));
        assert_eq!(row(&gradient(0x08, &blend)), [0, 0, 85, 255]);
        assert_eq!(row(&gradient(0x10, &blend)), [0, 0, 85, 255]);
        // Brush transform translating the gradient +1 in x:
        // the boundary lines move to x = 1.5 and 4.5.
        let shift = floats(&[1.0, 0.0, 0.0, 1.0, 1.0, 0.0]);
        assert_eq!(row(&gradient(0x02, &shift)), [0, 0, 85, 170]);
        // Gamma correction interpolates in gamma space:
        // 255 * t^(1/2.2) for black -> white.
        assert_eq!(row(&gradient(0x80, &[])), [0, 155, 212, 255]);
        // Combined transform + preset + gamma: shifted
        // t = 0, 0, 1/3, 2/3 through the preset legs in
        // gamma space (white leg at 2/3: 255*(2/3)^(1/2.2)).
        let mut both = shift.clone();
        both.extend_from_slice(&preset);
        assert_eq!(row(&gradient(0x02 | 0x04 | 0x80, &both)), [0, 0, 212, 212]);
        // Unsupported / malformed optional data fails
        // cleanly when the brush is used.
        let mut unsorted = dwords(&[3]);
        unsorted.extend_from_slice(&floats(&[0.0, 1.0, 0.5]));
        unsorted.extend_from_slice(&dwords(&[0xFF00_0000, 0xFFFF_FFFF, 0xFF00_0000]));
        for bad in [
            gradient(0x04 | 0x08, &preset),              // preset + blend
            gradient(0x08 | 0x10, &blend),               // H + V blend
            gradient(0x20, &[]),                         // unknown flag
            gradient(0x04, &preset[..preset.len() - 4]), // truncated
            gradient(0x04, &unsorted),                   // positions unsorted
            gradient(0x02, &floats(&[0.0; 6])),          // singular transform
            gradient(0x80, &dwords(&[0])),               // trailing data
        ] {
            let mut stream = header.clone();
            stream.extend_from_slice(&bad);
            stream.extend_from_slice(&fill);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ hatch brush (ENG-4): BrushType 1
    /// (EmfPlusHatchBrushData — HatchStyle, ForeColor,
    /// BackColor; no BrushDataFlags) rasterizes the 8x8
    /// GDI+ pattern in device space, anchored at the
    /// rendering origin (EmfPlusSetRenderingOrigin, default
    /// (0, 0)), not at the shape bounds or world transform.
    /// The diagonal styles (Forward/BackwardDiagonal,
    /// DiagonalCross) anti-alias: on-line pixels blend
    /// sqrt(2)-1/2 toward the fore colour, neighbours 1/4.
    /// Fore/back alpha composites source-over (alpha
    /// fixture). An unknown HatchStyle or a truncated
    /// brush stays unsupported and fails cleanly if used
    /// (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_hatch_brush() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Hatch brush object 0: version, BrushType 1,
        // HatchStyle, ForeColor, BackColor.
        let hatch = |style: u32, fore: u32, back: u32| {
            plus(
                0x4008,
                0x0100,
                &dwords(&[0xDBC0_1002, 1, style, fore, back]),
            )
        };
        let fill = |rect: [f32; 4]| {
            let mut data = dwords(&[0, 1]);
            data.extend_from_slice(&floats(&rect));
            plus(0x400A, 0, &data)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let gray = |v: u8| [v, v, v];
        // Horizontal (0) black on white over the whole 4x3
        // canvas: the fore line is device row 0 (period 8).
        // DiagonalCross (5) anti-aliased, then Percent50
        // (12) checkerboard, each repainting the canvas.
        let mut stream = header.clone();
        stream.extend_from_slice(&hatch(0, 0xFF00_0000, 0xFFFF_FFFF));
        stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 3.0]));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&img, 0, 0), gray(0));
        assert_eq!(px(&img, 3, 0), gray(0));
        assert_eq!(px(&img, 0, 1), gray(255));
        assert_eq!(px(&img, 3, 2), gray(255));
        let mut stream = header.clone();
        stream.extend_from_slice(&hatch(5, 0xFF00_0000, 0xFFFF_FFFF));
        stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 3.0]));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        // On-line (x == y) blends sqrt(2)-1/2 to fore,
        // adjacent pixels 1/4, the rest back colour.
        assert_eq!(
            [px(&img, 0, 0), px(&img, 1, 0), px(&img, 2, 0)],
            [gray(21), gray(191), gray(255)]
        );
        assert_eq!(
            [px(&img, 0, 1), px(&img, 1, 1), px(&img, 3, 2)],
            [gray(191), gray(21), gray(191)]
        );
        let mut stream = header.clone();
        stream.extend_from_slice(&hatch(12, 0xFF00_0000, 0xFFFF_FFFF));
        stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 3.0]));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(
            [
                px(&img, 0, 0),
                px(&img, 1, 0),
                px(&img, 0, 1),
                px(&img, 1, 1)
            ],
            [gray(0), gray(255), gray(255), gray(0)]
        );
        // Rendering origin (1, 1) shifts the pattern with
        // it: LargeGrid (4, = Cross) lines move to device
        // column 1 and row 1, even though the fill rect
        // starts at (0, 0) under a world translate.
        let mut stream = header.clone();
        stream.extend_from_slice(&hatch(4, 0xFF00_0000, 0xFFFF_FFFF));
        stream.extend_from_slice(&plus(0x401D, 0, &dwords(&[1, 1])));
        stream.extend_from_slice(&plus(0x402A, 0, &floats(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0])));
        stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 3.0]));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(
            [
                px(&img, 0, 0),
                px(&img, 1, 0),
                px(&img, 0, 1),
                px(&img, 3, 2)
            ],
            [gray(255), gray(0), gray(0), gray(255)]
        );
        // The same brush fills a polygon (every fill record
        // resolves it the same way): SolidDiamond (52)
        // fore pixels form the diamond's right half here.
        let mut stream = header.clone();
        stream.extend_from_slice(&hatch(52, 0xFF00_0000, 0xFFFF_FFFF));
        let mut poly = dwords(&[0, 4]);
        poly.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 0.0, 4.0, 3.0, 0.0, 3.0]));
        stream.extend_from_slice(&plus(0x400C, 0, &poly));
        let img = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(
            [
                px(&img, 2, 0),
                px(&img, 3, 0),
                px(&img, 1, 2),
                px(&img, 0, 2)
            ],
            [gray(255), gray(0), gray(0), gray(255)]
        );
        // Unsupported hatch forms fail cleanly when used:
        // unknown style, truncated.
        for bad in [
            hatch(53, 0xFF00_0000, 0xFFFF_FFFF),
            plus(0x4008, 0x0100, &dwords(&[0xDBC0_1002, 1, 0, 0xFF00_0000])),
        ] {
            let mut stream = header.clone();
            stream.extend_from_slice(&bad);
            stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 1.0]));
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ texture brush (ENG-4): BrushType 2
    /// (EmfPlusTextureBrushData — BrushDataFlags, WrapMode,
    /// optional transform matrix, then an EmfPlusImage)
    /// rasterizes a bitmap image (uncompressed
    /// 32bppARGB, 32bppRGB or 24bppRGB, compressed, or a
    /// metafile image — their own fixtures below),
    /// tiled/mirrored/clamped per
    /// WrapMode in image coordinates (the composed world
    /// and brush transforms inverted, pixel centres
    /// sampled nearest), alpha compositing source-over.
    /// A malformed metafile image, another
    /// pixel format, a negative stride, an unknown flag or
    /// WrapMode, a singular transform, or truncated pixel
    /// data stays unsupported and fails cleanly if used
    /// (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_texture_brush() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Texture brush object 0 over a 2x2 image: version,
        // BrushType 2, BrushDataFlags, WrapMode, the optional
        // transform, EmfPlusImage (version, Type), then
        // EmfPlusBitmap (Width, Height, Stride, PixelFormat,
        // Type) and the pixel bytes.
        #[allow(clippy::too_many_arguments)]
        let texture = |wrap: u32,
                       flags: u32,
                       transform: Option<[f32; 6]>,
                       image_type: u32,
                       format: u32,
                       bitmap_type: u32,
                       stride: i32,
                       pixels: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, 2, flags, wrap]);
            if let Some(matrix) = transform {
                data.extend_from_slice(&floats(&matrix));
            }
            data.extend_from_slice(&dwords(&[0xDBC0_1002, image_type]));
            data.extend_from_slice(&dwords(&[2, 2, stride as u32, format, bitmap_type]));
            data.extend_from_slice(pixels);
            plus(0x4008, 0x0100, &data)
        };
        // 2x2 32bppARGB (stored BGRA): red, green / blue,
        // half-alpha white.
        let argb = dwords(&[0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0x80FF_FFFF]);
        let good = |wrap: u32, transform: Option<[f32; 6]>| {
            texture(
                wrap,
                if transform.is_some() { 0x02 } else { 0 },
                transform,
                1,
                0x0026_200A,
                0,
                8,
                &argb,
            )
        };
        let fill = |rect: [f32; 4]| {
            let mut data = dwords(&[0, 1]);
            data.extend_from_slice(&floats(&rect));
            plus(0x400A, 0, &data)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let (red, green, blue, half) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [128, 128, 128]);
        // Black ground (solid brush object 0), then the
        // texture redefined into object 0 over the 4x3 canvas.
        let scene = |brush: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(
                0x4008,
                0x0100,
                &dwords(&[0xDBC0_1002, 0, 0xFF00_0000]),
            ));
            stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 3.0]));
            stream.extend_from_slice(brush);
            stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 3.0]));
            decode_to_rgb24(&wrap_emf(&comment(&stream)))
        };
        let row = |img: &Rgb24Image, y: usize| {
            [px(img, 0, y), px(img, 1, y), px(img, 2, y), px(img, 3, y)]
        };
        // Tile: repeats every 2 pixels on both axes; the
        // half-alpha white blends over the black ground.
        let img = scene(&good(0, None)).unwrap();
        assert_eq!(row(&img, 0), [red, green, red, green]);
        assert_eq!(row(&img, 1), [blue, half, blue, half]);
        assert_eq!(row(&img, 2), [red, green, red, green]);
        // TileFlipX mirrors columns, TileFlipY rows,
        // TileFlipXY both; Clamp extends the edge pixels.
        let img = scene(&good(1, None)).unwrap();
        assert_eq!(row(&img, 0), [red, green, green, red]);
        assert_eq!(row(&img, 2), [red, green, green, red]);
        let img = scene(&good(2, None)).unwrap();
        assert_eq!(row(&img, 2), [blue, half, blue, half]);
        let img = scene(&good(3, None)).unwrap();
        assert_eq!(row(&img, 2), [blue, half, half, blue]);
        let img = scene(&good(4, None)).unwrap();
        assert_eq!(row(&img, 0), [red, green, green, green]);
        assert_eq!(row(&img, 2), [blue, half, half, half]);
        // Brush transform: translate x by 1 shifts the tile;
        // scale x by 2 stretches each image column over two
        // device pixels.
        let img = scene(&good(0, Some([1.0, 0.0, 0.0, 1.0, 1.0, 0.0]))).unwrap();
        assert_eq!(row(&img, 0), [green, red, green, red]);
        let img = scene(&good(0, Some([2.0, 0.0, 0.0, 1.0, 0.0, 0.0]))).unwrap();
        assert_eq!(row(&img, 0), [red, red, green, green]);
        // 24bppRGB (BGR rows padded to stride 8) and
        // 32bppRGB (fourth byte unused, opaque even at 0).
        let bgr = [0, 0, 255, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0];
        let img = scene(&texture(0, 0, None, 1, 0x0002_1808, 0, 8, &bgr)).unwrap();
        assert_eq!(row(&img, 0), [red, green, red, green]);
        assert_eq!(row(&img, 1), [blue, green, blue, green]);
        let rgb = dwords(&[0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0x00FF_FFFF]);
        let img = scene(&texture(0, 0, None, 1, 0x0002_2009, 0, 8, &rgb)).unwrap();
        assert_eq!(row(&img, 1), [blue, [255, 255, 255], blue, [255, 255, 255]]);
        // Unsupported forms fail cleanly when used.
        for bad in [
            texture(5, 0, None, 1, 0x0026_200A, 0, 8, &argb), // WrapMode
            texture(0, 0x04, None, 1, 0x0026_200A, 0, 8, &argb), // flag
            texture(0, 0, None, 2, 0x0026_200A, 0, 8, &argb), // metafile image, malformed size
            texture(0, 0, None, 1, 0x0026_200A, 1, 8, &argb), // compressed, undecodable
            texture(0, 0, None, 1, 0x0003_0101, 0, 8, &argb), // 1bpp indexed
            texture(0, 0, None, 1, 0x000E_200B, 0, 8, &argb), // premultiplied
            texture(0, 0, None, 1, 0x0026_200A, 0, -8, &argb), // negative stride
            texture(0, 0, None, 1, 0x0026_200A, 0, 8, &argb[..8]), // truncated
            good(0, Some([0.0; 6])),                          // singular transform
        ] {
            assert!(scene(&bad).is_none());
        }
    }

    /// EMF+ path-gradient brush (ENG-4, BrushType 3):
    /// EmfPlusPathGradientBrushData (BrushDataFlags,
    /// WrapMode, CenterColor, CenterPointF, surrounding
    /// colours, BoundaryData, optional data). The subset
    /// reproduced: WrapMode Clamp, one surrounding colour
    /// (or several equal ones), a single-figure boundary
    /// path or closed-cardinal-spline boundary points,
    /// centre inside the boundary, and the optional
    /// transform / preset colours / blend factors /
    /// focus scales / gamma correction, with alpha
    /// interpolated and composited source-over. Colour is
    /// linear in the distance from the centre along the
    /// ray to the boundary (position 0 at the boundary,
    /// 1 at the centre, as preset/blend positions are
    /// defined). A tiling WrapMode, differing surrounding
    /// colours, a centre outside the boundary, preset
    /// colours with blend factors, an unknown flag, a
    /// malformed focus scale, or trailing optional bytes
    /// fails cleanly (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_path_gradient() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Boundary path: the 4x3 canvas rectangle as one
        // closed figure (start, three lines, closing line).
        let boundary_path = {
            let mut path = dwords(&[0xDBC0_1002, 4, 0]);
            path.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 0.0, 4.0, 3.0, 0.0, 3.0]));
            path.extend_from_slice(&[0, 1, 1, 0x81]);
            let mut v = dwords(&[path.len() as u32]);
            v.extend_from_slice(&path);
            v
        };
        // Boundary points: a diamond through the edge
        // midpoints (closed cardinal spline).
        let boundary_points = {
            let mut v = dwords(&[4]);
            v.extend_from_slice(&floats(&[2.0, 0.0, 4.0, 1.5, 2.0, 3.0, 0.0, 1.5]));
            v
        };
        // Brush object 0 from its variable parts; flags
        // gain BrushDataPath when the boundary is a path.
        let brush = |flags: u32,
                     wrap: u32,
                     center: u32,
                     center_point: [f32; 2],
                     surround: &[u32],
                     boundary: &[u8],
                     optional: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, 3, flags, wrap, center]);
            data.extend_from_slice(&floats(&center_point));
            data.extend_from_slice(&dwords(&[surround.len() as u32]));
            data.extend_from_slice(&dwords(surround));
            data.extend_from_slice(boundary);
            data.extend_from_slice(optional);
            plus(0x4008, 0x0100, &data)
        };
        let good = |flags: u32, optional: &[u8]| {
            brush(
                flags | 0x01,
                4,
                0xFFFF_FFFF,
                [2.0, 1.5],
                &[0xFF00_0000],
                &boundary_path,
                optional,
            )
        };
        let fill = |rect: [f32; 4]| {
            let mut data = dwords(&[0, 1]);
            data.extend_from_slice(&floats(&rect));
            plus(0x400A, 0, &data)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let row = |img: &Rgb24Image, y: usize| {
            [px(img, 0, y), px(img, 1, y), px(img, 2, y), px(img, 3, y)]
        };
        let gray = |v: u8| [v, v, v];
        // Black ground, then the gradient over the canvas.
        let scene = |brush: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(
                0x4008,
                0x0100,
                &dwords(&[0xDBC0_1002, 0, 0xFF00_0000]),
            ));
            stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 3.0]));
            stream.extend_from_slice(brush);
            stream.extend_from_slice(&fill([0.0, 0.0, 4.0, 3.0]));
            decode_to_rgb24(&wrap_emf(&comment(&stream)))
        };
        // Plain: white centre (2, 1.5), black boundary.
        // Pixel (1,1) is 0.5 from the centre on a ray
        // meeting the boundary 2 away: 3/4 toward white.
        let img = scene(&good(0, &[])).unwrap();
        assert_eq!(row(&img, 0), [gray(64), gray(85), gray(85), gray(64)]);
        assert_eq!(row(&img, 1), [gray(64), gray(191), gray(191), gray(64)]);
        assert_eq!(row(&img, 2), row(&img, 0));
        // Several equal surrounding colours collapse to one.
        let img = scene(&brush(
            0x01,
            4,
            0xFFFF_FFFF,
            [2.0, 1.5],
            &[0xFF00_0000; 4],
            &boundary_path,
            &[],
        ))
        .unwrap();
        assert_eq!(row(&img, 1), [gray(64), gray(191), gray(191), gray(64)]);
        // Boundary points (diamond spline): the middle row
        // meets the spline at the (0, 1.5) point itself.
        let img = scene(&brush(
            0,
            4,
            0xFFFF_FFFF,
            [2.0, 1.5],
            &[0xFF00_0000],
            &boundary_points,
            &[],
        ))
        .unwrap();
        assert_eq!(row(&img, 1), [gray(64), gray(191), gray(191), gray(64)]);
        // Brush transform: translate x by 1 (Clamp keeps
        // the uncovered left column at the boundary colour).
        let img = scene(&good(0x02, &floats(&[1.0, 0.0, 0.0, 1.0, 1.0, 0.0]))).unwrap();
        assert_eq!(row(&img, 1), [gray(0), gray(64), gray(191), gray(191)]);
        // Preset colours: black at the boundary, red
        // halfway, white at the centre.
        let mut optional = dwords(&[3]);
        optional.extend_from_slice(&floats(&[0.0, 0.5, 1.0]));
        optional.extend_from_slice(&dwords(&[0xFF00_0000, 0xFFFF_0000, 0xFFFF_FFFF]));
        let img = scene(&good(0x04, &optional)).unwrap();
        assert_eq!(px(&img, 0, 1), [128, 0, 0]);
        assert_eq!(px(&img, 1, 1), [255, 128, 128]);
        // Blend factors: full centre colour from halfway in.
        let mut optional = dwords(&[3]);
        optional.extend_from_slice(&floats(&[0.0, 0.5, 1.0, 0.0, 1.0, 1.0]));
        let img = scene(&good(0x08, &optional)).unwrap();
        assert_eq!(px(&img, 0, 1), gray(128));
        assert_eq!(px(&img, 1, 1), gray(255));
        // Focus scales 0.5: the inner half-size rectangle
        // is solid centre colour, the rest remaps.
        let mut optional = dwords(&[2]);
        optional.extend_from_slice(&floats(&[0.5, 0.5]));
        let img = scene(&good(0x40, &optional)).unwrap();
        assert_eq!(row(&img, 0), [gray(128), gray(170), gray(170), gray(128)]);
        assert_eq!(row(&img, 1), [gray(128), gray(255), gray(255), gray(128)]);
        // Gamma correction interpolates in gamma space.
        let img = scene(&good(0x80, &[])).unwrap();
        assert_eq!(px(&img, 0, 1), gray(136));
        assert_eq!(px(&img, 1, 1), gray(224));
        // Alpha: half-alpha white centre over black
        // boundary/ground composites source-over.
        let img = scene(&brush(
            0x01,
            4,
            0x80FF_FFFF,
            [2.0, 1.5],
            &[0xFF00_0000],
            &boundary_path,
            &[],
        ))
        .unwrap();
        assert_eq!(px(&img, 1, 1), gray(120));
        // Unsupported forms fail cleanly when used.
        let mut preset_and_blend = dwords(&[2]);
        preset_and_blend.extend_from_slice(&floats(&[0.0, 1.0]));
        preset_and_blend.extend_from_slice(&dwords(&[0xFF00_0000, 0xFFFF_FFFF]));
        let mut bad_focus = dwords(&[2]);
        bad_focus.extend_from_slice(&floats(&[0.0, 0.5]));
        for bad in [
            // Tiling WrapMode.
            brush(
                0x01,
                0,
                0xFFFF_FFFF,
                [2.0, 1.5],
                &[0xFF00_0000],
                &boundary_path,
                &[],
            ),
            // Differing surrounding colours.
            brush(
                0x01,
                4,
                0xFFFF_FFFF,
                [2.0, 1.5],
                &[0xFF00_0000, 0xFFFF_0000],
                &boundary_path,
                &[],
            ),
            // Centre outside the boundary.
            brush(
                0x01,
                4,
                0xFFFF_FFFF,
                [9.0, 1.5],
                &[0xFF00_0000],
                &boundary_path,
                &[],
            ),
            // No surrounding colour.
            brush(0x01, 4, 0xFFFF_FFFF, [2.0, 1.5], &[], &boundary_path, &[]),
            // Unknown flag (BlendFactorsV is linear-only).
            good(0x10, &[]),
            // Preset colours and blend factors together.
            good(0x0C, &preset_and_blend),
            // Focus scale outside (0, 1).
            good(0x40, &bad_focus),
            // Trailing optional bytes.
            good(0, &dwords(&[0])),
            // Singular transform.
            good(0x02, &floats(&[0.0; 6])),
        ] {
            assert!(scene(&bad).is_none());
        }
    }

    /// EMF+ DrawImage / DrawImagePoints (ENG-4): an
    /// EmfPlusImage object (ObjectTypeImage) holding a
    /// bitmap (the texture-brush subset: uncompressed
    /// 32bppARGB / 32bppRGB / 24bppRGB, positive stride,
    /// or compressed — its own fixture below)
    /// drawn scaled from SrcRect (UnitPixel) into the
    /// destination rect (float or compressed) or the
    /// three-point parallelogram (float, compressed, or
    /// relative points), sampled nearest at pixel centres
    /// under the world transform and clip, alpha
    /// source-over (SourceCopy overwrites). A malformed
    /// metafile image, another pixel format, a negative
    /// stride, truncated pixels, a malformed
    /// ImageAttributes object, a non-pixel SrcUnit, an effect, a
    /// non-nearest interpolation mode, or a SrcRect
    /// outside the image fails cleanly (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_draw_image() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Image object 0: EmfPlusImage (version, Type),
        // EmfPlusBitmap (Width, Height, Stride, PixelFormat,
        // Type), pixel bytes.
        let image = |image_type: u32, format: u32, bitmap_type: u32, stride: i32, pixels: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, image_type]);
            data.extend_from_slice(&dwords(&[2, 2, stride as u32, format, bitmap_type]));
            data.extend_from_slice(pixels);
            plus(0x4008, 0x0500, &data)
        };
        // 2x2 32bppARGB (stored BGRA): red, green / blue,
        // half-alpha white.
        let argb = dwords(&[0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0x80FF_FFFF]);
        let good_image = image(1, 0x0026_200A, 0, 8, &argb);
        // DrawImage: ImageAttributesID, SrcUnit, SrcRect,
        // RectData (float, or compressed i16 with C).
        let draw = |attr: u32, unit: u32, src: [f32; 4], dest: [f32; 4]| {
            let mut data = dwords(&[attr, unit]);
            data.extend_from_slice(&floats(&src));
            data.extend_from_slice(&floats(&dest));
            plus(0x401A, 0, &data)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let (red, green, blue, half, black) = (
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [128, 128, 128],
            [0, 0, 0],
        );
        let scene = |extra: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0xFF00_0000])));
            stream.extend_from_slice(&good_image);
            stream.extend_from_slice(extra);
            decode_to_rgb24(&wrap_emf(&comment(&stream)))
        };
        let row = |img: &Rgb24Image, y: usize| {
            [px(img, 0, y), px(img, 1, y), px(img, 2, y), px(img, 3, y)]
        };
        // Natural size at the origin; half-alpha blends
        // over the black clear.
        let img = scene(&draw(0, 2, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0])).unwrap();
        assert_eq!(row(&img, 0), [red, green, black, black]);
        assert_eq!(row(&img, 1), [blue, half, black, black]);
        assert_eq!(row(&img, 2), [black; 4]);
        // Scaled x2 horizontally, nearest.
        let img = scene(&draw(0, 2, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 4.0, 2.0])).unwrap();
        assert_eq!(row(&img, 0), [red, red, green, green]);
        assert_eq!(row(&img, 1), [blue, blue, half, half]);
        // SrcRect sub-rectangle (right column) into a
        // compressed destination rect.
        let mut data = dwords(&[0, 2]);
        data.extend_from_slice(&floats(&[1.0, 0.0, 1.0, 2.0]));
        for n in [0i16, 0, 1, 2] {
            data.extend_from_slice(&n.to_le_bytes());
        }
        let img = scene(&plus(0x401A, 0x4000, &data)).unwrap();
        assert_eq!(row(&img, 0), [green, black, black, black]);
        assert_eq!(row(&img, 1), [half, black, black, black]);
        // World translate and clip both apply.
        let mut extra = plus(0x402D, 0, &floats(&[2.0, 0.0]));
        extra.extend_from_slice(&draw(0, 2, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0]));
        let img = scene(&extra).unwrap();
        assert_eq!(row(&img, 0), [black, black, red, green]);
        let mut extra = plus(0x4032, 0, &floats(&[0.0, 0.0, 1.0, 3.0]));
        extra.extend_from_slice(&draw(0, 2, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0]));
        let img = scene(&extra).unwrap();
        assert_eq!(row(&img, 0), [red, black, black, black]);
        assert_eq!(row(&img, 1), [blue, black, black, black]);
        // SourceCopy overwrites with the half-alpha white.
        let mut extra = plus(0x4023, 1, &[]);
        extra.extend_from_slice(&draw(0, 2, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0]));
        let img = scene(&extra).unwrap();
        assert_eq!(px(&img, 1, 1), [255, 255, 255]);
        // DrawImagePoints into the parallelogram
        // (0,0) (2,0) (1,2): sheared sampling.
        let points = |flags: u16, point_data: &[u8]| {
            let mut data = dwords(&[0, 2]);
            data.extend_from_slice(&floats(&[0.0, 0.0, 2.0, 2.0]));
            data.extend_from_slice(&dwords(&[3]));
            data.extend_from_slice(point_data);
            while data.len() % 4 != 0 {
                data.push(0);
            }
            plus(0x401B, flags, &data)
        };
        let img = scene(&points(0, &floats(&[0.0, 0.0, 2.0, 0.0, 1.0, 2.0]))).unwrap();
        assert_eq!(row(&img, 0), [red, green, black, black]);
        assert_eq!(row(&img, 1), [black, blue, half, black]);
        // Relative point form of the same parallelogram.
        let img = scene(&points(0x0800, &[0, 0, 2, 0, 0xFF, 2])).unwrap();
        assert_eq!(row(&img, 0), [red, green, black, black]);
        assert_eq!(row(&img, 1), [black, blue, half, black]);
        // Unsupported forms fail cleanly.
        let full = draw(0, 2, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0]);
        for bad_image in [
            image(2, 0x0026_200A, 0, 8, &argb), // metafile image, malformed size
            image(1, 0x0026_200A, 1, 8, &argb), // compressed, undecodable
            image(1, 0x0003_0101, 0, 8, &argb), // 1bpp indexed
            image(1, 0x0026_200A, 0, -8, &argb), // negative stride
            image(1, 0x0026_200A, 0, 8, &argb[..8]), // truncated
        ] {
            let mut stream = header.clone();
            stream.extend_from_slice(&bad_image);
            stream.extend_from_slice(&full);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
        // A malformed ImageAttributes object (type 8,
        // id 1, 8 bytes instead of 24) named by the draw;
        // the well-formed subset has its own fixture.
        let mut extra = plus(0x4008, 0x0801, &dwords(&[0xDBC0_1002, 0]));
        extra.extend_from_slice(&draw(1, 2, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0]));
        assert!(scene(&extra).is_none());
        // Non-pixel SrcUnit, SrcRect outside the image,
        // degenerate destination, unknown image id.
        assert!(scene(&draw(0, 4, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0])).is_none());
        assert!(scene(&draw(0, 2, [0.0, 0.0, 3.0, 2.0], [0.0, 0.0, 2.0, 2.0])).is_none());
        assert!(scene(&draw(0, 2, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 0.0, 2.0])).is_none());
        let mut data = dwords(&[0, 2]);
        data.extend_from_slice(&floats(&[0.0, 0.0, 2.0, 2.0]));
        data.extend_from_slice(&floats(&[0.0, 0.0, 2.0, 2.0]));
        assert!(scene(&plus(0x401A, 5, &data)).is_none());
        // Effect flag on DrawImagePoints, and a bilinear
        // interpolation mode in effect for a draw.
        assert!(scene(&points(0x2000, &floats(&[0.0, 0.0, 2.0, 0.0, 1.0, 2.0]))).is_none());
        let mut extra = plus(0x4021, 3, &[]);
        extra.extend_from_slice(&full);
        assert!(scene(&extra).is_none());
    }

    /// EMF+ ImageAttributes (ENG-4): the object is exactly
    /// 24 bytes (MS-EMFPLUS 2.2.1.5: Version, Reserved1,
    /// WrapMode, ClampColor, ObjectClamp, Reserved2) — the
    /// GDI+ colour adjustments (matrix/gamma/threshold/
    /// remap) are not serialised in EMF+ at all. A draw
    /// naming one samples a SrcRect larger than the image
    /// by the WrapMode (2.1.1.34: Tile/TileFlipX/TileFlipY/
    /// TileFlipXY tile or mirror per axis, Clamp paints the
    /// ClampColor outside the image, alpha source-over);
    /// a SrcRect inside the image draws unadjusted. A
    /// malformed object (wrong length, WrapMode > 4,
    /// ObjectClamp > 1) fails cleanly when named, and is
    /// inert when not named.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_image_attributes() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Image object 0: 2x2 32bppARGB red, green / blue,
        // half-alpha white (as in the DrawImage fixture).
        let mut image_data = dwords(&[0xDBC0_1002, 1, 2, 2, 8, 0x0026_200A, 0]);
        image_data.extend_from_slice(&dwords(&[
            0xFFFF_0000,
            0xFF00_FF00,
            0xFF00_00FF,
            0x80FF_FFFF,
        ]));
        let image = plus(0x4008, 0x0500, &image_data);
        // Attributes object 1: Version, Reserved1, WrapMode,
        // ClampColor, ObjectClamp, Reserved2.
        let attrs = |wrap: u32, clamp: u32, object_clamp: u32| {
            plus(
                0x4008,
                0x0801,
                &dwords(&[0xDBC0_1002, 0, wrap, clamp, object_clamp, 0]),
            )
        };
        let draw = |attr: u32, src: [f32; 4], dest: [f32; 4]| {
            let mut data = dwords(&[attr, 2]);
            data.extend_from_slice(&floats(&src));
            data.extend_from_slice(&floats(&dest));
            plus(0x401A, 0, &data)
        };
        let scene = |extra: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0xFF00_0000])));
            stream.extend_from_slice(&image);
            stream.extend_from_slice(extra);
            decode_to_rgb24(&wrap_emf(&comment(&stream)))
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let row = |img: &Rgb24Image, y: usize| {
            [px(img, 0, y), px(img, 1, y), px(img, 2, y), px(img, 3, y)]
        };
        let (red, green, blue, half, black, yellow) = (
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [128, 128, 128],
            [0, 0, 0],
            [255, 255, 0],
        );
        let with_attrs = |wrap: u32, clamp: u32, src: [f32; 4], dest: [f32; 4]| {
            let mut extra = attrs(wrap, clamp, 0);
            extra.extend_from_slice(&draw(1, src, dest));
            scene(&extra)
        };
        // SrcRect inside the image: unadjusted.
        let img = with_attrs(0, 0, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0]).unwrap();
        assert_eq!(row(&img, 0), [red, green, black, black]);
        assert_eq!(row(&img, 1), [blue, half, black, black]);
        // Tile: SrcRect twice the image width repeats it.
        let img = with_attrs(0, 0, [0.0, 0.0, 4.0, 2.0], [0.0, 0.0, 4.0, 2.0]).unwrap();
        assert_eq!(row(&img, 0), [red, green, red, green]);
        assert_eq!(row(&img, 1), [blue, half, blue, half]);
        // TileFlipX mirrors the repeat horizontally.
        let img = with_attrs(1, 0, [0.0, 0.0, 4.0, 2.0], [0.0, 0.0, 4.0, 2.0]).unwrap();
        assert_eq!(row(&img, 0), [red, green, green, red]);
        assert_eq!(row(&img, 1), [blue, half, half, blue]);
        // TileFlipY mirrors vertically (third row repeats
        // the second, not the first).
        let img = with_attrs(2, 0, [0.0, 0.0, 2.0, 3.0], [0.0, 0.0, 2.0, 3.0]).unwrap();
        assert_eq!(row(&img, 0), [red, green, black, black]);
        assert_eq!(row(&img, 1), [blue, half, black, black]);
        assert_eq!(row(&img, 2), [blue, half, black, black]);
        // TileFlipXY mirrors both axes; negative SrcRect
        // origin tiles from before the image too.
        let img = with_attrs(3, 0, [0.0, 0.0, 4.0, 3.0], [0.0, 0.0, 4.0, 3.0]).unwrap();
        assert_eq!(row(&img, 0), [red, green, green, red]);
        assert_eq!(row(&img, 1), [blue, half, half, blue]);
        assert_eq!(row(&img, 2), [blue, half, half, blue]);
        let img = with_attrs(0, 0, [-1.0, -1.0, 4.0, 3.0], [0.0, 0.0, 4.0, 3.0]).unwrap();
        assert_eq!(row(&img, 0), [half, blue, half, blue]);
        assert_eq!(row(&img, 1), [green, red, green, red]);
        // Clamp: outside the image paints ClampColor
        // (opaque yellow, then half-alpha yellow over the
        // black clear).
        let img = with_attrs(4, 0xFFFF_FF00, [-1.0, 0.0, 4.0, 2.0], [0.0, 0.0, 4.0, 2.0]).unwrap();
        assert_eq!(row(&img, 0), [yellow, red, green, yellow]);
        assert_eq!(row(&img, 1), [yellow, blue, half, yellow]);
        let img = with_attrs(4, 0x80FF_FF00, [-1.0, 0.0, 4.0, 2.0], [0.0, 0.0, 4.0, 2.0]).unwrap();
        assert_eq!(px(&img, 0, 0), [128, 128, 0]);
        // BitmapClamp (ObjectClamp 1) is accepted alike.
        let mut extra = attrs(0, 0, 1);
        extra.extend_from_slice(&draw(1, [0.0, 0.0, 4.0, 2.0], [0.0, 0.0, 4.0, 2.0]));
        let img = scene(&extra).unwrap();
        assert_eq!(row(&img, 0), [red, green, red, green]);
        // DrawImagePoints with attributes tiles the same.
        let mut extra = attrs(0, 0, 0);
        let mut data = dwords(&[1, 2]);
        data.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 2.0]));
        data.extend_from_slice(&dwords(&[3]));
        data.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 0.0, 0.0, 2.0]));
        extra.extend_from_slice(&plus(0x401B, 0, &data));
        let img = scene(&extra).unwrap();
        assert_eq!(row(&img, 0), [red, green, red, green]);
        assert_eq!(row(&img, 1), [blue, half, blue, half]);
        // Malformed attributes fail cleanly when named:
        // short, long, WrapMode out of range, ObjectClamp
        // out of range.
        for bad in [
            plus(0x4008, 0x0801, &dwords(&[0xDBC0_1002, 0, 0, 0, 0])),
            plus(0x4008, 0x0801, &dwords(&[0xDBC0_1002, 0, 0, 0, 0, 0, 0])),
            attrs(5, 0, 0),
            attrs(0, 0, 2),
        ] {
            let mut extra = bad;
            extra.extend_from_slice(&draw(1, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0]));
            assert!(scene(&extra).is_none());
        }
        // A malformed attributes object that no draw names
        // is inert; a degenerate SrcRect still fails.
        let mut extra = attrs(5, 0, 0);
        extra.extend_from_slice(&draw(0, [0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 2.0, 2.0]));
        assert!(scene(&extra).is_some());
        assert!(with_attrs(0, 0, [0.0, 0.0, 0.0, 2.0], [0.0, 0.0, 2.0, 2.0]).is_none());
    }

    /// EMF+ compressed image (ENG-4): EmfPlusBitmap with
    /// BitmapDataTypeCompressed (1) — Width/Height/Stride/
    /// PixelFormat undefined and ignored, BitmapData the raw
    /// EmfPlusCompressedImage bytes (PNG/GIF/JPEG/TIFF/EXIF
    /// per MS-EMFPLUS, BMP accepted as GDI+ records it too)
    /// decoded with alpha preserved, for DrawImage /
    /// DrawImagePoints and the texture brush alike. A
    /// malformed metafile image, an unknown BitmapDataType, or
    /// bytes that are no decodable compressed image fails
    /// cleanly (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_compressed_image() {
        // Records are 4-byte aligned; DataSize excludes the
        // padding (compressed bytes need not align).
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&(((12 + data.len() + 3) & !3) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            while v.len() % 4 != 0 {
                v.push(0);
            }
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // 2x2 images, red/green over blue/white; the PNG's
        // white is half-alpha, the GIF's transparent, the
        // BMP/TIFF opaque.
        let png: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2,
            8, 6, 0, 0, 0, 114, 182, 13, 36, 0, 0, 0, 25, 73, 68, 65, 84, 120, 156, 5, 193, 1, 13,
            0, 0, 8, 192, 32, 220, 44, 110, 242, 11, 34, 105, 71, 226, 30, 63, 128, 6, 129, 53,
            180, 86, 21, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let gif: &[u8] = &[
            71, 73, 70, 56, 57, 97, 2, 0, 2, 0, 129, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255,
            255, 255, 33, 249, 4, 1, 0, 0, 3, 0, 44, 0, 0, 0, 0, 2, 0, 2, 0, 0, 8, 7, 0, 1, 4, 16,
            48, 32, 32, 0, 59,
        ];
        let bmp: &[u8] = &[
            66, 77, 70, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1,
            0, 24, 0, 0, 0, 0, 0, 16, 0, 0, 0, 196, 14, 0, 0, 196, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 255, 0, 0, 255, 255, 255, 0, 0, 0, 0, 255, 0, 255, 0, 0, 0,
        ];
        // Image object 0, compressed: the undefined
        // Width/Height/Stride/PixelFormat carry junk.
        let image = |image_type: u32, bitmap_type: u32, bytes: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, image_type]);
            data.extend_from_slice(&dwords(&[0xFFFF_FFFF, 0, 0x1234_5678, 0, bitmap_type]));
            data.extend_from_slice(bytes);
            plus(0x4008, 0x0500, &data)
        };
        let draw = |dest: [f32; 4]| {
            let mut data = dwords(&[0, 2]);
            data.extend_from_slice(&floats(&[0.0, 0.0, 2.0, 2.0]));
            data.extend_from_slice(&floats(&dest));
            plus(0x401A, 0, &data)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let row = |img: &Rgb24Image, y: usize| {
            [px(img, 0, y), px(img, 1, y), px(img, 2, y), px(img, 3, y)]
        };
        let (red, green, blue, black) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [0, 0, 0]);
        let scene = |object: &[u8], extra: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0xFF00_0000])));
            stream.extend_from_slice(object);
            stream.extend_from_slice(extra);
            decode_to_rgb24(&wrap_emf(&comment(&stream)))
        };
        // PNG at natural size: half-alpha white over black.
        let img = scene(&image(1, 1, png), &draw([0.0, 0.0, 2.0, 2.0])).unwrap();
        assert_eq!(row(&img, 0), [red, green, black, black]);
        assert_eq!(row(&img, 1), [blue, [128, 128, 128], black, black]);
        // GIF transparent pixel leaves the black clear; BMP
        // white is opaque. DrawImagePoints with the PNG.
        let img = scene(&image(1, 1, gif), &draw([0.0, 0.0, 2.0, 2.0])).unwrap();
        assert_eq!(row(&img, 1), [blue, black, black, black]);
        let img = scene(&image(1, 1, bmp), &draw([0.0, 0.0, 2.0, 2.0])).unwrap();
        assert_eq!(row(&img, 1), [blue, [255, 255, 255], black, black]);
        let mut data = dwords(&[0, 2]);
        data.extend_from_slice(&floats(&[0.0, 0.0, 2.0, 2.0]));
        data.extend_from_slice(&dwords(&[3]));
        data.extend_from_slice(&floats(&[0.0, 0.0, 2.0, 0.0, 0.0, 2.0]));
        let img = scene(&image(1, 1, png), &plus(0x401B, 0, &data)).unwrap();
        assert_eq!(row(&img, 1), [blue, [128, 128, 128], black, black]);
        // Texture brush (object 0) over the PNG tiles it.
        let mut brush_data = dwords(&[0xDBC0_1002, 2, 0, 0]);
        brush_data.extend_from_slice(&dwords(&[0xDBC0_1002, 1]));
        brush_data.extend_from_slice(&dwords(&[0, 0, 0, 0, 1]));
        brush_data.extend_from_slice(png);
        let mut fill_data = dwords(&[0, 1]);
        fill_data.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 3.0]));
        let img = scene(
            &plus(0x4008, 0x0100, &brush_data),
            &plus(0x400A, 0, &fill_data),
        )
        .unwrap();
        assert_eq!(row(&img, 0), [red, green, red, green]);
        assert_eq!(row(&img, 1), [blue, [128, 128, 128], blue, [128, 128, 128]]);
        // Unsupported forms fail cleanly when drawn.
        for bad in [
            image(2, 1, png),             // metafile image, unknown MetafileDataType
            image(1, 2, png),             // unknown BitmapDataType
            image(1, 1, b"not an image"), // undecodable bytes
            image(1, 1, &png[..40]),      // header, no pixels
            image(1, 1, b""),             // empty data
        ] {
            assert!(scene(&bad, &draw([0.0, 0.0, 2.0, 2.0])).is_none());
        }
    }

    /// EMF+ metafile image (ENG-4): EmfPlusImage with
    /// ImageDataTypeMetafile (2) holds an
    /// EmfPlusMetafileData (MetafileDataType, MetafileDataSize,
    /// MetafileData) per MS-EMFPLUS 2.1.1.15/2.1.1.20/2.2.2;
    /// the embedded WMF (1), placeable WMF (2), EMF (3) or
    /// EMF+ only/dual (4/5) bytes rasterize through the same
    /// metafile decoder (opaque), for DrawImage /
    /// DrawImagePoints and the texture brush alike. An
    /// unknown MetafileDataType, a size that does not match
    /// the object data (bar alignment padding), bytes that do
    /// not match the declared type, undecodable bytes, or
    /// nesting past the depth cap fails cleanly (AC27).
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_metafile_image() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&(((12 + data.len() + 3) & !3) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            while v.len() % 4 != 0 {
                v.push(0);
            }
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&(((12 + data.len() + 3) & !3) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            while v.len() % 4 != 0 {
                v.push(0);
            }
            let mut rec = 70u32.to_le_bytes().to_vec();
            rec.extend_from_slice(&v);
            rec
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        // Inner metafiles: a 4x3 EMF whose only drawing is a
        // 2x1 DIB at (1,1), and a 2x1 placeable WMF (the bare
        // WMF is the same bytes without the placeable header).
        let inner_emf = wrap_emf(&emf_stretch_dibits(&dib_2x1()));
        let inner_wmf_placeable = wrap_wmf(&wmf_stretch_dib(&dib_2x1(), 2, 1));
        let inner_wmf = inner_wmf_placeable[22..].to_vec();
        // Image object 0 holding a metafile image with an
        // explicit declared size (for the malformed cases).
        let image_sized = |mtype: u32, size: u32, bytes: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, 2, mtype, size]);
            data.extend_from_slice(bytes);
            plus(0x4008, 0x0500, &data)
        };
        let image = |mtype: u32, bytes: &[u8]| image_sized(mtype, bytes.len() as u32, bytes);
        let draw = |src: [f32; 4], dest: [f32; 4]| {
            let mut data = dwords(&[0, 2]);
            data.extend_from_slice(&floats(&src));
            data.extend_from_slice(&floats(&dest));
            plus(0x401A, 0, &data)
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let row = |img: &Rgb24Image, y: usize| {
            [px(img, 0, y), px(img, 1, y), px(img, 2, y), px(img, 3, y)]
        };
        let (a, b, black) = ([10, 20, 30], [200, 100, 50], [0, 0, 0]);
        let scene = |object: &[u8], extra: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(&plus(0x4009, 0, &dwords(&[0xFF00_0000])));
            stream.extend_from_slice(object);
            stream.extend_from_slice(extra);
            decode_to_rgb24(&wrap_emf(&comment(&stream)))
        };
        // EMF metafile image at natural size (types 3/4/5 all
        // carry an EMF container), pixel-exact.
        for mtype in [3, 4, 5] {
            let img = scene(
                &image(mtype, &inner_emf),
                &draw([0.0, 0.0, 4.0, 3.0], [0.0, 0.0, 4.0, 3.0]),
            )
            .unwrap();
            assert_eq!(row(&img, 0), [black; 4]);
            assert_eq!(row(&img, 1), [black, a, b, black]);
            assert_eq!(row(&img, 2), [black; 4]);
        }
        // Placeable and bare WMF metafile images, scaled x2.
        for (mtype, bytes) in [(2, &inner_wmf_placeable), (1, &inner_wmf)] {
            let img = scene(
                &image(mtype, bytes),
                &draw([0.0, 0.0, 2.0, 1.0], [0.0, 0.0, 4.0, 2.0]),
            )
            .unwrap();
            assert_eq!(row(&img, 0), [a, a, b, b]);
            assert_eq!(row(&img, 1), [a, a, b, b]);
            assert_eq!(row(&img, 2), [black; 4]);
        }
        // DrawImagePoints with the EMF metafile image.
        let mut data = dwords(&[0, 2]);
        data.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 3.0]));
        data.extend_from_slice(&dwords(&[3]));
        data.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 0.0, 0.0, 3.0]));
        let img = scene(&image(3, &inner_emf), &plus(0x401B, 0, &data)).unwrap();
        assert_eq!(row(&img, 1), [black, a, b, black]);
        // Texture brush (object 0) over the placeable WMF
        // tiles it.
        let mut brush_data = dwords(&[0xDBC0_1002, 2, 0, 0]);
        brush_data.extend_from_slice(&dwords(&[
            0xDBC0_1002,
            2,
            2,
            inner_wmf_placeable.len() as u32,
        ]));
        brush_data.extend_from_slice(&inner_wmf_placeable);
        let mut fill_data = dwords(&[0, 1]);
        fill_data.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 3.0]));
        let img = scene(
            &plus(0x4008, 0x0100, &brush_data),
            &plus(0x400A, 0, &fill_data),
        )
        .unwrap();
        assert_eq!(row(&img, 0), [a, b, a, b]);
        assert_eq!(row(&img, 2), [a, b, a, b]);
        // Malformed forms fail cleanly when drawn.
        for bad in [
            image(0, &inner_emf),           // unknown MetafileDataType
            image(6, &inner_emf),           // unknown MetafileDataType
            image(3, &inner_wmf_placeable), // type/content mismatch
            image(1, &inner_emf),           // type/content mismatch
            image(3, b"not a metafile"),    // undecodable bytes
            image(3, b""),                  // empty data
            image_sized(3, inner_emf.len() as u32 + 4, &inner_emf), // size past data
            image_sized(3, 8, &inner_emf),  // size short of data
        ] {
            assert!(scene(&bad, &draw([0.0, 0.0, 2.0, 1.0], [0.0, 0.0, 2.0, 1.0])).is_none());
        }
        // Nesting: each level is an EMF+ scene drawing the
        // previous level as a metafile image. Seven nested
        // images rasterize; the eighth exceeds the depth cap
        // and fails cleanly instead of recursing unboundedly.
        let wrap_level = |inner: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(&image(3, inner));
            stream.extend_from_slice(&draw([0.0, 0.0, 4.0, 3.0], [0.0, 0.0, 4.0, 3.0]));
            wrap_emf(&comment(&stream))
        };
        let mut level = inner_emf.clone();
        for _ in 0..7 {
            level = wrap_level(&level);
        }
        let img = decode_to_rgb24(&level).unwrap();
        assert_eq!(row(&img, 1), [black, a, b, black]);
        let level = wrap_level(&level);
        assert!(decode_to_rgb24(&level).is_none());
    }

    /// EMF+ path objects (ENG-4): EmfPlusPath (float,
    /// compressed i16, and relative i8 point forms; start /
    /// line / bezier / close-subpath point types) filled by
    /// EmfPlusFillPath (inline or object brush, alternate vs
    /// winding fill) and stroked by EmfPlusDrawPath (object
    /// pen), under the world transform and rect clip. RLE
    /// point types have their own fixture below.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_path() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        // Path object `id`: version, count, point flags, the
        // point bytes, then one type byte per point (padded).
        let path = |id: u16, flags: u32, points: &[u8], types: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, types.len() as u32, flags]);
            data.extend_from_slice(points);
            data.extend_from_slice(types);
            while data.len() % 4 != 0 {
                data.push(0);
            }
            plus(0x4008, 0x0300 | id, &data)
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        // Float rect path 2 (0,0)-(2,2) closed, filled inline
        // (17,34,51); compressed open line path 3 (3,0)->(3,2)
        // stroked by pen object 1 (200,0,0), endpoint excluded.
        let mut pen_data = dwords(&[0xDBC0_1002, 0, 0, 0]);
        pen_data.extend_from_slice(&floats(&[1.0]));
        pen_data.extend_from_slice(&dwords(&[0, 0xFFC8_0000]));
        let mut stream = header.clone();
        stream.extend_from_slice(&clear);
        stream.extend_from_slice(&plus(0x4008, 0x0201, &pen_data));
        stream.extend_from_slice(&path(
            2,
            0,
            &floats(&[0.0, 0.0, 2.0, 0.0, 2.0, 2.0, 0.0, 2.0]),
            &[0, 1, 1, 0x81],
        ));
        let mut compressed = Vec::new();
        for n in [3i16, 0, 3, 2] {
            compressed.extend_from_slice(&n.to_le_bytes());
        }
        stream.extend_from_slice(&path(3, 0x4000, &compressed, &[0, 1]));
        // FillPath: S flag + path id 2, inline ARGB brush.
        stream.extend_from_slice(&plus(0x4014, 0x8002, &dwords(&[0xFF11_2233])));
        // DrawPath: path id 3 in flags, pen id 1 in the body.
        stream.extend_from_slice(&plus(0x4015, 3, &dwords(&[1])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), [17, 34, 51]);
        assert_eq!(px(&decoded, 1, 1), [17, 34, 51]);
        assert_eq!(px(&decoded, 2, 0), [255, 255, 255]);
        assert_eq!(px(&decoded, 3, 0), [200, 0, 0]);
        assert_eq!(px(&decoded, 3, 1), [200, 0, 0]);
        assert_eq!(px(&decoded, 3, 2), [255, 255, 255]); // open end
                                                         // Relative i8 rect path at (1,1) size 2x1, filled with
                                                         // brush object 0 (0,200,0).
        let relative: Vec<u8> = [1i8, 1, 2, 0, 0, 1, -2, 0]
            .iter()
            .map(|n| *n as u8)
            .collect();
        let mut stream = header.clone();
        stream.extend_from_slice(&clear);
        stream.extend_from_slice(&plus(
            0x4008,
            0x0100,
            &dwords(&[0xDBC0_1002, 0, 0xFF00_C800]),
        ));
        stream.extend_from_slice(&path(2, 0x0800, &relative, &[0, 1, 1, 0x81]));
        stream.extend_from_slice(&plus(0x4014, 2, &dwords(&[0])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 1), [0, 200, 0]);
        assert_eq!(px(&decoded, 2, 1), [0, 200, 0]);
        assert_eq!(px(&decoded, 0, 1), [255, 255, 255]);
        assert_eq!(px(&decoded, 1, 2), [255, 255, 255]);
        // Bezier figure (0,2) c(0,0) c(3,0) (3,2), implicitly
        // closed by the fill: the bulge covers (1,1), not (0,0).
        let mut stream = header.clone();
        stream.extend_from_slice(&clear);
        stream.extend_from_slice(&path(
            2,
            0,
            &floats(&[0.0, 2.0, 0.0, 0.0, 3.0, 0.0, 3.0, 2.0]),
            &[0, 3, 3, 3],
        ));
        stream.extend_from_slice(&plus(0x4014, 0x8002, &dwords(&[0xFF00_00C8])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 1), [0, 0, 200]);
        assert_eq!(px(&decoded, 0, 0), [255, 255, 255]);
        // A square wound twice: alternate fill leaves the
        // centre empty, the winding flag (0x2000) fills it.
        let twice = floats(&[
            0.0, 0.0, 3.0, 0.0, 3.0, 3.0, 0.0, 3.0, 0.0, 0.0, 3.0, 0.0, 3.0, 3.0, 0.0, 3.0, 0.0,
            0.0,
        ]);
        for (flags, centre) in [(0u32, [255, 255, 255]), (0x2000, [17, 34, 51])] {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(&path(2, flags, &twice, &[0, 1, 1, 1, 1, 1, 1, 1, 0x81]));
            stream.extend_from_slice(&plus(0x4014, 0x8002, &dwords(&[0xFF11_2233])));
            let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            assert_eq!(px(&decoded, 1, 1), centre, "flags {flags:#x}");
        }
        // World translate + rect clip apply to FillPath: the
        // 2x2 rect at the origin moves to x=1..3, clipped to
        // x<2, so only column 1 paints.
        let mut stream = header.clone();
        stream.extend_from_slice(&clear);
        stream.extend_from_slice(&path(
            2,
            0,
            &floats(&[0.0, 0.0, 2.0, 0.0, 2.0, 2.0, 0.0, 2.0]),
            &[0, 1, 1, 0x81],
        ));
        stream.extend_from_slice(&plus(0x402A, 0, &floats(&[1.0, 0.0, 0.0, 1.0, 1.0, 0.0])));
        stream.extend_from_slice(&plus(0x4032, 0, &floats(&[-1.0, 0.0, 2.0, 3.0])));
        stream.extend_from_slice(&plus(0x4014, 0x8002, &dwords(&[0xFF11_2233])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 0), [17, 34, 51]);
        assert_eq!(px(&decoded, 2, 0), [255, 255, 255]); // clipped
        assert_eq!(px(&decoded, 0, 0), [255, 255, 255]); // translated
                                                         // A path id naming no path object fails.
        for bad in [plus(0x4014, 0x8002, &dwords(&[0xFF11_2233]))] {
            let mut stream = header.clone();
            stream.extend_from_slice(&bad);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ RLE path point types (ENG-4): with the R flag
    /// (0x1000) the PathPointTypes array mixes plain
    /// EmfPlusPathPointType bytes with EmfPlusPathPointTypeRLE
    /// pairs (MS-EMFPLUS 2.2.2.32: a header byte whose 0x40
    /// bit is set, the 0x80 bit marking a Bezier run and the
    /// low six bits the run count, followed by the point
    /// type byte repeated that many times). Expansion must
    /// land exactly on PathPointCount; a zero or overflowing
    /// run, a truncated pair, a short expansion, or more
    /// than alignment padding after the last type fails
    /// cleanly.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_path_rle() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        // Path object 2 with an explicit point count (the
        // encoded type bytes expand to it under RLE).
        let path = |flags: u32, count: u32, points: &[u8], types: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, count, flags]);
            data.extend_from_slice(points);
            data.extend_from_slice(types);
            while data.len() % 4 != 0 {
                data.push(0);
            }
            plus(0x4008, 0x0302, &data)
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        let fill = plus(0x4014, 0x8002, &dwords(&[0xFF11_2233]));
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let scene = |path_record: &[u8]| {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(path_record);
            stream.extend_from_slice(&fill);
            decode_to_rgb24(&wrap_emf(&comment(&stream)))
        };
        // Mixed plain + RLE: rect (0,0)-(2,2), types
        // [0, 1, 1, 0x81] encoded as plain start, a line
        // run of two, plain closed line.
        let rect = floats(&[0.0, 0.0, 2.0, 0.0, 2.0, 2.0, 0.0, 2.0]);
        let decoded = scene(&path(0x1000, 4, &rect, &[0, 0x42, 1, 0x81])).unwrap();
        assert_eq!(px(&decoded, 0, 0), [17, 34, 51]);
        assert_eq!(px(&decoded, 1, 1), [17, 34, 51]);
        assert_eq!(px(&decoded, 2, 0), [255, 255, 255]);
        // Bezier run (B bit set): the plain fixture's curve
        // (0,2) c(0,0) c(3,0) (3,2), types [0, 3, 3, 3].
        let curve = floats(&[0.0, 2.0, 0.0, 0.0, 3.0, 0.0, 3.0, 2.0]);
        let decoded = scene(&path(0x1000, 4, &curve, &[0, 0xC3, 3])).unwrap();
        assert_eq!(px(&decoded, 1, 1), [17, 34, 51]);
        assert_eq!(px(&decoded, 0, 0), [255, 255, 255]);
        // RLE combines with compressed i16 points (C flag):
        // pure runs for start/line, plain closed line last.
        let mut compressed = Vec::new();
        for n in [0i16, 0, 2, 0, 2, 2, 0, 2] {
            compressed.extend_from_slice(&n.to_le_bytes());
        }
        let decoded = scene(&path(0x5000, 4, &compressed, &[0x41, 0, 0x42, 1, 0x81])).unwrap();
        assert_eq!(px(&decoded, 1, 1), [17, 34, 51]);
        assert_eq!(px(&decoded, 3, 1), [255, 255, 255]);
        // Malformed encodings fail cleanly: a run past the
        // point count, a zero run, a run header with no
        // point-type byte, an expansion short of the count,
        // and trailing bytes past alignment padding.
        let five = floats(&[0.0, 0.0, 2.0, 0.0, 2.0, 2.0, 0.0, 2.0, 0.0, 0.0]);
        for (count, points, types) in [
            (4, &rect[..], &[0, 0x44, 1][..]),
            (4, &rect[..], &[0, 0x40, 1, 0x81][..]),
            (5, &five[..], &[0, 1, 1, 0x41][..]),
            (5, &five[..], &[0, 0x41, 1, 0x81][..]),
            (4, &rect[..], &[0, 0x42, 1, 0x81, 9, 9, 9, 9][..]),
        ] {
            assert!(
                scene(&path(0x1000, count, points, types)).is_none(),
                "types {types:?}"
            );
        }
    }

    /// EMF+ clip path (ENG-4): EmfPlusSetClipPath combines
    /// the current clip with a path object's filled area in
    /// every CombineMode (replace/intersect/union/xor/
    /// exclude/complement), honouring the path's alternate
    /// vs winding fill rule (a nested figure is a hole only
    /// under alternate) and OffsetClip; SetClipRect takes
    /// the same combine modes. An unknown mode, a missing
    /// path object, and EmfPlusSetClipRegion naming no
    /// region object fail cleanly.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_clip_path() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let path = |id: u16, flags: u32, points: &[u8], types: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, types.len() as u32, flags]);
            data.extend_from_slice(points);
            data.extend_from_slice(types);
            while data.len() % 4 != 0 {
                data.push(0);
            }
            plus(0x4008, 0x0300 | id, &data)
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        // Fill the whole 4x3 canvas inline (200,0,0).
        let mut fill_data = dwords(&[0xFFC8_0000, 1]);
        for n in [0i16, 0, 4, 3] {
            fill_data.extend_from_slice(&n.to_le_bytes());
        }
        let fill_all = plus(0x400A, 0xC000, &fill_data);
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let red = [200, 0, 0];
        let white = [255, 255, 255];
        // Replace with the rect path (0,0)-(2,3): only the
        // left half paints. Flags: combine mode in bits
        // 8..11, path object id in the low byte, no body.
        let rect_path = path(
            2,
            0,
            &floats(&[0.0, 0.0, 2.0, 0.0, 2.0, 3.0, 0.0, 3.0]),
            &[0, 1, 1, 0x81],
        );
        let mut stream = header.clone();
        stream.extend_from_slice(&clear);
        stream.extend_from_slice(&rect_path);
        stream.extend_from_slice(&plus(0x4033, 2, &[]));
        stream.extend_from_slice(&fill_all);
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), red);
        assert_eq!(px(&decoded, 1, 2), red);
        assert_eq!(px(&decoded, 2, 0), white);
        assert_eq!(px(&decoded, 3, 2), white);
        // Nested figures: outer (0,0)-(4,3), inner (1,1)-(3,2)
        // wound the same way. Alternate leaves the inner rect
        // a hole; the winding flag fills it.
        let nested = floats(&[
            0.0, 0.0, 4.0, 0.0, 4.0, 3.0, 0.0, 3.0, 1.0, 1.0, 3.0, 1.0, 3.0, 2.0, 1.0, 2.0,
        ]);
        for (flags, centre) in [(0u32, white), (0x2000, red)] {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(&path(2, flags, &nested, &[0, 1, 1, 0x81, 0, 1, 1, 0x81]));
            stream.extend_from_slice(&plus(0x4033, 2, &[]));
            stream.extend_from_slice(&fill_all);
            let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            assert_eq!(px(&decoded, 0, 0), red, "flags {flags:#x}");
            assert_eq!(px(&decoded, 1, 1), centre, "flags {flags:#x}");
            assert_eq!(px(&decoded, 2, 1), centre, "flags {flags:#x}");
        }
        // Combine modes against a current clip rect covering
        // columns 0..3, with the path rect covering columns
        // 2..4: intersect {2}, union {0,1,2,3}, xor {0,1,3},
        // exclude {0,1}, complement {3} (row 0 shown).
        let right_path = path(
            2,
            0,
            &floats(&[2.0, 0.0, 4.0, 0.0, 4.0, 3.0, 2.0, 3.0]),
            &[0, 1, 1, 0x81],
        );
        for (mode, painted) in [
            (1u16, [false, false, true, false]),
            (2, [true, true, true, true]),
            (3, [true, true, false, true]),
            (4, [true, true, false, false]),
            (5, [false, false, false, true]),
        ] {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(&right_path);
            // SetClipRect replace (0,0,3,3), then SetClipPath.
            stream.extend_from_slice(&plus(0x4032, 0, &floats(&[0.0, 0.0, 3.0, 3.0])));
            stream.extend_from_slice(&plus(0x4033, (mode << 8) | 2, &[]));
            stream.extend_from_slice(&fill_all);
            let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            for (x, &want) in painted.iter().enumerate() {
                assert_eq!(
                    px(&decoded, x, 0),
                    if want { red } else { white },
                    "mode {mode} x {x}"
                );
            }
        }
        // The same combine modes on SetClipRect itself:
        // exclude the right half from the full canvas.
        let mut stream = header.clone();
        stream.extend_from_slice(&clear);
        stream.extend_from_slice(&plus(0x4032, 4 << 8, &floats(&[2.0, 0.0, 2.0, 3.0])));
        stream.extend_from_slice(&fill_all);
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 0), red);
        assert_eq!(px(&decoded, 2, 0), white);
        // OffsetClip shifts a path clip like a rect clip.
        let mut stream = header.clone();
        stream.extend_from_slice(&clear);
        stream.extend_from_slice(&rect_path);
        stream.extend_from_slice(&plus(0x4033, 2, &[]));
        stream.extend_from_slice(&plus(0x4035, 0, &floats(&[2.0, 0.0])));
        stream.extend_from_slice(&fill_all);
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), white);
        assert_eq!(px(&decoded, 3, 0), red);
        // Outside the subset: unknown combine mode, a path id
        // naming no path object, and a SetClipRegion id naming
        // no region object.
        for bad in [
            {
                let mut s = rect_path.clone();
                s.extend_from_slice(&plus(0x4033, (6 << 8) | 2, &[]));
                s
            },
            plus(0x4033, 2, &[]),
            plus(0x4034, 2, &[]),
        ] {
            let mut stream = header.clone();
            stream.extend_from_slice(&bad);
            stream.extend_from_slice(&fill_all);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ curves (ENG-4): EmfPlusDrawBeziers (0x4019,
    /// Count + PointData, pen in flags), EmfPlusFillClosedCurve
    /// (0x4016, BrushId + Tension + Count + PointData, S/C/F/P
    /// flags), EmfPlusDrawClosedCurve (0x4017, Tension + Count
    /// + PointData) and EmfPlusDrawCurve (0x4018, Tension +
    /// Offset + NumSegments + Count + PointData, no relative
    /// form). Cardinal splines convert to Bezier segments with
    /// control offset tension/3 of the neighbour difference
    /// (tension 0 is straight lines, 0.5 the Catmull-Rom
    /// default); malformed counts/tension/flags fail cleanly.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_curves() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        // Pen object 1: width 1 world unit, solid (200,0,0).
        let mut pen_data = dwords(&[0xDBC0_1002, 0, 0, 0]);
        pen_data.extend_from_slice(&floats(&[1.0]));
        pen_data.extend_from_slice(&dwords(&[0, 0xFFC8_0000]));
        let pen = plus(0x4008, 0x0201, &pen_data);
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let red = [200, 0, 0];
        let blue = [0, 0, 200];
        let white = [255, 255, 255];
        let base = || {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(&pen);
            stream
        };
        // DrawBeziers, two collinear segments: (0,0)->(3,0)
        // then (3,0)->(3,2); plus a compressed-i16 segment
        // along row 2. Endpoint of the whole chain excluded.
        let mut stream = base();
        let mut data = dwords(&[7]);
        data.extend_from_slice(&floats(&[
            0.0, 0.0, 1.0, 0.0, 2.0, 0.0, 3.0, 0.0, 3.0, 1.0, 3.0, 2.0, 3.0, 2.0,
        ]));
        stream.extend_from_slice(&plus(0x4019, 0x0001, &data));
        let mut data = dwords(&[4]);
        for n in [0i16, 2, 1, 2, 2, 2, 3, 2] {
            data.extend_from_slice(&n.to_le_bytes());
        }
        stream.extend_from_slice(&plus(0x4019, 0x4001, &data));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), red);
        assert_eq!(px(&decoded, 2, 0), red);
        assert_eq!(px(&decoded, 3, 1), red);
        assert_eq!(px(&decoded, 1, 2), red);
        assert_eq!(px(&decoded, 0, 1), white);
        // FillClosedCurve tension 0.5 through (0,2), (4,2),
        // (2,8): the top segment's controls sit at y=1 (offset
        // (0.5/3) of the neighbour difference), so it bows to
        // y=1.25 at x=2 and row 1 fills in the middle, which a
        // straight top edge at y=2 would not.
        let mut stream = base();
        let mut data = dwords(&[0xFF00_00C8]);
        data.extend_from_slice(&floats(&[0.5]));
        data.extend_from_slice(&dwords(&[3]));
        data.extend_from_slice(&floats(&[0.0, 2.0, 4.0, 2.0, 2.0, 8.0]));
        stream.extend_from_slice(&plus(0x4016, 0x8000, &data));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 1), blue);
        assert_eq!(px(&decoded, 2, 1), blue);
        assert_eq!(px(&decoded, 0, 0), white);
        assert_eq!(px(&decoded, 3, 0), white);
        assert_eq!(px(&decoded, 1, 2), blue);
        // FillClosedCurve tension 0 with the winding flag
        // (0x2000) and relative i8 points: the rectangle
        // (0,0), (4,0), (4,3), (0,3) fills the canvas.
        let mut stream = base();
        let mut data = dwords(&[0xFF00_00C8]);
        data.extend_from_slice(&floats(&[0.0]));
        data.extend_from_slice(&dwords(&[4]));
        data.extend_from_slice(&[0u8, 0, 4, 0, 0, 3, 0xFC, 0]);
        stream.extend_from_slice(&plus(0x4016, 0xA800, &data));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), blue);
        assert_eq!(px(&decoded, 3, 2), blue);
        // DrawClosedCurve tension 0: triangle (0,0), (3,0),
        // (0,2) closes back to the start.
        let mut stream = base();
        let mut data = floats(&[0.0]);
        data.extend_from_slice(&dwords(&[3]));
        data.extend_from_slice(&floats(&[0.0, 0.0, 3.0, 0.0, 0.0, 2.0]));
        stream.extend_from_slice(&plus(0x4017, 0x0001, &data));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 0), red);
        assert_eq!(px(&decoded, 0, 1), red);
        assert_eq!(px(&decoded, 3, 2), white);
        assert_eq!(px(&decoded, 2, 2), white);
        // DrawCurve tension 0, offset 1, two segments of
        // (0,2), (1,0), (3,0), (3,2): only (1,0)->(3,0)->(3,2)
        // draws.
        let mut stream = base();
        let mut data = floats(&[0.0]);
        data.extend_from_slice(&dwords(&[1, 2, 4]));
        data.extend_from_slice(&floats(&[0.0, 2.0, 1.0, 0.0, 3.0, 0.0, 3.0, 2.0]));
        stream.extend_from_slice(&plus(0x4018, 0x0001, &data));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 0), red);
        assert_eq!(px(&decoded, 2, 0), red);
        assert_eq!(px(&decoded, 3, 1), red);
        assert_eq!(px(&decoded, 0, 1), white);
        assert_eq!(px(&decoded, 0, 2), white);
        // Outside the subset / malformed: a Bezier count that
        // is not 3n+1, negative tension, a DrawCurve range
        // past the points, a closed curve of two points, and
        // an unknown flag bit all fail cleanly.
        let mut bad_beziers = dwords(&[5]);
        bad_beziers.extend_from_slice(&floats(&[0.0; 10]));
        let mut bad_tension = dwords(&[0xFF00_00C8]);
        bad_tension.extend_from_slice(&floats(&[-1.0]));
        bad_tension.extend_from_slice(&dwords(&[3]));
        bad_tension.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 0.0, 2.0, 3.0]));
        let mut bad_range = floats(&[0.0]);
        bad_range.extend_from_slice(&dwords(&[1, 3, 4]));
        bad_range.extend_from_slice(&floats(&[0.0, 2.0, 1.0, 0.0, 3.0, 0.0, 3.0, 2.0]));
        let mut bad_closed = floats(&[0.0]);
        bad_closed.extend_from_slice(&dwords(&[2]));
        bad_closed.extend_from_slice(&floats(&[0.0, 0.0, 3.0, 0.0]));
        let mut bad_flag = dwords(&[4]);
        bad_flag.extend_from_slice(&floats(&[0.0, 0.0, 1.0, 0.0, 2.0, 0.0, 3.0, 0.0]));
        for bad in [
            plus(0x4019, 0x0001, &bad_beziers),
            plus(0x4016, 0x8000, &bad_tension),
            plus(0x4018, 0x0001, &bad_range),
            plus(0x4017, 0x0001, &bad_closed),
            plus(0x4019, 0x2001, &bad_flag),
        ] {
            let mut stream = base();
            stream.extend_from_slice(&bad);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ pie/arc (ENG-4): EmfPlusFillPie (0x4010, BrushId
    /// + StartAngle + SweepAngle + RectData, S/C flags),
    /// EmfPlusDrawPie (0x4011) and EmfPlusDrawArc (0x4012,
    /// StartAngle + SweepAngle + RectData, pen in flags, C
    /// compressed rect). Angles are degrees clockwise from
    /// the x-axis (start modulo 360, sweep clamped to
    /// +/-360, negative sweep counterclockwise); malformed
    /// flags/sizes/rects fail cleanly.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_pie_arc() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        // Pen object 1: width 1 world unit, solid (200,0,0).
        let mut pen_data = dwords(&[0xDBC0_1002, 0, 0, 0]);
        pen_data.extend_from_slice(&floats(&[1.0]));
        pen_data.extend_from_slice(&dwords(&[0, 0xFFC8_0000]));
        let pen = plus(0x4008, 0x0201, &pen_data);
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let red = [200, 0, 0];
        let blue = [0, 0, 200];
        let white = [255, 255, 255];
        let base = || {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(&pen);
            stream
        };
        // FillPie inline blue over the canvas ellipse
        // (0,0,4,3), start 0 sweep 90: the lower-right
        // quadrant fills, the other quadrants stay white.
        let fill_pie = |start: f32, sweep: f32| {
            let mut data = dwords(&[0xFF00_00C8]);
            data.extend_from_slice(&floats(&[start, sweep, 0.0, 0.0, 4.0, 3.0]));
            plus(0x4010, 0x8000, &data)
        };
        let mut stream = base();
        stream.extend_from_slice(&fill_pie(0.0, 90.0));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 3, 1), blue);
        assert_eq!(px(&decoded, 2, 2), blue);
        assert_eq!(px(&decoded, 1, 2), white);
        assert_eq!(px(&decoded, 3, 0), white);
        // Negative sweep runs counterclockwise: start 0
        // sweep -90 fills the upper-right quadrant. A start
        // past 360 wraps (360 == 0) and an over-360 sweep
        // clamps to the whole ellipse.
        let mut stream = base();
        stream.extend_from_slice(&fill_pie(360.0, -90.0));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 2, 0), blue);
        assert_eq!(px(&decoded, 2, 2), white);
        let mut stream = base();
        stream.extend_from_slice(&fill_pie(0.0, 720.0));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 1), blue);
        assert_eq!(px(&decoded, 2, 2), blue);
        // DrawArc with a compressed rect, start 0 sweep 180:
        // the lower half of the ellipse outline strokes, the
        // upper half and the interior stay white.
        let mut stream = base();
        let mut data = floats(&[0.0, 180.0]);
        for n in [0i16, 0, 4, 3] {
            data.extend_from_slice(&n.to_le_bytes());
        }
        stream.extend_from_slice(&plus(0x4012, 0x4001, &data));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 3, 1), red);
        assert_eq!(px(&decoded, 1, 2), red);
        assert_eq!(px(&decoded, 1, 0), white);
        assert_eq!(px(&decoded, 2, 1), white);
        // DrawPie start 90 sweep 90 (lower-left quadrant):
        // the arc and both radials stroke, the opposite
        // quadrant stays white.
        let mut stream = base();
        stream.extend_from_slice(&plus(
            0x4011,
            0x0001,
            &floats(&[90.0, 90.0, 0.0, 0.0, 4.0, 3.0]),
        ));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 2, 2), red); // radial to bottom
        assert_eq!(px(&decoded, 0, 1), red); // arc at 180 degrees
        assert_eq!(px(&decoded, 3, 2), white);
        assert_eq!(px(&decoded, 3, 0), white);
        // World transform honoured: scale 0.5 then FillPie
        // over (0,0,8,6) lands on the same quadrant.
        let mut stream = base();
        stream.extend_from_slice(&plus(0x402E, 0, &floats(&[0.5, 0.5])));
        let mut data = dwords(&[0xFF00_00C8]);
        data.extend_from_slice(&floats(&[0.0, 90.0, 0.0, 0.0, 8.0, 6.0]));
        stream.extend_from_slice(&plus(0x4010, 0x8000, &data));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 2, 2), blue);
        assert_eq!(px(&decoded, 0, 0), white);
        // Malformed: an unknown FillPie flag bit, a DrawArc
        // body short of the rect, and a negative-width rect
        // all fail cleanly.
        let mut bad_flag = dwords(&[0xFF00_00C8]);
        bad_flag.extend_from_slice(&floats(&[0.0, 90.0, 0.0, 0.0, 4.0, 3.0]));
        let bad_size = floats(&[0.0, 90.0, 0.0, 0.0]);
        let mut bad_rect = dwords(&[0xFF00_00C8]);
        bad_rect.extend_from_slice(&floats(&[0.0, 90.0, 4.0, 0.0, -4.0, 3.0]));
        for bad in [
            plus(0x4010, 0xA000, &bad_flag),
            plus(0x4012, 0x0001, &bad_size),
            plus(0x4010, 0x8000, &bad_rect),
        ] {
            let mut stream = base();
            stream.extend_from_slice(&bad);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ region (ENG-4): EmfPlusRegion objects (object
    /// type 4: version, RegionNodeCount, then RegionNodeCount+1
    /// preorder nodes — combine ops 1..5 with left/right
    /// children, rect 0x10000000 + EmfPlusRectF, empty
    /// 0x10000002, infinite 0x10000003) fill via
    /// EmfPlusFillRegion (0x4013, S flag + BrushId, region id
    /// in the low flag byte) and clip via EmfPlusSetClipRegion
    /// (0x4034, combine mode in flag bits 8..11, region id in
    /// the low byte, no body). Path nodes, unknown node types,
    /// a node-count mismatch, missing region objects, unknown
    /// combine modes/flag bits fail cleanly.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_region() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        // Region object `id` from a preorder node stream;
        // `count` is RegionNodeCount (nodes - 1).
        let region = |id: u16, count: u32, nodes: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, count]);
            data.extend_from_slice(nodes);
            plus(0x4008, 0x0400 | id, &data)
        };
        let rect_node = |x: f32, y: f32, w: f32, h: f32| {
            let mut v = dwords(&[0x1000_0000]);
            v.extend_from_slice(&floats(&[x, y, w, h]));
            v
        };
        let combine_node = |op: u32, left: &[u8], right: &[u8]| {
            let mut v = dwords(&[op]);
            v.extend_from_slice(left);
            v.extend_from_slice(right);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        // Brush object 0: solid blue.
        let brush = plus(0x4008, 0x0100, &dwords(&[0xDBC0_1002, 0, 0xFF00_00C8]));
        // Fill the whole 4x3 canvas inline (200,0,0).
        let mut fill_data = dwords(&[0xFFC8_0000, 1]);
        for n in [0i16, 0, 4, 3] {
            fill_data.extend_from_slice(&n.to_le_bytes());
        }
        let fill_all = plus(0x400A, 0xC000, &fill_data);
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let red = [200, 0, 0];
        let blue = [0, 0, 200];
        let white = [255, 255, 255];
        let base = || {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream.extend_from_slice(&brush);
            stream
        };
        // FillRegion inline blue, region 2 = OR of the left
        // half and the top-right pixel (3 nodes, count 2).
        let mut stream = base();
        stream.extend_from_slice(&region(
            2,
            2,
            &combine_node(
                2,
                &rect_node(0.0, 0.0, 2.0, 3.0),
                &rect_node(3.0, 0.0, 1.0, 1.0),
            ),
        ));
        stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 2), blue);
        assert_eq!(px(&decoded, 1, 0), blue);
        assert_eq!(px(&decoded, 3, 0), blue);
        assert_eq!(px(&decoded, 2, 0), white);
        assert_eq!(px(&decoded, 3, 1), white);
        // Combine ops between rects covering columns 0..3 and
        // 2..4, filled with the object brush (S clear):
        // AND {2}, OR {0,1,2,3}, XOR {0,1,3}, EXCLUDE
        // (left - right) {0,1}, COMPLEMENT (right - left) {3}.
        for (op, painted) in [
            (1u32, [false, false, true, false]),
            (2, [true, true, true, true]),
            (3, [true, true, false, true]),
            (4, [true, true, false, false]),
            (5, [false, false, false, true]),
        ] {
            let mut stream = base();
            stream.extend_from_slice(&region(
                2,
                2,
                &combine_node(
                    op,
                    &rect_node(0.0, 0.0, 3.0, 3.0),
                    &rect_node(2.0, 0.0, 2.0, 3.0),
                ),
            ));
            stream.extend_from_slice(&plus(0x4013, 2, &dwords(&[0])));
            let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            for (x, &want) in painted.iter().enumerate() {
                assert_eq!(
                    px(&decoded, x, 0),
                    if want { blue } else { white },
                    "op {op} x {x}"
                );
            }
        }
        // Empty region fills nothing; infinite fills the
        // canvas; both are single terminal nodes (count 0).
        for (node, want) in [(0x1000_0002u32, white), (0x1000_0003, blue)] {
            let mut stream = base();
            stream.extend_from_slice(&region(2, 0, &dwords(&[node])));
            stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
            let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            assert_eq!(px(&decoded, 0, 0), want, "node {node:#x}");
            assert_eq!(px(&decoded, 3, 2), want, "node {node:#x}");
        }
        // SetClipRegion replace with the left half, then the
        // red fill only lands there; OffsetClip shifts it.
        let left = region(2, 0, &rect_node(0.0, 0.0, 2.0, 3.0));
        let mut stream = base();
        stream.extend_from_slice(&left);
        stream.extend_from_slice(&plus(0x4034, 2, &[]));
        stream.extend_from_slice(&fill_all);
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 0), red);
        assert_eq!(px(&decoded, 2, 0), white);
        let mut stream = base();
        stream.extend_from_slice(&left);
        stream.extend_from_slice(&plus(0x4034, 2, &[]));
        stream.extend_from_slice(&plus(0x4035, 0, &floats(&[2.0, 0.0])));
        stream.extend_from_slice(&fill_all);
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), white);
        assert_eq!(px(&decoded, 3, 0), red);
        // SetClipRegion combine modes against a current clip
        // rect covering columns 0..3, region covering 2..4.
        let right = region(2, 0, &rect_node(2.0, 0.0, 2.0, 3.0));
        for (mode, painted) in [
            (1u16, [false, false, true, false]),
            (2, [true, true, true, true]),
            (3, [true, true, false, true]),
            (4, [true, true, false, false]),
            (5, [false, false, false, true]),
        ] {
            let mut stream = base();
            stream.extend_from_slice(&right);
            stream.extend_from_slice(&plus(0x4032, 0, &floats(&[0.0, 0.0, 3.0, 3.0])));
            stream.extend_from_slice(&plus(0x4034, (mode << 8) | 2, &[]));
            stream.extend_from_slice(&fill_all);
            let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            for (x, &want) in painted.iter().enumerate() {
                assert_eq!(
                    px(&decoded, x, 0),
                    if want { red } else { white },
                    "mode {mode} x {x}"
                );
            }
        }
        // World transform honoured at use time: scale 0.5,
        // region rect (0,0,4,6) fills the left half.
        let mut stream = base();
        stream.extend_from_slice(&region(2, 0, &rect_node(0.0, 0.0, 4.0, 6.0)));
        stream.extend_from_slice(&plus(0x402E, 0, &floats(&[0.5, 0.5])));
        stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 2), blue);
        assert_eq!(px(&decoded, 2, 0), white);
        // Outside the subset / malformed: a path node whose
        // PathLength runs past the region object, an unknown
        // node type, a node-count mismatch, a missing region
        // object, an unknown combine mode, an unknown
        // FillRegion flag bit all fail
        // cleanly. (Valid path nodes: see the path-region
        // test below.)
        let path_node = dwords(&[0x1000_0001, 400, 0xDBC0_1002, 0, 0]);
        let bad_region = |nodes: &[u8], count: u32| {
            let mut s = region(2, count, nodes);
            s.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
            s
        };
        for bad in [
            bad_region(&path_node, 0),
            bad_region(&dwords(&[0x1000_0009]), 0),
            bad_region(&rect_node(0.0, 0.0, 2.0, 3.0), 2),
            plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])),
            plus(0x4034, 2, &[]),
            {
                let mut s = left.clone();
                s.extend_from_slice(&plus(0x4034, (6 << 8) | 2, &[]));
                s
            },
            {
                let mut s = left.clone();
                s.extend_from_slice(&plus(0x4013, 0xC002, &dwords(&[0xFF00_00C8])));
                s
            },
        ] {
            let mut stream = base();
            stream.extend_from_slice(&bad);
            stream.extend_from_slice(&fill_all);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ path-node region (ENG-4): a region terminal node
    /// of type 0x10000001 carries PathLength then an inline
    /// EmfPlusPath (version, count, flags, points, types,
    /// padded to a 4-byte boundary). FillRegion fills the
    /// path's area (alternate/winding per its F flag),
    /// SetClipRegion clips by it, and combine nodes mix path
    /// and rect children, RLE point types included. Unknown
    /// path flag bits, a PathLength shorter than the path
    /// data, and a PathLength running past the region object
    /// fail cleanly.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_region_path() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let region = |id: u16, count: u32, nodes: &[u8]| {
            let mut data = dwords(&[0xDBC0_1002, count]);
            data.extend_from_slice(nodes);
            plus(0x4008, 0x0400 | id, &data)
        };
        // Path node wrapping inline EmfPlusPath data, padded
        // to a 4-byte boundary inside PathLength.
        let path_node = |path: &[u8]| {
            let mut padded = path.to_vec();
            while padded.len() % 4 != 0 {
                padded.push(0);
            }
            let mut v = dwords(&[0x1000_0001, padded.len() as u32]);
            v.extend_from_slice(&padded);
            v
        };
        // Triangle (0,0)-(4,0)-(0,3), float points.
        let triangle = |flags: u32| {
            let mut v = dwords(&[0xDBC0_1002, 3, flags]);
            v.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 0.0, 0.0, 3.0]));
            v.extend_from_slice(&[0, 1, 0x81]);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        let mut fill_data = dwords(&[0xFFC8_0000, 1]);
        for n in [0i16, 0, 4, 3] {
            fill_data.extend_from_slice(&n.to_le_bytes());
        }
        let fill_all = plus(0x400A, 0xC000, &fill_data);
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let red = [200, 0, 0];
        let blue = [0, 0, 200];
        let white = [255, 255, 255];
        let base = || {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream
        };
        // FillRegion inline blue over the triangle alone:
        // pixel centres with x/4 + y/3 < 1 are inside.
        let mut stream = base();
        stream.extend_from_slice(&region(2, 0, &path_node(&triangle(0))));
        stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), blue);
        assert_eq!(px(&decoded, 2, 0), blue);
        assert_eq!(px(&decoded, 3, 0), white);
        assert_eq!(px(&decoded, 1, 1), blue);
        assert_eq!(px(&decoded, 0, 2), blue);
        assert_eq!(px(&decoded, 1, 2), white);
        assert_eq!(px(&decoded, 3, 2), white);
        // Compressed i16 points (C flag) give the same fill.
        let mut compressed = dwords(&[0xDBC0_1002, 3, 0x4000]);
        for n in [0i16, 0, 4, 0, 0, 3] {
            compressed.extend_from_slice(&n.to_le_bytes());
        }
        compressed.extend_from_slice(&[0, 1, 0x81]);
        let mut stream = base();
        stream.extend_from_slice(&region(2, 0, &path_node(&compressed)));
        stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 2), blue);
        assert_eq!(px(&decoded, 3, 0), white);
        // Combine node: OR of the triangle and a rect node
        // covering the bottom-right pixel.
        let mut rect_node = dwords(&[0x1000_0000]);
        rect_node.extend_from_slice(&floats(&[3.0, 2.0, 1.0, 1.0]));
        let mut or_node = dwords(&[2]);
        or_node.extend_from_slice(&path_node(&triangle(0)));
        or_node.extend_from_slice(&rect_node);
        let mut stream = base();
        stream.extend_from_slice(&region(2, 2, &or_node));
        stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 3, 2), blue);
        assert_eq!(px(&decoded, 3, 0), white);
        assert_eq!(px(&decoded, 0, 0), blue);
        // Nested figures: the inner rect is a hole under
        // the alternate rule and fills under the path's
        // winding flag (F 0x2000).
        for (flags, centre) in [(0u32, white), (0x2000, blue)] {
            let mut nested = dwords(&[0xDBC0_1002, 8, flags]);
            nested.extend_from_slice(&floats(&[
                0.0, 0.0, 4.0, 0.0, 4.0, 3.0, 0.0, 3.0, 1.0, 1.0, 3.0, 1.0, 3.0, 2.0, 1.0, 2.0,
            ]));
            nested.extend_from_slice(&[0, 1, 1, 0x81, 0, 1, 1, 0x81]);
            let mut stream = base();
            stream.extend_from_slice(&region(2, 0, &path_node(&nested)));
            stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
            let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
            assert_eq!(px(&decoded, 1, 1), centre, "flags {flags:#x}");
            assert_eq!(px(&decoded, 0, 0), blue, "flags {flags:#x}");
        }
        // SetClipRegion intersect (mode 1) against a clip
        // rect covering columns 0..3, then fill red: only
        // the triangle inside the rect paints.
        let mut stream = base();
        stream.extend_from_slice(&region(2, 0, &path_node(&triangle(0))));
        stream.extend_from_slice(&plus(0x4032, 0, &floats(&[0.0, 0.0, 3.0, 3.0])));
        stream.extend_from_slice(&plus(0x4034, (1 << 8) | 2, &[]));
        stream.extend_from_slice(&fill_all);
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 2, 0), red);
        assert_eq!(px(&decoded, 3, 0), white);
        assert_eq!(px(&decoded, 0, 2), red);
        assert_eq!(px(&decoded, 2, 2), white);
        // RLE point types in the inline path: the triangle
        // types [0, 1, 0x81] as plain start, a line run of
        // one, plain closed line.
        let mut rle_triangle = dwords(&[0xDBC0_1002, 3, 0x1000]);
        rle_triangle.extend_from_slice(&floats(&[0.0, 0.0, 4.0, 0.0, 0.0, 3.0]));
        rle_triangle.extend_from_slice(&[0, 0x41, 1, 0x81]);
        let mut stream = base();
        stream.extend_from_slice(&region(2, 0, &path_node(&rle_triangle)));
        stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), blue);
        assert_eq!(px(&decoded, 3, 2), white);
        // Outside the subset / malformed path nodes fail
        // cleanly: unknown flag bits, a PathLength shorter
        // than the path data, and a PathLength past the end
        // of the region object.
        let short_len = {
            let mut v = dwords(&[0x1000_0001, 20]);
            v.extend_from_slice(&triangle(0)[..20]);
            v
        };
        let long_len = {
            let mut v = dwords(&[0x1000_0001, 400]);
            v.extend_from_slice(&triangle(0));
            v.push(0);
            v
        };
        for bad in [path_node(&triangle(0x0001)), short_len, long_len] {
            let mut stream = base();
            stream.extend_from_slice(&region(2, 0, &bad));
            stream.extend_from_slice(&plus(0x4013, 0x8002, &dwords(&[0xFF00_00C8])));
            stream.extend_from_slice(&fill_all);
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
    }

    /// EMF+ graphics containers (ENG-4): BeginContainer
    /// (DestRect/SrcRect/PageUnit), BeginContainerNoParams and
    /// EndContainer nest a fresh world transform and clip
    /// inside the outer ones (inner transform applied first,
    /// clips intersected even after an inner Replace/Reset),
    /// and EndContainer restores the outer state. Save and
    /// container blocks share one stack: ending a container
    /// discards saves made inside it. FillPolygon has no
    /// winding flag in MS-EMFPLUS (S/C/P only; the rest is
    /// reserved and must be ignored), so it always fills
    /// alternate. Unknown/duplicate container ids, a
    /// zero-size SrcRect, and restoring a discarded save fail
    /// cleanly.
    #[test]
    fn decode_to_rgb24_metafile_emf_plus_container() {
        let plus = |kind: u16, flags: u16, data: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let dwords = |ns: &[u32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let floats = |ns: &[f32]| {
            let mut v = Vec::new();
            for n in ns {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v
        };
        let comment = |records: &[u8]| {
            let mut data = b"EMF+".to_vec();
            data.extend_from_slice(records);
            let mut v = Vec::new();
            v.extend_from_slice(&70u32.to_le_bytes());
            v.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&data);
            v
        };
        let header = plus(0x4001, 0, &dwords(&[0xDBC0_1002, 1, 96, 96]));
        let clear = plus(0x4009, 0, &dwords(&[0xFFFF_FFFF]));
        // FillRects, inline ARGB, one compressed rect.
        let fill = |color: u32, rect: [i16; 4]| {
            let mut data = dwords(&[color, 1]);
            for n in rect {
                data.extend_from_slice(&n.to_le_bytes());
            }
            plus(0x400A, 0xC000, &data)
        };
        let begin = |unit: u16, dest: [f32; 4], src: [f32; 4], id: u32| {
            let mut data = floats(&dest);
            data.extend_from_slice(&floats(&src));
            data.extend_from_slice(&dwords(&[id]));
            plus(0x4027, unit, &data)
        };
        let begin_no_params = |id: u32| plus(0x4028, 0, &dwords(&[id]));
        let end = |id: u32| plus(0x4029, 0, &dwords(&[id]));
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let i = (y * 4 + x) * 3;
            [img.rgb24[i], img.rgb24[i + 1], img.rgb24[i + 2]]
        };
        let (red, green, blue, white) = ([200, 0, 0], [0, 200, 0], [0, 0, 200], [255, 255, 255]);
        let base = || {
            let mut stream = header.clone();
            stream.extend_from_slice(&clear);
            stream
        };
        // BeginContainer maps SrcRect (0,0,1,3) onto DestRect
        // (1,0,2,3) in pixels: the unit square at the origin
        // lands on device pixels (1,0) and (2,0). Resetting
        // the world transform inside drops only the container
        // mapping, and EndContainer restores the outer state.
        let mut stream = base();
        stream.extend_from_slice(&begin(2, [1.0, 0.0, 2.0, 3.0], [0.0, 0.0, 1.0, 3.0], 5));
        stream.extend_from_slice(&fill(0xFFC8_0000, [0, 0, 1, 1]));
        stream.extend_from_slice(&plus(0x402B, 0, &[])); // ResetWorldTransform
        stream.extend_from_slice(&fill(0xFF00_C800, [0, 2, 1, 1]));
        stream.extend_from_slice(&end(5));
        stream.extend_from_slice(&fill(0xFF00_00C8, [0, 1, 1, 1]));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 0, 0), white);
        assert_eq!(px(&decoded, 1, 0), red);
        assert_eq!(px(&decoded, 2, 0), red);
        assert_eq!(px(&decoded, 3, 0), white);
        assert_eq!(px(&decoded, 0, 2), green);
        assert_eq!(px(&decoded, 0, 1), blue);
        // The container PageUnit converts DestRect/SrcRect:
        // 3 points wide at 96 dpi is 4 device pixels.
        let mut stream = base();
        stream.extend_from_slice(&begin(3, [0.0, 0.0, 3.0, 3.0], [0.0, 0.0, 3.0, 3.0], 5));
        stream.extend_from_slice(&fill(0xFFC8_0000, [0, 0, 3, 1]));
        stream.extend_from_slice(&end(5));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 3, 0), red);
        assert_eq!(px(&decoded, 3, 1), white);
        // NoParams nesting composes with the outer transform
        // and clip: outer clip x<3 and translate (1,0), inner
        // translate (1,0) puts the origin at device x=2. An
        // inner clip Replace and ResetClip still intersect
        // the outer clip; EndContainer restores both.
        let mut stream = base();
        stream.extend_from_slice(&plus(0x4032, 0, &floats(&[0.0, 0.0, 3.0, 3.0])));
        stream.extend_from_slice(&plus(0x402A, 0, &floats(&[1.0, 0.0, 0.0, 1.0, 1.0, 0.0])));
        stream.extend_from_slice(&begin_no_params(7));
        stream.extend_from_slice(&plus(0x402D, 0, &floats(&[1.0, 0.0])));
        stream.extend_from_slice(&fill(0xFFC8_0000, [0, 0, 1, 1]));
        stream.extend_from_slice(&plus(0x4032, 0, &floats(&[0.0, 0.0, 1.0, 3.0])));
        stream.extend_from_slice(&fill(0xFF00_00C8, [0, 1, 2, 1]));
        stream.extend_from_slice(&plus(0x4031, 0, &[])); // ResetClip
        stream.extend_from_slice(&fill(0xFF00_C800, [0, 2, 2, 1]));
        stream.extend_from_slice(&end(7));
        stream.extend_from_slice(&fill(0xFFC8_C800, [0, 0, 1, 1]));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 2, 0), red);
        assert_eq!(px(&decoded, 1, 0), [200, 200, 0]);
        assert_eq!(px(&decoded, 2, 1), blue);
        assert_eq!(px(&decoded, 3, 1), white);
        assert_eq!(px(&decoded, 2, 2), green);
        assert_eq!(px(&decoded, 3, 2), white);
        // FillPolygon reserved flag bits are ignored and the
        // fill stays alternate: a square traced twice leaves
        // the centre unpainted even with bit 0x2000 set.
        let mut stream = base();
        stream.extend_from_slice(&fill(0xFFC8_0000, [0, 0, 4, 3]));
        let mut polygon = dwords(&[0xFF00_00C8, 8]);
        polygon.extend_from_slice(&floats(&[
            0.0, 0.0, 4.0, 0.0, 4.0, 3.0, 0.0, 3.0, 0.0, 0.0, 4.0, 0.0, 4.0, 3.0, 0.0, 3.0,
        ]));
        stream.extend_from_slice(&plus(0x400C, 0xA000, &polygon));
        let decoded = decode_to_rgb24(&wrap_emf(&comment(&stream))).unwrap();
        assert_eq!(px(&decoded, 1, 1), red);
        // Malformed container use fails cleanly: ending an
        // unknown or already-ended container, a zero-size
        // SrcRect, a duplicate nested id, and restoring a
        // save that EndContainer discarded.
        let mut discarded_save = base();
        discarded_save.extend_from_slice(&begin_no_params(9));
        discarded_save.extend_from_slice(&plus(0x4025, 2, &[])); // Save id 2
        discarded_save.extend_from_slice(&end(9));
        discarded_save.extend_from_slice(&plus(0x4026, 2, &[])); // Restore id 2
        for bad in [
            end(1),
            begin(2, [0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0, 1.0], 5),
            begin(7, [0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 1.0, 1.0], 5),
        ] {
            let mut stream = base();
            stream.extend_from_slice(&bad);
            stream.extend_from_slice(&fill(0xFFC8_0000, [0, 0, 1, 1]));
            assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        }
        let mut stream = base();
        stream.extend_from_slice(&begin_no_params(9));
        stream.extend_from_slice(&begin_no_params(9));
        assert!(decode_to_rgb24(&wrap_emf(&comment(&stream))).is_none());
        assert!(decode_to_rgb24(&wrap_emf(&comment(&discarded_save))).is_none());
    }

    /// Vector records outside the reproduced subset (text)
    /// must stay a decode failure rather than silently returning a
    /// partial image (AC27 residual), even mixed after a supported
    /// DIB blit.
    #[test]
    fn decode_to_rgb24_rejects_vector_wmf() {
        // META_EXTTEXTOUT (0x0A32): y, x, count, options,
        // string — one character.
        let mut p = Vec::new();
        for n in [0i16, 0, 1, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(b"A\0");
        let text = wmf_record(0x0A32, &p);
        assert!(decode_to_rgb24(&wrap_wmf(&text)).is_none());
        let mut mixed = wmf_stretch_dib(&dib_2x1(), 2, 1);
        mixed.extend_from_slice(&text);
        assert!(decode_to_rgb24(&wrap_wmf(&mixed)).is_none());
    }

    /// EMF wrapping `records`: EMR_HEADER (bounds 0,0..3,2) +
    /// records + EMR_EOF. The DIB blit lands at dest (1,1) 2x1, so
    /// the canvas keeps a black margin like GDI+ rasterization.
    fn wrap_emf(records: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&1u32.to_le_bytes()); // EMR_HEADER
        v.extend_from_slice(&88u32.to_le_bytes()); // header size
        for n in [0i32, 0, 3, 2] {
            v.extend_from_slice(&n.to_le_bytes()); // rclBounds
        }
        for n in [0i32, 0, 794, 529] {
            v.extend_from_slice(&n.to_le_bytes()); // rclFrame (.01mm)
        }
        v.extend_from_slice(&0x464D_4520u32.to_le_bytes()); // " EMF"
        v.extend_from_slice(&0x0001_0000u32.to_le_bytes()); // version
        v.extend_from_slice(&0u32.to_le_bytes()); // bytes (patched below)
        v.extend_from_slice(&0u32.to_le_bytes()); // records
        v.extend_from_slice(&0u16.to_le_bytes()); // handles
        v.extend_from_slice(&0u16.to_le_bytes()); // reserved
        v.extend_from_slice(&0u32.to_le_bytes()); // nDescription
        v.extend_from_slice(&0u32.to_le_bytes()); // offDescription
        v.extend_from_slice(&0u32.to_le_bytes()); // nPalEntries
        for n in [4i32, 3, 1, 1] {
            v.extend_from_slice(&n.to_le_bytes()); // device/mm size
        }
        assert_eq!(v.len(), 88);
        v.extend_from_slice(records);
        v.extend_from_slice(&14u32.to_le_bytes()); // EMR_EOF
        v.extend_from_slice(&20u32.to_le_bytes());
        v.extend_from_slice(&[0u8; 12]); // pal entries/offset + size
        let total = v.len() as u32;
        v[48..52].copy_from_slice(&total.to_le_bytes());
        v
    }

    /// EMR_STRETCHDIBITS (81) blitting `dib` to dest (1,1) 2x1.
    /// BMI and bits are separate buffers in the record.
    fn emf_stretch_dibits(dib: &[u8]) -> Vec<u8> {
        let (bmi, bits) = dib.split_at(40);
        let mut v = Vec::new();
        v.extend_from_slice(&81u32.to_le_bytes());
        v.extend_from_slice(&((80 + dib.len()) as u32).to_le_bytes());
        for n in [1i32, 1, 2, 1] {
            v.extend_from_slice(&n.to_le_bytes()); // bounds l,t,r,b
        }
        for n in [1i32, 1, 0, 0, 2, 1] {
            v.extend_from_slice(&n.to_le_bytes()); // xDest,yDest,xSrc,ySrc,cxSrc,cySrc
        }
        v.extend_from_slice(&80u32.to_le_bytes()); // offBmiSrc
        v.extend_from_slice(&(bmi.len() as u32).to_le_bytes()); // cbBmiSrc
        v.extend_from_slice(&((80 + bmi.len()) as u32).to_le_bytes()); // offBitsSrc
        v.extend_from_slice(&(bits.len() as u32).to_le_bytes()); // cbBitsSrc
        v.extend_from_slice(&0u32.to_le_bytes()); // DIB_RGB_COLORS
        v.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
        for n in [2i32, 1] {
            v.extend_from_slice(&n.to_le_bytes()); // cxDest, cyDest
        }
        assert_eq!(v.len(), 80);
        v.extend_from_slice(bmi);
        v.extend_from_slice(bits);
        v
    }

    #[test]
    fn decode_to_rgb24_accepts_emf_wrapping_dib() {
        let emf = wrap_emf(&emf_stretch_dibits(&dib_2x1()));
        let decoded = decode_to_rgb24(&emf).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let mut want = vec![0u8; 4 * 3 * 3];
        want[15..21].copy_from_slice(&[10, 20, 30, 200, 100, 50]);
        assert_eq!(decoded.rgb24, want);
        assert!(is_decodable_image(&emf));
    }

    /// Unsupported-vector EMF (EMR_EXTTEXTOUTW) and hostile record
    /// sizes stay decode failures, never panics or giant
    /// allocations.
    #[test]
    fn decode_to_rgb24_rejects_vector_and_hostile_emf() {
        let mut text = Vec::new();
        text.extend_from_slice(&84u32.to_le_bytes()); // EMR_EXTTEXTOUTW
        text.extend_from_slice(&40u32.to_le_bytes());
        for n in [0i32, 0, 2, 1, 0, 0, 2, 1] {
            text.extend_from_slice(&n.to_le_bytes());
        }
        assert!(decode_to_rgb24(&wrap_emf(&text)).is_none());
        // Record size running past the buffer.
        let mut bad = emf_stretch_dibits(&dib_2x1());
        bad[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_to_rgb24(&wrap_emf(&bad)).is_none());
        // Truncated metafiles of either flavour.
        let wmf = wrap_wmf(&wmf_stretch_dib(&dib_2x1(), 2, 1));
        assert!(decode_to_rgb24(&wmf[..30]).is_none());
        let emf = wrap_emf(&emf_stretch_dibits(&dib_2x1()));
        assert!(decode_to_rgb24(&emf[..60]).is_none());
    }

    /// Text/font records (ENG-4): font creation/selection and
    /// font-mapper state cannot draw, so they must not fail a
    /// metafile that otherwise rasterizes; a text record with
    /// zero characters draws no glyphs (only its ETO_OPAQUE
    /// rectangle fills, with the bk colour); any record with
    /// actual characters still fails cleanly, including inside
    /// a path bracket.
    #[test]
    fn decode_to_rgb24_metafile_text_records() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        fn u32s(ns: &[u32]) -> Vec<u8> {
            ns.iter().flat_map(|n| n.to_le_bytes()).collect()
        }
        // EMRTEXT: ref, nChars, offString, fOptions, rcl, offDx.
        fn emr_text(n: u32, options: u32, rect: (i32, i32, i32, i32)) -> Vec<u8> {
            let mut p = u32s(&[0, 0, n, 0, options]);
            for v in [rect.0, rect.1, rect.2, rect.3] {
                p.extend_from_slice(&v.to_le_bytes());
            }
            p.extend_from_slice(&0u32.to_le_bytes()); // offDx
            p
        }
        // EMR_EXTTEXTOUTA/W: bounds, mode, scales, EMRTEXT, string.
        fn ext_text(kind: u32, n: u32, options: u32, rect: (i32, i32, i32, i32)) -> Vec<u8> {
            let mut p = Vec::new();
            for v in [0i32, 0, 3, 2] {
                p.extend_from_slice(&v.to_le_bytes());
            }
            p.extend_from_slice(&1u32.to_le_bytes()); // GM_COMPATIBLE
            p.extend_from_slice(&1.0f32.to_le_bytes());
            p.extend_from_slice(&1.0f32.to_le_bytes());
            p.extend_from_slice(&emr_text(n, options, rect));
            let bytes = if kind == 84 { n * 2 } else { n } as usize;
            p.resize(p.len() + bytes.div_ceil(4) * 4, b'A');
            emf_rec(kind, &p)
        }
        // EMR_POLYTEXTOUTA/W: bounds, mode, scales, cStrings,
        // EMRTEXTs, strings.
        fn poly_text(kind: u32, texts: &[(u32, u32, (i32, i32, i32, i32))]) -> Vec<u8> {
            let mut p = Vec::new();
            for v in [0i32, 0, 3, 2] {
                p.extend_from_slice(&v.to_le_bytes());
            }
            p.extend_from_slice(&1u32.to_le_bytes());
            p.extend_from_slice(&1.0f32.to_le_bytes());
            p.extend_from_slice(&1.0f32.to_le_bytes());
            p.extend_from_slice(&(texts.len() as u32).to_le_bytes());
            for &(n, options, rect) in texts {
                p.extend_from_slice(&emr_text(n, options, rect));
            }
            let chars: u32 = texts.iter().map(|t| t.0).sum();
            let bytes = if kind == 97 { chars * 2 } else { chars } as usize;
            p.resize(p.len() + bytes.div_ceil(4) * 4, b'A');
            emf_rec(kind, &p)
        }
        // EMR_SMALLTEXTOUT: x, y, nChars, fOptions, mode,
        // scales, rcl (absent under ETO_NO_RECT), string.
        fn small_text(n: u32, options: u32, rect: (i32, i32, i32, i32)) -> Vec<u8> {
            let mut p = u32s(&[0, 0, n, options, 1]);
            p.extend_from_slice(&1.0f32.to_le_bytes());
            p.extend_from_slice(&1.0f32.to_le_bytes());
            if options & 0x100 == 0 {
                for v in [rect.0, rect.1, rect.2, rect.3] {
                    p.extend_from_slice(&v.to_le_bytes());
                }
            }
            p.resize(p.len() + (n as usize).div_ceil(4) * 4, b'A');
            emf_rec(108, &p)
        }
        let px = |img: &Rgb24Image, x: i32, y: i32| {
            let at = ((y * img.width + x) * 3) as usize;
            [img.rgb24[at], img.rgb24[at + 1], img.rgb24[at + 2]]
        };
        const OPAQUE: u32 = 0x2;
        const CLIPPED: u32 = 0x4;

        // Font create/select/delete + font-mapper state + a blit
        // decodes exactly like the blit alone.
        let mut recs = Vec::new();
        let mut font = u32s(&[1]);
        font.resize(4 + 92, 0); // ihFont + LOGFONTW
        recs.extend_from_slice(&emf_rec(82, &font)); // EXTCREATEFONTINDIRECTW
        recs.extend_from_slice(&emf_rec(37, &u32s(&[1]))); // SELECTOBJECT font
        recs.extend_from_slice(&emf_rec(109, &[0u8; 8])); // FORCEUFIMAPPING
        recs.extend_from_slice(&emf_rec(119, &u32s(&[0]))); // SETLINKEDUFIS
        recs.extend_from_slice(&emf_rec(104, &[0u8; 40])); // PIXELFORMAT
        recs.extend_from_slice(&emf_rec(40, &u32s(&[1]))); // DELETEOBJECT font
        recs.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(px(&decoded, 1, 1), [10, 20, 30]);
        assert_eq!(px(&decoded, 2, 1), [200, 100, 50]);

        // Zero-character text: only ETO_OPAQUE rectangles fill,
        // with the bk colour (red here).
        let mut recs = emf_rec(25, &u32s(&[0x0000_00FF])); // SETBKCOLOR red
        recs.extend_from_slice(&ext_text(83, 0, OPAQUE, (0, 0, 2, 1)));
        recs.extend_from_slice(&poly_text(
            97,
            &[(0, 0, (0, 0, 0, 0)), (0, OPAQUE, (2, 1, 4, 2))],
        ));
        recs.extend_from_slice(&small_text(0, OPAQUE, (0, 2, 1, 3)));
        recs.extend_from_slice(&small_text(0, 0x100, (0, 0, 4, 3))); // ETO_NO_RECT
        recs.extend_from_slice(&ext_text(84, 0, CLIPPED, (0, 0, 4, 3)));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        for (x, y) in [(0, 0), (1, 0), (2, 1), (3, 1), (0, 2)] {
            assert_eq!(px(&decoded, x, y), [255, 0, 0], "opaque at {x},{y}");
        }
        for (x, y) in [(2, 0), (0, 1), (1, 2), (3, 2)] {
            assert_eq!(px(&decoded, x, y), [0, 0, 0], "bare at {x},{y}");
        }

        // Empty text inside a path bracket adds no figure and
        // does not fill its opaque rectangle.
        let mut recs = emf_rec(25, &u32s(&[0x0000_00FF]));
        recs.extend_from_slice(&emf_rec(59, &[])); // BEGINPATH
        recs.extend_from_slice(&ext_text(84, 0, OPAQUE, (0, 0, 4, 3)));
        recs.extend_from_slice(&emf_rec(60, &[])); // ENDPATH
        recs.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(px(&decoded, 0, 0), [0, 0, 0]);
        assert_eq!(px(&decoded, 1, 1), [10, 20, 30]);

        // Any actual characters fail cleanly in every form,
        // mixed after a supported blit and inside a path.
        for text in [
            ext_text(83, 1, 0, (0, 0, 0, 0)),
            ext_text(84, 1, OPAQUE, (0, 0, 4, 3)),
            poly_text(96, &[(0, OPAQUE, (0, 0, 2, 1)), (1, 0, (0, 0, 0, 0))]),
            poly_text(97, &[(1, 0, (0, 0, 0, 0))]),
            small_text(1, 0, (0, 0, 0, 0)),
            small_text(1, 0x100, (0, 0, 0, 0)),
        ] {
            let mut mixed = emf_stretch_dibits(&dib_2x1());
            mixed.extend_from_slice(&text);
            assert!(decode_to_rgb24(&wrap_emf(&mixed)).is_none());
        }
        let mut recs = emf_rec(59, &[]);
        recs.extend_from_slice(&ext_text(84, 1, 0, (0, 0, 0, 0)));
        recs.extend_from_slice(&emf_rec(60, &[]));
        recs.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        // Malformed: opaque with ETO_NO_RECT, truncated EMRTEXT.
        let bad = ext_text(84, 0, OPAQUE | 0x100, (0, 0, 2, 1));
        assert!(decode_to_rgb24(&wrap_emf(&bad)).is_none());
        let truncated = emf_rec(84, &[0u8; 20]);
        assert!(decode_to_rgb24(&wrap_emf(&truncated)).is_none());

        // WMF: META_SETMAPPERFLAGS + font create/select/delete
        // around a blit; empty META_TEXTOUT is a no-op; empty
        // META_EXTTEXTOUT fills its opaque rectangle.
        let mut recs = wmf_record(0x0231, &1u16.to_le_bytes()); // SETMAPPERFLAGS
        recs.extend_from_slice(&wmf_record(0x02FB, &[0u8; 50])); // CREATEFONTINDIRECT
        recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes())); // SELECTOBJECT
        recs.extend_from_slice(&wmf_record(0x01F0, &0u16.to_le_bytes())); // DELETEOBJECT
                                                                          // META_TEXTOUT (0x0521): count, string, y, x.
        recs.extend_from_slice(&wmf_record(0x0521, &[0, 0, 0, 0, 0, 0]));
        recs.extend_from_slice(&wmf_stretch_dib(&dib_2x1(), 2, 1));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));

        let mut recs = wmf_record(0x0201, &0x0000_00FFu32.to_le_bytes()); // SETBKCOLOR
                                                                          // META_EXTTEXTOUT (0x0A32): y, x, count, options, rect
                                                                          // (left, top, right, bottom), string.
        let mut p = Vec::new();
        for n in [0i16, 0, 0, OPAQUE as i16, 0, 0, 1, 1] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x0A32, &p));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!(px(&decoded, 0, 0), [255, 0, 0]);
        assert_eq!(px(&decoded, 1, 0), [0, 0, 0]);

        // WMF text with characters, and the non-record 0x0235,
        // fail cleanly.
        let mut p = Vec::new();
        p.extend_from_slice(&1i16.to_le_bytes());
        p.extend_from_slice(b"A\0");
        p.extend_from_slice(&[0, 0, 0, 0]);
        assert!(decode_to_rgb24(&wrap_wmf(&wmf_record(0x0521, &p))).is_none());
        let mut p = Vec::new();
        for n in [0i16, 0, 1, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(b"A\0");
        assert!(decode_to_rgb24(&wrap_wmf(&wmf_record(0x0A32, &p))).is_none());
        let mut mixed = wmf_stretch_dib(&dib_2x1(), 2, 1);
        mixed.extend_from_slice(&wmf_record(0x0235, &0u16.to_le_bytes()));
        assert!(decode_to_rgb24(&wrap_wmf(&mixed)).is_none());
    }

    /// The other two blit forms: WMF META_DIBBITBLT in a
    /// non-placeable file, and EMF EMR_BITBLT (identity xformSrc).
    #[test]
    fn decode_to_rgb24_accepts_dibbitblt_and_emf_bitblt() {
        let mut p = Vec::new();
        p.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
        for n in [0i16, 0, 1, 2, 0, 0] {
            // ySrc, xSrc, height, width, yDest, xDest
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(&dib_2x1());
        let placeable = wrap_wmf(&wmf_record(0x0940, &p));
        let mut wmf = placeable[22..].to_vec(); // drop placeable header
        let words = (wmf.len() / 2) as u32;
        wmf[6..10].copy_from_slice(&words.to_le_bytes());
        let decoded = decode_to_rgb24(&wmf).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.rgb24, vec![10, 20, 30, 200, 100, 50]);

        let dib = dib_2x1();
        let (bmi, bits) = dib.split_at(40);
        let mut rec = Vec::new();
        rec.extend_from_slice(&76u32.to_le_bytes()); // EMR_BITBLT
        rec.extend_from_slice(&((100 + dib.len()) as u32).to_le_bytes());
        for n in [1i32, 1, 2, 1, 1, 1, 2, 1] {
            rec.extend_from_slice(&n.to_le_bytes()); // bounds + xDest,yDest,cxDest,cyDest
        }
        rec.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
        for n in [0i32, 0] {
            rec.extend_from_slice(&n.to_le_bytes()); // xSrc, ySrc
        }
        for f in [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0] {
            rec.extend_from_slice(&f.to_le_bytes()); // xformSrc identity
        }
        rec.extend_from_slice(&0u32.to_le_bytes()); // crBkColorSrc
        rec.extend_from_slice(&0u32.to_le_bytes()); // DIB_RGB_COLORS
        rec.extend_from_slice(&100u32.to_le_bytes()); // offBmiSrc
        rec.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
        rec.extend_from_slice(&140u32.to_le_bytes()); // offBitsSrc
        rec.extend_from_slice(&(bits.len() as u32).to_le_bytes());
        assert_eq!(rec.len(), 100);
        rec.extend_from_slice(bmi);
        rec.extend_from_slice(bits);
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        assert_eq!(decoded.rgb24[15..21], [10, 20, 30, 200, 100, 50]);
    }

    /// META_STRETCHDIB with an arbitrary ROP over the 2x1 DIB.
    fn wmf_stretch_dib_rop(rop: u32) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&rop.to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes()); // DIB_RGB_COLORS
        for n in [1i16, 2, 0, 0, 1, 2, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(&dib_2x1());
        wmf_record(0x0F43, &p)
    }

    /// Pattern-free ternary ROPs composite over the canvas like
    /// GDI: DSTINVERT inverts the black canvas, NOTSRCCOPY inverts
    /// the source, SRCPAINT ORs a second blit over the first.
    #[test]
    fn decode_to_rgb24_metafile_rop_compositing() {
        let decoded = decode_to_rgb24(&wrap_wmf(&wmf_stretch_dib_rop(0x0055_0009))).unwrap();
        assert_eq!(decoded.rgb24, vec![255; 6]); // DSTINVERT over black
        let decoded = decode_to_rgb24(&wrap_wmf(&wmf_stretch_dib_rop(0x0033_0008))).unwrap();
        assert_eq!(decoded.rgb24, vec![245, 235, 225, 55, 155, 205]); // NOTSRCCOPY
        let mut two = wmf_stretch_dib(&dib_2x1(), 2, 1);
        two.extend_from_slice(&wmf_stretch_dib_rop(0x00EE_0086)); // SRCPAINT
        let decoded = decode_to_rgb24(&wrap_wmf(&two)).unwrap();
        assert_eq!(decoded.rgb24, vec![10, 20, 30, 200, 100, 50]); // S | S == S
        let decoded = decode_to_rgb24(&wrap_wmf(&wmf_stretch_dib_rop(0x00FF_0062))).unwrap();
        assert_eq!(decoded.rgb24, vec![255; 6]); // WHITENESS
    }

    /// 108-byte EMF bitmap record (EMR_STRETCHBLT layout) with the
    /// given type and field at offset 40 (ROP / BLENDFUNCTION /
    /// crTransparent), blitting `dib` src (0,0,2,1) to dest (1,1,2,1).
    fn emf_blit108(kind: u32, field40: u32, dib: &[u8]) -> Vec<u8> {
        let (bmi, bits) = dib.split_at(40);
        let mut rec = Vec::new();
        rec.extend_from_slice(&kind.to_le_bytes());
        rec.extend_from_slice(&((108 + dib.len()) as u32).to_le_bytes());
        for n in [1i32, 1, 2, 1, 1, 1, 2, 1] {
            rec.extend_from_slice(&n.to_le_bytes()); // bounds + dest
        }
        rec.extend_from_slice(&field40.to_le_bytes());
        for n in [0i32, 0] {
            rec.extend_from_slice(&n.to_le_bytes()); // xSrc, ySrc
        }
        for f in [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0] {
            rec.extend_from_slice(&f.to_le_bytes()); // xformSrc identity
        }
        rec.extend_from_slice(&0u32.to_le_bytes()); // crBkColorSrc
        rec.extend_from_slice(&0u32.to_le_bytes()); // DIB_RGB_COLORS
        rec.extend_from_slice(&108u32.to_le_bytes()); // offBmiSrc
        rec.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
        rec.extend_from_slice(&148u32.to_le_bytes()); // offBitsSrc
        rec.extend_from_slice(&(bits.len() as u32).to_le_bytes());
        for n in [2i32, 1] {
            rec.extend_from_slice(&n.to_le_bytes()); // cxSrc, cySrc
        }
        assert_eq!(rec.len(), 108);
        rec.extend_from_slice(bmi);
        rec.extend_from_slice(bits);
        rec
    }

    /// EMR_ALPHABLEND (114) with constant alpha and
    /// EMR_TRANSPARENTBLT (116) with a transparent color composite
    /// over the black canvas; AC_SRC_ALPHA on a 24bpp source (no
    /// alpha channel) stays a failure.
    #[test]
    fn decode_to_rgb24_emf_alphablend_and_transparentblt() {
        // BLENDFUNCTION: BlendOp=AC_SRC_OVER, flags 0, SCA=128, fmt 0.
        let blend = u32::from_le_bytes([0, 0, 128, 0]);
        let decoded = decode_to_rgb24(&wrap_emf(&emf_blit108(114, blend, &dib_2x1()))).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        // (10*128 + 0*127 + 127) / 255 = 5, (200*128+127)/255 = 100...
        assert_eq!(decoded.rgb24[15..21], [5, 10, 15, 100, 50, 25]);
        // AC_SRC_ALPHA needs a 32bpp source; 24bpp is rejected.
        let blend = u32::from_le_bytes([0, 0, 255, 1]);
        assert!(decode_to_rgb24(&wrap_emf(&emf_blit108(114, blend, &dib_2x1()))).is_none());
        // crTransparent = RGB(10,20,30) as COLORREF 0x00BBGGRR:
        // first pixel skipped (stays black), second copied.
        let decoded =
            decode_to_rgb24(&wrap_emf(&emf_blit108(116, 0x001E_140A, &dib_2x1()))).unwrap();
        assert_eq!(decoded.rgb24[15..21], [0, 0, 0, 200, 100, 50]);
    }

    /// Bare DIB (BITMAPINFOHEADER) of the given depth: `table`
    /// is the colour table bytes, `rows` the raster rows in
    /// top-down order (stored bottom-up, DWORD-padded).
    fn dib_raw(
        w: i32,
        h: i32,
        bpp: u16,
        colors_used: u32,
        table: &[u8],
        rows: &[&[u8]],
    ) -> Vec<u8> {
        let stride = ((w as usize * bpp as usize + 31) / 32) * 4;
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&w.to_le_bytes());
        dib.extend_from_slice(&h.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&bpp.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&((stride * h as usize) as u32).to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&colors_used.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(table);
        for row in rows.iter().rev() {
            dib.extend_from_slice(row);
            dib.resize(dib.len() + stride - row.len(), 0);
        }
        dib
    }

    /// 1bpp mask DIB from top-down rows of 0/1 bits.
    fn mask_dib(rows: &[&[u8]]) -> Vec<u8> {
        let w = rows[0].len() as i32;
        let table = [0u8, 0, 0, 0, 255, 255, 255, 0];
        let packed: Vec<Vec<u8>> = rows
            .iter()
            .map(|row| {
                row.chunks(8)
                    .map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b) << (8 - c.len()))
                    .collect()
            })
            .collect();
        let refs: Vec<&[u8]> = packed.iter().map(|r| r.as_slice()).collect();
        dib_raw(w, rows.len() as i32, 1, 2, &table, &refs)
    }

    /// EMR_MASKBLT (78) / EMR_PLGBLT (79) record builder. For
    /// MaskBlt `dest` is (x, y, cx, cy) and `rop4` the ROP4; for
    /// PlgBlt `points` are the parallelogram corners and the
    /// source rect is (0, 0, src_w, src_h). `mask` is
    /// (dib, xMask, yMask) or absent (no mask bitmap).
    fn emf_mask_plg(
        kind: u32,
        rop4: u32,
        dest: (i32, i32, i32, i32),
        points: [(i32, i32); 3],
        src: &[u8],
        src_wh: (i32, i32),
        mask: Option<(&[u8], i32, i32)>,
    ) -> Vec<u8> {
        let fixed = if kind == 78 { 128 } else { 140 };
        let (src_bmi, src_bits) = src.split_at(40);
        let mask_len = mask.map_or(0, |(d, _, _)| d.len());
        let mut rec = Vec::new();
        rec.extend_from_slice(&kind.to_le_bytes());
        rec.extend_from_slice(&((fixed + src.len() + mask_len) as u32).to_le_bytes());
        for n in [0i32, 0, 3, 2] {
            rec.extend_from_slice(&n.to_le_bytes()); // bounds
        }
        if kind == 78 {
            for n in [dest.0, dest.1, dest.2, dest.3] {
                rec.extend_from_slice(&n.to_le_bytes());
            }
            rec.extend_from_slice(&rop4.to_le_bytes());
            for n in [0i32, 0] {
                rec.extend_from_slice(&n.to_le_bytes()); // xSrc, ySrc
            }
        } else {
            for (x, y) in points {
                rec.extend_from_slice(&x.to_le_bytes());
                rec.extend_from_slice(&y.to_le_bytes());
            }
            for n in [0i32, 0, src_wh.0, src_wh.1] {
                rec.extend_from_slice(&n.to_le_bytes()); // xSrc,ySrc,cxSrc,cySrc
            }
        }
        for f in [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0] {
            rec.extend_from_slice(&f.to_le_bytes()); // xformSrc identity
        }
        rec.extend_from_slice(&0u32.to_le_bytes()); // crBkColorSrc
        rec.extend_from_slice(&0u32.to_le_bytes()); // DIB_RGB_COLORS src
        rec.extend_from_slice(&(fixed as u32).to_le_bytes()); // offBmiSrc
        rec.extend_from_slice(&(src_bmi.len() as u32).to_le_bytes());
        rec.extend_from_slice(&((fixed + src_bmi.len()) as u32).to_le_bytes());
        rec.extend_from_slice(&(src_bits.len() as u32).to_le_bytes());
        let (mx, my) = mask.map_or((0, 0), |(_, x, y)| (x, y));
        rec.extend_from_slice(&mx.to_le_bytes());
        rec.extend_from_slice(&my.to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes()); // DIB_RGB_COLORS mask
        match mask {
            Some((dib, _, _)) => {
                let (bmi, bits) = dib.split_at(40 + 8); // header + 2-entry table
                rec.extend_from_slice(&((fixed + src.len()) as u32).to_le_bytes());
                rec.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
                rec.extend_from_slice(&((fixed + src.len() + bmi.len()) as u32).to_le_bytes());
                rec.extend_from_slice(&(bits.len() as u32).to_le_bytes());
            }
            None => rec.extend_from_slice(&[0u8; 16]),
        }
        assert_eq!(rec.len(), fixed);
        rec.extend_from_slice(src);
        if let Some((dib, _, _)) = mask {
            rec.extend_from_slice(dib);
        }
        rec
    }

    /// EMR_MASKBLT: mask bit 1 applies the foreground ROP, bit 0
    /// the background ROP (ROP4); no mask is a plain foreground
    /// blit; a mask that does not cover the dest fails.
    #[test]
    fn decode_to_rgb24_emf_maskblt() {
        // 4x1 24bpp source, distinct pixels.
        let src = dib_raw(
            4,
            1,
            24,
            0,
            &[],
            &[&[30, 20, 10, 60, 50, 40, 90, 80, 70, 120, 110, 100]],
        );
        // MAKEROP4(SRCCOPY, DSTINVERT) = back table << 24 | fore.
        let rop4 = 0x55CC_0020;
        let mask = mask_dib(&[&[1, 0, 1, 0]]);
        let rec = emf_mask_plg(
            78,
            rop4,
            (0, 0, 4, 1),
            [(0, 0); 3],
            &src,
            (4, 1),
            Some((&mask, 0, 0)),
        );
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        // Foreground copies src, background inverts black canvas.
        assert_eq!(
            decoded.rgb24[..12],
            [10, 20, 30, 255, 255, 255, 70, 80, 90, 255, 255, 255]
        );
        // Mask origin offset: 5-wide mask read from xMask=1.
        let mask = mask_dib(&[&[0, 1, 0, 1, 0]]);
        let rec = emf_mask_plg(
            78,
            rop4,
            (0, 0, 4, 1),
            [(0, 0); 3],
            &src,
            (4, 1),
            Some((&mask, 1, 0)),
        );
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        assert_eq!(
            decoded.rgb24[..12],
            [10, 20, 30, 255, 255, 255, 70, 80, 90, 255, 255, 255]
        );
        // No mask bitmap: plain foreground ROP everywhere.
        let rec = emf_mask_plg(78, rop4, (0, 0, 4, 1), [(0, 0); 3], &src, (4, 1), None);
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        assert_eq!(
            decoded.rgb24[..12],
            [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]
        );
        // Pattern foreground (PATCOPY, default white brush) with
        // BLACKNESS background.
        let rop4 = 0x00F0_0021;
        let mask = mask_dib(&[&[1, 0, 0, 1]]);
        let rec = emf_mask_plg(
            78,
            rop4,
            (0, 0, 4, 1),
            [(0, 0); 3],
            &src,
            (4, 1),
            Some((&mask, 0, 0)),
        );
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        assert_eq!(
            decoded.rgb24[..12],
            [255, 255, 255, 0, 0, 0, 0, 0, 0, 255, 255, 255]
        );
        // Mask too small to cover the dest rect: GDI fails the
        // blit, so the decode fails rather than guessing.
        let mask = mask_dib(&[&[1, 0]]);
        let rec = emf_mask_plg(
            78,
            0x55CC_0020,
            (0, 0, 4, 1),
            [(0, 0); 3],
            &src,
            (4, 1),
            Some((&mask, 0, 0)),
        );
        assert!(decode_to_rgb24(&wrap_emf(&rec)).is_none());
        // Unsupported ROP table in either half: failure.
        let mask = mask_dib(&[&[1, 0, 1, 0]]);
        let rec = emf_mask_plg(
            78,
            0x0FCC_0020,
            (0, 0, 4, 1),
            [(0, 0); 3],
            &src,
            (4, 1),
            Some((&mask, 0, 0)),
        );
        assert!(decode_to_rgb24(&wrap_emf(&rec)).is_none());
    }

    /// EMR_PLGBLT: affine map of the source rect onto the dest
    /// parallelogram (nearest neighbour, pixel-centre sampling);
    /// mask bit 0 leaves the dest untouched; a degenerate
    /// parallelogram fails.
    #[test]
    fn decode_to_rgb24_emf_plgblt() {
        // 2x2 source: A B / C D.
        let src = dib_raw(
            2,
            2,
            24,
            0,
            &[],
            &[&[30, 20, 10, 60, 50, 40], &[90, 80, 70, 120, 110, 100]],
        );
        // Shear: upper-left (1,0), upper-right (3,0), lower-left (0,2).
        let points = [(1, 0), (3, 0), (0, 2)];
        let rec = emf_mask_plg(79, 0, (0, 0, 0, 0), points, &src, (2, 2), None);
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let px = |x: usize, y: usize| &decoded.rgb24[(y * 4 + x) * 3..(y * 4 + x) * 3 + 3];
        assert_eq!(px(0, 0), [0, 0, 0]);
        assert_eq!(px(1, 0), [10, 20, 30]); // A
        assert_eq!(px(2, 0), [40, 50, 60]); // B
        assert_eq!(px(3, 0), [0, 0, 0]);
        assert_eq!(px(0, 1), [70, 80, 90]); // C
        assert_eq!(px(1, 1), [100, 110, 120]); // D
        assert_eq!(px(2, 1), [0, 0, 0]);
        assert_eq!(px(0, 2), [0, 0, 0]);
        // Mask keeps A and D only.
        let mask = mask_dib(&[&[1, 0], &[0, 1]]);
        let rec = emf_mask_plg(
            79,
            0,
            (0, 0, 0, 0),
            points,
            &src,
            (2, 2),
            Some((&mask, 0, 0)),
        );
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        let px = |x: usize, y: usize| &decoded.rgb24[(y * 4 + x) * 3..(y * 4 + x) * 3 + 3];
        assert_eq!(px(1, 0), [10, 20, 30]);
        assert_eq!(px(2, 0), [0, 0, 0]);
        assert_eq!(px(0, 1), [0, 0, 0]);
        assert_eq!(px(1, 1), [100, 110, 120]);
        // Degenerate parallelogram (zero area): failure.
        let rec = emf_mask_plg(
            79,
            0,
            (0, 0, 0, 0),
            [(0, 0), (0, 0), (0, 2)],
            &src,
            (2, 2),
            None,
        );
        assert!(decode_to_rgb24(&wrap_emf(&rec)).is_none());
    }

    /// EMR_ALPHABLEND with AC_SRC_ALPHA: premultiplied 32bpp
    /// source blended per-pixel, scaled by the constant alpha.
    #[test]
    fn decode_to_rgb24_emf_alphablend_per_pixel() {
        // BGRA premultiplied: (r100,g50,b25,a128), (0,0,0,0).
        let src = dib_raw(2, 1, 32, 0, &[], &[&[25, 50, 100, 128, 0, 0, 0, 0]]);
        let blend = u32::from_le_bytes([0, 0, 255, 1]); // SCA=255, AC_SRC_ALPHA
        let decoded = decode_to_rgb24(&wrap_emf(&emf_blit108(114, blend, &src))).unwrap();
        assert_eq!(decoded.rgb24[15..21], [100, 50, 25, 0, 0, 0]);
        // SCA=128 over black: premultiplied colour scaled by
        // 128/255 (100 -> 50, 50 -> 25, 25 -> 13).
        let blend = u32::from_le_bytes([0, 0, 128, 1]);
        let decoded = decode_to_rgb24(&wrap_emf(&emf_blit108(114, blend, &src))).unwrap();
        assert_eq!(decoded.rgb24[15..21], [50, 25, 13, 0, 0, 0]);
        // Non-premultiplied-looking data is still treated as
        // premultiplied, as GDI does: alpha 64, red 200 over
        // black stays 200 (not 200*64/255).
        let src = dib_raw(2, 1, 32, 0, &[], &[&[0, 0, 200, 64, 0, 0, 0, 0]]);
        let blend = u32::from_le_bytes([0, 0, 255, 1]);
        let decoded = decode_to_rgb24(&wrap_emf(&emf_blit108(114, blend, &src))).unwrap();
        assert_eq!(decoded.rgb24[15..18], [200, 0, 0]);
        // Unknown AlphaFormat: failure.
        let blend = u32::from_le_bytes([0, 0, 255, 2]);
        assert!(decode_to_rgb24(&wrap_emf(&emf_blit108(114, blend, &src))).is_none());
    }

    /// DIB_PAL_COLORS: the DIB colour table holds 16-bit indices
    /// into the palette selected with CREATEPALETTE +
    /// SELECTPALETTE (EMF and WMF), resolved at blit time;
    /// SETPALETTEENTRIES updates it; an out-of-range index fails.
    #[test]
    fn decode_to_rgb24_metafile_dib_pal_colors() {
        // 8bpp 2x1, colour table = palette indices [1, 0],
        // pixels [0, 1] -> palette[1], palette[0].
        let mut table = Vec::new();
        table.extend_from_slice(&1u16.to_le_bytes());
        table.extend_from_slice(&0u16.to_le_bytes());
        let dib = dib_raw(2, 1, 8, 2, &table, &[&[0, 1]]);
        let entries: [[u8; 4]; 2] = [[10, 20, 30, 0], [200, 100, 50, 0]]; // R,G,B,flags

        // EMF: CREATEPALETTE ih=1, SELECTPALETTE, STRETCHDIBITS
        // with UsageSrc=DIB_PAL_COLORS.
        let mut recs = Vec::new();
        recs.extend_from_slice(&49u32.to_le_bytes()); // EMR_CREATEPALETTE
        recs.extend_from_slice(&24u32.to_le_bytes());
        recs.extend_from_slice(&1u32.to_le_bytes()); // ihPal
        recs.extend_from_slice(&0x0300u16.to_le_bytes()); // palVersion
        recs.extend_from_slice(&2u16.to_le_bytes()); // palNumEntries
        for e in entries {
            recs.extend_from_slice(&e);
        }
        recs.extend_from_slice(&48u32.to_le_bytes()); // EMR_SELECTPALETTE
        recs.extend_from_slice(&12u32.to_le_bytes());
        recs.extend_from_slice(&1u32.to_le_bytes()); // ihPal
        let (bmi, bits) = dib.split_at(40 + 4);
        let mut blit = Vec::new();
        blit.extend_from_slice(&81u32.to_le_bytes()); // EMR_STRETCHDIBITS
        blit.extend_from_slice(&((80 + dib.len()) as u32).to_le_bytes());
        for n in [0i32, 0, 1, 0, 0, 0, 0, 0, 2, 1] {
            blit.extend_from_slice(&n.to_le_bytes()); // bounds + dest/src
        }
        blit.extend_from_slice(&80u32.to_le_bytes()); // offBmiSrc
        blit.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
        blit.extend_from_slice(&((80 + bmi.len()) as u32).to_le_bytes());
        blit.extend_from_slice(&(bits.len() as u32).to_le_bytes());
        blit.extend_from_slice(&1u32.to_le_bytes()); // DIB_PAL_COLORS
        blit.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
        for n in [2i32, 1] {
            blit.extend_from_slice(&n.to_le_bytes()); // cxDest, cyDest
        }
        assert_eq!(blit.len(), 80);
        blit.extend_from_slice(&dib);
        let mut emf = recs.clone();
        emf.extend_from_slice(&blit);
        let decoded = decode_to_rgb24(&wrap_emf(&emf)).unwrap();
        assert_eq!(decoded.rgb24[..6], [200, 100, 50, 10, 20, 30]);

        // SETPALETTEENTRIES recolours entry 0 before the blit.
        let mut emf = recs;
        emf.extend_from_slice(&50u32.to_le_bytes()); // EMR_SETPALETTEENTRIES
        emf.extend_from_slice(&24u32.to_le_bytes());
        emf.extend_from_slice(&1u32.to_le_bytes()); // ihPal
        emf.extend_from_slice(&0u32.to_le_bytes()); // iStart
        emf.extend_from_slice(&1u32.to_le_bytes()); // cEntries
        emf.extend_from_slice(&[1u8, 2, 3, 0]);
        emf.extend_from_slice(&blit);
        let decoded = decode_to_rgb24(&wrap_emf(&emf)).unwrap();
        assert_eq!(decoded.rgb24[..6], [200, 100, 50, 1, 2, 3]);

        // Out-of-range palette index: failure, not a wrong colour.
        let mut bad_table = Vec::new();
        bad_table.extend_from_slice(&7u16.to_le_bytes());
        bad_table.extend_from_slice(&0u16.to_le_bytes());
        let bad = dib_raw(2, 1, 8, 2, &bad_table, &[&[0, 1]]);
        let mut blit_bad = blit.clone();
        let at = blit_bad.len() - dib.len();
        blit_bad[at..].copy_from_slice(&bad);
        let mut emf = Vec::new();
        emf.extend_from_slice(&49u32.to_le_bytes());
        emf.extend_from_slice(&24u32.to_le_bytes());
        emf.extend_from_slice(&1u32.to_le_bytes());
        emf.extend_from_slice(&0x0300u16.to_le_bytes());
        emf.extend_from_slice(&2u16.to_le_bytes());
        for e in entries {
            emf.extend_from_slice(&e);
        }
        emf.extend_from_slice(&48u32.to_le_bytes());
        emf.extend_from_slice(&12u32.to_le_bytes());
        emf.extend_from_slice(&1u32.to_le_bytes());
        emf.extend_from_slice(&blit_bad);
        assert!(decode_to_rgb24(&wrap_emf(&emf)).is_none());

        // WMF: META_CREATEPALETTE + META_SELECTPALETTE +
        // META_STRETCHDIB with usage=DIB_PAL_COLORS.
        let mut p = Vec::new();
        p.extend_from_slice(&0x0300u16.to_le_bytes());
        p.extend_from_slice(&2u16.to_le_bytes());
        for e in entries {
            p.extend_from_slice(&e);
        }
        let mut wmf = wmf_record(0x00F7, &p); // META_CREATEPALETTE (slot 0)
        wmf.extend_from_slice(&wmf_record(0x0234, &0u16.to_le_bytes())); // SELECTPALETTE
        let mut p = Vec::new();
        p.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
        p.extend_from_slice(&1u16.to_le_bytes()); // DIB_PAL_COLORS
        for n in [1i16, 2, 0, 0, 1, 2, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(&dib);
        wmf.extend_from_slice(&wmf_record(0x0F43, &p)); // META_STRETCHDIB
        let decoded = decode_to_rgb24(&wrap_wmf(&wmf)).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.rgb24, vec![200, 100, 50, 10, 20, 30]);
    }

    /// EMR_SETDIBITSTODEVICE (80) and WMF META_SETDIBTODEV (0x0D33)
    /// full-scan forms copy the DIB; a partial scanline band
    /// copies just the scans its bits buffer holds, placed by
    /// iStartScan/ySrc measured from the DIB origin.
    #[test]
    fn decode_to_rgb24_setdibits_to_device() {
        let dib = dib_2x1();
        let (bmi, bits) = dib.split_at(40);
        let mut rec = Vec::new();
        rec.extend_from_slice(&80u32.to_le_bytes()); // EMR_SETDIBITSTODEVICE
        rec.extend_from_slice(&((76 + dib.len()) as u32).to_le_bytes());
        for n in [1i32, 1, 2, 1] {
            rec.extend_from_slice(&n.to_le_bytes()); // bounds
        }
        for n in [1i32, 1, 0, 0, 2, 1] {
            rec.extend_from_slice(&n.to_le_bytes()); // xDest,yDest,xSrc,ySrc,cxSrc,cySrc
        }
        rec.extend_from_slice(&76u32.to_le_bytes()); // offBmiSrc
        rec.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
        rec.extend_from_slice(&116u32.to_le_bytes()); // offBitsSrc
        rec.extend_from_slice(&(bits.len() as u32).to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes()); // DIB_RGB_COLORS
        rec.extend_from_slice(&0u32.to_le_bytes()); // iStartScan
        rec.extend_from_slice(&1u32.to_le_bytes()); // cScans
        assert_eq!(rec.len(), 76);
        rec.extend_from_slice(bmi);
        rec.extend_from_slice(bits);
        let decoded = decode_to_rgb24(&wrap_emf(&rec)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        assert_eq!(decoded.rgb24[15..21], [10, 20, 30, 200, 100, 50]);
        // Empty band (cScans=0): draws nothing, so alone it
        // leaves no image.
        let mut band = rec.clone();
        band[72..76].copy_from_slice(&0u32.to_le_bytes());
        assert!(decode_to_rgb24(&wrap_emf(&band)).is_none());

        // META_SETDIBTODEV params (reverse API order): usage,
        // numscans, startscan, srcY, srcX, extY, extX, destY, destX.
        let mut p = Vec::new();
        for n in [0i16, 1, 0, 0, 0, 1, 2, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(&dib);
        let decoded = decode_to_rgb24(&wrap_wmf(&wmf_record(0x0D33, &p))).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.rgb24, vec![10, 20, 30, 200, 100, 50]);

        // Partial bands. 2x4 DIB, rows top-to-bottom red
        // 40/30/20/10 (second column +1). Bottom-up scan 0 is
        // the bottom row (10), so the band iStartScan=1,
        // cScans=2 holds scans 1..3 (rows 20 then 30 in array
        // order); top-down scan 0 is the top row (40), so the
        // same band holds rows 30 then 20.
        let row = |r: u8| [0u8, 0, r, 0, 0, r + 1];
        let band_bits = |rows: [u8; 2]| -> Vec<u8> {
            let mut bits = Vec::new();
            for r in rows {
                bits.extend_from_slice(&row(r));
                bits.extend_from_slice(&[0, 0]); // DWORD pad
            }
            bits
        };
        let emf_band = |height: i32,
                        bits: &[u8],
                        dest: (i32, i32),
                        src: (i32, i32, i32, i32),
                        start: u32,
                        scans: u32|
         -> Vec<u8> {
            let full = dib_raw(
                2,
                height.abs(),
                24,
                0,
                &[],
                &[&row(40), &row(30), &row(20), &row(10)],
            );
            let mut bmi = full[..40].to_vec();
            bmi[8..12].copy_from_slice(&height.to_le_bytes());
            let mut rec = Vec::new();
            rec.extend_from_slice(&80u32.to_le_bytes());
            rec.extend_from_slice(&((76 + bmi.len() + bits.len()) as u32).to_le_bytes());
            for n in [0i32, 0, 3, 2] {
                rec.extend_from_slice(&n.to_le_bytes()); // bounds
            }
            for n in [dest.0, dest.1, src.0, src.1, src.2, src.3] {
                rec.extend_from_slice(&n.to_le_bytes());
            }
            rec.extend_from_slice(&76u32.to_le_bytes()); // offBmiSrc
            rec.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
            rec.extend_from_slice(&((76 + bmi.len()) as u32).to_le_bytes());
            rec.extend_from_slice(&(bits.len() as u32).to_le_bytes());
            rec.extend_from_slice(&0u32.to_le_bytes()); // DIB_RGB_COLORS
            rec.extend_from_slice(&start.to_le_bytes()); // iStartScan
            rec.extend_from_slice(&scans.to_le_bytes()); // cScans
            assert_eq!(rec.len(), 76);
            rec.extend_from_slice(&bmi);
            rec.extend_from_slice(bits);
            rec
        };
        // Canvas is 4x3 (wrap_emf bounds); the band rows land
        // at dest y=1 (red 30) and y=2 (red 20), y=0 stays
        // black, in every placement form below.
        let want_band = |decoded: &Rgb24Image| {
            assert_eq!((decoded.width, decoded.height), (4, 3));
            assert!(decoded.rgb24[..12].iter().all(|&c| c == 0));
            assert_eq!(decoded.rgb24[12..18], [30, 0, 0, 31, 0, 0]);
            assert_eq!(decoded.rgb24[24..30], [20, 0, 0, 21, 0, 0]);
        };
        // Bottom-up, source rect = the band itself.
        let rec = emf_band(4, &band_bits([20, 30]), (0, 1), (0, 1, 2, 2), 1, 2);
        want_band(&decode_to_rgb24(&wrap_emf(&rec)).unwrap());
        // Bottom-up, source rect = whole DIB: only the band's
        // scans are drawn, at their offset inside the rect.
        let rec = emf_band(4, &band_bits([20, 30]), (0, 0), (0, 0, 2, 4), 1, 2);
        want_band(&decode_to_rgb24(&wrap_emf(&rec)).unwrap());
        // Top-down, source rect = the band itself.
        let rec = emf_band(-4, &band_bits([30, 20]), (0, 1), (0, 1, 2, 2), 1, 2);
        want_band(&decode_to_rgb24(&wrap_emf(&rec)).unwrap());
        // Band past the DIB / disjoint from the source rect:
        // no-op, not a misplaced copy.
        let rec = emf_band(4, &band_bits([20, 30]), (0, 1), (0, 1, 2, 2), 4, 2);
        assert!(decode_to_rgb24(&wrap_emf(&rec)).is_none());

        // WMF bottom-up band: header height 4, bits hold only
        // scans 1..3. Placeable frame is the dest rect (2x2).
        let full = dib_raw(2, 4, 24, 0, &[], &[&row(40), &row(30), &row(20), &row(10)]);
        let mut band_dib = full[..40].to_vec();
        band_dib.extend_from_slice(&band_bits([20, 30]));
        let mut p = Vec::new();
        for n in [0i16, 2, 1, 1, 0, 2, 2, 1, 0] {
            // usage, numscans, startscan, srcY, srcX, extY,
            // extX, destY, destX
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(&band_dib);
        let decoded =
            decode_to_rgb24(&wrap_wmf_frame((0, 1, 2, 3), 96, &wmf_record(0x0D33, &p))).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(decoded.rgb24, vec![30, 0, 0, 31, 0, 0, 20, 0, 0, 21, 0, 0]);
    }

    /// WMF CREATEBRUSHINDIRECT (solid, COLORREF) + SELECTOBJECT.
    /// Object slots allocate lowest-first, so the caller passes the
    /// slot the creation will land in.
    fn wmf_solid_brush(slot: u16, colorref: u32) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&0u16.to_le_bytes()); // BS_SOLID
        p.extend_from_slice(&colorref.to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes()); // hatch
        let mut v = wmf_record(0x02FC, &p);
        v.extend_from_slice(&wmf_record(0x012D, &slot.to_le_bytes()));
        v
    }

    /// WMF CREATEPENINDIRECT (solid) + SELECTOBJECT.
    fn wmf_solid_pen(slot: u16, width: i16, colorref: u32) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&0u16.to_le_bytes()); // PS_SOLID
        p.extend_from_slice(&width.to_le_bytes());
        p.extend_from_slice(&0i16.to_le_bytes());
        p.extend_from_slice(&colorref.to_le_bytes());
        let mut v = wmf_record(0x02FA, &p);
        v.extend_from_slice(&wmf_record(0x012D, &slot.to_le_bytes()));
        v
    }

    /// Pure-vector WMF: red solid brush + blue pen, RECTANGLE
    /// (0,0)-(4,3). GDI excludes the right/bottom edges, so the
    /// canvas is 4x3, the border is pen blue, the interior red.
    #[test]
    fn decode_to_rgb24_wmf_vector_rectangle() {
        let mut recs = wmf_solid_brush(0, 0x0000_00FF); // red
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x00FF_0000)); // blue
        let mut p = Vec::new();
        for n in [3i16, 4, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes()); // bottom, right, top, left
        }
        recs.extend_from_slice(&wmf_record(0x041B, &p));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let blue = [0, 0, 255];
        let red = [255, 0, 0];
        let want: Vec<u8> = [
            blue, blue, blue, blue, blue, red, red, blue, blue, blue, blue, blue,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        assert!(is_decodable_image(&wrap_wmf(&recs)));
    }

    /// WMF ellipse (null pen via PS_NULL) + polygon fill-rule:
    /// a square traced twice fills under WINDING and is empty
    /// under ALTERNATE.
    #[test]
    fn decode_to_rgb24_wmf_ellipse_and_polygon_fill_rules() {
        // PS_NULL pen + white brush, ELLIPSE (0,0)-(4,3).
        let mut p = Vec::new();
        p.extend_from_slice(&5u16.to_le_bytes()); // PS_NULL
        p.extend_from_slice(&1i16.to_le_bytes());
        p.extend_from_slice(&0i16.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        let mut recs = wmf_record(0x02FA, &p);
        recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
        recs.extend_from_slice(&wmf_solid_brush(1, 0x00FF_FFFF));
        let mut p = Vec::new();
        for n in [3i16, 4, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x0418, &p)); // META_ELLIPSE
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let w = [255, 255, 255];
        let b = [0, 0, 0];
        let want: Vec<u8> = [b, w, w, b, w, w, w, w, b, w, w, b].concat();
        assert_eq!(decoded.rgb24, want);

        // Double-traced 3x3 square polygon, red fill, null pen.
        let square_twice = |fill_mode: u16| {
            let mut recs = wmf_record(0x0106, &fill_mode.to_le_bytes()); // SETPOLYFILLMODE
            let mut p = Vec::new();
            p.extend_from_slice(&5u16.to_le_bytes()); // PS_NULL
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            recs.extend_from_slice(&wmf_record(0x02FA, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
            recs.extend_from_slice(&wmf_solid_brush(1, 0x0000_00FF));
            let pts = [
                (0i16, 0i16),
                (3, 0),
                (3, 3),
                (0, 3),
                (0, 0),
                (3, 0),
                (3, 3),
                (0, 3),
            ];
            let mut p = Vec::new();
            p.extend_from_slice(&(pts.len() as i16).to_le_bytes());
            for (x, y) in pts {
                p.extend_from_slice(&x.to_le_bytes());
                p.extend_from_slice(&y.to_le_bytes());
            }
            recs.extend_from_slice(&wmf_record(0x0324, &p)); // META_POLYGON
            wrap_wmf(&recs)
        };
        let winding = decode_to_rgb24(&square_twice(2)).unwrap();
        assert_eq!((winding.width, winding.height), (3, 3));
        assert!(winding.rgb24.chunks_exact(3).all(|px| px == [255, 0, 0]));
        let alternate = decode_to_rgb24(&square_twice(1)).unwrap();
        assert!(alternate.rgb24.iter().all(|&c| c == 0));
    }

    /// WMF MOVETO/LINETO/POLYLINE with a solid pen, SAVEDC/
    /// RESTOREDC pen restore, and META_PATBLT PATCOPY with the
    /// selected solid brush.
    #[test]
    fn decode_to_rgb24_wmf_lines_patblt_savedc() {
        let mut recs = wmf_solid_pen(0, 1, 0x0000_FF00); // green pen
                                                         // MOVETO (0,0) then LINETO (3,0): endpoint excluded, so
                                                         // x=0,1,2 on row 0; canvas union still spans to x=2.
        let mut p = Vec::new();
        for n in [0i16, 0] {
            p.extend_from_slice(&n.to_le_bytes()); // y, x
        }
        recs.extend_from_slice(&wmf_record(0x0214, &p));
        let mut p = Vec::new();
        for n in [0i16, 3] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x0213, &p)); // META_LINETO
                                                         // SAVEDC, switch to red pen, vertical line x=0 y=1..3,
                                                         // RESTOREDC -1, green dot line x=2 y=1..2.
        recs.extend_from_slice(&wmf_record(0x001E, &[]));
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x0000_00FF));
        let mut p = Vec::new();
        for n in [1i16, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x0214, &p));
        let mut p = Vec::new();
        for n in [3i16, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x0213, &p));
        recs.extend_from_slice(&wmf_record(0x0127, &(-1i16).to_le_bytes()));
        let mut p = Vec::new();
        p.extend_from_slice(&2i16.to_le_bytes()); // count
        for (x, y) in [(2i16, 1i16), (2, 2)] {
            p.extend_from_slice(&x.to_le_bytes());
            p.extend_from_slice(&y.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x0325, &p)); // META_POLYLINE
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (3, 3));
        let g = [0, 255, 0];
        let r = [255, 0, 0];
        let b = [0, 0, 0];
        let want: Vec<u8> = [g, g, g, r, b, g, r, b, b].concat();
        assert_eq!(decoded.rgb24, want);

        // PATBLT PATCOPY 2x2 at (0,0) with blue brush; then a
        // DIB blit over the second row proves draw order mixes.
        let mut recs = wmf_solid_brush(0, 0x00FF_0000);
        let mut p = Vec::new();
        p.extend_from_slice(&0x00F0_0021u32.to_le_bytes()); // PATCOPY
        for n in [2i16, 2, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes()); // height, width, y, x
        }
        recs.extend_from_slice(&wmf_record(0x0225, &p)); // META_PATBLT
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert!(decoded.rgb24.chunks_exact(3).all(|px| px == [0, 0, 255]));
    }

    /// EMF vector: EMR_CREATEBRUSHINDIRECT/EMR_CREATEPEN +
    /// EMR_SELECTOBJECT (incl. stock NULL_PEN), EMR_RECTANGLE,
    /// EMR_POLYGON16, EMR_MOVETOEX/EMR_LINETO on the header-bounds
    /// canvas (4x3).
    #[test]
    fn decode_to_rgb24_emf_vector_shapes() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let mut recs = Vec::new();
        // CreateBrushIndirect ih=1, BS_SOLID red.
        let mut p = Vec::new();
        for n in [1u32, 0, 0x0000_00FF, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(39, &p));
        recs.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes())); // select brush
                                                                   // Stock NULL_PEN = 0x80000008.
        recs.extend_from_slice(&emf_rec(37, &0x8000_0008u32.to_le_bytes()));
        // Rectangle (0,0)-(4,2): rows 0..2 all red.
        let mut p = Vec::new();
        for n in [0i32, 0, 4, 2] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(43, &p));
        // CreatePen ih=2 solid green width 1, select, line row 2.
        let mut p = Vec::new();
        for n in [2u32, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        for n in [1i32, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(&0x0000_FF00u32.to_le_bytes());
        recs.extend_from_slice(&emf_rec(38, &p));
        recs.extend_from_slice(&emf_rec(37, &2u32.to_le_bytes()));
        let mut p = Vec::new();
        for n in [0i32, 2] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(27, &p)); // MOVETOEX
        let mut p = Vec::new();
        for n in [4i32, 2] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(54, &p)); // LINETO (endpoint excluded)
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let r = [255, 0, 0];
        let g = [0, 255, 0];
        let want: Vec<u8> = [r, r, r, r, r, r, r, r, g, g, g, g].concat();
        assert_eq!(decoded.rgb24, want);

        // EMR_POLYGON16 triangle + EMR_ROUNDRECT corner check on a
        // fresh file: blue fill, null pen.
        let mut recs = Vec::new();
        let mut p = Vec::new();
        for n in [1u32, 0, 0x00FF_0000, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(39, &p));
        recs.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes()));
        recs.extend_from_slice(&emf_rec(37, &0x8000_0008u32.to_le_bytes()));
        let mut p = Vec::new();
        for n in [0i32, 0, 3, 2] {
            p.extend_from_slice(&n.to_le_bytes()); // bounds
        }
        p.extend_from_slice(&3u32.to_le_bytes()); // count
        for (x, y) in [(0i16, 0i16), (4, 0), (0, 3)] {
            p.extend_from_slice(&x.to_le_bytes());
            p.extend_from_slice(&y.to_le_bytes());
        }
        p.extend_from_slice(&0u16.to_le_bytes()); // pad to DWORD
        recs.extend_from_slice(&emf_rec(86, &p)); // EMR_POLYGON16
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        // Hypotenuse x/4 + y/3 = 1; pixel centres inside: row0
        // x=0,1,2; row1 x=0,1; row2 x=0.
        let bl = [0, 0, 255];
        let bk = [0, 0, 0];
        let want: Vec<u8> = [bl, bl, bl, bk, bl, bl, bk, bk, bl, bk, bk, bk].concat();
        assert_eq!(decoded.rgb24, want);
    }

    /// Stock DC_BRUSH (18) / DC_PEN (19) paint with the DC
    /// brush/pen colours (defaults white / black; no
    /// EMR_SETDCBRUSHCOLOR record exists — a GDI recorder
    /// synthesises ordinary create/select records for
    /// SetDCBrushColor/SetDCPenColor). SaveDC/RestoreDC restore
    /// the selection, FILLRGN can name DC_BRUSH, the
    /// DEFAULT_GUI_FONT stock font (17) is a no-op, and unknown
    /// stock indexes (9, 20) fail cleanly.
    #[test]
    fn decode_to_rgb24_emf_dc_brush_pen_stock() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let i32s = |ns: &[i32]| {
            let mut p = Vec::new();
            for n in ns {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p
        };
        let select_stock = |index: u32| emf_rec(37, &(0x8000_0000u32 | index).to_le_bytes());
        let rect = |l: i32, t: i32, r: i32, b: i32| emf_rec(43, &i32s(&[l, t, r, b]));

        let mut recs = Vec::new();
        recs.extend_from_slice(&select_stock(17)); // DEFAULT_GUI_FONT
        recs.extend_from_slice(&select_stock(18)); // DC_BRUSH (white)
        recs.extend_from_slice(&select_stock(8)); // NULL_PEN
        recs.extend_from_slice(&rect(0, 0, 4, 3)); // white ground
        recs.extend_from_slice(&select_stock(19)); // DC_PEN (black)
        recs.extend_from_slice(&rect(2, 0, 4, 2));
        recs.extend_from_slice(&emf_rec(33, &[])); // SAVEDC
        recs.extend_from_slice(&select_stock(4)); // BLACK_BRUSH
        recs.extend_from_slice(&select_stock(6)); // WHITE_PEN
        recs.extend_from_slice(&rect(0, 2, 2, 3));
        recs.extend_from_slice(&emf_rec(34, &i32s(&[-1]))); // RESTOREDC
        recs.extend_from_slice(&rect(2, 2, 4, 3));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let w = [255, 255, 255];
        let bk = [0, 0, 0];
        let want: Vec<u8> = [w, w, bk, bk, w, w, bk, bk, w, w, bk, bk].concat();
        assert_eq!(decoded.rgb24, want);

        // FILLRGN naming stock DC_BRUSH fills white.
        let mut data = Vec::new();
        data.extend_from_slice(&32u32.to_le_bytes()); // dwSize
        data.extend_from_slice(&1u32.to_le_bytes()); // RDH_RECTANGLES
        data.extend_from_slice(&1u32.to_le_bytes()); // nCount
        data.extend_from_slice(&16u32.to_le_bytes()); // nRgnSize
        data.extend_from_slice(&i32s(&[0, 0, 2, 1])); // rcBound
        data.extend_from_slice(&i32s(&[0, 0, 2, 1]));
        let mut p = i32s(&[0, 0, 2, 1]); // rclBounds
        p.extend_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend_from_slice(&0x8000_0012u32.to_le_bytes()); // DC_BRUSH
        p.extend_from_slice(&data);
        let decoded = decode_to_rgb24(&wrap_emf(&emf_rec(71, &p))).unwrap();
        assert_eq!(decoded.rgb24[..6], [255, 255, 255, 255, 255, 255]);

        // Unknown stock indexes fail cleanly.
        for index in [9u32, 20] {
            let mut recs = select_stock(index);
            recs.extend_from_slice(&rect(0, 0, 2, 2));
            assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none(), "stock {index}");
        }
    }

    /// Unsupported vector state still fails cleanly instead of
    /// rendering wrong: a BS_PATTERN indirect brush (no bitmap
    /// in the record), a WMF PS_USERSTYLE pen (no style array
    /// in that record form), an
    /// out-of-range hatch style, and a pattern
    /// ROP whose hatched brush has a TRANSPARENT bk mode. The
    /// same pattern ROP with a solid brush composites
    /// (MERGECOPY = S & brush).
    #[test]
    fn decode_to_rgb24_metafile_unsupported_vector_state() {
        let rect = |function: u16| {
            let mut p = Vec::new();
            for n in [2i16, 2, 0, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            wmf_record(function, &p)
        };
        // Indirect pattern brush (BS_PATTERN) + rectangle.
        let mut p = Vec::new();
        p.extend_from_slice(&3u16.to_le_bytes());
        p.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes());
        let mut recs = wmf_record(0x02FC, &p);
        recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
        recs.extend_from_slice(&rect(0x041B));
        assert!(decode_to_rgb24(&wrap_wmf(&recs)).is_none());

        // Hatched brush with hatch style 6 (past HS_DIAGCROSS).
        let mut p = Vec::new();
        p.extend_from_slice(&2u16.to_le_bytes());
        p.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
        p.extend_from_slice(&6u16.to_le_bytes());
        let mut recs = wmf_record(0x02FC, &p);
        recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
        recs.extend_from_slice(&rect(0x041B));
        assert!(decode_to_rgb24(&wrap_wmf(&recs)).is_none());

        // PS_USERSTYLE pen + line (WMF carries no style array).
        for (style, draw) in [(7u16, rect(0x0213))] {
            let mut p = Vec::new();
            p.extend_from_slice(&style.to_le_bytes());
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
            let mut recs = wmf_record(0x02FA, &p);
            recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
            recs.extend_from_slice(&draw);
            assert!(decode_to_rgb24(&wrap_wmf(&recs)).is_none(), "{style}");
        }

        // MERGECOPY with solid brush RGB(255,0,255): S & pattern.
        let mut recs = wmf_solid_brush(0, 0x00FF_00FF);
        recs.extend_from_slice(&wmf_stretch_dib_rop(0x00C0_00CA));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!(decoded.rgb24, vec![10, 0, 30, 200, 0, 50]);
    }

    /// Hatched brushes fill with the 8x8 GDI hatch: foreground on
    /// the hatch lines, bk colour between them under OPAQUE,
    /// untouched under TRANSPARENT; EMF brush origin shifts the
    /// pattern; a hatched pattern ROP (PatBlt PATCOPY) takes the
    /// pattern pixel per destination pixel.
    #[test]
    fn decode_to_rgb24_metafile_hatched_brush() {
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        let black = [0, 0, 0];
        // WMF: HS_HORIZONTAL red brush, null pen, bk green,
        // RECTANGLE (0,0)-(8,8). The horizontal hatch line sits
        // at y == 4 (mod 8); other rows are the bk colour.
        let hatched_rect = |bk_mode: u16| {
            let mut recs = wmf_record(0x0102, &bk_mode.to_le_bytes()); // SETBKMODE
            recs.extend_from_slice(&wmf_record(0x0201, &0x0000_FF00u32.to_le_bytes())); // SETBKCOLOR green
            let mut p = Vec::new();
            p.extend_from_slice(&5u16.to_le_bytes()); // PS_NULL
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            recs.extend_from_slice(&wmf_record(0x02FA, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
            let mut p = Vec::new();
            p.extend_from_slice(&2u16.to_le_bytes()); // BS_HATCHED
            p.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // red
            p.extend_from_slice(&0u16.to_le_bytes()); // HS_HORIZONTAL
            recs.extend_from_slice(&wmf_record(0x02FC, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &1u16.to_le_bytes()));
            let mut p = Vec::new();
            for n in [8i16, 8, 0, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            recs.extend_from_slice(&wmf_record(0x041B, &p));
            recs
        };
        let decoded = decode_to_rgb24(&wrap_wmf(&hatched_rect(2))).unwrap(); // OPAQUE
        assert_eq!((decoded.width, decoded.height), (8, 8));
        for y in 0..8 {
            for x in 0..8 {
                let px = &decoded.rgb24[(y * 8 + x) * 3..(y * 8 + x) * 3 + 3];
                assert_eq!(px, if y == 4 { red } else { green }, "({x},{y})");
            }
        }
        // TRANSPARENT: only the hatch line is painted.
        let decoded = decode_to_rgb24(&wrap_wmf(&hatched_rect(1))).unwrap();
        for y in 0..8 {
            let px = &decoded.rgb24[y * 24..y * 24 + 3];
            assert_eq!(px, if y == 4 { red } else { black }, "row {y}");
        }

        // EMF: HS_CROSS red brush, bk green, brush origin
        // (-4,-4) so the cross lines land on x == 0 / y == 0 of
        // the 4x3 header canvas; stock null pen; RECTANGLE
        // (0,0)-(4,3).
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let mut recs = emf_rec(25, &0x0000_FF00u32.to_le_bytes()); // SETBKCOLOR green
        let mut p = Vec::new();
        for n in [-4i32, -4] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(13, &p)); // SETBRUSHORGEX
        recs.extend_from_slice(&emf_rec(37, &0x8000_0008u32.to_le_bytes())); // stock NULL_PEN
        let mut p = Vec::new();
        for n in [1u32, 2, 0x0000_00FF, 4] {
            p.extend_from_slice(&n.to_le_bytes()); // ih, BS_HATCHED, red, HS_CROSS
        }
        recs.extend_from_slice(&emf_rec(39, &p)); // CREATEBRUSHINDIRECT
        recs.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes()));
        let mut p = Vec::new();
        for n in [0i32, 0, 4, 3] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(43, &p)); // RECTANGLE
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            red, red, red, red, //
            red, green, green, green, //
            red, green, green, green,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // WMF PatBlt PATCOPY (0,0,8,1) with an HS_VERTICAL red
        // brush over bk green: only x == 4 is foreground.
        let mut recs = wmf_record(0x0201, &0x0000_FF00u32.to_le_bytes());
        let mut p = Vec::new();
        p.extend_from_slice(&2u16.to_le_bytes()); // BS_HATCHED
        p.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
        p.extend_from_slice(&1u16.to_le_bytes()); // HS_VERTICAL
        recs.extend_from_slice(&wmf_record(0x02FC, &p));
        recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
        let mut p = Vec::new();
        p.extend_from_slice(&0x00F0_0021u32.to_le_bytes()); // PATCOPY
        for n in [1i16, 8, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes()); // height, width, y, x
        }
        recs.extend_from_slice(&wmf_record(0x0225, &p)); // META_PATBLT
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (8, 1));
        let want: Vec<u8> = [green, green, green, green, red, green, green, green].concat();
        assert_eq!(decoded.rgb24, want);
        // The same PatBlt under TRANSPARENT bk mode is not
        // reproduced (pattern operand undefined there).
        let mut transparent = wmf_record(0x0102, &1u16.to_le_bytes());
        transparent.extend_from_slice(&recs);
        assert!(decode_to_rgb24(&wrap_wmf(&transparent)).is_none());

        // WMF META_SETBRUSHORG (0x0207, params y, x) shifts the
        // hatch phase like EMR_SETBRUSHORGEX: origin y = 3 puts
        // the HS_HORIZONTAL line at y == 7 instead of y == 4.
        // The origin is DC state, so SAVEDC/RESTOREDC restores
        // it (set 3, save, set 0, restore -> still 3).
        let set_org = |y: i16, x: i16| {
            let mut p = Vec::new();
            p.extend_from_slice(&y.to_le_bytes());
            p.extend_from_slice(&x.to_le_bytes());
            wmf_record(0x0207, &p)
        };
        let mut recs = set_org(3, 0);
        recs.extend_from_slice(&hatched_rect(2));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        for y in 0..8 {
            let px = &decoded.rgb24[y * 24..y * 24 + 3];
            assert_eq!(px, if y == 7 { red } else { green }, "row {y}");
        }
        let mut recs = set_org(3, 0);
        recs.extend_from_slice(&wmf_record(0x001E, &[])); // SAVEDC
        recs.extend_from_slice(&set_org(0, 0));
        recs.extend_from_slice(&wmf_record(0x0127, &(-1i16).to_le_bytes())); // RESTOREDC
        recs.extend_from_slice(&hatched_rect(2));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        for y in 0..8 {
            let px = &decoded.rgb24[y * 24..y * 24 + 3];
            assert_eq!(px, if y == 7 { red } else { green }, "restored row {y}");
        }

        // Phase anchors to device coordinates, not shape
        // bounds: the same hatched RECTANGLE moved to
        // (0,3)-(8,11) keeps its line at device y == 4, not at
        // shape-relative row 4 (device y == 7). Rows above the
        // shape stay black on the expanded placeable canvas.
        let mut recs = hatched_rect(2);
        recs.truncate(recs.len() - 14); // drop the RECTANGLE record
        let mut p = Vec::new();
        for n in [11i16, 8, 3, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x041B, &p));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (8, 11));
        for y in 0..11 {
            let px = &decoded.rgb24[y * 24..y * 24 + 3];
            let want = if y < 3 {
                black
            } else if y == 4 {
                red
            } else {
                green
            };
            assert_eq!(px, want, "offset row {y}");
        }

        // Exact phase within the 8x8 cell for all six styles
        // at brush origin (0,0), per the GDI hatch pattern
        // surfaces (ReactOS win32ss/gdi/eng/engbrush.c
        // gaulHatchBrushes: the foreground line is row 4 for
        // HS_HORIZONTAL, column 4 for HS_VERTICAL, both for
        // HS_CROSS, and the two diagonals corner to corner;
        // MS-WMF HatchStyle fixes HS_FDIAGONAL as downward
        // and HS_BDIAGONAL as upward). The upper-left pixel
        // of the pattern anchors at the brush origin
        // (MS-RDPEGDI BrushOrgX/Y), so a shifted origin
        // shifts the diagonal with it.
        let styled_rect = |hatch: u16| {
            let mut recs = wmf_record(0x0102, &2u16.to_le_bytes()); // SETBKMODE OPAQUE
            recs.extend_from_slice(&wmf_record(0x0201, &0x0000_FF00u32.to_le_bytes())); // bk green
            let mut p = Vec::new();
            p.extend_from_slice(&5u16.to_le_bytes()); // PS_NULL
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            recs.extend_from_slice(&wmf_record(0x02FA, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
            let mut p = Vec::new();
            p.extend_from_slice(&2u16.to_le_bytes()); // BS_HATCHED
            p.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // red
            p.extend_from_slice(&hatch.to_le_bytes());
            recs.extend_from_slice(&wmf_record(0x02FC, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &1u16.to_le_bytes()));
            let mut p = Vec::new();
            for n in [8i16, 8, 0, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            recs.extend_from_slice(&wmf_record(0x041B, &p));
            recs
        };
        for hatch in 0..=5u16 {
            let decoded = decode_to_rgb24(&wrap_wmf(&styled_rect(hatch))).unwrap();
            assert_eq!((decoded.width, decoded.height), (8, 8));
            for y in 0..8i64 {
                for x in 0..8i64 {
                    let on = match hatch {
                        0 => y == 4,
                        1 => x == 4,
                        2 => x == y,
                        3 => x + y == 7,
                        4 => x == 4 || y == 4,
                        _ => x == y || x + y == 7,
                    };
                    let px = &decoded.rgb24[((y * 8 + x) * 3) as usize..][..3];
                    assert_eq!(px, if on { red } else { green }, "hatch {hatch} ({x},{y})");
                }
            }
        }
        // HS_FDIAGONAL with brush origin (1,2): the diagonal
        // runs through (1,2), (2,3), ... wrapping in the cell.
        let mut recs = set_org(2, 1);
        recs.extend_from_slice(&styled_rect(2));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        for y in 0..8i64 {
            for x in 0..8i64 {
                let on = (x - 1).rem_euclid(8) == (y - 2).rem_euclid(8);
                let px = &decoded.rgb24[((y * 8 + x) * 3) as usize..][..3];
                assert_eq!(px, if on { red } else { green }, "shifted diag ({x},{y})");
            }
        }
    }

    /// Pattern brushes tile from the brush origin: WMF
    /// META_CREATEPATTERNBRUSH (mono Bitmap16: 0 bit = text
    /// colour, 1 bit = bk colour) and META_DIBCREATEPATTERNBRUSH
    /// (colour DIB, also as a PatBlt pattern operand), EMF
    /// EMR_CREATEMONOBRUSH and EMR_CREATEDIBPATTERNBRUSHPT.
    /// DIB_PAL_COLORS usage stays unsupported.
    #[test]
    fn decode_to_rgb24_metafile_pattern_brush() {
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        let null_pen = |slot: u16| {
            let mut p = Vec::new();
            p.extend_from_slice(&5u16.to_le_bytes()); // PS_NULL
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            let mut v = wmf_record(0x02FA, &p);
            v.extend_from_slice(&wmf_record(0x012D, &slot.to_le_bytes()));
            v
        };
        let wmf_rect = |w: i16, h: i16| {
            let mut p = Vec::new();
            for n in [h, w, 0, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            wmf_record(0x041B, &p)
        };

        // WMF mono pattern 2x2, text red / bk green, rectangle
        // 4x4: rows alternate [green, red] / [red, green] tiled.
        let mut recs = wmf_record(0x0209, &0x0000_00FFu32.to_le_bytes()); // SETTEXTCOLOR red
        recs.extend_from_slice(&wmf_record(0x0201, &0x0000_FF00u32.to_le_bytes())); // SETBKCOLOR green
        recs.extend_from_slice(&null_pen(0));
        let mut p = Vec::new();
        for n in [0u16, 2, 2, 2] {
            p.extend_from_slice(&n.to_le_bytes()); // type, width, height, widthBytes
        }
        p.extend_from_slice(&[1, 1]); // planes, bitsPixel
        p.extend_from_slice(&[0b1000_0000, 0, 0b0100_0000, 0]); // top-down rows
        recs.extend_from_slice(&wmf_record(0x01F9, &p)); // META_CREATEPATTERNBRUSH
        recs.extend_from_slice(&wmf_record(0x012D, &1u16.to_le_bytes()));
        recs.extend_from_slice(&wmf_rect(4, 4));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 4));
        let want: Vec<u8> = [
            green, red, green, red, //
            red, green, red, green, //
            green, red, green, red, //
            red, green, red, green,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // WMF DIB pattern (dib_2x1 colours) as PatBlt PATCOPY
        // operand, 4x2: the 2x1 pattern tiles both ways.
        let a = [10, 20, 30];
        let b = [200, 100, 50];
        let dib_patblt = |usage: u16| {
            let mut p = Vec::new();
            p.extend_from_slice(&usage.to_le_bytes());
            p.extend_from_slice(&dib_2x1());
            let mut recs = wmf_record(0x0142, &p); // META_DIBCREATEPATTERNBRUSH
            recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
            let mut p = Vec::new();
            p.extend_from_slice(&0x00F0_0021u32.to_le_bytes()); // PATCOPY
            for n in [2i16, 4, 0, 0] {
                p.extend_from_slice(&n.to_le_bytes()); // height, width, y, x
            }
            recs.extend_from_slice(&wmf_record(0x0225, &p)); // META_PATBLT
            recs
        };
        let decoded = decode_to_rgb24(&wrap_wmf(&dib_patblt(0))).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 2));
        let want: Vec<u8> = [a, b, a, b, a, b, a, b].concat();
        assert_eq!(decoded.rgb24, want);
        // DIB_PAL_COLORS on a 24bpp DIB (no colour table) is
        // the same pattern; an unknown usage stays unsupported.
        let decoded = decode_to_rgb24(&wrap_wmf(&dib_patblt(1))).unwrap();
        assert_eq!(decoded.rgb24, want);
        assert!(decode_to_rgb24(&wrap_wmf(&dib_patblt(2))).is_none());

        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let emf_pattern = |kind: u32, bmi: &[u8], bits: &[u8]| {
            let mut p = Vec::new();
            for n in [
                1u32,
                0,
                32,
                bmi.len() as u32,
                32 + bmi.len() as u32,
                bits.len() as u32,
            ] {
                p.extend_from_slice(&n.to_le_bytes()); // ih, usage, off/cb bmi, off/cb bits
            }
            p.extend_from_slice(bmi);
            p.extend_from_slice(bits);
            emf_rec(kind, &p)
        };
        let emf_rect = {
            let mut p = Vec::new();
            for n in [0i32, 0, 4, 3] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            emf_rec(43, &p) // RECTANGLE
        };

        // EMF colour DIB pattern with brush origin (1,0): the
        // tile phase shifts so x=0 takes pattern column 1.
        let dib = dib_2x1();
        let mut recs = emf_rec(37, &0x8000_0008u32.to_le_bytes()); // stock NULL_PEN
        let mut p = Vec::new();
        for n in [1i32, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(13, &p)); // SETBRUSHORGEX
        recs.extend_from_slice(&emf_pattern(94, &dib[..40], &dib[40..]));
        recs.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes()));
        recs.extend_from_slice(&emf_rect);
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [b, a, b, a, b, a, b, a, b, a, b, a].concat();
        assert_eq!(decoded.rgb24, want);

        // EMF mono pattern 2x2 (1bpp DIB, bottom-up bits, palette
        // ignored), text red / bk green over the 4x3 canvas.
        let mut bmi = Vec::new();
        bmi.extend_from_slice(&40u32.to_le_bytes());
        bmi.extend_from_slice(&2i32.to_le_bytes()); // width
        bmi.extend_from_slice(&2i32.to_le_bytes()); // height (bottom-up)
        bmi.extend_from_slice(&1u16.to_le_bytes()); // planes
        bmi.extend_from_slice(&1u16.to_le_bytes()); // bpp
        bmi.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        bmi.extend_from_slice(&8u32.to_le_bytes()); // image size
        bmi.extend_from_slice(&[0u8; 16]); // ppm, colors used/important
        bmi.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]); // palette
        let bits = [0b0100_0000, 0, 0, 0, 0b1000_0000, 0, 0, 0]; // bottom row first
        let mut recs = emf_rec(24, &0x0000_00FFu32.to_le_bytes()); // SETTEXTCOLOR red
        recs.extend_from_slice(&emf_rec(25, &0x0000_FF00u32.to_le_bytes())); // SETBKCOLOR green
        recs.extend_from_slice(&emf_rec(37, &0x8000_0008u32.to_le_bytes())); // NULL_PEN
        recs.extend_from_slice(&emf_pattern(93, &bmi, &bits));
        recs.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes()));
        recs.extend_from_slice(&emf_rect);
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            green, red, green, red, //
            red, green, red, green, //
            green, red, green, red,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
    }

    /// Dashed cosmetic pens: PS_DASH/PS_DOT runs with bk-colour
    /// gaps under OPAQUE and untouched gaps under TRANSPARENT,
    /// dash phase continuing across polyline vertices, and a
    /// width-2 dashed CreatePen pen ending up solid (GDI rule).
    #[test]
    fn decode_to_rgb24_metafile_dashed_pen() {
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        let black = [0, 0, 0];
        let pen_line = |style: u16, width: i16, bk_mode: u16, to_x: i16| {
            let mut recs = wmf_record(0x0102, &bk_mode.to_le_bytes()); // SETBKMODE
            recs.extend_from_slice(&wmf_record(0x0201, &0x0000_FF00u32.to_le_bytes())); // bk green
            let mut p = Vec::new();
            p.extend_from_slice(&style.to_le_bytes());
            p.extend_from_slice(&width.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // red
            recs.extend_from_slice(&wmf_record(0x02FA, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
            let mut p = Vec::new();
            for n in [0i16, 0] {
                p.extend_from_slice(&n.to_le_bytes()); // MOVETO y, x
            }
            recs.extend_from_slice(&wmf_record(0x0214, &p));
            let mut p = Vec::new();
            for n in [0i16, to_x] {
                p.extend_from_slice(&n.to_le_bytes()); // LINETO y, x
            }
            recs.extend_from_slice(&wmf_record(0x0213, &p));
            recs
        };
        // PS_DASH to x=28 (endpoint excluded): the GDI run
        // lengths are 18 on, 6 gap (bk green), then on again
        // (style units {6, 2} at the display style unit of 3).
        let decoded = decode_to_rgb24(&wrap_wmf(&pen_line(1, 1, 2, 28))).unwrap();
        assert_eq!((decoded.width, decoded.height), (28, 1));
        let want: Vec<u8> = [vec![red; 18], vec![green; 6], vec![red; 4]]
            .concat()
            .concat();
        assert_eq!(decoded.rgb24, want);
        // PS_DASHDOT runs 9/6/3/6 and PS_DASHDOTDOT runs
        // 9/3/3/3/3/3 (style units {3,2,1,2} / {3,1,1,1,1,1}).
        let decoded = decode_to_rgb24(&wrap_wmf(&pen_line(3, 1, 2, 24))).unwrap();
        let want: Vec<u8> = [vec![red; 9], vec![green; 6], vec![red; 3], vec![green; 6]]
            .concat()
            .concat();
        assert_eq!(decoded.rgb24, want);
        let decoded = decode_to_rgb24(&wrap_wmf(&pen_line(4, 1, 2, 24))).unwrap();
        let want: Vec<u8> = [
            vec![red; 9],
            vec![green; 3],
            vec![red; 3],
            vec![green; 3],
            vec![red; 3],
            vec![green; 3],
        ]
        .concat()
        .concat();
        assert_eq!(decoded.rgb24, want);
        // PS_DOT under TRANSPARENT: 3 on, 3 untouched, 3 on.
        let decoded = decode_to_rgb24(&wrap_wmf(&pen_line(2, 1, 1, 9))).unwrap();
        let want: Vec<u8> = [red, red, red, black, black, black, red, red, red].concat();
        assert_eq!(decoded.rgb24, want);
        // Width 2: the dash style is dropped, the line is solid.
        let decoded = decode_to_rgb24(&wrap_wmf(&pen_line(1, 2, 2, 4))).unwrap();
        assert!(decoded.rgb24.chunks_exact(3).all(|px| px == red));

        // Polyline (0,0)-(16,0)-(16,6) with PS_DASH: the phase
        // continues around the corner, so the vertical run is
        // on for distances 16,17 (y=0,1) and in the gap for
        // distances 18.. (y=2..5, bk green).
        let mut recs = wmf_record(0x0201, &0x0000_FF00u32.to_le_bytes());
        let mut p = Vec::new();
        p.extend_from_slice(&1u16.to_le_bytes()); // PS_DASH
        p.extend_from_slice(&1i16.to_le_bytes());
        p.extend_from_slice(&0i16.to_le_bytes());
        p.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
        recs.extend_from_slice(&wmf_record(0x02FA, &p));
        recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
        let mut p = Vec::new();
        p.extend_from_slice(&3i16.to_le_bytes()); // count
        for n in [0i16, 0, 16, 0, 16, 6] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x0325, &p)); // META_POLYLINE
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (17, 6));
        let px = |x: usize, y: usize| &decoded.rgb24[(y * 17 + x) * 3..(y * 17 + x) * 3 + 3];
        assert_eq!(px(15, 0), red);
        assert_eq!(px(16, 1), red);
        assert_eq!(px(16, 2), green);
        assert_eq!(px(16, 5), green);

        // Closed figures: the dash phase starts at the
        // figure's first point and runs clockwise around it
        // (the same start/direction the path flattener
        // records: rectangle from its top-left corner, polygon
        // from its first vertex; ellipse/roundrect origins are
        // pinned in the curved test below). Whether GDI's own
        // origin matches is unverified (DOC-20); this pins the
        // decoder's so it cannot drift silently. PS_DASH runs
        // are [18, 6], bk green OPAQUE, null brush.
        let closed_setup = || {
            let mut recs = wmf_record(0x0102, &2u16.to_le_bytes()); // SETBKMODE OPAQUE
            recs.extend_from_slice(&wmf_record(0x0201, &0x0000_FF00u32.to_le_bytes()));
            let mut p = Vec::new();
            p.extend_from_slice(&1u16.to_le_bytes()); // BS_NULL
            p.extend_from_slice(&0u32.to_le_bytes());
            p.extend_from_slice(&0u16.to_le_bytes());
            recs.extend_from_slice(&wmf_record(0x02FC, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
            let mut p = Vec::new();
            p.extend_from_slice(&1u16.to_le_bytes()); // PS_DASH
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // red
            recs.extend_from_slice(&wmf_record(0x02FA, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &1u16.to_le_bytes()));
            recs
        };
        let i16s = |ns: &[i16]| {
            let mut p = Vec::new();
            for n in ns {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p
        };
        // META_RECTANGLE (0,0)-(20,10): outline (0,0)->(19,0)
        // ->(19,9)->(0,9)->close, perimeter distances: top
        // edge on to x=17, gap x=18..19 and down the right
        // edge to y=4 (distances 18..23), on again y=5..9 and
        // along the bottom to x=6 (24..41), gap x=5..0 and
        // the bottom-left corner (42..47), on up the left
        // edge y=8..1 (48..55); (0,0) itself stays red.
        let mut recs = closed_setup();
        recs.extend_from_slice(&wmf_record(0x041B, &i16s(&[10, 20, 0, 0])));
        let decoded = decode_to_rgb24(&wrap_wmf_frame((0, 0, 20, 10), 96, &recs)).unwrap();
        let px = |x: usize, y: usize| {
            let at = (y * decoded.width as usize + x) * 3;
            [
                decoded.rgb24[at],
                decoded.rgb24[at + 1],
                decoded.rgb24[at + 2],
            ]
        };
        assert_eq!(px(0, 0), red);
        assert_eq!(px(17, 0), red);
        assert_eq!(px(18, 0), green);
        assert_eq!(px(19, 0), green);
        assert_eq!(px(19, 4), green);
        assert_eq!(px(19, 5), red);
        assert_eq!(px(19, 9), red);
        assert_eq!(px(6, 9), red);
        assert_eq!(px(5, 9), green);
        assert_eq!(px(0, 9), green);
        assert_eq!(px(0, 8), red);
        assert_eq!(px(0, 1), red);
        assert_eq!(px(10, 5), black); // null brush interior
                                      // META_POLYGON (0,0),(20,0),(20,10): phase from the
                                      // first vertex; top gap x=18..20, right edge gap to
                                      // y=3 (distances 20..23), on y=4..10, then the
                                      // hypotenuse (length 22.36, phase 30 at (20,10)) is on
                                      // to (10,5), gap (9,5)..(4,2), on again (3,2)..(1,1).
        let mut recs = closed_setup();
        let mut p = Vec::new();
        p.extend_from_slice(&3i16.to_le_bytes());
        p.extend_from_slice(&i16s(&[0, 0, 20, 0, 20, 10]));
        recs.extend_from_slice(&wmf_record(0x0324, &p));
        let decoded = decode_to_rgb24(&wrap_wmf_frame((0, 0, 21, 11), 96, &recs)).unwrap();
        let px = |x: usize, y: usize| {
            let at = (y * decoded.width as usize + x) * 3;
            [
                decoded.rgb24[at],
                decoded.rgb24[at + 1],
                decoded.rgb24[at + 2],
            ]
        };
        assert_eq!(px(17, 0), red);
        assert_eq!(px(18, 0), green);
        assert_eq!(px(20, 0), green);
        assert_eq!(px(20, 3), green);
        assert_eq!(px(20, 4), red);
        assert_eq!(px(20, 10), red);
        assert_eq!(px(10, 5), red);
        assert_eq!(px(9, 5), green);
        assert_eq!(px(4, 2), green);
        assert_eq!(px(3, 2), red);
        assert_eq!(px(1, 1), red);
    }

    /// Dashed pens on curved outlines: the dash phase is the
    /// arc length along the outline (ellipse from angle 0
    /// clockwise, arc from its start radial along the sweep,
    /// roundrect from the left-middle clockwise), gaps paint
    /// the bk colour under OPAQUE, and a pie/chord closing
    /// outline continues the phase after the arc. PS_DASH runs
    /// are [18, 6]; the circle r=10 has quarter circumference
    /// 15.71, so e.g. the ellipse top pixel (10,0) sits at arc
    /// length 47.65 (47.65 mod 24 = 23.65, in the gap) while
    /// (19,10) at 0.53 is on.
    #[test]
    fn decode_to_rgb24_metafile_dashed_curved_pen() {
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        // Bk green OPAQUE, null brush (slot 0), red PS_DASH
        // width-1 pen (slot 1).
        let setup = || {
            let mut recs = wmf_record(0x0102, &2u16.to_le_bytes()); // SETBKMODE OPAQUE
            recs.extend_from_slice(&wmf_record(0x0201, &0x0000_FF00u32.to_le_bytes()));
            let mut p = Vec::new();
            p.extend_from_slice(&1u16.to_le_bytes()); // BS_NULL
            p.extend_from_slice(&0u32.to_le_bytes());
            p.extend_from_slice(&0u16.to_le_bytes());
            recs.extend_from_slice(&wmf_record(0x02FC, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
            let mut p = Vec::new();
            p.extend_from_slice(&1u16.to_le_bytes()); // PS_DASH
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // red
            recs.extend_from_slice(&wmf_record(0x02FA, &p));
            recs.extend_from_slice(&wmf_record(0x012D, &1u16.to_le_bytes()));
            recs
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            let at = (y * img.width as usize + x) * 3;
            [img.rgb24[at], img.rgb24[at + 1], img.rgb24[at + 2]]
        };
        let i16s = |ns: &[i16]| {
            let mut p = Vec::new();
            for n in ns {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p
        };

        // META_ELLIPSE (0,0)-(20,20): bottom, right, top, left.
        let mut recs = setup();
        recs.extend_from_slice(&wmf_record(0x0418, &i16s(&[20, 20, 0, 0])));
        let img = decode_to_rgb24(&wrap_wmf_frame((0, 0, 20, 20), 96, &recs)).unwrap();
        assert_eq!(px(&img, 19, 10), red);
        assert_eq!(px(&img, 19, 9), red);
        assert_eq!(px(&img, 18, 5), red); // arc length 57.96 mod 24 = 9.96, on
        assert_eq!(px(&img, 10, 0), green); // 47.65, gap
        assert_eq!(px(&img, 0, 9), red); // 31.94, on
        assert_eq!(px(&img, 9, 19), red); // 16.23, on

        // META_ARC / META_CHORD / META_PIE, start east (20,10),
        // end north (10,0), counterclockwise NE quadrant:
        // yEnd, xEnd, yStart, xStart, bottom, right, top, left.
        for function in [0x0817u16, 0x0830, 0x081A] {
            let mut recs = setup();
            recs.extend_from_slice(&wmf_record(function, &i16s(&[0, 10, 10, 20, 20, 20, 0, 0])));
            let img = decode_to_rgb24(&wrap_wmf_frame((0, 0, 20, 20), 96, &recs)).unwrap();
            assert_eq!(px(&img, 19, 9), red, "{function:#x}"); // 0.53 on
            assert_eq!(px(&img, 18, 5), red, "{function:#x}"); // 4.87 on
            assert_eq!(px(&img, 14, 1), red, "{function:#x}"); // 10.84 on
            assert_eq!(px(&img, 10, 0), red, "{function:#x}"); // 15.18 on
            if function == 0x0830 {
                // Chord (10,0)->(20,10) continues at phase 15.71:
                // (13,3) is 19.95 gap, (14,4) 21.36 gap, (16,6)
                // 24.19 on again.
                assert_eq!(px(&img, 13, 3), green);
                assert_eq!(px(&img, 14, 4), green);
                assert_eq!(px(&img, 15, 5), green);
                assert_eq!(px(&img, 16, 6), red);
            }
            if function == 0x081A {
                // Pie radials continue after the arc: end->centre
                // (10,0)->(10,10) at phase 15.71, so (10,6) is
                // 21.71 gap and (10,9) 24.71 on; centre->start
                // (10,10)->(20,10) follows at 25.71, so (17,10)
                // is 32.71 on and (18,10) 33.71 on.
                assert_eq!(px(&img, 10, 6), green);
                assert_eq!(px(&img, 10, 9), red);
                assert_eq!(px(&img, 17, 10), red);
                assert_eq!(px(&img, 18, 10), red);
            }
        }

        // META_ROUNDRECT (0,0)-(30,20), corner ellipse 10x10:
        // ellipse height/width, bottom, right, top, left. Phase
        // starts at the left-middle (0,5) clockwise: the TL
        // quarter corner is 7.85 long, so top-edge (10,0) is at
        // 13.35 on and (18,0) at 21.35 gap; the right edge
        // starts at 35.71, so (29,10) is 41.21 on, (29,14)
        // 45.21 gap.
        let mut recs = setup();
        recs.extend_from_slice(&wmf_record(0x061C, &i16s(&[10, 10, 20, 30, 0, 0])));
        let img = decode_to_rgb24(&wrap_wmf_frame((0, 0, 30, 20), 96, &recs)).unwrap();
        assert_eq!(px(&img, 5, 0), red);
        assert_eq!(px(&img, 10, 0), red);
        assert_eq!(px(&img, 18, 0), green);
        assert_eq!(px(&img, 29, 10), red);
        assert_eq!(px(&img, 29, 14), green);
        assert_eq!(px(&img, 0, 10), red);

        // EMF: wide geometric PS_DASH (width 3) and cosmetic
        // PS_USERSTYLE [2, 1] on the same r=10 ellipse. The
        // wide ring's top column is all bk green (the dash end
        // cuts across the ring width); the userstyle runs are
        // [6, 3] device pixels (style units), making (18,5)
        // on (57.96 mod 9 = 3.96).
        let emf_ellipse = |style: u32, width: u32, entries: &[u32]| {
            let emf_rec = |kind: u32, params: &[u8]| {
                let mut v = Vec::new();
                v.extend_from_slice(&kind.to_le_bytes());
                v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
                v.extend_from_slice(params);
                v
            };
            let mut recs = emf_rec(25, &0x0000_FF00u32.to_le_bytes()); // SETBKCOLOR
            let mut p = Vec::new();
            for n in [1u32, 0, 0, 0, 0, style, width, 0, 0x0000_00FF, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for n in entries {
                p.extend_from_slice(&n.to_le_bytes());
            }
            recs.extend_from_slice(&emf_rec(95, &p)); // EXTCREATEPEN
            recs.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes())); // SELECTOBJECT
            let mut p = Vec::new();
            for n in [0i32, 0, 20, 20] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            recs.extend_from_slice(&emf_rec(42, &p)); // EMR_ELLIPSE
            let mut img = wrap_emf(&recs);
            img[16..20].copy_from_slice(&19i32.to_le_bytes()); // rclBounds right
            img[20..24].copy_from_slice(&19i32.to_le_bytes()); // rclBounds bottom
            decode_to_rgb24(&img).unwrap()
        };
        let img = emf_ellipse(0x1_0000 | 1, 3, &[]);
        assert_eq!((img.width, img.height), (20, 20));
        assert_eq!(px(&img, 19, 10), red);
        assert_eq!(px(&img, 17, 10), red);
        assert_eq!(px(&img, 10, 0), green);
        assert_eq!(px(&img, 10, 1), green);
        assert_eq!(px(&img, 10, 2), green);
        let img = emf_ellipse(7, 1, &[2, 1]);
        assert_eq!(px(&img, 19, 10), red);
        assert_eq!(px(&img, 18, 5), red);
    }

    /// PS_USERSTYLE style arrays (cosmetic entries in style
    /// units of 3 device pixels, geometric entries in logical
    /// units, an odd count
    /// reversing dash/gap on each repeat) and wide geometric
    /// predefined dashed pens, drawn along straight segments
    /// with the pen width honoured. Malformed style arrays
    /// (missing, over the ExtCreatePen 16-entry limit, present
    /// without PS_USERSTYLE, or truncated in the record) fail
    /// cleanly.
    #[test]
    fn decode_to_rgb24_metafile_userstyle_and_geometric_dashed_pen() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        // 16x3 canvas (header bounds 0,0,15,2), unlike wrap_emf.
        let wrap = |records: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&88u32.to_le_bytes());
            for n in [0i32, 0, 15, 2] {
                v.extend_from_slice(&n.to_le_bytes());
            }
            for n in [0i32, 0, 3175, 423] {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v.extend_from_slice(&0x464D_4520u32.to_le_bytes());
            v.extend_from_slice(&0x0001_0000u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            for n in [16i32, 3, 1, 1] {
                v.extend_from_slice(&n.to_le_bytes());
            }
            assert_eq!(v.len(), 88);
            v.extend_from_slice(records);
            v.extend_from_slice(&14u32.to_le_bytes()); // EMR_EOF
            v.extend_from_slice(&20u32.to_le_bytes());
            v.extend_from_slice(&[0u8; 12]);
            let total = v.len() as u32;
            v[48..52].copy_from_slice(&total.to_le_bytes());
            v
        };
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        // EMR_EXTCREATEPEN (handle 1, red solid brush) + select,
        // bk green OPAQUE, then a horizontal line y=1.
        let pen_line = |style: u32, width: u32, entries: &[u32], to_x: i32| {
            let mut recs = emf_rec(25, &0x0000_FF00u32.to_le_bytes()); // SETBKCOLOR
            let mut p = Vec::new();
            for n in [1u32, 0, 0, 0, 0, style, width, 0, 0x0000_00FF, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for n in entries {
                p.extend_from_slice(&n.to_le_bytes());
            }
            recs.extend_from_slice(&emf_rec(95, &p)); // EXTCREATEPEN
            recs.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes())); // SELECTOBJECT
            let mut p = Vec::new();
            for n in [0i32, 1] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            recs.extend_from_slice(&emf_rec(27, &p)); // MOVETOEX
            let mut p = Vec::new();
            for n in [to_x, 1] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            recs.extend_from_slice(&emf_rec(54, &p)); // LINETO
            recs
        };
        let row = |img: &Rgb24Image, y: usize| -> Vec<[u8; 3]> {
            img.rgb24[y * img.width as usize * 3..(y + 1) * img.width as usize * 3]
                .chunks_exact(3)
                .map(|px| [px[0], px[1], px[2]])
                .collect()
        };
        // Cosmetic PS_USERSTYLE [2, 1]: style units, so 6 on,
        // 3 bk gap, repeat.
        let decoded = decode_to_rgb24(&wrap(&pen_line(7, 1, &[2, 1], 10))).unwrap();
        assert_eq!(
            row(&decoded, 1)[..10],
            [red, red, red, red, red, red, green, green, green, red]
        );
        // Odd count [2]: the repeat reverses, so 6 on, 6 gap.
        let decoded = decode_to_rgb24(&wrap(&pen_line(7, 1, &[2], 13))).unwrap();
        assert_eq!(
            row(&decoded, 1)[..13],
            [red, red, red, red, red, red, green, green, green, green, green, green, red]
        );
        // Geometric PS_USERSTYLE width 3, entries [4, 2]: the
        // dash runs along the segment and all three stamp rows
        // share the pattern.
        let decoded = decode_to_rgb24(&wrap(&pen_line(0x1_0000 | 7, 3, &[4, 2], 10))).unwrap();
        for y in 0..3 {
            assert_eq!(
                row(&decoded, y)[..10],
                [red, red, red, red, green, green, red, red, red, red],
                "row {y}"
            );
        }
        // Wide geometric PS_DASHDOT width 3: predefined runs
        // 9/6/3/6 in logical units, width honoured (previously
        // Unsupported).
        let decoded = decode_to_rgb24(&wrap(&pen_line(0x1_0000 | 3, 3, &[], 16))).unwrap();
        assert_eq!(
            row(&decoded, 1)[..16],
            [
                red, red, red, red, red, red, red, red, red, green, green, green, green, green,
                green, red
            ]
        );
        assert_eq!(row(&decoded, 0)[..16], row(&decoded, 1)[..16]);
        assert_eq!(row(&decoded, 2)[..16], row(&decoded, 1)[..16]);
        // Geometric entries are logical units: under a scale-2
        // world transform width 1 / entries [2, 1] become width
        // 2 / runs [4, 2] in device pixels.
        let mut recs = pen_line(0x1_0000 | 7, 1, &[2, 1], 4);
        let mut p = Vec::new();
        for n in [2.0f32, 0.0, 0.0, 2.0, 0.0, 0.0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        let at = recs.len() - 32; // before MOVETOEX + LINETO
        recs.splice(at..at, emf_rec(35, &p)); // SETWORLDTRANSFORM
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        for y in 1..3 {
            assert_eq!(
                row(&decoded, y)[..8],
                [red, red, red, red, green, green, red, red],
                "scaled row {y}"
            );
        }
        // Malformed style arrays fail cleanly.
        assert!(decode_to_rgb24(&wrap(&pen_line(7, 1, &[], 4))).is_none());
        assert!(decode_to_rgb24(&wrap(&pen_line(7, 1, &[1; 17], 4))).is_none());
        assert!(decode_to_rgb24(&wrap(&pen_line(0, 1, &[2, 1], 4))).is_none());
        // Count says 2 entries but the record carries only one.
        let mut recs = pen_line(7, 1, &[2], 4);
        let count_at = 12 + 8 + 10 * 4; // SETBKCOLOR rec + EXTCREATEPEN header/fields
        recs[count_at..count_at + 4].copy_from_slice(&2u32.to_le_bytes());
        assert!(decode_to_rgb24(&wrap(&recs)).is_none());
    }

    /// WMF META_PIE / META_CHORD / META_ARC on the ellipse
    /// (0,0)-(4,4), radial start east (4,2), end north (2,0).
    /// GDI's default arc direction is counterclockwise, so the
    /// sweep is the NE quadrant. Tight canvas is the sector
    /// extent x=2..4, y=0..2. Pixel centres inside the circle
    /// (centre (2,2), r=2) in that quadrant: (2,0), (2,1), (3,1).
    /// Pie fills all three; chord fills only the cap on the arc
    /// side of the (4,2)-(2,0) line, i.e. (2,0) and (3,1) (both
    /// centres lie on the chord line); arc outlines the ring
    /// pixels (2,0) and (3,1) ((2,1) is interior).
    #[test]
    fn decode_to_rgb24_wmf_arc_pie_chord() {
        let null_pen = |slot: u16| {
            let mut p = Vec::new();
            p.extend_from_slice(&5u16.to_le_bytes()); // PS_NULL
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            let mut v = wmf_record(0x02FA, &p);
            v.extend_from_slice(&wmf_record(0x012D, &slot.to_le_bytes()));
            v
        };
        // META_PIE/META_CHORD/META_ARC params: yEnd, xEnd, yStart,
        // xStart, bottom, right, top, left.
        let arc_params = |y_end: i16, x_end: i16| {
            let mut p = Vec::new();
            for n in [y_end, x_end, 2, 4, 4, 4, 0, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p
        };
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        let black = [0, 0, 0];

        for (function, want) in [
            (0x081Au16, vec![red, black, red, red].concat()), // META_PIE
            (0x0830, vec![red, black, black, red].concat()),  // META_CHORD
        ] {
            let mut recs = null_pen(0);
            recs.extend_from_slice(&wmf_solid_brush(1, 0x0000_00FF));
            recs.extend_from_slice(&wmf_record(function, &arc_params(0, 2)));
            let decoded = decode_to_rgb24(&wrap_wmf_frame((2, 0, 4, 2), 96, &recs)).unwrap();
            assert_eq!((decoded.width, decoded.height), (2, 2), "{function:#x}");
            assert_eq!(decoded.rgb24, want, "{function:#x}");
        }

        // META_ARC is pen-only: a selected hatched brush must
        // not affect it.
        let mut p = Vec::new();
        p.extend_from_slice(&2u16.to_le_bytes()); // BS_HATCHED
        p.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes()); // HS_HORIZONTAL
        let mut recs = wmf_record(0x02FC, &p);
        recs.extend_from_slice(&wmf_record(0x012D, &0u16.to_le_bytes()));
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x0000_FF00));
        recs.extend_from_slice(&wmf_record(0x0817, &arc_params(0, 2)));
        let decoded = decode_to_rgb24(&wrap_wmf_frame((2, 0, 4, 2), 96, &recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(decoded.rgb24, vec![green, black, black, green].concat());

        // Start == end radial draws the complete ellipse (GDI
        // rule for Pie/Chord/Arc).
        let mut recs = null_pen(0);
        recs.extend_from_slice(&wmf_solid_brush(1, 0x0000_00FF));
        recs.extend_from_slice(&wmf_record(0x081A, &arc_params(2, 4)));
        let decoded = decode_to_rgb24(&wrap_wmf_frame((0, 0, 4, 4), 96, &recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 4));
        let want: Vec<u8> = [
            black, red, red, black, //
            red, red, red, red, //
            red, red, red, red, //
            black, red, red, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
    }

    /// EMF arc direction + EMR_ARCTO / EMR_ANGLEARC current-
    /// position semantics on the 4x3 header canvas, ellipse
    /// (0,0)-(4,4) centre (2,2) r=2, green pen.
    #[test]
    fn decode_to_rgb24_emf_arc_direction_arcto_anglearc() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        fn green_pen() -> Vec<u8> {
            // EMR_CREATEPEN ih=1 solid green width 1 + select.
            let mut p = Vec::new();
            for n in [1u32, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            for n in [1i32, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p.extend_from_slice(&0x0000_FF00u32.to_le_bytes());
            let mut v = emf_rec(38, &p);
            v.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes()));
            v
        }
        fn arc_rec(kind: u32) -> Vec<u8> {
            // rclBox (0,0,4,4), ptlStart east (4,2), ptlEnd north (2,0).
            let mut p = Vec::new();
            for n in [0i32, 0, 4, 4, 4, 2, 2, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            emf_rec(kind, &p)
        }
        let g = [0, 255, 0];
        let b = [0, 0, 0];

        // EMR_SETARCDIRECTION AD_CLOCKWISE (2): east -> south ->
        // west -> north, the long way round; the NE ring pixels
        // (2,0) and (3,1) are excluded, the rest of the ring is
        // drawn (row 3 clipped by the 4x3 canvas).
        let mut recs = green_pen();
        recs.extend_from_slice(&emf_rec(57, &2u32.to_le_bytes()));
        recs.extend_from_slice(&arc_rec(45)); // EMR_ARC
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            b, g, b, b, //
            g, b, b, b, //
            g, b, b, g,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // EMR_ARCTO: line from the current position (0,2) to the
        // arc start (4,2), NE arc, current position left at the
        // arc end (2,0) so the following LINETO (0,0) draws
        // (2,0),(1,0) (endpoint excluded).
        let mut recs = green_pen();
        let mut p = Vec::new();
        for n in [0i32, 2] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(27, &p)); // MOVETOEX
        recs.extend_from_slice(&arc_rec(55)); // EMR_ARCTO
        let mut p = Vec::new();
        for n in [0i32, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(54, &p)); // LINETO
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            b, g, g, b, //
            b, b, b, g, //
            g, g, g, g,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // EMR_ANGLEARC centre (2,2) radius 2, start 0 degrees,
        // sweep +90 (counterclockwise): same pixels as ArcTo
        // above, including the connecting line and the updated
        // current position.
        let mut recs = green_pen();
        let mut p = Vec::new();
        for n in [0i32, 2] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(27, &p)); // MOVETOEX
        let mut p = Vec::new();
        for n in [2i32, 2] {
            p.extend_from_slice(&n.to_le_bytes()); // ptlCenter
        }
        p.extend_from_slice(&2u32.to_le_bytes()); // nRadius
        p.extend_from_slice(&0f32.to_le_bytes()); // eStartAngle
        p.extend_from_slice(&90f32.to_le_bytes()); // eSweepAngle
        recs.extend_from_slice(&emf_rec(41, &p)); // EMR_ANGLEARC
        let mut p = Vec::new();
        for n in [0i32, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(54, &p)); // LINETO
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24, want);
    }

    /// Rect clipping (ENG-4): WMF META_INTERSECTCLIPRECT /
    /// META_EXCLUDECLIPRECT / META_OFFSETCLIPRGN bound later
    /// drawing, SaveDC/RestoreDC save and restore the clip, and
    /// pixels outside the clip stay untouched. Clip rect params
    /// are (bottom, right, top, left); offset params are (y, x).
    #[test]
    fn decode_to_rgb24_wmf_rect_clipping() {
        let rect = |l: i16, t: i16, r: i16, b: i16| {
            let mut p = Vec::new();
            for n in [b, r, t, l] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            wmf_record(0x041B, &p) // META_RECTANGLE
        };
        let clip_rect = |function: u16, l: i16, t: i16, r: i16, b: i16| {
            let mut p = Vec::new();
            for n in [b, r, t, l] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            wmf_record(function, &p)
        };
        let blue = [0, 0, 255];
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        // Blue background, red rect clipped to (1,1)-(3,2) inside a
        // saved DC, then (clip restored away) a green rect with
        // the left half excluded.
        let mut recs = wmf_solid_brush(0, 0x00FF_0000); // blue
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x00FF_0000));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        recs.extend_from_slice(&wmf_record(0x001E, &[])); // SAVEDC
        recs.extend_from_slice(&clip_rect(0x0416, 1, 1, 3, 2)); // INTERSECTCLIPRECT
        recs.extend_from_slice(&wmf_solid_brush(2, 0x0000_00FF)); // red
        recs.extend_from_slice(&wmf_solid_pen(3, 1, 0x0000_00FF));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        recs.extend_from_slice(&wmf_record(0x0127, &(-1i16).to_le_bytes())); // RESTOREDC
        recs.extend_from_slice(&clip_rect(0x0415, 0, 0, 2, 3)); // EXCLUDECLIPRECT
        recs.extend_from_slice(&wmf_solid_brush(4, 0x0000_FF00)); // green
        recs.extend_from_slice(&wmf_solid_pen(5, 1, 0x0000_FF00));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let want: Vec<u8> = [
            blue, blue, green, green, //
            blue, red, green, green, //
            blue, blue, green, green,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // OFFSETCLIPRGN moves the clip; PatBlt honours it too.
        let mut recs = wmf_solid_brush(0, 0x00FF_0000); // blue
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x00FF_0000));
        recs.extend_from_slice(&rect(0, 0, 4, 1));
        recs.extend_from_slice(&clip_rect(0x0416, 0, 0, 2, 1));
        let mut p = Vec::new();
        for n in [0i16, 2] {
            p.extend_from_slice(&n.to_le_bytes()); // yOffset, xOffset
        }
        recs.extend_from_slice(&wmf_record(0x0220, &p)); // OFFSETCLIPRGN
        recs.extend_from_slice(&wmf_solid_brush(2, 0x0000_00FF)); // red
        let mut p = Vec::new();
        p.extend_from_slice(&0x00F0_0021u32.to_le_bytes()); // PATCOPY
        for n in [1i16, 4, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes()); // height, width, y, x
        }
        recs.extend_from_slice(&wmf_record(0x0225, &p)); // PATBLT
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!(decoded.rgb24, [blue, blue, red, red].concat());

        // Intersecting disjoint rects empties the clip: the red
        // rect draws nothing over the blue background.
        let mut recs = wmf_solid_brush(0, 0x00FF_0000);
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x00FF_0000));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        recs.extend_from_slice(&clip_rect(0x0416, 0, 0, 2, 2));
        recs.extend_from_slice(&clip_rect(0x0416, 3, 3, 4, 4));
        recs.extend_from_slice(&wmf_solid_brush(2, 0x0000_00FF));
        recs.extend_from_slice(&wmf_solid_pen(3, 1, 0x0000_00FF));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!(decoded.rgb24, [blue; 12].concat());
    }

    /// Rect/region clipping (ENG-4): EMF EMR_EXCLUDECLIPRECT /
    /// EMR_INTERSECTCLIPRECT / EMR_OFFSETCLIPRGN and
    /// EMR_EXTSELECTCLIPRGN (rect-list region data, RGN_COPY
    /// replace and empty-data removal) bound shapes and blits;
    /// EMR_SELECTCLIPPATH without a path and malformed region
    /// data still fail
    /// the decode cleanly.
    #[test]
    fn decode_to_rgb24_emf_rect_region_clipping() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let i32s = |ns: &[i32]| {
            let mut p = Vec::new();
            for n in ns {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p
        };
        // Solid brush+pen of one colour, created at `handle` /
        // `handle + 1` and selected.
        let paint = |handle: u32, colorref: u32| {
            let mut v = Vec::new();
            let mut p = i32s(&[handle as i32, 0]);
            p.extend_from_slice(&colorref.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes()); // hatch
            v.extend_from_slice(&emf_rec(39, &p)); // CREATEBRUSHINDIRECT
            v.extend_from_slice(&emf_rec(37, &i32s(&[handle as i32]))); // SELECTOBJECT
            let mut p = i32s(&[(handle + 1) as i32, 0, 1, 0]);
            p.extend_from_slice(&colorref.to_le_bytes());
            v.extend_from_slice(&emf_rec(38, &p)); // CREATEPEN
            v.extend_from_slice(&emf_rec(37, &i32s(&[(handle + 1) as i32])));
            v
        };
        let rect = |l: i32, t: i32, r: i32, b: i32| emf_rec(43, &i32s(&[l, t, r, b]));
        let blue = [0, 0, 255];
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        let white = [255, 255, 255];
        let black = [0, 0, 0];

        let mut recs = Vec::new();
        // Exclude the left half, fill red: right half only.
        recs.extend_from_slice(&emf_rec(29, &i32s(&[0, 0, 2, 3]))); // EXCLUDECLIPRECT
        recs.extend_from_slice(&paint(1, 0x0000_00FF));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        // Saved DC: intersect with the top row, fill green.
        recs.extend_from_slice(&emf_rec(33, &[])); // SAVEDC
        recs.extend_from_slice(&emf_rec(30, &i32s(&[0, 0, 4, 1]))); // INTERSECTCLIPRECT
        recs.extend_from_slice(&paint(3, 0x0000_FF00));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        // Restore (clip back to right half), offset it to the
        // left half, fill blue.
        recs.extend_from_slice(&emf_rec(34, &i32s(&[-1]))); // RESTOREDC
        recs.extend_from_slice(&emf_rec(26, &i32s(&[-2, 0]))); // OFFSETCLIPRGN
        recs.extend_from_slice(&paint(5, 0x00FF_0000));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        // EXTSELECTCLIPRGN RGN_COPY with one rect (1,1)-(3,2),
        // fill white.
        let mut p = Vec::new();
        p.extend_from_slice(&48u32.to_le_bytes()); // cbRgnData
        p.extend_from_slice(&5u32.to_le_bytes()); // RGN_COPY
        p.extend_from_slice(&32u32.to_le_bytes()); // RGNDATAHEADER dwSize
        p.extend_from_slice(&1u32.to_le_bytes()); // iType RDH_RECTANGLES
        p.extend_from_slice(&1u32.to_le_bytes()); // nCount
        p.extend_from_slice(&16u32.to_le_bytes()); // nRgnSize
        p.extend_from_slice(&i32s(&[1, 1, 3, 2])); // rcBound
        p.extend_from_slice(&i32s(&[1, 1, 3, 2])); // the rect
        recs.extend_from_slice(&emf_rec(75, &p));
        recs.extend_from_slice(&paint(7, 0x00FF_FFFF));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        // Empty region data with RGN_COPY removes the clip.
        let mut p = Vec::new();
        p.extend_from_slice(&0u32.to_le_bytes()); // cbRgnData
        p.extend_from_slice(&5u32.to_le_bytes()); // RGN_COPY
        recs.extend_from_slice(&emf_rec(75, &p));
        recs.extend_from_slice(&paint(9, 0x0000_0000));
        recs.extend_from_slice(&rect(0, 0, 1, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let want: Vec<u8> = [
            black, blue, green, green, //
            blue, white, white, red, //
            blue, blue, red, red,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // A DIB blit honours the clip: only the right pixel of
        // the 2x1 blit at (1,1) survives clip (2,0)-(4,3).
        let mut recs = emf_rec(30, &i32s(&[2, 0, 4, 3]));
        recs.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let mut want = vec![0u8; 4 * 3 * 3];
        want[18..21].copy_from_slice(&[200, 100, 50]);
        assert_eq!(decoded.rgb24, want);

        // EMR_SELECTCLIPPATH without a completed path fails.
        let mut recs = emf_rec(67, &i32s(&[5])); // RGN_COPY
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        // EXTSELECTCLIPRGN with an unknown combine mode fails.
        let mut p = Vec::new();
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&99u32.to_le_bytes());
        let mut recs = emf_rec(75, &p);
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
    }

    /// Region objects (ENG-4): WMF META_CREATEREGION scan-band
    /// regions fill/paint/invert/frame and META_SELECTCLIPREGION
    /// (or selecting the region) clips later drawing; a malformed
    /// region object or a non-brush fill brush fails cleanly.
    #[test]
    fn decode_to_rgb24_wmf_region_objects() {
        let rect = |l: i16, t: i16, r: i16, b: i16| {
            let mut p = Vec::new();
            for n in [b, r, t, l] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            wmf_record(0x041B, &p) // META_RECTANGLE
        };
        // META_CREATEREGION from scan bands (top, bottom, x pairs).
        let region = |bands: &[(i16, i16, &[(i16, i16)])]| {
            let mut p = Vec::new();
            p.extend_from_slice(&0u16.to_le_bytes()); // nextInChain
            p.extend_from_slice(&6u16.to_le_bytes()); // ObjectType
            p.extend_from_slice(&0u32.to_le_bytes()); // ObjectCount
            p.extend_from_slice(&0i16.to_le_bytes()); // RegionSize
            p.extend_from_slice(&(bands.len() as i16).to_le_bytes()); // ScanCount
            p.extend_from_slice(&0i16.to_le_bytes()); // maxScan
            for n in [0i16, 0, 4, 3] {
                p.extend_from_slice(&n.to_le_bytes()); // bounding rect
            }
            for &(top, bottom, pairs) in bands {
                let count = (pairs.len() * 2) as u16;
                p.extend_from_slice(&count.to_le_bytes());
                p.extend_from_slice(&top.to_le_bytes());
                p.extend_from_slice(&bottom.to_le_bytes());
                for &(l, r) in pairs {
                    p.extend_from_slice(&l.to_le_bytes());
                    p.extend_from_slice(&r.to_le_bytes());
                }
                p.extend_from_slice(&count.to_le_bytes()); // Count2
            }
            wmf_record(0x06FF, &p)
        };
        // CREATEBRUSHINDIRECT without selecting it.
        let brush = |colorref: u32| {
            let mut p = Vec::new();
            p.extend_from_slice(&0u16.to_le_bytes()); // BS_SOLID
            p.extend_from_slice(&colorref.to_le_bytes());
            p.extend_from_slice(&0u16.to_le_bytes()); // hatch
            wmf_record(0x02FC, &p)
        };
        let blue = [0, 0, 255];
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        let cyan = [0, 255, 255];

        // Blue background; L-shaped region (slot 2) filled red
        // with an unselected brush (slot 3), then inverted to
        // cyan; a 1x1 region (slot 4) painted with the selected
        // green brush (slot 5).
        let mut recs = wmf_solid_brush(0, 0x00FF_0000); // blue
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x00FF_0000));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        recs.extend_from_slice(&region(&[(0, 2, &[(0, 2)]), (2, 3, &[(2, 4)])]));
        recs.extend_from_slice(&brush(0x0000_00FF)); // red, slot 3
        let mut p = Vec::new();
        for n in [2u16, 3] {
            p.extend_from_slice(&n.to_le_bytes()); // region, brush
        }
        recs.extend_from_slice(&wmf_record(0x0228, &p)); // FILLREGION
        recs.extend_from_slice(&wmf_record(0x012A, &2u16.to_le_bytes())); // INVERTREGION
        recs.extend_from_slice(&region(&[(0, 1, &[(3, 4)])])); // slot 4
        recs.extend_from_slice(&wmf_solid_brush(5, 0x0000_FF00)); // green
        recs.extend_from_slice(&wmf_record(0x012B, &4u16.to_le_bytes())); // PAINTREGION
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let want: Vec<u8> = [
            cyan, cyan, blue, green, //
            cyan, cyan, blue, blue, //
            blue, blue, cyan, cyan,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // SELECTCLIPREGION clips a green rect to x >= 1, then
        // FRAMEREGION draws the region's 1px border in red.
        let mut recs = wmf_solid_brush(0, 0x00FF_0000); // blue
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x00FF_0000));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        recs.extend_from_slice(&region(&[(0, 3, &[(1, 4)])])); // slot 2
        recs.extend_from_slice(&brush(0x0000_00FF)); // red, slot 3
        recs.extend_from_slice(&wmf_record(0x012C, &2u16.to_le_bytes())); // SELECTCLIPREGION
        recs.extend_from_slice(&wmf_solid_brush(4, 0x0000_FF00)); // green
        recs.extend_from_slice(&wmf_solid_pen(5, 1, 0x0000_FF00));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        let mut p = Vec::new();
        for n in [2u16, 3] {
            p.extend_from_slice(&n.to_le_bytes()); // region, brush
        }
        for n in [1i16, 1] {
            p.extend_from_slice(&n.to_le_bytes()); // height, width
        }
        recs.extend_from_slice(&wmf_record(0x0429, &p)); // FRAMEREGION
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        let want: Vec<u8> = [
            blue, red, red, red, //
            blue, red, green, red, //
            blue, red, red, red,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // Selecting a region object clips the same way.
        let mut recs = wmf_solid_brush(0, 0x00FF_0000); // blue
        recs.extend_from_slice(&wmf_solid_pen(1, 1, 0x00FF_0000));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        recs.extend_from_slice(&region(&[(0, 3, &[(2, 4)])])); // slot 2
        recs.extend_from_slice(&wmf_record(0x012D, &2u16.to_le_bytes())); // SELECTOBJECT
        recs.extend_from_slice(&wmf_solid_brush(3, 0x0000_00FF)); // red
        recs.extend_from_slice(&wmf_solid_pen(4, 1, 0x0000_00FF));
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        let want: Vec<u8> = [blue, blue, red, red].repeat(3).concat();
        assert_eq!(decoded.rgb24, want);

        // A region object with a wrong ObjectType, and FILLREGION
        // naming a pen as its brush, fail the decode cleanly.
        let mut bad = region(&[(0, 1, &[(0, 1)])]);
        bad[8] = 7; // ObjectType low byte (after size+function+nextInChain)
        let mut recs = wmf_solid_brush(0, 0x00FF_0000);
        recs.extend_from_slice(&bad); // slot 1
        let mut p = Vec::new();
        for n in [1u16, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x0228, &p)); // FILLREGION
        assert!(decode_to_rgb24(&wrap_wmf(&recs)).is_none());
        let mut recs = wmf_solid_pen(0, 1, 0x0000_00FF); // pen, slot 0
        recs.extend_from_slice(&region(&[(0, 1, &[(0, 1)])])); // slot 1
        let mut p = Vec::new();
        for n in [1u16, 0] {
            p.extend_from_slice(&n.to_le_bytes()); // region, pen-as-brush
        }
        recs.extend_from_slice(&wmf_record(0x0228, &p)); // FILLREGION
        assert!(decode_to_rgb24(&wrap_wmf(&recs)).is_none());
    }

    /// Region records (ENG-4): EMF EMR_FILLRGN / EMR_FRAMERGN /
    /// EMR_INVERTRGN / EMR_PAINTRGN rasterize their RGNDATA rect
    /// lists (fill/frame with the named brush, paint with the DC
    /// brush, invert XORs); an unknown brush handle or malformed
    /// region data fails cleanly.
    #[test]
    fn decode_to_rgb24_emf_region_records() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let i32s = |ns: &[i32]| {
            let mut p = Vec::new();
            for n in ns {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p
        };
        // RGNDATA for `rects`: 32-byte header + rect list.
        let rgn_data = |rects: &[(i32, i32, i32, i32)]| {
            let mut p = Vec::new();
            p.extend_from_slice(&32u32.to_le_bytes()); // dwSize
            p.extend_from_slice(&1u32.to_le_bytes()); // RDH_RECTANGLES
            p.extend_from_slice(&(rects.len() as u32).to_le_bytes());
            p.extend_from_slice(&((rects.len() * 16) as u32).to_le_bytes());
            p.extend_from_slice(&i32s(&[0, 0, 4, 3])); // rcBound
            for &(l, t, r, b) in rects {
                p.extend_from_slice(&i32s(&[l, t, r, b]));
            }
            p
        };
        // CREATEBRUSHINDIRECT at `handle`, optionally selected.
        let brush = |handle: u32, colorref: u32, select: bool| {
            let mut p = i32s(&[handle as i32, 0]);
            p.extend_from_slice(&colorref.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes()); // hatch
            let mut v = emf_rec(39, &p);
            if select {
                v.extend_from_slice(&emf_rec(37, &i32s(&[handle as i32])));
            }
            v
        };
        let pen = |handle: u32, colorref: u32| {
            let mut p = i32s(&[handle as i32, 0, 1, 0]);
            p.extend_from_slice(&colorref.to_le_bytes());
            let mut v = emf_rec(38, &p); // CREATEPEN
            v.extend_from_slice(&emf_rec(37, &i32s(&[handle as i32])));
            v
        };
        let blue = [0, 0, 255];
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        let cyan = [0, 255, 255];

        let mut recs = Vec::new();
        recs.extend_from_slice(&brush(1, 0x00FF_0000, true)); // blue
        recs.extend_from_slice(&pen(2, 0x00FF_0000));
        recs.extend_from_slice(&emf_rec(43, &i32s(&[0, 0, 4, 3]))); // RECTANGLE
                                                                    // FILLRGN: L-shaped region in red (brush handle 3, not
                                                                    // selected), then INVERTRGN over it (red -> cyan).
        recs.extend_from_slice(&brush(3, 0x0000_00FF, false)); // red
        let data = rgn_data(&[(0, 0, 2, 2), (2, 2, 4, 3)]);
        let mut p = i32s(&[0, 0, 4, 3]); // rclBounds
        p.extend_from_slice(&(data.len() as u32).to_le_bytes()); // cbRgnData
        p.extend_from_slice(&3u32.to_le_bytes()); // ihBrush
        p.extend_from_slice(&data);
        recs.extend_from_slice(&emf_rec(71, &p)); // EMR_FILLRGN
        let mut p = i32s(&[0, 0, 4, 3]);
        p.extend_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend_from_slice(&data);
        recs.extend_from_slice(&emf_rec(73, &p)); // EMR_INVERTRGN
                                                  // PAINTRGN with the selected green brush.
        recs.extend_from_slice(&brush(4, 0x0000_FF00, true)); // green
        let data = rgn_data(&[(0, 2, 2, 3)]);
        let mut p = i32s(&[0, 2, 2, 3]);
        p.extend_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend_from_slice(&data);
        recs.extend_from_slice(&emf_rec(74, &p)); // EMR_PAINTRGN
                                                  // FRAMERGN: 1px red border around (1,0)-(4,3).
        let data = rgn_data(&[(1, 0, 4, 3)]);
        let mut p = i32s(&[1, 0, 4, 3]);
        p.extend_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend_from_slice(&3u32.to_le_bytes()); // ihBrush (red)
        p.extend_from_slice(&i32s(&[1, 1])); // szlStroke
        p.extend_from_slice(&data);
        recs.extend_from_slice(&emf_rec(72, &p)); // EMR_FRAMERGN
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let want: Vec<u8> = [
            cyan, red, red, red, //
            cyan, red, blue, red, //
            green, red, red, red,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // FILLRGN naming an unknown brush handle fails.
        let data = rgn_data(&[(0, 0, 1, 1)]);
        let mut p = i32s(&[0, 0, 1, 1]);
        p.extend_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend_from_slice(&99u32.to_le_bytes());
        p.extend_from_slice(&data);
        let recs = emf_rec(71, &p);
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        // Region data that is not RDH_RECTANGLES fails.
        let mut data = rgn_data(&[(0, 0, 1, 1)]);
        data[4] = 2; // iType
        let mut p = i32s(&[0, 0, 1, 1]);
        p.extend_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend_from_slice(&data);
        let recs = emf_rec(73, &p); // EMR_INVERTRGN
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
    }

    /// Path bracket (ENG-4): EMF BEGINPATH..ENDPATH records
    /// figures instead of drawing; FILLPATH fills (implicitly
    /// closed, pen ignored), STROKEPATH strokes (open figures
    /// stay open, brush ignored), SELECTCLIPPATH clips by the
    /// filled path, SETMETARGN folds the clip into the meta
    /// region, bezier/rect figures flatten into the path,
    /// FLATTENPATH is a no-op on the flattened path, and
    /// malformed brackets (nested/unbalanced/consume-without-
    /// path/drawing inside the bracket) fail cleanly.
    #[test]
    fn decode_to_rgb24_emf_paths() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let i32s = |ns: &[i32]| {
            let mut p = Vec::new();
            for n in ns {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p
        };
        let paint = |handle: u32, colorref: u32| {
            let mut v = Vec::new();
            let mut p = i32s(&[handle as i32, 0]);
            p.extend_from_slice(&colorref.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes()); // hatch
            v.extend_from_slice(&emf_rec(39, &p)); // CREATEBRUSHINDIRECT
            v.extend_from_slice(&emf_rec(37, &i32s(&[handle as i32])));
            let mut p = i32s(&[(handle + 1) as i32, 0, 1, 0]);
            p.extend_from_slice(&colorref.to_le_bytes());
            v.extend_from_slice(&emf_rec(38, &p)); // CREATEPEN
            v.extend_from_slice(&emf_rec(37, &i32s(&[(handle + 1) as i32])));
            v
        };
        let rect = |l: i32, t: i32, r: i32, b: i32| emf_rec(43, &i32s(&[l, t, r, b]));
        let blue = [0, 0, 255];
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        // Blue background on the 4x3 canvas.
        let bg = || {
            let mut v = paint(1, 0x00FF_0000);
            v.extend_from_slice(&rect(0, 0, 4, 3));
            v
        };
        // Triangle figure (0,0)-(3,0)-(3,2), close-figure.
        let triangle_path = || {
            let mut v = emf_rec(59, &[]); // BEGINPATH
            v.extend_from_slice(&emf_rec(27, &i32s(&[0, 0]))); // MOVETOEX
            v.extend_from_slice(&emf_rec(54, &i32s(&[3, 0]))); // LINETO
            v.extend_from_slice(&emf_rec(54, &i32s(&[3, 2])));
            v.extend_from_slice(&emf_rec(61, &[])); // CLOSEFIGURE
            v.extend_from_slice(&emf_rec(60, &[])); // ENDPATH
            v
        };

        // FILLPATH: red fill, green pen not stroked.
        let mut recs = bg();
        recs.extend_from_slice(&triangle_path());
        recs.extend_from_slice(&paint(3, 0x0000_00FF)); // red brush
        let mut p = i32s(&[9, 0, 1, 0]);
        p.extend_from_slice(&0x0000_FF00u32.to_le_bytes());
        recs.extend_from_slice(&emf_rec(38, &p)); // green pen
        recs.extend_from_slice(&emf_rec(37, &i32s(&[9])));
        recs.extend_from_slice(&emf_rec(62, &[])); // FILLPATH
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            blue, red, red, blue, //
            blue, blue, red, blue, //
            blue, blue, blue, blue,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // STROKEPATH: open figure (0,2)-(0,0)-(3,0) in green,
        // red brush does not fill, final endpoint excluded.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&emf_rec(27, &i32s(&[0, 2])));
        recs.extend_from_slice(&emf_rec(54, &i32s(&[0, 0])));
        recs.extend_from_slice(&emf_rec(54, &i32s(&[3, 0])));
        recs.extend_from_slice(&emf_rec(60, &[]));
        recs.extend_from_slice(&paint(3, 0x0000_FF00)); // green
        recs.extend_from_slice(&emf_rec(64, &[])); // STROKEPATH
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            green, green, green, blue, //
            green, blue, blue, blue, //
            green, blue, blue, blue,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // SELECTCLIPPATH (rect figure, RGN_COPY) clips to the
        // left half; SETMETARGN folds that into the meta region
        // so a later right-half clip intersects to empty, and
        // removing the clip still leaves the meta region.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&rect(0, 0, 2, 3)); // figure, not drawn
        recs.extend_from_slice(&emf_rec(60, &[]));
        recs.extend_from_slice(&emf_rec(67, &i32s(&[5]))); // SELECTCLIPPATH RGN_COPY
        recs.extend_from_slice(&paint(3, 0x0000_00FF)); // red
        recs.extend_from_slice(&rect(0, 0, 4, 3));
        recs.extend_from_slice(&emf_rec(28, &[])); // SETMETARGN
        recs.extend_from_slice(&emf_rec(30, &i32s(&[2, 0, 4, 3]))); // INTERSECTCLIPRECT
        recs.extend_from_slice(&paint(5, 0x0000_FF00)); // green
        recs.extend_from_slice(&rect(0, 0, 4, 3)); // draws nothing
        let mut p = Vec::new();
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&5u32.to_le_bytes()); // RGN_COPY, empty data
        recs.extend_from_slice(&emf_rec(75, &p)); // clip removed, meta stays
        recs.extend_from_slice(&rect(0, 0, 4, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            green, green, blue, blue, //
            red, red, blue, blue, //
            red, red, blue, blue,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // Bezier figure: MOVETO (0,0), POLYBEZIERTO bulging to
        // the right edge, CLOSEFIGURE, FLATTENPATH, FILLPATH.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&emf_rec(27, &i32s(&[0, 0])));
        let mut p = i32s(&[0, 0, 4, 3]); // rclBounds
        p.extend_from_slice(&3u32.to_le_bytes()); // count
        p.extend_from_slice(&i32s(&[4, 0, 4, 3, 0, 3]));
        recs.extend_from_slice(&emf_rec(5, &p)); // POLYBEZIERTO
        recs.extend_from_slice(&emf_rec(61, &[]));
        recs.extend_from_slice(&emf_rec(60, &[]));
        recs.extend_from_slice(&emf_rec(65, &[])); // FLATTENPATH
        recs.extend_from_slice(&paint(3, 0x0000_00FF)); // red
        recs.extend_from_slice(&emf_rec(62, &[])); // FILLPATH
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let px = |x: usize, y: usize| &decoded.rgb24[(y * 4 + x) * 3..(y * 4 + x) * 3 + 3];
        assert_eq!(px(2, 1), &red);
        assert_eq!(px(3, 0), &blue);

        // Malformed brackets fail cleanly.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[])); // BEGINPATH, never ended
        recs.extend_from_slice(&emf_rec(27, &i32s(&[0, 0])));
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(60, &[])); // ENDPATH without BEGINPATH
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(62, &[])); // FILLPATH without a path
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&emf_rec(59, &[])); // nested BEGINPATH
        recs.extend_from_slice(&emf_rec(60, &[]));
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        let mut recs = bg();
        recs.extend_from_slice(&triangle_path());
        recs.extend_from_slice(&emf_rec(67, &i32s(&[99]))); // bad combine mode
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        let mut recs = bg();
        recs.extend_from_slice(&triangle_path());
        // WIDENPATH with the cosmetic width-1 pen selected by
        // bg() fails in GDI and leaves the path unchanged; with
        // no fill/stroke after it the canvas stays blue.
        recs.extend_from_slice(&emf_rec(66, &[]));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert!(decoded.rgb24.chunks(3).all(|px| px == blue));
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        let mut p = i32s(&[1, 1]);
        p.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
        recs.extend_from_slice(&emf_rec(15, &p)); // SETPIXELV inside bracket
        recs.extend_from_slice(&emf_rec(60, &[]));
        assert!(decode_to_rgb24(&wrap_emf(&recs)).is_none());
        // ABORTPATH discards the bracket; drawing resumes.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&emf_rec(27, &i32s(&[0, 0])));
        recs.extend_from_slice(&emf_rec(54, &i32s(&[3, 2])));
        recs.extend_from_slice(&emf_rec(68, &[])); // ABORTPATH
        recs.extend_from_slice(&paint(3, 0x0000_00FF)); // red
        recs.extend_from_slice(&rect(0, 0, 1, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(&decoded.rgb24[0..3], &red);
        assert_eq!(&decoded.rgb24[3..6], &blue);
    }

    /// EMR_WIDENPATH (ENG-4): the completed path is redefined
    /// as the area its stroke would paint with the selected
    /// pen. Geometric pens (any width) and CreatePen pens
    /// wider than 1 widen; a cosmetic width-1 pen makes
    /// WidenPath fail in GDI, leaving the path unchanged.
    /// Caps/joins come from the geometric pen style, a closed
    /// figure widens to a ring (hole under both fill rules),
    /// a dashed geometric pen widens only its dash-on
    /// portions, and SELECTCLIPPATH clips by the widened area.
    #[test]
    fn decode_to_rgb24_emf_widen_path() {
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let i32s = |ns: &[i32]| {
            let mut p = Vec::new();
            for n in ns {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p
        };
        // 9x9 canvas (header bounds 0,0,8,8), unlike wrap_emf.
        let wrap = |records: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&88u32.to_le_bytes());
            for n in [0i32, 0, 8, 8] {
                v.extend_from_slice(&n.to_le_bytes());
            }
            for n in [0i32, 0, 1786, 1786] {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v.extend_from_slice(&0x464D_4520u32.to_le_bytes());
            v.extend_from_slice(&0x0001_0000u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            for n in [9i32, 9, 1, 1] {
                v.extend_from_slice(&n.to_le_bytes());
            }
            assert_eq!(v.len(), 88);
            v.extend_from_slice(records);
            v.extend_from_slice(&14u32.to_le_bytes()); // EMR_EOF
            v.extend_from_slice(&20u32.to_le_bytes());
            v.extend_from_slice(&[0u8; 12]);
            let total = v.len() as u32;
            v[48..52].copy_from_slice(&total.to_le_bytes());
            v
        };
        let blue = [0, 0, 255];
        let red = [255, 0, 0];
        let brush = |handle: u32, colorref: u32| {
            let mut v = Vec::new();
            let mut p = i32s(&[handle as i32, 0]);
            p.extend_from_slice(&colorref.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&emf_rec(39, &p)); // CREATEBRUSHINDIRECT
            v.extend_from_slice(&emf_rec(37, &i32s(&[handle as i32])));
            v
        };
        // Blue background, red fill brush selected.
        let bg = || {
            let mut v = brush(1, 0x00FF_0000);
            // Stock NULL_PEN, so the background rect has no outline.
            v.extend_from_slice(&emf_rec(37, &i32s(&[0x8000_0008u32 as i32])));
            v.extend_from_slice(&emf_rec(43, &i32s(&[0, 0, 9, 9]))); // RECTANGLE
            v.extend_from_slice(&brush(2, 0x0000_00FF));
            v
        };
        let create_pen = |handle: u32, style: u32, width: i32| {
            let mut v = Vec::new();
            let mut p = i32s(&[handle as i32, style as i32, width, 0]);
            p.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&emf_rec(38, &p)); // CREATEPEN
            v.extend_from_slice(&emf_rec(37, &i32s(&[handle as i32])));
            v
        };
        let ext_pen = |handle: u32, style: u32, width: i32| {
            let mut v = Vec::new();
            // ihPen, off/cb Bmi, off/cb Bits, EXTLOGPEN style,
            // width, brush style, colour, hatch, style entries.
            let p = i32s(&[handle as i32, 0, 0, 0, 0, style as i32, width, 0, 0, 0, 0]);
            v.extend_from_slice(&emf_rec(95, &p)); // EXTCREATEPEN
            v.extend_from_slice(&emf_rec(37, &i32s(&[handle as i32])));
            v
        };
        let line_path = |x0: i32, y0: i32, x1: i32, y1: i32| {
            let mut v = emf_rec(59, &[]); // BEGINPATH
            v.extend_from_slice(&emf_rec(27, &i32s(&[x0, y0]))); // MOVETOEX
            v.extend_from_slice(&emf_rec(54, &i32s(&[x1, y1]))); // LINETO
            v.extend_from_slice(&emf_rec(60, &[])); // ENDPATH
            v
        };
        let px = |img: &Rgb24Image, x: usize, y: usize| {
            img.rgb24[(y * 9 + x) * 3..(y * 9 + x) * 3 + 3].to_vec()
        };
        // PS_GEOMETRIC | PS_ENDCAP_FLAT | PS_JOIN_BEVEL.
        let flat_bevel = 0x1_0000 | 0x200 | 0x1000;

        // Flat caps: a width-2 geometric pen widens the open
        // segment (1,3)-(6,3) to exactly x 1..6, y 2..4, and
        // FILLPATH paints that band (unwidened it would paint
        // nothing: the implicitly closed figure is degenerate).
        let mut recs = bg();
        recs.extend_from_slice(&line_path(1, 3, 6, 3));
        recs.extend_from_slice(&ext_pen(3, flat_bevel, 2));
        recs.extend_from_slice(&emf_rec(66, &[])); // WIDENPATH
        recs.extend_from_slice(&emf_rec(62, &[])); // FILLPATH
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        for y in 0..9 {
            for x in 0..9 {
                let want = if (1..6).contains(&x) && (2..4).contains(&y) {
                    red
                } else {
                    blue
                };
                assert_eq!(px(&decoded, x, y), want, "flat cap at ({x},{y})");
            }
        }

        // Round caps (the geometric default): a width-4 pen on
        // (3,4)-(5,4) reaches x=1..7 on the centre rows and
        // y=2..6 above/below, with the corners cut.
        let mut recs = bg();
        recs.extend_from_slice(&line_path(3, 4, 5, 4));
        recs.extend_from_slice(&ext_pen(3, 0x1_0000, 4));
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[]));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        assert_eq!(px(&decoded, 1, 4), red);
        assert_eq!(px(&decoded, 6, 4), red);
        assert_eq!(px(&decoded, 0, 4), blue);
        assert_eq!(px(&decoded, 7, 4), blue);
        assert_eq!(px(&decoded, 4, 2), red);
        assert_eq!(px(&decoded, 4, 5), red);
        assert_eq!(px(&decoded, 4, 6), blue);
        assert_eq!(px(&decoded, 4, 1), blue);
        assert_eq!(px(&decoded, 1, 1), blue);

        // Square caps extend the same segment to the full
        // x=1..7, y=2..6 rectangle, corners included.
        let mut recs = bg();
        recs.extend_from_slice(&line_path(3, 4, 5, 4));
        recs.extend_from_slice(&ext_pen(3, 0x1_0000 | 0x100, 4)); // PS_ENDCAP_SQUARE
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[]));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        assert_eq!(px(&decoded, 1, 2), red);
        assert_eq!(px(&decoded, 6, 5), red);
        assert_eq!(px(&decoded, 7, 4), blue);
        assert_eq!(px(&decoded, 4, 6), blue);

        // Closed figure: rectangle (2,2)-(6,5) widened by a
        // width-2 pen is a ring; the hole stays blue under
        // both ALTERNATE and WINDING fill.
        for polyfill in [1, 2] {
            let mut recs = bg();
            recs.extend_from_slice(&emf_rec(59, &[]));
            recs.extend_from_slice(&emf_rec(43, &i32s(&[2, 2, 6, 5])));
            recs.extend_from_slice(&emf_rec(60, &[]));
            recs.extend_from_slice(&ext_pen(3, flat_bevel, 2));
            recs.extend_from_slice(&emf_rec(66, &[]));
            recs.extend_from_slice(&emf_rec(19, &i32s(&[polyfill]))); // SETPOLYFILLMODE
            recs.extend_from_slice(&emf_rec(62, &[]));
            let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
            assert_eq!(px(&decoded, 3, 1), red, "ring top, polyfill {polyfill}");
            assert_eq!(px(&decoded, 1, 3), red, "ring left, polyfill {polyfill}");
            assert_eq!(px(&decoded, 6, 3), red, "ring right, polyfill {polyfill}");
            assert_eq!(px(&decoded, 3, 5), red, "ring bottom, polyfill {polyfill}");
            assert_eq!(px(&decoded, 3, 3), blue, "hole, polyfill {polyfill}");
            assert_eq!(px(&decoded, 4, 3), blue, "hole, polyfill {polyfill}");
            assert_eq!(px(&decoded, 0, 0), blue, "outside, polyfill {polyfill}");
        }

        // Miter vs bevel join on an L figure, width 4: the
        // outer corner pixel is painted only with PS_JOIN_MITER.
        for (join, corner) in [(0x2000u32, red), (0x1000, blue)] {
            let mut recs = bg();
            recs.extend_from_slice(&emf_rec(59, &[]));
            recs.extend_from_slice(&emf_rec(27, &i32s(&[3, 7])));
            recs.extend_from_slice(&emf_rec(54, &i32s(&[3, 3])));
            recs.extend_from_slice(&emf_rec(54, &i32s(&[7, 3])));
            recs.extend_from_slice(&emf_rec(60, &[]));
            recs.extend_from_slice(&ext_pen(3, 0x1_0000 | 0x200 | join, 4));
            recs.extend_from_slice(&emf_rec(66, &[]));
            recs.extend_from_slice(&emf_rec(62, &[]));
            let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
            assert_eq!(px(&decoded, 1, 1), corner, "join {join:#x} corner");
            assert_eq!(px(&decoded, 2, 2), red, "join {join:#x} body");
        }

        // EMR_SETMITERLIMIT below the join's miter ratio
        // (sqrt(2) for this right angle) bevels a miter join.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&emf_rec(27, &i32s(&[3, 7])));
        recs.extend_from_slice(&emf_rec(54, &i32s(&[3, 3])));
        recs.extend_from_slice(&emf_rec(54, &i32s(&[7, 3])));
        recs.extend_from_slice(&emf_rec(60, &[]));
        recs.extend_from_slice(&ext_pen(3, 0x1_0000 | 0x200 | 0x2000, 4));
        recs.extend_from_slice(&emf_rec(58, &1.0f32.to_le_bytes())); // SETMITERLIMIT
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[]));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        assert_eq!(px(&decoded, 1, 1), blue);
        assert_eq!(px(&decoded, 2, 2), red);

        // A CreatePen pen wider than 1 widens too (round caps):
        // width 3 on (2,4)-(6,4) covers rows 3..6 at x=4.
        let mut recs = bg();
        recs.extend_from_slice(&line_path(2, 4, 6, 4));
        recs.extend_from_slice(&create_pen(3, 0, 3));
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[]));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        assert_eq!(px(&decoded, 4, 3), red);
        assert_eq!(px(&decoded, 4, 5), red);
        assert_eq!(px(&decoded, 4, 2), blue);
        assert_eq!(px(&decoded, 4, 6), blue);

        // A cosmetic width-1 pen makes WidenPath fail: the
        // path is unchanged, so FILLPATH fills the rectangle
        // figure itself, hole included.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&emf_rec(43, &i32s(&[2, 2, 6, 5])));
        recs.extend_from_slice(&emf_rec(60, &[]));
        recs.extend_from_slice(&create_pen(3, 0, 1));
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[]));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        assert_eq!(px(&decoded, 3, 3), red);
        assert_eq!(px(&decoded, 1, 3), blue);

        // SELECTCLIPPATH after widening clips by the band.
        let mut recs = bg();
        recs.extend_from_slice(&line_path(1, 3, 6, 3));
        recs.extend_from_slice(&ext_pen(3, flat_bevel, 2));
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(67, &i32s(&[5]))); // RGN_COPY
        recs.extend_from_slice(&emf_rec(43, &i32s(&[0, 0, 9, 9])));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        assert_eq!(px(&decoded, 3, 2), red);
        assert_eq!(px(&decoded, 3, 4), blue);
        assert_eq!(px(&decoded, 7, 2), blue);

        // No completed path fails cleanly.
        let mut recs = bg();
        recs.extend_from_slice(&ext_pen(3, flat_bevel, 2));
        recs.extend_from_slice(&emf_rec(66, &[])); // WIDENPATH, no path
        assert!(decode_to_rgb24(&wrap(&recs)).is_none());

        // Dashed geometric pen: only the dash-on portions widen,
        // as separate figures. PS_DOT runs are 3 on / 3 off, so
        // the segment (0,4)-(8,4) at width 2 with flat caps
        // fills cols 0..3 and 6..8 on rows 3..5, gap between.
        let mut recs = bg();
        recs.extend_from_slice(&line_path(0, 4, 8, 4));
        recs.extend_from_slice(&ext_pen(3, flat_bevel | 2, 2)); // PS_DOT
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[])); // FILLPATH
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        for y in 0..9 {
            for x in 0..9 {
                let want = if (3..5).contains(&y) && (x < 3 || (6..8).contains(&x)) {
                    red
                } else {
                    blue
                };
                assert_eq!(px(&decoded, x, y), want, "dashed widen at ({x},{y})");
            }
        }

        // PS_USERSTYLE [2, 2] geometric width 2: on 0..2 and
        // 4..6 along the same segment, gaps 2..4 and 6..8.
        let mut recs = bg();
        recs.extend_from_slice(&line_path(0, 4, 8, 4));
        // ihPen, off/cb Bmi, off/cb Bits, then EXTLOGPEN:
        // style, width, brush style, colour, hatch, entry
        // count, entries.
        let q = i32s(&[3, 0, 0, 0, 0, (flat_bevel | 7) as i32, 2, 0, 0, 0, 2, 2, 2]);
        recs.extend_from_slice(&emf_rec(95, &q)); // EXTCREATEPEN
        recs.extend_from_slice(&emf_rec(37, &i32s(&[3])));
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[]));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        for x in 0..9 {
            let want = if x < 2 || (4..6).contains(&x) {
                red
            } else {
                blue
            };
            assert_eq!(px(&decoded, x, 3), want, "userstyle widen col {x}");
            assert_eq!(px(&decoded, x, 4), want, "userstyle widen col {x}");
            assert_eq!(px(&decoded, x, 2), blue, "userstyle widen above {x}");
        }

        // Closed figure: rectangle (2,2)-(6,5) under PS_DOT
        // width 2. Perimeter 14, on-runs at arc distances
        // 0..3, 6..9, 12..14 (the last wraps through the start
        // corner into the first), so the ring has gaps on the
        // top-right, right-upper, and bottom-left stretches
        // and the hole stays blue.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&emf_rec(43, &i32s(&[2, 2, 6, 5])));
        recs.extend_from_slice(&emf_rec(60, &[]));
        recs.extend_from_slice(&ext_pen(3, flat_bevel | 2, 2)); // PS_DOT
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[]));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        assert_eq!(px(&decoded, 2, 1), red, "top dash");
        assert_eq!(px(&decoded, 5, 1), blue, "top gap");
        assert_eq!(px(&decoded, 6, 2), blue, "right gap");
        assert_eq!(px(&decoded, 6, 4), red, "right dash");
        assert_eq!(px(&decoded, 4, 5), red, "bottom dash");
        assert_eq!(px(&decoded, 2, 5), blue, "bottom gap");
        assert_eq!(px(&decoded, 1, 2), red, "left dash wraps start");
        assert_eq!(px(&decoded, 1, 4), blue, "left gap");
        assert_eq!(px(&decoded, 4, 3), blue, "hole");

        // A cosmetic dashed width-1 pen still makes WidenPath
        // fail: the path is unchanged, FILLPATH fills the
        // rectangle figure itself.
        let mut recs = bg();
        recs.extend_from_slice(&emf_rec(59, &[]));
        recs.extend_from_slice(&emf_rec(43, &i32s(&[2, 2, 6, 5])));
        recs.extend_from_slice(&emf_rec(60, &[]));
        recs.extend_from_slice(&create_pen(3, 2, 1)); // PS_DOT width 1
        recs.extend_from_slice(&emf_rec(66, &[]));
        recs.extend_from_slice(&emf_rec(62, &[]));
        let decoded = decode_to_rgb24(&wrap(&recs)).unwrap();
        assert_eq!(px(&decoded, 3, 3), red);
        assert_eq!(px(&decoded, 1, 3), blue);
    }

    /// Scaled mappings: MM_ANISOTROPIC window/viewport extents
    /// and diagonal world transforms scale shapes and blits;
    /// MM_TEXT ignores extents; SaveDC/RestoreDC restore the
    /// mapping; MM_ISOTROPIC adjusts the viewport extent to
    /// the smaller axis scale at set time; fixed metric
    /// modes scale at 96 dpi with y up; rotated/sheared world
    /// transforms convert vector geometry, blits (inverse-
    /// mapped parallelograms), and clip/region rects
    /// (device polygons).
    #[test]
    fn decode_to_rgb24_metafile_scaled_mapping() {
        let red = [255, 0, 0];
        // WMF: MM_ANISOTROPIC, window ext (2,1), viewport ext
        // (4,2) => scale 2; rectangle (0,0)-(2,1) fills 4x2.
        let wmf_null_pen = |slot: u16| {
            let mut p = Vec::new();
            p.extend_from_slice(&5u16.to_le_bytes()); // PS_NULL
            p.extend_from_slice(&1i16.to_le_bytes());
            p.extend_from_slice(&0i16.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            let mut v = wmf_record(0x02FA, &p);
            v.extend_from_slice(&wmf_record(0x012D, &slot.to_le_bytes()));
            v
        };
        let wmf_pair = |function: u16, y: i16, x: i16| {
            let mut p = Vec::new();
            p.extend_from_slice(&y.to_le_bytes());
            p.extend_from_slice(&x.to_le_bytes());
            wmf_record(function, &p)
        };
        let mut recs = wmf_record(0x0103, &8u16.to_le_bytes()); // SETMAPMODE
        recs.extend_from_slice(&wmf_pair(0x020C, 1, 2)); // SETWINDOWEXT
        recs.extend_from_slice(&wmf_pair(0x020E, 2, 4)); // SETVIEWPORTEXT
        recs.extend_from_slice(&wmf_solid_brush(0, 0x0000_00FF));
        recs.extend_from_slice(&wmf_null_pen(1));
        let mut p = Vec::new();
        for n in [1i16, 2, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes()); // bottom, right, top, left
        }
        recs.extend_from_slice(&wmf_record(0x041B, &p)); // RECTANGLE
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 2));
        assert!(decoded.rgb24.chunks_exact(3).all(|px| px == red));

        // Same scale over a DIB blit: dest (0,0) 2x1 logical
        // becomes 4x2 device, source stretched nearest.
        let mut recs = wmf_record(0x0103, &8u16.to_le_bytes());
        recs.extend_from_slice(&wmf_pair(0x020C, 1, 2));
        recs.extend_from_slice(&wmf_pair(0x020E, 2, 4));
        recs.extend_from_slice(&wmf_stretch_dib(&dib_2x1(), 2, 1));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 2));
        let row = vec![10, 20, 30, 10, 20, 30, 200, 100, 50, 200, 100, 50];
        assert_eq!(decoded.rgb24, [row.clone(), row].concat());

        // SaveDC/RestoreDC restore the mapping: scale 2 inside,
        // identity after restore (2x1 rect at x=4..6 logical
        // would land at 8..10 if the scale leaked).
        let mut recs = wmf_record(0x0103, &8u16.to_le_bytes());
        recs.extend_from_slice(&wmf_pair(0x020C, 1, 2));
        recs.extend_from_slice(&wmf_solid_brush(0, 0x0000_00FF));
        recs.extend_from_slice(&wmf_null_pen(1));
        recs.extend_from_slice(&wmf_record(0x001E, &[])); // SAVEDC
        recs.extend_from_slice(&wmf_pair(0x020E, 2, 4));
        let mut p = Vec::new();
        for n in [1i16, 2, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x041B, &p));
        recs.extend_from_slice(&wmf_record(0x0127, &(-1i16).to_le_bytes())); // RESTOREDC
        let mut p = Vec::new();
        for n in [1i16, 6, 0, 4] {
            p.extend_from_slice(&n.to_le_bytes()); // (4,0)-(6,1)
        }
        recs.extend_from_slice(&wmf_record(0x041B, &p));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (6, 2));
        let black = [0, 0, 0];
        let want: Vec<u8> = [
            red, red, red, red, red, red, red, red, red, red, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // EMF world transform scale 2 + MODIFYWORLDTRANSFORM
        // identity reset, on the 4x3 header canvas.
        fn emf_rec(kind: u32, params: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&kind.to_le_bytes());
            v.extend_from_slice(&((8 + params.len()) as u32).to_le_bytes());
            v.extend_from_slice(params);
            v
        }
        let emf_rect = |l: i32, t: i32, r: i32, b: i32| {
            let mut p = Vec::new();
            for n in [l, t, r, b] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            emf_rec(43, &p)
        };
        let emf_brush_pen = || {
            let mut recs = Vec::new();
            let mut p = Vec::new();
            for n in [1u32, 0, 0x0000_00FF, 0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            recs.extend_from_slice(&emf_rec(39, &p)); // CREATEBRUSHINDIRECT
            recs.extend_from_slice(&emf_rec(37, &1u32.to_le_bytes()));
            recs.extend_from_slice(&emf_rec(37, &0x8000_0008u32.to_le_bytes())); // NULL_PEN
            recs
        };
        let world = |m: [f32; 6]| {
            let mut p = Vec::new();
            for n in m {
                p.extend_from_slice(&n.to_le_bytes());
            }
            emf_rec(35, &p) // SETWORLDTRANSFORM
        };
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]));
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1)); // -> 4x2 device
        let mut p = Vec::new();
        for n in [0f32; 6] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        p.extend_from_slice(&1u32.to_le_bytes()); // MWT_IDENTITY
        recs.extend_from_slice(&emf_rec(36, &p)); // MODIFYWORLDTRANSFORM
        recs.extend_from_slice(&emf_rect(0, 2, 1, 3)); // identity: 1x1 at (0,2)
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        let want: Vec<u8> = [
            red, red, red, red, red, red, red, red, red, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // MM_TEXT ignores window/viewport extents (1 unit = 1px).
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &1u32.to_le_bytes())); // SETMAPMODE MM_TEXT
        let mut p = Vec::new();
        for n in [1i32, 1] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(9, &p)); // SETWINDOWEXTEX
        let mut p = Vec::new();
        for n in [4i32, 4] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(11, &p)); // SETVIEWPORTEXTEX
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..6], [red, red].concat());
        assert_eq!(decoded.rgb24[6..12], [black, black].concat());

        // Mirroring viewport extent flips a blit: scale (-2, 2)
        // with viewport org x=4 maps dest (0,0) 2x1 onto
        // x=4..0, so the source reads right-to-left.
        let mut recs = wmf_record(0x0103, &8u16.to_le_bytes());
        recs.extend_from_slice(&wmf_pair(0x020C, 1, 2)); // window ext
        recs.extend_from_slice(&wmf_pair(0x020E, 2, -4)); // viewport ext
        recs.extend_from_slice(&wmf_pair(0x020D, 0, 4)); // viewport org
        recs.extend_from_slice(&wmf_stretch_dib(&dib_2x1(), 2, 1));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 2));
        let row = vec![200, 100, 50, 200, 100, 50, 10, 20, 30, 10, 20, 30];
        assert_eq!(decoded.rgb24, [row.clone(), row].concat());

        // EMR_SCALEWINDOWEXTEX halves the window extent:
        // (4,2)/(4,2) identity becomes scale 2.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &8u32.to_le_bytes())); // MM_ANISOTROPIC
        let mut p = Vec::new();
        for n in [4i32, 2] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(9, &p)); // SETWINDOWEXTEX
        recs.extend_from_slice(&emf_rec(11, &p)); // SETVIEWPORTEXTEX
        let mut p = Vec::new();
        for n in [1i32, 2, 1, 2] {
            p.extend_from_slice(&n.to_le_bytes()); // xNum,xDenom,yNum,yDenom
        }
        recs.extend_from_slice(&emf_rec(31, &p)); // SCALEWINDOWEXTEX
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..12], [red, red, red, red].concat());
        assert_eq!(decoded.rgb24[12..24], [red, red, red, red].concat());

        // ModifyWorldTransform multiply order: current scale 2,
        // specified translate x+1. RIGHTMULTIPLY applies the
        // current first (x -> 2x+1, rect x=1..3);
        // LEFTMULTIPLY applies the specified first
        // (x -> 2(x+1), rect x=2..4).
        for (mode, want_row) in [
            (3u32, [black, red, red, black]),
            (2u32, [black, black, red, red]),
        ] {
            let mut recs = emf_brush_pen();
            recs.extend_from_slice(&world([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]));
            let mut p = Vec::new();
            for n in [1.0f32, 0.0, 0.0, 1.0, 1.0, 0.0] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            p.extend_from_slice(&mode.to_le_bytes());
            recs.extend_from_slice(&emf_rec(36, &p));
            recs.extend_from_slice(&emf_rect(0, 0, 1, 1));
            let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
            assert_eq!(decoded.rgb24[..12], want_row.concat(), "mode {mode}");
            assert_eq!(decoded.rgb24[12..24], want_row.concat(), "mode {mode}");
        }

        // MM_ISOTROPIC with unequal axis scales: GDI adjusts
        // the viewport extent down to the smaller axis scale
        // (window (2,2), viewport (4,2): scales 2 and 1, so
        // the viewport becomes (2,2) and the 2x1 rect fills
        // 2x1 device px, not 4x1). The adjustment happens at
        // extent-set time, so the set order does not matter
        // once both extents are in, a later SetWindowExt
        // re-adjusts, ScaleViewportExt re-adjusts, and
        // switching to MM_ANISOTROPIC afterwards keeps the
        // adjusted viewport extent.
        let ext = |kind: u32, x: i32, y: i32| {
            let mut p = Vec::new();
            for n in [x, y] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            emf_rec(kind, &p)
        };
        let iso_row = [red, red, black, black].concat();
        for order in [0, 1] {
            let mut recs = emf_brush_pen();
            recs.extend_from_slice(&emf_rec(17, &7u32.to_le_bytes())); // MM_ISOTROPIC
            if order == 0 {
                recs.extend_from_slice(&ext(9, 2, 2)); // SETWINDOWEXTEX
                recs.extend_from_slice(&ext(11, 4, 2)); // SETVIEWPORTEXTEX
            } else {
                recs.extend_from_slice(&ext(11, 4, 2));
                recs.extend_from_slice(&ext(9, 2, 2));
            }
            recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
            let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
            assert_eq!(decoded.rgb24[..12], iso_row, "order {order}");
            assert_eq!(decoded.rgb24[12..24], [black; 4].concat(), "order {order}");
        }
        // The y scale is the smaller one here (window (2,2),
        // viewport (2,4)): the viewport x extent is kept and
        // y shrinks to (2,2), same 2x1 fill.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &7u32.to_le_bytes()));
        recs.extend_from_slice(&ext(9, 2, 2));
        recs.extend_from_slice(&ext(11, 2, 4));
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..12], iso_row);
        // Signs are preserved: viewport (4,-2) adjusts to
        // (2,-2), so with viewport org y=1 the rect's logical
        // y 0..1 lands on device row 0.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &7u32.to_le_bytes()));
        recs.extend_from_slice(&ext(9, 2, 2));
        recs.extend_from_slice(&ext(11, 4, -2));
        recs.extend_from_slice(&ext(12, 0, 1)); // SETVIEWPORTORGEX
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..12], iso_row);
        assert_eq!(decoded.rgb24[12..24], [black; 4].concat());
        // A later SetWindowExt re-adjusts the viewport:
        // (2,2)/(4,4) is scale 2, then window (4,2) makes
        // the scales 1 and 2, so the viewport shrinks to
        // (4,2) and the scale is 1.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &7u32.to_le_bytes()));
        recs.extend_from_slice(&ext(9, 2, 2));
        recs.extend_from_slice(&ext(11, 4, 4));
        recs.extend_from_slice(&ext(9, 4, 2));
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..12], iso_row);
        // ScaleViewportExt re-adjusts too: doubling only the
        // viewport x extent under MM_ISOTROPIC is undone by
        // the adjustment, leaving scale 1.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &7u32.to_le_bytes()));
        recs.extend_from_slice(&ext(9, 2, 2));
        recs.extend_from_slice(&ext(11, 2, 2));
        let mut p = Vec::new();
        for n in [2i32, 1, 1, 1] {
            p.extend_from_slice(&n.to_le_bytes()); // xNum,xDenom,yNum,yDenom
        }
        recs.extend_from_slice(&emf_rec(32, &p)); // SCALEVIEWPORTEXTEX
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..12], iso_row);
        // Switching to MM_ANISOTROPIC after the adjustment
        // keeps the adjusted viewport (2,2), not the
        // requested (4,2).
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &7u32.to_le_bytes()));
        recs.extend_from_slice(&ext(9, 2, 2));
        recs.extend_from_slice(&ext(11, 4, 2));
        recs.extend_from_slice(&emf_rec(17, &8u32.to_le_bytes())); // MM_ANISOTROPIC
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..12], iso_row);
        // Extents set under MM_ANISOTROPIC adjust when the
        // mode switches to MM_ISOTROPIC.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &8u32.to_le_bytes()));
        recs.extend_from_slice(&ext(9, 2, 2));
        recs.extend_from_slice(&ext(11, 4, 2));
        recs.extend_from_slice(&emf_rec(17, &7u32.to_le_bytes()));
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..12], iso_row);
        // WMF MM_ISOTROPIC adjusts the same way: the 2x1
        // rect fills a 2x1 canvas.
        let mut recs = wmf_record(0x0103, &7u16.to_le_bytes()); // SETMAPMODE
        recs.extend_from_slice(&wmf_pair(0x020C, 2, 2)); // SETWINDOWEXT
        recs.extend_from_slice(&wmf_pair(0x020E, 2, 4)); // SETVIEWPORTEXT
        recs.extend_from_slice(&wmf_solid_brush(0, 0x0000_00FF));
        recs.extend_from_slice(&wmf_null_pen(1));
        let mut p = Vec::new();
        for n in [1i16, 2, 0, 0] {
            p.extend_from_slice(&n.to_le_bytes()); // bottom, right, top, left
        }
        recs.extend_from_slice(&wmf_record(0x041B, &p)); // RECTANGLE
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert!(decoded.rgb24.chunks_exact(3).all(|px| px == red));

        // Rotated/sheared world transforms rasterize vector
        // geometry through the full affine (MS-EMF XFORM:
        // x' = x*eM11 + y*eM21 + eDx, y' = x*eM12 + y*eM22 +
        // eDy). Rotate 90 degrees with eDx=2: the rect
        // (0,0)-(2,1) lands on device x=1..2, y=0..2.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        recs.extend_from_slice(&emf_rect(0, 0, 2, 1));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black, red, black, black, black, red, black, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // Shear x' = x + y/2: the rect (0,0)-(3,2) becomes a
        // parallelogram, row 0 spanning x=0..3 and row 1
        // x=1..4 (pixel-centre sampling).
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([1.0, 0.0, 0.5, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&emf_rect(0, 0, 3, 2));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            red, red, red, black, black, red, red, red, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // A rotated line: MoveTo (0,0) LineTo (0,2) under the
        // 90-degree rotation is the device segment (2,0)-(0,0),
        // endpoint excluded.
        let white = [255, 255, 255];
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(37, &0x8000_0006u32.to_le_bytes())); // WHITE_PEN
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        let mut p = Vec::new();
        for n in [0i32, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(27, &p)); // MOVETOEX
        let mut p = Vec::new();
        for n in [0i32, 2] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(54, &p)); // LINETO
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black, white, white, black, black, black, black, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // A rotated polygon: triangle (0,0),(2,0),(0,1) under
        // the same rotation has device vertices (2,0),(2,2),
        // (1,0); only pixel (1,0) has its centre inside.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        let mut p = Vec::new();
        for n in [0i32, 0, 2, 1] {
            p.extend_from_slice(&n.to_le_bytes()); // rclBounds
        }
        p.extend_from_slice(&3u32.to_le_bytes());
        for n in [0i32, 0, 2, 0, 0, 1] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(3, &p)); // POLYGON
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black, red, black, black, black, black, black, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // A rotated ellipse: (0,0)-(2,1) under the rotation is
        // the device ellipse centred (1.5,1) with radii
        // (0.5,1), filling exactly column x=1, rows 0..2.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        let mut p = Vec::new();
        for n in [0i32, 0, 2, 1] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&emf_rec(42, &p)); // ELLIPSE
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black, red, black, black, black, red, black, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // Blits under a rotated/sheared transform inverse-map
        // the dest parallelogram: the 2x1 DIB at dest (1,1)
        // 2x1 under the 90-degree rotation covers column x=0,
        // rows 1..3, first source pixel on top.
        let (px_a, px_b) = ([10, 20, 30], [200, 100, 50]);
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        recs.extend_from_slice(&emf_stretch_dibits(&dib_2x1()));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black, black, black, black, px_a, black, black, black, px_b, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // Sheared blit x' = x + y: dest (0,0) 2x2 (source
        // stretched vertically) is the parallelogram
        // (0,0),(2,0),(3,2),(1,2); row 0 takes A,B at x=0,1
        // and row 1 at x=1,2.
        let dib = dib_2x1();
        let (bmi, bits) = dib.split_at(40);
        let mut blit = Vec::new();
        blit.extend_from_slice(&81u32.to_le_bytes()); // STRETCHDIBITS
        blit.extend_from_slice(&((80 + dib.len()) as u32).to_le_bytes());
        for n in [0i32, 0, 3, 2, 0, 0, 0, 0, 2, 1] {
            blit.extend_from_slice(&n.to_le_bytes());
        }
        blit.extend_from_slice(&80u32.to_le_bytes());
        blit.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
        blit.extend_from_slice(&((80 + bmi.len()) as u32).to_le_bytes());
        blit.extend_from_slice(&(bits.len() as u32).to_le_bytes());
        blit.extend_from_slice(&0u32.to_le_bytes());
        blit.extend_from_slice(&0x00CC_0020u32.to_le_bytes());
        for n in [2i32, 2] {
            blit.extend_from_slice(&n.to_le_bytes()); // cxDest, cyDest
        }
        blit.extend_from_slice(bmi);
        blit.extend_from_slice(bits);
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([1.0, 0.0, 1.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&blit);
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            px_a, px_b, black, black, black, px_a, px_b, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // Clip rects under a sheared transform clip as the
        // transformed polygon, and stay in device coordinates
        // after the transform resets: clip (0,0)-(2,2) under
        // x' = x + y is the parallelogram (0,0),(2,0),(4,2),
        // (2,2), so a full-canvas fill shows x=0,1 on row 0
        // and x=1,2 on row 1.
        let clip_rect = |kind: u32, l: i32, t: i32, r: i32, b: i32| {
            let mut p = Vec::new();
            for n in [l, t, r, b] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            emf_rec(kind, &p)
        };
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([1.0, 0.0, 1.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&clip_rect(30, 0, 0, 2, 2)); // INTERSECTCLIPRECT
        recs.extend_from_slice(&world([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&emf_rect(0, 0, 4, 3));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            red, red, black, black, black, red, red, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // ExcludeClipRect under the same shear removes that
        // parallelogram from the full-canvas fill.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([1.0, 0.0, 1.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&clip_rect(29, 0, 0, 2, 2)); // EXCLUDECLIPRECT
        recs.extend_from_slice(&world([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&emf_rect(0, 0, 4, 3));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black, black, red, red, red, black, black, red, red, red, red, red,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // Region records under rotation: RGNDATA rects become
        // device polygons. FillRgn (0,0)-(2,1) under the
        // 90-degree rotation fills column x=1, rows 0..2 with
        // the named brush (handle 1, red).
        let rgn_data = |rects: &[(i32, i32, i32, i32)]| {
            let mut p = Vec::new();
            p.extend_from_slice(&32u32.to_le_bytes()); // dwSize
            p.extend_from_slice(&1u32.to_le_bytes()); // RDH_RECTANGLES
            p.extend_from_slice(&(rects.len() as u32).to_le_bytes());
            p.extend_from_slice(&((rects.len() * 16) as u32).to_le_bytes());
            for n in [0i32, 0, 4, 3] {
                p.extend_from_slice(&n.to_le_bytes()); // rclBound
            }
            for rect in rects {
                for n in [rect.0, rect.1, rect.2, rect.3] {
                    p.extend_from_slice(&n.to_le_bytes());
                }
            }
            p
        };
        let region_rec = |kind: u32, rects: &[(i32, i32, i32, i32)]| {
            let data = rgn_data(rects);
            let mut p = Vec::new();
            for n in [0i32, 0, 4, 3] {
                p.extend_from_slice(&n.to_le_bytes()); // rclBounds
            }
            p.extend_from_slice(&(data.len() as u32).to_le_bytes());
            match kind {
                71 => p.extend_from_slice(&1u32.to_le_bytes()), // ihBrush
                72 => {
                    p.extend_from_slice(&1u32.to_le_bytes()); // ihBrush
                    for n in [1i32, 1] {
                        p.extend_from_slice(&n.to_le_bytes()); // szlStroke
                    }
                }
                _ => {}
            }
            p.extend_from_slice(&data);
            emf_rec(kind, &p)
        };
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        recs.extend_from_slice(&region_rec(71, &[(0, 0, 2, 1)])); // FILLRGN
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black, red, black, black, black, red, black, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // FrameRgn (0,0)-(3,3) stroke 1x1 under the rotation
        // (eDx=3) frames the device square x=0..3, y=0..3:
        // border red, centre untouched.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 3.0, 0.0]));
        recs.extend_from_slice(&region_rec(72, &[(0, 0, 3, 3)])); // FRAMERGN
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            red, red, red, black, red, black, red, black, red, red, red, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // PaintRgn under the shear paints the parallelogram
        // with the DC brush, like the clip case above.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([1.0, 0.0, 1.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&region_rec(74, &[(0, 0, 2, 2)])); // PAINTRGN
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            red, red, black, black, black, red, red, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // ExtSelectClipRgn RGN_COPY under the shear replaces
        // the clip with the transformed region.
        let data = rgn_data(&[(0, 0, 2, 2)]);
        let mut p = Vec::new();
        p.extend_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend_from_slice(&5u32.to_le_bytes()); // RGN_COPY
        p.extend_from_slice(&data);
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([1.0, 0.0, 1.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&emf_rec(75, &p)); // EXTSELECTCLIPRGN
        recs.extend_from_slice(&world([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&emf_rect(0, 0, 4, 3));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            red, red, black, black, black, red, red, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // MaskBlt under the rotation: the mask aligns with
        // the logical dest rect, so mask bit 1 (first dest
        // pixel) copies A at (0,1) and bit 0 applies the
        // background WHITENESS at (0,2).
        let mask = mask_dib(&[&[1, 0]]);
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        recs.extend_from_slice(&emf_mask_plg(
            78,
            0xFFCC_0000,
            (1, 1, 2, 1),
            [(0, 0); 3],
            &dib_2x1(),
            (2, 1),
            Some((&mask, 0, 0)),
        ));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black, black, black, black, px_a, black, black, black, white, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // AlphaBlend (constant alpha 128 over black) under
        // the rotation lands like the StretchDIBits case.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        recs.extend_from_slice(&emf_blit108(114, 128 << 16, &dib_2x1()));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            black,
            black,
            black,
            black,
            [5, 10, 15],
            black,
            black,
            black,
            [100, 50, 25],
            black,
            black,
            black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);
        // A shrinking rotated blit filters by the stretch
        // mode: dest 1x1 logical under the rotation, default
        // BLACKONWHITE ANDs both source pixels into (0,0).
        let mut blit = Vec::new();
        blit.extend_from_slice(&81u32.to_le_bytes());
        blit.extend_from_slice(&((80 + dib.len()) as u32).to_le_bytes());
        for n in [0i32, 0, 1, 1, 0, 0, 0, 0, 2, 1] {
            blit.extend_from_slice(&n.to_le_bytes());
        }
        blit.extend_from_slice(&80u32.to_le_bytes());
        blit.extend_from_slice(&(bmi.len() as u32).to_le_bytes());
        blit.extend_from_slice(&((80 + bmi.len()) as u32).to_le_bytes());
        blit.extend_from_slice(&(bits.len() as u32).to_le_bytes());
        blit.extend_from_slice(&0u32.to_le_bytes());
        blit.extend_from_slice(&0x00CC_0020u32.to_le_bytes());
        for n in [1i32, 1] {
            blit.extend_from_slice(&n.to_le_bytes()); // cxDest, cyDest
        }
        blit.extend_from_slice(bmi);
        blit.extend_from_slice(bits);
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([0.0, 1.0, -1.0, 0.0, 1.0, 0.0]));
        recs.extend_from_slice(&blit);
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(&decoded.rgb24[..3], &[8, 4, 18]);
        assert!(decoded.rgb24[3..].iter().all(|&v| v == 0));
        // InvertRgn under the shear XORs the parallelogram.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&world([1.0, 0.0, 1.0, 1.0, 0.0, 0.0]));
        recs.extend_from_slice(&region_rec(73, &[(0, 0, 2, 2)])); // INVERTRGN
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        let want: Vec<u8> = [
            white, white, black, black, black, white, white, black, black, black, black, black,
        ]
        .concat();
        assert_eq!(decoded.rgb24, want);

        // Fixed metric modes scale at the 96-dpi playback
        // device with y up: one inch of logical units is a
        // 96x96 device square in every mode. The rect sits at
        // negative logical y so its device square (y 0..96)
        // covers the wrap_wmf placeable-frame seed canvas;
        // the EMF cases below pin the flip itself.
        for (mode, inch) in [
            (2u16, 254i16), // MM_LOMETRIC: 0.1mm units
            (3, 2540),      // MM_HIMETRIC: 0.01mm
            (4, 100),       // MM_LOENGLISH: 0.01in
            (5, 1000),      // MM_HIENGLISH: 0.001in
            (6, 1440),      // MM_TWIPS: 1/1440in
        ] {
            let mut recs = wmf_record(0x0103, &mode.to_le_bytes());
            recs.extend_from_slice(&wmf_solid_brush(0, 0x0000_00FF));
            recs.extend_from_slice(&wmf_null_pen(1));
            let mut p = Vec::new();
            for n in [0, inch, -inch, 0] {
                p.extend_from_slice(&n.to_le_bytes()); // bottom, right, top, left
            }
            recs.extend_from_slice(&wmf_record(0x041B, &p)); // RECTANGLE
            let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
            assert_eq!((decoded.width, decoded.height), (96, 96), "mode {mode}");
            assert!(
                decoded.rgb24.chunks_exact(3).all(|px| px == red),
                "mode {mode}"
            );
        }

        // Window/viewport extents do not move a fixed mode
        // (only the origins do, below): MM_LOENGLISH with
        // extents claiming scale 4 still draws 96px per inch.
        let mut recs = wmf_record(0x0103, &4u16.to_le_bytes());
        recs.extend_from_slice(&wmf_pair(0x020C, 1, 1)); // window ext
        recs.extend_from_slice(&wmf_pair(0x020E, 4, 4)); // viewport ext
        recs.extend_from_slice(&wmf_solid_brush(0, 0x0000_00FF));
        recs.extend_from_slice(&wmf_null_pen(1));
        let mut p = Vec::new();
        for n in [0i16, 100, -100, 0] {
            p.extend_from_slice(&n.to_le_bytes());
        }
        recs.extend_from_slice(&wmf_record(0x041B, &p));
        let decoded = decode_to_rgb24(&wrap_wmf(&recs)).unwrap();
        assert_eq!((decoded.width, decoded.height), (96, 96));

        // EMF MM_TWIPS y flip with both origins: window org
        // (15, 0), viewport org (0, 3), rect (15,15)-(45,0)
        // is 30x15 twips = 2x1 device px, its logical top
        // edge (y=15) landing one pixel above the logical
        // bottom (y=0), i.e. the canvas bottom row.
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &6u32.to_le_bytes())); // MM_TWIPS
        let pair = |kind: u32, x: i32, y: i32| {
            let mut p = Vec::new();
            for n in [x, y] {
                p.extend_from_slice(&n.to_le_bytes());
            }
            emf_rec(kind, &p)
        };
        recs.extend_from_slice(&pair(10, 15, 0)); // SETWINDOWORGEX
        recs.extend_from_slice(&pair(12, 0, 3)); // SETVIEWPORTORGEX
        recs.extend_from_slice(&emf_rect(15, 15, 45, 0));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..24], [black; 8].concat());
        assert_eq!(decoded.rgb24[24..36], [red, red, black, black].concat());

        // A diagonal world transform composes under the fixed
        // page mapping: MM_LOENGLISH at world scale 1/2 makes
        // 4x2 logical units 2x1 device px (y still flipped,
        // so the rect is given top-first).
        let mut recs = emf_brush_pen();
        recs.extend_from_slice(&emf_rec(17, &4u32.to_le_bytes())); // MM_LOENGLISH
        recs.extend_from_slice(&world([0.5, 0.0, 0.0, 0.5, 0.0, 0.0]));
        recs.extend_from_slice(&pair(12, 0, 1)); // SETVIEWPORTORGEX
        recs.extend_from_slice(&emf_rect(0, 2, 4, 0));
        let decoded = decode_to_rgb24(&wrap_emf(&recs)).unwrap();
        assert_eq!(decoded.rgb24[..12], [red, red, black, black].concat());
        assert_eq!(decoded.rgb24[12..24], [black; 4].concat());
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
