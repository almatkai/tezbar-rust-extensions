//! Microsoft OneDrive: search, browse, share, upload and download files of OneDrive and SharePoint.
mod graph;
mod signin;
mod transfer;

use crate::{
    files,
    jobs,
    kit::{self, array, text, After, App, Fault, View},
};
use serde_json::{json, Value};
use signin::{Access, SETTINGS};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// More rows would not fit into a view.
const ROWS: usize = 250;
const TITLE: &str = "Microsoft OneDrive";
const REGISTRATIONS: &str = "https://portal.azure.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade";

struct Drive {
    recent: bool,
}

/// Where the user is: a list of folders from the top. `rooted` says that nothing is missing above.
fn crumb(item: &Value, rooted: bool) -> Value {
    json!({"id": item["id"], "name": ui::clean_line(text(item, "name"), 200), "rooted": rooted})
}

fn folder_id(screen: &Value) -> &str {
    array(&screen["path"]).last().map(|folder| text(folder, "id")).unwrap_or_default()
}

fn here(screen: &Value) -> String {
    graph::folder_path(text(screen, "drive"), folder_id(screen))
}

fn place_name(screen: &Value) -> String {
    let drive = array(&screen["drives"]).iter().find(|d| d["id"] == screen["drive"]).map(|d| text(d, "title")).unwrap_or("OneDrive");
    let folders = array(&screen["path"]).iter().map(|f| text(f, "name"));
    [drive].into_iter().chain(folders).collect::<Vec<_>>().join(" › ")
}

fn remember(name: &'static str, value: Value) -> impl FnOnce(&mut Value) -> Result<(), String> + Send + 'static {
    move |store| {
        store[name] = value;
        Ok(())
    }
}

impl Drive {
    async fn list(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.recent {
            let found = graph::recent(ctx).await?;
            screen["none"] = json!(found.is_none());
            screen["items"] = Value::Array(found.unwrap_or_default());
            return Ok(());
        }
        let saved = sdk::read_store(ctx, SETTINGS).await.unwrap_or_default();
        if array(&screen["drives"]).is_empty() {
            let (drives, failed) = graph::drives(ctx).await?;
            let known = drives.iter().find(|d| d["id"] == saved["drive"]).or(drives.first());
            screen["drive"] = known.map(|d| d["id"].clone()).unwrap_or_default();
            (screen["drives"], screen["failed"]) = (Value::Array(drives), json!(failed));
        }
        screen["sort"] = json!(if saved["sort"] == "date" { "date" } else { "relevance" });
        let page = graph::page(ctx, &graph::listing(&here(screen), text(screen, "query"), screen["sort"] == "date")).await?;
        (screen["items"], screen["next"]) = (Value::Array(page.items), json!(page.next));
        Ok(())
    }

    fn sign_in(&self, screen: &Value, view: &mut View) -> Value {
        let state = &screen["signin"];
        let (markdown, ids) = if state["setup"] == true {
            let permissions = signin::SCOPE.replace(' ', "`, `");
            let markdown = format!(
                "# Set Up Microsoft OneDrive\n\n\
                 Register an app in the Azure Portal and enter its client ID here. This is free, but Microsoft may ask you to create an Azure account first.\n\n\
                 1. Open the app registrations and choose **New registration**. Any name will do, and no redirect address is needed.\n\
                 2. As supported account types, choose any organization **and** personal Microsoft accounts.\n\
                 3. Under **Authentication**, allow public client flows.\n\
                 4. Under **API permissions**, add these delegated permissions of Microsoft Graph: `{permissions}`.\n\
                 5. Copy the **Application (client) ID** from the overview and enter it here.\n\n\
                 No client secret is needed."
            );
            (markdown, vec![view.action("Open App Registrations", "open", REGISTRATIONS), view.action("Enter Application ID…", "push", json!({"form": "client"}))])
        } else if state["code"].is_string() {
            let code = text(state, "code");
            let markdown = format!(
                "# Enter This Code\n\n## {}\n\nOpen the sign-in page, enter the code and allow the access. This view goes on by itself a few seconds later.",
                ui::escape_markdown(code)
            );
            (markdown, vec![view.action("Copy Code and Open Sign-In Page", "enter-code", state.clone()), kit::copy(view, "Copy Code", code, "Code Copied"), view.action("Check Now", "refresh", Value::Null), view.action("Cancel Sign-In", "sign-out", Value::Null)])
        } else {
            let reason = Some(text(state, "reason")).filter(|r| !r.is_empty()).map(|r| format!("{}\n\n", ui::escape_markdown(r))).unwrap_or_default();
            let markdown = format!(
                "# Sign In to Microsoft\n\n{reason}Choose **Sign In** to get a code for Microsoft's sign-in page. Personal, work and school accounts work.\n\n\
                 The access covers reading and changing your files and reading SharePoint sites. Microsoft shows it under the name of your app registration.\n\n\
                 The sign-in is kept encrypted on this computer."
            );
            (markdown, vec![view.action("Sign In", "sign-in", Value::Null), view.action("Change Application ID…", "push", json!({"form": "client"}))])
        };
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    }

    fn form(&self, screen: &Value, view: &mut View) -> Value {
        let (ids, fields) = if screen["form"] == "client" {
            let help = "The “Application (client) ID” from the overview of your app registration. Changing it signs you out.";
            (vec![view.submit("Save", "save-client", Value::Null)], vec![kit::describe("App Registration", help), kit::field("TextField", "client", "Application ID", screen, "", json!({"placeholder": "00000000-0000-0000-0000-000000000000"}))])
        } else {
            let picker = json!({"id": "items", "title": "Files and Folders", "allowMultipleSelection": true, "canChooseDirectories": true, "canChooseFiles": true});
            (vec![view.submit("Upload", "upload", Value::Null)], vec![kit::describe("Upload To", text(screen, "name")), ui::node("Form.FilePicker", picker, vec![])])
        };
        ui::node("Form", json!({"actionIds": ids}), fields)
    }

    /// The kinds of links for a file, each with its end.
    fn share(&self, screen: &Value, view: &mut View) -> Value {
        let item = &screen["item"];
        let personal = !matches!(text(&item["parentReference"], "driveType"), "business" | "documentLibrary");
        let mut sections = vec![];
        for (scope, title, days) in [("anonymous", "Anyone with the Link", &[1, 7, 30, 0][..]), ("organization", "People in Your Organization", &[1, 7, 30, 90, 0][..])] {
            if personal && scope == "organization" {
                continue;
            }
            let rows = days.iter().map(|days| {
                let ends = match days {
                    0 => "Never expires".to_owned(),
                    1 => "Expires in 24 hours".into(),
                    days => format!("Expires in {days} days"),
                };
                let id = view.action("Create and Copy Link", "share", json!({"scope": scope, "days": days}));
                kit::row(&format!("{scope}-{days}"), &ends, "", "raycast-link", &[], vec![id])
            });
            sections.push(ui::section(title, rows.collect()));
        }
        ui::node("List", json!({"searchBarPlaceholder": format!("Share {}", ui::clean_line(text(item, "name"), 100))}), sections)
    }

    fn actions(&self, screen: &Value, item: &Value, view: &mut View) -> Vec<String> {
        let folder = graph::is_folder(item);
        let mut ids = vec![];
        if folder && !self.recent {
            ids.push(view.action("Enter Directory", "enter", item.clone()));
        }
        let link = text(item, "webUrl");
        ids.push(view.action("Open in Browser", "open", link));
        ids.push(view.action(&format!("Reveal in {}", graph::drive_name(text(&item["parentReference"], "driveType"))), "parent-page", item["parentReference"].clone()));
        if let Some((program, scheme)) = graph::office(text(item, "name")).filter(|_| !folder && item["webDavUrl"].is_string()) {
            ids.push(view.action(&format!("Open in {program}"), "office", json!([scheme, item["webDavUrl"]])));
        }
        if !folder {
            ids.push(view.action("Download File", "download", item.clone()));
            kit::key(view, &["cmd", "shift"], "d");
        }
        ids.push(kit::copy(view, "Copy Direct Link", link, "Link Copied"));
        ids.push(view.action("Share Link…", "push", json!({"share": true, "permission": screen["permission"], "item": {"id": item["id"], "name": item["name"], "parentReference": item["parentReference"]}})));
        kit::key(view, &["cmd", "shift"], "s");
        self.places(screen, view, &mut ids);
        ids.push(view.action(if folder { "Delete Directory" } else { "Delete File" }, "delete", json!({"id": item["id"], "name": item["name"], "parentReference": item["parentReference"], "folder": folder})));
        if let Some(action) = view.actions.last_mut() {
            action["style"] = json!("destructive");
        }
        self.account(view, &mut ids);
        ids
    }

    fn places(&self, screen: &Value, view: &mut View, ids: &mut Vec<String>) {
        if self.recent {
            return;
        }
        if !array(&screen["path"]).is_empty() {
            ids.push(view.action("Go to Parent Directory", "up", Value::Null));
            kit::key(view, &["cmd"], "arrowUp");
        }
        ids.push(view.action("Upload to Current Directory…", "push", json!({"form": "upload", "name": place_name(screen), "target": here(screen), "drive": screen["drive"]})));
        kit::key(view, &["cmd", "shift"], "u");
        let date = screen["sort"] == "date";
        ids.push(view.action(if date { "Sort Search by Relevance" } else { "Sort Search by Last Modified" }, "sort", json!(if date { "relevance" } else { "date" })));
    }

    fn account(&self, view: &mut View, ids: &mut Vec<String>) {
        ids.push(kit::refresh(view));
        ids.push(view.action("Sign Out", "sign-out", Value::Null));
    }
}

impl App for Drive {
    fn home(&self, payload: &Value) -> Value {
        let permission = if text(&payload["preferences"], "sharePermission") == "view" { "view" } else { "edit" };
        json!({"server": !self.recent, "query": "", "path": [], "permission": permission})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["form"] == "client" {
            screen["values"] = json!({"client": signin::client(ctx).await});
        }
        if screen["form"].is_string() || screen["share"] == true {
            return Ok(());
        }
        let waiting = screen["poll"].is_number();
        (screen["signin"], screen["poll"]) = (Value::Null, Value::Null);
        match signin::access(ctx, waiting, false).await? {
            Access::Ready(_) => self.list(ctx, screen).await,
            Access::Setup => {
                screen["signin"] = json!({"setup": true});
                Ok(())
            }
            Access::Nobody(reason) => {
                screen["signin"] = json!({"reason": reason});
                Ok(())
            }
            Access::Waiting(code) => {
                (screen["signin"], screen["poll"]) = (code, json!(5000));
                Ok(())
            }
        }
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let Some(next) = screen["next"].as_str().map(str::to_owned) else { return Ok(()) };
        let page = graph::page(ctx, &next).await?;
        if let Some(items) = screen["items"].as_array_mut() {
            items.extend(page.items);
            items.truncate(ROWS);
        }
        screen["next"] = json!(page.next);
        Ok(())
    }

    async fn tick(&self, _: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        if screen["poll"].is_number() {
            return Ok(After::Reload);
        }
        if screen["form"].is_string() || screen["share"] == true {
            return Ok(After::Stay);
        }
        let session = text(screen, "session").to_owned();
        if jobs::running(&session) {
            screen["working"] = json!(true);
            return Ok(After::Redraw);
        }
        if screen["working"].take() != true {
            return Ok(After::Stay);
        }
        // New files should show up once an upload is through.
        Ok(if jobs::finished(&session) && !self.recent { After::Reload } else { After::Redraw })
    }

    fn frame(&self, screen: &Value, view: &mut View) -> Value {
        if self.recent {
            return json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter recent files"});
        }
        let mut props = kit::searched(screen, &format!("Search in {}", place_name(screen)));
        props["isShowingDetail"] = json!(true);
        let drives = array(&screen["drives"]);
        if drives.len() > 1 {
            props["searchBarAccessory"] = view.dropdown("Drive", text(screen, "drive"), "drive", drives.iter().map(|d| (text(d, "id"), text(d, "title"))));
        }
        if !array(&screen["path"]).is_empty() {
            props["backActionId"] = json!(view.callback("up", Value::Null));
        }
        props
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = TITLE.to_owned();
        if screen["form"].is_string() {
            return (title, self.form(screen, view));
        }
        if screen["share"] == true {
            return (title, self.share(screen, view));
        }
        if screen["signin"].is_object() {
            return (title, self.sign_in(screen, view));
        }
        let items = array(&screen["items"]);
        let rows: Vec<Value> = items
            .iter()
            .map(|item| {
                let ids = self.actions(screen, item, view);
                let small = graph::thumbnail(item, &["small"]);
                let icon = small.as_deref().unwrap_or(if graph::is_folder(item) { "raycast-folder" } else { "raycast-document" });
                let mut row = kit::row(text(item, "id"), text(item, "name"), "", icon, &[], ids);
                let picture = graph::thumbnail(item, &["large", "medium", "small"]).map(|link| format!("![Preview]({link})")).unwrap_or_default();
                kit::aside(&mut row, &picture, &graph::facts(item));
                row
            })
            .collect();
        let mut children: Vec<Value> = jobs::section(text(screen, "session"), view, true).into_iter().collect();
        let query = text(screen, "query");
        if rows.is_empty() {
            let mut ids = vec![];
            self.places(screen, view, &mut ids);
            self.account(view, &mut ids);
            let (title, message) = if screen["none"] == true {
                ("Recent Files Are Not Available", "Microsoft keeps this list only for work and school accounts, and an organization can turn it off.".to_owned())
            } else if self.recent {
                ("No Recent Files", "Files you open in OneDrive or SharePoint appear here.".into())
            } else if query.is_empty() {
                ("This Folder Is Empty", place_name(screen))
            } else {
                ("No Files Found", "Try another word, or search from a higher folder.".into())
            };
            children.push(ui::empty("List.EmptyView", title, &message, &ids));
        } else {
            let full = rows.len() >= ROWS && screen["next"].is_string();
            let mut name = if self.recent { "Recent".into() } else if query.is_empty() { place_name(screen) } else { format!("Found in {}", place_name(screen)) };
            if full {
                name.push_str(&format!(" (first {ROWS}, search to find others)"));
            }
            if screen["failed"].as_u64().is_some_and(|n| n > 0) {
                name.push_str(" (some SharePoint sites could not be read)");
            }
            children.push(ui::section(&name, rows));
        }
        let mut props = self.frame(screen, view);
        if screen["next"].is_string() && items.len() < ROWS {
            props["pagination"] = json!({"hasMore": true, "pageSize": 50});
        }
        (title, ui::node("List", props, children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let session = text(payload, "sessionId");
        match verb {
            "sign-in" => {
                signin::start(ctx).await?;
                return Ok(After::Reload);
            }
            "enter-code" => {
                ui::checked(sdk::copy(ctx, text(&data, "code")).await?, "Tezbar could not write to the clipboard")?;
                ui::open_url(ctx, text(&data, "url")).await?;
            }
            "sign-out" => {
                signin::forget(ctx).await?;
                *screen = json!({"server": !self.recent, "query": "", "path": [], "permission": screen["permission"], "session": session});
                return Ok(After::Reload);
            }
            "save-client" => {
                screen["values"] = payload["formValues"].clone();
                signin::use_client(ctx, text(&payload["formValues"], "client")).await?;
                return Ok(After::Return("Saved".into(), "Sign in now".into()));
            }
            "drive" => {
                let chosen = text(&payload["formValues"], "value").to_owned();
                if array(&screen["drives"]).iter().any(|d| d["id"] == chosen.as_str()) {
                    (screen["drive"], screen["path"]) = (json!(chosen), json!([]));
                    sdk::update_store(ctx, SETTINGS, remember("drive", json!(chosen))).await?;
                    return Ok(After::Reload);
                }
            }
            "sort" => {
                sdk::update_store(ctx, SETTINGS, remember("sort", data)).await?;
                return Ok(After::Reload);
            }
            "enter" => {
                let mut path = array(&screen["path"]).to_vec();
                // A folder found by a search can be anywhere below the present one.
                if text(screen, "query").is_empty() {
                    let rooted = path.last().is_none_or(|last| last["rooted"] == true);
                    path.push(crumb(&data, rooted));
                } else {
                    path = vec![crumb(&data, false)];
                }
                (screen["path"], screen["query"]) = (Value::Array(path), json!(""));
                return Ok(After::Reload);
            }
            "up" => {
                let mut path = array(&screen["path"]).to_vec();
                if let Some(last) = path.pop().filter(|last| path.is_empty() && last["rooted"] != true) {
                    let known = graph::get(ctx, &format!("{}?$select=parentReference", graph::folder_path(text(screen, "drive"), text(&last, "id")))).await?;
                    let above = &known["parentReference"];
                    let top = text(above, "path").rsplit_once("root:").is_none_or(|(_, rest)| rest.is_empty());
                    if !top && !text(above, "id").is_empty() {
                        let name = Some(text(above, "name")).filter(|n| !n.is_empty()).unwrap_or("Folder above");
                        path.push(crumb(&json!({"id": above["id"], "name": name}), false));
                    }
                }
                (screen["path"], screen["query"]) = (Value::Array(path), json!(""));
                return Ok(After::Reload);
            }
            "parent-page" => {
                let folder = graph::folder_path(text(&data, "driveId"), text(&data, "id"));
                let known = graph::get(ctx, &format!("{folder}?$select=webUrl")).await?;
                ui::open_url(ctx, text(&known, "webUrl")).await?;
            }
            "office" => {
                let (scheme, link) = (data[0].as_str().unwrap_or_default(), data[1].as_str().unwrap_or_default());
                let link = tezbar_port_kit::web::safe_link(link).filter(|link| link.starts_with("https://") && !link.contains(['|', '"', ' ']));
                let target = format!("{scheme}:ofe|u|{}", link.ok_or("This file has no address for Office")?);
                ui::checked(sdk::open(ctx, &target).await?, "Office could not be opened")?;
            }
            "download" => {
                let name = ui::clean_line(text(&data, "name"), 200);
                let own = ctx.clone();
                jobs::start(ctx, session, &format!("Download {name}"), move |job| transfer::download(own, data, job))?;
                screen["working"] = json!(true);
                return Ok(After::Redraw);
            }
            "upload" => return self.upload(ctx, session, payload, screen).await,
            "share" => {
                let (scope, days) = (text(&data, "scope").to_owned(), data["days"].as_i64().unwrap_or(0));
                return self.create_link(ctx, screen, &scope, days).await;
            }
            "delete" => {
                let name = ui::clean_line(text(&data, "name"), 200);
                let what = if data["folder"] == true { format!("The folder “{name}” and everything in it") } else { format!("“{name}”") };
                if !kit::confirm(ctx, "Delete from OneDrive?", &format!("{what} will be moved to the recycle bin of the drive."), "Delete").await? {
                    return Ok(After::Stay);
                }
                graph::delete(ctx, &graph::item_path(&data)).await?;
                return Ok(After::Changed("Deleted".into(), name));
            }
            _ => return Ok(After::Redraw),
        }
        Ok(After::Stay)
    }
}

impl Drive {
    async fn upload(&self, ctx: &ExtensionContext, session: &str, payload: &Value, screen: &Value) -> Result<After, Fault> {
        let chosen: Vec<String> = match &payload["formValues"]["items"] {
            Value::String(one) if !one.is_empty() => vec![one.clone()],
            many => array(many).iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        };
        if chosen.is_empty() {
            return Err(Fault::titled("Check the Form", "Choose at least one file or folder."));
        }
        if jobs::running(session) {
            return Err("Something is already running here. Wait for it, or cancel it first.".into());
        }
        let label = transfer::label(&chosen);
        let entries = files::blocking(move || transfer::collect(&chosen)).await?;
        let (target, drive) = (text(screen, "target").to_owned(), text(screen, "drive").to_owned());
        let taken = transfer::taken(ctx, &target, &entries).await?;
        if !taken.is_empty() {
            let message = format!("Already in this folder: {}. The new ones get a number in their name; nothing is replaced.", ui::clean_line(&taken.join(", "), 600));
            if !kit::confirm(ctx, "Keep Both?", &message, "Keep Both").await? {
                return Ok(After::Stay);
            }
        }
        let own = ctx.clone();
        jobs::start(ctx, session, &format!("Upload {label}"), move |job| transfer::upload(own, target, drive, entries, job))?;
        Ok(After::Back("Upload Started".into(), label))
    }

    async fn create_link(&self, ctx: &ExtensionContext, screen: &Value, scope: &str, days: i64) -> Result<After, Fault> {
        let item = &screen["item"];
        let kind = if screen["permission"] == "view" { "view" } else { "edit" };
        let who = if scope == "organization" { "Everyone in your organization" } else { "Anyone" };
        let name = ui::clean_line(text(item, "name"), 200);
        let can = if kind == "view" { "view" } else { "view and change" };
        if !kit::confirm(ctx, "Create a Share Link?", &format!("{who} with the link will be able to {can} “{name}”."), "Create Link").await? {
            return Ok(After::Stay);
        }
        let mut body = json!({"type": kind, "scope": scope});
        if let Some(end) = chrono::Duration::try_days(days).filter(|_| days > 0).and_then(|d| chrono::Utc::now().checked_add_signed(d)) {
            body["expirationDateTime"] = json!(end.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        }
        let made = graph::post(ctx, &format!("{}/createLink", graph::item_path(item)), &body).await?;
        let link = tezbar_port_kit::web::safe_link(text(&made["link"], "webUrl")).ok_or("Microsoft created the link but did not say what it is")?;
        let copied = sdk::copy(ctx, &link).await.and_then(|reply| ui::checked(reply, "refused"));
        copied.map_err(|_| Fault::titled("Link Created", "It could not be copied. Open the file in the browser to see its links."))?;
        Ok(After::Back("Link Copied".into(), name))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Drive { recent: command == "my-recent-files" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_place_is_named_and_addressed() {
        let mut screen = json!({"drive": "d", "drives": [{"id": "d", "title": "OneDrive"}], "path": []});
        assert_eq!((place_name(&screen), here(&screen)), ("OneDrive".into(), "/drives/d/root".into()));
        screen["path"] = json!([crumb(&json!({"id": "1", "name": "Документы"}), true)]);
        assert_eq!((place_name(&screen), here(&screen)), ("OneDrive › Документы".into(), "/drives/d/items/1".into()));
    }
}
