//! Byte pair encoding with the published vocabularies of OpenAI's tiktoken.
use base64::{engine::general_purpose::STANDARD, Engine};
use regex::Regex;
use std::{cmp::Reverse, collections::{BinaryHeap, HashMap}};

const END_OF_TEXT: &str = "<|endoftext|>";
const PREFIX: &str = "<|fim_prefix|>";
const MIDDLE: &str = "<|fim_middle|>";
const SUFFIX: &str = "<|fim_suffix|>";
const END_OF_PROMPT: &str = "<|endofprompt|>";

/// How each encoding cuts a text into pieces. The published patterns end with a look ahead that
/// leaves the last space in front of a word to that word; `pieces` does that part.
const SPLIT_50K: &str = r"'(?:[sdmt]|ll|ve|re)| ?\p{L}+| ?\p{N}+| ?[^\s\p{L}\p{N}]+|\s+";
const SPLIT_100K: &str = r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+";
const SPLIT_200K: &str = concat!(
    r"[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]*[\p{Ll}\p{Lm}\p{Lo}\p{M}]+(?i:'s|'t|'re|'ve|'m|'ll|'d)?",
    r"|[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]+[\p{Ll}\p{Lm}\p{Lo}\p{M}]*(?i:'s|'t|'re|'ve|'m|'ll|'d)?",
    r"|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n/]*|\s*[\r\n]+|\s+",
);

pub struct Encoding {
    pub name: &'static str,
    /// The published file with its vocabulary, and the SHA-256 of that file.
    pub file: &'static str,
    pub sha256: &'static str,
    split: &'static str,
    special: &'static [(&'static str, u32)],
}

const R50K: (&str, &str) = ("r50k_base", "306cd27f03c1a714eca7108e03d66b7dc042abe8c258b44c199a7ed9838dd930");
const P50K: (&str, &str) = ("p50k_base", "94b5ca7dff4d00767bc256fdd1b27e5b17361d7b8a5f968547f9f23eb70d2069");
const CL100K: (&str, &str) = ("cl100k_base", "223921b76ee99bde995b7ff738513eef100fb51d18c93597a113bcffe865b2a7");
const O200K: (&str, &str) = ("o200k_base", "446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d");

const fn encoding(name: &'static str, file: (&'static str, &'static str), split: &'static str, special: &'static [(&'static str, u32)]) -> Encoding {
    Encoding { name, file: file.0, sha256: file.1, split, special }
}

/// gpt2 has the vocabulary of r50k_base, and p50k_edit that of p50k_base.
static ENCODINGS: [Encoding; 6] = [
    encoding("gpt2", R50K, SPLIT_50K, &[(END_OF_TEXT, 50256)]),
    encoding("r50k_base", R50K, SPLIT_50K, &[(END_OF_TEXT, 50256)]),
    encoding("p50k_base", P50K, SPLIT_50K, &[(END_OF_TEXT, 50256)]),
    encoding("p50k_edit", P50K, SPLIT_50K, &[(END_OF_TEXT, 50256), (PREFIX, 50281), (MIDDLE, 50282), (SUFFIX, 50283)]),
    encoding("cl100k_base", CL100K, SPLIT_100K, &[(END_OF_TEXT, 100257), (PREFIX, 100258), (MIDDLE, 100259), (SUFFIX, 100260), (END_OF_PROMPT, 100276)]),
    encoding("o200k_base", O200K, SPLIT_200K, &[(END_OF_TEXT, 199999), (END_OF_PROMPT, 200018)]),
];

/// An encoding by name; an unknown name means the newest.
pub fn named(name: &str) -> &'static Encoding {
    ENCODINGS.iter().find(|e| e.name == name).unwrap_or(&ENCODINGS[5])
}

pub struct Vocabulary {
    ranks: HashMap<Vec<u8>, u32>,
    split: Regex,
    special: &'static [(&'static str, u32)],
}

impl Vocabulary {
    /// Each line of a file is a token in base64, a space, and its number.
    pub fn read(encoding: &'static Encoding, file: &[u8]) -> Option<Self> {
        let lines = std::str::from_utf8(file).ok()?.lines().map(str::trim).filter(|line| !line.is_empty());
        let ranks: HashMap<Vec<u8>, u32> = lines
            .map(|line| {
                let (token, rank) = line.split_once(' ')?;
                Some((STANDARD.decode(token).ok()?, rank.parse().ok()?))
            })
            .collect::<Option<_>>()?;
        let complete = (0..=255).all(|byte| ranks.contains_key(&[byte][..]));
        complete.then_some(())?;
        Some(Self { ranks, split: Regex::new(encoding.split).ok()?, special: encoding.special })
    }

    pub fn encode(&self, text: &str) -> Result<Vec<u32>, String> {
        // The library refuses these in ordinary text, because a model would take them for commands.
        if let Some((special, _)) = self.special.iter().find(|(special, _)| text.contains(special)) {
            return Err(format!("The text contains the special token {special}. tiktoken does not encode it as ordinary text; remove it first."));
        }
        let mut out = vec![];
        let mut at = 0;
        while let Some(found) = self.split.find_at(text, at) {
            let mut piece = found.as_str();
            // Spaces in front of a word: the last one belongs to the word. A run that ends with
            // its line comes from an earlier choice of the newer patterns, and stays whole there.
            let spaces = piece.chars().all(char::is_whitespace);
            let whole_line = self.split.as_str().contains(r"\s*[\r\n]+") && piece.ends_with(['\r', '\n']);
            if spaces && !whole_line && found.end() < text.len() {
                if let Some((last, _)) = piece.char_indices().next_back().filter(|(last, _)| *last > 0) {
                    piece = &piece[..last];
                }
            }
            at = found.start() + piece.len();
            self.merge(piece.as_bytes(), &mut out)?;
        }
        Ok(out)
    }

    /// Joins the neighbours with the lowest number, leftmost first, until none are left to join.
    fn merge(&self, piece: &[u8], out: &mut Vec<u32>) -> Result<(), String> {
        if let Some(rank) = self.ranks.get(piece) {
            out.push(*rank);
            return Ok(());
        }
        let end = piece.len();
        // Parts are known by where they begin; `next` is where the following one begins.
        let mut next: Vec<usize> = (1..=end).collect();
        let mut before: Vec<Option<usize>> = (0..end).map(|at| at.checked_sub(1)).collect();
        let mut alive = vec![true; end];
        let mut queue = BinaryHeap::new();
        let offer = |queue: &mut BinaryHeap<_>, from: usize, to: usize| {
            if let Some(rank) = self.ranks.get(&piece[from..to]) {
                queue.push(Reverse((*rank, from, to)));
            }
        };
        for at in 0..end.saturating_sub(1) {
            offer(&mut queue, at, at + 2);
        }
        while let Some(Reverse((_, from, to))) = queue.pop() {
            let middle = next[from];
            if !alive[from] || middle >= end || next[middle] != to {
                continue;
            }
            alive[middle] = false;
            next[from] = to;
            if to < end {
                before[to] = Some(from);
                offer(&mut queue, from, next[to]);
            }
            if let Some(earlier) = before[from] {
                offer(&mut queue, earlier, to);
            }
        }
        let mut at = 0;
        while at < end {
            out.push(*self.ranks.get(&piece[at..next[at]]).ok_or("The vocabulary is damaged")?);
            at = next[at];
        }
        Ok(())
    }

    pub fn decode(&self, tokens: &[u32]) -> Result<String, String> {
        let mut words: HashMap<u32, &[u8]> = self.ranks.iter().map(|(word, rank)| (*rank, word.as_slice())).collect();
        words.extend(self.special.iter().map(|(word, rank)| (*rank, word.as_bytes())));
        let mut out = vec![];
        for token in tokens {
            out.extend_from_slice(words.get(token).ok_or_else(|| format!("This encoding has no token {token}. Another encoding can be chosen in the settings."))?);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// The published vocabularies, cut down to the tokens that occur in the test texts.
    fn vocabulary(name: &str) -> Vocabulary {
        let encoding = named(name);
        let file: &[u8] = match encoding.file {
            "r50k_base" => include_bytes!("../../tests/tiktoken/r50k_base.tiktoken"),
            "p50k_base" => include_bytes!("../../tests/tiktoken/p50k_base.tiktoken"),
            "cl100k_base" => include_bytes!("../../tests/tiktoken/cl100k_base.tiktoken"),
            _ => include_bytes!("../../tests/tiktoken/o200k_base.tiktoken"),
        };
        Vocabulary::read(encoding, file).unwrap()
    }

    #[test]
    fn numbers_are_those_of_the_original_library() {
        let vectors: Value = serde_json::from_str(include_str!("../../tests/tiktoken/vectors.json")).unwrap();
        for encoding in &ENCODINGS {
            let vocabulary = vocabulary(encoding.name);
            for (text, wanted) in vectors["texts"].as_array().unwrap().iter().zip(vectors["tokens"][encoding.name].as_array().unwrap()) {
                let text = text.as_str().unwrap();
                let wanted: Vec<u32> = serde_json::from_value(wanted.clone()).unwrap();
                assert_eq!(vocabulary.encode(text).unwrap(), wanted, "{} {text:?}", encoding.name);
                assert_eq!(vocabulary.decode(&wanted).unwrap(), text);
            }
        }
    }

    #[test]
    fn special_tokens_are_read_but_not_written() {
        let old = vocabulary("p50k_edit");
        assert_eq!(old.decode(&[50256, 50281, 50282, 50283]).unwrap(), "<|endoftext|><|fim_prefix|><|fim_middle|><|fim_suffix|>");
        assert!(old.encode("a <|fim_suffix|>").unwrap_err().contains("<|fim_suffix|>"));
        assert!(vocabulary("p50k_base").encode("a <|fim_suffix|>").is_ok());
        let new = vocabulary("o200k_base");
        assert_eq!(new.decode(&[199999, 200018]).unwrap(), "<|endoftext|><|endofprompt|>");
        assert!(new.decode(&[4_000_000]).unwrap_err().contains("4000000"));
        assert_eq!((new.encode("").unwrap(), new.decode(&[]).unwrap()), (vec![], String::new()));
        assert_eq!(named("nonsense").name, "o200k_base");
    }

    #[test]
    fn damaged_files_are_refused() {
        for file in ["", "IQ== 0", "IQ== x", "junk", "?? 1"] {
            assert!(Vocabulary::read(named("gpt2"), file.as_bytes()).is_none(), "{file}");
        }
    }

    #[test]
    fn a_long_word_takes_no_time() {
        let begun = std::time::Instant::now();
        let vocabulary = vocabulary("cl100k_base");
        for text in ["a".repeat(200_000), " ".repeat(200_000), "é1 \n".repeat(20_000)] {
            assert_eq!(vocabulary.decode(&vocabulary.encode(&text).unwrap()).unwrap(), text);
        }
        assert!(begun.elapsed().as_secs() < 30);
    }
}
