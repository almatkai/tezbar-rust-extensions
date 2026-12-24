//! Dub: short links from dub.co with an API key of a workspace.
use crate::kit::{self, array, confirm, copy, danger, note, refresh, text, typed, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.dub.co";
const SITE: &str = "https://app.dub.co";
const NO_KEY: &str = "Add an API key of your Dub workspace in the extension settings. Dub creates keys under Settings, API Keys.";
const DEFAULT_DOMAIN: &str = "dub.sh";
const PAGE: usize = 100;
/// More rows would make the list slow; the search finds the rest.
const MAX_ROWS: usize = 1000;
const OPTIONS: &str = "options";

struct Dub {
    key: Result<String, Fault>,
    url: String,
    slug: String,
}

/// The fields of a link that the screens use.
fn slim(link: &Value) -> Option<Value> {
    let short = web::safe_link(text(link, "shortLink"))?;
    let mut kept = json!({"shortLink": short, "clicks": link["clicks"].as_u64().unwrap_or(0)});
    let fields = [("id", 200), ("domain", 300), ("key", 300), ("url", 4000), ("comments", 1000), ("workspaceId", 200)];
    for (name, max) in fields.into_iter().chain(["createdAt", "updatedAt", "expiresAt"].map(|name| (name, 40))).chain([("expiredUrl", 4000)]) {
        kept[name] = json!(ui::clean_line(text(link, name), max));
    }
    kept["tags"] = array(&link["tags"]).iter().take(50).map(|tag| json!(ui::clean_line(text(tag, "name"), 60))).collect();
    Some(kept)
}

fn tags(link: &Value) -> String {
    array(&link["tags"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}

/// A page of the Dub website about one link.
fn page(link: &Value, view: &str) -> Option<String> {
    let [workspace, domain, key] = ["workspaceId", "domain", "key"].map(|name| text(link, name));
    if workspace.is_empty() {
        return None;
    }
    let mut url = Url::parse(SITE).ok()?;
    url.path_segments_mut().ok()?.push(workspace).push(view);
    if view == "links" {
        // A key may contain slashes, which are part of the path here.
        url.path_segments_mut().ok()?.push(domain).extend(key.split('/'));
    } else {
        url.query_pairs_mut().extend_pairs([("domain", domain), ("key", key), ("interval", "30d")]);
    }
    Some(url.into())
}

fn matches(link: &Value, query: &str) -> bool {
    kit::contains(query, &[text(link, "shortLink"), text(link, "url"), text(link, "comments"), text(link, "id"), &tags(link)])
}

impl Dub {
    fn request(&self, method: Method, path: &str, query: &[(&str, &str)]) -> Result<(web::Request, String), Fault> {
        let mut url = Url::parse(&format!("{API}/{path}")).map_err(|_| "Invalid address")?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let key = self.key.clone()?;
        Ok((web::Request::new(method, url).bearer(&key).timeout(20), key))
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<Value>, Fault> {
        let (request, key) = self.request(Method::GET, path, query)?;
        kit::rows(&kit::read(request, &key).await?)
    }

    async fn load_links(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").trim().to_owned();
        let appending = screen["appending"] == true;
        // With every link at hand, a search also finds comments and tags, which Dub does not search.
        let at_hand = screen["whole"] == true && query != text(screen, "asked");
        if !at_hand {
            let page = if appending { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
            let number = page.to_string();
            let mut filter = vec![("page", number.as_str()), ("pageSize", "100")];
            if !query.is_empty() {
                filter.push(("search", &query));
            }
            let found = self.get("links", &filter).await?;
            let full = found.len() == PAGE;
            kit::collect(screen, found.iter().filter_map(slim).collect());
            screen["page"] = json!(page);
            screen["more"] = json!(full && array(&screen["rows"]).len() < MAX_ROWS);
            screen["whole"] = json!(!full && query.is_empty());
        }
        screen["asked"] = json!(query);
        screen["details"] = json!(sdk::read_store(ctx, OPTIONS).await.unwrap_or_default()["details"] == true);
        Ok(())
    }

    async fn load_form(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.key.clone()?;
        let (domains, tags) = tokio::join!(self.get("domains", &[("pageSize", "50")]), self.get("tags", &[("pageSize", "100")]));
        let mut hint = String::new();
        let mut names = |found: Result<Vec<Value>, Fault>, field: &str, what: &str| match found {
            Ok(rows) => rows.iter().map(|row| ui::clean_line(text(row, field), 300)).filter(|name| !name.is_empty()).collect(),
            Err(fault) => {
                hint.push_str(&format!("Your {what} could not be loaded. {} ", fault.message));
                vec![]
            }
        };
        // A key that Dub rejects is worth its own screen; a key without the right to read tags is not.
        for found in [&domains, &tags] {
            if let Err(fault) = found {
                if fault.message.contains("rejected your key") {
                    return Err(fault.clone());
                }
            }
        }
        let mut domains: Vec<String> = names(domains, "slug", "domains");
        domains.retain(|name| name != DEFAULT_DOMAIN);
        domains.insert(0, DEFAULT_DOMAIN.into());
        screen["domains"] = json!(domains);
        screen["tags"] = json!(names(tags, "name", "tags"));
        screen["hint"] = json!(hint.trim());
        if !screen["url"].is_string() {
            screen["url"] = json!(self.wanted(ctx).await);
            screen["key"] = json!(self.slug);
        }
        Ok(())
    }

    /// The address for the form: typed, or else selected, or else copied.
    async fn wanted(&self, ctx: &ExtensionContext) -> String {
        if !self.url.is_empty() {
            return self.url.clone();
        }
        if let Some(link) = kit::selected_behind(ctx).await.and_then(|text| kit::web_url(&text)) {
            return link;
        }
        kit::web_url(&kit::read_text(ctx, false).await.unwrap_or_default()).unwrap_or_default()
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "Shorten Link";
        let actions = vec![view.submit("Shorten Link", "create", Value::Null), view.action("Open Dub Dashboard", "open", SITE)];
        let pairs = |name: &str| -> Value { array(&screen[name]).iter().map(|value| json!([value, value])).collect() };
        let mut fields = vec![kit::describe("", "The short link is copied to your clipboard.")];
        if !text(screen, "hint").is_empty() {
            fields.push(kit::describe("", text(screen, "hint")));
        }
        fields.push(kit::field("TextField", "url", "Address", json!({"placeholder": "https://example.com/page", "required": true, "defaultValue": text(screen, "url")})));
        fields.push(kit::field("TextField", "key", "Short Name", json!({"placeholder": "Optional; random if empty", "defaultValue": text(screen, "key")})));
        if !array(&screen["tags"]).is_empty() {
            fields.push(kit::field("TagPicker", "tagIds", "Tags", json!({"options": pairs("tags")})));
        }
        fields.push(kit::field("Dropdown", "domain", "Domain", json!({"options": pairs("domains"), "defaultValue": DEFAULT_DOMAIN})));
        fields.push(kit::field("TextField", "comments", "Comments", json!({"placeholder": "Optional"})));
        (title.into(), kit::form(title, fields, actions))
    }

    fn actions(&self, link: &Value, details: bool, view: &mut View) -> Vec<String> {
        let short = text(link, "shortLink");
        let mut actions = vec![copy(view, "Copy Link", short, "Short link copied"), view.action("Open Short Link", "open", short)];
        let toggle = if details { "Hide Details" } else { "Show Details" };
        for (title, place) in [("Open Link Page", "links"), ("Open Analytics Page", "analytics"), ("Open Events Page", "events")] {
            actions.extend(page(link, place).map(|url| view.action(title, "open", url)));
        }
        actions.push(view.action(toggle, "details", json!(!details)));
        if !text(link, "id").is_empty() {
            actions.push(danger(view, "Delete Link", "delete", json!({"id": text(link, "id"), "link": short})));
        }
        actions
    }

    fn draw_links(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let details = screen["details"] == true;
        let query = if screen["whole"] == true { text(screen, "asked") } else { "" };
        let mut children = vec![];
        for (index, link) in array(&screen["rows"]).iter().filter(|link| matches(link, query)).enumerate() {
            let mut actions = self.actions(link, details, view);
            actions.push(again.clone());
            let name = text(link, "shortLink").trim_start_matches("https://");
            let clicks = kit::plural(link["clicks"].as_u64().unwrap_or(0) as usize, "click");
            let accessories = vec![note(clicks.clone()), note(kit::stamp(text(link, "updatedAt")))];
            let mut item = kit::row(&format!("l{index}"), name, text(link, "url"), accessories, actions);
            if details {
                let facts = [
                    ("Short Link", text(link, "shortLink").to_owned()),
                    ("Leads To", text(link, "url").to_owned()),
                    ("Clicks", clicks),
                    ("Created", kit::stamp(text(link, "createdAt"))),
                    ("Updated", kit::stamp(text(link, "updatedAt"))),
                    ("Expires", kit::stamp(text(link, "expiresAt"))),
                    ("Leads To When Expired", text(link, "expiredUrl").to_owned()),
                    ("Comments", text(link, "comments").to_owned()),
                    ("Tags", tags(link)),
                ];
                kit::aside(&mut item, "", &facts);
            }
            children.push(item);
        }
        let mut props = kit::searched("Search links", screen["more"] == true);
        props["isShowingDetail"] = json!(details && !children.is_empty());
        if children.is_empty() {
            let (title, body) = match text(screen, "query") {
                "" => ("No Links Yet", "Run Shorten Link to make your first one."),
                _ => ("No Links Found", "Try other words."),
            };
            children.push(ui::empty("List.EmptyView", title, body, &[again]));
        }
        ("Search Links".into(), kit::list(children, props))
    }

    async fn create(&self, ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
        let url = kit::typed_url(typed(payload, "url")).ok_or("Enter a full web address, such as https://example.com/page")?;
        let domain = Some(typed(payload, "domain")).filter(|domain| !domain.is_empty()).unwrap_or(DEFAULT_DOMAIN);
        let mut body = json!({"url": url, "domain": domain});
        for name in ["key", "comments"] {
            if !typed(payload, name).is_empty() {
                body[name] = json!(typed(payload, name));
            }
        }
        let chosen = array(&payload["formValues"]["tagIds"]);
        if !chosen.is_empty() {
            body["tagNames"] = json!(chosen);
        }
        let (request, key) = self.request(Method::POST, "links", &[])?;
        let link = kit::write(request.body(web::Body::Json(body)), &key).await?;
        let link = web::safe_link(text(&link, "shortLink")).ok_or("Dub did not return a short link")?;
        let said = match ui::copy_text(ctx, &link, "").await {
            Ok(_) => "Short link copied",
            Err(_) => "The short link is ready, but it could not be copied",
        };
        Ok(After::Swap(json!({"kind": "done", "link": link, "url": url}), said.into()))
    }
}

impl App for Dub {
    fn home(&self, command: &str) -> Value {
        match command {
            "search-links" => json!({"kind": "links", "server": true}),
            _ => json!({"kind": "form"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "links" => self.load_links(ctx, screen).await,
            "form" => self.load_form(ctx, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "links" => self.draw_links(screen, view),
            "done" => {
                let link = text(screen, "link");
                let actions = vec![
                    copy(view, "Copy Short Link", link, "Short link copied"),
                    view.action("Open Short Link", "open", link),
                    view.action("Search Links", "push", json!({"kind": "links", "server": true})),
                    view.action("Shorten Another Address", "again", Value::Null),
                ];
                let markdown = format!("# {}\n\nLeads to {}", ui::escape_markdown(link), ui::escape_markdown(text(screen, "url")));
                ("Short Link".into(), kit::page(&markdown, actions))
            }
            _ => self.draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "create" => self.create(ctx, payload).await,
            "again" => Ok(After::Swap(json!({"kind": "form", "url": "", "key": ""}), String::new())),
            "details" => {
                screen["details"] = data.clone();
                // Only a wish for the next time.
                let _ = sdk::update_store(ctx, OPTIONS, move |store| {
                    store["details"] = data;
                    Ok(())
                })
                .await;
                Ok(After::Redraw)
            }
            "delete" => {
                let question = format!("{} stops working at once. This cannot be undone.", text(&data, "link"));
                if !confirm(ctx, "Delete this short link?", &question, "Delete Link").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                let path = format!("links/{}", sdk::encode_component(text(&data, "id")));
                let (request, key) = self.request(Method::DELETE, &path, &[])?;
                kit::write(request, &key).await?;
                Ok(After::Changed("Link deleted".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let argument = |name: &str| ui::clean_line(text(&payload["argumentValues"], name), 4000);
    let dub = Dub { key: kit::key(payload, "apiKey", NO_KEY), url: argument("url"), slug: argument("key") };
    kit::serve(&dub, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn website_pages_belong_to_a_link() {
        let link = json!({"workspaceId": "ws_1", "domain": "dub.sh", "key": "a/я"});
        assert_eq!(page(&link, "links").as_deref(), Some("https://app.dub.co/ws_1/links/dub.sh/a/%D1%8F"));
        assert_eq!(page(&link, "events").as_deref(), Some("https://app.dub.co/ws_1/events?domain=dub.sh&key=a%2F%D1%8F&interval=30d"));
        assert_eq!(page(&json!({}), "links"), None);
    }

    #[test]
    fn a_search_covers_comments_and_tags() {
        let link = slim(&json!({"shortLink": "https://dub.sh/x", "url": "https://example.com", "comments": "Лето", "tags": [{"name": "news"}, 5], "clicks": "3"})).unwrap();
        for query in ["", "DUB.SH", "лето", "news example"] {
            assert!(matches(&link, query), "{query}");
        }
        assert!(!matches(&link, "news winter"));
        assert_eq!(slim(&json!({"shortLink": "javascript:1"})), None);
    }
}
