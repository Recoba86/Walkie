// SPDX-License-Identifier: GPL-3.0-or-later
//
// PNG decoding for the two tray images (`TrayIdle.png`, `TrayActive.png`) and the
// logo in the window header.
//
// The images are PNGs in the project folder, and they are compiled into the
// executable, so there is no file to find at run time and no path that can break.
// Windows has no plain "decode this PNG to pixels" call that is smaller than the
// imaging stack, and the crate already links `flate2` to open the model packs, so
// the decoder here is only the small part PNG adds on top of zlib: the chunk
// walk, the five row filters, and one scaling pass.
//
// The output is premultiplied BGRA, which is the one pixel order both
// `UpdateLayeredWindow` and GDI+ accept with per-pixel transparency.

use std::io::Read;
use std::sync::OnceLock;

use flate2::read::ZlibDecoder;

/// The idle logo, decoded once per process.
pub fn idle() -> Option<&'static Rgba> {
    static IDLE: OnceLock<Option<Rgba>> = OnceLock::new();
    IDLE.get_or_init(|| decode(include_bytes!("../../assets/tray/TrayIdle.png")).ok()).as_ref()
}

/// The logo used while Walkie is listening or writing.
pub fn active() -> Option<&'static Rgba> {
    static ACTIVE: OnceLock<Option<Rgba>> = OnceLock::new();
    ACTIVE.get_or_init(|| decode(include_bytes!("../../assets/tray/TrayActive.png")).ok()).as_ref()
}

/// An image as decoded: 8-bit RGBA, rows top-down.
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Decode an 8-bit PNG. Interlaced images and palette images are refused with a
/// message rather than drawn wrong: the two files this app ships are plain RGBA.
pub fn decode(bytes: &[u8]) -> Result<Rgba, String> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    const MAX_PNG_DIM: usize = 4096;
    if bytes.len() < 8 || &bytes[..8] != SIGNATURE {
        return Err(String::from("not a PNG file"));
    }

    let mut width = 0usize;
    let mut height = 0usize;
    let mut channels = 0usize;
    let mut idat: Vec<u8> = Vec::new();
    let mut pos = 8usize;
    while pos.checked_add(8).is_some_and(|end| end <= bytes.len()) {
        let len = be32(&bytes[pos..]) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let body_start = pos.checked_add(8).ok_or_else(|| String::from("PNG chunk offset overflow"))?;
        let body_end = body_start.checked_add(len).ok_or_else(|| String::from("PNG chunk length overflow"))?;
        let Some(body) = bytes.get(body_start..body_end) else {
            return Err(String::from("the PNG ends in the middle of a chunk"));
        };
        pos = body_end.checked_add(4).ok_or_else(|| String::from("PNG chunk CRC overflow"))?;
        match kind {
            b"IHDR" => {
                if body.len() < 13 {
                    return Err(String::from("the PNG header is too short"));
                }
                width = be32(body) as usize;
                height = be32(&body[4..]) as usize;
                let depth = body[8];
                let color = body[9];
                let interlace = body[12];
                if width == 0 || height == 0 || width > MAX_PNG_DIM || height > MAX_PNG_DIM {
                    return Err(format!("PNG dimensions {width}x{height} are outside 1..={MAX_PNG_DIM}"));
                }
                if depth != 8 {
                    return Err(format!("the PNG is {depth}-bit; only 8-bit is read"));
                }
                channels = match color {
                    0 => 1,
                    2 => 3,
                    4 => 2,
                    6 => 4,
                    other => return Err(format!("PNG colour type {other} is not read")),
                };
                if interlace != 0 {
                    return Err(String::from("interlaced PNGs are not read"));
                }
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
    }
    if width == 0 || height == 0 || channels == 0 {
        return Err(String::from("the PNG has no image data"));
    }
    if idat.is_empty() {
        return Err(String::from("the PNG has no pixels"));
    }

    // Every row is one filter byte and `width * channels` bytes of pixels.
    let stride = width.checked_mul(channels).ok_or_else(|| String::from("PNG stride overflow"))?;
    let row_bytes = stride.checked_add(1).ok_or_else(|| String::from("PNG row size overflow"))?;
    let expected_raw = row_bytes.checked_mul(height).ok_or_else(|| String::from("PNG pixel buffer overflow"))?;
    let pixel_bytes = stride.checked_mul(height).ok_or_else(|| String::from("PNG image buffer overflow"))?;
    let rgba_bytes = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| String::from("PNG RGBA buffer overflow"))?;

    let mut raw = Vec::with_capacity(expected_raw.min(8 * 1024 * 1024));
    ZlibDecoder::new(&idat[..])
        .take((expected_raw as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|e| format!("the PNG pixels could not be unpacked: {e}"))?;

    if raw.len() != expected_raw {
        return Err(String::from("the PNG pixel count does not match its header"));
    }
    let mut pixels = vec![0u8; pixel_bytes];
    for row in 0..height {
        let start = row * (stride + 1);
        let filter = raw[start];
        let src = &raw[start + 1..start + 1 + stride];
        let (done, rest) = pixels.split_at_mut(row * stride);
        let out = &mut rest[..stride];
        let up = if row == 0 { None } else { Some(&done[(row - 1) * stride..]) };
        for x in 0..stride {
            let a = if x >= channels { out[x - channels] } else { 0 };
            let b = up.map_or(0, |row| row[x]);
            let c = if x >= channels { up.map_or(0, |row| row[x - channels]) } else { 0 };
            let value = match filter {
                0 => src[x],
                1 => src[x].wrapping_add(a),
                2 => src[x].wrapping_add(b),
                3 => src[x].wrapping_add(((a as u16 + b as u16) / 2) as u8),
                4 => {
                    let p = a as i16 + b as i16 - c as i16;
                    let pa = (p - a as i16).abs();
                    let pb = (p - b as i16).abs();
                    let pc = (p - c as i16).abs();
                    let pred = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    src[x].wrapping_add(pred)
                }
                other => return Err(format!("row {row} uses PNG filter {other}")),
            };
            out[x] = value;
        }
    }

    // Any of the four colour types to RGBA, so the caller has one pixel format.
    let mut data = Vec::with_capacity(rgba_bytes);
    for pixel in pixels.chunks_exact(channels) {
        match channels {
            4 => data.extend_from_slice(pixel),
            3 => {
                data.extend_from_slice(pixel);
                data.push(255);
            }
            2 => {
                data.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
            _ => {
                data.extend_from_slice(&[pixel[0], pixel[0], pixel[0], 255]);
            }
        }
    }
    Ok(Rgba { width, height, data })
}

impl Rgba {
    /// The box the drawing itself occupies: `(x, y, width, height)` of the pixels
    /// that are not fully transparent. A picture with no visible pixel answers
    /// with the whole image, so the maths below always has something to scale.
    pub fn mark(&self) -> (usize, usize, usize, usize) {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for y in 0..self.height {
            for x in 0..self.width {
                if self.data[(y * self.width + x) * 4 + 3] > 8 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x0 == usize::MAX || x1 <= x0 || y1 <= y0 {
            return (0, 0, self.width, self.height);
        }
        (x0, y0, x1 - x0, y1 - y0)
    }

    /// The image at `size` × `size` pixels, premultiplied BGRA, ready for GDI+ or
    /// for a layered window.
    ///
    /// Each destination pixel averages the block of source pixels it covers. That
    /// is a box filter, and for shrinking a 1536 px logo to 32 px it is both
    /// cheaper and cleaner than dropping pixels: no edge in the result is allowed
    /// to be fully on or fully off, so the icon's outline is smooth.
    pub fn scaled_bgra(&self, size: usize) -> Vec<u8> {
        let size = size.max(1);
        // The picture is often not square and has empty margins: the mark is cut
        // out of its background first, then fitted into the square and centred, so
        // the drawing never stretches.
        let (sx, sy, sw, sh) = self.mark();
        let scale = (size as f64 * 0.94 / sw as f64).min(size as f64 * 0.94 / sh as f64);
        let dw = ((sw as f64 * scale).round() as usize).clamp(1, size);
        let dh = ((sh as f64 * scale).round() as usize).clamp(1, size);
        let ox = (size - dw) / 2;
        let oy = (size - dh) / 2;
        let mut out = vec![0u8; size * size * 4];
        for dy in 0..dh {
            let y0 = sy + dy * sh / dh;
            let y1 = sy + ((dy + 1) * sh / dh).max(dy * sh / dh + 1).min(sh);
            for dx in 0..dw {
                let x0 = sx + dx * sw / dw;
                let x1 = sx + ((dx + 1) * sw / dw).max(dx * sw / dw + 1).min(sw);
                let (mut r, mut g, mut b, mut a) = (0u64, 0u64, 0u64, 0u64);
                let mut count = 0u64;
                for y in y0..y1 {
                    let row = y * self.width * 4;
                    for x in x0..x1 {
                        let i = row + x * 4;
                        let alpha = self.data[i + 3] as u64;
                        // Averaged with alpha weighting, so a transparent pixel does
                        // not drag the colour of the edge towards black.
                        r += self.data[i] as u64 * alpha;
                        g += self.data[i + 1] as u64 * alpha;
                        b += self.data[i + 2] as u64 * alpha;
                        a += alpha;
                        count += 1;
                    }
                }
                let o = ((dy + oy) * size + dx + ox) * 4;
                if a == 0 || count == 0 {
                    continue; // fully transparent, and already zero
                }
                // Premultiplied: each colour is divided by 255 with the alpha, so no
                // channel can ever be brighter than its own transparency (which is
                // what Windows requires) and an edge pixel blends into the taskbar
                // instead of leaving a dark rim.
                let alpha = (a / count) as u8;
                if alpha == 0 {
                    continue;
                }
                let div = 255 * count;
                out[o] = (b / div) as u8;
                out[o + 1] = (g / div) as u8;
                out[o + 2] = (r / div) as u8;
                out[o + 3] = alpha;
            }
        }
        out
    }
    /// The image's silhouette at `size` × `size` pixels, dynamically tinted with
    /// `rgb` as premultiplied BGRA. Uses the alpha channel of the mark so any
    /// OS accent or user-selected color renders with smooth antialiased edges.
    pub fn scaled_tinted_bgra(&self, size: usize, rgb: (u8, u8, u8)) -> Vec<u8> {
        let mut out = self.scaled_bgra(size);
        let (r, g, b) = (rgb.0 as u32, rgb.1 as u32, rgb.2 as u32);
        for px in out.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else {
                px[0] = ((b * a + 127) / 255) as u8;
                px[1] = ((g * a + 127) / 255) as u8;
                px[2] = ((r * a + 127) / 255) as u8;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(bytes: &[u8]) {
        let image = decode(bytes).expect("the shipped PNG decodes");
        assert_eq!(image.width, 1536);
        assert_eq!(image.height, 1024);
        assert_eq!(image.data.len(), image.width * image.height * 4);
        // Something in the picture is not fully transparent.
        assert!(image.data.chunks_exact(4).any(|p| p[3] > 0));
    }

    #[test]
    fn the_two_tray_images_decode_to_the_size_they_are() {
        check(include_bytes!("../../assets/tray/TrayIdle.png"));
        check(include_bytes!("../../assets/tray/TrayActive.png"));
    }

    #[test]
    fn a_scaled_image_is_the_requested_size_and_keeps_its_alpha() {
        let bytes = include_bytes!("../../assets/tray/TrayIdle.png");
        let image = decode(bytes).expect("decodes");
        let small = image.scaled_bgra(16);
        assert_eq!(small.len(), 16 * 16 * 4);
        assert!(small.chunks_exact(4).any(|p| p[3] > 0));
        // Transparent pixels carry no colour, so nothing is left behind when the
        // icon is blended over the taskbar.
        assert!(small.chunks_exact(4).all(|p| p[3] != 0 || (p[0] | p[1] | p[2]) == 0));
    }

    #[test]
    fn tinted_scaling_applies_premultiplied_color_and_preserves_transparency() {
        let image = decode(include_bytes!("../../assets/tray/TrayIdle.png")).expect("decodes");
        let tinted = image.scaled_tinted_bgra(24, (0x25, 0x63, 0xEB));
        assert_eq!(tinted.len(), 24 * 24 * 4);
        assert!(tinted.chunks_exact(4).all(|p| p[3] != 0 || (p[0] | p[1] | p[2]) == 0));
        assert!(tinted.chunks_exact(4).any(|p| {
            let a = p[3] as u32;
            a >= 250
                && p[0] == ((0xEB * a + 127) / 255) as u8
                && p[1] == ((0x63 * a + 127) / 255) as u8
                && p[2] == ((0x25 * a + 127) / 255) as u8
        }));
    }

    #[test]
    fn a_file_that_is_not_a_png_is_refused() {
        assert!(decode(b"GIF89a").is_err());
    }
}
