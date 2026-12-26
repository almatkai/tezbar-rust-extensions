//! The command line of Orca: where it is, how it is asked, and how its app comes to the front.
use crate::kit::{self, text, Fault};
use crate::places;
use crate::process::{Job, Output, Trouble};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

/// The default of the setting. On Windows it stands for the usual place there.
const DEFAULT: &str = "/Applications/Orca.app/Contents/Resources/bin/orca";
/// The oldest version that knows everything this extension asks for.
const OLDEST: &str = "1.4.265";
const SECONDS: u64 = 15;

fn usual() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![DEFAULT.into()];
    }
    let inside = |folder: PathBuf| folder.join("resources").join("bin").join("orca.exe");
    vec![inside(places::local_data().join("Programs").join("orca")), inside(places::program_files().join("Orca"))]
}

fn program(payload: &Value) -> Result<PathBuf, Fault> {
    let chosen = kit::pref(payload, "orcaPath");
    let found = if chosen.is_empty() || chosen == DEFAULT { places::find("orca", &usual()) } else { Some(places::expand(&chosen)).filter(|path| path.is_absolute() && path.is_file()) };
    found.ok_or_else(|| Fault::setup("Orca Not Found", "The command line of Orca was not found. Install Orca, or enter the path of its program orca in the extension settings."))
}

/// Why Orca gave no result.
pub struct Problem {
    pub fault: Fault,
    /// It did not answer in time. What it was asked to do may still happen.
    pub late: bool,
}

impl From<Problem> for Fault {
    fn from(problem: Problem) -> Self {
        problem.fault
    }
}

fn refused(message: &str) -> Fault {
    if message.starts_with("Unknown command") || message.starts_with("Unknown flag") {
        return Fault::titled("Orca Is Too Old", format!("Update Orca to {OLDEST} or later."));
    }
    let message = kit::line(message);
    Fault::titled("Orca Refused", if message.is_empty() { "Orca reported a problem without details.".into() } else { message })
}

/// Every answer of Orca comes in the same envelope.
fn unwrap(output: &Output) -> Result<Value, Fault> {
    let mut answer: Value = serde_json::from_str(&output.exact()).unwrap_or(Value::Null);
    match answer["ok"].as_bool() {
        Some(true) => Ok(answer.as_object_mut().and_then(|answer| answer.remove("result")).unwrap_or(Value::Null)),
        Some(false) => Err(refused(text(&answer["error"], "message"))),
        None if output.success => Err(Fault::titled("Unexpected Answer", "Orca sent an answer that could not be read.")),
        None => Err(Fault::titled("Could Not Reach Orca", format!("Is the Orca app running? Its command line says: {}", output.reason()))),
    }
}

/// Asks Orca once. The message of a problem never holds the arguments, because they can hold a
/// prompt.
pub async fn call(payload: &Value, args: &[&str]) -> Result<Value, Problem> {
    let sure = |fault: Fault| Problem { fault, late: false };
    let program = program(payload).map_err(sure)?;
    let args: Vec<&str> = args.iter().copied().chain(["--json"]).collect();
    match Job::new(&program, &args, &places::home()).seconds(SECONDS).run().await {
        Ok(output) => unwrap(&output).map_err(sure),
        Err(trouble @ Trouble::Start(_)) => Err(sure(trouble.into())),
        Err(Trouble::Late(_)) => Err(Problem { fault: Fault::titled("No Answer From Orca", "Orca did not answer in time."), late: true }),
    }
}

/// Asks Orca for a change. When it does not answer in time, nobody knows whether it happened.
pub async fn change(payload: &Value, args: &[&str]) -> Result<Value, Fault> {
    call(payload, args).await.map_err(|problem| match problem.late {
        true => Fault::titled("No Confirmation", "Orca did not answer in time. It may have done this all the same: look in Orca before you try again."),
        false => problem.fault,
    })
}

/// The app that a command line belongs to.
fn app(program: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        return program.ancestors().nth(3).map(|folder| folder.join("Orca.exe"));
    }
    program.ancestors().find(|folder| folder.extension().is_some_and(|kind| kind == "app")).map(Path::to_path_buf)
}

/// Brings Orca to the front and hides Tezbar.
pub async fn open(ctx: &ExtensionContext, payload: &Value) -> Result<(), Fault> {
    let app = app(&program(payload)?).filter(|app| app.exists());
    let app = app.ok_or_else(|| Fault::titled("Orca App Not Found", "The app does not lie around its command line. Open Orca yourself."))?;
    ui::checked(sdk::open(ctx, &app.to_string_lossy()).await?, "Tezbar could not open Orca")?;
    // Orca is in front already; a window that stays open is no failure.
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
    Ok(())
}

/// The folder at the end of a path of any system. It is what Orca shows as the project.
pub fn folder(path: &str) -> &str {
    path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(path)
}

pub fn branch(raw: &str) -> &str {
    raw.strip_prefix("refs/heads/").unwrap_or(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_around_its_command_line() {
        if cfg!(windows) {
            assert_eq!(app(Path::new(r"C:\x\orca\resources\bin\orca.exe")), Some(r"C:\x\orca\Orca.exe".into()));
        } else {
            assert_eq!(app(Path::new(DEFAULT)), Some("/Applications/Orca.app".into()));
            assert_eq!(app(Path::new("/usr/local/bin/orca")), None);
        }
    }

    #[test]
    fn names_come_from_paths_of_any_system() {
        assert_eq!([folder("/srv/app/"), folder(r"D:\code\app"), folder("app"), folder("/")], ["app", "app", "app", "/"]);
        assert_eq!([branch("refs/heads/a/b"), branch("main")], ["a/b", "main"]);
    }

    #[test]
    fn an_old_orca_is_told_apart() {
        assert_eq!(refused("Unknown flag --read").title, "Orca Is Too Old");
        assert_eq!(refused("No such\nworktree").message, "No such worktree");
        assert!(refused("").message.contains("without details"));
    }
}
