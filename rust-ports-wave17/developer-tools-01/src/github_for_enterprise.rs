//! Issues, pull requests, repositories and notifications of a GitHub Enterprise server.
use crate::{github, kit::{self, array, text, After, App, Fault, Page, Row, Service, View}, time, tray::{self, Menu}};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const ISSUE: &str = "__typename id title number url createdAt state author { login } repository { nameWithOwner }";
const PULL: &str = "__typename id title number url createdAt state isDraft author { login } \
    repository { nameWithOwner mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed }";
const REPOSITORY: &str = "id name nameWithOwner url description updatedAt visibility isFork isArchived primaryLanguage { name color }";
/// The service sends at most this many notifications at once.
const NOTES: usize = 50;

// ---------------------------------------------------------------- Server

/// Where the server is and how to sign in.
#[derive(Clone)]
struct Server {
    graphql: String,
    rest: String,
    web: String,
    username: String,
    service: Service,
}

/// The GraphQL, REST and web addresses for what is typed in the settings.
fn addresses(graphql: &str, rest: &str) -> Option<(String, String, String)> {
    let typed = kit::base_url(graphql)?;
    let url = url::Url::parse(&typed).ok()?;
    let origin = url.origin().ascii_serialization();
    // Enterprise Cloud has its API on a host of its own; a server has it below `/api`.
    let cloud = origin.contains("://api.");
    let graphql = match (url.path().trim_matches('/'), cloud) {
        ("", true) => format!("{origin}/graphql"),
        ("" | "api/v3" | "api", false) => format!("{origin}/api/graphql"),
        _ => typed,
    };
    let rest = match kit::base_url(rest) {
        Some(rest) => rest,
        None if !rest.trim().is_empty() => return None,
        None if cloud => origin.clone(),
        None => graphql.strip_suffix("/graphql").map_or_else(|| format!("{origin}/api/v3"), |base| format!("{base}/v3")),
    };
    let web = if cloud { origin.replacen("://api.", "://", 1) } else { origin };
    Some((graphql, rest, web))
}

impl Server {
    fn from(settings: &Value, token: &str) -> Result<Self, Fault> {
        let (typed, rest) = (text(settings, "graphqlEndpoint"), text(settings, "restApiEndpoint"));
        if typed.trim().is_empty() {
            return Err(Fault::setup("Add Your Server", "Add the GraphQL address of your GitHub Enterprise server in the extension settings, for example https://github.mycompany.com/api/graphql", None));
        }
        let Some((graphql, rest, web)) = addresses(typed, rest) else {
            return Err(Fault::setup("Check the Server Address", "The API addresses in the extension settings are not web addresses. They look like https://github.mycompany.com/api/graphql", None));
        };
        let mut service = Service::new("Authorization", format!("Bearer {token}"), token)
            .header("Accept", "application/vnd.github+json")
            .any_certificate(settings["unsafeHttps"] == true);
        if graphql.starts_with("http://") || rest.starts_with("http://") {
            service = service.allow_http();
        }
        Ok(Self { graphql, rest, web, username: text(settings, "username").trim().to_owned(), service })
    }

    fn signed_in(payload: &Value) -> Result<Self, Fault> {
        let token = kit::secret(payload, "token", "Add Your Access Token", "Add a personal access token of your GitHub Enterprise account in the extension settings.", None)?;
        let server = Self::from(&payload["preferences"], &token)?;
        if server.username.is_empty() {
            return Err(Fault::setup("Add Your Username", "Add your GitHub Enterprise username in the extension settings.", None));
        }
        Ok(server)
    }

    async fn ask(&self, query: &str, variables: Value) -> Result<Value, Fault> {
        github::ask(&self.service, &self.graphql, query, variables).await
    }

    async fn change(&self, name: &str, wanted: &str, input: Value) -> Result<Value, Fault> {
        github::change(&self.service, &self.graphql, name, wanted, input).await
    }

    async fn rest(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        self.service.send(method, &format!("{}{path}", self.rest), body).await
    }

    async fn notifications(&self, all: bool, page: usize) -> Result<Vec<Value>, Fault> {
        let answer = self.service.get(&format!("{}/notifications?all={all}&per_page={NOTES}&page={page}", self.rest)).await?;
        kit::listed(&answer, "")
    }

    async fn mark_read(&self, thread: &str) -> Result<(), Fault> {
        self.rest(Method::PATCH, &format!("/notifications/threads/{}", kit::part(thread)), None).await.map(drop)
    }

    async fn mark_all_read(&self) -> Result<(), Fault> {
        self.rest(Method::PUT, "/notifications", Some(json!({"read": true}))).await.map(drop)
    }

    /// Whether the issues and pull requests behind notifications are open, asked for all at once.
    async fn states(&self, rows: &mut [Value]) {
        let mut query = String::new();
        for (index, row) in rows.iter().enumerate() {
            let (owner, name) = text(&row["repository"], "full_name").split_once('/').unwrap_or_default();
            if let Some(number) = number(row) {
                query.push_str(&format!("n{index}: repository(owner: {}, name: {}) {{ issueOrPullRequest(number: {number}) {{ ... on Issue {{ state }} ... on PullRequest {{ state isDraft }} }} }}\n", json!(owner), json!(name)));
            }
        }
        if query.is_empty() {
            return;
        }
        // Only the colour of an icon depends on this, so a failure is not worth a message.
        let Ok(found) = self.ask(&format!("query {{ {query} }}"), json!({})).await else { return };
        for (index, row) in rows.iter_mut().enumerate() {
            let state = &found[format!("n{index}")]["issueOrPullRequest"];
            if row.is_object() && state.is_object() {
                row["state"] = if state["isDraft"] == true && state["state"] == "OPEN" { json!("DRAFT") } else { state["state"].clone() };
            }
        }
    }
}

// ---------------------------------------------------------------- Notifications

/// The number of the issue or pull request a notification is about.
fn number(note: &Value) -> Option<u64> {
    let subject = &note["subject"];
    matches!(text(subject, "type"), "Issue" | "PullRequest").then(|| text(subject, "url").rsplit('/').next()?.parse().ok())?
}

fn kind_title(note: &Value) -> String {
    match text(&note["subject"], "type") {
        "PullRequest" => "Pull Request".into(),
        "CheckSuite" => "Check Suite".into(),
        "RepositoryInvitation" => "Repository Invitation".into(),
        "RepositoryVulnerabilityAlert" => "Vulnerability Alert".into(),
        other => kit::short(other),
    }
}

fn reason(note: &Value) -> &'static str {
    match text(note, "reason") {
        "assign" => "Assigned",
        "author" => "Author",
        "comment" => "Commented",
        "ci_activity" => "CI Activity",
        "invitation" => "Invited",
        "manual" => "Subscribed",
        "mention" => "Mentioned",
        "review_requested" => "Review Requested",
        "security_alert" => "Security Alert",
        "state_change" => "Changed",
        "subscribed" => "Watching",
        "team_mention" => "Team Mentioned",
        _ => "",
    }
}

fn about(note: &Value) -> String {
    let number = number(note).map(|n| format!("#{n}")).unwrap_or_default();
    [number.as_str(), text(&note["repository"], "full_name"), reason(note)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// The web page of a notification. Notifications carry only API addresses.
fn page_of(note: &Value) -> String {
    let (repository, subject) = (&note["repository"], &note["subject"]);
    let home = text(repository, "html_url");
    let tail = text(subject, "url").split_once(&format!("/repos/{}/", text(repository, "full_name"))).map(|(_, tail)| tail).unwrap_or_default();
    let comment = text(subject, "latest_comment_url").split_once("/comments/").map(|(_, id)| id).filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    let comment = comment.map(|id| format!("#issuecomment-{id}")).unwrap_or_default();
    match (text(subject, "type"), tail.split_once('/')) {
        (_, Some(("pulls", number))) => format!("{home}/pull/{number}{comment}"),
        (_, Some(("issues", number))) => format!("{home}/issues/{number}{comment}"),
        (_, Some(("commits", commit))) => format!("{home}/commit/{commit}"),
        ("Release", _) => format!("{home}/releases"),
        ("CheckSuite", _) => format!("{home}/actions"),
        ("Discussion", _) => format!("{home}/discussions"),
        ("RepositoryInvitation", _) => format!("{home}/invitations"),
        _ => home.to_owned(),
    }
}

fn note_icon(note: &Value) -> Value {
    let subject = &note["subject"];
    let title = text(subject, "title").to_lowercase();
    let (name, color) = match (text(subject, "type"), text(note, "state")) {
        ("PullRequest" | "Issue", "OPEN") => ("dot", "green"),
        ("PullRequest", "CLOSED") => ("dot", "red"),
        ("PullRequest", "MERGED") | ("Issue", "CLOSED") => ("check", "purple"),
        ("Commit", _) => ("code", "primarytext"),
        ("Release", _) => ("tag", "blue"),
        ("CheckSuite", _) if title.contains("succeeded") => ("check", "green"),
        ("CheckSuite", _) if title.contains("failed") => ("dot", "red"),
        ("Discussion", _) => ("speech-bubble", "primarytext"),
        ("RepositoryInvitation", _) => ("envelope", "primarytext"),
        ("RepositoryVulnerabilityAlert", _) => ("warning", "orange"),
        _ => ("dot", "secondarytext"),
    };
    kit::icon(name, color)
}

// ---------------------------------------------------------------- Issue templates

/// A template file: name, title for the issue, text for the issue.
fn template(file: &str, raw: &str) -> Value {
    let raw = raw.replace("\r\n", "\n");
    let (head, body) = match raw.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---")) {
        Some((head, body)) => (head, body.trim_start_matches(['-', '\n'])),
        None => ("", raw.as_str()),
    };
    let field = |wanted: &str| {
        let line = head.lines().find_map(|line| line.split_once(':').filter(|(name, _)| name.trim() == wanted));
        line.map(|(_, value)| value.trim().trim_matches(['"', '\'']).to_owned()).unwrap_or_default()
    };
    let name = field("name");
    json!({"name": if name.is_empty() { file.trim_end_matches(".md") } else { &name }, "title": field("title"), "body": body})
}

// ---------------------------------------------------------------- Screens

struct Enterprise {
    server: Result<Server, Fault>,
    command: String,
}

fn options(rows: &Value, name: &str) -> Vec<(String, String)> {
    kit::pairs(&rows["nodes"], name)
}

fn item_actions(view: &mut View, item: &Value, detail: bool) -> Vec<String> {
    let pull = item["__typename"] == "PullRequest";
    let (name, id, number, state) = (if pull { "Pull Request" } else { "Issue" }, text(item, "id"), kit::id(&item["number"]), text(item, "state"));
    let about = json!({"id": id, "number": number, "pull": pull, "title": item["title"]});
    let with = |more: Value| {
        let mut data = about.clone();
        for (key, value) in more.as_object().into_iter().flatten() {
            data[key] = value.clone();
        }
        data
    };
    let mut ids = vec![];
    if !detail {
        ids.push(view.action("Show Details", "push", json!({"kind": "item", "id": id, "pull": pull})));
    }
    ids.push(view.action("Open in Browser", "open", item["url"].clone()));
    if state == "OPEN" && pull {
        ids.push(view.action("Add Review", "push", with(json!({"kind": "review"}))));
        for (allowed, title, method) in [("mergeCommitAllowed", "Create Merge Commit", "MERGE"), ("squashMergeAllowed", "Squash and Merge", "SQUASH"), ("rebaseMergeAllowed", "Rebase and Merge", "REBASE")] {
            if item["repository"][allowed] == true {
                ids.push(view.action(title, "merge", with(json!({"method": method, "button": title}))));
            }
        }
    }
    ids.push(kit::copy(view, &format!("Copy {name} Number"), &number, "Number copied"));
    ids.push(kit::copy(view, &format!("Copy {name} URL"), text(item, "url"), "URL copied"));
    match state {
        "OPEN" => ids.push(kit::danger(view, &format!("Close {name}"), "close", with(json!({"close": true})))),
        "CLOSED" => ids.push(view.action(&format!("Reopen {name}"), "close", with(json!({"close": false})))),
        _ => {}
    }
    ids.push(kit::refresh(view));
    ids
}

fn item_row(view: &mut View, item: &Value) -> Value {
    let pull = item["__typename"] == "PullRequest";
    let repository = text(&item["repository"], "nameWithOwner");
    let icon = match text(item, "state") {
        "OPEN" => kit::icon("dot", "green"),
        "MERGED" => kit::icon("check", "purple"),
        _ if pull => kit::icon("dot", "red"),
        _ => kit::icon("check", "red"),
    };
    Row {
        id: text(item, "id"),
        title: text(item, "title"),
        subtitle: &format!("#{} in {repository}", item["number"]),
        icon,
        accessories: vec![
            if item["isDraft"] == true && item["state"] == "OPEN" { kit::tag("Draft", "secondarytext") } else { kit::note("") },
            kit::note(kit::short(text(&item["author"], "login"))),
            kit::note(time::ago(text(item, "createdAt"))),
        ],
        actions: item_actions(view, item, false),
        ..Row::default()
    }
    .build()
}

fn words(item: &Value) -> String {
    format!("{} #{} {}", text(item, "title"), item["number"], text(&item["repository"], "nameWithOwner"))
}

impl Enterprise {
    fn server(&self) -> Result<&Server, Fault> {
        self.server.as_ref().map_err(Clone::clone)
    }

    fn draw_items(&self, screen: &Value, view: &mut View) -> Page {
        let (title, thing) = match text(screen, "list") {
            "pulls-open" => ("Open Pull Requests", "pull request"),
            "pulls" => ("My Pull Requests", "pull request"),
            "issues-open" => ("Open Issues", "issue"),
            _ => ("Search Issues", "issue"),
        };
        let refresh = kit::refresh(view);
        let none = |typed: bool| if typed { format!("No {thing} matches what you typed.") } else { format!("There is no {thing} to show.") };
        let typed = !text(screen, "query").is_empty();
        let heading = format!("No {}s", kit::title_case(thing));
        if screen["server"] == true {
            let rows: Vec<Value> = array(&screen["rows"]).iter().map(|item| item_row(view, item)).collect();
            let rows = kit::rows_or(rows, &heading, &none(typed), &[refresh]);
            return Page::new(title, kit::list(rows, kit::searched("Search issues in all repositories", screen)));
        }
        let (found, more) = kit::matching(screen, words);
        let mut sections = vec![];
        if text(screen, "list") == "pulls" {
            for (name, open) in [("Open", true), ("Recently Closed", false)] {
                let rows: Vec<Value> = found.iter().filter(|item| (item["state"] == "OPEN") == open).map(|item| item_row(view, item)).collect();
                if !rows.is_empty() {
                    sections.push(ui::section(name, rows));
                }
            }
        } else {
            sections = found.iter().map(|item| item_row(view, item)).collect();
        }
        let sections = kit::rows_or(sections, &heading, &none(typed), &[refresh]);
        Page::new(title, kit::list(sections, kit::local(&format!("Search {thing}s by name or number"), more)))
    }

    fn draw_repositories(&self, screen: &Value, view: &mut View) -> Page {
        let choosing = screen["choose"] == true;
        let mut rows = vec![];
        for item in array(&screen["rows"]) {
            let (url, name) = (text(item, "url"), text(item, "nameWithOwner"));
            let actions = if choosing {
                vec![view.action("Create Issue Here", "push", json!({"kind": "create", "repository": name}))]
            } else {
                vec![
                    view.action("Open in Browser", "open", url),
                    view.action("Open Issues", "open", format!("{url}/issues")),
                    view.action("Open Pull Requests", "open", format!("{url}/pulls")),
                    view.action("Open Actions", "open", format!("{url}/actions")),
                    kit::copy(view, "Copy Repository Name", name, "Name copied"),
                    kit::copy(view, "Copy Repository URL", url, "URL copied"),
                    kit::refresh(view),
                ]
            };
            let language = &item["primaryLanguage"];
            let visibility = text(item, "visibility");
            let color = kit::hex(&language["color"]).unwrap_or("secondarytext");
            rows.push(
                Row {
                    id: text(item, "id"),
                    title: if choosing { name } else { text(item, "name") },
                    subtitle: text(item, "description"),
                    icon: if item["isFork"] == true { kit::icon("code", "primarytext") } else { kit::icon("box", "primarytext") },
                    accessories: vec![
                        kit::tag(kit::short(text(language, "name")), color),
                        kit::note(if visibility == "PUBLIC" { String::new() } else { kit::title_case(visibility) }),
                        kit::note(if item["isArchived"] == true { "Archived" } else { "" }),
                        kit::note(time::ago(text(item, "updatedAt"))),
                    ],
                    actions,
                    ..Row::default()
                }
                .build(),
            );
        }
        let refresh = kit::refresh(view);
        let rows = kit::rows_or(rows, "No Repositories", "Type a part of a name to search all repositories you can see.", &[refresh]);
        Page::new(if choosing { "Create Issue: Choose a Repository" } else { "Search Repositories" }, kit::list(rows, kit::searched("Search all repositories", screen)))
    }

    fn draw_notes(&self, screen: &Value, view: &mut View) -> Page {
        let all = array(&screen["rows"]);
        let mut names: Vec<&str> = all.iter().map(|note| text(&note["repository"], "full_name")).collect();
        names.sort_unstable();
        names.dedup();
        let chosen = Some(text(screen, "repository")).filter(|name| names.contains(name)).unwrap_or_default();
        let choices: Vec<(&str, &str)> = std::iter::once(("", "All Repositories")).chain(names.iter().map(|name| (*name, *name))).collect();
        let picker = kit::choice(view, "Repository", "repository", chosen, false, &choices);
        let mut sections = vec![];
        for (title, unread) in [("Unread", true), ("Read", false)] {
            let mut rows = vec![];
            for note in all.iter().filter(|n| (n["unread"] == true) == unread && (chosen.is_empty() || n["repository"]["full_name"] == chosen)) {
                rows.push(self.note_row(note, view));
            }
            if !rows.is_empty() {
                sections.push(ui::section(title, rows));
            }
        }
        let refresh = kit::refresh(view);
        let sections = kit::rows_or(sections, "No Notifications", "There are no recent notifications.", &[refresh]);
        let mut root = kit::list(sections, kit::paged("Filter by title", screen));
        root["children"].as_array_mut().into_iter().for_each(|rows| rows.insert(0, picker.clone()));
        Page::new("Notifications", root)
    }

    fn note_row(&self, note: &Value, view: &mut View) -> Value {
        let (id, url, title) = (text(note, "id"), page_of(note), text(&note["subject"], "title"));
        let invited = note["subject"]["type"] == "RepositoryInvitation";
        let kind = kind_title(note);
        let mut actions = vec![if invited {
            view.action("Accept Invitation", "accept", json!({"id": id, "repository": note["repository"]["full_name"], "url": note["repository"]["html_url"]}))
        } else {
            view.action("Open in Browser", "open-note", json!({"id": id, "url": url, "unread": note["unread"]}))
        }];
        if note["unread"] == true {
            actions.push(view.action("Mark as Read", "read-note", json!({"id": id})));
            actions.push(view.action("Mark All as Read", "read-all", Value::Null));
        }
        actions.push(view.action("Unsubscribe", "unsubscribe", json!({"id": id})));
        actions.push(kit::copy(view, &format!("Copy {kind} URL"), &url, "URL copied"));
        actions.push(kit::copy(view, &format!("Copy {kind} Title"), title, "Title copied"));
        actions.push(kit::refresh(view));
        Row {
            id,
            title,
            subtitle: &about(note),
            icon: note_icon(note),
            accessories: vec![kit::note(time::ago(text(note, "updated_at")))],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn draw_create(&self, screen: &Value, view: &mut View) -> Page {
        let repository = &screen["details"];
        let mut fields = vec![kit::describe("Repository", text(screen, "repository"))];
        let templates = array(&screen["templates"]);
        if !templates.is_empty() {
            let mut choices = vec![json!(["", "None"])];
            choices.extend(templates.iter().enumerate().map(|(index, t)| json!([index.to_string(), kit::short(text(t, "name"))])));
            let change = view.callback("template", Value::Null);
            fields.push(kit::field("Dropdown", "template", "Template", screen, json!(""), json!({"options": choices, "actionId": change})));
        }
        for (kind, id, title, hint) in [("TextField", "title", "Title", "Issue title"), ("TextArea", "body", "Description", "Issue description (for example **bold**)")] {
            let mut field = kit::field(kind, id, title, screen, json!(""), json!({"placeholder": hint}));
            if screen["fill"] == true {
                // A template was chosen just now: replace what is in the field.
                field["props"]["value"] = screen["values"][id].clone();
            }
            fields.push(field);
        }
        if text(repository, "viewerPermission") != "READ" {
            for (id, title, name) in [("assigneeIds", "Assignees", "login"), ("labelIds", "Labels", "name"), ("projectIds", "Projects", "name")] {
                let choices = options(&repository[id], name);
                if !choices.is_empty() {
                    fields.push(kit::tag_field(id, title, screen, &choices, &[]));
                }
            }
            let milestones = options(&repository["milestones"], "title");
            if !milestones.is_empty() {
                let mut choices = vec![json!(["", "None"])];
                choices.extend(milestones.iter().map(|(id, title)| json!([id, title])));
                fields.push(kit::field("Dropdown", "milestoneId", "Milestone", screen, json!(""), json!({"options": choices})));
            }
        }
        let submit = view.submit("Create Issue", "create", Value::Null);
        Page::new("Create Issue", kit::form(fields, vec![submit]))
    }

    async fn load_create(&self, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        let (owner, name) = text(screen, "repository").split_once('/').ok_or_else(Fault::unknown)?;
        let which = json!({"owner": owner, "name": name});
        let head = "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name)";
        let details = format!("{head} {{ id viewerPermission assigneeIds: assignableUsers(first: 100) {{ nodes {{ id login }} }} \
            labelIds: labels(first: 100) {{ nodes {{ id name }} }} milestones(first: 100, states: OPEN) {{ nodes {{ id title }} }} \
            object(expression: \"HEAD:.github/ISSUE_TEMPLATE\") {{ ... on Tree {{ entries {{ name object {{ ... on Blob {{ text }} }} }} }} }} }} }}");
        // Newer servers no longer have these projects, so a refusal only means that there are none.
        let projects = format!("{head} {{ projectIds: projects(first: 100, states: OPEN) {{ nodes {{ id name }} }} }} }}");
        let (details, projects) = tokio::join!(server.ask(&details, which.clone()), server.ask(&projects, which.clone()));
        let mut details = details?["repository"].clone();
        if !details.is_object() {
            return Err("That repository was not found".into());
        }
        details["projectIds"] = projects.map(|found| found["repository"]["projectIds"].clone()).unwrap_or_default();
        let files = array(&details["object"]["entries"]).iter().filter(|file| text(file, "name").ends_with(".md"));
        screen["templates"] = files.map(|file| template(text(file, "name"), text(&file["object"], "text"))).collect();
        screen["details"] = details;
        Ok(())
    }

    async fn create(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let title = kit::entry(payload, "title");
        if title.is_empty() {
            return Err(kit::invalid(screen, payload, &[("title", "Enter a title".into())]));
        }
        let mut input = json!({"repositoryId": screen["details"]["id"], "title": title});
        for (field, value) in [("body", kit::entry(payload, "body")), ("milestoneId", kit::entry(payload, "milestoneId"))] {
            if !value.is_empty() {
                input[field] = json!(value);
            }
        }
        for (field, name) in [("assigneeIds", "login"), ("labelIds", "name"), ("projectIds", "name")] {
            let chosen = kit::picked(payload, field, &options(&screen["details"][field], name));
            if !chosen.is_empty() {
                input[field] = json!(chosen);
            }
        }
        let made = self.server()?.change("createIssue", "issue { number url }", input).await?["issue"].clone();
        let message = format!("Issue #{} is in {}.", made["number"], text(screen, "repository"));
        Ok(After::Finished(json!({"title": "Issue Created", "message": message, "links": [["Open in Browser", made["url"]]]})))
    }

    async fn close(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let (close, pull) = (data["close"] == true, data["pull"] == true);
        let thing = if pull { "pull request" } else { "issue" };
        let (button, done) = if close { ("Close", "closed") } else { ("Reopen", "reopened") };
        let title = format!("{button} {thing} #{}?", text(data, "number"));
        if !kit::confirm(ctx, &title, &format!("\"{}\". Everyone who follows it can see this.", kit::short(text(data, "title"))), button).await? {
            return Ok(After::Stay);
        }
        let (name, field, wanted) = match (close, pull) {
            (true, true) => ("closePullRequest", "pullRequestId", "pullRequest { closed }"),
            (false, true) => ("reopenPullRequest", "pullRequestId", "pullRequest { closed }"),
            (true, false) => ("closeIssue", "issueId", "issue { closed }"),
            (false, false) => ("reopenIssue", "issueId", "issue { closed }"),
        };
        self.server()?.change(name, wanted, json!({field: data["id"]})).await?;
        Ok(After::Changed("Done".into(), format!("{} #{} {done}", if pull { "Pull request" } else { "Issue" }, text(data, "number"))))
    }

    async fn merge(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let title = format!("{}: pull request #{}?", text(data, "button"), text(data, "number"));
        if !kit::confirm(ctx, &title, &format!("\"{}\" is merged into its base branch. This cannot be undone here.", kit::short(text(data, "title"))), "Merge").await? {
            return Ok(After::Stay);
        }
        self.server()?.change("mergePullRequest", "pullRequest { merged }", json!({"pullRequestId": data["id"], "mergeMethod": data["method"]})).await?;
        Ok(After::Changed("Done".into(), format!("Pull request #{} merged", text(data, "number"))))
    }

    async fn accept(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let server = self.server()?;
        let invitations = server.service.get(&format!("{}/user/repository_invitations?per_page=100", server.rest)).await?;
        let invitation = array(&invitations).iter().find(|i| i["repository"]["full_name"] == data["repository"]);
        let Some(invitation) = invitation else { return Err("This invitation is no longer open".into()) };
        server.rest(Method::PATCH, &format!("/user/repository_invitations/{}", kit::part(&kit::id(&invitation["id"]))), None).await?;
        ui::open_url(ctx, text(data, "url")).await?;
        tray::wake();
        Ok(After::Changed("Invitation Accepted".into(), text(data, "repository").to_owned()))
    }
}

/// Marks a notification as read on the screen, or all of them.
fn seen(screen: &mut Value, id: Option<&str>) {
    for note in screen["rows"].as_array_mut().into_iter().flatten().filter(|n| n.is_object()) {
        if id.is_none_or(|id| note["id"] == id) {
            note["unread"] = json!(false);
        }
    }
    tray::wake();
}

impl App for Enterprise {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "issues-open" => json!({"kind": "items", "list": "issues-open", "local": true}),
            "issues-search" => json!({"kind": "items", "list": "issues", "server": true}),
            "prs-open" => json!({"kind": "items", "list": "pulls-open", "local": true}),
            "prs" => json!({"kind": "items", "list": "pulls", "local": true}),
            "search-repositories" => json!({"kind": "repositories", "server": true}),
            "issues-create" => json!({"kind": "repositories", "server": true, "choose": true}),
            _ => json!({"kind": "notes"}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        let query = text(screen, "query").to_owned();
        match text(screen, "kind") {
            "items" if !query.is_empty() && screen["server"] == true => {
                let ask = format!("query($query: String!) {{ search(query: $query, first: 100, type: ISSUE) {{ nodes {{ ... on Issue {{ {ISSUE} }} }} }} }}");
                let found = server.ask(&ask, json!({"query": format!("is:issue {query}")})).await?;
                screen["rows"] = array(&found["search"]["nodes"]).iter().filter(|item| item["id"].is_string()).cloned().collect();
            }
            "items" => {
                let (field, only, wanted) = match text(screen, "list") {
                    "issues-open" => ("issues", "states: OPEN, ", ISSUE),
                    "pulls-open" => ("pullRequests", "states: OPEN, ", PULL),
                    "pulls" => ("pullRequests", "", PULL),
                    _ => ("issues", "", ISSUE),
                };
                let ask = format!("query($username: String!) {{ user(login: $username) {{ {field}(first: 100, {only}orderBy: {{ field: UPDATED_AT, direction: DESC }}) {{ nodes {{ {wanted} }} }} }} }}");
                let found = server.ask(&ask, json!({"username": server.username})).await?;
                screen["rows"] = array(&found["user"][field]["nodes"]).iter().filter(|item| item["id"].is_string()).cloned().collect();
            }
            "repositories" => {
                let nodes = if query.is_empty() {
                    let ask = format!("query($username: String!) {{ user(login: $username) {{ repositories(first: 100, orderBy: {{ field: UPDATED_AT, direction: DESC }}) {{ nodes {{ {REPOSITORY} }} }} }} }}");
                    server.ask(&ask, json!({"username": server.username})).await?["user"]["repositories"]["nodes"].clone()
                } else {
                    let ask = format!("query($query: String!) {{ search(query: $query, first: 100, type: REPOSITORY) {{ nodes {{ ... on Repository {{ {REPOSITORY} }} }} }} }}");
                    server.ask(&ask, json!({"query": query})).await?["search"]["nodes"].clone()
                };
                screen["rows"] = array(&nodes).iter().filter(|item| item["id"].is_string()).cloned().collect();
            }
            "item" => {
                let (kind, wanted) = if screen["pull"] == true { ("PullRequest", PULL) } else { ("Issue", ISSUE) };
                let ask = format!("query($id: ID!) {{ node(id: $id) {{ ... on {kind} {{ {wanted} body comments {{ totalCount }} }} }} }}");
                let found = server.ask(&ask, json!({"id": screen["id"]})).await?;
                if !found["node"]["id"].is_string() {
                    return Err("It was not found. It may have been deleted or moved.".into());
                }
                screen["item"] = found["node"].clone();
            }
            "create" => self.load_create(screen).await?,
            "notes" => {
                let next = screen["appending"] == true;
                let page = if next { screen["more"].as_u64().unwrap_or(1) as usize } else { 1 };
                let mut rows = server.notifications(true, page).await?;
                screen["more"] = if rows.len() == NOTES { json!(page + 1) } else { Value::Null };
                server.states(&mut rows).await;
                let mut all = if next { array(&screen["rows"]).to_vec() } else { vec![] };
                rows.retain(|row| !all.iter().any(|known| known["id"] == row["id"]));
                all.append(&mut rows);
                screen["rows"] = json!(all);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "repositories" => self.draw_repositories(screen, view),
            "notes" => self.draw_notes(screen, view),
            "create" => self.draw_create(screen, view),
            "review" => {
                let submit = view.submit("Add Review", "review", Value::Null);
                let comment = kit::field("TextArea", "body", "Comment", screen, json!(""), json!({"placeholder": "Leave a comment"}));
                Page::new("Add Review", kit::form(vec![kit::describe("Pull Request", &kit::short(text(screen, "title"))), comment], vec![submit]))
            }
            "item" => {
                let item = &screen["item"];
                let body = kit::markup(text(item, "body"));
                let body = if body.is_empty() { "No description provided".into() } else { body };
                let markdown = format!("# {}\n\n{body}", ui::escape_markdown(&kit::short(text(item, "title"))));
                let facts = [
                    ("Number", format!("#{}", item["number"])),
                    ("Repository", text(&item["repository"], "nameWithOwner").to_owned()),
                    ("State", if item["isDraft"] == true { "Draft".into() } else { kit::title_case(text(item, "state")) }),
                    ("Author", text(&item["author"], "login").to_owned()),
                    ("Created", kit::stamp(text(item, "createdAt"))),
                    ("Comments", kit::id(&item["comments"]["totalCount"])),
                ];
                let actions = item_actions(view, item, true);
                Page::new(kit::short(text(item, "title")), kit::detail(&markdown, &facts, actions))
            }
            _ => self.draw_items(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = text(&data, "id");
        screen["fill"] = json!(verb == "template");
        match verb {
            "close" => self.close(ctx, &data).await,
            "merge" => self.merge(ctx, &data).await,
            "create" => self.create(payload, screen).await,
            "template" => {
                let chosen = text(&payload["formValues"], "value").to_owned();
                let template = chosen.parse::<usize>().ok().and_then(|index| array(&screen["templates"]).get(index).cloned()).unwrap_or_default();
                screen["values"] = json!({"template": chosen, "title": text(&template, "title"), "body": text(&template, "body")});
                screen["errors"] = Value::Null;
                Ok(After::Redraw)
            }
            "review" => {
                kit::typed(screen, payload);
                let body = kit::entry(payload, "body");
                if body.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("body", "Write a comment first".into())]));
                }
                self.server()?.change("addPullRequestReview", "pullRequestReview { id }", json!({"pullRequestId": screen["id"], "body": body, "event": "COMMENT"})).await?;
                Ok(After::Done("Review Added".into(), format!("Pull request #{}", text(screen, "number"))))
            }
            "open-note" => {
                ui::open_url(ctx, text(&data, "url")).await?;
                if data["unread"] == true {
                    self.server()?.mark_read(id).await?;
                    seen(screen, Some(id));
                }
                Ok(After::Redraw)
            }
            "read-note" => {
                self.server()?.mark_read(id).await?;
                seen(screen, Some(id));
                Ok(After::Said("Marked as Read".into(), String::new()))
            }
            "read-all" => {
                if !kit::confirm(ctx, "Mark all notifications as read?", "This covers all repositories, also when only one is shown.", "Mark All as Read").await? {
                    return Ok(After::Stay);
                }
                self.server()?.mark_all_read().await?;
                seen(screen, None);
                Ok(After::Said("All Marked as Read".into(), String::new()))
            }
            "unsubscribe" => {
                self.server()?.rest(Method::DELETE, &format!("/notifications/threads/{}/subscription", kit::part(id)), None).await?;
                Ok(After::Changed("Unsubscribed".into(), "You are notified again when you comment or are mentioned.".into()))
            }
            "accept" => self.accept(ctx, &data).await,
            _ => Err(Fault::unknown()),
        }
    }
}

// ---------------------------------------------------------------- Menu bar

pub struct Unread;

impl Unread {
    async fn server(ctx: &ExtensionContext, preferences: &Value) -> Result<Server, String> {
        let token = tray::token(ctx).await?;
        Server::from(preferences, &token).map_err(Fault::line)
    }
}

impl tray::Source for Unread {
    const KEY: &'static str = "unread-notifications";
    const NAME: &'static str = "Unread notifications";
    const EVERY: Duration = Duration::from_secs(300);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let server = Self::server(ctx, preferences).await?;
        let notes = server.notifications(false, 1).await.map_err(Fault::line)?;
        if notes.is_empty() && preferences["alwaysShow"] == false {
            return Ok(None);
        }
        let count = if notes.len() == NOTES { format!("{NOTES}+") } else { notes.len().to_string() };
        let mut menu = Menu::named(&if notes.is_empty() { "No unread notifications".into() } else { format!("{count} unread notifications") });
        if preferences["showUnreadCount"] != false && !notes.is_empty() {
            menu.title = count;
        }
        menu.action("Open GitHub Notifications", json!({"url": format!("{}/notifications", server.web)}));
        menu.separator();
        for note in notes.iter().take(30) {
            let title = format!("{} ({})", kit::short(text(&note["subject"], "title")), about(note));
            let invited = note["subject"]["type"] == "RepositoryInvitation";
            menu.action(&title, json!({"url": page_of(note), "thread": if invited { Value::Null } else { note["id"].clone() }}));
        }
        if notes.is_empty() {
            menu.label("No Unread Notifications");
        } else {
            menu.separator();
            menu.action("Mark All as Read", json!({"all": true}));
        }
        menu.command("View All Notifications", "notifications");
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> Result<(), String> {
        let server = Self::server(ctx, preferences).await?;
        if data["all"] == true {
            return server.mark_all_read().await.map_err(Fault::line);
        }
        ui::open_url(ctx, text(data, "url")).await?;
        match data["thread"].as_str() {
            Some(thread) => server.mark_read(thread).await.map_err(Fault::line),
            None => Ok(()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let server = Server::signed_in(payload);
    if command == "unread-notifications" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        server.map_err(Fault::line)?;
        let given = &payload["preferences"];
        let kept: Value = ["graphqlEndpoint", "restApiEndpoint", "unsafeHttps", "alwaysShow", "showUnreadCount"].iter().map(|name| ((*name).to_owned(), given[*name].clone())).collect::<serde_json::Map<_, _>>().into();
        return tray::enable::<Unread>(ctx, &kept, &kit::pref(payload, "token")).await;
    }
    kit::serve(&Enterprise { server, command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_worked_out() {
        let of = |graphql: &str, rest: &str| addresses(graphql, rest).map(|(a, b, c)| [a, b, c].join(" "));
        let server = "https://git.corp.example/api/graphql https://git.corp.example/api/v3 https://git.corp.example";
        for typed in ["https://git.corp.example/api/graphql", " git.corp.example ", "https://git.corp.example/api/v3/"] {
            assert_eq!(of(typed, "").as_deref(), Some(server), "{typed}");
        }
        assert_eq!(of("https://api.corp.ghe.com/graphql", "").as_deref(), Some("https://api.corp.ghe.com/graphql https://api.corp.ghe.com https://corp.ghe.com"));
        assert_eq!(of("http://10.0.0.5/api/graphql", "https://rest.example/v3").as_deref(), Some("http://10.0.0.5/api/graphql https://rest.example/v3 http://10.0.0.5"));
        assert_eq!(of("ftp://x", ""), None);
        assert_eq!(of("https://a.b/api/graphql", "ftp://x"), None);
    }

    #[test]
    fn notifications_lead_to_web_pages() {
        let note = |kind: &str, url: &str, comment: &str| {
            page_of(&json!({"repository": {"full_name": "a/b", "html_url": "https://g.example/a/b"}, "subject": {"type": kind, "url": url, "latest_comment_url": comment}}))
        };
        let api = "https://g.example/api/v3/repos/a/b";
        assert_eq!(note("PullRequest", &format!("{api}/pulls/7"), &format!("{api}/issues/comments/99")), "https://g.example/a/b/pull/7#issuecomment-99");
        assert_eq!(note("Issue", "https://api.g.example/repos/a/b/issues/8", ""), "https://g.example/a/b/issues/8");
        assert_eq!(note("Commit", &format!("{api}/commits/abc"), ""), "https://g.example/a/b/commit/abc");
        assert_eq!(note("Release", &format!("{api}/releases/5"), ""), "https://g.example/a/b/releases");
        assert_eq!(note("CheckSuite", "", ""), "https://g.example/a/b/actions");
        assert_eq!(note("Новое", "", ""), "https://g.example/a/b");
    }

    #[test]
    fn templates_are_read() {
        let found = template("bug.md", "---\r\nname: \"Bug report\"\r\nabout: x\r\ntitle: '[Bug]: '\r\n---\r\n\r\n**Что?** 😀\r\n");
        assert_eq!(found, json!({"name": "Bug report", "title": "[Bug]: ", "body": "**Что?** 😀\n"}));
        assert_eq!(template("plain.md", "Text"), json!({"name": "plain", "title": "", "body": "Text"}));
        assert_eq!(template("odd.md", "---\nname: x"), json!({"name": "odd", "title": "", "body": "---\nname: x"}));
    }
}