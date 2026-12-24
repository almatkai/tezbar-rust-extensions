//! News about the place the internet connection is in, from the public search page of Bing News.
use crate::{markup::{Doc, ROOT}, shared::{self, Board, ACTION, REFRESH, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Request}};

const STORE: &str = "ignored-sources";
const TOPICS: &[(&str, &str)] = &[
    ("", "All"),
    ("Sport", "Sport"),
    ("Economy", "Economy"),
    ("Health", "Health"),
    ("Crypto", "Crypto"),
    ("Technology", "Technology"),
    ("Planet", "Planet"),
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            let ignored = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            *state = json!({"topic": "", "ignored": shared::list(&ignored["names"])});
        }
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) => match verb.as_str() {
                "refresh" => {}
                "topic" => {
                    let topic = shared::chosen(payload);
                    if !TOPICS.iter().any(|(value, _)| *value == topic) || topic == ui::text(state, "topic") {
                        return Ok(draw(state));
                    }
                    *state = json!({"topic": topic, "ignored": state["ignored"], "place": state["place"]});
                }
                "ignored" | "back" => {
                    state["managing"] = json!(verb == "ignored");
                    return Ok(draw(state));
                }
                "ignore" | "allow" | "allow-all" => return change(ctx, state, verb, data).await,
                _ => return shared::common(ctx, &verb, &data).await,
            },
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = load(state).await;
    shared::keep(state, loaded)?;
    Ok(draw(state))
}

async fn change(ctx: &ExtensionContext, state: &mut Value, verb: String, name: Value) -> CoreResult {
    sdk::update_store(ctx, STORE, move |saved| {
        let mut names = shared::list(&saved["names"]).to_vec();
        names.retain(|known| verb != "allow-all" && *known != name);
        if verb == "ignore" {
            names.push(name);
        }
        saved["names"] = json!(names);
        Ok(())
    })
    .await?;
    state["ignored"] = json!(shared::list(&sdk::read_store(ctx, STORE).await?["names"]));
    Ok(draw(state))
}

async fn load(state: &mut Value) -> Result<Value, String> {
    if shared::list(&state["place"]).is_empty() {
        let page = shared::public(Request::get("https://ipaddress.my").follow().send().await?)?;
        let place = place(&page.text());
        if place.is_empty() {
            return Err("Could not find out which country you are in".into());
        }
        state["place"] = json!(place);
    }
    let place: Vec<String> = shared::list(&state["place"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let mut found = search(&place, ui::text(state, "topic")).await?;
    let mut area = place.as_slice();
    if shared::list(&found).is_empty() && place.len() > 1 {
        // Bing often knows nothing about a region, but always something about its country.
        area = &place[..1];
        found = search(area, ui::text(state, "topic")).await?;
    }
    state["area"] = json!(area);
    Ok(found)
}

async fn search(place: &[String], topic: &str) -> Result<Value, String> {
    let words = place.iter().map(String::as_str).chain([topic]);
    let search: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    let url = format!("https://www.bing.com/news/search?q={}&setlang=en", sdk::encode_component(&search.join(" ")));
    let page = Request::get(url).header("Accept-Language", "en").follow().send().await?;
    news(&shared::public(page)?.text(), shared::now())
}

/// Country and state from the first table rows that name them.
fn place(html: &str) -> Vec<String> {
    let doc = Doc::html(html);
    let rows: Vec<_> = doc.below(ROOT).into_iter().filter(|id| doc.name(*id) == "tr").collect();
    let value = |label: &str| {
        rows.iter().find_map(|row| {
            let cells: Vec<_> = doc.below(*row).into_iter().filter(|id| doc.name(*id) == "td").collect();
            let named = doc.text(*cells.first()?).trim_end_matches(':').eq_ignore_ascii_case(label);
            let text = ui::clean_line(&doc.text(*cells.last().filter(|_| cells.len() > 1)?), 100);
            (named && text.chars().any(char::is_alphabetic)).then_some(text)
        })
    };
    ["Country", "State"].into_iter().filter_map(value).collect()
}

fn news(html: &str, now: i64) -> Result<Value, String> {
    let doc = Doc::html(html);
    let below = doc.below(ROOT);
    let cards: Vec<_> = below.iter().copied().filter(|id| doc.has_class(*id, "news-card")).collect();
    if cards.is_empty() && !below.iter().any(|id| doc.name(*id) == "body") {
        return Err("Bing News did not return a page".into());
    }
    let mut news: Vec<_> = cards.into_iter().take(shared::PAGE).map(|card| story(&doc, card, now)).collect();
    // The sort keeps the order of Bing for the same age. Unknown ages come last.
    news.sort_by_key(|story| std::cmp::Reverse(story["published"].as_i64()));
    Ok(json!(news))
}

fn story(doc: &Doc, card: usize, now: i64) -> Value {
    let part = |class: &str| doc.first(card, |id| doc.has_class(id, class));
    let source = part("source");
    let author = source.and_then(|id| doc.first(id, |id| doc.name(id) == "a"));
    let age = source.and_then(|id| doc.below(id).into_iter().rfind(|id| doc.name(*id) == "span"));
    let title = doc.first(card, |id| doc.name(id) == "a" && doc.has_class(id, "title"));
    let minutes = age.and_then(|id| minutes(&doc.text(id)));
    json!({
        "title": ui::clean_line(&title.map(|id| doc.text(id)).unwrap_or_default(), 1000),
        "link": web::safe_link(doc.attr(card, "url")).unwrap_or_default(),
        "source": ui::clean_line(&author.map(|id| doc.text(id)).unwrap_or_default(), 200),
        "published": minutes.map_or(0, |minutes| now - minutes * 60_000),
        "summary": ui::escape_markdown(&ui::clean_line(&part("snippet").map(|id| doc.text(id)).unwrap_or_default(), 4000)),
    })
}

/// The age as Bing writes it: `5m`, `9h`, `1d`, `2 mon`, or `9 hours ago`.
fn minutes(text: &str) -> Option<i64> {
    let text = text.trim().to_ascii_lowercase();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let (number, unit) = text.split_at_checked(digits)?;
    let unit = match unit.trim() {
        unit if unit.starts_with("mo") => 30 * 24 * 60,
        unit if unit.starts_with('m') => 1,
        unit if unit.starts_with('h') => 60,
        unit if unit.starts_with('d') => 24 * 60,
        unit if unit.starts_with('w') => 7 * 24 * 60,
        unit if unit.starts_with('y') => 365 * 24 * 60,
        _ => return None,
    };
    number.parse::<i64>().ok().filter(|number| *number < 10_000).map(|number| number * unit)
}

fn source_actions(view: &mut View, item: &Value) -> Vec<String> {
    let source = ui::text(item, "source");
    let mut ids = vec![];
    if !source.is_empty() {
        ids.push(view.action(&format!("Ignore “{}”", shared::shorten(source, 40)), "ignore", source));
    }
    ids.push(view.action("Show Ignored Sources", "ignored", Value::Null));
    ids
}

fn draw(state: &mut Value) -> Value {
    if state["managing"] == true {
        return manage(state);
    }
    let mut view = View::default();
    let menu = view.dropdown("Topic", ui::text(state, "topic"), "topic", TOPICS.iter().copied());
    let place: Vec<_> = shared::list(&state["area"]).iter().rev().filter_map(Value::as_str).collect();
    let title = if place.is_empty() { "Latest Local News".into() } else { format!("News for {}", place.join(", ")) };
    let look = Board {
        title: &title,
        placeholder: "Filter news",
        icon: "🗞️",
        failed: "Could not load the news",
        empty: ("No news", "Bing found nothing for this topic, or you ignore all of its sources."),
        menu: Some(menu),
        extra: Some(source_actions),
        ..Board::default()
    };
    let (news, ignored) = (state["data"].take(), state["ignored"].take());
    let wanted = |item: &&Value| !shared::list(&ignored).contains(&item["source"]);
    let reply = shared::board(state, view, look, &shared::list(&news).iter().filter(wanted).collect::<Vec<_>>());
    state["data"] = news;
    state["ignored"] = ignored;
    reply
}

fn manage(state: &mut Value) -> Value {
    let mut view = View::default();
    let back = shared::back(&mut view);
    let ignored = state["ignored"].take();
    let mut rows = vec![];
    if shared::list(&ignored).is_empty() {
        rows.push(ui::empty("List.EmptyView", "No ignored sources", "Use the action “Ignore” on an article to hide its source.", &[]));
    } else {
        let all = view.action("Allow All Sources", "allow-all", Value::Null);
        for (index, name) in shared::list(&ignored).iter().enumerate() {
            let allow = view.action("Allow This Source", "allow", name.clone());
            let row = shared::Row::new(format!("i{index}"), "🚫", name.as_str().unwrap_or_default());
            rows.push(row.actions(vec![allow, all.clone()]));
        }
    }
    state["ignored"] = ignored;
    let props = json!({"searchBarPlaceholder": "Filter sources", "backActionId": back});
    view.finish(state, "Ignored Sources", ui::node("List", props, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places() {
        let html = "<table><tr><td>IP:</td><td>1</td></tr></table><table><tr><td>Country:</td><td><a>Kazakhstan</a></td></tr>\
            <tr><td>State:</td><td> Almaty </td></tr></table><table><tr><td>Country:</td><td>Other</td></tr></table>";
        assert_eq!(place(html), ["Kazakhstan", "Almaty"]);
        let bare = "<table><tr><td>Country:</td><td>-</td></tr><tr><td>State:</td></tr></table>";
        assert_eq!(place(bare), Vec::<String>::new());
        assert!(place("🎉").is_empty());
    }

    #[test]
    fn ages() {
        for (text, expected) in [("5m", 5), ("9h", 540), ("1d", 1440), ("2 mon", 86_400), ("3 mins", 3), ("1 hour ago", 60), ("2w", 20_160)] {
            assert_eq!(minutes(text), Some(expected), "{text}");
        }
        for text in ["", "h", "вчера", "🎉", "9", "99999999999999999999d"] {
            assert_eq!(minutes(text), None, "{text}");
        }
    }

    #[test]
    fn cards_are_sorted_by_age() {
        let card = |url: &str, title: &str, age: &str| {
            format!(
                "<div class='news-card x' url='{url}'><a class='title' href='z'>{title}</a><div class='snippet'>S *</div>\
                 <div class='source'><a>Газета</a><span>·</span><span>{age}</span></div></div>"
            )
        };
        let cards = [card("https://e.org/1", "Old", "2d"), card("javascript:x", "?", "soon"), card("https://e.org/2", "Новое 🎉", "3m")];
        let news = news(&format!("<body>{}</body>", cards.concat()), 1_798_027_200_000).unwrap();
        assert_eq!((&news[0]["title"], &news[1]["title"], &news[2]["link"]), (&json!("Новое 🎉"), &json!("Old"), &json!("")));
        assert_eq!((&news[0]["source"], &news[0]["summary"]), (&json!("Газета"), &json!("S \\*")));
        assert!(super::news("", 0).is_err());
    }
}
