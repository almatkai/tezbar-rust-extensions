use super::*;
use serde::Deserialize;
use tokio::sync::Mutex as AsyncMutex;

pub const COMMANDS: &[&str] = &["index", "docset", "create-docset-link"];
const TITLE: &str = "Dash";
static ALFRED: AsyncMutex<()> = AsyncMutex::const_new(());

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Hit {
    #[serde(rename = "@uid", default)]
    uid: String,
    #[serde(rename = "@arg")]
    index: usize,
    title: String,
    #[serde(default)]
    subtitle: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Hits {
    #[serde(rename = "item", default)]
    items: Vec<Hit>,
}

#[derive(Debug, Deserialize)]
struct Envelope {
    items: Hits,
}

fn parse(xml: &str) -> Result<Vec<Hit>, String> {
    if xml.trim().is_empty() {
        return Ok(vec![]);
    }
    quick_xml::de::from_str::<Envelope>(xml)
        .map(|result| result.items)
        .or_else(|_| quick_xml::de::from_str::<Hits>(xml))
        .map(|hits| {
            hits.items
                .into_iter()
                .filter(|h| !h.uid.is_empty() && !h.title.is_empty())
                .collect()
        })
        .map_err(|_| "Dash returned unreadable workflow results".into())
}

async fn installed(ctx: &ExtensionContext) -> Result<Option<(PathBuf, String)>, String> {
    Ok(apps(ctx).await?.iter().find_map(|app| {
        let bundle = text(app, "bundleId");
        if !bundle.starts_with("com.kapeli.dash")
            || !bundle
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        {
            return None;
        }
        let resources = PathBuf::from(text(app, "path")).join("Contents/Resources");
        (resources.is_absolute() && resources.join("dashAlfredWorkflow").is_file())
            .then(|| (resources, bundle.to_owned()))
    }))
}

fn docsets(bundle: &str) -> Result<Vec<(String, String)>, String> {
    let home = home()?;
    let rel = format!("Library/Preferences/{bundle}.plist");
    for path in [
        home.join(&rel),
        home.join("Library/Containers")
            .join(bundle)
            .join("Data")
            .join(&rel),
    ] {
        if !path.is_file() {
            continue;
        }
        let plist = plist::Value::from_file(path).map_err(|e| e.to_string())?;
        let Some(entries) = plist
            .as_dictionary()
            .and_then(|d| d.get("docsets"))
            .and_then(plist::Value::as_array)
        else {
            continue;
        };
        let mut seen = HashSet::new();
        return Ok(entries
            .iter()
            .filter_map(|entry| {
                let entry = entry.as_dictionary()?;
                let field = |key| {
                    entry
                        .get(key)
                        .and_then(plist::Value::as_string)
                        .unwrap_or("")
                };
                let keyword = [
                    "keyword",
                    "effectiveKeyword",
                    "suggestedKeyword",
                    "pluginKeyword",
                    "docsetBundle",
                ]
                .into_iter()
                .map(field)
                .map(|s| s.trim().trim_end_matches(':'))
                .find(|s| !s.is_empty())?;
                if !valid_keyword(keyword) || !seen.insert(keyword.to_lowercase()) {
                    return None;
                }
                let title = field("docsetName");
                Some((
                    keyword.to_owned(),
                    if title.is_empty() { keyword } else { title }.to_owned(),
                ))
            })
            .collect());
    }
    Ok(vec![])
}

fn valid_keyword(keyword: &str) -> bool {
    !keyword.is_empty()
        && keyword.len() <= 256
        && !keyword.contains(':')
        && !keyword.chars().any(char::is_control)
}

async fn search(resources: &Path, query: &str) -> Result<Vec<Hit>, String> {
    let xml = process(
        resources.join("dashAlfredWorkflow"),
        &[query],
        Some(resources),
        5,
    )
    .await?;
    parse(&xml)
}

async fn quicklink(ctx: &ExtensionContext, keyword: &str) -> CoreResult {
    let link = format!("dash://{}:", sdk::encode_component(keyword));
    let result = ctx
        .host(
            "host.quicklinks.create",
            json!({"name":format!("Dash: {keyword}"),"link":link}),
        )
        .await?;
    match result["status"].as_str() {
        Some("cancelled") => Ok(sdk::unchanged()),
        Some("created") if result["quicklink"].is_object() => {
            Ok(sdk::no_view("Created Dash Quicklink"))
        }
        _ => Err("Quicklink creation was not acknowledged".into()),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if command != "index" && operation == RUN {
        let keyword = text(&state["arguments"], "docset")
            .trim()
            .trim_end_matches(':');
        if !valid_keyword(keyword) {
            return Err("Enter a valid Dash docset keyword".into());
        }
        if command == "create-docset-link" {
            return quicklink(ctx, keyword).await;
        }
        state["keyword"] = json!(keyword);
    }
    if text(route, "verb") == "quicklink" {
        dispatch.claim()?;
        return quicklink(ctx, text(route, "value")).await;
    }
    if text(route, "verb") == "scope" {
        state["keyword"] = route["value"].clone();
        state["query"] = json!("");
    }
    let mut view = View::default();
    let Some((resources, bundle)) = installed(ctx).await? else {
        if operation == ACTION {
            return Err("Dash is no longer installed".into());
        }
        let download = view.action("Get Dash", "open", "https://kapeli.com/dash");
        return Ok(view.list(
            TITLE,
            "Search documentation",
            vec![empty(
                "Dash is unavailable",
                "Install Dash to search its docsets.",
                vec![download],
            )],
            state,
        ));
    };

    if text(route, "verb") == "result" {
        let value = &route["value"];
        if value["resources"] != json!(resources) {
            return Err("Dash installation changed. Refresh the results.".into());
        }
        // Dash assigns callback slots globally. Serialize this worker's searches
        // and verify the slot immediately before handing the callback to LaunchServices.
        let _guard = ALFRED.lock().await;
        let current = search(&resources, text(value, "query")).await?;
        let Some(hit) = current.iter().find(|h| json!(h.index) == value["index"]) else {
            return Err("Dash result changed. Search again.".into());
        };
        if hit.uid != text(value, "uid")
            || hit.title != text(value, "title")
            || json!(hit.subtitle) != value["subtitle"]
        {
            return Err("Dash result changed. Search again.".into());
        }
        dispatch.claim()?;
        let target = format!("dash-workflow-callback://{}", hit.index);
        #[cfg(feature = "protocol-fixtures")]
        if fixture("enabled").is_some() {
            open(ctx, &target).await?;
            return Ok(sdk::no_view("Opened Dash result"));
        }
        process("/usr/bin/open", &["-g", &target], None, 5).await?;
        return Ok(sdk::no_view("Opened Dash result"));
    }

    let keyword = text(state, "keyword");
    let query = text(state, "query").trim();
    let mut rows = Vec::new();
    if keyword.is_empty() {
        let sets = docsets(&bundle)?;
        for (key, title) in sets
            .into_iter()
            .filter(|(key, title)| matches_query(query, &[key, title]))
            .take(100)
        {
            let select = view.action("Search Docset", "scope", key.clone());
            let link = view.action("Create Docset Quicklink", "quicklink", key.clone());
            rows.push(row(
                &format!("docset-{key}"),
                &title,
                &key,
                vec![select, link],
            ));
        }
    }
    if !query.is_empty() {
        let scoped = if keyword.is_empty() {
            query.to_owned()
        } else {
            format!("{keyword}:{query}")
        };
        let _guard = ALFRED.lock().await;
        match search(&resources, &scoped).await {
            Ok(hits) => {
                for hit in hits.into_iter().take(100) {
                    let action = view.action("Open in Dash", "result", json!({
                    "resources":resources,"query":scoped,"index":hit.index,"uid":hit.uid,"title":hit.title,"subtitle":hit.subtitle
                }));
                    rows.push(row(
                        &format!("result-{}-{}", hit.uid, hit.index),
                        &hit.title,
                        hit.subtitle.last().map(String::as_str).unwrap_or(""),
                        vec![action],
                    ));
                }
            }
            Err(error) => rows.push(empty("Dash search failed", &error, vec![])),
        }
        let target = format!("dash://{}", sdk::encode_component(&scoped));
        let open_search = view.action("Search in Dash", "open", target);
        rows.push(row(
            "search-in-dash",
            "Search in Dash",
            &scoped,
            vec![open_search],
        ));
    } else if !keyword.is_empty() {
        let link = view.action("Create Docset Quicklink", "quicklink", keyword);
        rows.push(row(
            "selected-docset",
            keyword,
            "Type to search this docset",
            vec![link],
        ));
        if command == "index" {
            let all = view.action("Show All Docsets", "scope", "");
            rows.push(row("all-docsets", "All Docsets", "", vec![all]));
        }
    }
    if rows.is_empty() {
        rows.push(empty(
            "No Dash docsets found",
            "Type to search Dash or install a docset in Dash.",
            vec![],
        ));
    }
    Ok(view.list(TITLE, "Search documentation", rows, state))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_both_dash_workflow_formats() {
        let contents = r#"<items><item uid="rust" arg="2"><title>Vec&lt;T&gt;</title><subtitle mod="cmd">Copy</subtitle><subtitle>Rust - Struct</subtitle></item></items>"#;
        for xml in [contents.to_owned(), format!("<output>{contents}</output>")] {
            let hit = parse(&xml).unwrap().remove(0);
            assert_eq!(hit.index, 2);
            assert_eq!(hit.title, "Vec<T>");
            assert_eq!(hit.subtitle.last().unwrap(), "Rust - Struct");
        }
    }
}
