use crate::*;
use base64::{engine::general_purpose::STANDARD, Engine};

const STORE: &str = "search-npm";
const FAVORITES: &str = "favorites";
const HISTORY: &str = "history";
const MANAGERS: &[(&str, &str, &str)] = &[
    ("npm", "npm", "install"),
    ("yarn", "Yarn", "add"),
    ("pnpm", "pnpm", "install"),
    ("bun", "bun", "add"),
    ("aube", "Aube", "add"),
];

fn bound(prefs: &Value, key: &str, default: usize, min: usize, max: usize) -> usize {
    prefs[key]
        .as_str()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

fn package_name(name: &str) -> bool {
    fn part(value: &str) -> bool {
        value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }
    name.len() <= 214
        && if let Some(scoped) = name.strip_prefix('@') {
            scoped
                .split_once('/')
                .is_some_and(|(scope, name)| part(scope) && part(name))
        } else {
            part(name)
        }
}

fn repo_url(raw: &str) -> Option<Url> {
    let clean = raw.strip_prefix("git+").unwrap_or(raw);
    let ssh = clean
        .strip_prefix("git@")
        .and_then(|rest| rest.split_once(':'))
        .or_else(|| {
            clean
                .strip_prefix("ssh://git@")
                .and_then(|rest| rest.split_once('/'))
        });
    let rewritten = ssh.map(|(host, path)| format!("https://{host}/{path}"));
    let mut url = web_link(rewritten.as_deref().unwrap_or(clean))?;
    let path = url
        .path()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_owned();
    url.set_path(&path);
    url.set_fragment(None);
    Some(url)
}

fn repo_slug(repo: &Url) -> Option<String> {
    let mut segments = repo.path_segments()?;
    let owner = segments.next()?;
    let name = segments.next()?;
    let valid = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    };
    (valid(owner) && valid(name)).then(|| format!("{owner}/{name}"))
}

async fn fetch_packages(query: &str, offset: usize, size: usize) -> CoreResult {
    let mut url = web::endpoint(
        "TEZBAR_NPM_FIXTURE_ORIGIN",
        "https://registry.npmjs.org/",
        "-/v1/search",
    )?;
    url.query_pairs_mut().extend_pairs([
        ("text", query),
        ("size", &size.to_string()),
        ("from", &offset.to_string()),
    ]);
    let data = web::json(url).await?;
    let packages = data["objects"]
        .as_array()
        .ok_or("npm response is missing its package list")?;
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for item in packages.iter().take(size) {
        let pkg = &item["package"];
        let name = text(pkg, "name");
        if !package_name(name) || !seen.insert(name) {
            continue;
        }
        rows.push(json!({
            "name":name,
            "version":text(pkg, "version").chars().take(128).collect::<String>(),
            "description":text(pkg, "description").chars().take(500).collect::<String>(),
            "links": {
                "repository":text(&pkg["links"], "repository").chars().take(2048).collect::<String>(),
                "homepage":text(&pkg["links"], "homepage").chars().take(2048).collect::<String>()
            },
            "keywords":values(&pkg["keywords"]).filter_map(Value::as_str).take(16)
                .map(|s| s.chars().take(80).collect::<String>()).collect::<Vec<_>>(),
            "downloads":item["downloads"]["weekly"].as_u64(),
        }));
    }
    Ok(json!({"packages":rows,"size":packages.len(),"total":data["total"]}))
}

async fn fetch_readme(repo: &str) -> Result<String, String> {
    let url = web::endpoint(
        "TEZBAR_NPM_FIXTURE_ORIGIN",
        "https://api.github.com/",
        &format!("repos/{repo}/readme"),
    )?;
    let response = match web::json(url).await {
        Ok(value) => value,
        Err(error)
            if ["HTTP 403", "HTTP 404", "HTTP 429"]
                .iter()
                .any(|code| error.ends_with(code)) =>
        {
            let raw = web::endpoint(
                "TEZBAR_NPM_FIXTURE_ORIGIN",
                "https://raw.githubusercontent.com/",
                &format!("{repo}/HEAD/README.md"),
            )?;
            return web::get(raw, Some("text/plain")).await.map_err(|fallback| {
                format!("Could not load the README for {repo}: {error}; {fallback}")
            });
        }
        Err(error) => return Err(error),
    };
    if response["encoding"] != "base64" {
        return Err("GitHub returned an unsupported README encoding".into());
    }
    let encoded: Vec<_> = text(&response, "content")
        .bytes()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let decoded = STANDARD
        .decode(encoded)
        .map_err(|_| "Invalid README encoding")?;
    String::from_utf8(decoded).map_err(|_| "README is not UTF-8".into())
}

async fn write_item(
    ctx: &ExtensionContext,
    key: &'static str,
    item: Value,
    operation: &'static str,
    limit: usize,
) -> CoreResult {
    sdk::update_store(ctx, STORE, move |store| {
        update_items(store, key, &item, "name", operation, limit);
        Ok(())
    })
    .await
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    state: &mut Value,
    action: &str,
    data: &Value,
) -> CoreResult {
    let mut favorites = state["screen"]
        .as_str()
        .map_or(command == "favorites", |screen| screen == "favorites");
    let prefs = state["preferences"].clone();
    let limit = bound(&prefs, "historyCount", 30, 0, 100);
    let mut record_query = false;
    match action {
        RUN => {}
        SEARCH => record_query = true,
        "search" => {
            favorites = false;
            state["query"] = data.clone();
            state["page"] = json!(0);
            record_query = true;
        }
        "page" => state["page"] = data.clone(),
        "favorites" => {
            favorites = true;
            state["browseQuery"] = state["query"].clone();
            state["browsePage"] = state["page"].clone();
            state["query"] = json!("");
            state["page"] = json!(0);
        }
        "back-favorites" => {
            favorites = false;
            state["query"] = state["browseQuery"].clone();
            state["page"] = state["browsePage"].clone();
        }
        "add-favorite" => {
            write_item(ctx, FAVORITES, data.clone(), "add", 500).await?;
        }
        "remove-favorite" => {
            write_item(ctx, FAVORITES, data.clone(), "remove", 500).await?;
            state["page"] = json!(0);
        }
        "clear-favorites" => {
            write_item(ctx, FAVORITES, Value::Null, "clear", 500).await?;
            state["page"] = json!(0);
        }
        "remove-history" => {
            write_item(ctx, HISTORY, data.clone(), "remove", limit).await?;
        }
        "clear-history" => {
            write_item(ctx, HISTORY, Value::Null, "clear", limit).await?;
        }
        "open-package" => {
            let reply = effect(ctx, "open", text(data, "url")).await?;
            if limit > 0 {
                let pkg = &data["package"];
                write_item(
                    ctx,
                    HISTORY,
                    json!({"name":format!("package:{}",text(pkg,"name")),"package":pkg}),
                    "add",
                    limit,
                )
                .await?;
            }
            return Ok(reply);
        }
        "readme" => {
            let repo = text(data, "repo");
            let markdown = fetch_readme(repo).await?;
            let mut view = View::default();
            let back = view.action("Back to Packages", "back-readme", Value::Null);
            let open = view.action(
                "Open Repository",
                "open",
                format!("https://github.com/{repo}"),
            );
            let root = node(
                "Detail",
                json!({"markdown":markdown,"actionIds":[open,back],"backActionId":back}),
                vec![],
            );
            return Ok(view.finish(state, text(data, "name"), root));
        }
        "back-readme" => {}
        _ => return Err("Unsupported npm action".into()),
    }
    state["screen"] = json!(if favorites { "favorites" } else { "search" });
    let query = text(state, "query").trim().to_owned();
    let size = bound(&prefs, "size", 20, 1, 50);
    let page_index = page(state);
    let mut package_page = Value::Null;
    let should_search = !favorites && query.chars().count() >= 2;
    if should_search {
        if state["cache"]["query"] != query || state["cache"]["page"] != page_index {
            let result = fetch_packages(&query, page_index * size, size).await?;
            state["cache"] = json!({"query":query,"page":page_index,"data":result});
        }
        package_page = state["cache"]["data"].clone();
        if record_query && limit > 0 {
            write_item(
                ctx,
                HISTORY,
                json!({"name":format!("search:{query}"),"term":query}),
                "add",
                limit,
            )
            .await?;
        }
    }

    let store = sdk::read_store(ctx, STORE).await?;
    let mut view = View::default();
    let mut props = json!({});
    let mut common = Vec::new();
    if favorites && command == "index" {
        let back = view.action("Back to Search", "back-favorites", Value::Null);
        props["backActionId"] = json!(back);
        common.push(back);
    } else if favorites {
        common.push(view.action("Search npm", "search", ""));
    } else {
        common.push(view.action("View Favorites", "favorites", Value::Null));
    }
    let mut rows = Vec::new();
    if favorites {
        if values(&store[FAVORITES]).next().is_some() {
            common.push(view.action("Remove All Favorites", "clear-favorites", Value::Null));
        }
        let filtered: Vec<_> = values(&store[FAVORITES])
            .filter(|pkg| {
                matches_query(
                    &format!("{} {}", text(pkg, "name"), text(pkg, "description")),
                    &query,
                )
            })
            .collect();
        add_pages(
            &mut view,
            &mut common,
            page_index,
            (page_index + 1) * size < filtered.len(),
        );
        for pkg in filtered.into_iter().skip(page_index * size).take(size) {
            rows.push(package_row(&mut view, &prefs, pkg, true, &common));
        }
    } else if should_search {
        let total = package_page["total"].as_u64().unwrap_or_default() as usize;
        let received = package_page["size"].as_u64().unwrap_or_default() as usize;
        add_pages(
            &mut view,
            &mut common,
            page_index,
            received > 0 && page_index * size + received < total,
        );
        if prefs["showLinkToSearchResultsInListView"] != false {
            let (base, label) = if prefs["searchResultsProvider"] == "npmx" {
                ("https://npmx.dev/search", "npmx.dev")
            } else {
                ("https://www.npmjs.com/search", "npmjs.com")
            };
            let mut url = Url::parse(base).expect("known search URL");
            url.query_pairs_mut().append_pair("q", &query);
            let link = view.action(
                &format!("View {label} Search Results"),
                "open",
                url.as_str(),
            );
            let mut actions = vec![link];
            actions.extend(common.iter().cloned());
            rows.push(row(
                "external-search",
                &format!("Search on {label}"),
                &query,
                actions,
            ));
        }
        let results: Vec<_> = values(&package_page["packages"])
            .map(|pkg| {
                let favorite = is_favorite(&store, pkg);
                package_row(&mut view, &prefs, pkg, favorite, &common)
            })
            .collect();
        if results.is_empty() {
            rows.push(empty("No matching npm packages"));
        } else {
            rows.push(section(&format!("Results · {total} packages"), results));
        }
    } else if query.is_empty() && limit > 0 {
        let history: Vec<_> = values(&store[HISTORY]).take(limit).collect();
        if !history.is_empty() {
            common.push(view.action("Clear All Items from History", "clear-history", Value::Null));
            let mut entries = Vec::new();
            for item in history {
                let remove = view.action("Remove from History", "remove-history", item.clone());
                let mut extra = vec![remove];
                extra.extend(common.iter().cloned());
                if let Some(term) = item["term"].as_str() {
                    let search = view.action("Search Package", "search", term);
                    extra.insert(0, search);
                    entries.push(row(text(item, "name"), term, "Previous search", extra));
                } else {
                    let pkg = &item["package"];
                    entries.push(package_row(
                        &mut view,
                        &prefs,
                        pkg,
                        is_favorite(&store, pkg),
                        &extra,
                    ));
                }
            }
            rows.push(section("History", entries));
        }
    }
    if rows.is_empty() {
        rows.push(empty(if favorites {
            "No matching favorites"
        } else {
            "Enter at least two characters to search npm"
        }));
    }
    props["actionIds"] = json!(common);
    let (title, placeholder) = if favorites {
        ("View Favorites", "Search favorite packages")
    } else {
        ("Search Packages", "Search npm packages")
    };
    Ok(view.list(state, title, placeholder, props, rows))
}

fn add_pages(view: &mut View, actions: &mut Vec<String>, page: usize, more: bool) {
    if page > 0 {
        actions.push(view.action("Previous Page", "page", json!(page - 1)));
    }
    if more {
        actions.push(view.action("Next Page", "page", json!(page + 1)));
    }
}

fn is_favorite(store: &Value, pkg: &Value) -> bool {
    values(&store[FAVORITES]).any(|item| item["name"] == pkg["name"])
}

fn package_row(
    view: &mut View,
    prefs: &Value,
    pkg: &Value,
    favorite: bool,
    common: &[String],
) -> Value {
    let name = text(pkg, "name");
    let version = text(pkg, "version");
    let repository = repo_url(text(&pkg["links"], "repository"));
    let homepage =
        web_link(text(&pkg["links"], "homepage")).filter(|url| Some(url) != repository.as_ref());
    let mut links = vec![
        (
            "npmPackagePage",
            "Open npm Package Page",
            format!("https://www.npmjs.com/package/{name}"),
        ),
        (
            "skypackPackagePage",
            "Skypack Package Page",
            format!("https://www.skypack.dev/view/{name}"),
        ),
        (
            "npmxPackagePage",
            "Open npmx Package Page",
            format!("https://npmx.dev/package/{name}"),
        ),
    ];
    if let Some(repo) = &repository {
        links.insert(0, ("openRepository", "Open Repository", repo.to_string()));
    }
    if let Some(home) = homepage {
        links.push(("openHomepage", "Open Homepage", home.to_string()));
    }
    let preferred = prefs["defaultOpenAction"]
        .as_str()
        .unwrap_or("openRepository");
    links.sort_by_key(|(key, _, _)| *key != preferred);
    let mut actions: Vec<_> = links
        .into_iter()
        .map(|(_, title, url)| view.action(title, "open-package", json!({"url":url,"package":pkg})))
        .collect();

    if let Some(repo) = repository {
        if let Some(slug) = repo_slug(&repo) {
            match repo.host_str() {
                Some("github.com") => {
                    actions.push(view.action(
                        "Open Changelog",
                        "open",
                        format!("https://github.com/{slug}/releases"),
                    ));
                    actions.push(view.action(
                        "View README",
                        "readme",
                        json!({"repo":slug,"name":name}),
                    ));
                    actions.push(view.action(
                        "View Code in GitHub.dev",
                        "open",
                        format!("https://github.dev/{slug}"),
                    ));
                    actions.push(view.action(
                        "View in CodeSandbox",
                        "open",
                        format!("https://codesandbox.io/s/github/{slug}"),
                    ));
                }
                Some("gitlab.com") => actions.push(view.action(
                    "View in CodeSandbox",
                    "open",
                    format!("https://codesandbox.io/s/gitlab/{slug}"),
                )),
                _ => {}
            }
        }
    }
    for (title, url) in [
        (
            "Open Bundlephobia",
            format!("https://bundlephobia.com/package/{name}"),
        ),
        (
            "Open Snyk Vulnerability Check",
            format!("https://snyk.io/vuln/npm:{name}"),
        ),
        ("Open Esm.sh URL", format!("https://esm.sh/{name}")),
    ] {
        actions.push(view.action(title, "open", url));
    }
    let default = prefs["defaultCopyAction"].as_str().unwrap_or("npm");
    let secondary = prefs["secondaryCopyAction"].as_str().unwrap_or("yarn");
    let mut managers = MANAGERS.to_vec();
    managers.sort_by_key(|(id, _, _)| {
        if *id == default {
            0
        } else if *id == secondary {
            1
        } else {
            2
        }
    });
    for (id, label, verb) in managers {
        let action = view.action(
            &format!("Copy {label} Install Command"),
            "copy",
            format!("{id} {verb} {name}"),
        );
        let (primary, alt) = if cfg!(windows) {
            ("ctrl", "alt")
        } else {
            ("cmd", "opt")
        };
        let modifiers = if id == default {
            Some(["shift", primary])
        } else if id == secondary {
            Some([alt, primary])
        } else {
            None
        };
        if let Some(modifiers) = modifiers {
            view.actions.last_mut().expect("action just inserted")["shortcut"] =
                json!({"key":"c","modifiers":modifiers});
        }
        actions.push(action);
    }
    actions.push(view.action("Copy Package Name", "copy", name));
    if !version.is_empty() {
        actions.push(view.action("Copy Version", "copy", version));
    }
    let (title, operation) = if favorite {
        ("Remove from Favorites", "remove-favorite")
    } else {
        ("Add to Favorites", "add-favorite")
    };
    actions.push(view.action(title, operation, pkg.clone()));
    actions.extend(common.iter().cloned());

    let mut subtitle = text(pkg, "description").to_owned();
    if !version.is_empty() {
        subtitle = if subtitle.is_empty() {
            format!("v{version}")
        } else {
            format!("v{version} · {subtitle}")
        };
    }
    let mut item = row(&format!("package:{name}"), name, &subtitle, actions);
    let mut accessories = Vec::new();
    if favorite {
        accessories.push(json!({"text":"Favorite"}));
    }
    if let Some(count) = pkg["downloads"].as_u64() {
        accessories.push(json!({"text":format!("{count} downloads/week")}));
    }
    item["props"]["accessories"] = json!(accessories);
    item
}
