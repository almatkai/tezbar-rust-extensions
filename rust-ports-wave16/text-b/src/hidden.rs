//! Finds characters that take part in a text without being seen.

/// Format characters, fillers, variation selectors and tags, wherever they stand.
fn unseen(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180d}' | '\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

fn pictogram(c: char) -> bool {
    matches!(c, '©' | '®' | '‼' | '⁉' | '™' | 'ℹ' | '\u{2190}'..='\u{21ff}' | '\u{2300}'..='\u{27bf}'
        | '\u{2934}' | '\u{2935}' | '\u{2b00}'..='\u{2bff}' | '〰' | '〽' | '㊗' | '㊙' | '\u{1f000}'..='\u{1faff}')
}

/// For every character, whether it is hidden. Marks that hold an emoji together, as in 👨‍👩‍👧,
/// ❤️, 1️⃣ and 🏴󠁧󠁢󠁥󠁮󠁧󠁿, belong to what is seen.
pub fn marks(chars: &[char]) -> Vec<bool> {
    let mut hidden: Vec<bool> = chars.iter().map(|c| unseen(*c)).collect();
    let at = |index: usize| chars.get(index).copied().unwrap_or(' ');
    for index in 1..chars.len() {
        let before = at(index - 1);
        let part_of_emoji = match chars[index] {
            '\u{fe0f}' => pictogram(before) || (matches!(before, '0'..='9' | '#' | '*') && at(index + 1) == '\u{20e3}'),
            '\u{200d}' => {
                let emoji = pictogram(before) || (before == '\u{fe0f}' && !hidden[index - 1]);
                emoji && pictogram(at(index + 1))
            }
            _ => false,
        };
        if part_of_emoji {
            hidden[index] = false;
        }
        // The flags of England, Scotland and Wales spell a region of five or six letters.
        if before == '🏴' {
            let tags = chars[index..].iter().take_while(|c| matches!(c, '\u{e0020}'..='\u{e007e}')).count();
            if (4..=6).contains(&tags) && at(index + tags) == '\u{e007f}' {
                hidden[index..=index + tags].fill(false);
            }
        }
    }
    hidden
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        chars.iter().zip(marks(&chars)).filter(|(_, hidden)| !hidden).map(|(c, _)| *c).collect()
    }

    #[test]
    fn hidden_characters_are_found() {
        assert_eq!(seen("\u{feff}П\u{200b}ри\u{ad}вет\u{2060}\u{200d}!\u{e0041}\u{fe0f}\u{3164}"), "Привет!");
        assert_eq!(seen("🏴\u{e0041}\u{e0042}"), "🏴");
        assert_eq!(seen("a\u{200d}👩\u{200d}b"), "a👩b");
        assert_eq!(seen(""), "");
    }

    #[test]
    fn emoji_stay_whole() {
        for text in ["👨‍👩‍👧", "❤️", "❤️‍🔥", "1️⃣", "👩🏽‍💻", "🏴󠁧󠁢󠁥󠁮󠁧󠁿", "🏳️‍🌈", "é ü й"] {
            assert_eq!(seen(text), text);
        }
    }
}
