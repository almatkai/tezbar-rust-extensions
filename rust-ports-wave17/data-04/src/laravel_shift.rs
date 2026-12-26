//! Writes the Docker command that runs a Laravel Shift on a project of this computer.
use crate::{
    input,
    kit::{self, given, App, After, Fault, Page, View},
    shell,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};

/// The folder a terminal is in, in PowerShell as well as in a POSIX shell.
const HERE: &str = "${PWD}";
/// Stands for the token on the screen. The copied command has the real one in its place.
const HIDDEN: &str = "SHIFT_TOKEN=••••••••";
const SHOP: &str = "https://laravelshift.com/docker";

type Shift = (&'static str, &'static str, &'static str);

const OTHER_LARAVEL: [Shift; 8] = [
    ("UC", "Upgrade Checker", "Check an application before an upgrade"),
    ("LS", "Laravel Slimmer", "Remove what only repeats the defaults"),
    ("LL", "Laravel Linter", "Find what is not done the Laravel way"),
    ("LF", "Laravel Fixer", "Change it to the Laravel way"),
    ("TG", "Tests Generator", "Add model factories and tests"),
    ("NM", "Namespace Models", "Move the models to app/Models"),
    ("VC", "Vite Converter", "Replace Laravel Mix with Vite"),
    ("NC", "Namespace Consolidator", "Bring custom namespaces together"),
];
const LUMEN: [Shift; 1] = [("LTL", "Lumen to Laravel", "Convert a Lumen application to Laravel")];
const PHP: [Shift; 8] = [
    ("MM", "MySQL to MySQLi", "Replace the old MySQL functions"),
    ("PSR4", "PSR-4", "Move to PSR-4 namespaces"),
    ("PU6", "PHPUnit 6", "Upgrade to PHPUnit 6"),
    ("PU8", "PHPUnit 8", "Upgrade to PHPUnit 8"),
    ("PU9", "PHPUnit 9", "Upgrade to PHPUnit 9"),
    ("PU10", "PHPUnit 10", "Upgrade to PHPUnit 10"),
    ("PP", "Pest Converter", "Convert PHPUnit tests to Pest"),
    ("CIG", "CI Generator", "Write workflows for continuous integration"),
];
const TAILWIND: [Shift; 6] = [
    ("T1", "Tailwind 1.x", "From Tailwind 0.x to 1.x"),
    ("T2", "Tailwind 2.x", "From Tailwind 1.x to 2.x"),
    ("T3", "Tailwind 3.x", "From Tailwind 2.x to 3.x"),
    ("TUI", "Tailwind UI", "From Tailwind UI 1.x to 2.x"),
    ("TL", "Tailwind Linter", "Tidy up a Tailwind project"),
    ("TC", "Tailwind Converter", "Convert Bootstrap to Tailwind"),
];
const DJANGO: [Shift; 1] = [("D41", "Django 4.1", "From Django 4.0 to 4.1")];
const VERSIONS: [&str; 16] = ["4.2", "5.0", "5.1", "5.2", "5.3", "5.4", "5.5", "5.6", "5.7", "5.8", "6.x", "7.x", "8.x", "9.x", "10.x", "11.x"];

/// 5.8 is 58, 9.x is 90 and 11.x is 11.
fn code(version: &str) -> String {
    match version.split_once('.') {
        Some((major, "x")) if major.len() > 1 => major.into(),
        Some((major, "x")) => format!("{major}0"),
        Some((major, minor)) => format!("{major}{minor}"),
        None => version.into(),
    }
}

/// All Shifts by section, each as its code and what is shown for it.
fn sections() -> Vec<(&'static str, Vec<(String, String)>)> {
    let list = |shifts: &[Shift]| shifts.iter().map(|(code, name, about)| ((*code).to_owned(), format!("[{name}] {about}"))).collect::<Vec<_>>();
    let mut laravel = list(&[("PS", "Laravel PreShift", "Your guide for an upgrade")]);
    laravel.extend(VERSIONS.windows(2).map(|pair| (code(pair[1]), format!("[{}] From Laravel {} to {}", pair[1], pair[0], pair[1]))));
    laravel.extend(list(&OTHER_LARAVEL));
    vec![("Laravel", laravel), ("Lumen", list(&LUMEN)), ("PHP", list(&PHP)), ("Tailwind", list(&TAILWIND)), ("Django", list(&DJANGO))]
}

/// The folder and where it appears in the container, as one word of the command.
fn mount(path: &str, option: &str) -> Result<String, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("Enter the path of the project".into());
    }
    if !shell::can_quote(path) {
        return Err("This path cannot be written into a command".into());
    }
    let end = format!(":/project:{option}");
    if let Some(rest) = path.strip_prefix(HERE) {
        return Ok(shell::after_variable(HERE, &format!("{rest}{end}")));
    }
    // Quotation marks keep a terminal from replacing the ~ itself.
    let home = path.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])).and_then(|rest| Some(format!("{}{rest}", dirs::home_dir()?.display())));
    Ok(shell::quote(&format!("{}{end}", home.as_deref().unwrap_or(path))))
}

/// The command as it is shown, with a sign in place of the token.
fn command(screen: &Value) -> Result<String, String> {
    let mut words = vec!["docker run -v".to_owned(), mount(text(screen, "path"), text(screen, "mount"))?];
    words.push(format!("-e SHIFT_CODE={}", text(screen, "code")));
    words.push(format!("-e {HIDDEN}"));
    for (name, value) in [("GIT_AUTHOR", text(screen, "author")), ("GIT_EMAIL", text(screen, "email"))] {
        if !shell::can_quote(value) {
            return Err("The name or email address of the Git author in the settings cannot be written into a command".into());
        }
        if !value.is_empty() {
            words.push(format!("-e {}", shell::quote(&format!("{name}={value}"))));
        }
    }
    words.push("shift".into());
    Ok(words.join(" "))
}

struct LaravelShift;

impl App for LaravelShift {
    fn home(&self, payload: &Value) -> Value {
        let preferences = &payload["preferences"];
        let mount = if text(preferences, "mountOption") == "Z" { "Z" } else { "delegated" };
        json!({
            "code": "11", "path": HERE, "mount": mount, "ready": !text(preferences, "dockerToken").trim().is_empty(),
            "author": text(preferences, "gitAuthorName").trim(), "email": text(preferences, "gitAuthorEmail").trim(),
        })
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["ready"] == true {
            return Ok(());
        }
        Err(Fault::setup("Docker Token Missing", "Enter the token of your Shift for Docker license in the settings.", Some(("Open Laravel Shift", SHOP))))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let options = sections()
            .into_iter()
            .map(|(title, shifts)| {
                let items = shifts.into_iter().map(|(code, title)| ui::node("Form.Dropdown.Item", json!({"value": code, "title": title}), vec![])).collect();
                ui::node("Form.Dropdown.Section", json!({"title": title}), items)
            })
            .collect();
        let (choose, move_to) = (kit::live(view, "code"), kit::live(view, "path"));
        let made = command(screen);
        let (shown, problem) = match &made {
            Ok(command) => (command.as_str(), None),
            Err(problem) => ("", Some(problem)),
        };
        // `value` replaces what was edited by hand only when the command itself changes.
        let mut field = kit::field("TextArea", "shiftCommand", "Shift Command", screen, json!(""), json!({"value": shown, "placeholder": "The command appears here"}));
        if let (Some(problem), Some(props)) = (problem, field["props"].as_object_mut()) {
            props.insert("error".into(), json!(problem));
        }
        let fields = vec![
            kit::describe("", "Writes the Docker command that runs a Shift on your project."),
            ui::node("Form.Dropdown", json!({"id": "shiftCode", "title": "Shift Code", "value": screen["code"], "actionId": choose}), options),
            kit::field("TextField", "projectPath", "Full Project Path", screen, json!(HERE), json!({"actionId": move_to, "placeholder": "/path/to/your/project"})),
            field,
            kit::describe("", &format!("Written for {}. {HERE} is the folder the terminal is in.", shell::NAME)),
            kit::describe("Docker Token", "The copied command contains your Docker token in place of the dots. Do not share it."),
        ];
        let actions = vec![view.submit("Copy Shift Command", "copy-command", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        kit::key(view, &["cmd", "shift"], ",");
        Page::new("Generate Shift Command", kit::form(fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "code" => {
                let chosen = given(payload, "value");
                if sections().iter().any(|(_, shifts)| shifts.iter().any(|(code, _)| code == chosen)) {
                    screen["code"] = json!(chosen);
                }
                Ok(After::Redraw)
            }
            "path" => {
                screen["path"] = json!(given(payload, "value"));
                Ok(After::Redraw)
            }
            _ => {
                let shown = given(payload, "shiftCommand");
                if shown.is_empty() {
                    return Err(Fault::titled("Nothing to Copy", command(screen).err().unwrap_or_else(|| "The command is empty".into())));
                }
                let preferences = &payload["preferences"];
                let token = text(preferences, "dockerToken").trim();
                if !shell::can_quote(token) {
                    return Err(Fault::setup("Unusable Token", "The Docker token in the settings contains characters that a token does not have.", None));
                }
                input::copy(ctx, &shown.replace(HIDDEN, &shell::quote(&format!("SHIFT_TOKEN={token}")))).await?;
                if preferences["closeAfterCopy"] == true {
                    input::step_aside(ctx).await?;
                }
                Ok(After::Said("Command copied to the clipboard".into(), String::new()))
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&LaravelShift, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shift_has_its_own_code() {
        let codes: Vec<String> = sections().into_iter().flat_map(|(_, shifts)| shifts.into_iter().map(|(code, _)| code)).collect();
        assert_eq!(codes.join(" "), "PS 50 51 52 53 54 55 56 57 58 60 70 80 90 10 11 UC LS LL LF TG NM VC NC LTL MM PSR4 PU6 PU8 PU9 PU10 PP CIG T1 T2 T3 TUI TL TC D41");
    }

    #[test]
    fn commands_are_quoted_and_hide_the_token() {
        let screen = |path: &str, author: &str| json!({"code": "90", "path": path, "mount": "Z", "author": author, "email": "dev@example.com"});
        assert_eq!(
            command(&screen(HERE, "")).unwrap(),
            format!("docker run -v \"${{PWD}}{}:/project:Z{} -e SHIFT_CODE=90 -e SHIFT_TOKEN=•••••••• -e 'GIT_EMAIL=dev@example.com' shift", if cfg!(windows) { "" } else { "\"" }, if cfg!(windows) { "\"" } else { "" }),
        );
        let made = command(&screen("/srv/my app; ls", "Ann $(id)")).unwrap();
        assert!(made.contains("-v '/srv/my app; ls:/project:Z' ") && made.contains("-e 'GIT_AUTHOR=Ann $(id)' "), "{made}");
        assert!(command(&screen(" ", "")).is_err() && command(&screen("a\nb", "")).is_err() && command(&screen("a", "x\ny")).is_err());
        assert!(!command(&screen("~/app", "")).unwrap().contains('~'));
        assert!(command(&screen("~other", "")).unwrap().contains("'~other:/project:Z'"));
    }
}
