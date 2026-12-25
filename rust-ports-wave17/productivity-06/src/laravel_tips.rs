//! Laravel Tips: the tips of the LaravelDaily repository on GitHub, at random or by search.
//!
//! The original starts a program that downloads them into a database. Here the extension does the
//! same work itself; a program of the user's own, set under "Binary Path", is still used.
use crate::kit::{self, Panel, Step, View};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const TREE: &str = "https://api.github.com/repos/LaravelDaily/laravel-tips/git/trees/master?recursive=1";
const RAW: &str = "https://raw.githubusercontent.com/LaravelDaily/laravel-tips/master";
const FILE: &str = "laravel-tips.json";

#[derive(Clone, Debug, PartialEq)]
struct Tip {
    title: String,
    content: String,
}

fn tips(saved: &Value) -> Vec<Tip> {
    let tip = |tip: &Value| Tip { title: kit::line(ui::text(tip, "title")), content: ui::text(tip, "content").to_owned() };
    kit::list(saved).iter().map(tip).filter(|tip| !tip.title.is_empty()).collect()
}

/// A tip is a heading of the third level and what follows, up to the next heading of that level or above.
fn split(text: &str) -> Vec<Tip> {
    let (mut found, mut current, mut code): (Vec<Tip>, Option<Tip>, bool) = (vec![], None, false);
    for line in text.lines() {
        code ^= line.trim_start().starts_with("```");
        let ends = !code && ["# ", "## ", "### "].iter().any(|mark| line.starts_with(mark));
        if ends {
            found.extend(current.take());
            current = line.strip_prefix("### ").map(|title| Tip { title: kit::line(title), content: String::new() });
        } else if let Some(tip) = &mut current {
            tip.content.push_str(line);
            tip.content.push('\n');
        }
    }
    found.extend(current);
    for tip in &mut found {
        tip.content = tip.content.trim().to_owned();
    }
    found.retain(|tip| !tip.title.is_empty() && !tip.content.is_empty());
    found
}

/// The files of the repository that hold tips.
fn files(tree: &Value) -> Vec<String> {
    let paths = kit::list(&tree["tree"]).iter().filter(|file| file["type"] == "blob").map(|file| ui::text(file, "path"));
    paths.filter(|path| path.ends_with(".md") && *path != "README.md").map(str::to_owned).take(60).collect()
}

// ---- Where the tips come from ----

struct Setup {
    program: Option<PathBuf>,
    storage: Option<PathBuf>,
    token: String,
}

impl Setup {
    fn read(payload: &Value) -> Result<Self, String> {
        let path = |name: &str, label: &str| match kit::preference(payload, name) {
            raw if raw.is_empty() => Ok(None),
            raw => Some(kit::expand_home(&raw)).filter(|path| path.is_absolute()).map(Some).ok_or(format!("Enter a full path as {label} in the extension settings")),
        };
        let token = match kit::preference(payload, "githubToken") {
            empty if empty.is_empty() => empty,
            _ => kit::key(payload, "githubToken", "GitHub token")?,
        };
        Ok(Setup { program: path("binaryPath", "Binary Path")?, storage: path("storagePath", "Storage Path")?, token })
    }

    fn file(&self, ctx: &ExtensionContext) -> PathBuf {
        self.storage.clone().unwrap_or_else(|| ctx.paths.data_dir.clone()).join(FILE)
    }

    async fn sync(&self, ctx: &ExtensionContext) -> Result<Vec<Tip>, String> {
        if let Some(program) = &self.program {
            self.start(program, &["sync"]).await?;
            return Ok(vec![]);
        }
        let tips = download(&self.token).await?;
        let rows: Vec<Value> = tips.iter().enumerate().map(|(i, tip)| json!({"id": i + 1, "title": tip.title, "content": tip.content})).collect();
        let (file, bytes) = (self.file(ctx), Value::Array(rows).to_string());
        kit::blocking(move || {
            let folder = file.parent().unwrap_or(Path::new("."));
            std::fs::create_dir_all(folder).map_err(|error| format!("The storage folder could not be created: {error}"))?;
            kit::replace_file(&file, bytes.as_bytes())
        })
        .await?;
        Ok(tips)
    }

    /// All saved tips. The first use downloads them.
    async fn all(&self, ctx: &ExtensionContext) -> Result<Vec<Tip>, String> {
        let file = self.file(ctx);
        let saved = kit::blocking(move || Ok(std::fs::read(file).ok())).await?;
        let saved = saved.and_then(|bytes| serde_json::from_slice(&bytes).ok()).map(|value| tips(&value)).unwrap_or_default();
        if saved.is_empty() { self.sync(ctx).await } else { Ok(saved) }
    }

    /// Runs the user's own program, which is asked in the same way as by the original.
    async fn ask(&self, program: &Path, words: &[&str]) -> Result<Vec<Tip>, String> {
        let folder = self.storage.clone().unwrap_or_else(|| kit::expand_home("~/.laravel"));
        if ![".db3", ".laraveltips.db3"].iter().any(|name| folder.join(name).exists()) {
            self.start(program, &["sync"]).await?;
        }
        let out = self.start(program, words).await?;
        if out.trim().is_empty() {
            return Ok(vec![]);
        }
        serde_json::from_str(&out).map(|value| tips(&value)).map_err(|_| "The program under Binary Path did not answer with tips".into())
    }

    async fn start(&self, program: &Path, words: &[&str]) -> Result<String, String> {
        let mut command = tokio::process::Command::new(program);
        command.args(["-o", "json", "-q"]);
        if let Some(storage) = &self.storage {
            command.arg("--path").arg(storage);
        }
        command.args(words).stdin(Stdio::null()).kill_on_drop(true);
        if !self.token.is_empty() {
            command.env("LARAVEL_TIPS_ACCESS_TOKEN", &self.token);
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let done = tokio::time::timeout(Duration::from_secs(120), command.output()).await.map_err(|_| "The program under Binary Path took too long")?;
        let done = done.map_err(|error| format!("The program under Binary Path could not be started: {error}"))?;
        if done.status.success() {
            return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
        }
        let mut said = String::from_utf8_lossy(&done.stderr).into_owned();
        if !self.token.is_empty() {
            said = said.replace(&self.token, "…");
        }
        Err(format!("The program under Binary Path failed: {}", kit::clip(&kit::line(&said), 200)))
    }
}

async fn download(token: &str) -> Result<Vec<Tip>, String> {
    let mut request = Request::get(TREE).header("Accept", "application/vnd.github+json").timeout(20);
    if !token.is_empty() {
        request = request.bearer(token);
    }
    let reply = request.send().await?;
    match reply.status {
        401 => return Err("GitHub rejected the token. Check it in the extension settings.".into()),
        403 | 429 => return Err("GitHub's limit of requests is reached. Add a GitHub token in the extension settings, or try again in an hour.".into()),
        _ => {}
    }
    let mut jobs = tokio::task::JoinSet::new();
    for (index, path) in files(&reply.success()?.json()?).into_iter().enumerate() {
        let address = format!("{RAW}/{}", path.split('/').map(kit::encode).collect::<Vec<_>>().join("/"));
        jobs.spawn(async move { Request::get(address).timeout(20).send().await?.success().map(|reply| (index, reply.text())) });
    }
    let mut texts = vec![];
    while let Some(done) = jobs.join_next().await {
        texts.push(done.map_err(|_| "The download failed unexpectedly")??);
    }
    texts.sort();
    let tips: Vec<Tip> = texts.iter().flat_map(|(_, text)| split(text)).collect();
    if tips.is_empty() { Err("GitHub returned no tips".into()) } else { Ok(tips) }
}

// ---- Screens ----

fn markdown(tip: &Tip) -> String {
    format!("## {}\n\n{}", tip.title, tip.content)
}

/// A number below `size` that differs from the last one, if there is another.
fn lucky(size: usize, last: Option<u64>) -> Result<usize, String> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|_| "The system's random source is not available")?;
    let size = u64::try_from(size.max(1)).unwrap_or(1);
    let others = last.filter(|last| *last < size && size > 1);
    let pick = match others {
        Some(last) => (last + 1 + u64::from(u32::from_le_bytes(bytes)) % (size - 1)) % size,
        None => u64::from(u32::from_le_bytes(bytes)) % size,
    };
    usize::try_from(pick).map_err(|_| "There are too many tips".into())
}

async fn random(ctx: &ExtensionContext, state: &mut Value, setup: &Setup) -> Result<Option<Tip>, String> {
    if let Some(program) = &setup.program {
        return Ok(setup.ask(program, &["random"]).await?.into_iter().next());
    }
    let tips = setup.all(ctx).await?;
    let pick = lucky(tips.len(), kit::top(state)["tip"].as_u64())?;
    kit::change_top(state, &json!({"tip": pick}));
    Ok(tips.get(pick).cloned())
}

async fn random_view(ctx: &ExtensionContext, state: &mut Value, setup: &Setup) -> Value {
    let mut view = View::default();
    match random(ctx, state, setup).await {
        Ok(Some(tip)) => {
            let next = view.act("Next Tip", "again", Value::Null);
            kit::finish(state, view, "Random Tip", kit::detail(&markdown(&tip), vec![], &[next]))
        }
        Ok(None) => kit::needs_settings(state, "No Tips", "Run Sync Tips to download them."),
        Err(reason) => kit::needs_settings(state, "The Tips Could Not Be Loaded", &reason),
    }
}

async fn find(ctx: &ExtensionContext, setup: &Setup, query: &str) -> Result<Vec<Tip>, String> {
    if let Some(program) = &setup.program {
        return setup.ask(program, &["search", query]).await;
    }
    // The original looks for the whole text, not for each word.
    let (mut tips, wanted) = (setup.all(ctx).await?, query.trim().to_lowercase());
    tips.retain(|tip| tip.title.to_lowercase().contains(&wanted) || tip.content.to_lowercase().contains(&wanted));
    Ok(tips)
}

async fn search_view(ctx: &ExtensionContext, state: &mut Value, setup: &Setup) -> Value {
    let mut view = View::default();
    let details = kit::top(state)["details"] == true;
    let found = match find(ctx, setup, &kit::query(state)).await {
        Ok(found) => found,
        Err(reason) => {
            let actions = [view.act("Try Again", "again", Value::Null), view.act("Open Settings", "settings", Value::Null)];
            return kit::notice(state, view, "Search Failed", &reason, &actions);
        }
    };
    if found.is_empty() {
        return kit::notice(state, view, "No Tips Found", "Try another word.", &[]);
    }
    let toggle = view.act("Toggle Details", "details", !details);
    let shown = found.len().min(kit::MAX_ROWS);
    let mut rows = vec![];
    for (index, tip) in found.iter().take(shown).enumerate() {
        let mut row = kit::row(&format!("tip-{index}"), &tip.title, "", "💡", &[], std::slice::from_ref(&toggle));
        if details {
            // Room for the longest tips there are; a longer text would make the view too large.
            kit::aside(&mut row, &kit::clip(&markdown(tip), 3 * kit::room(shown)), vec![]);
        }
        rows.push(row);
    }
    let mut heading = format!("Found {}", kit::count(found.len(), "tip"));
    if shown < found.len() {
        heading.push_str(&format!(", showing {shown}"));
    }
    let props = json!({"searchBarPlaceholder": "Search tips", "isShowingDetail": details});
    kit::finish(state, view, "Laravel Tips", ui::node("List", props, vec![ui::section(&heading, rows)]))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "sync" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        Setup::read(payload)?.sync(ctx).await?;
        return Ok(sdk::no_view("All tips have been synced"));
    }
    let root = if command == "random" { json!({"screen": "random"}) } else { json!({"screen": "search", "q": ""}) };
    match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, data) if verb == "details" => kit::change_top(state, &json!({"details": data})),
        _ => {}
    }
    let setup = match Setup::read(payload) {
        Ok(setup) => setup,
        Err(reason) => return Ok(kit::needs_settings(state, "Check the Settings", &reason)),
    };
    Ok(if command == "random" { random_view(ctx, state, &setup).await } else { search_view(ctx, state, &setup).await })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tips_end_at_the_next_heading() {
        let text = "## Models\n\n⬆️ [Up](README.md)\n\n### First\n\nText\n\n```php\n### not a tip\n```\n\n#### Part\nmore\n### Пустой\n### Second 🎉\nb\n## Other\nnot a tip";
        let tips = split(text);
        assert_eq!(tips.iter().map(|tip| tip.title.as_str()).collect::<Vec<_>>(), ["First", "Second 🎉"]);
        assert!(tips[0].content.starts_with("Text") && tips[0].content.ends_with("#### Part\nmore"));
        assert_eq!(tips[1].content, "b");
        assert!(split("").is_empty());
    }

    #[test]
    fn only_files_with_tips_are_loaded() {
        let tree = json!({"tree": [{"type": "blob", "path": "README.md"}, {"type": "blob", "path": "api.md"}, {"type": "tree", "path": "x.md"}, {"type": "blob", "path": "a.php"}, 1]});
        assert_eq!(files(&tree), ["api.md"]);
        assert!(files(&Value::Null).is_empty());
    }

    #[test]
    fn the_next_tip_is_another_one() {
        for _ in 0..50 {
            assert_eq!(lucky(2, Some(1)), Ok(0));
            assert!(lucky(5, Some(4)).is_ok_and(|pick| pick < 4) && lucky(3, Some(9)).is_ok_and(|pick| pick < 3));
        }
        assert_eq!((lucky(1, Some(0)), lucky(0, None)), (Ok(0), Ok(0)));
    }
}
