//! NASA: the picture of the day, news, and who and what is in space or about to launch.
use crate::shared;
use chrono::{DateTime, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const NEWS: &str = "https://www.nasa.gov/news-release/feed/";
const SPACE: &str = "https://ll.thespacedevs.com/2.2.0";
/// The space data service allows about 15 requests an hour without an account.
const SPACE_AGE: i64 = 900;
const ARTICLE: usize = 20_000;

// ---------------------------------------------------------------- text formats

/// Replaces the HTML entities that feeds use.
pub fn entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(end, _)| end);
        match end.and_then(|end| Some((entity(&rest[1..end])?, end))) {
            Some((plain, end)) => {
                out.push(plain);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| !c.is_control() || *c == '\n');
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "hellip" => '…',
        "deg" => '°',
        "eacute" => 'é',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        _ => return None,
    })
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let start = lower.find(&format!(" {name}="))? + name.len() + 2;
    let value = tag.get(start..)?;
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    value.get(1..)?.split(quote).next()
}

fn address(raw: Option<&str>) -> Option<String> {
    let link = web::safe_link(&entities(raw?))?;
    Some(link.replace('(', "%28").replace(')', "%29"))
}

/// Ends the line so that at least `count` line breaks separate it from what follows.
fn gap(out: &mut String, count: usize) {
    let kept = out.trim_end().len();
    let breaks = out[kept..].matches('\n').count().clamp(count, 2);
    out.truncate(kept);
    if !out.is_empty() {
        out.extend(std::iter::repeat_n('\n', breaks));
    }
}

/// The readable part of an article as Markdown, at most about `limit` bytes.
fn markdown(html: &str, limit: usize) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut open: Vec<(&str, usize, Option<String>)> = vec![];
    let mut at = 0;
    while at < html.len() && out.len() < limit {
        let start = html[at..].find('<').map_or(html.len(), |n| at + n);
        let words = entities(&html[at..start]);
        for (index, word) in words.split_whitespace().enumerate() {
            let spaced = index > 0 || words.starts_with(char::is_whitespace);
            if spaced && !out.is_empty() && !out.ends_with(char::is_whitespace) {
                out.push(' ');
            }
            out.push_str(&ui::escape_markdown(word));
        }
        if words.ends_with(char::is_whitespace) && !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        if start >= html.len() {
            break;
        }
        if lower[start..].starts_with("<!--") {
            at = lower[start..].find("-->").map_or(html.len(), |n| start + n + 3);
            continue;
        }
        let end = lower[start..].find('>').map_or(html.len(), |n| start + n + 1);
        let tag = &html[start..end];
        let name: String = lower[start + 1..end].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '/').collect();
        at = end;
        match name.trim_end_matches('/') {
            skip @ ("script" | "style" | "svg" | "nav" | "button" | "noscript" | "form" | "iframe" | "video") => {
                let close = format!("</{skip}");
                at = lower[end..].find(&close).map_or(html.len(), |n| end + n);
                at = lower[at..].find('>').map_or(html.len(), |n| at + n + 1);
            }
            "p" | "/p" | "div" | "/div" | "figure" | "/figure" | "ul" | "ol" | "/ul" | "/ol" | "blockquote" | "/blockquote" | "table"
            | "/table" | "hr" | "/h1" | "/h2" | "/h3" | "/h4" | "/h5" | "/h6" => gap(&mut out, 2),
            "h1" | "h2" | "h3" => {
                gap(&mut out, 2);
                out.push_str("### ");
            }
            "h4" | "h5" | "h6" => {
                gap(&mut out, 2);
                out.push_str("#### ");
            }
            "br" | "tr" | "/tr" => gap(&mut out, 1),
            "li" => {
                gap(&mut out, 1);
                out.push_str("- ");
            }
            "img" => {
                if let Some(link) = address(attribute(tag, "src")).filter(|link| link.starts_with("https://")) {
                    let alt = ui::escape_markdown(&ui::clean_line(&entities(attribute(tag, "alt").unwrap_or_default()), 200));
                    gap(&mut out, 2);
                    out.push_str(&format!("![{alt}]({link})\n\n"));
                }
            }
            "a" => open.push(("a", out.len(), address(attribute(tag, "href")))),
            "strong" | "b" => open.push(("b", out.len(), None)),
            "em" | "i" => open.push(("i", out.len(), None)),
            close @ ("/a" | "/strong" | "/b" | "/em" | "/i") => {
                let kind = match close {
                    "/a" => "a",
                    "/em" | "/i" => "i",
                    _ => "b",
                };
                if open.last().is_some_and(|(top, ..)| *top == kind) {
                    if let Some((_, from, link)) = open.pop() {
                        wrap(&mut out, from, kind, link.as_deref());
                    }
                }
            }
            _ => {}
        }
    }
    let cut = out.len() >= limit;
    let mut out = ui::bounded(out.trim(), limit + 2000);
    if cut {
        out.push_str(" …\n\nThe article continues on nasa.gov.");
    }
    out
}

/// Turns the text from `from` on into a link or emphasised text.
fn wrap(out: &mut String, from: usize, kind: &str, link: Option<&str>) {
    let Some(inner) = out.get(from..).map(str::to_owned) else { return };
    let text = inner.trim();
    if text.is_empty() || text.contains('\n') || text.starts_with("![") {
        return;
    }
    let (before, after) = (inner.starts_with(' '), inner.ends_with(' '));
    let made = match (kind, link) {
        ("a", Some(link)) => format!("[{text}]({link})"),
        ("a", None) => return,
        ("i", _) => format!("*{text}*"),
        _ => format!("**{text}**"),
    };
    out.truncate(from);
    out.push_str(if before { " " } else { "" });
    out.push_str(&made);
    out.push_str(if after { " " } else { "" });
}

/// The text of the first `<name>` element of a feed entry.
fn element(xml: &str, name: &str) -> String {
    let inner = || {
        let start = xml.find(&format!("<{name}"))?;
        let body = xml.get(start..)?.split_once('>')?.1;
        body.split_once(&format!("</{name}>")).map(|(text, _)| text.trim())
    };
    let raw = inner().unwrap_or_default();
    match raw.strip_prefix("<![CDATA[") {
        Some(data) => data.trim_end_matches("]]>").to_owned(),
        None => entities(raw),
    }
}

fn articles(xml: &str) -> Vec<Value> {
    let mut found: Vec<Value> = xml
        .split("<item>")
        .skip(1)
        .filter_map(|item| {
            let title = ui::clean_line(&entities(&element(item, "title")), 300);
            let link = web::safe_link(&element(item, "link"))?;
            let at = DateTime::parse_from_rfc2822(element(item, "pubDate").trim()).map_or(0, |date| date.timestamp());
            // Articles repeat their title as a heading; the screen shows it already.
            let heading = format!("### {}\n\n", ui::escape_markdown(&title));
            let text = markdown(&element(item, "content:encoded"), ARTICLE).replacen(&heading, "", 1);
            (!title.is_empty()).then(|| json!({"title": title, "link": link, "at": at, "text": text}))
        })
        .take(40)
        .collect();
    found.sort_by_key(|item| std::cmp::Reverse(item["at"].as_i64()));
    found
}

// ---------------------------------------------------------------- space data

/// "P253DT12H37M23S" becomes "253 days, 12 h, 37 min".
fn duration(raw: &str) -> String {
    let mut parts = vec![];
    let mut number = String::new();
    let mut time = false;
    for c in raw.trim_start_matches('P').chars().take(60) {
        match c {
            'T' => time = true,
            '0'..='9' => number.push(c),
            _ => {
                let count = std::mem::take(&mut number);
                let unit = match (c, time) {
                    ('D', _) if count == "1" => "day",
                    ('D', _) => "days",
                    ('H', _) => "h",
                    ('M', true) => "min",
                    _ => continue,
                };
                if !count.trim_start_matches('0').is_empty() {
                    parts.push(format!("{count} {unit}"));
                }
            }
        }
    }
    if parts.is_empty() && raw.starts_with('P') { "Less than a minute".into() } else { parts.join(", ") }
}

fn flag(nationality: &str) -> &'static str {
    match nationality {
        "American" => "🇺🇸",
        "Russian" => "🇷🇺",
        "Chinese" => "🇨🇳",
        "Japanese" => "🇯🇵",
        "French" => "🇫🇷",
        "German" => "🇩🇪",
        "Italian" => "🇮🇹",
        "British" => "🇬🇧",
        "Canadian" => "🇨🇦",
        "Indian" => "🇮🇳",
        "Danish" => "🇩🇰",
        "Swedish" => "🇸🇪",
        "Kazakh" => "🇰🇿",
        "Emirati" => "🇦🇪",
        "Polish" => "🇵🇱",
        "Hungarian" => "🇭🇺",
        "Turkish" => "🇹🇷",
        "Saudi Arabian" | "Saudi" => "🇸🇦",
        _ => "🌍",
    }
}

fn number(value: &Value) -> String {
    value.as_i64().map(|n| n.to_string()).unwrap_or_default()
}

/// A moment in the service's format, or nothing.
fn moment(value: &Value) -> Value {
    let at = value.as_str().and_then(|text| DateTime::parse_from_rfc3339(text).ok());
    at.map_or(Value::Null, |at| json!({"at": at.timestamp()}))
}

/// One list row: `labels` hold a title and either text or a moment.
fn row(command: &str, raw: &Value) -> Option<Value> {
    let name = ui::clean_line(ui::text(raw, "name"), 200);
    if name.is_empty() {
        return None;
    }
    let text = |value: &Value| json!(ui::clean_line(value.as_str().unwrap_or_default(), 300));
    let (title, image, body, labels) = match command {
        "astronauts" => {
            let nationality = ui::clean_line(ui::text(raw, "nationality"), 60);
            let age = [number(&raw["age"]), ui::clean_line(ui::text(raw, "date_of_birth"), 20)].map(|part| part.trim().to_owned());
            let age = match &age {
                [years, born] if !years.is_empty() && !born.is_empty() => format!("{years}, born {born}"),
                [years, born] => format!("{years}{born}"),
            };
            (
                format!("{name} {}", flag(&nationality)),
                &raw["profile_image_thumbnail"],
                &raw["bio"],
                json!([
                    ["Name", name],
                    ["Time in space", duration(ui::text(raw, "time_in_space"))],
                    ["Age", age],
                    ["Nationality", nationality],
                    ["Agency", text(&raw["agency"]["name"])],
                    ["Flights", number(&raw["flights_count"])],
                    ["Landings", number(&raw["landings_count"])],
                    ["Spacewalks", number(&raw["spacewalks_count"])],
                    ["First flight", moment(&raw["first_flight"])],
                    ["Last flight", moment(&raw["last_flight"])],
                ]),
            )
        }
        "spacecrafts" => {
            let config = &raw["spacecraft_config"];
            (
                name.clone(),
                &config["image_url"],
                &raw["description"],
                json!([
                    ["Name", name],
                    ["Time in space", duration(ui::text(raw, "time_in_space"))],
                    ["Type", text(&config["type"]["name"])],
                    ["Agency", text(&config["agency"]["name"])],
                    ["Flights", number(&raw["flights_count"])],
                    ["Landings", number(&raw["mission_ends_count"])],
                ]),
            )
        }
        _ => (
            name.clone(),
            &raw["image"],
            &raw["mission"]["description"],
            json!([
                ["Name", name],
                ["Status", text(&raw["status"]["abbrev"])],
                ["Window start", moment(&raw["window_start"])],
                ["Window end", moment(&raw["window_end"])],
                ["Launch agency", text(&raw["launch_service_provider"]["name"])],
                ["Launch pad", text(&raw["pad"]["location"]["name"])],
                ["Webcast live", if raw["webcast_live"] == true { "Yes" } else { "No" }],
            ]),
        ),
    };
    Some(json!({
        "title": title,
        "name": name,
        "image": address(image.as_str()).filter(|link| link.starts_with("https://")),
        "text": ui::bounded(body.as_str().unwrap_or_default(), 4000),
        "labels": labels,
        "wiki": web::safe_link(ui::text(raw, "wiki")),
        "at": moment(&raw["net"])["at"],
    }))
}

async fn space(command: &str) -> Result<Value, String> {
    let path = match command {
        "astronauts" => "astronaut/?in_space=true&limit=100",
        "spacecrafts" => "spacecraft/?in_space=true&limit=100",
        _ => "launch/upcoming/?limit=100",
    };
    let reply = web::Request::get(format!("{SPACE}/{path}")).header("Accept", "application/json").follow().limit(12 * 1024 * 1024);
    let reply = reply.send().await?;
    if reply.status == 429 {
        return Err("The space data service allows only a few requests an hour. Try again later.".into());
    }
    let data = reply.success()?.json()?;
    let rows = data["results"].as_array().ok_or("The space data service answered in a new format")?;
    Ok(rows.iter().filter_map(|raw| row(command, raw)).collect())
}

fn when(at: i64) -> String {
    let date = DateTime::from_timestamp(at, 0).map(|date| date.format("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_default();
    format!("{date} ({})", shared::relative(at, shared::now()))
}

// ---------------------------------------------------------------- screens

fn space_item(view: &mut View, index: usize, item: &Value, refresh: &str) -> Value {
    let labels: Vec<(&str, String)> = shared::list(&item["labels"])
        .iter()
        .filter_map(|pair| {
            let text = pair[1]["at"].as_i64().map(when).or_else(|| pair[1].as_str().map(str::to_owned))?;
            Some((pair[0].as_str()?, text))
        })
        .collect();
    let mut body = String::new();
    if let Some(link) = item["image"].as_str() {
        body = format!("![{}]({link})\n\n", ui::escape_markdown(ui::text(item, "name")));
    }
    body.push_str(&ui::escape_markdown(ui::text(item, "text")));
    let mut ids = vec![];
    if let Some(link) = item["wiki"].as_str() {
        ids.push(view.action("Open Wikipedia Article", "open", link));
    }
    ids.push(view.action("Copy Name", "copy", ui::text(item, "name")));
    ids.push(refresh.to_owned());
    let soon = item["at"].as_i64().map(|at| shared::relative(at, shared::now()));
    let mut row = ui::list_item(&format!("item-{index}"), ui::text(item, "title"), "", soon.as_deref(), ids);
    let mut detail = ui::node("List.Item.Detail", json!({"markdown": body}), vec![]);
    detail["metadata"] = shared::labels("List.Item.Detail", &labels);
    row["children"] = json!([detail]);
    row
}

async fn space_list(ctx: &ExtensionContext, command: &str, state: &mut Value, force: bool) -> CoreResult {
    let (title, empty) = match command {
        "astronauts" => ("Astronauts in Space", "Nobody is listed as being in space right now"),
        "spacecrafts" => ("Spacecraft in Space", "No spacecraft is listed as being in space right now"),
        _ => ("Upcoming Launches", "No launches are listed right now"),
    };
    let found = shared::cached(ctx, command, SPACE_AGE, force, space(command)).await;
    let mut view = View::default();
    let rows = match &found {
        Err(reason) => vec![shared::nothing(&mut view, false, "Could not load the list", reason, vec![])],
        Ok(all) if shared::list(&all.data).is_empty() => vec![shared::nothing(&mut view, false, empty, "", vec![])],
        Ok(all) => {
            let refresh = view.action("Refresh", "refresh", Value::Null);
            let items = shared::list(&all.data);
            let rows = items.iter().enumerate().map(|(index, item)| space_item(&mut view, index, item, &refresh)).collect();
            let note = all.note.as_deref().map(|note| format!(" · {note}")).unwrap_or_default();
            vec![ui::section(&format!("{} {title}{note}", items.len()), rows)]
        }
    };
    let showing = found.is_ok_and(|all| !shared::list(&all.data).is_empty());
    let root = ui::node("List", json!({"isShowingDetail": showing, "searchBarPlaceholder": "Filter by name"}), rows);
    Ok(shared::finish(view, state, title, root))
}

async fn news(ctx: &ExtensionContext, state: &mut Value, force: bool) -> CoreResult {
    let found = shared::cached(ctx, "news", 900, force, async {
        let feed = web::Request::get(NEWS).follow().send().await?.success()?.text();
        if !feed.contains("<rss") && !feed.contains("<channel") {
            return Err("NASA answered in a new format".into());
        }
        Ok(json!(articles(&feed)))
    })
    .await;
    let mut view = View::default();
    let rows: Vec<Value> = match &found {
        Err(reason) => vec![shared::nothing(&mut view, false, "Could not load the news", reason, vec![])],
        Ok(all) if shared::list(&all.data).is_empty() => vec![shared::nothing(&mut view, false, "No news right now", "", vec![])],
        Ok(all) => {
            let refresh = view.action("Refresh", "refresh", Value::Null);
            let items = shared::list(&all.data).iter().enumerate().map(|(index, item)| {
                let link = ui::text(item, "link");
                let ids = vec![view.action("View on nasa.gov", "open", link), view.action("Copy Link", "copy", link), refresh.clone()];
                let at = item["at"].as_i64().filter(|at| *at > 0).map(|at| shared::relative(at, shared::now()));
                let title = ui::text(item, "title");
                let mut row = ui::list_item(&format!("news-{index}"), title, "", at.as_deref(), ids);
                let text = format!("# {}\n\n{}", ui::escape_markdown(title), ui::text(item, "text"));
                row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": text}), vec![])]);
                row
            });
            let items = items.collect();
            vec![ui::section(all.note.as_deref().unwrap_or("Latest"), items)]
        }
    };
    let showing = found.is_ok_and(|all| !shared::list(&all.data).is_empty());
    let root = ui::node("List", json!({"isShowingDetail": showing, "searchBarPlaceholder": "Filter news"}), rows);
    Ok(shared::finish(view, state, "NASA News", root))
}

fn day(data: &Value) -> Result<Value, String> {
    let title = ui::clean_line(ui::text(data, "title"), 300);
    if title.is_empty() {
        return Err("NASA answered in a new format".into());
    }
    let https = |key: &str| address(data[key].as_str()).map(|link| link.replacen("http://", "https://", 1));
    Ok(json!({
        "title": title,
        "date": ui::clean_line(ui::text(data, "date"), 20),
        "text": ui::bounded(ui::text(data, "explanation"), 10_000),
        "copyright": ui::clean_line(ui::text(data, "copyright"), 200),
        "kind": ui::clean_line(ui::text(data, "media_type"), 20),
        "link": https("url"),
        "large": https("hdurl"),
    }))
}

async fn picture_of_the_day(ctx: &ExtensionContext, payload: &Value, state: &mut Value, force: bool) -> CoreResult {
    let title = "Astronomy Picture of the Day";
    let mut view = View::default();
    let key = ui::text(&payload["preferences"], "apiKey").trim();
    if key.is_empty() {
        let get = view.action("Get a Free Key", "open", "https://api.nasa.gov");
        let empty = shared::nothing(
            &mut view,
            false,
            "A NASA API key is needed",
            "Get a free key at api.nasa.gov and enter it in the extension settings.",
            vec![get],
        );
        return Ok(shared::finish(view, state, title, ui::node("List", json!({}), vec![empty])));
    }
    let found = shared::cached(ctx, "apod", 1800, force, async {
        // The key goes in a header, so no address contains it.
        let request = web::Request::get("https://api.nasa.gov/planetary/apod").header("X-Api-Key", key).timeout(18);
        let reply = request.send().await?;
        if matches!(reply.status, 401 | 403) {
            return Err("NASA rejected the API key. Check it in the extension settings.".into());
        }
        day(&reply.success()?.json()?)
    })
    .await;
    let picture = match found {
        Err(reason) => {
            let site = view.action("Open the APOD Site", "open", "https://apod.nasa.gov/apod/astropix.html");
            let empty = shared::nothing(&mut view, false, "Could not load the picture", &reason, vec![site]);
            return Ok(shared::finish(view, state, title, ui::node("List", json!({}), vec![empty])));
        }
        Ok(found) => found,
    };
    let (data, note) = (picture.data, picture.note.unwrap_or_default());
    let name = ui::escape_markdown(ui::text(&data, "title"));
    let page = NaiveDate::parse_from_str(ui::text(&data, "date"), "%Y-%m-%d").map_or_else(
        |_| "https://apod.nasa.gov/apod/astropix.html".to_owned(),
        |date| format!("https://apod.nasa.gov/apod/ap{}.html", date.format("%y%m%d")),
    );
    let mut ids = vec![view.action("Read More", "open", page)];
    let link = data["link"].as_str();
    let media = match link {
        Some(link) if data["kind"] == "image" => {
            ids.push(view.action("Open Full Size Image", "open", data["large"].as_str().unwrap_or(link)));
            ids.push(view.action("Copy Image", "copy-image", link));
            ids.push(view.action("Copy Image Link", "copy", data["large"].as_str().unwrap_or(link)));
            format!("![{name}]({link})")
        }
        Some(link) => {
            ids.push(view.action("Watch the Video", "open", link));
            format!("Today's entry is a video: [watch it]({link})")
        }
        None => "Today's entry has no picture. Choose Read More to see it on the site.".into(),
    };
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let text = ui::escape_markdown(ui::text(&data, "text"));
    let mut root = ui::node("Detail", json!({"markdown": format!("# {name}\n\n{media}\n\n{text}"), "actionIds": ids}), vec![]);
    let labels = [("Date", ui::text(&data, "date").into()), ("Copyright", ui::text(&data, "copyright").into()), ("Note", note)];
    root["metadata"] = shared::labels("Detail", &labels);
    Ok(shared::finish(view, state, title, root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        "extension:run-command" | "extension:refresh-session" => {}
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            if verb == "copy-image" {
                let bytes = shared::picture(data.as_str().unwrap_or_default()).await?;
                return Ok(ui::hud(shared::copy_picture(ctx, bytes).await?));
            }
            force = verb == "refresh";
        }
        _ => return Ok(sdk::unchanged()),
    }
    match command {
        "apod" => picture_of_the_day(ctx, payload, state, force).await,
        "news" => news(ctx, state, force).await,
        "astronauts" | "spacecrafts" | "launches" => space_list(ctx, command, state, force).await,
        _ => Err("Unknown command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn articles_become_readable_markdown() {
        let html = "<!-- x --><style>p{}</style><p>Hello <strong>big </strong>world &amp; <a href=\"https://a.b/c_(d)\">link</a>.</p>\
            <script>alert('<p>')</script><h2>Next*</h2><ul><li>One</li><li>Два 🚀</li></ul>\
            <img src='https://x.y/z.jpg' alt='A [b]'><a href=\"javascript:alert(1)\">bad</a>";
        assert_eq!(
            markdown(html, 5000),
            "Hello **big** world \\& [link](https://a.b/c_%28d%29)\\.\n\n### Next\\*\n\n- One\n- Два 🚀\n\n![A \\[b\\]](https://x.y/z.jpg)\n\nbad"
        );
    }

    #[test]
    fn broken_or_huge_articles_do_no_harm() {
        for html in ["<", "<p", "<!--", "<script>", "</a></b>", "<a href=\"https://a.b\">x", "&#99999999999; & &bogus;", "ж<b>ж", "<b><p>x</b>"] {
            markdown(html, 100);
        }
        let long = markdown(&"<p>слово</p>".repeat(20_000), 1000);
        assert!(long.len() < 1200 && long.contains("continues on nasa"));
        assert_eq!(entities("&#x1F680; &lt;b&gt; &rsquo; &nope; &"), "🚀 <b> ’ &nope; &");
    }

    #[test]
    fn the_feed_is_read_newest_first() {
        let xml = r"<rss><item><title>Old</title><link>https://n.gov/1</link><pubDate>Mon, 21 Dec 2026 10:00:00 +0000</pubDate></item>
            <item><title><![CDATA[New &#8217;s]]></title><link>https://n.gov/2</link><pubDate>Tue, 22 Dec 2026 10:00:00 +0000</pubDate>
            <content:encoded><![CDATA[<h1>New &#8217;s</h1><p>Text</p>]]></content:encoded></item><item><title>No link</title></item></rss>";
        let found = articles(xml);
        assert_eq!(found.len(), 2);
        assert_eq!((&found[0]["title"], &found[0]["text"]), (&json!("New ’s"), &json!("Text")));
        assert!(articles("<html>").is_empty());
    }

    #[test]
    fn durations_read_naturally() {
        for (raw, expected) in [
            ("P253DT12H37M23S", "253 days, 12 h, 37 min"),
            ("P1D", "1 day"),
            ("P0D", "Less than a minute"),
            ("PT5M", "5 min"),
            ("", ""),
            ("soon", ""),
        ] {
            assert_eq!(duration(raw), expected, "{raw}");
        }
    }

    #[test]
    fn sparse_records_still_make_a_row() {
        let person = row("astronauts", &json!({"name": "Ада", "age": null, "nationality": "Danish", "first_flight": "2020-05-30T19:22:45Z"})).unwrap();
        assert_eq!((&person["title"], &person["labels"][2][1]), (&json!("Ада 🇩🇰"), &json!("")));
        assert_eq!(person["labels"][8][1], json!({"at": 1_590_866_565}));
        let launch = row("launches", &json!({"name": "X | Y", "mission": null, "net": "2030-01-01T00:00:00Z", "webcast_live": true})).unwrap();
        assert_eq!((&launch["text"], &launch["labels"][6][1]), (&json!(""), &json!("Yes")));
        assert_eq!(launch["at"], 1_893_456_000);
        assert!(row("launches", &json!({"name": null})).is_none());
        assert!(row("spacecrafts", &json!([])).is_none());
    }

    #[test]
    fn a_video_day_keeps_its_link() {
        let video = day(&json!({"title": "T", "media_type": "video", "url": "http://www.youtube.com/embed/x"})).unwrap();
        assert_eq!((&video["link"], &video["large"]), (&json!("https://www.youtube.com/embed/x"), &Value::Null));
        assert!(day(&json!({})).is_err());
    }
}
