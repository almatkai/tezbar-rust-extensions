//! The documents that Word, Excel and PowerPoint opened last, from their lists in the registry.
//! Those lists exist only on Windows, and so does this module.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Program {
    command: &'static str,
    name: &'static str,
    title: &'static str,
    file: &'static str,
    endings: &'static [&'static str],
    icon: (&'static str, &'static str),
}

const PROGRAMS: [Program; 3] = [
    Program { command: "recent-powerpoint-slides", name: "PowerPoint", title: "Recent PowerPoint Slides", file: "POWERPNT.EXE", endings: &[".pptx", ".potx", ".ppt", ".pptm"], icon: ("P", "#C43E1C") },
    Program { command: "recent-word", name: "Word", title: "Recent Word Documents", file: "WINWORD.EXE", endings: &[".doc", ".docx", ".docm"], icon: ("W", "#185ABD") },
    Program { command: "recent-excel", name: "Excel", title: "Recent Excel Documents", file: "EXCEL.EXE", endings: &[".xls", ".xlsx", ".xlsm"], icon: ("X", "#107C41") },
];

fn program(command: &str) -> &'static Program {
    PROGRAMS.iter().find(|program| program.command == command).unwrap_or(&PROGRAMS[0])
}

/// One entry of a list: `[F00000000][T01DB4C6E2A3B4C00][O00000000]*C:\Notes\a.docx`. The `T` part
/// is the time in the units of Windows; the result has it in seconds since 1970.
fn entry(raw: &str) -> Option<(i64, &str)> {
    const TICKS: u64 = 10_000_000;
    const FROM_1601_TO_1970: i64 = 11_644_473_600;
    let (marks, path) = raw.split_once('*')?;
    let ticks = marks.split(['[', ']']).find_map(|mark| u64::from_str_radix(mark.strip_prefix('T')?, 16).ok()).unwrap_or_default();
    let seconds = i64::try_from(ticks / TICKS).ok()? - FROM_1601_TO_1970;
    (marks.starts_with('[') && !path.trim().is_empty()).then(|| (seconds.max(0), path.trim()))
}

/// Folder and name of a document on this computer or on a server.
fn split(path: &str) -> (&str, &str) {
    path.rfind(['\\', '/']).map_or(("", path), |at| (&path[..at], &path[at + 1..]))
}

fn is_web(path: &str) -> bool {
    path.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("https://")) || path.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("http://"))
}

/// The documents of one program from all lists: each once, the last opened first.
fn documents(entries: &[String], endings: &[&str]) -> Vec<Value> {
    let mut found: Vec<(i64, &str)> =
        entries.iter().filter_map(|raw| entry(raw)).filter(|(_, path)| endings.iter().any(|end| path.to_lowercase().ends_with(end))).collect();
    found.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    let mut seen = std::collections::HashSet::new();
    found.retain(|(_, path)| seen.insert(path.to_lowercase()));
    found.into_iter().map(|(time, path)| json!({"path": path, "time": time})).collect()
}

/// Tests bring their own lists; the registry of the computer is not read then.
#[cfg(feature = "fixture-network")]
mod source {
    fn lines(kind: &str) -> Result<Vec<String>, String> {
        let file = std::env::var("TEZBAR_PORT_FIXTURE_OFFICE").map_err(|_| "No test lists")?;
        let text = std::fs::read_to_string(file).map_err(|error| error.to_string())?;
        Ok(text.lines().filter_map(|line| line.strip_prefix(kind)).map(str::to_owned).collect())
    }

    pub fn entries() -> Result<Vec<String>, String> {
        lines("item ")
    }

    pub fn executable(file: &str) -> Option<String> {
        lines(&format!("{file} ")).ok()?.pop()
    }
}

#[cfg(not(feature = "fixture-network"))]
mod source {
    use super::registry::{Key, CURRENT_USER, LOCAL_MACHINE};

    const OFFICE: &str = r"Software\Microsoft\Office";

    /// The lists of every version, program and account. Without an account a program keeps its
    /// list one level higher.
    pub fn entries() -> Result<Vec<String>, String> {
        let mut found = vec![];
        let Some(office) = Key::open(CURRENT_USER, OFFICE) else { return Ok(found) };
        for version in office.children().into_iter().filter(|name| name.starts_with(|c: char| c.is_ascii_digit())) {
            for program in ["Word", "Excel", "PowerPoint"] {
                let place = format!(r"{OFFICE}\{version}\{program}");
                let accounts = Key::open(CURRENT_USER, &format!(r"{place}\User MRU")).map(|key| key.children()).unwrap_or_default();
                let lists = accounts.iter().map(|account| format!(r"{place}\User MRU\{account}\File MRU")).chain([format!(r"{place}\File MRU")]);
                found.extend(lists.filter_map(|list| Key::open(CURRENT_USER, &list)).flat_map(|key| key.texts()));
            }
        }
        Ok(found)
    }

    pub fn executable(file: &str) -> Option<String> {
        let places = [r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths", r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths"];
        let named = places.iter().find_map(|place| Key::open(LOCAL_MACHINE, &format!(r"{place}\{file}"))?.text(""))?;
        let path = named.trim().trim_matches('"').to_owned();
        std::path::Path::new(&path).is_file().then_some(path)
    }
}

/// Reading the registry.
#[cfg(any(test, not(feature = "fixture-network")))]
mod registry {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RRF_RT_REG_SZ,
    };

    pub const CURRENT_USER: HKEY = HKEY_CURRENT_USER;
    pub const LOCAL_MACHINE: HKEY = HKEY_LOCAL_MACHINE;
    /// More than any list has.
    const MOST: u32 = 5000;

    pub struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the key was opened in `open` and is closed only here.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn narrow(units: &[u16]) -> String {
        let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
        String::from_utf16_lossy(&units[..end])
    }

    impl Key {
        pub fn open(root: HKEY, path: &str) -> Option<Self> {
            let (path, mut key) = (wide(path), std::ptr::null_mut());
            // SAFETY: the path ends with a zero, and `key` receives the handle.
            (unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut key) } == 0).then_some(Self(key))
        }

        pub fn children(&self) -> Vec<String> {
            let mut names = vec![];
            for index in 0..MOST {
                // A key name has at most 255 characters.
                let mut name = [0u16; 256];
                let mut length = 256;
                // SAFETY: `length` is the size of the buffer `name`.
                let code = unsafe {
                    RegEnumKeyExW(self.0, index, name.as_mut_ptr(), &mut length, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
                };
                if code != 0 {
                    break;
                }
                names.push(narrow(&name));
            }
            names
        }

        /// Every value that is a text.
        pub fn texts(&self) -> Vec<String> {
            let mut texts = vec![];
            for index in 0..MOST {
                let (mut name, mut data) = ([0u16; 512], vec![0u16; 16 * 1024]);
                let (mut length, mut kind, mut size) = (512, 0, 32 * 1024);
                // SAFETY: `length` is the size of `name` in characters, `size` that of `data` in bytes.
                let code = unsafe {
                    RegEnumValueW(self.0, index, name.as_mut_ptr(), &mut length, std::ptr::null(), &mut kind, data.as_mut_ptr().cast(), &mut size)
                };
                const TOO_LONG: u32 = 234;
                match code {
                    0 if kind == REG_SZ => texts.push(narrow(&data[..(size as usize / 2).min(data.len())])),
                    0 | TOO_LONG => {}
                    _ => break,
                }
            }
            texts
        }

        /// One text value; an empty name is the default value of the key.
        pub fn text(&self, name: &str) -> Option<String> {
            let (name, mut data) = (wide(name), vec![0u16; 4096]);
            let mut size = 8192;
            // SAFETY: the name ends with a zero, and `size` is the size of `data` in bytes.
            let code = unsafe {
                RegGetValueW(self.0, std::ptr::null(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), data.as_mut_ptr().cast(), &mut size)
            };
            let text = narrow(&data);
            (code == 0 && !text.is_empty()).then_some(text)
        }
    }
}

struct Office;

impl App for Office {
    fn home(&self, payload: &Value) -> Value {
        json!({"local": true, "command": payload["command"]})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let program = program(text(screen, "command"));
        let read = move || Ok::<_, String>((documents(&source::entries()?, program.endings), source::executable(program.file)));
        let read = tokio::task::spawn_blocking(read).await.map_err(|error| error.to_string())?;
        let (rows, executable) = read.map_err(|error| Fault::titled("Could Not Read the Recent Files", error))?;
        screen["rows"] = rows.into();
        screen["program"] = json!(executable);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let program = program(text(screen, "command"));
        let (found, more) = kit::matching(screen, |row| text(row, "path").to_owned());
        let mut rows = vec![];
        for (index, document) in found.into_iter().enumerate() {
            let path = text(document, "path");
            let (folder, name) = split(path);
            let mut actions = vec![];
            if screen["program"].is_string() {
                actions.push(view.action(&format!("Open in {}", program.name), "start", path));
            }
            if !is_web(path) {
                actions.push(view.action("Show in Explorer", "reveal", path));
            }
            actions.push(kit::copy(view, "Copy Path", path, "Copied"));
            actions.push(kit::refresh(view));
            let time = document["time"].as_i64().filter(|time| *time > 0).and_then(|time| chrono::DateTime::from_timestamp(time, 0));
            let time = time.map_or_else(String::new, |time| time.with_timezone(&chrono::Local).format("%b %-d, %Y %H:%M").to_string());
            let icon = kit::glyph(program.icon.0, program.icon.1);
            rows.push(Row { id: &format!("{index}-{path}"), title: name, subtitle: folder, icon, accessories: vec![kit::note(time)], actions, ..Row::default() }.build());
        }
        let actions = [kit::refresh(view)];
        let (title, message) = if array(&screen["rows"]).is_empty() {
            ("No Recent Documents", format!("{} remembers no document on this computer.", program.name))
        } else {
            ("No Matching Document", "No recent document has this in its path.".to_owned())
        };
        let rows = kit::rows_or(rows, title, &message, &actions);
        Page::new(program.title, kit::list(rows, kit::local("Search by name or folder", more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let path = data.as_str().unwrap_or_default();
        if !is_web(path) && !tokio::fs::try_exists(path).await.unwrap_or(false) {
            return Err(Fault::titled("File Not Found", format!("{path} was moved, renamed or deleted.")));
        }
        match verb {
            "start" => {
                let reply = ctx.host("host.shell.openWithApp", json!({"path": path, "appPath": screen["program"]})).await?;
                ui::checked(reply, "The document could not be opened")?;
                // The original goes back to the start of the launcher.
                if ctx.supports("navigation.session.v1") {
                    let _ = ctx.pop_to_root(true).await;
                }
                Ok(After::Stay)
            }
            "reveal" => {
                ui::checked(ctx.host("host.shell.reveal", json!({"path": path})).await?, "The folder could not be opened")?;
                Ok(After::Stay)
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        return Ok(sdk::unchanged());
    }
    let mut payload = payload.clone();
    if let Some(fields) = payload.as_object_mut() {
        fields.insert("command".into(), command.into());
    }
    kit::serve(&Office, ctx, op, &payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_have_a_time_and_a_path() {
        // 2024-01-01 00:00:00 UTC in ticks of 100 nanoseconds since 1601.
        assert_eq!(entry(r"[F00000000][T01DA3C457689C000][O00000000]*C:\Мои\a*b.docx"), Some((1_704_067_200, r"C:\Мои\a*b.docx")));
        assert_eq!(entry(r"[F00000001][TZZ]*D:\x.xls"), Some((0, r"D:\x.xls")));
        for odd in ["", "C:\\a.docx", "[F0][T0]*", "[F0][T0]", "x*y"] {
            assert_eq!(entry(odd), None, "{odd}");
        }
        assert_eq!(entry("[TFFFFFFFFFFFFFFFF]*a").map(|(_, path)| path), Some("a"));
    }

    #[test]
    fn a_document_is_listed_once_and_the_last_first() {
        let lists = [r"[T01DA3C443E2D8000]*C:\a.docx", r"[T01DA3C443E2D8000]*C:\a.xlsx", r"[T01DB000000000000]*C:\A.DOCX", r"[T01DA900000000000]*https://d.docs.live.net/1/b.docx"].map(str::to_owned);
        let paths = |endings: &[&str]| documents(&lists, endings).iter().map(|row| text(row, "path").to_owned()).collect::<Vec<_>>();
        assert_eq!(paths(program("recent-word").endings), [r"C:\A.DOCX", "https://d.docs.live.net/1/b.docx"]);
        assert_eq!(paths(program("recent-excel").endings), [r"C:\a.xlsx"]);
        assert!(paths(program("recent-powerpoint-slides").endings).is_empty());
    }

    #[test]
    fn paths_are_split_on_either_slash() {
        assert_eq!(split(r"C:\Мои\a.docx"), (r"C:\Мои", "a.docx"));
        assert_eq!(split("https://x.y/z/a.docx"), ("https://x.y/z", "a.docx"));
        assert_eq!(split("a.docx"), ("", "a.docx"));
        assert!(is_web("HTTPS://x.y") && !is_web(r"C:\https") && !is_web("жжжжж"));
    }

    /// Reads only what every Windows has, and nothing about the user.
    #[test]
    fn the_registry_can_be_read() {
        use registry::{Key, LOCAL_MACHINE};
        let windows = Key::open(LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap();
        let product = windows.text("ProductName").unwrap();
        assert!(product.contains("Windows") && windows.texts().contains(&product));
        assert!(Key::open(LOCAL_MACHINE, r"SOFTWARE\Microsoft").unwrap().children().iter().any(|name| name.eq_ignore_ascii_case("Windows NT")));
        assert!(windows.text("TezbarNoSuchValue").is_none() && Key::open(LOCAL_MACHINE, r"SOFTWARE\TezbarNoSuchKey").is_none());
    }
}
