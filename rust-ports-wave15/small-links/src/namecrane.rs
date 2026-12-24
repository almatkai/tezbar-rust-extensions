//! NameCrane: the account balance, DNS records and nameservers.
use crate::kit::{self, array, confirm, copy, danger, note, refresh, tag, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::net::{Ipv4Addr, Ipv6Addr};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://namecrane.com/api/v1/";
const REGISTER: &str = "https://namecrane.com/domains/search";
const NO_KEY: &str = "Add your NameCrane API key in the extension settings.";
/// More rows would exceed what one screen can hold.
const MAX_ROWS: usize = 1000;

struct Crane {
    key: Result<String, Fault>,
}

/// A record from the form, or what is wrong with it.
fn record(payload: &Value) -> Result<Value, Fault> {
    let kind = match kit::typed(payload, "type") {
        "" => "A",
        known @ ("A" | "AAAA" | "TXT") => known,
        _ => return Err("Choose a record type".into()),
    };
    let (name, content) = (kit::typed(payload, "name"), kit::typed(payload, "content"));
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        return Err("Enter a name without spaces, such as www, or @ for the domain itself".into());
    }
    match kind {
        _ if content.is_empty() => Err("Enter the content of the record".into()),
        "A" if content.parse::<Ipv4Addr>().is_err() => Err("An A record needs an IPv4 address, such as 192.0.2.1".into()),
        "AAAA" if content.parse::<Ipv6Addr>().is_err() => Err("An AAAA record needs an IPv6 address, such as 2001:db8::1".into()),
        _ => Ok(json!({"type": kind, "name": name, "content": content})),
    }
}

/// One nameserver per line.
fn nameservers(typed: &str) -> Result<Vec<String>, Fault> {
    let mut found: Vec<String> = vec![];
    for line in typed.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let name = line.strip_suffix('.').unwrap_or(line);
        let part = |part: &str| !part.is_empty() && part.len() <= 63 && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if name.len() > 253 || !name.contains('.') || !name.split('.').all(part) {
            return Err(format!("\u{201c}{}\u{201d} is not a nameserver. Enter one name per line, such as ns1.example.com.", ui::clean_line(line, 60)).into());
        }
        if !found.iter().any(|known| known.eq_ignore_ascii_case(name)) {
            found.push(name.to_owned());
        }
    }
    if found.is_empty() { Err("Enter at least one nameserver".into()) } else { Ok(found) }
}

/// The part of a path that names a domain.
fn part(raw: &str) -> String {
    sdk::encode_component(raw)
}

impl Crane {
    fn request(&self, method: Method, path: &str) -> Result<web::Request, Fault> {
        let key = self.key.clone()?;
        Ok(web::Request::new(method, format!("{API}{path}")).bearer(&key).header("Accept", "application/json").timeout(20))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        kit::read(self.request(Method::GET, path)?, &self.key.clone()?).await
    }

    async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<(), Fault> {
        let mut request = self.request(method, path)?;
        if let Some(body) = body {
            request = request.body(web::Body::Json(body));
        }
        kit::write(request, &self.key.clone()?).await.map(|_| ())
    }

    async fn balance(&self) -> CoreResult {
        let answer = self.get("account/balance").await?;
        let balance = kit::id(&answer["credit_balance"]);
        if balance.is_empty() {
            return Err("NameCrane did not return a balance".into());
        }
        Ok(sdk::no_view(&format!("NameCrane balance: {balance}")))
    }

    fn draw_domains(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let mut children = vec![];
        for domain in array(&screen["rows"]).iter().take(MAX_ROWS) {
            let name = text(domain, "domain");
            let actions = vec![
                view.action("Manage DNS Records", "push", json!({"kind": "records", "domain": name})),
                view.action("Manage Nameservers", "push", json!({"kind": "nameservers", "domain": name})),
                copy(view, "Copy Domain", name, "Domain copied"),
                again.clone(),
            ];
            let status = text(domain, "status");
            let day: String = text(domain, "expiry_date").chars().take(10).collect();
            let accessories = vec![
                note(if domain["auto_renew"] == true { "Renews itself" } else { "" }),
                note(if day.is_empty() { day } else { format!("Expires {day}") }),
                tag(ui::clean_line(&status.replace('_', " "), 40), if status == "active" { "green" } else { "yellow" }),
            ];
            children.push(kit::row(name, name, "", accessories, actions));
        }
        if children.is_empty() {
            let ids = [view.action("Register a Domain", "open", REGISTER), again];
            children.push(ui::empty("List.EmptyView", "No Domains", "Domains you register or transfer to NameCrane are listed here.", &ids));
        }
        ("Domains".into(), kit::list(children, json!({"searchBarPlaceholder": "Search domains"})))
    }

    fn draw_records(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let domain = text(screen, "domain");
        let create = view.action("Create Record", "push", json!({"kind": "create", "domain": domain}));
        let again = refresh(view);
        let mut children = vec![];
        for (index, record) in array(&screen["rows"]).iter().take(MAX_ROWS).enumerate() {
            let (id, content) = (kit::id(&record["id"]), text(record, "content"));
            let mut actions = vec![copy(view, "Copy Content", content, "Content copied"), create.clone()];
            if !id.is_empty() {
                let what = json!({"id": id, "type": record["type"], "name": record["name"]});
                actions.push(danger(view, "Delete Record", "delete", what));
            }
            actions.push(again.clone());
            let name = Some(text(record, "name")).filter(|name| !name.is_empty()).unwrap_or(text(record, "display_name"));
            let mut row = kit::row(&format!("r{index}"), name, "", vec![tag(ui::clean_line(text(record, "type"), 20), "blue")], actions);
            let ttl = kit::id(&record["ttl"]);
            let ttl = if ttl.is_empty() { ttl } else { format!("{ttl} seconds") };
            kit::aside(&mut row, &ui::escape_markdown(&ui::bounded(content, 5000)), &[("Kept for", ttl)]);
            children.push(row);
        }
        let detail = !children.is_empty();
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No DNS Records", "Create the first record of this domain.", &[create, again]));
        }
        (format!("DNS Records of {domain}"), kit::list(children, json!({"isShowingDetail": detail, "searchBarPlaceholder": "Search records"})))
    }
}

impl App for Crane {
    fn home(&self, _command: &str) -> Value {
        json!({"kind": "domains"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let domain = part(text(screen, "domain"));
        match text(screen, "kind") {
            "domains" => screen["rows"] = json!(kit::rows(&self.get("domains").await?)?),
            "records" => screen["rows"] = json!(kit::rows(&self.get(&format!("dns/{domain}/records")).await?)?),
            "nameservers" => {
                let answer = self.get(&format!("domains/{domain}/nameservers")).await?;
                let names = kit::rows(&answer["nameservers"])?;
                screen["now"] = json!(names.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let domain = text(screen, "domain");
        match text(screen, "kind") {
            "records" => self.draw_records(screen, view),
            "create" => {
                let actions = vec![view.submit("Create Record", "create", Value::Null)];
                let fields = vec![
                    kit::field("Dropdown", "type", "Type", json!({"defaultValue": "A", "options": [["A", "A"], ["AAAA", "AAAA"], ["TXT", "TXT"]]})),
                    kit::field("TextField", "name", "Name", json!({"placeholder": "www", "required": true})),
                    kit::field("TextArea", "content", "Content", json!({"placeholder": "192.0.2.1", "required": true})),
                ];
                let title = format!("New Record for {domain}");
                (title.clone(), kit::form(&title, fields, actions))
            }
            "nameservers" => {
                let actions = vec![view.submit("Update Nameservers", "nameservers", Value::Null)];
                let field = json!({"placeholder": "ns1.example.com", "required": true, "value": text(screen, "now")});
                let fields = vec![
                    kit::field("TextArea", "nameservers", "Nameservers", field),
                    kit::describe("", "One name per line. Wrong nameservers take the website and the mail of the domain offline."),
                ];
                let title = format!("Nameservers of {domain}");
                (title.clone(), kit::form(&title, fields, actions))
            }
            _ => self.draw_domains(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let domain = text(screen, "domain").to_owned();
        let path = part(&domain);
        match verb {
            "create" => {
                let record = record(payload)?;
                self.change(Method::POST, &format!("dns/{path}/records"), Some(record)).await?;
                Ok(After::Done("Record created".into()))
            }
            "delete" => {
                let what = format!("{} {} of {domain}\n\nThis cannot be undone.", text(&data, "type"), text(&data, "name"));
                if !confirm(ctx, "Delete this DNS record?", &what, "Delete Record").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                self.change(Method::DELETE, &format!("dns/{path}/records/{}", part(text(&data, "id"))), None).await?;
                Ok(After::Changed("Record deleted".into()))
            }
            "nameservers" => {
                let names = nameservers(text(&payload["formValues"], "nameservers"))?;
                let question = format!("{domain} will use:\n{}", names.join("\n"));
                if !confirm(ctx, "Replace the nameservers?", &question, "Update").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                self.change(Method::PUT, &format!("domains/{path}/nameservers"), Some(json!({"nameservers": names}))).await?;
                Ok(After::Done("Nameservers updated".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let crane = Crane { key: kit::key(payload, "api_key", NO_KEY) };
    match (command, op) {
        ("get-balance", "extension:run-command") => crane.balance().await,
        _ => kit::serve(&crane, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_fit_their_type() {
        let with = |kind: &str, name: &str, content: &str| record(&json!({"formValues": {"type": kind, "name": name, "content": content}}));
        assert_eq!(with("A", " www ", "192.0.2.1"), Ok(json!({"type": "A", "name": "www", "content": "192.0.2.1"})));
        assert!(with("AAAA", "@", "2001:db8::1").is_ok() && with("TXT", "@", "v=spf1 -all ключ").is_ok());
        for (kind, name, content) in [("A", "www", "2001:db8::1"), ("AAAA", "www", "192.0.2.1"), ("A", "", "192.0.2.1"), ("A", "a b", "192.0.2.1"), ("TXT", "a", " "), ("MX", "a", "b")] {
            assert!(with(kind, name, content).is_err(), "{kind} {name} {content}");
        }
    }

    #[test]
    fn nameservers_are_one_name_per_line() {
        assert_eq!(nameservers(" ns1.example.com.\r\n\nNS2.example.com\nns1.example.com\n").unwrap(), ["ns1.example.com", "NS2.example.com"]);
        for bad in ["", " \n ", "ns1", "ns1.example.com ns2.example.com", "https://ns1.example.com", "нс.рф", "a..b"] {
            assert!(nameservers(bad).is_err(), "{bad}");
        }
    }
}
