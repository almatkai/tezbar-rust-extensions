//! Typora Note Creator: a folder and a Markdown file for a new note, from a template if wanted.
//! A note that is there already is never touched, and nothing leaves the chosen folder.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TEMPLATES: &str = ".note-templates";
const DOCUMENTATION: &str = "https://github.com/mynameisny/typora-note-creator";
const LARGEST: u64 = 4 * 1024 * 1024;

/// The folder from the settings; `~` stands for the home folder.
fn base(raw: &str, home: Option<PathBuf>) -> Result<PathBuf, Fault> {
    let raw = raw.trim();
    let folder = match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => home.unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(raw),
    };
    if raw.is_empty() {
        return Err(Fault::setup("Notes Folder Needed", "Choose the folder for your notes in the extension settings."));
    }
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(Fault::setup("Notes Folder Not Found", format!("There is no folder at {raw}. Choose another one in the extension settings.")));
    }
    Ok(folder)
}

/// Runs file work away from the thread that answers the app.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, Fault> + Send + 'static) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file work stopped unexpectedly")?
}

fn failed(what: &str, error: &std::io::Error) -> Fault {
    let why = match error.kind() {
        ErrorKind::PermissionDenied => "Tezbar may not write there. Check the permissions of the folder.".to_owned(),
        ErrorKind::StorageFull => "The disk is full.".into(),
        _ => kit::line(&error.to_string()),
    };
    Fault::titled(what, why)
}

/// The names of the templates. The folder for them is made if it is missing.
fn templates(folder: &Path) -> Result<Vec<String>, Fault> {
    std::fs::create_dir_all(folder).map_err(|error| failed("No Template Folder", &error))?;
    let entries = std::fs::read_dir(folder).map_err(|error| failed("Templates Cannot Be Read", &error))?;
    let names = entries.flatten().filter(|entry| entry.path().is_file()).filter_map(|entry| entry.file_name().into_string().ok());
    let mut names: Vec<String> = names.filter(|name| name.ends_with(".md")).take(500).collect();
    names.sort_by_key(|name| name.to_lowercase());
    Ok(names)
}

/// Why a title cannot be the name of a folder and of a file.
fn problem(title: &str, windows: bool) -> Option<&'static str> {
    let banned: &[char] = if windows { &['/', '\\', ':', '*', '?', '"', '<', '>', '|'] } else { &['/', ':'] };
    let stem = title.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|port| stem.strip_prefix(port).is_some_and(|n| n.len() == 1 && n != "0" && n.bytes().all(|b| b.is_ascii_digit())));
    if title.is_empty() {
        return Some("Enter a title");
    }
    if title.contains(banned) || title.contains(char::is_control) {
        return Some(if windows { "A title cannot contain / \\ : * ? \" < > |" } else { "A title cannot contain / or :" });
    }
    if title.chars().all(|c| c == '.') || title.eq_ignore_ascii_case(TEMPLATES) {
        return Some("This title cannot be the name of a folder");
    }
    if windows && (title.ends_with('.') || numbered || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")) {
        return Some("Windows does not allow this name");
    }
    (title.len() > 200).then_some("This title is too long")
}

/// Writes the new note and returns its place.
fn create(base: &Path, title: &str, index: bool, template: &str) -> Result<PathBuf, Fault> {
    let content = if template.is_empty() {
        format!("# {title}\n\n").into_bytes()
    } else {
        // Only a name from the list, so it cannot lead out of the folder.
        let known = templates(&base.join(TEMPLATES))?.iter().any(|name| name == template);
        let file = known.then(|| std::fs::File::open(base.join(TEMPLATES).join(template)));
        let mut content = vec![];
        match file {
            Some(Ok(file)) => file.take(LARGEST + 1).read_to_end(&mut content).map_err(|error| failed("Template Cannot Be Read", &error))?,
            Some(Err(error)) => return Err(failed("Template Cannot Be Read", &error)),
            None => return Err(Fault::titled("Template Not Found", "The template is not in the template folder any more. Refresh and choose another one.")),
        };
        if content.len() as u64 > LARGEST {
            return Err(Fault::titled("Template Too Large", "A template may have 4 MB at most."));
        }
        content
    };
    let folder = base.join(title);
    if let Err(error) = std::fs::create_dir(&folder) {
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(failed("The Folder Was Not Made", &error));
        }
    }
    // A link with this name could lead somewhere else.
    let real = |path: &Path| std::fs::canonicalize(path).map_err(|error| failed("The Note Was Not Made", &error));
    if real(&folder)?.parent() != Some(real(base)?.as_path()) {
        return Err(Fault::titled("The Note Was Not Made", "Something with this name leads out of your notes folder. Choose another title."));
    }
    let path = folder.join(if index { "index.md".to_owned() } else { format!("{title}.md") });
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => Fault::titled("This Note Exists Already", "It was not changed. Choose another title."),
        _ => failed("The Note Was Not Made", &error),
    })?;
    if let Err(error) = file.write_all(&content).and_then(|()| file.sync_all()) {
        drop(file);
        // Half a note is of no use; this file was made just now.
        let _ = std::fs::remove_file(&path);
        return Err(failed("The Note Was Not Made", &error));
    }
    Ok(path)
}

/// The name and the path in the setting, which is an object, a path or a name.
fn application(setting: &Value) -> (String, String) {
    let (name, path) = (text(setting, "name").trim(), text(setting, "path").trim());
    let written = setting.as_str().unwrap_or_default().trim();
    if Path::new(written).is_absolute() {
        let name = Path::new(written).file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
        return (name, written.to_owned());
    }
    let name = [name, written].into_iter().find(|name| !name.is_empty()).unwrap_or(if path.is_empty() { "Typora" } else { "the app" });
    (name.to_owned(), path.to_owned())
}

/// The path of an installed application with this name.
fn installed(apps: &Value, wanted: &str) -> Option<String> {
    let plain = |name: &str| {
        let name = name.trim().to_lowercase();
        let name = name.strip_suffix(".app").unwrap_or(&name);
        // Windows adds this when a program is installed for one person.
        name.strip_suffix(" (user)").unwrap_or(name).to_owned()
    };
    let list = apps.as_array().or_else(|| apps["apps"].as_array())?;
    let fitting = list.iter().filter(|app| plain(text(app, "name")) == plain(wanted));
    fitting.map(|app| text(app, "path")).find(|path| !path.is_empty()).map(str::to_owned)
}

async fn open(ctx: &ExtensionContext, setting: &Value, note: &Path) -> Result<(), String> {
    let (name, mut path) = application(setting);
    if path.is_empty() {
        let apps = ctx.host("host.apps.list", json!({})).await.unwrap_or_default();
        path = installed(&apps, &name).ok_or_else(|| format!("{name} was not found. Choose an app for notes in the extension settings."))?;
    }
    let reply = ctx.host("host.shell.openWithApp", json!({"path": note, "appPath": path})).await;
    reply.and_then(|reply| ui::checked(reply, "")).map(drop).map_err(|_| format!("{name} did not open it."))
}

struct Notes;

impl App for Notes {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let setting = kit::pref(payload, "notesDir");
        let (folder, names) = blocking(move || {
            let folder = base(&setting, dirs::home_dir())?.join(TEMPLATES);
            let names = templates(&folder)?;
            Ok((folder, names))
        })
        .await?;
        screen["folder"] = json!(folder.to_string_lossy());
        let last = kit::remembered(ctx, "template").await.filter(|last| names.contains(last)).unwrap_or_default();
        screen["last"] = json!(last);
        screen["index"] = json!(kit::remembered(ctx, "useIndex").await.is_some_and(|kept| kept == "true"));
        screen["templates"] = json!(names);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let folder = text(screen, "folder");
        let mut choices = vec![json!(["", "(None)"])];
        choices.extend(kit::array(&screen["templates"]).iter().filter_map(Value::as_str).map(|name| json!([name, kit::line(name.strip_suffix(".md").unwrap_or(name))])));
        let children = vec![
            kit::input("title", "Title", screen, "", "Study plan 2027"),
            kit::field("Checkbox", "useIndex", "", screen, screen["index"].clone(), json!({"label": "Name the file index.md"})),
            kit::field("Dropdown", "template", "Template", screen, screen["last"].clone(), json!({"options": choices})),
            kit::describe("", &format!("Templates are the Markdown files in {folder}. That folder has a fixed name inside your notes folder.")),
        ];
        let actions = vec![
            view.submit("Create Note", "create", Value::Null),
            view.action("Show Template Folder", "reveal", folder),
            kit::copy(view, "Copy Template Folder Path", folder, "Copied the path"),
            kit::refresh(view),
            view.action("Open Documentation", "open", DOCUMENTATION),
        ];
        Page::new("Create Note", kit::form(children, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "reveal" => {
                let reply = ctx.host("host.shell.reveal", json!({"path": data})).await?;
                ui::checked(reply, "Tezbar could not show the folder")?;
                Ok(After::Stay)
            }
            "create" => {
                kit::typed(screen, payload);
                let title = kit::entry(payload, "title").to_owned();
                let errors = problem(&title, cfg!(windows)).map(|error| ("title".to_owned(), error.to_owned()));
                kit::check(screen, errors.into_iter().collect())?;
                let (index, template) = (kit::ticked(payload, "useIndex"), kit::entry(payload, "template").to_owned());
                let (setting, name, chosen) = (kit::pref(payload, "notesDir"), title.clone(), template.clone());
                let note = blocking(move || create(&base(&setting, dirs::home_dir())?, &name, index, &chosen)).await?;
                // The note is there. What fails from here on only gets a mention.
                let kept = kit::remember(ctx, "useIndex", json!(index.to_string())).await.and(kit::remember(ctx, "template", json!(template)).await);
                if let Err(why) = open(ctx, &payload["preferences"]["appPath"], &note).await {
                    return Ok(After::DonePartly("Created the note, but did not open it".into(), why));
                }
                if kept.is_err() {
                    return Ok(After::DonePartly("Created the note".into(), "Your choices for the next time could not be kept.".into()));
                }
                Ok(After::Done("Created the note".into(), kit::line(&title)))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Notes, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_stay_names() {
        for good in ["Study plan", "План 📚", "v1.2", ".hidden", "CONTENT", "COM10"] {
            assert_eq!((problem(good, true), problem(good, false)), (None, None), "{good}");
        }
        for bad in ["", "..", ".", "a/b", "../x", "a:b", "a\nb", ".Note-Templates", &"ж".repeat(101)] {
            assert!(problem(bad, true).is_some() && problem(bad, false).is_some(), "{bad}");
        }
        for bad in ["a\\b", "What?", "con", "NUL.txt", "lpt1", "end."] {
            assert!(problem(bad, true).is_some() && problem(bad, false).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_note_is_made_once_and_never_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let path = create(temp.path(), "План", false, "").unwrap();
        assert!(path.ends_with("План/План.md"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# План\n\n");
        std::fs::write(&path, "mine").unwrap();
        assert_eq!(create(temp.path(), "План", false, "").unwrap_err().title, "This Note Exists Already");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
        assert!(create(temp.path(), "План", true, "").unwrap().ends_with("План/index.md"));
    }

    #[test]
    fn templates_come_from_their_folder_only() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(TEMPLATES);
        assert!(templates(&folder).unwrap().is_empty());
        for name in ["b.md", "A.md", "x.txt"] {
            std::fs::write(folder.join(name), format!("from {name}")).unwrap();
        }
        std::fs::write(temp.path().join("secret.md"), "no").unwrap();
        assert_eq!(templates(&folder).unwrap(), ["A.md", "b.md"]);
        assert_eq!(std::fs::read_to_string(create(temp.path(), "n", false, "b.md").unwrap()).unwrap(), "from b.md");
        for bad in ["../secret.md", "x.txt", "gone.md"] {
            assert_eq!(create(temp.path(), "m", false, bad).unwrap_err().title, "Template Not Found");
        }
        assert!(!temp.path().join("m").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_cannot_lead_out_of_the_folder() {
        let (temp, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::os::unix::fs::symlink(other.path(), temp.path().join("n")).unwrap();
        assert!(create(temp.path(), "n", false, "").is_err());
        assert_eq!(std::fs::read_dir(other.path()).unwrap().count(), 0);
    }

    #[test]
    fn the_home_folder_can_be_written_short() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        let home = || Some(temp.path().to_path_buf());
        assert_eq!(base("~/notes", home()).unwrap(), temp.path().join("notes"));
        assert!(base("~", home()).is_ok());
        for bad in ["", "notes", "~notes", "~/gone"] {
            assert!(base(bad, home()).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn the_app_is_a_name_a_path_or_both() {
        let absolute = if cfg!(windows) { "C:\\Apps\\Mark.exe" } else { "/Applications/Mark.app" };
        assert_eq!(application(&json!("Typora")), ("Typora".into(), String::new()));
        assert_eq!(application(&Value::Null).0, "Typora");
        assert_eq!(application(&json!(absolute)), ("Mark".into(), absolute.into()));
        assert_eq!(application(&json!({"name": "Mark", "path": absolute})), ("Mark".into(), absolute.into()));
        let apps = json!([{"name": "Typora Helper", "path": "/x"}, {"name": "typora (User)", "path": "/srv/typora"}]);
        assert_eq!(installed(&apps, "Typora").as_deref(), Some("/srv/typora"));
        assert_eq!(installed(&apps, "Bear"), None);
    }
}
