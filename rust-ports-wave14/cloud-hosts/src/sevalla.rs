//! Sevalla: databases and static sites.
//!
//! Reading and deleting use version 2 of the service's API, the only one that tells the password
//! of a database. Creating uses version 3, which also lists the versions, sizes and locations on
//! offer, so none of them are fixed here.
use crate::kit::{self, array, aside, copy, danger, icon, note, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Local};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.sevalla.com";
const APP: &str = "https://app.sevalla.com";
const PAGE: usize = 100;
const HIDDEN: &str = "••••••••";

const ENGINES: [(&str, &str); 5] = [("postgresql", "PostgreSQL"), ("mysql", "MySQL"), ("mariadb", "MariaDB"), ("redis", "Redis"), ("valkey", "Valkey")];

fn engine(kind: &str) -> String {
    ENGINES.iter().find(|e| e.0 == kind).map_or_else(|| kit::title_case(kind), |e| e.1.into())
}

struct Sevalla {
    preferences: Value,
    command: String,
}

/// The settings that every request needs.
struct Login {
    key: String,
    company: String,
}

impl Login {
    fn request(&self, method: Method, path: &str) -> web::Request {
        web::Request::new(method, format!("{API}/{path}")).bearer(&self.key).timeout(20)
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let reply = kit::read(|| self.request(Method::GET, path)).await?;
        Ok(kit::accepted(reply, said)?.json()?)
    }

    async fn page(&self, kind: &str, offset: usize) -> Result<Value, Fault> {
        self.get(&format!("v2/{kind}?company={}&limit={PAGE}&offset={offset}", enc(&self.company))).await
    }
}

fn said(body: &Value) -> String {
    let message = show(&body["message"]);
    if message.is_empty() { show(&body["error"]["message"]) } else { message }
}

fn dashboard(company: &str, route: &str) -> String {
    format!("{APP}/{route}?idCompany={}", enc(company))
}

/// Memory and disks come in megabytes.
fn space(megabytes: &Value) -> String {
    match megabytes.as_f64() {
        Some(mb) if mb >= 1000.0 => {
            let gb = mb / if mb % 1024.0 == 0.0 { 1024.0 } else { 1000.0 };
            if gb.fract() == 0.0 { format!("{gb:.0} GB") } else { format!("{gb:.1} GB") }
        }
        Some(mb) => format!("{mb:.0} MB"),
        None => String::new(),
    }
}

fn processors(milli: &Value) -> String {
    milli.as_f64().map(|m| format!("{} CPU", m / 1000.0)).unwrap_or_default()
}

fn status_tag(status: &str) -> Value {
    let (name, color) = match status {
        "ready" => ("Ready".into(), "green"),
        "deploymentSuccess" => ("Deployed".into(), "green"),
        "success" => ("Successful".into(), "green"),
        "deploymentInProgress" => ("Deploying".into(), "yellow"),
        "inProgress" => ("In Progress".into(), "yellow"),
        "waiting" => ("Waiting".into(), "yellow"),
        "deploymentFailed" | "failed" => ("Failed".into(), "red"),
        "deploymentCancelled" | "cancelled" => ("Cancelled".into(), "orange"),
        "deletionFailed" => ("Deletion Failed".into(), "red"),
        "error" => ("Creation Failed".into(), "red"),
        "deleting" => ("Deleting".into(), "red"),
        other => (kit::title_case(other), "yellow"),
    };
    let name: String = name;
    tag(name, color)
}

fn tag_text(tag: &Value) -> String {
    text(&tag["tag"], "value").into()
}

/// "owner/name" of a repository address.
fn repository(url: &str) -> String {
    url::Url::parse(url).map(|u| u.path().trim_matches('/').trim_end_matches(".git").to_owned()).unwrap_or_else(|_| url.into())
}

fn branch_link(repo: &str, branch: &str) -> Option<String> {
    let web = web::safe_link(repo.trim_end_matches(".git"))?;
    (!branch.is_empty()).then(|| format!("{}/tree/{}", web.trim_end_matches('/'), branch.split('/').map(enc).collect::<Vec<_>>().join("/")))
}

/// Rows of a connection, and its password and address for copying.
fn connection(details: &Value, side: &str, shown: bool) -> (Vec<(&'static str, String)>, String, String) {
    let data = &details["data"];
    let (password, url) = (text(data, "db_password").to_owned(), text(details, &format!("{side}_connection_string")).to_owned());
    let or_none = |value: &Value| Some(kit::id(value)).filter(|s| !s.is_empty()).unwrap_or_else(|| "Not available".into());
    let secret = |value: &str| if value.is_empty() { "Not available".into() } else if shown { value.to_owned() } else { HIDDEN.into() };
    let rows = vec![
        ("Host", or_none(&details[format!("{side}_hostname")])),
        ("Port", or_none(&details[format!("{side}_port")])),
        ("Database", show(&data["db_name"])),
        ("User", show(&data["db_user"])),
        ("Password", secret(&password)),
        ("URL", secret(&url)),
    ];
    (rows, password, url)
}

fn only(value: &str, extra: &str) -> bool {
    value.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

/// What is wrong with the form for a new database.
fn mistakes(form: &Value) -> Vec<(&'static str, String)> {
    let mut errors = vec![];
    let count = |key| text(form, key).trim().chars().count();
    if !(2..=64).contains(&count("display_name")) {
        errors.push(("display_name", "Use 2 to 64 characters".into()));
    }
    if !(2..=100).contains(&count("db_name")) || !only(text(form, "db_name").trim(), "_-+") {
        errors.push(("db_name", "Use 2 to 100 letters, digits, or _ - +".into()));
    }
    let password = text(form, "db_password");
    if !(4..=100).contains(&password.len()) || !only(password, "_?<>#@-=+") {
        errors.push(("db_password", "Use 4 to 100 letters, digits, or _ ? < > # @ - = +".into()));
    }
    let user = text(form, "db_user").trim();
    if !user.is_empty() && (!(2..=32).contains(&user.len()) || !only(user, "_-+") || matches!(user, "root" | "postgres")) {
        errors.push(("db_user", "Use 2 to 32 letters, digits, or _ - +, but not root or postgres".into()));
    }
    for (key, name) in [("version", "a version"), ("resource_type_id", "a size")] {
        if text(form, key).is_empty() {
            errors.push((key, format!("Choose {name}")));
        }
    }
    errors
}

impl Sevalla {
    fn login(&self) -> Result<Login, Fault> {
        let link = ("Open Sevalla", APP);
        Ok(Login { key: kit::setting(&self.preferences, "api_key", "API key", link)?, company: kit::setting(&self.preferences, "company_id", "company ID", link)? })
    }

    fn company(&self) -> &str {
        text(&self.preferences, "company_id").trim()
    }

    fn draw_databases(&self, screen: &Value, view: &mut View) -> Page {
        let (again, create) = (refresh(view), view.action("Create a Database", "push", json!({"name": "engine"})));
        kit::key(view, "n");
        let mut children = vec![];
        for db in array(&screen["rows"]) {
            let (id, name, kind) = (text(db, "id"), text(db, "display_name"), text(db, "type"));
            let actions = vec![
                view.action("Show Details", "push", json!({"name": "database", "database": db})),
                view.action("Open in Sevalla", "open", dashboard(self.company(), &format!("database/{}/overview", enc(text(db, "name"))))),
                copy(view, "Copy ID", id, "ID copied"),
                create.clone(),
                again.clone(),
                danger(view, "Delete Database", "delete", json!({"kind": "databases", "id": id, "title": name})),
            ];
            let subtitle = format!("{} {}", engine(kind), show(&db["version"]));
            let accessories = vec![note(show(&db["resource_type_name"])), note(stamp(&db["updated_at"])), status_tag(text(db, "status"))];
            children.push(Row { id, title: name, subtitle: &subtitle, icon: icon("coin", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Databases", "Databases of this company appear here.", &[create, again]));
        }
        Page::new("Databases", kit::list(children, json!({"pagination": {"hasMore": screen["more"] == true}, "searchBarPlaceholder": "Search databases"})))
    }

    fn draw_database(&self, screen: &Value, view: &mut View) -> Page {
        let (db, details, shown) = (&screen["database"], &screen["details"], screen["shown"] == true);
        let toggle = view.action(if shown { "Hide Secrets" } else { "Show Secrets" }, "put", json!({"shown": !shown}));
        let open = view.action("Open in Sevalla", "open", dashboard(self.company(), &format!("database/{}/overview", enc(text(db, "name")))));
        let again = refresh(view);
        let mut first = Row { id: "details", title: "Details", icon: icon("info", "blue"), actions: vec![open.clone(), again.clone()], ..Row::default() }.build();
        let place = &details["cluster"];
        aside(&mut first, "", &[
            ("Status", tag_text(&status_tag(text(details, "status")))),
            ("Engine", format!("{} {}", engine(text(db, "type")), show(&db["version"]))),
            ("Location", Some(show(&place["display_name"])).filter(|s| !s.is_empty()).unwrap_or_else(|| show(&place["location"]))),
            ("Size", show(&db["resource_type_name"])),
            ("Processors", processors(&details["cpu_limit"])),
            ("Memory", space(&details["memory_limit"])),
            ("Storage", space(&details["storage_size"])),
            ("Created", stamp(&details["created_at"])),
        ]);
        let mut children = vec![first];
        for (side, title, symbol) in [("internal", "Internal Connection", "lock"), ("external", "External Connection", "globe")] {
            let (rows, password, url) = connection(details, side, shown);
            let mut actions = vec![toggle.clone()];
            if !url.is_empty() {
                actions.push(copy(view, "Copy Connection URL", &url, "Connection URL copied"));
            }
            if !password.is_empty() {
                actions.push(copy(view, "Copy Password", &password, "Password copied"));
            }
            actions.extend([open.clone(), again.clone()]);
            let mut item = Row { id: side, title, icon: icon(symbol, "blue"), actions, ..Row::default() }.build();
            aside(&mut item, "", &rows);
            children.push(item);
        }
        Page::new(text(db, "display_name"), kit::list(children, json!({"isShowingDetail": true})))
    }

    fn draw_engine_form(screen: &Value, view: &mut View) -> Page {
        let clusters: Vec<Value> = array(&screen["clusters"])
            .iter()
            .map(|c| {
                let name = Some(show(&c["display_name"])).filter(|s| !s.is_empty()).unwrap_or_else(|| show(&c["location"]));
                json!([c["id"], format!("{name} ({})", show(&c["location"]))])
            })
            .collect();
        let engines: Vec<Value> = ENGINES.iter().map(|(id, name)| json!([id, name])).collect();
        let first = clusters.first().map(|c| c[0].clone()).unwrap_or_default();
        let fields = vec![
            kit::field("Dropdown", "type", "Engine", screen, json!("postgresql"), json!({"options": engines})),
            kit::field("Dropdown", "cluster_id", "Location", screen, first, json!({"options": clusters})),
            kit::describe("Next", "Versions and sizes depend on the engine and the location."),
        ];
        let actions = vec![view.submit("Continue", "engine", Value::Null)];
        Page::new("New Database", kit::form(fields, actions))
    }

    fn draw_database_form(screen: &Value, view: &mut View) -> Page {
        let mut versions: Vec<Value> = vec![];
        for kind in array(&screen["versions"]).iter().filter(|k| k["type"] == screen["type"]) {
            versions.extend(array(&kind["versions"]).iter().map(|v| json!([v, v])));
        }
        let sizes: Vec<Value> = array(&screen["sizes"])
            .iter()
            .map(|s| {
                let parts = [processors(&s["cpu_limit"]), format!("{} RAM", space(&s["memory_limit"])), format!("{} disk", space(&s["storage_limit"]))];
                json!([s["id"], format!("{}: {}", show(&s["name"]), parts.join(", "))])
            })
            .collect();
        let first = |options: &[Value]| options.first().map(|o| o[0].clone()).unwrap_or_default();
        let kind = engine(text(screen, "type"));
        let fields = vec![
            kit::describe("Engine", &kind),
            kit::field("TextField", "display_name", "Name", screen, json!(""), json!({"placeholder": "Webshop", "required": true})),
            kit::field("Dropdown", "version", "Version", screen, first(&versions), json!({"options": versions})),
            kit::field("Dropdown", "resource_type_id", "Size", screen, first(&sizes), json!({"options": sizes, "info": "Larger sizes cost more. Prices are on the Sevalla website."})),
            kit::field("TextField", "db_name", "Database Name", screen, json!(""), json!({"placeholder": "shop", "required": true})),
            kit::field("TextField", "db_user", "User", screen, json!(""), json!({"placeholder": "Optional; the default user otherwise"})),
            kit::field("PasswordField", "db_password", "Password", screen, json!(""), json!({"required": true})),
        ];
        let actions = vec![view.submit("Create Database", "create", Value::Null)];
        Page::new(format!("New {kind} Database"), kit::form(fields, actions))
    }

    fn draw_sites(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let add = view.action("Add a Static Site", "open", dashboard(self.company(), "staticSites/new"));
        let mut children = vec![];
        for site in array(&screen["rows"]) {
            let (id, name) = (text(site, "id"), text(site, "display_name"));
            let actions = vec![
                view.action("Show Details", "push", json!({"name": "site", "site": site})),
                view.action("Open in Sevalla", "open", dashboard(self.company(), "staticSites")),
                copy(view, "Copy ID", id, "ID copied"),
                add.clone(),
                again.clone(),
                danger(view, "Delete Static Site", "delete", json!({"kind": "static-sites", "id": id, "title": name})),
            ];
            children.push(Row { id, title: name, subtitle: text(site, "name"), icon: icon("bolt", "blue"), accessories: vec![status_tag(text(site, "status"))], actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Static Sites", "Static sites of this company appear here.", &[add, again]));
        }
        Page::new("Static Sites", kit::list(children, json!({"pagination": {"hasMore": screen["more"] == true}, "searchBarPlaceholder": "Search static sites"})))
    }

    fn draw_site(&self, screen: &Value, view: &mut View) -> Page {
        let (site, details) = (&screen["site"], &screen["details"]);
        let (repo, branch, host) = (text(details, "repo_url"), text(details, "default_branch"), text(details, "hostname"));
        let again = refresh(view);
        let mut actions = vec![];
        if !host.is_empty() {
            actions.push(view.action("Visit Site", "open", format!("https://{host}")));
        }
        if let Some(link) = branch_link(repo, branch) {
            actions.push(view.action("Open Branch", "open", link));
        }
        actions.push(view.action("Open in Sevalla", "open", dashboard(self.company(), "staticSites")));
        actions.push(again.clone());
        let mut first = Row { id: "details", title: "Site Details", icon: icon("bolt", "blue"), actions, ..Row::default() }.build();
        aside(&mut first, "", &[
            ("Domain", host.into()),
            ("Status", tag_text(&status_tag(text(details, "status")))),
            ("Source", repository(repo)),
            ("Branch", branch.into()),
            ("Build Command", show(&details["build_command"])),
            ("Created", stamp(&details["created_at"])),
        ]);
        let rows: Vec<Value> = array(&details["deployments"])
            .iter()
            .take(kit::MOST)
            .map(|d| {
                let (id, message) = (text(d, "id"), text(d, "commit_message"));
                let headline = message.lines().next().unwrap_or_default();
                let actions = vec![view.action("Show Deployment", "push", json!({"name": "deployment", "site": site, "deployment": d})), again.clone()];
                let title = if headline.trim().is_empty() { "No commit message" } else { headline };
                let mut item = Row { id, title, icon: icon("airplane", "blue"), accessories: vec![status_tag(text(d, "status"))], actions, ..Row::default() }.build();
                aside(&mut item, &ui::escape_markdown(&ui::bounded(message, 2000)), &[("Branch", show(&d["branch"])), ("Created", stamp(&d["created_at"]))]);
                item
            })
            .collect();
        let mut children = vec![first];
        if !rows.is_empty() {
            children.push(ui::section("Deployments", rows));
        }
        Page::new(text(site, "display_name"), kit::list(children, json!({"isShowingDetail": true})))
    }

    fn draw_deployment(&self, screen: &Value, view: &mut View) -> Page {
        let (details, brief) = (&screen["details"], &screen["deployment"]);
        let (repo, branch, sha) = (text(details, "repo_url"), text(details, "branch"), text(details, "commit_sha"));
        let short: String = sha.chars().take(7).collect();
        let moment = |key: &str| details[key].as_i64().and_then(DateTime::from_timestamp_millis);
        let took = moment("started_at").zip(moment("finished_at")).map(|(from, to)| format!("{} s", (to - from).num_seconds().max(0))).unwrap_or_default();
        let started = moment("started_at").map(|t| t.with_timezone(&Local).format("%b %-d, %Y %H:%M:%S").to_string()).unwrap_or_default();
        let route = format!("staticSite/{}/deployment/{}", enc(text(&screen["site"], "name")), enc(text(brief, "id")));
        let mut actions = vec![view.action("Open in Sevalla", "open", dashboard(self.company(), &route))];
        if let Some(link) = branch_link(repo, branch) {
            actions.push(view.action("Open Branch", "open", link));
        }
        if let Some(link) = web::safe_link(repo.trim_end_matches(".git")).filter(|_| !sha.is_empty()) {
            actions.push(view.action("Open Commit", "open", format!("{}/commit/{}", link.trim_end_matches('/'), enc(sha))));
        }
        actions.push(refresh(view));
        let message = Some(text(details, "commit_message")).filter(|m| !m.is_empty()).unwrap_or("No commit message");
        let title = if short.is_empty() { "Deployment".to_owned() } else { format!("Deployment {short}") };
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(&title), ui::escape_markdown(&ui::bounded(message, 20_000)));
        let rows = [
            ("Status", tag_text(&status_tag(text(details, "status")))),
            ("Started", started),
            ("Duration", took),
            ("Repository", repository(repo)),
            ("Branch", branch.into()),
            ("Commit", short),
            ("Author", show(&details["author_login"])),
        ];
        Page::new(title, kit::detail(&markdown, &rows, actions))
    }
}

impl App for Sevalla {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": if self.command == "search-static-sites" { "sites" } else { "databases" }})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let login = self.login()?;
        match text(screen, "name") {
            name @ ("databases" | "sites") => {
                let (kind, key) = if name == "sites" { ("static-sites", "static_sites") } else { ("databases", "databases") };
                let offset = if screen["appending"] == true { array(&screen["rows"]).len() } else { 0 };
                let rows = array(&login.page(kind, offset).await?["company"][key]["items"]).to_vec();
                screen["more"] = json!(rows.len() == PAGE);
                kit::collect(screen, rows);
            }
            "database" => {
                let path = format!("v2/databases/{}?internal=true&external=true", enc(text(&screen["database"], "id")));
                screen["details"] = login.get(&path).await?["database"].clone();
            }
            "site" => screen["details"] = login.get(&format!("v2/static-sites/{}", enc(text(&screen["site"], "id")))).await?["static_site"].clone(),
            "deployment" => screen["details"] = login.get(&format!("v2/static-sites/deployments/{}", enc(text(&screen["deployment"], "id")))).await?["deployment"].clone(),
            "engine" => {
                let clusters = login.get("v3/resources/clusters").await?;
                screen["clusters"] = if clusters.is_array() { clusters } else { clusters["data"].clone() };
                if array(&screen["clusters"]).is_empty() {
                    return Err("Sevalla offers no locations for this key.".into());
                }
            }
            "database-form" => {
                let path = format!("v3/resources/database-versions?cluster_id={}&type={}", enc(text(screen, "cluster_id")), enc(text(screen, "type")));
                let (versions, sizes) = tokio::try_join!(login.get(&path), login.get("v3/resources/database-resource-types"))?;
                screen["versions"] = if versions.is_array() { versions } else { versions["data"].clone() };
                screen["sizes"] = if sizes.is_array() { sizes } else { sizes["data"].clone() };
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "database" => self.draw_database(screen, view),
            "engine" => Self::draw_engine_form(screen, view),
            "database-form" => Self::draw_database_form(screen, view),
            "sites" => self.draw_sites(screen, view),
            "site" => self.draw_site(screen, view),
            "deployment" => self.draw_deployment(screen, view),
            _ => self.draw_databases(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let login = self.login()?;
        match verb {
            "engine" => {
                let (kind, cluster) = (text(form, "type"), text(form, "cluster_id"));
                if !ENGINES.iter().any(|e| e.0 == kind) || cluster.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("cluster_id", "Choose an engine and a location".into())]));
                }
                kit::typed(screen, payload);
                Ok(After::Push(json!({"name": "database-form", "type": kind, "cluster_id": cluster})))
            }
            "create" => {
                let errors = mistakes(form);
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                let name = text(form, "display_name").trim().to_owned();
                let mut body = json!({
                    "display_name": name, "type": screen["type"], "cluster_id": screen["cluster_id"],
                    "version": form["version"], "resource_type_id": form["resource_type_id"],
                    "db_name": text(form, "db_name").trim(), "db_password": form["db_password"],
                });
                let user = text(form, "db_user").trim();
                if !user.is_empty() {
                    body["db_user"] = json!(user);
                }
                let request = login.request(Method::POST, "v3/databases").body(web::Body::Json(body));
                kit::accepted(kit::write(request).await?, said)?;
                Ok(After::Home("Creating Database".into(), name))
            }
            "delete" => {
                let name = text(&data, "title");
                let (what, about) = if data["kind"] == "databases" {
                    ("database", "All of its data is deleted. This cannot be undone.")
                } else {
                    ("static site", "The site goes offline and its deployments are deleted. This cannot be undone.")
                };
                if !kit::confirm(ctx, &format!("Delete the {what} {name}?"), about, "Delete").await? {
                    return Ok(After::Stay);
                }
                let path = format!("v2/{}/{}", text(&data, "kind"), enc(text(&data, "id")));
                kit::accepted(kit::write(login.request(Method::DELETE, &path)).await?, said)?;
                Ok(After::Changed("Deletion Started".into(), name.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Sevalla { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        assert_eq!(space(&json!(1024)), "1 GB");
        assert_eq!(space(&json!(10000)), "10 GB");
        assert_eq!(space(&json!(512)), "512 MB");
        assert_eq!(space(&json!(1500)), "1.5 GB");
        assert_eq!(space(&Value::Null), "");
        assert_eq!(processors(&json!(500)), "0.5 CPU");
    }

    #[test]
    fn a_connection_hides_its_secrets() {
        let details = json!({"internal_hostname": "db.internal", "internal_port": 5432, "internal_connection_string": "postgres://u:пароль@h/x",
            "data": {"db_name": "x", "db_user": null, "db_password": "пароль"}});
        let (rows, password, url) = connection(&details, "internal", false);
        assert!(!format!("{rows:?}").contains("пароль"), "{rows:?}");
        assert_eq!((password.as_str(), url.contains("пароль")), ("пароль", true));
        assert!(format!("{:?}", connection(&details, "internal", true).0).contains("пароль"));
        assert_eq!(connection(&details, "external", true).0[0].1, "Not available");
    }

    #[test]
    fn a_new_database_is_checked_first() {
        let good = json!({"display_name": "Магазин", "db_name": "shop", "db_password": "a?b<c", "version": "16", "resource_type_id": "r"});
        assert!(mistakes(&good).is_empty());
        for (key, bad) in [("display_name", "x"), ("db_name", "мой"), ("db_password", "with space"), ("db_user", "root"), ("version", "")] {
            let mut form = good.clone();
            form[key] = json!(bad);
            assert_eq!(mistakes(&form)[0].0, key);
        }
    }

    #[test]
    fn repositories_become_links() {
        assert_eq!(repository("https://github.com/acme/site.git"), "acme/site");
        assert_eq!(branch_link("https://github.com/acme/site", "feature/a b").as_deref(), Some("https://github.com/acme/site/tree/feature/a%20b"));
        assert_eq!(branch_link("git@github.com:a/b", "main"), None);
    }
}
