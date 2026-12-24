use crate::{array, bounded, effect, entry, filtered, identifier, net, text, Catalog, BODY_LIMIT};
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::{
    fs::{self, DirEntry, File},
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const BASE: &str = "https://cursor.directory";
const MAX_RULES: usize = 1400;
const MAX_ENTRIES: usize = 1600;

fn rule_id(value: &str) -> bool {
    identifier(value, 200, |b| {
        b.is_ascii_alphanumeric() || b"-_".contains(&b)
    })
}

fn rule(value: &Value) -> Option<Value> {
    let slug = text(value, "slug");
    let title = text(value, "title").trim();
    let content = text(value, "content");
    if !rule_id(slug) || title.is_empty() || content.is_empty() || content.len() > BODY_LIMIT {
        return None;
    }
    let author = bounded(text(&value["author"], "name"), 160);
    let tags = array(&value["tags"])
        .take(20)
        .filter_map(Value::as_str)
        .map(|tag| bounded(tag, 60))
        .collect::<Vec<_>>()
        .join(", ");
    let count = value["count"]
        .as_u64()
        .map(|n| format!(" · {n} copies"))
        .unwrap_or_default();
    let body = format!("By {author}\n{tags}\n\n{content}");
    let mut row = entry(
        slug,
        title,
        &format!("{author}{count}"),
        &body,
        &format!("{BASE}/rules/{slug}"),
    );
    row["keywords"] = json!(tags);
    row["copy"] = json!(content);
    row["copyLabel"] = json!("Copy Rule");
    Some(row)
}

fn videos() -> Vec<Value> {
    let entries: Value = serde_json::from_str(include_str!("../data/cursor-videos.json"))
        .expect("pinned videos are valid JSON");
    array(&entries)
        .filter_map(|video| {
            let embed = Url::parse(text(video, "url")).ok()?;
            let id = embed.path().strip_prefix("/embed/")?;
            if embed.host_str() != Some("www.youtube.com") || id.len() != 11 || !rule_id(id) {
                return None;
            }
            Some(entry(
                id,
                text(video, "title"),
                text(&video["author"], "name"),
                text(video, "description"),
                &format!("https://www.youtube.com/watch?v={id}"),
            ))
        })
        .collect()
}

fn configured_dir(state: &Value, key: &str) -> Result<PathBuf, String> {
    let value = text(&state["preferences"], key).trim();
    let path = Path::new(value);
    if value.is_empty() || value.len() > 4096 || !path.is_absolute() || !path.is_dir() {
        return Err(if key == "projectsDirectory" {
            "Choose a Projects Directory in extension preferences"
        } else {
            "Choose an Exported Cursor Rules Directory in extension preferences"
        }
        .into());
    }
    path.canonicalize()
        .map_err(|_| "Could not resolve the configured directory".into())
}

fn plain_entry(item: &DirEntry) -> bool {
    let Ok(metadata) = item.metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !metadata.file_type().is_symlink()
}

fn local_rules(state: &Value) -> Vec<Value> {
    let Ok(root) = configured_dir(state, "exportDirectory") else {
        return vec![];
    };
    let Ok(items) = fs::read_dir(root) else {
        return vec![];
    };
    items
        .take(200)
        .filter_map(Result::ok)
        .filter_map(|item| {
            let name = item.file_name();
            let name = name.to_str()?;
            let stem = name
                .strip_suffix(".md")
                .or_else(|| name.strip_suffix(".mdc"))?;
            if stem.len() > 200 || !item.file_type().ok()?.is_file() || !plain_entry(&item) {
                return None;
            }
            let mut content = String::new();
            File::open(item.path())
                .ok()?
                .take(BODY_LIMIT as u64 + 1)
                .read_to_string(&mut content)
                .ok()?;
            if content.is_empty() || content.len() > BODY_LIMIT {
                return None;
            }
            let mut row = entry(&format!("local:{stem}"), stem, "Local rule", &content, "");
            row["copy"] = json!(content);
            row["copyLabel"] = json!("Copy Rule");
            Some(row)
        })
        .collect()
}

async fn rules(client: &Client, state: &mut Value) -> Result<(&'static str, Vec<Value>), String> {
    let all = text(&state["preferences"], "defaultCursorRulesList") == "all";
    if !state["catalog"].is_array() {
        let endpoint = net::endpoint(BASE, if all { "/api/" } else { "/api/popular/" })?;
        let from_provider = async {
            let data = net::json(client.get(endpoint), 8 * 1024 * 1024).await?;
            let records = data["data"]
                .as_array()
                .ok_or("Cursor Directory returned an unexpected catalog")?;
            Ok::<_, String>(
                records
                    .iter()
                    .take(MAX_RULES)
                    .filter_map(rule)
                    .collect::<Vec<_>>(),
            )
        }
        .await;
        let mut rows = local_rules(state);
        state["localOnly"] = json!(from_provider.is_err());
        match from_provider {
            Ok(remote) => rows.extend(remote),
            Err(error) if rows.is_empty() => return Err(error),
            Err(_) => {}
        }
        state["catalog"] = json!(rows);
    }
    let title = if state["localOnly"] == true {
        "Local Cursor Rules (directory unavailable)"
    } else if all {
        "Cursor Rules"
    } else {
        "Popular Cursor Rules"
    };
    Ok((title, filtered(&state["catalog"], text(state, "query"))))
}

fn git_marker(path: &Path) -> bool {
    let Ok(metadata) = path.join(".git").symlink_metadata() else {
        return false;
    };
    metadata.is_dir() || metadata.is_file()
}

fn projects(root: PathBuf) -> Result<Vec<Value>, String> {
    let mut pending = vec![(root.clone(), 0)];
    let mut projects = Vec::new();
    let mut visited = 0;
    while let Some((folder, depth)) = pending.pop() {
        let Ok(items) = fs::read_dir(folder) else {
            continue;
        };
        for item in items.take(MAX_ENTRIES - visited) {
            visited += 1;
            let Ok(item) = item else {
                continue;
            };
            if !item.file_type().is_ok_and(|kind| kind.is_dir()) || !plain_entry(&item) {
                continue;
            }
            let name = item.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with('.') || matches!(name, "node_modules" | "target") {
                continue;
            }
            let path = item.path();
            if git_marker(&path) {
                let relative = path
                    .strip_prefix(&root)
                    .map_err(|_| "Project escaped its configured root")?;
                let Some(project) = path
                    .to_str()
                    .filter(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
                else {
                    continue;
                };
                let id = format!("project-{}", projects.len());
                let mut row = entry(&id, name, &relative.to_string_lossy(), "", "");
                row["project"] = json!(project);
                row["copy"] = json!(project);
                row["copyLabel"] = json!("Copy Project Path");
                let modified = item
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                projects.push((modified, row));
            } else if depth < 2 {
                pending.push((path, depth + 1));
            }
        }
        if visited == MAX_ENTRIES {
            break;
        }
    }
    projects.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| text(&a.1, "subtitle").cmp(text(&b.1, "subtitle")))
    });
    Ok(projects.into_iter().map(|(_, row)| row).collect())
}

pub async fn open_project(ctx: &ExtensionContext, state: &Value, selected: &str) -> CoreResult {
    let root = configured_dir(state, "projectsDirectory")?;
    let target = Path::new(selected);
    let canonical = target
        .canonicalize()
        .map_err(|_| "Project no longer exists")?;
    if canonical != target
        || canonical == root
        || !canonical.starts_with(root)
        || !git_marker(&canonical)
    {
        return Err("Project no longer belongs to the configured directory".into());
    }
    let file_uri =
        Url::from_file_path(target).map_err(|_| "Could not encode the selected project path")?;
    if file_uri.host_str().is_some() {
        return Err("Opening a network project in Cursor is unsupported".into());
    }
    let target = format!("cursor://file{}", file_uri.path());
    effect(sdk::open(ctx, &target).await)
}

pub async fn load(client: &Client, command: &str, state: &mut Value) -> Catalog {
    match command {
        "index" => rules(client, state).await,
        "youtube" => {
            if !state["catalog"].is_array() {
                state["catalog"] = json!(videos());
            }
            Ok((
                "Cursor Videos",
                filtered(&state["catalog"], text(state, "query")),
            ))
        }
        "projects" => {
            if !state["catalog"].is_array() {
                state["catalog"] = json!(projects(configured_dir(state, "projectsDirectory")?)?);
            }
            Ok((
                "Cursor Projects",
                filtered(&state["catalog"], text(state, "query")),
            ))
        }
        _ => Err("Unknown Cursor Directory command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_oversized_and_path_like_rules() {
        assert!(rule(&json!({"slug":"../foo","title":"Foo","content":"text"})).is_none());
        assert!(
            rule(&json!({"slug":"foo","title":"Foo","content":"x".repeat(BODY_LIMIT+1)})).is_none()
        );
        let row = rule(&json!({"slug":"foo","title":"Foo","content":"~actual\nrule"})).unwrap();
        assert_eq!(row["copy"], "~actual\nrule");
    }

    #[test]
    fn preserves_pinned_video_order_and_strips_embed_tracking() {
        let rows = videos();
        assert_eq!(rows.len(), 13);
        assert_eq!(rows[0]["id"], "gqUQbjsYZLQ");
        assert_eq!(
            rows[10]["url"],
            "https://www.youtube.com/watch?v=_SN7fqSNThg"
        );
    }
}
