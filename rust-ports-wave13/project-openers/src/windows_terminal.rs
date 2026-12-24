//! Windows Terminal: open a profile, or a terminal in the folder selected in File Explorer.
//! Off Windows the module still compiles, but no command leads here.
#![cfg_attr(not(windows), allow(dead_code))]
use crate::launch::{terminal_argument, Launch};
use crate::{kit, places};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE_PACKAGES: &[&str] =
    &["Microsoft.WindowsTerminal_8wekyb3d8bbwe", "Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe"];
const MOST_WINDOWS: usize = 10;
const ADMINISTRATOR: &str = "Open as Administrator";
const GROUPS: [&str; 3] = ["Profiles", "Remote Servers", "Windows Subsystem for Linux"];

/// Which Windows Terminal is used, and where its settings are.
#[derive(Debug, PartialEq)]
struct Install {
    program: PathBuf,
    settings: PathBuf,
    /// A portable copy that was never started has no settings folder yet.
    unstarted: bool,
}

fn install(preferences: &Value) -> Result<Install, String> {
    let local = places::local_data();
    let unpackaged = local.join("Microsoft").join("Windows Terminal").join("settings.json");
    let chosen = ui::text(preferences, "windowsTerminalPath").trim();
    if !chosen.is_empty() {
        let folder = places::expand(chosen);
        let program = folder.join("wt.exe");
        if !places::present(&program) {
            return Err(format!(
                "There is no wt.exe in {}. Choose the Windows Terminal folder in the extension settings, or leave it empty.",
                folder.display()
            ));
        }
        let portable = folder.join(".portable").exists();
        let own = folder.join("settings").join("settings.json");
        let unstarted = portable && !own.is_file();
        let settings = if portable && !unstarted { own } else { unpackaged };
        return Ok(Install { program, settings, unstarted });
    }
    for package in STORE_PACKAGES {
        let settings = local.join("Packages").join(package).join("LocalState").join("settings.json");
        if settings.is_file() {
            let alias = local.join("Microsoft").join("WindowsApps").join(package).join("wt.exe");
            let program = Some(alias).filter(|path| places::present(path)).or_else(|| places::program("wt"));
            if let Some(program) = program {
                return Ok(Install { program, settings, unstarted: false });
            }
        }
    }
    let program = places::program("wt").ok_or(
        "Windows Terminal was not found. Install it from the Microsoft Store, or choose the folder of a portable copy in the extension settings.",
    )?;
    Ok(Install { program, settings: unpackaged, unstarted: false })
}

/// The settings file is JSON with comments and trailing commas; this removes both.
fn plain_json(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' if in_string => {
                out.push(c);
                out.extend(chars.next());
            }
            '"' => {
                in_string = !in_string;
                out.push(c);
            }
            _ if in_string => out.push(c),
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                out.push(' ');
            }
            ']' | '}' => {
                // `out` holds no comments, so a trailing comma is the last sign in it.
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Profile {
    guid: String,
    name: String,
    source: String,
    commandline: String,
    hidden: bool,
}

impl Profile {
    fn read(entry: &Value) -> Option<Self> {
        let text = |key: &str| ui::text(entry, key).to_owned();
        let mut profile = Self {
            guid: text("guid"),
            name: text("name"),
            source: text("source"),
            commandline: text("commandline"),
            hidden: entry["hidden"] == true,
        };
        if profile.name.is_empty() {
            profile.name = match profile.keywords() {
                _ if profile.guid.is_empty() => return None,
                "" => "Unnamed profile".into(),
                "cmd" => "Command Prompt".into(),
                _ => "PowerShell".into(),
            };
        }
        Some(profile)
    }

    fn key(&self) -> &str {
        if self.guid.is_empty() {
            &self.name
        } else {
            &self.guid
        }
    }

    fn is(&self, reference: &str) -> bool {
        !reference.is_empty() && (self.guid.eq_ignore_ascii_case(reference) || self.name == reference)
    }

    fn group(&self) -> &'static str {
        match self.source.as_str() {
            "Windows.Terminal.SSH" => GROUPS[1],
            "Windows.Terminal.Wsl" | "Microsoft.WSL" => GROUPS[2],
            _ => GROUPS[0],
        }
    }

    fn icon(&self) -> &'static str {
        match self.source.as_str() {
            "Windows.Terminal.SSH" => "Globe",
            "Windows.Terminal.Azure" => "Cloud",
            _ => "Terminal",
        }
    }

    /// Short names people type for the built-in shells.
    fn keywords(&self) -> &'static str {
        match self.guid.to_ascii_lowercase().as_str() {
            "{61c54bbd-c2c6-5271-96e7-009a87ff44bf}" | "{574e775e-4f2a-5b96-ac1e-a2962a402336}" => "pwsh powershell",
            "{0caa0dad-35be-5f56-a8ff-afceeeaa6101}" => "cmd",
            _ => "",
        }
    }
}

fn profiles(settings: &Value) -> Vec<Profile> {
    let list = settings["profiles"]["list"].as_array().or_else(|| settings["profiles"].as_array());
    list.into_iter().flatten().filter_map(Profile::read).collect()
}

/// Whether a `matchProfiles` entry takes a profile: one of its patterns has to cover a whole field.
fn takes(entry: &Value, profile: &Profile) -> Result<bool, String> {
    let fields = [("name", &profile.name), ("commandline", &profile.commandline), ("source", &profile.source)];
    for (key, value) in fields {
        let Some(pattern) = entry[key].as_str().filter(|pattern| !pattern.is_empty()) else { continue };
        let whole = regex::RegexBuilder::new(&format!("^(?:{pattern})$"))
            .size_limit(1024 * 1024)
            .build()
            .map_err(|_| format!("The pattern \"{}\" cannot be evaluated here.", ui::clean_line(pattern, 120)))?;
        if !value.is_empty() && whole.is_match(value) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Positions of the profiles a menu mentions, in order. `None` stands for "remaining profiles".
fn mentions(menu: &[Value], profiles: &[Profile], depth: usize, out: &mut Vec<Option<usize>>) -> Result<(), String> {
    for entry in menu.iter().take(1000) {
        match ui::text(entry, "type") {
            "profile" => {
                let wanted = ui::text(entry, "profile");
                out.extend(profiles.iter().position(|p| p.is(wanted)).map(Some));
            }
            "matchProfiles" => {
                for (index, profile) in profiles.iter().enumerate() {
                    if takes(entry, profile)? {
                        out.push(Some(index));
                    }
                }
            }
            "folder" if depth < 16 => {
                let inner = entry["entries"].as_array().map(Vec::as_slice).unwrap_or_default();
                mentions(inner, profiles, depth + 1, out)?;
            }
            "remainingProfiles" => out.push(None),
            _ => {}
        }
    }
    Ok(())
}

/// The order of the New Tab menu. "Remaining profiles" are those that no other entry of the
/// whole menu mentions, so all mentions are collected first.
fn menu_order(menu: &[Value], profiles: &[Profile]) -> Result<Vec<usize>, String> {
    let mut entries = Vec::new();
    mentions(menu, profiles, 0, &mut entries)?;
    let mentioned: HashSet<usize> = entries.iter().flatten().copied().collect();
    let mut seen = HashSet::new();
    Ok(entries
        .into_iter()
        .flat_map(|entry| match entry {
            Some(index) => vec![index],
            None => (0..profiles.len()).filter(|index| !mentioned.contains(index)).collect(),
        })
        .filter(|index| seen.insert(*index))
        .collect())
}

type Sections = Vec<(&'static str, Vec<Profile>)>;

/// Sections with their profiles, and a warning when the New Tab menu could not be followed.
fn sections(settings: &Value, by_menu: bool) -> (Sections, Option<String>) {
    let all = profiles(settings);
    let mut warning = None;
    if let Some(menu) = settings["newTabMenu"].as_array().filter(|_| by_menu) {
        match menu_order(menu, &all) {
            Ok(order) => {
                let ordered = order.iter().filter_map(|i| all.get(*i)).filter(|p| !p.hidden).cloned().collect();
                return (vec![(GROUPS[0], ordered)], None);
            }
            Err(reason) => warning = Some(reason),
        }
    }
    let groups = GROUPS
        .into_iter()
        .map(|title| (title, all.iter().filter(|p| !p.hidden && p.group() == title).cloned().collect::<Vec<_>>()))
        .filter(|(_, list)| !list.is_empty())
        .collect();
    (groups, warning)
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// A tab in the most recent window.
    Tab,
    Quake,
    Window,
    /// Wherever Windows Terminal's own settings say.
    Own,
}

fn profile_launch(program: &Path, profile: &str, place: Place, elevated: bool) -> Launch {
    let window: &[&str] = match place {
        Place::Tab => &["-w", "0"],
        Place::Quake => &["-w", "_quake"],
        Place::Window => &["-w", "-1"],
        Place::Own => &[],
    };
    let mut arguments: Vec<String> = window.iter().chain(&["new-tab", "-p"]).map(|a| (*a).to_owned()).collect();
    arguments.push(terminal_argument(profile));
    Launch {
        program: program.to_owned(),
        arguments,
        // Profiles without a starting folder take over the one of whoever starts them.
        folder: places::home(),
        elevated,
    }
}

fn folder_launch(program: &Path, folder: &str, quake: bool) -> Launch {
    let window: &[&str] = if quake { &["-w", "_quake"] } else { &[] };
    let mut arguments: Vec<String> = window.iter().chain(&["new-tab", "-d"]).map(|a| (*a).to_owned()).collect();
    arguments.push(terminal_argument(folder));
    Launch { program: program.to_owned(), arguments, folder: PathBuf::from(folder), elevated: false }
}

#[cfg(windows)]
use crate::launch::start;

#[cfg(not(windows))]
async fn start(launch: Launch) -> Result<(), String> {
    Err(format!("{} runs on Windows only", launch.program.display()))
}

async fn read_settings(path: PathBuf) -> Result<Value, String> {
    let shown = path.display().to_string();
    let text = tokio::task::spawn_blocking(move || {
        if path.metadata()?.len() > 8 * 1024 * 1024 {
            return Err(std::io::Error::other("the file is too large"));
        }
        std::fs::read_to_string(&path)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{shown} does not exist yet. Start Windows Terminal once, then press Refresh."),
        _ => format!("Could not read {shown}: {e}"),
    })?;
    serde_json::from_str(&plain_json(&text)).map_err(|e| format!("{shown} is not valid: {e}"))
}

/// The rows, or an explanation in their place, and a notice when something was not as asked.
fn rows(view: &mut View, install: &Install, data: &Value, preferences: &Value, query: &str) -> (Vec<Value>, Option<(String, String)>) {
    let quake = preferences["openProfilesInQuakeWindow"] == true;
    let (groups, warning) = sections(data, preferences["useNewTabMenu"] == true);
    let notice = if install.unstarted {
        Some(("This portable copy has no settings yet".into(), "Showing the usual ones. Start it once to create its own.".into()))
    } else {
        warning.map(|reason| ("New Tab menu order not used".into(), reason))
    };
    let default = ui::text(data, "defaultProfile");
    let program = install.program.to_string_lossy();
    let mut names: HashMap<&str, usize> = HashMap::new();
    for profile in groups.iter().flat_map(|(_, list)| list) {
        *names.entry(&profile.name).or_default() += 1;
    }
    let edit = view.action("Open settings.json", "edit", install.settings.to_string_lossy().as_ref());
    let mut left = kit::PAGE;
    let mut found = Vec::new();
    for (title, list) in &groups {
        let mut rows = Vec::new();
        for profile in list.iter().filter(|p| crate::search::contains(query, &format!("{} {}", p.name, p.keywords()))).take(left) {
            let mut open = |title: &str, place: &str| {
                let elevated = title == ADMINISTRATOR;
                view.action(title, "open", json!({"program": program, "profile": profile.key(), "place": place, "elevated": elevated}))
            };
            let first = if quake { open("Open in Quake Window", "quake") } else { open("Open in New Tab", "tab") };
            let administrator = open(ADMINISTRATOR, if quake { "quake" } else { "" });
            let actions = vec![first, open("Open in New Window", "window"), administrator, edit.clone()];
            // Two profiles may share a name; their command lines tell them apart.
            let twice = names.get(profile.name.as_str()).is_some_and(|n| *n > 1);
            let subtitle = if twice { ui::clean_line(&profile.commandline, 120) } else { String::new() };
            let mut row = ui::list_item(profile.key(), &profile.name, &subtitle, profile.is(default).then_some("Default"), actions);
            row["props"]["icon"] = json!(profile.icon());
            rows.push(row);
        }
        left -= rows.len();
        if !rows.is_empty() {
            found.push(ui::section(title, rows));
        }
    }
    if found.is_empty() {
        let reason = if query.is_empty() { "Every profile is hidden in the Windows Terminal settings." } else { "Try another name." };
        found.push(ui::empty("List.EmptyView", "No profiles found", reason, &[edit]));
    }
    (found, notice)
}

async fn show(state: &mut Value, preferences: &Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let general = [
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let loaded = match install(preferences) {
        Ok(install) => read_settings(install.settings.clone()).await.map(|data| (install, data)),
        Err(reason) => Err(reason),
    };
    let (rows, notice) = match &loaded {
        Ok((install, data)) => rows(&mut view, install, data, preferences, &query),
        Err(reason) => (vec![ui::empty("List.EmptyView", "Profiles are not available", reason, &general)], None),
    };
    let root = kit::list("Search all profiles…", rows, &general);
    let reply = kit::settled(view.finish(state, "Windows Terminal", root));
    match notice {
        Some((title, message)) => kit::with_notice(reply, &title, &message, false),
        None => reply,
    }
}

/// The folders to open for the selected items: a file stands for the folder it is in.
fn folders(selected: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    selected
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().or_else(|| item["path"].as_str()))
        .filter(|path| places::is_absolute_clean(Path::new(path)))
        .map(|path| if Path::new(path).is_dir() { path.to_owned() } else { places::parent(path) })
        .filter(|folder| seen.insert(places::key(folder)))
        .collect()
}

async fn open_selection(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let install = install(preferences)?;
    let ask = json!({"kind": "files", "includeDirectories": true, "fallbackToCurrentDirectory": true});
    let selected = ctx.host("host.selection.read", ask).await?;
    let folders = tokio::task::spawn_blocking(move || folders(&selected)).await.map_err(|e| e.to_string())?;
    if folders.is_empty() {
        return Err("Select a file or folder in File Explorer first".into());
    }
    if folders.len() > MOST_WINDOWS {
        return Err(format!("The selection is spread over {} folders. Select items from at most {MOST_WINDOWS}.", folders.len()));
    }
    let quake = preferences["openProfilesInQuakeWindow"] == true;
    for folder in &folders {
        start(folder_launch(&install.program, folder, quake)).await?;
    }
    kit::hide(ctx).await;
    Ok(sdk::no_view(&match folders.as_slice() {
        [one] => format!("Opened {} in Windows Terminal", places::display(one)),
        many => format!("Opened {} folders in Windows Terminal", many.len()),
    }))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    if command == "open-with-terminal" {
        return match op {
            "extension:run-command" => open_selection(ctx, preferences).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    match op {
        "extension:run-command" | "extension:search-text-changed" => {
            state["query"] = json!(ui::text(payload, "searchText"));
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "settings" => return kit::open_settings(ctx).await,
                "edit" => {
                    kit::effect(ctx, "host.shell.open", json!({"target": data})).await?;
                    return Ok(sdk::unchanged());
                }
                "open" => {
                    let place = match ui::text(&data, "place") {
                        "quake" => Place::Quake,
                        "window" => Place::Window,
                        "tab" => Place::Tab,
                        _ => Place::Own,
                    };
                    let program = Path::new(ui::text(&data, "program"));
                    start(profile_launch(program, ui::text(&data, "profile"), place, data["elevated"] == true)).await?;
                    kit::hide(ctx).await;
                    return Ok(ui::hud("Opened in Windows Terminal"));
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(state, preferences).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Value {
        serde_json::from_str(&plain_json(text)).unwrap()
    }

    #[test]
    fn comments_and_trailing_commas_are_removed_outside_strings() {
        let data = parse(concat!(
            "\u{feff}// top\n{ /* a, **/ \"url\": \"https://x/*y*/,]\", \"list\": [1, 2, /* last */ ],\n",
            " \"q\": \"a\\\"//b\", // end\n}",
        ));
        assert_eq!(data, json!({"url": "https://x/*y*/,]", "list": [1, 2], "q": "a\"//b"}));
        for broken in ["{\"a\": \"open", "/* never closed", "\"\\", "/", "]"] {
            assert!(serde_json::from_str::<Value>(&plain_json(broken)).is_err(), "{broken}");
        }
    }

    fn sample() -> Value {
        json!({
            "defaultProfile": "{B}",
            "profiles": {"list": [
                {"guid": "{a}", "name": "PowerShell", "commandline": "pwsh.exe"},
                {"guid": "{b}", "name": "Разработка", "source": "Git"},
                {"guid": "{c}", "name": "Ubuntu", "source": "Microsoft.WSL"},
                {"guid": "{d}", "name": "Old", "hidden": true},
                {"guid": "{e}", "name": "server", "source": "Windows.Terminal.SSH"},
                {"guid": "{f}", "name": "dev-1"},
            ]},
        })
    }

    fn names(settings: &Value, by_menu: bool) -> Vec<String> {
        sections(settings, by_menu).0.into_iter().flat_map(|(_, list)| list).map(|p| p.name).collect()
    }

    #[test]
    fn hidden_profiles_are_left_out_and_the_rest_grouped() {
        let (groups, warning) = sections(&sample(), true);
        let shape: Vec<_> = groups.iter().map(|(title, list)| (*title, list.len())).collect();
        assert_eq!(shape, [("Profiles", 3), ("Remote Servers", 1), ("Windows Subsystem for Linux", 1)]);
        assert_eq!(warning, None);
        assert!(profiles(&sample())[1].is("{B}"));
    }

    #[test]
    fn the_new_tab_menu_decides_the_order() {
        let mut settings = sample();
        settings["newTabMenu"] = json!([
            {"type": "folder", "name": "x", "entries": [{"type": "matchProfiles", "name": "dev-\\d"}]},
            {"type": "separator"},
            {"type": "remainingProfiles"},
            {"type": "profile", "profile": "Разработка"},
            {"type": "profile", "profile": "{D}"},
            {"type": "profile", "profile": "{missing}"},
            {"type": "matchProfiles", "source": "Windows\\..*"},
        ]);
        assert_eq!(names(&settings, true), ["dev-1", "PowerShell", "Ubuntu", "Разработка", "server"]);
        assert_eq!(names(&settings, false)[0], "PowerShell");
    }

    #[test]
    fn a_pattern_matches_whole_fields_only() {
        let profile = Profile { name: "PowerShell 7".into(), ..Profile::default() };
        assert_eq!(takes(&json!({"name": "PowerShell"}), &profile), Ok(false));
        assert_eq!(takes(&json!({"name": "a|PowerShell.*"}), &profile), Ok(true));
        assert_eq!(takes(&json!({"source": ".*"}), &profile), Ok(false));
        assert_eq!(takes(&json!({"name": ""}), &profile), Ok(false));
    }

    #[test]
    fn a_pattern_we_cannot_evaluate_keeps_the_usual_order() {
        let mut settings = sample();
        settings["newTabMenu"] = json!([{"type": "matchProfiles", "name": "(?!x).*"}]);
        let (groups, warning) = sections(&settings, true);
        assert_eq!(groups.len(), 3);
        assert!(warning.unwrap().contains("(?!x).*"));
    }

    #[test]
    fn odd_settings_do_not_panic() {
        for settings in [json!(null), json!({"profiles": 3}), json!({"newTabMenu": [1, {}]})] {
            assert_eq!(names(&settings, true), Vec::<String>::new());
        }
        assert_eq!(names(&json!({"profiles": [{}, 4, {"name": "A"}]}), true), ["A"]);
    }

    #[test]
    fn launches_keep_names_and_folders_whole() {
        let program = Path::new("wt.exe");
        let args = |place| profile_launch(program, "Мой; профиль", place, false).arguments;
        assert_eq!(args(Place::Tab), ["-w", "0", "new-tab", "-p", r"Мой\; профиль"]);
        assert_eq!(args(Place::Quake)[1], "_quake");
        assert_eq!(args(Place::Window)[1], "-1");
        let admin = profile_launch(program, "x", Place::Own, true);
        assert!(admin.elevated);
        assert_eq!(admin.arguments, ["new-tab", "-p", "x"]);
        assert_eq!(admin.folder, places::home());
        assert_eq!(folder_launch(program, r"C:\a b;c", true).arguments, ["-w", "_quake", "new-tab", "-d", r"C:\a b\;c"]);
    }

    #[test]
    fn a_selection_becomes_its_folders_once_each() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("Папка; с пробелом");
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("a.txt");
        std::fs::write(&file, "").unwrap();
        let found = folders(&json!([folder, file, {"path": temp.path()}, "relative", 5]));
        assert_eq!(found, [folder.to_str().unwrap(), temp.path().to_str().unwrap()]);
        assert!(folders(&Value::Null).is_empty());
    }
}
