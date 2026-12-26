//! What an instance contains: projects with their tags, environments, services and the forms and
//! templates that make new ones.
use super::{api::{self, line, Api}, count, life_actions, logs_screen, ranked, service, service_page, services, settle, text, website_actions, STORE};
use crate::kit::{self, After, Fact, Fault, Page, Row, View};
use base64::Engine;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

/// The public list of templates. It belongs to no instance, so no key is sent there.
const TEMPLATES: &str = "https://templates.dokploy.com";
const COLORS: [(&str, &str); 8] = [
    ("#3b82f6", "Blue"),
    ("#22c55e", "Green"),
    ("#eab308", "Yellow"),
    ("#f97316", "Orange"),
    ("#ef4444", "Red"),
    ("#a855f7", "Purple"),
    ("#ec4899", "Pink"),
    ("#6b7280", "Gray"),
];
const ENGINES: [(&str, &str); 5] = [("postgres", "PostgreSQL"), ("mongo", "MongoDB"), ("mariadb", "MariaDB"), ("mysql", "MySQL"), ("redis", "Redis")];

/// The parts of a project that its row needs.
fn slim(project: &Value) -> Value {
    let tags: Vec<Value> = kit::array(&project["projectTags"])
        .iter()
        .map(|one| json!({"id": one["tag"]["tagId"], "name": line(&one["tag"], "name"), "color": text::color(&one["tag"])}))
        .filter(|tag| tag["id"].is_string())
        .collect();
    let envs = kit::array(&project["environments"]).iter().map(|env| {
        json!({"id": env["environmentId"], "name": line(env, "name"), "createdAt": env["createdAt"], "main": env["isDefault"] == true, "count": count(env)})
    });
    let envs: Vec<Value> = envs.collect();
    let modern = project["environments"].is_array();
    let total: usize = count(project) + kit::array(&project["environments"]).iter().map(count).sum::<usize>();
    json!({"id": kit::id(&project["projectId"]), "name": line(project, "name"), "createdAt": project["createdAt"], "tags": tags, "envs": envs, "modern": modern, "count": total})
}

fn project_key(on: &Value, id: &str) -> String {
    format!("{}-project-{id}", on.as_str().unwrap_or_default())
}

pub async fn load(ctx: &ExtensionContext, kind: &str, screen: &mut Value) -> Result<bool, Fault> {
    match kind {
        "projects" => {
            let api = settle(ctx, screen).await?;
            let state = kit::saved(ctx, STORE).await?;
            // Older versions have no tags, and some keys may not read them.
            let (projects, tags) = tokio::join!(api.list("project.all", &[]), api.list("tag.all", &[]));
            let rows: Vec<Value> = kit::array(&projects?).iter().map(slim).collect();
            let on = screen["on"].clone();
            screen["projects"] = ranked(rows, &state, |row| project_key(&on, ui::text(row, "id")));
            screen["taggable"] = json!(tags.is_ok());
            screen["filter"] = state["tags"][ui::text(screen, "on")].clone();
        }
        "tags" => {
            let api = settle(ctx, screen).await?;
            let (tags, projects) = tokio::join!(api.list("tag.all", &[]), api.list("project.all", &[]));
            let projects: Vec<Value> = kit::array(&projects?).iter().map(slim).collect();
            let id = ui::text(screen, "project").to_owned();
            let ids = |own: bool| -> Vec<Value> {
                projects.iter().filter(|project| (project["id"] == *id) == own).flat_map(|project| kit::array(&project["tags"])).map(|tag| tag["id"].clone()).collect()
            };
            let (own, others) = (ids(true), ids(false));
            screen["tags"] = kit::array(&tags?)
                .iter()
                .map(|tag| json!({"id": tag["tagId"], "name": line(tag, "name"), "color": text::color(tag), "on": own.contains(&tag["tagId"]), "elsewhere": others.contains(&tag["tagId"])}))
                .collect();
        }
        "environments" => {
            let api = settle(ctx, screen).await?;
            let project = api.get("project.one", &[("projectId", ui::text(screen, "project"))]).await?;
            screen["envs"] = slim(&project)["envs"].clone();
        }
        "services" => {
            let api = settle(ctx, screen).await?;
            let state = kit::saved(ctx, STORE).await?;
            let project = api.get("project.one", &[("projectId", ui::text(screen, "project"))]).await?;
            let env = ui::text(screen, "env").to_owned();
            let scope = if env.is_empty() { Some(&project) } else { kit::array(&project["environments"]).iter().find(|one| one["environmentId"] == *env) };
            let scope = scope.filter(|scope| scope.is_object()).ok_or_else(|| Fault::titled("Environment Removed", "Dokploy no longer has this environment."))?;
            let place = json!({
                "on": screen["on"], "onName": screen["onName"], "panel": screen["panel"], "project": screen["project"],
                "projectName": screen["projectName"], "env": env, "envName": screen["envName"],
            });
            screen["services"] = ranked(services(scope, &place), &state, super::service_key);
        }
        "application-form" | "database-form" | "template-form" => {
            let api = Api::of(ctx, ui::text(screen, "on")).await?;
            service::load_servers(&api, screen).await;
        }
        "templates" => {
            let (list, state) = tokio::join!(templates(), kit::saved(ctx, STORE));
            (screen["templates"], screen["bookmarks"]) = (list?, state?["bookmarks"].clone());
        }
        "preview" => preview(ctx, screen).await?,
        "tag-filter" | "tag-form" | "project-form" | "environment-form" => {}
        _ => return Ok(false),
    }
    Ok(true)
}

/// A file of the list of templates.
fn template_file(id: &str, name: &str) -> Option<String> {
    let plain = |text: &str| !text.is_empty() && !text.starts_with('.') && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    (plain(id) && plain(name)).then(|| format!("{TEMPLATES}/blueprints/{id}/{name}"))
}

async fn templates() -> Result<Value, Fault> {
    let reply = kit::read(|| web::Request::get(format!("{TEMPLATES}/meta.json")).timeout(25)).await?;
    let list = api::only_list(kit::judge(reply, "The list of templates")?)?;
    let row = |one: &Value| {
        let words = |value: &Value| -> Vec<String> { kit::strings(value).iter().take(20).map(|tag| ui::clean_line(tag, 60)).collect() };
        json!({
            "id": ui::text(one, "id"), "name": line(one, "name"), "description": line(one, "description"), "version": line(one, "version"),
            "logo": template_file(ui::text(one, "id"), ui::text(one, "logo")), "tags": words(&one["tags"]),
            "github": ui::text(&one["links"], "github"), "website": ui::text(&one["links"], "website"), "docs": ui::text(&one["links"], "docs"),
        })
    };
    Ok(kit::array(&list).iter().filter(|one| !ui::text(one, "id").is_empty()).map(row).collect())
}

async fn preview(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let id = ui::text(&screen["template"], "id").to_owned();
    let file = |name: &'static str| {
        let address = template_file(&id, name);
        async move {
            let address = address.ok_or_else(|| Fault::from("This template has an unusual name and cannot be loaded"))?;
            let reply = kit::read(|| web::Request::get(address.clone()).timeout(25)).await?;
            if !reply.ok() {
                return Err(Fault::titled("No Preview", format!("Could not load {name} (HTTP {}).", reply.status)));
            }
            Ok(reply.text())
        }
    };
    let (compose, config) = tokio::join!(file("docker-compose.yml"), file("template.toml"));
    let files = json!({"compose": compose?, "config": config?}).to_string();
    let body = json!({"base64": base64::engine::general_purpose::STANDARD.encode(files), "appName": id});
    let answer = Api::of(ctx, ui::text(screen, "on")).await?.post("compose.previewTemplate", body).await?;
    if !answer["template"].is_object() {
        return Err(api::unexpected());
    }
    screen["result"] = answer["template"].clone();
    Ok(())
}

pub fn draw(kind: &str, screen: &Value, view: &mut View) -> Option<Page> {
    Some(match kind {
        "projects" => projects_page(screen, view),
        "tag-filter" => {
            let (rows, hidden) = kit::window(screen, kit::array(&screen["tags"]).iter(), |tag| ui::text(tag, "name").into());
            let on = &screen["on"];
            let mut children = vec![];
            if screen["filter"].is_string() && ui::text(screen, "query").is_empty() {
                let actions = vec![view.action("Show All Projects", "filter", json!({"on": on, "tag": null}))];
                children.push(Row { id: "all", title: "Show All Projects", icon: json!("✕"), actions, ..Row::default() }.build());
            }
            for tag in rows {
                let actions = vec![view.action("Show Projects", "filter", json!({"on": on, "tag": tag["id"], "name": tag["name"]}))];
                let mark = if tag["id"] == screen["filter"] { "◉" } else { "○" };
                children.push(Row { id: ui::text(tag, "id"), title: ui::text(tag, "name"), icon: kit::icon(mark, ui::text(tag, "color")), actions, ..Row::default() }.build());
            }
            if children.is_empty() {
                children.push(kit::nothing(screen, "No Tags", "No project has a tag.", &[]));
            }
            Page::new("Filter by Tag", kit::searchable(screen, "Search tags", hidden, children))
        }
        "tags" => {
            let (rows, hidden) = kit::window(screen, kit::array(&screen["tags"]).iter(), |tag| ui::text(tag, "name").into());
            let create = |view: &mut View| view.action("Create Tag", "push", json!({"kind": "tag-form", "on": screen["on"], "project": screen["project"], "name": screen["name"]}));
            let mut children = vec![];
            for tag in rows {
                let on = tag["on"] == true;
                let actions = vec![view.action(if on { "Remove Tag" } else { "Add Tag" }, "tag", tag.clone()), create(view), kit::refresh(view)];
                children.push(Row { id: ui::text(tag, "id"), title: ui::text(tag, "name"), icon: kit::icon(if on { "◉" } else { "○" }, ui::text(tag, "color")), accessories: vec![kit::note(if on { "On this project" } else { "" })], actions, ..Row::default() }.build());
            }
            if children.is_empty() {
                let ids = [create(view), kit::refresh(view)];
                children.push(kit::nothing(screen, "No Tags Yet", "Create the first tag of this instance.", &ids));
            }
            Page::new(format!("Tags of {}", ui::text(screen, "name")), kit::searchable(screen, "Search tags", hidden, children))
        }
        "tag-form" => {
            let options: Vec<Value> = COLORS.iter().map(|color| json!(color)).collect();
            let fields = vec![
                kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "production"})),
                kit::field("Dropdown", "color", "Color", screen, json!(COLORS[0].0), json!({"options": options})),
                kit::describe("", &format!("The new tag is added to {} right away.", ui::text(screen, "name"))),
            ];
            Page::new("Create Tag", kit::form(fields, vec![view.submit("Create Tag", "create-tag", Value::Null)]))
        }
        "project-form" | "environment-form" => {
            let project = kind == "project-form";
            let (example, about) = if project { ("Website", "What the project is for") } else { ("Production", "What the environment is for") };
            let fields = vec![
                kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": example})),
                kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": about})),
            ];
            Page::new(if project { "Create Project" } else { "Create Environment" }, kit::form(fields, vec![view.submit("Create", "create-scope", Value::Null)]))
        }
        "environments" => environments_page(screen, view),
        "services" => services_page(screen, view),
        "application-form" => {
            let mut fields = service_fields(screen, "Frontend");
            fields.insert(0, kit::describe("Create", "Give your application a name and a description."));
            Page::new("Create Application", kit::form(fields, vec![view.submit("Create", "create-application", Value::Null)]))
        }
        "database-form" => database_form(screen, view),
        "templates" => templates_page(screen, view),
        "template-form" => {
            let name = ui::text(&screen["template"], "name");
            let fields = vec![kit::describe("Deploy", &format!("Deploy {name} to this environment.")), service::server_field(screen)];
            // Without the list nobody knows where it would go, so there is only another try.
            let known = screen["serversError"].is_null();
            let action = if known { view.submit("Deploy", "deploy-template", Value::Null) } else { view.action("Retry Loading Servers", "refresh", Value::Null) };
            Page::new("Deploy Template", kit::form(fields, vec![action]))
        }
        "preview" => preview_page(screen, view),
        _ => return None,
    })
}

fn projects_page(screen: &Value, view: &mut View) -> Page {
    let on = ui::text(screen, "on");
    let all = kit::array(&screen["projects"]);
    let mut used: Vec<Value> = vec![];
    for tag in all.iter().flat_map(|project| kit::array(&project["tags"])) {
        if !used.iter().any(|one| one["id"] == tag["id"]) {
            used.push(tag.clone());
        }
    }
    used.sort_by_key(|tag| ui::text(tag, "name").to_lowercase());
    // A remembered tag that no project has any more is ignored.
    let active = used.iter().find(|tag| tag["id"] == screen["filter"]);
    let fits = |project: &&Value| active.is_none_or(|tag| kit::array(&project["tags"]).iter().any(|one| one["id"] == tag["id"]));
    let words = |project: &&Value| {
        let tags: Vec<&str> = kit::array(&project["tags"]).iter().map(|tag| ui::text(tag, "name")).collect();
        format!("{} {}", ui::text(project, "name"), tags.join(" "))
    };
    let (rows, hidden) = kit::window(screen, all.iter().filter(fits), words);
    let create = |view: &mut View| view.action("Create Project", "push", json!({"kind": "project-form", "on": on}));
    let mut children = vec![];
    for project in rows {
        let (id, name) = (ui::text(project, "id"), ui::text(project, "name"));
        let envs = kit::array(&project["envs"]);
        let base = json!({"on": on, "project": id, "projectName": name});
        let services = |env: Value, title: &Value| kit::listing("services", kit::with(base.clone(), json!({"env": env, "envName": title})));
        let modern = project["modern"] == true;
        // One environment needs no choice.
        let (open, screen_below) = match envs {
            _ if !modern => ("Services", services(json!(""), &project["name"])),
            [only] => ("Services", services(only["id"].clone(), &only["name"])),
            _ => ("Environments", kit::listing("environments", base.clone())),
        };
        let subtitle = if modern { kit::plural(envs.len(), "environment") } else { kit::plural(whole(&project["count"]), "service") };
        let visit = project_key(&screen["on"], id);
        let mut actions = vec![view.action(open, "go", json!({"visit": visit, "screen": screen_below})), create(view)];
        if !used.is_empty() {
            actions.push(view.action("Filter by Tag", "push", kit::listing("tag-filter", json!({"on": on, "tags": used, "filter": active.map(|tag| tag["id"].clone())}))));
            kit::key(view, &["cmd", "shift"], "t");
        }
        if screen["taggable"] == true {
            actions.push(view.action("Edit Tags", "push", kit::listing("tags", json!({"on": on, "project": id, "name": name}))));
            kit::key(view, &["cmd"], "t");
        }
        actions.push(kit::refresh(view));
        let home = envs.iter().find(|env| env["main"] == true).or(envs.first());
        let page = match home {
            Some(env) => api::panel(ui::text(screen, "panel"), &["dashboard", "project", id, "environment", ui::text(env, "id")]),
            None if modern => None,
            None => api::panel(ui::text(screen, "panel"), &["dashboard", "project", id]),
        };
        if let Some(url) = page {
            actions.push(view.action("Open in Dokploy", "web", json!({"visit": visit, "url": url})));
            kit::key(view, &["cmd", "shift"], "o");
        }
        actions.push(kit::danger(view, "Delete Project", "delete-project", json!({"id": id, "name": name, "count": project["count"]})));
        let mut accessories: Vec<Value> = kit::array(&project["tags"]).iter().map(|tag| kit::tag(ui::text(tag, "name"), ui::text(tag, "color"))).collect();
        accessories.push(kit::note(kit::moment(ui::text(project, "createdAt"), kit::DAY)));
        children.push(Row { id, title: name, subtitle: &subtitle, icon: json!("📘"), accessories, actions }.build());
    }
    if children.is_empty() {
        let ids = [create(view), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Projects", "This instance has no projects yet.", &ids));
    }
    let (title, hint) = match active {
        Some(tag) => (format!("Projects - {}", ui::text(tag, "name")), format!("Search projects tagged {}", ui::text(tag, "name"))),
        None => ("Projects".into(), "Search projects".into()),
    };
    children.extend(super::instance_menu(screen, view));
    Page::new(title, kit::searchable(screen, &hint, hidden, children))
}

fn whole(value: &Value) -> usize {
    value.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
}

fn environments_page(screen: &Value, view: &mut View) -> Page {
    let project = ui::text(screen, "project");
    let (rows, hidden) = kit::window(screen, kit::array(&screen["envs"]).iter(), |env| ui::text(env, "name").into());
    let create = |view: &mut View| view.action("Create Environment", "push", json!({"kind": "environment-form", "on": screen["on"], "project": project}));
    let mut children = vec![];
    for env in rows {
        let (id, name) = (ui::text(env, "id"), ui::text(env, "name"));
        let below = json!({"on": screen["on"], "project": project, "projectName": screen["projectName"], "env": id, "envName": name});
        let mut actions = vec![view.action("Services", "push", kit::listing("services", below)), create(view)];
        if let Some(url) = api::panel(ui::text(screen, "panel"), &["dashboard", "project", project, "environment", id]) {
            actions.push(view.action("Open in Dokploy", "open", url));
            kit::key(view, &["cmd", "shift"], "o");
        }
        actions.push(kit::refresh(view));
        actions.push(kit::danger(view, "Delete Environment", "delete-environment", json!({"id": id, "name": name, "count": env["count"]})));
        let accessories = vec![kit::note(kit::moment(ui::text(env, "createdAt"), kit::DAY))];
        children.push(Row { id, title: name, subtitle: &kit::plural(whole(&env["count"]), "service"), icon: json!("📗"), accessories, actions }.build());
    }
    if children.is_empty() {
        let ids = [create(view), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Environments", "This project has no environments yet.", &ids));
    }
    Page::new(format!("{} - Environments", ui::text(screen, "projectName")), kit::searchable(screen, "Search environments", hidden, children))
}

fn services_page(screen: &Value, view: &mut View) -> Page {
    let words = |service: &&Value| format!("{} {} {}", ui::text(service, "name"), ui::text(service, "appName"), ui::text(service, "type"));
    let (rows, hidden) = kit::window(screen, kit::array(&screen["services"]).iter(), words);
    let below = json!({"on": screen["on"], "project": screen["project"], "env": screen["env"], "envName": screen["envName"]});
    let create = |view: &mut View| {
        let mut ids = vec![
            view.action("Create Application", "push", kit::with(json!({"kind": "application-form"}), below.clone())),
            view.action("Create Database", "push", kit::with(json!({"kind": "database-form", "engine": "postgres"}), below.clone())),
        ];
        // Templates need a real environment, which old versions do not have.
        if !ui::text(screen, "env").is_empty() {
            ids.push(view.action("Create from Template", "push", kit::listing("templates", below.clone())));
        }
        ids
    };
    let mut children = vec![];
    for service in rows {
        let (kind, name) = (ui::text(service, "type"), ui::text(service, "name"));
        let mut actions = life_actions(view, service);
        actions.push(view.action("View Logs", "go", super::go(logs_screen(service), service)));
        actions.extend(service::view_actions(view, service));
        actions.extend(website_actions(view, service, service_page(service)));
        actions.extend(create(view));
        actions.push(kit::refresh(view));
        actions.push(kit::danger(view, "Delete Service", "delete-service", service.clone()));
        let mut row = Row { id: &super::service_key(service), title: name, icon: super::glyph(service), accessories: vec![super::status_icon(ui::text(service, "status"))], actions, ..Row::default() }.build();
        let facts = vec![
            kit::fact("Name", name),
            kit::fact("Application Name", ui::text(service, "appName")),
            kit::fact("Created", kit::moment(ui::text(service, "createdAt"), kit::MINUTE)),
            kit::fact("Type", kind),
        ];
        kit::aside(&mut row, &ui::escape_markdown(ui::text(service, "description")), facts);
        children.push(row);
    }
    let shown = !children.is_empty();
    if !shown {
        let mut ids = create(view);
        ids.push(kit::refresh(view));
        children.push(kit::nothing(screen, "No Services", "Create the first service of this environment.", &ids));
    }
    let mut root = kit::searchable(screen, "Search services", hidden, children);
    root["props"]["isShowingDetail"] = json!(shown);
    Page::new(format!("{} - Services", ui::text(screen, "envName")), root)
}

/// The fields that applications and databases share.
fn service_fields(screen: &Value, example: &str) -> Vec<Value> {
    vec![
        kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": example})),
        service::server_field(screen),
        kit::field("TextField", "appName", "App Name", screen, json!(text::app_name(ui::text(screen, "envName"))), json!({"placeholder": "my-app"})),
        kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": "What the service does"})),
    ]
}

fn has_name(engine: &str) -> bool {
    matches!(engine, "postgres" | "mariadb" | "mysql")
}

fn has_root(engine: &str) -> bool {
    matches!(engine, "mariadb" | "mysql")
}

fn database_form(screen: &Value, view: &mut View) -> Page {
    let engine = ui::text(screen, "engine");
    let options: Vec<Value> = ENGINES.iter().map(|engine| json!(engine)).collect();
    let mut choice = kit::field("Dropdown", "dbType", "Database", screen, json!(engine), json!({"options": options, "value": engine, "actionId": kit::live(view, "engine")}));
    choice["props"]["defaultValue"] = json!(engine);
    let mut fields = vec![choice];
    fields.extend(service_fields(screen, "Database"));
    if has_name(engine) {
        fields.push(kit::field("TextField", "databaseName", "Database Name", screen, json!(""), json!({"placeholder": "app"})));
    }
    if engine != "redis" {
        fields.push(kit::field("TextField", "databaseUser", "Database User", screen, json!(""), json!({"placeholder": engine})));
    }
    fields.push(kit::field("PasswordField", "databasePassword", "Database Password", screen, json!(""), json!({})));
    if has_root(engine) {
        fields.push(kit::field("PasswordField", "databaseRootPassword", "Database Root Password", screen, json!(""), json!({})));
    }
    Page::new("Create Database", kit::form(fields, vec![view.submit("Create", "create-database", Value::Null)]))
}

fn templates_page(screen: &Value, view: &mut View) -> Page {
    let marked = |one: &&Value| kit::array(&screen["bookmarks"]).contains(&one["id"]);
    let all = kit::array(&screen["templates"]);
    let sorted = all.iter().filter(marked).chain(all.iter().filter(|one| !marked(one)));
    let words = |one: &&Value| format!("{} {} {}", ui::text(one, "name"), ui::text(one, "description"), kit::strings(&one["tags"]).join(" "));
    let (rows, hidden) = kit::window(screen, sorted, words);
    let (mut first, mut rest) = (vec![], vec![]);
    for one in rows {
        let below = json!({"on": screen["on"], "env": screen["env"], "template": one});
        let starred = marked(&one);
        let mut actions = vec![
            view.action("Deploy", "push", kit::with(json!({"kind": "template-form", "levels": 2}), below.clone())),
            view.action("Preview", "push", kit::with(json!({"kind": "preview"}), below)),
            view.action(if starred { "Remove Bookmark" } else { "Add Bookmark" }, "bookmark", one["id"].clone()),
        ];
        kit::link(view, &mut actions, "Open on GitHub", ui::text(one, "github"));
        actions.push(kit::refresh(view));
        let icon = one["logo"].as_str().map_or(json!("📦"), |url| json!({"source": url}));
        let accessories = kit::array(&one["tags"]).iter().take(2).map(|tag| kit::tag(tag.as_str().unwrap_or_default(), "secondary-text")).collect();
        let row = Row { id: ui::text(one, "id"), title: ui::text(one, "name"), subtitle: ui::text(one, "description"), icon, accessories, actions }.build();
        if starred { first.push(row) } else { rest.push(row) }
    }
    let mut children = vec![];
    if first.is_empty() && rest.is_empty() {
        let ids = [kit::refresh(view)];
        children.push(kit::nothing(screen, "No Templates", "The list of templates is empty.", &ids));
    } else if first.is_empty() {
        children = rest;
    } else {
        children.push(ui::section("Bookmarked", first));
        children.push(ui::section("All Templates", rest));
    }
    Page::new("Templates", kit::searchable(screen, "Search templates", hidden, children))
}

fn preview_page(screen: &Value, view: &mut View) -> Page {
    let (template, result) = (&screen["template"], &screen["result"]);
    let mut parts = vec![];
    if let Some(logo) = template["logo"].as_str() {
        parts.push(format!("![logo]({logo}?raycast-width=64)"));
    }
    parts.push(format!("# {}", ui::escape_markdown(ui::text(template, "name"))));
    parts.push(ui::escape_markdown(ui::text(template, "description")));
    parts.push("---".into());
    parts.push("*The passwords and domains below are samples. Deploying makes new ones.*".into());
    let before = parts.len();
    let domains: Vec<String> = kit::array(&result["domains"])
        .iter()
        .map(|domain| {
            let path = Some(ui::text(domain, "path")).filter(|path| *path != "/").unwrap_or_default();
            let host = if ui::text(domain, "host").is_empty() { "(no host)" } else { ui::text(domain, "host") };
            let target = ui::escape_markdown(&ui::clean_line(&format!("{host}{path}"), 500));
            format!("- **{}** → {target} (port {})", ui::escape_markdown(&line(domain, "serviceName")), kit::id(&domain["port"]))
        })
        .collect();
    if !domains.is_empty() {
        parts.push(format!("## Domains\n{}", domains.join("\n")));
    }
    let envs = kit::strings(&result["envs"]);
    if !envs.is_empty() {
        parts.push(format!("## Environment Variables\n{}", kit::fenced("", &envs.join("\n"))));
    }
    let mounts: Vec<String> = kit::array(&result["mounts"])
        .iter()
        .map(|mount| format!("### {}\n{}", ui::escape_markdown(&line(mount, "filePath")), kit::fenced("", &ui::bounded(ui::text(mount, "content"), 100_000))))
        .collect();
    if !mounts.is_empty() {
        parts.push(format!("## Mounts\n{}", mounts.join("\n\n")));
    }
    if parts.len() == before {
        parts.push("This template has no domains, variables or files of its own.".into());
    }
    let mut actions = vec![
        view.action("Deploy", "push", json!({"kind": "template-form", "levels": 3, "on": screen["on"], "env": screen["env"], "template": template})),
        view.action("Regenerate Preview", "refresh", Value::Null),
    ];
    kit::link(view, &mut actions, "Open on GitHub", ui::text(template, "github"));
    let facts = vec![
        kit::fact("Version", ui::text(template, "version")),
        Fact::Tags("Tags".into(), kit::strings(&template["tags"])),
        Fact::Line,
        kit::linked("GitHub", "Open", ui::text(template, "github")),
        kit::linked("Website", "Open", ui::text(template, "website")),
        kit::linked("Docs", "Open", ui::text(template, "docs")),
    ];
    Page::new(format!("{} Preview", ui::text(template, "name")), kit::detail(&parts.join("\n\n"), facts, actions))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Option<Result<After, Fault>> {
    Some(match verb {
        "filter" => filter(ctx, data).await,
        "tag" => tag(ctx, data, screen).await,
        "create-tag" => create_tag(ctx, payload, screen).await,
        "create-scope" => create_scope(ctx, payload, screen).await,
        "delete-project" | "delete-environment" => delete_scope(ctx, verb == "delete-project", data, screen).await,
        "engine" => {
            let engine = kit::given(payload, "value");
            if ENGINES.iter().any(|(known, _)| *known == engine) {
                screen["engine"] = json!(engine);
            }
            Ok(After::Redraw)
        }
        "create-application" => create_application(ctx, payload, screen).await,
        "create-database" => create_database(ctx, payload, screen).await,
        "bookmark" => bookmark(ctx, data, screen).await,
        "deploy-template" => deploy_template(ctx, payload, screen).await,
        _ => return None,
    })
}

async fn remember_filter(ctx: &ExtensionContext, on: &str, tag: Value) -> Result<(), Fault> {
    let on = on.to_owned();
    kit::change(ctx, STORE, move |state| {
        if !state["tags"].is_object() {
            state["tags"] = json!({});
        }
        state["tags"][on.as_str()] = tag;
        Ok(())
    })
    .await
}

async fn filter(ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
    remember_filter(ctx, ui::text(data, "on"), data["tag"].clone()).await?;
    kit::done("Projects Filtered", if data["tag"].is_null() { "All projects are shown" } else { ui::text(data, "name") })
}

/// Both routes name the wanted state, so a row that is out of date cannot turn a tag the wrong way.
async fn assign(api: &Api, project: &Value, tag: &Value) -> Result<(), Fault> {
    match api.post("tag.assignToProject", json!({"projectId": project, "tagId": tag})).await {
        // The project already has it, which is what was asked for.
        Err(fault) if fault.title != "Conflict" => Err(fault),
        _ => Ok(()),
    }
}

async fn tag(ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
    let api = Api::of(ctx, ui::text(screen, "on")).await?;
    let name = ui::text(data, "name");
    if data["on"] != true {
        assign(&api, &screen["project"], &data["id"]).await?;
        return kit::changed("Tag Added", name);
    }
    api.post("tag.removeFromProject", json!({"projectId": screen["project"], "tagId": data["id"]})).await?;
    let state = kit::saved(ctx, STORE).await?;
    let on = ui::text(screen, "on");
    // A filter for a tag that no project has would come back by itself one day.
    if state["tags"][on] == data["id"] && data["elsewhere"] != true {
        remember_filter(ctx, on, Value::Null).await?;
    }
    kit::changed("Tag Removed", name)
}

async fn create_tag(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (name, color) = (kit::given(payload, "name").to_owned(), kit::given(payload, "color"));
    if let Err(error) = text::tag_name(&name) {
        return Err(kit::invalid(screen, payload, &[("name", error.into())]));
    }
    let color = if COLORS.iter().any(|(known, _)| *known == color) { color } else { COLORS[0].0 };
    kit::typed(screen, payload);
    let api = Api::of(ctx, ui::text(screen, "on")).await?;
    let made = api.post("tag.create", json!({"name": name, "color": color})).await?;
    match assign(&api, &screen["project"], &made["tagId"]).await {
        Ok(()) => kit::done("Tag Created and Added", name),
        Err(fault) => kit::done("Tag Created, but Not Added", fault.message),
    }
}

async fn create_scope(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let project = screen["kind"] == "project-form";
    let name = kit::given(payload, "name").to_owned();
    if name.is_empty() {
        return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
    }
    kit::typed(screen, payload);
    let mut body = json!({"name": name, "description": kit::given(payload, "description")});
    if !project {
        body["projectId"] = screen["project"].clone();
    }
    let api = Api::of(ctx, ui::text(screen, "on")).await?;
    api.post(if project { "project.create" } else { "environment.create" }, body).await?;
    kit::done(if project { "Project Created" } else { "Environment Created" }, name)
}

async fn delete_scope(ctx: &ExtensionContext, project: bool, data: &Value, screen: &Value) -> Result<After, Fault> {
    let (what, route, field) = if project { ("Project", "project.remove", "projectId") } else { ("Environment", "environment.remove", "environmentId") };
    if whole(&data["count"]) > 0 {
        return Err(Fault::titled(&format!("{what} Not Deleted"), "It still has services. Delete them first."));
    }
    let name = ui::text(data, "name");
    if !kit::confirm(ctx, &format!("Delete This {what}?"), &format!("“{name}” is deleted from Dokploy. This cannot be undone."), "Delete").await? {
        return Ok(After::Stay);
    }
    Api::of(ctx, ui::text(screen, "on")).await?.post(route, json!({field: data["id"]})).await?;
    kit::changed(&format!("{what} Deleted"), name)
}

/// What the fields of a new service say, and which of them are wrong.
fn new_service(screen: &Value, payload: &Value) -> (Value, Vec<(&'static str, String)>) {
    let mut body = json!({"name": kit::given(payload, "name"), "appName": kit::given(payload, "appName"), "description": kit::given(payload, "description"), "projectId": screen["project"]});
    if !ui::text(screen, "env").is_empty() {
        body["environmentId"] = screen["env"].clone();
    }
    if !kit::given(payload, "serverId").is_empty() {
        body["serverId"] = json!(kit::given(payload, "serverId"));
    }
    let mut errors = vec![];
    for (field, error) in [("name", "Enter a name"), ("appName", "Enter an app name")] {
        if kit::given(payload, field).is_empty() {
            errors.push((field, error.to_owned()));
        }
    }
    (body, errors)
}

async fn create_application(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (body, errors) = new_service(screen, payload);
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    Api::of(ctx, ui::text(screen, "on")).await?.post("application.create", body).await?;
    kit::done("Application Created", kit::given(payload, "name"))
}

async fn create_database(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let safe = super::without(payload, &["databasePassword", "databaseRootPassword"]);
    let engine = kit::given(payload, "dbType").to_owned();
    if !ENGINES.iter().any(|(known, _)| *known == engine) {
        return Err(kit::invalid(screen, &safe, &[("dbType", "Choose a database".into())]));
    }
    screen["engine"] = json!(engine);
    let (mut body, mut errors) = new_service(screen, payload);
    let wanted = [
        ("databaseName", has_name(&engine), "Enter the name of the database"),
        ("databaseUser", engine != "redis", "Enter a user name"),
        ("databasePassword", true, "Enter a password"),
        ("databaseRootPassword", has_root(&engine), "Enter a password for root"),
    ];
    for (field, _, error) in wanted.iter().filter(|(_, needed, _)| *needed) {
        // A password may begin or end with a space.
        let value = ui::text(&payload["formValues"], field);
        if value.trim().is_empty() {
            errors.push((*field, (*error).to_owned()));
        }
        body[*field] = json!(if field.contains("Password") { value } else { value.trim() });
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, &safe, &errors));
    }
    kit::typed(screen, &safe);
    let secret = [ui::text(&body, "databasePassword").to_owned(), ui::text(&body, "databaseRootPassword").to_owned()];
    let made = Api::of(ctx, ui::text(screen, "on")).await?.post(&format!("{engine}.create"), body).await;
    made.map_err(|fault| Fault { message: kit::redact(&fault.message, &[&secret[0], &secret[1]]), ..fault })?;
    kit::done("Database Created", kit::given(payload, "name"))
}

async fn bookmark(ctx: &ExtensionContext, id: &Value, screen: &mut Value) -> Result<After, Fault> {
    let id = id.clone();
    screen["bookmarks"] = kit::change(ctx, STORE, move |state| {
        let mut all = kit::array(&state["bookmarks"]).to_vec();
        match all.iter().position(|one| *one == id) {
            Some(at) => drop(all.remove(at)),
            None => all.push(id),
        }
        state["bookmarks"] = json!(all);
        Ok(state["bookmarks"].clone())
    })
    .await?;
    Ok(After::Redraw)
}

async fn deploy_template(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    if !screen["serversError"].is_null() {
        return Err("Load the list of servers first".into());
    }
    kit::typed(screen, payload);
    let mut body = json!({"environmentId": screen["env"], "id": screen["template"]["id"]});
    if !kit::given(payload, "serverId").is_empty() {
        body["serverId"] = json!(kit::given(payload, "serverId"));
    }
    let api = Api::of(ctx, ui::text(screen, "on")).await?;
    api.send("compose.deployTemplate", body, api::LONG, None).await.map_err(|fault| Fault { title: "Could Not Deploy".into(), ..fault })?;
    // Back to the services, where the new stack appears.
    Ok(After::Done(whole(&screen["levels"]), "Template Deployed".into(), ui::text(&screen["template"], "name").into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_files_have_plain_names() {
        assert_eq!(template_file("n8n", "logo.svg").as_deref(), Some("https://templates.dokploy.com/blueprints/n8n/logo.svg"));
        for (id, name) in [("..", "a"), ("a/b", "a"), ("a", ""), ("a", "x?y"), ("a", "../b"), ("é", "a")] {
            assert_eq!(template_file(id, name), None, "{id} {name}");
        }
    }

    #[test]
    fn projects_keep_only_what_is_shown() {
        let slim = slim(&json!({
            "projectId": "p", "name": "Сайт 🚀", "env": "SECRET=1", "projectTags": [{"tag": {"tagId": "t", "name": "prod", "color": "#fff"}}, null],
            "environments": [{"environmentId": "e", "name": "main", "env": "SECRET=2", "redis": [{"redisId": "r"}]}],
        }));
        assert_eq!((&slim["count"], &slim["envs"][0]["count"], &slim["tags"]), (&json!(1), &json!(1), &json!([{"id": "t", "name": "prod", "color": "#fff"}])));
        assert!(!slim.to_string().contains("SECRET"));
    }
}
