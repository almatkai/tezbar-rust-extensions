//! Laravel Forge: servers, sites, deployments, logs and services.
mod api;
pub mod deploys;

use crate::kit::{self, array, copy, danger, note, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use api::{accounts, server_path, site_path, Account, SITE};
use serde_json::{json, Value};
use std::net::IpAddr;
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SHOWN: usize = 300_000;

/// Service key, name, and what Forge can do with it. There is no "start": a stopped service
/// comes back with a restart.
const SERVICES: [(&str, &str, &[&str]); 4] = [
    ("database", "Database", &["reboot", "stop"]),
    ("nginx", "Nginx", &["reboot", "stop"]),
    ("php", "PHP", &["reboot", "reload"]),
    ("redis", "Redis", &["reboot"]),
];

const FILES: [(&str, &str, &str); 5] = [
    ("environment", "Environment File", "Show .env File"),
    ("nginx", "Nginx Configuration", "Show Nginx Configuration"),
    ("logs/application", "Application Log", "Show Application Log"),
    ("logs/nginx-error", "Nginx Error Log", "Show Nginx Error Log"),
    ("logs/nginx-access", "Nginx Access Log", "Show Nginx Access Log"),
];

struct Forge {
    accounts: Result<Vec<Account>, Fault>,
}

/// An address for the system's SSH client. Built only from parts that cannot carry options.
fn ssh(user: &str, server: &Value) -> Option<String> {
    let ip: IpAddr = text(server, "ip").parse().ok()?;
    let fine = !user.is_empty() && !user.starts_with('-') && user.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    let host = if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() };
    let port = server["port"].as_u64().filter(|p| *p != 22 && *p <= 65_535).map(|p| format!(":{p}")).unwrap_or_default();
    fine.then(|| format!("ssh://{user}@{host}{port}"))
}

fn host(site: &Value) -> Option<String> {
    let name = text(site, "name");
    let url = url::Url::parse(&format!("http://{name}")).ok()?;
    (name.contains('.') && url.host_str() == Some(name.to_lowercase().as_str())).then(|| url.into())
}

fn site_url(server: &Value, site: &Value) -> String {
    format!("{SITE}/servers/{}/sites/{}", enc(text(server, "id")), enc(text(site, "id")))
}

fn status_color(status: &str) -> &'static str {
    match status {
        "finished" | "deployed" => "green",
        s if s.contains("fail") || s == "cancelled" => "red",
        "deploying" | "pending" | "queued" => "purple",
        _ => "blue",
    }
}

fn took(run: &Value) -> String {
    match (kit::when(text(run, "started_at")), kit::when(text(run, "ended_at"))) {
        (Some(from), Some(to)) => {
            let seconds = (to - from).num_seconds().max(0);
            if seconds < 60 { format!("{seconds} s") } else { format!("{} min {} s", seconds / 60, seconds % 60) }
        }
        _ => String::new(),
    }
}

/// The end of a long log, which is the part people look for.
fn tail(text: &str, max: usize) -> (&str, bool) {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    (&text[start..], start > 0)
}

/// Which services path and body perform `action`.
fn service_call(server: &Value, service: &str, action: &str) -> Result<(String, Value), Fault> {
    let slug = match service {
        "database" => match text(server, "database") {
            "" => return Err("This server has no database".into()),
            kind if kind.starts_with("postgres") => "postgres",
            _ => "mysql",
        },
        other => other,
    };
    let mut body = json!({"action": action});
    if service == "php" {
        // Each PHP version has its own pool, so Forge must be told which one.
        if text(server, "php").is_empty() {
            return Err("Forge did not say which PHP version this server uses".into());
        }
        body["version"] = server["php"].clone();
    }
    Ok((format!("{}/services/{slug}/actions", server_path(server)), body))
}

impl Forge {
    fn account(&self, server: &Value) -> Result<Account, Fault> {
        let number = server["account"].as_u64();
        self.accounts.clone()?.into_iter().find(|a| Some(a.number) == number).ok_or_else(|| "This account was removed from the settings".into())
    }

    async fn load_servers(&self, screen: &mut Value) -> Result<(), Fault> {
        let accounts = self.accounts.clone()?;
        let results = kit::fan_out(accounts, 2, |account| async move {
            let (servers, names) = tokio::join!(account.servers(), account.keywords());
            servers.map(|mut servers| {
                for server in &mut servers {
                    server["sites"] = json!(names.get(text(server, "id")).cloned().unwrap_or_default());
                }
                servers
            })
        })
        .await;
        let (mut rows, mut fault) = (vec![], None);
        for result in results {
            match result {
                Ok(servers) => rows.extend(servers),
                Err(error) => fault = Some(error),
            }
        }
        // One broken account must not hide the other, but it must be visible.
        screen["failed"] = fault.as_ref().map(|f| f.message.clone()).into();
        if let Some(fault) = fault.filter(|_| rows.is_empty()) {
            return Err(fault);
        }
        rows.sort_by_key(|s| text(s, "name").to_lowercase());
        screen["rows"] = json!(rows);
        Ok(())
    }

    /// Confirmation, one request, message.
    async fn command(&self, ctx: &ExtensionContext, server: &Value, path: &str, body: Value, ask: (String, &str, &str), done: &str) -> Result<After, Fault> {
        let account = self.account(server)?;
        let (question, about, button) = ask;
        if !kit::confirm(ctx, &question, about, button).await? {
            return Ok(After::Stay);
        }
        account.post(path, body).await?;
        Ok(After::Changed(done.into(), text(server, "name").into()))
    }
}

fn server_actions(view: &mut View, server: &Value) -> Vec<String> {
    let mut actions = vec![view.action("Open on Forge", "open", format!("{SITE}/servers/{}", enc(text(server, "id"))))];
    if let Some(url) = ssh(text(server, "user"), server) {
        actions.push(view.action("Open SSH Connection", "ssh", url.as_str()));
        actions.push(copy(view, "Copy SSH Address", &url, "SSH address copied"));
    }
    actions.push(danger(view, "Reboot Server", "reboot", server.clone()));
    if !text(server, "ip").is_empty() {
        actions.push(copy(view, "Copy IP Address", text(server, "ip"), "IP address copied"));
    }
    actions.push(copy(view, "Copy Server ID", text(server, "id"), "Server ID copied"));
    actions
}

fn draw_servers(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let clear = view.action("Clear Cached Forge Data", "forget", Value::Null);
    let mut children = vec![];
    if let Some(message) = screen["failed"].as_str() {
        let settings = view.action("Open Settings", "settings", Value::Null);
        let row = Row {
            id: "failed",
            title: "One account could not be read",
            subtitle: message,
            icon: kit::icon("warning", "orange"),
            actions: vec![settings, again.clone()],
            ..Row::default()
        };
        children.push(row.build());
    }
    for server in array(&screen["rows"]) {
        let sites: Vec<String> = array(&server["sites"]).iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        let mut actions = vec![view.action("Show Server", "push", json!({"name": "server", "server": server}))];
        actions.extend(server_actions(view, server));
        actions.push(clear.clone());
        actions.push(again.clone());
        let row = Row {
            id: &format!("{}-{}", server["account"], text(server, "id")),
            title: text(server, "name"),
            subtitle: &sites.iter().take(4).cloned().collect::<Vec<_>>().join(", "),
            accessories: vec![note(show(&server["provider"])), note(text(server, "ip"))],
            keywords: sites.iter().cloned().chain([text(server, "ip").into(), text(server, "id").into()]).take(300).collect(),
            actions,
            ..Row::default()
        };
        children.push(row.build());
    }
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Servers", "This token sees no servers on Forge.", &[clear, again]));
    }
    Page::new("Forge Servers", kit::list(children, json!({"searchBarPlaceholder": "Search servers and their sites"})))
}

fn line(id: &str, title: &str, about: &str, actions: Vec<String>) -> Value {
    Row { id, title, accessories: vec![note(ui::clean_line(about, 200))], actions, ..Row::default() }.build()
}

fn draw_server(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let server = &screen["server"];
    let name = text(server, "name");
    let mut sites: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|site| {
            let mut actions = vec![view.action("Show Site", "push", json!({"name": "site", "server": server, "site": site}))];
            actions.push(view.action("Open on Forge", "open", site_url(server, site)));
            if !text(site, "repo").is_empty() {
                actions.push(view.action("Deploy Now", "deploy", json!({"server": server, "site": site})));
            }
            if let Some(url) = host(site) {
                actions.push(view.action("Open Site", "open", url));
            }
            actions.push(again.clone());
            let status = text(site, "status");
            Row {
                id: &format!("site-{}", text(site, "id")),
                title: text(site, "name"),
                subtitle: text(site, "branch"),
                accessories: vec![tag(kit::title_case(status), status_color(status))],
                keywords: array(&site["aliases"]).iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if sites.is_empty() {
        sites.push(line("no-sites", "No sites on this server", "", vec![again.clone()]));
    }
    let mut common = vec![];
    let open = view.action("Open on Forge", "open", format!("{SITE}/servers/{}", enc(text(server, "id"))));
    common.push(line("open", "Open on Laravel Forge", "", vec![open]));
    let user = text(server, "user");
    if let Some(url) = ssh(user, server) {
        let actions = vec![view.action("Open SSH Connection", "ssh", url.as_str()), copy(view, "Copy SSH Address", &url, "SSH address copied")];
        common.push(line("ssh", &format!("SSH as {user}"), &url, actions));
    }
    for (id, title, value) in [("ip", "IP Address", text(server, "ip")), ("id", "Forge ID", text(server, "id")), ("php-version", "PHP Version", text(server, "php"))] {
        if !value.is_empty() {
            let action = copy(view, &format!("Copy {title}"), value, "Copied");
            common.push(line(id, title, value, vec![action]));
        }
    }
    let events = view.action("Show Events", "push", json!({"name": "events", "server": server}));
    common.push(line("events", "Server Events", "What Forge did on this server", vec![events]));
    let mut services = vec![];
    let reboot = danger(view, "Reboot Server", "reboot", server.clone());
    services.push(line("reboot", "Reboot Server", "Asks first", vec![reboot]));
    for (key, label, actions) in SERVICES {
        let ids = actions
            .iter()
            .map(|action| {
                let word = if *action == "reboot" { "Restart".into() } else { kit::title_case(action) };
                let data = json!({"server": server, "service": key, "action": action});
                let title = format!("{word} {label}");
                if *action == "stop" { danger(view, &title, "service", data) } else { view.action(&title, "service", data) }
            })
            .collect();
        let about = if key == "database" { text(server, "database") } else { "" };
        services.push(line(key, label, about, ids));
    }
    let children = vec![ui::section("Sites", sites), ui::section("Server", common), ui::section("Services", services)];
    Page::new(name, kit::list(children, json!({"searchBarPlaceholder": "Search sites and commands"})))
}

fn draw_site(screen: &Value, view: &mut View) -> Page {
    let (server, site) = (&screen["server"], &screen["site"]);
    let status = text(site, "status");
    let mut commands = vec![];
    let forge = view.action("Open on Forge", "open", site_url(server, site));
    commands.push(line("forge", "Open on Laravel Forge", "", vec![forge]));
    if !text(site, "repo").is_empty() {
        let latest = &site["latest"];
        let about = if status == "deploying" {
            "Deploying now".into()
        } else {
            format!("{} {}", kit::title_case(text(latest, "status")), stamp(text(latest, "started_at")))
        };
        let history = view.action("Show Deployments", "push", json!({"name": "deployments", "server": server, "site": site}));
        let deploy = view.action("Deploy Now", "deploy", json!({"server": server, "site": site}));
        commands.push(line("deploy", "Deploy Now", about.trim(), vec![deploy, history.clone()]));
        commands.push(line("deployments", "Deployments and Their Logs", "", vec![history]));
    }
    let user = text(site, "user");
    if let Some(url) = ssh(user, server) {
        let actions = vec![view.action("Open SSH Connection", "ssh", url.as_str()), copy(view, "Copy SSH Address", &url, "SSH address copied")];
        commands.push(line("ssh", &format!("SSH as {user}"), &url, actions));
    }
    for (kind, title, action) in FILES {
        let mut actions = vec![view.action(action, "push", json!({"name": "file", "kind": kind, "title": title, "server": server, "site": site}))];
        if kind == "environment" {
            actions.push(view.action("Edit on Forge", "open", format!("{}/environment", site_url(server, site))));
        }
        commands.push(line(kind, title, "", actions));
    }
    if let Some(url) = host(site) {
        let action = view.action("Open Site", "open", url.as_str());
        let state = match screen["online"].as_bool() { Some(true) => "Online", Some(false) => "Did not answer", None => "" };
        commands.push(line("browser", "Open Site", state, vec![action]));
    }
    let facts = [
        ("Forge Site ID", show(&site["id"])),
        ("Forge Server ID", show(&server["id"])),
        ("Site Name", show(&site["name"])),
        ("Aliases", array(&site["aliases"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")),
        ("HTTPS", show(&site["https"])),
        ("PHP Version", show(&site["php"])),
        ("Web Directory", show(&site["directory"])),
        ("Repository", show(&site["repo"])),
        ("Branch", show(&site["branch"])),
        ("Deploy on Push", show(&site["quick"])),
        ("Deployment Status", kit::title_case(status)),
    ];
    let mut info: Vec<Value> = facts
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(title, value)| {
            let action = copy(view, &format!("Copy {title}"), value, "Copied");
            line(title, title, value, vec![action])
        })
        .collect();
    if !text(site, "webhook").is_empty() {
        // Whoever has this address can deploy the site, so it is copied but not shown.
        let action = copy(view, "Copy Deployment Webhook", text(site, "webhook"), "Webhook address copied");
        info.push(line("webhook", "Deployment Webhook", "Hidden", vec![action]));
    }
    let again = refresh(view);
    for row in commands.iter_mut().chain(&mut info) {
        if let Some(ids) = row["props"]["actionIds"].as_array_mut() {
            ids.push(json!(again));
        }
    }
    let mut page = Page::new(text(site, "name"), kit::list(vec![ui::section("Commands", commands), ui::section("Details", info)], json!({"searchBarPlaceholder": "Search commands and details"})));
    page.poll = (status == "deploying").then_some(5000);
    page
}

fn draw_deployments(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let mut busy = false;
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|run| {
            let (commit, id) = (&run["commit"], kit::id(&run["id"]));
            let message = text(commit, "message").lines().next().unwrap_or_default();
            // A running deployment has no end; its status is not reliable.
            let running = text(run, "ended_at").is_empty();
            busy |= running;
            let status = if running { "deploying" } else { text(run, "status") };
            let mut actions = vec![view.action("Show Log", "push", json!({"name": "log", "server": screen["server"], "site": screen["site"], "run": run}))];
            if !text(commit, "hash").is_empty() {
                actions.push(copy(view, "Copy Commit Hash", text(commit, "hash"), "Commit hash copied"));
            }
            actions.push(again.clone());
            Row {
                id: &id,
                title: if message.is_empty() { "No commit message" } else { message },
                subtitle: text(commit, "author"),
                accessories: vec![note(took(run)), note(stamp(text(run, "started_at"))), tag(kit::title_case(status), status_color(status))],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Deployments", "This site has not been deployed by Forge yet.", &[again]));
    }
    let mut page = Page::new(format!("Deployments of {}", text(&screen["site"], "name")), kit::list(children, json!({})));
    page.poll = busy.then_some(5000);
    page
}

fn draw_events(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|event| {
            let actions = vec![view.action("Show Output", "push", json!({"name": "event", "server": screen["server"], "event": event})), again.clone()];
            Row {
                id: &kit::id(&event["id"]),
                title: text(event, "description"),
                accessories: vec![note(text(event, "ran_as")), note(stamp(text(event, "created_at")))],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Events", "Forge recorded nothing for this server.", &[again]));
    }
    Page::new(format!("Events of {}", text(&screen["server"], "name")), kit::list(children, json!({})))
}

/// A log, a file or an output: shown as it is, with facts beside it.
fn draw_text(screen: &Value, view: &mut View) -> Page {
    let content = text(screen, "content");
    let (shown, cut) = tail(content, SHOWN);
    let mut actions = vec![];
    let mut rows = vec![];
    let mut title = text(screen, "title").to_owned();
    match text(screen, "name") {
        "log" => {
            let (run, commit) = (&screen["run"], &screen["run"]["commit"]);
            title = "Deployment Log".into();
            rows = vec![
                ("Status", kit::title_case(text(run, "status"))),
                ("Commit", show(&commit["message"])),
                ("Author", show(&commit["author"])),
                ("Hash", show(&commit["hash"])),
                ("Started by", show(&run["type"])),
                ("Started", stamp(text(run, "started_at"))),
                ("Finished", stamp(text(run, "ended_at"))),
                ("Duration", took(run)),
            ];
        }
        "event" => {
            title = ui::clean_line(text(&screen["event"], "description"), 200);
            rows = vec![("Ran as", show(&screen["event"]["ran_as"])), ("Time", stamp(text(&screen["event"], "created_at")))];
        }
        _ if screen["kind"] == "environment" => {
            actions.push(view.action("Edit on Forge", "open", format!("{}/environment", site_url(&screen["server"], &screen["site"]))));
        }
        _ => {}
    }
    if !content.is_empty() {
        actions.push(copy(view, "Copy All", content, "Copied"));
    }
    actions.push(refresh(view));
    let body = if content.is_empty() { "It is empty.".into() } else { kit::code(shown, SHOWN) };
    let markdown = if cut { format!("Only the end is shown. Copy All copies everything.\n\n{body}") } else { body };
    Page::new(title, kit::detail(&markdown, &rows, actions))
}

impl App for Forge {
    fn home(&self, payload: &Value) -> Value {
        json!({"name": "servers", "want": text(&payload["argumentValues"], "server").trim()})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = screen["server"].clone();
        match text(screen, "name") {
            "servers" => self.load_servers(screen).await?,
            "server" => screen["rows"] = json!(self.account(&server)?.sites(&server).await?),
            "site" => {
                let sites = self.account(&server)?.sites(&server).await?;
                let site = sites.into_iter().find(|s| s["id"] == screen["site"]["id"]).ok_or("Forge no longer has this site")?;
                if let Some(url) = host(&site) {
                    // The user's own site; no token is sent to it.
                    let probe = web::Request::new(reqwest::Method::HEAD, url).follow().allow_http().limit(usize::MAX).timeout(4);
                    screen["online"] = json!(probe.send().await.is_ok_and(|reply| reply.status < 500));
                }
                screen["site"] = site;
            }
            "deployments" => screen["rows"] = json!(self.account(&server)?.rows(&format!("{}/deployments", site_path(&server, &screen["site"]))).await?),
            "events" => screen["rows"] = json!(self.account(&server)?.rows(&format!("{}/events", server_path(&server))).await?),
            "log" => {
                let path = format!("{}/deployments/{}/log", site_path(&server, &screen["site"]), enc(&kit::id(&screen["run"]["id"])));
                screen["content"] = json!(self.account(&server)?.attribute(&path, "output").await?);
            }
            "event" => {
                let path = format!("{}/events/{}/output", server_path(&server), enc(&kit::id(&screen["event"]["id"])));
                screen["content"] = json!(self.account(&server)?.attribute(&path, "output").await?);
            }
            "file" => {
                let kind = FILES.iter().find(|f| screen["kind"] == f.0).ok_or("Unknown file")?.0;
                let path = format!("{}/{kind}", site_path(&server, &screen["site"]));
                screen["content"] = json!(self.account(&server)?.attribute(&path, "content").await?);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "server" => draw_server(screen, view),
            "site" => draw_site(screen, view),
            "deployments" => draw_deployments(screen, view),
            "events" => draw_events(screen, view),
            "log" | "event" | "file" => draw_text(screen, view),
            _ => draw_servers(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "ssh" => {
                ui::checked(sdk::open(ctx, data.as_str().unwrap_or_default()).await?, "No program is set up for SSH addresses")?;
                Ok(After::Stay)
            }
            "forget" => {
                api::forget().await;
                Ok(After::Changed("Cache Cleared".into(), "Everything was read from Forge again.".into()))
            }
            "reboot" => {
                let name = format!("{} ({})", text(&data, "name"), text(&data, "ip"));
                let ask = (format!("Reboot the server {name}?"), "All its sites are offline until it is back.", "Reboot");
                self.command(ctx, &data, &format!("{}/actions", server_path(&data)), json!({"action": "reboot"}), ask, "Reboot Requested").await
            }
            "deploy" => {
                let (server, site) = (&data["server"], &data["site"]);
                let question = format!("Deploy {} on {}?", text(site, "name"), text(server, "name"));
                let about = format!("{} {}", text(site, "repo"), text(site, "branch"));
                let ask = (question, about.trim(), "Deploy");
                self.command(ctx, server, &format!("{}/deployments", site_path(server, site)), Value::Null, ask, "Deployment Requested").await
            }
            "service" => {
                let (server, service, action) = (&data["server"], text(&data, "service"), text(&data, "action"));
                let (_, label, _) = SERVICES.iter().find(|s| s.0 == service && s.2.contains(&action)).ok_or("Unknown service")?;
                let (path, body) = service_call(server, service, action)?;
                let word = if action == "reboot" { "Restart".into() } else { kit::title_case(action) };
                let about = if action == "stop" { "Sites that need it stop working. Restart it to bring it back." } else { "Sites can be unavailable for a moment." };
                let ask = (format!("{word} {label} on {}?", text(server, "name")), about, word.as_str());
                self.command(ctx, server, &path, body, ask, &format!("{word} Requested")).await
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// The server a launch argument means: its id, or the first one that mentions the text.
fn wanted<'a>(rows: &'a [Value], want: &str) -> Option<&'a Value> {
    let low = want.to_lowercase();
    let mentions = |s: &&Value| {
        [text(s, "name"), text(s, "ip")].into_iter().chain(array(&s["sites"]).iter().filter_map(Value::as_str)).any(|v| v.to_lowercase().contains(&low))
    };
    rows.iter().find(|s| text(s, "id") == want).or_else(|| rows.iter().find(mentions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let accounts = accounts(&payload["preferences"]);
    if command == "check-deploy-status" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        accounts.map_err(|f| f.message)?;
        return crate::tray::enable::<deploys::Deployments>(ctx, &payload["preferences"]).await;
    }
    let app = Forge { accounts };
    let reply = kit::serve(&app, ctx, op, payload, state).await?;
    let home = &state["stack"][0];
    let want = text(home, "want").to_owned();
    if op != "extension:run-command" || want.is_empty() || !home["fault"].is_null() {
        return Ok(reply);
    }
    match wanted(array(&home["rows"]), &want).cloned() {
        Some(server) => kit::enter(&app, ctx, state, json!({"name": "server", "server": server})).await,
        None => Ok(kit::with_toast(reply, "No Matching Server", &ui::clean_line(&want, 100), false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_addresses_cannot_carry_options() {
        let server = json!({"ip": "203.0.113.5", "port": 2222});
        assert_eq!(ssh("forge", &server).as_deref(), Some("ssh://forge@203.0.113.5:2222"));
        for (user, ip) in [("-oProxyCommand=x", "203.0.113.5"), ("a b", "203.0.113.5"), ("", "203.0.113.5"), ("forge", "evil.example/x"), ("forge", "")] {
            assert_eq!(ssh(user, &json!({"ip": ip})), None, "{user} {ip}");
        }
    }

    #[test]
    fn only_real_host_names_are_opened() {
        assert_eq!(host(&json!({"name": "example.com"})).as_deref(), Some("http://example.com/"));
        for bad in ["default", "a.com/x", "u@a.com", ""] {
            assert_eq!(host(&json!({"name": bad})), None, "{bad}");
        }
    }

    #[test]
    fn services_map_to_forge() {
        let server = json!({"org": "o", "id": "1", "database": "postgres16", "php": "php83"});
        assert_eq!(service_call(&server, "database", "stop").unwrap().0, "orgs/o/servers/1/services/postgres/actions");
        assert_eq!(service_call(&server, "php", "reload").unwrap().1, json!({"action": "reload", "version": "php83"}));
        assert!(service_call(&json!({}), "database", "reboot").is_err());
        assert!(service_call(&json!({}), "php", "reboot").is_err());
    }

    #[test]
    fn servers_are_found_by_id_first() {
        let rows = [json!({"id": "1", "name": "x2"}), json!({"id": "2", "name": "b", "sites": ["Шоп.рф"]})];
        assert_eq!(wanted(&rows, "2").unwrap()["id"], "2");
        assert_eq!(wanted(&rows, "шоп").unwrap()["id"], "2");
        assert_eq!(wanted(&rows, "none"), None);
    }

    #[test]
    fn long_logs_keep_their_end() {
        assert_eq!(tail("абв", 3), ("в", true));
        assert_eq!(tail("abc", 3), ("abc", false));
    }

    #[test]
    fn every_screen_draws_without_data() {
        let app = Forge { accounts: Ok(vec![]) };
        for name in ["servers", "server", "site", "deployments", "events", "log", "event", "file"] {
            app.draw(&json!({"name": name}), &mut View::default());
        }
    }
}
