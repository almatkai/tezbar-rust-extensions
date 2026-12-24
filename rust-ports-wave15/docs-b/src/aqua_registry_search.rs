//! Aqua Registry Search: packages of the standard aqua registry.
use crate::shared::{self, Fact, Stored};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const REGISTRY: &str = "https://raw.githubusercontent.com/aquaproj/aqua-registry/main/registry.yaml";
const LIMIT: usize = 24 * 1024 * 1024;
const DAY: i64 = 24 * 60 * 60;
const SHOWN: usize = 100;

/// Keeps the few fields that are shown and searched.
fn parse(yaml: &[u8]) -> Result<Value, String> {
    let file: serde_yaml::Value = serde_yaml::from_slice(yaml).map_err(|_| "The registry file could not be read")?;
    let packages = file.get("packages").and_then(serde_yaml::Value::as_sequence).ok_or("The registry file has no packages")?;
    let found: Vec<Value> = packages.iter().filter_map(package).collect();
    if found.is_empty() {
        return Err("The registry returned no packages".into());
    }
    Ok(json!(found))
}

fn package(entry: &serde_yaml::Value) -> Option<Value> {
    let text = |value: &serde_yaml::Value, key: &str| {
        ui::clean_line(value.get(key).and_then(serde_yaml::Value::as_str).unwrap_or_default(), 600)
    };
    let (owner, repo, path) = (text(entry, "repo_owner"), text(entry, "repo_name"), text(entry, "path"));
    let repository = if owner.is_empty() || repo.is_empty() { String::new() } else { format!("{owner}/{repo}") };
    let given = text(entry, "name");
    let name = [&given, &repository, &path].into_iter().find(|name| !name.is_empty())?.clone();
    // The merged file does not say where a package lives, and this one lives elsewhere.
    let folder = if name == "crates.io/rjo" { "crates.io/dskkato/rjo".to_owned() } else { name.replace('#', "/") };
    let list = |key: &str| entry.get(key).and_then(serde_yaml::Value::as_sequence).map(Vec::as_slice).unwrap_or_default();
    let files: Vec<String> = list("files")
        .iter()
        .map(|file| match (text(file, "name"), text(file, "src")) {
            (name, src) if src.is_empty() => name,
            (name, src) => format!("{name} ← {src}"),
        })
        .filter(|name| !name.is_empty())
        .take(40)
        .collect();
    let platforms: Vec<&str> = list("supported_envs").iter().filter_map(serde_yaml::Value::as_str).take(20).collect();
    Some(json!({
        "name": name,
        "description": text(entry, "description"),
        "type": text(entry, "type"),
        "repository": repository,
        "path": path,
        "folder": folder,
        "homepage": text(entry, "link"),
        "files": files,
        "platforms": platforms,
    }))
}

async fn fetch() -> Result<Value, String> {
    let reply = Request::get(REGISTRY).limit(LIMIT).timeout(60).send().await?.success()?;
    tokio::task::spawn_blocking(move || parse(&reply.body)).await.map_err(|_| "The registry file could not be read")?
}

/// Every word has to appear somewhere. Packages whose name starts with the text come first.
fn search<'a>(packages: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return packages.iter().collect();
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<(u8, &Value)> = packages
        .iter()
        .filter_map(|package| {
            let name = ui::text(package, "name").to_lowercase();
            let mut text = name.clone();
            for key in ["description", "repository", "path"] {
                text = text + " " + &ui::text(package, key).to_lowercase();
            }
            for value in shared::list(&package["files"]).iter().chain(shared::list(&package["platforms"])) {
                text = text + " " + &value.as_str().unwrap_or_default().to_lowercase();
            }
            if !words.iter().all(|word| text.contains(word)) {
                return None;
            }
            let short = name.rsplit('/').next().unwrap_or_default();
            let rank = match () {
                () if name == query || short == query => 0,
                () if name.starts_with(&query) || short.starts_with(&query) => 1,
                () if name.contains(&query) => 2,
                () => 3,
            };
            Some((rank, package))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, package)| package).collect()
}

fn page(folder: &str) -> String {
    let path: Vec<String> = folder.split('/').map(sdk::encode_component).collect();
    format!("https://github.com/aquaproj/aqua-registry/tree/main/pkgs/{}", path.join("/"))
}

fn package_row(view: &mut View, package: &Value, details: bool) -> Value {
    let (name, folder) = (ui::text(package, "name"), page(ui::text(package, "folder")));
    let repository = ui::text(package, "repository");
    let repository = if repository.is_empty() { String::new() } else { format!("https://github.com/{repository}") };
    let homepage = ui::text(package, "homepage");
    let add = shared::copy(view, "Copy Add Command", &format!("aqua g -i {name}"), "Add command copied");
    let mut ids = vec![
        add,
        shared::copy(view, "Copy Package Name", name, "Package name copied"),
        shared::copy(view, "Copy Registry Link", &folder, "Registry link copied"),
    ];
    for (title, url) in [("Open Repository", repository.as_str()), ("Open Registry Page", &folder), ("Open Homepage", homepage)] {
        if !url.is_empty() {
            ids.push(view.action(title, "open", url));
        }
    }
    let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null);
    shared::shortcut(view, &toggle, "y", false);
    ids.extend([toggle, view.action("Refresh Registry", "refresh", Value::Null)]);
    let description = ui::text(package, "description");
    let mut row = shared::row(name, name, if details { "" } else { description }, "Box", ids);
    if !details {
        row["props"]["accessories"] = json!([{"tag": ui::text(package, "type")}]);
        return row;
    }
    let texts = |key: &str| shared::list(&package[key]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let markdown = format!("# {}\n\n{}\n\n`aqua g -i {name}`", ui::escape_markdown(name), ui::escape_markdown(description));
    let facts = vec![
        Fact::Label("Type", ui::text(package, "type").to_owned()),
        Fact::Link("Repository", repository.trim_start_matches("https://").to_owned(), repository.clone()),
        Fact::Link("Registry", ui::text(package, "folder").to_owned(), folder),
        Fact::Link("Homepage", homepage.to_owned(), homepage.to_owned()),
        Fact::Line,
        Fact::Tags("Binaries", texts("files")),
        Fact::Tags("Supported Platforms", texts("platforms")),
    ];
    row["children"] = json!([shared::item_detail(&markdown, facts)]);
    row
}

fn render(state: &mut Value, stored: &Stored) -> Value {
    let query = ui::text(state, "query").to_owned();
    let details = state["details"] == true;
    let found = search(shared::list(&stored.value), &query);
    let mut view = View::default();
    let rows: Vec<Value> = found.iter().take(SHOWN).map(|package| package_row(&mut view, package, details)).collect();
    let children = if rows.is_empty() {
        let refresh = view.action("Refresh Registry", "refresh", Value::Null);
        vec![ui::empty("List.EmptyView", "No packages found", "Try a tool name, a repository or a word from the description.", &[refresh])]
    } else if found.len() > SHOWN {
        vec![ui::section(&format!("First {SHOWN} of {} packages", found.len()), rows)]
    } else {
        vec![ui::section(&format!("Packages ({})", found.len()), rows)]
    };
    let props = json!({
        "__hasServerSearch": true, "filtering": false, "searchText": query, "isShowingDetail": details && !found.is_empty(),
        "searchBarPlaceholder": "Search aqua packages",
    });
    let reply = shared::finish(view, state, "Aqua Registry", ui::node("List", props, children));
    match &stored.warning {
        Some(reason) => shared::with_notice(reply, &format!("Showing the saved registry. {reason}"), false),
        None => reply,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    if op == shared::SEARCH {
        state["query"] = json!(shared::typed(payload));
    } else if op == shared::ACTION {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            force = verb == "refresh";
            if verb == "details" {
                state["details"] = json!(state["details"] != true);
            }
        }
    }
    match shared::cached(ctx, "registry", DAY, force, fetch()).await {
        Ok(stored) => Ok(render(state, &stored)),
        Err(reason) => Ok(shared::failure(state, "The aqua registry could not be loaded", &reason, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "packages:\n  - type: github_release\n    repo_owner: cli\n    repo_name: cli\n    description: \"GitHub’s: official tool 😀\"\n    files:\n      - name: gh\n        src: bin/gh\n    supported_envs: [darwin, linux/amd64]\n    version_overrides:\n      - version_constraint: \"true\"\n        repo_name: other\n  - type: cargo\n    name: crates.io/rjo\n    crate: rjo\n  - type: http\n    name: a/b#c d\n    description: uses gh inside\n    link: https://example.com\n  - type: go_install\n    path: golang.org/x/perf/cmd/benchstat\n  - 5\n  - type: broken\n";

    #[test]
    fn packages_are_read() {
        let packages = parse(YAML.as_bytes()).unwrap();
        let names: Vec<_> = shared::list(&packages).iter().map(|p| ui::text(p, "name")).collect();
        assert_eq!(names, ["cli/cli", "crates.io/rjo", "a/b#c d", "golang.org/x/perf/cmd/benchstat"]);
        assert_eq!(packages[0]["files"], json!(["gh ← bin/gh"]));
        assert_eq!(packages[0]["platforms"], json!(["darwin", "linux/amd64"]));
        assert_eq!(packages[1]["folder"], "crates.io/dskkato/rjo");
        assert_eq!(page(ui::text(&packages[2], "folder")), "https://github.com/aquaproj/aqua-registry/tree/main/pkgs/a/b/c%20d");
        for bad in ["", "packages: 5", "packages: []", "\t:", "<html>"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn search_puts_names_first() {
        let packages = parse(YAML.as_bytes()).unwrap();
        let names = |query: &str| search(shared::list(&packages), query).iter().map(|p| ui::text(p, "name").to_owned()).collect::<Vec<_>>();
        assert_eq!(names("GH"), ["cli/cli", "a/b#c d"]);
        assert_eq!(names("rjo")[0], "crates.io/rjo");
        assert_eq!(names("linux official"), ["cli/cli"]);
        assert_eq!(names("  ").len(), 4);
        assert!(names("привет 😀😀").is_empty());
    }
}
