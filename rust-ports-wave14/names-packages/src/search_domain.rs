//! Search Domain: asks the registry of a domain, over RDAP, whether it is registered.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

/// Redirects to the registry that is responsible for a domain.
const RESOLVER: &str = "https://rdap.org/domain/";
const HISTORY: &str = "history";
const KEEP: usize = 500;

struct Search {
    history: bool,
}

/// The part that can be registered: `www.example.com` belongs to `example.com`. Registries know
/// nothing about names below that, so asking for them would make every one look free.
fn registrable(input: &str) -> Option<String> {
    const SHARED: [&str; 20] = [
        "co", "com", "net", "org", "gov", "edu", "ac", "or", "ne", "go", "gob", "gen", "ltd", "plc", "me", "sch", "nom",
        "ind", "firm", "web",
    ];
    let host = kit::hostname(input)?;
    let labels: Vec<&str> = host.split('.').collect();
    if !labels.iter().all(|label| kit::registrable_label(label)) {
        return None;
    }
    if labels.len() == 1 {
        return Some(format!("{host}.com"));
    }
    let shared = labels[labels.len() - 1].len() == 2 && SHARED.contains(&labels[labels.len() - 2]);
    let wanted = if shared { 3 } else { 2 };
    (labels.len() >= wanted).then(|| labels[labels.len() - wanted..].join("."))
}

fn shop(domain: &str) -> String {
    Url::parse_with_params("https://www.namecheap.com/domains/registration/results/", [("domain", domain)])
        .map(String::from)
        .unwrap_or_default()
}

/// The registry's record, or `None` when the domain is free.
async fn ask(domain: &str) -> Result<Option<Value>, String> {
    let accept = |method: Method, url: &str| {
        web::Request::new(method, url).header("Accept", "application/rdap+json, application/json")
    };
    let mut reply = accept(Method::GET, &format!("{RESOLVER}{domain}")).send().await?;
    if reply.status == 404 {
        // Only a registry can say that a domain is free. This is the resolver itself.
        let ending = domain.split_once('.').map_or(domain, |(_, ending)| ending);
        return Err(format!("The registry of .{ending} does not offer this kind of lookup, so nobody can tell whether {domain} is free."));
    }
    if (300..400).contains(&reply.status) {
        let registry = reply.header("location").ok_or("The resolver sent an unexpected answer")?.to_owned();
        reply = match accept(Method::GET, &registry).follow().timeout(20).send().await {
            Ok(reply) => reply,
            // Verisign (.com, .net) ends its 404 without a length or a proper goodbye, which reads
            // as a broken connection. A HEAD request has no body, so its status arrives safely.
            Err(problem) => match accept(Method::HEAD, &registry).follow().timeout(10).send().await {
                Ok(status) if status.status == 404 => return Ok(None),
                _ => return Err(problem),
            },
        };
        if reply.status == 404 {
            return Ok(None);
        }
    }
    let data = reply.success()?.json()?;
    if !data["ldhName"].is_string() && text(&data, "objectClassName") != "domain" {
        return Err("The registry sent an unexpected answer".into());
    }
    Ok(Some(data))
}

/// The value of one property of a contact card. It can be a text or a list of texts.
fn card(entity: &Value, property: &str) -> String {
    let found = kit::array(&entity["vcardArray"][1]).iter().find(|p| p[0] == property);
    let value = found.map(|p| &p[3]).unwrap_or(&Value::Null);
    let joined = value.as_str().map(str::to_owned).unwrap_or_else(|| kit::strings(value).join(", "));
    ui::clean_line(&joined, 300)
}

fn facts(domain: &str, data: &Value) -> Vec<(&'static str, String)> {
    let entity = |role: &str| {
        let has = |e: &&Value| kit::strings(&e["roles"]).iter().any(|r| r == role);
        kit::array(&data["entities"]).iter().find(has).unwrap_or(&Value::Null)
    };
    let date = |names: [&str; 2]| {
        let found = kit::array(&data["events"]).iter().find(|e| names.contains(&text(e, "eventAction")));
        found.map(|e| kit::day(text(e, "eventDate"))).unwrap_or_default()
    };
    let or_unknown = |value: String| if value.is_empty() { "Unknown".to_owned() } else { value };
    let (registrar, registrant) = (entity("registrar"), entity("registrant"));
    let company = Some(card(registrar, "org")).filter(|s| !s.is_empty()).unwrap_or_else(|| card(registrar, "fn"));
    let servers: Vec<String> =
        kit::array(&data["nameservers"]).iter().map(|n| ui::clean_line(text(n, "ldhName"), 253).to_lowercase()).filter(|n| !n.is_empty()).collect();
    let mut rows = vec![
        ("Domain", domain.to_owned()),
        ("Status", or_unknown(kit::strings(&data["status"]).join(", "))),
        ("Created", or_unknown(date(["registration", "created"]))),
        ("Expires", or_unknown(date(["expiration", "expired"]))),
        ("Handle", or_unknown(ui::clean_line(text(data, "handle"), 300))),
    ];
    let optional = [
        ("Registrar", company),
        ("Registrant Name", card(registrant, "fn")),
        ("Registrant Organization", card(registrant, "org")),
        ("Contact Email", card(registrant, "email")),
        ("Nameservers", servers.join(", ")),
    ];
    rows.extend(optional.into_iter().filter(|(_, value)| !value.is_empty()));
    rows
}

async fn history(ctx: &ExtensionContext) -> Result<Value, Fault> {
    let mut store = sdk::read_store(ctx, HISTORY).await.map_err(|_| "The search history on this computer cannot be read")?;
    Ok(store["items"].take())
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<Value, Fault> {
    let saved = sdk::update_store(ctx, HISTORY, move |store| {
        let mut items = store["items"].as_array().cloned().unwrap_or_default();
        edit(&mut items);
        store["items"] = json!(items);
        Ok(())
    });
    let mut store = saved.await.map_err(|_| Fault::titled("History Error", "The search history could not be saved."))?;
    Ok(store["items"].take())
}

fn add(items: &mut Vec<Value>, domain: &str, free: bool, date: String) {
    let next = items.iter().filter_map(|i| i["id"].as_u64()).max().unwrap_or(0) + 1;
    items.push(json!({"id": next, "domain": domain, "isAvailable": free, "date": date}));
    let extra = items.len().saturating_sub(KEEP);
    items.drain(..extra);
}

fn state_of(entry: &Value) -> &'static str {
    if entry["isAvailable"] == true { "Available" } else { "Registered" }
}

fn form(screen: &Value, view: &mut View) -> Page {
    let domain = text(screen, "domain");
    let mut actions = vec![view.submit("Search Domain", "check", Value::Null)];
    let mut children =
        vec![kit::field("TextField", "domain", "Domain Name", screen, "", json!({"placeholder": "example.com"}))];
    if !text(screen, "result").is_empty() {
        children.push(ui::node("Form.Separator", json!({}), vec![]));
        children.push(kit::describe("Result", text(screen, "result")));
    }
    if screen["free"] == true {
        actions.push(view.action("Purchase", "open", shop(domain)));
        children.push(kit::describe("", "Purchase in the action menu opens a registrar."));
    } else if screen["facts"].is_array() {
        let page = json!({"kind": "details", "domain": domain, "facts": screen["facts"]});
        actions.push(view.action("View Details", "push", page));
        children.push(kit::describe("", "View Details in the action menu shows dates, registrar and nameservers."));
    }
    actions.push(view.action("View History", "push", json!({"kind": "history"})));
    let recent: Vec<String> = kit::array(&screen["items"])
        .iter()
        .rev()
        .take(3)
        .map(|e| format!("{}: {}, {}", text(e, "domain"), state_of(e), kit::day(text(e, "date"))))
        .collect();
    if !recent.is_empty() {
        children.push(ui::node("Form.Separator", json!({}), vec![]));
        children.push(kit::describe("Recent Queries", &recent.join("\n")));
    }
    Page::new("Search Domain", kit::form(children, actions))
}

fn details(screen: &Value, view: &mut View) -> Page {
    let domain = text(screen, "domain");
    let rows = kit::array(&screen["facts"])
        .iter()
        .map(|fact| {
            let (title, value) = (fact[0].as_str().unwrap_or_default(), fact[1].as_str().unwrap_or_default());
            let actions = vec![
                kit::copy(view, "Copy Value", value, "Copied the value"),
                view.action("Open Domain", "open", format!("https://{domain}")),
                view.action("Purchase a Similar Domain", "open", shop(domain)),
                view.action("Back to Search", "back", Value::Null),
            ];
            Row { id: title, title, subtitle: value, actions, ..Default::default() }.build()
        })
        .collect();
    let section = ui::section(&format!("{domain}: Domain Information"), rows);
    Page::new(domain, ui::node("List", json!({"searchBarPlaceholder": "Filter the details"}), vec![section]))
}

fn past(screen: &Value, view: &mut View) -> Page {
    let newest = text(screen, "sort") != "asc";
    let mut entries: Vec<&Value> = kit::array(&screen["items"]).iter().collect();
    if newest {
        entries.reverse();
    }
    let rows: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            let (domain, free) = (text(entry, "domain"), entry["isAvailable"] == true);
            let mut actions = vec![];
            if free {
                actions.push(view.action("Purchase", "open", shop(domain)));
            }
            actions.push(view.action("Open in Browser", "open", format!("https://{domain}")));
            actions.push(kit::copy(view, "Copy Domain", domain, "Copied the domain"));
            actions.push(kit::danger(view, "Delete", "delete", json!({"id": entry["id"], "domain": domain})));
            actions.push(kit::danger(view, "Clear All History", "clear", Value::Null));
            Row {
                id: &entry["id"].to_string(),
                title: domain,
                subtitle: if free { "Available for purchase" } else { "Registered" },
                icon: kit::icon("CircleFilled", if free { "green" } else { "red" }),
                accessories: vec![kit::note(kit::day(text(entry, "date")))],
                actions,
                ..Default::default()
            }
            .build()
        })
        .collect();
    let children = if rows.is_empty() {
        let search = view.action("Search Domain", "push", json!({"kind": "form"}));
        ui::empty("List.EmptyView", "No History Yet", "Domains that you search for appear here.", &[search])
    } else {
        ui::section("Query History", rows)
    };
    let sorts = [("desc", "Newest First"), ("asc", "Oldest First")];
    let dropdown = kit::choice(view, "Sort Order", "sort", if newest { "desc" } else { "asc" }, true, &sorts);
    let props = json!({"searchBarPlaceholder": "Search your history", "searchBarAccessory": dropdown});
    Page::new("Domain Search History", ui::node("List", props, vec![children]))
}

impl App for Search {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.history { "history" } else { "form" }})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") != "details" {
            screen["items"] = history(ctx).await?;
        }
        if text(screen, "why") == "open" {
            screen["sort"] = kit::kept(ctx, "sort").await;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "details" => details(screen, view),
            "history" => past(screen, view),
            _ => form(screen, view),
        }
    }

    async fn act(
        &self,
        ctx: &ExtensionContext,
        verb: &str,
        data: Value,
        payload: &Value,
        screen: &mut Value,
    ) -> Result<After, Fault> {
        match verb {
            "check" => {
                kit::typed(screen, payload);
                for key in ["result", "free", "facts", "domain"] {
                    screen[key] = Value::Null;
                }
                let Some(domain) = registrable(text(&payload["formValues"], "domain")) else {
                    return Err(kit::invalid(screen, "domain", "Enter a domain name, such as example.com"));
                };
                screen["domain"] = json!(domain);
                let record = match ask(&domain).await {
                    Ok(record) => record,
                    Err(reason) => {
                        screen["result"] = json!(format!("{domain} could not be checked. {reason}"));
                        return Err(Fault::titled("Query Failed", reason));
                    }
                };
                let free = record.is_none();
                screen["free"] = json!(free);
                screen["result"] = json!(match free {
                    true => format!("{domain} is available for purchase."),
                    false => format!("{domain} is registered."),
                });
                screen["facts"] = json!(record.map(|data| facts(&domain, &data)));
                let (saved, date) = (domain.clone(), Utc::now().to_rfc3339());
                screen["items"] = change(ctx, move |items| add(items, &saved, free, date)).await?;
                Ok(After::Said(if free { "Available" } else { "Registered" }.into(), domain))
            }
            "delete" => {
                let title = format!("Delete {} from the history?", text(&data, "domain"));
                if !kit::confirm(ctx, &title, "The entry cannot be restored.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let id = data["id"].clone();
                screen["items"] = change(ctx, move |items| items.retain(|item| item["id"] != id)).await?;
                Ok(After::Said("History Updated".into(), "The entry was deleted".into()))
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear the whole history?", "The entries cannot be restored.", "Clear").await? {
                    return Ok(After::Stay);
                }
                screen["items"] = change(ctx, |items| items.clear()).await?;
                Ok(After::Said("History Cleared".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Search { history: command == "history" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_registrable_names_are_asked_for() {
        for (input, expected) in [
            ("example", Some("example.com")),
            ("https://www.Example.org/x", Some("example.org")),
            ("a.b.example.co.uk", Some("example.co.uk")),
            ("co.uk", None),
            ("mail.example.de", Some("example.de")),
            ("пример.рф", Some("xn--e1afmkfd.xn--p1ai")),
            ("two words", None),
            ("a_b.com", None),
            ("", None),
            ("127.0.0.1", None),
        ] {
            assert_eq!(registrable(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn a_registry_record_becomes_rows() {
        let data = json!({
            "handle": "H1", "status": ["active", 5],
            "events": [{"eventAction": "registration", "eventDate": "2001-02-03T12:00:00Z"}],
            "nameservers": [{"ldhName": "NS1.EXAMPLE.COM"}, {}],
            "entities": [
                {"roles": ["registrar"], "vcardArray": ["vcard", [["fn", {}, "text", "Регистратор"]]]},
                {"roles": ["registrant"], "vcardArray": ["vcard", [["org", {}, "text", ["A", "B"]]]]},
            ],
        });
        let rows = facts("example.com", &data);
        let value = |title: &str| rows.iter().find(|(t, _)| *t == title).map(|(_, v)| v.as_str());
        assert_eq!(value("Created"), Some("Feb 3, 2001"));
        assert_eq!(value("Expires"), Some("Unknown"));
        assert_eq!(value("Registrar"), Some("Регистратор"));
        assert_eq!(value("Registrant Organization"), Some("A, B"));
        assert_eq!(value("Nameservers"), Some("ns1.example.com"));
        assert_eq!(value("Contact Email"), None);
        assert_eq!(facts("x.com", &Value::Null).len(), 5);
    }

    #[test]
    fn history_ids_stay_unique_and_bounded() {
        let mut items = vec![json!({"id": 7}), json!({"id": 2})];
        add(&mut items, "a.com", true, String::new());
        assert_eq!(items[2]["id"], 8);
        for _ in 0..KEEP {
            add(&mut items, "b.com", false, String::new());
        }
        assert_eq!((items.len(), items[KEEP - 1]["id"].as_u64()), (KEEP, Some(8 + KEEP as u64)));
    }
}
