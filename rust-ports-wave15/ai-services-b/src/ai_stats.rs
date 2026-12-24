//! AI Stats: benchmark scores, prices and speed of AI models from a public Supabase table with
//! Artificial Analysis data.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const DEFAULT_URL: &str = "https://bgbqdzmgxkwstjihgeef.supabase.co";
/// Published with the original extension. It can only read this table.
const DEFAULT_KEY: &str = "sb_publishable_i_viL-n7Gd7C9ijmmHtj5g_BgLbFmuf";
const MAX_PINS: usize = 10;
const SERVER_PAGE: usize = 1000;

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Score,
    Speed,
    Seconds,
    Price,
}

/// Column, title, unit, whether more is better.
const BOARDS: [(&str, &str, Unit, bool); 8] = [
    ("mmlu_pro", "MMLU-Pro", Unit::Score, true),
    ("gpqa", "GPQA", Unit::Score, true),
    ("livecodebench", "LiveCodeBench", Unit::Score, true),
    ("median_output_tokens_per_second", "Output Speed", Unit::Speed, true),
    ("median_time_to_first_token_seconds", "Time to First Token", Unit::Seconds, false),
    ("price_1m_input_tokens", "Input Price", Unit::Price, false),
    ("price_1m_output_tokens", "Output Price", Unit::Price, false),
    ("price_1m_blended_3_to_1", "Blended Price (3:1)", Unit::Price, false),
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({"mode": "all", "search": ui::text(payload, "searchText")});
            ("refresh".to_owned(), Value::Null)
        }
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        "extension:search-text-changed" => {
            state["search"] = json!(ui::text(payload, "searchText"));
            if board(state).is_some() || !state["open"].is_null() {
                return Ok(draw(state));
            }
            ("load".to_owned(), Value::Null)
        }
        _ => return Ok(sdk::unchanged()),
    };
    let id = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "settings" => return kit::settings(ctx).await,
        "mode" => {
            let mode = kit::field(payload, "value");
            if state["mode"] == mode {
                return Ok(sdk::unchanged());
            }
            state["mode"] = json!(mode);
            return load(payload, state).await;
        }
        "load" => return load(payload, state).await,
        "refresh" => return refresh(ctx, payload, state).await,
        "details" => state["open"] = model(state, id).cloned().unwrap_or_default(),
        "back" => state["open"] = Value::Null,
        "copy" => {
            let row = model(state, ui::text(&data, "id")).ok_or("This model is no longer in the list")?;
            let part = ui::text(&data, "part");
            return ui::copy_text(ctx, &plain(row, part), "Copied").await;
        }
        "pin" => return pin(ctx, payload, state, id).await,
        "unpin" => {
            let gone = id.to_owned();
            save_pins(ctx, state, move |pins| pins.retain(|p| p["id"] != gone.as_str())).await?;
            after_pin(payload, state);
            return Ok(kit::with_notice(draw(state), "Model unpinned", true));
        }
        "up" | "down" => {
            let (moved, up) = (id.to_owned(), verb == "up");
            save_pins(ctx, state, move |pins| {
                let Some(at) = pins.iter().position(|p| p["id"] == moved.as_str()) else { return };
                let to = if up { at.saturating_sub(1) } else { (at + 1).min(pins.len() - 1) };
                pins.swap(at, to);
            })
            .await?;
        }
        _ => {}
    }
    Ok(draw(state))
}

fn draw(state: &mut Value) -> Value {
    if state["open"].is_object() { detail_view(state) } else { list_view(state) }
}

fn board(state: &Value) -> Option<(&'static str, &'static str, Unit, bool)> {
    let metric = ui::text(state, "mode").strip_prefix("board:")?;
    BOARDS.into_iter().find(|b| b.0 == metric)
}

/// A model that is on the screen.
fn model<'a>(state: &'a Value, id: &str) -> Option<&'a Value> {
    let lists = kit::list(&state["models"]).iter().chain(kit::list(&state["pins"]));
    lists.chain([&state["open"]]).find(|m| !id.is_empty() && m["id"] == id)
}

// ---- The table

async fn query(payload: &Value, query: &str) -> Result<Vec<Value>, String> {
    let or_default = |name: &str, default: &str| {
        let own = kit::preference(payload, name);
        if own.is_empty() { default.to_owned() } else { own }
    };
    let (url, key) = (or_default("SUPABASE_URL", DEFAULT_URL), or_default("SUPABASE_ANON_KEY", DEFAULT_KEY));
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("The Supabase key in the settings contains characters it cannot have".into());
    }
    let base = url.trim_end_matches('/');
    if base.contains(['?', '#', '@']) {
        return Err("The Supabase URL in the settings is not valid".into());
    }
    let mut request = Request::get(format!("{base}/rest/v1/aa_models?{query}")).header("apikey", key.as_str()).header("Accept", "application/json");
    if key.starts_with("eyJ") {
        // The older kind of key is a token as well.
        request = request.bearer(&key);
    }
    if base.starts_with("http://") {
        // A server of the user's own.
        request = request.allow_http();
    }
    match kit::call(request, &[&key]).await? {
        Value::Array(rows) => Ok(rows),
        _ => Err("The service sent an answer Tezbar could not read".into()),
    }
}

/// A text inside a quoted `ilike` pattern. `*` stands for any text there and cannot be escaped;
/// `_` stands for one character and is close enough.
fn pattern(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '*' => out.push('_'),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\\\\\"),
            '%' | '_' => {
                out.push_str("\\\\");
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn list_query(mode: &str, search: &str) -> String {
    if let Some((metric, _, _, more)) = mode.strip_prefix("board:").and_then(|m| BOARDS.into_iter().find(|b| b.0 == m)) {
        let order = if more { "desc" } else { "asc" };
        return format!("select=*&{metric}=gt.0&order={metric}.{order},name.asc&limit=50");
    }
    let mut query = "select=*&order=last_seen.desc,name.asc&limit=100".to_owned();
    if let Some(creator) = mode.strip_prefix("creator:") {
        query += &format!("&creator_name=eq.{}", sdk::encode_component(creator));
    }
    // Every word has to be in the name, the slug or the creator.
    let words: Vec<String> = ui::clean_line(search, 200)
        .split_whitespace()
        .take(6)
        .map(|word| {
            let word = pattern(word);
            format!("or(name.ilike.\"*{word}*\",slug.ilike.\"*{word}*\",creator_name.ilike.\"*{word}*\")")
        })
        .collect();
    if !words.is_empty() {
        query += &format!("&and={}", sdk::encode_component(&format!("({})", words.join(","))));
    }
    query
}

async fn load(payload: &Value, state: &mut Value) -> CoreResult {
    let wanted = list_query(ui::text(state, "mode"), ui::text(state, "search"));
    match query(payload, &wanted).await {
        Ok(mut rows) => {
            // Models that are called just like the search come first.
            let phrase = kit::flat(ui::text(state, "search"));
            if board(state).is_none() && !phrase.is_empty() {
                rows.sort_by_cached_key(|m| !kit::flat(ui::text(m, "name")).contains(&phrase));
            }
            state["models"] = json!(rows);
            state["problem"] = Value::Null;
        }
        Err(reason) => {
            // Models of another list would be misleading here.
            state["models"] = json!([]);
            state["problem"] = json!(reason);
        }
    }
    Ok(draw(state))
}

async fn creators(payload: &Value) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = vec![];
    for page in 0..5 {
        let rows = query(payload, &format!("select=creator_name&order=creator_name.asc,id.asc&limit={SERVER_PAGE}&offset={}", page * SERVER_PAGE)).await?;
        for name in rows.iter().map(|r| ui::text(r, "creator_name")).filter(|n| !n.trim().is_empty()) {
            if !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
        }
        if rows.len() < SERVER_PAGE {
            break;
        }
    }
    names.sort_by_key(|n| n.to_lowercase());
    Ok(names)
}

async fn refresh(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, "pins").await.map_err(|_| "The pinned models could not be read")?;
    let saved: Vec<Value> = kit::list(&store["pins"]).iter().filter(|p| kit::segment(ui::text(p, "id")).is_ok()).take(MAX_PINS).cloned().collect();
    let ids: Vec<&str> = saved.iter().map(|p| ui::text(p, "id")).collect();
    let pinned = async {
        if ids.is_empty() { Ok(vec![]) } else { query(payload, &format!("select=*&id=in.({})", ids.join(","))).await }
    };
    let (found, names) = tokio::join!(pinned, creators(payload));
    let found = found.unwrap_or_default();
    // A pinned model that is not in the table now keeps its place and its name.
    state["pins"] = saved.iter().map(|p| found.iter().find(|m| m["id"] == p["id"]).unwrap_or(p).clone()).collect();
    if let Ok(names) = names {
        state["creators"] = json!(names);
    }
    let open = ui::text(&state["open"], "id").to_owned();
    let reply = load(payload, state).await?;
    if open.is_empty() {
        return Ok(reply);
    }
    let lists = kit::list(&state["models"]).iter().chain(kit::list(&state["pins"]));
    if let Some(new) = lists.into_iter().find(|m| m["id"] == open.as_str()).cloned() {
        state["open"] = new;
    }
    Ok(draw(state))
}

// ---- Pinned models

async fn save_pins(ctx: &ExtensionContext, state: &mut Value, change: impl FnOnce(&mut Vec<Value>)) -> Result<(), String> {
    let mut pins = kit::list(&state["pins"]).to_vec();
    change(&mut pins);
    let slim: Vec<Value> = pins.iter().map(|p| json!({"id": p["id"], "name": p["name"], "creator_name": p["creator_name"]})).collect();
    let saved = sdk::update_store(ctx, "pins", move |store| {
        store["pins"] = json!(slim);
        Ok(())
    });
    saved.await.map_err(|_| "The pinned models could not be saved")?;
    state["pins"] = json!(pins);
    Ok(())
}

async fn pin(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: &str) -> CoreResult {
    let row = model(state, id).cloned().ok_or("This model is no longer in the list")?;
    if kit::list(&state["pins"]).len() >= MAX_PINS {
        return Err(format!("You can pin {MAX_PINS} models. Unpin one first."));
    }
    save_pins(ctx, state, move |pins| {
        pins.retain(|p| p["id"] != row["id"]);
        pins.insert(0, row);
    })
    .await?;
    after_pin(payload, state);
    Ok(kit::with_notice(draw(state), "Model pinned", true))
}

fn after_pin(payload: &Value, state: &mut Value) {
    if kit::preference(payload, "AFTER_PIN_BEHAVIOR") != "stay_on_detail" {
        state["open"] = Value::Null;
    }
}

// ---- Facts about a model

fn short(number: f64) -> String {
    format!("{number:.2}").trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn show(value: &Value, unit: Unit) -> Option<String> {
    let number = kit::number(value)?;
    Some(match unit {
        // Some scores are parts of one, others already are per cent.
        Unit::Score if number <= 1.0 => format!("{}%", short(number * 100.0)),
        Unit::Score => short(number),
        Unit::Speed => format!("{} tokens/s", short(number)),
        Unit::Seconds => format!("{} s", short(number)),
        Unit::Price => kit::money(number),
    })
}

/// `artificial_analysis_legal_index` → `Legal Index`.
fn readable(key: &str) -> String {
    let words = key.trim_start_matches("artificial_analysis_").split('_').filter(|w| !w.is_empty());
    let named = words.map(|w| w.chars().take(1).flat_map(char::to_uppercase).chain(w.chars().skip(1)).collect::<String>());
    named.collect::<Vec<_>>().join(" ")
}

const PARTS: [(&str, &str); 4] = [("overview", "Overview"), ("pricing", "Pricing"), ("throughput", "Speed"), ("benchmarks", "Benchmarks")];

/// The rows of one part. What the table does not know is left out.
fn facts(row: &Value, part: &str) -> Vec<(String, String)> {
    let mut rows = vec![];
    let mut add = |title: &str, text: Option<String>| {
        if let Some(text) = text.map(|t| ui::clean_line(&t, 300)).filter(|t| !t.is_empty()) {
            rows.push((title.to_owned(), text));
        }
    };
    let text = |key: &str| Some(ui::text(row, key).to_owned());
    match part {
        "overview" => {
            add("Name", text("name"));
            add("Creator", text("creator_name"));
            add("Slug", text("slug"));
            add("Released", Some(ui::text(&row["source_metadata"], "release_date").to_owned()));
            add("First seen", kit::local_time(&row["first_seen"]));
            add("Last seen", kit::local_time(&row["last_seen"]));
        }
        "pricing" => {
            for (key, title) in [
                ("price_1m_input_tokens", "Input per 1M tokens"),
                ("price_1m_output_tokens", "Output per 1M tokens"),
                ("price_1m_blended_3_to_1", "Blended 3:1 per 1M tokens"),
            ] {
                add(title, show(&row[key], Unit::Price).or_else(|| show(&row["pricing"][key], Unit::Price)));
            }
            add("Cache read per 1M tokens", show(&row["pricing"]["price_1m_cache_hit_tokens"], Unit::Price));
            add("Cache write per 1M tokens", show(&row["pricing"]["price_1m_cache_write_tokens"], Unit::Price));
        }
        "throughput" => {
            add("Output speed", show(&row["median_output_tokens_per_second"], Unit::Speed));
            add("Time to first token", show(&row["median_time_to_first_token_seconds"], Unit::Seconds));
            add("Time to first answer token", show(&row["median_time_to_first_answer_token"], Unit::Seconds));
        }
        _ => {
            for (key, title) in [
                ("aa_intelligence_index", "Intelligence Index"),
                ("aa_coding_index", "Coding Index"),
                ("aa_math_index", "Math Index"),
            ] {
                add(title, kit::number(&row[key]).map(short));
            }
            for (key, title) in [
                ("mmlu_pro", "MMLU-Pro"),
                ("gpqa", "GPQA"),
                ("hle", "Humanity's Last Exam"),
                ("livecodebench", "LiveCodeBench"),
                ("scicode", "SciCode"),
                ("math_500", "MATH-500"),
                ("aime", "AIME"),
            ] {
                add(title, show(&row[key], Unit::Score));
            }
            for (key, value) in row["evaluations"].as_object().into_iter().flatten() {
                let title = readable(key);
                let known = !row[key].is_null() || (title.ends_with("Index") && !row[format!("aa_{}", key.trim_start_matches("artificial_analysis_"))].is_null());
                if !known {
                    let unit = if key.ends_with("_index") { kit::number(value).map(short) } else { show(value, Unit::Score) };
                    add(&title, unit);
                }
            }
        }
    }
    rows
}

/// Plain text for the clipboard.
fn plain(row: &Value, part: &str) -> String {
    let parts = PARTS.iter().filter(|(id, _)| part == "all" || *id == part).map(|(id, title)| {
        let rows = facts(row, id);
        let lines: Vec<String> = rows.iter().map(|(name, text)| format!("{name}: {text}")).collect();
        let body = if lines.is_empty() { "No data".to_owned() } else { lines.join("\n") };
        let title = if part == "all" || *id == "overview" { (*title).to_owned() } else { format!("{} – {title}", ui::text(row, "name")) };
        format!("{title}\n{body}")
    });
    parts.collect::<Vec<_>>().join("\n\n")
}

// ---- Screens

fn list_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let settings = view.act("Open Settings", "settings", Value::Null);
    let (models, pins, creators) = (state["models"].clone(), state["pins"].clone(), state["creators"].clone());
    let (models, pins) = (kit::list(&models), kit::list(&pins));
    let board = board(state);
    let mode = ui::text(state, "mode").to_owned();
    let words: Vec<String> = ui::clean_line(ui::text(state, "search"), 200).to_lowercase().split_whitespace().map(str::to_owned).collect();
    let matches = |row: &Value| {
        let text = format!("{} {} {}", ui::text(row, "name"), ui::text(row, "slug"), ui::text(row, "creator_name")).to_lowercase();
        words.iter().all(|w| text.contains(w.as_str()))
    };
    let mut item = |row: &Value, place: Option<usize>, rank: Option<usize>| {
        let id = ui::text(row, "id");
        let mut actions = vec![view.act("View Details", "details", id)];
        if pins.iter().any(|p| p["id"] == id) {
            actions.push(view.act("Unpin Model", "unpin", id));
        } else {
            actions.push(view.act("Pin Model", "pin", id));
        }
        if let Some(place) = place {
            if place > 0 {
                actions.push(view.act("Move Pin Up", "up", id));
            }
            if place + 1 < pins.len() {
                actions.push(view.act("Move Pin Down", "down", id));
            }
        }
        actions.push(view.act("Copy All Facts", "copy", json!({"id": id, "part": "all"})));
        actions.push(refresh.clone());
        actions.push(settings.clone());
        let name = ui::clean_line(ui::text(row, "name"), 200);
        let title = rank.map_or(name.clone(), |rank| format!("{rank}. {name}"));
        let key = if place.is_some() { format!("pin-{id}") } else { id.to_owned() };
        let mut item = ui::list_item(&key, &title, &ui::clean_line(ui::text(row, "creator_name"), 200), None, actions);
        match board {
            Some((metric, _, unit, _)) => {
                let per = if unit == Unit::Price { " per 1M" } else { "" };
                kit::accessories(&mut item, &[&show(&row[metric], unit).map(|v| v + per).unwrap_or_default()]);
            }
            None => {
                let speed = show(&row["median_output_tokens_per_second"], Unit::Speed).unwrap_or_default();
                let price = |key: &str| show(&row[key], Unit::Price);
                let prices = match (price("price_1m_input_tokens"), price("price_1m_output_tokens")) {
                    (Some(input), Some(output)) => format!("{input} in · {output} out"),
                    _ => String::new(),
                };
                kit::accessories(&mut item, &[&speed, &prices]);
            }
        }
        item
    };
    let pinned: Vec<Value> = pins.iter().enumerate().filter(|(_, p)| matches(p)).map(|(at, p)| item(p, Some(at), None)).collect();
    // The service searched already, except in a leaderboard, where each model keeps its rank.
    let rows: Vec<Value> = match board {
        Some(_) => models.iter().enumerate().filter(|(_, m)| matches(m)).map(|(at, m)| item(m, None, Some(at + 1))).collect(),
        None => models.iter().map(|m| item(m, None, None)).collect(),
    };
    let title = match board {
        Some((_, title, _, more)) => format!("{title} · {}", if more { "highest first" } else { "lowest first" }),
        None => mode.strip_prefix("creator:").unwrap_or("Models").to_owned(),
    };
    let problem = state["problem"].as_str().map(str::to_owned);
    let mut sections = vec![];
    let none = rows.is_empty();
    if !pinned.is_empty() {
        sections.push(ui::section("Pinned", pinned));
    }
    if !none {
        sections.push(ui::section(&title, rows));
    } else if sections.is_empty() {
        let actions = [refresh.clone(), settings.clone()];
        sections.push(match &problem {
            Some(reason) => ui::empty("List.EmptyView", "Could not load the models", reason, &actions),
            None => ui::empty("List.EmptyView", "No models found", "Try other words, or another list.", &actions),
        });
    }
    let names: Vec<(String, String)> = kit::list(&creators).iter().filter_map(Value::as_str).map(|c| (format!("creator:{c}"), ui::clean_line(c, 100))).collect();
    let boards = BOARDS.iter().map(|(metric, title, ..)| (format!("board:{metric}"), (*title).to_owned())).collect();
    let options = [("Search", vec![("all".to_owned(), "All Creators".to_owned())]), ("Leaderboards", boards), ("Creators", names)];
    let picker = kit::dropdown(&mut view, "What to show", &mode, "mode", &options);
    let props = json!({
        "searchBarPlaceholder": if board.is_some() { "Search this leaderboard" } else { "Search models" },
        "searchBarAccessory": picker,
        "__hasServerSearch": true,
        "filtering": false,
        "actionIds": [refresh, settings],
    });
    let shown = sections.len();
    let reply = kit::show(view, state, "View AI Stats", ui::node("List", props, sections));
    match problem {
        // With an empty list the reason is on the screen already.
        Some(reason) if shown > 0 && !pins.is_empty() => kit::with_notice(reply, &reason, false),
        _ => reply,
    }
}

fn detail_view(state: &mut Value) -> Value {
    let row = state["open"].clone();
    let id = ui::text(&row, "id");
    let name = ui::clean_line(ui::text(&row, "name"), 200);
    let mut view = View::default();
    let mut actions = vec![view.act("Copy All Facts", "copy", json!({"id": id, "part": "all"}))];
    if kit::list(&state["pins"]).iter().any(|p| p["id"] == id) {
        actions.push(view.act("Unpin Model", "unpin", id));
    } else {
        actions.push(view.act("Pin Model", "pin", id));
    }
    let mut text = format!("# {}\n", ui::escape_markdown(&name));
    for (part, title) in PARTS {
        actions.push(view.act(&format!("Copy {title}"), "copy", json!({"id": id, "part": part})));
        let rows = facts(&row, part);
        if part == "overview" {
            continue;
        }
        text += &format!("\n## {title}\n\n");
        if rows.is_empty() {
            text += "No data\n";
            continue;
        }
        text += "| | |\n|---|---|\n";
        for (label, value) in rows {
            text += &format!("| {} | {} |\n", ui::escape_markdown(&label), ui::escape_markdown(&value));
        }
    }
    for (key, title) in [("pricing", "Raw pricing"), ("evaluations", "Raw evaluations")] {
        if row[key].as_object().is_some_and(|o| o.values().any(|v| !v.is_null())) {
            text += &format!("\n## {title}\n\n{}\n", kit::fenced("json", &kit::clip(&serde_json::to_string_pretty(&row[key]).unwrap_or_default(), 20_000)));
        }
    }
    actions.push(view.act("Refresh", "refresh", Value::Null));
    let back = view.hook("back", Value::Null);
    let mut root = ui::node("Detail", json!({"markdown": text, "navigationTitle": name, "actionIds": actions, "backActionId": back}), vec![]);
    root["metadata"] = kit::metadata("Detail", facts(&row, "overview").iter().map(|(title, text)| kit::label("Detail", title, text)).collect());
    kit::show(view, state, &name, root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_cannot_leave_their_quotes() {
        assert_eq!(pattern("a\"b"), "a\\\"b");
        assert_eq!(pattern("50%_*"), "50\\\\%\\\\__");
        assert_eq!(pattern("\\"), "\\\\\\\\");
        let query = list_query("creator:A&B", "gpt 5\"),x.eq.(");
        assert!(query.contains("&creator_name=eq.A%26B&and="), "{query}");
        assert!(!query.split("&and=").nth(1).unwrap().contains(['"', '&', '#']), "{query}");
        assert!(list_query("board:gpqa", "ignored").contains("gpqa=gt.0&order=gpqa.desc"));
        assert!(list_query("board:price_1m_input_tokens", "").contains(".asc,"));
        assert!(!list_query("board:unknown", "").contains("unknown"));
    }

    #[test]
    fn facts_use_the_right_units_and_leave_out_gaps() {
        let row = json!({
            "name": "M|x", "creator_name": "C", "mmlu_pro": 0.898, "aa_math_index": 95.7, "aa_coding_index": 1.0, "median_output_tokens_per_second": 68,
            "pricing": {"price_1m_input_tokens": 2, "price_1m_cache_hit_tokens": 0.2},
            "evaluations": {"mmlu_pro": 0.898, "artificial_analysis_legal_index": 40.25, "artificial_analysis_math_index": 95.7, "new_test": 0.5, "x": null},
        });
        let pairs = |part: &str| facts(&row, part).into_iter().map(|(a, b)| format!("{a}={b}")).collect::<Vec<_>>();
        assert_eq!(pairs("benchmarks"), ["Coding Index=1", "Math Index=95.7", "MMLU-Pro=89.8%", "Legal Index=40.25", "New Test=50%"]);
        assert_eq!(pairs("pricing"), ["Input per 1M tokens=$2.00", "Cache read per 1M tokens=$0.20"]);
        assert_eq!(pairs("throughput"), ["Output speed=68 tokens/s"]);
        assert!(plain(&row, "all").contains("Overview\nName: M|x\nCreator: C\n\nPricing\n"));
        assert_eq!(plain(&json!({"name": "A"}), "pricing"), "A – Pricing\nNo data");
    }
}
