//! The projects of Orca and their worktrees.
use super::cli::{branch, call};
use crate::kit::{self, array, line, note, tag, text, Fault, Page, Row, View};
use crate::places;
use serde_json::{json, Value};
use std::collections::HashMap;
use url::Url;

/// Where a project is in the browser. A name or token in the address of its remote is left out.
fn website(project: &Value) -> Option<String> {
    let known = &project["providerIdentity"];
    let (owner, repo) = (text(known, "owner"), text(known, "repo"));
    if text(known, "provider") == "github" && !owner.is_empty() && !repo.is_empty() {
        return Some(format!("https://github.com/{owner}/{repo}"));
    }
    let remote = text(&project["gitRemoteIdentity"], "remoteUrl").trim();
    let address = match remote.strip_prefix("git@").and_then(|rest| rest.split_once(':')) {
        Some((host, path)) => format!("https://{host}/{path}"),
        None => remote.to_owned(),
    };
    let mut url = Url::parse(&address).ok().filter(|url| matches!(url.scheme(), "https" | "http"))?;
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    let url = url.to_string();
    Some(url.strip_suffix(".git").map_or(url.clone(), str::to_owned))
}

fn worktree(raw: &Value) -> Value {
    let (name, branch, path) = (line(text(raw, "displayName")), branch(text(raw, "branch")), text(raw, "path"));
    let short = places::short(path);
    let title = [name.as_str(), branch, &short, text(raw, "id")].into_iter().find(|title| !title.is_empty()).unwrap_or_default().to_owned();
    json!({"id": raw["id"], "title": title, "branch": branch, "path": path, "main": raw["isMainWorktree"] == true, "pinned": raw["isPinned"] == true, "comment": line(text(raw, "comment"))})
}

fn projects(list: &Value, setups: &Value, worktrees: &Value) -> Vec<Value> {
    let mut paths: HashMap<&str, &str> = HashMap::new();
    for setup in array(&setups["setups"]).iter().filter(|setup| !text(setup, "path").is_empty()) {
        // The folder on this computer comes before those on others.
        if setup["hostId"] == "local" || !paths.contains_key(text(setup, "projectId")) {
            paths.insert(text(setup, "projectId"), text(setup, "path"));
        }
    }
    let mut trees: HashMap<&str, Vec<Value>> = HashMap::new();
    for raw in array(&worktrees["worktrees"]).iter().filter(|raw| raw["isArchived"] != true && !text(raw, "id").is_empty()) {
        trees.entry(text(raw, "projectId")).or_default().push(worktree(raw));
    }
    let build = |raw: &Value| {
        let id = text(raw, "id");
        let (owner, repo) = (text(&raw["providerIdentity"], "owner"), text(&raw["providerIdentity"], "repo"));
        let mut trees = trees.get(id).cloned().unwrap_or_default();
        trees.sort_by_cached_key(|tree| (tree["main"] != true, tree["pinned"] != true, text(tree, "title").to_lowercase()));
        let name = text(raw, "displayName");
        json!({
            "id": id, "name": line(if name.is_empty() { id } else { name }), "folder": raw["kind"] == "folder", "repo": if owner.is_empty() || repo.is_empty() { String::new() } else { format!("{owner}/{repo}") },
            "url": website(raw), "path": paths.get(id), "trees": trees,
        })
    };
    let mut rows: Vec<Value> = array(&list["projects"]).iter().filter(|raw| !text(raw, "id").is_empty()).map(build).collect();
    rows.sort_by_cached_key(|row| text(row, "name").to_lowercase());
    rows
}

pub async fn load(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    if screen["view"] != "projects" {
        return Ok(());
    }
    let (list, setups, worktrees) = tokio::join!(call(payload, &["project", "list"]), call(payload, &["project", "setups"]), call(payload, &["worktree", "list", "--limit", "200"]));
    let worktrees = worktrees?;
    screen["rows"] = projects(&list?, &setups?, &worktrees).into();
    screen["cut"] = json!(worktrees["truncated"] == true);
    Ok(())
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    if screen["view"] == "worktrees" { worktrees(screen, view) } else { list(screen, view) }
}

fn list(screen: &Value, view: &mut View) -> Page {
    let cut = screen["cut"] == true;
    let words = |row: &Value| {
        let trees = array(&row["trees"]).iter().map(|tree| format!("{} {}", text(tree, "title"), text(tree, "branch"))).collect::<Vec<_>>();
        format!("{} {}", ["name", "repo", "path", "id"].map(|key| text(row, key)).join(" "), trees.join(" "))
    };
    let (rows, more) = kit::matching(screen, words);
    let build = |row: &Value| {
        let (path, trees, folder) = (text(row, "path"), array(&row["trees"]), row["folder"] == true);
        // Orca cannot open a folder without git this way.
        let mut actions = match trees.first().filter(|_| !folder) {
            Some(tree) => vec![
                view.action("Focus in Orca", "focus", tree["id"].clone()),
                view.action("Show Worktrees", "push", json!({"view": "worktrees", "local": true, "name": row["name"], "rows": trees})),
            ],
            None => vec![view.action("Open Orca", "app", Value::Null)],
        };
        if !path.is_empty() {
            actions.push(view.action("Show Folder", "reveal", path));
        }
        if !text(row, "url").is_empty() {
            actions.push(view.action("Open in Browser", "open", text(row, "url")));
        }
        if !path.is_empty() {
            actions.push(kit::copy(view, "Copy Path", path, "Path copied"));
        }
        actions.push(kit::copy(view, "Copy Project ID", text(row, "id"), "ID copied"));
        kit::shortcut(view, &["cmd", "shift"], "c");
        actions.push(kit::refresh(view));
        let mark = match trees.len() {
            _ if folder => tag("Folder", kit::GRAY),
            0 if !cut => tag("No Worktree", kit::GRAY),
            0 | 1 => note(""),
            count => tag(format!("{count}{} worktrees", if cut { "+" } else { "" }), kit::BLUE),
        };
        let short = places::short(path);
        let subtitle = if path.is_empty() { text(row, "repo") } else { &short };
        Row { id: text(row, "id"), title: text(row, "name"), subtitle, icon: json!({"source": if folder { "📁" } else { "📦" }}), accessories: vec![mark], actions }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let ids = [view.action("Open Orca", "app", Value::Null), kit::refresh(view)];
    let mut children = kit::rows_or(rows, "No Projects", "No project matches. New ones are added in Orca.", &ids);
    if cut {
        let mut section = tezbar_port_kit::ui::section("Projects", children);
        section["props"]["subtitle"] = json!("Orca did not list all worktrees");
        children = vec![section];
    }
    Page::new("Orca Projects", kit::list(children, kit::searched("Search projects", screen, more)))
}

fn worktrees(screen: &Value, view: &mut View) -> Page {
    let (rows, more) = kit::matching(screen, |row| ["title", "branch", "path", "comment"].map(|key| text(row, key)).join(" "));
    let build = |row: &Value| {
        let (path, branch, title) = (text(row, "path"), text(row, "branch"), text(row, "title"));
        let mut actions = vec![view.action("Focus in Orca", "focus", row["id"].clone())];
        if !path.is_empty() {
            actions.push(view.action("Show Folder", "reveal", path));
            actions.push(kit::copy(view, "Copy Path", path, "Path copied"));
        }
        if !branch.is_empty() {
            actions.push(kit::copy(view, "Copy Branch", branch, "Branch copied"));
        }
        let short = places::short(path);
        let named = !branch.is_empty() && branch != title;
        let mut accessories = vec![tag(if row["main"] == true { "Main" } else { "" }, kit::BLUE), tag(if row["pinned"] == true { "Pinned" } else { "" }, kit::ORANGE)];
        if named {
            accessories.push(note(short.as_str()));
        }
        Row { id: text(row, "id"), title, subtitle: if named { branch } else { &short }, icon: json!({"source": "🌿"}), accessories, actions }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let rows = kit::rows_or(rows, "No Worktrees", "No worktree matches.", &[]);
    Page::new(format!("{}: Worktrees", text(screen, "name")), kit::list(rows, kit::searched("Search worktrees", screen, more)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_hold_no_credentials() {
        let of = |remote: &str| website(&json!({"gitRemoteIdentity": {"remoteUrl": remote}}));
        assert_eq!(of("https://name:s3cret@git.example.com/a/b.git").unwrap(), "https://git.example.com/a/b");
        assert_eq!(of("git@git.example.com:a/b.git").unwrap(), "https://git.example.com/a/b");
        for bad in ["", "ssh://git@x/y", "file:///srv/a", "/srv/a"] {
            assert_eq!(of(bad), None, "{bad}");
        }
        assert_eq!(website(&json!({"providerIdentity": {"provider": "github", "owner": "o", "repo": "r"}})).unwrap(), "https://github.com/o/r");
    }

    #[test]
    fn projects_are_joined_with_their_worktrees() {
        let list = json!({"projects": [{"id": "2", "displayName": "веб"}, {"id": "1", "displayName": "App", "kind": "folder"}, {"displayName": "no id"}]});
        let setups = json!({"setups": [{"projectId": "2", "hostId": "far", "path": "/far"}, {"projectId": "2", "hostId": "local", "path": "/srv/web"}, {"projectId": "2", "hostId": "other", "path": "/other"}]});
        let trees = json!({"worktrees": [
            {"id": "c", "projectId": "2", "displayName": "zeta"}, {"id": "b", "projectId": "2", "branch": "refs/heads/fix", "isPinned": true},
            {"id": "a", "projectId": "2", "path": "/srv/web", "isMainWorktree": true}, {"id": "d", "projectId": "2", "isArchived": true},
        ]});
        let rows = projects(&list, &setups, &trees);
        assert_eq!(rows.iter().map(|row| text(row, "name")).collect::<Vec<_>>(), ["App", "веб"]);
        assert_eq!(text(&rows[1], "path"), "/srv/web");
        assert_eq!(array(&rows[1]["trees"]).iter().map(|tree| text(tree, "title")).collect::<Vec<_>>(), ["/srv/web", "fix", "zeta"]);
        assert!(projects(&json!([]), &json!(1), &Value::Null).is_empty());
    }
}
