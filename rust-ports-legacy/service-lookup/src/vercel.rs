use super::*;
use chrono::{Duration, Utc};

const API: &str = "https://api.vercel.com/";
const SITE: &str = "https://vercel.com/";
const STATUS: &str = "https://www.vercel-status.com/";
const GATEWAY: &str = "https://ai-gateway.vercel.sh/";
const DATASETS: &[(&str, &str)] = &[
    ("models", "Models"),
    ("labs", "Labs"),
    ("providers", "Providers"),
];

pub const COMMANDS: &[&str] = &[
    "search-projects",
    "search-deployments",
    "menu-bar-deployments",
    "search-components",
    "search-domains",
    "check-domain-availability",
    "open-latest-deployment",
    "search-ai-gateway-models",
    "search-ai-gateway-logs",
    "ai-gateway-leaderboard",
    "ai-gateway-playground",
    "service-status",
];

fn access_token(payload: &Value) -> Result<&str, String> {
    let token = pref(payload, "accessToken");
    if token.is_empty() {
        return Err("Set your Vercel access token in Tezbar preferences".into());
    }
    Ok(token)
}

async fn api(payload: &Value, path: &[&str], query: &[(&str, &str)]) -> CoreResult {
    let token = access_token(payload)?;
    let mut query = query.to_vec();
    let team = pref(payload, "teamId");
    if !team.is_empty() {
        query.push(("teamId", team));
    }
    web::get("Vercel", web::endpoint(API, path, &query)?, token).await
}

fn site_url(path: &[&str]) -> String {
    let mut url = Url::parse(SITE).expect("valid Vercel URL");
    url.path_segments_mut()
        .unwrap()
        .pop_if_empty()
        .extend(path.iter().copied());
    url.to_string()
}

fn domain(value: &str) -> Option<String> {
    let value = value.trim().trim_end_matches('.');
    let url::Host::Domain(host) = url::Host::parse(value).ok()? else {
        return None;
    };
    (host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }))
    .then_some(host)
}

fn deploy_id(entry: &Value) -> &str {
    entry["uid"]
        .as_str()
        .or_else(|| entry["id"].as_str())
        .unwrap_or_default()
}

fn deploy_site(entry: &Value) -> Option<String> {
    domain(text(entry, "url")).map(|host| format!("https://{host}/"))
}

fn deployment_url(entry: &Value, owner: &str) -> Option<String> {
    let id = deploy_id(entry);
    let id = id.strip_prefix("dpl_").unwrap_or(id);
    let name = text(entry, "name");
    (!owner.is_empty() && !id.is_empty() && !name.is_empty()).then(|| site_url(&[owner, name, id]))
}

async fn owner(payload: &Value) -> Result<String, String> {
    let configured = pref(payload, "ownerSlug");
    if !configured.is_empty() {
        return Ok(configured.to_owned());
    }
    let team = pref(payload, "teamId");
    let token = access_token(payload)?;
    let path = if team.is_empty() {
        vec!["v2", "user"]
    } else {
        vec!["v2", "teams", team]
    };
    let data = web::get("Vercel", web::endpoint(API, &path, &[])?, token).await?;
    let slug = if team.is_empty() {
        text(&data["user"], "username")
    } else {
        text(&data, "slug")
    };
    if slug.is_empty() {
        return Err("Could not resolve Vercel dashboard owner".into());
    }
    Ok(slug.to_owned())
}

async fn status(path: &str) -> CoreResult {
    web::get(
        "Vercel Status",
        web::endpoint(STATUS, &["api", "v2", path], &[])?,
        "",
    )
    .await
}

async fn deployments(payload: &Value, limit: usize) -> Result<Vec<Value>, String> {
    let limit = limit.to_string();
    let data = api(payload, &["v6", "deployments"], &[("limit", &limit)]).await?;
    Ok(array(&data["deployments"], "Invalid Vercel deployments response")?.to_vec())
}

async fn latest(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let entries = deployments(payload, 1).await?;
    let entry = entries.first().ok_or("No Vercel deployments found")?;
    let target = match pref(payload, "openTarget") {
        "deployUrl" => deploy_site(entry).ok_or("Deployment URL is unavailable")?,
        "" | "vercel" => deployment_url(entry, &owner(payload).await?)
            .ok_or("Deployment dashboard URL is unavailable")?,
        _ => return Err("Unknown deployment open target".into()),
    };
    effect(ctx, "open", &target).await?;
    Ok(sdk::no_view(""))
}

async fn menu(payload: &Value, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let mut children = vec![];
    let status_label = match status("summary.json").await {
        Ok(data) => data["status"]["description"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Status unavailable")
            .to_owned(),
        Err(_) => "Status unavailable".into(),
    };
    let mut add = |title: &str, target: &str| {
        let id = view.action(title, "open", json!(target));
        children.push(node(
            "MenuBarExtra.Item",
            json!({"title":title,"actionId":id}),
            vec![],
        ));
    };
    add(&status_label, STATUS);
    let limit = pref(payload, "maxDeployments")
        .parse::<usize>()
        .unwrap_or(10)
        .clamp(1, 25);
    if pref(payload, "accessToken").is_empty() {
        add(
            "Configure a Vercel access token to see deployments",
            "https://vercel.com/account/tokens",
        );
    } else {
        match deployments(payload, limit).await {
            Ok(entries) if entries.is_empty() => {
                add("No deployments", "https://vercel.com/dashboard")
            }
            Ok(entries) => {
                for entry in entries.iter().take(limit) {
                    if let Some(target) = deploy_site(entry) {
                        let title = [text(entry, "name"), deployment_state(entry)]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" | ");
                        add(&title, &target);
                    }
                }
            }
            Err(error) => add(&error, "https://vercel.com/dashboard"),
        }
    }
    Ok(view.finish(
        state,
        "Deploy & Status",
        node("MenuBarExtra", json!({"title":"Vercel"}), children),
    ))
}

fn deployment_state(entry: &Value) -> &str {
    entry["readyState"]
        .as_str()
        .or_else(|| entry["state"].as_str())
        .unwrap_or_default()
}

async fn availability(payload: &Value, state: &mut Value) -> CoreResult {
    let domain =
        domain(text(&payload["argumentValues"], "domain")).ok_or("Enter a valid domain name")?;
    let data = api(
        payload,
        &["v1", "registrar", "domains", &domain, "availability"],
        &[],
    )
    .await?;
    let available = data["available"]
        .as_bool()
        .ok_or("Invalid domain availability response")?;
    let title = if available {
        "Available"
    } else {
        "Not Available"
    };
    let view = View::default();
    let child = node(
        "List.EmptyView",
        json!({"title":title,"description":domain}),
        vec![],
    );
    Ok(view.finish(
        state,
        "Check Domain Availability",
        node(
            "List",
            json!({"searchBarPlaceholder":"Domain availability"}),
            vec![child],
        ),
    ))
}

async fn logs(payload: &Value, slug: &str) -> CoreResult {
    let token = access_token(payload)?;
    let mut owner_id = pref(payload, "teamId").to_owned();
    if owner_id.is_empty() {
        let user = api(payload, &["v2", "user"], &[]).await?;
        owner_id = user["user"]["id"]
            .as_str()
            .or_else(|| user["user"]["uid"].as_str())
            .ok_or("Could not resolve Vercel log owner")?
            .to_owned();
    }
    let now = Utc::now();
    let start = (now - Duration::hours(12))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let end = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let url = web::endpoint(
        SITE,
        &["api", "ai", "gateway-inference-requests"],
        &[
            ("ownerId", &owner_id),
            ("startTime", &start),
            ("endTime", &end),
            ("limit", "100"),
            ("offset", "0"),
            ("sortBy", "timestamp"),
            ("sortDir", "DESC"),
        ],
    )?;
    let logs = web::get("Vercel AI Gateway logs", url, token).await?;
    Ok(json!({"items":array(&logs["data"], "Invalid AI Gateway logs response")?, "owner":slug}))
}

async fn load(command: &str, payload: &Value, dataset: &str) -> CoreResult {
    let items = match command {
        "search-projects" => {
            let slug = owner(payload).await?;
            let data = api(payload, &["v8", "projects"], &[("limit", "100")]).await?;
            return Ok(
                json!({"items":array(&data["projects"], "Invalid projects response")?, "owner":slug}),
            );
        }
        "search-deployments" => {
            let entries = deployments(payload, 100).await?;
            let slug = owner(payload).await.unwrap_or_default();
            return Ok(json!({"items":entries, "owner":slug}));
        }
        "search-components" => serde_json::from_str(include_str!("../vercast/components.json"))
            .map_err(|_| "Invalid Geist component index")?,
        "search-domains" => {
            let data = api(payload, &["v5", "domains"], &[("limit", "100")]).await?;
            let owner = owner(payload).await.unwrap_or_default();
            return Ok(
                json!({"items":array(&data["domains"], "Invalid domains response")?, "owner":owner}),
            );
        }
        "search-ai-gateway-models" => {
            let data = web::get(
                "AI Gateway",
                web::endpoint(GATEWAY, &["v1", "models"], &[])?,
                "",
            )
            .await?;
            json!(array(&data["data"], "Invalid AI Gateway catalog response")?)
        }
        "search-ai-gateway-logs" => {
            let slug = owner(payload).await.unwrap_or_default();
            return logs(payload, &slug).await;
        }
        "ai-gateway-leaderboard" => {
            let data = web::get(
                "AI Gateway leaderboard",
                web::endpoint(
                    SITE,
                    &["api", "ai", "leaderboard-export"],
                    &[("dataset", dataset)],
                )?,
                "",
            )
            .await?;
            let rows = array(&data["rows"], "Invalid AI Gateway leaderboard response")?;
            if dataset == "providers" {
                let mut rows: Vec<_> = rows
                    .iter()
                    .filter(|row| text(row, "ranked_by") == "Token Volume")
                    .collect();
                rows.sort_by_key(|row| row["rank"].as_u64().unwrap_or(u64::MAX));
                json!(rows)
            } else {
                let latest = rows
                    .iter()
                    .map(|row| text(row, "date"))
                    .max()
                    .unwrap_or_default();
                let mut rows: Vec<_> = rows
                    .iter()
                    .filter(|row| text(row, "date") == latest)
                    .collect();
                rows.sort_by(|a, b| {
                    b["share_percent"]
                        .as_f64()
                        .unwrap_or_default()
                        .total_cmp(&a["share_percent"].as_f64().unwrap_or_default())
                });
                json!(rows)
            }
        }
        "service-status" => {
            let (summary, history) = tokio::join!(status("summary.json"), status("incidents.json"));
            let summary = summary?;
            let mut items =
                vec![json!({"kind":"status","name":text(&summary["status"], "description")})];
            for (key, kind) in [
                ("components", "component"),
                ("incidents", "incident"),
                ("scheduled_maintenances", "maintenance"),
            ] {
                for entry in summary[key].as_array().into_iter().flatten() {
                    let mut entry = entry.clone();
                    entry["kind"] = json!(kind);
                    items.push(entry);
                }
            }
            let mut warning = String::new();
            match history {
                Ok(history) => {
                    let active: std::collections::HashSet<_> = items
                        .iter()
                        .filter(|entry| text(entry, "kind") == "incident")
                        .map(|entry| text(entry, "id").to_owned())
                        .collect();
                    for entry in history["incidents"].as_array().into_iter().flatten() {
                        if !active.contains(text(entry, "id")) {
                            let mut entry = entry.clone();
                            entry["kind"] = json!("history");
                            items.push(entry);
                        }
                    }
                }
                Err(error) => warning = error,
            }
            return Ok(json!({"items":items,"warning":warning}));
        }
        _ => return Err("Unknown Vercel list command".into()),
    };
    Ok(json!({"items":items}))
}

fn model_url(id: &str) -> String {
    site_url(&["ai-gateway", "models", id.rsplit('/').next().unwrap_or(id)])
}

fn row_content(
    command: &str,
    entry: &Value,
    owner: &str,
    dataset: &str,
) -> Option<(String, String, String)> {
    let name = text(entry, "name");
    let id = text(entry, "id");
    let content = match command {
        "search-projects" => (
            name.to_owned(),
            text(entry, "framework").to_owned(),
            site_url(&[owner, name]),
        ),
        "search-deployments" => (
            name.to_owned(),
            deployment_state(entry).to_owned(),
            deployment_url(entry, owner).or_else(|| deploy_site(entry))?,
        ),
        "search-components" => (
            text(entry, "title").to_owned(),
            text(entry, "category").to_owned(),
            format!("{SITE}geist/{}", text(entry, "path")),
        ),
        "search-domains" => {
            let target = if owner.is_empty() {
                site_url(&["dashboard", "domains"])
            } else {
                site_url(&[owner, "~", "domains", name])
            };
            (name.to_owned(), text(entry, "registrar").to_owned(), target)
        }
        "search-ai-gateway-models" => (
            if name.is_empty() { id } else { name }.to_owned(),
            id.to_owned(),
            model_url(id),
        ),
        "search-ai-gateway-logs" => {
            let model = entry["aiGatewayModelId"]
                .as_str()
                .or_else(|| entry["aiModel"].as_str())
                .unwrap_or_default();
            let target = if owner.is_empty() {
                site_url(&["ai-gateway"])
            } else {
                site_url(&[owner, "~", "ai-gateway"])
            };
            (
                model.to_owned(),
                format!(
                    "HTTP {} | {} | {}",
                    entry["httpStatus"].as_u64().unwrap_or_default(),
                    text(entry, "aiProvider"),
                    text(entry, "timestamp")
                ),
                target,
            )
        }
        "ai-gateway-leaderboard" => {
            let label = entry["name"]
                .as_str()
                .or_else(|| entry["display_name"].as_str())
                .or_else(|| entry["slug"].as_str())
                .or_else(|| entry["provider"].as_str())
                .unwrap_or_default();
            let metrics = if dataset == "providers" {
                format!("Rank {}", entry["rank"])
            } else {
                format!(
                    "{:.2}% share | {}",
                    entry["share_percent"].as_f64().unwrap_or_default(),
                    text(entry, "date")
                )
            };
            (
                label.to_owned(),
                metrics,
                site_url(&["ai-gateway", "leaderboards", dataset]),
            )
        }
        "service-status" => {
            let kind = text(entry, "kind");
            let target = if matches!(kind, "incident" | "history" | "maintenance") && !id.is_empty()
            {
                format!("{STATUS}incidents/{}", sdk::encode_component(id))
            } else {
                STATUS.to_owned()
            };
            (
                name.to_owned(),
                text(entry, "status").replace('_', " "),
                target,
            )
        }
        _ => return None,
    };
    (!content.0.is_empty()).then_some(content)
}

fn render(command: &str, title: &str, state: &mut Value) -> CoreResult {
    let query = text(state, "query");
    let data = &state["data"];
    let owner = text(data, "owner");
    let dataset = state["dataset"].as_str().unwrap_or("models");
    let mut view = View::default();
    let mut props = list_props("Filter results...", query, true);
    let refresh = view.action("Refresh", "reload", Value::Null);
    props["actionIds"] = json!([refresh]);
    if command == "ai-gateway-leaderboard" {
        let change = view.bind("dataset", Value::Null);
        props["searchBarAccessory"] = dropdown(&change, "Leaderboard", dataset, DATASETS);
    }
    let filter = query.to_lowercase();
    let mut rows = vec![];
    for (index, entry) in data["items"].as_array().into_iter().flatten().enumerate() {
        let Some((name, subtitle, target)) = row_content(command, entry, owner, dataset) else {
            continue;
        };
        if !filter.is_empty()
            && !name.to_lowercase().contains(&filter)
            && !subtitle.to_lowercase().contains(&filter)
        {
            continue;
        }
        let mut actions = view.links(&target);
        let detail = match command {
            "search-ai-gateway-models" => Some(format!(
                "{}\n\n**Model ID** {}\n\n**Input price** {}\n\n**Output price** {}",
                markdown_text(text(entry, "description")),
                markdown_text(text(entry, "id")),
                entry["pricing"]["input"],
                entry["pricing"]["output"]
            )),
            "service-status"
                if matches!(text(entry, "kind"), "incident" | "history" | "maintenance") =>
            {
                Some(
                    entry["incident_updates"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(20)
                        .map(|update| {
                            format!(
                                "**{}**\n\n{}",
                                markdown_text(text(update, "created_at")),
                                markdown_text(text(update, "body"))
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                )
            }
            _ => None,
        };
        if let Some(markdown) = detail {
            actions.insert(
                0,
                view.action(
                    "Show Details",
                    "detail",
                    json!({"name":name,"body":markdown,"url":target}),
                ),
            );
        }
        if command == "search-ai-gateway-models" {
            actions.push(view.action("Copy Model ID", "copy", entry["id"].clone()));
        }
        if command == "search-deployments" {
            if let Some(url) = deploy_site(entry).filter(|url| url != &target) {
                actions.push(view.action("Open Deploy URL", "open", json!(url)));
            }
        }
        rows.push(row(&format!("r{index}"), &name, &subtitle, &actions));
    }
    if !text(data, "warning").is_empty() {
        rows.push(row("warning", text(data, "warning"), "", &[]));
    }
    Ok(view.finish(state, title, list(props, rows, "No matching results")))
}

fn playground(state: &mut Value, payload: &Value) -> CoreResult {
    let mut view = View::default();
    let title = "AI Gateway Playground";
    if pref(payload, "aiGatewayApiKey").is_empty() {
        let action = view.action(
            "Open AI Gateway",
            "open",
            json!("https://vercel.com/ai-gateway"),
        );
        return Ok(view.finish(
            state,
            title,
            list(
                json!({"actionIds":[action]}),
                vec![],
                "Set your AI Gateway inference key in Tezbar preferences",
            ),
        ));
    }
    let submit = view.action_kind("Generate Response", "submit", Value::Null, "submit-form");
    let fields = vec![
        node(
            "Form.TextField",
            json!({"id":"model","title":"Model ID","placeholder":"provider/model",
            "defaultValue":text(state,"model"),"required":true}),
            vec![],
        ),
        node(
            "Form.TextArea",
            json!({"id":"prompt","title":"Prompt","defaultValue":text(state,"prompt"),"required":true}),
            vec![],
        ),
        node(
            "Form.Description",
            json!({"title":"Usage","text":"Submitting sends the prompt to Vercel AI Gateway and uses your account's inference quota."}),
            vec![],
        ),
    ];
    Ok(view.finish(
        state,
        title,
        node(
            "Form",
            json!({"submitActionId":submit,"actionIds":[submit]}),
            fields,
        ),
    ))
}

async fn complete(state: &mut Value, payload: &Value) -> CoreResult {
    let key = pref(payload, "aiGatewayApiKey");
    if key.is_empty() {
        return Err("Set your AI Gateway inference key in Tezbar preferences".into());
    }
    let values = &payload["formValues"];
    let model = text(values, "model").trim();
    let prompt = text(values, "prompt").trim();
    let valid_model = model.split_once('/').is_some_and(|(provider, name)| {
        !provider.is_empty()
            && !name.is_empty()
            && !name.contains('/')
            && model.len() <= 180
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._:/".contains(&b))
    });
    if !valid_model || prompt.is_empty() || prompt.len() > 16_000 {
        return Err("Enter a provider/model ID and a prompt of up to 16,000 bytes".into());
    }
    let url = web::endpoint(GATEWAY, &["v1", "chat", "completions"], &[])?;
    let data = web::request("AI Gateway", url, key, "", Some(json!({
        "model":model, "messages":[{"role":"user","content":prompt}], "max_tokens":1024, "stream":false,
    }))).await?;
    let response: String = data["choices"]
        .get(0)
        .and_then(|choice| choice["message"]["content"].as_str())
        .filter(|s| !s.is_empty())
        .ok_or("AI Gateway did not return a text response")?
        .chars()
        .take(20_000)
        .collect();
    state["prompt"] = json!(prompt);
    state["model"] = json!(model);
    let mut view = View::default();
    let mut actions = view.links(&model_url(model));
    actions.insert(0, view.action("Copy Response", "copy", json!(response)));
    let back = view.action("Edit Prompt", "edit", Value::Null);
    actions.push(back.clone());
    let root = node(
        "Detail",
        json!({"markdown":markdown_text(&response),"actionIds":actions,"backActionId":back}),
        vec![],
    );
    Ok(view.finish(state, "AI Gateway Response", root))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    verb: &str,
    value: &Value,
) -> CoreResult {
    match command {
        "open-latest-deployment" => {
            return if operation == RUN {
                latest(ctx, payload).await
            } else {
                Ok(sdk::unchanged())
            }
        }
        "menu-bar-deployments" => {
            return if matches!(operation, RUN | REFRESH) {
                menu(payload, state).await
            } else {
                Ok(sdk::unchanged())
            }
        }
        "check-domain-availability" => {
            return if matches!(operation, RUN | REFRESH) {
                availability(payload, state).await
            } else {
                Ok(sdk::unchanged())
            }
        }
        "ai-gateway-playground" => {
            return match verb {
                "submit" => complete(state, payload).await,
                "edit" => playground(state, payload),
                _ if operation == RUN => playground(state, payload),
                _ => Ok(sdk::unchanged()),
            }
        }
        _ => {}
    };
    let title = match command {
        "search-projects" => "Search Projects",
        "search-deployments" => "Search Deployments",
        "search-components" => "Search Components",
        "search-domains" => "Search Domains",
        "search-ai-gateway-models" => "Search AI Gateway Models",
        "search-ai-gateway-logs" => "Search AI Gateway Logs",
        "ai-gateway-leaderboard" => "AI Gateway Leaderboard",
        "service-status" => "Service Status",
        _ => return Err("Unknown Vercel command".into()),
    };
    if verb == "detail" {
        let mut view = View::default();
        let mut actions = view.links(text(value, "url"));
        let back = view.action("Back", "back", Value::Null);
        actions.push(back.clone());
        let markdown = format!(
            "# {}\n\n{}",
            markdown_text(text(value, "name")),
            text(value, "body")
        );
        return Ok(view.finish(
            state,
            title,
            node(
                "Detail",
                json!({"markdown":markdown,"backActionId":back,"actionIds":actions}),
                vec![],
            ),
        ));
    }
    if operation == SEARCH {
        state["query"] = payload["searchText"].clone();
    }
    if verb == "dataset" {
        let dataset = text(&payload["formValues"], "value");
        if !DATASETS.iter().any(|(value, _)| *value == dataset) {
            return Err("Unknown leaderboard".into());
        }
        state["dataset"] = json!(dataset);
    }
    if matches!(operation, RUN | REFRESH) || matches!(verb, "reload" | "dataset") {
        let dataset = state["dataset"].as_str().unwrap_or("models");
        state["data"] = load(command, payload, dataset).await?;
    }
    render(command, title, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_and_deployment_urls() {
        assert_eq!(domain("Demo.Example.").as_deref(), Some("demo.example"));
        for name in [
            "127.0.0.1",
            "a..example",
            "x.example/a",
            "http://a.example",
            "a.example:80",
            "-a.example",
        ] {
            assert!(domain(name).is_none(), "{name}");
        }
        let deployment = json!({"uid":"dpl_abc","name":"demo","url":"demo.vercel.app"});
        assert_eq!(
            deployment_url(&deployment, "my-team").as_deref(),
            Some("https://vercel.com/my-team/demo/abc")
        );
        assert_eq!(
            deploy_site(&deployment).as_deref(),
            Some("https://demo.vercel.app/")
        );
    }
}
