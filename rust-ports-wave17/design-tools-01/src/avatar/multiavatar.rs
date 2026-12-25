//! Draws a Multiavatar from the published generator. Its file is read as data and never run: it
//! holds a table of colours (`themes`) and the shapes of sixteen characters (`sP`).
use crate::joined;
use resvg::{tiny_skia, usvg};
use sha2::{Digest, Sha256};

/// In the order in which they are chosen from the seed.
const PARTS: [&str; 6] = ["env", "clo", "head", "mouth", "eyes", "top"];
/// In the order in which they cover each other.
const LAYERS: [&str; 6] = ["env", "head", "clo", "top", "eyes", "mouth"];
/// Side of a PNG in pixels.
const SIDE: f32 = 512.0;

/// Character 0 to 15 and theme A, B or C of every part.
fn choices(seed: &str) -> Vec<(&'static str, usize, char)> {
    let hash = Sha256::digest(seed.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let digits: Vec<usize> = hash.bytes().filter(u8::is_ascii_digit).map(|b| usize::from(b - b'0')).collect();
    let choice = |(n, part): (usize, &&'static str)| {
        let pair = digits.get(2 * n).unwrap_or(&0) * 10 + digits.get(2 * n + 1).unwrap_or(&0);
        // 47/100 of the pair, rounded: 48 looks, sixteen for every theme.
        let look = (47 * pair + 50) / 100;
        (*part, look % 16, ['A', 'B', 'C'][(look / 16).min(2)])
    };
    PARTS.iter().enumerate().map(choice).collect()
}

/// The value of `var name = …`.
fn variable(source: &str, name: &str) -> Option<String> {
    let (_, rest) = source.split_once(&format!("var {name} = "))?;
    joined::read(rest, |_| None)
}

fn shape(source: &str, character: usize, part: &str) -> Option<String> {
    let (_, rest) = source.split_once(&format!("sP['{character:02}']['{part}'] = "))?;
    joined::read(rest, |name| variable(source, name))
}

/// The table of colours without its comments, which hold older colours in the same form.
fn table(source: &str) -> Option<String> {
    let (_, themes) = source.split_once("var themes")?;
    let (themes, _) = themes.split_once("var sP")?;
    Some(themes.lines().filter_map(|line| line.split("//").next()).collect())
}

fn colours(themes: &str, character: usize, theme: char, part: &str) -> Option<Vec<String>> {
    let (_, rest) = themes.split_once(&format!("\"{character:02}\":"))?;
    let (_, rest) = rest.split_once(&format!("\"{theme}\":"))?;
    let (_, rest) = rest.split_once(&format!("\"{part}\":"))?;
    let (list, _) = rest.split_once('[')?.1.split_once(']')?;
    let colour = |raw: &str| {
        let raw = raw.trim().trim_matches(['"', '\'']);
        // Some carry an opacity too, as in "#9ff3ff;opacity:0.96".
        let plain = raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'#' | b'.' | b'%' | b';' | b':' | b'-' | b' '));
        plain.then(|| raw.to_owned())
    };
    list.split(',').filter(|raw| !raw.trim().is_empty()).map(colour).collect()
}

/// Puts the colours into the places of a shape, which are written as `#…;`. Each one replaces the
/// first text that looks like its place, even one that was put there just now: the generator
/// works like that, and the same seed has to give the same picture.
fn painted(shape: &str, colours: &[String]) -> String {
    let places = shape.split('#').skip(1).filter_map(|after| Some(format!("#{};", after.split_once(';')?.0)));
    places.zip(colours).fold(shape.to_owned(), |out, (place, colour)| out.replacen(&place, &format!("{colour};"), 1))
}

pub fn draw(source: &str, seed: &str) -> Option<String> {
    let (choices, themes) = (choices(seed), table(source)?);
    let mut out = variable(source, "svgStart")?;
    for layer in LAYERS {
        let (part, character, theme) = choices.iter().find(|(part, ..)| *part == layer)?;
        out.push_str(&painted(&shape(source, *character, part)?, &colours(&themes, *character, *theme, part)?));
    }
    out.push_str(&variable(source, "svgEnd")?);
    out.starts_with("<svg ").then_some(out)
}

pub fn png(svg: &str) -> Result<Vec<u8>, String> {
    let failed = || "This avatar could not be drawn".to_owned();
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).map_err(|_| failed())?;
    let scale = SIDE / tree.size().width().max(tree.size().height());
    let mut canvas = tiny_skia::Pixmap::new(SIDE as u32, SIDE as u32).ok_or_else(failed)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut canvas.as_mut());
    canvas.encode_png().map_err(|_| failed())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A generator with the structure of the real one and shapes of our own.
    fn generator() -> String {
        let mut source = String::from("var themes = {\n");
        for n in 0..16 {
            source.push_str(&format!("\"{n:02}\": {{"));
            for theme in ["A", "B", "C"] {
                source.push_str(&format!("\"{theme}\": {{"));
                for part in PARTS {
                    source.push_str(&format!("\n// \"{part}\": [\"old\"],\n\"{part}\": [\"#{n:02}{n:02}{n:02}\", \"none;opacity:0.5\"],"));
                }
                source.push_str("},");
            }
            source.push_str("},\n");
        }
        source.push_str("};\nvar sP = [];\nvar svgStart = '<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 20 20\">';\nvar svgEnd = '</svg>';\nvar str = 'stroke:';\n");
        for n in 0..16 {
            for part in PARTS {
                source.push_str(&format!("sP['{n:02}']['{part}'] = '<path d=\"M0 0h9v9z\" id=\"{part}-{n}\" style=\"fill:#01;' + str + '#fff;\"/>';\n"));
            }
        }
        source
    }

    #[test]
    fn a_seed_always_gives_the_same_choice() {
        // sha256("a") starts with ca978112ca1bbdcafac231b39a23dc4d: digits 97 81 12 12 31 39.
        let made: Vec<(usize, char)> = choices("a").into_iter().map(|(_, n, theme)| (n, theme)).collect();
        assert_eq!(made, [(14, 'C'), (6, 'C'), (6, 'A'), (6, 'A'), (15, 'A'), (2, 'B')]);
        assert_eq!(choices("").len(), 6);
    }

    #[test]
    fn layers_are_put_together() {
        let svg = draw(&generator(), "a").unwrap();
        assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
        let at = |id: &str| svg.find(id).unwrap_or_else(|| panic!("{id} in {svg}"));
        assert!(at("env-14") < at("head-6") && at("head-6") < at("clo-6") && at("clo-6") < at("top-2") && at("eyes-15") < at("mouth-6"));
        assert!(svg.contains("fill:#141414;stroke:none;opacity:0.5;") && !svg.contains("old"), "{svg}");
        assert!(png(&svg).unwrap().starts_with(b"\x89PNG"));
        assert_eq!(painted("fill:#01;#я;x", &["red".into()]), "fill:red;#я;x");
        assert_eq!(painted("#", &["red".into()]), "#");
        for broken in ["", "var themes = {", "var svgStart = '<svg ';", "привет"] {
            assert_eq!(draw(broken, "a"), None, "{broken}");
        }
        assert!(png("nope").is_err());
    }
}
