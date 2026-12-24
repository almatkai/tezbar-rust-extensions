//! DreamHost: the domains of an account and their DNS records.
//!
//! This speaks the API at `/v1`. The older one, which took `cmd=dns-list_records`, is switched off.
use crate::kit::{self, array, copy, danger, icon, note, refresh, show, tag, text, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::{net::{Ipv4Addr, Ipv6Addr}, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::{Body, Reply};

const KEYS: (&str, &str) = ("Open API Keys", "https://panel.dreamhost.com/?tree=api.dashboard");
const PAGES: usize = 20;
/// DreamHost makes changes in the background; this is how often and how long to ask about one.
const CHECKS: usize = 20;
const PAUSE: Duration = Duration::from_millis(if cfg!(feature = "fixture-network") { 20 } else { 1000 });

struct DreamHost {
    preferences: Value,
}

/// The name of a record the way DreamHost wants it: relative, and `@` for the domain itself.
fn relative(host: &str, domain: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_lowercase();
    let domain = domain.to_lowercase();
    if host.is_empty() || host == "@" || host == domain {
        return "@".into();
    }
    match host.strip_suffix(&domain).and_then(|h| h.strip_suffix('.')) {
        Some(short) if !short.is_empty() => short.into(),
        _ => host,
    }
}

fn new_record(form: &Value, domain: &str) -> Result<Value, (&'static str, String)> {
    let host = text(form, "host");
    if host.trim().contains(char::is_whitespace) {
        return Err(("host", "A host name has no spaces".into()));
    }
    let (kind, value) = (text(form, "type"), text(form, "value").trim());
    let fields = match kind {
        "A" => json!({"ip": value.parse::<Ipv4Addr>().map_err(|_| ("value", "Enter an IPv4 address such as 192.0.2.10".to_owned()))?.to_string()}),
        "AAAA" => json!({"ip": value.parse::<Ipv6Addr>().map_err(|_| ("value", "Enter an IPv6 address such as 2001:db8::1".to_owned()))?.to_string()}),
        "TXT" => {
            // DreamHost adds the quotes itself.
            let plain = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
            if plain.is_empty() || plain.chars().count() > 512 {
                return Err(("value", "Enter a text of 1 to 512 characters".into()));
            }
            json!({"content": plain})
        }
        _ => return Err(("type", "Choose a type".into())),
    };
    Ok(json!({"name": relative(host, domain), "type": kind, "fields": fields}))
}

impl DreamHost {
    fn api(&self) -> Result<Api, Fault> {
        let key = kit::setting(&self.preferences, "api_key", "DreamHost API key", Some(KEYS))?;
        Ok(Api { base: "https://api.dreamhost.com".into(), authorization: format!("Bearer {key}"), own: false })
    }

    fn accepted(api: &Api, reply: Reply) -> Result<Value, Fault> {
        if reply.status == 401 {
            let why = "DreamHost does not accept this API key. Keys made for its previous API no longer work: create a new key in the panel, with permission to read websites and to read and write DNS.";
            return Err(Fault::setup("New API Key Needed", why, Some(KEYS)));
        }
        api.json(&api.accepted(reply)?)
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let api = self.api()?;
        let reply = kit::read(|| api.request(Method::GET, path)).await?;
        Self::accepted(&api, reply)
    }

    async fn domains(&self) -> Result<(Vec<Value>, bool), Fault> {
        let mut rows = vec![];
        for _ in 0..PAGES {
            let body = self.get(&format!("/v1/websites?limit=100&offset={}", rows.len())).await?;
            let part = body["data"].as_array().ok_or("DreamHost answered without a list of websites")?;
            rows.extend(part.iter().cloned());
            if part.is_empty() || rows.len() as u64 >= body["meta"]["total"].as_u64().unwrap_or(0) {
                return Ok((rows, false));
            }
        }
        Ok((rows, true))
    }

    /// Sends a change and waits for its end. `false`: DreamHost is still working on it.
    async fn change(&self, method: Method, domain: &str, body: Value) -> Result<bool, Fault> {
        let api = self.api()?;
        let reply = api.send_once(method, &format!("/v1/dns/{}", kit::part(domain)?), Body::Json(body)).await?;
        let mut task = Self::accepted(&api, reply)?;
        let id = kit::id(&task["taskId"]);
        for _ in 0..CHECKS {
            match text(&task, "status") {
                "success" => return Ok(true),
                "failure" | "died" | "killed" | "canceled" => {
                    return Err(Fault::titled("The Change Failed", "DreamHost accepted the change but could not finish it. Refresh and try again."));
                }
                _ => {}
            }
            tokio::time::sleep(PAUSE).await;
            // The change is under way whatever happens to this question.
            match self.get(&format!("/v1/tasks/{}", kit::part(&id)?)).await {
                Ok(next) => task = next,
                Err(_) => return Ok(false),
            }
        }
        Ok(text(&task, "status") == "success")
    }

    fn draw_domains(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |d| format!("{} {}", text(d, "domain"), text(d, "type")));
        let mut rows: Vec<Value> = vec![];
        for site in &window.rows {
            let domain = text(site, "domain");
            let actions = vec![
                view.action("Show DNS Records", "push", json!({"name": "records", "domain": domain})),
                view.action("Add Record", "push", json!({"name": "form", "domain": domain})),
                copy(view, "Copy Domain", domain, "Domain copied"),
                view.action("Open Website", "open", format!("https://{domain}")),
                again.clone(),
            ];
            let accessories = vec![note(kit::words(text(site, "type")))];
            rows.push(Row { id: domain, title: domain, icon: icon("globe", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Domains", "Domains of your DreamHost account appear here.", &[again]));
        }
        Page::new("Domains", window.list("Search domains", rows, json!({})))
    }

    fn draw_records(screen: &Value, view: &mut View) -> Page {
        let domain = text(screen, "domain");
        let (again, add) = (refresh(view), view.action("Add Record", "push", json!({"name": "form", "domain": domain})));
        kit::key(view, "n");
        let window = kit::window(screen, array(&screen["rows"]), |r| {
            [text(r, "name"), text(r, "domain"), text(r, "type"), text(r, "value")].join(" ")
        });
        let mut rows: Vec<Value> = vec![];
        for (index, record) in window.rows.iter().enumerate() {
            let (name, kind, value) = (text(record, "name"), text(record, "type"), text(record, "value"));
            let mut actions = vec![copy(view, "Copy Value", value, "Value copied"), copy(view, "Copy Host Name", text(record, "domain"), "Host name copied"), add.clone(), again.clone()];
            // DreamHost keeps some records itself and refuses to change them.
            let mut accessories = vec![note(ui_value(value)), tag(kind, "blue")];
            if record["isProtected"] == true {
                let by = show(&record["managedBy"]);
                accessories.insert(0, note(if by.is_empty() { "Set by DreamHost".into() } else { format!("Set by DreamHost: {}", kit::words(&by)) }));
            } else {
                actions.push(danger(view, "Delete Record", "delete", json!({"name": name, "type": kind, "value": value})));
            }
            let row = Row { id: &index.to_string(), title: name, subtitle: text(record, "domain"), icon: icon("list", "blue"), accessories, actions, ..Row::default() };
            rows.push(row.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No DNS Records", "This domain has no records.", &[add, again]));
        }
        Page::new(domain, window.list("Search DNS records", rows, json!({})))
    }

    fn draw_form(screen: &Value, view: &mut View) -> Page {
        let types = json!([["A", "A: IPv4 address"], ["AAAA", "AAAA: IPv6 address"], ["TXT", "TXT: any text"]]);
        let fields = vec![
            kit::describe("Domain", text(screen, "domain")),
            kit::field("TextField", "host", "Host", screen, json!(""), json!({"placeholder": "www, or empty for the domain itself"})),
            kit::field("Dropdown", "type", "Type", screen, json!("A"), json!({"options": types})),
            kit::field("TextField", "value", "Value", screen, json!(""), json!({"required": true})),
        ];
        let actions = vec![view.submit("Add Record", "add", Value::Null)];
        Page::new("Add DNS Record", kit::form(fields, actions))
    }
}

/// Long values would push the type out of the row.
fn ui_value(value: &str) -> String {
    let short: String = value.chars().take(60).collect();
    if short.len() < value.len() { format!("{short}…") } else { short }
}

impl App for DreamHost {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "domains"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "domains" => {
                let (rows, cut) = self.domains().await?;
                (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
            }
            "records" => {
                let body = self.get(&format!("/v1/dns/{}", kit::part(text(screen, "domain"))?)).await?;
                screen["rows"] = json!(body["data"].as_array().ok_or("DreamHost answered without a list of records")?);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "records" => Self::draw_records(screen, view),
            "form" => Self::draw_form(screen, view),
            _ => Self::draw_domains(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let domain = text(screen, "domain").to_owned();
        let said = |finished: bool| if finished { domain.clone() } else { "DreamHost is still working on it. Refresh in a minute.".into() };
        match verb {
            "add" => {
                let record = new_record(&payload["formValues"], &domain).map_err(|error| kit::invalid(screen, payload, &[error]))?;
                kit::typed(screen, payload);
                let finished = self.change(Method::POST, &domain, json!({"records": [record]})).await?;
                Ok(After::Done(if finished { "Record Added" } else { "Change Sent" }.into(), said(finished)))
            }
            "delete" => {
                let title = format!("Delete the {} record of {}?", text(&data, "type"), host_of(text(&data, "name"), &domain));
                let about = format!("{}\n\nThis cannot be undone.", text(&data, "value"));
                if !kit::confirm(ctx, &title, &about, "Delete").await? {
                    return Ok(After::Stay);
                }
                let finished = self.change(Method::DELETE, &domain, json!({"record": data})).await?;
                Ok(After::Changed(if finished { "Record Deleted" } else { "Change Sent" }.into(), said(finished)))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn host_of(name: &str, domain: &str) -> String {
    if name.is_empty() || name == "@" { domain.into() } else { format!("{name}.{domain}") }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = DreamHost { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names_become_relative() {
        for (host, expected) in [("", "@"), ("@", "@"), ("WWW", "www"), ("www.Example.com.", "www"), ("example.com", "@"), ("notexample.com", "notexample.com"), ("a.b", "a.b")] {
            assert_eq!(relative(host, "example.com"), expected, "{host}");
        }
        assert_eq!((host_of("@", "a.b"), host_of("w", "a.b")), ("a.b".into(), "w.a.b".into()));
    }

    #[test]
    fn records_are_checked_before_they_are_sent() {
        let make = |kind: &str, value: &str| new_record(&json!({"host": "", "type": kind, "value": value}), "example.com");
        assert_eq!(make("A", " 192.0.2.1 ").unwrap(), json!({"name": "@", "type": "A", "fields": {"ip": "192.0.2.1"}}));
        assert_eq!(make("AAAA", "2001:DB8::1").unwrap()["fields"]["ip"], "2001:db8::1");
        assert_eq!(make("TXT", "\"привет\"").unwrap()["fields"]["content"], "привет");
        assert_eq!(make("TXT", "say \"hi\"").unwrap()["fields"]["content"], "say \"hi\"");
        for (kind, value) in [("A", "2001:db8::1"), ("AAAA", "192.0.2.1"), ("TXT", ""), ("TXT", &"я".repeat(513))] {
            assert_eq!(make(kind, value).unwrap_err().0, "value");
        }
        assert_eq!(make("MX", "x").unwrap_err().0, "type");
        assert_eq!(new_record(&json!({"host": "a b", "type": "A", "value": "192.0.2.1"}), "x.y").unwrap_err().0, "host");
    }

    #[test]
    fn long_values_are_cut_between_characters() {
        assert_eq!(ui_value("короткий"), "короткий");
        assert_eq!(ui_value(&"😀".repeat(61)).chars().count(), 61);
    }
}
