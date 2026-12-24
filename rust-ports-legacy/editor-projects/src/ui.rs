use crate::{
    arrange, cursor, load_projects, local_path, plain, strings, text, Editor, Project, STORE,
};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const MAX_ROWS: usize = 100;

pub fn next_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("editor-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, kind: &str, value: &str) -> String {
        self.route(title, json!({"kind":kind,"value":value}))
    }

    fn route(&mut self, title: &str, route: Value) -> String {
        let id = next_id();
        self.routes.insert(id.clone(), route);
        self.actions
            .push(json!({"id":id,"kind":"Action","title":title}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = json!(self.routes);
        sdk::view(title, root, self.actions)
    }
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn props(placeholder: &str, query: &str) -> Value {
    json!({"searchBarPlaceholder":placeholder,"searchText":query,"filtering":false,"__hasServerSearch":true})
}

fn empty(kind: &str, title: &str, description: &str, actions: Vec<String>) -> Value {
    node(
        &format!("{kind}.EmptyView"),
        json!({"title":title,"description":description,"actionIds":actions}),
        vec![],
    )
}

fn entry(
    kind: &str,
    title: &str,
    subtitle: &str,
    actions: &[String],
    icon: Value,
    accessories: &[Value],
) -> Value {
    let id = next_id();
    node(
        &format!("{kind}.Item"),
        json!({
            "id":id,"title":title,"subtitle":subtitle,"actionIds":actions,
            "icon":icon,"content":icon,"accessories":accessories
        }),
        vec![],
    )
}

fn section(kind: &str, title: &str, rows: Vec<Value>) -> Value {
    node(&format!("{kind}.Section"), json!({"title":title}), rows)
}

pub async fn render(
    ctx: &ExtensionContext,
    editor: Editor,
    command: &str,
    state: &mut Value,
    reload: bool,
) -> CoreResult {
    match command {
        "active-workspaces" => return Ok(active(state)),
        "extensions" | "install-extension" => return extensions(command, state).await,
        _ => {}
    }
    let prefs = state["prefs"].clone();
    if reload {
        match load_projects(editor, &prefs).await {
            Ok(projects) => {
                state["projects"] = json!(projects);
                state["error"] = Value::Null;
            }
            Err(error) => {
                state["projects"] = json!([]);
                state["error"] = json!(error);
            }
        }
    }
    let store = sdk::read_store(ctx, STORE).await?;
    let projects: Vec<Project> =
        serde_json::from_value(state["projects"].clone()).unwrap_or_default();
    Ok(project_view(editor, state, &prefs, &store, projects))
}

fn active(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = vec![view.action("Open Cursor", "cursor", "")];
    let rows = vec![entry(
        "List",
        "Open Cursor",
        "See active workspaces in Cursor",
        &actions,
        json!("Window"),
        &[],
    )];
    view.finish(
        state,
        "Show Active Workspaces",
        node("List", json!({}), rows),
    )
}

fn error_row(kind: &str, message: &str, view: &mut View) -> Value {
    let action = view.action("Reload", "reload", "");
    entry(
        kind,
        "Reload",
        message,
        &[action],
        json!("ArrowClockwise"),
        &[],
    )
}

async fn extensions(command: &str, state: &mut Value) -> CoreResult {
    let installing = command == "install-extension";
    let title = if installing {
        "Install Extension"
    } else {
        "Show Installed Extensions"
    };
    let query = text(state, "query").trim().to_owned();
    let result = if installing && !query.is_empty() {
        cursor::search(&query).await
    } else if installing {
        Ok(Vec::new())
    } else {
        tokio::task::spawn_blocking(cursor::installed)
            .await
            .map_err(|_| "Cursor extension metadata reader stopped")?
    };
    let mut view = View::default();
    let mut rows = Vec::new();
    match result {
        Ok(found) => {
            for extension in found
                .into_iter()
                .filter(|entry| {
                    installing || matched(&query, &[&entry.title, &entry.id, &entry.description])
                })
                .take(MAX_ROWS)
            {
                let id = extension.id;
                let mut actions = Vec::new();
                if installing {
                    actions.push(view.action("Install in Cursor", "install", &id));
                } else {
                    actions.push(view.action("Open in Cursor", "open-url", &cursor::uri(&id)));
                }
                actions.push(view.action(
                    "Open Marketplace Listing",
                    "open-url",
                    &cursor::marketplace_details(&id),
                ));
                actions.push(view.action("Copy Extension ID", "copy", &id));
                if let Some(path) = extension.path {
                    actions.push(view.action("Reveal Extension Directory", "reveal", &path));
                }
                if !installing {
                    actions.push(view.action("Uninstall from Cursor", "uninstall", &id));
                }
                rows.push(entry(
                    "List",
                    &extension.title,
                    &extension.description,
                    &actions,
                    json!("Puzzle"),
                    &[],
                ));
            }
        }
        Err(error) => rows.push(error_row("List", &error, &mut view)),
    }
    if installing && !query.is_empty() {
        let action = view.action(
            "Search Marketplace in Browser",
            "open-url",
            &cursor::browser_search(&query),
        );
        rows.push(entry(
            "List",
            "Search Marketplace in Browser",
            "",
            &[action],
            json!("Globe"),
            &[],
        ));
        if cursor::extension_id(&query) {
            let action = view.action("Install by Extension ID", "install", &query);
            rows.push(entry(
                "List",
                "Install by Extension ID",
                &query,
                &[action],
                json!("Download"),
                &[],
            ));
        }
    }
    if rows.is_empty() {
        let message = if installing {
            "Enter a search term or extension ID"
        } else {
            "No installed extensions found"
        };
        rows.push(empty("List", message, "", vec![]));
    }
    Ok(view.finish(state, title, node("List", props(title, &query), rows)))
}

fn matched(query: &str, values: &[&str]) -> bool {
    let values: Vec<_> = values.iter().map(|v| v.to_lowercase()).collect();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| values.iter().any(|value| value.contains(word)))
}

fn fuzzy(query: &str, name: &str) -> bool {
    let lower = name.to_lowercase();
    let mut chars = lower.chars();
    query
        .to_lowercase()
        .chars()
        .all(|c| chars.any(|ch| ch == c))
}

fn git_branch(path: &str) -> Option<String> {
    let path = Path::new(path);
    let root = if path.is_dir() { path } else { path.parent()? };
    let git = root.ancestors().take(12).find_map(|dir| {
        let git = dir.join(".git");
        let meta = fs::symlink_metadata(&git).ok()?;
        if meta.is_dir() {
            return Some(git);
        }
        if !meta.is_file() {
            return None;
        }
        let data = crate::metadata::read(&git, 4096).ok().flatten()?;
        let dir = git.parent()?.join(data.trim().strip_prefix("gitdir: ")?);
        dir.is_dir().then_some(dir)
    })?;
    let head = crate::metadata::read(&git.join("HEAD"), 4096)
        .ok()
        .flatten()?;
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .filter(|branch| plain(branch, 160))
        .map(str::to_owned)
}

fn branch_tag(branch: &str, prefs: &Value) -> Value {
    let color = text(prefs, "gitBranchColor");
    let valid = color.strip_prefix('#').is_some_and(|hex| {
        matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit())
    });
    json!({"tag":{"value":branch,"color":if valid {color} else {"#50B86C"}},"tooltip":format!("Git branch: {branch}")})
}

fn project_view(
    editor: Editor,
    state: &mut Value,
    prefs: &Value,
    store: &Value,
    mut projects: Vec<Project>,
) -> Value {
    let kind = if editor == Editor::Cursor && prefs["layout"] == "grid" {
        "Grid"
    } else {
        "List"
    };
    let title = editor.title();
    let mut view = View::default();
    let query = text(state, "query").to_owned();
    let mut root = props(title, &query);
    if kind == "Grid" {
        root["columns"] = json!(6);
    }
    if let Some(error) = state["error"].as_str() {
        let mut entries = vec![error_row(kind, error, &mut view)];
        if editor == Editor::JetBrains {
            let action = view.action("Open JetBrains Toolbox", "toolbox", "");
            entries.push(entry(
                kind,
                "Open JetBrains Toolbox",
                "",
                &[action],
                json!("AppWindow"),
                &[],
            ));
        }
        return view.finish(state, title, node(kind, root, entries));
    }
    let all_keys: Vec<_> = projects.iter().map(|project| project.key.clone()).collect();
    let any_projects = !projects.is_empty();
    arrange(editor, prefs, store, &mut projects);
    let pins: HashSet<_> = strings(&store["pins"]).into_iter().collect();
    let options: BTreeSet<_> = projects
        .iter()
        .flat_map(|project| {
            if editor == Editor::VsCode {
                project.tags.clone()
            } else {
                vec![project.group.clone()]
            }
        })
        .collect();
    let selected = text(state, "scope");
    let selected = if options.contains(selected) {
        selected.to_owned()
    } else {
        String::new()
    };
    state["scopes"] = json!(std::iter::once("")
        .chain(options.iter().map(String::as_str))
        .collect::<Vec<_>>());
    root["searchBarAccessory"] = node(&format!("{kind}.Dropdown"),json!({
        "tooltip":if editor == Editor::VsCode {"Filter by tag"} else {"Filter projects"},
        "value":selected,"actionId":view.action("Filter","scope","")
    }),std::iter::once("").chain(options.iter().map(String::as_str)).map(|value| {
        json!({"type":format!("{kind}.Dropdown.Item"),"props":{"title":if value.is_empty() {"All Projects"} else {value},"value":value}})
    }).collect());
    projects.retain(|project| {
        let scope = selected.is_empty()
            || if editor == Editor::VsCode {
                project.tags.contains(&selected)
            } else {
                project.group == selected
            };
        scope
            && if editor == Editor::VsCode {
                fuzzy(&query, &project.title)
            } else {
                matched(&query, &[&project.title, &project.path, &project.group])
            }
    });
    if !query.trim().is_empty() {
        let query = query.to_lowercase();
        projects.sort_by_key(|project| {
            let name = project.title.to_lowercase();
            let section_pin = prefs["keepSectionOrder"] == true && !pins.contains(&project.key);
            (section_pin, name != query, !name.contains(&query))
        });
    }
    let mut sections: Vec<(String, Vec<Value>)> = Vec::new();
    let mut rows = 0;
    for project in projects.iter().take(MAX_ROWS) {
        let pinned = pins.contains(&project.key);
        let tags = if editor == Editor::VsCode
            && prefs["groupProjectsByTag"] != false
            && selected.is_empty()
        {
            if project.tags.is_empty() {
                vec!["[no tags]".into()]
            } else {
                project.tags.clone()
            }
        } else if editor == Editor::JetBrains && (pinned || project.favorite) {
            vec!["Favorites".into()]
        } else if pinned {
            vec!["Pinned Projects".into()]
        } else {
            vec![project.group.clone()]
        };
        let row = project_row(&mut view, kind, editor, project, prefs, pinned);
        for tag in tags {
            if rows >= MAX_ROWS {
                break;
            }
            if let Some((_, entries)) = sections.iter_mut().find(|(name, _)| name == &tag) {
                entries.push(row.clone());
            } else {
                sections.push((tag, vec![row.clone()]));
            }
            rows += 1;
        }
    }
    if editor == Editor::VsCode && prefs["groupProjectsByTag"] != false {
        sections.sort_by_key(|(tag, _)| tag.to_lowercase());
    }
    let mut rows: Vec<_> = sections
        .into_iter()
        .map(|(group, rows)| section(kind, &group, rows))
        .collect();
    if rows.is_empty() {
        let message = if any_projects {
            "No matching projects"
        } else {
            "No projects found"
        };
        rows.push(empty(kind, message, "", vec![]));
    }
    let mut commands = Vec::new();
    if editor == Editor::JetBrains {
        let id = view.action("Open JetBrains Toolbox", "toolbox", "");
        commands.push(entry(
            kind,
            "Open JetBrains Toolbox",
            "",
            &[id],
            json!("AppWindow"),
            &[],
        ));
    }
    let mut actions = vec![view.action("Reload Projects", "reload", "")];
    if !strings(&store["hidden"]).is_empty() {
        actions.push(view.action("Restore Hidden Projects", "restore", ""));
    }
    if matches!(editor, Editor::Cursor | Editor::Zed) && any_projects {
        actions.push(view.route(
            "Hide All in Tezbar",
            json!({"kind":"hide-all","keys":all_keys}),
        ));
    }
    commands.push(entry(
        kind,
        "Reload Projects",
        "",
        &actions,
        json!("ArrowClockwise"),
        &[],
    ));
    rows.push(section(kind, "Project List", commands));
    view.finish(state, title, node(kind, root, rows))
}

fn project_row(
    view: &mut View,
    kind: &str,
    editor: Editor,
    project: &Project,
    prefs: &Value,
    pinned: bool,
) -> Value {
    let prefix = match editor {
        Editor::VsCode => "Open in Visual Studio Code",
        Editor::Cursor => "Open in Cursor",
        Editor::Zed => "Open in Zed",
        Editor::JetBrains => "Open in IDE",
    };
    let mut actions = vec![view.route(prefix, json!({"kind":"open","project":project}))];
    let mut subtitle = project.path.clone();
    let mut accessory = Vec::new();
    if !project.tags.is_empty() {
        accessory.push(json!({"text":project.tags.join(", ")}));
    }
    if local_path(&project.path) {
        actions.push(view.action("Show in File Manager", "reveal", &project.path));
        if matches!(editor, Editor::VsCode | Editor::Cursor) && Path::new(&project.path).is_dir() {
            actions.push(view.route(
                "Open in Terminal",
                json!({"kind":"terminalApp","project":project}),
            ));
        }
        let branch = if (editor == Editor::VsCode || prefs["showGitBranch"] != false)
            && !project.path.is_empty()
        {
            git_branch(&project.path)
        } else {
            None
        };
        if let Some(branch) = branch {
            if editor == Editor::VsCode {
                actions.push(view.route(
                    "Open in Git Client",
                    json!({"kind":"gitClientApp","project":project}),
                ));
            } else if kind == "Grid" {
                subtitle = format!("{branch} - {subtitle}");
            } else {
                accessory.push(branch_tag(&branch, prefs));
            }
        }
    }
    actions.push(view.action("Copy Project Name", "copy", &project.title));
    actions.push(view.action("Copy Project Path", "copy", &project.path));
    if editor != Editor::VsCode {
        let title = if editor == Editor::JetBrains {
            "Unfavorite in Tezbar"
        } else {
            "Unpin Project"
        };
        if pinned {
            actions.push(view.action(title, "unpin", &project.key));
            if editor != Editor::JetBrains {
                actions.push(view.action("Move Pin Up", "up", &project.key));
                actions.push(view.action("Move Pin Down", "down", &project.key));
            }
        } else if !project.favorite {
            actions.push(view.action(
                if editor == Editor::JetBrains {
                    "Favorite in Tezbar"
                } else {
                    "Pin Project"
                },
                "pin",
                &project.key,
            ));
        }
        actions.push(view.action("Hide from Tezbar Projects", "hide", &project.key));
    }
    if editor == Editor::VsCode
        || (editor == Editor::JetBrains && prefs["frecencySorting"] != false)
    {
        actions.push(view.action("Reset Project Ranking", "reset", &project.key));
    }
    if editor == Editor::Zed {
        actions.push(view.route(
            if prefs["openInNewWindow"] == true {
                "Open in Current Window"
            } else {
                "Open in New Window"
            },
            json!({"kind":"other","project":project}),
        ));
    } else if editor == Editor::Cursor {
        actions.push(view.route(
            if prefs["closeOtherWindows"] == true {
                "Open Normally"
            } else {
                "Open in Current Window"
            },
            json!({"kind":"other","project":project}),
        ));
    }
    let icon = if editor == Editor::Zed && prefs["projectIconStyle"] == "colored-dot" {
        let colors = ["#72B5F2", "#83CDA0", "#C3A2F7", "#EFAB77", "#ED91B5"];
        let hash = project
            .path
            .bytes()
            .fold(0u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b.into()));
        json!({"source":"CircleFilled","tintColor":colors[hash as usize % colors.len()]})
    } else if local_path(&project.path) {
        json!({"fileIcon":project.path})
    } else {
        json!("Globe")
    };
    entry(kind, &project.title, &subtitle, &actions, icon, &accessory)
}
