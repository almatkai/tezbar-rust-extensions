//! Backups of Firestore collections as JSON files, and back.
//!
//! The files are those of the npm package `firestore-export-import`, which the original uses: a
//! collection is an object of documents by ID, and collections inside a document are kept in its
//! `subCollection` by their full path. Times are `{_seconds, _nanoseconds}`, places are
//! `{_latitude, _longitude}` and bytes are `{type: "Buffer", data}`.
mod service;
mod values;

use crate::{files, kit::{self, text, Fault}};
use serde_json::{json, Map, Value};
use service::Service;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SUB: &str = "subCollection";
/// The app ends a command after 300 seconds.
const TIME: Duration = Duration::from_secs(270);
const FILE_LIMIT: u64 = 100 * 1024 * 1024;
/// A commit is all or nothing, holds at most 500 writes and about 10 MB.
const WRITES: usize = 300;
const BYTES: usize = 6 * 1024 * 1024;

type Documents = Map<String, Value>;

fn plural(count: usize, word: &str) -> String {
    kit::plural(count, word)
}

/// Collections and documents take turns in a path, and a collection comes first.
fn is_collection(path: &str) -> bool {
    path.split('/').count() % 2 == 1 && path.split('/').all(valid_name)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && name.len() <= 1500 && !name.contains('/')
}

// --- export -----------------------------------------------------------------------------------

/// Everything below the given collections, by collection path.
async fn fetch(service: &Arc<Service>, roots: Vec<String>, limit: usize) -> Result<BTreeMap<String, Documents>, Fault> {
    let mut all = BTreeMap::new();
    let mut level = roots;
    while !level.is_empty() {
        let of = service.clone();
        let read = kit::fan_out(level, 4, move |path| {
            let service = of.clone();
            async move { service.documents(&path, limit).await.map(|documents| (path, documents)) }
        })
        .await;
        let mut parents = vec![];
        for result in read {
            let (path, documents) = result?;
            parents.extend(documents.keys().map(|id| format!("{path}/{id}")));
            all.insert(path, documents);
        }
        let of = service.clone();
        let below = kit::fan_out(parents, 16, move |document| {
            let service = of.clone();
            async move { service.collections(&document).await.map(|ids| (document, ids)) }
        })
        .await;
        level = vec![];
        for result in below {
            let (document, ids) = result?;
            level.extend(ids.into_iter().map(|id| format!("{document}/{id}")));
        }
    }
    Ok(all)
}

/// Puts every collection that lies inside a document into that document.
fn nest(mut flat: BTreeMap<String, Documents>) -> Documents {
    let mut paths: Vec<String> = flat.keys().filter(|path| path.contains('/')).cloned().collect();
    // The deepest first, so each is complete before it moves.
    paths.sort_by_key(|path| std::cmp::Reverse(path.matches('/').count()));
    let mut out = Documents::new();
    for path in paths {
        let Some(documents) = flat.remove(&path) else { continue };
        let above = path.rsplit_once('/').and_then(|(document, _)| document.rsplit_once('/'));
        let parent = above.and_then(|(collection, id)| flat.get_mut(collection)?.get_mut(id)?.as_object_mut());
        let slot = parent.map(|parent| parent.entry(SUB).or_insert_with(|| json!({})));
        match slot.and_then(Value::as_object_mut) {
            Some(slot) => slot.insert(path, Value::Object(documents)),
            // A collection asked for by its path has no document around it.
            None => out.insert(path, Value::Object(documents)),
        };
    }
    out.extend(flat.into_iter().map(|(path, documents)| (path, Value::Object(documents))));
    out
}

/// A leading number, as the original reads it. Anything else means no limit.
fn limit(raw: &str) -> usize {
    let digits: String = raw.trim().chars().take_while(char::is_ascii_digit).collect();
    match digits.parse() {
        Ok(0) | Err(_) => usize::MAX,
        Ok(number) => number,
    }
}

fn pretty(value: &Value) -> Result<Vec<u8>, String> {
    use serde::Serialize;
    let mut out = vec![];
    let mut writer = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b"    "));
    value.serialize(&mut writer).map_err(|_| "The data could not be written as JSON")?;
    Ok(out)
}

async fn export(ctx: &ExtensionContext, preferences: &Value) -> Result<String, Fault> {
    let folder = PathBuf::from(text(preferences, "exportFileStorage").trim());
    if !folder.is_absolute() || !tokio::fs::metadata(&folder).await.is_ok_and(|found| found.is_dir()) {
        return Err(Fault::titled("Folder Needed", "Choose an existing folder for the export in the extension settings."));
    }
    let service = Arc::new(Service::sign_in(preferences).await?);
    let mut wanted: Vec<String> = text(preferences, "collectionList").split(',').map(|name| name.trim().to_owned()).filter(|name| !name.is_empty()).collect();
    if let Some(wrong) = wanted.iter().find(|name| !is_collection(name)) {
        return Err(Fault::titled("Unknown Collection", format!("“{}” is not the name of a collection. Correct the list in the extension settings.", ui::clean_line(wrong, 100))));
    }
    if wanted.is_empty() {
        wanted = service.collections("").await?;
    }
    wanted.sort();
    wanted.dedup();
    let flat = fetch(&service, wanted, limit(text(preferences, "limitDocumentExport"))).await?;
    let count: usize = flat.values().map(Map::len).sum();
    if count == 0 {
        return Err(Fault::titled("Nothing to Export", format!("No documents were found in the project {}, so no file was saved. Check the names of the collections in the extension settings.", service.project)));
    }
    let data = nest(flat);
    let stamp = chrono::Local::now().format("%Y-%m-%d_%-H%M");
    let mut saved = vec![];
    if preferences["fileByCollection"] == true {
        for (name, documents) in data {
            let bytes = pretty(&json!({name.as_str(): documents}))?;
            saved.push(files::save(folder.clone(), &format!("{name}_{stamp}"), "collection", ".json", bytes).await?);
        }
    } else {
        saved.push(files::save(folder, &format!("backup_{stamp}"), "backup", ".json", pretty(&Value::Object(data))?).await?);
    }
    if let Some(first) = saved.first() {
        // The backup is complete even when its folder cannot be shown.
        let _ = files::reveal(ctx, first).await;
    }
    let name = saved.first().map(|path| files::label(path)).unwrap_or_default();
    let place = if saved.len() == 1 { name } else { plural(saved.len(), "file") };
    Ok(format!("Exported {} to {place}", plural(count, "document")))
}

// --- import -----------------------------------------------------------------------------------

/// The documents of a file by their full path, with their collections in a list of their own.
fn unfold(mut data: Value, out: &mut BTreeMap<String, Value>) -> Result<(), String> {
    let mut waiting = vec![(String::new(), data.take())];
    while let Some((above, collections)) = waiting.pop() {
        let Value::Object(collections) = collections else {
            return Err("it is not an object of collections".into());
        };
        for (name, documents) in collections {
            let path = format!("{above}{name}");
            if !is_collection(&path) {
                return Err(format!("“{}” is not the name of a collection", ui::clean_line(&path, 100)));
            }
            let (listed, documents): (bool, Vec<(String, Value)>) = match documents {
                Value::Object(documents) => (false, documents.into_iter().collect()),
                Value::Array(documents) => (true, documents.into_iter().map(|one| Ok((service::new_id()?, one))).collect::<Result<_, String>>()?),
                _ => return Err(format!("the collection “{}” holds no documents", ui::clean_line(&path, 100))),
            };
            for (id, document) in documents {
                let place = format!("{path}/{id}");
                let Value::Object(mut fields) = document else {
                    return Err(format!("“{}” is not a document", ui::clean_line(&place, 100)));
                };
                if !valid_name(&id) {
                    return Err(format!("“{}” is not a possible document ID", ui::clean_line(&id, 100)));
                }
                if let Some(below) = fields.remove(SUB) {
                    // Below a document without an ID in the file the names are short.
                    waiting.push((if listed { format!("{place}/") } else { String::new() }, below));
                }
                let encoded = values::encode_fields(&fields).map_err(|problem| format!("“{}” {problem}", ui::clean_line(&place, 100)))?;
                out.insert(place, encoded);
            }
        }
    }
    Ok(())
}

async fn read_file(path: &str) -> Result<Value, String> {
    let name = ui::clean_line(&files::label(path.as_ref()), 100);
    let about = tokio::fs::metadata(path).await.map_err(|_| format!("{name} cannot be read"))?;
    if !about.is_file() || about.len() > FILE_LIMIT {
        return Err(format!("{name} is not a file of at most 100 MB"));
    }
    let bytes = tokio::fs::read(path).await.map_err(|_| format!("{name} cannot be read"))?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    serde_json::from_slice(bytes).map_err(|_| format!("{name} is not a JSON file"))
}

/// The question before an import: what is written, where, and what is lost.
fn question(project: &str, names: &[String], documents: &BTreeMap<String, Value>, existing: usize, twice: usize) -> String {
    let mut collections: BTreeMap<&str, usize> = BTreeMap::new();
    for path in documents.keys() {
        *collections.entry(path.split('/').next().unwrap_or_default()).or_default() += 1;
    }
    let mut parts: Vec<String> = collections.iter().take(12).map(|(name, count)| format!("{} ({count})", ui::clean_line(name, 60))).collect();
    if collections.len() > parts.len() {
        parts.push(format!("{} more", collections.len() - parts.len()));
    }
    let mut message = format!("{} will be written to the Firebase project {project}: {}.", plural(documents.len(), "document"), parts.join(", "));
    message.push_str(&match existing {
        0 => " None of them exists there yet.".to_owned(),
        _ => format!(" {existing} of them already exist there and will be overwritten completely; what they hold now is lost."),
    });
    if twice > 0 {
        message.push_str(&format!(" {} in more than one file; the last file counts.", if twice == 1 { "1 document is".to_owned() } else { format!("{twice} documents are") }));
    }
    let shown: Vec<String> = names.iter().take(5).map(|name| ui::clean_line(name, 80)).collect();
    message.push_str(&format!(" From: {}{}.", shown.join(", "), if names.len() > shown.len() { " and more" } else { "" }));
    message
}

/// Cuts the documents into commits.
fn batches(project: &Service, documents: BTreeMap<String, Value>) -> Vec<Vec<Value>> {
    let mut all: Vec<Vec<Value>> = vec![];
    let mut size = 0;
    for (path, fields) in documents {
        let write = json!({"update": {"name": project.name(&path), "fields": fields}});
        let bytes = write.to_string().len();
        match all.last_mut().filter(|batch| batch.len() < WRITES && size + bytes <= BYTES) {
            Some(batch) => batch.push(write),
            None => {
                all.push(vec![write]);
                size = 0;
            }
        }
        size += bytes;
    }
    all
}

async fn import(ctx: &ExtensionContext, preferences: &Value) -> Result<String, Fault> {
    let began = Instant::now();
    let selected = ctx.host("host.selection.read", json!({"kind": "files"})).await.unwrap_or(Value::Null);
    let selected = match selected {
        Value::String(one) if !one.is_empty() => vec![one],
        many => kit::strings(&many),
    };
    if selected.is_empty() {
        let place = if cfg!(windows) { "File Explorer" } else { "Finder" };
        return Err(Fault::titled("No File Selected", format!("Select one or more exported JSON files in {place}, then run this command again.")));
    }
    let (mut documents, mut names, mut total) = (BTreeMap::new(), vec![], 0);
    for path in &selected {
        let name = files::label(path.as_ref());
        let mut own = BTreeMap::new();
        let data = read_file(path).await.map_err(|problem| Fault::titled("Nothing Imported", problem))?;
        unfold(data, &mut own).map_err(|problem| Fault::titled("Nothing Imported", format!("{} cannot be used: {problem}", ui::clean_line(&name, 100))))?;
        total += own.len();
        names.push(name);
        documents.extend(own);
    }
    if documents.is_empty() {
        return Err(Fault::titled("Nothing to Import", "The selected files contain no documents."));
    }
    let service = Service::sign_in(preferences).await?;
    let existing = service.existing(documents.keys()).await?;
    let count = documents.len();
    let message = question(&service.project, &names, &documents, existing, total - count);
    if !kit::confirm(ctx, &format!("Import {} into {}?", plural(count, "document"), service.project), &message, "Import").await? {
        return Ok("Import cancelled. Nothing was written.".into());
    }
    let mut written = 0;
    for batch in batches(&service, documents) {
        let size = batch.len();
        let result = if began.elapsed() > TIME { Err("There was not enough time for the rest.".into()) } else { service.commit(batch).await };
        if let Err(fault) = result {
            let state = if written == 0 { "Nothing was written before this.".to_owned() } else { format!("{written} of {count} documents were written before this.") };
            return Err(Fault::titled("Import Stopped", format!("{}. {state} Importing the same files again is safe.", fault.message.trim_end_matches('.'))));
        }
        written += size;
    }
    Ok(format!("Imported {} into {}", plural(count, "document"), service.project))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let preferences = &payload["preferences"];
    let result = if command == "firebase-export" {
        let work = tokio::time::timeout(TIME, export(ctx, preferences));
        work.await.unwrap_or_else(|_| Err(Fault::titled("Too Much Data", "The export took longer than four and a half minutes, so no complete backup was saved. Export fewer collections at a time; the list is in the extension settings.")))
    } else {
        import(ctx, preferences).await
    };
    Ok(sdk::no_view(&result?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Documents {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn collections_move_into_their_documents() {
        let flat = BTreeMap::from([
            ("a".to_owned(), object(json!({"1": {"x": 1}, "2": {}}))),
            ("a/1/b".to_owned(), object(json!({"3": {}}))),
            ("a/1/b/3/c".to_owned(), object(json!({"4": {"y": "мир"}}))),
            ("lone/9/d".to_owned(), object(json!({"5": {}}))),
        ]);
        assert_eq!(Value::Object(nest(flat)), json!({
            "a": {"1": {"x": 1, "subCollection": {"a/1/b": {"3": {"subCollection": {"a/1/b/3/c": {"4": {"y": "мир"}}}}}}}, "2": {}},
            "lone/9/d": {"5": {}},
        }));
    }

    #[test]
    fn a_file_is_unfolded() {
        let mut out = BTreeMap::new();
        unfold(json!({"a": {"1": {"x": 1, "subCollection": {"a/1/b": {"3": {}}}}}, "list": [{"n": "😀", "subCollection": {"deep": {"7": {}}}}]}), &mut out).unwrap();
        let paths: Vec<&String> = out.keys().collect();
        assert_eq!((paths.len(), paths[0].as_str(), paths[1].as_str()), (4, "a/1", "a/1/b/3"));
        assert!(paths[3].starts_with(&format!("{}/deep/", paths[2])), "{paths:?}");
        for bad in [json!([]), json!({"a": 1}), json!({"a": {"1": 2}}), json!({"a/b": {}}), json!({"": {}}), json!({"a": {"x/y": {}}}), json!({"a": {"1": {"v": [[1]]}}}), json!({"a": {"1": {"subCollection": 5}}})] {
            assert!(unfold(bad.clone(), &mut BTreeMap::new()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_question_counts() {
        let documents = BTreeMap::from([("a/1".to_owned(), json!({})), ("a/1/b/2".to_owned(), json!({})), ("я/1".to_owned(), json!({}))]);
        let asked = question("demo", &["x.json".into()], &documents, 2, 1);
        for part in ["3 documents will be written", "project demo", "a (2), я (1)", "2 of them already exist", "1 document is in more than one file", "From: x.json."] {
            assert!(asked.contains(part), "{asked}");
        }
        assert!(question("demo", &[], &documents, 0, 0).contains("None of them exists"));
    }

    #[test]
    fn limits_and_layout() {
        assert_eq!([limit(""), limit("0"), limit("-5"), limit("десять"), limit(" 20 docs")], [usize::MAX, usize::MAX, usize::MAX, usize::MAX, 20]);
        assert_eq!(pretty(&json!({"a": {"b": 1}})).unwrap(), b"{\n    \"a\": {\n        \"b\": 1\n    }\n}");
    }
}
