//! FreeDNS: the dynamic records of an account at freedns.afraid.org.
//!
//! The service knows an account by the SHA-1 of its name and password, and answers in lines of
//! text, also when something is wrong.
use crate::kit::{self, array, copy, icon, note, refresh, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::net::IpAddr;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://freedns.afraid.org";

fn fingerprint(name: &str, password: &str) -> String {
    Sha1::digest(format!("{name}|{password}")).iter().map(|b| format!("{b:02x}")).collect()
}

/// The reason in an answer that reports an error.
fn problem(answer: &str) -> Option<String> {
    let rest = answer.trim_start().strip_prefix("ERROR")?;
    let why = ui::clean_line(rest.trim_start_matches(':'), 300);
    Some(if why.is_empty() { "FreeDNS reported an error.".into() } else { why })
}

/// The address that changes a record holds a key to it, so it is only used at FreeDNS itself and
/// only over an encrypted connection.
fn update_address(raw: &str) -> Option<Url> {
    let mut url = Url::parse(raw.trim()).ok()?;
    let host = url.host_str()?;
    if host != "afraid.org" && !host.ends_with(".afraid.org") {
        return None;
    }
    if url.scheme() == "http" {
        url.set_scheme("https").ok()?;
    }
    (url.scheme() == "https" && url.port().is_none()).then_some(url)
}

/// Lines of "host|address|update link".
fn records(answer: &str) -> Vec<Value> {
    answer
        .lines()
        .filter_map(|line| {
            let mut parts = line.trim().splitn(3, '|');
            let host = ui::clean_line(parts.next()?, 300);
            let address = ui::clean_line(parts.next()?, 100);
            let link = parts.next().and_then(update_address).map(String::from);
            (!host.is_empty()).then(|| json!({"host": host, "address": address, "link": link}))
        })
        .collect()
}

struct FreeDns {
    preferences: Value,
}

impl FreeDns {
    fn login(&self) -> Result<String, Fault> {
        let (name, password) = (text(&self.preferences, "username").trim(), text(&self.preferences, "password"));
        if name.is_empty() || password.is_empty() {
            return Err(Fault::setup("Connect FreeDNS", "Enter the user name and password of your FreeDNS account in the extension settings.", Some(("Open FreeDNS", SITE))));
        }
        Ok(fingerprint(name, password))
    }
}

impl App for FreeDns {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "records"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["name"] != "records" {
            return Ok(());
        }
        let sha = self.login()?;
        let reply = kit::read(|| web::Request::get(format!("{SITE}/api/?action=getdyndns&v=2&sha={sha}")).timeout(15)).await?;
        let answer = kit::accepted(reply, |_| String::new())?.text();
        if let Some(why) = problem(&answer) {
            return Err(if why.to_lowercase().contains("authenticate") {
                Fault::setup("Login Refused", "FreeDNS did not accept the user name and password. Check them in the extension settings.", None)
            } else {
                Fault::titled("FreeDNS Reported an Error", why)
            });
        }
        let rows = records(&answer);
        if rows.is_empty() && !answer.trim().is_empty() {
            return Err("FreeDNS sent an answer that could not be read. Try again later.".into());
        }
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["name"] == "update" {
            let record = &screen["record"];
            let fields = vec![
                kit::describe("Host", text(record, "host")),
                kit::field("TextField", "address", "Address", screen, json!(text(record, "address")), json!({"placeholder": "192.0.2.1", "info": "Leave empty to use the public address of this computer."})),
            ];
            let actions = vec![view.submit("Update Record", "update", Value::Null)];
            return Page::new("Update Record", kit::form(fields, actions));
        }
        let again = refresh(view);
        let site = view.action("Open FreeDNS", "open", format!("{SITE}/dynamic/"));
        let rows = array(&screen["rows"]);
        let mut children: Vec<Value> = kit::cut_note(rows.len()).into_iter().collect();
        for (index, record) in rows.iter().take(kit::MOST).enumerate() {
            let (host, address) = (text(record, "host"), text(record, "address"));
            let mut actions = vec![];
            if record["link"].is_string() {
                actions.push(view.action("Update Record", "push", json!({"name": "update", "record": record})));
            }
            actions.push(copy(view, "Copy Address", address, "Address copied"));
            actions.push(copy(view, "Copy Host", host, "Host copied"));
            actions.extend([site.clone(), again.clone()]);
            let kind = match address.parse::<IpAddr>() {
                Ok(IpAddr::V4(_)) => "A",
                Ok(IpAddr::V6(_)) => "AAAA",
                Err(_) => "",
            };
            children.push(Row { id: &index.to_string(), title: host, subtitle: address, icon: icon("globe", "blue"), accessories: vec![note(kind)], actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Dynamic Records", "Dynamic A and AAAA records of your account appear here.", &[site, again]));
        }
        Page::new("DNS Records", kit::list(children, json!({"searchBarPlaceholder": "Search records"})))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "update" {
            return Ok(After::Redraw);
        }
        let address = text(&payload["formValues"], "address").trim().to_owned();
        if !address.is_empty() && address.parse::<IpAddr>().is_err() {
            return Err(kit::invalid(screen, payload, &[("address", "Enter an IPv4 or IPv6 address, or leave it empty".into())]));
        }
        kit::typed(screen, payload);
        let mut link = update_address(text(&screen["record"], "link")).ok_or("This record has no address for updates. Refresh the list.")?;
        if !address.is_empty() {
            // The key may be a query without a name, which must stay as it is.
            let query = link.query().map(|q| format!("{q}&")).unwrap_or_default();
            link.set_query(Some(&format!("{query}address={address}")));
        }
        let answer = kit::accepted(kit::write(web::Request::get(link).timeout(15)).await?, |_| String::new())?.text();
        if let Some(why) = problem(&answer) {
            return Err(Fault::titled("Not Updated", why));
        }
        Ok(After::Done("Record Updated".into(), text(&screen["record"], "host").into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&FreeDns { preferences: payload["preferences"].clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_have_a_fingerprint() {
        assert_eq!(fingerprint("user", "pass"), {
            let digest = Sha1::digest(b"user|pass");
            digest.iter().map(|b| format!("{b:02x}")).collect::<String>()
        });
        assert_eq!(fingerprint("", "").len(), 40);
        assert_ne!(fingerprint("a", "пароль"), fingerprint("a", "пароль "));
    }

    #[test]
    fn answers_are_read_line_by_line() {
        let rows = records("a.example.org|192.0.2.1|http://freedns.afraid.org/dynamic/update.php?S2V5\r\n\nb.example.org|2001:db8::1|https://evil.example/x\nbroken");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["link"], "https://freedns.afraid.org/dynamic/update.php?S2V5");
        assert_eq!((&rows[1]["host"], &rows[1]["link"]), (&json!("b.example.org"), &Value::Null));
    }

    #[test]
    fn only_freedns_gets_the_key() {
        assert!(update_address("https://sync.afraid.org/u/key/").is_some());
        for bad in ["https://afraid.org.evil.example/", "https://notafraid.org/", "https://afraid.org:8443/", "ftp://afraid.org/", ""] {
            assert!(update_address(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn problems_are_found_in_a_good_answer() {
        assert_eq!(problem("ERROR: Could not authenticate.\n").as_deref(), Some("Could not authenticate."));
        assert_eq!(problem("ERROR").as_deref(), Some("FreeDNS reported an error."));
        assert_eq!(problem("Updated a.example.org to 192.0.2.1"), None);
    }
}
