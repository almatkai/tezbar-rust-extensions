//! PDSls: people, identities, the PLC log and lexicon schemas of the AT Protocol.
//!
//! DNS records are read over HTTPS, so nothing here depends on the system resolver.
mod lexicon;
mod log;

use crate::kit::{self, array, aside, copy, icon, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://pdsls.dev/at://";

/// Letters, digits and hyphens between dots; the last part must not start with a digit.
fn is_domain(name: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    name.len() <= 253
        && parts.len() >= 2
        && parts.iter().all(|p| {
            (1..=63).contains(&p.len())
                && !p.starts_with('-')
                && !p.ends_with('-')
                && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        && parts.last().is_some_and(|p| p.starts_with(|c: char| c.is_ascii_alphabetic()))
}

fn is_did(did: &str) -> bool {
    if let Some(id) = did.strip_prefix("did:plc:") {
        return id.len() == 24 && id.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'));
    }
    did.strip_prefix("did:web:").is_some_and(is_domain)
}

/// The text of a TXT record, which some resolvers answer in quoted pieces.
fn unquote(raw: &str) -> String {
    if !raw.starts_with('"') {
        return raw.to_owned();
    }
    raw.split('"').enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, piece)| piece).collect()
}

async fn did_from_dns(name: &str) -> Result<String, String> {
    let url = format!("https://cloudflare-dns.com/dns-query?name={}&type=TXT", enc(name));
    let body = kit::read(|| web::Request::get(&url).header("Accept", "application/dns-json").timeout(8)).await?.success()?.json()?;
    let mut found: Vec<String> = array(&body["Answer"])
        .iter()
        .filter(|a| a["type"] == 16)
        .filter_map(|a| unquote(text(a, "data")).trim().strip_prefix("did=").map(str::to_owned))
        .collect();
    found.dedup();
    match found.as_slice() {
        [] => Err("No DID in the DNS record".into()),
        [did] if is_did(did) => Ok(did.clone()),
        [_] => Err("The DNS record holds an invalid DID".into()),
        _ => Err("The DNS record names several DIDs".into()),
    }
}

async fn did_from_web(handle: &str) -> Result<String, String> {
    let reply = web::Request::get(format!("https://{handle}/.well-known/atproto-did")).limit(64 * 1024).timeout(8).send().await?;
    if !reply.ok() {
        return Err(format!("No answer with a DID (HTTP {})", reply.status));
    }
    let did = reply.text().trim().to_owned();
    if is_did(&did) { Ok(did) } else { Err("The answer is not a DID".into()) }
}

async fn document(did: &str) -> Result<Value, Fault> {
    let url = match did.strip_prefix("did:web:") {
        Some(host) => format!("https://{host}/.well-known/did.json"),
        None => format!("https://plc.directory/{did}"),
    };
    let reply = kit::read(|| web::Request::get(&url)).await?;
    match reply.status {
        404 => Err(Fault::titled("Identity Not Found", format!("Nobody has registered {did}."))),
        410 => Err(Fault::titled("Identity Deleted", format!("{did} was deleted by its owner."))),
        _ => Ok(reply.success()?.json()?),
    }
}

/// A handle or DID as typed, with or without the @.
fn subject(query: &str) -> String {
    let query = query.trim();
    let query = query.strip_prefix("at://").unwrap_or(query);
    let query = query.strip_prefix('@').unwrap_or(query);
    if query.starts_with("did:") { query.to_owned() } else { query.to_lowercase() }
}

async fn to_did(subject: &str) -> Result<String, Fault> {
    if is_did(subject) {
        return Ok(subject.into());
    }
    if let Ok(did) = did_from_dns(&format!("_atproto.{subject}")).await {
        return Ok(did);
    }
    did_from_web(subject).await.map_err(|_| Fault::titled("Handle Not Found", format!("No DID is linked to {subject}.")))
}

struct Pdsls {
    command: String,
}

impl Pdsls {
    async fn users(query: &str) -> Result<Value, Fault> {
        let url = format!("https://public.api.bsky.app/xrpc/app.bsky.actor.searchActorsTypeahead?q={}&limit=10", enc(query));
        let reply = kit::read(|| web::Request::get(&url)).await?;
        if !reply.ok() {
            let said = reply.json().map(|b| show(&b["message"])).unwrap_or_default();
            if reply.status == 400 && !said.is_empty() {
                return Err(said.into());
            }
        }
        let mut body = reply.success()?.json()?;
        if !body["actors"].is_array() {
            return Err("Bluesky sent an answer without profiles".into());
        }
        Ok(body["actors"].take())
    }

    async fn identity(subject: &str) -> Result<Value, Fault> {
        if is_did(subject) {
            return Ok(json!({"did": subject, "document": document(subject).await?}));
        }
        let (dns_name, handle) = (format!("_atproto.{subject}"), subject.to_owned());
        let (dns, http) = tokio::join!(did_from_dns(&dns_name), did_from_web(&handle));
        let side = |result: Result<String, String>| match result {
            Ok(did) => json!({"did": did}),
            Err(error) => json!({"error": error}),
        };
        Ok(json!({"handle": handle, "dns": side(dns), "http": side(http)}))
    }

    fn draw_users(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children: Vec<Value> = array(&screen["data"])
            .iter()
            .take(kit::ROWS)
            .map(|actor| {
                let (did, handle) = (text(actor, "did"), text(actor, "handle"));
                let name = show(&actor["displayName"]);
                let at = format!("@{handle}");
                let actions = vec![
                    view.action("Open in PDSls", "open", format!("{SITE}{did}")),
                    view.action("Show Identity", "push", json!({"name": "identity", "server": true, "query": did})),
                    copy(view, "Copy DID", did, "DID copied"),
                    copy(view, "Copy Handle", handle, "Handle copied"),
                    again.clone(),
                ];
                let mut row = Row { id: did, title: if name.is_empty() { &at } else { &name }, actions, icon: icon("person", "blue"), ..Row::default() };
                if !name.is_empty() {
                    row.subtitle = &at;
                }
                if let Some(picture) = web::safe_link(text(actor, "avatar")).filter(|u| u.starts_with("https://")) {
                    row.icon = json!(picture);
                }
                row.build()
            })
            .collect();
        if children.is_empty() {
            let (title, about) = if text(screen, "query").is_empty() {
                ("Search for a Profile", "Type a name or handle.")
            } else {
                ("No Profiles Found", "Try another name or handle.")
            };
            children.push(ui::empty("List.EmptyView", title, about, &[again]));
        }
        Page::new("Search Users", search_list(children, false, "Name or handle"))
    }

    fn draw_identity(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let data = &screen["data"];
        if !data.is_object() {
            return hint(screen, &again, "Resolve Identity");
        }
        let look = |view: &mut View, title: &str, query: &str| view.action(title, "push", json!({"name": "identity", "server": true, "query": query}));
        let mut actions = vec![];
        let mut rows: Vec<(String, String)> = vec![];
        let (title, subtitle, mark);
        if data["document"].is_object() {
            let (did, doc) = (text(data, "did"), &data["document"]);
            let handle = array(&doc["alsoKnownAs"]).iter().filter_map(Value::as_str).find_map(|a| a.strip_prefix("at://"));
            actions.push(view.action("Open in PDSls", "open", format!("{SITE}{did}#identity")));
            if let Some(handle) = handle.filter(|h| is_domain(h)) {
                actions.push(look(view, "Check the Handle", handle));
            }
            if did.starts_with("did:plc:") {
                actions.push(view.action("Show Operation Log", "push", json!({"name": "log", "server": true, "query": did})));
            }
            actions.push(copy(view, "Copy DID", did, "DID copied"));
            actions.push(copy(view, "Copy DID Document", &serde_json::to_string_pretty(doc).unwrap_or_default(), "DID document copied"));
            rows.push(("DID".into(), did.into()));
            rows.extend(array(&doc["alsoKnownAs"]).iter().map(|a| ("Also Known As".into(), show(a))));
            for service in array(&doc["service"]) {
                let kind = service["type"].as_str().or(service["type"][0].as_str()).unwrap_or("Service");
                let end = &service["serviceEndpoint"];
                rows.push((kind.into(), if end.is_string() { show(end) } else { end.to_string() }));
            }
            for method in array(&doc["verificationMethod"]) {
                let id = text(method, "id");
                rows.push((format!("Key {}", id.strip_prefix(did).unwrap_or(id)), show(&method["publicKeyMultibase"])));
            }
            title = handle.map_or_else(|| did.to_owned(), |h| format!("@{h}"));
            subtitle = if handle.is_some() { did.to_owned() } else { String::new() };
            mark = vec![];
        } else {
            let (dns, http) = (data["dns"]["did"].as_str(), data["http"]["did"].as_str());
            if let Some(did) = dns.or(http) {
                actions.push(view.action("Open in PDSls", "open", format!("{SITE}{did}")));
                actions.push(look(view, "Show DID Document", did));
            }
            if let Some(did) = dns {
                actions.push(copy(view, "Copy DID From DNS", did, "DID copied"));
            }
            if let Some(did) = http {
                actions.push(copy(view, "Copy DID From Website", did, "DID copied"));
            }
            let side = |key: &str| data[key]["did"].as_str().or(data[key]["error"].as_str()).unwrap_or_default().to_owned();
            rows.push(("DNS Record".into(), side("dns")));
            rows.push(("Website".into(), side("http")));
            let verdict = match (dns, http) {
                (Some(a), Some(b)) if a == b => ("Valid", "green", "DNS and website agree"),
                (Some(_), Some(_)) => ("Conflict", "orange", "DNS and website name different DIDs"),
                (None, None) => ("Not Found", "red", "Neither DNS nor the website names a DID"),
                _ => ("Valid", "green", "One source is enough"),
            };
            rows.push(("Result".into(), verdict.2.into()));
            title = format!("@{}", text(data, "handle"));
            subtitle = String::new();
            mark = vec![tag(verdict.0, verdict.1)];
        }
        actions.push(again);
        let mut item = Row { id: "identity", title: &title, subtitle: &subtitle, accessories: mark, actions, ..Row::default() }.build();
        let rows: Vec<(&str, String)> = rows.iter().take(200).map(|(k, v)| (k.as_str(), v.clone())).collect();
        aside(&mut item, "", &rows);
        Page::new("Resolve Identity", search_list(vec![item], true, "DID or handle"))
    }

    fn draw_log(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let data = &screen["data"];
        if !data.is_object() {
            return hint(screen, &again, "PLC Operation Log");
        }
        let did = text(data, "did");
        let mut children = vec![];
        for entry in log::history(array(&data["log"])).iter().take(300) {
            let day = stamp(&entry.at);
            let names: Vec<&str> = entry.changes.iter().map(|c| c.what).collect();
            let (title, id) = (names.join(", "), text(entry.source, "cid"));
            let actions = vec![
                view.action("Open in PDSls", "open", format!("{SITE}{did}#logs")),
                copy(view, "Copy Operation", &serde_json::to_string_pretty(entry.source).unwrap_or_default(), "Operation copied"),
                copy(view, "Copy CID", id, "CID copied"),
                again.clone(),
            ];
            let nullified = entry.source["nullified"] == true;
            let mut item = Row {
                id,
                title: &title,
                icon: icon(entry.changes.first().map_or("circle", |c| c.icon), if nullified { "gray" } else { "blue" }),
                accessories: vec![tag(if nullified { "Nullified" } else { "" }, "gray"), kit::note(day.clone())],
                actions,
                ..Row::default()
            }
            .build();
            let mut rows = vec![("Date", day), ("CID", id.to_owned())];
            for change in &entry.changes {
                rows.push(("Change", change.what.into()));
                rows.extend(change.facts.iter().map(|(k, v)| (*k, v.clone())));
            }
            aside(&mut item, "", &rows);
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "No Operations", "The log of this identity is empty.", &[again]));
        }
        Page::new("PLC Operation Log", search_list(children, any, "DID or handle"))
    }
}

fn search_list(children: Vec<Value>, detail: bool, placeholder: &str) -> Value {
    kit::list(children, json!({"__hasServerSearch": true, "filtering": false, "isShowingDetail": detail, "searchBarPlaceholder": placeholder}))
}

fn hint(screen: &Value, again: &str, title: &str) -> Page {
    let about = if subject(text(screen, "query")).is_empty() {
        "Type a DID such as did:plc:… or a handle such as name.bsky.social."
    } else {
        "This is not a complete DID or handle yet."
    };
    Page::new(title, search_list(vec![ui::empty("List.EmptyView", title, about, &[again.to_owned()])], false, "DID or handle"))
}

impl App for Pdsls {
    fn home(&self, payload: &Value) -> Value {
        match self.command.as_str() {
            "view-lexicon" => json!({"name": "lexicon", "nsid": text(&payload["argumentValues"], "nsid").trim()}),
            "resolve-identity" => json!({"name": "identity", "server": true, "query": ""}),
            "plc-operation-log" => json!({"name": "log", "server": true, "query": ""}),
            _ => json!({"name": "users", "server": true, "query": ""}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["data"] = Value::Null;
        let query = text(screen, "query").to_owned();
        let subject = subject(&query);
        let complete = is_did(&subject) || is_domain(&subject);
        match text(screen, "name") {
            "lexicon" => {
                let nsid = text(screen, "nsid").to_owned();
                screen["data"] = lexicon::fetch(&nsid).await?;
            }
            "identity" if complete => screen["data"] = Self::identity(&subject).await?,
            "log" if complete => {
                let did = to_did(&subject).await?;
                if !did.starts_with("did:plc:") {
                    return Err(Fault::titled("No Operation Log", "Only did:plc identities have one. This one is hosted by its own website."));
                }
                let url = format!("https://plc.directory/{did}/log/audit");
                let reply = kit::read(|| web::Request::get(&url)).await?;
                if reply.status == 404 {
                    return Err(Fault::titled("Identity Not Found", format!("Nobody has registered {did}.")));
                }
                let log = reply.success()?.json()?;
                if !log.is_array() {
                    return Err("The directory sent an answer without operations".into());
                }
                screen["data"] = json!({"did": did, "log": log});
            }
            "users" if !query.trim().is_empty() => screen["data"] = Self::users(query.trim().trim_start_matches('@')).await?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "identity" => Self::draw_identity(screen, view),
            "log" => Self::draw_log(screen, view),
            "lexicon" => {
                let (data, nsid) = (&screen["data"], text(screen, "nsid"));
                let markdown = lexicon::render(&data["schema"]);
                let url = format!("{SITE}{}/com.atproto.lexicon.schema/{}#schema", text(data, "did"), enc(nsid));
                let actions = vec![
                    view.action("Open in PDSls", "open", url),
                    copy(view, "Copy Markdown", &markdown, "Markdown copied"),
                    copy(view, "Copy JSON", &serde_json::to_string_pretty(&data["schema"]).unwrap_or_default(), "JSON copied"),
                    refresh(view),
                ];
                let rows = [("Lexicon", nsid.to_owned()), ("Version", show(&data["schema"]["lexicon"])), ("Publisher", show(&data["did"]))];
                Page::new(nsid, kit::detail(&markdown, &rows, actions))
            }
            _ => Self::draw_users(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Pdsls { command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_are_recognised() {
        assert!(is_did("did:plc:4v4y5r3lwsbtmsxhile2ljac") && is_did("did:web:example.com"));
        for bad in ["did:plc:short", "did:plc:4V4Y5R3LWSBTMSXHILE2LJAC", "did:web:localhost", "did:web:a.com/../x", "did:key:z", ""] {
            assert!(!is_did(bad), "{bad}");
        }
        assert!(is_domain("alice.bsky.social") && is_domain("a-b.co"));
        for bad in ["alice", "алиса.рф", "a..b", "-a.com", "10.0.0.1", "a.com/x", "a.com:80", "🛒.com"] {
            assert!(!is_domain(bad), "{bad}");
        }
        assert_eq!(subject(" @Alice.Bsky.Social "), "alice.bsky.social");
        assert_eq!(subject("at://did:plc:x"), "did:plc:x");
    }

    #[test]
    fn dns_answers_are_joined() {
        assert_eq!(unquote("\"did=did:plc:abc\""), "did=did:plc:abc");
        assert_eq!(unquote("\"did=did:\" \"plc:abc\""), "did=did:plc:abc");
        assert_eq!(unquote("did=x"), "did=x");
        assert_eq!(unquote("\""), "");
    }
}
