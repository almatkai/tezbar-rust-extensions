//! Opening folders in editors, terminals and other applications.
//!
//! Tezbar runs an extension inside a Windows job and ends the whole job when the extension goes
//! idle, so a terminal started directly from here would be closed again seconds later. Programs
//! that need more than one path argument are therefore started by Explorer, which lives outside
//! that job. A plain "open this in that application" goes through Tezbar.
use crate::{kit::effect, places};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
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
            if raw.contains(['/', '\\']) {
                path = raw;
            } else {
                name = raw;
            }
        }
        if name.is_empty() {
            let last = path.rsplit(['/', '\\']).next().unwrap_or(path);
            name = [".app", ".exe", ".lnk"]
                .iter()
                .find_map(|end| last.len().checked_sub(end.len()).and_then(|at| last.split_at_checked(at)).filter(|(_, tail)| tail.eq_ignore_ascii_case(end)))
                .map_or(last, |(stem, _)| stem);
        }
        (!name.is_empty()).then(|| Self { name: name.to_owned(), path: path.to_owned() })
    }

    /// Where the application is. The settings may hold a macOS path or only a name.
    pub async fn find(&self, ctx: &ExtensionContext) -> Result<String, String> {
        let path = Path::new(&self.path);
        if self.path.starts_with("shell:AppsFolder\\") || (path.is_absolute() && places::present(path)) {
            return Ok(self.path.clone());
        }
        // The preset name is the Italian one. The program is the same in every language.
        if cfg!(target_os = "macos") && ["terminal", "terminale"].contains(&self.name.to_lowercase().as_str()) {
            return Ok("/System/Applications/Utilities/Terminal.app".into());
        }
        let apps = effect(ctx, "host.apps.list", json!({})).await?;
        self.among(apps.as_array().map(Vec::as_slice).unwrap_or_default())
            .ok_or_else(|| format!("{} was not found. Choose an installed application in the extension settings.", self.name))
    }

    fn among(&self, apps: &[Value]) -> Option<String> {
        let wanted = self.name.to_lowercase();
        let named = |app: &&Value| {
            let name = ui::text(app, "name").to_lowercase();
            !ui::text(app, "path").is_empty() && (name == wanted || name == format!("{wanted} (user)"))
        };
        // Among equals prefer a file over a Store entry.
        let mut matches: Vec<&str> = apps.iter().filter(named).map(|app| ui::text(app, "path")).collect();
        matches.sort_by_key(|path| path.starts_with("shell:"));
        matches.first().map(|path| (*path).to_owned())
    }
}

pub async fn open_with(ctx: &ExtensionContext, target: &str, app: &str) -> Result<(), String> {
    let mut target = target.to_owned();
    if cfg!(windows) && target.ends_with('\\') {
        // `"C:\"` would escape its own closing quote.
        target.push('.');
    }
    effect(ctx, "host.shell.openWithApp", json!({"path": target, "appPath": app})).await?;
    Ok(())
}

pub async fn open_in(ctx: &ExtensionContext, app: &App, target: &str) -> Result<(), String> {
    let program = app.find(ctx).await?;
    open_with(ctx, target, &program).await
}

/// One program start, handed to Explorer.
#[derive(Debug, PartialEq)]
pub struct Launch {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub folder: PathBuf,
    pub elevated: bool,
}

/// Windows Terminal reads `;` as "next command" unless a backslash precedes it.
pub fn terminal_argument(value: &str) -> String {
    value.replace(';', "\\;")
}

/// Joins arguments the way Windows programs split them again.
#[cfg_attr(not(windows), allow(dead_code))]
fn command_line(arguments: &[String]) -> String {
    let quote = |argument: &String| {
        if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
            return argument.clone();
        }
        let (mut out, mut slashes) = (String::from("\""), 0);
        for c in argument.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(slashes + 1));
                    slashes = 0;
                }
                _ => slashes = 0,
            }
            out.push(c);
        }
        out.push_str(&"\\".repeat(slashes));
        out.push('"');
        out
    };
    arguments.iter().map(quote).collect::<Vec<_>>().join(" ")
}

pub fn windows_terminal() -> Option<PathBuf> {
    places::program("wt")
}

/// How to open `folder` in the chosen terminal, or `None` when it only takes a path.
#[cfg_attr(not(windows), allow(dead_code))]
fn terminal(app: &App, folder: &str) -> Result<Option<Launch>, String> {
    let path = PathBuf::from(&app.path);
    let given = path.is_absolute() && places::present(&path) && app.path.to_lowercase().ends_with(".exe");
    let program = places::name(&path).to_lowercase();
    let name = app.name.to_lowercase();
    let launch = |program: PathBuf, arguments: &[&str]| Launch {
        program,
        arguments: arguments.iter().map(|a| (*a).to_owned()).collect(),
        folder: PathBuf::from(folder),
        elevated: false,
    };
    let system = |tail: &str| {
        let found = places::program(tail);
        found.ok_or_else(|| format!("{} was not found. Choose another terminal in the extension settings.", app.name))
    };
    let is_terminal = matches!(name.as_str(), "terminal" | "wt" | "windowsterminal") || name.starts_with("windows terminal");
    if is_terminal || matches!(program.as_str(), "wt.exe" | "windowsterminal.exe") {
        let program = if given {
            Some(path.with_file_name("wt.exe")).filter(|p| places::present(p)).unwrap_or(path)
        } else {
            windows_terminal().ok_or("Windows Terminal was not found. Install it, or choose another terminal in the extension settings.")?
        };
        return Ok(Some(launch(program, &["new-tab", "-d", &terminal_argument(folder)])));
    }
    if name.starts_with("powershell 7") || matches!(name.as_str(), "pwsh" | "powershell core") {
        let program = if given { path } else { system("pwsh")? };
        return Ok(Some(launch(program, &["-NoLogo", "-NoExit"])));
    }
    if name.starts_with("windows powershell") || name.starts_with("powershell") {
        let program = if given { path } else { system("powershell")? };
        return Ok(Some(launch(program, &["-NoLogo", "-NoExit"])));
    }
    if matches!(name.as_str(), "command prompt" | "cmd") {
        return Ok(Some(launch(if given { path } else { system("cmd")? }, &[])));
    }
    Ok(given.then(|| launch(path, &[])))
}

pub async fn open_terminal(ctx: &ExtensionContext, app: &App, folder: &str) -> Result<(), String> {
    #[cfg(windows)]
    if let Some(launch) = terminal(app, folder)? {
        return start(launch).await;
    }
    open_in(ctx, app, folder).await
}

#[cfg(windows)]
pub async fn start(launch: Launch) -> Result<(), String> {
    if !places::present(&launch.program) {
        return Err(format!("{} was not found", launch.program.display()));
    }
    if launch.arguments.iter().any(|a| a.contains('\0')) {
        return Err("A path or name contains a character that Windows cannot pass on".into());
    }
    tokio::task::spawn_blocking(move || {
        explorer::execute(&launch).map_err(|e| format!("Explorer could not start {}: {}", launch.program.display(), e.message()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `ShellExecute` carried out by the desktop's Explorer process, found through its shell window.
#[cfg(windows)]
mod explorer {
    use super::{command_line, Launch};
    use windows::core::{Interface, Result, BSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, IServiceProvider, CLSCTX_LOCAL_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, ShellWindows,
        SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
    };

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: made only after CoInitializeEx succeeded on this thread.
            unsafe { CoUninitialize() }
        }
    }

    pub fn execute(launch: &Launch) -> Result<()> {
        // SAFETY: plain COM calls on one thread; every interface is dropped before the apartment.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
            let mut handle = 0;
            let desktop = windows.FindWindowSW(
                &VARIANT::from(0i32),
                &VARIANT::default(),
                SWC_DESKTOP,
                &mut handle,
                SWFO_NEEDDISPATCH,
            )?;
            let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
            let folder: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
            let shell: IShellDispatch2 = folder.cast::<IShellFolderViewDual>()?.Application()?.cast()?;
            shell.ShellExecute(
                &BSTR::from(launch.program.to_string_lossy().as_ref()),
                &VARIANT::from(BSTR::from(command_line(&launch.arguments))),
                &VARIANT::from(BSTR::from(launch.folder.to_string_lossy().as_ref())),
                &VARIANT::from(BSTR::from(if launch.elevated { "runas" } else { "open" })),
                &VARIANT::from(1i32),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_may_hold_a_path_a_name_or_an_object() {
        let chosen = |value: Value| App::chosen(&json!({"app": value}), "app");
        let app = chosen(json!("/Applications/Visual Studio Code.app")).unwrap();
        assert_eq!(app.name, "Visual Studio Code");
        assert_eq!(chosen(json!(r"C:\Программы\Code.EXE")).unwrap().name, "Code");
        assert_eq!(chosen(json!("Fork")).unwrap(), App { name: "Fork".into(), path: String::new() });
        assert_eq!(chosen(json!({"name": "Zed", "path": r"C:\zed.exe"})).unwrap().path, r"C:\zed.exe");
        assert_eq!(chosen(json!("  ")), None);
        assert_eq!(chosen(Value::Null), None);
        assert_eq!(chosen(json!("ж/ё")).unwrap().name, "ё");
    }

    #[test]
    fn an_application_is_found_by_name() {
        let apps = [
            json!({"name": "Code", "path": "x"}),
            json!({"name": "Visual Studio Code", "path": "shell:AppsFolder\\Code"}),
            json!({"name": "Visual Studio Code (User)", "path": r"C:\code.lnk"}),
        ];
        let app = App { name: "visual studio code".into(), path: String::new() };
        assert_eq!(app.among(&apps).as_deref(), Some(r"C:\code.lnk"));
        assert_eq!(App { name: "Zed".into(), ..App::default() }.among(&apps), None);
    }

    #[test]
    fn arguments_are_quoted_for_windows() {
        let line = |a: &str| command_line(&[a.to_owned()]);
        assert_eq!(line("plain"), "plain");
        assert_eq!(line(""), "\"\"");
        assert_eq!(line(r"C:\two words\"), r#""C:\two words\\""#);
        assert_eq!(line(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(line(r#"a b\"c"#), r#""a b\\\"c""#);
        assert_eq!(terminal_argument(r"C:\a;b\;c"), r"C:\a\;b\\;c");
    }

    #[cfg(windows)]
    #[test]
    fn each_terminal_starts_in_the_folder() {
        let temp = tempfile::tempdir().unwrap();
        let app = |file: &str| {
            let path = temp.path().join(file);
            std::fs::write(&path, "").unwrap();
            App::chosen(&json!({"t": path.to_str().unwrap()}), "t").unwrap()
        };
        let folder = r"D:\Код; тест";
        let wt = terminal(&app("wt.exe"), folder).unwrap().unwrap();
        assert_eq!(wt.arguments, ["new-tab", "-d", r"D:\Код\; тест"]);
        let shell = terminal(&app("pwsh.exe"), folder).unwrap().unwrap();
        assert_eq!((shell.arguments.len(), shell.folder), (2, PathBuf::from(folder)));
        let cmd = terminal(&App { name: "Command Prompt".into(), ..App::default() }, folder).unwrap().unwrap();
        assert!(cmd.program.ends_with("cmd.exe") && cmd.arguments.is_empty());
        assert!(terminal(&app("alacritty.exe"), folder).unwrap().unwrap().arguments.is_empty());
        assert_eq!(terminal(&app("Git Bash.lnk"), folder).unwrap(), None);
    }
}