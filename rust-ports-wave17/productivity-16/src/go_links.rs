//! The short links of the golink service in the user's own tailnet.
//!
//! The service is `http://go`, a name that only a Tailscale network knows. Plain http is used for
//! this one address; the connection itself is encrypted by Tailscale.
use crate::{kit::{self, array, text, After, App, Fault, Page, Row, View}, net::{part, Service}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const EXPORT: &str = "http://go/.export";
const LIMIT: usize = 24 * 1024 * 1024;
const MOST_LINKS: usize = 20_000;

struct Links;

/// One link per line, as JSON. Returns `None` if there are lines but no link in them.
fn read(export: &str) -> Option<Vec<Value>> {
    let lines = export.lines().filter(|line| !line.trim().is_empty());
    let links: Vec<Value> = lines
        .clone()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|link| {
            let (short, long) = (kit::line(text(&link, "Short")), ui::bounded(text(&link, "Long"), 4096));
            (!short.is_empty()).then(|| json!({"short": short, "long": long, "clicks": link["Clicks"].as_u64()}))
        })
        .take(MOST_LINKS)
        .collect();
    (!links.is_empty() || lines.count() == 0).then_some(links)
}

/// 2 for a find in the short name, 1 for one in the address.
fn score(link: &Value, query: &str) -> u8 {
    let holds = |name: &str| text(link, name).to_lowercase().contains(query);
    2 * u8::from(holds("short")) + u8::from(holds("long"))
}

/// Links with a gap to fill in only the service itself can open.
fn target(link: &Value) -> String {
    let long = text(link, "long");
    if long.contains("{{") { format!("http://go/{}", part(text(link, "short"))) } else { long.to_owned() }
}

/// A golink service with a certificate sends its visitors to its full name. Nothing else is followed.
fn full_name(reply: &web::Reply) -> Option<String> {
    let url = Url::parse(reply.header("location")?).ok()?;
    let host = url.host_str()?;
    let own = host.strip_prefix("go.").is_some_and(|rest| rest.ends_with(".ts.net"));
    ((300..400).contains(&reply.status) && url.scheme() == "https" && own && url.port().is_none()).then(|| format!("https://{host}/.export"))
}

impl App for Links {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true, "query": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let service = Service { name: "The go service", reason: |_| None, secret: String::new() };
        let missing = |fault: Fault| Fault::titled(&fault.title, format!("{} Make sure that you are connected to Tailscale and that your tailnet runs golink as “go”.", fault.message));
        let mut reply = service.ask(|| web::Request::get(EXPORT).allow_http().limit(LIMIT)).await.map_err(missing)?;
        if let Some(url) = full_name(&reply) {
            reply = service.ask(|| web::Request::get(&url).limit(LIMIT)).await.map_err(missing)?;
        }
        if !reply.ok() {
            return Err(service.refused(&reply));
        }
        screen["rows"] = json!(read(&reply.text()).ok_or_else(|| service.strange())?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query").trim().to_lowercase();
        let mut found: Vec<(u8, &Value)> = array(&screen["rows"]).iter().map(|link| (score(link, &query), link)).filter(|(score, _)| *score > 0).collect();
        found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let more = found.len() > kit::shown(screen);
        found.truncate(kit::shown(screen));
        let again = kit::refresh(view);
        let rows = found.iter().map(|(_, link)| {
            let (short, target) = (text(link, "short"), target(link));
            let actions = vec![view.action("Open in Browser", "open", target.as_str()), kit::copy(view, "Copy Short Link", &format!("go/{short}"), "Link copied"), again.clone()];
            let clicks = link["clicks"].as_u64().map(|n| kit::count(usize::try_from(n).unwrap_or(usize::MAX), "click")).unwrap_or_default();
            Row { id: short, title: &format!("go/{short}"), subtitle: text(link, "long"), icon: kit::glyph("🔗"), accessories: vec![kit::note(clicks)], actions }.build()
        });
        let rows = kit::rows_or(rows.collect(), "No Links Found", "No short name and no address holds this text.", std::slice::from_ref(&again));
        Page::new("Go Links", kit::list(rows, kit::searched("Search go links", screen, more)))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Links, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_has_one_link_per_line() {
        let links = read("{\"Short\":\"wiki\",\"Long\":\"https://w.example\",\"Clicks\":3}\r\n\nnonsense\n{\"Short\":\"\"}\n[1]\n{\"Short\":\"p\"}").unwrap();
        assert_eq!(links, [json!({"short": "wiki", "long": "https://w.example", "clicks": 3}), json!({"short": "p", "long": "", "clicks": null})]);
        assert_eq!(read("\n"), Some(vec![]));
        assert_eq!(read("<html>"), None);
    }

    #[test]
    fn short_names_count_more() {
        let link = json!({"short": "Вики", "long": "https://wiki.example"});
        assert_eq!([score(&link, "вик"), score(&link, "wiki"), score(&link, ""), score(&link, "zz")], [2, 1, 3, 0]);
        assert_eq!(target(&json!({"short": "s/x", "long": "https://a.example/{{.Path}}"})), "http://go/s%2Fx");
    }

    #[test]
    fn only_the_service_itself_may_send_elsewhere() {
        let sent = |status, to: &'static str| {
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert("location", reqwest::header::HeaderValue::from_static(to));
            full_name(&web::Reply { status, headers, body: vec![] })
        };
        assert_eq!(sent(302, "https://go.tail1.ts.net/.export").as_deref(), Some("https://go.tail1.ts.net/.export"));
        for to in ["http://go.tail1.ts.net/", "https://go.example/", "https://ts.net/", "https://evil.ts.net/", "https://go.ts.net.example/", "/x", "https://go.a.ts.net:99/"] {
            assert_eq!(sent(302, to), None, "{to}");
        }
        assert_eq!(sent(200, "https://go.tail1.ts.net/.export"), None);
    }
}
