//! Talks to rclone through its remote control interface: to a daemon the user runs, or else to a
//! private one that lives as long as the open command.
use crate::chance;
use crate::kit::{clean, text, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::LazyLock,
    time::Duration,
};
use tezbar_port_kit::web;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, ChildStderr, Command},
    sync::Mutex,
};

/// Where a daemon listens unless it is told otherwise.
const USUAL: &str = "http://127.0.0.1:5572";
/// How the user starts a daemon this extension can use.
pub const START: &str = "rclone rcd --rc-no-auth";

struct Private {
    base: String,
    auth: String,
    child: Child,
}

/// The private daemons by session.
static PRIVATE: LazyLock<Mutex<HashMap<String, Private>>> = LazyLock::new(Mutex::default);

#[derive(Clone)]
pub struct Rclone {
    base: String,
    auth: String,
}

impl Rclone {
    fn usual() -> Self {
        Self { base: USUAL.into(), auth: String::new() }
    }

    /// Ends together with the command that started it.
    pub fn private(&self) -> bool {
        !self.auth.is_empty()
    }

    pub async fn call(&self, path: &str, body: Value) -> Result<Value, Fault> {
        self.send(path, body, 60, &[]).await
    }

    /// `secrets` are cut out of whatever rclone says about a failure.
    pub async fn send(&self, path: &str, body: Value, seconds: u64, secrets: &[String]) -> Result<Value, Fault> {
        let mut request = web::Request::post(format!("{}/{path}", self.base), body).allow_http().timeout(seconds).limit(16 * 1024 * 1024);
        if self.private() {
            request = request.header("Authorization", &self.auth);
        }
        let lost = || Fault::new("rclone Did Not Answer", "The connection to rclone was lost or took too long. Refresh to try again.");
        let reply = request.send().await.map_err(|_| lost())?;
        let data = reply.json().unwrap_or_default();
        if reply.ok() && data.is_object() {
            return Ok(data);
        }
        // Only the reason: the answer also repeats the request, which can hold passwords.
        let reason = scrub(text(&data, "error"), secrets);
        Err(if reason.contains("authentication must be set up") {
            Fault::new("rclone Needs --rc-no-auth", format!("The running daemon does not accept this without a password. Start it with: {START}"))
        } else if reason.is_empty() {
            Fault::new("rclone Reported a Problem", format!("rclone answered with HTTP {}.", reply.status))
        } else {
            Fault::new("rclone Reported a Problem", reason)
        })
    }
}

/// A message without the given secrets and without names and passwords in addresses.
pub fn scrub(raw: &str, secrets: &[String]) -> String {
    let mut raw = raw.to_owned();
    for secret in secrets.iter().filter(|secret| !secret.trim().is_empty()) {
        raw = raw.replace(secret.as_str(), "•••");
    }
    let mut out = String::new();
    let mut rest = raw.as_str();
    while let Some((before, after)) = rest.split_once("://") {
        out.push_str(before);
        out.push_str("://");
        let end = after.find(|c: char| c == '/' || c.is_whitespace()).unwrap_or(after.len());
        rest = match after.get(..end).and_then(|host| host.rfind('@')) {
            Some(at) => {
                out.push_str("•••");
                after.get(at..).unwrap_or_default()
            }
            None => after,
        };
    }
    out.push_str(rest);
    clean(&out, 600)
}

/// The process number of the daemon the user runs, if there is one.
pub async fn running() -> Option<u64> {
    let reply = web::Request::post(format!("{USUAL}/core/pid"), json!({})).allow_http().timeout(2).send().await.ok()?;
    reply.ok().then(|| reply.json().ok()?["pid"].as_u64().filter(|pid| *pid > 0)).flatten()
}

/// Asks the daemon of the user to end.
pub async fn quit() -> Result<(), Fault> {
    // The connection can close before the answer arrives, so only a daemon that is still there counts.
    let _ = Rclone::usual().send("core/quit", json!({}), 5, &[]).await;
    for _ in 0..10 {
        if running().await.is_none() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Err(Fault::new("The Daemon Is Still Running", "rclone did not end. Stop it where you started it."))
}

pub async fn connect(payload: &Value) -> Result<Rclone, Fault> {
    let session = text(payload, "sessionId");
    let mut all = PRIVATE.lock().await;
    if let Some(one) = all.get_mut(session) {
        if matches!(one.child.try_wait(), Ok(None)) {
            return Ok(Rclone { base: one.base.clone(), auth: one.auth.clone() });
        }
        all.remove(session);
    }
    // A daemon that wants a password refuses this, and then a private one does the work.
    let yours = Rclone::usual();
    if yours.send("config/listremotes", json!({}), 2, &[]).await.is_ok_and(|reply| reply["remotes"].is_array() || reply["remotes"].is_null()) {
        return Ok(yours);
    }
    let one = start().await?;
    let rclone = Rclone { base: one.base.clone(), auth: one.auth.clone() };
    all.insert(session.into(), one);
    Ok(rclone)
}

/// Ends the private daemon of a session, and with it whatever it still does.
pub async fn dispose(payload: &Value) {
    let Some(mut one) = PRIVATE.lock().await.remove(text(payload, "sessionId")) else { return };
    let rclone = Rclone { base: one.base.clone(), auth: one.auth.clone() };
    let _ = rclone.send("core/quit", json!({}), 1, &[]).await;
    let _ = one.child.start_kill();
}

/// The folders to search: the PATH of the app, then the usual places, because an app that was not
/// started from a terminal has a short PATH on macOS.
fn folders() -> Vec<PathBuf> {
    // Tests must never start the rclone of this computer.
    #[cfg(feature = "fixture-network")]
    return std::env::var_os("TEZBAR_PORT_FIXTURE_TOOLS").map(PathBuf::from).into_iter().collect();
    #[cfg(not(feature = "fixture-network"))]
    {
        let mut all: Vec<PathBuf> = std::env::var_os("PATH").iter().flat_map(std::env::split_paths).collect();
        if cfg!(unix) {
            all.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
        }
        if let Some(home) = dirs::home_dir() {
            all.extend(["bin", ".local/bin", "go/bin", "scoop/shims"].map(|folder| home.join(folder)));
        }
        // A relative folder would mean a program next to whatever the app works on.
        all.retain(|folder| folder.is_absolute());
        all
    }
}

fn runnable(path: &Path) -> bool {
    let Ok(about) = path.metadata() else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        about.is_file() && about.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    about.is_file()
}

fn find(folders: &[PathBuf]) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["rclone.exe", "rclone.cmd"] } else { &["rclone"] };
    folders.iter().flat_map(|folder| names.iter().map(move |name| folder.join(name))).find(|path| runnable(path))
}

/// The address in "NOTICE: Serving remote control on http://127.0.0.1:53211/".
fn served(line: &str) -> Option<String> {
    let address = line.split_once("Serving remote control on ")?.1.split_whitespace().next()?;
    let port: u16 = address.strip_prefix("http://127.0.0.1:")?.trim_end_matches('/').parse().ok()?;
    Some(format!("http://127.0.0.1:{port}"))
}

/// Reads until rclone names its address, and gives back the rest of the stream.
async fn address(stderr: ChildStderr) -> Option<(String, BufReader<ChildStderr>)> {
    let mut lines = BufReader::new(stderr);
    for _ in 0..200 {
        let mut line = vec![];
        if (&mut lines).take(64 * 1024).read_until(b'\n', &mut line).await.ok()? == 0 {
            return None;
        }
        if let Some(base) = served(&String::from_utf8_lossy(&line)) {
            return Some((base, lines));
        }
    }
    None
}

async fn start() -> Result<Private, Fault> {
    let folders = folders();
    let missing = "Install rclone from https://rclone.org/downloads/ or with a package manager, then refresh.";
    let program = find(&folders).ok_or_else(|| Fault::new("rclone Not Found", missing))?;
    let (user, password) = (chance::hex(12)?, chance::hex(24)?);
    let mut command = Command::new(program);
    command.args(["rcd", "--rc-addr", "127.0.0.1:0", "--ask-password=false", "--log-level", "NOTICE"]);
    // These would move the log away or change who may connect.
    for name in ["LOG_FILE", "USE_JSON_LOG", "SYSLOG", "LOG_SYSTEMD"] {
        command.env_remove(format!("RCLONE_{name}"));
    }
    for name in ["NO_AUTH", "SERVE", "WEB_GUI", "HTPASSWD", "CERT", "KEY", "CLIENT_CA", "BASEURL", "ALLOW_ORIGIN", "TEMPLATE"] {
        command.env_remove(format!("RCLONE_RC_{name}"));
    }
    // The environment of a process is hidden from other users, its arguments are not.
    command.env("RCLONE_RC_USER", &user).env("RCLONE_RC_PASS", &password);
    #[cfg(not(feature = "fixture-network"))]
    if let Ok(path) = std::env::join_paths(&folders) {
        command.env("PATH", path);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let failed = || Fault::new("rclone Did Not Start", "The remote control of rclone could not be started. It needs version 1.49 or newer, and a config file without a password.");
    let mut child = command.spawn().map_err(|_| failed())?;
    let stderr = child.stderr.take().ok_or_else(failed)?;
    let (base, mut rest) = tokio::time::timeout(Duration::from_secs(12), address(stderr)).await.ok().flatten().ok_or_else(failed)?;
    // The messages are not used, but rclone would stop at a full pipe.
    tokio::spawn(async move {
        let mut buffer = [0; 4096];
        while rest.read(&mut buffer).await.is_ok_and(|count| count > 0) {}
    });
    Ok(Private { base, auth: format!("Basic {}", STANDARD.encode(format!("{user}:{password}"))), child })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_address_of_this_computer_is_taken() {
        assert_eq!(served("2026/01/01 NOTICE: Serving remote control on http://127.0.0.1:53211/\n").as_deref(), Some("http://127.0.0.1:53211"));
        for bad in ["Serving remote control on http://example.org:80/", "Serving remote control on http://127.0.0.1:99999/", "Serving remote control on ", "x"] {
            assert_eq!(served(bad), None);
        }
    }

    #[test]
    fn messages_lose_their_secrets() {
        let secrets = ["пароль".to_owned(), String::new()];
        assert_eq!(scrub("bad пароль at ftp://me:x@host/a and https://b@c", &secrets), "bad ••• at ftp://•••@host/a and https://•••@c");
        assert_eq!(scrub("see https://rclone.org/x@y\nnext", &[]), "see https://rclone.org/x@y next");
        assert!(scrub(&"é://@".repeat(5000), &secrets).len() <= 600);
    }
}
