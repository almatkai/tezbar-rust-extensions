//! Counts and encodes the selected text in tiktoken tokens, and turns token numbers back into text.
mod bpe;

use crate::{
    input,
    kit::{self, fact, After, App, Fault, Page, View},
};
use bpe::{Encoding, Vocabulary};
use serde_json::{json, Value};
use std::{io::Write, path::Path};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::text, web};

/// Where OpenAI publishes the vocabularies.
const SOURCE: &str = "https://openaipublic.blob.core.windows.net/encodings";
/// The largest of them has 3.6 MB.
const LARGEST: usize = 8 * 1024 * 1024;
const LONGEST: usize = 2 * 1024 * 1024;
/// As much of a long result as is drawn; "Copy Result" copies all of it.
const DRAWN: usize = 20_000;

fn sum(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Test builds load a small vocabulary, whose sum the test gives.
#[cfg(feature = "fixture-network")]
fn expected(encoding: &Encoding) -> String {
    std::env::var(format!("TEZBAR_W17_SHA_{}", encoding.file)).unwrap_or_else(|_| encoding.sha256.into())
}

#[cfg(not(feature = "fixture-network"))]
fn expected(encoding: &Encoding) -> String {
    encoding.sha256.into()
}

fn keep(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(bytes)?;
    file.persist(path)?;
    Ok(())
}

/// The vocabulary, from this computer or, the first time, from where it is published.
async fn vocabulary(ctx: &ExtensionContext, encoding: &'static Encoding) -> Result<Vocabulary, Fault> {
    let path = ctx.paths.data_dir.join("vocabularies").join(format!("{}.tiktoken", encoding.file));
    let expected = expected(encoding);
    let saved = tokio::fs::read(&path).await.ok().filter(|bytes| sum(bytes) == expected);
    let bytes = match saved {
        Some(bytes) => bytes,
        None => {
            let address = format!("{SOURCE}/{}.tiktoken", encoding.file);
            let reply = web::Request::get(address).limit(LARGEST).timeout(90).send().await?;
            if !reply.ok() {
                return Err(Fault::titled("Vocabulary Not Loaded", format!("OpenAI's server answered with HTTP {} for the vocabulary of {}. Try again later.", reply.status, encoding.name)));
            }
            if sum(&reply.body) != expected {
                return Err(Fault::titled("Unexpected Vocabulary", format!("The file for {} is not the published one, so it was not used.", encoding.name)));
            }
            let bytes = reply.body.clone();
            // Without a saved copy it is only loaded again the next time.
            let _ = tokio::task::spawn_blocking(move || keep(&path, &bytes)).await;
            reply.body
        }
    };
    let read = tokio::task::spawn_blocking(move || Vocabulary::read(encoding, &bytes)).await.ok().flatten();
    read.ok_or_else(|| "The vocabulary could not be read".into())
}

/// The token numbers in a JSON list.
fn numbers(raw: &str) -> Result<Vec<u32>, Fault> {
    let wrong = || Fault::titled("No Token Numbers", "Select a list of numbers such as [9906, 1917], then open this command again or refresh.");
    let list: Value = serde_json::from_str(raw.trim()).map_err(|_| wrong())?;
    let list = list.as_array().ok_or_else(wrong)?;
    list.iter().map(|n| n.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(wrong)).collect()
}

async fn selected(ctx: &ExtensionContext) -> Result<String, Fault> {
    input::step_aside(ctx).await?;
    let read = input::selection(ctx).await;
    input::come_back(ctx).await;
    let read = read?;
    if read.is_empty() {
        return Err(Fault::titled("No Selected Text", "Select some text in another app, then open this command again or refresh."));
    }
    if read.len() > LONGEST {
        return Err(Fault::titled("Text Too Long", "The selected text is larger than 2 MB. Select a shorter part of it."));
    }
    Ok(read)
}

/// The first `keep` characters, if there are more than `most` of them.
fn preview(text: &str, most: usize, keep: usize) -> (String, bool) {
    match text.char_indices().nth(most) {
        Some(_) => (text.chars().take(keep).collect::<String>() + "…", true),
        None => (text.to_owned(), false),
    }
}

struct Tiktoken {
    decoding: bool,
}

impl App for Tiktoken {
    fn home(&self, payload: &Value) -> Value {
        json!({"encoding": text(&payload["preferences"], "encoding")})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let encoding = bpe::named(text(screen, "encoding"));
        let decoding = self.decoding;
        // After a failed download the text is still known; without one it is read again.
        if text(screen, "given").is_empty() || !screen["result"].is_null() {
            (screen["given"], screen["result"]) = (Value::Null, Value::Null);
            screen["given"] = json!(selected(ctx).await?);
        }
        let given = text(screen, "given").to_owned();
        let tokens = if decoding { numbers(&given).inspect_err(|_| screen["given"] = Value::Null)? } else { vec![] };
        let vocabulary = vocabulary(ctx, encoding).await?;
        let work = move || -> Result<(String, usize), String> {
            if decoding {
                return Ok((vocabulary.decode(&tokens)?, tokens.len()));
            }
            let tokens = vocabulary.encode(&given)?;
            Ok((serde_json::to_string(&tokens).map_err(|error| error.to_string())?, tokens.len()))
        };
        let done = tokio::task::spawn_blocking(work).await.map_err(|_| "The text could not be processed")?;
        let (result, count) = done.map_err(|reason| {
            screen["given"] = Value::Null;
            Fault::titled(if decoding { "Not Decoded" } else { "Not Encoded" }, reason)
        })?;
        screen["count"] = json!(count);
        screen["result"] = json!(result);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let decoding = self.decoding;
        let (given, result) = (text(screen, "given"), text(screen, "result"));
        let (short, cut) = if decoding { preview(given, 400, 240) } else { preview(given, 240, 200) };
        let (drawn, long) = preview(result, DRAWN, DRAWN);
        let headings = if decoding { ("Selected Tokens", "Decoded Text") } else { ("Selected Text", "Token Numbers") };
        let mut markdown = format!("### {}{}\n\n{}\n\n### {}\n\n{}", headings.0, if cut { " (Beginning)" } else { "" }, kit::fenced(&short), headings.1, kit::fenced(&drawn));
        if long {
            markdown += "\n\nThis is the beginning of a long result. Copy Result copies all of it.";
        }
        let length = (if decoding { result } else { given }).encode_utf16().count();
        let facts = vec![
            fact("Tokens", screen["count"].as_u64().unwrap_or(0).to_string()),
            fact("Text Length", length.to_string()),
            fact("Encoding", bpe::named(text(screen, "encoding")).name),
        ];
        let actions = vec![view.action("Copy Result", "copy-result", Value::Null), kit::refresh(view)];
        Page::new(if decoding { "Decode" } else { "Encode" }, kit::detail(&markdown, facts, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        input::copy(ctx, text(screen, "result")).await?;
        Ok(After::Said("Copied the result".into(), String::new()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tiktoken { decoding: command == "decode" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lists_of_token_numbers_are_taken() {
        assert_eq!(numbers(" [1, 2,3]\n").unwrap(), [1, 2, 3]);
        assert!(numbers("[]").unwrap().is_empty());
        for wrong in ["", "1, 2", "{\"a\":1}", "[1.5]", "[-1]", "[\"1\"]", "[4294967296]", "[[1]]", "Привет"] {
            assert_eq!(numbers(wrong).unwrap_err().title, "No Token Numbers", "{wrong}");
        }
    }

    #[test]
    fn long_texts_are_shown_from_their_beginning() {
        assert_eq!(preview("Привет", 6, 2), ("Привет".into(), false));
        assert_eq!(preview("Приветы", 6, 2), ("Пр…".into(), true));
        assert_eq!(sum(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
