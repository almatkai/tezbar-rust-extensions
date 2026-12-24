use crate::{clipboard, http, open, rows, text, ui::View, Port, REFRESH, RUN, SEARCH};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const TITLE: &str = "Model Context Protocol Registry";
const ORIGIN: &str = "https://registry.modelcontextprotocol.io/";
pub const DOCS: &str = "https://modelcontextprotocol.io/registry/about";

fn origin() -> Result<url::Url, String> {
    #[cfg(feature = "fixture-network")]
    {
        let url = std::env::var("TEZBAR_MCP_REGISTRY_FIXTURE")
            .map_err(|_| "Set the loopback MCP Registry fixture URL.")?;
        http::base(&url)
    }
    #[cfg(not(feature = "fixture-network"))]
    http::base(ORIGIN)
}

pub async fn handle(
    port: &Port,
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let data = &route["data"];
    match text(route, "verb") {
        "open" => {
            return open(
                ctx,
                &http::link(data.as_str().unwrap_or_default())
                    .ok_or("Invalid documentation URL.")?,
            )
            .await
        }
        "copy" => return clipboard(ctx, data.as_str().unwrap_or_default(), false).await,
        "detail" => return Ok(detail(state, data)),
        _ => {}
    }
    let query = if operation == SEARCH {
        text(payload, "searchText").trim()
    } else {
        text(state, "query")
    }
    .to_owned();
    if query.len() > 512 {
        return Err("Search must be 512 bytes or fewer.".into());
    }
    let verb = text(route, "verb");
    let cursor = match verb {
        "next" => data.as_str().unwrap_or_default(),
        "back" => text(state, "page"),
        _ if matches!(operation, RUN | SEARCH | REFRESH) || verb == "first" => "",
        _ => return Err("Action is no longer available.".into()),
    }
    .to_owned();

    let mut target = http::endpoint(&origin()?, &["v0.1", "servers"]);
    {
        let mut pairs = target.query_pairs_mut();
        pairs
            .append_pair("limit", "40")
            .append_pair("version", "latest");
        if !query.is_empty() {
            pairs.append_pair("search", &query);
        }
        if !cursor.is_empty() {
            pairs.append_pair("cursor", &cursor);
        }
    }
    let payload = http::request(&port.client, Method::GET, target, "", None, None).await?;
    let servers = rows(&payload["servers"])?;
    let mut view = View::default();
    let mut items = Vec::new();
    for entry in servers.iter().take(40) {
        let server = &entry["server"];
        let name = text(server, "name");
        if name.is_empty() || name.len() > 512 {
            continue;
        }
        let title = server["title"]
            .as_str()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or(name);
        let version = text(server, "version");
        let mut page = json!({"name":name,"title":title,"version":version,
            "description":text(server,"description").chars().take(12_000).collect::<String>()});
        for key in ["websiteUrl", "repository", "packages", "remotes"] {
            page[key] = server[key].clone();
        }
        let details = view.action("Show Server Details", "detail", page);
        let copy = view.action("Copy Server Name", "copy", json!(name));
        items.push(view.row(title, &format!("{name}  {version}"), vec![details, copy]));
    }
    let next_cursor = text(&payload["metadata"], "nextCursor");
    if !next_cursor.is_empty() && next_cursor.len() <= 2048 && next_cursor != cursor {
        view.global("Next Page", "next", json!(next_cursor));
    }
    if !cursor.is_empty() {
        view.global("First Page", "first", Value::Null);
    }
    view.global("Open Registry Documentation", "open", json!(DOCS));
    state["page"] = json!(cursor);
    state["query"] = json!(query);
    Ok(view.list(state, TITLE, Some(&query), items, "No matching servers"))
}

fn detail(state: &mut Value, server: &Value) -> Value {
    let name = text(server, "name");
    let mut content = format!(
        "{}\n{}\n\n{}",
        name,
        text(server, "version"),
        text(server, "description")
    );
    if let Some(packages) = server["packages"].as_array() {
        for package in packages.iter().take(20) {
            let registry = text(package, "registryType");
            let id = text(package, "identifier");
            if !id.is_empty() {
                content.push_str(&format!("\nPackage ({registry}): {id}"));
            }
        }
    }
    if let Some(remotes) = server["remotes"].as_array() {
        for remote in remotes.iter().take(20) {
            content.push_str(&format!("\nRemote transport: {}", text(remote, "type")));
        }
    }
    let mut view = View::default();
    if let Some(url) = http::link(text(server, "websiteUrl")) {
        view.global("Open Project Website", "open", json!(url.as_str()));
    }
    if let Some(url) = http::link(text(&server["repository"], "url")) {
        view.global("Open Source Repository", "open", json!(url.as_str()));
    }
    let mut listing = url::Url::parse(ORIGIN).expect("fixed registry URL");
    listing.query_pairs_mut().append_pair("q", name);
    view.global(
        "Open Official Registry Listing",
        "open",
        json!(listing.as_str()),
    );
    view.global("Copy Server Name", "copy", json!(name));
    view.global("Back", "back", Value::Null);
    view.detail(state, text(server, "title"), &content)
}
