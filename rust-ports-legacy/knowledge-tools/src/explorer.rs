use crate::*;
use std::time::Duration;
use url::Url;

pub const COMMANDS: &[&str] = &[
    "explore-prompts",
    "explore-presets",
    "explore-quicklinks",
    "explore-themes",
    "explore-snippets",
];

fn catalog(cmd: &str) -> Result<(&'static str, &'static str), String> {
    match cmd {
        "explore-prompts" => Ok(("prompts", "Explore Prompts")),
        "explore-presets" => Ok(("presets", "Explore Presets")),
        "explore-quicklinks" => Ok(("quicklinks", "Explore Quicklinks")),
        "explore-themes" => Ok(("themes", "Explore Themes")),
        "explore-snippets" => Ok(("snippets", "Explore Snippets")),
        _ => Err("Unknown Raycast Explorer command".into()),
    }
}

async fn fetch(kind: &str) -> Result<Value, String> {
    const MAX_BYTES: usize = 6 * 1024 * 1024;
    let origin = "https://ray.so".to_owned();
    #[cfg(feature = "fixture-network")]
    let origin = std::env::var("TEZBAR_KNOWLEDGE_FIXTURE_ORIGIN")
        .ok()
        .filter(|value| {
            Url::parse(value).is_ok_and(|url| {
                url.scheme() == "http"
                    && matches!(url.host_str(), Some("127.0.0.1" | "::1" | "[::1]"))
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.username().is_empty()
                    && url.password().is_none()
            })
        })
        .unwrap_or(origin);
    let mut response = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(19))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Could not start catalog request")?
        .get(format!("{}/api/{kind}", origin.trim_end_matches('/')))
        .send()
        .await
        .map_err(|_| "Could not reach the Raycast Explorer catalog")?;
    if !response.status().is_success() {
        return Err(format!(
            "Raycast Explorer catalog returned HTTP {}",
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_BYTES as u64)
    {
        return Err("Raycast Explorer catalog is too large".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read catalog response")?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_BYTES {
            return Err("Raycast Explorer catalog is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid Raycast Explorer catalog response".into())
}

fn render_entries(kind: &str, data: &Value) -> Result<Vec<Value>, String> {
    let items = data.as_array().ok_or("Expected a catalog array")?;
    let flatten = |group: &str, item: &Value| -> Option<Value> {
        let name = text(item, if kind == "prompts" { "title" } else { "name" }).trim();
        if name.is_empty() || name.len() > 256 {
            return None;
        }
        let body = match kind {
            "prompts" => text(item, "prompt").to_owned(),
            "presets" => text(item, "instructions").to_owned(),
            "quicklinks" => text(item, "link").to_owned(),
            "snippets" => text(item, "text").to_owned(),
            "themes" => serde_json::to_string_pretty(&item["colors"]).unwrap_or_default(),
            _ => unreachable!(),
        };
        Some(json!({
            "name":name, "group":group, "description":text(item, "description"),
            "author":text(item, "author"), "body":body, "keyword":item["keyword"],
            "slug":text(item, if kind == "themes" { "slug" } else { "id" }),
        }))
    };
    if kind == "themes" {
        return Ok(items
            .iter()
            .filter_map(|item| flatten(text(item, "appearance"), item))
            .collect());
    }
    let mut entries = Vec::new();
    for group in items {
        let Some(list) = group[kind].as_array() else {
            continue;
        };
        entries.extend(
            list.iter()
                .filter_map(|item| flatten(text(group, "name"), item)),
        );
    }
    if !items.is_empty() && entries.is_empty() {
        return Err("Catalog returned no recognizable entries".into());
    }
    Ok(entries)
}

fn snippet_keywords(state: &Value, item: &Value) -> String {
    let preferences = &state["preferences"];
    let modifier =
        |key: &str, default: &'static str| match preferences[key].as_str().unwrap_or(default) {
            "none" => "",
            value => value,
        };
    let prefix = modifier("startModifier", "!");
    let suffix = modifier("endModifier", "none");
    let raw = item["keyword"].as_str().unwrap_or_default();
    raw.split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(|keyword| format!("{prefix}{keyword}{suffix}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn native_quicklink(body: &str) -> Option<String> {
    if body.len() > 8192 || body.chars().any(char::is_control) {
        return None;
    }
    let link = body
        .replace("{argument}", "{query}")
        .replace("{Query}", "{query}");
    let parseable = link.replace("{query}", "tezbarquery");
    let url = Url::parse(&parseable).ok()?;
    // The launcher supports one search argument type, represented by {query}.
    if parseable.contains(['{', '}'])
        || !matches!(url.scheme(), "https" | "http")
        || url.host().is_none()
        || url.username() != ""
        || url.password().is_some()
    {
        return None;
    }
    Some(link)
}

fn safe_markdown(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars().take(10_000) {
        if r#"\`*_{}[]<>()#+-.!|~>"#.contains(c) {
            escaped.push('\\');
        }
        if !c.is_control() || matches!(c, '\t' | '\n') {
            escaped.push(c);
        }
    }
    escaped
}

fn page_url(kind: &str, item: &Value) -> String {
    let mut url = Url::parse(&format!("https://ray.so/{kind}")).expect("constant catalog URL");
    let slug = text(item, "slug");
    if kind == "themes" && !slug.is_empty() {
        url.path_segments_mut()
            .expect("HTTPS path")
            .extend(slug.split('/'));
    }
    url.to_string()
}

fn detail(kind: &str, title: &str, state: &mut Value, item: &Value) -> Value {
    let name = text(item, "name");
    let body = text(item, "body");
    let mut view = View::default();
    let mut actions = vec![view.button("Back to Results", "back", Value::Null)];
    let mut parts: Vec<String> = [name, text(item, "description"), text(item, "author")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(safe_markdown)
        .collect();
    if kind == "snippets" {
        let keywords = snippet_keywords(state, item);
        if !keywords.is_empty() {
            parts.push(format!("Keyword: {}", safe_markdown(&keywords)));
        }
    }
    if !body.is_empty() {
        parts.push(safe_markdown(body));
        actions.push(view.button("Copy Content", "copy", json!(body)));
    }
    if kind == "quicklinks" {
        if let Some(link) = native_quicklink(body) {
            actions.insert(
                0,
                view.button(
                    "Add to Tezbar Quick Links",
                    "import",
                    json!({"name":name,"link":link}),
                ),
            );
        }
    }
    actions.push(view.button("Open on Ray.so", "open", json!(page_url(kind, item))));
    view.finish(
        state,
        title,
        node(
            "Detail",
            json!({"markdown":parts.join("\n\n"),"actionIds":actions}),
            vec![],
        ),
    )
}

fn render(title: &str, state: &mut Value) -> CoreResult {
    let query = text(state, "query");
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let entries = state["entries"]
        .as_array()
        .ok_or("Run the command again to load the catalog")?;
    let mut view = View::default();
    let mut rows = Vec::new();
    let offset = state["offset"].as_u64().unwrap_or_default() as usize;
    let page = entries.iter().enumerate().filter(|(_, item)| {
        let searchable = ["name", "group", "author", "description", "body", "keyword"]
            .map(|key| text(item, key))
            .join(" ")
            .to_lowercase();
        words.iter().all(|word| searchable.contains(word))
    });
    for (index, item) in page.skip(offset).take(81) {
        if rows.len() == 80 {
            let next = view.button("Next Page", "page", json!(offset + 80));
            rows.push(row("next", "Next Page", "", vec![next]));
            break;
        }
        let action = view.button("Show Details", "detail", json!(index));
        rows.push(row(
            &index.to_string(),
            text(item, "name"),
            text(item, "group"),
            vec![action],
        ));
    }
    if offset > 0 {
        let previous = view.button("Previous Page", "page", json!(offset.saturating_sub(80)));
        rows.insert(0, row("previous", "Previous Page", "", vec![previous]));
    }
    let root = list(
        "Search names, categories, authors, and content",
        query,
        rows,
        "No matching catalog entries",
    );
    Ok(view.finish(state, title, root))
}

pub async fn handle(
    ctx: &ExtensionContext,
    cmd: &str,
    op: &str,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let (kind, title) = catalog(cmd)?;
    if matches!(op, RUN | REFRESH) {
        state["entries"] = json!(render_entries(kind, &fetch(kind).await?)?);
        state["offset"] = Value::Null;
    }
    if op == SEARCH {
        state["offset"] = Value::Null;
    }
    match text(route, "verb") {
        "detail" => {
            let item = state["entries"]
                .get(route["value"].as_u64().ok_or("Invalid item")? as usize)
                .cloned()
                .ok_or("Catalog entry is no longer available")?;
            return Ok(detail(kind, title, state, &item));
        }
        "page" => state["offset"] = route["value"].clone(),
        "import" => {
            let status = ctx
                .host("host.quicklinks.create", route["value"].clone())
                .await?;
            return match text(&status, "status") {
                "created" => Ok(notice(sdk::unchanged(), "Quick Link added")),
                "cancelled" => Ok(sdk::unchanged()),
                _ => Err("Could not add the Quick Link".into()),
            };
        }
        _ => (),
    }
    render(title, state)
}
