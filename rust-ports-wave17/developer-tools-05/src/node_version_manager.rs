//! Node.js versions kept by nvm, nvm for Windows, fnm or Homebrew.
//!
//! The managers do the work. Their exit codes are not reliable, so after each change their own
//! list is read again.
use crate::process::{Call, Output, Tail};
use crate::{job, kit, places};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::Request;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Manager {
    Nvm,
    Fnm,
    Brew,
}

#[derive(Clone, Copy)]
enum Step<'a> {
    List,
    Install(&'a str),
    Uninstall(&'a str),
    Default(&'a str),
}

/// One version; `name` is what the manager calls it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Node {
    name: String,
    version: String,
    default: bool,
    /// The name of a long-term support line.
    lts: String,
    date: String,
}

/// nvm is a function of the shell, so a small fixed script loads it. The version is an argument
/// of the script and never part of its text.
const NVM_SCRIPT: &str = r#"
. "$TEZBAR_NVM" --no-use >/dev/null 2>&1
command -v nvm >/dev/null || { echo "nvm.sh did not load" >&2; exit 96; }
case "$1" in
  list) nvm ls --no-colors --no-alias; printf 'default %s\n' "$(nvm version default 2>/dev/null)" ;;
  install) nvm install "$2" ;;
  uninstall) nvm uninstall "$2" ;;
  default) nvm alias default "$2" ;;
esac
"#;

/// `20.9.0` in a word such as `v20.9.0` or `20.9.0,`.
fn exact(word: &str) -> Option<String> {
    let word = word.trim_start_matches('v').trim_end_matches([',', ')']);
    let parts: Vec<&str> = word.split('.').collect();
    let good = parts.len() == 3 && parts.iter().all(|p| (1..=6).contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit()));
    good.then(|| word.to_owned())
}

fn numbers(version: &str) -> Vec<u32> {
    version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
}

fn newest_first(list: &mut [Node]) {
    list.sort_by_key(|node| std::cmp::Reverse(numbers(&node.version)));
}

/// What `nvm`, `nvm.exe` and `fnm` print. The default version is marked by a star on Windows, by
/// a word in fnm, and by the last line of our script for nvm.
fn listed(manager: Manager, text: &str) -> Vec<Node> {
    let mut found: Vec<Node> = vec![];
    let mut default = String::new();
    for line in text.lines() {
        let Some((word, version)) = line.split_whitespace().find_map(|w| exact(w).map(|v| (w, v))) else { continue };
        let marked = match manager {
            Manager::Fnm => line.split([' ', ',']).any(|w| w == "default"),
            _ if cfg!(windows) => line.trim_start().starts_with('*'),
            _ => {
                if line.starts_with("default ") {
                    default = version;
                    continue;
                }
                false
            }
        };
        if found.iter().all(|node| node.version != version) {
            found.push(Node { name: word.trim_end_matches(',').to_owned(), version, default: marked, ..Node::default() });
        }
    }
    if let Some(node) = found.iter_mut().find(|node| node.version == default) {
        node.default = true;
    }
    newest_first(&mut found);
    found
}

/// The Node formulas in `brew list --versions`. `linked` is the version whose `node` runs.
fn formulas(text: &str, linked: &str) -> Vec<Node> {
    let mut found: Vec<Node> = text
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next().filter(|name| formula(name).as_deref() == Some(*name))?;
            // Homebrew may keep older builds beside the newest; 20.9.0_1 is the second build.
            let version = words.last()?.split('_').next().unwrap_or_default().to_owned();
            Some(Node { name: name.to_owned(), default: name == linked, version, ..Node::default() })
        })
        .collect();
    newest_first(&mut found);
    found
}

/// The formula for what a person types: `20`, `v20.9.0`, `node@20` or `latest`.
fn formula(typed: &str) -> Option<String> {
    let typed = typed.trim().to_lowercase();
    if ["node", "latest"].contains(&typed.as_str()) {
        return Some("node".into());
    }
    let major = typed.strip_prefix("node@").unwrap_or(typed.trim_start_matches('v')).split('.').next().unwrap_or_default();
    ((1..=3).contains(&major.len()) && major.chars().all(|c| c.is_ascii_digit())).then(|| format!("node@{major}"))
}

/// The version to give to a manager, checked: it can never be read as an option.
fn wanted(manager: Manager, typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    if manager == Manager::Brew {
        return formula(typed).ok_or_else(|| "Type a main version such as 20, or latest.".into());
    }
    let plain = typed.chars().all(|c| c.is_ascii_alphanumeric() || "./*_-".contains(c));
    let good = plain && (1..=40).contains(&typed.len()) && typed.starts_with(|c: char| c.is_ascii_alphanumeric());
    good.then(|| typed.to_owned()).ok_or_else(|| "Type a version such as 20, 20.9.0 or lts/iron.".into())
}

/// The newest version in the list that fits what was typed.
fn matching<'a>(list: &'a [Node], typed: &str) -> Option<&'a Node> {
    let typed = typed.trim().to_lowercase();
    let short = typed.strip_prefix("node@").unwrap_or(&typed).trim_start_matches('v');
    list.iter().find(|node| {
        node.name == typed || node.version == short || node.version.strip_prefix(short).is_some_and(|rest| !short.is_empty() && rest.starts_with('.'))
    })
}

impl Manager {
    fn chosen(payload: &Value) -> Option<Self> {
        match ui::text(&payload["preferences"], "versionManager") {
            "nvm" => Some(Self::Nvm),
            "fnm" => Some(Self::Fnm),
            "brew" => Some(Self::Brew),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Nvm if cfg!(windows) => "nvm for Windows",
            Self::Nvm => "nvm",
            Self::Fnm => "fnm",
            Self::Brew => "Homebrew",
        }
    }

    fn page(self) -> &'static str {
        match self {
            Self::Nvm if cfg!(windows) => "https://github.com/coreybutler/nvm-windows",
            Self::Nvm => "https://github.com/nvm-sh/nvm",
            Self::Fnm => "https://github.com/Schniz/fnm",
            Self::Brew => "https://brew.sh",
        }
    }

    fn missing(self) -> String {
        if self == Self::Brew && cfg!(windows) {
            return "Homebrew does not exist on Windows. Choose NVM or FNM in the extension settings.".into();
        }
        format!("{} was not found. Install it, or choose another version manager in the extension settings.", self.name())
    }

    /// The program with the arguments for a step.
    fn call(self, step: Step) -> Option<Call> {
        match self {
            Self::Nvm if cfg!(windows) => windows_nvm(step),
            Self::Nvm => shell_nvm(step),
            Self::Fnm => {
                let args = match step {
                    Step::List => vec!["list"],
                    Step::Install(v) => vec!["install", v],
                    Step::Uninstall(v) => vec!["uninstall", v],
                    Step::Default(v) => vec!["default", v],
                };
                let mut call = Call::new(&places::program("fnm")?, args);
                if let Some(folder) = places::account_variable("FNM_DIR") {
                    call = call.variable("FNM_DIR", folder);
                }
                Some(call)
            }
            Self::Brew if cfg!(windows) => None,
            Self::Brew => Some(brew(match step {
                Step::List => vec!["list", "--formula", "--versions"],
                Step::Install(v) => vec!["install", "--formula", v],
                Step::Uninstall(v) => vec!["uninstall", "--formula", v],
                Step::Default(v) => vec!["link", "--overwrite", "--force", v],
            })?),
        }
    }

    async fn list(self) -> Result<Vec<Node>, String> {
        let call = self.call(Step::List).ok_or_else(|| self.missing())?;
        let done = call.seconds(30).run().await?;
        // Homebrew ends with an error when nothing is installed, and nvm when a list is empty.
        let quiet = done.stderr.iter().all(u8::is_ascii_whitespace);
        if !done.success && !quiet && done.text().trim().is_empty() {
            return Err(format!("{}: {}", self.name(), done.reason()));
        }
        if self != Self::Brew {
            return Ok(listed(self, &done.text()));
        }
        let prefix = match brew(vec!["--prefix"]) {
            Some(call) => call.run().await?.text(),
            None => String::new(),
        };
        // The link looks like ../Cellar/node@20/20.9.0/bin/node.
        let link = kit::blocking(move || std::fs::read_link(PathBuf::from(prefix.trim()).join("bin").join("node"))).await?;
        let link = link.map(|l| l.to_string_lossy().into_owned()).unwrap_or_default();
        let linked = link.split('/').skip_while(|part| *part != "Cellar").nth(1).unwrap_or_default();
        Ok(formulas(&done.text(), linked))
    }

    /// Runs one change and checks it against the list afterwards.
    async fn change(self, step: Step<'_>, tail: &Tail, seconds: u64) -> Result<String, String> {
        let call = self.call(step).ok_or_else(|| self.missing())?;
        let done = call.seconds(seconds).tail(tail).run().await?;
        let list = self.list().await?;
        let failed = |done: &Output| format!("{} did not do this: {}", self.name(), done.reason());
        match step {
            Step::List => Ok(String::new()),
            Step::Install(typed) => {
                let numeric = typed.trim_start_matches("node@").trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit());
                // An older 20 in the list does not prove that installing the newest 20 worked.
                let sure = done.success || exact(typed).is_some();
                match matching(&list, typed).filter(|_| sure) {
                    Some(node) =>Ok(format!("Node.js {} is installed", node.version)),
                    // Names such as lts/iron do not say which version they mean.
                    None if done.success && !numeric => Ok(format!("Node.js {typed} is installed")),
                    None => Err(failed(&done)),
                }
            }
            Step::Uninstall(name) if list.iter().any(|node| node.name == name) => Err(failed(&done)),
            Step::Uninstall(name) => Ok(format!("Node.js {name} is uninstalled")),
            Step::Default(name) => match list.iter().find(|node| node.name == name && node.default) {
                Some(node) => Ok(format!("Node.js {} is the default now", node.version)),
                None => Err(failed(&done)),
            },
        }
    }

    /// The versions that can be installed.
    async fn available(self) -> Result<Vec<Node>, String> {
        if self == Self::Brew {
            let call = brew(vec!["search", "--formula", "/^node(@[0-9]+)?$/"]).filter(|_| !cfg!(windows)).ok_or_else(|| self.missing())?;
            let done = call.seconds(60).run().await?;
            let text = done.text();
            let names = text.split_whitespace().filter(|name| formula(name).as_deref() == Some(*name));
            let mut found: Vec<Node> =
                names.map(|name| Node { name: name.into(), version: name.trim_start_matches("node@").into(), ..Node::default() }).collect();
            if found.is_empty() {
                return Err(format!("Homebrew: {}", done.reason()));
            }
            newest_first(&mut found);
            found.sort_by_key(|node| node.name != "node");
            return Ok(found);
        }
        let reply = Request::get("https://nodejs.org/dist/index.json").follow().timeout(15).json().await?;
        let read = |entry: &Value| {
            let name = ui::text(entry, "version");
            let lts = ui::clean_line(ui::text(entry, "lts"), 40);
            Some(Node { version: exact(name)?, name: name.into(), lts, date: ui::clean_line(ui::text(entry, "date"), 20), ..Node::default() })
        };
        let mut found: Vec<Node> = reply.as_array().ok_or("The list of versions could not be read")?.iter().filter_map(read).collect();
        if found.is_empty() {
            return Err("nodejs.org lists no versions at the moment".into());
        }
        newest_first(&mut found);
        Ok(found)
    }
}

fn brew(args: Vec<&str>) -> Option<Call> {
    let call = Call::new(&places::program("brew")?, args);
    Some(call.variable("HOMEBREW_NO_AUTO_UPDATE", "1").variable("HOMEBREW_NO_ENV_HINTS", "1").variable("HOMEBREW_NO_COLOR", "1"))
}

fn windows_nvm(step: Step) -> Option<Call> {
    let program = places::program("nvm").or_else(|| Some(places::account_variable("NVM_HOME")?.join("nvm.exe")).filter(|p| p.is_file()))?;
    let args = match step {
        Step::List => vec!["list"],
        Step::Install(v) => vec!["install", v],
        Step::Uninstall(v) => vec!["uninstall", v],
        // There is one Node for the whole system, and `use` chooses it.
        Step::Default(v) => vec!["use", v],
    };
    let home = places::account_variable("NVM_HOME").or_else(|| program.parent().map(PathBuf::from))?;
    let settings = std::fs::read_to_string(home.join("settings.txt")).unwrap_or_default();
    let written = settings.lines().find_map(|line| line.strip_prefix("path:")).map(|path| PathBuf::from(path.trim()));
    let link = places::account_variable("NVM_SYMLINK").or(written.filter(|path| path.is_absolute()));
    let mut call = Call::new(&program, args).variable("NVM_HOME", &home);
    if let Some(link) = link {
        call = call.variable("NVM_SYMLINK", link);
    }
    Some(call)
}

fn shell_nvm(step: Step) -> Option<Call> {
    let home = places::home();
    let own = places::account_variable("NVM_DIR");
    let mut folders: Vec<PathBuf> = own.iter().cloned().collect();
    folders.extend([home.join(".nvm"), home.join(".config").join("nvm")]);
    let mut found = folders.into_iter().map(|folder| (folder.join("nvm.sh"), folder)).find(|(script, _)| script.is_file());
    if found.is_none() && !places::TEST_BUILD {
        // Homebrew keeps the script apart from the versions.
        let scripts = ["/opt/homebrew/opt/nvm/nvm.sh", "/usr/local/opt/nvm/nvm.sh"].map(PathBuf::from);
        found = scripts.into_iter().find(|s| s.is_file()).map(|script| (script, own.unwrap_or_else(|| home.join(".nvm"))));
    }
    let (script, folder) = found?;
    let (verb, version) = match step {
        Step::List => ("list", ""),
        Step::Install(v) => ("install", v),
        Step::Uninstall(v) => ("uninstall", v),
        Step::Default(v) => ("default", v),
    };
    let shell = tezbar_port_kit::tool::system("/bin/bash");
    let call = Call::new(&shell, ["--noprofile", "--norc", "-c", NVM_SCRIPT, "tezbar", verb, version]);
    Some(call.variable("NVM_DIR", folder).variable("TEZBAR_NVM", script))
}

// ------------------------------------------------------------------ screens

const STOPPING: &str = "The version may be left half installed. Install it again to repair it.";

fn put(state: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(state) = state.as_object_mut() {
        state.insert(key.into(), value.into());
    }
}

/// The page that is shown while no manager is chosen, or the chosen one is not there.
fn setup(manager: Option<Manager>, state: &mut Value) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.action("Open Settings", "settings", Value::Null), view.action("Try Again", "reload", Value::Null)];
    let text = match manager {
        Some(manager) => {
            actions.push(view.action("Open Website", "open", manager.page()));
            manager.missing()
        }
        None => "Choose NVM, FNM or Brew as the version manager in the extension settings.".into(),
    };
    put(state, "screen", "setup");
    view.finish(state, "Node.js Versions", kit::list("", vec![kit::nothing("Set up your version manager", &text, &actions)]))
}

async fn load(manager: Manager, remote: bool, state: &mut Value) {
    let (here, all) = if remote {
        let (here, all) = tokio::join!(manager.list(), manager.available());
        (here, all)
    } else {
        let here = manager.list().await;
        (Ok(vec![]), here)
    };
    let error = all.as_ref().err().cloned();
    let here: Vec<String> = here.unwrap_or_default().into_iter().map(|n| if manager == Manager::Brew { n.name } else { n.version }).collect();
    put(state, "here", here);
    put(state, "error", error);
    put(state, "nodes", json!(all.unwrap_or_default()));
}

fn draw(manager: Manager, remote: bool, state: &mut Value) -> Value {
    let nodes: Vec<Node> = serde_json::from_value(state["nodes"].clone()).unwrap_or_default();
    let here: Vec<String> = serde_json::from_value(state["here"].clone()).unwrap_or_default();
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let mut common = vec![];
    if job::running() {
        common.push(view.action("Show Running Change", "progress", Value::Null));
    }
    common.push(view.action("Refresh", "reload", Value::Null));
    common.push(view.action("Open Settings", "settings", Value::Null));
    let words = |node: &Node| format!("{} v{} {} {}", node.name, node.version, node.lts, if node.lts.is_empty() { "" } else { "lts" });
    let shown: Vec<&Node> = nodes.iter().filter(|node| kit::matches(&query, &words(node))).collect();
    let mut rows = vec![];
    for node in shown.iter().take(kit::PAGE) {
        let installed = !remote || here.contains(if manager == Manager::Brew { &node.name } else { &node.version });
        let mut actions = vec![];
        if !installed {
            actions.push(view.action("Install", "install", node.name.as_str()));
        } else if !remote && !node.default {
            actions.push(view.action("Make Default", "default", node.name.as_str()));
        }
        actions.push(view.action("Copy Version", "copy", node.version.as_str()));
        if exact(&node.version).is_some() {
            actions.push(view.action("Open Documentation", "open", format!("https://nodejs.org/docs/v{}/api/", node.version)));
        }
        if !remote {
            actions.push(view.action("Uninstall", "uninstall", node.name.as_str()));
        }
        actions.extend(common.iter().cloned());
        let lts = if node.lts.is_empty() { String::new() } else { format!("LTS {}", node.lts) };
        let mark = if node.default { "Default" } else if remote && installed { "Installed" } else { "" };
        let title = if exact(&node.version).is_some() { format!("v{}", node.version) } else { node.name.clone() };
        let subtitle = if manager == Manager::Brew && title != node.name { node.name.as_str() } else { "" };
        let icon = if node.default || (remote && installed) { "CheckmarkCircle" } else if remote { "Download" } else { "Circle" };
        rows.push(kit::row(&node.name, &title, subtitle, icon, &[&lts, &node.date, mark], actions));
    }
    if shown.len() > kit::PAGE {
        rows = vec![ui::section(&format!("Newest {} of {}", kit::PAGE, shown.len()), rows)];
    }
    if let Some(reason) = state["error"].as_str() {
        rows = vec![kit::nothing("The versions cannot be shown", reason, &common)];
    } else if nodes.is_empty() {
        rows = vec![kit::nothing("No versions installed", "Run Install New Version or Search Remote Versions.", &common)];
    } else if rows.is_empty() {
        rows = vec![kit::nothing("Nothing found", "Type a part of a version, such as 20 or lts.", &common)];
    }
    put(state, "screen", "list");
    let title = if remote { "Versions to Install" } else { "Installed Versions" };
    view.finish(state, title, kit::list(&format!("Search Node.js versions · {}", manager.name()), rows))
}

fn form(manager: Manager, state: &mut Value) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.submit("Install", "install", Value::Null)];
    if job::running() {
        actions.push(view.action("Show Running Change", "progress", Value::Null));
    }
    let (placeholder, hint) = match manager {
        Manager::Brew => ("20", "Homebrew installs the newest release of a main version. Type latest for the newest of all."),
        _ if cfg!(windows) => ("20.9.0", "Type a version, a main version such as 20, or lts or latest."),
        _ => ("20.9.0", "Type a version, a main version such as 20, or a name such as lts/iron."),
    };
    let mut version = kit::field("Form.TextField", "version", "Version", "", placeholder);
    kit::set(&mut version, "required", true);
    put(state, "screen", "form");
    view.finish(state, "Install Node.js", kit::form(vec![version, kit::note(&format!("{hint} It is installed with {}.", manager.name()))], &actions))
}

async fn open(command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let manager = match Manager::chosen(payload) {
        Some(manager) if manager.call(Step::List).is_some() => manager,
        missing => return Ok(setup(missing, state)),
    };
    if command == "install" {
        return Ok(form(manager, state));
    }
    let remote = command == "list-remote";
    load(manager, remote, state).await;
    Ok(draw(manager, remote, state))
}

async fn act(ctx: &ExtensionContext, command: &str, verb: &str, data: Value, payload: &Value, state: &mut Value) -> CoreResult {
    let text = data.as_str().unwrap_or_default().to_owned();
    match verb {
        "settings" => return kit::open_settings(ctx).await,
        "open" => return ui::open_url(ctx, &text).await,
        "copy" => return ui::copy_text(ctx, &text, "Version copied").await,
        "reload" => return open(command, payload, state).await,
        "progress" => return job::show(ctx, state),
        "cancel-job" => return job::cancel(ctx, state, STOPPING).await,
        _ => {}
    }
    let manager = Manager::chosen(payload).ok_or("Choose a version manager in the extension settings")?;
    match verb {
        "install" => {
            let typed = if data.is_null() { ui::text(&payload["formValues"], "version") } else { &text };
            let version = wanted(manager, typed)?;
            let title = format!("Installing Node.js {version}");
            job::start(ctx, &title, |job| async move { manager.change(Step::Install(&version), &job.tail, 3600).await }).await?;
        }
        "uninstall" => {
            let version = wanted(manager, &text)?;
            let detail = format!("{} removes this version and the packages installed globally with it.", manager.name());
            if !kit::confirm(ctx, &format!("Uninstall Node.js {version}?"), &detail, "Uninstall").await? {
                return Ok(sdk::unchanged());
            }
            let title = format!("Uninstalling Node.js {version}");
            job::start(ctx, &title, |job| async move { manager.change(Step::Uninstall(&version), &job.tail, 600).await }).await?;
        }
        "default" => {
            let version = wanted(manager, &text)?;
            let title = format!("Making Node.js {version} the default");
            job::start(ctx, &title, |job| async move { manager.change(Step::Default(&version), &job.tail, 170).await }).await?;
        }
        _ => return Ok(sdk::unchanged()),
    }
    job::show(ctx, state)
}

async fn make_default(payload: &Value) -> CoreResult {
    let manager = Manager::chosen(payload).ok_or("Choose a version manager in the settings of Node Version Manager first")?;
    let typed = wanted(manager, ui::text(&payload["argumentValues"], "version"))?;
    let list = manager.list().await?;
    let node = matching(&list, &typed).ok_or_else(|| format!("Node.js {typed} is not installed. Install it first."))?;
    let said = manager.change(Step::Default(&node.name), &Tail::default(), 150).await?;
    Ok(sdk::no_view(&said))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" if command == "default" => make_default(payload).await,
        "extension:run-command" => {
            *state = json!({});
            open(command, payload, state).await
        }
        "extension:search-text-changed" if state["screen"] == "list" => {
            put(state, "query", ui::bounded(ui::text(payload, "searchText"), 200));
            Ok(Manager::chosen(payload).map_or_else(sdk::unchanged, |manager| draw(manager, command == "list-remote", state)))
        }
        "extension:refresh-session" if state["screen"] == "job" => job::refresh(state),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, command, &verb, data, payload, state).await,
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brief(list: &[Node]) -> Vec<(&str, bool)> {
        list.iter().map(|n| (n.name.as_str(), n.default)).collect()
    }

    #[test]
    fn lists_of_every_manager_are_read() {
        assert_eq!(brief(&listed(Manager::Fnm, "* v9.11.2\n* v20.9.0 default, lts-iron\n* v20.10.0 lts-latest\n* system\n")), [("v20.10.0", false), ("v20.9.0", true), ("v9.11.2", false)]);
        let text = if cfg!(windows) { "\n    18.17.0\n  * 20.9.0 (Currently using 64-bit executable)\n" } else { "       18.17.0\n->     20.9.0 *\n         N/A\ndefault v20.9.0\n" };
        assert_eq!(brief(&listed(Manager::Nvm, text)), [("20.9.0", true), ("18.17.0", false)]);
        assert!(listed(Manager::Nvm, "No installations recognized.\ndefault N/A\n").is_empty());
        let text = "git 2.44.0\nnode 22.1.0 22.2.0_1\nnode@20 20.13.1\nnode-build 5.0.0\nnode@x 1\n";
        let found = formulas(text, "node@20");
        assert_eq!(brief(&found), [("node", false), ("node@20", true)]);
        assert_eq!(found[0].version, "22.2.0");
    }

    #[test]
    fn typed_versions_are_checked() {
        for (typed, name) in [("20", "node@20"), ("v20.9.0", "node@20"), ("node@18", "node@18"), ("Latest", "node")] {
            assert_eq!(wanted(Manager::Brew, typed).as_deref(), Ok(name));
        }
        for good in ["20", "v20.9.0", "lts/iron", "lts/*", "latest"] {
            assert_eq!(wanted(Manager::Nvm, good).as_deref(), Ok(good));
        }
        for wrong in ["", "-g", "--lts", "20; rm", "$(x)", "двадцать", "20 21", &"9".repeat(41)] {
            assert!(wanted(Manager::Nvm, wrong).is_err() && wanted(Manager::Fnm, wrong).is_err(), "{wrong}");
        }
        assert!(wanted(Manager::Brew, "lts/iron").is_err() && wanted(Manager::Brew, "").is_err());
    }

    #[test]
    fn a_short_version_finds_the_newest_one() {
        let list = listed(Manager::Fnm, "v2.0.0\nv20.9.0\nv20.10.1\n");
        let find = |typed: &str| matching(&list, typed).map(|n| n.name.as_str());
        assert_eq!((find("20"), find("v20.9"), find("2"), find("20.1"), find("")), (Some("v20.10.1"), Some("v20.9.0"), Some("v2.0.0"), None, None));
        assert_eq!(exact("v1.2"), None);
        assert_eq!(exact("1.2.3.4"), None);
    }
}
