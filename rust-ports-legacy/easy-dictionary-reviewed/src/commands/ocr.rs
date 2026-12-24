use crate::storage;
use crate::ui::{node, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const WINDOWS_OCR_LANGUAGES: &[(&str, &str)] = &[
    ("auto", "Automatic (Windows profile)"),
    ("en-US", "English (United States)"),
    ("en-GB", "English (United Kingdom)"),
    ("zh-Hans-CN", "Chinese (Simplified)"),
    ("zh-Hant-TW", "Chinese (Traditional)"),
    ("ja-JP", "Japanese"),
    ("ko-KR", "Korean"),
    ("fr-FR", "French"),
    ("de-DE", "German"),
    ("es-ES", "Spanish"),
    ("pt-PT", "Portuguese"),
    ("it-IT", "Italian"),
    ("ru-RU", "Russian"),
    ("ar-SA", "Arabic"),
];

pub fn handle_ocr() -> CoreResult {
    Ok(sdk::no_view(
        "OCR Translate is unavailable in this Tezbar protocol 1 port: interactive screen-region capture and OCR text recognition are not implemented here. Use Search Word directly or configure Select OCR Language.",
    ))
}

pub async fn handle_ocr_language(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let is_windows = ctx.platform.to_ascii_lowercase().contains("windows");
    if !is_windows {
        let view = View::default();
        let empty = node(
            "List.EmptyView",
            json!({
                "title": "Windows Only",
                "description": "OCR language selection applies to OCR Translate on Windows. On macOS, text recognition uses Apple Vision. Note: OCR Translate is currently partial/unavailable in Tezbar protocol 1."
            }),
            vec![],
        );
        return Ok(view.finish(
            state,
            "Select OCR Language",
            node("List", json!({"searchBarPlaceholder": "Windows only"}), vec![empty]),
        ));
    }

    match operation {
        "extension:run-command" => {
            state["query"] = json!("");
            state["notice"] = Value::Null;
        }
        "extension:search-text-changed" => {
            state["query"] = json!(payload["searchText"].as_str().unwrap_or("").trim());
        }
        "extension:invoke-action" => {
            let action_id = payload["actionId"].as_str().unwrap_or("");
            let route = state["actions"]
                .get(action_id)
                .cloned()
                .ok_or("Action is no longer available")?;
            if route["verb"] == "select" {
                let tag = route["data"].as_str().unwrap_or("auto");
                storage::set_ocr_language(ctx, tag).await?;
                state["notice"] = json!(format!("Saved OCR language: {tag}"));
            }
        }
        "extension:refresh-session" | "extension:dispose-session" => return Ok(sdk::unchanged()),
        _ => return Err("Unsupported operation".into()),
    }

    let store = storage::read(ctx).await?;
    let selected = store["ocrLanguage"].as_str().unwrap_or("auto");
    let query = state["query"].as_str().unwrap_or("").to_lowercase();
    let mut view = View::default();
    let mut items = Vec::new();

    for (tag, label) in WINDOWS_OCR_LANGUAGES {
        if !query.is_empty()
            && !tag.to_lowercase().contains(&query)
            && !label.to_lowercase().contains(&query)
        {
            continue;
        }
        let action = view.action("Select OCR Language", "select", json!(tag));
        let is_selected = selected == *tag;
        items.push(node(
            "List.Item",
            json!({
                "id": format!("ocr-lang:{tag}"),
                "title": label,
                "subtitle": tag,
                "accessories": if is_selected { vec![json!({"tag": "Selected"})] } else { vec![] },
                "actionIds": [action],
            }),
            vec![],
        ));
    }

    if !query.is_empty()
        && !WINDOWS_OCR_LANGUAGES
            .iter()
            .any(|(tag, _)| tag.eq_ignore_ascii_case(&query))
    {
        let raw_tag = state["query"].as_str().unwrap_or("").trim();
        let action = view.action("Use Custom BCP-47 Tag", "select", json!(raw_tag));
        items.push(node(
            "List.Item",
            json!({
                "id": format!("ocr-lang:custom:{raw_tag}"),
                "title": format!("Use custom tag \"{raw_tag}\""),
                "subtitle": "Custom Windows OCR BCP-47 language tag",
                "actionIds": [action],
            }),
            vec![],
        ));
    }

    let placeholder = match state["notice"].as_str() {
        Some(n) if !n.is_empty() => format!("{n} · OCR capture is partial in protocol 1"),
        _ => "Filter Windows OCR languages (OCR Translate capture is partial in protocol 1)...".to_string(),
    };

    Ok(view.finish(
        state,
        "Select OCR Language",
        node(
            "List",
            json!({
                "searchText": state["query"].as_str().unwrap_or(""),
                "searchBarPlaceholder": placeholder,
                "__hasServerSearch": true,
                "filtering": false,
            }),
            vec![node("List.Section", json!({"title": "Windows OCR Languages (Preference Only)"}), items)],
        ),
    ))
}
