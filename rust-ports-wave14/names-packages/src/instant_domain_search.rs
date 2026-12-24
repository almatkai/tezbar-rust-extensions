//! Instant Domain Search: which extensions of a name are free, ideas for other names, and names
//! that are for sale.
//!
//! The original extension uses an address that only answers Raycast or holders of a key. This one
//! uses the public tool server of the same service, <https://instantdomainsearch.com/mcp>.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://mcp.instantdomainsearch.com/mcp";
const SITE: &str = "https://instantdomainsearch.com/";
const CATEGORIES: [(&str, &str); 4] =
    [("all", "All"), ("extensions", "Extensions"), ("generator", "Generator"), ("premium", "Premium")];
/// Checked for every name, after the extension that was typed.
const POPULAR: [&str; 19] = [
    "com", "net", "org", "xyz", "top", "info", "shop", "online", "store", "site", "vip", "biz", "app", "live", "club",
    "tech", "icu", "life", "space",
];

struct Instant;

/// The name and the extensions to check: `acme.io` asks for .io first.
fn parse(input: &str) -> Option<(String, Vec<String>)> {
    let host = kit::hostname(&input.split_whitespace().collect::<String>())?;
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if !host.split('.').all(kit::registrable_label) {
        return None;
    }
    let (label, ending) = host.split_once('.').unwrap_or((host, "com"));
    let mut endings = vec![ending.to_owned()];
    endings.extend(POPULAR.iter().filter(|popular| **popular != ending).map(|popular| (*popular).to_owned()));
    Some((label.to_owned(), endings))
}

/// The JSON-RPC message in a plain answer or in an event stream.
fn message(body: &str) -> Option<Value> {
    serde_json::from_str(body).ok().or_else(|| {
        let events = body.lines().filter_map(|line| line.strip_prefix("data:"));
        events.filter_map(|data| serde_json::from_str::<Value>(data).ok()).find(|m| m["result"].is_object() || m["error"].is_object())
    })
}

async fn call(tool: &'static str, arguments: Value) -> Result<Value, Fault> {
    let titled = |message: String| Fault::titled("Could Not Search Domains", message);
    let ask = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
    let request = web::Request::post(API, ask)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2025-06-18");
    let reply = request.send().await.map_err(titled)?;
    if reply.status == 429 {
        return Err(Fault::titled("Too Many Requests", "Try again in a minute."));
    }
    let reply = reply.success().map_err(titled)?;
    let answer = message(&reply.text()).ok_or_else(|| titled("The service sent an answer that cannot be read.".into()))?;
    let result = &answer["result"];
    let said = text(&result["content"][0], "text");
    if answer["error"].is_object() || result["isError"] == true {
        let said = if said.is_empty() { text(&answer["error"], "message") } else { said };
        return Err(titled(ui::clean_line(said, 300)));
    }
    if result["structuredContent"].is_object() {
        return Ok(result["structuredContent"].clone());
    }
    serde_json::from_str(said).map_err(|_| titled("The service sent an unexpected answer.".into()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Standing {
    Free,
    Taken,
    ForSale,
    Reserved,
    Expiring,
    Unknown,
}

fn standing(found: &Value) -> Standing {
    if !kit::array(&found["markets"]).is_empty() {
        return Standing::ForSale;
    }
    match text(found, "registryStatus") {
        "pendingDelete" => return Standing::Expiring,
        "policyReserved" | "registryReserved" | "blocked" => return Standing::Reserved,
        "unavailable" if found["isRegistered"] != true => return Standing::Reserved,
        _ => {}
    }
    // For an extension outside its index the service says "not registered", without any source.
    let covered = !found["czdap"].is_null() || !found["securityTrails"].is_null();
    match found["isRegistered"].as_bool() {
        Some(true) => Standing::Taken,
        Some(false) if covered => Standing::Free,
        _ => Standing::Unknown,
    }
}

/// The lowest price in cents: of a sale, or of the registry for a premium name.
fn price(found: &Value) -> Option<u64> {
    let sales = kit::array(&found["markets"]).iter().filter_map(|m| m["price"].as_u64());
    let premium = found["premium"]["usd_cents"].as_u64().filter(|_| found["premium"]["is_premium"] == true);
    sales.chain(found["listings"]["lowestPrice"].as_u64()).min().or(premium).filter(|cents| *cents > 0)
}

fn dollars(cents: u64) -> String {
    let whole = format!("${}", kit::thousands(cents / 100));
    if cents.is_multiple_of(100) { whole } else { format!("{whole}.{:02}", cents % 100) }
}

fn domain(found: &Value) -> Option<String> {
    let (label, ending) = (text(found, "label"), text(found, "tld"));
    (!label.is_empty() && !ending.is_empty()).then(|| format!("{label}.{ending}"))
}

/// The fields that are shown, once per domain.
fn slim(list: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for found in kit::array(list) {
        let Some(domain) = domain(found).filter(|d| out.iter().all(|known| known["domain"] != *d)) else { continue };
        out.push(json!({
            "domain": domain, "label": found["label"], "tld": found["tld"], "isRegistered": found["isRegistered"],
            "czdap": found["czdap"], "securityTrails": found["securityTrails"], "registryStatus": found["registryStatus"],
            "markets": found["markets"], "listings": found["listings"], "premium": found["premium"],
            "asOf": found["isRegisteredAsOf"], "page": found["research_url"],
        }));
    }
    out
}

fn on_site(path: &str, parameters: &[(&str, &str)]) -> String {
    let base = format!("{SITE}{path}");
    let url = if parameters.is_empty() { Url::parse(&base) } else { Url::parse_with_params(&base, parameters) };
    url.map(String::from).unwrap_or_default()
}

fn row(section: &str, found: &Value, view: &mut View) -> Value {
    let domain = text(found, "domain");
    let (standing, price) = (standing(found), price(found));
    let (label, colour) = match standing {
        Standing::Free => ("Available", "green"),
        Standing::Taken => ("Taken", "red"),
        Standing::ForSale => ("For Sale", "blue"),
        Standing::Reserved => ("Reserved", "red"),
        Standing::Expiring => ("Expiring", "orange"),
        Standing::Unknown => ("Unknown", "grey"),
    };
    let main = match (standing, price) {
        (Standing::Free, _) | (Standing::ForSale, Some(_)) => "Buy",
        (Standing::ForSale, None) => "Make Offer",
        _ => "Look Up",
    };
    let page = web::safe_link(text(found, "page")).unwrap_or_else(|| on_site("research", &[("q", domain)]));
    let actions = vec![
        view.action(main, "open", page),
        view.action("Search on the Website", "open", on_site("", &[("q", domain)])),
        view.action("View Details", "open", on_site(&format!("check/{domain}"), &[])),
        kit::copy(view, "Copy Domain", domain, "Copied the domain"),
        view.action("Paste Domain", "paste", domain),
        kit::refresh(view),
    ];
    Row {
        id: &format!("{section}-{domain}"),
        title: domain,
        subtitle: &price.map(dollars).unwrap_or_default(),
        icon: kit::icon("CircleFilled", colour),
        accessories: vec![kit::note(label)],
        actions,
        ..Default::default()
    }
    .build()
}

impl App for Instant {
    const DEBOUNCE: u64 = 200;

    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "query": ui::clean_line(text(payload, "searchText"), 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let why = text(screen, "why").to_owned();
        if why == "open" {
            screen["category"] = kit::kept(ctx, "category").await;
        }
        if why == "choice" {
            return Ok(());
        }
        screen["results"] = Value::Null;
        if text(screen, "query").trim().chars().count() < 2 {
            return Ok(());
        }
        let Some((label, endings)) = parse(text(screen, "query")) else { return Ok(()) };
        let (extensions, ideas) = tokio::join!(
            call("search_domains", json!({"name": label, "tlds": endings, "limit": endings.len()})),
            call("generate_domain_variations", json!({"name": label, "limit": 40})),
        );
        let (extensions, ideas) = (slim(&extensions?["domains"]), slim(&ideas?["variations"]));
        let premium: Vec<&Value> = extensions.iter().chain(&ideas).filter(|f| price(f).is_some() || standing(f) == Standing::ForSale).collect();
        screen["results"] = json!({"extensions": extensions, "generator": ideas, "premium": premium});
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let chosen = text(screen, "category");
        let chosen = CATEGORIES.iter().map(|(value, _)| *value).find(|value| *value == chosen).unwrap_or("all");
        let results = &screen["results"];
        let mut children = vec![];
        for (section, title) in &CATEGORIES[1..] {
            let rows: Vec<Value> = kit::array(&results[section]).iter().map(|found| row(section, found, view)).collect();
            if !rows.is_empty() && (chosen == "all" || chosen == *section) {
                // The service rebuilds its index daily, so a name can be gone since then.
                let date = kit::array(&results[section]).iter().find_map(|f| f["asOf"].as_str()).filter(|_| *section == "extensions");
                let title = date.map_or_else(|| (*title).to_owned(), |date| format!("{title} (as of {})", ui::clean_line(date, 20)));
                children.push(ui::section(&title, rows));
            }
        }
        if children.is_empty() {
            let query = text(screen, "query").trim();
            let (title, hint) = if results.is_object() {
                ("Nothing Found", "Choose another category or name.")
            } else if query.chars().count() < 2 {
                ("Search for Domain Names", "Type a name, such as acme or acme.io.")
            } else {
                ("Not a Domain Name", "A domain name has letters, digits and hyphens.")
            };
            let refresh = kit::refresh(view);
            children.push(ui::empty("List.EmptyView", title, hint, &[refresh]));
        }
        let dropdown = kit::choice(view, "Category", "category", chosen, true, &CATEGORIES);
        let props = json!({"searchBarPlaceholder": "Search domains", "searchBarAccessory": dropdown});
        Page::new("Instant Domain Search", kit::search_list(children, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb != "paste" {
            return Ok(After::Redraw);
        }
        let reply = ctx.host("host.clipboard.pasteText", json!({"text": data})).await?;
        ui::checked(reply, "Tezbar could not paste into the app")?;
        Ok(After::Reply(ui::hud("Pasted the domain")))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Instant, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_typed_extension_is_checked_first() {
        let (label, endings) = parse(" My Shop.io ").unwrap();
        assert_eq!((label.as_str(), endings[0].as_str(), endings.len()), ("myshop", "io", 20));
        let (label, endings) = parse("https://www.acme.co.uk/x").unwrap();
        assert_eq!((label.as_str(), endings[0].as_str()), ("acme", "co.uk"));
        assert_eq!(parse("acme").unwrap().1, POPULAR);
        assert_eq!(parse("кофе").unwrap().0, "xn--e1ajmy");
        for bad in ["a_b", "-a", "", "a..b", &"щ".repeat(400)] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_name_is_free_only_when_the_index_covers_it() {
        let of = |found: Value| standing(&found);
        assert_eq!(of(json!({"isRegistered": false, "czdap": false})), Standing::Free);
        assert_eq!(of(json!({"isRegistered": false, "czdap": null, "securityTrails": null})), Standing::Unknown);
        assert_eq!(of(json!({"isRegistered": null, "czdap": true})), Standing::Unknown);
        assert_eq!(of(json!({"isRegistered": true})), Standing::Taken);
        assert_eq!(of(json!({"isRegistered": true, "markets": [{}]})), Standing::ForSale);
        assert_eq!(of(json!({"isRegistered": false, "czdap": false, "registryStatus": "registryReserved"})), Standing::Reserved);
        assert_eq!(of(json!({"isRegistered": true, "registryStatus": "unavailable"})), Standing::Taken);
        assert_eq!(of(json!({"isRegistered": true, "registryStatus": "pendingDelete"})), Standing::Expiring);
    }

    #[test]
    fn prices_are_the_lowest_ones() {
        let found = json!({"markets": [{"price": 500000}, {"price": 123450}, {"price": null}], "listings": {"lowestPrice": 999999}});
        assert_eq!(price(&found).map(dollars).as_deref(), Some("$1,234.50"));
        let premium = |is: bool| json!({"premium": {"is_premium": is, "usd_cents": 159900}});
        assert_eq!(price(&premium(true)).map(dollars).as_deref(), Some("$1,599"));
        assert_eq!(price(&premium(false)), None);
        assert_eq!(price(&json!({"markets": [{"price": 0}]})), None);
    }

    #[test]
    fn answers_come_plain_or_as_events() {
        assert_eq!(message(r#"{"result": {}}"#).unwrap()["result"], json!({}));
        assert_eq!(message("event: message\ndata: {\"id\":1}\n\ndata: {\"result\":{\"a\":1}}\n").unwrap()["result"]["a"], 1);
        assert!(message("<html>").is_none());
    }

    #[test]
    fn repeated_domains_are_shown_once() {
        let list = json!([{"label": "a", "tld": "com"}, {"label": "a", "tld": "com"}, {"label": "", "tld": "com"}, 5]);
        assert_eq!(slim(&list).len(), 1);
    }
}
