//! Simple line drawings, as SVG for the screen and as PNG for sharing.
//!
//! Tezbar draws SVG without fonts, so numbers are made of strokes here.
use std::fmt::Write;
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

/// `0xRRGGBB`.
pub type Color = u32;
pub type Point = (f64, f64);

#[derive(Clone, Copy)]
enum Ink {
    Fill { color: Color, opacity: f64 },
    Line { color: Color, width: f64 },
}

struct Shape {
    lines: Vec<Vec<Point>>,
    ink: Ink,
}

pub struct Scene {
    width: f64,
    height: f64,
    shapes: Vec<Shape>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Anchor {
    Start,
    Middle,
    End,
}

/// The strokes of a character in a cell 4 wide and 6 high, and the distance to the next one.
fn glyph(c: char) -> (&'static [&'static [Point]], f64) {
    let strokes: &'static [&'static [Point]] = match c {
        '0' => &[&[(0., 1.), (1., 0.), (3., 0.), (4., 1.), (4., 5.), (3., 6.), (1., 6.), (0., 5.), (0., 1.)]],
        '1' => &[&[(0.6, 1.4), (2.2, 0.), (2.2, 6.)]],
        '2' => &[&[(0., 1.), (1., 0.), (3., 0.), (4., 1.), (4., 2.2), (0., 6.), (4., 6.)]],
        '3' => &[
            &[(0., 0.9), (1., 0.), (3., 0.), (4., 0.9), (4., 2.1), (3., 3.), (4., 3.9), (4., 5.1), (3., 6.), (1., 6.), (0., 5.1)],
            &[(1.4, 3.), (3., 3.)],
        ],
        '4' => &[&[(3., 6.), (3., 0.), (0., 4.2), (4., 4.2)]],
        '5' => &[&[(3.8, 0.), (0.4, 0.), (0.2, 2.6), (3., 2.4), (4., 3.4), (4., 5.), (3., 6.), (1., 6.), (0., 5.1)]],
        '6' => &[&[(3.7, 0.7), (3., 0.), (1., 0.), (0., 1.), (0., 5.), (1., 6.), (3., 6.), (4., 5.), (4., 3.5), (3., 2.6), (1., 2.6), (0., 3.5)]],
        '7' => &[&[(0., 0.), (4., 0.), (1.4, 6.)]],
        '8' => &[&[(1., 3.), (0., 2.1), (0., 0.9), (1., 0.), (3., 0.), (4., 0.9), (4., 2.1), (3., 3.), (1., 3.), (0., 3.9), (0., 5.1), (1., 6.), (3., 6.), (4., 5.1), (4., 3.9), (3., 3.)]],
        '9' => &[&[(0.3, 5.3), (1., 6.), (3., 6.), (4., 5.), (4., 1.), (3., 0.), (1., 0.), (0., 1.), (0., 2.5), (1., 3.4), (3., 3.4), (4., 2.5)]],
        '-' => &[&[(0.6, 3.2), (3.4, 3.2)]],
        '/' => &[&[(0.4, 6.4), (3.6, -0.4)]],
        'e' => &[&[(0.2, 4.2), (3.8, 4.2), (3.6, 3.), (2.8, 2.2), (1.2, 2.2), (0.2, 3.2), (0.2, 5.), (1.2, 6.), (3.4, 5.8)]],
        'K' => &[&[(0., 0.), (0., 6.)], &[(4., 0.), (0., 3.6)], &[(1.4, 2.6), (4., 6.)]],
        'M' => &[&[(0., 6.), (0., 0.), (2., 3.4), (4., 0.), (4., 6.)]],
        'B' => &[&[(0., 0.), (0., 6.), (3., 6.), (4., 5.1), (4., 3.8), (3., 3.), (0., 3.), (3., 3.), (3.7, 2.2), (3.7, 0.9), (3., 0.), (0., 0.)]],
        'T' => &[&[(0., 0.), (4., 0.)], &[(2., 0.), (2., 6.)]],
        '.' => return (&[&[(0.5, 5.9), (0.5, 6.)]], 2.2),
        _ => return (&[], 3.),
    };
    (strokes, 5.6)
}

impl Scene {
    pub fn new(width: f64, height: f64) -> Self {
        Self { width, height, shapes: vec![] }
    }

    pub fn line(&mut self, points: Vec<Point>, color: Color, width: f64) {
        self.lines(vec![points], color, width);
    }

    /// Several separate lines of one colour.
    pub fn lines(&mut self, lines: Vec<Vec<Point>>, color: Color, width: f64) {
        self.shapes.push(Shape { lines, ink: Ink::Line { color, width } });
    }

    pub fn area(&mut self, points: Vec<Point>, color: Color, opacity: f64) {
        self.shapes.push(Shape { lines: vec![points], ink: Ink::Fill { color, opacity } });
    }

    fn round_rect(from: Point, size: Point, radius: f64) -> Vec<Point> {
        let ((x, y), (w, h)) = (from, size);
        let corners = [(x + w - radius, y + radius, -1.), (x + w - radius, y + h - radius, 0.), (x + radius, y + h - radius, 1.), (x + radius, y + radius, 2.)];
        let mut out = vec![];
        for (cx, cy, quarter) in corners {
            for step in 0..=6 {
                let angle = (quarter + f64::from(step) / 6.) * std::f64::consts::FRAC_PI_2;
                out.push((cx + radius * angle.cos(), cy + radius * angle.sin()));
            }
        }
        out.push(out[0]);
        out
    }

    pub fn panel(&mut self, from: Point, size: Point, radius: f64, color: Color) {
        self.area(Self::round_rect(from, size, radius), color, 1.);
    }

    pub fn frame(&mut self, from: Point, size: Point, radius: f64, color: Color) {
        self.line(Self::round_rect(from, size, radius), color, 2.);
    }

    /// Digits, `-`, `.`, `/`, `e` and K, M, B, T. `at` is the top of the text.
    pub fn number(&mut self, text: &str, at: Point, height: f64, anchor: Anchor, color: Color) {
        let scale = height / 6.;
        let total: f64 = text.chars().map(|c| glyph(c).1).sum::<f64>() - 1.6;
        let mut x = at.0
            - total * scale
                * match anchor {
                    Anchor::Start => 0.,
                    Anchor::Middle => 0.5,
                    Anchor::End => 1.,
                };
        let mut lines = vec![];
        for c in text.chars() {
            let (strokes, advance) = glyph(c);
            for stroke in strokes {
                lines.push(stroke.iter().map(|(px, py)| (x + px * scale, at.1 + py * scale)).collect());
            }
            x += advance * scale;
        }
        self.lines(lines, color, (height * 0.13).max(1.));
    }

    pub fn svg(&self) -> String {
        let (w, h) = (self.width, self.height);
        let mut out = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">"#);
        for shape in &self.shapes {
            let mut d = String::new();
            for points in shape.lines.iter().filter(|p| p.len() > 1) {
                for (i, (x, y)) in points.iter().enumerate() {
                    let _ = write!(d, "{}{x:.1} {y:.1}", if i == 0 { 'M' } else { 'L' });
                }
            }
            if d.is_empty() {
                continue;
            }
            let _ = match shape.ink {
                Ink::Fill { color, opacity } => write!(out, r##"<path d="{d}Z" fill="#{color:06x}" fill-opacity="{opacity}"/>"##),
                Ink::Line { color, width } => write!(
                    out,
                    r##"<path d="{d}" fill="none" stroke="#{color:06x}" stroke-width="{width:.1}" stroke-linecap="round" stroke-linejoin="round"/>"##
                ),
            };
        }
        out.push_str("</svg>");
        out
    }

    pub fn png(&self, scale: f32) -> Result<Vec<u8>, String> {
        let size = |side: f64| (side as f32 * scale).ceil() as u32;
        let mut picture = Pixmap::new(size(self.width), size(self.height)).ok_or("The image is too large")?;
        let place = Transform::from_scale(scale, scale);
        for shape in &self.shapes {
            let mut path = PathBuilder::new();
            for points in shape.lines.iter().filter(|p| p.len() > 1) {
                for (i, (x, y)) in points.iter().enumerate() {
                    let (x, y) = (*x as f32, *y as f32);
                    if i == 0 {
                        path.move_to(x, y);
                    } else {
                        path.line_to(x, y);
                    }
                }
            }
            let Some(path) = path.finish() else { continue };
            let mut paint = Paint { anti_alias: true, ..Paint::default() };
            let mut ink = |color: Color, opacity: f64| {
                let [_, r, g, b] = color.to_be_bytes();
                paint.set_color_rgba8(r, g, b, (opacity * 255.) as u8);
            };
            match shape.ink {
                Ink::Fill { color, opacity } => {
                    ink(color, opacity);
                    picture.fill_path(&path, &paint, FillRule::Winding, place, None);
                }
                Ink::Line { color, width } => {
                    ink(color, 1.);
                    let stroke = Stroke { width: width as f32, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                    picture.stroke_path(&path, &paint, &stroke, place, None);
                }
            }
        }
        picture.encode_png().map_err(|_| "The image could not be made".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawing_becomes_svg_and_png() {
        let mut scene = Scene::new(80., 40.);
        scene.panel((0., 0.), (80., 40.), 6., 0x102030);
        scene.number("-1.5e9/KMBT🙂", (40., 10.), 12., Anchor::Middle, 0xffffff);
        let svg = scene.svg();
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>") && svg.contains("#102030") && !svg.contains("NaN"));
        let png = scene.png(2.).unwrap();
        let picture = Pixmap::decode_png(&png).unwrap();
        assert_eq!((picture.width(), picture.height()), (160, 80));
        let middle = picture.pixel(4, 40).unwrap();
        assert_eq!((middle.red(), middle.green(), middle.blue()), (0x10, 0x20, 0x30));
        assert!(picture.pixels().iter().any(|p| p.red() > 0xf0), "The number is missing");
    }

    #[test]
    fn numbers_are_anchored() {
        let left = |anchor| {
            let mut scene = Scene::new(100., 20.);
            scene.number("10", (50., 0.), 6., anchor, 0);
            scene.shapes[0].lines.iter().flatten().map(|p| p.0).fold(f64::MAX, f64::min)
        };
        assert!(left(Anchor::Start) >= 50. && left(Anchor::Middle) < 47. && left(Anchor::End) < 42.);
    }
}
