//! A color typed in one notation, shown in seven.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const SITE: &str = "https://justcolorpicker.com";

/// Red, green and blue from 0 to 255, and the opacity from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Color {
    r: f64,
    g: f64,
    b: f64,
    a: f64,
}

const BLACK: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
/// The white point D50, which CSS uses for `lab()` and `lch()`.
const WHITE: [f64; 3] = [96.422, 100.0, 82.521];
const EPSILON: f64 = 216.0 / 24389.0;
const KAPPA: f64 = 24389.0 / 27.0;

/// Rounds like JavaScript, and never to `-0`.
fn round(value: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    (value * scale + 0.5).floor() / scale + 0.0
}

fn hue(degrees: f64) -> f64 {
    if degrees.is_finite() { degrees.rem_euclid(360.0) } else { 0.0 }
}

fn percent(value: f64) -> f64 {
    value.clamp(0.0, 100.0)
}

impl Color {
    fn new(r: f64, g: f64, b: f64, a: f64) -> Self {
        Self { r: r.clamp(0.0, 255.0), g: g.clamp(0.0, 255.0), b: b.clamp(0.0, 255.0), a: a.clamp(0.0, 1.0) }
    }

    fn hsv(h: f64, s: f64, v: f64, a: f64) -> Self {
        let channel = |n: f64| {
            let k = (n + hue(h) / 60.0) % 6.0;
            255.0 * (v / 100.0) * (1.0 - s / 100.0 * k.min(4.0 - k).clamp(0.0, 1.0))
        };
        Self::new(channel(5.0), channel(3.0), channel(1.0), a)
    }

    fn hsl(h: f64, s: f64, l: f64, a: f64) -> Self {
        let (s, l) = (percent(s) / 100.0, percent(l) / 100.0);
        let v = l + s * l.min(1.0 - l);
        let saturation = if v > 0.0 { 2.0 * (1.0 - l / v) } else { 0.0 };
        Self::hsv(h, saturation * 100.0, v * 100.0, a)
    }

    fn hwb(h: f64, w: f64, b: f64, a: f64) -> Self {
        let (w, b) = (percent(w), percent(b));
        // More than 100% of white and black together is a gray.
        let sum = (w + b).max(100.0) / 100.0;
        let (w, b) = (w / sum, b / sum);
        let s = if b >= 100.0 { 0.0 } else { 100.0 - w / (100.0 - b) * 100.0 };
        Self::hsv(h, s, 100.0 - b, a)
    }

    fn cmyk([c, m, y, k]: [f64; 4], a: f64) -> Self {
        let channel = |ink: f64| round(255.0 * (1.0 - percent(ink) / 100.0) * (1.0 - percent(k) / 100.0), 0);
        Self::new(channel(c), channel(m), channel(y), a)
    }

    fn lab(l: f64, a: f64, b: f64, alpha: f64) -> Self {
        let l = l.clamp(0.0, 100.0);
        let fy = (l + 16.0) / 116.0;
        let back = |f: f64| if f.powi(3) > EPSILON { f.powi(3) } else { (116.0 * f - 16.0) / KAPPA };
        let x = back(fy + a / 500.0) * WHITE[0] / 100.0;
        let y = if l > 8.0 { fy.powi(3) } else { l / KAPPA } * WHITE[1] / 100.0;
        let z = back(fy - b / 200.0) * WHITE[2] / 100.0;
        // From D50 to linear sRGB in one step.
        let gamma = |c: f64| 255.0 * if c > 0.003_130_8 { 1.055 * c.powf(1.0 / 2.4) - 0.055 } else { 12.92 * c };
        Self::new(
            gamma(3.133_856_1 * x - 1.616_866_7 * y - 0.490_614_6 * z),
            gamma(-0.978_768_4 * x + 1.916_141_5 * y + 0.033_454 * z),
            gamma(0.071_945_3 * x - 0.228_991_4 * y + 1.405_242_7 * z),
            alpha,
        )
    }

    fn lch(l: f64, c: f64, h: f64, a: f64) -> Self {
        let (sin, cos) = hue(h).to_radians().sin_cos();
        Self::lab(l, c.max(0.0) * cos, c.max(0.0) * sin, a)
    }

    /// Hue, saturation and value.
    fn to_hsv(self) -> [f64; 3] {
        let (max, min) = (self.r.max(self.g).max(self.b), self.r.min(self.g).min(self.b));
        let span = max - min;
        let sector = if span == 0.0 {
            0.0
        } else if max == self.r {
            (self.g - self.b) / span
        } else if max == self.g {
            2.0 + (self.b - self.r) / span
        } else {
            4.0 + (self.r - self.g) / span
        };
        [hue(60.0 * sector), if max > 0.0 { span / max * 100.0 } else { 0.0 }, max / 2.55]
    }

    fn to_hsl(self) -> [f64; 3] {
        let [h, s, v] = self.to_hsv();
        let l = v * (2.0 - s / 100.0) / 2.0;
        let room = l.min(100.0 - l);
        [h, if room > 0.0 { (v - l) / room * 100.0 } else { 0.0 }, l]
    }

    fn to_cmyk(self) -> [f64; 4] {
        let light = self.r.max(self.g).max(self.b) / 255.0;
        let ink = |channel: f64| if light > 0.0 { (1.0 - channel / 255.0 / light) * 100.0 } else { 0.0 };
        [ink(self.r), ink(self.g), ink(self.b), (1.0 - light) * 100.0]
    }

    fn to_lab(self) -> [f64; 3] {
        let linear = |c: f64| if c / 255.0 < 0.040_45 { c / 255.0 / 12.92 } else { ((c / 255.0 + 0.055) / 1.055).powf(2.4) };
        let (r, g, b) = (linear(self.r), linear(self.g), linear(self.b));
        // From linear sRGB to XYZ, then from the white point D65 to D50.
        let x = 0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b;
        let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175 * b;
        let z = 0.019_333_9 * r + 0.119_192 * g + 0.950_304_1 * b;
        let f = |value: f64, white: f64| {
            let part = (value * 100.0).clamp(0.0, white) / white;
            if part > EPSILON { part.cbrt() } else { (KAPPA * part + 16.0) / 116.0 }
        };
        let fx = f(1.047_811_2 * x + 0.022_886_6 * y - 0.050_127 * z, WHITE[0]);
        let fy = f(0.029_542_4 * x + 0.990_484_4 * y - 0.017_049_1 * z, WHITE[1]);
        let fz = f(-0.009_234_5 * x + 0.015_043_6 * y + 0.752_131_6 * z, WHITE[2]);
        [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
    }

    fn hex(self) -> String {
        let byte = |value: f64| format!("{:02x}", round(value, 0) as u8);
        let alpha = round(self.a, 3);
        format!("#{}{}{}{}", byte(self.r), byte(self.g), byte(self.b), if alpha < 1.0 { byte(255.0 * alpha) } else { String::new() })
    }

    /// The color in every notation: its name and how it is written.
    fn notations(self) -> [(&'static str, String); 7] {
        let alpha = round(self.a, 3);
        let end = if alpha < 1.0 { format!(" / {alpha})") } else { ")".into() };
        let whole = |values: [f64; 3]| values.map(|value| round(value, 0));
        let [r, g, b] = whole([self.r, self.g, self.b]);
        let [h, s, l] = whole(self.to_hsl());
        let white = round(self.r.min(self.g).min(self.b) / 2.55, 0);
        let black = round(100.0 - self.r.max(self.g).max(self.b) / 2.55, 0);
        let [c, m, y, k] = self.to_cmyk().map(|ink| round(ink, 0));
        let lab = self.to_lab();
        let [light, green_red, blue_yellow] = lab.map(|value| round(value, 2));
        let (x, z) = (round(lab[1], 3), round(lab[2], 3));
        let (chroma, angle) = (round(x.hypot(z), 2), round(hue(z.atan2(x).to_degrees()), 2));
        [
            ("HEX", self.hex()),
            ("RGB", if alpha < 1.0 { format!("rgba({r}, {g}, {b}, {alpha})") } else { format!("rgb({r}, {g}, {b})") }),
            ("HSL", format!("hsl({h} {s}% {l}%{end}")),
            ("HWB", format!("hwb({h} {white}% {black}%{end}")),
            ("CMYK", format!("device-cmyk({c}% {m}% {y}% {k}%{end}")),
            ("LAB", format!("lab({light} {green_red} {blue_yellow}{end}")),
            ("LCH", format!("lch({light}% {chroma} {angle}{end}")),
        ]
    }
}

/// A number with what follows it: nothing, `%`, or a unit of an angle.
#[derive(Clone, Copy)]
struct Part<'a> {
    number: f64,
    unit: &'a str,
}

impl<'a> Part<'a> {
    fn read(raw: &'a str) -> Option<Self> {
        let end = raw.find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | '+' | '-')).unwrap_or(raw.len());
        // No notation needs more, and endless numbers would spoil the calculation.
        let number = raw[..end].parse::<f64>().ok()?.clamp(-1e6, 1e6);
        Some(Self { number, unit: &raw[end..] })
    }

    fn plain(self) -> Option<f64> {
        self.unit.is_empty().then_some(self.number)
    }

    fn is_percent(self) -> bool {
        self.unit == "%"
    }

    /// A percentage; the sign is often left out.
    fn share(self) -> Option<f64> {
        (self.unit.is_empty() || self.is_percent()).then_some(self.number)
    }

    fn alpha(self) -> Option<f64> {
        if self.is_percent() { Some(self.number / 100.0) } else { self.plain() }
    }

    fn angle(self) -> Option<f64> {
        Some(match self.unit.to_ascii_lowercase().as_str() {
            "" | "deg" | "°" => self.number,
            "rad" => self.number.to_degrees(),
            "grad" => self.number * 0.9,
            "turn" => self.number * 360.0,
            _ => return None,
        })
    }
}

fn hex(digits: &str) -> Option<Color> {
    let digits: Vec<f64> = digits.chars().map(|c| c.to_digit(16).map(f64::from)).collect::<Option<_>>()?;
    let bytes: Vec<f64> = match digits.len() {
        3 | 4 => digits.iter().map(|digit| digit * 17.0).collect(),
        6 | 8 => digits.as_chunks::<2>().0.iter().map(|[high, low]| high * 16.0 + low).collect(),
        _ => return None,
    };
    Some(Color::new(bytes[0], bytes[1], bytes[2], bytes.get(3).map_or(1.0, |alpha| round(alpha / 255.0, 2))))
}

fn rgb(parts: [Part; 3], alpha: f64) -> Option<Color> {
    let [r, g, b] = if parts.iter().all(|part| part.is_percent()) { parts.map(|part| Some(part.number / 100.0 * 255.0)) } else { parts.map(Part::plain) };
    Some(Color::new(r?, g?, b?, alpha))
}

/// Which notation a row of bare numbers is, going by their size and their percent signs.
fn guess(parts: &[Part]) -> Option<&'static str> {
    let percents = parts.iter().filter(|part| part.is_percent()).count();
    Some(match parts {
        _ if !matches!(parts.len(), 3 | 4) => return None,
        _ if percents == parts.len() => if parts.len() == 4 { "device-cmyk" } else { "rgb" },
        [first, ..] if first.unit == "°" => "hsl",
        [first, second, third, ..] if first.number <= 360.0 && !first.is_percent() && second.is_percent() && third.is_percent() => "hsl",
        _ if percents == 0 && parts.iter().all(|part| part.number <= 255.0) && parts.iter().take(3).all(|part| part.number >= 0.0) => "rgb",
        [first, ..] if parts.len() == 3 => if first.is_percent() { "lch" } else { "lab" },
        _ => return None,
    })
}

fn parse(typed: &str) -> Option<Color> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Some(BLACK);
    }
    let digits = typed.strip_prefix('#').unwrap_or(typed);
    if typed.len() < 10 && digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return hex(digits);
    }
    let (name, values) = match typed.split_once('(') {
        Some((name, values)) => (name.trim().to_ascii_lowercase(), values.trim_end().trim_end_matches(')')),
        None => (String::new(), typed),
    };
    let words = values.split(|c: char| c.is_whitespace() || matches!(c, ',' | '/')).filter(|word| !word.is_empty());
    let parts: Vec<Part> = words.take(6).map(Part::read).collect::<Option<_>>()?;
    let name = if name.is_empty() { guess(&parts)? } else { name.as_str() };
    let channels = if matches!(name, "device-cmyk" | "cmyk") { 4 } else { 3 };
    let alpha = match parts.len().checked_sub(channels)? {
        0 => 1.0,
        1 => parts[channels].alpha()?,
        _ => return None,
    };
    let [first, second, third] = [parts[0], parts[1], parts[2]];
    match name {
        "rgb" | "rgba" => rgb([first, second, third], alpha),
        "hsl" | "hsla" => Some(Color::hsl(first.angle()?, second.share()?, third.share()?, alpha)),
        "hwb" => Some(Color::hwb(first.angle()?, second.share()?, third.share()?, alpha)),
        // Here a number without a sign is a share of 1.
        "device-cmyk" | "cmyk" => {
            let ink = |part: Part| if part.is_percent() { Some(part.number) } else { part.plain().map(|share| share * 100.0) };
            Some(Color::cmyk([ink(first)?, ink(second)?, ink(third)?, ink(parts[3])?], alpha))
        }
        "lab" => Some(Color::lab(first.share()?, second.plain()?, third.plain()?, alpha)),
        "lch" => Some(Color::lch(first.share()?, second.plain()?, third.angle()?, alpha)),
        _ => None,
    }
}

struct Picker;

impl App for Picker {
    fn home(&self, _: &Value) -> Value {
        json!({"server": true, "color": [0, 0, 0, 1]})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        // A half-typed value keeps the color before it on screen.
        let color = parse(kit::text(screen, "query"));
        screen["odd"] = json!(color.is_none());
        if let Some(Color { r, g, b, a }) = color {
            screen["color"] = json!([r, g, b, a]);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let [r, g, b, a] = [0, 1, 2, 3].map(|index| screen["color"][index].as_f64().unwrap_or_default());
        let color = Color::new(r, g, b, a);
        let hex = color.hex();
        let picture = format!("![{hex}]({SITE}/api/colorpng?raycast-width=350&raycast-height=350&c={})", hex.trim_start_matches('#'));
        let mut rows = vec![];
        for (name, value) in color.notations() {
            let copy = kit::copy(view, "Copy", &value, "Copied");
            let open = view.action("Open in Justcolorpicker", "open", format!("{SITE}?c={}", sdk::encode_component(&hex)));
            let icon = kit::glyph("●", &hex[..7]);
            let mut row = Row { id: name, title: name, subtitle: &value, icon, actions: vec![copy, open], ..Row::default() }.build();
            kit::aside(&mut row, &picture, &[]);
            rows.push(row);
        }
        let title = if screen["odd"] == true { format!("Not a Color Yet, Still Showing {hex}") } else { hex };
        let mut props = kit::local("Type a color, such as #fff or rgb(255, 0, 0)", false);
        props["isShowingDetail"] = json!(true);
        Page::new("Color Picker", kit::list(vec![tezbar_port_kit::ui::section(&title, rows)], props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Picker, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(typed: &str) -> Vec<String> {
        parse(typed).unwrap_or_else(|| panic!("{typed}")).notations().into_iter().map(|(_, value)| value).collect()
    }

    /// Reference values for sRGB with a D50 white point, as CSS Color 4 defines `lab()` and `lch()`.
    #[test]
    fn known_colors() {
        assert_eq!(
            all("#ff0000"),
            ["#ff0000", "rgb(255, 0, 0)", "hsl(0 100% 50%)", "hwb(0 0% 0%)", "device-cmyk(0% 100% 100% 0%)", "lab(54.29 80.81 69.89)", "lch(54.29% 106.84 40.85)"]
        );
        assert_eq!(all(""), ["#000000", "rgb(0, 0, 0)", "hsl(0 0% 0%)", "hwb(0 0% 100%)", "device-cmyk(0% 0% 0% 100%)", "lab(0 0 0)", "lch(0% 0 0)"]);
        assert_eq!(all("fff")[..5], ["#ffffff", "rgb(255, 255, 255)", "hsl(0 0% 100%)", "hwb(0 100% 0%)", "device-cmyk(0% 0% 0% 0%)"]);
        assert_eq!(all("rgba(51, 102, 153, 0.5)")[..5], ["#33669980", "rgba(51, 102, 153, 0.5)", "hsl(210 50% 40% / 0.5)", "hwb(210 20% 40% / 0.5)", "device-cmyk(67% 33% 0% 40% / 0.5)"]);
    }

    #[test]
    fn every_notation_can_be_typed() {
        for (typed, expected) in [
            ("#F0a", "#ff00aa"),
            ("336699", "#336699"),
            ("#33669980", "#33669980"),
            ("#f0a8", "#ff00aa87"),
            ("255,0,0", "#ff0000"),
            ("255 0 0 0.5", "#ff000080"),
            ("rgb(100%, 0%, 50%)", "#ff0080"),
            ("RGB (255 0 0 / 50%", "#ff000080"),
            ("120, 100%, 50%", "#00ff00"),
            ("120° 100 50", "#00ff00"),
            ("hsl(0.5turn, 100%, 50%)", "#00ffff"),
            ("hsla(-120 100% 50% / .25)", "#0000ff40"),
            ("hwb(210 20% 40%)", "#336699"),
            ("hwb(0 100% 100%)", "#808080"),
            ("0% 100% 100% 0%", "#ff0000"),
            ("device-cmyk(0 1 1 0)", "#ff0000"),
        ] {
            assert_eq!(parse(typed).map(Color::hex).as_deref(), Some(expected), "{typed}");
        }
    }

    #[test]
    fn other_texts_are_no_color() {
        for typed in ["#12", "#12345", "#ggg", "красный 🚀", "1 2", "1,2,3,4,5", "rgb(1,2)", "rgb(1,2,3,4,5)", "rgb(a,b,c)", "foo(1 2 3)", "(", "300 300 300 300", "#фыв", "1e5 2 3"] {
            assert_eq!(parse(typed), None, "{typed}");
        }
        let long = "9".repeat(10_000);
        assert_eq!(parse(&format!("rgb({long} 0 0)")).map(Color::hex).as_deref(), Some("#ff0000"));
        assert!(parse(&format!("hsl({long} 50% 50%)")).is_some());
        assert_eq!(parse(&"1 ".repeat(100_000)), None);
    }

    #[test]
    fn notations_lead_back_to_the_color() {
        for hex in ["#336699", "#010203", "#fefdfc", "#8a2be2", "#ffd700", "#7f7f7f"] {
            let color = parse(hex).unwrap();
            let [l, a, b] = color.to_lab();
            assert_eq!(Color::lab(l, a, b, 1.0).hex(), hex);
            assert_eq!(Color::lch(l, a.hypot(b), b.atan2(a).to_degrees(), 1.0).hex(), hex);
            let [h, s, l] = color.to_hsl();
            assert_eq!(Color::hsl(h, s, l, 1.0).hex(), hex);
            let [h, s, v] = color.to_hsv();
            assert_eq!(Color::hsv(h, s, v, 1.0).hex(), hex);
        }
    }
}
