use crate::{ui, ACTION, RUN};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const STORE_NAME: &str = "fancy-text";
const DEFAULT_TEXT: &str = "Stay in the flow";
const FONTS_JSON: &str = include_str!("../fancy-text/resources/fonts.json");

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum FontGlyphs {
    Text(String),
    List(Vec<String>),
}

impl FontGlyphs {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::Text(s) => s.chars().map(|c| c.to_string()).collect(),
            Self::List(list) => list,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFont {
    font_name: String,
    font_lower: Option<FontGlyphs>,
    font_upper: Option<FontGlyphs>,
    font_digits: Option<FontGlyphs>,
    #[serde(default)]
    experimental_font: bool,
}

#[derive(Clone, Debug)]
pub struct PseudoFont {
    pub font_name: String,
    pub lower: Vec<String>,
    pub upper: Vec<String>,
    pub digits: Vec<String>,
    pub experimental: bool,
}

impl PseudoFont {
    fn from_raw(raw: RawFont) -> Self {
        let or_default = |opt: Option<FontGlyphs>, fallback: &str| -> Vec<String> {
            let v = opt.map(FontGlyphs::into_vec).unwrap_or_default();
            if v.is_empty() {
                fallback.chars().map(|c| c.to_string()).collect()
            } else {
                v
            }
        };
        Self {
            font_name: raw.font_name,
            lower: or_default(raw.font_lower, "abcdefghijklmnopqrstuvwxyz"),
            upper: or_default(raw.font_upper, "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
            digits: or_default(raw.font_digits, "0123456789"),
            experimental: raw.experimental_font,
        }
    }

    pub fn convert(&self, raw_text: &str) -> String {
        let mut out = String::with_capacity(raw_text.len() * 2);
        for ch in raw_text.chars() {
            match ch {
                'a'..='z' => {
                    let idx = (ch as u8 - b'a') as usize;
                    out.push_str(self.lower.get(idx).map(String::as_str).unwrap_or(""));
                }
                'A'..='Z' => {
                    let idx = (ch as u8 - b'A') as usize;
                    out.push_str(self.upper.get(idx).map(String::as_str).unwrap_or(""));
                }
                '0'..='9' => {
                    let idx = (ch as u8 - b'0') as usize;
                    out.push_str(self.digits.get(idx).map(String::as_str).unwrap_or(""));
                }
                _ => out.push(ch),
            }
        }
        out
    }
}

pub fn apply_text_decoration(text: &str, decoration_text: &str) -> String {
    if decoration_text.trim().is_empty() {
        text.to_string()
    } else {
        format!("{decoration_text} {text} {decoration_text}")
    }
}

pub fn fonts() -> &'static [PseudoFont] {
    static FONTS: OnceLock<Vec<PseudoFont>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let raw: Vec<RawFont> =
            serde_json::from_str(FONTS_JSON).expect("valid embedded fancy-text fonts.json");
        raw.into_iter()
            .map(PseudoFont::from_raw)
            .filter(|f| !f.experimental)
            .collect()
    })
}

fn load_pinned(store: &Value) -> Vec<String> {
    store
        .get("pinnedFonts")
        .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
        .unwrap_or_default()
}

fn extract_selection(reply: &Value) -> Option<&str> {
    reply
        .as_str()
        .or_else(|| reply.get("text").and_then(Value::as_str))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command != "generate-fancy-text" {
        return Err("Unknown command".into());
    }

    let mut effects = Vec::new();
    let store = if operation == RUN {
        let auto_get = ui::pref_bool(&state["preferences"], "autoGetSelectedText", true);
        if auto_get {
            let selected = ctx
                .host("host.selection.read", json!({"kind":"text"}))
                .await
                .ok();
            let text = selected
                .as_ref()
                .and_then(extract_selection)
                .filter(|text| !text.is_empty() && text.len() <= crate::MAX_QUERY_BYTES)
                .unwrap_or(DEFAULT_TEXT);
            state["query"] = json!(text);
        } else {
            state["query"] = json!(DEFAULT_TEXT);
        }
        sdk::read_store(ctx, STORE_NAME).await?
    } else if operation == ACTION {
        let verb = ui::text(route, "verb");
        match verb {
            "open-preferences" => {
                ui::open_preferences(ctx).await?;
                return Ok(sdk::unchanged());
            }
            "copy" | "paste" => {
                let text = route["value"]
                    .as_str()
                    .ok_or("Missing text for clipboard action")?;
                if verb == "paste" {
                    ui::paste_text(ctx, text).await?;
                    effects.push(ui::toast("success", "Pasted Fancy Text", Some(text)));
                } else {
                    ui::copy_text(ctx, text).await?;
                    effects.push(ui::toast("success", "Copied to Clipboard", Some(text)));
                }
                sdk::read_store(ctx, STORE_NAME).await?
            }
            "toggle-pin" => {
                let font_name = route["value"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("Missing font name")?
                    .to_string();
                let check_name = font_name.clone();
                let updated = sdk::update_store(ctx, STORE_NAME, move |store| {
                    let mut pinned = load_pinned(store);
                    if let Some(pos) = pinned.iter().position(|n| n == &font_name) {
                        pinned.remove(pos);
                    } else {
                        pinned.push(font_name);
                    }
                    store["pinnedFonts"] = json!(pinned);
                    Ok(())
                })
                .await?;
                let now_pinned = load_pinned(&updated).iter().any(|n| n == &check_name);
                effects.push(ui::toast(
                    "success",
                    if now_pinned {
                        "Pinned Font"
                    } else {
                        "Unpinned Font"
                    },
                    Some(&check_name),
                ));
                updated
            }
            _ => return Err("Unknown action".into()),
        }
    } else {
        sdk::read_store(ctx, STORE_NAME).await?
    };

    render(state, &store, effects)
}

fn render(state: &mut Value, store: &Value, effects: Vec<Value>) -> CoreResult {
    let prefs = &state["preferences"];
    let default_action = ui::pref_str(prefs, "defaultAction", "copy");
    let decoration_text = prefs
        .get("decorationText")
        .and_then(Value::as_str)
        .filter(|text| text.len() <= crate::MAX_QUERY_BYTES)
        .unwrap_or("");
    let has_decoration = !decoration_text.trim().is_empty();
    let default_decoration_style = ui::pref_str(prefs, "defaultDecorationStyle", "clean");
    let is_surrounded_default = default_decoration_style == "surrounded";

    let query = ui::text(state, "query").to_owned();
    let source_text = if query.is_empty() {
        DEFAULT_TEXT
    } else {
        &query
    };

    let pinned_vec = load_pinned(store);
    let pinned_set: HashSet<&str> = pinned_vec.iter().map(String::as_str).collect();
    let all_fonts = fonts();

    let mut view = ui::View::default();
    let pin_shortcut = (ui::shortcut_shift_mods(), "p");

    let make_item = |font: &PseudoFont, section_prefix: &str, view: &mut ui::View| {
        let is_pinned = pinned_set.contains(font.font_name.as_str());
        let clean_text = font.convert(source_text);
        let surrounded_text = apply_text_decoration(&clean_text, decoration_text);
        let default_text = if is_surrounded_default {
            &surrounded_text
        } else {
            &clean_text
        };

        let copy_id = view.action_full(
            "Copy Fancy Text",
            "Action",
            Some("Primary"),
            None,
            None,
            "copy",
            json!(default_text),
        );
        let paste_id = view.action_full(
            "Paste Fancy Text",
            "Action",
            Some("Primary"),
            None,
            None,
            "paste",
            json!(default_text),
        );

        let mut action_ids = if default_action == "paste" {
            vec![paste_id, copy_id]
        } else {
            vec![copy_id, paste_id]
        };

        if has_decoration {
            if is_surrounded_default {
                action_ids.push(view.action_full(
                    "Copy Clean Fancy Text",
                    "Action",
                    Some("Primary"),
                    None,
                    None,
                    "copy",
                    json!(clean_text),
                ));
                action_ids.push(view.action_full(
                    "Paste Clean Fancy Text",
                    "Action",
                    Some("Primary"),
                    None,
                    None,
                    "paste",
                    json!(clean_text),
                ));
            } else {
                action_ids.push(view.action_full(
                    "Copy Surrounded Fancy Text",
                    "Action",
                    Some("Primary"),
                    None,
                    None,
                    "copy",
                    json!(surrounded_text),
                ));
                action_ids.push(view.action_full(
                    "Paste Surrounded Fancy Text",
                    "Action",
                    Some("Primary"),
                    None,
                    None,
                    "paste",
                    json!(surrounded_text),
                ));
            }
        }

        action_ids.push(view.action_full(
            if is_pinned { "Unpin Font" } else { "Pin Font" },
            "Action",
            Some("Primary"),
            None,
            Some(pin_shortcut),
            "toggle-pin",
            json!(font.font_name),
        ));
        action_ids.push(view.action_full(
            "Open Extension Preferences",
            "Action",
            Some("Settings"),
            None,
            None,
            "open-preferences",
            Value::Null,
        ));

        ui::node(
            "List.Item",
            json!({
                "id": format!("{section_prefix}:{}", font.font_name),
                "title": clean_text,
                "accessories": [{"text": font.font_name}],
                "actionIds": action_ids
            }),
            vec![],
        )
    };

    let mut sections = Vec::new();
    let pinned_items: Vec<Value> = all_fonts
        .iter()
        .filter(|f| pinned_set.contains(f.font_name.as_str()))
        .map(|f| make_item(f, "pinned", &mut view))
        .collect();
    if !pinned_items.is_empty() {
        sections.push(ui::node(
            "List.Section",
            json!({"title": "Pinned"}),
            pinned_items,
        ));
    }

    let unpinned_items: Vec<Value> = all_fonts
        .iter()
        .filter(|f| !pinned_set.contains(f.font_name.as_str()))
        .map(|f| make_item(f, "font", &mut view))
        .collect();
    sections.push(ui::node(
        "List.Section",
        json!({"title": "Fonts"}),
        unpinned_items,
    ));

    Ok(view.finish_with_effects(
        state,
        "Fancy Text",
        "List",
        json!({
            "searchText": query,
            "searchBarPlaceholder": "Type your text here",
            "filtering": false,
            "__hasServerSearch": true
        }),
        sections,
        effects,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_embedded_fonts_and_converts_safely() {
        let loaded = fonts();
        assert_eq!(loaded.len(), 49);
        let mono = loaded.iter().find(|f| f.font_name == "Monospace").unwrap();
        assert_eq!(mono.convert("Hello 42!"), "𝙷𝚎𝚕𝚕𝚘 42!");
        // Dashes has 9 digit entries; '0' maps to index 0 ('̶1̶'), '9' maps out of bounds safely to "".
        let dashes = loaded.iter().find(|f| f.font_name == "Dashes").unwrap();
        let converted = dashes.convert("ab9");
        assert!(!converted.is_empty());
        assert_eq!(
            apply_text_decoration("hello", "✨"),
            "✨ hello ✨".to_string()
        );
        assert_eq!(apply_text_decoration("hello", "   "), "hello".to_string());
    }
}
