use super::*;
use std::collections::HashSet;

const MAX_HISTORY: usize = 60;

fn title(port: Port) -> &'static str {
    match port {
        Port::Kagi => "Kagi Search",
        _ => "YouTube Search",
    }
}

fn store(port: Port) -> &'static str {
    match port {
        Port::Kagi => "kagi-search",
        _ => "youtube-search",
    }
}

fn history(data: &Value) -> Vec<String> {
    array(&data["history"])
        .iter()
        .filter_map(Value::as_str)
        .filter(|query| valid_query(query))
        .take(MAX_HISTORY)
        .map(str::to_owned)
        .collect()
}

async fn change_history(
    ctx: &ExtensionContext,
    port: Port,
    action: &str,
    query: &str,
) -> CoreResult {
    let query = query.to_owned();
    let action = action.to_owned();
    sdk::update_store(ctx, store(port), move |data| {
        let mut entries = history(data);
        match action.as_str() {
            "add" => {
                entries.retain(|entry| entry != &query);
                entries.insert(0, query);
            }
            "remove" => entries.retain(|entry| entry != &query),
            "clear" => entries.clear(),
            _ => {}
        }
        entries.truncate(MAX_HISTORY);
        data["history"] = json!(entries);
        Ok(())
    })
    .await
}

fn browser_url(port: Port, query: &str) -> Url {
    if port == Port::Kagi {
        query_url("https://kagi.com/search", "q", query)
    } else {
        query_url("https://www.youtube.com/results", "search_query", query)
    }
}

fn browser_target(port: Port, query: &str, prefs: &Value, direct: bool) -> Url {
    if direct {
        if let Some(target) = web::url(query) {
            return target;
        }
    }
    let mut target = browser_url(port, query);
    if port == Port::Kagi {
        let preference = text(prefs, "token").trim();
        if let Some(token) = session_token(preference) {
            target.query_pairs_mut().append_pair("token", &token);
        }
    }
    target
}

fn session_token(value: &str) -> Option<String> {
    if (1..=2048).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return Some(value.to_owned());
    }
    let url = web::url(value)?;
    if url.origin().ascii_serialization() != "https://kagi.com" {
        return None;
    }
    url.query_pairs().find_map(|(key, val)| {
        (key == "token"
            && !val.is_empty()
            && val.len() <= 2048
            && !val.chars().any(char::is_control))
        .then(|| val.into_owned())
    })
}

async fn suggestions(port: Port, query: &str) -> CoreResult {
    let target = if port == Port::Kagi {
        query_url("https://kagi.com/api/autosuggest", "q", query)
    } else {
        query_url(
            "https://suggestqueries.google.com/complete/search?hl=en-us&ds=yt&output=chrome",
            "q",
            query,
        )
    };
    let reply = web::request(target, None, None).await?;
    let items = reply[1].as_array().ok_or("Invalid suggestions reply")?;
    let rows: Vec<_> = items
        .iter()
        .take(30)
        .enumerate()
        .filter_map(|(index, value)| {
            let value = value.as_str().filter(|value| valid_query(value))?;
            if port == Port::YouTube && reply[4]["google:suggesttype"][index] == "NAVIGATION" {
                let url = web::url(value)?;
                let label = reply[2][index]
                    .as_str()
                    .filter(|s| valid_query(s))
                    .unwrap_or(value);
                return Some(json!({"query": label, "url": url.as_str()}));
            }
            Some(json!({"query": value}))
        })
        .collect();
    Ok(json!(rows))
}

fn markdown_text(text: &str) -> String {
    clipped(text, 20000)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('!', "\\!")
}

async fn api_action(
    state: &mut Value,
    query: &str,
    action: &str,
    key: &str,
) -> Result<bool, String> {
    if key.trim().is_empty() {
        return Err("Add your Kagi API key in Extension Settings".into());
    }
    let (url, scheme, body) = if action == "ask" {
        (
            "https://kagi.com/api/v0/fastgpt",
            "Bot",
            json!({"query":query,"web_search":true}),
        )
    } else {
        (
            "https://kagi.com/api/v1/search",
            "Bearer",
            json!({"query":query}),
        )
    };
    let entry = web::request(
        Url::parse(url).unwrap(),
        Some(&body),
        Some((scheme, key.trim())),
    )
    .await?;
    if entry
        .get("error")
        .is_some_and(|error| !error.is_null() && error.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err(
            "Kagi could not complete the request. Check your API access and credits.".into(),
        );
    }
    if action == "ask" {
        let output = text(&entry["data"], "output");
        if output.trim().is_empty() {
            return Err("No FastGPT answer was returned".into());
        }
        state["answer"] = entry["data"].clone();
        return Ok(true);
    }
    let results: Vec<_> = array(&entry["data"]["search"])
        .iter()
        .take(30)
        .filter(|item| !text(item, "title").is_empty() && web::url(text(item, "url")).is_some())
        .cloned()
        .collect();
    let found = !results.is_empty();
    state["results"] = json!(results);
    Ok(found)
}

pub async fn handle(
    port: Port,
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    let remember = port == Port::Kagi || prefs["rememberSearchHistory"] != false;
    if command == "searchSelectText" {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        ctx.host("host.window.visibility", json!({"visible":false}))
            .await?;
        // Beta.24 reads the focused app's selection. Give macOS time to activate the previous app.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let select_and_open = async {
            let selected = read_text(ctx, "host.selection.read", json!({"kind":"text"})).await;
            let selected = match selected {
                None if prefs["useClipboardFallback"] == true => clipboard(ctx).await,
                value => value,
            };
            let selected = selected
                .ok_or("Select text to search YouTube, or enable the clipboard fallback")?;
            if !valid_query(&selected) {
                return Err("Selected search text must be at most 1024 bytes".into());
            }
            open(ctx, browser_url(port, &selected).as_str()).await?;
            Ok::<_, String>(selected)
        };
        let selected = match select_and_open.await {
            Ok(selected) => selected,
            Err(error) => {
                let _ = ctx
                    .host("host.window.visibility", json!({"visible":true}))
                    .await;
                return Err(error);
            }
        };
        if remember {
            change_history(ctx, port, "add", &selected).await?;
        }
        return Ok(sdk::no_view("Opened YouTube Search"));
    }

    let act = text(route, "operation");
    let value = text(route, "value");
    let mut status = None;
    let mut search_text = None;
    match operation {
        SEARCH => search_text = Some(text(payload, "searchText").trim()),
        ACTION => match act {
            "open" | "first" => {
                let query = if act == "first" {
                    format!("{value} !")
                } else {
                    value.to_owned()
                };
                let reply = open_and_close(
                    ctx,
                    browser_target(port, &query, prefs, act == "open").as_str(),
                )
                .await?;
                if remember {
                    change_history(ctx, port, "add", value).await?;
                }
                return Ok(reply);
            }
            "open-url" => return open_and_close(ctx, value).await,
            "copy" => return copy(ctx, value).await,
            "settings" => return settings(ctx).await,
            "set-query" => search_text = Some(value),
            "remove" if remember => {
                change_history(ctx, port, "remove", value).await?;
            }
            "clear" if remember => {
                if !confirm_clear(ctx).await? {
                    return Ok(sdk::unchanged());
                }
                change_history(ctx, port, "clear", "").await?;
            }
            "search" | "ask" if port == Port::Kagi => {
                state["query"] = json!(value);
                state["suggestions"] = Value::Null;
                state["results"] = Value::Null;
                state["answer"] = Value::Null;
                match api_action(state, value, act, text(prefs, "apiKey")).await {
                    Ok(true) => {
                        change_history(ctx, port, "add", value).await?;
                    }
                    Ok(false) => status = Some("Kagi found no results".to_owned()),
                    Err(error) => status = Some(error),
                }
            }
            "back" => search_text = Some(value),
            _ => return Err("Unsupported search action".into()),
        },
        _ => {}
    }
    let refreshed = text(state, "query").to_owned();
    if let Some(query) = search_text.or((operation == REFRESH).then_some(refreshed.as_str())) {
        if !query.is_empty() && !valid_query(query) {
            return Err("Search text must be at most 1024 bytes and contain no NUL".into());
        }
        *state = json!({"query":query});
        if !query.is_empty() && web::url(query).is_none() {
            match suggestions(port, query).await {
                Ok(rows) => state["suggestions"] = rows,
                Err(_) => status = Some("Suggestions unavailable".to_owned()),
            }
        }
    }
    if state["answer"].is_object() {
        return Ok(render_answer(state));
    }
    let saved = if remember {
        history(&sdk::read_store(ctx, store(port)).await?)
    } else {
        vec![]
    };
    Ok(render(port, state, prefs, &saved, status.as_deref()))
}

fn render_answer(state: &mut Value) -> Value {
    let query = text(state, "query");
    let answer = &state["answer"];
    let response = text(answer, "output");
    let mut view = View::default();
    let mut actions = vec![
        view.action("Back to Search", "back", query),
        view.action("Copy Answer", "copy", response),
    ];
    for reference in array(&answer["references"]).iter().take(10) {
        if let Some(url) = web::url(text(reference, "url")) {
            let label = text(reference, "title");
            actions.push(view.action(
                &format!(
                    "Open Source: {}",
                    clipped(
                        if label.is_empty() {
                            url.as_str()
                        } else {
                            label
                        },
                        120
                    )
                ),
                "open-url",
                url.as_str(),
            ));
        }
    }
    let detail = node(
        "Detail",
        json!({"markdown":markdown_text(response),"actionIds":actions}),
        vec![],
    );
    view.finish(state, "Kagi FastGPT", detail)
}

fn query_row(
    view: &mut View,
    port: Port,
    prefs: &Value,
    index: usize,
    query: &str,
    from_history: bool,
    clear: Option<&String>,
) -> Value {
    let is_kagi = port == Port::Kagi;
    let has_key = !text(prefs, "apiKey").trim().is_empty();
    let fast = is_kagi && has_key && prefs["fastGptShortcut"] != false;
    let direct = web::url(query).is_some() || query.contains('!');
    let mut actions = Vec::new();
    if !direct && fast && query.ends_with('?') {
        actions.push(view.action("Ask FastGPT", "ask", query));
    } else if !direct && is_kagi && has_key && prefs["useApiForSearch"] != false {
        actions.push(view.action("Search with Kagi API", "search", query));
    }
    actions.push(view.action("Open in Browser", "open", query));
    if is_kagi {
        if !direct && fast && !query.ends_with('?') {
            actions.push(view.action("Ask FastGPT", "ask", query));
        }
        if !direct {
            actions.push(view.action("Open First Result", "first", query));
        }
        if !has_key {
            actions.push(view.action("Open Extension Settings", "settings", ""));
        }
    } else {
        let target = browser_target(port, query, prefs, true);
        actions.push(view.action("Copy URL to Clipboard", "copy", target.as_str()));
        actions.push(view.action("Copy Suggestion to Clipboard", "copy", query));
        actions.push(view.action("Set as Search Text", "set-query", query));
    }
    if from_history {
        actions.push(view.action("Remove from History", "remove", query));
    }
    actions.extend(clear.cloned());
    row(
        &format!("query-{index}"),
        query,
        if from_history { "History" } else { "" },
        actions,
    )
}

fn render(
    port: Port,
    state: &mut Value,
    prefs: &Value,
    saved: &[String],
    status: Option<&str>,
) -> Value {
    let query = text(state, "query");
    let mut view = View::default();
    let clear = (!saved.is_empty()).then(|| view.action("Clear All History", "clear", ""));
    let mut rows = Vec::new();
    if let Some(status) = status {
        rows.push(row("status", status, "", vec![]));
    }
    if let Some(results) = state["results"].as_array() {
        for (index, result) in results.iter().enumerate() {
            let url = text(result, "url");
            let actions = vec![
                view.action("Open in Browser", "open-url", url),
                view.action("Copy URL to Clipboard", "copy", url),
            ];
            rows.push(row(
                &format!("result-{index}"),
                &clipped(text(result, "title"), 250),
                &clipped(text(result, "snippet"), 350),
                actions,
            ));
        }
    }
    let mut seen = HashSet::new();
    let needle = query.to_lowercase();
    let history_rows = saved
        .iter()
        .filter(|item| item.to_lowercase().contains(&needle));
    for (phrase, from_history) in
        std::iter::once((query, false)).chain(history_rows.map(|s| (s.as_str(), true)))
    {
        if !phrase.is_empty() && seen.insert(phrase) {
            rows.push(query_row(
                &mut view,
                port,
                prefs,
                rows.len(),
                phrase,
                from_history,
                clear.as_ref(),
            ));
        }
    }
    for item in array(&state["suggestions"]) {
        let phrase = text(item, "query");
        if !seen.insert(phrase) {
            continue;
        }
        if let Some(url) = item["url"].as_str() {
            let actions = vec![
                view.action("Open in Browser", "open-url", url),
                view.action("Copy URL to Clipboard", "copy", url),
                view.action("Set as Search Text", "set-query", phrase),
            ];
            rows.push(row(
                &format!("navigation-{}", rows.len()),
                phrase,
                url,
                actions,
            ));
        } else {
            rows.push(query_row(
                &mut view,
                port,
                prefs,
                rows.len(),
                phrase,
                false,
                clear.as_ref(),
            ));
        }
    }
    let prompt = if port == Port::Kagi {
        "Search Kagi or enter a URL"
    } else {
        "Search YouTube or enter a URL"
    };
    let mut props = list_props(prompt, query);
    if let Some(clear) = clear {
        props["actionIds"] = json!([clear]);
    }
    if rows.is_empty() {
        let actions = if port == Port::Kagi {
            vec![view.action("Open Extension Settings", "settings", "")]
        } else {
            vec![]
        };
        rows.push(row("prompt", prompt, "", actions));
    }
    view.finish(state, title(port), node("List", props, rows))
}
