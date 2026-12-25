//! DeepWiki: opens the generated documentation of a GitHub repository, finds repositories that have
//! one, and copies all pages of it.
//!
//! deepwiki.com shows programs a browser check instead of its pages. The pages come from the public
//! server that DeepWiki runs for programs, `mcp.deepwiki.com`.
use crate::{
    kit::{self, Listing, Next, Panel},
    tab,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use url::Url;

const STORE: &str = "history";
const KEPT: usize = 100;
/// The answer holds the text twice, and the clipboard call must stay below 16 MB.
const MOST: usize = 28 * 1024 * 1024;
const MOST_COPIED: usize = 12 * 1024 * 1024;

// ---------------------------------------------------------------- Repositories

#[derive(Debug, PartialEq)]
struct Repository(String);

impl Repository {
    fn new(owner: &str, name: &str) -> Option<Self> {
        let plain = |part: &str| {
            let letters = part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            letters && (1..=100).contains(&part.len()) && !part.starts_with('.')
        };
        let name = name.trim_end_matches(".git");
        (plain(owner) && plain(name)).then(|| Self(format!("{owner}/{name}")))
    }

    /// Reads `owner/name`, or an address of GitHub or DeepWiki.
    fn read(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let wrong = || "Type owner/repository, or the address of a repository on GitHub or DeepWiki".to_owned();
        if let Some(url) = Url::parse(text).ok().filter(|url| matches!(url.scheme(), "https" | "http")) {
            let host = url.host_str().unwrap_or_default().trim_start_matches("www.").to_owned();
            if host != "github.com" && host != "deepwiki.com" {
                return Err(format!("{} is not a repository. {}", kit::clip(&host, 80), wrong()));
            }
            let mut parts = url.path_segments().into_iter().flatten().filter(|part| !part.is_empty());
            return parts.next().zip(parts.next()).and_then(|(owner, name)| Self::new(owner, name)).ok_or_else(wrong);
        }
        let (owner, name) = text.split_once('/').ok_or_else(wrong)?;
        Self::new(owner, name).ok_or_else(wrong)
    }

    fn wiki(&self) -> String {
        format!("https://deepwiki.com/{}", self.0)
    }

    fn github(&self) -> String {
        format!("https://github.com/{}", self.0)
    }
}

/// The argument, or the page in the front browser window.
async fn asked(payload: &Value) -> Result<String, String> {
    let typed = ui::text(&payload["argumentValues"], "repoIdentifier").trim().to_owned();
    if typed.is_empty() { tab::current().await } else { Ok(typed) }
}

async fn open(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let text = asked(payload).await?;
    let repository = Repository::read(&text)?;
    // The address of a single DeepWiki page is kept as it is.
    let whole = text.trim().starts_with("https://deepwiki.com/");
    ui::open_url(ctx, &if whole { text.trim().to_owned() } else { repository.wiki() }).await?;
    Ok(sdk::no_view(&format!("Opened {}", repository.0)))
}

// ---------------------------------------------------------------- Copying all pages

/// The answer of the server is one JSON message, bare or as an event.
fn message(body: &str) -> Option<Value> {
    let events = body.lines().filter_map(|line| line.strip_prefix("data:"));
    std::iter::once(body).chain(events).filter_map(|text| serde_json::from_str::<Value>(text.trim()).ok()).find(|value| value["id"] == 1)
}

/// The pages of a wiki as one text, and their number.
fn pages(answer: &Value, repository: &Repository) -> Result<(String, usize), String> {
    let result = &answer["result"];
    let text = kit::list(&result["content"]).iter().map(|part| ui::text(part, "text")).collect::<Vec<_>>().join("\n");
    if result["isError"] == true || !answer["error"].is_null() {
        let unknown = text.to_lowercase().contains("not found");
        return Err(if unknown {
            format!("DeepWiki has no documentation of {} yet. Open its DeepWiki page to have it made.", repository.0)
        } else {
            "DeepWiki could not send the documentation. Try again later.".into()
        });
    }
    let (mut out, mut count) = (String::with_capacity(text.len() + 4096), 0);
    for line in text.trim().lines() {
        if let Some(title) = line.strip_prefix("# Page: ") {
            if count > 0 {
                out.push_str("\n---\n\n");
            }
            count += 1;
            out.push_str("## Page: ");
            out.push_str(title);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if out.trim().is_empty() { Err(format!("DeepWiki has no text about {}", repository.0)) } else { Ok((out, count.max(1))) }
}

/// Copies the documentation and says how many pages it has.
async fn crawl(ctx: &ExtensionContext, repository: &Repository) -> Result<String, String> {
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "read_wiki_contents", "arguments": {"repoName": repository.0}}});
    let request = web::Request::post("https://mcp.deepwiki.com/mcp", call).header("Accept", "application/json, text/event-stream").limit(MOST).timeout(120);
    let body = request.send().await?.success()?.text();
    let answer = message(&body).ok_or("DeepWiki sent an answer this extension does not know")?;
    let (text, count) = pages(&answer, repository)?;
    if text.len() > MOST_COPIED {
        return Err(format!("The documentation of {} is too large for the clipboard", repository.0));
    }
    ui::copy_text(ctx, &text, "").await?;
    Ok(format!("Copied {count} {} of {}", if count == 1 { "page" } else { "pages" }, repository.0))
}

// ---------------------------------------------------------------- Search

struct Found {
    repository: Repository,
    description: String,
    stars: String,
}

fn found(entry: &Value) -> Option<Found> {
    let (owner, name) = ui::text(entry, "repo_name").split_once('/')?;
    let stars = match &entry["stargazers_count"] {
        Value::Number(number) => number.to_string(),
        Value::String(text) if text != "null" => ui::clean_line(text, 20),
        _ => String::new(),
    };
    Some(Found { repository: Repository::new(owner, name)?, description: ui::clean_line(ui::text(entry, "description"), 400), stars })
}

fn results(answer: &Value) -> Result<Vec<Found>, String> {
    let all = answer["indices"].as_array().ok_or("DeepWiki sent an answer this extension does not know")?;
    let mut unique: Vec<Found> = vec![];
    for entry in all.iter().filter_map(found) {
        if unique.iter().all(|known| known.repository != entry.repository) {
            unique.push(entry);
        }
    }
    Ok(unique)
}

fn row(view: &mut View, entry: &Found) -> Value {
    let (name, wiki, github) = (&entry.repository.0, entry.repository.wiki(), entry.repository.github());
    let record = json!({"repo_name": name, "description": entry.description, "stargazers_count": entry.stars});
    let actions = vec![
        view.act("Open in DeepWiki", "visit", record),
        view.act("Open in GitHub", "open", github.clone()),
        view.act("Crawl and Copy Docs", "crawl", name.clone()),
        view.act("Copy DeepWiki URL", "copy", wiki),
        view.act("Copy GitHub URL", "copy", github),
        view.act("Copy Org/repo", "copy", name.clone()),
    ];
    view.shortcut(&actions[2], "k", true);
    let mut row = ui::list_item(name, name, &entry.description, None, actions);
    if !entry.stars.is_empty() {
        row["props"]["accessories"] = json!([{"text": entry.stars, "icon": "raycast-star"}]);
    }
    let owner = name.split('/').next().unwrap_or_default();
    row["props"]["icon"] = json!({"source": format!("https://github.com/{owner}.png"), "fallback": "raycast-code"});
    row
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let search = kit::search(state).to_owned();
    let loaded = if search.is_empty() {
        sdk::read_store(ctx, STORE).await.map(|store| kit::list(&store["repositories"]).iter().filter_map(found).collect())
    } else {
        let address = format!("https://api.devin.ai/ada/list_public_indexes?search_repo={}", kit::encoded(&kit::clip(&search, 200)));
        web::Request::get(address).header("Accept", "*/*").json().await.and_then(|answer| results(&answer))
    };
    let (entries, trouble) = match loaded {
        Ok(entries) => (entries, None),
        Err(reason) => (vec![], Some(reason)),
    };
    let mut view = View::default();
    let limit = kit::limit(state);
    let rows: Vec<Value> = entries.iter().take(limit).map(|entry| row(&mut view, entry)).collect();
    let heading = if search.is_empty() { "History" } else { "Search Results" };
    let listing = Listing {
        title: "Search DeepWiki",
        hint: "Search indexed repositories, for example react",
        rows: if rows.is_empty() { rows } else { vec![ui::section(heading, rows)] },
        empty: match &trouble {
            Some(reason) => ("The Search Failed", reason),
            None if search.is_empty() => ("Type to Search", "Repositories you open are listed here."),
            None => ("No Repositories Found", "DeepWiki has no repository with this name."),
        },
        more: entries.len() > limit,
        ..Default::default()
    };
    Ok(kit::finish(view, state, listing))
}

/// Opens a repository and puts it at the top of the history.
async fn visit(ctx: &ExtensionContext, record: Value) -> CoreResult {
    let entry = found(&record).ok_or("This repository cannot be opened")?;
    ui::open_url(ctx, &entry.repository.wiki()).await?;
    let saved = sdk::update_store(ctx, STORE, move |store| {
        let mut all = vec![record.clone()];
        all.extend(kit::list(&store["repositories"]).iter().filter(|old| old["repo_name"] != record["repo_name"]).take(KEPT - 1).cloned());
        *store = json!({"repositories": all});
        Ok(())
    });
    Ok(match saved.await {
        Ok(_) => sdk::unchanged(),
        Err(_) => ui::toast("The page was opened, but the history could not be saved", "", false),
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "search-deepwiki" {
        return match (op, command) {
            ("extension:run-command", "open-deepwiki") => open(ctx, payload).await,
            ("extension:run-command", _) => Ok(sdk::no_view(&crawl(ctx, &Repository::read(&asked(payload).await?)?).await?)),
            _ => Ok(sdk::unchanged()),
        };
    }
    match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => result,
        Next::Draw(_) => show(ctx, state).await,
        Next::Act(verb, data) if verb == "crawl" => {
            let said = crawl(ctx, &Repository::read(data.as_str().unwrap_or_default())?).await?;
            Ok(ui::toast(&said, "", true))
        }
        Next::Act(_, record) => visit(ctx, record).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repositories_are_read() {
        for good in [
            "facebook/react", " facebook/react ", "https://github.com/facebook/react", "http://www.github.com/facebook/react/issues/1?x=2",
            "https://github.com/facebook/react.git", "https://deepwiki.com/facebook/react/2.1-x#y",
        ] {
            assert_eq!(Repository::read(good), Ok(Repository("facebook/react".into())), "{good}");
        }
        for bad in ["", "react", "/", "a/", "a/b/c", "a/../b", "..", "a/..", "https://github.com/facebook", "https://example.com/a/b", "а/б", "a/b?c", "a b/c"] {
            assert!(Repository::read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn answers_of_the_server_are_read() {
        let answer = json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": "# Page: Обзор\n\n# Обзор\nText\n\n# Page: Two\nMore"}]}});
        let repository = Repository("a/b".into());
        for body in [answer.to_string(), format!("event: message\r\ndata: {{\"id\": 9}}\r\ndata: {answer}\r\n\r\n")] {
            let (text, count) = pages(&message(&body).unwrap(), &repository).unwrap();
            assert_eq!((text.as_str(), count), ("## Page: Обзор\n\n# Обзор\nText\n\n\n---\n\n## Page: Two\nMore\n", 2));
        }
        assert!(message("<html>").is_none() && message("").is_none());
        let failed = |value: Value| pages(&value, &repository).unwrap_err();
        assert!(failed(json!({"result": {"isError": true, "content": [{"text": "Error: Repository not found."}]}})).contains("no documentation of a/b"));
        assert!(failed(json!({"error": {"message": "x"}})).contains("Try again"));
        assert!(failed(json!({"result": {}})).contains("no text"));
    }

    #[test]
    fn search_results_are_unique() {
        let answer = json!({"indices": [
            {"repo_name": "a/b", "description": null, "stargazers_count": 5}, {"repo_name": "a/b"}, {"repo_name": "no"},
            {"repo_name": "c/d", "description": "Привет\n👋", "stargazers_count": "null"}, 7,
        ]});
        let brief: Vec<_> = results(&answer).unwrap().into_iter().map(|e| (e.repository.0, e.description, e.stars)).collect();
        assert_eq!(brief, [("a/b".into(), "".into(), "5".into()), ("c/d".into(), "Привет 👋".into(), "".to_owned())]);
        assert!(results(&json!({"detail": "x"})).is_err());
    }
}
