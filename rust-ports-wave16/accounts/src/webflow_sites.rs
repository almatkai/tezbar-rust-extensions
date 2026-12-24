//! The Webflow sites a token can see, and the files of a site.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const API: &str = "https://api.webflow.com/v2";
const SERVICE: &str = "Webflow";
const DASHBOARD: &str = "https://webflow.com/dashboard";
const RECENT: usize = 8;

struct Sites {
    /// Each site token opens one site, so several can be given.
    tokens: Vec<String>,
}

fn tokens(raw: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for token in raw.split([',', ';']).flat_map(str::split_whitespace) {
        if !found.iter().any(|known| known == token) && found.len() < 20 {
            found.push(token.to_owned());
        }
    }
    found
}

fn refused() -> Fault {
    Fault::setup("Token Refused", "Webflow did not accept the API token, or it may not read sites and assets. Check it in the extension settings.", Some(("Open Webflow Dashboard", DASHBOARD)))
}

async fn get(token: &str, path: &str) -> Result<Value, Fault> {
    let url = format!("{API}{path}");
    let reply = kit::read(|| Request::get(url.as_str()).bearer(token)).await?;
    if matches!(reply.status, 401 | 403) { Err(refused()) } else { kit::judge(reply, SERVICE) }
}

/// A name that is part of an address. Anything else gives no link.
fn plain(raw: &str) -> &str {
    if raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') { raw } else { "" }
}

fn site(raw: &Value, token: usize) -> Value {
    json!({
        "id": plain(text(raw, "id")), "short": plain(text(raw, "shortName")), "token": token,
        "name": ui::clean_line(text(raw, "displayName"), 200), "image": web::safe_link(text(raw, "previewUrl")),
        "published": text(raw, "lastPublished"),
    })
}

/// A picture for something without a preview.
fn placeholder(label: &str) -> String {
    let short: String = label.chars().filter(|c| c.is_alphanumeric()).take(4).collect::<String>().to_uppercase();
    kit::svg(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 320 200\"><rect width=\"320\" height=\"200\" fill=\"#2b3a55\"/><text x=\"160\" y=\"118\" font-family=\"sans-serif\" font-size=\"52\" fill=\"#dfe7f5\" text-anchor=\"middle\">{short}</text></svg>"
    ))
}

fn tile(id: &str, title: &str, subtitle: &str, image: &str, actions: Vec<String>) -> Value {
    let title = if title.is_empty() { "Untitled" } else { title };
    ui::node("Grid.Item", json!({"id": id, "title": title, "subtitle": subtitle, "content": image, "actionIds": actions}), vec![])
}

fn grid(children: Vec<Value>, placeholder: &str) -> Value {
    ui::node("Grid", json!({"columns": 4, "aspectRatio": "16/9", "fit": "fill", "searchBarPlaceholder": placeholder}), children)
}

fn is_picture(asset: &Value, url: &str) -> bool {
    let kind = text(asset, "contentType");
    let path = url.split(['?', '#']).next().unwrap_or_default().to_lowercase();
    kind.starts_with("image/") || [".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".svg"].iter().any(|end| path.ends_with(end))
}

impl App for Sites {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "sites"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.tokens.is_empty() {
            let message = "Create an API token in the settings of your Webflow site under Apps & Integrations, with read access to sites and assets, and paste it in the extension settings. To see several sites, separate their tokens with commas.";
            return Err(Fault::setup("Add a Webflow Token", message, Some(("Open Webflow Dashboard", DASHBOARD))));
        }
        if text(screen, "kind") == "assets" {
            let token = screen["token"].as_u64().and_then(|index| self.tokens.get(index as usize)).ok_or_else(refused)?;
            let path = format!("/sites/{}/assets?limit=100", text(screen, "id"));
            let assets = get(token, &path).await?["assets"].clone();
            screen["assets"] = kit::array(&assets)
                .iter()
                .take(kit::ROWS)
                .filter_map(|asset| {
                    let url = web::safe_link(text(asset, "hostedUrl"))?;
                    let name = [text(asset, "displayName"), text(asset, "originalFileName")].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
                    Some(json!({"id": text(asset, "id"), "name": ui::clean_line(name, 200), "picture": is_picture(asset, &url), "url": url}))
                })
                .collect();
            return Ok(());
        }
        let jobs: Vec<(usize, String)> = self.tokens.iter().cloned().enumerate().collect();
        let answers = kit::fan_out(jobs, 4, |(index, token)| async move { (index, get(&token, "/sites").await) }).await;
        let (mut sites, mut failed): (Vec<Value>, Vec<Fault>) = (vec![], vec![]);
        for (index, answer) in answers {
            match answer {
                Ok(answer) => {
                    for found in kit::array(&answer["sites"]).iter().map(|raw| site(raw, index)) {
                        if !sites.iter().any(|known| known["id"] == found["id"]) {
                            sites.push(found);
                        }
                    }
                }
                Err(fault) => failed.push(fault),
            }
        }
        let count = failed.len();
        if let Some(fault) = failed.into_iter().next().filter(|_| count == self.tokens.len()) {
            return Err(fault);
        }
        // ISO times sort as text; a site that was never published goes last.
        sites.sort_by(|a, b| text(b, "published").cmp(text(a, "published")));
        screen["failed"] = json!(count);
        screen["sites"] = json!(sites);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "assets" { assets(screen, view) } else { sites(screen, view) }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

fn assets(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let title = format!("Assets of {}", text(screen, "name"));
    let tiles: Vec<Value> = kit::array(&screen["assets"])
        .iter()
        .map(|asset| {
            let (name, url) = (text(asset, "name"), text(asset, "url"));
            let end = name.rsplit_once('.').map_or("file", |(_, end)| end);
            let image = if asset["picture"] == true { url.to_owned() } else { placeholder(end) };
            let actions = vec![view.action("Open Asset", "open", url), kit::copy(view, "Copy Asset Address", url, "Copied the address"), refresh.clone()];
            tile(text(asset, "id"), name, "", &image, actions)
        })
        .collect();
    let children = if tiles.is_empty() { vec![ui::empty("Grid.EmptyView", "No Assets", "This site has no uploaded files.", &[refresh])] } else { tiles };
    Page::new(title, grid(children, "Search assets"))
}

fn sites(screen: &Value, view: &mut View) -> Page {
    let common = vec![
        view.action("Create New Site", "open", "https://webflow.com/dashboard/sites/new"),
        view.action("Open Webflow Showcase", "open", "https://webflow.com/made-in-webflow"),
        view.action("Open Account Settings", "open", "https://webflow.com/dashboard/account/general"),
        view.action("Change Token", "settings", Value::Null),
        kit::refresh(view),
    ];
    let all = kit::array(&screen["sites"]);
    if all.is_empty() {
        let empty = ui::empty("Grid.EmptyView", "No Sites", "The token works, but it gives access to no site.", &common);
        return Page::new("Webflow Sites", grid(vec![empty], "Search sites"));
    }
    let tiles: Vec<Value> = all
        .iter()
        .take(kit::ROWS)
        .map(|site| {
            let (id, short, name) = (text(site, "id"), text(site, "short"), text(site, "name"));
            let mut actions = vec![];
            if !short.is_empty() {
                let live = format!("https://{short}.webflow.io");
                actions.push(view.action("Open in Designer", "open", format!("https://webflow.com/design/{short}")));
                actions.push(view.action("Open Live Site", "open", live.as_str()));
                actions.push(view.action("Open Site Settings", "open", format!("https://webflow.com/dashboard/sites/{short}")));
                actions.push(kit::copy(view, "Copy Live Address", &live, "Copied the address"));
            }
            if !id.is_empty() {
                actions.push(view.action("Show Assets", "push", json!({"kind": "assets", "id": id, "name": name, "token": site["token"]})));
            }
            actions.extend(common.clone());
            let date = kit::moment(text(site, "published"), "%-d %b %Y");
            let subtitle = if date.is_empty() { "Not published".into() } else { format!("Published {date}") };
            let image = site["image"].as_str().map_or_else(|| placeholder(name), str::to_owned);
            tile(id, name, &subtitle, &image, actions)
        })
        .collect();
    let published = all.iter().take(RECENT).filter(|site| !text(site, "published").is_empty()).count();
    let mut recent = tiles;
    let rest = recent.split_off(published);
    let failed = screen["failed"].as_u64().unwrap_or_default();
    let note = if failed > 0 { format!(" ({failed} token{} not accepted or not reachable)", if failed == 1 { " was" } else { "s were" }) } else { String::new() };
    let mut children = vec![];
    for (title, tiles) in [("Recently Published", recent), ("All Sites", rest)] {
        if !tiles.is_empty() {
            children.push(ui::node("Grid.Section", json!({"title": if children.is_empty() { format!("{title}{note}") } else { title.to_owned() }}), tiles));
        }
    }
    Page::new("Webflow Sites", grid(children, "Search sites"))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Sites { tokens: tokens(text(&payload["preferences"], "webflowToken")) };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_tokens_can_be_given() {
        assert_eq!(tokens(" a, b;a\n c,, "), ["a", "b", "c"]);
        assert!(tokens(" , ").is_empty());
    }

    #[test]
    fn sites_with_odd_names_get_no_links() {
        let one = site(&json!({"id": "a1", "shortName": "x.evil.example/", "displayName": "Мой 😀\nсайт", "previewUrl": "javascript:x"}), 2);
        assert_eq!((&one["short"], &one["name"], &one["image"], &one["token"]), (&json!(""), &json!("Мой 😀 сайт"), &Value::Null, &json!(2)));
    }

    #[test]
    fn pictures_are_recognized() {
        assert!(is_picture(&json!({"contentType": "image/png"}), "https://a.example/x") && is_picture(&json!({}), "https://a.example/x.JPG?1"));
        assert!(!is_picture(&json!({}), "https://a.example/x.pdf"));
        assert!(placeholder("<&я😀").starts_with("data:image/svg+xml;base64,"));
    }
}
