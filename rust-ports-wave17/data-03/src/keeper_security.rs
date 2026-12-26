//! A Keeper vault through the Service Mode of Keeper Commander, and generators for passwords and
//! passphrases. Values of records live only in the memory of this process, are shown only on request
//! and never appear in an error, a store or an address.
#[path = "keeper_security/generate.rs"]
mod generate;

use crate::kit::{
    array, clean, confirm, copy, describe, detail, field, form, link, nothing, preference, remember, row, serve, show, text, window, After, App, Call, Fault, Page, View,
};
use generate::Groups;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{Host, Url};

const STORE: &str = "vault";
const ALL: &str = "null";
/// How the service has to be started. With its queue on it answers under another address.
const SETUP: &str = "Start Keeper Commander with: service-create -p 9092 -q n -c \"list,get,share,totp,server,sync-down\"";

const TYPES: [(&str, &str, &str); 23] = [
    ("address", "Address", "📍"),
    ("login", "Login", "🔒"),
    ("bankAccount", "Bank Account", "🏦"),
    ("birthCertificate", "Birth Certificate", "🧬"),
    ("contact", "Contact", "👥"),
    ("databaseCredentials", "Database Credentials", "🗄"),
    ("driverLicense", "Driver License", "🚗"),
    ("file", "File", "📄"),
    ("healthInsurance", "Health Insurance", "🩺"),
    ("ssnCard", "SSN Card", "🪪"),
    ("membership", "Membership", "⭐"),
    ("passport", "Passport", "🌐"),
    ("bankCard", "Bank Card", "💳"),
    ("photo", "Photo", "🖼"),
    ("encryptedNotes", "Encrypted Notes", "📝"),
    ("serverCredentials", "Server Credentials", "🖥"),
    ("softwareLicense", "Software License", "💿"),
    ("sshKeys", "SSH Keys", "🔑"),
    ("pamDatabase", "PAM Database", "🗄"),
    ("pamDirectory", "PAM Directory", "🗂"),
    ("pamMachine", "PAM Machine", "💻"),
    ("pamUser", "PAM User", "👤"),
    ("pamRemoteBrowser", "PAM Remote Browser", "🧭"),
];

struct Keeper<'a>(&'a str);

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    serve(&Keeper(command), ctx, op, payload, state).await
}

// ---- The service ----

struct Service {
    url: String,
    key: String,
    /// Plain http, allowed only for this computer.
    plain: bool,
}

fn this_computer(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn service(address: &str, key: &str) -> Result<Service, Fault> {
    let wrong = |message: &str| Err(Fault::setup("Check the Keeper Settings", message));
    if key.is_empty() {
        return wrong("Set the API key that Keeper Commander printed when its Service Mode was created.");
    }
    if key.len() > 1000 || !key.bytes().all(|c| c.is_ascii_graphic()) {
        return wrong("The API key contains characters that no key has. Copy it again.");
    }
    let Some(url) = Url::parse(address).ok().filter(|url| url.has_host() && matches!(url.scheme(), "http" | "https")) else {
        return wrong("The API URL is not a web address. It looks like http://localhost:9092 for a service on this computer.");
    };
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return wrong("The API URL must be only the address of the service, without a name, a password or parameters.");
    }
    let plain = url.scheme() == "http";
    if plain && !this_computer(&url) {
        return wrong("A service on another computer must be reached with https, or your passwords could be read on the way.");
    }
    Ok(Service { url: format!("{}/api/v1/executecommand", url.as_str().trim_end_matches('/')), key: key.into(), plain })
}

const NO_CODE: &str = "This record has no two-factor code.";

impl Service {
    fn of(payload: &Value) -> Result<Self, Fault> {
        service(&preference(payload, "apiUrl"), &preference(payload, "apiKey"))
    }

    /// Runs one command of Commander. What the service says about a failure is not repeated,
    /// because it can quote a command or a record.
    async fn run(&self, command: &str) -> Result<Value, Fault> {
        let mut request = web::Request::post(&self.url, json!({"command": command})).header("api-key", &self.key).limit(16 * 1024 * 1024).timeout(60);
        if self.plain {
            request = request.allow_http();
        }
        let reply = request.send().await.map_err(|error| Fault::setup("Keeper Did Not Answer", format!("{error} Check that the service is running and that the API URL is right. {SETUP}")))?;
        let failed = !reply.ok();
        if (failed || command.starts_with("totp ")) && reply.text().contains("does not contain TOTP") {
            return Err(Fault::new("No Two-Factor Code", NO_CODE));
        }
        if failed {
            return Err(match reply.status {
                400 => Fault::new("Keeper Refused the Command", "The service could not work with this command."),
                401 => Fault::setup("API Key Rejected", "Check the API key in the settings. It may have expired."),
                403 => Fault::setup("Not Allowed", format!("The service does not allow this command or this computer. {SETUP}")),
                404 => Fault::setup("No Keeper Service Here", format!("Nothing answers at this address. The queue of the service must be off. {SETUP}")),
                429 => Fault::new("Too Many Requests", "The service accepts only a few requests a minute. Wait a moment and try again."),
                500..=599 => Fault::new("Keeper Has a Problem", format!("The service answered with HTTP {}. It may be signed out or offline.", reply.status)),
                status => Fault::setup("Unexpected Answer", format!("The service answered with HTTP {status}. Check the API URL.")),
            });
        }
        let data = reply.json().ok().filter(Value::is_object).ok_or_else(|| Fault::setup("Unexpected Answer", "This does not look like the Service Mode of Keeper Commander. Check the API URL."))?;
        if text(&data, "status") == "error" {
            return Err(Fault::new("Keeper Could Not Do This", "The service reported an error. Try Sync Records, and check that Commander is signed in."));
        }
        Ok(data)
    }

    async fn record(&self, uid: &str) -> Result<Value, Fault> {
        let uid = record_id(uid).ok_or_else(|| Fault::new("Unknown Record", "The id of this record cannot be used."))?;
        let mut reply = self.run(&format!("get {uid} --format=json")).await?;
        let record = reply["data"].take();
        if !record.is_object() {
            return Err(Fault::new("Record Not Found", "The service sent no details. Try Sync Records."));
        }
        Ok(record)
    }
}

/// A record id that is a single word of a command and not an option.
fn record_id(raw: &str) -> Option<&str> {
    let plain = raw.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'));
    (plain && (1..=64).contains(&raw.len()) && !raw.starts_with('-')).then_some(raw)
}

/// The text of an answer, which is one string or a list of lines.
fn message(reply: &Value) -> String {
    match &reply["message"] {
        Value::Array(lines) => lines.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"),
        other => other.as_str().unwrap_or_default().into(),
    }
}

/// The server of the vault, such as keepersecurity.com.
fn server_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let part = |part: &str| !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-');
    (name.len() <= 200 && name.contains('.') && name.split('.').all(part)).then(|| name.to_ascii_lowercase())
}

/// The code in "Current   123456   valid for 12 sec".
fn code(message: &str) -> Option<&str> {
    let code = message.split_once("Current")?.1.trim_start_matches([' ', '\t', ':', '-']).split_whitespace().next()?;
    ((4..=12).contains(&code.len()) && code.bytes().all(|c| c.is_ascii_alphanumeric())).then_some(code)
}

fn share_link(message: &str) -> Option<&str> {
    let link = message.split_whitespace().find(|word| word.starts_with("https://"))?;
    (web::safe_link(link).is_some()).then_some(link)
}

// ---- Records ----

/// "bankAccount" as "Bank Account".
fn words(name: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    for c in clean(name, 200).chars() {
        if before.is_ascii_lowercase() && c.is_ascii_uppercase() {
            out.push(' ');
        }
        if out.is_empty() { out.extend(c.to_uppercase()) } else { out.push(c) }
        before = c;
    }
    out.replace('_', " ")
}

fn type_name(kind: &str) -> String {
    TYPES.iter().find(|(id, ..)| *id == kind).map_or_else(|| words(kind), |(_, name, _)| (*name).into())
}

fn listed(reply: &Value) -> Result<Vec<Value>, Fault> {
    let data = &reply["data"];
    let Some(found) = data.as_array() else {
        // An empty vault is a message and not an empty list.
        let empty = data.is_null() || text(data, "message").contains("No records") || message(reply).contains("No records");
        return if empty { Ok(vec![]) } else { Err(Fault::new("Unexpected Answer", "The service sent something else than a list of records.")) };
    };
    let record = |one: &Value| {
        let uid = show(&one["record_uid"]);
        let title = Some(show(&one["title"])).filter(|title| !title.is_empty()).unwrap_or_else(|| uid.clone());
        json!({"uid": record_id(&uid), "title": title, "type": show(&one["type"]), "note": show(&one["description"])})
    };
    Ok(found.iter().filter(|one| one.is_object()).take(20_000).map(record).collect())
}

fn sensitive(name: &str) -> bool {
    const WORDS: [&str; 19] = [
        "password", "passphrase", "pin", "secret", "token", "code", "otp", "key", "accountnumber", "routingnumber", "cardnumber", "passportnumber", "identitynumber",
        "licensenumber", "answer", "credential", "seed", "cvv", "ssn",
    ];
    let name: String = name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    WORDS.iter().any(|word| name.contains(word))
}

/// Technical parts of a record that say nothing to a reader, and the secret behind one-time codes.
fn skipped(name: &str) -> bool {
    const PARTS: [&str; 17] = [
        "oneTimeCode",
        "Ref",
        "trafficEncryptionSeed",
        "colorScheme",
        "userRecords",
        "user_records",
        "enableFullWindowDrag",
        "enableWallpaper",
        "ignoreCert",
        "ignoreInitialSslCert",
        "recordingIncludeKeys",
        "resizeMethod",
        "allowUrlManipulation",
        "httpCredentialsUid",
        "autofillConfiguration",
        "adminCredentialUid",
        "configUid",
    ];
    PARTS.iter().any(|part| name.contains(part))
}

fn local_date(milliseconds: i64, format: &str) -> Option<String> {
    Some(chrono::DateTime::from_timestamp_millis(milliseconds)?.with_timezone(&chrono::Local).format(format).to_string())
}

/// The rows of a record, collected from its nested values.
struct Facts {
    rows: Vec<Value>,
    section: &'static str,
}

impl Facts {
    fn push(&mut self, label: &str, value: &str, hidden: bool) {
        if !value.trim().is_empty() && self.rows.len() < 1000 {
            let label = if label.is_empty() { "Value" } else { label };
            let hidden = hidden || value.trim_start().starts_with("otpauth:");
            self.rows.push(json!({"section": self.section, "label": label, "value": value, "hidden": hidden}));
        }
    }

    /// `kind` is the type of the whole field; `hidden` is passed on to everything inside.
    fn add(&mut self, label: &str, kind: &str, value: &Value, hidden: bool, depth: usize) {
        if depth > 8 {
            return;
        }
        match value {
            Value::Null => {}
            Value::String(text) => self.push(label, text, hidden),
            Value::Bool(_) => self.push(label, &value.to_string(), hidden),
            Value::Number(number) => {
                let date = number.as_i64().filter(|_| kind.to_lowercase().contains("date")).and_then(|time| local_date(time, "%Y-%m-%d"));
                self.push(label, &date.unwrap_or_else(|| number.to_string()), hidden);
            }
            Value::Array(all) if all.iter().all(|one| !one.is_object() && !one.is_array()) => match all.as_slice() {
                [one] => self.add(label, kind, one, hidden, depth + 1),
                _ => {
                    let plain = |one: &Value| one.as_str().map_or_else(|| if one.is_null() { String::new() } else { one.to_string() }, str::to_owned);
                    let joined: Vec<String> = all.iter().map(plain).filter(|one| !one.trim().is_empty()).collect();
                    self.push(label, &joined.join(", "), hidden);
                }
            },
            Value::Array(all) => {
                for (index, one) in all.iter().enumerate() {
                    let label = if all.len() == 1 { label.to_owned() } else { format!("{label} {}", index + 1) };
                    self.add(&label, kind, one, hidden, depth + 1);
                }
            }
            Value::Object(all) => {
                for (name, one) in all.iter().filter(|(name, _)| !skipped(name)) {
                    self.add(&format!("{label} – {}", words(name)), kind, one, hidden || sensitive(name), depth + 1);
                }
            }
        }
    }

    fn fields(&mut self, section: &'static str, fields: &Value) {
        self.section = section;
        for one in array(fields) {
            let kind = text(one, "type");
            if skipped(kind) {
                continue;
            }
            let name = ["label", "name", "type"].iter().map(|key| text(one, key)).find(|name| !name.is_empty()).unwrap_or_default();
            self.add(&words(name), kind, &one["value"], sensitive(kind) || sensitive(name), 0);
        }
    }
}

fn facts(record: &Value) -> Vec<Value> {
    let mut all = Facts { rows: vec![], section: "Record Information" };
    all.push("Title", &show(&record["title"]), false);
    all.push("Type", &type_name(text(record, "type")), false);
    let changed = &record["client_modified_time"];
    let parsed = changed.as_i64().or_else(|| Some(chrono::DateTime::parse_from_rfc3339(changed.as_str()?).ok()?.timestamp_millis()));
    all.push("Modified", &parsed.and_then(|time| local_date(time, "%Y-%m-%d %H:%M")).unwrap_or_else(|| show(changed)), false);
    if let Some(shared) = record["shared"].as_bool() {
        all.push("Shared", if shared { "Yes" } else { "No" }, false);
    }
    all.push("Notes", text(record, "notes"), true);
    // Records of the older kind keep these outside of their fields.
    for (name, hidden) in [("login", false), ("password", true), ("login_url", false)] {
        all.add(&words(name), name, &record[name], hidden, 0);
    }
    all.fields("Fields", &record["fields"]);
    all.fields("Custom Fields", &record["custom"]);
    all.fields("Custom Fields", &record["custom_fields"]);
    all.rows
}

/// The first value of the field of this type.
fn first(record: &Value, kind: &str) -> Option<String> {
    let of = |value: &Value| value.as_str().or_else(|| value[0].as_str()).filter(|text| !text.is_empty()).map(str::to_owned);
    array(&record["fields"]).iter().filter(|one| one["type"] == kind).find_map(|one| of(&one["value"])).or_else(|| of(&record[kind]))
}

// ---- Views ----

/// Text in a block that none of its lines can end.
fn block(raw: &str) -> String {
    let raw = ui::bounded(raw, 100_000);
    let longest = raw.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{raw}\n{fence}")
}

fn value_page(label: &str, value: &str, view: &mut View) -> String {
    view.action("Show Value", "push", json!({"kind": "value", "title": label, "value": value}))
}

/// What can be done with a record, in the list and beside its details.
fn record_actions(record: &Value, server: &str, view: &mut View) -> Vec<String> {
    let mut ids = vec![];
    if let Some(uid) = record["uid"].as_str() {
        if !server.is_empty() {
            link(view, &mut ids, "Open in Browser", &format!("https://{server}/vault/#detail/{uid}"));
        }
        if record["type"] == "login" {
            ids.push(view.action("Copy Login", "copy-login", uid));
            ids.push(view.action("Copy Password", "copy-password", uid));
        }
        ids.push(view.action("One-Time Share Record", "share", json!({"uid": uid, "title": record["title"]})));
        ids.push(view.action("Copy Two Factor Code", "code", uid));
    }
    ids.push(view.action("Sync Records", "sync", Value::Null));
    ids
}

fn draw_vault(screen: &Value, view: &mut View) -> Page {
    let chosen = text(screen, "type");
    let options = std::iter::once((ALL, "All Record Types")).chain(TYPES.iter().map(|(id, name, _)| (*id, *name)));
    let menu = view.dropdown("Select Record Type", chosen, "type", options);
    let records = array(&screen["records"]).iter().filter(|one| chosen == ALL || one["type"] == chosen);
    let words = |one: &Value| format!("{} {} {}", text(one, "title"), text(one, "note"), type_name(text(one, "type")));
    let (found, more) = window(screen, records, words);
    let mut rows = vec![];
    for (index, one) in found.iter().enumerate() {
        let mut ids = vec![];
        if one["uid"].is_string() {
            ids.push(view.action("Show Details", "push", json!({"kind": "record", "list": true, "record": one, "server": screen["server"]})));
        }
        ids.extend(record_actions(one, text(screen, "server"), view));
        let kind = text(one, "type");
        let icon = TYPES.iter().find(|(id, ..)| *id == kind).map_or("📄", |(.., icon)| icon);
        let id = one["uid"].as_str().map_or_else(|| format!("record-{index}"), str::to_owned);
        rows.push(row(&id, text(one, "title"), text(one, "note"), icon, &[type_name(kind)], &ids));
    }
    let body = if rows.is_empty() {
        let ids = [view.action("Sync Records", "sync", Value::Null), view.action("Refresh", "refresh", Value::Null)];
        nothing("List", screen, "No Records Found", "The records of your Keeper vault appear here.", &ids)
    } else {
        ui::section("Records", rows)
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your records"}), vec![menu, body]);
    Page { title: "My Vault".into(), root, more }
}

fn draw_record(screen: &Value, view: &mut View) -> Page {
    let common = record_actions(&screen["record"], text(screen, "server"), view);
    let (found, more) = window(screen, array(&screen["facts"]).iter(), |one| format!("{} {}", text(one, "section"), text(one, "label")));
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for (index, one) in found.into_iter().enumerate() {
        let (section, label, value) = (text(one, "section"), text(one, "label"), text(one, "value"));
        let hidden = one["hidden"] == true;
        let mut ids = vec![copy(view, "Copy Value", value, &format!("{} copied", clean(label, 100)))];
        if hidden || value.len() > 80 || value.contains('\n') {
            ids.push(value_page(label, value, view));
        }
        ids.extend(common.iter().cloned());
        let item = row(&format!("fact-{index}"), label, if hidden { "••••••••" } else { value }, if hidden { "🔒" } else { "" }, &[], &ids);
        match sections.last_mut().filter(|(title, _)| *title == section) {
            Some((_, rows)) => rows.push(item),
            None => sections.push((section, vec![item])),
        }
    }
    let mut children: Vec<Value> = sections.into_iter().map(|(title, rows)| ui::section(title, rows)).collect();
    if children.is_empty() {
        children.push(nothing("List", screen, "No Details", "This record is empty.", &common));
    }
    Page { title: text(&screen["record"], "title").into(), root: ui::node("List", json!({"searchBarPlaceholder": "Search the fields"}), children), more }
}

const GROUPS: [(&str, &str, &str); 4] = [
    ("includeSymbols", "Include Symbols", "Special characters such as ! @ # $"),
    ("includeDigits", "Include Digits", "Numbers from 0 to 9"),
    ("includeUppercase", "Include Uppercase", "Capital letters from A to Z"),
    ("includeLowercase", "Include Lowercase", "Small letters from a to z"),
];

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let mut fields = vec![field("TextField", "length", "Password Length", screen, json!("20"), "20 to 99")];
    for (id, title, label) in GROUPS {
        let mut one = field("Checkbox", id, title, screen, json!(true), "");
        one["props"]["label"] = json!(label);
        fields.push(one);
    }
    fields.push(describe("", "The password is made on this computer and copied. The clipboard history keeps it until you delete it there."));
    let ids = vec![view.submit("Generate Password", "generate", Value::Null)];
    Page::new("Generate Password", form(fields, ids))
}

fn draw_made(screen: &Value, view: &mut View) -> Page {
    let (secret, passphrase) = (text(screen, "secret"), screen["kind"] == "passphrase");
    let (heading, name) = if passphrase { ("24-Word Passphrase", "Passphrase") } else { ("New Password", "Password") };
    let body = format!("# {heading}\n\n{name} copied to the clipboard. It is not shown here unless you ask for it, and the clipboard history keeps it until you delete it there.");
    let ids = vec![
        view.action("Generate New", "refresh", Value::Null),
        copy(view, "Copy Again", secret, &format!("{name} copied")),
        view.action(&format!("Show {name}"), "push", json!({"kind": "value", "title": heading, "value": secret})),
    ];
    Page::new(heading, detail(&body, &[], ids))
}

impl App for Keeper<'_> {
    fn home(&self, _payload: &Value) -> Value {
        match self.0 {
            "my-vault" => json!({"kind": "vault", "list": true}),
            "generate-password" => json!({"kind": "form"}),
            "generate-password-quick" => json!({"kind": "password", "length": 20, "groups": [true, true, true, true]}),
            _ => json!({"kind": "passphrase"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "vault" => {
                if screen["type"].is_null() {
                    let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
                    let known = TYPES.iter().find(|(id, ..)| kept["type"] == *id).map_or(ALL, |(id, ..)| id);
                    screen["type"] = json!(known);
                }
                let service = Service::of(payload)?;
                screen["records"] = json!(listed(&service.run("list --format=json").await?)?);
                if screen["server"].is_null() {
                    // Only the link to the web vault needs the name of the server.
                    let name = service.run("server").await.ok().and_then(|reply| server_name(&message(&reply)));
                    screen["server"] = json!(name);
                }
            }
            "record" => {
                let record = Service::of(payload)?.record(text(&screen["record"], "uid")).await?;
                screen["facts"] = json!(facts(&record));
            }
            kind @ ("password" | "passphrase") => {
                let secret = if kind == "passphrase" {
                    generate::passphrase()?
                } else {
                    let length = screen["length"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(20);
                    generate::password(length, Groups::from(&screen["groups"]))?
                };
                ui::checked(sdk::copy(ctx, &secret).await?, "Tezbar could not write to the clipboard")?;
                screen["secret"] = json!(secret);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "vault" => draw_vault(screen, view),
            "record" => draw_record(screen, view),
            "form" => draw_form(screen, view),
            "value" => {
                let (title, value) = (clean(text(screen, "title"), 200), text(screen, "value"));
                let ids = vec![copy(view, "Copy", value, "Copied")];
                Page::new(title.clone(), detail(&format!("# {}\n\n{}", ui::escape_markdown(&title), block(value)), &[], ids))
            }
            _ => draw_made(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
        if call.verb == "type" {
            let wanted = text(&call.payload["formValues"], "value");
            let known = TYPES.iter().find(|(id, ..)| *id == wanted).map_or(ALL, |(id, ..)| id);
            screen["type"] = json!(known);
            screen["shown"] = Value::Null;
            remember(ctx, STORE, "type", json!(known)).await?;
            return Ok(After::Redraw);
        }
        if call.verb == "generate" {
            let values = &call.payload["formValues"];
            screen["values"] = values.clone();
            let typed = show(&values["length"]);
            let length = Some(typed.trim()).filter(|t| !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit())).and_then(|t| t.parse::<usize>().ok()).filter(|n| (20..=99).contains(n));
            let length = length.ok_or_else(|| Fault::new("Check the Length", "The length must be a whole number from 20 to 99."))?;
            let groups = GROUPS.map(|(id, ..)| values[id] == true);
            if groups == [false; 4] {
                return Err(Fault::new("Nothing to Choose From", "Include at least one kind of characters."));
            }
            return Ok(After::Push(json!({"kind": "password", "length": length, "groups": groups})));
        }
        let service = Service::of(call.payload)?;
        let copied = |reply: Value| ui::checked(reply, "Tezbar could not write to the clipboard");
        match call.verb {
            "sync" => {
                service.run("sync-down").await?;
                Ok(After::Changed("Records synced".into()))
            }
            "copy-login" | "copy-password" => {
                let kind = if call.verb == "copy-login" { "login" } else { "password" };
                let record = service.record(call.data.as_str().unwrap_or_default()).await?;
                let value = first(&record, kind).ok_or_else(|| Fault::new("Nothing to Copy", format!("This record has no {kind}.")))?;
                copied(sdk::copy(ctx, &value).await?)?;
                Ok(After::Said(format!("{} copied", words(kind))))
            }
            "code" => {
                let uid = call.data.as_str().and_then(record_id).ok_or_else(|| Fault::new("Unknown Record", "The id of this record cannot be used."))?;
                let answer = message(&service.run(&format!("totp {uid} --range 1")).await?);
                let code = code(&answer).ok_or_else(|| Fault::new("No Two-Factor Code", "The answer of the service contains no code."))?;
                copied(sdk::copy(ctx, code).await?)?;
                Ok(After::Said("Two-factor code copied".into()))
            }
            "share" => {
                let uid = record_id(text(&call.data, "uid")).ok_or_else(|| Fault::new("Unknown Record", "The id of this record cannot be used."))?;
                let question = format!("This creates a link to “{}”. Whoever opens it first can read the record, without a Keeper account. The link works for 7 days and is copied to the clipboard.", clean(text(&call.data, "title"), 200));
                if !confirm(ctx, "Share This Record?", &question, "Create Link").await? {
                    return Ok(After::Stay);
                }
                let answer = message(&service.run(&format!("share create {uid} -e 7d")).await?);
                let link = share_link(&answer).ok_or_else(|| Fault::new("No Link Received", "The service sent no link. Look in Keeper whether a share was created before you try again."))?;
                copied(sdk::copy(ctx, link).await?)?;
                Ok(After::Said("One-time share link copied".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_addresses_get_the_key() {
        for good in ["http://localhost:9092", "http://127.0.0.1:9092/", "http://[::1]:9092", "https://vault.example.org/x/"] {
            assert!(service(good, "k").is_ok(), "{good}");
        }
        for bad in ["http://192.168.1.5:9092", "http://localhost.example.org", "ftp://localhost", "localhost:9092", "", "https://a:b@example.org", "https://example.org/?a=1"] {
            assert!(service(bad, "k").is_err_and(|fault| fault.settings), "{bad}");
        }
        assert_eq!(service("https://a.example/x/", "k").unwrap_or_else(|_| panic!()).url, "https://a.example/x/api/v1/executecommand");
        assert!(service("http://localhost:9092", "").is_err() && service("http://localhost:9092", "a\nb").is_err());
    }

    #[test]
    fn words_of_a_command_and_parts_of_an_address() {
        assert_eq!(record_id("Ab_c-1"), Some("Ab_c-1"));
        for bad in ["", "-e", "a b", "a;b", "a\n", "ключ", &"a".repeat(65)] {
            assert_eq!(record_id(bad), None);
        }
        assert_eq!(server_name(" KeeperSecurity.eu\n").as_deref(), Some("keepersecurity.eu"));
        for bad in ["", "localhost", "a.b/c", "a..b", "a@b.c", "https://a.b"] {
            assert_eq!(server_name(bad), None);
        }
    }

    #[test]
    fn codes_and_links_are_taken_from_the_text() {
        assert_eq!(code("Previous 000000\nCurrent    123456    valid for 9 sec\nNext 999999"), Some("123456"));
        assert_eq!((code("Current"), code("nothing"), code("Current <b>")), (None, None, None));
        assert_eq!(share_link("URL: https://keepersecurity.com/vault/share#abc"), Some("https://keepersecurity.com/vault/share#abc"));
        assert_eq!((share_link("http://x.example"), share_link("")), (None, None));
    }

    #[test]
    fn secrets_of_a_record_are_marked() {
        let record = json!({
            "title": "Банк", "type": "bankCard", "notes": "тайна", "shared": false,
            "fields": [
                {"type": "paymentCard", "value": [{"cardNumber": "4111", "cardExpirationDate": "01/2030", "cardSecurityCode": "123"}]},
                {"type": "text", "label": "Security answer", "value": ["мост"]},
                {"type": "date", "value": [86_400_000]}, {"type": "oneTimeCode", "value": ["otpauth://totp/x?secret=S"]},
                {"type": "text", "label": "Second", "value": ["otpauth://totp/x?secret=S"]},
                {"type": "phone", "value": [{"number": "1"}, {"number": "2"}]}, {"type": "login", "value": []}, "odd"
            ],
            "custom": [{"type": "text", "label": "tags", "value": ["a", null, "b", 3]}],
        });
        let rows = facts(&record);
        let hidden = |label: &str| rows.iter().find(|row| row["label"] == label).unwrap_or_else(|| panic!("{label}: {rows:?}"))["hidden"] == true;
        for secret in ["Notes", "Payment Card – Card Number", "Payment Card – Card Security Code", "Security answer", "Second"] {
            assert!(hidden(secret), "{secret}");
        }
        for open in ["Title", "Type", "Shared", "Payment Card – Card Expiration Date", "Date", "Phone 1 – Number", "Phone 2 – Number", "Tags"] {
            assert!(!hidden(open), "{open}");
        }
        assert_eq!(rows.iter().find(|row| row["label"] == "Tags").unwrap()["value"], "a, b, 3");
        assert_eq!(rows.iter().filter(|row| row["value"].to_string().contains("otpauth")).count(), 1);
        let mut deep = json!("x");
        for _ in 0..100 {
            deep = json!([{"a": deep}]);
        }
        assert!(facts(&json!({"fields": [{"type": "text", "value": deep}]})).len() < 4);
    }

    #[test]
    fn fields_of_both_kinds_of_records() {
        assert_eq!(first(&json!({"fields": [{"type": "login", "value": []}, {"type": "login", "value": ["me"]}]}), "login").as_deref(), Some("me"));
        assert_eq!(first(&json!({"password": "p"}), "password").as_deref(), Some("p"));
        assert_eq!(first(&json!({"fields": "x"}), "password"), None);
        assert!(listed(&json!({"data": {"message": "No records found"}})).unwrap_or_else(|_| panic!()).is_empty());
        assert!(listed(&json!({"data": "?"})).is_err());
    }

    #[test]
    fn a_block_cannot_be_left() {
        assert_eq!(block("a"), "```\na\n```");
        assert!(block("x\n````\n# y").starts_with("`````\n"));
    }
}
