//! The forms of rhttp for requests, collections, environments and variables, its short lists to
//! choose from, and what is offered everywhere.
use super::{cookies, model::{self, Collection, Data, Request, METHODS}, SORTS};
use crate::kit::{self, text, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// Offered as the name of a new header.
const HEADERS: [&str; 25] = [
    "A-IM", "Accept", "Accept-Charset", "Accept-Encoding", "Accept-Language", "Authorization", "Cache-Control", "Connection", "Content-Length", "Content-Type", "Cookie", "Date", "Expect", "From", "Host",
    "If-Match", "If-Modified-Since", "Origin", "Pragma", "Range", "Referer", "TE", "User-Agent", "X-CSRF-Token", "X-Requested-With",
];
const MARKS: [(&str, &str); 5] = [("🔧", "Development"), ("🚧", "Staging"), ("🚀", "Production"), ("🧪", "Testing"), ("🌍", "Global")];

const HELP: [(&str, &str, &str); 11] = [
    ("Requests", "Send a request", "Choose **New Request**, pick a method and enter an address that starts with `https://` or `http://`. **Run Request** sends it once. **Save Request** keeps it in the collection.\n\nThe params of a GET request are a JSON object: `{\"page\": 2}`."),
    ("Requests", "Send a body", "POST, PUT and PATCH take a body. JSON is sent as you typed it. FORM_DATA is a list of fields:\n\n```json\n[{\"key\": \"name\", \"value\": \"Ada\"}]\n```\n\nGRAPHQL has fields of its own for the query and its variables."),
    ("Requests", "Use cURL commands", "**New Request from cURL** reads a command from the clipboard; it is never run. **Copy as cURL** makes a command for a Unix shell with all variables filled in, also the secret ones."),
    ("Collections", "Share headers", "The headers of a collection go out with each of its requests. A header of the request itself wins over one with the same name."),
    ("Collections", "Export and import", "A collection is copied as JSON and can be pasted for a colleague. It holds everything you typed into its requests, so check it for keys first. Values of variables are not in it."),
    ("Environments", "Use variables", "Write `{{name}}` anywhere in a request. The value comes from the environment that is chosen. A name without a value is sent as it is written."),
    ("Environments", "Keep a secret", "A variable marked as secret is saved encrypted. Its value is covered in lists, in the history and in backups."),
    ("Chains", "Run a request first", "A **pre-request action** runs another request of the collection before this one, for example to sign in. If it does not succeed, the request itself is not sent."),
    ("Chains", "Take a value from an answer", "A **response action** reads a header, or a place in a JSON body such as `data.items.0.id`, and saves the text or number it finds in a variable: for this chain only, or in the environment."),
    ("Answers", "History and cookies", "The last 100 answers are in the history, long ones only with their beginning. Cookies that a server sets for its domain are kept encrypted and sent back to it until you clear them."),
    ("Answers", "When it does not work", "**Host Not Found**: check the address and your VPN.\n\n**Connection Refused**: the server does not run, or uses another port.\n\n**Certificate Not Trusted**: for your own test server you can turn the check off in the extension settings. Then every request goes out unchecked, and the titles say so."),
];

/// The actions of a screen. In a form each of them brings what was typed.
pub struct Panel<'a> {
    view: &'a mut View,
    pub ids: Vec<String>,
    form: bool,
}

impl<'a> Panel<'a> {
    pub fn new(view: &'a mut View, form: bool) -> Self {
        Self { view, ids: vec![], form }
    }

    pub fn add(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> &mut Self {
        let id = if self.form { self.view.submit(title, verb, data) } else { self.view.action(title, verb, data) };
        self.ids.push(id);
        self
    }

    pub fn danger(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> &mut Self {
        self.add(title, verb, data);
        if let Some(action) = self.view.actions.last_mut() {
            action["style"] = json!("destructive");
        }
        self
    }

    pub fn key(&mut self, modifiers: &[&str], key: &str) {
        kit::key(self.view, modifiers, key);
    }
}

pub fn globals(screen: &Value, panel: &mut Panel) {
    panel.add("Select Environment", "go", json!({"kind": "pick", "what": "environment"})).key(&["cmd", "shift"], "p");
    panel.add("Manage Environments", "go", kit::listing("environments", json!({}))).key(&["cmd", "shift"], "v");
    // Live: running an entry again from there adds one.
    panel.add("View History", "go", kit::listing("history", json!({"live": true}))).key(&["cmd", "shift"], "h");
    panel.add(if screen["history_off"] == true { "Enable History" } else { "Disable History" }, "history", screen["history_off"] == true).key(&["cmd", "shift"], "d");
    panel.add("Backup All Data", "backup", Value::Null).key(&["cmd", "shift"], "b");
    panel.add("Import Environments from Clipboard", "import-environments", Value::Null);
    panel.danger("Clear All Cookies", "clear-cookies", Value::Null);
    panel.add("Help & Documentation", "go", json!({"kind": "help"})).key(&["cmd"], "/");
}

/// Rows of a form keep an id, so that text in one row does not move to another.
fn numbered(rows: &[Value]) -> Result<Value, String> {
    rows.iter().map(|row| Ok(kit::with(row.clone(), json!({"id": model::uuid()?})))).collect::<Result<Vec<_>, String>>().map(Value::from)
}

pub fn request_screen(collection: &str, request: &Request) -> Result<Value, String> {
    let mut draft = json!(request);
    for list in ["headers", "responseActions", "preRequestActions"] {
        draft[list] = numbered(kit::array(&draft[list]))?;
    }
    Ok(json!({"kind": "request", "collection": collection, "draft": draft}))
}

pub fn collection_screen(one: Option<&Collection>) -> Value {
    let headers = one.map(|one| json!(one.headers)).unwrap_or(json!([]));
    let headers = numbered(kit::array(&headers)).unwrap_or(headers);
    json!({"kind": "collection", "id": one.map(|one| &one.id), "draft": {"title": one.map_or("", |one| &one.title), "headers": headers}})
}

/// The fields of the rows, as the beginning of the field's id and the entry it changes.
const FIELDS: [(&str, &str, &str); 8] = [
    ("headers", "h-key-", "key"), ("headers", "h-value-", "value"), ("preRequestActions", "p-request-", "requestId"), ("preRequestActions", "p-enabled-", "enabled"),
    ("responseActions", "r-source-", "source"), ("responseActions", "r-path-", "sourcePath"), ("responseActions", "r-key-", "variableKey"), ("responseActions", "r-storage-", "storage"),
];
const TEXTS: [&str; 6] = ["title", "url", "body", "params", "query", "variables"];

/// Takes what was typed into a request or a collection over into the screen.
pub fn absorb(screen: &mut Value, payload: &Value) {
    let given = &payload["formValues"];
    let Some(draft) = screen["draft"].as_object_mut().filter(|_| given.is_object()) else { return };
    let taken = |id: &str| Some(&given[id]).filter(|value| value.is_string() || value.is_boolean()).cloned();
    for name in TEXTS.into_iter().chain(["method", "bodyType"]) {
        if let Some(value) = taken(name) {
            draft.insert(name.into(), value);
        }
    }
    for (list, start, entry) in FIELDS {
        for row in draft.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
            let id = format!("{start}{}", row.get("id").and_then(Value::as_str).unwrap_or_default());
            if let Some(value) = taken(&id) {
                row.insert(entry.into(), value);
            }
        }
    }
    screen["errors"] = Value::Null;
}

pub fn typed_request(screen: &Value) -> Result<Request, String> {
    serde_json::from_value(screen["draft"].clone()).map_err(|_| "The form cannot be read. Go back and open it again.".into())
}

/// What a variable may be called, so that `{{name}}` finds it.
fn is_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

const NAMES: &str = "Use letters a to z, digits and _";

/// What keeps a form from being saved, by field.
fn mistakes(draft: &Value) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = vec![];
    for (list, start, entry, problem) in [("headers", "h-key-", "key", "Enter a name, or remove this header"), ("preRequestActions", "p-request-", "requestId", "Choose a request, or remove this action"), ("responseActions", "r-key-", "variableKey", NAMES)] {
        for row in kit::array(&draft[list]) {
            let value = text(row, entry).trim();
            if value.is_empty() || (list == "responseActions" && !is_name(value)) {
                found.push((format!("{start}{}", text(row, "id")), problem.into()));
            }
        }
    }
    found
}

/// Marks the fields that are wrong.
fn refuse(screen: &mut Value, mistakes: Vec<(String, String)>) -> Result<(), Fault> {
    let Some((_, first)) = mistakes.first() else { return Ok(()) };
    let fault = Fault::titled("Check the Form", first.clone());
    screen["errors"] = Value::Object(mistakes.into_iter().map(|(field, problem)| (field, json!(problem))).collect());
    Err(fault)
}

pub async fn load(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let vault = model::open(ctx).await?;
    let data = &vault.data;
    match text(screen, "kind") {
        "request" => {
            let collection = data.find(text(screen, "collection")).ok_or("The collection of this request does not exist any more.")?;
            let own = text(&screen["draft"], "id").to_owned();
            screen["others"] = collection.requests.iter().filter(|one| one.id != own).map(|one| json!([one.id, ui::clean_line(one.name(), 200)])).collect();
            screen["title"] = json!(collection.title);
            screen["environment"] = json!(data.active().map(|one| &one.name));
        }
        "environments" => {
            let active = data.active();
            screen["environment"] = json!(active.map(|one| &one.id));
            screen["environments"] = data.environments.iter().map(|one| json!([one.id, one.name])).collect();
            let shown = |value: &model::Variable| match (value.is_secret, vault.locked) {
                (true, true) => "cannot be read".into(),
                (true, false) => model::MASK.into(),
                _ => ui::clean_line(&value.value, 200),
            };
            screen["rows"] = active.into_iter().flat_map(|one| &one.variables).map(|(key, value)| json!([key, shown(value)])).collect();
            screen["locked"] = json!(vault.locked);
        }
        "pick" => screen["rows"] = choices(screen, &vault),
        _ => {}
    }
    Ok(())
}

/// The rows of a short list: value, title and whether it is the current one.
fn choices(screen: &Value, vault: &model::Vault) -> Value {
    let data = &vault.data;
    match text(screen, "what") {
        "environment" => data.environments.iter().map(|one| json!([one.id, one.name, data.environment.as_ref() == Some(&one.id)])).collect(),
        "move" => {
            let from = data.owner(text(screen, "request")).map(|one| &one.id);
            data.collections.iter().filter(|one| Some(&one.id) != from).map(|one| json!([one.id, format!("Move to “{}”", one.title), false])).collect()
        }
        "variable" => {
            let own = data.active().into_iter().flat_map(|one| one.variables.keys()).map(|key| (key.clone(), "environment"));
            let first = kit::strings(&screen["first"]);
            // What the requests that run first keep for the chain.
            let passing = data.collections.iter().flat_map(|one| &one.requests).filter(|one| first.contains(&one.id));
            let passing = passing.flat_map(|one| &one.response_actions).filter(|rule| rule.storage != "ENVIRONMENT" && !rule.variable_key.is_empty()).map(|rule| (rule.variable_key.clone(), "this chain only"));
            let mut all: Vec<(String, &str)> = own.chain(passing).collect();
            all.dedup();
            all.into_iter().map(|(key, about)| json!([key, format!("{{{{{key}}}}}"), false, about])).collect()
        }
        _ => {
            let now = data.collection.as_ref().and_then(|id| data.sort.get(id)).map_or("manual", String::as_str);
            SORTS.iter().map(|(value, title)| json!([value, title, *value == now])).collect()
        }
    }
}

fn header_fields(screen: &Value) -> Vec<Value> {
    let rows = kit::array(&screen["draft"]["headers"]);
    let mut fields = vec![];
    if !rows.is_empty() {
        fields.push(kit::describe("Headers", "They are sent with the request."));
    }
    for row in rows {
        let id = text(row, "id");
        fields.push(kit::field("TextField", &format!("h-key-{id}"), "Key", screen, row["key"].clone(), json!({"placeholder": "Content-Type"})));
        fields.push(kit::field("TextField", &format!("h-value-{id}"), "Value", screen, row["value"].clone(), json!({})));
    }
    let options: Vec<Value> = std::iter::once(json!(["", "A name of your own"])).chain(HEADERS.iter().map(|name| json!([name, name]))).collect();
    fields.push(kit::field("Dropdown", "h-new", "Next Header", screen, json!(""), json!({"options": options, "info": "The name that “Add Header” starts with."})));
    fields
}

/// "Add Header" and one action for each header that can go.
fn header_actions(screen: &Value, panel: &mut Panel) {
    panel.add("Add Header", "add", "headers").key(&["cmd"], "h");
    for (at, row) in kit::array(&screen["draft"]["headers"]).iter().enumerate() {
        let name = ui::clean_line(text(row, "key"), 60);
        panel.danger(&format!("Remove Header {}. {}", at + 1, if name.is_empty() { "Untitled" } else { &name }), "drop", json!({"list": "headers", "id": row["id"]}));
    }
}

fn draw_request(screen: &Value, note: &str, view: &mut View) -> Page {
    let draft = &screen["draft"];
    let (method, body_type) = (text(draft, "method"), text(draft, "bodyType"));
    let area = |id: &str, title: &str, hint: &str| kit::field("TextArea", id, title, screen, draft[id].clone(), json!({"placeholder": hint}));
    let mut fields = vec![kit::describe("Collection", text(screen, "title"))];
    let methods: Vec<Value> = METHODS.iter().map(|(name, _)| json!([name, name])).collect();
    fields.push(kit::field("Dropdown", "method", "HTTP Method", screen, json!(method), json!({"value": method, "actionId": kit::live(view, "redraw-method"), "options": methods})));
    fields.push(kit::field("TextField", "title", "Title", screen, draft["title"].clone(), json!({"placeholder": "e.g., Get All Users"})));
    fields.push(kit::field("TextField", "url", "URL", screen, draft["url"].clone(), json!({"placeholder": "https://api.example.com/users or {{base}}/users"})));
    if matches!(method, "POST" | "PUT" | "PATCH") || (method == "DELETE" && body_type != "NONE") {
        let options = json!([["NONE", "NONE"], ["JSON", "JSON"], ["FORM_DATA", "FORM_DATA"]]);
        fields.push(kit::field("Dropdown", "bodyType", "Body Type", screen, json!(body_type), json!({"value": body_type, "actionId": kit::live(view, "redraw-body"), "options": options})));
        if body_type != "NONE" {
            fields.push(area("body", "Body", if body_type == "JSON" { "{\"name\": \"Ada\"}" } else { "[{\"key\": \"name\", \"value\": \"Ada\"}]" }));
        }
    }
    if method == "GRAPHQL" {
        fields.push(area("query", "Query", "{ viewer { login } }"));
        fields.push(area("variables", "Variables", "Variables as a JSON object"));
    }
    if method == "GET" || !text(draft, "params").trim().is_empty() {
        fields.push(area("params", "Params", "Params as a JSON object"));
    }
    fields.extend(header_fields(screen));
    let (first, rules) = (kit::array(&draft["preRequestActions"]), kit::array(&draft["responseActions"]));
    let others: Vec<Value> = std::iter::once(json!(["", "Select a request..."])).chain(kit::array(&screen["others"]).iter().cloned()).collect();
    if !first.is_empty() {
        fields.push(kit::describe("Pre-Request Actions", "These requests run before this one, for example to get a token."));
    }
    for (at, row) in first.iter().enumerate() {
        let id = text(row, "id");
        fields.push(kit::field("Dropdown", &format!("p-request-{id}"), &format!("Pre-Request {}", at + 1), screen, row["requestId"].clone(), json!({"options": others})));
        fields.push(kit::field("Checkbox", &format!("p-enabled-{id}"), "", screen, json!(row["enabled"] != false), json!({"label": "Enabled"})));
    }
    if !rules.is_empty() {
        fields.push(kit::describe("Response Actions", "They take a value out of the answer for other requests."));
    }
    for (at, row) in rules.iter().enumerate() {
        let id = text(row, "id");
        let source = json!([["BODY_JSON", "Response Body (JSON)"], ["HEADER", "Response Header"]]);
        let storage = json!([["TEMPORARY", "Temporary (request chain only)"], ["ENVIRONMENT", "Save to Environment"]]);
        fields.push(kit::field("Dropdown", &format!("r-source-{id}"), &format!("Rule {}: Source", at + 1), screen, row["source"].clone(), json!({"options": source})));
        fields.push(kit::field("TextField", &format!("r-path-{id}"), "Path / Header Name", screen, row["sourcePath"].clone(), json!({"placeholder": "e.g., data.token or x-auth-token"})));
        fields.push(kit::field("TextField", &format!("r-key-{id}"), "Save to Variable", screen, row["variableKey"].clone(), json!({"placeholder": "e.g., authToken"})));
        fields.push(kit::field("Dropdown", &format!("r-storage-{id}"), "Storage", screen, row["storage"].clone(), json!({"options": storage})));
    }

    let mut panel = Panel::new(view, true);
    panel.add("Run Request", "run", Value::Null);
    panel.add("Save Request", "save-request", Value::Null).key(&["cmd"], "s");
    panel.add("Copy Variable", "variables", Value::Null).key(&["cmd", "shift"], "i");
    header_actions(screen, &mut panel);
    for (title, list, rows, key) in [("Response Action", "responseActions", rules, "r"), ("Pre-Request Action", "preRequestActions", first, "p")] {
        panel.add(&format!("Add {title}"), "add", list).key(&["opt"], key);
        for (at, row) in rows.iter().enumerate() {
            panel.danger(&format!("Remove {title} {}", at + 1), "drop", json!({"list": list, "id": row["id"]}));
        }
    }
    globals(screen, &mut panel);
    let ids = panel.ids;
    Page::new(format!("{}{note}", screen["environment"].as_str().unwrap_or("No Environment Selected")), kit::form(fields, ids))
}

fn draw_environments(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| row[0].as_str().unwrap_or_default().to_owned());
    let active = &screen["environment"];
    let common = |panel: &mut Panel| {
        if screen["locked"] == true {
            panel.danger("Forget Unreadable Secret Values", "give-up", Value::Null);
        }
        if !active.is_null() {
            panel.add("Add Variable", "go", json!({"kind": "variable", "environment": active})).key(&["cmd"], "n");
            panel.add("Edit Environment", "edit-environment", active.clone()).key(&["cmd", "shift"], "e");
        }
        panel.add("Create New Environment", "go", json!({"kind": "environment", "name": ""})).key(&["cmd", "shift"], "n");
        if !active.is_null() {
            panel.danger("Delete Environment", "delete-environment", active.clone());
        }
        globals(screen, panel);
    };
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let key = row[0].as_str().unwrap_or_default();
            let mut panel = Panel::new(view, false);
            panel.add("Edit Variable", "edit-variable", key);
            panel.danger("Delete Variable", "delete-variable", key).key(&["ctrl"], "x");
            common(&mut panel);
            Row { id: key, title: key, accessories: vec![kit::note(row[1].as_str().unwrap_or_default())], actions: panel.ids, ..Row::default() }.build()
        })
        .collect();
    if children.is_empty() {
        let mut panel = Panel::new(view, false);
        common(&mut panel);
        let ids = panel.ids;
        let (title, message) = if active.is_null() { ("No Environment Selected", "Choose one in the menu beside the search field, or create one.") } else { ("No Variables", "Add one and use it in requests as {{name}}.") };
        children.push(kit::nothing(screen, title, message, &ids));
    }
    let options = kit::array(&screen["environments"]).iter().map(|one| (one[0].as_str().unwrap_or_default(), one[1].as_str().unwrap_or_default()));
    let none = active.is_null().then_some(("", "Choose…"));
    children.push(view.dropdown("Select Environment", active.as_str().unwrap_or_default(), "environment", none.into_iter().chain(options)));
    Page::new("Manage Variables", kit::searchable(screen, "Search variables", hidden, children))
}

pub fn draw(screen: &Value, note: &str, view: &mut View) -> Page {
    match text(screen, "kind") {
        "request" => draw_request(screen, note, view),
        "collection" => {
            let mut fields = vec![kit::field("TextField", "title", "Title", screen, screen["draft"]["title"].clone(), json!({"placeholder": "My API Collection"}))];
            fields.extend(header_fields(screen));
            let mut panel = Panel::new(view, true);
            panel.add("Save Collection", "save-collection", Value::Null).key(&["cmd"], "s");
            header_actions(screen, &mut panel);
            panel.add("Copy Variable", "variables", Value::Null).key(&["cmd", "shift"], "i");
            globals(screen, &mut panel);
            Page::new(if screen["id"].is_null() { "Create Collection" } else { "Edit Collection" }, kit::form(fields, panel.ids))
        }
        "environments" => draw_environments(screen, view),
        "environment" => {
            let mut field = kit::field("TextField", "name", "Environment Name", screen, screen["name"].clone(), json!({"placeholder": "e.g., Staging"}));
            // A mark is put into the field, over what was typed.
            field["props"]["value"] = screen["name"].clone();
            let mut panel = Panel::new(view, true);
            panel.add("Save Environment", "save-environment", Value::Null).key(&["cmd"], "s");
            for (mark, name) in MARKS {
                panel.add(&format!("{mark} {name}"), "mark", mark);
            }
            Page::new(if screen["id"].is_null() { "Create Environment" } else { "Edit Environment" }, kit::form(vec![field], panel.ids))
        }
        "variable" => draw_variable(screen, view),
        "pick" => draw_choices(screen, view),
        _ => draw_help(screen, view),
    }
}

fn draw_variable(screen: &Value, view: &mut View) -> Page {
    let (key, secret) = (screen["key"].as_str(), screen["secret"] == true);
    let mut fields = vec![match key {
        Some(key) => kit::describe("Key", key),
        None => kit::field("TextField", "key", "Key", screen, json!(""), json!({"placeholder": "e.g., authToken"})),
    }];
    // A saved secret does not leave the extension again.
    let hint = if secret { "Leave this empty to keep the saved value" } else { "The value of the variable" };
    fields.push(kit::field(if secret { "PasswordField" } else { "TextField" }, "value", "Value", screen, screen["value"].clone(), json!({"placeholder": hint})));
    fields.push(kit::field("Checkbox", "isSecret", "", screen, json!(secret), json!({"label": "Is Secret", "info": "Saved encrypted, and covered in lists and the history."})));
    let submit = view.submit("Save Variable", "save-variable", Value::Null);
    kit::key(view, &["cmd"], "s");
    Page::new(key.map_or("Create Variable".into(), |key| format!("Edit Variable “{key}”")), kit::form(fields, vec![submit]))
}

fn draw_choices(screen: &Value, view: &mut View) -> Page {
    let what = text(screen, "what");
    let (title, action) = match what {
        "environment" => ("Select Environment", "Select"),
        "move" => ("Move Request", "Move Here"),
        "variable" => ("Copy Variable", "Copy Placeholder"),
        _ => ("Sort Requests", "Sort"),
    };
    let mut rows: Vec<Value> = kit::array(&screen["rows"])
        .iter()
        .map(|row| {
            let (value, name) = (row[0].as_str().unwrap_or_default(), row[1].as_str().unwrap_or_default());
            let id = if what == "variable" { kit::copy(view, action, name, "Copied Placeholder") } else { view.action(action, "choose", value) };
            let mark = kit::note(if row[2] == true { "✓" } else { row[3].as_str().unwrap_or_default() });
            Row { id: value, title: name, accessories: vec![mark], actions: vec![id], ..Row::default() }.build()
        })
        .collect();
    if rows.is_empty() {
        let (title, message) = if what == "move" { ("No Other Collection", "Create another collection first.") } else { ("No Variables in Scope", "Add variables to the environment first.") };
        rows.push(ui::empty("List.EmptyView", title, message, &[]));
    }
    Page::new(title, kit::list(rows, json!({"searchBarPlaceholder": title})))
}

fn draw_help(screen: &Value, view: &mut View) -> Page {
    let rows = HELP
        .iter()
        .enumerate()
        .map(|(at, (section, title, body))| {
            let mut panel = Panel::new(view, false);
            globals(screen, &mut panel);
            let mut row = Row { id: &format!("help-{at}"), title, actions: panel.ids, ..Row::default() }.build();
            kit::aside(&mut row, &format!("## {title}\n{body}"), vec![]);
            ((*section).to_owned(), row)
        })
        .collect();
    Page::new("Help & Documentation", kit::list(kit::sections(rows), json!({"isShowingDetail": true, "searchBarPlaceholder": "Search help"})))
}

async fn save_request(ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
    let request = typed_request(screen)?;
    let mut wrong = mistakes(&screen["draft"]);
    wrong.extend(request.problems().into_iter().map(|(field, problem)| (field.to_owned(), problem)));
    refuse(screen, wrong)?;
    let collection = text(screen, "collection").to_owned();
    let new = model::edit(ctx, move |data| {
        let all = &mut data.collection_mut(&collection)?.requests;
        if let Some(old) = all.iter_mut().find(|one| one.id == request.id) {
            *old = request;
            return Ok(false);
        }
        all.push(Request { id: model::uuid()?, ..request });
        Ok(true)
    })
    .await?;
    if new { kit::done("Request Created", "") } else { kit::changed("Request Updated", "") }
}

async fn save_collection(ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
    let mut wrong = mistakes(&screen["draft"]);
    if text(&screen["draft"], "title").trim().is_empty() {
        wrong.insert(0, ("title".into(), "Enter a title".into()));
    }
    refuse(screen, wrong)?;
    let typed: Collection = serde_json::from_value(screen["draft"].clone()).map_err(|_| "The form cannot be read. Go back and open it again.")?;
    let id = screen["id"].as_str().map(str::to_owned);
    let new = id.is_none();
    model::edit(ctx, move |data| {
        let Some(id) = id else { return data.add_collection(Collection { title: typed.title, headers: typed.headers, ..Collection::default() }) };
        let one = data.collection_mut(&id)?;
        (one.title, one.headers) = (typed.title, typed.headers);
        Ok(())
    })
    .await?;
    kit::done(if new { "Collection Created" } else { "Collection Updated" }, "")
}

async fn save_variable(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let known = screen["key"].as_str().map(str::to_owned);
    let key = known.clone().unwrap_or_else(|| kit::given(payload, "key").to_owned());
    // Spaces can be part of a value.
    let (value, secret) = (text(&payload["formValues"], "value"), kit::ticked(payload, "isSecret"));
    if known.is_none() && !is_name(&key) {
        return Err(kit::invalid(screen, payload, &[("key", NAMES.into())]));
    }
    if screen["secret"] == true && value.is_empty() {
        if secret {
            return kit::done("Variable Unchanged", key);
        }
        return Err(kit::invalid(screen, payload, &[("value", "Enter the value again to save it openly".into())]));
    }
    let environment = text(screen, "environment").to_owned();
    if known.is_none() {
        let vault = model::open(ctx).await?;
        let there = vault.data.environments.iter().any(|one| one.id == environment && one.variables.contains_key(&key));
        if there && !kit::confirm(ctx, "Variable Already Exists", &format!("There is a variable “{key}” already. Its value would be replaced."), "Overwrite").await? {
            kit::typed(screen, payload);
            return Ok(After::Redraw);
        }
    }
    model::set_variable(ctx, &environment, &key, value, Some(secret)).await?;
    kit::done("Variable Saved", key)
}

async fn backup(ctx: &ExtensionContext) -> Result<After, Fault> {
    let stamp = chrono::Local::now().format("%Y-%m-%dT%H-%M-%S-%3f").to_string();
    // Read straight from the store, where secret values are empty.
    let store = kit::saved(ctx, model::STORE).await?;
    let folder = ctx.paths.data_dir.join("backups").join(stamp);
    for (name, all) in [("collections.json", store["collections"].clone()), ("environments.json", store["environments"].clone()), ("history.json", model::history(ctx).await?.into())] {
        super::write_file(&folder, name, &serde_json::to_string_pretty(&all).map_err(|error| error.to_string())?)?;
    }
    let folder = folder.to_string_lossy();
    let _ = ctx.host("host.shell.reveal", json!({"path": folder})).await;
    kit::said("Backup Successful", format!("Without secret values, in {folder}"))
}

/// A name with this mark at its beginning, in place of an older one.
fn marked(mark: &str, name: &str) -> String {
    let sign = |c: char| c.is_whitespace() || (c >= '\u{2190}' && !c.is_alphanumeric());
    format!("{mark} {}", name.trim_start_matches(sign))
}

async fn choose(ctx: &ExtensionContext, screen: &Value, value: &str) -> Result<After, Fault> {
    let (value, request, what) = (value.to_owned(), text(screen, "request").to_owned(), text(screen, "what").to_owned());
    let title = match what.as_str() {
        "environment" => "Environment Selected",
        "move" => "Request Moved",
        _ => "Requests Sorted",
    };
    let work = move |data: &mut Data| match what.as_str() {
        "environment" => {
            data.environment = Some(value.clone());
            if let Some(id) = data.collection.clone() {
                data.collection_mut(&id)?.last_active_environment_id = Some(value);
            }
            Ok(())
        }
        "move" => data.move_request(&request, &value),
        _ => {
            let id = data.collection.clone().ok_or("Choose a collection first.")?;
            data.sort.insert(id, value);
            Ok(())
        }
    };
    model::edit(ctx, work).await?;
    kit::done(title, "")
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let id = data.as_str().unwrap_or_default();
    match verb {
        "redraw-method" | "redraw-body" => {
            let entry = if verb == "redraw-method" { "method" } else { "bodyType" };
            if let Some(draft) = screen["draft"].as_object_mut() {
                draft.insert(entry.into(), json!(kit::given(payload, "value")));
            }
            Ok(After::Redraw)
        }
        "add" => {
            let new = match id {
                "headers" => json!({"key": kit::given(payload, "h-new"), "value": ""}),
                "preRequestActions" => json!({"requestId": "", "enabled": true}),
                _ => json!({"source": "BODY_JSON", "sourcePath": "", "variableKey": "", "storage": "ENVIRONMENT"}),
            };
            let new = kit::with(new, json!({"id": model::uuid()?}));
            if let Some(rows) = screen["draft"].get_mut(id).and_then(Value::as_array_mut).filter(|rows| rows.len() < 100) {
                rows.push(new);
            }
            Ok(After::Redraw)
        }
        "drop" => {
            if let Some(rows) = screen["draft"].get_mut(text(data, "list")).and_then(Value::as_array_mut) {
                rows.retain(|row| row["id"] != data["id"]);
            }
            Ok(After::Redraw)
        }
        "variables" => {
            let first: Vec<&str> = kit::array(&screen["draft"]["preRequestActions"]).iter().filter(|row| row["enabled"] != false).map(|row| text(row, "requestId")).collect();
            Ok(After::Push(json!({"kind": "pick", "what": "variable", "first": first})))
        }
        "choose" => choose(ctx, screen, id).await,
        "save-request" => save_request(ctx, screen).await,
        "save-collection" => save_collection(ctx, screen).await,
        "save-variable" => save_variable(ctx, payload, screen).await,
        "mark" => {
            screen["name"] = json!(marked(id, kit::given(payload, "name")));
            (screen["values"], screen["errors"]) = (Value::Null, Value::Null);
            Ok(After::Redraw)
        }
        "save-environment" => {
            let name = ui::clean_line(kit::given(payload, "name"), 200);
            screen["name"] = json!(name);
            if name.is_empty() {
                return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
            }
            let old = screen["id"].as_str().map(str::to_owned);
            let title = if old.is_some() { "Environment Updated" } else { "Environment Created" };
            model::save_environment(ctx, old, &name).await.map_err(|fault| kit::invalid(screen, payload, &[("name", fault.message)]))?;
            kit::done(title, name)
        }
        "environment" => {
            let id = kit::given(payload, "value").to_owned();
            if id.is_empty() || screen["environment"] == *id {
                return Ok(After::Redraw);
            }
            model::edit(ctx, move |data| {
                data.environment = Some(id);
                Ok(())
            })
            .await?;
            Ok(After::Reload)
        }
        _ => manage(ctx, verb, data, screen).await,
    }
}

/// Environments, variables and the actions that are offered everywhere.
async fn manage(ctx: &ExtensionContext, verb: &str, data: &Value, screen: &mut Value) -> Result<After, Fault> {
    let id = data.as_str().unwrap_or_default();
    let vault = model::open(ctx).await?;
    let environment = vault.data.active();
    match (verb, environment) {
        ("edit-environment", Some(one)) => Ok(After::Push(json!({"kind": "environment", "id": one.id, "name": one.name}))),
        ("edit-variable", Some(one)) => {
            let variable = one.variables.get(id).ok_or("This variable does not exist any more.")?;
            let shown = if variable.is_secret { "" } else { &variable.value };
            Ok(After::Push(json!({"kind": "variable", "environment": one.id, "key": id, "secret": variable.is_secret, "value": shown})))
        }
        ("delete-variable", Some(one)) => {
            if !kit::confirm(ctx, &format!("Delete Variable “{id}”?"), &format!("It is removed from the environment “{}”. This cannot be undone.", one.name), "Delete").await? {
                return Ok(After::Stay);
            }
            model::remove_variable(ctx, &one.id, id).await?;
            kit::changed("Variable Deleted", id)
        }
        ("delete-environment", Some(one)) => {
            let message = format!("{} in it will be deleted, too. This cannot be undone.", kit::plural(one.variables.len(), "variable"));
            if !kit::confirm(ctx, &format!("Delete “{}”?", one.name), &message, "Delete").await? {
                return Ok(After::Stay);
            }
            model::remove_environment(ctx, &one.id).await?;
            kit::changed("Environment Deleted", one.name.clone())
        }
        ("give-up", _) => {
            if !kit::confirm(ctx, "Forget the Secret Values?", "They were saved by another user or on another computer and cannot be read here. The variables stay, but you have to enter their values again.", "Forget").await? {
                return Ok(After::Stay);
            }
            model::give_up(ctx).await?;
            kit::changed("Secret Values Forgotten", "")
        }
        ("history", _) => {
            let off = *data != true;
            model::edit(ctx, move |data| {
                data.history_off = off;
                Ok(())
            })
            .await?;
            screen["history_off"] = json!(off);
            kit::said(if off { "Stopped Recording History" } else { "Recording History" }, "")
        }
        ("backup", _) => backup(ctx).await,
        ("import-environments", _) => {
            let new = model::import_environments(&super::clipboard(ctx).await?).map_err(|error| Fault::titled("Import Failed", error))?;
            let message = format!("{} from the clipboard would replace all of yours ({}), with their variables. This cannot be undone.", kit::plural(new.len(), "environment"), vault.data.environments.len());
            if !kit::confirm(ctx, "Import Environments?", &message, "Import").await? {
                return Ok(After::Stay);
            }
            model::replace_environments(ctx, new).await?;
            kit::changed("Environments Imported", "")
        }
        ("clear-cookies", _) => {
            if !kit::confirm(ctx, "Clear All Cookies?", "The saved cookies of all servers are deleted. You may have to sign in again there.", "Clear").await? {
                return Ok(After::Stay);
            }
            cookies::clear(ctx).await?;
            kit::said("Cookies Cleared", "")
        }
        _ => Ok(After::Redraw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_keeps_each_row_with_its_text() {
        let request: Request = serde_json::from_value(json!({"url": "a", "headers": [{"key": "A", "value": "1"}, {"key": "B", "value": "2"}], "preRequestActions": [{"requestId": "x"}]})).unwrap();
        let mut screen = request_screen("c", &request).unwrap();
        let id = |screen: &Value, at: usize| text(&screen["draft"]["headers"][at], "id").to_owned();
        let (first, second, before) = (id(&screen, 0), id(&screen, 1), text(&screen["draft"]["preRequestActions"][0], "id").to_owned());
        absorb(&mut screen, &json!({"formValues": {"url": " b ", "body": 5, "unknown": "x", format!("h-value-{second}"): "Ж", format!("p-enabled-{before}"): false}}));
        absorb(&mut screen, &json!({"formValues": null}));
        let typed = typed_request(&screen).unwrap();
        assert_eq!((typed.url.as_str(), typed.headers[0].value.as_str(), typed.headers[1].value.as_str(), typed.pre_request_actions[0].enabled), (" b ", "1", "Ж", false));
        assert!(mistakes(&screen["draft"]).is_empty());
        screen["draft"]["headers"][0]["key"] = json!(" ");
        assert_eq!(mistakes(&screen["draft"])[0].0, format!("h-key-{first}"));
        let fault = refuse(&mut screen, vec![("url".into(), "Bad".into())]).unwrap_err();
        assert_eq!((fault.message.as_str(), &screen["errors"]["url"]), ("Bad", &json!("Bad")));
    }

    #[test]
    fn names_and_marks() {
        assert!(is_name("auth_Token2") && !is_name("a b") && !is_name("ключ") && !is_name(""));
        assert_eq!(marked("🚀", "🔧  Мой сервер"), "🚀 Мой сервер");
        assert_eq!([marked("🚀", ""), marked("🚀", "1 prod"), marked("🚀", "♥️ x")], ["🚀 ", "🚀 1 prod", "🚀 x"]);
    }
}
