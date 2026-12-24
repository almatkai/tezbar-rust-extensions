mod cursor;
mod jetbrains;
#[cfg(windows)]
mod detached;
mod launch;
mod metadata;
mod ui;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::Mutex;

const MAX_PROJECTS: usize = 400;
const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const DISPOSE: &str = "extension:dispose-session";
const TRAY: &str = "recent-projects";
const STORE: &str = "project-list";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Editor {
    VsCode,
    Cursor,
    Zed,
    JetBrains,
}

impl Editor {
    fn title(self) -> &'static str {
        match self {
            Self::VsCode => "Search Project Manager",
            Self::Cursor | Self::Zed | Self::JetBrains => "Search Recent Projects",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Project {
    key: String,
    path: String,
    title: String,
    group: String,
    tags: Vec<String>,
    paths: Vec<String>,
    app: String,
    protocol: String,
    extra: String,
    timestamp: i64,
    favorite: bool,
}

impl Project {
    fn new(path: &str, title: String, group: &str) -> Self {
        Self {
            key: path.into(),
            path: path.into(),
            title,
            group: group.into(),
            tags: Vec::new(),
            paths: vec![path.into()],
            app: String::new(),
            protocol: String::new(),
            extra: String::new(),
            timestamp: 0,
            favorite: false,
        }
    }
}

struct Port {
    editor: Editor,
    tray: Mutex<Option<Tray>>,
}

struct Tray {
    projects: HashMap<String, Project>,
    prefs: Value,
}

pub async fn run(editor: Editor) -> Result<(), String> {
    tezbar_visible_replies::serve(Port {
        editor,
        tray: Mutex::new(None),
    })
    .await
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self.editor {
            Editor::VsCode => "com.tezbar.native.vscode-project-manager",
            Editor::Cursor => "com.tezbar.native.cursor-recent-projects",
            Editor::Zed => "com.tezbar.native.zed-recent-projects",
            Editor::JetBrains => "com.tezbar.native.jetbrains",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.editor {
            Editor::VsCode => &["search-project-manager-projects"],
            Editor::Cursor => &[
                "index",
                "open-with-cursor",
                "open-new-window",
                "extensions",
                "install-extension",
                "active-workspaces",
            ],
            Editor::Zed => &["open", "search", "open-new-window"],
            Editor::JetBrains => &["recent", "recentMenu"],
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if op == RUN {
                *state = json!({"prefs":payload["preferences"],"query":text(payload,"searchText"),"scope":"","actions":{}});
            }
            if op == DISPOSE {
                return Ok(sdk::unchanged());
            }
            if command == "recentMenu" {
                return self.menu(ctx, op, state).await;
            }
            match op {
                RUN | REFRESH => {
                    if op == RUN
                        && matches!(command, "open" | "open-with-cursor" | "open-new-window")
                    {
                        return self.no_view(ctx, command, &state["prefs"]).await;
                    }
                    if matches!(command, "open" | "open-with-cursor" | "open-new-window") {
                        return Ok(sdk::unchanged());
                    }
                    ui::render(ctx, self.editor, command, state, true).await
                }
                SEARCH => {
                    let query = text(payload, "searchText");
                    if query.len() > 4096 {
                        return Err("Search text is too long".into());
                    }
                    state["query"] = json!(query);
                    ui::render(ctx, self.editor, command, state, false).await
                }
                ACTION => self.action(ctx, command, state, payload).await,
                _ => Err("Unsupported editor command operation".into()),
            }
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        payload: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.editor != Editor::JetBrains || payload["resourceId"] != TRAY {
                return Err("Unknown tray action".into());
            }
            let id = text(payload, "actionId");
            let mut current = self.tray.lock().await;
            let tray = current
                .as_ref()
                .ok_or("Tray action is no longer available")?;
            match id {
                "toolbox" => {
                    let app = launch::app(ctx, self.editor, &tray.prefs).await?;
                    launch::open(ctx, &app).await?;
                }
                "remove" => {
                    launch::effect(ctx, "host.tray.remove", json!({"resourceId":TRAY})).await?;
                    *current = None;
                }
                _ => {
                    let project = tray
                        .projects
                        .get(id)
                        .ok_or("Tray action is no longer available")?;
                    launch::project(ctx, self.editor, project, &tray.prefs).await?;
                    if tray.prefs["frecencySorting"] != false {
                        update_store(ctx, "visit", &project.key).await?;
                    }
                }
            }
            Ok(sdk::unchanged())
        })
    }
}

impl Port {
    async fn menu(&self, ctx: &ExtensionContext, op: &str, state: &Value) -> CoreResult {
        if !matches!(op, RUN | REFRESH) {
            return Ok(sdk::unchanged());
        }
        let prefs = state["prefs"].clone();
        let mut projects = load_projects(self.editor, &prefs).await.unwrap_or_default();
        let stored = sdk::read_store(ctx, STORE).await?;
        arrange(self.editor, &prefs, &stored, &mut projects);
        let mut current = self.tray.lock().await;
        let mut trie = HashMap::new();
        let mut items = vec![json!({"id":"toolbox","title":"Open JetBrains Toolbox"})];
        let mut append = |title: &str, candidates: Vec<&Project>, limit: usize| {
            if candidates.is_empty() {
                return;
            }
            let id = ui::next_id();
            items.push(json!({"id":id,"title":title,"kind":"section"}));
            for project in candidates.into_iter().take(limit) {
                let id = ui::next_id();
                let title: String = project.title.chars().take(85).collect();
                items.push(json!({"id":id,"title":format!("Open {title}")}));
                trie.insert(id, project.clone());
            }
        };
        let pins = strings(&stored["pins"]);
        let favorite = |project: &&Project| project.favorite || pins.contains(&project.key);
        append("Favorites", projects.iter().filter(favorite).collect(), 24);
        append(
            "Recent",
            projects
                .iter()
                .filter(|project| !favorite(project))
                .collect(),
            10,
        );
        items.push(json!({"id":"search","title":"Search Recent Projects","commandName":"recent"}));
        items.push(json!({"id":"remove","title":"Remove Projects Menu"}));
        launch::effect(
            ctx, "host.tray.set",
            json!({"resourceId":TRAY,"title":"JetBrains Projects","icon":"resources/jb.png","items":items}),
        ).await?;
        *current = Some(Tray {
            prefs,
            projects: trie,
        });
        Ok(sdk::unchanged())
    }

    async fn no_view(&self, ctx: &ExtensionContext, command: &str, prefs: &Value) -> CoreResult {
        let app = launch::app(ctx, self.editor, prefs).await?;
        if command == "open-new-window" {
            let arg = if self.editor == Editor::Zed {
                "-n"
            } else {
                "--new-window"
            };
            launch::run_cli(self.editor, &app, prefs, &[arg.into()]).await?;
            return Ok(sdk::no_view("Opened a new editor window"));
        }
        let paths = launch::selected(ctx).await?;
        if self.editor == Editor::Zed && prefs["openInNewWindow"] == true {
            let args = std::iter::once("-n".into())
                .chain(paths)
                .collect::<Vec<_>>();
            launch::run_cli(self.editor, &app, prefs, &args).await?;
            return Ok(sdk::no_view("Opened selection in a new Zed window"));
        }
        let mut count = 0;
        let mut failure = None;
        for path in &paths {
            match launch::with_app(ctx, path, &app).await {
                Ok(_) => count += 1,
                Err(error) => failure = Some(error),
            }
        }
        if count == 0 {
            return Err(failure.unwrap_or_else(|| "Could not open the selected items".into()));
        }
        Ok(sdk::no_view(&format!(
            "Opened {count} of {} selected items",
            paths.len()
        )))
    }

    async fn action(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        state: &mut Value,
        payload: &Value,
    ) -> CoreResult {
        let route = state["actions"]
            .get(text(payload, "actionId"))
            .cloned()
            .ok_or("Action is no longer available")?;
        let value = text(&route, "value");
        let prefs = &state["prefs"];
        match text(&route, "kind") {
            "reload" => return ui::render(ctx, self.editor, command, state, true).await,
            "scope" => {
                let scope = text(&payload["formValues"], "value");
                if !state["scopes"]
                    .as_array()
                    .is_some_and(|values| values.iter().any(|item| item == scope))
                {
                    return Err("Unknown project filter".into());
                }
                state["scope"] = json!(scope);
                return ui::render(ctx, self.editor, command, state, false).await;
            }
            "open-url" => {
                launch::open(ctx, value).await?;
            }
            "copy" => {
                launch::effect(ctx, "host.clipboard.write", json!({"text":value})).await?;
            }
            "reveal" => {
                launch::effect(ctx, "host.shell.reveal", json!({"path":value})).await?;
            }
            "toolbox" | "cursor" => {
                let app = launch::app(ctx, self.editor, prefs).await?;
                launch::open(ctx, &app).await?;
            }
            "install" | "uninstall" => {
                if !cursor::extension_id(value) {
                    return Err("Invalid extension identifier".into());
                }
                let install = route["kind"] == "install";
                let verb = if install { "Install" } else { "Uninstall" };
                if !confirm(
                    ctx,
                    &format!("{verb} {value}?"),
                    "This changes the extensions installed in Cursor.",
                )
                .await?
                {
                    return Ok(sdk::unchanged());
                }
                let app = launch::app(ctx, self.editor, prefs).await?;
                let flag = if install {
                    "--install-extension"
                } else {
                    "--uninstall-extension"
                };
                launch::run_cli(self.editor, &app, prefs, &[flag.into(), value.into()]).await?;
                return ui::render(ctx, self.editor, command, state, true).await;
            }
            "restore" | "hide-all" => {
                if route["kind"] == "hide-all"
                    && !confirm(
                        ctx,
                        "Hide these recent projects?",
                        "This changes the recent-project list in Tezbar.",
                    )
                    .await?
                {
                    return Ok(sdk::unchanged());
                }
                let keys: Vec<String> =
                    serde_json::from_value(route["keys"].clone()).unwrap_or_default();
                sdk::update_store(ctx, STORE, move |data| {
                    data["hidden"] = if keys.is_empty() {
                        json!([])
                    } else {
                        let mut hidden = strings(&data["hidden"]);
                        hidden.extend(keys);
                        hidden.sort();
                        hidden.dedup();
                        hidden.truncate(1000);
                        json!(hidden)
                    };
                    Ok(())
                })
                .await?;
                return ui::render(ctx, self.editor, command, state, false).await;
            }
            kind @ ("pin" | "unpin" | "hide" | "up" | "down" | "reset") => {
                update_store(ctx, kind, value).await?;
                return ui::render(ctx, self.editor, command, state, false).await;
            }
            kind @ ("open" | "other" | "terminalApp" | "gitClientApp") => {
                let project: Project = serde_json::from_value(route["project"].clone())
                    .map_err(|_| "Project action expired")?;
                match kind {
                    "terminalApp" | "gitClientApp" => {
                        let app = launch::auxiliary(ctx, prefs, kind).await?;
                        launch::with_app(ctx, &project.path, &app).await?;
                    }
                    "other" => {
                        let mut prefs = prefs.clone();
                        if self.editor == Editor::Zed {
                            prefs["openInNewWindow"] = json!(prefs["openInNewWindow"] != true);
                        } else {
                            prefs["closeOtherWindows"] = json!(prefs["closeOtherWindows"] != true);
                        }
                        launch::project(ctx, self.editor, &project, &prefs).await?;
                    }
                    _ => launch::project(ctx, self.editor, &project, prefs).await?,
                }
                if self.editor == Editor::VsCode
                    || (self.editor == Editor::JetBrains && prefs["frecencySorting"] != false)
                {
                    update_store(ctx, "visit", &project.key).await?;
                }
            }
            _ => return Err("Unknown editor project action".into()),
        }
        Ok(sdk::unchanged())
    }
}

async fn confirm(ctx: &ExtensionContext, title: &str, message: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"title":title,"message":message}),
        )
        .await?;
    Ok(reply == true || reply["confirmed"] == true || reply["response"] == 1)
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

async fn update_store(ctx: &ExtensionContext, kind: &str, key: &str) -> Result<(), String> {
    let (kind, key) = (kind.to_owned(), key.to_owned());
    sdk::update_store(ctx, STORE, move |data| {
        let field = match kind.as_str() {
            "pin" | "unpin" | "up" | "down" => "pins",
            "hide" => "hidden",
            _ => "visits",
        };
        let mut entries = strings(&data[field]);
        let previous = entries.iter().position(|entry| entry == &key);
        if let Some(index) = previous {
            entries.remove(index);
        }
        let next = match kind.as_str() {
            "pin" | "visit" | "hide" => Some(0),
            "up" => previous.map(|i| i.saturating_sub(1)),
            "down" => previous.map(|i| (i + 1).min(entries.len())),
            _ => None,
        };
        if let Some(index) = next {
            entries.insert(index, key);
        }
        entries.truncate(1000);
        data[field] = json!(entries);
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn load_projects(editor: Editor, prefs: &Value) -> Result<Vec<Project>, String> {
    let prefs = prefs.clone();
    tokio::task::spawn_blocking(move || metadata::projects(editor, &prefs))
        .await
        .map_err(|_| "Editor metadata reader stopped unexpectedly".to_owned())?
}

fn arrange(editor: Editor, prefs: &Value, store: &Value, projects: &mut Vec<Project>) {
    let hidden = strings(&store["hidden"]);
    let pins = strings(&store["pins"]);
    let visits = strings(&store["visits"]);
    projects.retain(|project| !hidden.contains(&project.key));
    let order = editor == Editor::VsCode
        || (editor == Editor::JetBrains && prefs["frecencySorting"] != false);
    projects.sort_by_key(|project| {
        let pinned = pins.iter().position(|key| key == &project.key);
        let favorite = pinned.is_some() || project.favorite;
        let rank = order
            .then(|| visits.iter().position(|key| key == &project.key))
            .flatten();
        (
            !favorite,
            pinned.unwrap_or(usize::MAX),
            rank.unwrap_or(usize::MAX),
        )
    });
}

fn plain(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}

fn local_path(path: &str) -> bool {
    plain(path, 8192) && Path::new(path).is_absolute()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn label(given: &str, path: &str) -> String {
    if plain(given, 300) {
        return given.into();
    }
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .find(|name| !name.is_empty())
        .unwrap_or(path)
        .chars()
        .take(250)
        .collect()
}
