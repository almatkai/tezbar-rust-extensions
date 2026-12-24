//! Infisical: projects, their folders and secrets.
//!
//! The access token of the machine identity is kept in memory only. Secret values are hidden
//! until the user asks for them.
use crate::kit::{self, array, aside, copy, danger, icon, refresh, show, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const HIDDEN: &str = "••••••••";

/// The login it belongs to, and the token.
static TOKEN: Mutex<Option<(String, String)>> = Mutex::new(None);

struct Client {
    site: String,
    id: String,
    secret: String,
}

/// A message, or the complaints about each field.
fn said(body: &Value) -> String {
    match &body["message"] {
        Value::Array(parts) => parts
            .iter()
            .map(|p| {
                let place = array(&p["path"]).iter().map(kit::id).collect::<Vec<_>>().join(".");
                if place.is_empty() { show(&p["message"]) } else { format!("{place}: {}", show(&p["message"])) }
            })
            .collect::<Vec<_>>()
            .join("; "),
        other => show(other),
    }
}

impl Client {
    fn new(preferences: &Value) -> Result<Self, Fault> {
        let site = kit::server_address(text(preferences, "siteUrl")).map_err(|error| Fault::setup("Check the Site URL", error, None))?;
        let link = format!("{site}/organization/access-management");
        let get = |name, label| kit::setting(preferences, name, label, ("Open Infisical", &link));
        Ok(Self { id: get("clientId", "client ID")?, secret: get("clientSecret", "client secret")?, site })
    }

    fn login_name(&self) -> String {
        format!("{}\n{}\n{}", self.site, self.id, self.secret)
    }

    async fn token(&self) -> Result<String, Fault> {
        let known = TOKEN.lock().ok().and_then(|t| t.clone()).filter(|t| t.0 == self.login_name());
        if let Some((_, token)) = known {
            return Ok(token);
        }
        let url = format!("{}/api/v1/auth/universal-auth/login", self.site);
        let reply = kit::read(|| kit::reach(web::Request::post(url.as_str(), json!({"clientId": self.id, "clientSecret": self.secret})))).await?;
        let token = show(&kit::accepted(reply, said)?.json()?["accessToken"]);
        if token.is_empty() || !kit::sendable(&token) {
            return Err("Infisical did not answer the login with a usable token.".into());
        }
        if let Ok(mut place) = TOKEN.lock() {
            *place = Some((self.login_name(), token.clone()));
        }
        Ok(token)
    }

    /// Logs in again if the token has expired. A refused request changed nothing, so it may be
    /// sent a second time.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut again = true;
        loop {
            let token = self.token().await?;
            let request = || {
                let request = kit::reach(web::Request::new(method.clone(), format!("{}/api/{path}", self.site))).bearer(&token).timeout(20);
                match &body {
                    Some(body) => request.body(web::Body::Json(body.clone())),
                    None => request,
                }
            };
            let reply = if method == Method::GET { kit::read(request).await? } else { kit::write(request()).await? };
            if reply.status == 401 {
                if let Ok(mut place) = TOKEN.lock() {
                    *place = None;
                }
                if again {
                    again = false;
                    continue;
                }
            }
            let reply = kit::accepted(reply, said)?;
            return if method == Method::GET { Ok(reply.json()?) } else { Ok(reply.json().unwrap_or_default()) };
        }
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.call(Method::GET, path, None).await
    }
}

/// A value for a .env file. It is only quoted if it has to be.
fn env_value(value: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "_-./:@%+,=?&*~^!;|<>()[]{}".contains(c);
    if value.chars().all(plain) {
        value.into()
    } else if !value.contains(['\'', '\n', '\r']) {
        format!("'{value}'")
    } else {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r").replace('$', "\\$"))
    }
}

/// All readable secrets as a .env file, and how many are left out.
fn env_file(secrets: &[Value]) -> (String, usize) {
    let readable = secrets.iter().filter(|s| s["secretValueHidden"] != true);
    let lines: String = readable.clone().map(|s| format!("{}={}\n", text(s, "secretKey"), env_value(text(s, "secretValue")))).collect();
    (lines, secrets.len() - readable.count())
}

fn file_name(project: &str, environment: &str, millis: i64) -> String {
    let safe = |raw: &str| -> String {
        let name: String = raw.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c } else { '-' }).take(80).collect();
        name.trim_matches('-').to_owned()
    };
    let (project, environment) = (safe(project), safe(environment));
    let project = if project.is_empty() { "secrets".into() } else { project };
    let tail = if environment.is_empty() || environment == "production" { String::new() } else { format!(".{environment}") };
    format!("{project}-{millis}.env{tail}")
}

fn downloads() -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    if let Some(folder) = std::env::var_os("TEZBAR_W14_DOWNLOADS") {
        return Some(folder.into());
    }
    dirs::download_dir()
}

/// Never replaces a file, and keeps other users out where the system has such permissions.
fn save_new(path: &Path, content: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(content.as_bytes())
}

fn sub_path(path: &str, folder: &str) -> String {
    format!("{}/{folder}", path.trim_end_matches('/'))
}

struct Infisical {
    preferences: Value,
}

impl Infisical {
    fn project_link(&self, id: &str) -> String {
        let site = kit::server_address(text(&self.preferences, "siteUrl")).unwrap_or_default();
        format!("{site}/projects/secret-management/{}/overview", enc(id))
    }

    fn draw_projects(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let rows = array(&screen["rows"]);
        let mut children: Vec<Value> = kit::cut_note(rows.len()).into_iter().collect();
        for project in rows.iter().take(kit::MOST) {
            let (id, name, slug) = (text(project, "id"), text(project, "name"), text(project, "slug"));
            let environments = array(&project["environments"]);
            let brief = json!({"id": id, "name": name, "slug": slug, "environments": environments});
            let mut actions = vec![];
            if let Some(first) = environments.first() {
                actions.push(view.action("Show Secrets", "push", json!({"name": "secrets", "project": brief, "env": first["slug"], "path": "/"})));
            }
            actions.push(view.action("Show Details", "push", json!({"name": "details", "project": brief})));
            actions.push(view.action("Open in Infisical", "open", self.project_link(id)));
            actions.push(copy(view, "Copy Project ID", id, "Project ID copied"));
            actions.push(again.clone());
            children.push(Row { id, title: name, subtitle: slug, icon: icon("app-window-list", "yellow"), actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Projects", "The machine identity has no access to a project of this organization.", &[again]));
        }
        Page::new("Infisical Projects", kit::list(children, json!({"searchBarPlaceholder": "Search projects"})))
    }

    fn draw_details(&self, screen: &Value, view: &mut View) -> Page {
        let project = &screen["details"];
        let (id, name, slug) = (text(&screen["project"], "id"), text(&screen["project"], "name"), text(&screen["project"], "slug"));
        let actions = vec![
            copy(view, "Copy Project Slug", slug, "Project slug copied"),
            copy(view, "Copy Project ID", id, "Project ID copied"),
            view.action("Open in Infisical", "open", self.project_link(id)),
            refresh(view),
        ];
        let environments: Vec<String> = array(&project["environments"]).iter().map(|e| show(&e["name"])).collect();
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(name), ui::escape_markdown(&ui::bounded(text(project, "description"), 10_000)));
        let rows = [
            ("Name", name.into()),
            ("Slug", slug.into()),
            ("Environments", environments.join(", ")),
            ("Secret Sharing", show(&project["secretSharing"])),
            ("Legacy Snapshots", show(&project["showSnapshotsLegacy"])),
            ("Versions Kept", show(&project["pitVersionLimit"])),
            ("Delete Protection", show(&project["hasDeleteProtection"])),
        ];
        Page::new(name, kit::detail(&markdown, &rows, actions))
    }

    fn draw_secrets(&self, screen: &Value, view: &mut View) -> Page {
        let (project, environment, path) = (&screen["project"], text(screen, "env"), text(screen, "path"));
        let (secrets, folders) = (array(&screen["secrets"]), array(&screen["folders"]));
        let shown = screen["shown"] == true;
        let again = refresh(view);
        let add = view.action("Add Secret", "push", json!({"name": "form", "project": project, "env": environment, "path": path}));
        kit::key(view, "n");
        let folder_rows: Vec<Value> = folders
            .iter()
            .take(kit::MOST)
            .map(|folder| {
                let name = text(folder, "name");
                let open = view.action("Open Folder", "push", json!({"name": "secrets", "project": project, "env": environment, "path": sub_path(path, name)}));
                Row { id: &format!("folder-{name}"), title: name, icon: icon("folder", "yellow"), actions: vec![open, add.clone(), again.clone()], ..Row::default() }.build()
            })
            .collect();
        let toggle = view.action(if shown { "Hide Values" } else { "Reveal Values" }, "put", json!({"shown": !shown}));
        let save = view.action("Save All as .env", "save-env", Value::Null);
        let copy_all = view.action("Copy All as .env", "copy-env", Value::Null);
        let site = view.action("Open in Infisical", "open", self.project_link(text(project, "id")));
        // The whole view has a size limit, so long values are cut when there are many.
        let room = 1_000_000 / secrets.len().clamp(1, kit::MOST);
        let secret_rows: Vec<Value> = secrets
            .iter()
            .take(kit::MOST)
            .map(|secret| {
                let (key, value, unreadable) = (text(secret, "secretKey"), text(secret, "secretValue"), secret["secretValueHidden"] == true);
                let mut actions = vec![toggle.clone()];
                if !unreadable {
                    actions.push(copy(view, "Copy Secret", value, "Secret copied"));
                }
                actions.push(view.action("Edit Secret", "push", json!({"name": "form", "project": project, "env": environment, "path": path, "key": key})));
                actions.extend([save.clone(), copy_all.clone(), add.clone(), site.clone(), again.clone()]);
                actions.push(danger(view, "Delete Secret", "delete", json!({"key": key})));
                let content = if unreadable {
                    "This machine identity may not read the value.".into()
                } else if value.is_empty() {
                    "The value is empty.".into()
                } else if shown {
                    kit::code(value, room.min(20_000))
                } else {
                    HIDDEN.into()
                };
                let tags: Vec<String> = array(&secret["tags"]).iter().map(|t| if t.is_string() { show(t) } else { show(&t["name"]) }).collect();
                let id = kit::id(&secret["id"]);
                let mut item = Row { id: if id.is_empty() { key } else { &id }, title: key, icon: icon("key", "yellow"), actions, ..Row::default() }.build();
                aside(&mut item, &content, &[("Tags", tags.join(", ")), ("Comment", show(&secret["secretComment"]))]);
                item
            })
            .collect();
        let mut children: Vec<Value> = kit::cut_note(secrets.len()).into_iter().collect();
        if !folder_rows.is_empty() {
            children.push(ui::section("Folders", folder_rows));
        }
        let detailed = !secret_rows.is_empty();
        if detailed {
            children.push(ui::section("Secrets", secret_rows));
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "Nothing Here", "There are no secrets or folders in this place.", &[add, site, again]));
        }
        let options: Vec<(&str, &str)> = array(&project["environments"]).iter().map(|e| (text(e, "slug"), text(e, "name"))).collect();
        let dropdown = kit::choice(view, "Environment", "env", environment, true, &options);
        let title = if path == "/" { text(project, "name").to_owned() } else { format!("{} {path}", text(project, "name")) };
        Page::new(title, kit::list(children, json!({"isShowingDetail": detailed, "searchBarAccessory": dropdown, "searchBarPlaceholder": "Search secrets"})))
    }

    fn draw_form(screen: &Value, view: &mut View) -> Page {
        let key = screen["key"].as_str();
        let place = format!("{}, {} {}", text(&screen["project"], "name"), text(screen, "env"), text(screen, "path"));
        let mut fields = vec![
            kit::describe("Place", &place),
            kit::field("TextField", "key", "Name", screen, json!(key.unwrap_or_default()), json!({"placeholder": "DATABASE_URL", "required": true})),
            kit::field("PasswordField", "secretValue", "Value", screen, json!(""), json!({"placeholder": if key.is_some() { "Leave empty to keep the value" } else { "May be empty" }})),
        ];
        if key.is_some() {
            fields.push(kit::field("Checkbox", "clear", "Empty", screen, json!(false), json!({"label": "Make the value empty"})));
        }
        let (title, button) = if key.is_some() { ("Edit Secret", "Save Secret") } else { ("Add Secret", "Create Secret") };
        let actions = vec![view.submit(button, "save", Value::Null)];
        Page::new(title, kit::form(fields, actions))
    }

    /// What every request about a secret says about its place.
    fn place(screen: &Value) -> Value {
        json!({"workspaceId": screen["project"]["id"], "environment": screen["env"], "secretPath": screen["path"], "type": "shared"})
    }

    async fn save(client: &Client, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let (key, value, old) = (text(form, "key").trim(), text(form, "secretValue"), screen["key"].as_str().map(str::to_owned));
        if key.is_empty() || key.contains(char::is_whitespace) || key.contains(['/', ':']) {
            return Err(kit::invalid(screen, payload, &[("key", "Enter a name without spaces, slashes or colons".into())]));
        }
        kit::typed(screen, payload);
        let mut body = Self::place(screen);
        let (method, name) = match &old {
            Some(old) => {
                if kit::ticked(form, "clear") {
                    body["secretValue"] = json!("");
                } else if !value.is_empty() {
                    body["secretValue"] = json!(value);
                }
                if key != old {
                    body["newSecretName"] = json!(key);
                }
                (Method::PATCH, old.as_str())
            }
            None => {
                body["secretValue"] = json!(value);
                (Method::POST, key)
            }
        };
        if old.is_some() && body.get("secretValue").is_none() && body.get("newSecretName").is_none() {
            return Err(Fault::titled("Nothing Changed", "Enter a new name or a new value."));
        }
        let answer = client.call(method, &format!("v3/secrets/raw/{}", enc(name)), Some(body)).await?;
        let done = if answer["approval"].is_object() { "Waiting for Approval" } else if old.is_some() { "Secret Saved" } else { "Secret Created" };
        Ok(After::Done(done.into(), key.into()))
    }
}

impl App for Infisical {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "projects"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let client = Client::new(&self.preferences)?;
        match text(screen, "name") {
            "projects" => {
                let organization = kit::setting(&self.preferences, "organizationId", "organization ID", ("Open Infisical", &client.site))?;
                screen["rows"] = client.get(&format!("v2/organizations/{}/workspaces", enc(&organization))).await?["workspaces"].take();
            }
            "details" => {
                let mut answer = client.get(&format!("v2/workspace/{}", enc(text(&screen["project"], "slug")))).await?;
                // Some versions put the project into an envelope.
                screen["details"] = if answer["project"].is_object() { answer["project"].take() } else { answer };
            }
            "secrets" => {
                let query = format!("workspaceId={}&environment={}", enc(text(&screen["project"], "id")), enc(text(screen, "env")));
                let path = enc(text(screen, "path"));
                let folders = format!("v1/folders?{query}&path={path}");
                let secrets = format!("v3/secrets/raw?{query}&secretPath={path}&expandSecretReferences=true");
                // The first request logs in, so the second finds the token.
                let folders = client.get(&folders).await?;
                let mut secrets = client.get(&secrets).await?;
                screen["folders"] = folders["folders"].clone();
                screen["secrets"] = secrets["secrets"].take();
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "details" => self.draw_details(screen, view),
            "secrets" => self.draw_secrets(screen, view),
            "form" => Self::draw_form(screen, view),
            _ => self.draw_projects(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => Self::save(&Client::new(&self.preferences)?, payload, screen).await,
            "delete" => {
                let key = text(&data, "key");
                let place = format!("{} in {}, {}", text(screen, "path"), text(screen, "env"), text(&screen["project"], "name"));
                if !kit::confirm(ctx, &format!("Delete the secret {key}?"), &format!("It is deleted from {place}. Programs that read it will fail."), "Delete").await? {
                    return Ok(After::Stay);
                }
                let client = Client::new(&self.preferences)?;
                let answer = client.call(Method::DELETE, &format!("v3/secrets/raw/{}", enc(key)), Some(Self::place(screen))).await?;
                let done = if answer["approval"].is_object() { "Waiting for Approval" } else { "Secret Deleted" };
                Ok(After::Changed(done.into(), key.into()))
            }
            "copy-env" | "save-env" => {
                let (content, missing) = env_file(array(&screen["secrets"]));
                let mut note = if missing > 0 { format!("{missing} unreadable values were left out.") } else { String::new() };
                if verb == "copy-env" {
                    ui::checked(sdk::copy(ctx, &content).await?, "Tezbar could not write to clipboard")?;
                    return Ok(After::Said("Copied as .env".into(), note));
                }
                let folder = downloads().ok_or("The Downloads folder was not found.")?;
                let name = file_name(text(&screen["project"], "name"), text(screen, "env"), chrono::Utc::now().timestamp_millis());
                let path = folder.join(&name);
                tokio::task::spawn_blocking(move || save_new(&path, &content))
                    .await
                    .map_err(|_| "Saving was interrupted.")?
                    .map_err(|_| Fault::titled("Not Saved", "The file could not be written to the Downloads folder."))?;
                note = format!("{name} in Downloads. {note}").trim().to_owned();
                Ok(After::Said("Saved".into(), note))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Infisical { preferences: payload["preferences"].clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_quoted_only_when_needed() {
        for (value, wanted) in [
            ("postgres://u:p@h:5432/db", "postgres://u:p@h:5432/db"),
            ("", ""),
            ("два слова", "'два слова'"),
            ("a#b", "'a#b'"),
            ("it's", "\"it's\""),
            ("one\ntwo $X \"q\" \\", "\"one\\ntwo \\$X \\\"q\\\" \\\\\""),
        ] {
            assert_eq!(env_value(value), wanted);
        }
    }

    #[test]
    fn unreadable_secrets_stay_out_of_the_file() {
        let secrets = [json!({"secretKey": "A", "secretValue": "1"}), json!({"secretKey": "B", "secretValue": "<hidden>", "secretValueHidden": true})];
        assert_eq!(env_file(&secrets), ("A=1\n".into(), 1));
        assert_eq!(env_file(&[]), (String::new(), 0));
    }

    #[test]
    fn file_names_cannot_leave_the_folder() {
        assert_eq!(file_name("My Shop", "production", 5), "My-Shop-5.env");
        assert_eq!(file_name("../../etc", "dev", 5), "etc-5.env.dev");
        assert_eq!(file_name("Магазин", "a/b", 5), "Магазин-5.env.a-b");
        assert_eq!(file_name("🛒", "", 5), "secrets-5.env");
    }

    #[test]
    fn a_file_is_never_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.env");
        save_new(&path, "A=1\n").unwrap();
        assert!(save_new(&path, "B=2\n").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "A=1\n");
    }

    #[test]
    fn folders_and_errors_are_read() {
        assert_eq!((sub_path("/", "a"), sub_path("/a", "b")), ("/a".into(), "/a/b".into()));
        assert_eq!(said(&json!({"message": [{"path": ["body", "name"], "message": "Required"}]})), "body.name: Required");
        assert_eq!(said(&json!({"message": "Нет"})), "Нет");
    }
}
