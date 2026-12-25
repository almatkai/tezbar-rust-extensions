//! Namecheap: the domains of an account with their name servers and DNS records. Reads only.
//!
//! Namecheap answers only to an address on the account's list of allowed addresses, and wants the
//! same address in each request. The user enters it in the settings, as in the original.
use crate::shared;
use roxmltree::{Document, Node};
use serde_json::{json, Value};
use shared::Step;
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};
use url::Url;

struct Account {
    host: &'static str,
    user: String,
    key: String,
    name: String,
    address: String,
}

impl Account {
    fn from(payload: &Value) -> Result<Self, String> {
        let need = |name: &str, title: &str| shared::key(payload, name).ok_or(format!("Enter the {title} in the settings."));
        let sandbox = payload["preferences"]["Sandbox"] == true;
        let account = Self {
            host: if sandbox { "api.sandbox.namecheap.com" } else { "api.namecheap.com" },
            user: need("ApiUser", "API user")?,
            key: need("ApiKey", "API key")?,
            name: need("UserName", "username")?,
            address: need("ClientIp", "client IP: the address of this computer that is allowed in your Namecheap account")?,
        };
        if account.address.parse::<std::net::Ipv4Addr>().is_err() {
            return Err("The client IP in the settings must be an IPv4 address, such as 203.0.113.7.".into());
        }
        Ok(account)
    }

    /// Calls one command. The key is part of the address, so it is taken out of every message.
    async fn ask(&self, command: &str, more: &[(&str, &str)]) -> Result<String, String> {
        let mut url = Url::parse(&format!("https://{}/xml.response", self.host)).map_err(|_| "Invalid address")?;
        url.query_pairs_mut()
            .append_pair("ApiUser", &self.user)
            .append_pair("ApiKey", &self.key)
            .append_pair("UserName", &self.name)
            .append_pair("ClientIp", &self.address)
            .append_pair("Command", &format!("namecheap.{command}"))
            .extend_pairs(more);
        let text = Request::get(url).timeout(30).send().await?.success()?.text();
        match refusal(&text)? {
            Some(reason) => Err(reason.replace(&self.key, "…")),
            None => Ok(text),
        }
    }
}

fn parsed(text: &str) -> Result<Document<'_>, String> {
    Document::parse(text.trim_start_matches('\u{feff}').trim_start()).map_err(|_| "Namecheap sent an answer that could not be read".into())
}

fn named<'a, 'i>(root: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    root.descendants().filter(move |node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case(name))
}

/// Why Namecheap refused the request, if it did.
fn refusal(text: &str) -> Result<Option<String>, String> {
    let document = parsed(text)?;
    let root = document.root_element();
    if root.tag_name().name() != "ApiResponse" {
        return Err("Namecheap sent an answer that could not be read".into());
    }
    if root.attribute("Status").is_some_and(|status| status.eq_ignore_ascii_case("OK")) {
        return Ok(None);
    }
    let Some(error) = named(root, "Error").next() else { return Ok(Some("Namecheap refused the request".into())) };
    let said = shared::line(error.text().unwrap_or_default());
    let hint = match error.attribute("Number").unwrap_or_default() {
        "1010101" | "1010102" | "1011102" => " Check the API key and the user names in the settings.",
        "1010105" | "1011105" | "1011150" => " Allow this address in your Namecheap account, or correct the client IP in the settings.",
        _ => "",
    };
    Ok(Some(format!("Namecheap says: {}.{hint}", if said.is_empty() { "unknown error" } else { said.trim_end_matches('.') })))
}

fn domains(text: &str) -> Result<(Vec<Value>, usize), String> {
    let document = parsed(text)?;
    let rows = named(document.root_element(), "Domain").map(|node| {
        let yes = |name: &str| node.attribute(name).is_some_and(|value| value.eq_ignore_ascii_case("true"));
        json!({
            "id": node.attribute("ID"),
            "name": node.attribute("Name"),
            "expires": node.attribute("Expires"),
            "private": node.attribute("WhoisGuard").is_some_and(|value| value.eq_ignore_ascii_case("ENABLED")),
            "expired": yes("IsExpired"),
            "locked": yes("IsLocked"),
            "premium": yes("IsPremium"),
        })
    });
    let rows = rows.filter(|row| row["name"].as_str().is_some_and(|name| !name.is_empty())).collect();
    let total = named(document.root_element(), "TotalItems").next().and_then(|node| node.text()?.trim().parse().ok());
    Ok((rows, total.unwrap_or(0)))
}

fn servers(text: &str) -> Result<Vec<Value>, String> {
    let document = parsed(text)?;
    let found = named(document.root_element(), "Nameserver").filter_map(|node| node.text());
    Ok(found.map(|server| json!(shared::line(server))).collect())
}

fn hosts(text: &str) -> Result<Vec<Value>, String> {
    let document = parsed(text)?;
    let row = |node: Node| {
        let get = |name: &str| node.attribute(name).unwrap_or_default().to_owned();
        json!({"id": get("HostId"), "name": get("Name"), "type": get("Type"), "address": get("Address"), "ttl": get("TTL"), "title": get("FriendlyName")})
    };
    Ok(named(document.root_element(), "host").map(row).collect())
}

/// The name and the ending of a registered domain. An ending can have a dot of its own, as in
/// `example.co.uk`; a registered name cannot.
fn halves(domain: &str) -> Result<(&str, &str), String> {
    domain.split_once('.').ok_or_else(|| "That is not a domain name".into())
}

async fn list_domains(account: &Account) -> Result<Value, String> {
    let mut all = vec![];
    for page in 1..=20 {
        let text = account.ask("domains.getList", &[("PageSize", "100"), ("Page", &page.to_string())]).await?;
        let (rows, total) = domains(&text)?;
        let last = rows.is_empty();
        all.extend(rows);
        if last || all.len() >= total {
            break;
        }
    }
    Ok(Value::Array(all))
}

async fn load(account: &Account, screen: &Value, fresh: bool) -> Result<Arc<Value>, String> {
    let (kind, domain) = (ui::text(screen, "s"), ui::text(screen, "domain"));
    let whose = [account.host, &account.user, &account.key, &account.name, &account.address].join(" ");
    shared::cached(&shared::account_key(&whose, &format!("{kind} {domain}")), fresh, async {
        if kind == "domains" {
            return list_domains(account).await;
        }
        let (name, ending) = halves(domain)?;
        let which = [("SLD", name), ("TLD", ending)];
        if kind == "servers" {
            servers(&account.ask("domains.dns.getList", &which).await?).map(Value::Array)
        } else {
            hosts(&account.ask("domains.dns.getHosts", &which).await?).map(Value::Array)
        }
    })
    .await
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"s": "domains", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
    };
    let account = match Account::from(payload) {
        Ok(account) => account,
        Err(reason) => return Ok(shared::setup(state, "Namecheap Is Not Set Up", &reason)),
    };
    let screen = shared::top(state);
    let kind = ui::text(&screen, "s");
    Ok(match (kind, load(&account, &screen, fresh).await) {
        ("servers", Err(reason)) => shared::failed(state, "Failed to fetch domain dns servers", &reason),
        ("hosts", Err(reason)) => shared::failed(state, "Failed to fetch domain dns hosts", &reason),
        (_, Err(reason)) => shared::failed(state, "Failed to fetch domains", &reason),
        ("servers", Ok(data)) => draw_servers(state, &data, ui::text(&screen, "domain")),
        ("hosts", Ok(data)) => draw_hosts(state, &data, ui::text(&screen, "domain")),
        (_, Ok(data)) => draw_domains(state, &data),
    })
}

fn draw_domains(state: &mut Value, data: &Value) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for domain in shared::list(data) {
        let name = ui::text(domain, "name");
        let actions = [
            view.action("View DNS Servers", "push", json!({"s": "servers", "domain": name})),
            view.action("View DNS Hosts", "push", json!({"s": "hosts", "q": "", "domain": name})),
            refresh.clone(),
        ];
        let yes = |key: &str| if domain[key] == true { "Yes" } else { "No" }.to_owned();
        let private = if domain["private"] == true { "Privacy on" } else { "" };
        let mut row = shared::row(&format!("d-{name}"), &shared::line(name), "", "Globe", &[private.into()], &actions);
        let facts = [
            ("Expired", yes("expired")),
            ("Locked", yes("locked")),
            ("Premium", yes("premium")),
            ("Expires", shared::show(&domain["expires"])),
        ];
        shared::aside(&mut row, "", shared::labels(shared::ASIDE, &facts));
        rows.push(row);
    }
    if rows.is_empty() {
        return shared::notice(state, view, "No Domains", "This Namecheap account has no domains.", &[refresh]);
    }
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search domains", "actionIds": [refresh]});
    shared::finish(state, view, "Domains", ui::node("List", props, rows))
}

fn draw_servers(state: &mut Value, data: &Value, domain: &str) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let names: Vec<String> = shared::list(data).iter().map(|server| ui::escape_markdown(&shared::show(server))).collect();
    let text = if names.is_empty() { "No name servers are set.".into() } else { names.join("\n\n") };
    let root = shared::detail(&format!("## {}\n\n{text}", ui::escape_markdown(&shared::line(domain))), vec![], &[refresh]);
    shared::finish(state, view, "DNS Servers", root)
}

fn draw_hosts(state: &mut Value, data: &Value, domain: &str) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, host) in shared::list(data).iter().enumerate() {
        let (name, address) = (shared::show(&host["name"]), shared::show(&host["address"]));
        let title = Some(shared::show(&host["title"])).filter(|title| !title.is_empty()).unwrap_or_else(|| name.clone());
        let notes = [shared::show(&host["type"]), format!("TTL: {}", shared::show(&host["ttl"]))];
        rows.push(shared::row(&format!("h{index}"), &title, &format!("{name} - {address}"), "Link", &notes, std::slice::from_ref(&refresh)));
    }
    if rows.is_empty() {
        return shared::notice(state, view, "No DNS Hosts", "This domain has no host records at Namecheap.", &[refresh]);
    }
    let props = json!({"searchBarPlaceholder": "Search records", "actionIds": [refresh]});
    shared::finish(state, view, &format!("DNS Hosts of {}", shared::line(domain)), ui::node("List", props, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(inner: &str) -> String {
        format!("\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<ApiResponse Status=\"OK\" xmlns=\"http://api.namecheap.com/xml.response\"><Errors />{inner}</ApiResponse>")
    }

    #[test]
    fn answers_are_read_with_one_row_and_with_none() {
        let one = answer("<CommandResponse><DomainGetListResult><Domain ID=\"1\" Name=\"пример.com\" IsExpired=\"false\" IsLocked=\"True\" WhoisGuard=\"ENABLED\"/></DomainGetListResult><Paging><TotalItems>1</TotalItems></Paging></CommandResponse>");
        assert_eq!(refusal(&one), Ok(None));
        let (rows, total) = domains(&one).unwrap();
        assert_eq!((rows.len(), total), (1, 1));
        assert_eq!((&rows[0]["private"], &rows[0]["expired"], &rows[0]["locked"], &rows[0]["premium"]), (&json!(true), &json!(false), &json!(true), &json!(false)));
        assert_eq!(domains(&answer("<CommandResponse/>")).unwrap(), (vec![], 0));
        let list = answer("<CommandResponse><DomainDNSGetListResult Domain=\"a.com\"><Nameserver>ns1.example.net</Nameserver><Nameserver>ns2.example.net</Nameserver></DomainDNSGetListResult></CommandResponse>");
        assert_eq!(servers(&list).unwrap(), [json!("ns1.example.net"), json!("ns2.example.net")]);
        let list = answer("<CommandResponse><DomainDNSGetHostsResult><host HostId=\"1\" Name=\"@\" Type=\"A\" Address=\"192.0.2.1\" TTL=\"1800\" FriendlyName=\"\"/><Host Name=\"www\"/></DomainDNSGetHostsResult></CommandResponse>");
        assert_eq!(hosts(&list).unwrap().len(), 2);
    }

    #[test]
    fn refusals_say_why() {
        let text = |number: &str| format!("<ApiResponse Status=\"ERROR\" xmlns=\"x\"><Errors><Error Number=\"{number}\">Not allowed.</Error></Errors></ApiResponse>");
        assert_eq!(refusal(&text("5")).unwrap().as_deref(), Some("Namecheap says: Not allowed."));
        assert!(refusal(&text("1011150")).unwrap().unwrap().contains("client IP in the settings"));
        assert!(refusal("<html>down</html>").is_err() && refusal("").is_err() && refusal("<ApiResponse").is_err());
    }

    #[test]
    fn endings_with_two_parts_stay_whole() {
        assert_eq!(halves("example.co.uk"), Ok(("example", "co.uk")));
        assert_eq!(halves("example.com"), Ok(("example", "com")));
        assert!(halves("localhost").is_err());
    }
}
