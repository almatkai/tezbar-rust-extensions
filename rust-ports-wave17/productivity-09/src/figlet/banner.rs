//! Puts letters side by side and lines below each other, moved together as the font allows.
use super::font::{Fit, Font};

type Rows = Vec<Vec<char>>;

/// Signs that win over an underscore.
const STRONG: &str = "|/\\[]{}()<>";
/// The kinds of signs by rank; from two different kinds the later one stays.
const RANKS: [&str; 6] = ["|", "/\\", "[]", "{}", "()", "<>"];

fn rank(c: char) -> Option<usize> {
    RANKS.iter().position(|kind| kind.contains(c))
}

/// The three rules that hold in both directions: equal signs, underscores, ranks.
fn common(rules: u8, a: char, b: char) -> Option<char> {
    if rules & 1 != 0 && a == b {
        return Some(a);
    }
    if rules & 2 != 0 {
        if a == '_' && STRONG.contains(b) {
            return Some(b);
        } else if b == '_' && STRONG.contains(a) {
            return Some(a);
        }
    }
    let (first, second) = (rank(a).filter(|_| rules & 4 != 0)?, rank(b)?);
    match first.cmp(&second) {
        std::cmp::Ordering::Less => Some(b),
        std::cmp::Ordering::Greater => Some(a),
        std::cmp::Ordering::Equal => None,
    }
}

/// What two signs of neighbouring letters become, if the rules can merge them.
fn beside(rules: u8, a: char, b: char, hard: char) -> Option<char> {
    if a == hard || b == hard {
        // The other rules never name a hard blank, except when a font uses a common sign for it.
        let both = (a == b && rules & 32 != 0).then_some(hard);
        return if a == b { both } else { common(rules & !1, a, b).or(both) };
    }
    if let Some(merged) = common(rules, a, b) {
        return Some(merged);
    }
    // A bracket and its counterpart make a bar.
    let brackets = |c: char| rank(c).filter(|rank| (2..=4).contains(rank));
    if rules & 8 != 0 && brackets(a).is_some() && brackets(a) == brackets(b) {
        return Some('|');
    }
    match (a, b) {
        ('/', '\\') if rules & 16 != 0 => Some('|'),
        ('>', '<') if rules & 16 != 0 => Some('X'),
        // The standard also makes a Y of \ and /. The library of the original does not.
        _ => None,
    }
}

/// What two signs on top of each other become, if the rules can merge them.
fn stacked(rules: u8, a: char, b: char) -> Option<char> {
    if (a, b) == ('|', '|') {
        return Some('|');
    }
    let line = rules & 8 != 0 && matches!((a, b), ('-', '_') | ('_', '-'));
    common(rules, a, b).or(line.then_some('='))
}

/// The later sign covers the earlier one, unless it is only a blank.
fn cover(a: char, b: char, hard: Option<char>) -> char {
    if b == ' ' || a != ' ' && Some(b) == hard { a } else { b }
}

/// How many columns one row of the next letter can move into the banner, but never more than `most`.
fn reach(left: &[char], right: &[char], font: &Font, most: usize) -> usize {
    let most = most.min(left.len());
    for overlap in 1..=most {
        let mut merged = false;
        for (&a, &b) in left[left.len() - overlap..].iter().zip(right) {
            if a == ' ' || b == ' ' {
                continue;
            }
            match font.across {
                Fit::Full | Fit::Touch => return overlap - 1,
                Fit::Overlap => return if a == font.hard || b == font.hard { overlap - 1 } else { overlap },
                Fit::Merge(rules) if beside(rules, a, b, font.hard).is_none() => return overlap - 1,
                Fit::Merge(_) => merged = true,
            }
        }
        if merged {
            return overlap;
        }
    }
    most
}

fn append(banner: &mut Rows, letter: &Rows, font: &Font) {
    let mut overlap = if font.across == Fit::Full { 0 } else { usize::MAX };
    for (left, right) in banner.iter().zip(letter) {
        overlap = reach(left, right, font, overlap);
    }
    for (left, right) in banner.iter_mut().zip(letter) {
        let start = left.len().saturating_sub(overlap);
        for (at, &b) in right.iter().enumerate() {
            let Some(a) = left.get_mut(start + at) else {
                left.push(b);
                continue;
            };
            let merged = match font.across {
                Fit::Merge(rules) if *a != ' ' && b != ' ' => beside(rules, *a, b, font.hard),
                _ => None,
            };
            *a = merged.unwrap_or_else(|| cover(*a, b, Some(font.hard)));
        }
    }
}

fn line(font: &Font, text: &str) -> Option<Rows> {
    let mut letters: Vec<&Rows> = text.chars().filter_map(|c| font.letter(c)).collect();
    if font.right_to_left {
        letters.reverse();
    }
    let mut banner = vec![vec![]; font.height];
    for letter in letters {
        append(&mut banner, letter, font);
    }
    for c in banner.iter_mut().flatten().filter(|c| **c == font.hard) {
        *c = ' ';
    }
    banner.iter().any(|row| !row.is_empty()).then_some(banner)
}

/// Can these two rows lie on each other? `Some(true)` when they can go no further.
fn meet(upper: &[char], lower: &[char], fit: Fit) -> Option<bool> {
    if fit == Fit::Full || upper.is_empty() || lower.is_empty() {
        return None;
    }
    let mut merged = false;
    for (&a, &b) in upper.iter().zip(lower) {
        match fit {
            _ if a == ' ' || b == ' ' => {}
            Fit::Overlap => return Some(true),
            // Bars slide into each other as far as they go.
            Fit::Merge(_) if (a, b) == ('|', '|') => {}
            Fit::Merge(rules) if stacked(rules, a, b).is_some() => merged = true,
            _ => return None,
        }
    }
    Some(merged)
}

fn below(mut banner: Rows, mut next: Rows, fit: Fit) -> Rows {
    // The first rows tell the widths.
    let (width, other) = (banner[0].len(), next[0].len());
    for row in &mut next {
        row.extend(std::iter::repeat_n(' ', width.saturating_sub(other)));
    }
    for row in &mut banner {
        row.extend(std::iter::repeat_n(' ', other.saturating_sub(width)));
    }
    let mut overlap = 0;
    for rows in 1..=banner.len() {
        let pairs = banner[banner.len() - rows..].iter().zip(&next);
        let Some(last) = pairs.map(|(upper, lower)| meet(upper, lower, fit)).try_fold(false, |last, met| met.map(|end| last || end)) else { break };
        overlap = rows;
        if last {
            break;
        }
    }
    let start = banner.len() - overlap;
    for (at, lower) in next.into_iter().enumerate() {
        let Some(upper) = banner.get_mut(start + at) else {
            banner.push(lower);
            continue;
        };
        upper.truncate(lower.len());
        for (a, b) in upper.iter_mut().zip(lower) {
            let merged = match fit {
                Fit::Merge(rules) if *a != ' ' && b != ' ' => stacked(rules, *a, b),
                _ => None,
            };
            *a = merged.unwrap_or_else(|| cover(*a, b, None));
        }
    }
    banner
}

/// The banner, or an empty text when the font knows none of the signs.
pub fn draw(font: &Font, text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let banner = text.split('\n').filter_map(|part| line(font, part)).reduce(|banner, next| below(banner, next, font.down));
    let rows: Vec<String> = banner.unwrap_or_default().iter().map(|row| row.iter().collect()).collect();
    rows.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::figlet::font::tests::sample;

    const DRAWINGS: [(u32, [&str; 2]); 9] = [
        (65, [" /\\", "/$$\\"]),
        (66, ["|_|", "|_|"]),
        (67, ["(_ ", "(__"]),
        (68, ["_ )", "__)"]),
        (69, ["--", "__"]),
        (32, ["$", "$"]),
        (33, ["><", "\\/"]),
        (0x416, ["Ж|", "|Ж"]),
        (0xC4, ["  ", "[]"]),
    ];

    /// The expected banners were drawn by figlet.js 1.7.0 with the same fonts.
    #[test]
    fn banners_are_those_of_the_original() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("../../tests/figlet.json")).unwrap();
        assert!(cases.len() > 60);
        for case in cases {
            let (header, text) = (case["header"].as_str().unwrap(), case["text"].as_str().unwrap());
            let font = Font::parse(&sample(header, &DRAWINGS)).unwrap();
            assert_eq!(draw(&font, text), case["banner"].as_str().unwrap(), "{header} {text:?}");
        }
    }

    #[test]
    fn odd_texts_do_no_harm() {
        let font = Font::parse(&sample("flf2a$ 2 2 4 15 1 0 24463 0", &DRAWINGS)).unwrap();
        for text in ["", "\n\n", "😀", "Привет", "\t\u{0}"] {
            assert_eq!(draw(&font, text), "", "{text:?}");
        }
        let start = std::time::Instant::now();
        assert!(!draw(&font, &"A ".repeat(500)).is_empty());
        assert!(!draw(&font, &"A\n".repeat(500)).is_empty());
        assert!(start.elapsed().as_secs() < 10);
    }
}
