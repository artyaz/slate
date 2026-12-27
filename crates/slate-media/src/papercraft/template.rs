//! UV template rendering, grain-textured paper proof generation, and pure-Rust
//! PNG encoding/decoding (RGB & RGBA, all 5 standard PNG scanline filters)
//! backed by `miniz_oxide` with `#![forbid(unsafe_code)]`.

use crate::papercraft::spec::{PapercraftError, PapercraftSpec, Shape, UvMap};
use std::collections::BTreeSet;
use std::fmt;

/// Standard UV atlas size in pixels (1024x1024).
pub const TEMPLATE_SIZE: u32 = 1024;
const MAX_DECODED_IMAGE_BYTES: usize = 64 * 1024 * 1024;

const INK: [u8; 3] = [48, 48, 50];
const PAPER_BG: [u8; 3] = [255, 253, 247];

// Bounds are pixel edges, exclusive on the right and bottom, top-left origin.
const ISLANDS: [(&str, [u32; 4], [u8; 3]); 11] = [
    ("POT_SIDE", [12, 12, 708, 234], [241, 161, 123]),
    ("POT_RIM", [12, 246, 708, 308], [255, 201, 158]),
    ("SOIL", [720, 12, 1012, 308], [166, 125, 107]),
    ("STEM", [12, 320, 253, 660], [107, 175, 125]),
    ("LEAF", [265, 320, 506, 660], [155, 210, 133]),
    ("FLOWER_CENTER", [518, 320, 759, 660], [255, 203, 81]),
    ("PETAL_1", [771, 320, 1012, 660], [255, 139, 158]),
    ("PETAL_2", [12, 672, 253, 1012], [191, 161, 245]),
    ("PETAL_3", [265, 672, 506, 1012], [255, 182, 104]),
    ("PETAL_4", [518, 672, 759, 1012], [255, 175, 210]),
    ("PETAL_5", [771, 672, 1012, 1012], [132, 202, 247]),
];

/// Decoded RGBA8 image buffer.
#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedImage {
    /// Sample RGB color using normalized UV coordinates `(u, v)` in `[0, 1]`
    /// with clamping and bilinear filtering.
    pub fn sample_rgb(&self, u: f32, v: f32) -> [f32; 3] {
        let u = u.clamp(0.0, 1.0);
        let v = v.clamp(0.0, 1.0);
        let fx = u * (self.width.saturating_sub(1)) as f32;
        let fy = v * (self.height.saturating_sub(1)) as f32;
        let x0 = (fx.floor() as u32).min(self.width.saturating_sub(1));
        let y0 = (fy.floor() as u32).min(self.height.saturating_sub(1));
        let x1 = (x0 + 1).min(self.width.saturating_sub(1));
        let y1 = (y0 + 1).min(self.height.saturating_sub(1));
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;

        let px = |x: u32, y: u32| -> [f32; 3] {
            let idx = ((y * self.width + x) * 4) as usize;
            [
                f32::from(self.rgba[idx]) / 255.0,
                f32::from(self.rgba[idx + 1]) / 255.0,
                f32::from(self.rgba[idx + 2]) / 255.0,
            ]
        };
        let c00 = px(x0, y0);
        let c10 = px(x1, y0);
        let c01 = px(x0, y1);
        let c11 = px(x1, y1);
        std::array::from_fn(|ch| {
            let top = c00[ch] * (1.0 - tx) + c10[ch] * tx;
            let bot = c01[ch] * (1.0 - tx) + c11[ch] * tx;
            top * (1.0 - ty) + bot * ty
        })
    }
}

/// Pure-Rust PNG error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PngError(pub String);

impl fmt::Display for PngError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PngError {}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn append_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_buf = Vec::with_capacity(4 + data.len());
    crc_buf.extend_from_slice(kind);
    crc_buf.extend_from_slice(data);
    out.extend_from_slice(&crc32_ieee(&crc_buf).to_be_bytes());
}

/// Encode row-major RGB8 pixels as a valid non-interlaced PNG.
pub fn encode_rgb_png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>, PngError> {
    if width == 0 || height == 0 {
        return Err(PngError("PNG dimensions must be positive".to_string()));
    }
    let row_bytes = (width as usize)
        .checked_mul(3)
        .ok_or_else(|| PngError("PNG row size overflow".to_string()))?;
    let expected = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| PngError("PNG buffer size overflow".to_string()))?;
    if rgb.len() != expected {
        return Err(PngError(format!(
            "RGB buffer length {} != expected {}",
            rgb.len(),
            expected
        )));
    }
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for row in rgb.chunks(row_bytes) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let idat = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    let mut png = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    append_chunk(&mut png, b"IHDR", &ihdr);
    append_chunk(&mut png, b"IDAT", &idat);
    append_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Decode a standard 8-bit non-interlaced PNG (grayscale, grayscale+alpha,
/// RGB, or RGBA; all 5 PNG filter types) into RGBA8 pixels.
pub fn decode_png_rgba(bytes: &[u8]) -> Result<DecodedImage, PngError> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < SIG.len() || bytes[..8] != SIG {
        return Err(PngError("missing PNG signature".to_string()));
    }
    let mut offset = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut seen_ihdr = false;
    let mut seen_iend = false;
    let mut idat = Vec::new();

    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err(PngError("truncated PNG chunk header".to_string()));
        }
        let length = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let kind = &bytes[offset + 4..offset + 8];
        let data_start = offset + 8;
        let data_end = data_start
            .checked_add(length)
            .ok_or_else(|| PngError("chunk length overflow".to_string()))?;
        let crc_end = data_end
            .checked_add(4)
            .ok_or_else(|| PngError("chunk length overflow".to_string()))?;
        if crc_end > bytes.len() {
            return Err(PngError("truncated PNG chunk".to_string()));
        }
        let stored_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        if crc32_ieee(&bytes[offset + 4..data_end]) != stored_crc {
            return Err(PngError("bad CRC in PNG chunk".to_string()));
        }
        if kind == b"IHDR" {
            if length != 13 {
                return Err(PngError("IHDR must be 13 bytes".to_string()));
            }
            width = u32::from_be_bytes([
                bytes[data_start],
                bytes[data_start + 1],
                bytes[data_start + 2],
                bytes[data_start + 3],
            ]);
            height = u32::from_be_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            let bit_depth = bytes[data_start + 8];
            color_type = bytes[data_start + 9];
            let compression = bytes[data_start + 10];
            let filter = bytes[data_start + 11];
            let interlace = bytes[data_start + 12];
            if width == 0 || height == 0 {
                return Err(PngError("PNG dimensions must be positive".to_string()));
            }
            if bit_depth != 8 || compression != 0 || filter != 0 || interlace != 0 {
                return Err(PngError(format!(
                    "unsupported PNG format (depth={bit_depth}, comp={compression}, filter={filter}, interlace={interlace})"
                )));
            }
            if !matches!(color_type, 0 | 2 | 4 | 6) {
                return Err(PngError(format!(
                    "unsupported PNG color type {color_type} (expected 0/2/4/6)"
                )));
            }
            seen_ihdr = true;
        } else if kind == b"IDAT" {
            if idat.len().saturating_add(length) > MAX_DECODED_IMAGE_BYTES {
                return Err(PngError("IDAT exceeds size cap".to_string()));
            }
            idat.extend_from_slice(&bytes[data_start..data_end]);
        } else if kind == b"IEND" {
            seen_iend = true;
            break;
        }
        offset = crc_end;
    }

    if !seen_ihdr || !seen_iend || idat.is_empty() {
        return Err(PngError(
            "incomplete PNG (missing IHDR/IDAT/IEND)".to_string(),
        ));
    }
    let bpp: usize = match color_type {
        0 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => unreachable!(),
    };
    let row_bytes = (width as usize)
        .checked_mul(bpp)
        .ok_or_else(|| PngError("PNG row size overflow".to_string()))?;
    let stride = row_bytes + 1;
    let raw_len = stride
        .checked_mul(height as usize)
        .ok_or_else(|| PngError("PNG scanline size overflow".to_string()))?;
    if raw_len > MAX_DECODED_IMAGE_BYTES {
        return Err(PngError("decoded PNG exceeds size cap".to_string()));
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&idat, raw_len)
        .map_err(|e| PngError(format!("PNG zlib decompression failed: {e}")))?;
    if raw.len() != raw_len {
        return Err(PngError(format!(
            "PNG scanline length {} != expected {}",
            raw.len(),
            raw_len
        )));
    }

    let mut prev_row = vec![0u8; row_bytes];
    let mut cur_row = vec![0u8; row_bytes];
    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for scanline in raw.chunks(stride) {
        let filter = scanline[0];
        let src = &scanline[1..];
        for i in 0..row_bytes {
            let left = if i >= bpp { cur_row[i - bpp] } else { 0 };
            let up = prev_row[i];
            let up_left = if i >= bpp { prev_row[i - bpp] } else { 0 };
            cur_row[i] = match filter {
                0 => src[i],
                1 => src[i].wrapping_add(left),
                2 => src[i].wrapping_add(up),
                3 => src[i].wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                4 => src[i].wrapping_add(paeth_predictor(left, up, up_left)),
                _ => return Err(PngError(format!("invalid PNG filter byte {filter}"))),
            };
        }
        match color_type {
            0 => {
                for &g in &cur_row {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
            2 => {
                for px in cur_row.as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            4 => {
                for px in cur_row.as_chunks::<2>().0 {
                    rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
            }
            6 => {
                rgba.extend_from_slice(&cur_row);
            }
            _ => unreachable!(),
        }
        std::mem::swap(&mut prev_row, &mut cur_row);
    }
    Ok(DecodedImage {
        width,
        height,
        rgba,
    })
}

fn glyph(c: char) -> [u8; 7] {
    match c {
        'A' => [14, 17, 17, 31, 17, 17, 17],
        'B' => [30, 17, 17, 30, 17, 17, 30],
        'C' => [15, 16, 16, 16, 16, 16, 15],
        'D' => [30, 17, 17, 17, 17, 17, 30],
        'E' => [31, 16, 16, 30, 16, 16, 31],
        'F' => [31, 16, 16, 30, 16, 16, 16],
        'G' => [14, 17, 16, 23, 17, 17, 14],
        'H' => [17, 17, 17, 31, 17, 17, 17],
        'I' => [31, 4, 4, 4, 4, 4, 31],
        'J' => [7, 2, 2, 2, 2, 18, 12],
        'K' => [17, 18, 20, 24, 20, 18, 17],
        'L' => [16, 16, 16, 16, 16, 16, 31],
        'M' => [17, 27, 21, 21, 17, 17, 17],
        'N' => [17, 25, 25, 21, 19, 19, 17],
        'O' => [14, 17, 17, 17, 17, 17, 14],
        'P' => [30, 17, 17, 30, 16, 16, 16],
        'Q' => [14, 17, 17, 17, 21, 18, 13],
        'R' => [30, 17, 17, 30, 20, 18, 17],
        'S' => [15, 16, 16, 14, 1, 1, 30],
        'T' => [31, 4, 4, 4, 4, 4, 4],
        'U' => [17, 17, 17, 17, 17, 17, 14],
        'V' => [17, 17, 17, 17, 17, 10, 4],
        'W' => [17, 17, 17, 21, 21, 21, 10],
        'X' => [17, 17, 10, 4, 10, 17, 17],
        'Y' => [17, 17, 10, 4, 4, 4, 4],
        'Z' => [31, 1, 2, 4, 8, 16, 31],
        '0' => [14, 17, 19, 21, 25, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [30, 1, 1, 14, 1, 1, 30],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 16, 30, 1, 1, 30],
        '6' => [14, 16, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 1, 14],
        '_' => [0, 0, 0, 0, 0, 0, 31],
        _ => [0; 7],
    }
}

type Island<'a> = (&'a str, [u32; 4], [u8; 3]);

fn layout(spec: &PapercraftSpec) -> Result<Vec<Island<'_>>, PapercraftError> {
    let keys: BTreeSet<_> = spec
        .parts
        .iter()
        .filter(|p| p.shape != Shape::Joint)
        .flat_map(|p| std::iter::once(p.uv_island.as_str()).chain(p.rim_island.as_deref()))
        .collect();
    let count = keys.len();
    if !(1..=36).contains(&count) {
        return Err(PapercraftError::Validation(
            "Use 1–36 distinct UV islands".to_string(),
        ));
    }
    if count == ISLANDS.len() && ISLANDS.iter().all(|(name, _, _)| keys.contains(name)) {
        return Ok(ISLANDS.to_vec());
    }
    let columns = (count as f32).sqrt().ceil() as usize;
    let rows = count.div_ceil(columns);
    let mut result = Vec::new();
    for (i, key) in keys.into_iter().enumerate() {
        if key.is_empty()
            || key.len() > 20
            || !key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(PapercraftError::Validation(format!(
                "Invalid UV island '{key}'. Use 1–20 uppercase letters, digits or underscores."
            )));
        }
        let (row, col) = (i / columns, i % columns);
        let width = columns.min(count - row * columns);
        let rect = [
            col * 1024 / width + 8,
            row * 1024 / rows + 8,
            (col + 1) * 1024 / width - 8,
            (row + 1) * 1024 / rows - 8,
        ];
        let fill = ISLANDS
            .iter()
            .find(|item| item.0 == key)
            .unwrap_or(&ISLANDS[(i + 5) % ISLANDS.len()])
            .2;
        result.push((key, rect.map(|n| n as u32), fill));
    }
    Ok(result)
}

/// Render a clean grain-textured paper proof directly into an in-memory
/// [`DecodedImage`] plus [`UvMap`] without PNG round-trip overhead.
pub fn render_paper_image(spec: &PapercraftSpec) -> Result<(DecodedImage, UvMap), PapercraftError> {
    // 256x256 in-memory paper texture preserves exact normalized UV island
    // coordinates and grain while being 16x faster than 1024x1024 PNG cycles.
    const SIZE: u32 = 256;
    let w = SIZE as usize;
    let mut rgba = vec![0u8; w * w * 4];
    for px in rgba.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[PAPER_BG[0], PAPER_BG[1], PAPER_BG[2], 255]);
    }
    let mut map = UvMap::new();
    let islands = layout(spec)?;
    let mut noise = 42_u32;
    for (name, rect, fill) in islands {
        let [x, y, r, b] = rect;
        let fill = match spec.palette.get(name) {
            Some(p) => p.rgb()?,
            None => fill,
        };
        map.insert(name.into(), rect.map(|n| f64::from(n) / 1024.0));
        let x0 = (x / 4).saturating_sub(1);
        let y0 = (y / 4).saturating_sub(1);
        let x1 = (r.div_ceil(4) + 1).min(SIZE);
        let y1 = (b.div_ceil(4) + 1).min(SIZE);
        for j in y0..y1 {
            for i in x0..x1 {
                noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                let grain = ((noise >> 28) as i16) - 8;
                let c = fill.map(|v| (i16::from(v) + grain).clamp(0, 255) as u8);
                let idx = ((j as usize) * w + (i as usize)) * 4;
                rgba[idx..idx + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
    }
    spec.validate(&map)?;
    Ok((
        DecodedImage {
            width: SIZE,
            height: SIZE,
            rgba,
        },
        map,
    ))
}

/// Render either the labeled UV guide (`guide == true`) or the clean
/// grain-textured paper proof (`guide == false`) as a 1024x1024 RGB PNG,
/// returning `(png_bytes, uv_map)`.
pub fn render_template(
    spec: &PapercraftSpec,
    guide: bool,
) -> Result<(Vec<u8>, UvMap), PapercraftError> {
    let w = TEMPLATE_SIZE as usize;
    let h = TEMPLATE_SIZE as usize;
    let mut rgb = vec![0u8; w * h * 3];
    for px in rgb.as_chunks_mut::<3>().0 {
        px.copy_from_slice(&PAPER_BG);
    }
    let put_pixel = |buf: &mut [u8], x: u32, y: u32, color: [u8; 3]| {
        if x < TEMPLATE_SIZE && y < TEMPLATE_SIZE {
            let idx = ((y as usize) * w + (x as usize)) * 3;
            buf[idx..idx + 3].copy_from_slice(&color);
        }
    };

    let mut map = UvMap::new();
    let islands = layout(spec)?;
    let mut noise = 42_u32;
    for (name, rect, fill) in islands {
        let [x, y, r, b] = rect;
        let fill = match spec.palette.get(name) {
            Some(p) => p.rgb()?,
            None => fill,
        };
        let ink = if u32::from(fill[0]) * 3 + u32::from(fill[1]) * 6 + u32::from(fill[2]) < 1150 {
            [255, 252, 238]
        } else {
            INK
        };
        map.insert(name.into(), rect.map(|n| f64::from(n) / 1024.0));
        if !guide {
            let y0 = y.saturating_sub(5);
            let y1 = (b + 5).min(TEMPLATE_SIZE);
            let x0 = x.saturating_sub(5);
            let x1 = (r + 5).min(TEMPLATE_SIZE);
            for j in y0..y1 {
                for i in x0..x1 {
                    noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                    let grain = ((noise >> 28) as i16) - 8;
                    let c = fill.map(|v| (i16::from(v) + grain).clamp(0, 255) as u8);
                    put_pixel(&mut rgb, i, j, c);
                }
            }
            continue;
        }
        for j in y..b {
            for i in x..r {
                let border = i < x + 2 || i >= r - 2 || j < y + 2 || j >= b - 2;
                put_pixel(&mut rgb, i, j, if border { INK } else { fill });
            }
        }
        let per_line = (r.saturating_sub(x).saturating_sub(24) / 12).max(1);
        for (i, c) in name.chars().enumerate() {
            for (row, bits) in glyph(c).iter().enumerate() {
                for col in 0..5u32 {
                    if bits & (16 >> col) != 0 {
                        for dy in 0..2u32 {
                            for dx in 0..2u32 {
                                put_pixel(
                                    &mut rgb,
                                    x + 12 + (i as u32 % per_line) * 12 + col * 2 + dx,
                                    y + 12 + (i as u32 / per_line) * 18 + row as u32 * 2 + dy,
                                    ink,
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    spec.validate(&map)?;
    let png = encode_rgb_png(TEMPLATE_SIZE, TEMPLATE_SIZE, &rgb)
        .map_err(|e| PapercraftError::Serialization(format!("PNG encode failed: {e}")))?;
    Ok((png, map))
}
