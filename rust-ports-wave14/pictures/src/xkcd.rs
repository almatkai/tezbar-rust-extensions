//! xkcd: every comic by title, what you have read, random picks and a history.
use crate::shared;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const SITE: &str = "https://xkcd.com";
const STORE: &str = "xkcd";
const PAGE: usize = 100;
const HISTORY: usize = 100;
/// There is no comic with this number; the address answers "Not Found" on purpose.
const MISSING: u64 = 404;

/// `[number, title, date]` for each comic of the archive page, newest first.
fn archive(html: &str) -> Vec<Value> {
    let mut found: Vec<(u64, Value)> = html
        .split("<a href=\"/")
        .skip(1)
        .filter_map(|part| {
            let (number, rest) = part.split_once("/\"")?;
            let number: u64 = number.parse().ok().filter(|n| *n > 0)?;
            let (attributes, rest) = rest.split_once('>')?;
            let title = ui::clean_line(&crate::nasa::entities(rest.split_once("</a>")?.0), 200);
            let date = attributes.split('"').nth(1).unwrap_or_default();
            (!title.is_empty()).then(|| (number, json!([number, title, ui::clean_line(date, 20)])))
        })
        .collect();
    found.sort_by_key(|(number, _)| std::cmp::Reverse(*number));
    found.dedup_by_key(|(number, _)| *number);
    found.into_iter().map(|(_, row)| row).collect()
}

/// All comics. Without the archive page the numbers are still known, only the titles are not.
async fn comics(ctx: &ExtensionContext, force: bool) -> Result<shared::Cached, String> {
    shared::cached(ctx, "archive", 3600, force, async {
        let page = web::Request::get(format!("{SITE}/archive/")).follow().send().await.and_then(web::Reply::success);
        let rows = page.map(|reply| archive(&reply.text())).unwrap_or_default();
        if !rows.is_empty() {
            return Ok(json!(rows));
        }
        let latest = web::Request::get(format!("{SITE}/info.0.json")).json().await?;
        let latest = latest["num"].as_u64().filter(|n| (1..100_000).contains(n)).ok_or("xkcd answered in a new format")?;
        let rows: Vec<Value> = (1..=latest).rev().filter(|n| *n != MISSING).map(|n| json!([n, format!("Comic #{n}"), ""])).collect();
        Ok(json!(rows))
    })
    .await
}

fn numbers(value: &Value) -> BTreeSet<u64> {
    shared::list(value).iter().filter_map(Value::as_u64).collect()
}

/// Comics whose number starts with the query or whose title has all its words.
fn matching<'a>(rows: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.trim().trim_start_matches('#').to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            let title = row[1].as_str().unwrap_or_default().to_lowercase();
            let number = row[0].as_u64().unwrap_or_default().to_string();
            number.starts_with(&query) || words.iter().all(|word| title.contains(word))
        })
        .collect();
    // An exact number comes first.
    found.sort_by_key(|row| row[0].as_u64().map(|n| n.to_string()).as_deref() != Some(query.as_str()));
    found
}

fn links(view: &mut View, number: u64) -> Vec<String> {
    vec![
        view.action("Open in Browser", "open", format!("{SITE}/{number}/")),
        view.action("Open in Explain xkcd", "open", format!("https://www.explainxkcd.com/wiki/index.php/{number}")),
        view.action("Copy Link", "copy", format!("{SITE}/{number}/")),
    ]
}

async fn list(ctx: &ExtensionContext, state: &mut Value, force: bool) -> CoreResult {
    state["screen"] = json!("list");
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let found = comics(ctx, force).await;
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let read = numbers(&saved["read"]);
    let mut children = vec![];
    let mut more = false;
    match &found {
        Err(reason) => children.push(shared::nothing(&mut view, false, "Could not load the comics", reason, vec![])),
        Ok(all) => {
            let rows = shared::list(&all.data);
            let history = view.action("View History", "history", Value::Null);
            let refresh = view.action("Refresh", "refresh", Value::Null);
            if query.trim().is_empty() {
                children.push(commands(&mut view, rows, &saved, &read, [&history, &refresh]));
            }
            let matches = matching(rows, &query);
            let shown = state["shown"].as_u64().unwrap_or(PAGE as u64) as usize;
            more = matches.len() > shown;
            let items: Vec<Value> = matches
                .iter()
                .take(shown)
                .map(|row| {
                    let number = row[0].as_u64().unwrap_or_default();
                    let seen = read.contains(&number);
                    let mut ids = vec![view.action("Show Comic", "comic", number)];
                    ids.extend(links(&mut view, number));
                    ids.push(match seen {
                        true => view.action("Mark as Unread", "unread", number),
                        false => view.action("Mark as Read", "read", number),
                    });
                    ids.extend([history.clone(), refresh.clone()]);
                    let title = row[1].as_str().unwrap_or_default();
                    let accessory = if seen { row[2].as_str().unwrap_or_default() } else { "unread" };
                    ui::list_item(&number.to_string(), title, &format!("#{number}"), Some(accessory), ids)
                })
                .collect();
            if items.is_empty() {
                children = vec![ui::empty("List.EmptyView", "No comics found", "Try a comic number or a word from its title.", &[refresh])];
            } else {
                let known = rows.iter().filter(|row| row[0].as_u64().is_some_and(|n| read.contains(&n))).count();
                let note = all.note.as_deref().map(|note| format!(" · {note}")).unwrap_or_default();
                children.push(ui::section(&format!("xkcd Comics · {known} read out of {}{note}", rows.len()), items));
            }
        }
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search by number or title",
            "__hasServerSearch": true,
            "filtering": false,
            "pagination": {"pageSize": PAGE, "hasMore": more},
        }),
        children,
    );
    Ok(shared::finish(view, state, "xkcd", root))
}

fn commands(view: &mut View, rows: &[Value], saved: &Value, read: &BTreeSet<u64>, shared: [&String; 2]) -> Value {
    let mut picks = vec![];
    if let Some(last) = saved["last"].as_u64() {
        picks.push(("last-viewed", "Last Viewed", format!("Return to comic #{last}"), json!(last)));
    }
    if rows.iter().any(|row| row[0].as_u64().is_some_and(|n| !read.contains(&n))) {
        picks.push(("random-unread", "Random Unread", "A comic you have not read yet".into(), json!("unread")));
    }
    picks.push(("random", "Random", "Any comic".into(), json!("any")));
    if let Some(latest) = rows.first() {
        picks.push(("latest", "Latest", latest[1].as_str().unwrap_or_default().to_owned(), latest[0].clone()));
    }
    let rows = picks
        .into_iter()
        .map(|(id, title, subtitle, target)| {
            let mut ids = vec![view.action("Show Comic", "comic", target.clone())];
            if let Some(number) = target.as_u64() {
                ids.extend(links(view, number));
            }
            ids.extend(shared.map(Clone::clone));
            ui::list_item(id, title, &subtitle, None, ids)
        })
        .collect();
    ui::section("Commands", rows)
}

/// The comic a target means: a number, or a random pick from all or only unread comics.
async fn choose(ctx: &ExtensionContext, target: &Value) -> Result<u64, String> {
    if let Some(number) = target.as_u64() {
        return Ok(number);
    }
    let all = comics(ctx, false).await?;
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let read = if target == "unread" { numbers(&saved["read"]) } else { BTreeSet::new() };
    let left: Vec<u64> = shared::list(&all.data).iter().filter_map(|row| row[0].as_u64()).filter(|n| !read.contains(n)).collect();
    left.get(shared::random(left.len())).copied().ok_or_else(|| "You have read every comic".into())
}

fn parse(data: &Value) -> Option<Value> {
    let number = data["num"].as_u64()?;
    let picture = web::safe_link(ui::text(data, "img")).filter(|link| {
        // Interactive comics have no picture, only the folder address.
        let link = link.to_lowercase();
        link.starts_with("https://") && [".png", ".jpg", ".jpeg", ".gif"].iter().any(|end| link.ends_with(end))
    });
    let date = |part: &str| ui::text(data, part).parse::<u32>().unwrap_or_default();
    let (year, month, day) = (date("year"), date("month"), date("day"));
    Some(json!({
        "number": number,
        "title": ui::clean_line(&crate::nasa::entities(ui::text(data, "title")), 200),
        "alt": ui::clean_line(ui::text(data, "alt"), 2000),
        "image": picture,
        "date": if year > 0 { format!("{year}-{month:02}-{day:02}") } else { String::new() },
    }))
}

async fn open(ctx: &ExtensionContext, state: &mut Value, target: &Value) -> CoreResult {
    let number = choose(ctx, target).await?;
    let data = web::Request::get(format!("{SITE}/{number}/info.0.json")).json().await?;
    let comic = parse(&data).ok_or("xkcd answered in a new format")?;
    sdk::update_store(ctx, STORE, move |store| {
        mark(store, number, true);
        store["last"] = json!(number);
        let mut history = shared::list(&store["history"]).to_vec();
        history.retain(|entry| entry["number"] != number);
        history.insert(0, json!({"number": number, "at": shared::now()}));
        history.truncate(HISTORY);
        store["history"] = json!(history);
        Ok(())
    })
    .await?;
    if state["screen"] != "comic" {
        state["from"] = state["screen"].clone();
    }
    state["screen"] = json!("comic");
    state["comic"] = comic;
    comic_view(ctx, state).await
}

async fn comic_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let comic = state["comic"].clone();
    let number = comic["number"].as_u64().unwrap_or(1);
    let latest = comics(ctx, false).await.ok().and_then(|all| all.data[0][0].as_u64()).unwrap_or(number);
    let mut view = View::default();
    let mut ids = vec![];
    let step = |number: u64, next: bool| match (number, next) {
        (n, true) if n + 1 == MISSING => MISSING + 1,
        (n, false) if n == MISSING + 1 => MISSING - 1,
        (n, true) => n + 1,
        (n, false) => n.saturating_sub(1),
    };
    if number > 1 {
        ids.push(view.action("Previous Comic", "comic", step(number, false)));
    }
    if number < latest {
        ids.push(view.action("Next Comic", "comic", step(number, true)));
    }
    ids.push(view.action("Random Unread", "comic", "unread"));
    ids.push(view.action("Random", "comic", "any"));
    ids.extend(links(&mut view, number));
    let title = ui::escape_markdown(ui::text(&comic, "title"));
    let alt = ui::escape_markdown(ui::text(&comic, "alt"));
    let picture = match comic["image"].as_str() {
        Some(link) => {
            ids.push(view.action("Copy Image", "copy-image", link));
            format!("![{title}]({link})")
        }
        None => "This comic is interactive. Choose Open in Browser to see it.".into(),
    };
    ids.push(view.action("Back to List", "back", Value::Null));
    let back = view.callback("back", Value::Null);
    let markdown = format!("# {title} - #{number}\n\n{picture}\n\n{alt}");
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back}), vec![]);
    root["metadata"] = shared::labels("Detail", &[("Number", format!("#{number}")), ("Published", ui::text(&comic, "date").into())]);
    Ok(shared::finish(view, state, "xkcd", root))
}

fn mark(store: &mut Value, number: u64, read: bool) {
    let mut all = numbers(&store["read"]);
    if read { all.insert(number) } else { all.remove(&number) };
    store["read"] = json!(all);
}

async fn history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["screen"] = json!("history");
    let saved = sdk::read_store(ctx, STORE).await?;
    let all = comics(ctx, false).await.map(|all| all.data).unwrap_or_default();
    let mut view = View::default();
    let back = view.callback("back", Value::Null);
    let mut rows: Vec<Value> = shared::list(&saved["history"])
        .iter()
        .filter_map(|entry| {
            let number = entry["number"].as_u64()?;
            let known = shared::list(&all).iter().find(|row| row[0] == number).and_then(|row| row[1].as_str());
            let mut ids = vec![view.action("Show Comic", "comic", number)];
            ids.extend(links(&mut view, number));
            let when = shared::relative(entry["at"].as_i64().unwrap_or_default(), shared::now());
            Some(ui::list_item(&number.to_string(), known.unwrap_or("Comic"), &format!("#{number}"), Some(&when), ids))
        })
        .collect();
    if rows.is_empty() {
        let leave = view.action("Back to List", "back", Value::Null);
        rows.push(ui::empty("List.EmptyView", "No history yet", "Comics you open appear here.", &[leave]));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search history", "backActionId": back}), rows);
    Ok(shared::finish(view, state, "xkcd History", root))
}

async fn draw(ctx: &ExtensionContext, state: &mut Value, force: bool) -> CoreResult {
    match ui::text(state, "screen") {
        "comic" => comic_view(ctx, state).await,
        "history" => history(ctx, state).await,
        _ => list(ctx, state, force).await,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"query": ui::bounded(ui::text(payload, "searchText"), 200)});
            list(ctx, state, false).await
        }
        "extension:search-text-changed" if matches!(ui::text(state, "screen"), "" | "list") => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 200));
            state["shown"] = json!(PAGE);
            list(ctx, state, false).await
        }
        "extension:load-more" if state["screen"] == "list" => {
            state["shown"] = json!(state["shown"].as_u64().unwrap_or(PAGE as u64) + PAGE as u64);
            list(ctx, state, false).await
        }
        "extension:refresh-session" => draw(ctx, state, false).await,
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "comic" => open(ctx, state, &data).await,
                "read" | "unread" => {
                    let (number, read) = (data.as_u64().unwrap_or_default(), verb == "read");
                    sdk::update_store(ctx, STORE, move |store| {
                        mark(store, number, read);
                        Ok(())
                    })
                    .await?;
                    draw(ctx, state, false).await
                }
                "copy-image" => {
                    let bytes = shared::picture(data.as_str().unwrap_or_default()).await?;
                    Ok(ui::hud(shared::copy_picture(ctx, bytes).await?))
                }
                "history" => history(ctx, state).await,
                "back" if state["screen"] == "comic" && state["from"] == "history" => history(ctx, state).await,
                "back" => list(ctx, state, false).await,
                "refresh" => draw(ctx, state, true).await,
                _ => draw(ctx, state, false).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_page_gives_numbers_titles_and_dates() {
        let html = r#"<a href="/about">x</a><a href="/1/" title="2006-1-1">Barrel - Part 1</a><br/>
            <a href="/3341/" title="2026-12-23">Tom &amp; Ада 🚀</a><br/><a href="/3341/" title="x">Again</a>
            <a href="/0/" title="x">Zero</a><a href="/7/" title="broken"#;
        assert_eq!(json!(archive(html)), json!([[3341, "Tom & Ада 🚀", "2026-12-23"], [1, "Barrel - Part 1", "2006-1-1"]]));
        assert!(archive("").is_empty() && archive("<a href=\"/").is_empty());
    }

    #[test]
    fn search_finds_numbers_and_title_words() {
        let rows = [json!([353, "Python", ""]), json!([35, "Sheep", ""]), json!([12, "Pi 35 Equals", ""])];
        let found = |query: &str| matching(&rows, query).iter().filter_map(|r| r[0].as_u64()).collect::<Vec<_>>();
        assert_eq!(found(""), [353, 35, 12]);
        assert_eq!(found("#35"), [35, 353, 12]);
        assert_eq!(found("equals PI"), [12]);
        assert!(found("пи 🥧").is_empty());
        assert!(found(&"x".repeat(100_000)).is_empty());
    }

    #[test]
    fn interactive_comics_have_no_picture() {
        let comic = |img: &str| parse(&json!({"num": 1, "title": "&lt;T&gt;", "img": img, "year": "2006", "month": "1", "day": "9"})).unwrap();
        assert_eq!(comic("https://imgs.xkcd.com/comics/").get("image"), Some(&Value::Null));
        assert_eq!(comic("javascript:x.png")["image"], Value::Null);
        assert_eq!(comic("https://imgs.xkcd.com/comics/a.png")["image"], "https://imgs.xkcd.com/comics/a.png");
        assert_eq!((&comic("")["title"], &comic("")["date"]), (&json!("<T>"), &json!("2006-01-09")));
        assert!(parse(&json!({"num": "1"})).is_none());
    }
}
