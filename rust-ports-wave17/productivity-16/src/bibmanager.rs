//! Papers in the database of bibmanager. The database is a Python pickle, which can run code, so
//! this port never opens it: the user's own Python and bibmanager read it and answer in JSON.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, process::Stdio, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::io::{AsyncRead, AsyncReadExt};

const HOMEPAGE: &str = "https://bibmanager.readthedocs.io/";
/// Stands before the answer, because bibmanager also prints messages of its own.
const MARK: &str = "TEZBAR-ANSWER:";
const LARGEST: usize = 48 * 1024 * 1024;

const LIST: &str = r#"
import json
import bibmanager.bib_manager as manager
import bibmanager.utils as tools

def keywords(entry):
    fields = tools.get_fields(entry.content)
    next(fields)
    for name, value, _ in fields:
        if name == "keywords":
            return [word.strip() for word in value.split(",") if word.strip()]
    return []

papers = []
for entry in manager.load():
    authors = entry.authors or []
    papers.append({
        "key": entry.key, "title": entry.title, "link": entry.adsurl, "code": entry.bibcode,
        "year": entry.year, "month": entry.month, "tags": list(entry.tags or []),
        "keywords": keywords(entry), "content": entry.content,
        "names": [tools.purify(author.last) for author in authors],
        "authors": tools.get_authors(authors) if authors else "",
        "pdf": tools.BM_PDF() + entry.pdf if entry.pdf is not None else None,
    })
print("\nTEZBAR-ANSWER:" + json.dumps(papers))
"#;

const FETCH: &str = r#"
import json
import sys
import bibmanager.bib_manager as manager
import bibmanager.pdf_manager as papers
import bibmanager.utils as tools

key = sys.argv[1]
entry = manager.find(key=key)
if entry is None:
    sys.exit("The paper is not in the database any more")
if entry.pdf is None:
    if entry.bibcode is None:
        sys.exit("The entry has no ADS bibcode, which is needed to find the PDF")
    papers.fetch(entry.bibcode, replace=False)
    entry = manager.find(key=key)
if entry is None or entry.pdf is None:
    sys.exit("No PDF was found for this paper")
print("\nTEZBAR-ANSWER:" + json.dumps(tools.BM_PDF() + entry.pdf))
"#;

struct Papers;

/// The program in the settings; `~` stands for the home folder.
fn python(raw: &str, home: Option<PathBuf>) -> Result<PathBuf, Fault> {
    if raw.is_empty() {
        return Err(Fault::setup("Python Needed", "Enter the location of the Python that has bibmanager in the extension settings."));
    }
    Ok(match raw.strip_prefix('~') {
        Some(rest) if rest.starts_with(['/', '\\']) => home.unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(raw),
    })
}

async fn listen(mut from: impl AsyncRead + Unpin, most: usize) -> Vec<u8> {
    // On the heap: inside the future the buffer would be copied through every layer, and the main thread of Windows has a small stack.
    let (mut kept, mut buffer) = (vec![], vec![0_u8; 16 * 1024]);
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        if kept.len() < most {
            kept.extend(buffer.iter().take(count));
        }
    }
    kept
}

/// Why the script stopped: the last line that Python wrote.
fn trouble(errors: &str) -> Fault {
    let last = errors.lines().map(kit::line).rfind(|line| !line.is_empty()).unwrap_or_else(|| "Python gave no reason.".into());
    if last.starts_with("ModuleNotFoundError") && last.contains("'bibmanager'") {
        return Fault::setup("Bibmanager Was Not Found", "The Python in the extension settings does not have bibmanager. Enter the location of the Python that you installed it with.").with("Open the Page of Bibmanager", "open", HOMEPAGE);
    }
    if last.starts_with("EOFError") {
        return Fault::titled("Bibmanager Has a Question", "It can only be answered in a terminal. Run \"bibm fetch\" there for this paper.");
    }
    Fault::titled("Bibmanager Did Not Finish", last)
}

fn answer(output: &[u8]) -> Option<Value> {
    let output = String::from_utf8_lossy(output);
    serde_json::from_str(output.lines().rfind(|line| line.starts_with(MARK))?.strip_prefix(MARK)?).ok()
}

/// Runs one of the two scripts above with the user's Python, without a shell and without input.
async fn run(ctx: &ExtensionContext, payload: &Value, script: &str, argument: Option<&str>, seconds: u64) -> Result<Value, Fault> {
    let program = python(&kit::pref(payload, "python"), dirs::home_dir())?;
    let folder = ctx.paths.data_dir.clone();
    tokio::fs::create_dir_all(&folder).await.map_err(|_| "Tezbar could not prepare the folder of this extension")?;
    let mut command = tokio::process::Command::new(&program);
    command.arg("-c").arg(script).args(argument);
    // Python also looks for modules in the current folder; this one belongs to the extension.
    command.current_dir(folder).env("PYTHONIOENCODING", "utf-8").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|_| Fault::setup("Python Was Not Found", format!("There is no program at {}. Enter the location of your Python in the extension settings.", kit::line(&program.to_string_lossy()))))?;
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else { return Err("Python did not start".into()) };
    let work = async { tokio::join!(child.wait(), listen(out, LARGEST), listen(err, 256 * 1024)) };
    let late = || Fault::titled("Bibmanager Took Too Long", format!("It was stopped after {seconds} seconds. Try it in a terminal."));
    let (status, out, err) = tokio::time::timeout(Duration::from_secs(seconds), work).await.map_err(|_| late())?;
    if !status.is_ok_and(|status| status.success()) {
        return Err(trouble(&String::from_utf8_lossy(&err)));
    }
    answer(&out).ok_or_else(|| Fault::titled("Unexpected Answer", "The answer of bibmanager could not be read."))
}

/// A word of the search. `+` stands for a space inside it; a point in front means only tags.
fn weight(paper: &Value, word: &str) -> u32 {
    let (only_tags, word) = word.strip_prefix('.').map_or((false, word), |tag| (true, tag));
    let word = word.replace('+', " ").to_lowercase();
    let has = |value: &Value| match value {
        Value::Array(all) => all.iter().filter_map(Value::as_str).any(|one| one.to_lowercase().contains(&word)),
        other => kit::id(other).to_lowercase().contains(&word),
    };
    let fields: &[(&str, u32)] = if only_tags { &[("tags", 2)] } else { &[("key", 5), ("names", 4), ("keywords", 4), ("year", 3), ("tags", 2), ("title", 1)] };
    fields.iter().filter(|(field, _)| has(&paper[*field])).map(|(_, weight)| weight).sum()
}

/// The papers that fit every word, the best ones first.
fn found<'a>(papers: &'a [Value], query: &str) -> Vec<&'a Value> {
    let words: Vec<&str> = query.split_whitespace().filter(|word| !word.trim_matches(['.', '+']).is_empty()).collect();
    let mut fitting: Vec<(u32, &Value)> = papers
        .iter()
        .filter_map(|paper| {
            let weights: Vec<u32> = words.iter().map(|word| weight(paper, word)).collect();
            weights.iter().all(|weight| *weight > 0).then(|| (weights.iter().sum(), paper))
        })
        .collect();
    fitting.sort_by_key(|(weight, _)| std::cmp::Reverse(*weight));
    fitting.into_iter().map(|(_, paper)| paper).collect()
}

fn published(paper: &Value) -> String {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let month = paper["month"].as_u64().and_then(|month| usize::try_from(month).ok()?.checked_sub(1)).and_then(|month| MONTHS.get(month)).unwrap_or(&"");
    paper["year"].as_i64().map(|year| format!("{month} {year}").trim().to_owned()).unwrap_or_default()
}

/// The panel beside the list.
fn panel(paper: &Value) -> Value {
    const PREFIX: &str = "List.Item.Detail.Metadata";
    let tags = |title: &str, words: &Value| {
        let words: Vec<Value> = array(words).iter().filter_map(Value::as_str).take(100).map(|word| ui::node(&format!("{PREFIX}.TagList.Item"), json!({"text": kit::line(word)}), vec![])).collect();
        (!words.is_empty()).then(|| ui::node(&format!("{PREFIX}.TagList"), json!({"title": title}), words))
    };
    let link = web_link(paper).map(|link| ui::node(&format!("{PREFIX}.Link"), json!({"title": "SAO/NASA ADS", "text": kit::line(text(paper, "code")), "target": link}), vec![]));
    let date = Some(published(paper)).filter(|date| !date.is_empty()).map(|date| ui::node(&format!("{PREFIX}.Label"), json!({"title": "Publication Date", "text": date}), vec![]));
    let facts: Vec<Value> = [tags("Tags", &paper["tags"]), link, date, tags("Keywords", &paper["keywords"])].into_iter().flatten().collect();
    let title = Some(text(paper, "title")).filter(|title| !title.is_empty()).unwrap_or("No title");
    let markdown = format!("## {}\n\n**Authors**: {}", ui::escape_markdown(&kit::line(title)), ui::escape_markdown(&kit::line(text(paper, "authors"))));
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !facts.is_empty() {
        panel["metadata"] = ui::node(PREFIX, json!({}), facts);
    }
    panel
}

fn web_link(paper: &Value) -> Option<String> {
    tezbar_port_kit::web::safe_link(text(paper, "link"))
}

impl App for Papers {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let papers = run(ctx, payload, LIST, None, 60).await?;
        screen["rows"] = json!(array(&papers));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let again = kit::refresh(view);
        let mut papers = found(array(&screen["rows"]), text(screen, "query"));
        let more = papers.len() > kit::shown(screen);
        papers.truncate(kit::shown(screen));
        let rows = papers.into_iter().enumerate().map(|(index, paper)| {
            let (key, content) = (text(paper, "key"), text(paper, "content"));
            let mut actions = vec![match paper["pdf"].as_str() {
                Some(pdf) => view.action("Open PDF", "pdf", pdf),
                None => view.action("Download PDF", "fetch", key),
            }];
            let link = web_link(paper);
            if let Some(link) = &link {
                actions.push(view.action("Open ADS Link in Browser", "open", link.as_str()));
            }
            for (name, text, letter) in [("bibkey", key, "b"), ("bibtex", content, "t"), ("ADS Link", link.as_deref().unwrap_or_default(), "l")] {
                if text.is_empty() {
                    continue;
                }
                actions.push(kit::copy(view, &format!("Copy {name}"), text, &format!("{name} copied")));
                kit::key(view, letter);
                actions.push(view.action(&format!("Paste {name}"), "paste", text));
                if let Some(action) = view.actions.last_mut() {
                    action["shortcut"] = json!({"modifiers": ["cmd", "shift"], "key": letter});
                }
            }
            actions.push(again.clone());
            let mut item = Row { id: &format!("p{index}"), title: key, actions, ..Row::default() }.build();
            item["children"] = json!([panel(paper)]);
            item
        });
        let rows = kit::rows_or(rows.collect(), "No Papers Found", "Words are looked up in bibkeys, authors, keywords, years, tags and titles. A point in front of a word means a tag, and + stands for a space.", std::slice::from_ref(&again));
        let mut props = kit::searched("Search papers, .tag for tags", screen, more);
        props["isShowingDetail"] = json!(true);
        Page::new("Papers", kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        let data = data.as_str().unwrap_or_default();
        match verb {
            "pdf" => {
                let path = Path::new(data);
                let pdf = path.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("pdf"));
                if !pdf || !path.is_absolute() || !path.is_file() {
                    return Err(Fault::titled("PDF Not Found", "The file is not where bibmanager says it is."));
                }
                ui::checked(ctx.host("host.shell.open", json!({"target": data})).await?, "The PDF could not be opened")?;
                Ok(After::Stay)
            }
            "fetch" => {
                run(ctx, payload, FETCH, Some(data), 120).await?;
                Ok(After::Changed("PDF downloaded".into(), kit::line(data)))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Papers, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn papers() -> Vec<Value> {
        vec![
            json!({"key": "Smith2001", "title": "On comets", "year": 2001, "names": ["smith"], "tags": ["deep sky"], "keywords": [], "month": 3}),
            json!({"key": "Иванов2001", "title": "Smith and 🙂", "year": 2001, "names": ["иванов"], "tags": [], "keywords": ["Comets"], "month": 13}),
            json!({"key": "x", "title": null, "year": null, "names": [], "tags": ["Sky"], "keywords": []}),
            json!([1]),
        ]
    }

    #[test]
    fn every_word_has_to_fit_and_keys_weigh_most() {
        let papers = papers();
        let keys = |query: &str| found(&papers, query).iter().map(|paper| text(paper, "key").to_owned()).collect::<Vec<_>>();
        assert_eq!(keys("smith"), ["Smith2001", "Иванов2001"]);
        assert_eq!(keys("2001 COMETS"), ["Иванов2001", "Smith2001"]);
        assert_eq!(keys(".sky"), ["Smith2001", "x"]);
        assert_eq!(keys(".deep+sky smith"), ["Smith2001"]);
        assert_eq!(keys("иван 🙂"), ["Иванов2001"]);
        assert!(keys(".smith").is_empty() && keys("null").is_empty());
        assert_eq!(keys(" . ").len(), 4);
    }

    #[test]
    fn dates_need_a_year() {
        assert_eq!(papers().iter().map(published).collect::<Vec<_>>(), ["March 2001", "2001", "", ""]);
    }

    #[test]
    fn the_answer_stands_behind_its_mark() {
        assert_eq!(answer("Hello\nTEZBAR-ANSWER:[1]\n".as_bytes()), Some(json!([1])));
        assert_eq!(answer(b"TEZBAR-ANSWER:[1\n"), None);
        assert_eq!(answer(b"[1]"), None);
        assert!(LIST.contains(MARK) && FETCH.contains(MARK));
    }

    #[test]
    fn the_end_of_an_error_says_what_to_do() {
        assert!(trouble("Traceback\nModuleNotFoundError: No module named 'bibmanager'\n").settings);
        assert_eq!(trouble("x\nEOFError: EOF when reading a line").title, "Bibmanager Has a Question");
        assert_eq!(trouble("No PDF was found\n\n").message, "No PDF was found");
        assert_eq!(trouble("").message, "Python gave no reason.");
    }

    #[test]
    fn the_home_folder_can_be_written_short() {
        assert_eq!(python("~/env/bin/python", Some("/srv/me".into())).unwrap(), Path::new("/srv/me/env/bin/python"));
        assert_eq!(python("python3", None).unwrap(), Path::new("python3"));
        assert!(python("", None).unwrap_err().settings);
    }
}
