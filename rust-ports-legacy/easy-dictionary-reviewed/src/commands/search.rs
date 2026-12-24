use crate::anki;
use crate::languages::{self, display_badge, LANGUAGES};
use crate::providers::{self, ServiceResult};
use crate::storage::{self, pref_bool, pref_str};
use crate::ui::{self, node, View};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

async fn run_lookup(
    ctx: &ExtensionContext,
    prefs: &Value,
    state: &mut Value,
    query: &str,
    bypass_cache: bool,
) -> Result<(), String> {
    let trimmed = query.trim();
    state["query"] = json!(trimmed);
    state["notice"] = Value::Null;
    if trimmed.is_empty() {
        state["results"] = json!([]);
        return Ok(());
    }

    let (l1, l2) = languages::preferred_languages(prefs);
    let from_code = languages::detect_local(trimmed, l1, l2);
    let from = languages::get_info(from_code);

    let target_override = state["targetLanguage"].as_str().unwrap_or("");
    let to = if !target_override.is_empty() && target_override != "auto" {
        languages::get_info(target_override)
    } else {
        languages::auto_target_language(from.code, l1, l2)
    };
    state["fromLanguage"] = json!(from.code);
    state["effectiveToLanguage"] = json!(to.code);

    let cache_mode = pref_str(prefs, "queryCacheMode");
    let is_word = languages::looks_like_word(trimmed);
    let use_cache = !bypass_cache
        && (cache_mode == "all" || (cache_mode == "words" && is_word));

    let store = storage::read_migrated(ctx).await?;
    let cache_key = format!("{trimmed}\0{}\0{}", from.code, to.code);

    let mut cached_builtins: HashMap<String, ServiceResult> = HashMap::new();
    if use_cache {
        if let Some(cached) = storage::cache_lookup(&store, &cache_key, is_word) {
            if let Some(arr) = cached.as_array() {
                for item in arr {
                    if let Some(res) = ServiceResult::from_json(item) {
                        if !res.provider_key.starts_with("ai:") && res.error.is_none() {
                            cached_builtins.insert(res.provider_key.clone(), res);
                        }
                    }
                }
            }
        }
    }

    let (results, newly_fetched_builtins) = providers::run_enabled_with_cache(
        ctx,
        &store,
        prefs,
        trimmed,
        from,
        to,
        &cached_builtins,
    )
    .await;
    let serialized: Vec<Value> = results.iter().map(ServiceResult::to_json).collect();
    state["results"] = Value::Array(serialized);

    if use_cache && !newly_fetched_builtins.is_empty() {
        let mut merged = cached_builtins;
        for res in newly_fetched_builtins {
            if !res.provider_key.starts_with("ai:") && res.error.is_none() {
                merged.insert(res.provider_key.clone(), res);
            }
        }
        let cache_payload: Vec<Value> = merged.values().map(ServiceResult::to_json).collect();
        if !cache_payload.is_empty() {
            let _ = storage::cache_write(ctx, cache_key, Value::Array(cache_payload)).await;
        }
    }

    Ok(())
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    if languages::is_language_conflict(prefs) {
        let view = View::default();
        let empty = node(
            "List.EmptyView",
            json!({
                "title": "Preferred Languages Conflict",
                "description": "First Language and Second Language are set to the same language in Extension Settings. Please choose two different languages."
            }),
            vec![],
        );
        return Ok(view.finish(
            state,
            "Easy Dictionary",
            node("List", json!({"searchBarPlaceholder": "Preferred languages conflict"}), vec![empty]),
        ));
    }

    match operation {
        "extension:run-command" => {
            state["targetLanguage"] = json!("auto");
            let arg = payload["argumentValues"]["queryText"]
                .as_str()
                .unwrap_or("")
                .trim();
            let fallback = payload["fallbackText"].as_str().unwrap_or("").trim();
            let initial = if !arg.is_empty() {
                arg.to_string()
            } else if !fallback.is_empty() {
                fallback.to_string()
            } else if pref_bool(prefs, "enableAutomaticQuerySelectedText", true) {
                let sel = ctx
                    .host("host.selection.read", json!({"kind": "text"}))
                    .await
                    .unwrap_or_default();
                sel.as_str()
                    .or_else(|| sel["text"].as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string()
            } else {
                String::new()
            };
            run_lookup(ctx, prefs, state, &initial, false).await?;
        }
        "extension:search-text-changed" => {
            let text = payload["searchText"].as_str().unwrap_or("");
            run_lookup(ctx, prefs, state, text, false).await?;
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
                    let txt = data.as_str().unwrap_or("");
                    sdk::copy(ctx, txt).await?;
                    return Ok(sdk::unchanged());
                }
                "paste" => {
                    let txt = data.as_str().unwrap_or("");
                    ctx.host("host.clipboard.pasteText", json!({"text": txt}))
                        .await?;
                    return Ok(sdk::unchanged());
                }
                "open" => {
                    let raw = data.as_str().unwrap_or("");
                    if let Ok(parsed) = Url::parse(raw) {
                        if parsed.scheme() == "https" && parsed.host_str().is_some_and(|h| !h.is_empty()) {
                            sdk::open(ctx, parsed.as_str()).await?;
                        }
                    }
                    return Ok(sdk::unchanged());
                }
                "toggle-favorite" => {
                    let query = state["query"].as_str().unwrap_or("").trim().to_string();
                    if query.is_empty() {
                        return Ok(sdk::unchanged());
                    }
                    let from = state["fromLanguage"].as_str().unwrap_or("auto").to_string();
                    let to = state["effectiveToLanguage"].as_str().unwrap_or("en").to_string();
                    let services = state["results"].as_array().cloned().unwrap_or_default();
                    let phonetic = services
                        .iter()
                        .filter_map(|s| s["phonetic"].as_str())
                        .find(|p| !p.is_empty())
                        .unwrap_or("")
                        .to_string();
                    let entry = json!({
                        "word": query,
                        "fromLanguage": from,
                        "toLanguage": to,
                        "phonetic": phonetic,
                        "isWord": languages::looks_like_word(&query),
                        "services": services,
                        "createdAt": storage::now_ms(),
                    });
                    let added = storage::toggle_favorite(ctx, entry.clone()).await?;
                    if added && pref_bool(prefs, "enableAutomaticAddFavoriteToAnki", false) {
                        match anki::add_favorites_to_anki(&[entry], prefs).await {
                            Ok(msg) => state["notice"] = json!(format!("Saved to Favorites · {msg}")),
                            Err(err) => state["notice"] = json!(format!("Saved to Favorites · Anki failed: {err}")),
                        }
                    } else {
                        state["notice"] = json!(if added {
                            "Added to Favorites"
                        } else {
                            "Removed from Favorites"
                        });
                    }
                }
                "toggle-details" => {
                    let store = storage::read(ctx).await?;
                    let current = store["details"] != false;
                    storage::set_details(ctx, !current).await?;
                }
                "requery" => {
                    let q = state["query"].as_str().unwrap_or("").to_string();
                    run_lookup(ctx, prefs, state, &q, true).await?;
                }
                "clear-cache" => {
                    storage::clear_cache(ctx).await?;
                    state["notice"] = json!("Query cache cleared");
                }
                "target-lang" => {
                    let next_lang = payload["formValues"]["value"]
                        .as_str()
                        .or_else(|| data.as_str())
                        .unwrap_or("")
                        .to_string();
                    state["targetLanguage"] = json!(next_lang);
                    let q = state["query"].as_str().unwrap_or("").to_string();
                    run_lookup(ctx, prefs, state, &q, false).await?;
                }
                _ => return Err("Unknown Search Word action".into()),
            }
        }
        "extension:refresh-session" | "extension:dispose-session" => return Ok(sdk::unchanged()),
        _ => return Err("Unsupported operation".into()),
    }

    render(ctx, prefs, state).await
}

async fn render(ctx: &ExtensionContext, prefs: &Value, state: &mut Value) -> CoreResult {
    let store = storage::read(ctx).await?;
    let show_detail = store["details"] != false;
    let flags_are_not_languages = pref_bool(prefs, "flagsAreNotLanguages", false);
    let query = state["query"].as_str().unwrap_or("");
    let results: Vec<ServiceResult> = state["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(ServiceResult::from_json)
        .collect();

    let from = state["fromLanguage"].as_str().unwrap_or("auto");
    let to = state["effectiveToLanguage"].as_str().unwrap_or("en");
    let is_fav = !query.is_empty() && storage::is_favorite(&store, query, from, to);

    let mut view = View::default();
    let cache_enabled = pref_str(prefs, "queryCacheMode") != "off"
        && !pref_str(prefs, "queryCacheMode").is_empty();

    let mut by_section: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
    for res in &results {
        let copy_text = res.copy_text();
        let mut actions = vec![
            view.action("Copy Translation", "copy", json!(copy_text)),
            view.action("Paste Translation", "paste", json!(copy_text)),
            view.action("Copy Source Text", "copy", json!(res.word)),
            view.action(
                if is_fav { "Remove from Favorites" } else { "Add to Favorites" },
                "toggle-favorite",
                Value::Null,
            ),
            view.action(
                if show_detail { "Hide Details" } else { "Show Details" },
                "toggle-details",
                Value::Null,
            ),
            view.action("Requery All Services", "requery", Value::Null),
        ];
        if cache_enabled {
            actions.push(view.action("Clear Query Cache", "clear-cache", Value::Null));
        }
        if !res.web_url.is_empty() {
            actions.push(view.action("Open in Browser", "open", json!(res.web_url)));
        }

        let markdown = ui::render_service_markdown(res, &results, flags_are_not_languages, true);
        let mut accessories = Vec::new();
        if !res.phonetic.is_empty() {
            accessories.push(json!({"text": res.phonetic}));
        }
        let f_info = languages::get_info(&res.from_language);
        let t_info = languages::get_info(&res.to_language);
        accessories.push(json!({
            "tag": format!(
                "{} → {}",
                display_badge(f_info, flags_are_not_languages),
                display_badge(t_info, flags_are_not_languages)
            )
        }));

        let item = node(
            "List.Item",
            json!({
                "id": res.service_id,
                "title": res.summary_line(),
                "subtitle": res.service_label,
                "accessories": accessories,
                "actionIds": actions,
                "detail": node("List.Item.Detail", json!({"markdown": markdown}), vec![]),
            }),
            vec![],
        );

        let section_name = if res.kind == "dictionary" {
            "Dictionary"
        } else {
            "Translation"
        };
        by_section.entry(section_name).or_default().push(item);
    }

    let mut sections = Vec::new();
    for section_title in ["Dictionary", "Translation"] {
        if let Some(items) = by_section.remove(section_title) {
            if !items.is_empty() {
                sections.push(node("List.Section", json!({"title": section_title}), items));
            }
        }
    }

    if sections.is_empty() {
        let title = if query.is_empty() {
            "Easy Dictionary"
        } else {
            "No Enabled Providers Returned Results"
        };
        let desc = if query.is_empty() {
            "Type a word or phrase to look up definitions and translations. Manage AI & built-in providers in Manage Providers."
        } else {
            "Enable Bing, Google, Youdao, Linguee, or an AI provider in Extension Settings / Manage Providers."
        };
        sections.push(node(
            "List.EmptyView",
            json!({"title": title, "description": desc}),
            vec![],
        ));
    }

    let placeholder = match state["notice"].as_str() {
        Some(n) if !n.is_empty() => format!("Search word or translate text · {n}"),
        _ => "Search word or translate text...".to_string(),
    };
    let mut list_props = json!({
        "searchText": query,
        "searchBarPlaceholder": placeholder,
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": show_detail && !results.is_empty(),
    });

    if pref_bool(prefs, "enableSelectTargetLanguage", false) {
        let current_target = state["targetLanguage"].as_str().unwrap_or("auto");
        let opts: Vec<Value> = LANGUAGES
            .iter()
            .map(|l| {
                let title = if l.code == "auto" {
                    "🌐 Auto (Preferred)".to_string()
                } else {
                    format!("{} {}", l.emoji, l.english_name)
                };
                node(
                    "List.Dropdown.Item",
                    json!({"value": l.code, "title": title}),
                    vec![],
                )
            })
            .collect();
        list_props["searchBarAccessory"] = node(
            "List.Dropdown",
            json!({
                "tooltip": "Target Language",
                "value": current_target,
                "actionId": view.route("target-lang", Value::Null),
            }),
            opts,
        );
    }

    Ok(view.finish(state, "Easy Dictionary", node("List", list_props, sections)))
}
