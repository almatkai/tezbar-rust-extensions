//! Forms that create or change objects, types, properties, tags and channels.
use super::{api::{path, Api}, model, set};
use crate::kit::{self, array, field, text, After, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_port_kit::web;

const LAYOUTS: [(&str, &str); 4] = [("basic", "Basic"), ("profile", "Profile"), ("action", "Action"), ("note", "Note")];

/// A form screen. `edit` is the record to change, or null to create one.
pub fn screen(what: &str, space: &str, edit: Value) -> Value {
    json!({"kind": "form", "what": what, "space": space, "edit": edit, "pushed": true})
}

fn editing(screen: &Value) -> bool {
    screen["edit"].is_object()
}

/// The id of a field. It changes after each creation, so that the form is empty again, and with the
/// channel, whose choices differ.
fn fid(screen: &Value, name: &str) -> String {
    let space: String = text(screen, "space").chars().rev().filter(char::is_ascii_alphanumeric).take(6).collect();
    format!("{name}-{}-{space}", screen["round"].as_u64().unwrap_or(0))
}

fn chosen<'a>(list: &'a Value, key: &str, wanted: &Value) -> Option<&'a Value> {
    array(list).iter().find(|entry| &entry[key] == wanted)
}

/// The type the form is about: the chosen one, or the one of the object being changed.
fn kind(screen: &Value) -> &Value {
    chosen(&screen["types"], "id", &screen["type"]).unwrap_or(&Value::Null)
}

fn is_layout(screen: &Value, layouts: &[&str]) -> bool {
    layouts.contains(&text(kind(screen), "layout"))
}

// ---- Loading -----------------------------------------------------------------------------------

pub async fn load(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    // Choosing another type does not change what is known about the channel.
    let quick = screen["picked"].take() == true && screen["known"] == screen["space"];
    let what = text(screen, "what").to_owned();
    if screen["pushed"] != true && !quick {
        let spaces = model::entries("spaces", "", &api.all("spaces").await?);
        if chosen(&json!(spaces), "id", &screen["space"]).is_none() {
            let first = spaces.first().map(|s| s["id"].clone()).unwrap_or(json!(""));
            set(screen, "space", first);
        }
        set(screen, "spaces", spaces);
    }
    let space = text(screen, "space").to_owned();
    if space.is_empty() {
        return Ok(());
    }
    match what.as_str() {
        "object" => load_object(api, screen, &space, quick).await?,
        "type" => {
            let found = api.all(&path(&["spaces", &space, "properties"])).await?;
            set(screen, "properties", model::links(&json!(found)));
            if editing(screen) {
                let id = text(&screen["edit"], "id").to_owned();
                let raw = api.one(&path(&["spaces", &space, "types", &id]), "types").await?;
                let current = model::entry("types", &space, &raw).ok_or("Anytype answered without a type.")?;
                set(screen, "edit", current);
            }
        }
        _ => {}
    }
    set(screen, "known", space);
    Ok(())
}

async fn load_object(api: &Api, screen: &mut Value, space: &str, quick: bool) -> Result<(), Fault> {
    if !quick {
        let types = model::entries("types", space, &api.all(&path(&["spaces", space, "types"])).await?);
        set(screen, "types", types);
        let lists = api.search(Some(space), json!({"query": "", "types": ["collection"]}), 0, 100).await?;
        set(screen, "lists", model::entries("objects", space, &lists.rows).iter().map(model::brief).collect::<Vec<_>>());
    }
    if editing(screen) {
        let id = text(&screen["edit"], "id").to_owned();
        let raw = api.one(&kit::address(&path(&["spaces", space, "objects", &id]), &[("format", "md")]), "objects").await?;
        set(screen, "type", raw["type"]["id"].clone());
        let current = json!({
            "id": id, "name": raw["name"], "emoji": raw["icon"]["emoji"].as_str().unwrap_or_default(), "typeKey": raw["type"]["key"],
            "markdown": raw["markdown"].as_str().unwrap_or_default(), "properties": raw["properties"], "layout": raw["layout"],
        });
        set(screen, "edit", current);
    } else if kind(screen).is_null() || !model::creatable(kind(screen)) {
        let usual = array(&screen["types"]).iter().find(|t| t["key"] == "page").or_else(|| array(&screen["types"]).iter().find(|t| model::creatable(t)));
        let usual = usual.map(|t| t["id"].clone()).unwrap_or_default();
        set(screen, "type", usual);
    }
    let kind = kind(screen).clone();
    let mut templates = vec![];
    if !editing(screen) && !text(&kind, "id").is_empty() {
        let found = api.page(&path(&["spaces", space, "types", text(&kind, "id"), "templates"]), "", 0, 100).await?;
        templates = model::entries("objects", space, &found.rows).iter().map(model::brief).collect();
    }
    set(screen, "templates", templates);
    let properties = model::editable(&kind["properties"]);
    let mut options = json!({});
    for property in properties.iter().filter(|p| matches!(text(p, "format"), "select" | "multi_select")).take(20) {
        let tags = api.all(&path(&["spaces", space, "properties", text(property, "id"), "tags"])).await?;
        options[text(property, "key")] = tags.iter().map(|t| json!([t["id"], t["name"]])).collect();
    }
    if properties.iter().any(|p| p["format"] == "objects") {
        let body = json!({"query": "", "types": [], "sort": {"property_key": "last_modified_date", "direction": "desc"}});
        let recent = model::entries("objects", space, &api.search(Some(space), body, 0, 100).await?.rows);
        let recent: Vec<Value> = recent.iter().map(|o| json!([o["id"], o["name"]])).collect();
        for property in properties.iter().filter(|p| p["format"] == "objects") {
            let mut choices = recent.clone();
            // What is linked now stays in the choice, also when it is not among the recent ones.
            let current = array(&screen["edit"]["properties"]).iter().find(|p| p["key"] == property["key"]).cloned().unwrap_or_default();
            for id in super::api::ids(&current["objects"]) {
                if !choices.iter().any(|c| c[0] == id.as_str()) {
                    choices.push(json!([id, format!("Linked object {}", id.chars().rev().take(5).collect::<String>())]));
                }
            }
            options[text(property, "key")] = json!(choices);
        }
    }
    set(screen, "asked", properties);
    set(screen, "options", options);
    Ok(())
}

// ---- Drawing -----------------------------------------------------------------------------------

/// A dropdown that reloads the form when it changes.
fn steering(view: &mut View, title: &str, target: &str, selected: &Value, options: Vec<Value>) -> Value {
    let id = view.callback("pick", target);
    let mut node = field("Dropdown", target, title, &Value::Null, json!(""), json!({"options": options, "actionId": id, "value": selected}));
    if let Some(props) = node["props"].as_object_mut() {
        props.remove("defaultValue");
    }
    node
}

fn names(list: &Value) -> Vec<Value> {
    array(list).iter().map(|entry| json!([entry["id"], entry["name"]])).collect()
}

fn property_field(property: &Value, screen: &Value) -> Value {
    let (key, name, format) = (text(property, "key"), text(property, "name"), text(property, "format"));
    let current = array(&screen["edit"]["properties"]).iter().find(|p| p["key"] == property["key"] && p["format"] == property["format"]);
    let default = model::form_value(current.unwrap_or(property));
    let options = array(&screen["options"][key]).to_vec();
    let (kind, extra) = match format {
        "select" => {
            let all = [vec![json!(["", "None"])], options].concat();
            ("Dropdown", json!({"options": all}))
        }
        "multi_select" | "objects" => ("TagPicker", json!({"options": options})),
        "date" => ("DatePicker", json!({"placeholder": "2026-12-31 or 2026-12-31 18:30"})),
        "checkbox" => ("Checkbox", json!({"label": name})),
        "number" => ("TextField", json!({"placeholder": "A number"})),
        _ => ("TextField", json!({})),
    };
    field(kind, &fid(screen, &format!("p-{key}")), name, screen, default, extra)
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let edit = &screen["edit"];
    let mut fields = vec![];
    if screen["pushed"] != true {
        let spaces = names(&screen["spaces"]);
        if spaces.is_empty() {
            let actions = vec![view.action("Create Channel", "push", self::screen("space", "", Value::Null)), kit::refresh(view)];
            return Page::new("Anytype", kit::detail("# No Channels\n\nCreate a channel first.", &[], actions));
        }
        fields.push(steering(view, "Channel", "space", &screen["space"], spaces));
    }
    let name = |extra: Value| field("TextField", &fid(screen, "name"), "Name", screen, json!(text(edit, "name")), extra);
    let colors = |label: &str, current: &str| {
        let options: Vec<Value> = model::COLORS.iter().map(|c| json!([c, kit::title_case(c)])).collect();
        let current = if model::COLORS.contains(&current) { current } else { "grey" };
        field("Dropdown", &fid(screen, "color"), label, screen, json!(current), json!({"options": options}))
    };
    let title = match text(screen, "what") {
        "object" => {
            object_fields(screen, view, &mut fields);
            "Object"
        }
        "type" => {
            fields.push(name(json!({"required": true})));
            fields.push(field("TextField", &fid(screen, "plural"), "Plural Name", screen, json!(text(edit, "plural")), json!({"required": true})));
            let icons: Vec<Value> = model::icon_names().map(|n| json!([n, kit::title_case(n)])).collect();
            let current = edit["icon"]["name"].as_str().unwrap_or("document");
            fields.push(field("Dropdown", &fid(screen, "icon"), "Icon", screen, json!(current), json!({"options": icons})));
            fields.push(colors("Icon Color", text(&edit["icon"], "color")));
            if !editing(screen) || LAYOUTS.iter().any(|(id, _)| edit["layout"] == *id) {
                let options: Vec<Value> = LAYOUTS.iter().map(|(id, label)| json!([id, label])).collect();
                fields.push(field("Dropdown", &fid(screen, "layout"), "Layout", screen, json!(edit["layout"].as_str().unwrap_or("basic")), json!({"options": options})));
            }
            let options: Vec<Value> = array(&screen["properties"]).iter().map(|p| json!([p["key"], p["name"]])).collect();
            let current: Vec<&Value> = array(&edit["properties"]).iter().map(|p| &p["key"]).collect();
            fields.push(field("TagPicker", &fid(screen, "properties"), "Properties", screen, json!(current), json!({"options": options})));
            "Type"
        }
        "property" => {
            fields.push(name(json!({"required": true})));
            if editing(screen) {
                fields.push(field("TextField", &fid(screen, "key"), "Key", screen, json!(text(edit, "key")), json!({"required": true, "placeholder": "snake_case"})));
            } else {
                let options: Vec<Value> = model::FORMATS.iter().map(|f| json!([f, model::format_name(f)])).collect();
                fields.push(field("Dropdown", &fid(screen, "format"), "Format", screen, json!("text"), json!({"options": options})));
            }
            "Property"
        }
        "tag" => {
            fields.push(name(json!({"required": true})));
            fields.push(colors("Color", text(edit, "color")));
            "Tag"
        }
        _ => {
            fields.push(name(json!({"required": true})));
            fields.push(field("TextField", &fid(screen, "description"), "Description", screen, json!(text(edit, "description")), json!({})));
            "Channel"
        }
    };
    let verb = if editing(screen) { "Edit" } else { "Create" };
    let title = format!("{verb} {title}");
    let actions = vec![view.submit(if editing(screen) { "Save" } else { &title }, "save", Value::Null), kit::refresh(view)];
    Page::new(title, kit::form(fields, actions))
}

fn object_fields(screen: &Value, view: &mut View, fields: &mut Vec<Value>) {
    let edit = &screen["edit"];
    if editing(screen) {
        let mut options: Vec<Value> = array(&screen["types"]).iter().filter(|t| model::creatable(t)).map(|t| json!([t["key"], t["name"]])).collect();
        if !options.iter().any(|o| o[0] == edit["typeKey"]) {
            options.insert(0, json!([edit["typeKey"], "Unchanged"]));
        }
        fields.push(field("Dropdown", &fid(screen, "typeKey"), "Type", screen, edit["typeKey"].clone(), json!({"options": options})));
    } else {
        let types = array(&screen["types"]).iter().filter(|t| model::creatable(t)).map(|t| json!([t["id"], t["name"]])).collect();
        fields.push(steering(view, "Type", "type", &screen["type"], types));
        let kind: String = text(screen, "type").chars().rev().filter(char::is_ascii_alphanumeric).take(6).collect();
        let mut templates = names(&screen["templates"]);
        if !templates.is_empty() {
            templates.insert(0, json!(["", "No Template"]));
            fields.push(field("Dropdown", &fid(screen, &format!("template-{kind}")), "Template", screen, json!(""), json!({"options": templates})));
        }
        let mut lists = names(&screen["lists"]);
        if !lists.is_empty() {
            lists.insert(0, json!(["", "None"]));
            fields.push(field("Dropdown", &fid(screen, "list"), "Collection", screen, json!(""), json!({"options": lists})));
        }
    }
    let nameless = is_layout(screen, &["note", "bookmark"]);
    if is_layout(screen, &["bookmark"]) && !editing(screen) {
        fields.push(field("TextField", &fid(screen, "source"), "URL", screen, json!(""), json!({"required": true, "placeholder": "https://"})));
    }
    if !is_layout(screen, &["note"]) {
        fields.push(field("TextField", &fid(screen, "name"), "Name", screen, json!(text(edit, "name")), json!({"required": !nameless})));
    }
    if !is_layout(screen, &["note", "bookmark", "action", "profile"]) {
        fields.push(field("TextField", &fid(screen, "icon"), "Icon", screen, json!(text(edit, "emoji")), json!({"placeholder": "One emoji"})));
    }
    let about = array(&edit["properties"]).iter().find(|p| p["key"] == "description").map(|p| text(p, "text")).unwrap_or_default();
    fields.push(field("TextField", &fid(screen, "description"), "Description", screen, json!(about), json!({})));
    if !is_layout(screen, &["set", "collection"]) {
        fields.push(field("TextArea", &fid(screen, "body"), "Body", screen, json!(text(edit, "markdown")), json!({"placeholder": "Markdown"})));
    }
    fields.extend(array(&screen["asked"]).iter().map(|property| property_field(property, screen)));
}

// ---- Saving ------------------------------------------------------------------------------------

/// What was typed into the form, by the short names of the fields.
struct Typed<'a> {
    screen: &'a Value,
    payload: &'a Value,
}

impl Typed<'_> {
    fn raw(&self, name: &str) -> &Value {
        &self.payload["formValues"][&fid(self.screen, name)]
    }

    fn text(&self, name: &str) -> String {
        self.raw(name).as_str().unwrap_or_default().trim().to_owned()
    }
}

type Problems = Vec<(String, String)>;

/// The request for an object, or the fields that are wrong.
fn object_request(screen: &Value, payload: &Value) -> Result<Value, Problems> {
    let typed = Typed { screen, payload };
    let (edit, change) = (&screen["edit"], editing(screen));
    let mut problems: Problems = vec![];
    let mut body = json!({});
    let mut properties = vec![];
    let nameless = is_layout(screen, &["note", "bookmark"]);
    if typed.raw("name").is_string() {
        let name = typed.text("name");
        if name.is_empty() && !nameless {
            problems.push((fid(screen, "name"), "Enter a name".into()));
        }
        if !change || name != text(edit, "name") {
            body["name"] = json!(name);
        }
    }
    let emoji = typed.text("icon");
    if emoji != text(edit, "emoji") {
        if !emoji.is_empty() && !model::is_emoji(&emoji) {
            problems.push((fid(screen, "icon"), "Enter exactly one emoji".into()));
        }
        body["icon"] = json!({"format": "emoji", "emoji": emoji});
    }
    if is_layout(screen, &["bookmark"]) && !change {
        match web::safe_link(&typed.text("source")) {
            Some(link) => properties.push(json!({"key": "source", "url": link})),
            None => problems.push((fid(screen, "source"), "Enter an address that starts with https://".into())),
        }
    }
    let about = array(&edit["properties"]).iter().find(|p| p["key"] == "description").map(|p| text(p, "text")).unwrap_or_default();
    if typed.text("description") != about.trim() {
        properties.push(json!({"key": "description", "text": typed.text("description")}));
    }
    for property in array(&screen["asked"]) {
        let key = text(property, "key");
        let raw = typed.raw(&format!("p-{key}"));
        let current = array(&edit["properties"]).iter().find(|p| p["key"] == property["key"] && p["format"] == property["format"]);
        let before = model::form_value(current.unwrap_or(property));
        // Only what was changed is sent, so nothing else can be damaged.
        if raw == &before || (model::is_blank(raw) && (!change || model::is_blank(&before))) {
            continue;
        }
        let options: Vec<String> = array(&screen["options"][key]).iter().filter_map(|o| o[0].as_str()).map(str::to_owned).collect();
        match model::request_value(property, raw, &options) {
            Ok(value) => properties.push(value),
            Err(problem) => problems.push((fid(screen, &format!("p-{key}")), problem)),
        }
    }
    let written = typed.raw("body").as_str().unwrap_or_default();
    if change {
        if typed.raw("body").is_string() && written != text(edit, "markdown") {
            body["markdown"] = json!(written);
        }
        let key = typed.raw("typeKey");
        if key.is_string() && key != &edit["typeKey"] {
            body["type_key"] = key.clone();
        }
    } else {
        let kind = kind(screen);
        if !model::creatable(kind) || text(kind, "key").is_empty() {
            problems.push(("type".into(), "Choose a type".into()));
        }
        body["type_key"] = kind["key"].clone();
        if !written.trim().is_empty() {
            body["body"] = json!(written);
        }
        let short: String = text(screen, "type").chars().rev().filter(char::is_ascii_alphanumeric).take(6).collect();
        let template = typed.raw(&format!("template-{short}"));
        if chosen(&screen["templates"], "id", template).is_some() {
            body["template_id"] = template.clone();
        }
    }
    if !properties.is_empty() {
        body["properties"] = json!(properties);
    }
    if problems.is_empty() { Ok(body) } else { Err(problems) }
}

fn required(typed: &Typed<'_>, names: &[(&str, &str)]) -> Problems {
    names.iter().filter(|(name, _)| typed.text(name).is_empty()).map(|(name, label)| (fid(typed.screen, name), format!("Enter {label}"))).collect()
}

/// The request for everything that is not an object.
fn other_request(screen: &Value, payload: &Value) -> Result<Value, Problems> {
    let typed = Typed { screen, payload };
    let (edit, change) = (&screen["edit"], editing(screen));
    let mut problems = required(&typed, &[("name", "a name")]);
    let mut body = json!({"name": typed.text("name")});
    match text(screen, "what") {
        "type" => {
            problems.extend(required(&typed, &[("plural", "a plural name")]));
            body["plural_name"] = json!(typed.text("plural"));
            let (icon, color) = (typed.text("icon"), typed.text("color"));
            // An emoji or a picture stays unless another icon was chosen.
            if !change || edit["icon"]["name"].is_string() || icon != "document" {
                body["icon"] = json!({"format": "icon", "name": icon, "color": if color.is_empty() { "grey" } else { &color }});
            }
            let layout = typed.text("layout");
            if LAYOUTS.iter().any(|(id, _)| *id == layout) && edit["layout"] != layout.as_str() {
                body["layout"] = json!(layout);
            }
            let mut links = vec![];
            for key in super::api::ids(typed.raw("properties")) {
                let known = [&screen["properties"], &edit["properties"]].into_iter().find_map(|list| chosen(list, "key", &json!(key)));
                match known {
                    Some(p) => links.push(json!({"key": p["key"], "name": p["name"], "format": p["format"]})),
                    None => problems.push((fid(screen, "properties"), "Choose the properties again".into())),
                }
            }
            body["properties"] = json!(links);
        }
        "property" if change => {
            problems.extend(required(&typed, &[("key", "a key")]));
            body["key"] = json!(typed.text("key"));
        }
        "property" => {
            let format = typed.text("format");
            if !model::FORMATS.contains(&format.as_str()) {
                problems.push((fid(screen, "format"), "Choose a format".into()));
            }
            body["format"] = json!(format);
        }
        "tag" => {
            let color = typed.text("color");
            body["color"] = json!(if model::COLORS.contains(&color.as_str()) { color } else { "grey".into() });
        }
        _ => body["description"] = json!(typed.text("description")),
    }
    if problems.is_empty() { Ok(body) } else { Err(problems) }
}

/// The path of the collection a record belongs to.
fn place(screen: &Value) -> String {
    let space = text(screen, "space");
    match text(screen, "what") {
        "object" => path(&["spaces", space, "objects"]),
        "type" => path(&["spaces", space, "types"]),
        "property" => path(&["spaces", space, "properties"]),
        "tag" => path(&["spaces", space, "properties", text(screen, "property"), "tags"]),
        _ => "spaces".into(),
    }
}

pub async fn save(api: &Api, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let what = text(screen, "what").to_owned();
    let request = if what == "object" { object_request(screen, payload) } else { other_request(screen, payload) };
    let body = request.map_err(|problems| {
        let problems: Vec<(&str, String)> = problems.iter().map(|(field, problem)| (field.as_str(), problem.clone())).collect();
        kit::invalid(screen, payload, &problems)
    })?;
    kit::typed(screen, payload);
    let label = kit::title_case(if what == "space" { "channel" } else { &what });
    let name = text(&body, "name").to_owned();
    if editing(screen) {
        if body.as_object().is_none_or(serde_json::Map::is_empty) {
            return Ok(After::Done("Nothing to Save".into(), "The form is unchanged.".into()));
        }
        let target = format!("{}/{}", place(screen), path(&[text(&screen["edit"], "id")]));
        api.send("PATCH", &target, Some(body)).await?;
        return Ok(After::Done(format!("{label} Saved"), name));
    }
    let made = api.send("POST", &place(screen), Some(body)).await?;
    let id = text(&made[what.as_str()], "id").to_owned();
    let list = Typed { screen, payload }.text("list");
    let mut said = format!("{label} Created");
    let round = screen["round"].as_u64().unwrap_or(0) + 1;
    let known = chosen(&screen["lists"], "id", &json!(list)).is_some();
    let next = follow_up(api, screen, &id, if known { &list } else { "" }).await;
    // It exists now, so the form must not offer to create it again.
    set(screen, "round", round);
    set(screen, "values", Value::Null);
    match next {
        Ok(true) => said.push_str(if what == "tag" { " and Added" } else { " and Added to the Collection" }),
        Ok(false) => {}
        Err(fault) => return Err(Fault::titled(&format!("{said}, Not Added"), fault.message)),
    }
    Ok(if screen["pushed"] == true { After::Done(said, name) } else { After::Said(said, name) })
}

/// Puts a new object into a collection, or a new tag onto the object it was made for.
async fn follow_up(api: &Api, screen: &Value, id: &str, list: &str) -> Result<bool, Fault> {
    let space = text(screen, "space");
    if !list.is_empty() {
        api.send("POST", &path(&["spaces", space, "lists", list, "objects"]), Some(json!({"objects": [id]}))).await?;
        return Ok(true);
    }
    let Some(object) = screen["attach"].as_str() else { return Ok(false) };
    let target = path(&["spaces", space, "objects", object]);
    let raw = api.one(&target, "objects").await?;
    let mut tags = super::tag_ids(&raw);
    tags.push(id.to_owned());
    api.send("PATCH", &target, Some(json!({"properties": [{"key": "tag", "multi_select": tags}]}))).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(edit: Value) -> Value {
        json!({
            "what": "object", "space": "space1", "type": "t1", "edit": edit, "types": [{"id": "t1", "key": "page", "layout": "basic"}],
            "asked": [{"key": "n", "name": "N", "format": "number"}, {"key": "s", "name": "S", "format": "select"}, {"key": "c", "name": "C", "format": "checkbox"}],
            "options": {"s": [["x", "X"]]}, "templates": [{"id": "tp"}],
        })
    }

    fn typed(screen: &Value, values: &[(&str, Value)]) -> Value {
        let fields: serde_json::Map<String, Value> = values.iter().map(|(name, value)| (fid(screen, name), value.clone())).collect();
        json!({"formValues": fields})
    }

    #[test]
    fn a_new_object_sends_only_what_was_filled_in() {
        let screen = form(Value::Null);
        let payload = typed(&screen, &[("name", json!(" Мост ")), ("icon", json!("🎉")), ("p-n", json!("5")), ("p-s", json!("")), ("p-c", json!(false)), ("body", json!(" ")), ("template-1t", json!("tp"))]);
        assert_eq!(
            object_request(&screen, &payload).unwrap(),
            json!({"name": "Мост", "icon": {"format": "emoji", "emoji": "🎉"}, "type_key": "page", "template_id": "tp", "properties": [{"key": "n", "number": 5}]})
        );
        let payload = typed(&screen, &[("name", json!("")), ("icon", json!("ab")), ("p-n", json!("x")), ("p-s", json!("gone"))]);
        assert_eq!(object_request(&screen, &payload).unwrap_err().len(), 4);
    }

    #[test]
    fn a_change_sends_only_the_difference() {
        let old = json!({"id": "o", "name": "A", "emoji": "", "typeKey": "page", "markdown": "# x", "properties": [{"key": "n", "format": "number", "number": 5}, {"key": "s", "format": "select", "select": {"id": "x"}}]});
        let screen = form(old);
        let same = [("name", json!("A")), ("icon", json!("")), ("p-n", json!("5")), ("p-s", json!("x")), ("p-c", json!(false)), ("body", json!("# x")), ("typeKey", json!("page"))];
        assert_eq!(object_request(&screen, &typed(&screen, &same)).unwrap(), json!({}));
        let other = [("name", json!("A")), ("p-n", json!("")), ("p-s", json!("")), ("p-c", json!(true)), ("body", json!("y"))];
        assert_eq!(
            object_request(&screen, &typed(&screen, &other)).unwrap(),
            json!({"markdown": "y", "properties": [{"key": "n", "number": null}, {"key": "s", "select": null}, {"key": "c", "checkbox": true}]})
        );
    }

    #[test]
    fn a_type_refers_to_known_properties() {
        let screen = json!({"what": "type", "space": "s", "properties": [{"id": "1", "key": "due", "name": "Due", "format": "date"}]});
        let payload = |keys: Value| typed(&screen, &[("name", json!("Task")), ("plural", json!("Tasks")), ("icon", json!("rocket")), ("color", json!("red")), ("layout", json!("action")), ("properties", keys)]);
        assert_eq!(
            other_request(&screen, &payload(json!(["due"]))).unwrap(),
            json!({"name": "Task", "plural_name": "Tasks", "icon": {"format": "icon", "name": "rocket", "color": "red"}, "layout": "action", "properties": [{"key": "due", "name": "Due", "format": "date"}]})
        );
        assert!(other_request(&screen, &payload(json!(["gone"]))).is_err());
        assert_eq!(other_request(&screen, &typed(&screen, &[])).unwrap_err().len(), 2);
    }
}
