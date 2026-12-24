//! Account screens: Pages, Workers, deployments, members and the audit log.
use super::api::{Api, DASH};
use crate::kit::{self, aside, array, copy, note, refresh, show, stamp, tag, text, Fault, Page, Row, View};
use chrono::{Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_extension_sdk::encode_component as enc;
use tezbar_port_kit::ui;

fn project(account: &str, name: &str) -> String {
    format!("accounts/{}/pages/projects/{}", enc(account), enc(name))
}

fn script(account: &str, name: &str) -> String {
    format!("accounts/{}/workers/scripts/{}", enc(account), enc(name))
}

/// The Git repository of a Pages source, or one commit of it.
fn repository(source: &Value, commit: &str) -> Option<String> {
    let host = match text(source, "type") {
        "github" => "github.com",
        "gitlab" => "gitlab.com",
        _ => return None,
    };
    let (owner, name) = (text(&source["config"], "owner"), text(&source["config"], "repo_name"));
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    let owner = owner.split('/').map(enc).collect::<Vec<_>>().join("/");
    let tail = if commit.is_empty() { String::new() } else { format!("/tree/{}", enc(commit)) };
    Some(format!("https://{host}/{owner}/{}{tail}", enc(name)))
}

fn https(host: &str) -> String {
    if host.contains("://") { host.into() } else { format!("https://{host}") }
}

fn state_color(state: &str) -> &'static str {
    match state {
        "success" | "active" | "accepted" => "green",
        "failure" | "failed" | "rejected" | "error" => "red",
        "canceled" | "skipped" => "yellow",
        _ => "blue",
    }
}

fn deployment(raw: &Value, account: &str, page: &str) -> Value {
    let about = &raw["deployment_trigger"]["metadata"];
    let message = text(about, "commit_message").lines().next().unwrap_or_default();
    let id = text(raw, "id");
    json!({
        "product": "Pages", "account": account, "page": page, "id": id, "url": raw["url"],
        "title": if message.is_empty() { format!("Deployment {}", id.chars().take(8).collect::<String>()) } else { message.into() },
        "created": raw["created_on"], "state": text(&raw["latest_stage"], "status"), "environment": raw["environment"],
        "branch": about["branch"], "commit": about["commit_hash"], "source": raw["source"],
    })
}

fn worker_deployment(raw: &Value, account: &str, worker: &str) -> Value {
    let notes = &raw["annotations"];
    let message = [text(notes, "workers/message"), text(notes, "workers/triggered_by")].into_iter().find(|m| !m.is_empty()).unwrap_or_default();
    let id = text(raw, "id");
    json!({
        "product": "Workers", "account": account, "worker": worker, "id": id, "created": raw["created_on"],
        "title": if message.is_empty() { format!("Deployment {}", id.chars().take(8).collect::<String>()) } else { message.into() },
        "source": raw["source"], "author": raw["author_email"],
        "versions": array(&raw["versions"]).iter().map(|v| json!({"id": v["version_id"], "share": v["percentage"]})).collect::<Vec<_>>(),
    })
}

/// One request per account; the sections keep the order of the accounts.
async fn per_account(api: &Api, tail: &'static str) -> Result<Value, Fault> {
    let accounts = api.accounts().await?;
    let results = kit::fan_out(accounts, 5, |account| {
        let api = api.clone();
        async move {
            let path = format!("accounts/{}/{tail}", enc(text(&account, "id")));
            let rows = if tail == "members" { api.all(&path, &[], 50).await } else { api.some(&path, &[]).await };
            rows.map(|rows| json!({"account": account, "rows": rows}))
        }
    })
    .await;
    results.into_iter().collect::<Result<Vec<_>, _>>().map(|v| json!(v))
}

/// The newest deployments of every Pages project and Worker, and how many could not be read.
async fn recent(api: &Api) -> Result<(Vec<Value>, usize), Fault> {
    let mut jobs: Vec<(String, String, bool)> = vec![];
    let (mut failed, mut first, mut read) = (0, None, false);
    for (tail, key) in [("pages/projects", "name"), ("workers/scripts", "id")] {
        match per_account(api, tail).await {
            Ok(sections) => {
                read = true;
                for section in array(&sections) {
                    let account = text(&section["account"], "id");
                    jobs.extend(array(&section["rows"]).iter().map(|r| (account.into(), text(r, key).into(), key == "name")));
                }
            }
            Err(fault) => {
                failed += 1;
                first.get_or_insert(fault);
            }
        }
    }
    if let Some(fault) = first.filter(|_| !read) {
        return Err(fault);
    }
    let total = jobs.len();
    let results = kit::fan_out(jobs, 5, |(account, name, pages)| {
        let api = api.clone();
        async move {
            if pages {
                let rows = api.some(&format!("{}/deployments", project(&account, &name)), &[("per_page", "5".into())]).await;
                rows.map(|rows| rows.iter().map(|d| deployment(d, &account, &name)).collect::<Vec<_>>())
            } else {
                let rows = api.some(&format!("{}/deployments", script(&account, &name)), &[]).await;
                rows.map(|rows| rows.iter().take(5).map(|d| worker_deployment(d, &account, &name)).collect())
            }
        }
    })
    .await;
    failed += total - results.len() + results.iter().filter(|r| r.is_err()).count();
    let mut rows: Vec<Value> = results.into_iter().flatten().flatten().collect();
    rows.sort_by(|a, b| text(b, "created").cmp(text(a, "created")));
    Ok((rows, failed))
}

pub async fn load(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let (account, name) = (text(screen, "account").to_owned(), text(screen, "item").to_owned());
    match text(screen, "name") {
        "pages" => screen["rows"] = per_account(api, "pages/projects").await?,
        "workers" => screen["rows"] = per_account(api, "workers/scripts").await?,
        "members" => screen["rows"] = per_account(api, "members").await?,
        "page" => screen["page"] = api.get(&project(&account, &name)).await?,
        "page-deployments" => {
            let rows = api.some(&format!("{}/deployments", project(&account, &name)), &[("per_page", "20".into())]).await?;
            screen["rows"] = rows.iter().map(|d| deployment(d, &account, &name)).collect();
        }
        "domains" => screen["rows"] = json!(api.some(&format!("{}/domains", project(&account, &name)), &[]).await?),
        "deployment" => screen["deployment"] = api.get(&format!("{}/deployments/{}", project(&account, &name), enc(text(screen, "id")))).await?,
        "logs" => {
            let path = format!("{}/deployments/{}/history/logs", project(&account, &name), enc(text(screen, "id")));
            let log = api.get(&path).await?;
            screen["rows"] = array(&log["data"]).iter().map(|l| json!({"line": ui::bounded(text(l, "line"), 2000), "at": l["ts"]})).collect();
        }
        "versions" => screen["rows"] = json!(api.all(&format!("{}/versions", script(&account, &name)), &[], 25).await?),
        "worker-deployments" => {
            let rows = api.some(&format!("{}/deployments", script(&account, &name)), &[]).await?;
            screen["rows"] = rows.iter().map(|d| worker_deployment(d, &account, &name)).collect();
        }
        "version" => {
            let path = |id: &str| format!("{}/versions/{}", script(&account, &name), enc(id));
            screen["version"] = api.get(&path(text(screen, "id"))).await?;
            if !text(screen, "previous").is_empty() {
                screen["before"] = api.get(&path(text(screen, "previous"))).await?;
            }
        }
        "deployments" => {
            let (rows, failed) = recent(api).await?;
            screen["rows"] = json!(rows);
            screen["failed"] = json!(failed);
        }
        "audit" => {
            let now = Utc::now();
            let accounts = api.accounts().await?;
            let mut rows = vec![];
            for account in &accounts {
                let query = [
                    ("before", now.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    ("since", (now - Duration::days(7)).to_rfc3339_opts(SecondsFormat::Millis, true)),
                    ("direction", "desc".into()),
                    ("limit", "100".into()),
                ];
                rows.extend(api.some(&format!("accounts/{}/logs/audit", enc(text(account, "id"))), &query).await?);
            }
            rows.sort_by(|a, b| text(&b["action"], "time").cmp(text(&a["action"], "time")));
            screen["rows"] = json!(rows);
        }
        _ => {}
    }
    Ok(())
}

fn sections(screen: &Value, empty: Value, mut row: impl FnMut(&str, &Value) -> Value) -> Vec<Value> {
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .filter(|s| !array(&s["rows"]).is_empty())
        .map(|s| {
            let account = text(&s["account"], "id");
            ui::section(&ui::clean_line(text(&s["account"], "name"), 200), array(&s["rows"]).iter().map(|r| row(account, r)).collect())
        })
        .collect();
    if children.is_empty() {
        children.push(empty);
    }
    children
}

fn page_actions(view: &mut View, account: &str, page: &Value) -> Vec<String> {
    let name = text(page, "name");
    let to = |screen: &str| json!({"name": screen, "account": account, "item": name});
    let dash = format!("{DASH}/{}/pages/view/{}", enc(account), enc(name));
    let mut actions = vec![
        view.action("Show Deployments", "push", to("page-deployments")),
        view.action("Show Domains", "push", to("domains")),
    ];
    let site = https(text(page, "subdomain"));
    if !text(page, "subdomain").is_empty() {
        actions.push(view.action("Open Site", "open", site.as_str()));
    }
    let repo = repository(&page["source"], "");
    if let Some(repo) = &repo {
        actions.push(view.action("Open Repository", "open", repo.as_str()));
    }
    actions.push(view.action("Open on Cloudflare", "open", dash.as_str()));
    actions.push(copy(view, "Copy Project Name", name, "Name copied"));
    actions.push(copy(view, "Copy Site URL", &site, "URL copied"));
    if let Some(repo) = &repo {
        actions.push(copy(view, "Copy Repository URL", repo, "URL copied"));
    }
    actions.push(copy(view, "Copy Cloudflare URL", &dash, "URL copied"));
    actions
}

fn draw_pages(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let empty = ui::empty("List.EmptyView", "No Pages Projects", "This token sees no Pages projects.", std::slice::from_ref(&again));
    let children = sections(screen, empty, |account, page| {
        let state = text(&page["latest_deployment"]["latest_stage"], "status");
        let mut actions = vec![view.action("Show Details", "push", json!({"name": "page", "account": account, "item": page["name"]}))];
        actions.extend(page_actions(view, account, page));
        actions.push(again.clone());
        Row {
            id: &format!("{account}/{}", text(page, "name")),
            title: text(page, "name"),
            subtitle: text(page, "subdomain"),
            accessories: vec![tag(kit::title_case(state), state_color(state))],
            actions,
            ..Row::default()
        }
        .build()
    });
    Page::new("Pages", kit::list(children, json!({"searchBarPlaceholder": "Search projects"})))
}

fn draw_page(screen: &Value, view: &mut View) -> Page {
    let page = &screen["page"];
    let mut actions = page_actions(view, text(screen, "account"), page);
    actions.push(refresh(view));
    let domains = array(&page["domains"]).iter().filter_map(Value::as_str).map(|d| format!("- {}", ui::escape_markdown(d))).collect::<Vec<_>>().join("\n");
    let markdown = format!("# {}\n\n## Domains\n\n{}", ui::escape_markdown(text(page, "name")), if domains.is_empty() { "None" } else { &domains });
    let source = &page["source"]["config"];
    let auto = &source["deployments_enabled"];
    let rows = [
        ("Address", show(&page["subdomain"])),
        ("Last deployment", kit::title_case(text(&page["latest_deployment"]["latest_stage"], "status"))),
        ("Repository", if text(source, "owner").is_empty() { String::new() } else { format!("{}/{}", text(source, "owner"), text(source, "repo_name")) }),
        ("Production branch", show(&page["production_branch"])),
        ("Deploys on push", show(auto)),
        ("Created", stamp(text(page, "created_on"))),
    ];
    Page::new(text(page, "name"), kit::detail(&markdown, &rows, actions))
}

/// Rows of the deployment lists; `with_name` where several projects are mixed.
fn deployment_row(view: &mut View, d: &Value, with_name: bool, again: &str) -> Value {
    let (account, id, state) = (text(d, "account"), text(d, "id"), text(d, "state"));
    let mut actions = vec![];
    let pages = d["product"] == "Pages";
    let name = if pages { text(d, "page") } else { text(d, "worker") };
    if pages {
        let to = |screen: &str| json!({"name": screen, "account": account, "item": name, "id": id});
        actions.push(view.action("Show Details", "push", to("deployment")));
        actions.push(view.action("Show Build Log", "push", to("logs")));
        if !text(d, "url").is_empty() {
            actions.push(view.action("Open Site", "open", text(d, "url")));
        }
        if let Some(url) = repository(&d["source"], text(d, "commit")).filter(|_| !text(d, "commit").is_empty()) {
            actions.push(view.action("Open Commit", "open", url));
        }
        actions.push(view.action("Open on Cloudflare", "open", format!("{DASH}/{}/pages/view/{}/{}", enc(account), enc(name), enc(id))));
    } else {
        actions.push(view.action("Show Versions", "push", json!({"name": "versions", "account": account, "item": name})));
        actions.push(view.action("Open on Cloudflare", "open", worker_url(account, name)));
        if let Some(version) = array(&d["versions"]).first() {
            actions.push(copy(view, "Copy Active Version ID", text(version, "id"), "ID copied"));
        }
    }
    actions.push(copy(view, "Copy Deployment ID", id, "ID copied"));
    actions.push(again.to_owned());
    let place = if text(d, "branch").is_empty() { show(&d["environment"]) } else { show(&d["branch"]) };
    Row {
        id,
        title: text(d, "title"),
        subtitle: if with_name { name } else { &place },
        accessories: vec![
            note(if with_name { place.as_str() } else { "" }),
            note(show(&d["author"])),
            note(stamp(text(d, "created"))),
            tag(if with_name { text(d, "product") } else { "" }, if pages { "purple" } else { "orange" }),
            tag(kit::title_case(state), state_color(state)),
        ],
        keywords: vec![name.into(), text(d, "branch").into(), text(d, "product").into()],
        actions,
        ..Row::default()
    }
    .build()
}

fn draw_deployments(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let all = screen["name"] == "deployments";
    let product = text(screen, "product");
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .filter(|d| product.is_empty() || d["product"] == product)
        .take(kit::ROWS)
        .map(|d| deployment_row(view, d, all, &again))
        .collect();
    let failed = screen["failed"].as_u64().unwrap_or(0);
    if failed > 0 {
        let notice = Row {
            id: "failed",
            title: &format!("{failed} sources could not be read"),
            subtitle: "This list may be incomplete",
            icon: kit::icon("warning", "orange"),
            actions: vec![again.clone()],
            ..Row::default()
        };
        children.insert(0, notice.build());
    } else if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Deployments", "Nothing has been deployed yet.", &[again]));
    }
    let mut props = json!({"searchBarPlaceholder": "Search deployments"});
    if all {
        props["searchBarAccessory"] = kit::choice(view, "Product", "product", product, false, &[("", "All Products"), ("Pages", "Pages"), ("Workers", "Workers")]);
    }
    let title = if all { "Recent Deployments".into() } else { format!("Deployments of {}", text(screen, "item")) };
    Page::new(title, kit::list(children, props))
}

fn duration(from: &str, to: &str) -> String {
    match (kit::when(from), kit::when(to)) {
        (None, _) => "not started".into(),
        (_, None) => "running".into(),
        (Some(from), Some(to)) => {
            let seconds = (to - from).num_seconds().max(0);
            if seconds < 60 { format!("{seconds} s") } else { format!("{} min {} s", seconds / 60, seconds % 60) }
        }
    }
}

fn draw_deployment(screen: &Value, view: &mut View) -> Page {
    let raw = &screen["deployment"];
    let (account, name) = (text(screen, "account"), text(screen, "item"));
    let d = deployment(raw, account, name);
    let mut actions = vec![];
    if !text(&d, "url").is_empty() {
        actions.push(view.action("Open Site", "open", text(&d, "url")));
    }
    actions.push(view.action("Show Build Log", "push", json!({"name": "logs", "account": account, "item": name, "id": d["id"]})));
    if let Some(url) = repository(&raw["source"], text(&d, "commit")).filter(|_| !text(&d, "commit").is_empty()) {
        actions.push(view.action("Open Commit", "open", url));
    }
    actions.push(view.action("Open on Cloudflare", "open", format!("{DASH}/{}/pages/view/{}/{}", enc(account), enc(name), enc(text(&d, "id")))));
    actions.push(refresh(view));
    let stages: Vec<String> = array(&raw["stages"])
        .iter()
        .map(|s| {
            let took = duration(text(s, "started_on"), text(s, "ended_on"));
            format!("- {}: {} ({took})", ui::escape_markdown(&kit::title_case(text(s, "name"))), ui::escape_markdown(text(s, "status")))
        })
        .collect();
    let aliases: Vec<String> = array(&raw["aliases"]).iter().filter_map(Value::as_str).map(|a| format!("- {}", ui::escape_markdown(a))).collect();
    let markdown = format!(
        "# {}\n\n## Stages\n\n{}\n\n## Aliases\n\n{}",
        ui::escape_markdown(text(&d, "title")),
        if stages.is_empty() { "None reported.".into() } else { stages.join("\n") },
        if aliases.is_empty() { "None".into() } else { aliases.join("\n") },
    );
    let rows = [
        ("Status", kit::title_case(text(&d, "state"))),
        ("Environment", show(&d["environment"])),
        ("Branch", show(&d["branch"])),
        ("Commit", show(&d["commit"])),
        ("Started by", show(&raw["deployment_trigger"]["type"])),
        ("Functions", show(&raw["uses_functions"])),
        ("Skipped", if raw["is_skipped"] == true { format!("Yes. {}", show(&raw["skip_reason"])) } else { String::new() }),
        ("Created", stamp(text(&d, "created"))),
        ("ID", show(&d["id"])),
    ];
    Page::new("Deployment", kit::detail(&markdown, &rows, actions))
}

fn draw_logs(screen: &Value, view: &mut View) -> Page {
    let lines = array(&screen["rows"]);
    let all = lines.iter().map(|l| text(l, "line")).collect::<Vec<_>>().join("\n");
    let actions = vec![copy(view, "Copy Log", &all, "Log copied"), refresh(view)];
    let markdown = if lines.is_empty() { "Cloudflare has no log for this deployment.".into() } else { kit::code(&all, 300_000) };
    Page::new("Build Log", kit::detail(&markdown, &[], actions))
}

fn draw_domains(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|d| {
            let (name, state) = (text(d, "name"), text(d, "status"));
            let actions = vec![
                view.action("Open Domain", "open", https(name)),
                copy(view, "Copy URL", &https(name), "URL copied"),
                again.clone(),
            ];
            Row { id: name, title: name, accessories: vec![tag(kit::title_case(state), state_color(state))], actions, ..Row::default() }.build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Custom Domains", "This project only has its pages.dev address.", &[again]));
    }
    Page::new(format!("Domains of {}", text(screen, "item")), kit::list(children, json!({})))
}

fn worker_url(account: &str, name: &str) -> String {
    format!("{DASH}/{}/workers/services/view/{}/production", enc(account), enc(name))
}

fn words(value: &Value) -> String {
    array(value).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}

fn draw_workers(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let sort = text(screen, "sort");
    let mut sorted = screen.clone();
    for section in sorted["rows"].as_array_mut().into_iter().flatten() {
        if let Some(rows) = section["rows"].as_array_mut() {
            let field = match sort.split('-').next() { Some("created") => "created_on", Some("name") => "id", _ => "modified_on" };
            rows.sort_by_key(|w| text(w, field).to_lowercase());
            if sort.ends_with("-desc") {
                rows.reverse();
            }
        }
    }
    let empty = ui::empty("List.EmptyView", "No Workers", "This token sees no Workers.", std::slice::from_ref(&again));
    let any = array(&screen["rows"]).iter().any(|s| !array(&s["rows"]).is_empty());
    let children = sections(&sorted, empty, |account, w| {
        let name = text(w, "id");
        let url = worker_url(account, name);
        let to = |screen: &str| json!({"name": screen, "account": account, "item": name});
        let actions = vec![
            view.action("Show Versions", "push", to("versions")),
            view.action("Show Deployments", "push", to("worker-deployments")),
            view.action("Open on Cloudflare", "open", url.as_str()),
            copy(view, "Copy Worker Name", name, "Name copied"),
            copy(view, "Copy Cloudflare URL", &url, "URL copied"),
            again.clone(),
        ];
        let mut item = Row { id: &format!("{account}/{name}"), title: name, accessories: vec![note(stamp(text(w, "modified_on")))], actions, ..Row::default() }.build();
        aside(&mut item, "", &[
            ("Name", name.into()),
            ("Changed", stamp(text(w, "modified_on"))),
            ("Created", stamp(text(w, "created_on"))),
            ("Compatibility date", show(&w["compatibility_date"])),
            ("Compatibility flags", words(&w["compatibility_flags"])),
            ("Handlers", words(&w["handlers"])),
            ("Usage model", show(&w["usage_model"])),
            ("Logpush", show(&w["logpush"])),
            ("Placement", show(&w["placement"]["mode"])),
            ("Placement status", show(&w["placement"]["status"])),
            ("Modules", show(&w["has_modules"])),
            ("Assets", show(&w["has_assets"])),
        ]);
        item
    });
    let dropdown = kit::choice(view, "Sort By", "sort", sort, false, &[
        ("modified-desc", "Changed Last"),
        ("modified-asc", "Changed First"),
        ("created-desc", "Newest"),
        ("created-asc", "Oldest"),
        ("name-asc", "Name, A to Z"),
        ("name-desc", "Name, Z to A"),
    ]);
    Page::new("Workers", kit::list(children, json!({"isShowingDetail": any, "searchBarAccessory": dropdown, "searchBarPlaceholder": "Search Workers"})))
}

fn version_name(v: &Value) -> String {
    match v["number"].as_u64() {
        Some(number) => format!("Version {number}"),
        None => format!("Version {}", text(v, "id").chars().take(8).collect::<String>()),
    }
}

fn draw_versions(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let rows = array(&screen["rows"]);
    let mut children: Vec<Value> = rows
        .iter()
        .enumerate()
        .map(|(index, v)| {
            let to = |previous: &Value| json!({"name": "version", "account": screen["account"], "item": screen["item"], "id": v["id"], "previous": previous});
            let mut actions = vec![view.action("Inspect Version", "push", to(&Value::Null))];
            if let Some(before) = rows.get(index + 1) {
                actions.push(view.action("Compare With Previous", "push", to(&before["id"])));
            }
            actions.push(copy(view, "Copy Version ID", text(v, "id"), "ID copied"));
            actions.push(again.clone());
            let about = &v["metadata"];
            let at = if text(about, "modified_on").is_empty() { text(about, "created_on") } else { text(about, "modified_on") };
            Row {
                id: text(v, "id"),
                title: &version_name(v),
                subtitle: text(about, "author_email"),
                accessories: vec![note(show(&about["source"])), note(stamp(at))],
                keywords: vec![text(v, "id").into()],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Versions", "Cloudflare returned no versions of this Worker.", &[again]));
    }
    Page::new(format!("Versions of {}", text(screen, "item")), kit::list(children, json!({})))
}

/// `NAME: type (resource)` for each binding, whichever shape Cloudflare chose.
fn bindings(raw: &Value) -> Vec<String> {
    let one = |name: &str, b: &Value| {
        let resource = ["namespace_id", "database_id", "bucket_name", "service", "queue_name", "dataset", "id"].iter().map(|k| text(b, k)).find(|v| !v.is_empty());
        let name = if text(b, "name").is_empty() { name } else { text(b, "name") };
        let kind = if text(b, "type").is_empty() { "unknown" } else { text(b, "type") };
        // Plain text bindings carry their value; it is left out because it can be a secret.
        format!("{name}: {kind}{}", resource.map(|r| format!(" ({r})")).unwrap_or_default())
    };
    match raw {
        Value::Array(list) => list.iter().map(|b| one("unnamed", b)).collect(),
        Value::Object(map) => map.iter().map(|(name, b)| one(name, b)).collect(),
        _ => vec![],
    }
}

fn exports(raw: &Value) -> Vec<String> {
    raw.as_object().into_iter().flatten().map(|(name, e)| format!("{name}: {}", if text(e, "type").is_empty() { "unknown" } else { text(e, "type") })).collect()
}

fn bullets(lines: &[String]) -> String {
    if lines.is_empty() { "None".into() } else { lines.iter().map(|l| format!("- {}", ui::escape_markdown(l))).collect::<Vec<_>>().join("\n") }
}

/// What is new and what is gone between two sets of lines.
fn changes(now: &[String], before: &[String]) -> String {
    let (now, before): (BTreeSet<_>, BTreeSet<_>) = (now.iter().collect(), before.iter().collect());
    let added = now.difference(&before).map(|l| format!("- Added: {}", ui::escape_markdown(l)));
    let removed = before.difference(&now).map(|l| format!("- Removed: {}", ui::escape_markdown(l)));
    let lines: Vec<String> = added.chain(removed).collect();
    if lines.is_empty() { "No changes".into() } else { lines.join("\n") }
}

fn strings(value: &Value) -> Vec<String> {
    array(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn draw_version(screen: &Value, view: &mut View) -> Page {
    let (v, before) = (&screen["version"], &screen["before"]);
    let (parts, runtime) = (&v["resources"], &v["resources"]["script_runtime"]);
    let mut handlers = strings(&parts["script"]["handlers"]);
    for named in array(&parts["script"]["named_handlers"]) {
        handlers.extend(strings(&named["handlers"]).iter().map(|h| format!("{}.{h}", text(named, "name"))));
    }
    let head = format!("# {}, {}", ui::escape_markdown(text(screen, "item")), version_name(v));
    let compare = before.is_object();
    let markdown = if compare {
        let (old, then) = (&before["resources"], &before["resources"]["script_runtime"]);
        let row = |name: &str, now: &Value, was: &Value| {
            let word = |v: &Value| if show(v).is_empty() { "default".into() } else { ui::escape_markdown(&show(v)) };
            let (now, was) = (word(now), word(was));
            if now == was { format!("- {name}: {now}") } else { format!("- {name}: {was} → {now}") }
        };
        format!(
            "{head}\n\nCompared with {}.\n\n{}\n{}\n{}\n\n## Bindings\n\n{}\n\n## Exports\n\n{}\n\n## Compatibility Flags\n\n{}",
            version_name(before),
            row("Compatibility date", &runtime["compatibility_date"], &then["compatibility_date"]),
            row("CPU limit (ms)", &runtime["limits"]["cpu_ms"], &then["limits"]["cpu_ms"]),
            row("Usage model", &runtime["usage_model"], &then["usage_model"]),
            changes(&bindings(&parts["bindings"]), &bindings(&old["bindings"])),
            changes(&exports(&runtime["exports"]), &exports(&then["exports"])),
            changes(&strings(&runtime["compatibility_flags"]), &strings(&then["compatibility_flags"])),
        )
    } else {
        format!(
            "{head}\n\n## Handlers\n\n{}\n\n## Bindings\n\n{}\n\n## Exports\n\n{}",
            bullets(&handlers),
            bullets(&bindings(&parts["bindings"])),
            bullets(&exports(&runtime["exports"])),
        )
    };
    let actions = vec![
        copy(view, "Copy Version ID", text(v, "id"), "ID copied"),
        copy(view, "Copy as Markdown", &markdown, "Summary copied"),
        refresh(view),
    ];
    let rows = [
        ("Version ID", show(&v["id"])),
        ("Created", stamp(text(&v["metadata"], "created_on"))),
        ("Source", show(&v["metadata"]["source"])),
        ("Author", show(&v["metadata"]["author_email"])),
        ("Last deployed from", show(&parts["script"]["last_deployed_from"])),
        ("Compatibility date", show(&runtime["compatibility_date"])),
        ("Compatibility flags", words(&runtime["compatibility_flags"])),
        ("CPU limit", runtime["limits"]["cpu_ms"].as_u64().map(|ms| format!("{ms} ms")).unwrap_or_default()),
        ("Usage model", show(&runtime["usage_model"])),
    ];
    Page::new(if compare { "Compare Versions" } else { "Worker Version" }, kit::detail(&markdown, &rows, actions))
}

fn draw_members(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let empty = ui::empty("List.EmptyView", "No Members", "This token sees no account members.", std::slice::from_ref(&again));
    let children = sections(screen, empty, |account, m| {
        let (email, state) = (text(&m["user"], "email"), text(m, "status"));
        let roles: Vec<&str> = array(&m["roles"]).iter().map(|r| text(r, "name")).filter(|r| !r.is_empty()).collect();
        let name = format!("{} {}", text(&m["user"], "first_name"), text(&m["user"], "last_name"));
        let actions = vec![
            copy(view, "Copy Email", email, "Email copied"),
            view.action("Open on Cloudflare", "open", format!("{DASH}/{}/members", enc(account))),
            again.clone(),
        ];
        Row {
            id: &format!("{account}/{email}"),
            title: email,
            subtitle: name.trim(),
            accessories: vec![note(roles.join(", ")), tag(kit::title_case(state), state_color(state))],
            actions,
            ..Row::default()
        }
        .build()
    });
    Page::new("Members", kit::list(children, json!({"searchBarPlaceholder": "Search members"})))
}

fn draw_audit(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let wanted = text(screen, "result");
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .filter(|l| wanted.is_empty() || l["action"]["result"] == wanted)
        .take(300)
        .enumerate()
        .map(|(index, l)| {
            let (action, actor) = (&l["action"], &l["actor"]);
            let who = [text(actor, "email"), text(actor, "context"), text(actor, "type")].into_iter().find(|w| !w.is_empty()).unwrap_or("Unknown");
            let result = text(action, "result");
            let title = if text(action, "description").is_empty() { kit::title_case(text(action, "type")) } else { text(action, "description").into() };
            let mut actions = vec![copy(view, "Copy Log ID", text(l, "id"), "ID copied")];
            if !text(actor, "ip_address").is_empty() {
                actions.push(copy(view, "Copy IP Address", text(actor, "ip_address"), "IP address copied"));
            }
            actions.push(view.action("Open on Cloudflare", "open", format!("{DASH}/{}/audit-log", enc(text(&l["account"], "id")))));
            actions.push(again.clone());
            let mut item = Row {
                id: &format!("{index}-{}", text(l, "id")),
                title: &title,
                subtitle: who,
                icon: if result == "failure" { kit::icon("xmark", "red") } else { kit::icon("checkmark", "green") },
                accessories: vec![note(stamp(text(action, "time")))],
                keywords: vec![text(&l["resource"], "product").into(), text(&l["zone"], "name").into(), text(action, "type").into()],
                actions,
            }
            .build();
            aside(&mut item, "", &[
                ("Action", kit::title_case(text(action, "type"))),
                ("Result", kit::title_case(result)),
                ("Time", stamp(text(action, "time"))),
                ("Actor", who.into()),
                ("IP address", show(&actor["ip_address"])),
                ("Account", show(&l["account"]["name"])),
                ("Zone", show(&l["zone"]["name"])),
                ("Product", show(&l["resource"]["product"])),
                ("Resource type", show(&l["resource"]["type"])),
                ("Resource ID", show(&l["resource"]["id"])),
                ("Request", format!("{} {}", text(&l["raw"], "method"), text(&l["raw"], "uri")).trim().into()),
                ("Status code", show(&l["raw"]["status_code"])),
            ]);
            item
        })
        .collect();
    let any = !children.is_empty();
    if !any {
        children.push(ui::empty("List.EmptyView", "No Entries", "Nothing was logged in the last seven days.", &[again]));
    }
    let dropdown = kit::choice(view, "Result", "result", wanted, false, &[("", "All Results"), ("success", "Success"), ("failure", "Failure")]);
    Page::new("Audit Log, Last 7 Days", kit::list(children, json!({"isShowingDetail": any, "searchBarAccessory": dropdown})))
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    match text(screen, "name") {
        "pages" => draw_pages(screen, view),
        "page" => draw_page(screen, view),
        "deployment" => draw_deployment(screen, view),
        "logs" => draw_logs(screen, view),
        "domains" => draw_domains(screen, view),
        "workers" => draw_workers(screen, view),
        "versions" => draw_versions(screen, view),
        "version" => draw_version(screen, view),
        "members" => draw_members(screen, view),
        "audit" => draw_audit(screen, view),
        _ => draw_deployments(screen, view),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repositories_link_to_their_host() {
        let source = json!({"type": "gitlab", "config": {"owner": "a/б", "repo_name": "r"}});
        assert_eq!(repository(&source, "").as_deref(), Some("https://gitlab.com/a/%D0%B1/r"));
        assert_eq!(repository(&json!({"type": "github", "config": {"owner": "a", "repo_name": "r"}}), "abc").as_deref(), Some("https://github.com/a/r/tree/abc"));
        assert_eq!(repository(&json!({"type": "svn"}), ""), None);
    }

    #[test]
    fn versions_are_compared_by_content() {
        let list = |raw: Value| bindings(&raw);
        let now = list(json!([{"name": "KV", "type": "kv_namespace", "namespace_id": "n1"}, {"name": "S", "type": "plain_text", "text": "hunter2"}]));
        assert_eq!(now, ["KV: kv_namespace (n1)", "S: plain_text"]);
        let shown = changes(&now, &list(json!({"KV": {"type": "kv_namespace", "namespace_id": "n0"}})));
        assert!(shown.contains("Added: KV") && shown.contains("Removed: KV") && !shown.contains("hunter2"));
        assert_eq!(changes(&now, &now), "No changes");
    }

    #[test]
    fn stage_times_read_well() {
        assert_eq!(duration("", ""), "not started");
        assert_eq!(duration("2026-01-01T00:00:00Z", ""), "running");
        assert_eq!(duration("2026-01-01T00:00:00Z", "2026-01-01T00:01:05Z"), "1 min 5 s");
    }

    #[test]
    fn every_account_screen_draws_without_data() {
        for name in ["pages", "page", "page-deployments", "deployment", "logs", "domains", "workers", "versions", "version", "worker-deployments", "members", "audit", "deployments"] {
            draw(&json!({"name": name}), &mut View::default());
        }
    }
}
