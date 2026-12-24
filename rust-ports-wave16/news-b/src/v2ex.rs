//! The topics that are discussed most on V2EX today, also through a proxy.
use crate::shared::{self, Row, ACTION, PAGE, REFRESH, RUN};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const HOT: &str = "https://www.v2ex.com/api/topics/hot.json";
const LIMIT: usize = 4 * 1024 * 1024;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) if verb != "refresh" => return shared::common(ctx, &verb, &data).await,
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = match shared::pref(payload, "proxy") {
        proxy if proxy.is_empty() => shared::json(HOT).await,
        proxy => through(&proxy).await,
    };
    let topics = loaded.and_then(|data| match data.as_array() {
        Some(topics) => Ok(topics.iter().take(PAGE).map(topic).collect()),
        None => Err("V2EX did not return a list of topics".into()),
    });
    shared::keep(state, topics)?;
    Ok(draw(state))
}

/// The address of the proxy. It may contain a password, so it never appears in a message.
fn proxy_address(raw: &str) -> Result<reqwest::Proxy, String> {
    let full = if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") };
    let valid = url::Url::parse(&full).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some());
    valid
        .then(|| reqwest::Proxy::all(&full).ok())
        .flatten()
        .ok_or_else(|| "The proxy in the settings is not a valid address. Use one like http://127.0.0.1:7890.".into())
}

async fn through(proxy: &str) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .proxy(proxy_address(proxy)?)
        .https_only(!cfg!(feature = "fixture-network"))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .user_agent("Tezbar-Extension/0.1")
        .build()
        .map_err(|_| "Could not start the HTTP client")?;
    let sent = client.get(address()).header("Accept", "application/json").send().await;
    let mut response = sent.map_err(|_| "Could not reach V2EX through the proxy. Check the proxy in the settings.")?;
    let (status, headers) = (response.status().as_u16(), response.headers().clone());
    if status == 407 {
        return Err("The proxy asks for a name and a password. Add them to its address in the settings.".into());
    }
    let mut body = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while reading the response")? {
        if body.len() + chunk.len() > LIMIT {
            return Err("The service response is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    shared::public(web::Reply { status, headers, body })?.json()
}

#[cfg(not(feature = "fixture-network"))]
fn address() -> String {
    HOT.into()
}

/// Test builds only talk to the local test server, like the shared HTTP client.
#[cfg(feature = "fixture-network")]
fn address() -> String {
    match std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        Ok(origin) => HOT.replacen("https:/", &origin, 1),
        Err(_) => "http://127.0.0.1:9".into(),
    }
}

fn topic(item: &Value) -> Value {
    let time = |name: &str| item[name].as_i64().filter(|time| *time > 0);
    json!({
        "id": shared::id(&item["id"]),
        "title": ui::clean_line(ui::text(item, "title"), 1200),
        "url": web::safe_link(ui::text(item, "url")).unwrap_or_default(),
        "node": ui::clean_line(ui::text(&item["node"], "title"), 200),
        "icon": web::safe_link(ui::text(&item["member"], "avatar_normal")).unwrap_or_default(),
        "changed": time("last_modified").or(time("created")).unwrap_or_default().saturating_mul(1000),
        "replies": item["replies"].as_u64(),
    })
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let topics = state["data"].take();
    let children = if let Some(reason) = state["error"].as_str() {
        vec![shared::failed(&mut view, "Could not load V2EX", reason)]
    } else if shared::list(&topics).is_empty() {
        let ids = [shared::refresh(&mut view)];
        vec![ui::empty("List.EmptyView", "No topics", "V2EX has no hot topics right now.", &ids)]
    } else {
        let again = shared::refresh(&mut view);
        let mut rows = vec![];
        for (index, topic) in shared::list(&topics).iter().enumerate() {
            let mut ids = shared::link_ids(&mut view, ui::text(topic, "url"));
            ids.push(again.clone());
            let icon = if ui::text(topic, "icon").is_empty() { "💬" } else { ui::text(topic, "icon") };
            let replies = topic["replies"].as_u64().map(|count| format!("💬 {count}")).unwrap_or_default();
            let row = Row::new(format!("t{index}-{}", ui::text(topic, "id")), icon, ui::text(topic, "title"))
                .subtitle(ui::text(topic, "node"))
                .note(&replies)
                .note(&shared::ago(topic["changed"].as_i64().unwrap_or_default()));
            rows.push(row.actions(ids));
        }
        rows
    };
    state["data"] = topics;
    view.finish(state, "V2EX Hot Topics", ui::node("List", json!({"searchBarPlaceholder": "Filter topics by title or node"}), children))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxies() {
        for good in ["http://127.0.0.1:7890", "127.0.0.1:7890", "https://me:secret@proxy.example.org"] {
            assert!(proxy_address(good).is_ok(), "{good}");
        }
        for bad in ["socks5://127.0.0.1:1080", "http://", "прокси 🎉", "http://a:secret@b:notaport"] {
            let reason = proxy_address(bad).unwrap_err();
            assert!(reason.contains("not a valid address") && !reason.contains("secret"), "{bad}");
        }
    }

    #[test]
    fn odd_topics_are_kept() {
        assert_eq!(topic(&json!({"id": 5, "title": "Привет\n🎉", "last_modified": 7}))["title"], "Привет 🎉");
        assert_eq!(topic(&json!({"last_modified": 7}))["changed"], 7000);
        assert_eq!(topic(&json!(3))["url"], "");
    }
}