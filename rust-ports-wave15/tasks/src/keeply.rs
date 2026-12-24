//! Keeply: search, save, edit and archive bookmarks.
//!
//! Keeply ends its sign-in on a web page. The user pastes the address of that page into a form
//! here, or an API key instead.
use crate::{
    kit::{self, array, field, id, refresh, text, After, App, Fault, Page, Row, View},
    time, vault,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::future::Future;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.keeply.tools";
const AUTHORIZE: &str = "https://app.keeply.tools/oauth/authorize";
/// The registered client and its return page.
const CLIENT: &str = "raycast";
const REDIRECT: &str = "https://raycast.com/redirect?packageName=Extension";
const SCOPES: &str = "read_bookmarks create_bookmark update_bookmark delete_bookmark search_bookmarks read_folders read_tags write_tags";
const VAULT: &str = "keeply-account";
const NO_FOLDER: &str = "__none__";
const PAGE: u64 = 500;

struct Keeply {
    command: String,
}

/// What was pasted: the code of a sign-in, or an API key.
#[derive(Debug, PartialEq)]
enum Pasted {
    Code(String),
    Key(String),
}

fn pasted(raw: &str, state: &str) -> Result<Pasted, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 4000 || raw.contains(char::is_whitespace) || !raw.is_ascii() {
        return Err("Paste the address of the last page or an API key".into());
    }
    let Some(url) = Url::parse(raw).ok().filter(|url| url.has_host()) else {
        return Ok(Pasted::Key(raw.to_owned()));
    };
    let value = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    if let Some(error) = value("error") {
        return Err(format!("Keeply refused the sign-in: {}", ui::clean_line(&value("error_description").unwrap_or(error), 200)));
    }
    if state.is_empty() || value("state").as_deref() != Some(state) {
        return Err("This address belongs to another sign-in. Open the sign-in page again.".into());
    }
    value("code").filter(|code| !code.is_empty()).map(Pasted::Code).ok_or_else(|| "This address has no code".into())
}

fn random() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Could not start the sign-in")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn domain(url: &str) -> String {
    Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_else(|| kit::short(url))
}

fn title(bookmark: &Value) -> String {
    let title = kit::short(text(bookmark, "title"));
    if title.is_empty() { domain(text(bookmark, "url")) } else { title }
}

fn tags(bookmark: &Value) -> Vec<(String, String)> {
    let tags: Vec<Value> = array(&bookmark["tags"]).iter().map(|t| if t["tag"].is_object() { t["tag"].clone() } else { t.clone() }).collect();
    kit::pairs(&json!(tags), "name")
}

fn markdown_link(bookmark: &Value) -> String {
    let title = title(bookmark).replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
    format!("[{title}]({})", text(bookmark, "url").replace('(', "%28").replace(')', "%29"))
}

fn folder_of(bookmark: &Value) -> String {
    [id(&bookmark["folderId"]), id(&bookmark["folder"]["id"])].into_iter().find(|s| !s.is_empty()).unwrap_or(NO_FOLDER.into())
}

/// Whether a bookmark belongs to the choice in the dropdown.
fn passes(bookmark: &Value, filter: &str) -> bool {
    let archived = bookmark["archived"] == true;
    match filter.split_once(':') {
        _ if !bookmark["deletedAt"].is_null() => false,
        Some(("folder", key)) => !archived && folder_of(bookmark) == key,
        Some(("tag", key)) => !archived && tags(bookmark).iter().any(|(id, _)| id == key),
        _ => archived == (filter == "archived"),
    }
}

async fn call(token: String, method: Method, path: String, body: Option<Value>) -> Result<Value, Fault> {
    let request = || web::Request::new(method.clone(), format!("{API}{path}")).header("Authorization", format!("ApiKey {token}")).header("Accept", "application/json").limit(16 * 1024 * 1024);
    kit::exchange(request, method == Method::GET, body, &[&token]).await
}

fn get(token: &str, path: impl Into<String>) -> impl Future<Output = Result<Value, Fault>> + Send + 'static {
    call(token.to_owned(), Method::GET, path.into(), None)
}

async fn folders_and_tags(token: &str, screen: &mut Value) -> Result<(), Fault> {
    let (folders, tags) = tokio::join!(get(token, "/folders"), get(token, "/tags"));
    screen["folders"] = json!(kit::listed(&folders?, "")?);
    screen["tags"] = json!(kit::listed(&tags?, "")?);
    Ok(())
}

async fn bookmarks(token: &str) -> Result<Vec<Value>, Fault> {
    let first = get(token, format!("/bookmarks?limit={PAGE}")).await?;
    let mut all = kit::listed(&first, "/data")?;
    let limit = first["limit"].as_u64().filter(|n| *n > 0).unwrap_or(PAGE);
    let pages = first["total"].as_u64().unwrap_or_default().div_ceil(limit).min(40);
    let rest = kit::all((2..=pages).map(|page| get(token, format!("/bookmarks?limit={PAGE}&page={page}"))).collect()).await;
    for page in rest {
        all.extend(kit::listed(&page?, "/data")?);
    }
    Ok(all)
}

impl Keeply {
    /// Gets tokens for a code or a refresh token and saves them.
    async fn exchange(ctx: &ExtensionContext, body: Value, old: &str) -> Result<String, Fault> {
        let secrets = [text(&body, "code").to_owned(), text(&body, "codeVerifier").to_owned(), old.to_owned()];
        let reply = kit::write(web::Request::post(format!("{API}/oauth/token"), body)).await?;
        let answer = kit::answer(reply, &secrets.each_ref().map(String::as_str))?;
        let first = |names: [&str; 2]| names.into_iter().map(|name| &answer[name]).find(|v| !v.is_null()).unwrap_or(&Value::Null);
        let token = first(["accessToken", "access_token"]).as_str().unwrap_or_default().to_owned();
        if token.is_empty() {
            return Err("Keeply did not send an access token".into());
        }
        let renew = first(["refreshToken", "refresh_token"]).as_str().unwrap_or(old);
        let expires = first(["expiresIn", "expires_in"]).as_i64().map(|seconds| Utc::now().timestamp().saturating_add(seconds));
        vault::save(ctx, VAULT, json!({"token": token, "refresh": renew, "expires": expires})).await?;
        Ok(token)
    }

    /// A token that should work, or `None` when the user has to sign in.
    async fn token(ctx: &ExtensionContext, renew: bool) -> Result<Option<String>, Fault> {
        let saved = vault::load(ctx, VAULT).await?;
        let token = text(&saved, "token");
        let old = saved["expires"].as_i64().is_some_and(|at| at - 60 < Utc::now().timestamp());
        if token.is_empty() || !(renew || old) {
            return Ok(Some(token.to_owned()).filter(|t| !t.is_empty()));
        }
        let refresh = text(&saved, "refresh");
        if refresh.is_empty() {
            return Ok(None);
        }
        match Self::exchange(ctx, json!({"grant_type": "refresh_token", "refresh_token": refresh, "clientId": CLIENT}), refresh).await {
            Ok(token) => Ok(Some(token)),
            Err(fault) if (400..=403).contains(&fault.status) => Ok(None),
            Err(fault) => Err(fault),
        }
    }

    async fn need(ctx: &ExtensionContext) -> Result<String, Fault> {
        Self::token(ctx, false).await?.ok_or_else(|| Fault::titled("Signed Out", "Go back, refresh and sign in again."))
    }

    async fn fill(token: &str, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "form" => folders_and_tags(token, screen).await,
            _ => {
                let query = text(screen, "query").trim().to_owned();
                if query.is_empty() {
                    let (rows, lists) = tokio::join!(bookmarks(token), async {
                        let mut lists = json!({});
                        folders_and_tags(token, &mut lists).await.map(|()| lists)
                    });
                    let lists = lists?;
                    screen["rows"] = json!(rows?);
                    screen["folders"] = lists["folders"].clone();
                    screen["tags"] = lists["tags"].clone();
                } else {
                    screen["rows"] = json!(kit::listed(&get(token, format!("/search?{}", kit::query(&[("q", &query)]))).await?, "/hits")?);
                }
                Ok(())
            }
        }
    }

    async fn sign_in(ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let (state, verifier) = (random()?, random()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        vault::save(ctx, VAULT, json!({"pending": {"state": state, "verifier": verifier}})).await?;
        let query = kit::query(&[
            ("client_id", CLIENT),
            ("response_type", "code"),
            ("redirect_uri", REDIRECT),
            ("scope", SCOPES),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        ui::open_url(ctx, &format!("{AUTHORIZE}?{query}")).await?;
        screen["pending"] = json!(true);
        Ok(After::Said("Sign-In Page Opened".into(), "Allow access there, then paste the address of the last page here".into()))
    }

    async fn connect(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let saved = vault::load(ctx, VAULT).await?;
        let pending = &saved["pending"];
        let pasted = pasted(kit::entry(payload, "pastedSecret"), text(pending, "state")).map_err(|error| kit::invalid(screen, payload, &[("pastedSecret", error)]))?;
        let failed = |fault: Fault, hint: &str| {
            let hint = if (400..=403).contains(&fault.status) { hint } else { "" };
            Fault { title: "Not Connected".into(), message: format!("{} {hint}", fault.message).trim().to_owned(), settings: false, ..fault }
        };
        match pasted {
            Pasted::Code(code) => {
                let body = json!({"code": code, "codeVerifier": text(pending, "verifier"), "clientId": CLIENT});
                Self::exchange(ctx, body, "").await.map_err(|fault| failed(fault, "A code works only once and for a short time. Open the sign-in page again."))?;
            }
            Pasted::Key(key) => {
                get(&key, "/folders").await.map_err(|fault| failed(fault, "Check the API key."))?;
                vault::save(ctx, VAULT, json!({"token": key})).await?;
            }
        }
        for key in ["values", "errors", "expired"] {
            screen[key] = Value::Null;
        }
        Ok(After::Changed("Connected to Keeply".into(), String::new()))
    }

    fn connect_form(screen: &Value, view: &mut View) -> Page {
        let open = view.submit("Open Sign-In Page", "sign-in", Value::Null);
        let finish = view.submit("Finish Connecting", "connect", Value::Null);
        let actions = if screen["pending"] == true { vec![finish, open] } else { vec![open, finish] };
        let steps = "1. Open the sign-in page and allow access.\n2. Copy the whole address of the page you end up on. If the browser asks to open another app, refuse.\n3. Paste it below and finish. An API key from your Keeply settings works too.";
        let mut fields = vec![kit::describe("Connect Keeply", steps)];
        if screen["expired"] == true {
            fields.insert(0, kit::describe("Signed out", "Keeply no longer accepts the saved sign-in."));
        }
        fields.push(field("PasswordField", "pastedSecret", "Address or API key", screen, json!(""), json!({"placeholder": "Paste it here"})));
        Page::new("Connect Keeply", kit::form(fields, actions))
    }

    fn row(screen: &Value, view: &mut View, bookmark: &Value, common: &[String]) -> Value {
        let (key, url, name) = (id(&bookmark["id"]), text(bookmark, "url"), title(bookmark));
        let details = screen["details"] == true;
        let archived = bookmark["archived"] == true;
        let tags: Vec<String> = tags(bookmark).into_iter().map(|(_, name)| name).collect();
        let mut actions = vec![view.action("Open in Browser", "open", url)];
        actions.push(kit::copy(view, "Copy URL", url, "Copied the URL"));
        actions.push(kit::copy(view, "Copy as Markdown Link", &markdown_link(bookmark), "Copied the link"));
        actions.push(common[0].clone());
        actions.push(view.action("Edit Bookmark", "push", json!({"kind": "form", "item": bookmark})));
        kit::key(view, "e");
        actions.push(view.action(if archived { "Unarchive" } else { "Archive" }, "archive", json!([key, !archived])));
        actions.push(kit::danger(view, "Delete Bookmark", "delete", json!(key)));
        actions.extend(common[1..].iter().cloned());
        let mut accessories = vec![];
        if !details {
            accessories.extend(tags.iter().take(2).map(|tag| kit::tag(tag, "blue")));
            accessories.extend(archived.then(|| kit::tag("Archived", "yellow")));
            accessories.push(kit::note(time::ago(text(bookmark, "createdAt"))));
        }
        let site = domain(url);
        let subtitle = if details { "" } else { &site };
        let mut row = Row { id: &key, title: &name, subtitle, icon: kit::icon("bookmark", "SecondaryText"), accessories, actions, ..Row::default() }.build();
        if details {
            let folder = folder_of(bookmark);
            let folder = array(&screen["folders"]).iter().find(|f| id(&f["id"]) == folder).unwrap_or(&bookmark["folder"]);
            let facts = [
                ("URL", kit::short(url)),
                ("Folder", kit::short(text(folder, "name"))),
                ("Tags", tags.join(", ")),
                ("Saved", time::ago(text(bookmark, "createdAt"))),
                ("Updated", time::ago(text(bookmark, "updatedAt"))),
                ("Status", if archived { "Archived".into() } else { String::new() }),
            ];
            let mut markdown = format!("## {}\n\n{}", ui::escape_markdown(&name), kit::prose(&ui::bounded(text(bookmark, "description"), 4000)));
            if !text(bookmark, "note").is_empty() {
                markdown += &format!("\n\n### Note\n\n{}", kit::prose(&ui::bounded(text(bookmark, "note"), 4000)));
            }
            kit::aside(&mut row, &markdown, &facts);
        }
        row
    }

    fn list(screen: &Value, view: &mut View) -> Page {
        let searching = !text(screen, "query").trim().is_empty();
        let filter = Some(text(screen, "filter")).filter(|s| !s.is_empty()).unwrap_or("all");
        let details = screen["details"] == true;
        let common = vec![
            view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null),
            view.action("Add Bookmark", "push", json!({"kind": "form"})),
            refresh(view),
            view.action("Sign Out", "sign-out", Value::Null),
        ];
        let rows: Vec<&Value> = array(&screen["rows"]).iter().filter(|b| if searching { b["deletedAt"].is_null() } else { passes(b, filter) }).collect();
        let shown = screen["shown"].as_u64().map_or(kit::ROWS, |n| n as usize);
        let more = rows.len() > shown;
        let mut groups: Vec<(String, Vec<Value>)> = vec![];
        let mut order: Vec<&&Value> = rows.iter().take(shown).collect();
        let folders = kit::pairs(&screen["folders"], "name");
        if filter == "all" && !searching {
            // Folders in the order of the service, then those it did not list, then the rest.
            order.sort_by_key(|b| {
                let folder = folder_of(b);
                if folder == NO_FOLDER { usize::MAX } else { folders.iter().position(|(id, _)| *id == folder).unwrap_or(usize::MAX - 1) }
            });
        }
        for bookmark in order {
            let folder = folder_of(bookmark);
            let group = match () {
                () if filter != "all" || searching => String::new(),
                () if folder == NO_FOLDER => "Unsorted".into(),
                () => folders.iter().find(|(id, _)| *id == folder).map_or("Other Folder".into(), |(_, name)| name.clone()),
            };
            let row = Self::row(screen, view, bookmark, &common);
            match groups.last_mut().filter(|(name, _)| *name == group) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((group, vec![row])),
            }
        }
        let children = groups.into_iter().flat_map(|(name, rows)| if name.is_empty() { rows } else { vec![ui::section(&name, rows)] }).collect();
        let (title, message) = match filter {
            _ if searching => ("No Results", "Try other words."),
            "all" => ("No Bookmarks", "Save your first bookmark with Add Bookmark."),
            _ => ("No Bookmarks Here", "Choose another folder or tag."),
        };
        let mut options = vec![("all".to_owned(), "All Bookmarks".to_owned()), ("archived".into(), "Archived".into())];
        let named = |rows: &Value, prefix: &str, count: fn(&Value) -> &Value| -> Vec<(String, String)> {
            array(rows).iter().map(|r| (format!("{prefix}:{}", id(&r["id"])), format!("{} ({})", kit::short(text(r, "name")), count(r).as_u64().unwrap_or_default()))).collect()
        };
        options.extend(named(&screen["folders"], "folder", |f| &f["_count"]["bookmarks"]));
        options.extend(named(&screen["tags"], "tag", |t| &t["count"]).into_iter().map(|(value, title)| (value, format!("Tag: {title}"))));
        let options: Vec<(&str, &str)> = options.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let mut props = kit::searched("Search bookmarks", screen);
        props["searchBarAccessory"] = kit::choice(view, "Filter", "filter", filter, false, &options);
        props["isShowingDetail"] = json!(details);
        props["pagination"] = json!({"hasMore": more});
        Page::new("Bookmarks", kit::list(kit::rows_or(children, title, message, &common[1..]), props))
    }

    fn form(screen: &Value, view: &mut View) -> Page {
        let item = &screen["item"];
        let value = |name: &str| json!(text(item, name));
        let chosen: Vec<String> = tags(item).into_iter().map(|(id, _)| id).collect();
        let mut folders = vec![json!([NO_FOLDER, "No Folder"])];
        folders.extend(kit::pairs(&screen["folders"], "name").into_iter().map(|(id, name)| json!([id, name])));
        let fields = vec![
            field("TextField", "url", "URL", screen, value("url"), json!({"required": true, "placeholder": "https://example.com"})),
            field("TextField", "title", "Title", screen, value("title"), json!({"placeholder": "Taken from the page if empty"})),
            field("TextField", "description", "Description", screen, value("description"), json!({})),
            field("TextArea", "note", "Note", screen, value("note"), json!({})),
            field("Dropdown", "folderId", "Folder", screen, json!(folder_of(item)), json!({"options": folders})),
            kit::tag_field("tagIds", "Tags", screen, &kit::pairs(&screen["tags"], "name"), &chosen),
            field("TextField", "newTagName", "New Tag", screen, json!(""), json!({"placeholder": "Created when you save"})),
        ];
        let (title, save) = if item.is_null() { ("Add Bookmark", "Save Bookmark") } else { ("Edit Bookmark", "Save Changes") };
        Page::new(title, kit::form(fields, vec![view.submit(save, "save", Value::Null)]))
    }

    /// The id of a tag by its name, created if there is none.
    async fn tag(token: &str, name: &str, known: &Value) -> Result<String, Fault> {
        let name = name.to_lowercase();
        let find = |rows: &Value| kit::pairs(rows, "name").into_iter().find(|(_, other)| other.to_lowercase() == name).map(|(id, _)| id);
        if let Some(key) = find(known) {
            return Ok(key);
        }
        match call(token.to_owned(), Method::POST, "/tags".into(), Some(json!({"name": name}))).await {
            Ok(tag) => Some(id(&tag["id"])).filter(|s| !s.is_empty()).ok_or_else(|| "Keeply did not return the new tag".into()),
            Err(fault) if fault.message.contains("already exists") => find(&get(token, "/tags").await?).ok_or(fault),
            Err(fault) => Err(fault),
        }
    }

    async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let entry = |name: &str| kit::entry(payload, name);
        if web::safe_link(entry("url")).is_none() {
            return Err(kit::invalid(screen, payload, &[("url", "Enter an address that starts with http:// or https://".into())]));
        }
        kit::typed(screen, payload);
        let token = Self::need(ctx).await?;
        let mut chosen = kit::picked(payload, "tagIds", &kit::pairs(&screen["tags"], "name"));
        if !entry("newTagName").is_empty() {
            let tag = Self::tag(&token, entry("newTagName"), &screen["tags"]).await?;
            if !chosen.contains(&tag) {
                chosen.push(tag);
            }
        }
        let old = screen["item"].clone();
        let mut body = json!({"url": entry("url")});
        for name in ["title", "description", "note"] {
            // An emptied field of an existing bookmark is really emptied.
            if !entry(name).is_empty() || !text(&old, name).is_empty() {
                body[name] = json!(entry(name));
            }
        }
        let folder = Some(entry("folderId")).filter(|f| !["", NO_FOLDER].contains(f));
        if folder.is_some() || !old.is_null() {
            body["folderId"] = json!(folder);
        }
        if !chosen.is_empty() || !old.is_null() {
            body["tagIds"] = json!(chosen);
        }
        if !old.is_null() {
            call(token, Method::PATCH, format!("/bookmarks/{}", kit::part(&id(&old["id"]))), Some(body)).await?;
            return Ok(After::Done("Bookmark Updated".into(), String::new()));
        }
        let new = call(token, Method::POST, "/bookmarks".into(), Some(body)).await?;
        let name = if new["url"].is_string() { title(&new) } else { entry("url").to_owned() };
        Ok(if screen["root"] == true { After::Finished(json!({"title": "Bookmark Saved", "message": name})) } else { After::Done("Bookmark Saved".into(), name) })
    }
}

impl App for Keeply {
    fn home(&self, _: &Value) -> Value {
        if self.command == "add-bookmark" { json!({"kind": "form", "root": true}) } else { json!({"kind": "list", "server": true, "filter": "all"}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["appending"] == true {
            return Ok(());
        }
        screen["connect"] = Value::Null;
        screen["more"] = json!(true);
        for renew in [false, true] {
            let Some(token) = Self::token(ctx, renew).await? else {
                screen["expired"] = json!(renew);
                break;
            };
            match Self::fill(&token, screen).await {
                Err(fault) if fault.status == 401 => screen["expired"] = json!(true),
                done => return done,
            }
        }
        screen["pending"] = json!(vault::load(ctx, VAULT).await?["pending"].is_object());
        screen["connect"] = json!(true);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            _ if screen["connect"] == true => Self::connect_form(screen, view),
            "form" => Self::form(screen, view),
            _ => Self::list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let key = id(if data.is_array() { &data[0] } else { &data });
        match verb {
            "sign-in" => Self::sign_in(ctx, screen).await,
            "connect" => Self::connect(ctx, payload, screen).await,
            "save" => Self::save(ctx, payload, screen).await,
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "archive" => {
                let archived = data[1] == true;
                call(Self::need(ctx).await?, Method::PATCH, format!("/bookmarks/{}", kit::part(&key)), Some(json!({"archived": archived}))).await?;
                Ok(After::Changed(if archived { "Bookmark Archived" } else { "Bookmark Unarchived" }.into(), String::new()))
            }
            "delete" => {
                let name = array(&screen["rows"]).iter().find(|b| id(&b["id"]) == key).map(title).ok_or_else(Fault::unknown)?;
                if !kit::confirm(ctx, "Delete this bookmark?", &name, "Delete Bookmark").await? {
                    return Ok(After::Stay);
                }
                call(Self::need(ctx).await?, Method::DELETE, format!("/bookmarks/{}", kit::part(&key)), None).await?;
                Ok(After::Changed("Bookmark Deleted".into(), name))
            }
            "sign-out" => {
                if !kit::confirm(ctx, "Sign out of Keeply?", "The saved sign-in is removed from this computer.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                vault::clear(ctx, VAULT).await?;
                *screen = self.home(payload);
                Ok(After::Changed("Signed Out".into(), String::new()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:load-more" {
        // All bookmarks are here already; only more of them are drawn.
        if let Some(screen) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
            screen["shown"] = json!(screen["shown"].as_u64().unwrap_or(kit::ROWS as u64) + kit::ROWS as u64);
        }
    }
    kit::serve(&Keeply { command: command.to_owned() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_or_a_key_can_be_pasted() {
        let address = "https://raycast.com/redirect?packageName=Extension&code=c%2F1&state=s";
        assert_eq!(pasted(address, "s"), Ok(Pasted::Code("c/1".into())));
        assert_eq!(pasted(" kp_123 ", ""), Ok(Pasted::Key("kp_123".into())));
        assert!(pasted(address, "other").is_err() && pasted("https://x.example/?code=1", "").is_err());
        assert!(pasted("https://x.example/?error=access_denied&state=s", "s").unwrap_err().contains("access_denied"));
        for bad in ["", "two words", "ключ", "https://x.example/?state=s"] {
            assert!(pasted(bad, "s").is_err(), "{bad}");
        }
    }

    #[test]
    fn bookmarks_are_filtered() {
        let bookmark = json!({"url": "https://a.example/x", "folderId": "f", "tags": [{"tag": {"id": "t", "name": "дом"}}, {"id": "u", "name": "old"}]});
        for filter in ["all", "folder:f", "tag:t", "tag:u"] {
            assert!(passes(&bookmark, filter), "{filter}");
        }
        assert!(!passes(&bookmark, "archived") && !passes(&bookmark, "tag:x") && !passes(&json!({"deletedAt": "x"}), "all"));
        assert!(passes(&json!({"archived": true}), "archived") && !passes(&json!({"archived": true}), "all"));
    }

    #[test]
    fn links_and_titles() {
        let bookmark = json!({"url": "https://a.example/(x)", "title": "[Книга] 😀"});
        assert_eq!(markdown_link(&bookmark), "[\\[Книга\\] 😀](https://a.example/%28x%29)");
        assert_eq!(title(&json!({"url": "https://a.example/x"})), "a.example");
        assert_eq!(title(&json!({"url": "нет"})), "нет");
        assert_eq!(random().unwrap().len(), 43);
    }
}
