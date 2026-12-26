//! SCSS to CSS with the installed `sass`: once from a form, or for a list of kept pairs of files,
//! which can also be watched. A watcher belongs to the open command and ends with it.
use crate::{files, kit::{self, text, After, App, Fault, Page, Row, View}, places, process::{Job, Trouble}};
use serde_json::{json, Value};
use std::{collections::HashMap, path::{Path, PathBuf}, sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex, OnceLock}, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Notify;

const STORE: &str = "compile";
const USUAL: &str = "/opt/homebrew/bin/sass";
/// For one compilation, and for all of a list.
const SECONDS: u64 = 60;
const TOGETHER: Duration = Duration::from_secs(200);

// --- watchers ---------------------------------------------------------------------------------

#[derive(Default)]
struct Watch {
    stop: Notify,
    /// Why it ended by itself.
    ended: Mutex<Option<String>>,
}

type Watches = HashMap<String, Arc<Watch>>;

fn watches() -> std::sync::MutexGuard<'static, Watches> {
    static ALL: OnceLock<Mutex<Watches>> = OnceLock::new();
    kit::lock(ALL.get_or_init(Mutex::default))
}

/// Forgets a watcher that was stopped, also when Tezbar closes the command.
struct Forget(String, Arc<Watch>);

impl Drop for Forget {
    fn drop(&mut self) {
        let mut all = watches();
        if kit::lock(&self.1.ended).is_none() && all.get(&self.0).is_some_and(|known| Arc::ptr_eq(known, &self.1)) {
            all.remove(&self.0);
        }
    }
}

fn watched(key: &str) -> Option<Arc<Watch>> {
    watches().get(key).cloned()
}

fn running(key: &str) -> bool {
    watched(key).is_some_and(|watch| kit::lock(&watch.ended).is_none())
}

/// Ends a watcher and waits until its program is gone.
async fn stop(key: &str) {
    let Some(watch) = watched(key) else { return };
    if kit::lock(&watch.ended).is_some() {
        watches().remove(key);
        return;
    }
    watch.stop.notify_one();
    for _ in 0..100 {
        if watched(key).is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// --- files ------------------------------------------------------------------------------------

/// The file itself, or the usual one in a chosen folder.
fn inside(raw: &str, ending: &str) -> Option<PathBuf> {
    let path = files::expand(raw);
    if !path.is_absolute() {
        return None;
    }
    if path.is_dir() {
        return Some(path.join(format!("style.{ending}")));
    }
    path.extension().is_some_and(|found| found.eq_ignore_ascii_case(ending)).then_some(path)
}

/// ".../folder/file" for a path.
fn brief(path: &str) -> String {
    let path = Path::new(path);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match path.parent().and_then(Path::file_name) {
        Some(folder) => format!(".../{}/{name}", folder.to_string_lossy()),
        None => name.into_owned(),
    }
}

fn map_of(css: &Path) -> PathBuf {
    let mut name = css.as_os_str().to_owned();
    name.push(".map");
    name.into()
}

fn arguments(config: &Value, watch: bool) -> Vec<String> {
    let mut all = vec![];
    if watch {
        all.push("--watch".to_owned());
    }
    all.push(format!("--style={}", if config["outputStyle"] == "compressed" { "compressed" } else { "expanded" }));
    match text(config, "sourceMap") {
        "none" => all.push("--no-source-map".into()),
        "inline" => all.push("--embed-source-map".into()),
        _ => {}
    }
    all.extend(["scssPath", "cssPath"].map(|name| text(config, name).to_owned()));
    all
}

fn same(a: &Value, b: &Value) -> bool {
    a["scssPath"] == b["scssPath"] && a["cssPath"] == b["cssPath"]
}

// --- store ------------------------------------------------------------------------------------

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Value) + Send + 'static) -> Result<(), Fault> {
    let saved = sdk::update_store(ctx, STORE, move |store| {
        edit(store);
        Ok(())
    });
    saved.await.map(drop).map_err(|error| Fault::titled("Configuration Not Saved", error))
}

fn configs(store: &Value) -> Vec<Value> {
    kit::array(&store["configs"]).iter().filter(|one| !text(one, "scssPath").is_empty() && !text(one, "cssPath").is_empty()).cloned().collect()
}

// --- the extension ----------------------------------------------------------------------------

struct Scss {
    quick: bool,
    compiler: String,
    delete: String,
}

impl Scss {
    fn program(&self) -> Result<PathBuf, Fault> {
        let typed = self.compiler.trim();
        let own = if typed.contains(['/', '\\']) { places::runnable(&files::expand(typed)) } else { places::find(if typed.is_empty() { "sass" } else { typed }) };
        let found = own.or_else(|| (typed == USUAL).then(|| places::find("sass")).flatten());
        found.ok_or_else(|| {
            let link = ("How to Install Sass", "https://sass-lang.com/install/");
            Fault::setup("Sass Not Found", "Install the program sass, for example with “npm install -g sass”, or enter its full path in the settings.", Some(link))
        })
    }

    /// The files that go away before `css` is written. Nothing else is ever deleted.
    fn doomed(&self, css: &Path) -> Vec<PathBuf> {
        let mut all = vec![];
        if self.delete != "no-delete" {
            all.push(css.to_owned());
        }
        if self.delete == "delete-css-sourcemap" {
            all.push(map_of(css));
        }
        all.retain(|path| std::fs::symlink_metadata(path).is_ok_and(|about| !about.is_dir()));
        all
    }

    /// Checks everything, asks once about a file that was there before, and clears the way.
    /// `None` when the user said no.
    async fn prepare(&self, ctx: &ExtensionContext, config: &Value) -> Result<Option<PathBuf>, Fault> {
        let program = self.program()?;
        let (scss, css) = (PathBuf::from(text(config, "scssPath")), PathBuf::from(text(config, "cssPath")));
        if !scss.is_file() {
            return Err(Fault::titled("SCSS File not Found", scss.display().to_string()));
        }
        if css.is_dir() || !css.parent().is_some_and(Path::is_dir) {
            return Err(Fault::titled("No Place for the CSS File", css.display().to_string()));
        }
        let doomed = self.doomed(&css);
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let ours = kit::strings(&store["written"]).contains(&css.display().to_string());
        if css.exists() && !ours {
            let list: Vec<String> = doomed.iter().map(|path| path.display().to_string()).collect();
            let first = if list.is_empty() { format!("{} is overwritten.", css.display()) } else { format!("Deleted before compiling, as set in the settings:\n{}", list.join("\n")) };
            if !kit::confirm(ctx, "Replace This CSS File?", &format!("{first}\n\nThis is asked only once for each file."), "Replace").await? {
                return Ok(None);
            }
        }
        for path in doomed {
            tokio::fs::remove_file(&path).await.map_err(|error| Fault::titled("Old File Not Deleted", format!("{}: {error}", path.display())))?;
        }
        let name = css.display().to_string();
        change(ctx, move |store| {
            let mut all = kit::strings(&store["written"]);
            all.retain(|known| *known != name);
            all.push(name);
            let extra = all.len().saturating_sub(500);
            store["written"] = json!(&all[extra..]);
        })
        .await?;
        Ok(Some(program))
    }

    /// Whether it was compiled; `false` when the user said no.
    async fn compile(&self, ctx: &ExtensionContext, config: &Value) -> Result<bool, Fault> {
        let Some(program) = self.prepare(ctx, config).await? else { return Ok(false) };
        let folder = Path::new(text(config, "scssPath")).parent().unwrap_or(Path::new("")).to_owned();
        let done = Job::new(&program, &arguments(config, false), &folder).seconds(SECONDS).run().await?;
        if !done.success {
            return Err(Fault::titled("Compile Failed", done.reason()));
        }
        Ok(true)
    }

    /// Starts a watcher and looks for a second whether it stays.
    async fn watch(&self, ctx: &ExtensionContext, key: &str, config: &Value) -> Result<bool, Fault> {
        if running(key) {
            return Ok(true);
        }
        let Some(program) = self.prepare(ctx, config).await? else { return Ok(false) };
        let folder = Path::new(text(config, "scssPath")).parent().unwrap_or(Path::new("")).to_owned();
        // It ends when its input does, so that is kept open. The time limit is only a formality.
        let job = Job::new(&program, &arguments(config, true), &folder).hold().seconds(365 * 86_400);
        let watch = Arc::new(Watch::default());
        watches().insert(key.to_owned(), watch.clone());
        let (own, inner) = (ctx.clone(), watch.clone());
        let forget = Forget(key.to_owned(), watch.clone());
        let started = ctx.spawn(async move {
            let forget = forget;
            let ended = tokio::select! {
                biased;
                _ = inner.stop.notified() => return,
                ended = job.run() => ended,
            };
            *kit::lock(&inner.ended) = Some(match ended {
                Ok(output) => output.reason(),
                Err(Trouble::Start(why)) => why,
                Err(Trouble::Late(_)) => "It ran for too long.".into(),
            });
            drop(forget);
            let _ = own.invalidate();
        });
        started.map_err(|error| Fault::titled("Watch Not Started", error))?;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let ended = kit::lock(&watch.ended).clone();
            if let Some(why) = ended {
                watches().remove(key);
                return Err(Fault::titled("Watch Ended at Once", why));
            }
        }
        Ok(true)
    }

    fn key(screen: &Value, config: &Value) -> String {
        format!("{}\n{}\n{}", screen["run"], text(config, "scssPath"), text(config, "cssPath"))
    }

    /// The form's values as a configuration.
    fn read(payload: &Value, screen: &mut Value) -> Result<Value, Fault> {
        let mut errors = vec![];
        let mut path = |id: &'static str, ending: &str, missing: &str| {
            let chosen = kit::chosen(payload, id).into_iter().next().unwrap_or_default();
            let found = inside(&chosen, ending);
            if found.is_none() {
                errors.push((id, if chosen.is_empty() { missing.to_owned() } else { format!("Choose a file that ends in .{ending}, or a folder") }));
            }
            found.unwrap_or_default().display().to_string()
        };
        let (scss, css) = (path("scssPath", "scss", "SCSS Path is Required"), path("cssPath", "css", "CSS Path is Required"));
        if !scss.is_empty() && !Path::new(&scss).is_file() {
            errors.push(("scssPath", "There is no such SCSS file".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        Ok(json!({"scssPath": scss, "cssPath": css, "outputStyle": kit::given(payload, "outputStyle"), "sourceMap": kit::given(payload, "sourceMap")}))
    }

    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let config = Self::read(payload, screen)?;
        let (old, new) = (screen["before"].clone(), config.clone());
        let store = sdk::read_store(ctx, STORE).await?;
        let known = configs(&store).iter().any(|one| same(one, &config) && !same(one, &old));
        change(ctx, move |store| {
            let mut all = configs(store);
            all.retain(|one| !same(one, &new) && !same(one, &old));
            all.push(new);
            store["configs"] = json!(all);
        })
        .await?;
        let key = Self::key(screen, &config);
        // A watcher with the settings of before would go on with them.
        stop(&key).await;
        if kit::given(payload, "watchCompile") == "true" {
            if let Err(fault) = self.watch(ctx, &key, &config).await {
                return kit::done("Configuration Saved, but Not Watched", fault.message);
            }
        }
        kit::done(if known { "Configuration Saved (updated existing config)" } else { "Configuration Saved" }, "")
    }

    async fn remove(&self, ctx: &ExtensionContext, screen: &Value, config: Value) -> Result<(), Fault> {
        stop(&Self::key(screen, &config)).await;
        change(ctx, move |store| {
            let mut all = configs(store);
            all.retain(|one| !same(one, &config));
            store["configs"] = json!(all);
        })
        .await
    }

    /// Whether the SCSS file is there. Otherwise the configuration can be removed.
    async fn present(&self, ctx: &ExtensionContext, screen: &Value, config: &Value) -> Result<bool, Fault> {
        if Path::new(text(config, "scssPath")).is_file() {
            return Ok(true);
        }
        let question = format!("{}\n\nDo you wish to delete this config?", text(config, "scssPath"));
        if kit::confirm(ctx, "SCSS File not Found", &question, "Delete Config").await? {
            self.remove(ctx, screen, config.clone()).await?;
        }
        Ok(false)
    }

    async fn all(&self, ctx: &ExtensionContext, screen: &Value) -> Result<After, Fault> {
        let (began, mut done, mut failed) = (Instant::now(), 0, vec![]);
        let all = kit::array(&screen["configs"]);
        for config in all {
            let name = brief(text(config, "scssPath"));
            if began.elapsed() > TOGETHER {
                failed.push(format!("{name}: no time left"));
                continue;
            }
            match self.compile(ctx, config).await {
                Ok(true) => done += 1,
                Ok(false) => failed.push(format!("{name}: skipped")),
                Err(fault) => failed.push(format!("{name}: {}", fault.message)),
            }
        }
        if failed.is_empty() {
            return kit::said("All Compiled", kit::plural(done, "file"));
        }
        Err(Fault::titled("Compile Failed", format!("{} of {} files are not compiled. {}", failed.len(), all.len(), ui::bounded(&failed.join(" · "), 1500))))
    }

    /// Opens or shows one file of a pair.
    async fn file(&self, ctx: &ExtensionContext, verb: &str, data: &Value, screen: &Value) -> Result<After, Fault> {
        let config = &data["config"];
        if !self.present(ctx, screen, config).await? {
            return Ok(After::Reload);
        }
        let path = text(config, text(data, "file")).to_owned();
        if !Path::new(&path).is_file() && (!kit::confirm(ctx, "CSS File not Found", "Do you wish to compile first?", "Compile").await? || !self.compile(ctx, config).await?) {
            return Ok(After::Stay);
        }
        let reply = if verb == "show" { ctx.host("host.shell.reveal", json!({"path": path})).await? } else { sdk::open(ctx, &path).await? };
        ui::checked(reply, "Tezbar could not open the file")?;
        Ok(After::Stay)
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let config = &screen["config"];
        let value = |name: &str, usual: &str| json!(Some(text(config, name)).filter(|value| !value.is_empty()).unwrap_or(usual));
        let path = |name: &str| if text(config, name).is_empty() { json!([]) } else { json!([config[name]]) };
        let picker = |info: &str| json!({"allowMultipleSelection": false, "canChooseDirectories": true, "canChooseFiles": true, "info": info});
        let mut fields = vec![
            kit::field("FilePicker", "scssPath", "Source (SCSS)", screen, path("scssPath"), picker("In a folder, style.scss is the source.")),
            kit::field("FilePicker", "cssPath", "Target (CSS)", screen, path("cssPath"), picker("In a folder, style.css is written.")),
        ];
        if !self.quick {
            let options = json!([["false", "No-Watch (default)"], ["true", "Watch"]]);
            fields.push(kit::field("Dropdown", "watchCompile", "Watch Changes", screen, json!("false"), json!({"options": options, "info": "Compiles again after every change, as long as this command is open."})));
        }
        let styles = json!([["expanded", "Expanded (default)"], ["compressed", "Compressed"]]);
        fields.push(kit::field("Dropdown", "outputStyle", "Output Style", screen, value("outputStyle", "expanded"), json!({"options": styles, "info": "Compressed leaves out spaces, line ends and comments."})));
        let maps = json!([["file", "File"], ["inline", "Inline"], ["auto", "Auto (default)"], ["none", "None"]]);
        fields.push(kit::field("Dropdown", "sourceMap", "Source Map Type", screen, value("sourceMap", "auto"), json!({"options": maps, "info": "Leads the developer tools of a browser from the CSS back to the SCSS."})));
        fields.push(kit::describe("Before Compile", match self.delete.as_str() {
            "no-delete" => "Nothing is deleted. The CSS file is overwritten.",
            "delete-css" => "The old target CSS file is deleted, nothing else.",
            _ => "The old target CSS file and the .css.map file beside it are deleted, nothing else.",
        }));
        let mut actions = vec![];
        if self.quick {
            actions.push(view.submit("Compile and Save", "quick", Value::Null));
            actions.push(view.submit("Save Current Config", "keep", Value::Null));
            kit::key(view, &["cmd"], "s");
            actions.push(view.action("Reset to Default Config", "reset", Value::Null));
            kit::key(view, &["cmd"], "r");
        } else {
            actions.push(view.submit("Save Configuration", "save", Value::Null));
            kit::key(view, &["cmd"], "s");
        }
        Page::new("Compile SCSS to CSS", kit::form(fields, actions))
    }

    fn row(&self, screen: &Value, view: &mut View, config: &Value) -> Value {
        let key = Self::key(screen, config);
        let (on, ended) = (running(&key), watched(&key).and_then(|watch| kit::lock(&watch.ended).clone()));
        let form = |before: &Value, config: &Value| json!({"kind": "form", "run": screen["run"], "before": before, "config": config});
        let mut actions = vec![view.action("Compile", "compile", config.clone())];
        actions.push(if on { view.action("Stop Watch", "stop", config.clone()) } else { view.action("Watch", "watch", config.clone()) });
        actions.push(view.action("Compile All", "all", Value::Null));
        kit::key(view, &["shift"], "enter");
        actions.push(view.action("Add Configuration", "push", form(&Value::Null, &Value::Null)));
        kit::key(view, &["cmd"], "n");
        actions.push(view.action("Edit Configuration", "edit", form(config, config)));
        kit::key(view, &["cmd"], "e");
        actions.push(view.action("Duplicate Configuration", "push", form(&Value::Null, config)));
        kit::key(view, &["cmd"], "d");
        actions.push(kit::danger(view, "Remove Configuration", "remove", config.clone()));
        kit::key(view, &["ctrl"], "x");
        actions.push(kit::danger(view, "Remove All Configuration", "clear", Value::Null));
        kit::key(view, &["ctrl", "shift"], "x");
        let folder = if cfg!(windows) { "Explorer" } else { "Finder" };
        for (title, verb, file) in [("Open SCSS File".to_owned(), "file", "scssPath"), ("Open CSS File".to_owned(), "file", "cssPath"), (format!("Reveal SCSS in {folder}"), "show", "scssPath"), (format!("Reveal CSS in {folder}"), "show", "cssPath")] {
            actions.push(view.action(&title, verb, json!({"config": config, "file": file})));
        }
        let mut accessories = vec![];
        if let Some(why) = ended {
            accessories.push(kit::tag(format!("Watch ended: {}", ui::bounded(&why, 200)), "red"));
        }
        if config["outputStyle"] == "compressed" {
            accessories.push(kit::tag("Minified", "secondaryText"));
        }
        let (scss, css) = (text(config, "scssPath"), text(config, "cssPath"));
        let icon = if on { kit::icon("raycast-checkmark", "green") } else { kit::icon("raycast-circle", "secondaryText") };
        Row { id: &format!("{scss}\n{css}"), title: &format!("[SCSS] {}", brief(scss)), subtitle: &format!("[CSS] {}", brief(css)), icon, accessories, actions }.build()
    }
}

impl App for Scss {
    fn home(&self, _: &Value) -> Value {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if self.quick {
            return json!({"kind": "form"});
        }
        kit::listing("list", json!({"live": true, "run": NEXT.fetch_add(1, Ordering::Relaxed)}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.quick {
            screen["config"] = sdk::read_store(ctx, STORE).await?["last"].clone();
        } else if screen["kind"] == "list" {
            screen["configs"] = json!(configs(&sdk::read_store(ctx, STORE).await?));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "list" => {
                let words = |config: &&Value| format!("{} {}", text(config, "scssPath"), text(config, "cssPath"));
                let (rows, hidden) = kit::window(screen, kit::array(&screen["configs"]).iter(), words);
                let mut children: Vec<Value> = rows.into_iter().map(|config| self.row(screen, view, config)).collect();
                if children.is_empty() {
                    let new = view.action("New Compile Configuration", "push", json!({"kind": "form", "run": screen["run"]}));
                    kit::key(view, &["cmd"], "n");
                    children.push(kit::nothing(screen, "No Configurations Yet", "Add the first pair of files to compile or watch.", &[new]));
                }
                Page::new("Convert SCSS to CSS", kit::searchable(screen, "Search by filename or directory", hidden, children))
            }
            "reset" => kit::finished_page("Configuration Reset", "The form starts with the default configuration again.", "Back to the Form", view, |_| vec![]),
            _ => self.form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "quick" | "keep" => {
                let config = Self::read(payload, screen)?;
                if verb == "quick" && !self.compile(ctx, &config).await? {
                    return Ok(After::Stay);
                }
                let at = text(&config, "cssPath").to_owned();
                change(ctx, move |store| store["last"] = config).await?;
                if verb == "quick" { kit::said("File has been Compiled", at) } else { kit::said("Configuration Saved", "") }
            }
            "reset" => {
                change(ctx, |store| store["last"] = Value::Null).await?;
                *screen = json!({"kind": "reset"});
                Ok(After::Redraw)
            }
            "restart" => {
                *screen = self.home(payload);
                Ok(After::Reload)
            }
            "save" => self.save(ctx, payload, screen).await,
            "compile" => {
                if !self.present(ctx, screen, &data).await? {
                    return Ok(After::Reload);
                }
                if !self.compile(ctx, &data).await? {
                    return Ok(After::Stay);
                }
                kit::said("Success", brief(text(&data, "cssPath")))
            }
            "watch" => {
                if !self.present(ctx, screen, &data).await? {
                    return Ok(After::Reload);
                }
                if !self.watch(ctx, &Self::key(screen, &data), &data).await? {
                    return Ok(After::Stay);
                }
                kit::said("Watched", "It ends when you close this command.")
            }
            "stop" => {
                stop(&Self::key(screen, &data)).await;
                kit::said("Stopped", "")
            }
            "all" => self.all(ctx, screen).await,
            "edit" => {
                let key = Self::key(screen, &data["before"]);
                if running(&key) {
                    if !kit::confirm(ctx, "Watching SCSS File", "Do you wish to pause the watch?", "Pause").await? {
                        return Ok(After::Stay);
                    }
                    stop(&key).await;
                }
                Ok(After::Push(data))
            }
            "remove" => {
                let question = format!("{} → {}\n\nOnly this entry is removed. Your files stay.", text(&data, "scssPath"), text(&data, "cssPath"));
                if !kit::confirm(ctx, "Remove This Configuration?", &question, "Remove").await? {
                    return Ok(After::Stay);
                }
                self.remove(ctx, screen, data).await?;
                kit::changed("Removed", "")
            }
            "clear" => {
                let all = kit::array(&screen["configs"]).to_vec();
                if !kit::confirm(ctx, "Remove All Configurations?", &format!("{} will be removed. Your files stay.", kit::plural(all.len(), "configuration")), "Remove All").await? {
                    return Ok(After::Stay);
                }
                for config in &all {
                    stop(&Self::key(screen, config)).await;
                }
                change(ctx, |store| store["configs"] = json!([])).await?;
                kit::changed("Removed All", "")
            }
            "file" | "show" => self.file(ctx, verb, &data, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Scss { quick: command == "cmd_quickCompile", compiler: text(preferences, "pref_compilerPath").to_owned(), delete: text(preferences, "pref_delBefCompile").to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chosen_output_is_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let css = temp.path().join("стиль.css");
        let scss = |delete: &str| Scss { quick: true, compiler: String::new(), delete: delete.into() };
        assert!(scss("delete-css-sourcemap").doomed(&css).is_empty());
        for name in ["стиль.css", "стиль.css.map", "other.css"] {
            std::fs::write(temp.path().join(name), "").unwrap();
        }
        assert!(scss("no-delete").doomed(&css).is_empty());
        assert_eq!(scss("delete-css").doomed(&css), [css.clone()]);
        assert_eq!(scss("delete-css-sourcemap").doomed(&css), [css.clone(), temp.path().join("стиль.css.map")]);
        assert!(scss("delete-css").doomed(temp.path()).is_empty());
    }

    #[test]
    fn folders_stand_for_their_style_file() {
        let temp = tempfile::tempdir().unwrap();
        let at = temp.path().display().to_string();
        assert_eq!(inside(&at, "scss"), Some(temp.path().join("style.scss")));
        assert_eq!(inside(&format!("{at}/A.SCSS"), "scss"), Some(temp.path().join("A.SCSS")));
        assert_eq!((inside(&format!("{at}/a.css"), "scss"), inside("a.scss", "scss"), inside("", "scss")), (None, None, None));
        assert_eq!((brief("/srv/web/a.css"), brief("a.css")), (".../web/a.css".into(), "a.css".into()));
    }

    #[test]
    fn sass_gets_separate_arguments() {
        let config = json!({"scssPath": "/srv/a b.scss", "cssPath": "/srv/a.css", "outputStyle": "compressed", "sourceMap": "none"});
        assert_eq!(arguments(&config, true), ["--watch", "--style=compressed", "--no-source-map", "/srv/a b.scss", "/srv/a.css"]);
        assert_eq!(arguments(&json!({"sourceMap": "auto", "outputStyle": "--x"}), false), ["--style=expanded", "", ""]);
    }
}
