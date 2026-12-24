//! Letterboxd: film search from its public API, and details from the film's own page.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://letterboxd.com";
const API: &str = "https://api.letterboxd.com/api/v0/search";
const RECENT: &str = "recent-searches";
const RECENT_KEPT: usize = 8;

// ---- Reading the film page ----

/// The text between two markers, and what follows the second.
fn between<'a>(html: &'a str, start: &str, end: &str) -> Option<(&'a str, &'a str)> {
    let from = html.find(start)? + start.len();
    let to = from + html[from..].find(end)?;
    Some((&html[from..to], &html[to + end.len()..]))
}

/// The visible text of a piece of HTML, on one line.
fn plain(html: &str) -> String {
    let mut pieces = html.split('<');
    let mut out = pieces.next().unwrap_or_default().to_owned();
    for piece in pieces {
        let (tag, text) = piece.split_once('>').unwrap_or((piece, ""));
        let name = tag.trim_start_matches('/').split([' ', '/']).next().unwrap_or_default();
        if !matches!(name, "a" | "b" | "em" | "i" | "span" | "strong") {
            out.push(' ');
        }
        out.push_str(text);
    }
    ui::clean_line(&shared::unescape(&out), 8000)
}

/// The film's structured data. The page wraps it in a comment.
fn structured(html: &str) -> Value {
    let mut rest = html;
    while let Some((script, after)) = between(rest, "<script type=\"application/ld+json\">", "</script>") {
        rest = after;
        let (Some(from), Some(to)) = (script.find('{'), script.rfind('}')) else { continue };
        let Some(Ok(data)) = script.get(from..=to).map(serde_json::from_str::<Value>) else { continue };
        let graph = shared::list(&data["@graph"]).iter().find(|entry| entry["@type"] == "Movie").cloned();
        if data["@type"] == "Movie" {
            return data;
        }
        if let Some(film) = graph {
            return film;
        }
    }
    Value::Null
}

fn reviews(html: &str) -> Vec<Value> {
    html.split("<article class=\"production-viewing")
        .skip(1)
        .take(12)
        .filter_map(|piece| {
            let piece = piece.split("</article>").next()?;
            let author = plain(between(piece, "displayname\">", "</strong>")?.0);
            let before = piece.find("class=\"context\"").map(|at| &piece[..at]).unwrap_or_default();
            let link = before.rfind("href=\"").and_then(|at| before[at + 6..].split('"').next()).unwrap_or_default();
            let stars = between(piece, "glyph -rating", "</svg>").and_then(|(svg, _)| between(svg, "aria-label=\"", "\"")).map(|(text, _)| text);
            let comments = between(piece, "glyph -comment", "</a>").map(|(text, _)| plain(&format!("<{text}"))).unwrap_or_default();
            let body = piece.find("js-review-body").and_then(|at| between(&piece[at..], ">", "</div>")).map(|(body, _)| plain(body));
            let spoilers = piece.contains("contains-spoilers");
            Some(json!({
                "author": author, "link": link, "stars": stars.unwrap_or_default(), "comments": comments,
                "body": if spoilers { "This review may contain spoilers.".into() } else { shared::clip(&body.unwrap_or_default(), 300) },
            }))
        })
        .collect()
}

/// Release dates, one row per kind and day.
fn releases(html: &str) -> Vec<Value> {
    let html = html.split("release-table -bycountry").next().unwrap_or_default();
    let mut out = vec![];
    for group in html.split("release-table-title\">").skip(1) {
        let kind = plain(group.split("</h3>").next().unwrap_or_default());
        for piece in group.split("<h5 class=\"date\">").skip(1) {
            let day = plain(piece.split("</h5>").next().unwrap_or_default());
            let mut countries = vec![];
            let mut rest = piece;
            while let Some((attributes, after)) = between(rest, "<span class=\"name", ">") {
                let _ = attributes;
                countries.push(plain(after.split("</span>").next().unwrap_or_default()));
                rest = after;
            }
            out.push(json!({"title": format!("{kind}, {day}"), "countries": countries}));
        }
    }
    out
}

fn parse(html: &str) -> Result<Value, String> {
    let film = structured(html);
    if film.is_null() {
        return Err("Letterboxd's film page has changed and cannot be read".into());
    }
    let people = |key: &str| -> Vec<Value> {
        shared::list(&film[key]).iter().take(12).map(|p| json!({"name": shared::unescape(&shared::show(&p["name"])), "link": p["sameAs"]})).collect()
    };
    let tmdb = between(html, "https://www.themoviedb.org/movie/", "/").map(|(id, _)| shared::id(&json!(id))).filter(|id| !id.is_empty());
    let tagline = between(html, "class=\"tagline\">", "</h4>").map(|(text, _)| plain(text)).unwrap_or_default();
    Ok(json!({
        "title": shared::unescape(&shared::show(&film["name"])),
        "tagline": tagline,
        "about": shared::unescape(&shared::prose(&film["description"], 1500)),
        "poster": film["image"],
        "released": film["dateCreated"],
        "directors": people("director"), "cast": people("actor"), "studios": people("productionCompany"),
        "countries": shared::names(&film["countryOfOrigin"]),
        "languages": if film["inLanguage"].is_array() { shared::names(&film["inLanguage"]) } else { vec![shared::show(&film["inLanguage"])] },
        "genres": shared::names(&film["genre"]),
        "rating": film["aggregateRating"]["ratingValue"], "votes": film["aggregateRating"]["ratingCount"],
        "tmdb": tmdb.map(|id| format!("https://www.themoviedb.org/movie/{id}/")),
        "reviews": reviews(html), "releases": releases(html),
    }))
}

// ---- Films from the search ----

/// `/film/alien/` from the address of a film.
fn film_path(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    let mut parts = url.path_segments()?;
    let slug = (parts.next()? == "film").then(|| parts.next())??;
    let safe = !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    safe.then(|| format!("/film/{slug}/"))
}

fn film(item: &Value) -> Option<Value> {
    let film = &item["film"];
    let path = film_path(ui::text(film, "link"))?;
    let sizes = shared::list(&film["poster"]["sizes"]);
    let poster = sizes.iter().find(|s| shared::int(&s["width"]).unwrap_or(0) >= 300).or(sizes.last());
    let link = |kind: &str| shared::list(&film["links"]).iter().find(|l| l["type"] == kind).map(|l| l["url"].clone()).unwrap_or_default();
    Some(json!({
        "id": path, "title": shared::show(&film["name"]), "year": shared::show(&film["releaseYear"]),
        "directors": shared::joined(&film["directors"]), "poster": poster.map(|p| shared::picture(&p["url"])).unwrap_or_default(),
        "rating": film["rating"], "minutes": shared::int(&film["runTime"]), "place": shared::int(&film["top250Position"]),
        "genres": shared::names(&film["genres"]),
        "link": format!("{SITE}{path}"), "imdb": link("imdb"), "tmdb": link("tmdb"),
    }))
}

fn titled(film: &Value) -> String {
    let (title, year) = (shared::show(&film["title"]), shared::show(&film["year"]));
    if year.is_empty() { title } else { format!("{title} ({year})") }
}

fn markdown_link(film: &Value) -> String {
    format!("[{}]({})", titled(film).replace('[', "\\[").replace(']', "\\]"), ui::text(film, "link"))
}

/// Actions that lead to the film elsewhere.
fn outside(view: &mut ui::View, film: &Value, tmdb: &str) -> Vec<String> {
    let mut out = vec![];
    for (title, link) in [("Open in Letterboxd", ui::text(film, "link")), ("Open in IMDb", ui::text(film, "imdb")), ("Open in TMDB", tmdb)] {
        if !link.is_empty() {
            out.push(view.action(title, "open", link));
        }
    }
    out
}

async fn recent(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, RECENT).await?;
    let mut view = ui::View::default();
    let rows: Vec<Value> = shared::names(&store["items"])
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let actions = [view.action("Search Again", "set", json!({"q": text})), view.action("Clear Recent Searches", "clear", Value::Null)];
            shared::row(&format!("recent-{index}"), text, "", "", &[], &actions)
        })
        .collect();
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "Search for a film", "Type a title to search Letterboxd", &[], None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Film title"}), vec![ui::section("Recent Searches", rows)]);
    Ok(shared::finish(state, view, "Letterboxd", root))
}

fn cursor(page: &Value) -> Option<String> {
    let next = ui::text(page, "next");
    url::form_urlencoded::parse(next.as_bytes()).find(|(key, value)| key == "cursor" && !value.is_empty()).map(|(_, value)| value.into_owned())
}

async fn search(state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let base = format!("{API}?input={}&searchMethod=Autocomplete&include=FilmSearchItem&perPage=20", sdk::encode_component(&query));
    let load = |_, before: Option<Arc<Value>>| {
        let cursor = before.as_deref().and_then(cursor);
        let url = cursor.map_or(base.clone(), |c| format!("{base}&cursor={}", sdk::encode_component(&c)));
        async move { shared::get("Letterboxd", &url, fresh).await }
    };
    let found = match shared::pages(shared::wanted(state), load, |page, _| cursor(page).is_some()).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search Letterboxd", &reason, SITE)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows: Vec<Value> = vec![];
    for film in found.rows("items").iter().filter_map(film) {
        if rows.iter().any(|row| row["props"]["id"] == film["id"]) {
            continue;
        }
        let mut actions = vec![view.action("Show Details", "film", film.clone())];
        actions.extend(outside(&mut view, &film, ui::text(&film, "tmdb")));
        actions.push(view.action("Copy Title", "copy", ui::text(&film, "title")));
        actions.push(view.action("Copy Link", "copy", ui::text(&film, "link")));
        actions.push(view.action("Copy Markdown Link", "copy", markdown_link(&film)));
        let notes = [
            shared::int(&film["place"]).map(|n| format!("Top 250: #{n}")).unwrap_or_default(),
            shared::num(&film["rating"]).map(|n| format!("★ {n:.2}")).unwrap_or_default(),
            shared::int(&film["minutes"]).map(|n| format!("{n} min")).unwrap_or_default(),
            ui::text(&film, "directors").to_owned(),
        ];
        rows.push(shared::row(ui::text(&film, "id"), ui::text(&film, "title"), ui::text(&film, "year"), ui::text(&film, "poster"), &notes, &actions));
    }
    let mut reply = if rows.is_empty() {
        shared::notice(state, view, "No films found", "Try another title", &[refresh], None)
    } else {
        let title = format!("Results for “{query}”");
        shared::finish(state, view, "Letterboxd", ui::node("List", json!({"searchBarPlaceholder": "Film title"}), vec![ui::section(&title, rows)]))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

/// 2122287 becomes "2.1M".
fn compact(number: i64) -> String {
    match number {
        1_000_000.. => format!("{:.1}M", number as f64 / 1e6),
        10_000.. => format!("{}K", number / 1000),
        _ => shared::thousands(number),
    }
}

fn linked(people: &Value) -> String {
    let entries = shared::list(people).iter().map(|person| {
        let name = ui::escape_markdown(&shared::show(&person["name"]));
        match web::safe_link(ui::text(person, "link")) {
            Some(link) => format!("[{name}]({link})"),
            None => name,
        }
    });
    entries.collect::<Vec<_>>().join(", ")
}

fn page(film: &Value, data: &Value) -> (String, Vec<Value>) {
    let mut text = format!("# {}\n\n", ui::escape_markdown(&titled(film)));
    if let Some(rating) = shared::num(&data["rating"]) {
        text.push_str(&format!("★ **{rating:.2}** from {} ratings\n\n", compact(shared::int(&data["votes"]).unwrap_or(0))));
    }
    text.push_str(&shared::figure(&shared::picture(&data["poster"])));
    if !ui::text(data, "tagline").is_empty() {
        text.push_str(&format!("*{}*\n\n", ui::escape_markdown(ui::text(data, "tagline"))));
    }
    text.push_str(&format!("{}\n\n", ui::escape_markdown(ui::text(data, "about"))));
    for (title, key) in [("Cast", "cast"), ("Studios", "studios")] {
        let people = linked(&data[key]);
        if !people.is_empty() {
            text.push_str(&format!("## {title}\n\n{people}\n\n"));
        }
    }
    if !shared::list(&data["reviews"]).is_empty() {
        text.push_str("## Popular Reviews\n\n");
    }
    for review in shared::list(&data["reviews"]) {
        let comments = shared::int(&review["comments"]).filter(|n| *n > 0).map(|n| format!(" · {n} comments")).unwrap_or_default();
        text.push_str(&format!("**{}** {}{comments}\n\n", ui::escape_markdown(ui::text(review, "author")), ui::text(review, "stars")));
        text.push_str(&ui::escape_markdown(ui::text(review, "body")));
        if ui::text(review, "link").starts_with('/') {
            if let Some(link) = web::safe_link(&format!("{SITE}{}", ui::text(review, "link"))) {
                text.push_str(&format!(" [Read on Letterboxd]({link})"));
            }
        }
        text.push_str("\n\n");
    }
    let minutes = shared::int(&film["minutes"]).filter(|n| *n > 0).map(|n| format!("{n} minutes")).unwrap_or_default();
    let mut rows = vec![];
    for director in shared::list(&data["directors"]).iter().take(4) {
        rows.extend(shared::link_row("Director", ui::text(director, "name"), ui::text(director, "link")));
    }
    rows.extend(shared::labels(
        "Detail",
        &[
            ("Released", shared::show(&data["released"])),
            ("Runtime", minutes),
            ("Languages", shared::joined(&data["languages"])),
            ("Countries", shared::joined(&data["countries"])),
        ],
    ));
    rows.extend(shared::tags("Genres", &shared::names(&data["genres"])));
    let releases = shared::list(&data["releases"]);
    if !releases.is_empty() {
        rows.push(ui::node("Detail.Metadata.Separator", json!({}), vec![]));
        rows.extend(releases.iter().take(25).filter_map(|release| shared::tags(ui::text(release, "title"), &shared::names(&release["countries"]))));
    }
    (text, rows)
}

async fn details(state: &mut Value, fresh: bool) -> CoreResult {
    let film = shared::top(state)["film"].clone();
    let link = ui::text(&film, "link").to_owned();
    let load = async {
        let request = web::Request::get(&link).follow().header("Accept", "text/html");
        parse(&shared::open_access("Letterboxd", request.send().await?)?.text())
    };
    let data = match shared::cached(&link, fresh, load).await {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Could not load the film", &reason, &link)),
    };
    let mut view = ui::View::default();
    let tmdb = [&film["tmdb"], &data["tmdb"]].iter().filter_map(|v| v.as_str()).find(|link| !link.is_empty()).unwrap_or_default().to_owned();
    let mut actions = outside(&mut view, &film, &tmdb);
    actions.push(view.action("Copy Markdown Link", "copy", markdown_link(&film)));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let (markdown, metadata) = page(&film, &data);
    Ok(shared::finish(state, view, &titled(&film), shared::detail(&markdown, metadata, &actions)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = json!({"q": ui::bounded(ui::text(&payload["argumentValues"], "title").trim(), 200)});
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => {
            let opened = (verb == "film").then(|| shared::query(state));
            // A list of recent searches that cannot be saved must not stop the film from opening.
            let saved = sdk::update_store(ctx, RECENT, move |store| {
                let mut items = if opened.is_some() { shared::names(&store["items"]) } else { vec![] };
                if let Some(query) = opened.filter(|query| !query.is_empty()) {
                    items.retain(|known| known.to_lowercase() != query.to_lowercase());
                    items.insert(0, query);
                    items.truncate(RECENT_KEPT);
                }
                store["items"] = json!(items);
                Ok(())
            })
            .await;
            if verb == "film" {
                shared::push(state, json!({"film": data}));
            } else {
                saved?;
            }
            false
        }
    };
    if shared::top(state)["film"].is_object() {
        details(state, fresh).await
    } else if shared::query(state).is_empty() {
        recent(ctx, state).await
    } else {
        search(state, fresh).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REVIEW: &str = r#"<article class="production-viewing -viewing"><a class="avatar" href="/ann/"></a>
        <a href="/ann/film/x/" class="context"><strong class="displayname">Ann &amp; Б</strong></a>
        <svg class="glyph -rating" aria-label="★★★½"></svg>
        <a href="/ann/film/x/#comments"><svg class="glyph -comment"><path/></svg><span class="label">44</span></a>
        <div class="body-text js-review-body js-x" lang="en"><p>Good <i>film</i>.</p><p>Really 🎬</p></div></article>"#;

    #[test]
    fn a_film_page_is_read() {
        let html = format!(
            r#"<script type="application/ld+json">/* <![CDATA[ */ {{"@type":"Movie","name":"X &amp; Y","director":[{{"name":"D","sameAs":"https://letterboxd.com/director/d/"}}],
            "aggregateRating":{{"ratingValue":4.24,"ratingCount":2122287}},"inLanguage":"en"}} /* ]]> */</script><h4 class="tagline">Boo.</h4>
            <a href="https://www.themoviedb.org/movie/348/">TMDB</a><h3 class="release-table-title">Premiere</h3><h5 class="date">01 Sep 1979</h5>
            <span class="name">UK</span><span class="name tooltip" title="note">Spain</span><div class="release-table -bycountry"><h5 class="date">x</h5></div>{REVIEW}"#
        );
        let data = parse(&html).unwrap();
        assert_eq!((ui::text(&data, "title"), ui::text(&data, "tagline")), ("X & Y", "Boo."));
        assert_eq!(data["tmdb"], "https://www.themoviedb.org/movie/348/");
        assert_eq!(data["releases"], json!([{"title": "Premiere, 01 Sep 1979", "countries": ["UK", "Spain"]}]));
        let review = &data["reviews"][0];
        assert_eq!((ui::text(review, "author"), ui::text(review, "stars"), ui::text(review, "comments")), ("Ann & Б", "★★★½", "44"));
        assert_eq!((ui::text(review, "body"), ui::text(review, "link")), ("Good film. Really 🎬", "/ann/film/x/"));
        let (text, _) = page(&json!({"title": "X"}), &data);
        assert!(text.contains("2.1M ratings") && text.contains("https://letterboxd.com/ann/film/x/"), "{text}");
    }

    #[test]
    fn a_changed_page_is_an_error_and_broken_html_is_harmless() {
        assert!(parse("<html>").is_err());
        assert!(parse("<script type=\"application/ld+json\">}{</script>").is_err());
        assert!(reviews("<article class=\"production-viewing displayname\">").is_empty());
        page(&json!({}), &json!({}));
    }

    #[test]
    fn only_film_addresses_become_paths() {
        assert_eq!(film_path("https://letterboxd.com/film/alien/").as_deref(), Some("/film/alien/"));
        for bad in ["https://letterboxd.com/", "https://letterboxd.com/film/", "https://letterboxd.com/actor/x/", "nope"] {
            assert_eq!(film_path(bad), None, "{bad}");
        }
        assert_eq!(cursor(&json!({"next": "cursor=Dw%3D%3D"})).as_deref(), Some("Dw=="));
        assert_eq!(markdown_link(&json!({"title": "A [b]", "year": "1999", "link": "https://x.y/"})), "[A \\[b\\] (1999)](https://x.y/)");
    }
}
