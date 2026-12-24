//! EdgeStore: public file uploads to buckets whose keys the user saved here.
use crate::{
    kit::{self, array, copy, danger, icon, refresh, size, tag, text, After, App, Fault, Page, Row, View},
    secrets,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "buckets";
const API: &str = "https://api.edgestore.dev/request-upload";
const MAX_FILES: usize = 50;
const MAX_BYTES: u64 = 200 * 1024 * 1024;
/// The app ends a command after five minutes, two of which the question may take.
const UPLOAD_TIME: Duration = Duration::from_secs(170);

fn valid_name(name: &str) -> bool {
    (3..=63).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// The value of `name=` in text copied from the EdgeStore dashboard, also when the line
/// breaks were lost in a one-line field.
fn pasted(text: &str, name: &str) -> Option<String> {
    let (_, rest) = text.split_once(&format!("{name}="))?;
    let rest = rest.split("EDGE_STORE_").next()?;
    let value = rest.split_whitespace().next()?.trim_matches(['"', '\'']);
    (!value.is_empty()).then(|| value.to_owned())
}

fn keys(access: &str, secret: &str) -> (String, String) {
    for field in [access, secret] {
        if let (Some(a), Some(s)) = (pasted(field, "EDGE_STORE_ACCESS_KEY"), pasted(field, "EDGE_STORE_SECRET_KEY")) {
            return (a, s);
        }
    }
    (access.trim().into(), secret.trim().into())
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned())
}

/// Without the keys, for screens.
fn brief(bucket: &Value) -> Value {
    json!({"id": bucket["id"], "name": bucket["name"], "temporary": bucket["temporary"] == true})
}

fn label(bucket: &Value) -> String {
    format!("{}{}", text(bucket, "name"), if bucket["temporary"] == true { " (temporary)" } else { "" })
}

fn explain(status: u16, body: &Value) -> String {
    match status {
        401 | 403 => "EdgeStore did not accept the keys of this bucket. Set it up again.".into(),
        _ => {
            let said = ui::clean_line(text(body, "message"), 300);
            if said.is_empty() { format!("EdgeStore answered with HTTP {status}") } else { said }
        }
    }
}

/// Registers one file and sends its content. Neither step is repeated.
async fn upload(bucket: &Value, path: &str, deadline: Instant) -> Result<String, String> {
    let left = || deadline.saturating_duration_since(Instant::now()).as_secs();
    if left() < 2 {
        return Err("There was no time left. Upload it separately.".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|_| "The file could not be read")?;
    let name = file_name(path);
    let kind = mime_guess::from_path(path).first_or_octet_stream().to_string();
    let extension = Path::new(path).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let login = STANDARD.encode(format!("{}:{}", text(bucket, "accessKey"), text(bucket, "secretKey")));
    let body = json!({
        "bucketName": bucket["name"], "bucketType": "FILE", "isPublic": true, "path": [], "extension": extension,
        "size": bytes.len(), "mimeType": kind, "metadata": {}, "fileName": name, "isTemporary": bucket["temporary"] == true,
    });
    let reply = web::Request::post(API, body).header("Authorization", format!("Basic {login}")).timeout(left().clamp(2, 30)).send().await?;
    let answer = reply.json().unwrap_or(Value::Null);
    if !reply.ok() {
        return Err(explain(reply.status, &answer));
    }
    let (target, url) = (text(&answer, "signedUrl"), text(&answer, "url"));
    let Some(url) = web::safe_link(url).filter(|_| !target.is_empty()) else {
        return Err("EdgeStore sent no address for the file".into());
    };
    let request = web::Request::new(reqwest::Method::PUT, target).body(web::Body::Bytes(bytes, kind)).timeout(left().max(2));
    let sent = request.send().await?;
    if !sent.ok() {
        return Err(format!("The storage did not take the file (HTTP {})", sent.status));
    }
    Ok(url)
}

struct EdgeStore {
    command: String,
}

impl EdgeStore {
    fn draw_setup(screen: &Value, view: &mut View) -> Page {
        let save = view.submit("Set Up Bucket", "save", Value::Null);
        let fields = vec![
            kit::describe("Keys", "Copy both lines from the EdgeStore dashboard into one of the key fields, or enter each key."),
            kit::field("PasswordField", "accessKey", "Access Key", screen, json!(""), json!({})),
            kit::field("PasswordField", "secretKey", "Secret Key", screen, json!(""), json!({})),
            kit::field("TextField", "bucketName", "Bucket Name", screen, json!(""), json!({"required": true, "placeholder": "my-files", "info": "The first upload creates the bucket if it is new. Only public buckets are supported."})),
            kit::field("Checkbox", "temporaryFiles", "", screen, json!(false), json!({"label": "Mark uploads as temporary", "info": "EdgeStore deletes temporary files after a day."})),
        ];
        Page::new("Setup Bucket", kit::form(fields, vec![save]))
    }

    fn draw_buckets(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let add = view.action("Set Up Another Bucket", "push", json!({"name": "setup"}));
        kit::key(view, "n");
        let mut children = vec![];
        for b in array(&screen["buckets"]) {
            let (id, name) = (text(b, "id"), text(b, "name"));
            let (last, temporary) = (screen["last"] == id, b["temporary"] == true);
            let mut actions = vec![view.action("Upload Files", "push", json!({"name": "upload", "bucket": id}))];
            if !last {
                actions.push(view.action("Use This Bucket First", "last", b.clone()));
            }
            actions.push(view.action(if temporary { "Keep Uploads for Good" } else { "Make Uploads Temporary" }, "temporary", b.clone()));
            actions.push(add.clone());
            actions.push(danger(view, "Remove Bucket", "remove", b.clone()));
            actions.push(again.clone());
            children.push(
                Row {
                    id,
                    title: name,
                    icon: icon("hard-drive", "blue"),
                    accessories: vec![tag(if temporary { "Temporary" } else { "" }, "orange"), kit::note(if last { "Last used" } else { "" })],
                    actions,
                    ..Row::default()
                }
                .build(),
            );
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Buckets", "Set up a bucket with the keys from the EdgeStore dashboard.", &[add]));
        }
        Page::new("Buckets", kit::list(children, json!({"searchBarPlaceholder": "Bucket name"})))
    }

    fn draw_upload(screen: &Value, view: &mut View) -> Page {
        let buckets = array(&screen["buckets"]);
        if buckets.is_empty() {
            let add = view.action("Set Up Bucket", "push", json!({"name": "setup"}));
            let empty = ui::empty("List.EmptyView", "No Buckets", "Set up a bucket before uploading files.", &[add]);
            return Page::new("Upload Files", kit::list(vec![empty], json!({})));
        }
        let send = view.submit("Upload", "upload", Value::Null);
        let options: Vec<Value> = buckets.iter().map(|b| json!([b["id"], label(b)])).collect();
        let first = [text(screen, "bucket"), text(screen, "last")]
            .into_iter()
            .find(|id| buckets.iter().any(|b| b["id"] == *id))
            .unwrap_or_else(|| text(&buckets[0], "id"));
        let fields = vec![
            kit::field("Dropdown", "bucketRefId", "Bucket", screen, json!(first), json!({"options": options})),
            kit::field("FilePicker", "files", "Files", screen, screen["files"].clone(), json!({"allowMultipleSelection": true, "canChooseDirectories": false})),
            kit::describe("", "Anyone who has the address of an uploaded file can open it."),
        ];
        Page::new("Upload Files", kit::form(fields, vec![send]))
    }

    fn draw_results(screen: &Value, view: &mut View) -> Page {
        let urls: Vec<&str> = array(&screen["results"]).iter().filter_map(|r| r["url"].as_str()).collect();
        let all = copy(view, "Copy All URLs", &urls.join("\n"), "URLs copied");
        let children = array(&screen["results"])
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let mut row = Row { title: text(r, "name"), ..Row::default() };
                let id = i.to_string();
                row.id = &id;
                if let Some(url) = r["url"].as_str() {
                    row.subtitle = url;
                    row.icon = icon("check-circle", "green");
                    row.actions = vec![copy(view, "Copy URL", url, "URL copied"), view.action("Open File", "open", url), all.clone()];
                } else {
                    row.subtitle = text(r, "error");
                    row.icon = icon("warning", "red");
                    row.accessories = vec![tag("Not Uploaded", "red")];
                    row.actions = if urls.is_empty() { vec![] } else { vec![all.clone()] };
                }
                row.build()
            })
            .collect();
        Page::new("Uploaded Files", kit::list(children, json!({})))
    }

    async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let (access, secret) = keys(text(form, "accessKey"), text(form, "secretKey"));
        let name = text(form, "bucketName").trim().to_owned();
        let mut errors = vec![];
        for (field, key) in [("accessKey", &access), ("secretKey", &secret)] {
            if key.is_empty() {
                errors.push((field, "Enter this key".to_owned()));
            } else if key.chars().any(|c| c.is_whitespace() || c.is_control() || !c.is_ascii()) {
                errors.push((field, "This does not look like a key".into()));
            }
        }
        if !valid_name(&name) {
            errors.push(("bucketName", "Use 3 to 63 letters, digits or hyphens, with no hyphen at the ends".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let id = format!("b{}", chrono::Utc::now().timestamp_micros());
        let bucket = json!({"id": id, "accessKey": access, "secretKey": secret, "name": name, "temporary": form["temporaryFiles"] == true});
        secrets::update(ctx, STORE, move |store| {
            let mut list = array(&store["list"]).to_vec();
            list.push(bucket);
            *store = json!({"list": list, "last": id});
            Ok(())
        })
        .await?;
        *screen = json!({"name": "buckets"});
        Ok(After::Changed("Bucket Set Up".into(), name))
    }

    async fn send(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let files: Vec<String> = array(&form["files"]).iter().filter_map(Value::as_str).filter(|f| !f.is_empty()).map(str::to_owned).collect();
        if files.is_empty() {
            return Err(kit::invalid(screen, payload, &[("files", "Choose at least one file".into())]));
        }
        if files.len() > MAX_FILES {
            return Err(kit::invalid(screen, payload, &[("files", format!("Choose at most {MAX_FILES} files at a time"))]));
        }
        kit::typed(screen, payload);
        let id = form["bucketRefId"].clone();
        let saved = secrets::load(ctx, STORE).await?;
        let bucket = array(&saved["list"]).iter().find(|b| b["id"] == id).cloned().ok_or("This bucket was removed. Choose another one.")?;
        let mut total = 0;
        for file in &files {
            match tokio::fs::metadata(file).await {
                Ok(facts) if facts.is_file() => total += facts.len(),
                _ => return Err(kit::invalid(screen, payload, &[("files", format!("{} is not a readable file", file_name(file)))])),
            }
        }
        if total > MAX_BYTES {
            let error = format!("These files have {}. At most {} fit into one upload.", size(total as f64), size(MAX_BYTES as f64));
            return Err(kit::invalid(screen, payload, &[("files", error)]));
        }
        let mut names: Vec<String> = files.iter().take(10).map(|f| file_name(f)).collect();
        if files.len() > 10 {
            names.push(format!("and {} more", files.len() - 10));
        }
        let title = format!("Upload {} to {}?", if files.len() == 1 { "1 file".into() } else { format!("{} files", files.len()) }, label(&bucket));
        let message = format!("{}\n\n{} in total. Anyone who has the address can open an uploaded file.", names.join("\n"), size(total as f64));
        if !kit::confirm(ctx, &title, &message, "Upload").await? {
            return Ok(After::Stay);
        }
        let deadline = Instant::now() + UPLOAD_TIME;
        let mut results = vec![];
        for file in &files {
            let name = file_name(file);
            results.push(match upload(&bucket, file, deadline).await {
                Ok(url) => json!({"name": name, "url": url}),
                Err(error) => json!({"name": name, "error": error}),
            });
        }
        let urls: Vec<&str> = results.iter().filter_map(|r| r["url"].as_str()).collect();
        if urls.is_empty() {
            let why = results.first().map(|r| text(r, "error").to_owned()).unwrap_or_default();
            return Err(Fault::titled("Nothing Was Uploaded", why));
        }
        // The files are online by now, so neither of these may turn that into a failure.
        let copied = sdk::copy(ctx, &urls.join("\n")).await.is_ok_and(|r| ui::checked(r, "").is_ok());
        let _ = secrets::update(ctx, STORE, move |store| {
            store["last"] = id;
            Ok(())
        })
        .await;
        let done = format!("{} of {}{}", urls.len(), results.len(), if copied { ", URLs copied" } else { "" });
        *screen = json!({"name": "results", "results": results});
        Ok(After::Said("Uploaded".into(), done))
    }
}

impl App for EdgeStore {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": match self.command.as_str() { "setup-bucket" => "setup", "upload-files" => "upload", _ => "buckets" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let name = text(screen, "name").to_owned();
        if matches!(name.as_str(), "buckets" | "upload") {
            let saved = secrets::load(ctx, STORE).await?;
            screen["buckets"] = array(&saved["list"]).iter().map(brief).collect();
            screen["last"] = saved["last"].clone();
        }
        if name == "upload" && screen["files"].is_null() {
            // Files selected in the file manager. Having none is not a problem.
            let selected = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.unwrap_or_default();
            let paths: Vec<&str> = match &selected {
                Value::String(one) => vec![one],
                many => array(many).iter().filter_map(Value::as_str).collect(),
            };
            let mut files = vec![];
            for path in paths.into_iter().filter(|p| !p.is_empty()).take(MAX_FILES) {
                if tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file()) {
                    files.push(path.to_owned());
                }
            }
            screen["files"] = json!(files);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "setup" => Self::draw_setup(screen, view),
            "upload" => Self::draw_upload(screen, view),
            "results" => Self::draw_results(screen, view),
            _ => Self::draw_buckets(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = text(&data, "name").to_owned();
        let id = data["id"].clone();
        match verb {
            "save" => Self::save(ctx, payload, screen).await,
            "upload" => Self::send(ctx, payload, screen).await,
            "last" => {
                secrets::update(ctx, STORE, move |store| {
                    store["last"] = id;
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Selected".into(), name))
            }
            "temporary" => {
                let on = data["temporary"] != true;
                secrets::update(ctx, STORE, move |store| {
                    let list = store["list"].as_array_mut().ok_or("This bucket was removed")?;
                    let bucket = list.iter_mut().find(|b| b["id"] == id).ok_or("This bucket was removed")?;
                    bucket["temporary"] = json!(on);
                    Ok(())
                })
                .await?;
                let said = if on { "New Uploads Are Temporary" } else { "New Uploads Are Kept" };
                Ok(After::Changed(said.into(), name))
            }
            "remove" => {
                let message = "Its keys are deleted from this computer. The bucket and its files stay at EdgeStore.";
                if !kit::confirm(ctx, &format!("Remove {name}?"), message, "Remove").await? {
                    return Ok(After::Stay);
                }
                secrets::update(ctx, STORE, move |store| {
                    let mut list = array(&store["list"]).to_vec();
                    list.retain(|b| b["id"] != id);
                    if store["last"] == id {
                        store["last"] = list.last().map_or(Value::Null, |b| b["id"].clone());
                    }
                    store["list"] = json!(list);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Bucket Removed".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&EdgeStore { command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_rules_of_the_service() {
        for good in ["abc", "my-files-2", "A1b", &"x".repeat(63)] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", "ab", "-abc", "abc-", "a_b_c", "файлы", "a b", &"x".repeat(64)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn both_keys_are_found_in_a_paste() {
        let expected = ("AAA".to_owned(), "SSS=".to_owned());
        assert_eq!(keys("EDGE_STORE_ACCESS_KEY=AAA\nEDGE_STORE_SECRET_KEY=SSS=\n", ""), expected);
        assert_eq!(keys("", "EDGE_STORE_SECRET_KEY=\"SSS=\"EDGE_STORE_ACCESS_KEY='AAA'"), expected);
        assert_eq!(keys(" AAA ", "SSS="), expected);
        assert_eq!(keys("EDGE_STORE_ACCESS_KEY=", "x"), ("EDGE_STORE_ACCESS_KEY=".into(), "x".into()));
    }

    #[test]
    fn screens_never_hold_keys() {
        let bucket = json!({"id": "1", "name": "n", "accessKey": "AAA", "secretKey": "SSS", "temporary": true});
        assert_eq!(brief(&bucket), json!({"id": "1", "name": "n", "temporary": true}));
        assert_eq!(label(&bucket), "n (temporary)");
        assert!(explain(401, &Value::Null).contains("keys") && explain(500, &Value::Null).contains("500"));
        assert_eq!(explain(400, &json!({"message": "Too big"})), "Too big");
    }
}
