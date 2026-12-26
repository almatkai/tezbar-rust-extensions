//! Domains, aliases, logs and SMTP accounts of ImprovMX, a service that forwards mail.
//!
//! Everything that is created is requested once. After a failure the user decides what happens.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};

const SERVICE: &str = "ImprovMX";
const API: &str = "https://api.improvmx.com/v3";
const KEYS: (&str, &str) = ("Open ImprovMX API Page", "https://app.improvmx.com/api");
const UPGRADE: (&str, &str) = ("Upgrade Account", "https://app.improvmx.com/account/payment");
/// What can happen to a message, each with its colour.
const STATES: [(&str, &str); 5] = [("QUEUED", "blue"), ("REFUSED", "red"), ("DELIVERED", "green"), ("SOFT-BOUNCE", "orange"), ("HARD-BOUNCE", "red")];

struct Improv {
    login: String,
}

fn judge(reply: &Reply) -> Result<Value, Fault> {
    if reply.ok() {
        return reply.json().ok().filter(Value::is_object).ok_or_else(|| kit::unreadable(SERVICE));
    }
    let answer = reply.json().unwrap_or_default();
    if reply.status == 401 || answer["code"] == 401 {
        return Err(Fault::setup("Invalid API Token", "ImprovMX did not accept the API token in the extension settings.").link(KEYS.0, KEYS.1));
    }
    let known = kit::refused(reply.status, SERVICE);
    let fields = answer["errors"].as_object().and_then(|fields| fields.values().flat_map(kit::array).next());
    let said = kit::show(fields.unwrap_or(&answer["error"]));
    if said.is_empty() || reply.status >= 500 {
        return Err(known);
    }
    let fault = Fault { title: "ImprovMX Refused This".into(), message: said, ..known };
    Err(if fault.message.starts_with("Your account is limited to") { fault.link(UPGRADE.0, UPGRADE.1) } else { fault })
}

impl Improv {
    fn new(preferences: &Value) -> Result<Self, Fault> {
        let missing = || Fault::setup("API Token Needed", "Copy your API token from ImprovMX into the extension settings.").link(KEYS.0, KEYS.1);
        let token = kit::setting(preferences, "api_token").filter(|token| kit::printable(token)).ok_or_else(missing)?;
        Ok(Self { login: format!("Basic {}", STANDARD.encode(format!("api:{token}"))) })
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let url = format!("{API}/{path}");
        judge(&kit::read(|| Request::get(url.as_str()).header("authorization", self.login.as_str())).await?)
    }

    /// One page of a list, and whether another follows.
    async fn page(&self, path: &str, name: &str, page: u64) -> Result<(Vec<Value>, bool), Fault> {
        let answer = self.get(&format!("{path}?page={page}")).await?;
        let number = |name: &str| answer[name].as_u64().unwrap_or(0);
        let more = page.saturating_mul(number("limit")) < number("total");
        Ok((kit::rows(&answer[name], SERVICE)?, more))
    }

    async fn domains(&self) -> Result<Vec<Value>, Fault> {
        let mut out = vec![];
        for page in 1..=10 {
            let (rows, more) = self.page("domains", "domains", page).await?;
            out.extend(rows.iter().filter_map(domain));
            if !more {
                break;
            }
        }
        Ok(out)
    }

    async fn account(&self) -> Result<Value, Fault> {
        Ok(self.get("account").await?["account"].clone())
    }

    async fn create(&self, path: &str, body: Value) -> Result<Value, Fault> {
        let request = Request::new(Method::POST, format!("{API}/{path}")).header("authorization", self.login.as_str()).body(Body::Json(body)).timeout(20);
        let unsure = |error| Fault::titled("No Answer", format!("{error}. Look at your ImprovMX account before you try again."));
        judge(&request.send().await.map_err(unsure)?)
    }

    async fn add_domain(&self, raw: &str) -> Result<String, Fault> {
        let name = raw.trim();
        if !domain_name(name) {
            return Err(Fault::titled("Invalid Domain", "Write a domain such as example.org."));
        }
        let made = self.create("domains", json!({"domain": name})).await?;
        let shown = kit::show(&made["domain"]["display"]);
        Ok(format!("{} added", if shown.is_empty() { name } else { &shown }))
    }

    /// Creates an alias that forwards to `forward`, and returns its whole address.
    async fn add_alias(&self, domain: &Value, alias: &str, forward: &str) -> Result<String, Fault> {
        let path = format!("domains/{}/aliases", sdk::encode_component(text(domain, "domain")));
        let made = self.create(&path, json!({"alias": alias, "forward": forward})).await?;
        let made = kit::show(&made["alias"]["alias"]);
        Ok(format!("{}@{}", if made.is_empty() { alias } else { &made }, text(domain, "name")))
    }

    /// An alias that says nothing about its owner, for the address of the account. It is copied.
    async fn mask(&self, ctx: &ExtensionContext, domain: &Value) -> Result<String, Fault> {
        usable(domain)?;
        let mail = kit::show(&self.account().await?["email"]);
        if mail.is_empty() {
            return Err(kit::unreadable(SERVICE));
        }
        let alias = kit::random_text("abcdefghijklmnopqrstuvwxyz0123456789", 22)?;
        let address = self.add_alias(domain, &alias, &mail).await?;
        Ok(kit::copied(ctx, &format!("{address} created"), &address).await)
    }
}

/// Labels of letters, digits and single hyphens, and an ending of letters.
fn domain_name(name: &str) -> bool {
    let label = |label: &str| label.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()));
    name.len() <= 253 && name.rsplit_once('.').is_some_and(|(front, end)| end.len() >= 2 && end.bytes().all(|b| b.is_ascii_alphabetic()) && front.split('.').all(label))
}

// ---------------------------------------------------------------- what is kept of the answers

/// `domain` is the name in requests, `name` the one people read. They differ for other alphabets.
fn domain(raw: &Value) -> Option<Value> {
    let [name, shown] = ["domain", "display"].map(|key| kit::show(&raw[key]));
    let name = if name.is_empty() { shown.clone() } else { name };
    if name.is_empty() {
        return None;
    }
    let active = raw["active"] == true;
    Some(json!({"domain": name, "name": if shown.is_empty() { &name } else { &shown }, "active": active, "ready": active && raw["banned"] != true, "aliases": kit::array(&raw["aliases"]).len()}))
}

fn usable(domain: &Value) -> Result<(), Fault> {
    if domain["ready"] == true {
        return Ok(());
    }
    Err(Fault::titled("Domain Not Set Up", "ImprovMX cannot use this domain yet. Check its DNS entries on improvmx.com."))
}

/// A moment in milliseconds as "2026-12-24 18:30".
fn when(value: &Value) -> String {
    let at = value.as_i64().and_then(DateTime::from_timestamp_millis);
    at.map(|at| at.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// The events of all messages, each with what the screen needs of its message.
fn events(logs: &[Value]) -> Vec<Value> {
    let event = |log: &Value, one: &Value| {
        let (name, mail) = (kit::show(&one["recipient"]["name"]), kit::show(&one["recipient"]["email"]));
        json!({
            "log": kit::show(&log["id"]), "subject": kit::show(&log["subject"]), "url": kit::show(&log["url"]),
            "id": kit::show(&one["id"]), "status": kit::show(&one["status"]), "message": kit::show(&one["message"]), "created": when(&one["created"]),
            "code": kit::show(&one["code"]), "local": kit::show(&one["local"]), "server": kit::show(&one["server"]),
            "to": if name.is_empty() { mail } else { format!("{name} <{mail}>") },
        })
    };
    logs.iter().flat_map(|log| kit::array(&log["events"]).iter().map(move |one| event(log, one))).collect()
}

// ---------------------------------------------------------------- the screens

struct Mail;

impl Mail {
    /// Sends one of the forms.
    async fn submit(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let improv = Improv::new(&payload["preferences"])?;
        let kind = text(screen, "kind").to_owned();
        let finish = |said: String, pushed: bool| if pushed { After::Done(said) } else { After::Left(said) };
        let pushed = screen["pushed"] == true;
        if kind == "add-domain" {
            let name = kit::typed(payload, "domain");
            if !domain_name(&name) {
                return Err(kit::invalid(screen, payload, &[("domain", "Write a domain such as example.org".into())]));
            }
            kit::keep_typed(screen, payload);
            return Ok(finish(improv.add_domain(&name).await?, pushed));
        }
        let wanted = kit::typed(payload, "domain");
        let mut errors = vec![];
        let chosen = kit::array(&screen["rows"]).iter().find(|one| one["domain"] == wanted).cloned();
        if chosen.is_none() {
            errors.push(("domain", "Choose a domain".to_owned()));
        }
        let field = if kind == "alias" { "alias" } else { "username" };
        let (alias, forward) = (kit::typed(payload, field), kit::typed(payload, "forward"));
        if alias.is_empty() || alias.contains([' ', '@']) {
            errors.push((field, "Write only the part before the @".to_owned()));
        }
        if kind == "alias" && forward.is_empty() {
            errors.push(("forward", "Write where the mail should go".to_owned()));
        }
        let password = text(&payload["formValues"], "password");
        if kind == "smtp" && !password.is_empty() && (password.chars().count() < 8 || password.chars().any(char::is_control)) {
            errors.push(("password", "Use at least 8 characters".to_owned()));
        }
        let fault = (!errors.is_empty()).then(|| kit::invalid(screen, payload, &errors));
        if fault.is_none() {
            kit::keep_typed(screen, payload);
        }
        // The app keeps the password in its field; no view repeats it.
        if let Some(values) = screen["values"].as_object_mut() {
            values.remove("password");
        }
        let domain = match (fault, chosen) {
            (None, Some(domain)) => domain,
            (fault, _) => return Err(fault.unwrap_or_else(|| kit::unreadable(SERVICE))),
        };
        if kind == "alias" {
            let address = improv.add_alias(&domain, &alias, &forward).await?;
            return Ok(finish(kit::copied(ctx, &format!("{address} created"), &address).await, pushed));
        }
        let password = if password.is_empty() { kit::random_text("0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz", 12)? } else { password.to_owned() };
        let limited = if payload["formValues"]["limited"] == "false" { "false" } else { "true" };
        let path = format!("domains/{}/credentials", sdk::encode_component(text(&domain, "domain")));
        improv.create(&path, json!({"username": alias, "password": password, "is_limited": limited})).await?;
        let said = match kit::copy_text(ctx, &password).await {
            Ok(()) => "SMTP credentials created, password copied",
            Err(_) => "SMTP credentials created, but the password could not be copied",
        };
        Ok(finish(said.into(), pushed))
    }
}

impl App for Mail {
    fn home(&self, command: &str, payload: &Value) -> Value {
        match command {
            "create-masked-email-address" => json!({"kind": "masked", "search": "here", "default": kit::setting(&payload["preferences"], "default_domain")}),
            "create-alias" => json!({"kind": "alias"}),
            "create-smtp-credentials" => json!({"kind": "smtp"}),
            _ => json!({"kind": "domains", "search": "here"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind == "add-domain" {
            return Ok(());
        }
        // Creating happens when the command opens and never again, whatever comes out of it.
        let default = screen["default"].take();
        screen["made"] = Value::Null;
        let improv = Improv::new(&payload["preferences"])?;
        let name = sdk::encode_component(text(&screen["domain"], "domain"));
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
        let (found, more) = match kind.as_str() {
            "masked" => {
                let domains = improv.domains().await?;
                if let Some(default) = default.as_str() {
                    let wrong = || Fault::setup("Default Domain Not Found", "The default domain in the settings of this command is not one of your ImprovMX domains.");
                    let same = |one: &&Value| ["name", "domain"].iter().any(|key| text(one, key).eq_ignore_ascii_case(default));
                    screen["made"] = json!(improv.mask(ctx, domains.iter().find(same).ok_or_else(wrong)?).await?);
                }
                (domains, false)
            }
            "alias" | "smtp" => {
                let account = improv.account().await?;
                if kind == "smtp" && account["premium"] != true {
                    return Err(Fault::titled("Paid Plan Needed", "SMTP credentials are not part of the free plan of ImprovMX.").link(UPGRADE.0, UPGRADE.1));
                }
                screen["mail"] = json!(kit::show(&account["email"]));
                (improv.domains().await?.into_iter().filter(|one| one["ready"] == true).collect(), false)
            }
            "aliases" => {
                let (rows, more) = improv.page(&format!("domains/{name}/aliases"), "aliases", page).await?;
                let alias = |one: &Value| json!({"alias": kit::show(&one["alias"]), "forward": kit::show(&one["forward"]), "created": when(&one["created"])});
                (rows.iter().map(alias).filter(|one| one["alias"] != "").collect(), more)
            }
            "logs" => {
                screen["detailed"] = json!(kit::saved(ctx, "details").await == true);
                (events(&kit::rows(&improv.get(&format!("domains/{name}/logs")).await?["logs"], SERVICE)?), false)
            }
            _ => {
                let (rows, more) = improv.page("domains", "domains", page).await?;
                (rows.iter().filter_map(domain).collect(), more)
            }
        };
        let mut rows = if page > 1 { kit::array(&screen["rows"]).to_vec() } else { vec![] };
        rows.extend(found);
        if matches!(kind.as_str(), "masked" | "domains") {
            rows.sort_by_key(|row| row["active"] != true);
        }
        screen["rows"] = rows.into();
        screen["page"] = json!(page);
        screen["more"] = json!(more);
        Ok(())
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "mask" => {
                let said = Improv::new(&payload["preferences"])?.mask(ctx, &data).await?;
                Ok(if screen["kind"] == "masked" { After::Left(said) } else { After::Changed(said) })
            }
            "aliases" => {
                usable(&data)?;
                Ok(After::Push(json!({"kind": "aliases", "search": "here", "domain": data})))
            }
            "submit" => self.submit(ctx, payload, screen).await,
            "details" => {
                let detailed = json!(screen["detailed"] != true);
                kit::save(ctx, "details", detailed.clone()).await?;
                screen["detailed"] = detailed;
                Ok(After::Redraw)
            }
            "choose" => {
                screen["status"] = json!(kit::chosen(payload));
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options = [("", "All")].into_iter().chain(STATES.map(|(state, _)| (state, state)));
        (screen["kind"] == "logs").then(|| kit::choices(view, "Filter by Status", text(screen, "status"), options.map(|(value, title)| (value.into(), title.into())).collect()))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "add-domain" => {
                let field = kit::field("TextField", "domain", "Domain", screen, json!(""), json!({"placeholder": "example.org"}));
                ("Add New Domain".into(), kit::form(vec![field], vec![view.submit("Add Domain", "submit", Value::Null)]))
            }
            "alias" | "smtp" => form(screen, view),
            "aliases" => aliases(screen, view),
            "logs" => logs(screen, view),
            _ if screen["made"].is_string() => {
                let more = kit::refresh(view);
                ("Masked Email Address".into(), kit::detail(&format!("# Done\n\n{}", ui::escape_markdown(text(screen, "made"))), vec![], vec![more]))
            }
            kind => domains(kind, screen, view),
        }
    }
}

fn domains(kind: &str, screen: &Value, view: &mut View) -> (String, Value) {
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |one| format!("{} {}", text(one, "name"), text(one, "domain")));
    let mut rows = vec![];
    for one in found {
        let actions = if kind == "masked" {
            vec![view.action("Create a Masked Email Address", "mask", one.clone()), view.action("Set Default Domain", "settings", Value::Null), kit::refresh(view)]
        } else {
            vec![
                view.action("Show Aliases", "aliases", one.clone()),
                view.action("View Domain Logs", "push", json!({"kind": "logs", "search": "here", "domain": one})),
                kit::refresh(view),
            ]
        };
        let icon = kit::icon("circle", if one["ready"] == true { "green" } else { "red" });
        let headline = if one["active"] == true { "Active Domains" } else { "Inactive Domains" };
        let row = Row { id: text(one, "domain"), title: text(one, "name"), icon, extras: vec![format!("{} aliases", one["aliases"])], actions, ..Row::default() }.build();
        rows.push((headline.to_owned(), row));
    }
    let more = more || screen["more"] == true;
    if kind == "domains" {
        extra_row(&mut rows, screen, view, "Add New Domain", "push", json!({"kind": "add-domain", "pushed": true}));
    }
    let mut sections = kit::sections(rows);
    if sections.is_empty() {
        let refresh = kit::refresh(view);
        sections.push(kit::nothing("No Domains", "Add a domain to ImprovMX, or change the search.", &[refresh]));
    }
    ("ImprovMX Domains".into(), kit::list(sections, kit::props(screen, "Search for domain...", more)))
}

/// A row that starts something, below the others.
fn extra_row(rows: &mut Vec<(String, Value)>, screen: &Value, view: &mut View, title: &str, verb: &str, data: Value) {
    if kit::matches(text(screen, "query"), title) {
        let actions = vec![view.action(title, verb, data), kit::refresh(view)];
        rows.push(("Actions".into(), Row { id: title, title, icon: kit::icon("plus", "blue"), actions, ..Row::default() }.build()));
    }
}

fn aliases(screen: &Value, view: &mut View) -> (String, Value) {
    let (domain, name) = (&screen["domain"], text(&screen["domain"], "name"));
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |one| format!("{}@{name} {}", text(one, "alias"), text(one, "forward")));
    let mut rows = vec![];
    for one in found {
        let address = format!("{}@{name}", text(one, "alias"));
        let actions = vec![kit::copy(view, "Copy Alias", &address, "Alias copied"), kit::refresh(view)];
        let subtitle = format!("-> {}", text(one, "forward"));
        let row = Row { id: &address, title: &address, subtitle: &subtitle, icon: kit::icon("@", "blue"), extras: vec![text(one, "created").into()], actions };
        rows.push((format!("{name} Aliases"), row.build()));
    }
    extra_row(&mut rows, screen, view, "Create New Alias", "push", json!({"kind": "alias", "pushed": true, "domain": domain}));
    extra_row(&mut rows, screen, view, "Create Masked Email Address", "mask", domain.clone());
    let mut sections = kit::sections(rows);
    if sections.is_empty() {
        let refresh = kit::refresh(view);
        sections.push(kit::nothing("No Aliases Found", "", &[refresh]));
    }
    (format!("Aliases of {name}"), kit::list(sections, kit::props(screen, "Search for alias...", more || screen["more"] == true)))
}

fn logs(screen: &Value, view: &mut View) -> (String, Value) {
    let (status, detailed) = (text(screen, "status"), screen["detailed"] == true);
    let wanted: Vec<Value> = kit::array(&screen["rows"]).iter().filter(|one| status.is_empty() || one["status"] == status).cloned().collect();
    let (found, more) = kit::visible(screen, &wanted, |one| ["subject", "status", "message", "to"].map(|key| text(one, key)).join(" "));
    // Messages with the same subject stay apart.
    let mut groups: Vec<(&Value, &str, Vec<Value>)> = vec![];
    for (index, one) in found.into_iter().enumerate() {
        let state = text(one, "status");
        let colour = STATES.iter().find(|(known, _)| *known == state).map_or("", |(_, colour)| *colour);
        let mut actions = vec![view.action("Toggle Details", "details", Value::Null)];
        if !text(one, "url").is_empty() {
            actions.push(kit::open(view, "Download Log", text(one, "url")));
        }
        actions.push(kit::refresh(view));
        let id = format!("{index} {}", text(one, "id"));
        let mut row = Row { id: &id, title: state, subtitle: text(one, "message"), icon: kit::icon("circle", colour), extras: vec![text(one, "created").into()], actions }.build();
        if detailed {
            let label = |title, key: &str| Fact::Label(title, text(one, key).into());
            let mut facts = vec![label("ID", "id"), label("Code", "code"), label("Created", "created"), label("Local", "local"), label("Message", "message"), label("Recipient", "to"), label("Server", "server")];
            facts.push(Fact::Tags("Status", vec![(state.into(), colour)]));
            kit::aside(&mut row, "", facts);
        }
        match groups.last_mut().filter(|(log, ..)| *log == &one["log"]) {
            Some((_, _, rows)) => rows.push(row),
            None => groups.push((&one["log"], text(one, "subject"), vec![row])),
        }
    }
    let shown = !groups.is_empty();
    let mut sections: Vec<Value> = groups.into_iter().map(|(_, subject, rows)| ui::section(if subject.is_empty() { "No Subject" } else { subject }, rows)).collect();
    if sections.is_empty() {
        let refresh = kit::refresh(view);
        sections.push(kit::nothing("No Log Entries", "", &[refresh]));
    }
    let props = kit::also(kit::props(screen, "Search log", more), "isShowingDetail", detailed && shown);
    (format!("Domain / {} / Logs", text(&screen["domain"], "name")), kit::list(sections, props))
}

fn form(screen: &Value, view: &mut View) -> (String, Value) {
    let options: Vec<Value> = kit::array(&screen["rows"]).iter().map(|one| json!([one["domain"], one["name"]])).collect();
    // The domain whose aliases are open, or the first one.
    let chosen = if screen["domain"]["domain"].is_string() { &screen["domain"]["domain"] } else { &screen["rows"][0]["domain"] };
    let mut fields = vec![kit::field("Dropdown", "domain", "Domain", screen, json!(kit::show(chosen)), json!({"options": options}))];
    if options.is_empty() {
        fields.push(kit::describe("No Domain", "None of your domains is set up. Check their DNS entries on improvmx.com."));
    }
    let refresh = kit::refresh(view);
    if screen["kind"] == "alias" {
        fields.push(kit::field("TextField", "alias", "Alias (without @domain)", screen, json!(""), json!({"placeholder": "news"})));
        fields.push(kit::field("TextField", "forward", "Forwarding Email", screen, screen["mail"].clone(), json!({"placeholder": "Where the mail goes"})));
        return ("Create Alias".into(), kit::form(fields, vec![view.submit("Create Alias", "submit", Value::Null), refresh]));
    }
    fields.push(kit::field("TextField", "username", "Username", screen, json!(""), json!({"placeholder": "The part before the @"})));
    fields.push(kit::field("PasswordField", "password", "Password", screen, json!(""), json!({"placeholder": "Leave empty for a random one"})));
    let limits = json!({"options": [["true", "Only from this alias"], ["false", "From any alias on that domain"]]});
    fields.push(kit::field("Dropdown", "limited", "Send from any alias", screen, json!("true"), limits));
    ("Create SMTP Credentials".into(), kit::form(fields, vec![view.submit("Create Credentials", "submit", Value::Null), refresh]))
}

/// Opens the website signed in. The address is a key to the account, so it is never shown.
async fn dashboard(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let answer = Improv::new(preferences)?.get("account/generate-login-link").await?;
    let key = text(&answer, "account");
    if !kit::printable(key) {
        return Err(kit::unreadable(SERVICE).into());
    }
    ui::open_url(ctx, &format!("https://app.improvmx.com/auth/{}", sdk::encode_component(key))).await?;
    Ok(sdk::no_view("ImprovMX opened"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let begins = op == "extension:run-command";
    if matches!(command, "add-domain" | "open-dashboard") {
        if !begins {
            return Ok(sdk::unchanged());
        }
        if command == "open-dashboard" {
            return dashboard(ctx, &payload["preferences"]).await;
        }
        let said = Improv::new(&payload["preferences"])?.add_domain(text(&payload["argumentValues"], "domain")).await?;
        return Ok(sdk::no_view(&said));
    }
    let reply = kit::serve(&Mail, ctx, command, op, payload, state).await?;
    match state["stack"][0]["made"].as_str().filter(|_| begins) {
        // An app without a way back to its start shows the page that says the same.
        Some(said) if ctx.pop_to_root(true).await.is_ok() => Ok(sdk::no_view(said)),
        _ => Ok(reply),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_checked() {
        for good in ["example.org", "a-b.c1.example.co", "EXAMPLE.ORG"] {
            assert!(domain_name(good), "{good}");
        }
        for bad in ["", "example", ".org", "a..org", "-a.org", "a-.org", "a--b.org", "a b.org", "a.o", "a.org/x", "a.1x", "мост.рф", "https://a.org"] {
            assert!(!domain_name(bad), "{bad}");
        }
    }

    #[test]
    fn refusals_are_explained() {
        let reply = |status, body: Value| Reply { status, headers: Default::default(), body: body.to_string().into_bytes() };
        assert!(judge(&reply(401, json!({}))).unwrap_err().settings && judge(&reply(400, json!({"code": 401}))).unwrap_err().settings);
        assert_eq!(judge(&reply(400, json!({"errors": {"alias": ["Taken", "x"]}}))).unwrap_err().message, "Taken");
        assert_eq!(judge(&reply(400, json!({"error": "Your account is limited to 1 domain"}))).unwrap_err().link, Some(UPGRADE));
        assert!(judge(&reply(500, json!({"error": "trace"}))).unwrap_err().message.contains("has problems"));
        assert!(judge(&reply(200, json!([1]))).is_err() && judge(&reply(200, json!({"a": 1}))).is_ok());
    }

    #[test]
    fn answers_are_reduced_to_what_is_shown() {
        let made = domain(&json!({"domain": "xn--e1afmkfd.org", "display": "пример.org", "active": true, "banned": false, "aliases": [1, 2]})).unwrap();
        assert_eq!(made, json!({"domain": "xn--e1afmkfd.org", "name": "пример.org", "active": true, "ready": true, "aliases": 2}));
        assert!(domain(&json!({"active": true})).is_none() && domain(&json!(5)).is_none());
        assert_eq!(domain(&json!({"display": "a.org", "active": true, "banned": true})).unwrap()["ready"], false);
        let made = events(&[json!({"id": "m", "subject": "Hi", "events": [{"id": "e", "status": "QUEUED", "code": 250, "recipient": {"email": "a@b.example"}}]}), json!({"id": "n"}), json!(5)]);
        assert_eq!((made.len(), &made[0]["code"], &made[0]["to"], &made[0]["created"]), (1, &json!("250"), &json!("a@b.example"), &json!("")));
        assert_eq!(when(&json!(1_700_000_000_000i64)).len(), 16);
        assert!([json!(i64::MAX), json!("x"), Value::Null].iter().all(|bad| when(bad).is_empty()));
    }
}
