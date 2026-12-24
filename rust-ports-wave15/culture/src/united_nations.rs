//! Documents, news, press releases, photos and the site index of the United Nations.
mod documents;
mod news;

use crate::html::Tree;
use crate::shared::{self, common, failure, has_words, list, plain, ACT, MORE, PAGE, RUN, SEARCH};
use chrono::Utc;
use flate2::read::MultiGzDecoder;
use serde_json::{json, Value};
use std::io::Read;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const MEDIA: &str = "https://media.un.org";
const PHOTOS: &str = "https://media.un.org/photo/en/latest-photos";
const SITE: &str = "https://www.un.org";
/// Photos the site puts on one page.
const PHOTO_PAGE: usize = 16;
const LIMIT: usize = 8 * 1024 * 1024;
/// How long a saved site index is used.
const FRESH: i64 = 7 * 24 * 3600;

/// Reads a page or a feed. Some of them are always compressed.
async fn fetch(url: &str) -> Result<String, String> {
    let reply = web::Request::get(url).limit(LIMIT).timeout(40).follow().send().await?.success()?;
    unpack(reply.body)
}

fn unpack(body: Vec<u8>) -> Result<String, String> {
    if !body.starts_with(&[0x1f, 0x8b]) {
        return Ok(String::from_utf8_lossy(&body).into_owned());
    }
    let mut out = vec![];
    let read = MultiGzDecoder::new(body.as_slice()).take(LIMIT as u64 + 1).read_to_end(&mut out);
    match read {
        Ok(size) if size <= LIMIT => Ok(String::from_utf8_lossy(&out).into_owned()),
        Ok(_) => Err("The service response is too large".into()),
        Err(_) => Err("The service sent an answer that could not be read".into()),
    }
}

/// The address of a link on a page; only for http and https.
fn absolute(base: &str, link: &str) -> Option<String> {
    let link = link.trim();
    if link.is_empty() || link.starts_with('#') {
        return None;
    }
    web::safe_link(Url::parse(base).ok()?.join(link).ok()?.as_str())
}

/// The photos of a page. `None` if it is another kind of page.
fn read_photos(html: &str) -> Option<Vec<Value>> {
    let tree = Tree::parse(html);
    tree.first(Tree::ROOT, |n| n.is("", "view--media-asset-v2-solr") || n.is("article", "media-asset"))?;
    let photo = |article: usize| {
        let attribute = |tag: &str, class: &str, name: &str| {
            let found = tree.first(article, |n| n.is(tag, class));
            found.and_then(|id| absolute(MEDIA, tree.node(id).attribute(name)))
        };
        let line = |tag: &str| tree.first(article, |n| n.is(tag, "")).map(|id| tree.line(id)).unwrap_or_default();
        let link = attribute("a", "ajax-popup-link", "href").or_else(|| attribute("a", "", "href"))?;
        // The site has a grey tile for photos without a preview.
        let image = attribute("img", "card-img", "src").filter(|src| src.starts_with("https://") && !src.contains("default-photo"));
        Some(json!({"link": link, "image": image, "title": ui::clean_line(&line("h3"), 400), "date": ui::clean_line(&line("time"), 60)}))
    };
    Some(tree.all(Tree::ROOT, |n| n.is("article", "media-asset")).into_iter().filter_map(photo).collect())
}

async fn more_photos(page: u64) -> Result<Vec<Value>, String> {
    let html = fetch(&format!("{PHOTOS}?page={page}")).await?;
    read_photos(&html).ok_or_else(|| "The photo page could not be read. Try again later.".into())
}

fn show_photos(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let mut tiles = vec![];
    for (index, photo) in list(&state["photos"]).iter().enumerate() {
        let link = ui::text(photo, "link");
        let actions = [
            view.action("Open in Browser", "open", link),
            view.action("Copy Link", "copy", link),
            view.action("Refresh", "refresh", Value::Null),
        ];
        let content = photo["image"].as_str().map_or(json!("🖼️"), |image| json!({"source": image}));
        let props = json!({
            "id": format!("photo-{index}"), "title": photo["title"], "subtitle": photo["date"],
            "content": content, "actionIds": actions,
        });
        tiles.push(ui::node("Grid.Item", props, vec![]));
    }
    if tiles.is_empty() {
        let mut tile = failure(&mut view, "The photos could not be loaded", ui::text(state, "error"), PHOTOS, false);
        tile["type"] = json!("Grid.EmptyView");
        tiles.push(tile);
    }
    let props = json!({
        "columns": 4, "aspectRatio": "3/2", "fit": "fill", "searchBarPlaceholder": "Search the loaded photos",
        "pagination": {"hasMore": state["more"] == true},
    });
    view.finish(state, "UN Photos", ui::node("Grid", props, tiles))
}

async fn photos(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut reload = op == RUN;
    if op == ACT {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = common(ctx, &verb, &data).await {
                return done;
            }
            reload = verb == "refresh";
        }
    }
    if op == MORE {
        if state["more"] != true {
            return Ok(sdk::unchanged());
        }
        let page = state["page"].as_u64().unwrap_or(0) + 1;
        let found = more_photos(page).await?;
        let mut all = list(&state["photos"]).to_vec();
        // Fifty pages are more than anyone scrolls through, and keep the grid small.
        state["more"] = json!(found.len() >= PHOTO_PAGE && page < 50);
        // A new photo moves old ones onto the next page.
        all.extend(found.into_iter().filter(|new| !list(&state["photos"]).iter().any(|old| old["link"] == new["link"])));
        state["photos"] = json!(all);
        state["page"] = json!(page);
    }
    if reload {
        *state = match more_photos(0).await {
            Ok(found) if found.is_empty() => json!({"error": "The site shows no photos at the moment."}),
            Ok(found) => json!({"more": found.len() >= PHOTO_PAGE, "photos": found}),
            Err(reason) => json!({"error": reason}),
        };
    }
    Ok(show_photos(state))
}

/// The links of the site index as `[section, title, link]`. Every language has the letters as
/// headings, but not the same kind of heading.
fn read_index(html: &str, language: &str) -> Vec<Value> {
    let tree = Tree::parse(html);
    let base = format!("{SITE}/{language}/");
    let mut found = vec![];
    for part in tree.all(Tree::ROOT, |n| n.is("div", "field-type-text-with-summary")) {
        let mut section = String::new();
        for id in tree.all(part, |n| n.is("h2", "") || n.is("h4", "panel-title") || n.is("li", "")) {
            if tree.node(id).tag != "li" {
                section = ui::clean_line(&tree.line(id), 100);
                continue;
            }
            for a in tree.all(id, |n| n.is("a", "")) {
                let title = ui::clean_line(&tree.line(a), 400);
                let link = absolute(&base, tree.node(a).attribute("href"));
                if let Some(link) = link.filter(|_| !title.is_empty() && !section.is_empty()) {
                    found.push(json!([section, title, link]));
                }
            }
        }
    }
    found
}

/// The index of a language. A saved one is used for a week, and when the site does not answer.
async fn site_index(ctx: &ExtensionContext, language: &str, force: bool) -> Result<Value, String> {
    let store = sdk::read_store(ctx, "site-index").await.unwrap_or_default();
    let saved = &store[language];
    let age = Utc::now().timestamp() - saved["at"].as_i64().unwrap_or(0);
    if !force && (0..FRESH).contains(&age) && !list(&saved["links"]).is_empty() {
        return Ok(saved["links"].clone());
    }
    let loaded = fetch(&format!("{SITE}/{language}/site-index")).await.map(|html| read_index(&html, language));
    match loaded {
        Ok(links) if !links.is_empty() => {
            let links = json!(links);
            let (key, entry) = (language.to_owned(), json!({"at": Utc::now().timestamp(), "links": links}));
            // Without the saved copy the index is only slower the next time.
            let _ = sdk::update_store(ctx, "site-index", move |store| {
                store[key.as_str()] = entry;
                Ok(())
            })
            .await;
            Ok(links)
        }
        _ if !force && !list(&saved["links"]).is_empty() => Ok(saved["links"].clone()),
        Ok(_) => Err("The site index could not be read. Try again later.".into()),
        Err(reason) => Err(reason),
    }
}

fn show_index(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let words = plain(&query);
    let limit = PAGE * state["pages"].as_u64().unwrap_or(1).clamp(1, 100) as usize;
    let mut view = ui::View::default();
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    let mut count = 0;
    for (index, entry) in list(&state["links"]).iter().enumerate() {
        let part = |at: usize| entry[at].as_str().unwrap_or_default();
        let (section, title, link) = (part(0), part(1), part(2));
        if !words.is_empty() && !has_words(&plain(&format!("{title} {link}")), &words) {
            continue;
        }
        count += 1;
        if count > limit {
            break;
        }
        let actions = vec![
            view.action("Open in Browser", "open", link),
            view.action("Copy Link", "copy", link),
            view.action("Refresh", "refresh", Value::Null),
        ];
        let row = ui::list_item(&format!("site-{index}"), title, link, None, actions);
        match sections.last_mut().filter(|(name, _)| name == section) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((section.to_owned(), vec![row])),
        }
    }
    let mut rows: Vec<Value> = sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect();
    if let Some(reason) = state["error"].as_str() {
        rows = vec![failure(&mut view, "The site index could not be loaded", reason, SITE, false)];
    } else if rows.is_empty() {
        rows = vec![ui::empty("List.EmptyView", "Nothing found", "Try another word from the title or address.", &[])];
    }
    let mut root = shared::search_list(&query, "Search the site index", rows);
    root["props"]["pagination"] = json!({"hasMore": count > limit});
    view.finish(state, "UN Site Index", root)
}

async fn index(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (mut reload, mut force) = (false, false);
    match op {
        RUN => {
            *state = json!({"query": shared::term(payload)});
            reload = true;
        }
        SEARCH => {
            state["query"] = shared::term(payload).into();
            state["pages"] = json!(1);
        }
        MORE => state["pages"] = json!(state["pages"].as_u64().unwrap_or(1) + 1),
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = common(ctx, &verb, &data).await {
                    return done;
                }
                force = verb == "refresh";
                reload = force;
            }
        }
        _ => {}
    }
    if reload {
        let wanted = ui::text(&payload["preferences"], "siteIndexLanguageCode");
        let language = ["ar", "zh", "fr", "ru", "es"].into_iter().find(|code| *code == wanted).unwrap_or("en");
        match site_index(ctx, language, force).await {
            Ok(links) => {
                state["links"] = links;
                state["error"] = Value::Null;
            }
            // A list that is already on screen stays; the message goes on top of it.
            Err(reason) if !list(&state["links"]).is_empty() => return Err(reason),
            Err(reason) => state["error"] = json!(reason),
        }
    }
    Ok(show_index(state))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "un-documents" => documents::handle(ctx, op, payload, state).await,
        "un-news" => news::news(ctx, op, payload, state).await,
        "un-press" => news::press(ctx, op, payload, state).await,
        "un-photos" => photos(ctx, op, payload, state).await,
        "un-site-index" => index(ctx, op, payload, state).await,
        _ => Err("Unknown command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    #[test]
    fn compressed_answers_are_opened() {
        let pack = |text: &[u8]| {
            let mut out = GzEncoder::new(vec![], Compression::fast());
            out.write_all(text).unwrap();
            out.finish().unwrap()
        };
        assert_eq!(unpack(pack("да".as_bytes())).unwrap(), "да");
        assert_eq!(unpack(b"plain".to_vec()).unwrap(), "plain");
        assert!(unpack(vec![0x1f, 0x8b, 8, 0, 1]).is_err());
        assert!(unpack(pack(&vec![b' '; LIMIT + 1])).is_err());
    }

    #[test]
    fn photos_have_addresses() {
        let page = "<article class='node page'><article class='media-asset card'><a class='ajax-popup-link' href='/photo/en/asset/1'>\
            <img class='card-img' src='/styles/a.jpg'></a><h3 class='h5'>A &amp; B</h3><time>23 December</time></article>\
            <article class='media-asset'><a href='https://media.un.org/2'><img class='card-img' src='/x/default-photo.webp'></a></article>\
            <article class='media-asset'>no link</article></article>";
        let found = read_photos(page).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], json!({"link": "https://media.un.org/photo/en/asset/1", "image": "https://media.un.org/styles/a.jpg", "title": "A & B", "date": "23 December"}));
        assert_eq!(found[1]["image"], Value::Null);
        assert!(read_photos("<html>Sorry</html>").is_none());
    }

    #[test]
    fn both_kinds_of_site_index_are_read() {
        let latin = "<div class='field-type-text-with-summary'><ul><li><a href='#A'>A</a></li></ul><h2>A</h2><ul>\
            <li><a href='/en/about-us'>About Us</a><li><a href='mailto:a@b.c'>Mail</a></ul><h2>B</h2><ul><li><a href='http://b.org/'>B&nbsp;b </a></li></ul></div>";
        let expected = [json!(["A", "About Us", "https://www.un.org/en/about-us"]), json!(["B", "B b", "http://b.org/"])];
        assert_eq!(read_index(latin, "en"), expected);
        let arabic = "<div class='field-type-text-with-summary'><div class='panel'><h4 class='panel-title'><a href='#c1'>أ</a></h4>\
            <div class='panel-collapse'><ul><li><a href='https://globalalliance.un.org/'>التحالف </a></li></ul></div></div></div>";
        assert_eq!(read_index(arabic, "ar"), [json!(["أ", "التحالف", "https://globalalliance.un.org/"])]);
        assert!(read_index("<p>down</p>", "en").is_empty());
    }
}
