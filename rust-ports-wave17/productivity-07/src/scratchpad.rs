//! Scratchpad: an empty file with a time in its name, opened in an editor.
use crate::{files, kit::{self, array, text, After, App, Fault, Page, Setup, View}};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const STORE: &str = "scratchpad";

const TYPES: [(&str, &str); 22] = [
    ("SQL Script", ".sql"), ("Markdown", ".md"), ("JSON", ".json"), ("XML", ".xml"), ("HTML", ".html"), ("CSS", ".css"),
    ("JavaScript", ".js"), ("Python", ".py"), ("Java", ".java"), ("C++", ".cpp"), ("Plain Text", ".txt"), ("YAML", ".yaml"),
    ("YML", ".yml"), ("INI", ".ini"), ("Environment Variables", ".env"), ("Shell Script", ".sh"), ("Batch", ".bat"),
    ("Perl", ".pl"), ("Ruby", ".rb"), ("TypeScript", ".ts"), ("JSX", ".jsx"), ("TSX", ".tsx"),
];

/// The identifier on macOS, and how the name of the program starts. Windows knows only names.
/// Notepad stands beside TextEdit as the editor that comes with the system.
const EDITORS: [(&str, &str); 22] = [
    ("com.microsoft.VSCode", "visual studio code"), ("com.sublimetext.3", "sublime text"), ("com.github.atom", "atom"),
    ("com.jetbrains.intellij", "intellij idea"), ("com.jetbrains.pycharm", "pycharm"), ("com.jetbrains.webstorm", "webstorm"),
    ("com.jetbrains.PhpStorm", "phpstorm"), ("com.jetbrains.CLion", "clion"), ("com.jetbrains.rider", "jetbrains rider"),
    ("com.jetbrains.AppCode", "appcode"), ("com.barebones.bbedit", "bbedit"), ("com.macromates.TextMate", "textmate"),
    ("io.brackets.appshell", "brackets"), ("org.gnu.Emacs", "emacs"), ("org.vim.MacVim", "macvim"), ("com.krill.CodeRunner", "coderunner"),
    ("com.barebones.textwrangler", "textwrangler"), ("com.apple.TextEdit", "textedit"), ("dev.zed.Zed", "zed"),
    ("com.todesktop.230313mzl4w4u92", "cursor"), ("com.coteditor.CotEditor", "coteditor"), ("", "notepad"),
];

/// The place of a program in the list of editors.
fn editor(app: &Value) -> Option<usize> {
    let (bundle, name) = (text(app, "bundleId"), text(app, "name").trim().to_lowercase());
    if text(app, "path").is_empty() {
        return None;
    }
    if !bundle.is_empty() {
        return EDITORS.iter().position(|(id, _)| *id == bundle);
    }
    // “PyCharm 2026.2” and “Visual Studio Code (User)”, but not “Cursor Settings”.
    let version = |rest: &str| rest.is_empty() || rest.starts_with(" (") || rest.starts_with(" 20") || rest.starts_with(" community") || rest.starts_with(" professional") || rest.starts_with(" ultimate") || rest.chars().all(|c| c == ' ' || c.is_ascii_digit());
    EDITORS.iter().position(|(_, start)| name.strip_prefix(start).is_some_and(version))
}

fn editors(apps: &Value) -> Value {
    let mut found: Vec<(usize, &Value)> = array(apps).iter().filter_map(|app| Some((editor(app)?, app))).collect();
    found.sort_by_key(|(place, _)| *place);
    found.dedup_by_key(|(_, app)| text(app, "path"));
    found.iter().map(|(_, app)| json!([app["path"], app["name"]])).collect()
}

/// A prefix may hold anything that a file name may hold.
fn prefix(raw: &str) -> Result<&str, &'static str> {
    if raw.trim().is_empty() {
        return Err("Enter a file name prefix");
    }
    if raw.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)) {
        return Err("A file name cannot contain < > : \" / \\ | ? *");
    }
    if raw.chars().count() > 100 { Err("Use at most 100 characters") } else { Ok(raw.trim_start()) }
}

fn create(folder: &Path, stem: &str, ending: &str) -> Result<PathBuf, String> {
    for path in files::names(folder, stem, ending) {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(format!("No file can be created in {}", folder.display())),
        }
    }
    Err(format!("{} has too many files with this name", folder.display()))
}

struct Scratchpad;

impl App for Scratchpad {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let apps = editors(&ctx.host("host.apps.list", json!({})).await?);
        if array(&apps).is_empty() {
            return Err(Fault::titled("No Editor Found", "Install a text editor that this extension knows, such as Visual Studio Code, Sublime Text or Zed, then refresh."));
        }
        let last = sdk::read_store(ctx, STORE).await?;
        let known = array(&apps).iter().find(|app| app[0] == last["editor"]).or(array(&apps).first()).cloned().unwrap_or_default();
        let folder = Some(PathBuf::from(text(&last, "folder"))).filter(|folder| folder.is_dir()).or_else(files::desktop);
        screen["editor"] = known[0].clone();
        screen["folder"] = json!(folder.map(|folder| folder.to_string_lossy().into_owned()));
        screen["apps"] = apps;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let types: Vec<Value> = TYPES.iter().map(|(name, ending)| json!([ending, format!("{name} ({ending})")])).collect();
        let folder: Vec<&str> = screen["folder"].as_str().into_iter().collect();
        let fields = vec![
            kit::field("Dropdown", "fileType", "File Type", screen, json!(TYPES[0].1), json!({"options": types})),
            kit::field("FilePicker", "folders", "Folder", screen, json!(folder), json!({"allowMultipleSelection": false, "canChooseDirectories": true, "canChooseFiles": false})),
            kit::field("TextField", "fileNamePrefix", "File Name Prefix", screen, json!("scratch_"), json!({"placeholder": "Enter file name prefix"})),
            kit::field("Dropdown", "applicationBundleId", "Application", screen, screen["editor"].clone(), json!({"options": screen["apps"]})),
        ];
        let submit = view.submit("Create Scratchpad File", "create", Value::Null);
        Page::new("Create Scratchpad", kit::form(fields, vec![submit]))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let mut errors = vec![];
        let ending = TYPES.iter().map(|(_, ending)| *ending).find(|ending| values["fileType"] == *ending).unwrap_or_else(|| {
            errors.push(("fileType", "Choose a file type".to_owned()));
            ""
        });
        let folder = kit::chosen(&values["folders"]).first().map(PathBuf::from).filter(|folder| folder.is_absolute() && folder.is_dir()).unwrap_or_else(|| {
            errors.push(("folders", "Choose a folder that exists".to_owned()));
            PathBuf::new()
        });
        let start = prefix(text(values, "fileNamePrefix")).unwrap_or_else(|error| {
            errors.push(("fileNamePrefix", error.to_owned()));
            ""
        });
        let app = array(&screen["apps"]).iter().find(|app| app[0] == values["applicationBundleId"]).cloned().unwrap_or_else(|| {
            errors.push(("applicationBundleId", "Choose an application".to_owned()));
            Value::Null
        });
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let stem = format!("{start}{}", chrono::Local::now().format("%y%m%d%H%M%S"));
        let target = folder.clone();
        let path = kit::blocking(move || create(&target, &stem, ending)).await??;
        let (shown, editor) = (path.to_string_lossy().into_owned(), app[0].clone());
        let choice = json!({"folder": folder.to_string_lossy(), "editor": editor});
        kit::change(ctx, STORE, move |store| {
            *store = choice;
            Ok(())
        })
        .await?;
        let opened = kit::effect(ctx, "host.shell.openWithApp", json!({"path": shown, "appPath": app[0]}), "").await;
        opened.map_err(|_| Fault::titled("File Created, Not Opened", format!("{shown} exists, but {} did not open it.", app[1].as_str().unwrap_or("the application"))))?;
        kit::said("File Created", shown)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    Setup::new(command, op, payload, state);
    kit::serve(&Scratchpad, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editors_are_recognised() {
        let app = |name: &str, bundle: Value| json!({"name": name, "path": format!("/{name}"), "bundleId": bundle});
        let apps = json!([app("Notepad", Value::Null), app("Cursor Settings", Value::Null), app("PyCharm 2026.2", json!("")), app("Visual Studio Code (User)", Value::Null), app("Other", json!("com.apple.TextEdit")), app("Zed", json!("some.other.zed")), app("Notepad++", Value::Null), {"name": "Zed", "path": ""}]);
        let names: Vec<String> = array(&editors(&apps)).iter().map(|app| app[1].as_str().unwrap().to_owned()).collect();
        assert_eq!(names, ["Visual Studio Code (User)", "PyCharm 2026.2", "Other", "Notepad"]);
        assert_eq!(editors(&Value::Null), json!([]));
    }

    #[test]
    fn prefixes_stay_file_names() {
        assert_eq!(prefix("черновик_"), Ok("черновик_"));
        for bad in ["", "  ", "../x", "a\\b", "a\nb", &"x".repeat(101)] {
            assert!(prefix(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_is_never_reused() {
        let folder = tempfile::tempdir().unwrap();
        assert!(create(folder.path(), "s", ".md").unwrap().ends_with("s.md"));
        assert!(create(folder.path(), "s", ".md").unwrap().ends_with("s 2.md"));
        assert!(create(&folder.path().join("none"), "s", ".md").is_err());
    }
}
