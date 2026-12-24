//! Spaceship: the domains of an account, their DNS records, nameservers and transfer lock.
use crate::kit::{self, array, aside, copy, danger, icon, note, refresh, show, tag, text, After, App, Fault, Page, Row, View};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://spaceship.dev/api/v1";
const PAGE: usize = 100;
const LOCKED: &str = "clientTransferProhibited";
const BASIC_HOSTS: &str = "launch1.spaceship.net, launch2.spaceship.net";
const LIVES: [(&str, &str); 5] = [("3600", "60 minutes"), ("1800", "30 minutes"), ("1200", "20 minutes"), ("300", "5 minutes"), ("60", "1 minute")];

struct Client {
    key: String,
    secret: String,
}

fn said(body: &Value) -> String {
    let fields = array(&body["data"]).iter().map(|d| format!("{}: {}", show(&d["field"]), show(&d["details"]))).collect::<Vec<_>>().join("; ");
    [show(&body["detail"]), fields].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

impl Client {
    fn new(preferences: &Value) -> Result<Self, Fault> {
        let link = ("Open API Manager", "https://www.spaceship.com/application/api-manager/");
        Ok(Self { key: kit::setting(preferences, "apiKey", "API key", link)?, secret: kit::setting(preferences, "apiSecret", "API secret", link)? })
    }

    fn request(&self, method: Method, path: &str) -> web::Request {
        web::Request::new(method, format!("{API}/{path}")).header("X-Api-Key", self.key.as_str()).header("X-Api-Secret", self.secret.as_str()).timeout(20)
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let reply = kit::read(|| self.request(Method::GET, path)).await?;
        Ok(kit::accepted(reply, said)?.json()?)
    }

    async fn send(&self, method: Method, path: &str, body: Value) -> Result<(), Fault> {
        let request = self.request(method, path).body(web::Body::Json(body));
        kit::accepted(kit::write(request).await?, said).map(|_| ())
    }

    async fn page(&self, path: &str, screen: &mut Value) -> Result<(), Fault> {
        let skip = if screen["appending"] == true { array(&screen["rows"]).len() } else { 0 };
        let body = self.get(&format!("{path}?take={PAGE}&skip={skip}")).await?;
        let rows = array(&body["items"]).to_vec();
        let seen = (skip + rows.len()) as u64;
        screen["more"] = json!(!rows.is_empty() && body["total"].as_u64().is_some_and(|total| total > seen));
        kit::collect(screen, rows);
        Ok(())
    }
}

/// A domain as the service writes it: lower case, other scripts in their ASCII form.
fn plain_domain(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_end_matches('.');
    if raw.is_empty() || raw.len() > 1000 || raw.contains(|c: char| c.is_whitespace() || "/:@?#%[]\\".contains(c)) {
        return None;
    }
    let url = url::Url::parse(&format!("https://{raw}/")).ok()?;
    match url.host()? {
        url::Host::Domain(name) if name.contains('.') => Some(name.to_owned()),
        _ => None,
    }
}

fn answer(domain: &str, result: &str) -> Result<String, String> {
    match result {
        "available" => Ok(format!("{domain} is available")),
        "taken" => Ok(format!("{domain} is taken")),
        "invalidDomainName" => Err(format!("{domain} is not a valid domain name")),
        "tldNotSupported" => Err(format!("Spaceship does not offer the ending of {domain}")),
        _ => Err(format!("Spaceship could not check {domain}. Try again later.")),
    }
}

fn locked(domain: &Value) -> bool {
    array(&domain["eppStatuses"]).iter().any(|s| s == LOCKED)
}

/// Full control is over once the first grace period has ended.
fn manageable(domain: &Value) -> bool {
    matches!(text(domain, "lifecycleStatus"), "registered" | "grace1")
}

/// What to know about the life of a domain: a short tag and a sentence.
fn life(domain: &Value, now: chrono::DateTime<Utc>) -> Option<(&'static str, &'static str, String)> {
    let days = kit::when(text(domain, "expirationDate")).map(|t| (t - now).num_days());
    let within = |extra: i64| days.map(|d| format!(" in {} days", (d + extra).max(0))).unwrap_or_else(|| " soon".into());
    match text(domain, "lifecycleStatus") {
        "grace1" => Some(("Grace", "red", format!("It has expired and goes offline{}.", within(7)))),
        "grace2" => Some(("Grace", "red", format!("It has expired and is removed{}.", within(30)))),
        "redemption" => Some(("Redemption", "red", "It has expired and is removed soon.".into())),
        "creating" => Some(("Creating", "yellow", "It is being registered.".into())),
        "registered" => days.filter(|d| *d <= 30).map(|d| ("Expiring", "yellow", format!("It expires in {} days.", d.max(0)))),
        _ => None,
    }
}

/// The content of a record, whichever type it has.
fn content(record: &Value) -> String {
    let part = |key: &str| show(&record[key]);
    let join = |keys: &[&str]| keys.iter().map(|k| part(k)).filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" ");
    match text(record, "type") {
        "A" | "AAAA" => part("address"),
        "ALIAS" => part("aliasName"),
        "CNAME" => part("cname"),
        "MX" => join(&["preference", "exchange"]),
        "NS" => part("nameserver"),
        "PTR" => part("pointer"),
        "CAA" => join(&["flag", "tag", "value"]),
        "SRV" => join(&["service", "protocol", "priority", "weight", "port", "target"]),
        "HTTPS" | "SVCB" => join(&["port", "scheme", "svcPriority", "targetName", "svcParams"]),
        "TLSA" => join(&["port", "protocol", "usage", "selector", "matching", "associationData"]),
        _ => part("value"),
    }
}

/// The part of a record by which the service finds the one to delete.
fn identity(record: &Value) -> Value {
    let mut record = record.clone();
    if let Some(fields) = record.as_object_mut() {
        fields.retain(|name, _| name != "ttl" && name != "group");
    }
    record
}

/// The new record of the form, or what is wrong with it.
fn new_record(form: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let (kind, name, value) = (text(form, "type"), text(form, "name").trim(), text(form, "value").trim());
    let mut errors = vec![];
    if name.is_empty() || name.contains(char::is_whitespace) {
        errors.push(("name", "Enter a host such as www, or @ for the domain itself".to_owned()));
    }
    let life = text(form, "ttl");
    let life = LIVES.iter().find(|l| l.0 == life).and_then(|l| l.0.parse::<u32>().ok()).unwrap_or(1800);
    let mut record = json!({"type": kind, "name": name, "ttl": life});
    match kind {
        _ if value.is_empty() => errors.push(("value", "Enter a value".into())),
        "A" if value.parse::<std::net::Ipv4Addr>().is_err() => errors.push(("value", "Enter an IPv4 address such as 192.0.2.1".into())),
        "AAAA" if value.parse::<std::net::Ipv6Addr>().is_err() => errors.push(("value", "Enter an IPv6 address such as 2001:db8::1".into())),
        "A" | "AAAA" => record["address"] = json!(value),
        "CNAME" => record["cname"] = json!(value),
        "MX" => record["exchange"] = json!(value),
        "TXT" => record["value"] = json!(value),
        _ => errors.push(("type", "Choose a type".into())),
    }
    if kind == "MX" {
        match text(form, "preference").trim().parse::<u16>() {
            Ok(number) => record["preference"] = json!(number),
            Err(_) => errors.push(("preference", "Enter a whole number from 0 to 65535".into())),
        }
    }
    if errors.is_empty() { Ok(record) } else { Err(errors) }
}

struct Spaceship {
    preferences: Value,
}

impl Spaceship {
    fn draw_domains(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let details = screen["details"] == true;
        let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "put", json!({"details": !details}));
        kit::key(view, "d");
        let mut children = vec![];
        for domain in array(&screen["rows"]) {
            let name = text(domain, "name");
            let to = |screen: &str| json!({"name": screen, "domain": domain});
            let mut actions = vec![];
            if manageable(domain) {
                actions.push(view.action("Manage DNS Records", "push", to("records")));
                actions.push(view.action("Change Nameservers", "push", to("nameservers")));
            }
            actions.push(toggle.clone());
            if let Some(url) = web::safe_link(&format!("https://{name}")) {
                actions.push(view.action(&format!("Go to {name}"), "open", url));
            }
            actions.push(view.action("Get Auth Code", "push", to("auth-code")));
            let lock = json!({"domain": name, "lock": !locked(domain)});
            actions.push(if locked(domain) { danger(view, "Unlock Domain", "lock", lock) } else { view.action("Lock Domain", "lock", lock) });
            actions.push(copy(view, "Copy Domain", name, "Domain copied"));
            actions.push(again.clone());
            let about = life(domain, Utc::now());
            let mut accessories: Vec<Value> = about.iter().map(|(label, color, _)| tag(*label, color)).collect();
            let private = domain["privacyProtection"]["level"] == "high";
            let until = kit::day(&domain["expirationDate"]);
            if !details {
                accessories.push(tag(if private { "Private" } else { "Public" }, "blue"));
                accessories.push(if locked(domain) { tag("Locked", "green") } else { tag("Unlocked", "red") });
                accessories.push(note(until.as_str()));
            }
            let unicode = text(domain, "unicodeName");
            let mut item = Row { id: name, title: name, subtitle: if unicode == name { "" } else { unicode }, icon: icon("globe", "blue"), accessories, keywords: vec![unicode.into()], actions }.build();
            if details {
                let hosts: Vec<String> = array(&domain["nameservers"]["hosts"]).iter().map(show).collect();
                aside(&mut item, &about.map(|a| a.2).unwrap_or_default(), &[
                    ("Registered", kit::day(&domain["registrationDate"])),
                    ("Expires", until),
                    ("Renews Itself", show(&domain["autoRenew"])),
                    ("Privacy", if private { "Private".into() } else { "Public".into() }),
                    ("Transfer Lock", if locked(domain) { "On".into() } else { "Off".into() }),
                    ("Nameservers", hosts.join(", ")),
                ]);
            }
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "No Domains", "Domains of your account appear here.", &[again]));
        }
        Page::new("Spaceship Domains", kit::list(children, json!({"isShowingDetail": any && details, "pagination": {"hasMore": screen["more"] == true}, "searchBarPlaceholder": "Search domains"})))
    }

    fn draw_records(screen: &Value, view: &mut View) -> Page {
        let (domain, name) = (&screen["domain"], text(&screen["domain"], "name"));
        let again = refresh(view);
        let add = view.action("Add DNS Record", "push", json!({"name": "record-form", "domain": domain}));
        kit::key(view, "n");
        let elsewhere = domain["nameservers"]["provider"] == "custom";
        let mut rows = vec![];
        for (index, record) in array(&screen["rows"]).iter().enumerate() {
            let (kind, host, value) = (text(record, "type"), text(record, "name"), content(record));
            let full = if host == "@" { name.to_owned() } else { format!("{host}.{name}") };
            let actions = vec![
                copy(view, "Copy Value", &value, "Value copied"),
                add.clone(),
                again.clone(),
                danger(view, "Delete DNS Record", "record-delete", json!({"record": identity(record), "title": format!("the {kind} record of {full}"), "value": value})),
            ];
            let life = record["ttl"].as_u64().map(|t| if t % 60 == 0 { format!("{} min", t / 60) } else { format!("{t} s") }).unwrap_or_default();
            let short: String = value.chars().take(80).collect();
            rows.push(Row { id: &index.to_string(), title: host, subtitle: &format!(".{name}"), icon: icon("network", "blue"), accessories: vec![note(short), note(life), tag(kind, "blue")], keywords: vec![kind.into(), full], actions }.build());
        }
        let children = if rows.is_empty() {
            let about = if elsewhere { "The domain uses nameservers of another provider." } else { "This domain has no records." };
            vec![ui::empty("List.EmptyView", "No DNS Records", about, &[add, again])]
        } else {
            vec![ui::section(if elsewhere { "Not in use: the nameservers belong to another provider" } else { "Active Records" }, rows)]
        };
        Page::new(format!("DNS Records of {name}"), kit::list(children, json!({"pagination": {"hasMore": screen["more"] == true}, "searchBarPlaceholder": "Search records"})))
    }

    fn draw_record_form(screen: &Value, view: &mut View) -> Page {
        let types: Vec<Value> = ["A", "AAAA", "CNAME", "MX", "TXT"].iter().map(|t| json!([t, t])).collect();
        let lives: Vec<Value> = LIVES.iter().map(|(seconds, label)| json!([seconds, label])).collect();
        let fields = vec![
            kit::describe("Domain", text(&screen["domain"], "name")),
            kit::field("Dropdown", "type", "Type", screen, json!("A"), json!({"options": types})),
            kit::field("TextField", "name", "Host", screen, json!(""), json!({"placeholder": "@", "required": true, "info": "@ is the domain itself; www stands for www and the domain."})),
            kit::field("TextField", "value", "Value", screen, json!(""), json!({"placeholder": "Address, host name or text", "required": true})),
            kit::field("TextField", "preference", "Preference", screen, json!(""), json!({"placeholder": "Only for MX, such as 10"})),
            kit::field("Dropdown", "ttl", "Time to Live", screen, json!("1800"), json!({"options": lives, "info": "How long others may remember the record."})),
            kit::field("Checkbox", "force", "Conflicts", screen, json!(false), json!({"label": "Save even if it conflicts with other records"})),
        ];
        let actions = vec![view.submit("Add DNS Record", "record-add", Value::Null)];
        Page::new("Add DNS Record", kit::form(fields, actions))
    }

    fn draw_nameservers(screen: &Value, view: &mut View) -> Page {
        let servers = &screen["domain"]["nameservers"];
        let custom = servers["provider"] == "custom";
        let hosts: Vec<String> = array(&servers["hosts"]).iter().filter(|_| custom).map(show).collect();
        let fields = vec![
            kit::describe("Domain", text(&screen["domain"], "name")),
            kit::field("Dropdown", "provider", "Provider", screen, json!(if custom { "custom" } else { "basic" }), json!({"options": [["basic", "Spaceship nameservers"], ["custom", "Custom nameservers"]]})),
            kit::field("TextArea", "hosts", "Custom Nameservers", screen, json!(hosts.join("\n")), json!({"placeholder": "ns1.example.com\nns2.example.com", "info": "One per line, 2 to 12. Not used with Spaceship nameservers."})),
            kit::describe("Spaceship", BASIC_HOSTS),
        ];
        let actions = vec![view.submit("Save Nameservers", "nameservers", Value::Null)];
        Page::new("Change Nameservers", kit::form(fields, actions))
    }

    async fn change_nameservers(ctx: &ExtensionContext, client: &Client, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (form, domain) = (&payload["formValues"], text(&screen["domain"], "name").to_owned());
        let mut body = json!({"provider": "basic"});
        let mut about = BASIC_HOSTS.to_owned();
        if form["provider"] == "custom" {
            let hosts: Vec<Option<String>> = text(form, "hosts").split(|c: char| c.is_whitespace() || c == ',').filter(|h| !h.is_empty()).map(plain_domain).collect();
            let hosts: Option<Vec<String>> = hosts.into_iter().collect();
            let Some(hosts) = hosts.filter(|h| (2..=12).contains(&h.len())) else {
                return Err(kit::invalid(screen, payload, &[("hosts", "Enter 2 to 12 host names, one per line".into())]));
            };
            about = hosts.join(", ");
            body = json!({"provider": "custom", "hosts": hosts});
        }
        kit::typed(screen, payload);
        let message = format!("New nameservers: {about}\n\nWrong nameservers take the website and mail of the domain offline.");
        if !kit::confirm(ctx, &format!("Change the nameservers of {domain}?"), &message, "Change").await? {
            return Ok(After::Stay);
        }
        client.send(Method::PUT, &format!("domains/{}/nameservers", enc(&domain)), body).await?;
        Ok(After::Done("Nameservers Changed".into(), domain))
    }
}

impl App for Spaceship {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "domains", "details": false})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let client = Client::new(&self.preferences)?;
        let domain = enc(text(&screen["domain"], "name"));
        match text(screen, "name") {
            "domains" => client.page("domains", screen).await?,
            "records" => client.page(&format!("dns/records/{domain}"), screen).await?,
            "auth-code" => screen["code"] = client.get(&format!("domains/{domain}/transfer/auth-code")).await?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "records" => Self::draw_records(screen, view),
            "record-form" => Self::draw_record_form(screen, view),
            "nameservers" => Self::draw_nameservers(screen, view),
            "auth-code" => {
                let (domain, code) = (text(&screen["domain"], "name"), text(&screen["code"], "authCode"));
                let actions = vec![copy(view, "Copy Auth Code", code, "Auth code copied"), refresh(view)];
                let markdown = format!("# {}\n\n{}\n\nWhoever has this code can move the domain to another provider while it is unlocked.", ui::escape_markdown(domain), kit::code(code, 1000));
                let until = kit::stamp(&screen["code"]["expires"]);
                Page::new("Auth Code", kit::detail(&markdown, &[("Expires", if until.is_empty() { "Not stated".into() } else { until })], actions))
            }
            _ => Self::draw_domains(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let client = Client::new(&self.preferences)?;
        match verb {
            "lock" => {
                let (domain, lock) = (text(&data, "domain"), data["lock"] == true);
                if !lock && !kit::confirm(ctx, &format!("Unlock {domain}?"), "An unlocked domain can be moved to another provider by anyone who has its auth code.", "Unlock").await? {
                    return Ok(After::Stay);
                }
                client.send(Method::PUT, &format!("domains/{}/transfer/lock", enc(domain)), json!({"isLocked": lock})).await?;
                Ok(After::Changed(if lock { "Domain Locked" } else { "Domain Unlocked" }.into(), domain.into()))
            }
            "record-add" => {
                let form = &payload["formValues"];
                let record = new_record(form).map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                let (domain, force) = (text(&screen["domain"], "name").to_owned(), kit::ticked(form, "force"));
                let about = format!("{} {}\n\nConflicting records may be replaced.", text(&record, "type"), content(&record));
                if force && !kit::confirm(ctx, &format!("Save this record of {domain} despite conflicts?"), &about, "Save").await? {
                    return Ok(After::Stay);
                }
                let done = format!("{} {}", text(&record, "type"), text(&record, "name"));
                client.send(Method::PUT, &format!("dns/records/{}", enc(&domain)), json!({"force": force, "items": [record]})).await?;
                Ok(After::Done("DNS Record Added".into(), done))
            }
            "record-delete" => {
                let title = text(&data, "title");
                let about = format!("{}\n\nServices that need this record stop working.", ui::bounded(text(&data, "value"), 500));
                if !kit::confirm(ctx, &format!("Delete {title}?"), &about, "Delete").await? {
                    return Ok(After::Stay);
                }
                client.send(Method::DELETE, &format!("dns/records/{}", enc(text(&screen["domain"], "name"))), json!([data["record"]])).await?;
                Ok(After::Changed("DNS Record Deleted".into(), title.into()))
            }
            "nameservers" => Self::change_nameservers(ctx, &client, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

async fn check(payload: &Value) -> Result<String, Fault> {
    let client = Client::new(&payload["preferences"])?;
    let raw = text(&payload["argumentValues"], "domain");
    let domain = plain_domain(raw).ok_or("Enter a domain such as example.com")?;
    let result = client.get(&format!("domains/{}/available", enc(&domain))).await?;
    Ok(answer(&ui::clean_line(raw, 200), text(&result, "result"))?)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "check-domain-availability" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return check(payload).await.map(|said| sdk::no_view(&said)).map_err(|fault| fault.message);
    }
    kit::serve(&Spaceship { preferences: payload["preferences"].clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_written_plainly() {
        assert_eq!(plain_domain(" Example.COM. ").as_deref(), Some("example.com"));
        assert_eq!(plain_domain("пример.рф").as_deref(), Some("xn--e1afmkfd.xn--p1ai"));
        for bad in ["", "example", "https://example.com", "a b.com", "user@example.com", "192.0.2.1", "example.com/path", "[::1]"] {
            assert_eq!(plain_domain(bad), None, "{bad}");
        }
        assert_eq!(plain_domain(&"я".repeat(2000)), None);
    }

    #[test]
    fn every_record_type_shows_its_content() {
        assert_eq!(content(&json!({"type": "MX", "exchange": "mx.example.com", "preference": 0})), "0 mx.example.com");
        assert_eq!(content(&json!({"type": "CNAME", "cname": "a.example.com"})), "a.example.com");
        assert_eq!(content(&json!({"type": "NEW", "value": "x"})), "x");
        assert_eq!(identity(&json!({"type": "A", "name": "@", "address": "1.1.1.1", "ttl": 60, "group": {"type": "custom"}})), json!({"type": "A", "name": "@", "address": "1.1.1.1"}));
    }

    #[test]
    fn a_new_record_is_checked_first() {
        let form = |kind: &str, value: &str, preference: &str| json!({"type": kind, "name": "@", "value": value, "ttl": "300", "preference": preference});
        assert_eq!(new_record(&form("A", "192.0.2.1", "")).unwrap(), json!({"type": "A", "name": "@", "ttl": 300, "address": "192.0.2.1"}));
        assert_eq!(new_record(&form("MX", "mx.example.com", "0")).unwrap()["preference"], 0);
        for (kind, value, preference, field) in [("A", "2001:db8::1", "", "value"), ("AAAA", "192.0.2.1", "", "value"), ("MX", "mx", "70000", "preference"), ("TXT", " ", "", "value"), ("SOA", "x", "", "type")] {
            assert_eq!(new_record(&form(kind, value, preference)).unwrap_err()[0].0, field);
        }
    }

    #[test]
    fn the_life_of_a_domain_is_told() {
        let now = kit::when("2026-01-10T00:00:00Z").unwrap();
        let domain = |status: &str, until: &str| json!({"lifecycleStatus": status, "expirationDate": until});
        assert_eq!(life(&domain("registered", "2027-01-01T00:00:00Z"), now), None);
        assert_eq!(life(&domain("registered", "2026-01-15T00:00:00Z"), now).unwrap().2, "It expires in 5 days.");
        assert_eq!(life(&domain("grace1", "2026-01-08T00:00:00Z"), now).unwrap().2, "It has expired and goes offline in 5 days.");
        assert_eq!(life(&domain("grace2", "bad"), now).unwrap().2, "It has expired and is removed soon.");
        assert!(manageable(&domain("grace1", "")) && !manageable(&domain("grace2", "")));
    }
}
