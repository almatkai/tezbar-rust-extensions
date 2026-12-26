//! Fisher: the plugins of the Fish shell. The `fisher` function of the user's own shell does the
//! work; its fixed commands get the name of a plugin through a variable, never as shell text.
use crate::kit::{self, text, After, App, Choice, Fault, Page, Row, View};
use crate::net::Service;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{tool, web::Request};
use tokio::io::{AsyncRead, AsyncReadExt};

const REGISTRY: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/fisher/plugin-registry.json";
const HOMEPAGE: &str = "https://github.com/jorgebucaran/fisher";
/// The plugin manager itself, which is a plugin too.
const CORE: &str = "jorgebucaran/fisher";
const PLACES: [&str; 5] = ["/opt/homebrew/bin/fish", "/usr/local/bin/fish", "/usr/bin/fish", "/bin/fish", "/snap/bin/fish"];
const VARIABLE: &str = "TEZBAR_FISHER_PLUGIN";
const KEEP: i64 = 24 * 60 * 60;

fn fish() -> Option<PathBuf> {
    // A build for tests finds only the program that a test made.
    let given = std::env::var_os("PATH").filter(|_| !cfg!(feature = "fixture-network")).unwrap_or_default();
    let given = std::env::split_paths(&given).filter(|folder| folder.is_absolute()).map(|folder| folder.join("fish"));
    given.chain(PLACES.map(tool::system)).find(|path| path.is_file())
}

/// Ends a program and everything it started, unless it finished by itself.
struct Tree(Option<u32>);

impl Drop for Tree {
    fn drop(&mut self) {
        let Some(root) = self.0.filter(|_| cfg!(unix)) else { return };
        let (mut all, mut parents) = (vec![], vec![root.to_string()]);
        while !parents.is_empty() && all.len() < 1000 {
            let mut finder = std::process::Command::new("/usr/bin/pgrep");
            finder.args(["-P", &parents.join(",")]).stdin(Stdio::null()).stderr(Stdio::null());
            let children = finder.output().map(|found| String::from_utf8_lossy(&found.stdout).split_whitespace().map(str::to_owned).collect());
            all.append(&mut parents);
            parents = children.unwrap_or_default();
        }
        let mut killer = std::process::Command::new("/bin/kill");
        let _ = killer.arg("-KILL").args(all).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

struct Output {
    ok: bool,
    out: String,
    err: String,
}

/// Reads to the end, so that the program never blocks on a full pipe, and keeps the beginning.
async fn listen(mut from: impl AsyncRead + Unpin) -> String {
    let (mut buffer, mut kept) = (vec![0u8; 16 * 1024], vec![]);
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        if kept.len() < 512 * 1024 {
            kept.extend(buffer.iter().take(count));
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Runs one of the fixed commands in a login shell, which knows the user's own functions.
async fn run(command: &str, plugin: &str, seconds: u64) -> Result<Output, Fault> {
    let missing = || {
        Fault::titled("Fish Was Not Found", "Install the Fish shell first, for example with \"brew install fish\", then refresh.").with("Open the Website of Fish", "open", "https://fishshell.com")
    };
    let program = fish().ok_or_else(missing)?;
    let failed = |error: std::io::Error| Fault::titled("Fish Did Not Start", kit::line(&error.to_string()));
    let mut child = tokio::process::Command::new(program)
        .args(["-l", "-c", command])
        .env(VARIABLE, plugin)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(failed)?;
    let mut tree = Tree(child.id());
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else { return Err("Fish did not start".into()) };
    let work = async { tokio::join!(child.wait(), listen(out), listen(err)) };
    let (status, out, err) = tokio::time::timeout(Duration::from_secs(seconds), work)
        .await
        .map_err(|_| Fault::titled("Fish Took Too Long", format!("It was stopped after {seconds} seconds. Refresh to see what was done.")))?;
    tree.0 = None;
    Ok(Output { ok: status.map_err(failed)?.success(), out, err })
}

fn listed(out: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for line in out.lines().map(kit::line) {
        // Something else may talk while the shell starts; a plugin has a slash and no spaces.
        if line.contains('/') && !line.contains(' ') && !found.contains(&line) {
            found.push(line);
        }
    }
    found
}

/// The reason in the last lines of an error.
fn reason(output: &Output) -> String {
    let lines: Vec<String> = output.err.lines().chain(output.out.lines()).map(|line| kit::line(&uncoloured(line))).filter(|line| !line.is_empty()).collect();
    lines.iter().rev().find(|line| line.starts_with("fisher:")).or(lines.first()).cloned().unwrap_or_else(|| "It gave no reason.".into())
}

fn uncoloured(text: &str) -> String {
    let (mut out, mut chars) = (String::new(), text.chars());
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
        }
    }
    out
}

async fn plugins() -> Result<Vec<String>, Fault> {
    let output = run("fisher list", "", 30).await?;
    // `fisher list` also ends with an error when nothing is installed.
    if !output.ok && output.err.to_lowercase().contains("unknown command") {
        return Err(Fault::titled("Fisher Is Not Installed", "Your Fish shell does not know the command \"fisher\". Install it as its page describes, then refresh.").with("Open the Page of Fisher", "open", HOMEPAGE));
    }
    if !output.ok && !output.err.trim().is_empty() {
        return Err(Fault::titled("No List of Plugins", format!("Fish said: {}", reason(&output))));
    }
    Ok(listed(&output.out))
}

/// The name without the version: `owner/repo@v2`.
fn bare(plugin: &str) -> &str {
    plugin.split_once('@').map_or(plugin, |(name, _)| name)
}

fn same(a: &str, b: &str) -> bool {
    bare(a).eq_ignore_ascii_case(bare(b))
}

/// `owner/repo` on GitHub, out of a name or an address.
fn repository(plugin: &str) -> Option<String> {
    let name = bare(plugin).trim_end_matches('/');
    let name = name.strip_prefix("https://").unwrap_or(name);
    let name = name.strip_prefix("github.com/").unwrap_or(name);
    let name = name.strip_suffix(".git").unwrap_or(name);
    let good = |part: &str| !part.is_empty() && !part.starts_with('.') && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    let (owner, repo) = name.split_once('/')?;
    (good(owner) && good(repo)).then(|| format!("{owner}/{repo}"))
}

/// The list of known plugins that the original extension comes with: `{name, description, url}`.
async fn registry(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    let known = |list: &Value| -> Vec<Value> { kit::array(list).iter().filter(|known| repository(text(known, "url")).is_some()).take(1000).cloned().collect() };
    let kept = known(&sdk::read_store(ctx, "registry").await.unwrap_or_default()["plugins"]);
    if !kept.is_empty() {
        return Ok(kept);
    }
    let service = Service { name: "GitHub", reason: |_| None, secret: String::new() };
    let found = known(&service.read(|| Request::get(REGISTRY).limit(512 * 1024)).await?);
    if found.is_empty() {
        return Err(Fault::titled("Unexpected Answer", "The list of known plugins could not be read."));
    }
    let keep = json!(found);
    let edit = move |store: &mut Value| {
        *store = json!({"plugins": keep});
        Ok(())
    };
    // Without a kept copy the list is loaded again next time.
    let _ = sdk::update_store(ctx, "registry", edit).await;
    Ok(found)
}

/// The entry for a plugin: the same repository, or else one with the same last part.
fn known<'a>(registry: &'a [Value], plugin: &str) -> Option<&'a Value> {
    let last = |name: &str| bare(name).rsplit('/').next().unwrap_or_default().to_lowercase();
    let exact = registry.iter().find(|known| repository(text(known, "url")).is_some_and(|name| same(&name, plugin)));
    exact.or_else(|| registry.iter().find(|known| repository(text(known, "url")).is_some_and(|name| last(&name) == last(plugin))))
}

/// Stars, last change and newest version of a repository, kept for a day.
async fn figures(ctx: &ExtensionContext, repository: &str, payload: &Value) -> Result<Value, Fault> {
    let now = chrono::Utc::now().timestamp();
    let name = repository.to_lowercase();
    let kept = sdk::read_store(ctx, "github").await.unwrap_or_default()[name.as_str()].clone();
    if kept["at"].as_i64().is_some_and(|at| (0..KEEP).contains(&(now - at))) {
        return Ok(kept);
    }
    let token = kit::pref(payload, "githubToken");
    if !token.is_empty() {
        kit::token(payload, "githubToken", "GitHub API Token", "")?;
    }
    let service = Service { name: "GitHub", reason: |answer| answer["message"].as_str().map(str::to_owned), secret: token.clone() };
    let ask = |address: String| {
        let token = token.clone();
        move || {
            // A repository that was renamed answers with a redirect on the same host.
            let request = Request::get(address.clone()).header("Accept", "application/vnd.github+json").limit(1024 * 1024);
            if token.is_empty() { request.follow() } else { request.bearer(&token) }
        }
    };
    let base = format!("https://api.github.com/repos/{repository}");
    let (about, release) = tokio::join!(service.ask(ask(base.clone())), service.ask(ask(format!("{base}/releases/latest"))));
    let about = about?;
    if matches!(about.status, 403 | 429) {
        return Err(Fault::setup("GitHub", "It limits how often it can be asked. A GitHub API token in the settings raises the limit."));
    }
    let about = service.judge(&about)?;
    // Many plugins have no release at all.
    let release = release.ok().filter(|reply| reply.ok()).and_then(|reply| reply.json().ok()).unwrap_or_default();
    let tag = text(&release, "tag_name");
    let found = json!({
        "stars": about["stargazers_count"].as_u64(), "updated": kit::day(text(&about, "updated_at")),
        "version": kit::line(tag.strip_prefix('v').unwrap_or(tag)), "at": now,
    });
    let keep = found.clone();
    let edit = move |store: &mut Value| {
        if let Some(all) = store.as_object_mut() {
            all.retain(|_, old| old["at"].as_i64().is_some_and(|at| (0..KEEP).contains(&(now - at))));
            all.insert(name, keep);
        }
        Ok(())
    };
    let _ = sdk::update_store(ctx, "github", edit).await;
    Ok(found)
}

/// Does one thing to one plugin, or updates all when there is no name, and checks the result.
async fn change(verb: &str, plugin: &str) -> Result<(), Fault> {
    let odd = plugin.starts_with('-') || plugin.len() > 1000 || plugin.contains(|c: char| c.is_control() || c.is_whitespace());
    let command = match verb {
        "install" => "fisher install $TEZBAR_FISHER_PLUGIN",
        "remove" => "fisher remove $TEZBAR_FISHER_PLUGIN",
        "update" if plugin.is_empty() => "fisher update",
        "update" => "fisher update $TEZBAR_FISHER_PLUGIN",
        _ => return Err(Fault::unknown()),
    };
    if odd || (plugin.is_empty() && verb != "update") {
        return Err(Fault::titled("Unusual Name", "Fisher cannot take this name from here. Use it in a terminal."));
    }
    let output = run(command, plugin, 150).await?;
    let name = if plugin.is_empty() { "the plugins" } else { plugin };
    let failed = |why: String| Fault::titled(&format!("Could Not {verb} {name}", verb = capitalised(verb)), why);
    if !output.ok {
        return Err(failed(reason(&output)));
    }
    // Fisher can fail to load a plugin and still report success.
    let there = verb == "update" || plugins().await?.iter().any(|other| same(other, plugin)) == (verb == "install");
    if there { Ok(()) } else { Err(failed(reason(&output))) }
}

fn capitalised(verb: &str) -> String {
    let mut chars = verb.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn address(plugin: &str) -> Option<String> {
    repository(plugin).map(|name| format!("https://github.com/{name}"))
}

struct Fisher;

impl App for Fisher {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": text(payload, "command"), "local": true, "filter": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["note"] = Value::Null;
        let (installed, registry) = tokio::join!(plugins(), registry(ctx));
        match text(screen, "kind") {
            "detail" => {
                let plugin = text(screen, "plugin").to_owned();
                match installed {
                    Ok(installed) => screen["installed"] = json!(installed.iter().any(|other| same(other, &plugin))),
                    Err(fault) => {
                        screen["installed"] = Value::Null;
                        screen["note"] = json!(format!("{}: {}", fault.title, fault.message));
                    }
                }
                let registry = registry.unwrap_or_default();
                screen["about"] = known(&registry, &plugin).map_or(Value::Null, |known| known["description"].clone());
                screen["figures"] = match repository(&plugin) {
                    Some(name) => figures(ctx, &name, payload).await.unwrap_or_else(|fault| json!({"problem": fault.message})),
                    None => Value::Null,
                };
            }
            "search-plugins" => {
                let (installed, note) = match installed {
                    Ok(installed) => (installed, Value::Null),
                    Err(fault) => (vec![], json!(format!("{}: {}", fault.title, fault.message))),
                };
                screen["note"] = note;
                screen["rows"] = registry?
                    .iter()
                    .filter_map(|known| {
                        let name = repository(text(known, "url"))?;
                        let there = installed.iter().any(|other| same(other, &name));
                        Some(json!({"plugin": name, "title": text(known, "name"), "about": text(known, "description"), "installed": there}))
                    })
                    .collect();
            }
            _ => {
                // The descriptions are a help only; the list is complete without them.
                let registry = registry.unwrap_or_default();
                let row = |plugin: &String| json!({"plugin": plugin, "title": plugin, "about": known(&registry, plugin).map_or("", |known| text(known, "description")), "core": same(plugin, CORE)});
                screen["rows"] = installed?.iter().map(row).collect();
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        if kind == "detail" {
            return detail(screen, view);
        }
        let filter = text(screen, "filter");
        let passes = |row: &Value| match kind {
            "list-installed-plugins" => row["core"] != true || filter == "all",
            "search-plugins" => row["installed"] != true || filter != "uninstalled",
            _ => row["core"] != true,
        };
        let query = text(screen, "query");
        let (found, more) = kit::chosen(screen, |row| passes(row) && kit::fits(query, &format!("{} {} {}", text(row, "plugin"), text(row, "title"), text(row, "about"))));
        let mut rows: Vec<Value> = vec![];
        if kind == "update-plugins" && !kit::array(&screen["rows"]).is_empty() && kit::fits(query, "Update All Plugins") {
            let actions = vec![view.action("Update All", "update", json!({"plugin": ""})), kit::refresh(view)];
            rows.push(Row { id: "all", title: "Update All Plugins", icon: kit::glyph("🔄"), actions, ..Row::default() }.build());
        }
        for (place, row) in found.into_iter().enumerate() {
            let plugin = text(row, "plugin");
            let mut actions = vec![match kind {
                "remove-plugin" => kit::danger(view, "Remove Plugin", "remove", json!({"plugin": plugin})),
                "update-plugins" => view.action("Update Plugin", "update", json!({"plugin": plugin})),
                _ => view.action("View Details", "push", json!({"kind": "detail", "plugin": plugin})),
            }];
            if let Some(address) = address(plugin) {
                actions.push(view.action("Open on GitHub", "open", address));
            }
            actions.push(kit::refresh(view));
            let mark = if row["core"] == true {
                kit::tag("Core", "raycast-blue")
            } else if row["installed"] == true {
                kit::tag("Installed", "raycast-green")
            } else {
                Value::Null
            };
            rows.push(Row { id: &format!("plugin-{place}"), title: text(row, "title"), subtitle: text(row, "about"), accessories: vec![mark], actions, ..Row::default() }.build());
        }
        let again = [kit::refresh(view)];
        let message = if query.is_empty() { "Fisher has no plugins for this list." } else { "No plugin fits these words." };
        let mut rows = kit::rows_or(rows, "No Plugins", message, &again);
        if let Some(note) = screen["note"].as_str() {
            rows = vec![tezbar_port_kit::ui::section(&format!("What is installed is unknown. {note}"), rows)];
        }
        let (title, hint) = match kind {
            "search-plugins" => ("Search Plugins", "Search plugins"),
            "remove-plugin" => ("Remove Plugin", "Search plugins to remove"),
            "update-plugins" => ("Update Plugins", "Search plugins to update"),
            _ => ("Installed Plugins", "Search plugins"),
        };
        Page::new(title, kit::list(rows, kit::searched(hint, screen, more)))
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let choices = match text(screen, "kind") {
            "list-installed-plugins" => [("user", "User Installed Only"), ("all", "Include Core Plugins")],
            "search-plugins" => [("all", "All Plugins"), ("uninstalled", "Only Uninstalled")],
            _ => return None,
        };
        let selected = Some(text(screen, "filter")).filter(|filter| !filter.is_empty()).unwrap_or(choices[0].0);
        Some(Choice { tooltip: "Filter", key: "filter", selected, reload: false, keep: None }.build(view, &kit::options(&choices)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        let plugin = text(&data, "plugin");
        if verb == "remove" {
            if same(plugin, CORE) {
                return Err(Fault::titled("Not Removed", "Fisher itself stays, because every plugin depends on it."));
            }
            if !kit::confirm(ctx, &format!("Remove {plugin}?"), "Fisher deletes the files of this plugin from your Fish configuration.", "Remove Plugin").await? {
                return Ok(After::Stay);
            }
        }
        change(verb, plugin).await?;
        let done = match verb {
            "install" => "Installed",
            "remove" => "Removed",
            _ if plugin.is_empty() => return Ok(After::Changed("Updated all plugins".into(), String::new())),
            _ => "Updated",
        };
        Ok(After::Changed(done.into(), kit::line(plugin)))
    }
}

fn detail(screen: &Value, view: &mut View) -> Page {
    let plugin = text(screen, "plugin");
    let core = same(plugin, CORE);
    let link = address(plugin);
    let mut actions = vec![];
    if screen["installed"] == false {
        actions.push(view.action("Install Plugin", "install", json!({"plugin": plugin})));
    }
    if !core {
        actions.push(kit::copy(view, "Copy Install Command", &format!("fisher install {plugin}"), "Copied the command"));
        if let Some(action) = view.actions.last_mut() {
            action["shortcut"] = json!({"modifiers": ["cmd", "shift"], "key": "c"});
        }
    }
    if let Some(link) = &link {
        actions.push(view.action("Open on GitHub", "open", link.as_str()));
        kit::key(view, "o");
        actions.push(kit::copy(view, "Copy GitHub URL", link, "Copied the address"));
    }
    if screen["installed"] == true && !core {
        actions.push(view.action("Update Plugin", "update", json!({"plugin": plugin})));
        kit::key(view, "u");
        actions.push(kit::danger(view, "Remove Plugin", "remove", json!({"plugin": plugin})));
        if let Some(action) = view.actions.last_mut() {
            action["shortcut"] = json!({"modifiers": ["ctrl"], "key": "x"});
        }
    }
    actions.push(kit::refresh(view));
    let about = match text(screen, "about") {
        "" if core => "The plugin manager for Fish.",
        "" => "No description is known.",
        about => about,
    };
    let mut markdown = format!("# {}\n\n{}", kit::prose(plugin), kit::prose(about));
    let figures = &screen["figures"];
    for problem in [text(screen, "note"), text(figures, "problem")].into_iter().filter(|problem| !problem.is_empty()) {
        markdown.push_str(&format!("\n\n*{}*", kit::prose(problem)));
    }
    let or = |value: String| if value.is_empty() { "–".to_owned() } else { value };
    let mut facts = vec![kit::fact("Status", match screen["installed"].as_bool() {
        Some(true) => "Installed",
        Some(false) => "Not installed",
        None => "Unknown",
    })];
    if let Some(link) = link {
        facts.push(kit::fact("GitHub", link.replace("https://", "")));
        facts.push(kit::fact("Stars", or(figures["stars"].as_u64().map(|n| n.to_string()).unwrap_or_default())));
        facts.push(kit::fact("Last Updated", or(text(figures, "updated").to_owned())));
        facts.push(kit::fact("Latest Version", or(text(figures, "version").to_owned())));
    }
    Page::new(kit::line(plugin), kit::detail(&markdown, &facts, actions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Fisher, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plugins_are_read_from_the_list() {
        assert_eq!(listed("Welcome to fish\njorgebucaran/fisher\n patrickf1/fzf.fish@v10 \n/srv/my-plugin\n\npatrickf1/fzf.fish@v10\n"), ["jorgebucaran/fisher", "patrickf1/fzf.fish@v10", "/srv/my-plugin"]);
    }

    #[test]
    fn repositories_and_other_places() {
        for (raw, name) in [("a/b", "a/b"), ("a/b@v1", "a/b"), ("https://github.com/A/b.fish", "A/b.fish"), ("https://github.com/a/b/", "a/b"), ("a/b.git", "a/b")] {
            assert_eq!(repository(raw).as_deref(), Some(name), "{raw}");
        }
        for other in ["/srv/x", "gitlab.com/a/b", "https://gitlab.com/a/b", "x", "", "a/..", "a/b?c", "a/b c"] {
            assert_eq!(repository(other), None, "{other}");
        }
    }

    #[test]
    fn descriptions_are_found_by_repository_then_by_name() {
        let registry = [json!({"url": "https://github.com/one/z", "description": "1"}), json!({"url": "https://github.com/two/z", "description": "2"})];
        let about = |plugin| known(&registry, plugin).map(|known| text(known, "description"));
        assert_eq!([about("Two/Z@v1"), about("three/z"), about("one/y")], [Some("2"), Some("1"), None]);
    }

    #[test]
    fn the_reason_is_the_line_of_fisher() {
        let output = Output { ok: false, out: String::new(), err: "fish: x\n\u{1b}[31mfisher: Plugin not found: \"a/b\"\u{1b}[0m\n\n".into() };
        assert_eq!(reason(&output), "fisher: Plugin not found: \"a/b\"");
        assert_eq!(reason(&Output { ok: false, out: String::new(), err: String::new() }), "It gave no reason.");
    }

    #[tokio::test]
    async fn names_that_look_like_options_never_reach_the_shell() {
        for name in ["--help", "a b", "a\nb", ""] {
            assert_eq!(change("remove", name).await.unwrap_err().title, "Unusual Name");
        }
    }
}
