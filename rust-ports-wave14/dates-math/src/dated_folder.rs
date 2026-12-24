//! Dated Folder: makes a folder named after today and opens it in a terminal.
use crate::kit;
use chrono::{DateTime, Datelike, Local, Timelike};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// One program start.
#[derive(Debug, Default, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Launch {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub folder: PathBuf,
    /// A ready command line of a hidden helper, in place of the arguments.
    pub raw: Option<String>,
    pub variables: Vec<(String, String)>,
}

/// The text up to a closing quote, and what follows it. Two quotes inside are one quote.
fn quoted(rest: &str) -> Option<(String, &str)> {
    let mut text = String::new();
    let mut left = rest;
    loop {
        let (head, tail) = left.split_once('\'')?;
        text.push_str(head);
        let Some(more) = tail.strip_prefix('\'') else { return Some((text, tail)) };
        text.push('\'');
        left = more;
    }
}

/// Replaces `yyyy MM dd HH mm ss`. Text in single quotes stays as it is, and `''` is a quote.
fn folder_name(format: &str, now: &DateTime<Local>) -> String {
    let tokens = [
        ("yyyy", now.year()), ("MM", now.month() as i32), ("dd", now.day() as i32),
        ("HH", now.hour() as i32), ("mm", now.minute() as i32), ("ss", now.second() as i32),
    ];
    let mut out = String::new();
    let mut rest = format;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("''") {
            out.push('\'');
            rest = after;
        } else if let Some((text, after)) = rest.strip_prefix('\'').and_then(quoted) {
            out.push_str(&text);
            rest = after;
        } else if let Some((name, value)) = tokens.iter().find(|(name, _)| rest.starts_with(name)) {
            out.push_str(&format!("{value:02}"));
            rest = &rest[name.len()..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}
/// The folder below `parent`. A name cannot lead out of it.
fn inside(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let outside = || "The Folder Name Format must stay inside the parent folder".to_owned();
    if name.starts_with('/') || (cfg!(windows) && name.starts_with('\\')) {
        return Err(outside());
    }
    let mut parts: Vec<&str> = vec![];
    for part in name.split(|c| c == '/' || (cfg!(windows) && c == '\\')).map(str::trim) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or_else(outside)?;
            }
            _ if part.chars().any(|c| c.is_control() || (cfg!(windows) && "<>:\"|?*".contains(c))) => {
                return Err(format!("The folder name \"{}\" has a character that is not allowed", ui::clean_line(part, 120)));
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(outside());
    }
    Ok(parts.iter().fold(parent.to_owned(), |path, part| path.join(part)))
}

fn parent_folder(preferences: &Value) -> Result<PathBuf, String> {
    let chosen = ui::text(preferences, "parentDir").trim();
    let missing = || "Your home folder was not found. Choose a Parent Folder in the settings".to_owned();
    if chosen.is_empty() {
        return Ok(kit::user_folder("Desktop").ok_or_else(missing)?.join("temp"));
    }
    if let Some(rest) = chosen.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])) {
        return Ok(kit::home().ok_or_else(missing)?.join(rest.trim_start_matches(['/', '\\'])));
    }
    let path = PathBuf::from(chosen);
    path.is_absolute().then_some(path).ok_or_else(|| "The Parent Folder must be a full path".into())
}

/// `~/Desktop/temp/…` for a folder below the home folder.
fn shortened(path: &Path) -> String {
    match kit::home().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

/// The application of the settings as (name, path). It may be stored as either or both.
fn chosen_app(preferences: &Value) -> Option<(String, String)> {
    let value = &preferences["terminal"];
    let (mut name, mut path) = (ui::text(value, "name").trim(), ui::text(value, "path").trim());
    if let Some(raw) = value.as_str().map(str::trim) {
        if raw.contains(['/', '\\']) {
            path = raw;
        } else {
            name = raw;
        }
    }
    if name.is_empty() {
        let last = path.rsplit(['/', '\\']).next().unwrap_or(path);
        name = last.rsplit_once('.').map_or(last, |(stem, _)| stem);
    }
    (!name.is_empty()).then(|| (name.to_owned(), path.to_owned()))
}

/// Finds an application that is only known by its name.
async fn installed(ctx: &ExtensionContext, name: &str) -> Result<String, String> {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let same = |app: &&Value| ui::text(app, "name").eq_ignore_ascii_case(name) && !ui::text(app, "path").is_empty();
    let mut found: Vec<&str> = apps.as_array().into_iter().flatten().filter(same).map(|app| ui::text(app, "path")).collect();
    // A file can be started in a folder, a Store entry cannot.
    found.sort_by_key(|path| path.starts_with("shell:"));
    found.first().map(|path| (*path).to_owned()).ok_or_else(|| format!("{name} was not found. Choose another Terminal in the settings"))
}

/// Tests write a start down instead of opening a window.
#[cfg(feature = "fixture-network")]
fn written_down(launch: &Launch) -> bool {
    let Some(log) = std::env::var_os("TEZBAR_W14_LAUNCH_LOG") else { return false };
    let entry = json!({
        "program": launch.program, "arguments": launch.arguments, "folder": launch.folder, "raw": launch.raw, "variables": launch.variables,
    });
    std::fs::write(log, entry.to_string()).is_ok()
}

#[cfg(windows)]
mod terminal {
    use super::*;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

    const STABLE: (&str, &str) = ("Windows Terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe");
    const PREVIEW: (&str, &str) = ("Windows Terminal Preview", "Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe");

    /// An app execution alias cannot be followed, so only the link itself is looked at.
    fn present(path: &Path) -> bool {
        path.symlink_metadata().is_ok()
    }

    /// The start command of Windows Terminal: of one build, or of whichever owns the shared name.
    fn alias(family: Option<&str>) -> PathBuf {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).or_else(dirs::data_local_dir).unwrap_or_default();
        let mut path = local.join("Microsoft").join("WindowsApps");
        path.extend(family);
        path.join("wt.exe")
    }

    fn system32() -> PathBuf {
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("System32")
    }

    fn windows_powershell() -> PathBuf {
        system32().join(r"WindowsPowerShell\v1.0\powershell.exe")
    }

    /// Windows Terminal ignores the folder it is started in. It also reads `;` as a next command.
    fn windows_terminal(program: PathBuf, folder: &Path) -> Launch {
        let arguments = vec!["-d".into(), folder.display().to_string().replace(';', "\\;")];
        Launch { program, arguments, folder: folder.to_owned(), ..Launch::default() }
    }

    fn plain(program: PathBuf, arguments: &[&str], folder: &Path) -> Launch {
        let arguments = arguments.iter().map(|a| (*a).to_owned()).collect();
        Launch { program, arguments, folder: folder.to_owned(), ..Launch::default() }
    }

    /// "Default terminal application" in the Windows settings.
    fn default_setting() -> Option<String> {
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (key, name) = (wide(r"Console\%%Startup"), wide("DelegationTerminal"));
        let mut text = [0u16; 64];
        let mut size = size_of_val(&text) as u32;
        // SAFETY: both names end in zero, and `size` is the true size of the buffer in bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                text.as_mut_ptr().cast(),
                &mut size,
            )
        };
        let length = text.iter().position(|c| *c == 0).unwrap_or(text.len());
        (status == 0).then(|| String::from_utf16_lossy(&text[..length]).to_uppercase())
    }

    /// The build of Windows Terminal that the setting names. "Let Windows decide" is the stable one.
    fn default_build(setting: Option<&str>) -> Option<(&'static str, &'static str)> {
        match setting {
            None | Some("{00000000-0000-0000-0000-000000000000}" | "{E12CFF52-A866-4C77-9A90-F570A7AA2C6B}") => Some(STABLE),
            Some("{86633F1F-6454-40EC-89CE-DA4EBA977EE2}") => Some(PREVIEW),
            _ => None,
        }
    }

    fn by_default(setting: Option<&str>, folder: &Path) -> (String, Launch) {
        let build = default_build(setting).map(|(name, family)| (name, alias(Some(family)))).filter(|(_, path)| present(path));
        match build {
            Some((name, program)) => (name.into(), windows_terminal(program, folder)),
            // Windows shows a console program in the terminal of its setting.
            None => ("Windows PowerShell".into(), plain(windows_powershell(), &["-NoLogo"], folder)),
        }
    }

    /// How to start a chosen application in a folder.
    fn chosen(name: &str, path: &str, folder: &Path) -> Result<Launch, String> {
        let missing = || format!("{name} was not found. Choose another Terminal in the settings");
        let lower = path.to_lowercase();
        let short = name.to_lowercase();
        let is_terminal = lower.contains("windowsterminal")
            || lower.ends_with("wt.exe")
            || matches!(short.as_str(), "terminal" | "windows terminal" | "windows terminal preview" | "terminal preview" | "wt");
        if is_terminal {
            let store = lower.contains(r"\windowsapps\") || lower.starts_with("shell:");
            let program = if lower.ends_with(".exe") && !store {
                PathBuf::from(path)
            } else if lower.contains("windowsterminalpreview") || short.ends_with("preview") {
                alias(Some(PREVIEW.1))
            } else if lower.contains("windowsterminal") {
                alias(Some(STABLE.1))
            } else {
                alias(None)
            };
            return present(&program).then(|| windows_terminal(program, folder)).ok_or_else(missing);
        }
        if lower.starts_with("shell:") {
            return Err(format!("{name} cannot be started in a folder. Choose another Terminal in the settings"));
        }
        let file = PathBuf::from(path);
        if !file.is_absolute() || !present(&file) {
            return Err(missing());
        }
        if lower.ends_with(".exe") {
            return Ok(plain(file, &[], folder));
        }
        // A shortcut: only the shell can follow it. The paths travel as variables, because the
        // command line would replace a `%NAME%` that is part of a path.
        Ok(Launch {
            program: system32().join("cmd.exe"),
            folder: folder.to_owned(),
            raw: Some(r#"/d /v:off /s /c "start "" /D "%DATED_FOLDER%" "%DATED_FOLDER_APP%"""#.into()),
            variables: vec![("DATED_FOLDER".into(), folder.display().to_string()), ("DATED_FOLDER_APP".into(), path.to_owned())],
            ..Launch::default()
        })
    }

    fn known(name: &str) -> Option<PathBuf> {
        match name.to_lowercase().as_str() {
            "windows powershell" | "powershell" => Some(windows_powershell()),
            "command prompt" | "cmd" => Some(system32().join("cmd.exe")),
            _ => None,
        }
    }

    pub async fn open(ctx: &ExtensionContext, app: Option<(String, String)>, folder: &Path) -> Result<String, String> {
        let (name, launch) = match app {
            None => by_default(default_setting().as_deref(), folder),
            Some((name, path)) => {
                let path = match known(&name).filter(|_| path.is_empty()) {
                    Some(program) => program.display().to_string(),
                    None if path.is_empty() && !name.to_lowercase().contains("terminal") => installed(ctx, &name).await?,
                    None => path,
                };
                let launch = chosen(&name, &path, folder)?;
                (name, launch)
            }
        };
        #[cfg(feature = "fixture-network")]
        if written_down(&launch) {
            return Ok(name);
        }
        let started = tokio::task::spawn_blocking(move || crate::detached::start(&launch)).await;
        started.map_err(|e| e.to_string())?.map_err(|reason| format!("{name} did not start: {reason}"))?;
        Ok(name)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_windows_setting_chooses_the_terminal() {
            assert_eq!(default_build(None), Some(STABLE));
            assert_eq!(default_build(Some("{86633F1F-6454-40EC-89CE-DA4EBA977EE2}")), Some(PREVIEW));
            assert_eq!(default_build(Some("{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}")), None);
            let (name, launch) = by_default(Some("{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}"), Path::new(r"C:\x"));
            assert_eq!((name.as_str(), launch.arguments), ("Windows PowerShell", vec!["-NoLogo".to_owned()]));
        }

        #[test]
        fn applications_start_in_the_folder() {
            let root = tempfile::tempdir().unwrap();
            let file = |name: &str| {
                let path = root.path().join(name);
                std::fs::write(&path, "").unwrap();
                path.display().to_string()
            };
            let folder = Path::new(r"C:\a;b");
            let launch = chosen("wt", &file("wt.exe"), folder).unwrap();
            assert_eq!(launch.arguments, ["-d", r"C:\a\;b"]);
            let launch = chosen("Alacritty", &file("alacritty.exe"), folder).unwrap();
            assert_eq!((launch.arguments.len(), launch.folder.as_path(), launch.raw), (0, folder, None));
            let link = file("Git Bash.lnk");
            let launch = chosen("Git Bash", &link, folder).unwrap();
            assert!(launch.raw.is_some() && launch.variables[1].1 == link);
            assert!(chosen("Gone", r"C:\no\gone.exe", folder).unwrap_err().contains("Gone was not found"));
            assert!(chosen("Warp", r"shell:AppsFolder\Warp!App", folder).is_err());
        }
    }
}

#[cfg(not(windows))]
mod terminal {
    use super::*;
    use tokio::process::Command;

    const TERMINAL: &str = "com.apple.Terminal";

    /// The program that macOS uses for shell scripts. Terminals register themselves there.
    fn shell_handler(settings: &Value) -> Option<String> {
        let handlers = settings["LSHandlers"].as_array()?.iter();
        handlers
            .filter(|h| h["LSHandlerContentType"] == "public.unix-executable" && h["LSHandlerRoleShell"].is_string())
            .max_by_key(|h| h["LSHandlerModificationDate"].as_f64().unwrap_or(0.) as i64)
            .and_then(|h| h["LSHandlerRoleShell"].as_str())
            .filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) && id.contains('.'))
            .map(str::to_owned)
    }

    async fn output(program: &str, arguments: &[&std::ffi::OsStr]) -> Option<Vec<u8>> {
        let run = Command::new(tezbar_port_kit::tool::system(program)).args(arguments).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
        let done = tokio::time::timeout(std::time::Duration::from_secs(10), run).await.ok()?.ok()?;
        done.status.success().then_some(done.stdout)
    }

    pub async fn open(ctx: &ExtensionContext, app: Option<(String, String)>, folder: &Path) -> Result<String, String> {
        if let Some((name, path)) = app {
            let path = if path.is_empty() { installed(ctx, &name).await? } else { path };
            let reply = ctx.host("host.shell.openWithApp", json!({"path": folder, "appPath": path})).await?;
            ui::checked(reply, &format!("{name} did not open"))?;
            return Ok(name);
        }
        let settings = kit::home()
            .map(|home| home.join("Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist"))
            .filter(|path| path.is_file());
        let handler = match settings {
            Some(path) => output("/usr/bin/plutil", &["-convert".as_ref(), "json".as_ref(), "-o".as_ref(), "-".as_ref(), path.as_os_str()])
                .await
                .and_then(|json| shell_handler(&serde_json::from_slice(&json).ok()?)),
            None => None,
        };
        for id in handler.iter().map(String::as_str).chain([TERMINAL]) {
            let arguments = vec!["-b".to_owned(), id.to_owned(), folder.display().to_string()];
            let launch = Launch { program: "/usr/bin/open".into(), arguments, folder: folder.to_owned(), ..Launch::default() };
            #[cfg(feature = "fixture-network")]
            if written_down(&launch) {
                return Ok("Terminal".into());
            }
            let arguments: Vec<&std::ffi::OsStr> = launch.arguments.iter().map(|a| a.as_ref()).collect();
            if output("/usr/bin/open", &arguments).await.is_some() {
                let name = id.rsplit('.').next().unwrap_or(id);
                return Ok(if id.eq_ignore_ascii_case(TERMINAL) { "Terminal".into() } else { name.to_owned() });
            }
        }
        Err("Terminal did not open".into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_newest_shell_handler_wins() {
            let handler = |id: &str, date: i64| json!({"LSHandlerContentType": "public.unix-executable", "LSHandlerRoleShell": id, "LSHandlerModificationDate": date});
            let settings = json!({"LSHandlers": [handler("com.a.old", 1), handler("com.b.new", 9), {"LSHandlerURLScheme": "http"}]});
            assert_eq!(shell_handler(&settings).as_deref(), Some("com.b.new"));
            assert_eq!(shell_handler(&json!({"LSHandlers": [handler("-x; rm", 1)]})), None);
            assert_eq!(shell_handler(&Value::Null), None);
        }
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let preferences = &payload["preferences"];
    let format = match ui::text(preferences, "dateFormat").trim() {
        "" => "yyyy-MM-dd",
        format => format,
    };
    let folder = inside(&parent_folder(preferences)?, &folder_name(format, &Local::now()))?;
    tokio::fs::create_dir_all(&folder).await.map_err(|e| match folder.exists() {
        true => format!("{} is a file, not a folder", folder.display()),
        false => format!("The folder {} could not be created: {e}", folder.display()),
    })?;
    if !folder.is_dir() {
        return Err(format!("{} is a file, not a folder", folder.display()));
    }
    let name = terminal::open(ctx, chosen_app(preferences), &folder).await.map_err(|reason| format!("The folder is ready, but the terminal is not. {reason}"))?;
    if preferences["revealInFinder"] == true {
        let reply = ctx.host("host.shell.reveal", json!({"path": folder})).await?;
        ui::checked(reply, "The folder was opened in the terminal, but could not be revealed")?;
    }
    Ok(sdk::no_view(&format!("📂 {name} → {}", shortened(&folder))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn names_follow_the_format() {
        let now = Local.with_ymd_and_hms(2026, 2, 3, 4, 5, 6).unwrap();
        for (format, expected) in [
            ("yyyy-MM-dd", "2026-02-03"), ("yyyy/MM/dd HH.mm.ss", "2026/02/03 04.05.06"), ("'summer'-yyyy", "summer-2026"),
            ("summer", "su05er"), ("d''MM", "d'02"), ("'it''s' dd", "it's 03"), ("yyyy 'open", "2026 'open"), ("папка 🙂 dd", "папка 🙂 03"),
            ("", ""), ("'", "'"), ("yy", "yy"),
        ] {
            assert_eq!(folder_name(format, &now), expected, "{format}");
        }
    }

    #[test]
    fn a_folder_stays_inside_its_parent() {
        let parent = Path::new("parent");
        assert_eq!(inside(parent, "2026/02/../03"), Ok(parent.join("2026").join("03")));
        assert_eq!(inside(parent, "./a//b/"), Ok(parent.join("a").join("b")));
        for name in ["", ".", "..", "a/..", "../x", "/etc", "a/../../x", "a\u{0}b"] {
            assert!(inside(parent, name).is_err(), "{name}");
        }
    }

    #[test]
    fn the_terminal_setting_has_several_forms() {
        let app = |value: Value| chosen_app(&json!({"terminal": value}));
        assert_eq!(app(json!("/Applications/iTerm.app")), Some(("iTerm".into(), "/Applications/iTerm.app".into())));
        assert_eq!(app(json!({"name": "Warp", "path": "/x/Warp.app"})), Some(("Warp".into(), "/x/Warp.app".into())));
        assert_eq!(app(json!("Windows Terminal")), Some(("Windows Terminal".into(), String::new())));
        assert_eq!((app(json!("")), app(Value::Null)), (None, None));
    }
}
