// SPDX-License-Identifier: GPL-2.0-or-later
//! The Xcursor container: little-endian header, table of contents, premultiplied ARGB images.
use image::RgbaImage;

const MAGIC: u32 = 0x7275_6358;
const IMAGE: u32 = 0xfffd_0002;

/// `pixels` is premultiplied RGBA.
#[derive(Clone)]
pub struct Image {
    pub size: u32,
    pub pixels: RgbaImage,
    pub hot: (u32, u32),
    pub delay: u32,
}

pub fn encode(frames: &[Image]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut put = |values: &[u32]| values.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    put(&[MAGIC, 16, 0x10000, frames.len() as u32]);
    let mut offset = 16 + frames.len() as u64 * 12;
    for f in frames {
        put(&[IMAGE, f.size, offset as u32]);
        offset += 36 + f.pixels.width() as u64 * f.pixels.height() as u64 * 4;
        if offset > 64 * 1024 * 1024 {
            return Err("Generated cursor exceeds file limit.".into());
        }
    }
    for f in frames {
        put(&[36, IMAGE, f.size, 1, f.pixels.width(), f.pixels.height(), f.hot.0, f.hot.1, f.delay]);
        for p in f.pixels.pixels() {
            put(&[u32::from_be_bytes([p[3], p[0], p[1], p[2]])]);
        }
    }
    Ok(out)
}

/// Images of the nominal size closest to `size` (the first wins a tie, as libXcursor does), or all of them.
pub fn load(bytes: &[u8], size: Option<u32>) -> Option<Vec<Image>> {
    let word = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?));
    if word(0)? != MAGIC {
        return None;
    }
    let (header, count) = (word(4)? as usize, word(12)? as usize);
    let mut entries = Vec::new();
    for i in 0..count.min(bytes.len() / 12) {
        let at = header + i * 12;
        if word(at)? == IMAGE {
            entries.push((word(at + 4)?, word(at + 8)? as usize));
        }
    }
    let best = size.and_then(|want| entries.iter().map(|e| e.0).reduce(|best, s| if s.abs_diff(want) < best.abs_diff(want) { s } else { best }));
    let mut images = Vec::new();
    for (nominal, at) in entries {
        if best.is_some_and(|b| b != nominal) {
            continue;
        }
        let (width, height) = (word(at + 16)?, word(at + 20)?);
        if word(at)? != 36 || word(at + 4)? != IMAGE || word(at + 8)? != nominal || !(1..=0x7fff).contains(&width) || !(1..=0x7fff).contains(&height) {
            return None;
        }
        let data = bytes.get(at + 36..at + 36 + (width * height * 4) as usize)?;
        let rgba = data.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        images.push(Image { size: nominal, pixels: RgbaImage::from_raw(width, height, rgba)?, hot: (word(at + 24)?, word(at + 28)?), delay: word(at + 32)? });
    }
    (!images.is_empty()).then_some(images)
}
