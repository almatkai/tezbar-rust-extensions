//! Finds Node.js and PicGo-Core on this computer and runs them.
use crate::kit::{text, Fault};
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};
use tezbar_port_kit::ui;
use tokio::{io::AsyncWriteExt, process::Command};

const BRIDGE: &str = include_str!("bridge.js");
const MARK: &str = "@tezbar-picgo ";
const NPM_TIME: Duration = Duration::from_secs(270);
/// Written after a complete install. An interrupted one leaves a package that cannot run.
const COMPLETE: &str = "complete";

/// Where things are. Cheap to build, but it reads the disk: use it in `spawn_blocking`.
#[derive(Clone)]
pub struct Places {
    dirs: Vec<PathBuf>,
    own: PathBuf,
}

#[derive(Clone)]
pub struct Core {
    node: PathBuf,
    package: PathBuf,
    path: OsString,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Missing {
    Node,
    /// The version that was found, if it is too old.
    Core(Option<String>),
}

/// The home directory as Node.js sees it. PicGo keeps its settings there.
pub fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from).or_else(dirs::home_dir)
}

fn tool(dir: &Path, name: &str) -> Option<PathBuf> {
    let names: &[&str] = match (cfg!(windows), name) {
        (true, "node") => &["node.exe"],
        (true, _) => &["npm.cmd"],
        _ => &[name],
    };
    names.iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

/// The version of a PicGo-Core package, if there is one in this directory.
fn version(package: &Path) -> Option<String> {
    let raw = std::fs::read(package.join("package.json")).ok()?;
    let info: Value = serde_json::from_slice(&raw).ok()?;
    (info["name"] == "picgo").then(|| text(&info, "version").to_owned())
}

fn is_supported(version: &str) -> bool {
    version.split('.').next().and_then(|major| major.parse::<u32>().ok()).is_some_and(|major| major >= 2)
}

impl Places {
    pub fn new(npm_path: &str, data: &Path) -> Self {
        let mut dirs = vec![];
        let given = Path::new(npm_path.trim());
        if given.is_absolute() {
            // People also enter the path of npm itself.
            dirs.push(if given.is_file() { given.parent().unwrap_or(given).to_owned() } else { given.to_owned() });
        }
        dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|d| d.is_absolute()));
        let home = home();
        if cfg!(windows) {
            let under = |variable: &str, rest: &str| std::env::var_os(variable).map(|base| PathBuf::from(base).join(rest));
            dirs.extend(under("ProgramFiles", "nodejs"));
            dirs.extend(under("APPDATA", "npm"));
            dirs.extend(home.map(|h| h.join("scoop").join("shims")));
        } else {
            // An app started from the Dock does not get the PATH of the shell.
            dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
            dirs.extend(home.iter().flat_map(|h| [h.join(".volta/bin"), h.join(".local/bin")]));
        }
        Self { dirs, own: data.join("picgo-core") }
    }

    fn path(&self) -> OsString {
        std::env::join_paths(&self.dirs).unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
    }

    /// Global packages are beside the programs on Windows and in `lib` next to them elsewhere.
    fn packages(&self) -> Vec<PathBuf> {
        let mut found = vec![];
        for dir in &self.dirs {
            found.push(dir.join("node_modules").join("picgo"));
            if let Some(prefix) = dir.parent() {
                found.push(prefix.join("lib").join("node_modules").join("picgo"));
            }
            // The link in the program directory leads to the package wherever it is.
            if cfg!(unix) {
                if let Ok(target) = dir.join("picgo").canonicalize() {
                    found.extend(target.ancestors().skip(1).take(3).map(Path::to_owned));
                }
            }
        }
        if self.own.join(COMPLETE).is_file() {
            found.push(self.own.join("node_modules").join("picgo"));
        }
        found
    }

    pub fn find(&self) -> Result<Core, Missing> {
        let node = self.dirs.iter().find_map(|d| tool(d, "node")).ok_or(Missing::Node)?;
        let mut old = None;
        for package in self.packages() {
            match version(&package) {
                Some(version) if is_supported(&version) => return Ok(Core { node, package, path: self.path() }),
                Some(version) => old = old.or(Some(version)),
                None => {}
            }
        }
        Err(Missing::Core(old))
    }

    /// Puts PicGo-Core into a directory of this extension.
    pub async fn install(&self, preferences: &Value) -> Result<(), Fault> {
        let places = self.clone();
        let npm = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&places.own).ok()?;
            // Not there before the first install.
            let _ = std::fs::remove_file(places.own.join(COMPLETE));
            places.dirs.iter().find_map(|d| tool(d, "npm"))
        });
        let npm = npm.await.ok().flatten().ok_or_else(|| Fault::setup("npm Not Found", "Install Node.js with npm, or set NPM Path in the extension settings.", None))?;
        let mut command = Command::new(npm);
        command.args(["install", "picgo@2", "--ignore-scripts", "--no-audit", "--no-fund", "--loglevel=error", "--prefix"]).arg(&self.own);
        for (option, field) in [("--registry", "npmMirror"), ("--proxy", "npmProxy")] {
            if let Some(url) = web_address(preferences, field)? {
                command.arg(format!("{option}={url}"));
            }
        }
        command.env("PATH", self.path()).current_dir(&self.own);
        let output = finish(command, b"", NPM_TIME, "npm").await?;
        if output.status.success() {
            let saved = tokio::fs::write(self.own.join(COMPLETE), "").await;
            return saved.map_err(|_| Fault::titled("Could Not Install PicGo-Core", "The data folder of this extension cannot be written."));
        }
        let said = String::from_utf8_lossy(&output.stderr);
        let mut said = ui::clean_line(said.trim(), 400);
        for field in ["npmMirror", "npmProxy"] {
            let url = text(preferences, field).trim();
            if url.contains('@') {
                said = said.replace(url, "***");
            }
        }
        Err(Fault::titled("Could Not Install PicGo-Core", if said.is_empty() { "npm stopped with an error.".to_owned() } else { said }))
    }
}

/// An address from the settings that is handed to another program.
pub fn web_address(preferences: &Value, field: &str) -> Result<Option<String>, Fault> {
    let raw = text(preferences, field).trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let valid = url::Url::parse(raw).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
    // npm runs through a batch file on Windows, where these mean something.
    if !valid || raw.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '%' | '&' | '|' | '<' | '>' | '^' | '!')) {
        let name = match field {
            "npmMirror" => "NPM Mirror",
            "npmProxy" => "NPM Proxy",
            _ => "Upload Proxy",
        };
        return Err(Fault::setup(&format!("Check {name}"), "Enter a whole address in the extension settings, such as http://127.0.0.1:7890.", None));
    }
    Ok(Some(raw.to_owned()))
}

async fn finish(mut command: Command, input: &[u8], limit: Duration, name: &str) -> Result<Output, Fault> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|_| Fault::setup(&format!("{name} Did Not Start"), "Check the Node.js installation and NPM Path in the extension settings.", None))?;
    let mut stdin = child.stdin.take();
    let run = async {
        if let Some(pipe) = stdin.as_mut() {
            // A program that ends early closes the pipe. Its output says why.
            let _ = pipe.write_all(input).await;
        }
        drop(stdin);
        child.wait_with_output().await
    };
    match tokio::time::timeout(limit, run).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(_)) => Err(Fault::titled(&format!("{name} Stopped"), "It ended without an answer.")),
        Err(_) => Err(Fault::titled("That Took Too Long", format!("{name} did not finish within {} seconds.", limit.as_secs()))),
    }
}

/// The marked line of the answer.
fn read(output: &[u8]) -> Result<Value, Fault> {
    let output = String::from_utf8_lossy(output);
    let answer: Value = output
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line.strip_prefix(MARK)?).ok())
        .ok_or_else(|| Fault::titled("PicGo-Core Stopped", "It ended without an answer. Check that it runs in a terminal with: picgo --version"))?;
    if let Some(error) = answer["error"].as_str() {
        return Err(Fault::titled("PicGo Reported a Problem", ui::clean_line(error, 1_000)));
    }
    Ok(answer["ok"].clone())
}

impl Core {
    pub async fn ask(&self, mut request: Value, op: &str, limit: Duration) -> Result<Value, Fault> {
        request["op"] = json!(op);
        let mut command = Command::new(&self.node);
        command.arg("-e").arg(BRIDGE).arg(&self.package).env("PATH", &self.path);
        if let Some(home) = home().filter(|h| h.is_dir()) {
            command.current_dir(home);
        }
        let output = finish(command, request.to_string().as_bytes(), limit, "PicGo-Core").await?;
        read(&output.stdout)
    }

    /// Plugins come from npm, which needs more time than PicGo itself.
    pub async fn plugin(&self, op: &str, name: &str, preferences: &Value) -> Result<(), Fault> {
        let request = json!({
            "name": name,
            "npmProxy": web_address(preferences, "npmProxy")?,
            "npmMirror": web_address(preferences, "npmMirror")?,
        });
        self.ask(request, op, NPM_TIME).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(dir: &Path, version: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("package.json"), json!({"name": "picgo", "version": version}).to_string()).unwrap();
    }

    #[test]
    fn the_first_supported_package_is_used() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Программы");
        let (first, second) = (root.join("a"), root.join("b").join("bin"));
        for dir in [&first, &second] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let places = Places { dirs: vec![first.clone(), second.clone()], own: root.join("own") };
        assert_eq!(places.find().err(), Some(Missing::Node));
        std::fs::write(second.join(if cfg!(windows) { "node.exe" } else { "node" }), "").unwrap();
        assert_eq!(places.find().err(), Some(Missing::Core(None)));
        package(&first.join("node_modules").join("picgo"), "1.5.6");
        assert_eq!(places.find().err(), Some(Missing::Core(Some("1.5.6".into()))));
        package(&root.join("own").join("node_modules").join("picgo"), "2.0.2");
        assert!(places.find().is_err(), "The install was interrupted");
        std::fs::write(root.join("own").join(COMPLETE), "").unwrap();
        assert!(places.find().unwrap().package.starts_with(root.join("own")));
        package(&root.join("b").join("lib").join("node_modules").join("picgo"), "3.0.0");
        assert!(places.find().unwrap().package.starts_with(root.join("b")));
    }

    #[test]
    fn answers_are_found_between_other_output() {
        assert_eq!(read("шум\n@tezbar-picgo {\"ok\":{\"a\":1}}\n".as_bytes()).unwrap(), json!({"a": 1}));
        assert_eq!(read(b"@tezbar-picgo {\"error\":\"no\\nway\"}").unwrap_err().message, "no way");
        assert!(read(b"").is_err() && read(b"@tezbar-picgo {").is_err());
    }

    #[test]
    fn addresses_are_checked_before_they_reach_npm() {
        let check = |raw: &str| web_address(&json!({"npmProxy": raw}), "npmProxy");
        assert_eq!(check(" "), Ok(None));
        assert_eq!(check("http://127.0.0.1:7890"), Ok(Some("http://127.0.0.1:7890".into())));
        for bad in ["127.0.0.1:7890", "http://a b", "http://a/%PATH%", "http://a/&calc", "file:///x"] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn versions_are_compared_by_their_major_number() {
        assert!(is_supported("2.0.2") && is_supported("10.0.0-beta.1"));
        assert!(!is_supported("1.9.9") && !is_supported("") && !is_supported("x"));
    }
}
