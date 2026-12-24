//! Query.Domains: one name checked under many extensions, with WHOIS dates and traffic.
use crate::kit::{self, text, After, App, Fault, Meta, Page, Row, View};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.query.domains/api/v1";
const KEYS: &str = "https://query.domains/account/api-keys";
const DEFAULT_TLDS: &str = "com,ai,org,net,io,app,dev,xyz,co,me,tech,online";

struct Domains;

fn endings(setting: &str) -> Vec<String> {
    let parse = |list: &str| {
        let mut out: Vec<String> = vec![];
        for part in list.split(',') {
            // Also accepts `.рф`, which the service knows by its ASCII form.
            let ending = kit::hostname(&format!("a.{}", part.trim().trim_start_matches('.')));
            if let Some(ending) = ending.as_deref().and_then(|e| e.strip_prefix("a.")) {
                if !out.iter().any(|known| known == ending) {
                    out.push(ending.to_owned());
                }
            }
        }
        out.truncate(100);
        out
    };
    let chosen = parse(setting);
    if chosen.is_empty() { parse(DEFAULT_TLDS) } else { chosen }
}

#[derive(Debug, PartialEq)]
struct Query {
    /// Set when the user typed a full domain.
    exact: Option<String>,
    domains: Vec<String>,
}

fn query(input: &str, endings: &[String]) -> Result<Query, &'static str> {
    const BAD: &str = "A domain name has letters, digits and hyphens, and no spaces.";
    let host = kit::hostname(input).ok_or(BAD)?;
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let (label, ending) = host.split_once('.').map_or((host, None), |(label, ending)| (label, Some(ending)));
    if !host.split('.').all(kit::registrable_label) {
        return Err(BAD);
    }
    let exact = ending.map(|ending| format!("{label}.{ending}"));
    let mut domains: Vec<String> = endings.iter().map(|ending| format!("{label}.{ending}")).collect();
    if let Some(exact) = exact.as_ref().filter(|exact| !domains.contains(exact)) {
        domains.insert(0, exact.clone());
    }
    Ok(Query { exact, domains })
}

fn moment(raw: &str) -> Option<DateTime<Utc>> {
    let day = || NaiveDate::parse_from_str(raw.trim().get(..10)?, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0).map(|t| t.and_utc());
    kit::when(raw).or_else(day)
}

fn registered(raw: &str, now: DateTime<Utc>, format: &str) -> String {
    let Some(date) = moment(raw) else { return String::new() };
    match (now - date).num_days() {
        _ if date > now => date.format(format).to_string(),
        0 => "Today".into(),
        1 => "Yesterday".into(),
        days @ 2..=30 => format!("{days} days ago"),
        _ => date.format(format).to_string(),
    }
}

fn expires(raw: &str, now: DateTime<Utc>) -> String {
    let Some(date) = moment(raw) else { return String::new() };
    match (date - now).num_days() {
        _ if date < now => "Expired".into(),
        0 => "Expires today".into(),
        1 => "Expires tomorrow".into(),
        days @ 2..=90 => format!("Expires in {days} days"),
        _ => date.format("%Y-%m-%d").to_string(),
    }
}

/// `1234567` as `1.23M`.
fn visits(number: f64) -> String {
    for (size, unit) in [(1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if number >= size {
            let short = format!("{:.2}", number / size);
            return format!("{}{unit}", short.strip_suffix(".00").unwrap_or(&short));
        }
    }
    format!("{number:.0}")
}

/// The answer of the service, or what to do about its refusal.
async fn call(url: Url, key: &str, limit: u64) -> Result<Value, Fault> {
    let titled = |message: String| Fault::titled("Could Not Check Domains", message);
    let reply = web::Request::get(url).bearer(key).timeout(limit).send().await.map_err(titled)?;
    if matches!(reply.status, 401 | 403) {
        let message = "query.domains did not accept the API key. Check it in the settings.";
        return Err(Fault::setup("Invalid API Key", message, Some(("Get an API Key", KEYS))));
    }
    let data = reply.success().and_then(|reply| reply.json()).map_err(titled)?;
    if data["error"].as_i64().is_some_and(|code| code != 0) {
        let said = [text(&data, "message"), text(&data, "note")].into_iter().find(|s| !s.is_empty());
        let said = ui::clean_line(&said.unwrap_or("The service could not answer this request.").replace(key, "…"), 300);
        return Err(titled(said));
    }
    Ok(data)
}

fn address(path: &str) -> Result<Url, Fault> {
    Url::parse(&format!("{API}/{path}")).map_err(|_| "That domain cannot be checked".into())
}

/// Registration dates and traffic of one domain. Each half says so when it is missing.
async fn inspect(domain: &str, key: &str) -> Result<Value, Fault> {
    let encoded = sdk::encode_component(domain);
    let whois = address(&format!("whois?domain={encoded}"))?;
    let traffic = address(&format!("traffic/{encoded}"))?;
    let (whois, traffic) = tokio::join!(call(whois, key, 20), call(traffic, key, 20));
    let note = |result: &Result<Value, Fault>| result.as_ref().err().map(|fault| fault.message.clone());
    let notes = (note(&whois), note(&traffic));
    if let (Err(fault), Err(_)) = (&whois, &traffic) {
        return Err(fault.clone());
    }
    let (mut whois, mut traffic) = (whois.unwrap_or_default(), traffic.unwrap_or_default());
    Ok(json!({
        "whois": whois["parsed"].take(), "whoisNote": notes.0,
        "traffic": traffic["data"]["traffic"].take(), "trafficNote": notes.1,
    }))
}

fn actions(domain: &str, view: &mut View) -> Vec<String> {
    vec![
        kit::copy(view, "Copy Domain", domain, "Copied the domain"),
        view.action("Visit Website", "open", format!("https://{domain}")),
    ]
}

fn row(found: &Value, view: &mut View) -> Value {
    let domain = text(found, "domain");
    let free = text(found, "status") == "available";
    let mut ids = actions(domain, view);
    ids.insert(1, view.action("Show Details", "push", json!({"domain": domain, "free": free})));
    ids.push(view.action("Change the TLD List", "settings", Value::Null));
    ids.push(kit::refresh(view));
    let since = if free { String::new() } else { registered(text(found, "registered"), Utc::now(), "%Y-%m") };
    Row {
        id: domain,
        title: domain,
        subtitle: &since,
        icon: kit::icon("CircleFilled", if free { "green" } else { "grey" }),
        accessories: vec![kit::note(if free { "Available" } else { "Registered" })],
        actions: ids,
        ..Default::default()
    }
    .build()
}

fn details(screen: &Value, view: &mut View) -> Page {
    let domain = text(screen, "domain");
    let mut ids = actions(domain, view);
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(domain));
    let mut rows = vec![Meta::Label("Status", if screen["free"] == true { "Available" } else { "Registered" }.into())];
    if screen["free"] == true {
        markdown.push_str("This domain is ready to be registered.");
        return Page::new(domain, kit::detail(&markdown, &rows, ids));
    }
    let info = &screen["info"];
    let whois = &info["whois"];
    let now = Utc::now();
    let known = [
        ("Registered", registered(text(whois, "registered"), now, "%Y-%m-%d")),
        ("Expires", expires(text(whois, "expires"), now)),
        ("Registrar", text(whois, "registrar").to_owned()),
    ];
    if known.iter().all(|(_, value)| value.is_empty()) {
        markdown.push_str("No WHOIS dates are available for this domain.");
    } else {
        for (title, value) in &known {
            if !value.is_empty() {
                markdown.push_str(&format!("**{title}:** {}\n\n", ui::escape_markdown(&ui::clean_line(value, 200))));
            }
        }
    }
    rows.extend(known.map(|(title, value)| Meta::Label(title, value)));
    let mut months: Vec<(&String, f64)> =
        info["traffic"].as_object().into_iter().flatten().filter_map(|(date, n)| Some((date, n.as_f64()?))).collect();
    months.sort_by(|a, b| b.0.cmp(a.0));
    if months.is_empty() {
        markdown.push_str("\n\n## Traffic\n\nNo traffic data is available for this domain.");
    } else {
        markdown.push_str("\n\n## Traffic\n\n| Month | Visits |\n|---|---|\n");
        for (date, number) in months.into_iter().take(6) {
            let month = moment(date).map_or_else(|| ui::clean_line(date, 20), |t| t.format("%b %Y").to_string());
            markdown.push_str(&format!("| {} | {} |\n", ui::escape_markdown(&month), visits(number)));
        }
    }
    for (what, key) in [("WHOIS", "whoisNote"), ("Traffic", "trafficNote")] {
        if let Some(note) = info[key].as_str() {
            markdown.push_str(&format!("\n\n{what}: {}", ui::escape_markdown(note)));
        }
    }
    ids.push(kit::refresh(view));
    Page::new(domain, kit::detail(&markdown, &rows, ids))
}

impl App for Domains {
    const DEBOUNCE: u64 = 300;

    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "query": ui::clean_line(text(payload, "searchText"), 300)})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let key = kit::preference(payload, "apiKey");
        if key.is_empty() {
            let message = "Create an API key on query.domains and add it in the extension settings.";
            return Err(Fault::setup("An API Key Is Needed", message, Some(("Get an API Key", KEYS))));
        }
        if let Some(domain) = screen["domain"].as_str() {
            if screen["free"] != true {
                screen["info"] = inspect(domain, key).await?;
            }
            return Ok(());
        }
        let endings = endings(kit::preference(payload, "tldList"));
        screen["endings"] = json!(endings.len());
        screen["found"] = json!([]);
        screen["hint"] = Value::Null;
        let typed = text(screen, "query").trim();
        if typed.is_empty() {
            return Ok(());
        }
        let query = match query(typed, &endings) {
            Ok(query) => query,
            Err(hint) => {
                screen["hint"] = json!(hint);
                return Ok(());
            }
        };
        let mut url = address("check")?;
        url.query_pairs_mut().append_pair("domain", &query.domains.join(",")).append_pair("format", "json");
        let data = call(url, key, 30).await?;
        let found = data["data"]["domains"].as_array().ok_or("query.domains sent an unexpected answer")?;
        screen["found"] = found.iter().filter(|d| !text(d, "domain").is_empty()).cloned().collect();
        screen["exact"] = json!(query.exact);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["domain"].is_string() {
            return details(screen, view);
        }
        let endings = screen["endings"].as_u64().unwrap_or(0);
        let (mut own, mut free, mut taken) = (vec![], vec![], vec![]);
        for found in kit::array(&screen["found"]) {
            let row = row(found, view);
            if screen["exact"].is_string() && found["domain"] == screen["exact"] {
                own.push(row);
            } else if text(found, "status") == "available" {
                free.push(row);
            } else {
                taken.push(row);
            }
        }
        let mut children: Vec<Value> = [("Your Query", own), ("Available", free), ("Registered", taken)]
            .into_iter()
            .filter(|(_, rows)| !rows.is_empty())
            .map(|(title, rows)| ui::section(title, rows))
            .collect();
        if children.is_empty() {
            let (title, hint) = match (screen["hint"].as_str(), text(screen, "query").is_empty()) {
                (Some(hint), _) => ("Not a Domain Name", hint.to_owned()),
                (None, true) => ("Check Domain Availability", format!("Type a name. {endings} extensions are checked for it.")),
                (None, false) => ("No Results", "The service sent no result for this name.".to_owned()),
            };
            let ids = [kit::refresh(view), view.action("Change the TLD List", "settings", Value::Null)];
            children.push(ui::empty("List.EmptyView", title, &hint, &ids));
        }
        let props = json!({"searchBarPlaceholder": format!("Type a name to check {endings} extensions")});
        Page::new("Query.Domains", kit::search_list(children, props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Domains, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tld_list_is_cleaned() {
        assert_eq!(endings(" .com, io ,,IO, co.uk, рф, a b"), ["com", "io", "co.uk", "xn--p1ai"]);
        assert_eq!(endings(" , ").len(), 12);
    }

    #[test]
    fn a_full_domain_comes_first() {
        let list = endings("com,io");
        let ask = |input: &str| query(input, &list).unwrap();
        assert_eq!(ask("Acme"), Query { exact: None, domains: vec!["acme.com".into(), "acme.io".into()] });
        assert_eq!(ask("https://www.acme.xyz/a").domains, ["acme.xyz", "acme.com", "acme.io"]);
        assert_eq!(ask("acme.io").domains, ["acme.com", "acme.io"]);
        assert_eq!(ask("acme.io").exact.as_deref(), Some("acme.io"));
        assert_eq!(ask("кофе").domains[0], "xn--e1ajmy.com");
        for bad in ["two words", "a_b", "-a", "a..b", &"я".repeat(300)] {
            assert!(query(bad, &list).is_err(), "{bad}");
        }
    }

    #[test]
    fn dates_are_told_relative_to_now() {
        let now = kit::when("2026-03-31T12:00:00Z").unwrap();
        for (raw, expected) in [
            ("2026-03-31T01:00:00Z", "Today"),
            ("2026-03-30", "Yesterday"),
            ("2026-03-11 08:00:00", "20 days ago"),
            ("1999-05-01T00:00:00Z", "1999-05"),
            ("2027-01-01", "2027-01"),
            ("я", ""),
            ("", ""),
        ] {
            assert_eq!(registered(raw, now, "%Y-%m"), expected, "{raw}");
        }
        for (raw, expected) in [
            ("2026-03-30", "Expired"),
            ("2026-03-31T20:00:00Z", "Expires today"),
            ("2026-04-02", "Expires tomorrow"),
            ("2026-05-01", "Expires in 30 days"),
            ("2030-01-02", "2030-01-02"),
            ("", ""),
        ] {
            assert_eq!(expires(raw, now), expected, "{raw}");
        }
    }

    #[test]
    fn visits_are_short() {
        for (number, expected) in [(0.0, "0"), (999.0, "999"), (1000.0, "1K"), (1234.0, "1.23K"), (2.5e6, "2.50M"), (3e9, "3B")] {
            assert_eq!(visits(number), expected);
        }
    }
}
