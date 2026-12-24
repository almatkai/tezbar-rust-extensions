use crate::{ui, ACTION, REFRESH, RUN};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const STORE_NAME: &str = "gitmoji";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CATALOG_ITEMS: usize = 512;
const EMBEDDED_GITMOJIS_JSON: &str = include_str!("../gitmoji/resources/gitmojis.json");

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Gitmoji {
    pub emoji: String,
    #[serde(default)]
    pub entity: String,
    pub code: String,
    pub description: String,
    pub name: String,
}

#[derive(Deserialize)]
struct GitmojiFeed {
    #[serde(default)]
    gitmojis: Vec<Gitmoji>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct FrecencyEntry {
    count: u64,
    last_used_ms: u64,
    seq: u64,
}

pub fn default_gitmojis() -> &'static Vec<Gitmoji> {
    static DEFAULTS: OnceLock<Vec<Gitmoji>> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        let feed: GitmojiFeed =
            serde_json::from_str(EMBEDDED_GITMOJIS_JSON).expect("valid embedded gitmojis.json");
        feed.gitmojis
    })
}

pub fn build_feed_url() -> Result<reqwest::Url, String> {
    ui::endpoint_url(
        "https://gitmoji.dev/api/gitmojis",
        "TEZBAR_GITMOJI_FIXTURE_ORIGIN",
        "/api/gitmojis",
    )
}

pub fn parse_feed(bytes: &[u8]) -> Result<Vec<Gitmoji>, String> {
    let feed: GitmojiFeed =
        serde_json::from_slice(bytes).map_err(|_| "Gitmoji API returned invalid JSON")?;
    let mut out = Vec::new();
    for item in feed.gitmojis.into_iter().take(MAX_CATALOG_ITEMS) {
        let emoji = item.emoji.trim();
        let code = item.code.trim();
        let description = item.description.trim();
        let name = item.name.trim();
        if emoji.is_ascii() || code.is_empty() || description.is_empty() || name.is_empty() {
            continue;
        }
        // Icon values can also be URLs or file paths in Tezbar. Catalog icons are text.
        if !emoji.chars().all(|c| !c.is_ascii() || c.is_ascii_digit() || matches!(c, '#' | '*')) {
            continue;
        }
        if emoji.len() > 32 || code.len() > 128 || description.len() > 512 || name.len() > 128 {
            continue;
        }
        out.push(Gitmoji {
            emoji: emoji.to_string(),
            entity: item.entity.trim().to_string(),
            code: code.to_string(),
            description: description.to_string(),
            name: name.to_string(),
        });
    }
    if out.is_empty() {
        return Err("Gitmoji API returned an empty catalog".into());
    }
    Ok(out)
}

async fn fetch_live_gitmojis(client: &Client) -> Result<Vec<Gitmoji>, String> {
    let url = build_feed_url()?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "Failed to fetch latest gitmojis".to_string())?;
    if !response.status().is_success() {
        return Err(format!(
            "Gitmoji API returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let bytes = ui::read_bounded(response, MAX_RESPONSE_BYTES, "Gitmoji API").await?;
    parse_feed(&bytes)
}

pub fn is_subsequence_of(token: &str, text: &str) -> bool {
    let mut t_chars = token.chars().peekable();
    let Some(mut target) = t_chars.next() else {
        return true;
    };
    for ch in text.chars() {
        if ch == target {
            match t_chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

pub fn score_gitmoji(gitmoji: &Gitmoji, token: &str) -> i32 {
    let name = gitmoji.name.to_lowercase();
    let code = gitmoji.code.replace(':', "").to_lowercase();
    let description = gitmoji.description.to_lowercase();

    if name == token || code == token {
        return 4;
    }
    if name.starts_with(token) || code.starts_with(token) {
        return 3;
    }
    if name.contains(token) || code.contains(token) {
        return 2;
    }
    if description.contains(token) {
        return 1;
    }
    let haystack = format!("{name} {description}");
    if is_subsequence_of(token, &haystack) {
        return 0;
    }
    -1
}

pub fn filter_gitmojis(gitmojis: &[Gitmoji], search_text: &str) -> Vec<Gitmoji> {
    let tokens: Vec<String> = search_text
        .to_lowercase()
        .split_whitespace()
        .map(|tok| tok.replace(':', ""))
        .filter(|tok| !tok.is_empty())
        .collect();
    if tokens.is_empty() {
        return gitmojis.to_vec();
    }

    let mut matches: Vec<(i32, usize, &Gitmoji)> = gitmojis
        .iter()
        .enumerate()
        .filter_map(|(idx, gitmoji)| {
            let mut total = 0i32;
            for token in &tokens {
                let s = score_gitmoji(gitmoji, token);
                if s < 0 {
                    return None;
                }
                total += s;
            }
            Some((total, idx, gitmoji))
        })
        .collect();

    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    matches.into_iter().map(|(_, _, g)| g.clone()).collect()
}

pub fn preferred_content(gitmoji: &Gitmoji, copy_pref: &str) -> String {
    match copy_pref {
        "code" => gitmoji.code.clone(),
        "description-emoji" => format!("{} {}", gitmoji.emoji, gitmoji.description),
        "description-code" => format!("{} {}", gitmoji.code, gitmoji.description),
        _ => gitmoji.emoji.clone(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn load_frecency(store: &Value) -> BTreeMap<String, FrecencyEntry> {
    store
        .get("frecency")
        .and_then(|v| serde_json::from_value::<BTreeMap<String, FrecencyEntry>>(v.clone()).ok())
        .unwrap_or_default()
}

fn sort_by_frecency(catalog: &[Gitmoji], store: &Value) -> Vec<Gitmoji> {
    let frecency = load_frecency(store);
    if frecency.is_empty() {
        return catalog.to_vec();
    }
    let mut indexed: Vec<(usize, &Gitmoji, FrecencyEntry)> = catalog
        .iter()
        .enumerate()
        .map(|(idx, g)| {
            let entry = frecency.get(&g.code).cloned().unwrap_or_default();
            (idx, g, entry)
        })
        .collect();

    indexed.sort_by(|a, b| {
        match b.2.count.cmp(&a.2.count) {
            Ordering::Equal => {}
            other => return other,
        }
        match b.2.seq.cmp(&a.2.seq) {
            Ordering::Equal => {}
            other => return other,
        }
        match b.2.last_used_ms.cmp(&a.2.last_used_ms) {
            Ordering::Equal => {}
            other => return other,
        }
        a.0.cmp(&b.0)
    });

    indexed.into_iter().map(|(_, g, _)| g.clone()).collect()
}

fn catalog_from_state(state: &Value) -> Vec<Gitmoji> {
    state
        .get("catalog")
        .and_then(|v| serde_json::from_value::<Vec<Gitmoji>>(v.clone()).ok())
        .filter(|list| !list.is_empty())
        .unwrap_or_else(|| default_gitmojis().clone())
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
    if command != "gitmoji" {
        return Err("Unknown command".into());
    }

    let mut effects = Vec::new();
    let store = if operation == ACTION {
        let verb = ui::text(route, "verb");
        match verb {
            "copy-visit" | "paste-visit" => {
                let code = route["value"]["code"].as_str().unwrap_or_default().to_string();
                let content = route["value"]["text"]
                    .as_str()
                    .ok_or("Missing clipboard text")?
                    .to_string();
                if verb == "paste-visit" {
                    ui::paste_text(ctx, &content).await?;
                } else {
                    ui::copy_text(ctx, &content).await?;
                }
                let updated = sdk::update_store(ctx, STORE_NAME, move |store| {
                    let mut map = load_frecency(store);
                    let next_seq = store
                        .get("nextSeq")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        + 1;
                    store["nextSeq"] = json!(next_seq);
                    if !code.is_empty() {
                        let entry = map.entry(code).or_default();
                        entry.count += 1;
                        entry.last_used_ms = now_ms();
                        entry.seq = next_seq;
                    }
                    store["frecency"] = json!(map);
                    Ok(())
                })
                .await?;
                effects.push(ui::toast(
                    "success",
                    if verb == "paste-visit" {
                        "Pasted to Active App"
                    } else {
                        "Copied to Clipboard"
                    },
                    Some(&content),
                ));
                updated
            }
            "reset-ranking" => {
                let code = route["value"].as_str().unwrap_or_default().to_string();
                let target = code.clone();
                let updated = sdk::update_store(ctx, STORE_NAME, move |store| {
                    let mut map = load_frecency(store);
                    map.remove(&target);
                    store["frecency"] = json!(map);
                    Ok(())
                })
                .await?;
                effects.push(ui::toast("success", "Ranking Reset", Some(&code)));
                updated
            }
            _ => return Err("Unknown action".into()),
        }
    } else {
        if operation == RUN || operation == REFRESH || state.get("catalog").is_none() {
            match fetch_live_gitmojis(client).await {
                Ok(items) => {
                    state["catalog"] = json!(items);
                }
                Err(_) => {
                    state["catalog"] = json!(default_gitmojis());
                    effects.push(ui::toast(
                        "failure",
                        "Failed to fetch latest gitmojis",
                        Some("Using saved gitmojis as fallback"),
                    ));
                }
            }
        }
        sdk::read_store(ctx, STORE_NAME).await?
    };

    render(state, &store, effects)
}

fn render(state: &mut Value, store: &Value, effects: Vec<Value>) -> CoreResult {
    let prefs = &state["preferences"];
    let copy_pref = ui::pref_str(prefs, "copy", "emoji");
    let action_pref = ui::pref_str(prefs, "action", "paste");
    let query = ui::text(state, "query");

    let catalog = catalog_from_state(state);
    let sorted = sort_by_frecency(&catalog, store);
    let filtered = filter_gitmojis(&sorted, query);

    let mut view = ui::View::default();
    let mut children = Vec::new();

    if filtered.is_empty() {
        children.push(ui::node(
            "List.EmptyView",
            json!({
                "title": "No Gitmoji Found",
                "description": "Try searching for a gitmoji name, code or description."
            }),
            vec![],
        ));
    } else {
        for g in &filtered {
            let content = preferred_content(g, copy_pref);
            let emoji_desc = format!("{} {}", g.emoji, g.description);
            let code_desc = format!("{} {}", g.code, g.description);

            let primary_id = if action_pref == "copy" {
                view.action_full(
                    "Copy to Clipboard",
                    "Action.CopyToClipboard",
                    None,
                    None,
                    None,
                    "copy-visit",
                    json!({"code": g.code, "text": content}),
                )
            } else {
                view.action_full(
                    "Paste to Active App",
                    "Action.Paste",
                    None,
                    None,
                    None,
                    "paste-visit",
                    json!({"code": g.code, "text": content}),
                )
            };

            let copy_emoji_id = view.action_full(
                "Copy Emoji",
                "Action.CopyToClipboard",
                Some("Copy"),
                None,
                Some((ui::shortcut_shift_mods(), "c")),
                "copy-visit",
                json!({"code": g.code, "text": g.emoji}),
            );
            let copy_code_id = view.action_full(
                "Copy Code",
                "Action.CopyToClipboard",
                Some("Copy"),
                None,
                Some((ui::shortcut_opt_mods(), "c")),
                "copy-visit",
                json!({"code": g.code, "text": g.code}),
            );
            let copy_emoji_desc_id = view.action_full(
                "Copy Emoji + Description",
                "Action.CopyToClipboard",
                Some("Copy"),
                None,
                Some((&["ctrl", "shift"], if cfg!(windows) { "d" } else { "c" })),
                "copy-visit",
                json!({"code": g.code, "text": emoji_desc}),
            );
            let copy_code_desc_id = view.action_full(
                "Copy Code + Description",
                "Action.CopyToClipboard",
                Some("Copy"),
                None,
                Some((&["ctrl", "opt"], if cfg!(windows) { "d" } else { "c" })),
                "copy-visit",
                json!({"code": g.code, "text": code_desc}),
            );
            let reset_id = view.action_full(
                "Reset Ranking",
                "Action",
                Some("Copy"),
                None,
                None,
                "reset-ranking",
                json!(g.code),
            );

            let paste_emoji_id = view.action_full(
                "Paste Emoji",
                "Action.Paste",
                Some("Paste"),
                None,
                Some((ui::shortcut_shift_mods(), "p")),
                "paste-visit",
                json!({"code": g.code, "text": g.emoji}),
            );
            let paste_code_id = view.action_full(
                "Paste Code",
                "Action.Paste",
                Some("Paste"),
                None,
                Some((ui::shortcut_opt_mods(), "p")),
                "paste-visit",
                json!({"code": g.code, "text": g.code}),
            );
            let paste_emoji_desc_id = view.action_full(
                "Paste Emoji + Description",
                "Action.Paste",
                Some("Paste"),
                None,
                Some((&["ctrl", "shift"], if cfg!(windows) { "o" } else { "p" })),
                "paste-visit",
                json!({"code": g.code, "text": emoji_desc}),
            );
            let paste_code_desc_id = view.action_full(
                "Paste Code + Description",
                "Action.Paste",
                Some("Paste"),
                None,
                Some((&["ctrl", "opt"], if cfg!(windows) { "o" } else { "p" })),
                "paste-visit",
                json!({"code": g.code, "text": code_desc}),
            );

            children.push(ui::node(
                "List.Item",
                json!({
                    "id": g.name,
                    "title": g.description,
                    "icon": g.emoji,
                    "accessories": [{"tag": {"value": g.code, "color": "Yellow"}}],
                    "actionIds": [
                        primary_id,
                        copy_emoji_id,
                        copy_code_id,
                        copy_emoji_desc_id,
                        copy_code_desc_id,
                        reset_id,
                        paste_emoji_id,
                        paste_code_id,
                        paste_emoji_desc_id,
                        paste_code_desc_id,
                    ]
                }),
                vec![],
            ));
        }
    }

    Ok(view.finish_with_effects(
        state,
        "Gitmoji Search",
        "List",
        json!({
            "searchBarPlaceholder": "Search your gitmoji...",
            "filtering": false,
            "__hasServerSearch": true,
            "isLoading": false
        }),
        children,
        effects,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_has_all_74_gitmojis() {
        let items = default_gitmojis();
        assert_eq!(items.len(), 74);
        assert_eq!(items[0].name, "art");
        assert_eq!(items[0].code, ":art:");
        assert_eq!(items[0].emoji, "🎨");
    }

    #[test]
    fn scoring_keeps_name_and_code_first_class() {
        let items = default_gitmojis();
        let art_results = filter_gitmojis(items, "art");
        assert_eq!(art_results[0].name, "art");

        let check_results = filter_gitmojis(items, "white_check_mark");
        assert_eq!(check_results[0].code, ":white_check_mark:");

        let hyphen_results = filter_gitmojis(items, ":white-check-mark:");
        assert_eq!(hyphen_results[0].name, "white-check-mark");
    }

    #[test]
    fn preferred_content_formats_all_variants() {
        let g = &default_gitmojis()[5]; // sparkles
        assert_eq!(g.code, ":sparkles:");
        assert_eq!(preferred_content(g, "emoji"), "✨");
        assert_eq!(preferred_content(g, "code"), ":sparkles:");
        assert_eq!(
            preferred_content(g, "description-emoji"),
            "✨ Introduce new features."
        );
        assert_eq!(
            preferred_content(g, "description-code"),
            ":sparkles: Introduce new features."
        );
    }

    #[test]
    fn frecency_sorting_promotes_visited_and_resets_cleanly() {
        let items = default_gitmojis();
        let store = json!({
            "frecency": {
                ":bug:": {"count": 2, "last_used_ms": 100, "seq": 1},
                ":sparkles:": {"count": 5, "last_used_ms": 200, "seq": 2}
            }
        });
        let sorted = sort_by_frecency(items, &store);
        assert_eq!(sorted[0].code, ":sparkles:");
        assert_eq!(sorted[1].code, ":bug:");
        assert_eq!(sorted[2].code, ":art:");
    }
}
