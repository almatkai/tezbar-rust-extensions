//! DigitalOcean: seven lists of what an account holds, with DNS records, image tags and deployments below them.
use crate::kit::{self, array, copy, icon, note, refresh, show, stamp, tag, text, words, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const TOKENS: (&str, &str) = ("Get a Token", "https://cloud.digitalocean.com/account/api/tokens");
const CONSOLE: &str = "https://cloud.digitalocean.com";
const PAGES: usize = 20;
const RECORD_TYPES: [&str; 5] = ["A", "CNAME", "MX", "TXT", "SRV"];

/// One kind of thing that an account holds.
struct Kind {
    command: &'static str,
    path: &'static str,
    /// Where the answer keeps the rows.
    key: &'static str,
    title: &'static str,
    /// The page of one thing in the console, before and after its id.
    console: (&'static str, &'static str),
    create: (&'static str, &'static str),
}

const KINDS: [Kind; 6] = [
    Kind { command: "search-databases", path: "/databases", key: "databases", title: "Databases", console: ("/databases/", ""), create: ("Create Database", "/databases/new") },
    Kind { command: "search-domains", path: "/domains", key: "domains", title: "Domains", console: ("/networking/domains/", ""), create: ("Add Domain", "/networking/domains") },
    Kind { command: "search-droplets", path: "/droplets", key: "droplets", title: "Droplets", console: ("/droplets/", ""), create: ("Create Droplet", "/droplets/new") },
    Kind { command: "search-kubernetes-clusters", path: "/kubernetes/clusters", key: "kubernetes_clusters", title: "Kubernetes Clusters", console: ("/kubernetes/clusters/", ""), create: ("Create Cluster", "/kubernetes/clusters/new") },
    Kind { command: "search-projects", path: "/projects", key: "projects", title: "Projects", console: ("/projects/", "/resources"), create: ("Create Project", "/projects/new") },
    Kind { command: "search-app-platform", path: "/apps", key: "apps", title: "Apps", console: ("/apps/", ""), create: ("Create App", "/apps/new") },
];

struct DigitalOcean {
    command: String,
    preferences: Value,
}

fn state_tag(state: &str) -> Value {
    let color = match state.to_lowercase().as_str() {
        "online" | "active" | "running" => "green",
        "error" | "canceled" | "degraded" | "off" => "red",
        "superseded" | "archive" | "deleted" => "secondarytext",
        _ => "yellow",
    };
    tag(words(&state.to_lowercase()), color)
}

/// The addresses of a droplet: public ones first.
fn addresses(droplet: &Value) -> Vec<(String, String)> {
    let mut found = vec![];
    for wanted in ["public", "private"] {
        for (version, label) in [("v4", "IPv4"), ("v6", "IPv6")] {
            for network in array(&droplet["networks"][version]).iter().filter(|n| n["type"] == wanted) {
                found.push((format!("{} {label}", words(wanted)), show(&network["ip_address"])));
            }
        }
    }
    found.retain(|(_, address)| !address.is_empty());
    found
}

/// A connection address without its password.
fn masked(uri: &str) -> String {
    match url::Url::parse(uri) {
        Ok(mut url) if url.password().is_some() => {
            // Refused only for addresses that cannot have a password.
            let _ = url.set_password(Some("hidden"));
            url.to_string()
        }
        Ok(url) => url.to_string(),
        Err(_) => String::new(),
    }
}

/// Every variable of an app: those of the whole app and those of one component.
fn variables(app: &Value) -> Vec<Value> {
    let spec = &app["spec"];
    let mut found = vec![];
    let mut add = |owner: &str, list: &Value| {
        for variable in array(list) {
            found.push(json!({"owner": owner, "key": variable["key"], "value": variable["value"], "scope": variable["scope"], "secret": variable["type"] == "SECRET"}));
        }
    };
    add("Whole App", &spec["envs"]);
    for group in ["services", "static_sites", "workers", "jobs", "functions"] {
        for component in array(&spec[group]) {
            add(text(component, "name"), &component["envs"]);
        }
    }
    found
}

fn name_of(kind: &Kind, thing: &Value) -> String {
    show(if kind.key == "apps" { &thing["spec"]["name"] } else { &thing["name"] })
}

fn id_of(kind: &Kind, thing: &Value) -> String {
    kit::id(if kind.key == "domains" { &thing["name"] } else { &thing["id"] })
}

/// The label rows of one thing.
fn facts(kind: &Kind, thing: &Value) -> Vec<(&'static str, String)> {
    let tags = array(&thing["tags"]).iter().map(show).collect::<Vec<_>>().join(", ");
    match kind.key {
        "databases" => vec![
            ("Engine", format!("{} {}", show(&thing["engine"]), show(&thing["version"]))),
            ("Status", words(text(thing, "status"))),
            ("Region", show(&thing["region"])),
            ("Size", show(&thing["size"])),
            ("Nodes", show(&thing["num_nodes"])),
            ("Host", show(&thing["connection"]["host"])),
            ("Port", show(&thing["connection"]["port"])),
            ("User", show(&thing["connection"]["user"])),
            ("Database", show(&thing["connection"]["database"])),
            ("Public Address", masked(text(&thing["connection"], "uri"))),
            ("Private Address", masked(text(&thing["private_connection"], "uri"))),
            ("Tags", tags),
            ("Created", stamp(text(thing, "created_at"))),
        ],
        "droplets" => {
            let mut rows = vec![("Status", words(text(thing, "status")))];
            let ips = addresses(thing);
            for (label, title) in [("Public IPv4", "Public IPv4"), ("Public IPv6", "Public IPv6"), ("Private IPv4", "Private IPv4")] {
                rows.push((title, ips.iter().filter(|(l, _)| l == label).map(|(_, a)| a.as_str()).collect::<Vec<_>>().join(", ")));
            }
            rows.extend([
                ("Region", show(&thing["region"]["name"])),
                ("Image", format!("{} {}", show(&thing["image"]["distribution"]), show(&thing["image"]["name"])).trim().to_owned()),
                ("Size", show(&thing["size_slug"])),
                ("Processors", show(&thing["vcpus"])),
                ("Memory", thing["memory"].as_f64().map(|mb| format!("{} GB", mb / 1024.0)).unwrap_or_default()),
                ("Disk", thing["disk"].as_u64().map(|gb| format!("{gb} GB")).unwrap_or_default()),
                ("Tags", tags),
                ("Created", stamp(text(thing, "created_at"))),
            ]);
            rows
        }
        "kubernetes_clusters" => vec![
            ("Version", show(&thing["version"])),
            ("Status", words(text(&thing["status"], "state"))),
            ("Region", show(&thing["region"])),
            ("Endpoint", show(&thing["endpoint"])),
            ("Node Pools", array(&thing["node_pools"]).iter().map(|p| format!("{} ({} × {})", show(&p["name"]), show(&p["count"]), show(&p["size"]))).collect::<Vec<_>>().join(", ")),
            ("Tags", tags),
            ("Created", stamp(text(thing, "created_at"))),
        ],
        "apps" => vec![
            ("Status", words(&text(&thing["active_deployment"], "phase").to_lowercase())),
            ("Address", show(&thing["live_url"])),
            ("Region", show(&thing["region"]["label"])),
            ("Active Deployment", show(&thing["active_deployment"]["cause"])),
            ("Updated", stamp(text(thing, "updated_at"))),
            ("Created", stamp(text(thing, "created_at"))),
        ],
        "projects" => vec![
            ("Description", show(&thing["description"])),
            ("Purpose", show(&thing["purpose"])),
            ("Environment", show(&thing["environment"])),
            ("Default Project", show(&thing["is_default"])),
            ("Created", stamp(text(thing, "created_at"))),
        ],
        _ => vec![("Time to Live", format!("{} s", show(&thing["ttl"])))],
    }
}

/// Checks the form of a new DNS record and turns it into a request.
fn new_record(form: &Value, kind: &str) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let name = text(form, "name").trim().to_owned();
    let mut data = text(form, "data").trim().to_owned();
    if name.is_empty() {
        errors.push(("name", "Enter a host name, or @ for the domain itself".to_owned()));
    }
    if data.is_empty() {
        errors.push(("data", "Enter a value".into()));
    } else if kind == "A" && data.parse::<std::net::Ipv4Addr>().is_err() {
        errors.push(("data", "Enter an IPv4 address such as 192.0.2.1".into()));
    } else if matches!(kind, "CNAME" | "MX" | "SRV") && data.contains('.') && !data.ends_with('.') {
        // Without the dot the service refuses a full host name.
        data.push('.');
    }
    let mut record = json!({"type": kind, "name": name, "data": data});
    let mut number = |field: &'static str, highest: u32, lowest: u32| match text(form, field).trim().parse::<u32>() {
        Ok(n) if (lowest..=highest).contains(&n) => record[field] = json!(n),
        _ => errors.push((field, format!("Enter a whole number from {lowest} to {highest}"))),
    };
    number("ttl", 2_147_483_647, 30);
    if matches!(kind, "MX" | "SRV") {
        number("priority", 65535, 0);
    }
    if kind == "SRV" {
        number("port", 65535, 0);
        number("weight", 65535, 0);
    }
    if errors.is_empty() { Ok(record) } else { Err(errors) }
}

impl DigitalOcean {
    fn api(&self) -> Result<Api, Fault> {
        let token = kit::setting(&self.preferences, "token", "DigitalOcean token", Some(TOKENS))?;
        Ok(Api::new("https://api.digitalocean.com/v2").signed("Authorization", "Bearer ", &token))
    }

    /// Every row at `path`, and whether some were left out.
    async fn all(&self, path: &str, key: &str, size: usize, most: usize) -> Result<(Vec<Value>, bool), Fault> {
        let (api, mut rows) = (self.api()?, vec![]);
        for page in 1..=most {
            let body = api.get(&format!("{path}?per_page={size}&page={page}")).await?;
            // An account without anything answers `null` for some lists.
            let part = array(&body[key]);
            rows.extend(part.iter().cloned());
            if part.is_empty() || text(&body["links"]["pages"], "next").is_empty() {
                return Ok((rows, false));
            }
        }
        Ok((rows, true))
    }

    async fn registry(&self) -> Result<Option<String>, Fault> {
        let api = self.api()?;
        let reply = kit::read(|| api.request(Method::GET, "/registry")).await?;
        // This is how an account without a registry answers.
        if reply.status == 404 {
            return Ok(None);
        }
        let name = show(&api.json(&api.accepted(reply)?)?["registry"]["name"]);
        Ok(Some(name).filter(|n| !n.is_empty()))
    }

    fn draw_kind(kind: &'static Kind, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let create = view.action(kind.create.0, "open", format!("{CONSOLE}{}", kind.create.1));
        let search = |thing: &Value| {
            let mut words = vec![name_of(kind, thing)];
            words.extend(["engine", "region", "description", "purpose", "live_url", "size_slug", "version"].iter().map(|f| show(&thing[*f])));
            words.extend(addresses(thing).into_iter().map(|(_, address)| address));
            words.extend(array(&thing["tags"]).iter().map(show));
            words.join(" ")
        };
        let window = kit::window(screen, array(&screen["rows"]), search);
        let mut rows = vec![];
        for thing in &window.rows {
            let (id, name) = (id_of(kind, thing), name_of(kind, thing));
            let console = format!("{CONSOLE}{}{}{}", kind.console.0, enc(&id), kind.console.1);
            let open = view.action("Open in DigitalOcean", "open", console);
            let details = |view: &mut View| view.action("Show Details", "push", json!({"name": "details", "kind": kind.command, "item": thing}));
            let mut actions = vec![open];
            let (subtitle, accessories, image) = match kind.key {
                "databases" => {
                    actions.insert(0, details(view));
                    for (title, field) in [("Copy Public Connection Address", "connection"), ("Copy Private Connection Address", "private_connection")] {
                        let uri = text(&thing[field], "uri");
                        if !uri.is_empty() {
                            actions.push(copy(view, title, uri, "Connection address copied"));
                        }
                    }
                    (format!("{} {}", show(&thing["engine"]), show(&thing["version"])), vec![note(show(&thing["region"])), state_tag(text(thing, "status"))], "coin")
                }
                "domains" => {
                    actions.insert(0, view.action("Show DNS Records", "push", json!({"name": "records", "domain": name})));
                    actions.push(view.action("Create DNS Record", "push", json!({"name": "record-form", "domain": name})));
                    actions.push(copy(view, "Copy Domain", &name, "Domain copied"));
                    (String::new(), vec![note(format!("TTL {}", show(&thing["ttl"])))], "globe")
                }
                "droplets" => {
                    let ips = addresses(thing);
                    actions.push(details(view));
                    for (label, address) in &ips {
                        actions.push(copy(view, &format!("Copy {label}"), address, "Address copied"));
                    }
                    let first = ips.first().map(|(_, a)| a.clone()).unwrap_or_default();
                    (first, vec![note(show(&thing["region"]["slug"])), state_tag(text(thing, "status"))], "raindrop")
                }
                "kubernetes_clusters" => {
                    let connect = format!("doctl kubernetes cluster kubeconfig save {id}");
                    actions.push(details(view));
                    actions.push(copy(view, "Copy Connect Command", &connect, "Command copied"));
                    (show(&thing["version"]), vec![note(show(&thing["region"])), state_tag(text(&thing["status"], "state"))], "box")
                }
                "apps" => {
                    let live = text(thing, "live_url");
                    actions.push(details(view));
                    if !live.is_empty() {
                        actions.push(view.action("Open App", "open", live));
                        actions.push(copy(view, "Copy App Address", live, "Address copied"));
                    }
                    actions.push(view.action("Show Deployments", "push", json!({"name": "deployments", "app": id, "title": name})));
                    actions.push(view.action("Show Environment Variables", "push", json!({"name": "variables", "title": name, "rows": variables(thing)})));
                    (live.to_owned(), vec![state_tag(text(&thing["active_deployment"], "phase"))], "rocket")
                }
                _ => {
                    actions.push(details(view));
                    let default = if thing["is_default"] == true { tag("Default", "blue") } else { Value::Null };
                    (show(&thing["description"]), vec![note(show(&thing["environment"])), default], "folder")
                }
            };
            if kind.key != "domains" {
                actions.push(copy(view, "Copy ID", &id, "ID copied"));
            }
            actions.extend([create.clone(), again.clone()]);
            rows.push(Row { id: &id, title: &name, subtitle: &subtitle, icon: icon(image, "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing(&format!("No {}", kind.title), "What your DigitalOcean account holds appears here.", &[create, again]));
        }
        Page::new(kind.title, window.list(&format!("Search {}", kind.title.to_lowercase()), rows, json!({})))
    }

    fn draw_details(screen: &Value, view: &mut View) -> Page {
        let Some(kind) = KINDS.iter().find(|k| k.command == text(screen, "kind")) else {
            return Page::new("Details", kit::detail("Go back and choose again.", &[], vec![]));
        };
        let item = &screen["item"];
        let console = format!("{CONSOLE}{}{}{}", kind.console.0, enc(&id_of(kind, item)), kind.console.1);
        let mut actions = vec![view.action("Open in DigitalOcean", "open", console)];
        for (title, field) in [("Copy Public Connection Address", "connection"), ("Copy Private Connection Address", "private_connection")] {
            let uri = text(&item[field], "uri");
            if !uri.is_empty() {
                actions.push(copy(view, title, uri, "Connection address copied"));
            }
        }
        for (label, address) in addresses(item) {
            actions.push(copy(view, &format!("Copy {label}"), &address, "Address copied"));
        }
        let name = name_of(kind, item);
        let hint = if kind.key == "databases" { "\n\nPasswords are hidden here. The copied address contains the password." } else { "" };
        Page::new(name.clone(), kit::detail(&format!("# {}{hint}", ui::escape_markdown(&name)), &facts(kind, item), actions))
    }

    fn draw_registry(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let registry = text(screen, "registry");
        let window = kit::window(screen, array(&screen["rows"]), |r| text(r, "name").to_owned());
        let mut rows = vec![];
        for repository in &window.rows {
            let name = text(repository, "name");
            let console = format!("{CONSOLE}/registry/{}", enc(name));
            let image = format!("registry.digitalocean.com/{registry}/{name}");
            let actions = vec![
                view.action("Show Tags", "push", json!({"name": "tags", "registry": registry, "repository": name})),
                view.action("Open in DigitalOcean", "open", console),
                copy(view, "Copy Image Address", &image, "Address copied"),
                again.clone(),
            ];
            let accessories = vec![note(format!("{} tags", show(&repository["tag_count"]))), note(stamp(text(&repository["latest_manifest"], "updated_at")))];
            rows.push(Row { id: name, title: name, subtitle: registry, icon: icon("box", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let (title, about) = match registry {
                "" => ("No Container Registry", "This account has no registry yet. Create one in the DigitalOcean console."),
                _ => ("No Repositories", "Images that you push to the registry appear here."),
            };
            let open = view.action("Open Container Registry", "open", format!("{CONSOLE}/registry"));
            rows.push(window.nothing(title, about, &[open, again]));
        }
        Page::new("Container Registry", window.list("Search repositories", rows, json!({})))
    }

    fn draw_tags(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let (registry, repository) = (text(screen, "registry"), text(screen, "repository"));
        let window = kit::window(screen, array(&screen["rows"]), |t| format!("{} {}", text(t, "tag"), text(t, "manifest_digest")));
        let mut rows = vec![];
        for item in &window.rows {
            let (name, digest) = (text(item, "tag"), text(item, "manifest_digest"));
            let actions = vec![
                copy(view, "Copy Tag", name, "Tag copied"),
                copy(view, "Copy Image Address", &format!("registry.digitalocean.com/{registry}/{repository}:{name}"), "Address copied"),
                copy(view, "Copy Digest", digest, "Digest copied"),
                again.clone(),
            ];
            let accessories = vec![note(item["compressed_size_bytes"].as_f64().map(kit::size).unwrap_or_default()), note(stamp(text(item, "updated_at")))];
            rows.push(Row { id: name, title: name, icon: icon("tag", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Tags", "This repository has no tags.", &[again]));
        }
        Page::new(repository, window.list("Search tags", rows, json!({})))
    }

    fn draw_records(screen: &Value, view: &mut View) -> Page {
        let domain = text(screen, "domain");
        let (again, add) = (refresh(view), view.action("Create DNS Record", "push", json!({"name": "record-form", "domain": domain})));
        kit::key(view, "n");
        let window = kit::window(screen, array(&screen["rows"]), |r| format!("{} {} {}", text(r, "type"), text(r, "name"), text(r, "data")));
        let mut rows = vec![];
        for record in &window.rows {
            let (kind, name, data) = (text(record, "type"), text(record, "name"), text(record, "data"));
            let host = if name == "@" { domain.to_owned() } else { format!("{name}.{domain}") };
            let actions = vec![
                copy(view, "Copy Value", data, "Value copied"),
                copy(view, "Copy Host Name", &host, "Host name copied"),
                view.action("Open in DigitalOcean", "open", format!("{CONSOLE}/networking/domains/{}", enc(domain))),
                add.clone(),
                again.clone(),
            ];
            let priority = if record["priority"].is_u64() { format!("Priority {}", record["priority"]) } else { String::new() };
            let accessories = vec![note(priority), note(format!("TTL {}", show(&record["ttl"]))), tag(kind, "blue")];
            rows.push(Row { id: &kit::id(&record["id"]), title: &host, subtitle: data, icon: icon("globe", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No DNS Records", "This domain has no records.", &[add, again]));
        }
        Page::new(domain, window.list("Search records", rows, json!({})))
    }

    fn draw_record_form(screen: &Value, view: &mut View) -> Page {
        let kind = Some(text(screen, "type")).filter(|k| RECORD_TYPES.contains(k)).unwrap_or("A");
        let change = view.callback("set", json!({"key": "type"}));
        let types: Vec<Value> = RECORD_TYPES.iter().map(|k| json!([k, k])).collect();
        let mut choice = kit::field("Dropdown", "type", "Type", screen, json!(kind), json!({"options": types, "actionId": change}));
        choice["props"]["defaultValue"] = json!(kind);
        let (label, example) = match kind {
            "A" => ("Address", "192.0.2.1"),
            "CNAME" => ("Alias Of", "example.com, or @"),
            "MX" => ("Mail Server", "mail.example.com"),
            "TXT" => ("Text", "v=spf1 -all"),
            _ => ("Target", "sip.example.com"),
        };
        let name_example = if kind == "SRV" { "_service._protocol" } else { "www, or @ for the domain itself" };
        let mut fields = vec![
            kit::describe("Domain", text(screen, "domain")),
            choice,
            kit::field("TextField", "name", "Host Name", screen, json!(""), json!({"placeholder": name_example, "required": true})),
            kit::field("TextField", "data", label, screen, json!(""), json!({"placeholder": example, "required": true})),
        ];
        let numbers: &[(&str, &str, &str)] = match kind {
            "MX" => &[("priority", "Priority", "10")],
            "SRV" => &[("priority", "Priority", "10"), ("port", "Port", "80"), ("weight", "Weight", "10")],
            _ => &[],
        };
        for (id, title, default) in numbers.iter().chain(&[("ttl", "Time to Live (seconds)", "1800")]) {
            fields.push(kit::field("TextField", id, title, screen, json!(default), json!({"required": true})));
        }
        let actions = vec![view.submit("Create DNS Record", "create-record", kind)];
        Page::new("Create DNS Record", kit::form(fields, actions))
    }

    fn draw_deployments(screen: &Value, view: &mut View) -> Page {
        let (again, app) = (refresh(view), text(screen, "app"));
        let window = kit::window(screen, array(&screen["rows"]), |d| format!("{} {}", text(d, "cause"), text(d, "phase")));
        let mut rows = vec![];
        for deployment in &window.rows {
            let id = text(deployment, "id");
            let actions = vec![
                view.action("Open in DigitalOcean", "open", format!("{CONSOLE}/apps/{}/deployments/{}", enc(app), enc(id))),
                copy(view, "Copy Deployment ID", id, "ID copied"),
                again.clone(),
            ];
            let accessories = vec![note(stamp(text(deployment, "created_at"))), state_tag(text(deployment, "phase"))];
            rows.push(Row { id, title: text(deployment, "cause"), subtitle: id, icon: icon("rocket", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Deployments", "This app was never deployed.", &[again]));
        }
        Page::new(format!("Deployments of {}", text(screen, "title")), window.list("Search deployments", rows, json!({})))
    }

    fn draw_variables(screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |v| format!("{} {}", text(v, "key"), text(v, "owner")));
        let mut rows = vec![];
        for (index, variable) in window.rows.iter().enumerate() {
            let (key, value) = (text(variable, "key"), text(variable, "value"));
            let mut actions = vec![copy(view, "Copy Name", key, "Name copied")];
            // DigitalOcean hands out secrets only in encrypted form.
            let hidden = if variable["secret"] == true {
                "Encrypted"
            } else {
                actions.insert(0, copy(view, "Copy Value", value, "Value copied"));
                "Value hidden"
            };
            let accessories = vec![note(words(&text(variable, "scope").to_lowercase())), note(hidden)];
            rows.push(Row { id: &index.to_string(), title: key, subtitle: text(variable, "owner"), icon: icon("key", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Environment Variables", "This app has no variables.", &[]));
        }
        Page::new(format!("Variables of {}", text(screen, "title")), window.list("Search variables", rows, json!({})))
    }
}

impl App for DigitalOcean {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (rows, cut) = match text(screen, "name") {
            "search-container-registry" => {
                let registry = self.registry().await?;
                screen["registry"] = json!(registry.clone().unwrap_or_default());
                match registry {
                    None => (vec![], false),
                    Some(name) => self.all(&format!("/registry/{}/repositoriesV2", kit::part(&name)?), "repositories", 100, PAGES).await?,
                }
            }
            "tags" => {
                let path = format!("/registry/{}/repositories/{}/tags", kit::part(text(screen, "registry"))?, kit::part(text(screen, "repository"))?);
                self.all(&path, "tags", 100, PAGES).await?
            }
            "records" => self.all(&format!("/domains/{}/records", kit::part(text(screen, "domain"))?), "domain_records", 200, PAGES).await?,
            "deployments" => {
                let path = format!("/apps/{}/deployments", kit::part(text(screen, "app"))?);
                let (mut rows, cut) = self.all(&path, "deployments", 30, 1).await?;
                // Each one repeats the whole description of the app.
                for row in &mut rows {
                    *row = json!({"id": row["id"], "cause": row["cause"], "phase": row["phase"], "created_at": row["created_at"]});
                }
                (rows, cut)
            }
            name => match KINDS.iter().find(|k| k.command == name) {
                Some(kind) => self.all(kind.path, kind.key, 100, PAGES).await?,
                None => return Ok(()),
            },
        };
        (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "search-container-registry" => Self::draw_registry(screen, view),
            "tags" => Self::draw_tags(screen, view),
            "records" => Self::draw_records(screen, view),
            "record-form" => Self::draw_record_form(screen, view),
            "deployments" => Self::draw_deployments(screen, view),
            "variables" => Self::draw_variables(screen, view),
            name => match KINDS.iter().find(|k| k.command == name) {
                Some(kind) => Self::draw_kind(kind, screen, view),
                None => Self::draw_details(screen, view),
            },
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "create-record" {
            return Ok(After::Redraw);
        }
        let kind = data.as_str().unwrap_or("A");
        let record = new_record(&payload["formValues"], kind).map_err(|errors| kit::invalid(screen, payload, &errors))?;
        kit::typed(screen, payload);
        let path = format!("/domains/{}/records", kit::part(text(screen, "domain"))?);
        let api = self.api()?;
        let reply = api.send_once(Method::POST, &path, Body::Json(record)).await?;
        if reply.status == 403 {
            return Err(Fault::setup("Token May Not Write", "Creating records needs a token with write access to domains. Enter one in the extension settings.", Some(TOKENS)));
        }
        api.accepted(reply)?;
        Ok(After::Done("DNS Record Created".into(), format!("{kind} {}", show(&payload["formValues"]["name"]))))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = DigitalOcean { command: command.to_owned(), preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_address_is_shown_without_its_password() {
        assert_eq!(masked("postgresql://doadmin:s3cret@db.example:25060/defaultdb?sslmode=require"), "postgresql://doadmin:hidden@db.example:25060/defaultdb?sslmode=require");
        assert_eq!(masked("rediss://db.example:25061"), "rediss://db.example:25061");
        assert_eq!((masked(""), masked("p:s3cret@db")).0, "");
        assert!(!masked("doadmin s3cret").contains("s3cret"));
    }

    #[test]
    fn addresses_come_public_first() {
        let droplet = json!({"networks": {
            "v4": [{"ip_address": "10.0.0.2", "type": "private"}, {"ip_address": "192.0.2.1", "type": "public"}, {"type": "public"}],
            "v6": [{"ip_address": "2001:db8::1", "type": "public"}],
        }});
        let labels: Vec<_> = addresses(&droplet).into_iter().map(|(label, address)| format!("{label} {address}")).collect();
        assert_eq!(labels, ["Public IPv4 192.0.2.1", "Public IPv6 2001:db8::1", "Private IPv4 10.0.0.2"]);
        assert!(addresses(&Value::Null).is_empty());
    }

    #[test]
    fn variables_name_their_component() {
        let app = json!({"spec": {
            "envs": [{"key": "A", "value": "1"}],
            "services": [{"name": "веб", "envs": [{"key": "B", "value": "EV[1:x]", "type": "SECRET"}]}, {"name": "empty"}],
            "workers": "nonsense",
        }});
        let found = variables(&app);
        assert_eq!(found.len(), 2);
        assert_eq!((&found[0]["owner"], &found[1]["owner"], &found[1]["secret"]), (&json!("Whole App"), &json!("веб"), &json!(true)));
    }

    #[test]
    fn a_record_form_is_checked() {
        let form = json!({"name": " www ", "data": "192.0.2.1", "ttl": "1800"});
        assert_eq!(new_record(&form, "A"), Ok(json!({"type": "A", "name": "www", "data": "192.0.2.1", "ttl": 1800})));
        let form = json!({"name": "@", "data": "mail.example.com", "ttl": "60", "priority": "10"});
        assert_eq!(new_record(&form, "MX").unwrap()["data"], "mail.example.com.");
        let form = json!({"name": "_sip._tcp", "data": "@", "ttl": "60", "priority": "10", "port": "5060", "weight": "0"});
        assert_eq!(new_record(&form, "SRV").unwrap()["port"], 5060);
        let wrong = |form: Value, kind| new_record(&form, kind).unwrap_err().into_iter().map(|(field, _)| field).collect::<Vec<_>>();
        assert_eq!(wrong(json!({}), "SRV"), ["name", "data", "ttl", "priority", "port", "weight"]);
        assert_eq!(wrong(json!({"name": "a", "data": "привет", "ttl": "1"}), "A"), ["data", "ttl"]);
    }
}
