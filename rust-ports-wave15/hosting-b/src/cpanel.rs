//! cPanel: email, domains, databases, files, FTP accounts and API tokens of one hosting account.
use crate::kit::{self, array, aside, copy, danger, icon, note, refresh, show, tag, text, After, Api, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body, web::Reply};

/// Record types that the form offers, with an example of the value.
const TYPES: [(&str, &str); 4] = [("A", "IPv4 address"), ("AAAA", "IPv6 address"), ("CNAME", "full host name"), ("TXT", "any text")];

/// The fields that are wrong, each with a message.
type Errors = Vec<(&'static str, String)>;

struct CPanel {
    preferences: Value,
    command: String,
}

/// cPanel answers 200 also when it refuses; the reasons are in `errors`.
fn result(mut body: Value) -> Result<Value, Fault> {
    if body["status"].as_i64() == Some(1) || body["status"] == true {
        return Ok(body["data"].take());
    }
    let why = kit::complaint(&body["errors"]);
    Err(Fault::titled("cPanel Refused", if why.is_empty() { "cPanel refused the request without a reason.".into() } else { why }))
}

fn yes(value: &Value) -> bool {
    match value {
        Value::String(s) => !matches!(s.as_str(), "" | "0"),
        Value::Number(n) => n.as_f64() != Some(0.0),
        other => *other == true,
    }
}

fn yes_no(value: &Value) -> String {
    if yes(value) { "Yes".into() } else { "No".into() }
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())
}

fn time(value: &Value) -> String {
    number(value).map(kit::moment).unwrap_or_default()
}

fn decoded(raw: &Value) -> String {
    let bytes = raw.as_str().and_then(|s| STANDARD.decode(s).ok()).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The records of a zone file in plain text, without comments and directives.
fn zone(lines: &Value) -> Vec<Value> {
    array(lines)
        .iter()
        .filter(|l| l["type"] == "record" && l["line_index"].is_u64())
        .map(|l| {
            let data: Vec<String> = array(&l["data_b64"]).iter().map(decoded).collect();
            json!({"line": l["line_index"], "name": decoded(&l["dname_b64"]), "type": l["record_type"], "ttl": l["ttl"], "data": data})
        })
        .collect()
}

/// The version of the zone. cPanel refuses a change that is based on an older one.
fn serial(records: &[Value]) -> Option<String> {
    let soa = records.iter().find(|r| r["type"] == "SOA")?;
    soa["data"][2].as_str().filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())).map(str::to_owned)
}

/// What a record says, with the parts of MX and SRV named.
fn record_text(record: &Value) -> String {
    let data: Vec<String> = array(&record["data"]).iter().map(show).collect();
    let names: &[&str] = match text(record, "type") {
        "MX" => &["Priority", "Destination"],
        "SRV" => &["Priority", "Weight", "Port", "Target"],
        _ => return data.join("\n"),
    };
    names.iter().zip(&data).map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join("\n")
}

fn domains_of(data: &Value) -> Vec<String> {
    let mut all: Vec<String> = data["main_domain"].as_str().map(str::to_owned).into_iter().collect();
    for group in ["addon_domains", "sub_domains", "parked_domains"] {
        all.extend(array(&data[group]).iter().filter_map(Value::as_str).map(str::to_owned));
    }
    all
}

fn check_password(form: &Value, field: &'static str, errors: &mut Errors) {
    if text(form, field).chars().count() < 5 {
        errors.push((field, "Use at least 5 characters".into()));
    }
}

/// The parameters of a form for cPanel, or what is wrong with it.
fn prepared(form_name: &str, form: &Value) -> Result<Vec<(String, String)>, Errors> {
    let mut errors = vec![];
    let value = |name: &str| text(form, name).trim().to_owned();
    let flag = |name: &str| String::from(if kit::ticked(form, name) { "1" } else { "0" });
    let fields: Vec<(&str, String)> = match form_name {
        "email-form" => {
            let user = value("email");
            if user.is_empty() || user.contains(['@', ' ']) {
                errors.push(("email", "Enter only the part before the @".into()));
            } else if user.eq_ignore_ascii_case("cpanel") {
                errors.push(("email", "cPanel keeps this name for itself".into()));
            }
            check_password(form, "password", &mut errors);
            if value("quota").parse::<u32>().is_err() {
                errors.push(("quota", "Enter whole megabytes; 0 means unlimited".into()));
            }
            vec![
                ("email", user), ("domain", value("domain")), ("password", text(form, "password").into()), ("quota", value("quota")),
                ("send_welcome_email", flag("send_welcome_email")), ("skip_update_db", flag("skip_update_db")),
            ]
        }
        "ftp-form" => {
            let user = value("user");
            if user.is_empty() || user.contains(['@', ' ']) {
                errors.push(("user", "Enter only the part before the @".into()));
            }
            check_password(form, "pass", &mut errors);
            vec![("user", user), ("domain", value("domain")), ("pass", text(form, "pass").into()), ("disallowdot", flag("disallowdot"))]
        }
        "token-form" => {
            let name = value("name");
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
                errors.push(("name", "Use Latin letters, digits, dashes and underscores".into()));
            }
            vec![("name", name)]
        }
        _ => {
            for field in ["oldpass", "newpass"] {
                if text(form, field).is_empty() {
                    errors.push((field, "Enter a password".into()));
                }
            }
            vec![("oldpass", text(form, "oldpass").into()), ("newpass", text(form, "newpass").into()), ("enablemysql", flag("enablemysql"))]
        }
    };
    if errors.is_empty() { Ok(fields.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()) } else { Err(errors) }
}

fn new_record(form: &Value) -> Result<Value, Errors> {
    let mut errors = vec![];
    let (name, kind, value) = (text(form, "dname").trim(), text(form, "record_type"), text(form, "record").trim());
    if name.is_empty() || name.contains(char::is_whitespace) {
        errors.push(("dname", "Enter a host name such as www".to_owned()));
    }
    let ttl = text(form, "ttl").trim().parse::<u32>().ok().filter(|t| *t > 0);
    if ttl.is_none() {
        errors.push(("ttl", "Enter a whole number of seconds".into()));
    }
    let fits = match kind {
        "A" => value.parse::<std::net::Ipv4Addr>().is_ok(),
        "AAAA" => value.parse::<std::net::Ipv6Addr>().is_ok(),
        "CNAME" => !value.is_empty() && !value.contains(char::is_whitespace),
        _ => !value.is_empty(),
    };
    match TYPES.iter().find(|(known, _)| *known == kind) {
        None => errors.push(("record_type", "Choose a type".into())),
        Some((_, holds)) if !fits => errors.push(("record", format!("Enter the {holds} for this record"))),
        _ => {}
    }
    if errors.is_empty() { Ok(json!({"dname": name, "ttl": ttl, "record_type": kind, "data": [value]})) } else { Err(errors) }
}

impl CPanel {
    fn api(&self) -> Result<Api, Fault> {
        let base = kit::server(&self.preferences, "cpanel_url", "cPanel address")?;
        let user = kit::setting(&self.preferences, "cpanel_username", "cPanel user name", None)?;
        let token = kit::setting(&self.preferences, "api_token", "cPanel API token", None)?;
        Ok(Api { base: format!("{base}/execute"), authorization: format!("cpanel {user}:{token}"), own: true })
    }

    fn answer(api: &Api, reply: Reply) -> Result<Value, Fault> {
        result(api.json(&api.accepted(reply)?)?)
    }

    async fn get(&self, function: &str, parameters: &[(&str, &str)]) -> Result<Value, Fault> {
        let api = self.api()?;
        let query: Vec<String> = parameters.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
        let path = format!("/{function}?{}", query.join("&"));
        let reply = kit::read(|| api.request(Method::GET, &path)).await?;
        Self::answer(&api, reply)
    }

    /// A change goes in the body: addresses end up in the logs of the server.
    async fn post(&self, function: &str, fields: Vec<(String, String)>) -> Result<Value, Fault> {
        let api = self.api()?;
        let reply = api.send_once(Method::POST, &format!("/{function}"), Body::Form(fields)).await?;
        Self::answer(&api, reply)
    }

    fn database_module(screen: &Value) -> &'static str {
        if text(screen, "kind") == "Postgresql" { "Postgresql" } else { "Mysql" }
    }

    fn draw_email(rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let state = |name: &str, suspended: &Value| if yes(suspended) { tag(format!("{name} off"), "red") } else { tag(format!("{name} on"), "green") };
        let mut items = vec![];
        for account in rows {
            let (email, login) = (text(account, "email"), text(account, "login"));
            let main = login == "Main Account";
            let mut actions = vec![];
            if !main {
                actions.push(view.action("Show Disk Usage", "push", json!({"name": "email-disk", "email": email})));
            }
            actions.push(copy(view, "Copy Email Address", email, "Email address copied"));
            actions.extend_from_slice(common);
            let accessories = vec![state("Incoming", &account["suspended_incoming"]), state("Login", &account["suspended_login"])];
            let subtitle = if login == email { "" } else { login };
            items.push(Row { id: email, title: email, subtitle, icon: icon(if main { "person-circle" } else { "envelope" }, "blue"), accessories, actions, ..Row::default() }.build());
        }
        items
    }

    fn draw_domains(rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let mut sections = vec![];
        for (group, title) in [("main", "Main Domain"), ("addon", "Addon Domains"), ("sub", "Subdomains"), ("parked", "Parked Domains")] {
            let mut items = vec![];
            for row in rows.iter().filter(|r| r["group"] == group) {
                let domain = text(row, "domain");
                let mut actions = vec![];
                // The records of a subdomain are in the zone of its domain.
                if group != "sub" {
                    actions.push(view.action("Show DNS Zone", "push", json!({"name": "zone", "domain": domain})));
                }
                actions.extend([view.action("Open Website", "open", format!("https://{domain}")), copy(view, "Copy Domain", domain, "Domain copied")]);
                actions.extend_from_slice(common);
                items.push(Row { id: &format!("{group} {domain}"), title: domain, icon: icon("globe", "blue"), actions, ..Row::default() }.build());
            }
            if !items.is_empty() {
                sections.push(kit::section(title, items.len(), items));
            }
        }
        sections
    }

    fn draw_databases(rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let mut items = vec![];
        for database in rows {
            let name = text(database, "database");
            let mut actions = vec![view.action("Show Schema", "push", json!({"name": "schema", "database": name, "kind": database["kind"]})), copy(view, "Copy Name", name, "Name copied")];
            actions.extend_from_slice(common);
            let users: Vec<String> = array(&database["users"]).iter().map(show).collect();
            let mut item = Row { id: name, title: name, icon: icon("coin", "blue"), actions, ..Row::default() }.build();
            let size = number(&database["disk_usage"]).map_or_else(String::new, bytes);
            aside(&mut item, "", &[("Disk Usage", size), ("Users", if users.is_empty() { "None".into() } else { users.join(", ") })]);
            items.push(item);
        }
        items
    }

    fn draw_files(&self, rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let raw = self.preferences["show_raw_mime_type"] != false;
        let mut items = vec![];
        for file in rows {
            let (name, full, kind) = (text(file, "file"), text(file, "fullpath"), text(file, "type"));
            let (symbol, color) = match (kind, name, text(file, "mimetype")) {
                ("dir", "mail", _) => ("envelope", "blue"),
                ("dir", "public_html", _) => ("globe", "blue"),
                ("dir", ..) => ("folder", "yellow"),
                ("link", ..) => ("link", "secondary"),
                (_, _, "image/x-generic") => ("image", "green"),
                _ => ("document", "purple"),
            };
            let mut actions = vec![];
            match kind {
                "dir" => actions.push(view.action("Open Folder", "push", json!({"name": "list", "dir": full}))),
                "file" => actions.push(view.action("Show Content", "push", json!({"name": "file", "dir": file["path"], "file": name}))),
                _ => {}
            }
            actions.push(copy(view, "Copy Path", full, "Path copied"));
            actions.extend_from_slice(common);
            let mime = if raw && kind != "dir" { show(&file["rawmimetype"]) } else { String::new() };
            let size = if kind == "dir" { String::new() } else { show(&file["humansize"]) };
            items.push(Row { id: full, title: name, icon: icon(symbol, color), accessories: vec![note(mime), note(size), note(time(&file["mtime"]))], actions, ..Row::default() }.build());
        }
        items
    }

    fn draw_ftp(rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let mut items = vec![];
        for account in rows {
            let (user, login) = (text(account, "user"), text(account, "login"));
            let mut actions = vec![copy(view, "Copy Login", if login.is_empty() { user } else { login }, "Login copied"), copy(view, "Copy Folder", text(account, "dir"), "Folder copied")];
            actions.extend_from_slice(common);
            let mut item = Row { id: user, title: user, icon: icon("person", "blue"), accessories: vec![tag(kit::words(text(account, "type")), "blue")], actions, ..Row::default() }.build();
            let used = format!("{} of {} ({}%)", show(&account["humandiskused"]), show(&account["humandiskquota"]), show(&account["diskusedpercent"]));
            aside(&mut item, "", &[("Login", login.into()), ("Folder", text(account, "dir").into()), ("Disk Used", used), ("Can Be Deleted", yes_no(&account["deleteable"]))]);
            items.push(item);
        }
        items
    }

    fn draw_tokens(rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let mut items = vec![];
        for token in rows {
            let name = text(token, "name");
            let full = yes(&token["has_full_access"]);
            let features: Vec<String> = array(&token["features"]).iter().map(show).collect();
            let expires = time(&token["expires_at"]);
            let mut actions = vec![copy(view, "Copy Name", name, "Name copied")];
            actions.extend_from_slice(common);
            actions.push(danger(view, "Revoke API Token", "revoke", name.into()));
            let mut item = Row { id: name, title: name, icon: icon("key", "blue"), actions, ..Row::default() }.build();
            aside(
                &mut item,
                "",
                &[
                    ("Full Access", yes_no(&token["has_full_access"])),
                    ("Features", if full { "All".into() } else { features.join(", ") }),
                    ("Created", time(&token["create_time"])),
                    ("Expires", if expires.is_empty() { "Never".into() } else { expires }),
                ],
            );
            items.push(item);
        }
        items
    }

    fn draw_zone(screen: &Value, view: &mut View) -> Page {
        let domain = text(screen, "domain");
        // cPanel does not let anyone edit these two here.
        let records: Vec<&Value> = array(&screen["rows"]).iter().filter(|r| !matches!(text(r, "type"), "SOA" | "NS")).collect();
        let mut kinds: Vec<&str> = vec![];
        for record in &records {
            if !kinds.contains(&text(record, "type")) {
                kinds.push(text(record, "type"));
            }
        }
        let count = |kind: &str| records.iter().filter(|r| text(r, "type") == kind).count();
        let all = format!("All ({})", records.len());
        let titles: Vec<String> = kinds.iter().map(|k| format!("{k} ({})", count(k))).collect();
        let mut options = vec![("", all.as_str())];
        options.extend(kinds.iter().copied().zip(titles.iter().map(String::as_str)));
        // The chosen type may be gone after a deletion.
        let chosen = Some(text(screen, "kind")).filter(|k| kinds.contains(k)).unwrap_or("");
        let choice = kit::choice(view, "Record Type", "kind", chosen, "set", &options);
        let common = [view.action("Create DNS Record", "push", json!({"name": "record-form", "domain": domain, "serial": screen["serial"]})), refresh(view)];
        let rows = records.iter().copied().filter(|r| chosen.is_empty() || text(r, "type") == chosen);
        let window = kit::window(screen, rows, |r| format!("{} {} {}", text(r, "name"), text(r, "type"), record_text(r)));
        let mut items = vec![];
        for record in &window.rows {
            let (name, kind, value) = (text(record, "name"), text(record, "type"), record_text(record));
            let mut actions = vec![copy(view, "Copy Value", &value, "Value copied"), copy(view, "Copy Host Name", name, "Host name copied")];
            actions.extend_from_slice(&common);
            actions.push(danger(view, "Delete DNS Record", "delete-record", json!({"line": record["line"], "title": format!("{kind} record of {name}"), "value": value})));
            let mut item = Row { id: &show(&record["line"]), title: name, icon: icon("list", "blue"), accessories: vec![tag(kind, "blue")], actions, ..Row::default() }.build();
            aside(&mut item, &kit::code(&value, 10_000), &[("Type", kind.into()), ("Time to Live", format!("{} s", show(&record["ttl"])))]);
            items.push(item);
        }
        let any = !items.is_empty();
        if !any {
            items.push(window.nothing("No DNS Records", "This zone has no records that can be edited.", &common));
        }
        Page::new(format!("DNS Zone of {domain}"), window.list("Search DNS records", items, json!({"isShowingDetail": any, "searchBarAccessory": choice})))
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let kind = Self::database_module(screen).replace("sql", "SQL");
        let dir = text(screen, "dir").to_owned();
        let (title, form, empty) = match self.command.as_str() {
            "email-accounts" => ("Email Accounts".to_owned(), Some(("Create Email Account", "email-form")), "No Email Accounts"),
            "domains" => ("Domains".into(), None, "No Domains"),
            "databases" => (format!("{kind} Databases"), None, "No Databases"),
            "files" => (dir, None, "This Folder Is Empty"),
            "ftp-accounts" => ("FTP Accounts".into(), Some(("Create FTP Account", "ftp-form")), "No FTP Accounts"),
            _ => ("API Tokens".into(), Some(("Create API Token", "token-form")), "No API Tokens"),
        };
        let mut common = vec![];
        if let Some((action, name)) = form {
            common.push(view.action(action, "push", json!({"name": name, "domains": screen["domains"]})));
            kit::key(view, "n");
        }
        common.push(refresh(view));
        let window = kit::window(screen, array(&screen["rows"]), |r| {
            ["email", "domain", "database", "file", "rawmimetype", "user", "type", "name"].map(|n| text(r, n)).join(" ")
        });
        let mut items = match self.command.as_str() {
            "email-accounts" => Self::draw_email(&window.rows, view, &common),
            "domains" => Self::draw_domains(&window.rows, view, &common),
            "databases" => Self::draw_databases(&window.rows, view, &common),
            "files" => self.draw_files(&window.rows, view, &common),
            "ftp-accounts" => Self::draw_ftp(&window.rows, view, &common),
            _ => Self::draw_tokens(&window.rows, view, &common),
        };
        let any = !items.is_empty();
        if !any {
            items.push(window.nothing(empty, "There is nothing to show.", &common));
        }
        let detail = any && matches!(self.command.as_str(), "databases" | "ftp-accounts" | "api-tokens");
        Page::new(title, window.list("Search", items, json!({"isShowingDetail": detail})))
    }

    fn draw_account(screen: &Value, view: &mut View) -> Page {
        let account = &screen["account"];
        let mut markdown = String::from("## Usage\n\n");
        for usage in array(&screen["usages"]).iter().take(200) {
            let limit = number(&usage["maximum"]).filter(|m| *m > 0.0);
            let bytes_too = text(usage, "formatter").contains("bytes");
            let amount = |n: f64| if bytes_too { bytes(n) } else { n.to_string() };
            let used = number(&usage["usage"]).map_or_else(|| show(&usage["usage"]), amount);
            let limit = limit.map_or_else(|| "no limit".into(), |m| format!("of {}", amount(m)));
            markdown.push_str(&format!("- **{}**: {}, {limit}\n", ui::escape_markdown(&show(&usage["description"])), ui::escape_markdown(&used)));
        }
        let features = account["feature"].as_object();
        let on: Vec<&str> = features.into_iter().flatten().filter(|(_, v)| yes(v)).map(|(k, _)| k.as_str()).collect();
        let off: Vec<&str> = features.into_iter().flatten().filter(|(_, v)| !yes(v)).map(|(k, _)| k.as_str()).collect();
        let user = show(&account["user"]);
        // Some versions spell the second name wrong.
        let spf = if account["spf_enabled"].is_null() { &account["spf_enableds"] } else { &account["spf_enabled"] };
        let rows = [
            ("User", user.clone()),
            ("User Number", show(&account["uid"])),
            ("Domain", show(&account["domain"])),
            ("IP Address", show(&account["ip"])),
            ("Theme", show(&account["theme"])),
            ("Contact Email", show(&account["contact_email"])),
            ("DKIM", yes_no(&account["dkim_enabled"])),
            ("SPF", yes_no(spf)),
            ("Features", on.join(", ")),
            ("Features Off", off.join(", ")),
        ];
        let actions = vec![
            copy(view, "Copy IP Address", &show(&account["ip"]), "IP address copied"),
            view.action("Change Account Password", "push", json!({"name": "password-form", "user": user})),
            refresh(view),
        ];
        Page::new("Account", kit::detail(&markdown, &rows, actions))
    }

    fn draw_email_disk(screen: &Value, view: &mut View) -> Page {
        let account = &screen["disk"];
        let email = text(screen, "email");
        let quota = show(&account["humandiskquota"]);
        let used = show(&account["humandiskused"]);
        let markdown = format!("# {}\n\n{} used of {}", ui::escape_markdown(email), ui::escape_markdown(&used), ui::escape_markdown(&quota));
        let suspended = |name: &str| if yes(&account[name]) { "Suspended".to_owned() } else { "Allowed".into() };
        let rows = [
            ("Used", used),
            ("Quota", quota),
            ("Used Share", format!("{}%", show(&account["diskusedpercent"]))),
            ("Changed", time(&account["mtime"])),
            ("Login", suspended("suspended_login")),
            ("Incoming Mail", suspended("suspended_incoming")),
            ("Outgoing Mail", if yes(&account["hold_outgoing"]) { "Held".into() } else { suspended("suspended_outgoing") }),
        ];
        let actions = vec![copy(view, "Copy Email Address", email, "Email address copied"), refresh(view)];
        Page::new(email, kit::detail(&markdown, &rows, actions))
    }

    fn draw_form(name: &str, screen: &Value, view: &mut View) -> Page {
        let required = |placeholder: &str| json!({"required": true, "placeholder": placeholder});
        let domains: Vec<Value> = array(&screen["domains"]).iter().map(|d| json!([d, d])).collect();
        let first = array(&screen["domains"]).first().cloned().unwrap_or(json!(""));
        let domain = || kit::field("Dropdown", "domain", "Domain", screen, first.clone(), json!({"options": domains}));
        let check = |id: &str, title: &str, label: &str, on: bool| kit::field("Checkbox", id, title, screen, json!(on), json!({"label": label}));
        let (title, fields) = match name {
            "email-form" => ("Create Email Account", vec![
                kit::field("TextField", "email", "User Name", screen, json!(""), required("The part before the @")),
                domain(),
                kit::field("PasswordField", "password", "Password", screen, json!(""), required("At least 5 characters")),
                kit::field("TextField", "quota", "Storage (MB)", screen, json!("250"), required("0 for unlimited")),
                check("send_welcome_email", "Welcome", "Send instructions for setting up a mail program", true),
                check("skip_update_db", "Cache", "Do not update the cache of email accounts now", false),
            ]),
            "ftp-form" => ("Create FTP Account", vec![
                kit::field("TextField", "user", "User Name", screen, json!(""), required("The part before the @")),
                domain(),
                kit::field("PasswordField", "pass", "Password", screen, json!(""), required("At least 5 characters")),
                check("disallowdot", "Dots", "Remove dots from the user name", true),
            ]),
            "token-form" => ("Create API Token", vec![
                kit::field("TextField", "name", "Name", screen, json!(""), required("backup-script")),
                kit::describe("", "The token has full access to this cPanel account and does not expire. cPanel shows it only once, so it is copied to the clipboard right away."),
            ]),
            "record-form" => {
                let types: Vec<Value> = TYPES.iter().map(|(kind, holds)| json!([kind, format!("{kind}: {holds}")])).collect();
                ("Create DNS Record", vec![
                    kit::describe("Zone", text(screen, "domain")),
                    kit::field("TextField", "dname", "Name", screen, json!(""), required("www, or a full name with a dot at the end")),
                    kit::field("Dropdown", "record_type", "Type", screen, json!("A"), json!({"options": types})),
                    kit::field("TextArea", "record", "Value", screen, json!(""), required("")),
                    kit::field("TextField", "ttl", "Time to Live (seconds)", screen, json!("14400"), required("")),
                ])
            }
            _ => ("Change Account Password", vec![
                kit::describe("User", text(screen, "user")),
                kit::field("PasswordField", "oldpass", "Current Password", screen, json!(""), required("")),
                kit::field("PasswordField", "newpass", "New Password", screen, json!(""), required("")),
                check("enablemysql", "MySQL", "Change the MySQL password of the account too", false),
            ]),
        };
        let actions = vec![view.submit(title, "submit", Value::Null)];
        Page::new(title, kit::form(fields, actions))
    }

    async fn load_list(&self, screen: &mut Value) -> Result<(), Fault> {
        let mut data = match self.command.as_str() {
            "email-accounts" => self.get("Email/list_pops", &[("skip_main", "1")]).await?,
            "domains" => {
                let data = self.get("DomainInfo/list_domains", &[]).await?;
                let mut rows: Vec<Value> = data["main_domain"].as_str().map(|d| json!({"group": "main", "domain": d})).into_iter().collect();
                for (list, group) in [("addon_domains", "addon"), ("sub_domains", "sub"), ("parked_domains", "parked")] {
                    rows.extend(array(&data[list]).iter().map(|d| json!({"group": group, "domain": d})));
                }
                json!(rows)
            }
            "databases" => {
                let module = Self::database_module(screen);
                let mut data = self.get(&format!("{module}/list_databases"), &[]).await?;
                data.as_array_mut().into_iter().flatten().for_each(|d| d["kind"] = json!(module));
                data
            }
            "files" => self.get("Fileman/list_files", &[("dir", text(screen, "dir")), ("include_mime", "1")]).await?,
            "ftp-accounts" => self.get("Ftp/list_ftp_with_disk", &[]).await?,
            _ => self.get("Tokens/list", &[]).await?,
        };
        if data.is_null() {
            data = json!([]);
        }
        if !data.is_array() {
            return Err("cPanel answered without a list".into());
        }
        screen["rows"] = data;
        Ok(())
    }
}

fn bytes(amount: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let step = if amount >= 1.0 { (amount.log2() / 10.0).floor().min(4.0) as usize } else { 0 };
    let value = amount / 1024f64.powi(step as i32);
    format!("{} {}", (value * 10.0).round() / 10.0, units.get(step).unwrap_or(&"TB"))
}

impl App for CPanel {
    fn home(&self, payload: &Value) -> Value {
        match self.command.as_str() {
            "account" => json!({"name": "account"}),
            "files" => json!({"name": "list", "dir": "/"}),
            _ => json!({"name": "list", "kind": payload["argumentValues"]["database_type"]}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "list" => self.load_list(screen).await?,
            "account" => {
                let (account, usages) = tokio::join!(self.get("Variables/get_user_information", &[]), self.get("ResourceUsage/get_usages", &[]));
                (screen["account"], screen["usages"]) = (account?, usages?);
            }
            "zone" => {
                let rows = zone(&self.get("DNS/parse_zone", &[("zone", text(screen, "domain"))]).await?);
                (screen["serial"], screen["rows"]) = (json!(serial(&rows)), json!(rows));
            }
            "email-disk" => {
                let (user, domain) = text(screen, "email").split_once('@').ok_or("This is not an email address")?;
                let data = self.get("Email/list_pops_with_disk", &[("email", user), ("domain", domain), ("maxaccounts", "1"), ("novalidate", "1")]).await?;
                let found = array(&data).iter().find(|a| a["email"] == screen["email"]).or(array(&data).first());
                screen["disk"] = found.cloned().ok_or("cPanel does not know this account any more")?;
            }
            "schema" => {
                let data = self.get(&format!("{}/dump_database_schema", Self::database_module(screen)), &[("dbname", text(screen, "database"))]).await?;
                screen["content"] = json!(ui::bounded(data.as_str().unwrap_or_default(), 400_000));
            }
            "file" => {
                let data = self.get("Fileman/get_file_content", &[("dir", text(screen, "dir")), ("file", text(screen, "file"))]).await?;
                screen["content"] = data["content"].clone();
            }
            "email-form" | "ftp-form" if !screen["domains"].is_array() => {
                screen["domains"] = json!(domains_of(&self.get("DomainInfo/list_domains", &[]).await?));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "list" => self.draw_list(screen, view),
            "account" => Self::draw_account(screen, view),
            "zone" => Self::draw_zone(screen, view),
            "email-disk" => Self::draw_email_disk(screen, view),
            name @ ("schema" | "file") => {
                let content = text(screen, "content");
                let actions = vec![copy(view, "Copy Content", content, "Content copied"), refresh(view)];
                let shown = if content.trim().is_empty() { "There is nothing in it.".into() } else { kit::code(content, 300_000) };
                Page::new(text(screen, if name == "file" { "file" } else { "database" }), kit::detail(&shown, &[], actions))
            }
            name => Self::draw_form(name, screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "submit" if text(screen, "name") == "record-form" => {
                let record = new_record(&payload["formValues"]).map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                let serial = screen["serial"].as_str().ok_or("cPanel did not give the version of this zone. Go back and refresh.")?;
                let fields = [("serial", serial.to_owned()), ("zone", text(screen, "domain").into()), ("add", record.to_string())];
                self.post("DNS/mass_edit_zone", fields.map(|(n, v)| (n.to_owned(), v)).to_vec()).await?;
                Ok(After::Done("DNS Record Created".into(), text(&record, "dname").into()))
            }
            "submit" => {
                let name = text(screen, "name").to_owned();
                let form = &payload["formValues"];
                let fields = prepared(&name, form).map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                let (function, said) = match name.as_str() {
                    "email-form" => ("Email/add_pop", "Email Account Created"),
                    "ftp-form" => ("Ftp/add_ftp", "FTP Account Created"),
                    "token-form" => ("Tokens/create_full_access", "API Token Created"),
                    _ => ("UserManager/change_password", "Password Changed"),
                };
                let answer = self.post(function, fields).await?;
                let mut about = String::new();
                if name == "token-form" {
                    // cPanel never shows the token again, so losing it silently would be worse than an error.
                    let token = text(&answer, "token");
                    let copied = !token.is_empty() && ui::copy_text(ctx, token, "").await.is_ok();
                    about = if copied { "The token is on the clipboard." } else { "The token could not be copied. Revoke it and create another." }.into();
                }
                Ok(After::Done(said.into(), about))
            }
            "revoke" => {
                let name = data.as_str().unwrap_or_default();
                let about = "Programs that use this token lose access. That includes this extension, if it is the token in its settings.";
                if !kit::confirm(ctx, &format!("Revoke the API token {name}?"), about, "Revoke").await? {
                    return Ok(After::Stay);
                }
                self.post("Tokens/revoke", vec![("name".into(), name.into())]).await?;
                Ok(After::Changed("API Token Revoked".into(), name.into()))
            }
            "delete-record" => {
                let serial = screen["serial"].as_str().ok_or("cPanel did not give the version of this zone. Refresh first.")?.to_owned();
                let line = data["line"].as_u64().ok_or("Unknown record")?;
                let title = text(&data, "title");
                if !kit::confirm(ctx, &format!("Delete the {title}?"), &format!("{}\n\nThis cannot be undone.", text(&data, "value")), "Delete").await? {
                    return Ok(After::Stay);
                }
                let fields = [("serial", serial), ("zone", text(screen, "domain").into()), ("remove", line.to_string())];
                self.post("DNS/mass_edit_zone", fields.map(|(n, v)| (n.to_owned(), v)).to_vec()).await?;
                Ok(After::Changed("DNS Record Deleted".into(), title.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = CPanel { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_with_status_200_is_an_error() {
        assert_eq!(result(json!({"status": 1, "data": [1]})), Ok(json!([1])));
        assert_eq!(result(json!({"status": 0, "errors": ["Нет такой зоны."]})).unwrap_err().message, "Нет такой зоны.");
        assert!(result(json!([])).is_err());
    }

    #[test]
    fn a_zone_is_decoded() {
        let b64 = |s: &str| STANDARD.encode(s);
        let lines = json!([
            {"type": "comment", "line_index": 0, "text_b64": b64("; x")},
            {"type": "record", "line_index": 3, "record_type": "SOA", "dname_b64": b64("a.b."), "data_b64": [b64("ns"), b64("mail"), b64("2026010101")]},
            {"type": "record", "line_index": 9, "record_type": "MX", "dname_b64": b64("a.b."), "data_b64": [b64("10"), b64("mx.a.b.")]},
            {"type": "record", "line_index": 10, "record_type": "TXT", "dname_b64": "%%%", "data_b64": null},
        ]);
        let rows = zone(&lines);
        assert_eq!(rows.len(), 3);
        assert_eq!(serial(&rows).as_deref(), Some("2026010101"));
        assert_eq!(record_text(&rows[1]), "Priority: 10\nDestination: mx.a.b.");
        assert_eq!((record_text(&rows[2]), serial(&rows[1..])), (String::new(), None));
    }

    #[test]
    fn forms_are_checked() {
        let fields = |r: Result<Vec<(String, String)>, Errors>| r.unwrap_err().iter().map(|e| e.0).collect::<Vec<_>>();
        assert_eq!(fields(prepared("email-form", &json!({"email": "cPanel", "password": "1234", "quota": "-1"}))), ["email", "password", "quota"]);
        assert_eq!(fields(prepared("ftp-form", &json!({"user": "a@b"}))), ["user", "pass"]);
        assert_eq!(fields(prepared("token-form", &json!({"name": "ключ"}))), ["name"]);
        assert_eq!(fields(prepared("password-form", &json!({}))), ["oldpass", "newpass"]);
        let good = prepared("email-form", &json!({"email": "me", "domain": "a.b", "password": " spaces kept ", "quota": "0", "send_welcome_email": true})).unwrap();
        assert!(good.contains(&("password".into(), " spaces kept ".into())) && good.contains(&("send_welcome_email".into(), "1".into())));
        assert!(good.contains(&("skip_update_db".into(), "0".into())));
    }

    #[test]
    fn records_are_checked() {
        let make = |kind: &str, value: &str| new_record(&json!({"dname": "www", "ttl": "14400", "record_type": kind, "record": value}));
        assert_eq!(make("A", "192.0.2.1"), Ok(json!({"dname": "www", "ttl": 14400, "record_type": "A", "data": ["192.0.2.1"]})));
        for (kind, value) in [("A", "x"), ("AAAA", "192.0.2.1"), ("CNAME", "a b"), ("TXT", " ")] {
            assert_eq!(make(kind, value).unwrap_err()[0].0, "record", "{kind}");
        }
        assert_eq!(make("SOA", "x").unwrap_err()[0].0, "record_type");
    }

    #[test]
    fn values_come_as_numbers_or_texts() {
        assert!(yes(&json!("1")) && yes(&json!(1)) && !yes(&json!("0")) && !yes(&json!(0)) && !yes(&Value::Null) && !yes(&json!("")));
        assert_eq!((bytes(0.0), bytes(1536.0), bytes(5e15)), ("0 B".into(), "1.5 KB".into(), "4547.5 TB".into()));
        assert_eq!(domains_of(&json!({"main_domain": "a", "sub_domains": ["b"], "addon_domains": null})), ["a", "b"]);
    }
}
