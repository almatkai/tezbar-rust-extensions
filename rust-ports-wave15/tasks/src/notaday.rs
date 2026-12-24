//! Notaday: open tasks and routines, channels, tags and shared Spaces.
use crate::{
    kit::{self, array, field, id, refresh, text, After, App, Fault, Page, Row, View},
    time,
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.notaday.com";
/// Entries outside every Space.
const PERSONAL: &str = "personal";

struct Notaday {
    token: String,
    command: String,
}

/// What differs between channels and tags.
struct Label {
    path: &'static str,
    one: &'static str,
    many: &'static str,
    icon: &'static str,
    color: &'static str,
}

const CHANNEL: Label = Label { path: "channels", one: "Channel", many: "Channels", icon: "folder", color: "#8fd3c7" };
const TAG: Label = Label { path: "tags", one: "Tag", many: "Tags", icon: "tag", color: "#8a8a8a" };

fn label(screen: &Value) -> &'static Label {
    if screen["label"] == "tags" { &TAG } else { &CHANNEL }
}

fn space_of(row: &Value) -> String {
    Some(id(&row["workspaceId"])).filter(|s| !s.is_empty()).unwrap_or(PERSONAL.into())
}

fn find<'a>(rows: &'a Value, key: &str) -> Option<&'a Value> {
    array(rows).iter().find(|row| id(&row["id"]) == key)
}

fn open(entry: &Value) -> bool {
    entry["type"] != "journal" && entry["completed"] != true && entry["timeClass"] != "completed"
}

fn duration(minutes: u64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, rest) => format!("{rest} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, rest) => format!("{hours} h {rest} min"),
    }
}

/// A whole number above zero; `null` for an empty field.
fn positive(raw: &str) -> Option<Value> {
    if raw.is_empty() {
        return Some(Value::Null);
    }
    raw.parse::<u32>().ok().filter(|n| *n > 0).map(|n| json!(n))
}

/// The channels or tags of a Space that can be chosen: those in use and those already chosen.
fn choices(rows: &Value, space: &str, chosen: &[String]) -> Vec<(String, String)> {
    let rows: Vec<Value> = array(rows).iter().filter(|r| space_of(r) == space && (r["archived"] != true || chosen.contains(&id(&r["id"])))).cloned().collect();
    kit::pairs(&json!(rows), "name")
}

fn members(space: &Value) -> Vec<(String, String)> {
    array(&space["members"]).iter().map(|m| (id(&m["userId"]), kit::short(text(m, "name")))).filter(|(id, _)| !id.is_empty()).collect()
}

fn tags_of(entry: &Value) -> Vec<String> {
    array(&entry["tagIds"]).iter().map(id).collect()
}

fn dropdown(none: &str, options: &[(String, String)]) -> Value {
    let mut all = vec![json!(["", none])];
    all.extend(options.iter().map(|(id, name)| json!([id, name])));
    json!({"options": all})
}

fn space_dropdown(screen: &Value, chosen: &str) -> Value {
    let mut options = vec![json!([PERSONAL, "Personal"])];
    options.extend(kit::pairs(&screen["spaces"], "name").into_iter().map(|(id, name)| json!([id, name])));
    field("Dropdown", "space", "Space", screen, json!(chosen), json!({"options": options}))
}

fn space_tag(screen: &Value, row: &Value) -> Option<Value> {
    find(&screen["spaces"], &id(&row["workspaceId"])).map(|space| kit::tag(kit::short(text(space, "name")), kit::hex(&space["color"]).unwrap_or("SecondaryText")))
}

fn api_space(space: &str) -> Value {
    if space.is_empty() || space == PERSONAL { Value::Null } else { json!(space) }
}

impl Notaday {
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let request = || web::Request::new(method.clone(), format!("{API}/{path}")).bearer(&self.token).header("Accept", "application/json").limit(16 * 1024 * 1024);
        kit::exchange(request, method == Method::GET, body, &[&self.token]).await
    }

    async fn rows(&self, path: &str) -> Result<Value, Fault> {
        Ok(json!(kit::listed(&self.call(Method::GET, path, None).await?, "")?))
    }

    async fn entry_lists(&self, screen: &mut Value) -> Result<(), Fault> {
        // Archived ones too, or saving an old entry would take its archived channel away.
        let (channels, tags, spaces) = tokio::join!(self.rows("channels?includeArchived=true"), self.rows("tags?includeArchived=true"), self.rows("workspaces"));
        screen["channels"] = channels?;
        screen["tags"] = tags?;
        screen["spaces"] = spaces?;
        Ok(())
    }

    fn entries(screen: &Value, view: &mut View) -> Page {
        let filter = Some(text(screen, "space")).filter(|s| !s.is_empty()).unwrap_or("all");
        let shown: Vec<&Value> = array(&screen["rows"]).iter().filter(|e| filter == "all" || space_of(e) == filter).collect();
        let searched = json!({"rows": shown, "query": screen["query"], "shown": screen["shown"]});
        let (rows, more) = kit::matching(&searched, |e| format!("{} {}", text(e, "title"), text(e, "description")));
        let actions = vec![refresh(view), view.action("Open Settings", "settings", Value::Null)];
        let rows = rows.iter().map(|entry| {
            let key = id(&entry["id"]);
            let backlog = entry["backlog"] == true;
            let mut ids = vec![view.action("Edit Entry", "push", json!({"kind": "entry", "item": entry}))];
            ids.push(view.action("Mark as Done", "toggle", json!([key, "toggle-complete", "Entry Marked as Done"])));
            ids.push(view.action(if backlog { "Move from Backlog" } else { "Move to Backlog" }, "toggle", json!([key, "toggle-backlog", "Entry Moved"])));
            ids.push(kit::copy(view, "Copy Title", text(entry, "title"), "Copied the title"));
            if !text(entry, "description").is_empty() {
                ids.push(kit::copy(view, "Copy Description", text(entry, "description"), "Copied the description"));
            }
            ids.push(kit::copy(view, "Copy Entry ID", &key, "Copied the ID"));
            ids.extend(actions.clone());
            let mut notes: Vec<Value> = space_tag(screen, entry).into_iter().collect();
            let space = find(&screen["spaces"], &id(&entry["workspaceId"])).unwrap_or(&Value::Null);
            let assignee = id(&entry["assigneeId"]);
            notes.extend(members(space).into_iter().find(|(id, _)| *id == assignee).map(|(_, name)| kit::note(format!("\u{2192} {name}"))));
            notes.extend(entry["estimatedDuration"].as_u64().filter(|n| *n > 0).map(|n| kit::note(duration(n))));
            let routine = entry["type"] == "routine";
            notes.extend(entry["intervalDays"].as_u64().filter(|n| routine && *n > 1).map(|n| kit::note(format!("every {n} days"))));
            if backlog {
                notes.push(kit::note("Backlog"));
            }
            notes.push(kit::note(time::field_date(text(entry, "dueDate"))));
            notes.extend(Some(tags_of(entry).len()).filter(|n| *n > 0).map(|n| kit::note(format!("{n} {}", if n == 1 { "tag" } else { "tags" }))));
            let icon = match () {
                () if routine => kit::icon("repeat", "purple"),
                () if entry["timeClass"] == "due" => kit::icon("clock", "red"),
                () => kit::icon("circle", "green"),
            };
            Row { id: &key, title: text(entry, "title"), subtitle: text(entry, "description"), icon, accessories: notes, actions: ids, ..Row::default() }.build()
        });
        let rows: Vec<Value> = rows.collect();
        let message = if text(screen, "query").is_empty() { "There are no open tasks or routines here." } else { "Try other words." };
        let mut props = kit::local("Search open entries", more);
        if !array(&screen["spaces"]).is_empty() {
            let mut options = vec![("all".to_owned(), "All Spaces".to_owned()), (PERSONAL.into(), "Personal".into())];
            options.extend(kit::pairs(&screen["spaces"], "name"));
            let options: Vec<(&str, &str)> = options.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            props["searchBarAccessory"] = kit::choice(view, "Space", "space", filter, false, &options);
        }
        Page::new("Open Entries", kit::list(kit::rows_or(rows, "No Open Entries", message, &actions), props))
    }

    fn entry_form(screen: &Value, view: &mut View) -> Page {
        let entry = &screen["item"];
        let new = entry.is_null();
        let space = text(screen, "space");
        let number = |key: &str| entry[key].as_u64().filter(|n| *n > 0).map(|n| n.to_string());
        let kind = if entry["type"] == "routine" { "routine" } else { "task" };
        let mut fields = vec![
            field("TextField", "title", "Title", screen, json!(text(entry, "title")), json!({"required": true})),
            field("TextArea", "description", "Description", screen, json!(text(entry, "description")), json!({})),
            field("Dropdown", "type", "Type", screen, json!(kind), json!({"options": [["task", "Task"], ["routine", "Routine"]]})),
            kit::date_field("dueDate", "Due Date", screen, &time::field_date(text(entry, "dueDate"))),
            field("TextField", "intervalDays", "Repeat Every", screen, json!(number("intervalDays").unwrap_or("1".into())), json!({"placeholder": "Days, for routines only"})),
            field("TextField", "estimatedDuration", "Duration", screen, json!(number("estimatedDuration")), json!({"placeholder": "Minutes"})),
        ];
        if !array(&screen["spaces"]).is_empty() || space != PERSONAL {
            fields.push(space_dropdown(screen, space));
        }
        // The names of these fields carry the Space, so a choice never moves to another one.
        if let Some(shared) = find(&screen["spaces"], space) {
            fields.push(field("Dropdown", &format!("assignee_{space}"), "Assignee", screen, json!(id(&entry["assigneeId"])), dropdown("Nobody", &members(shared))));
        }
        let channel = id(&entry["channelId"]);
        let channels = choices(&screen["channels"], space, std::slice::from_ref(&channel));
        fields.push(field("Dropdown", &format!("channel_{space}"), "Channel", screen, json!(channel), dropdown("No Channel", &channels)));
        let tags = tags_of(entry);
        fields.push(kit::tag_field(&format!("tags_{space}"), "Tags", screen, &choices(&screen["tags"], space, &tags), &tags));
        let mut actions = vec![view.submit(if new { "Create Entry" } else { "Save Entry" }, "save-entry", Value::Null)];
        if !new {
            let key = id(&entry["id"]);
            actions.push(view.action(if entry["completed"] == true { "Mark as Open" } else { "Mark as Done" }, "toggle", json!([key, "toggle-complete", "Entry Updated"])));
            actions.push(view.action(if entry["backlog"] == true { "Move from Backlog" } else { "Move to Backlog" }, "toggle", json!([key, "toggle-backlog", "Entry Moved"])));
        }
        Page::new(if new { "Create Entry" } else { "Edit Entry" }, kit::form(fields, actions))
    }

    async fn save_entry(&self, screen: &mut Value, payload: &Value) -> Result<After, Fault> {
        let entry = |name: &str| kit::entry(payload, name);
        let old = screen["item"].clone();
        let space = text(screen, "space").to_owned();
        let chosen = Some(entry("space")).filter(|s| !s.is_empty()).unwrap_or(&space).to_owned();
        if chosen != space {
            kit::typed(screen, payload);
            let more = !choices(&screen["channels"], &chosen, &[]).is_empty() || !choices(&screen["tags"], &chosen, &[]).is_empty() || find(&screen["spaces"], &chosen).is_some();
            screen["space"] = json!(chosen);
            if more {
                return Ok(After::Said("Space Changed".into(), "Choose from its people, channels and tags, then save".into()));
            }
        }
        let (due, length, interval) = (time::typed_date(entry("dueDate")), positive(entry("estimatedDuration")), positive(entry("intervalDays")));
        let mut errors = vec![];
        if entry("title").is_empty() {
            errors.push(("title", "Enter a title".to_owned()));
        }
        if due.is_none() {
            errors.push(("dueDate", format!("Enter a date: {}", time::DAY_HINT)));
        }
        for (name, value) in [("estimatedDuration", &length), ("intervalDays", &interval)] {
            if value.is_none() {
                errors.push((name, "Enter a whole number above 0".to_owned()));
            }
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let pick = |name: &str| Some(entry(&format!("{name}_{chosen}"))).filter(|s| !s.is_empty()).map(str::to_owned);
        let tags = kit::picked(payload, &format!("tags_{chosen}"), &choices(&screen["tags"], &chosen, &tags_of(&old)));
        let due = due.unwrap_or_default();
        let same = !due.is_null() && entry("dueDate") == time::field_date(text(&old, "dueDate"));
        let mut body = json!({
            "title": entry("title"), "description": entry("description"), "type": if entry("type") == "routine" { "routine" } else { "task" },
            "workspaceId": api_space(&chosen), "assigneeId": pick("assignee"), "channelId": pick("channel"), "tagIds": tags,
            "dueDate": if same { old["dueDate"].clone() } else { due }, "estimatedDuration": length,
        });
        if body["type"] == "routine" {
            body["intervalDays"] = interval.filter(|v| !v.is_null()).unwrap_or(json!(1));
        }
        if old.is_null() {
            self.call(Method::POST, "entries", Some(body)).await?;
            return Ok(After::Finished(json!({"title": "Entry Created", "message": entry("title")})));
        }
        self.call(Method::PATCH, &format!("entries/{}", kit::part(&id(&old["id"]))), Some(body)).await?;
        Ok(After::Done("Entry Updated".into(), String::new()))
    }

    fn labels(screen: &Value, view: &mut View) -> Page {
        let kind = label(screen);
        let create = view.action(&format!("Create {}", kind.one), "push", json!({"kind": "label", "label": kind.path}));
        let update = refresh(view);
        let (rows, more) = kit::matching(screen, |r| format!("{} {}", text(r, "name"), text(r, "description")));
        let rows = rows.iter().map(|row| {
            let actions = vec![
                view.action(&format!("Edit {}", kind.one), "push", json!({"kind": "label", "label": kind.path, "item": row})),
                create.clone(),
                kit::danger(view, &format!("Delete {}", kind.one), "delete-label", row["id"].clone()),
                update.clone(),
            ];
            let mut notes: Vec<Value> = space_tag(screen, row).into_iter().collect();
            if row["archived"] == true {
                notes.push(kit::note("Archived"));
            }
            let icon = kit::icon(kind.icon, kit::hex(&row["color"]).unwrap_or("SecondaryText"));
            Row { id: &id(&row["id"]), title: text(row, "name"), subtitle: text(row, "description"), icon, accessories: notes, actions, ..Row::default() }.build()
        });
        let rows = rows.collect();
        let empty = if text(screen, "query").is_empty() { format!("Create your first {}.", kind.one.to_lowercase()) } else { "Try other words.".into() };
        let rows = kit::rows_or(rows, &format!("No {}", kind.many), &empty, &[create, update]);
        Page::new(kind.many, kit::list(rows, kit::local(&format!("Search {}", kind.many.to_lowercase()), more)))
    }

    fn label_form(screen: &Value, view: &mut View) -> Page {
        let (kind, item) = (label(screen), &screen["item"]);
        let new = item.is_null();
        let mut fields = vec![field("TextField", "name", "Name", screen, json!(text(item, "name")), json!({"required": true}))];
        if kind.path == "channels" {
            fields.push(field("TextArea", "description", "Description", screen, json!(text(item, "description")), json!({})));
        }
        let color = kit::hex(&item["color"]).unwrap_or(kind.color);
        fields.push(field("TextField", "color", "Color", screen, json!(color), json!({"placeholder": kind.color})));
        if !new {
            let space = find(&screen["spaces"], &id(&item["workspaceId"])).map_or("Personal".into(), |s| kit::short(text(s, "name")));
            fields.push(kit::describe("Space", &space));
        } else if !array(&screen["spaces"]).is_empty() {
            fields.push(space_dropdown(screen, PERSONAL));
        }
        fields.push(field("Checkbox", "archived", "Archive", screen, json!(item["archived"] == true), json!({"label": "Archived"})));
        let title = format!("{} {}", if new { "Create" } else { "Edit" }, kind.one);
        let save = view.submit(&if new { title.clone() } else { format!("Save {}", kind.one) }, "save-label", Value::Null);
        Page::new(title, kit::form(fields, vec![save]))
    }

    /// Name and color of a channel, tag or Space.
    fn named(screen: &mut Value, payload: &Value, color: &str) -> Result<Value, Fault> {
        let (name, typed) = (kit::entry(payload, "name"), json!(kit::entry(payload, "color")));
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        let color = if typed == "" { Some(color) } else { kit::hex(&typed) };
        if color.is_none() {
            errors.push(("color", "Enter a color like #8fd3c7".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        Ok(json!({"name": name, "color": color}))
    }

    /// Creates `path`, or changes it if the screen has an item.
    async fn save(&self, screen: &Value, path: &str, one: &str, body: Value) -> Result<After, Fault> {
        let old = id(&screen["item"]["id"]);
        let (method, path, done) = if old.is_empty() { (Method::POST, path.to_owned(), "Created") } else { (Method::PATCH, format!("{path}/{}", kit::part(&old)), "Updated") };
        let name = text(&body, "name").to_owned();
        self.call(method, &path, Some(body)).await?;
        Ok(After::Done(format!("{one} {done}"), name))
    }

    fn spaces(screen: &Value, view: &mut View) -> Page {
        let create = view.action("Create Space", "push", json!({"kind": "space"}));
        let update = refresh(view);
        let rows = array(&screen["rows"]).iter().take(200).map(|space| {
            let key = id(&space["id"]);
            let owner = space["role"] == "owner";
            let mut actions = vec![view.action("Show Members", "push", json!({"kind": "members", "space": key, "me": screen["me"]}))];
            if owner {
                actions.push(view.action("Edit Space", "push", json!({"kind": "space", "item": space})));
                actions.push(view.action("Invite by Email", "push", json!({"kind": "invite", "item": space})));
                actions.push(view.action("Copy Invite Link", "link", json!(key)));
            }
            actions.push(create.clone());
            if owner {
                actions.push(kit::danger(view, "Delete Space", "delete-space", json!(key)));
            } else if screen["me"].is_string() {
                actions.push(kit::danger(view, "Leave Space", "leave", json!(key)));
            }
            actions.push(update.clone());
            let count = format!("{}/{} members", kit::show(&space["memberCount"]), kit::show(&space["memberLimit"]));
            let icon = kit::icon("list", kit::hex(&space["color"]).unwrap_or("SecondaryText"));
            Row { id: &key, title: text(space, "name"), subtitle: if owner { "Owner" } else { "Member" }, icon, accessories: vec![kit::note(count)], actions, ..Row::default() }.build()
        });
        let rows = rows.collect();
        let rows = kit::rows_or(rows, "No Spaces", "Create a Space to share entries, channels and tags with others.", &[create, update]);
        Page::new("Spaces", kit::list(rows, json!({"searchBarPlaceholder": "Search spaces"})))
    }

    fn member_list(screen: &Value, view: &mut View) -> Page {
        let space = &screen["item"];
        let owner = space["role"] == "owner";
        let key = id(&space["id"]);
        let update = refresh(view);
        let people = array(&space["members"]).iter().map(|member| {
            let user = id(&member["userId"]);
            let me = screen["me"] == user.as_str();
            let mut actions = vec![];
            if owner && member["role"] != "owner" {
                actions.push(kit::danger(view, "Remove Member", "remove", json!(user)));
            }
            if !owner && me {
                actions.push(kit::danger(view, "Leave Space", "leave", json!(key)));
            }
            if owner {
                actions.push(view.action("Copy Invite Link", "link", json!(key)));
            }
            actions.push(update.clone());
            let role = if member["role"] == "owner" { "Owner" } else { "Member" };
            Row { id: &user, title: text(member, "name"), subtitle: if me { "You" } else { "" }, icon: kit::icon("person", "SecondaryText"), accessories: vec![kit::note(role)], actions, ..Row::default() }.build()
        });
        let people = people.collect();
        let invites = array(&screen["invites"]).iter().map(|invite| {
            let mut actions = vec![];
            if invite["link"] == true {
                actions.push(view.action("Copy Invite Link", "copy-invite", invite["id"].clone()));
            }
            actions.push(kit::danger(view, "Revoke Invite", "revoke", invite["id"].clone()));
            let email = text(invite, "email");
            let expires = time::field_date(text(invite, "expiresAt"));
            let expires = if expires.is_empty() { expires } else { format!("until {expires}") };
            Row { id: &id(&invite["id"]), title: if email.is_empty() { "Invite link" } else { email }, icon: kit::icon("link", "SecondaryText"), accessories: vec![kit::note(expires)], actions, ..Row::default() }.build()
        });
        let invites: Vec<Value> = invites.collect();
        let mut sections = vec![ui::section(&format!("Members ({} of {})", array(&space["members"]).len(), kit::show(&space["memberLimit"])), people)];
        if !invites.is_empty() {
            sections.push(ui::section("Open Invites", invites));
        }
        Page::new(format!("{} Members", kit::short(text(space, "name"))), kit::list(sections, json!({"searchBarPlaceholder": "Search members and invites"})))
    }

    /// Deletes `path` after asking.
    async fn delete(&self, ctx: &ExtensionContext, path: String, ask: [&str; 3], said: &str) -> Result<Option<After>, Fault> {
        if !kit::confirm(ctx, ask[0], ask[1], ask[2]).await? {
            return Ok(None);
        }
        self.call(Method::DELETE, &path, None).await?;
        Ok(Some(After::Changed(said.into(), String::new())))
    }

    async fn copy_link(ctx: &ExtensionContext, invite: &Value, space: &str) -> Result<After, Fault> {
        let token = text(invite, "token");
        if token.is_empty() {
            return Err("Notaday did not return an invite link".into());
        }
        ui::copy_text(ctx, &format!("https://app.notaday.com/join/{}", kit::part(token)), "").await?;
        Ok(After::Changed("Invite Link Copied".into(), format!("Anyone with the link can join {space}")))
    }
}

impl App for Notaday {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "create-entry" => json!({"kind": "entry", "space": PERSONAL}),
            "manage-tags" => json!({"kind": "labels", "label": "tags", "local": true}),
            "manage-channels" => json!({"kind": "labels", "label": "channels", "local": true}),
            "manage-spaces" => json!({"kind": "spaces"}),
            _ => json!({"kind": "entries", "local": true, "space": "all"}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.token.is_empty() {
            return Err(Fault::setup("API Token Needed", "Create an API token in Notaday and enter it in the extension settings.", None));
        }
        match text(screen, "kind") {
            "entries" => {
                let (rows, spaces) = tokio::join!(self.rows("entries?completed=false"), self.rows("workspaces"));
                let mut rows: Vec<Value> = array(&rows?).iter().filter(|e| open(e)).cloned().collect();
                rows.sort_by_key(|e| e["backlog"] == true);
                screen["rows"] = json!(rows);
                screen["spaces"] = spaces.unwrap_or_default();
            }
            "entry" => {
                self.entry_lists(screen).await?;
                if !screen["item"].is_null() {
                    let entry = self.call(Method::GET, &format!("entries/{}", kit::part(&id(&screen["item"]["id"]))), None).await?;
                    if entry["id"].is_null() {
                        return Err("Notaday did not return this entry".into());
                    }
                    screen["space"] = json!(space_of(&entry));
                    screen["item"] = entry;
                }
            }
            "labels" => {
                let path = format!("{}?includeArchived=true", label(screen).path);
                let (rows, spaces) = tokio::join!(self.rows(&path), self.rows("workspaces"));
                screen["rows"] = rows?;
                screen["spaces"] = spaces.unwrap_or_default();
            }
            "label" => screen["spaces"] = self.rows("workspaces").await?,
            "spaces" => {
                let (rows, me) = tokio::join!(self.rows("workspaces"), self.call(Method::GET, "users/me", None));
                screen["rows"] = rows?;
                screen["me"] = json!(me.ok().map(|me| id(&me["id"])).filter(|s| !s.is_empty()));
            }
            "members" => {
                let key = text(screen, "space").to_owned();
                let spaces = self.rows("workspaces").await?;
                screen["item"] = find(&spaces, &key).cloned().ok_or_else(|| Fault::titled("Space Not Found", "You no longer have access to this Space."))?;
                screen["invites"] = json!([]);
                if screen["item"]["role"] == "owner" {
                    let invites = self.rows(&format!("workspaces/{}/invites", kit::part(&key))).await?;
                    // The token itself is fetched again when it is copied.
                    screen["invites"] = array(&invites).iter().map(|i| json!({"id": id(&i["id"]), "email": i["email"], "expiresAt": i["expiresAt"], "link": i["token"].is_string()})).collect();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let item = &screen["item"];
        match text(screen, "kind") {
            "entry" => Self::entry_form(screen, view),
            "labels" => Self::labels(screen, view),
            "label" => Self::label_form(screen, view),
            "spaces" => Self::spaces(screen, view),
            "members" => Self::member_list(screen, view),
            "space" => {
                let new = item.is_null();
                let mut fields = vec![
                    field("TextField", "name", "Name", screen, json!(text(item, "name")), json!({"required": true})),
                    field("TextField", "color", "Color", screen, json!(kit::hex(&item["color"]).unwrap_or(CHANNEL.color)), json!({"placeholder": CHANNEL.color})),
                ];
                if new {
                    fields.push(kit::describe("", "A new Space needs Notaday Pro. The people you invite do not."));
                }
                Page::new(if new { "Create Space" } else { "Edit Space" }, kit::form(fields, vec![view.submit(if new { "Create Space" } else { "Save Space" }, "save-space", Value::Null)]))
            }
            "invite" => {
                let places = format!("{} of {} places are taken.", kit::show(&item["memberCount"]), kit::show(&item["memberLimit"]));
                let fields = vec![field("TextField", "email", "Email", screen, json!(""), json!({"required": true, "placeholder": "name@example.com"})), kit::describe("", &places)];
                Page::new(format!("Invite to {}", kit::short(text(item, "name"))), kit::form(fields, vec![view.submit("Send Invite", "invite", Value::Null)]))
            }
            _ => Self::entries(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let key = id(if data.is_array() { &data[0] } else { &data });
        let space = if screen["kind"] == "members" { screen["item"].clone() } else { find(&screen["rows"], &key).cloned().unwrap_or_default() };
        let (space_path, name) = (format!("workspaces/{}", kit::part(&id(&space["id"]))), kit::short(text(&space, "name")));
        let done = match verb {
            "save-entry" => return self.save_entry(screen, payload).await,
            "toggle" => {
                let what = data[1].as_str().filter(|w| ["toggle-complete", "toggle-backlog"].contains(w)).ok_or_else(Fault::unknown)?;
                self.call(Method::PATCH, &format!("entries/{}/{what}", kit::part(&key)), None).await?;
                let said = data[2].as_str().unwrap_or("Entry Updated").to_owned();
                return Ok(if screen["kind"] == "entry" { After::Done(said, String::new()) } else { After::Changed(said, String::new()) });
            }
            "save-label" => {
                let kind = label(screen);
                let mut body = Self::named(screen, payload, kind.color)?;
                body["archived"] = json!(payload["formValues"]["archived"] == true);
                if kind.path == "channels" {
                    body["description"] = json!(kit::entry(payload, "description"));
                }
                if screen["item"].is_null() {
                    body["workspaceId"] = api_space(kit::entry(payload, "space"));
                }
                return self.save(screen, kind.path, kind.one, body).await;
            }
            "save-space" => {
                let body = Self::named(screen, payload, CHANNEL.color)?;
                return self.save(screen, "workspaces", "Space", body).await;
            }
            "delete-label" => {
                let kind = label(screen);
                let ask = [&*format!("Delete {name}?"), "This cannot be undone.", &*format!("Delete {}", kind.one)];
                self.delete(ctx, format!("{}/{}", kind.path, kit::part(&key)), ask, &format!("{} Deleted", kind.one)).await?
            }
            "delete-space" => {
                let ask = [&*format!("Delete {name}?"), "What is in it goes back to the personal space of whoever created it. Members lose access.", "Delete Space"];
                self.delete(ctx, space_path, ask, "Space Deleted").await?
            }
            "leave" => {
                let me = screen["me"].as_str().ok_or_else(Fault::unknown)?;
                let ask = [&*format!("Leave {name}?"), "You lose access to everything in it until someone invites you again.", "Leave Space"];
                let done = self.delete(ctx, format!("{space_path}/members/{}", kit::part(me)), ask, "You Left the Space").await?;
                done.map(|done| if screen["kind"] == "members" { After::Done("You Left the Space".into(), name) } else { done })
            }
            "remove" => {
                let person = members(&space).into_iter().find(|(id, _)| *id == key).map(|(_, name)| name).ok_or_else(Fault::unknown)?;
                let message = format!("{person} loses access to {name}. What they created stays, but nothing is assigned to them any more.");
                self.delete(ctx, format!("{space_path}/members/{}", kit::part(&key)), [&format!("Remove {person}?"), &message, "Remove Member"], "Member Removed").await?
            }
            "revoke" => {
                let ask = ["Revoke this invite?", "It stops working for everyone who has it.", "Revoke Invite"];
                self.delete(ctx, format!("{space_path}/invites/{}", kit::part(&key)), ask, "Invite Revoked").await?
            }
            "invite" => {
                let email = kit::entry(payload, "email").to_owned();
                let valid = email.split_once('@').is_some_and(|(user, host)| !user.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.')) && !email.contains(char::is_whitespace);
                if !valid {
                    return Err(kit::invalid(screen, payload, &[("email", "Enter an email address".into())]));
                }
                kit::typed(screen, payload);
                let space = &screen["item"];
                if !kit::confirm(ctx, "Send this invite?", &format!("{email} can join {}.", text(space, "name")), "Send Invite").await? {
                    return Ok(After::Stay);
                }
                let invite = self.call(Method::POST, &format!("workspaces/{}/invites", kit::part(&id(&space["id"]))), Some(json!({"email": email}))).await?;
                let said = if invite["emailSent"] == false { "Invite created, but the email was not sent" } else { "Invite Sent" };
                return Ok(After::Done(said.into(), String::new()));
            }
            "link" => {
                if !kit::confirm(ctx, "Create an invite link?", &format!("Anyone with the link can join {name}."), "Create Link").await? {
                    return Ok(After::Stay);
                }
                let invite = self.call(Method::POST, &format!("{space_path}/invites"), Some(json!({}))).await?;
                return Self::copy_link(ctx, &invite, &name).await;
            }
            "copy-invite" => {
                let invites = self.rows(&format!("{space_path}/invites")).await?;
                return Self::copy_link(ctx, find(&invites, &key).unwrap_or(&Value::Null), &name).await;
            }
            _ => return Err(Fault::unknown()),
        };
        Ok(done.unwrap_or(After::Stay))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Notaday { token: text(&payload["preferences"], "apiToken").trim().to_owned(), command: command.to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_open_tasks_and_routines_are_listed() {
        assert!(open(&json!({"type": "task"})) && open(&json!({"type": "routine", "timeClass": "due"})));
        for entry in [json!({"type": "journal"}), json!({"type": "task", "completed": true}), json!({"type": "routine", "timeClass": "completed"})] {
            assert!(!open(&entry), "{entry}");
        }
    }

    #[test]
    fn numbers_and_durations() {
        assert_eq!((positive(""), positive("15"), positive("0")), (Some(Value::Null), Some(json!(15)), None));
        assert!(["-1", "1.5", "пять", "99999999999"].iter().all(|raw| positive(raw).is_none()));
        assert_eq!([5, 60, 95].map(duration), ["5 min", "1 h", "1 h 35 min"]);
    }

    #[test]
    fn choices_belong_to_the_space() {
        let rows = json!([{"id": "1", "name": "Дом"}, {"id": "2", "name": "Old", "archived": true}, {"id": "3", "name": "Team", "workspaceId": "s"}]);
        let ids = |space: &str, chosen: &[String]| choices(&rows, space, chosen).into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(PERSONAL, &[]), ["1"]);
        assert_eq!(ids(PERSONAL, &["2".into(), "3".into()]), ["1", "2"]);
        assert_eq!(ids("s", &[]), ["3"]);
    }

    #[test]
    fn colors_are_checked() {
        let form = |color: &str| json!({"formValues": {"name": "X", "color": color}});
        assert_eq!(Notaday::named(&mut json!({}), &form(""), "#8a8a8a").unwrap()["color"], "#8a8a8a");
        assert_eq!(Notaday::named(&mut json!({}), &form("#AABBCC"), "#8a8a8a").unwrap()["color"], "#AABBCC");
        assert!(Notaday::named(&mut json!({}), &form("red"), "#8a8a8a").is_err());
    }
}
