use crate::platform;
use serde::Deserialize;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Debug, Deserialize)]
pub struct LaunchConfig {
    pub name: String,
    windows: Vec<Window>,
}

#[derive(Debug, Deserialize)]
struct Window {
    tabs: Vec<Tab>,
}

#[derive(Debug, Deserialize)]
struct Tab {
    title: Option<String>,
    layout: Pane,
}

#[derive(Debug, Deserialize)]
struct Pane {
    cwd: Option<String>,
    split_direction: Option<Direction>,
    #[serde(default)]
    commands: Vec<Command>,
    #[serde(default)]
    panes: Vec<Pane>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Horizontal,
    Vertical,
}

#[derive(Debug, Deserialize)]
struct Command {
    exec: String,
}

struct Surface {
    parent: usize,
    direction: Direction,
    directory: PathBuf,
    commands: Vec<String>,
}

fn append_pane(
    pane: &Pane,
    index: usize,
    inherited: Direction,
    template: Option<&Path>,
    output: &mut Vec<Surface>,
) -> Result<(), String> {
    let direction = pane.split_direction.unwrap_or(inherited);
    let directory = if let Some(template) = template {
        template.to_owned()
    } else if let Some(cwd) = pane.cwd.as_deref().filter(|path| !path.trim().is_empty()) {
        platform::expand_path(cwd)?
    } else {
        output[index].directory.clone()
    };
    output[index].directory = directory.clone();
    for command in &pane.commands {
        let command = command.exec.trim();
        if !command.is_empty() {
            output[index].commands.push(command.to_owned());
        }
    }
    for (i, child) in pane.panes.iter().enumerate() {
        if i == 0 {
            append_pane(child, index, direction, template, output)?;
        } else {
            let next = output.len();
            output.push(Surface {
                parent: index + 1,
                direction: child.split_direction.unwrap_or(direction),
                directory: directory.clone(),
                commands: Vec::new(),
            });
            append_pane(child, next, direction, template, output)?;
        }
    }
    Ok(())
}

impl LaunchConfig {
    pub fn parse(yaml: &str) -> Result<Self, String> {
        if yaml.len() > 48 * 1024 {
            return Err("A launch configuration must be at most 48 KiB".into());
        }
        let config: Self =
            serde_yaml::from_str(yaml).map_err(|err| format!("Invalid launch YAML: {err}"))?;
        if config.name.trim().is_empty()
            || config.name.contains('\0')
            || config.name.chars().count() > 160
        {
            return Err("Set a launch configuration name of up to 160 characters".into());
        }
        if config.windows.is_empty()
            || config.windows.len() > 12
            || config
                .windows
                .iter()
                .any(|window| window.tabs.is_empty() || window.tabs.len() > 24)
        {
            return Err("Provide 1–12 windows with 1–24 tabs each".into());
        }
        let mut pane_count = 0;
        let mut commands_size = 0;
        for window in &config.windows {
            for tab in &window.tabs {
                validate_pane(&tab.layout, 0, &mut pane_count, &mut commands_size)?;
                if tab
                    .title
                    .as_deref()
                    .is_some_and(|title| title.contains('\0'))
                {
                    return Err("Tab titles cannot contain a NUL character".into());
                }
            }
        }
        Ok(config)
    }

    pub fn key(&self) -> String {
        self.name
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-")
    }

    pub fn supports_override(&self) -> bool {
        let mut paths = HashSet::new();
        fn visit<'a>(pane: &'a Pane, paths: &mut HashSet<&'a str>) {
            if let Some(cwd) = pane
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|cwd| !cwd.is_empty())
            {
                paths.insert(cwd);
            }
            for child in &pane.panes {
                visit(child, paths);
            }
        }
        for window in &self.windows {
            for tab in &window.tabs {
                visit(&tab.layout, &mut paths);
            }
        }
        paths.len() <= 1
    }

    fn plan(
        &self,
        home: &Path,
        directory_override: Option<&Path>,
        activate: bool,
    ) -> Result<Vec<Vec<String>>, String> {
        let mut windows = Vec::new();
        for (index, window) in self.windows.iter().enumerate() {
            let base = if let Some(directory) = directory_override {
                directory.to_owned()
            } else if let Some(cwd) = window.tabs[0]
                .layout
                .cwd
                .as_deref()
                .filter(|cwd| !cwd.trim().is_empty())
            {
                platform::expand_path(cwd)?
            } else {
                home.to_owned()
            };
            let mode = if index == 0 { "reuse" } else { "window" };
            let mut args = header(mode, &base, &self.name, activate, window.tabs.len())?;
            for tab in &window.tabs {
                let mut panes = vec![Surface {
                    parent: 0,
                    direction: Direction::Vertical,
                    directory: base.clone(),
                    commands: Vec::new(),
                }];
                append_pane(
                    &tab.layout,
                    0,
                    Direction::Vertical,
                    directory_override,
                    &mut panes,
                )?;
                let title = tab
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| basename(&panes[0].directory));
                args.push(title.to_owned());
                args.push(panes.len().to_string());
                for pane in panes {
                    args.push(pane.parent.to_string());
                    args.push(
                        match pane.direction {
                            Direction::Horizontal => "down",
                            Direction::Vertical => "right",
                        }
                        .into(),
                    );
                    args.push(platform::path_text(&pane.directory)?.to_owned());
                    args.push(pane.commands.join(" && "));
                }
            }
            windows.push(args);
        }
        Ok(windows)
    }

    pub async fn run(
        &self,
        directory_override: Option<&Path>,
        activate: bool,
    ) -> Result<(), String> {
        if directory_override.is_some() && !self.supports_override() {
            return Err("This launch configuration has multiple working directories".into());
        }
        let home = dirs::home_dir().ok_or("Home directory is unavailable")?;
        let plan = self.plan(&home, directory_override, activate)?;
        for window in &plan {
            validate_paths(window)?;
        }
        for window in plan {
            run_window(&window).await?;
        }
        Ok(())
    }
}

fn validate_pane(
    pane: &Pane,
    depth: usize,
    count: &mut usize,
    size: &mut usize,
) -> Result<(), String> {
    *count += 1;
    if depth > 12 || *count > 128 {
        return Err("The launch configuration has too many nested panes".into());
    }
    if let Some(cwd) = pane.cwd.as_deref().filter(|cwd| !cwd.trim().is_empty()) {
        platform::expand_path(cwd)?;
    }
    for command in &pane.commands {
        *size += command.exec.len();
        if *size > 24 * 1024 || command.exec.contains('\0') {
            return Err("The launch configuration has invalid or excessive pane input".into());
        }
    }
    for child in &pane.panes {
        validate_pane(child, depth + 1, count, size)?;
    }
    Ok(())
}

fn basename(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("/")
}

fn header(
    mode: &str,
    directory: &Path,
    name: &str,
    activate: bool,
    count: usize,
) -> Result<Vec<String>, String> {
    Ok(vec![
        mode.into(),
        platform::path_text(directory)?.to_owned(),
        basename(directory).into(),
        name.into(),
        if activate { "yes" } else { "no" }.into(),
        count.to_string(),
    ])
}

fn validate_paths(args: &[String]) -> Result<(), String> {
    let mut offset = 6;
    for _ in 0..args[5].parse::<usize>().unwrap_or(0) {
        let count = args[offset + 1].parse::<usize>().unwrap_or(0);
        offset += 2;
        for _ in 0..count {
            let path = &args[offset + 2];
            if !Path::new(path).is_dir() {
                return Err(format!("Ghostty working directory does not exist: {path}"));
            }
            offset += 4;
        }
    }
    Ok(())
}

pub async fn open_at(path: &Path, tab: bool) -> Result<(), String> {
    let mut args = header(
        if tab { "tab" } else { "window" },
        path,
        basename(path),
        true,
        1,
    )?;
    args.extend([
        basename(path).into(),
        "1".into(),
        "0".into(),
        "right".into(),
        platform::path_text(path)?.into(),
        String::new(),
    ]);
    run_window(&args).await
}

async fn run_window(args: &[String]) -> Result<(), String> {
    let refs: Vec<_> = args.iter().map(String::as_str).collect();
    platform::apple(include_str!("ghostty_window.applescript"), &refs).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_nested_layout_and_keeps_paths_separate_from_commands() {
        let fixture = if cfg!(windows) {
            "C:/fixture/a '\" $HOME &"
        } else {
            "/fixture/a '\" $HOME &"
        };
        let yaml = format!("name: Test\nwindows:\n  - tabs:\n    - layout:\n        cwd: >-\n          {fixture}\n        commands: [{{exec: echo root}}]\n        panes:\n          - commands: [{{exec: echo merged}}]\n          - split_direction: horizontal\n            commands: [{{exec: echo split}}]\n  - tabs:\n    - layout: {{}}\n");
        let config = LaunchConfig::parse(&yaml).unwrap();
        assert!(config.supports_override());
        let plan = config.plan(Path::new(fixture), None, true).unwrap();
        assert_eq!(plan[0][0], "reuse");
        assert_eq!(plan[0][10], fixture);
        assert_eq!(plan[0][11], "echo root && echo merged");
        assert_eq!(&plan[0][12..16], ["1", "down", fixture, "echo split"]);
        assert_eq!(plan[1][0], "window");
    }

    #[test]
    fn rejects_invalid_yaml_and_excludes_multi_directory_layouts_from_repo_overrides() {
        assert!(LaunchConfig::parse("name: test\nwindows: []").is_err());
        let config = LaunchConfig::parse("name: Test\nwindows:\n  - tabs:\n    - layout: {cwd: ~/one}\n    - layout: {cwd: ~/two}\n").unwrap();
        assert!(!config.supports_override());
    }
}
