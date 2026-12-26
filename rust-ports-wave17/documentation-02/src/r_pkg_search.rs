//! R packages: the search of r-pkg.org, links and the code that installs a package.
use crate::kit::{self, text, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web, web::Request};

const SERVICE: &str = "r-pkg.org";

/// A name of a package or a repository; anything else could change the code it is put into.
fn plain(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The names in a field such as "R (>= 4.1), cli (*)".
fn names(value: &Value) -> Vec<String> {
    let parts = value.as_str().unwrap_or_default().split(',').map(|part| ui::clean_line(&part.replace("(*)", ""), 300));
    parts.filter(|part| !part.is_empty()).collect()
}

/// "owner/name" of a repository at GitHub.
fn github(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok().filter(|url| matches!(url.host_str(), Some("github.com" | "www.github.com")))?;
    let mut parts = url.path_segments()?;
    let (owner, name) = (parts.next()?, parts.next()?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    (plain(owner) && plain(name)).then(|| format!("{owner}/{name}"))
}

/// What the screens need of a search result.
fn package(hit: &Value, query: &str) -> Option<(f64, Value)> {
    let source = &hit["_source"];
    let name = source["Package"].as_str().filter(|name| plain(name))?;
    let mut links: Vec<String> = text(source, "URL").split(|c: char| c == ',' || c.is_whitespace()).filter_map(web::safe_link).collect();
    let code = |link: &String| link.contains("github.com") || link.contains("gitlab.com");
    let repo = links.iter().position(code).map(|at| links.remove(at));
    // A package whose only page is its repository has that as its home.
    let home = links.into_iter().next().or_else(|| repo.clone());
    let authors: Vec<String> = text(source, "Author").split(",\n").map(|author| ui::clean_line(author, 500)).filter(|author| !author.is_empty()).collect();
    let date = [&source["Date"], &source["Date/Publication"]].into_iter().map(kit::show).find(|date| !date.is_empty()).unwrap_or_default();
    let made = json!({
        "name": name, "version": kit::show(&source["Version"]), "title": kit::show(&source["Title"]), "about": text(source, "Description"),
        "date": date.split([' ', 'T']).next(), "downloads": source["downloads"].as_u64().unwrap_or_default(),
        // The package counts itself.
        "users": source["revdeps"].as_u64().unwrap_or_default().saturating_sub(1),
        "depends": names(&source["Depends"]), "imports": names(&source["Imports"]), "suggests": names(&source["Suggests"]),
        "system": names(&source["SystemRequirements"]), "authors": authors,
        "home": home, "repo": repo, "bugs": web::safe_link(text(source, "BugReports")), "github": repo.as_deref().and_then(github),
    });
    let score = hit["_score"].as_f64().unwrap_or_default() + if name == query { 100.0 } else { 0.0 };
    Some((score, made))
}

/// Code that installs a package: from CRAN with R itself, with the chosen helper, and the
/// version under development. The default way comes first.
fn installs(package: &Value, settings: &Value) -> Vec<(String, &'static str)> {
    let name = text(package, "name");
    let (cran, development) = match text(settings, "helper") {
        "remotes" => ("remotes::install_cran", "remotes::install_github"),
        "devtools" => ("devtools::install_cran", "devtools::install_github"),
        "pacman" => ("pacman::p_install", "pacman::p_install_gh"),
        _ => ("pak::pak", "pak::pak"),
    };
    let base = format!("install.packages(\"{name}\")");
    let other = format!("{cran}(\"{name}\")");
    let mut ways = if settings["way"] == "alt" { vec![(other, "shift"), (base, "opt")] } else { vec![(base, "shift"), (other, "opt")] };
    if let Some(repository) = package["github"].as_str() {
        ways.push((format!("{development}(\"{repository}\")"), ""));
    }
    ways
}

fn actions(view: &mut View, package: &Value, settings: &Value, with_description: bool) -> Vec<String> {
    let name = text(package, "name");
    let cran = format!("https://cran.r-project.org/package={name}");
    let (home, repo) = (text(package, "home"), text(package, "repo"));
    let wanted = match text(settings, "open") {
        "openURL" if home.is_empty() => "openCRAN",
        wanted => wanted,
    };
    let mut links = vec![
        ("openRpkg", "Open on r-pkg.org", format!("https://r-pkg.org/pkg/{name}")),
        ("openCRAN", "Open on CRAN", cran.clone()),
        ("openURL", "Open Homepage", home.to_owned()),
        ("openRepo", "Open Repo", repo.to_owned()),
        ("", "Open CRAN Check Results", format!("https://cran.rstudio.com/web/checks/check_results_{name}.html")),
        ("openBug", "Open Bugs", text(package, "bugs").to_owned()),
    ];
    links.sort_by_key(|(id, ..)| id.is_empty() || *id != wanted);
    links.push(("", "r-pkg.org Search Results", format!("https://r-pkg.org/search.html?q={name}")));
    let mut ids: Vec<String> = links.iter().filter(|(.., url)| !url.is_empty()).map(|(_, title, url)| kit::open(view, title, url)).collect();
    if with_description {
        ids.push(view.action("Description", "push", json!({"package": package})));
        kit::shortcut(view, &[], "arrowRight");
    }
    let own_home = !home.is_empty() && home != cran && home != repo;
    if own_home {
        ids.push(kit::copy(view, "Copy Home URL", home, "Home URL copied"));
        kit::shortcut(view, &["cmd", "shift"], ",");
    }
    ids.push(kit::copy(view, "Copy CRAN URL", &cran, "CRAN URL copied"));
    kit::shortcut(view, &["cmd", "shift"], ".");
    if !repo.is_empty() {
        ids.push(kit::copy(view, "Copy Repo URL", repo, "Repo URL copied"));
        if !own_home {
            kit::shortcut(view, &["cmd", "shift"], ",");
        }
    }
    for (code, key) in installs(package, settings) {
        ids.push(kit::copy(view, &format!("Copy {code}"), &code, "Code copied"));
        if !key.is_empty() {
            kit::shortcut(view, &[key, "cmd"], "c");
        }
    }
    ids
}

fn describe(package: &Value) -> String {
    let list = |name: &str| kit::array(&package[name]).iter().map(kit::md).collect::<Vec<_>>();
    let mut out = format!("# {}\n## {}\n\n{}\n\n## Dependencies\n\n", kit::md(&package["name"]), kit::md(&package["title"]), ui::escape_markdown(text(package, "about")));
    let before = out.len();
    for (name, title) in [("depends", "Depends"), ("imports", "Imports"), ("suggests", "Suggests"), ("system", "System Requirements")] {
        let names = list(name);
        if !names.is_empty() {
            out += &format!("**{title}:** {}\n\n", names.join(", "));
        }
    }
    if out.len() == before {
        out += "None\n\n";
    }
    out += "## Authors\n\n";
    for author in list("authors") {
        out += &format!("- {author}\n");
    }
    out
}

struct Packages;

impl App for Packages {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "remote"})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let settings = &payload["preferences"];
        screen["settings"] = json!({"way": text(settings, "defaultCopyAction"), "helper": text(settings, "defaultAlternateInstall"), "open": text(settings, "defaultOpenAction")});
        if screen["package"].is_object() {
            return Ok(());
        }
        let query = text(screen, "query").to_owned();
        screen["rows"] = json!([]);
        let words: Vec<String> = query.split_whitespace().map(sdk::encode_component).collect();
        if words.is_empty() {
            return Ok(());
        }
        let url = format!("https://search.r-pkg.org/package/_search?q={}&size=25", words.join("+"));
        let reply = kit::read(|| Request::get(&url).follow()).await?;
        if reply.status == 400 {
            return Err(Fault::titled("This Cannot Be Searched For", "The search reads signs such as ( / : in a special way. Leave them out."));
        }
        let answer = kit::judge(&reply, SERVICE)?;
        let mut found: Vec<(f64, Value)> = kit::rows(&answer["hits"]["hits"], SERVICE)?.iter().filter_map(|hit| package(hit, &query)).collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        screen["rows"] = found.into_iter().map(|(_, package)| package).collect::<Vec<_>>().into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let settings = &screen["settings"];
        let package = &screen["package"];
        if package.is_object() {
            let count = |names: &[&str]| names.iter().map(|name| kit::array(&package[*name]).len()).sum::<usize>().to_string();
            let facts = vec![
                Fact::Label("Version", kit::show(&package["version"])),
                Fact::Label("Updated", kit::show(&package["date"])),
                Fact::Label("Downloads", kit::show(&package["downloads"])),
                Fact::Label("Dependencies", count(&["depends", "imports"])),
                Fact::Label("Reverse Dependencies", kit::show(&package["users"])),
            ];
            let mut ids = actions(view, package, settings, false);
            ids.push(view.action("Back to package search results", "back", Value::Null));
            kit::shortcut(view, &[], "arrowLeft");
            return (format!("rpkg > {}", text(package, "name")), kit::detail(&describe(package), facts, ids));
        }
        let mut rows = vec![];
        for package in kit::array(&screen["rows"]) {
            let name = text(package, "name");
            let ids = actions(view, package, settings, true);
            rows.push(Row { id: name, title: name, subtitle: text(package, "title"), icon: kit::icon("arrowright", "blue"), extras: vec![format!("v{}", text(package, "version"))], actions: ids }.build());
        }
        if rows.is_empty() {
            let (title, message) = if text(screen, "query").is_empty() { ("Search R Packages", "Type a name or a topic.") } else { ("No Packages Found", "Try another word.") };
            rows.push(kit::nothing(title, message, &[]));
        }
        ("Search R Packages".into(), kit::list(rows, kit::props(screen, "Search packages, like \"tidyverse\"…", false)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Packages, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repositories_are_told_from_homepages() {
        let made = |url: &str| {
            let (_, package) = package(&json!({"_source": {"Package": "a", "URL": url}}), "").unwrap();
            [&package["home"], &package["repo"], &package["github"]].map(kit::show)
        };
        assert_eq!(made("https://a.example.org,\nhttps://github.com/acme/a.git"), ["https://a.example.org/", "https://github.com/acme/a.git", "acme/a"]);
        assert_eq!(made("https://gitlab.com/acme/a"), ["https://gitlab.com/acme/a", "https://gitlab.com/acme/a", ""]);
        assert_eq!(made("https://github.com/acme"), ["https://github.com/acme", "https://github.com/acme", ""]);
        assert_eq!(made("https://github.com/a%22b/c"), ["https://github.com/a%22b/c", "https://github.com/a%22b/c", ""]);
        assert_eq!(made("javascript:alert(1)"), ["", "", ""]);
    }

    #[test]
    fn fields_are_read_and_odd_names_left_out() {
        assert_eq!(names(&json!("R (>= 4.1), cli (*),\nпакет, ")), ["R (>= 4.1)", "cli", "пакет"]);
        for name in ["", "a\")", "a b", "../x", "ж"] {
            assert!(package(&json!({"_source": {"Package": name}}), "").is_none(), "{name}");
        }
        assert!(package(&json!({"_source": 5}), "").is_none());
        let (score, made) = package(&json!({"_score": 2.5, "_source": {"Package": "a", "revdeps": 0, "Date/Publication": "2026-01-02 10:00:00 UTC"}}), "a").unwrap();
        assert_eq!((score, &made["users"], &made["date"]), (102.5, &json!(0), &json!("2026-01-02")));
    }

    #[test]
    fn the_default_way_to_install_comes_first() {
        let package = json!({"name": "a", "github": "acme/a"});
        let code = |way: &str, helper: &str| installs(&package, &json!({"way": way, "helper": helper})).into_iter().map(|(code, _)| code).collect::<Vec<_>>();
        assert_eq!(code("base", "pak"), ["install.packages(\"a\")", "pak::pak(\"a\")", "pak::pak(\"acme/a\")"]);
        assert_eq!(code("alt", "pacman"), ["pacman::p_install(\"a\")", "install.packages(\"a\")", "pacman::p_install_gh(\"acme/a\")"]);
    }
}
