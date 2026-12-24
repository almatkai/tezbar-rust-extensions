//! integrations.sh: which MCP servers, APIs and command-line tools a service offers.
use crate::kit::{self, array, copy, id, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://integrations.sh";
const STORE: &str = "settings";
const KINDS: [(&str, &str); 4] = [("mcp", "MCP"), ("openapi", "OpenAPI"), ("graphql", "GraphQL"), ("cli", "CLI")];
/// The service visits the web site of the domain while the request is open.
const DISCOVERY_SECONDS: u64 = 240;

fn domain(raw: &str) -> Option<String> {
    let raw = raw.trim().to_lowercase();
    let rest = raw.strip_prefix("https://").or(raw.strip_prefix("http://")).unwrap_or(&raw);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let fine = host.contains('.') && !host.split('.').any(str::is_empty) && host.len() <= 253 && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | ':'));
    fine.then(|| host.to_owned())
}

fn api(domain: &str, what: &str) -> String {
    format!("{SITE}/api/{}/{what}", enc(domain))
}

fn page(domain: &str) -> String {
    format!("{SITE}/{}/", enc(domain))
}

/// The last word of a stream of server-sent events: the finished document or an error.
fn outcome(stream: &str) -> Result<Value, String> {
    let stream = stream.replace("\r\n", "\n");
    for block in stream.split("\n\n") {
        let mut event = "";
        let mut data = String::new();
        for line in block.lines() {
            if let Some(name) = line.strip_prefix("event:") {
                event = name.trim();
            } else if let Some(part) = line.strip_prefix("data:") {
                data.push_str(part.trim());
            }
        }
        match event {
            "done" => return serde_json::from_str(&data).map_err(|_| "The result of the discovery cannot be read".into()),
            "error" => {
                let said = serde_json::from_str::<Value>(&data).map(|v| show(&v["message"])).unwrap_or_default();
                return Err(if said.is_empty() { "The discovery failed".into() } else { said });
            }
            _ => {}
        }
    }
    Err("The discovery ended without a result. Try again.".into())
}

/// The ids of all credentials a surface may ask for.
fn needs(surface: &Value) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    if surface["auth"]["status"] == "required" {
        for used in array(&surface["auth"]["entries"]).iter().flat_map(|e| array(&e["use"])) {
            let name = id(&used["id"]);
            if !name.is_empty() && !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
}

/// Only for registries whose command is certain, and only for a name that cannot be anything
/// but a package name: the text is meant to be pasted into a terminal.
fn install(package: &Value) -> Option<String> {
    let name = package["identifier"].as_str()?;
    let word = |part: &str, more: &str| {
        part.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || more.contains(c))
    };
    match text(package, "registryType") {
        "npm" => {
            let fine = match name.strip_prefix('@') {
                Some(scoped) => scoped.split_once('/').is_some_and(|(scope, rest)| word(scope, "._-") && word(rest, "._-")),
                None => word(name, "._-"),
            };
            fine.then(|| format!("npm install --global {name}"))
        }
        "brew" | "homebrew" => {
            let parts: Vec<&str> = name.split('/').collect();
            (matches!(parts.len(), 1 | 3) && parts.iter().all(|p| word(p, "@+._-"))).then(|| format!("brew install {name}"))
        }
        _ => None,
    }
}

fn code(value: &str) -> String {
    format!("`{}`", ui::clean_line(value, 500).replace('`', "'"))
}

fn plain(value: &Value) -> String {
    ui::escape_markdown(&ui::bounded(value.as_str().unwrap_or_default(), 8000))
}

fn bullets(rows: &[(&str, String)]) -> String {
    rows.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("- {k}: {v}\n")).collect()
}

fn codes(list: &Value) -> String {
    array(list).iter().filter_map(Value::as_str).map(code).collect::<Vec<_>>().join(", ")
}

fn coded(value: &Value) -> String {
    value.as_str().filter(|s| !s.is_empty()).map(code).unwrap_or_default()
}

fn surface_text(surface: &Value, credentials: &Map<String, Value>) -> String {
    let packages: Vec<String> = array(&surface["packages"])
        .iter()
        .map(|p| code(format!("{} {}", text(p, "runtimeHint"), text(p, "identifier")).trim()))
        .collect();
    let keys: Vec<String> = needs(surface)
        .iter()
        .map(|name| {
            let label = credentials.get(name).map(|c| plain(&c["label"])).unwrap_or_default();
            if label.is_empty() { code(name) } else { label }
        })
        .collect();
    let auth = match text(&surface["auth"], "status") {
        "none" => "Not needed",
        "required" => "Required",
        _ => "Unknown",
    };
    let rows = [
        ("Type", kind_label(text(surface, "type")).to_owned()),
        ("Sign-in", auth.to_owned()),
        ("Credentials", keys.join(", ")),
        ("Address", coded(&surface["url"])),
        ("Specification", coded(&surface["spec"])),
        ("Documentation", coded(&surface["docs"])),
        ("Command", coded(&surface["command"])),
        ("Packages", packages.join(", ")),
        ("Transports", codes(&surface["transports"])),
    ];
    format!("### {}\n\n{}\n{}\n\n", plain(&surface["name"]), bullets(&rows), plain(&surface["notes"]))
}

fn credential_text(name: &str, credential: &Value) -> String {
    let label = plain(&credential["label"]);
    let rows = [
        ("ID", code(name)),
        ("Type", coded(&credential["type"])),
        ("Obtained", coded(&credential["acquisition"])),
        ("Create it at", coded(&credential["generateUrl"])),
    ];
    format!("### {}\n\n{}\n{}\n\n", if label.is_empty() { code(name) } else { label }, bullets(&rows), plain(&credential["setup"]))
}

fn document_text(domain: &str, doc: &Value) -> String {
    let none = Map::new();
    let credentials = doc["credentials"].as_object().unwrap_or(&none);
    let mut out = format!("# {}\n\n", ui::escape_markdown(domain));
    for key in ["summary", "description"] {
        if doc[key].as_str().is_some_and(|s| !s.trim().is_empty()) {
            out.push_str(&format!("{}\n\n", plain(&doc[key])));
        }
    }
    out.push_str("## Surfaces\n\n");
    if array(&doc["surfaces"]).is_empty() {
        out.push_str("Nothing was found for this domain.\n\n");
    }
    for surface in array(&doc["surfaces"]).iter().take(60) {
        out.push_str(&surface_text(surface, credentials));
    }
    if !credentials.is_empty() {
        out.push_str("## Credentials\n\n");
        for (name, credential) in credentials.iter().take(60) {
            out.push_str(&credential_text(name, credential));
        }
    }
    out
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "http" => "HTTP API",
        "" => "Unknown",
        other => KINDS.iter().find(|(value, _)| *value == other).map_or(other, |(_, label)| label),
    }
}

/// What can be done with one surface. The name goes into the title, as all are in one menu.
fn surface_actions(view: &mut View, domain: &str, surface: &Value, credentials: &Value) -> Vec<String> {
    let name = ui::clean_line(text(surface, "name"), 80);
    let mut actions = vec![];
    if surface["type"] == "mcp" {
        if let Some(url) = web::safe_link(text(surface, "url")) {
            actions.push(copy(view, &format!("Copy MCP URL: {name}"), &url, "MCP URL copied"));
        }
    }
    if surface["type"] == "cli" {
        let mut commands: Vec<String> = array(&surface["packages"]).iter().filter_map(install).collect();
        commands.dedup();
        for command in commands {
            actions.push(copy(view, &format!("Copy \"{command}\""), &command, "Install command copied"));
        }
    }
    for key in needs(surface) {
        let credential = &credentials[&key];
        if let Some(url) = web::safe_link(text(credential, "generateUrl")) {
            let label = ui::clean_line(text(credential, "label"), 80);
            actions.push(view.action(&format!("Get Credential: {}", if label.is_empty() { &key } else { &label }), "open", url));
        }
    }
    if !text(surface, "slug").is_empty() {
        actions.push(view.action(&format!("Open Page: {name}"), "open", format!("{}{}/", page(domain), enc(text(surface, "slug")))));
    }
    actions
}

struct Integrations {
    command: String,
}

impl Integrations {
    fn draw_search(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children = vec![];
        for r in array(&screen["rows"]).iter().take(kit::ROWS) {
            let host = text(r, "domain");
            let name = show(&r["name"]);
            let kinds = array(&r["kinds"]).iter().filter_map(Value::as_str);
            let actions = vec![
                view.action("Show Surfaces", "push", json!({"name": "surface", "domain": host})),
                view.action("Open on integrations.sh", "open", page(host)),
                copy(view, "Copy Domain", host, "Domain copied"),
                copy(view, "Copy API URL", &api(host, "surface"), "API URL copied"),
                copy(view, "Copy Page URL", &page(host), "Page URL copied"),
                again.clone(),
            ];
            children.push(
                Row {
                    id: host,
                    title: if name.is_empty() { host } else { &name },
                    subtitle: if name.is_empty() || name == host { "" } else { host },
                    icon: json!(format!("{SITE}/logo/{}?sz=64", enc(host))),
                    accessories: kinds.map(|k| tag(kind_label(k), "blue")).collect(),
                    actions,
                    ..Row::default()
                }
                .build(),
            );
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Integrations Found", "Try another domain or service name.", &[again]));
        }
        let mut options = vec![("all", "All Kinds")];
        options.extend(KINDS);
        let chooser = kit::choice(view, "Kind", "kind", text(screen, "kind"), true, &options);
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "searchBarAccessory": chooser,
            "searchBarPlaceholder": "Domain, service or kind",
        });
        Page::new("Search Integrations", kit::list(children, props))
    }
}

impl App for Integrations {
    fn home(&self, payload: &Value) -> Value {
        if self.command == "inspect-domain" {
            return json!({"name": "surface", "domain": text(&payload["argumentValues"], "domain")});
        }
        json!({"name": "search", "server": true, "query": "", "kind": null})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["name"] == "surface" {
            let Some(host) = domain(text(screen, "domain")) else {
                return Err(Fault::titled("Not a Domain", "Enter a domain such as stripe.com."));
            };
            let url = api(&host, "surface");
            screen["domain"] = json!(host);
            let reply = kit::read(|| web::Request::get(&url).header("Accept", "application/json").limit(16 * 1024 * 1024).timeout(15)).await?;
            screen["doc"] = if reply.status == 404 { Value::Null } else { checked(reply.success()?.json()?)? };
            return Ok(());
        }
        // The last kind is remembered, as people usually look for one.
        let saved = sdk::read_store(ctx, STORE).await?;
        if screen["kind"].is_null() {
            screen["kind"] = json!(KINDS.iter().map(|(k, _)| *k).find(|k| saved["kind"] == *k).unwrap_or("all"));
        } else if saved["kind"] != screen["kind"] {
            let kind = screen["kind"].clone();
            sdk::update_store(ctx, STORE, move |store| {
                store["kind"] = kind;
                Ok(())
            })
            .await?;
        }
        let mut url = format!("{SITE}/api/search?q={}&limit=30", enc(text(screen, "query").trim()));
        if screen["kind"] != "all" {
            url.push_str(&format!("&kind={}", enc(text(screen, "kind"))));
        }
        let mut body = kit::read(|| web::Request::get(&url).header("Accept", "application/json")).await?.success()?.json()?;
        if !body["results"].is_array() {
            return Err("The service sent an answer without results".into());
        }
        screen["rows"] = body["results"].take();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["name"] != "surface" {
            return Self::draw_search(screen, view);
        }
        let (host, doc) = (text(screen, "domain"), &screen["doc"]);
        let known = doc.is_object();
        let open = view.action("Open Domain Page", "open", page(host));
        let title = if known { "Run Discovery Again" } else { "Run Discovery" };
        let discover = view.action(title, "discover", json!(host));
        let mut actions = if known { vec![open] } else { vec![discover.clone(), open] };
        if known {
            for surface in array(&doc["surfaces"]).iter().take(20) {
                actions.extend(surface_actions(view, host, surface, &doc["credentials"]));
            }
        }
        actions.push(copy(view, "Copy Domain", host, "Domain copied"));
        actions.push(copy(view, "Copy API URL", &api(host, "surface"), "API URL copied"));
        actions.push(refresh(view));
        if !known {
            let markdown = format!(
                "# {}\n\nintegrations.sh has no entry for this domain yet.\n\nRun a discovery to let the service look for APIs, MCP servers, command-line tools and how to sign in to them.",
                ui::escape_markdown(host)
            );
            return Page::new(host, kit::detail(&markdown, &[], actions));
        }
        actions.push(discover);
        let kinds: Vec<&str> = array(&doc["surfaces"]).iter().map(|s| kind_label(text(s, "type"))).collect();
        let rows = [
            ("Domain", host.to_owned()),
            ("Surfaces", kinds.join(", ")),
            ("Credentials", doc["credentials"].as_object().map_or(0, Map::len).to_string()),
            ("Discovered", stamp(text(doc, "discoveredAt"))),
            ("Used a Language Model", show(&doc["usedLlm"])),
        ];
        Page::new(host, kit::detail(&document_text(host, doc), &rows, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "discover" {
            return Ok(After::Redraw);
        }
        let host = text(screen, "domain").to_owned();
        let message = "integrations.sh visits the site and publishes what it finds in its public catalogue. This can take a few minutes.";
        if !kit::confirm(ctx, &format!("Run a discovery for {host}?"), message, "Run Discovery").await? {
            return Ok(After::Stay);
        }
        let request = web::Request::get(api(&host, "discover/stream")).header("Accept", "text/event-stream");
        let reply = request.limit(32 * 1024 * 1024).timeout(DISCOVERY_SECONDS).send().await?.success()?;
        screen["doc"] = checked(outcome(&reply.text())?)?;
        let count = array(&screen["doc"]["surfaces"]).len();
        Ok(After::Said("Discovery Finished".into(), format!("{count} surfaces found")))
    }
}

fn checked(doc: Value) -> Result<Value, Fault> {
    if !doc["surfaces"].is_array() {
        return Err("The service sent an entry without surfaces".into());
    }
    // Copies of whole documents the extension does not show.
    let mut doc = doc;
    doc["detect"] = Value::Null;
    Ok(doc)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Integrations { command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_cleaned() {
        assert_eq!(domain(" https://Stripe.com/docs?x ").as_deref(), Some("stripe.com"));
        assert_eq!(domain("пример.рф").as_deref(), Some("пример.рф"));
        for bad in ["", "stripe", "a b.com", "../x.y", "a.com%2f", &"я.".repeat(300)] {
            assert_eq!(domain(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_stream_ends_with_a_result_or_a_reason() {
        let good = "event: progress\r\ndata: {\"message\":\"…\"}\r\n\r\nevent: done\r\ndata: {\"surfaces\":\r\ndata: []}\r\n\r\n";
        assert_eq!(outcome(good), Ok(json!({"surfaces": []})));
        assert_eq!(outcome("event: error\ndata: {\"message\":\"Blocked\"}"), Err("Blocked".into()));
        assert_eq!(outcome("event: error\ndata: ?"), Err("The discovery failed".into()));
        assert!(outcome("event: done\ndata: {").is_err());
        assert!(outcome("event: progress\ndata: {}\n\n").unwrap_err().contains("without a result"));
        assert!(outcome("").is_err());
    }

    #[test]
    fn only_certain_install_commands_are_offered() {
        let make = |registry: &str, name: &str| install(&json!({"registryType": registry, "identifier": name}));
        assert_eq!(make("npm", "@stripe/cli").as_deref(), Some("npm install --global @stripe/cli"));
        assert_eq!(make("homebrew", "stripe/stripe-cli/stripe").as_deref(), Some("brew install stripe/stripe-cli/stripe"));
        for (registry, name) in [("npm", "a; rm -rf /"), ("npm", "@a/b/c"), ("npm", "--x"), ("npm", ""), ("brew", "a/b"), ("brew", "a$(x)"), ("pypi", "x"), ("npm", "пакет")] {
            assert_eq!(make(registry, name), None, "{registry} {name}");
        }
        assert_eq!(install(&json!({"registryType": "npm"})), None);
    }

    #[test]
    fn credentials_are_named_once() {
        let surface = json!({"name": "S", "type": "mcp", "auth": {"status": "required", "entries": [{"use": [{"id": "k"}, {"id": "k"}]}, {"use": [{"id": "z"}]}, {}]}});
        assert_eq!(needs(&surface), ["k", "z"]);
        let credentials = json!({"k": {"label": "Key *one*"}});
        let shown = surface_text(&surface, credentials.as_object().unwrap());
        assert!(shown.contains("- Credentials: Key \\*one\\*, `z`"), "{shown}");
        assert!(needs(&json!({"auth": {"status": "none"}})).is_empty());
    }
}
