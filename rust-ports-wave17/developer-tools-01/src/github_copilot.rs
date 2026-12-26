//! Tasks of the GitHub Copilot coding agent: list, logs, new tasks, issues for Copilot and usage.
use crate::{github, kit::{self, array, text, After, App, Fault, Page, Row, Service, View}, time, tray::{self, Menu}};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

mod log;

const API: &str = "https://api.github.com";
const GRAPHQL: &str = "https://api.github.com/graphql";
/// Session logs, custom agents and the list of models are only here.
const AGENTS: &str = "https://api.githubcopilot.com/agents";
const TOKENS: (&str, &str) = ("Create a Token", "https://github.com/settings/personal-access-tokens");
const FEATURES: &str = "https://github.com/settings/copilot/features";
const RECENT: &str = "repositories";
/// For when GitHub does not list its models. Of the seven that it documents for tasks, it has retired
/// six by October 2026, and it does not say under which names tasks take the newer ones.
/// Sources: https://docs.github.com/en/rest/agent-tasks/agent-tasks and
/// https://docs.github.com/en/copilot/reference/ai-models/supported-models
const MODELS: [(&str, &str); 1] = [("gpt-5.3-codex", "GPT-5.3-Codex")];

// ---------------------------------------------------------------- GitHub

#[derive(Clone)]
struct Client {
    api: Service,
    agents: Service,
}

/// Why GitHub does not let this token near the tasks.
fn refused(fault: Fault) -> Fault {
    if !matches!(fault.status, 403 | 404) {
        return fault;
    }
    let message = format!("Check that the Copilot coding agent is turned on for you, that your plan includes it, and that your token may read and write agent tasks. {}", fault.message);
    Fault { status: fault.status, ..Fault::setup("GitHub Refused", message.trim(), Some(("Open Copilot Settings", FEATURES))) }
}

fn is_pull(artifact: &Value) -> bool {
    artifact["type"] == "pull" || artifact["data"]["type"] == "pull"
}

impl Client {
    fn new(token: &str) -> Self {
        let service = || Service::new("Authorization", format!("Bearer {token}"), token);
        Self {
            api: service().header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2026-03-10"),
            agents: service().header("Copilot-Integration-Id", "copilot-raycast"),
        }
    }

    fn signed_in(payload: &Value) -> Result<Self, Fault> {
        let message = "Add a GitHub personal access token of an account with Copilot in the extension settings.";
        kit::secret(payload, "accessToken", "Add Your GitHub Token", message, Some(TOKENS)).map(|token| Self::new(&token))
    }

    /// The latest tasks as `{id, name, state, created, repository, pull}`.
    async fn tasks(&self) -> Result<Vec<Value>, Fault> {
        let answer = self.api.get(&format!("{API}/agents/tasks?sort=updated_at&direction=desc")).await.map_err(refused)?;
        let tasks = kit::listed(&answer, "/tasks")?;
        let pull_id = |task: &Value| array(&task["artifacts"]).iter().find(|a| is_pull(a)).and_then(|a| a["data"]["global_id"].as_str()).map(str::to_owned);
        let mut ids: Vec<String> = tasks.iter().filter_map(pull_id).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut repositories: Vec<String> = tasks.iter().filter(|t| pull_id(t).is_none()).map(|t| kit::id(&t["repository"]["id"])).filter(|id| !id.is_empty()).collect();
        repositories.sort_unstable();
        repositories.dedup();
        let urls = repositories.iter().map(|id| format!("{API}/repositories/{}", kit::part(id))).collect();
        // A task whose pull request or repository cannot be read is still worth showing.
        let (pulls, names) = tokio::join!(self.pulls(&ids), self.api.gets(urls));
        let name_of = |id: &str| repositories.iter().position(|known| known == id).and_then(|at| names[at].as_ref().ok()).map(|found| found["full_name"].clone());
        Ok(tasks
            .iter()
            .map(|task| {
                let pull = pull_id(task).and_then(|id| ids.iter().position(|known| *known == id)).and_then(|at| array(&pulls).get(at)).cloned().unwrap_or_default();
                let repository = match pull["repository"]["nameWithOwner"].as_str() {
                    Some(name) => json!(name),
                    None => name_of(&kit::id(&task["repository"]["id"])).unwrap_or_default(),
                };
                json!({"id": kit::id(&task["id"]), "name": task["name"], "state": task["state"], "created": task["created_at"], "repository": repository, "pull": pull})
            })
            .collect())
    }

    /// The pull requests with these ids, in their order; `null` for one that cannot be read.
    async fn pulls(&self, ids: &[String]) -> Value {
        if ids.is_empty() {
            return Value::Null;
        }
        let query = "query($ids: [ID!]!) { nodes(ids: $ids) { ... on PullRequest { title state url repository { nameWithOwner } } } }";
        let first: Vec<&String> = ids.iter().take(100).collect();
        github::ask(&self.api, GRAPHQL, query, json!({"ids": first})).await.map(|found| found["nodes"].clone()).unwrap_or_default()
    }

    /// The sessions of a task with their logs. A finished one is not fetched again.
    async fn sessions(&self, task: &str, known: &Value) -> Result<Vec<Value>, Fault> {
        let answer = self.api.get(&format!("{API}/agents/tasks/{}", kit::part(task))).await.map_err(refused)?;
        let jobs = array(&answer["sessions"])
            .iter()
            .map(|session| {
                let state = text(session, "state").to_owned();
                let id = kit::id(&session["id"]);
                let name = kit::short(text(session, "name"));
                let error = kit::short(text(&session["error"], "message"));
                let done = kit::found(array(known), &id).filter(|s| !busy(text(s, "state")) && s["state"] == state.as_str() && s["missing"] != true).cloned();
                let service = self.agents.clone();
                async move {
                    if let Some(done) = done {
                        return Ok(done);
                    }
                    let log = service.text(&format!("{AGENTS}/sessions/{}/logs", kit::part(&id))).await;
                    let missing = log.is_err();
                    let mut entries = match log {
                        Ok(raw) => log::read(&raw),
                        Err(fault) => vec![json!({"kind": "info", "text": format!("GitHub did not give the log of this session. Open the task in your browser to read it. ({})", fault.line())})],
                    };
                    if !error.is_empty() {
                        entries.push(json!({"kind": "error", "text": error}));
                    }
                    Ok(json!({"id": id, "name": name, "state": state, "entries": entries, "missing": missing}))
                }
            })
            .collect();
        kit::all(jobs).await.into_iter().collect()
    }

    /// The names of custom agents and models a repository can use.
    async fn choices(&self, repository: &str) -> (Vec<Value>, Vec<Value>) {
        let agents = format!("{AGENTS}/swe/custom-agents/{}?exclude_invalid_config=true", path(repository));
        let models = format!("{AGENTS}/swe/models");
        // Both services answer only some kinds of tokens, and nobody has to choose.
        let (agents, models) = tokio::join!(self.agents.get(&agents), self.agents.get(&models));
        let pairs = |rows: &Value, id: &str, name: &str| -> Vec<Value> {
            let named = |row: &Value| [text(row, name), text(row, id)].into_iter().find(|n| !n.is_empty()).map(kit::short).unwrap_or_default();
            array(rows).iter().filter(|row| !text(row, id).is_empty()).map(|row| json!([row[id], named(row)])).collect()
        };
        let agents = agents.map(|found| pairs(&found["agents"], "name", "display_name")).unwrap_or_default();
        let mut models = models.map(|found| pairs(&found["data"], "id", "name")).unwrap_or_default();
        if models.is_empty() {
            models = MODELS.iter().map(|(id, name)| json!([id, name])).collect();
        }
        (agents, models)
    }
}

fn busy(state: &str) -> bool {
    matches!(state, "queued" | "in_progress")
}

/// `owner/name` inside an address.
fn path(repository: &str) -> String {
    repository.split('/').map(kit::part).collect::<Vec<_>>().join("/")
}

fn page_of(task: &Value) -> Option<String> {
    let repository = text(task, "repository");
    (!repository.is_empty()).then(|| format!("https://github.com/{}/tasks/{}", path(repository), kit::part(text(task, "id"))))
}

fn task_title(task: &Value) -> String {
    match [text(&task["pull"], "title"), text(task, "name")].into_iter().find(|name| !name.is_empty()) {
        Some(name) => kit::short(name),
        None => format!("Task {}", text(task, "id")),
    }
}

/// A task counts as open until its pull request is closed or merged.
fn is_open(task: &Value) -> bool {
    !task["pull"]["state"].is_string() || task["pull"]["state"] == "OPEN"
}

fn state_icon(state: &str) -> Value {
    match state {
        "queued" => kit::icon("clock", "secondarytext"),
        "in_progress" => kit::icon("arrow-clockwise", "blue"),
        "failed" | "timed_out" => kit::icon("x-mark-circle", "red"),
        "cancelled" => kit::icon("minus-circle", "secondarytext"),
        "completed" => kit::icon("check-circle", "green"),
        "waiting_for_user" => kit::icon("speech-bubble", "orange"),
        _ => kit::icon("circle", "secondarytext"),
    }
}

fn entry_icon(entry: &Value) -> Value {
    match text(entry, "kind") {
        "agent" => kit::icon("person", "orange"),
        "tools" => kit::icon("list", "blue"),
        "call" => kit::icon("terminal", "blue"),
        "user" => kit::icon("person", "green"),
        "assistant" => kit::icon("speech-bubble", "purple"),
        "error" => kit::icon("exclamation-mark", "red"),
        _ => kit::icon("info", "secondarytext"),
    }
}

/// How much of a quota is used: text and colour.
fn used(quota: &Value) -> (String, &'static str) {
    if quota["unlimited"] == true {
        return ("Unlimited".into(), "green");
    }
    // More than 100% is possible: some plans allow going over the limit.
    let used = quota["percent_remaining"].as_f64().map_or(0.0, |left| (100.0 - left).max(0.0));
    (format!("{used:.1}%"), if used >= 90.0 { "red" } else if used >= 70.0 { "orange" } else { "blue" })
}

// ---------------------------------------------------------------- Screens

struct Copilot {
    client: Result<Client, Fault>,
    command: String,
}

fn task_actions(task: &Value, view: &mut View, logs: bool) -> Vec<String> {
    let mut actions = vec![];
    if logs {
        actions.push(view.action("View Logs", "logs", json!({"id": task["id"]})));
    }
    if let Some(url) = page_of(task) {
        actions.push(view.action("Open in Browser", "open", url));
    }
    if let Some(url) = task["pull"]["url"].as_str() {
        actions.push(view.action("Open Pull Request", "open", url));
        kit::key(view, "o");
    }
    actions
}

/// `entries` as rows. `place` says where they are, so that one can be opened.
fn log_rows(entries: &[Value], place: &str, view: &mut View, more: &[String]) -> Vec<Value> {
    let mut rows = vec![];
    for (index, entry) in entries.iter().enumerate() {
        let place = format!("{place}/{index}");
        let inside = array(&entry["entries"]).len();
        let subtitle = match text(entry, "kind") {
            "agent" if entry["pending"] == true => format!("{} · Running", kit::count(inside, "entry")),
            "agent" => kit::count(inside, "entry"),
            _ => String::new(),
        };
        let mut actions = vec![view.action("View Details", "look", json!({"at": place}))];
        actions.extend(more.iter().cloned());
        rows.push(Row { id: &format!("log{}", place.replace('/', "-")), title: &log::title(entry), subtitle: &subtitle, icon: entry_icon(entry), actions, ..Row::default() }.build());
    }
    rows
}

impl Copilot {
    fn client(&self) -> Result<&Client, Fault> {
        self.client.as_ref().map_err(Clone::clone)
    }

    fn draw_tasks(&self, screen: &Value, view: &mut View) -> Page {
        let new = view.action("Create Task", "push", json!({"kind": "repositories", "server": true, "next": "create"}));
        kit::key(view, "n");
        let refresh = kit::refresh(view);
        let mut sections = vec![];
        for (title, open) in [("Open", true), ("Closed", false)] {
            let mut rows = vec![];
            for task in array(&screen["rows"]).iter().filter(|task| is_open(task) == open) {
                let mut actions = task_actions(task, view, true);
                actions.extend([new.clone(), refresh.clone()]);
                rows.push(
                    Row {
                        id: text(task, "id"),
                        title: &task_title(task),
                        subtitle: text(task, "repository"),
                        icon: state_icon(text(task, "state")),
                        accessories: vec![kit::note(kit::title_case(text(task, "state"))), kit::note(time::ago(text(task, "created")))],
                        actions,
                        ..Row::default()
                    }
                    .build(),
                );
            }
            if !rows.is_empty() {
                sections.push(ui::section(title, rows));
            }
        }
        let sections = kit::rows_or(sections, "No Tasks Found", "Press Enter to create your first task", &[new, refresh]);
        Page::new("Copilot Tasks", kit::list(sections, json!({"searchBarPlaceholder": "Search tasks"})))
    }

    fn draw_logs(&self, screen: &Value, view: &mut View) -> Page {
        let mut more = task_actions(&screen["task"], view, false);
        more.push(kit::refresh(view));
        let mut sections = vec![];
        for (index, session) in array(&screen["sessions"]).iter().enumerate() {
            let rows = log_rows(array(&session["entries"]), &format!("/sessions/{index}/entries"), view, &more);
            let name = [text(session, "name")].into_iter().find(|n| !n.is_empty()).map_or_else(|| format!("Session {}", index + 1), str::to_owned);
            let title = format!("{name} · {}", kit::title_case(text(session, "state")));
            sections.push(ui::section(&title, kit::rows_or(rows, "", "", &[]).into_iter().filter(|row| row["type"] != "List.EmptyView").collect()));
        }
        sections.retain(|section| !array(&section["children"]).is_empty());
        let sections = kit::rows_or(sections, "No Logs Found", "No events found for this task", &more);
        Page::new(task_title(&screen["task"]), kit::list(sections, json!({"searchBarPlaceholder": "Search logs"})))
    }

    fn draw_repositories(&self, screen: &Value, view: &mut View) -> Page {
        let assign = screen["next"] == "assign";
        let mut sections: Vec<(&str, Vec<Value>)> = vec![("Used Before", vec![]), ("Repositories", vec![])];
        for name in array(&screen["rows"]) {
            let name = name.as_str().unwrap_or_default();
            let next = if assign { json!({"kind": "issues", "server": true, "repository": name}) } else { json!({"kind": "create", "repository": name}) };
            let actions = vec![view.action(if assign { "Choose an Issue" } else { "Create Task Here" }, "push", next)];
            let recent = array(&screen["recent"]).iter().any(|r| r == name);
            let row = Row { id: name, title: name, icon: kit::icon("box", "primarytext"), actions, ..Row::default() }.build();
            sections[usize::from(!recent)].1.push(row);
        }
        let refresh = kit::refresh(view);
        let sections = sections.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
        let sections = kit::rows_or(sections, "No Repositories", "Type a part of a name, or owner/name for a repository of somebody else.", &[refresh]);
        Page::new(if assign { "Assign Issue: Choose a Repository" } else { "Create Task: Choose a Repository" }, kit::list(sections, kit::searched("Search your repositories, or type owner/name", screen)))
    }

    fn draw_issues(&self, screen: &Value, view: &mut View) -> Page {
        let mut rows = vec![];
        for issue in array(&screen["rows"]) {
            let actions = vec![
                view.action("Assign to Copilot", "push", json!({"kind": "assign", "repository": screen["repository"], "issue": issue})),
                view.action("Open in Browser", "open", issue["url"].clone()),
            ];
            rows.push(Row { id: text(issue, "id"), title: text(issue, "title"), subtitle: &format!("#{}", issue["number"]), icon: kit::icon("dot", "green"), actions, ..Row::default() }.build());
        }
        let refresh = kit::refresh(view);
        let rows = kit::rows_or(rows, "No Open Issues", "No open issue in this repository matches.", &[refresh]);
        Page::new(format!("Open Issues in {}", text(screen, "repository")), kit::list(rows, kit::searched("Search open issues", screen)))
    }

    /// The fields a new task and an assigned issue have in common.
    fn common_fields(&self, screen: &Value) -> Vec<Value> {
        let options = |first: Option<&str>, rows: &Value| {
            let mut all: Vec<Value> = first.map(|name| json!(["", name])).into_iter().collect();
            all.extend(array(rows).iter().cloned());
            json!({"options": all})
        };
        let mut fields = vec![kit::field("Dropdown", "branch", "Branch", screen, screen["branch"].clone(), options(None, &screen["branches"]))];
        if screen["moreBranches"] == true {
            fields.push(kit::field("TextField", "otherBranch", "Other Branch", screen, json!(""), json!({"placeholder": "Name of a branch that is not in the list"})));
        }
        if !array(&screen["agents"]).is_empty() {
            fields.push(kit::field("Dropdown", "customAgent", "Custom Agent", screen, json!(""), options(Some("Default"), &screen["agents"])));
        }
        fields.push(kit::field("Dropdown", "model", "Model", screen, json!(""), options(Some("Auto"), &screen["models"])));
        fields
    }

    async fn load_form(&self, screen: &mut Value) -> Result<(), Fault> {
        let client = self.client()?;
        let repository = text(screen, "repository").to_owned();
        let (owner, name) = repository.split_once('/').ok_or_else(Fault::unknown)?;
        let actors = if screen["kind"] == "assign" { "suggestedActors(first: 100, capabilities: [CAN_BE_ASSIGNED]) { nodes { __typename login ... on Bot { id } } }" } else { "" };
        let query = format!("query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ id defaultBranchRef {{ name }} refs(refPrefix: \"refs/heads/\", first: 100) {{ nodes {{ name }} pageInfo {{ hasNextPage }} }} {actors} }} }}");
        let (found, (agents, models)) = tokio::join!(github::ask(&client.api, GRAPHQL, &query, json!({"owner": owner, "name": name})), client.choices(&repository));
        let found = found?["repository"].clone();
        if !found["id"].is_string() {
            return Err("That repository was not found, or your token may not read it".into());
        }
        let default = text(&found["defaultBranchRef"], "name").to_owned();
        let mut branches: Vec<&str> = array(&found["refs"]["nodes"]).iter().map(|r| text(r, "name")).filter(|n| !n.is_empty() && *n != default).collect();
        if !default.is_empty() {
            branches.insert(0, &default);
        }
        if branches.is_empty() {
            return Err("This repository has no branches yet. Add a first commit and try again.".into());
        }
        if screen["kind"] == "assign" {
            let bot = array(&found["suggestedActors"]["nodes"]).iter().find(|a| a["__typename"] == "Bot" && a["login"] == "copilot-swe-agent" && a["id"].is_string());
            let Some(bot) = bot else {
                return Err(Fault { link: Some(("Open Copilot Settings".into(), FEATURES.into())), ..Fault::titled("Copilot Is Not Available Here", "The Copilot coding agent cannot be assigned to issues of this repository. Check that it is turned on for you and for the repository.") });
            };
            screen["bot"] = bot["id"].clone();
        }
        screen["branch"] = json!(branches[0]);
        screen["branches"] = branches.iter().map(|name| json!([name, name])).collect();
        screen["moreBranches"] = found["refs"]["pageInfo"]["hasNextPage"].clone();
        screen["repositoryId"] = found["id"].clone();
        screen["agents"] = json!(agents);
        screen["models"] = json!(models);
        Ok(())
    }

    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let prompt = kit::entry(payload, "prompt");
        if prompt.is_empty() {
            return Err(kit::invalid(screen, payload, &[("prompt", "Say what Copilot should do".into())]));
        }
        let mut body = json!({"prompt": prompt, "create_pull_request": false, "base_ref": branch(payload, screen)});
        for (field, value) in [("model", kit::entry(payload, "model")), ("custom_agent", kit::entry(payload, "customAgent"))] {
            if !value.is_empty() {
                body[field] = json!(value);
            }
        }
        let repository = text(screen, "repository").to_owned();
        let made = self.client()?.api.send(Method::POST, &format!("{API}/agents/repos/{}/tasks", path(&repository)), Some(body)).await.map_err(refused)?;
        remember(ctx, &repository).await;
        let id = kit::id(&made["id"]);
        let url = page_of(&json!({"id": id, "repository": repository})).filter(|_| !id.is_empty());
        let links: Vec<Value> = url.map(|url| json!(["Open in Browser", url])).into_iter().collect();
        let message = format!("Copilot works on it in {repository}. \"View Tasks\" shows how it goes.");
        Ok(After::Finished(json!({"title": "Task Created", "message": message, "links": links})))
    }

    async fn assign(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let given = |id: &str| Some(kit::entry(payload, id)).filter(|value| !value.is_empty());
        let input = json!({
            "assignableId": screen["issue"]["id"],
            "assigneeIds": [screen["bot"]],
            "agentAssignment": {
                "targetRepositoryId": screen["repositoryId"],
                "baseRef": branch(payload, screen),
                "customAgent": given("customAgent"),
                "model": given("model"),
                "customInstructions": given("instructions"),
            },
        });
        let service = self.client()?.api.clone().header("GraphQL-Features", "issues_copilot_assignment_api_support,coding_agent_model_selection");
        github::change(&service, GRAPHQL, "addAssigneesToAssignable", "assignable { ... on Issue { id } }", input).await?;
        let repository = text(screen, "repository").to_owned();
        remember(ctx, &repository).await;
        let message = format!("Copilot works on issue #{} in {repository}.", screen["issue"]["number"]);
        Ok(After::Finished(json!({"title": "Issue Assigned to Copilot", "message": message, "links": [["Open Issue", screen["issue"]["url"]]]})))
    }
}

/// The branch to start from: a typed name goes before the chosen one.
fn branch<'a>(payload: &'a Value, screen: &'a Value) -> &'a str {
    [kit::entry(payload, "otherBranch"), kit::entry(payload, "branch")].into_iter().find(|name| !name.is_empty()).unwrap_or(text(screen, "branch"))
}

/// Puts the repository first next time. It only saves typing, so a failure is not worth a message.
async fn remember(ctx: &ExtensionContext, repository: &str) {
    let name = json!(repository);
    let _ = kit::change(ctx, RECENT, move |rows| {
        rows.retain(|row| *row != name);
        rows.insert(0, name);
        rows.truncate(15);
        Ok(())
    })
    .await;
}

impl App for Copilot {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "create-task" => json!({"kind": "repositories", "server": true, "next": "create"}),
            "assign-issue" => json!({"kind": "repositories", "server": true, "next": "assign"}),
            "copilot-usage" => json!({"kind": "usage"}),
            _ => json!({"kind": "tasks"}),
        }
    }

    /// The log of a task that is still running grows by itself.
    fn live(&self, screen: &Value) -> bool {
        screen["kind"] == "logs" && array(&screen["sessions"]).iter().any(|session| busy(text(session, "state")))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let client = self.client()?;
        let query = text(screen, "query").to_owned();
        match text(screen, "kind") {
            "tasks" => screen["rows"] = json!(client.tasks().await?),
            "logs" => screen["sessions"] = json!(client.sessions(text(&screen["task"], "id"), &screen["sessions"]).await?),
            "repositories" if query.is_empty() => {
                let recent = kit::saved(ctx, RECENT).await?;
                let ask = "query { viewer { repositoriesContributedTo(first: 100, contributionTypes: [COMMIT, PULL_REQUEST], includeUserRepositories: true, orderBy: { field: PUSHED_AT, direction: DESC }) { nodes { nameWithOwner } } } }";
                let found = github::ask(&client.api, GRAPHQL, ask, json!({})).await?;
                screen["rows"] = names(&recent, &found["viewer"]["repositoriesContributedTo"]["nodes"]);
                screen["recent"] = json!(recent);
            }
            "repositories" => {
                let filter = match query.split_once('/') {
                    Some((owner, name)) => format!("user:{} {name}", owner.trim()),
                    None => {
                        if screen["mine"].is_null() {
                            let found = github::ask(&client.api, GRAPHQL, "query { viewer { organizations(first: 50) { nodes { login } } } }", json!({})).await;
                            screen["mine"] = found.map(|f| f["viewer"]["organizations"]["nodes"].clone()).unwrap_or_default();
                        }
                        let own: String = array(&screen["mine"]).iter().map(|org| format!(" org:{}", text(org, "login"))).collect();
                        format!("{query} in:name user:@me{own}")
                    }
                };
                let ask = "query($query: String!) { search(query: $query, type: REPOSITORY, first: 50) { nodes { ... on Repository { nameWithOwner } } } }";
                let found = github::ask(&client.api, GRAPHQL, ask, json!({"query": format!("{filter} fork:true sort:updated-desc")})).await?;
                screen["rows"] = names(&[], &found["search"]["nodes"]);
            }
            "issues" => {
                let repository = text(screen, "repository");
                let ask = "query($query: String!) { search(query: $query, type: ISSUE, first: 100) { nodes { ... on Issue { id number title url } } } }";
                let found = github::ask(&client.api, GRAPHQL, ask, json!({"query": format!("repo:{repository} is:issue is:open sort:updated-desc {query}").trim()})).await?;
                screen["rows"] = array(&found["search"]["nodes"]).iter().filter(|issue| issue["id"].is_string()).cloned().collect();
            }
            "create" | "assign" => self.load_form(screen).await?,
            "usage" => {
                let found = client.api.get(&format!("{API}/copilot_internal/user")).await.map_err(|fault| match fault.status {
                    403 | 404 => Fault::setup("GitHub Refused", "GitHub does not show the Copilot usage to this token. Check that the account has Copilot, or try a classic token.", Some(TOKENS)),
                    _ => fault,
                })?;
                if !found["quota_snapshots"].is_object() {
                    return Err("GitHub did not send usage data for this account".into());
                }
                screen["usage"] = found;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "logs" => self.draw_logs(screen, view),
            "group" => {
                let rows = log_rows(array(&screen["entry"]["entries"]), "/entry/entries", view, &[]);
                Page::new(log::title(&screen["entry"]), kit::list(rows, json!({"searchBarPlaceholder": "Search entries"})))
            }
            "entry" => {
                let entry = &screen["entry"];
                let copy = kit::copy(view, "Copy Content", &log::plain(entry), "Content copied");
                Page::new(log::title(entry), kit::detail(&log::detail(entry), &[], vec![copy]))
            }
            "repositories" => self.draw_repositories(screen, view),
            "issues" => self.draw_issues(screen, view),
            "create" => {
                let hint = "Give Copilot a background task to work on.\nIf you want Copilot to open a pull request, just ask.";
                let mut fields = vec![kit::describe("Repository", text(screen, "repository")), kit::field("TextArea", "prompt", "Prompt", screen, json!(""), json!({"placeholder": hint}))];
                fields.extend(self.common_fields(screen));
                let submit = view.submit("Create Task", "create", Value::Null);
                Page::new("Create Task", kit::form(fields, vec![submit]))
            }
            "assign" => {
                let issue = &screen["issue"];
                let mut fields = vec![kit::describe("Issue", &format!("{}#{} {}", text(screen, "repository"), issue["number"], kit::short(text(issue, "title"))))];
                fields.extend(self.common_fields(screen));
                fields.push(kit::field("TextArea", "instructions", "Additional Instructions", screen, json!(""), json!({"placeholder": "Add any context, constraints, or specific requirements for Copilot"})));
                let submit = view.submit("Assign to Copilot", "assign", Value::Null);
                Page::new("Assign Issue to Copilot", kit::form(fields, vec![submit]))
            }
            "usage" => {
                let actions = vec![view.action("Manage Paid AI Credits", "open", "https://github.com/settings/billing/budgets"), kit::refresh(view)];
                let usage = &screen["usage"];
                let mut rows = vec![];
                for (key, title, icon) in [("completions", "Code completions", "code"), ("chat", "Chat messages", "speech-bubble"), ("premium_interactions", "AI credits", "star")] {
                    let (value, color) = used(&usage["quota_snapshots"][key]);
                    rows.push(Row { id: key, title, icon: kit::icon(icon, "primarytext"), accessories: vec![kit::tag(value, color)], actions: actions.clone(), ..Row::default() }.build());
                }
                let mut info = vec![];
                if usage["quota_snapshots"]["premium_interactions"]["overage_permitted"] == true {
                    info.push(("paid", "Additional paid AI credits enabled.".to_owned()));
                }
                let reset = kit::stamp(text(usage, "quota_reset_date_utc"));
                if !reset.is_empty() {
                    info.push(("reset", format!("Allowance resets {reset}.")));
                }
                rows.extend(info.iter().map(|(id, title)| Row { id, title, icon: kit::icon("info", "secondarytext"), actions: actions.clone(), ..Row::default() }.build()));
                Page::new("Copilot Usage", kit::list(rows, json!({"searchBarPlaceholder": "Search"})))
            }
            _ => self.draw_tasks(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "logs" => {
                let task = kit::found(array(&screen["rows"]), text(&data, "id")).ok_or_else(Fault::unknown)?;
                Ok(After::Push(json!({"kind": "logs", "task": task})))
            }
            "look" => {
                let entry = screen.pointer(text(&data, "at")).filter(|entry| entry.is_object()).ok_or_else(Fault::unknown)?;
                let kind = if matches!(text(entry, "kind"), "agent" | "tools") { "group" } else { "entry" };
                Ok(After::Push(json!({"kind": kind, "entry": entry})))
            }
            "create" => self.create(ctx, payload, screen).await,
            "assign" => self.assign(ctx, payload, screen).await,
            _ => Err(Fault::unknown()),
        }
    }
}

/// Names of repositories: the remembered ones first, none twice.
fn names(recent: &[Value], nodes: &Value) -> Value {
    let mut all: Vec<Value> = recent.iter().filter(|name| name.is_string()).cloned().collect();
    for node in array(nodes) {
        let name = &node["nameWithOwner"];
        if name.is_string() && !all.contains(name) {
            all.push(name.clone());
        }
    }
    json!(all)
}

// ---------------------------------------------------------------- Menu bar

pub struct MenuTasks;

impl tray::Source for MenuTasks {
    const KEY: &'static str = "github-copilot-tasks";
    const NAME: &'static str = "Copilot tasks";
    const EVERY: Duration = Duration::from_secs(1800);

    async fn build(ctx: &ExtensionContext, _preferences: &Value) -> Result<Option<Menu>, String> {
        let tasks = Client::new(&tray::token(ctx).await?).tasks().await.map_err(Fault::line)?;
        let open: Vec<&Value> = tasks.iter().filter(|task| is_open(task)).collect();
        if open.is_empty() {
            return Ok(None);
        }
        let mut menu = Menu::named("GitHub Copilot Tasks");
        for task in open.into_iter().take(30) {
            let name = task_title(task);
            let mut title: String = name.chars().take(35).collect();
            if title.len() < name.len() {
                title.push('…');
            }
            title.push_str(&format!(" · {}", kit::title_case(text(task, "state"))));
            match page_of(task) {
                Some(url) => menu.action(&format!("{title} ({})", text(task, "repository")), json!({"url": url})),
                None => menu.label(&title),
            }
        }
        menu.command("View All Tasks", "view-tasks");
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        let url = web::safe_link(text(data, "url")).ok_or("That task has no page")?;
        ui::open_url(ctx, &url).await.map(drop)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let client = Client::signed_in(payload);
    if command == "github-copilot-tasks" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        client.map_err(Fault::line)?;
        return tray::enable::<MenuTasks>(ctx, &json!({}), &kit::pref(payload, "accessToken")).await;
    }
    kit::serve(&Copilot { client, command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotas_are_described() {
        assert_eq!(used(&json!({"unlimited": true})), ("Unlimited".into(), "green"));
        assert_eq!(used(&json!({"percent_remaining": 87.66})), ("12.3%".into(), "blue"));
        assert_eq!(used(&json!({"percent_remaining": 25})), ("75.0%".into(), "orange"));
        assert_eq!(used(&json!({"percent_remaining": -20})), ("120.0%".into(), "red"));
        assert_eq!(used(&Value::Null), ("0.0%".into(), "blue"));
    }

    #[test]
    fn tasks_have_titles_and_pages() {
        let task = json!({"id": "t/1", "name": null, "repository": "a/б", "pull": {"title": "Почини 😀", "state": "MERGED"}});
        assert_eq!((task_title(&task).as_str(), is_open(&task)), ("Почини 😀", false));
        assert_eq!(page_of(&task).as_deref(), Some("https://github.com/a/%D0%B1/tasks/t%2F1"));
        let bare = json!({"id": "9", "name": null, "repository": null, "pull": null});
        assert_eq!((task_title(&bare).as_str(), is_open(&bare), page_of(&bare)), ("Task 9", true, None));
    }

    #[test]
    fn remembered_repositories_come_first() {
        let nodes = json!([{"nameWithOwner": "a/b"}, null, {"nameWithOwner": "c/d"}]);
        assert_eq!(names(&[json!("c/d"), json!(5)], &nodes), json!(["c/d", "a/b"]));
    }

    #[test]
    fn a_typed_branch_wins() {
        let screen = json!({"branch": "main"});
        assert_eq!(branch(&json!({"formValues": {"branch": "dev", "otherBranch": " wip "}}), &screen), "wip");
        assert_eq!(branch(&json!({"formValues": {"branch": "dev"}}), &screen), "dev");
        assert_eq!(branch(&Value::Null, &screen), "main");
    }
}
