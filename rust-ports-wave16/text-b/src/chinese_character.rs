//! Chinese Character Converter: Simplified to Traditional and back, and characters to pinyin.
use crate::shared::{self, setting, switched_on};
use ferrous_opencc::{config::BuiltinConfig, OpenCC};
use pinyin_pro::options::{NonZh, PinyinOptions, PinyinOutput, ToneType, TypeMode};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LONGEST: usize = 200_000;
/// Simplified and Traditional quotation marks.
const QUOTES: [(char, char); 4] = [('‘', '「'), ('’', '」'), ('“', '『'), ('”', '』')];

#[derive(Clone, Copy, PartialEq)]
enum Job {
    ToTraditional { quotes: bool },
    ToSimplified { quotes: bool },
    Pinyin(ToneType),
}

fn job(command: &str, payload: &Value) -> Job {
    match command {
        "simplified-to-traditional" => Job::ToTraditional { quotes: switched_on(payload, "simplifiedToTraditionalQuoteStyle", true) },
        "traditional-to-simplified" => Job::ToSimplified { quotes: switched_on(payload, "traditionalToSimplifiedQuoteStyle", true) },
        _ => Job::Pinyin(match setting(payload, "tones") {
            "none" => ToneType::None,
            "num" => ToneType::Num,
            _ => ToneType::Symbol,
        }),
    }
}

fn swap_script(text: &str, config: BuiltinConfig) -> Result<String, String> {
    let converter = OpenCC::from_config(config).map_err(|_| "The character tables could not be loaded")?;
    Ok(converter.convert(text))
}

fn quotes(text: &str, find: impl Fn(char) -> Option<char>) -> String {
    text.chars().map(|c| find(c).unwrap_or(c)).collect()
}

/// Syllables get spaces between them; everything else in the text stays as it was.
fn pinyin(text: &str, tones: ToneType) -> String {
    let mut result = String::new();
    for line in text.split_inclusive('\n') {
        let options = PinyinOptions { tone_type: tones, non_zh: NonZh::Consecutive, type_mode: TypeMode::Array, ..Default::default() };
        let parts = match pinyin_pro::pinyin(line, options) {
            PinyinOutput::Arr(parts) => parts,
            _ => vec![line.to_owned()],
        };
        let mut open = false;
        for part in parts.iter().filter(|part| !part.is_empty()) {
            if open && !part.starts_with(char::is_whitespace) {
                result.push(' ');
            }
            result.push_str(part);
            open = !part.ends_with(char::is_whitespace);
        }
    }
    result
}

fn convert(text: &str, job: Job) -> Result<String, String> {
    match job {
        Job::ToTraditional { quotes: marks } => {
            let text = swap_script(text, BuiltinConfig::S2tw)?;
            Ok(if marks { quotes(&text, |c| QUOTES.iter().find(|pair| pair.0 == c).map(|pair| pair.1)) } else { text })
        }
        Job::ToSimplified { quotes: marks } => {
            let text = swap_script(text, BuiltinConfig::Tw2s)?;
            Ok(if marks { quotes(&text, |c| QUOTES.iter().find(|pair| pair.1 == c).map(|pair| pair.0)) } else { text })
        }
        Job::Pinyin(tones) => Ok(pinyin(text, tones)),
    }
}

async fn run(ctx: &ExtensionContext, payload: &Value, job: Job, copy: bool) -> CoreResult {
    let typed = ui::text(&payload["argumentValues"], "text");
    let text = if typed.trim().is_empty() { shared::selection_or_clipboard(ctx, true).await? } else { typed.to_owned() };
    if text.trim().is_empty() {
        return Err("There is no text. Select or copy some Chinese text, or type it after the command.".into());
    }
    if text.chars().nth(LONGEST).is_some() {
        return Err("The text is too long. The limit is 200,000 characters.".into());
    }
    let result = shared::compute(move || convert(&text, job)).await??;
    if copy {
        shared::copy(ctx, &result).await?;
    } else {
        shared::paste(ctx, &result).await?;
    }
    Ok(sdk::no_view(&format!("{} {}", if copy { "Copied" } else { "Pasted" }, shared::glimpse(&result, 60))))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    let copy = setting(payload, "actionAfterConversion") == "Copy";
    let typed = !ui::text(&payload["argumentValues"], "text").trim().is_empty();
    if copy && typed {
        return run(ctx, payload, job(command, payload), true).await;
    }
    // Both reading a selection and pasting need the app behind Tezbar.
    shared::step_aside(ctx).await?;
    let result = run(ctx, payload, job(command, payload), copy).await;
    shared::back_on_error(ctx, result).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_converted() {
        let there = |text: &str, quotes| convert(text, Job::ToTraditional { quotes }).unwrap();
        let back = |text: &str, quotes| convert(text, Job::ToSimplified { quotes }).unwrap();
        assert_eq!(there("汉语“你好”‘吗’ Привет 👋", true), "漢語『你好』「嗎」 Привет 👋");
        assert_eq!(there("“头发”", false), "“頭髮”");
        assert_eq!(back("漢語『你好』「嗎」", true), "汉语“你好”‘吗’");
        assert_eq!(back("『頭髮』", false), "『头发』");
    }

    #[test]
    fn characters_become_pinyin() {
        assert_eq!(pinyin("汉语拼音", ToneType::Symbol), "hàn yǔ pīn yīn");
        assert_eq!(pinyin("汉语拼音", ToneType::None), "han yu pin yin");
        assert_eq!(pinyin("汉语", ToneType::Num), "han4 yu3");
        // A character with several readings follows its word.
        assert_eq!(pinyin("银行很行", ToneType::None), "yin hang hen xing");
        assert_eq!(pinyin("Hello 世界\n\nПривет 👋", ToneType::None), "Hello shi jie\n\nПривет 👋");
        assert_eq!(pinyin("", ToneType::None), "");
    }
}
