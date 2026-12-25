//! Goodreads: search books and people, and show what their public pages say.
use crate::shared::{self, cached, clip, label, line, link, list, push, query, show, top, Step};
use regex::Regex;
use scraper::{ElementRef, Html, Node, Selector};
use serde_json::{json, Value};
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://www.goodreads.com";
const RECENT: usize = 10;

/// The address of a page of Goodreads, and nothing else: paths come from the service.
fn page(path: &str) -> Option<String> {
    let url = Url::parse(SITE).ok()?.join(path).ok()?;
    (url.scheme() == "https" && url.host_str() == Some("www.goodreads.com")).then(|| url.into())
}

// ---- Reading pages ----

fn all<'a>(root: ElementRef<'a>, selector: &str) -> Vec<ElementRef<'a>> {
    Selector::parse(selector).map(|selector| root.select(&selector).collect()).unwrap_or_default()
}

fn words(element: ElementRef) -> String {
    line(&element.text().collect::<String>())
}

fn first(root: ElementRef, selector: &str) -> String {
    all(root, selector).into_iter().map(words).find(|text| !text.is_empty()).unwrap_or_default()
}

fn attribute(root: ElementRef, selector: &str, name: &str) -> String {
    all(root, selector).into_iter().find_map(|element| element.value().attr(name)).unwrap_or_default().trim().to_owned()
}

/// Descriptions are HTML; their emphasis, breaks and links become markdown.
fn markdown(element: ElementRef) -> String {
    fn walk(element: ElementRef, out: &mut String) {
        for child in element.children() {
            if out.len() > 20_000 {
                return;
            }
            if let Node::Text(text) = child.value() {
                out.push_str(&ui::escape_markdown(text));
            }
            let Some(inner) = ElementRef::wrap(child) else { continue };
            let mut text = String::new();
            walk(inner, &mut text);
            match inner.value().name() {
                "script" | "style" | "button" => {}
                "br" => out.push_str("\n\n"),
                "p" | "div" | "li" | "blockquote" => out.push_str(&format!("\n\n{}\n\n", text.trim())),
                "b" | "strong" if !text.trim().is_empty() => out.push_str(&format!("**{}**", text.trim())),
                "i" | "em" if !text.trim().is_empty() => out.push_str(&format!("*{}*", text.trim())),
                "a" => match inner.value().attr("href").and_then(|href| Url::parse(SITE).ok()?.join(href).ok()).and_then(|url| web::safe_link(url.as_str())) {
                    Some(target) if !text.trim().is_empty() => {
                        out.push_str(&format!("[{}]({})", text.trim(), target.replace('(', "%28").replace(')', "%29")));
                    }
                    _ => out.push_str(&text),
                },
                _ => out.push_str(&text),
            }
        }
    }
    let mut out = String::new();
    walk(element, &mut out);
    let paragraphs: Vec<&str> = out.split("\n\n").map(str::trim).filter(|text| !text.is_empty()).collect();
    paragraphs.join("\n\n")
}

/// The numbers of "1,744,072 ratings and 92,467 reviews".
fn numbers(text: &str) -> Vec<String> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d[\d.,]*").expect("a valid pattern"));
    NUMBER.find_iter(text).map(|found| found.as_str().trim_end_matches(['.', ',']).to_owned()).collect()
}

/// "912,065 (52%)" and "1,234 (<1%)"
fn share(text: &str) -> (String, f64) {
    static SHARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([\d,]+)\s*\(<*\s*([\d.]+)%\)").expect("a valid pattern"));
    SHARE
        .captures(text)
        .map(|found| (found[1].to_owned(), found[2].parse::<f64>().unwrap_or_default().clamp(0.0, 100.0)))
        .unwrap_or_else(|| ("0".into(), 0.0))
}

fn read_book(html: &str) -> Value {
    let document = Html::parse_document(html);
    let root = document.root_element();
    let details = all(root, "div.FeaturedDetails p");
    let detail = |index: usize| details.get(index).copied().map(words).unwrap_or_default();
    let counts = numbers(&all(root, "div.ReviewsSectionStatistics div.RatingStatistics__meta").first().map(|element| element.value().attr("aria-label").map_or_else(|| words(*element), str::to_owned)).unwrap_or_default());
    let histogram: Vec<Value> = all(root, "div.RatingsHistogram__bar div.RatingsHistogram__labelTotal")
        .into_iter()
        .take(5)
        .map(|row| {
            let (count, percent) = share(&words(row));
            json!({"count": count, "percent": percent})
        })
        .collect();
    let reviews: Vec<Value> = all(root, "article.ReviewCard")
        .into_iter()
        .take(30)
        .map(|card| {
            let body: String = all(card, "section.ReviewText__content span").first().map(|text| text.text().take(200).collect::<Vec<_>>().join(" ")).unwrap_or_default();
            let stars = attribute(card, "section.ReviewCard__row span.RatingStars", "aria-label");
            json!({
                "name": first(card, "div.ReviewerProfile__name a"),
                "date": first(card, "section.ReviewCard__row span a"),
                "url": page(&attribute(card, "section.ReviewCard__row span a", "href")),
                "stars": numbers(&stars).first().and_then(|stars| stars.parse::<usize>().ok()).filter(|stars| *stars <= 5),
                "body": clip(&body.split_whitespace().collect::<Vec<_>>().join(" "), 400),
            })
        })
        .collect();
    json!({
        "title": first(root, "div.BookPageTitleSection h1"),
        "author": first(root, "div.AuthorPreview a.ContributorLink"),
        "authorUrl": page(&attribute(root, "div.AuthorPreview a.ContributorLink", "href")),
        "cover": shared::picture(&attribute(root, "div.BookCover img", "src")),
        "description": all(root, "div.DetailsLayoutRightParagraph span").first().copied().map(markdown),
        "format": detail(0),
        "published": detail(1),
        "rating": first(root, "div.ReviewsSectionStatistics div.RatingStatistics__rating"),
        "ratings": counts.first(),
        "reviewCount": counts.get(1),
        "histogram": histogram,
        "genres": all(root, "div.BookPageMetadataSection__genres a").into_iter().map(words).filter(|genre| !genre.is_empty()).take(30).collect::<Vec<_>>(),
        "reviews": reviews,
    })
}

fn read_people(html: &str) -> Value {
    let document = Html::parse_document(html);
    let mut people = vec![];
    for row in all(document.root_element(), "table tr") {
        let links = all(row, "a");
        let text = |index: usize| links.get(index).copied().map(words).unwrap_or_default();
        let path = links.first().and_then(|link| link.value().attr("href")).unwrap_or_default();
        let name = text(1);
        if name.is_empty() || !(path.contains("/author/") || path.contains("/user/")) {
            continue;
        }
        people.push(json!({"name": name, "books": text(2), "friends": text(3), "path": path, "image": shared::picture(&attribute(row, "a img", "src"))}));
        if people.len() == 100 {
            break;
        }
    }
    Value::Array(people)
}

fn read_person(html: &str) -> Value {
    let document = Html::parse_document(html);
    let root = document.root_element();
    let either = |one: String, other: &dyn Fn() -> String| if one.is_empty() { other() } else { one };
    // A title is followed by its value; some titles, such as "Born", have none.
    let fact = |wanted: &str| -> Vec<Value> {
        let title = all(root, "div.rightContainer div.dataTitle").into_iter().find(|title| words(*title) == wanted);
        let value = title.and_then(|title| title.next_siblings().find_map(ElementRef::wrap)).filter(|value| value.value().classes().any(|class| class == "dataItem"));
        let links = value.map(|value| all(value, "a")).unwrap_or_default();
        links
            .into_iter()
            .take(10)
            .map(|link| {
                let target = link.value().attr("href").and_then(|href| Url::parse(SITE).ok()?.join(href).ok()).map(String::from);
                json!({"text": words(link), "url": target})
            })
            .collect()
    };
    json!({
        "name": either(first(root, "div.rightContainer h1.authorName span"), &|| first(root, "div.leftContainer h1.userProfileName")),
        "private": !all(root, "div#privateProfile").is_empty(),
        "image": shared::picture(&either(attribute(root, "div.authorLeftContainer a img", "src"), &|| attribute(root, "div.leftAlignedProfilePicture a img", "src"))),
        "description": all(root, "div.aboutAuthorInfo span").first().copied().map(markdown),
        "rating": first(root, "div.hreview-aggregate span.average"),
        "ratings": first(root, "div.hreview-aggregate span.votes"),
        "reviewCount": first(root, "div.hreview-aggregate span.count"),
        "website": fact("Website"),
        "twitter": fact("Twitter"),
        "genres": fact("Genre"),
    })
}

// ---- Loading ----

/// Fetches a page. Goodreads now and then sends one that is not complete, so a page without
/// `marker` is asked for again.
async fn fetch(url: &str, marker: &str) -> Result<String, String> {
    let mut problem = String::new();
    for wait in [0u64, 600, 1500] {
        tokio::time::sleep(Duration::from_millis(wait)).await;
        let request = web::Request::get(url).header("Accept", "text/html,application/xhtml+xml").header("Cache-Control", "no-cache").limit(8 * 1024 * 1024).follow();
        match request.send().await {
            Ok(reply) if reply.status == 202 || (reply.ok() && reply.body.is_empty()) => {
                problem = "Goodreads wants to check that you are not a robot. Open it in your browser, or try again later.".into();
            }
            Ok(reply) => {
                let broken = reply.status >= 500;
                match reply.success() {
                    Ok(reply) => {
                        let text = reply.text();
                        if text.contains(marker) {
                            return Ok(text);
                        }
                        problem = "Goodreads sent a page that is not complete. Try again.".into();
                    }
                    Err(reason) if broken => problem = reason,
                    Err(reason) => return Err(reason),
                }
            }
            Err(reason) => problem = reason,
        }
    }
    Err(problem)
}

/// Reads a page off the protocol thread; the pages are large.
async fn load_page(url: String, marker: &str, fresh: bool, read: fn(&str) -> Value) -> Result<Arc<Value>, String> {
    cached(&url, fresh, async {
        let html = fetch(&url, marker).await?;
        shared::blocking(move || Ok(read(&html))).await
    })
    .await
}

async fn find_books(search: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = Url::parse_with_params(&format!("{SITE}/book/auto_complete"), [("format", "json"), ("q", search)]).map_err(|_| "Invalid address")?;
    cached(url.as_str(), fresh, async {
        let data = web::Request::get(url.as_str()).header("Accept", "application/json").follow().json().await?;
        let found = data.as_array().ok_or("Goodreads sent an answer Tezbar could not read")?;
        let book = |book: &Value| {
            let path = ui::text(book, "bookUrl");
            page(path)?;
            let id = show(&book["bookId"]);
            Some(json!({
                "id": if id.is_empty() { line(path) } else { id },
                "path": path,
                "title": show(&book["title"]),
                "author": show(&book["author"]["name"]),
                "rating": show(&book["avgRating"]),
                "image": shared::picture(ui::text(book, "imageUrl")),
            }))
        };
        Ok(Value::Array(found.iter().filter_map(book).filter(|book| book["title"] != "").take(100).collect()))
    })
    .await
}

// ---- Recently viewed books ----

fn add_recent(store: &mut Value, book: Value) {
    let mut books: Vec<Value> = list(&store["books"]).iter().filter(|known| known["id"] != book["id"]).cloned().collect();
    books.insert(0, book);
    books.truncate(RECENT);
    *store = json!({"books": books});
}

/// Removes one book, or all of them without an id.
async fn forget(ctx: &ExtensionContext, id: Option<String>) -> Result<(), String> {
    let change = move |store: &mut Value| {
        let kept: Vec<Value> = list(&store["books"]).iter().filter(|book| id.as_ref().is_some_and(|id| book["id"] != json!(id))).cloned().collect();
        *store = json!({"books": kept});
        Ok(())
    };
    sdk::update_store(ctx, "recent", change).await.map(|_| ())
}

// ---- Screens ----

fn book_row(view: &mut ui::View, book: &Value, recent: bool, refresh: &str) -> Option<Value> {
    let url = page(ui::text(book, "path"))?;
    let title = ui::text(book, "title");
    let mut actions = vec![
        view.action("Show Details", "book", book.clone()),
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Copy Title", "copy", title),
        view.action("Copy URL", "copy", url),
    ];
    if recent {
        actions.push(view.action("Remove from Recent", "forget", book["id"].clone()));
        actions.push(view.action("Clear All Recent Views", "forget-all", Value::Null));
    } else {
        actions.push(refresh.to_owned());
    }
    let rating = ui::text(book, "rating");
    let rating = if rating.is_empty() { String::new() } else { format!("{rating} ⭐️") };
    let image = ui::text(book, "image");
    let icon = if image.is_empty() { "📖" } else { image };
    Some(shared::row(ui::text(book, "id"), title, ui::text(book, "author"), icon, &[rating], &actions))
}

async fn draw_books(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let search = query(state);
    let mut view = ui::View::default();
    let recent = search.is_empty();
    let books = if recent {
        Arc::new(sdk::read_store(ctx, "recent").await.unwrap_or_default()["books"].take())
    } else {
        match find_books(&search, fresh).await {
            Ok(books) => books,
            Err(reason) => return Ok(shared::failed(state, view, "The search did not work", &reason, None)),
        }
    };
    let refresh = if recent { String::new() } else { view.action("Refresh", "refresh", Value::Null) };
    let rows: Vec<Value> = list(&books).iter().filter_map(|book| book_row(&mut view, book, recent, &refresh)).collect();
    if rows.is_empty() {
        let (title, text, actions) = if recent {
            ("Search Books", "Type a title or an author.", vec![])
        } else {
            ("No books found", "Try other words.", vec![refresh])
        };
        return Ok(shared::notice(state, view, title, text, &actions, None));
    }
    let heading = if recent { "Recent Books" } else { "Search Results" };
    let props = json!({"searchBarPlaceholder": "Search books"});
    Ok(shared::finish(state, view, "Search Books", ui::node("List", props, vec![ui::section(heading, rows)])))
}

async fn draw_people(state: &mut Value, fresh: bool) -> CoreResult {
    let search = query(state);
    let mut view = ui::View::default();
    if search.is_empty() {
        return Ok(shared::notice(state, view, "Search People", "Type the name of an author.", &[], None));
    }
    let options = [("q", search.as_str()), ("search_type", "people"), ("search[field]", "on")];
    let url = Url::parse_with_params(&format!("{SITE}/search"), options).map_err(|_| "Invalid address")?;
    let people = match load_page(url.into(), "<", fresh, read_people).await {
        Ok(people) => people,
        Err(reason) => return Ok(shared::failed(state, view, "The search did not work", &reason, None)),
    };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, person) in list(&people).iter().enumerate() {
        let Some(url) = page(ui::text(person, "path")) else { continue };
        let name = ui::text(person, "name");
        let actions = [
            view.action("Show Details", "push", json!({"person": ui::text(person, "path"), "name": name})),
            view.action("Open in Browser", "open", url.as_str()),
            view.action("Copy Name", "copy", name),
            view.action("Copy URL", "copy", url),
            refresh.clone(),
        ];
        let counts: Vec<&str> = [ui::text(person, "books"), ui::text(person, "friends")].into_iter().filter(|text| !text.is_empty()).collect();
        let image = ui::text(person, "image");
        rows.push(shared::row(&index.to_string(), name, &counts.join(" · "), if image.is_empty() { "raycast-person" } else { image }, &[], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No people found", "Try another name.", &[refresh], None));
    }
    let props = json!({"searchBarPlaceholder": "Search people"});
    Ok(shared::finish(state, view, "Search People", ui::node("List", props, rows)))
}

/// Eighteen signs for a hundred percent.
fn bar(percent: f64) -> String {
    let filled = (1..=18u32).filter(|step| f64::from(step - 1) * 100.0 / 18.0 < percent).count();
    "█".repeat(filled) + &"—".repeat(18 - filled)
}

fn book_text(book: &Value) -> String {
    let safe = |name: &str| ui::escape_markdown(ui::text(book, name));
    let mut parts = vec![format!("# {}", safe("title")), format!("by {}   **{} stars**", safe("author"), safe("rating"))];
    if !ui::text(book, "cover").is_empty() {
        parts.push(format!("![]({})", ui::text(book, "cover")));
    }
    parts.push(ui::text(book, "description").to_owned());
    parts.push("## Community Reviews".into());
    parts.push(ui::escape_markdown(&statistics(book)));
    for (index, row) in list(&book["histogram"]).iter().enumerate() {
        let percent = row["percent"].as_f64().unwrap_or_default();
        parts.push(format!("**{} stars** {} {} ({percent}%)", 5usize.saturating_sub(index), bar(percent), ui::text(row, "count")));
    }
    for review in list(&book["reviews"]) {
        let stars = review["stars"].as_u64().and_then(|stars| usize::try_from(stars).ok()).unwrap_or_default().min(5);
        let line: Vec<String> = ["⭐️".repeat(stars), ui::escape_markdown(ui::text(review, "date"))].into_iter().filter(|text| !text.is_empty()).collect();
        let more = review["url"].as_str().map(|url| format!(" [more]({})", url.replace('(', "%28").replace(')', "%29"))).unwrap_or_default();
        parts.push(format!("---\n\n### {}\n\n{}\n\n{}{more}", ui::escape_markdown(ui::text(review, "name")), line.join(" · "), ui::escape_markdown(ui::text(review, "body"))));
    }
    parts.retain(|part| !part.is_empty());
    parts.join("\n\n")
}

/// "1,744,072 ratings · 92,467 reviews"
fn statistics(page: &Value) -> String {
    let count = |name: &str, unit: &str| Some(ui::text(page, name)).filter(|count| !count.is_empty()).map(|count| format!("{count} {unit}"));
    [count("ratings", "ratings"), count("reviewCount", "reviews")].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// Whether the panel beside the text is shown; kept for books and for people.
async fn panel(ctx: &ExtensionContext, key: &str) -> bool {
    sdk::read_store(ctx, "settings").await.unwrap_or_default()[key] != false
}

async fn draw_book(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = top(state);
    let (path, title) = (ui::text(&screen, "book"), ui::text(&screen, "name"));
    let url = page(path).ok_or("That book has no page")?;
    let mut view = ui::View::default();
    let book = match load_page(url.clone(), "BookPageTitleSection", fresh, read_book).await {
        Ok(book) => book,
        Err(reason) => return Ok(shared::failed(state, view, "The book could not be loaded", &reason, None)),
    };
    let mut actions = vec![
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Toggle Metadata", "panel", "books"),
        view.action("Copy Title", "copy", title),
        view.action("Copy URL", "copy", url.as_str()),
    ];
    let cover = ui::text(&book, "cover");
    if !cover.is_empty() {
        actions.push(view.action("Copy Cover URL", "copy", cover));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let mut facts = vec![];
    if panel(ctx, "books").await {
        facts.push(link("Author", ui::text(&book, "author"), ui::text(&book, "authorUrl")));
        facts.push(label("Format", ui::text(&book, "format")));
        facts.push(label("Published", ui::text(&book, "published")));
        facts.push(link("Community Reviews", &statistics(&book), &format!("{url}#CommunityReviews")));
        let genres: Vec<String> = list(&book["genres"]).iter().map(show).collect();
        facts.extend(shared::tags("Genres", &genres));
        facts.retain(|fact| fact["props"]["text"] != "");
    }
    Ok(shared::finish(state, view, title, shared::detail(&book_text(&book), facts, &actions)))
}

async fn draw_person(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = top(state);
    let (path, title) = (ui::text(&screen, "person"), ui::text(&screen, "name"));
    let url = page(path).ok_or("That person has no page")?;
    let mut view = ui::View::default();
    let person = match load_page(url.clone(), "ontainer", fresh, read_person).await {
        Ok(person) => person,
        Err(reason) => return Ok(shared::failed(state, view, "The page could not be loaded", &reason, None)),
    };
    let actions = [
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Toggle Metadata", "panel", "people"),
        view.action("Copy URL", "copy", url.as_str()),
        view.action("Refresh", "refresh", Value::Null),
    ];
    if person["private"] == true {
        let text = "This profile is private. Only people who made their profile public can be shown.";
        return Ok(shared::finish(state, view, title, shared::detail(text, vec![], &actions)));
    }
    let name = Some(ui::text(&person, "name")).filter(|name| !name.is_empty()).unwrap_or(title);
    let mut parts = vec![format!("# {}", ui::escape_markdown(name))];
    if !ui::text(&person, "image").is_empty() {
        parts.push(format!("![]({})", ui::text(&person, "image")));
    }
    parts.push(match ui::text(&person, "description") {
        "" => format!("[View the full profile on Goodreads]({url})"),
        text => format!("{text} [more]({url})"),
    });
    let rating = ui::text(&person, "rating");
    let statistics = statistics(&person);
    if !rating.is_empty() {
        parts.push(format!("### Books by {}\n\nAverage rating {} · {}", ui::escape_markdown(name), ui::escape_markdown(rating), ui::escape_markdown(&statistics)));
    }
    let mut facts = vec![];
    if panel(ctx, "people").await {
        for (heading, key) in [("Website", "website"), ("Twitter", "twitter"), ("Genre", "genres")] {
            facts.extend(list(&person[key]).iter().map(|fact| link(heading, ui::text(fact, "text"), ui::text(fact, "url"))));
        }
        facts.push(label("Rating", rating));
        facts.push(label("Community Reviews", &statistics));
        facts.retain(|fact| fact["props"]["text"] != "");
    }
    Ok(shared::finish(state, view, title, shared::detail(&parts.join("\n\n"), facts, &actions)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let people = command == "search-people-page";
    let given = show(&payload["argumentValues"][if people { "name" } else { "title" }]);
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": given})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "book" => {
                    push(state, json!({"book": data["path"], "name": data["title"]}));
                    // A list of recent books that cannot be saved is no reason to hide the book.
                    let _ = sdk::update_store(ctx, "recent", move |store| {
                        add_recent(store, data);
                        Ok(())
                    })
                    .await;
                }
                "forget" => forget(ctx, Some(show(&data))).await?,
                "forget-all" => forget(ctx, None).await?,
                "panel" => {
                    let key = if data == "people" { "people" } else { "books" };
                    let shown = panel(ctx, key).await;
                    shared::remember(ctx, "settings", key, json!(!shown)).await?;
                }
                _ => {}
            }
            false
        }
    };
    let screen = top(state);
    if screen["book"].is_string() {
        draw_book(ctx, state, fresh).await
    } else if screen["person"].is_string() {
        draw_person(ctx, state, fresh).await
    } else if people {
        draw_people(state, fresh).await
    } else {
        draw_books(ctx, state, fresh).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_book_page_is_read() {
        let book = read_book(
            r##"<div class="BookCover"><img src="https://m.media-amazon.com/a.jpg"></div><div class="BookPageTitleSection"><h1>Дюна</h1></div>
            <div class="DetailsLayoutRightParagraph"><div><span class="Formatted">A <i>desert</i> *planet*.<br><a href="/x">Link</a><a href="javascript:x">bad</a><script>no</script></span></div></div>
            <div class="FeaturedDetails"><p>658 pages, Hardcover</p><p>First published June 1, 1965</p></div>
            <div class="AuthorPreview"><a class="ContributorLink" href="https://www.goodreads.com/author/show/58"><span>Frank Herbert</span></a></div>
            <div class="ReviewsSectionStatistics"><div class="RatingStatistics__rating">4.29</div>
              <div class="RatingStatistics__meta" aria-label="1,744,072 ratings and 92,467 reviews"><span>1,744,072<!-- --> ratings</span></div></div>
            <div class="RatingsHistogram__bar"><div class="RatingsHistogram__labelTotal">912,065 (52%)</div></div>
            <div class="RatingsHistogram__bar"><div class="RatingsHistogram__labelTotal">9 (&lt;1%)</div></div>
            <div class="BookPageMetadataSection__genres"><a>Fantasy</a><a>Classics</a></div>
            <article class="ReviewCard"><div class="ReviewerProfile__name"><a>Ann</a></div>
              <section class="ReviewCard__row"><div class="ShelfStatus"><span class="RatingStars" aria-label="Rating 4 out of 5"></span></div><span><a href="https://www.goodreads.com/review/show/1">May 1, 2020</a></span></section>
              <section class="ReviewText__content"><span>Good <b>book</b></span></section></article>"##,
        );
        assert_eq!((&book["title"], &book["author"], &book["rating"], &book["ratings"], &book["reviewCount"]), (&json!("Дюна"), &json!("Frank Herbert"), &json!("4.29"), &json!("1,744,072"), &json!("92,467")));
        assert_eq!(book["description"], "A *desert* \\*planet\\*\\.\n\n[Link](https://www.goodreads.com/x)bad");
        assert_eq!(book["histogram"], json!([{"count": "912,065", "percent": 52.0}, {"count": "9", "percent": 1.0}]));
        assert_eq!(book["reviews"][0], json!({"name": "Ann", "date": "May 1, 2020", "url": "https://www.goodreads.com/review/show/1", "stars": 4, "body": "Good book"}));
        assert_eq!((&book["published"], &book["genres"]), (&json!("First published June 1, 1965"), &json!(["Fantasy", "Classics"])));
        assert!(book_text(&book).contains("⭐️⭐️⭐️⭐️ · May 1, 2020"));
        assert!(!book_text(&read_book("")).is_empty());
    }

    #[test]
    fn people_are_read() {
        let row = |cells: &str| format!("<table><tr>{cells}</tr></table>");
        let person = r#"<td><a href="/author/show/58"><img src="https://i.gr/a.jpg"></a></td><td><a href="/author/show/58">Frank Herbert</a><a>302 books</a><a>5 friends</a></td>"#;
        assert_eq!(read_people(&row(person)), json!([{"name": "Frank Herbert", "books": "302 books", "friends": "5 friends", "path": "/author/show/58", "image": "https://i.gr/a.jpg"}]));
        for other in ["", "<td><a href='/x'></a><a>Text</a></td>", "<td><a href='/author/1'></a></td>"] {
            assert_eq!(read_people(&row(other)), json!([]));
        }
        let page = read_person(
            r#"<div class="rightContainer"><h1 class="authorName"><span>Frank Herbert</span></h1>
            <div class="dataTitle">Born</div>in Tacoma<div class="dataTitle">Website</div><div class="dataItem"><a href="http://dune.com">dune.com</a></div>
            <div class="dataTitle">Twitter</div><div class="dataTitle">Genre</div><div class="dataItem"><a href="/genres/sf">Science Fiction</a>, <a href="/genres/f">Fantasy</a></div>
            <div class="aboutAuthorInfo"><span>Born in <b>1920</b></span></div><div class="hreview-aggregate"><span class="average">4.1</span><span class="votes"> 3,000 </span><span class="count">20</span></div></div>"#,
        );
        assert_eq!((&page["name"], &page["private"], &page["description"]), (&json!("Frank Herbert"), &json!(false), &json!("Born in **1920**")));
        assert_eq!((&page["website"], &page["twitter"]), (&json!([{"text": "dune.com", "url": "http://dune.com/"}]), &json!([])));
        assert_eq!((list(&page["genres"]).len(), &page["genres"][0]["url"]), (2, &json!("https://www.goodreads.com/genres/sf")));
        assert_eq!(statistics(&page), "3,000 ratings · 20 reviews");
        assert_eq!(read_person("<div id=privateProfile></div>")["private"], true);
    }

    #[test]
    fn only_pages_of_the_site_are_loaded() {
        assert_eq!(page("/book/show/1-dune").as_deref(), Some("https://www.goodreads.com/book/show/1-dune"));
        for bad in ["https://evil.com/x", "//evil.com", "http://www.goodreads.com/x", "javascript:x"] {
            assert_eq!(page(bad), None, "{bad}");
        }
    }

    #[test]
    fn recent_books_are_few_and_not_repeated() {
        let mut store = json!({"books": "broken"});
        for id in (0..12).chain([5]) {
            add_recent(&mut store, json!({"id": id.to_string()}));
        }
        let ids: Vec<&str> = list(&store["books"]).iter().map(|book| ui::text(book, "id")).collect();
        assert_eq!(ids, ["5", "11", "10", "9", "8", "7", "6", "4", "3", "2"]);
    }

    #[test]
    fn bars_are_always_eighteen_signs() {
        for (percent, filled) in [(0.0, 0), (1.0, 1), (50.0, 9), (52.0, 10), (100.0, 18)] {
            assert_eq!((bar(percent).chars().count(), bar(percent).matches('█').count()), (18, filled), "{percent}");
        }
    }
}
