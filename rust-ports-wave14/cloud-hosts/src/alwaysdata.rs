//! alwaysdata: domains with their DNS records, mailboxes, sites and API tokens.
use crate::kit::{self, array, aside, copy, danger, icon, note, refresh, show, tag, text, After, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.alwaysdata.com/v1";
const ADMIN: &str = "https://admin.alwaysdata.com";
/// The domain that every account has; the service does not list it.
const SHARED_DOMAIN: (u64, &str) = (1, "alwaysdata.net");
const TYPES: [&str; 12] = ["A", "AAAA", "ALIAS", "CAA", "CNAME", "DS", "MX", "NS", "PTR", "SOA", "SRV", "TXT"];

/// An error is a text, or the complaints about each field.
fn said(body: &Value) -> String {
    match body {
        Value::Object(fields) => fields
            .iter()
            .map(|(field, why)| {
                let why = if why.is_array() { array(why).iter().map(show).collect::<Vec<_>>().join(" ") } else { show(why) };
                format!("{field}: {why}")
            })
            .collect::<Vec<_>>()
            .join("; "),
        other => show(other),
    }
}

struct Client(String);

impl Client {
    /// The service insists on the slash at the end of a path.
    fn request(&self, method: Method, path: &str, query: &str) -> web::Request {
        web::Request::new(method, format!("{API}/{path}/{query}")).header("Authorization", self.0.as_str()).header("Accept-Language", "en")
    }

    async fn list(&self, path: &str, query: &str) -> Result<Vec<Value>, Fault> {
        let reply = kit::read(|| self.request(Method::GET, path, query)).await?;
        Ok(array(&kit::accepted(reply, said)?.json()?).to_vec())
    }

    async fn add(&self, path: &str, body: Value) -> Result<(), Fault> {
        kit::accepted(kit::write(self.request(Method::POST, path, "").body(web::Body::Json(body))).await?, said).map(|_| ())
    }
}

/// The number at the end of an address such as "/v1/domain/123/".
fn last_number(href: &str) -> Option<u64> {
    href.trim_end_matches('/').rsplit('/').next()?.parse().ok()
}

/// The host name that a record stands for.
fn full_name(record: &Value, domain: &str) -> String {
    let name = text(record, "name");
    if name.is_empty() { domain.into() } else { format!("{name}.{domain}") }
}

struct Alwaysdata {
    preferences: Value,
    command: String,
}

impl Alwaysdata {
    fn client(&self) -> Result<Client, Fault> {
        let token = kit::setting(&self.preferences, "api_token", "API token", ("Get an API Token", "https://admin.alwaysdata.com/token/"))?;
        Ok(Client(format!("Basic {}", STANDARD.encode(format!("{token}:")))))
    }

    fn draw_domains(rows: &[Value], view: &mut View) -> Page {
        let (again, add) = (refresh(view), view.action("Add Domain", "push", json!({"name": "domain-form"})));
        kit::key(view, "n");
        let mut children: Vec<Value> = kit::cut_note(rows.len()).into_iter().collect();
        for domain in rows.iter().take(kit::MOST) {
            let (id, name, until) = (kit::id(&domain["id"]), text(domain, "name"), kit::day(&domain["date_expiration"]));
            let actions = vec![
                view.action("Show DNS Records", "push", json!({"name": "records", "domain": {"id": domain["id"], "name": name}})),
                view.action("Open in alwaysdata", "open", format!("{ADMIN}/domain/{id}/")),
                copy(view, "Copy Domain", name, "Domain copied"),
                add.clone(),
                again.clone(),
                danger(view, "Delete Domain", "delete", json!({"kind": "domain", "id": domain["id"], "title": name, "about": "Its mailboxes and all their messages are deleted too. This cannot be undone."})),
            ];
            let accessory = if until.is_empty() { note("Registered elsewhere") } else { note(format!("Expires {until}")) };
            children.push(Row { id: &id, title: name, icon: icon("globe", "blue"), accessories: vec![accessory], actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Domains", "Domains of your account appear here.", &[add, again]));
        }
        Page::new("Domains", kit::list(children, json!({"searchBarPlaceholder": "Search domains"})))
    }

    fn draw_records(screen: &Value, view: &mut View) -> Page {
        let (domain, rows) = (&screen["domain"], array(&screen["rows"]));
        let name = text(domain, "name");
        let (again, add) = (refresh(view), view.action("Add DNS Record", "push", json!({"name": "record-form", "domain": domain})));
        kit::key(view, "n");
        let mut children: Vec<Value> = kit::cut_note(rows.len()).into_iter().collect();
        for record in rows.iter().take(kit::MOST) {
            let (id, kind, value) = (kit::id(&record["id"]), text(record, "type"), text(record, "value"));
            let host = full_name(record, name);
            // alwaysdata keeps some records itself; they cannot be deleted.
            let own = record["is_user_defined"] != false;
            let mut actions = vec![copy(view, "Copy Value", value, "Value copied"), add.clone(), view.action("Open in alwaysdata", "open", format!("{ADMIN}/domain/{}/", kit::id(&domain["id"]))), again.clone()];
            if own {
                actions.push(danger(view, "Delete DNS Record", "delete", json!({"kind": "record", "id": record["id"], "title": format!("the {kind} record of {host}"), "about": ui::bounded(value, 300)})));
            }
            let mut item = Row { id: &id, title: &host, accessories: vec![tag(kind, "blue")], keywords: vec![value.chars().take(200).collect(), show(&record["annotation"])], actions, ..Row::default() }.build();
            aside(&mut item, &kit::code(value, 4000), &[
                ("Type", kind.into()),
                ("Priority", show(&record["priority"])),
                ("Time to Live", Some(show(&record["ttl"])).filter(|t| !t.is_empty()).map(|t| format!("{t} s")).unwrap_or_default()),
                ("Annotation", show(&record["annotation"])),
                ("Set By", if own { String::new() } else { "alwaysdata".into() }),
            ]);
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "No DNS Records", "This domain has no records.", &[add, again]));
        }
        Page::new(format!("DNS Records of {name}"), kit::list(children, json!({"isShowingDetail": any, "searchBarPlaceholder": "Search records"})))
    }

    fn draw_emails(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let boxes = array(&screen["rows"]);
        let mut domains = vec![(SHARED_DOMAIN.0, SHARED_DOMAIN.1.to_owned())];
        domains.extend(array(&screen["domains"]).iter().filter_map(|d| Some((d["id"].as_u64()?, show(&d["name"])))));
        let of = |mailbox: &Value| last_number(text(&mailbox["domain"], "href")).or(mailbox["domain"]["id"].as_u64()).or(mailbox["domain"].as_u64());
        let mut children: Vec<Value> = kit::cut_note(boxes.len()).into_iter().collect();
        let mut row = |mailbox: &Value, domain: &str| {
            let (id, local) = (kit::id(&mailbox["id"]), text(mailbox, "name"));
            let address = if domain.is_empty() { local.to_owned() } else { format!("{local}@{domain}") };
            let actions = vec![copy(view, "Copy Address", &address, "Address copied"), view.action("Open in alwaysdata", "open", format!("{ADMIN}/mailbox/{id}/")), again.clone()];
            Row { id: &id, title: &address, subtitle: text(mailbox, "annotation"), icon: icon("at-symbol", "blue"), actions, ..Row::default() }.build()
        };
        for (id, name) in &domains {
            let rows: Vec<Value> = boxes.iter().take(kit::MOST).filter(|b| of(b) == Some(*id)).map(|b| row(b, name)).collect();
            if !rows.is_empty() {
                children.push(ui::section(name, rows));
            }
        }
        let rest: Vec<Value> = boxes.iter().take(kit::MOST).filter(|b| !domains.iter().any(|(id, _)| of(b) == Some(*id))).map(|b| row(b, "")).collect();
        if !rest.is_empty() {
            children.push(ui::section("Other Domains", rest));
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Mailboxes", "Mailboxes of your account appear here.", &[again]));
        }
        Page::new("Emails", kit::list(children, json!({"searchBarPlaceholder": "Search mailboxes"})))
    }

    fn draw_sites(rows: &[Value], view: &mut View) -> Page {
        let again = refresh(view);
        let mut children: Vec<Value> = kit::cut_note(rows.len()).into_iter().collect();
        for site in rows.iter().take(kit::MOST) {
            let id = kit::id(&site["id"]);
            let addresses: Vec<String> = array(&site["addresses"]).iter().map(show).filter(|a| !a.is_empty()).collect();
            let title = addresses.first().cloned().unwrap_or_else(|| format!("Site {id}"));
            let mut actions = vec![view.action("Open in alwaysdata", "open", format!("{ADMIN}/site/{id}/"))];
            // An address may be a pattern such as "*.example.com".
            if let Some(url) = addresses.first().filter(|a| !a.contains('*')).and_then(|a| web::safe_link(&format!("https://{a}"))) {
                actions.push(view.action("Visit Site", "open", url));
            }
            actions.push(copy(view, "Copy Addresses", &addresses.join("\n"), "Addresses copied"));
            actions.push(again.clone());
            let more = if addresses.len() > 1 { format!("and {} more", addresses.len() - 1) } else { String::new() };
            children.push(Row { id: &id, title: &title, subtitle: &more, icon: icon("globe", "blue"), accessories: vec![tag(kit::title_case(text(site, "type")), "blue")], keywords: addresses, actions }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Sites", "Sites of your account appear here.", &[again]));
        }
        Page::new("Sites", kit::list(children, json!({"searchBarPlaceholder": "Search sites"})))
    }

    fn draw_tokens(rows: &[Value], view: &mut View) -> Page {
        let again = refresh(view);
        let mut children: Vec<Value> = kit::cut_note(rows.len()).into_iter().collect();
        for token in rows.iter().take(kit::MOST) {
            let (id, name, key) = (kit::id(&token["id"]), text(token, "app_name"), text(token, "key"));
            let mut actions = vec![];
            if !key.is_empty() {
                actions.push(copy(view, "Copy Key", key, "Key copied"));
            }
            actions.push(view.action("Open in alwaysdata", "open", format!("{ADMIN}/token/{id}/")));
            actions.push(again.clone());
            actions.push(danger(view, "Delete Token", "delete", json!({"kind": "token", "id": token["id"], "title": format!("the token {name}"), "about": "Programs that use it lose access. This also applies to this extension if it is the token in its settings."})));
            let state = if token["is_disabled"] == true { tag("Paused", "orange") } else { tag("Active", "green") };
            children.push(Row { id: &id, title: name, subtitle: &show(&token["allowed_ips"]), icon: icon("key", "blue"), accessories: vec![state], actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Tokens", "API tokens of your account appear here.", &[again]));
        }
        Page::new("Tokens", kit::list(children, json!({"searchBarPlaceholder": "Search tokens"})))
    }

    fn draw_record_form(screen: &Value, view: &mut View) -> Page {
        let types: Vec<Value> = TYPES.iter().map(|t| json!([t, t])).collect();
        let fields = vec![
            kit::describe("Domain", text(&screen["domain"], "name")),
            kit::field("TextField", "name", "Host Name", screen, json!(""), json!({"placeholder": "www", "info": "Without the domain. Leave empty for the domain itself."})),
            kit::field("Dropdown", "type", "Type", screen, json!("A"), json!({"options": types})),
            kit::field("TextField", "value", "Value", screen, json!(""), json!({"required": true})),
            kit::field("TextField", "priority", "Priority", screen, json!(""), json!({"placeholder": "Only for MX and SRV, such as 10"})),
            kit::field("TextField", "annotation", "Annotation", screen, json!(""), json!({"placeholder": "Optional"})),
        ];
        let actions = vec![view.submit("Add DNS Record", "record-add", Value::Null)];
        Page::new("Add DNS Record", kit::form(fields, actions))
    }
}

impl App for Alwaysdata {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let client = self.client()?;
        let rows = match text(screen, "name") {
            "domains" => client.list("domain", "").await?,
            "sites" => client.list("site", "").await?,
            "tokens" => client.list("token", "").await?,
            "records" => client.list("record", &format!("?domain={}", kit::id(&screen["domain"]["id"]))).await?,
            "emails" => {
                let (domains, boxes) = tokio::try_join!(client.list("domain", ""), client.list("mailbox", ""))?;
                screen["domains"] = json!(domains);
                boxes
            }
            _ => return Ok(()),
        };
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let rows = array(&screen["rows"]);
        match text(screen, "name") {
            "records" => Self::draw_records(screen, view),
            "record-form" => Self::draw_record_form(screen, view),
            "domain-form" => {
                let fields = vec![
                    kit::field("TextField", "name", "Domain", screen, json!(""), json!({"placeholder": "example.com", "required": true})),
                    kit::describe("", "This adds a domain you already own to your account. It does not register one."),
                ];
                let actions = vec![view.submit("Add Domain", "domain-add", Value::Null)];
                Page::new("Add Domain", kit::form(fields, actions))
            }
            "emails" => Self::draw_emails(screen, view),
            "sites" => Self::draw_sites(rows, view),
            "tokens" => Self::draw_tokens(rows, view),
            _ => Self::draw_domains(rows, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (client, form) = (self.client()?, &payload["formValues"]);
        match verb {
            "domain-add" => {
                let name = text(form, "name").trim().to_lowercase();
                if !name.contains('.') || name.contains(char::is_whitespace) {
                    return Err(kit::invalid(screen, payload, &[("name", "Enter a domain such as example.com".into())]));
                }
                kit::typed(screen, payload);
                client.add("domain", json!({"name": name})).await?;
                Ok(After::Done("Domain Added".into(), name))
            }
            "record-add" => {
                let (kind, value, priority) = (text(form, "type"), text(form, "value").trim(), text(form, "priority").trim());
                let mut errors = vec![];
                if !TYPES.contains(&kind) {
                    errors.push(("type", "Choose a type".to_owned()));
                }
                if value.is_empty() {
                    errors.push(("value", "Enter a value".into()));
                }
                let mut body = json!({"domain": screen["domain"]["id"], "name": text(form, "name").trim(), "type": kind, "value": value, "annotation": text(form, "annotation").trim()});
                if !priority.is_empty() {
                    match priority.parse::<u16>() {
                        Ok(number) => body["priority"] = json!(number),
                        Err(_) => errors.push(("priority", "Enter a whole number from 0 to 65535".into())),
                    }
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                client.add("record", body).await?;
                Ok(After::Done("DNS Record Added".into(), format!("{kind} {}", ui::clean_line(value, 100))))
            }
            "delete" => {
                let (kind, title) = (text(&data, "kind"), text(&data, "title"));
                let id = data["id"].as_u64().ok_or("Unknown item")?;
                if !kit::confirm(ctx, &format!("Delete {title}?"), text(&data, "about"), "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::accepted(kit::write(client.request(Method::DELETE, &format!("{kind}/{id}"), "")).await?, said)?;
                Ok(After::Changed("Deleted".into(), title.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Alwaysdata { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_read_in_both_forms() {
        assert_eq!(said(&json!("Not allowed")), "Not allowed");
        assert_eq!(said(&json!({"name": ["Уже занято.", "Try another."]})), "name: Уже занято. Try another.");
        assert_eq!(said(&Value::Null), "");
    }

    #[test]
    fn domains_are_found() {
        assert_eq!(last_number("/v1/domain/123/"), Some(123));
        assert_eq!(last_number("/v1/domain/123"), Some(123));
        assert_eq!((last_number(""), last_number("/v1/domain/x/")), (None, None));
        assert_eq!(full_name(&json!({"name": "www"}), "a.de"), "www.a.de");
        assert_eq!(full_name(&json!({"name": null}), "a.de"), "a.de");
    }
}
