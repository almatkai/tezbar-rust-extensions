//! Techmeme: the front page with its related coverage, and the River, which lists the same stories
//! by time.
use crate::{markup::{self, Doc, ROOT}, shared::{self, Row, ACTION, REFRESH, RUN}};
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use serde_json::{json, Value};
use std::time::Duration as Wait;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const HOME: &str = "https://www.techmeme.com/";
const RIVER: &str = "https://www.techmeme.com/river";
/// Links kept per group of related coverage.
const LINKS: usize = 60;
const SOCIAL: [(&str, &str, &str); 4] =
    [("twurl", "x", "X"), ("bsurl", "bluesky", "Bluesky"), ("thurl", "threads", "Threads"), ("mdurl", "mastodon", "Mastodon")];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({"list": if command == "river" { "river" } else { "front" }}),
        REFRESH if !state["story"].is_null() => return Ok(sdk::unchanged()),
        REFRESH => {}
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(command, state)) };
            match verb.as_str() {
                "refresh" => {}
                "list" => {
                    let chosen = shared::chosen(payload);
                    state["list"] = json!(if chosen == "river" { "river" } else { "front" });
                    state["shown"] = Value::Null;
                    if state["error"].is_null() && !state["data"][ui::text(state, "list")].is_null() {
                        return Ok(draw(command, state));
                    }
                    // The other page did not arrive with the first one: try again now.
                }
                "details" | "back" => {
                    state["story"] = data;
                    return Ok(draw(command, state));
                }
                _ => return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged())),
            }
        }
        _ if shared::browse(op, payload, state) => return Ok(draw(command, state)),
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = load(command == "river").await;
    shared::keep(state, loaded)?;
    Ok(draw(command, state))
}

/// Loads both pages at once. The one the command is about has to work; the other one only adds to
/// it and is not waited for much longer.
async fn load(river_first: bool) -> Result<Value, String> {
    let (main, other) = if river_first { (RIVER, HOME) } else { (HOME, RIVER) };
    let (main, other) = (page(main), page(other));
    tokio::pin!(main, other);
    let mut early = None;
    let main = loop {
        tokio::select! {
            result = &mut main => break result?,
            result = &mut other, if early.is_none() => early = Some(result),
        }
    };
    let other = match early {
        Some(result) => result,
        None => tokio::time::timeout(Wait::from_millis(1500), other).await.unwrap_or(Err("Techmeme took too long to answer".into())),
    };
    let missing = other.as_ref().err().cloned();
    let other = other.ok();
    let (mut front, mut river) = if river_first { (other, Some(main)) } else { (Some(main), other) };
    if let (Some(front), Some(river)) = (&mut front, &mut river) {
        combine(front, river);
    }
    Ok(json!({"front": front, "river": river, "missing": missing}))
}

async fn page(url: &str) -> Result<Vec<Value>, String> {
    let reply = shared::public(web::Request::get(url).timeout(20).limit(6 * 1024 * 1024).follow().send().await?)?;
    let river = url == RIVER;
    let read = move || {
        let doc = Doc::html(&reply.text());
        let stories = if river { read_river(&doc) } else { read_front(&doc) };
        if stories.is_empty() { Err("Techmeme's page could not be read. Its layout may have changed.".into()) } else { Ok(stories) }
    };
    tokio::task::spawn_blocking(read).await.map_err(|_| "Reading the page was interrupted")?
}

/// The front page has the coverage and the River has the time.
fn combine(front: &mut [Value], river: &mut [Value]) {
    for story in front {
        let Some(twin) = river.iter_mut().find(|twin| twin["id"] == story["id"]) else { continue };
        story["published"] = twin["published"].clone();
        twin["summary"] = story["summary"].clone();
        twin["groups"] = story["groups"].clone();
    }
}

/// `261223p27`: the day and the number of the story.
fn is_story_id(id: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    id.len() <= 12 && id.split_once('p').is_some_and(|(day, number)| day.len() == 6 && digits(day) && digits(number))
}

fn story(doc: &Doc, item: usize, headline: usize) -> Option<Value> {
    let info = doc.first(item, |id| is_story_id(doc.attr(id, "pml")))?;
    let id = doc.attr(info, "pml");
    let byline = doc.first(item, |id| doc.name(id) == "cite").map(|cite| doc.text(cite)).unwrap_or_default();
    let byline = shared::shorten(byline.trim_end_matches([':', ' ']), 200);
    let title = shared::shorten(&doc.text(headline), 600);
    let url = web::safe_link(doc.attr(headline, "href"))?;
    let mut social = json!({});
    for (attribute, key, _) in SOCIAL {
        if let Some(link) = web::safe_link(doc.attr(info, attribute)) {
            social[key] = json!(link);
        }
    }
    (!title.is_empty()).then(|| {
        json!({
            "id": id,
            "title": title,
            "url": url,
            "byline": byline,
            "publication": byline.rsplit(" / ").next().unwrap_or_default(),
            "summary": "",
            "published": 0,
            "groups": [],
            "social": social,
            "permalink": format!("{HOME}{}/{}#a{id}", &id[..6], &id[6..]),
        })
    })
}

fn read_front(doc: &Doc) -> Vec<Value> {
    let mut stories: Vec<Value> = vec![];
    for cluster in doc.below(ROOT).into_iter().filter(|id| doc.has_class(*id, "clus")) {
        let from = stories.len();
        for item in doc.below(cluster).into_iter().filter(|id| doc.has_class(*id, "item")) {
            let Some(text) = doc.first(item, |id| doc.has_class(id, "ii")) else { continue };
            let strong = doc.first(text, |id| doc.name(id) == "strong");
            let Some(headline) = strong.and_then(|id| doc.first(id, |id| doc.name(id) == "a")) else { continue };
            let Some(mut story) = story(doc, item, headline) else { continue };
            if stories.iter().any(|known| known["id"] == story["id"]) {
                continue;
            }
            let (whole, title) = (doc.text(text), doc.text(headline));
            let rest = whole.split_once(title.as_str()).map(|(_, rest)| rest).unwrap_or_default();
            story["summary"] = json!(shared::shorten(rest.trim_start_matches(['—', '-', ' ']), 1500));
            story["groups"] = json!(groups(doc, item));
            stories.push(story);
        }
        let size = stories.len() - from;
        for (index, story) in stories[from..].iter_mut().enumerate() {
            story["place"] = json!(index + 1);
            story["size"] = json!(size);
        }
    }
    stories
}

/// Related coverage. Every item has a short form (names only) and a long one with headlines.
fn groups(doc: &Doc, item: usize) -> Vec<Value> {
    let id = doc.attr(item, "id");
    let form = |letter: &str| {
        let wanted = id.replacen('i', letter, 1);
        doc.first(item, |id| !wanted.is_empty() && doc.attr(id, "id") == wanted)
    };
    let long = form("p").filter(|id| doc.first(*id, |id| doc.has_class(id, "di")).is_some());
    let Some(root) = long.or_else(|| form("d")) else { return vec![] };
    let mut groups: Vec<(String, Vec<Value>)> = vec![];
    for id in doc.below(root) {
        if doc.has_class(id, "drhed") {
            groups.push((shared::shorten(doc.text(id).trim_end_matches(':'), 60), vec![]));
            continue;
        }
        let found = if doc.has_class(id, "di") {
            coverage(doc, id)
        } else if doc.name(id) == "a" && long.is_none() {
            coverage_name(doc, id)
        } else {
            None
        };
        let Some(link) = found else { continue };
        if groups.is_empty() {
            groups.push(("More".into(), vec![]));
        }
        if let Some((_, links)) = groups.last_mut().filter(|(_, links)| links.len() < LINKS) {
            links.push(link);
        }
    }
    groups.retain(|(_, links)| !links.is_empty());
    groups.into_iter().map(|(title, links)| json!({"title": title, "links": links})).collect()
}

fn coverage(doc: &Doc, row: usize) -> Option<Value> {
    let link = doc.below(row).into_iter().rfind(|id| doc.name(*id) == "a" && !doc.attr(*id, "href").is_empty())?;
    let cite = doc.first(row, |id| doc.name(id) == "cite").map(|cite| doc.text(cite)).unwrap_or_default();
    let words = doc.text(row);
    let title = words.strip_prefix(cite.as_str()).unwrap_or(&words).trim();
    Some(json!({
        "source": shared::shorten(cite.trim_end_matches([':', ' ']), 120),
        "title": shared::shorten(title, 300),
        "url": web::safe_link(doc.attr(link, "href"))?,
    }))
}

fn coverage_name(doc: &Doc, link: usize) -> Option<Value> {
    let name = shared::shorten(&doc.text(link), 120);
    let url = web::safe_link(doc.attr(link, "href"))?;
    (!name.is_empty()).then(|| json!({"source": name, "title": "", "url": url}))
}

fn read_river(doc: &Doc) -> Vec<Value> {
    let mut stories: Vec<Value> = vec![];
    let mut day = None;
    for id in doc.below(ROOT) {
        if doc.name(id) == "h2" {
            day = NaiveDate::parse_from_str(&doc.text(id), "%B %d, %Y").ok().or(day);
        } else if doc.name(id) == "tr" && doc.has_class(id, "ritem") {
            let in_cite = doc.first(id, |id| doc.name(id) == "cite").map(|cite| doc.below(cite)).unwrap_or_default();
            let link = doc.below(id).into_iter().rfind(|id| doc.name(*id) == "a" && !in_cite.contains(id));
            let Some(mut story) = link.and_then(|link| story(doc, id, link)) else { continue };
            let clock = doc.child(id, "td").map(|cell| doc.text(cell)).unwrap_or_default();
            let clock = NaiveTime::parse_from_str(clock.trim_end_matches(['•', ' ']), "%I:%M %p").ok();
            if let (Some(day), Some(clock)) = (day, clock) {
                story["published"] = json!(eastern(day.and_time(clock)));
            }
            if !stories.iter().any(|known| known["id"] == story["id"]) {
                stories.push(story);
            }
        }
    }
    stories
}

/// Techmeme prints New York time. Daylight saving runs from the second Sunday of March to the
/// first Sunday of November, both at two in the morning.
fn eastern(at: NaiveDateTime) -> i64 {
    let change = |month, week| {
        let day = NaiveDate::from_weekday_of_month_opt(at.year(), month, Weekday::Sun, week)?;
        day.and_hms_opt(2, 0, 0)
    };
    let summer = change(3, 2).is_some_and(|start| at >= start) && change(11, 1).is_some_and(|end| at < end);
    at.checked_add_signed(Duration::hours(if summer { 4 } else { 5 })).map_or(0, |at| at.and_utc().timestamp_millis())
}

fn draw(command: &str, state: &mut Value) -> Value {
    let data = state["data"].take();
    let name = ui::text(state, "list").to_owned();
    let stories = shared::list(&data[name.as_str()]);
    let open = shared::list(&data["front"]).iter().chain(shared::list(&data["river"])).find(|s| s["id"] == state["story"]);
    let reply = match open.filter(|_| !state["story"].is_null()) {
        Some(story) => draw_story(state, story),
        None => {
            state["story"] = Value::Null;
            let missing = data["missing"].as_str().filter(|_| data[name.as_str()].is_null());
            draw_list(command, state, stories, missing)
        }
    };
    state["data"] = data;
    reply
}

fn draw_list(command: &str, state: &mut Value, stories: &[Value], missing: Option<&str>) -> Value {
    let mut view = View::default();
    let river = ui::text(state, "list") == "river";
    let query = shared::query(state);
    let found: Vec<_> = stories.iter().filter(|story| finds(&query, story)).collect();
    let limit = shared::shown(state);
    let typed = ui::text(state, "query").trim();
    let search = (!typed.is_empty()).then(|| {
        let url = format!("{HOME}search/query?q={}", sdk::encode_component(typed));
        view.action(&format!("Search Techmeme for \"{}\"", shared::shorten(typed, 40)), "open", url)
    });
    let filled = !found.is_empty();
    let children = if let Some(reason) = state["error"].as_str().or(missing) {
        vec![shared::failed(&mut view, "Could not load Techmeme", reason)]
    } else if filled {
        let mut every: Vec<String> = search.into_iter().collect();
        every.push(shared::refresh(&mut view));
        found.iter().take(limit).map(|story| row(&mut view, story, river, &every)).collect()
    } else {
        let mut ids: Vec<String> = search.into_iter().collect();
        ids.push(shared::refresh(&mut view));
        vec![ui::empty("List.EmptyView", "No matching stories", "Try other words, or search all of Techmeme on its site.", &ids)]
    };
    let mut props = json!({
        "searchBarPlaceholder": if river { "Search the River" } else { "Search the front page" },
        "isShowingDetail": filled,
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": found.len() > limit,
    });
    if command != "river" {
        let options = [("front", "Front Page"), ("river", "River")].into_iter();
        props["searchBarAccessory"] = view.dropdown("Page", if river { "river" } else { "front" }, "list", options);
    }
    view.finish(state, if river { "Techmeme River" } else { "Techmeme" }, ui::node("List", props, children))
}

fn finds(query: &str, story: &Value) -> bool {
    if query.is_empty() {
        return true;
    }
    let mut fields = ["title", "byline", "summary"].map(|key| ui::text(story, key)).to_vec();
    for link in shared::list(&story["groups"]).iter().flat_map(|group| shared::list(&group["links"])) {
        fields.extend([ui::text(link, "source"), ui::text(link, "title")]);
    }
    shared::matches(query, &fields)
}

fn row(view: &mut View, story: &Value, river: bool, every: &[String]) -> Value {
    let field = |key| ui::text(story, key);
    let mut ids = vec![view.action("Show Story Details", "details", field("id"))];
    ids.extend(actions(view, story));
    ids.extend_from_slice(every);
    let part = !river && story["place"].as_u64().is_some_and(|place| place > 1);
    Row::new(field("id"), if part { "↳" } else { "📰" }, field("title"))
        .set("subtitle", field("publication"))
        .note(&shared::ago(story["published"].as_i64().unwrap_or_default()))
        .pane(&markdown(story, 5), &[])
        .actions(ids)
}

fn actions(view: &mut View, story: &Value) -> Vec<String> {
    let field = |key| ui::text(story, key);
    let mut add = |title: &str, verb: &str, text: &str, shortcut: Option<(&str, &[&str])>| {
        let id = view.action(title, verb, text);
        if let Some((key, modifiers)) = shortcut {
            shared::key(view, &id, key, modifiers);
        }
        id
    };
    let mut ids = vec![
        add("Open Story", "open", field("url"), None),
        add("Open Techmeme Permalink", "open", field("permalink"), Some(("return", &["cmd", "shift"]))),
        add("Copy Markdown Link", "copy", &markup::link(field("title"), field("url")), Some(("c", &["cmd"]))),
        add("Copy Story URL", "copy", field("url"), Some(("c", &["cmd", "shift"]))),
        add("Copy Techmeme URL", "copy", field("permalink"), None),
    ];
    for (_, key, name) in SOCIAL {
        if let Some(link) = story["social"][key].as_str() {
            ids.push(add(&format!("Open Techmeme Post on {name}"), "open", link, None));
        }
    }
    ids
}

fn markdown(story: &Value, links: usize) -> String {
    let field = |key| ui::text(story, key);
    let mut out = format!("## {}\n\n", ui::escape_markdown(field("title")));
    if !field("byline").is_empty() {
        out.push_str(&format!("*{}*\n\n", ui::escape_markdown(field("byline"))));
    }
    if !field("summary").is_empty() {
        out.push_str(&format!("{}\n\n", ui::escape_markdown(field("summary"))));
    }
    for group in shared::list(&story["groups"]) {
        let all = shared::list(&group["links"]);
        out.push_str(&format!("### {}\n\n", ui::escape_markdown(ui::text(group, "title"))));
        for link in all.iter().take(links) {
            let (source, title) = (ui::text(link, "source"), ui::text(link, "title"));
            if title.is_empty() {
                out.push_str(&format!("- {}\n", markup::link(source, ui::text(link, "url"))));
            } else {
                out.push_str(&format!("- {}: {}\n", ui::escape_markdown(source), markup::link(title, ui::text(link, "url"))));
            }
        }
        if all.len() > links {
            out.push_str(&format!("- {} more in the story details\n", all.len() - links));
        }
        out.push('\n');
    }
    out
}

fn draw_story(state: &mut Value, story: &Value) -> Value {
    let mut view = View::default();
    let field = |key| ui::text(story, key);
    let back = shared::back(&mut view);
    let mut ids = actions(&mut view, story);
    for link in shared::list(&story["groups"]).iter().flat_map(|group| shared::list(&group["links"])).take(100) {
        let title = match (ui::text(link, "source"), ui::text(link, "title")) {
            (source, "") => format!("Open {source}"),
            (source, title) => format!("Open {source}: {}", shared::shorten(title, 80)),
        };
        ids.push(view.action(&title, "open", ui::text(link, "url")));
    }
    let mut facts = vec![shared::label("Publication", field("publication"))];
    if field("byline") != field("publication") {
        facts.push(shared::label("Byline", field("byline")));
    }
    let published = shared::stamp(story["published"].as_i64().unwrap_or_default());
    if !published.is_empty() {
        facts.push(shared::label("Published", &published));
    }
    if let Some(size) = story["size"].as_u64().filter(|size| *size > 1) {
        facts.push(shared::label("Cluster", &format!("{size} stories")));
    }
    facts.push(shared::separator());
    let host = url::Url::parse(field("url")).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    facts.extend(shared::web_link("Original", host.trim_start_matches("www."), field("url")));
    facts.extend(shared::web_link("Techmeme", "Permalink", field("permalink")));
    view.finish(state, field("publication"), shared::detail(&markdown(story, LINKS), facts, Some(back), ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRONT: &str = r#"<DIV CLASS="clus"><DIV CLASS="itc2"><DIV CLASS="item" ID="0i1"><table><tr><td>
        <CITE>Ann Lee / <A HREF="http://r.org/">Reuters</A>:</CITE></td><td><span pml="261223p27" twurl="https://x.com/t/1"
        bsurl="javascript:x"></span></td></tr></table><DIV CLASS="ii"><A HREF="https://r.org/a"><IMG SRC="/i.jpg"></A>
        <STRONG CLASS="L3"><A CLASS="ourh" HREF="https://r.org/a">Big &amp; new</A></STRONG>&nbsp; &mdash;&nbsp; It happened &hellip; </DIV>
        <DIV ID="0d1"><DIV CLASS="dbpt"><SPAN CLASS="drhed">More:</SPAN>&nbsp;<span class="bls"><A HREF="https://w.org">WSJ</A></span></DIV></DIV>
        <DIV ID="0p1"><DIV CLASS="dbpt"><DIV CLASS="drhed">More:</DIV><DIV CLASS="di"><CITE>Bo / <A HREF="https://w.org">WSJ</A>:</CITE>
        &nbsp; <A HREF="https://w.org/x">Why (it) matters</A></DIV><DIV CLASS="dbpt"><DIV CLASS="drhed">X:</DIV><DIV CLASS="di"><CITE>@a:</CITE>
        words <A HREF="https://x.com/a/1">[image]</A></DIV></DIV></DIV></DIV></DIV></DIV>
        <DIV CLASS="relitems"><DIV CLASS="item" ID="0i2"><CITE>CNN:</CITE><span pml="261223p30"></span><DIV CLASS="ii"><STRONG><A HREF="https://c.org">Second</A></STRONG></DIV>
        <DIV ID="0d2"><SPAN CLASS="drhed">Threads:</SPAN><A HREF="https://t.org">@b</A></DIV></DIV></DIV></DIV>
        <div class="item"><div class="ii"><strong><a href="https://ad.org">Sponsor</a></strong></div></div>"#;

    #[test]
    fn front_page_stories_have_coverage() {
        let stories = read_front(&Doc::html(FRONT));
        assert_eq!(stories.len(), 2);
        let first = &stories[0];
        assert_eq!((&first["title"], &first["byline"], &first["publication"]), (&json!("Big & new"), &json!("Ann Lee / Reuters"), &json!("Reuters")));
        assert_eq!((&first["summary"], &first["size"]), (&json!("It happened …"), &json!(2)));
        assert_eq!(first["permalink"], "https://www.techmeme.com/261223/p27#a261223p27");
        assert_eq!(first["social"], json!({"x": "https://x.com/t/1"}));
        assert_eq!(first["groups"], json!([
            {"title": "More", "links": [{"source": "Bo / WSJ", "title": "Why (it) matters", "url": "https://w.org/x"}]},
            {"title": "X", "links": [{"source": "@a", "title": "words [image]", "url": "https://x.com/a/1"}]},
        ]));
        assert_eq!(stories[1]["groups"][0]["links"][0], json!({"source": "@b", "title": "", "url": "https://t.org/"}));
        assert!(finds("matters big", first) && !finds("matters big", &stories[1]));
        assert!(markdown(first, 8).contains("Bo / WSJ: [Why \\(it\\) matters](https://w.org/x)"));
    }

    #[test]
    fn river_rows_have_times() {
        let page = r#"<div id="countercol"><H2>December 23, 2026</H2><TABLE><tr class="ritem"><td>10:50 PM &nbsp;&bull;</td>
            <td><div class="rshr" pml="261223p40"></div><cite>K / <A HREF="https://g.org/">Guardian</A>:</cite>&nbsp; <a href="https://g.org/1">Agents</a></td></tr>
            <tr class="ritem"><td>?</td><td><div class="rshr" pml="x"></div><a href="https://g.org/2">No id</a></td></tr></TABLE></div>"#;
        let mut river = read_river(&Doc::html(page));
        assert_eq!(river.len(), 1);
        assert_eq!((&river[0]["title"], &river[0]["publication"]), (&json!("Agents"), &json!("Guardian")));
        assert_eq!(river[0]["published"], 1_798_084_200_000i64);
        let mut front = vec![json!({"id": "261223p40", "summary": "S", "groups": [1]})];
        combine(&mut front, &mut river);
        assert_eq!((&front[0]["published"], &river[0]["summary"]), (&json!(1_798_084_200_000i64), &json!("S")));
    }

    #[test]
    fn new_york_time_follows_daylight_saving() {
        let at = |text| eastern(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap());
        let utc = |text| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap().and_utc().timestamp_millis();
        assert_eq!(at("2026-03-08 01:59"), utc("2026-03-08 06:59"));
        assert_eq!(at("2026-03-08 03:00"), utc("2026-03-08 07:00"));
        assert_eq!(at("2026-07-01 12:00"), utc("2026-07-01 16:00"));
        assert_eq!(at("2026-11-01 02:00"), utc("2026-11-01 07:00"));
    }

    #[test]
    fn story_ids() {
        assert!(is_story_id("261223p27"));
        for bad in ["", "261223", "26122p27", "261223p", "261223p2x", "ффффффp1", "261223p123456789"] {
            assert!(!is_story_id(bad), "{bad}");
        }
        assert!(read_front(&Doc::html("")).is_empty() && read_river(&Doc::html("<tr class=ritem>")).is_empty());
    }
}
