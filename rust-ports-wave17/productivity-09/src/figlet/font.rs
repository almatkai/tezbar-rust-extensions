//! Reads the FIGfont format, version 2: a header line with the layout rules, comments, then the
//! letters as blocks of lines whose ends are marked.
use std::collections::HashMap;

/// How far two letters (or two lines of a banner) may move towards each other.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    /// They keep their full size.
    Full,
    /// Until they touch.
    Touch,
    /// One column or row more; the later one covers the earlier one.
    Overlap,
    /// One more, but only where these rules can merge the two signs. A bit per rule.
    Merge(u8),
}

#[derive(Debug)]
pub struct Font {
    /// The sign that stands for a space nothing may move into.
    pub hard: char,
    pub height: usize,
    pub across: Fit,
    pub down: Fit,
    pub right_to_left: bool,
    letters: HashMap<u32, Vec<Vec<char>>>,
}

/// The letters every font has, in this order: ASCII and seven German ones.
fn standard() -> impl Iterator<Item = u32> {
    (32..=126).chain([196, 214, 220, 228, 246, 252, 223])
}

/// The number a text starts with.
fn number(raw: &str) -> Option<i32> {
    let raw = raw.trim_start();
    let end = raw.char_indices().find(|(at, c)| !(c.is_ascii_digit() || *at == 0 && matches!(c, '-' | '+'))).map_or(raw.len(), |(at, _)| at);
    raw[..end].parse().ok()
}

/// A letter number: decimal, octal with a leading 0, or hexadecimal with 0x. Negative ones belong
/// to translation tables and are read, but never drawn.
fn code(raw: &str) -> Option<i64> {
    let (sign, digits) = raw.strip_prefix('-').map_or((1, raw), |digits| (-1, digits));
    let value = if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16)
    } else if digits.len() > 1 && digits.starts_with('0') {
        i64::from_str_radix(digits, 8)
    } else {
        digits.parse()
    };
    value.ok()?.checked_mul(sign)
}

fn layout(old: i32, full: Option<i32>) -> (Fit, Fit) {
    let bits = full.unwrap_or(0).max(0);
    let rules = |shift: u32, count: u32| u8::try_from((bits >> shift) & ((1 << count) - 1)).unwrap_or(0);
    let overlap = |rules: u8| if rules == 0 { Fit::Overlap } else { Fit::Merge(rules) };
    let across = match (bits & 128 != 0, bits & 64 != 0) {
        (true, _) => overlap(rules(0, 6)),
        (_, true) => Fit::Touch,
        _ if old == 0 => Fit::Touch,
        _ if old == -1 => Fit::Full,
        _ => overlap(rules(0, 6)),
    };
    let down = match (bits & 16384 != 0, bits & 8192 != 0, rules(8, 5)) {
        (true, _, rules) => overlap(rules),
        (_, true, _) => Fit::Touch,
        (_, _, 0) => Fit::Full,
        (_, _, rules) => Fit::Merge(rules),
    };
    (across, down)
}

/// A line of a letter without its end mark: the last sign, however often it stands there.
fn row(line: &str) -> Vec<char> {
    let mark = line.chars().next_back();
    line.trim_end_matches(|c| Some(c) == mark).chars().collect()
}

impl Font {
    pub fn parse(source: &str) -> Result<Self, String> {
        let source = source.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines = source.split('\n');
        let header: Vec<&str> = lines.next().unwrap_or_default().split(' ').collect();
        let broken = || "The font file is damaged".to_owned();
        let field = |at: usize| header.get(at).and_then(|raw| number(raw));
        let hard = header[0].strip_prefix("flf2a").or_else(|| header[0].get(5..)).and_then(|rest| rest.chars().next()).ok_or_else(broken)?;
        let height = field(1).and_then(|n| usize::try_from(n).ok()).filter(|n| (1..=100).contains(n)).ok_or_else(broken)?;
        let old = field(4).ok_or_else(broken)?;
        let comments = field(5).and_then(|n| usize::try_from(n).ok()).ok_or_else(broken)?;
        // The original's drawing library looks at the old layout number only in headers that end there.
        let full = if header.len() > 6 { field(7) } else { Some(old) };
        let (across, down) = layout(old, full);
        let mut lines = lines.skip(comments);
        let mut letters = HashMap::new();
        for letter in standard() {
            let rows: Vec<Vec<char>> = lines.by_ref().take(height).map(row).collect();
            if rows.len() < height {
                return Err(broken());
            }
            letters.insert(letter, rows);
        }
        // The other letters come with their number. A line without one ends the font.
        while let Some(letter) = lines.next().and_then(|line| code(line.split([' ', '\t']).next()?)) {
            let mut rows: Vec<Vec<char>> = lines.by_ref().take(height).map(row).collect();
            rows.resize(height, vec![]);
            if let Ok(letter) = u32::try_from(letter) {
                letters.insert(letter, rows);
            }
        }
        Ok(Self { hard, height, across, down, right_to_left: field(6) == Some(1), letters })
    }

    pub fn letter(&self, c: char) -> Option<&Vec<Vec<char>>> {
        self.letters.get(&u32::from(c))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A font of two rows. Letters without a drawing of their own are "?!" over "??".
    pub fn sample(header: &str, drawings: &[(u32, [&str; 2])]) -> String {
        let mut out = format!("{header}\nmade for this test\n");
        let drawing = |letter: u32| drawings.iter().find(|(drawn, _)| *drawn == letter).map_or(["?!", "??"], |(_, rows)| *rows);
        for letter in standard() {
            let [top, bottom] = drawing(letter);
            out.push_str(&format!("{top}@\n{bottom}@@\n"));
        }
        for (letter, [top, bottom]) in drawings.iter().filter(|(letter, _)| standard().all(|known| known != *letter)) {
            out.push_str(&format!("0x{letter:X} NAME\n{top}@\n{bottom}@@\n"));
        }
        out
    }

    #[test]
    fn headers_give_the_layout() {
        for (old, full, across, down) in [
            (0, Some(64), Fit::Touch, Fit::Full),
            (-1, Some(0), Fit::Full, Fit::Full),
            (15, Some(24463), Fit::Merge(15), Fit::Merge(31)),
            (0, Some(128 + 16384), Fit::Overlap, Fit::Overlap),
            (3, Some(3), Fit::Merge(3), Fit::Full),
            (3, None, Fit::Overlap, Fit::Full),
            (0, None, Fit::Touch, Fit::Full),
            (-1, Some(-1), Fit::Full, Fit::Full),
            (0, Some(8192 + 256), Fit::Touch, Fit::Touch),
            (0, Some(512), Fit::Touch, Fit::Merge(2)),
        ] {
            assert_eq!(layout(old, full), (across, down), "{old} {full:?}");
        }
    }

    #[test]
    fn letters_are_read() {
        let font = Font::parse(&sample("flf2a$ 2 2 4 -1 1 0 0 1", &[(65, ["/\\", "$$"]), (0x416, ["Ж", "  "])])).unwrap();
        assert_eq!((font.hard, font.height, font.right_to_left), ('$', 2, false));
        assert_eq!(font.letter('A').unwrap()[1], ['$', '$']);
        assert_eq!(font.letter('Ж').unwrap()[1], [' ', ' ']);
        assert!(font.letter('😀').is_none());
        assert_eq!((code("0x41"), code("0101"), code("65"), code("-0x02"), code("0"), code("Z")), (Some(65), Some(65), Some(65), Some(-2), Some(0), None));
    }

    #[test]
    fn damaged_fonts_are_refused() {
        for bad in ["", "flf2a", "flf2a$ x 2 4 -1 1", "flf2a$ 0 2 4 -1 1", "flf2a$ 2 2 4 -1 1\nc\n@@\n", "<html>404</html>", "flf2a$ 99999999999 1 1 1 1", "ффф"] {
            assert!(Font::parse(bad).is_err(), "{bad}");
        }
    }
}
