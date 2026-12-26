//! Passwords and passphrases from the secure random source of the system.
use crate::chance;
use serde_json::Value;

const SYMBOLS: &str = "!@#$%()+;<>=?[]{}^.,";
const DIGITS: &str = "0123456789";
const UPPERCASE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const LOWERCASE: &str = "abcdefghijklmnopqrstuvwxyz";
const WORDS: usize = 24;

/// Which characters may occur: symbols, digits, capital letters, small letters.
pub struct Groups([bool; 4]);

impl From<&Value> for Groups {
    fn from(value: &Value) -> Self {
        Self([0, 1, 2, 3].map(|index| value[index] == true))
    }
}

/// A password in which every chosen group occurs. Every such password is equally likely, because
/// one that lacks a group is thrown away as a whole.
pub fn password(length: usize, groups: Groups) -> Result<String, String> {
    let chosen: Vec<&str> = [SYMBOLS, DIGITS, UPPERCASE, LOWERCASE].into_iter().zip(groups.0).filter(|(_, on)| *on).map(|(group, _)| group).collect();
    if chosen.is_empty() || length < chosen.len() {
        return Err("Include at least one kind of characters".into());
    }
    let all: Vec<char> = chosen.concat().chars().collect();
    loop {
        let made: String = (0..length).map(|_| chance::pick(&all).copied()).collect::<Result<_, _>>()?;
        if chosen.iter().all(|group| made.contains(|c| group.contains(c))) {
            return Ok(made);
        }
    }
}

/// 24 words of the English BIP-39 list, each chosen on its own.
pub fn passphrase() -> Result<String, String> {
    let words = bip39::Language::English.word_list();
    (0..WORDS).map(|_| chance::pick(words).copied()).collect::<Result<Vec<&str>, _>>().map(|chosen| chosen.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_have_the_length_and_only_the_chosen_characters() {
        let groups = [SYMBOLS, DIGITS, UPPERCASE, LOWERCASE];
        for mask in 1..16usize {
            let on = [0, 1, 2, 3].map(|bit| mask >> bit & 1 == 1);
            for length in [20, 57, 99] {
                let made = password(length, Groups(on)).unwrap();
                assert_eq!(made.len(), length);
                for (group, on) in groups.iter().zip(on) {
                    assert_eq!(made.contains(|c| group.contains(c)), on, "{mask} {group}");
                }
                assert!(made.chars().all(|c| groups.concat().contains(c)));
            }
        }
        assert!(password(20, Groups([false; 4])).is_err());
    }

    #[test]
    fn every_character_is_about_equally_frequent() {
        let mut seen = std::collections::HashMap::new();
        for _ in 0..1000 {
            for c in password(99, Groups([true; 4])).unwrap().chars() {
                *seen.entry(c).or_insert(0) += 1;
            }
        }
        // 99,000 characters over 82 kinds: about 1207 each, with a standard deviation of 35.
        assert_eq!(seen.len(), 82);
        assert!(seen.values().all(|n| (960..1460).contains(n)), "{seen:?}");
    }

    #[test]
    fn passphrases_have_24_known_words() {
        let list = bip39::Language::English.word_list();
        assert_eq!(list.len(), 2048);
        let made: Vec<String> = (0..50).map(|_| passphrase().unwrap()).collect();
        assert!(made.iter().all(|one| one.split(' ').count() == 24 && one.split(' ').all(|word| list.contains(&word))));
        assert_eq!(made.iter().collect::<std::collections::HashSet<_>>().len(), 50);
    }
}
