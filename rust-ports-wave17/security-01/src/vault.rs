//! Reading a password store: a folder tree of files that GnuPG encrypted. Both `pass` and
//! `password-store` use it. Nothing that was decrypted is ever written to a file.
use crate::{
    otp,
    shared::{self, change_top, top},
    tools::{self, Setup},
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// GnuPG may ask for the passphrase in a window of its own, and that takes a person time.
pub const LIMIT: Duration = Duration::from_secs(120);
const MOST: usize = 20_000;

pub struct Store {
    pub root: PathBuf,
    /// Folders from the settings that are searched for programs first.
    pub folders: Vec<PathBuf>,
    pub passphrase: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Password,
    Field,
    /// The value is an `otpauth://` link.
    Code,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub kind: Kind,
    pub name: String,
    pub value: String,
}

/// Names of all entries below `folder`, without ".gpg" and with "/" between folders.
fn collect(root: &Path) -> Result<Vec<String>, String> {
    let (mut names, mut waiting) = (vec![], vec![(root.to_path_buf(), String::new(), 0)]);
    while let Some((folder, before, depth)) = waiting.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(_) if depth == 0 => return Err("The password store could not be opened".into()),
            // One closed folder does not hide the others.
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(about) = std::fs::metadata(entry.path()) else { continue };
            if about.is_dir() {
                if !name.starts_with('.') && depth < 24 {
                    waiting.push((entry.path(), format!("{before}{name}/"), depth + 1));
                }
            } else if let Some(stem) = name.strip_suffix(".gpg").filter(|stem| !stem.is_empty()) {
                names.push(format!("{before}{stem}"));
            }
            if names.len() > MOST {
                return Err("The password store has more entries than Tezbar can show".into());
            }
        }
    }
    names.sort_by_key(|name| name.to_lowercase());
    Ok(names)
}

/// Checks the name of an entry: it must stay inside the store and must not look like an option.
pub fn name(raw: &str) -> Result<String, String> {
    let name = raw.trim().trim_end_matches('/');
    let bad = name.is_empty()
        || name.len() > 1000
        || name.starts_with(['/', '-'])
        || name.chars().any(|c| c.is_control() || c == '\\')
        || name.split('/').any(|part| part.is_empty() || part == "." || part == ".." || part.starts_with(".git"))
        || (cfg!(windows) && name.contains(':'));
    if bad { Err("Enter a path inside the password store, such as Work/mail".into()) } else { Ok(name.to_owned()) }
}

/// What an entry has: the password on the first line, then `Name: value` lines.
pub fn lines(text: &str) -> Vec<Line> {
    let mut out = vec![];
    for (index, line) in text.lines().map(|line| line.trim_end_matches('\r')).enumerate() {
        let line = if index == 0 { line } else { line.trim() };
        if line.is_empty() {
            continue;
        }
        let link = line.find("otpauth://").map(|at| &line[at..]);
        out.push(match (link, line.split_once(':')) {
            (Some(link), _) => Line { kind: Kind::Code, name: "One-Time Code".into(), value: link.trim().into() },
            _ if index == 0 => Line { kind: Kind::Password, name: "Password".into(), value: line.into() },
            (None, Some((name, value))) if !name.trim().is_empty() && !value.trim().is_empty() && !value.starts_with("//") => {
                Line { kind: Kind::Field, name: ui::clean_line(name, 80), value: value.trim().into() }
            }
            _ => Line { kind: Kind::Field, name: "Note".into(), value: line.into() },
        });
    }
    out
}

impl Line {
    /// What is copied or pasted: the value, or the code that is valid now.
    pub fn output(&self) -> Result<String, String> {
        if self.kind != Kind::Code {
            return Ok(self.value.clone());
        }
        let entry = otp::read(&self.value)?.ok_or("Only time-based one-time codes are supported")?;
        entry.otp.code(shared::now()).ok_or_else(|| "The secret of this one-time code is not valid".into())
    }
}

impl Store {
    pub fn program(&self, name: &str) -> Option<PathBuf> {
        let mut folders = self.folders.clone();
        folders.extend(tools::folders());
        if cfg!(all(windows, not(feature = "fixture-network"))) {
            for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
                if let Some(all) = std::env::var_os(variable).map(PathBuf::from) {
                    folders.extend([all.join("GnuPG").join("bin"), all.join("Git").join("usr").join("bin")]);
                }
            }
        }
        if cfg!(all(target_os = "macos", not(feature = "fixture-network"))) {
            folders.push("/usr/local/MacGPG2/bin".into());
        }
        tools::find(name, &folders)
    }

    pub fn setup(&self, input: String) -> Setup {
        let env = vec![("PASSWORD_STORE_DIR".into(), self.root.clone().into_os_string())];
        Setup { env, input: input.into_bytes(), folders: self.folders.clone() }
    }

    pub async fn names(&self) -> Result<Vec<String>, String> {
        let root = self.root.clone();
        shared::blocking(move || collect(&root)).await
    }

    pub async fn read(&self, entry: &str) -> Result<Vec<Line>, String> {
        let gpg = self.program("gpg").ok_or("GnuPG is missing. Install it, and if it is in an unusual folder enter that in the extension settings.")?;
        let file = self.root.join(format!("{}.gpg", name(entry)?));
        let file = file.to_str().ok_or("The path of this entry cannot be used")?;
        let mut args = vec!["--quiet", "--batch", "--yes"];
        let mut input = String::new();
        if !self.passphrase.is_empty() {
            // Through the input, because the arguments of a program are visible to others.
            args.extend(["--pinentry-mode", "loopback", "--passphrase-fd", "0"]);
            input = format!("{}\n", self.passphrase);
        }
        args.extend(["--decrypt", "--", file]);
        let output = tools::run(&gpg, &args, self.setup(input), LIMIT).await?;
        if !output.ok {
            return Err(format!("GnuPG could not decrypt this entry: {}", output.reason("no reason was given")));
        }
        Ok(lines(&output.stdout))
    }
}

// ---- Opened entries ----
//
// What was decrypted stays in the memory of this process while its screen is open.

type Opened = BTreeMap<String, (String, Vec<Line>)>;

fn opened() -> MutexGuard<'static, Opened> {
    static ALL: Mutex<Opened> = Mutex::new(BTreeMap::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn close(payload: &Value) {
    opened().remove(ui::text(payload, "sessionId"));
}

/// The lines of the entry on screen; decrypts it the first time.
async fn entry(store: &Store, payload: &Value, name: &str, fresh: bool) -> Result<Vec<Line>, String> {
    let session = ui::text(payload, "sessionId").to_owned();
    if let Some((_, lines)) = opened().get(&session).filter(|(known, _)| known == name && !fresh) {
        return Ok(lines.clone());
    }
    let lines = store.read(name).await?;
    opened().insert(session, (name.to_owned(), lines.clone()));
    Ok(lines)
}

/// The screen of one entry, which is `{"entry": name, "shown": [line numbers]}`. Values stay
/// hidden until the user asks for one. `code_first` puts one-time codes on top.
pub async fn screen(store: &Store, payload: &Value, state: &mut Value, fresh: bool, look: (bool, bool)) -> Value {
    let (paste_first, code_first) = look;
    let screen = top(state);
    let name = shared::show(&screen["entry"]);
    let lines = match entry(store, payload, ui::text(&screen, "entry"), fresh).await {
        Ok(lines) => lines,
        Err(reason) => return shared::failed(state, "This entry could not be opened", &reason),
    };
    let mut view = ui::View::default();
    let mut order: Vec<usize> = (0..lines.len()).collect();
    if code_first {
        order.sort_by_key(|at| lines.get(*at).is_none_or(|line| line.kind != Kind::Code));
    }
    let mut rows = vec![];
    for at in order.into_iter().take(200) {
        let Some(line) = lines.get(at) else { continue };
        let shown = shared::list(&screen["shown"]).contains(&json!(at));
        let value = match line.output() {
            Ok(value) if shown => ui::clean_line(&value, 1000),
            Ok(_) => "••••••••".into(),
            Err(reason) => reason,
        };
        let mut actions = vec![view.action("Paste", "paste-line", at), view.action("Copy", "copy-line", at)];
        if !paste_first {
            actions.reverse();
        }
        actions.push(view.action(if shown { "Hide Value" } else { "Show Value" }, "toggle", at));
        let icon = match line.kind {
            Kind::Password => "🔑",
            Kind::Code => "⏱️",
            Kind::Field => "📄",
        };
        rows.push(shared::row(&format!("line-{at}"), &line.name, &value, icon, &[], &actions));
    }
    if rows.is_empty() {
        return shared::notice(state, view, "This entry is empty", "It has no password and no other lines.", &[], None);
    }
    let mut reply = shared::finish(state, view, &name, ui::node("List", json!({"searchBarPlaceholder": "Search this entry"}), rows));
    // The app searches these few rows by itself.
    reply["root"]["props"]["filtering"] = json!(true);
    reply["root"]["props"]["__hasServerSearch"] = json!(false);
    reply
}

pub fn toggle(state: &mut Value, at: &Value) {
    let mut shown = shared::list(&top(state)["shown"]).to_vec();
    if shown.contains(at) { shown.retain(|known| known != at) } else { shown.push(at.clone()) }
    change_top(state, &json!({"shown": shown}));
}

/// Copies or pastes one line of the entry on screen. Returns what kind it was.
pub async fn output(ctx: &ExtensionContext, payload: &Value, at: &Value, paste: bool) -> Result<Kind, String> {
    let at = at.as_u64().and_then(|at| usize::try_from(at).ok());
    let line = opened().get(ui::text(payload, "sessionId")).and_then(|(_, lines)| lines.get(at?).cloned());
    let line = line.ok_or("Open this entry again")?;
    let value = line.output()?;
    if paste {
        shared::paste(ctx, &value).await?;
    } else {
        ui::copy_text(ctx, &value, "").await?;
        shared::hide(ctx).await;
    }
    Ok(line.kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_read_line_by_line() {
        let found = lines(" p@ss: wörd \r\nlogin: иван\n\nurl: https://a.b/c:1\nhttps://plain.example\notpauth://totp/a?secret=MFRGG\nотп: otpauth://totp/b?secret=MFRGG\njust text\nempty:\n");
        let seen: Vec<(Kind, &str, &str)> = found.iter().map(|line| (line.kind, line.name.as_str(), line.value.as_str())).collect();
        assert_eq!(seen, [
            (Kind::Password, "Password", " p@ss: wörd "),
            (Kind::Field, "login", "иван"),
            (Kind::Field, "url", "https://a.b/c:1"),
            (Kind::Field, "Note", "https://plain.example"),
            (Kind::Code, "One-Time Code", "otpauth://totp/a?secret=MFRGG"),
            (Kind::Code, "One-Time Code", "otpauth://totp/b?secret=MFRGG"),
            (Kind::Field, "Note", "just text"),
            (Kind::Field, "Note", "empty:"),
        ]);
        assert!(lines("").is_empty());
        assert_eq!(lines("\nlogin: a")[0].kind, Kind::Field);
    }

    #[test]
    fn names_stay_inside_the_store() {
        for good in ["mail", "Work/mail", " Почта/личная 🙂 ", "a b/c.d/"] {
            assert!(name(good).is_ok(), "{good}");
        }
        for bad in ["", "/etc/passwd", "../x", "a/../../b", "a//b", "-rf", "a\nb", "a\\b", "a\0b", ".", ".git/config", &"a".repeat(1001)] {
            assert!(name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn all_folders_are_searched_except_hidden_ones() {
        let folder = tempfile::tempdir().unwrap();
        for file in ["b.gpg", "Работа/почта.gpg", "Работа/deep/x.y.gpg", ".git/hidden.gpg", ".gpg", "readme.txt", ".gpg-id"] {
            let path = folder.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        assert_eq!(collect(folder.path()).unwrap(), ["b", "Работа/deep/x.y", "Работа/почта"]);
        assert!(collect(&folder.path().join("none")).is_err());
    }

    #[test]
    fn a_code_line_gives_a_code_and_never_its_secret() {
        let code = |value: &str| Line { kind: Kind::Code, name: String::new(), value: value.into() }.output();
        assert_eq!(code("otpauth://totp/a?secret=MFRGG").unwrap().len(), 6);
        assert!(code("otpauth://hotp/a?secret=MFRGG&counter=1").unwrap_err().contains("time-based"));
    }
}
