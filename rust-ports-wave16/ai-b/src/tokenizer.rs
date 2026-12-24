//! Counts the tokens of a text as OpenAI's models do.
//!
//! An encoding is a public file with the rank of every token. It is downloaded once, checked and
//! kept in the extension's folder; the counting itself needs no network.
use crate::kit;
use base64::{engine::general_purpose::STANDARD, Engine};
use regex::Regex;
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    io::Write,
    path::Path,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const SOURCE: &str = "https://openaipublic.blob.core.windows.net/encodings";
const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_TEXT: usize = 4 * 1024 * 1024;
const NONE: usize = usize::MAX;

struct Encoding {
    name: &'static str,
    models: &'static str,
    /// Tokens in the file, one per line.
    tokens: usize,
    /// How a text is cut before the tokens are looked up. The original patterns end in
    /// `\s+(?!\S)|\s+`, which this regex engine does not have; the last group stands for both.
    pattern: &'static str,
}

const ENCODINGS: [Encoding; 3] = [
    Encoding {
        name: "o200k_base",
        models: "GPT-4o",
        tokens: 199_998,
        pattern: concat!(
            r"[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]*[\p{Ll}\p{Lm}\p{Lo}\p{M}]+(?i:'s|'t|'re|'ve|'m|'ll|'d)?",
            r"|[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]+[\p{Ll}\p{Lm}\p{Lo}\p{M}]*(?i:'s|'t|'re|'ve|'m|'ll|'d)?",
            r"|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n/]*|\s*[\r\n]+|(\s+)",
        ),
    },
    Encoding {
        name: "cl100k_base",
        models: "GPT-3.5/4",
        tokens: 100_256,
        pattern: r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|(\s+)",
    },
    Encoding { name: "p50k_base", models: "GPT-3", tokens: 50_280, pattern: r"'(?:[sdmt]|ll|ve|re)| ?\p{L}+| ?\p{N}+| ?[^\s\p{L}\p{N}]+|(\s+)" },
];

type Ranks = HashMap<Vec<u8>, u32>;

pub async fn handle(ctx: &ExtensionContext, command: &str, _op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    let text = if command == "tokenizeClipboard" { kit::clipboard(ctx, MAX_TEXT).await? } else { kit::selection(ctx, MAX_TEXT).await? };
    let chosen = kit::preference(payload, "tokenizer");
    let encoding = ENCODINGS.iter().find(|e| e.name == chosen).unwrap_or(&ENCODINGS[0]);
    let count = count_tokens(ctx, encoding, text).await?;
    let tokens = if count == 1 { "token" } else { "tokens" };
    Ok(sdk::no_view(&format!("{count} {tokens} ({} | {})", encoding.models, encoding.name)))
}

async fn count_tokens(ctx: &ExtensionContext, encoding: &'static Encoding, text: String) -> Result<usize, String> {
    let file = ctx.paths.data_dir.join(format!("{}.tiktoken", encoding.name));
    let (saved, own) = (file.clone(), text.clone());
    let known = blocking(move || {
        // A missing or damaged file is downloaded again.
        let ranks = std::fs::read(&saved).ok().and_then(|bytes| parse(&bytes, encoding.tokens).ok());
        ranks.map(|ranks| count(&own, encoding, &ranks)).transpose()
    });
    if let Some(count) = known.await? {
        return Ok(count);
    }
    let address = format!("{SOURCE}/{}.tiktoken", encoding.name);
    let reply = Request::get(address).limit(MAX_FILE).timeout(120).send().await.and_then(|reply| reply.success());
    let bytes = reply.map_err(|reason| format!("The token list for {} could not be downloaded. {reason}", encoding.name))?.body;
    blocking(move || {
        let ranks = parse(&bytes, encoding.tokens)?;
        // Without the file the next count downloads it again; this one is right anyway.
        let _ = save(&file, &bytes);
        count(&text, encoding, &ranks)
    })
    .await
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "Counting was interrupted. Try again.")?
}

fn save(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(bytes)?;
    temp.persist(file)?;
    Ok(())
}

/// Lines of a token in Base64, a space and its rank. Only a complete list gives a right count.
fn parse(bytes: &[u8], tokens: usize) -> Result<Ranks, String> {
    let damaged = "The downloaded token list is damaged. Try again.";
    let mut ranks = Ranks::with_capacity(tokens);
    for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let line = std::str::from_utf8(line).map_err(|_| damaged)?;
        let (token, rank) = line.trim_end().split_once(' ').ok_or(damaged)?;
        ranks.insert(STANDARD.decode(token).map_err(|_| damaged)?, rank.parse().map_err(|_| damaged)?);
    }
    let complete = ranks.len() == tokens && (0..=u8::MAX).all(|byte| ranks.contains_key([byte].as_slice()));
    if complete { Ok(ranks) } else { Err(damaged.into()) }
}

fn count(text: &str, encoding: &Encoding, ranks: &Ranks) -> Result<usize, String> {
    let pattern = Regex::new(encoding.pattern).map_err(|_| "The text could not be cut into tokens")?;
    Ok(pieces(text, &pattern).map(|piece| tokens(piece.as_bytes(), ranks)).sum())
}

/// The parts of a text whose tokens do not depend on each other.
fn pieces<'a>(text: &'a str, pattern: &'a Regex) -> impl Iterator<Item = &'a str> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let found = pattern.captures_at(text, at)?;
        let whole = found.get(0)?;
        let mut end = whole.end();
        if found.get(1).is_some() && end < text.len() {
            // The last space before a word belongs to that word.
            let last = whole.as_str().chars().next_back().map_or(0, char::len_utf8);
            if last < whole.len() {
                end -= last;
            }
        }
        at = end;
        text.get(whole.start()..end)
    })
}

/// How many tokens byte pair encoding makes: the neighbours with the lowest rank are joined, the
/// first ones first, until no two neighbours are a token.
fn tokens(piece: &[u8], ranks: &Ranks) -> usize {
    if piece.len() < 2 || ranks.contains_key(piece) {
        return piece.len().min(1);
    }
    let size = piece.len();
    // Part `i` starts at byte `i` and ends where the next one starts. A joined part is gone.
    let mut next: Vec<usize> = (1..=size).collect();
    let mut before: Vec<usize> = (0..size).map(|i| i.checked_sub(1).unwrap_or(NONE)).collect();
    let mut gone = vec![false; size];
    let joined = |start: usize, next: &[usize]| {
        let second = *next.get(start)?;
        let end = *next.get(second)?;
        Some((*ranks.get(piece.get(start..end)?)?, start, end))
    };
    let mut queue: BinaryHeap<Reverse<(u32, usize, usize)>> = (0..size).filter_map(|i| joined(i, &next)).map(Reverse).collect();
    let mut count = size;
    while let Some(Reverse((rank, start, end))) = queue.pop() {
        // Entries from before a neighbour changed are out of date.
        if gone[start] || joined(start, &next) != Some((rank, start, end)) {
            continue;
        }
        gone[next[start]] = true;
        next[start] = end;
        if end < size {
            before[end] = start;
        }
        count -= 1;
        queue.extend(joined(start, &next).map(Reverse));
        if before[start] != NONE {
            queue.extend(joined(before[start], &next).map(Reverse));
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(text: &str, name: &str) -> Vec<String> {
        let encoding = ENCODINGS.iter().find(|e| e.name == name).unwrap();
        let pattern = Regex::new(encoding.pattern).unwrap();
        let parts: Vec<String> = pieces(text, &pattern).map(str::to_owned).collect();
        assert_eq!(parts.concat(), text);
        parts
    }

    #[test]
    fn texts_are_cut_like_the_original_patterns() {
        assert_eq!(cut("Hello   world  ", "cl100k_base"), ["Hello", "  ", " world", "  "]);
        assert_eq!(cut("I'LL pay 12345\n\n  x", "cl100k_base"), ["I", "'LL", " pay", " ", "123", "45", "\n\n", " ", " x"]);
        assert_eq!(cut("I'll 12345\n x", "p50k_base"), ["I", "'ll", " 12345", "\n", " x"]);
        assert_eq!(cut("don't HTTPServer a//\n", "o200k_base"), ["don't", " HTTPServer", " a", "//\n"]);
        assert_eq!(cut("Привет, мир! 👋🏽", "o200k_base"), ["Привет", ",", " мир", "!", " 👋🏽"]);
        assert!(cut("", "o200k_base").is_empty());
    }

    /// Joins the best pair again and again, slowly but plainly.
    fn plainly(piece: &[u8], ranks: &Ranks) -> usize {
        let mut parts: Vec<Vec<u8>> = piece.iter().map(|b| vec![*b]).collect();
        loop {
            let pair = |i: usize| ranks.get(&[parts[i].clone(), parts[i + 1].clone()].concat()).map(|rank| (*rank, i));
            let Some((_, at)) = (0..parts.len().saturating_sub(1)).filter_map(pair).min() else { return parts.len() };
            let second = parts.remove(at + 1);
            parts[at].extend(second);
        }
    }

    #[test]
    fn joining_follows_the_ranks() {
        let mut ranks: Ranks = (0..=255u8).map(|b| (vec![b], u32::from(b))).collect();
        for (i, token) in ["ab", "bc", "abc", "aa", "aaa", "cab", "ca", "aaaa", "bcab"].iter().enumerate() {
            ranks.insert(token.as_bytes().to_vec(), 256 + i as u32);
        }
        assert_eq!(tokens(b"", &ranks), 0);
        assert_eq!(tokens(b"abc", &ranks), 1);
        // Every text of eight letters.
        for number in 0..3usize.pow(8) {
            let text: Vec<u8> = (0..8).map(|i| b"abc"[number / 3usize.pow(i) % 3]).collect();
            assert_eq!(tokens(&text, &ranks), plainly(&text, &ranks).min(if ranks.contains_key(&text) { 1 } else { 99 }), "{text:?}");
        }
    }

    #[test]
    fn long_runs_are_fast() {
        let ranks: Ranks = (0..=255u8).map(|b| (vec![b], u32::from(b))).chain([(b"aa".to_vec(), 300), (b"aaaa".to_vec(), 301)]).collect();
        let start = std::time::Instant::now();
        assert_eq!(tokens(&vec![b'a'; 200_000], &ranks), 50_000);
        assert!(start.elapsed().as_secs() < 20);
    }

    #[test]
    fn only_a_complete_list_is_used() {
        let whole: String = (0..=255u8).map(|b| format!("{} {b}\n", STANDARD.encode([b]))).collect();
        assert_eq!(parse(whole.as_bytes(), 256).map(|r| r.len()), Ok(256));
        assert!(parse(whole.as_bytes(), 257).is_err());
        assert!(parse(&whole.as_bytes()[..900], 256).is_err());
        assert!(parse(b"<html>", 256).is_err());
        assert!(parse(b"\xff\xfe 1", 256).is_err());
    }
}