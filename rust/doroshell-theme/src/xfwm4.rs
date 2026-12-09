// SPDX-License-Identifier: GPL-2.0-or-later
//! The Xfwm4 frame: opaque XPM pieces in the palette's colours (no compositor needed).
use crate::palette::{rgb, Palette};

const TITLE: usize = 24;
const EDGE: usize = 4;
const BUTTON: usize = 22;

type Rgb = [u8; 3];

fn xpm(name: &str, w: usize, h: usize, px: impl Fn(usize, usize) -> Rgb) -> Vec<u8> {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut colors: Vec<Rgb> = Vec::new();
    let mut rows = Vec::new();
    for y in 0..h {
        let mut row = String::new();
        for x in 0..w {
            let c = px(x, y);
            let i = colors.iter().position(|k| *k == c).unwrap_or_else(|| {
                colors.push(c);
                colors.len() - 1
            });
            row.push(CHARS[i] as char);
        }
        rows.push(format!("\"{row}\""));
    }
    let mut out = format!(
        "/* XPM */\nstatic char * {}_xpm[] = {{\n\"{w} {h} {} 1\",\n",
        name.replace('-', "_"),
        colors.len()
    );
    for (i, [r, g, b]) in colors.iter().enumerate() {
        out += &format!("\"{} c #{r:02x}{g:02x}{b:02x}\",\n", CHARS[i] as char);
    }
    out += &rows.join(",\n");
    out += "};\n";
    out.into_bytes()
}

const GLYPHS: [(&str, [&str; 8]); 9] = [
    ("close", ["##....##", "###..###", ".######.", "..####..", "..####..", ".######.", "###..###", "##....##"]),
    ("hide", ["........", "........", "........", "........", "........", "........", "########", "########"]),
    ("maximize", ["########", "########", "#......#", "#......#", "#......#", "#......#", "#......#", "########"]),
    (
        "maximize-toggled",
        ["..######", "..######", "..#....#", "######.#", "#....#.#", "#....###", "#....#..", "######.."],
    ),
    ("menu", ["........", "........", "########", ".######.", "..####..", "...##...", "........", "........"]),
    ("shade", ["########", "########", "........", "...##...", "..####..", ".######.", "########", "........"]),
    ("shade-toggled", ["########", "########", "........", "########", ".######.", "..####..", "...##...", "........"]),
    ("stick", ["..####..", ".#....#.", "#......#", "#......#", "#......#", "#......#", ".#....#.", "..####.."]),
    ("stick-toggled", ["..####..", ".######.", "########", "########", "########", "########", ".######.", "..####.."]),
];

/// The frame pieces at a UI scale (1.0 = 100%); lines stay one pixel wide.
pub fn pixmaps(p: &Palette, scale: f32) -> Vec<(String, Vec<u8>)> {
    let px = |n: usize| (n as f32 * scale).round() as usize;
    let (title_h, edge_w, button_w, glyph_w, inset_x, inset_y) = (px(TITLE), px(EDGE), px(BUTTON), px(8), px(2), px(4));
    let (glyph_x, glyph_y) = ((button_w - glyph_w) / 2, (title_h - glyph_w) / 2);
    let c = |role: &str| rgb(&p[role]);
    let (window, selection, base) = (c("window"), c("selection"), c("base"));
    let border = |active: bool| if active { c("accent") } else { c("edge") };
    let fill = |active: bool| if active { selection } else { window };
    let mix = |a: Rgb, b: Rgb, t: f32| [0, 1, 2].map(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8);
    // Active titles are Aero-style glass: a lit upper half over the selection colour, deepening below.
    let (lit, deep) = (mix(selection, [255; 3], 0.22), mix(selection, [0; 3], 0.22));
    let title = |active: bool, y: usize| {
        if y == 0 {
            border(active)
        } else if active {
            let t = (y - 1) as f32 / (title_h - 2).max(1) as f32;
            if t < 0.5 { mix(lit, selection, t * 2.0) } else { mix(selection, deep, t * 2.0 - 1.0) }
        } else {
            window
        }
    };
    let mut out = Vec::new();
    let mut add = |name: String, w: usize, h: usize, px: &dyn Fn(usize, usize) -> Rgb| {
        out.push((name.clone(), xpm(&name, w, h, px)));
    };
    for (state, a) in [("active", true), ("inactive", false)] {
        for n in 1..=5 {
            add(format!("title-{n}-{state}"), 8, title_h, &|_, y| title(a, y));
        }
        for (side, edge) in [("left", 0), ("right", edge_w - 1)] {
            add(format!("top-{side}-{state}"), edge_w, title_h, &|x, y| if x == edge { border(a) } else { title(a, y) });
            add(format!("{side}-{state}"), edge_w, 8, &|x, _| if x == edge { border(a) } else { fill(a) });
            add(format!("bottom-{side}-{state}"), edge_w, edge_w, &|x, y| {
                if x == edge || y == edge_w - 1 {
                    border(a)
                } else {
                    fill(a)
                }
            });
        }
        add(format!("bottom-{state}"), 8, edge_w, &|_, y| if y == edge_w - 1 { border(a) } else { fill(a) });
    }
    for (name, glyph) in GLYPHS {
        for state in ["active", "inactive", "prelight", "pressed"] {
            let ink = match state {
                "inactive" => c("muted"),
                "pressed" => base,
                _ => c("ink"),
            };
            add(format!("{name}-{state}"), button_w, title_h, &|x, y| {
                let boxed = (inset_x..button_w - inset_x).contains(&x) && (inset_y..title_h - inset_y).contains(&y);
                let inside = (glyph_x..glyph_x + glyph_w).contains(&x) && (glyph_y..glyph_y + glyph_w).contains(&y);
                if inside && glyph[(y - glyph_y) * 8 / glyph_w].as_bytes()[(x - glyph_x) * 8 / glyph_w] == b'#' {
                    ink
                } else if boxed && state == "pressed" {
                    c("accent")
                } else if boxed && state == "prelight" {
                    if x == inset_x || x == button_w - inset_x - 1 || y == inset_y || y == title_h - inset_y - 1 {
                        c("edge")
                    } else {
                        base
                    }
                } else {
                    title(state != "inactive", y)
                }
            });
        }
    }
    out
}
