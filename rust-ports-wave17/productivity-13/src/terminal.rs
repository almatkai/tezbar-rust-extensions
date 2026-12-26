//! Opens a terminal in a folder. After `project-openers` of wave 13: Tezbar ends the processes of a
//! command together with the command, so on Windows it is Explorer that starts the terminal.
use serde_json::json;
use tezbar_extension_sdk::ExtensionContext;
#[cfg(not(windows))]
use tezbar_port_kit::ui;

#[cfg(not(windows))]
pub async fn open(ctx: &ExtensionContext, folder: &str) -> Result<(), String> {
    let target = json!({"path": folder, "appPath": "/System/Applications/Utilities/Terminal.app"});
    ui::checked(ctx.host("host.shell.openWithApp", target).await?, "The terminal could not be opened").map(drop)
}

#[cfg(windows)]
pub async fn open(ctx: &ExtensionContext, folder: &str) -> Result<(), String> {
    let launch = launch(folder)?;
    // Tests look at the command line and open no window.
    if cfg!(feature = "fixture-network") {
        let seen = json!({"program": launch.program, "arguments": launch.arguments, "folder": launch.folder});
        return std::fs::write(ctx.paths.data_dir.join("fixture-terminal.json"), seen.to_string()).map_err(|error| error.to_string());
    }
    crate::kit::blocking(move || explorer::execute(&launch).map_err(|_| "Windows could not open the terminal".into())).await
}

/// One program start, handed to Explorer.
#[cfg(windows)]
struct Launch {
    program: String,
    arguments: Vec<String>,
    folder: String,
}

/// Windows Terminal, or PowerShell where that is not installed.
#[cfg(windows)]
fn launch(folder: &str) -> Result<Launch, String> {
    let at = |variable: &str, rest: &str| std::env::var_os(variable).map(|base| std::path::Path::new(&base).join(rest));
    // The entry of a Store app is a link that only `symlink_metadata` can see.
    let there = |path: &std::path::PathBuf| std::fs::symlink_metadata(path).is_ok();
    if folder.contains('\0') {
        return Err("This folder has a name that Windows cannot pass on".into());
    }
    if let Some(program) = at("LOCALAPPDATA", r"Microsoft\WindowsApps\wt.exe").filter(there) {
        // Windows Terminal reads ";" as the start of the next command.
        let arguments = vec!["new-tab".into(), "-d".into(), folder.replace(';', "\\;")];
        return Ok(Launch { program: program.to_string_lossy().into(), arguments, folder: folder.into() });
    }
    let program = at("SystemRoot", r"System32\WindowsPowerShell\v1.0\powershell.exe").filter(there).ok_or("No terminal was found")?;
    Ok(Launch { program: program.to_string_lossy().into(), arguments: vec!["-NoLogo".into(), "-NoExit".into()], folder: folder.into() })
}

/// Joins arguments the way Windows programs split them again.
#[cfg(windows)]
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

/// `ShellExecute` carried out by the desktop's Explorer process, found through its shell window.
#[cfg(windows)]
mod explorer {
    use super::{command_line, Launch};
    use windows::core::{Interface, Result, BSTR};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, IServiceProvider, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, ShellWindows, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH};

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
            let desktop = windows.FindWindowSW(&VARIANT::from(0i32), &VARIANT::default(), SWC_DESKTOP, &mut handle, SWFO_NEEDDISPATCH)?;
            let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
            let folder: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
            let shell: IShellDispatch2 = folder.cast::<IShellFolderViewDual>()?.Application()?.cast()?;
            shell.ShellExecute(
                &BSTR::from(launch.program.as_str()),
                &VARIANT::from(BSTR::from(command_line(&launch.arguments))),
                &VARIANT::from(BSTR::from(launch.folder.as_str())),
                &VARIANT::from(BSTR::from("open")),
                &VARIANT::from(1i32),
            )
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn folders_are_quoted_for_windows() {
        let line = |a: &str| command_line(&[a.to_owned()]);
        assert_eq!((line("plain"), line("")), ("plain".into(), "\"\"".into()));
        assert_eq!(line(r"C:\two words\"), r#""C:\two words\\""#);
        assert_eq!(line(r#"a b\"c"#), r#""a b\\\"c""#);
        let launch = launch(r"D:\Код; тест").unwrap();
        assert!(launch.folder == r"D:\Код; тест" && launch.arguments.last().is_some_and(|last| last == r"D:\Код\; тест" || last == "-NoExit"));
    }
}
