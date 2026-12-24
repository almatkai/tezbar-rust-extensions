//! CircleCI: followed projects, their pipelines and workflows, and the jobs of a workflow.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, note, tag, text, when, words, After, App, Fault, Page, Row, View},
};
use chrono::Local;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const SITE: &str = "https://app.circleci.com";

struct Circle {
    api: Result<Api, Fault>,
    mine: bool,
}

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let link = Some(("Create a Token", "https://app.circleci.com/settings/user/tokens"));
    let key = api::key(preferences, "apiKey", "CircleCI", "API token", link)?;
    let headers = vec![("Circle-Token", key.clone()), ("Accept", "application/json".into())];
    Ok(Api::new("CircleCI", "https://circleci.com/api", &key, headers))
}

/// `https://github.com/a/b` as (`github`, `a/b`). Projects that are not on GitHub or Bitbucket have
/// addresses like `//circleci.com/organization/project`.
fn project(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.split_once("//").map(|(_, rest)| rest)?;
    let (host, name) = rest.split_once('/')?;
    let name = name.trim_matches('/');
    let host = match host {
        "github.com" => "github",
        "bitbucket.org" => "bitbucket",
        "circleci.com" => "circleci",
        other => other,
    };
    (!host.is_empty() && !name.is_empty()).then_some((host, name))
}

/// `gh/a/b` in the long form that the web app uses.
fn long(slug: &str) -> String {
    let path = |rest: &str| rest.split('/').map(segment).collect::<Vec<_>>().join("/");
    match slug.split_once('/') {
        Some(("gh", rest)) => format!("github/{}", path(rest)),
        Some(("bb", rest)) => format!("bitbucket/{}", path(rest)),
        _ => path(slug),
    }
}

fn state(status: &str) -> Value {
    match status {
        "success" => kit::icon("checkmark", "green"),
        "failed" | "failing" | "infrastructure_fail" | "timedout" => kit::icon("xmark", "red"),
        "error" => kit::icon("xmark", "orange"),
        "unauthorized" => kit::icon("warning", "red"),
        "on_hold" | "queued" | "blocked" => kit::icon("clock", "blue"),
        "canceled" => kit::icon("xmark", "secondaryText"),
        "not_run" => kit::icon("circle", "secondaryText"),
        _ => kit::icon("gear", "blue"),
    }
}

fn day(at: &str) -> String {
    when(at).map_or_else(|| "Unknown Date".into(), |t| t.with_timezone(&Local).format("%A, %b %-d, %Y").to_string())
}

fn clock(at: &str) -> String {
    when(at).map_or_else(String::new, |t| t.with_timezone(&Local).format("%H:%M").to_string())
}

/// One row for each workflow, and one for a pipeline that has none yet.
fn entries(pipeline: &Value, workflows: &[Value]) -> Vec<Value> {
    let vcs = &pipeline["vcs"];
    let branch = vcs["tag"].as_str().or(vcs["branch"].as_str()).unwrap_or_default();
    let base = json!({
        "pipeline": id(&pipeline["number"]), "slug": pipeline["project_slug"], "branch": branch, "by": pipeline["trigger"]["actor"]["login"],
        "pr": vcs["review_url"], "repo": vcs["target_repository_url"], "commit": vcs["commit"]["subject"],
        "created": pipeline["created_at"], "at": pipeline["created_at"], "id": pipeline["id"],
    });
    if workflows.is_empty() {
        return vec![base];
    }
    let row = |w: &Value| {
        let mut row = base.clone();
        row["workflow"] = w["id"].clone();
        row["id"] = w["id"].clone();
        row["name"] = w["name"].clone();
        row["status"] = w["status"].clone();
        row["at"] = if w["stopped_at"].is_string() { w["stopped_at"].clone() } else { w["created_at"].clone() };
        row
    };
    workflows.iter().map(row).collect()
}

fn timing(job: &Value) -> String {
    let (start, stop) = (kit::stamp(text(job, "started_at")), kit::stamp(text(job, "stopped_at")));
    match text(job, "status") {
        "success" if !stop.is_empty() => format!("Succeeded {stop}"),
        "failed" if !stop.is_empty() => format!("Failed {stop}"),
        "running" if !start.is_empty() => format!("Running since {start}"),
        other => words(other),
    }
}

impl Circle {
    async fn pipelines(&self, api: &Api, screen: &mut Value) -> Result<(), Fault> {
        let (host, name) = project(text(screen, "uri")).ok_or("CircleCI sent a project address that cannot be read.")?;
        let slug = long(&format!("{host}/{name}"));
        let mut path = format!("v2/project/{slug}/pipeline{}", if self.mine { "/mine" } else { "" });
        if screen["appending"] == true {
            path.push_str(&format!("?page-token={}", segment(text(screen, "next"))));
        }
        let answer = api.get(&path).await?;
        let pipelines = answer["items"].as_array().ok_or("CircleCI sent something that is not a list of pipelines.")?;
        let jobs = pipelines.iter().map(|p| (api.clone(), format!("v2/pipeline/{}/workflow", segment(text(p, "id"))))).collect();
        let answers = kit::fan_out(jobs, 6, |(api, path)| async move { api.get(&path).await }).await;
        let mut rows = vec![];
        for (pipeline, workflows) in pipelines.iter().zip(answers) {
            rows.extend(entries(pipeline, array(&workflows?["items"])));
        }
        kit::collect(screen, rows);
        screen["next"] = answer["next_page_token"].clone();
        screen["more"] = json!(answer["next_page_token"].is_string());
        Ok(())
    }

    fn projects(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |uri| uri.as_str().unwrap_or_default().to_owned());
        let rows: Vec<Value> = window.rows.iter().filter_map(|uri| {
            let uri = uri.as_str()?;
            let (host, name) = project(uri)?;
            let slug = long(&format!("{host}/{name}"));
            let actions = vec![
                view.action("List Pipelines", "push", json!({"kind": "pipelines", "uri": uri, "title": name})),
                view.action("Open in Browser", "open", format!("{SITE}/pipelines/{slug}")),
                view.action("Project Settings", "open", format!("{SITE}/settings/project/{slug}")),
                kit::refresh(view),
            ];
            let accessories = vec![note(if host == "github" { "" } else { host })];
            Some(Row { id: uri, title: name, icon: kit::icon("folder", "blue"), accessories, actions, ..Row::default() }.build())
        }).collect();
        let children = if rows.is_empty() {
            let ids = [view.action("Open CircleCI", "open", format!("{SITE}/projects")), kit::refresh(view)];
            vec![window.nothing("No Projects", "Follow a project in CircleCI to see it here.", &ids)]
        } else {
            vec![kit::section("Projects", window.total, rows)]
        };
        Page::new("Projects", window.list("Search projects", children, json!({})))
    }

    fn workflows(&self, screen: &Value, view: &mut View) -> Page {
        let words_of = |w: &Value| ["name", "branch", "status", "commit", "by", "pipeline"].map(|k| text(w, k)).join(" ");
        let window = kit::window(screen, array(&screen["rows"]), words_of);
        // Pipelines arrive with the newest first, so the days do too.
        let mut days: Vec<(String, Vec<Value>)> = vec![];
        for entry in &window.rows {
            let mut actions = vec![];
            let key = text(entry, "workflow");
            if key.is_empty() {
                actions.push(view.action("Open Project Pipelines", "open", format!("{SITE}/pipelines/{}", long(text(entry, "slug")))));
            } else {
                let url = format!("{SITE}/pipelines/workflows/{}", segment(key));
                let jobs = json!({
                    "kind": "jobs", "workflow": key, "pipeline": entry["pipeline"],
                    "title": format!("{} – {}", text(screen, "title"), text(entry, "name")),
                });
                actions.push(view.action("Show Jobs", "push", jobs));
                actions.push(view.action("Open Workflow", "open", url.as_str()));
                actions.push(kit::copy(view, "Copy Workflow URL", &url, "Workflow URL copied"));
            }
            for (name, field) in [("Pull Request", "pr"), ("Repository", "repo")] {
                let url = text(entry, field);
                if !url.is_empty() {
                    actions.push(view.action(&format!("Open {name}"), "open", url));
                    actions.push(kit::copy(view, &format!("Copy {name} URL"), url, "URL copied"));
                }
            }
            actions.push(kit::refresh(view));
            let status = text(entry, "status");
            let row = Row {
                id: text(entry, "id"),
                title: if key.is_empty() { "No Workflow" } else { text(entry, "name") },
                subtitle: text(entry, "branch"),
                icon: if key.is_empty() { kit::icon("circle", "secondaryText") } else { state(status) },
                accessories: vec![note(text(entry, "by")), tag(words(status), "secondaryText"), note(clock(text(entry, "at")))],
                actions,
                ..Row::default()
            }
            .build();
            let date = day(text(entry, "created"));
            match days.iter_mut().find(|d| d.0 == date) {
                Some(day) => day.1.push(row),
                None => days.push((date, vec![row])),
            }
        }
        let mut children: Vec<Value> = days.into_iter().map(|(date, rows)| kit::section(&date, rows.len(), rows)).collect();
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            let hint = if self.mine { "You have started no pipeline here. Switch off \"Only my pipelines\" in the settings to see all." } else { "This project has no pipeline yet." };
            children.push(window.nothing("No Pipelines", hint, &ids));
        }
        Page::new(text(screen, "title"), window.list("Search workflows", children, json!({})))
    }

    fn jobs(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |j| format!("{} {}", text(j, "name"), text(j, "status")));
        let workflow = segment(text(screen, "workflow"));
        let rows: Vec<Value> = window.rows.iter().map(|job| {
            let number = id(&job["job_number"]);
            // A job that waits for approval has no page of its own.
            let url = if number.is_empty() {
                format!("{SITE}/pipelines/workflows/{workflow}")
            } else {
                format!("{SITE}/pipelines/{}/{}/workflows/{workflow}/jobs/{number}", long(text(job, "project_slug")), text(screen, "pipeline"))
            };
            let actions = vec![
                view.action("Open Job in Browser", "open", url.as_str()),
                kit::copy(view, "Copy Job URL", &url, "Job URL copied"),
                kit::refresh(view),
            ];
            Row {
                id: text(job, "id"),
                title: text(job, "name"),
                icon: state(text(job, "status")),
                accessories: vec![note(timing(job))],
                actions,
                ..Row::default()
            }
            .build()
        }).collect();
        let children = if rows.is_empty() {
            let ids = [kit::refresh(view)];
            vec![window.nothing("No Jobs", "This workflow has no job.", &ids)]
        } else {
            vec![kit::section("Jobs", window.total, rows)]
        };
        Page::new(text(screen, "title"), window.list("Search jobs", children, json!({})))
    }
}

impl App for Circle {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        match text(screen, "kind") {
            "pipelines" => self.pipelines(api, screen).await?,
            "jobs" => {
                let answer = api.get(&format!("v2/workflow/{}/job", segment(text(screen, "workflow")))).await?;
                screen["rows"] = json!(answer["items"].as_array().ok_or("CircleCI sent something that is not a list of jobs.")?);
            }
            _ => {
                let answer = api.get("v1.1/me").await?;
                let projects = answer["projects"].as_object().ok_or("CircleCI sent no list of projects.")?;
                let mut uris: Vec<&String> = projects.keys().filter(|uri| project(uri).is_some()).collect();
                uris.sort_by_key(|uri| uri.to_lowercase());
                screen["rows"] = json!(uris);
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "pipelines" => self.workflows(screen, view),
            "jobs" => self.jobs(screen, view),
            _ => self.projects(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Circle { api: connect(preferences), mine: preferences["myPipelines"] == true };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_addresses_of_every_host_are_read() {
        assert_eq!(project("https://github.com/a/b"), Some(("github", "a/b")));
        assert_eq!(project("https://bitbucket.org/a/b/"), Some(("bitbucket", "a/b")));
        assert_eq!(project("//circleci.com/org-id/project-id"), Some(("circleci", "org-id/project-id")));
        for bad in ["", "github.com/a", "https://", "https://github.com/", "https://github.com"] {
            assert_eq!(project(bad), None, "{bad}");
        }
        assert_eq!(long("gh/a/b"), "github/a/b");
        assert_eq!(long("bb/a/b c"), "bitbucket/a/b%20c");
        assert_eq!(long("circleci/x/../y"), "circleci/x/%20/y");
    }

    #[test]
    fn a_pipeline_without_workflows_stays_visible() {
        let pipeline = json!({"id": "p", "number": 4, "vcs": {"branch": "main", "tag": null}, "created_at": "2026-01-01T00:00:00Z"});
        let rows = entries(&pipeline, &[]);
        assert_eq!((rows.len(), text(&rows[0], "branch"), rows[0]["workflow"].is_null()), (1, "main", true));
        let rows = entries(&pipeline, &[json!({"id": "w", "name": "тест", "status": "running", "stopped_at": null, "created_at": "x"})]);
        assert_eq!((text(&rows[0], "name"), text(&rows[0], "at"), text(&rows[0], "pipeline")), ("тест", "x", "4"));
    }

    #[test]
    fn a_job_says_when_it_ended() {
        assert!(timing(&json!({"status": "failed", "stopped_at": "2026-01-01T00:00:00Z"})).starts_with("Failed "));
        assert_eq!(timing(&json!({"status": "on_hold", "started_at": null})), "On hold");
    }
}
