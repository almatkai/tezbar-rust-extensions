//! Wraps text at a column, or joins wrapped lines again, without breaking the Markdown in it.
mod inline;
mod lines;
mod unwrap;
mod wrap;

use crate::input;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::text;

const MOST: usize = 1_000_000;
const USUAL_WIDTH: usize = 80;

/// Lengths are counted in UTF-16 units, as in the original.
fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The column to wrap at. Anything but a positive whole number means 80.
fn width(raw: &str) -> usize {
    let raw = raw.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return USUAL_WIDTH;
    }
    // More digits than fit are still a very wide column.
    match raw.parse::<u32>() {
        Ok(0) => USUAL_WIDTH,
        Ok(width) => width as usize,
        Err(_) => u32::MAX as usize,
    }
}

/// The text of the preferred source, or of the other one when that is empty.
async fn read(ctx: &ExtensionContext, source: &str) -> Result<String, String> {
    let copied_first = source == "clipboard";
    let first = if copied_first { input::clipboard(ctx).await? } else { input::selection(ctx).await? };
    if !first.is_empty() {
        return Ok(first);
    }
    if copied_first { input::selection(ctx).await } else { input::clipboard(ctx).await }
}

async fn run(ctx: &ExtensionContext, command: &str, preferences: &Value) -> Result<String, String> {
    let given = read(ctx, text(preferences, "source")).await?;
    if given.is_empty() {
        return Err("No text available. Select some text, or copy it, and try again.".into());
    }
    if units(&given) > MOST {
        return Err("This text is longer than a million characters. Use a text editor for it.".into());
    }
    let wrapping = command == "wrap-text";
    let options = unwrap::Options {
        hyphenation: preferences["hyphenation"] != false,
        keep_blank_lines: preferences["keepBlankLines"] == true,
        flatten_bullets: preferences["flattenBullets"] == true,
    };
    let width = width(text(preferences, "width"));
    let work = move || if wrapping { wrap::wrap(&given, width) } else { unwrap::unwrap(&given, &options) };
    let result = tokio::task::spawn_blocking(work).await.map_err(|_| "The text could not be processed")?;
    let paste = text(preferences, "action") != "copy";
    if paste { input::paste(ctx, &result).await? } else { input::copy(ctx, &result).await? }
    if preferences["hideHUD"] == true {
        return Ok(String::new());
    }
    Ok(format!("{} {} text", if paste { "Pasted" } else { "Copied" }, if wrapping { "wrapped" } else { "unwrapped" }))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    input::step_aside(ctx).await?;
    match run(ctx, command, &payload["preferences"]).await {
        Ok(said) => Ok(sdk::no_view(&said)),
        Err(reason) => {
            input::come_back(ctx).await;
            Err(reason)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made by the rules of the original extension, see the README of the lane.
    fn vectors() -> Value {
        serde_json::from_str(include_str!("../tests/wrap/vectors.json")).unwrap()
    }

    #[test]
    fn wrapping_gives_what_the_original_gives() {
        let vectors = vectors();
        for (number, case) in vectors["cases"].as_array().unwrap().iter().enumerate() {
            for (width, wanted) in vectors["widths"].as_array().unwrap().iter().zip(case["wrap"].as_array().unwrap()) {
                let got = wrap::wrap(text(case, "text"), width.as_u64().unwrap() as usize);
                assert_eq!(got, wanted.as_str().unwrap(), "text {number} at {width}");
            }
        }
    }

    #[test]
    fn unwrapping_gives_what_the_original_gives() {
        let vectors = vectors();
        for (number, case) in vectors["cases"].as_array().unwrap().iter().enumerate() {
            for (options, wanted) in vectors["options"].as_array().unwrap().iter().zip(case["unwrap"].as_array().unwrap()) {
                let set = unwrap::Options { hyphenation: options[0] == true, keep_blank_lines: options[1] == true, flatten_bullets: options[2] == true };
                assert_eq!(unwrap::unwrap(text(case, "text"), &set), wanted.as_str().unwrap(), "text {number} with {options}");
            }
        }
    }

    #[test]
    fn widths_that_make_no_sense_mean_eighty() {
        assert_eq!(["", "0", "12px", "-4", "7.5", " 60 ", "100", "٣"].map(width), [80, 80, 80, 80, 80, 60, 100, 80]);
        assert!(width("99999999999999") > 1_000_000);
    }

    #[test]
    fn long_texts_take_no_time() {
        let begun = std::time::Instant::now();
        let paragraph = "слово - word \n".repeat(20_000);
        let options = unwrap::Options { hyphenation: true, keep_blank_lines: false, flatten_bullets: true };
        assert_eq!(unwrap::unwrap(&paragraph, &options).lines().count(), 1);
        assert!(wrap::wrap(&paragraph, 80).lines().count() > 3000);
        assert_eq!(wrap::wrap(&format!("x {}", "- ".repeat(30_000)), 20_000).len(), 60_001);
        assert!(begun.elapsed().as_secs() < 30, "{:?}", begun.elapsed());
    }
}
