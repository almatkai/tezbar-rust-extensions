//! Aliases for zsh. They live in a file of their own, `~/.raycast_shell_aliases`, which one line in
//! `~/.zshrc` loads. The name stays the one the original uses, so existing aliases keep working.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{fs, io::{ErrorKind, Write}, path::{Path, PathBuf}, sync::Mutex};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const ALIASES: &str = ".raycast_shell_aliases";
const CONFIG: &str = ".zshrc";
const LOADER: &str = "source ~/.raycast_shell_aliases";

/// Test builds use only the home folder the test names.
#[cfg(not(feature = "fixture-network"))]
fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

#[cfg(feature = "fixture-network")]
fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).filter(|folder| folder.is_absolute())
}

/// Whether the user's shell is zsh. Windows sets no SHELL; there a `.zshrc` shows that zsh is used.
fn supported(shell: Option<&str>, windows: bool, has_config: bool) -> bool {
    match shell.map(str::trim).filter(|s| !s.is_empty()) {
        Some(shell) => {
            let name = shell.rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
            name.strip_suffix(".exe").unwrap_or(&name) == "zsh"
        }
        None => !windows || has_config,
    }
}

/// The value of an alias as zsh sees it. In double quotes a backslash hides only these signs.
fn decode(quoted: &str) -> String {
    let mut out = String::new();
    let mut chars = quoted.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(next) if c == '\\' && matches!(next, '\\' | '"' | '$' | '`') => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    out
}

fn encode(command: &str) -> String {
    let mut out = String::new();
    for c in command.chars() {
        if matches!(c, '\\' | '"' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Name and quoted part of a line such as `alias ll="ls -l"`.
fn parse(line: &[u8]) -> Option<(&str, &str)> {
    let line = std::str::from_utf8(line).ok()?;
    let rest = line.strip_suffix('\n').unwrap_or(line);
    let rest = rest.strip_suffix('\r').unwrap_or(rest).strip_prefix("alias")?;
    let (name, quoted) = rest.strip_prefix(char::is_whitespace)?.trim_start().split_once("=\"")?;
    let valid = !name.is_empty() && !name.contains(char::is_whitespace);
    valid.then_some((name, quoted.strip_suffix('"')?))
}

/// Every line with its line end. Bytes that are not text stay as they are.
fn lines(file: &[u8]) -> impl Iterator<Item = &[u8]> {
    file.split_inclusive(|byte| *byte == b'\n')
}

fn entries(file: &[u8]) -> Vec<(String, String)> {
    lines(file).filter_map(parse).map(|(name, quoted)| (name.to_owned(), decode(quoted))).collect()
}

fn known(file: &[u8], name: &str) -> bool {
    lines(file).filter_map(parse).any(|(known, _)| known == name)
}

const TAKEN: &str = "An alias with this name already exists";

fn added(file: &[u8], name: &str, command: &str) -> Result<Vec<u8>, String> {
    if known(file, name) {
        return Err(TAKEN.into());
    }
    let mut out = file.to_vec();
    if out.last().is_some_and(|byte| *byte != b'\n') {
        out.push(b'\n');
    }
    out.extend(format!("alias {name}=\"{}\"\n", encode(command)).bytes());
    Ok(out)
}

/// Replaces the lines of the alias `old`, or takes them out when there is nothing `new`.
fn changed(file: &[u8], old: &str, new: Option<(&str, &str)>) -> Result<Vec<u8>, String> {
    if !known(file, old) {
        return Err("This alias is no longer in the file. Refresh the list.".into());
    }
    if new.is_some_and(|(name, _)| name != old && known(file, name)) {
        return Err(TAKEN.into());
    }
    let mut out = vec![];
    for line in lines(file) {
        match (parse(line), new) {
            (Some((name, quoted)), Some((renamed, command))) if name == old => {
                // An unchanged command keeps its exact spelling in the file.
                let body = if decode(quoted) == command { quoted.to_owned() } else { encode(command) };
                let end = &line[line.iter().rposition(|byte| *byte == b'"').map_or(line.len(), |quote| quote + 1)..];
                out.extend(format!("alias {renamed}=\"{body}\"").bytes());
                out.extend(end);
            }
            (Some((name, _)), None) if name == old => {}
            _ => out.extend(line),
        }
    }
    Ok(out)
}

/// Whether zsh already loads the aliases.
fn loaded(config: &[u8]) -> bool {
    lines(config).any(|line| {
        let line = String::from_utf8_lossy(line);
        let line = line.trim();
        !line.starts_with('#') && line.contains(LOADER)
    })
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(_) => Err(format!("The file {} could not be read", shown(path))),
    }
}

fn shown(path: &Path) -> String {
    format!("~/{}", path.file_name().unwrap_or_default().to_string_lossy())
}

/// Replaces the file in one step: anyone reading it sees the old or the new text, never a half.
/// A link stays a link and the access rights stay the same.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let work = || -> std::io::Result<()> {
        let real = match fs::canonicalize(path) {
            Ok(real) => real,
            Err(error) if error.kind() == ErrorKind::NotFound && fs::symlink_metadata(path).is_err() => path.to_owned(),
            Err(error) => return Err(error),
        };
        let folder = real.parent().ok_or(ErrorKind::NotFound)?;
        let mut temp = tempfile::Builder::new().prefix(".tezbar-").tempfile_in(folder)?;
        temp.write_all(bytes)?;
        match fs::metadata(&real) {
            Ok(old) => temp.as_file().set_permissions(old.permissions())?,
            Err(_) => open_to_read(temp.as_file())?,
        }
        temp.as_file().sync_all()?;
        temp.persist(&real)?;
        Ok(())
    };
    work().map_err(|_| format!("The file {} could not be written. Nothing was changed.", shown(path)))
}

/// A temporary file starts closed to everyone else; a shell profile normally is not.
#[cfg(unix)]
fn open_to_read(file: &fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o644))
}

#[cfg(not(unix))]
fn open_to_read(_file: &fs::File) -> std::io::Result<()> {
    Ok(())
}

/// Reads a file, changes the text and writes it back, one at a time.
async fn edit(name: &'static str, change: impl FnOnce(&[u8]) -> Result<Vec<u8>, String> + Send + 'static) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(());
    let folder = home().ok_or("Your home folder could not be found")?;
    let work = move || {
        let _one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = folder.join(name);
        let old = read(&path)?;
        let new = change(&old)?;
        if new == old { Ok(()) } else { replace(&path, &new) }
    };
    tokio::task::spawn_blocking(work).await.map_err(|_| "Changing the file was interrupted")?
}

struct Look {
    supported: bool,
    loaded: bool,
    aliases: Vec<(String, String)>,
}

async fn look() -> Result<Look, String> {
    let folder = home().ok_or("Your home folder could not be found")?;
    let work = move || {
        let path = folder.join(CONFIG);
        let config = read(&path)?;
        let shell = std::env::var("SHELL").ok();
        Ok(Look {
            supported: supported(shell.as_deref(), cfg!(windows), path.exists()),
            loaded: loaded(&config),
            aliases: entries(&read(&folder.join(ALIASES))?),
        })
    };
    tokio::task::spawn_blocking(work).await.map_err(|_| "Reading the files was interrupted")?
}

/// Lower-case words of letters and digits, joined by single dashes or underscores.
fn valid_name(name: &str) -> bool {
    name.split(['-', '_']).all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

fn checked(screen: &mut Value, payload: &Value) -> Result<(String, String), Fault> {
    let values = &payload["formValues"];
    let (name, command) = (text(values, "name").trim().to_owned(), text(values, "command").trim().to_owned());
    let mut errors = vec![];
    if name.is_empty() {
        errors.push(("name".into(), "Enter a name for the alias".into()));
    } else if !valid_name(&name) || name.len() > 100 {
        errors.push(("name".into(), "Use lower-case letters, digits and single dashes, such as my-alias".into()));
    }
    if command.is_empty() {
        errors.push(("command".into(), "Enter the command".into()));
    } else if command.chars().any(char::is_control) || command.len() > 8000 {
        errors.push(("command".into(), "The command must be a single line".into()));
    }
    if errors.is_empty() { Ok((name, command)) } else { Err(kit::invalid(screen, payload, &errors)) }
}

struct Aliases {
    create: bool,
}

fn form(screen: &Value, view: &mut View, title: &str) -> Page {
    let save = view.submit(if text(screen, "old").is_empty() { "Create Alias" } else { "Save Alias" }, "save", Value::Null);
    let fields = vec![
        kit::field("TextField", "name", "Alias", screen, json!(text(screen, "old")), json!({"placeholder": "my-alias", "required": true})),
        kit::field("TextField", "command", "Command", screen, json!(text(screen, "command")), json!({"placeholder": "ls -al", "required": true})),
        kit::describe("", "New terminal windows know the alias. In an open one, run “source ~/.zshrc”."),
    ];
    Page::new(title, kit::form(fields, vec![save]))
}

impl App for Aliases {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.create { "form" } else { "list" }})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let look = look().await?;
        if !look.supported {
            let message = if cfg!(windows) {
                "Aliases are kept in the settings of the zsh shell. There is no .zshrc file in your user folder, so zsh does not seem to be used on this computer."
            } else {
                "Your login shell is not zsh. Only aliases for zsh are supported."
            };
            return Err(Fault::titled("Shell Not Supported", message));
        }
        kit::set(screen, "loaded", json!(look.loaded));
        if text(screen, "kind") == "list" {
            kit::set(screen, "rows", json!(look.aliases));
        } else {
            kit::set(screen, "values", Value::Null);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["loaded"] != true {
            let actions = vec![view.action("Add the Line to .zshrc", "setup", Value::Null), kit::refresh(view)];
            let markdown = format!("# One Step to Set Up\n\nYour aliases are kept in the file `~/{ALIASES}`. For zsh to know them, this line has to be added at the end of `~/{CONFIG}`:\n\n```\n{LOADER}\n```\n\nNothing else in that file is changed.");
            return Page::new("Set Up Shell Alias", kit::detail(&markdown, vec![], actions));
        }
        if text(screen, "kind") == "form" {
            return form(screen, view, if text(screen, "old").is_empty() { "Create Alias" } else { "Edit Alias" });
        }
        let all = kit::array(&screen["rows"]);
        let limit = kit::limit(screen);
        let new = json!({"kind": "form"});
        let mut rows: Vec<Value> = all
            .iter()
            .take(limit)
            .enumerate()
            .map(|(index, entry)| {
                let (name, command) = (entry[0].as_str().unwrap_or_default(), entry[1].as_str().unwrap_or_default());
                let actions = vec![
                    view.action("Paste Alias", "paste", format!("{name} ")),
                    kit::copy(view, "Copy Command", command, "Copied Command"),
                    view.action("Edit Alias", "push", json!({"kind": "form", "old": name, "command": command})),
                    kit::danger(view, "Delete Alias", "delete", json!({"name": name, "command": command})),
                    view.action("Create Alias", "push", new.clone()),
                    kit::refresh(view),
                ];
                Row { id: &index.to_string(), title: command, icon: kit::glyph("❯", "blue"), accessories: vec![kit::tag(name, "blue")], keywords: vec![name.to_owned()], actions, ..Row::default() }.build()
            })
            .collect();
        if rows.is_empty() {
            let actions = vec![view.action("Create Alias", "push", new), kit::refresh(view)];
            rows.push(ui::empty("List.EmptyView", "No Aliases Found", "Create one to run a long command by a short name.", &actions));
        }
        let mut props = json!({"searchBarPlaceholder": "Search aliases"});
        if all.len() > limit {
            props["pagination"] = json!({"hasMore": true, "pageSize": kit::ROWS});
        }
        Page::new("Shell Aliases", kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "setup" => {
                edit(CONFIG, |config| {
                    let mut new = config.to_vec();
                    if !loaded(config) {
                        new.extend(format!("\n{LOADER}\n").bytes());
                    }
                    Ok(new)
                })
                .await?;
                Ok(After::Changed("Line Added to .zshrc".into(), String::new()))
            }
            "save" => {
                let (name, command) = checked(screen, payload)?;
                kit::typed(screen, payload);
                let (old, said) = (text(screen, "old").to_owned(), name.clone());
                let created = old.is_empty();
                let saved = edit(ALIASES, move |file| if created { added(file, &name, &command) } else { changed(file, &old, Some((&name, &command))) }).await;
                if saved.as_ref().is_err_and(|error| error == TAKEN) {
                    return Err(kit::invalid(screen, payload, &[("name".into(), TAKEN.into())]));
                }
                saved?;
                Ok(After::Done(if created { "Alias Created" } else { "Alias Saved" }.into(), said))
            }
            "delete" => {
                let name = text(&data, "name").to_owned();
                let question = format!("The alias “{name}” for “{}” is removed from ~/{ALIASES}.", ui::clean_line(text(&data, "command"), 300));
                if !kit::confirm(ctx, "Delete This Alias?", &question, "Delete").await? {
                    return Ok(After::Redraw);
                }
                let gone = name.clone();
                edit(ALIASES, move |file| changed(file, &gone, None)).await?;
                Ok(After::Changed("Alias Deleted".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Aliases { create: command == "create-alias" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &[u8] = b"# mine\r\nalias ll=\"ls -l\"\nalias  gs=\"git status\"\r\n\xff\xfe raw\nexport A=1\nalias say=\"echo \"hi\"\"\nalias bad='x'\nalias env=\"echo $HOME\"";

    #[test]
    fn aliases_are_found() {
        let found = entries(FILE);
        let expected = [("ll", "ls -l"), ("gs", "git status"), ("say", "echo \"hi\""), ("env", "echo $HOME")];
        assert_eq!(found, expected.map(|(name, command)| (name.to_owned(), command.to_owned())));
        for bad in ["", "alias", "alias =\"x\"", "aliasx=\"y\"", " alias a=\"b\"", "alias a b=\"c\"", "alias a=\"b", "unalias a"] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad}");
        }
        assert_eq!(parse("alias a=\"\"".as_bytes()), Some(("a", "")));
    }

    #[test]
    fn any_command_survives_the_quotes() {
        for command in ["echo \"hi\" $HOME", "a\\", "\\\"", "`date` \\n", "печать «😀»", "awk '{print $1}'", "\\\\\\"] {
            assert_eq!(decode(&encode(command)), command);
            let file = added(b"", "x", command).unwrap();
            assert_eq!(entries(&file), [("x".to_owned(), command.to_owned())]);
        }
    }

    #[test]
    fn a_change_touches_only_its_line() {
        let new = changed(FILE, "gs", Some(("gst", "git status -s"))).unwrap();
        let expected = String::from_utf8_lossy(FILE).replace("alias  gs=\"git status\"", "alias gst=\"git status -s\"");
        assert_eq!(String::from_utf8_lossy(&new), expected);
        assert!(new.windows(2).any(|w| w == b"\xff\xfe"));
        let gone = changed(FILE, "ll", None).unwrap();
        assert_eq!(gone.len(), FILE.len() - b"alias ll=\"ls -l\"\n".len());
        // Only the name changes, so the command keeps its spelling.
        let renamed = changed(FILE, "env", Some(("home", "echo $HOME"))).unwrap();
        assert!(renamed.ends_with(b"alias home=\"echo $HOME\""));
        assert_eq!(changed(FILE, "ll", Some(("gs", "x"))), Err(TAKEN.into()));
        assert!(changed(FILE, "none", None).is_err() && added(FILE, "ll", "x").is_err());
        let more = added(FILE, "new", "x").unwrap();
        assert!(more.starts_with(FILE) && more.ends_with(b"\"\nalias new=\"x\"\n"));
    }

    #[test]
    fn names_shells_and_the_loader() {
        for good in ["a", "my-alias", "g_s1", "9"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", "A", "a b", "-a", "a--b", "a-", "ёж", "a;b", "😀"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(supported(Some("/bin/zsh"), false, false) && supported(None, false, false) && supported(None, true, true));
        assert!(!supported(Some("/bin/bash"), false, true) && !supported(None, true, false) && !supported(Some("/bin/zsh5"), false, true));
        assert!(loaded(b"x\n  source ~/.raycast_shell_aliases\r\n") && !loaded(b"# source ~/.raycast_shell_aliases\n") && !loaded(b""));
    }

    #[test]
    fn a_file_is_replaced_whole() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("profile");
        replace(&path, b"one").unwrap();
        replace(&path, b"two").unwrap();
        assert_eq!((read(&path).unwrap(), fs::read_dir(folder.path()).unwrap().count()), (b"two".to_vec(), 1));
        assert_eq!(read(&folder.path().join("none")).unwrap(), b"");
        assert!(replace(&folder.path().join("no/such"), b"").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_and_access_rights_stay() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let folder = tempfile::tempdir().unwrap();
        let (real, link) = (folder.path().join("real"), folder.path().join("link"));
        fs::write(&real, "old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real, &link).unwrap();
        replace(&link, b"new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!((read(&real).unwrap(), fs::metadata(&real).unwrap().permissions().mode() & 0o777), (b"new".to_vec(), 0o600));
    }
}
