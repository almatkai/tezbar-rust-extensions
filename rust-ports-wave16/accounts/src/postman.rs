//! Sends GET requests that are saved in Postman collections.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use url::Url;

const API: &str = "https://api.getpostman.com";
const SERVICE: &str = "Postman";
const KEYS: (&str, &str) = ("Open Postman API Keys", "https://go.postman.co/settings/me/api-keys");
/// How many requests of one collection are listed at most.
const MOST: usize = 2000;
const BODY: usize = 1024 * 1024;
const SHOWN: usize = 200_000;

struct Collections<'a> {
    token: &'a str,
}

impl Collections<'_> {
    async fn get(&self, path: &str) -> Result<Value, Fault> {
        if self.token.is_empty() {
            return Err(Fault::setup("Add Your Postman API Key", "Create an API key in your Postman account settings and paste it in the extension settings.", Some(KEYS)));
        }
        let url = format!("{API}{path}");
        let reply = kit::read(|| Request::get(url.as_str()).header("X-Api-Key", self.token)).await?;
        if reply.status == 401 {
            return Err(Fault::setup("API Key Refused", "Postman did not accept the API key. Check it in the extension settings.", Some(KEYS)));
        }
        kit::judge(reply, SERVICE)
    }
}

// ---------------------------------------------------------------- collections

/// The enabled name and value pairs of a list such as `query` or `header`.
fn pairs(list: &Value) -> Vec<Value> {
    kit::array(list)
        .iter()
        .filter(|entry| entry["disabled"] != true && !text(entry, "key").trim().is_empty())
        .take(60)
        .map(|entry| json!([ui::clean_line(text(entry, "key"), 200), ui::bounded(text(entry, "value"), 4000)]))
        .collect()
}

/// The address without its query, however the collection wrote it down.
fn base_address(url: &Value) -> String {
    let raw = url.as_str().or(url["raw"].as_str()).unwrap_or_default().trim();
    if !raw.is_empty() {
        return ui::bounded(raw.split(['?', '#']).next().unwrap_or_default(), 4000);
    }
    let part = |name: &str, separator: &str| match &url[name] {
        Value::Array(parts) => parts.iter().map(|part| part.as_str().unwrap_or_else(|| text(part, "value"))).collect::<Vec<_>>().join(separator),
        other => other.as_str().unwrap_or_default().to_owned(),
    };
    let host = part("host", ".");
    if host.is_empty() {
        return String::new();
    }
    let scheme = [part("protocol", ""), "http".into()].into_iter().find(|scheme| !scheme.is_empty()).unwrap_or_default();
    let port = part("port", "");
    let port = if port.is_empty() { port } else { format!(":{port}") };
    let path = part("path", "/");
    ui::bounded(&format!("{scheme}://{host}{port}/{}", path.trim_start_matches('/')), 4000)
}

fn query_of(url: &Value) -> Vec<Value> {
    if url["query"].is_array() {
        return pairs(&url["query"]);
    }
    let raw = url.as_str().or(url["raw"].as_str()).unwrap_or_default();
    let query = raw.split_once('?').map_or("", |(_, query)| query).split('#').next().unwrap_or_default();
    url::form_urlencoded::parse(query.as_bytes()).filter(|(key, _)| !key.is_empty()).take(60).map(|(key, value)| json!([key, value])).collect()
}

/// Every request of a collection with the folders that lead to it.
fn flatten(items: &Value, folder: &str, auth: &str, depth: usize, found: &mut Vec<Value>) {
    for item in kit::array(items) {
        if found.len() >= MOST {
            return;
        }
        let name = ui::clean_line(text(item, "name"), 200);
        let kind = |of: &Value| of["type"].as_str().filter(|kind| *kind != "noauth").unwrap_or_default().to_owned();
        if item["item"].is_array() {
            if depth < 20 {
                let inner = if folder.is_empty() { name } else { format!("{folder} / {name}") };
                let own = if item["auth"].is_object() { kind(&item["auth"]) } else { auth.to_owned() };
                flatten(&item["item"], &inner, &own, depth + 1, found);
            }
            continue;
        }
        let request = &item["request"];
        let url = if request.is_string() { request } else { &request["url"] };
        let auth = if request["auth"].is_object() { kind(&request["auth"]) } else { auth.to_owned() };
        let method = text(request, "method").to_uppercase();
        found.push(json!({
            "name": name, "folder": folder, "auth": auth,
            "method": if method.is_empty() { "GET" } else { method.as_str() },
            "url": base_address(url), "query": query_of(url), "headers": pairs(&request["header"]), "path": pairs(&url["variable"]),
        }));
    }
}

/// The names in `{{name}}`, once each, in order.
fn placeholders(source: &str, found: &mut Vec<String>) {
    for part in source.split("{{").skip(1) {
        let Some((name, _)) = part.split_once("}}") else { continue };
        let name = name.trim();
        if !name.is_empty() && name.len() <= 200 && !name.contains('{') && !found.iter().any(|known| known == name) && found.len() < 60 {
            found.push(name.into());
        }
    }
}

/// The names in `/:name` path steps.
fn path_names(url: &str) -> Vec<String> {
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    path.split('/').skip(1).filter_map(|step| step.strip_prefix(':')).filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

fn variables(request: &Value) -> Vec<String> {
    let mut found = vec![];
    placeholders(text(request, "url"), &mut found);
    for pair in kit::array(&request["query"]).iter().chain(kit::array(&request["headers"])) {
        placeholders(pair[0].as_str().unwrap_or_default(), &mut found);
        placeholders(pair[1].as_str().unwrap_or_default(), &mut found);
    }
    found
}

fn fill(source: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut parts = source.split("{{");
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        match part.split_once("}}").and_then(|(name, rest)| Some((values.get(name.trim())?, rest))) {
            Some((value, rest)) => {
                out.push_str(value);
                out.push_str(rest);
            }
            None => {
                out.push_str("{{");
                out.push_str(part);
            }
        }
    }
    out
}

// ---------------------------------------------------------------- building a request

fn valid_header(name: &str, value: &str) -> bool {
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    !name.is_empty() && name.len() <= 200 && name.bytes().all(token) && value.len() <= 8000 && value.bytes().all(|b| b == b'\t' || (0x20..=0x7e).contains(&b))
}

/// `Name: value` lines.
fn header_lines(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut found = vec![];
    for line in raw.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').ok_or_else(|| format!("Write headers as Name: value. This line has no colon: {}", ui::clean_line(line, 60)))?;
        let (name, value) = (name.trim(), value.trim());
        if !valid_header(name, value) {
            return Err(format!("This header cannot be sent: {}", ui::clean_line(name, 60)));
        }
        // These follow from the address and the connection.
        if !["host", "content-length", "connection", "transfer-encoding", "accept-encoding"].contains(&name.to_lowercase().as_str()) {
            found.push((name.into(), value.into()));
        }
    }
    Ok(found)
}

/// The complete address. Blank query values are left out.
fn address(base: &str, steps: &BTreeMap<String, String>, query: &[(String, String)]) -> Result<String, String> {
    let filled: Vec<String> = base
        .split('/')
        .map(|step| step.strip_prefix(':').and_then(|name| steps.get(name)).map_or_else(|| step.to_owned(), |value| sdk::encode_component(value)))
        .collect();
    let joined = filled.join("/");
    let full = if joined.contains("://") { joined } else { format!("http://{joined}") };
    let mut url = Url::parse(&full)
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some())
        .ok_or("The address of this request is not complete. Fill in the variables.")?;
    let given: Vec<&(String, String)> = query.iter().filter(|(_, value)| !value.is_empty()).collect();
    if !given.is_empty() {
        url.query_pairs_mut().extend_pairs(given.iter().map(|(name, value)| (name, value)));
    }
    if url.as_str().len() > 8000 {
        return Err("The address of this request is too long".into());
    }
    Ok(url.into())
}

struct Ready {
    url: String,
    headers: Vec<(String, String)>,
}

/// Turns the form into a request, or says which field is wrong.
fn prepare(request: &Value, form: &Value) -> Result<Ready, (String, String)> {
    let mut values = BTreeMap::new();
    let names = variables(request);
    for (index, name) in names.iter().enumerate() {
        let value = text(form, &format!("var{index}")).trim();
        if value.is_empty() && text(request, "url").contains(&format!("{{{{{name}}}}}")) {
            return Err((format!("var{index}"), format!("Enter a value for {name}")));
        }
        values.insert(name.clone(), value.to_owned());
    }
    let mut steps = BTreeMap::new();
    for (index, name) in path_names(text(request, "url")).into_iter().enumerate() {
        let value = text(form, &format!("step{index}")).trim();
        if value.is_empty() {
            return Err((format!("step{index}"), format!("Enter a value for {name}")));
        }
        steps.insert(name, value.to_owned());
    }
    let query: Vec<(String, String)> = kit::array(&request["query"])
        .iter()
        .enumerate()
        .map(|(index, pair)| (fill(pair[0].as_str().unwrap_or_default(), &values), fill(text(form, &format!("query{index}")), &values)))
        .collect();
    let headers = header_lines(&fill(text(form, "headers"), &values)).map_err(|error| ("headers".to_owned(), error))?;
    let field = if names.is_empty() { "headers" } else { "var0" };
    let url = address(&fill(text(request, "url"), &values), &steps, &query).map_err(|error| (field.to_owned(), error))?;
    Ok(Ready { url, headers })
}

/// Text for the page: JSON is laid out in lines.
fn pretty(raw: &[u8], kind: &str) -> (String, &'static str) {
    if let Ok(value) = serde_json::from_slice::<Value>(raw) {
        if value.is_object() || value.is_array() {
            return (serde_json::to_string_pretty(&value).unwrap_or_default(), "json");
        }
    }
    match std::str::from_utf8(raw) {
        Ok(words) if !words.contains('\0') => (words.to_owned(), if kind.contains("html") { "html" } else { "" }),
        _ => (String::new(), ""),
    }
}

/// A code block that the content cannot end.
fn fenced(content: &str, language: &str) -> String {
    let longest = content.split(|c| c != '`').map(str::len).max().unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{content}\n{fence}")
}

async fn send(screen: &mut Value) -> Result<(), Fault> {
    let mut request = Request::get(text(screen, "url")).allow_http().limit(BODY).timeout(30);
    let mut private = false;
    for pair in kit::array(&screen["headers"]) {
        let name = pair[0].as_str().unwrap_or_default();
        private |= !["accept", "accept-language", "content-type", "user-agent", "cache-control"].contains(&name.to_lowercase().as_str());
        request = request.header(name, pair[1].as_str().unwrap_or_default());
    }
    // A header may hold a key, which must not follow a redirect to another server.
    if !private {
        request = request.follow();
    }
    let began = Instant::now();
    let reply = request.send().await.map_err(|error| {
        let message = if error.contains("too large") { "The response is larger than 1 MB, so it is not shown.".to_owned() } else { error.replace("the service", "the server").replace("The service", "The server") };
        Fault::titled("Request Failed", message)
    })?;
    let kind = ui::clean_line(reply.header("content-type").unwrap_or_default(), 200);
    let (body, language) = pretty(&reply.body, &kind);
    screen["answer"] = json!({
        "status": reply.status, "ms": began.elapsed().as_millis() as u64, "size": reply.body.len(), "type": kind, "location": ui::clean_line(reply.header("location").unwrap_or_default(), 2000),
        "body": ui::bounded(&body, 2 * BODY), "language": language,
    });
    Ok(())
}

// ---------------------------------------------------------------- screens

impl App for Collections<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "collections"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "collection" => {
                if screen["searching"] == true && screen["requests"].is_array() {
                    return Ok(());
                }
                let path = format!("/collections/{}", sdk::encode_component(text(screen, "id")));
                let answer = self.get(&path).await?;
                let collection = &answer["collection"];
                let mut found = vec![];
                let auth = collection["auth"]["type"].as_str().filter(|kind| *kind != "noauth").unwrap_or_default();
                flatten(&collection["item"], "", auth, 0, &mut found);
                // Defaults for the variables of the collection itself.
                screen["defaults"] = pairs(&collection["variable"]).into();
                screen["requests"] = json!(found);
                Ok(())
            }
            "request" => Ok(()),
            "answer" => send(screen).await,
            _ => {
                let answer = self.get("/collections").await?;
                screen["collections"] = kit::array(&answer["collections"])
                    .iter()
                    .filter_map(|raw| {
                        let id = [text(raw, "uid"), text(raw, "id")].into_iter().find(|id| !id.is_empty())?;
                        Some(json!({"id": id, "name": ui::clean_line(text(raw, "name"), 200), "public": raw["isPublic"] == true, "changed": text(raw, "updatedAt")}))
                    })
                    .collect();
                Ok(())
            }
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "collection" => collection(screen, view),
            "request" => form(screen, view),
            "answer" => answer(screen, view),
            _ => collections(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "choose" => {
                let index = data.as_u64().unwrap_or(u64::MAX) as usize;
                let Some(request) = screen["requests"].get(index).cloned() else { return Ok(After::Redraw) };
                Ok(After::Push(json!({"kind": "request", "request": request, "defaults": screen["defaults"]})))
            }
            "send" => {
                let ready = prepare(&screen["request"], &payload["formValues"]).map_err(|(field, error)| kit::invalid(screen, payload, &[(field.as_str(), error)]))?;
                kit::typed(screen, payload);
                Ok(After::Push(json!({"kind": "answer", "name": screen["request"]["name"], "url": ready.url, "headers": ready.headers})))
            }
            "copy-body" => {
                ui::checked(sdk::copy(ctx, text(&screen["answer"], "body")).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("Response Copied".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn collections(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let all = kit::array(&screen["collections"]);
    let mut children: Vec<Value> = all
        .iter()
        .take(kit::ROWS)
        .map(|entry| {
            let (id, name) = (text(entry, "id"), text(entry, "name"));
            let actions = vec![view.action("Show Requests", "push", json!({"kind": "collection", "server": true, "query": "", "id": id, "name": name})), refresh.clone()];
            let changed = kit::moment(text(entry, "changed"), "%-d %b %Y");
            let mut accessories = vec![kit::note(changed)];
            if entry["public"] == true {
                accessories.push(kit::tag("Public", "green"));
            }
            Row { id, title: name, icon: kit::icon("folder", "orange"), accessories, actions, ..Row::default() }.build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Collections", "This Postman account has no collections, or the key may not read them.", &[refresh]));
    }
    Page::new("Postman Collections", kit::list(children, json!({"searchBarPlaceholder": "Search collections"})))
}

fn collection(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let query = text(screen, "query");
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    let fitting: Vec<(usize, &Value)> = kit::array(&screen["requests"])
        .iter()
        .enumerate()
        .filter(|(_, r)| kit::matches(query, &[text(r, "name"), text(r, "folder"), text(r, "url"), text(r, "method")]))
        .collect();
    for (index, request) in fitting.iter().take(kit::ROWS) {
        let (method, url) = (text(request, "method"), text(request, "url"));
        let mut actions = vec![];
        if method == "GET" && !url.is_empty() {
            actions.push(view.action("Prepare Request", "choose", json!(index)));
        }
        if !url.is_empty() {
            actions.push(kit::copy(view, "Copy Address", url, "Copied the address"));
        }
        actions.push(refresh.clone());
        let accessories = if method == "GET" { vec![kit::tag(method, "green")] } else { vec![kit::note("Only GET can be sent"), kit::tag(method, "secondary")] };
        let row = Row { id: &format!("r{index}"), title: text(request, "name"), subtitle: url, icon: kit::icon("globe", "blue"), accessories, actions, ..Row::default() }.build();
        let folder = text(request, "folder");
        match sections.last_mut().filter(|(title, _)| title == folder) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((folder.into(), vec![row])),
        }
    }
    let mut children: Vec<Value> = sections.into_iter().map(|(title, rows)| ui::section(if title.is_empty() { "Requests" } else { &title }, rows)).collect();
    if children.is_empty() {
        let hint = if query.is_empty() { "This collection is empty." } else { "Nothing fits this search." };
        children.push(ui::empty("List.EmptyView", "No Requests", hint, &[refresh]));
    } else if fitting.len() > kit::ROWS {
        children[0]["props"]["title"] = json!(format!("First {} of {}. Type to narrow down.", kit::ROWS, fitting.len()));
    }
    Page::new(text(screen, "name"), kit::list(children, json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Search requests"})))
}

fn form(screen: &Value, view: &mut View) -> Page {
    let request = &screen["request"];
    let send = view.submit("Send Request", "send", Value::Null);
    let mut fields = vec![kit::describe("GET", text(request, "url"))];
    let auth = text(request, "auth");
    if !auth.is_empty() {
        fields.push(kit::describe("Sign-In", &format!("Postman uses {auth} sign-in for this request. It is not sent from here. Add the needed header below.")));
    }
    let default = |list: &Value, name: &str| kit::array(list).iter().find(|pair| pair[0] == name).map_or(json!(""), |pair| pair[1].clone());
    for (index, name) in variables(request).iter().enumerate() {
        fields.push(kit::field("TextField", &format!("var{index}"), name, screen, default(&screen["defaults"], name), json!({"info": "Variable"})));
    }
    for (index, name) in path_names(text(request, "url")).iter().enumerate() {
        fields.push(kit::field("TextField", &format!("step{index}"), name, screen, default(&request["path"], name), json!({"info": "Part of the address", "required": true})));
    }
    for (index, pair) in kit::array(&request["query"]).iter().enumerate() {
        fields.push(kit::field("TextField", &format!("query{index}"), pair[0].as_str().unwrap_or_default(), screen, pair[1].clone(), json!({"info": "Query parameter. Leave it blank to send the request without it."})));
    }
    let headers: Vec<String> = kit::array(&request["headers"]).iter().map(|pair| format!("{}: {}", pair[0].as_str().unwrap_or_default(), pair[1].as_str().unwrap_or_default())).collect();
    fields.push(kit::field("TextArea", "headers", "Headers", screen, json!(headers.join("\n")), json!({"placeholder": "Accept: application/json"})));
    Page::new(text(request, "name"), kit::form(fields, vec![send]))
}

fn answer(screen: &Value, view: &mut View) -> Page {
    let answer = &screen["answer"];
    let (body, size) = (text(answer, "body"), answer["size"].as_u64().unwrap_or_default());
    let mut markdown = if body.is_empty() && size > 0 {
        "The response is not text, so it is not shown.".to_owned()
    } else if body.is_empty() {
        "The response has no body.".to_owned()
    } else {
        let shown = ui::bounded(body, SHOWN);
        let cut = shown.len() < body.len();
        format!("{}{}", fenced(&shown, text(answer, "language")), if cut { "\n\nThe rest is left out here. Copy the response to get all of it." } else { "" })
    };
    markdown.insert_str(0, &format!("# HTTP {}\n\n", answer["status"]));
    let mut actions = vec![];
    if !body.is_empty() {
        actions.push(view.action("Copy Response", "copy-body", Value::Null));
    }
    actions.push(view.action("Send Again", "refresh", Value::Null));
    let url = text(screen, "url");
    actions.push(kit::copy(view, "Copy Address", url, "Copied the address"));
    let rows = [
        ("Status", answer["status"].to_string()),
        ("Time", format!("{} ms", answer["ms"])),
        ("Size", if size < 1024 { format!("{size} bytes") } else { format!("{:.1} KB", size as f64 / 1024.0) }),
        ("Type", text(answer, "type").to_owned()),
        ("Address", url.to_owned()),
        ("Redirects To", text(answer, "location").to_owned()),
    ];
    Page::new(text(screen, "name"), kit::detail(&markdown, &rows, actions))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Collections { token: text(&payload["preferences"], "accessToken").trim() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(items: Value) -> Vec<Value> {
        let mut found = vec![];
        flatten(&items, "", "", 0, &mut found);
        found
    }

    #[test]
    fn requests_are_found_in_folders() {
        let list = found(json!([
            {"name": "Папка 😀", "auth": {"type": "bearer"}, "item": [
                {"name": "Inner", "item": [{"name": "One", "request": {"method": "get", "url": {"raw": "{{base}}/a/:id?x=1&y=2", "query": [{"key": "x", "value": "1"}, {"key": "y", "value": "2", "disabled": true}]}}}]},
                {"name": "Two", "request": {"method": "POST", "auth": {"type": "noauth"}, "url": {"protocol": "https", "host": ["api", "example", "com"], "port": "8443", "path": ["v1", {"value": "z"}]}}}]},
            {"name": "Three", "request": "https://a.example/?q=%D0%BC&&#top"},
            {"name": "Empty"}
        ]));
        assert_eq!((text(&list[0], "folder"), text(&list[0], "method"), text(&list[0], "auth")), ("Папка 😀 / Inner", "GET", "bearer"));
        assert_eq!((&list[0]["query"], text(&list[0], "url")), (&json!([["x", "1"]]), "{{base}}/a/:id"));
        assert_eq!((text(&list[1], "url"), text(&list[1], "auth")), ("https://api.example.com:8443/v1/z", ""));
        assert_eq!((&list[2]["query"], text(&list[3], "url")), (&json!([["q", "м"]]), ""));
        let mut deep = json!([]);
        for _ in 0..60 {
            deep = json!([{"name": "x", "item": deep}]);
        }
        assert!(found(deep).is_empty());
    }

    #[test]
    fn a_form_becomes_an_address() {
        let request = json!({"url": "{{base}}/users/:id", "query": [["q", ""], ["n", "1"]], "headers": [["X-Key", "{{key}}"]]});
        assert_eq!(variables(&request), ["base", "key"]);
        let form = json!({"var0": "api.example.com", "var1": "k 1", "step0": "a/б", "query0": "мир & co", "query1": " ", "headers": "X-Key: {{key}}\n\nHost: evil"});
        let ready = prepare(&request, &form).ok().unwrap();
        assert_eq!(ready.url, "http://api.example.com/users/a%2F%D0%B1?q=%D0%BC%D0%B8%D1%80+%26+co&n=+");
        assert_eq!(ready.headers, [("X-Key".to_owned(), "k 1".to_owned())]);
        let failed = |form: Value| prepare(&request, &form).err().unwrap().0;
        assert_eq!((failed(json!({})), failed(json!({"var0": "a.example"}))), ("var0".into(), "step0".into()));
        assert_eq!(failed(json!({"var0": "a.example", "step0": "1", "headers": "no colon"})), "headers");
        assert_eq!(failed(json!({"var0": "ftp://x", "step0": "1"})), "var0");
        assert!(header_lines("Ключ: x").is_err() && header_lines("A: \u{1f600}").is_err());
    }

    #[test]
    fn unknown_names_stay() {
        let values = BTreeMap::from([("a".to_owned(), "{{b}}".to_owned())]);
        assert_eq!(fill("{{ a }}-{{b}}-{{", &values), "{{b}}-{{b}}-{{");
        assert_eq!(path_names("https://a.example:80/:x/y/:"), ["x"]);
    }

    #[test]
    fn answers_are_laid_out() {
        assert_eq!(pretty(b"{\"a\":1}", ""), ("{\n  \"a\": 1\n}".into(), "json"));
        assert_eq!(pretty("мир".as_bytes(), "text/html"), ("мир".into(), "html"));
        assert_eq!((pretty(&[0xff, 0], ""), pretty(b"", "")), ((String::new(), ""), (String::new(), "")));
        assert_eq!(fenced("a ```` b", ""), "`````\na ```` b\n`````");
    }
}
