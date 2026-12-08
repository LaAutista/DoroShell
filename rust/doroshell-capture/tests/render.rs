// SPDX-License-Identifier: GPL-2.0-or-later
//! Pixel tests on the exported image: every case of native/capture/render_test.cpp.
use doroshell_capture::render::*;

const INK: Color = [0xf0, 0x47, 0x61, 255];
const BLACK: Color = [0, 0, 0, 255];
const WHITE: Color = [255, 255, 255, 255];

fn mark(tool: Tool, a: Point, b: Point) -> Mark {
    Mark { tool, points: vec![a, b], text: String::new(), color: INK, width: 3, font: None }
}
fn colored(tool: Tool, a: Point, b: Point, color: Color, width: i64) -> Mark {
    Mark { color, width, ..mark(tool, a, b) }
}
fn gray(v: u8) -> Color {
    [v, v, v, 255]
}
fn pattern(width: u32, height: u32) -> Image {
    let mut image = Image::new(width, height, BLACK);
    for y in 0..height as i64 {
        for x in 0..width as i64 {
            image.set_pixel(x, y, [((x * 37 + y * 11) % 256) as u8, ((x * 5 + y * 53) % 256) as u8, ((x * 91 + y * 7) % 256) as u8, 255]);
        }
    }
    image
}
fn all_black(image: &Image, area: Rect) -> bool {
    (area.y..=area.bottom()).all(|y| (area.x..=area.right()).all(|x| image.pixel(x, y) == BLACK))
}
fn draw(image: &Image, marks: &[Mark]) -> Image {
    render(image, marks, None, None, &Style::default())
}
fn scaled(image: &Image, marks: &[Mark], view: Point, crop: Option<Rect>) -> Image {
    render(image, marks, Some(view), crop, &Style::default())
}

#[test]
fn scaled_effects_crop_and_history() {
    let mut image = Image::new(60, 45, BLACK);
    for y in 0..45 {
        for x in 0..60 {
            image.set_pixel(x, y, gray(32 + 128 * (x % 2) as u8));
        }
    }
    let view = (40, 30); // overlay shown at 2/3 of native size
    let expected = |rect: Rect| {
        let mut result = image.clone();
        result.fill_rect(rect, gray(96));
        result
    };
    let (original, moved, crop) = (Rect::new(52, 37, 8, 8), Rect::new(0, 0, 8, 8), Rect::new(3, 5, 24, 12));
    for tool in [Tool::Blur, Tool::Pixelate] {
        let mut marks = Vec::new();
        let mut history = History::default();
        history.apply(&mut marks, 0, Some(mark(tool, (39, 29), (35, 25))));
        assert!(scaled(&image, &marks, view, None) == expected(original), "effect covers whole native pixels at the scaled edge");
        history.apply(&mut marks, 0, Some(mark(tool, (0, 0), (4, 4))));
        assert_eq!(mark_bounds(&marks[0], view, &Style::default()), Rect::new(0, 0, 5, 5), "moved effect bounds");
        assert!(scaled(&image, &marks, view, None) == expected(moved), "moved effect");
        assert!(scaled(&image, &marks, view, Some(crop)) == expected(moved).copy(crop), "cropped export");
        history.apply(&mut marks, 0, None);
        assert!(marks.is_empty() && scaled(&image, &marks, view, Some(crop)) == image.copy(crop), "deleted effect leaves the capture untouched");
        for (undo, rect) in [(true, moved), (true, original), (false, moved), (false, Rect::default())] {
            assert!(if undo { history.undo(&mut marks) } else { history.redo(&mut marks) }, "history step available");
            assert!(scaled(&image, &marks, view, Some(crop)) == expected(rect).copy(crop), "exported pixels follow undo and redo");
        }
        assert!(!history.can_redo() && history.can_undo(), "history ends");
    }
}

#[test]
fn interpolation_stacking_and_tiny_regions() {
    let mut image = Image::new(40, 20, [255, 0, 255, 255]);
    for y in 0..12 {
        for x in 0..24 {
            image.set_pixel(x, y, gray(if x < 12 { 40 } else { 200 }));
        }
    }
    let mut marks = Vec::new();
    let mut history = History::default();
    let add = |marks: &mut Vec<Mark>, history: &mut History, m: Mark| history.apply(marks, marks.len(), Some(m));
    // One native pixel at the corner cannot draw in samples from outside it.
    add(&mut marks, &mut history, mark(Tool::Blur, (39, 19), (39, 19)));
    add(&mut marks, &mut history, mark(Tool::Pixelate, (39, 19), (45, 25)));
    assert!(draw(&image, &marks) == image, "corner effects stay inside the image");
    let (a, b) = ((2, 2), (23, 11));
    add(&mut marks, &mut history, mark(Tool::Redact, (4, 3), (7, 7)));
    add(&mut marks, &mut history, mark(Tool::Blur, a, b));
    let blurred = draw(&image, &marks);
    assert_eq!(blurred.pixel(5, 5), BLACK, "a later blur does not cover an earlier redaction");
    assert!(blurred.pixel(12, 5)[0] > 40 && blurred.pixel(12, 5)[0] < 200, "blur interpolates");
    add(&mut marks, &mut history, mark(Tool::Pixelate, a, b));
    let pixelated = draw(&image, &marks);
    assert_eq!(pixelated.pixel(13, 5), gray(200), "pixelate keeps hard blocks");
    assert_eq!(pixelated.pixel(8, 5), pixelated.pixel(11, 5), "one block, one colour");
    assert!(pixelated != blurred && pixelated.pixel(24, 5) == image.pixel(24, 5), "pixelate replaces blur and stays in its box");
    assert!(history.undo(&mut marks) && draw(&image, &marks) == blurred, "undo restores the blurred export exactly");
    add(&mut marks, &mut history, mark(Tool::Redact, (15, 5), (16, 6)));
    assert!(!history.can_redo() && draw(&image, &marks).pixel(15, 5) == BLACK, "new edit clears redo");
}

// The property that matters for what leaves the editor: a solid redaction is opaque black in every
// order, and effects never sample ink or redactions (they would smear them into neighbours).
#[test]
fn redaction_and_effect_order() {
    let image = pattern(64, 48);
    let green = [0, 255, 0, 255];
    let redact = mark(Tool::Redact, (20, 12), (39, 27));
    let blur = mark(Tool::Blur, (10, 6), (53, 39));
    let pixelate = mark(Tool::Pixelate, (16, 10), (47, 31));
    let frame = colored(Tool::Rectangle, (14, 8), (50, 36), green, 3);
    let secret = Rect::new(20, 12, 20, 16);
    let orders = [
        vec![redact.clone(), blur.clone(), pixelate.clone(), frame.clone()],
        vec![blur.clone(), pixelate.clone(), redact.clone(), frame.clone()],
        vec![frame.clone(), pixelate.clone(), redact.clone(), blur.clone()],
        vec![pixelate.clone(), frame.clone(), blur.clone(), redact.clone()],
    ];
    assert_eq!(paint_order(&orders[2]), [1, 3, 0, 2], "effects first, each group in insertion order");
    for marks in &orders {
        let without_ink: Vec<Mark> = marks.iter().filter(|m| m.tool != Tool::Rectangle).cloned().collect();
        let (out, effects_only) = (draw(&image, marks), draw(&image, &without_ink));
        assert!(all_black(&out, secret), "redaction is solid black in every order");
        assert_eq!(out.pixel(14, 20), green, "ink stays above effects in every order");
        // Away from the ink, the result is exactly what the same marks give without the ink.
        assert!(out.pixel(11, 20) == effects_only.pixel(11, 20) && out.pixel(44, 30) == effects_only.pixel(44, 30), "ink is never part of an effect sample");
        assert!(out.pixel(2, 2) == image.pixel(2, 2) && out.pixel(60, 44) == image.pixel(60, 44), "outside every mark is untouched");
    }
    // Blur over Pixelate and Pixelate over Blur differ only by which effect was added last.
    assert_eq!(draw(&image, &[blur.clone(), pixelate.clone()]).pixel(30, 30), draw(&image, &[pixelate]).pixel(30, 30), "later effect replaces the earlier one");
    // The same redaction survives a scaled overlay and a crop.
    let out = scaled(&image, &[blur, mark(Tool::Redact, (10, 6), (19, 13))], (32, 24), Some(Rect::new(16, 8, 40, 32)));
    assert!((out.width, out.height) == (40, 32) && all_black(&out, Rect::new(4, 4, 20, 16)), "scaled, cropped redaction is solid");
}

// What the overlay does on screen and on export when it keeps one EffectCache for a capture.
fn export_with(cache: &mut EffectCache, capture: &Image, marks: &[Mark], view: Point) -> Image {
    let mut result = capture.clone();
    paint(&mut result, capture, view, marks, &Style::default(), Some(cache));
    result
}

// Two captures that differ only under a redaction must export identically everywhere: nothing
// hidden may reach the pixels around it through a blur, a pixelate, a scaled edge or a reused cache.
#[test]
fn redaction_differential() {
    let size = (96i64, 60i64);
    let (a, b) = ((21i64, 9i64), (41i64, 25i64)); // odd view coordinates: fractional native edges at 1.5x
    for view in [(64, 40), size] {
        // Native pixels the redaction must cover, worked out independently: floor/ceil of the scaled box.
        let (sx, sy) = (size.0 as f64 / view.0 as f64, size.1 as f64 / view.1 as f64);
        let hidden = Rect::span(
            ((a.0 as f64 * sx).floor() as i64, (a.1 as f64 * sy).floor() as i64),
            (((b.0 + 1) as f64 * sx).ceil() as i64 - 1, ((b.1 + 1) as f64 * sy).ceil() as i64 - 1),
        );
        let plain = pattern(96, 60);
        let mut secret = plain.clone();
        for y in hidden.y..=hidden.bottom() {
            for x in hidden.x..=hidden.right() {
                secret.set_pixel(x, y, [255 - plain.pixel(x, y)[0], ((x * 113 + y * 29) % 256) as u8, if (x + y) % 2 == 1 { 255 } else { 0 }, 255]);
            }
        }
        let redact = mark(Tool::Redact, a, b);
        let across = mark(Tool::Blur, (8, 3), (55, 33));
        let overlap = mark(Tool::Pixelate, (30, 15), (60, 36));
        let inside = mark(Tool::Blur, (25, 12), (35, 20));
        let touching = mark(Tool::Pixelate, (42, 9), (50, 25));
        let pen = mark(Tool::Line, (2, 2), (60, 38));
        assert!(scaled(&plain, &[across.clone()], view, None) != scaled(&secret, &[across.clone()], view, None), "the two captures really differ without the redaction");
        let cases = [
            vec![across.clone(), redact.clone()],
            vec![redact.clone(), across.clone()],
            vec![redact.clone(), overlap.clone()],
            vec![across.clone(), overlap.clone(), redact.clone(), pen.clone()],
            vec![inside.clone(), redact.clone()],
            vec![touching.clone(), redact.clone()],
            vec![pen, overlap.clone(), redact.clone(), across.clone(), inside, touching],
        ];
        let crop = Some(Rect::new(10, 5, 70, 40));
        for marks in &cases {
            let (one, two) = (scaled(&plain, marks, view, None), scaled(&secret, marks, view, None));
            assert!(one == two, "exports differ outside a solid redaction");
            if marks.last().unwrap().tool != Tool::Line {
                // ink added after a redaction is drawn over it
                assert!(all_black(&one, hidden), "every native pixel under the redaction is black");
            }
            assert!(scaled(&plain, marks, view, crop) == scaled(&secret, marks, view, crop), "cropped exports differ");
            let (mut first, mut second) = (EffectCache::new(), EffectCache::new());
            assert!(export_with(&mut first, &plain, marks, view) == one && export_with(&mut second, &secret, marks, view) == one, "cached paint matches export");
            assert!(export_with(&mut second, &secret, marks, view) == one, "a warm cache gives the same pixels");
        }
        // One cache for one capture while the mask is moved, deleted and put back.
        let mut cache = EffectCache::new();
        let moved_mask = mark(Tool::Redact, (4, 28), (18, 36));
        let with = |mask: Option<&Mark>| [across.clone(), overlap.clone()].into_iter().chain(mask.cloned()).collect::<Vec<_>>();
        let masked = export_with(&mut cache, &secret, &with(Some(&redact)), view);
        assert!(masked == scaled(&secret, &with(Some(&redact)), view, None) && cache.len() == 2, "cache holds this frame's tiles");
        let moved = export_with(&mut cache, &secret, &with(Some(&moved_mask)), view);
        assert!(moved == scaled(&secret, &with(Some(&moved_mask)), view, None) && moved != masked, "moving the mask re-samples the effects");
        assert!(export_with(&mut cache, &secret, &with(None), view) == scaled(&secret, &with(None), view, None), "deleting the mask restores the unmasked effect");
        assert!(export_with(&mut cache, &secret, &with(Some(&redact)), view) == masked && cache.len() == 2, "restoring the mask cannot reuse an unmasked tile");
        assert!(export_with(&mut cache, &secret, &[redact.clone()], view) == scaled(&secret, &[redact], view, None) && cache.is_empty(), "unused tiles are dropped");
    }
}

// Scaled rectangle math on frames wide enough that coordinate * width does not fit in 32 bits.
#[test]
fn ultrawide_frames() {
    let mut image = Image::new(50000, 4, BLACK);
    for y in 0..4 {
        for x in 0..50000 {
            image.set_pixel(x, y, gray(if x % 2 == 1 { 0xa0 } else { 0x20 }));
        }
    }
    let untouched_left_of = |out: &Image, limit: i64| [0, 1, 20000, 42949, 42950, limit - 2, limit - 1].into_iter().all(|x| out.pixel(x, 2) == image.pixel(x, 2));
    let out = draw(&image, &[mark(Tool::Blur, (49990, 0), (49999, 3))]);
    assert!(untouched_left_of(&out, 49990) && out.pixel(49995, 2) != image.pixel(49995, 2) && out.pixel(49999, 2) != image.pixel(49999, 2), "blur lands at the far edge");
    let out = scaled(&image, &[mark(Tool::Redact, (24990, 0), (30000, 9))], (25000, 2), None);
    assert!(untouched_left_of(&out, 49980) && all_black(&out, Rect::new(49980, 0, 20, 4)), "scaled redaction lands at the far edge and is clipped to the frame");
    let out = draw(&image, &[mark(Tool::Pixelate, (-2000000000, -5), (11, 2000000000))]);
    assert!(out.pixel(5, 2) != image.pixel(5, 2) && out.pixel(12, 2) == image.pixel(12, 2), "far out-of-frame points are clipped, not wrapped");
}

#[test]
fn drawing_marks() {
    let image = Image::new(120, 90, WHITE);
    let style = Style::default();
    // Number of changed pixels; every one of them must lie inside `area`.
    let changed = |out: &Image, area: Rect| {
        let mut count = 0;
        for y in 0..out.height as i64 {
            for x in 0..out.width as i64 {
                if out.pixel(x, y) != WHITE {
                    assert!(area.contains((x, y)), "a mark painted outside its bounds at {x},{y} (bounds {area:?})");
                    count += 1;
                }
            }
        }
        count
    };
    let out = draw(&image, &[mark(Tool::Rectangle, (20, 20), (60, 50))]);
    assert!(out.pixel(20, 35) == INK && out.pixel(40, 50) == INK && out.pixel(40, 35) == WHITE, "rectangle is an outline");
    let out = draw(&image, &[mark(Tool::Line, (10, 40), (100, 40))]);
    assert!(out.pixel(50, 40) == INK && out.pixel(50, 44) == WHITE, "line");
    let out = draw(&image, &[mark(Tool::Ellipse, (20, 20), (80, 60))]);
    assert!(out.pixel(50, 20) == INK && out.pixel(50, 40) == WHITE, "ellipse is an outline");
    let arrow = mark(Tool::Arrow, (20, 45), (90, 45));
    let out = draw(&image, &[arrow.clone()]);
    assert!(out.pixel(50, 45) == INK && out.pixel(80, 40) != WHITE && out.pixel(80, 50) != WHITE, "arrow has both barbs at its end");
    assert!(changed(&out, mark_bounds(&arrow, (120, 90), &style)) > 0, "arrow stays in its bounds");
    let pen = Mark { points: vec![(10, 10), (40, 10), (40, 60)], ..mark(Tool::Pen, (0, 0), (0, 0)) };
    let out = draw(&image, &[pen.clone()]);
    assert!(out.pixel(25, 10) == INK && out.pixel(40, 35) == INK && changed(&out, mark_bounds(&pen, (120, 90), &style)) > 0, "pen follows its points");
    let dot = Mark { points: vec![(30, 30)], ..pen.clone() };
    assert!(draw(&image, &[dot]).pixel(30, 30) != WHITE, "single-point pen draws a dot");
    let marker = [0xff, 0xda, 0x00, 115];
    let out = draw(&image, &[colored(Tool::Line, (10, 70), (100, 70), BLACK, 3), colored(Tool::Highlight, (10, 70), (100, 70), marker, 15)]);
    let (over, beside) = (out.pixel(50, 70), out.pixel(50, 75));
    assert!(beside[2] > 100 && beside[2] < 255 && beside[0] == 255, "highlight tints the page");
    assert!(over[0] > 60 && over[0] < 200, "highlight is translucent over ink below it");

    // HSL lightness, as QColor::lightness.
    let lightness = |c: Color| (c[..3].iter().max().unwrap().to_owned() as i64 + c[..3].iter().min().unwrap().to_owned() as i64) / 2;
    for (color, dark) in [([0xff, 0xda, 0x00, 255], true), ([0x10, 0x20, 0x6a, 255], false)] {
        let number = Mark { tool: Tool::Number, points: vec![(60, 45)], text: "7".into(), color, width: 3, font: None };
        let circle = mark_bounds(&number, (120, 90), &style);
        let out = draw(&image, &[number]);
        assert!(circle.w == circle.h && changed(&out, circle) > 0, "number stamp stays in its circle");
        assert_eq!(out.pixel(circle.x + 3, (circle.y + circle.bottom()) / 2), color, "number stamp is filled with its colour");
        let labels = (circle.y..=circle.bottom()).flat_map(|y| (circle.x..=circle.right()).map(move |x| (x, y))).map(|(x, y)| lightness(out.pixel(x, y)));
        let extreme = if dark { labels.min().unwrap() } else { labels.max().unwrap() };
        assert!(if dark { extreme < 60 } else { extreme > 215 }, "number label picks the contrasting black or white ({extreme})");
    }
    let big = Font { points: 18.0, ..style.font.clone() };
    let small = Mark { tool: Tool::Text, points: vec![(15, 40)], text: "Doro".into(), color: INK, width: 3, font: None };
    let large = Mark { font: Some(big), ..small.clone() };
    let (small_box, large_box) = (mark_bounds(&small, (120, 90), &style), mark_bounds(&large, (120, 90), &style));
    assert!(changed(&draw(&image, &[small]), small_box.adjusted(-2, -2, 2, 2)) > 0, "text draws inside its bounds");
    assert!(changed(&draw(&image, &[large]), large_box.adjusted(-2, -2, 2, 2)) > 0 && large_box.h > small_box.h, "text keeps its own font");
    // Ink painted before an effect is still on top of it in the export.
    let out = draw(&image, &[mark(Tool::Rectangle, (20, 20), (60, 50)), mark(Tool::Blur, (0, 0), (119, 89))]);
    assert_eq!(out.pixel(20, 35), INK, "ink is not blurred by a later effect");
    let pointless = Mark { points: vec![], ..pen };
    assert!(draw(&Image::default(), &[arrow]).is_null() && draw(&image, &[pointless]) == image, "empty inputs are harmless");
}

#[test]
fn png_round_trip() {
    let image = pattern(11, 8);
    let bytes = encode_png(&image).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
    let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut rgb).unwrap();
    let expected: Vec<u8> = image.data.chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]).collect();
    assert_eq!(rgb, expected);
}
