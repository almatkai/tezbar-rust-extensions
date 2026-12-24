//! Repairs text that was typed with the wrong keyboard layout, Thai or English.
use crate::{
    kit::{self, Panel},
    task,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// The same keys on a US keyboard and on a Thai Kedmanee keyboard, first without Shift, then with
/// it. The spaces only separate the keys.
const ENGLISH: [&str; 8] = [
    "` 1 2 3 4 5 6 7 8 9 0 - =",
    "q w e r t y u i o p [ ] \\",
    "a s d f g h j k l ; '",
    "z x c v b n m , . /",
    "~ ! @ # $ % ^ & * ( ) _ +",
    "Q W E R T Y U I O P { } |",
    "A S D F G H J K L : \"",
    "Z X C V B N M < > ?",
];
const THAI: [&str; 8] = [
    "_ ๅ / - ภ ถ ุ ึ ค ต จ ข ช",
    "ๆ ไ ำ พ ะ ั ี ร น ย บ ล ฃ",
    "ฟ ห ก ด เ ้ ่ า ส ว ง",
    "ผ ป แ อ ิ ื ท ม ใ ฝ",
    "% + ๑ ๒ ๓ ๔ ู ฿ ๕ ๖ ๗ ๘ ๙",
    "๐ \" ฎ ฑ ธ ํ ๊ ณ ฯ ญ ฐ , ฅ",
    "ฤ ฆ ฏ โ ฌ ็ ๋ ษ ศ ซ .",
    "( ) ฉ ฮ ฺ ์ ? ฒ ฬ ฦ",
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Layout {
    Thai,
    English,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "switch-selected-language" => {
            let first = first(payload)?;
            let text = kit::selection(ctx, kit::MAX_TEXT).await?;
            kit::paste(ctx, &convert(&text, first)).await?;
            Ok(sdk::no_view("Layout switched"))
        }
        "switch-clipboard-language" => {
            let first = first(payload)?;
            let text = kit::clipboard(ctx, kit::MAX_TEXT).await?;
            ui::copy_text(ctx, &convert(&text, first), "").await?;
            Ok(sdk::no_view("Clipboard text switched"))
        }
        _ => form(ctx, op, payload, state).await,
    }
}

/// The language that counts when a text has as many letters of one as of the other. The first
/// setting starts as "Thai", but choosing it saves "th".
fn first(payload: &Value) -> Result<Layout, String> {
    let language = |name: &str, default: Layout| match kit::preference(payload, name).to_lowercase().as_str() {
        "" => Some(default),
        "th" | "thai" => Some(Layout::Thai),
        "en" | "english" => Some(Layout::English),
        _ => None,
    };
    let both = language("firstLang", Layout::Thai).zip(language("secondLang", Layout::English));
    let (first, second) = both.ok_or("Choose the languages again in the extension settings")?;
    if first == second { Err("Choose two different languages in the extension settings".into()) } else { Ok(first) }
}

fn convert(text: &str, first: Layout) -> String {
    let thai = text.chars().filter(|c| ('\u{e00}'..='\u{e7f}').contains(c)).count();
    let english = text.chars().filter(char::is_ascii_alphabetic).count();
    let typed = match thai.cmp(&english) {
        std::cmp::Ordering::Greater => Layout::Thai,
        std::cmp::Ordering::Less => Layout::English,
        std::cmp::Ordering::Equal => first,
    };
    let (from, to) = if typed == Layout::Thai { (THAI, ENGLISH) } else { (ENGLISH, THAI) };
    let keys = |layout: [&'static str; 8]| layout.into_iter().flat_map(str::chars).filter(|c| *c != ' ');
    let map: std::collections::HashMap<char, char> = keys(from).zip(keys(to)).collect();
    text.chars().map(|c| map.get(&c).copied().unwrap_or(c)).collect()
}

async fn form(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, _)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let first = match first(payload) {
        Ok(first) => first,
        Err(reason) => {
            let mut view = View::default();
            let actions = vec![view.act("Open Settings", "settings", Value::Null), view.act("Try Again", "start", Value::Null)];
            return Ok(kit::message(view, state, "The languages do not fit", &reason, actions));
        }
    };
    match verb.as_str() {
        "typed" => state["text"] = json!(kit::clip(kit::field(payload, "value"), kit::MAX_TEXT)),
        "paste-result" | "copy-result" => {
            let text = task::typed(payload, "input", "Type or paste some text first")?;
            let result = convert(&text, first);
            if verb == "copy-result" {
                return ui::copy_text(ctx, &result, "Result copied").await;
            }
            kit::paste(ctx, &result).await?;
            return Ok(ui::hud("Pasted"));
        }
        "draw" | "search" | "more" => return Ok(sdk::unchanged()),
        _ => {}
    }
    let text = ui::text(state, "text").to_owned();
    let mut view = View::default();
    let mut actions = vec![view.send("Paste to Active App", "paste-result")];
    let mut fields = vec![ui::node(
        "Form.TextArea",
        json!({"id": "input", "title": "Input", "placeholder": "Text typed with the wrong layout", "defaultValue": text, "actionId": view.hook("typed", Value::Null)}),
        vec![],
    )];
    if !text.is_empty() {
        actions.push(view.send("Copy Result", "copy-result"));
        fields.push(ui::node("Form.TextArea", json!({"id": "result", "title": "Result", "value": convert(&text, first)}), vec![]));
    }
    actions.push(view.act("Open Settings", "settings", Value::Null));
    let root = ui::node("Form", json!({"navigationTitle": "Fix Language", "actionIds": actions}), fields);
    Ok(kit::show(view, state, "Fix Language", root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_keyboards_have_the_same_keys() {
        for (english, thai) in ENGLISH.iter().zip(THAI) {
            assert_eq!(english.split(' ').count(), thai.split(' ').count(), "{english}");
            assert!(english.split(' ').chain(thai.split(' ')).all(|key| key.chars().count() == 1), "{english}");
        }
        for layout in [ENGLISH, THAI] {
            let mut keys: Vec<char> = layout.concat().chars().filter(|c| *c != ' ').collect();
            let count = keys.len();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!((keys.len(), count), (94, 94));
        }
    }

    #[test]
    fn text_goes_there_and_back() {
        assert_eq!(convert("l;ylfu", Layout::Thai), "สวัสดี");
        assert_eq!(convert("สวัสดี", Layout::English), "l;ylfu");
        assert_eq!(convert("้ำสสน", Layout::English), "hello");
        for text in ["Hello, World! {42}", "The quick brown fox.\nTab\there"] {
            assert_eq!(convert(&convert(text, Layout::Thai), Layout::Thai), text);
        }
    }

    #[test]
    fn without_a_majority_the_first_language_counts() {
        assert_eq!(convert("1", Layout::English), "ๅ");
        assert_eq!(convert("1", Layout::Thai), "1");
        assert_eq!(convert("Привет 👋", Layout::Thai), "Привет 👋");
        assert_eq!(convert("", Layout::Thai), "");
    }

    #[test]
    fn settings_in_both_spellings() {
        let of = |a: &str, b: &str| first(&json!({"preferences": {"firstLang": a, "secondLang": b}}));
        assert_eq!(of("Thai", "English"), Ok(Layout::Thai));
        assert_eq!(of("en", "th"), Ok(Layout::English));
        assert_eq!(of("", ""), Ok(Layout::Thai));
        assert!(of("Thai", "th").unwrap_err().contains("different"));
        assert!(of("fr", "th").is_err());
    }
}