//! Contacts, companies, deals, calls and messages of a HubSpot account.
use crate::{
    html,
    kit::{self, text, After, App, Fault, Page, Row, View},
};
use chrono::{DateTime, Local, TimeZone};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.hubapi.com";
const SERVICE: &str = "HubSpot";
const WHEN: &str = "%-d %b %Y, %H:%M";

struct Crm<'a> {
    token: &'a str,
    custom: Vec<String>,
    formats: Value,
}

/// One kind of record that can be searched.
struct Kind {
    path: &'static str,
    /// The last part of a record's address in HubSpot.
    link: &'static str,
    limit: u32,
    properties: &'static [&'static str],
}

const CONTACTS: Kind =
    Kind { path: "contacts", link: "contact", limit: 20, properties: &["firstname", "lastname", "email", "phone", "company", "createdate", "website"] };
const COMPANIES: Kind =
    Kind { path: "companies", link: "company", limit: 20, properties: &["name", "createdate", "domain", "hs_lastmodifieddate", "description", "industry"] };
const DEALS: Kind = Kind { path: "deals", link: "deal", limit: 100, properties: &["amount", "closedate", "createdate", "dealname", "dealstage", "pipeline"] };

fn kind(command: &str) -> Option<&'static Kind> {
    match command {
        "contacts" => Some(&CONTACTS),
        "companies" => Some(&COMPANIES),
        "deals" => Some(&DEALS),
        _ => None,
    }
}

/// Property names from the settings. Anything that cannot be a name is ignored.
fn names(raw: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for name in raw.split(',').map(|name| name.trim().to_lowercase()) {
        let valid = !name.is_empty() && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if valid && !COMPANIES.properties.contains(&name.as_str()) && !found.contains(&name) && found.len() < 50 {
            found.push(name);
        }
    }
    found
}

/// HubSpot writes times as text or as milliseconds.
fn time(raw: &str) -> String {
    if let Ok(milliseconds) = raw.trim().parse::<i64>() {
        return Local.timestamp_millis_opt(milliseconds).single().map(|at| at.format(WHEN).to_string()).unwrap_or_default();
    }
    if let Ok(day) = raw.trim().parse::<chrono::NaiveDate>() {
        return day.format("%-d %b %Y").to_string();
    }
    DateTime::parse_from_rfc3339(raw.trim()).map(|at| at.with_timezone(&Local).format(WHEN).to_string()).unwrap_or_default()
}

fn decimal(value: f64, places: usize) -> String {
    let scale = 10f64.powi(places as i32);
    let rounded = (value.abs() * scale).round() / scale;
    let whole = kit::grouped(rounded.trunc());
    let fraction = format!("{:.places$}", rounded.fract());
    let sign = if value < 0.0 && rounded > 0.0 { "-" } else { "" };
    format!("{sign}{whole}{}", fraction.get(1..).unwrap_or_default())
}

fn money(value: &str, currency: &str) -> String {
    match kit::number(&json!(value)) {
        Some(amount) => format!("{} {currency}", decimal(amount, 2)).trim_end().to_owned(),
        None => value.to_owned(),
    }
}

/// A custom property the way the settings ask for.
fn formatted(value: &str, rule: &str, currency: &str) -> String {
    let number = kit::number(&json!(value));
    let shown = match (rule, number) {
        ("currency", Some(_)) => money(value, currency),
        ("number", Some(number)) => decimal(number, if number.fract() == 0.0 { 0 } else { 2 }),
        ("percentage", Some(number)) => format!("{number}%"),
        ("date", _) => time(value),
        _ => String::new(),
    };
    if shown.is_empty() { value.to_owned() } else { shown }
}

fn number_only(phone: &str) -> String {
    phone.chars().filter(char::is_ascii_digit).collect()
}

fn mail_link(address: &str) -> Option<String> {
    let (name, host) = address.split_once('@')?;
    let plain = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-+'".contains(&b));
    (plain(name) && plain(host)).then(|| format!("mailto:{address}"))
}

fn website(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    if raw.is_empty() { None } else { tezbar_port_kit::web::safe_link(&full).filter(|link| link.contains('.')) }
}

impl Crm<'_> {
    async fn ask(&self, path: &str, body: Option<&Value>) -> Result<Value, Fault> {
        let url = format!("{API}{path}");
        let request = || body.map_or_else(|| Request::get(url.as_str()), |body| Request::post(url.as_str(), body.clone())).bearer(self.token);
        let reply = kit::read(request).await?;
        match reply.status {
            401 => Err(Fault::setup("Token Refused", "HubSpot did not accept the access token. Check it in the extension settings.", None)),
            403 => Err(Fault::setup("No Access", "The access token may not read this. Give the private app the read scopes for contacts, companies and deals in HubSpot.", None)),
            _ => kit::judge(reply, SERVICE),
        }
    }

    async fn search(&self, kind: &Kind, query: &str) -> Result<Vec<Value>, Fault> {
        let mut properties: Vec<&str> = kind.properties.to_vec();
        if kind.path == "companies" {
            properties.extend(self.custom.iter().map(String::as_str));
        }
        let path = format!("/crm/v3/objects/{}/search", kind.path);
        let mut body = json!({"limit": kind.limit, "properties": properties});
        if query.is_empty() {
            body["sorts"] = json!([{"propertyName": "createdate", "direction": "DESCENDING"}]);
        } else {
            body["query"] = json!(query);
        }
        let mut found = kit::array(&self.ask(&path, Some(&body)).await?["results"]).to_vec();
        if kind.path == "companies" && !query.is_empty() {
            // The ordinary search does not look into descriptions.
            let filter = json!({"propertyName": "description", "operator": "CONTAINS_TOKEN", "value": format!("*{query}*")});
            let body = json!({"limit": kind.limit, "properties": properties, "filterGroups": [{"filters": [filter]}]});
            for company in kit::array(&self.ask(&path, Some(&body)).await?["results"]) {
                if !found.iter().any(|known| known["id"] == company["id"]) {
                    found.push(company.clone());
                }
            }
        }
        found.truncate(kit::ROWS);
        Ok(found)
    }
}

impl App for Crm<'_> {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": payload["command"], "server": true, "query": "", "details": true})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.token.is_empty() {
            return Err(Fault::setup("Add Your HubSpot Token", "Create a private app in the HubSpot settings under Integrations and paste its access token in the extension settings.", None));
        }
        let command = text(screen, "kind").to_owned();
        let Some(kind) = kind(&command) else {
            if screen["searching"] == true && screen["records"].is_array() {
                return Ok(());
            }
            let path = if command == "calls" {
                "/crm/v3/objects/calls?limit=20&archived=false&properties=hs_timestamp,hs_call_body,hs_call_duration,hs_call_from_number,hs_call_to_number,hs_call_status,hs_call_title,hs_call_recording_url"
            } else {
                "/crm/v3/objects/communications?limit=20&archived=false&properties=hs_communication_channel_type,hs_communication_logged_from,hs_communication_body,hs_timestamp"
            };
            screen["records"] = self.ask(path, None).await?["results"].clone();
            return Ok(());
        };
        if !screen["portal"].is_object() {
            // The account is only needed for links and the currency, so a token without that scope is fine.
            screen["portal"] = match self.ask("/account-info/v3/details", None).await {
                Err(fault) if fault.title == "No Access" => json!({}),
                other => {
                    let details = other?;
                    json!({"domain": text(&details, "uiDomain"), "id": kit::id(&details["portalId"]), "currency": text(&details, "companyCurrency")})
                }
            };
        }
        let query = text(screen, "query").trim().to_owned();
        screen["records"] = json!(self.search(kind, &query).await?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let command = text(screen, "kind");
        let common = Common {
            details: screen["details"] == true,
            toggle: view.action(if screen["details"] == true { "Hide Details" } else { "Show Details" }, "toggle", Value::Null),
            refresh: kit::refresh(view),
            settings: view.action("Open Settings", "settings", Value::Null),
        };
        let (title, thing) = match command {
            "contacts" => ("Contacts", "contact"),
            "companies" => ("Companies", "company"),
            "deals" => ("Deals", "deal"),
            "calls" => ("Calls", "call"),
            _ => ("Communications", "message"),
        };
        let query = text(screen, "query");
        let rows: Vec<Value> = kit::array(&screen["records"])
            .iter()
            .map(|record| match command {
                "contacts" => contact(record, screen, view),
                "companies" => self.company(record, screen, view),
                "deals" => deal(record, screen, view),
                "calls" => call(record),
                _ => message(record),
            })
            .filter(|card| kind(command).is_some() || kit::matches(query, &[&card.title, &card.subtitle, &card.body]))
            .map(|card| card.build(&common))
            .collect();
        let count = rows.len();
        let children = if rows.is_empty() {
            let hint = if query.is_empty() { format!("HubSpot has no {thing} yet, or the token may not see it.") } else { format!("No {thing} fits this search.") };
            vec![ui::empty("List.EmptyView", &format!("No {title}"), &hint, &[common.refresh, common.settings])]
        } else {
            rows
        };
        let props = json!({"__hasServerSearch": true, "filtering": false, "isShowingDetail": common.details && count > 0, "searchBarPlaceholder": format!("Search {}", title.to_lowercase())});
        Page::new(title, kit::list(children, props))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "toggle" {
            screen["details"] = json!(screen["details"] != true);
        }
        Ok(After::Redraw)
    }
}

struct Common {
    details: bool,
    toggle: String,
    refresh: String,
    settings: String,
}

#[derive(Default)]
struct Card {
    id: String,
    title: String,
    subtitle: String,
    icon: Value,
    /// Shown at the right when the details are hidden.
    extras: Vec<String>,
    body: String,
    facts: Vec<(String, String)>,
    actions: Vec<String>,
}

impl Card {
    fn build(mut self, common: &Common) -> Value {
        // The main action of a record opens it. Without a link the first one shows the details.
        let place = self.actions.len().min(1);
        self.actions.insert(place, common.toggle.clone());
        self.actions.extend([common.refresh.clone(), common.settings.clone()]);
        let accessories = if common.details { vec![] } else { self.extras.iter().map(|extra| kit::note(ui::clean_line(extra, 80))).collect() };
        let mut item = Row { id: &self.id, title: &self.title, subtitle: &self.subtitle, icon: self.icon, accessories, actions: self.actions, ..Row::default() }.build();
        if common.details {
            let facts: Vec<(&str, String)> = self.facts.iter().map(|(name, value)| (name.as_str(), value.clone())).collect();
            kit::aside(&mut item, &self.body, &facts);
        }
        item
    }
}

/// A property as one line of text.
fn property(record: &Value, name: &str) -> String {
    kit::show(&record["properties"][name])
}

fn link(record: &Value, screen: &Value) -> Option<String> {
    let (portal, id) = (&screen["portal"], kit::id(&record["id"]));
    let (domain, account) = (text(portal, "domain"), text(portal, "id"));
    let kind = kind(text(screen, "kind"))?.link;
    let safe = domain.ends_with("hubspot.com") && account.bytes().chain(id.bytes()).all(|b| b.is_ascii_digit());
    (safe && !account.is_empty() && !id.is_empty()).then(|| format!("https://{domain}/contacts/{account}/{kind}/{id}"))
}

fn open_first(record: &Value, screen: &Value, view: &mut View) -> Vec<String> {
    link(record, screen).map(|link| view.action("Open in HubSpot", "open", link)).into_iter().collect()
}

fn fact(name: &str, value: impl Into<String>) -> (String, String) {
    (name.to_owned(), value.into())
}

fn contact(record: &Value, screen: &Value, view: &mut View) -> Card {
    let get = |name: &str| property(record, name);
    let (email, phone, company, site) = (get("email"), get("phone"), get("company"), get("website"));
    let name = format!("{} {}", get("firstname"), get("lastname")).trim().to_owned();
    let mut actions = open_first(record, screen, view);
    let digits = number_only(&phone);
    if !digits.is_empty() {
        let plus = if phone.trim_start().starts_with('+') { "+" } else { "" };
        actions.push(view.action("Call", "launch", format!("tel:{plus}{digits}")));
        actions.push(view.action("Write on WhatsApp", "open", format!("https://wa.me/{digits}")));
        actions.push(kit::copy(view, "Copy Phone Number", &phone, "Copied the phone number"));
    }
    if let Some(link) = mail_link(&email) {
        actions.push(view.action("Write Email", "launch", link));
    }
    if !email.is_empty() {
        actions.push(kit::copy(view, "Copy Email", &email, "Copied the email address"));
    }
    if let Some(link) = website(&site) {
        actions.push(view.action("Open Website", "open", link));
    }
    let title = [&name, &email, &phone].into_iter().find(|part| !part.is_empty()).cloned().unwrap_or_else(|| "Unnamed Contact".into());
    Card {
        id: kit::id(&record["id"]),
        title,
        subtitle: company.clone(),
        icon: kit::icon("person", "blue"),
        extras: vec![email.clone(), phone.clone()],
        facts: vec![
            fact("Name", name), fact("Email", email), fact("Phone", phone), fact("Company", company), fact("Website", site),
            fact("Created", time(&get("createdate"))),
        ],
        actions,
        ..Card::default()
    }
}

impl Crm<'_> {
    fn company(&self, record: &Value, screen: &Value, view: &mut View) -> Card {
        let get = |name: &str| property(record, name);
        let (name, domain, about, industry) = (get("name"), get("domain"), get("description"), get("industry"));
        let currency = text(&screen["portal"], "currency");
        let currency = if currency.is_empty() { "USD" } else { currency };
        let industry = kit::title_case(&industry);
        let mut actions = open_first(record, screen, view);
        if let Some(link) = website(&domain) {
            actions.push(view.action("Open Website", "open", link));
            actions.push(kit::copy(view, "Copy Domain", &domain, "Copied the domain"));
        }
        let mut facts = vec![
            fact("Name", name.as_str()), fact("Domain", domain.as_str()), fact("Industry", industry.as_str()), fact("Description", about.as_str()),
            fact("Created", time(&get("createdate"))), fact("Changed", time(&get("hs_lastmodifieddate"))),
        ];
        for property in &self.custom {
            facts.push(fact(&kit::title_case(property), formatted(&get(property), text(&self.formats, property), currency)));
        }
        Card {
            id: kit::id(&record["id"]),
            title: if name.is_empty() { domain.clone() } else { name },
            subtitle: industry,
            icon: kit::icon("building", "orange"),
            extras: vec![domain, about],
            facts,
            actions,
            ..Card::default()
        }
    }
}

fn deal(record: &Value, screen: &Value, view: &mut View) -> Card {
    let get = |name: &str| property(record, name);
    let amount = get("amount");
    let amount = if amount.is_empty() { amount } else { money(&amount, text(&screen["portal"], "currency")) };
    // HubSpot names its own stages, and numbers the ones the account added.
    let (stage, created) = (get("dealstage"), time(&get("createdate")));
    Card {
        id: kit::id(&record["id"]),
        title: get("dealname"),
        subtitle: amount.clone(),
        icon: kit::icon("coins", "green"),
        extras: vec![stage.clone(), created.clone()],
        facts: vec![
            fact("Name", get("dealname")), fact("Amount", amount), fact("Stage", stage), fact("Pipeline", get("pipeline")),
            fact("Close Date", time(&get("closedate"))), fact("Created", created),
        ],
        actions: open_first(record, screen, view),
        ..Card::default()
    }
}

fn length(milliseconds: &str) -> String {
    let seconds = kit::number(&json!(milliseconds)).map_or(0, |ms| (ms / 1000.0).round() as i64);
    if seconds > 0 { format!("{}:{:02}", seconds / 60, seconds % 60) } else { String::new() }
}

fn call(record: &Value) -> Card {
    let get = |name: &str| property(record, name);
    let (title, status, at, to) = (get("hs_call_title"), kit::title_case(&get("hs_call_status")), time(&get("hs_timestamp")), get("hs_call_to_number"));
    Card {
        id: kit::id(&record["id"]),
        title: if title.is_empty() { "Call".into() } else { title.clone() },
        subtitle: to.clone(),
        icon: kit::icon("phone", "blue"),
        extras: vec![status.clone(), at.clone()],
        body: html::markdown(text(&record["properties"], "hs_call_body")),
        facts: vec![
            fact("Title", title), fact("Status", status), fact("Time", at), fact("Length", length(&get("hs_call_duration"))),
            fact("From Number", get("hs_call_from_number")), fact("To Number", to),
        ],
        ..Card::default()
    }
}

fn message(record: &Value) -> Card {
    let get = |name: &str| property(record, name);
    let (channel, from) = (kit::title_case(&get("hs_communication_channel_type")), get("hs_communication_logged_from"));
    let at = time(&[get("hs_timestamp"), get("hs_lastmodifieddate"), get("hs_createdate")].into_iter().find(|raw| !raw.is_empty()).unwrap_or_default());
    Card {
        id: kit::id(&record["id"]),
        title: if channel.is_empty() { "Message".into() } else { channel.clone() },
        subtitle: if from.is_empty() { String::new() } else { format!("Logged from {from}") },
        icon: kit::icon("message", "blue"),
        extras: vec![at.clone()],
        body: html::markdown(text(&record["properties"], "hs_communication_body")),
        facts: vec![fact("Channel", channel), fact("Logged From", from), fact("Time", at)],
        ..Card::default()
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let rules = text(preferences, "propertyFormatting").trim();
    let formats = serde_json::from_str::<Value>(if rules.is_empty() { "{}" } else { rules }).ok().filter(Value::is_object);
    let Some(formats) = formats else {
        return match op {
            "extension:run-command" => Err("Property Formatting Rules in the extension settings is not a JSON object. Example: {\"monthly_tpv\": \"currency\"}".into()),
            _ => Ok(sdk::unchanged()),
        };
    };
    let app = Crm { token: text(preferences, "accessToken").trim(), custom: names(text(preferences, "customCompanyProperties")), formats };
    let mut payload = payload.clone();
    payload["command"] = json!(command);
    kit::serve(&app, ctx, op, &payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_follow_the_rules() {
        let show = |value: &str, rule: &str| formatted(value, rule, "EUR");
        assert_eq!(show("1234567.891", "currency"), "1,234,567.89 EUR");
        assert_eq!(show("-0.5", "currency"), "-0.50 EUR");
        assert_eq!((show("1234", "number"), show("12.5", "number"), show("40", "percentage")), ("1,234".into(), "12.50".into(), "40%".into()));
        assert_eq!((show("мир 😀", "currency"), show("x", "date"), show("x", "other")), ("мир 😀".into(), "x".into(), "x".into()));
        assert_eq!(decimal(999.999, 2), "1,000.00");
        assert_eq!(decimal(-0.001, 2), "0.00");
    }

    #[test]
    fn property_names_are_cleaned() {
        assert_eq!(names(" annual_revenue, Name,,x-y,annual_revenue, Тест ,b"), ["annual_revenue", "b"]);
    }

    #[test]
    fn times_come_in_three_forms() {
        assert_eq!(time("2026-02-03"), "3 Feb 2026");
        assert!(time("1767225600000").contains("202") && time("2026-06-10T10:00:00Z").contains("Jun 2026"));
        assert_eq!((time(""), time("скоро"), length("65400"), length("x")), (String::new(), String::new(), "1:05".into(), String::new()));
    }

    #[test]
    fn links_are_safe() {
        assert_eq!(mail_link("a.b@example.com").as_deref(), Some("mailto:a.b@example.com"));
        for bad in ["", "a", "a@b?cc=c@d.example", "a b@c.example", "@c"] {
            assert!(mail_link(bad).is_none(), "{bad}");
        }
        assert_eq!(website("shop.example").as_deref(), Some("https://shop.example/"));
        assert!(website("").is_none() && website("javascript:alert(1)").is_none());
        let screen = |domain: &str| json!({"kind": "deals", "portal": {"domain": domain, "id": "7"}});
        assert_eq!(link(&json!({"id": "5"}), &screen("app.hubspot.com")).unwrap(), "https://app.hubspot.com/contacts/7/deal/5");
        assert!(link(&json!({"id": "5"}), &screen("evil.example")).is_none() && link(&json!({"id": "../x"}), &screen("app.hubspot.com")).is_none());
    }
}
