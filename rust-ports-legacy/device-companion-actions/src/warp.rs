use crate::{effect, installed, node, text, ACTION, REFRESH, RUN, SEARCH};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const CONFIG: &str = "launch-config";
const DIRECTORY: &str = "open-directory";
const FINDER: &str = "open-selected-finder-item";
const COMMANDS: &[&str] = &[CONFIG, DIRECTORY, "new-tab", "new-window", FINDER];
const MAX_SELECTION: usize = 8;
const MAX_CONFIGS: usize = 64;
const MAX_PATH: usize = 4096;

pub struct Warp;
pub fn worker() -> Warp {
    Warp
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
enum Release {
    #[default]
    Stable,
    Preview,
}

impl Release {
    fn read(value: &Value) -> Result<Self, String> {
        match value.as_str() {
            Some("preview") => Ok(Self::Preview),
            Some("stable" | "") | None => Ok(Self::Stable),
            _ => Err("Choose Warp or Warp Preview in extension settings".into()),
        }
    }

    fn bundle(self) -> &'static str {
        match self {
            Self::Stable => "dev.warp.Warp-Stable",
            Self::Preview => "dev.warp.Warp-Preview",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Stable => "Warp",
            Self::Preview => "Warp Preview",
        }
    }

    fn scheme(self) -> &'static str {
        match self {
            Self::Stable => "warp",
            Self::Preview => "warppreview",
        }
    }

    fn config_dir(self) -> &'static str {
        match self {
            Self::Stable => ".warp",
            Self::Preview => ".warp-preview",
        }
    }
}

async fn require_warp(ctx: &ExtensionContext, release: Release) -> Result<(), String> {
    if installed(ctx, release.bundle()).await? {
        Ok(())
    } else {
        Err(format!("{} is unavailable", release.name()))
    }
}

fn escape(input: &str) -> String {
    use std::fmt::Write;
    let mut output = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            output.push(char::from(byte));
        } else {
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

async fn open_uri(
    ctx: &ExtensionContext,
    release: Release,
    route: &str,
    value: &str,
) -> Result<(), String> {
    let target = format!("{}://{route}{}", release.scheme(), escape(value));
    effect(ctx, "host.shell.open", json!({"target":target})).await?;
    Ok(())
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| "Home directory is unavailable".into())
}

fn path_text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .filter(|value| value.len() <= MAX_PATH && !value.contains(char::is_control))
        .ok_or_else(|| "Directory path must be valid UTF-8 and at most 4096 bytes".into())
}

fn directory(input: &str, permit_file: bool) -> Result<PathBuf, String> {
    let input = Path::new(input);
    path_text(input)?;
    if !input.is_absolute() {
        return Err("Enter an absolute directory path".into());
    }
    let metadata = fs::metadata(input).map_err(|_| "The selected path is unavailable")?;
    let folder = if metadata.is_dir() {
        input
    } else if permit_file && metadata.is_file() {
        input.parent().ok_or("Selected file has no parent folder")?
    } else {
        return Err("The selected path is not a directory".into());
    };
    fs::canonicalize(folder).map_err(|_| "Cannot resolve the selected directory".into())
}

async fn finder(ctx: &ExtensionContext, release: Release) -> Result<(), String> {
    let reply = ctx
        .host(
            "host.selection.read",
            json!({"kind":"files","includeDirectories":true,"fallbackToCurrentDirectory":true}),
        )
        .await?;
    let selected = reply.as_array().ok_or("Invalid Finder selection")?;
    if selected.is_empty() || selected.len() > MAX_SELECTION {
        return Err(format!(
            "Select between 1 and {MAX_SELECTION} Finder items, or open a Finder folder"
        ));
    }
    let mut folders = BTreeSet::new();
    for item in selected {
        folders.insert(directory(
            item.as_str().ok_or("Invalid Finder path")?,
            true,
        )?);
    }
    let paths = folders
        .iter()
        .map(|path| path_text(path))
        .collect::<Result<Vec<_>, _>>()?;
    for path in paths {
        open_uri(ctx, release, "action/new_tab?path=", path).await?;
    }
    Ok(())
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum ConfigKind {
    Tab,
    Legacy,
}

impl ConfigKind {
    fn route(self) -> &'static str {
        match self {
            Self::Tab => "tab_config/",
            Self::Legacy => "launch/",
        }
    }

    fn folder(self) -> &'static str {
        match self {
            Self::Tab => "tab_configs",
            Self::Legacy => "launch_configurations",
        }
    }

    fn matches(self, extension: &str) -> bool {
        match self {
            Self::Tab => extension.eq_ignore_ascii_case("toml"),
            Self::Legacy => matches!(extension.to_ascii_lowercase().as_str(), "yml" | "yaml"),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Config {
    path: PathBuf,
    kind: ConfigKind,
    name: String,
}

fn config_name(path: &Path, kind: ConfigKind) -> Result<String, String> {
    let metadata = fs::symlink_metadata(path).map_err(|_| "Warp config is unavailable")?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return Err("Warp config must be a regular file of at most 64 KiB".into());
    }
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or("Invalid Warp config filename")?;
    let name = match kind {
        ConfigKind::Tab => stem.to_owned(),
        ConfigKind::Legacy => {
            // Warp's legacy URI accepts the config's name, not its path.
            let mut header = String::new();
            File::open(path)
                .map_err(|_| "Cannot open Warp config")?
                .take(64 * 1024 + 1)
                .read_to_string(&mut header)
                .map_err(|_| "Cannot read Warp config")?;
            if header.len() > 64 * 1024 {
                return Err("Warp config exceeds 64 KiB".into());
            }
            let value = header
                .lines()
                .find_map(|line| line.strip_prefix("name:"))
                .ok_or("Legacy Warp config must have a top-level name")?
                .trim();
            if value.starts_with('"') {
                serde_json::from_str::<String>(value)
                    .map_err(|_| "Unsupported legacy Warp config name")?
            } else if let Some(quoted) = value.strip_prefix('\'') {
                quoted
                    .strip_suffix('\'')
                    .ok_or("Unsupported legacy Warp config name")?
                    .replace("''", "'")
            } else if value.starts_with(['[', '{', '&', '*', '!', '|', '>']) {
                return Err("Unsupported legacy Warp config name".into());
            } else {
                value.split(" #").next().unwrap_or("").trim().to_owned()
            }
        }
    };
    if name.is_empty() || name.len() > 240 || name.contains(char::is_control) {
        return Err("Invalid Warp config name".into());
    }
    Ok(name)
}

fn scan_configs(home: &Path, release: Release) -> Result<Vec<Config>, String> {
    let mut configs = Vec::new();
    for kind in [ConfigKind::Tab, ConfigKind::Legacy] {
        let folder = home.join(release.config_dir()).join(kind.folder());
        let contents = match fs::read_dir(&folder) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err("Cannot read Warp's config directory".into()),
        };
        for item in contents.take(256).flatten() {
            if configs.len() >= MAX_CONFIGS {
                break;
            }
            let path = item.path();
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| kind.matches(ext))
            {
                if let Ok(name) = config_name(&path, kind) {
                    configs.push(Config { path, kind, name });
                }
            }
        }
    }
    configs.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.path.cmp(&b.path))
    });
    Ok(configs)
}

#[derive(Default, Deserialize, Serialize)]
struct Session {
    release: Release,
    query: String,
    configs: Vec<Config>,
    generation: u64,
}

fn config_view(session: &Session) -> Value {
    let mut actions = Vec::new();
    let mut rows = Vec::new();
    let query = session.query.to_lowercase();
    for (index, config) in session.configs.iter().enumerate() {
        if config.name.to_lowercase().contains(&query) {
            let id = format!("{}:{index}", session.generation);
            let title = format!("Launch in {}", session.release.name());
            actions.push(json!({"id":id,"title":title,"kind":"Action"}));
            rows.push(node("List.Item",
                json!({"id":id,"title":config.name,"subtitle":config.kind.folder(),"actionIds":[id]}), vec![]));
        }
    }
    if rows.is_empty() {
        rows.push(node("List.EmptyView", json!({
            "title": if session.configs.is_empty() { "No Warp configs found" } else { "No matching Warp configs" }
        }), vec![]));
    }
    sdk::view(
        "Open Tab Config",
        node(
            "List",
            json!({
                "searchText":session.query,"searchBarPlaceholder":"Search local Warp configs",
                "filtering":false,"__hasServerSearch":true
            }),
            rows,
        ),
        actions,
    )
}

fn directory_view(home: &Path) -> Value {
    sdk::view(
        "Open Directory",
        node(
            "Form",
            json!({"actionIds":["open-directory"]}),
            vec![node(
                "Form.TextField",
                json!({
                    "id":"path","title":"Directory","placeholder":"/absolute/path","value":home.to_str()
                }),
                vec![],
            )],
        ),
        vec![json!({"id":"open-directory","title":"Open in Warp","kind":"submit-form"})],
    )
}

impl Extension for Warp {
    fn id(&self) -> &'static str {
        "com.tezbar.native.warp"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation == RUN {
                let release = Release::read(&payload["preferences"]["warpApp"])?;
                require_warp(ctx, release).await?;
                match command {
                    "new-tab" => open_uri(ctx, release, "action/new_tab?path=", "~").await?,
                    "new-window" => open_uri(ctx, release, "action/new_window?path=", "~").await?,
                    FINDER => finder(ctx, release).await?,
                    DIRECTORY => {
                        *state = serde_json::to_value(Session {
                            release,
                            ..Session::default()
                        })
                        .map_err(|_| "Cannot store Warp session")?;
                        return Ok(directory_view(&home()?));
                    }
                    CONFIG => {
                        let root = home()?;
                        let configs =
                            tokio::task::spawn_blocking(move || scan_configs(&root, release))
                                .await
                                .map_err(|_| "Cannot load Warp configs")??;
                        let session = Session {
                            release,
                            configs,
                            ..Session::default()
                        };
                        let view = config_view(&session);
                        *state = serde_json::to_value(session)
                            .map_err(|_| "Cannot store Warp session")?;
                        return Ok(view);
                    }
                    _ => return Err("Unknown Warp command".into()),
                }
                return Ok(sdk::no_view(""));
            }

            if !matches!(command, DIRECTORY | CONFIG) {
                return Ok(sdk::unchanged());
            }
            let mut session: Session =
                serde_json::from_value(state.clone()).map_err(|_| "Reopen the Warp command")?;
            if command == CONFIG && matches!(operation, SEARCH | REFRESH) {
                if operation == SEARCH {
                    session.query = text(payload, "searchText").chars().take(128).collect();
                } else {
                    let root = home()?;
                    let release = session.release;
                    session.configs =
                        tokio::task::spawn_blocking(move || scan_configs(&root, release))
                            .await
                            .map_err(|_| "Cannot load Warp configs")??;
                }
                session.generation += 1;
                let view = config_view(&session);
                *state = serde_json::to_value(session).map_err(|_| "Cannot store Warp session")?;
                return Ok(view);
            }
            if operation != ACTION {
                return Ok(sdk::unchanged());
            }
            let action = text(payload, "actionId");
            require_warp(ctx, session.release).await?;
            if command == DIRECTORY {
                if action != "open-directory" {
                    return Err("Unknown Warp directory action".into());
                }
                let input = text(&payload["formValues"], "path").trim();
                let expanded = if input == "~" {
                    home()?
                } else if let Some(suffix) = input.strip_prefix("~/") {
                    home()?.join(suffix.trim_start_matches('/'))
                } else {
                    PathBuf::from(input)
                };
                let folder = directory(path_text(&expanded)?, false)?;
                open_uri(
                    ctx,
                    session.release,
                    "action/new_tab?path=",
                    path_text(&folder)?,
                )
                .await?;
            } else {
                let (generation, index) =
                    action.split_once(':').ok_or("Unknown Warp config action")?;
                let index = index
                    .parse::<usize>()
                    .map_err(|_| "Unknown Warp config action")?;
                let config = session
                    .configs
                    .get(index)
                    .filter(|config| {
                        generation.parse::<u64>().ok() == Some(session.generation)
                            && config
                                .name
                                .to_lowercase()
                                .contains(&session.query.to_lowercase())
                    })
                    .ok_or("Warp config action is stale")?;
                if config_name(&config.path, config.kind)? != config.name {
                    return Err("Warp config changed. Refresh the list.".into());
                }
                open_uri(ctx, session.release, config.kind.route(), &config.name).await?;
            }
            Ok(sdk::no_view(""))
        })
    }
}
