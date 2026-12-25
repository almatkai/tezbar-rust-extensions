//! Sketch: the documents and projects of the user's Sketch workspaces.
//!
//! The sign-in stays in memory. On disk are only the names that the last lists showed, so that
//! something is there without a network.
use crate::kit::{self, array, copy, refresh, text, After, App, Fault, View};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const HOST: &str = "https://graphql.sketch.cloud";
const MISSING: &str = "Add the email and the password of your Sketch account in the extension settings.";
const STORE: &str = "seen";
const SHARES: &str = "entries{identifier name updatedAt publicUrl project{name} version(preferredState:PROCESSED){previewFiles(scale:1,type:FULL){thumbnails{url}}}} meta{after totalCount}";

/// The account the token belongs to, and the token.
static SIGNED_IN: Mutex<Option<(String, String)>> = Mutex::new(None);

struct Account {
    email: String,
    password: String,
}

struct Sketch {
    account: Result<Account, Fault>,
}

fn hash(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.len().to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The answer to a query, or `None` when Sketch wants a new sign-in.
fn data(body: Value) -> Result<Option<Value>, Fault> {
    let first = &body["errors"][0];
    if first["code"] == 401 || first["extensions"]["code"] == "UNAUTHORIZED" {
        return Ok(None);
    }
    if first.is_object() {
        let said = ui::clean_line(text(first, "message"), 300);
        return Err(format!("Sketch says: {}", if said.is_empty() { "the request failed" } else { &said }).into());
    }
    match body["data"].is_object() {
        true => Ok(Some(body["data"].clone())),
        false => Err("Sketch answered in a format this extension does not know".into()),
    }
}

impl Account {
    /// Tells accounts apart without storing the address.
    fn id(&self) -> String {
        hash(&[&self.email])
    }

    async fn sign_in(&self) -> Result<String, Fault> {
        let body = json!({"email": self.email, "password": self.password, "grant_type": "password"});
        let reply = web::Request::post(format!("{HOST}/oauth/token"), body).timeout(20).send().await?;
        if matches!(reply.status, 400 | 401 | 403 | 422) {
            let said = ui::clean_line(text(&reply.json().unwrap_or_default(), "message"), 1000).replace(&self.password, "***");
            let said = if said.is_empty() { String::new() } else { format!(" Sketch says: {}", ui::bounded(&said, 200)) };
            return Err(Fault::setup(format!("Sketch did not accept this email and password. Accounts that sign in through a company (SSO) have no password that works here.{said}")));
        }
        let token = reply.success()?.json()?["access_token"].as_str().unwrap_or_default().to_owned();
        if token.is_empty() { Err("Sketch did not send a sign-in".into()) } else { Ok(token) }
    }

    async fn ask(&self, query: &str, variables: Value) -> Result<Value, Fault> {
        let account = hash(&[&self.email, &self.password]);
        let known = SIGNED_IN.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut token = known.filter(|(owner, _)| *owner == account).map(|(_, token)| token);
        for _ in 0..2 {
            let fresh = token.is_none();
            let bearer = match token.take() {
                Some(token) => token,
                None => self.sign_in().await?,
            };
            let request = web::Request::post(format!("{HOST}/api"), json!({"query": query, "variables": variables})).bearer(&bearer).timeout(20);
            let reply = request.send().await?;
            let found = if reply.status == 401 { None } else { data(reply.success()?.json()?)? };
            if let Some(found) = found {
                *SIGNED_IN.lock().unwrap_or_else(|e| e.into_inner()) = Some((account, bearer));
                return Ok(found);
            }
            if fresh {
                break;
            }
        }
        Err(Fault::setup("Sketch ended the sign-in. Check the email and the password in the extension settings."))
    }

    async fn workspaces(&self) -> Result<Vec<Value>, Fault> {
        let found = self.ask("query{me{personalWorkspace{identifier name} workspaces{identifier name}}}", json!({})).await?;
        let me = &found["me"];
        let mut all: Vec<Value> = vec![];
        for workspace in array(&me["workspaces"]).iter().chain([&me["personalWorkspace"]]) {
            let id = text(workspace, "identifier");
            if !id.is_empty() && !all.iter().any(|known| known["id"] == id) {
                all.push(json!({"id": id, "name": ui::clean_line(text(workspace, "name"), 200)}));
            }
        }
        if all.is_empty() { Err("Your Sketch account has no workspace".into()) } else { Ok(all) }
    }
}

fn document(share: &Value) -> Option<Value> {
    let id = Some(text(share, "identifier")).filter(|id| plain_id(id))?;
    let image = array(&share["version"]["previewFiles"][0]["thumbnails"]).iter().map(|file| text(file, "url")).find(|url| url.starts_with("https://"));
    Some(json!({
        "id": id, "name": ui::clean_line(text(share, "name"), 300), "updated": text(share, "updatedAt"), "image": image,
        "url": web::safe_link(text(share, "publicUrl")).unwrap_or_else(|| format!("https://www.sketch.com/s/{id}")),
        "project": ui::clean_line(text(&share["project"], "name"), 200),
    }))
}

/// An id that is safe in an address.
fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Sketch {
    async fn seen(&self, ctx: &ExtensionContext, account: &Account) -> Value {
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        if store["account"] == account.id() { store } else { json!({"account": account.id()}) }
    }

    async fn remember(&self, ctx: &ExtensionContext, account: &Account, name: &'static str, value: Value) {
        let id = account.id();
        // Only an aid for the next start, so a full disk is no reason to fail.
        let _ = sdk::update_store(ctx, STORE, move |store| {
            if store["account"] != id {
                *store = json!({"account": id});
            }
            store[name] = value;
            Ok(())
        })
        .await;
    }

    /// The workspace that is shown, also when Sketch cannot be asked.
    async fn workspace(&self, ctx: &ExtensionContext, account: &Account, seen: &Value, again: bool) -> Result<Value, Fault> {
        let mut all = array(&seen["workspaces"]).to_vec();
        if all.is_empty() || again {
            match account.workspaces().await {
                Ok(found) => {
                    self.remember(ctx, account, "workspaces", json!(found)).await;
                    all = found;
                }
                Err(fault) if fault.settings || all.is_empty() => return Err(fault),
                Err(_) => {}
            }
        }
        let chosen = all.iter().find(|workspace| workspace["id"] == seen["selected"]);
        Ok(chosen.or(all.first()).cloned().unwrap_or_default())
    }

    async fn documents(&self, account: &Account, screen: &Value) -> Result<(Vec<Value>, Value), Fault> {
        let after = if screen["appending"] == true { screen["after"].clone() } else { Value::Null };
        let name = text(screen, "query").trim();
        let (query, variables, place) = match screen["project"]["short"].as_str() {
            Some(id) => (
                format!("query($id:ShortId!,$after:String,$search:SharesSearchParams){{project(shortId:$id){{shares(after:$after,searchParams:$search){{{SHARES}}}}}}}"),
                json!({"id": id, "after": after, "search": {"name": name}}),
                "project",
            ),
            None => (
                format!("query($id:UUID!,$after:String,$search:SharesSearchParams){{workspace(identifier:$id){{shares(after:$after,search:$search){{{SHARES}}}}}}}"),
                json!({"id": screen["workspace"]["id"], "after": after, "search": {"name": name, "filter": null}}),
                "workspace",
            ),
        };
        let found = account.ask(&query, variables).await?;
        let shares = &found[place]["shares"];
        let rows = kit::rows(&shares["entries"])?.iter().filter_map(document).collect();
        Ok((rows, shares["meta"]["after"].clone()))
    }

    async fn projects(&self, account: &Account, workspace: &Value) -> Result<Vec<Value>, Fault> {
        let query = "query($id:UUID!,$after:String){workspace(identifier:$id){projects(after:$after,limit:200,type:STANDARD){entries{identifier name shortId} meta{after totalCount}}}}";
        let (mut all, mut after) = (vec![], Value::Null);
        for _ in 0..10 {
            let found = account.ask(query, json!({"id": workspace["id"], "after": after})).await?;
            let page = &found["workspace"]["projects"];
            all.extend(kit::rows(&page["entries"])?.iter().filter(|project| plain_id(text(project, "shortId"))).map(|project| {
                json!({"short": project["shortId"], "name": ui::clean_line(text(project, "name"), 300)})
            }));
            let next = page["meta"]["after"].clone();
            if !next.is_string() || next == after {
                break;
            }
            after = next;
        }
        Ok(all)
    }

    async fn load_documents(&self, ctx: &ExtensionContext, account: &Account, seen: &Value, screen: &mut Value) -> Result<(), Fault> {
        let whole = !screen["project"].is_object() && text(screen, "query").trim().is_empty();
        match self.documents(account, screen).await {
            Ok((rows, after)) => {
                if whole && screen["appending"] != true {
                    self.remember(ctx, account, "documents", json!({"id": screen["workspace"]["id"], "rows": rows})).await;
                }
                screen["note"] = Value::Null;
                screen["more"] = json!(after.is_string() && after != screen["after"] && !rows.is_empty());
                screen["after"] = after;
                kit::collect(screen, rows);
                Ok(())
            }
            Err(fault) => {
                let kept = &seen["documents"];
                if fault.settings || !whole || screen["appending"] == true || kept["id"] != screen["workspace"]["id"] || array(&kept["rows"]).is_empty() {
                    return Err(fault);
                }
                screen["rows"] = kept["rows"].clone();
                screen["more"] = json!(false);
                screen["note"] = json!(format!("Saved list. {}", fault.message));
                Ok(())
            }
        }
    }

    async fn load_projects(&self, ctx: &ExtensionContext, account: &Account, seen: &Value, screen: &mut Value) -> Result<(), Fault> {
        match self.projects(account, &screen["workspace"]).await {
            Ok(all) => {
                self.remember(ctx, account, "projects", json!({"id": screen["workspace"]["id"], "rows": all})).await;
                screen["note"] = Value::Null;
                screen["all"] = json!(all);
            }
            Err(fault) => {
                let kept = &seen["projects"];
                if fault.settings || kept["id"] != screen["workspace"]["id"] || array(&kept["rows"]).is_empty() {
                    return Err(fault);
                }
                screen["note"] = json!(format!("Saved list. {}", fault.message));
                screen["all"] = kept["rows"].clone();
            }
        }
        Ok(())
    }

    /// The actions that every row has.
    fn common(&self, screen: &Value, view: &mut View) -> Vec<String> {
        let mut actions = vec![refresh(view)];
        if !screen["project"].is_object() {
            actions.push(view.action("Switch Workspace", "push", json!({"kind": "workspaces"})));
        }
        actions.push(view.action("Delete Saved Lists", "forget", Value::Null));
        actions
    }

    fn draw_documents(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let common = self.common(screen, view);
        let project = &screen["project"];
        let mut rows = vec![];
        for row in array(&screen["rows"]) {
            let (id, url) = (text(row, "id"), text(row, "url"));
            let app = format!("sketch://sketch.cloud/s/{id}");
            let mut actions = vec![view.action("Open in Browser", "open", url)];
            if cfg!(target_os = "macos") {
                // The Sketch app exists only there.
                actions.insert(0, view.action("Open in Sketch", "app", app.as_str()));
                actions.push(copy(view, "Copy Sketch URL", &app, "Address copied"));
            }
            actions.push(copy(view, "Copy Web URL", url, "Address copied"));
            actions.push(copy(view, "Copy Document ID", id, "ID copied"));
            actions.extend(common.iter().cloned());
            let subtitle = if project.is_object() { "" } else { text(row, "project") };
            let mut item = kit::row(id, text(row, "name"), subtitle, vec![kit::note(kit::stamp(text(row, "updated")))], actions);
            item["props"]["icon"] = row["image"].as_str().map_or(json!("Document"), |image| json!({"source": image}));
            rows.push(item);
        }
        let place = if project.is_object() { text(project, "name") } else { text(&screen["workspace"], "name") };
        let children = self.section(screen, rows, place, ("No Documents", "There are no documents here yet."), common);
        ("Documents".into(), kit::list(children, kit::searched("Search documents by name", screen["more"] == true)))
    }

    fn draw_projects(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let common = self.common(screen, view);
        let mut rows = vec![];
        for row in array(&screen["rows"]) {
            let short = text(row, "short");
            let url = format!("https://www.sketch.com/workspace/{}/p/{short}", text(&screen["workspace"], "id"));
            let mut actions = vec![
                view.action("Show Documents", "push", json!({"kind": "documents", "server": true, "project": row})),
                view.action("Open in Browser", "open", url.as_str()),
                copy(view, "Copy Web URL", &url, "Address copied"),
                copy(view, "Copy Project ID", short, "ID copied"),
            ];
            actions.extend(common.iter().cloned());
            let mut item = kit::row(short, text(row, "name"), "", vec![], actions);
            item["props"]["icon"] = json!("Folder");
            rows.push(item);
        }
        let children = self.section(screen, rows, text(&screen["workspace"], "name"), ("No Projects", "This workspace has no projects yet."), common);
        ("Projects".into(), kit::list(children, kit::searched("Search projects by name", screen["more"] == true)))
    }

    fn section(&self, screen: &Value, rows: Vec<Value>, place: &str, nothing: (&str, &str), actions: Vec<String>) -> Vec<Value> {
        if rows.is_empty() {
            let (title, body) = if text(screen, "query").trim().is_empty() { nothing } else { ("Nothing Found", "Try another name.") };
            return vec![ui::empty("List.EmptyView", title, body, &actions)];
        }
        let title = match screen["note"].as_str() {
            Some(note) => format!("{place} · {note}"),
            None => place.to_owned(),
        };
        vec![ui::section(&title, rows)]
    }
}

impl App for Sketch {
    fn home(&self, command: &str) -> Value {
        json!({"kind": if command == "searchProjects" { "projects" } else { "documents" }, "server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let account = self.account.as_ref().map_err(Clone::clone)?;
        let kind = text(screen, "kind").to_owned();
        let query = json!(text(screen, "query"));
        let more = screen["appending"] == true;
        if kind == "projects" && kit::only_searching(screen) {
            kit::narrow(screen, |row, query| kit::contains(query, &[text(row, "name")]));
            return Ok(());
        }
        let seen = self.seen(ctx, account).await;
        let again = !more && screen["loaded"] == query;
        let workspace = self.workspace(ctx, account, &seen, again || kind == "workspaces").await?;
        if screen["workspace"] != workspace {
            screen["after"] = Value::Null;
        }
        screen["workspace"] = workspace;
        match kind.as_str() {
            "workspaces" => screen["rows"] = self.seen(ctx, account).await["workspaces"].clone(),
            "projects" => {
                self.load_projects(ctx, account, &seen, screen).await?;
                kit::narrow(screen, |row, query| kit::contains(query, &[text(row, "name")]));
            }
            _ => {
                if !more {
                    screen["after"] = Value::Null;
                }
                self.load_documents(ctx, account, &seen, screen).await?;
            }
        }
        screen["loaded"] = query;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "projects" => self.draw_projects(screen, view),
            "workspaces" => {
                let mut rows = vec![];
                for row in array(&screen["rows"]) {
                    let active = row["id"] == screen["workspace"]["id"];
                    let actions = vec![view.action("Show This Workspace", "choose", row.clone())];
                    let note = if active { vec![kit::tag("Shown", "green")] } else { vec![] };
                    rows.push(kit::row(text(row, "id"), text(row, "name"), "", note, actions));
                }
                ("Switch Workspace".into(), kit::list(rows, json!({"searchBarPlaceholder": "Search workspaces"})))
            }
            _ => self.draw_documents(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "app" => {
                let reply = sdk::open(ctx, data.as_str().unwrap_or_default()).await?;
                ui::checked(reply, "Tezbar could not open the Sketch app")?;
                Ok(After::Reply(sdk::unchanged()))
            }
            "choose" => {
                let account = self.account.as_ref().map_err(Clone::clone)?;
                self.remember(ctx, account, "selected", data["id"].clone()).await;
                Ok(After::Done(format!("Showing {}", text(&data, "name"))))
            }
            "forget" => {
                sdk::update_store(ctx, STORE, |store| {
                    *store = json!({});
                    Ok(())
                })
                .await?;
                Ok(After::Said("The saved lists were deleted".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let account = || {
        // A password may contain anything, also spaces at its ends.
        let password = text(&payload["preferences"], "password").to_owned();
        let email = kit::setting(payload, "email", MISSING)?;
        if password.is_empty() { Err(Fault::setup(MISSING)) } else { Ok(Account { email, password }) }
    };
    kit::serve(&Sketch { account: account() }, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ended_sign_in_is_told_from_other_errors() {
        assert_eq!(data(json!({"errors": [{"code": 401, "message": "x"}]})), Ok(None));
        assert_eq!(data(json!({"errors": [{"extensions": {"code": "UNAUTHORIZED"}}], "data": null})), Ok(None));
        assert_eq!(data(json!({"errors": [{"message": "Too deep"}]})).unwrap_err().message, "Sketch says: Too deep");
        assert_eq!(data(json!({"data": {"me": 1}})), Ok(Some(json!({"me": 1}))));
        assert!(data(json!([])).is_err());
    }

    #[test]
    fn a_document_needs_an_id_and_only_loads_secure_pictures() {
        let share = json!({"identifier": "a-1", "name": " Icon\nset ", "publicUrl": "javascript:1", "project": null,
                           "version": {"previewFiles": [{"thumbnails": [{"url": "http://a.example/x"}, {"url": "https://a.example/y"}]}]}});
        let row = document(&share).unwrap();
        assert_eq!((text(&row, "name"), text(&row, "image"), text(&row, "url")), ("Icon set", "https://a.example/y", "https://www.sketch.com/s/a-1"));
        assert_eq!(document(&json!({"identifier": "a", "version": null})).unwrap()["image"], Value::Null);
        for bad in [json!({}), json!({"identifier": "../x"}), json!(null)] {
            assert!(document(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn parts_of_a_hash_cannot_be_moved() {
        assert_ne!(hash(&["ab", "c"]), hash(&["a", "bc"]));
        assert_eq!(hash(&["a"]).len(), 64);
    }
}
