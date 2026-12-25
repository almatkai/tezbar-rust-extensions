//! What skills.sh and GitHub know about a skill.
use crate::{shared, transform::{json as text_json, yaml}};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web::Request};

const SITE: &str = "https://skills.sh";
const MOST: usize = 50;

pub fn page(skill: &Value) -> String {
    format!("{SITE}/{}/{}", encoded(ui::text(skill, "source")), sdk::encode_component(ui::text(skill, "skillId")))
}

/// Skills come from GitHub or from a web site.
pub fn repository(source: &str) -> Option<String> {
    let plain = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    match source.split('/').collect::<Vec<_>>()[..] {
        [owner, name] if plain(owner) && plain(name) => Some(format!("https://github.com/{owner}/{name}")),
        [host] if plain(host) && host.contains('.') => Some(format!("https://{host}")),
        _ => None,
    }
}

/// `owner/name` if the source is on GitHub.
fn github(source: &str) -> Option<&str> {
    repository(source).filter(|_| source.contains('/')).map(|_| source)
}

fn encoded(path: &str) -> String {
    path.split('/').map(sdk::encode_component).collect::<Vec<_>>().join("/")
}

pub async fn search(query: &str) -> Result<Vec<Value>, String> {
    let address = format!("{SITE}/api/search?q={}&limit={MOST}", sdk::encode_component(query));
    let reply = Request::get(address).timeout(15).follow().json().await?;
    let rows = reply["skills"].as_array().ok_or("skills.sh sent an answer that cannot be read")?;
    let mut seen = HashSet::new();
    let row = |row: &Value| {
        let (source, id) = (row["source"].as_str()?, row["skillId"].as_str()?);
        let key = format!("{source}/{id}");
        let name = row["name"].as_str().unwrap_or(id);
        seen.insert(key).then(|| json!({"source": source, "skillId": id, "name": name, "installs": row["installs"].as_u64().unwrap_or_default()}))
    };
    Ok(rows.iter().filter_map(row).take(MOST).collect())
}

/// `{"state": "available" | "pending" | "unverified", "rows": [{"label", "status", "url"}]}`
pub async fn audits(skill: &Value) -> Value {
    let (source, id) = (ui::text(skill, "source"), ui::text(skill, "skillId"));
    let address = format!("{SITE}/api/v1/skills/audit/{}/{}", encoded(source), sdk::encode_component(id));
    let Ok(reply) = Request::get(address).timeout(10).follow().json().await else {
        return json!({"state": "unverified", "rows": []});
    };
    parse_audits(&reply, &page(skill))
}

fn parse_audits(reply: &Value, page: &str) -> Value {
    let Some(rows) = reply["audits"].as_array() else {
        return json!({"state": "unverified", "rows": []});
    };
    let mut out: Vec<Value> = vec![];
    for row in rows {
        let label = ui::text(row, "provider").trim();
        let slug = ui::text(row, "slug").trim().to_lowercase();
        let slug = if slug.is_empty() { label.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-") } else { slug };
        if slug.is_empty() {
            continue;
        }
        let status = ui::text(row, "status").to_lowercase();
        let status = if matches!(status.as_str(), "pass" | "warn" | "fail") { status } else { "unknown".into() };
        let label = if label.is_empty() { slug.clone() } else { ui::clean_line(label, 100) };
        out.retain(|known| known["slug"] != slug.as_str());
        out.push(json!({"slug": slug, "label": label, "status": status, "url": format!("{page}/security/{}", sdk::encode_component(&slug))}));
    }
    json!({"state": if out.is_empty() { "pending" } else { "available" }, "rows": out})
}

/// Splits a SKILL.md into its head and its text.
pub fn parse_skill(text: &str) -> Value {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let found = shared::rx!(r"(?s)\A---[ \t]*\n(.*?)\n---[ \t]*(?:\n|\z)(.*)\z").captures(&text);
    let (head, body) = match &found {
        Some(found) => (yaml::parse(&format!("{}\n", &found[1])).ok(), &found[2]),
        None => (None, text.as_str()),
    };
    let head: Value = head.and_then(|head| serde_json::from_str(&text_json::to_json(&head)).ok()).unwrap_or_default();
    let tools = match &head["allowed-tools"] {
        Value::String(tool) => vec![tool.clone()],
        tools => shared::strings(tools),
    };
    json!({
        "description": head["description"].as_str(), "license": head["license"].as_str(),
        "compatibility": head["compatibility"].as_str(), "tools": tools, "body": body.trim_start(),
    })
}

async fn raw(source: &str, branch: &str, path: &str) -> Option<String> {
    let reply = Request::get(format!("https://raw.githubusercontent.com/{source}/{branch}/{}", encoded(path))).timeout(10).follow().send().await.ok()?;
    let page = reply.header("content-type").is_some_and(|kind| kind.contains("text/html"));
    (reply.ok() && !page).then(|| reply.text())
}

fn on_github(path: String, token: &str) -> Request {
    let request = Request::get(format!("https://api.github.com/repos/{path}")).header("Accept", "application/vnd.github+json").timeout(12).follow();
    if token.is_empty() { request } else { request.bearer(token) }
}

/// Folder names a skill may have, the likeliest first.
fn folder_names(skill: &Value) -> Vec<String> {
    let (source, id) = (ui::text(skill, "source"), ui::text(skill, "skillId"));
    let owner = source.split(['/', '-']).next().unwrap_or_default();
    let short = id.strip_prefix(owner).and_then(|rest| rest.strip_prefix('-')).unwrap_or(id);
    let mut names: Vec<String> = vec![];
    for name in [id, short, ui::text(skill, "name")] {
        if !name.is_empty() && !name.contains('/') && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// The best SKILL.md of a repository for the given folder names.
fn best_path(paths: &[&str], names: &[String]) -> Option<String> {
    for name in names {
        let mut found: Vec<&&str> = paths.iter().filter(|path| path.rsplit('/').nth(1) == Some(name)).collect();
        found.sort_by_key(|path| (path.split('/').any(|part| part.starts_with('.')), path.matches('/').count(), path.len()));
        if let Some(path) = found.first() {
            return Some((**path).to_owned());
        }
    }
    // A repository that is one single skill.
    (paths == ["SKILL.md"]).then(|| "SKILL.md".to_owned())
}

/// The SKILL.md of a skill as it is written.
pub async fn content(skill: &Value, token: &str) -> Option<String> {
    let source = github(ui::text(skill, "source"))?.to_owned();
    let names = folder_names(skill);
    let mut tasks = tokio::task::JoinSet::new();
    let paths = names.iter().flat_map(|name| [format!("skills/{name}/SKILL.md"), format!("{name}/SKILL.md")]);
    // The usual places need no request to the API, whose number is limited.
    for (at, path) in paths.enumerate() {
        let source = source.clone();
        tasks.spawn(async move { (at, raw(&source, "HEAD", &path).await) });
    }
    let mut found: Option<(usize, String)> = None;
    while let Some(result) = tasks.join_next().await {
        if let Ok((at, Some(text))) = result {
            if found.as_ref().is_none_or(|(best, _)| at < *best) {
                found = Some((at, text));
            }
        }
    }
    if let Some((_, text)) = found {
        return Some(text);
    }
    let tree = on_github(format!("{source}/git/trees/HEAD?recursive=1"), token).limit(16 * 1024 * 1024).json().await.ok()?;
    let files = tree["tree"].as_array()?.iter().filter(|row| row["type"] == "blob").filter_map(|row| row["path"].as_str());
    let files: Vec<&str> = files.filter(|path| *path == "SKILL.md" || path.ends_with("/SKILL.md")).collect();
    raw(&source, "HEAD", &best_path(&files, &names)?).await
}

/// Stars and the last change of the repository, or the note that GitHub wants a pause.
async fn stats(skill: &Value, token: &str) -> Value {
    let Some(source) = github(ui::text(skill, "source")) else { return Value::Null };
    match on_github(source.to_owned(), token).send().await {
        Ok(reply) if reply.ok() => reply.json().map(|about| json!({"stars": about["stargazers_count"].as_u64(), "pushed": about["pushed_at"].as_str()})).unwrap_or_default(),
        Ok(reply) if matches!(reply.status, 403 | 429) => json!({"limited": true}),
        _ => Value::Null,
    }
}

/// Everything the page of a skill shows.
pub async fn about(skill: &Value, token: &str) -> Value {
    let (content, stats, audits) = tokio::join!(content(skill, token), stats(skill, token), audits(skill));
    // The whole text is fetched again to copy it.
    let mut head = parse_skill(content.as_deref().unwrap_or_default());
    let body = shared::head(ui::text(&head, "body"), 150_000).to_owned();
    if let Some(head) = head.as_object_mut() {
        head.insert("body".into(), json!(body));
    }
    json!({"head": head, "stats": stats, "audits": audits})
}

/// The names of the skills whose folder on GitHub is not the installed one any more.
pub async fn outdated(lock: &Map<String, Value>, token: &str) -> HashSet<String> {
    let mut wanted: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    for (name, row) in lock {
        let (source, hash) = (ui::text(row, "source"), ui::text(row, "skillFolderHash"));
        if row["sourceType"] != "github" || hash.is_empty() || github(source).is_none() {
            continue;
        }
        let path = ui::text(row, "skillPath");
        let folder = path.strip_suffix("SKILL.md").unwrap_or(path).trim_end_matches('/');
        wanted.entry(source.to_owned()).or_default().push((name.clone(), folder.to_owned(), hash.to_lowercase()));
    }
    let mut tasks = tokio::task::JoinSet::new();
    for (source, skills) in wanted.into_iter().take(30) {
        let request = on_github(format!("{source}/git/trees/HEAD?recursive=1"), token).limit(16 * 1024 * 1024);
        tasks.spawn(async move {
            // Without an answer nothing is claimed about updates.
            let tree = request.json().await.ok().filter(|tree| tree["truncated"] != true)?;
            Some(changed(&tree, skills))
        });
    }
    let mut out = HashSet::new();
    while let Some(result) = tasks.join_next().await {
        out.extend(result.ok().flatten().unwrap_or_default());
    }
    out
}

fn changed(tree: &Value, skills: Vec<(String, String, String)>) -> Vec<String> {
    let rows = tree["tree"].as_array().map(Vec::as_slice).unwrap_or_default();
    let hash = |folder: &str| {
        let row = if folder.is_empty() { Some(tree) } else { rows.iter().find(|row| row["type"] == "tree" && row["path"] == folder) };
        row.and_then(|row| row["sha"].as_str())
    };
    skills.into_iter().filter(|(_, folder, old)| hash(folder).is_some_and(|new| new != old)).map(|(name, ..)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_file_is_split() {
        let about = parse_skill("\u{feff}---\r\nname: a\r\ndescription: |\r\n  Два\r\n  words\r\nallowed-tools: Bash\r\n---\r\n\r\n# Title\r\n");
        assert_eq!((ui::text(&about, "description"), ui::text(&about, "body"), &about["tools"]), ("Два\nwords\n", "# Title\n", &json!(["Bash"])));
        assert_eq!(ui::text(&parse_skill("no head"), "body"), "no head");
        let broken = parse_skill("---\na: [\n---\ntext");
        assert_eq!((ui::text(&broken, "body"), &broken["description"]), ("text", &Value::Null));
    }

    #[test]
    fn sources_become_links() {
        assert_eq!(repository("a-b/c.d").as_deref(), Some("https://github.com/a-b/c.d"));
        assert_eq!(repository("open.feishu.cn").as_deref(), Some("https://open.feishu.cn"));
        for odd in ["", "a", "a/b/c", "a b/c", "javascript:x", "a/"] {
            assert_eq!(repository(odd), None, "{odd}");
        }
    }

    #[test]
    fn audits_are_read_carefully() {
        let reply = json!({"audits": [{"provider": "Snyk", "slug": "snyk", "status": "PASS"}, {"provider": "Snyk", "slug": "snyk", "status": "fail"}, {"provider": "New One", "status": 5}, null, {}]});
        let audits = parse_audits(&reply, "https://skills.sh/a/b/c");
        assert_eq!(audits["rows"].as_array().unwrap().len(), 2);
        assert_eq!((&audits["rows"][0]["status"], &audits["rows"][1]["slug"], &audits["rows"][1]["status"]), (&json!("fail"), &json!("new-one"), &json!("unknown")));
        assert_eq!(audits["rows"][0]["url"], "https://skills.sh/a/b/c/security/snyk");
        assert_eq!(parse_audits(&json!({"audits": []}), "")["state"], "pending");
        assert_eq!(parse_audits(&json!([]), "")["state"], "unverified");
    }

    #[test]
    fn the_right_file_is_chosen() {
        let names = folder_names(&json!({"source": "acme-labs/kit", "skillId": "acme-review", "name": "Review"}));
        assert_eq!(names, ["acme-review", "review", "Review"]);
        let paths = [".hidden/review/SKILL.md", "SKILL.md", "deep/er/review/SKILL.md", "x/review/SKILL.md"];
        assert_eq!(best_path(&paths, &names).as_deref(), Some("x/review/SKILL.md"));
        assert_eq!(best_path(&["SKILL.md"], &names).as_deref(), Some("SKILL.md"));
        assert_eq!(best_path(&["SKILL.md", "b/SKILL.md"], &names), None);
    }

    #[test]
    fn only_a_known_other_number_is_an_update() {
        let tree = json!({"sha": "r1", "tree": [{"path": "skills/a", "type": "tree", "sha": "new"}, {"path": "skills/b", "type": "tree", "sha": "same"}]});
        let row = |name: &str, folder: &str, hash: &str| (name.to_owned(), folder.to_owned(), hash.to_owned());
        let rows = vec![row("a", "skills/a", "old"), row("b", "skills/b", "same"), row("gone", "skills/c", "x"), row("root", "", "r0")];
        assert_eq!(changed(&tree, rows), ["a", "root"]);
        assert!(changed(&Value::Null, vec![row("a", "a", "x")]).is_empty());
    }
}
