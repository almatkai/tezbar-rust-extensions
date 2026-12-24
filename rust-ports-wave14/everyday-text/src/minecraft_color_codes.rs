//! Minecraft Color Codes: the chat codes for colours and text styles, ready to copy.
use crate::shared;
use base64::Engine;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "prefix";

/// Name, code, RGB value and an extra search word.
const COLOURS: [(&str, char, &str, &str); 16] = [
    ("Black", '0', "#000000", ""),
    ("Dark Blue", '1', "#0000AA", ""),
    ("Dark Green", '2', "#00AA00", ""),
    ("Dark Aqua", '3', "#00AAAA", "cyan"),
    ("Dark Red", '4', "#AA0000", ""),
    ("Dark Purple", '5', "#AA00AA", ""),
    ("Gold", '6', "#FFAA00", "orange"),
    ("Gray", '7', "#AAAAAA", ""),
    ("Dark Gray", '8', "#555555", ""),
    ("Blue", '9', "#5555FF", ""),
    ("Green", 'a', "#55FF55", ""),
    ("Aqua", 'b', "#55FFFF", "cyan"),
    ("Red", 'c', "#FF5555", ""),
    ("Light Purple", 'd', "#FF55FF", ""),
    ("Yellow", 'e', "#FFFF55", ""),
    ("White", 'f', "#FFFFFF", ""),
];

/// Name, code, a sign for the row and whether only the Java edition has it.
const STYLES: [(&str, char, &str, bool); 6] = [
    ("Obfuscated", 'k', "▒", false),
    ("Bold", 'l', "𝐁", false),
    ("Strikethrough", 'm', "S̶", true),
    ("Underline", 'n', "U̲", true),
    ("Italic", 'o', "𝐼", false),
    ("Reset", 'r', "↺", false),
];

/// The `\uXXXX` form that JSON, Java and most plugin files understand.
fn escaped(prefix: &str) -> String {
    prefix.encode_utf16().map(|unit| format!("\\u{unit:04x}")).collect()
}

fn swatch(hex: &str) -> String {
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect x="3" y="3" width="26" height="26" rx="6" fill="{hex}" stroke="#808080" stroke-width="2"/></svg>"##
    );
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg))
}

fn show(preferences: &Value, state: &mut Value) -> Value {
    let second = state["second"] == true;
    let prefix = ui::text(preferences, if second { "prefix2" } else { "prefix1" });
    let upper = preferences["hexUpperCase"] != false;
    let mut view = ui::View::default();
    let switches = [
        view.action("Use Primary Prefix", "prefix", false),
        view.action("Use Secondary Prefix", "prefix", true),
    ];
    for (action, key) in view.actions.iter_mut().zip(["1", "2"]) {
        let main = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        action["shortcut"] = json!({"modifiers": [main, "shift"], "key": key});
    }
    let mut row = |name: &str, code: char, hex: Option<&str>| {
        let full = format!("{prefix}{code}");
        let mut ids = vec![
            view.action("Copy Chat Code", "copy", full.as_str()),
            view.action("Copy Escaped Chat Code", "copy", format!("{}{code}", escaped(prefix))),
        ];
        if let Some(hex) = hex {
            ids.push(view.action("Copy Hex Code", "copy", hex));
            shared::shortcut(&mut view, &["cmd", "shift"], "h");
        }
        ids.extend(switches.clone());
        ui::list_item(&format!("code-{code}"), name, &full, hex, ids)
    };
    let colours = COLOURS.map(|(name, code, hex, word)| {
        let hex = if upper { hex.to_owned() } else { hex.to_lowercase() };
        let mut item = row(name, code, Some(&hex));
        item["props"]["icon"] = json!(swatch(&hex));
        item["props"]["keywords"] = json!([word, hex]);
        item
    });
    let styles = STYLES.map(|(name, code, sign, java)| {
        let mut item = row(name, code, None);
        item["props"]["icon"] = json!(sign);
        if java {
            item["props"]["accessories"] = json!([{"text": "Java Edition only"}]);
        }
        item
    });
    let sections = vec![ui::section("Colors", colours.into()), ui::section("Formatting", styles.into())];
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search colors and styles"}), sections);
    view.finish(state, "Minecraft Color Codes", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    match op {
        "extension:run-command" => {
            // A store that cannot be read only loses the choice of prefix.
            state["second"] = json!(sdk::read_store(ctx, STORE).await.unwrap_or_default()["second"] == true);
            return Ok(show(preferences, state));
        }
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    match ui::route(state, payload) {
        Some((verb, data)) if verb == "copy" => {
            let text = data.as_str().unwrap_or_default();
            ui::copy_text(ctx, text, &format!("Copied {text}")).await
        }
        Some((verb, data)) if verb == "prefix" => {
            let second = data == true;
            state["second"] = json!(second);
            let saved = sdk::update_store(ctx, STORE, move |store| {
                store["second"] = json!(second);
                Ok(())
            });
            let saved = saved.await.is_ok();
            let prefix = ui::text(preferences, if second { "prefix2" } else { "prefix1" });
            let notice = if saved { format!("Prefix is now {prefix}") } else { format!("Prefix is {prefix} until you close this list. It could not be saved.") };
            Ok(shared::with_notice(show(preferences, state), &notice, saved))
        }
        _ => Ok(show(preferences, state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_are_escaped_completely() {
        assert_eq!(escaped("§"), "\\u00a7");
        assert_eq!(escaped("&#"), "\\u0026\\u0023");
        assert_eq!(escaped("👋"), "\\ud83d\\udc4b");
        assert_eq!(escaped(""), "");
    }

    #[test]
    fn every_code_appears_once() {
        let mut codes: Vec<char> = COLOURS.iter().map(|c| c.1).chain(STYLES.iter().map(|s| s.1)).collect();
        codes.sort_unstable();
        assert_eq!(codes.iter().collect::<String>(), "0123456789abcdefklmnor");
    }
}
