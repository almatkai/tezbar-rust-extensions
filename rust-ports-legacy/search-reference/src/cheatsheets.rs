use super::*;

const PAGE: usize = 70;
const FIXTURE: &str = "TEZBAR_CHEATSHEETS_FIXTURE_ORIGIN";

async fn catalog() -> CoreResult {
    let url = web::endpoint(
        FIXTURE,
        "https://api.github.com/",
        "/repos/rstacruz/cheatsheets/git/trees/master",
    )?;
    let response = web::json(url, None).await?;
    let tree = response["tree"]
        .as_array()
        .ok_or("Invalid Devhints catalog")?;
    let mut slugs = Vec::new();
    for entry in tree {
        let Some(slug) = text(entry, "path").strip_suffix(".md") else {
            continue;
        };
        if entry["type"] == "blob"
            && !matches!(slug, "CONTRIBUTING" | "README" | "index" | "index@2016")
            && !slug.is_empty()
            && slug.len() < 160
            && slug
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.+@".contains(&b))
            && !matches!(slug, "." | "..")
        {
            slugs.push(slug);
        }
    }
    slugs.sort_unstable();
    slugs.dedup();
    Ok(json!(slugs))
}

fn browser_url(slug: &str) -> String {
    format!("https://devhints.io/{}", sdk::encode_component(slug))
}

fn markdown(slug: &str, body: &str) -> String {
    let body = body.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut lines: Vec<&str> = body.lines().collect();
    if lines.first() == Some(&"---") {
        if let Some(end) = lines.iter().skip(1).position(|line| *line == "---") {
            lines.drain(..end + 2);
        }
    }
    let title = slug
        .split('-')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = format!("# {title}\n\n");
    let mut fence: Option<(char, usize)> = None;
    let mut in_table = false;
    for line in lines.into_iter().chain([""]) {
        let trimmed = line.trim();
        let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let marker = marker
            .map(|c| (c, trimmed.chars().take_while(|x| *x == c).count()))
            .filter(|(_, n)| *n >= 3);
        let table = fence.is_none() && trimmed.starts_with('|') && trimmed.ends_with('|');
        if table != in_table {
            out.push_str("```\n");
            in_table = table;
        }
        if fence.is_none()
            && ((trimmed.starts_with("{:") && trimmed.ends_with('}'))
                || (trimmed.starts_with("{%") && trimmed.ends_with("%}")))
        {
            continue;
        }
        match (fence, marker) {
            (None, Some(m)) => fence = Some(m),
            (Some((a, n)), Some((b, m))) if a == b && m >= n && trimmed.len() == m => fence = None,
            _ => {}
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub async fn handle(
    operation: &str,
    payload: &Value,
    state: &mut Value,
    (act, value): Action,
    ctx: &ExtensionContext,
) -> CoreResult {
    match operation {
        RUN => state["catalog"] = catalog().await?,
        SEARCH => {
            if state["sheet"].is_string() {
                return Ok(sdk::unchanged());
            }
            state["query"] = payload["searchText"].clone();
            state["page"] = json!(0);
        }
        _ => match act.as_str() {
            "open" | "copy" => return effect(ctx, &act, &value).await,
            "read" => {
                let url = web::endpoint(
                    FIXTURE,
                    "https://raw.githubusercontent.com/",
                    &format!(
                        "/rstacruz/cheatsheets/master/{}.md",
                        sdk::encode_component(&value)
                    ),
                )?;
                state["body"] = json!(markdown(&value, &web::get(url, None).await?));
                state["sheet"] = json!(value);
            }
            "back" => {
                state["sheet"] = Value::Null;
                state["body"] = Value::Null;
            }
            "page" => state["page"] = json!(value.parse::<usize>().map_err(|_| "Invalid page")?),
            _ => return Err("Unsupported Cheatsheets action".into()),
        },
    }
    let mut view = View::default();
    if let Some(slug) = state["sheet"].as_str() {
        view.action("Open in Browser", "open", &browser_url(slug));
        let back = view.action("Back to Cheatsheets", "back", "");
        let title = format!("Cheatsheet: {slug}");
        let root = node(
            "Detail",
            json!({"markdown":state["body"],"backActionId":back}),
            vec![],
        );
        return Ok(view.finish(state, &title, root));
    }
    let query = text(state, "query");
    let search = query.trim().to_lowercase();
    let page = state["page"].as_u64().unwrap_or(0) as usize;
    let matches: Vec<_> = strings(&state["catalog"])
        .into_iter()
        .filter(|slug| {
            slug.to_lowercase().contains(&search)
                || slug.replace('-', " ").to_lowercase().contains(&search)
        })
        .collect();
    let mut rows = vec![];
    for slug in matches.iter().skip(page * PAGE).take(PAGE) {
        let ids = vec![
            view.action("Open Cheatsheet", "read", slug),
            view.action("Open in Browser", "open", &browser_url(slug)),
        ];
        rows.push(row("List", slug, slug, "", ids));
    }
    if rows.is_empty() {
        rows.push(empty("List", "No matching cheatsheets"));
    }
    if page > 0 {
        let id = view.action("Previous Page", "page", &(page - 1).to_string());
        rows.push(row("List", "previous", "Previous Page", "", vec![id]));
    }
    if (page + 1) * PAGE < matches.len() {
        let id = view.action("Next Page", "page", &(page + 1).to_string());
        rows.push(row("List", "next", "Next Page", "", vec![id]));
    }
    let props = list_props("Search cheatsheets…", query);
    Ok(view.finish(state, "Cheatsheets", node("List", props, rows)))
}
