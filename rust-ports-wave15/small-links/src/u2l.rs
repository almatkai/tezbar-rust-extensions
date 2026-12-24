//! U2L: short links from u2l.ai.
use crate::kit::{self, array, confirm, copy, danger, note, plural, refresh, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://u2l.ai/api/v1/links";
const NO_KEY: &str = "Add your U2L API key in the extension settings. You can create one at u2l.ai under Settings, API.";
const PAGE: usize = 50;
/// More rows would make the list slow; the search finds the rest.
const MAX_ROWS: usize = 1000;

struct U2l {
    key: Result<String, Fault>,
}

fn short_link(link: &Value) -> Option<String> {
    web::safe_link(text(link, "shortLink")).or_else(|| {
        let (domain, slug) = (text(link, "domain"), text(link, "slug"));
        let whole = !domain.is_empty() && !slug.is_empty();
        whole.then(|| web::safe_link(&format!("https://{domain}/{}", sdk::encode_component(slug))))?
    })
}

fn clicks(link: &Value) -> String {
    plural(link["clicks"].as_u64().unwrap_or(0) as usize, "click")
}

/// The fields of a link that the screens use.
fn slim(link: &Value) -> Option<Value> {
    let short = short_link(link)?;
    let mut kept = json!({"shortLink": short, "clicks": link["clicks"].as_u64().unwrap_or(0)});
    for (name, max) in [("domain", 300), ("slug", 300), ("title", 300), ("destination", 4000), ("type", 10), ("createdAt", 40)] {
        kept[name] = json!(ui::clean_line(text(link, name), max));
    }
    kept["tags"] = array(&link["tags"]).iter().filter_map(Value::as_str).take(50).map(|tag| json!(ui::clean_line(tag, 60))).collect();
    Some(kept)
}

fn title(link: &Value) -> &str {
    [text(link, "title"), text(link, "slug")].into_iter().find(|name| !name.is_empty()).unwrap_or(text(link, "shortLink"))
}

impl U2l {
    fn request(&self, method: Method, url: impl Into<String>) -> Result<web::Request, Fault> {
        Ok(web::Request::new(method, url).bearer(&self.key.clone()?).timeout(20))
    }

    fn actions(&self, link: &Value, view: &mut View, details: bool) -> Vec<String> {
        let short = text(link, "shortLink");
        let mut actions = vec![copy(view, "Copy Short Link", short, "Short link copied")];
        if details {
            actions.push(view.action("View Details", "push", json!({"kind": "detail", "link": link})));
        }
        actions.push(view.action("Open Short Link", "open", short));
        if web::safe_link(text(link, "destination")).is_some() {
            actions.push(view.action("Open Destination", "open", text(link, "destination")));
        }
        if !text(link, "domain").is_empty() && !text(link, "slug").is_empty() {
            actions.push(danger(view, "Delete Link", "delete", link.clone()));
        }
        actions
    }

    fn draw_detail(&self, link: &Value, view: &mut View) -> (String, Value) {
        let label = |title: &str, text: String| ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]);
        let kind = if text(link, "type") == "QR" { "QR code" } else { "Short link" };
        let mut facts = vec![
            label("Domain", text(link, "domain").into()),
            label("Name", text(link, "slug").into()),
            label("Type", kind.into()),
            label("Clicks", clicks(link)),
        ];
        let created = kit::stamp(text(link, "createdAt"));
        if !created.is_empty() {
            facts.push(label("Created", created));
        }
        let tags: Vec<Value> = array(&link["tags"]).iter().map(|tag| ui::node("Detail.Metadata.TagList.Item", json!({"text": tag}), vec![])).collect();
        if !tags.is_empty() {
            facts.push(ui::node("Detail.Metadata.TagList", json!({"title": "Tags"}), tags));
        }
        let destination = Some(text(link, "destination")).filter(|to| !to.is_empty()).unwrap_or("unknown");
        let markdown = format!(
            "# {}\n\n**Short link:** {}\n\n**Leads to:** {}",
            ui::escape_markdown(title(link)),
            ui::escape_markdown(text(link, "shortLink")),
            ui::escape_markdown(destination),
        );
        let actions = self.actions(link, view, false);
        let mut root = kit::page(&markdown, actions);
        root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
        ("Link Details".into(), root)
    }
}

impl App for U2l {
    fn home(&self, _command: &str) -> Value {
        json!({"kind": "links", "server": true})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] != "links" {
            return Ok(());
        }
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let mut url = Url::parse(API).map_err(|_| "Invalid address")?;
        let query = text(screen, "query").trim();
        if !query.is_empty() {
            url.query_pairs_mut().append_pair("search", query);
        }
        url.query_pairs_mut()
            .extend_pairs([("limit", PAGE.to_string()), ("page", page.to_string()), ("sort", "createdAt".into()), ("order", "desc".into())]);
        let answer = kit::read(self.request(Method::GET, url)?, &self.key.clone()?).await?;
        let total = answer["total"].as_u64();
        let found = kit::rows(&answer["links"])?;
        let full = match total {
            Some(total) => !found.is_empty() && page * (PAGE as u64) < total,
            None => found.len() == PAGE,
        };
        kit::collect(screen, found.iter().filter_map(slim).collect());
        screen["page"] = json!(page);
        screen["more"] = json!(full && array(&screen["rows"]).len() < MAX_ROWS);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "detail" {
            return self.draw_detail(&screen["link"], view);
        }
        let again = refresh(view);
        let mut children = vec![];
        for (index, link) in array(&screen["rows"]).iter().enumerate() {
            let mut actions = self.actions(link, view, true);
            actions.push(again.clone());
            let accessories = vec![note(if text(link, "type") == "QR" { "QR code" } else { "" }), note(clicks(link)), note(kit::stamp(text(link, "createdAt")))];
            children.push(kit::row(&format!("l{index}"), title(link), text(link, "destination"), accessories, actions));
        }
        if children.is_empty() {
            let (title, body) = match text(screen, "query") {
                "" => ("No Links Yet", "Run Shorten Link to make your first one."),
                _ => ("No Links Found", "Try other words."),
            };
            children.push(ui::empty("List.EmptyView", title, body, &[again]));
        }
        ("Search Links".into(), kit::list(children, kit::searched("Search your links", screen["more"] == true)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, link: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "delete" {
            return Ok(After::Redraw);
        }
        let question = format!("{} stops working at once. This cannot be undone.", text(&link, "shortLink"));
        if !confirm(ctx, "Delete this short link?", &question, "Delete Link").await? {
            return Ok(After::Reply(sdk::unchanged()));
        }
        let part = |name: &str| sdk::encode_component(text(&link, name));
        let request = self.request(Method::DELETE, format!("{API}/{}/{}", part("domain"), part("slug")))?;
        kit::write(request, &self.key.clone()?).await?;
        let said = "Link deleted".to_owned();
        Ok(if screen["kind"] == "detail" { After::Done(said) } else { After::Changed(said) })
    }
}

/// The address to shorten: typed, or else selected, or else copied.
async fn wanted(ctx: &ExtensionContext, payload: &Value) -> Result<String, String> {
    let typed = text(&payload["argumentValues"], "url").trim();
    if !typed.is_empty() {
        // Never fall back to the clipboard here: that would shorten something nobody asked for.
        return kit::typed_url(typed).ok_or_else(|| "That is not a web address. Enter one such as https://example.com/page.".into());
    }
    if let Some(selected) = kit::selected(ctx).await.and_then(|text| kit::web_url(&text)) {
        return Ok(selected);
    }
    let copied = kit::read_text(ctx, false).await.unwrap_or_default();
    kit::web_url(&copied).ok_or_else(|| "No web address found. Type, select or copy one first.".into())
}

async fn shorten(ctx: &ExtensionContext, u2l: &U2l, payload: &Value) -> CoreResult {
    let key = u2l.key.clone()?;
    let address = wanted(ctx, payload).await?;
    let request = u2l.request(Method::POST, API)?.body(web::Body::Json(json!({"url": address})));
    let link = short_link(&kit::write(request, &key).await?).ok_or("U2L did not return a short link")?;
    let copied = ui::copy_text(ctx, &link, "").await;
    copied.map_err(|_| format!("The short link {link} was created, but it could not be copied"))?;
    Ok(sdk::no_view(&format!("Copied {link}")))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let u2l = U2l { key: kit::key(payload, "apiKey", NO_KEY) };
    match (command, op) {
        ("shorten", "extension:run-command") => shorten(ctx, &u2l, payload).await,
        _ => kit::serve(&u2l, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_built_from_its_parts_when_needed() {
        assert_eq!(short_link(&json!({"shortLink": "https://u2l.ai/a"})).as_deref(), Some("https://u2l.ai/a"));
        assert_eq!(short_link(&json!({"domain": "u.gy", "slug": "тест"})).as_deref(), Some("https://u.gy/%D1%82%D0%B5%D1%81%D1%82"));
        assert_eq!(short_link(&json!({"domain": "u.gy"})), None);
        assert_eq!(short_link(&json!({"shortLink": "javascript:1"})), None);
    }

    #[test]
    fn unknown_fields_do_not_matter() {
        let kept = slim(&json!({"domain": "u.gy", "slug": "a", "title": null, "clicks": "7", "tags": ["x", 1], "extra": {}})).unwrap();
        assert_eq!((title(&kept), clicks(&kept)), ("a", "0 clicks".into()));
        assert_eq!(kept["tags"], json!(["x"]));
        assert_eq!(clicks(&json!({"clicks": 1})), "1 click");
        assert!(slim(&json!({})).is_none() && slim(&json!(5)).is_none());
    }
}
