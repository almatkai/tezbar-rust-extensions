//! Pinboard: adds bookmarks and finds them by their tags.
use crate::kit::{self, array, confirm, copy, note, refresh, text, typed, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.pinboard.in/v1";
const SITE: &str = "https://pinboard.in";
const NO_TOKEN: &str = "Add your Pinboard API token in the extension settings. You find it at pinboard.in under Settings, Password.";
/// Pinboard allows one request for the whole collection in five minutes.
const FRESH: Duration = Duration::from_secs(300);
/// Enough for a collection of a hundred thousand bookmarks.
const COLLECTION_LIMIT: usize = 48 * 1024 * 1024;

struct Pinboard {
    token: Result<String, Fault>,
    constant: Vec<String>,
}

/// The whole collection as it was last loaded, for the next search and the next window.
struct Kept {
    token: String,
    at: Instant,
    /// False after a bookmark was added.
    current: bool,
    posts: Vec<Value>,
}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

fn kept(token: &str, wanted: impl Fn(&Kept) -> bool) -> Option<Vec<Value>> {
    let kept = KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    kept.as_ref().filter(|kept| kept.token == token && wanted(kept)).map(|kept| kept.posts.clone())
}

fn words(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c.is_whitespace()).filter(|word| !word.is_empty()).map(str::to_lowercase).collect()
}

fn slim(post: &Value) -> Option<Value> {
    let url = web::safe_link(text(post, "href"))?;
    let kept = |name: &str| ui::clean_line(text(post, name), 500);
    Some(json!({"url": url, "title": kept("description"), "tags": kept("tags"), "private": post["shared"] == "no", "later": post["toread"] == "yes"}))
}

/// Whether a bookmark has all the tags. The last one may still be half typed.
fn tagged(post: &Value, query: &str, constant: &[String]) -> bool {
    let tags = words(text(post, "tags"));
    let typed = words(query);
    let last = typed.len().saturating_sub(1);
    constant.iter().all(|tag| tags.contains(tag))
        && typed.iter().enumerate().all(|(index, word)| tags.iter().any(|tag| if index == last { tag.starts_with(word.as_str()) } else { tag == word }))
}

/// The value of an attribute of an HTML tag. `lower` is the tag in lower case.
fn attribute<'a>(tag: &'a str, lower: &str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(at) = lower.get(from..)?.find(name) {
        let start = from + at;
        from = start + name.len();
        let separate = lower[..start].ends_with(|c: char| c.is_whitespace() || c == '"' || c == '\'');
        let Some(value) = tag[from..].trim_start().strip_prefix('=').map(str::trim_start).filter(|_| separate) else { continue };
        return match value.chars().next()? {
            quote @ ('"' | '\'') => value[1..].split(quote).next(),
            _ => value.split(|c: char| c.is_whitespace() || c == '>').next(),
        };
    }
    None
}

/// The title and the description of a web page.
fn describe(page: &str) -> (String, String) {
    // Lower case for ASCII only, so that every position is the same in both texts.
    let lower = page.to_ascii_lowercase();
    let title = lower.find("<title").and_then(|start| {
        let start = start + lower[start..].find('>')? + 1;
        Some(&page[start..start + lower[start..].find("</title")?])
    });
    let mut description = None;
    for (start, _) in lower.match_indices("<meta") {
        let end = start + lower[start..].find('>').unwrap_or(lower.len() - start);
        let (tag, small) = (&page[start..end], &lower[start..end]);
        if attribute(tag, small, "name").is_some_and(|name| name.eq_ignore_ascii_case("description")) {
            description = attribute(tag, small, "content");
            break;
        }
    }
    let clean = |raw: Option<&str>, max: usize| ui::clean_line(&kit::unescape(raw.unwrap_or_default()), max);
    (clean(title, 255), clean(description, 2000))
}

impl Pinboard {
    fn request(&self, method: Method, path: &str, query: &[(&str, &str)]) -> Result<(web::Request, String), Fault> {
        let token = self.token.clone()?;
        let mut url = Url::parse(&format!("{API}/{path}")).map_err(|_| "Invalid address")?;
        url.query_pairs_mut().extend_pairs(query).extend_pairs([("format", "json"), ("auth_token", &token)]);
        Ok((web::Request::new(method, url).timeout(30), token))
    }

    async fn collection(&self) -> Result<Vec<Value>, Fault> {
        let (request, token) = self.request(Method::GET, "posts/all", &[])?;
        let answer = kit::read(request.limit(COLLECTION_LIMIT).timeout(60), &token).await?;
        let posts: Vec<Value> = kit::rows(&answer)?.iter().filter_map(slim).collect();
        let fresh = Kept { token, at: Instant::now(), current: true, posts: posts.clone() };
        *KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(fresh);
        Ok(posts)
    }

    async fn load_recent(&self, screen: &mut Value) -> Result<(), Fault> {
        let (request, token) = self.request(Method::GET, "posts/recent", &[])?;
        let answer = kit::read(request, &token).await?;
        screen["rows"] = kit::rows(&answer["posts"])?.iter().filter_map(slim).collect();
        screen["more"] = json!(false);
        screen["note"] = json!("Recent Bookmarks");
        screen["asked"] = json!("");
        Ok(())
    }

    async fn load_search(&self, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").to_owned();
        if self.constant.is_empty() && words(&query).is_empty() {
            return self.load_recent(screen).await;
        }
        let token = self.token.clone()?;
        // The same search once more is a refresh.
        let again = !array(&screen["all"]).is_empty() && query == text(screen, "asked");
        if !kit::only_searching(screen) {
            let fresh = |kept: &Kept| kept.current && kept.at.elapsed() < FRESH && !again;
            screen["note"] = json!("Found Bookmarks");
            screen["all"] = match kept(&token, fresh) {
                Some(posts) => json!(posts),
                None => match self.collection().await {
                    Ok(posts) => json!(posts),
                    Err(fault) if fault.settings => return Err(fault),
                    Err(fault) => {
                        let Some(posts) = kept(&token, |_| true) else { return Err(fault) };
                        screen["note"] = json!(format!("From the last time. {}", fault.message));
                        json!(posts)
                    }
                },
            };
        }
        kit::narrow(screen, |post, query| tagged(post, query, &self.constant));
        Ok(())
    }

    async fn load_form(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.token.clone()?;
        let last = sdk::read_store(ctx, "form").await.unwrap_or_default();
        screen["private"] = json!(last["private"] == true);
        screen["later"] = json!(last["later"] == true);
        if screen["blank"] == true {
            return Ok(());
        }
        let Some(link) = kit::selected_behind(ctx).await.and_then(|text| kit::web_url(&text)) else { return Ok(()) };
        // The page only saves typing, so any problem with it is ignored.
        if let Ok(reply) = web::Request::get(link.as_str()).follow().allow_http().timeout(8).send().await {
            if reply.ok() {
                let (title, description) = describe(&reply.text());
                screen["title"] = json!(title);
                screen["description"] = json!(description);
            }
        }
        screen["url"] = json!(link);
        Ok(())
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "Add Bookmark";
        let actions = vec![view.submit(title, "add", Value::Null), view.action("Open Pinboard", "open", SITE)];
        let fields = vec![
            kit::field("TextField", "url", "Address", json!({"placeholder": "Select an address before you open this form to fill it in", "required": true, "defaultValue": text(screen, "url")})),
            kit::field("TextField", "title", "Title", json!({"placeholder": "Title of the page", "required": true, "defaultValue": text(screen, "title")})),
            kit::field("TextArea", "description", "Description", json!({"placeholder": "Optional", "defaultValue": text(screen, "description")})),
            kit::field("TextField", "tags", "Tags", json!({"placeholder": "Separated by commas or spaces"})),
            kit::field("Checkbox", "private", "Visibility", json!({"label": "Private", "defaultValue": screen["private"] == true})),
            kit::field("Checkbox", "readLater", "Reading List", json!({"label": "Read Later", "defaultValue": screen["later"] == true})),
        ];
        (title.into(), kit::form(title, fields, actions))
    }

    async fn add(&self, ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
        let url = kit::typed_url(typed(payload, "url")).ok_or("Enter a full web address, such as https://example.com/page")?;
        let title = ui::clean_line(typed(payload, "title"), 255);
        if title.is_empty() {
            return Err("Enter a title".into());
        }
        let form = &payload["formValues"];
        let (private, later) = (form["private"] == true, form["readLater"] == true);
        let tags = typed(payload, "tags").split(|c: char| c == ',' || c.is_whitespace()).filter(|tag| !tag.is_empty()).collect::<Vec<_>>().join(" ");
        let yes = |on: bool| if on { "yes" } else { "no" };
        let mut query = vec![("url", url.as_str()), ("description", &title), ("extended", typed(payload, "description")), ("tags", &tags)];
        query.extend([("shared", yes(!private)), ("toread", yes(later)), ("replace", "no")]);
        let mut answer = self.post(&query).await?;
        if answer == "item already exists" {
            let question = "You already saved this address. Its title, description and tags are replaced with what is in the form.";
            if !confirm(ctx, "Replace this bookmark?", question, "Replace").await? {
                return Ok(After::Reply(sdk::unchanged()));
            }
            query.pop();
            query.push(("replace", "yes"));
            answer = self.post(&query).await?;
        }
        if answer != "done" {
            return Err(format!("Pinboard did not save the bookmark: {}", if answer.is_empty() { "it gave no reason" } else { &answer }).into());
        }
        if let Some(kept) = KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_mut() {
            kept.current = false;
        }
        let _ = sdk::update_store(ctx, "form", move |store| {
            *store = json!({"private": private, "later": later});
            Ok(())
        })
        .await;
        Ok(After::Swap(json!({"kind": "done", "url": url, "title": title}), "Bookmark added".into()))
    }

    /// Sends the bookmark and gives Pinboard's word for the result.
    async fn post(&self, query: &[(&str, &str)]) -> Result<String, Fault> {
        let (request, token) = self.request(Method::POST, "posts/add", query)?;
        let answer = kit::write(request, &token).await?;
        Ok(ui::clean_line(text(&answer, "result_code"), 200).replace(&token, "***"))
    }
}

impl App for Pinboard {
    fn home(&self, command: &str) -> Value {
        match command {
            "addBookmark" => json!({"kind": "form"}),
            _ => json!({"kind": "search", "server": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "form" => self.load_form(ctx, screen).await,
            "search" => self.load_search(screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "form" => return self.draw_form(screen, view),
            "done" => {
                let url = text(screen, "url");
                let actions = vec![
                    view.action("Add Another Bookmark", "another", Value::Null),
                    view.action("Open in Browser", "open", url),
                    view.action("Open Pinboard", "open", SITE),
                ];
                let markdown = format!("# Bookmark added\n\n**{}**\n\n{}", ui::escape_markdown(text(screen, "title")), ui::escape_markdown(url));
                return ("Add Bookmark".into(), kit::page(&markdown, actions));
            }
            _ => {}
        }
        let again = refresh(view);
        let mut rows = vec![];
        for (index, post) in array(&screen["rows"]).iter().enumerate() {
            let url = text(post, "url");
            let title = Some(text(post, "title")).filter(|title| !title.is_empty()).unwrap_or(url);
            let actions = vec![view.action("Open in Browser", "open", url), copy(view, "Copy URL", url, "Address copied"), again.clone()];
            let mark = |on: &str, label: &str| note(if post[on] == true { label } else { "" });
            rows.push(kit::row(&format!("p{index}"), title, "", vec![note(text(post, "tags")), mark("private", "Private"), mark("later", "Read later")], actions));
        }
        let children = if rows.is_empty() {
            let body = if text(screen, "query").is_empty() { "Bookmarks you add appear here." } else { "No bookmark has these tags." };
            vec![ui::empty("List.EmptyView", "No Bookmarks Found", body, &[again])]
        } else {
            vec![ui::section(text(screen, "note"), rows)]
        };
        ("Search Bookmarks".into(), kit::list(children, kit::searched("Search by tags", screen["more"] == true)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "add" => self.add(ctx, payload).await,
            "another" => Ok(After::Swap(json!({"kind": "form", "blank": true}), String::new())),
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let constant = if command == "searchBookmarksWithConstantTags" { words(text(&payload["preferences"], "constantTags")) } else { vec![] };
    let pinboard = Pinboard { token: kit::key(payload, "apiToken", NO_TOKEN), constant };
    kit::serve(&pinboard, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_tags_must_match_and_the_last_may_be_half_typed() {
        let post = json!({"tags": "Rust книги to-read"});
        let none: &[String] = &[];
        for good in ["", "rust", "ru", "RUST кни", "to-read,rust", "rust, "] {
            assert!(tagged(&post, good, none), "{good}");
        }
        for bad in ["ru книги", "python", "rust x", "ust"] {
            assert!(!tagged(&post, bad, none), "{bad}");
        }
        assert!(tagged(&post, "ru", &words("Книги, to-read")));
        assert!(!tagged(&post, "ru", &words("кни")));
    }

    #[test]
    fn pages_are_described() {
        let page = "<HTML><head><Title lang=ru>\n Привет &amp; 🙂 </Title><meta charset=utf-8><meta property=\"og:description\" content=\"no\"><META content='It&#39;s \"fine\"' data-name=x name=\"Description\">";
        assert_eq!(describe(page), ("Привет & 🙂".into(), "It's \"fine\"".into()));
        for odd in ["", "<title", "<title>", "<title>a", "<meta", "<meta name=description", "<meta name=description content>", "İ<title>İ</title"] {
            describe(odd);
        }
        assert_eq!(describe("<meta name=description content=short>").1, "short");
    }

    #[test]
    fn unsafe_addresses_are_left_out() {
        assert_eq!(slim(&json!({"href": "javascript:alert(1)", "description": "x"})), None);
        let kept = slim(&json!({"href": "https://example.com", "description": "a\nb", "shared": "no", "toread": "no"})).unwrap();
        assert_eq!(kept, json!({"url": "https://example.com/", "title": "a b", "tags": "", "private": true, "later": false}));
    }
}
