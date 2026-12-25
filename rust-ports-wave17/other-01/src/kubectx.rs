//! kubectx: shows the Kubernetes contexts of this computer and switches between them.
//!
//! The work is done by the user's own `kubectx`, or by `kubectl` when that is all there is.
use crate::kit::{self, array, copy, refresh, text, After, App, Fault, View};
use crate::tools::{self, Setup};
use serde_json::{json, Value};
use std::{ffi::OsString, path::PathBuf, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LIMIT: Duration = Duration::from_secs(12);
const MISSING: &str = "Tezbar found neither kubectx nor kubectl. Install one of them (kubectx.dev or kubernetes.io), or enter where kubectx is in the extension settings.";

struct Kube {
    /// Where the user says kubectx is.
    path: String,
    config: String,
}

/// The program, and whether it is kubectx.
struct Program(PathBuf, bool);

/// The value for `KUBECONFIG`: every file of the list with the home folder filled in.
fn config_paths(raw: &str) -> Option<OsString> {
    let parts: Vec<PathBuf> = std::env::split_paths(raw.trim())
        .map(|part| tools::expanded(&part.to_string_lossy()))
        .filter(|part| !part.as_os_str().is_empty())
        .collect();
    (!parts.is_empty()).then(|| std::env::join_paths(parts).ok())?
}

/// kubectx reads `-d name` as "delete" and `new=old` as "rename", so such names never reach it.
fn safe_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && !name.contains('=') && !name.chars().any(char::is_control)
}

fn names(output: &str) -> Vec<String> {
    let mut names: Vec<String> = vec![];
    for line in tools::plain(output).lines().map(str::trim).filter(|line| !line.is_empty()) {
        if !names.iter().any(|known| known == line) {
            names.push(line.to_owned());
        }
    }
    names
}

impl Kube {
    fn program(&self) -> Result<Program, Fault> {
        if !self.path.is_empty() {
            let path = tools::expanded(&self.path);
            // The folder that has kubectx in it is accepted too.
            let found = if path.is_dir() { tools::find("kubectx", std::slice::from_ref(&path)) } else { Some(path) };
            return found
                .filter(|path| path.is_absolute() && tools::runnable(path))
                .map(|path| Program(path, true))
                .ok_or_else(|| Fault::setup("There is no kubectx at the path from the extension settings. Correct it, or leave it empty."));
        }
        let folders = tools::folders();
        let found = |name| tools::find(name, &folders);
        let program = found("kubectx").map(|path| Program(path, true)).or_else(|| found("kubectl").map(|path| Program(path, false)));
        program.ok_or_else(|| Fault::setup(MISSING))
    }

    async fn run(&self, program: &Program, args: &[&str]) -> Result<tools::Output, String> {
        let mut setup = Setup::default();
        // Without this kubectx starts fzf, or colours the names.
        setup.env.extend([("KUBECTX_IGNORE_FZF".into(), "1".into()), ("NO_COLOR".into(), "1".into())]);
        if let Some(config) = config_paths(&self.config) {
            setup.env.push(("KUBECONFIG".into(), config));
        }
        tools::run(&program.0, args, setup, LIMIT).await
    }

    async fn contexts(&self) -> Result<(Vec<String>, String), Fault> {
        let program = self.program()?;
        let (list, current): (&[&str], &[&str]) = match program.1 {
            true => (&[], &["-c"]),
            false => (&["config", "get-contexts", "-o", "name"], &["config", "current-context"]),
        };
        let (list, current) = tokio::join!(self.run(&program, list), self.run(&program, current));
        let list = list?;
        if !list.ok {
            return Err(format!("The contexts could not be read: {}", list.reason("no reason was given")).into());
        }
        // Without a current context this fails, and that is fine.
        let current = current.ok().filter(|output| output.ok).map(|output| names(&output.stdout)).unwrap_or_default();
        Ok((names(&list.stdout), current.into_iter().next().unwrap_or_default()))
    }

    async fn switch(&self, name: &str) -> Result<(), Fault> {
        if !safe_name(name) {
            return Err("kubectx cannot switch to a context with this name".into());
        }
        let program = self.program()?;
        let args: &[&str] = if program.1 { &[name] } else { &["config", "use-context", name] };
        let output = self.run(&program, args).await?;
        if !output.ok {
            return Err(format!("The context was not changed: {}", output.reason("no reason was given")).into());
        }
        Ok(())
    }
}

impl App for Kube {
    fn home(&self, _command: &str) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (rows, current) = self.contexts().await?;
        screen["rows"] = json!(rows);
        screen["current"] = json!(current);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let current = text(screen, "current");
        let mut rows = vec![];
        for (index, name) in array(&screen["rows"]).iter().filter_map(Value::as_str).enumerate() {
            let active = name == current;
            let mut actions = vec![];
            if !active {
                actions.push(view.action("Switch to This Context", "switch", name));
            }
            actions.extend([copy(view, "Copy Name", name, "Name copied"), again.clone()]);
            let note = if active { vec![kit::tag("Current", "green")] } else { vec![] };
            let mut row = kit::row(&format!("c{index}"), name, "", note, actions);
            row["props"]["icon"] = json!(if active { "Checkmark" } else { "Circle" });
            rows.push(row);
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Contexts", "The Kubernetes configuration of this computer has no contexts.", &[again]));
        }
        ("Switch Cluster".into(), kit::list(rows, json!({"searchBarPlaceholder": "Search contexts"})))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb != "switch" {
            return Ok(After::Redraw);
        }
        let name = data.as_str().unwrap_or_default();
        self.switch(name).await?;
        Ok(After::Away(format!("Switched to {}", ui::clean_line(name, 200))))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let setting = |name: &str| text(&payload["preferences"], name).trim().to_owned();
    let kube = Kube { path: setting("kubectxPath"), config: setting("kubeConfig") };
    kit::serve(&kube, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_would_do_something_else_are_refused() {
        for good in ["prod", "arn:aws:eks:eu:1:cluster/a", "мой кластер", "a@b"] {
            assert!(safe_name(good), "{good}");
        }
        for bad in ["", "-d", "-", "--unset", "a=b", "a\nb"] {
            assert!(!safe_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_list_is_read_without_colours_and_repeats() {
        assert_eq!(names("\u{1b}[33mprod\u{1b}[0m\r\n dev \n\nprod\n"), ["prod", "dev"]);
        assert!(names("\n").is_empty());
    }

    #[test]
    fn an_empty_configuration_setting_changes_nothing() {
        assert_eq!(config_paths("  "), None);
        assert_eq!(config_paths("/a/b"), Some("/a/b".into()));
        let two = std::env::join_paths(["/a", "/b"]).unwrap();
        assert_eq!(config_paths(&two.to_string_lossy()), Some(two));
    }
}
