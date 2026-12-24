//! The Forest: a random website from theforest.link, the walks so far, and suggesting a website.
use crate::kit::{self, array, confirm, copy, danger, note, plural, refresh, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{Host, Url};

const FOREST: &str = "https://theforest.link/";
const WALK: &str = "https://theforest.link/go-for-a-walk/";
const PLANT: &str = "https://theforest.link/api/submit/index.php";
const STORE: &str = "walks";
const KEEP: usize = 100;

/// Where the walk leads. The Forest answers with a redirect, which is read but not followed, so
/// that only the browser visits the website.
async fn destination() -> Result<String, String> {
    let mut at = Url::parse(WALK).map_err(|_| "Invalid address")?;
    for _ in 0..5 {
        let reply = web::Request::get(at.as_str()).timeout(8).send().await?;
        let next = reply.header("location").filter(|_| (300..400).contains(&reply.status));
        let next = next.and_then(|next| at.join(next).ok());
        at = next.ok_or("The Forest did not answer with a website")?;
        if at.host_str() != Some("theforest.link") {
            return web::safe_link(at.as_str()).ok_or_else(|| "The Forest answered with an address that cannot be opened".into());
        }
        // Stay on the secure site even if a redirect inside it says http.
        let _ = at.set_scheme("https");
    }
    Err("The Forest redirected too many times".into())
}

async fn walk(ctx: &ExtensionContext) -> CoreResult {
    let Ok(target) = destination().await else {
        // The browser may still get through, only the history cannot know where to.
        ui::open_url(ctx, WALK).await?;
        return Ok(sdk::no_view("Opened The Forest. This walk is not in the history, because its website could not be read."));
    };
    ui::open_url(ctx, &target).await?;
    let entry = json!({"url": target, "walkedAt": chrono::Utc::now().to_rfc3339()});
    let saved = sdk::update_store(ctx, STORE, move |store| {
        let mut walks = array(&store["walks"]).to_vec();
        walks.insert(0, entry);
        walks.truncate(KEEP);
        store["walks"] = json!(walks);
        Ok(())
    });
    Ok(sdk::no_view(&match saved.await {
        Ok(_) => format!("Walked to {}", site(&target)),
        Err(_) => format!("Walked to {}, but the history could not be saved", site(&target)),
    }))
}

fn site(address: &str) -> String {
    let host = Url::parse(address).ok().and_then(|url| url.host_str().map(str::to_owned));
    let host = host.unwrap_or_else(|| address.to_owned());
    host.strip_prefix("www.").map(str::to_owned).unwrap_or(host)
}

/// The full address of a website somebody typed. A bare domain gets `https://`.
fn website(typed: &str) -> Result<String, String> {
    const HELP: &str = "Enter a domain, such as example.com, or an address that starts with https://";
    let typed = typed.trim();
    if typed.is_empty() || typed.len() > 2000 || typed.contains('\\') || typed.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(HELP.into());
    }
    let lower = typed.to_ascii_lowercase();
    let schemed = lower.starts_with("https://") || lower.starts_with("http://");
    let rest = if schemed { typed.split_once("://").map_or("", |(_, rest)| rest) } else { typed };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') || authority.ends_with(':') || authority.is_empty() {
        return Err(HELP.into());
    }
    let url = Url::parse(&if schemed { typed.to_owned() } else { format!("https://{typed}") }).map_err(|_| HELP)?;
    let fine = match url.host() {
        Some(Host::Domain(host)) => {
            let name = host.strip_suffix('.').unwrap_or(host);
            let label = |part: &str| {
                let edge = |b: Option<&u8>| b.is_some_and(u8::is_ascii_alphanumeric);
                let bytes = part.as_bytes();
                part.len() <= 63 && edge(bytes.first()) && edge(bytes.last()) && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
            };
            name.len() <= 253 && name.split('.').all(label) && (schemed || name.contains('.') || name == "localhost")
        }
        Some(_) => true,
        None => false,
    };
    if fine { Ok(url.into()) } else { Err(HELP.into()) }
}

struct Forest;

impl App for Forest {
    fn home(&self, command: &str) -> Value {
        json!({"kind": if command == "plant-a-website" { "plant" } else { "history" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "history" {
            let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The walk history could not be read")?;
            screen["walks"] = json!(array(&store["walks"]));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "plant" {
            let actions = vec![view.submit("Plant Website", "plant", Value::Null)];
            let fields = vec![
                kit::describe("", "Suggest a website for The Forest. Somebody may look at it before it appears there."),
                kit::field("TextField", "website", "Website", json!({"placeholder": "example.com", "required": true})),
            ];
            return ("Plant a Website".into(), kit::form("Plant a Website", fields, actions));
        }
        let again = refresh(view);
        let walks = array(&screen["walks"]);
        let mut children = vec![];
        for (index, walk) in walks.iter().enumerate() {
            let address = text(walk, "url");
            let actions = vec![
                view.action("Open in Browser", "open", address),
                copy(view, "Copy Address", address, "Address copied"),
                again.clone(),
                danger(view, "Clear Walk History", "clear", walks.len()),
            ];
            let when = note(kit::stamp(text(walk, "walkedAt")));
            children.push(kit::row(&format!("w{index}"), &site(address), address, vec![when], actions));
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Walks Yet", "Run Go for a Walk. The websites it opens are listed here.", &[again]));
        }
        ("Walk History".into(), kit::list(children, json!({"searchBarPlaceholder": "Search earlier walks"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "plant" => {
                let website = website(kit::typed(payload, "website"))?;
                let question = format!("{website}\n\nIt is sent to theforest.link and may be listed there for everybody.");
                if !confirm(ctx, "Suggest this website?", &question, "Plant Website").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                let request = web::Request::new(Method::POST, PLANT).body(web::Body::Form(vec![("website".into(), website)]));
                request.timeout(20).send().await?.success()?;
                Ok(After::Said("The website was sent to The Forest".into()))
            }
            "clear" => {
                let question = format!("This removes {} for good.", plural(data.as_u64().unwrap_or(0) as usize, "saved walk"));
                if !confirm(ctx, "Clear the walk history?", &question, "Clear History").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                let cleared = sdk::update_store(ctx, STORE, |store| {
                    store["walks"] = json!([]);
                    Ok(())
                });
                cleared.await.map_err(|_| "The walk history could not be cleared")?;
                Ok(After::Changed("Walk history cleared".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("go-to-a-random-site", "extension:run-command") => walk(ctx).await,
        ("open-the-forest", "extension:run-command") => {
            ui::open_url(ctx, FOREST).await?;
            Ok(sdk::no_view("Opened The Forest"))
        }
        _ => kit::serve(&Forest, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websites_are_completed_and_checked() {
        for (typed, expected) in [
            (" example.com ", "https://example.com/"),
            ("example.com:8080/a?b#c", "https://example.com:8080/a?b#c"),
            ("HTTP://Example.com/A", "http://example.com/A"),
            ("пример.рф", "https://xn--e1afmkfd.xn--p1ai/"),
            ("https://intranet/", "https://intranet/"),
            ("localhost:3000", "https://localhost:3000/"),
            ("http://[::1]/", "http://[::1]/"),
        ] {
            assert_eq!(website(typed).as_deref(), Ok(expected), "{typed}");
        }
        for bad in [
            "", "   ", "word", "two words.com", "mailto:a@b.co", "ftp://example.com", "https:///example.com", "//example.com",
            "user@example.com", "https://u:p@example.com", "example.com:", "-bad.com", "a..b", "a\\b.com", "javascript:alert(1)", "🙂",
        ] {
            assert!(website(bad).is_err(), "{bad} {:?}", website(bad));
        }
        assert!(website(&format!("{}.com", "a".repeat(64))).is_err());
        assert!(website(&"a.".repeat(5000)).is_err());
    }

    #[test]
    fn rows_are_named_after_the_site() {
        assert_eq!(site("https://www.example.com/a"), "example.com");
        assert_eq!(site("broken"), "broken");
    }
}
