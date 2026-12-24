use crate::{
    html::{self, HtmlElement},
    ui, ACTION, REFRESH, RUN, SEARCH,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const STORE_NAME: &str = "thesaurus";
const MAX_HTML_BYTES: usize = 4 * 1024 * 1024;
const MAX_CACHED_WORDS: usize = 64;
const MAX_ENTRIES: usize = 24;
const MAX_SCORED_WORDS: usize = 72;

fn display_text(text: &str, max_chars: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SingleWord {
    pub word: String,
    pub strength: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntryData {
    pub as_in: String,
    pub definition: String,
    pub synonyms: Vec<SingleWord>,
    pub antonyms: Vec<SingleWord>,
    pub link: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub pos: String,
    pub data: Vec<EntryData>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status")]
pub enum LookupResult {
    #[serde(rename = "OK")]
    Ok { word: String, entries: Vec<Entry> },
    #[serde(rename = "NOT_FOUND")]
    NotFound { suggestions: Vec<String> },
    #[serde(rename = "ERROR")]
    Error { reason: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct WordListSubview {
    kind: String, // "Synonym" | "Antonym"
    as_in: String,
    definition: String,
    words: Vec<SingleWord>,
}

pub fn build_thesaurus_url(word: &str) -> Result<reqwest::Url, String> {
    let encoded = sdk::encode_component(word.trim());
    let prod = format!("https://www.merriam-webster.com/thesaurus/{encoded}");
    let rel = format!("/thesaurus/{encoded}");
    ui::endpoint_url(&prod, "TEZBAR_THESAURUS_FIXTURE_ORIGIN", &rel)
}

pub fn entry_browser_link(word: &str, id: &str) -> String {
    let encoded = sdk::encode_component(word.trim());
    format!("https://www.merriam-webster.com/thesaurus/{encoded}#{id}")
}

pub fn dictionary_browser_link(word: &str) -> String {
    let encoded = sdk::encode_component(word.trim());
    format!("https://www.merriam-webster.com/dictionary/{encoded}")
}

pub fn is_valid_entry_container_id(id: Option<&str>) -> bool {
    let Some(id) = id else {
        return false;
    };
    let split: Vec<&str> = id.split('-').collect();
    if split.len() != 4 {
        return false;
    }
    split[0] == "thesaurus"
        && split[1] == "entry"
        && split[2].parse::<usize>().is_ok()
        && split[3].parse::<usize>().is_ok()
}

pub fn current_entry_pos(id: &str) -> usize {
    id.split('-')
        .nth(2)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0)
}

pub fn get_strength(class_attr: &str) -> u8 {
    let mut digits = String::new();
    for ch in class_attr.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            break;
        }
    }
    if digits.is_empty() {
        1
    } else {
        digits.parse::<u8>().unwrap_or(1).clamp(1, 4)
    }
}

fn strength_color(strength: u8) -> &'static str {
    match strength {
        1 => "Red",
        2 => "Orange",
        3 => "Yellow",
        _ => "Green",
    }
}

fn extract_scored_words(
    entry_el: &HtmlElement,
    list_class: &str,
    deduplicate: bool,
) -> Vec<SingleWord> {
    let Some(container) = entry_el.first_matching(&|el| el.has_class(list_class)) else {
        return Vec::new();
    };
    let Some(ul) = container.first_matching(&|el| el.tag == "ul") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let items: Vec<&HtmlElement> = if deduplicate {
        ul.find_all(&|el| el.tag == "li")
    } else {
        ul.child_elements()
    };
    for el in items {
        let color_class = el
            .first_matching(&|node| node.class_contains("color-"))
            .and_then(|node| node.attr("class"))
            .unwrap_or("");
        let strength = get_strength(color_class);
        let word = display_text(&el.text(), 80);
        if word.is_empty() {
            continue;
        }
        if deduplicate && !seen.insert(word.clone()) {
            continue;
        }
        out.push(SingleWord { word, strength });
        if out.len() == MAX_SCORED_WORDS {
            break;
        }
    }
    out
}

pub fn handle_spelling_mistake(doc: &HtmlElement, term: &str) -> Option<LookupResult> {
    let elements = doc.find_all(&|el| el.has_class("spelling-suggestions"));
    if elements.is_empty() {
        return None;
    }
    let normalized_term = term.trim().to_lowercase();
    let mut suggestions = Vec::new();
    for el in elements.into_iter().take(32) {
        let text = display_text(&el.text(), 120);
        if !text.is_empty() && text.to_lowercase() != normalized_term {
            suggestions.push(text);
        }
    }
    Some(LookupResult::NotFound { suggestions })
}

pub fn parse_thesaurus_html(word: &str, raw_html: &str) -> LookupResult {
    let doc = html::parse_html(raw_html);
    let container_elements = doc.find_all(&|el| {
        el.attr("id")
            .is_some_and(|id| id.starts_with("thesaurus-entry-"))
    });

    if container_elements.is_empty() {
        if let Some(suggestions) = handle_spelling_mistake(&doc, word) {
            return suggestions;
        }
        return LookupResult::Error {
            reason: "Could not find any entries!".into(),
        };
    }

    let pos_list: Vec<String> = doc
        .find_all(&|el| el.has_class("parts-of-speech"))
        .into_iter()
        .take(MAX_ENTRIES)
        .map(|el| display_text(&el.text(), 100))
        .filter(|s| !s.is_empty())
        .collect();

    let mut visited = HashSet::new();
    let mut placeholder_data: Vec<(usize, EntryData)> = Vec::new();

    for element in container_elements {
        let Some(id) = element.attr("id") else {
            continue;
        };
        if !is_valid_entry_container_id(Some(id)) || !visited.insert(id.to_string()) {
            continue;
        }

        let current_pos = current_entry_pos(id);
        let as_in = element
            .first_matching(&|el| el.has_class("as-in-word"))
            .map(|el| el.text().trim().to_string())
            .unwrap_or_default();

        let definition = element
            .find_siblings_of(&|el| el.has_class("as-in-word"))
            .and_then(|siblings| {
                siblings
                    .into_iter()
                    .map(|sib| {
                        let first = sib.first_content_text().trim().to_string();
                        if !first.is_empty() {
                            first
                        } else {
                            sib.text().trim().to_string()
                        }
                    })
                    .find(|s| !s.is_empty())
            })
            .unwrap_or_default();

        let synonyms = extract_scored_words(element, "sim-list-scored", false);
        let antonyms = extract_scored_words(element, "opp-list-scored", true);

        placeholder_data.push((
            current_pos,
            EntryData {
                as_in: display_text(&as_in, 160),
                definition: display_text(&definition, 512),
                synonyms,
                antonyms,
                link: entry_browser_link(word, id),
            },
        ));
        if placeholder_data.len() == MAX_ENTRIES {
            break;
        }
    }

    if placeholder_data.is_empty() {
        if let Some(suggestions) = handle_spelling_mistake(&doc, word) {
            return suggestions;
        }
        return LookupResult::Error {
            reason: "Could not find any entries!".into(),
        };
    }

    let mut entries = Vec::new();
    for (idx, pos_name) in pos_list.into_iter().enumerate() {
        let target_pos = idx + 1;
        let data: Vec<EntryData> = placeholder_data
            .iter()
            .filter(|(pos, _)| *pos == target_pos)
            .map(|(_, d)| d.clone())
            .collect();
        entries.push(Entry {
            pos: pos_name,
            data,
        });
    }

    LookupResult::Ok {
        word: word.trim().to_string(),
        entries,
    }
}

async fn fetch_thesaurus(client: &Client, word: &str) -> LookupResult {
    let trimmed = word.trim();
    if trimmed.is_empty() {
        return LookupResult::Error {
            reason: "Invalid query".into(),
        };
    }
    let url = match build_thesaurus_url(trimmed) {
        Ok(url) => url,
        Err(reason) => return LookupResult::Error { reason },
    };
    let response = match client.get(url).send().await {
        Ok(resp) => resp,
        Err(_) => {
            return LookupResult::Error {
                reason: "Could not reach Merriam-Webster Thesaurus".into(),
            }
        }
    };

    let status = response.status();
    let bytes = match ui::read_bounded(response, MAX_HTML_BYTES, "Merriam-Webster").await {
        Ok(bytes) => bytes,
        Err(reason) => return LookupResult::Error { reason },
    };
    let html = String::from_utf8_lossy(&bytes);

    if status.is_success() {
        return parse_thesaurus_html(trimmed, &html);
    }

    let doc = html::parse_html(&html);
    if let Some(suggestions) = handle_spelling_mistake(&doc, trimmed) {
        return suggestions;
    }

    LookupResult::Error {
        reason: format!("Merriam-Webster returned HTTP {}", status.as_u16()),
    }
}

fn load_cached_result(store: &Value, word: &str) -> Option<LookupResult> {
    store
        .get("words")
        .and_then(|m| m.get(word))
        .and_then(|v| serde_json::from_value::<LookupResult>(v.clone()).ok())
}

async fn save_cached_result(
    ctx: &ExtensionContext,
    word: String,
    result: LookupResult,
) -> CoreResult {
    sdk::update_store(ctx, STORE_NAME, move |store| {
        let mut words = store
            .get("words")
            .and_then(|v| serde_json::from_value::<BTreeMap<String, LookupResult>>(v.clone()).ok())
            .unwrap_or_default();
        let mut order: Vec<String> = store
            .get("cacheOrder")
            .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
            .unwrap_or_default();

        order.retain(|item| item != &word);
        order.push(word.clone());
        words.insert(word, result);

        while order.len() > MAX_CACHED_WORDS {
            let evicted = order.remove(0);
            words.remove(&evicted);
        }

        store["cacheOrder"] = json!(order);
        store["words"] = json!(words);
        Ok(())
    })
    .await
}

async fn run_lookup(
    ctx: &ExtensionContext,
    client: &Client,
    state: &mut Value,
    bypass_cache: bool,
) -> Result<(), String> {
    let word = ui::text(state, "query").trim().to_string();
    if word.is_empty() {
        state["results"] = Value::Null;
        return Ok(());
    }
    if !bypass_cache {
        let store = sdk::read_store(ctx, STORE_NAME).await?;
        if let Some(cached) = load_cached_result(&store, &word) {
            state["results"] = json!(cached);
            return Ok(());
        }
    }
    let result = fetch_thesaurus(client, &word).await;
    state["results"] = json!(result);
    if !matches!(result, LookupResult::Error { .. }) {
        save_cached_result(ctx, word, result).await?;
    }
    Ok(())
}

pub async fn handle(
    ctx: &ExtensionContext,
    client: &Client,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if !matches!(command, "thesaurus" | "thesaurus-search-selected") {
        return Err("Unknown command".into());
    }

    let mut effects = Vec::new();
    match operation {
        RUN => {
            if command == "thesaurus-search-selected" {
                if open_selected_lookup(ctx).await.is_ok() {
                    return Ok(sdk::unchanged());
                }
                state["selectionNotice"] =
                    json!("Could not read the previous application's selection.");
            } else {
                let launch = &payload["launchContext"];
                let query: String = ui::text(launch, "searchText")
                    .trim()
                    .chars()
                    .take(256)
                    .collect();
                state["query"] = json!(query);
                let notice = match ui::text(launch, "selectionStatus") {
                    "empty" => "No text selected. Select a word to look up.",
                    "failed" => "Could not read the previous application's selection.",
                    _ => "",
                };
                if !notice.is_empty() {
                    state["selectionNotice"] = json!(notice);
                    effects.push(ui::hud(notice, None));
                }
            }
            run_lookup(ctx, client, state, false).await?;
        }
        SEARCH => {
            if !state["subview"].is_object() {
                state["selectionNotice"] = Value::Null;
                run_lookup(ctx, client, state, false).await?;
            }
        }
        REFRESH => {
            if !state["subview"].is_object() {
                run_lookup(ctx, client, state, true).await?;
            }
        }
        ACTION => {
            let verb = ui::text(route, "verb");
            match verb {
                "view-words" => {
                    let kind = route["value"]["kind"]
                        .as_str()
                        .ok_or("Missing word list kind")?;
                    let pos_idx = route["value"]["posIdx"]
                        .as_u64()
                        .ok_or("Missing entry position")?
                        as usize;
                    let entry_idx = route["value"]["entryIdx"]
                        .as_u64()
                        .ok_or("Missing entry index")? as usize;
                    let LookupResult::Ok { entries, .. } =
                        serde_json::from_value::<LookupResult>(state["results"].clone())
                            .map_err(|_| "Thesaurus results are no longer available")?
                    else {
                        return Err("Thesaurus results are no longer available".into());
                    };
                    let entry = entries
                        .get(pos_idx)
                        .and_then(|e| e.data.get(entry_idx))
                        .ok_or("Selected thesaurus entry is no longer available")?;
                    let words = if kind == "Antonym" {
                        entry.antonyms.clone()
                    } else {
                        entry.synonyms.clone()
                    };
                    state["subview"] = json!(WordListSubview {
                        kind: kind.to_string(),
                        as_in: entry.as_in.clone(),
                        definition: entry.definition.clone(),
                        words,
                    });
                    state["wordFilter"] = json!("");
                }
                "back" => {
                    state["subview"] = Value::Null;
                    state["wordFilter"] = Value::Null;
                }
                "copy-word" => {
                    let word = route["value"]
                        .as_str()
                        .ok_or("Missing word to copy")?
                        .to_string();
                    ui::copy_text(ctx, &word).await?;
                    effects.push(ui::toast("success", "Copied to Clipboard", Some(&word)));
                }
                "open-url" => {
                    let url = route["value"].as_str().ok_or("Missing URL")?;
                    if !url.starts_with("https://www.merriam-webster.com/") {
                        return Err("Invalid Merriam-Webster URL".into());
                    }
                    ui::open_url(ctx, url).await?;
                    let mut reply = sdk::unchanged();
                    if !effects.is_empty() {
                        reply["effects"] = Value::Array(effects);
                    }
                    return Ok(reply);
                }
                "search-word" => {
                    let word = route["value"]
                        .as_str()
                        .ok_or("Missing search word")?
                        .trim()
                        .to_string();
                    state["subview"] = Value::Null;
                    state["wordFilter"] = Value::Null;
                    state["selectionNotice"] = Value::Null;
                    state["query"] = json!(word);
                    run_lookup(ctx, client, state, false).await?;
                }
                _ => return Err("Unknown action".into()),
            }
        }
        _ => {}
    }

    if state["subview"].is_object() {
        return render_word_list(state, effects);
    }
    render_lookup(state, effects)
}

async fn open_selected_lookup(ctx: &ExtensionContext) -> Result<(), String> {
    ui::checked(
        ctx.host("host.window.visibility", json!({"visible":false}))
            .await?,
        "Could not focus the previous application",
    )?;
    let (query, status) = match ui::read_selection(ctx).await {
        Ok(Some(text)) => (text.chars().take(256).collect::<String>(), ""),
        Ok(None) => (String::new(), "empty"),
        Err(_) => (String::new(), "failed"),
    };
    let launched = ctx
        .host(
            "host.window.launchCommand",
            json!({
                "commandName":"thesaurus",
                "launchContext":{"searchText":query,"selectionStatus":status}
            }),
        )
        .await;
    let launched = launched.and_then(|reply| ui::checked(reply, "Could not reopen Thesaurus"));
    if launched.is_err() {
        let _ = ctx
            .host("host.window.visibility", json!({"visible":true}))
            .await;
    }
    launched.map(|_| ())
}

fn render_word_list(state: &mut Value, effects: Vec<Value>) -> CoreResult {
    let subview: WordListSubview = serde_json::from_value(state["subview"].clone())
        .map_err(|_| "Invalid word list subview state")?;
    let filter = ui::text(state, "wordFilter").trim().to_lowercase();
    let copy_title = format!("Copy {}", subview.kind);
    let mods = ui::shortcut_mods();

    let mut view = ui::View::default();
    let back_id = view.set_back("Back", "back", Value::Null);

    let mut items = Vec::new();
    for (idx, word) in subview.words.iter().enumerate() {
        if !filter.is_empty() && !word.word.to_lowercase().contains(&filter) {
            continue;
        }
        let copy_id = view.action_full(
            &copy_title,
            "Action.CopyToClipboard",
            None,
            None,
            None,
            "copy-word",
            json!(word.word),
        );
        let search_id = view.action_full(
            "Search for Word",
            "Action",
            None,
            None,
            None,
            "search-word",
            json!(word.word),
        );
        let def_url = dictionary_browser_link(&word.word);
        let open_id = view.action_full(
            "View Definition",
            "Action.OpenInBrowser",
            None,
            None,
            Some((mods, "o")),
            "open-url",
            json!(def_url),
        );
        items.push(ui::node(
            "List.Item",
            json!({
                "id": format!("word-{idx}"),
                "title": word.word,
                "actionIds": [copy_id, search_id, open_id, back_id]
            }),
            vec![],
        ));
    }

    let section_title = if subview.as_in.is_empty() {
        format!("{}s", subview.kind)
    } else {
        subview.as_in.clone()
    };
    let children = if items.is_empty() {
        vec![ui::node(
            "List.EmptyView",
            json!({
                "title": format!("No {}s found", subview.kind.to_lowercase()),
                "description": "Try clearing the filter or press Escape to go back."
            }),
            vec![],
        )]
    } else {
        vec![ui::node(
            "List.Section",
            json!({
                "title": section_title,
                "subtitle": subview.definition
            }),
            items,
        )]
    };

    Ok(view.finish_with_effects(
        state,
        &format!("{}s", subview.kind),
        "List",
        json!({
            "searchBarPlaceholder": format!("Filter {}s...", subview.kind.to_lowercase()),
            "filtering": true,
            "isLoading": false
        }),
        children,
        effects,
    ))
}

fn render_lookup(state: &mut Value, effects: Vec<Value>) -> CoreResult {
    let mut view = ui::View::default();
    let mods = ui::shortcut_mods();

    let results = if state["results"].is_object() {
        serde_json::from_value::<LookupResult>(state["results"].clone()).ok()
    } else {
        None
    };

    let (is_showing_detail, children) = match results {
        None => {
            let notice = state["selectionNotice"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Type to begin searching!");
            (
                false,
                vec![ui::node("List.EmptyView", json!({"title": notice}), vec![])],
            )
        }
        Some(LookupResult::Error { reason }) => {
            let desc = if reason.is_empty() {
                "Something went wrong!".to_string()
            } else {
                reason
            };
            (
                false,
                vec![ui::node(
                    "List.EmptyView",
                    json!({
                        "title": "Uh oh, an error occurred!",
                        "description": desc,
                        "icon": "ExclamationMark"
                    }),
                    vec![],
                )],
            )
        }
        Some(LookupResult::NotFound { suggestions }) => {
            if suggestions.is_empty() {
                (
                    false,
                    vec![ui::node(
                        "List.EmptyView",
                        json!({
                            "title": "No suggestions found",
                            "description": "Try another word."
                        }),
                        vec![],
                    )],
                )
            } else {
                let items: Vec<Value> = suggestions
                    .into_iter()
                    .enumerate()
                    .map(|(idx, suggestion)| {
                        let action_id = view.action_full(
                            "Search for Word",
                            "Action",
                            None,
                            None,
                            None,
                            "search-word",
                            json!(suggestion),
                        );
                        ui::node(
                            "List.Item",
                            json!({
                                "id": format!("suggestion-{idx}"),
                                "title": suggestion,
                                "actionIds": [action_id]
                            }),
                            vec![],
                        )
                    })
                    .collect();
                (
                    false,
                    vec![ui::node(
                        "List.Section",
                        json!({"title": "Did you mean?"}),
                        items,
                    )],
                )
            }
        }
        Some(LookupResult::Ok { entries, .. }) => {
            let mut sections = Vec::new();
            for (pos_idx, entry) in entries.into_iter().enumerate() {
                let mut items = Vec::new();
                for (entry_idx, value) in entry.data.into_iter().enumerate() {
                    let mut action_ids = Vec::new();
                    if !value.synonyms.is_empty() {
                        action_ids.push(view.action_full(
                            "View Synonyms as List",
                            "Action.Push",
                            None,
                            None,
                            None,
                            "view-words",
                            json!({"kind": "Synonym", "posIdx": pos_idx, "entryIdx": entry_idx}),
                        ));
                    }
                    if !value.antonyms.is_empty() {
                        action_ids.push(view.action_full(
                            "View Antonyms as List",
                            "Action.Push",
                            None,
                            None,
                            None,
                            "view-words",
                            json!({"kind": "Antonym", "posIdx": pos_idx, "entryIdx": entry_idx}),
                        ));
                    }
                    if !value.link.is_empty() {
                        action_ids.push(view.action_full(
                            "Open in Browser",
                            "Action.OpenInBrowser",
                            None,
                            None,
                            Some((mods, "o")),
                            "open-url",
                            json!(value.link),
                        ));
                    }

                    let mut meta_children = vec![
                        ui::node(
                            "List.Item.Detail.Metadata.Label",
                            json!({"title": "Description", "text": value.as_in}),
                            vec![],
                        ),
                        ui::node(
                            "List.Item.Detail.Metadata.Label",
                            json!({"title": "Definition", "text": value.definition}),
                            vec![],
                        ),
                    ];
                    if !value.link.is_empty() {
                        meta_children.push(ui::node(
                            "List.Item.Detail.Metadata.Link",
                            json!({
                                "title": "Link",
                                "target": value.link,
                                "text": "Go to Merriam Webster"
                            }),
                            vec![],
                        ));
                    }
                    meta_children.push(ui::node(
                        "List.Item.Detail.Metadata.Separator",
                        json!({}),
                        vec![],
                    ));
                    if !value.synonyms.is_empty() {
                        meta_children.push(ui::node(
                            "List.Item.Detail.Metadata.Label",
                            json!({"title": "Synonyms:"}),
                            vec![],
                        ));
                        let syn_tags: Vec<Value> = value
                            .synonyms
                            .iter()
                            .map(|syn| {
                                ui::node(
                                    "List.Item.Detail.Metadata.TagList.Item",
                                    json!({
                                        "text": syn.word,
                                        "color": strength_color(syn.strength)
                                    }),
                                    vec![],
                                )
                            })
                            .collect();
                        meta_children.push(ui::node(
                            "List.Item.Detail.Metadata.TagList",
                            json!({"title": ""}),
                            syn_tags,
                        ));
                    }
                    if !value.antonyms.is_empty() {
                        meta_children.push(ui::node(
                            "List.Item.Detail.Metadata.Label",
                            json!({"title": "Antonyms:"}),
                            vec![],
                        ));
                        let ant_tags: Vec<Value> = value
                            .antonyms
                            .iter()
                            .map(|ant| {
                                ui::node(
                                    "List.Item.Detail.Metadata.TagList.Item",
                                    json!({
                                        "text": ant.word,
                                        "color": strength_color(ant.strength)
                                    }),
                                    vec![],
                                )
                            })
                            .collect();
                        meta_children.push(ui::node(
                            "List.Item.Detail.Metadata.TagList",
                            json!({"title": ""}),
                            ant_tags,
                        ));
                    }

                    let metadata = ui::node("List.Item.Detail.Metadata", json!({}), meta_children);
                    let detail =
                        ui::node_with_metadata("List.Item.Detail", json!({}), vec![], metadata);

                    let total_words = value.synonyms.len() + value.antonyms.len();
                    let title = if value.as_in.is_empty() {
                        if value.definition.is_empty() {
                            "Entry".to_string()
                        } else {
                            value.definition.clone()
                        }
                    } else {
                        value.as_in.clone()
                    };

                    items.push(ui::node(
                        "List.Item",
                        json!({
                            "id": format!("{pos_idx}-{entry_idx}"),
                            "title": title,
                            "accessories": [{"tag": {"value": total_words.to_string()}}],
                            "actionIds": action_ids
                        }),
                        vec![detail],
                    ));
                }
                sections.push(ui::node("List.Section", json!({"title": entry.pos}), items));
            }
            (true, sections)
        }
    };

    Ok(view.finish_with_effects(
        state,
        "Thesaurus",
        "List",
        json!({
            "isShowingDetail": is_showing_detail,
            "isLoading": false,
            "filtering": false,
            "__hasServerSearch": true,
            "searchBarPlaceholder": "Search for synonyms and antonyms..."
        }),
        children,
        effects,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_entry_container_ids_and_strengths() {
        assert!(is_valid_entry_container_id(Some("thesaurus-entry-1-1")));
        assert!(is_valid_entry_container_id(Some("thesaurus-entry-2-3")));
        assert!(!is_valid_entry_container_id(Some(
            "thesaurus-entry-1-about"
        )));
        assert!(!is_valid_entry_container_id(Some("thesaurus-entry-1")));
        assert!(!is_valid_entry_container_id(None));

        assert_eq!(current_entry_pos("thesaurus-entry-2-3"), 2);
        assert_eq!(get_strength("thes-color color-4"), 4);
        assert_eq!(get_strength("thes-color color-2"), 2);
        assert_eq!(get_strength("no-number"), 1);
    }

    #[test]
    fn parses_merriam_webster_entries_and_deduplicates_antonyms() {
        let html = r#"
        <html><body>
          <div class="parts-of-speech">adjective</div>
          <div class="parts-of-speech">noun</div>
          <div id="thesaurus-entry-1-about">ignored</div>
          <div id="thesaurus-entry-1-1">
            <div class="sense">
              <span class="as-in-word">as in cheerful</span>
              <span class="dt">full of joy &amp; gladness</span>
            </div>
            <div class="sim-list-scored">
              <ul>
                <li><a href="/thesaurus/joyful"><span class="color-4">joyful</span></a></li>
                <li><a href="/thesaurus/glad"><span class="color-3">glad</span></a></li>
              </ul>
            </div>
            <div class="opp-list-scored">
              <ul>
                <li><span class="color-4">sad</span></li>
                <li><span class="color-2">gloomy</span></li>
                <li><span class="color-4">sad</span></li>
              </ul>
            </div>
          </div>
          <div id="thesaurus-entry-2-1">
            <div class="sense">
              <span class="as-in-word">as in delight</span>
              <span class="dt">a state of well-being</span>
            </div>
            <div class="sim-list-scored">
              <ul>
                <li><span class="color-4">bliss</span></li>
              </ul>
            </div>
          </div>
        </body></html>
        "#;

        let res = parse_thesaurus_html("happy", html);
        let LookupResult::Ok { word, entries } = res else {
            panic!("expected OK result, got {res:?}");
        };
        assert_eq!(word, "happy");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].pos, "adjective");
        assert_eq!(entries[0].data[0].as_in, "as in cheerful");
        assert_eq!(entries[0].data[0].definition, "full of joy & gladness");
        assert_eq!(entries[0].data[0].synonyms.len(), 2);
        assert_eq!(entries[0].data[0].synonyms[0].word, "joyful");
        assert_eq!(entries[0].data[0].synonyms[0].strength, 4);
        assert_eq!(entries[0].data[0].antonyms.len(), 2);
        assert_eq!(entries[0].data[0].antonyms[0].word, "sad");
        assert_eq!(entries[0].data[0].antonyms[1].word, "gloomy");
        assert_eq!(
            entries[0].data[0].link,
            "https://www.merriam-webster.com/thesaurus/happy#thesaurus-entry-1-1"
        );
        assert_eq!(entries[1].pos, "noun");
        assert_eq!(entries[1].data[0].synonyms[0].word, "bliss");
    }

    #[test]
    fn parses_spelling_suggestions_excluding_input_term() {
        let html = r#"
        <html><body>
          <div class="spelling-suggestions">happpy</div>
          <div class="spelling-suggestions">happy</div>
          <div class="spelling-suggestions">happily</div>
        </body></html>
        "#;
        let doc = html::parse_html(html);
        let res = handle_spelling_mistake(&doc, "Happpy").expect("suggestions");
        assert_eq!(
            res,
            LookupResult::NotFound {
                suggestions: vec!["happy".into(), "happily".into()]
            }
        );
    }
}
