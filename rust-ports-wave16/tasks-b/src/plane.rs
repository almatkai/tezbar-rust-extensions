//! Plane: work items and projects of a workspace.
use crate::kit::{self, text, After, App, Fault, Page, Row, Service, View};
use crate::time;
use reqwest::Method;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "workspaces";
const PRIORITIES: [(&str, &str); 5] = [("none", "None"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("urgent", "Urgent")];

struct Plane<'a> {
    command: &'a str,
    account: Result<Account, Fault>,
}

struct Account {
    service: Service,
    api: String,
    site: String,
    /// Names the saved workspace without telling the key.
    mark: String,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Plane { command, account: account(payload) }, ctx, op, payload, state).await
}

fn account(payload: &Value) -> Result<Account, Fault> {
    let missing = "Create an API key in the Plane profile settings under Personal Access Tokens and paste it into the extension settings.";
    let link = ("Open Plane", "https://app.plane.so");
    let key = kit::secret(payload, "API_KEY", "Plane Is Not Set Up", missing, Some(link))?;
    let address = |name: &str, standard: &str| {
        let typed = kit::pref(payload, name);
        let wrong = "One of the Plane addresses in the extension settings is not a web address.";
        kit::base_url(if typed.is_empty() { standard } else { &typed }).ok_or_else(|| Fault::setup("Check the Address", wrong, None))
    };
    let (api, site) = (address("API_BASE_PATH", "https://api.plane.so")?, address("APP_BASE_URL", "https://app.plane.so")?);
    let mark = Sha256::digest(format!("{api}\n{key}"));
    let mark = mark.iter().take(12).map(|byte| format!("{byte:02x}")).collect();
    let service = Service::new("X-API-Key", key.clone(), &key);
    // A server of one's own may have no certificate. The service of Plane has one.
    let service = if api == "https://api.plane.so" { service } else { service.allow_http() };
    Ok(Account { service, api, site, mark })
}

/// The short name of a workspace, also taken out of its address.
fn slug(typed: &str) -> Option<String> {
    let typed = typed.trim().trim_end_matches('/');
    let slug = match typed.split_once("://") {
        Some((_, rest)) => rest.split('/').nth(1)?,
        None => typed,
    };
    let fits = !slug.is_empty() && slug.len() <= 100 && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    fits.then(|| slug.to_owned())
}

/// Paragraphs, headings and lists of Markdown as HTML. Everything else stays text.
fn html(markdown: &str) -> String {
    let escape = |raw: &str| raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let (mut out, mut open) = (String::new(), "");
    let mut blank = true;
    for line in markdown.lines() {
        let line = line.trim_end();
        let bullet = line.trim_start().strip_prefix("- ").or_else(|| line.trim_start().strip_prefix("* "));
        let level = line.bytes().take_while(|b| *b == b'#').count();
        let heading = (1..=6).contains(&level).then(|| line[level..].strip_prefix(' ')).flatten();
        let wanted = match (bullet, heading) {
            (Some(_), _) => "ul",
            (None, None) if !line.is_empty() => "p",
            _ => "",
        };
        if !open.is_empty() && (open != wanted || open == "p" && blank) {
            out.push_str(&format!("</{open}>"));
            open = "";
        }
        if !wanted.is_empty() && open.is_empty() {
            out.push_str(&format!("<{wanted}>"));
            open = wanted;
        } else if wanted == "p" {
            out.push_str("<br>");
        }
        match (bullet, heading) {
            (Some(item), _) => out.push_str(&format!("<li>{}</li>", escape(item))),
            (_, Some(title)) => out.push_str(&format!("<h{level}>{}</h{level}>", escape(title))),
            _ => out.push_str(&escape(line)),
        }
        blank = line.is_empty();
    }
    if !open.is_empty() {
        out.push_str(&format!("</{open}>"));
    }
    out
}

impl Account {
    fn workspace(&self, screen: &Value) -> String {
        format!("{}/api/v1/workspaces/{}", self.api, kit::part(text(screen, "workspace")))
    }

    /// One page of a list, and the cursor of the next one or `null`.
    async fn page(&self, url: &str, cursor: &Value) -> Result<(Vec<Value>, Value), Fault> {
        let next = cursor.as_str().map(|cursor| format!("&{}", kit::query(&[("cursor", cursor)]))).unwrap_or_default();
        let answer = self.service.get(&format!("{url}{}per_page=100{next}", if url.contains('?') { '&' } else { '?' })).await?;
        if let Some(rows) = answer.as_array() {
            return Ok((rows.clone(), Value::Null));
        }
        let more = if answer["next_page_results"] == true && answer["next_cursor"] != *cursor { answer["next_cursor"].clone() } else { Value::Null };
        Ok((kit::listed(&answer, "/results")?, more))
    }

    async fn whole(&self, url: &str) -> Result<Vec<Value>, Fault> {
        let (mut rows, mut cursor) = (vec![], Value::Null);
        for _ in 0..10 {
            let (page, more) = self.page(url, &cursor).await?;
            rows.extend(page);
            cursor = more;
            if cursor.is_null() {
                break;
            }
        }
        Ok(rows)
    }

    /// States, labels, people, cycles and modules of the project on the screen.
    async fn choices(&self, screen: &mut Value) -> Result<(), Fault> {
        let base = format!("{}/projects/{}", self.workspace(screen), kit::part(text(&screen["project"], "id")));
        let url = |name: &str| format!("{base}/{name}/");
        let (states, labels, members, cycles, modules) =
            (url("states"), url("labels"), url("members"), url("cycles"), url("modules"));
        let (states, labels, members, cycles, modules) =
            tokio::join!(self.whole(&states), self.whole(&labels), self.whole(&members), self.whole(&cycles), self.whole(&modules));
        // A project can have cycles and modules turned off.
        let optional = |rows: Result<Vec<Value>, Fault>| match rows {
            Err(fault) if matches!(fault.status, 400 | 403 | 404) => Ok(vec![]),
            rows => rows,
        };
        let now = time::iso(chrono::Utc::now());
        screen["states"] = states?.iter().map(|s| json!({"id": s["id"], "name": s["name"], "color": s["color"], "first": s["default"]})).collect();
        screen["labels"] = labels?.iter().map(|l| json!({"id": l["id"], "name": l["name"]})).collect();
        screen["members"] = members?.iter().filter(|m| person(m)).map(|m| json!({"id": m["id"], "name": full_name(m)})).collect();
        screen["cycles"] = optional(cycles)?.iter().filter(|c| !ended(c, &now)).map(|c| json!({"id": c["id"], "name": c["name"]})).collect();
        screen["modules"] = optional(modules)?.iter().map(|m| json!({"id": m["id"], "name": m["name"]})).collect();
        Ok(())
    }

    fn item_url(&self, screen: &Value, item: &Value) -> String {
        format!("{}/projects/{}/work-items/{}/", self.workspace(screen), kit::part(&kit::id(&item["project"])), kit::part(&kit::id(&item["id"])))
    }

    fn browse(&self, screen: &Value, item: &Value) -> String {
        format!("{}/{}/browse/{}", self.site, kit::part(text(screen, "workspace")), kit::part(text(item, "ref")))
    }
}

fn person(member: &Value) -> bool {
    let mail = text(member, "email");
    !mail.ends_with("-intake@plane.so") && !mail.ends_with("_bot@plane.so")
}

fn full_name(member: &Value) -> String {
    let full = format!("{} {}", text(member, "first_name"), text(member, "last_name"));
    let names = [text(member, "display_name"), full.trim(), text(member, "email")];
    (*names.iter().find(|name| !name.is_empty()).unwrap_or(&"Unknown")).to_owned()
}

fn ended(cycle: &Value, now: &str) -> bool {
    let end = text(cycle, "end_date");
    !end.is_empty() && end < now.get(..10).unwrap_or(now)
}

/// A row of a project's list or of the search, in one shape.
fn item(raw: &Value, project: &Value) -> Value {
    let ident = raw["project__identifier"].as_str().unwrap_or(text(project, "identifier"));
    let owner = [&raw["project_id"], &raw["project"], &project["id"]].into_iter().map(kit::id).find(|id| !id.is_empty()).unwrap_or_default();
    json!({"id": raw["id"], "name": kit::short(text(raw, "name")), "project": owner, "ident": ident, "ref": format!("{ident}-{}", kit::id(&raw["sequence_id"])),
           "state": raw["state"], "priority": raw["priority"]})
}

impl Plane<'_> {
    async fn fetch(&self, account: &Account, screen: &mut Value) -> Result<(), Fault> {
        let base = account.workspace(screen);
        match text(screen, "kind") {
            "projects" | "choose" => {
                let appending = screen["appending"] == true;
                let cursor = if appending { screen["more"].clone() } else { Value::Null };
                let (found, more) = account.page(&format!("{base}/projects/"), &cursor).await?;
                let mut rows = if appending { kit::array(&screen["rows"]).to_vec() } else { vec![] };
                rows.extend(found.iter().filter(|p| p["archived_at"].is_null()).map(|p| {
                    json!({"id": p["id"], "name": kit::short(text(p, "name")), "identifier": p["identifier"], "about": kit::short(text(p, "description")), "members": p["total_members"], "network": p["network"]})
                }));
                screen["rows"] = json!(rows);
                screen["more"] = more;
            }
            "items" => {
                let appending = screen["appending"] == true;
                let cursor = if appending { screen["more"].clone() } else { Value::Null };
                let project = screen["project"].clone();
                let (found, more) = account.page(&format!("{base}/projects/{}/work-items/?expand=state", kit::part(text(&project, "id"))), &cursor).await?;
                let mut rows = if appending { kit::array(&screen["rows"]).to_vec() } else { vec![] };
                rows.extend(found.iter().map(|raw| item(raw, &project)));
                screen["rows"] = json!(rows);
                screen["more"] = more;
            }
            "search" => {
                if screen["projects"].is_null() {
                    screen["projects"] = account.whole(&format!("{base}/projects/")).await?.iter().map(|p| json!({"id": p["id"], "name": p["name"]})).collect();
                }
                let query = text(screen, "query").trim();
                if query.is_empty() {
                    screen["rows"] = Value::Null;
                    return Ok(());
                }
                let mut pairs = vec![("search", query), ("limit", "100")];
                let project = text(screen, "only");
                if !project.is_empty() {
                    pairs.push(("project_id", project));
                }
                let found = account.service.get(&format!("{base}/work-items/search/?{}", kit::query(&pairs))).await?;
                screen["rows"] = kit::listed(&found, "/issues")?.iter().map(|raw| item(raw, &Value::Null)).collect();
            }
            "create" => account.choices(screen).await?,
            "item" | "edit" | "pick" => {
                let known = screen["item"].clone();
                let full = account.service.get(&format!("{}?expand=state", account.item_url(screen, &known))).await?;
                if !full["id"].is_string() {
                    return Err("Plane sent an answer this extension does not understand".into());
                }
                screen["full"] = full;
                if screen["kind"] == "item" {
                    return Ok(());
                }
                let states = account.whole(&format!("{base}/projects/{}/states/", kit::part(text(&known, "project")))).await?;
                screen["states"] = states.iter().map(|s| json!({"id": s["id"], "name": s["name"], "color": s["color"]})).collect();
                if screen["field"] == "state" {
                    screen["options"] = screen["states"].clone();
                    screen["current"] = json!(state_id(&screen["full"]));
                } else {
                    screen["options"] = PRIORITIES.iter().map(|(id, name)| json!({"id": id, "name": name})).collect();
                    screen["current"] = screen["full"]["priority"].clone();
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// A state comes as an id or, when asked for, as an object.
fn state_id(item: &Value) -> String {
    kit::id(if item["state"].is_object() { &item["state"]["id"] } else { &item["state"] })
}

impl App for Plane<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "create-work-item" => json!({"kind": "choose"}),
            "search-work-items" => json!({"kind": "search", "server": true}),
            _ => json!({"kind": "projects"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let account = self.account.as_ref().map_err(Clone::clone)?;
        if screen["kind"] == "workspace" {
            return Ok(());
        }
        let saved = sdk::read_store(ctx, STORE).await?;
        screen["workspace"] = saved[&account.mark].clone();
        screen["asking"] = json!(text(screen, "workspace").is_empty());
        if screen["asking"] == true {
            return Ok(());
        }
        match self.fetch(account, screen).await {
            // The workspace was renamed, or its name belongs to another server.
            Err(fault) if fault.status == 404 && matches!(text(screen, "kind"), "projects" | "choose" | "search") => {
                screen["asking"] = json!(true);
                screen["errors"] = json!({"slug": "Plane does not know this workspace"});
                Ok(())
            }
            result => result,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["asking"] == true || screen["kind"] == "workspace" {
            return workspace_form(screen, view);
        }
        match text(screen, "kind") {
            "search" => self.search(screen, view),
            "items" => {
                let rows = kit::array(&screen["rows"]).iter().map(|item| self.row(view, screen, item)).collect();
                let refresh = kit::refresh(view);
                let rows = kit::rows_or(rows, "No Work Items", "This project has no work item yet.", &[refresh]);
                Page::new(text(&screen["project"], "name"), kit::list(rows, kit::paged("Search work items", screen)))
            }
            "item" => self.item(screen, view),
            "pick" => kit::pick_page(screen, view),
            "create" => create_form(screen, view),
            "edit" => edit_form(screen, view),
            _ => projects(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let account = self.account.as_ref().map_err(Clone::clone)?;
        match verb {
            "workspace" => {
                kit::typed(screen, payload);
                let Some(slug) = slug(kit::entry(payload, "slug")) else {
                    let hint = "Enter the short name of the workspace, as in app.plane.so/my-workspace";
                    return Err(kit::invalid(screen, payload, &[("slug", hint.into())]));
                };
                let (mark, name) = (account.mark.clone(), slug.clone());
                let url = format!("{}/api/v1/workspaces/{}/projects/?per_page=1", account.api, kit::part(&slug));
                if let Err(fault) = account.service.get(&url).await {
                    let said = if fault.status == 404 { "Plane does not know this workspace".to_owned() } else { fault.message };
                    return Err(kit::invalid(screen, payload, &[("slug", said)]));
                }
                sdk::update_store(ctx, STORE, move |saved| {
                    saved[mark] = json!(slug);
                    Ok(())
                })
                .await?;
                if screen["kind"] == "workspace" {
                    return Ok(After::Done("Workspace Changed".into(), name));
                }
                Ok(After::Changed("Workspace Saved".into(), name))
            }
            "create" => create(account, payload, screen).await,
            "edit" => edit(account, payload, screen).await,
            "pick" => {
                let field = text(screen, "field").to_owned();
                account.service.send(Method::PATCH, &account.item_url(screen, &screen["item"]), Some(json!({field: data["id"]}))).await?;
                Ok(After::Done("Work Item Changed".into(), format!("{}: {}", text(screen, "title"), text(&data, "name"))))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

/// The fields that both forms have, checked: name, state, priority and dates.
fn checked(payload: &Value, screen: &mut Value) -> Result<Value, Fault> {
    kit::typed(screen, payload);
    let name = kit::entry(payload, "name");
    let day = |field: &str| match kit::entry(payload, field) {
        "" => Some(Value::Null),
        typed => time::typed_day(typed).map(|(day, _)| json!(day.to_string())),
    };
    let (start, target) = (day("start_date"), day("target_date"));
    let mut wrong = vec![];
    if name.is_empty() || name.chars().count() > 255 {
        wrong.push(("name", "Enter a title of up to 255 characters".to_owned()));
    }
    for (field, day) in [("start_date", &start), ("target_date", &target)] {
        if day.is_none() {
            wrong.push((field, format!("Enter {}", time::DAY_HINT)));
        }
    }
    if let (Some(Value::String(start)), Some(Value::String(target))) = (&start, &target) {
        if target < start {
            wrong.push(("target_date", "The due date is before the start date".into()));
        }
    }
    if !wrong.is_empty() {
        return Err(kit::invalid(screen, payload, &wrong));
    }
    let priority = Some(kit::entry(payload, "priority")).filter(|p| !p.is_empty()).unwrap_or("none");
    Ok(json!({"name": name, "state": kit::entry(payload, "state"), "priority": priority, "start_date": start, "target_date": target}))
}

async fn create(account: &Account, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let mut body = checked(payload, screen)?;
    let chosen = |field: &str, list: &str| kit::picked(payload, field, &kit::pairs(&screen[list], "name"));
    body["description_html"] = json!(html(text(&payload["formValues"], "description")));
    body["labels"] = json!(chosen("labels", "labels"));
    body["assignees"] = json!(chosen("assignees", "members"));
    if let Some(body) = body.as_object_mut() {
        body.retain(|_, value| !(value.is_null() || value == ""));
    }
    let base = format!("{}/projects/{}", account.workspace(screen), kit::part(text(&screen["project"], "id")));
    let made = account.service.send(Method::POST, &format!("{base}/work-items/"), Some(body)).await?;
    let id = made["id"].as_str().ok_or("Plane sent an answer this extension does not understand. Look whether the work item is there.")?;
    // The work item exists now: a failure here must not make the user create it again.
    let mut trouble = vec![];
    for (field, place, action, name) in [("module", "modules", "module-issues", "module"), ("cycle", "cycles", "cycle-issues", "cycle")] {
        let chosen = kit::entry(payload, field);
        if !chosen.is_empty() {
            let url = format!("{base}/{place}/{}/{action}/", kit::part(chosen));
            if let Err(fault) = account.service.send(Method::POST, &url, Some(json!({"issues": [id]}))).await {
                trouble.push(format!("It was not added to the {name}: {}", fault.message));
            }
        }
    }
    let made = item(&made, &screen["project"]);
    let mut message = format!("{} {}", text(&made, "ref"), text(&made, "name"));
    for line in &trouble {
        message.push_str(&format!("\n{line}"));
    }
    Ok(After::Finished(json!({"title": "Work Item Created", "message": message, "links": [["Open in Plane", account.browse(screen, &made)]]})))
}

async fn edit(account: &Account, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let mut body = checked(payload, screen)?;
    let full = &screen["full"];
    let description = text(&payload["formValues"], "description").trim();
    // An untouched description keeps the formatting it has in Plane.
    if description != description_of(full) {
        body["description_html"] = json!(html(description));
    }
    let mut before = full.clone();
    before["state"] = json!(state_id(full));
    if let Some(body) = body.as_object_mut() {
        body.retain(|field, value| *value != before[field] && !(field == "state" && value == ""));
    }
    if !body.as_object().is_some_and(Map::is_empty) {
        account.service.send(Method::PATCH, &account.item_url(screen, &screen["item"]), Some(body)).await?;
    }
    Ok(After::Done("Work Item Saved".into(), kit::short(kit::entry(payload, "name"))))
}

fn description_of(full: &Value) -> String {
    kit::plain(text(full, "description_html")).trim().to_owned()
}

fn workspace_form(screen: &Value, view: &mut View) -> Page {
    let send = view.submit("Save Workspace", "workspace", Value::Null);
    let fields = vec![
        kit::describe("Workspace", "The API key works in one or more workspaces. Enter the short name of yours: the part after app.plane.so/ in the browser."),
        kit::field("TextField", "slug", "Short Name", screen, json!(text(screen, "workspace")), json!({"required": true, "placeholder": "my-workspace"})),
    ];
    Page::new("Plane Workspace", kit::form(fields, vec![send]))
}

fn switch(view: &mut View) -> String {
    view.action("Change Workspace", "push", json!({"kind": "workspace"}))
}

fn projects(screen: &Value, view: &mut View) -> Page {
    let choosing = screen["kind"] == "choose";
    let (refresh, switch) = (kit::refresh(view), switch(view));
    let mut rows = vec![];
    for project in kit::array(&screen["rows"]) {
        let show = json!({"kind": "items", "project": project});
        let create = json!({"kind": "create", "project": project});
        let mut actions = vec![];
        if choosing {
            actions.push(view.action("Create Work Item Here", "push", create));
        } else {
            actions.push(view.action("Show Work Items", "push", show));
            actions.push(view.action("Create Work Item", "push", create));
            kit::key(view, "n");
        }
        actions.extend([refresh.clone(), switch.clone()]);
        let members = project["members"].as_u64().map_or_else(String::new, |n| kit::count(n as usize, "member"));
        let network = match project["network"].as_u64() { Some(0) => "Private", Some(2) => "Public", _ => "" };
        let accessories = vec![kit::note(members), kit::note(network), kit::tag(text(project, "identifier"), "secondarytext")];
        rows.push(Row { id: &kit::id(&project["id"]), title: text(project, "name"), subtitle: text(project, "about"), icon: kit::icon("folder", "secondarytext"), accessories, actions, ..Row::default() }.build());
    }
    let rows = kit::rows_or(rows, "No Projects", "This workspace has no project you can see.", &[refresh, switch]);
    Page::new(if choosing { "New Work Item: Choose a Project" } else { "Projects" }, kit::list(rows, kit::paged("Search projects", screen)))
}

impl Plane<'_> {
    fn actions(&self, view: &mut View, screen: &Value, item: &Value, listed: bool) -> Vec<String> {
        let url = self.account.as_ref().map(|account| account.browse(screen, item)).unwrap_or_default();
        let named = kit::array(&screen["projects"]).iter().find(|project| project["id"] == item["project"]).unwrap_or(&screen["project"]);
        let project = json!({"name": named["name"]});
        let screen = |kind: &str, field: &str, title: &str| json!({"kind": kind, "item": item, "project": project, "field": field, "title": title});
        let mut actions = vec![];
        if listed {
            actions.push(view.action("Show Work Item", "push", screen("item", "", "")));
        }
        actions.push(view.action("Open in Plane", "open", url.clone()));
        kit::key(view, "o");
        actions.push(view.action("Edit Work Item", "push", screen("edit", "", "")));
        kit::key(view, "e");
        actions.push(view.action("Change State", "push", screen("pick", "state", "State")));
        actions.push(view.action("Change Priority", "push", screen("pick", "priority", "Priority")));
        actions.push(kit::copy(view, "Copy URL", &url, "URL copied"));
        actions.push(kit::copy(view, "Copy Identifier", text(item, "ref"), "Identifier copied"));
        actions.push(kit::refresh(view));
        actions
    }

    fn row(&self, view: &mut View, screen: &Value, item: &Value) -> Value {
        let state = &item["state"];
        let priority = text(item, "priority");
        let color = match priority { "urgent" => "red", "high" => "orange", "medium" => "yellow", "low" => "#3B82F6", _ => "secondarytext" };
        let mut accessories = vec![kit::tag(kit::short(text(state, "name")), kit::hex(&state["color"]).unwrap_or("secondarytext"))];
        if !matches!(priority, "" | "none") {
            accessories.push(kit::tag(kit::title_case(priority), color));
        }
        let actions = self.actions(view, screen, item, true);
        Row { id: &kit::id(&item["id"]), title: text(item, "name"), subtitle: text(item, "ref"), icon: kit::icon("dot", color), accessories, actions, ..Row::default() }.build()
    }

    fn search(&self, screen: &Value, view: &mut View) -> Page {
        let rows: Vec<Value> = kit::array(&screen["rows"]).iter().map(|item| self.row(view, screen, item)).collect();
        let (title, message) = if screen["rows"].is_null() { ("Search Work Items", "Type words of a title, or a number.") } else { ("No Work Items Found", "Try other words or another project.") };
        let switch = switch(view);
        let mut root = kit::list(kit::rows_or(rows, title, message, &[switch]), kit::searched("Search work items", &Value::Null));
        let mut projects = vec![(String::new(), "All Projects".to_owned())];
        projects.extend(kit::pairs(&screen["projects"], "name"));
        let options: Vec<(&str, &str)> = projects.iter().map(|(id, name)| (id.as_str(), name.as_str())).collect();
        root["props"]["searchBarAccessory"] = kit::choice(view, "Project", "only", text(screen, "only"), true, &options);
        Page::new("Search Work Items", root)
    }

    fn item(&self, screen: &Value, view: &mut View) -> Page {
        let (item, full) = (&screen["item"], &screen["full"]);
        let actions = self.actions(view, screen, item, false);
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(&kit::short(text(full, "name"))), kit::prose(&description_of(full)));
        let facts = [
            ("Identifier", text(item, "ref").to_owned()),
            ("Project", text(&screen["project"], "name").to_owned()),
            ("State", text(&full["state"], "name").to_owned()),
            ("Priority", kit::title_case(text(full, "priority"))),
            ("Start Date", text(full, "start_date").to_owned()),
            ("Due Date", text(full, "target_date").to_owned()),
            ("Created", kit::stamp(text(full, "created_at"))),
            ("Changed", kit::stamp(text(full, "updated_at"))),
        ];
        Page::new(text(item, "ref"), kit::detail(&markdown, &facts, actions))
    }
}

fn common_fields(screen: &Value, full: &Value, state: String) -> Vec<Value> {
    let states: Vec<Value> = kit::pairs(&screen["states"], "name").iter().map(|(id, name)| json!([id, name])).collect();
    let priorities: Vec<Value> = PRIORITIES.iter().map(|(id, name)| json!([id, name])).collect();
    let priority = Some(text(full, "priority")).filter(|p| !p.is_empty()).unwrap_or("none");
    vec![
        kit::field("TextField", "name", "Title", screen, json!(text(full, "name")), json!({"required": true, "placeholder": "What has to be done"})),
        kit::field("TextArea", "description", "Description", screen, json!(description_of(full)), json!({"placeholder": "Paragraphs, # headings and - lists"})),
        kit::field("Dropdown", "state", "State", screen, json!(state), json!({"options": states})),
        kit::field("Dropdown", "priority", "Priority", screen, json!(priority), json!({"options": priorities})),
        kit::date_field("start_date", "Start Date", screen, text(full, "start_date")),
        kit::date_field("target_date", "Due Date", screen, text(full, "target_date")),
    ]
}

fn create_form(screen: &Value, view: &mut View) -> Page {
    let send = view.submit("Create Work Item", "create", Value::Null);
    let first = kit::array(&screen["states"]).iter().find(|state| state["first"] == true).or(screen["states"].get(0));
    let mut fields = common_fields(screen, &Value::Null, first.map(|state| kit::id(&state["id"])).unwrap_or_default());
    for (id, title, list) in [("labels", "Labels", "labels"), ("assignees", "Assignees", "members")] {
        let options = kit::pairs(&screen[list], "name");
        if !options.is_empty() {
            fields.push(kit::tag_field(id, title, screen, &options, &[]));
        }
    }
    for (id, title, list, none) in [("cycle", "Cycle", "cycles", "No Cycle"), ("module", "Module", "modules", "No Module")] {
        let mut options = vec![json!(["", none])];
        options.extend(kit::pairs(&screen[list], "name").iter().map(|(id, name)| json!([id, name])));
        if options.len() > 1 {
            fields.push(kit::field("Dropdown", id, title, screen, json!(""), json!({"options": options})));
        }
    }
    Page::new(format!("New Work Item in {}", text(&screen["project"], "name")), kit::form(fields, vec![send]))
}

fn edit_form(screen: &Value, view: &mut View) -> Page {
    let send = view.submit("Save Work Item", "edit", Value::Null);
    let full = &screen["full"];
    Page::new(format!("Edit {}", text(&screen["item"], "ref")), kit::form(common_fields(screen, full, state_id(full)), vec![send]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspaces_are_read_from_names_and_addresses() {
        assert_eq!(slug(" my-team/ ").as_deref(), Some("my-team"));
        assert_eq!(slug("https://app.plane.so/my-team/projects/").as_deref(), Some("my-team"));
        for bad in ["", "https://app.plane.so", "моя", "a b", "../x"] {
            assert_eq!(slug(bad), None, "{bad}");
        }
    }

    #[test]
    fn descriptions_become_html() {
        assert_eq!(html("# Вход <x>\nraz\ndva\n\ntri\n- a & b\n* c"), "<h1>Вход &lt;x&gt;</h1><p>raz<br>dva</p><p>tri</p><ul><li>a &amp; b</li><li>c</li></ul>");
        assert_eq!((html(""), html("#x"), html("####### 7")), (String::new(), "<p>#x</p>".into(), "<p>####### 7</p>".into()));
    }

    #[test]
    fn rows_have_one_shape() {
        let found = item(&json!({"id": "i", "name": "Имя", "sequence_id": 7, "project__identifier": "AB", "project_id": "p"}), &Value::Null);
        assert_eq!((text(&found, "ref"), text(&found, "project")), ("AB-7", "p"));
        let listed = item(&json!({"id": "i", "sequence_id": 7, "project": "p"}), &json!({"id": "p", "identifier": "CD"}));
        assert_eq!(text(&listed, "ref"), "CD-7");
        let prefs = json!({"preferences": {"API_KEY": "k"}});
        let account = account(&prefs).unwrap();
        assert_eq!(account.browse(&json!({"workspace": "w"}), &found), "https://app.plane.so/w/browse/AB-7");
        assert!(!account.mark.contains('k') && account.mark.len() == 24);
    }

    #[test]
    fn cycles_end_after_their_last_day() {
        let now = "2026-05-24T10:00:00.000Z";
        let cycle = |end: &str| ended(&json!({"end_date": end}), now);
        assert!(cycle("2026-05-23") && cycle("2026-05-23T23:59:59Z"));
        assert!(!cycle("2026-05-24") && !cycle("2026-05-24T00:00:00Z") && !cycle("") && !cycle("июнь"));
    }

    #[test]
    fn bots_are_left_out() {
        assert!(!person(&json!({"email": "x-intake@plane.so"})) && person(&json!({"email": "a@b.c"})));
        assert_eq!(full_name(&json!({"first_name": "Анна", "last_name": "К"})), "Анна К");
    }
}
