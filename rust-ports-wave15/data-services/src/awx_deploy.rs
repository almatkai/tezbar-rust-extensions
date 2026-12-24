//! AWX: templates to launch, running jobs and the history of workflows.
mod history;
mod launch;

use crate::kit::{self, array, copy, danger, icon, note, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const JOB: &str = "job_template";
const FLOW: &str = "workflow_job_template";
const KINDS: [(&str, &str); 3] = [("", "All Templates"), (JOB, "Job Templates"), (FLOW, "Workflows")];
const RUNS: usize = 2000;
const STAGE_RUNS: usize = 100;

#[derive(Clone)]
struct Awx {
    base: String,
    token: String,
    command: String,
}

fn status_color(status: &str) -> &'static str {
    match status {
        "successful" => "green",
        "failed" | "error" | "canceled" => "red",
        "running" => "blue",
        _ => "yellow",
    }
}

fn status_tag(status: &str) -> Value {
    tag(kit::title_case(status), status_color(status))
}

/// What AWX says is wrong: `detail`, or messages per field.
fn complaint(body: &Value) -> String {
    if let Some(detail) = body["detail"].as_str() {
        return ui::clean_line(detail, 500);
    }
    let parts = body.as_object().into_iter().flatten().filter_map(|(field, value)| {
        let said = if value.is_array() { array(value).iter().map(show).collect::<Vec<_>>().join(" ") } else { show(value) };
        (!said.is_empty()).then(|| format!("{}: {said}", kit::title_case(field)))
    });
    ui::clean_line(&parts.collect::<Vec<_>>().join("; "), 500)
}

fn answer(reply: web::Reply) -> Result<Value, Fault> {
    if reply.ok() {
        return if reply.body.is_empty() { Ok(Value::Null) } else { Ok(reply.json()?) };
    }
    if reply.status == 401 {
        return Err(Fault::setup("Access Was Refused", "AWX did not accept the token (HTTP 401). Check it in the extension settings.", None));
    }
    let said = complaint(&reply.json().unwrap_or_default());
    if said.is_empty() || reply.status >= 500 {
        reply.success()?;
    }
    Err(Fault::titled("AWX Refused the Request", said))
}

fn template(raw: &Value) -> Value {
    let last = &raw["summary_fields"]["last_job"];
    json!({
        "id": raw["id"], "type": raw["type"], "name": raw["name"], "description": raw["description"],
        "status": last["status"], "finished": last["finished"],
    })
}

/// Nodes in the order they run; what cannot be reached from a start comes last.
fn in_order(nodes: &[Value]) -> Vec<Value> {
    let next = |node: &Value| -> Vec<u64> {
        ["success_nodes", "failure_nodes", "always_nodes"].iter().flat_map(|k| array(&node[*k]).iter().filter_map(Value::as_u64)).collect()
    };
    let by_id: BTreeMap<u64, &Value> = nodes.iter().filter_map(|n| Some((n["id"].as_u64()?, n))).collect();
    let mut waits: BTreeMap<u64, usize> = by_id.keys().map(|id| (*id, 0)).collect();
    for id in nodes.iter().flat_map(next) {
        if let Some(count) = waits.get_mut(&id) {
            *count += 1;
        }
    }
    let mut ready: VecDeque<u64> = waits.iter().filter(|(_, n)| **n == 0).map(|(id, _)| *id).collect();
    let mut order = vec![];
    while let Some(id) = ready.pop_front() {
        let Some(node) = by_id.get(&id) else { continue };
        order.push(id);
        for after in next(node) {
            if let Some(count) = waits.get_mut(&after) {
                *count = count.saturating_sub(1);
                if *count == 0 && !order.contains(&after) && !ready.contains(&after) {
                    ready.push_back(after);
                }
            }
        }
    }
    let rest: Vec<u64> = by_id.keys().filter(|id| !order.contains(id)).copied().collect();
    order.into_iter().chain(rest).filter_map(|id| by_id.get(&id).map(|n| (*n).clone())).collect()
}

/// The template type behind the kind of job it starts.
fn starts(job: &str) -> Option<&'static str> {
    match job {
        "job" => Some(JOB),
        "workflow_job" => Some(FLOW),
        _ => None,
    }
}

fn kind_name(job: &str) -> &str {
    match job {
        "job" => "Playbook",
        "project_update" => "Project Update",
        "inventory_update" => "Inventory Update",
        "system_job" => "Management Job",
        "ad_hoc_command" => "Command",
        "workflow_job" => "Workflow",
        "workflow_approval" => "Approval",
        _ => "Job",
    }
}

/// The path of the API and the word in the web page for a kind of job.
fn job_paths(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "job" => ("jobs", "playbook"),
        "project_update" => ("project_updates", "project"),
        "inventory_update" => ("inventory_updates", "inventory"),
        "system_job" => ("system_jobs", "management"),
        "ad_hoc_command" => ("ad_hoc_commands", "command"),
        "workflow_job" => ("workflow_jobs", "workflow"),
        _ => return None,
    })
}

impl Awx {
    fn new(preferences: &Value, command: &str) -> Self {
        Self {
            base: text(preferences, "awxUrl").trim().trim_end_matches('/').into(),
            token: text(preferences, "awxToken").trim().into(),
            command: command.into(),
        }
    }

    fn ready(&self) -> Result<(), Fault> {
        if self.base.is_empty() || self.token.is_empty() {
            return Err(Fault::setup("Connect AWX", "Enter the address of your AWX server and an API token in the extension settings.", None));
        }
        let good = Url::parse(&self.base).is_ok_and(|u| matches!(u.scheme(), "https" | "http") && u.host_str().is_some() && u.username().is_empty());
        if !good {
            return Err(Fault::setup("Check the Address", "The AWX address must look like https://awx.example.com.", None));
        }
        Ok(())
    }

    /// Favorites of different servers are kept apart.
    fn origin(&self) -> String {
        Url::parse(&self.base).map_or_else(|_| self.base.clone(), |u| u.origin().ascii_serialization())
    }

    fn api(&self, path: &str) -> String {
        format!("{}/api/v2{path}", self.base)
    }

    /// The next page, unless it points to another server, which must not get the token.
    fn next(&self, page: &Value) -> Option<String> {
        let base = Url::parse(&self.base).ok()?;
        let next = base.join(page["next"].as_str()?).ok()?;
        (next.origin() == base.origin()).then(|| next.into())
    }

    async fn get(&self, url: &str) -> Result<Value, Fault> {
        self.ready()?;
        answer(kit::read(|| web::Request::get(url).bearer(&self.token).allow_http()).await?)
    }

    /// Follows the pages until `max` results are there.
    async fn all(&self, path: &str, max: usize) -> Result<Vec<Value>, Fault> {
        let mut url = self.api(path);
        let mut out = vec![];
        loop {
            let page = self.get(&url).await?;
            let rows = array(&page["results"]);
            out.extend_from_slice(rows);
            match self.next(&page) {
                Some(next) if out.len() < max && !rows.is_empty() && next != url => url = next,
                _ => break,
            }
        }
        out.truncate(max);
        Ok(out)
    }

    fn template_url(&self, t: &Value) -> String {
        format!("{}/#/templates/{}/{}", self.base, if t["type"] == FLOW { FLOW } else { JOB }, kit::id(&t["id"]))
    }

    fn job_url(&self, job: &Value) -> String {
        match job_paths(text(job, "type")) {
            Some((_, word)) => format!("{}/#/jobs/{word}/{}/output", self.base, kit::id(&job["id"])),
            None => format!("{}/#/workflow_approvals/{}", self.base, kit::id(&job["id"])),
        }
    }

    async fn favorites(&self, ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
        Ok(array(&sdk::read_store(ctx, "favorites").await?[self.origin()]).to_vec())
    }

    async fn filter(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), String> {
        if screen["kind"].is_null() {
            let saved = sdk::read_store(ctx, "filters").await?[&self.command].take();
            screen["kind"] = if KINDS.iter().any(|(k, _)| saved == *k) { saved } else { json!("") };
        }
        Ok(())
    }

    /// Templates by id, in several requests if there are many.
    async fn by_id(&self, ids: &[String]) -> Result<Vec<Value>, Fault> {
        let mut out = vec![];
        for part in ids.chunks(100) {
            out.extend(self.all(&format!("/unified_job_templates/?page_size=100&id__in={}", part.join(",")), part.len()).await?);
        }
        Ok(out)
    }

    fn picker(screen: &Value, view: &mut View) -> Value {
        view.dropdown("Type", text(screen, "kind"), "kind", KINDS.into_iter())
    }

    fn template_row(&self, t: &Value, favorite: bool, view: &mut View, again: &str) -> Value {
        let flow = t["type"] == FLOW;
        let data = json!({"id": t["id"], "type": t["type"], "name": t["name"]});
        let push = |name: &str| json!({"name": name, "template": data});
        let mut actions = vec![view.action("Launch", "push", push("launch"))];
        if flow {
            actions.push(view.action("Show Stages", "push", push("stages")));
        }
        let url = self.template_url(t);
        actions.push(view.action(if favorite { "Remove From Favorites" } else { "Add to Favorites" }, "favorite", data.clone()));
        actions.push(view.action("Open in AWX", "open", url.clone()));
        actions.push(copy(view, "Copy Link", &url, "Link copied"));
        actions.push(again.to_owned());
        let id = format!("t{}", kit::id(&t["id"]));
        let status = text(t, "status");
        let mut accessories = vec![note(stamp(text(t, "finished")))];
        if !status.is_empty() {
            accessories.push(status_tag(status));
        }
        accessories.push(tag(if favorite { "Favorite" } else { "" }, "yellow"));
        let (shape, tint) = if flow { ("switch", "purple") } else { ("document", "blue") };
        Row { id: &id, title: text(t, "name"), subtitle: text(t, "description"), icon: icon(shape, tint), accessories, actions, ..Row::default() }.build()
    }

    fn draw_templates(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let liked: Vec<&Value> = array(&screen["favorites"]).iter().map(|f| &f["id"]).collect();
        let mut children: Vec<Value> = array(&screen["rows"]).iter().map(|t| self.template_row(t, liked.contains(&&t["id"]), view, &again)).collect();
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Templates Found", "Try another word or type. AWX shows only templates your token may see.", &[again]));
        }
        let picker = Self::picker(screen, view);
        let props = json!({
            "searchBarAccessory": picker, "searchBarPlaceholder": "Search templates by name", "searchText": screen["query"],
            "__hasServerSearch": true, "filtering": false, "pagination": {"hasMore": screen["more"].is_string()},
        });
        Page::new("Templates", kit::list(children, props))
    }

    fn draw_favorites(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let kind = text(screen, "kind");
        let shown = |t: &&Value| kind.is_empty() || t["type"] == kind;
        let mut children = vec![];
        for (part, title) in [(FLOW, "Workflows"), (JOB, "Job Templates")] {
            let rows: Vec<Value> = array(&screen["rows"]).iter().filter(shown).filter(|t| t["type"] == part).map(|t| self.template_row(t, true, view, &again)).collect();
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        let gone: Vec<Value> = array(&screen["gone"])
            .iter()
            .filter(shown)
            .map(|t| {
                let actions = vec![view.action("Remove From Favorites", "favorite", t.clone()), again.clone()];
                let id = format!("g{}", kit::id(&t["id"]));
                Row { id: &id, title: text(t, "name"), subtitle: "Deleted, or your token may no longer see it", icon: icon("warning", "orange"), actions, ..Row::default() }.build()
            })
            .collect();
        if !gone.is_empty() {
            children.push(ui::section("Unavailable", gone));
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Favorites Here", "Add templates to your favorites in Search Templates.", &[again]));
        }
        let picker = Self::picker(screen, view);
        Page::new("Favorite Templates", kit::list(children, json!({"searchBarAccessory": picker, "searchBarPlaceholder": "Find a favorite"})))
    }

    fn draw_stages(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let name = text(&screen["template"], "name");
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .enumerate()
            .map(|(i, node)| {
                let t = &node["summary_fields"]["unified_job_template"];
                let job = text(t, "unified_job_type");
                let title = if text(t, "name").is_empty() { "Deleted Template" } else { text(t, "name") };
                let id = format!("n{i}");
                let accessories = vec![note(kind_name(job)), note(format!("Step {}", i + 1))];
                let mut actions = vec![];
                if let Some(kind) = starts(job) {
                    let data = json!({"id": t["id"], "type": kind, "name": title});
                    let url = self.template_url(&data);
                    actions.push(view.action("Launch This Stage", "push", json!({"name": "launch", "template": data})));
                    actions.push(view.action("Open in AWX", "open", url));
                }
                actions.push(again.clone());
                let mark = icon(if starts(job).is_some() { "play" } else { "hourglass" }, if starts(job).is_some() { "blue" } else { "gray" });
                Row { id: &id, title, subtitle: text(t, "description"), icon: mark, accessories, actions, ..Row::default() }.build()
            })
            .collect();
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Stages", "This workflow has no steps yet.", &[again]));
        }
        Page::new(format!("Stages of {}", ui::clean_line(name, 80)), kit::list(children, json!({"filtering": false})))
    }

    fn draw_launch(&self, screen: &Value, view: &mut View) -> Page {
        let t = &screen["template"];
        let url = self.template_url(t);
        let title = format!("Launch {}", ui::clean_line(text(t, "name"), 80));
        if let Some(why) = launch::blocked(&screen["config"]) {
            let open = view.action("Open in AWX", "open", url);
            return Page::new(title, kit::detail(&format!("# Launch It in AWX\n\n{}", ui::escape_markdown(why)), &[], vec![open]));
        }
        let actions = vec![view.submit("Launch", "launch", Value::Null), view.action("Open in AWX", "open", url)];
        let mut fields = launch::fields(screen);
        let about = if fields.is_empty() { "It starts with its saved values. Nothing else is asked." } else { text(&screen["survey"], "description") };
        if !about.is_empty() {
            fields.insert(0, kit::describe(text(t, "name"), about));
        }
        Page::new(title, kit::form(fields, actions))
    }

    fn draw_launched(&self, screen: &Value, view: &mut View) -> Page {
        let job = &screen["job"];
        let url = self.job_url(job);
        let mut actions = vec![view.action("Open Job in AWX", "open", url.clone()), refresh(view), copy(view, "Copy Link", &url, "Link copied")];
        if job_paths(text(job, "type")).is_some() && matches!(text(job, "status"), "new" | "pending" | "waiting" | "running") {
            actions.push(danger(view, "Cancel Job", "cancel", job.clone()));
        }
        let mut markdown = format!("# {}\n", ui::escape_markdown(text(job, "name")));
        if !text(screen, "ignored").is_empty() {
            markdown.push_str(&format!("\nThe template does not accept these values, so AWX left them out: {}.\n", ui::escape_markdown(text(screen, "ignored"))));
        }
        let rows = [
            ("Status", kit::title_case(text(job, "status"))),
            ("Job", kit::id(&job["id"])),
            ("Started", stamp(text(job, "started"))),
            ("Finished", stamp(text(job, "finished"))),
        ];
        Page::new("Launched", kit::detail(&markdown, &rows, actions))
    }

    fn draw_jobs(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .map(|job| {
                let kind = text(job, "type");
                let url = self.job_url(job);
                let mut actions = vec![view.action("Open Job in AWX", "open", url.clone()), copy(view, "Copy Link", &url, "Link copied")];
                if job_paths(kind).is_some() {
                    actions.push(danger(view, "Cancel Job", "cancel", job.clone()));
                }
                actions.push(again.clone());
                let id = format!("j{}", kit::id(&job["id"]));
                let ran = job["elapsed"].as_f64().filter(|s| *s > 0.0).map(history::span).unwrap_or_default();
                let subtitle = format!("{} #{}", kind_name(kind), kit::id(&job["id"]));
                let accessories = vec![note(ran), status_tag(text(job, "status"))];
                Row { id: &id, title: text(job, "name"), subtitle: &subtitle, icon: icon("play", status_color(text(job, "status"))), accessories, actions, ..Row::default() }.build()
            })
            .collect();
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "Nothing Is Running", "New jobs appear here by themselves.", &[again]));
        }
        let mut page = Page::new("Running Jobs", kit::list(children, json!({"searchBarPlaceholder": "Find a job"})));
        page.poll = Some(5000);
        page
    }

    fn draw_history(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .enumerate()
            .take(200)
            .map(|(i, g)| {
                let mut actions = vec![];
                let number = |key: &str| g[key].as_u64().unwrap_or(0);
                if g["template"].is_u64() {
                    let data = json!({"id": g["template"], "type": FLOW, "name": g["name"]});
                    let url = self.template_url(&data);
                    actions.push(view.action("Show Figures", "push", json!({"name": "stats", "template": data})));
                    actions.push(view.action("Launch", "push", json!({"name": "launch", "template": data})));
                    actions.push(view.action("Show Stages", "push", json!({"name": "stages", "template": data})));
                    actions.push(view.action("Open in AWX", "open", url));
                }
                actions.push(again.clone());
                let rate = if number("ended") > 0 { format!("{} % successful", number("good") * 100 / number("ended")) } else { String::new() };
                let runs = if number("runs") == 1 { "1 run".to_owned() } else { format!("{} runs", number("runs")) };
                let id = format!("h{i}");
                let accessories = vec![note(rate), note(stamp(text(g, "last"))), status_tag(text(g, "status"))];
                Row { id: &id, title: text(g, "name"), subtitle: &runs, icon: icon("switch", "purple"), accessories, actions, ..Row::default() }.build()
            })
            .collect();
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Workflow Ran", "There were no workflow runs in the last 7 days.", &[again]));
        }
        Page::new("Workflow History", kit::list(children, json!({"searchBarPlaceholder": "Find a workflow"})))
    }

    fn since() -> String {
        let start = chrono::Utc::now() - chrono::Duration::days(7);
        enc(&start.format("%Y-%m-%dT%H:%M:%SZ").to_string())
    }

    async fn load_stats(&self, screen: &mut Value) -> Result<(), Fault> {
        let id = kit::id(&screen["template"]["id"]);
        let path = format!("/workflow_jobs/?created__gte={}&workflow_job_template={}&order_by=-created&page_size=200", Self::since(), enc(&id));
        let runs: Vec<Value> = self.all(&path, RUNS).await?.iter().map(history::brief).collect();
        let ids: Vec<String> = runs.iter().take(STAGE_RUNS).map(|r| kit::id(&r["id"])).collect();
        let read = kit::fan_out(ids, 10, |id| {
            let awx = self.clone();
            async move { awx.get(&awx.api(&format!("/workflow_jobs/{}/workflow_nodes/?page_size=200", enc(&id)))).await.map(|n| history::stages(&n)) }
        })
        .await;
        let failed = read.iter().filter(|r| r.is_err()).count();
        let stages: Vec<Value> = read.into_iter().flatten().flatten().collect();
        let mut report = history::report(text(&screen["template"], "name"), &runs, &stages, runs.len().min(STAGE_RUNS));
        if failed > 0 {
            report.push_str(&format!("\nThe stages of {failed} runs could not be read and are missing here.\n"));
        }
        screen["report"] = json!(report);
        Ok(())
    }

    async fn launch(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let body = match launch::body(&screen["config"], &screen["survey"], &payload["formValues"]) {
            Ok(body) => body,
            Err(errors) => {
                let errors: Vec<(&str, String)> = errors.iter().map(|(id, e)| (id.as_str(), e.clone())).collect();
                return Err(kit::invalid(screen, payload, &errors));
            }
        };
        kit::typed(screen, payload);
        let t = screen["template"].clone();
        let host = Url::parse(&self.base).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
        if !kit::confirm(ctx, &format!("Launch {}?", show(&t["name"])), &format!("The job starts right away on {host}."), "Launch").await? {
            return Ok(After::Stay);
        }
        let (path, kind) = if t["type"] == FLOW { ("workflow_job_templates", "workflow_job") } else { ("job_templates", "job") };
        let url = self.api(&format!("/{path}/{}/launch/", enc(&kit::id(&t["id"]))));
        let made = answer(kit::write(web::Request::post(url, body).bearer(&self.token).allow_http().timeout(30)).await?)?;
        let id = [&made["id"], &made["job"], &made["workflow_job"]].into_iter().find(|v| v.is_u64()).cloned().unwrap_or_default();
        if id.is_null() {
            return Err(Fault::titled("No Job Number", "AWX answered without a job number. Look at Running Jobs before you launch it again."));
        }
        let ignored: Vec<String> = made["ignored_fields"].as_object().into_iter().flatten().map(|(k, _)| k.clone()).collect();
        let status = if text(&made, "status").is_empty() { "pending" } else { text(&made, "status") };
        *screen = json!({
            "name": "launched", "ignored": ignored.join(", "),
            "job": {"id": id, "type": kind, "name": t["name"], "status": status},
        });
        Ok(After::Said("Launched".into(), show(&t["name"])))
    }
}

impl App for Awx {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "favorite-templates" => json!({"name": "favorites"}),
            "running-jobs" => json!({"name": "jobs"}),
            "workflow-history" => json!({"name": "history"}),
            _ => json!({"name": "templates", "server": true, "query": ""}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.ready()?;
        let id = enc(&kit::id(&screen["template"]["id"]));
        let path = if screen["template"]["type"] == FLOW { "workflow_job_templates" } else { "job_templates" };
        match text(screen, "name").to_owned().as_str() {
            "templates" => {
                self.filter(ctx, screen).await?;
                screen["favorites"] = json!(self.favorites(ctx).await?);
                let kinds = if text(screen, "kind").is_empty() { "job_template,workflow_job_template" } else { text(screen, "kind") };
                let url = match screen["more"].as_str() {
                    Some(more) if screen["appending"] == true => more.to_owned(),
                    _ => {
                        let query = text(screen, "query").trim();
                        let search = if query.is_empty() { String::new() } else { format!("&search={}", enc(query)) };
                        self.api(&format!("/unified_job_templates/?page_size=30&order_by=name&type={kinds}{search}"))
                    }
                };
                let page = self.get(&url).await?;
                screen["more"] = json!(self.next(&page));
                kit::collect(screen, array(&page["results"]).iter().map(template).collect());
            }
            "favorites" => {
                self.filter(ctx, screen).await?;
                let saved = self.favorites(ctx).await?;
                let ids: Vec<String> = saved.iter().map(|f| kit::id(&f["id"])).collect();
                let found: Vec<Value> = self.by_id(&ids).await?.iter().map(template).collect();
                let (here, gone): (Vec<&Value>, Vec<&Value>) = saved.iter().partition(|f| found.iter().any(|t| t["id"] == f["id"]));
                screen["rows"] = here.iter().filter_map(|f| found.iter().find(|t| t["id"] == f["id"])).cloned().collect();
                screen["gone"] = gone.into_iter().cloned().collect();
            }
            "stages" => screen["rows"] = json!(in_order(&self.all(&format!("/{path}/{id}/workflow_nodes/?page_size=200"), 1000).await?)),
            "launch" => {
                screen["config"] = self.get(&self.api(&format!("/{path}/{id}/launch/"))).await?;
                screen["survey"] = if screen["config"]["survey_enabled"] == true { self.get(&self.api(&format!("/{path}/{id}/survey_spec/"))).await? } else { Value::Null };
            }
            "launched" => {
                if let Some((path, _)) = job_paths(text(&screen["job"], "type")) {
                    let job = self.get(&self.api(&format!("/{path}/{}/", enc(&kit::id(&screen["job"]["id"]))))).await?;
                    for key in ["status", "started", "finished"] {
                        screen["job"][key] = job[key].clone();
                    }
                }
            }
            "jobs" => {
                let rows = self.all("/unified_jobs/?status__in=pending,waiting,running&order_by=-started&page_size=100", kit::ROWS).await?;
                screen["rows"] = rows.iter().map(|j| json!({"id": j["id"], "type": j["type"], "name": j["name"], "status": j["status"], "elapsed": j["elapsed"]})).collect();
            }
            "history" => {
                let path = format!("/workflow_jobs/?created__gte={}&order_by=-created&page_size=200", Self::since());
                let runs: Vec<Value> = self.all(&path, RUNS).await?.iter().map(history::brief).collect();
                screen["rows"] = json!(history::groups(&runs));
            }
            "stats" => self.load_stats(screen).await?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "favorites" => self.draw_favorites(screen, view),
            "stages" => self.draw_stages(screen, view),
            "launch" => self.draw_launch(screen, view),
            "launched" => self.draw_launched(screen, view),
            "jobs" => self.draw_jobs(screen, view),
            "history" => self.draw_history(screen, view),
            "stats" => {
                let url = self.template_url(&screen["template"]);
                let actions = vec![view.action("Open in AWX", "open", url), refresh(view)];
                Page::new("Figures", kit::detail(text(screen, "report"), &[], actions))
            }
            _ => self.draw_templates(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "kind" => {
                let kind = payload["formValues"]["value"].clone();
                screen["kind"] = kind.clone();
                let command = self.command.clone();
                sdk::update_store(ctx, "filters", move |store| {
                    store[command] = kind;
                    Ok(())
                })
                .await?;
                Ok(if screen["name"] == "templates" { After::Reload } else { After::Redraw })
            }
            "favorite" => {
                let origin = self.origin();
                sdk::update_store(ctx, "favorites", move |store| {
                    let mut list = array(&store[&origin]).to_vec();
                    let before = list.len();
                    list.retain(|f| f["id"] != data["id"]);
                    if list.len() == before {
                        list.push(data);
                    }
                    store[origin] = json!(list);
                    Ok(())
                })
                .await?;
                if screen["name"] == "favorites" {
                    return Ok(After::Reload);
                }
                screen["favorites"] = json!(self.favorites(ctx).await?);
                Ok(After::Redraw)
            }
            "launch" => self.launch(ctx, payload, screen).await,
            "cancel" => {
                let Some((path, _)) = job_paths(text(&data, "type")) else { return Ok(After::Redraw) };
                let name = show(&data["name"]);
                if !kit::confirm(ctx, &format!("Cancel {name}?"), "The job stops where it is. What it already changed stays.", "Cancel Job").await? {
                    return Ok(After::Stay);
                }
                let url = self.api(&format!("/{path}/{}/cancel/", enc(&kit::id(&data["id"]))));
                let reply = kit::write(web::Request::post(url, json!({})).bearer(&self.token).allow_http()).await?;
                if reply.status == 405 {
                    return Err(Fault::titled("Already Over", "This job can no longer be canceled."));
                }
                answer(reply)?;
                Ok(After::Changed("Job Canceled".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Awx::new(&payload["preferences"], command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn awx(url: &str) -> Awx {
        Awx::new(&json!({"awxUrl": url, "awxToken": " t "}), "search-templates")
    }

    #[test]
    fn stages_come_in_the_order_they_run() {
        let node = |id: u64, ok: Value, bad: Value| json!({"id": id, "success_nodes": ok, "failure_nodes": bad, "always_nodes": []});
        let ids = |list: Vec<Value>| list.iter().filter_map(|n| n["id"].as_u64()).collect::<Vec<_>>();
        assert_eq!(ids(in_order(&[node(1, json!([]), json!([])), node(2, json!([3, 4]), json!([])), node(3, json!([1]), json!([])), node(4, json!([1]), json!([3]))])), [2, 4, 3, 1]);
        // A loop and an unknown id must not lose anything.
        assert_eq!(ids(in_order(&[node(5, json!([6, 99]), json!([])), node(6, json!([5]), json!([]))])), [5, 6]);
        assert!(in_order(&[json!({"no": "id"})]).is_empty());
    }

    #[test]
    fn the_token_stays_on_its_server() {
        let next = |raw: Value| awx("https://awx.example.com/").next(&json!({"next": raw}));
        assert_eq!(next(json!("/api/v2/jobs/?page=2")).as_deref(), Some("https://awx.example.com/api/v2/jobs/?page=2"));
        assert!(next(json!("https://evil.example/api")).is_none() && next(json!("//evil.example/api")).is_none() && next(Value::Null).is_none());
    }

    #[test]
    fn addresses_and_complaints() {
        assert!(awx("https://awx.example.com").ready().is_ok() && awx("http://10.0.0.1:8052").ready().is_ok());
        for bad in ["", "awx.example.com", "ftp://a", "https://u:p@a.com"] {
            assert!(awx(bad).ready().unwrap_err().settings, "{bad}");
        }
        let job = |kind: &str| awx("https://a.com").job_url(&json!({"id": 7, "type": kind}));
        assert_eq!([job("job"), job("workflow_approval")], ["https://a.com/#/jobs/playbook/7/output", "https://a.com/#/workflow_approvals/7"]);
        assert_eq!(complaint(&json!({"detail": "No access"})), "No access");
        assert_eq!(complaint(&json!({"variables_needed_to_start": ["'ветка' value missing"]})), "Variables Needed To Start: 'ветка' value missing");
        assert!(complaint(&Value::Null).is_empty());
    }
}
