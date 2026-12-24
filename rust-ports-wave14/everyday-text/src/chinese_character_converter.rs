//! Chinese Character Converter: turns Simplified clipboard text into Traditional (Taiwan) and back.
use crate::shared;
use ferrous_opencc::{config::BuiltinConfig, OpenCC};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

#[derive(Debug, PartialEq)]
enum Outcome {
    Traditional(String),
    Simplified(String),
    Same,
}

fn changes(before: &str, after: &str) -> usize {
    before.chars().zip(after.chars()).filter(|(a, b)| a != b).count() + before.chars().count().abs_diff(after.chars().count())
}

/// Converts away from the script that the text is mostly written in. Trying one direction alone
/// is not enough: Traditional text often has a few characters that a Taiwan spelling changes.
fn convert(text: &str) -> Result<Outcome, String> {
    let run = |config| match OpenCC::from_config(config) {
        Ok(converter) => Ok(converter.convert(text)),
        Err(_) => Err("The conversion tables could not be loaded"),
    };
    let (traditional, simplified) = (run(BuiltinConfig::S2tw)?, run(BuiltinConfig::Tw2s)?);
    let (to_traditional, to_simplified) = (changes(text, &traditional), changes(text, &simplified));
    Ok(match (to_traditional, to_simplified) {
        (0, 0) => Outcome::Same,
        (t, s) if t >= s => Outcome::Traditional(traditional),
        _ => Outcome::Simplified(simplified),
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    _payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let text = shared::clipboard_text(ctx).await?;
    if text.trim().is_empty() {
        return Err("There is no text on the clipboard. Copy some Chinese text and try again.".into());
    }
    if text.len() > shared::TEXT_LIMIT {
        return Err("The clipboard text is too long. The limit is 4 MB.".into());
    }
    let outcome = tokio::task::spawn_blocking(move || convert(&text)).await.map_err(|_| "This text could not be converted")??;
    let (text, notice) = match outcome {
        Outcome::Traditional(text) => (text, "Converted to Traditional Chinese"),
        Outcome::Simplified(text) => (text, "Converted to Simplified Chinese"),
        Outcome::Same => return Ok(sdk::no_view("Nothing to convert. The clipboard was not changed.")),
    };
    ui::checked(sdk::copy(ctx, &text).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(notice))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_is_detected() {
        assert_eq!(convert("汉字转换 test 👋"), Ok(Outcome::Traditional("漢字轉換 test 👋".into())));
        assert_eq!(convert("漢字轉換"), Ok(Outcome::Simplified("汉字转换".into())));
        // Phrases decide between characters: 发 is 髮 in hair and 發 in development.
        assert_eq!(convert("头发发展"), Ok(Outcome::Traditional("頭髮發展".into())));
        assert_eq!(convert("Hello, мир 123"), Ok(Outcome::Same));
        assert_eq!(convert(""), Ok(Outcome::Same));
    }

    #[test]
    fn traditional_text_with_other_spellings_is_simplified() {
        assert_eq!(convert("我們在台灣學習漢語"), Ok(Outcome::Simplified("我们在台湾学习汉语".into())));
    }
}
