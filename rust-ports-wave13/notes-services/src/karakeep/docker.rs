//! Updating a Karakeep server that runs on this computer under Docker Compose.
//!
//! The container is found through the port in the server address, never by a name the user
//! did not choose. Anything unclear is a refusal with a reason.
use super::{top, top_mut, App};
use crate::shared as s;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const RELEASES: &str = "https://github.com/karakeep-app/karakeep/releases";

struct Output {
    ok: bool,
    out: String,
    err: String,
}

struct Docker(PathBuf);

impl Docker {
    /// The PATH first, then where Docker's own installers put it.
    fn find() -> Option<Self> {
        let names: &[&str] = if cfg!(windows) { &["docker.exe", "docker.cmd"] } else { &["docker"] };
        let mut folders: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        if cfg!(windows) {
            folders.push(r"C:\Program Files\Docker\Docker\resources\bin".into());
        } else {
            folders.extend(["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"].map(PathBuf::from));
            folders.extend(dirs::home_dir().into_iter().flat_map(|home| [home.join(".docker/bin"), home.join(".orbstack/bin")]));
        }
        folders
            .iter()
            .filter(|folder| folder.is_absolute())
            .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
            .find(|file| file.is_file())
            .map(Self)
    }

    async fn run<S: AsRef<std::ffi::OsStr>>(&self, args: &[S], seconds: u64) -> Result<Output, String> {
        let mut command = tokio::process::Command::new(&self.0);
        command.args(args).stdin(Stdio::null()).kill_on_drop(true);
        // Compose looks for credential helpers next to the program.
        if let (Some(folder), Some(path)) = (self.0.parent(), std::env::var_os("PATH")) {
            let all = std::env::split_paths(&path).chain([folder.to_owned()]);
            if let Ok(joined) = std::env::join_paths(all) {
                command.env("PATH", joined);
            }
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let output = tokio::time::timeout(Duration::from_secs(seconds), command.output())
            .await
            .map_err(|_| format!("Docker did not finish within {seconds} seconds."))?
            .map_err(|_| "Docker could not be started.".to_owned())?;
        Ok(Output {
            ok: output.status.success(),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    async fn containers(&self) -> Result<Vec<Container>, String> {
        let list = self.run(&["ps", "-aq", "--no-trunc"], 15).await?;
        if !list.ok {
            return Err("Docker did not list its containers.".into());
        }
        let ids: Vec<&str> = list.out.split_whitespace().filter(|id| id.bytes().all(|b| b.is_ascii_hexdigit())).take(500).collect();
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let args: Vec<&str> = std::iter::once("inspect").chain(ids).collect();
        let reply = self.run(&args, 20).await?;
        // `inspect` still lists the others when a container has just gone away.
        let all: Value = serde_json::from_str(&reply.out).map_err(|_| "Docker described its containers in a way that could not be read.")?;
        Ok(all.as_array().into_iter().flatten().map(Container::new).collect())
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Container {
    id: String,
    image: String,
    image_id: String,
    running: bool,
    project: String,
    service: String,
    folder: String,
    files: Vec<String>,
    env_files: Vec<String>,
    ports: Vec<(String, u16)>,
    version: String,
}

impl Container {
    fn new(raw: &Value) -> Self {
        let labels = &raw["Config"]["Labels"];
        let compose = |key: &str| ui::text(labels, &format!("com.docker.compose.{key}")).to_owned();
        let split = |text: String| text.split(',').map(str::trim).filter(|f| !f.is_empty()).map(str::to_owned).collect();
        let mut ports = vec![];
        for (inner, bindings) in raw["HostConfig"]["PortBindings"].as_object().into_iter().flatten() {
            for binding in bindings.as_array().into_iter().flatten().filter(|_| inner.ends_with("/tcp")) {
                if let Ok(port) = ui::text(binding, "HostPort").parse() {
                    ports.push((ui::text(binding, "HostIp").to_owned(), port));
                }
            }
        }
        Self {
            id: ui::text(raw, "Id").to_owned(),
            image: ui::text(&raw["Config"], "Image").to_owned(),
            image_id: ui::text(raw, "Image").to_owned(),
            running: raw["State"]["Status"] == "running",
            project: compose("project"),
            service: compose("service"),
            folder: compose("project.working_dir"),
            files: split(compose("project.config_files")),
            env_files: split(compose("project.environment_file")),
            ports,
            version: ui::text(labels, "org.opencontainers.image.version").to_owned(),
        }
    }

    fn serves(&self, port: u16) -> bool {
        self.ports.iter().any(|(ip, p)| *p == port && matches!(ip.as_str(), "" | "0.0.0.0" | "::" | "127.0.0.1" | "::1"))
    }

    fn named_karakeep(&self) -> bool {
        let image = self.image.to_lowercase();
        image.contains("karakeep") || image.contains("hoarder")
    }
}

/// The one container behind `port`, or why there is none to work with.
fn choose(all: &[Container], port: u16) -> Result<&Container, String> {
    let mut found: Vec<&Container> = all.iter().filter(|c| c.serves(port)).collect();
    if found.iter().any(|c| c.running) {
        found.retain(|c| c.running);
    }
    let [one] = found[..] else {
        return Err(if found.is_empty() {
            format!("No Docker container uses port {port}. If Karakeep runs without Docker, update it the way you installed it.")
        } else {
            format!("Several Docker containers use port {port}, so it is not clear which one is Karakeep. Update it in a terminal.")
        });
    };
    if !one.named_karakeep() {
        return Err(format!("The container on port {port} is not Karakeep. Its image is {}.", s::clip(&one.image, 100)));
    }
    if one.project.is_empty() || one.files.is_empty() || one.folder.is_empty() {
        return Err("This Karakeep container was not started with Docker Compose, so its settings are not known. Update it the way you started it.".into());
    }
    Ok(one)
}

fn compose_args(c: &Container, rest: &[&str]) -> Vec<String> {
    let mut args = vec!["compose".to_owned(), "--project-name".into(), c.project.clone(), "--project-directory".into(), c.folder.clone()];
    for file in &c.files {
        args.extend(["--file".to_owned(), file.clone()]);
    }
    for file in &c.env_files {
        args.extend(["--env-file".to_owned(), file.clone()]);
    }
    args.extend(rest.iter().map(|a| (*a).to_owned()));
    args
}

fn classify(error: &str) -> &'static str {
    let error = error.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| error.contains(w));
    if has(&["no space left", "disk full", "not enough space"]) {
        "The disk is full. Free some space, then try again."
    } else if has(&["port is already allocated", "address already in use", "is already in use", "ports are not available"]) {
        "Another program or container uses the same port or name."
    } else if has(&["unauthorized", "access denied", "denied:", "authentication required"]) {
        "The image store refused access. Sign in with docker login, then try again."
    } else if has(&["no such host", "timeout", "timed out", "connection refused", "network is unreachable", "tls handshake", "dial tcp"]) {
        "Docker could not download the images. Check your connection."
    } else {
        "Docker Compose stopped with an error."
    }
}

impl App<'_> {
    pub async fn load_update(&self, state: &mut Value) {
        let outcome = self.inspect().await;
        let screen = top_mut(state);
        screen["result"] = Value::Null;
        match outcome {
            Ok((found, _)) => {
                screen["error"] = Value::Null;
                screen["found"] = json!({
                    "project": found.project, "image": found.image, "running": found.running,
                    "version": found.version, "folder": found.folder,
                });
                let release = self.release(&found).await;
                top_mut(state)["release"] = release;
            }
            Err(text) => {
                screen["error"] = json!(text);
                screen["found"] = Value::Null;
            }
        }
    }

    /// Everything that must be true before Docker is asked to change something.
    async fn inspect(&self) -> Result<(Container, Docker), String> {
        let Some((host, port)) = self.api.local() else {
            return Err("The server address in the settings is not on this computer. Update Karakeep on the computer it runs on.".into());
        };
        let docker = tokio::task::spawn_blocking(Docker::find)
            .await
            .ok()
            .flatten()
            .ok_or("Docker was not found on this computer. Install Docker Desktop, or update Karakeep the way you installed it.")?;
        if !docker.run(&["info", "--format", "{{.ServerVersion}}"], 15).await?.ok {
            return Err("Docker is installed but not running. Start Docker, then refresh.".into());
        }
        let found = choose(&docker.containers().await?, port)?.clone();
        for file in found.files.iter().chain(&found.env_files) {
            let path = PathBuf::from(file);
            let there = tokio::task::spawn_blocking(move || Path::new(&path).is_file()).await.unwrap_or(false);
            if !there {
                return Err(format!("The Compose file of this container is gone: {}", s::clip(file, 300)));
            }
        }
        let answers = self.answers().await;
        if found.running && !answers {
            return Err(format!("The container runs, but nothing at {host}:{port} answers as Karakeep with your key. Check the address and the key, or wait if it has just started."));
        }
        if !found.running && answers {
            return Err(format!("The container is stopped, yet another Karakeep answers on port {port}. Nothing was changed."));
        }
        Ok((found, docker))
    }

    async fn answers(&self) -> bool {
        self.api.get("api/v1/lists").await.is_ok_and(|reply| reply["lists"].is_array())
    }

    /// The notes of the newest version. The update works without them.
    async fn release(&self, found: &Container) -> Value {
        let request = Request::get("https://api.github.com/repos/karakeep-app/karakeep/releases/latest")
            .header("Accept", "application/vnd.github+json");
        let Ok(reply) = s::json(request, "GitHub", &[]).await else { return Value::Null };
        let tag = ui::clean_line(ui::text(&reply, "tag_name"), 60);
        if tag.is_empty() {
            return Value::Null;
        }
        let current = !found.version.is_empty() && tag.trim_start_matches('v') == found.version.trim_start_matches('v');
        json!({"tag": tag, "notes": ui::bounded(ui::text(&reply, "body"), 60_000), "current": current})
    }

    /// Updates or starts the server, once, after the user agreed.
    pub async fn run_docker(&self, verb: &str, state: &mut Value) {
        // Look again: the screen may have been open for a long time.
        let (found, docker) = match self.inspect().await {
            Ok(both) => both,
            Err(text) => {
                top_mut(state)["error"] = json!(text);
                return;
            }
        };
        let start_only = verb == "startServer";
        let project = s::clip(&ui::clean_line(&found.project, 200), 60);
        let (title, detail, button) = if start_only {
            ("Start Karakeep?", format!("Docker starts the stopped containers of \"{project}\"."), "Start")
        } else {
            ("Update Karakeep?", format!("Docker downloads the newest images of \"{project}\" and restarts it. Karakeep is not reachable for a moment."), "Update")
        };
        if !s::confirm(self.ctx, title, &detail, button).await {
            return;
        }
        let before = self.images(&docker, &found.project).await;
        // `start` keeps the containers exactly as they are; `up` may create them anew.
        let rest: &[&str] = if start_only { &["start"] } else { &["up", "--detach", "--pull", "always"] };
        let result = docker.run(&compose_args(&found, rest), 200).await;
        let after = self.images(&docker, &found.project).await;
        let changed: Vec<String> = after.difference(&before).map(|(service, _)| service.clone()).collect();
        let mut report = match result {
            Ok(output) if output.ok => json!({"ok": true}),
            Ok(output) => {
                let mut tail: Vec<&str> = output.err.lines().rev().filter(|l| !l.trim().is_empty()).take(6).collect();
                tail.reverse();
                let mut tail = ui::bounded(&tail.join("\n"), 3000);
                for secret in self.api.secrets().iter().filter(|x| x.len() > 3) {
                    tail = tail.replace(secret, "***");
                }
                json!({"ok": false, "text": classify(&output.err), "tail": s::clip(&tail, 900)})
            }
            Err(text) => json!({"ok": false, "text": format!("{text} It may still be working. Refresh to see the current state.")}),
        };
        if report["ok"] == true {
            let mut up = false;
            for _ in 0..20 {
                up = self.answers().await;
                if up {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            report["up"] = json!(up);
        }
        report["started"] = json!(start_only);
        report["changed"] = json!(changed);
        top_mut(state)["result"] = report;
    }

    async fn images(&self, docker: &Docker, project: &str) -> BTreeSet<(String, String)> {
        let all = docker.containers().await.unwrap_or_default();
        all.into_iter().filter(|c| c.project == project).map(|c| (c.service, c.image_id)).collect()
    }

    // ------------------------------------------------------------ views

    pub fn update_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return view;
        }
        let mut view = View::default();
        let screen = top(state);
        let (found, result, release) = (&screen["found"], &screen["result"], &screen["release"]);
        let mut out = String::new();
        if result.is_object() {
            view.action("Check Again", "refresh", Value::Null);
            out.push_str(&self.report(result));
        } else if found["running"] == true {
            view.action("Update Karakeep", "update", Value::Null);
            view.action("Refresh", "refresh", Value::Null);
            out.push_str(&format!("# {}\n\n", self.word(if release["current"] == true { "Karakeep is up to date" } else { "Karakeep is running" })));
        } else {
            view.action("Start Karakeep", "startServer", Value::Null);
            view.action("Refresh", "refresh", Value::Null);
            out.push_str(&format!("# {}\n\n", self.word("Karakeep is stopped")));
        }
        view.action("Open Release Notes", "open", RELEASES);
        view.action("Open Settings", "settings", Value::Null);
        if let (Some(tag), false) = (release["tag"].as_str(), result["ok"] == false) {
            out.push_str(&format!("---\n\n## {} {}\n\n{}", self.word("Newest version"), ui::escape_markdown(tag), s::note_markdown(ui::text(release, "notes"))));
        }
        let facts = [("Project", "project"), ("Image", "image"), ("Version", "version"), ("Folder", "folder")];
        let facts = facts.iter().filter_map(|(title, key)| s::label("Detail", title, &s::clip(ui::text(found, key), 300))).collect();
        let root = s::detail(&mut view, out, facts, false);
        self.finish(view, state, "Update Karakeep", root)
    }

    fn report(&self, result: &Value) -> String {
        if result["ok"] != true {
            let tail = ui::text(result, "tail");
            let mut out = format!("# {}\n\n{}\n\n", self.word("The update did not finish"), ui::escape_markdown(ui::text(result, "text")));
            if !tail.is_empty() {
                out.push_str(&format!("{}\n\n", s::preview(tail)));
            }
            return out;
        }
        let changed = s::picked(result, "changed").join(", ");
        let title = match (result["started"] == true, changed.is_empty()) {
            (true, _) => "Karakeep was started",
            (_, true) => "Nothing new to install",
            _ => "Karakeep was updated",
        };
        let mut out = format!("# {}\n\n", self.word(title));
        if result["started"] != true && !changed.is_empty() {
            out.push_str(&format!("{}: {}\n\n", self.word("New images"), ui::escape_markdown(&changed)));
        }
        if result["up"] != true {
            out.push_str("The server does not answer yet. Large updates can take a few minutes. Check again shortly.\n\n");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(project: &str, image: &str, port: &str, status: &str) -> Container {
        Container::new(&json!({
            "Id": "ab", "Image": "sha256:1", "State": {"Status": status},
            "HostConfig": {"PortBindings": {"3000/tcp": [{"HostIp": "", "HostPort": port}], "53/udp": [{"HostPort": "3000"}]}},
            "Config": {"Image": image, "Labels": {
                "com.docker.compose.project": project, "com.docker.compose.service": "web",
                "com.docker.compose.project.working_dir": "/srv/k", "com.docker.compose.project.config_files": "/srv/k/a.yml,/srv/k/b.yml",
            }},
        }))
    }

    #[test]
    fn the_container_must_be_clear() {
        let image = "ghcr.io/karakeep-app/karakeep:release";
        let good = container("k", image, "3000", "running");
        assert_eq!(choose(&[good.clone()], 3000).unwrap().project, "k");
        assert!(choose(&[good.clone()], 4000).unwrap_err().contains("No Docker container"));
        assert!(choose(&[good.clone(), container("other", image, "3000", "running")], 3000).unwrap_err().contains("Several"));
        assert_eq!(choose(&[container("old", image, "3000", "exited"), good], 3000).unwrap().project, "k");
        assert!(choose(&[container("k", "nginx", "3000", "running")], 3000).unwrap_err().contains("not Karakeep"));
        assert!(choose(&[container("", image, "3000", "running")], 3000).unwrap_err().contains("Compose"));
        assert!(Container::new(&json!(null)).ports.is_empty());
    }

    #[test]
    fn compose_gets_a_list_of_arguments() {
        let c = container("a; rm -rf /", "karakeep", "3000", "running");
        assert_eq!(
            compose_args(&c, &["up"]),
            ["compose", "--project-name", "a; rm -rf /", "--project-directory", "/srv/k", "--file", "/srv/k/a.yml", "--file", "/srv/k/b.yml", "up"]
        );
    }

    #[test]
    fn docker_errors_become_advice() {
        assert!(classify("write /x: no space left on device").contains("disk"));
        assert!(classify("Bind for 0.0.0.0:3000 failed: port is already allocated").contains("port"));
        assert!(classify("dial tcp: lookup ghcr.io: no such host").contains("connection"));
        assert!(classify("???").contains("stopped with an error"));
    }
}
