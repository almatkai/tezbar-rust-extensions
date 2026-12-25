//! Sites served by Laravel Valet, which exists only for macOS.
//!
//! Sites, certificates and logs are read from Valet's own folder. Changes are made by `valet`.
use crate::process::Call;
use crate::{job, kit, places};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Site {
    name: String,
    path: String,
    url: String,
    secured: bool,
}

fn valet_home() -> PathBuf {
    places::home().join(".config").join("valet")
}

fn homebrew() -> PathBuf {
    if places::TEST_BUILD {
        return places::home().join("homebrew");
    }
    let apple = PathBuf::from("/opt/homebrew");
    if apple.is_dir() { apple } else { "/usr/local".into() }
}

fn valet() -> Option<PathBuf> {
    let home = places::home();
    let own = [".composer/vendor/bin/valet", ".config/composer/vendor/bin/valet"].map(|path| home.join(path));
    own.into_iter().find(|path| path.is_file()).or_else(|| places::program("valet"))
}

fn config() -> Result<Value, String> {
    let path = valet_home().join("config.json");
    let text = std::fs::read_to_string(&path).map_err(|_| "Valet's settings were not found. Install Valet and run valet install in Terminal, then refresh.")?;
    serde_json::from_str(&text).map_err(|_| format!("Valet's settings in {} are not valid JSON", short(&path)))
}

fn short(path: &Path) -> String {
    path.strip_prefix(places::home()).map_or_else(|_| path.display().to_string(), |rest| format!("~/{}", rest.display()))
}

/// A running Valet has a socket; older versions made it a link.
fn running() -> bool {
    valet_home().join("valet.sock").exists()
}

fn folder_sites(folder: &Path, tld: &str, certificates: &[String]) -> Vec<Site> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut sites: Vec<Site> = entries
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok().filter(|name| !name.starts_with('.'))?;
            // A link whose project was deleted has no real path.
            let path = entry.path().canonicalize().ok().filter(|path| path.is_dir())?;
            let secured = certificates.iter().any(|c| *c == format!("{name}.{tld}.crt"));
            let url = format!("{}://{name}.{tld}", if secured { "https" } else { "http" });
            Some(Site { path: path.display().to_string(), url, secured, name })
        })
        .collect();
    sites.sort_by_cached_key(|site| site.name.to_lowercase());
    sites
}

/// Linked sites first, then the folders inside the parked ones.
fn sites() -> Result<Vec<Site>, String> {
    let config = config()?;
    let tld = config["tld"].as_str().or_else(|| config["domain"].as_str()).unwrap_or("test").trim_start_matches('.');
    let certificates: Vec<String> = std::fs::read_dir(valet_home().join("Certificates"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    let linked = valet_home().join("Sites");
    let mut found = folder_sites(&linked, tld, &certificates);
    for path in config["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(places::expand).filter(|p| *p != linked) {
        for site in folder_sites(&path, tld, &certificates) {
            if found.iter().all(|known| known.name != site.name) {
                found.push(site);
            }
        }
    }
    Ok(found)
}

fn logs() -> Vec<(String, PathBuf)> {
    let brew = homebrew().join("var").join("log");
    let mut all = vec![
        ("php-fpm".to_owned(), brew.join("php-fpm.log")),
        ("nginx".to_owned(), valet_home().join("Log").join("nginx-error.log")),
        ("mailhog".to_owned(), brew.join("mailhog.log")),
        ("redis".to_owned(), brew.join("redis.log")),
    ];
    let own = config().unwrap_or_default();
    for (name, path) in own["logs"].as_object().into_iter().flatten() {
        let Some(path) = path.as_str().map(places::expand) else { continue };
        all.retain(|(known, _)| known != name);
        all.push((name.clone(), path));
    }
    all
}

/// The last lines of a file, however large it is.
fn tail(path: &Path) -> Result<String, String> {
    const PART: u64 = 64 * 1024;
    let read = || {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(PART)))?;
        let mut bytes = vec![];
        file.take(PART).read_to_end(&mut bytes)?;
        Ok::<_, std::io::Error>(bytes)
    };
    let bytes = read().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "This log does not exist yet.".to_owned(),
        _ => format!("This log cannot be read: {error}"),
    })?;
    let text = crate::process::plain(&String::from_utf8_lossy(&bytes));
    let lines: Vec<&str> = text.lines().collect();
    let last = lines[lines.len().saturating_sub(30)..].join("\n");
    Ok(if last.trim().is_empty() { "The log is empty.".into() } else { last })
}

fn readme(site: &Site) -> String {
    let path = ["README.md", "readme.md", "Readme.md"].iter().map(|name| Path::new(&site.path).join(name)).find(|path| path.is_file());
    let text = path.and_then(|path| {
        let mut bytes = vec![];
        std::fs::File::open(path).ok()?.take(200_000).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    });
    text.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "*This project has no README.md.*".into())
}

// ------------------------------------------------------------------ screens

fn put(state: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(state) = state.as_object_mut() {
        state.insert(key.into(), value.into());
    }
}

fn service_actions(view: &mut View, up: bool) -> Vec<String> {
    let mut actions = vec![];
    if job::running() {
        actions.push(view.action("Show Running Change", "progress", Value::Null));
    }
    actions.push(if up { view.action("Stop Valet", "stop", Value::Null) } else { view.action("Start Valet", "start", Value::Null) });
    actions.push(view.action("Restart Valet", "restart", Value::Null));
    actions.push(view.action("View Logs", "logs", Value::Null));
    actions.push(view.action("Refresh", "reload", Value::Null));
    actions
}

fn site_actions(view: &mut View, site: &Site) -> Vec<String> {
    let secure = if site.secured { ("Unsecure Site", "unsecure") } else { ("Secure Site", "secure") };
    vec![
        view.action(secure.0, secure.1, site.name.as_str()),
        view.action("Show in Finder", "reveal", site.path.as_str()),
        view.action("Open With", "apps", site.path.as_str()),
        view.action("Copy Site Path", "copy", site.path.as_str()),
    ]
}

async fn main_list(state: &mut Value) -> CoreResult {
    let query = ui::text(state, "query").to_owned();
    let (found, up) = kit::blocking(|| (sites(), running())).await?;
    let mut view = View::default();
    let services = service_actions(&mut view, up);
    let refresh = services.last().cloned().unwrap_or_default();
    let mut sections = vec![];
    match found {
        Err(reason) => sections.push(kit::nothing("Laravel Valet is not set up", &reason, &[refresh])),
        Ok(all) => {
            if query.trim().is_empty() {
                let row = |view: &mut View, verb: &str, title: &str, about: &str, icon: &str| {
                    let action = view.action(title, verb, Value::Null);
                    kit::row(verb, title, about, icon, &[], vec![action])
                };
                let first = if up {
                    row(&mut view, "stop", "Stop Valet", "Valet is running", "Circle")
                } else {
                    row(&mut view, "start", "Start Valet", "Valet is not running", "Warning")
                };
                let restart = row(&mut view, "restart", "Restart Valet", "", "Gear");
                let logs = row(&mut view, "logs", "View Logs", "", "Document");
                sections.push(ui::section("Commands", vec![first, restart, logs]));
            }
            let fits: Vec<&Site> = all.iter().filter(|s| kit::matches(&query, &format!("{} {}", s.url, s.path))).collect();
            let rows: Vec<Value> = fits.iter().take(kit::PAGE).map(|site| {
                let mut actions = vec![view.action("Open in Browser", "open", site.url.as_str()), view.action("Show Details", "details", json!(site))];
                actions.extend(site_actions(&mut view, site));
                actions.extend(services.iter().cloned());
                let title = site.url.split("://").nth(1).unwrap_or(&site.name);
                let mark = if site.secured { "Secured" } else { "Not secured" };
                kit::row(&site.path, title, &short(Path::new(&site.path)), "Folder", &[mark], actions)
            }).collect();
            if !rows.is_empty() {
                let head = if fits.len() > kit::PAGE { format!("First {} of {} Sites", kit::PAGE, fits.len()) } else { "Sites".into() };
                sections.push(ui::section(&head, rows));
            } else if !query.trim().is_empty() {
                sections.push(kit::nothing("Nothing found", "No site has these words.", &[refresh]));
            }
        }
    }
    put(state, "screen", "list");
    Ok(view.finish(state, "Valet Sites", kit::list("Search sites", sections)))
}

fn details(site: &Site, text: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.action("Open in Browser", "open", site.url.as_str())];
    actions.extend(site_actions(&mut view, site));
    let facts = [
        ("Name", site.name.clone()),
        ("Address", site.url.clone()),
        ("Folder", short(Path::new(&site.path))),
        ("Secured", if site.secured { "Yes" } else { "No" }.to_owned()),
    ];
    let mut root = kit::with_facts(kit::detail(&ui::bounded(text, 200_000), &actions), &facts);
    kit::back(&mut view, &mut root);
    put(state, "screen", "details");
    view.finish(state, &site.name, root)
}

async fn log_list(state: &mut Value) -> CoreResult {
    let all = kit::blocking(logs).await?;
    let mut view = View::default();
    let rows = all.iter().map(|(name, path)| {
        let path = path.display().to_string();
        let actions = vec![
            view.action("View Log", "log", json!([name, path])),
            view.action("Show in Finder", "reveal", path.as_str()),
            view.action("Copy Path", "copy", path.as_str()),
        ];
        kit::row(&path, name, &short(Path::new(&path)), "Document", &[], actions)
    }).collect();
    let mut root = kit::list("Logs", rows);
    kit::back(&mut view, &mut root);
    put(state, "screen", "logs");
    Ok(view.finish(state, "Valet Logs", root))
}

/// The end of a log. `None` when nothing changed since it was drawn last.
async fn log(state: &mut Value, again: bool) -> Result<Option<Value>, String> {
    let (name, path) = (ui::text(&state["log"], "name").to_owned(), PathBuf::from(ui::text(&state["log"], "path")));
    let shown = path.clone();
    let text = kit::blocking(move || tail(&path)).await?.unwrap_or_else(|reason| reason);
    if again && state["text"] == text.as_str() {
        return Ok(None);
    }
    let mut view = View::default();
    let actions = [view.action("Copy Log", "copy", text.as_str()), view.action("Show in Finder", "reveal", shown.display().to_string())];
    let mut root = kit::detail(&format!("{}\n\n{}", ui::escape_markdown(&short(&shown)), kit::fence(&text)), &actions);
    let back = view.callback("logs", Value::Null);
    kit::set(&mut root, "backActionId", back);
    put(state, "screen", "log");
    put(state, "text", text);
    Ok(Some(view.finish(state, &format!("{name} log"), root)))
}

async fn app_list(ctx: &ExtensionContext, state: &mut Value, query: &str) -> CoreResult {
    let path = ui::text(state, "target").to_owned();
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let mut view = View::default();
    let fits = apps.as_array().into_iter().flatten().filter(|app| !ui::text(app, "path").is_empty() && kit::matches(query, ui::text(app, "name")));
    let mut rows: Vec<Value> = fits.take(kit::PAGE).map(|app| {
        let action = view.action("Open", "with-app", json!({"path": path, "appPath": app["path"]}));
        kit::row(ui::text(app, "path"), ui::text(app, "name"), "", "Square", &[], vec![action])
    }).collect();
    if rows.is_empty() {
        rows.push(kit::nothing("No applications found", "Try another name.", &[]));
    }
    let mut root = kit::list("Search applications", vec![ui::section(&format!("Open {} with", short(Path::new(&path))), rows)]);
    kit::back(&mut view, &mut root);
    put(state, "screen", "apps");
    Ok(view.finish(state, "Open With", root))
}

// ------------------------------------------------------------------ changes

async fn run(ctx: &ExtensionContext, title: &str, args: Vec<String>, done: String) -> Result<(), String> {
    let program = valet().ok_or("The valet program was not found. Install it with composer global require laravel/valet.")?;
    job::start(ctx, title, |job| async move {
        let mut path = std::ffi::OsString::from(homebrew().join("bin"));
        for folder in [":/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:", &places::home().join(".composer/vendor/bin").display().to_string()] {
            path.push(folder);
        }
        let mut call = Call::new(&program, &args).seconds(280).tail(&job.tail);
        if !places::TEST_BUILD {
            call = call.variable("PATH", path);
        }
        let output = call.run().await?;
        let changed = match args.as_slice() {
            [verb, name] => sites()?.iter().any(|site| site.name == *name && site.secured == (verb == "secure")),
            _ => true,
        };
        if output.success && changed {
            return Ok(done);
        }
        let reason = output.reason();
        // There is no terminal in which sudo could ask for the password.
        Err(if reason.contains("sudo") || reason.contains("password") {
            "Valet needs your password for this. Run valet trust once in Terminal, then try again.".into()
        } else {
            format!("Valet: {reason}")
        })
    })
    .await
}

async fn act(ctx: &ExtensionContext, verb: &str, data: Value, state: &mut Value) -> CoreResult {
    let text = data.as_str().unwrap_or_default();
    match verb {
        "open" => return ui::open_url(ctx, text).await,
        "copy" => return ui::copy_text(ctx, text, "Copied").await,
        "reveal" if Path::new(text).exists() => return kit::reveal(ctx, text).await,
        "reveal" => return Err("This file does not exist yet.".into()),
        "back" | "reload" => {
            put(state, "query", "");
            return main_list(state).await;
        }
        "details" => {
            let site: Site = serde_json::from_value(data).unwrap_or_default();
            let about = site.clone();
            let text = kit::blocking(move || readme(&about)).await?;
            return Ok(details(&site, &text, state));
        }
        "logs" => return log_list(state).await,
        "log" => {
            put(state, "log", json!({"name": data[0], "path": data[1]}));
            return Ok(log(state, false).await?.unwrap_or_else(sdk::unchanged));
        }
        "apps" => {
            put(state, "target", text);
            return app_list(ctx, state, "").await;
        }
        "with-app" => {
            kit::effect(ctx, "host.shell.openWithApp", data).await?;
            return Ok(sdk::unchanged());
        }
        "progress" => return job::show(ctx, state),
        "cancel-job" => return job::cancel(ctx, state, "Valet may be left half changed. Restart it to repair it.").await,
        "start" => run(ctx, "Starting Valet", vec!["start".into()], "Valet is running".into()).await?,
        "restart" => run(ctx, "Restarting Valet", vec!["restart".into()], "Valet was restarted".into()).await?,
        "stop" => {
            if !kit::confirm(ctx, "Stop Valet?", "Your local sites stop working until you start it again.", "Stop").await? {
                return Ok(sdk::unchanged());
            }
            run(ctx, "Stopping Valet", vec!["stop".into()], "Valet is stopped".into()).await?;
        }
        "secure" | "unsecure" if text.is_empty() || text.starts_with('-') => return Err("Valet cannot use this name".into()),
        "secure" => run(ctx, &format!("Securing {text}"), vec!["secure".into(), text.into()], format!("{text} uses HTTPS now")).await?,
        "unsecure" => run(ctx, &format!("Unsecuring {text}"), vec!["unsecure".into(), text.into()], format!("{text} uses HTTP now")).await?,
        _ => return Ok(sdk::unchanged()),
    }
    job::show(ctx, state)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            main_list(state).await
        }
        "extension:search-text-changed" => {
            let query = ui::bounded(ui::text(payload, "searchText"), 200);
            match ui::text(state, "screen") {
                "list" => {
                    put(state, "query", query);
                    main_list(state).await
                }
                "apps" => app_list(ctx, state, &query).await,
                _ => Ok(sdk::unchanged()),
            }
        }
        "extension:refresh-session" => match ui::text(state, "screen") {
            "job" => job::refresh(state),
            "log" => Ok(log(state, true).await?.unwrap_or_else(sdk::unchanged)),
            _ => Ok(sdk::unchanged()),
        },
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, &verb, data, state).await,
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_come_from_folders_and_links() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("code");
        for name in ["Блог", "shop", ".hidden"] {
            std::fs::create_dir_all(folder.join(name)).unwrap();
        }
        std::fs::write(folder.join("file.txt"), "").unwrap();
        std::os::unix::fs::symlink(folder.join("shop"), folder.join("alias")).unwrap();
        std::os::unix::fs::symlink(folder.join("gone"), folder.join("broken")).unwrap();
        let found = folder_sites(&folder, "test", &["shop.test.crt".into()]);
        let brief: Vec<(&str, &str)> = found.iter().map(|s| (s.name.as_str(), s.url.as_str())).collect();
        assert_eq!(brief, [("alias", "http://alias.test"), ("shop", "https://shop.test"), ("Блог", "http://Блог.test")]);
        assert_eq!(found[0].path, found[1].path);
        assert!(folder_sites(&temp.path().join("none"), "test", &[]).is_empty());
    }

    #[test]
    fn only_the_end_of_a_log_is_read() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("a.log");
        assert!(tail(&path).is_err_and(|reason| reason.contains("does not exist")));
        std::fs::write(&path, "").unwrap();
        assert_eq!(tail(&path).unwrap(), "The log is empty.");
        std::fs::write(&path, "строка\n".repeat(20_000) + "last").unwrap();
        let text = tail(&path).unwrap();
        assert!(text.ends_with("\nlast") && text.lines().count() == 30, "{text}");
    }
}
