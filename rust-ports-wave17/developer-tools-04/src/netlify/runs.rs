//! Runs of the coding agents Netlify starts on a site.
use super::{api::{segment, Netlify, STORE}, sites};
use crate::kit::{self, array, id, number, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const DOCS: &str = "https://docs.netlify.com/build/build-with-ai/agent-runners/overview/";
/// The most characters of a change that are drawn; "Copy Changes" copies all.
const DIFF: usize = 20_000;

fn group(state: &str) -> (u8, &'static str) {
    match state {
        "await_input" => (0, "Waiting for You"),
        "running" | "new" => (1, "Active"),
        _ => (2, "Recent"),
    }
}

fn state(name: &str) -> (String, &'static str) {
    match name {
        "await_input" => ("Waiting for You".into(), "orange"),
        "new" => ("Starting".into(), "blue"),
        "running" => ("Running".into(), "blue"),
        "done" => ("Done".into(), "green"),
        "error" => ("Failed".into(), "red"),
        other => (kit::title_case(other), "secondarytext"),
    }
}

fn run(raw: &Value) -> Value {
    let person = ["display_name", "full_name", "email"].iter().map(|key| text(&raw["user"], key)).find(|name| !name.is_empty()).unwrap_or_default();
    json!({
        "id": id(&raw["id"]), "title": text(raw, "title"), "state": text(raw, "state"), "task": text(raw, "current_task"), "branch": text(raw, "branch"), "result": text(raw, "result_branch"),
        "pull": text(raw, "pr_url"), "pull_state": text(raw, "pr_state"), "preview": text(raw, "latest_session_deploy_url"), "created": text(raw, "created_at"), "updated": text(raw, "updated_at"), "done": text(raw, "done_at"),
        "person": person,
    })
}

/// The sites to choose from, favorites first, and the one that was chosen last.
async fn choose_site(netlify: &Netlify, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    if screen["sites"].is_null() {
        let stars = sites::favorites(netlify).await.unwrap_or_default();
        let answer = netlify.get("/sites", &[("filter", "all"), ("sort_by", "updated_at"), ("page", "1"), ("per_page", "100"), ("include_favorites", "true")]).await?;
        let mut all: Vec<Value> = array(&answer).iter().map(sites::brief).collect();
        all.sort_by_key(|site| !stars.iter().any(|one| site["id"] == one.as_str()));
        screen["sites"] = json!(all);
    }
    if screen["site"].is_null() {
        let saved = kit::recall(ctx, STORE).await["site"].take();
        let all = array(&screen["sites"]);
        screen["site"] = all.iter().find(|site| site["id"] == saved).or(all.first()).cloned().unwrap_or_default();
    }
    Ok(())
}

pub async fn load(netlify: &Netlify, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    if screen["choice"] == true {
        choose_site(netlify, ctx, screen).await?;
        if screen["site"].is_null() {
            return Err(Fault::titled("No Sites", "This token sees no Netlify site."));
        }
    }
    let answer = netlify.get("/agent_runners", &[("site_id", text(&screen["site"], "id")), ("per_page", "50")]).await?;
    let mut rows: Vec<Value> = array(&answer).iter().map(run).collect();
    rows.sort_by_key(|run| group(text(run, "state")).0);
    screen["rows"] = json!(rows);
    Ok(())
}

pub async fn pick_site(ctx: &ExtensionContext, chosen: &str, screen: &mut Value) -> Result<After, Fault> {
    let Some(site) = array(&screen["sites"]).iter().find(|site| site["id"] == chosen).cloned() else {
        return Err("This site is not in the list any more".into());
    };
    (screen["site"], screen["shown"]) = (site, Value::Null);
    kit::remember(ctx, STORE, "site", json!(chosen)).await?;
    Ok(After::Reload)
}

fn page(site: &Value, run: &Value) -> String {
    format!("{}/agent-runs/{}", text(site, "admin"), segment(text(run, "id")))
}

fn actions(view: &mut View, site: &Value, run: &Value) -> Vec<String> {
    let mut ids = vec![view.action("Open in Netlify", "open", page(site, run))];
    kit::link(view, &mut ids, "Open Preview", text(run, "preview"));
    kit::link(view, &mut ids, "Open Pull Request", text(run, "pull"));
    if group(text(run, "state")).0 < 2 {
        ids.push(kit::danger(view, "Stop Run", "stop-run", run.clone()));
    }
    if !text(run, "result").is_empty() {
        ids.push(kit::copy(view, "Copy Branch Name", text(run, "result"), "Copied the branch name"));
    }
    ids
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let site = &screen["site"];
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |run| ["title", "branch", "result", "person", "task"].map(|key| text(run, key)).join("\n") + &state(text(run, "state")).0);
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|run| {
            let (title, color) = state(text(run, "state"));
            let mut ids = vec![view.action("Show Details", "push", json!({"kind": "run", "site": site, "run": run}))];
            ids.extend(actions(view, site, run));
            ids.push(kit::refresh(view));
            let accessories = vec![kit::note(text(run, "person")), kit::note(kit::moment(text(run, "updated"), kit::MINUTE)), tag(title, color)];
            let name = match text(run, "title") { "" => "Agent Run", title => title };
            (group(text(run, "state")).1.to_owned(), Row { id: text(run, "id"), title: name, subtitle: text(run, "branch"), icon: kit::icon("circle-filled", color), accessories, actions: ids }.build())
        })
        .collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![view.action("Open Site in Netlify", "open", text(site, "admin")), view.action("About Agent Runners", "open", DOCS), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Agent Runs", &format!("No agent has worked on {} yet.", text(site, "name")), &ids));
    }
    let mut root = kit::searchable(screen, "Search agent runs", hidden, children);
    if screen["choice"] == true {
        root["props"]["searchBarAccessory"] = view.dropdown("Site", text(site, "id"), "site", array(&screen["sites"]).iter().map(|site| (text(site, "id"), text(site, "name"))));
    }
    Page::new(format!("Agent Runs: {}", text(site, "name")), root)
}

pub async fn load_run(netlify: &Netlify, screen: &mut Value) -> Result<(), Fault> {
    let path = format!("/agent_runners/{}", segment(text(&screen["run"], "id")));
    let sessions = [("order_by", "desc"), ("per_page", "100")];
    let sessions_path = format!("{path}/sessions");
    let diff_path = format!("{path}/diff");
    let (run_now, sessions, diff) = tokio::join!(netlify.get(&path, &[]), netlify.get(&sessions_path, &sessions), netlify.text(&diff_path, &[("strip_binary", "true")]));
    screen["run"] = run(&run_now?);
    // The state is worth showing without the rest.
    (screen["sessions"], screen["diff"]) = (sessions.unwrap_or(json!([])), json!(diff.unwrap_or_default().unwrap_or_default()));
    Ok(())
}

fn duration(run: &Value) -> String {
    let at = |key: &str| chrono::DateTime::parse_from_rfc3339(text(run, key)).ok();
    let Some((from, to)) = at("created").zip(at("done")) else { return String::new() };
    let minutes = (to - from).num_minutes().max(0);
    match minutes {
        0 => "Less than a minute".into(),
        1..=59 => format!("{minutes} min"),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

pub fn draw_run(screen: &Value, view: &mut View) -> Page {
    let (site, run) = (&screen["site"], &screen["run"]);
    let sessions = array(&screen["sessions"]);
    let latest = sessions.first().unwrap_or(&Value::Null);
    let diff = text(screen, "diff");
    let mut ids = actions(view, site, run);
    if !diff.is_empty() {
        ids.push(view.action("Copy Changes", "copy-diff", Value::Null));
    }
    ids.push(kit::refresh(view));
    let name = match text(run, "title") { "" => "Agent Run", title => title };
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(name));
    if !text(run, "task").is_empty() && group(text(run, "state")).0 < 2 {
        markdown.push_str(&format!("**Now:** {}\n\n", ui::escape_markdown(text(run, "task"))));
    }
    // The answer of the agent is Markdown already.
    let summary: String = ui::bounded(text(latest, "result"), 20_000).chars().take(1500).collect();
    if !summary.is_empty() {
        markdown.push_str(&format!("{summary}\n\n"));
    }
    if !diff.is_empty() {
        let shown: String = diff.chars().take(DIFF).collect();
        markdown.push_str(&format!("## Changes\n\n{}\n", kit::fenced(&ui::bounded(&shown, 100_000), "diff")));
        if shown.len() < diff.len() {
            markdown.push_str("\nThe rest is too long to show here. Copy the changes to see all of them.\n");
        }
    }
    let credits: f64 = sessions.iter().filter_map(|one| number(&one["usage"]["total_credits_cost"])).sum();
    let agent = &latest["agent_config"];
    let rows = [
        ("State", state(text(run, "state")).0), ("Site", text(site, "name").to_owned()), ("Branch", text(run, "branch").to_owned()), ("Result Branch", text(run, "result").to_owned()),
        ("Pull Request", kit::title_case(text(run, "pull_state"))), ("Agent", kit::title_case(text(agent, "agent"))), ("Model", text(agent, "model").to_owned()),
        ("Started By", text(run, "person").to_owned()), ("Started", kit::moment(text(run, "created"), kit::MINUTE)), ("Duration", duration(run)),
        ("Credits", if credits > 0.0 { format!("{}", (credits * 100.0).round() / 100.0) } else { String::new() }),
    ];
    Page::new(name, kit::detail(&markdown, &rows, ids))
}

pub async fn stop(netlify: &Netlify, ctx: &ExtensionContext, run: &Value) -> Result<After, Fault> {
    let name = match text(run, "title") { "" => "this agent run", title => title };
    if !kit::confirm(ctx, &format!("Stop {name}?"), "The agent stops working. What it has not finished may be lost.", "Stop Run").await? {
        return Ok(After::Stay);
    }
    netlify.send(Method::POST, &format!("/agent_runners/{}/stop", segment(text(run, "id"))), &[], json!({})).await?;
    kit::changed("Stopping the Run", "It takes a moment until the agent has stopped")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_that_wait_come_first() {
        let order = |name: &str| group(name).0;
        assert!(order("await_input") < order("running") && order("new") < order("done") && order("something") == 2);
        assert_eq!((state("cancelled").0, state("error").1), ("Cancelled".into(), "red"));
    }

    #[test]
    fn durations_are_short_words() {
        let of = |to: &str| duration(&json!({"created": "2026-01-01T10:00:00Z", "done": to}));
        assert_eq!((of("2026-01-01T10:00:20Z"), of("2026-01-01T10:42:00Z"), of("2026-01-01T12:05:00Z")), ("Less than a minute".into(), "42 min".into(), "2 h 5 min".into()));
        assert_eq!((of(""), of("2025-01-01T10:00:00Z")), (String::new(), "Less than a minute".into()));
    }
}
