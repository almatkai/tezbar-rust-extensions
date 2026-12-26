//! Caschys Blog: the articles of stadt-bremerhaven.de from its feed, and tips to the editors by mail.
use crate::{
    html,
    kit::{self, text, After, App, Fault, Page, Row, View},
    net::{address, Service},
};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const HOME: &str = "https://www.stadt-bremerhaven.de";
const FEED: &str = "https://stadt-bremerhaven.de/feed/";
const PRIVACY: &str = "https://stadt-bremerhaven.de/datenschutzerklaerung/";
const HOSTS: [&str; 2] = ["stadt-bremerhaven.de", "www.stadt-bremerhaven.de"];
const STORE: &str = "articles";
/// Ten minutes.
const FRESH: i64 = 600;
const FOUND_AT_MOST: usize = 50;

struct Blog;

fn service() -> Service {
    Service { name: "Caschys Blog", reason: |_| None, secret: String::new() }
}

/// Text of the feed, which may hold HTML, on one line.
fn words(raw: &str) -> String {
    kit::line(&html::line(html::page(raw).tree.root()))
}

/// The articles of one page of the feed, or `None` when it is not a feed.
fn read(feed: &str) -> Option<Vec<Value>> {
    let options = roxmltree::ParsingOptions { nodes_limit: 200_000, ..Default::default() };
    let document = roxmltree::Document::parse_with_options(feed.trim_start_matches('\u{feff}'), options).ok()?;
    let channel = document.root_element().children().find(|node| node.has_tag_name("channel"))?;
    let mut articles = vec![];
    for item in channel.children().filter(|node| node.has_tag_name("item")).take(200) {
        let field = |name: &str| {
            let node = item.children().find(|node| node.is_element() && node.tag_name().name() == name);
            node.map(|node| node.descendants().filter(|part| part.is_text()).filter_map(|part| part.text()).collect::<String>()).unwrap_or_default()
        };
        let categories: Vec<String> = item.children().filter(|node| node.has_tag_name("category")).filter_map(|node| node.text()).map(words).filter(|name| !name.is_empty()).take(30).collect();
        let title = words(&field("title"));
        let (link, content, about) = (web::safe_link(field("link").trim()), field("encoded"), field("description"));
        let guid = ui::clean_line(&field("guid"), 600);
        let key = [guid.as_str(), link.as_deref().unwrap_or_default()].into_iter().find(|key| !key.is_empty()).map_or_else(|| format!("{title}:{}", field("pubDate")), str::to_owned);
        let at = chrono::DateTime::parse_from_rfc2822(field("pubDate").trim()).map_or(0, |at| at.timestamp());
        articles.push(json!({
            "key": key, "title": if title.is_empty() { "Untitled article".into() } else { title }, "link": link, "at": at, "author": words(&field("creator")), "categories": categories,
            "about": ui::bounded(&words(&about), 2000), "content": ui::bounded(if content.trim().is_empty() { &about } else { &content }, 150_000),
        }));
    }
    Some(articles)
}

/// One page of the feed. The blog may send the request on, but only to itself.
async fn page(number: usize, size: usize, query: &str) -> Result<Vec<Value>, Fault> {
    let (size, number) = (size.to_string(), number.to_string());
    let mut pairs = vec![("feed", "rss2"), ("posts_per_page", size.as_str()), ("paged", number.as_str())];
    if !query.is_empty() {
        pairs.push(("s", query));
    }
    let mut target = address(FEED, &pairs);
    for _ in 0..=5 {
        let request = || web::Request::get(&target).header("Accept", "application/rss+xml, application/xml, text/xml").timeout(15).limit(5 * 1024 * 1024);
        let reply = service().ask(request).await?;
        if !(300..400).contains(&reply.status) {
            // WordPress answers with 404 for a page after the last one.
            if reply.status == 404 && number != "1" {
                return Ok(vec![]);
            }
            if !reply.ok() {
                return Err(service().refused(&reply));
            }
            let feed = reply.text();
            return kit::blocking(move || read(&feed)).await?.ok_or_else(|| Fault::titled("Unexpected Page", "Caschys Blog sent something that is not a feed of articles. Try again later, or open the blog in your browser.").with("Open Caschys Blog", "open", HOME));
        }
        let next = reply.header("location").and_then(|next| Url::parse(&target).ok()?.join(next).ok());
        let next = next.filter(|next| next.scheme() == "https" && next.host_str().is_some_and(|host| HOSTS.contains(&host)));
        target = next.ok_or_else(|| Fault::titled("Unexpected Address", "The feed of Caschys Blog wants to go on at another address, which is not the blog's own."))?.into();
    }
    Err(Fault::titled("Unexpected Address", "The feed of Caschys Blog sent the request on too many times."))
}

/// Adds the new articles, newest first, and says how many there were.
fn add(rows: &mut Vec<Value>, more: Vec<Value>, most: usize) -> usize {
    let before = rows.len();
    let mut seen: HashSet<String> = rows.iter().map(|row| text(row, "key").to_owned()).collect();
    for article in more {
        if rows.len() < most && seen.insert(text(&article, "key").to_owned()) {
            rows.push(article);
        }
    }
    let added = rows.len() - before;
    rows.sort_by_key(|row| std::cmp::Reverse(row["at"].as_i64()));
    added
}

fn number(payload: &Value, setting: &str, usual: usize, most: usize) -> usize {
    kit::pref(payload, setting).parse::<usize>().ok().filter(|number| *number > 0).unwrap_or(usual).min(most)
}

async fn latest(ctx: &ExtensionContext, payload: &Value, screen: &mut Value, force: bool) -> Result<(), Fault> {
    let (size, most) = (number(payload, "postsPerPage", 30, 50), number(payload, "maxPosts", 90, 200));
    // A copy that cannot be read is replaced below.
    let mut kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let usable = !kit::array(&kept["rows"]).is_empty();
    let age = kept["at"].as_i64().map_or(i64::MAX, |at| chrono::Utc::now().timestamp().saturating_sub(at));
    let fresh = usable && kept["most"] == json!(most) && (0..FRESH).contains(&age);
    screen["old"] = json!(false);
    if fresh && !force {
        screen["rows"] = kept["rows"].take();
        return Ok(());
    }
    let mut rows = vec![];
    let result = async {
        for place in 1..=most {
            let found = page(place, size, "").await?;
            if add(&mut rows, found, most) == 0 || rows.len() >= most {
                break;
            }
        }
        if rows.is_empty() { Err(Fault::titled("No Articles", "The feed of Caschys Blog has no articles at the moment.")) } else { Ok(()) }
    };
    if let Err(fault) = result.await {
        if !usable {
            return Err(fault);
        }
        screen["old"] = json!(true);
        screen["rows"] = kept["rows"].take();
        return Ok(());
    }
    let copy = json!({"at": chrono::Utc::now().timestamp(), "most": most, "rows": rows});
    let save = move |store: &mut Value| {
        *store = copy;
        Ok(())
    };
    sdk::update_store(ctx, STORE, save).await?;
    screen["rows"] = rows.into();
    Ok(())
}

async fn search(screen: &mut Value) -> Result<(), Fault> {
    let query = text(screen, "query").trim().to_owned();
    (screen["rows"], screen["next"]) = (json!([]), Value::Null);
    if query.chars().count() < 2 {
        return Ok(());
    }
    let mut rows = vec![];
    if add(&mut rows, page(1, 20, &query).await?, FOUND_AT_MOST) > 0 && rows.len() < FOUND_AT_MOST {
        screen["next"] = json!(2);
    }
    screen["rows"] = rows.into();
    Ok(())
}

fn date(article: &Value, format: &str) -> Option<String> {
    let at = article["at"].as_i64().filter(|at| *at != 0)?;
    Some(chrono::DateTime::from_timestamp(at, 0)?.with_timezone(&chrono::Local).format(format).to_string())
}

fn shortened(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    format!("{}…", text.chars().take(most - 1).collect::<String>().trim_end())
}

fn names(article: &Value) -> Vec<&str> {
    kit::array(&article["categories"]).iter().filter_map(Value::as_str).collect()
}

fn row(article: &Value, home: bool, view: &mut View) -> Value {
    let mut actions = vec![view.action("Show Article", "push", json!({"kind": "article", "article": article}))];
    actions.extend(links(article, view));
    if home {
        actions.push(view.action("Refresh Articles", "renew", Value::Null));
        kit::key(view, "r");
        actions.push(view.action("Submit Tip", "push", json!({"kind": "tip"})));
        kit::key(view, "t");
    }
    let mut accessories = vec![kit::note(date(article, "%Y-%m-%d").unwrap_or_default()), kit::note(text(article, "author"))];
    accessories.extend(names(article).first().map(|name| kit::tag(*name, "blue")));
    Row { id: text(article, "key"), title: text(article, "title"), subtitle: &shortened(text(article, "about"), 100), icon: kit::glyph("📄"), accessories, actions }.build()
}

fn links(article: &Value, view: &mut View) -> Vec<String> {
    let Some(link) = article["link"].as_str() else { return vec![] };
    let open = view.action("Open in Browser", "open", link);
    kit::key(view, "o");
    let copy = kit::copy(view, "Copy Link", link, "Link copied");
    kit::key(view, "c");
    vec![open, copy]
}

fn article_page(article: &Value, view: &mut View) -> Page {
    let mut out = format!("# {}\n\n*Published on {}", ui::escape_markdown(text(article, "title")), date(article, "%-d %B %Y, %H:%M").unwrap_or("an unknown date".into()));
    if !text(article, "author").is_empty() {
        out.push_str(&format!(" by {}", ui::escape_markdown(text(article, "author"))));
    }
    out.push_str("*\n\n");
    if !names(article).is_empty() {
        out.push_str(&format!("**Categories:** {}\n\n", ui::escape_markdown(&names(article).join(", "))));
    }
    let body = Url::parse(FEED).map(|base| html::Converter { base: &base }.page(html::page(text(article, "content")).tree.root())).unwrap_or_default();
    out.push_str(if body.is_empty() { "No content available" } else { &body });
    let actions = links(article, view);
    Page::new(text(article, "title"), kit::detail(&out, &[], actions))
}

fn tip_page(screen: &Value, view: &mut View) -> Page {
    let consent = json!({"label": "I agree to the privacy policy"});
    let fields = vec![
        kit::input("tipTitle", "Tip Title", screen, "", "e.g., New smartphone from XYZ announced"),
        kit::field("TextArea", "tipContent", "Description", screen, json!(""), json!({"placeholder": "Describe your tip in detail..."})),
        kit::input("name", "Your Name (optional)", screen, "", "How would you like to be credited?"),
        ui::node("Form.Separator", json!({}), vec![]),
        kit::describe("Privacy", "The blog explains in its privacy policy what happens to your tip. One of the actions here opens it."),
        kit::field("Checkbox", "consent", "", screen, json!(false), consent),
    ];
    let submit = view.submit("Open Email Draft", "tip", Value::Null);
    let policy = view.action("Open Privacy Policy", "open", PRIVACY);
    kit::key(view, "d");
    Page::new("Submit Tip", kit::form(fields, vec![submit, policy]))
}

/// A draft in the mail program of the user. Nothing is sent by it.
fn draft(title: &str, content: &str, name: &str) -> String {
    let subject = format!("Tip for Caschys Blog: {title}");
    let body = format!("Title: {title}\n\nDescription: {content}\n\nSubmitted by: {}", if name.is_empty() { "Anonymous" } else { name });
    format!("mailto:tipp@stadt-bremerhaven.de?subject={}&body={}", sdk::encode_component(&subject), sdk::encode_component(&body))
}

async fn tip(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let (title, content, name) = (kit::line(kit::entry(payload, "tipTitle")), kit::plain(kit::entry(payload, "tipContent"), 20_000), kit::line(kit::entry(payload, "name")));
    let mut errors = kit::Errors::new();
    for (field, value) in [("tipTitle", &title), ("tipContent", &content)] {
        if value.is_empty() {
            errors.push((field.into(), "The item is required".into()));
        }
    }
    if !kit::ticked(payload, "consent") {
        errors.push(("consent".into(), "You must accept the privacy policy".into()));
    }
    let target = draft(&title, &content, &name);
    // Longer addresses are cut off on their way to the mail program on some systems.
    if errors.is_empty() && target.len() > 8000 {
        errors.push(("tipContent".into(), "This is too long for an email draft. Shorten the description.".into()));
    }
    kit::check(screen, errors)?;
    ui::checked(sdk::open(ctx, &target).await?, "Tezbar could not open your mail program")?;
    Ok(After::Done("Email draft opened".into(), "Review it in your mail program, then send it.".into()))
}

impl App for Blog {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "submit-tip" => json!({"kind": "tip"}),
            "search-blog" => json!({"kind": "search", "server": true}),
            _ => json!({"kind": "latest", "local": true, "category": "all"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "latest" => latest(ctx, payload, screen, false).await,
            "search" => search(screen).await,
            _ => Ok(()),
        }
    }

    async fn more(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let Some(next) = screen["next"].as_u64().and_then(|next| usize::try_from(next).ok()) else { return Ok(()) };
        let found = page(next, 20, text(screen, "query").trim()).await?;
        let Some(rows) = screen.get_mut("rows").and_then(Value::as_array_mut) else { return Ok(()) };
        let on = add(rows, found, FOUND_AT_MOST) > 0 && rows.len() < FOUND_AT_MOST;
        screen["next"] = if on { json!(next + 1) } else { Value::Null };
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        if screen["kind"] != "latest" {
            return None;
        }
        let mut found: Vec<&str> = kit::array(&screen["rows"]).iter().flat_map(names).collect();
        found.sort_by_cached_key(|name| name.to_lowercase());
        found.dedup();
        let mut options = kit::options(&[("all", "All Categories")]);
        options.extend(found.into_iter().map(|name| (format!("={name}"), name.to_owned())));
        Some(kit::Choice { tooltip: "Filter by category", key: "category", selected: text(screen, "category"), reload: false, keep: None }.build(view, &options))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let searching = match text(screen, "kind") {
            "article" => return article_page(&screen["article"], view),
            "tip" => return tip_page(screen, view),
            kind => kind == "search",
        };
        let query = text(screen, "query").trim();
        if searching {
            let mut rows: Vec<Value> = kit::array(&screen["rows"]).iter().map(|article| row(article, false, view)).collect();
            rows = if !rows.is_empty() {
                vec![ui::section(&format!("Archive Search ({})", kit::count(rows.len(), "article")), rows)]
            } else if query.chars().count() < 2 {
                vec![ui::empty("List.EmptyView", "Search Caschys Blog", "Enter at least two characters to search the public article archive.", &[])]
            } else {
                vec![ui::empty("List.EmptyView", "No matching articles", "Try a broader search term.", &[])]
            };
            return Page::new("Search Article Archive", kit::list(rows, kit::searched("Search the article archive...", screen, !screen["next"].is_null())));
        }
        let wanted = text(screen, "category").strip_prefix('=');
        let typed = query.to_lowercase();
        let fits = |article: &Value| {
            let hay = [text(article, "title"), text(article, "about"), text(article, "author"), &names(article).join("\n")].join("\n").to_lowercase();
            hay.contains(&typed) && wanted.is_none_or(|wanted| names(article).contains(&wanted))
        };
        let all = kit::array(&screen["rows"]);
        let total = all.iter().filter(|article| fits(article)).count();
        let (found, more) = kit::chosen(screen, fits);
        let mut rows: Vec<Value> = found.into_iter().map(|article| row(article, true, view)).collect();
        if rows.is_empty() {
            let again = view.action("Refresh Articles", "renew", Value::Null);
            rows = vec![ui::empty("List.EmptyView", "No matching articles", "Try another search term or category.", &[again])];
        } else {
            let old = if screen["old"] == true { ". Could not refresh, this is the last saved list" } else { "" };
            rows = vec![ui::section(&format!("Latest Articles ({total} of {} articles{old})", all.len()), rows)];
        }
        Page::new("Latest Articles", kit::list(rows, kit::searched("Search articles...", screen, more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "renew" => {
                latest(ctx, payload, screen, true).await?;
                if screen["old"] == true {
                    return Err(Fault::titled("Could Not Refresh Articles", "The last saved list is on show."));
                }
                Ok(After::Said("Articles refreshed".into(), kit::count(kit::array(&screen["rows"]).len(), "article")))
            }
            "tip" => tip(ctx, payload, screen).await,
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "open-website" {
        return if op == "extension:run-command" { ui::open_url(ctx, HOME).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Blog, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(items: &str) -> String {
        format!("\u{feff}<?xml version=\"1.0\"?><rss xmlns:content=\"c\" xmlns:dc=\"d\"><channel><title>Blog</title>{items}</channel></rss>")
    }

    #[test]
    fn a_feed_becomes_articles() {
        let rows = read(&feed("<item><title>A &amp;#8211; <![CDATA[<b>Ж</b> 🙂]]></title><link> https://a.example/1 </link><pubDate>Fri, 25 Dec 2026 10:00:00 +0100</pubDate><dc:creator><![CDATA[Caschy]]></dc:creator>\
            <category>Hardware</category><category><![CDATA[Mobile & Co]]></category><guid isPermaLink=\"false\">g1</guid><description>Kurz &lt;p&gt;gesagt&lt;/p&gt;</description><content:encoded><![CDATA[<p>Long</p>]]></content:encoded></item>\
            <item><link>javascript:1</link><pubDate>gestern</pubDate></item>")).unwrap();
        assert_eq!(rows[0], json!({"key": "g1", "title": "A – Ж 🙂", "link": "https://a.example/1", "at": 1_798_189_200, "author": "Caschy", "categories": ["Hardware", "Mobile & Co"], "about": "Kurz gesagt", "content": "<p>Long</p>"}));
        assert_eq!((&rows[1]["title"], &rows[1]["link"], &rows[1]["at"]), (&json!("Untitled article"), &Value::Null, &json!(0)));
        assert_eq!(read(&feed("")), Some(vec![]));
        for bad in ["", "<html></html>", "<rss>", "{}", &"<a>".repeat(5000)] {
            assert_eq!(read(bad), None);
        }
    }

    #[test]
    fn pages_are_joined_without_repeats() {
        let article = |key: &str, at: i64| json!({"key": key, "at": at});
        let mut rows = vec![];
        assert_eq!(add(&mut rows, vec![article("a", 5), article("b", 9), article("a", 5)], 3), 2);
        assert_eq!(rows[0]["key"], "b");
        assert_eq!(add(&mut rows, vec![article("a", 5)], 3), 0);
        assert_eq!(add(&mut rows, vec![article("c", 7), article("d", 1)], 3), 1);
        assert_eq!(rows.iter().map(|row| text(row, "key")).collect::<String>(), "bca");
    }

    #[test]
    fn a_draft_cannot_add_fields_of_its_own() {
        let target = draft("a&cc=x@y.example\r\nBcc: z", "ж", "");
        assert!(target.starts_with("mailto:tipp@stadt-bremerhaven.de?subject=Tip%20for%20Caschys%20Blog%3A%20a%26cc%3Dx%40y.example%0D%0ABcc"), "{target}");
        assert!(target.ends_with("Description%3A%20%D0%B6%0A%0ASubmitted%20by%3A%20Anonymous"), "{target}");
    }

    #[test]
    fn numbers_in_settings_have_limits() {
        let wanted = |raw: &str| number(&json!({"preferences": {"n": raw}}), "n", 30, 50);
        assert_eq!([wanted(""), wanted("0"), wanted("-3"), wanted("ten"), wanted(" 7 "), wanted("999")], [30, 30, 30, 30, 7, 50]);
        assert_eq!((shortened("ёж", 5), shortened("123456", 5)), ("ёж".into(), "1234…".into()));
    }
}
