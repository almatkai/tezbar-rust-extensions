//! New projects: a folder of its own, filled by the chosen package manager, opened in the chosen
//! editor. Everything that can be checked is checked before anything is made, and nothing is ever
//! made inside a folder that already exists.
use crate::{files, kit::{self, text, Fault}, places, process::{Job, Trouble}};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// For all steps together. The commands of the manifest allow a little more.
const SECONDS: u64 = 270;
const STORE: &str = "vite";
/// The templates that `create-vite` still has.
const TEMPLATES: [&str; 15] = [
    "vanilla", "vanilla-ts", "react", "react-ts", "vue", "vue-ts", "svelte", "svelte-ts", "lit", "lit-ts", "preact-ts", "solid", "solid-ts", "qwik", "qwik-ts",
];

fn valid_name(name: &str) -> bool {
    let mut letters = name.chars();
    let start = letters.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    // Windows keeps these names for devices.
    let upper = name.to_ascii_uppercase();
    let device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (upper.len() == 4 && (upper.starts_with("COM") || upper.starts_with("LPT")) && upper.ends_with(|c: char| c.is_ascii_digit()));
    start && name.len() <= 100 && !(cfg!(windows) && device) && letters.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// What the package manager has to do, one list of arguments per step, and whether it works in the
/// folder above the project.
fn steps(manager: &str, name: &str, kind: &Kind) -> (Vec<Vec<String>>, bool) {
    let list = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
    match kind {
        Kind::Empty => (vec![], false),
        Kind::Vite(template) => {
            // npm keeps options for itself unless they come after "--".
            let between: &[&str] = if manager == "npm" { &["--"] } else { &[] };
            (vec![list(&[&["create", "vite", name], between, &["--template", template]].concat())], true)
        }
        Kind::Node { typescript, eslint } => {
            let add = if manager == "npm" { "install" } else { "add" };
            let mut all = vec![list(&["init", "-y"])];
            if *typescript {
                // The rules for TypeScript do not work with version 7 yet.
                all.push(list(&[add, if *eslint { "typescript@~6.0.0" } else { "typescript" }, "-D"]));
            }
            if *eslint {
                let mut packages = vec![add, "eslint", "@eslint/js"];
                if *typescript {
                    packages.push("typescript-eslint");
                }
                packages.push("-D");
                all.push(list(&packages));
            }
            (all, false)
        }
    }
}

/// The settings of ESLint in the form that version 9 and later read.
fn eslint_config(typescript: bool) -> String {
    let mut lines = vec!["import js from \"@eslint/js\";", "import { defineConfig } from \"eslint/config\";"];
    if typescript {
        lines.push("import tseslint from \"typescript-eslint\";");
    }
    lines.extend(["", "export default defineConfig({"]);
    lines.push(if typescript { "  files: [\"**/*.{js,cjs,mjs,jsx,ts,cts,mts,tsx}\"]," } else { "  files: [\"**/*.{js,cjs,mjs,jsx}\"]," });
    lines.push(if typescript { "  extends: [js.configs.recommended, tseslint.configs.recommended]," } else { "  extends: [js.configs.recommended]," });
    lines.extend(["});", ""]);
    lines.join("\n")
}

enum Kind {
    Empty,
    Node { typescript: bool, eslint: bool },
    Vite(String),
}

/// The program file of the chosen editor. The setting holds a name or a path.
async fn editor(ctx: &ExtensionContext, chosen: &Value) -> Result<String, Fault> {
    let typed = chosen.as_str().unwrap_or_default().trim();
    let (path, name) = if typed.contains(['/', '\\']) { (typed, "") } else { (text(chosen, "path"), typed) };
    let name = if name.is_empty() { text(chosen, "name").trim() } else { name };
    if path.starts_with("shell:AppsFolder\\") || (Path::new(path).is_absolute() && Path::new(path).exists()) {
        return Ok(path.to_owned());
    }
    let missing = |why: String| Fault::titled("No Editor", format!("{why} Choose your editor in the settings of this command."));
    if path.is_empty() && name.is_empty() {
        return Err(missing("No editor is chosen.".into()));
    }
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let same = |app: &&Value| text(app, "name").eq_ignore_ascii_case(name) && !text(app, "path").is_empty();
    // An entry of the Microsoft Store has no file to hand a folder to, so ordinary ones come first.
    let found = kit::array(&apps).iter().filter(same).min_by_key(|app| text(app, "path").starts_with("shell:"));
    let known = ui::clean_line(if name.is_empty() { path } else { name }, 200);
    found.map(|app| text(app, "path").to_owned()).ok_or_else(|| missing(format!("{known} was not found.")))
}

async fn open(ctx: &ExtensionContext, folder: &Path, app: &str) -> Result<(), String> {
    let reply = ctx.host("host.shell.openWithApp", json!({"path": folder.display().to_string(), "appPath": app})).await?;
    ui::checked(reply, "The editor did not open").map(drop)
}

/// The template to use. "Last used" needs one to remember.
async fn template(ctx: &ExtensionContext, chosen: &str) -> Result<String, Fault> {
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let name = if chosen == "last-used" { text(&store, "template") } else { chosen };
    if name.is_empty() {
        return Err(Fault::titled("No Template Yet", "No Vite project was made here before. Choose a template."));
    }
    TEMPLATES.contains(&name).then(|| name.to_owned()).ok_or_else(|| Fault::titled("Unknown Template", format!("Vite has no template “{}” any more. Choose another one.", ui::clean_line(name, 60))))
}

/// Makes the folder. The folder for all projects may be new; that of the project has to be.
fn make(base: &Path, folder: &Path) -> Result<(), String> {
    std::fs::create_dir_all(base).map_err(|error| format!("{}: {error}", base.display()))?;
    std::fs::create_dir(folder).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => format!("{} already exists. Choose another name.", folder.display()),
        _ => format!("{}: {error}", folder.display()),
    })
}

async fn fill(manager: &Path, name: &str, folder: &Path, kind: &Kind) -> Result<(), String> {
    let short = manager.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (steps, above) = steps(&short.to_lowercase(), name, kind);
    let place = if above { folder.parent().unwrap_or(folder) } else { folder };
    let end = Instant::now() + Duration::from_secs(SECONDS);
    for step in steps {
        let left = end.saturating_duration_since(Instant::now()).as_secs().max(1);
        // npm asks before it fetches `create-vite`; nobody could answer.
        let job = Job::new(manager, &step, place).set("npm_config_yes", "true").seconds(left);
        let done = job.run().await.map_err(|trouble| match trouble {
            Trouble::Start(why) => why,
            Trouble::Late(_) => format!("{short} did not finish within {} minutes, so it was stopped.", SECONDS / 60),
        })?;
        if !done.success {
            return Err(format!("{short} {} failed: {}", step.first().map(String::as_str).unwrap_or_default(), done.reason()));
        }
    }
    if let Kind::Node { typescript, eslint: true } = kind {
        let (path, config) = (folder.join("eslint.config.mjs"), eslint_config(*typescript));
        tokio::fs::write(&path, config).await.map_err(|error| format!("{}: {error}", path.display()))?;
    }
    if matches!(kind, Kind::Vite(_)) && !folder.join("package.json").is_file() {
        return Err(format!("{short} reported success but wrote no project."));
    }
    Ok(())
}

async fn create(ctx: &ExtensionContext, command: &str, payload: &Value) -> Result<String, Fault> {
    let (preferences, arguments) = (&payload["preferences"], &payload["argumentValues"]);
    let name = text(arguments, "projectName").trim().to_owned();
    if !valid_name(&name) {
        return Err(Fault::titled("Invalid Project Name", "The name starts with a letter or _ and has only A-Z, a-z, 0-9, _ and -."));
    }
    let on = |name: &str| preferences[name] != false;
    let kind = match command {
        "project-empty" => Kind::Empty,
        "project-node" => Kind::Node { typescript: on("typescript"), eslint: on("eslint") },
        "project-react" => Kind::Vite(if on("typescript") { "react-ts" } else { "react" }.into()),
        "project-vue" => Kind::Vite(if on("typescript") { "vue-ts" } else { "vue" }.into()),
        _ => Kind::Vite(template(ctx, text(arguments, "template")).await?),
    };
    let base = files::expand(match text(preferences, "projectsLocation").trim() {
        "" => "~/projects",
        typed => typed,
    });
    if !base.is_absolute() {
        return Err(Fault::titled("No Projects Folder", "The projects location in the settings is not a full path."));
    }
    let manager = match (&kind, text(preferences, "pkgManager")) {
        (Kind::Empty, _) => None,
        (_, chosen) => {
            let chosen = if ["yarn", "pnpm", "bun"].contains(&chosen) { chosen } else { "npm" };
            let found = places::find(chosen);
            Some(found.ok_or_else(|| Fault::titled("Tool Missing", format!("{chosen} is not installed on this computer. Install it or choose another package manager in the settings.")))?)
        }
    };
    let app = editor(ctx, &preferences["editor"]).await?;
    let folder: PathBuf = base.join(&name);
    let place = folder.clone();
    kit::blocking(move || make(&base, &place)).await?.map_err(|why| Fault::titled("Project Not Created", why))?;
    let at = folder.display().to_string();
    let early = preferences["showEditorFirst"] == true && manager.is_some();
    if early {
        if let Err(why) = open(ctx, &folder, &app).await {
            // Only an empty folder goes away like this.
            let _ = std::fs::remove_dir(&folder);
            return Err(Fault::titled("Project Not Created", why));
        }
    }
    if let Some(manager) = manager {
        if let Err(why) = fill(&manager, &name, &folder, &kind).await {
            let rest = if std::fs::remove_dir(&folder).is_ok() { "Nothing was left behind.".to_owned() } else { format!("What was made so far is in {at}.") };
            return Err(Fault::titled("Project Not Finished", format!("{why} {rest}")));
        }
    }
    if let (Kind::Vite(template), "project-vite") = (&kind, command) {
        let template = template.clone();
        // Forgetting it only means that "Last used" keeps the one before.
        let _ = sdk::update_store(ctx, STORE, move |store| {
            store["template"] = json!(template);
            Ok(())
        })
        .await;
    }
    if !early {
        open(ctx, &folder, &app).await.map_err(|why| Fault::titled("The Project Is Ready, but Did Not Open", format!("{why}. It is in {at}")))?;
    }
    Ok(at)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    match create(ctx, command, payload).await {
        Ok(at) => Ok(sdk::no_view(&format!("Project created in {at}"))),
        Err(fault) => Err(format!("{}: {}", fault.title, fault.message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_folder_names() {
        assert!(["my_new-project2", "_x", "A"].iter().all(|name| valid_name(name)));
        for bad in ["", "2x", "-x", "a b", "a/b", "..", "проект", "a.b", "a;b"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert_eq!(valid_name("com1"), !cfg!(windows));
    }

    #[test]
    fn every_manager_gets_its_own_words() {
        let words = |manager: &str, kind: Kind| -> Vec<String> { steps(manager, "app", &kind).0.iter().map(|step| step.join(" ")).collect() };
        assert_eq!(words("npm", Kind::Vite("vue".into())), ["create vite app -- --template vue"]);
        assert_eq!(words("pnpm", Kind::Vite("vue-ts".into())), ["create vite app --template vue-ts"]);
        assert_eq!(words("npm", Kind::Node { typescript: true, eslint: true }), ["init -y", "install typescript@~6.0.0 -D", "install eslint @eslint/js typescript-eslint -D"]);
        assert_eq!(words("bun", Kind::Node { typescript: true, eslint: false }), ["init -y", "add typescript -D"]);
        assert_eq!(words("yarn", Kind::Node { typescript: false, eslint: true }), ["init -y", "add eslint @eslint/js -D"]);
        assert!(words("npm", Kind::Empty).is_empty());
        assert!(eslint_config(true).contains("tseslint.configs.recommended") && !eslint_config(false).contains("tseslint"));
    }

    #[test]
    fn a_project_never_lands_in_an_old_folder() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("Мои проекты").join("deep");
        assert!(make(&base, &base.join("a")).is_ok());
        assert!(make(&base, &base.join("a")).unwrap_err().contains("already exists"));
        std::fs::write(temp.path().join("file"), "").unwrap();
        assert!(make(&temp.path().join("file"), &temp.path().join("file").join("a")).is_err());
    }
}
