//! Bitrise: builds, apps, starting a build, and the public Step Library.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, note, tag, text, when, After, App, Fault, Page, Row, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://app.bitrise.io";
const STEPS: &str = "https://bitrise-steplib-collection.s3.amazonaws.com/slim-spec.json.gz";
const PIPELINE: &str = "pipeline:";

struct Bitrise<'a> {
    api: Result<Api, Fault>,
    command: &'a str,
}

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let link = Some(("Create a Token", "https://app.bitrise.io/me/account/security"));
    let key = api::key(preferences, "apiKey", "Bitrise", "personal access token", link)?;
    // Bitrise wants the bare token, without a scheme.
    Ok(Api::new("Bitrise", "https://api.bitrise.io/v0.1", &key, vec![("Authorization", key.clone())]))
}

fn some(value: &str) -> Option<&str> {
    Some(value.trim()).filter(|v| !v.is_empty())
}

fn build(raw: &Value) -> Value {
    let workflow = some(text(raw, "triggered_workflow")).unwrap_or(text(raw, "pipeline_workflow_id"));
    json!({
        "id": raw["slug"], "number": id(&raw["build_number"]), "status": raw["status"].as_u64().unwrap_or(99),
        "message": ui::clean_line(text(raw, "commit_message"), 300), "reason": ui::clean_line(text(raw, "abort_reason"), 300),
        "workflow": workflow, "tag": raw["tag"], "branch": raw["branch"], "at": raw["triggered_at"],
        "pr": Some(id(&raw["pull_request_id"])).filter(|n| !n.is_empty() && n != "0"),
        "prUrl": raw["pull_request_view_url"], "app": raw["repository"]["title"],
    })
}

fn slim(raw: &Value) -> Value {
    json!({
        "id": raw["slug"], "title": raw["title"], "repo": raw["repo_url"],
        "owner": raw["owner"]["slug"], "ownerName": raw["owner"]["name"],
    })
}

/// The library maps step ids to versions; the newest step comes first.
fn steps(answer: &Value) -> Option<Vec<Value>> {
    let mut rows: Vec<Value> = answer["steps"]
        .as_object()?
        .iter()
        .filter_map(|(id, step)| {
            let latest = &step["versions"][text(step, "latest_version_number")];
            let version = if latest.is_object() { latest } else { step["versions"].as_object()?.values().next()? };
            Some(json!({
                "id": id, "title": some(text(version, "title")).unwrap_or(id), "summary": ui::clean_line(text(version, "summary"), 200),
                "maintainer": step["info"]["maintainer"], "deprecated": !text(&step["info"], "deprecate_notes").is_empty(),
                "at": version["published_at"], "source": version["source_code_url"],
            }))
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(when(text(row, "at"))));
    Some(rows)
}

/// What to send for a filled form.
fn order(form: &Value) -> Result<Value, (&'static str, String)> {
    let target = text(form, "workflow_or_pipeline");
    let mut params = match target.strip_prefix(PIPELINE) {
        _ if target.is_empty() => return Err(("workflow_or_pipeline", "Choose a workflow or a pipeline".into())),
        Some(pipeline) => json!({"pipeline_id": pipeline}),
        None => json!({"workflow_id": target}),
    };
    for (field, name) in [("branch", "branch"), ("message", "commit_message")] {
        if let Some(value) = some(text(form, field)) {
            params[name] = json!(value);
        }
    }
    Ok(json!({"build_params": params, "hook_info": {"type": "bitrise"}, "triggered_by": "Tezbar"}))
}

impl Bitrise<'_> {
    async fn apps(&self, api: &Api) -> Result<Vec<Value>, Fault> {
        let mut rows = vec![];
        let mut next = String::new();
        // A thousand apps are more than a list is good for.
        for _ in 0..20 {
            let after = if next.is_empty() { String::new() } else { format!("&next={}", segment(&next)) };
            let answer = api.get(&format!("apps?sort_by=last_build_at&limit=50{after}")).await?;
            let apps = answer["data"].as_array().ok_or("Bitrise sent something that is not a list of apps.")?;
            rows.extend(apps.iter().map(slim));
            next = text(&answer["paging"], "next").to_owned();
            if next.is_empty() {
                break;
            }
        }
        Ok(rows)
    }

    async fn builds(&self, api: &Api, app: &str, screen: &mut Value) -> Result<(), Fault> {
        let base = if app == "all" { "builds".to_owned() } else { format!("apps/{}/builds", segment(app)) };
        let next = if screen["appending"] == true { text(screen, "next") } else { "" };
        let after = if next.is_empty() { String::new() } else { format!("&next={}", segment(next)) };
        let answer = api.get(&format!("{base}?limit=50{after}")).await?;
        let rows = answer["data"].as_array().ok_or("Bitrise sent something that is not a list of builds.")?;
        kit::collect(screen, rows.iter().map(build).collect());
        screen["next"] = answer["paging"]["next"].clone();
        screen["more"] = json!(!text(&answer["paging"], "next").is_empty());
        Ok(())
    }

    fn build_row(&self, build: &Value, with_app: bool, view: &mut View) -> Value {
        let url = format!("{SITE}/build/{}", segment(text(build, "id")));
        let (number, pr) = (text(build, "number"), text(build, "prUrl"));
        let (label, icon) = match build["status"].as_u64() {
            Some(0) => ("In progress", kit::icon("clock", "purple")),
            Some(1) => ("Successful", kit::icon("checkmark", "green")),
            Some(2) => ("Failed", kit::icon("xmark", "red")),
            Some(3 | 4) => ("Aborted", kit::icon("warning", "yellow")),
            _ => ("Unknown", kit::icon("circle", "secondaryText")),
        };
        let mut actions = vec![view.action("Open Build in Browser", "open", url.as_str())];
        if !pr.is_empty() {
            actions.push(view.action("Open Pull Request", "open", pr));
        }
        actions.push(kit::copy(view, "Copy Build URL", &url, "Build URL copied"));
        if !pr.is_empty() {
            actions.push(kit::copy(view, "Copy Pull Request URL", pr, "Pull request URL copied"));
        }
        actions.push(kit::copy(view, "Copy Build Number", number, "Build number copied"));
        actions.push(kit::copy(view, "Copy Workflow ID", text(build, "workflow"), "Workflow ID copied"));
        actions.push(kit::refresh(view));
        let message = text(build, "message");
        Row {
            id: text(build, "id"),
            title: &if message.is_empty() { format!("Build #{number}") } else { message.to_owned() },
            subtitle: text(build, "reason"),
            icon,
            accessories: vec![
                note(if with_app { text(build, "app") } else { "" }),
                note(text(build, "workflow")),
                tag(text(build, "tag"), "blue"),
                note(some(text(build, "pr")).map(|n| format!("PR {n}")).unwrap_or_default()),
                tag(label, "secondaryText"),
                note(kit::stamp(text(build, "at"))),
            ],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn build_list(&self, screen: &Value, view: &mut View) -> Page {
        let own = text(screen, "kind") == "app-builds";
        let chosen = text(screen, "app");
        let words = |b: &Value| ["message", "number", "workflow", "app", "tag", "branch"].map(|k| text(b, k)).join(" ");
        let window = kit::window(screen, array(&screen["rows"]), words);
        let (mut running, mut finished) = (vec![], vec![]);
        for build in &window.rows {
            let row = self.build_row(build, !own && chosen == "all", view);
            if build["status"] == 0 { running.push(row) } else { finished.push(row) }
        }
        let mut children = vec![];
        for (title, rows) in [("In Progress", running), ("Completed", finished)] {
            if !rows.is_empty() {
                children.push(kit::section(title, rows.len(), rows));
            }
        }
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            children.push(window.nothing("No Builds", "Nothing has been built here yet.", &ids));
        }
        let mut extra = json!({});
        if !own {
            let mut options = vec![("all", "All apps")];
            options.extend(array(&screen["apps"]).iter().map(|a| (text(a, "id"), text(a, "title"))));
            extra["searchBarAccessory"] = kit::choice(view, "App", "app", chosen, "app", &options);
        }
        let title = if own { text(screen, "title") } else { "Builds" };
        Page::new(title, window.list("Search builds", children, extra))
    }

    fn app_list(&self, screen: &Value, view: &mut View) -> Page {
        let start = text(screen, "kind") == "start-build";
        let window = kit::window(screen, array(&screen["rows"]), |a| format!("{} {}", text(a, "title"), text(a, "ownerName")));
        let mut groups: Vec<(&str, &str, Vec<Value>)> = vec![];
        for app in &window.rows {
            let (key, title, repo) = (text(app, "id"), text(app, "title"), text(app, "repo"));
            let url = format!("{SITE}/app/{}", segment(key));
            let show = json!({"kind": "app-builds", "app": key, "title": title});
            let form = json!({"kind": "form", "app": key, "title": title});
            let mut actions = vec![];
            for (label, screen) in if start { [("Choose Workflow", form), ("Show Builds", show)] } else { [("Show Builds", show), ("Start Build", form)] } {
                actions.push(view.action(label, "push", screen));
            }
            actions.push(view.action("Open App in Browser", "open", url.as_str()));
            // Repositories added over SSH have no address a browser can open.
            if web::safe_link(repo).is_some() {
                actions.push(view.action("Open Repository in Browser", "open", repo));
            }
            actions.push(kit::copy(view, "Copy App URL", &url, "App URL copied"));
            if !repo.is_empty() {
                actions.push(kit::copy(view, "Copy Repository URL", repo, "Repository URL copied"));
            }
            actions.push(kit::refresh(view));
            let row = Row { id: key, title, icon: kit::icon("square", "blue"), actions, ..Row::default() }.build();
            match groups.iter_mut().find(|g| g.0 == text(app, "owner")) {
                Some(group) => group.2.push(row),
                None => groups.push((text(app, "owner"), text(app, "ownerName"), vec![row])),
            }
        }
        let mut children: Vec<Value> = groups.into_iter().map(|(_, name, rows)| kit::section(name, rows.len(), rows)).collect();
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            children.push(window.nothing("No Apps", "This token gives access to no app.", &ids));
        }
        let (title, hint) = if start { ("Start Build", "Choose an app to build") } else { ("Apps", "Search apps") };
        Page::new(title, window.list(hint, children, json!({})))
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let named = |list: &str, prefix: &str, label: &str| -> Vec<Value> {
            let names = array(&screen[list]).iter().filter_map(Value::as_str);
            names.map(|name| json!([format!("{prefix}{name}"), format!("{label}: {name}")])).collect()
        };
        let mut options = named("workflows", "", "Workflow");
        options.extend(named("pipelines", PIPELINE, "Pipeline"));
        if options.is_empty() {
            let ids = [kit::refresh(view)];
            let root = kit::list(vec![ui::empty("List.EmptyView", "No Workflows", "This app has no active workflow or pipeline.", &ids)], json!({}));
            return Page::new("Start Build", root);
        }
        let first = options[0][0].clone();
        let fields = vec![
            kit::describe("App", text(screen, "title")),
            kit::field("Dropdown", "workflow_or_pipeline", "Workflow", screen, first, json!({"options": options})),
            kit::field("TextField", "branch", "Branch", screen, json!(""), json!({"placeholder": "Optional"})),
            kit::field("TextArea", "message", "Message", screen, json!(""), json!({"placeholder": "Optional"})),
        ];
        let submit = view.submit("Start Build", "start", Value::Null);
        Page::new("Start Build", kit::form(fields, vec![submit]))
    }

    fn started(&self, screen: &Value, view: &mut View) -> Page {
        let (title, url) = (format!("Build #{} started", text(screen, "number")), text(screen, "url"));
        let mut actions = vec![];
        if web::safe_link(url).is_some() {
            actions.push(view.action("Open Build", "open", url));
            actions.push(kit::copy(view, "Copy Build URL", url, "Build URL copied"));
        }
        actions.push(view.action("Start Another Build", "back", Value::Null));
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(&title), ui::escape_markdown(url));
        Page::new("Build Started", kit::detail(&markdown, &[("App", text(screen, "title").to_owned())], actions))
    }

    fn step_list(&self, screen: &Value, view: &mut View) -> Page {
        let words = |s: &Value| ["title", "id", "summary", "maintainer"].map(|k| text(s, k)).join(" ");
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows: Vec<Value> = window.rows.iter().map(|step| {
            let (key, source) = (text(step, "id"), text(step, "source"));
            let mut actions = vec![view.action("Open Step in Browser", "open", format!("https://bitrise.io/integrations/steps/{}", segment(key)))];
            if !source.is_empty() {
                actions.push(view.action("Open Source Repository", "open", source));
            }
            actions.push(kit::copy(view, "Copy Step ID", key, "Step ID copied"));
            if !source.is_empty() {
                actions.push(kit::copy(view, "Copy Source URL", source, "Source URL copied"));
            }
            actions.push(kit::refresh(view));
            let by = match text(step, "maintainer") {
                "bitrise" => tag("Bitrise", "purple"),
                "verified" => tag("Verified", "blue"),
                _ => note(""),
            };
            Row {
                id: key,
                title: text(step, "title"),
                subtitle: text(step, "summary"),
                icon: kit::icon("code", "secondaryText"),
                accessories: vec![tag(if step["deprecated"] == true { "Deprecated" } else { "" }, "orange"), by],
                actions,
                ..Row::default()
            }
            .build()
        }).collect();
        let children = if rows.is_empty() {
            let ids = [kit::refresh(view)];
            vec![window.nothing("No Steps", "The Step Library is empty.", &ids)]
        } else {
            vec![kit::section("Steps", window.total, rows)]
        };
        Page::new("Step Library", window.list("Search steps", children, json!({})))
    }
}

impl App for Bitrise<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind == "steps" {
            // The library is public, so the token stays out of this request.
            let library = Api::new("The Step Library", STEPS, "", vec![]);
            let request = web::Request::get(STEPS).limit(48 * 1024 * 1024).timeout(25);
            let answer = library.read(request).await?;
            screen["rows"] = json!(steps(&answer).ok_or("The Step Library has an unknown format.")?);
            return Ok(());
        }
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let app = text(screen, "app").to_owned();
        match kind.as_str() {
            "builds" if screen["appending"] == true => self.builds(api, &app, screen).await?,
            "builds" => {
                let mut app = if app.is_empty() { kit::remembered(ctx, "app").await } else { app };
                let apps = self.apps(api).await?;
                // The remembered app may be gone.
                if !apps.iter().any(|a| text(a, "id") == app) {
                    app = "all".into();
                }
                screen["app"] = json!(app);
                screen["apps"] = json!(apps);
                self.builds(api, &app, screen).await?;
            }
            "app-builds" => self.builds(api, &app, screen).await?,
            "apps" | "start-build" => screen["rows"] = json!(self.apps(api).await?),
            "form" => {
                let answer = api.get(&format!("apps/{}/pipelines/active-pipelineables", segment(&app))).await?;
                for (name, list) in [("workflows", "active_workflows"), ("pipelines", "active_pipelines")] {
                    screen[name] = array(&answer["data"][list]).iter().map(|w| w["name"].clone()).collect();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "builds" | "app-builds" => self.build_list(screen, view),
            "form" => self.form(screen, view),
            "started" => self.started(screen, view),
            "steps" => self.step_list(screen, view),
            _ => self.app_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        match verb {
            "app" => {
                screen["app"] = json!(text(form, "value"));
                kit::remember(ctx, "app", &screen["app"]).await;
                Ok(After::Reload)
            }
            "start" => {
                let body = order(form).map_err(|error| kit::invalid(screen, payload, &[error]))?;
                kit::typed(screen, payload);
                let api = self.api.as_ref().map_err(Clone::clone)?;
                let path = format!("apps/{}/builds", segment(text(screen, "app")));
                let answer = api.write(Method::POST, &path, Some(body)).await?;
                screen["values"] = Value::Null;
                Ok(After::Push(json!({
                    "kind": "started", "title": screen["title"], "number": id(&answer["build_number"]), "url": answer["build_url"],
                })))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Bitrise { api: connect(&payload["preferences"]), command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_order_names_a_workflow_or_a_pipeline() {
        let sent = order(&json!({"workflow_or_pipeline": "deploy", "branch": " main ", "message": ""})).unwrap();
        assert_eq!(sent["build_params"], json!({"workflow_id": "deploy", "branch": "main"}));
        let sent = order(&json!({"workflow_or_pipeline": "pipeline:релиз", "message": "Привет 🚀"})).unwrap();
        assert_eq!(sent["build_params"], json!({"pipeline_id": "релиз", "commit_message": "Привет 🚀"}));
        assert!(order(&json!({"branch": "main"})).is_err());
    }

    #[test]
    fn the_library_is_sorted_and_survives_gaps() {
        let rows = steps(&json!({"steps": {
            "old": {"versions": {"1.0": {"title": "Old", "published_at": "2020-01-01T00:00:00Z"}}},
            "new": {"latest_version_number": "2.0", "info": {"maintainer": "bitrise"}, "versions": {
                "1.0": {"title": "First"}, "2.0": {"title": "New", "published_at": "2026-11-13T14:07:26.749714735Z"}}},
            "bare": {"versions": {"1.0": {}}},
            "none": {},
        }})).unwrap();
        assert_eq!(rows.iter().map(|r| text(r, "title")).collect::<Vec<_>>(), ["New", "Old", "bare"]);
        assert!(steps(&json!([])).is_none());
    }

    #[test]
    fn a_build_keeps_what_the_list_shows() {
        let row = build(&json!({"build_number": 7, "slug": "s", "status": 2, "pull_request_id": 0, "commit_message": "a\nb"}));
        assert_eq!((text(&row, "number"), text(&row, "message"), row["pr"].is_null()), ("7", "a b", true));
        assert_eq!(build(&json!({}))["status"], 99);
    }
}
