use crate::{ui, ACTION, RUN, SEARCH};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const STORE_NAME: &str = "amazon-search";
pub const MAX_RECENT_SEARCHES: usize = 7;
const MAX_RESPONSE_BYTES: usize = 512 * 1024;

pub const MARKETPLACE_IDS: &[(&str, &str)] = &[
    ("com.au", "A39IBJ37TRP1C6"),
    ("com.be", "AMEN7PMS3EDWL"),
    ("com.br", "A2Q3Y263D00KWC"),
    ("ca", "A2EUQ1WTGCTBG2"),
    ("cn", "AAHKV2X7AFYLW"),
    ("fr", "A13V1IB3VIYZZH"),
    ("de", "A1PA6795UKMFR9"),
    ("eg", "ARBP9OOSHTCHU"),
    ("in", "A21TJRUUN4KGV"),
    ("ie", "A28R8C7NBKEWEA"),
    ("it", "APJ6JRA9NG5V4"),
    ("co.jp", "A1VC38T7YXB528"),
    ("com.mx", "A1AM78C64UM0Y8"),
    ("nl", "A1805IZSGTT6HS"),
    ("pl", "A1C3SOZRARQ6R3"),
    ("sa", "A17E79C6D8DWNP"),
    ("sg", "A19VAU5U5O7RUS"),
    ("co.za", "AE08WJ6YKNBMC"),
    ("es", "A1RKKUPIHCS9HS"),
    ("se", "A2NODRKZP88ZB9"),
    ("com.tr", "A33AVAJ2PDY3EV"),
    ("ae", "A2VIGQ35RCS4UG"),
    ("co.uk", "A1F83G8C2ARO7P"),
    ("com", "ATVPDKIKX0DER"),
];

#[derive(Deserialize)]
struct AutocompleteResponse {
    #[serde(default)]
    suggestions: Vec<SuggestionEntry>,
}

#[derive(Deserialize)]
struct SuggestionEntry {
    value: Option<String>,
}

pub fn marketplace_id(tld: &str) -> Option<&'static str> {
    MARKETPLACE_IDS
        .iter()
        .find(|(domain, _)| *domain == tld)
        .map(|(_, mid)| *mid)
}

pub fn search_url(tld: &str, query: &str) -> Result<String, String> {
    if marketplace_id(tld).is_none() {
        return Err("Unsupported Amazon marketplace".into());
    }
    Ok(format!(
        "https://www.amazon.{tld}/s?k={}",
        sdk::encode_component(query)
    ))
}

pub fn build_suggestions_url(tld: &str, query: &str) -> Result<reqwest::Url, String> {
    let mid = marketplace_id(tld).ok_or("Unsupported Amazon marketplace")?;
    let encoded = sdk::encode_component(query);
    let prod = format!("https://www.amazon.{tld}/suggestions?alias=aps&mid={mid}&prefix={encoded}");
    let rel = format!("/suggestions?alias=aps&mid={mid}&prefix={encoded}&tld={tld}");
    ui::endpoint_url(&prod, "TEZBAR_AMAZON_FIXTURE_ORIGIN", &rel)
}

pub fn merge_suggestions(query: &str, raw_values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    for value in raw_values {
        if !value.is_empty() && seen.insert(value.clone()) {
            values.push(value);
        }
    }
    if !query.is_empty() && !values.iter().any(|v| v == query) {
        values.insert(0, query.to_string());
    }
    values
}

async fn fetch_suggestions(
    client: &Client,
    tld: &str,
    query: &str,
) -> (Vec<String>, Option<String>) {
    if query.is_empty() {
        return (Vec::new(), None);
    }
    let url = match build_suggestions_url(tld, query) {
        Ok(url) => url,
        Err(err) => return (vec![query.to_string()], Some(err)),
    };
    let response = match client.get(url).send().await {
        Ok(resp) => resp,
        Err(_) => {
            return (
                vec![query.to_string()],
                Some("Could not fetch Amazon suggestions".into()),
            )
        }
    };
    if response.status().as_u16() >= 500 {
        return (vec![query.to_string()], None);
    }
    if !response.status().is_success() {
        let code = response.status().as_u16();
        return (
            vec![query.to_string()],
            Some(format!("Amazon suggestions returned HTTP {code}")),
        );
    }
    let bytes = match ui::read_bounded(response, MAX_RESPONSE_BYTES, "Amazon suggestions").await {
        Ok(bytes) => bytes,
        Err(err) => return (vec![query.to_string()], Some(err)),
    };
    let parsed: AutocompleteResponse = match serde_json::from_slice(&bytes) {
        Ok(parsed) => parsed,
        Err(_) => {
            return (
                vec![query.to_string()],
                Some("Amazon suggestions returned invalid JSON".into()),
            )
        }
    };
    let raw_values = parsed
        .suggestions
        .into_iter()
        .filter_map(|entry| entry.value)
        .collect();
    (merge_suggestions(query, raw_values), None)
}

fn load_recent_searches(store: &Value) -> Vec<String> {
    store
        .get("recentSearches")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .take(MAX_RECENT_SEARCHES)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub async fn handle(
    ctx: &ExtensionContext,
    client: &Client,
    command: &str,
    operation: &str,
    _payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command != "index" {
        return Err("Unknown command".into());
    }

    let tld = ui::pref_str(&state["preferences"], "top_level_domain", "com").to_string();
    if marketplace_id(&tld).is_none() {
        return Err("Unsupported Amazon marketplace".into());
    }

    let mut effects = Vec::new();
    let store = if operation == ACTION {
        let verb = ui::text(route, "verb");
        let item = route["value"].as_str().unwrap_or_default().to_string();
        match verb {
            "open-suggestion" => {
                let url = search_url(&tld, &item)?;
                ui::open_url(ctx, &url).await?;
                let saved = item.clone();
                sdk::update_store(ctx, STORE_NAME, move |store| {
                    let mut recent = load_recent_searches(store);
                    recent.retain(|entry| entry != &saved);
                    recent.insert(0, saved);
                    recent.truncate(MAX_RECENT_SEARCHES);
                    store["recentSearches"] = json!(recent);
                    Ok(())
                })
                .await?
            }
            "open-recent" => {
                let url = search_url(&tld, &item)?;
                ui::open_url(ctx, &url).await?;
                sdk::read_store(ctx, STORE_NAME).await?
            }
            "remove-recent" => {
                let target = item.clone();
                let updated = sdk::update_store(ctx, STORE_NAME, move |store| {
                    let mut recent = load_recent_searches(store);
                    recent.retain(|entry| entry != &target);
                    store["recentSearches"] = json!(recent);
                    Ok(())
                })
                .await?;
                effects.push(ui::toast("success", "Removed Search Item", Some(&item)));
                updated
            }
            "clear-history" => {
                let confirmed = ui::confirm(
                    ctx,
                    "Clear all recent searches?",
                    "This action cannot be undone.",
                    "Clear History",
                    true,
                )
                .await?;
                if !confirmed {
                    return Ok(sdk::unchanged());
                }
                let updated = sdk::update_store(ctx, STORE_NAME, |store| {
                    store["recentSearches"] = json!([]);
                    Ok(())
                })
                .await?;
                effects.push(ui::toast("success", "Cleared Search History", None));
                updated
            }
            _ => return Err("Unknown action".into()),
        }
    } else {
        sdk::read_store(ctx, STORE_NAME).await?
    };

    let query = ui::text(state, "query").to_string();
    let should_fetch = !query.is_empty()
        && (operation == SEARCH
            || operation == RUN
            || operation == crate::REFRESH
            || state.get("suggestions").is_none());

    if query.is_empty() {
        state["suggestions"] = json!([]);
    } else if should_fetch {
        let (suggestions, warning) = fetch_suggestions(client, &tld, &query).await;
        state["suggestions"] = json!(suggestions);
        if let Some(msg) = warning {
            effects.push(ui::toast("failure", "Suggestions Unavailable", Some(&msg)));
        }
    }

    render(state, &store, &tld, effects)
}

fn render(state: &mut Value, store: &Value, tld: &str, effects: Vec<Value>) -> CoreResult {
    let query = ui::text(state, "query");
    let mut view = ui::View::default();
    let mut children = Vec::new();

    if !query.is_empty() {
        let suggestions: Vec<String> = state["suggestions"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| vec![query.to_string()]);
        let items: Vec<Value> = suggestions
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let url = search_url(tld, item).unwrap_or_default();
                let open_id = view.action_full(
                    "Open in Browser",
                    "Action.OpenInBrowser",
                    None,
                    None,
                    None,
                    "open-suggestion",
                    json!(item),
                );
                ui::node(
                    "List.Item",
                    json!({
                        "id": format!("suggestion:{index}:{item}"),
                        "title": item,
                        "icon": "MagnifyingGlass",
                        "url": url,
                        "actionIds": [open_id]
                    }),
                    vec![],
                )
            })
            .collect();
        children.push(ui::node(
            "List.Section",
            json!({"title": "Suggestions", "subtitle": items.len().to_string()}),
            items,
        ));
    } else {
        let recent = load_recent_searches(store);
        if !recent.is_empty() {
            let remove_shortcut: (&[&str], &str) = (&["ctrl"], "x");
            let clear_shortcut: (&[&str], &str) = (&["ctrl", "shift"], "x");
            let items: Vec<Value> = recent
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let url = search_url(tld, item).unwrap_or_default();
                    let open_id = view.action_full(
                        "Open in Browser",
                        "Action.OpenInBrowser",
                        None,
                        None,
                        None,
                        "open-recent",
                        json!(item),
                    );
                    let remove_id = view.action_full(
                        "Remove Search Item",
                        "Action",
                        None,
                        Some("destructive"),
                        Some(remove_shortcut),
                        "remove-recent",
                        json!(item),
                    );
                    let clear_id = view.action_full(
                        "Clear Search History",
                        "Action",
                        None,
                        Some("destructive"),
                        Some(clear_shortcut),
                        "clear-history",
                        Value::Null,
                    );
                    ui::node(
                        "List.Item",
                        json!({
                            "id": format!("recent:{index}:{item}"),
                            "title": item,
                            "icon": "MagnifyingGlass",
                            "url": url,
                            "actionIds": [open_id, remove_id, clear_id]
                        }),
                        vec![],
                    )
                })
                .collect();
            children.push(ui::node(
                "List.Section",
                json!({"title": "Recent Searches"}),
                items,
            ));
        } else {
            children.push(ui::node(
                "List.EmptyView",
                json!({
                    "icon": {"source": "amazon-emptyview.png", "tintColor": "SecondaryText"},
                    "title": "What's on your shopping list?"
                }),
                vec![],
            ));
        }
    }

    Ok(view.finish_with_effects(
        state,
        "Search Amazon",
        "List",
        json!({
            "searchText": query,
            "searchBarPlaceholder": "Search Amazon",
            "filtering": false,
            "__hasServerSearch": true,
            "throttle": true
        }),
        children,
        effects,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_ids_cover_all_24_upstreams() {
        assert_eq!(MARKETPLACE_IDS.len(), 24);
        assert_eq!(marketplace_id("com"), Some("ATVPDKIKX0DER"));
        assert_eq!(marketplace_id("co.uk"), Some("A1F83G8C2ARO7P"));
        assert_eq!(marketplace_id("co.jp"), Some("A1VC38T7YXB528"));
        assert_eq!(marketplace_id("invalid"), None);
    }

    #[test]
    fn merge_suggestions_prepends_query_unless_present() {
        assert_eq!(
            merge_suggestions("kindle", vec!["kindle paperwhite".into(), "kindle".into()]),
            vec!["kindle paperwhite", "kindle"]
        );
        assert_eq!(
            merge_suggestions("desk", vec!["desk mat".into(), "desk lamp".into()]),
            vec!["desk", "desk mat", "desk lamp"]
        );
    }

    #[test]
    fn search_url_encodes_query_and_validates_tld() {
        assert_eq!(
            search_url("de", "usb c hub").unwrap(),
            "https://www.amazon.de/s?k=usb%20c%20hub"
        );
        assert!(search_url("evil.example", "test").is_err());
    }
}
