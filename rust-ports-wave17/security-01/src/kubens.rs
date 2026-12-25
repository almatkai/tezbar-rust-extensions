//! kubens: shows the namespaces of the current Kubernetes cluster and switches between them.
//!
//! The work is done by the user's own `kubens`, or by `kubectl` when that is all there is.
use crate::{
    shared::{self, Step},
    tools::{self, Output, Setup},
};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LIMIT: Duration = Duration::from_secs(25);
const SITE: &str = "https://github.com/ahmetb/kubectx";

/// The program, and whether it is kubens.
struct Program(PathBuf, bool);

fn program() -> Option<Program> {
    let folders = tools::folders();
    let found = |name| tools::find(name, &folders);
    found("kubens").map(|path| Program(path, true)).or_else(|| found("kubectl").map(|path| Program(path, false)))
}

/// kubens reads a name that starts with a dash as an option or as "the one before".
fn safe_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && !name.chars().any(|c| c.is_control() || c.is_whitespace())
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

impl Program {
    async fn run(&self, args: &[&str]) -> Result<Output, String> {
        // Without this kubens starts fzf, or colours the names.
        let env = vec![("KUBECTX_IGNORE_FZF".into(), "1".into()), ("NO_COLOR".into(), "1".into())];
        tools::run(&self.0, args, Setup { env, ..Setup::default() }, LIMIT).await
    }

    /// The namespaces and the current one.
    async fn namespaces(&self) -> Result<(Vec<String>, String), String> {
        let (list, current): (&[&str], &[&str]) = match self.1 {
            true => (&[], &["-c"]),
            false => (
                &["get", "namespaces", "-o", "jsonpath={range .items[*]}{.metadata.name}{\"\\n\"}{end}"],
                &["config", "view", "--minify", "-o", "jsonpath={..namespace}"],
            ),
        };
        let (list, current) = tokio::join!(self.run(list), self.run(current));
        let list = list?;
        if !list.ok {
            return Err(format!("The namespaces could not be read: {}", list.reason("no reason was given")));
        }
        let current = current.ok().filter(|output| output.ok).and_then(|output| names(&output.stdout).into_iter().next());
        // A context without a namespace uses the one called "default".
        Ok((names(&list.stdout), current.unwrap_or_else(|| "default".into())))
    }

    async fn switch(&self, name: &str) -> Result<(), String> {
        if !safe_name(name) {
            return Err("There is no namespace with this name".into());
        }
        let setting = format!("--namespace={name}");
        let args: &[&str] = if self.1 { &[name] } else { &["config", "set-context", "--current", &setting] };
        let output = self.run(args).await?;
        if !output.ok {
            return Err(format!("The namespace was not changed: {}", output.reason("no reason was given")));
        }
        Ok(())
    }
}

async fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let Some(program) = program() else {
        let actions = [view.action("Open the kubectx Page", "open", SITE), view.action("Refresh", "refresh", Value::Null)];
        let text = "Tezbar found neither kubens nor kubectl. Install one of them and refresh.";
        return shared::notice(state, view, "kubens is missing", text, &actions, None);
    };
    let (names, current) = match program.namespaces().await {
        Ok(found) => found,
        Err(reason) => return shared::failed(state, "No connection to the cluster", &reason),
    };
    let again = view.action("Refresh", "refresh", Value::Null);
    if names.is_empty() {
        return shared::notice(state, view, "No namespaces", "The current cluster shows no namespaces.", &[again], None);
    }
    let mut rows = vec![];
    for name in &names {
        let active = *name == current;
        let mut actions = vec![];
        if !active {
            actions.push(view.action("Switch to This Namespace", "switch", name.as_str()));
        }
        actions.extend([view.action("Copy Name", "copy", name.as_str()), again.clone()]);
        let note = if active { "Current" } else { "" };
        rows.push(shared::row(name, name, "", if active { "Checkmark" } else { "Circle" }, &[note.into()], &actions));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search namespaces"}), rows);
    shared::finish(state, view, "Switch Namespace", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => Ok(reply),
        Step::Verb(verb, data) if verb == "switch" => {
            let name = data.as_str().unwrap_or_default();
            program().ok_or("kubens and kubectl are missing")?.switch(name).await?;
            let reply = draw(state).await;
            shared::hide(ctx).await;
            Ok(shared::say(reply, &format!("Switched to {}", shared::clip(name, 80))))
        }
        Step::Verb(..) => Ok(sdk::unchanged()),
        Step::Show { .. } => Ok(draw(state).await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_would_do_something_else_are_refused() {
        assert!(safe_name("kube-system") && safe_name("dev"));
        for bad in ["", "-", "--unset", "-c", "a b", "a\nb"] {
            assert!(!safe_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_list_is_read_without_colours_and_repeats() {
        assert_eq!(names("\u{1b}[33mdefault\u{1b}[0m\r\n dev \n\ndefault\n"), ["default", "dev"]);
        assert!(names("\n").is_empty());
    }
}
