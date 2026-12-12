//! Clean sans-serif text for gauges and panels (`ab_glyph`).
//!
//! The font is loaded once from the system font directory (Segoe UI / Arial on Windows, a few
//! common families elsewhere), so the binary does not grow. When no font file can be found the
//! text falls back to the built-in vector font of [`crate::glyphs`].

use crate::glyphs::{draw_text, text_units, GLYPH_H};
use ab_glyph::{point, Font, FontVec, OutlinedGlyph, PxScale, ScaleFont};
use std::sync::OnceLock;
use tiny_skia::{Color, Pixmap};

struct Fonts {
    bold: FontVec,
    regular: FontVec,
}

const BOLD: &[&str] = &[
    r"C:\Windows\Fonts\segoeuib.ttf",
    r"C:\Windows\Fonts\arialbd.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
    "/Library/Fonts/Arial Bold.ttf",
];
const REGULAR: &[&str] = &[
    r"C:\Windows\Fonts\segoeui.ttf",
    r"C:\Windows\Fonts\arial.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/Library/Fonts/Arial.ttf",
];

fn load(paths: &[&str]) -> Option<FontVec> {
    paths
        .iter()
        .find_map(|p| FontVec::try_from_vec(std::fs::read(p).ok()?).ok())
}

fn fonts() -> Option<&'static Fonts> {
    static FONTS: OnceLock<Option<Fonts>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let bold = load(BOLD).or_else(|| load(REGULAR))?;
            let regular = load(REGULAR).or_else(|| load(BOLD))?;
            Some(Fonts { bold, regular })
        })
        .as_ref()
}

/// Whether a real system font is in use (otherwise the vector fallback draws).
pub fn has_system_font() -> bool {
    fonts().is_some()
}

struct Laid {
    glyphs: Vec<OutlinedGlyph>,
    advance: f32,
    /// Ink bounds `(min_x, min_y, max_x, max_y)` relative to the pen origin on the baseline.
    bounds: (f32, f32, f32, f32),
}

fn layout(font: &FontVec, text: &str, px: f32) -> Laid {
    let scaled = font.as_scaled(PxScale::from(px.max(1.0)));
    let mut pen = 0.0f32;
    let mut prev = None;
    let mut glyphs = Vec::new();
    let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        if let Some(p) = prev {
            pen += scaled.kern(p, id);
        }
        let g = id.with_scale_and_position(scaled.scale(), point(pen, 0.0));
        pen += scaled.h_advance(id);
        prev = Some(id);
        if let Some(o) = font.outline_glyph(g) {
            let r = o.px_bounds();
            b = (
                b.0.min(r.min.x),
                b.1.min(r.min.y),
                b.2.max(r.max.x),
                b.3.max(r.max.y),
            );
            glyphs.push(o);
        }
    }
    if glyphs.is_empty() {
        b = (0.0, 0.0, pen, 0.0);
    }
    Laid {
        glyphs,
        advance: pen,
        bounds: b,
    }
}

/// Ink width of `text` at font size `px` pixels.
pub fn text_width(text: &str, px: f32, bold: bool) -> f32 {
    match fonts() {
        Some(f) => {
            let l = layout(if bold { &f.bold } else { &f.regular }, text, px);
            (l.bounds.2 - l.bounds.0).max(0.0)
        }
        None => text_units(text) * px * 0.7 / GLYPH_H,
    }
}

/// Largest size `<= px` at which `text` is at most `max_w` pixels wide.
pub fn fit_px(text: &str, px: f32, max_w: f32, bold: bool) -> f32 {
    let w = text_width(text, px, bold);
    if w > max_w && w > 0.0 {
        px * max_w / w
    } else {
        px
    }
}

/// Draw `text` with the ink centered on (`cx`, `cy`), anti-aliased and alpha-blended.
/// `px` is the font size (em height) in pixels.
pub fn draw_text_centered(
    pm: &mut Pixmap,
    text: &str,
    cx: f32,
    cy: f32,
    px: f32,
    color: Color,
    bold: bool,
) {
    if text.is_empty() {
        return;
    }
    let Some(f) = fonts() else {
        // Vector fallback: the cap height is about 0.72 em.
        let s = px * 0.72 / GLYPH_H;
        draw_text(
            pm,
            text,
            cx - text_units(text) * s / 2.0,
            cy - GLYPH_H * s / 2.0,
            s,
            color,
        );
        return;
    };
    let l = layout(if bold { &f.bold } else { &f.regular }, text, px);
    let dx = cx - (l.bounds.0 + l.bounds.2) / 2.0;
    let dy = cy - (l.bounds.1 + l.bounds.3) / 2.0;
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let c = color.to_color_u8();
    let ca = f32::from(c.alpha()) / 255.0;
    let data = pm.data_mut();
    for g in &l.glyphs {
        let r = g.px_bounds();
        let (ox, oy) = ((r.min.x + dx).round() as i32, (r.min.y + dy).round() as i32);
        g.draw(|x, y, cov| {
            let (px_, py_) = (ox + x as i32, oy + y as i32);
            if px_ < 0 || py_ < 0 || px_ >= w || py_ >= h {
                return;
            }
            let a = (cov * ca).clamp(0.0, 1.0);
            if a <= 0.0 {
                return;
            }
            let i = (py_ as usize * w as usize + px_ as usize) * 4;
            let blend =
                |dst: u8, src: u8| (f32::from(src) * a + f32::from(dst) * (1.0 - a)).round() as u8;
            data[i] = blend(data[i], c.red());
            data[i + 1] = blend(data[i + 1], c.green());
            data[i + 2] = blend(data[i + 2], c.blue());
            data[i + 3] = (255.0 * a + f32::from(data[i + 3]) * (1.0 - a)).round() as u8;
        });
    }
    let _ = l.advance;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_draws_centered_and_measures() {
        let mut pm = Pixmap::new(300, 100).unwrap();
        draw_text_centered(&mut pm, "67°C", 150.0, 50.0, 60.0, Color::WHITE, true);
        let d = pm.data();
        let (mut x0, mut x1, mut y0, mut y1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
        for y in 0..100 {
            for x in 0..300 {
                if d[(y * 300 + x) * 4 + 3] > 0 {
                    x0 = x0.min(x as i32);
                    x1 = x1.max(x as i32);
                    y0 = y0.min(y as i32);
                    y1 = y1.max(y as i32);
                }
            }
        }
        assert!(x1 > x0 && y1 > y0, "something is drawn");
        assert!(
            (x0 + x1 - 300).abs() <= 4,
            "horizontally centered: {x0}..{x1}"
        );
        assert!(
            (y0 + y1 - 100).abs() <= 4,
            "vertically centered: {y0}..{y1}"
        );
        assert!(text_width("980", 40.0, true) > text_width("9", 40.0, true));
        assert!(fit_px("CPU TEMPERATURE", 80.0, 100.0, true) < 80.0);
    }
}
