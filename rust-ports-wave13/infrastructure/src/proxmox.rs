//! Proxmox VE: machines, storage and the list of servers.
//!
//! Certificates are always checked, also against those the operating system trusts, so a
//! server with its own certificate works once its root certificate is installed there.
use crate::{
    kit::{self, array, aside, copy, danger, note, refresh, show, size, tag, text, After, App, Fault, Page, Row, View},
    secret,
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const STORE: &str = "servers";
const FROM_SETTINGS: &str = "preferences";
const POLL: u64 = 5000;

/// Holds the token secret; never put one into a screen.
#[derive(Clone)]
struct Server {
    id: String,
    name: String,
    url: String,
    token: String,
    /// `None` if the saved secret cannot be read any more.
    secret: Option<String>,
}

fn address(raw: &str) -> Result<Url, &'static str> {
    let url = Url::parse(raw.trim()).map_err(|_| "Enter a full address, such as https://pve.local:8006")?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err("Enter a full address, such as https://pve.local:8006");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave user names and passwords out of the address");
    }
    Ok(url)
}

fn host_name(url: &str) -> String {
    address(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "Proxmox".into())
}

impl Server {
    fn from_settings(preferences: &Value) -> Option<Self> {
        let get = |key| text(preferences, key).trim().to_owned();
        let (url, token, secret) = (get("serverUrl"), get("tokenId"), get("tokenSecret"));
        if url.is_empty() || token.is_empty() || secret.is_empty() {
            return None;
        }
        Some(Self { id: FROM_SETTINGS.into(), name: host_name(&url), url, token, secret: Some(secret) })
    }

    fn from_store(saved: &Value) -> Self {
        let sealed = text(saved, "sealed");
        let secret = if sealed.is_empty() { saved["secret"].as_str().map(str::to_owned) } else { secret::unseal(sealed) };
        Self { id: text(saved, "id").into(), name: text(saved, "name").into(), url: text(saved, "url").into(), token: text(saved, "token").into(), secret }
    }

    fn to_store(&self) -> Value {
        let secret = self.secret.clone().unwrap_or_default();
        let mut saved = json!({"id": self.id, "name": self.name, "url": self.url, "token": self.token});
        match secret::seal(&secret) {
            Some(sealed) => saved["sealed"] = json!(sealed),
            // No encryption for the current user here; the store is a private file.
            None => saved["secret"] = json!(secret),
        }
        saved
    }

    fn request(&self, method: Method, path: &str) -> Result<web::Request, Fault> {
        let secret = self.secret.as_deref().ok_or("The saved token secret cannot be read. Edit the server and enter it again.")?;
        let url = address(&self.url)?.join(path).map_err(|_| "Invalid server address")?;
        let login = format!("PVEAPIToken={}={secret}", self.token);
        if login.chars().any(|c| c.is_control() || !c.is_ascii()) {
            return Err("The token contains characters that cannot be sent".into());
        }
        let request = web::Request::new(method, url).header("Authorization", login).timeout(10);
        Ok(if self.url.trim().to_lowercase().starts_with("http://") { request.allow_http() } else { request })
    }

    fn explain(&self, error: String) -> Fault {
        if !error.starts_with("Could not reach") {
            return error.into();
        }
        let certificate = if self.url.trim().to_lowercase().starts_with("http://") {
            ""
        } else {
            " If it uses its own certificate, add its root certificate (pve-root-ca.pem) to the trusted certificates of this computer."
        };
        format!("Could not reach the server. Check the address and that it is running.{certificate}").into()
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.request(Method::GET, path)?;
        let request = || self.request(Method::GET, path).unwrap_or_else(|_| web::Request::get(""));
        let reply = kit::read(request).await.map_err(|e| self.explain(e))?;
        Ok(checked(reply)?["data"].take())
    }

    /// Sent once, never repeated.
    async fn post(&self, path: &str) -> Result<(), Fault> {
        checked(kit::write(self.request(Method::POST, path)?).await?).map(|_| ())
    }

    fn brief(&self) -> Value {
        json!({"id": self.id, "name": self.name, "url": self.url})
    }
}

fn checked(reply: web::Reply) -> Result<Value, Fault> {
    if reply.status == 401 {
        return Err("The server refused the API token. Check its ID and secret.".into());
    }
    let body = reply.json();
    let said = body.as_ref().map(|b| show(&b["message"])).unwrap_or_default();
    if reply.status == 403 {
        return Err(format!("The API token lacks a permission for this. {said}").trim().to_owned().into());
    }
    if !reply.ok() && !said.is_empty() {
        return Err(said.into());
    }
    reply.success()?;
    Ok(body?)
}

struct Proxmox {
    preferences: Value,
    command: String,
}

/// The rows of every server and what went wrong with the others.
fn merge(results: Vec<(Server, Result<Value, Fault>)>) -> (Vec<Value>, Vec<Value>) {
    let (mut rows, mut failed) = (vec![], vec![]);
    for (server, result) in results {
        match result {
            Ok(data) => rows.extend(array(&data).iter().map(|r| {
                let mut row = r.clone();
                row["server"] = server.brief();
                row
            })),
            Err(fault) => failed.push(json!({"server": server.brief(), "message": fault.message})),
        }
    }
    (rows, failed)
}

fn percent(part: f64) -> String {
    format!("{:.1}%", part.clamp(0.0, 1.0) * 100.0)
}

fn uptime(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} h {minutes} min"),
        _ => format!("{days} d {hours} h"),
    }
}

/// API verb, action title, message once accepted, and what the user should know first.
const VM_ACTIONS: [(&str, &str, &str, &str); 6] = [
    ("start", "Start", "Start Requested", ""),
    ("resume", "Resume", "Resume Requested", "It continues where it was paused."),
    ("shutdown", "Shut Down", "Shutdown Requested", "The guest system is asked to shut down."),
    ("reboot", "Reboot", "Reboot Requested", "The guest system is restarted."),
    ("suspend", "Pause", "Pause Requested", "It stops responding until it is resumed."),
    ("stop", "Stop", "Stop Requested", "This cuts the power. Unsaved data in the guest is lost."),
];

fn vm_actions(vm: &Value) -> Vec<&'static str> {
    match text(vm, "status") {
        "paused" => vec!["resume", "shutdown", "reboot", "stop"],
        "running" if vm["type"] == "qemu" => vec!["shutdown", "reboot", "suspend", "stop"],
        "running" => vec!["shutdown", "reboot", "stop"],
        "stopped" => vec!["start"],
        _ => vec![],
    }
}

fn status_color(status: &str) -> &'static str {
    match status {
        "running" | "available" => "green",
        "paused" => "yellow",
        "stopped" => "red",
        _ => "orange",
    }
}

impl Proxmox {
    async fn servers(&self, ctx: &ExtensionContext) -> Result<Vec<Server>, Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        let mut servers: Vec<Server> = Server::from_settings(&self.preferences).into_iter().collect();
        servers.extend(array(&store["list"]).iter().map(Server::from_store));
        Ok(servers)
    }

    async fn server(&self, ctx: &ExtensionContext, id: &Value) -> Result<Server, Fault> {
        self.servers(ctx).await?.into_iter().find(|s| *id == s.id).ok_or_else(|| "This server was removed".into())
    }

    fn draw_vms(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let wanted = text(screen, "type");
        let mut vms: Vec<&Value> = array(&screen["rows"]).iter().filter(|v| wanted.is_empty() || v["type"] == wanted).collect();
        vms.sort_by_key(|v| (v["status"] != "running", text(v, "name").to_lowercase(), v["vmid"].as_u64()));
        let mut children = failed_rows(screen, view, &again);
        for vm in vms {
            let (server, kind, status) = (&vm["server"], text(vm, "type"), text(vm, "status"));
            let vmid = kit::id(&vm["vmid"]);
            let name = if text(vm, "name").is_empty() { format!("{kind} {vmid}") } else { text(vm, "name").into() };
            let mut actions = vec![];
            for verb in vm_actions(vm) {
                let Some((_, title, _, _)) = VM_ACTIONS.iter().find(|a| a.0 == verb) else { continue };
                let data = json!({"action": verb, "server": server, "type": kind, "vmid": vm["vmid"], "node": vm["node"], "vmName": name});
                actions.push(if verb == "stop" { danger(view, title, "vm", data) } else { view.action(title, "vm", data) });
            }
            if let Ok(mut url) = address(text(server, "url")) {
                url.set_fragment(Some(&format!("v1:0:={kind}/{vmid}")));
                actions.push(view.action("Open Dashboard", "open", url.as_str()));
            }
            actions.push(copy(view, "Copy ID", &vmid, "ID copied"));
            actions.push(again.clone());
            let mut item = Row {
                id: &format!("{}/{kind}/{vmid}", text(server, "id")),
                title: &name,
                subtitle: &vmid,
                accessories: vec![tag(kit::title_case(status), status_color(status))],
                keywords: vec![vmid.clone(), text(vm, "node").into(), text(server, "name").into(), show(&vm["tags"])],
                actions,
                ..Row::default()
            }
            .build();
            let number = |key: &str| vm[key].as_f64().unwrap_or(0.0);
            let on = matches!(status, "running" | "paused");
            let cores = format!("{} cores", show(&vm["maxcpu"]));
            // Proxmox does not know how much of a virtual disk a qemu guest uses.
            let disk = if on && kind == "lxc" { format!("{} of {}", size(number("disk")), size(number("maxdisk"))) } else { size(number("maxdisk")) };
            let live = |value: String| if on { value } else { String::new() };
            aside(&mut item, "", &[
                ("ID", vmid.clone()),
                ("Type", if kind == "lxc" { "Container".into() } else { "Virtual machine".into() }),
                ("Server", show(&server["name"])),
                ("Node", show(&vm["node"])),
                ("Status", kit::title_case(status)),
                ("CPU", if on { format!("{} of {cores}", percent(number("cpu"))) } else { cores }),
                ("Memory", if on { format!("{} of {}", size(number("mem")), size(number("maxmem"))) } else { size(number("maxmem")) }),
                ("Disk", disk),
                ("Uptime", live(uptime(vm["uptime"].as_u64().unwrap_or(0)))),
                ("Disk read", live(size(number("diskread")))),
                ("Disk written", live(size(number("diskwrite")))),
                ("Received", live(size(number("netin")))),
                ("Sent", live(size(number("netout")))),
            ]);
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "No Machines", "The token sees no virtual machines or containers.", &[again]));
        }
        let dropdown = kit::choice(view, "Type", "type", wanted, false, &[("", "All Types"), ("qemu", "Virtual Machines"), ("lxc", "Containers")]);
        let mut page = Page::new("Machines", kit::list(children, json!({"isShowingDetail": any, "searchBarAccessory": dropdown})));
        page.poll = Some(POLL);
        page
    }

    fn draw_storage(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children = failed_rows(screen, view, &again);
        for s in array(&screen["rows"]) {
            let (server, name, node, status) = (&s["server"], text(s, "storage"), text(s, "node"), text(s, "status"));
            let to = |screen: &str| json!({"name": screen, "server": server, "node": node, "storage": name, "row": s});
            let actions = vec![
                view.action("Show Content", "push", to("content")),
                view.action("Show Details", "push", to("storage-status")),
                view.action("Open Dashboard", "open", text(server, "url")),
                again.clone(),
            ];
            let mut item = Row {
                id: &format!("{}/{node}/{name}", text(server, "id")),
                title: name,
                subtitle: node,
                accessories: vec![tag(kit::title_case(status), status_color(status))],
                keywords: vec![text(server, "name").into(), text(s, "plugintype").into()],
                actions,
                ..Row::default()
            }
            .build();
            aside(&mut item, "", &storage_rows(s));
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "No Storage", "The token sees no storage.", &[again]));
        }
        let mut page = Page::new("Storage", kit::list(children, json!({"isShowingDetail": any})));
        page.poll = Some(POLL);
        page
    }

    fn draw_servers(screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add Server", "push", json!({"name": "server-form"}));
        kit::key(view, "n");
        let settings = view.action("Open Settings", "settings", Value::Null);
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .map(|s| {
                let fixed = s["id"] == FROM_SETTINGS;
                let mut actions = vec![];
                if fixed {
                    actions.push(settings.clone());
                } else {
                    actions.push(view.action("Edit Server", "push", json!({"name": "server-form", "server": s})));
                }
                actions.push(view.action("Check Connection", "check", s.clone()));
                actions.push(add.clone());
                actions.push(view.action("Open Dashboard", "open", text(s, "url")));
                if !fixed {
                    actions.push(danger(view, "Remove Server", "server-remove", s.clone()));
                }
                Row {
                    id: text(s, "id"),
                    title: text(s, "name"),
                    subtitle: text(s, "url"),
                    accessories: vec![tag(if fixed { "From Settings" } else { "" }, "blue")],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Servers", "Add a server here, or enter one in the extension settings.", &[add, settings]));
        }
        Page::new("Proxmox Servers", kit::list(children, json!({})))
    }

    fn draw_server_form(screen: &Value, view: &mut View) -> Page {
        let server = &screen["server"];
        let edit = server.is_object();
        let title = if edit { "Edit Server" } else { "Add Server" };
        let send = view.submit(if edit { "Save Server" } else { "Add Server" }, "server-save", Value::Null);
        let secret = if edit { "Leave empty to keep the saved secret." } else { "Proxmox shows it once, when the token is created." };
        let fields = vec![
            kit::field("TextField", "url", "Server URL", screen, json!(text(server, "url")), json!({"placeholder": "https://pve.local:8006", "required": true})),
            kit::field("TextField", "token", "Token ID", screen, json!(text(server, "token")), json!({"placeholder": "root@pam!tezbar", "required": true})),
            kit::field("PasswordField", "tokenSecret", "Token Secret", screen, json!(""), json!({"info": secret, "required": !edit})),
            kit::field("TextField", "title", "Name", screen, json!(text(server, "name")), json!({"placeholder": "Optional; the host name otherwise"})),
        ];
        Page::new(title, kit::form(fields, vec![send]))
    }

    /// Checks the server with a harmless request; the user may save it anyway.
    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let (url, token) = (text(form, "url").trim().to_owned(), text(form, "token").trim().to_owned());
        let mut secret = Some(text(form, "tokenSecret").trim().to_owned()).filter(|s| !s.is_empty());
        let old = screen["server"]["id"].as_str().map(str::to_owned);
        if secret.is_none() {
            if let Some(id) = &old {
                secret = self.server(ctx, &json!(id)).await?.secret;
            }
        }
        let mut errors = vec![];
        if let Err(error) = address(&url) {
            errors.push(("url", error.to_owned()));
        }
        if token.is_empty() {
            errors.push(("token", "Enter the token ID".into()));
        }
        if secret.is_none() {
            errors.push(("tokenSecret", "Enter the token secret".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let title = ui::clean_line(text(form, "title"), 100);
        let id = old.clone().unwrap_or_else(|| format!("s{}", chrono::Utc::now().timestamp_micros()));
        let server = Server { id, name: if title.is_empty() { host_name(&url) } else { title }, url, token, secret };
        if let Err(fault) = server.get("api2/json/version").await {
            let title = format!("{} did not accept the connection. Save it anyway?", server.name);
            if !kit::confirm(ctx, &title, &fault.message, "Save Anyway").await? {
                return Ok(After::Stay);
            }
        }
        let (saved, name) = (server.to_store(), server.name.clone());
        let edit = old.is_some();
        sdk::update_store(ctx, STORE, move |store| {
            let mut list = array(&store["list"]).to_vec();
            match list.iter_mut().find(|s| s["id"] == saved["id"]) {
                Some(place) => *place = saved,
                None if edit => return Err("This server was removed".into()),
                None => list.push(saved),
            }
            store["list"] = json!(list);
            Ok(())
        })
        .await?;
        Ok(After::Done(if edit { "Server Saved" } else { "Server Added" }.into(), name))
    }
}

fn storage_rows(s: &Value) -> [(&'static str, String); 8] {
    let number = |key: &str| s[key].as_f64().unwrap_or(0.0);
    let used = if number("maxdisk") > 0.0 {
        format!("{} of {} ({})", size(number("disk")), size(number("maxdisk")), percent(number("disk") / number("maxdisk")))
    } else {
        String::new()
    };
    let mut content: Vec<&str> = text(s, "content").split(',').map(str::trim).filter(|c| !c.is_empty()).collect();
    content.sort_unstable();
    [
        ("Name", show(&s["storage"])),
        ("Server", show(&s["server"]["name"])),
        ("Node", show(&s["node"])),
        ("Status", kit::title_case(text(s, "status"))),
        ("Type", show(&s["plugintype"])),
        ("Used", used),
        ("Shared", if s["shared"] == 1 || s["shared"] == true { "Yes".into() } else { "No".into() }),
        ("Content", content.join(", ")),
    ]
}

fn failed_rows(screen: &Value, view: &mut View, again: &str) -> Vec<Value> {
    array(&screen["failed"])
        .iter()
        .map(|f| {
            let server = &f["server"];
            let actions = vec![
                again.to_owned(),
                view.action("Manage Servers", "push", json!({"name": "servers"})),
                view.action("Open Dashboard", "open", text(server, "url")),
            ];
            let mut item = Row {
                id: &format!("failed-{}", text(server, "id")),
                title: &format!("{} did not answer", text(server, "name")),
                subtitle: text(f, "message"),
                icon: kit::icon("warning", "red"),
                actions,
                ..Row::default()
            }
            .build();
            aside(&mut item, &ui::escape_markdown(text(f, "message")), &[("Server", show(&server["name"])), ("Address", show(&server["url"]))]);
            item
        })
        .collect()
}

impl App for Proxmox {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": match self.command.as_str() { "storage" => "storage", "manage-servers" => "servers", _ => "vms" }, "type": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            name @ ("vms" | "storage") => {
                let path = format!("api2/json/cluster/resources?type={}", if name == "vms" { "vm" } else { "storage" });
                let servers = self.servers(ctx).await?;
                if servers.is_empty() {
                    return Err(Fault::setup("Connect a Proxmox Server", "Enter the address and API token of a server in the extension settings, or add one with the Manage Servers command.", None));
                }
                let results = kit::fan_out(servers, 8, |server| {
                    let path = path.clone();
                    async move {
                        let result = server.get(&path).await;
                        (server, result)
                    }
                })
                .await;
                let (rows, failed) = merge(results);
                // Templates cannot be started, so they are left out.
                screen["rows"] = rows.into_iter().filter(|r| r["template"] != 1).collect();
                screen["failed"] = json!(failed);
            }
            "servers" => {
                let servers = self.servers(ctx).await?;
                screen["rows"] = servers
                    .iter()
                    .map(|s| {
                        let mut row = s.brief();
                        row["token"] = json!(s.token);
                        row
                    })
                    .collect();
            }
            "storage-status" | "content" => {
                let server = self.server(ctx, &screen["server"]["id"]).await?;
                let tail = if screen["name"] == "content" { "content" } else { "status" };
                let path = format!("api2/json/nodes/{}/storage/{}/{tail}", enc(text(screen, "node")), enc(text(screen, "storage")));
                screen["data"] = server.get(&path).await?;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "storage" => Self::draw_storage(screen, view),
            "servers" => Self::draw_servers(screen, view),
            "server-form" => Self::draw_server_form(screen, view),
            "storage-status" => {
                let data = &screen["data"];
                let bytes = |key: &str| data[key].as_f64().map(size).unwrap_or_default();
                let flag = |key: &str| if data[key] == 1 { "Yes".into() } else { "No".to_owned() };
                let mut rows = storage_rows(&screen["row"]).to_vec();
                rows.retain(|(name, _)| *name != "Used");
                rows.extend([("Total", bytes("total")), ("Used", bytes("used")), ("Available", bytes("avail")), ("Active", flag("active")), ("Enabled", flag("enabled"))]);
                let actions = vec![
                    view.action("Show Content", "push", json!({"name": "content", "server": screen["server"], "node": screen["node"], "storage": screen["storage"], "row": screen["row"]})),
                    refresh(view),
                ];
                let markdown = format!("# {}", ui::escape_markdown(text(screen, "storage")));
                Page::new(text(screen, "storage"), kit::detail(&markdown, &rows, actions))
            }
            "content" => {
                let again = refresh(view);
                let mut children: Vec<Value> = array(&screen["data"])
                    .iter()
                    .take(2000)
                    .map(|v| {
                        let volume = text(v, "volid");
                        let name = if text(v, "name").is_empty() { volume } else { text(v, "name") };
                        let bytes = |key: &str| v[key].as_f64().map(size).unwrap_or_default();
                        let made = v["ctime"].as_i64().and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|t| kit::stamp(&t.to_rfc3339())).unwrap_or_default();
                        let actions = vec![copy(view, "Copy Volume ID", volume, "Volume ID copied"), again.clone()];
                        let mut item = Row { id: volume, title: name, accessories: vec![note(bytes("size"))], keywords: vec![text(v, "content").into()], actions, ..Row::default() }.build();
                        aside(&mut item, "", &[
                            ("Name", name.into()),
                            ("Notes", show(&v["notes"])),
                            ("Content", show(&v["content"])),
                            ("Format", show(&v["format"])),
                            ("Size", bytes("size")),
                            ("Machine", kit::id(&v["vmid"])),
                            ("Created", made),
                        ]);
                        item
                    })
                    .collect();
                let any = !children.is_empty();
                if !any {
                    children.push(ui::empty("List.EmptyView", "Nothing Stored Here", "This storage has no visible content.", &[again]));
                }
                Page::new(format!("Content of {}", text(screen, "storage")), kit::list(children, json!({"isShowingDetail": any})))
            }
            _ => Self::draw_vms(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "vm" => {
                let action = text(&data, "action");
                let &(_, title, done, about) = VM_ACTIONS.iter().find(|a| a.0 == action).ok_or("Unknown action")?;
                let (kind, vmid) = (text(&data, "type"), data["vmid"].as_u64().ok_or("Unknown machine")?);
                if !matches!(kind, "qemu" | "lxc") {
                    return Err("Unknown machine type".into());
                }
                let server = self.server(ctx, &data["server"]["id"]).await?;
                let name = format!("{} ({vmid}) on {}", text(&data, "vmName"), server.name);
                // Starting harms nothing; everything else interrupts someone's work.
                if action != "start" && !kit::confirm(ctx, &format!("{title} {name}?"), about, title).await? {
                    return Ok(After::Stay);
                }
                server.post(&format!("api2/json/nodes/{}/{kind}/{vmid}/status/{action}", enc(text(&data, "node")))).await?;
                Ok(After::Changed(done.into(), name))
            }
            "check" => {
                let server = self.server(ctx, &data["id"]).await?;
                let version = server.get("api2/json/version").await?;
                Ok(After::Said("Connected".into(), format!("{} runs Proxmox VE {}", server.name, show(&version["version"]))))
            }
            "server-save" => self.save(ctx, payload, screen).await,
            "server-remove" => {
                let name = text(&data, "name").to_owned();
                let message = format!("{}\n\nOnly the entry in this extension is removed.", text(&data, "url"));
                if !kit::confirm(ctx, &format!("Remove {name}?"), &message, "Remove").await? {
                    return Ok(After::Stay);
                }
                sdk::update_store(ctx, STORE, move |store| {
                    let mut list = array(&store["list"]).to_vec();
                    list.retain(|s| s["id"] != data["id"]);
                    store["list"] = json!(list);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Server Removed".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Proxmox { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        assert!(address("https://pve.local:8006").is_ok() && address(" http://10.0.0.2:8006/ ").is_ok());
        for bad in ["", "pve.local", "ftp://pve", "https://root:pw@pve", "привет"] {
            assert!(address(bad).is_err(), "{bad}");
        }
        assert_eq!(host_name("https://pve.local:8006"), "pve.local");
    }

    #[test]
    fn only_fitting_actions_are_offered() {
        assert_eq!(vm_actions(&json!({"status": "stopped", "type": "lxc"})), ["start"]);
        assert!(!vm_actions(&json!({"status": "running", "type": "lxc"})).contains(&"suspend"));
        assert!(vm_actions(&json!({"status": "running", "type": "qemu"})).contains(&"suspend"));
        assert!(vm_actions(&json!({"status": "unknown"})).is_empty());
        for verb in ["start", "resume", "shutdown", "reboot", "suspend", "stop"] {
            assert!(VM_ACTIONS.iter().any(|a| a.0 == verb));
        }
    }

    #[test]
    fn a_saved_server_keeps_its_secret_to_itself() {
        let server = Server { id: "1".into(), name: "n".into(), url: "https://a".into(), token: "t".into(), secret: Some("s3cret".into()) };
        assert!(!server.brief().to_string().contains("s3cret"));
        let saved = server.to_store();
        assert_eq!(cfg!(windows), !saved.to_string().contains("s3cret"));
        assert_eq!(Server::from_store(&saved).secret.as_deref(), Some("s3cret"));
    }

    #[test]
    fn times_and_shares_read_well() {
        assert_eq!(uptime(59), "0 min");
        assert_eq!(uptime(3660), "1 h 1 min");
        assert_eq!(uptime(90_000), "1 d 1 h");
        assert_eq!(percent(0.256), "25.6%");
        assert_eq!(percent(7.0), "100.0%");
    }
}
