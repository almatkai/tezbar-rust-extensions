use crate::*;
use chrono::{Local, NaiveDate};
use std::{
    fs,
    io::Read,
    path::{Component, Path},
};

#[cfg(unix)]
mod journal;

pub const COMMANDS: &[&str] = &["index", "logsearch", "tasks"];

struct Graph {
    root: PathBuf,
    extension: &'static str,
    journal_dir: String,
    date_format: String,
    statuses: [&'static str; 2],
}

impl Graph {
    fn read(state: &Value) -> Result<Self, String> {
        let root = absolute(pref(state, "graphPath"))?
            .canonicalize()
            .map_err(|_| "The configured Logseq graph does not exist")?;
        let config = root
            .join("logseq/config.edn")
            .canonicalize()
            .map_err(|_| "Choose a file-based Logseq graph containing logseq/config.edn")?;
        if !config.starts_with(&root) || !config.is_file() {
            return Err("Logseq configuration must be a file within this graph".into());
        }
        let mut content = String::new();
        fs::File::open(config)
            .map_err(|error| error.to_string())?
            .take(256 * 1024 + 1)
            .read_to_string(&mut content)
            .map_err(|error| error.to_string())?;
        if content.len() > 256 * 1024 {
            return Err("Logseq configuration is too large".into());
        }
        let options = config_options(&content);
        let extension = match options.get("preferred-format").map(String::as_str) {
            Some("org") => "org",
            None | Some("md" | "markdown") => "md",
            _ => return Err("This Logseq graph uses an unsupported file format".into()),
        };
        let statuses = if options
            .get("preferred-workflow")
            .is_some_and(|value| value == "todo")
        {
            ["TODO", "DOING"]
        } else {
            ["NOW", "LATER"]
        };
        Ok(Self {
            root,
            extension,
            statuses,
            journal_dir: options
                .get("journals-directory")
                .cloned()
                .unwrap_or_else(|| "journals".into()),
            date_format: options
                .get("journal/file-name-format")
                .cloned()
                .unwrap_or_else(|| "yyyy_MM_dd".into()),
        })
    }

    fn folder(&self, relative: &str) -> Result<PathBuf, String> {
        let path = Path::new(relative);
        if relative.is_empty()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err("Use a directory inside the configured Logseq graph".into());
        }
        let joined = self.root.join(path);
        if joined.canonicalize().ok().as_ref() != Some(&joined) || !joined.is_dir() {
            return Err(
                "The Logseq directory is missing or points outside its expected path".into(),
            );
        }
        Ok(joined)
    }

    fn journal(&self, date: NaiveDate) -> Result<PathBuf, String> {
        let mut format = self.date_format.as_str();
        let mut output = String::new();
        while !format.is_empty() {
            if let Some((prefix, replacement)) = [
                ("yyyy", "%Y"),
                ("yy", "%y"),
                ("MMMM", "%B"),
                ("MMM", "%b"),
                ("MM", "%m"),
                ("M", "%-m"),
                ("dd", "%d"),
                ("d", "%-d"),
            ]
            .into_iter()
            .find(|(prefix, _)| format.starts_with(prefix))
            {
                output.push_str(&date.format(replacement).to_string());
                format = &format[prefix.len()..];
            } else if format.starts_with(['-', '_', '.', ' ']) {
                output.push(format.as_bytes()[0] as char);
                format = &format[1..];
            } else {
                return Err("Unsupported Logseq journal file-name format".into());
            }
        }
        if output.is_empty() || !output.as_bytes().iter().any(u8::is_ascii_digit) {
            return Err("Invalid Logseq journal file-name format".into());
        }
        Ok(self
            .folder(&self.journal_dir)?
            .join(format!("{output}.{}", self.extension)))
    }
}

// Extract scalar values from the graph's outer EDN map. Keep nested settings,
// reader-discarded values, strings and comments out of the key lookup.
fn config_options(content: &str) -> std::collections::HashMap<String, String> {
    let mut tokens = Vec::new();
    let mut remaining = content;
    while let Some(ch) = remaining.chars().next() {
        if ch.is_whitespace() || ch == ',' {
            remaining = &remaining[ch.len_utf8()..];
            continue;
        }
        if ch == ';' {
            remaining = remaining.split_once('\n').map_or("", |(_, tail)| tail);
            continue;
        }
        let len = if ch == '"' {
            let mut escaped = false;
            remaining
                .char_indices()
                .skip(1)
                .find_map(|(offset, c)| {
                    if !escaped && c == '"' {
                        return Some(offset + 1);
                    }
                    escaped = !escaped && c == '\\';
                    None
                })
                .unwrap_or(remaining.len())
        } else if "{}[]()".contains(ch) {
            1
        } else {
            remaining
                .char_indices()
                .skip(1)
                .find(|(_, c)| c.is_whitespace() || ",{}[]();\"".contains(*c))
                .map_or(remaining.len(), |(offset, _)| offset)
        };
        tokens.push(&remaining[..len]);
        remaining = &remaining[len..];
    }
    fn skip(tokens: &[&str], cursor: &mut usize, depth: usize) -> Option<()> {
        if depth > 100 {
            return None;
        }
        let token = *tokens.get(*cursor)?;
        *cursor += 1;
        let close = match token {
            "{" | "#" => "}",
            "[" => "]",
            "(" => ")",
            "#_" => {
                skip(tokens, cursor, depth + 1)?;
                return skip(tokens, cursor, depth + 1);
            }
            _ => return Some(()),
        };
        if token == "#" {
            *cursor += 1;
        }
        while *tokens.get(*cursor)? != close {
            skip(tokens, cursor, depth + 1)?;
        }
        *cursor += 1;
        Some(())
    }
    let mut options = std::collections::HashMap::new();
    if tokens.first() != Some(&"{") {
        return options;
    }
    let mut cursor = 1;
    while let Some(&key) = tokens.get(cursor) {
        if key == "}" {
            break;
        }
        if key == "#_" {
            cursor += 1;
            if skip(&tokens, &mut cursor, 0).is_none() {
                break;
            }
            continue;
        }
        if skip(&tokens, &mut cursor, 0).is_none() {
            break;
        }
        let Some(value) = tokens.get(cursor) else {
            break;
        };
        if let Some(name) = key.strip_prefix(':') {
            let value = if value.starts_with('"') {
                serde_json::from_str::<String>(value).ok()
            } else {
                value.strip_prefix(':').map(str::to_owned)
            };
            if let Some(value) = value {
                options.insert(name.to_owned(), value);
            }
        }
        if skip(&tokens, &mut cursor, 0).is_none() {
            break;
        }
    }
    options
}

fn search(graph: &Graph, state: &mut Value) -> CoreResult {
    let folder = graph.folder("pages")?;
    let query = text(state, "query").to_lowercase();
    let smart = flag(&state["preferences"], "smartSearch", true);
    let mut pages = Vec::new();
    for entry in fs::read_dir(folder).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some(graph.extension)
            || !entry.file_type().map_err(|e| e.to_string())?.is_file()
        {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let title = stem.replace("___", "/");
        let lower = title.to_lowercase();
        let matched = if smart {
            matches_query(&query, &lower)
        } else {
            lower.contains(&query)
        };
        if matched {
            pages.push((!lower.starts_with(&query), lower, title));
        }
    }
    pages.sort_unstable();
    let graph_name = graph
        .root
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid Logseq graph name")?;
    let mut view = View::default();
    let mut rows = Vec::new();
    for (_, _, title) in pages.into_iter().take(150) {
        let id = row_id(&title);
        let target = format!(
            "logseq://graph/{}?page={}",
            sdk::encode_component(graph_name),
            sdk::encode_component(&title)
        );
        let actions = vec![
            view.action(&id, "Open in Logseq", "open", &target),
            view.action(&id, "Copy Logseq Link", "copy", &target),
        ];
        rows.push(item(&id, &title, graph_name, actions));
    }
    if rows.is_empty() {
        rows.push(empty(
            "No pages found",
            "Search page names in the configured Logseq graph",
        ));
    }
    let root = list("Search Logseq pages", state, rows);
    Ok(view.finish("LogSearch", root, state))
}

fn scopes(state: &Value) -> Vec<&str> {
    pref(state, "taskScopes")
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect()
}

fn form(
    graph: &Graph,
    journal: &Path,
    state: &mut Value,
    task: bool,
    fence: &CommitFence,
    message: Option<&str>,
) -> CoreResult {
    let mut view = View::default();
    let title = if task { "Add a Task" } else { "Quick Note" };
    let mut fields = vec![field(
        "Form.TextArea",
        "entry",
        if task { "Task" } else { "Note" },
        "",
    )];
    if task {
        let options: Vec<_> = graph
            .statuses
            .iter()
            .map(|s| (s.to_string(), s.to_string()))
            .collect();
        fields.push(dropdown("status", "Status", &options, graph.statuses[0]));
        let mut choices = vec![(String::new(), "No scope".into())];
        choices.extend(
            scopes(state)
                .into_iter()
                .map(|s| (s.to_owned(), s.to_owned())),
        );
        fields.push(dropdown("scope", "Scope", &choices, ""));
    }
    let target = journal
        .to_str()
        .ok_or("Journal path must be valid Unicode")?;
    if let Some(message) = message {
        fields.insert(0, description(message));
    }
    let submit = view.submit_once("Append to Today's Journal", "append", target, fence.next());
    Ok(view.form(title, fields, vec![submit], state))
}

#[cfg(unix)]
const CHECK_JOURNAL: &str =
    "The previous append may have completed. Check the journal before submitting again.";

#[cfg(not(unix))]
async fn capture(
    _: &ExtensionContext,
    _: &Graph,
    _: &Path,
    _: bool,
    _: &Value,
    _: &mut Value,
    _: &Value,
    _: &CommitFence,
) -> CoreResult {
    Err("Journal capture is unavailable on this platform".into())
}

#[cfg(unix)]
async fn capture(
    ctx: &ExtensionContext,
    graph: &Graph,
    journal: &Path,
    task: bool,
    values: &Value,
    state: &mut Value,
    route: &Value,
    fence: &CommitFence,
) -> CoreResult {
    let lease = WriteLease::from_route(state, route)?;
    if fence.used(lease) {
        return form(graph, journal, state, task, fence, Some(CHECK_JOURNAL));
    }
    if journal.to_str() != Some(text(route, "value")) {
        return Err("Today's journal changed. Reopen this command before submitting.".into());
    }
    let note = input(text(values, "entry"))?.trim_end();
    if note.trim().is_empty() {
        return Err("Enter text before submitting".into());
    }
    let mut content = note.to_owned();
    if task {
        let status = values["status"].as_str().unwrap_or(graph.statuses[0]);
        if !graph.statuses.contains(&status) {
            return Err("Choose a valid task status".into());
        }
        content = format!("{status} {content}");
        let scope = text(values, "scope");
        if !scope.is_empty() {
            if !scopes(state).contains(&scope) {
                return Err("Choose a configured task scope".into());
            }
            content.push_str(&format!(" #{}", scope));
        }
    } else {
        let preferences = &state["preferences"];
        if flag(preferences, "addQuickCaptureTag", false) {
            content = format!("[[quick capture]]: {content}");
        }
        if flag(preferences, "insertTime", false) {
            content = format!("**{}** {content}", Local::now().format("%H:%M"));
        }
    }
    let mut entry = String::new();
    for line in content.lines() {
        let indent = line.bytes().take_while(|b| *b == b' ').count().min(32);
        let prefix = if graph.extension == "org" {
            "*".repeat(indent + 1)
        } else {
            format!("{}-", " ".repeat(indent))
        };
        entry.push_str(&format!("\n{prefix} {}", line.trim_start()));
    }
    entry.push('\n');
    let destination = journal::Journal::capture(&graph.root, journal)?;
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title":"Append to Logseq journal?",
                "message":journal.to_string_lossy(),
                "primaryAction":{"title":"Append"},
                "buttons":["Cancel","Append"], "cancelId":0,"defaultId":0
            }),
        )
        .await?;
    match reply["response"].as_u64() {
        Some(0) => return Ok(sdk::unchanged()),
        Some(1) => {}
        _ => return Err("Tezbar did not acknowledge the journal confirmation".into()),
    }
    let current = Graph::read(state)?;
    if current.journal(Local::now().date_naive())? != journal {
        return Err("Today's journal changed during confirmation".into());
    }
    if !fence.consume(lease) {
        return form(graph, journal, state, task, fence, Some(CHECK_JOURNAL));
    }
    if let Err(error) = destination.append(&current.root, &entry) {
        let message = format!("{error}. Check the journal before submitting again.");
        return form(graph, journal, state, task, fence, Some(&message));
    }
    drop(destination);
    // The append is already committed while the host finishes closing the launcher.
    let completion = hide(ctx).await;
    let mut view = form(graph, journal, state, task, fence, None)?;
    let title = if task {
        "Task added to journal"
    } else {
        "Note added to journal"
    };
    view["effects"] =
        json!([{"kind":"toast","style":"success","title":title,"message":completion.err()}]);
    Ok(view)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    fence: &CommitFence,
) -> CoreResult {
    if command == "logsearch" && operation == ACTION {
        return match text(route, "verb") {
            "open" => open(ctx, text(route, "value")).await,
            "copy" => transfer(ctx, "copy", text(route, "value")).await,
            _ => Err("Unknown Logseq page action".into()),
        };
    }
    let graph = Graph::read(state)?;
    if command == "logsearch" {
        return search(&graph, state);
    }
    let task = command == "tasks";
    let journal = graph.journal(Local::now().date_naive())?;
    if operation == ACTION {
        return capture(
            ctx,
            &graph,
            &journal,
            task,
            &payload["formValues"],
            state,
            route,
            fence,
        )
        .await;
    }
    form(&graph, &journal, state, task, fence, None)
}
