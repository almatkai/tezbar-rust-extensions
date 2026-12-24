use super::*;

mod data;
mod forms;
#[cfg(target_os = "macos")]
mod cache;
use data::*;

pub const COMMANDS: &[&str] = &[
    "show-recent-projects-in-menu-bar.command",
    "search-recent-projects.command",
    "show-swift-package-dependencies.command",
    "show-recent-builds-in-menu-bar.command",
    "search-recent-builds.command",
    "list-apple-devices.command",
    "manage-runtimes.command",
    "manage-simulators.command",
    "search-xcode-releases.command",
    "open-developer-documentation.command",
    "add-swift-package.command",
    "create-swift-package.command",
    "create-swift-playground.command",
    "search-code-snippets.command",
    "create-code-snippet.command",
    "open-url-in-simulator.command",
    "clear-derived-data.command",
    "clear-swift-package-manager-cache.command",
    "clear-swift-ui-previews-cache.command",
    "delete-unsupported-simulators.command",
    "delete-unsupported-runtimes.command",
];

const TITLE: &str = "Xcode";
const DOCS: &str = "x-xcode-documentation://";
const CACHE_PATHS: &[(&str, &[&str])] = &[
    (
        "clear-derived-data",
        &["Library/Developer/Xcode/DerivedData"],
    ),
    (
        "clear-swift-package-manager-cache",
        &[
            "Library/org.swift.swiftpm",
            "Library/Caches/org.swift.swiftpm",
        ],
    ),
    (
        "clear-swift-ui-previews-cache",
        &["Library/Developer/Xcode/UserData/Previews"],
    ),
];
const ADD_PACKAGE: &str = r#"
on run argv
    set projectPath to item 1 of argv
    set packageURL to item 2 of argv
    with timeout of 18 seconds
        tell application id "com.apple.dt.Xcode"
            open POSIX file projectPath
            activate
        end tell
        repeat 25 times
            tell application id "com.apple.dt.Xcode" to set workspacePaths to path of workspace documents
            set matchesWorkspace to false
            repeat with workspacePath in workspacePaths
                if projectPath is (contents of workspacePath) then set matchesWorkspace to true
            end repeat
            if matchesWorkspace then exit repeat
            delay 0.35
        end repeat
        if not matchesWorkspace then error "The selected project did not open."
        tell application id "com.apple.dt.Xcode" to set activePath to path of front workspace document
        if activePath is not projectPath then error "The selected project is not frontmost."
        tell application id "com.apple.systemevents" to tell application process "Xcode"
            if not frontmost then error "Xcode is no longer frontmost."
            set addItem to first menu item of menu 1 of menu bar item "File" of menu bar 1 whose name starts with "Add Package Dependencies"
            click addItem
            repeat 20 times
                if exists sheet 1 of window 1 then exit repeat
                delay 0.15
            end repeat
            if not frontmost or not (exists sheet 1 of window 1) then error "The package picker did not open."
            set pickerFields to entire contents of sheet 1 of window 1
            repeat with fieldRef in pickerFields
                try
                    if subrole of fieldRef is "AXSearchField" then
                        set value of fieldRef to packageURL
                        return
                    end if
                end try
            end repeat
            error "Could not locate the package search field in Xcode."
        end tell
    end timeout
end run
"#;

async fn effect_script(
    ctx: &ExtensionContext,
    kind: &str,
    script: &str,
    args: &[&str],
) -> Result<(), String> {
    #[cfg(feature = "protocol-fixtures")]
    if fixture("enabled").is_some() {
        append_effect(ctx, kind, args)?;
        return Ok(());
    }
    let _ = (ctx, kind);
    applescript(script, args, 22).await?;
    Ok(())
}

async fn direct(ctx: &ExtensionContext, command: &str, state: &Value) -> CoreResult {
    match command {
        "open-developer-documentation" => open(ctx, DOCS).await?,
        "open-url-in-simulator" => {
            let raw = validated(text(&state["arguments"], "url").trim(), 2048)?;
            let url = url::Url::parse(raw).map_err(|_| "Enter an absolute URL with a scheme")?;
            if matches!(url.scheme(), "file" | "data" | "javascript")
                || raw.chars().any(char::is_control)
            {
                return Err("Enter a URL that can be opened by a simulator app".into());
            }
            let booted: Vec<_> = devices()
                .await?
                .into_iter()
                .filter(|d| d.available && d.state == "Booted")
                .collect();
            let [device] = booted.as_slice() else {
                return Err("Boot exactly one simulator before opening a URL".into());
            };
            sim_effect(ctx, &["openurl", &device.id, raw]).await?;
        }
        "delete-unsupported-simulators" => return delete_unsupported_devices(ctx).await,
        "delete-unsupported-runtimes" => {
            return Ok(sdk::no_view(
                "Xcode’s unsupported-runtime list does not identify the exact disk images to delete. Review and remove the runtimes in Xcode Settings.",
            ));
        }
        _ => {
            let (_, paths) = CACHE_PATHS
                .iter()
                .find(|(name, _)| *name == command)
                .ok_or("Unknown Xcode command")?;
            #[cfg(target_os = "macos")]
            return cache::clear(ctx, paths).await;
            #[cfg(not(target_os = "macos"))]
            return Err(format!("Xcode cache cleanup requires macOS ({}).", paths.join(", ")));
        }
    }
    Ok(sdk::no_view("Completed Xcode command"))
}

fn project_rows(
    view: &mut View,
    projects: Vec<Project>,
    favorites: &Value,
    state: &Value,
    command: &str,
) -> Vec<Value> {
    let menu = command == "show-recent-projects-in-menu-bar";
    let preferences = &state["preferences"];
    let limit = if menu {
        text(preferences, "showRecentProjectsInMenuBar_projectsLimit")
            .parse::<i32>()
            .unwrap_or(10)
    } else {
        150
    };
    let favorites = favorites["paths"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut projects: Vec<_> = projects
        .into_iter()
        .filter(|p| {
            let favorite = favorites.iter().any(|v| v == &p.path);
            let included = if favorite {
                preferences["showRecentProjectsInMenuBar_showFavorites"] != false
            } else {
                preferences[p.menu_preference()] != false
            };
            (!menu || included) && matches_query(text(state, "query"), &[&p.title, &p.path])
        })
        .collect();
    projects.sort_by_key(|p| !favorites.iter().any(|v| v == &p.path));
    projects
        .into_iter()
        .take(if limit < 0 {
            150
        } else {
            limit.clamp(1, 150) as usize
        })
        .map(|p| {
            if command == "show-swift-package-dependencies" {
                let choose = view.action(
                    "Show Swift Package Dependencies",
                    "dependencies",
                    p.path.clone(),
                );
                return row(&p.path, &p.title, &p.path, vec![choose]);
            }
            if command == "add-swift-package" {
                let choose =
                    view.action("Select Project", "select-package-project", p.path.clone());
                return row(&p.path, &p.title, &p.path, vec![choose]);
            }
            let launch = view.action("Open in Xcode", "project", p.path.clone());
            if menu {
                return menu_item(&p.title, launch);
            }
            let path = Path::new(&p.path);
            let reveal = view.action("Show in Finder", "reveal", p.path.clone());
            let copy = view.action("Copy Path", "copy", p.path.clone());
            let favorite = favorites.iter().any(|v| v == &p.path);
            let pin = view.action(
                if favorite {
                    "Remove from Favorites"
                } else {
                    "Add to Favorites"
                },
                "favorite",
                json!({"path":p.path,"remove":favorite}),
            );
            let terminal = view.action(
                "Open in Terminal",
                "terminal",
                path.parent().and_then(Path::to_str).unwrap_or("/"),
            );
            let subtitle = if preferences["showDirectoryTag"] == true {
                path.parent()
                    .and_then(Path::file_name)
                    .and_then(|p| p.to_str())
                    .unwrap_or(&p.path)
            } else {
                &p.path
            };
            row(
                &p.path,
                &p.title,
                subtitle,
                vec![launch, reveal, copy, pin, terminal],
            )
        })
        .collect()
}

fn menu_item(title: &str, action: String) -> Value {
    node(
        "MenuBarExtra.Item",
        json!({"title":title,"actionIds":[action]}),
        vec![],
    )
}

async fn xcode_app(ctx: &ExtensionContext) -> Result<String, String> {
    apps(ctx)
        .await?
        .into_iter()
        .find_map(|app| {
            let path = text(&app, "path");
            (text(&app, "bundleId").eq_ignore_ascii_case("com.apple.dt.xcode")
                && Path::new(path).is_absolute())
            .then(|| path.to_owned())
        })
        .ok_or_else(|| "Xcode is unavailable. Install Xcode or check the app inventory.".into())
}

async fn open_in_app(ctx: &ExtensionContext, path: &str, app: &str) -> Result<(), String> {
    acknowledged(
        ctx,
        "host.shell.openWithApp",
        json!({"path":path,"appPath":app}),
    )
    .await
}

fn device_rows(view: &mut View, devices: Vec<Device>, query: &str) -> Vec<Value> {
    devices
        .into_iter()
        .filter(|d| matches_query(query, &[&d.name, &d.platform, &d.state, &d.id]))
        .take(150)
        .map(|d| {
            let mut actions = Vec::new();
            if d.available {
                let (title, verb) = if d.state == "Booted" {
                    ("Shut Down Simulator", "shutdown")
                } else {
                    ("Boot Simulator", "boot")
                };
                actions.push(view.action(
                    title,
                    "sim-device",
                    json!({"verb":verb,"id":d.id,"name":d.name}),
                ));
                actions.push(view.action(
                    "Erase Simulator",
                    "sim-device",
                    json!({"verb":"erase","id":d.id,"name":d.name}),
                ));
            }
            actions.push(view.action(
                "Delete Simulator",
                "sim-device",
                json!({"verb":"delete","id":d.id,"name":d.name}),
            ));
            actions.push(view.action("Copy Simulator UDID", "copy", d.id.clone()));
            row(
                &d.id,
                &d.name,
                &format!("{} · {}", d.platform, d.state),
                actions,
            )
        })
        .collect()
}

fn runtime_rows(view: &mut View, runtimes: Vec<Runtime>, query: &str) -> Vec<Value> {
    runtimes
        .into_iter()
        .filter(|r| matches_query(query, &[&r.name, &r.build, &r.version]))
        .map(|r| {
            let removed = view.action(
                "Delete Runtime",
                "sim-runtime",
                json!({"build":r.build,"name":r.name}),
            );
            let copy = view.action("Copy Build Number", "copy", r.build.clone());
            let subtitle = format!(
                "{} · {}{}",
                r.version,
                r.build,
                if r.available { "" } else { " · Unsupported" }
            );
            row(&r.build, &r.name, &subtitle, vec![removed, copy])
        })
        .collect()
}

fn build_rows(view: &mut View, builds: Vec<Build>, query: &str, menu: bool) -> Vec<Value> {
    builds
        .into_iter()
        .filter(|b| matches_query(query, &[&b.name, &b.bundle, &b.device]))
        .take(if menu { 20 } else { 150 })
        .map(|b| {
            let launch = view.action(
                "Launch App in Simulator",
                "launch-build",
                json!({"bundle":b.bundle,"id":b.id,"name":b.name,"path":b.path}),
            );
            let title = format!("{} · {}", b.name, b.device);
            if menu {
                return menu_item(&title, launch);
            }
            let reveal = view.action("Show App in Finder", "reveal", b.path.clone());
            let copy = view.action("Copy Bundle Identifier", "copy", b.bundle.clone());
            row(&b.path, &title, &b.version, vec![launch, reveal, copy])
        })
        .collect()
}

async fn action(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> Result<Option<Value>, String> {
    if operation != ACTION {
        return Ok(None);
    }
    let value = &route["value"];
    match text(route, "verb") {
        "project" => {
            let path = value.as_str().ok_or("Missing project")?;
            if !Path::new(path).exists() {
                return Err("Project is no longer available".into());
            }
            open_in_app(ctx, path, &xcode_app(ctx).await?).await?;
            return Ok(Some(sdk::unchanged()));
        }
        "terminal" => {
            let preference = &state["preferences"]["terminalApp"];
            let bundle = preference
                .as_str()
                .or_else(|| preference["bundleId"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("com.apple.Terminal");
            let app = apps(ctx)
                .await?
                .into_iter()
                .find(|app| text(app, "bundleId").eq_ignore_ascii_case(bundle))
                .ok_or("Terminal app is unavailable")?;
            open_in_app(
                ctx,
                value.as_str().ok_or("Missing directory")?,
                text(&app, "path"),
            )
            .await?;
            return Ok(Some(sdk::unchanged()));
        }
        "favorite" => {
            let path = value["path"].clone();
            let remove = value["remove"] == true;
            sdk::update_store(ctx, "project-favorites", move |store| {
                let mut paths = store["paths"].as_array().cloned().unwrap_or_default();
                paths.retain(|p| p != &path);
                if !remove {
                    paths.insert(0, path);
                    paths.truncate(150);
                }
                store["paths"] = json!(paths);
                Ok(())
            })
            .await?;
        }
        "dependencies" | "select-package-project" => {
            state["selected"] = value.clone();
            state["query"] = json!("");
        }
        "reset-selected" => state["selected"] = Value::Null,
        "submit-package" => {
            let path = value.as_str().ok_or("Missing selected project")?;
            if !Path::new(path).exists() {
                return Err("Selected project is no longer available".into());
            }
            let remote = forms::package_url(text(&payload["formValues"], "url"))?;
            dispatch.claim()?;
            effect_script(ctx, "add-package", ADD_PACKAGE, &[path, remote]).await?;
            return Ok(Some(sdk::no_view(
                "Package URL entered in Xcode. Review the dependency before adding it.",
            )));
        }
        "create" => {
            let message =
                forms::create(ctx, text(value, "kind"), &payload["formValues"], dispatch).await?;
            return Ok(Some(sdk::no_view(&message)));
        }
        "sim-device" => {
            let verb = text(value, "verb");
            let id = text(value, "id");
            let name = text(value, "name");
            if matches!(verb, "erase" | "delete")
                && !confirm(
                    ctx,
                    if verb == "erase" {
                        "Erase Simulator?"
                    } else {
                        "Delete Simulator?"
                    },
                    name,
                    if verb == "erase" { "Erase" } else { "Delete" },
                )
                .await?
            {
                return Ok(Some(sdk::unchanged()));
            }
            let current = devices()
                .await?
                .into_iter()
                .find(|d| d.id == id && d.name == name)
                .ok_or("Simulator changed. Refresh and try again.")?;
            if (verb == "boot" && (!current.available || current.state == "Booted"))
                || (verb == "shutdown" && current.state != "Booted")
                || (verb == "erase" && current.state != "Shutdown")
            {
                return Err("Simulator state changed. Refresh and try again.".into());
            }
            dispatch.claim()?;
            sim_effect(ctx, &[verb, id]).await?;
        }
        "sim-runtime" => {
            let build = text(value, "build");
            let name = text(value, "name");
            if !confirm(ctx, "Delete Simulator Runtime?", name, "Delete").await? {
                return Ok(Some(sdk::unchanged()));
            }
            if !runtimes()
                .await?
                .iter()
                .any(|r| r.build == build && r.name == name)
            {
                return Err("Runtime changed. Refresh and try again.".into());
            }
            dispatch.claim()?;
            sim_effect(ctx, &["runtime", "delete", build]).await?;
        }
        "launch-build" => {
            let id = text(value, "id");
            let bundle = text(value, "bundle");
            let current = builds()
                .await?
                .into_iter()
                .find(|b| b.id == id && b.bundle == bundle && b.path == text(value, "path"))
                .ok_or("Build changed. Refresh and try again.")?;
            dispatch.claim()?;
            if current.state != "Booted" {
                sim_effect(ctx, &["boot", id]).await?;
                sim_effect(ctx, &["bootstatus", id, "-b"]).await?;
            }
            sim_effect(ctx, &["launch", id, bundle]).await?;
            return Ok(Some(sdk::no_view("Launched simulator app")));
        }
        _ => return Err("Unknown Xcode action".into()),
    }
    Ok(None)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    let command = command
        .strip_suffix(".command")
        .ok_or("Invalid Xcode command ID")?;
    if CACHE_PATHS.iter().any(|(name, _)| command == *name)
        || matches!(
            command,
            "open-developer-documentation"
                | "open-url-in-simulator"
                | "delete-unsupported-simulators"
                | "delete-unsupported-runtimes"
        )
    {
        return if operation == RUN {
            direct(ctx, command, state).await
        } else {
            Ok(sdk::unchanged())
        };
    }
    if let Some(response) = action(ctx, operation, payload, state, route, dispatch).await? {
        return Ok(response);
    }
    let mut view = View::default();
    let query = text(state, "query");
    let menu = matches!(
        command,
        "show-recent-projects-in-menu-bar" | "show-recent-builds-in-menu-bar"
    );
    let selected = text(state, "selected");
    let result = match command {
        "create-swift-package" | "create-swift-playground" | "create-code-snippet" => {
            return Ok(forms::creation(command, state))
        }
        "add-swift-package" if !selected.is_empty() => return Ok(forms::add_package(state)),
        "show-swift-package-dependencies" if !selected.is_empty() => {
            dependencies(&mut view, selected, query)
        }
        "show-recent-projects-in-menu-bar"
        | "search-recent-projects"
        | "show-swift-package-dependencies"
        | "add-swift-package" => {
            let favorites = sdk::read_store(ctx, "project-favorites").await?;
            if operation != SEARCH || state["projects"].is_null() {
                state["projects"] = json!(
                    projects(text(&state["preferences"], "excludedXcodeProjectPaths")).await?
                );
            }
            let projects =
                serde_json::from_value(state["projects"].clone()).map_err(|e| e.to_string())?;
            Ok(project_rows(
                &mut view, projects, &favorites, state, command,
            ))
        }
        "manage-runtimes" => runtimes().await.map(|r| runtime_rows(&mut view, r, query)),
        "manage-simulators" => devices().await.map(|d| device_rows(&mut view, d, query)),
        "show-recent-builds-in-menu-bar" | "search-recent-builds" => builds()
            .await
            .map(|b| build_rows(&mut view, b, query, menu)),
        "search-code-snippets" => snippets(&mut view, query),
        "list-apple-devices" | "search-xcode-releases" => {
            if state["catalog"].is_null() || operation == REFRESH {
                match catalog(command).await {
                    Ok(data) => state["catalog"] = data,
                    Err(error) => {
                        return Ok(view.list(
                            TITLE,
                            "Search Xcode",
                            vec![empty("Catalog unavailable", &error, vec![])],
                            state,
                        ))
                    }
                }
            }
            catalog_rows(&mut view, command, &state["catalog"], text(state, "query"))
        }
        _ => return Err("Unknown Xcode command".into()),
    };
    let rows = result.unwrap_or_else(|error| {
        vec![if menu {
            node("MenuBarExtra.Item", json!({"title":error}), vec![])
        } else {
            empty("Xcode data unavailable", &error, vec![])
        }]
    });
    if menu {
        let rows = if rows.is_empty() {
            vec![node(
                "MenuBarExtra.Item",
                json!({"title":"No recent items"}),
                vec![],
            )]
        } else {
            rows
        };
        return Ok(view.finish(TITLE, node("MenuBarExtra", json!({"title":"Xcode","tooltip": if command.contains("builds") { "Recent Xcode builds" } else { "Recent Xcode projects" },"icon":{"source":{"light":"resources/xcode-menu-bar-icon-black.png","dark":"resources/xcode-menu-bar-icon-white.png"}}}), rows), state));
    }
    let rows = if rows.is_empty() {
        vec![empty(
            "No matching items",
            "Try a different search or refresh the list.",
            vec![],
        )]
    } else {
        rows
    };
    Ok(view.list(TITLE, "Search Xcode", rows, state))
}
