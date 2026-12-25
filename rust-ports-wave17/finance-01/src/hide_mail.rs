//! Email aliases of HideMail, on hidemail.app or another server with the same API.
use crate::kit::{self, text, After, App, Fact, Fault, Page, Row, View};
use chrono::{DateTime, Local, NaiveDateTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const SERVICE: &str = "HideMail";
const STORE: &str = "view";
const NOTE_LIMIT: usize = 255;
const PAGE: u64 = 100;
/// 5,000 aliases. More would make the list too large to show.
const PAGES: u64 = 50;

struct Mail {
    key: String,
    /// `https://` and the host, or why the setting cannot be used.
    host: Result<String, String>,
}

/// The server from the settings. The key goes there, so it is always reached over HTTPS.
fn origin(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok("https://hidemail.app".into());
    }
    let lower = raw.to_ascii_lowercase();
    let start = ["https://", "http://"].iter().find(|scheme| lower.starts_with(**scheme)).map_or(0, |scheme| scheme.len());
    let host = raw.get(start..).unwrap_or_default().trim_end_matches('/');
    url::Url::parse(&format!("https://{host}"))
        .ok()
        .filter(|url| url.host_str().is_some_and(|h| !h.is_empty()) && url.username().is_empty() && url.password().is_none())
        .map(|url| url.origin().ascii_serialization())
        .ok_or_else(|| "The HideMail Host in the settings is not a valid address".into())
}

/// "2026-01-31 08:00:00" in UTC, in the user's own time.
fn local_time(raw: &str) -> String {
    let utc = NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M:%S").map(|time| time.and_utc()).or_else(|_| raw.trim().parse::<DateTime<Utc>>());
    utc.map_or_else(|_| ui::clean_line(raw, 40), |time| time.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
}

impl Mail {
    fn new(payload: &Value) -> Self {
        let preferences = &payload["preferences"];
        Self { key: text(preferences, "api_key").trim().to_owned(), host: origin(text(preferences, "host")) }
    }

    fn host(&self) -> &str {
        self.host.as_deref().unwrap_or("https://hidemail.app")
    }

    fn page(&self, path: &str) -> String {
        format!("{}{path}", self.host())
    }

    fn missing_key(&self, title: &str, message: &str) -> Fault {
        Fault::setup(title, message, Some(("Open API Tokens Page", &self.page("/user/api-tokens"))))
    }

    fn ready(&self) -> Result<(), Fault> {
        if let Err(reason) = &self.host {
            return Err(Fault::setup("Check the Host", reason.clone(), None));
        }
        if self.key.is_empty() {
            return Err(self.missing_key("Set Up HideMail", "Create an API token on the HideMail website and paste it into the extension settings."));
        }
        Ok(())
    }

    fn request(&self, method: Method, path: &str, body: Body) -> Request {
        Request::new(method, format!("{}/api/v1{path}", self.host()))
            .bearer(&self.key)
            .header("Accept", "application/json")
            .header("X-Custom-Agent", "Tezbar")
            .header("X-Custom-Agent-Version", env!("CARGO_PKG_VERSION"))
            .body(body)
    }

    fn refused(&self) -> Fault {
        self.missing_key("API Key Not Accepted", "HideMail says this API key is wrong or was removed. Create a new token and paste it into the extension settings.")
    }

    /// Sends a change once.
    async fn change(&self, method: Method, path: &str, body: Value) -> Result<Reply, Fault> {
        self.ready()?;
        let reply = kit::write(self.request(method, path, Body::Json(body))).await?;
        if reply.status == 401 { Err(self.refused()) } else { Ok(reply) }
    }

    /// Makes an alias and copies it. The text says what happened.
    async fn create(&self, ctx: &ExtensionContext, note: &str) -> Result<String, Fault> {
        let note = ui::clean_line(note, 4 * NOTE_LIMIT);
        let description = if note.is_empty() { "Tezbar".into() } else { format!("{note} (Tezbar)") };
        let reply = self.change(Method::POST, "/email/create", json!({"description": description})).await?;
        let answer = match reply.json() {
            Ok(answer) => answer,
            Err(_) => return kit::judge(reply, SERVICE).map(|_| String::new()),
        };
        let message = ui::clean_line(text(&answer, "message"), 300);
        if !message.is_empty() {
            // For example: the plan has no aliases left. HideMail names the page that helps.
            let link = text(&answer, "messageLink");
            ui::open_url(ctx, if link.is_empty() { self.page("/dashboard") } else { link.to_owned() }.as_str()).await?;
            return Err(Fault::titled("HideMail Says", message));
        }
        let email = ui::clean_line(text(&answer, "email"), 320);
        if email.is_empty() {
            return kit::judge(reply, SERVICE).and(Err(Fault::titled("No Email Alias", "HideMail did not send a new address. Try again later.")));
        }
        ui::copy_text(ctx, &email, "").await.map_err(|error| Fault::titled("Not Copied", format!("The alias {email} was created. {error}")))?;
        Ok(format!("Copied {email}"))
    }

    async fn all(&self) -> Result<Vec<Value>, Fault> {
        self.ready()?;
        let mut rows = vec![];
        for page in 1..=PAGES {
            let path = format!("/aliases?page[number]={page}&page[size]={PAGE}");
            let reply = kit::read(|| self.request(Method::GET, &path, Body::Empty)).await?;
            if reply.status == 401 {
                return Err(self.refused());
            }
            let answer = kit::judge(reply, SERVICE)?;
            let Some(data) = answer["data"].as_array() else {
                return Err(Fault::titled("Unreadable Answer", "HideMail sent no list of aliases. Try again later."));
            };
            rows.extend(data.iter().filter(|row| !text(row, "email").is_empty()).cloned());
            if data.is_empty() || page * PAGE >= answer["total"].as_u64().unwrap_or(0) {
                break;
            }
        }
        Ok(rows)
    }
}

fn number(value: &Value) -> String {
    let shown = kit::id(value);
    if shown.is_empty() { "0".into() } else { shown }
}

impl App for Mail {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "list"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") != "list" {
            return Ok(());
        }
        let saved = sdk::read_store(ctx, STORE).await?;
        kit::set(screen, "filter", json!(match text(&saved, "filter") { "active" => "active", "inactive" => "inactive", _ => "all" }));
        kit::set(screen, "details", json!(saved["details"] == true));
        kit::set(screen, "rows", Value::Array(self.all().await?));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "note" {
            let save = view.submit("Save Note", "save", Value::Null);
            let fields = vec![
                kit::describe("Alias", text(screen, "email")),
                kit::field("TextField", "note", "Note", screen, screen["note"].clone(), json!({"placeholder": "What is this address for?", "required": true})),
            ];
            return Page::new("Edit Note", kit::form(fields, vec![save]));
        }
        let (filter, details) = (text(screen, "filter"), screen["details"] == true);
        let menu = view.dropdown("Filter by status", filter, "filter", [("all", "All Aliases"), ("active", "Active"), ("inactive", "Inactive")].into_iter());
        let dashboard = self.page("/dashboard");
        let shown: Vec<&Value> = kit::array(&screen["rows"]).iter().filter(|row| filter == "all" || (row["is_active"] == true) == (filter == "active")).collect();
        let limit = kit::limit(screen);
        let mut rows = vec![];
        for alias in shown.iter().take(limit) {
            let (email, note, active) = (text(alias, "email"), ui::clean_line(text(alias, "note"), 1000), alias["is_active"] == true);
            let mut actions = vec![kit::copy(view, "Copy Address", email, "Copied Address")];
            actions.push(view.action("Edit Note", "push", json!({"kind": "note", "email": email, "note": note})));
            kit::key(view, "e");
            actions.push(view.action(if active { "Deactivate" } else { "Activate" }, "toggle", json!({"email": email, "on": !active})));
            actions.push(view.action(if details { "Hide Details" } else { "Show Details" }, "details", !details));
            kit::key(view, "d");
            actions.push(view.action("Open Dashboard", "open", dashboard.as_str()));
            actions.push(kit::refresh(view));
            let (forwarded, blocked) = (number(&alias["total_forwarded"]), number(&alias["total_blocked"]));
            let (created, updated) = (local_time(text(alias, "created_at")), local_time(text(alias, "updated_at")));
            let mut row = Row {
                id: email,
                title: email,
                subtitle: if details { "" } else { &note },
                icon: if active { kit::glyph("✉", "green") } else { kit::glyph("○", "gray") },
                accessories: if details { vec![] } else { vec![kit::note(format!("Forwarded {forwarded}")), kit::note(format!("Blocked {blocked}")), kit::note(created.clone())] },
                keywords: note.split_whitespace().map(str::to_owned).collect(),
                actions,
            }
            .build();
            if details {
                kit::aside(&mut row, "", vec![
                    Fact::Label("Email", email.into()),
                    Fact::Tags("Status", vec![if active { ("Active".into(), "green") } else { ("Inactive".into(), "gray") }]),
                    Fact::Label("Note", if note.is_empty() { "None".into() } else { note.clone() }),
                    Fact::Line,
                    Fact::Label("Forwarded", forwarded),
                    Fact::Label("Blocked", blocked),
                    Fact::Line,
                    Fact::Label("Created", created),
                    Fact::Label("Updated", updated),
                ]);
            }
            rows.push(row);
        }
        if rows.is_empty() {
            let actions = vec![view.action("Open Dashboard", "open", dashboard.as_str()), kit::refresh(view)];
            let message = if filter == "all" { "Create one with “Create Random Email Alias”." } else { "Choose “All Aliases” above to see the others." };
            rows.push(ui::empty("List.EmptyView", "No Aliases Found", message, &actions));
        }
        let mut props = json!({"searchBarPlaceholder": "Search addresses and notes", "searchBarAccessory": menu, "isShowingDetail": details});
        if shown.len() > limit {
            props["pagination"] = json!({"hasMore": true, "pageSize": kit::ROWS});
        }
        Page::new("Email Aliases", kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "filter" => {
                let choice = payload["formValues"]["value"].clone();
                kit::set(screen, "filter", choice.clone());
                kit::remember(ctx, STORE, "filter", choice).await?;
                Ok(After::Redraw)
            }
            "details" => {
                kit::set(screen, "details", data.clone());
                kit::remember(ctx, STORE, "details", data).await?;
                Ok(After::Redraw)
            }
            "toggle" => {
                let on = data["on"] == true;
                let (method, path) = if on { (Method::POST, "/active-aliases") } else { (Method::DELETE, "/delete-aliases") };
                let reply = self.change(method, path, json!({"email": data["email"]})).await?;
                if !reply.ok() {
                    kit::judge(reply, SERVICE)?;
                }
                Ok(After::Changed(if on { "Alias Activated" } else { "Alias Deactivated" }.into(), text(&data, "email").into()))
            }
            "save" => {
                let note = ui::clean_line(text(&payload["formValues"], "note"), 8 * NOTE_LIMIT);
                let length = note.chars().count();
                if length == 0 || length > NOTE_LIMIT {
                    let problem = if length == 0 { "Write a note".into() } else { format!("The note can have {NOTE_LIMIT} characters; this one has {length}") };
                    return Err(kit::invalid(screen, payload, &[("note".into(), problem)]));
                }
                kit::typed(screen, payload);
                let reply = self.change(Method::PATCH, "/aliases", json!({"email": screen["email"], "note": note})).await?;
                if !reply.ok() {
                    let said = reply.json().map(|answer| ui::clean_line(text(&answer, "message"), 300)).unwrap_or_default();
                    if !said.is_empty() {
                        return Err(Fault::titled("Note Not Saved", said));
                    }
                    kit::judge(reply, SERVICE)?;
                }
                Ok(After::Done("Note Saved".into(), text(screen, "email").into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// The form of "Create Random Email Alias".
struct Create(Mail);

impl App for Create {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        self.0.ready()
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let actions = vec![view.submit("Create Email Alias", "create", Value::Null), view.action("Open Dashboard", "open", self.0.page("/dashboard"))];
        let note = kit::field("TextField", "note", "Note (Optional)", screen, json!(""), json!({"placeholder": "What is this address for?"}));
        Page::new("Create Email Alias", kit::form(vec![note], actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "create" {
            return Ok(After::Redraw);
        }
        kit::typed(screen, payload);
        self.0.create(ctx, text(&payload["formValues"], "note")).await.map(|said| After::Said(said, String::new()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mail = Mail::new(payload);
    match command {
        "index" if op != "extension:run-command" => Ok(sdk::unchanged()),
        "index" => match mail.create(ctx, text(&payload["argumentValues"], "note")).await {
            Ok(said) => Ok(sdk::no_view(&said)),
            Err(fault) => {
                if let Some((_, link)) = &fault.link {
                    // Nothing else is on screen, so bring up the two places where a key is made and set.
                    ui::open_url(ctx, link).await?;
                    kit::open_settings(ctx).await?;
                }
                Err(fault.into())
            }
        },
        "create" => kit::serve(&Create(mail), ctx, op, payload, state).await,
        _ => kit::serve(&mail, ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_only_travels_over_https() {
        for (raw, expected) in [("", "https://hidemail.app"), ("  http://mail.example.org/ ", "https://mail.example.org"), ("HTTP://a.example:8443/path?x", "https://a.example:8443"), ("почта.example", "https://xn--80a1acny.example")] {
            assert_eq!(origin(raw).as_deref(), Ok(expected), "{raw}");
        }
        for bad in ["https://", "a b", "https://u:p@a.example", "://"] {
            assert!(origin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn times_are_read_or_shown_as_they_are() {
        assert!(local_time("2026-01-31 08:00:00").starts_with("2026-0"));
        assert_eq!((local_time("вчера"), local_time("")), ("вчера".into(), String::new()));
        assert_eq!([number(&json!(5)), number(&json!(null))], ["5", "0"]);
    }
}
