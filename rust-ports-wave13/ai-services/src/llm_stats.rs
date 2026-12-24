//! LLM Stats: arena leaderboards, benchmark rankings and the model list of llm-stats.com,
//! from the site's public API. No key is needed.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const API: &str = "https://api.zeroeval.com";
const SITE: &str = "https://llm-stats.com";
const FRESH: Duration = Duration::from_secs(600);
const ARENA_PAGE: usize = 50;
const MODEL_PAGE: usize = 100;
const BENCHMARK_PAGE: usize = 20;

/// Section, its part of the web address, and the arenas in it.
type Section = (&'static str, &'static str, &'static [(&'static str, &'static str)]);
const ARENAS: &[Section] = &[
    ("Chat", "llm-arena", &[("chat-arena", "Chat")]),
    ("Code", "coding-arena", &[
        ("text-to-website", "Websites"),
        ("threejs", "3D Scenes (Three.js)"),
        ("text-to-game", "Games"),
        ("p5-animation", "Animations (p5.js)"),
        ("text-to-svg", "SVG Drawings"),
        ("dataviz", "Data Visualization"),
        ("tonejs", "Music Code (Tone.js)"),
    ]),
    ("Images", "image-arena", &[("text-to-image", "Text to Image"), ("image-to-image", "Image Editing")]),
    ("Video", "video-arena", &[
        ("text-to-video", "Text to Video"),
        ("image-to-video", "Image to Video"),
        ("video-editing", "Video Editing"),
    ]),
    ("Audio", "audio-arena", &[("text-to-speech", "Text to Speech"), ("music", "Music")]),
    ("Trading", "trading-arena", &[(STOCKS, "Stock Trading")]),
];
const STOCKS: &str = "stock-arena";
/// The chat arena is empty at the moment, so a first start shows one with results.
const FIRST_ARENA: &str = "text-to-website";

const SORTS: &[(&str, &[(&str, &str)])] = &[
    ("Performance", &[("params", "Parameters"), ("context-window", "Context Window"), ("throughput", "Throughput")]),
    ("Price", &[("input-price", "Input Price"), ("output-price", "Output Price")]),
];

/// Shared by all sessions of this process; the model list alone is half a megabyte.
async fn cached(path: &str, fresh: bool) -> Result<Arc<Value>, String> {
    type Cache = HashMap<String, (Instant, Arc<Value>)>;
    static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
    let lock = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if !fresh {
        let hit = lock().as_ref().and_then(|c| c.get(path)).filter(|(at, _)| at.elapsed() < FRESH).map(|(_, v)| v.clone());
        if let Some(value) = hit {
            return Ok(value);
        }
    }
    let value = Arc::new(web::Request::get(format!("{API}{path}")).limit(16 * 1024 * 1024).timeout(20).json().await?);
    let mut guard = lock();
    let cache = guard.get_or_insert_with(HashMap::new);
    cache.retain(|_, (at, _)| at.elapsed() < FRESH);
    cache.insert(path.to_owned(), (Instant::now(), value.clone()));
    Ok(value)
}

async fn all_models(fresh: bool) -> Result<Arc<Value>, String> {
    let models = cached("/leaderboard/models/full?justCanonicals=true&include_benchmarks=false", fresh).await?;
    if models.is_array() { Ok(models) } else { Err("LLM Stats sent an answer Tezbar could not read".into()) }
}

/// A number, also when the API sends it as text.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n| n.is_finite())
}

fn first_number(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| number(&value[*k]))
}

fn trimmed(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

fn compact(value: f64) -> String {
    for (size, unit) in [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if value.abs() >= size {
            return format!("{}{unit}", trimmed(value / size, 1));
        }
    }
    trimmed(value, 1)
}

fn money(value: f64) -> String {
    format!("${}", trimmed(value, if value.abs() < 0.1 { 4 } else { 2 }))
}

fn percent(value: f64, max: Option<f64>) -> String {
    if max == Some(1.0) { format!("{}%", trimmed(value * 100.0, 1)) } else { trimmed(value, 1) }
}

fn sort_value(model: &Value, sort: &str) -> Option<f64> {
    match sort {
        "context-window" => number(&model["context"]),
        "throughput" => number(&model["throughput"]),
        "input-price" => first_number(model, &["input_price", "price_per_input_token"]),
        "output-price" => first_number(model, &["output_price", "price_per_output_token"]),
        _ => number(&model["params"]),
    }
}

fn sort_label(value: Option<f64>, sort: &str) -> String {
    let Some(value) = value else {
        return String::new();
    };
    match sort {
        "context-window" => format!("{} tokens", compact(value)),
        "throughput" => format!("{} tokens/s", trimmed(value, 1)),
        "input-price" | "output-price" => format!("{} / 1M", money(value)),
        _ => format!("{} parameters", compact(value)),
    }
}

/// Largest first; models without the value come last, in the order the site lists them.
fn sorted<'a>(models: &'a [Value], sort: &str, search: &str) -> Vec<&'a Value> {
    let words: Vec<String> = search.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let mut found: Vec<&Value> = models
        .iter()
        .filter(|m| {
            let text = format!("{} {} {}", ui::text(m, "name"), ui::text(m, "organization"), ui::text(m, "model_id")).to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        })
        .collect();
    found.sort_by(|a, b| {
        let key = |m: &Value| sort_value(m, sort).unwrap_or(f64::NEG_INFINITY);
        key(b).total_cmp(&key(a))
    });
    found
}

fn encoded(id: &str) -> String {
    sdk::encode_component(id)
}

fn arena_link(id: &str) -> String {
    match ARENAS.iter().find(|(_, _, list)| list.iter().any(|(a, _)| *a == id)) {
        Some((_, slug, _)) if id == STOCKS => format!("{SITE}/arenas/{slug}"),
        Some((_, slug, _)) => format!("{SITE}/arenas/{slug}/{id}"),
        None => format!("{SITE}/arenas"),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let stored = sdk::read_store(ctx, "choices").await.unwrap_or_default();
            *state = json!({"command": command, "screen": "list", "search": "", "pages": 1});
            state["choice"] = json!(choice(command, ui::text(&stored, command)));
            screen(state, false).await
        }
        "extension:search-text-changed" => {
            let place = if state["screen"] == "compare" { "find" } else { "search" };
            state[place] = json!(ui::clean_line(ui::text(payload, "searchText"), 500));
            state["pages"] = json!(1);
            screen(state, false).await
        }
        "extension:load-more" => {
            if command == "llm-arenas" && state["screen"] == "list" {
                return more_arena_rows(state).await;
            }
            state["pages"] = json!(pages(state) + 1);
            screen(state, false).await
        }
        "extension:invoke-action" => act(ctx, command, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

/// The remembered dropdown value if it is still known, else the first one.
fn choice(command: &str, stored: &str) -> String {
    let known = match command {
        "llm-arenas" => ARENAS.iter().any(|(_, _, list)| list.iter().any(|(id, _)| *id == stored)),
        "llm-models" => SORTS.iter().any(|(_, list)| list.iter().any(|(id, _)| *id == stored)),
        // Categories come from the site.
        _ => !stored.is_empty(),
    };
    let first = match command {
        "llm-arenas" => FIRST_ARENA,
        "llm-models" => "params",
        _ => "general",
    };
    if known { stored } else { first }.to_string()
}

fn pages(state: &Value) -> usize {
    state["pages"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(1)
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    match verb.as_str() {
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "refresh" => {
            state["rows"] = Value::Null;
            return screen(state, true).await;
        }
        "pick" => {
            let value = ui::clean_line(kit::field(payload, "value"), 100);
            if value.is_empty() || value == ui::text(state, "choice") {
                return Ok(sdk::unchanged());
            }
            state["choice"] = json!(value);
            state["rows"] = Value::Null;
            state["pages"] = json!(1);
            let name = command.to_owned();
            // Only a convenience: the list works without it.
            let _ = sdk::update_store(ctx, "choices", move |store| {
                store[name] = json!(value);
                Ok(())
            })
            .await;
        }
        "details" => {
            state["screen"] = json!("details");
            state["model"] = data;
        }
        "compare" => {
            state["back"] = state["screen"].clone();
            state["screen"] = json!("compare");
            state["model"] = data;
            state["find"] = json!("");
            state["pages"] = json!(1);
        }
        "back" => {
            let to_details = state["screen"] == "compare" && state["back"] == "details";
            state["screen"] = json!(if to_details { "details" } else { "list" });
        }
        _ => {}
    }
    screen(state, false).await
}

async fn screen(state: &mut Value, fresh: bool) -> CoreResult {
    Ok(match (ui::text(state, "screen"), ui::text(state, "command")) {
        ("details", _) => details(state, fresh).await,
        ("compare", _) => compare(state, fresh).await,
        (_, "llm-arenas") => arena(state).await,
        (_, "llm-benchmarks") => benchmarks(state, fresh).await,
        _ => models(state, fresh).await,
    })
}

/// The actions every model has, in one order everywhere.
fn model_actions(view: &mut View, id: &str, name: &str, more: Vec<String>) -> Vec<String> {
    let model = json!({"id": id, "name": name});
    let mut actions = vec![];
    if !id.is_empty() {
        actions.push(view.act("Show Details", "details", model.clone()));
        actions.push(view.act("Open on LLM Stats", "open", format!("{SITE}/models/{}", encoded(id))));
        actions.push(view.act("Open Playground", "open", format!("{SITE}/playground?m1={}", encoded(id))));
        actions.push(view.act("Compare With…", "compare", model));
    }
    actions.extend(more);
    actions.push(view.act("Refresh", "refresh", Value::Null));
    actions
}

/// A list, or the reason why there is none. The dropdown stays, so another choice can help.
struct Page<'a> {
    title: &'a str,
    search: &'a str,
    accessory: Value,
    own_search: bool,
    more: bool,
}

fn finish(mut view: View, state: &mut Value, page: Page, rows: Result<Vec<Value>, String>, empty: &str) -> Value {
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let rows = match rows {
        Ok(rows) if rows.is_empty() => vec![ui::empty("List.EmptyView", empty, "", std::slice::from_ref(&refresh))],
        Ok(rows) => rows,
        Err(reason) => vec![ui::empty("List.EmptyView", "Could not load LLM Stats", &reason, std::slice::from_ref(&refresh))],
    };
    let mut props = json!({
        "navigationTitle": page.title,
        "searchBarPlaceholder": page.search,
        "actionIds": [refresh],
        "pagination": {"hasMore": page.more, "pageSize": MODEL_PAGE},
    });
    if !page.accessory.is_null() {
        props["searchBarAccessory"] = page.accessory;
    }
    if page.own_search {
        props["__hasServerSearch"] = json!(true);
        props["filtering"] = json!(false);
    }
    if state["screen"] != "list" {
        props["backActionId"] = json!(view.hook("back", Value::Null));
    }
    kit::show(view, state, page.title, ui::node("List", props, rows))
}

async fn arena_rows(id: &str, offset: usize) -> Result<Vec<Value>, String> {
    let url = if id == STOCKS {
        format!("{API}/stock-arena/leaderboard?limit={ARENA_PAGE}&offset={offset}")
    } else {
        format!("{API}/magia/arenas/{id}/leaderboard?limit={ARENA_PAGE}&offset={offset}")
    };
    let reply = web::Request::get(url).json().await?;
    let rows = reply["leaderboard"].as_array().ok_or("LLM Stats sent an answer Tezbar could not read")?;
    Ok(rows.iter().take(ARENA_PAGE).map(|r| arena_row(r, id == STOCKS)).collect())
}

/// Only what the list shows, because the state is copied for every action.
fn arena_row(row: &Value, stocks: bool) -> Value {
    let name = [&row["model_name"], &row["name"], &row["variant_id"]].into_iter().find_map(|v| v.as_str()).unwrap_or("Unknown model");
    let score = if stocks {
        number(&row["percent_gain"]).map(|n| format!("{}{}%", if n > 0.0 { "+" } else { "" }, trimmed(n, 2)))
    } else {
        number(&row["conservative_rating"]).map(|n| trimmed(n, 1))
    };
    let wins = number(&row["win_rate"]).filter(|_| !stocks).map(|n| format!("{}% wins", trimmed(n, 0)));
    let trades = number(&row["total_trades"]).filter(|_| stocks).map(|n| format!("{} trades", trimmed(n, 0)));
    json!({
        "id": ui::text(row, "model_id"),
        "name": ui::clean_line(name, 200),
        "by": ui::clean_line(ui::text(row, "organization"), 100),
        "score": score,
        "note": wins.or(trades),
    })
}

async fn arena(state: &mut Value) -> Value {
    let id = ui::text(state, "choice").to_owned();
    let mut problem = None;
    if !state["rows"].is_array() {
        match arena_rows(&id, 0).await {
            Ok(rows) => {
                state["more"] = json!(rows.len() == ARENA_PAGE);
                state["rows"] = json!(rows);
            }
            Err(reason) => problem = Some(reason),
        }
    }
    let mut view = View::default();
    let list = state["rows"].clone();
    let link = view.act("Open This Arena", "open", arena_link(&id));
    let rows = kit::list(&list)
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let (model, name) = (ui::text(row, "id"), ui::text(row, "name"));
            let actions = model_actions(&mut view, model, name, vec![link.clone()]);
            let mut item = ui::list_item(&format!("rank-{}", i + 1), &format!("{}. {name}", i + 1), ui::text(row, "by"), None, actions);
            let accessories: Vec<Value> = ["note", "score"].iter().filter_map(|k| row[*k].as_str()).map(|t| json!({"text": t})).collect();
            item["props"]["accessories"] = json!(accessories);
            item
        })
        .collect();
    let groups: Vec<_> = ARENAS
        .iter()
        .map(|(title, _, list)| (*title, list.iter().map(|(id, name)| ((*id).to_owned(), (*name).to_owned())).collect()))
        .collect();
    let accessory = kit::dropdown(&mut view, "Arena", &id, "pick", &groups);
    let page = Page { title: "LLM Leaderboards", search: "Search models", accessory, own_search: false, more: state["more"] == true && problem.is_none() };
    finish(view, state, page, problem.map_or(Ok(rows), Err), "This arena has no results yet")
}

async fn more_arena_rows(state: &mut Value) -> CoreResult {
    let have = kit::list(&state["rows"]).len();
    if state["more"] != true || have >= 10 * ARENA_PAGE {
        return Ok(sdk::unchanged());
    }
    match arena_rows(ui::text(state, "choice"), have).await {
        Ok(rows) => {
            state["more"] = json!(rows.len() == ARENA_PAGE && have + rows.len() < 10 * ARENA_PAGE);
            if let Some(all) = state["rows"].as_array_mut() {
                all.extend(rows);
            }
            Ok(arena(state).await)
        }
        Err(reason) => Ok(kit::with_notice(arena(state).await, &reason, false)),
    }
}

async fn benchmarks(state: &mut Value, fresh: bool) -> Value {
    let id = ui::text(state, "choice").to_owned();
    let path = format!("/leaderboard/categories/{}/benchmarks?top_n=5", encoded(&id));
    let (categories, data) = tokio::join!(cached("/leaderboard/categories", fresh), cached(&path, fresh));
    let search = ui::text(state, "search").to_lowercase();
    let mut view = View::default();
    let mut more = false;
    let rows = data.map(|data| {
        // A benchmark matches by its own name, or shows only the models that match.
        let mut found = vec![];
        for benchmark in kit::list(&data["benchmarks"]) {
            let whole = search.is_empty() || ui::text(benchmark, "name").to_lowercase().contains(&search);
            let hits: Vec<&Value> = kit::list(&benchmark["top_models"])
                .iter()
                .take(5)
                .filter(|m| whole || ui::text(m, "model_name").to_lowercase().contains(&search))
                .collect();
            if !hits.is_empty() {
                found.push((benchmark, hits));
            }
        }
        let limit = pages(state) * BENCHMARK_PAGE;
        more = found.len() > limit;
        found.into_iter().take(limit).map(|(b, hits)| benchmark_section(&mut view, b, &hits)).collect()
    });
    let mut options: Vec<(String, String)> = categories
        .as_deref()
        .map(kit::list)
        .unwrap_or_default()
        .iter()
        .map(|c| (ui::text(c, "category_id").to_owned(), ui::clean_line(ui::text(c, "name"), 100)))
        .filter(|(id, _)| !id.is_empty())
        .collect();
    if !options.iter().any(|(known, _)| *known == id) {
        options.insert(0, (id.clone(), id.clone()));
    }
    let accessory = kit::dropdown(&mut view, "Category", &id, "pick", &[("Categories", options)]);
    let page = Page { title: "LLM Benchmarks", search: "Search benchmarks and models", accessory, own_search: true, more };
    finish(view, state, page, rows, "No benchmark results found")
}

fn benchmark_section(view: &mut View, benchmark: &Value, hits: &[&Value]) -> Value {
    let (id, name) = (ui::text(benchmark, "benchmark_id"), ui::clean_line(ui::text(benchmark, "name"), 200));
    let link = view.act("Open Benchmark", "open", format!("{SITE}/benchmarks/{}", encoded(id)));
    let rows = hits
        .iter()
        .map(|hit| {
            let (model, title) = (ui::text(hit, "model_id"), ui::clean_line(ui::text(hit, "model_name"), 200));
            let rank = hit["rank"].as_u64().map(|n| format!("{n}. ")).unwrap_or_default();
            let actions = model_actions(view, model, &title, vec![link.clone()]);
            let score = number(&hit["benchmark_score"]).map(|n| percent(n, number(&benchmark["max_score"])));
            ui::list_item(&format!("{id}/{model}"), &format!("{rank}{title}"), ui::text(hit, "organization_name"), score.as_deref(), actions)
        })
        .collect();
    ui::section(&name, rows)
}

async fn models(state: &mut Value, fresh: bool) -> Value {
    let sort = ui::text(state, "choice").to_owned();
    let mut view = View::default();
    let (mut more, limit) = (false, pages(state) * MODEL_PAGE);
    let rows = all_models(fresh).await.map(|all| {
        let found = sorted(kit::list(&all), &sort, ui::text(state, "search"));
        more = found.len() > limit;
        found
            .into_iter()
            .take(limit)
            .map(|m| {
                let (id, name) = (ui::text(m, "model_id"), ui::clean_line(ui::text(m, "name"), 200));
                let actions = model_actions(&mut view, id, &name, vec![]);
                ui::list_item(id, &name, ui::text(m, "organization"), Some(&sort_label(sort_value(m, &sort), &sort)), actions)
            })
            .collect()
    });
    let groups: Vec<_> = SORTS
        .iter()
        .map(|(title, list)| (*title, list.iter().map(|(id, name)| ((*id).to_owned(), (*name).to_owned())).collect()))
        .collect();
    let accessory = kit::dropdown(&mut view, "Sort by", &sort, "pick", &groups);
    let page = Page { title: "LLM Models", search: "Search models", accessory, own_search: true, more };
    finish(view, state, page, rows, "No models found")
}

/// Chooses the second model of a comparison, which opens on the site.
async fn compare(state: &mut Value, fresh: bool) -> Value {
    let (first, name) = (ui::text(&state["model"], "id").to_owned(), ui::text(&state["model"], "name").to_owned());
    let mut view = View::default();
    let (mut more, limit) = (false, pages(state) * MODEL_PAGE);
    let rows = all_models(fresh).await.map(|all| {
        let mut found = sorted(kit::list(&all), "", ui::text(state, "find"));
        found.retain(|m| m["model_id"] != first.as_str());
        found.sort_by_key(|m| ui::text(m, "name").to_lowercase());
        more = found.len() > limit;
        found
            .into_iter()
            .take(limit)
            .map(|m| {
                let id = ui::text(m, "model_id");
                let link = format!("{SITE}/models/compare/{}-vs-{}", encoded(&first), encoded(id));
                let open = view.act("Open Comparison", "open", link);
                ui::list_item(id, &ui::clean_line(ui::text(m, "name"), 200), ui::text(m, "organization"), None, vec![open])
            })
            .collect()
    });
    let title = format!("Compare {name} With…");
    let page = Page { title: &title, search: "Search the second model", accessory: Value::Null, own_search: true, more };
    finish(view, state, page, rows, "No models found")
}

async fn details(state: &mut Value, fresh: bool) -> Value {
    let (id, name) = (ui::text(&state["model"], "id").to_owned(), ui::text(&state["model"], "name").to_owned());
    let mut view = View::default();
    let reply = cached(&format!("/leaderboard/models/{}", encoded(&id)), fresh).await;
    let model = match reply {
        Ok(model) if model.is_object() => model,
        failed => {
            let reason = failed.err().unwrap_or_else(|| "LLM Stats sent an answer Tezbar could not read".into());
            let actions = vec![
                view.act("Refresh", "refresh", Value::Null),
                view.act("Open on LLM Stats", "open", format!("{SITE}/models/{}", encoded(&id))),
            ];
            let back = view.hook("back", Value::Null);
            let markdown = format!("# Could not load {}\n\n{}", ui::escape_markdown(&name), ui::escape_markdown(&reason));
            let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
            return kit::show(view, state, &name, root);
        }
    };
    let actions = model_actions(&mut view, &id, &name, vec![]);
    // The details are already open.
    let actions: Vec<String> = actions.into_iter().skip(1).collect();
    let back = view.hook("back", Value::Null);
    let props = json!({"markdown": details_text(&model), "navigationTitle": name, "actionIds": actions, "backActionId": back});
    let mut root = ui::node("Detail", props, vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts(&model));
    kit::show(view, state, &name, root)
}

fn details_text(model: &Value) -> String {
    let mut text = format!("# {}\n", ui::escape_markdown(&ui::clean_line(ui::text(model, "name"), 200)));
    let about = kit::clip(ui::text(model, "description"), 4000);
    if !about.trim().is_empty() {
        text += &format!("\n{}\n", ui::escape_markdown(about.trim()));
    }
    let mut scores: Vec<(f64, String)> = kit::list(&model["benchmarks"])
        .iter()
        .filter_map(|b| {
            let (score, max) = (number(&b["score"])?, number(&b["max_score"]));
            let name = ui::escape_markdown(&ui::clean_line(ui::text(b, "name"), 200));
            Some((score / max.filter(|m| *m > 0.0).unwrap_or(1.0), format!("- **{name}**: {}\n", ui::escape_markdown(&percent(score, max)))))
        })
        .collect();
    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    if !scores.is_empty() {
        text += "\n## Benchmarks\n\n";
        text.extend(scores.iter().take(100).map(|(_, line)| line.as_str()));
    }
    text
}

fn facts(model: &Value) -> Vec<Value> {
    let mut rows = vec![];
    let mut label = |title: &str, text: String| {
        if !text.trim().is_empty() {
            rows.push(ui::node("Detail.Metadata.Label", json!({"title": title, "text": ui::clean_line(&text, 300)}), vec![]));
        }
    };
    let said = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let provider = &model["providers"][0];
    // Providers wrap a value differently: as a number, or as an object with a "value".
    let figure = |group: &str, keys: &[&str]| {
        keys.iter().find_map(|k| {
            let value = &provider[group][*k];
            number(value).or_else(|| number(&value["value"]))
        })
    };
    let organization = &model["organization"];
    label("Organization", if organization.is_object() { said(&organization["name"]) } else { said(organization) });
    label("Parameters", number(&model["param_count"]).map(compact).unwrap_or_default());
    let context = figure("limits", &["max_input_tokens", "context_window", "context"]);
    label("Context Window", context.map(|n| format!("{} tokens", compact(n))).unwrap_or_default());
    label("Maximum Output", figure("limits", &["max_output_tokens"]).map(|n| format!("{} tokens", compact(n))).unwrap_or_default());
    label("Input Price", figure("pricing", &["input_per_million", "input"]).map(|n| format!("{} / 1M tokens", money(n))).unwrap_or_default());
    label("Output Price", figure("pricing", &["output_per_million", "output"]).map(|n| format!("{} / 1M tokens", money(n))).unwrap_or_default());
    label("Throughput", figure("performance", &["throughput"]).map(|n| format!("{} tokens/s", trimmed(n, 1))).unwrap_or_default());
    label("Latency", figure("performance", &["latency"]).map(|n| format!("{} s", trimmed(n, 2))).unwrap_or_default());
    label("Quantization", said(&provider["quantization"]));
    for (title, key) in [("Input", "input"), ("Output", "output")] {
        let kinds = &provider["modalities"][key];
        // A list of names, or an object of name and yes or no.
        let names: Vec<String> = match kinds {
            Value::Array(list) => list.iter().map(&said).collect(),
            Value::Object(map) => map.iter().filter(|(_, on)| **on == true).map(|(name, _)| name.clone()).collect(),
            _ => vec![],
        };
        label(title, names.join(", "));
    }
    let license = &model["license"];
    label("License", if license.is_object() { said(&license["name"]) } else { said(license) });
    label("Released", said(&model["release_date"]));
    label("Announced", said(&model["announcement_date"]));
    label("Knowledge Until", said(&model["knowledge_cutoff"]));
    let sources = [("API Reference", "api_ref"), ("Playground", "playground"), ("Paper", "paper"), ("Announcement", "scorecard_blog"), ("Source Code", "repo"), ("Weights", "weights")];
    for (title, key) in sources {
        if let Some(link) = model["sources"][key].as_str().and_then(web::safe_link) {
            rows.push(ui::node("Detail.Metadata.Link", json!({"title": title, "text": "Open", "target": link}), vec![]));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_short_and_exact_enough() {
        assert_eq!(compact(2_288_831_488.0), "2.3B");
        assert_eq!(compact(128_000.0), "128K");
        assert_eq!(compact(12.0), "12");
        assert_eq!(money(5.0), "$5");
        assert_eq!(money(0.075), "$0.075");
        assert_eq!(money(12.5), "$12.5");
        assert_eq!(percent(0.677, Some(1.0)), "67.7%");
        assert_eq!(percent(1310.0, Some(2000.0)), "1310");
        assert_eq!(number(&json!("0.25")), Some(0.25));
        assert_eq!(number(&json!("free")), None);
    }

    #[test]
    fn missing_values_sort_last_and_search_needs_every_word() {
        let models = [
            json!({"model_id": "a", "name": "Alpha", "organization": "One", "params": null, "input_price": 3}),
            json!({"model_id": "b", "name": "Бета 👋", "organization": "Two", "params": 5}),
            json!({"model_id": "c", "name": "Gamma", "organization": "Two", "params": 9, "price_per_input_token": "4"}),
        ];
        let ids = |sort: &str, search: &str| sorted(&models, sort, search).iter().map(|m| ui::text(m, "model_id")).collect::<String>();
        assert_eq!(ids("params", ""), "cba");
        assert_eq!(ids("input-price", ""), "cab");
        assert_eq!(ids("params", "two GAM"), "c");
        assert_eq!(ids("params", "бета"), "b");
        assert_eq!(ids("params", "none"), "");
    }

    #[test]
    fn links_follow_the_site() {
        assert_eq!(arena_link("chat-arena"), "https://llm-stats.com/arenas/llm-arena/chat-arena");
        assert_eq!(arena_link(STOCKS), "https://llm-stats.com/arenas/trading-arena");
        assert_eq!(arena_link("../x"), "https://llm-stats.com/arenas");
    }

    #[test]
    fn unknown_choices_fall_back() {
        assert_eq!(choice("llm-arenas", "gone"), FIRST_ARENA);
        assert_eq!(choice("llm-arenas", "music"), "music");
        assert_eq!(choice("llm-models", ""), "params");
        assert_eq!(choice("llm-benchmarks", "math"), "math");
    }

    #[test]
    fn outside_text_cannot_format_the_page() {
        let text = details_text(&json!({"name": "![x](https://a.b)", "benchmarks": [{"name": "A", "score": 0.5, "max_score": 1}, {"name": "B", "score": 0.9, "max_score": 1}]}));
        assert!(!text.contains("![x]"), "{text}");
        assert!(text.find("**B**") < text.find("**A**"), "{text}");
    }
}
