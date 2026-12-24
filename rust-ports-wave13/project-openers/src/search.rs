//! Matching what a person types against names and paths.

/// Every typed word occurs somewhere in the text.
pub fn contains(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

/// A score when all typed letters occur in order, higher when they are together, start a word
/// or come early. `None` when they do not match.
pub fn fuzzy(query: &str, text: &str) -> Option<i64> {
    let hay: Vec<char> = text.to_lowercase().chars().take(1024).collect();
    let mut total = 0;
    for word in query.to_lowercase().split_whitespace() {
        let needle: Vec<char> = word.chars().take(128).collect();
        total += (0..hay.len()).filter_map(|start| run(&needle, &hay, start)).max()?;
    }
    Some(total * 4 - hay.len().min(80) as i64)
}

fn run(needle: &[char], hay: &[char], start: usize) -> Option<i64> {
    if hay.get(start) != needle.first() {
        return None;
    }
    let mut score = 0;
    let mut at = start;
    let mut previous: Option<usize> = None;
    for wanted in needle {
        let found = at + hay.get(at..)?.iter().position(|c| c == wanted)?;
        let word_start = found == 0 || !hay[found - 1].is_alphanumeric();
        score += match previous {
            Some(last) if last + 1 == found => 9,
            _ if word_start => 7,
            Some(last) => 1 - (found - last).min(6) as i64,
            None => 1,
        };
        previous = Some(found);
        at = found + 1;
    }
    Some(score - start.min(12) as i64 / 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_may_be_apart_but_must_be_in_order() {
        assert!(fuzzy("tzb", "tezbar").is_some());
        assert!(fuzzy("bzt", "tezbar").is_none());
        assert!(fuzzy("прб", "Проба").is_some());
        assert!(fuzzy("🚀", "launch 🚀 pad").is_some());
        assert_eq!(fuzzy("x", ""), None);
    }

    #[test]
    fn whole_words_beat_scattered_letters() {
        assert!(fuzzy("bar", "foo-bar") > fuzzy("bar", "bzazr"));
        assert!(fuzzy("api", "api") > fuzzy("api", "my-other-api-server"));
        assert!(fuzzy("bar foo", "foo-bar").is_some());
    }

    #[test]
    fn plain_search_ignores_case_and_order() {
        assert!(contains("КОД my", "My код"));
        assert!(contains("", "anything"));
        assert!(!contains("missing", "My код"));
    }
}