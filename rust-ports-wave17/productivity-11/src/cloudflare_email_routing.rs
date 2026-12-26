//! Cloudflare Email Routing: addresses that forward to the user's own mailbox.
//!
//! An alias is a routing rule with a name of the form `[hide_mail]|<time>|<label>|<description>`.
//! The word `unused` stands for an empty label or description; a rule without a label waits in the
//! pool. Every other rule of the domain, and the catch-all rule, belongs to somebody else: it is
//! counted but never shown, changed or deleted.
use crate::kit::{self, array, text, After, App, Errors, Fault, Page, Row, View};
use crate::net::Service;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tezbar_port_kit::web::{Body, Request};

const MARK: &str = "[hide_mail]";
const EMPTY: &str = "unused";
const PAGE: usize = 50;
const POOL: usize = 20;
const LOOK: &str = "Refresh List Email Aliases before you try again.";

/// The parts of a rule name of this extension: time, label and description.
fn parse_name(name: &str) -> Option<(i64, &str, &str)> {
    let mut parts = name.splitn(4, '|');
    if parts.next()? != MARK {
        return None;
    }
    let time = parts.next()?.parse::<i64>().ok().filter(|time| *time > 0)?;
    let mut words = parts.map(|part| if part == EMPTY { "" } else { part });
    Some((time, words.next()?, words.next()?))
}

fn rule_name(time: i64, label: &str, about: &str) -> String {
    let or = |text: &str| if text.is_empty() { EMPTY.to_owned() } else { text.to_owned() };
    format!("{MARK}|{time}|{}|{}", or(label), or(about))
}

/// Older rules carry milliseconds, newer ones microseconds.
fn created(time: i64) -> String {
    let millis = if time > 100_000_000_000_000 { time / 1000 } else { time };
    chrono::DateTime::from_timestamp_millis(millis).map(|at| at.to_rfc3339()).unwrap_or_default()
}

/// Microseconds, different for every call.
fn timestamp() -> i64 {
    static LAST: AtomicI64 = AtomicI64::new(0);
    let now = chrono::Utc::now().timestamp_micros();
    let last = LAST.fetch_max(now, Ordering::Relaxed);
    if now > last { now } else { LAST.fetch_add(1, Ordering::Relaxed).saturating_add(1) }
}

/// The rule as the list shows it, if it is an alias of this extension: its name says so, it is for
/// exactly one address, and all it does is forward.
fn alias(rule: &Value) -> Option<Value> {
    let (time, label, about) = parse_name(text(rule, "name"))?;
    let ([matcher], [action]) = (array(&rule["matchers"]), array(&rule["actions"])) else { return None };
    let email = text(matcher, "value");
    let single = matcher["type"] == "literal" && matcher["field"] == "to" && !email.is_empty() && action["type"] == "forward";
    let id = Some(kit::id(&rule["id"])).filter(|id| !id.is_empty()).unwrap_or_else(|| kit::id(&rule["tag"]));
    (single && !id.is_empty()).then(|| {
        json!({
            "id": id, "email": email, "label": label, "about": about, "created": created(time), "time": time,
            "to": action["value"][0], "enabled": rule["enabled"] != false,
        })
    })
}

fn reason(answer: &Value) -> Option<String> {
    let all: Vec<&str> = array(&answer["errors"]).iter().filter_map(|error| error["message"].as_str()).collect();
    (!all.is_empty()).then(|| all.join(", "))
}

/// The settings of one call.
struct Zone {
    service: Service,
    base: String,
    destination: String,
}

impl Zone {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let secret = kit::token(payload, "cloudflareApiKey", "API Token", "Create an API token with the permissions “Email Routing Rules: Edit” and “Zone: Read” in your Cloudflare profile, and paste it into the settings.")?;
        let id = kit::pref(payload, "cloudflareZoneId");
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Fault::setup("Check the Zone ID", "Copy the Zone ID from the overview page of your domain in Cloudflare into the settings."));
        }
        let destination = kit::pref(payload, "destinationEmail");
        if !is_email(&destination) {
            return Err(Fault::setup("Check the Destination Address", "Enter the e-mail address that aliases forward to in the settings."));
        }
        Ok(Self { service: Service { name: "Cloudflare", reason, secret }, base: format!("https://api.cloudflare.com/client/v4/zones/{id}"), destination })
    }

    fn rule(&self, id: &str) -> String {
        format!("{}/email/routing/rules/{}", self.base, crate::net::part(id))
    }

    /// The `result` of an answer. Cloudflare can also refuse with a good status.
    fn result(&self, answer: Value) -> Result<Value, Fault> {
        if answer["success"] == false {
            return Err(Fault::titled("Request Refused", format!("Cloudflare: {}", kit::line(&reason(&answer).unwrap_or_else(|| "no reason given".into())))));
        }
        Ok(answer)
    }

    fn setup(fault: Fault) -> Fault {
        // A token without the permission is refused like a wrong one.
        Fault { settings: fault.settings || fault.title == "No Access", ..fault }
    }

    async fn get(&self, url: &str) -> Result<Value, Fault> {
        self.result(self.service.read(|| Request::get(url).bearer(&self.service.secret)).await.map_err(Self::setup)?)
    }

    async fn send(&self, request: Request) -> Result<Value, Fault> {
        self.result(self.service.change(request.bearer(&self.service.secret), LOOK).await.map_err(Self::setup)?)
    }

    async fn rules(&self) -> Result<Vec<Value>, Fault> {
        let mut found = vec![];
        for page in 1..=40 {
            let answer = self.get(&format!("{}/email/routing/rules?page={page}&per_page={PAGE}", self.base)).await?;
            let rows = answer["result"].as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "Cloudflare did not send a list of rules."))?;
            found.extend(rows.iter().cloned());
            if rows.len() < PAGE {
                break;
            }
        }
        Ok(found)
    }

    async fn domain(&self) -> Result<String, Fault> {
        let answer = self.get(&self.base).await?;
        Some(text(&answer["result"], "name").to_owned()).filter(|name| !name.is_empty()).ok_or_else(|| Fault::titled("Unexpected Answer", "Cloudflare did not say which domain this zone is for."))
    }

    async fn create(&self, email: &str, label: &str, about: &str) -> Result<(), Fault> {
        let rule = json!({
            "name": rule_name(timestamp(), label, about),
            "matchers": [{"type": "literal", "field": "to", "value": email}],
            "actions": [{"type": "forward", "value": [self.destination]}],
            "enabled": true,
        });
        self.send(Request::post(format!("{}/email/routing/rules", self.base), rule)).await.map(drop)
    }

    /// The rule as it is now, if it is still an alias of this extension.
    async fn current(&self, id: &str) -> Result<(Value, Value), Fault> {
        let rule = self.get(&self.rule(id)).await?["result"].take();
        let known = alias(&rule).ok_or_else(|| Fault::titled("Not Changed", "This rule was changed elsewhere and is no longer an alias of this extension."))?;
        Ok((rule, known))
    }

    /// Renames an alias and, for one from the pool, gives it an address. Everything else about the
    /// rule stays, also what this extension does not show.
    async fn update(&self, id: &str, label: &str, about: &str, email: Option<&str>) -> Result<String, Fault> {
        let (rule, known) = self.current(id).await?;
        let fresh = text(&known, "label").is_empty();
        if email.is_some() && !fresh {
            return Err(Fault::titled("Not Created", "This waiting alias was used in the meantime. Try again."));
        }
        let mut matcher = rule["matchers"][0].as_object().cloned().unwrap_or_default();
        if let Some(email) = email {
            matcher.insert("value".into(), json!(email));
        }
        let time = if fresh { timestamp() } else { known["time"].as_i64().unwrap_or_else(timestamp) };
        let address = matcher["value"].as_str().unwrap_or_default().to_owned();
        let mut body = Map::from_iter([
            ("name".to_owned(), json!(rule_name(time, label, about))),
            ("matchers".to_owned(), json!([matcher])),
            ("actions".to_owned(), rule["actions"].clone()),
        ]);
        for name in ["enabled", "priority"] {
            if !rule[name].is_null() {
                body.insert(name.into(), rule[name].clone());
            }
        }
        let request = Request::new(reqwest::Method::PUT, self.rule(id)).body(Body::Json(Value::Object(body)));
        self.send(request).await?;
        Ok(address)
    }

    async fn delete(&self, id: &str) -> Result<(), Fault> {
        self.current(id).await?;
        self.send(Request::new(reqwest::Method::DELETE, self.rule(id))).await.map(drop)
    }

    /// Waiting aliases that forward to the address from the settings, the oldest first.
    fn pool(&self, rules: &[Value]) -> Vec<Value> {
        let mut waiting: Vec<Value> = rules.iter().filter_map(alias).filter(|one| text(one, "label").is_empty() && text(one, "to").eq_ignore_ascii_case(&self.destination) && one["enabled"] == true).collect();
        waiting.sort_by_key(|one| one["time"].as_i64());
        waiting
    }
}

/// Fills the pool up again. Every rule is asked for once; how many are missing afterwards is
/// returned.
async fn fill(zone: Zone, domain: String, preface: String) -> Result<usize, Fault> {
    let missing = POOL.saturating_sub(zone.pool(&zone.rules().await?).len());
    let zone = Arc::new(zone);
    let make = |_| {
        let (zone, email) = (zone.clone(), format!("{}@{domain}", slug(&preface)));
        async move { zone.create(&email, "", "").await.is_ok() }
    };
    let made = kit::side_by_side((0..missing).map(make).collect(), 3).await;
    Ok(made.into_iter().filter(|done| *done != Some(true)).count())
}

/// `quiet-harbor-417`, with the word from the settings before it.
fn slug(preface: &str) -> String {
    const FIRST: [&str; 24] = [
        "amber", "brave", "crisp", "dusty", "early", "faint", "gentle", "hidden", "ivory", "jolly", "keen", "little", "mellow", "narrow", "olive", "plain", "quiet", "rapid", "simple", "tidy", "upper", "vivid", "winter",
        "young",
    ];
    const SECOND: [&str; 24] = [
        "anchor", "basket", "candle", "desert", "engine", "forest", "garden", "harbor", "island", "jacket", "kettle", "ladder", "meadow", "needle", "orchard", "pencil", "quarry", "river", "saddle", "tunnel", "umbrella",
        "valley", "window", "yard",
    ];
    let mut noise = [0u8; 4];
    // Without randomness from the system the clock has to do; the address only has to be new.
    if getrandom::fill(&mut noise).is_err() {
        noise = timestamp().to_le_bytes()[..4].try_into().unwrap_or(noise);
    }
    let pick = |list: &[&'static str; 24], byte: u8| list[usize::from(byte) % 24];
    let number = 10 + u16::from_le_bytes([noise[2], noise[3]]) % 990;
    let word = format!("{}-{}-{number}", pick(&FIRST, noise[0]), pick(&SECOND, noise[1]));
    if preface.is_empty() { word } else { format!("{preface}-{word}") }
}

fn is_email(raw: &str) -> bool {
    let Some((local, domain)) = raw.split_once('@') else { return false };
    let clean = |part: &str| !part.is_empty() && !part.contains(|c: char| c.is_whitespace() || c.is_control() || c == '@');
    clean(local) && clean(domain) && domain.split('.').count() > 1 && domain.split('.').all(|part| !part.is_empty())
}

/// The full address for what was typed: a name, or an address of this domain.
fn address(typed: &str, domain: &str) -> Result<String, String> {
    let (local, own) = match typed.split_once('@') {
        None if typed.is_empty() => return Err("Enter a name for the alias".into()),
        None => (typed, true),
        Some((_, rest)) if rest.contains('@') => return Err("An address has only one @".into()),
        Some((local, rest)) => (local, rest.eq_ignore_ascii_case(domain)),
    };
    if !own {
        return Err(format!("The alias has to belong to {domain}"));
    }
    let full = format!("{local}@{domain}");
    if is_email(&full) { Ok(full) } else { Err("This cannot be part of an e-mail address".into()) }
}

fn label_error(label: &str) -> Option<&'static str> {
    match label {
        "" => Some("Enter a label"),
        EMPTY => Some("The word “unused” marks waiting aliases; choose another label"),
        label if label.chars().count() > 64 => Some("The label can have at most 64 characters"),
        label if label.contains('|') => Some("The label cannot contain the character |"),
        _ => None,
    }
}

fn about_error(about: &str) -> Option<&'static str> {
    if about.chars().count() > 256 {
        return Some("The description can have at most 256 characters");
    }
    about.contains('|').then_some("The description cannot contain the character |")
}

/// The same label always has the same color.
fn color(label: &str) -> &'static str {
    const COLORS: [&str; 7] = ["#ff6363", "#ff9f43", "#ffc531", "#59d499", "#56c2ff", "#cf8ef4", "#ff8ac4"];
    let sum = label.chars().fold(7u32, |sum, c| sum.wrapping_mul(31).wrapping_add(u32::from(c)));
    COLORS[(sum % 7) as usize]
}

struct Cloudflare;

impl Cloudflare {
    fn preface(payload: &Value) -> String {
        let raw = kit::pref(payload, "aliasPreface");
        raw.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).take(40).collect()
    }

    fn form(screen: &Value, view: &mut View) -> Page {
        let known = &screen["alias"];
        let edits = known.is_object();
        let title = if edits { "Update Alias" } else { "Create Alias" };
        let mut actions = vec![view.submit(title, if edits { "update" } else { "create" }, Value::Null)];
        let mut fields = vec![];
        if edits {
            fields.push(kit::describe("Editing Alias", &kit::line(text(known, "email"))));
        } else {
            actions.push(view.action("Use Random Unused Alias", "quick", Value::Null));
            kit::key(view, "r");
            fields.push(kit::input("alias", "Alias", screen, text(screen, "slug"), "A name, or an address of your domain"));
        }
        let (label, about) = if edits { (text(known, "label"), text(known, "about")) } else { (text(screen, "label"), "") };
        fields.push(kit::input("label", "Label", screen, label, "Required, for example shopping"));
        fields.push(kit::field("TextArea", "description", "Description", screen, json!(about), json!({"placeholder": "Optional"})));
        let to = if edits { text(known, "to") } else { text(screen, "to") };
        fields.push(kit::describe("Forwards To", &kit::line(to)));
        if !edits {
            fields.push(kit::describe("Domain", &kit::line(text(screen, "domain"))));
            if let Some(why) = screen["guess"].as_str() {
                fields.push(kit::describe("Check the Domain", &format!("Cloudflare did not tell the domain of the zone, so the one of the destination address is used. {why}")));
            }
            if screen["pool"] == true {
                fields.push(kit::describe("Pool", &format!("{POOL} waiting aliases are kept ready. Filling the pool up takes a moment after each new alias.")));
            }
        }
        Page::new(if edits { "Edit Email Alias" } else { "Create Email Alias" }, kit::form(fields, actions))
    }

    /// What to say after `email` was made: it is copied, and the pool is filled up.
    async fn finish(ctx: &ExtensionContext, payload: &Value, screen: &Value, email: &str) -> Result<After, Fault> {
        let copied = kit::copied(ctx, email).await;
        let said = if copied { format!("Copied {email}") } else { format!("{email} (it could not be copied)") };
        if screen["pool"] == true {
            let missing = fill(Zone::new(payload)?, text(screen, "domain").to_owned(), Self::preface(payload)).await;
            if missing != Ok(0) {
                return Ok(After::DonePartly("Alias Created, but the Pool Is Not Full".into(), said));
            }
        }
        Ok(After::Done("Alias Created".into(), said))
    }

    async fn create(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let (typed, label, about) = (kit::entry(payload, "alias"), kit::line(kit::entry(payload, "label")), kit::line(kit::entry(payload, "description")));
        let domain = text(screen, "domain").to_owned();
        let mut errors = Errors::new();
        let email = address(typed, &domain).map_err(|error| errors.push(("alias".into(), error))).unwrap_or_default();
        errors.extend(label_error(&label).map(|error| ("label".into(), error.into())));
        errors.extend(about_error(&about).map(|error| ("description".into(), error.into())));
        kit::check(screen, errors)?;
        let zone = Zone::new(payload)?;
        let rules = zone.rules().await?;
        let taken = |rule: &Value| array(&rule["matchers"]).iter().any(|matcher| text(matcher, "value").eq_ignore_ascii_case(&email));
        let waiting = zone.pool(&rules);
        let own = waiting.iter().find(|one| text(one, "email").eq_ignore_ascii_case(&email));
        if own.is_none() && rules.iter().any(taken) {
            kit::check(screen, vec![("alias".into(), format!("{email} is already in use"))])?;
        }
        match own.or(waiting.first()) {
            Some(one) => drop(zone.update(text(one, "id"), &label, &about, Some(&email)).await?),
            None => zone.create(&email, &label, &about).await?,
        }
        Self::finish(ctx, payload, screen, &email).await
    }

    /// An alias without filling in the form: the oldest waiting one, or a new one.
    async fn quick(ctx: &ExtensionContext, payload: &Value, screen: &Value) -> Result<After, Fault> {
        const ABOUT: &str = "Made without a description";
        let label = Some(kit::line(&kit::pref(payload, "defaultLabel"))).filter(|label| label_error(label).is_none()).unwrap_or_else(|| "Quick Alias".into());
        let zone = Zone::new(payload)?;
        let email = match zone.pool(&zone.rules().await?).first() {
            Some(one) => zone.update(text(one, "id"), &label, ABOUT, Some(text(one, "email"))).await?,
            None => {
                let email = format!("{}@{}", slug(&Self::preface(payload)), text(screen, "domain"));
                zone.create(&email, &label, ABOUT).await?;
                email
            }
        };
        Self::finish(ctx, payload, screen, &email).await
    }

    fn actions(one: &Value, view: &mut View) -> Vec<String> {
        let email = text(one, "email");
        let mut ids = vec![kit::copy(view, "Copy Email Address", email, "Email Address Copied")];
        ids.push(view.action("Edit Alias", "push", json!({"kind": "form", "alias": one})));
        kit::key(view, "e");
        ids.push(kit::danger(view, "Delete Alias…", "delete", json!({"id": one["id"], "email": email})));
        ids.push(view.action("Toggle Detail", "detail", Value::Null));
        kit::key(view, "d");
        ids.push(kit::copy(view, "Copy Forwarding Address", text(one, "to"), "Forwarding Address Copied"));
        ids.push(kit::refresh(view));
        ids
    }
}

/// `#work news`: every word after a # is looked for in the label, the others in the address and
/// the description.
fn found(one: &Value, query: &str) -> bool {
    let (tags, words): (Vec<&str>, Vec<&str>) = query.split_whitespace().partition(|word| word.starts_with('#'));
    let label = text(one, "label").to_lowercase();
    tags.iter().all(|tag| label.contains(&tag.trim_start_matches('#').to_lowercase())) && kit::fits(&words.join(" "), &format!("{} {}", text(one, "email"), text(one, "about")))
}

impl App for Cloudflare {
    fn home(&self, payload: &Value) -> Value {
        if text(payload, "command") == "create-alias" { json!({"kind": "form"}) } else { json!({"kind": "list", "local": true}) }
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["alias"].is_object() {
            return Ok(());
        }
        let zone = Zone::new(payload)?;
        if screen["kind"] == "list" {
            let rules = zone.rules().await?;
            let rows: Vec<Value> = rules.iter().filter_map(alias).collect();
            screen["others"] = json!(rules.len() - rows.len());
            screen["rows"] = json!(rows);
            return Ok(());
        }
        if screen["domain"].is_null() {
            match zone.domain().await {
                Ok(domain) => screen["domain"] = json!(domain),
                // Without a connection or a valid token nothing else would work either.
                Err(fault) if fault.title != "No Access" => return Err(fault),
                Err(fault) => {
                    screen["domain"] = json!(zone.destination.split_once('@').map(|(_, domain)| domain));
                    screen["guess"] = json!(fault.message);
                }
            }
        }
        screen["to"] = json!(zone.destination);
        screen["label"] = json!(kit::line(&kit::pref(payload, "defaultLabel")));
        screen["pool"] = json!(payload["preferences"]["preAllocatePool"] == true);
        // A new form, also after an alias was made, gets a new name.
        if screen["slug"].is_null() || screen["slugRound"] != screen["round"] {
            screen["slug"] = json!(slug(&Self::preface(payload)));
            screen["slugRound"] = screen["round"].clone();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "form" {
            return Self::form(screen, view);
        }
        let detail = screen["detail"] == true;
        let (all, more) = kit::chosen(screen, |one| found(one, text(screen, "query")));
        let build = |one: &Value| {
            let label = text(one, "label");
            let shown = if label.is_empty() { "Unlabeled" } else { label };
            let about = Some(text(one, "about")).filter(|about| !about.is_empty()).unwrap_or("No description");
            let enabled = one["enabled"] == true;
            let day = kit::day(text(one, "created"));
            let row = Row {
                id: text(one, "id"),
                title: text(one, "email"),
                subtitle: if detail { "" } else { about },
                icon: kit::glyph(if enabled { "✉️" } else { "⏸" }),
                accessories: vec![kit::tag(kit::line(shown), if label.is_empty() { "#8e8e93" } else { color(label) }), kit::note(if detail { String::new() } else { day })],
                actions: Self::actions(one, view),
            };
            let mut row = row.build();
            if detail {
                let facts = [
                    kit::fact("Email Address", text(one, "email")),
                    kit::fact("Forwards To", text(one, "to")),
                    kit::fact("Label", if label.is_empty() { "No label" } else { label }),
                    kit::fact("Description", about),
                    kit::fact("Created", kit::day_and_time(text(one, "created"))),
                    kit::fact("Status", if enabled { "Enabled" } else { "Disabled" }),
                    kit::fact("Rule ID", text(one, "id")),
                ];
                kit::aside(&mut row, "", &facts);
            }
            row
        };
        let rows: Vec<Value> = all.into_iter().map(build).collect();
        let mut props = kit::searched("Search by address, description or #label", screen, more);
        props["isShowingDetail"] = json!(detail && !rows.is_empty());
        let others = screen["others"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let hidden = if others > 0 { format!("{} of this domain made elsewhere not shown", kit::count(others, "rule")) } else { String::new() };
        if rows.is_empty() {
            let actions = [view.action("Create Alias", "push", json!({"kind": "form"})), kit::refresh(view)];
            let message = format!("Create your first alias to get started. {hidden}");
            return Page::new("Email Aliases", kit::list(kit::rows_or(rows, "No Email Aliases Found", message.trim(), &actions), props));
        }
        let title = if hidden.is_empty() { "Aliases".to_owned() } else { format!("Aliases, {hidden}") };
        Page::new("Email Aliases", kit::list(vec![ui::section(&title, rows)], props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "detail" => {
                screen["detail"] = json!(screen["detail"] != true);
                Ok(After::Redraw)
            }
            "create" => Self::create(ctx, payload, screen).await,
            "quick" => Self::quick(ctx, payload, screen).await,
            "update" => {
                kit::typed(screen, payload);
                let (label, about) = (kit::line(kit::entry(payload, "label")), kit::line(kit::entry(payload, "description")));
                let mut errors = Errors::new();
                errors.extend(label_error(&label).map(|error| ("label".into(), error.into())));
                errors.extend(about_error(&about).map(|error| ("description".into(), error.into())));
                kit::check(screen, errors)?;
                let email = Zone::new(payload)?.update(text(&screen["alias"], "id"), &label, &about, None).await?;
                Ok(After::Done("Alias Updated".into(), email))
            }
            "delete" => {
                let email = text(&data, "email");
                if !kit::confirm(ctx, &format!("Delete {email}?"), &format!("Mail to {email} will no longer reach you. This cannot be undone."), "Delete").await? {
                    return Ok(After::Stay);
                }
                Zone::new(payload)?.delete(text(&data, "id")).await?;
                Ok(After::Changed("Alias Deleted".into(), email.to_owned()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Cloudflare, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str) -> Value {
        json!({"id": "r1", "name": name, "enabled": true, "priority": 3,
               "matchers": [{"type": "literal", "field": "to", "value": "a@b.example"}], "actions": [{"type": "forward", "value": ["me@c.example"]}]})
    }

    #[test]
    fn only_own_rules_are_aliases() {
        let own = alias(&rule("[hide_mail]|1767225600000000|Покупки|Для магазина")).unwrap();
        assert_eq!((text(&own, "label"), text(&own, "about"), text(&own, "created")), ("Покупки", "Для магазина", "2026-01-01T00:00:00+00:00"));
        let waiting = alias(&rule("[hide_mail]|1767225600000|unused|unused")).unwrap();
        assert_eq!((text(&waiting, "label"), text(&waiting, "created")), ("", "2026-01-01T00:00:00+00:00"));
        for name in ["", "Support", "[hide_mail]", "[hide_mail]|x|a|b", "[hide_mail]|1|a", "x[hide_mail]|1|a|b", "[hide_mail]2|1|a|b"] {
            assert_eq!(alias(&rule(name)), None, "{name}");
        }
        let good = "[hide_mail]|1767225600000|a|b";
        let mut other = rule(good);
        other["matchers"] = json!([{"type": "all"}]);
        assert_eq!(alias(&other), None, "the catch-all rule");
        let mut other = rule(good);
        other["actions"] = json!([{"type": "worker", "value": ["x"]}]);
        assert_eq!(alias(&other), None);
    }

    #[test]
    fn names_and_times_come_back() {
        let time = timestamp();
        assert_eq!(parse_name(&rule_name(time, "работа", "")), Some((time, "работа", "")));
        let mut times: Vec<i64> = (0..500).map(|_| timestamp()).collect();
        times.dedup();
        assert_eq!(times.len(), 500);
    }

    #[test]
    fn addresses_stay_inside_the_domain() {
        assert_eq!(address("shop", "b.example").as_deref(), Ok("shop@b.example"));
        assert_eq!(address("Shop@B.example", "b.example").as_deref(), Ok("Shop@b.example"));
        for bad in ["", "a b", "a@evil.example", "a@b@b.example", "@b.example"] {
            assert!(address(bad, "b.example").is_err(), "{bad}");
        }
        assert!(is_email(&format!("{}@b.example", slug("me"))));
        assert!(!is_email("a@b") && !is_email("a@.b") && !is_email("a"));
    }

    #[test]
    fn labels_are_checked() {
        assert_eq!(label_error(&"ж".repeat(64)), None);
        for bad in ["", "unused", "a|b", &"ж".repeat(65)] {
            assert!(label_error(bad).is_some(), "{bad}");
        }
        assert!(about_error("a|b").is_some() && about_error("").is_none());
    }

    #[test]
    fn searching_by_label_and_words() {
        let one = json!({"email": "quiet-river-12@b.example", "label": "Работа", "about": "News letters"});
        assert!(found(&one, "#раб news") && found(&one, "river") && found(&one, ""));
        assert!(!found(&one, "#shop") && !found(&one, "работа"));
    }
}
