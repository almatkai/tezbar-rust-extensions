//! Bitbucket Cloud: repositories, pipelines, pull request review and a notification menu.
mod api;
pub mod inbox;

use crate::kit::{self, array, copy, danger, note, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use api::{days, path, pipeline_state, pr_url, quoted, slim, Api, PR_FIELDS, SITE};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

fn state_color(state: &str) -> &'static str {
    match state.to_ascii_uppercase().as_str() {
        "SUCCESSFUL" | "MERGED" => "green",
        "FAILED" | "ERROR" | "DECLINED" => "red",
        "STOPPED" | "PAUSED" | "SUPERSEDED" | "EXPIRED" => "yellow",
        _ => "blue",
    }
}

/// `approved`, `changes_requested` or nothing.
fn review_of<'a>(participants: &'a Value, user: &str) -> &'a str {
    array(participants).iter().find(|p| p["user"]["uuid"] == user).map_or("", |p| text(p, "state"))
}

struct Bitbucket {
    api: Result<Api, Fault>,
    preferences: Value,
    command: String,
}

async fn load_repositories(ctx: &ExtensionContext, api: &Api, screen: &mut Value, page: u64) -> Result<(), Fault> {
    let query = text(screen, "query");
    let mut params = vec![
        ("pagelen", "50".to_owned()),
        ("sort", "-updated_on".into()),
        ("page", page.to_string()),
        ("fields", "next,values.uuid,values.name,values.full_name,values.description,values.is_private,values.language,values.updated_on,values.links.clone".into()),
    ];
    if !query.is_empty() {
        let q = quoted(query);
        params.push(("q", format!("name ~ {q} OR description ~ {q}")));
    }
    let reply = api.get(&format!("/repositories/{}", enc(&api.workspace)), &params).await?;
    let rows = array(&reply["values"])
        .iter()
        .map(|r| {
            let clone = |name: &str| {
                array(&r["links"]["clone"]).iter().find(|l| l["name"] == name).map(|l| text(l, "href").to_owned())
            };
            json!({
                "uuid": r["uuid"], "name": r["name"], "full": r["full_name"],
                "about": ui::clean_line(text(r, "description"), 300), "private": r["is_private"],
                "language": r["language"], "updated": r["updated_on"], "ssh": clone("ssh"), "https": clone("https"),
            })
        })
        .collect();
    kit::collect(screen, rows);
    screen["more"] = if reply["next"].is_string() { json!(page + 1) } else { Value::Null };
    screen["favourites"] = sdk::read_store(ctx, "favourites").await?["repositories"].take();
    Ok(())
}

async fn load_pipelines(api: &Api, screen: &mut Value, page: u64) -> Result<(), Fault> {
    const SIZE: u64 = 30;
    let reply = api
        .get(&format!("/repositories/{}/pipelines", path(text(screen, "repo"))), &[
            ("pagelen", SIZE.to_string()),
            ("page", page.to_string()),
            ("sort", "-created_on".into()),
            ("fields", "size,next,values.uuid,values.build_number,values.created_on,values.state,values.creator.display_name,values.target.ref_name,values.target.commit.message,values.target.commit.hash".into()),
        ])
        .await?;
    let rows: Vec<Value> = array(&reply["values"])
        .iter()
        .map(|p| {
            json!({
                "uuid": p["uuid"], "number": p["build_number"], "created": p["created_on"],
                "state": pipeline_state(&p["state"]), "by": p["creator"]["display_name"],
                "ref": p["target"]["ref_name"], "commit": p["target"]["commit"]["hash"],
                "title": text(&p["target"]["commit"], "message").lines().next().unwrap_or_default(),
            })
        })
        .collect();
    // This endpoint often leaves `next` out and only says how many there are.
    let left = reply["size"].as_u64().is_some_and(|all| page * SIZE < all) && !rows.is_empty();
    kit::collect(screen, rows);
    screen["more"] = if left || reply["next"].is_string() { json!(page + 1) } else { Value::Null };
    Ok(())
}

async fn load_pulls(api: &Api, screen: &mut Value, page: u64) -> Result<(), Fault> {
    let repo = text(screen, "repo").to_owned();
    let reply = api
        .get(&format!("/repositories/{}/pullrequests", path(&repo)), &[
            ("pagelen", "20".into()),
            ("page", page.to_string()),
            ("sort", "-created_on".into()),
            ("fields", PR_FIELDS.into()),
        ])
        .await?;
    kit::collect(screen, array(&reply["values"]).iter().map(|pr| slim(pr, &repo)).collect());
    screen["more"] = if reply["next"].is_string() { json!(page + 1) } else { Value::Null };
    Ok(())
}

async fn load_pull(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let (repo, number) = (text(screen, "repo").to_owned(), kit::id(&screen["id"]));
    let pr = api.get(&format!("/repositories/{}/pullrequests/{}", path(&repo), enc(&number)), &[]).await?;
    screen["me"] = json!(api.me().await?);
    let rendered = text(&pr["rendered"]["description"], "raw");
    let about = if rendered.is_empty() { text(&pr["summary"], "raw") } else { rendered };
    let mut row = slim(&pr, &repo);
    row["about"] = json!(ui::bounded(about, 60_000));
    screen["pr"] = row;
    Ok(())
}

fn draw_repositories(screen: &Value, view: &mut View, more: bool) -> Page {
    let again = refresh(view);
    let favourites = array(&screen["favourites"]);
    let is_favourite = |r: &Value| favourites.iter().any(|f| f["uuid"] == r["uuid"]);
    let mut row = |r: &Value| {
        let full = text(r, "full");
        let url = format!("{SITE}/{}", path(full));
        let favourite = is_favourite(r);
        let mut actions = vec![
            view.action("Open Repository", "open", url.as_str()),
            view.action("Show Pull Requests", "push", json!({"name": "pulls", "repo": full})),
            view.action("Show Pipelines", "push", json!({"name": "pipelines", "repo": full})),
            view.action("Open Branches", "open", format!("{url}/branches")),
            view.action("Open Pull Requests", "open", format!("{url}/pull-requests")),
            view.action("Open Pipelines", "open", format!("{url}/pipelines")),
            view.action(
                if favourite { "Remove From Favourites" } else { "Add to Favourites" },
                "favourite",
                json!({"repository": r, "add": !favourite}),
            ),
            copy(view, "Copy Link", &url, "Link copied"),
        ];
        for (label, key) in [("Copy SSH Clone Command", "ssh"), ("Copy HTTPS Clone Command", "https")] {
            if !text(r, key).is_empty() {
                actions.push(copy(view, label, &format!("git clone {}", text(r, key)), "Clone command copied"));
            }
        }
        actions.push(again.clone());
        Row {
            id: text(r, "uuid"),
            title: text(r, "name"),
            subtitle: text(r, "about"),
            icon: if favourite { kit::icon("star", "yellow") } else { Value::Null },
            accessories: vec![
                note(text(r, "language")),
                tag(if r["private"] == true { "Private" } else { "" }, "orange"),
                note(stamp(text(r, "updated"))),
            ],
            actions,
            ..Row::default()
        }
        .build()
    };
    let rows = array(&screen["rows"]);
    // Without a query all favourites are listed, also those beyond the first page.
    let first: Vec<Value> = if text(screen, "query").is_empty() {
        favourites.iter().map(&mut row).collect()
    } else {
        rows.iter().filter(|r| is_favourite(r)).map(&mut row).collect()
    };
    let rest: Vec<Value> = rows.iter().filter(|r| !is_favourite(r)).map(&mut row).collect();
    let mut children = vec![];
    if first.is_empty() && rest.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Repositories", "Nothing in this workspace matches.", std::slice::from_ref(&again)));
    }
    if !first.is_empty() {
        children.push(ui::section("Favourites", first));
    }
    if !rest.is_empty() {
        children.push(ui::section("Repositories", rest));
    }
    let props = json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Search by name or description", "pagination": {"hasMore": more}});
    Page::new("Repositories", kit::list(children, props))
}

fn draw_pipelines(screen: &Value, view: &mut View, more: bool) -> Page {
    let again = refresh(view);
    let repo = text(screen, "repo");
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|p| {
            let (number, state) = (kit::id(&p["number"]), text(p, "state"));
            let url = format!("{SITE}/{}/pipelines/results/{number}", path(repo));
            let mut actions = vec![
                view.action("Open in Browser", "open", url.as_str()),
                copy(view, "Copy Link", &url, "Link copied"),
            ];
            if !text(p, "commit").is_empty() {
                actions.push(copy(view, "Copy Commit Hash", text(p, "commit"), "Commit hash copied"));
            }
            actions.push(again.clone());
            Row {
                id: text(p, "uuid"),
                title: if text(p, "title").is_empty() { text(p, "uuid") } else { text(p, "title") },
                subtitle: &format!("#{number} {}", text(p, "ref")),
                accessories: vec![note(text(p, "by")), note(stamp(text(p, "created"))), tag(kit::title_case(state), state_color(state))],
                keywords: vec![number.clone(), state.into(), text(p, "ref").into()],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Pipelines", "This repository has not run any yet.", &[again]));
    }
    Page::new(format!("Pipelines of {repo}"), kit::list(children, json!({"pagination": {"hasMore": more}})))
}

fn pull_row(view: &mut View, pr: &Value, common: &str) -> Value {
    let (repo, number) = (text(pr, "repo"), kit::id(&pr["id"]));
    let url = pr_url(repo, &pr["id"]);
    let mut actions = vec![
        view.action("Show Details", "push", json!({"name": "pull", "repo": repo, "id": pr["id"]})),
        view.action("Open in Browser", "open", url.as_str()),
        copy(view, "Copy Link", &url, "Link copied"),
    ];
    let branch = text(pr, "branch");
    if !branch.is_empty() {
        actions.push(copy(view, "Copy Branch Name", branch, "Branch name copied"));
    }
    actions.push(common.to_owned());
    let (comments, state) = (pr["comments"].as_u64().unwrap_or(0), text(pr, "state"));
    Row {
        id: &format!("{repo}#{number}"),
        title: text(pr, "title"),
        subtitle: &format!("#{number} {repo}"),
        accessories: vec![
            note(if comments == 0 { String::new() } else { format!("{comments} comments") }),
            tag(if pr["draft"] == true { "Draft" } else { "" }, "orange"),
            tag(if state == "OPEN" { String::new() } else { kit::title_case(state) }, state_color(state)),
            note(text(pr, "author")),
            note(stamp(text(pr, "created"))),
        ],
        keywords: vec![format!("#{number}"), number.clone(), text(pr, "author").into(), branch.into()],
        actions,
        ..Row::default()
    }
    .build()
}

fn draw_pulls(screen: &Value, view: &mut View, more: bool) -> Page {
    let again = refresh(view);
    let rows = array(&screen["rows"]);
    let mut children: Vec<Value> = rows.iter().take(1000).map(|pr| pull_row(view, pr, &again)).collect();
    let failed = screen["failed"].as_u64().unwrap_or(0);
    let unread = format!("{failed} repositories could not be read");
    if children.is_empty() {
        let about = if failed > 0 { &unread } else { "Nothing is waiting here." };
        children.push(ui::empty("List.EmptyView", "No Pull Requests", about, &[again]));
    } else if failed > 0 {
        let notice = Row {
            id: "failed",
            title: &unread,
            subtitle: "This list may be incomplete",
            icon: kit::icon("warning", "orange"),
            actions: vec![again],
            ..Row::default()
        };
        children.insert(0, notice.build());
    }
    let title = match (text(screen, "name"), screen["mine"] == true) {
        ("pulls", _) => format!("Pull Requests of {}", text(screen, "repo")),
        (_, true) => "My Open Pull Requests".into(),
        _ => "Open Pull Requests".into(),
    };
    Page::new(title, kit::list(children, json!({"pagination": {"hasMore": more}})))
}

fn draw_pull(screen: &Value, view: &mut View) -> Page {
    let pr = &screen["pr"];
    let (repo, number) = (text(pr, "repo"), kit::id(&pr["id"]));
    let url = pr_url(repo, &pr["id"]);
    let mine = review_of(&pr["participants"], text(screen, "me"));
    let mut actions = vec![view.action("Open in Browser", "open", url.as_str())];
    if pr["state"] == "OPEN" {
        let verdict = |kind: &str| json!({"kind": kind});
        let reason = |kind: &str| json!({"name": "reason", "kind": kind, "repo": repo, "id": pr["id"], "mine": mine, "title": pr["title"]});
        actions.push(if mine == "approved" {
            view.action("Withdraw Approval", "review", verdict("unapprove"))
        } else {
            view.action("Approve", "review", verdict("approve"))
        });
        if mine == "changes_requested" {
            actions.push(view.action("Withdraw Change Request", "review", verdict("unrequest")));
        } else {
            actions.push(view.action("Request Changes", "review", verdict("request")));
            actions.push(view.action("Request Changes With Comment", "push", reason("request")));
        }
        actions.push(danger(view, "Decline", "review", verdict("decline")));
        actions.push(danger(view, "Decline With Comment", "push", reason("decline")));
    }
    actions.push(copy(view, "Copy Link", &url, "Link copied"));
    actions.push(refresh(view));
    let people = |wanted: &str| {
        array(&pr["participants"])
            .iter()
            .filter(|p| if wanted.is_empty() { p["role"] == "REVIEWER" && text(p, "state").is_empty() } else { p["state"] == wanted })
            .map(|p| text(&p["user"], "display_name"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let about = text(pr, "about").trim();
    let markdown = format!(
        "# {}\n\n{}",
        ui::escape_markdown(&ui::clean_line(text(pr, "title"), 500)),
        if about.is_empty() { "No description.".into() } else { ui::escape_markdown(about) },
    );
    let rows = [
        ("State", kit::title_case(text(pr, "state"))),
        ("Repository", repo.to_owned()),
        ("Number", format!("#{number}")),
        ("Author", show(&pr["author"])),
        ("Branch", show(&pr["branch"])),
        ("Comments", show(&pr["comments"])),
        ("Approved by", people("approved")),
        ("Changes requested by", people("changes_requested")),
        ("Waiting for", people("")),
        ("Created", stamp(text(pr, "created"))),
        ("Updated", stamp(text(pr, "updated"))),
    ];
    Page::new(format!("Pull Request #{number}"), kit::detail(&markdown, &rows, actions))
}

fn draw_reason(screen: &Value, view: &mut View) -> Page {
    let label = if screen["kind"] == "decline" { "Decline" } else { "Request Changes" };
    let send = view.submit(label, "reason", Value::Null);
    let comment = kit::field("TextArea", "comment", "Comment", screen, json!(""), json!({"placeholder": "Why?", "required": true}));
    let about = format!("#{} {}", kit::id(&screen["id"]), ui::clean_line(text(screen, "title"), 300));
    Page::new(label, kit::form(vec![kit::describe("Pull request", &about), comment], vec![send]))
}

impl Bitbucket {
    /// Asks, sends the verdict once, then the comment once. Returns what to tell the user.
    async fn review(&self, ctx: &ExtensionContext, kind: &str, pr: &Value, mine: &str, comment: &str) -> Result<Option<(String, String)>, Fault> {
        use reqwest::Method;
        let api = self.api.clone()?;
        let (repo, number) = (text(pr, "repo"), kit::id(&pr["id"]));
        let (question, button, done, method, tail) = match kind {
            "approve" => ("Approve", "Approve", "Approved", Method::POST, "approve"),
            "unapprove" => ("Withdraw your approval of", "Withdraw", "Approval Withdrawn", Method::DELETE, "approve"),
            "request" => ("Request changes on", "Request Changes", "Changes Requested", Method::POST, "request-changes"),
            "unrequest" => ("Withdraw your change request on", "Withdraw", "Change Request Withdrawn", Method::DELETE, "request-changes"),
            "decline" => ("Decline", "Decline", "Declined", Method::POST, "decline"),
            _ => return Err("Unknown review".into()),
        };
        let name = format!("#{number} in {repo}");
        let mut message = ui::clean_line(text(pr, "title"), 300);
        if kind == "decline" {
            message.push_str("\n\nA declined pull request cannot be reopened.");
        }
        if !kit::confirm(ctx, &format!("{question} {name}?"), &message, button).await? {
            return Ok(None);
        }
        let base = format!("/repositories/{}/pullrequests/{}", path(repo), enc(&number));
        api.send(method, &format!("{base}/{tail}"), web::Body::Empty).await?;
        let mut notes = vec![name];
        // The two verdicts exclude each other.
        let opposite = match (kind, mine) {
            ("approve", "changes_requested") => Some("request-changes"),
            ("request", "approved") => Some("approve"),
            _ => None,
        };
        if let Some(opposite) = opposite {
            if api.send(Method::DELETE, &format!("{base}/{opposite}"), web::Body::Empty).await.is_err() {
                notes.push("Your earlier verdict could not be withdrawn.".into());
            }
        }
        if !comment.is_empty() {
            let body = web::Body::Json(json!({"content": {"raw": comment}}));
            if let Err(fault) = api.send(Method::POST, &format!("{base}/comments"), body).await {
                notes.push(format!("The comment was not posted: {}", fault.message));
            }
        }
        Ok(Some((done.into(), notes.join(". "))))
    }
}

impl App for Bitbucket {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "searchMyOpenPullRequests" => json!({"name": "scan", "mine": true}),
            "searchAllPullRequests" => json!({"name": "scan", "mine": false}),
            _ => json!({"name": "repositories", "server": true, "query": ""}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.clone()?;
        let page = if screen["appending"] == true { screen["more"].as_u64().unwrap_or(1) } else { 1 };
        match text(screen, "name") {
            "repositories" => load_repositories(ctx, &api, screen, page).await,
            "pipelines" => load_pipelines(&api, screen, page).await,
            "pulls" => load_pulls(&api, screen, page).await,
            "pull" => load_pull(&api, screen).await,
            "scan" => {
                let days = days(&self.preferences)?;
                let filter = if screen["mine"] == true {
                    let me = quoted(&api.me().await?);
                    format!("state=\"OPEN\" AND (author.uuid={me} OR reviewers.uuid={me})")
                } else {
                    "state=\"OPEN\"".into()
                };
                let (rows, failed) = api.scan(days, &filter).await?;
                screen["rows"] = json!(rows);
                screen["failed"] = json!(failed);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let more = !screen["more"].is_null();
        match text(screen, "name") {
            "pipelines" => draw_pipelines(screen, view, more),
            "scan" | "pulls" => draw_pulls(screen, view, more),
            "pull" => draw_pull(screen, view),
            "reason" => draw_reason(screen, view),
            _ => draw_repositories(screen, view, more),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "favourite" => {
                let (repository, add) = (data["repository"].clone(), data["add"] == true);
                let saved = sdk::update_store(ctx, "favourites", move |store| {
                    let mut kept: Vec<Value> = array(&store["repositories"]).to_vec();
                    kept.retain(|r| r["uuid"] != repository["uuid"]);
                    if add {
                        kept.push(repository);
                    }
                    store["repositories"] = json!(kept);
                    Ok(())
                })
                .await?;
                screen["favourites"] = saved["repositories"].clone();
                let said = if add { "Added to Favourites" } else { "Removed From Favourites" };
                Ok(After::Said(said.into(), String::new()))
            }
            "review" => {
                let mine = review_of(&screen["pr"]["participants"], text(screen, "me"));
                Ok(match self.review(ctx, text(&data, "kind"), &screen["pr"], mine, "").await? {
                    Some((title, message)) => After::Changed(title, message),
                    None => After::Stay,
                })
            }
            "reason" => {
                let comment = ui::bounded(text(&payload["formValues"], "comment").trim(), 30_000);
                if comment.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("comment", "Write a comment".into())]));
                }
                kit::typed(screen, payload);
                Ok(match self.review(ctx, text(screen, "kind"), screen, text(screen, "mine"), &comment).await? {
                    Some((title, message)) => After::Done(title, message),
                    None => After::Stay,
                })
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let api = Api::new(preferences);
    if command == "notifications" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        api.map_err(|f| f.message)?;
        days(preferences).map_err(|f| f.message)?;
        return crate::tray::enable::<inbox::Notifications>(ctx, preferences).await;
    }
    let app = Bitbucket { api, preferences: preferences.clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}
