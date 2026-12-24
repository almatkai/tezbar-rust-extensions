//! Brave Search with Results: web pages and images from the Brave Search API, shown in Tezbar.
//!
//! The state holds what was typed, the search on screen and the last answers, so that going back
//! needs no request.
use crate::{browsers, history, kit};
use chrono::{DateTime, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.search.brave.com/res/v1";
const NO_SUGGEST_KEY: &str = "Enter your Suggest API key in the extension settings to see suggestions.";
const NO_SEARCH_KEY: &str = "Enter your Data for Search API key in the extension settings. Keys come from api-dashboard.search.brave.com.";

struct Kind {
    images: bool,
    store: &'static str,
    title: &'static str,
    path: &'static str,
}

const WEB: Kind = Kind { images: false, store: "history-web", title: "Search Web", path: "web/search" };
const IMAGES: Kind = Kind { images: true, store: "history-image", title: "Search Images", path: "images/search" };

fn answer(reply: web::Reply) -> Result<Value, kit::Fault> {
    if reply.ok() {
        return Ok(kit::lenient_json(&reply)?);
    }
    let said = reply.json().unwrap_or_default();
    let error = &said["error"];
    let (code, detail) = (ui::text(error, "code"), ui::clean_line(ui::text(error, "detail"), 300));
    match reply.status {
        // Brave answers 422 to a wrong key as well as to a search it cannot use.
        401 | 403 => Err(kit::Fault::setup("Brave rejected this API key. Check it in the extension settings.")),
        422 if code.contains("TOKEN") => {
            Err(kit::Fault::setup("Brave rejected this API key. Check it in the extension settings."))
        }
        422 => Err("Brave cannot use this search. It allows at most 400 characters and 50 words.".into()),
        429 => Err("Your Brave plan allows no more searches right now. Wait a moment or check the plan.".into()),
        402 if !detail.is_empty() => Err(format!("Brave says: {detail}").into()),
        _ => Err(reply.success().err().unwrap_or_default().into()),
    }
}

async fn ask(path: &str, query: &str, extra: &[(&str, &str)], key: &str) -> Result<Value, kit::Fault> {
    let mut fields = vec![("q", query)];
    fields.extend(extra);
    let request = web::Request::get(kit::link(&format!("{API}/{path}"), &fields));
    answer(request.header("X-Subscription-Token", key).header("Accept", "application/json").send().await?)
}

/// The host without `www.` and the path.
fn short(link: &str) -> String {
    let Ok(url) = Url::parse(link) else { return String::new() };
    let host = url.host_str().unwrap_or_default();
    let path = if url.path() == "/" { "" } else { url.path() };
    ui::clean_line(&format!("{}{path}", host.strip_prefix("www.").unwrap_or(host)), 160)
}

/// The results on one screen, reduced to what is shown.
fn results(kind: &Kind, answer: &Value) -> Result<Value, kit::Fault> {
    let found = if kind.images { &answer["results"] } else { &answer["web"]["results"] };
    // A web search without results has no `web` part.
    if !found.is_array() && (kind.images || !answer["type"].is_string()) {
        return Err("Brave answered in an unknown format".into());
    }
    let rows = kit::list(found).iter().filter_map(|item| {
        let link = web::safe_link(ui::text(item, "url"))?;
        let (picture, source) = if kind.images {
            (&item["thumbnail"]["src"], web::safe_link(ui::text(&item["properties"], "url")))
        } else {
            (&item["meta_url"]["favicon"], None)
        };
        let picture = picture.as_str().filter(|src| src.starts_with("https://")).unwrap_or("Globe");
        let title = [ui::text(item, "title"), ui::text(&item["properties"], "title")];
        let title = title.into_iter().find(|t| !t.trim().is_empty()).unwrap_or("Untitled");
        Some(json!({"title": ui::clean_line(title, 300), "url": link, "source": source, "picture": picture}))
    });
    Ok(rows.take(100).collect())
}

async fn suggest(payload: &Value, state: &mut Value) {
    let typed = ui::text(state, "typed").to_owned();
    let found = match kit::key(payload, "suggest_api_key", NO_SUGGEST_KEY) {
        Ok(key) => ask("suggest/search", &typed, &[("count", "10")], key).await,
        Err(fault) => Err(fault),
    };
    let found = found.map(|answer| {
        let queries = kit::list(&answer["results"]).iter().filter_map(|item| item["query"].as_str());
        let queries = queries.map(|q| ui::clean_line(q, 400)).filter(|q| !q.is_empty() && *q != typed);
        queries.take(20).collect()
    });
    kit::keep(state, "suggestions", found);
}

async fn search(kind: &Kind, payload: &Value, state: &mut Value) {
    let found = match kit::key(payload, "data_for_search_api_key", NO_SEARCH_KEY) {
        Ok(key) => ask(kind.path, ui::text(state, "query"), &[], key).await,
        Err(fault) => Err(fault),
    };
    kit::keep(state, "results", found.and_then(|answer| results(kind, &answer)));
}

// ---------------------------------------------------------------- Screens

fn day_title(day: NaiveDate, today: NaiveDate) -> String {
    match (today - day).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => day.format("%A, %B %-d, %Y").to_string(),
    }
}

fn day_of(item: &Value) -> NaiveDate {
    let moment = item["date"].as_i64().and_then(DateTime::from_timestamp_millis).unwrap_or_default();
    moment.with_timezone(&Local).date_naive()
}

fn draw_history(view: &mut ui::View, state: &Value) -> Vec<Value> {
    let today = Local::now().date_naive();
    let mut days: Vec<(String, Vec<Value>)> = vec![];
    for item in history::read(&state["history"]).iter().take(100) {
        let query = ui::text(item, "query");
        let ids = vec![
            view.action("Search", "search", query),
            kit::danger(view, "Delete Entry", "forget", query),
            kit::danger(view, "Delete All Entries", "clear", Value::Null),
        ];
        let row = kit::row(&format!("history:{query}"), "Clock", query, "", ids);
        let title = day_title(day_of(item), today);
        match days.iter_mut().find(|(day, _)| *day == title) {
            Some((_, rows)) => rows.push(row),
            None => days.push((title, vec![row])),
        }
    }
    if days.is_empty() {
        return vec![ui::empty("List.EmptyView", "No searches yet", "Type to search with Brave", &[])];
    }
    days.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect()
}

fn draw_suggestions(view: &mut ui::View, state: &Value, kind: &Kind) -> Vec<Value> {
    let icon = if kind.images { "Image" } else { "MagnifyingGlass" };
    let typed = ui::text(state, "typed");
    let suggested = kit::list(&state["suggestions"]).iter().filter_map(Value::as_str);
    let rows = std::iter::once(typed).chain(suggested).enumerate().map(|(index, query)| {
        let ids = vec![view.action(kind.title, "search", query)];
        kit::row(&format!("suggestion:{index}"), icon, query, "", ids)
    });
    let mut rows: Vec<_> = rows.collect();
    if state["fault"].is_object() {
        let ids = kit::fault_actions(view, &state["fault"]);
        rows.push(kit::row("fault", "Warning", "Suggestions are not available", ui::text(&state["fault"], "message"), ids));
    }
    vec![ui::section("Suggestions", rows)]
}

fn draw_results(view: &mut ui::View, state: &Value, kind: &Kind) -> Vec<Value> {
    let shape = if kind.images { "Grid" } else { "List" };
    let found = kit::list(&state["results"]);
    if state["fault"].is_object() {
        let ids = kit::fault_actions(view, &state["fault"]);
        let reason = ui::text(&state["fault"], "message");
        return vec![ui::empty(&format!("{shape}.EmptyView"), "Could not search", reason, &ids)];
    }
    if found.is_empty() {
        let ids = [kit::refresh(view)];
        return vec![ui::empty(&format!("{shape}.EmptyView"), "Nothing found", "Try other words", &ids)];
    }
    let rows = found.iter().enumerate().map(|(index, item)| {
        let (title, link) = (ui::text(item, "title"), ui::text(item, "url"));
        let id = format!("result:{index}");
        let ids = if kind.images {
            let source = item["source"].as_str().unwrap_or(link);
            vec![
                view.action("View Image", "open", source),
                view.action("View Website", "open", link),
                view.action("Open Website With...", "with", link),
                view.action("Copy Image URL", "copy", source),
                view.action("Copy Website URL", "copy", link),
                view.action("Copy Title", "copy", title),
            ]
        } else {
            vec![
                view.action("Open in Browser", "open", link),
                view.action("Open With...", "with", link),
                view.action("Copy URL", "copy", link),
                view.action("Copy Title", "copy", title),
            ]
        };
        let mut row = kit::row(&id, ui::text(item, "picture"), title, &short(link), ids);
        if kind.images {
            row["type"] = json!("Grid.Item");
            row["props"]["content"] = row["props"]["icon"].take();
        }
        row
    });
    let rows = rows.collect();
    let title = format!("Results for \u{201c}{}\u{201d}", ui::text(state, "query"));
    vec![ui::node(&format!("{shape}.Section"), json!({"title": title}), rows)]
}

fn draw_browsers(view: &mut ui::View, state: &Value) -> Vec<Value> {
    let link = &state["picked"];
    let rows: Vec<_> = kit::list(&state["browsers"])
        .iter()
        .filter_map(Value::as_str)
        .map(|name| {
            let ids = vec![view.action(&format!("Open in {name}"), "open-in", json!({"browser": name, "url": link}))];
            kit::row(&format!("browser:{name}"), "Globe", name, "", ids)
        })
        .collect();
    if rows.is_empty() {
        let text = "Tezbar's list of programs has no browser this extension knows";
        return vec![ui::empty("List.EmptyView", "No browsers found", text, &[])];
    }
    vec![ui::section(&format!("Open {}", short(link.as_str().unwrap_or_default())), rows)]
}

fn draw(kind: &Kind, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let screen = ui::text(state, "screen").to_owned();
    let children = match screen.as_str() {
        "results" => draw_results(&mut view, state, kind),
        "browsers" => draw_browsers(&mut view, state),
        "suggestions" => draw_suggestions(&mut view, state, kind),
        _ => draw_history(&mut view, state),
    };
    let mut props = kit::own_search(kind.title, ui::text(state, "typed"));
    if matches!(screen.as_str(), "results" | "browsers") {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let grid = kind.images && screen == "results";
    if grid {
        props["columns"] = json!(4);
    }
    kit::finish(view, state, kind.title, ui::node(if grid { "Grid" } else { "List" }, props, children))
}

/// The screen that belongs to the search field: suggestions, or the history when it is empty.
fn home(state: &mut Value) {
    let empty = ui::text(state, "typed").is_empty();
    state["screen"] = json!(if empty { "history" } else { "suggestions" });
}

async fn act(kind: &Kind, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(reply) = kit::common(ctx, &verb, &data).await {
        return reply;
    }
    let text = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "search" => {
            state["query"] = data.clone();
            state["screen"] = json!("results");
            search(kind, payload, state).await;
            let entry = json!({"query": text.to_lowercase(), "date": Local::now().timestamp_millis()});
            match history::change(ctx, kind.store, move |items| history::put(items, entry)).await {
                Ok(items) => state["history"] = json!({"items": items}),
                Err(reason) => return Ok(kit::with_notice(draw(kind, state), &reason, false)),
            }
        }
        "forget" => {
            let items = history::change(ctx, kind.store, move |items| history::remove(items, &text)).await?;
            state["history"] = json!({"items": items});
        }
        "clear" => {
            let question = "This removes every search in this list.";
            if !kit::confirm(ctx, "Delete all entries?", question, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            history::clear(ctx, kind.store).await?;
            state["history"] = Value::Null;
        }
        "with" => {
            state["browsers"] = json!(browsers::names(ctx).await?);
            state["picked"] = data;
            state["screen"] = json!("browsers");
        }
        "open-in" => return browsers::open(ctx, ui::text(&data, "browser"), ui::text(&data, "url")).await,
        "back" if state["screen"] == "browsers" => state["screen"] = json!("results"),
        "back" => {
            home(state);
            // A failed search says nothing about the suggestions.
            state["fault"] = Value::Null;
        }
        "refresh" if state["screen"] == "results" => search(kind, payload, state).await,
        "refresh" => suggest(payload, state).await,
        _ => {}
    }
    Ok(draw(kind, state))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let kind = if command == "imageSearch" { &IMAGES } else { &WEB };
    let typed = ui::clean_line(ui::text(payload, "searchText"), 1600);
    match op {
        kit::RUN => {
            *state = json!({"typed": typed, "history": {"items": history::load(ctx, kind.store).await}});
            home(state);
            // Opened with a text: search for it at once.
            if !typed.is_empty() {
                state["query"] = json!(typed);
                state["screen"] = json!("results");
                search(kind, payload, state).await;
            }
        }
        kit::SEARCH => {
            state["typed"] = json!(typed);
            state["fault"] = Value::Null;
            home(state);
            if !typed.is_empty() {
                kit::typing_pause().await;
                suggest(payload, state).await;
            }
        }
        kit::ACT => return act(kind, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(kind, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_key_leads_to_the_settings() {
        let token = r#"{"error": {"code": "SUBSCRIPTION_TOKEN_INVALID", "detail": "The provided token is invalid."}}"#;
        assert!(answer(kit::reply(422, token)).unwrap_err().settings);
        assert!(answer(kit::reply(401, "")).unwrap_err().settings);
        let long = answer(kit::reply(422, r#"{"error": {"code": "VALIDATION"}}"#)).unwrap_err();
        assert!(!long.settings && long.message.contains("400 characters"));
        assert!(answer(kit::reply(429, "")).unwrap_err().message.contains("plan"));
        assert!(answer(kit::reply(503, "")).unwrap_err().message.contains("503"));
        assert!(answer(kit::reply(200, "<html>")).is_err());
    }

    #[test]
    fn results_need_a_link_but_not_a_title() {
        let found = json!({"web": {"results": [
            {"title": " ", "url": "https://a.org/", "meta_url": {"favicon": "http://a.org/i"}},
            {"title": "x", "url": "javascript:alert(1)"}, {},
        ]}});
        let rows = results(&WEB, &found).unwrap();
        assert_eq!(rows, json!([{"title": "Untitled", "url": "https://a.org/", "source": null, "picture": "Globe"}]));
        assert_eq!(results(&WEB, &json!({"type": "search"})), Ok(json!([])));
        assert!(results(&WEB, &json!({})).is_err() && results(&IMAGES, &json!({"type": "images"})).is_err());
    }

    #[test]
    fn addresses_are_shortened() {
        assert_eq!(short("https://www.example.com/"), "example.com");
        assert_eq!(short("https://docs.example.com/a?b=c"), "docs.example.com/a");
        assert_eq!(short("nope"), "");
    }

    #[test]
    fn days_have_names() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 3, d).unwrap_or_default();
        assert_eq!(day_title(day(2), day(2)), "Today");
        assert_eq!(day_title(day(1), day(2)), "Yesterday");
        assert_eq!(day_title(day(1), day(9)), "Sunday, March 1, 2026");
        day_of(&json!({"date": i64::MAX}));
        day_of(&json!({}));
    }
}
