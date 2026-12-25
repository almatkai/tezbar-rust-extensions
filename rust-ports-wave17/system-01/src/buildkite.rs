//! Buildkite: pipelines of an organization, recent builds, and the steps of a build in stages.
use crate::shared;
use serde_json::{json, Value};
use shared::Step;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const PIPELINES: &str = "query($org: ID!, $search: String) { organization(slug: $org) { pipelines(first: 20, archived: false, order: NAME_WITH_FAVORITES_FIRST, search: $search) { edges { node { slug name description favorite url builds(first: 1) { edges { node { state } } } } } } } }";
const BUILDS: &str = "query($pipeline: ID!) { pipeline(slug: $pipeline) { builds(first: 20) { edges { node { id uuid branch createdAt message number state url pipeline { name slug } } } } } }";
const MINE: &str = "query { viewer { user { builds(first: 20) { edges { node { id uuid branch createdAt message number state url pipeline { name slug } } } } } } }";
const BUILD: &str = "query($uuid: ID!) { build(uuid: $uuid) { number url pipeline { name } jobs(first: 100) { count pageInfo { hasNextPage } edges { node { __typename ... on JobTypeCommand { id label state url step { ...parts } } ... on JobTypeBlock { id label state isUnblockable step { ...parts } } ... on JobTypeWait { id label state step { ...parts } } ... on JobTypeTrigger { id label state step { ...parts } } } } } } } fragment parts on Step { key dependencies(first: 100) { edges { node { key } } } }";
const UNBLOCK: &str = "mutation($id: ID!) { jobTypeBlockUnblock(input: {id: $id}) { jobTypeBlock { id state } } }";

struct Api(String);

impl Api {
    async fn ask(&self, query: &str, variables: Value) -> Result<Value, String> {
        let body = json!({"query": query, "variables": variables});
        let reply = Request::post("https://graphql.buildkite.com/v1", body).bearer(&self.0).timeout(30).limit(16 * 1024 * 1024).send().await?;
        let answer = reply.json();
        let said = answer.as_ref().map(|answer| shared::show(&answer["errors"][0]["message"])).unwrap_or_default().replace(&self.0, "…");
        if reply.status == 401 {
            return Err("Buildkite rejected the API token. Check in the settings that it is valid and has GraphQL API access.".into());
        }
        // Errors of a query arrive with a good status.
        if !said.is_empty() {
            return Err(format!("Buildkite says: {said}"));
        }
        reply.success()?;
        Ok(answer?["data"].clone())
    }

    async fn load(&self, key: &str, fresh: bool, query: &str, variables: Value) -> Result<Arc<Value>, String> {
        shared::cached(&shared::account_key(&self.0, key), fresh, self.ask(query, variables)).await
    }
}

/// The items of a GraphQL connection.
fn nodes(connection: &Value) -> impl Iterator<Item = &Value> {
    shared::list(&connection["edges"]).iter().map(|edge| &edge["node"]).filter(|node| node.is_object())
}

/// "Release #12"
fn label(build: &Value) -> String {
    let name = shared::show(&build["pipeline"]["name"]);
    let number = shared::show(&build["number"]);
    if name.is_empty() { format!("Build #{number}") } else { format!("{name} #{number}") }
}

/// The state in words, and an icon with its colour.
fn state(raw: &str) -> (String, &'static str, &'static str) {
    let (icon, color) = match raw {
        "PASSED" | "FINISHED" | "UNBLOCKED" => ("Checkmark", "green"),
        "FAILED" | "BROKEN" | "TIMED_OUT" | "TIMING_OUT" | "EXPIRED" | "UNBLOCKED_FAILED" | "WAITING_FAILED" => ("XMark", "red"),
        "CREATING" | "RUNNING" | "ACCEPTED" | "ASSIGNED" => ("Circle", "yellow"),
        "BLOCKED" | "BLOCKED_FAILED" => ("Warning", "orange"),
        "CANCELED" | "CANCELING" | "SKIPPED" => ("Minus", "secondaryText"),
        _ => ("Circle", "secondaryText"),
    };
    (shared::line(raw).to_lowercase().replace('_', " "), icon, color)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, session: &mut Value) -> CoreResult {
    let root = if command == "my-builds" { json!({"s": "mine", "q": ""}) } else { json!({"s": "pipelines", "q": "", "remote": true}) };
    let step = shared::step(ctx, op, payload, session, root).await?;
    if let Step::Done(reply) = step {
        return Ok(reply);
    }
    let Some(api) = shared::key(payload, "token").map(Api) else {
        return Ok(shared::setup(session, "Buildkite Is Not Set Up", "Enter an API access token with GraphQL API access in the settings."));
    };
    match step {
        Step::Show { fresh } => draw(&api, payload, session, fresh).await,
        Step::Verb(verb, data) if verb == "unblock" => unblock(ctx, &api, payload, session, &data).await,
        _ => draw(&api, payload, session, false).await,
    }
}

/// Unblocks the listed steps after a question. `data` has the steps and the name of the build.
async fn unblock(ctx: &ExtensionContext, api: &Api, payload: &Value, session: &mut Value, data: &Value) -> CoreResult {
    let steps = shared::list(&data["steps"]);
    let name = |step: &Value| shared::show(&step["label"]);
    let total = shared::count(steps.len(), "step");
    let (title, detail) = match (steps, data["all"] == true) {
        ([], _) => return Err("No blocked steps".into()),
        ([one], false) => ("Unblock step?".to_owned(), name(one)),
        _ => {
            let mut lines: Vec<String> = steps.iter().take(15).map(|step| format!("• {}", name(step))).collect();
            if steps.len() > lines.len() {
                lines.push(format!("and {} more", steps.len() - lines.len()));
            }
            (format!("Unblock {total} on {}?", ui::text(data, "build")), lines.join("\n"))
        }
    };
    if !shared::confirm(ctx, &title, &detail, "Unblock").await? {
        return Ok(sdk::unchanged());
    }
    let mut failures = vec![];
    for step in steps {
        if let Err(reason) = api.ask(UNBLOCK, json!({"id": step["id"]})).await {
            failures.push(format!("{}: {reason}", name(step)));
        }
    }
    shared::forget();
    let done = steps.len() - failures.len();
    let said = match failures.first() {
        None => format!("Unblocked {total}"),
        Some(first) => format!("Unblocked {done} / {}, {} failed. {first}", steps.len(), failures.len()),
    };
    Ok(shared::say(draw(api, payload, session, true).await?, &said, failures.is_empty()))
}

async fn draw(api: &Api, payload: &Value, session: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(session);
    let favorites = payload["preferences"]["favoriteBranches"].as_str().unwrap_or("main, master").to_owned();
    let result = match ui::text(&screen, "s") {
        "mine" => api.load("mine", fresh, MINE, json!({})).await.map(|data| draw_mine(session, &data)),
        "builds" => {
            let pipeline = ui::text(&screen, "pipeline");
            let data = api.load(&format!("builds {pipeline}"), fresh, BUILDS, json!({"pipeline": pipeline})).await;
            data.map(|data| draw_builds(session, &data, &favorites))
        }
        "graph" => {
            let id = ui::text(&screen, "uuid");
            let data = api.load(&format!("build {id}"), fresh, BUILD, json!({"uuid": id})).await;
            data.map(|data| draw_graph(session, &data["build"]))
        }
        _ => {
            let org = shared::preference(payload, "org");
            if org.is_empty() {
                return Ok(shared::setup(session, "Buildkite Is Not Set Up", "Enter the slug of your organization in the settings."));
            }
            let search = ui::text(&screen, "q").trim();
            let data = api.load(&format!("pipelines {org} {search}"), fresh, PIPELINES, json!({"org": org, "search": search})).await;
            data.and_then(|data| if data["organization"].is_object() { Ok(data) } else { Err("Buildkite did not find the organization. Check its slug in the settings.".into()) })
                .map(|data| draw_pipelines(session, &data, &org))
        }
    };
    Ok(result.unwrap_or_else(|reason| {
        let title = if screen["s"] == "pipelines" { "Pipelines Not Available" } else { "Builds Not Available" };
        let mut reply = shared::failed(session, title, &reason);
        if screen["remote"] == true {
            reply["root"]["props"]["searchBarPlaceholder"] = json!("Filter pipelines by name...");
        }
        reply
    }))
}

fn draw_pipelines(session: &mut Value, data: &Value, org: &str) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let (mut favorite, mut other) = (vec![], vec![]);
    for pipeline in nodes(&data["organization"]["pipelines"]) {
        let slug = ui::text(pipeline, "slug");
        let mut actions = view.link_actions("Open in Browser", "Copy URL", ui::text(pipeline, "url"));
        actions.push(view.action("View Builds", "push", json!({"s": "builds", "q": "", "pipeline": format!("{org}/{slug}"), "title": pipeline["name"]})));
        shared::shortcut(&mut view, &["cmd"], ".");
        actions.push(refresh.clone());
        let (words, icon, color) = state(nodes(&pipeline["builds"]).next().map(|build| ui::text(build, "state")).unwrap_or_default());
        let mut row = shared::row(slug, &shared::show(&pipeline["name"]), &shared::show(&pipeline["description"]), icon, &[words], &actions);
        shared::tint(&mut row, color);
        if pipeline["favorite"] == true { &mut favorite } else { &mut other }.push(row);
    }
    let sections = [("Favorites", favorite), ("All pipelines", other)];
    let mut rows: Vec<Value> = sections.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Pipelines", "No pipeline of the organization has that name.", std::slice::from_ref(&refresh)));
    }
    let props = json!({"searchBarPlaceholder": "Filter pipelines by name...", "actionIds": [refresh]});
    shared::finish(session, view, "Pipelines", ui::node("List", props, rows))
}

fn build_row(view: &mut View, build: &Value, refresh: &str) -> Value {
    let mut actions = view.link_actions("Open in Browser", "Copy URL", ui::text(build, "url"));
    actions.push(view.action("Show Build Graph", "push", json!({"s": "graph", "q": "", "uuid": build["uuid"], "title": label(build), "url": build["url"]})));
    shared::shortcut(view, &["cmd", "shift"], "g");
    actions.push(refresh.to_owned());
    let (words, icon, color) = state(ui::text(build, "state"));
    let message = Some(shared::show(&build["message"])).filter(|text| !text.is_empty()).unwrap_or_else(|| label(build));
    let number = format!("#{}", shared::show(&build["number"]));
    let pipeline = Some(shared::show(&build["pipeline"]["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| number.clone());
    let when = shared::ago(build["createdAt"].as_str().and_then(shared::moment), chrono::Utc::now());
    let mut row = shared::row(ui::text(build, "id"), &message, &pipeline, icon, &[words, when], &actions);
    row["props"]["keywords"] = json!([number]);
    shared::tint(&mut row, color);
    row
}

fn draw_mine(session: &mut Value, data: &Value) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = nodes(&data["viewer"]["user"]["builds"]).map(|build| build_row(&mut view, build, &refresh)).collect();
    draw_build_list(session, view, "My Builds", rows, refresh)
}

fn draw_builds(session: &mut Value, data: &Value, favorites: &str) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let favorites: Vec<&str> = favorites.split(',').map(str::trim).collect();
    let mut branches: Vec<(String, Vec<Value>)> = vec![];
    for build in nodes(&data["pipeline"]["builds"]) {
        let (branch, row) = (shared::show(&build["branch"]), build_row(&mut view, build, &refresh));
        match branches.iter_mut().find(|(name, _)| *name == branch) {
            Some((_, rows)) => rows.push(row),
            None => branches.push((branch, vec![row])),
        }
    }
    // The sort keeps the order of the others, which is newest first.
    branches.sort_by_key(|(name, _)| !favorites.contains(&name.as_str()));
    let rows = branches.into_iter().map(|(name, rows)| ui::section(&name, rows)).collect();
    let title = shared::show(&shared::top(session)["title"]);
    draw_build_list(session, view, &format!("Builds of {title}"), rows, refresh)
}

fn draw_build_list(session: &mut Value, view: View, title: &str, rows: Vec<Value>, refresh: String) -> Value {
    if rows.is_empty() {
        return shared::notice(session, view, "No Builds", "There are no builds here yet.", &[refresh]);
    }
    let props = json!({"searchBarPlaceholder": "Filter builds by name...", "actionIds": [refresh]});
    shared::finish(session, view, title, ui::node("List", props, rows))
}

// ---- The steps of a build ----

fn kind(job: &Value) -> &'static str {
    match ui::text(job, "__typename") {
        "JobTypeBlock" => "Block",
        "JobTypeWait" => "Wait",
        "JobTypeTrigger" => "Trigger",
        _ => "Command",
    }
}

fn job_label(job: &Value) -> String {
    let named = [&job["label"], &job["step"]["key"]].into_iter().map(shared::show).find(|text| !text.is_empty());
    named.unwrap_or_else(|| kind(job).to_lowercase())
}

fn needs(job: &Value) -> Vec<&str> {
    nodes(&job["step"]["dependencies"]).filter_map(|step| step["key"].as_str()).filter(|key| !key.is_empty()).collect()
}

fn blocked(job: &Value) -> bool {
    kind(job) == "Block" && job["state"] == "BLOCKED" && job["isUnblockable"] != false
}

/// The stage of every job: one more than the latest stage it depends on. Jobs that depend on
/// nothing known are in the first one, and a circle of dependencies does not go on forever.
fn stages(jobs: &[&Value]) -> Vec<usize> {
    let known: HashMap<&str, usize> = jobs.iter().enumerate().filter_map(|(at, job)| Some((job["step"]["key"].as_str()?, at))).collect();
    let needs: Vec<Vec<usize>> = jobs.iter().map(|job| needs(job).into_iter().filter_map(|key| known.get(key).copied()).collect()).collect();
    let mut stage = vec![0; jobs.len()];
    // No chain is longer than the number of jobs, so after that many rounds only a circle still grows.
    for _ in 0..jobs.len() {
        let next: Vec<usize> = needs.iter().map(|needs| needs.iter().map(|at| stage[*at] + 1).max().unwrap_or(0).min(jobs.len())).collect();
        if next == stage {
            break;
        }
        stage = next;
    }
    stage
}

fn draw_graph(session: &mut Value, build: &Value) -> Value {
    let screen = shared::top(session);
    let (title, page) = (shared::show(&screen["title"]), ui::text(&screen, "url").to_owned());
    let mut view = View::default();
    let general = [view.action("Open Build in Browser", "open", page), view.action("Refresh", "refresh", Value::Null)];
    let jobs: Vec<&Value> = nodes(&build["jobs"]).filter(|job| job["id"].is_string()).collect();
    if jobs.is_empty() {
        return shared::notice(session, view, "No Steps", "This build has no steps yet.", &general);
    }
    let waiting: Vec<Value> = jobs.iter().filter(|job| blocked(job)).map(|job| json!({"id": job["id"], "label": job_label(job)})).collect();
    let all = (!waiting.is_empty()).then(|| {
        let id = view.action(&format!("Unblock All Steps ({})", waiting.len()), "unblock", json!({"steps": waiting, "build": title, "all": true}));
        shared::danger(&mut view);
        shared::shortcut(&mut view, &["cmd", "shift"], "u");
        id
    });
    let mut levels: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
    for (job, stage) in jobs.iter().zip(stages(&jobs)) {
        levels.entry(stage).or_default().push(job_row(&mut view, job, &general, all.as_ref()));
    }
    let mut rows = vec![];
    if build["jobs"]["pageInfo"]["hasNextPage"] == true {
        let total = build["jobs"]["count"].as_u64().map_or_else(|| "many".into(), |count| count.to_string());
        let text = format!("Showing first {} of {total} steps", jobs.len());
        let note = shared::row("notice", &text, "Open this build in Buildkite to see the rest", "Warning", &[], &general[..1]);
        rows.push(ui::section("Notice", vec![note]));
    }
    for (stage, jobs) in levels {
        let mut section = ui::section(&format!("Stage {}", stage + 1), vec![]);
        section["props"]["subtitle"] = json!(shared::count(jobs.len(), "step"));
        section["children"] = Value::Array(jobs);
        rows.push(section);
    }
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter steps…", "actionIds": general});
    shared::finish(session, view, &title, ui::node("List", props, rows))
}

fn job_row(view: &mut View, job: &Value, general: &[String], all: Option<&String>) -> Value {
    let (name, needs) = (job_label(job), needs(job).join(", "));
    let (words, icon, color) = state(ui::text(job, "state"));
    let mut actions = vec![];
    if blocked(job) {
        actions.push(view.action("Unblock Step", "unblock", json!({"steps": [{"id": job["id"], "label": name}]})));
    }
    let link = job["url"].as_str().filter(|url| !url.is_empty());
    actions.extend(link.map(|url| view.action("Open Job in Browser", "open", url)));
    actions.extend(general.iter().cloned());
    actions.extend(all.cloned());
    let waits = if needs.is_empty() { String::new() } else { format!("← {}", shared::line(&needs)) };
    let mut row = shared::row(ui::text(job, "id"), &name, "", icon, &[kind(job).to_lowercase(), waits], &actions);
    shared::tint(&mut row, color);
    let facts = [
        ("Label", name),
        ("Type", kind(job).to_owned()),
        ("State", words),
        ("Key", shared::show(&job["step"]["key"])),
        ("Depends on", needs),
    ];
    let mut facts = shared::labels(shared::ASIDE, &facts);
    if let Some(url) = link.and_then(tezbar_port_kit::web::safe_link) {
        facts.push(ui::node("List.Item.Detail.Metadata.Link", json!({"title": "Job", "text": "Open in Buildkite", "target": url}), vec![]));
    }
    shared::aside(&mut row, "", facts);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(key: Option<&str>, needs: &[&str]) -> Value {
        let edges: Vec<Value> = needs.iter().map(|key| json!({"node": {"key": key}})).collect();
        json!({"__typename": "JobTypeCommand", "id": "x", "step": {"key": key, "dependencies": {"edges": edges}}})
    }

    fn stages_of(jobs: &[Value]) -> Vec<usize> {
        stages(&jobs.iter().collect::<Vec<_>>())
    }

    #[test]
    fn stages_follow_the_dependencies() {
        let jobs = [job(Some("deploy"), &["test", "build"]), job(Some("build"), &[]), job(Some("test"), &["build"]), job(None, &[]), job(Some("тест"), &["gone"])];
        assert_eq!(stages_of(&jobs), [2, 0, 1, 0, 0]);
        // A circle ends, whatever the stages are.
        assert_eq!(stages_of(&[job(Some("a"), &["b"]), job(Some("b"), &["a"]), job(Some("c"), &["c"])]).len(), 3);
        assert_eq!(stages_of(&[]), [] as [usize; 0]);
        let chain: Vec<Value> = (0..100).map(|n| job(Some(&format!("k{n}")), &[&format!("k{}", n + 1)])).collect();
        assert_eq!(stages_of(&chain)[0], 99);
    }

    #[test]
    fn jobs_have_a_name_and_only_some_can_be_unblocked() {
        assert_eq!(job_label(&json!({"label": " ", "step": {"key": "lint"}})), "lint");
        assert_eq!(job_label(&json!({"__typename": "JobTypeWait", "label": null, "step": null})), "wait");
        let block = |state: &str, can: Value| json!({"__typename": "JobTypeBlock", "state": state, "isUnblockable": can});
        assert!(blocked(&block("BLOCKED", json!(true))) && blocked(&block("BLOCKED", json!(null))));
        assert!(!blocked(&block("BLOCKED", json!(false))) && !blocked(&block("UNBLOCKED", json!(true))));
        assert_eq!(label(&json!({"number": 7})), "Build #7");
    }
}
