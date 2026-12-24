//! DNS Lookup: one name asked at several public resolvers, or from probes around the world.
//!
//! Fast Check uses DNS over HTTPS and, when that is blocked, classic DNS. Global Check uses the
//! Globalping network.
mod wire;

use crate::kit::{self, text, After, App, Fault, Meta, Page, Row, View};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashSet},
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const KINDS: [(&str, u16); 8] =
    [("A", 1), ("AAAA", 28), ("CNAME", 5), ("MX", 15), ("NS", 2), ("TXT", 16), ("SOA", 6), ("SRV", 33)];
const GLOBALPING: &str = "https://api.globalping.io/v1/measurements";
const COUNTRIES: [&str; 8] = ["US", "GB", "FR", "DE", "JP", "IN", "BR", "AU"];

struct Provider {
    name: &'static str,
    ip: &'static str,
    url: &'static str,
}

const PROVIDERS: [Provider; 4] = [
    Provider { name: "Google", ip: "8.8.8.8", url: "https://dns.google/resolve" },
    Provider { name: "Cloudflare", ip: "1.1.1.1", url: "https://cloudflare-dns.com/dns-query" },
    Provider { name: "DNS.SB", ip: "185.222.222.222", url: "https://doh.dns.sb/dns-query" },
    Provider { name: "Alibaba", ip: "223.5.5.5", url: "https://dns.alidns.com/resolve" },
];

/// Providers whose HTTPS address did not answer: Auto goes straight to classic DNS for them.
static BLOCKED: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);

struct Lookup {
    /// `success`, `warning` for a name that does not exist, or `error`.
    status: &'static str,
    records: Vec<String>,
    /// Shown when there are no records.
    message: String,
    via: &'static str,
}

fn code_of(kind: &str) -> u16 {
    KINDS.iter().find(|(name, _)| *name == kind).map_or(1, |(_, code)| *code)
}

fn code_name(code: u64) -> String {
    match code {
        1 => "FORMERR".into(),
        2 => "SERVFAIL".into(),
        3 => "NXDOMAIN".into(),
        4 => "NOTIMP".into(),
        5 => "REFUSED".into(),
        other => format!("RCODE {other}"),
    }
}

/// `"a\"b" "c"` in the notation of zone files is the text `a"bc`. Text without quotes stays.
fn unquote(data: &str) -> String {
    if !data.trim_start().starts_with('"') {
        return data.to_owned();
    }
    let (mut out, mut inside, mut rest) = (vec![], false, data.as_bytes());
    while let Some((byte, after)) = rest.split_first() {
        rest = after;
        match byte {
            b'"' => inside = !inside,
            b'\\' if inside => {
                // `\DDD` is one byte in decimal, and `\X` is X itself.
                let digits = rest.get(..3).filter(|d| d.iter().all(u8::is_ascii_digit));
                let decimal = digits.and_then(|d| std::str::from_utf8(d).ok()?.parse::<u8>().ok());
                let taken = if decimal.is_some() { 3 } else { rest.len().min(1) };
                out.extend(decimal.or(rest.first().copied()));
                rest = &rest[taken..];
            }
            _ if inside => out.push(*byte),
            _ => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One format for every source: no trailing dots, and only the useful numbers of an SOA record.
fn readable(kind: &str, data: &str) -> String {
    if kind == "TXT" {
        return data.to_owned();
    }
    let dotless = |part: &str| if part == "." { ".".to_owned() } else { part.trim_end_matches('.').to_owned() };
    let parts: Vec<String> = data.split_whitespace().map(dotless).collect();
    match (kind, parts.as_slice()) {
        ("SOA", [_, _, serial, _, _, _, ttl, ..]) => format!("Serial: {serial} | TTL: {ttl}"),
        _ => parts.join(" "),
    }
}

/// Numbers inside the values are compared as numbers, so `9.0.0.1` comes before `10.0.0.1`.
fn sorted(mut records: Vec<String>) -> Vec<String> {
    let key = |record: &String| -> Vec<(u64, String)> {
        let mut parts = vec![];
        let mut rest = record.to_lowercase();
        while !rest.is_empty() {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count().min(18);
            let number = rest[..digits].parse().unwrap_or(u64::MAX);
            let tail = rest.split_off(digits);
            let words = tail.find(|c: char| c.is_ascii_digit()).unwrap_or(tail.len());
            let (word, next) = tail.split_at(words);
            parts.push((number, word.to_owned()));
            rest = next.to_owned();
        }
        parts
    };
    records.sort_by_cached_key(key);
    records
}

/// Picks the asked type. A name without its own SOA record gets the one of its zone.
fn pick(kind: &str, records: Vec<(u16, String)>, authority: Vec<(u16, String)>) -> Vec<String> {
    let code = code_of(kind);
    let of_kind = |list: Vec<(u16, String)>| -> Vec<String> {
        list.into_iter().filter(|(k, _)| *k == code).map(|(_, data)| readable(kind, &data)).collect()
    };
    let found = of_kind(records);
    if found.is_empty() && kind == "SOA" { of_kind(authority) } else { found }
}

fn outcome(code: u64, records: Vec<String>, via: &'static str) -> Lookup {
    let (status, message) = match code {
        0 => ("success", "No records found".to_owned()),
        3 => ("warning", "Not found (NXDOMAIN)".to_owned()),
        other => ("error", code_name(other)),
    };
    let records = if code == 0 { sorted(records) } else { vec![] };
    Lookup { status, records, message, via }
}

fn failure(message: &str, via: &'static str) -> Lookup {
    Lookup { status: "error", records: vec![], message: message.to_owned(), via }
}

async fn over_https(provider: &Provider, name: &str, kind: &str) -> Result<Lookup, String> {
    let url = Url::parse_with_params(provider.url, [("name", name), ("type", kind)]).map_err(|_| "Unavailable")?;
    let request = web::Request::get(url).header("Accept", "application/dns-json").timeout(4);
    let data = request.json().await?;
    let code = data["Status"].as_u64().ok_or("Unavailable")?;
    let list = |key: &str| -> Vec<(u16, String)> {
        let record = |r: &Value| {
            let data = text(r, "data");
            let kind = u16::try_from(r["type"].as_u64()?).ok()?;
            Some((kind, if kind == 16 { unquote(data) } else { data.to_owned() }))
        };
        kit::array(&data[key]).iter().filter_map(record).collect()
    };
    Ok(outcome(code, pick(kind, list("Answer"), list("Authority")), "DoH"))
}

#[cfg(not(feature = "fixture-network"))]
fn at(ip: IpAddr) -> Option<SocketAddr> {
    Some((ip, 53).into())
}

/// Tests only: every classic question goes to one local server, or nowhere.
#[cfg(feature = "fixture-network")]
fn at(_: IpAddr) -> Option<SocketAddr> {
    std::env::var("TEZBAR_PORT_FIXTURE_DNS").ok()?.parse().ok().filter(|a: &SocketAddr| a.ip().is_loopback())
}

async fn over_udp(servers: &[IpAddr], name: &str, kind: &str) -> Lookup {
    let mut problem = "Unavailable";
    // Two servers are enough to tell a dead server from a dead connection.
    for server in servers.iter().take(2).filter_map(|ip| at(*ip)) {
        match wire::ask(server, name, code_of(kind)).await {
            Ok(answer) => {
                return outcome(answer.code.into(), pick(kind, answer.records, answer.authority), "UDP");
            }
            Err(reason) => problem = reason,
        }
    }
    failure(problem, "UDP")
}

async fn ask_provider(provider: &'static Provider, transport: &str, name: &str, kind: &str) -> Lookup {
    let blocked = || BLOCKED.lock().unwrap_or_else(|e| e.into_inner());
    let known = blocked().as_ref().is_some_and(|b| b.contains(provider.name));
    if transport != "udp" && !(transport == "auto" && known) {
        match over_https(provider, name, kind).await {
            Ok(lookup) => return lookup,
            Err(reason) if transport == "doh" => {
                return failure(if reason.contains("too long") { "Timeout" } else { "Unavailable" }, "DoH");
            }
            Err(_) => {
                blocked().get_or_insert_default().insert(provider.name);
            }
        }
    }
    let servers: Vec<IpAddr> = provider.ip.parse().into_iter().collect();
    over_udp(&servers, name, kind).await
}

fn item(id: &str, name: &str, info: Value, lookup: &Lookup) -> Value {
    json!({
        "id": id, "name": name, "info": info, "records": lookup.records, "message": lookup.message,
        "status": lookup.status, "via": lookup.via,
    })
}

async fn fast(transport: &str, name: &str, kind: &str) -> Vec<Value> {
    let transport = if matches!(transport, "doh" | "udp") { transport } else { "auto" };
    kit::together((0..=PROVIDERS.len()).collect(), |index| {
        let (transport, name, kind) = (transport.to_owned(), name.to_owned(), kind.to_owned());
        async move {
            match PROVIDERS.get(index) {
                Some(provider) => {
                    let lookup = ask_provider(provider, &transport, &name, &kind).await;
                    item(provider.name, provider.name, json!([["Server", provider.ip]]), &lookup)
                }
                None => {
                    let servers = tokio::task::spawn_blocking(wire::system_servers).await.unwrap_or_default();
                    let shown = servers.iter().map(IpAddr::to_string).collect::<Vec<_>>().join(", ");
                    let shown = if shown.is_empty() { "None found".into() } else { shown };
                    item("system", "System DNS", json!([["Servers", shown]]), &over_udp(&servers, &name, &kind).await)
                }
            }
        }
    })
    .await
}

fn flag(country: &str) -> String {
    let letter = |c: char| c.is_ascii_uppercase().then(|| char::from_u32(0x1F1E6 + c as u32 - 'A' as u32)).flatten();
    country.chars().map(letter).collect::<Option<String>>().filter(|f| !f.is_empty()).unwrap_or_else(|| "🌍".into())
}

fn probe(index: usize, row: &Value, kind: &str) -> Value {
    let (probe, result) = (&row["probe"], &row["result"]);
    let line = |value: &Value, key: &str| ui::clean_line(text(value, key), 200);
    let (city, country) = (line(probe, "city"), line(probe, "country"));
    let mut info = vec![
        json!(["Location", format!("{city}, {country}")]),
        json!(["Network", format!("{} (AS{})", line(probe, "network"), probe["asn"].as_u64().unwrap_or(0))]),
    ];
    let lookup = if text(result, "status") == "finished" {
        info.push(json!(["Resolver", line(result, "resolver")]));
        let answer = |a: &Value| {
            let value = text(a, "value");
            let value = if kind == "TXT" { unquote(value) } else { value.to_owned() };
            (text(a, "type") == kind).then(|| readable(kind, &value))
        };
        let records = kit::array(&result["answers"]).iter().filter_map(answer).collect();
        match text(result, "statusCodeName") {
            "NOERROR" => outcome(0, records, ""),
            "NXDOMAIN" => outcome(3, vec![], ""),
            other => failure(if other.is_empty() { "Probe error" } else { other }, ""),
        }
    } else {
        failure(
            match text(result, "status") {
                "offline" => "Probe offline",
                "in-progress" => "No answer in time",
                _ => "Probe error",
            },
            "",
        )
    };
    item(&format!("global-{index}"), &format!("{} {city}", flag(&country)), json!(info), &lookup)
}

async fn global(token: &str, name: &str, kind: &str) -> Result<Vec<Value>, Fault> {
    let failed = |message: String| Fault::titled("Global Check Failed", message);
    let authorized = |request: web::Request| if token.is_empty() { request } else { request.bearer(token) };
    let locations: Vec<Value> = COUNTRIES.iter().map(|country| json!({"country": country})).collect();
    let order = json!({
        "type": "dns", "target": name, "limit": COUNTRIES.len(), "locations": locations,
        "measurementOptions": {"query": {"type": kind}},
    });
    let reply = authorized(web::Request::post(GLOBALPING, order)).send().await.map_err(failed)?;
    let created = reply.json().unwrap_or_default();
    match reply.status {
        200..=299 => {}
        401 | 403 => {
            return Err(Fault::setup("Invalid API Key", "Globalping did not accept the API key. Check it in the settings.", None));
        }
        429 if token.is_empty() => {
            let message = "Try again later, or add a free Globalping API key in the settings for higher limits.";
            return Err(Fault::setup("Globalping Limit Reached", message, Some(("Get an API Key", "https://dash.globalping.io/"))));
        }
        429 => {
            let link = Some(("Get More Credits".into(), "https://globalping.io/credits".into()));
            return Err(Fault { link, ..Fault::titled("Globalping Limit Reached", "Try again later or get more credits.") });
        }
        status => {
            let said = ui::clean_line(text(&created["error"], "message"), 300);
            return Err(failed(if said.is_empty() { format!("Globalping answered with HTTP {status}.") } else { said }));
        }
    }
    let id = text(&created, "id");
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(failed("Globalping sent an unexpected answer.".into()));
    }
    // Globalping asks clients to wait half a second between two looks at a measurement.
    let pause = Duration::from_millis(if cfg!(feature = "fixture-network") { 20 } else { 500 });
    let started = Instant::now();
    let measured = loop {
        let data = authorized(web::Request::get(format!("{GLOBALPING}/{id}"))).json().await.map_err(failed)?;
        if text(&data, "status") != "in-progress" || started.elapsed() > Duration::from_secs(20) {
            break data;
        }
        tokio::time::sleep(pause).await;
    };
    let rows: Vec<Value> =
        kit::array(&measured["results"]).iter().take(100).enumerate().map(|(i, row)| probe(i, row, kind)).collect();
    if rows.is_empty() {
        return Err(failed("No probes are available right now.".into()));
    }
    Ok(rows)
}

/// Whether all answers are the same. A resolver that failed is not a different answer.
fn agreement(items: &[Value], kind: &str) -> Option<String> {
    let answered: Vec<&Value> = items.iter().filter(|i| text(i, "status") != "error").collect();
    let key = |item: &&Value| {
        let records = kit::array(&item["records"]).iter().filter_map(Value::as_str);
        let records: BTreeSet<String> = records.map(|r| if kind == "TXT" { r.to_owned() } else { r.to_lowercase() }).collect();
        (text(item, "status").to_owned(), records)
    };
    let answers: BTreeSet<_> = answered.iter().map(key).collect();
    match answers.len() {
        0 => None,
        1 if answered.len() == items.len() => Some("All identical".into()),
        1 => Some(format!("{}/{} identical", answered.len(), items.len())),
        _ => Some("Answers differ".into()),
    }
}

/// Text that is shown exactly as it is, also when it holds backticks.
fn inline_code(value: &str) -> String {
    let value = ui::clean_line(value, 4000);
    let longest = value.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let gap = if value.starts_with('`') || value.ends_with('`') { " " } else { "" };
    format!("{fence}{gap}{value}{gap}{fence}")
}

fn result_row(item: &Value, screen: &Value, view: &mut View) -> Value {
    let kind = text(screen, "kind");
    let records: Vec<&str> = kit::array(&item["records"]).iter().filter_map(Value::as_str).collect();
    let (status, message, via) = (text(item, "status"), text(item, "message"), text(item, "via"));
    let detailed = screen["detail"] == true;
    let mut actions = vec![];
    if !records.is_empty() {
        let title = if records.len() > 1 { "Copy All Records" } else { "Copy Record" };
        actions.push(kit::copy(view, title, &records.join("\n"), "Copied"));
    }
    actions.push(view.action(if detailed { "Hide Details" } else { "Show Details" }, "detail", !detailed));
    if records.len() > 1 {
        for record in records.iter().take(20) {
            actions.push(kit::copy(view, &format!("Copy {}", ui::clean_line(record, 60)), record, "Copied the record"));
        }
    }
    actions.push(if text(screen, "mode") == "fast" {
        view.action("Run Global Check", "global", Value::Null)
    } else {
        view.action("Return to Fast Check", "fast", Value::Null)
    });
    actions.push(kit::refresh(view));
    let (icon, tint) = match status {
        "success" => ("CheckCircle", "green"),
        "warning" => ("MinusCircle", "orange"),
        _ => ("XMarkCircle", "red"),
    };
    let mut accessories = vec![];
    if !detailed {
        if records.len() > 1 {
            accessories.push(kit::note(format!("+{}", records.len() - 1)));
        }
        accessories.push(kit::note(via));
    }
    let mut row = Row {
        id: text(item, "id"),
        title: text(item, "name"),
        subtitle: if detailed { "" } else { records.first().copied().unwrap_or(message) },
        icon: kit::icon(icon, tint),
        accessories,
        actions,
        ..Default::default()
    }
    .build();
    if detailed {
        let plural = if records.len() == 1 { "" } else { "s" };
        let markdown = if records.is_empty() {
            format!("### {}", ui::escape_markdown(message))
        } else {
            let lines: Vec<String> = records.iter().take(200).map(|r| format!("- {}", inline_code(r))).collect();
            format!("### {} {kind} record{plural}\n\n{}", records.len(), lines.join("\n"))
        };
        let mut rows: Vec<Meta> = kit::array(&item["info"])
            .iter()
            .filter_map(|pair| {
                let title = ["Server", "Servers", "Location", "Network", "Resolver"].into_iter().find(|t| pair[0] == *t)?;
                Some(Meta::Label(title, pair[1].as_str()?.to_owned()))
            })
            .collect();
        let transport = match via {
            "DoH" => "DNS over HTTPS (encrypted)",
            "UDP" => "Classic DNS, port 53 (not encrypted)",
            _ => "",
        };
        rows.push(Meta::Label("Transport", transport.into()));
        rows.push(Meta::Label("Status", if records.is_empty() { message.into() } else { "Resolved".into() }));
        kit::aside(&mut row, &markdown, &rows);
    }
    row
}

struct Dns;

impl App for Dns {
    fn home(&self, payload: &Value) -> Value {
        let argument = text(&payload["argumentValues"], "domain").trim();
        let query = if argument.is_empty() { text(payload, "searchText") } else { argument };
        let query = ui::clean_line(query, 300);
        json!({"server": true, "query": query, "kind": "A", "mode": if argument.is_empty() { "" } else { "fast" }})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let why = text(screen, "why").to_owned();
        if why == "open" {
            screen["detail"] = json!(kit::kept(ctx, "detail").await == true);
        }
        let (mode, kind) = (text(screen, "mode").to_owned(), text(screen, "kind").to_owned());
        // Typing does not send a question for every letter; the first row starts the check.
        let Some(name) = asked(screen).filter(|_| why != "search" && !mode.is_empty()) else { return Ok(()) };
        let items = if mode == "global" {
            global(kit::preference(payload, "globalpingToken"), &name, &kind).await?
        } else {
            fast(kit::preference(payload, "fastCheckTransport"), &name, &kind).await
        };
        screen["items"] = items.into();
        screen["domain"] = json!(name);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        let name = asked(screen);
        let items = kit::array(&screen["items"]);
        let current = !items.is_empty() && name.as_deref() == screen["domain"].as_str();
        let children = match &name {
            Some(_) if current => {
                let mode = if text(screen, "mode") == "global" { "Global Check" } else { "Fast Check" };
                let mut title = format!("{mode}: {kind} records of {}", text(screen, "domain"));
                if let Some(agreement) = agreement(items, kind) {
                    title.push_str(&format!(" ({agreement})"));
                }
                ui::section(&title, items.iter().map(|item| result_row(item, screen, view)).collect())
            }
            Some(name) => Row {
                id: "ask",
                title: &format!("Look Up {name}"),
                subtitle: &format!("{kind} records"),
                icon: kit::icon("MagnifyingGlass", "blue"),
                actions: vec![
                    view.action("Run Fast Check", "fast", Value::Null),
                    view.action("Run Global Check", "global", Value::Null),
                ],
                ..Default::default()
            }
            .build(),
            None => ui::empty("List.EmptyView", "DNS Lookup", "Type a domain name, such as example.com.", &[]),
        };
        let kinds = KINDS.map(|(name, _)| (name, name));
        let dropdown = kit::choice(view, "Record Type", "kind", kind, false, &kinds);
        let props = json!({
            "searchBarPlaceholder": "Enter a domain, such as example.com",
            "searchBarAccessory": dropdown,
            "isShowingDetail": current && screen["detail"] == true,
        });
        Page::new("DNS Lookup", kit::search_list(vec![children], props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "fast" | "global" => {
                screen["mode"] = json!(verb);
                Ok(After::Reload)
            }
            "detail" => {
                screen["detail"] = data.clone();
                kit::keep(ctx, "detail", data).await?;
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// The name in the search field, once it is complete enough to ask for.
fn asked(screen: &Value) -> Option<String> {
    kit::hostname(text(screen, "query")).filter(|name| name.contains('.'))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Dns, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_text_is_decoded() {
        for (data, expected) in [
            (r#""v=spf1 -all""#, "v=spf1 -all"),
            (r#""ab" "cd""#, "abcd"),
            (r#""a\"b\\c""#, r#"a"b\c"#),
            (r#""\208\180""#, "д"),
            (r#""\999x""#, "999x"),
            ("plain text", "plain text"),
            (r#""open"#, "open"),
            (r#""end\"#, "end"),
            ("", ""),
        ] {
            assert_eq!(unquote(data), expected, "{data}");
        }
    }

    #[test]
    fn records_have_one_format() {
        assert_eq!(readable("MX", "10 mail.example.com."), "10 mail.example.com");
        assert_eq!(readable("MX", "0 ."), "0 .");
        assert_eq!(readable("SOA", "ns. me. 7 1 2 3 300"), "Serial: 7 | TTL: 300");
        assert_eq!(readable("SOA", "broken"), "broken");
        assert_eq!(readable("TXT", "ends with a dot."), "ends with a dot.");
        let records = ["10.0.0.1", "9.0.0.1", "b", "a10", "a9", ""].map(String::from).to_vec();
        assert_eq!(sorted(records), ["", "9.0.0.1", "10.0.0.1", "a9", "a10", "b"]);
        assert_eq!(sorted(vec!["9".repeat(60), "д1".into()]).len(), 2);
    }

    #[test]
    fn a_zone_answers_for_a_name_without_soa() {
        let zone = vec![(6, "ns. me. 7 1 2 3 300".to_owned()), (46, "x".to_owned())];
        assert_eq!(pick("SOA", vec![], zone.clone()), ["Serial: 7 | TTL: 300"]);
        assert!(pick("A", vec![(5, "x.".into())], zone).is_empty());
    }

    #[test]
    fn agreement_ignores_failures_and_order() {
        let row = |status: &str, records: &[&str]| json!({"status": status, "records": records});
        let same = [row("success", &["A", "b"]), row("success", &["B", "a"])];
        assert_eq!(agreement(&same, "NS").as_deref(), Some("All identical"));
        assert_eq!(agreement(&same, "TXT").as_deref(), Some("Answers differ"));
        let failed = [row("success", &["a"]), row("error", &[])];
        assert_eq!(agreement(&failed, "A").as_deref(), Some("1/2 identical"));
        assert_eq!(agreement(&[row("success", &[]), row("warning", &[])], "A").as_deref(), Some("Answers differ"));
        assert_eq!(agreement(&[row("error", &[])], "A"), None);
    }

    #[test]
    fn values_cannot_leave_their_code_span() {
        assert_eq!(inline_code("a``b"), "```a``b```");
        assert_eq!(inline_code("`"), "`` ` ``");
        assert_eq!(flag("FR"), "🇫🇷");
        assert_eq!(flag("Фр"), "🌍");
        assert_eq!(flag(""), "🌍");
    }
}
