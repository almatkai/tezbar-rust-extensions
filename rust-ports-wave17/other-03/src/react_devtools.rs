//! React DevTools: opens the standalone app of the npm package `react-devtools`.
//!
//! The command of that package only starts its Electron with its `app.js`. Doing the same here
//! leaves no hidden Node process behind that would live as long as the window.
use serde_json::Value;
use std::path::{Component, Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const NAME: &str = "react-devtools";
const INSTALL: &str = "Install it in a terminal with: npm install -g react-devtools";

/// Where package managers keep packages that were installed for all projects.
#[cfg(not(feature = "fixture-network"))]
fn usual_folders() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    let mut folders = vec![home.join(".bun/install/global/node_modules")];
    if cfg!(windows) {
        folders.extend(dirs::data_dir().map(|roaming| roaming.join("npm/node_modules")));
        if let Some(local) = dirs::data_local_dir() {
            folders.push(local.join("Yarn/Data/global/node_modules"));
            folders.push(local.join("Volta/tools/image/packages").join(NAME).join("node_modules"));
            folders.extend(children(&local.join("pnpm/global")).map(|version| version.join("node_modules")));
        }
        return folders;
    }
    folders.extend(["/usr/local/lib/node_modules", "/opt/homebrew/lib/node_modules"].map(PathBuf::from));
    folders.extend([".npm-global/lib/node_modules", ".config/yarn/global/node_modules"].map(|path| home.join(path)));
    folders.push(home.join(".volta/tools/image/packages").join(NAME).join("lib/node_modules"));
    folders.extend(children(&home.join("Library/pnpm/global")).map(|version| version.join("node_modules")));
    folders.extend(children(&home.join(".nvm/versions/node")).map(|version| version.join("lib/node_modules")));
    folders.extend(children(&home.join(".local/share/fnm/node-versions")).map(|version| version.join("installation/lib/node_modules")));
    folders
}

#[cfg(not(feature = "fixture-network"))]
fn children(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().take(200).map(|entry| entry.path()).collect();
    // Newer versions first.
    found.sort();
    found.into_iter().rev()
}

/// Test builds only look where the test says, never at the programs of this computer.
#[cfg(feature = "fixture-network")]
fn usual_folders() -> Vec<PathBuf> {
    vec![]
}

/// The folders that may hold the package, those of the `PATH` first.
fn candidates(path: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let mut found = vec![];
    for folder in path.iter().flat_map(std::env::split_paths).filter(|folder| folder.is_absolute()) {
        // On macOS the command is a link into the package.
        if let Some(target) = std::fs::canonicalize(folder.join(NAME)).ok().and_then(|file| file.parent().map(Path::to_owned)) {
            found.push(target);
        }
        found.push(folder.join("node_modules").join(NAME));
        if let Some(above) = folder.parent() {
            found.push(above.join("lib/node_modules").join(NAME));
            // A folder like node_modules/.bin lies beside the packages.
            found.push(above.join(NAME));
        }
    }
    found.extend(usual_folders().into_iter().map(|folder| folder.join(NAME)));
    found
}

fn small_file(path: &Path) -> Option<String> {
    let size = std::fs::metadata(path).ok().filter(|meta| meta.is_file())?.len();
    if size > 1_000_000 { None } else { std::fs::read_to_string(path).ok() }
}

/// The real folder of the package, when it is one.
fn package(folder: &Path) -> Option<PathBuf> {
    let about: Value = serde_json::from_str(&small_file(&folder.join("package.json"))?).ok()?;
    let real = std::fs::canonicalize(folder).ok()?;
    (about["name"] == NAME && real.join("app.js").is_file()).then_some(real)
}

/// The Electron that belongs to the package, by the rules by which Node looks for packages.
fn electron(package: &Path) -> Option<PathBuf> {
    let folders = package.ancestors().map(|folder| folder.join("node_modules/electron"));
    for folder in folders {
        // Electron writes the name of its program into this file when it is installed.
        let Some(name) = small_file(&folder.join("path.txt")) else { continue };
        let name = PathBuf::from(name.trim());
        let inside = name.components().all(|part| matches!(part, Component::Normal(_))) && !name.as_os_str().is_empty();
        let program = folder.join("dist").join(name);
        if inside && program.is_file() {
            return Some(program);
        }
    }
    None
}

/// Windows programs do not understand the long form of a path that `canonicalize` gives.
fn plain(path: &Path) -> String {
    let path = path.to_string_lossy().into_owned();
    match path.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => path.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(path),
    }
}

/// The program and the `app.js` that it should open.
fn find(path: Option<std::ffi::OsString>) -> Result<(PathBuf, PathBuf), String> {
    let packages: Vec<PathBuf> = candidates(path).iter().filter_map(|folder| package(folder)).collect();
    if packages.is_empty() {
        return Err(format!("React DevTools is not installed. {INSTALL}"));
    }
    let found = packages.into_iter().find_map(|package| Some((electron(&package)?, package.join("app.js"))));
    found.ok_or_else(|| format!("React DevTools is installed without its Electron, so it cannot start. {INSTALL}"))
}

#[cfg(windows)]
async fn start(ctx: &ExtensionContext, program: &Path, script: &Path) -> Result<(), String> {
    let reply = ctx.host("host.shell.openWithApp", serde_json::json!({"path": plain(script), "appPath": plain(program)})).await?;
    tezbar_port_kit::ui::checked(reply, "Windows could not start React DevTools").map(|_| ())
}

#[cfg(not(windows))]
async fn start(_: &ExtensionContext, program: &Path, script: &Path) -> Result<(), String> {
    let bundle = program.ancestors().find(|folder| folder.extension().is_some_and(|end| end == "app"));
    let bundle = bundle.ok_or("The Electron of React DevTools is not a Mac app. Install React DevTools again.")?;
    let mut open = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/open"));
    // -n: another app may be running on the same Electron.
    open.arg("-n").arg("-a").arg(plain(bundle)).arg("--args").arg(plain(script));
    open.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true);
    let done = tokio::time::timeout(std::time::Duration::from_secs(15), open.status()).await;
    match done {
        Ok(Ok(status)) if status.success() => Ok(()),
        _ => Err("macOS could not start React DevTools".into()),
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, _: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (program, script) = tokio::task::spawn_blocking(|| find(std::env::var_os("PATH"))).await.map_err(|_| "The search was interrupted")??;
    start(ctx, &program, &script).await?;
    Ok(sdk::no_view("React DevTools opened"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn the_package_and_its_electron_are_found() {
        let place = tempfile::tempdir().unwrap();
        let bin = place.path().join("путь 📦");
        let modules = bin.join("node_modules");
        let search = || find(Some(std::env::join_paths([&bin]).unwrap()));
        assert!(search().unwrap_err().contains("not installed"));
        put(&modules.join("react-devtools/package.json"), r#"{"name": "react-devtools"}"#);
        assert!(search().unwrap_err().contains("not installed"));
        put(&modules.join("react-devtools/app.js"), "");
        assert!(search().unwrap_err().contains("without its Electron"));
        put(&modules.join("electron/path.txt"), "../../evil");
        put(&modules.join("electron/dist/electron.bin"), "");
        put(&bin.join("evil"), "");
        assert!(search().unwrap_err().contains("without its Electron"));
        put(&modules.join("electron/path.txt"), "electron.bin\n");
        let (program, script) = search().unwrap();
        assert!(program.ends_with("electron/dist/electron.bin") && script.ends_with("react-devtools/app.js"));
        // An Electron inside the package wins.
        put(&modules.join("react-devtools/node_modules/electron/path.txt"), "own");
        put(&modules.join("react-devtools/node_modules/electron/dist/own"), "");
        assert!(search().unwrap().0.ends_with("dist/own"));
    }

    #[test]
    fn long_paths_become_plain() {
        assert_eq!(plain(Path::new(r"\\?\C:\a b\x")), r"C:\a b\x");
        assert_eq!(plain(Path::new(r"\\?\UNC\nas\x")), r"\\nas\x");
        assert_eq!(plain(Path::new("/usr/x")), "/usr/x");
    }

    #[test]
    fn other_packages_do_not_count() {
        assert!(find(None).is_err());
        let place = tempfile::tempdir().unwrap();
        put(&place.path().join("react-devtools/package.json"), r#"{"name": "other"}"#);
        put(&place.path().join("react-devtools/app.js"), "");
        assert_eq!(package(&place.path().join("react-devtools")), None);
        put(&place.path().join("react-devtools/package.json"), "{");
        assert_eq!(package(&place.path().join("react-devtools")), None);
    }
}
