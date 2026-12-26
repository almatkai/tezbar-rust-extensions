//! Zeabur: projects, services, servers, templates, documentation, uploads and email.
//!
//! The command for the AI Hub is gone, because Zeabur shut that service down in September 2026.
mod api;
mod deploy;
mod email;
pub mod menus;

use crate::{
    kit::{self, text, After, App, Fact, Fault, Pairs, Row, View},
    tray,
};
use api::{SERVICE, SITE};
use menus::{Deployments, Projects};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const DOCS: &str = "https://raw.githubusercontent.com/ridemountainpig/raycast-zeabur-docs-api/main";
const TEMPLATES: &str = "query { templates { edges { node { code name description iconURL deploymentCnt services { name } } } } }";
const USAGE: &str = "query ($project: ObjectID!) { projectUsage(projectID: $project, usageGroupByEntity: CATEGORY) { usages { usage } } }";
const SERVERS: &str = "query { servers { _id name ip continent country city } }";
const SERVER: &str = "query ($server: ObjectID!) { server(_id: $server) { status { isOnline totalCPU totalMemory usedCPU usedMemory } } }";
const DEPLOYMENTS: &str = "query ($service: ObjectID!, $env: ObjectID!) { recent: deployments(serviceID: $service, environmentID: $env, perPage: 5) { edges { node { _id status commitMessage createdAt } } } running: deployments(serviceID: $service, environmentID: $env, perPage: 1, filter: RUNNING) { edges { node { _id status commitMessage createdAt } } } }";
const SORTS: [(&str, &str); 2] = [("createTime", "Create Time"), ("projectName", "Project Name")];

/// Verb, label, field of the interface, question, button and what is said afterwards.
const CHANGES: [(&str, &str, &str, &str, &str, &str); 4] = [
    ("suspend", "Suspend Service", "suspendService", "It stops and nobody can reach it until you start it again.", "Suspend", "The service is suspended"),
    ("redeploy", "Redeploy Service", "redeployService", "It is built and started again, and may be unreachable for a while.", "Redeploy", "The service is being redeployed"),
    ("restart", "Restart Service", "restartService", "It may be unreachable for a moment.", "Restart", "The service is restarting"),
    ("delete-service", "Delete Service", "deleteService", "The service and its data are deleted. This cannot be undone.", "Delete", "The service was deleted"),
];

struct Zeabur;

fn picture(url: &Value, fallback: &str) -> Value {
    let url = url.as_str().and_then(web::safe_link).filter(|url| url.starts_with("https://"));
    url.map_or_else(|| kit::icon(fallback, "primaryText"), |url| json!({"source": url}))
}

/// A path without the prefix that Windows puts in front of it.
fn plain(path: &str) -> &str {
    path.strip_prefix(r"\\?\").filter(|rest| !rest.starts_with("UNC")).unwrap_or(path)
}

// ---------------------------------------------------------------- what the screens fetch

async fn load_projects(ctx: &ExtensionContext, token: &str, screen: &mut Value) -> Result<(), Fault> {
    let mut projects = api::projects(token).await?;
    let server = text(screen, "server").to_owned();
    if !server.is_empty() {
        projects.retain(|project| text(project, "region").contains(&server));
    }
    let jobs = projects.iter().map(|project| {
        let (token, id) = (token.to_owned(), text(project, "id").to_owned());
        let free = text(project, "region").contains("server");
        async move {
            if free {
                return Some("Free".to_owned());
            }
            let answer = api::ask(&token, USAGE, json!({"project": id})).await.ok()?;
            let sum: f64 = answer["projectUsage"]["usages"].as_array()?.iter().filter_map(|usage| usage["usage"].as_f64()).sum();
            Some(format!("${sum:.2}"))
        }
    });
    let usages = kit::gather(jobs.collect()).await;
    for (project, usage) in projects.iter_mut().zip(usages) {
        if let Some(project) = project.as_object_mut() {
            project.insert("usage".into(), json!(usage.flatten().unwrap_or_default()));
        }
    }
    if !screen["sort"].is_string() {
        let saved = kit::saved(ctx, "sort").await;
        screen["sort"] = json!(SORTS.iter().find(|(value, _)| saved == *value).unwrap_or(&SORTS[0]).0);
    }
    screen["rows"] = projects.into();
    Ok(())
}

async fn load_servers(token: &str, screen: &mut Value) -> Result<(), Fault> {
    let answer = api::ask(token, SERVERS, json!({})).await?;
    let servers = kit::rows(&answer["servers"], SERVICE)?;
    let jobs = servers.iter().map(|server| {
        let (token, id) = (token.to_owned(), kit::show(&server["_id"]));
        async move { api::ask(&token, SERVER, json!({"server": id})).await.map(|answer| answer["server"]["status"].clone()).unwrap_or_default() }
    });
    let states = kit::gather(jobs.collect()).await;
    let rows = servers.iter().zip(states).map(|(server, state)| {
        let part = |name: &str| kit::show(&server[name]);
        json!({"id": part("_id"), "name": part("name"), "ip": part("ip"), "place": [part("city"), part("country")], "state": state})
    });
    screen["rows"] = rows.filter(|server| !text(server, "id").is_empty()).collect();
    Ok(())
}

async fn load_templates(screen: &mut Value) -> Result<(), Fault> {
    let answer = api::ask("", TEMPLATES, json!({})).await?;
    let slim = |node: Value| {
        json!({
            "code": kit::show(&node["code"]), "name": kit::show(&node["name"]), "about": ui::clean_line(text(&node, "description"), 300), "icon": node["iconURL"],
            "used": node["deploymentCnt"].as_u64().unwrap_or_default(), "services": kit::array(&node["services"]).len(),
        })
    };
    screen["rows"] = api::nodes(&answer["templates"])?.into_iter().map(slim).filter(|template| !text(template, "code").is_empty()).collect();
    Ok(())
}

/// Sections with their topics, in the order of the documentation.
type Docs = Pairs<Pairs<Pairs<Value>>>;

async fn load_docs(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let source = "The list of the documentation";
    let languages = kit::rows(&kit::fetch(&format!("{DOCS}/zeabur-docs-language.json"), source).await?, source)?;
    let languages: Vec<Value> = languages.iter().map(|language| json!([kit::show(&language["locale"]), kit::show(&language["name"])])).filter(|language| language[0] != "").collect();
    if !screen["language"].is_string() {
        screen["language"] = kit::saved(ctx, "language").await;
    }
    let known = languages.iter().find(|language| language[0] == screen["language"]).or(languages.first()).ok_or_else(|| kit::unreadable(source))?;
    let chosen = known[0].clone();
    let reply = kit::read(|| Request::get(format!("{DOCS}/zeabur-docs.json")).follow()).await?;
    if !reply.ok() {
        return Err(kit::refused(reply.status, source));
    }
    let Pairs(all) = serde_json::from_slice::<Docs>(&reply.body).map_err(|_| kit::unreadable(source))?;
    let mut rows = vec![];
    for (_, Pairs(sections)) in all.into_iter().filter(|(locale, _)| chosen == locale.as_str()) {
        for (section, Pairs(topics)) in sections {
            for (topic, url) in topics {
                if let Some(url) = url.as_str().and_then(web::safe_link) {
                    rows.push(json!([ui::clean_line(&section, 200), ui::clean_line(&topic, 300), url]));
                }
            }
        }
    }
    screen["languages"] = languages.into();
    screen["language"] = chosen;
    screen["rows"] = rows.into();
    Ok(())
}

/// The folder that is selected in the file manager, when it is only one.
async fn selected_folder(ctx: &ExtensionContext) -> Vec<String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": true})).await.unwrap_or_default();
    let paths = if reply.is_array() { &reply } else { &reply["paths"] };
    let Some(path) = kit::array(paths).first().filter(|_| kit::array(paths).len() == 1).and_then(Value::as_str) else { return vec![] };
    let path = path.to_owned();
    kit::blocking(move || deploy::folder(&path).is_ok().then_some(path)).await.ok().flatten().into_iter().collect()
}

// ---------------------------------------------------------------- the screens

fn projects_page(screen: &Value, view: &mut View) -> (String, Value) {
    let mut rows = kit::array(&screen["rows"]).to_vec();
    if screen["sort"] == "projectName" {
        rows.sort_by_key(|project| text(project, "name").to_lowercase());
    } else {
        // The ids begin with the time at which the project was made.
        rows.sort_by(|a, b| text(a, "id").cmp(text(b, "id")));
    }
    let title = if text(screen, "server").is_empty() { "Manage Projects".to_owned() } else { format!("Projects on {}", text(screen, "name")) };
    let (found, more) = kit::visible(screen, &rows, |project| format!("{} {} {}", text(project, "name"), text(project, "city"), text(project, "country")));
    let mut items = vec![];
    for project in &found {
        let (id, name, url) = (text(project, "id"), text(project, "name"), api::project_url(text(project, "id")));
        let mut actions = vec![];
        if !text(project, "env").is_empty() {
            actions.push(view.action("View Services", "push", json!({"view": "services", "search": "here", "project": id, "env": project["env"], "name": name})));
        }
        actions.extend([kit::open(view, "Open Project Page", &url), kit::copy(view, "Copy Project Link", &url, "Link copied")]);
        actions.push(view.action("Delete Project", "delete-project", json!({"id": id, "name": name})));
        kit::shortcut(view, &["cmd", "shift"], "d");
        actions.push(kit::refresh(view));
        let provider = text(project, "provider");
        let usage = if provider.is_empty() { "" } else { text(project, "usage") };
        let extras = [usage, provider, text(project, "country"), text(project, "city")].map(str::to_owned).to_vec();
        items.push(Row { id, title: name, icon: picture(&project["icon"], "▣"), extras, actions, ..Row::default() }.build());
    }
    if items.is_empty() {
        let message = if rows.is_empty() { "There is no project here yet." } else { "No project has these words." };
        let ids = [kit::open(view, "Open Zeabur", &format!("{SITE}/projects")), kit::refresh(view)];
        items.push(kit::nothing("No Projects Found", message, &ids));
    }
    (title, kit::list(items, kit::props(screen, "Search projects", more)))
}

fn services_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (project, env) = (text(screen, "project"), text(screen, "env"));
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |service| format!("{} {} {}", text(service, "name"), text(service, "group"), text(service, "status")));
    let mut items = vec![];
    for service in found {
        let (id, name, status) = (text(service, "id"), text(service, "name"), text(service, "status"));
        let mut actions = vec![
            view.action("View Deployments", "push", json!({"view": "deployments", "search": "here", "project": project, "env": env, "service": id, "name": name})),
            kit::open(view, "Open Service Page", &api::service_url(project, id, env)),
        ];
        let domain = text(service, "domain");
        if !domain.is_empty() {
            actions.push(kit::open(view, "Open Service Domain", &format!("https://{domain}")));
            kit::shortcut(view, &["cmd"], "d");
        }
        for (verb, label, ..) in CHANGES {
            actions.push(view.action(label, verb, json!({"id": id, "name": name})));
        }
        kit::shortcut(view, &["cmd", "shift"], "d");
        actions.push(kit::refresh(view));
        let icon = kit::icon(menus::mark(status), if status == "RUNNING" { "green" } else { "secondaryText" });
        items.push(Row { id, title: name, icon, extras: vec![text(service, "group").into(), status.into()], actions, ..Row::default() }.build());
    }
    if items.is_empty() {
        let refresh = kit::refresh(view);
        items.push(kit::nothing("No Services Found", if text(screen, "query").is_empty() { "This project has no services." } else { "No service has these words." }, &[refresh]));
    }
    (format!("Services of {}", text(screen, "name")), kit::list(items, kit::props(screen, "Search services", more)))
}

fn deployments_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (project, env, service) = (text(screen, "project"), text(screen, "env"), text(screen, "service"));
    let query = text(screen, "query");
    let mut rows = vec![];
    for (part, headline) in [("running", "Latest Running Deployment"), ("recent", "History")] {
        for (at, deployment) in kit::array(&screen[part]).iter().enumerate() {
            let (id, status, message) = (text(deployment, "id"), text(deployment, "status"), text(deployment, "message"));
            if !kit::matches(query, &format!("{status} {message}")) {
                continue;
            }
            let url = api::deployment_url(project, service, id, env);
            let actions = vec![kit::open(view, "Open Deployment Page", &url), kit::copy(view, "Copy Link", &url, "Link copied"), kit::refresh(view)];
            let icon = kit::icon(menus::mark(status), if status == "RUNNING" { "green" } else { "secondaryText" });
            let short: String = message.chars().take(80).collect();
            rows.push((headline.to_owned(), Row { id: &format!("{part}{at}"), title: status, subtitle: &short, icon, extras: vec![api::ago(&deployment["at"])], actions }.build()));
        }
    }
    let children = if rows.is_empty() {
        let refresh = kit::refresh(view);
        vec![kit::nothing("No Deployments Found", "Nothing to show here.", &[refresh])]
    } else {
        kit::sections(rows)
    };
    (format!("Deployments of {}", text(screen, "name")), kit::list(children, kit::props(screen, "Search deployments", false)))
}

fn servers_page(screen: &Value, view: &mut View) -> (String, Value) {
    let buy = "https://zeabur.com/servers/buy";
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |server| format!("{} {} {} {}", text(server, "name"), text(server, "ip"), kit::show(&server["place"][0]), kit::show(&server["place"][1])));
    let mut items = vec![];
    for server in found {
        let (id, name, ip, state) = (text(server, "id"), text(server, "name"), text(server, "ip"), &server["state"]);
        let mut actions = vec![
            kit::open(view, "Open Server Page", &format!("{SITE}/servers/{}", sdk::encode_component(id))),
            view.action("View Server Projects", "push", json!({"view": "projects", "search": "here", "server": id, "name": name})),
        ];
        if !ip.is_empty() {
            actions.push(kit::copy(view, "Copy IP Address", ip, "Address copied"));
        }
        actions.extend([kit::open(view, "Buy Server", buy), kit::refresh(view)]);
        let place: Vec<String> = kit::array(&server["place"]).iter().map(kit::show).filter(|part| !part.is_empty()).collect();
        let used = |title: &str, used: &str, total: &str, unit: &str| match (state[used].as_f64(), state[total].as_f64()) {
            (Some(used), Some(total)) if total > 0.0 => format!("{title} {used:.0} / {total:.0}{unit}"),
            _ => String::new(),
        };
        let (online, tint) = match state["isOnline"].as_bool() {
            Some(true) => ("Online", "green"),
            Some(false) => ("Offline", "red"),
            None => ("", "secondaryText"),
        };
        let extras = vec![online.into(), ip.into(), place.join(", "), used("CPU", "usedCPU", "totalCPU", "m"), used("Memory", "usedMemory", "totalMemory", " MB")];
        items.push(Row { id, title: name, icon: kit::icon("●", tint), extras, actions, ..Row::default() }.build());
    }
    if items.is_empty() {
        let ids = [kit::open(view, "Buy Server", buy), kit::refresh(view)];
        items.push(kit::nothing("No Servers Found", if text(screen, "query").is_empty() { "Your account has no servers." } else { "No server has these words." }, &ids));
    }
    ("Manage Servers".into(), kit::list(items, kit::props(screen, "Search servers", more)))
}

fn templates_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |template| format!("{} {}", text(template, "name"), text(template, "about")));
    let mut items = vec![];
    for template in found {
        let url = format!("{SITE}/templates/{}", sdk::encode_component(text(template, "code")));
        let actions = vec![kit::open(view, "Deploy Template", &format!("{url}/deploy")), kit::open(view, "Open in Browser", &url), kit::copy(view, "Copy Template URL", &url, "Link copied")];
        let extras = vec![format!("{} services", kit::show(&template["services"])), format!("⇩ {}", kit::show(&template["used"]))];
        items.push(Row { id: text(template, "code"), title: text(template, "name"), subtitle: text(template, "about"), icon: picture(&template["icon"], "▣"), extras, actions }.build());
    }
    if items.is_empty() {
        let refresh = kit::refresh(view);
        items.push(kit::nothing("No Templates Found", "No template has these words.", &[refresh]));
    }
    ("Search Templates".into(), kit::list(items, kit::props(screen, "Search templates", more)))
}

fn docs_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |row| format!("{} {}", kit::show(&row[0]), kit::show(&row[1])));
    let mut rows = vec![];
    for (at, row) in found.into_iter().enumerate() {
        let url = kit::show(&row[2]);
        let actions = vec![kit::open(view, "Open in Browser", &url), kit::copy(view, "Copy Documentation URL", &url, "Link copied")];
        rows.push((kit::show(&row[0]), Row { id: &format!("d{at}"), title: &kit::show(&row[1]), icon: kit::icon("document", "primaryText"), actions, ..Row::default() }.build()));
    }
    let children = if rows.is_empty() {
        let refresh = kit::refresh(view);
        vec![kit::nothing("No Pages Found", "No page has these words.", &[refresh])]
    } else {
        kit::sections(rows)
    };
    ("Search Documentation".into(), kit::list(children, kit::props(screen, "Search documentation", more)))
}

fn plan_page(screen: &Value, view: &mut View) -> (String, Value) {
    let names = kit::array(&screen["names"]);
    let total = kit::show(&screen["count"]);
    let mut body = "# Upload this folder?\n\nThe files below are packed and sent to the upload storage of Zeabur (api.zeabur.com names the place). Then a Zeabur page opens, where you choose the project. Nothing has been sent yet.\n".to_owned();
    let delicate = kit::array(&screen["delicate"]);
    if !delicate.is_empty() {
        body += &format!("\n**⚠️ These files may hold passwords or keys.** Name them in the `.gitignore` of the folder if they must not be sent:\n\n{}\n", kit::code_block("", &delicate.iter().map(kit::show).collect::<Vec<_>>().join("\n")));
    }
    let listed: Vec<String> = names.iter().map(|file| format!("{}  ({})", kit::show(&file[0]), kit::show(&file[1]))).collect();
    body += &format!("\n## Files\n\n{}", kit::code_block("", &listed.join("\n")));
    if screen["count"].as_u64().is_some_and(|count| u64::try_from(names.len()).is_ok_and(|shown| count > shown)) {
        body += &format!("\nOnly the first {} of {total} are listed.\n", names.len());
    }
    let facts = vec![
        Fact::Label("Folder", plain(text(screen, "folder")).into()),
        Fact::Label("Goes To", "Zeabur, as a new project".into()),
        Fact::Label("Files", total),
        Fact::Label("Size", kit::show(&screen["size"])),
        Fact::Line,
        Fact::Label("Left Out by Rules", kit::show(&screen["skipped"])),
        Fact::Label("Links Not Followed", kit::show(&screen["links"])),
    ];
    let send = view.action("Upload to Zeabur", "upload", Value::Null);
    ("Deploy Project".into(), kit::detail(&body, facts, vec![send]))
}

impl App for Zeabur {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        match command {
            "search-documentation" => json!({"view": "docs", "search": "here"}),
            "search-templates" => json!({"view": "templates", "search": "here"}),
            "manage-servers" => json!({"view": "servers", "search": "here"}),
            "deploy-project" => json!({"view": "folder"}),
            "send-email" => json!({"view": "email"}),
            _ => json!({"view": "projects", "search": "here"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let preferences = &payload["preferences"];
        match text(screen, "view") {
            "docs" => load_docs(ctx, screen).await,
            "templates" => load_templates(screen).await,
            "projects" => load_projects(ctx, &api::token(preferences)?, screen).await,
            "servers" => load_servers(&api::token(preferences)?, screen).await,
            "services" => {
                let rows = api::services(&api::token(preferences)?, text(screen, "project"), text(screen, "env")).await?;
                screen["rows"] = rows.into();
                Ok(())
            }
            "deployments" => {
                let ids = json!({"service": screen["service"], "env": screen["env"]});
                let answer = api::ask(&api::token(preferences)?, DEPLOYMENTS, ids).await?;
                for part in ["recent", "running"] {
                    screen[part] = api::nodes(&answer[part])?.iter().map(api::deployment).collect();
                }
                Ok(())
            }
            "email" => email::ready(preferences),
            "folder" if !screen["chosen"].is_array() => {
                screen["chosen"] = json!(selected_folder(ctx).await);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "view") {
            "docs" => docs_page(screen, view),
            "templates" => templates_page(screen, view),
            "servers" => servers_page(screen, view),
            "services" => services_page(screen, view),
            "deployments" => deployments_page(screen, view),
            "email" => email::draw(screen, view),
            "plan" => plan_page(screen, view),
            "sent" => {
                let url = text(screen, "url");
                let actions = vec![kit::open(view, "Continue on Zeabur", url), kit::copy(view, "Copy Link", url, "Link copied")];
                ("Deploy Project".into(), kit::detail("# The files are at Zeabur\n\nFinish the project on the page that opens in your browser. If it did not open, use the action below.", vec![], actions))
            }
            "folder" => {
                let submit = view.submit("Look at the Files", "look", Value::Null);
                let picker = json!({"allowMultipleSelection": false, "canChooseDirectories": true, "canChooseFiles": false});
                let fields = vec![
                    kit::field("FilePicker", "folders", "Project Folder", screen, screen["chosen"].clone(), picker),
                    kit::describe("", "Before anything is sent, you see which files it would be. Hidden folders, node_modules, venv, env and everything in the .gitignore of the folder stay out."),
                ];
                ("Deploy Project".into(), kit::form(fields, vec![submit]))
            }
            _ => projects_page(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options = |pairs: &[Value]| pairs.iter().map(|pair| (kit::show(&pair[0]), kit::show(&pair[1]))).collect();
        match text(screen, "view") {
            "projects" => Some(kit::choices(view, "Sort by", if screen["sort"].is_string() { text(screen, "sort") } else { SORTS[0].0 }, SORTS.map(|(value, title)| (value.to_owned(), title.to_owned())).to_vec())),
            "docs" if screen["languages"].is_array() => Some(kit::choices(view, "Language", text(screen, "language"), options(kit::array(&screen["languages"])))),
            _ => None,
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (id, name) = (text(&data, "id"), text(&data, "name"));
        if let Some((_, title, field, about, button, said)) = CHANGES.into_iter().find(|change| change.0 == verb) {
            let token = api::token(&payload["preferences"])?;
            if !kit::confirm(ctx, &format!("{title} \"{name}\"?"), about, button).await? {
                return Ok(After::Redraw);
            }
            let env = text(screen, "env").to_owned();
            let ids: &[(&str, &str)] = if field == "deleteService" { &[("_id", id)] } else { &[("serviceID", id), ("environmentID", &env)] };
            api::change(&token, field, ids).await?;
            return Ok(After::Changed(said.into()));
        }
        match verb {
            "delete-project" => {
                let token = api::token(&payload["preferences"])?;
                if !kit::confirm(ctx, &format!("Delete the project \"{name}\"?"), "All its services and their data are deleted. This cannot be undone.", "Delete").await? {
                    return Ok(After::Redraw);
                }
                api::change(&token, "deleteProject", &[("_id", id)]).await?;
                Ok(After::Changed("The project was deleted".into()))
            }
            "choose" => {
                let value = kit::chosen(payload);
                if screen["view"] == "docs" {
                    kit::save(ctx, "language", json!(value)).await?;
                    screen["language"] = json!(value);
                    return Ok(After::Reload);
                }
                if SORTS.iter().any(|(known, _)| *known == value) {
                    kit::save(ctx, "sort", json!(value)).await?;
                    screen["sort"] = json!(value);
                }
                Ok(After::Redraw)
            }
            "later" => {
                screen["later"] = json!(payload["formValues"]["value"] == true);
                Ok(After::Redraw)
            }
            "send-email" => email::send(ctx, payload, screen).await,
            "look" => {
                let raw = kit::show(&payload["formValues"]["folders"][0]);
                let found = kit::blocking(move || deploy::folder(&raw).and_then(|folder| Ok((folder.to_str().ok_or("The name of this folder is not valid text.")?.to_owned(), deploy::scan(&folder)?)))).await?;
                let (folder, plan) = found.map_err(|error| Fault::titled("Cannot Send This Folder", error))?;
                let names: Vec<Value> = plan.files.iter().take(500).map(|file| json!([file.name, deploy::size(file.size)])).collect();
                let delicate: Vec<&str> = plan.delicate().into_iter().take(50).collect();
                Ok(After::Push(json!({
                    "view": "plan", "folder": folder, "names": names, "delicate": delicate, "count": plan.files.len(), "size": deploy::size(plan.bytes),
                    "skipped": plan.skipped, "links": plan.links, "print": plan.print(),
                })))
            }
            "upload" => {
                let (folder, print) = (text(screen, "folder").to_owned(), text(screen, "print").to_owned());
                let question = format!("{} files with {} from {} are sent to Zeabur.", kit::show(&screen["count"]), kit::show(&screen["size"]), plain(&folder));
                if !kit::confirm(ctx, "Upload this folder?", &question, "Upload").await? {
                    return Ok(After::Redraw);
                }
                let archive = kit::blocking(move || deploy::pack(folder.as_ref(), &print)).await?.map_err(|error| Fault::titled("Nothing Was Sent", error))?;
                let url = deploy::send(archive).await?;
                // The page stays on the screen, also when the browser does not open.
                *screen = json!({"view": "sent", "url": url});
                ui::open_url(ctx, &url).await?;
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let menu = matches!(command, "menu-bar-projects" | "menu-bar-deployment");
    if op == "extension:run-command" {
        if menu {
            let token = api::token(&payload["preferences"])?;
            return if command == "menu-bar-projects" { tray::enable::<Projects>(ctx, &token).await } else { tray::enable::<Deployments>(ctx, &token).await };
        }
        if let Ok(token) = api::token(&payload["preferences"]) {
            // The menus go on with their old token when the new one cannot be kept.
            let _ = tray::follow::<Projects>(ctx, &token).await;
            let _ = tray::follow::<Deployments>(ctx, &token).await;
        }
    }
    if menu {
        return Ok(sdk::unchanged());
    }
    kit::serve(&Zeabur, ctx, command, op, payload, state).await
}
