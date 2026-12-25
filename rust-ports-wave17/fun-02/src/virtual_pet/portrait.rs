//! Drawings of the six animals, awake and asleep. The animations of the original belong to somebody
//! else.
use crate::art;

struct Look {
    fur: &'static str,
    /// Muzzle and cheeks.
    light: &'static str,
    /// Inside of the ears, stripes and other marks.
    dark: &'static str,
    ears: &'static str,
    marks: &'static str,
}

const POINTED: &str = "M42 84L40 22L88 48ZM158 84L160 22L112 48Z";
const ROUND: &str = "M34 62A24 24 0 1 1 82 62A24 24 0 1 1 34 62ZM118 62A24 24 0 1 1 166 62A24 24 0 1 1 118 62Z";
const ARMS: &str = "M44 120Q22 176 48 184Q66 184 64 150Q68 192 92 188Q104 184 96 150H104Q96 184 108 188Q132 192 136 150Q134 184 152 184Q178 176 156 120Z";

fn look(key: &str) -> Look {
    let (fur, light, dark, ears, marks) = match key {
        "fox" => ("#E8752A", "#FFF3E6", "#5A2E12", POINTED, "M52 72L50 40L74 56ZM148 72L150 40L126 56Z"),
        "panda" => ("#B4472A", "#FBEBDD", "#4A1D12", ROUND, "M60 112Q70 88 84 104L78 140Q62 136 60 112ZM140 112Q130 88 116 104L122 140Q138 136 140 112Z"),
        "ferret" => ("#C9A67E", "#FBF3E8", "#5B4331", ROUND, "M46 92Q100 74 154 92Q152 118 126 116Q100 104 74 116Q48 118 46 92Z"),
        "octopus" => ("#B565C9", "#E2B4EE", "#8A3FA0", ARMS, "M62 60A7 7 0 1 1 76 60A7 7 0 1 1 62 60ZM122 46A9 9 0 1 1 140 46A9 9 0 1 1 122 46Z"),
        "pig" => ("#F4A6B7", "#F7C3CE", "#D9718A", POINTED, "M52 72L50 40L74 56ZM148 72L150 40L126 56Z"),
        _ => ("#8D939B", "#F2F3F5", "#4B5158", POINTED, "M94 40H106L102 68H98ZM76 44L84 42L88 64ZM124 44L116 42L112 64Z"),
    };
    Look { fur, light, dark, ears, marks }
}

fn path(lines: &str, fill: &str) -> String {
    format!(r#"<path d="{lines}" fill="{fill}"/>"#)
}

fn oval(x: u32, y: u32, width: u32, height: u32, fill: &str) -> String {
    format!(r#"<ellipse cx="{x}" cy="{y}" rx="{width}" ry="{height}" fill="{fill}"/>"#)
}

fn line(lines: &str, colour: &str, width: u32) -> String {
    format!(r#"<path d="{lines}" fill="none" stroke="{colour}" stroke-width="{width}" stroke-linecap="round"/>"#)
}

fn eyes(asleep: bool, ink: &str) -> String {
    if asleep {
        return line("M62 106Q72 116 82 106M118 106Q128 116 138 106", ink, 5);
    }
    [(72, 104), (128, 104)].map(|(x, y)| oval(x, y, 9, 11, ink) + &oval(x + 3, y - 4, 3, 3, "#FFFFFF")).concat()
}

/// The animal as a picture address.
pub fn uri(key: &str, asleep: bool) -> String {
    let look = look(key);
    let ink = "#1F1F24";
    let mut out = path(look.ears, look.fur) + &oval(100, 106, 68, 62, look.fur) + &path(look.marks, look.dark);
    out.push_str(&oval(100, 138, if key == "octopus" { 20 } else { 34 }, 24, look.light));
    // Dark marks around the eyes would hide them.
    let eye = if matches!(key, "panda" | "ferret") { "#FFFFFF" } else { ink };
    out.push_str(&eyes(asleep, eye));
    match key {
        "pig" => {
            out.push_str(&oval(100, 130, 24, 17, look.dark));
            out.push_str(&(oval(91, 130, 4, 7, ink) + &oval(109, 130, 4, 7, ink)));
        }
        "octopus" => {}
        _ => out.push_str(&oval(100, 126, 9, 6, ink)),
    }
    out.push_str(&line(if asleep { "M94 150H106" } else { "M86 144Q100 158 114 144" }, ink, 4));
    if key == "cat" {
        out.push_str(&line("M56 128L22 120M56 138L22 142M144 128L178 120M144 138L178 142", look.dark, 3));
    }
    if asleep {
        for (x, y, height) in [(160.0, 44.0, 14.0), (176.0, 28.0, 18.0)] {
            out.push_str(&art::text("Z", x, y, height, "#8E8E93"));
        }
    }
    art::uri(200, 200, &out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::collections::BTreeSet;

    #[test]
    fn every_animal_has_two_pictures_of_its_own() {
        let mut all = BTreeSet::new();
        for (key, _) in super::super::KINDS {
            for asleep in [false, true] {
                let uri = uri(key, asleep);
                let svg = String::from_utf8(STANDARD.decode(uri.trim_start_matches("data:image/svg+xml;base64,")).unwrap()).unwrap();
                assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>") && !svg.contains("<text"), "{key}");
                assert_eq!(svg.matches('<').count(), svg.matches('>').count());
                all.insert(uri);
            }
        }
        assert_eq!(all.len(), 12);
    }
}
