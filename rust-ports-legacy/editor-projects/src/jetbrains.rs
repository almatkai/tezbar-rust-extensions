use crate::{label, local_path, metadata, plain, text, Project, MAX_PROJECTS};
use glob::{glob, Pattern};
use roxmltree::Document;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use url::Url;

pub fn recent(prefs: &Value) -> Result<Vec<Project>, String> {
    let local = metadata::local_data()?;
    let common = local.join("JetBrains/Toolbox");
    let configured = expand(text(prefs, "toolsInstall"));
    let alternate = PathBuf::from(configured);
    let toolbox = if alternate.is_absolute() && alternate.join("channels").is_dir() {
        alternate
    } else {
        common
    };
    from_toolbox(&toolbox, prefs)
}

fn expand(value: &str) -> String {
    let home = metadata::home()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let local = dirs::data_local_dir()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let roaming = dirs::config_dir()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let value = if value == "~" || value.starts_with("~/") || value.starts_with("~\\") {
        format!("{home}{}", &value[1..])
    } else {
        value.into()
    };
    value
        .replace("$USER_HOME$", &home)
        .replace("${HOME}", &home)
        .replace("$HOME", &home)
        .replace("%LOCALAPPDATA%", &local)
        .replace("$LOCALAPPDATA", &local)
        .replace("%APPDATA%", &roaming)
        .replace("$APPDATA", &roaming)
}

fn from_toolbox(toolbox: &Path, prefs: &Value) -> Result<Vec<Project>, String> {
    let settings = metadata::json_file(&toolbox.join(".settings.json"))?.unwrap_or_default();
    let mut projects = Vec::new();
    let mut seen = HashMap::new();
    let mut channels: Vec<_> = fs::read_dir(toolbox.join("channels"))
        .map_err(|_| "Open JetBrains Toolbox and install an IDE to create the channel metadata")?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .take(256)
        .collect();
    channels.sort();
    for channel_path in channels {
        let Ok(Some(channel_data)) = metadata::json_file(&channel_path) else {
            continue;
        };
        let tool = &channel_data["tool"];
        let channel = &channel_data["channel"];
        let name = text(tool, "toolName");
        if !plain(name, 160) {
            continue;
        }
        let version = text(tool, "versionName");
        let group = if plain(version, 50) {
            format!("{name} {version}")
        } else {
            name.into()
        };
        let install = PathBuf::from(expand(text(channel, "installationDirectory")));
        let shell = values(&tool["extensions"])
            .find(|extension| extension["type"] == "shell")
            .map(|extension| text(extension, "name"))
            .filter(|name| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
            .unwrap_or_default();
        let app = launch_target(&install, shell);
        let patterns = config_patterns(tool, channel);
        let mut files_seen = HashSet::new();
        for pattern in patterns {
            let Ok(files) = glob(&pattern) else { continue };
            for path in files.filter_map(Result::ok).take(32) {
                if !files_seen.insert(path.clone()) {
                    continue;
                }
                let Ok(Some(xml)) = metadata::read(&path, 4 * 1024 * 1024) else {
                    continue;
                };
                for mut project in xml_entries(&xml, &group).into_iter().take(MAX_PROJECTS) {
                    if !local_path(&project.path) {
                        continue;
                    }
                    let project_settings = &settings["projects"][&project.path];
                    if !project_settings["hidden"].is_null() && project_settings["hidden"] != false
                    {
                        continue;
                    }
                    project.extra = shell.into();
                    project.app = app
                        .as_deref()
                        .and_then(Path::to_str)
                        .unwrap_or_default()
                        .into();
                    if prefs["fallback"] == true && !shell.is_empty() {
                        project.protocol = protocol(shell, &project.title);
                    }
                    let launch = text(project_settings, "launchMethod");
                    project.favorite = project_settings["favorite"] == true
                        && (launch.is_empty()
                            || launch == text(tool, "toolId")
                            || channel_path.file_stem().is_some_and(|stem| stem == launch));
                    if let Some(&index) = seen.get(&project.key) {
                        let current: &mut Project = &mut projects[index];
                        if current.timestamp < project.timestamp {
                            *current = project;
                        }
                    } else if projects.len() < MAX_PROJECTS {
                        seen.insert(project.key.clone(), projects.len());
                        projects.push(project);
                    }
                }
            }
        }
    }
    projects.sort_by_key(|project| std::cmp::Reverse(project.timestamp));
    Ok(projects)
}

fn values(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn config_patterns(tool: &Value, channel: &Value) -> Vec<String> {
    let properties = &channel["history"]["toolBuilds"][0]["tool"]["intelliJProperties"];
    let dirs: Vec<_> = values(&properties["directoryPatterns"])
        .filter_map(Value::as_str)
        .filter(|s| {
            let lower = s.to_ascii_lowercase();
            ![
                "/caches",
                "/logs",
                "/plugins",
                "\\caches",
                "\\logs",
                "\\plugins",
            ]
            .iter()
            .any(|part| lower.contains(part))
        })
        .map(expand)
        .filter(|p| Path::new(p).is_absolute() && !p.contains("**"))
        .collect();
    let filenames: Vec<_> = values(&properties["recentProjectsFilenames"])
        .filter_map(Value::as_str)
        .filter(|f| recent_filename(f))
        .collect();
    let mut patterns = Vec::new();
    for dir in dirs.into_iter().take(24) {
        let dir = dir.replace('\\', "/");
        for xml in &filenames {
            let xml = Pattern::escape(&xml.replace('\\', "/"));
            patterns.push(format!("{dir}/*/{xml}"));
            patterns.push(format!("{dir}/{xml}"));
        }
    }
    if let Some(dir) = values(&tool["extensions"])
        .find_map(|ext| ext["defaultConfigDirectories"]["idea.config.path"].as_str())
        .map(expand)
        .filter(|p| Path::new(p).is_absolute() && !p.contains("**"))
    {
        for xml in ["recentProjects.xml", "recentSolutions.xml"] {
            patterns.push(format!("{}/options/{xml}", dir.replace('\\', "/")));
        }
    }
    patterns
}

fn recent_filename(path: &str) -> bool {
    let mut parts = path.split(['/', '\\']);
    match (parts.next(), parts.next(), parts.next()) {
        (Some(file), None, None) | (Some("options"), Some(file), None) => {
            ["recentProjects.xml", "recentSolutions.xml"]
                .iter()
                .any(|known| file.eq_ignore_ascii_case(known))
        }
        _ => false,
    }
}

fn xml_entries(raw: &str, group: &str) -> Vec<Project> {
    let Ok(doc) = Document::parse(raw.trim_start_matches('\u{feff}')) else {
        return Vec::new();
    };
    doc.descendants()
        .filter(|node| node.has_tag_name("entry"))
        .filter_map(|entry| {
            let path = expand(entry.attribute("key")?);
            let info = entry
                .descendants()
                .find(|node| node.has_tag_name("RecentProjectMetaInfo"))?;
            let timestamp = info
                .children()
                .find(|node| {
                    node.has_tag_name("option")
                        && node.attribute("name") == Some("projectOpenTimestamp")
                })
                .and_then(|node| node.attribute("value"))
                .and_then(|s| s.parse().ok())
                .unwrap_or_default();
            let mut project = Project::new(&path, label("", &path), group);
            project.key = format!("{group}\n{path}");
            project.timestamp = timestamp;
            Some(project)
        })
        .collect()
}

fn launch_target(install: &Path, shell: &str) -> Option<PathBuf> {
    if !install.is_absolute() {
        return None;
    }
    if cfg!(windows) {
        if install
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && install.is_file()
        {
            return Some(install.into());
        }
        let candidates = [format!("{shell}64.exe"), format!("{shell}.exe")];
        candidates
            .iter()
            .map(|exe| install.join("bin").join(exe))
            .find(|exe| !shell.is_empty() && exe.is_file())
    } else {
        (install.extension().is_some_and(|ext| ext == "app") && install.is_dir())
            .then(|| install.into())
    }
}

fn protocol(shell: &str, name: &str) -> String {
    let mut url = Url::parse(&format!("jetbrains://{shell}/navigate/reference")).unwrap();
    url.query_pairs_mut().append_pair("project", name);
    url.into()
}

pub fn script(shell: &str, prefs: &Value) -> Option<PathBuf> {
    if cfg!(windows) || shell.is_empty() {
        return None;
    }
    let preferred = expand(text(prefs, "bin"));
    let toolbox = metadata::local_data().ok()?.join("JetBrains/Toolbox");
    let settings = metadata::json_file(&toolbox.join(".settings.json"))
        .ok()
        .flatten();
    let configured = settings
        .as_ref()
        .map(|s| expand(text(&s["shell_scripts"], "location")))
        .unwrap_or_default();
    let directory = if !configured.is_empty() {
        &configured
    } else if !preferred.is_empty() {
        &preferred
    } else {
        "/usr/local/bin"
    };
    let directory = Path::new(directory);
    let path = directory.join(shell);
    (directory.is_absolute() && path.is_file()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_channel_and_only_recent_project_xml() {
        let root = tempfile::tempdir().unwrap();
        let fixture = root.path();
        clear_fixture(fixture);
        let projects = from_toolbox(fixture, &json!({"fallback":true})).unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].title, "A & B");
        assert!(projects[0].protocol.ends_with("project=A+%26+B"));
        assert_eq!(projects[0].timestamp, 71);
    }

    fn clear_fixture(fixture: &Path) {
        fs::create_dir_all(fixture.join("channels")).unwrap();
        fs::create_dir_all(fixture.join("ide/options")).unwrap();
        let mut doc = String::from("<application><component><option><map>");
        for (name, timestamp) in [("A &amp; B", 71), ("Hidden", 95)] {
            doc.push_str(&format!("<entry key=\"{}/{name}\"><value><RecentProjectMetaInfo><option name=\"projectOpenTimestamp\" value=\"{timestamp}\"/></RecentProjectMetaInfo></value></entry>", fixture.display()));
        }
        doc.push_str("</map></option></component></application>");
        fs::write(fixture.join("ide/options/recentProjects.xml"), doc).unwrap();
        fs::write(
            fixture.join(".settings.json"),
            serde_json::to_vec(&json!({
                "projects":{format!("{}/Hidden", fixture.display()):{"hidden":true}}
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            fixture.join("channels/idea.json"),
            serde_json::to_vec(&json!({
                "channel":{"installationDirectory":fixture.join("IDE.app")},
                "tool":{"toolName":"IntelliJ IDEA","versionName":"2026.1","extensions":[
                    {"type":"shell","name":"idea"},
                    {"defaultConfigDirectories":{"idea.config.path":fixture.join("ide")}}
                ]}
            }))
            .unwrap(),
        )
        .unwrap();
    }
}
