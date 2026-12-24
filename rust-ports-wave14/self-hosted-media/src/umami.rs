//! Umami: profile, websites with their last 24 hours, users, and a tray menu with the numbers.
//!
//! Umami Cloud takes an API key. A self-hosted server has none, so the extension signs a token
//! with the server's own APP_SECRET, the way Umami itself does.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, Tokens, View},
    vault,
};
use aes_gcm::{
    aead::{consts::U16, Aead, KeyInit},
    aes::Aes256,
    AesGcm, Nonce,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use hmac::{Hmac, Mac};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256, Sha512};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};
use tokio::sync::Mutex;

const NAME: &str = "Umami";
const PAGE: usize = 50;
const DAY: i64 = 24 * 60 * 60 * 1000;
/// Tray resource, background lease and vault.
const MENU: &str = "websites";
const PREFERENCES: [&str; 4] = ["UMAMI_API_CLIENT_ENDPOINT", "UMAMI_API_CLIENT_USER_ID", "UMAMI_API_CLIENT_SECRET", "UMAMI_API_KEY"];

static TOKENS: Tokens = Tokens::new();

// ---------------------------------------------------------------- the self-hosted token

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn jwt(user: &str, issued: i64, secret: &str) -> Option<String> {
    let head = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let body = URL_SAFE_NO_PAD.encode(json!({"userId": user, "iat": issued}).to_string());
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(format!("{head}.{body}").as_bytes());
    Some(format!("{head}.{body}.{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())))
}

fn token_key(secret: &str, salt: &[u8]) -> [u8; 32] {
    let mut key = [0; 32];
    pbkdf2::pbkdf2_hmac::<Sha512>(secret.as_bytes(), salt, 10_000, &mut key);
    key
}

/// base64(salt 64, nonce 16, tag 16, text), AES-256-GCM.
fn seal(plain: &str, secret: &str, random: [u8; 80]) -> Option<String> {
    let (salt, nonce) = random.split_at(64);
    let cipher = AesGcm::<Aes256, U16>::new_from_slice(&token_key(secret, salt)).ok()?;
    let sealed = cipher.encrypt(Nonce::<U16>::from_slice(nonce), plain.as_bytes()).ok()?;
    let (body, tag) = sealed.split_at(sealed.len().checked_sub(16)?);
    Some(STANDARD.encode([&random[..], tag, body].concat()))
}

fn sign(user: &str, app_secret: &str) -> Result<String, String> {
    const FAILED: &str = "The sign-in token could not be made.";
    let secret = hex(&Sha512::digest(app_secret.as_bytes()));
    let mut random = [0; 80];
    getrandom::fill(&mut random).map_err(|_| FAILED)?;
    let plain = jwt(user, chrono::Utc::now().timestamp(), &secret).ok_or(FAILED)?;
    seal(&plain, &secret, random).ok_or_else(|| FAILED.into())
}

// ---------------------------------------------------------------- the service

struct Server {
    base: String,
    cloud: bool,
    user: String,
    /// The API key or the APP_SECRET.
    secret: String,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let base = kit::base_address(text(&payload["preferences"], PREFERENCES[0]), NAME)?;
        let cloud = format!("{base}/").starts_with("https://api.umami.is/");
        let (user, secret) = if cloud {
            (String::new(), kit::credential(payload, PREFERENCES[3], "Umami Cloud API key", NAME)?)
        } else {
            (
                kit::credential(payload, PREFERENCES[1], "Umami user ID", NAME)?,
                kit::required(payload, PREFERENCES[2], "client secret, which is the APP_SECRET of your server,", NAME)?,
            )
        };
        Ok(Self { base, cloud, user, secret })
    }

    async fn ask(&self, method: Method, path: &str) -> Result<Request, Fault> {
        let request = Request::new(method, format!("{}/{path}", self.base)).allow_http().header("Accept", "application/json");
        if self.cloud {
            return Ok(request.header("x-umami-api-key", &self.secret));
        }
        let account = [self.base.as_str(), &self.user, &self.secret];
        let token = match TOKENS.get(account) {
            Some(token) => token,
            None => {
                let (user, secret) = (self.user.clone(), self.secret.clone());
                let token = kit::blocking(move || sign(&user, &secret)).await?;
                TOKENS.put(account, Some(token.clone()));
                token
            }
        };
        Ok(request.bearer(&token))
    }

    async fn json(&self, request: Request) -> Result<Value, Fault> {
        kit::json(request, NAME, &[&self.secret]).await.map_err(|mut fault| {
            if fault.status == 401 && !self.cloud {
                fault.message.push_str(" The client secret must be the same text as APP_SECRET on the server.");
            } else if fault.settings && !self.cloud && !self.base.ends_with("/api") {
                fault.message.push_str(" The endpoint of your own server usually ends with /api.");
            }
            fault
        })
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.json(self.ask(Method::GET, path).await?).await
    }

    /// One page of websites with their numbers, and whether there are more.
    async fn websites(&self, user: &str, page: u64) -> Result<(Vec<Value>, bool), Fault> {
        let list = if user.is_empty() { "websites".to_owned() } else { format!("users/{}/websites", kit::part(user)) };
        let reply = self.get(&format!("{list}?page={page}&pageSize={PAGE}")).await?;
        let raw: Vec<Value> = kit::listed(&reply, "data", NAME)?.into_iter().filter(|site| !text(site, "id").is_empty()).collect();
        let more = reply["count"].as_u64().is_some_and(|count| page * (PAGE as u64) < count) && !raw.is_empty();
        let end = chrono::Utc::now().timestamp_millis();
        let mut requests = vec![];
        for site in &raw {
            requests.push(self.ask(Method::GET, &format!("websites/{}/stats?startAt={}&endAt={end}", kit::part(text(site, "id")), end - DAY)).await?);
        }
        let stats = kit::gather(requests).await;
        let rows = raw.iter().zip(stats).map(|(site, stats)| {
            json!({"id": site["id"], "name": site["name"], "domain": site["domain"], "stats": stats.as_ref().and_then(numbers)})
        });
        Ok((rows.collect(), more))
    }
}

/// Version 2 answers `{"visits": {"value": 1, "prev": 2}}`, version 3 `{"visits": 1}`.
fn numbers(raw: &Value) -> Option<Value> {
    let read = |key: &str| raw[key].as_f64().or(raw[key]["value"].as_f64()).or(raw[key]["value"].as_str().and_then(|s| s.parse().ok()));
    read("pageviews")?;
    Some(["pageviews", "visitors", "visits", "bounces", "totaltime"].iter().map(|key| ((*key).to_owned(), json!(read(key).unwrap_or(0.0).max(0.0).round() as u64))).collect())
}

/// Seconds as "2h 5m".
fn duration(seconds: u64) -> String {
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {}s", seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

/// "https://Example.com/path" as "example.com", which is what Umami stores.
fn domain(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let address = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let url = url::Url::parse(&address).ok()?;
    let host = url.host_str()?.to_owned();
    (matches!(url.scheme(), "http" | "https") && !host.is_empty()).then_some(host)
}

// ---------------------------------------------------------------- the screens

struct Umami {
    server: Result<Server, Fault>,
    command: String,
}

fn website_rows(screen: &Value, view: &mut View, own: bool) -> Vec<Value> {
    let mut rows = vec![];
    for row in kit::array(&screen["rows"]) {
        let mut ids = vec![];
        let site = domain(text(row, "domain"));
        if let Some(site) = &site {
            ids.push(view.action("Open Website", "open", format!("https://{site}")));
        }
        if own {
            ids.push(kit::button(view, "Add Website", "push", json!({"view": "add"}), "n"));
            ids.push(kit::danger(view, "Delete Website", "delete", row.clone()));
        }
        ids.push(kit::refresh(view));
        let stats = &row["stats"];
        let number = |key: &str| stats[key].as_u64().map(|n| n.to_string()).unwrap_or_default();
        let mut item = Row {
            id: text(row, "id"),
            title: text(row, "name"),
            subtitle: text(row, "domain"),
            icon: kit::icon("Globe", "SecondaryText"),
            actions: ids,
            ..Row::default()
        }
        .build();
        let shown = [
            ("Page Views", number("pageviews")),
            ("Visitors", number("visitors")),
            ("Visits", number("visits")),
            ("Bounces", number("bounces")),
            ("Total Time", stats["totaltime"].as_u64().map(duration).unwrap_or_default()),
        ];
        let title = if stats.is_null() { "Umami did not send numbers for this website." } else { "**Last 24 hours**" };
        kit::aside(&mut item, title, &shown);
        rows.push(item);
    }
    rows
}

impl App for Umami {
    fn home(&self, _: &Value) -> Value {
        json!({"view": match self.command.as_str() {
            "show-profile" => "me",
            "view-users" => "users",
            _ => "websites",
        }})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server.as_ref().map_err(Clone::clone)?;
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        match text(screen, "view") {
            "me" => {
                let reply = server.get("me").await?;
                let me = if reply["user"].is_object() { &reply["user"] } else { &reply };
                if me["id"].is_null() && me["username"].is_null() {
                    return Err(kit::unreadable(NAME));
                }
                screen["me"] = json!({"id": me["id"], "username": me["username"], "role": me["role"], "createdAt": me["createdAt"], "isAdmin": me["isAdmin"]});
                screen["cloud"] = json!(server.cloud);
            }
            "users" => {
                if server.cloud {
                    return Err(Fault::titled("Not Available in Umami Cloud", "Only your own Umami server can list its users."));
                }
                let reply = server.get(&format!("admin/users?page={page}&pageSize={PAGE}")).await?;
                let raw = kit::listed(&reply, "data", NAME)?;
                screen["more"] = json!(!raw.is_empty() && reply["count"].as_u64().is_some_and(|count| page * (PAGE as u64) < count));
                let rows = raw.iter().map(|u| json!({"id": u["id"], "username": u["username"], "role": u["role"], "createdAt": u["createdAt"]}));
                kit::collect(screen, rows.collect());
            }
            "websites" => {
                let user = text(screen, "user").to_owned();
                let (rows, more) = server.websites(&user, page).await?;
                screen["more"] = json!(more);
                kit::collect(screen, rows);
            }
            _ => {}
        }
        screen["page"] = json!(page);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "me" => {
                let me = &screen["me"];
                let mut ids = vec![];
                if screen["cloud"] != true {
                    ids.push(view.action("Change My Password", "push", json!({"view": "password"})));
                }
                ids.push(kit::copy(view, "Copy User ID", &kit::id(&me["id"]), "User ID copied"));
                ids.push(kit::refresh(view));
                let rows = [
                    ("ID", kit::id(&me["id"])),
                    ("Username", kit::show(&me["username"])),
                    ("Role", kit::show(&me["role"])),
                    ("Created", kit::stamp(text(me, "createdAt"))),
                    ("Administrator", kit::show(&me["isAdmin"])),
                ];
                let title = format!("# {}", ui::escape_markdown(&kit::show(&me["username"])));
                Page::new("Profile", kit::detail(&title, &rows, ids))
            }
            "password" => {
                let submit = view.submit("Change My Password", "password", Value::Null);
                let field = |id: &str, title: &str| kit::field("PasswordField", id, title, screen, json!(""), json!({}));
                Page::new("Change My Password", kit::form(vec![field("currentPassword", "Current Password"), field("newPassword", "New Password")], vec![submit]))
            }
            "add" => {
                let submit = view.submit("Add Website", "add", Value::Null);
                let fields = vec![
                    kit::field("TextField", "domain", "Domain", screen, json!(""), json!({"placeholder": "example.com"})),
                    kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "My website"})),
                ];
                Page::new("Add Website", kit::form(fields, vec![submit]))
            }
            "users" => {
                let mut rows: Vec<Value> = vec![];
                for row in kit::array(&screen["rows"]) {
                    let target = json!({"view": "websites", "user": row["id"], "name": row["username"]});
                    rows.push(
                        Row {
                            id: text(row, "id"),
                            title: text(row, "username"),
                            subtitle: text(row, "role"),
                            icon: kit::icon("Person", "SecondaryText"),
                            accessories: vec![kit::note(kit::stamp(text(row, "createdAt")))],
                            actions: vec![view.action("View Websites", "push", target), kit::refresh(view)],
                            ..Row::default()
                        }
                        .build(),
                    );
                }
                if rows.is_empty() {
                    let refresh = kit::refresh(view);
                    rows.push(kit::nothing("No Users", "The server sent an empty list.", &[refresh]));
                }
                Page::new("Users", kit::paged(kit::list(rows, json!({"searchBarPlaceholder": "Search users"})), screen))
            }
            _ => {
                let own = text(screen, "user").is_empty();
                let mut rows = website_rows(screen, view, own);
                let any = !rows.is_empty();
                if !any {
                    let mut ids = vec![kit::refresh(view)];
                    if own {
                        ids.insert(0, view.action("Add Website", "push", json!({"view": "add"})));
                    }
                    rows.push(kit::nothing("No Websites", if own { "Add a website to see its numbers here." } else { "This user has no websites." }, &ids));
                }
                let title = if own { "Websites".to_owned() } else { format!("Websites of {}", text(screen, "name")) };
                Page::new(title, kit::paged(kit::list(rows, json!({"isShowingDetail": any, "searchBarPlaceholder": "Search websites"})), screen))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let server = self.server.as_ref().map_err(Clone::clone)?;
        match verb {
            "password" => {
                let value = |key: &str| text(&payload["formValues"], key).to_owned();
                let (current, new) = (value("currentPassword"), value("newPassword"));
                let mut wrong = vec![];
                if current.is_empty() {
                    wrong.push(("currentPassword", "Enter your current password".to_owned()));
                }
                if new.is_empty() {
                    wrong.push(("newPassword", "Enter a new password".to_owned()));
                }
                if !wrong.is_empty() {
                    return Err(kit::invalid(screen, payload, &wrong));
                }
                screen["errors"] = Value::Null;
                if !kit::confirm(ctx, "Change your Umami password?", "You need the new password the next time you sign in.", "Change Password").await? {
                    return Ok(After::Stay);
                }
                let request = server.ask(Method::POST, "me/password").await?.body(Body::Json(json!({"currentPassword": current, "newPassword": new})));
                kit::call(request, NAME, &[&server.secret, &current, &new]).await?;
                Ok(After::Done("Password Changed".into(), String::new()))
            }
            "add" => {
                let name = kit::given(payload, "name");
                let site = domain(&kit::given(payload, "domain"));
                let mut wrong = vec![];
                if site.is_none() {
                    wrong.push(("domain", "Enter a domain, for example example.com".to_owned()));
                }
                if name.is_empty() {
                    wrong.push(("name", "Enter a name".to_owned()));
                }
                let Some(site) = site.filter(|_| wrong.is_empty()) else {
                    return Err(kit::invalid(screen, payload, &wrong));
                };
                kit::typed(screen, payload);
                server.json(server.ask(Method::POST, "websites").await?.body(Body::Json(json!({"name": name, "domain": site})))).await?;
                Ok(After::Done("Website Added".into(), name))
            }
            "delete" => {
                let name = text(&data, "name");
                if !kit::confirm(ctx, &format!("Delete \"{name}\"?"), "Umami also deletes all numbers it collected for this website.", "Delete Website").await? {
                    return Ok(After::Stay);
                }
                let request = server.ask(Method::DELETE, &format!("websites/{}", kit::part(text(&data, "id")))).await?;
                kit::call(request, NAME, &[&server.secret]).await?;
                Ok(After::Changed("Website Deleted".into(), name.into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

// ---------------------------------------------------------------- the tray menu

struct Menu {
    /// The settings the menu works with; `None` while it is off.
    prefs: Option<Value>,
    /// Changes with every start and stop, so that a slow answer from before is dropped.
    turn: u64,
    /// The number of the newest question, and of the one whose answer is shown.
    asked: u64,
    answered: u64,
    last: Result<Vec<Value>, Fault>,
    note: Option<String>,
    updated: String,
    shown: Option<Value>,
}

static STATE: Mutex<Menu> = Mutex::const_new(Menu { prefs: None, turn: 0, asked: 0, answered: 0, last: Ok(vec![]), note: None, updated: String::new(), shown: None });

fn line(raw: &str) -> String {
    let line = kit::clip(&ui::clean_line(raw, 400), 80);
    if line.is_empty() { "-".into() } else { line }
}

/// "Blog - 12 page views, 3 visitors"
fn summary(row: &Value) -> String {
    let (name, stats) = (text(row, "name"), &row["stats"]);
    match (stats["pageviews"].as_u64(), stats["visitors"].as_u64()) {
        (Some(views), Some(visitors)) => format!("{} - {}, {}", kit::clip(name, 40), kit::count(views, "page view"), kit::count(visitors, "visitor")),
        _ => format!("{} - no numbers", kit::clip(name, 40)),
    }
}

impl Menu {
    async fn draw(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let fixed = |id: &str, text: &str| json!({"id": id, "title": line(text), "enabled": false});
        let mut items = vec![];
        let tooltip = match &self.last {
            Ok(rows) => {
                items.push(fixed("status", "Umami, last 24 hours"));
                for (index, row) in rows.iter().take(60).enumerate() {
                    items.push(json!({"id": format!("site-{index}"), "title": line(&summary(row)), "commandName": "view-websites"}));
                }
                if rows.is_empty() {
                    items.push(fixed("none", "No websites yet"));
                }
                format!("Umami: {}", kit::count(rows.len() as u64, "website"))
            }
            Err(fault) => {
                items.push(fixed("status", &fault.title));
                items.push(fixed("reason", &fault.message));
                format!("Umami: {}", line(&fault.title))
            }
        };
        if let Some(note) = &self.note {
            items.push(fixed("note", note));
        }
        items.extend([
            json!({"id": "line", "kind": "separator", "title": "-"}),
            json!({"id": "refresh", "title": "Refresh Now"}),
            fixed("updated", &format!("Updated at {}", self.updated)),
            json!({"id": "remove", "title": "Remove This Menu"}),
        ]);
        let spec = json!({"resourceId": MENU, "title": "", "tooltip": tooltip, "icon": "resources/icon.png", "items": items});
        if self.shown.as_ref() != Some(&spec) {
            ui::checked(ctx.host("host.tray.set", spec.clone()).await?, "Tezbar could not show the menu.")?;
            self.shown = Some(spec);
        }
        Ok(())
    }

    fn stop(&mut self) {
        self.turn += 1;
        self.prefs = None;
        self.shown = None;
    }
}

/// Asks Umami without holding the menu, so that the menu stays usable meanwhile. A slow answer
/// never replaces the answer to a later question.
async fn update(ctx: &ExtensionContext) -> Result<(), String> {
    let (prefs, turn, number) = {
        let mut menu = STATE.lock().await;
        let Some(prefs) = menu.prefs.clone() else { return Ok(()) };
        menu.asked += 1;
        (prefs, menu.turn, menu.asked)
    };
    let last = async { Ok(Server::new(&json!({"preferences": prefs}))?.websites("", 1).await?.0) }.await;
    let mut menu = STATE.lock().await;
    if menu.turn != turn || number < menu.answered {
        return Ok(());
    }
    menu.answered = number;
    menu.last = last;
    menu.note = None;
    menu.updated = chrono::Local::now().format("%H:%M").to_string();
    menu.draw(ctx).await
}

async fn activate(ctx: &ExtensionContext, prefs: Value) -> Result<(), String> {
    {
        let mut menu = STATE.lock().await;
        menu.turn += 1;
        menu.prefs = Some(prefs);
    }
    let shown = update(ctx).await;
    let mut menu = STATE.lock().await;
    if shown.is_ok() {
        let lease = ctx.host("host.background.retain", json!({"key": MENU, "durable": true, "data": {}})).await;
        if lease.is_ok_and(|reply| reply["retained"] == true && reply["key"] == MENU) {
            return Ok(());
        }
        // Without the lease the menu would freeze, so it is taken away again.
        let _ = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await;
    }
    menu.stop();
    shown.and(Err("Tezbar could not keep the menu running. Try again.".into()))
}

/// Refreshes the menu every five minutes. It does nothing until the menu is switched on.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    let pause = if cfg!(feature = "fixture-network") { Duration::from_millis(60) } else { Duration::from_secs(300) };
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(pause).await;
            let _ = update(&background).await;
        }
    })
}

/// Tezbar restarted. The settings are not part of this call; the copy in the vault is.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != MENU {
        return Err("Unknown background key".into());
    }
    activate(ctx, vault::load(ctx, MENU).await.unwrap_or_else(|_| json!({}))).await?;
    Ok(json!(true))
}

async fn remove(ctx: &ExtensionContext) -> Result<(), String> {
    let mut menu = STATE.lock().await;
    let reply = ctx.host("host.background.release", json!({"key": MENU})).await?;
    if reply["retained"] != false {
        return Err("Tezbar could not stop the menu. Try again.".into());
    }
    ui::checked(ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?, "Tezbar could not remove the menu. Try again.")?;
    menu.stop();
    vault::clear(ctx, MENU).await
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENU {
        return Err("Unknown tray resource".into());
    }
    let done = match text(params, "actionId") {
        "refresh" => update(ctx).await,
        "remove" => remove(ctx).await,
        _ => Ok(()),
    };
    // An error here would end the whole extension, so the menu shows it instead.
    if let Err(error) = done {
        let mut menu = STATE.lock().await;
        menu.note = Some(error);
        let _ = menu.draw(ctx).await;
    }
    Ok(json!(true))
}

async fn switch_on(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    Server::new(payload).map_err(|fault| fault.message)?;
    let prefs: Value = PREFERENCES.iter().map(|name| ((*name).to_owned(), payload["preferences"][*name].clone())).collect();
    vault::save(ctx, MENU, prefs.clone()).await?;
    activate(ctx, prefs).await?;
    let place = if cfg!(target_os = "macos") { "menu bar" } else { "system tray" };
    Ok(sdk::no_view(&match &STATE.lock().await.last {
        Ok(rows) => format!("{} in the {place}. The numbers refresh every five minutes.", kit::count(rows.len() as u64, "website")),
        Err(fault) => format!("{}. {}", fault.title, fault.message),
    }))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "view-websites-menu-bar" {
        return if op == "extension:run-command" { switch_on(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Umami { server: Server::new(payload), command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opens a token the way the server does.
    fn open(token: &str, secret: &str) -> Option<String> {
        let raw = STANDARD.decode(token).ok()?;
        let cipher = AesGcm::<Aes256, U16>::new_from_slice(&token_key(secret, &raw[..64])).ok()?;
        let sealed = [&raw[96..], &raw[80..96]].concat();
        String::from_utf8(cipher.decrypt(Nonce::<U16>::from_slice(&raw[64..80]), &sealed[..]).ok()?).ok()
    }

    #[test]
    fn a_token_opens_with_the_same_secret_only() {
        let secret = hex(&Sha512::digest(b"app-secret"));
        let token = sign("user-1", "app-secret").unwrap();
        let plain = open(&token, &secret).unwrap();
        let parts: Vec<&str> = plain.split('.').collect();
        let body: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!((parts.len(), text(&body, "userId")), (3, "user-1"));
        assert_eq!(jwt("user-1", body["iat"].as_i64().unwrap(), &secret).unwrap(), plain);
        assert!(open(&token, "other").is_none());
        assert_ne!(token, sign("user-1", "app-secret").unwrap());
    }

    #[test]
    fn the_signature_and_the_key_are_the_known_ones() {
        // Computed with Python's hmac and hashlib.
        let expected = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJpYXQiOjEsInVzZXJJZCI6InUifQ.HTCtCG576ROKABU9Q5URneZ6r57kxIMkQcMdZN_qQos";
        assert_eq!(jwt("u", 1, "k").as_deref(), Some(expected));
        assert_eq!(hex(&token_key("s", &[0; 64])), "61c22096e14fd3bc95191d3ad257dbce3dfcd382adcc90922c74f26872ff26ea");
    }

    #[test]
    fn both_shapes_of_numbers_are_read() {
        let old = json!({"pageviews": {"value": 5, "prev": 1}, "visitors": {"value": "2"}, "totaltime": {"value": 61}});
        let new = json!({"pageviews": 5, "visitors": 2, "visits": 0, "bounces": 0, "totaltime": 61});
        assert_eq!(numbers(&old), numbers(&new));
        assert_eq!(numbers(&json!({"error": "x"})), None);
        assert_eq!((duration(61), duration(7500), duration(0)), ("1m 1s".into(), "2h 5m".into(), "0s".into()));
        assert_eq!(summary(&json!({"name": "Блог", "stats": numbers(&new)})), "Блог - 5 page views, 2 visitors");
    }

    #[test]
    fn domains_are_reduced_to_the_host() {
        for (raw, expected) in [("https://Example.com/a?b", Some("example.com")), ("example.com", Some("example.com")), ("", None), ("a b", None), ("ftp://x.example", None)] {
            assert_eq!(domain(raw).as_deref(), expected, "{raw}");
        }
    }
}
