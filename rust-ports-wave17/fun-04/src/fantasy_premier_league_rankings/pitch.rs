//! A squad on the pitch as a picture. The app draws SVG without fonts and without pictures inside
//! it, so letters are lines and the shirts carry the letters of the club.
use base64::{engine::general_purpose::STANDARD, Engine};
use std::fmt::Write;

/// The gap between two letters and the width of a line; capitals are 100 units high.
const GAP: f64 = 28.0;
const PEN: u32 = 17;

const WIDTH: f64 = 940.0;
const CARD: f64 = 118.0;
const BETWEEN: f64 = 30.0;
const SHIRT: f64 = 96.0;
const BAR: f64 = 26.0;
const LINE: f64 = SHIRT + 2.0 * BAR + 26.0;
const PITCH: f64 = 4.0 * LINE + 34.0;
const HEIGHT: f64 = PITCH + LINE + 44.0;

const DARK: &str = "#37003c";

#[derive(Default)]
pub struct Card {
    pub name: String,
    /// What the player has scored, or a dash before the match.
    pub points: String,
    pub club: String,
    pub keeper: bool,
    /// "C", "T" for three times the points, or "V".
    pub badge: &'static str,
    pub flagged: bool,
    /// "in" or "out" after an automatic substitution.
    pub sub: String,
    /// Above a player on the bench.
    pub label: String,
}

/// The width of a character and its lines.
fn glyph(letter: char) -> Option<(u32, &'static str)> {
    Some(match letter {
        '0' | 'O' => (60, "M30 0Q60 0 60 32V68Q60 100 30 100Q0 100 0 68V32Q0 0 30 0Z"),
        '1' => (32, "M4 20L32 0V100"),
        '2' => (60, "M2 28Q2 0 30 0Q58 0 58 28Q58 45 40 62L2 100H60"),
        '3' => (60, "M4 16Q12 0 30 0Q57 0 57 25Q57 48 28 48Q60 48 60 74Q60 100 30 100Q8 100 1 82"),
        '4' => (64, "M46 100V0L0 68H64"),
        '5' => (60, "M54 0H10L6 46Q16 36 32 36Q60 36 60 68Q60 100 30 100Q8 100 1 84"),
        '6' => (60, "M52 6Q46 0 34 0Q0 0 0 55V68Q0 100 30 100Q60 100 60 69Q60 40 31 40Q6 40 0 62"),
        '7' => (60, "M0 0H60L22 100"),
        '8' => (60, "M30 46Q4 46 4 23Q4 0 30 0Q56 0 56 23Q56 46 30 46Q60 46 60 73Q60 100 30 100Q0 100 0 73Q0 46 30 46Z"),
        '9' => (60, "M8 94Q14 100 26 100Q60 100 60 45V32Q60 0 30 0Q0 0 0 31Q0 60 29 60Q54 60 60 38"),
        'A' => (68, "M0 100L34 0L68 100M12 66H56"),
        'B' => (60, "M0 0V100H32Q60 100 60 73Q60 47 32 47H0M32 47Q55 47 55 23Q55 0 30 0H0"),
        'C' => (60, "M60 22Q52 0 31 0Q0 0 0 35V65Q0 100 31 100Q52 100 60 78"),
        'D' => (60, "M0 0V100H24Q60 100 60 62V38Q60 0 24 0Z"),
        'E' => (54, "M54 0H0V100H54M0 48H46"),
        'F' => (54, "M54 0H0V100M0 48H46"),
        'G' => (60, "M59 22Q52 0 31 0Q0 0 0 35V65Q0 100 31 100Q60 100 60 70V54H34"),
        'H' => (60, "M0 0V100M60 0V100M0 48H60"),
        'I' => (0, "M0 0V100"),
        'J' => (48, "M48 0V72Q48 100 24 100Q0 100 0 72"),
        'K' => (60, "M0 0V100M58 0L0 62M22 40L60 100"),
        'L' => (52, "M0 0V100H52"),
        'M' => (72, "M0 100V0L36 62L72 0V100"),
        'N' => (60, "M0 100V0L60 100V0"),
        'P' => (60, "M0 100V0H32Q60 0 60 28Q60 56 32 56H0"),
        'Q' => (60, "M30 0Q60 0 60 32V68Q60 100 30 100Q0 100 0 68V32Q0 0 30 0ZM36 74L62 106"),
        'R' => (60, "M0 100V0H32Q60 0 60 28Q60 56 32 56H0M32 56L60 100"),
        'S' => (60, "M57 20Q50 0 30 0Q3 0 3 25Q3 44 30 49Q60 54 60 76Q60 100 31 100Q6 100 0 78"),
        'T' => (64, "M0 0H64M32 0V100"),
        'U' => (60, "M0 0V66Q0 100 30 100Q60 100 60 66V0"),
        'V' => (66, "M0 0L33 100L66 0"),
        'W' => (88, "M0 0L22 100L44 22L66 100L88 0"),
        'X' => (62, "M0 0L62 100M62 0L0 100"),
        'Y' => (64, "M0 0L32 50L64 0M32 50V100"),
        'Z' => (60, "M0 0H60L0 100H60"),
        '.' => (0, "M0 92V100"),
        '-' => (36, "M0 52H36"),
        '\'' | '’' => (0, "M0 0V24"),
        '+' => (48, "M0 52H48M24 28V76"),
        '(' => (18, "M18 -6Q0 24 0 50Q0 76 18 106"),
        ')' => (18, "M0 -6Q18 24 18 50Q18 76 0 106"),
        '!' => (0, "M0 0V66M0 90V100"),
        '↑' => (60, "M30 100V4M0 38L30 4L60 38"),
        '↓' => (60, "M30 0V96M0 62L30 96L60 62"),
        ' ' => (20, ""),
        _ => return None,
    })
}

/// Letters of other Latin alphabets as the plain ones that can be drawn.
fn plain(name: &str) -> String {
    let mut out = String::new();
    for letter in name.chars().flat_map(char::to_uppercase) {
        out.push_str(match letter {
            'À'..='Å' | 'Ā' | 'Ă' | 'Ą' => "A",
            'Æ' => "AE",
            'Ç' | 'Ć' | 'Č' | 'Ĉ' | 'Ċ' => "C",
            'Ď' | 'Đ' | 'Ð' => "D",
            'È'..='Ë' | 'Ē' | 'Ė' | 'Ę' | 'Ě' => "E",
            'Ğ' | 'Ģ' => "G",
            'Ì'..='Ï' | 'Ī' | 'Į' | 'İ' => "I",
            'Ķ' => "K",
            'Ł' | 'Ļ' | 'Ľ' | 'Ĺ' => "L",
            'Ñ' | 'Ń' | 'Ň' | 'Ņ' => "N",
            'Ò'..='Ö' | 'Ø' | 'Ō' | 'Ő' => "O",
            'Œ' => "OE",
            'Ř' | 'Ŕ' => "R",
            'Ś' | 'Š' | 'Ş' | 'Ș' => "S",
            'Ť' | 'Ţ' | 'Ț' => "T",
            'Þ' => "TH",
            'Ù'..='Ü' | 'Ū' | 'Ů' | 'Ű' | 'Ų' => "U",
            'Ý' | 'Ÿ' => "Y",
            'Ź' | 'Ż' | 'Ž' => "Z",
            other => {
                out.push(other);
                continue;
            }
        });
    }
    out
}

/// Text around the middle (`x`, `y`), made smaller when it is wider than `room`.
fn letters(out: &mut String, text: &str, (x, y): (f64, f64), height: f64, room: f64, colour: &str) {
    let glyphs: Vec<(u32, &str)> = plain(text).chars().filter_map(glyph).take(60).collect();
    if glyphs.is_empty() {
        return;
    }
    let width: f64 = glyphs.iter().map(|(width, _)| f64::from(*width) + GAP).sum::<f64>() - GAP;
    let scale = (height / 100.0).min(room / width.max(1.0));
    let _ = write!(
        out,
        r#"<g transform="translate({:.1} {:.1}) scale({scale:.3})" fill="none" stroke="{colour}" stroke-width="{PEN}" stroke-linejoin="round">"#,
        x - width * scale / 2.0,
        y - scale * 50.0,
    );
    let mut left = 0.0;
    for (width, lines) in glyphs {
        if !lines.is_empty() {
            let _ = write!(out, r#"<path transform="translate({left:.0} 0)" d="{lines}"/>"#);
        }
        left += f64::from(width) + GAP;
    }
    out.push_str("</g>");
}

fn bar(out: &mut String, (x, y): (f64, f64), (width, height): (f64, f64), fill: &str) {
    let _ = write!(out, r#"<rect x="{x:.1}" y="{y:.1}" width="{width:.1}" height="{height:.1}" fill="{fill}"/>"#);
}

fn dot(out: &mut String, x: f64, y: f64, fill: &str, mark: &str) {
    let _ = write!(out, r##"<circle cx="{x:.1}" cy="{y:.1}" r="14" fill="{fill}" stroke="#ffffff" stroke-width="2"/>"##);
    letters(out, mark, (x, y), 12.0, 20.0, "#ffffff");
}

fn card(out: &mut String, card: &Card, x: f64, y: f64) {
    let middle = x + CARD / 2.0;
    letters(out, &card.label, (middle, y - 10.0), 11.0, CARD, DARK);
    let (shirt, letter) = if card.keeper { ("#ffd54f", DARK) } else { ("#f4f4f4", DARK) };
    let _ = write!(
        out,
        r##"<path d="M{:.1} {:.1}l24 -8h28l24 8l18 28l-18 12l-8 -10v62h-60v-62l-8 10l-18 -12z" fill="{shirt}" stroke="#8a8a8a" stroke-width="2"/>"##,
        middle - 38.0,
        y + 10.0,
    );
    letters(out, &card.club, (middle, y + 54.0), 15.0, 52.0, letter);
    if !card.badge.is_empty() {
        dot(out, x + 12.0, y + 14.0, if card.badge == "V" { "#5a5a5a" } else { DARK }, card.badge);
    }
    if card.flagged {
        dot(out, x + CARD - 12.0, y + 14.0, "#e65100", "!");
    }
    match card.sub.as_str() {
        "in" => dot(out, x + CARD - 12.0, y + SHIRT - 14.0, "#1e88e5", "↑"),
        "out" => dot(out, x + CARD - 12.0, y + SHIRT - 14.0, "#b71c1c", "↓"),
        _ => {}
    }
    bar(out, (x, y + SHIRT), (CARD, BAR), "#ffffff");
    letters(out, &card.name, (middle, y + SHIRT + BAR / 2.0), 11.0, CARD - 12.0, DARK);
    bar(out, (x, y + SHIRT + BAR), (CARD, BAR), DARK);
    letters(out, &card.points, (middle, y + SHIRT + BAR * 1.5), 12.0, CARD - 12.0, "#ffffff");
}

fn row(out: &mut String, cards: &[Card], y: f64) {
    let many = f64::from(u32::try_from(cards.len()).unwrap_or(1));
    let start = (WIDTH - many * CARD - (many - 1.0) * BETWEEN) / 2.0;
    let mut x = start;
    for one in cards {
        card(out, one, x, y);
        x += CARD + BETWEEN;
    }
}

/// The picture in markdown: goalkeeper, defenders, midfielders and forwards, and the bench.
pub fn picture(lines: &[Vec<Card>; 4], bench: &[Card]) -> String {
    let mut out = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{HEIGHT}" viewBox="0 0 {WIDTH} {HEIGHT}">"#);
    let stripe = PITCH / 8.0;
    for index in 0..8 {
        let fill = if index % 2 == 0 { "#33a856" } else { "#2f9f4f" };
        bar(&mut out, (0.0, f64::from(index) * stripe), (WIDTH, stripe + 0.5), fill);
    }
    let middle = WIDTH / 2.0;
    let _ = write!(
        out,
        r##"<path d="M40 {PITCH}V14H{:.0}V{PITCH}M{:.0} 14v130h400v-130M{:.0} 14v54h180v-54M{:.0} 144a80 80 0 0 0 160 0M{:.0} {PITCH}a90 90 0 0 1 180 0" fill="none" stroke="#e8f5ea" stroke-width="3"/>"##,
        WIDTH - 40.0,
        middle - 200.0,
        middle - 90.0,
        middle - 80.0,
        middle - 90.0,
    );
    bar(&mut out, (0.0, PITCH), (WIDTH, HEIGHT - PITCH), "#e6e6e6");
    let mut y = 26.0;
    for line in lines {
        row(&mut out, line, y);
        y += LINE;
    }
    row(&mut out, bench, PITCH + 36.0);
    out.push_str("</svg>");
    format!("![The squad on the pitch](data:image/svg+xml;base64,{})", STANDARD.encode(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(lines: &[Vec<Card>; 4], bench: &[Card]) -> String {
        let picture = picture(lines, bench);
        let encoded = picture.split_once("base64,").unwrap().1.trim_end_matches(')');
        String::from_utf8(STANDARD.decode(encoded).unwrap()).unwrap()
    }

    #[test]
    fn names_become_plain_capitals() {
        assert_eq!(plain("João Gyökeres-Šeško"), "JOAO GYOKERES-SESKO");
        assert_eq!(plain("Ødegaard ß Þór"), "ODEGAARD SS THOR");
        for letter in "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-'+()!↑↓ ".chars() {
            assert!(glyph(letter).is_some(), "{letter}");
        }
        assert!(glyph('<').is_none() && glyph('Ж').is_none());
    }

    #[test]
    fn a_full_squad_stays_within_what_the_app_draws() {
        let one = || Card { name: "Alexander-Longname <&\"".into(), points: "24 (+3)".into(), club: "NOR".into(), badge: "C", flagged: true, sub: "in".into(), label: "2. MID".into(), ..Card::default() };
        let line = |many: usize| (0..many).map(|_| one()).collect::<Vec<_>>();
        let drawn = svg(&[line(1), line(5), line(5), line(3)], &line(4));
        assert!(drawn.matches('<').count() < 8000 && drawn.len() < 256 * 1024, "{} {}", drawn.matches('<').count(), drawn.len());
        assert!(!drawn.contains("<text") && !drawn.contains("NOR") && !drawn.contains("NaN"));
        assert!(drawn.ends_with("</svg>") && drawn.matches("<g ").count() == drawn.matches("</g>").count());
    }

    #[test]
    fn an_empty_squad_is_an_empty_pitch() {
        assert!(!svg(&Default::default(), &[]).contains("<circle"));
    }

    #[test]
    fn long_text_is_made_to_fit() {
        let mut out = String::new();
        letters(&mut out, &"W".repeat(50), (50.0, 50.0), 20.0, 58.0, "#000000");
        assert!(out.contains("scale(0.010)"), "{out}");
        letters(&mut out, "😀", (0.0, 0.0), 9.0, 9.0, "#000000");
        assert_eq!(out.matches("<g ").count(), 1);
    }
}
