//! URL Unshortener: follows redirects one hop at a time, without loading the pages.
//!
//! A short link can point anywhere, so every hop is resolved first, refused if any of its
//! addresses is private, and then connected to exactly the addresses that were checked.
use crate::shared::{self, list, ACTION, RUN, SEARCH};
use reqwest::{header::LOCATION, redirect, Client, Method, StatusCode};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::{Host, Url};

const MAX_HOPS: usize = 20;
const NO_LINK: &str = "Select or copy a web address first";

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "unshorten-url-quick" {
        return if op == RUN { quick(ctx).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        RUN => {
            let typed = ui::text(payload, "searchText");
            let url = match shared::web_url(typed) {
                Some(url) => Some(url),
                None => link_at_hand(ctx).await,
            };
            *state = json!({"text": url.map(String::from).unwrap_or_default()});
            trace(state).await;
            Ok(steps_view(state))
        }
        SEARCH => {
            *state = json!({"text": ui::text(payload, "searchText")});
            tokio::time::sleep(Duration::from_millis(300)).await;
            trace(state).await;
            Ok(steps_view(state))
        }
        ACTION => match ui::route(state, payload) {
            Some((verb, url)) => {
                let url = url.as_str().unwrap_or_default();
                match verb.as_str() {
                    "copy" => ui::copy_text(ctx, url, "Copied the address").await,
                    "paste" => shared::paste(ctx, url).await.map(|_| sdk::unchanged()),
                    "open" => ui::open_url(ctx, url).await,
                    _ => {
                        if ui::text(state, "text").trim().is_empty() {
                            state["text"] = json!(link_at_hand(ctx).await.map(String::from).unwrap_or_default());
                        }
                        trace(state).await;
                        Ok(steps_view(state))
                    }
                }
            }
            None => Ok(steps_view(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

async fn link_at_hand(ctx: &ExtensionContext) -> Option<Url> {
    if let Some(url) = shared::selected_text(ctx).await.and_then(|text| shared::web_url(&text)) {
        return Some(url);
    }
    shared::web_url(&shared::clipboard_text(ctx).await?)
}

async fn quick(ctx: &ExtensionContext) -> CoreResult {
    shared::hide_window(ctx).await;
    let url = link_at_hand(ctx).await.ok_or(NO_LINK)?;
    let steps = follow(url).await;
    let last = steps.last().ok_or(NO_LINK)?;
    if let Some(problem) = &last.problem {
        return Err(problem.clone());
    }
    shared::paste(ctx, &last.url).await?;
    Ok(sdk::no_view("Pasted the full address"))
}

struct Step {
    url: String,
    status: u16,
    problem: Option<String>,
}

async fn trace(state: &mut Value) {
    let steps = match shared::web_url(ui::text(state, "text")) {
        Some(url) => follow(url).await,
        None => vec![],
    };
    state["steps"] = steps.iter().map(|s| json!({"url": s.url, "status": s.status, "problem": s.problem})).collect();
}

async fn follow(start: Url) -> Vec<Step> {
    let mut steps = Vec::new();
    // Below the command's own time limit, so that the hops found so far are still shown.
    let walk = tokio::time::timeout(Duration::from_secs(45), walk(start, &mut steps)).await;
    if walk.is_err() {
        if let Some(last) = steps.last_mut() {
            last.problem = Some("Following this link took too long".into());
        }
    }
    steps
}

async fn walk(start: Url, steps: &mut Vec<Step>) {
    let mut visited = HashSet::new();
    let mut url = start;
    loop {
        steps.push(Step { url: url.to_string(), status: 0, problem: None });
        let too_many = steps.len() > MAX_HOPS;
        let Some(step) = steps.last_mut() else { return };
        if too_many {
            step.problem = Some(format!("Stopped after {MAX_HOPS} redirects"));
            return;
        }
        if !visited.insert(without_fragment(&url)) {
            step.problem = Some("This link redirects in a circle".into());
            return;
        }
        let location = match ask(&url).await {
            Ok((status, location)) => {
                step.status = status;
                location
            }
            Err(problem) => {
                step.problem = Some(problem);
                return;
            }
        };
        let Some(location) = location else { return };
        match next_url(&url, &location) {
            Ok(next) => url = next,
            Err((shown, problem)) => {
                steps.push(Step { url: shown, status: 0, problem: Some(problem) });
                return;
            }
        }
    }
}

fn without_fragment(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    url.into()
}

/// Where a `Location` header leads, or the address to show and why it is not followed.
fn next_url(from: &Url, location: &str) -> Result<Url, (String, String)> {
    let shown = ui::clean_line(location, 2000);
    let Ok(mut next) = from.join(location.trim()) else {
        return Err((shown, "The redirect points to an invalid address".into()));
    };
    if !matches!(next.scheme(), "http" | "https") || next.host().is_none() {
        let problem = format!("This link opens an app ({}:), not a web page", next.scheme());
        return Err((shown, problem));
    }
    let _ = next.set_username("");
    let _ = next.set_password(None);
    if next.fragment().is_none() {
        next.set_fragment(from.fragment());
    }
    Ok(next)
}

/// Asks for one address and returns its status and redirect target. The body is never read.
async fn ask(url: &Url) -> Result<(u16, Option<String>), String> {
    let addresses = resolve(url).await?;
    let host = url.host_str().unwrap_or_default();
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        // A proxy would look the name up again and could reach something else.
        .no_proxy()
        .resolve_to_addrs(host, &addresses)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .user_agent("Tezbar-Extension/0.1")
        .build()
        .map_err(|_| "Could not start the HTTP client")?;
    let target = wire(url)?;
    let head = client.request(Method::HEAD, target.clone()).send().await;
    let reply = match head {
        Ok(reply) if reply.status().as_u16() < 400 => Ok(reply),
        Err(error) if error.is_connect() || error.is_timeout() => Err(error),
        // Many servers refuse HEAD, or answer it differently.
        _ => client.request(Method::GET, target).send().await,
    };
    let reply = reply.map_err(|error| {
        if error.is_timeout() {
            format!("{host} took too long to answer")
        } else {
            format!("Could not connect to {host}")
        }
    })?;
    let status = reply.status().as_u16();
    let location = reply
        .headers()
        .get(LOCATION)
        .filter(|_| (300..400).contains(&status) && status != 304)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .filter(|value| !value.trim().is_empty());
    Ok((status, location))
}

async fn resolve(url: &Url) -> Result<Vec<SocketAddr>, String> {
    let port = url.port_or_known_default().unwrap_or(443);
    let addresses: Vec<SocketAddr> = match url.host() {
        Some(Host::Ipv4(ip)) => vec![(ip, port).into()],
        Some(Host::Ipv6(ip)) => vec![(ip, port).into()],
        Some(Host::Domain(name)) => look_up(name, port).await?,
        None => return Err("The address has no host".into()),
    };
    let host = url.host_str().unwrap_or_default();
    if addresses.is_empty() {
        return Err(format!("{host} does not exist"));
    }
    if addresses.iter().any(|address| !is_public(address.ip())) {
        return Err(format!("{host} is on a private network, so it was not contacted"));
    }
    Ok(addresses)
}

#[cfg(not(feature = "fixture-network"))]
async fn look_up(name: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((name, port)))
        .await
        .map_err(|_| format!("Looking up {name} took too long"))?
        .map(Iterator::collect)
        .map_err(|_| format!("{name} could not be found"))
}

/// Tests: `TEZBAR_PORT_FIXTURE_DNS` maps names to addresses; every other name is public.
#[cfg(feature = "fixture-network")]
async fn look_up(name: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let table: Value = std::env::var("TEZBAR_PORT_FIXTURE_DNS")
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let list = table[name].as_str().unwrap_or("93.184.215.14").split(',').filter(|s| !s.is_empty());
    Ok(list.filter_map(|ip| Some(SocketAddr::new(ip.parse().ok()?, port))).collect())
}

#[cfg(not(feature = "fixture-network"))]
fn wire(url: &Url) -> Result<Url, String> {
    Ok(url.clone())
}

/// Tests: the same route as `web::Request`, `<origin>/<real host>/<path>`.
#[cfg(feature = "fixture-network")]
fn wire(url: &Url) -> Result<Url, String> {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").map_err(|_| "No fixture server")?;
    let mut routed = Url::parse(&origin).map_err(|_| "Invalid fixture origin")?;
    if routed.host_str() != Some("127.0.0.1") {
        return Err("Fixture origin must be 127.0.0.1".into());
    }
    routed.set_path(&format!("/{}{}", url.host_str().unwrap_or_default(), url.path()));
    routed.set_query(url.query());
    Ok(routed)
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224 // multicast, reserved, broadcast
        || (a == 100 && (64..128).contains(&b)) // carrier and Tailscale addresses
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (18..20).contains(&b)))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let part = ip.segments();
    let embedded = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        is_public_v4(Ipv4Addr::new(a, b, c, d))
    };
    match part {
        // An IPv4 address in IPv6 clothing: mapped, NAT64, 6to4.
        [0, 0, 0, 0, 0, 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => embedded(high, low),
        [0x2002, high, low, ..] => embedded(high, low),
        // Teredo, benchmarking, ORCHID and documentation.
        [0x2001, second, ..] if second < 0x200 || second == 0xdb8 => false,
        // Everything outside the global unicast range is local, multicast or reserved.
        [first, ..] => (0x2000..0x4000).contains(&first),
    }
}

fn steps_view(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let text = ui::text(state, "text").to_owned();
    let steps = list(&state["steps"]);
    let mut children = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let (url, status) = (ui::text(step, "url"), step["status"].as_u64().unwrap_or(0) as u16);
        let last = index + 1 == steps.len();
        let note = match step["problem"].as_str() {
            Some(problem) => problem.to_owned(),
            None if last && status < 400 => "Final address".into(),
            None => reason(status).into(),
        };
        let mark = if status > 0 { status.to_string() } else { "Stopped".into() };
        let ids = vec![
            view.action("Copy Address", "copy", url),
            view.action("Paste Address", "paste", url),
            view.action("Open in Browser", "open", url),
        ];
        children.push(ui::list_item(&format!("h{index}"), url, &note, Some(&mark), ids));
    }
    if children.is_empty() {
        let (title, note) = if text.trim().is_empty() {
            ("Paste a short link", "The selection and the clipboard contain no web address")
        } else {
            ("That is not a web address", "Try one like bit.ly/example")
        };
        children.push(ui::empty("List.EmptyView", title, note, std::slice::from_ref(&refresh)));
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Paste or type a short link", "searchText": text, "actionIds": [refresh],
            "__hasServerSearch": true, "filtering": false,
        }),
        children,
    );
    shared::finish(view, state, "Unshorten URL", root)
}

fn reason(status: u16) -> &'static str {
    StatusCode::from_u16(status).ok().and_then(|code| code.canonical_reason()).unwrap_or("Unknown status")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_are_recognised_in_every_form() {
        for bad in [
            "127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.77.254.64", "0.0.0.0",
            "224.0.0.1", "255.255.255.255", "198.18.0.1", "192.0.2.1", "::1", "::", "fe80::1", "fd00::1", "ff02::1",
            "::ffff:127.0.0.1", "::ffff:10.0.0.1", "64:ff9b::7f00:1", "2002:7f00:1::", "2001:db8::1", "::7f00:1",
        ] {
            assert!(!is_public(bad.parse().unwrap()), "{bad}");
        }
        for good in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "::ffff:8.8.8.8", "2001:4860::8888"] {
            assert!(is_public(good.parse().unwrap()), "{good}");
        }
    }

    #[test]
    fn redirect_targets_are_resolved() {
        let from = Url::parse("https://a.example/x/y?q=1#part").unwrap();
        let next = |to: &str| next_url(&from, to).map(String::from);
        assert_eq!(next("/z").unwrap(), "https://a.example/z#part");
        assert_eq!(next("w").unwrap(), "https://a.example/x/w#part");
        assert_eq!(next("//b.example/#own").unwrap(), "https://b.example/#own");
        assert_eq!(next("http://user:pw@b.example/").unwrap(), "http://b.example/#part");
        assert_eq!(next("https://b.example/привет").unwrap(), "https://b.example/%D0%BF%D1%80%D0%B8%D0%B2%D0%B5%D1%82#part");
        assert!(next("market://details?id=1").unwrap_err().1.contains("market"));
        assert!(next("javascript:alert(1)").is_err());
        assert!(next("https://[bad").is_err());
    }

    #[tokio::test]
    async fn literal_private_addresses_are_refused_before_connecting() {
        for url in ["http://127.0.0.1:1/", "http://0x7f.1/", "http://[::1]/", "http://2130706433/"] {
            let problem = ask(&Url::parse(url).unwrap()).await.unwrap_err();
            assert!(problem.contains("private network"), "{url}: {problem}");
        }
    }
}
