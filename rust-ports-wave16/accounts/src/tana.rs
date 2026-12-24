//! Sends notes to a Tana workspace, and keeps the list of nodes and supertags to choose from.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://europe-west1-tagr-prod.cloudfunctions.net/addToNodeV2";
const STORE: &str = "choices";
const SERVICE: &str = "Tana";
const INBOX: &str = "INBOX";
/// Tana refuses a request with more text.
const LONGEST: usize = 5000;
const MOST: usize = 200;
const COLORS: [(&str, &str); 8] = [
    ("gray", "#7d798f"), ("red", "#c22a2a"), ("orange", "#ef8a17"), ("yellow", "#d6b11f"),
    ("green", "#2fa36b"), ("blue", "#2f6fdd"), ("purple", "#8740b5"), ("pink", "#dd4fae"),
];

/// What a saved entry is: a target node or a supertag.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Node,
    Tag,
}

impl Kind {
    fn of(command: &str) -> Self {
        if command == "manageSupertagsCommand" { Self::Tag } else { Self::Node }
    }

    fn list(self) -> &'static str {
        if self == Self::Tag { "tags" } else { "nodes" }
    }

    fn name(self) -> &'static str {
        if self == Self::Tag { "Supertag" } else { "Target Node" }
    }
}

/// A node id, given alone or in the link that Tana copies.
fn node_id(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let id = match url::Url::parse(raw) {
        Ok(url) if url.scheme() == "https" => {
            url.query_pairs().find(|(name, _)| name == "nodeid").map(|(_, id)| id.into_owned()).ok_or("This link has no node ID. Use Copy link in the menu of the node.")?
        }
        _ => raw.to_owned(),
    };
    let known = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    if (7..=16).contains(&id.len()) && id.bytes().all(known) { Ok(id) } else { Err("Enter the node ID, or paste the link to the node".into()) }
}

fn color(name: &str) -> &'static str {
    COLORS.iter().find(|(known, _)| *known == name).unwrap_or(&COLORS[0]).1
}

/// Adds or changes an entry. `old` is the id of the entry that is edited.
fn put(list: &mut Value, old: &str, entry: Value) -> Result<(), (&'static str, String)> {
    let mut entries = kit::array(list).to_vec();
    let clash = |field: &str| entries.iter().any(|known| text(known, "id") != old && text(known, field).to_lowercase() == text(&entry, field).to_lowercase());
    if clash("id") {
        return Err(("node", "This ID is saved already".into()));
    }
    // The form shows only names, so they have to differ.
    if clash("name") {
        return Err(("name", "This name is used already".into()));
    }
    match entries.iter().position(|known| text(known, "id") == old) {
        Some(place) => entries[place] = entry,
        None if entries.len() >= MOST => return Err(("name", format!("At most {MOST} entries can be saved"))),
        None => entries.push(entry),
    }
    *list = json!(entries);
    Ok(())
}

async fn save(ctx: &ExtensionContext, change: impl FnOnce(&mut Value) + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        change(store);
        Ok(())
    })
    .await
    .map(|_| ())
}

/// The app keeps what was typed as long as the field has the same id, so each note gets its own.
fn note_field(screen: &Value) -> String {
    format!("note{}", screen["sent"].as_u64().unwrap_or_default())
}

fn note(note: &str, form: &Value, store: &Value) -> Result<Value, (&'static str, String)> {
    if note.trim().is_empty() {
        return Err(("note", "Enter a note".into()));
    }
    // A name of a node is one line.
    let name = note.split_whitespace().collect::<Vec<_>>().join(" ");
    let target = text(form, "target");
    let target = if target.is_empty() { INBOX } else { target };
    if target != INBOX && !kit::array(&store["nodes"]).iter().any(|node| text(node, "id") == target) {
        return Err(("target", "This node is no longer saved. Choose another one.".into()));
    }
    let chosen = kit::array(&form["tags"]);
    let tags: Vec<Value> = kit::array(&store["tags"]).iter().filter(|tag| chosen.contains(&tag["name"])).map(|tag| json!({"id": tag["id"]})).collect();
    let mut node = json!({"name": name});
    if !tags.is_empty() {
        node["supertags"] = json!(tags);
    }
    let body = json!({"targetNodeId": target, "nodes": [node]});
    if body.to_string().chars().count() > LONGEST {
        return Err(("note", format!("Tana accepts at most {LONGEST} characters at once")));
    }
    Ok(body)
}

struct Tana<'a> {
    token: &'a str,
    command: &'a str,
}

impl Tana<'_> {
    async fn send(&self, body: Value) -> Result<(), Fault> {
        let reply = kit::write(Request::post(API, body).bearer(self.token)).await?;
        match reply.status {
            200..=299 => Ok(()),
            401 | 403 => Err(Fault::titled("Token Refused", "Tana did not accept the API token. Check it in the extension settings.")),
            400 | 404 => Err(Fault::titled("Tana Refused the Note", "The target node or a supertag may not exist in this workspace any more.")),
            _ => kit::judge(reply, SERVICE).map(|_| ()),
        }
    }

    async fn add(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        let form = &payload["formValues"];
        let field = note_field(screen);
        let body = note(text(form, &field), form, &store)
            .map_err(|(wrong, error)| kit::invalid(screen, payload, &[(if wrong == "note" { &field } else { wrong }, error)]))?;
        kit::typed(screen, payload);
        self.send(body).await?;
        let last = json!({"target": form["target"], "tags": form["tags"]});
        // The note is in Tana now. Not remembering the choice is no reason to send it again.
        let _ = save(ctx, move |store| store["last"] = last).await;
        screen["values"] = Value::Null;
        screen["sent"] = json!(screen["sent"].as_u64().unwrap_or_default() + 1);
        Ok(After::Changed("Note Added to Tana".into(), String::new()))
    }

    async fn keep(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let kind = Kind::of(text(screen, "command"));
        let (name, id) = (ui::clean_line(text(form, "name"), 100), node_id(text(form, "node")));
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        if let Err(error) = &id {
            errors.push(("node", error.clone()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let mut entry = json!({"id": id?, "name": name});
        if kind == Kind::Tag {
            entry["color"] = form["color"].clone();
        }
        let old = text(&screen["entry"], "id").to_owned();
        let edited = !old.is_empty();
        let result = kit::change(ctx, STORE, move |store| {
            if !store.is_object() {
                *store = json!({});
            }
            Ok(put(&mut store[kind.list()], &old, entry))
        })
        .await?;
        result.map_err(|(field, error)| kit::invalid(screen, payload, &[(field, error)]))?;
        Ok(After::Done(format!("{} {}", kind.name(), if edited { "Changed" } else { "Added" }), name))
    }
}

impl App for Tana<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.command == "quickAddCommand" { "add" } else { "list" }, "command": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "add" && self.token.is_empty() {
            let message = "Create an API token in Tana under Settings, API tokens, and paste it in the extension settings.";
            return Err(Fault::setup("Add Your Tana Token", message, Some(("Open Tana", "https://app.tana.inc"))));
        }
        screen["store"] = sdk::read_store(ctx, STORE).await?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "add" => add_form(screen, view),
            "edit" => edit_form(screen, view),
            _ => entries(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "add" => self.add(ctx, payload, screen).await,
            "keep" => self.keep(ctx, payload, screen).await,
            "delete" => {
                let kind = Kind::of(text(screen, "command"));
                let question = format!("{} is removed from this list. Nothing changes in Tana.", text(&data, "name"));
                if !kit::confirm(ctx, &format!("Remove this {}?", kind.name().to_lowercase()), &question, "Remove").await? {
                    return Ok(After::Stay);
                }
                let id = data["id"].clone();
                save(ctx, move |store| {
                    if let Some(list) = store[kind.list()].as_array_mut() {
                        list.retain(|entry| entry["id"] != id);
                    }
                })
                .await?;
                Ok(After::Changed(format!("{} Removed", kind.name()), text(&data, "name").into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn add_form(screen: &Value, view: &mut View) -> Page {
    let store = &screen["store"];
    let submit = view.submit("Create Note", "add", Value::Null);
    let edit = |command: &str| json!({"kind": "edit", "command": command, "entry": {}});
    let actions = vec![
        submit,
        view.action("Add Target Node", "push", edit("manageTargetNodesCommand")),
        view.action("Add Supertag", "push", edit("manageSupertagsCommand")),
    ];
    let mut targets = vec![json!([INBOX, "Inbox"])];
    targets.extend(kit::array(&store["nodes"]).iter().map(|node| json!([node["id"], node["name"]])));
    let last = &store["last"];
    let target = if targets.iter().any(|option| option[0] == last["target"]) { last["target"].clone() } else { json!(INBOX) };
    // The app shows the values of chosen tags, so the names are the values.
    let tags: Vec<Value> = kit::array(&store["tags"]).iter().map(|tag| json!([tag["name"], tag["name"]])).collect();
    let chosen: Vec<&Value> = kit::array(&last["tags"]).iter().filter(|name| tags.iter().any(|tag| tag[0] == **name)).collect();
    let mut fields = vec![
        kit::field("TextField", &note_field(screen), "Note", screen, json!(""), json!({"required": true, "placeholder": "Enter a note"})),
        kit::field("Dropdown", "target", "Target Node", screen, target, json!({"options": targets})),
    ];
    if tags.is_empty() {
        fields.push(kit::describe("Supertags", "None saved yet. Use Add Supertag to save one."));
    } else {
        fields.push(kit::field("TagPicker", "tags", "Supertags", screen, json!(chosen), json!({"options": tags})));
    }
    Page::new("Add to Tana", kit::form(fields, actions))
}

fn edit_form(screen: &Value, view: &mut View) -> Page {
    let (kind, entry) = (Kind::of(text(screen, "command")), &screen["entry"]);
    let edited = !text(entry, "id").is_empty();
    let submit = view.submit(if edited { "Save Changes" } else { "Add" }, "keep", Value::Null);
    let mut fields = vec![
        kit::field("TextField", "name", "Name", screen, json!(text(entry, "name")), json!({"required": true})),
        kit::field("TextField", "node", "Node ID or Link", screen, json!(text(entry, "id")), json!({"required": true, "info": "In Tana, open the menu of the node and choose Copy link"})),
    ];
    if kind == Kind::Tag {
        let options: Vec<Value> = COLORS.iter().map(|(name, _)| json!([name, kit::title_case(name)])).collect();
        let chosen = COLORS.iter().find(|(name, _)| *name == text(entry, "color")).unwrap_or(&COLORS[0]).0;
        fields.push(kit::field("Dropdown", "color", "Color", screen, json!(chosen), json!({"options": options})));
    }
    Page::new(format!("{} {}", if edited { "Edit" } else { "Add" }, kind.name()), kit::form(fields, vec![submit]))
}

fn entries(screen: &Value, view: &mut View) -> Page {
    let command = text(screen, "command");
    let kind = Kind::of(command);
    let edit = |entry: &Value| json!({"kind": "edit", "command": command, "entry": entry});
    let add = view.action(&format!("Add {}", kind.name()), "push", edit(&json!({})));
    let known = kit::array(&screen["store"][kind.list()]);
    if known.is_empty() {
        let hint = if kind == Kind::Tag { "Saved supertags can be put on new notes." } else { "Saved nodes can receive new notes, next to the inbox." };
        return Page::new(format!("{}s", kind.name()), kit::list(vec![ui::empty("List.EmptyView", &format!("No {}s", kind.name()), hint, &[add])], json!({})));
    }
    let rows = known
        .iter()
        .map(|entry| {
            let (id, name) = (text(entry, "id"), text(entry, "name"));
            let actions = vec![
                view.action("Edit", "push", edit(entry)),
                add.clone(),
                kit::copy(view, "Copy Node ID", id, "Copied the node ID"),
                kit::danger(view, "Remove", "delete", json!({"id": id, "name": name})),
            ];
            let icon = if kind == Kind::Tag { kit::icon("tag", color(text(entry, "color"))) } else { kit::icon("circle", "secondary") };
            Row { id, title: name, subtitle: id, icon, actions, ..Row::default() }.build()
        })
        .collect();
    Page::new(format!("{}s", kind.name()), kit::list(rows, json!({"searchBarPlaceholder": "Search"})))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Tana { token: text(&payload["preferences"], "workspaceApiToken").trim(), command };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_ids_come_alone_or_in_a_link() {
        assert_eq!(node_id(" abc_DEF-12 "), Ok("abc_DEF-12".into()));
        assert_eq!(node_id("https://app.tana.inc?nodeid=abcdefg"), Ok("abcdefg".into()));
        for bad in ["", "short", "https://app.tana.inc", "with space", "идентификатор", "😀😀😀", &"a".repeat(17), "https://app.tana.inc?nodeid=../../x"] {
            assert!(node_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn entries_stay_unique() {
        let mut list = Value::Null;
        put(&mut list, "", json!({"id": "aaaaaaa", "name": "Работа"})).unwrap();
        put(&mut list, "", json!({"id": "bbbbbbb", "name": "Home"})).unwrap();
        assert_eq!(put(&mut list, "", json!({"id": "ccccccc", "name": "РАБОТА"})).unwrap_err().0, "name");
        assert_eq!(put(&mut list, "bbbbbbb", json!({"id": "aaaaaaa", "name": "x"})).unwrap_err().0, "node");
        put(&mut list, "bbbbbbb", json!({"id": "bbbbbbb", "name": "home"})).unwrap();
        assert_eq!((kit::array(&list).len(), &list[1]["name"]), (2, &json!("home")));
    }

    #[test]
    fn a_note_becomes_a_node() {
        let store = json!({"nodes": [{"id": "aaaaaaa", "name": "Work"}], "tags": [{"id": "ttttttt", "name": "todo"}, {"id": "uuuuuuu", "name": "идея"}]});
        let body = note(" Купить\n молоко 😀 ", &json!({"target": "aaaaaaa", "tags": ["идея", "gone"]}), &store).unwrap();
        assert_eq!(body, json!({"targetNodeId": "aaaaaaa", "nodes": [{"name": "Купить молоко 😀", "supertags": [{"id": "uuuuuuu"}]}]}));
        assert_eq!(note("x", &json!({}), &json!({})).unwrap(), json!({"targetNodeId": "INBOX", "nodes": [{"name": "x"}]}));
        let field = |words: &str, target: &str| note(words, &json!({"target": target}), &store).unwrap_err().0;
        assert_eq!((field(" ", ""), field("x", "gone"), field(&"я".repeat(5000), "")), ("note", "target", "note"));
    }
}
