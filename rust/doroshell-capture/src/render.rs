// SPDX-License-Identifier: GPL-2.0-or-later
//! Screenshot annotation rendering into an RGBA pixel buffer (port of native/capture/render.cpp).
//! The overlay paints with `paint`; export uses `render`.
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub type Point = (i64, i64);
/// Straight (not premultiplied) RGBA.
pub type Color = [u8; 4];

/// Rectangle with Qt's QRect meaning: `right()` and `bottom()` are the last covered column and row.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

impl Rect {
    pub const fn new(x: i64, y: i64, w: i64, h: i64) -> Self {
        Self { x, y, w, h }
    }
    /// Smallest rectangle covering both points, in any order.
    pub fn span(a: Point, b: Point) -> Self {
        let (x, y) = (a.0.min(b.0), a.1.min(b.1));
        // Saturating: far out-of-frame points must clip, not wrap.
        Self::new(x, y, a.0.max(b.0).saturating_sub(x).saturating_add(1), a.1.max(b.1).saturating_sub(y).saturating_add(1))
    }
    pub fn right(&self) -> i64 {
        self.x.saturating_add(self.w) - 1
    }
    pub fn bottom(&self) -> i64 {
        self.y.saturating_add(self.h) - 1
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn contains(&self, p: Point) -> bool {
        !self.is_empty() && p.0 >= self.x && p.0 <= self.right() && p.1 >= self.y && p.1 <= self.bottom()
    }
    pub fn intersects(&self, other: Rect) -> bool {
        !self.intersected(other).is_empty()
    }
    pub fn intersected(&self, other: Rect) -> Rect {
        if self.is_empty() || other.is_empty() {
            return Rect::default();
        }
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let (r, b) = (self.right().min(other.right()), self.bottom().min(other.bottom()));
        if r < x || b < y {
            Rect::default()
        } else {
            Rect::new(x, y, r - x + 1, b - y + 1)
        }
    }
    pub fn united(&self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect::new(x, y, self.right().max(other.right()) - x + 1, self.bottom().max(other.bottom()) - y + 1)
    }
    pub fn adjusted(&self, left: i64, top: i64, right: i64, bottom: i64) -> Rect {
        Rect::new(self.x + left, self.y + top, self.w - left + right, self.h - top + bottom)
    }
    pub fn translated(&self, by: Point) -> Rect {
        Rect::new(self.x + by.0, self.y + by.1, self.w, self.h)
    }
}

/// Opaque RGBA8 pixels, row by row.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, fill: Color) -> Self {
        Self { width, height, data: fill.repeat(width as usize * height as usize) }
    }
    pub fn is_null(&self) -> bool {
        self.width == 0 || self.height == 0
    }
    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.width as i64, self.height as i64)
    }
    fn at(&self, x: i64, y: i64) -> usize {
        (y as usize * self.width as usize + x as usize) * 4
    }
    pub fn pixel(&self, x: i64, y: i64) -> Color {
        let i = self.at(x, y);
        [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
    }
    pub fn set_pixel(&mut self, x: i64, y: i64, color: Color) {
        let i = self.at(x, y);
        self.data[i..i + 4].copy_from_slice(&color);
    }
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let rect = rect.intersected(self.rect());
        for y in rect.y..rect.y + rect.h {
            let i = self.at(rect.x, y);
            for px in self.data[i..i + rect.w as usize * 4].chunks_exact_mut(4) {
                px.copy_from_slice(&color);
            }
        }
    }
    /// The part of `rect` inside the image.
    pub fn copy(&self, rect: Rect) -> Image {
        let rect = rect.intersected(self.rect());
        let mut data = Vec::with_capacity((rect.w * rect.h * 4) as usize);
        for y in rect.y..rect.y + rect.h {
            let i = self.at(rect.x, y);
            data.extend_from_slice(&self.data[i..i + rect.w as usize * 4]);
        }
        Image { width: rect.w as u32, height: rect.h as u32, data }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Select,
    Window,
    Pen,
    Highlight,
    Rectangle,
    Ellipse,
    Arrow,
    Line,
    Text,
    Number,
    Redact,
    Blur,
    Pixelate,
    EditMarks,
}

impl Tool {
    /// Toolbar order.
    pub const ALL: [Tool; 14] = [
        Tool::Select,
        Tool::Window,
        Tool::Pen,
        Tool::Highlight,
        Tool::Rectangle,
        Tool::Ellipse,
        Tool::Arrow,
        Tool::Line,
        Tool::Text,
        Tool::Number,
        Tool::Redact,
        Tool::Blur,
        Tool::Pixelate,
        Tool::EditMarks,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Tool::EditMarks => "Edit marks",
            Tool::Select => "Select",
            Tool::Window => "Window",
            Tool::Pen => "Pen",
            Tool::Highlight => "Highlight",
            Tool::Rectangle => "Rectangle",
            Tool::Ellipse => "Ellipse",
            Tool::Arrow => "Arrow",
            Tool::Line => "Line",
            Tool::Text => "Text",
            Tool::Number => "Number",
            Tool::Redact => "Redact",
            Tool::Blur => "Blur",
            Tool::Pixelate => "Pixelate",
        }
    }
    pub fn is_region_effect(self) -> bool {
        matches!(self, Tool::Blur | Tool::Pixelate)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Font {
    pub family: String,
    pub points: f32,
    pub bold: bool,
    pub italic: bool,
}

impl Default for Font {
    fn default() -> Self {
        Self { family: "sans-serif".into(), points: 10.0, bold: false, italic: false }
    }
}

/// Points are in view (overlay) coordinates; two-point tools use the first and last point.
#[derive(Clone, PartialEq, Debug)]
pub struct Mark {
    pub tool: Tool,
    pub points: Vec<Point>,
    pub text: String,
    pub color: Color,
    pub width: i64,
    /// Text only; absent uses `Style::font`.
    pub font: Option<Font>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Style {
    /// Overlay font: Number stamps and Text marks without their own font.
    pub font: Font,
    /// Dots per inch, so point-sized text has one size on screen and in the export.
    pub dpi_y: i64,
}

impl Default for Style {
    fn default() -> Self {
        Self { font: Font::default(), dpi_y: 96 }
    }
}

/// Downsampled effect tiles keyed by tool, native rectangle and the redactions inside it. Pass one to
/// `paint` to reuse tiles across repaints; `paint` drops tiles the current frame did not use.
pub type EffectCache = BTreeMap<String, Image>;

/// Indices in drawing order: Blur/Pixelate first, then everything else, each group in insertion order.
/// Effects sample the capture with every redaction blacked out and no ink, so ink and redactions stay
/// above them and nothing under a redaction reaches the pixels around it.
pub fn paint_order(marks: &[Mark]) -> Vec<usize> {
    let pick = |effects| (0..marks.len()).filter(move |&i| marks[i].tool.is_region_effect() == effects);
    pick(true).chain(pick(false)).collect()
}

fn span(mark: &Mark) -> Rect {
    Rect::span(mark.points[0], *mark.points.last().unwrap())
}

// ---- text ----

fn database() -> &'static fontdb::Database {
    static FONTS: OnceLock<fontdb::Database> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut fonts = fontdb::Database::new();
        fonts.load_system_fonts();
        fonts
    })
}

/// Installed font families, sorted, for the text dialog.
pub fn font_families() -> Vec<String> {
    let mut names: Vec<String> = database().faces().filter_map(|face| face.families.first().map(|f| f.0.clone())).collect();
    names.sort();
    names.dedup();
    names
}

fn with_face<R>(font: &Font, run: impl FnOnce(&ab_glyph::FontRef) -> R) -> Option<R> {
    let fonts = database();
    let find = |family: fontdb::Family| {
        fonts.query(&fontdb::Query {
            families: &[family],
            weight: if font.bold { fontdb::Weight::BOLD } else { fontdb::Weight::NORMAL },
            stretch: fontdb::Stretch::Normal,
            style: if font.italic { fontdb::Style::Italic } else { fontdb::Style::Normal },
        })
    };
    // fontdb's own "sans-serif" is Arial, which most Linux desktops lack.
    let id = [font.family.as_str(), "Noto Sans", "DejaVu Sans", "Liberation Sans"]
        .into_iter()
        .find_map(|name| find(fontdb::Family::Name(name)))
        .or_else(|| find(fontdb::Family::SansSerif))
        .or_else(|| fonts.faces().next().map(|face| face.id))?;
    let mut run = Some(run);
    fonts.with_face_data(id, |data, index| ab_glyph::FontRef::try_from_slice_and_index(data, index).ok().map(|face| run.take().unwrap()(&face)))?
}

/// Glyphs of one line of `text` at an em size of `pixels`: (ascent, descent, advance) and the positioned glyphs.
fn layout(face: &ab_glyph::FontRef, pixels: f32, text: &str) -> ((f32, f32, f32), Vec<ab_glyph::Glyph>) {
    use ab_glyph::{Font as _, ScaleFont as _};
    // ab_glyph scales by line height, Qt's pixel size is the em square.
    let scale = pixels * face.height_unscaled() / face.units_per_em().unwrap_or(1000.0);
    let scaled = face.as_scaled(scale);
    let (mut x, mut last, mut glyphs) = (0.0, None, Vec::new());
    for c in text.chars().filter(|c| !c.is_control()) {
        let id = scaled.glyph_id(c);
        if let Some(last) = last {
            x += scaled.kern(last, id);
        }
        glyphs.push(id.with_scale_and_position(scale, ab_glyph::point(x, 0.0)));
        x += scaled.h_advance(id);
        last = Some(id);
    }
    ((scaled.ascent(), -scaled.descent(), x), glyphs)
}

/// Rounded (ascent, descent, advance) of `text`, as QFontMetrics reports them.
fn metrics(font: &Font, pixels: f32, text: &str) -> (i64, i64, i64) {
    let (a, d, w) = with_face(font, |face| layout(face, pixels, text).0).unwrap_or((pixels * 0.8, pixels * 0.2, 0.0));
    (a.round() as i64, d.round() as i64, w.round() as i64)
}

fn blend(px: &mut [u8], color: Color, coverage: u32) {
    let a = (color[3] as u32 * coverage + 127) / 255;
    for i in 0..3 {
        px[i] = ((color[i] as u32 * a + px[i] as u32 * (255 - a) + 127) / 255) as u8;
    }
}

/// Draw `text` with its baseline starting at `origin` (native pixels).
fn draw_text(target: &mut Image, font: &Font, pixels: f32, origin: (f32, f32), text: &str, color: Color) {
    use ab_glyph::Font as _;
    with_face(font, |face| {
        for mut glyph in layout(face, pixels, text).1 {
            glyph.position.x += origin.0;
            glyph.position.y += origin.1;
            let Some(outline) = face.outline_glyph(glyph) else { continue };
            let bounds = outline.px_bounds();
            outline.draw(|x, y, coverage| {
                let (x, y) = (bounds.min.x as i64 + x as i64, bounds.min.y as i64 + y as i64);
                if target.rect().contains((x, y)) {
                    let i = target.at(x, y);
                    blend(&mut target.data[i..i + 4], color, (coverage.clamp(0.0, 1.0) * 255.0).round() as u32);
                }
            });
        }
    });
}

/// Pixel size of a point-sized font, so glyphs are as large in the export as on screen.
fn text_font(mark: &Mark, style: &Style) -> (Font, i64) {
    let font = mark.font.clone().unwrap_or_else(|| style.font.clone());
    let pixels = ((font.points * style.dpi_y as f32 / 72.0).round() as i64).max(1);
    (font, pixels)
}

fn stamp_layout(center: Point, label: &str, style: &Style) -> (Font, Rect) {
    let font = Font { bold: true, ..style.font.clone() };
    let (ascent, descent, advance) = metrics(&font, 14.0, label);
    let diameter = (ascent + descent).max(advance) + 10;
    // QRect::moveCenter
    (font, Rect::new(center.0 - (diameter - 1) / 2, center.1 - (diameter - 1) / 2, diameter, diameter))
}

/// Rectangle a mark occupies in view coordinates (used for effects, selection and hit-testing).
pub fn mark_bounds(mark: &Mark, view: Point, style: &Style) -> Rect {
    if mark.points.is_empty() {
        return Rect::default();
    }
    match mark.tool {
        Tool::Blur | Tool::Pixelate => span(mark).intersected(Rect::new(0, 0, view.0, view.1)),
        Tool::Number => stamp_layout(mark.points[0], &mark.text, style).1,
        Tool::Text => {
            let (font, pixels) = text_font(mark, style);
            let (ascent, descent, advance) = metrics(&font, pixels as f32, &mark.text);
            Rect::new(mark.points[0].0, mark.points[0].1 - ascent, advance, ascent + descent)
        }
        _ => {
            let margin = (mark.width + 1) / 2 + if mark.tool == Tool::Arrow { 14 } else { 0 };
            let (xs, ys) = (mark.points.iter().map(|p| p.0), mark.points.iter().map(|p| p.1));
            Rect::span((xs.clone().min().unwrap(), ys.clone().min().unwrap()), (xs.max().unwrap(), ys.max().unwrap())).adjusted(-margin, -margin, margin, margin)
        }
    }
}

// ---- effects ----

/// View rectangle -> native pixels, rounded outwards so no pixel under the box is left partly covered.
/// 64-bit products: coordinate * image width overflows 32 bits beyond ~46000 px.
fn raw_rect(area: Rect, image: Point, view: Point) -> Rect {
    let area = area.intersected(Rect::new(0, 0, view.0, view.1));
    if area.is_empty() {
        return Rect::default();
    }
    let (left, top) = (area.x * image.0 / view.0, area.y * image.1 / view.1);
    let right = ((area.right() + 1) * image.0 + view.0 - 1) / view.0;
    let bottom = ((area.bottom() + 1) * image.1 + view.1 - 1) / view.1;
    Rect::new(left, top, right - left, bottom - top)
}

/// For each of `to` output cells, the first input cell and the share of each input cell it averages.
fn shares(from: usize, to: usize) -> Vec<(usize, Vec<f64>)> {
    (0..to)
        .map(|i| {
            let (start, end) = (i as f64 * from as f64 / to as f64, (i + 1) as f64 * from as f64 / to as f64);
            let first = start.floor() as usize;
            let weights = (first..from).take_while(|&s| (s as f64) < end).map(|s| (end.min(s as f64 + 1.0) - start.max(s as f64)).max(0.0)).collect();
            (first, weights)
        })
        .collect()
}

/// Area average, the equivalent of Qt's smooth downscale.
fn shrink(source: &Image, width: usize, height: usize) -> Image {
    let (columns, rows) = (shares(source.width as usize, width), shares(source.height as usize, height));
    let mut out = Image::new(width as u32, height as u32, [0, 0, 0, 255]);
    for (j, (top, row_weights)) in rows.iter().enumerate() {
        for (i, (left, column_weights)) in columns.iter().enumerate() {
            let (mut sum, mut total) = ([0.0; 3], 0.0);
            for (dy, wy) in row_weights.iter().enumerate() {
                for (dx, wx) in column_weights.iter().enumerate() {
                    let at = source.at((left + dx) as i64, (top + dy) as i64);
                    for c in 0..3 {
                        sum[c] += source.data[at + c] as f64 * wx * wy;
                    }
                    total += wx * wy;
                }
            }
            let at = out.at(i as i64, j as i64);
            for c in 0..3 {
                out.data[at + c] = (sum[c] / total).round() as u8;
            }
        }
    }
    out
}

/// Stretch `samples` over `raw` in `target`: bilinear for Blur, flat blocks for Pixelate.
fn enlarge(target: &mut Image, raw: Rect, samples: &Image, smooth: bool) {
    let (sw, sh) = (samples.width as i64, samples.height as i64);
    // Sample position of a destination cell centre, as (first sample, second sample, weight of the second).
    let place = |i: i64, size: i64, count: i64| {
        if !smooth {
            let at = i * count / size;
            return (at, at, 0.0);
        }
        let u = ((i as f64 + 0.5) * count as f64 / size as f64 - 0.5).clamp(0.0, (count - 1) as f64);
        let first = u.floor() as i64;
        (first, (first + 1).min(count - 1), u - first as f64)
    };
    for y in 0..raw.h {
        let (y0, y1, ty) = place(y, raw.h, sh);
        for x in 0..raw.w {
            let (x0, x1, tx) = place(x, raw.w, sw);
            let at = target.at(raw.x + x, raw.y + y);
            let corners = [samples.at(x0, y0), samples.at(x1, y0), samples.at(x0, y1), samples.at(x1, y1)];
            for c in 0..3 {
                let value = |i: usize| samples.data[corners[i] + c] as f64;
                let (top, bottom) = (value(0) + (value(1) - value(0)) * tx, value(2) + (value(3) - value(2)) * tx);
                target.data[at + c] = (top + (bottom - top) * ty).round() as u8;
            }
            target.data[at + 3] = 255;
        }
    }
}

/// `masks` are the native rectangles of every Redact mark. Samples are taken from the capture with those
/// blacked out, so nothing under a redaction can reach the pixels around it through a blur or pixelate.
/// Returns the cache key, which names the tool, the rectangle and the redactions inside it.
fn draw_effect(target: &mut Image, capture: &Image, tool: Tool, raw: Rect, masks: &[Rect], cache: Option<&mut EffectCache>) -> String {
    let mut key = tool.name().to_string();
    let mut hidden = Vec::new();
    for part in std::iter::once(&raw).chain(masks) {
        let part = part.intersected(raw);
        if part.is_empty() {
            continue;
        }
        key += &format!("{},{},{},{};", part.x, part.y, part.w, part.h);
        hidden.push(part.translated((-raw.x, -raw.y)));
    }
    hidden.remove(0); // the first entry was the effect rectangle itself
    let make = || {
        let pitch = if tool == Tool::Blur { 6 } else { 12 };
        let mut source = capture.copy(raw);
        for part in &hidden {
            source.fill_rect(*part, [0, 0, 0, 255]);
        }
        shrink(&source, ((raw.w + pitch - 1) / pitch) as usize, ((raw.h + pitch - 1) / pitch) as usize)
    };
    match cache {
        Some(cache) => enlarge(target, raw, cache.entry(key.clone()).or_insert_with(make), tool == Tool::Blur),
        None => enlarge(target, raw, &make(), tool == Tool::Blur),
    }
    key
}

// ---- ink ----

/// Fill an anti-aliased path with `color`. Coverage comes from tiny-skia; the blend is ours, so full
/// coverage with an opaque colour gives exactly that colour.
fn fill(target: &mut Image, path: &tiny_skia::Path, color: Color) {
    let bounds = path.bounds();
    let area = Rect::new(bounds.left().floor() as i64 - 1, bounds.top().floor() as i64 - 1, bounds.width().ceil() as i64 + 3, bounds.height().ceil() as i64 + 3)
        .intersected(target.rect());
    let Some(mut mask) = tiny_skia::Mask::new(area.w.max(0) as u32, area.h.max(0) as u32) else { return };
    mask.fill_path(path, tiny_skia::FillRule::Winding, true, tiny_skia::Transform::from_translate(-area.x as f32, -area.y as f32));
    for (row, line) in mask.data().chunks_exact(area.w as usize).enumerate() {
        let start = target.at(area.x, area.y + row as i64);
        for (px, &coverage) in target.data[start..start + line.len() * 4].chunks_exact_mut(4).zip(line) {
            if coverage != 0 {
                blend(px, color, coverage as u32);
            }
        }
    }
}

/// `scale` maps view coordinates onto the target. The pen is cosmetic: its width is in target pixels.
fn draw_mark(target: &mut Image, mark: &Mark, style: &Style, scale: (f64, f64)) {
    use tiny_skia::PathBuilder;
    let at = |p: Point| ((p.0 as f64 * scale.0) as f32, (p.1 as f64 * scale.1) as f32);
    let (first, last) = (mark.points[0], *mark.points.last().unwrap());
    let stroke = |target: &mut Image, lines: &[&[Point]]| {
        let mut path = PathBuilder::new();
        for line in lines {
            let mut points = line.to_vec();
            points.dedup();
            if let [dot] = points[..] {
                // A round cap with no length.
                if let Some(cap) = PathBuilder::from_circle(at(dot).0, at(dot).1, mark.width as f32 / 2.0) {
                    fill(target, &cap, mark.color);
                }
                continue;
            }
            for (i, p) in points.into_iter().enumerate() {
                let (x, y) = at(p);
                if i == 0 {
                    path.move_to(x, y)
                } else {
                    path.line_to(x, y)
                }
            }
        }
        let Some(path) = path.finish() else { return };
        let pen = tiny_skia::Stroke { width: mark.width as f32, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
        if let Some(outline) = path.stroke(&pen, 1.0) {
            fill(target, &outline, mark.color);
        }
    };
    // Qt draws a QRect outline one past its last column and row.
    let (left, top) = at((first.0.min(last.0), first.1.min(last.1)));
    let (right, bottom) = at((first.0.max(last.0) + 1, first.1.max(last.1) + 1));
    let outline = |target: &mut Image, shape: Option<tiny_skia::Path>| {
        let pen = tiny_skia::Stroke { width: mark.width as f32, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
        if let Some(path) = shape.and_then(|shape| shape.stroke(&pen, 1.0)) {
            fill(target, &path, mark.color);
        }
    };
    match mark.tool {
        Tool::Line => stroke(target, &[&[first, last]]),
        Tool::Number => {
            let (font, circle) = stamp_layout(first, &mark.text, style);
            let (x, y) = at((circle.x, circle.y));
            let (w, h) = ((circle.w as f64 * scale.0) as f32, (circle.h as f64 * scale.1) as f32);
            if let Some(disc) = tiny_skia::Rect::from_xywh(x, y, w, h).and_then(PathBuilder::from_oval) {
                fill(target, &disc, mark.color);
            }
            // Choose the higher-contrast black or white label (sRGB luminance).
            let linear = |v: u8| {
                let v = v as f32 / 255.0;
                if v > 0.04045 {
                    ((v + 0.055) / 1.055).powf(2.4)
                } else {
                    v / 12.92
                }
            };
            let light = 0.2126 * linear(mark.color[0]) + 0.7152 * linear(mark.color[1]) + 0.0722 * linear(mark.color[2]);
            let ink = if light > 0.179 { [0, 0, 0, 255] } else { [255, 255, 255, 255] };
            let pixels = 14.0 * scale.1 as f32;
            let (ascent, descent, advance) = with_face(&font, |face| layout(face, pixels, &mark.text).0).unwrap_or_default();
            draw_text(target, &font, pixels, (x + (w - advance) / 2.0, y + (h - ascent - descent) / 2.0 + ascent), &mark.text, ink);
        }
        Tool::Rectangle => outline(target, tiny_skia::Rect::from_ltrb(left, top, right, bottom).map(PathBuilder::from_rect)),
        Tool::Ellipse => outline(target, tiny_skia::Rect::from_ltrb(left, top, right, bottom).and_then(PathBuilder::from_oval)),
        Tool::Text => {
            let (font, pixels) = text_font(mark, style);
            draw_text(target, &font, pixels as f32 * scale.1 as f32, at(first), &mark.text, mark.color);
        }
        Tool::Arrow => {
            let angle = ((first.1 - last.1) as f64).atan2((first.0 - last.0) as f64);
            let barb = |offset: f64| (last.0 + (14.0 * (angle + offset).cos()).round() as i64, last.1 + (14.0 * (angle + offset).sin()).round() as i64);
            stroke(target, &[&[first, last], &[last, barb(-0.5)], &[last, barb(0.5)]]);
        }
        _ => stroke(target, &[&mark.points]),
    }
}

/// Draw every mark onto `target`, which has the capture's size. `view` is the overlay size the mark
/// coordinates refer to.
pub fn paint(target: &mut Image, capture: &Image, view: Point, marks: &[Mark], style: &Style, mut cache: Option<&mut EffectCache>) {
    if capture.is_null() || view.0 <= 0 || view.1 <= 0 {
        return;
    }
    let size = (capture.width as i64, capture.height as i64);
    let scale = (size.0 as f64 / view.0 as f64, size.1 as f64 / view.1 as f64);
    let masks: Vec<Rect> = marks.iter().filter(|m| m.tool == Tool::Redact && !m.points.is_empty()).map(|m| raw_rect(span(m), size, view)).collect();
    let mut used = Vec::new();
    for index in paint_order(marks) {
        let mark = &marks[index];
        if mark.points.is_empty() {
            continue;
        }
        if mark.tool.is_region_effect() {
            let raw = raw_rect(span(mark), size, view);
            if !raw.is_empty() {
                used.push(draw_effect(target, capture, mark.tool, raw, &masks, cache.as_deref_mut()));
            }
        } else if mark.tool == Tool::Redact {
            // Whole native pixels, no antialiasing: a redaction never leaves a half-covered edge.
            target.fill_rect(raw_rect(span(mark), size, view), [0, 0, 0, 255]);
        } else {
            draw_mark(target, mark, style, scale);
        }
    }
    if let Some(cache) = cache {
        // Keep only this frame's tiles, so dragging a mark cannot grow the cache.
        cache.retain(|key, _| used.contains(key));
    }
}

/// The image that leaves the editor: capture at native resolution with marks applied, cut to `crop`
/// (native pixels; None keeps everything). `view` None means the overlay is shown 1:1.
pub fn render(capture: &Image, marks: &[Mark], view: Option<Point>, crop: Option<Rect>, style: &Style) -> Image {
    let mut result = capture.clone();
    paint(&mut result, capture, view.unwrap_or((capture.width as i64, capture.height as i64)), marks, style, None);
    match crop {
        Some(crop) if !crop.is_empty() => result.copy(crop),
        _ => result,
    }
}

/// Edit history: each entry is one mark slot before and after. None before = added, after = deleted.
#[derive(Default)]
pub struct History {
    undone: Vec<Change>,
    done: Vec<Change>,
}

struct Change {
    index: usize,
    before: Option<Mark>,
    after: Option<Mark>,
}

impl History {
    fn replace(marks: &mut Vec<Mark>, index: usize, from: &Option<Mark>, to: &Option<Mark>) {
        match (from, to) {
            (None, Some(to)) => marks.insert(index, to.clone()),
            (_, None) => drop(marks.remove(index)),
            (Some(_), Some(to)) => marks[index] = to.clone(),
        }
    }
    /// Apply `after` to slot `index` and remember it. No-ops (before == after) are not recorded.
    pub fn apply(&mut self, marks: &mut Vec<Mark>, index: usize, after: Option<Mark>) {
        let before = marks.get(index).cloned();
        if before == after || index > marks.len() {
            return;
        }
        Self::replace(marks, index, &before, &after);
        self.done.push(Change { index, before, after });
        self.undone.clear();
    }
    pub fn undo(&mut self, marks: &mut Vec<Mark>) -> bool {
        let Some(change) = self.done.pop() else { return false };
        Self::replace(marks, change.index, &change.after, &change.before);
        self.undone.push(change);
        true
    }
    pub fn redo(&mut self, marks: &mut Vec<Mark>) -> bool {
        let Some(change) = self.undone.pop() else { return false };
        Self::replace(marks, change.index, &change.before, &change.after);
        self.done.push(change);
        true
    }
    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }
}

/// PNG bytes (8-bit RGB: captures are opaque).
pub fn encode_png(image: &Image) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, image.width, image.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    let rgb: Vec<u8> = image.data.chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]).collect();
    writer.write_image_data(&rgb)?;
    writer.finish()?;
    Ok(bytes)
}
