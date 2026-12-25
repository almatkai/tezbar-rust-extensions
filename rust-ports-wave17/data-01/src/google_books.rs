//! Search in Google Books, as a list, as covers, or as covers by category.
use crate::{
    files,
    kit::{self, text, After, App, Fact, Fault, Page, Row, View},
};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://www.googleapis.com/books/v1/volumes";
const KEYS: &str = "https://console.cloud.google.com/apis/credentials";
const FIELDS: &str = "items(id,selfLink,volumeInfo(title,subtitle,authors,description,categories,imageLinks/thumbnail,publisher,publishedDate,pageCount,averageRating,ratingsCount,printType,language,maturityRating,industryIdentifiers(type,identifier),infoLink),saleInfo(retailPrice(amount,currencyCode),listPrice(amount,currencyCode),isEbook,buyLink))";
const STORE: &str = "view";
const MODES: [(&str, &str); 3] = [("list", "View as List"), ("grid", "View as Covers"), ("categorized-grid", "View as Covers by Category")];
const IMAGE_LIMIT: usize = 20 * 1024 * 1024;

// ---------------------------------------------------------------- one book

fn strings(value: &Value) -> Vec<String> {
    kit::array(value).iter().filter_map(Value::as_str).map(|one| ui::clean_line(one, 200)).filter(|one| !one.is_empty()).take(20).collect()
}

fn price(sale: &Value) -> String {
    let Some(price) = ["retailPrice", "listPrice"].iter().map(|name| &sale[*name]).find(|price| price.is_object()) else { return String::new() };
    let Some(amount) = kit::number(&price["amount"]) else { return String::new() };
    if amount == 0.0 {
        return "Free".into();
    }
    let currency = ui::clean_line(text(price, "currencyCode"), 10);
    match currency.as_str() {
        "USD" => format!("${amount:.2}"),
        "EUR" => format!("€{amount:.2}"),
        "GBP" => format!("£{amount:.2}"),
        "JPY" | "KRW" | "VND" => format!("{} {currency}", kit::grouped(amount)),
        _ => format!("{amount:.2} {currency}").trim().to_owned(),
    }
}

/// Descriptions may contain a little HTML.
fn plain(raw: &str) -> String {
    let mut out = String::new();
    let mut tag: Option<String> = None;
    for c in raw.chars() {
        match (&mut tag, c) {
            (None, '<') => tag = Some(String::new()),
            (Some(name), '>') => {
                let name = name.trim_matches(['/', ' ']).to_lowercase();
                if name == "p" || name == "br" {
                    out.push_str("\n\n");
                }
                tag = None;
            }
            (Some(name), c) => name.push(c),
            (None, c) => out.push(c),
        }
    }
    // What looked like a tag to the end was only a "less than" sign.
    if let Some(rest) = tag {
        out.push('<');
        out.push_str(&rest);
    }
    out.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ").replace("&amp;", "&")
}

/// A new paragraph after every third sentence, so that a long text can be read.
fn paragraphs(raw: &str) -> String {
    let mut out = String::new();
    let (mut sentences, mut before) = (0, ' ');
    for c in raw.chars() {
        out.push(c);
        if c == '\n' {
            sentences = 0;
        } else if c == ' ' && matches!(before, '.' | '?' | '!') {
            sentences += 1;
            if sentences == 3 {
                out.push_str("\n\n");
                sentences = 0;
            }
        }
        before = c;
    }
    out
}

fn cover(thumbnail: &str) -> String {
    let secure = thumbnail.replacen("http://", "https://", 1);
    let Ok(mut url) = url::Url::parse(&secure) else { return String::new() };
    let pairs: Vec<(String, String)> = url.query_pairs().map(|(name, value)| if name == "zoom" { (name.into(), "3".into()) } else { (name.into(), value.into()) }).collect();
    if !pairs.is_empty() {
        url.query_pairs_mut().clear().extend_pairs(pairs);
    }
    if url.scheme() == "https" { url.into() } else { String::new() }
}

/// What the screens need of a volume, or `None` when it has no title.
fn book(item: &Value) -> Option<Value> {
    let (info, sale) = (&item["volumeInfo"], &item["saleInfo"]);
    let title = ui::clean_line(text(info, "title"), 400);
    if title.is_empty() {
        return None;
    }
    let isbn = |kind: &str| kit::array(&info["industryIdentifiers"]).iter().find(|one| text(one, "type") == kind).map(|one| ui::clean_line(text(one, "identifier"), 40));
    let maturity = text(info, "maturityRating");
    let link = [text(info, "infoLink"), text(item, "selfLink")].into_iter().find(|link| !link.is_empty()).unwrap_or_default();
    Some(json!({
        "id": kit::id(&item["id"]), "title": title, "subtitle": ui::clean_line(text(info, "subtitle"), 400), "authors": strings(&info["authors"]),
        "about": ui::bounded(&plain(text(info, "description")), 30_000), "publisher": ui::clean_line(text(info, "publisher"), 200),
        "published": ui::clean_line(text(info, "publishedDate"), 40), "pages": kit::number(&info["pageCount"]).filter(|pages| *pages > 0.0),
        "rating": kit::number(&info["averageRating"]), "ratings": kit::number(&info["ratingsCount"]).filter(|count| *count > 0.0),
        "language": ui::clean_line(text(info, "language"), 20).to_uppercase(), "maturity": if maturity == "NOT_MATURE" { "" } else { maturity },
        "price": price(sale), "ebook": sale["isEbook"].as_bool(), "isbn": isbn("ISBN_13").or_else(|| isbn("ISBN_10")), "categories": strings(&info["categories"]),
        "link": link.replacen("http://", "https://", 1), "buy": text(sale, "buyLink"), "cover": cover(text(&info["imageLinks"], "thumbnail")), "type": kit::title_case(text(info, "printType")),
    }))
}

fn authors(book: &Value) -> String {
    strings(&book["authors"]).join(", ")
}

fn category(book: &Value) -> String {
    strings(&book["categories"]).into_iter().next().unwrap_or_else(|| "Other".into())
}

fn counted(count: usize) -> String {
    format!("{count} {}", if count == 1 { "book" } else { "books" })
}

fn facts(book: &Value) -> Vec<Fact> {
    let whole = |name: &str| kit::number(&book[name]).map(kit::grouped).unwrap_or_default();
    let rating = kit::number(&book["rating"]).map(|rating| {
        let count = whole("ratings");
        if count.is_empty() { format!("{rating}/5") } else { format!("{rating}/5 ({count} ratings)") }
    });
    let word = |name: &str| text(book, name).to_owned();
    vec![
        Fact::Label("Type", if word("type").is_empty() { "Book".into() } else { word("type") }),
        Fact::Label("Author", authors(book)),
        Fact::Label("Publisher", word("publisher")),
        Fact::Label("Published", word("published")),
        Fact::Line,
        Fact::Label("Pages", whole("pages")),
        Fact::Label("Rating", rating.unwrap_or_default()),
        Fact::Label("Language", word("language")),
        Fact::Label("Maturity", kit::title_case(text(book, "maturity"))),
        Fact::Line,
        Fact::Label("Price", word("price")),
        Fact::Label("eBook", kit::show(&book["ebook"])),
        Fact::Label("ISBN", word("isbn")),
        Fact::Tags("Categories", strings(&book["categories"]).into_iter().map(|name| (name, "blue")).collect()),
        Fact::Line,
        Fact::Link("Google Books", "Open".into(), word("link")),
        Fact::Link("Buy", "Purchase".into(), word("buy")),
    ]
}

fn blank_cover() -> String {
    let drawing = "<svg xmlns='http://www.w3.org/2000/svg' width='200' height='300'><rect width='200' height='300' rx='8' fill='#7a8699'/><path d='M60 100h80M60 125h80M60 150h50' stroke='#fff' stroke-width='8'/></svg>";
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(drawing))
}

/// The ending of a picture file, from its first bytes.
fn picture(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => Some(".jpg"),
        [0x89, b'P', b'N', b'G', ..] => Some(".png"),
        [b'G', b'I', b'F', b'8', ..] => Some(".gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(".webp"),
        _ => None,
    }
}

async fn fetch_cover(book: &Value) -> Result<(Vec<u8>, &'static str), Fault> {
    let url = text(book, "cover");
    let reply = kit::read(|| Request::get(url).follow().limit(IMAGE_LIMIT).timeout(30)).await?;
    if !reply.ok() {
        return Err(Fault::titled("Cover Not Loaded", format!("Google Books answered with HTTP {}.", reply.status)));
    }
    let ending = picture(&reply.body).ok_or_else(|| Fault::titled("Cover Not Loaded", "Google Books sent no picture."))?;
    Ok((reply.body, ending))
}

// ---------------------------------------------------------------- screens

struct Books<'a> {
    key: &'a str,
}

impl Books<'_> {
    async fn search(&self, query: &str) -> Result<Vec<Value>, Fault> {
        let mut pairs = vec![("q", query), ("maxResults", "40"), ("fields", FIELDS)];
        if !self.key.is_empty() {
            pairs.push(("key", self.key));
        }
        let url = kit::address(API, &pairs);
        let reply = kit::read(|| Request::get(url.as_str())).await?;
        let get = Some(("Get an API Key", KEYS));
        match reply.status {
            429 if self.key.is_empty() => {
                let message = "Everyone who searches without a key shares one daily quota of Google Books, and it is used up. Add your own free key in the extension settings.";
                return Err(Fault::setup("Google Books Needs an API Key Now", message, get));
            }
            400 | 401 | 403 if !self.key.is_empty() => {
                let message = "Google did not accept the API key in the extension settings. Check the key, and that the Books API is turned on for its project.";
                return Err(Fault::setup("API Key Not Accepted", message, get));
            }
            _ => {}
        }
        let answer = kit::judge(reply, "Google Books")?;
        Ok(kit::array(&answer["items"]).iter().filter_map(book).collect())
    }

    fn results(&self, screen: &Value, view: &mut View) -> Page {
        let books = kit::array(&screen["books"]);
        let mode = MODES.iter().find(|(mode, _)| *mode == text(screen, "mode")).map_or("list", |(mode, _)| mode);
        let (grid, details) = (mode != "list", screen["details"] == true);
        let mut groups: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
        for one in books {
            groups.entry(category(one)).or_default().push(one);
        }
        // A category of the search before may not exist any more.
        let wanted = Some(text(screen, "category")).filter(|wanted| groups.contains_key(*wanted)).unwrap_or_default().to_owned();

        let mut shared = vec![];
        if !grid {
            shared.push(view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null));
        }
        shared.extend(MODES.iter().filter(|(other, _)| *other != mode).map(|(other, title)| view.action(title, "mode", *other)));
        shared.push(view.action("Clear Search", "clear", Value::Null));
        shared.push(kit::refresh(view));

        let mut children = vec![];
        if books.is_empty() {
            let asked = !text(screen, "query").is_empty();
            let (title, hint) = if asked { ("No Books Found", "Try other words, a title or an author.") } else { ("Search Google Books", "Type a title, an author or a subject.") };
            children.push(ui::empty(if grid { "Grid.EmptyView" } else { "List.EmptyView" }, title, hint, &shared));
        } else {
            let all = (String::new(), format!("All ({})", books.len()));
            let options: Vec<(String, String)> = std::iter::once(all).chain(groups.iter().map(|(name, books)| (name.clone(), format!("{name} ({})", books.len())))).collect();
            children.push(view.dropdown("Category", &wanted, "category", options.iter().map(|(value, title)| (value.as_str(), title.as_str()))));
        }
        if mode == "grid" {
            children.extend(books.iter().filter(|one| wanted.is_empty() || category(one) == wanted).map(|one| self.tile(one, view, &shared)));
        } else {
            for (name, group) in groups.iter().filter(|(name, _)| wanted.is_empty() || **name == wanted) {
                let rows = group.iter().map(|one| if grid { self.tile(one, view, &shared) } else { self.row(one, details, view, &shared) }).collect();
                let kind = if grid { "Grid.Section" } else { "List.Section" };
                children.push(ui::node(kind, json!({"title": name, "subtitle": counted(group.len())}), rows));
            }
        }
        let mut props = json!({"__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"), "searchBarPlaceholder": "Search Google Books"});
        if grid {
            (props["columns"], props["aspectRatio"], props["fit"]) = (json!(5), json!("2/3"), json!("fill"));
        } else {
            props["isShowingDetail"] = json!(details && !books.is_empty());
        }
        Page::new("Google Books", ui::node(if grid { "Grid" } else { "List" }, props, children))
    }

    fn actions(&self, book: &Value, view: &mut View, shared: &[String]) -> Vec<String> {
        let mut actions = vec![];
        if !text(book, "link").is_empty() {
            actions.push(view.action("Open in Google Books", "open", text(book, "link")));
        }
        actions.push(view.action("Show Description", "push", json!({"kind": "about", "book": book})));
        if !text(book, "cover").is_empty() {
            actions.push(view.action("Show Cover", "push", json!({"kind": "cover", "book": book})));
        }
        if !text(book, "buy").is_empty() {
            actions.push(view.action("Open Shop Page", "open", text(book, "buy")));
        }
        for (title, value, said) in [("Copy Link", text(book, "link").to_owned(), "Link Copied"), ("Copy Author", authors(book), "Author Copied"), ("Copy ISBN", text(book, "isbn").to_owned(), "ISBN Copied")] {
            if !value.is_empty() {
                actions.push(kit::copy(view, title, &value, said));
            }
        }
        actions.extend_from_slice(shared);
        actions
    }

    fn row(&self, book: &Value, details: bool, view: &mut View, shared: &[String]) -> Value {
        let mut accessories = vec![];
        if !details {
            accessories.push(kit::note(text(book, "published")));
            if let Some(rating) = kit::number(&book["rating"]) {
                accessories.push(kit::note(format!("★ {rating}/5")));
            }
            if let Some(pages) = kit::number(&book["pages"]) {
                accessories.push(kit::note(format!("{} p", kit::grouped(pages))));
            }
        }
        let writers = authors(book);
        let subtitle = if details { "" } else if writers.is_empty() { "Unknown Author" } else { &writers };
        let icon = if text(book, "cover").is_empty() { json!("📕") } else { json!(text(book, "cover")) };
        let mut row = Row { id: text(book, "id"), title: text(book, "title"), subtitle, icon, accessories, actions: self.actions(book, view, shared), ..Row::default() }.build();
        if details {
            kit::aside(&mut row, "", facts(book));
        }
        row
    }

    fn tile(&self, book: &Value, view: &mut View, shared: &[String]) -> Value {
        let writers = authors(book);
        let cover = if text(book, "cover").is_empty() { blank_cover() } else { text(book, "cover").to_owned() };
        let subtitle = if writers.is_empty() { "Unknown Author" } else { &writers };
        ui::node("Grid.Item", json!({"id": text(book, "id"), "content": cover, "title": text(book, "title"), "subtitle": subtitle, "actionIds": self.actions(book, view, shared)}), vec![])
    }
}

fn about(book: &Value, view: &mut View) -> Page {
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(text(book, "title")));
    if !text(book, "subtitle").is_empty() {
        markdown += &format!("**{}**\n\n", ui::escape_markdown(text(book, "subtitle")));
    }
    if !authors(book).is_empty() {
        markdown += &format!("*{}*\n\n", ui::escape_markdown(&authors(book)));
    }
    let words = paragraphs(text(book, "about"));
    let words = if words.trim().is_empty() { "Google Books has no description of this book." } else { &words };
    markdown += &ui::escape_markdown(words);
    let mut actions = vec![];
    if !text(book, "link").is_empty() {
        actions.push(view.action("Open in Google Books", "open", text(book, "link")));
    }
    if !text(book, "about").trim().is_empty() {
        actions.push(kit::copy(view, "Copy Description", text(book, "about").trim(), "Description Copied"));
    }
    Page::new(text(book, "title"), kit::detail(&markdown, facts(book), actions))
}

impl App for Books<'_> {
    fn home(&self, _: &Value) -> Value {
        json!({"server": true, "query": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !text(screen, "kind").is_empty() {
            return Ok(());
        }
        if screen["mode"].is_null() {
            // A lost choice only means the usual list.
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            (screen["mode"], screen["details"]) = (json!(text(&saved, "mode")), json!(saved["details"] == true));
        }
        screen["books"] = json!([]);
        let query = text(screen, "query").to_owned();
        if !query.is_empty() {
            screen["books"] = Value::Array(self.search(&query).await?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let book = &screen["book"];
        match text(screen, "kind") {
            "about" => about(book, view),
            "cover" => {
                let url = text(book, "cover");
                let actions = vec![view.action("Download Cover", "download", Value::Null), view.action("Copy Image", "image", Value::Null), kit::copy(view, "Copy Image Address", url, "Address Copied")];
                Page::new(text(book, "title"), kit::detail(&format!("![{}]({url})", ui::escape_markdown(text(book, "title"))), vec![], actions))
            }
            _ => self.results(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "mode" => screen["mode"] = data,
            "details" => screen["details"] = json!(screen["details"] != true),
            "category" => {
                screen["category"] = json!(text(&payload["formValues"], "value"));
                return Ok(After::Redraw);
            }
            "clear" => {
                (screen["query"], screen["books"], screen["category"]) = (json!(""), json!([]), json!(""));
                return Ok(After::Redraw);
            }
            "download" => {
                let (bytes, ending) = fetch_cover(&screen["book"]).await?;
                let path = files::save(text(&screen["book"], "title"), "book", &format!("_cover{ending}"), bytes).await?;
                files::reveal(ctx, &path).await?;
                return Ok(After::Said("Cover Saved to Downloads".into(), path.file_name().unwrap_or_default().to_string_lossy().into()));
            }
            "image" => {
                let (bytes, ending) = fetch_cover(&screen["book"]).await?;
                let path = ctx.paths.data_dir.join(format!("cover{ending}"));
                tokio::fs::write(&path, bytes).await.map_err(|_| "The cover could not be prepared for the clipboard".to_owned())?;
                let reply = ctx.host("host.clipboard.writeImage", json!({"path": path.to_string_lossy()})).await?;
                ui::checked(reply, "Tezbar could not copy the image")?;
                return Ok(After::Said("Image Copied".into(), String::new()));
            }
            _ => return Ok(After::Redraw),
        }
        let kept = json!({"mode": screen["mode"], "details": screen["details"]});
        kit::change(ctx, STORE, move |store| {
            *store = kept;
            Ok(())
        })
        .await?;
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let books = Books { key: text(&payload["preferences"], "apiKey").trim() };
    kit::serve(&books, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_and_covers() {
        let price_of = |amount: Value, currency: &str| price(&json!({"retailPrice": {"amount": amount, "currencyCode": currency}}));
        assert_eq!([price_of(json!(9.5), "USD"), price_of(json!(0), "USD"), price_of(json!(1200), "JPY"), price_of(json!(1), "KZT"), price_of(json!(null), "USD")], ["$9.50", "Free", "1,200 JPY", "1.00 KZT", ""]);
        assert_eq!(cover("http://books.google.com/content?id=a&zoom=1&edge=curl"), "https://books.google.com/content?id=a&zoom=3&edge=curl");
        assert_eq!((cover(""), cover("ftp://a.example/x")), (String::new(), String::new()));
    }

    #[test]
    fn descriptions_become_plain_text() {
        assert_eq!(plain("<p>Раз &amp; <b>два</b></p>a<br/>b"), "\n\nРаз & два\n\na\n\nb");
        assert_eq!((plain("1 < 2 😀"), plain("")), ("1 < 2 😀".into(), String::new()));
        assert_eq!(paragraphs("A. B? C! D. E"), "A. B? C! \n\nD. E");
    }

    #[test]
    fn odd_volumes_do_no_harm() {
        for odd in [json!(null), json!({"volumeInfo": 5}), json!({"volumeInfo": {"title": " "}})] {
            assert!(book(&odd).is_none());
        }
        let one = book(&json!({"volumeInfo": {"title": "Мост", "industryIdentifiers": [{"type": "ISBN_10", "identifier": "1"}], "maturityRating": "NOT_MATURE", "authors": [1, "А"]}})).unwrap();
        assert_eq!((text(&one, "isbn"), text(&one, "maturity"), authors(&one).as_str(), category(&one).as_str()), ("1", "", "А", "Other"));
        assert_eq!((picture(b"<html>"), picture(&[0xff, 0xd8, 0xff, 0]), picture(&[])), (None, Some(".jpg"), None));
    }
}
