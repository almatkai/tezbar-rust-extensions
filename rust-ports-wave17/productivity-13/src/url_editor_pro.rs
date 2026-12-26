//! URL Editor Pro: takes an address apart, changes its parts, makes variants of it and shows it as a
//! QR code. Nothing leaves this computer.
use crate::{
    kit::{self, Panel, Step, View},
    qr,
};
use address::{Edits, Parts};
use serde_json::{json, Value};
use std::path::Path;
use templates::Group;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod address;
mod templates;

const HISTORY: &str = "history";
const TEMPLATES: &str = "templates";
const MOST_HISTORY: usize = 1000;
/// Longer addresses are not looked at.
const MOST_URL: usize = 20_000;
/// A row that says the list was changed, so that an emptied list does not get the first groups back.
const MARK: &str = "~";

fn is_address(text: &str) -> bool {
    text.len() <= MOST_URL && address::valid(text)
}

// ---- The stores ----

fn is_entry(row: &Value, href: &str, alias: &str) -> bool {
    ui::text(row, "href") == href && ui::text(row, "alias") == alias
}

async fn pin(ctx: &ExtensionContext, href: String, alias: String) -> Result<(), String> {
    kit::change_list(ctx, HISTORY, move |rows| {
        rows.retain(|row| !is_entry(row, &href, &alias));
        rows.insert(0, json!({"href": href, "alias": alias}));
        rows.truncate(MOST_HISTORY);
        Ok(())
    })
    .await
}

fn groups_of(rows: &[Value]) -> Vec<Group> {
    if rows.is_empty() {
        return templates::defaults();
    }
    rows.iter().filter(|row| row["id"] != MARK).filter_map(|row| serde_json::from_value(row.clone()).ok()).collect()
}

async fn groups(ctx: &ExtensionContext) -> Result<Vec<Group>, String> {
    Ok(groups_of(&kit::read_list(ctx, TEMPLATES).await?))
}

async fn change_groups(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Group>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    kit::change_list(ctx, TEMPLATES, move |rows| {
        let mut groups = groups_of(rows);
        change(&mut groups)?;
        *rows = groups.iter().map(|group| json!(group)).chain([json!({"id": MARK})]).collect();
        Ok(())
    })
    .await
}

// ---- The first screen ----

const GUIDE: &str = "\n\n| Action | Shortcut |\n| --- | --- |\n| Parse and edit | `Enter` |\n| Generate variants | `Cmd/Ctrl Shift V` |\n| Manage templates | `Ctrl Shift T` |\n";

fn welcome(url: Option<&str>, from_clipboard: bool) -> String {
    match url {
        Some(url) => {
            let title = if from_clipboard { "URL Found in the Clipboard" } else { "Ready to Parse" };
            format!("## {title}\n\n{}\n\nPress Enter to parse and edit it.{GUIDE}", kit::code_block(url))
        }
        None => format!("## URL Editor Pro\n\nPaste or type an address. Any scheme works, such as `https:`, `mailto:` or `myapp:`.{GUIDE}\nEntries of the history are found by their address or alias."),
    }
}

fn manage(view: &mut View) -> String {
    let id = view.act("Manage Templates", "push", json!({"screen": "groups", "q": ""}));
    view.keyed(id, &["ctrl", "shift"], "t")
}

fn variants_action(view: &mut View, url: &str) -> String {
    let id = view.act("Generate Variants", "push", json!({"screen": "variants", "url": url, "q": ""}));
    view.keyed(id, &["cmd", "shift"], "v")
}

fn entry(view: &mut View, row: &Value) -> Value {
    let (href, alias) = (ui::text(row, "href"), ui::text(row, "alias"));
    let known = json!({"href": href, "alias": alias});
    let mut actions = vec![view.act("Edit This URL", "edit", known.clone()), view.act("Copy URL", "copy", href), variants_action(view, href)];
    let delete = view.danger("Delete from History", "delete", known);
    actions.push(view.keyed(delete, &["ctrl"], "x"));
    actions.push(manage(view));
    let title = if alias.is_empty() { kit::line(href) } else { format!("[{}]", kit::line(alias)) };
    let subtitle = if alias.is_empty() { String::new() } else { kit::line(href) };
    let mut item = kit::row(&format!("{href}#$#{alias}"), &title, &subtitle, "🕘", &[], &actions);
    let overview = address::split(href).map(|parts| parts.overview(href, alias)).unwrap_or_else(|| json!({"href": href}));
    let overview = serde_json::to_string_pretty(&overview).unwrap_or_default();
    kit::aside(&mut item, &format!("{}\n\n{}", code_text(href), kit::code_block(&overview)), vec![]);
    item
}

/// The QR code with the address below it.
fn code_text(url: &str) -> String {
    let picture = match qr::markdown(url) {
        Ok(picture) => picture,
        Err(reason) => ui::escape_markdown(&reason),
    };
    format!("{picture}\n\nFull URL ({} characters):\n\n{}", url.encode_utf16().count(), kit::code_block(url))
}

async fn home(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (mut view, screen) = (View::default(), kit::top(state));
    let history = kit::read_list(ctx, HISTORY).await?;
    let (typed, clipboard) = (ui::text(&screen, "q").trim(), ui::text(&screen, "clipboard"));
    let given = if typed.is_empty() { clipboard } else { typed };
    let url = is_address(given).then_some(given);
    let mut actions = vec![];
    if let Some(url) = url {
        let title = if typed.is_empty() { "Paste and Parse" } else { "Parse and Edit" };
        actions.push(view.act(title, "edit", json!({"href": url, "alias": ""})));
        actions.push(variants_action(&mut view, url));
    }
    if !history.is_empty() {
        let clear = view.danger("Clear History", "clear", Value::Null);
        actions.push(view.keyed(clear, &["ctrl", "shift"], "x"));
    }
    actions.push(manage(&mut view));
    let title = if given.is_empty() { "Type or Copy a URL".into() } else { kit::line(given) };
    let mut first = kit::row("input-form", &title, "", "✏️", &[], &actions);
    kit::aside(&mut first, &welcome(url, typed.is_empty()), vec![]);
    let mut rows = vec![first];
    let query = typed.to_lowercase();
    let fits = |row: &&Value| ["href", "alias"].iter().any(|name| ui::text(row, name).to_lowercase().contains(&query));
    rows.extend(history.iter().filter(fits).take(kit::MAX_ROWS).map(|row| entry(&mut view, row)));
    let props = json!({"searchBarPlaceholder": "Paste or type your URL", "isShowingDetail": true});
    Ok(kit::finish(state, view, "URL Editor Pro", ui::node("List", props, rows)))
}

// ---- The form of an address ----
//
// The screen has the address as it was, the edited values by the keys of their fields, and the
// parameters that were added.

fn edit_screen(url: &str, alias: &str) -> Value {
    json!({"screen": "edit", "n": kit::now(), "url": url, "alias": alias, "edits": {}, "added": [], "adding": false})
}

struct Editing {
    parts: Parts,
    edits: Edits,
    added: Vec<(String, String)>,
    href: String,
}

fn editing(screen: &Value) -> Option<Editing> {
    let parts = address::split(ui::text(screen, "url"))?;
    let edits: Edits = serde_json::from_value(screen["edits"].clone()).unwrap_or_default();
    let added: Vec<(String, String)> = serde_json::from_value(screen["added"].clone()).unwrap_or_default();
    let href = if edits.is_empty() && added.is_empty() { ui::text(screen, "url").trim().to_owned() } else { parts.build(&edits, &added) };
    Some(Editing { parts, edits, added, href })
}

/// Puts one value of the form into the screen.
fn put(screen: &mut Value, key: &str, value: &str) {
    let value = json!(ui::bounded(value, MOST_URL));
    if let Some(at) = key.strip_prefix("added").and_then(|at| at.parse::<usize>().ok()) {
        if let Some(pair) = screen["added"].get_mut(at).and_then(|pair| pair.get_mut(1)) {
            *pair = value;
        }
    } else if key == "alias" {
        screen["alias"] = value;
    } else if let Some(edits) = screen["edits"].as_object_mut() {
        edits.insert(key.into(), value);
    }
}

/// What the form sends along is newer than what its fields have reported.
fn take_over(payload: &Value, state: &mut Value) {
    let mut screen = kit::top(state);
    let Some(now) = editing(&screen) else { return };
    let ending = format!("-{}", screen["n"]);
    let mut keys: Vec<String> = now.parts.fields().into_iter().map(|field| field.key).collect();
    keys.push("alias".into());
    keys.extend((0..now.added.len()).map(|at| format!("added{at}")));
    for key in keys {
        if let Some(value) = payload["formValues"][format!("{key}{ending}")].as_str() {
            put(&mut screen, &key, value);
        }
    }
    kit::change_top(state, &screen);
}

/// Adds a parameter, or gives the one that has this name the new value, as the original does.
fn add_parameter(payload: &Value, state: &mut Value) -> Result<(), String> {
    let mut screen = kit::top(state);
    if screen["adding"] != true {
        kit::change_top(state, &json!({"adding": true}));
        return Ok(());
    }
    let n = &screen["n"];
    let (name, value) = (kit::entered(payload, &format!("newName-{n}")), ui::text(&payload["formValues"], &format!("newValue-{n}")).to_owned());
    if name.is_empty() {
        return Err("Enter a name for the parameter".into());
    }
    let now = editing(&screen).ok_or("This is no valid address")?;
    if let Some(at) = now.added.iter().position(|(known, _)| *known == name) {
        put(&mut screen, &format!("added{at}"), &value);
    } else if let Some(key) = now.parts.find(&name) {
        put(&mut screen, &key, &value);
    } else if let Some(added) = screen["added"].as_array_mut() {
        added.push(json!([name, value]));
    }
    screen["adding"] = json!(false);
    // New ids, so that the fields show the new values.
    screen["n"] = json!(kit::now());
    kit::change_top(state, &screen);
    Ok(())
}

fn edit_view(state: &mut Value) -> Value {
    let (mut view, screen) = (View::default(), kit::top(state));
    let Some(now) = editing(&screen) else {
        return kit::message(state, view, "Invalid URL", "This text is no address. Go back and check it.", &[]);
    };
    let id = |key: &str| format!("{key}-{}", screen["n"]);
    let copy = view.send("Copy to Clipboard", "copy-url", Value::Null);
    let code = view.send("Show QR Code", "show-code", Value::Null);
    let add = view.send(if screen["adding"] == true { "Add This Parameter" } else { "Add Query Parameter" }, "add", Value::Null);
    let save = view.send("Save to History", "save", Value::Null);
    let actions = [copy, code, view.keyed(add, &["shift", "cmd"], "a"), view.keyed(save, &["shift", "cmd"], "p")];
    let warning = if is_address(&now.href) { "" } else { "\nThis is no valid address yet." };
    let mut fields = vec![kit::remark("Full URL", &format!("{}{warning}", now.href)), ui::node("Form.Separator", json!({}), vec![])];
    let mut field = |key: &str, title: &str, value: &str, hint: &str| {
        let mut field = kit::field("TextField", &id(key), title, value, hint);
        field["props"]["actionId"] = json!(view.hook("typed", key));
        fields.push(field);
    };
    field("alias", "Alias in History (Optional)", ui::text(&screen, "alias"), "A name to find this address by");
    for part in now.parts.fields() {
        field(&part.key, &kit::line(&part.title), now.edits.get(&part.key).unwrap_or(&part.value), "");
    }
    for (at, (name, value)) in now.added.iter().enumerate() {
        field(&format!("added{at}"), &kit::line(&format!("Query: {name}")), value, "");
    }
    if screen["adding"] == true {
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.push(kit::field("TextField", &id("newName"), "New Parameter", "", "Name"));
        fields.push(kit::field("TextField", &id("newValue"), "New Value", "", "Value"));
    }
    kit::finish(state, view, "Edit URL", kit::form(&actions, fields))
}

// ---- The QR code ----

fn code_view(state: &mut Value) -> Value {
    let (mut view, screen) = (View::default(), kit::top(state));
    let url = ui::text(&screen, "url");
    let actions = [view.act("Copy URL", "copy", url), view.act("Save QR Code to Downloads", "save-code", Value::Null)];
    kit::finish(state, view, "QR Code", kit::detail(&code_text(url), vec![], &actions))
}

/// "qr_https_example.com_2026_12_31"
fn file_name(url: &str) -> String {
    let parts = address::split(url).unwrap_or_default();
    let safe = |text: &str| -> String { text.chars().filter(|c| c.is_alphanumeric() || ".-".contains(*c)).take(80).collect() };
    format!("qr_{}_{}_{}", safe(&parts.scheme), safe(&parts.host), chrono::Local::now().format("%Y_%m_%d"))
}

fn write_new(folder: &Path, name: &str, bytes: &[u8]) -> Result<std::path::PathBuf, String> {
    use std::io::{ErrorKind, Write};
    for number in 1..1000 {
        let path = folder.join(if number == 1 { format!("{name}.png") } else { format!("{name}_{number}.png") });
        match std::fs::File::create_new(&path) {
            Ok(mut file) => return file.write_all(bytes).map(|()| path).map_err(|_| "The file could not be written".into()),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err("The file could not be written to your Downloads folder".into()),
        }
    }
    Err("There are too many QR codes of today in your Downloads folder".into())
}

async fn save_code(ctx: &ExtensionContext, url: &str) -> CoreResult {
    let (bytes, name) = (qr::png(url)?, file_name(url));
    let folder = kit::downloads().ok_or("Your Downloads folder was not found")?;
    let path = kit::blocking(move || write_new(&folder, &name, &bytes)).await?;
    ui::checked(sdk::open(ctx, &path.to_string_lossy()).await?, "The file was saved, but it could not be opened")?;
    Ok(ui::toast("Saved to Downloads", &path.file_name().unwrap_or_default().to_string_lossy(), true))
}

// ---- Variants and templates ----

async fn variants_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (mut view, screen) = (View::default(), kit::top(state));
    let (url, query) = (ui::text(&screen, "url"), ui::text(&screen, "q"));
    let groups = groups(ctx).await?;
    let Some(parts) = address::split(url) else {
        return Ok(kit::notice(state, view, "Invalid URL", "Variants need a valid address.", &[]));
    };
    if !groups.iter().any(|group| group.enabled) {
        let actions = [manage(&mut view)];
        return Ok(kit::notice(state, view, "No Variants Generated", "Every template group is disabled. Enable at least one.", &actions));
    }
    let mut rows = vec![];
    for (at, variant) in templates::variants(&groups, &parts, url).iter().enumerate().filter(|(_, variant)| kit::matches(query, &[&variant.url, &variant.origin])) {
        let original = view.act("Copy Original URL", "copy", url);
        let actions = [
            view.act("Copy URL", "copy", variant.url.as_str()),
            view.act("Edit This URL", "edit", json!({"href": variant.url, "alias": ""})),
            view.keyed(original, &["cmd", "shift"], "c"),
        ];
        rows.push(kit::row(&format!("variant-{at}"), &kit::line(&variant.url), &kit::line(&variant.origin), "🔗", &[], &actions));
    }
    if rows.is_empty() {
        return Ok(kit::notice(state, view, "No Variants Found", "Try another word.", &[]));
    }
    Ok(kit::finish(state, view, "URL Variants", ui::node("List", json!({"searchBarPlaceholder": "Search generated URLs"}), rows)))
}

fn group_screen(group: &Group) -> Value {
    json!({"screen": "group", "n": kit::now(), "group": group})
}

async fn groups_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (mut view, query) = (View::default(), kit::query(state));
    let groups = groups(ctx).await?;
    let new = view.act("Create New Template Group", "new-group", Value::Null);
    let new = view.keyed(new, &["cmd"], "n");
    let mut rows = vec![];
    for group in &groups {
        if !kit::matches(&query, &[&group.name, &group.description, &group.templates.join(" ")]) {
            continue;
        }
        let id = group.id.as_str();
        let toggle = view.act(if group.enabled { "Disable" } else { "Enable" }, "toggle-group", id);
        let copy = view.act("Duplicate", "copy-group", id);
        let delete = view.danger("Delete Template Group", "delete-group", id);
        let actions = [
            view.act("Edit Template Group", "edit-group", id),
            view.keyed(toggle, &["cmd", "shift"], "e"),
            view.keyed(copy, &["cmd"], "d"),
            new.clone(),
            view.keyed(delete, &["ctrl"], "x"),
        ];
        let notes = [kit::count(group.templates.len(), "template"), (if group.enabled { "Enabled" } else { "Disabled" }).to_owned()];
        let mut row = kit::row(id, &kit::line(&group.name), &kit::line(&group.description), if group.enabled { "🔗" } else { "🚫" }, &[&notes[0], &notes[1]], &actions);
        kit::aside(&mut row, &kit::code_block(&group.templates.join("\n")), vec![]);
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(kit::notice(state, view, "No Template Groups Found", "Try another word, or create a new group.", &[new]));
    }
    Ok(kit::finish(state, view, "Templates", ui::node("List", json!({"searchBarPlaceholder": "Search template groups", "isShowingDetail": true}), rows)))
}

const VARIABLES: &str = "Variables: {{url}}, {{protocol}}, {{host}}, {{port}}, {{path}}, {{query}}, {{hash}}\n{{path:2}} is the first two levels of the path, {{path:-2}} leaves out the last one, and {{path:*}} makes one address for every level.";

fn group_view(state: &mut Value) -> Value {
    let (mut view, screen) = (View::default(), kit::top(state));
    let group: Group = serde_json::from_value(screen["group"].clone()).unwrap_or_default();
    let id = |name: &str| format!("{name}-{}", screen["n"]);
    let new = group.id.is_empty();
    let save = view.send(if new { "Create Template Group" } else { "Save Changes" }, "save-group", Value::Null);
    let add = view.send("Add Template", "add-template", Value::Null);
    let mut actions = vec![save, view.keyed(add, &["cmd"], "n")];
    if group.templates.len() > 1 {
        actions.extend((0..group.templates.len()).map(|at| view.send(&format!("Remove Template {}", at + 1), "remove-template", at)));
    }
    let mut fields = vec![
        kit::field("TextField", &id("name"), "Name", &group.name, "Shorten URL"),
        kit::field("TextArea", &id("description"), "Description", &group.description, "What this group is for"),
        kit::checkbox(&id("enabled"), "", "Enabled", group.enabled),
        kit::remark("Templates", VARIABLES),
    ];
    for (at, template) in group.templates.iter().enumerate() {
        fields.push(kit::field("TextArea", &id(&format!("template{at}")), &format!("Template {}", at + 1), template, "{{protocol}}://{{host}}{{path:*}}"));
    }
    kit::finish(state, view, if new { "Create Template Group" } else { "Edit Template Group" }, kit::form(&actions, fields))
}

/// The group as it is typed in the form.
fn typed_group(payload: &Value, state: &Value) -> Group {
    let screen = kit::top(state);
    let old: Group = serde_json::from_value(screen["group"].clone()).unwrap_or_default();
    let value = |name: &str| kit::entered(payload, &format!("{name}-{}", screen["n"]));
    let enabled = &payload["formValues"][format!("enabled-{}", screen["n"])];
    Group {
        name: ui::clean_line(&value("name"), 200),
        description: ui::clean_line(&value("description"), 1000),
        templates: (0..old.templates.len()).map(|at| ui::clean_line(&value(&format!("template{at}")), 4000)).collect(),
        enabled: enabled == &json!(true) || enabled == "true",
        id: old.id,
    }
}

async fn save_group(ctx: &ExtensionContext, group: Group) -> Result<&'static str, String> {
    if group.name.is_empty() {
        return Err("The group needs a name".into());
    }
    for (at, template) in group.templates.iter().enumerate() {
        if let Some(complaint) = templates::complaint(template) {
            return Err(format!("Template {} {complaint}", at + 1));
        }
    }
    let new = group.id.is_empty();
    let group = Group { id: if new { kit::new_id()? } else { group.id }, ..group };
    change_groups(ctx, move |groups| {
        if groups.iter().any(|known| known.name == group.name && known.id != group.id) {
            return Err("A template group with this name already exists".into());
        }
        match groups.iter_mut().find(|known| known.id == group.id) {
            Some(known) => *known = group,
            None => groups.push(group),
        }
        Ok(())
    })
    .await?;
    Ok(if new { "Template group created" } else { "Template group updated" })
}

/// Actions of the list of groups and of the form of a group. The text is a notice for the user.
async fn group_action(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> Result<Option<String>, String> {
    let id = data.as_str().unwrap_or_default().to_owned();
    let find = |groups: &[Group]| groups.iter().find(|group| group.id == id).cloned().ok_or_else(|| "This group no longer exists".to_owned());
    match verb {
        "new-group" => kit::push(state, group_screen(&Group { templates: vec![String::new()], enabled: true, ..Group::default() })),
        "edit-group" => {
            let group = find(&groups(ctx).await?)?;
            kit::push(state, group_screen(&group));
        }
        "toggle-group" => {
            change_groups(ctx, move |groups| {
                groups.iter_mut().filter(|group| group.id == id).for_each(|group| group.enabled = !group.enabled);
                Ok(())
            })
            .await?;
        }
        "copy-group" => {
            let group = find(&groups(ctx).await?)?;
            let copy = Group { id: kit::new_id()?, name: format!("{} (Copy)", group.name), ..group };
            change_groups(ctx, move |groups| {
                groups.push(copy);
                Ok(())
            })
            .await?;
        }
        "delete-group" => {
            let group = find(&groups(ctx).await?)?;
            if kit::confirm(ctx, &format!("Delete “{}”?", kit::line(&group.name)), "This template group is removed. This cannot be undone.", "Delete").await? {
                change_groups(ctx, move |groups| {
                    groups.retain(|group| group.id != id);
                    Ok(())
                })
                .await?;
                return Ok(Some("Template group deleted".into()));
            }
        }
        "add-template" | "remove-template" => {
            let mut group = typed_group(payload, state);
            match data.as_u64().and_then(|at| usize::try_from(at).ok()).filter(|at| *at < group.templates.len()) {
                Some(at) => drop(group.templates.remove(at)),
                None if group.templates.len() >= 50 => return Err("A group can have 50 templates".into()),
                None => group.templates.push(String::new()),
            }
            kit::change_top(state, &group_screen(&group));
        }
        "save-group" => {
            let said = save_group(ctx, typed_group(payload, state)).await?;
            kit::pop(state);
            return Ok(Some(said.into()));
        }
        _ => {}
    }
    Ok(None)
}

// ---- Everything together ----

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    if let Some(page) = kit::damaged(ctx, state, &[HISTORY, TEMPLATES]).await {
        return Ok(page);
    }
    match ui::text(&kit::top(state), "screen") {
        "edit" => Ok(edit_view(state)),
        "code" => Ok(code_view(state)),
        "variants" => variants_view(ctx, state).await,
        "groups" => groups_view(ctx, state).await,
        "group" => Ok(group_view(state)),
        _ => home(ctx, state).await,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut root = json!({"screen": "home", "q": ""});
    if op == "extension:run-command" {
        let text = kit::clipboard(ctx).await.unwrap_or_default();
        root["clipboard"] = json!(if is_address(&text) { text.trim() } else { "" });
    }
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    if matches!(verb.as_str(), "copy-url" | "show-code" | "add" | "save") {
        take_over(payload, state);
    }
    let mut notice = None;
    match verb.as_str() {
        "typed" => {
            let mut screen = kit::top(state);
            put(&mut screen, data.as_str().unwrap_or_default(), &kit::chosen(payload).unwrap_or_default());
            kit::change_top(state, &screen);
        }
        "edit" => kit::push(state, edit_screen(ui::text(&data, "href"), ui::text(&data, "alias"))),
        "add" => add_parameter(payload, state)?,
        "copy-url" | "show-code" | "save" => {
            let screen = kit::top(state);
            let href = editing(&screen).ok_or("This is no valid address")?.href;
            match verb.as_str() {
                "copy-url" => return ui::copy_text(ctx, &href, "URL copied").await,
                "show-code" => kit::push(state, json!({"screen": "code", "url": href})),
                _ => {
                    pin(ctx, href, ui::text(&screen, "alias").trim().to_owned()).await?;
                    notice = Some("Saved to history".to_owned());
                }
            }
        }
        "save-code" => return save_code(ctx, ui::text(&kit::top(state), "url")).await,
        "delete" => {
            kit::change_list(ctx, HISTORY, move |rows| {
                rows.retain(|row| !is_entry(row, ui::text(&data, "href"), ui::text(&data, "alias")));
                Ok(())
            })
            .await?;
        }
        "clear" => {
            if !kit::confirm(ctx, "Clear the history?", "All saved addresses are removed. This cannot be undone.", "Clear").await? {
                return Ok(sdk::unchanged());
            }
            kit::change_list(ctx, HISTORY, |rows| {
                rows.clear();
                Ok(())
            })
            .await?;
        }
        _ => notice = group_action(ctx, &verb, &data, payload, state).await?,
    }
    let reply = show(ctx, state).await?;
    Ok(match notice {
        Some(notice) => kit::say(reply, &notice),
        None => reply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_values_reach_the_address() {
        let mut state = json!({"nav": [edit_screen("https://a.b/x?q=1&q=2", "")]});
        let mut screen = kit::top(&state);
        put(&mut screen, "q1", "й");
        put(&mut screen, "alias", "Имя");
        kit::change_top(&mut state, &screen);
        assert_eq!(editing(&kit::top(&state)).unwrap().href, "https://a.b/x?q=1&q=%D0%B9");
        add_parameter(&json!({}), &mut state).unwrap();
        assert!(add_parameter(&json!({}), &mut state).is_err());
        let n = kit::top(&state)["n"].clone();
        let sent = json!({"formValues": {format!("newName-{n}"): " z ", format!("newValue-{n}"): "1 2"}});
        add_parameter(&sent, &mut state).unwrap();
        let screen = kit::top(&state);
        assert_eq!((editing(&screen).unwrap().href.as_str(), &screen["adding"]), ("https://a.b/x?q=1&q=%D0%B9&z=1%202", &json!(false)));
    }

    #[test]
    fn files_get_safe_and_new_names() {
        assert!(file_name("https://пример.рф:80/../x").starts_with("qr_https_пример.рф_2"));
        assert!(file_name("my+app:open").starts_with("qr_myapp__2"));
        let folder = tempfile::tempdir().unwrap();
        let first = write_new(folder.path(), "qr", b"1").unwrap();
        let second = write_new(folder.path(), "qr", b"2").unwrap();
        assert_eq!((std::fs::read(&first).unwrap(), second.file_name().unwrap().to_str()), (b"1".to_vec(), Some("qr_2.png")));
    }

    #[test]
    fn an_emptied_list_of_groups_stays_empty() {
        assert_eq!(groups_of(&[]).len(), 3);
        assert!(groups_of(&[json!({"id": MARK})]).is_empty());
    }
}
