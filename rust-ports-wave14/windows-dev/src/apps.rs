//! Opening folders in installed applications and terminals.
use crate::kit::effect;
use crate::places;
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// An application chosen in the settings: a path, a name, or both.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    pub name: String,
    pub path: String,
}

impl App {
    pub fn chosen(preferences: &Value, key: &str) -> Option<Self> {
        let value = &preferences[key];
        let (mut name, mut path) = (ui::text(value, "name").trim(), ui::text(value, "path").trim());
        if let Some(raw) = value.as_str().map(str::trim) {
            (name, path) = if raw.contains(['/', '\\']) { ("", raw) } else { (raw, "") };
        }
        if name.is_empty() {
            let last = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let ending = last.rsplit_once('.').filter(|(_, end)| ["app", "exe", "lnk"].iter().any(|e| end.eq_ignore_ascii_case(e)));
            name = ending.map_or(last, |(stem, _)| stem);
        }
        (!name.is_empty()).then(|| Self { name: name.to_owned(), path: path.to_owned() })
    }

    /// Where the application is. The settings may hold only a name.
    async fn find(&self, ctx: &ExtensionContext) -> Result<String, String> {
        let path = Path::new(&self.path);
        if self.path.starts_with("shell:AppsFolder\\") || (path.is_absolute() && places::present(path)) {
            return Ok(self.path.clone());
        }
        let wanted = self.name.to_lowercase();
        let apps = installed(ctx).await?;
        let same = |app: &&App| {
            let name = app.name.to_lowercase();
            name == wanted || name == format!("{wanted} (user)")
        };
        // Among equals a file is better than a Store entry.
        let found = apps.iter().filter(same).min_by_key(|app| app.path.starts_with("shell:"));
        found.map(|app| app.path.clone()).ok_or_else(|| format!("{} was not found. Choose an installed application in the extension settings.", self.name))
    }
}

pub async fn installed(ctx: &ExtensionContext) -> Result<Vec<App>, String> {
    let reply = effect(ctx, "host.apps.list", json!({})).await?;
    let app = |value: &Value| App { name: ui::text(value, "name").to_owned(), path: ui::text(value, "path").to_owned() };
    let list = reply.as_array().into_iter().flatten().map(app);
    Ok(list.filter(|app| !app.name.is_empty() && !app.path.is_empty()).collect())
}

pub async fn open_with(ctx: &ExtensionContext, folder: &str, app: &App) -> Result<(), String> {
    let program = app.find(ctx).await?;
    effect(ctx, "host.shell.openWithApp", json!({"path": folder, "appPath": program})).await.map(|_| ())
}

pub fn terminal(preferences: &Value) -> App {
    let usual = if cfg!(windows) {
        App { name: "Command Prompt".into(), path: String::new() }
    } else {
        App { name: "Terminal".into(), path: "/System/Applications/Utilities/Terminal.app".into() }
    };
    App::chosen(preferences, "terminalApp").unwrap_or(usual)
}

pub async fn open_terminal(ctx: &ExtensionContext, app: &App, folder: &str) -> Result<(), String> {
    #[cfg(windows)]
    if let Some(launch) = launch(app, folder)? {
        return launch.start().await;
    }
    open_with(ctx, folder, app).await
}

/// How to start a console program in a folder, or `None` for one that takes a path.
#[cfg(windows)]
fn launch(app: &App, folder: &str) -> Result<Option<crate::detached::Launch>, String> {
    let path = Path::new(&app.path);
    let given = path.is_absolute() && places::present(path) && app.path.to_lowercase().ends_with(".exe");
    let (name, file) = (app.name.to_lowercase(), places::name(path).to_lowercase());
    let known = match name.as_str() {
        "terminal" | "wt" | "windowsterminal" => "wt",
        _ if name.starts_with("windows terminal") => "wt",
        _ if name.starts_with("powershell 7") || name == "pwsh" => "pwsh",
        _ if name.starts_with("windows powershell") || name.starts_with("powershell") => "powershell",
        "command prompt" | "cmd" => "cmd",
        _ => "",
    };
    let program = if given {
        path.to_owned()
    } else if known.is_empty() {
        return Ok(None);
    } else {
        places::program(known).ok_or_else(|| format!("{} was not found. Choose another terminal in the extension settings.", app.name))?
    };
    let arguments = if known == "wt" || file == "wt.exe" {
        // Windows Terminal reads `;` as "next command" unless a backslash precedes it.
        vec!["new-tab".to_owned(), "-d".into(), folder.replace(';', "\\;")]
    } else if known == "pwsh" || known == "powershell" {
        vec!["-NoLogo".to_owned(), "-NoExit".into()]
    } else {
        vec![]
    };
    let mut launch = crate::detached::Launch::new(&program, arguments);
    launch.folder = Some(folder.into());
    Ok(Some(launch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_may_hold_a_path_a_name_or_an_object() {
        let chosen = |value: Value| App::chosen(&json!({"app": value}), "app");
        assert_eq!(chosen(json!("/Applications/Visual Studio Code.app")).unwrap().name, "Visual Studio Code");
        assert_eq!(chosen(json!(r"C:\Программы\Code.EXE")).unwrap().name, "Code");
        assert_eq!(chosen(json!("Node.js")).unwrap(), App { name: "Node.js".into(), path: String::new() });
        assert_eq!(chosen(json!({"name": "Zed", "path": r"C:\zed.exe"})).unwrap().path, r"C:\zed.exe");
        assert_eq!((chosen(json!("  ")), chosen(Value::Null)), (None, None));
    }

    #[cfg(windows)]
    #[test]
    fn each_terminal_starts_in_the_folder() {
        let temp = tempfile::tempdir().unwrap();
        let app = |file: &str| {
            let path = temp.path().join(file);
            std::fs::write(&path, "").unwrap();
            App { name: file.trim_end_matches(".exe").into(), path: path.to_string_lossy().into_owned() }
        };
        let folder = r"D:\Код; тест";
        let arguments = |file: &str| launch(&app(file), folder).unwrap().unwrap().arguments;
        assert_eq!(arguments("wt.exe"), ["new-tab", "-d", r"D:\Код\; тест"]);
        assert_eq!(arguments("pwsh.exe"), ["-NoLogo", "-NoExit"]);
        assert!(arguments("alacritty.exe").is_empty());
        assert!(launch(&App { name: "Git Bash".into(), path: r"C:\x\Git Bash.lnk".into() }, folder).unwrap().is_none());
    }
}
