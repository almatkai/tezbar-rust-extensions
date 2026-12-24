use super::*;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub(super) struct Project {
    pub path: String,
    pub title: String,
}
impl Project {
    pub fn menu_preference(&self) -> &'static str {
        match Path::new(&self.path).extension().and_then(|p| p.to_str()) {
            Some("xcodeproj") => "showRecentProjectsInMenuBar_showXcodeProjects",
            Some("xcworkspace") => "showRecentProjectsInMenuBar_showXcodeWorkspaces",
            Some("playground") => "showRecentProjectsInMenuBar_showSwiftPlaygrounds",
            _ => "showRecentProjectsInMenuBar_showSwiftPackages",
        }
    }
}

pub(super) async fn projects(excluded: &str) -> Result<Vec<Project>, String> {
    let home = home()?;
    let root = home.to_str().ok_or("Home path is not UTF-8")?;
    let pattern = r#"kMDItemFSName == "*.xcodeproj"cd || kMDItemFSName == "*.xcworkspace"cd || kMDItemFSName == "Package.swift"cd || kMDItemFSName == "*.playground"cd"#;
    #[cfg(feature = "protocol-fixtures")]
    let output = if let Some(file) = fixture("projects.txt") {
        std::fs::read_to_string(file).map_err(|e| e.to_string())?
    } else {
        process(
            "/usr/bin/mdfind",
            &["-onlyin", root, "-0", pattern],
            None,
            8,
        )
        .await?
    };
    #[cfg(not(feature = "protocol-fixtures"))]
    let output = process(
        "/usr/bin/mdfind",
        &["-onlyin", root, "-0", pattern],
        None,
        8,
    )
    .await?;
    let exclusions: Vec<_> = excluded
        .split(',')
        .filter_map(|path| absolute(path.trim()).ok())
        .collect();
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for entry in output.split('\0').take(5000) {
        let mut path = Path::new(entry);
        let extension = |path: &Path| {
            path.extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_owned()
        };
        if extension(path) == "xcworkspace" {
            if let Some(parent) = path
                .parent()
                .filter(|p| matches!(extension(p).as_str(), "xcodeproj" | "playground"))
            {
                path = parent;
            }
        }
        if !path.is_absolute()
            || !path.starts_with(&home)
            || !seen.insert(path)
            || exclusions.iter().any(|prefix| path.starts_with(prefix))
            || [
                "Pods",
                "Checkouts",
                "DerivedData",
                "Autosave Information",
                ".build",
                ".git",
            ]
            .iter()
            .any(|part| path.components().any(|p| p.as_os_str() == *part))
        {
            continue;
        }
        let Some(modified) = path.metadata().ok().and_then(|m| m.modified().ok()) else {
            continue;
        };
        let name = if path.file_name().and_then(|name| name.to_str()) == Some("Package.swift") {
            path.parent().and_then(Path::file_name)
        } else {
            path.file_stem()
        };
        let Some(title) = name.and_then(|name| name.to_str()) else {
            continue;
        };
        result.push((
            modified,
            Project {
                path: path.to_string_lossy().into_owned(),
                title: title.to_owned(),
            },
        ));
    }
    result.sort_by(|(a, p), (b, q)| b.cmp(a).then_with(|| p.path.cmp(&q.path)));
    Ok(result.into_iter().map(|(_, p)| p).take(500).collect())
}

pub(super) fn dependencies(
    view: &mut View,
    project: &str,
    query: &str,
) -> Result<Vec<Value>, String> {
    let root = Path::new(project);
    let candidates = [
        root.join("xcshareddata/swiftpm/Package.resolved"),
        root.join("project.xcworkspace/xcshareddata/swiftpm/Package.resolved"),
        root.parent().unwrap_or(root).join("Package.resolved"),
    ];
    let back = view.action("Choose Another Project", "reset-selected", "");
    let mut rows = vec![row("back", "Choose Another Project", project, vec![back])];
    let Some(lockfile) = candidates.into_iter().find(|p| p.is_file()) else {
        rows.push(empty(
            "No Package.resolved file",
            "Resolve package dependencies in Xcode first.",
            vec![],
        ));
        return Ok(rows);
    };
    let bytes = std::fs::read(&lockfile).map_err(|e| e.to_string())?;
    let data: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid Package.resolved: {e}"))?;
    let pins = data["pins"]
        .as_array()
        .or_else(|| data["object"]["pins"].as_array())
        .ok_or("Package.resolved has no pins")?;
    for (i, pin) in pins.iter().enumerate() {
        let title = pin["identity"]
            .as_str()
            .or_else(|| pin["package"].as_str())
            .unwrap_or("Package");
        let url = pin["location"]
            .as_str()
            .or_else(|| pin["repositoryURL"].as_str())
            .unwrap_or("");
        let version = ["version", "branch", "revision"]
            .iter()
            .find_map(|key| pin["state"][key].as_str())
            .unwrap_or("");
        if !matches_query(query, &[title, version, url]) {
            continue;
        }
        let mut actions = Vec::new();
        if https(url) {
            actions.push(view.action("Open Repository", "open", url));
        }
        actions.push(view.action("Copy Repository URL", "copy", url));
        actions.push(view.action(
            "Show Package.resolved",
            "reveal",
            lockfile.to_string_lossy().as_ref(),
        ));
        rows.push(row(&format!("pin-{i}"), title, version, actions));
        if rows.len() >= 151 {
            break;
        }
    }
    Ok(rows)
}

fn https(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

async fn selected_simctl() -> PathBuf {
    let selected = process("/usr/bin/xcode-select", &["-p"], None, 3)
        .await
        .unwrap_or_default();
    Path::new(selected.trim()).join("usr/bin/simctl")
}

const FALLBACK_SIMCTL: &str = "/Applications/Xcode.app/Contents/Developer/usr/bin/simctl";

async fn simctl(args: &[&str], seconds: u64) -> Result<String, String> {
    let selected = selected_simctl().await;
    if selected.is_absolute() && selected.is_file() {
        let mut full = vec!["simctl"];
        full.extend_from_slice(args);
        return process("/usr/bin/xcrun", &full, None, seconds).await;
    }
    let fallback = Path::new(FALLBACK_SIMCTL);
    if !fallback.is_file() {
        return Err(
            "simctl is unavailable. Select a full Xcode installation in Xcode settings.".into(),
        );
    }
    process(fallback, args, None, seconds).await
}

async fn sim_data(kind: &str) -> Result<Value, String> {
    sim_data_from(kind, None).await
}

async fn sim_data_from(kind: &str, tool: Option<&Path>) -> Result<Value, String> {
    #[cfg(feature = "protocol-fixtures")]
    if let Some(path) = fixture(&format!("{kind}.json")) {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        return serde_json::from_slice(&bytes).map_err(|e| e.to_string());
    }
    let args = ["list", "--json", kind];
    let output = match tool {
        Some(tool) => process(tool, &args, None, 8).await?,
        None => simctl(&args, 8).await?,
    };
    serde_json::from_str(&output).map_err(|e| format!("Invalid simulator data: {e}"))
}

async fn bulk_simctl() -> Result<PathBuf, String> {
    #[cfg(feature = "protocol-fixtures")]
    if let Some(tool) = fixture("enabled") {
        return Ok(tool);
    }
    let selected = match std::env::var_os("DEVELOPER_DIR").filter(|value| !value.is_empty()) {
        Some(value) => {
            let directory = PathBuf::from(value);
            if directory.extension().is_some_and(|ext| ext == "app") {
                directory.join("Contents/Developer/usr/bin/simctl")
            } else {
                directory.join("usr/bin/simctl")
            }
        }
        None => {
            let selected = selected_simctl().await;
            if selected.is_absolute() && selected.is_file() {
                selected
            } else {
                PathBuf::from(FALLBACK_SIMCTL)
            }
        }
    };
    selected
        .canonicalize()
        .ok()
        .filter(|path| path.is_file())
        .ok_or_else(|| "simctl is unavailable. Select a full Xcode installation.".into())
}

fn device_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

#[derive(PartialEq, Eq)]
struct DeviceRecord {
    runtime: String,
    info: Value,
}

async fn device_inventory(
    tool: &Path,
) -> Result<std::collections::BTreeMap<String, DeviceRecord>, String> {
    let data = sim_data_from("devices", Some(tool)).await?;
    let groups = data["devices"].as_object().ok_or("Missing device groups")?;
    let mut inventory = std::collections::BTreeMap::new();
    for (runtime, devices) in groups {
        for info in devices.as_array().ok_or("Invalid device group")? {
            let id = text(info, "udid");
            if !device_uuid(id) {
                return Err("Xcode reported an invalid simulator ID.".into());
            }
            let record = DeviceRecord {
                runtime: runtime.clone(),
                info: info.clone(),
            };
            if inventory.insert(id.to_ascii_uppercase(), record).is_some() {
                return Err("Xcode reported a duplicate simulator ID.".into());
            }
        }
    }
    Ok(inventory)
}

pub(super) async fn delete_unsupported_devices(ctx: &ExtensionContext) -> CoreResult {
    let tool = bulk_simctl().await?;
    let mut approved = device_inventory(&tool).await?;
    approved.retain(|_, device| device.info["isAvailable"].as_bool() == Some(false));
    if approved.is_empty() {
        return Ok(sdk::no_view("No unsupported simulators found."));
    }
    let summary = approved
        .iter()
        .map(|(id, device)| format!("{} ({id})", text(&device.info, "name")))
        .collect::<Vec<_>>()
        .join("\n");
    if !confirm(ctx, "Delete Unsupported Simulators?", &summary, "Delete").await? {
        return Ok(sdk::unchanged());
    }
    let current = device_inventory(&tool).await?;
    if bulk_simctl().await? != tool
        || approved.iter().any(|(id, device)| current.get(id) != Some(device))
    {
        return Err("Unsupported simulator selection changed. Review it and try again.".into());
    }
    let mut args = vec!["delete"];
    args.extend(approved.keys().map(String::as_str));
    #[cfg(feature = "protocol-fixtures")]
    if fixture("enabled").is_some() {
        append_effect(ctx, "simctl", &args)?;
        return Ok(sdk::no_view("Deleted selected unsupported simulators."));
    }
    process(tool, &args, None, 15).await?;
    Ok(sdk::no_view("Deleted selected unsupported simulators."))
}

#[cfg(feature = "protocol-fixtures")]
pub(super) fn append_effect(
    ctx: &ExtensionContext,
    name: &str,
    args: &[&str],
) -> Result<(), String> {
    use std::io::Write;
    std::fs::create_dir_all(&ctx.paths.data_dir).map_err(|e| e.to_string())?;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(ctx.paths.data_dir.join("native-effects.jsonl"))
        .map_err(|e| e.to_string())?;
    writeln!(file, "{}", json!({"operation":name,"argv":args})).map_err(|e| e.to_string())
}

pub(super) async fn sim_effect(ctx: &ExtensionContext, args: &[&str]) -> Result<(), String> {
    #[cfg(feature = "protocol-fixtures")]
    if fixture("enabled").is_some() {
        return append_effect(ctx, "simctl", args);
    }
    let _ = ctx;
    simctl(
        args,
        if args.first() == Some(&"bootstatus") {
            35
        } else {
            15
        },
    )
    .await?;
    Ok(())
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

pub(super) struct Device {
    pub id: String,
    pub name: String,
    pub state: String,
    pub platform: String,
    pub available: bool,
    path: PathBuf,
}
pub(super) async fn devices() -> Result<Vec<Device>, String> {
    let data = sim_data("devices").await?;
    let groups = data["devices"].as_object().ok_or("Missing device groups")?;
    Ok(groups
        .iter()
        .flat_map(|(platform, entries)| {
            entries.as_array().into_iter().flatten().filter_map(|d| {
                let id = text(d, "udid");
                if !safe_id(id) {
                    return None;
                }
                Some(Device {
                    id: id.into(),
                    name: text(d, "name").into(),
                    state: text(d, "state").into(),
                    platform: platform.split('.').next_back().unwrap_or(platform).into(),
                    available: d["isAvailable"] == true,
                    path: PathBuf::from(text(d, "dataPath")),
                })
            })
        })
        .collect())
}

pub(super) struct Runtime {
    pub name: String,
    pub build: String,
    pub version: String,
    pub available: bool,
}
pub(super) async fn runtimes() -> Result<Vec<Runtime>, String> {
    let data = sim_data("runtimes").await?;
    let values = data["runtimes"].as_array().ok_or("Missing runtimes")?;
    Ok(values
        .iter()
        .filter_map(|r| {
            let build = text(r, "buildversion");
            if !safe_id(build) {
                return None;
            }
            Some(Runtime {
                name: text(r, "name").into(),
                build: build.into(),
                version: text(r, "version").into(),
                available: r["isAvailable"].as_bool()?,
            })
        })
        .collect())
}

pub(super) struct Build {
    pub id: String,
    pub device: String,
    pub state: String,
    pub path: String,
    pub name: String,
    pub version: String,
    pub bundle: String,
}

fn entries(directory: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
}

pub(super) async fn builds() -> Result<Vec<Build>, String> {
    let mut all = Vec::new();
    for d in devices()
        .await?
        .into_iter()
        .filter(|d| d.available && d.path.is_absolute())
        .take(80)
    {
        for container in entries(&d.path.join("Containers/Bundle/Application")).take(250) {
            for path in entries(&container)
                .filter(|p| p.extension().is_some_and(|e| e == "app"))
                .take(20)
            {
                let Ok(plist) = plist::Value::from_file(path.join("Info.plist")) else {
                    continue;
                };
                let Some(dict) = plist.as_dictionary() else {
                    continue;
                };
                let read = |key| {
                    dict.get(key)
                        .and_then(plist::Value::as_string)
                        .unwrap_or("")
                };
                let bundle = read("CFBundleIdentifier");
                if !safe_id(bundle) || bundle.starts_with("com.apple.") {
                    continue;
                }
                let name = ["CFBundleDisplayName", "CFBundleName"]
                    .into_iter()
                    .map(read)
                    .find(|s| !s.is_empty())
                    .unwrap_or(bundle);
                let modified = path.metadata().ok().and_then(|m| m.modified().ok());
                all.push((
                    modified,
                    Build {
                        id: d.id.clone(),
                        device: d.name.clone(),
                        state: d.state.clone(),
                        path: path.to_string_lossy().into_owned(),
                        name: name.into(),
                        version: format!(
                            "{} ({})",
                            read("CFBundleShortVersionString"),
                            read("CFBundleVersion")
                        ),
                        bundle: bundle.into(),
                    },
                ));
            }
        }
    }
    all.sort_by(|(a, p), (b, q)| b.cmp(a).then_with(|| p.path.cmp(&q.path)));
    Ok(all.into_iter().map(|(_, build)| build).collect())
}

pub(super) fn snippet_dir() -> Result<PathBuf, String> {
    Ok(home()?.join("Library/Developer/Xcode/UserData/CodeSnippets"))
}

pub(super) fn snippets(view: &mut View, query: &str) -> Result<Vec<Value>, String> {
    let mut rows = Vec::new();
    for path in entries(&snippet_dir()?)
        .filter(|p| p.extension().is_some_and(|e| e == "codesnippet"))
        .take(1000)
    {
        let Ok(plist) = plist::Value::from_file(&path) else {
            continue;
        };
        let Some(dict) = plist.as_dictionary() else {
            continue;
        };
        let read = |key| {
            dict.get(key)
                .and_then(plist::Value::as_string)
                .unwrap_or("")
        };
        let title = read("IDECodeSnippetTitle");
        let content = read("IDECodeSnippetContents");
        let summary = read("IDECodeSnippetSummary");
        let prefix = read("IDECodeSnippetCompletionPrefix");
        if title.is_empty() || !matches_query(query, &[title, content, summary, prefix]) {
            continue;
        }
        let path = path.to_string_lossy();
        let copy = view.action("Copy Code", "copy", content);
        let reveal = view.action("Show Snippet in Finder", "reveal", path.as_ref());
        rows.push(row(
            path.as_ref(),
            title,
            if summary.is_empty() { prefix } else { summary },
            vec![copy, reveal],
        ));
        if rows.len() >= 150 {
            break;
        }
    }
    rows.sort_by_key(|r| text(&r["props"], "title").to_lowercase());
    Ok(rows)
}

pub(super) async fn catalog(command: &str) -> CoreResult {
    let (name, url) = if command == "list-apple-devices" {
        ("apple-devices", "https://api.ipsw.me/v4/devices")
    } else {
        ("xcode-releases", "https://xcodereleases.com/data.json")
    };
    #[cfg(feature = "protocol-fixtures")]
    if let Some(path) = fixture(&format!("{name}.json")) {
        return serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string());
    }
    let _ = name;
    let output = process(
        "/usr/bin/curl",
        &[
            "-q",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-filesize",
            "8388608",
            "--max-time",
            "12",
            url,
        ],
        None,
        15,
    )
    .await?;
    serde_json::from_str(&output).map_err(|e| e.to_string())
}

pub(super) fn catalog_rows(
    view: &mut View,
    command: &str,
    data: &Value,
    query: &str,
) -> Result<Vec<Value>, String> {
    let entries = data.as_array().ok_or("Expected a catalog array")?;
    let mut rows = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let name = text(entry, "name");
        if command == "list-apple-devices" {
            let id = text(entry, "identifier");
            if name.is_empty() || id.is_empty() || !matches_query(query, &[name, id]) {
                continue;
            }
            let copy = view.action("Copy Device Identifier", "copy", id);
            rows.push(row(&format!("device-{i}"), name, id, vec![copy]));
        } else {
            let version = text(&entry["version"], "number");
            let build = text(&entry["version"], "build");
            let swift = text(&entry["compilers"]["swift"][0], "number");
            let release = &entry["version"]["release"];
            let suffix = if let Some(beta) = release["beta"].as_u64() {
                format!(" Beta {beta}")
            } else if let Some(rc) = release["rc"].as_u64() {
                format!(" RC {rc}")
            } else {
                String::new()
            };
            let title = format!("{name} {version}{suffix}");
            if name.is_empty() || !matches_query(query, &[&title, build, swift]) {
                continue;
            }
            let mut actions = Vec::new();
            for (key, label) in [
                ("notes", "Open Release Notes"),
                ("download", "Download Xcode"),
            ] {
                let url = text(&entry["links"][key], "url");
                if https(url) {
                    actions.push(view.action(label, "open", url));
                }
            }
            if !build.is_empty() {
                actions.push(view.action("Copy Build Number", "copy", build));
            }
            let subtitle = if swift.is_empty() {
                build.to_owned()
            } else {
                format!("{build} · Swift {swift}")
            };
            rows.push(row(&format!("release-{i}"), &title, &subtitle, actions));
        }
        if rows.len() >= 150 {
            break;
        }
    }
    Ok(rows)
}
