//! The streaming search of Sourcegraph: what it sends, and the results as this extension keeps them.
use super::client::{Fault, Source};
use crate::kit;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::ui;
use tokio::time::Instant;

pub const HITS: usize = 100;
const LINES: usize = 100;
const LONGEST: Duration = Duration::from_secs(50);
/// How long to wait for the total once the list is full.
const REST: Duration = Duration::from_secs(2);
const LARGEST: usize = 24 * 1024 * 1024;

/// The events in a stream of bytes, as pairs of a name and its data.
#[derive(Default)]
struct Events {
    bytes: Vec<u8>,
    name: String,
    data: String,
}

impl Events {
    fn push(&mut self, chunk: &[u8]) -> Vec<(String, String)> {
        let Some(end) = chunk.iter().rposition(|byte| *byte == b'\n') else {
            self.bytes.extend_from_slice(chunk);
            return vec![];
        };
        let mut whole = std::mem::take(&mut self.bytes);
        whole.extend_from_slice(&chunk[..=end]);
        self.bytes.extend_from_slice(&chunk[end + 1..]);
        let mut events = vec![];
        for line in String::from_utf8_lossy(&whole).lines() {
            if line.is_empty() {
                if !self.name.is_empty() || !self.data.is_empty() {
                    events.push((std::mem::take(&mut self.name), std::mem::take(&mut self.data)));
                }
            } else if let Some(name) = line.strip_prefix("event:") {
                self.name = name.trim().to_owned();
            } else if let Some(data) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.trim_start());
            }
        }
        events
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Content,
    Path,
    Symbol,
    Repository,
    Commit,
}

/// A line of a file, or a symbol in it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub text: String,
    pub note: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub kind: Kind,
    pub repository: String,
    /// The branch or tag, if the search was not about the default one.
    pub revision: String,
    pub path: String,
    pub title: String,
    pub note: String,
    pub url: String,
    pub places: Vec<Place>,
    /// The description of a repository or the message of a commit.
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub title: String,
    pub note: String,
    pub query: String,
}

/// Everything one search brought.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub query: String,
    pub pattern: String,
    pub hits: Vec<Hit>,
    pub count: u64,
    pub millis: u64,
    /// The search ended by itself.
    pub finished: bool,
    pub notes: Vec<String>,
    pub alert: String,
    /// Other queries the server proposes.
    pub proposed: Vec<Suggestion>,
    /// The query with one more filter.
    pub narrower: Vec<Suggestion>,
}

fn encoded(path: &str) -> String {
    path.split('/').map(sdk::encode_component).collect::<Vec<_>>().join("/")
}

/// The page of a repository, a file or a line.
fn page(repository: &str, revision: &str, path: &str) -> String {
    let mut page = format!("/{}", encoded(repository));
    if !revision.is_empty() {
        page.push_str(&format!("@{}", encoded(revision)));
    }
    if !path.is_empty() {
        page.push_str(&format!("/-/blob/{}", encoded(path)));
    }
    page
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{} {}", kit::grouped(count as f64), if count == 1 { one } else { many })
}

/// The lines of a match with their numbers, which the server counts from zero.
fn lines(found: &Value) -> Vec<(u64, String)> {
    let mut lines = vec![];
    for line in kit::list(&found["lineMatches"]) {
        lines.push((line["lineNumber"].as_u64().unwrap_or(0).saturating_add(1), ui::text(line, "line").to_owned()));
    }
    for chunk in kit::list(&found["chunkMatches"]) {
        let first = chunk["contentStart"]["line"].as_u64().unwrap_or(0).saturating_add(1);
        lines.extend((first..).zip(ui::text(chunk, "content").lines()).map(|(number, text)| (number, text.to_owned())));
    }
    lines.truncate(LINES);
    lines
}

fn hit(source: &Source, found: &Value) -> Option<Hit> {
    let text = |name: &str| ui::text(found, name).to_owned();
    let (repository, path) = (text("repository"), text("path"));
    let revision = match kit::list(&found["branches"]) {
        [only] => only.as_str().filter(|name| *name != "HEAD").unwrap_or_default().to_owned(),
        _ => String::new(),
    };
    let file = |kind: Kind, note: String, places: Vec<Place>| Hit {
        kind,
        title: path.clone(),
        note,
        url: source.link(&page(&repository, &revision, &path)),
        places,
        repository: repository.clone(),
        revision: revision.clone(),
        path: path.clone(),
        message: String::new(),
    };
    Some(match ui::text(found, "type") {
        "content" => {
            let places: Vec<Place> = lines(found)
                .into_iter()
                .map(|(number, text)| Place {
                    text: kit::clip(&ui::clean_line(&text, 2000), 400),
                    note: format!("Line {number}"),
                    url: source.link(&format!("{}?L{number}", page(&repository, &revision, &path))),
                })
                .collect();
            file(Kind::Content, plural(places.len(), "line", "lines"), places)
        }
        "path" => file(Kind::Path, "File".into(), vec![]),
        "symbol" => {
            let places: Vec<Place> = kit::list(&found["symbols"])
                .iter()
                .take(LINES)
                .map(|symbol| Place {
                    text: ui::clean_line(ui::text(symbol, "name"), 400),
                    note: [ui::text(symbol, "kind").to_lowercase(), ui::clean_line(ui::text(symbol, "containerName"), 200)].join(" ").trim().to_owned(),
                    url: source.link(ui::text(symbol, "url")),
                })
                .collect();
            file(Kind::Symbol, plural(places.len(), "symbol", "symbols"), places)
        }
        "repo" => {
            let mut notes: Vec<String> = ["fork", "archived", "private"].iter().filter(|name| found[**name] == true).map(|name| (*name).to_owned()).collect();
            if let Some(stars) = found["repoStars"].as_f64().filter(|stars| *stars > 0.0) {
                notes.insert(0, format!("{} stars", kit::grouped(stars)));
            }
            Hit {
                kind: Kind::Repository,
                title: repository.clone(),
                note: notes.join(", "),
                url: source.link(&page(&repository, &revision, "")),
                message: text("description"),
                repository,
                revision,
                ..Hit::default()
            }
        }
        "commit" => {
            let (id, message) = (text("oid"), text("message"));
            Hit {
                kind: Kind::Commit,
                title: kit::clip(&ui::clean_line(message.lines().next().unwrap_or_default(), 1000), 200),
                note: ui::clean_line(ui::text(found, "authorName"), 200),
                url: source.link(&format!("{}/-/commit/{}", page(&repository, "", ""), sdk::encode_component(&id))),
                message: kit::clip(&message, 20_000),
                revision: id,
                repository,
                ..Hit::default()
            }
        }
        // People and teams, which have no page to open.
        _ => return None,
    })
}

impl Found {
    /// Takes in one event. Answers whether it was the last.
    fn take(&mut self, source: &Source, event: &str, data: &Value) -> Result<bool, Fault> {
        match event {
            "matches" => {
                let room = HITS.saturating_sub(self.hits.len());
                self.hits.extend(kit::list(data).iter().filter_map(|found| hit(source, found)).take(room));
            }
            "progress" => {
                self.count = data["matchCount"].as_u64().unwrap_or(self.count);
                self.millis = data["durationMs"].as_u64().unwrap_or(self.millis);
                self.notes = kit::list(&data["skipped"]).iter().map(|skipped| ui::clean_line(ui::text(skipped, "title"), 200)).filter(|note| !note.is_empty()).collect();
            }
            "alert" => {
                let (title, body) = (ui::clean_line(ui::text(data, "title"), 200), ui::clean_line(ui::text(data, "description"), 400));
                self.alert = [title, body].join(". ").trim_matches(['.', ' ']).to_owned();
                let proposed = kit::list(&data["proposedQueries"]).iter().map(|proposed| Suggestion {
                    title: ui::clean_line(ui::text(proposed, "query"), 400),
                    note: ui::clean_line(ui::text(proposed, "description"), 200),
                    query: ui::text(proposed, "query").to_owned(),
                });
                self.proposed = proposed.filter(|suggestion| !suggestion.query.is_empty()).take(5).collect();
            }
            "filters" => {
                let mut filters: Vec<&Value> = kit::list(data).iter().filter(|filter| filter["count"].as_u64().is_some_and(|count| count > 1)).collect();
                filters.sort_by_key(|filter| std::cmp::Reverse(filter["count"].as_u64()));
                let narrower = filters.into_iter().take(3).map(|filter| {
                    let value = ui::clean_line(ui::text(filter, "value"), 300);
                    let count = filter["count"].as_u64().unwrap_or(0);
                    let query = format!("{} {value}", self.query.trim_end());
                    Suggestion { title: format!("Add {value}"), note: format!("{} results", kit::grouped(count as f64)), query }
                });
                self.narrower = narrower.collect();
            }
            "error" => {
                let reason = kit::clip(&ui::clean_line(ui::text(data, "message"), 1000), 300);
                return Err(format!("Sourcegraph: {}", if reason.is_empty() { "the search failed" } else { &reason }).into());
            }
            "done" => {
                self.finished = true;
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}

pub async fn find(source: &Source, query: &str, pattern: &str) -> Result<Found, Fault> {
    let path = format!("/.api/search/stream?q={}&v=V3&t={}&display=1500", sdk::encode_component(query), sdk::encode_component(pattern));
    let mut found = Found { query: query.to_owned(), pattern: pattern.to_owned(), ..Found::default() };
    let begun = Instant::now();
    let mut response = source.send(Method::GET, &path, None, LONGEST + Duration::from_secs(5)).await?;
    let (mut events, mut size, mut until) = (Events::default(), 0, begun + LONGEST);
    loop {
        let chunk = match tokio::time::timeout_at(until, response.chunk()).await {
            // The time is over: what has arrived is shown, marked as incomplete.
            Err(_) => return if found.hits.is_empty() { Err("The search took too long. Try a narrower one.".into()) } else { Ok(found) },
            Ok(Err(_)) => return Err("The connection dropped during the search.".into()),
            Ok(Ok(chunk)) => chunk,
        };
        let over = chunk.is_none();
        let bytes = chunk.unwrap_or_else(|| "\n\n".into());
        size += bytes.len();
        for (name, data) in events.push(&bytes) {
            let data = serde_json::from_str(&data).unwrap_or_default();
            if found.take(source, &name, &data)? {
                return Ok(found);
            }
        }
        if over {
            return Err("The search ended before it was complete. Try again.".into());
        }
        if size > LARGEST {
            return Ok(found);
        }
        if found.hits.len() == HITS {
            until = until.min(Instant::now() + REST);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source() -> Source {
        Source::new(&json!({}), true).unwrap()
    }

    #[test]
    fn events_survive_any_border() {
        let wire = "event: matches\r\ndata: [\"Привет\"]\r\n\r\nevent: done\ndata: {}\n\n";
        for size in 1..12 {
            let mut events = Events::default();
            let got: Vec<_> = wire.as_bytes().chunks(size).flat_map(|chunk| events.push(chunk)).collect();
            assert_eq!(got, [("matches".into(), "[\"Привет\"]".into()), ("done".into(), "{}".into())], "pieces of {size}");
        }
    }

    #[test]
    fn matches_become_hits_with_links() {
        let source = source();
        let content = json!({"type": "content", "repository": "github.com/a/b", "path": "src/два файла.rs", "branches": ["dev"],
            "chunkMatches": [{"content": "one\ntwo", "contentStart": {"line": 4}}], "lineMatches": [{"line": "zero", "lineNumber": 0}]});
        let hit = hit(&source, &content).unwrap();
        assert_eq!((hit.kind, hit.note.as_str(), hit.places.len()), (Kind::Content, "3 lines", 3));
        assert_eq!(hit.places[2], Place { text: "two".into(), note: "Line 6".into(), url: format!("{}?L6", hit.url) });
        assert_eq!(hit.url, "https://sourcegraph.com/github.com/a/b@dev/-/blob/src/%D0%B4%D0%B2%D0%B0%20%D1%84%D0%B0%D0%B9%D0%BB%D0%B0.rs");
        let head = super::hit(&source, &json!({"type": "path", "repository": "r", "path": "p", "branches": ["HEAD"]})).unwrap();
        assert_eq!((head.revision.as_str(), head.url.as_str()), ("", "https://sourcegraph.com/r/-/blob/p"));
        let commit = super::hit(&source, &json!({"type": "commit", "repository": "r", "oid": "abc", "message": "Fix 👋\n\nMore", "authorName": "Ann"})).unwrap();
        assert_eq!((commit.title.as_str(), commit.url.as_str()), ("Fix 👋", "https://sourcegraph.com/r/-/commit/abc"));
        assert_eq!(super::hit(&source, &json!({"type": "person"})), None);
        assert!(super::hit(&source, &json!({"type": "content", "chunkMatches": 7})).is_some());
    }

    #[test]
    fn a_search_collects_its_events() {
        let mut found = Found { query: "foo".into(), ..Found::default() };
        let mut take = |event: &str, data: Value| found.take(&source(), event, &data);
        let many: Vec<Value> = (0..150).map(|n| json!({"type": "path", "repository": "r", "path": format!("{n}")})).collect();
        assert_eq!(take("matches", json!(many)), Ok(false));
        take("progress", json!({"matchCount": 150, "durationMs": 1200, "skipped": [{"title": "result limit hit"}]})).unwrap();
        take("filters", json!([{"value": "lang:go", "count": 1}, {"value": "lang:rust", "count": 7}])).unwrap();
        take("alert", json!({"title": "No results", "description": "Try this", "proposedQueries": [{"query": "bar", "description": "Another"}, {}]})).unwrap();
        assert_eq!(take("done", json!({})), Ok(true));
        assert!(take("error", json!({"message": "bad query"})).unwrap_err().text().contains("bad query"));
        assert_eq!((found.hits.len(), found.count, found.finished), (HITS, 150, true));
        assert_eq!((found.notes, found.alert), (vec!["result limit hit".to_owned()], "No results. Try this".to_owned()));
        assert_eq!((found.proposed.len(), found.proposed[0].query.as_str()), (1, "bar"));
        assert_eq!((found.narrower.len(), found.narrower[0].query.as_str()), (1, "foo lang:rust"));
    }
}
