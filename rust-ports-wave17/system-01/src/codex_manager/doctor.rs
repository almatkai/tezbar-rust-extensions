//! The check of the configuration and the skills.
use super::{
    config::{self, Config, Problem, BLOCKS},
    shown,
    skills::{self, Skill},
    Places,
};
use crate::shared;
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::CoreResult;
use tezbar_port_kit::ui::{self, View};

#[derive(Debug, PartialEq)]
struct Issue {
    title: String,
    detail: String,
    error: bool,
    /// About `config.toml`, and not about the skills.
    config: bool,
}

impl Issue {
    fn new(title: impl Into<String>, detail: impl Into<String>, error: bool, config: bool) -> Self {
        Self { title: title.into(), detail: detail.into(), error, config }
    }

    fn level(&self) -> &'static str {
        if self.error { "ERROR" } else { "WARNING" }
    }
}

fn report(issues: &[Issue]) -> String {
    if issues.is_empty() {
        return "No issues found.".into();
    }
    issues.iter().map(|issue| format!("[{}] {} - {}", issue.level(), issue.title, issue.detail)).collect::<Vec<_>>().join("\n")
}

fn check_config(path: &Path) -> Vec<Issue> {
    let config = match Config::read(path) {
        Ok(config) => config,
        Err(Problem::Missing) => return vec![Issue::new("config.toml not found", shown(path), true, true)],
        Err(Problem::Invalid(reason)) => return vec![Issue::new("Invalid TOML", reason, true, true)],
        Err(Problem::Unreadable(reason)) => return vec![Issue::new("config.toml could not be read", reason, true, true)],
    };
    if config.block().is_none() {
        return vec![Issue::new("No MCP block found", format!("Expected {}", BLOCKS.join(", ")), false, true)];
    }
    let found = config.servers().into_iter().flat_map(|(name, server)| {
        let problems = config::problems(&name, &server).into_iter();
        problems.map(move |problem| Issue::new(format!("MCP {}", shared::line(&name)), problem, true, true)).collect::<Vec<_>>()
    });
    found.collect()
}

fn check_skills(path: &Path) -> Vec<Issue> {
    let skills = match skills::list(path) {
        Ok(Some(skills)) => skills,
        Ok(None) => return vec![Issue::new("Skills folder not found", shown(path), false, false)],
        Err(reason) => return vec![Issue::new("The skills folder could not be read", reason, true, false)],
    };
    let issue = |skill: &Skill, text: &str, error| Issue::new("Skill issue", format!("{}: {text}", shared::line(&skill.name)), error, false);
    let mut found = vec![];
    for (at, skill) in skills.iter().enumerate() {
        if let Err(reason) = skills::check_name(&skill.name) {
            found.push(issue(skill, &reason, true));
        }
        if !skill.file {
            found.push(issue(skill, "Missing SKILL.md.", true));
        }
        if skills[..at].iter().any(|other| other.name.eq_ignore_ascii_case(&skill.name)) {
            found.push(issue(skill, "Another skill has the same name.", false));
        }
    }
    let undescribed = skills.iter().filter(|skill| skill.file && !skill.described);
    found.extend(undescribed.map(|skill| Issue::new(format!("Skill {}", shared::line(&skill.name)), "The description at the start of SKILL.md is empty.", false, false)));
    found
}

pub async fn draw(state: &mut Value, places: &Places) -> CoreResult {
    let (config, folder) = (places.config.clone(), places.skills.clone());
    let checked = shared::blocking(move || {
        let mut issues = check_config(&config);
        issues.extend(check_skills(&folder));
        Ok((issues, config.is_file(), folder.is_dir()))
    });
    let (issues, has_config, has_skills) = checked.await?;
    let mut view = View::default();
    let copy = view.action("Copy Report", "copy", report(&issues));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    if issues.is_empty() {
        return Ok(shared::notice(state, view, "No issues found", "config.toml and the skills are in order.", &[copy, refresh]));
    }
    let open = has_config.then(|| view.action("Open Config.toml", "config", Value::Null));
    let folder = has_skills.then(|| view.action("Open Skills Folder", "reveal", places.skills.to_string_lossy().into_owned()));
    let rows = issues.iter().enumerate().map(|(at, issue)| {
        let mut actions: Vec<String> = if issue.config { open.clone() } else { folder.clone() }.into_iter().collect();
        actions.extend([copy.clone(), refresh.clone()]);
        let icon = if issue.error { "XMark" } else { "Warning" };
        let mut row = shared::row(&at.to_string(), &issue.title, &issue.detail, icon, &[issue.level().into()], &actions);
        shared::tint(&mut row, if issue.error { "red" } else { "yellow" });
        row
    });
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search issues", "actionIds": [copy, refresh]}), rows.collect());
    Ok(shared::finish(state, view, "Codex Doctor", root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn problems_are_found_and_reported() {
        let folder = tempfile::tempdir().unwrap();
        let (file, skills) = (folder.path().join("config.toml"), folder.path().join("skills"));
        assert_eq!((check_config(&file)[0].title.as_str(), check_skills(&skills)[0].title.as_str()), ("config.toml not found", "Skills folder not found"));

        fs::write(&file, "model = \"x\"\n").unwrap();
        assert_eq!(check_config(&file)[0].title, "No MCP block found");
        fs::write(&file, "[mcp_servers.a]\ncommand = \"x\"\n[mcp_servers.b]\nenv = { K = 1 }\n").unwrap();
        let found = check_config(&file);
        assert_eq!((found.len(), found[0].title.as_str()), (2, "MCP b"));
        assert_eq!(report(&found).lines().next(), Some("[ERROR] MCP b - Command is required."));

        for name in ["good", "Плохой", "empty", ".hidden"] {
            fs::create_dir_all(skills.join(name)).unwrap();
        }
        fs::write(skills.join("good/SKILL.md"), "---\nname: good\ndescription: Does things\n---\n").unwrap();
        fs::write(skills.join("Плохой/SKILL.md"), "# Заголовок\n").unwrap();
        let found = report(&check_skills(&skills));
        assert_eq!(found.lines().count(), 3, "{found}");
        assert!(found.contains("empty: Missing SKILL.md.") && found.contains("[WARNING] Skill Плохой") && !found.contains("good"));
        assert_eq!(report(&[]), "No issues found.");
    }
}
