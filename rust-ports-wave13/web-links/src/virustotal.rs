//! VirusTotal: look up a file, hash, IP address or web address.
//!
//! Everything starts as a lookup. A file is identified by its hash, and nothing is submitted
//! until the user has confirmed a dialog that says who will be able to see it.
use crate::shared::{self, list, ACTION, REFRESH, RUN};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://www.virustotal.com/api/v3";
const SITE: &str = "https://www.virustotal.com/gui";
const TITLE: &str = "VirusTotal";
/// Larger files need a different upload service.
const MAX_UPLOAD: u64 = 32 * 1024 * 1024;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(key) = shared::api_key(payload, "apiKey") else {
        return if op == ACTION {
            shared::open_settings(ctx).await
        } else {
            let text = "Copy the API key from your profile at virustotal.com and paste it into the extension settings. \
                        A free account is enough.";
            Ok(shared::setup(state, TITLE, text))
        };
    };
    match op {
        RUN => {
            let target = target(ctx, payload).await?;
            *state = json!({"target": target});
            check(&key, state).await;
            Ok(render(state))
        }
        REFRESH if state["screen"] == "pending" => {
            poll(&key, state).await;
            Ok(render(state))
        }
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) => match verb.as_str() {
                "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to the clipboard").await,
                "settings" => shared::open_settings(ctx).await,
                "submit" => submit(ctx, &key, state).await,
                _ => {
                    if state["screen"] == "pending" {
                        poll(&key, state).await;
                    } else {
                        check(&key, state).await;
                    }
                    Ok(render(state))
                }
            },
            None => Ok(render(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

// --- What to check --------------------------------------------------------------------------

/// The typed value, or the file selected in the file manager, or the text on the clipboard.
async fn target(ctx: &ExtensionContext, payload: &Value) -> Result<Value, String> {
    let typed = ui::text(&payload["argumentValues"], "input").trim();
    if !typed.is_empty() {
        return classify(typed);
    }
    let files = ctx.host("host.selection.read", json!({"kind": "files"})).await.unwrap_or_default();
    match list(&files) {
        [] => {}
        [file] => {
            let path = PathBuf::from(file.as_str().unwrap_or_default());
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Ok(json!({"kind": "file", "path": path.to_string_lossy(), "value": name}));
        }
        _ => return Err("Several files are selected. Select only one to check.".into()),
    }
    let text = shared::clipboard_text(ctx).await.ok_or("Type a hash, IP address or web address, select a file, or copy one of them first")?;
    classify(text.trim()).map_err(|_| "The clipboard holds no hash, IP address or web address".into())
}

fn classify(text: &str) -> Result<Value, String> {
    let kind = if matches!(text.len(), 32 | 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        "hash"
    } else if text.parse::<IpAddr>().is_ok() {
        "ip"
    } else if shared::web_url(text).is_some() {
        // Sent as typed: VirusTotal keeps separate reports for `a.com` and `https://a.com`.
        "url"
    } else {
        return Err("Enter an MD5, SHA-1 or SHA-256 hash, an IP address, or a web address".into());
    };
    Ok(json!({"kind": kind, "value": text}))
}

/// SHA-256 and size of a file, read in pieces. Dropping the future stops the reading.
async fn hash_file(path: &Path) -> Result<(String, u64), String> {
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let stop = Stop(Arc::default());
    let (path, stopped) = (path.to_owned(), stop.0.clone());
    tokio::task::spawn_blocking(move || {
        let unreadable = |_| "This file cannot be read".to_owned();
        if !std::fs::metadata(&path).map_err(unreadable)?.is_file() {
            return Err("Only files can be checked, not folders".into());
        }
        let mut file = File::open(&path).map_err(unreadable)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 1024 * 1024];
        let mut size = 0;
        loop {
            if stopped.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let read = file.read(&mut buffer).map_err(unreadable)?;
            if read == 0 {
                return Ok((hex(&hasher.finalize()), size));
            }
            hasher.update(&buffer[..read]);
            size += read as u64;
        }
    })
    .await
    .map_err(|_| "Reading the file failed")?
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// --- Service --------------------------------------------------------------------------------

/// `Ok(None)` when VirusTotal has no report.
async fn get(key: &str, path: &str) -> Result<Option<Value>, String> {
    let reply = web::Request::get(format!("{API}/{path}")).header("x-apikey", key).timeout(30).send().await?;
    if reply.status == 404 {
        return Ok(None);
    }
    success(reply).map(Some)
}

fn success(reply: web::Reply) -> Result<Value, String> {
    if reply.status == 429 {
        return Err("Your VirusTotal quota is used up for now. Free keys allow 4 requests a minute and 500 a day.".into());
    }
    let data = reply.success()?.json()?;
    if data["data"].is_object() { Ok(data["data"].clone()) } else { Err("VirusTotal sent an unexpected answer".into()) }
}

async fn check(key: &str, state: &mut Value) {
    if let Err(reason) = try_check(key, state).await {
        state["screen"] = json!("failed");
        state["reason"] = json!(reason);
    }
}

async fn try_check(key: &str, state: &mut Value) -> Result<(), String> {
    let value = ui::text(&state["target"], "value").to_owned();
    let (path, link) = match ui::text(&state["target"], "kind") {
        "file" => {
            let path = PathBuf::from(ui::text(&state["target"], "path"));
            let (hash, size) = hash_file(&path).await?;
            state["target"]["hash"] = json!(hash);
            state["target"]["size"] = json!(size);
            (format!("files/{hash}"), format!("{SITE}/file/{hash}"))
        }
        "hash" => (format!("files/{value}"), format!("{SITE}/file/{value}")),
        "ip" => (format!("ip_addresses/{value}"), format!("{SITE}/ip-address/{value}")),
        _ => {
            let id = URL_SAFE_NO_PAD.encode(&value);
            (format!("urls/{id}"), format!("{SITE}/url/{id}"))
        }
    };
    state["link"] = json!(link);
    let Some(data) = get(key, &path).await? else {
        state["screen"] = json!("unknown");
        return Ok(());
    };
    if state["target"]["kind"] == "url" {
        if let Some(id) = data["id"].as_str().filter(|id| id.bytes().all(|b| b.is_ascii_alphanumeric())) {
            state["link"] = json!(format!("{SITE}/url/{id}"));
        }
    }
    let about = &data["attributes"];
    state["report"] = report(&about["last_analysis_stats"], &about["last_analysis_results"], &about["last_analysis_date"]);
    state["screen"] = json!("report");
    Ok(())
}

/// The parts of a result that are shown.
fn report(stats: &Value, results: &Value, date: &Value) -> Value {
    let count = |name: &str| stats[name].as_u64().unwrap_or(0);
    let (malicious, suspicious) = (count("malicious"), count("suspicious"));
    let mut flags: Vec<Value> = results
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, r)| matches!(r["category"].as_str(), Some("malicious" | "suspicious")))
        .map(|(engine, r)| json!([engine, r["result"].as_str().unwrap_or("flagged")]))
        .collect();
    flags.truncate(40);
    json!({
        "malicious": malicious, "suspicious": suspicious,
        "clean": count("harmless") + count("undetected"), "flags": flags, "date": date,
    })
}

/// Sends the file or address after confirmation. Called once per press of the action.
async fn submit(ctx: &ExtensionContext, key: &str, state: &mut Value) -> CoreResult {
    if state["screen"] != "unknown" {
        return Ok(render(state));
    }
    let target = state["target"].clone();
    let name = ui::text(&target, "value");
    let file = target["kind"] == "file";
    let (title, note, button) = if file {
        (
            "Upload this file to VirusTotal?",
            format!(
                "\"{}\" becomes visible to others: security companies and VirusTotal customers can download the file \
                 and see its name. It cannot be taken back. Do not upload private documents.",
                ui::clean_line(name, 200)
            ),
            "Upload File",
        )
    } else {
        (
            "Submit this address to VirusTotal?",
            format!(
                "{}\n\nThe address becomes visible to others. Do not submit links that give access to private pages.",
                shared::brief(name)
            ),
            "Submit Address",
        )
    };
    if !shared::confirm(ctx, title, &note, button).await? {
        return Ok(sdk::unchanged());
    }
    let sent = if file { upload(key, &target).await } else { submit_url(key, name).await };
    match sent {
        Ok(id) => {
            state["analysis"] = json!(id);
            state["screen"] = json!("pending");
            state["reason"] = Value::Null;
            let background = ctx.clone();
            // Free keys allow four requests a minute.
            ctx.spawn(async move {
                for _ in 0..20 {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    if background.invalidate().is_err() {
                        return;
                    }
                }
            })?;
        }
        Err(reason) => {
            state["screen"] = json!("failed");
            state["reason"] = json!(reason);
        }
    }
    Ok(render(state))
}

fn analysis_id(data: &Value) -> Result<String, String> {
    data["id"].as_str().filter(|id| !id.is_empty()).map(str::to_owned).ok_or_else(|| "VirusTotal sent an unexpected answer".into())
}

async fn submit_url(key: &str, url: &str) -> Result<String, String> {
    let request = web::Request::new(reqwest::Method::POST, format!("{API}/urls"))
        .header("x-apikey", key)
        .timeout(30)
        .body(web::Body::Form(vec![("url".into(), url.into())]));
    analysis_id(&success(request.send().await?)?)
}

async fn upload(key: &str, target: &Value) -> Result<String, String> {
    let path = PathBuf::from(ui::text(target, "path"));
    let bytes = tokio::task::spawn_blocking(move || {
        let mut bytes = Vec::new();
        File::open(path)?.take(MAX_UPLOAD + 1).read_to_end(&mut bytes)?;
        Ok::<_, std::io::Error>(bytes)
    })
    .await
    .map_err(|_| "Reading the file failed")?
    .map_err(|_| "This file cannot be read")?;
    // What is sent must be what was looked up and confirmed.
    if hex(&Sha256::digest(&bytes)) != ui::text(target, "hash") {
        return Err("The file changed after it was checked, so it was not uploaded".into());
    }
    let part = reqwest::multipart::Part::bytes(bytes).file_name(ui::text(target, "value").to_owned());
    let request = web::Request::new(reqwest::Method::POST, format!("{API}/files"))
        .header("x-apikey", key)
        .timeout(280)
        .body(web::Body::Multipart(reqwest::multipart::Form::new().part("file", part)));
    analysis_id(&success(request.send().await?)?)
}

/// Asks for the result of a submission. A failed request leaves the waiting screen in place.
async fn poll(key: &str, state: &mut Value) {
    let id = sdk::encode_component(ui::text(state, "analysis"));
    match get(key, &format!("analyses/{id}")).await {
        Ok(Some(data)) => {
            let about = &data["attributes"];
            state["reason"] = Value::Null;
            if about["status"] == "completed" {
                state["report"] = report(&about["stats"], &about["results"], &about["date"]);
                state["screen"] = json!("report");
            }
        }
        Ok(None) => state["reason"] = json!("VirusTotal does not list the analysis yet"),
        Err(reason) => state["reason"] = json!(reason),
    }
}

// --- Drawing --------------------------------------------------------------------------------

fn size_text(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} bytes"),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

fn verdict(report: &Value) -> (String, &'static str) {
    let count = |name: &str| report[name].as_u64().unwrap_or(0);
    let flagged = count("malicious") + count("suspicious");
    let total = flagged + count("clean");
    if total == 0 {
        return ("No results yet".into(), "No security engine has finished checking this.");
    }
    if flagged == 0 {
        return (format!("Not flagged by any of {total} engines"), "This is a good sign, but not a guarantee.");
    }
    let share = flagged as f64 * 100.0 / total as f64;
    (format!("Flagged by {flagged} of {total} engines ({share:.1}%)"), "Do not open it unless you know why it was flagged.")
}

fn render(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let target = &state["target"];
    let name = ui::text(target, "value");
    let file = target["kind"] == "file";
    let too_large = file && target["size"].as_u64().unwrap_or(0) > MAX_UPLOAD;
    let link = ui::text(state, "link");
    let mut ids = vec![];
    let mut labels = vec![];
    let mut label = |title: &str, text: String| {
        labels.push(ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]));
    };
    let mut text = format!("# {}\n\n", ui::escape_markdown(&shared::brief(name)));
    match state["screen"].as_str() {
        Some("report") => {
            let report = &state["report"];
            let (title, note) = verdict(report);
            text.push_str(&format!("## {title}\n\n{note}\n"));
            for flag in list(&report["flags"]) {
                let part = |i: usize| ui::escape_markdown(&ui::clean_line(flag[i].as_str().unwrap_or_default(), 200));
                text.push_str(&format!("\n- **{}** {}", part(0), part(1)));
            }
            ids.push(view.action("View Report", "open", link));
            for (title, key) in [("Malicious", "malicious"), ("Suspicious", "suspicious"), ("Not flagged", "clean")] {
                label(title, report[key].as_u64().unwrap_or(0).to_string());
            }
            if let Some(date) = report["date"].as_i64().and_then(|t| DateTime::from_timestamp(t, 0)) {
                label("Last checked", date.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string());
            }
        }
        Some("pending") => {
            text.push_str("## VirusTotal is checking\n\nThis screen updates by itself for a few minutes. Refresh asks again now.");
            if let Some(reason) = state["reason"].as_str() {
                text.push_str(&format!("\n\n{}", ui::escape_markdown(reason)));
            }
            ids.push(view.action("Refresh", "refresh", Value::Null));
            ids.push(view.action("View Online", "open", link));
        }
        Some("unknown") => {
            text.push_str("## VirusTotal has no report\n\n");
            match target["kind"].as_str() {
                Some("file") if too_large => {
                    text.push_str("The file is larger than 32 MB, so it can only be uploaded on the website.");
                    ids.push(view.action("Open VirusTotal", "open", format!("{SITE}/home/upload")));
                }
                Some("file") => {
                    text.push_str("Only the hash was sent. You can upload the file itself; others will then be able to see it.");
                    ids.push(view.action("Upload File for Analysis", "submit", Value::Null));
                }
                Some("url") => {
                    text.push_str("You can submit the address for a check; others will then be able to see it.");
                    ids.push(view.action("Submit Address for Analysis", "submit", Value::Null));
                }
                Some("hash") => text.push_str("Select the file itself and run this command again to upload it."),
                _ => text.push_str("Nothing is known about this address."),
            }
            ids.push(view.action("Refresh", "refresh", Value::Null));
        }
        _ => {
            text.push_str(&format!("## Could not check this\n\n{}", ui::escape_markdown(ui::text(state, "reason"))));
            ids.push(view.action("Refresh", "refresh", Value::Null));
            ids.push(view.action("Open Settings", "settings", Value::Null));
        }
    }
    if let Some(hash) = target["hash"].as_str() {
        label("SHA-256", hash.to_owned());
        label("Size", size_text(target["size"].as_u64().unwrap_or(0)));
        ids.push(view.action("Copy SHA-256", "copy", hash));
    }
    if state["screen"] == "report" {
        ids.push(view.action("Copy Report Link", "copy", link));
        ids.push(view.action("Refresh", "refresh", Value::Null));
    }
    let mut root = ui::node("Detail", json!({"markdown": text, "actionIds": ids}), vec![]);
    if !labels.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), labels);
    }
    shared::finish(view, state, TITLE, root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_recognised() {
        let kind = |text: &str| classify(text).map(|t| ui::text(&t, "kind").to_owned());
        assert_eq!(kind(&"aB".repeat(16)).unwrap(), "hash");
        assert_eq!(kind(&"0".repeat(40)).unwrap(), "hash");
        assert_eq!(kind("8.8.8.8").unwrap(), "ip");
        assert_eq!(kind("2001:4860:4860::8888").unwrap(), "ip");
        assert_eq!(kind("google.com").unwrap(), "url");
        for bad in ["", "hello", "привет 😀", &"0".repeat(41), "../files"] {
            assert!(kind(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_verdict_never_calls_missing_results_clean() {
        let of = |stats: Value| verdict(&report(&stats, &Value::Null, &Value::Null)).0;
        assert_eq!(of(json!({})), "No results yet");
        assert_eq!(of(json!({"harmless": 60, "undetected": 10})), "Not flagged by any of 70 engines");
        assert_eq!(of(json!({"malicious": 1, "suspicious": 1, "undetected": 6})), "Flagged by 2 of 8 engines (25.0%)");
    }

    #[tokio::test]
    async fn files_are_hashed_in_pieces() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("большой 😀.bin");
        std::fs::write(&path, vec![b'a'; 3 * 1024 * 1024 + 7]).unwrap();
        let whole = hex(&Sha256::digest(vec![b'a'; 3 * 1024 * 1024 + 7]));
        assert_eq!(hash_file(&path).await.unwrap(), (whole, 3 * 1024 * 1024 + 7));
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            hash_file(&path).await.unwrap().0,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(hash_file(folder.path()).await.unwrap_err().contains("folders"));
        assert!(hash_file(&folder.path().join("missing")).await.is_err());
    }
}
