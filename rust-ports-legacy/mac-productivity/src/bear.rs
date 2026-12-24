use super::*;
use tokio::sync::Mutex;

pub const COMMANDS: &[&str] = &["index", "new-note", "grab-url", "menu-bar"];
const RESOURCE: &str = "recent-notes";
const SCHEME: &str = "bear://x-callback-url/";
const DB: &str =
    "Library/Group Containers/9K33E3U3T4.net.shinyfrog.bear/Application Data/database.sqlite";

#[derive(Default)]
pub struct Tray(Mutex<Map<String, Value>>);

impl Tray {
    pub async fn activate(&self, ctx: &ExtensionContext, payload: &Value) -> CoreResult {
        if payload["resourceId"] != RESOURCE {
            return Err("Unknown Bear menu".into());
        }
        let id = text(payload, "actionId");
        if id == "remove" {
            effect(ctx, "host.tray.remove", json!({"resourceId":RESOURCE})).await?;
            self.0.lock().await.clear();
            return Ok(sdk::unchanged());
        }
        let routes = self.0.lock().await;
        let url = routes
            .get(id)
            .and_then(Value::as_str)
            .ok_or("Bear menu item is no longer available")?;
        open(ctx, url).await
    }
}

fn note_url(id: &str, focus: bool, new: bool) -> String {
    link(
        "bear://x-callback-url/open-note",
        &[("id", id), ("edit", yes(focus)), ("new_window", yes(new))],
    )
}

fn yes(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

async fn notes(query: &str) -> Result<Vec<Value>, String> {
    let db = home()?.join(DB);
    let v2 = !sqlite(
        &db,
        "SELECT name FROM sqlite_master WHERE name = 'Z_5TAGS';",
    )
    .await?
    .is_empty();
    let (table, note_key, tag_key, pinned) = if v2 {
        ("Z_5TAGS", "Z_5NOTES", "Z_13TAGS", "notes.ZPINNED")
    } else {
        ("Z_7TAGS", "Z_7NOTES", "Z_14TAGS", "0")
    };
    let (tag, terms) = if let Some(filter) = query.trim().strip_prefix('#') {
        filter
            .split_once('#')
            .map(|(tag, rest)| (tag, rest.trim()))
            .unwrap_or((filter, ""))
    } else {
        ("", query.trim())
    };
    let tag = sql_string(tag);
    let terms = sql_string(terms);
    sqlite(&db,&format!(
        "SELECT notes.ZUNIQUEIDENTIFIER AS id, coalesce(notes.ZTITLE,'') AS title,
        CASE WHEN notes.ZENCRYPTED = 1 THEN '' ELSE substr(coalesce(notes.ZTEXT,''),1,12000) END AS body,
        coalesce(group_concat(tags.ZTITLE, ', '),'') AS tags, notes.ZENCRYPTED AS locked,
        {pinned} AS pinned
        FROM ZSFNOTE notes
        LEFT JOIN {table} nt ON notes.Z_PK=nt.{note_key}
        LEFT JOIN ZSFNOTETAG tags ON nt.{tag_key}=tags.Z_PK
        WHERE notes.ZARCHIVED=0 AND notes.ZTRASHED=0 AND (notes.ZTEXT IS NOT NULL OR notes.ZENCRYPTED=1)
          AND (instr(lower(coalesce(notes.ZTITLE,'')),lower({terms}))>0
            OR (coalesce(notes.ZENCRYPTED,0)=0 AND instr(lower(coalesce(notes.ZTEXT,'')),lower({terms}))>0)
            OR instr(lower(notes.ZUNIQUEIDENTIFIER),lower({terms}))>0)
        GROUP BY notes.Z_PK
        HAVING {tag}='' OR max(lower(tags.ZTITLE)=lower({tag}))=1
        ORDER BY pinned DESC, instr(lower(coalesce(notes.ZTITLE,'')),lower({terms}))=0,
            notes.ZMODIFICATIONDATE DESC
        LIMIT 20;"
    )).await
}

fn title(note: &Value) -> &str {
    let title = text(note, "title");
    if title.is_empty() {
        "Untitled Note"
    } else {
        title
    }
}

async fn menu(ctx: &ExtensionContext, tray: &Tray) -> CoreResult {
    let notes = notes("").await?;
    let mut routes = View::default();
    let mut items = Vec::new();
    for note in notes {
        let id = routes.button(
            "Open Note",
            "open",
            note_url(text(&note, "id"), false, false),
        );
        let short = title(&note).chars().take(80).collect::<String>();
        items.push(json!({"id":id,"title":short}));
    }
    items.extend([
        json!({"id":"new","title":"New Note","commandName":"new-note"}),
        json!({"id":"search","title":"Search Notes","commandName":"index"}),
        json!({"id":"remove","title":"Remove Bear Menu"}),
    ]);
    let mut current = tray.0.lock().await;
    effect(
        ctx,
        "host.tray.set",
        json!({"resourceId":RESOURCE,"title":"Bear Notes",
        "icon":"resources/command-icon.png","items":items}),
    )
    .await?;
    *current = routes
        .routes
        .into_iter()
        .map(|(id, route)| (id, route["value"].clone()))
        .collect();
    Ok(sdk::unchanged())
}

fn note_form(state: &mut Value, capture: bool) -> Value {
    let prefs = &state["prefs"];
    let mut fields = if capture {
        vec![field("Form.TextField", "url", "URL", json!(""), true)]
    } else {
        vec![
            field("Form.TextField", "title", "Title", json!(""), false),
            field("Form.TextArea", "text", "Text", json!(""), true),
        ]
    };
    fields.push(field(
        "Form.TextField",
        "tags",
        "Tags (comma separated)",
        json!(""),
        false,
    ));
    fields.push(field(
        "Form.Checkbox",
        "pin",
        "Pin Note",
        json!(!capture && prefs["pinNote"] == true),
        false,
    ));
    if !capture {
        fields.push(dropdown(
            "openNote",
            "Open Note",
            pref(prefs, "newNoteOpenMode", "main"),
            [
                ("no", "Don't Open Note"),
                ("main", "In Main Window"),
                ("new", "In New Window"),
            ]
            .map(|(id, title)| (id.to_owned(), title.to_owned())),
        ));
        fields.push(field(
            "Form.Checkbox",
            "timestamp",
            "Prepend time and date",
            json!(prefs["prependTimeAndDate"] == true),
            false,
        ));
    }
    let (title, submit) = if capture {
        ("Web Capture", "Capture in New Note")
    } else {
        ("Create Note", "Create Note")
    };
    View::default().form(state, title, submit, "submit-note", fields)
}

async fn search(state: &mut Value) -> CoreResult {
    let query = text(state, "query");
    let mut view = View::default();
    let mut rows = Vec::new();
    let prefs = &state["prefs"];
    let mut empty = "No notes found".to_owned();
    match notes(query).await {
        Ok(notes) => {
            for (index, note) in notes.into_iter().enumerate() {
                let id = text(&note, "id");
                let focus = prefs["focusCursorAtEnd"] == true;
                let mut actions = vec![
                    view.button("Open Note", "open", note_url(id, focus, false)),
                    view.button("Open in New Window", "open", note_url(id, focus, true)),
                    view.button("Copy Note Link", "copy", note_url(id, false, false)),
                ];
                if note["locked"] != 1 {
                    actions.push(view.button("Copy Note Text", "copy", text(&note, "body")));
                    if prefs["showPreviewInListView"] != false {
                        actions.push(view.button("Preview Note", "preview", note.clone()));
                    }
                }
                let subtitle = if note["locked"] == 1 {
                    "Locked"
                } else {
                    text(&note, "tags")
                };
                rows.push(row(
                    "List.Item",
                    &format!("note-{index}"),
                    title(&note),
                    subtitle,
                    actions,
                ));
            }
        }
        Err(error) => {
            empty = format!("Bear search is unavailable. {error}");
            view.button(
                "Open Search in Bear",
                "open",
                link(&format!("{SCHEME}search"), &[("term", query)]),
            );
        }
    }
    let root = collection(
        None,
        query,
        "Search Bear notes or enter #tag#",
        rows,
        &empty,
    );
    Ok(view.finish(state, "Search Notes", root))
}

pub(super) fn plain_preview(body: &str) -> String {
    let fence_length = body
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default()
        + 1;
    let fence = "`".repeat(fence_length.max(3));
    format!("{fence}text\n{body}\n{fence}")
}

pub async fn handle(
    ctx: &ExtensionContext,
    tray: &Tray,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    match command {
        "menu-bar" if matches!(op, RUN | REFRESH) => menu(ctx, tray).await,
        "menu-bar" => Ok(sdk::unchanged()),
        "index" if text(route, "verb") == "preview" => {
            let note = &route["value"];
            let mut view = View::default();
            view.button(
                "Open Note",
                "open",
                note_url(text(note, "id"), false, false),
            );
            view.button("Back to Search", "back", "");
            let root = node(
                "Detail",
                json!({"markdown":plain_preview(text(note,"body"))}),
                vec![],
            );
            Ok(view.finish(state, title(note), root))
        }
        "index" => search(state).await,
        "new-note" | "grab-url" => {
            let capture = command == "grab-url";
            if op != ACTION {
                return Ok(note_form(state, capture));
            }
            let fields = &payload["formValues"];
            let tags = text(fields, "tags");
            let pin = yes(fields["pin"] == true);
            let url = if capture {
                let source = text(fields, "url");
                let parsed = url::Url::parse(source).map_err(|_| "Enter an HTTP or HTTPS URL")?;
                if !matches!(parsed.scheme(), "http" | "https")
                    || parsed.host_str().is_none()
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                {
                    return Err("Enter an HTTP or HTTPS URL".into());
                }
                link(
                    "bear://x-callback-url/grab-url",
                    &[("url", source), ("tags", tags), ("pin", pin)],
                )
            } else {
                let body = text(fields, "text");
                if body.trim().is_empty() {
                    return Err("Enter note text".into());
                }
                let mode = pref(fields, "openNote", "main");
                let show = yes(mode != "no");
                link(
                    "bear://x-callback-url/create",
                    &[
                        ("title", text(fields, "title")),
                        ("tags", tags),
                        ("text", body),
                        ("open_note", show),
                        ("new_window", yes(mode == "new")),
                        ("show_window", show),
                        ("edit", show),
                        ("timestamp", yes(fields["timestamp"] == true)),
                        ("pin", pin),
                    ],
                )
            };
            open(ctx, &url).await?;
            Ok(sdk::no_view(if capture {
                "Sent web capture to Bear"
            } else {
                "Sent note to Bear"
            }))
        }
        _ => Err("Unknown Bear command".into()),
    }
}
