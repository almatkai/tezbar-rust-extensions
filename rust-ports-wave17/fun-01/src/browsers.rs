//! Installed web browsers: where they are and where they keep their profiles.
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Chromium,
    Firefox,
}

pub struct Browser {
    pub title: &'static str,
    pub kind: Kind,
    /// The program in one of the program folders on Windows, the app's name on macOS.
    pub program: &'static str,
    /// The folder with the profiles, below the folder for data of that kind.
    pub data: &'static str,
}

const fn chromium(title: &'static str, program: &'static str, data: &'static str) -> Browser {
    Browser { title, kind: Kind::Chromium, program, data }
}

const fn firefox(title: &'static str, program: &'static str, data: &'static str) -> Browser {
    Browser { title, kind: Kind::Firefox, program, data }
}

/// In the order of preference for taking pictures of pages.
#[cfg(windows)]
pub const BROWSERS: &[Browser] = &[
    chromium("Google Chrome", "Google/Chrome/Application/chrome.exe", "Google/Chrome/User Data"),
    chromium("Microsoft Edge", "Microsoft/Edge/Application/msedge.exe", "Microsoft/Edge/User Data"),
    chromium("Brave", "BraveSoftware/Brave-Browser/Application/brave.exe", "BraveSoftware/Brave-Browser/User Data"),
    chromium("Brave Origin", "BraveSoftware/Brave-Origin/Application/brave.exe", "BraveSoftware/Brave-Origin/User Data"),
    chromium("Chromium", "Chromium/Application/chrome.exe", "Chromium/User Data"),
    chromium("Vivaldi", "Vivaldi/Application/vivaldi.exe", "Vivaldi/User Data"),
    chromium("Google Chrome Dev", "Google/Chrome Dev/Application/chrome.exe", "Google/Chrome Dev/User Data"),
    chromium("Google Chrome Canary", "Google/Chrome SxS/Application/chrome.exe", "Google/Chrome SxS/User Data"),
    chromium("Microsoft Edge Dev", "Microsoft/Edge Dev/Application/msedge.exe", "Microsoft/Edge Dev/User Data"),
    chromium("Microsoft Edge Canary", "Microsoft/Edge SxS/Application/msedge.exe", "Microsoft/Edge SxS/User Data"),
    firefox("Firefox", "Mozilla Firefox/firefox.exe", "Mozilla/Firefox"),
    firefox("Firefox Developer Edition", "Firefox Developer Edition/firefox.exe", "Mozilla/Firefox"),
    firefox("Firefox Nightly", "Firefox Nightly/firefox.exe", "Mozilla/Firefox"),
];

#[cfg(not(windows))]
pub const BROWSERS: &[Browser] = &[
    chromium("Google Chrome", "Google Chrome", "Google/Chrome"),
    chromium("Microsoft Edge", "Microsoft Edge", "Microsoft Edge"),
    chromium("Brave", "Brave Browser", "BraveSoftware/Brave-Browser"),
    chromium("Brave Origin", "Brave Origin", "BraveSoftware/Brave-Origin"),
    chromium("Chromium", "Chromium", "Chromium"),
    chromium("Vivaldi", "Vivaldi", "Vivaldi"),
    chromium("Google Chrome Dev", "Google Chrome Dev", "Google/Chrome Dev"),
    chromium("Google Chrome Canary", "Google Chrome Canary", "Google/Chrome Canary"),
    chromium("Microsoft Edge Dev", "Microsoft Edge Dev", "Microsoft Edge Dev"),
    chromium("Microsoft Edge Canary", "Microsoft Edge Canary", "Microsoft Edge Canary"),
    chromium("Helium", "Helium", "net.imput.helium"),
    chromium("Arc", "Arc", "Arc/User Data"),
    firefox("Firefox", "Firefox", "Firefox"),
    firefox("Firefox Developer Edition", "Firefox Developer Edition", "Firefox"),
    firefox("Firefox Nightly", "Firefox Nightly", "Firefox"),
];

/// The user's home folder. Test builds use an empty one, so they never see real profiles.
#[cfg(not(feature = "fixture-network"))]
pub fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

#[cfg(feature = "fixture-network")]
pub fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).filter(|home| home.is_absolute())
}

#[cfg(windows)]
fn data_root(kind: Kind) -> Option<PathBuf> {
    #[cfg(not(feature = "fixture-network"))]
    return if kind == Kind::Chromium { dirs::data_local_dir() } else { dirs::data_dir() };
    #[cfg(feature = "fixture-network")]
    home().map(|home| home.join(if kind == Kind::Chromium { "AppData/Local" } else { "AppData/Roaming" }))
}

#[cfg(not(windows))]
fn data_root(_kind: Kind) -> Option<PathBuf> {
    home().map(|home| home.join("Library/Application Support"))
}

/// The folders that programs are installed in.
fn program_folders() -> Vec<PathBuf> {
    #[cfg(feature = "fixture-network")]
    return home().map(|home| home.join("Programs")).into_iter().collect();
    #[cfg(all(windows, not(feature = "fixture-network")))]
    return ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].into_iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
    #[cfg(all(not(windows), not(feature = "fixture-network")))]
    return [Some(PathBuf::from("/Applications")), home().map(|home| home.join("Applications"))].into_iter().flatten().collect();
}

impl Browser {
    /// The folder with the profiles, if the browser was ever started.
    pub fn profiles(&self) -> Option<PathBuf> {
        data_root(self.kind).map(|root| root.join(self.data)).filter(|folder| folder.is_dir())
    }

    /// The program file to start, if the browser is installed in the usual place.
    pub fn executable(&self) -> Option<PathBuf> {
        let inside = |folder: PathBuf| {
            if cfg!(windows) {
                return folder.join(self.program);
            }
            let name = if self.kind == Kind::Firefox { "firefox" } else { self.program };
            folder.join(format!("{}.app/Contents/MacOS", self.program)).join(name)
        };
        program_folders().into_iter().filter(|folder| folder.is_absolute()).map(inside).find(|path| path.is_file())
    }
}

/// Starts a browser that stays open after this extension has ended.
#[cfg(all(windows, not(feature = "fixture-network")))]
pub async fn start(_browser: &Browser, program: &Path, arguments: Vec<String>) -> Result<(), String> {
    let program = program.to_owned();
    tokio::task::spawn_blocking(move || crate::detached::start(&program, &arguments))
        .await
        .map_err(|_| "The start was interrupted".to_owned())?
}

/// Test builds only write down what they would have started.
#[cfg(all(windows, feature = "fixture-network"))]
pub async fn start(_browser: &Browser, program: &Path, arguments: Vec<String>) -> Result<(), String> {
    let log = home().ok_or("no test folder")?.join("started.json");
    let line = serde_json::json!([program.file_name().map(|name| name.to_string_lossy()), arguments]).to_string();
    std::fs::write(log, line).map_err(|error| error.to_string())
}

#[cfg(not(windows))]
pub async fn start(browser: &Browser, program: &Path, arguments: Vec<String>) -> Result<(), String> {
    // `-n` hands the arguments over even if the browser is already open.
    let app = program.ancestors().find(|path| path.extension().is_some_and(|end| end == "app")).unwrap_or(Path::new(browser.program));
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/open"));
    command.arg("-n").arg("-a").arg(app).arg("--args").args(arguments).kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(15), command.output()).await;
    match output {
        Ok(Ok(output)) if output.status.success() => Ok(()),
        Ok(_) => Err("macOS could not start it".into()),
        Err(_) => Err("macOS took too long to start it".into()),
    }
}
