//! Paperless-ngx: finds documents on the user's own server and uploads new ones.
use crate::shared::{self, account_key, aside, blocking, cached, checked, choice, entered, field, form, int, labels, list, picked, preference, row, say, show, step, Step, ASIDE};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::multipart::{Form, Part};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};

const FILE_LIMIT: u64 = 200 * 1024 * 1024;
const RESULTS: usize = 50;
/// A view may hold 2 MB, and base64 makes pictures a third larger.
const PICTURES: usize = 1_200_000;
const PICTURE: usize = 300_000;
const AUTOMATIC: &str = "-1";

struct Server {
    base: String,
    token: String,
}

/// Correspondents, document types and tags by their ids.
#[derive(Default)]
struct Names {
    correspondents: BTreeMap<i64, String>,
    types: BTreeMap<i64, String>,
    tags: BTreeMap<i64, String>,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, String> {
        let base = preference(payload, "paperlessURL");
        if base.is_empty() {
            return Err("Enter the address of your Paperless-ngx server in the settings.".into());
        }
        let token = shared::key(payload, "apiToken").ok_or("Enter an API token in the settings. Paperless-ngx shows it in your profile.")?;
        Ok(Self { base: shared::server(&base)?, token })
    }

    fn ask(&self, path: &str) -> Request {
        Request::get(format!("{}{path}", self.base)).allow_http().header("Authorization", format!("Token {}", self.token))
    }

    async fn json(&self, path: &str) -> Result<Value, String> {
        let reply = self.ask(path).header("Accept", "application/json").limit(16 * 1024 * 1024).send().await?;
        if (300..400).contains(&reply.status) {
            return Err("The server sends requests to another address. Enter that address in the settings.".into());
        }
        let body = reply.success()?.json()?;
        if body["results"].is_array() { Ok(body) } else { Err("That server did not answer like Paperless-ngx. Check its address in the settings.".into()) }
    }

    async fn names(&self, kind: &str, fresh: bool) -> Result<BTreeMap<i64, String>, String> {
        let path = format!("/api/{kind}/?page_size=10000");
        let body = cached(&account_key(&self.token, &format!("{}{path}", self.base)), fresh, self.json(&path)).await?;
        Ok(list(&body["results"]).iter().filter_map(|item| Some((int(&item["id"])?, show(&item["name"])))).collect())
    }

    async fn all_names(&self, fresh: bool) -> Result<Names, String> {
        let (correspondents, types, tags) =
            tokio::try_join!(self.names("correspondents", fresh), self.names("document_types", fresh), self.names("tags", fresh))?;
        Ok(Names { correspondents, types, tags })
    }

    /// The previews of the first documents as addresses that hold the picture. Those that do not
    /// arrive in time are left out.
    async fn pictures(&self, documents: &[Value]) -> BTreeMap<i64, String> {
        let mut loading = tokio::task::JoinSet::new();
        for id in documents.iter().take(16).filter_map(|document| int(&document["id"])) {
            let request = self.ask(&format!("/api/documents/{id}/thumb/")).limit(PICTURE).timeout(6);
            loading.spawn(async move { (id, request.send().await.and_then(Reply::success).map(|reply| reply.body)) });
        }
        let (mut found, mut size) = (BTreeMap::new(), 0);
        while let Some(Ok((id, picture))) = loading.join_next().await {
            let Ok(bytes) = picture else { continue };
            let Some(format) = shared::sniff(&bytes).filter(|_| size + bytes.len() <= PICTURES) else { continue };
            size += bytes.len();
            let format = if format == "jpg" { "jpeg" } else { format };
            found.insert(id, format!("data:image/{format};base64,{}", STANDARD.encode(&bytes)));
        }
        found
    }
}

/// The date and the time pattern of a choice in the settings. "MM" after the hour means minutes.
fn pattern(choice: &str) -> (&'static str, &'static str) {
    match choice.split_whitespace().next().unwrap_or_default() {
        "DD.MM.YYYY" => ("%d.%m.%Y", "%H:%M"),
        "DD/MM/YYYY" => ("%d/%m/%Y", "%H:%M"),
        "MM/DD/YYYY" => ("%m/%d/%Y", "%I:%M %p"),
        _ => ("%Y-%m-%d", "%H:%M"),
    }
}

/// The day a document is from. It has no time that means anything, so it is not moved to another zone.
fn day(raw: &Value, choice: &str) -> String {
    let raw = raw.as_str().unwrap_or_default();
    let date = raw.get(..10).and_then(|day| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok());
    date.map(|date| date.format(pattern(choice).0).to_string()).unwrap_or_default()
}

fn moment<Tz: chrono::TimeZone>(raw: &Value, choice: &str, zone: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let (date, time) = pattern(choice);
    let parsed = raw.as_str().and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok());
    parsed.map(|at| at.with_timezone(zone).format(&format!("{date} {time}")).to_string()).unwrap_or_else(|| day(raw, choice))
}

fn name_of(names: &BTreeMap<i64, String>, id: &Value) -> String {
    int(id).and_then(|id| names.get(&id).cloned()).unwrap_or_default()
}

fn subtitle(payload: &Value, correspondent: &str, date: &str) -> String {
    let mut parts = vec![];
    if checked(payload, "showCorrespondentInSubtitle") {
        parts.push(correspondent);
    }
    if checked(payload, "showDateInSubtitle") {
        parts.push(date);
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" - ")
}

fn documents_view(payload: &Value, state: &mut Value, server: &Server, found: &Value, names: &Names, pictures: &BTreeMap<i64, String>) -> Value {
    let (mut view, grid, format) = (ui::View::default(), checked(payload, "gridMode"), preference(payload, "dateFormat"));
    let zone = chrono::Local;
    let mut rows = vec![];
    for document in list(&found["results"]).iter().take(RESULTS) {
        let Some(id) = int(&document["id"]) else { continue };
        let page = format!("{}/documents/{id}", server.base);
        let file = format!("{}/api/documents/{id}/preview/", server.base);
        let actions = [
            view.action("Open in Editor", "open", page.as_str()),
            view.action("Open File in Browser", "open", file.as_str()),
            view.action("Copy File URL", "copy", file.as_str()),
        ];
        let title = match show(&document["title"]) {
            title if title.is_empty() => format!("Document {id}"),
            title => title,
        };
        let (kind, sender) = (name_of(&names.types, &document["document_type"]), name_of(&names.correspondents, &document["correspondent"]));
        let picture = pictures.get(&id).map(String::as_str);
        if grid {
            let tile = json!({"id": format!("document-{id}"), "title": title, "subtitle": kind, "content": picture.unwrap_or("📄"), "actionIds": actions});
            rows.push(ui::node("Grid.Item", tile, vec![]));
            continue;
        }
        let date = day(&document["created"], &format);
        let tags: Vec<String> = list(&document["tags"]).iter().map(|tag| name_of(&names.tags, tag)).filter(|name| !name.is_empty()).collect();
        let mut item = row(&format!("document-{id}"), &title, &subtitle(payload, &sender, &date), "raycast-document-16", &[], &actions);
        let facts = labels(ASIDE, &[
            ("Type", kind),
            ("Correspondent", sender),
            ("Tags", tags.join(", ")),
            ("Created", date),
            ("Added", moment(&document["added"], &format, &zone)),
            ("Modified", moment(&document["modified"], &format, &zone)),
        ]);
        aside(&mut item, &picture.map_or_else(|| "No preview".into(), |picture| format!("![Preview]({picture})")), facts);
        rows.push(item);
    }
    let shown = rows.len();
    let total = int(&found["count"]).and_then(|count| usize::try_from(count).ok()).unwrap_or(shown).max(shown);
    let heading = if total > shown { format!("First {shown} of {total} documents") } else { shared::count(shown, "document") };
    let props = json!({"searchBarPlaceholder": "Search documents", "isShowingDetail": !grid});
    let root = if grid {
        ui::node("Grid", props, vec![ui::node("Grid.Section", json!({"title": heading}), rows)])
    } else {
        ui::node("List", props, vec![ui::section(&heading, rows)])
    };
    shared::finish(state, view, "Search Documents", root)
}

async fn search_view(payload: &Value, state: &mut Value, fresh: bool) -> Value {
    const TITLE: &str = "Search Documents";
    let server = match Server::new(payload) {
        Ok(server) => server,
        Err(reason) => return shared::failed(state, "Set Up Paperless-ngx", &reason),
    };
    let query = shared::query(state);
    if query.trim().is_empty() {
        return shared::notice(state, ui::View::default(), TITLE, "Type a word from a title or from the text of a document.", &[], None);
    }
    let path = format!("/api/documents/?query={}&page_size={RESULTS}&truncate_content=true", tezbar_extension_sdk::encode_component(query.trim()));
    let (found, names) = match tokio::try_join!(server.json(&path), server.all_names(fresh)) {
        Ok(found) => found,
        Err(reason) => return shared::failed(state, "Could Not Search", &reason),
    };
    if list(&found["results"]).is_empty() {
        let mut view = ui::View::default();
        let actions = [view.action("Refresh", "refresh", Value::Null)];
        return shared::notice(state, view, "No Documents Found", "Try another word.", &actions, None);
    }
    let pictures = server.pictures(list(&found["results"])).await;
    documents_view(payload, state, &server, &found, &names, &pictures)
}

// ---- Upload ----

/// Names that are used once. The app shows a tag by its value, so the value has to be the name.
fn unique(names: &BTreeMap<i64, String>) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = vec![];
    for (id, name) in names {
        let taken = out.iter().any(|(known, _)| known == name);
        out.push((if taken || name.is_empty() { format!("{name} ({id})").trim().to_owned() } else { name.clone() }, *id));
    }
    out.sort_by_key(|(name, _)| name.to_lowercase());
    out
}

fn picker(id: &str, title: &str, names: &BTreeMap<i64, String>) -> Value {
    let named: Vec<(String, String)> = unique(names).into_iter().map(|(name, id)| (id.to_string(), name)).collect();
    let mut options = vec![(AUTOMATIC, "Automatic")];
    options.extend(named.iter().take(3000).map(|(id, name)| (id.as_str(), name.as_str())));
    choice(id, title, AUTOMATIC, &options)
}

async fn upload_view(payload: &Value, state: &mut Value, fresh: bool) -> Value {
    let loaded = match Server::new(payload) {
        Ok(server) => server.all_names(fresh).await.map_err(|reason| ("Could Not Load Your Tags", reason)),
        Err(reason) => Err(("Set Up Paperless-ngx", reason)),
    };
    let names = match loaded {
        Ok(names) => names,
        Err((title, reason)) => return shared::failed(state, title, &reason),
    };
    let mut view = ui::View::default();
    let actions = [view.submit("Upload Document", "upload", Value::Null), view.action("Refresh Tags and Names", "refresh", Value::Null)];
    let tags = unique(&names.tags).into_iter().take(3000);
    let tags = tags.map(|(name, _)| ui::node("Form.TagPicker.Item", json!({"value": name, "title": name}), vec![])).collect();
    let file = json!({"id": "filePaths", "title": "File", "allowMultipleSelection": false, "canChooseFiles": true, "canChooseDirectories": false});
    let fields = vec![
        ui::node("Form.FilePicker", file, vec![]),
        field("TextField", "title", "Title", "", "Optional, the file name is used otherwise"),
        field("DatePicker", "created", "Date Created", "", "Optional, for example 2026-01-31"),
        picker("correspondent", "Correspondent", &names.correspondents),
        picker("type", "Document Type", &names.types),
        ui::node("Form.TagPicker", json!({"id": "tags", "title": "Tags"}), tags),
    ];
    shared::finish(state, view, "Upload Document", form(&actions, fields))
}

/// "2026-01-31", also when the picker adds a time.
fn read_date(raw: &str) -> Result<Option<String>, String> {
    if raw.is_empty() {
        return Ok(None);
    }
    let date = raw.get(..10).and_then(|day| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok());
    date.map(|date| Some(date.to_string())).ok_or_else(|| "Enter the date as year-month-day, for example 2026-01-31".into())
}

/// The fields of the upload besides the file.
fn upload_fields(payload: &Value, tags: &BTreeMap<i64, String>) -> Result<Vec<(&'static str, String)>, String> {
    let mut out = vec![];
    let title = ui::clean_line(&entered(payload, "title"), 512);
    if title.chars().count() > 128 {
        return Err("Paperless-ngx allows titles of up to 128 characters".into());
    }
    if !title.is_empty() {
        out.push(("title", title));
    }
    out.extend(read_date(&entered(payload, "created"))?.map(|date| ("created", date)));
    for (field, name) in [("correspondent", "correspondent"), ("type", "document_type")] {
        let id = entered(payload, field);
        if id.parse::<u64>().is_ok() {
            out.push((name, id));
        }
    }
    let known = unique(tags);
    for name in list(&payload["formValues"]["tags"]).iter().filter_map(Value::as_str) {
        let (_, id) = known.iter().find(|(tag, _)| tag == name).ok_or_else(|| format!("The tag \"{name}\" no longer exists. Refresh the tags."))?;
        out.push(("tags", id.to_string()));
    }
    Ok(out)
}

fn read_file(path: PathBuf) -> Result<(String, Vec<u8>), String> {
    let about = std::fs::metadata(&path).map_err(|_| "The file could not be read")?;
    if !about.is_file() {
        return Err("Choose a file, not a folder".into());
    }
    if about.len() > FILE_LIMIT {
        return Err("Files of up to 200 MB can be uploaded here".into());
    }
    let name = path.file_name().ok_or("The file has no name")?.to_string_lossy().into_owned();
    Ok((name, std::fs::read(&path).map_err(|_| "The file could not be read")?))
}

/// The reason in an answer such as {"document": ["File type text/x not supported"]}.
fn refusal(reply: &Reply) -> Option<String> {
    let body = reply.json().ok()?;
    let first = body.as_object()?.values().next()?;
    let reason = show(if first.is_array() { &first[0] } else { first });
    (!reason.is_empty()).then(|| format!("Paperless-ngx refused the document: {reason}"))
}

async fn upload(payload: &Value) -> Result<String, String> {
    let server = Server::new(payload)?;
    let path = picked(payload, "filePaths").ok_or("Choose a file to upload")?;
    let fields = upload_fields(payload, &server.names("tags", false).await?)?;
    let (name, bytes) = blocking(move || read_file(path)).await?;
    let form = fields.into_iter().fold(Form::new(), |form, (field, value)| form.text(field, value));
    let form = form.part("document", Part::bytes(bytes).file_name(name.clone()));
    let mut request = server.ask("/api/documents/post_document/").body(Body::Multipart(form));
    request.method = reqwest::Method::POST;
    request.timeout = Duration::from_secs(150);
    let reply = request.send().await?;
    if (300..400).contains(&reply.status) {
        return Err("The server sends requests to another address. Enter that address in the settings.".into());
    }
    if reply.status == 400 {
        if let Some(reason) = refusal(&reply) {
            return Err(reason);
        }
    }
    reply.success()?;
    Ok(format!("Uploaded {name}. Paperless-ngx is processing it."))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let uploads = command == "documentForm";
    let root = if uploads { json!({"screen": "upload"}) } else { json!({"screen": "search", "q": ""}) };
    let fresh = match step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, _) if verb == "upload" => {
            let said = upload(payload).await?;
            return Ok(say(upload_view(payload, state, false).await, &said));
        }
        Step::Verb(..) => false,
        Step::Show { fresh } => fresh,
    };
    Ok(if uploads { upload_view(payload, state, fresh).await } else { search_view(payload, state, fresh).await })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[test]
    fn dates_follow_the_chosen_format() {
        let zone = FixedOffset::east_opt(5 * 3600).unwrap();
        let at = json!("2026-03-04T20:05:06.123Z");
        for (choice, expected) in [
            ("YYYY-MM-DD HH:MM", "2026-03-05 01:05"),
            ("DD.MM.YYYY HH:MM", "05.03.2026 01:05"),
            ("DD/MM/YYYY HH:MM", "05/03/2026 01:05"),
            ("MM/DD/YYYY  hh:MM", "03/05/2026 01:05 AM"),
            ("", "2026-03-05 01:05"),
        ] {
            assert_eq!(moment(&at, choice, &zone), expected, "{choice}");
        }
        assert_eq!(day(&json!("2026-03-04T23:00:00-08:00"), "DD.MM.YYYY HH:MM"), "04.03.2026");
        for odd in [json!(null), json!("вчера, наверное"), json!(5)] {
            assert_eq!(moment(&odd, "", &zone), "");
        }
        assert_eq!(read_date("2026-01-31T10:00:00Z").unwrap().as_deref(), Some("2026-01-31"));
        assert_eq!(read_date("").unwrap(), None);
        assert!(read_date("31.01.2026").is_err() && read_date("2026-02-30").is_err());
    }

    #[test]
    fn subtitles_show_what_was_chosen() {
        let both = json!({"preferences": {"showCorrespondentInSubtitle": true, "showDateInSubtitle": true}});
        assert_eq!(subtitle(&both, "Банк", "2026-01-01"), "Банк - 2026-01-01");
        assert_eq!(subtitle(&both, "", "2026-01-01"), "2026-01-01");
        assert_eq!(subtitle(&json!({}), "Банк", "x"), "");
    }

    #[test]
    fn upload_fields_are_checked() {
        let tags = BTreeMap::from([(1, "Счёт".to_owned()), (2, "Счёт".into()), (3, "a".into())]);
        assert_eq!(unique(&tags), [("a".into(), 3), ("Счёт".into(), 1), ("Счёт (2)".to_owned(), 2)]);
        let payload = json!({"formValues": {"title": " Договор 📄 ", "created": "2026-01-31", "correspondent": "-1", "type": "4", "tags": ["Счёт (2)", "a"]}});
        let fields = upload_fields(&payload, &tags).unwrap();
        assert_eq!(fields, [("title", "Договор 📄"), ("created", "2026-01-31"), ("document_type", "4"), ("tags", "2"), ("tags", "3")].map(|(a, b)| (a, b.to_owned())));
        assert!(upload_fields(&json!({"formValues": {"tags": ["gone"]}}), &tags).unwrap_err().contains("gone"));
        assert!(upload_fields(&json!({"formValues": {"title": "ж".repeat(129)}}), &tags).is_err());
        assert!(upload_fields(&json!(null), &tags).unwrap().is_empty());
    }
}
