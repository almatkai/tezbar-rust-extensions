use crate::{effect, node, text, ACTION, REFRESH, RUN, SEARCH};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::Read,
    path::Path,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

mod api;

const NEW_NOTE: &str = "granola://new-document?creation_source=raycast";
const IMPORT_GUIDE: &str =
    "https://docs.granola.ai/help-center/sharing/integrations/import-transcripts-with-mcp";
const MAX_COLLECTION: usize = 1024 * 1024;
const PAGE: usize = 60;
const COMMANDS: &[&str] = &[
    "search-notes",
    "create-note",
    "export-transcripts",
    "export-notes",
    "create-note-from-transcript",
    "search-people",
    "search-companies",
];

pub struct Granola;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Collection {
    notes: Vec<Note>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Note {
    title: String,
    #[serde(default)]
    remote_id: Option<String>,
    #[serde(default)]
    date: String,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    attendees: Vec<Person>,
    #[serde(default)]
    markdown: String,
    #[serde(default)]
    transcript: String,
}

#[derive(Deserialize, Serialize)]
struct Person {
    name: String,
    #[serde(default)]
    company: String,
    #[serde(default)]
    identity: Option<String>,
}

impl Extension for Granola {
    fn id(&self) -> &'static str {
        "com.tezbar.native.granola"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match command {
                "create-note" if operation == RUN => new_note(ctx).await,
                "create-note" => Ok(sdk::unchanged()),
                "create-note-from-transcript" => draft(ctx, operation, payload, state).await,
                _ => collection(ctx, command, operation, payload, state).await,
            }
        })
    }
}

async fn new_note(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title":"Start a new Granola note?",
                "message":"The Granola desktop app can start recording immediately.",
                "buttons":["Cancel","Open Granola"],
                "type":"warning"
            }),
        )
        .await?;
    match reply["response"].as_u64() {
        Some(1) => {
            effect(ctx, "host.shell.open", json!({"target":NEW_NOTE})).await?;
            Ok(sdk::no_view(""))
        }
        Some(0) => Ok(sdk::no_view("")),
        _ => Err("Invalid confirmation reply".into()),
    }
}

fn load(path: &str) -> Result<Collection, String> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(
            "Set Local Collection Path to the absolute path of a meeting JSON file.".into(),
        );
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|_| "Cannot open the local meeting collection.")?;
    if !file
        .metadata()
        .map_err(|_| "Cannot inspect the collection file.")?
        .is_file()
    {
        return Err("Select a regular JSON file for the meeting collection.".into());
    }
    let mut bytes = Vec::new();
    file.take((MAX_COLLECTION + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read the local meeting collection.")?;
    if bytes.len() > MAX_COLLECTION {
        return Err("The collection exceeds 1 MiB.".into());
    }
    let mut collection: Collection = serde_json::from_slice(&bytes)
        .map_err(|_| "Invalid meeting collection JSON. Expected an object with a notes array.")?;
    if collection.notes.len() > 500
        || collection.notes.iter().any(|n| {
            n.title.trim().is_empty()
                || n.title.chars().count() > 240
                || n.date.len() > 100
                || n.folders.iter().any(|f| f.len() > 240)
                || n.attendees
                    .iter()
                    .any(|p| p.name.len() > 240 || p.company.len() > 240)
        })
    {
        return Err(
            "Use at most 500 notes with short titles, dates, folders and attendee names.".into(),
        );
    }
    for note in &mut collection.notes {
        note.remote_id = None;
        for attendee in &mut note.attendees {
            attendee.identity = None;
        }
    }
    Ok(collection)
}

#[derive(Deserialize, Serialize, Default)]
struct Session {
    data: Collection,
    problem: Option<String>,
    api: Option<api::Client>,
    partial: bool,
    skipped: bool,
    query: String,
    selected: BTreeSet<usize>,
    page: usize,
    meeting: Option<usize>,
    transcript_preview: Option<String>,
    entity: Option<String>,
    generation: u64,
}

fn read_session(state: &Value) -> Result<Session, String> {
    serde_json::from_value(state.clone()).map_err(|_| "Meeting session is unavailable".into())
}

fn next_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static GENERATION: AtomicU64 = AtomicU64::new(1);
    GENERATION.fetch_add(1, Ordering::Relaxed)
}

async fn collection(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let grouped = matches!(command, "search-people" | "search-companies");
    let exports = matches!(command, "export-notes" | "export-transcripts");
    let transcripts = command == "export-transcripts";
    let mut session = if operation == RUN || operation == REFRESH {
        // The host can omit preferences on refresh. Keep the same explicit snapshot
        // until the user relaunches, preserving row identity and selected notes.
        if operation == REFRESH && !state.is_null() {
            read_session(state)?
        } else {
            let mut initial = Session {
                generation: next_generation(),
                ..Session::default()
            };
            let prefs = &payload["preferences"];
            let local_path = text(prefs, "collectionPath").trim();
            let setup = if local_path.is_empty() {
                match api::Client::new(text(prefs, "apiKey").trim()) {
                    Ok(client) => match client
                        .import(
                            command == "search-notes",
                            grouped,
                            text(prefs, "createdBefore").trim(),
                        )
                        .await
                    {
                        Ok((data, partial, skipped)) => {
                            initial.api = Some(client);
                            initial.partial = partial;
                            initial.skipped = skipped;
                            Ok(data)
                        }
                        Err(problem) => Err(problem),
                    },
                    Err(problem) => Err(problem),
                }
            } else {
                load(local_path)
            };
            match setup {
                Ok(data) => initial.data = data,
                Err(problem) => initial.problem = Some(problem),
            }
            initial
        }
    } else if operation == SEARCH || operation == ACTION || operation == "extension:load-more" {
        read_session(state)?
    } else {
        return Ok(sdk::unchanged());
    };
    if operation == SEARCH {
        session.query = text(payload, "searchText").chars().take(256).collect();
        session.page = 0;
        session.meeting = None;
        session.transcript_preview = None;
        session.entity = None;
    }

    let title = match command {
        "search-notes" => "Search Notes",
        "export-notes" => "Export Notes",
        "export-transcripts" => "Export Transcripts",
        "search-people" => "Search People",
        "search-companies" => "Search Companies",
        _ => return Err("Unknown Granola command".into()),
    };
    let matches = |note: &Note, query: &str| {
        note.title.to_lowercase().contains(query)
            || note.date.to_lowercase().contains(query)
            || note
                .folders
                .iter()
                .any(|f| f.to_lowercase().contains(query))
            || note.markdown.to_lowercase().contains(query)
    };
    let query = session.query.trim().to_lowercase();
    let matching: Vec<_> = session
        .data
        .notes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let has_content =
                !exports || session.api.is_some() || !content(n, transcripts).trim().is_empty();
            (has_content && matches(n, &query)).then_some(i)
        })
        .collect();
    let entities = if grouped {
        entities(&session.data.notes, command == "search-companies")
    } else {
        BTreeMap::new()
    };
    let filtered: Vec<_> = entities
        .iter()
        .filter(|(_, entity)| {
            entity.name.to_lowercase().contains(&query)
                || entity
                    .companies
                    .iter()
                    .any(|c| c.to_lowercase().contains(&query))
        })
        .collect();
    let count = if grouped {
        filtered.len()
    } else {
        matching.len()
    };
    if operation == "extension:load-more" && session.meeting.is_none() && session.entity.is_none() {
        session.page = (session.page + 1).min(count.saturating_sub(1) / PAGE);
    }

    let action_id = text(payload, "actionId");
    if operation == ACTION {
        let prefix = format!("{}:", session.generation);
        let operation = action_id
            .strip_prefix(&prefix)
            .ok_or("Granola action is no longer available")?;
        match operation {
            "back" => {
                if session.transcript_preview.take().is_none() {
                    session.meeting = None;
                    session.entity = None;
                }
            }
            "next" if (session.page + 1) * PAGE < count => session.page += 1,
            "prev" if session.page > 0 => session.page -= 1,
            "copy" if exports && !session.selected.is_empty() => {
                let markdown =
                    export(&session, session.selected.iter().copied(), transcripts).await?;
                effect(ctx, "host.clipboard.write", json!({"text":markdown})).await?;
                return Ok(toast("Copied selected meetings as Markdown"));
            }
            "clear" if exports && !session.selected.is_empty() => session.selected.clear(),
            _ => {
                let (verb, index) = operation.split_once(':').ok_or("Unknown Granola action")?;
                let index = index
                    .parse::<usize>()
                    .map_err(|_| "Invalid meeting selection")?;
                let visible = session.page * PAGE..(session.page + 1) * PAGE;
                match verb {
                    "meeting"
                        if !grouped
                            && !exports
                            && matching
                                .iter()
                                .position(|i| *i == index)
                                .is_some_and(|p| visible.contains(&p)) =>
                    {
                        session.meeting = Some(index)
                    }
                    "entity" if grouped && visible.contains(&index) => {
                        let (key, _) = filtered.get(index).ok_or("Unknown search result")?;
                        session.entity = Some((*key).clone());
                    }
                    "select"
                        if exports
                            && matching
                                .iter()
                                .position(|i| *i == index)
                                .is_some_and(|p| visible.contains(&p)) =>
                    {
                        if !session.selected.remove(&index) {
                            if session.api.is_some() && session.selected.len() >= api::MAX_SELECTION
                            {
                                return Err("Select up to six Granola meetings per copy.".into());
                            }
                            session.selected.insert(index);
                        }
                    }
                    "copy-note" if session.meeting == Some(index) => {
                        let markdown = export(&session, std::iter::once(index), false).await?;
                        effect(ctx, "host.clipboard.write", json!({"text":markdown})).await?;
                        return Ok(toast("Copied note as Markdown"));
                    }
                    "copy-transcript" if session.meeting == Some(index) => {
                        let markdown = export(&session, std::iter::once(index), true).await?;
                        effect(ctx, "host.clipboard.write", json!({"text":markdown})).await?;
                        return Ok(toast("Copied transcript as Markdown"));
                    }
                    "view-transcript"
                        if session.meeting == Some(index) && session.api.is_some() =>
                    {
                        session.transcript_preview = Some(
                            remote_transcript(&session, index)
                                .await?
                                .chars()
                                .take(6500)
                                .collect(),
                        );
                    }
                    _ => return Err("Granola action is no longer available".into()),
                }
            }
        }
    }

    let mut ui = Ui {
        generation: session.generation,
        actions: vec![],
    };
    let view = if let Some(problem) = &session.problem {
        ui.detail(title, problem, vec![])
    } else if let (Some(i), Some(transcript)) = (session.meeting, &session.transcript_preview) {
        let note = &session.data.notes[i];
        let copy = ui.action(&format!("copy-transcript:{i}"), "Copy Transcript", false);
        let back = ui.action("back", "Back to Meeting", false);
        let preview = format!(
            "# {}\n\n## Transcript\n\n{}",
            plain(&note.title, 240),
            plain(transcript, 6400)
        );
        ui.detail(title, &preview, vec![copy, back])
    } else if let Some(i) = session.meeting {
        let note = &session.data.notes[i];
        let mut actions = vec![ui.action("back", "Back to Search", false)];
        if session.api.is_some() || !note.markdown.trim().is_empty() {
            actions.insert(0, ui.action(&format!("copy-note:{i}"), "Copy Note", false));
        }
        if session.api.is_some() {
            actions.insert(
                1,
                ui.action(&format!("view-transcript:{i}"), "View Transcript", false),
            );
        } else if !note.transcript.trim().is_empty() {
            actions.insert(
                0,
                ui.action(&format!("copy-transcript:{i}"), "Copy Transcript", false),
            );
        }
        let mut preview = format!(
            "# {}\n\n{}\n\n## Note\n\n{}",
            plain(&note.title, 240),
            plain(&note.date, 100),
            plain(&note.markdown, 6500)
        );
        if session.api.is_none() {
            preview.push_str(&format!(
                "\n\n## Transcript\n\n{}",
                plain(&note.transcript, 6500)
            ));
        }
        ui.detail(title, &preview, actions)
    } else if let Some(entity) = session.entity.as_ref().and_then(|key| entities.get(key)) {
        let back = ui.action("back", "Back to Search", false);
        let mut preview = format!("# {}\n\n", plain(&entity.name, 240));
        let organizations = if session.api.is_some() {
            "Attendee email domains"
        } else {
            "Companies"
        };
        for (heading, values) in [
            (organizations, &entity.companies),
            ("People", &entity.people),
        ] {
            if !values.is_empty() {
                preview.push_str(&format!("## {heading}\n\n"));
                for value in values.iter().take(30) {
                    preview.push_str(&format!("- {}\n", plain(value, 240)));
                }
                preview.push('\n');
            }
        }
        preview.push_str("## Meetings\n\n");
        for i in entity.meetings.iter().take(60) {
            let note = &session.data.notes[*i];
            preview.push_str(&format!(
                "- {} {}\n",
                plain(&note.title, 240),
                plain(&note.date, 100)
            ));
        }
        ui.detail(title, &preview, vec![back])
    } else {
        let mut rows = Vec::new();
        if exports && !session.selected.is_empty() {
            let copy = ui.action("copy", "Copy Selected as Markdown", false);
            let clear = ui.action("clear", "Clear Selection", false);
            rows.push(row(
                "selection",
                &format!("Export {} selected", session.selected.len()),
                "",
                vec![copy, clear],
            ));
        }
        if grouped {
            for (index, (_, entity)) in filtered
                .iter()
                .enumerate()
                .skip(session.page * PAGE)
                .take(PAGE)
            {
                let action = ui.action(&format!("entity:{index}"), "Open Meeting History", false);
                rows.push(row(
                    &format!("entity-{index}"),
                    &entity.name,
                    &format!("{} meetings", entity.meetings.len()),
                    vec![action],
                ));
            }
        } else {
            for &i in matching.iter().skip(session.page * PAGE).take(PAGE) {
                let n = &session.data.notes[i];
                let selected = session.selected.contains(&i);
                let (verb, label) = if !exports {
                    ("meeting", "View Meeting")
                } else if selected {
                    ("select", "Deselect Meeting")
                } else {
                    ("select", "Select Meeting")
                };
                let action = ui.action(&format!("{verb}:{i}"), label, false);
                let subtitle = format!(
                    "{}{} {}",
                    if selected { "Selected  " } else { "" },
                    n.date,
                    n.folders
                        .iter()
                        .take(3)
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                rows.push(row(
                    &format!("meeting-{i}"),
                    &n.title,
                    &subtitle,
                    vec![action],
                ));
            }
        }
        if session.page > 0 {
            let prev = ui.action("prev", "Previous Page", false);
            rows.push(row("prev", "Previous Page", "", vec![prev]));
        }
        if (session.page + 1) * PAGE < count {
            let next = ui.action("next", "Next Page", false);
            rows.push(row("next", "Next Page", "", vec![next]));
        }
        if rows.is_empty() {
            let empty = if session.api.is_some() && session.data.notes.is_empty() {
                "No Granola meetings available. Check the key's scopes and note summaries."
            } else if session.api.is_some() {
                "No matching imported meetings"
            } else {
                "No matching local meetings"
            };
            rows.push(node("List.EmptyView", json!({"title":empty}), vec![]));
        }
        let placeholder = match (session.api.is_some(), command) {
            (true, "search-companies") => "Search attendee email domains",
            (true, _) => "Search imported Granola meetings",
            (false, _) => "Search local collection",
        };
        if session.partial {
            rows.push(row(
                "import-limit",
                "Showing up to 60 recent Granola meetings",
                "",
                vec![],
            ));
        }
        if session.skipped {
            rows.push(row(
                "inaccessible",
                "Some meetings became unavailable during import",
                "",
                vec![],
            ));
        }
        ui.finish(title, node("List", json!({"searchText":session.query,"searchBarPlaceholder":placeholder,"filtering":false,"__hasServerSearch":true}), rows))
    };
    *state = serde_json::to_value(session).map_err(|_| "Cannot save the current search")?;
    Ok(view)
}

#[derive(Default)]
struct Entity {
    name: String,
    people: BTreeSet<String>,
    companies: BTreeSet<String>,
    meetings: BTreeSet<usize>,
}

fn entities(notes: &[Note], by_company: bool) -> BTreeMap<String, Entity> {
    let mut result = BTreeMap::<String, Entity>::new();
    for (index, note) in notes.iter().enumerate() {
        for person in &note.attendees {
            let name = if by_company {
                &person.company
            } else {
                &person.name
            }
            .trim();
            if name.is_empty() {
                continue;
            }
            let key = if by_company {
                name.to_lowercase()
            } else {
                person
                    .identity
                    .clone()
                    .unwrap_or_else(|| name.to_lowercase())
            };
            let entity = result.entry(key).or_default();
            if entity.name.is_empty() {
                entity.name = name.into();
            }
            if by_company && !person.name.trim().is_empty() {
                entity.people.insert(person.name.trim().to_owned());
            } else if !by_company && !person.company.trim().is_empty() {
                entity.companies.insert(person.company.trim().to_owned());
            }
            entity.meetings.insert(index);
        }
    }
    result
}

fn content(note: &Note, transcript: bool) -> &str {
    if transcript {
        &note.transcript
    } else {
        &note.markdown
    }
}

fn section(note: &Note, content: &str) -> String {
    format!(
        "# {}\n\n{}\n\n{}",
        plain(&note.title, 240),
        plain(&note.date, 100),
        content
    )
}

async fn remote_transcript(session: &Session, index: usize) -> Result<String, String> {
    let client = session.api.as_ref().ok_or("No Granola API session.")?;
    let id = session.data.notes[index]
        .remote_id
        .as_deref()
        .ok_or("Missing Granola note ID.")?;
    tokio::time::timeout(std::time::Duration::from_secs(32), client.transcript(id))
        .await
        .map_err(|_| "Granola transcript request timed out.")?
}

async fn export(
    session: &Session,
    indices: impl Iterator<Item = usize>,
    transcript: bool,
) -> Result<String, String> {
    use std::{borrow::Cow, time::Duration};
    tokio::time::timeout(Duration::from_secs(32), async {
        let mut markdown = String::new();
        for index in indices {
            let note = &session.data.notes[index];
            let content = if let Some(client) = &session.api {
                let id = note
                    .remote_id
                    .as_deref()
                    .ok_or("Missing Granola note ID.")?;
                Cow::Owned(if transcript {
                    client.transcript(id).await?
                } else {
                    client.note_markdown(id).await?
                })
            } else {
                Cow::Borrowed(content(note, transcript))
            };
            if content.trim().is_empty() {
                return Err("This meeting has no content to copy.".into());
            }
            if !markdown.is_empty() {
                markdown.push_str("\n\n---\n\n");
            }
            markdown.push_str(&section(note, &content));
            if markdown.len() > MAX_COLLECTION {
                return Err(
                    "The selection exceeds the 1 MiB clipboard limit. Copy fewer meetings.".into(),
                );
            }
        }
        Ok(markdown)
    })
    .await
    .map_err(|_| "Granola export timed out. Try copying fewer meetings.")?
}

fn plain(s: &str, limit: usize) -> String {
    let mut out = String::new();
    for c in s.chars().take(limit) {
        if matches!(
            c,
            '\\' | '!'
                | '<'
                | '>'
                | '['
                | ']'
                | '('
                | ')'
                | '#'
                | '\u{60}'
                | '*'
                | '_'
                | '~'
                | '+'
                | '-'
                | '|'
        ) {
            out.push('\\');
        }
        if !c.is_control() || c == '\n' {
            out.push(c);
        }
    }
    if s.chars().nth(limit).is_some() {
        out.push_str("…");
    }
    out
}

fn row(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    let safe_label = |s: &str| {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(240)
            .collect::<String>()
    };
    node(
        "List.Item",
        json!({"id":id,"title":safe_label(title),"subtitle":safe_label(subtitle),"actionIds":actions}),
        vec![],
    )
}

struct Ui {
    generation: u64,
    actions: Vec<Value>,
}

impl Ui {
    fn action(&mut self, name: &str, title: &str, is_submit: bool) -> String {
        let id = format!("{}:{name}", self.generation);
        let kind = if is_submit { "submit-form" } else { "Action" };
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn finish(self, title: &str, root: Value) -> Value {
        sdk::view(title, root, self.actions)
    }

    fn detail(self, title: &str, markdown: &str, actions: Vec<String>) -> Value {
        let mut clipped = markdown.chars().take(16000).collect::<String>();
        if markdown.len() > clipped.len() {
            clipped.push_str("\n\nPreview truncated.");
        }
        self.finish(
            title,
            node(
                "Detail",
                json!({"markdown":clipped,"actionIds":actions}),
                vec![],
            ),
        )
    }
}

fn toast(title: &str) -> Value {
    let mut result = sdk::unchanged();
    result["effects"] = json!([{"kind":"toast","style":"success","title":title}]);
    result
}

async fn draft(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if operation == RUN {
        *state = json!({"generation":next_generation(),"title":"","transcript":"","preview":false});
    } else if operation == ACTION {
        let id = format!(
            "{}:",
            state["generation"]
                .as_u64()
                .ok_or("Draft session is unavailable")?
        );
        match text(payload, "actionId").strip_prefix(&id) {
            Some("import-guide") => {
                effect(ctx, "host.shell.open", json!({"target":IMPORT_GUIDE})).await?;
                return Ok(sdk::unchanged());
            }
            Some("preview") if state["preview"] == false => {
                let name = text(&payload["formValues"], "title").trim();
                let transcript = text(&payload["formValues"], "transcript").trim();
                if name.is_empty()
                    || name.contains(['\n', '\r', '\0'])
                    || name.chars().count() > 240
                    || transcript.is_empty()
                    || transcript.len() > 96 * 1024
                    || transcript.contains('\0')
                {
                    return Err("Enter a title and a text transcript up to 96 KiB.".into());
                }
                *state = json!({"generation":state["generation"],"title":name,"transcript":transcript,"preview":true});
            }
            Some("edit") if state["preview"] == true => state["preview"] = json!(false),
            Some("copy") if state["preview"] == true => {
                let markdown = format!(
                    "# {}\n\n## Transcript\n\n{}\n",
                    plain(text(state, "title"), 240),
                    text(state, "transcript")
                );
                effect(ctx, "host.clipboard.write", json!({"text":markdown})).await?;
                return Ok(toast("Copied local Markdown draft"));
            }
            _ => return Err("Draft action is no longer available".into()),
        }
    } else if operation != REFRESH {
        return Ok(sdk::unchanged());
    }
    let title = "Create Note from Transcript";
    let mut ui = Ui {
        generation: state["generation"]
            .as_u64()
            .ok_or("Draft session is unavailable")?,
        actions: vec![],
    };
    if state["preview"] == true {
        let copy = ui.action("copy", "Copy Local Markdown Draft", false);
        let edit = ui.action("edit", "Edit Draft", false);
        let guide = ui.action(
            "import-guide",
            "Open Granola Transcript Import Guide",
            false,
        );
        let preview = format!(
            "# {}\n\n## Transcript\n\n{}",
            plain(text(state, "title"), 240),
            plain(text(state, "transcript"), 12000)
        );
        Ok(ui.detail(title, &preview, vec![copy, edit, guide]))
    } else {
        let submit = ui.action("preview", "Preview Local Draft", true);
        let fields = vec![
            node(
                "Form.Description",
                json!({"text":"Paste a transcript to draft Markdown locally. The preview links to Granola’s transcript import guide."}),
                vec![],
            ),
            node(
                "Form.TextField",
                json!({"id":"title","title":"Title","value":state["title"]}),
                vec![],
            ),
            node(
                "Form.TextArea",
                json!({"id":"transcript","title":"Transcript","value":state["transcript"]}),
                vec![],
            ),
        ];
        Ok(ui.finish(title, node("Form", json!({"actionIds":[submit]}), fields)))
    }
}
