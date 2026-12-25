//! The domains of a team, domains that can be bought, and DNS records.
use super::api::{self, segment, team_page, Netlify};
use crate::kit::{self, array, field, given, id, number, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const ENDINGS: [&str; 5] = ["com", "org", "net", "dev", "io"];
const TYPES: [(&str, &str); 10] = [
    ("A", "Points to an IPv4 address."),
    ("AAAA", "Points to an IPv6 address."),
    ("ALIAS", "Points a name, also the domain itself, to another name."),
    ("CAA", "Says which authorities may issue certificates for the domain."),
    ("CNAME", "Makes a subdomain another name of a host."),
    ("MX", "Names the server that receives mail for the domain."),
    ("NS", "Hands a subdomain over to other name servers."),
    ("SPF", "Names the servers that may send mail for the domain."),
    ("SRV", "Says on which host and port a service runs."),
    ("TXT", "Holds text, often to prove who owns the domain."),
];

fn price(value: &Value) -> String {
    number(value).map(|n| format!("${n:.2}").trim_end_matches(".00").to_owned()).unwrap_or_default()
}

/// The tag of a domain and the sentence behind it.
fn standing(registration: &Value, now: chrono::DateTime<chrono::Utc>) -> (&'static str, &'static str, String) {
    if !registration.is_object() {
        return ("External", "secondarytext", "Registered with another company".into());
    }
    let ends = text(registration, "expires_at");
    if registration["auto_renew"] == true {
        let (day, cost) = (kit::moment(text(registration, "auto_renew_at"), kit::DAY), price(&registration["renewal_price"]));
        let mut line = "Renews by itself".to_owned();
        if !day.is_empty() {
            line.push_str(&format!(" on {day}"));
        }
        if !cost.is_empty() {
            line.push_str(&format!(" for {cost}"));
        }
        return ("Auto-Renew", "blue", line);
    }
    let day = kit::moment(ends, kit::DAY);
    if chrono::DateTime::parse_from_rfc3339(ends).is_ok_and(|end| end.with_timezone(&chrono::Utc) <= now) {
        return ("Expired", "red", format!("Expired on {day}"));
    }
    ("Expiring", "orange", if day.is_empty() { "Does not renew by itself".into() } else { format!("Ends on {day}") })
}

/// The names to look up for a query. Nothing for text that cannot be a domain.
fn candidates(query: &str) -> Vec<String> {
    let name: String = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    let name = name.trim_matches('.');
    let good = |label: &str| !label.is_empty() && label.chars().count() <= 63 && !label.starts_with('-') && !label.ends_with('-') && label.chars().all(|c| c.is_alphanumeric() || c == '-');
    if name.chars().count() < 2 || name.len() > 253 || !name.split('.').all(good) {
        return vec![];
    }
    if name.contains('.') { vec![name.to_owned()] } else { ENDINGS.iter().map(|ending| format!("{name}.{ending}")).collect() }
}

pub async fn load(netlify: &Netlify, team: &Value, screen: &mut Value) -> Result<(), Fault> {
    let slug = text(team, "slug").to_owned();
    if screen["searching"] != true || screen["rows"].is_null() {
        let mut rows: Vec<Value> = array(&netlify.get("/dns_zones", &[("account_slug", &slug)]).await?)
            .iter()
            .map(|raw| json!({"id": id(&raw["id"]), "name": text(raw, "name"), "team": text(raw, "account_name"), "slug": text(raw, "account_slug"), "registration": raw["domain"]}))
            .collect();
        rows.sort_by_key(|row| text(row, "name").to_lowercase());
        screen["rows"] = json!(rows);
    }
    (screen["offers"], screen["trouble"]) = (json!([]), Value::Null);
    let names = candidates(text(screen, "query"));
    let results = kit::fan_out(names, ENDINGS.len(), |name| {
        let (netlify, slug) = (netlify.clone(), slug.clone());
        async move {
            let answer = netlify.get("/domains-next/search", &[("account_id", &slug), ("domain", &name)]).await?;
            Ok::<Value, Fault>(json!({"name": name, "free": answer["available"] == true, "ours": answer["owned_by_account"] == true, "price": price(&answer["price"]), "renewal": price(&answer["renewal_price"])}))
        }
    })
    .await;
    let mut offers = vec![];
    let mut trouble = None;
    for result in results {
        match result {
            Ok(offer) => offers.push(offer),
            Err(fault) => trouble = Some(fault.message),
        }
    }
    // Some answers are better than none; the own domains stay usable in any case.
    screen["trouble"] = if offers.is_empty() { json!(trouble) } else { Value::Null };
    screen["offers"] = json!(offers);
    Ok(())
}

fn can_buy(team: &Value) -> bool {
    matches!(text(team, "role"), "Owner" | "Controller")
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let team = &screen["team"];
    let (own, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |row| format!("{} {}", text(row, "name"), text(row, "team")));
    let now = chrono::Utc::now();
    let mut rows: Vec<(String, Value)> = own
        .into_iter()
        .map(|row| {
            let name = text(row, "name");
            let (mark, color, line) = standing(&row["registration"], now);
            let ids = vec![
                view.action("Manage DNS Records", "push", kit::listing("dns", json!({"domain": row}))),
                view.action("Open in Netlify", "open", team_page(&json!({"slug": row["slug"]}), &format!("/dns/{}", segment(name)))),
                kit::copy(view, "Copy Domain", name, "Copied the domain"),
                kit::refresh(view),
            ];
            ("Your Domains".to_owned(), Row { id: text(row, "id"), title: name, subtitle: "", icon: kit::icon("globe", "blue"), accessories: vec![kit::note(line), tag(mark, color)], actions: ids }.build())
        })
        .collect();
    let trouble = text(screen, "trouble");
    if !trouble.is_empty() {
        rows.push(("New Domains".into(), Row { id: "trouble", title: "Could Not Look for New Domains", subtitle: trouble, icon: kit::icon("warning", "orange"), actions: vec![kit::refresh(view)], ..Row::default() }.build()));
    }
    for offer in array(&screen["offers"]).iter().filter(|offer| offer["ours"] != true) {
        let (name, free) = (text(offer, "name"), offer["free"] == true);
        let mut ids = vec![];
        if free && can_buy(team) {
            ids.push(view.action("Register Domain", "buy", offer.clone()));
        }
        ids.push(kit::copy(view, "Copy Domain", name, "Copied the domain"));
        let line = match text(offer, "renewal") { renewal if free && !renewal.is_empty() => format!("Renews for {renewal} a year"), _ => String::new() };
        let mark = match (free, text(offer, "price")) { (true, "") => "Available", (true, price) => price, _ => "Taken" };
        rows.push(("New Domains".into(), Row { id: &format!("new-{name}"), title: name, subtitle: "", icon: kit::icon("plus", if free { "green" } else { "secondarytext" }), accessories: vec![kit::note(line), tag(mark, if free { "green" } else { "secondarytext" })], actions: ids }.build()));
    }
    let mut children = kit::sections(rows);
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Domains", "Type a name to see whether you can register it for this team.", &[kit::refresh(view)]));
    }
    let mut root = kit::searchable(screen, "Search your domains or look for a new one", hidden, children);
    api::team_dropdown(view, screen, &mut root);
    Page::new("Domains", root)
}

pub async fn buy(netlify: &Netlify, ctx: &ExtensionContext, offer: &Value, screen: &Value) -> Result<After, Fault> {
    let team = &screen["team"];
    let (name, cost, renewal) = (text(offer, "name"), text(offer, "price"), text(offer, "renewal"));
    if cost.is_empty() {
        return Err(Fault::titled("No Price", "Netlify did not say what this domain costs. Register it on the web."));
    }
    let after = if renewal.is_empty() { String::new() } else { format!(" for {renewal}") };
    let message = format!("Netlify charges {cost} to the payment method of the team {}. The registration lasts one year and then renews by itself{after}, unless you turn that off.", text(team, "name"));
    if !kit::confirm(ctx, &format!("Register {name} for {cost}?"), &message, "Register and Pay").await? {
        return Ok(After::Stay);
    }
    netlify.send(Method::POST, "/domains-next", &[], json!({"domain": name, "account_id": team["slug"]})).await?;
    kit::changed("Registered the Domain", name)
}

// --- DNS records ---------------------------------------------------------------------------------

fn records_path(screen: &Value) -> String {
    format!("/dns_zones/{}/dns_records", segment(text(&screen["domain"], "id")))
}

pub async fn load_records(netlify: &Netlify, screen: &mut Value) -> Result<(), Fault> {
    let mut rows: Vec<Value> = array(&netlify.get(&records_path(screen), &[]).await?)
        .iter()
        .map(|raw| {
            json!({
                "id": id(&raw["id"]), "name": text(raw, "hostname"), "type": text(raw, "type"), "value": text(raw, "value"), "ttl": id(&raw["ttl"]), "priority": id(&raw["priority"]),
                "weight": id(&raw["weight"]), "port": id(&raw["port"]), "flag": id(&raw["flag"]), "tag": text(raw, "tag"), "managed": raw["managed"] == true,
            })
        })
        .collect();
    rows.sort_by_key(|row| (text(row, "type").to_owned(), text(row, "name").to_lowercase()));
    screen["rows"] = json!(rows);
    Ok(())
}

pub fn draw_records(screen: &Value, view: &mut View) -> Page {
    let domain = &screen["domain"];
    let new = json!({"kind": "new-record", "domain": domain});
    let filter = text(screen, "filter");
    let all = array(&screen["rows"]);
    let (rows, hidden) = kit::window(screen, all.iter().filter(|row| filter.is_empty() || row["type"] == filter), |row| ["name", "type", "value"].map(|key| text(row, key)).join("\n"));
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let ids = vec![
                kit::copy(view, "Copy Value", text(row, "value"), "Copied the value"),
                kit::copy(view, "Copy Name", text(row, "name"), "Copied the name"),
                view.action("New DNS Record", "push", new.clone()),
                view.action("Open in Netlify", "open", team_page(&json!({"slug": domain["slug"]}), &format!("/dns/{}", segment(text(domain, "name"))))),
                kit::danger(view, "Delete Record", "delete-record", row.clone()),
                kit::refresh(view),
            ];
            let mut item = Row { id: text(row, "id"), title: text(row, "name"), subtitle: "", icon: kit::icon("document", "blue"), accessories: vec![tag(text(row, "type"), "blue")], actions: ids }.build();
            let lifetime = match text(row, "ttl") { "" => String::new(), ttl => format!("{ttl} seconds") };
            let facts = [
                ("Value", text(row, "value").to_owned()), ("Type", text(row, "type").to_owned()), ("TTL", lifetime), ("Priority", text(row, "priority").to_owned()), ("Weight", text(row, "weight").to_owned()),
                ("Port", text(row, "port").to_owned()), ("Flag", text(row, "flag").to_owned()), ("Tag", text(row, "tag").to_owned()), ("Managed by Netlify", if row["managed"] == true { "Yes".into() } else { "No".into() }),
            ];
            kit::aside(&mut item, "", &facts);
            item
        })
        .collect();
    if children.is_empty() {
        let ids = vec![view.action("New DNS Record", "push", new), kit::refresh(view)];
        children.push(kit::nothing(screen, "No DNS Records", "This domain has no records yet.", &ids));
    }
    let mut root = kit::searchable(screen, "Search by name, type or value", hidden, children);
    root["props"]["isShowingDetail"] = json!(true);
    let mut kinds: Vec<&str> = all.iter().map(|row| text(row, "type")).filter(|kind| !kind.is_empty()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    root["props"]["searchBarAccessory"] = view.dropdown("Type", filter, "filter", [("", "All Types")].into_iter().chain(kinds.into_iter().map(|kind| (kind, kind))));
    Page::new(format!("DNS: {}", text(domain, "name")), root)
}

pub async fn delete_record(netlify: &Netlify, ctx: &ExtensionContext, row: &Value, screen: &Value) -> Result<After, Fault> {
    let (kind, name) = (text(row, "type"), text(row, "name"));
    let mut message = format!("{name} = {}\n\nWhatever depends on this record stops working. This cannot be undone.", ui::clean_line(text(row, "value"), 300));
    if row["managed"] == true {
        message.push_str(" Netlify made this record for one of your sites.");
    }
    if !kit::confirm(ctx, &format!("Delete the {kind} record of {name}?"), &message, "Delete Record").await? {
        return Ok(After::Stay);
    }
    netlify.send(Method::DELETE, &format!("{}/{}", records_path(screen), segment(text(row, "id"))), &[], Value::Null).await?;
    kit::changed("Deleted the Record", format!("{kind} {name}"))
}

pub fn draw_form(screen: &Value, view: &mut View) -> Page {
    let domain = text(&screen["domain"], "name");
    let kind = match text(screen, "type") { "" => "A", kind => kind };
    let pick = view.callback("record-type", Value::Null);
    let options: Vec<Value> = TYPES.iter().map(|(name, _)| json!([name, name])).collect();
    let line = |id: &str, title: &str, hint: &str| field("TextField", id, title, screen, json!(""), json!({"required": true, "placeholder": hint}));
    let mut fields = vec![
        kit::describe("Domain", domain),
        field("Dropdown", "type", "Type", screen, json!(kind), json!({"value": kind, "actionId": pick, "options": options})),
        kit::describe("", TYPES.iter().find(|(name, _)| *name == kind).map_or("", |(_, about)| about)),
        field("TextField", "hostname", "Name", screen, json!(if kind == "CNAME" { "" } else { "@" }), json!({"required": true, "placeholder": "www", "info": format!("A subdomain such as www. The domain is added by itself; @ stands for {domain}.")})),
    ];
    if kind == "SRV" {
        fields.extend([line("service", "Service", "sip"), line("protocol", "Protocol", "tcp")]);
    }
    if matches!(kind, "MX" | "SRV") {
        fields.push(line("priority", "Priority", "10. The lowest number is tried first"));
    }
    if kind == "SRV" {
        fields.extend([line("weight", "Weight", "5. A higher number is chosen more often"), line("port", "Port", "5060")]);
    }
    if kind == "CAA" {
        fields.extend([line("flag", "Flag", "0"), line("tag", "Tag", "issue, issuewild, issuemail or iodef")]);
    }
    let (title, hint) = match kind {
        "A" => ("Address", "203.0.113.10"),
        "AAAA" => ("Address", "2001:db8::1"),
        "SRV" => ("Target", "sip.example.com"),
        "MX" => ("Mail Server", "mail.example.com"),
        "CAA" => ("Value", "letsencrypt.org"),
        _ => ("Value", ""),
    };
    let area = if matches!(kind, "SPF" | "TXT") { "TextArea" } else { "TextField" };
    fields.push(field(area, "content", title, screen, json!(""), json!({"required": true, "placeholder": hint})));
    fields.push(field("TextField", "ttl", "TTL", screen, json!(""), json!({"placeholder": "3600 seconds if left empty", "info": "How many seconds others may remember the record."})));
    let ids = vec![view.submit("Create Record", "save-record", Value::Null)];
    Page::new("New DNS Record", kit::form(fields, ids))
}

fn whole(raw: &str, from: u64, to: u64) -> Result<u64, String> {
    raw.parse::<u64>().ok().filter(|n| (from..=to).contains(n)).ok_or_else(|| if to == u64::from(u32::MAX) { "Enter a whole number above 0".into() } else { format!("Enter a whole number from {from} to {to}") })
}

/// The body to send, or what is wrong with the form.
fn record(kind: &str, payload: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors: Vec<(&'static str, String)> = vec![];
    let mut required = |id: &'static str| {
        let value = given(payload, id);
        if value.is_empty() {
            errors.push((id, "Fill this in".into()));
        }
        value.to_owned()
    };
    let (name, value) = (required("hostname"), required("content"));
    let service = if kind == "SRV" { format!("_{}._{}", required("service").trim_start_matches('_'), required("protocol").trim_start_matches('_').to_lowercase()) } else { String::new() };
    let mark = if kind == "CAA" { required("tag") } else { String::new() };
    if kind == "CNAME" && name == "@" {
        errors.push(("hostname", "A CNAME needs a subdomain. Use ALIAS for the domain itself".into()));
    }
    let good = match kind {
        "A" => value.parse::<std::net::Ipv4Addr>().is_ok(),
        "AAAA" => value.parse::<std::net::Ipv6Addr>().is_ok(),
        _ => true,
    };
    if !good && !value.is_empty() {
        errors.push(("content", format!("This is not an {} address", if kind == "A" { "IPv4" } else { "IPv6" })));
    }
    let mut numbers = json!({"ttl": null, "priority": null, "weight": null, "port": null, "flag": null});
    let mut wanted: Vec<(&'static str, u64, u64)> = match kind {
        "MX" => vec![("priority", 0, 65535)],
        "SRV" => vec![("priority", 0, 65535), ("weight", 0, 65535), ("port", 0, 65535)],
        "CAA" => vec![("flag", 0, 255)],
        _ => vec![],
    };
    if !given(payload, "ttl").is_empty() {
        wanted.push(("ttl", 1, u64::from(u32::MAX)));
    }
    for (id, from, to) in wanted {
        match whole(given(payload, id), from, to) {
            Ok(n) => numbers[id] = json!(n),
            Err(error) => errors.push((id, error)),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let parts = [service.as_str(), if name == "@" { "" } else { &name }];
    let host = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(".");
    let mut body = numbers;
    (body["type"], body["hostname"], body["value"], body["tag"]) = (json!(kind), json!(host), json!(value), if mark.is_empty() { Value::Null } else { json!(mark) });
    Ok(body)
}

pub async fn save_record(netlify: &Netlify, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let kind = given(payload, "type").to_owned();
    if !TYPES.iter().any(|(name, _)| *name == kind) {
        return Err("Choose a type of record".into());
    }
    screen["type"] = json!(kind);
    let body = record(&kind, payload).map_err(|errors| kit::invalid(screen, payload, &errors))?;
    kit::typed(screen, payload);
    netlify.send(Method::POST, &records_path(screen), &[], body).await?;
    kit::done("Created the Record", format!("It can take a while until everybody sees the {kind} record"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_becomes_domains_to_look_up() {
        assert_eq!(candidates(" My Shop ")[..2], ["myshop.com", "myshop.org"]);
        assert_eq!((candidates("Shop.io"), candidates("пример.рф.")), (vec!["shop.io".to_owned()], vec!["пример.рф".to_owned()]));
        for wrong in ["", "a", "a..b", "-ab", "ab-", "a/b", "x@y.com", &"a".repeat(64)] {
            assert!(candidates(wrong).is_empty(), "{wrong}");
        }
    }

    #[test]
    fn domains_say_when_they_end() {
        let now = chrono::Utc::now();
        let of = |raw: Value| standing(&raw, now).0;
        assert_eq!((of(Value::Null), of(json!({"auto_renew": true})), of(json!({"expires_at": "2020-01-01T00:00:00Z"})), of(json!({"expires_at": "2999-01-01T00:00:00Z"})), of(json!({}))), ("External", "Auto-Renew", "Expired", "Expiring", "Expiring"));
        assert!(standing(&json!({"auto_renew": true, "renewal_price": "14.99"}), now).2.ends_with("for $14.99"));
        assert_eq!((price(&json!("12.00")), price(&json!(9.5)), price(&Value::Null)), ("$12".into(), "$9.50".into(), String::new()));
    }

    #[test]
    fn records_are_checked_before_they_are_sent() {
        let form = |values: Value| json!({"formValues": values});
        let srv = record("SRV", &form(json!({"hostname": "@", "content": "sip.a.example", "service": "sip", "protocol": "TCP", "priority": "1", "weight": "2", "port": "5060", "ttl": "60"}))).unwrap();
        assert_eq!(srv, json!({"type": "SRV", "hostname": "_sip._tcp", "value": "sip.a.example", "ttl": 60, "priority": 1, "weight": 2, "port": 5060, "flag": null, "tag": null}));
        assert_eq!(record("A", &form(json!({"hostname": "@", "content": "10.0.0.1"}))).unwrap()["hostname"], "");
        let wrong = |kind: &str, values: Value| record(kind, &form(values)).unwrap_err().into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(wrong("CNAME", json!({"hostname": "@", "content": "x"})), ["hostname"]);
        assert_eq!(wrong("CAA", json!({"hostname": "@", "content": "x", "flag": "256"})), ["tag", "flag"]);
        assert_eq!(wrong("MX", json!({"hostname": "@", "content": "x", "priority": "-1", "ttl": "0"})), ["priority", "ttl"]);
        assert_eq!(wrong("A", json!({"hostname": "a", "content": "ten"})), ["content"]);
        assert_eq!(wrong("SRV", json!({})), ["hostname", "content", "service", "protocol", "priority", "weight", "port"]);
    }
}
