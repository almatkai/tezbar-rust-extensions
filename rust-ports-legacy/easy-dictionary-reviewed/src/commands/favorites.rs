use crate::anki;
use crate::languages::{self, display_badge};
use crate::storage::{self, pref_bool};
use crate::ui::{self, node, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

fn copy_all_favorites_text(favorites: &[Value]) -> String {
    favorites
        .iter()
        .filter_map(|fav| {
            let word = fav["word"].as_str().unwrap_or("").trim();
            if word.is_empty() {
                return None;
            }
            let (trans, _) = anki::extract_translation_and_explanation(fav);
            if trans.is_empty() {
                Some(word.to_string())
            } else {
                Some(format!("{word}\t{trans}"))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    match operation {
        "extension:run-command" => {
            state["query"] = json!("");
            state["notice"] = Value::Null;
        }
        "extension:search-text-changed" => {
            state["query"] = json!(payload["searchText"].as_str().unwrap_or("").trim());
            state["notice"] = Value::Null;
        }
        "extension:invoke-action" => {
            let action_id = payload["actionId"].as_str().unwrap_or("");
            let route = state["actions"]
                .get(action_id)
                .cloned()
                .ok_or("Action is no longer available")?;
            let verb = route["verb"].as_str().unwrap_or("");
            let data = &route["data"];

            match verb {
                "copy" => {
                    sdk::copy(ctx, data.as_str().unwrap_or("")).await?;
                    return Ok(sdk::unchanged());
                }
                "anki-one" => {
                    let msg = anki::add_favorites_to_anki(&[data.clone()], prefs).await?;
                    state["notice"] = json!(msg);
                }
                "anki-all" => {
                    let store = storage::read(ctx).await?;
                    let favs = store["favorites"].as_array().cloned().unwrap_or_default();
                    let msg = anki::add_favorites_to_anki(&favs, prefs).await?;
                    state["notice"] = json!(msg);
                }
                "remove" => {
                    storage::remove_favorite(
                        ctx,
                        data["word"].as_str().unwrap_or(""),
                        data["fromLanguage"].as_str().unwrap_or(""),
                        data["toLanguage"].as_str().unwrap_or(""),
                    )
                    .await?;
                    state["notice"] = json!("Removed favorite word");
                }
                "clear-all" => {
                    if super::confirm_removal(
                        ctx,
                        "Clear All Favorites?",
                        "This removes every saved word and cannot be undone.",
                        "Clear All",
                    )
                    .await?
                    {
                        storage::clear_favorites(ctx).await?;
                        state["notice"] = json!("Cleared all favorites");
                    }
                }
                _ => return Err("Unknown Favorite Words action".into()),
            }
        }
        "extension:refresh-session" | "extension:dispose-session" => return Ok(sdk::unchanged()),
        _ => return Err("Unsupported operation".into()),
    }

    render(ctx, prefs, state).await
}

async fn render(ctx: &ExtensionContext, prefs: &Value, state: &mut Value) -> CoreResult {
    let store = storage::read(ctx).await?;
    let flags_are_not_languages = pref_bool(prefs, "flagsAreNotLanguages", false);
    let query = state["query"].as_str().unwrap_or("");
    let lower = query.to_lowercase();

    let all_favs = store["favorites"].as_array().cloned().unwrap_or_default();
    let copy_all = copy_all_favorites_text(&all_favs);

    let filtered: Vec<&Value> = all_favs
        .iter()
        .filter(|fav| {
            if lower.is_empty() {
                return true;
            }
            let word = fav["word"].as_str().unwrap_or("").to_lowercase();
            let (trans, _) = anki::extract_translation_and_explanation(fav);
            word.contains(&lower) || trans.to_lowercase().contains(&lower)
        })
        .collect();

    let mut view = View::default();
    let mut rows = Vec::new();
    for fav in &filtered {
        let word = fav["word"].as_str().unwrap_or("");
        let from_code = fav["fromLanguage"].as_str().unwrap_or("auto");
        let to_code = fav["toLanguage"].as_str().unwrap_or("en");
        let (trans, _) = anki::extract_translation_and_explanation(fav);
        let subtitle = trans.lines().next().unwrap_or("").to_string();
        let copy_val = if subtitle.is_empty() { word.to_string() } else { trans.clone() };
        let f_info = languages::get_info(from_code);
        let t_info = languages::get_info(to_code);

        let actions = vec![
            view.action("Copy Translation", "copy", json!(copy_val)),
            view.action("Copy All to Clipboard", "copy", json!(copy_all)),
            view.action("Add to Anki", "anki-one", (*fav).clone()),
            view.action("Add All to Anki", "anki-all", Value::Null),
            view.destructive_action(
                "Remove from Favorites",
                "remove",
                json!({"word": word, "fromLanguage": from_code, "toLanguage": to_code}),
            ),
            view.destructive_action("Clear All Favorites", "clear-all", Value::Null),
        ];

        let markdown = ui::render_favorite_markdown(fav, flags_are_not_languages);
        rows.push(node(
            "List.Item",
            json!({
                "id": format!("fav:{word}:{from_code}:{to_code}"),
                "title": word,
                "subtitle": subtitle,
                "accessories": [{
                    "tag": format!(
                        "{} → {}",
                        display_badge(f_info, flags_are_not_languages),
                        display_badge(t_info, flags_are_not_languages)
                    )
                }],
                "actionIds": actions,
                "detail": node("List.Item.Detail", json!({"markdown": markdown}), vec![]),
            }),
            vec![],
        ));
    }

    let children = if rows.is_empty() {
        vec![node(
            "List.EmptyView",
            json!({
                "title": if all_favs.is_empty() { "No Favorite Words" } else { "No Matching Favorites" },
                "description": "Star a word from Search Word to save its offline dictionary and translation snapshot here."
            }),
            vec![],
        )]
    } else {
        vec![node(
            "List.Section",
            json!({"title": format!("Favorites · {}", filtered.len())}),
            rows,
        )]
    };

    let placeholder = match state["notice"].as_str() {
        Some(n) if !n.is_empty() => format!("Search favorite words · {n}"),
        _ => "Search favorite words...".to_string(),
    };
    Ok(view.finish(
        state,
        "Favorite Words",
        node(
            "List",
            json!({
                "searchText": query,
                "searchBarPlaceholder": placeholder,
                "__hasServerSearch": true,
                "filtering": false,
                "isShowingDetail": !filtered.is_empty(),
            }),
            children,
        ),
    ))
}
