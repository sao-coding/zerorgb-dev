//! Vector "monoline" font for gauges: every glyph is a few stroked paths on a 6 x 10 grid
//! (y grows downwards) drawn with round caps and joins by `tiny-skia`. No font file, no
//! licensing, crisp at any size. Covers `0-9 A-Z . : - % °` and space.

use tiny_skia::{Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

/// Height of every glyph in grid units.
pub const GLYPH_H: f32 = 10.0;
/// Extra space between glyphs in grid units.
const GAP: f32 = 2.4;
const SPACE_W: f32 = 3.0;
/// Stroke thickness in grid units (bold).
const STROKE: f32 = 1.7;

/// `(char, advance width, path)`. Path mini-language: `M x y`, `L x y`, `Q cx cy x y`,
/// `C c1x c1y c2x c2y x y`, `Z`, `O cx cy r` (circle).
const GLYPHS: &[(char, f32, &str)] = &[
    ('0', 6.0, "M3 0 C5 0 6 2 6 5 C6 8 5 10 3 10 C1 10 0 8 0 5 C0 2 1 0 3 0 Z"),
    ('1', 3.6, "M0 2.4 L2.6 0 L2.6 10"),
    ('2', 6.0, "M0.3 2.4 C0.5 0.9 1.6 0 3 0 C4.7 0 5.8 1 5.8 2.6 C5.8 4 5 4.8 3.8 5.8 L0 10 L6 10"),
    ('3', 6.0, "M0.4 1.2 C1 0.4 2 0 3 0 C4.7 0 5.6 1 5.6 2.4 C5.6 3.8 4.6 4.6 3 4.7 M3 4.7 C4.9 4.8 6 5.7 6 7.4 C6 9 4.8 10 3 10 C1.8 10 0.8 9.6 0.2 8.6"),
    ('4', 6.0, "M4.6 10 L4.6 0 L0 6.8 L6 6.8"),
    ('5', 6.0, "M5.4 0 L1 0 L0.6 4.4 C1.2 3.9 2 3.6 3 3.6 C4.8 3.6 6 4.8 6 6.8 C6 8.8 4.8 10 3 10 C1.8 10 0.8 9.6 0.2 8.6"),
    ('6', 6.0, "M5.4 1 C4.8 0.4 4 0 3 0 C1.2 0 0 2.2 0 5.6 C0 8.6 1.2 10 3 10 C4.8 10 6 8.8 6 6.8 C6 4.8 4.8 3.6 3 3.6 C1.6 3.6 0.6 4.4 0.1 5.4"),
    ('7', 6.0, "M0 0 L6 0 L2.2 10"),
    ('8', 6.0, "M3 4.6 C1.4 4.6 0.5 3.8 0.5 2.4 C0.5 1 1.5 0 3 0 C4.5 0 5.5 1 5.5 2.4 C5.5 3.8 4.6 4.6 3 4.6 C1.2 4.6 0 5.6 0 7.4 C0 9 1.2 10 3 10 C4.8 10 6 9 6 7.4 C6 5.6 4.8 4.6 3 4.6 Z"),
    ('9', 6.0, "M0.6 9 C1.2 9.6 2 10 3 10 C4.8 10 6 7.8 6 4.4 C6 1.4 4.8 0 3 0 C1.2 0 0 1.2 0 3.2 C0 5.2 1.2 6.4 3 6.4 C4.4 6.4 5.4 5.6 5.9 4.6"),
    ('.', 0.0, "M0 9.9 L0 10"),
    ('-', 5.0, "M0 5 L5 5"),
    (':', 0.0, "M0 2.8 L0 2.9 M0 7.1 L0 7.2"),
    ('%', 8.0, "M7.2 0.4 L0.8 9.6 O 1.6 2 1.6 O 6.4 8 1.6"),
    ('°', 3.4, "O 1.7 1.9 1.7"),
    ('A', 6.0, "M0 10 L3 0 L6 10 M1.2 6.6 L4.8 6.6"),
    ('B', 6.0, "M0 0 L0 10 M0 0 L3 0 C4.8 0 5.4 1.2 5.4 2.6 C5.4 4 4.6 5 3 5 L0 5 M3 5 C5 5 6 6 6 7.6 C6 9 5 10 3.2 10 L0 10"),
    ('C', 6.0, "M6 2 C5.4 0.8 4.4 0 3 0 C1.2 0 0 2 0 5 C0 8 1.2 10 3 10 C4.4 10 5.4 9.2 6 8"),
    ('D', 6.0, "M0 0 L0 10 L2.6 10 C4.8 10 6 8 6 5 C6 2 4.8 0 2.6 0 Z"),
    ('E', 6.0, "M6 0 L0 0 L0 10 L6 10 M0 5 L4.6 5"),
    ('F', 6.0, "M6 0 L0 0 L0 10 M0 5 L4.6 5"),
    ('G', 6.0, "M6 2 C5.4 0.8 4.4 0 3 0 C1.2 0 0 2 0 5 C0 8 1.2 10 3 10 C4.8 10 6 8.6 6 5.6 L3.6 5.6"),
    ('H', 6.0, "M0 0 L0 10 M6 0 L6 10 M0 5 L6 5"),
    ('I', 0.0, "M0 0 L0 10"),
    ('J', 6.0, "M6 0 L6 7 C6 9 4.8 10 3 10 C1.4 10 0.4 9.2 0 8"),
    ('K', 6.0, "M0 0 L0 10 M6 0 L0 6 M1.8 4.4 L6 10"),
    ('L', 5.6, "M0 0 L0 10 L5.6 10"),
    ('M', 7.0, "M0 10 L0 0 L3.5 6.4 L7 0 L7 10"),
    ('N', 6.0, "M0 10 L0 0 L6 10 L6 0"),
    ('O', 6.0, "M3 0 C5 0 6 2 6 5 C6 8 5 10 3 10 C1 10 0 8 0 5 C0 2 1 0 3 0 Z"),
    ('P', 6.0, "M0 10 L0 0 L3 0 C4.8 0 6 1 6 2.8 C6 4.6 4.8 5.6 3 5.6 L0 5.6"),
    ('Q', 6.0, "M3 0 C5 0 6 2 6 5 C6 8 5 10 3 10 C1 10 0 8 0 5 C0 2 1 0 3 0 Z M3.6 7 L6 10.4"),
    ('R', 6.0, "M0 10 L0 0 L3 0 C4.8 0 6 1 6 2.8 C6 4.6 4.8 5.6 3 5.6 L0 5.6 M3 5.6 L6 10"),
    ('S', 6.0, "M5.8 1.8 C5.2 0.6 4.2 0 3 0 C1.4 0 0.3 0.9 0.3 2.4 C0.3 3.8 1.4 4.4 3 5 C4.7 5.6 5.8 6.2 5.8 7.6 C5.8 9.1 4.6 10 3 10 C1.7 10 0.6 9.4 0.1 8.2"),
    ('T', 6.0, "M0 0 L6 0 M3 0 L3 10"),
    ('U', 6.0, "M0 0 L0 6.6 C0 8.8 1.2 10 3 10 C4.8 10 6 8.8 6 6.6 L6 0"),
    ('V', 6.0, "M0 0 L3 10 L6 0"),
    ('W', 8.0, "M0 0 L1.8 10 L4 2.4 L6.2 10 L8 0"),
    ('X', 6.0, "M0 0 L6 10 M6 0 L0 10"),
    ('Y', 6.0, "M0 0 L3 5 L6 0 M3 5 L3 10"),
    ('Z', 6.0, "M0 0 L6 0 L0 10 L6 10"),
];

fn glyph(c: char) -> Option<&'static (char, f32, &'static str)> {
    let c = c.to_ascii_uppercase();
    GLYPHS.iter().find(|g| g.0 == c)
}

fn advance(c: char) -> f32 {
    glyph(c).map_or(SPACE_W, |g| g.1)
}

/// Width of `text` in grid units (without stroke overhang).
pub fn text_units(text: &str) -> f32 {
    let n = text.chars().count();
    if n == 0 {
        return 0.0;
    }
    text.chars().map(advance).sum::<f32>() + GAP * (n - 1) as f32
}

fn build(path: &str, ox: f32, oy: f32, s: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    // Command letters are glued to their first number ("M3 0"): put spaces around them.
    let mut spaced = String::with_capacity(path.len() + 16);
    for c in path.chars() {
        if c.is_ascii_alphabetic() {
            spaced.push(' ');
            spaced.push(c);
            spaced.push(' ');
        } else {
            spaced.push(c);
        }
    }
    let mut t = spaced.split_whitespace();
    // Next coordinate pair, mapped to pixels.
    fn xy(t: &mut std::str::SplitWhitespace, ox: f32, oy: f32, s: f32) -> (f32, f32) {
        let mut n = || t.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let (x, y) = (n(), n());
        (ox + x * s, oy + y * s)
    }
    while let Some(cmd) = t.next() {
        match cmd {
            "M" => {
                let (x, y) = xy(&mut t, ox, oy, s);
                pb.move_to(x, y);
            }
            "L" => {
                let (x, y) = xy(&mut t, ox, oy, s);
                pb.line_to(x, y);
            }
            "Q" => {
                let (a, b) = xy(&mut t, ox, oy, s);
                let (x, y) = xy(&mut t, ox, oy, s);
                pb.quad_to(a, b, x, y);
            }
            "C" => {
                let (a, b) = xy(&mut t, ox, oy, s);
                let (c, d) = xy(&mut t, ox, oy, s);
                let (x, y) = xy(&mut t, ox, oy, s);
                pb.cubic_to(a, b, c, d, x, y);
            }
            "O" => {
                let (x, y) = xy(&mut t, ox, oy, s);
                let r: f32 = t.next().and_then(|v| v.parse().ok()).unwrap_or(1.0);
                pb.push_circle(x, y, r * s);
            }
            "Z" => pb.close(),
            _ => {}
        }
    }
    pb.finish()
}

/// Draw `text` with its top-left glyph origin at (`x`, `y`) pixels; one grid unit is `s` pixels.
pub fn draw_text(pm: &mut Pixmap, text: &str, x: f32, y: f32, s: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: STROKE * s,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let mut cx = x;
    for ch in text.chars() {
        if let Some((_, w, path)) = glyph(ch) {
            if let Some(p) = build(path, cx, y, s) {
                pm.stroke_path(&p, &paint, &stroke, Transform::identity(), None);
            }
            cx += w * s;
        } else {
            cx += SPACE_W * s;
        }
        cx += GAP * s;
    }
}
