//! Vanguard Backup: tasks, destinations and servers of a self-hosted Vanguard.
use crate::kit::{self, array, aside, copy, icon, note, refresh, show, tag, text, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::net::IpAddr;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const PAGES: usize = 10;
/// Vanguard refuses the type "DigitalOcean Spaces"; a Space works as a custom S3.
const KINDS: [(&str, &str); 3] = [("custom_s3", "Custom S3"), ("s3", "Amazon S3"), ("local", "Local")];

type Errors = Vec<(&'static str, String)>;

struct Vanguard {
    preferences: Value,
    command: String,
}

fn need(form: &Value, errors: &mut Errors, field: &'static str, message: &str) -> String {
    let value = text(form, field).trim().to_owned();
    if value.is_empty() {
        errors.push((field, message.into()));
    }
    value
}

fn new_destination(form: &Value) -> Result<Value, Errors> {
    let mut errors = vec![];
    let label = need(form, &mut errors, "label", "Enter a name");
    let kind = text(form, "type");
    if !KINDS.iter().any(|(known, _)| *known == kind) {
        errors.push(("type", "Choose a type".into()));
    }
    let mut body = json!({"label": label, "type": kind});
    if kind != "local" {
        for (field, message) in [("s3_access_key", "Enter the access key"), ("s3_secret_key", "Enter the secret key"), ("s3_bucket_name", "Enter the name of the bucket")] {
            body[field] = json!(need(form, &mut errors, field, message));
        }
        if kind == "s3" {
            body["custom_s3_region"] = json!(need(form, &mut errors, "custom_s3_region", "Amazon S3 needs a region such as eu-west-1"));
        } else {
            body["custom_s3_endpoint"] = json!(need(form, &mut errors, "custom_s3_endpoint", "Enter the address of the S3 service"));
            let region = text(form, "custom_s3_region").trim();
            if !region.is_empty() {
                body["custom_s3_region"] = json!(region);
            }
        }
        body["path_style_endpoint"] = json!(kit::ticked(form, "path_style_endpoint"));
    }
    if errors.is_empty() { Ok(body) } else { Err(errors) }
}

/// A backup may start at every quarter of an hour.
fn is_start(time: &str) -> bool {
    time.len() == 5 && chrono::NaiveTime::parse_from_str(time, "%H:%M").is_ok() && ["00", "15", "30", "45"].iter().any(|m| time.ends_with(m))
}

fn new_task(form: &Value) -> Result<Value, Errors> {
    let mut errors = vec![];
    let mut body = json!({"label": need(form, &mut errors, "label", "Enter a name")});
    for (field, message) in [("remote_server_id", "Choose a server"), ("backup_destination_id", "Choose a destination")] {
        match text(form, field).parse::<u64>() {
            Ok(id) => body[field] = json!(id),
            Err(_) => errors.push((field, message.into())),
        }
    }
    let kind = text(form, "type");
    match kind {
        "files" => body["source_path"] = json!(need(form, &mut errors, "source_path", "Enter the folder on the server")),
        "database" => body["database_name"] = json!(need(form, &mut errors, "database_name", "Enter the name of the database")),
        _ => errors.push(("type", "Choose what to back up".into())),
    }
    match text(form, "maximum_backups_to_keep").trim().parse::<u32>() {
        Ok(count) => body["maximum_backups_to_keep"] = json!(count),
        Err(_) => errors.push(("maximum_backups_to_keep", "Enter a whole number; 0 keeps all backups".into())),
    }
    let (frequency, time) = (text(form, "frequency"), text(form, "time_to_run_at"));
    if !matches!(frequency, "daily" | "weekly") {
        errors.push(("frequency", "Choose how often".into()));
    }
    if !is_start(time) {
        errors.push(("time_to_run_at", "Choose a time".into()));
    }
    (body["type"], body["frequency"], body["time_to_run_at"]) = (json!(kind), json!(frequency), json!(time));
    for field in ["description", "store_path"] {
        let value = text(form, field).trim();
        if !value.is_empty() {
            body[field] = json!(value);
        }
    }
    if errors.is_empty() { Ok(body) } else { Err(errors) }
}

fn new_server(form: &Value) -> Result<Value, Errors> {
    let mut errors = vec![];
    let label = need(form, &mut errors, "label", "Enter a name");
    let address = text(form, "ip_address").trim();
    if address.parse::<IpAddr>().is_err() {
        errors.push(("ip_address", "Vanguard takes only an IP address here, such as 192.0.2.10".into()));
    }
    let port = text(form, "port").trim().parse::<u16>().ok().filter(|p| *p > 0);
    if port.is_none() {
        errors.push(("port", "Enter a port from 1 to 65535".into()));
    }
    let username = need(form, &mut errors, "username", "Enter the SSH user name");
    let mut body = json!({"label": label, "ip_address": address, "port": port, "username": username});
    let password = text(form, "database_password");
    if !password.is_empty() {
        body["database_password"] = json!(password);
    }
    if errors.is_empty() { Ok(body) } else { Err(errors) }
}

impl Vanguard {
    fn api(&self) -> Result<Api, Fault> {
        let base = kit::server(&self.preferences, "vanguard_url", "Vanguard address")?;
        let token = kit::setting(&self.preferences, "api_token", "Vanguard API token", None)?;
        Ok(Api { base: format!("{base}/api"), authorization: format!("Bearer {token}"), own: true })
    }

    /// Path at the service, what one row is called, and what they are called.
    fn subject(&self) -> (&'static str, &'static str, &'static str) {
        match self.command.as_str() {
            "search-backup-destinations" => ("backup-destinations", "Backup Destination", "Backup Destinations"),
            "search-backup-tasks" => ("backup-tasks", "Backup Task", "Backup Tasks"),
            _ => ("remote-servers", "Remote Server", "Remote Servers"),
        }
    }

    fn row(&self, entry: &Value, view: &mut View, common: &[String]) -> Value {
        let (id, label) = (kit::id(&entry["id"]), text(entry, "label"));
        let mut actions = vec![copy(view, "Copy Name", label, "Name copied")];
        match self.subject().0 {
            "backup-destinations" => {
                actions.extend_from_slice(common);
                Row { id: &id, title: label, subtitle: text(entry, "type_human"), icon: icon("coin", "blue"), actions, ..Row::default() }.build()
            }
            "backup-tasks" => {
                actions.extend_from_slice(common);
                let paused = !entry["paused_at"].is_null();
                let status = text(entry, "status");
                let state = match status {
                    _ if paused => tag("Paused", "red"),
                    "ready" => tag("Ready", "green"),
                    other => tag(kit::words(other), "orange"),
                };
                let schedule = &entry["schedule"];
                let when = format!("{} at {} UTC", kit::words(text(schedule, "frequency")), show(&schedule["scheduled_utc_time"]));
                let mut item = Row { id: &id, title: label, icon: icon("clock", "blue"), accessories: vec![state], actions, ..Row::default() }.build();
                let last = show(&entry["last_run_local_time"]);
                aside(
                    &mut item,
                    &ui::escape_markdown(&ui::bounded(text(entry, "description"), 4000)),
                    &[
                        ("Server", show(&entry["remote_server_id"])),
                        ("Destination", show(&entry["backup_destination_id"])),
                        ("Schedule", if paused { "Paused".into() } else { when }),
                        ("Last Run", if last.is_empty() { "Never".into() } else { last }),
                    ],
                );
                item
            }
            _ => {
                let link = &entry["connection"];
                let address = text(link, "ip_address");
                actions.insert(0, copy(view, "Copy IP Address", address, "IP address copied"));
                actions.extend_from_slice(common);
                let state = text(&entry["status"], "connectivity");
                let color = match state {
                    "online" => "green",
                    "offline" => "red",
                    "checking" => "purple",
                    _ => "secondary",
                };
                let login = format!("{}@{address}:{}", text(link, "username"), show(&link["port"]));
                let accessories = vec![note(login), tag(kit::words(state), color)];
                Row { id: &id, title: label, icon: icon("hard-drive", "blue"), accessories, actions, ..Row::default() }.build()
            }
        }
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let (path, one, many) = self.subject();
        let common = [view.action(&format!("Add {one}"), "push", json!({"name": "form"})), refresh(view)];
        let window = kit::window(screen, array(&screen["rows"]), |e| {
            let link = &e["connection"];
            [text(e, "label"), text(e, "type_human"), text(e, "description"), text(e, "status"), text(link, "ip_address")].join(" ")
        });
        let mut rows: Vec<Value> = window.rows.iter().map(|e| self.row(e, view, &common)).collect();
        let any = !rows.is_empty();
        if !any {
            rows.push(window.nothing(&format!("No {many}"), &format!("Add the first {} to start.", one.to_lowercase()), &common));
        }
        let detail = any && path == "backup-tasks";
        Page::new(many, window.list(&format!("Search {}", many.to_lowercase()), rows, json!({"isShowingDetail": detail})))
    }

    /// Redraws the form when the choice changes which fields it has.
    fn switch(screen: &Value, view: &mut View, title: &str, first: &str, options: Value) -> (Value, String) {
        let chosen = screen["kind"].as_str().unwrap_or(first).to_owned();
        let on_change = view.callback("set", json!({"key": "kind"}));
        let mut field = kit::field("Dropdown", "type", title, screen, json!(chosen), json!({"options": options, "actionId": on_change}));
        // The latest choice counts, not the one of a failed attempt before it.
        field["props"]["defaultValue"] = json!(chosen);
        (field, chosen)
    }

    fn draw_destination_form(screen: &Value, view: &mut View) -> Vec<Value> {
        let kinds: Vec<Value> = KINDS.iter().map(|(value, title)| json!([value, title])).collect();
        let (kind, chosen) = Self::switch(screen, view, "Type", KINDS[0].0, json!(kinds));
        let need = |placeholder: &str| json!({"required": true, "placeholder": placeholder});
        let mut fields = vec![kit::field("TextField", "label", "Name", screen, json!(""), need("Nightly backups")), kind];
        if chosen == "local" {
            fields.push(kit::describe("", "The folder is chosen later, in each backup task."));
            return fields;
        }
        fields.push(kit::field("TextField", "s3_access_key", "Access Key", screen, json!(""), need("")));
        fields.push(kit::field("PasswordField", "s3_secret_key", "Secret Key", screen, json!(""), need("")));
        fields.push(kit::field("TextField", "s3_bucket_name", "Bucket", screen, json!(""), need("")));
        if chosen == "custom_s3" {
            fields.push(kit::field("TextField", "custom_s3_endpoint", "Endpoint", screen, json!(""), need("https://fra1.digitaloceanspaces.com")));
        }
        let region = json!({"required": chosen == "s3", "placeholder": if chosen == "s3" { "eu-west-1" } else { "Optional" }});
        fields.push(kit::field("TextField", "custom_s3_region", "Region", screen, json!(""), region));
        let label = json!({"label": "Put the bucket name in the path, not in the host name"});
        fields.push(kit::field("Checkbox", "path_style_endpoint", "Address Style", screen, json!(true), label));
        fields.push(kit::describe("", "The keys are sent to your Vanguard server, which stores them encrypted. This extension does not keep them."));
        fields
    }

    fn draw_task_form(screen: &Value, view: &mut View) -> Vec<Value> {
        let named = |rows: &Value, about: fn(&Value) -> String| -> Vec<Value> {
            array(rows).iter().map(|r| json!([kit::id(&r["id"]), format!("{} ({})", show(&r["label"]), about(r))])).collect()
        };
        let servers = named(&screen["servers"], |s| show(&s["connection"]["ip_address"]));
        let destinations = named(&screen["destinations"], |d| show(&d["type_human"]));
        let first = |options: &[Value]| options.first().map_or(json!(""), |o| o[0].clone());
        let times: Vec<Value> = (0..96).map(|n| format!("{:02}:{:02}", n / 4, n % 4 * 15)).map(|t| json!([t, t])).collect();
        let zone = show(&screen["timezone"]);
        let time = if zone.is_empty() { "Start Time".into() } else { format!("Start Time ({zone})") };
        let (kind, chosen) = Self::switch(screen, view, "Back Up", "files", json!([["files", "Files"], ["database", "Database"]]));
        let server = first(&servers);
        let destination = first(&destinations);
        let source = if chosen == "database" {
            kit::field("TextField", "database_name", "Database", screen, json!(""), json!({"required": true}))
        } else {
            kit::field("TextField", "source_path", "Folder on the Server", screen, json!(""), json!({"required": true, "placeholder": "/var/www/site"}))
        };
        let mut fields = vec![
            kit::field("TextField", "label", "Name", screen, json!(""), json!({"required": true})),
            kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": "Optional"})),
            kit::field("Dropdown", "remote_server_id", "Server", screen, server, json!({"options": servers})),
            kind,
            source,
            kit::field("Dropdown", "backup_destination_id", "Destination", screen, destination, json!({"options": destinations})),
            kit::field("TextField", "store_path", "Folder at the Destination", screen, json!(""), json!({"placeholder": "Optional; empty for the top folder"})),
            kit::field("TextField", "maximum_backups_to_keep", "Backups to Keep", screen, json!("5"), json!({"required": true})),
            kit::describe("", "Older backups are removed when there are more. 0 keeps all of them."),
            kit::field("Dropdown", "frequency", "How Often", screen, json!("daily"), json!({"options": [["daily", "Daily"], ["weekly", "Weekly"]]})),
            kit::field("Dropdown", "time_to_run_at", &time, screen, json!("00:00"), json!({"options": times})),
        ];
        if chosen == "database" {
            fields.push(kit::describe("", "A database backup works only if the server has a database password in Vanguard."));
        }
        if array(&screen["servers"]).is_empty() || array(&screen["destinations"]).is_empty() {
            fields.insert(0, kit::describe("Not Ready Yet", "A backup task needs a remote server and a backup destination. Add them first."));
        }
        fields
    }

    fn draw_server_form(screen: &Value, view: &mut View, actions: &mut Vec<String>) -> Vec<Value> {
        let key = text(screen, "ssh_key");
        if !key.is_empty() {
            actions.push(copy(view, "Copy Public SSH Key", key, "Public SSH key copied"));
        }
        let about = "Vanguard connects with its own SSH key. Copy the public key with the action below and add it to ~/.ssh/authorized_keys on the server. A separate user is safer than root.";
        vec![
            kit::describe("Public SSH Key", if key.is_empty() { "Vanguard did not give its public SSH key. Look it up in Vanguard." } else { about }),
            kit::field("TextField", "label", "Name", screen, json!(""), json!({"required": true})),
            kit::field("TextField", "ip_address", "IP Address", screen, json!(""), json!({"required": true, "placeholder": "192.0.2.10"})),
            kit::field("TextField", "port", "SSH Port", screen, json!("22"), json!({"required": true})),
            kit::field("TextField", "username", "SSH User", screen, json!(""), json!({"required": true})),
            kit::field("PasswordField", "database_password", "Database Password", screen, json!(""), json!({"placeholder": "Only for database backups"})),
        ]
    }
}

impl App for Vanguard {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "list"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (api, path) = (self.api()?, self.subject().0);
        if text(screen, "name") == "list" {
            let (rows, cut) = api.pages(&format!("/{path}"), "per_page=100", PAGES).await?;
            (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
        } else if path == "backup-tasks" {
            let (servers, destinations, user) = tokio::join!(
                api.pages("/remote-servers", "per_page=100", PAGES),
                api.pages("/backup-destinations", "per_page=100", PAGES),
                api.get("/user"),
            );
            (screen["servers"], screen["destinations"]) = (json!(servers?.0), json!(destinations?.0));
            // The form works without the time zone.
            screen["timezone"] = user.map(|u| u["data"]["account_settings"]["timezone"].clone()).unwrap_or_default();
        } else if path == "remote-servers" {
            screen["ssh_key"] = api.get("/ssh-key").await.map(|k| json!(show(&k["public_key"]))).unwrap_or_default();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "name") == "list" {
            return self.draw_list(screen, view);
        }
        let (path, one, _) = self.subject();
        let title = format!("Add {one}");
        let mut actions = vec![view.submit(&title, "add", Value::Null)];
        let fields = match path {
            "backup-destinations" => Self::draw_destination_form(screen, view),
            "backup-tasks" => Self::draw_task_form(screen, view),
            _ => Self::draw_server_form(screen, view, &mut actions),
        };
        Page::new(title, kit::form(fields, actions))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "add" {
            return Ok(After::Redraw);
        }
        let (form, (path, one, _)) = (&payload["formValues"], self.subject());
        let body = match path {
            "backup-destinations" => new_destination(form),
            "backup-tasks" => new_task(form),
            _ => new_server(form),
        }
        .map_err(|errors| kit::invalid(screen, payload, &errors))?;
        kit::typed(screen, payload);
        self.api()?.write(Method::POST, &format!("/{path}"), Body::Json(body)).await?;
        Ok(After::Done(format!("{one} Added"), text(form, "label").trim().into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Vanguard { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(result: Result<Value, Errors>) -> Vec<&'static str> {
        result.unwrap_err().iter().map(|e| e.0).collect()
    }

    #[test]
    fn a_destination_needs_what_its_type_needs() {
        assert_eq!(new_destination(&json!({"label": " Диск ", "type": "local", "s3_secret_key": "x"})), Ok(json!({"label": "Диск", "type": "local"})));
        let form = json!({"label": "a", "type": "custom_s3", "s3_access_key": "k", "s3_secret_key": "s", "s3_bucket_name": "b", "path_style_endpoint": true});
        assert_eq!(names(new_destination(&form)), ["custom_s3_endpoint"]);
        let mut amazon = form.clone();
        amazon["type"] = json!("s3");
        assert_eq!(names(new_destination(&amazon)), ["custom_s3_region"]);
        assert_eq!(names(new_destination(&json!({"type": "digitalocean_spaces"}))).first(), Some(&"label"));
    }

    #[test]
    fn a_task_backs_up_files_or_a_database() {
        let form = json!({
            "label": "a", "remote_server_id": "3", "backup_destination_id": "4", "type": "files", "source_path": "/var",
            "maximum_backups_to_keep": "0", "frequency": "daily", "time_to_run_at": "23:45", "description": " ",
        });
        let body = new_task(&form).unwrap();
        assert_eq!((&body["remote_server_id"], &body["maximum_backups_to_keep"]), (&json!(3), &json!(0)));
        assert!(body.get("description").is_none() && body.get("database_name").is_none());
        let mut database = form.clone();
        database["type"] = json!("database");
        assert_eq!(names(new_task(&database)), ["database_name"]);
        assert_eq!(names(new_task(&json!({}))).len(), 7);
        for bad in ["24:00", "10:20", "1:15", "", "ночь"] {
            assert!(!is_start(bad), "{bad}");
        }
    }

    #[test]
    fn a_server_needs_an_ip_address() {
        let form = json!({"label": "a", "ip_address": "2001:db8::1", "port": "22", "username": "u"});
        assert_eq!(new_server(&form), Ok(json!({"label": "a", "ip_address": "2001:db8::1", "port": 22, "username": "u"})));
        assert_eq!(names(new_server(&json!({"label": "a", "ip_address": "host.example", "port": "0"}))), ["ip_address", "port", "username"]);
    }
}
