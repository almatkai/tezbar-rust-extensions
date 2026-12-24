//! Dig: DNS records of a name, asked at the DNS servers of this computer.
mod wire;

use crate::kit::{self, array, tag, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::net::IpAddr;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use url::{Host, Url};

const KINDS: [(&str, u16, &str); 10] = [
    ("A", 1, "IPv4 address"),
    ("AAAA", 28, "IPv6 address"),
    ("CNAME", 5, "Alias"),
    ("MX", 15, "Mail server"),
    ("NS", 2, "Name server"),
    ("TXT", 16, "Text"),
    ("SOA", 6, "Zone authority"),
    ("SRV", 33, "Service"),
    ("CAA", 257, "Certificate authority"),
    ("PTR", 12, "Name of an address"),
];

struct Dig;

#[derive(Debug, PartialEq)]
struct Question {
    name: String,
    kinds: Vec<u16>,
}

fn kind_of(word: &str) -> Option<u16> {
    KINDS.iter().find(|k| k.0.eq_ignore_ascii_case(word)).map(|k| k.1)
}

/// The name that holds the name of an address.
fn reverse(address: IpAddr) -> String {
    match address {
        IpAddr::V4(v4) => {
            let [a, b, c, d] = v4.octets();
            format!("{d}.{c}.{b}.{a}.in-addr.arpa")
        }
        IpAddr::V6(v6) => {
            let nibbles: Vec<String> = v6.octets().iter().rev().flat_map(|b| [b & 15, b >> 4]).map(|n| format!("{n:x}")).collect();
            format!("{}.ip6.arpa", nibbles.join("."))
        }
    }
}

/// `example.com`, `example.com mx` or `mx example.com`. `Ok(None)` while a name is still being typed.
fn question(raw: &str) -> Result<Option<Question>, String> {
    let mut parts = raw.split_whitespace();
    let (Some(first), second) = (parts.next(), parts.next()) else { return Ok(None) };
    let (target, kind) = match second {
        Some(second) if !first.contains('.') && kind_of(first).is_some() => (second, Some(first)),
        other => (first, other),
    };
    if let Ok(address) = target.parse::<IpAddr>() {
        return Ok(Some(Question { name: reverse(address), kinds: vec![12] }));
    }
    let host = target.split_once("://").map_or(target, |(_, rest)| rest);
    let name = match Url::parse(&format!("http://{host}")).ok().as_ref().and_then(Url::host) {
        // Also turns names in other scripts into the form that DNS uses.
        Some(Host::Domain(name)) => name.trim_end_matches('.').to_owned(),
        _ => return Err(format!("\"{}\" is not a host name.", tezbar_port_kit::ui::clean_line(target, 100))),
    };
    if !name.contains('.') {
        return Ok(None);
    }
    let kinds = match kind {
        None => vec![1, 28, 15],
        Some(kind) if kind.eq_ignore_ascii_case("any") => KINDS.iter().map(|k| k.1).filter(|k| *k != 12).collect(),
        Some(kind) => vec![kind_of(kind).ok_or_else(|| {
            let known: Vec<&str> = KINDS.iter().map(|k| k.0).collect();
            format!("This record type is not known. Use {} or ANY.", known.join(", "))
        })?],
    };
    Ok(Some(Question { name, kinds }))
}

/// Without the dot that ends every complete name.
fn readable(kind: u16, value: &str) -> String {
    if matches!(kind, 16 | 257) {
        return value.to_owned();
    }
    value.split(' ').map(|part| if part.len() > 1 { part.trim_end_matches('.') } else { part }).collect::<Vec<_>>().join(" ")
}

/// What goes to the clipboard: for a mail server its name, without the preference.
fn destination(kind: &str, value: &str) -> String {
    match kind {
        "MX" | "SRV" => value.rsplit(' ').next().unwrap_or(value).to_owned(),
        _ => value.to_owned(),
    }
}

/// Asks one server after the other until one answers.
async fn ask(servers: &[std::net::SocketAddr], name: &str, kind: u16) -> Result<wire::Answer, &'static str> {
    let mut problem = "Unavailable";
    for server in servers.iter().take(3) {
        match wire::ask(*server, name, kind).await {
            // "Refused" and "server failure" are worth a second opinion.
            Ok(answer) if matches!(answer.code, 2 | 5) => problem = "Refused",
            Ok(answer) => return Ok(answer),
            Err(reason) => problem = reason,
        }
    }
    Err(problem)
}

async fn look_up(asked: Question) -> Result<(Vec<Value>, bool), Fault> {
    let servers = tokio::task::spawn_blocking(wire::system_servers).await.unwrap_or_default();
    if servers.is_empty() {
        return Err(Fault::titled("No DNS Server", "This computer has no DNS server set. Check your network connection."));
    }
    let jobs = asked.kinds.iter().map(|kind| (servers.clone(), asked.name.clone(), *kind)).collect();
    let answers = kit::fan_out(jobs, 5, |(servers, name, kind)| async move { ask(&servers, &name, kind).await }).await;
    let (mut rows, mut missing, mut problem): (Vec<Value>, bool, _) = (vec![], false, None);
    for answer in answers {
        match answer {
            Ok(answer) => {
                missing |= answer.code == 3;
                for (kind, value) in answer.records {
                    let Some((name, _, about)) = KINDS.iter().find(|k| k.1 == kind) else { continue };
                    let row = json!({"type": name, "about": about, "value": readable(kind, &value)});
                    // An alias is in the answer to every question.
                    if !rows.contains(&row) {
                        rows.push(row);
                    }
                }
            }
            Err(reason) => problem = Some(reason),
        }
    }
    if let Some(reason) = problem.filter(|_| rows.is_empty() && !missing) {
        let message = match reason {
            "Timeout" => "The DNS server took too long to answer. Try again.",
            "Refused" => "The DNS server could not or would not look up this name.",
            "Invalid name" => "This is not a name that DNS can look up.",
            _ => "The DNS server could not be reached. Check your network connection.",
        };
        return Err(Fault::titled("Lookup Failed", message));
    }
    Ok((rows, missing))
}

fn site(name: &str) -> String {
    format!("https://www.nslookup.io/domains/{name}/dns-records/")
}

impl App for Dig {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    fn searches(&self, screen: &Value) -> bool {
        text(screen, "kind").is_empty()
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !text(screen, "kind").is_empty() {
            return Ok(());
        }
        screen["rows"] = json!([]);
        screen["name"] = Value::Null;
        let asked = question(text(screen, "query")).map_err(|message| Fault::titled("Check the Search", message))?;
        if let Some(asked) = asked {
            let name = asked.name.clone();
            let (rows, missing) = look_up(asked).await?;
            screen["rows"] = json!(rows);
            screen["missing"] = json!(missing);
            screen["name"] = json!(name);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let name = text(screen, "name");
        if text(screen, "kind") == "record" {
            let record = &screen["record"];
            let value = text(record, "value");
            let actions = vec![
                kit::copy(view, "Copy Value", value, "Value copied"),
                view.action("Open in Browser", "open", site(name)),
            ];
            let rows = [("Name", name.to_owned()), ("Type", text(record, "type").to_owned()), ("Meaning", text(record, "about").to_owned())];
            let markdown = format!("# {}\n\n{}", tezbar_port_kit::ui::escape_markdown(name), kit::code(value, 70_000));
            return Page::new("Record", kit::detail(&markdown, &rows, actions));
        }
        let rows = array(&screen["rows"]);
        let mut children: Vec<Value> = vec![];
        for (index, record) in rows.iter().enumerate() {
            let (kind, value) = (text(record, "type"), text(record, "value"));
            let actions = vec![
                kit::copy(view, "Copy Destination", &destination(kind, value), "Destination copied"),
                view.action("Open in Browser", "open", site(name)),
                view.action("Show Details", "push", json!({"kind": "record", "name": name, "record": record})),
                kit::refresh(view),
            ];
            let row = Row {
                id: &format!("{kind}-{index}"),
                title: value,
                subtitle: text(record, "about"),
                icon: kit::icon("globe", "blue"),
                accessories: vec![tag(kind, "blue")],
                actions,
                ..Row::default()
            };
            children.push(row.build());
        }
        if children.is_empty() {
            let refresh = [kit::refresh(view)];
            let (title, message) = if name.is_empty() {
                ("Type a Host Name", "For example \"example.com\", \"example.com mx\" or an IP address.".to_owned())
            } else if screen["missing"] == true {
                ("Name Not Found", format!("There is no {name}."))
            } else {
                ("No Records", format!("{name} has no record of this type."))
            };
            children.push(tezbar_port_kit::ui::empty("List.EmptyView", title, &message, if name.is_empty() { &[] } else { &refresh }));
        } else {
            children = vec![kit::section(name, children.len(), children)];
        }
        Page::new("Query Hostname", kit::found(screen).list("Host name and record type, for example: example.com mx", children, json!({})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Dig, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(raw: &str) -> (String, Vec<u16>) {
        let question = question(raw).unwrap().unwrap();
        (question.name, question.kinds)
    }

    #[test]
    fn a_search_is_a_name_and_a_type_in_any_order() {
        assert_eq!(asked("example.com"), ("example.com".into(), vec![1, 28, 15]));
        assert_eq!(asked(" Example.com  mx "), ("example.com".into(), vec![15]));
        assert_eq!(asked("txt _dmarc.example.com."), ("_dmarc.example.com".into(), vec![16]));
        assert_eq!(asked("https://example.com:8080/a?b ns"), ("example.com".into(), vec![2]));
        assert_eq!(asked("пример.рф a"), ("xn--e1afmkfd.xn--p1ai".into(), vec![1]));
        assert_eq!(asked("example.com any").1.len(), 9);
    }

    #[test]
    fn half_typed_names_wait_and_nonsense_is_refused() {
        for early in ["", "  ", "mx", "example", "example."] {
            assert_eq!(question(early), Ok(None), "{early}");
        }
        for bad in ["example.com zz", "exa<mple.com", "1.2", "https://", "😀 .com"] {
            assert!(!matches!(question(bad), Ok(Some(_))), "{bad}");
        }
    }

    #[test]
    fn addresses_are_looked_up_backwards() {
        assert_eq!(asked("192.0.2.7"), ("7.2.0.192.in-addr.arpa".into(), vec![12]));
        let (name, _) = asked("2001:db8::1");
        assert!(name.starts_with("1.0.0.0.") && name.ends_with("8.b.d.0.1.0.0.2.ip6.arpa"), "{name}");
    }

    #[test]
    fn values_lose_the_final_dot() {
        assert_eq!(readable(15, "10 mx.example.com."), "10 mx.example.com");
        assert_eq!(readable(16, "Ends with a dot."), "Ends with a dot.");
        assert_eq!(destination("MX", "10 mx.example.com"), "mx.example.com");
        assert_eq!(readable(33, "1 2 80 ."), "1 2 80 .");
    }
}
