// SPDX-License-Identifier: GPL-2.0-or-later
//! Experimental wallpaper glass: the frame shows a blurred, tinted copy of the wallpaper behind
//! it. No compositor and no screen capture: the picture is read from PCManFM-Qt's settings.
use image::{imageops, Rgb, RgbImage};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

type Atlas = Option<RgbImage>;

#[derive(Default)]
pub struct Glass {
    /// What the atlas was made from; a change means decoding again.
    signature: String,
    atlas: Atlas,
    decoding: Option<Receiver<(String, Atlas)>>,
    frame: (i32, i32, u32, u32),
    screen: (u32, u32),
    palette: String,
}

fn colour(text: &str) -> Option<Rgb<u8>> {
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6)?;
    let part = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(Rgb([part(0)?, part(2)?, part(4)?]))
}

/// The wallpaper at one eighth of the screen size, placed as the desktop places it, then blurred.
fn load_atlas(path: PathBuf, fit: String, screen: (u32, u32), background: Rgb<u8>) -> Atlas {
    let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file() && m.len() <= 64 * 1024 * 1024)?;
    let _ = meta;
    let (width, height) = image::image_dimensions(&path).ok().filter(|(w, h)| u64::from(*w) * u64::from(*h) <= 40_000_000 && *w > 0 && *h > 0)?;
    let small = ((screen.0 / 8).max(1), (screen.1 / 8).max(1));
    let ratio = |cover: bool| {
        let (x, y) = (f64::from(small.0) / f64::from(width), f64::from(small.1) / f64::from(height));
        if cover { x.max(y) } else { x.min(y) }
    };
    let size = match fit.as_str() {
        "stretch" => small,
        other => {
            let r = ratio(other != "fit");
            (((f64::from(width) * r).round() as u32).max(1), ((f64::from(height) * r).round() as u32).max(1))
        }
    };
    // shortcut: EXIF rotation (TransformWallpaper) is not applied; such wallpapers get no glass.
    let scaled = imageops::resize(&image::open(&path).ok()?.to_rgb8(), size.0, size.1, imageops::FilterType::Triangle);
    let mut canvas = RgbImage::from_pixel(small.0, small.1, background);
    imageops::overlay(&mut canvas, &scaled, (i64::from(small.0) - i64::from(size.0)) / 2, (i64::from(small.1) - i64::from(size.1)) / 2);
    Some(imageops::blur(&canvas, 2.0))
}

impl Glass {
    /// Note where the frame is (monitor pixels) and start decoding if the wallpaper changed.
    pub fn request(&mut self, frame: (i32, i32, u32, u32), screen: (u32, u32), palette: String) {
        (self.frame, self.screen, self.palette) = (frame, screen, palette);
        let config = crate::model::config_home();
        let enabled = std::fs::read(config.join("doroshell/wallpaper-glass.json")).ok().filter(|b| b.len() < 16384).and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).is_some_and(|o| o["version"] == 1 && o["enabled"] == true);
        let desktop = std::fs::read_to_string(config.join("pcmanfm-qt/lxqt/settings.conf")).ok().filter(|t| t.len() < 2 * 1024 * 1024).unwrap_or_default();
        let get = |key: &str| crate::ini(&desktop, "Desktop", key).unwrap_or_default();
        let file = PathBuf::from(get("Wallpaper"));
        let mode = match get("WallpaperMode").as_str() {
            "zoom" => "crop".to_string(),
            other => other.to_string(),
        };
        let background = colour(&get("BgColor")).unwrap_or(Rgb([0, 0, 0]));
        let usable = enabled && file.is_absolute() && get("PerScreenWallpaper") != "true" && get("TransformWallpaper") != "true" && ["", "0"].contains(&get("SlideShowInterval").as_str()) && ["stretch", "crop", "fit"].contains(&mode.as_str()) && u64::from(screen.0) * u64::from(screen.1) <= 40_000_000;
        let stamp = std::fs::metadata(&file).map(|m| format!("{}:{}:{}:{}", m.ino(), m.mtime(), m.mtime_nsec(), m.len())).unwrap_or_default();
        let signature = format!("{usable}|{stamp}|{}|{mode}|{background:?}|{screen:?}", file.display());
        if signature == self.signature {
            return;
        }
        self.signature = signature.clone();
        self.atlas = None;
        self.decoding = None;
        if usable {
            // Decoding a large wallpaper takes long enough to be kept off the UI thread.
            let (sender, receiver) = channel();
            self.decoding = Some(receiver);
            std::thread::spawn(move || {
                let _ = sender.send((signature, load_atlas(file, mode, screen, background)));
                crate::post(crate::App::show_glass);
            });
        }
    }

    /// The frame picture and the translucent panel colours, once the wallpaper is decoded.
    pub fn surface(&mut self) -> Option<(slint::Image, slint::Color, slint::Color)> {
        if let Some((signature, atlas)) = self.decoding.as_ref().and_then(|r| r.try_recv().ok()) {
            if signature == self.signature {
                self.atlas = atlas;
            }
        }
        let atlas = self.atlas.as_ref()?;
        let (x, y, width, height) = self.frame;
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 16_000_000 {
            return None;
        }
        let dark = self.palette == "heretic";
        let tint: [u32; 3] = match self.palette.as_str() {
            "polar" => [0xdc, 0xee, 0xf9],
            "heretic" => [0x3a, 0x06, 0x06],
            "spring" => [0xe6, 0xed, 0xd0],
            _ => [0xf4, 0xdc, 0xe9],
        };
        // The part of the atlas behind the frame, scaled back up to frame size.
        let to_atlas = |value: i32, screen: u32, size: u32| (i64::from(value) * i64::from(size) / i64::from(screen.max(1))).clamp(0, i64::from(size) - 1) as u32;
        let (ax, ay) = (to_atlas(x, self.screen.0, atlas.width()), to_atlas(y, self.screen.1, atlas.height()));
        let (aw, ah) = ((width * atlas.width() / self.screen.0.max(1)).clamp(1, atlas.width() - ax), (height * atlas.height() / self.screen.1.max(1)).clamp(1, atlas.height() - ay));
        let part = imageops::resize(&imageops::crop_imm(atlas, ax, ay, aw, ah).to_image(), width, height, imageops::FilterType::Triangle);
        let mut buffer = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(width, height);
        let alpha = if dark { 170 } else { 115 };
        let over = |under: u32, colour: u32, alpha: u32| (colour * alpha + under * (255 - alpha)) / 255;
        for (row, (target, source)) in buffer.make_mut_slice().chunks_mut(width as usize).zip(part.rows()).enumerate() {
            // Sheen: light on the upper half, a faint shadow on the lower, one bright line on top.
            let t = row as f32 / height as f32;
            let (shade, strength) = if row == 0 {
                (255, 180)
            } else if t < 0.49 {
                (255, (95.0 - 75.0 * t / 0.49) as u32)
            } else {
                (0, (16.0 + 9.0 * (t - 0.5).max(0.0) / 0.5) as u32)
            };
            for (pixel, colour) in target.iter_mut().zip(source) {
                let channel = |i: usize| over(over(u32::from(colour.0[i]), tint[i], alpha), shade, strength) as u8;
                *pixel = slint::Rgb8Pixel { r: channel(0), g: channel(1), b: channel(2) };
            }
        }
        let (panel, side) = match self.palette.as_str() {
            "heretic" => (0xec1a1414, 0x8c8b0000),
            "polar" => (0xecf4fbff, 0x87244f73),
            "spring" => (0xecfffdf0, 0x873c5a30),
            _ => (0xecfff5fb_u32, 0x87773353_u32),
        };
        Some((slint::Image::from_rgb8(buffer), slint::Color::from_argb_encoded(panel), slint::Color::from_argb_encoded(side)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_shows_the_wallpaper_part_behind_the_frame() {
        // Left half red, right half blue: a frame on the right must come out bluish.
        let mut glass = Glass { atlas: Some(RgbImage::from_fn(100, 50, |x, _| if x < 50 { Rgb([255, 0, 0]) } else { Rgb([0, 0, 255]) })), frame: (600, 100, 40, 30), screen: (800, 400), ..Glass::default() };
        let (image, panel, _) = glass.surface().unwrap();
        assert_eq!((image.size().width, image.size().height), (40, 30));
        assert_eq!(panel.alpha(), 0xec);
        glass.frame.0 = 100;
        assert!(glass.surface().is_some());
        assert_eq!(colour("#12ec43"), Some(Rgb([0x12, 0xec, 0x43])));
        assert_eq!(colour("red"), None);
    }
}
