//! NixPkgs Search: the package search of search.nixos.org, per NixOS branch.
//!
//! The site's Elasticsearch index is named after a version that the NixOS team raises now and
//! then, and after a branch. Both are read from the project's own files and cached for a day; a
//! search that meets a missing index reads them again before giving up.
use crate::kit::{self, Catalog, Loaded};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const VERSION: &str = "https://raw.githubusercontent.com/NixOS/nixos-search/main/version.nix";
const CHANNELS: &str = "https://raw.githubusercontent.com/NixOS/infra/main/channels.nix";
const BACKEND: &str = "https://search.nixos.org/backend";
/// The read-only login that the public website itself sends.
const PUBLIC_LOGIN: &str = "Basic YVdWU0FMWHBadjpYOGdQSG56TDUyd0ZFZWt1eHNmUTljU2g=";
const UNSTABLE: &str = "unstable";
/// Used when the branch list cannot be read.
const KNOWN_RELEASE: &str = "26.05";
const MOST: u64 = 200;

/// Relevance of each field on search.nixos.org. Every field also exists as `.edge`, and most
/// again as `_reverse`, with a fifth less weight, for matches at the end of a word.
const FIELDS: [(&str, f64); 6] = [
    ("package_attr_name", 9.0),
    ("package_pname", 6.0),
    ("package_attr_name_query", 4.0),
    ("package_description", 1.3),
    ("package_longDescription", 1.0),
    ("flake_name", 0.5),
];
const PLATFORMS: [&str; 5] =
    ["x86_64-linux", "aarch64-linux", "i686-linux", "x86_64-darwin", "aarch64-darwin"];

struct Backend {
    version: String,
    /// Branch and the name shown for it, newest first.
    branches: Vec<(String, String)>,
}

static STATUS: Catalog<Backend> = Catalog::new("search-index", kit::DAY, parse_backend);

fn parse_backend(value: &Value) -> Result<Backend, String> {
    let version = ui::text(value, "version");
    let branches: Vec<_> = kit::list(&value["branches"])
        .iter()
        .map(|b| (ui::text(b, "id").to_owned(), ui::text(b, "title").to_owned()))
        .filter(|(id, _)| kit::safe_name(id))
        .collect();
    if !kit::safe_name(version) || branches.is_empty() {
        return Err("The search index details are incomplete".into());
    }
    Ok(Backend { version: version.into(), branches })
}

/// The value in `key = "value";`, skipping comments.
fn nix_string<'a>(source: &'a str, key: &str) -> Option<&'a str> {
    source.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix(key)?.trim_start().strip_prefix('=')?;
        rest.trim_start().strip_prefix('"')?.split_once('"').map(|(value, _)| value)
    })
}

/// Supported releases, newest first, from the NixOS channel list.
fn releases(channels: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for (index, _) in channels.match_indices("\"nixos-") {
        let rest = &channels[index + 7..];
        let Some((name, body)) = rest.split_once('"') else { continue };
        let numbers = name.split_once('.').is_some_and(|(year, month)| {
            [year, month].iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit()))
        });
        let block = body.split_once('}').map_or(body, |(block, _)| block);
        let status = nix_string(block, "status").unwrap_or_default();
        if numbers && !matches!(status, "" | "unmaintained") {
            found.push((name.to_owned(), format!("NixOS {name} ({status})")));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found
}

async fn fetch_backend() -> Result<Value, String> {
    let (version, channels) = tokio::join!(
        web::Request::get(VERSION).limit(64 * 1024).send(),
        web::Request::get(CHANNELS).limit(256 * 1024).send(),
    );
    let version = version?.success()?.text();
    let version = nix_string(&version, "frontend").ok_or("NixOS changed how it publishes its search index")?;
    let mut branches = channels
        .ok()
        .filter(web::Reply::ok)
        .map(|reply| releases(&reply.text()))
        .unwrap_or_default();
    if branches.is_empty() {
        branches.push((KNOWN_RELEASE.into(), format!("NixOS {KNOWN_RELEASE}")));
    }
    branches.insert(0, (UNSTABLE.into(), "Unstable (rolling release)".into()));
    let branches: Vec<_> = branches.iter().map(|(id, title)| json!({"id": id, "title": title})).collect();
    Ok(json!({"version": version, "branches": branches}))
}

async fn backend(ctx: &ExtensionContext, force: bool) -> Result<Loaded<Backend>, String> {
    STATUS.load(ctx, "1", force, |_| fetch_backend()).await
}

// ---------------------------------------------------------------- Searching

fn fields() -> Vec<String> {
    let mut all = Vec::new();
    for (suffix, share) in [("", 1.0), ("_reverse", 0.8)] {
        for (field, weight) in FIELDS {
            let weight = weight * share;
            all.push(format!("{field}{suffix}^{weight}"));
            all.push(format!("{field}{suffix}.edge^{weight}"));
        }
    }
    all
}

fn request_body(text: &str, size: u64) -> Value {
    let words = |query: &str| {
        json!({"multi_match": {
            "type": "cross_fields",
            "query": query,
            "analyzer": "whitespace",
            "auto_generate_synonyms_phrase_query": false,
            "operator": "and",
            "fields": fields(),
        }})
    };
    let backwards: String = text.chars().rev().collect();
    let literal: String = text
        .chars()
        .flat_map(|c| matches!(c, '*' | '?' | '\\').then_some('\\').into_iter().chain([c]))
        .collect();
    json!({
        "size": size,
        "sort": [{"_score": "desc"}, {"package_attr_name": "desc"}, {"package_pversion": "desc"}],
        "query": {"bool": {
            "filter": [{"term": {"type": {"value": "package"}}}],
            "must": [{"dis_max": {"tie_breaker": 0.7, "queries": [
                words(text),
                words(&backwards),
                {"wildcard": {"package_attr_name": {"value": format!("*{literal}*")}}},
            ]}}],
        }},
    })
}

enum Failure {
    /// The index for this version and branch does not exist.
    Missing,
    Other(String),
}

async fn query(version: &str, branch: &str, text: &str, size: u64) -> Result<Value, Failure> {
    let url = format!("{BACKEND}/latest-{version}-nixos-{branch}/_search");
    let reply = web::Request::post(url, request_body(text, size))
        .header("Authorization", PUBLIC_LOGIN)
        .limit(8 * 1024 * 1024)
        .send()
        .await
        .map_err(Failure::Other)?;
    match reply.status {
        404 => return Err(Failure::Missing),
        401 | 403 => {
            return Err(Failure::Other(
                "search.nixos.org no longer accepts its public login. This extension needs an update.".into(),
            ))
        }
        _ => {}
    }
    let found = reply.success().and_then(|r| r.json()).map_err(Failure::Other)?;
    if found["hits"]["hits"].is_array() {
        Ok(found)
    } else {
        Err(Failure::Other("search.nixos.org returned an unexpected answer".into()))
    }
}

async fn search(ctx: &ExtensionContext, state: &Value) -> Result<Value, String> {
    let known = backend(ctx, false).await?.data;
    let (branch, text) = (ui::text(state, "branch"), ui::text(state, "query"));
    let size = state["size"].as_u64().unwrap_or(20);
    let mut result = query(&known.version, branch, text, size).await;
    if matches!(result, Err(Failure::Missing)) {
        let current = backend(ctx, true).await?.data;
        if current.version != known.version {
            result = query(&current.version, branch, text, size).await;
        }
    }
    result.map_err(|failure| match failure {
        Failure::Missing => "search.nixos.org does not index this branch. Choose another one.".into(),
        Failure::Other(reason) => reason,
    })
}

// ---------------------------------------------------------------- Screen

/// `pkgs/by-name/ri/ripgrep/package.nix:68` as a page on GitHub.
fn source_url(position: &str, branch: &str) -> Option<String> {
    let path = match position.rsplit_once(':') {
        Some((path, line)) if line.bytes().all(|b| b.is_ascii_digit()) => path,
        _ => position,
    };
    if path.is_empty() {
        return None;
    }
    let mut url = Url::parse("https://github.com/NixOS/nixpkgs/blob").ok()?;
    url.path_segments_mut().ok()?.push(&format!("nixos-{branch}")).extend(path.split('/'));
    Some(url.into())
}

fn details_url(attribute: &str, branch: &str) -> String {
    let name = sdk::encode_component(attribute);
    format!("https://search.nixos.org/packages?channel={branch}&show={name}&query={name}")
}

fn host_of(link: &str) -> String {
    Url::parse(link).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| link.into())
}

fn package_row(view: &mut ui::View, id: &str, package: &Value, branch: &str) -> Value {
    let kind = "List.Item.Detail";
    let attribute = ui::text(package, "package_attr_name");
    let homepages: Vec<String> =
        kit::strings(&package["package_homepage"]).iter().filter_map(|h| web::safe_link(h)).take(5).collect();
    let source = source_url(ui::text(package, "package_position"), branch);

    let mut actions = vec![view.action("Open Package Details", "open", details_url(attribute, branch))];
    if let Some(source) = &source {
        actions.push(view.action("Open Source Code", "open", source.as_str()));
    }
    if let Some(home) = homepages.first() {
        actions.push(view.action("Open Homepage", "open", home.as_str()));
    }
    actions.push(view.action("Copy Attribute Name", "copy", attribute));
    if let Some(source) = &source {
        actions.push(view.action("Copy Source URL", "copy", source.as_str()));
    }
    if let Some(home) = homepages.first() {
        actions.push(view.action("Copy Homepage URL", "copy", home.as_str()));
    }

    let version = ui::text(package, "package_pversion");
    let mut rows = vec![
        kit::label(kind, "Name", ui::text(package, "package_pname")),
        kit::label(kind, "Version", version),
    ];
    let system = ui::text(package, "package_system");
    if !system.is_empty() {
        rows.push(kit::label(kind, "Evaluated for", system));
    }
    rows.extend(homepages.iter().map(|home| kit::link(kind, "Homepage", &host_of(home), home)));
    if let Some(source) = &source {
        rows.push(kit::link(kind, "Source", "github.com", source));
    }
    for license in kit::list(&package["package_license"]).iter().take(10) {
        let name = ui::text(license, "fullName");
        let target = license["url"].as_str().unwrap_or(name);
        rows.push(kit::link(kind, "License", name, target));
    }
    let default = ui::text(package, "package_default_output");
    let outputs = kit::strings(&package["package_outputs"]);
    if !outputs.is_empty() {
        let names = outputs.iter().take(20).map(|o| (o.as_str(), (o == default).then_some("green")));
        rows.push(kit::tags(kind, "Outputs", names));
    }
    let platforms = kit::strings(&package["package_platforms"]);
    let supported: Vec<_> = PLATFORMS.iter().filter(|p| platforms.iter().any(|x| x == *p)).collect();
    if !supported.is_empty() {
        rows.push(kit::tags(kind, "Platforms", supported.into_iter().map(|p| (*p, None))));
    }

    let markdown = format!(
        "# {}\n\n{}",
        ui::escape_markdown(attribute),
        ui::escape_markdown(&ui::clean_line(ui::text(package, "package_description"), 2000))
    );
    let mut item = ui::list_item(id, attribute, "", Some(version), actions);
    let metadata = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    item["children"] = json!([ui::node(kind, json!({"markdown": markdown}), vec![metadata])]);
    item
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let text = ui::text(state, "query").to_owned();
    // The branch list belongs to the search box, so it is needed before anything is typed.
    let known = backend(ctx, false).await;
    let mut props = json!({
        "searchBarPlaceholder": "Search Nix packages",
        "searchText": text,
        "filtering": false,
        "__hasServerSearch": true,
        "actionIds": [refresh],
    });
    let result = match &known {
        Err(reason) => Err(reason.clone()),
        Ok(known) => {
            let branches = &known.data.branches;
            if !branches.iter().any(|(id, _)| state["branch"] == **id) {
                state["branch"] = json!(UNSTABLE);
            }
            let options = branches.iter().map(|(id, title)| (id.as_str(), title.as_str()));
            props["searchBarAccessory"] =
                view.dropdown("NixOS branch", ui::text(state, "branch"), "branch", options);
            if text.is_empty() { Ok(Value::Null) } else { search(ctx, state).await }
        }
    };
    let children = match &result {
        Err(reason) => vec![ui::empty("List.EmptyView", "Could not search packages", reason, &[])],
        Ok(Value::Null) => {
            vec![ui::empty("List.EmptyView", "Search Nix packages", "Type a package name or what it does", &[])]
        }
        Ok(found) => {
            let hits = kit::list(&found["hits"]["hits"]);
            let total = found["hits"]["total"]["value"].as_u64().unwrap_or(hits.len() as u64);
            let shown = hits.len() as u64;
            props["isShowingDetail"] = json!(shown > 0);
            props["__hasMore"] = json!(shown < total && state["size"].as_u64().unwrap_or(MOST) < MOST);
            if hits.is_empty() {
                vec![ui::empty("List.EmptyView", "No packages found", "Try another word or another branch", &[])]
            } else {
                let branch = ui::text(state, "branch").to_owned();
                let rows = hits
                    .iter()
                    .enumerate()
                    .map(|(i, hit)| {
                        let id = hit["_id"].as_str().map_or_else(|| format!("hit-{i}"), str::to_owned);
                        package_row(&mut view, &id, &hit["_source"], &branch)
                    })
                    .collect();
                let more = if found["hits"]["total"]["relation"] == "gte" { "+" } else { "" };
                vec![ui::section(&format!("{shown} of {total}{more} packages"), rows)]
            }
        }
    };
    kit::finish(view, state, "NixPkgs Search", ui::node("List", props, children))
}

fn page_size(payload: &Value) -> u64 {
    let chosen = &payload["preferences"]["searchSize"];
    let number = chosen.as_str().and_then(|s| s.trim().parse().ok()).or_else(|| chosen.as_u64());
    number.filter(|n| *n > 0).unwrap_or(20).min(MOST)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let page = page_size(payload);
    match op {
        kit::RUN => {
            let store = sdk::read_store(ctx, "choices").await.unwrap_or_default();
            state["branch"] = store["branch"].as_str().unwrap_or(UNSTABLE).into();
            state["query"] = json!(kit::typed(payload));
            state["size"] = json!(page);
        }
        kit::SEARCH => {
            state["query"] = json!(kit::typed(payload));
            state["size"] = json!(page);
            tokio::time::sleep(kit::TYPING_PAUSE).await;
        }
        kit::MORE => {
            let size = state["size"].as_u64().unwrap_or(page) + page;
            state["size"] = json!(size.min(MOST));
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "branch" => {
                    let branch = ui::text(&payload["formValues"], "value");
                    if kit::safe_name(branch) {
                        state["branch"] = json!(branch);
                        state["size"] = json!(page);
                        kit::remember(ctx, "branch", branch).await;
                    }
                }
                "refresh" => {
                    // Failing here is not final: `show` reports what still does not work.
                    let _ = backend(ctx, true).await;
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(ctx, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_branches_come_from_the_nix_files() {
        let version = "{\n  # frontend = \"1\";\n  import = \"54\";\n  frontend = \"53\";\n}";
        assert_eq!(nix_string(version, "frontend"), Some("53"));
        assert_eq!(nix_string("frontend = 53;", "frontend"), None);
        let channels = r#"
            "nixos-unstable" = { status = "rolling"; };
            "nixos-26.05" = {
              job = "nixos/release-26.05/tested";
              status = "deprecated";
            };
            "nixos-26.11" = {
              status = "stable";
            };
            "nixos-26.11-small" = {
              status = "stable";
            };
            "nixos-25.11" = {
              status = "unmaintained";
            };"#;
        let found = releases(channels);
        let ids: Vec<_> = found.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["26.11", "26.05"]);
        assert_eq!(found[0].1, "NixOS 26.11 (stable)");
        assert!(releases("\"nixos-").is_empty());
    }

    #[test]
    fn the_query_searches_both_directions_and_escapes_wildcards() {
        let body = request_body("a*ж", 20);
        let queries = &body["query"]["bool"]["must"][0]["dis_max"]["queries"];
        assert_eq!(queries[0]["multi_match"]["query"], "a*ж");
        assert_eq!(queries[1]["multi_match"]["query"], "ж*a");
        assert_eq!(queries[2]["wildcard"]["package_attr_name"]["value"], "*a\\*ж*");
        let fields = fields();
        assert_eq!(fields.len(), 24);
        assert!(fields.contains(&"package_attr_name^9".to_owned()));
        assert!(fields.iter().any(|f| f.starts_with("package_pname_reverse.edge^4.8")));
    }

    #[test]
    fn source_links_drop_the_line_number() {
        assert_eq!(
            source_url("pkgs/by-name/ri/ripgrep/package.nix:68", "26.11").as_deref(),
            Some("https://github.com/NixOS/nixpkgs/blob/nixos-26.11/pkgs/by-name/ri/ripgrep/package.nix")
        );
        assert_eq!(source_url("", "unstable"), None);
    }

    #[test]
    fn a_package_without_details_still_gets_a_row() {
        let mut view = ui::View::default();
        let row = package_row(&mut view, "1", &json!({"package_attr_name": "x", "package_homepage": [null]}), "unstable");
        assert_eq!(row["props"]["title"], "x");
        assert_eq!(view.actions.len(), 2);
    }

    #[test]
    fn page_sizes_are_bounded() {
        for (given, size) in [(json!("50"), 50), (json!("0"), 20), (json!("9999"), 200), (Value::Null, 20)] {
            assert_eq!(page_size(&json!({"preferences": {"searchSize": given}})), size);
        }
    }
}
