// SPDX-License-Identifier: GPL-2.0-or-later
//! Build the wait, progress and (optionally pink) default cursors.
use crate::{art::{self, mul}, xcursor::{self, Image}};
use image::{imageops, Rgba, RgbaImage};
use std::{collections::BTreeMap, fs};

pub const ALIASES: [(&str, &[&str]); 3] = [
    ("wait", &["watch"]),
    ("progress", &["left_ptr_watch", "half-busy", "00000000000000020006000e7e9ffc3f", "08e8e1c95fe2fc01f976f1e063a24ccd", "3ecb610c1bf2410f44200f48c40d3599"]),
    ("default", &["left_ptr", "arrow", "top_left_arrow"]),
];

/// Per target index along one axis: the first source index and the weights of the pixels from there on.
/// Growing is bilinear with 8-bit weights, shrinking is area averaging with 14-bit weights, in Qt's fixed point.
fn taps(source: u32, target: u32) -> Vec<(u32, Vec<u64>)> {
    let (s, d) = (source as i64, target as i64);
    let step = (s << 16) / d;
    let cover = ((d << 14) + s - 1) / s;
    let tap = |i: i64| {
        if d >= s {
            let at = 0x8000 * s / d - 0x8000 + i * step;
            let second = if at < 0 || at >> 16 >= s - 1 { 0 } else { (at >> 8) & 0xff };
            ((at >> 16).max(0) as u32, vec![256 - second as u64, second as u64])
        } else {
            let at = i * step;
            let first = ((0x10000 - (at & 0xffff)) * cover) >> 16;
            let whole = ((1 << 14) - first - 1) / cover;
            let mut weights = vec![cover as u64; whole as usize + 2];
            (weights[0], weights[whole as usize + 1]) = (first as u64, ((1 << 14) - first - whole * cover) as u64);
            ((at >> 16) as u32, weights)
        }
    };
    (0..d).map(tap).collect()
}

/// Qt's smooth scaling, reproduced so the cursor files match the ones the C++ tool wrote.
fn scaled(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (columns, rows) = (taps(image.width(), width), taps(image.height(), height));
    let (shrink_x, shrink_y) = (width < image.width(), height < image.height());
    // Qt's order and the bits it drops between the passes: across first (4 of 14 + 14 bits) when shrinking both ways,
    // down first (8 of 8 + 8) when growing both ways.
    let (between, after) = if shrink_x && shrink_y { (4, 24) } else if shrink_x || shrink_y { (0, 22) } else { (8, 8) };
    RgbaImage::from_fn(width, height, |x, y| {
        let ((left, across), (top, down)) = (&columns[x as usize], &rows[y as usize]);
        let (first, second) = if shrink_x { (across, down) } else { (down, across) };
        let mut total = [0u64; 4];
        for (j, outer) in second.iter().enumerate().filter(|w| *w.1 > 0) {
            let mut line = [0u64; 4];
            for (i, inner) in first.iter().enumerate().filter(|w| *w.1 > 0) {
                let (dx, dy) = if shrink_x { (i, j) } else { (j, i) };
                let pixel = image.get_pixel((left + dx as u32).min(image.width() - 1), (top + dy as u32).min(image.height() - 1));
                (0..4).for_each(|c| line[c] += pixel[c] as u64 * inner);
            }
            (0..4).for_each(|c| total[c] += (line[c] >> between) * outer);
        }
        Rgba(total.map(|t| (t >> after) as u8))
    })
}

/// Premultiplied source-over.
fn draw(target: &mut RgbaImage, source: &RgbaImage, left: u32, top: u32) {
    for (x, y, s) in source.enumerate_pixels() {
        if let Some(d) = target.get_pixel_mut_checked(left + x, top + y) {
            let keep = 255 - s[3];
            *d = Rgba([0, 1, 2, 3].map(|c| s[c].saturating_add(mul(d[c], keep))));
        }
    }
}

fn round(value: f64) -> u32 {
    value.round() as u32
}

fn pointer(file: &str, size: u32, pink: bool) -> Result<Image, String> {
    if !fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= 32 * 1024 * 1024) {
        return Err("Base theme has no readable default cursor.".into());
    }
    let invalid = "Invalid default pointer in base cursor theme.";
    let source = fs::read(file).ok().and_then(|bytes| xcursor::load(&bytes, Some(size))).and_then(|images| images.into_iter().next()).ok_or(invalid)?;
    let (width, height) = source.pixels.dimensions();
    if source.size == 0 || width > 1024 || height > 1024 || source.hot.0 >= width || source.hot.1 >= height {
        return Err(invalid.into());
    }
    let scale = size as f64 / source.size as f64;
    let bounds = (round(width as f64 * scale).max(1), round(height as f64 * scale).max(1));
    if bounds.0 > 512 || bounds.1 > 512 {
        return Err("Unsupported base pointer dimensions.".into());
    }
    let mut arrow = scaled(&source.pixels, bounds.0, bounds.1);
    if pink {
        for p in arrow.pixels_mut() {
            let alpha = p[3];
            if alpha == 0 {
                continue;
            }
            // Tint the straight colour, then premultiply again. Halves round down, as Qt's reciprocal does.
            let straight = |c: u8| (510 * c as i32 + alpha as i32 - 1) / (2 * alpha as i32);
            let (r, g, b) = (straight(p[0]), straight(p[1]), straight(p[2]));
            let (r, g, b) = if r.max(g).max(b) > 100 { (r + ((255 - r) as f64 * 0.65) as i32, (g as f64 * 0.55) as i32, (b + ((220 - b) as f64 * 0.45) as i32).clamp(0, 255)) } else { (r, g, b) };
            *p = Rgba([mul(r as u8, alpha), mul(g as u8, alpha), mul(b as u8, alpha), alpha]);
        }
    }
    let hot = ((bounds.0 - 1).min(round(source.hot.0 as f64 * scale)), (bounds.1 - 1).min(round(source.hot.1 as f64 * scale)));
    Ok(Image { size, pixels: arrow, hot, delay: 0 })
}

/// Cursor name to Xcursor file bytes.
pub fn generate(image: Option<&[u8]>, base: &str, pink: bool) -> Result<BTreeMap<&'static str, Vec<u8>>, String> {
    let animation = art::decode(image)?;
    let (x, y, width, height) = animation.crop;
    let (mut wait, mut progress, mut pointers) = (Vec::new(), Vec::new(), Vec::new());
    for size in [24, 30, 32, 48, 64] {
        let arrow = pointer(&format!("{base}/cursors/default"), size, pink)?;
        if pink {
            pointers.push(arrow.clone());
        }
        // Fit inside size x size, keeping the aspect ratio.
        let fit = if width <= size && height <= size {
            (width, height)
        } else if size as u64 * width as u64 / height as u64 <= size as u64 {
            ((size as u64 * width as u64 / height as u64) as u32, size)
        } else {
            (size, (size as u64 * height as u64 / width as u64) as u32)
        };
        if fit.0 == 0 || fit.1 == 0 {
            return Err("Cursor animation exceeds the size or frame limit.".into());
        }
        for (pixels, delay) in &animation.frames {
            let art = scaled(&imageops::crop_imm(pixels, x, y, width, height).to_image(), fit.0, fit.1);
            let mut busy = RgbaImage::new(size, size);
            draw(&mut busy, &art, (size - fit.0) / 2, (size - fit.1) / 2);
            wait.push(Image { size, pixels: busy, hot: (size / 2, size / 2), delay: *delay });
            let badge = scaled(&art, round(fit.0 as f64 * 0.75).max(1), round(fit.1 as f64 * 0.75).max(1));
            let origin = (round(size as f64 * 0.5), round(size as f64 * 0.4));
            let mut combined = RgbaImage::new((origin.0 + badge.width()).max(arrow.pixels.width()), (origin.1 + badge.height()).max(arrow.pixels.height()));
            draw(&mut combined, &badge, origin.0, origin.1);
            draw(&mut combined, &arrow.pixels, 0, 0);
            progress.push(Image { size, pixels: combined, hot: arrow.hot, delay: *delay });
        }
    }
    let mut result = BTreeMap::from([("wait", xcursor::encode(&wait)?), ("progress", xcursor::encode(&progress)?)]);
    if pink {
        result.insert("default", xcursor::encode(&pointers)?);
    }
    Ok(result)
}
