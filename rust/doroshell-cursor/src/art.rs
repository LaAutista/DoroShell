// SPDX-License-Identifier: GPL-2.0-or-later
//! Decode the loading animation into full-canvas premultiplied frames.
use image::{codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder}, AnimationDecoder, ImageDecoder, ImageFormat, Rgba, RgbaImage};
use std::{fs, io::{Cursor, Read}, path::Path};

const IMAGE_LIMIT: u64 = 64 * 1024 * 1024;
const PIXEL_LIMIT: u64 = 64 * 1024 * 1024;

pub struct Animation {
    /// Premultiplied canvas and delay in milliseconds.
    pub frames: Vec<(RgbaImage, u32)>,
    /// x, y, width, height of the part worth showing.
    pub crop: (u32, u32, u32, u32),
}

/// x * a / 255 with the rounding Qt uses, so pixels match the C++ tool.
pub fn mul(x: u8, a: u8) -> u8 {
    let t = x as u32 * a as u32;
    ((t + (t >> 8) + 0x80) >> 8) as u8
}

fn premultiply(mut image: RgbaImage) -> RgbaImage {
    for p in image.pixels_mut() {
        *p = Rgba([mul(p[0], p[3]), mul(p[1], p[3]), mul(p[2], p[3]), p[3]]);
    }
    image
}

fn check_size((width, height): (u32, u32), frames: usize) -> Result<(), String> {
    if width == 0 || height == 0 || width > 8192 || height > 8192 || !(1..=300).contains(&frames) || width as u64 * height as u64 * frames as u64 > PIXEL_LIMIT {
        return Err("Cursor animation exceeds the size or frame limit.".into());
    }
    Ok(())
}

fn visible(image: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let mut seen = image.enumerate_pixels().filter(|(_, _, p)| p[3] != 0).peekable();
    seen.peek()?;
    Some(seen.fold((u32::MAX, u32::MAX, 0, 0), |(x1, y1, x2, y2), (x, y, _)| (x1.min(x), y1.min(y), x2.max(x), y2.max(y))))
}

fn frames<'a>(decoder: impl AnimationDecoder<'a>, size: (u32, u32), delay: impl Fn(f64) -> f64) -> Result<Vec<(RgbaImage, u32)>, String> {
    check_size(size, 1)?;
    let mut result = Vec::new();
    for frame in decoder.into_frames() {
        check_size(size, result.len() + 1)?;
        let frame = frame.map_err(|e| e.to_string())?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let ms = delay(numerator as f64 / denominator.max(1) as f64).round().max(10.0) as u32;
        result.push((premultiply(frame.into_buffer()), ms));
    }
    Ok(result)
}

/// A plain pink spinner for builds without the bundled artwork.
fn spinner() -> Animation {
    let mut frames = Vec::new();
    for turn in 0..12 {
        let mut frame = RgbaImage::new(32, 32);
        for spoke in 0..12 {
            let angle = ((turn + spoke) as f64 * 30.0).to_radians();
            let (dx, dy) = (angle.sin(), -angle.cos());
            let alpha = (40 + spoke * 19) as f64 / 255.0;
            for (x, y, p) in frame.enumerate_pixels_mut() {
                // 4x4 samples of a 3 px round-capped line from radius 8 to 13.
                let mut inside = 0;
                for sample in 0..16 {
                    let (px, py) = (x as f64 + (sample % 4) as f64 / 4.0 + 0.125 - 16.0, y as f64 + (sample / 4) as f64 / 4.0 + 0.125 - 16.0);
                    let along = (px * dx + py * dy).clamp(8.0, 13.0);
                    inside += ((px - dx * along).hypot(py - dy * along) <= 1.5) as u32;
                }
                let cover = inside as f64 / 16.0 * alpha;
                let source = [195.0 * cover, 53.0 * cover, 116.0 * cover, 255.0 * cover];
                for (channel, s) in p.0.iter_mut().zip(source) {
                    *channel = (s + *channel as f64 * (1.0 - cover)).round() as u8;
                }
            }
        }
        frames.push((frame, 70));
    }
    Animation { frames, crop: (0, 0, 32, 32) }
}

pub fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    if !fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= IMAGE_LIMIT) {
        return Err("Choose a local animation smaller than 64 MiB.".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path).map_err(|e| e.to_string())?.take(IMAGE_LIMIT + 1).read_to_end(&mut bytes).map_err(|_| "Cannot read the animation.")?;
    if bytes.len() as u64 > IMAGE_LIMIT {
        return Err("Cannot read the animation.".into());
    }
    Ok(bytes)
}

pub fn decode(bytes: Option<&[u8]>) -> Result<Animation, String> {
    let Some(bytes) = bytes else { return Ok(spinner()) };
    let error = |e: image::ImageError| e.to_string();
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let two = "An animated PNG with at least two complete frames is required.";
        let decoder = PngDecoder::new(Cursor::new(bytes)).map_err(error)?;
        let (width, height) = decoder.dimensions();
        if !decoder.is_apng().map_err(error)? {
            return Err(two.into());
        }
        let frames = frames(decoder.apng().map_err(error)?, (width, height), |ms| ms)?;
        if frames.len() < 2 {
            return Err(two.into());
        }
        if !frames.iter().any(|(pixels, _)| visible(pixels).is_some()) {
            return Err("Animation is empty.".into());
        }
        // An APNG keeps its authored canvas.
        return Ok(Animation { frames, crop: (0, 0, width, height) });
    }
    let frames = match image::guess_format(bytes) {
        // Browsers and Qt play frames shorter than 20 ms at 100 ms.
        Ok(ImageFormat::Gif) => {
            let decoder = GifDecoder::new(Cursor::new(bytes)).map_err(error)?;
            let size = decoder.dimensions();
            frames(decoder, size, |ms| if ms < 20.0 { 100.0 } else { ms })?
        }
        Ok(ImageFormat::WebP) => {
            let decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(error)?;
            let size = decoder.dimensions();
            frames(decoder, size, |ms| ms)?
        }
        _ => return Err("Select an animated GIF, WebP or APNG.".into()),
    };
    let crop = frames.iter().filter_map(|(pixels, _)| visible(pixels)).reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
    match crop {
        Some((x1, y1, x2, y2)) if frames.len() >= 2 => Ok(Animation { frames, crop: (x1, y1, x2 - x1 + 1, y2 - y1 + 1) }),
        _ => Err("The animation must contain at least two frames with visible pixels.".into()),
    }
}
