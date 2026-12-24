use crate::{ui, ACTION, LOAD_MORE, RUN, SEARCH};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    sync::OnceLock,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const STORE_NAME: &str = "kaomoji-search";
const MAX_RECENT: usize = 16;
const PAGE_SIZE: usize = 120;
const KAOMOJI_JSON: &str = include_str!("../kaomoji-search/resources/kaomoji.json");

#[derive(Clone, Debug, Deserialize)]
struct RawEntry {
    name: String,
    entry: String,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default = "default_category")]
    category: String,
}

fn default_category() -> String {
    "UNASSIGNED".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct KaomojiItem {
    pub id: String,
    pub name: String,        // kaomoji characters (entry)
    pub description: String, // human name
    pub category: String,
    #[serde(skip_serializing, default)]
    pub keywords: Vec<String>,
}

fn database() -> &'static Vec<KaomojiItem> {
    static DB: OnceLock<Vec<KaomojiItem>> = OnceLock::new();
    DB.get_or_init(|| {
        let parsed: BTreeMap<String, RawEntry> =
            serde_json::from_str(KAOMOJI_JSON).expect("valid embedded kaomoji.json");
        parsed
            .into_values()
            .map(|e| KaomojiItem {
                id: format!("{}-{}", e.entry, e.name),
                name: e.entry,
                description: e.name,
                category: e.category,
                keywords: e.keywords,
            })
            .collect()
    })
}

pub fn search_items(query: &str) -> Vec<&'static KaomojiItem> {
    let q = query.trim().to_lowercase();
    let db = database();
    if q.is_empty() {
        return db.iter().collect();
    }
    db.iter()
        .filter(|item| {
            item.description.to_lowercase().contains(&q)
                || item.category.to_lowercase().contains(&q)
                || item
                    .keywords
                    .iter()
                    .any(|kw| kw.to_lowercase().contains(&q))
        })
        .collect()
}

fn to_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 6);
    for code in s.chars().map(u32::from) {
        out.push_str(&format!("&#{code};"));
    }
    out
}

pub fn base64_svg_url(kaomoji: &str, dark: bool) -> String {
    let fill = if dark { "#fff" } else { "#000" };
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\" viewBox=\"0 0 100 100\" >\n  <text dominant-baseline=\"middle\" x=\"45\" y=\"45\" text-anchor=\"middle\" fill=\"{fill}\" font-size=\"8px\" text-length=\"90\" length-adjust=\"spacing\">\n    {}\n  </text>\n</svg>",
        to_html_entities(kaomoji)
    );
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg.as_bytes()))
}

fn load_stored_list(store: &Value, key: &str) -> Vec<KaomojiItem> {
    store
        .get(key)
        .and_then(|v| serde_json::from_value::<Vec<KaomojiItem>>(v.clone()).ok())
        .unwrap_or_default()
}

fn find_item_by_id(id: &str, store: &Value) -> Option<KaomojiItem> {
    database()
        .iter()
        .find(|i| i.id == id)
        .cloned()
        .or_else(|| load_stored_list(store, "favorites").into_iter().find(|i| i.id == id))
        .or_else(|| load_stored_list(store, "recent").into_iter().find(|i| i.id == id))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    _payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command != "index" {
        return Err("Unknown command".into());
    }

    let mut effects = Vec::new();
    if operation == RUN || operation == SEARCH {
        state["limit"] = json!(PAGE_SIZE);
    } else if operation == LOAD_MORE {
        let current = state["limit"].as_u64().unwrap_or(PAGE_SIZE as u64);
        state["limit"] = json!(current + PAGE_SIZE as u64);
    }
    let store = if operation == RUN {
        sdk::read_store(ctx, STORE_NAME).await?
    } else if operation == ACTION {
        let verb = ui::text(route, "verb");
        let id = route["value"].as_str().unwrap_or_default();
        match verb {
            "open-preferences" => {
                ui::open_preferences(ctx).await?;
                return Ok(sdk::unchanged());
            }
            "paste" | "copy" => {
                let current_store = sdk::read_store(ctx, STORE_NAME).await?;
                let item = find_item_by_id(id, &current_store)
                    .ok_or("Selected kaomoji is no longer available")?;
                if verb == "paste" {
                    ui::paste_text(ctx, &item.name).await?;
                } else {
                    ui::copy_text(ctx, &item.name).await?;
                }
                let saved = item.clone();
                let updated = sdk::update_store(ctx, STORE_NAME, move |store| {
                    let mut recent = load_stored_list(store, "recent");
                    recent.retain(|x| x.name != saved.name);
                    recent.insert(0, saved);
                    recent.truncate(MAX_RECENT);
                    store["recent"] = json!(recent);
                    Ok(())
                })
                .await?;
                effects.push(ui::toast(
                    "success",
                    if verb == "paste" {
                        "Pasted to Active App"
                    } else {
                        "Copied to Clipboard"
                    },
                    Some(&item.name),
                ));
                updated
            }
            "toggle-favorite" => {
                let current_store = sdk::read_store(ctx, STORE_NAME).await?;
                let item = find_item_by_id(id, &current_store)
                    .ok_or("Selected kaomoji is no longer available")?;
                let target_id = item.id.clone();
                let updated = sdk::update_store(ctx, STORE_NAME, move |store| {
                    let mut favorites = load_stored_list(store, "favorites");
                    if let Some(pos) = favorites.iter().position(|x| x.id == target_id) {
                        favorites.remove(pos);
                    } else {
                        favorites.push(item);
                    }
                    store["favorites"] = json!(favorites);
                    Ok(())
                })
                .await?;
                let now_pinned = load_stored_list(&updated, "favorites")
                    .iter()
                    .any(|favorite| favorite.id == id);
                effects.push(ui::toast(
                    "success",
                    if now_pinned {
                        "Pinned to Favorites"
                    } else {
                        "Unpinned from Favorites"
                    },
                    None,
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
    let display_mode = ui::pref_str(prefs, "displayMode", "list");
    let primary_action = ui::pref_str(prefs, "primaryAction", "paste-to-active-app");
    let is_grid = display_mode == "grid";

    let query = ui::text(state, "query");
    let results = search_items(query);
    let favorites = load_stored_list(store, "favorites");
    let recent = load_stored_list(store, "recent");
    let favorite_ids: HashSet<String> = favorites.iter().map(|i| i.id.clone()).collect();
    let recent_non_pinned: Vec<KaomojiItem> = recent
        .into_iter()
        .filter(|i| !favorite_ids.contains(&i.id))
        .collect();

    let mut view = ui::View::default();
    let pin_shortcut = (ui::shortcut_shift_mods(), "p");

    let mut make_item = |item: &KaomojiItem, section_tag: &str, view: &mut ui::View| {
        let is_pinned = favorite_ids.contains(&item.id);
        let paste_id = view.action_full(
            "Paste in Active App",
            "Action",
            Some("Primary"),
            None,
            None,
            "paste",
            json!(item.id),
        );
        let copy_id = view.action_full(
            "Copy to Clipboard",
            "Action",
            Some("Primary"),
            None,
            None,
            "copy",
            json!(item.id),
        );
        let pin_id = view.action_full(
            if is_pinned {
                "Unpin from Favorites"
            } else {
                "Pin to Favorites"
            },
            "Action",
            Some("Favorites"),
            None,
            Some(pin_shortcut),
            "toggle-favorite",
            json!(item.id),
        );
        let prefs_id = view.action_full(
            "Open Extension Preferences",
            "Action",
            Some("Settings"),
            None,
            None,
            "open-preferences",
            Value::Null,
        );

        let action_ids = if primary_action == "copy-to-clipboard" {
            vec![copy_id, paste_id, pin_id, prefs_id]
        } else {
            vec![paste_id, copy_id, pin_id, prefs_id]
        };

        let row_id = format!("{section_tag}:{}", item.id);
        if is_grid {
            ui::node(
                "Grid.Item",
                json!({
                    "id": row_id,
                    "title": item.description,
                    "subtitle": item.name,
                    "content": {
                        "source": {
                            "dark": base64_svg_url(&item.name, true),
                            "light": base64_svg_url(&item.name, false)
                        }
                    },
                    "actionIds": action_ids
                }),
                vec![],
            )
        } else {
            ui::node(
                "List.Item",
                json!({
                    "id": row_id,
                    "title": item.name,
                    "accessories": [{"text": item.description}],
                    "actionIds": action_ids
                }),
                vec![],
            )
        }
    };

    let section_kind = if is_grid { "Grid.Section" } else { "List.Section" };
    let limit = state["limit"].as_u64().unwrap_or(PAGE_SIZE as u64) as usize;
    let mut rendered_count = 0usize;
    let mut has_more = false;
    let mut children = Vec::new();

    if query.is_empty() {
        if !favorites.is_empty() {
            let items: Vec<Value> = favorites
                .iter()
                .map(|i| make_item(i, "fav", &mut view))
                .collect();
            children.push(ui::node(
                section_kind,
                json!({"title": "Pinned Favorites", "subtitle": items.len().to_string()}),
                items,
            ));
        }

        if !recent_non_pinned.is_empty() {
            let items: Vec<Value> = recent_non_pinned
                .iter()
                .map(|i| make_item(i, "recent", &mut view))
                .collect();
            children.push(ui::node(
                section_kind,
                json!({"title": "Frequently Used", "subtitle": items.len().to_string()}),
                items,
            ));
        }

        let mut grouped: BTreeMap<String, Vec<&KaomojiItem>> = BTreeMap::new();
        for item in results {
            grouped.entry(item.category.clone()).or_default().push(item);
        }
        let mut categories: Vec<String> = grouped.keys().cloned().collect();
        categories.sort_by(|a, b| match (a.as_str(), b.as_str()) {
            ("UNASSIGNED", "UNASSIGNED") => std::cmp::Ordering::Equal,
            ("UNASSIGNED", _) => std::cmp::Ordering::Greater,
            (_, "UNASSIGNED") => std::cmp::Ordering::Less,
            _ => a.cmp(b),
        });

        for cat in categories {
            if rendered_count >= limit {
                has_more = true;
                break;
            }
            if let Some(items_ref) = grouped.get(&cat) {
                let remaining = limit - rendered_count;
                let take_count = items_ref.len().min(remaining);
                if items_ref.len() > take_count {
                    has_more = true;
                }
                rendered_count += take_count;
                let items: Vec<Value> = items_ref[..take_count]
                    .iter()
                    .map(|i| make_item(i, &cat, &mut view))
                    .collect();
                children.push(ui::node(
                    section_kind,
                    json!({"title": cat, "subtitle": items_ref.len().to_string()}),
                    items,
                ));
            }
        }
    } else if results.is_empty() {
        children.push(ui::node(
            if is_grid { "Grid.EmptyView" } else { "List.EmptyView" },
            json!({"title": "No Kaomoji Found", "description": "Try a different keyword."}),
            vec![],
        ));
    } else {
        let total = results.len();
        let take_count = total.min(limit);
        has_more = total > take_count;
        let items: Vec<Value> = results[..take_count]
            .iter()
            .map(|i| make_item(i, "search", &mut view))
            .collect();
        children.push(ui::node(
            section_kind,
            json!({"title": "Results", "subtitle": total.to_string()}),
            items,
        ));
    }

    let root_kind = if is_grid { "Grid" } else { "List" };
    let mut props = json!({
        "searchText": query,
        "searchBarPlaceholder": "Search by name...",
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": has_more,
        "pagination": {"hasMore": has_more},
        "throttle": true
    });
    if is_grid {
        props["columns"] = json!(4);
    }

    Ok(view.finish_with_effects(
        state,
        "Search Kaomoji",
        root_kind,
        props,
        children,
        effects,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_asciilib_loads_and_searches() {
        let all = search_items("");
        assert!(all.len() > 1000);
        let bears = search_items("bear");
        // The source data repeats the bear key. JSON parsers retain the last entry.
        assert!(bears.iter().any(|i| i.description == "bear" && i.name == "(￣(エ)￣)"));
        let animals = search_items("animal");
        assert!(!animals.is_empty());
    }

    #[test]
    fn base64_svg_encodes_entities() {
        let url = base64_svg_url("(´ε｀ )", true);
        assert!(url.starts_with("data:image/svg+xml;base64,"));
        let decoded = String::from_utf8(
            STANDARD
                .decode(url.trim_start_matches("data:image/svg+xml;base64,"))
                .unwrap(),
        )
        .unwrap();
        assert!(decoded.contains("fill=\"#fff\""));
        assert!(decoded.contains("&#40;"));
        assert_eq!(to_html_entities("\u{1f338}"), "&#127800;");
    }
}
