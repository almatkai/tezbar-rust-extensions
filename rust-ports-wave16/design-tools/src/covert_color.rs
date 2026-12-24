//! Convert Color: a colour in HEX, RGB, HSL or by CSS name, written in all the other forms.
use crate::{
    color::{self, Rgb},
    shared::{self, Step},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "Convert Color";

/// The named colours of the CSS standard.
const NAMES: &str = "aliceblue f0f8ff antiquewhite faebd7 aqua 00ffff aquamarine 7fffd4 azure f0ffff beige f5f5dc \
bisque ffe4c4 black 000000 blanchedalmond ffebcd blue 0000ff blueviolet 8a2be2 brown a52a2a burlywood deb887 \
cadetblue 5f9ea0 chartreuse 7fff00 chocolate d2691e coral ff7f50 cornflowerblue 6495ed cornsilk fff8dc \
crimson dc143c cyan 00ffff darkblue 00008b darkcyan 008b8b darkgoldenrod b8860b darkgray a9a9a9 darkgreen 006400 \
darkgrey a9a9a9 darkkhaki bdb76b darkmagenta 8b008b darkolivegreen 556b2f darkorange ff8c00 darkorchid 9932cc \
darkred 8b0000 darksalmon e9967a darkseagreen 8fbc8f darkslateblue 483d8b darkslategray 2f4f4f \
darkslategrey 2f4f4f darkturquoise 00ced1 darkviolet 9400d3 deeppink ff1493 deepskyblue 00bfff dimgray 696969 \
dimgrey 696969 dodgerblue 1e90ff firebrick b22222 floralwhite fffaf0 forestgreen 228b22 fuchsia ff00ff \
gainsboro dcdcdc ghostwhite f8f8ff gold ffd700 goldenrod daa520 gray 808080 green 008000 greenyellow adff2f \
grey 808080 honeydew f0fff0 hotpink ff69b4 indianred cd5c5c indigo 4b0082 ivory fffff0 khaki f0e68c \
lavender e6e6fa lavenderblush fff0f5 lawngreen 7cfc00 lemonchiffon fffacd lightblue add8e6 lightcoral f08080 \
lightcyan e0ffff lightgoldenrodyellow fafad2 lightgray d3d3d3 lightgreen 90ee90 lightgrey d3d3d3 lightpink ffb6c1 \
lightsalmon ffa07a lightseagreen 20b2aa lightskyblue 87cefa lightslategray 778899 lightslategrey 778899 \
lightsteelblue b0c4de lightyellow ffffe0 lime 00ff00 limegreen 32cd32 linen faf0e6 magenta ff00ff maroon 800000 \
mediumaquamarine 66cdaa mediumblue 0000cd mediumorchid ba55d3 mediumpurple 9370db mediumseagreen 3cb371 \
mediumslateblue 7b68ee mediumspringgreen 00fa9a mediumturquoise 48d1cc mediumvioletred c71585 midnightblue 191970 \
mintcream f5fffa mistyrose ffe4e1 moccasin ffe4b5 navajowhite ffdead navy 000080 oldlace fdf5e6 olive 808000 \
olivedrab 6b8e23 orange ffa500 orangered ff4500 orchid da70d6 palegoldenrod eee8aa palegreen 98fb98 \
paleturquoise afeeee palevioletred db7093 papayawhip ffefd5 peachpuff ffdab9 peru cd853f pink ffc0cb plum dda0dd \
powderblue b0e0e6 purple 800080 rebeccapurple 663399 red ff0000 rosybrown bc8f8f royalblue 4169e1 \
saddlebrown 8b4513 salmon fa8072 sandybrown f4a460 seagreen 2e8b57 seashell fff5ee sienna a0522d silver c0c0c0 \
skyblue 87ceeb slateblue 6a5acd slategray 708090 slategrey 708090 snow fffafa springgreen 00ff7f steelblue 4682b4 \
tan d2b48c teal 008080 thistle d8bfd8 tomato ff6347 turquoise 40e0d0 violet ee82ee wheat f5deb3 white ffffff \
whitesmoke f5f5f5 yellow ffff00 yellowgreen 9acd32";

fn names() -> impl Iterator<Item = (&'static str, Rgb)> {
    let mut words = NAMES.split_whitespace();
    std::iter::from_fn(move || Some((words.next()?, color::parse_hex(words.next()?)?)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Color {
    rgb: Rgb,
    alpha: f64,
}

impl Color {
    fn solid(rgb: Rgb) -> Self {
        Self { rgb, alpha: 1.0 }
    }
}

/// A hex code that may still be incomplete: one to four digits are doubled, missing ones are
/// filled with 0, and a missing alpha means opaque.
fn from_hex(text: &str) -> Option<Color> {
    let mut digits: Vec<char> = text.chars().collect();
    if digits.is_empty() || digits.len() > 8 || !digits.iter().all(char::is_ascii_hexdigit) {
        return None;
    }
    if digits.len() <= 4 {
        digits = digits.into_iter().flat_map(|c| [c, c]).collect();
    }
    digits.resize(digits.len().max(6), '0');
    digits.resize(8, 'f');
    let (rgb, alpha): (String, String) = (digits[..6].iter().collect(), digits[6..].iter().collect());
    Some(Color { rgb: color::parse_hex(&rgb)?, alpha: f64::from(u8::from_str_radix(&alpha, 16).ok()?) / 255.0 })
}

/// The numbers of `rgb(…)` or `hsl(…)`; the flag says that a number is a percentage. Units and
/// brackets are ignored, so that a half-typed colour already gives a result.
fn numbers(text: &str) -> Vec<(f64, bool)> {
    let part = |part: &str| {
        let number: String = part.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-')).collect();
        Some((number.parse().ok().filter(|n: &f64| n.is_finite())?, part.contains('%')))
    };
    text.split([',', '/', ' ', '(', ')', '\t']).filter_map(part).take(4).collect()
}

fn alpha(value: Option<&(f64, bool)>) -> f64 {
    let value = value.map_or(1.0, |(n, percent)| if *percent { n / 100.0 } else { *n });
    if (0.0..=1.0).contains(&value) { value } else { 1.0 }
}

fn from_rgb(text: &str) -> Option<Color> {
    let numbers = numbers(text);
    let channel = |at: usize| {
        let (n, percent) = numbers.get(at).copied().unwrap_or((0.0, false));
        (if percent { n * 2.55 } else { n }).clamp(0.0, 255.0).round() as u8
    };
    (!numbers.is_empty()).then(|| Color { rgb: [channel(0), channel(1), channel(2)], alpha: alpha(numbers.get(3)) })
}

fn from_hsl(text: &str) -> Option<Color> {
    let numbers = numbers(text);
    let hue = numbers.first()?.0.rem_euclid(360.0);
    // A fraction such as 0.5 means 50 %.
    let part = |at: usize, missing: f64| match numbers.get(at) {
        Some((n, false)) if *n <= 1.0 => n.max(0.0),
        Some((n, _)) => (n / 100.0).clamp(0.0, 1.0),
        None => missing,
    };
    let (saturation, lightness) = (part(1, 1.0), part(2, 0.5));
    let spread = saturation * lightness.min(1.0 - lightness);
    let channel = |offset: f64| {
        let k = (offset + hue / 30.0) % 12.0;
        ((lightness - spread * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0).round() as u8
    };
    Some(Color { rgb: [channel(0.0), channel(8.0), channel(4.0)], alpha: alpha(numbers.get(3)) })
}

fn hsl(rgb: Rgb) -> [f64; 3] {
    let [r, g, b] = rgb.map(|channel| f64::from(channel) / 255.0);
    let (high, low) = (r.max(g).max(b), r.min(g).min(b));
    let (sum, range) = (high + low, high - low);
    if range == 0.0 {
        return [0.0, 0.0, high];
    }
    let hue = if high == r {
        (g - b) / range
    } else if high == g {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    [(hue * 60.0).rem_euclid(360.0), range / (1.0 - (sum - 1.0).abs()), sum / 2.0]
}

/// The colour in every form, with a label for each.
fn forms(Color { rgb, alpha }: Color) -> Vec<(String, String)> {
    let clear = alpha < 1.0;
    let mut forms = Vec::new();
    if !clear {
        forms.extend(names().find(|(_, known)| *known == rgb).map(|(name, _)| (name.to_owned(), "CSS Named Color".to_owned())));
    }
    let (letter, tail) = if clear { ("a", format!(", {}", shared::short(alpha, 2))) } else { ("", String::new()) };
    let suffix = letter.to_uppercase();
    let hex = color::hex(rgb) + &if clear { format!("{:02x}", (alpha * 255.0).round() as u8) } else { String::new() };
    let [r, g, b] = rgb;
    let [pr, pg, pb] = rgb.map(|channel| (f64::from(channel) / 2.55).round());
    let [h, s, l] = hsl(rgb);
    let (h, s, l) = (h.round() % 360.0, (s * 100.0).round(), (l * 100.0).round());
    forms.push((hex, "CSS Hexadecimal".into()));
    forms.push((format!("rgb{letter}({r}, {g}, {b}{tail})"), format!("CSS RGB{suffix}")));
    forms.push((format!("rgb{letter}({pr}%, {pg}%, {pb}%{tail})"), format!("CSS Percentage RGB{suffix}")));
    forms.push((format!("hsl{letter}({h}, {s}%, {l}%{tail})"), format!("CSS HSL{suffix}")));
    forms
}

/// The colour that was typed, and names that contain the typed word.
fn read(text: &str) -> (Option<Color>, Vec<(&'static str, Rgb)>) {
    let text = text.trim().to_lowercase();
    if let Some(digits) = text.strip_prefix('#') {
        return (from_hex(digits), vec![]);
    }
    if text.starts_with("rgb") {
        return (from_rgb(&text), vec![]);
    }
    if text.starts_with("hsl") {
        return (from_hsl(&text), vec![]);
    }
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_alphabetic()) {
        // Six digits without the # are common in design tools.
        let digits = text.bytes().all(|b| b.is_ascii_hexdigit()) && matches!(text.len(), 3 | 6 | 8);
        return (from_hex(&text).filter(|_| digits), vec![]);
    }
    let mut found: Vec<_> = names().filter(|(name, _)| name.contains(&text)).collect();
    let exact = found.iter().position(|(name, _)| *name == text);
    let one = exact.or((found.len() == 1).then_some(0)).map(|at| found.remove(at).1);
    match one {
        Some(rgb) => (Some(Color::solid(rgb)), found),
        None if found.is_empty() => (from_hex(&text), found),
        None => (None, found),
    }
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(shared::top(state), "q");
    let (color, others) = read(query);
    let mut sections = Vec::new();
    if let Some(color) = color {
        let icon = color::dot(color.rgb, color.alpha);
        let rows = forms(color).into_iter().map(|(text, label)| {
            let actions = vec![view.action("Copy to Clipboard", "copy", text.as_str())];
            let mut row = ui::list_item(&label, &text, &label, None, actions);
            row["props"]["icon"] = icon.clone();
            row
        });
        sections.push(ui::section("Color", rows.collect()));
    }
    if !others.is_empty() {
        let rows = others.into_iter().map(|(name, rgb)| {
            let actions = vec![view.action("Copy to Clipboard", "copy", name), view.action("Convert This Color", "convert", name)];
            let mut row = ui::list_item(&format!("name-{name}"), name, "CSS Named Color", Some(&color::hex(rgb)), actions);
            row["props"]["icon"] = color::dot(rgb, 1.0);
            row
        });
        sections.push(ui::section("Named Colors", rows.collect()));
    }
    if sections.is_empty() {
        let (title, hint) = if query.is_empty() {
            ("Type a color", "For example #1e90ff, rgb(30, 144, 255), hsl(210, 100%, 56%) or a CSS name")
        } else {
            ("This is not a color", "Use a hex code with #, rgb(…), hsl(…) or a CSS name")
        };
        sections.push(ui::empty("List.EmptyView", title, hint, &[]));
    }
    let props = shared::searchable(state, "Type a color");
    shared::finish(view, state, TITLE, ui::node("List", props, sections))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let first = json!({"q": ui::clean_line(ui::text(&payload["argumentValues"], "queryText"), 200)});
    match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, name) if verb == "convert" => shared::set(state, "q", name),
        _ => {}
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(text: &str) -> Vec<String> {
        read(text).0.map(forms).unwrap_or_default().into_iter().map(|(text, _)| text).collect()
    }

    #[test]
    fn a_color_is_written_in_every_form() {
        let blue = ["dodgerblue", "#1e90ff", "rgb(30, 144, 255)", "rgb(12%, 56%, 100%)", "hsl(210, 100%, 56%)"];
        for text in ["#1E90FF", "1e90ff", "rgb(30,144,255)", "RGB 30 144 255", "dodgerblue", "hsl(209.6, 100%, 55.9%)"] {
            assert_eq!(written(text), blue, "{text}");
        }
        assert_eq!(written("#1e90ff80"), ["#1e90ff80", "rgba(30, 144, 255, 0.5)", "rgba(12%, 56%, 100%, 0.5)", "hsla(210, 100%, 56%, 0.5)"]);
        assert_eq!(written("rgb(30 144 255 / 50%)")[0], "#1e90ff80");
        assert_eq!(written("#fff")[4], "hsl(0, 0%, 100%)");
    }

    #[test]
    fn a_color_can_be_incomplete() {
        assert_eq!([&written("#a")[0], &written("#ab")[0], &written("#12345")[0]], ["#aa0000", "#aabb00", "#123450"]);
        assert_eq!(written("rgb(255")[0], "red");
        assert_eq!(written("hsl(120")[0], "lime");
        assert_eq!(written("hsl(-120, 100, 50)")[0], "blue");
        assert_eq!(written("hsl(0, 0.5, 0.5)")[0], "#bf4040");
    }

    #[test]
    fn names_are_found_by_part() {
        assert_eq!(names().count(), 148);
        let (color, others) = read("red");
        assert_eq!(color, Some(Color::solid([255, 0, 0])));
        assert!(others.iter().any(|(name, _)| *name == "darkred"));
        assert_eq!((read("slate").0, read("slate").1.len()), (None, 9));
        assert_eq!(written("rebecca")[0], "rebeccapurple");
        // A word that is no name but could be a hex code.
        assert_eq!(written("fade")[0], "#ffaaddee");
    }

    #[test]
    fn other_text_gives_nothing() {
        for bad in ["", "#", "#ggg", "#123456789", "12", "rgb(", "hsl()", "привет", "🎨", "red!", "rgb(-, .)"] {
            assert!(written(bad).is_empty(), "{bad}");
        }
        written(&format!("rgb({})", "9".repeat(5000)));
    }
}
