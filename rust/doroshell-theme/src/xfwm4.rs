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

pub fn pixmaps(p: &Palette) -> Vec<(String, Vec<u8>)> {
    let c = |role: &str| rgb(&p[role]);
    let (window, selection, base) = (c("window"), c("selection"), c("base"));
    let border = |active: bool| if active { c("accent") } else { c("edge") };
    let fill = |active: bool| if active { selection } else { window };
    // Active titles run window -> selection like the former Openbox gradient; inactive ones are flat.
    let title = |active: bool, y: usize| {
        if y == 0 {
            border(active)
        } else if active {
            let t = (y - 1) as u32;
            let n = (TITLE - 2) as u32;
            [0, 1, 2].map(|i| ((window[i] as u32 * (n - t) + selection[i] as u32 * t + n / 2) / n) as u8)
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
            add(format!("title-{n}-{state}"), 8, TITLE, &|_, y| title(a, y));
        }
        for (side, edge) in [("left", 0), ("right", EDGE - 1)] {
            add(format!("top-{side}-{state}"), EDGE, TITLE, &|x, y| if x == edge { border(a) } else { title(a, y) });
            add(format!("{side}-{state}"), EDGE, 8, &|x, _| if x == edge { border(a) } else { fill(a) });
            add(format!("bottom-{side}-{state}"), EDGE, EDGE, &|x, y| {
                if x == edge || y == EDGE - 1 {
                    border(a)
                } else {
                    fill(a)
                }
            });
        }
        add(format!("bottom-{state}"), 8, EDGE, &|_, y| if y == EDGE - 1 { border(a) } else { fill(a) });
    }
    for (name, glyph) in GLYPHS {
        for state in ["active", "inactive", "prelight", "pressed"] {
            let ink = match state {
                "inactive" => c("muted"),
                "pressed" => base,
                _ => c("ink"),
            };
            add(format!("{name}-{state}"), BUTTON, TITLE, &|x, y| {
                let boxed = (2..BUTTON - 2).contains(&x) && (4..TITLE - 4).contains(&y);
                if (7..15).contains(&x) && (8..16).contains(&y) && glyph[y - 8].as_bytes()[x - 7] == b'#' {
                    ink
                } else if boxed && state == "pressed" {
                    c("accent")
                } else if boxed && state == "prelight" {
                    if x == 2 || x == BUTTON - 3 || y == 4 || y == TITLE - 5 {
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
