//! The views of v0.
use super::words;
use crate::kit::{self, text, Page, Row, View};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

const MODELS: [&str; 4] = ["v0-pro", "v0-mini", "v0-max", "v0-max-fast"];
const PRIVACY: [(&str, &str, &str); 5] =
    [("private", "Private", "orange"), ("public", "Public", "blue"), ("team", "Team", "green"), ("team-edit", "Team (Editable)", "secondary"), ("unlisted", "Unlisted", "yellow")];
const SOURCES: [(&str, &str); 4] = [("files", "Files"), ("repo", "GitHub Repository"), ("registry", "Registry"), ("zip", "Zip File")];

pub fn name(chat: &Value) -> &str {
    Some(text(chat, "name")).filter(|name| !name.is_empty()).unwrap_or("Untitled Chat")
}

fn site(chat: &str) -> String {
    format!("https://v0.dev/chat/{}", super::part(chat))
}

fn privacy(chat: &Value) -> Value {
    let known = PRIVACY.iter().find(|(value, _, _)| chat["privacy"] == *value);
    known.map_or(Value::Null, |(_, title, color)| kit::tag(*title, color))
}

fn project<'a>(screen: &'a Value, id: &str) -> Option<&'a str> {
    kit::array(&screen["projects"]).iter().find(|project| project["id"] == id).map(|project| text(project, "name"))
}

/// The options of a dropdown in a form, with one for nothing.
fn options(entries: &Value, none: &str) -> Value {
    let entries = kit::array(entries).iter().map(|entry| json!([entry["id"], entry["name"]]));
    std::iter::once(json!(["", none])).chain(entries).collect()
}

fn scopes(screen: &Value, view: &mut View) -> Value {
    let known = kit::array(&screen["scopes"]).iter().map(|scope| (text(scope, "id"), text(scope, "name")));
    view.dropdown("Scope", text(screen, "scope"), "scope", std::iter::once(("", "All Scopes")).chain(known))
}

fn chats(screen: &Value, view: &mut View) -> Page {
    let scope = &screen["scope"];
    let mut rows = vec![];
    for chat in kit::array(&screen["chats"]) {
        let id = text(chat, "id");
        let in_project = project(screen, text(chat, "projectId"));
        let mut actions = vec![
            view.action("View Messages", "push", json!({"kind": "chat", "id": id, "scope": scope})),
            view.action("Add Message", "push", json!({"kind": "add-message", "id": id, "name": name(chat), "scope": scope})),
        ];
        kit::key(view, "n");
        if !text(chat, "version").is_empty() {
            actions.push(view.action("Fork Chat", "fork", chat.clone()));
        }
        actions.push(view.action(if chat["favorite"] == true { "Unfavorite Chat" } else { "Favorite Chat" }, "favorite", chat.clone()));
        actions.push(view.action("Update Chat Privacy", "push", json!({"kind": "privacy", "chat": chat, "scope": scope})));
        actions.push(view.action("Assign Project", "push", json!({"kind": "assign", "chat": chat, "scope": scope})));
        if !text(chat, "projectId").is_empty() && screen["project"].is_null() {
            actions.push(view.action("Show All Project Chats", "push", json!({"kind": "chats", "project": chat["projectId"], "scope": scope})));
        }
        if let Some(demo) = chat["demo"].as_str() {
            actions.push(view.action("View Demo", "open", demo));
            kit::key(view, "i");
        }
        actions.push(view.action("View Chat in Browser", "open", site(id)));
        kit::key(view, "o");
        actions.push(view.action("View Metadata", "push", json!({"kind": "about", "chat": chat, "project": in_project})));
        kit::key(view, "m");
        actions.push(kit::copy(view, "Copy Chat ID", id, "Chat ID copied"));
        if in_project.is_some() {
            actions.push(kit::copy(view, "Copy Project ID", text(chat, "projectId"), "Project ID copied"));
        }
        actions.push(kit::danger(view, "Delete Chat", "delete", chat.clone()));
        actions.push(kit::refresh(view));
        let star = if chat["favorite"] == true { "★" } else { "" };
        let demo = if chat["demo"].is_string() { "Preview" } else { "" };
        let accessories = vec![kit::note(star), kit::note(demo), privacy(chat), kit::note(kit::moment(text(chat, "updatedAt"), kit::DAY))];
        rows.push(Row { id, title: name(chat), subtitle: in_project.unwrap_or_default(), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let actions = [view.action("New Chat", "push", json!({"kind": "new-chat", "scope": scope})), kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", "No Chats", "Start one with “New Chat”, or choose another scope.", &actions));
    }
    let inside = project(screen, text(screen, "project"));
    let mut props = json!({"searchBarPlaceholder": inside.map_or("Search your chats...".into(), |name| format!("Search chats in “{name}”..."))});
    if screen["project"].is_null() {
        props["searchBarAccessory"] = scopes(screen, view);
    }
    Page::new(inside.unwrap_or("v0 Chats"), kit::list(rows, props))
}

fn chat(screen: &Value, view: &mut View) -> Page {
    if screen["fresh"].is_u64() {
        let again = kit::refresh(view);
        let empty = ui::empty("List.EmptyView", "Finalizing Chat...", "v0 is still setting it up. This takes a moment.", &[again]);
        return Page { poll: Some(2000), ..Page::new("New Chat", kit::list(vec![empty], json!({}))) };
    }
    let (id, filter) = (text(screen, "id"), text(screen, "filter"));
    let add = json!({"kind": "add-message", "id": id, "name": name(screen), "scope": screen["scope"], "below": "chat"});
    let mut rows = vec![];
    for message in kit::array(&screen["messages"]).iter().filter(|message| filter.is_empty() || (message["user"] == true) == (filter == "user")) {
        let mut actions = vec![view.action("View Full Message", "message", message["id"].clone()), view.action("View Chat in Browser", "open", site(id))];
        kit::key(view, "o");
        if !kit::array(&screen["files"]).is_empty() {
            actions.push(view.action("View Latest Files", "files", Value::Null));
            kit::key(view, "f");
        }
        actions.push(view.action("Add Message", "push", add.clone()));
        kit::key(view, "n");
        if let Some(demo) = screen["demo"].as_str() {
            actions.push(view.action("View Demo", "open", demo));
            kit::key(view, "d");
        }
        actions.push(kit::refresh(view));
        let content = words::preview(text(message, "content"));
        let title = if content.is_empty() { kit::title_case(text(message, "type")) } else { content };
        let user = message["user"] == true;
        let icon = if user { kit::icon("person", "secondary") } else { kit::icon("message", "blue") };
        let accessories = vec![kit::note(if user { "You" } else { "v0" }), kit::note(kit::moment(text(message, "at"), kit::MINUTE))];
        rows.push(Row { id: text(message, "id"), title: &title, icon, accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let actions = [view.action("Add Message", "push", add), kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", "No Messages", "This chat has no such messages yet.", &actions));
    }
    let total = screen["total"].as_u64().unwrap_or_default();
    if total > kit::ROWS as u64 {
        let title = format!("Only the latest {} of {total} messages are shown", kit::ROWS);
        rows.push(Row { id: "cut", title: &title, actions: vec![view.action("View Chat in Browser", "open", site(id))], ..Row::default() }.build());
    }
    let choices = [("", "All Messages"), ("user", "Your Messages"), ("v0", "v0 Messages")];
    let filter = view.dropdown("Messages", filter, "filter", choices.into_iter());
    Page::new(name(screen), kit::list(rows, json!({"searchBarPlaceholder": "Search messages...", "searchBarAccessory": filter})))
}

fn message(screen: &Value, view: &mut View) -> Page {
    let message = &screen["message"];
    let from = if message["user"] == true { "You" } else { "v0" };
    let mut rows = vec![("Sent at", kit::moment(text(message, "at"), kit::MINUTE)), ("From", from.to_owned()), ("Type", text(message, "type").to_owned())];
    for label in ["Project", "Git Branch", "Git Commit", "Deployment ID"] {
        rows.push((label, text(&screen["about"], label).to_owned()));
    }
    let content = words::full(text(message, "content"));
    let actions = vec![kit::copy(view, "Copy Message", &content, "Message copied")];
    Page::new("Message", kit::detail(if content.is_empty() { "_This message has no text._" } else { &content }, &rows, actions))
}

fn files(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for (index, file) in kit::array(&screen["files"]).iter().enumerate() {
        let content = text(file, "content");
        let mut actions = vec![];
        let mut shown = words::code(content);
        if file["cut"] == true {
            shown.push_str("\n\nThis file is longer. Open the chat in the browser to see all of it.");
        } else {
            actions.push(kit::copy(view, "Copy File", content, "File copied"));
        }
        let mut row = Row { id: &format!("file-{index}"), title: text(file, "name"), actions, ..Row::default() }.build();
        kit::aside(&mut row, &shown, &[]);
        rows.push(row);
    }
    Page::new("Files", kit::list(rows, json!({"isShowingDetail": true, "searchBarPlaceholder": "Search files..."})))
}

fn about(screen: &Value, view: &mut View) -> Page {
    let chat = &screen["chat"];
    let updated = kit::moment(text(chat, "updatedAt"), kit::MINUTE);
    let mut entries = vec![("Title", name(chat)), ("Last Updated", if updated.is_empty() { "Unknown" } else { &updated }), ("Privacy", "")];
    if !text(chat, "projectId").is_empty() {
        entries.push(("Project", screen["project"].as_str().unwrap_or("Unknown Project")));
    }
    if chat["status"].is_string() {
        entries.push(("Status", text(chat, "status")));
    }
    let rows = entries.into_iter().map(|(title, value)| {
        let accessories = if title == "Privacy" { vec![privacy(chat)] } else { vec![] };
        let actions = if value.is_empty() { vec![] } else { vec![kit::copy(view, "Copy", value, "Copied")] };
        Row { id: title, title, subtitle: value, accessories, actions, ..Row::default() }.build()
    });
    let rows = rows.collect();
    Page::new("Chat Metadata", kit::list(rows, json!({"searchBarPlaceholder": "Search metadata..."})))
}

fn projects(screen: &Value, view: &mut View) -> Page {
    let new = json!({"kind": "new-project", "scope": screen["scope"], "below": "projects"});
    let mut rows = vec![];
    for project in kit::array(&screen["projects"]) {
        let id = text(project, "id");
        let mut actions = vec![view.action("View Chats", "push", json!({"kind": "chats", "project": id, "scope": screen["scope"]}))];
        actions.push(view.action("View in Browser", "open", format!("https://v0.dev/chat/projects/{}", super::part(id))));
        kit::key(view, "o");
        actions.push(kit::copy(view, "Copy Project ID", id, "Project ID copied"));
        actions.push(view.action("Create New Project", "push", new.clone()));
        kit::key(view, "n");
        actions.push(kit::refresh(view));
        rows.push(Row { id, title: text(project, "name"), icon: kit::icon("folder", "secondary"), actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let actions = [view.action("Create New Project", "push", new), kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", "No Projects", "Create one, or choose another scope.", &actions));
    }
    let scopes = scopes(screen, view);
    Page::new("v0 Projects", kit::list(rows, json!({"searchBarPlaceholder": "Search projects...", "searchBarAccessory": scopes})))
}

fn billing(screen: &Value, view: &mut View) -> Page {
    let amount = |value: &Value| kit::number(value).map(|n| n.to_string()).unwrap_or_default();
    let day = |value: &Value| kit::epoch(value, kit::DAY);
    /// Title, value and what stands at the right.
    type Entry = (String, String, Vec<Value>);
    let mut parts: Vec<(&str, Vec<Entry>)> = vec![];
    let row = |title: &str, value: String| (title.to_owned(), value, vec![]);
    let plan = &screen["plan"];
    if plan.is_object() {
        parts.push((
            "Plan Information",
            vec![
                row("Current Plan", text(plan, "plan").into()),
                row("Plan Billing Cycle Start", day(&plan["billingCycle"]["start"])),
                row("Plan Billing Cycle End", day(&plan["billingCycle"]["end"])),
                row("Plan Balance Remaining", amount(&plan["balance"]["remaining"])),
                row("Plan Total Balance", amount(&plan["balance"]["total"])),
            ],
        ));
    }
    let data = &screen["billing"]["data"];
    if screen["billing"]["billingType"] == "legacy" {
        parts.push(("Legacy Billing Details", vec![row("Remaining", amount(&data["remaining"])), row("Reset Date", day(&data["reset"])), row("Limit", amount(&data["limit"]))]));
    } else if data.is_object() {
        parts.push((
            "Token Billing Details",
            vec![
                row("Plan", text(data, "plan").into()),
                row("Billing Mode", text(data, "billingMode").into()),
                row("Role", text(data, "role").into()),
                row("Billing Cycle Start", day(&data["billingCycle"]["start"])),
                row("Billing Cycle End", day(&data["billingCycle"]["end"])),
                row("Balance Remaining", amount(&data["balance"]["remaining"])),
                row("Total Balance", amount(&data["balance"]["total"])),
                row("On-Demand Balance", amount(&data["onDemand"]["balance"])),
            ],
        ));
        let blocks = kit::array(&data["onDemand"]["blocks"]).iter().take(kit::ROWS).enumerate().map(|(index, block)| {
            let dates = [("Effective", day(&block["effectiveDate"])), ("Expires", day(&block["expirationDate"]))];
            let notes = dates.into_iter().filter(|(_, day)| !day.is_empty()).map(|(word, day)| kit::note(format!("{word}: {day}")));
            (format!("Block {}", index + 1), format!("Current: {} / Original: {}", amount(&block["currentBalance"]), amount(&block["originalBalance"])), notes.collect())
        });
        parts.push(("On-Demand Blocks", blocks.collect()));
    }
    if let Some(missing) = screen["missing"].as_str() {
        parts.push(("Not Available", vec![row("Some details could not be loaded", missing.into())]));
    }
    let again = kit::refresh(view);
    let mut sections = vec![];
    for (section, rows) in parts {
        let rows: Vec<Value> = rows
            .into_iter()
            .filter(|(_, value, _)| !value.is_empty())
            .map(|(title, value, accessories)| {
                let actions = vec![kit::copy(view, "Copy Value", &value, "Value copied"), again.clone()];
                Row { id: &format!("{section}-{title}"), title: &title, subtitle: &value, accessories, actions, ..Row::default() }.build()
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::section(section, rows));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "No Billing Information", "v0 has none for this key.", &[again]));
    }
    Page::new("v0 Billing", kit::list(sections, json!({"searchBarPlaceholder": "Search billing..."})))
}

fn profiles(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for profile in kit::array(&screen["profiles"]) {
        let id = text(profile, "id");
        let active = screen["active"] == id;
        let mut actions = vec![
            view.action("Set as Active", "profile-active", profile.clone()),
            view.action("Set Default Scope", "push", json!({"kind": "profile-scope", "profile": profile})),
            view.action("Rename Profile", "push", json!({"kind": "profile-rename", "profile": profile})),
        ];
        kit::key(view, "e");
        actions.push(view.action("Add New Profile", "push", json!({"kind": "profile-add"})));
        kit::key(view, "n");
        if id != super::api::DEFAULT {
            actions.push(kit::danger(view, "Delete Profile", "profile-delete", profile.clone()));
        }
        let accessories = if active { vec![kit::tag("Active", "green")] } else { vec![] };
        rows.push(Row { id, title: text(profile, "name"), subtitle: text(profile, "defaultScopeName"), icon: kit::icon("key", if active { "green" } else { "secondary" }), accessories, actions, ..Row::default() }.build());
    }
    Page::new("Manage Profiles", kit::list(vec![ui::section("Profiles", rows)], json!({"searchBarPlaceholder": "Search profiles..."})))
}

fn message_fields(screen: &Value) -> Vec<Value> {
    let models: Vec<Value> = MODELS.iter().map(|model| json!([model, model])).collect();
    vec![
        kit::field("TextArea", "message", "Message", screen, json!(""), json!({"placeholder": "What should v0 build?", "required": true})),
        kit::field("FilePicker", "attachments", "Attachments", screen, json!([]), json!({"allowMultipleSelection": true, "canChooseFiles": true, "canChooseDirectories": false})),
        kit::field("Dropdown", "modelId", "Model", screen, json!(MODELS[0]), json!({"options": models})),
    ]
}

fn privacy_field(screen: &Value, id: &str, value: Value) -> Value {
    let options: Vec<Value> = PRIVACY.iter().map(|(value, title, _)| json!([value, title])).collect();
    kit::field("Dropdown", id, "Privacy", screen, value, json!({"options": options}))
}

fn project_field(screen: &Value) -> Value {
    kit::field("Dropdown", "projectId", "Assign to Project (Optional)", screen, json!(""), json!({"options": options(&screen["projects"], "None")}))
}

fn initialize(screen: &Value, view: &mut View) -> Page {
    let source = text(screen, "source");
    let mut actions = vec![view.submit("Initialize Chat", "initialize", Value::Null)];
    for (other, title) in SOURCES.iter().filter(|(other, _)| *other != source) {
        // A submit action, so that what was typed is not lost.
        actions.push(view.submit(&format!("Use {title} Instead"), "source", *other));
    }
    let kind = SOURCES.iter().find(|(known, _)| *known == source).map_or("", |(_, title)| title);
    let mut fields = vec![
        kit::describe("Source", &format!("{kind}. The actions offer the other sources.")),
        kit::field("TextField", "name", "Chat Name", screen, json!(""), json!({"placeholder": "A name for your chat"})),
    ];
    let place = |title: &str, hint: &str| kit::field("TextField", "url", title, screen, json!(""), json!({"placeholder": hint}));
    match source {
        "repo" => {
            fields.push(place("Repository URL", "https://github.com/owner/repo"));
            fields.push(kit::field("TextField", "branch", "Branch (Optional)", screen, json!(""), json!({"placeholder": "main"})));
        }
        "registry" => fields.push(place("Registry URL", "https://example.com/registry.json")),
        "zip" => fields.push(place("Zip File URL", "https://example.com/archive.zip")),
        _ => fields.push(kit::field("FilePicker", "files", "Files", screen, json!([]), json!({"allowMultipleSelection": true, "canChooseFiles": true, "canChooseDirectories": true}))),
    }
    fields.push(project_field(screen));
    fields.push(privacy_field(screen, "chatPrivacy", json!("private")));
    Page::new("Initialize Chat", kit::form(fields, actions))
}

fn new_project(screen: &Value, view: &mut View) -> Page {
    let submit = view.submit("Create Project", "create-project", Value::Null);
    let mut fields = vec![];
    if screen["chat"].is_object() {
        fields.push(kit::describe("Chat", &format!("The new project will be assigned to “{}”.", name(&screen["chat"]))));
    }
    if !screen["made"].is_null() {
        fields.push(kit::describe("Already Created", "The project exists now. Only the assignment is tried again."));
    }
    fields.push(kit::field("TextField", "name", "Project Name", screen, json!(""), json!({"placeholder": "My next project", "required": true})));
    fields.push(kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": "What the project is about"})));
    fields.push(kit::field("TextArea", "instructions", "Instructions", screen, json!(""), json!({"placeholder": "What v0 should keep in mind"})));
    fields.push(kit::field("TextArea", "environmentSecrets", "Environment Variables", screen, json!(""), json!({"placeholder": "KEY=VALUE, one per line"})));
    Page::new("Create Project", kit::form(fields, vec![submit]))
}

pub fn page(screen: &Value, view: &mut View) -> Page {
    match text(screen, "kind") {
        "chats" => chats(screen, view),
        "chat" => chat(screen, view),
        "message" => message(screen, view),
        "files" => files(screen, view),
        "about" => about(screen, view),
        "projects" => projects(screen, view),
        "billing" => billing(screen, view),
        "profiles" => profiles(screen, view),
        "initialize" => initialize(screen, view),
        "new-project" => new_project(screen, view),
        "new-chat" => {
            let submit = view.submit("Create Chat", "new-chat", Value::Null);
            let other = view.action("Initialize Chat from Files or URL", "push", json!({"kind": "initialize", "source": "files", "scope": screen["scope"]}));
            let mut fields = message_fields(screen);
            fields.push(kit::field("Dropdown", "scopeId", "Scope (Optional)", screen, screen["scope"].clone(), json!({"options": options(&screen["scopes"], "None")})));
            fields.push(project_field(screen));
            fields.push(kit::field("TextArea", "system", "System Instructions (Optional)", screen, json!(""), json!({"placeholder": "How v0 should answer"})));
            fields.push(privacy_field(screen, "chatPrivacy", json!("private")));
            Page::new("New Chat", kit::form(fields, vec![submit, other]))
        }
        "add-message" => {
            let submit = view.submit("Send Message", "add-message", Value::Null);
            let mut fields = message_fields(screen);
            fields.push(kit::describe("Chat", name(screen)));
            Page::new("Add Message", kit::form(fields, vec![submit]))
        }
        "privacy" => {
            let chat = &screen["chat"];
            let submit = view.submit("Update Privacy", "privacy", chat.clone());
            let fields = vec![kit::describe("Chat", name(chat)), privacy_field(screen, "privacy", chat["privacy"].clone())];
            Page::new("Update Chat Privacy", kit::form(fields, vec![submit]))
        }
        "assign" => {
            let submit = view.submit("Assign Selected Project", "assign", Value::Null);
            let new = view.action("Create New Project", "swap", json!({"kind": "new-project", "chat": screen["chat"], "scope": screen["scope"]}));
            let projects = kit::array(&screen["projects"]);
            let options: Vec<Value> = projects.iter().map(|project| json!([project["id"], project["name"]])).collect();
            let known = projects.iter().find(|project| project["id"] == screen["chat"]["projectId"]).or(projects.first());
            let selected = known.map_or(Value::Null, |project| project["id"].clone());
            let field = kit::field("Dropdown", "projectId", "Project", screen, selected, json!({"options": options}));
            Page::new("Assign Project", kit::form(vec![field, kit::describe("Chat", name(&screen["chat"]))], vec![submit, new]))
        }
        "profile-add" => {
            let submit = view.submit("Add Profile", "profile-add", Value::Null);
            let fields = vec![
                kit::field("TextField", "name", "Profile Name", screen, json!(""), json!({"placeholder": "My team"})),
                kit::field("PasswordField", "keySecret", "API Key", screen, json!(""), json!({"placeholder": "Your v0 API key"})),
            ];
            Page::new("Add Profile", kit::form(fields, vec![submit]))
        }
        "profile-rename" => {
            let submit = view.submit("Rename Profile", "profile-rename", screen["profile"].clone());
            let field = kit::field("TextField", "name", "New Profile Name", screen, screen["profile"]["name"].clone(), json!({"placeholder": "Enter a name"}));
            Page::new("Rename Profile", kit::form(vec![field], vec![submit]))
        }
        _ => {
            let profile = &screen["profile"];
            let submit = view.submit("Set Default Scope", "profile-scope", profile.clone());
            let selected = json!(text(profile, "defaultScope"));
            let field = kit::field("Dropdown", "scopeId", "Default Scope", screen, selected, json!({"options": options(&screen["scopes"], "No Default Scope")}));
            Page::new("Set Default Scope", kit::form(vec![kit::describe("Profile", text(profile, "name")), field], vec![submit]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_screen_survives_missing_data() {
        for kind in ["chats", "chat", "message", "files", "about", "projects", "billing", "profiles", "initialize", "new-project", "new-chat", "add-message", "privacy", "assign", "profile-add", "profile-rename", "profile-scope"] {
            for filler in [Value::Null, json!(5), json!([1, {}])] {
                let screen = json!({"kind": kind, "chats": filler, "messages": filler, "projects": filler, "scopes": filler, "billing": filler, "plan": filler, "profiles": filler, "chat": filler, "files": filler});
                let page = page(&screen, &mut View::default());
                assert!(!page.title.is_empty() && page.root["type"].is_string(), "{kind}");
            }
        }
    }
}
