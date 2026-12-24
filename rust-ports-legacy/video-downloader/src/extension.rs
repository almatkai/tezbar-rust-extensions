use crate::output::checked_file;
use crate::paths::{check_missing_executable, get_ffmpeg_path, get_ytdl_path};
use crate::process::{
    execute_install, execute_upgrade, fetch_video_info, get_outdated, get_versions, run_download,
    DownloadExecutionResult, ProgressUpdate,
};
use crate::types::{DownloadOptions, Preferences, Video};
use crate::utils::{
    describe_ytdlp_error, get_audio_languages, get_format_value, get_formats, has_playlist,
    is_live_stream, is_valid_url, redact_logs,
};
use crate::views::{render_form, render_installer, render_progress, render_result, render_updater};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tezbar_extension_sdk::{unchanged, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub const ID: &str = "com.tezbar.native.video-downloader";
const COMMANDS: &[&str] = &["index"];

fn is_mac(platform: &str) -> bool {
    platform.contains("darwin")
        || platform.contains("apple")
        || platform == "darwin"
        || (!platform.contains("windows") && cfg!(target_os = "macos"))
}

pub struct VideoDownloaderExtension {
    revision: AtomicU64,
    downloads: Mutex<HashMap<String, DownloadTask>>,
}

struct DownloadTask {
    cancel: watch::Sender<bool>,
    progress: watch::Receiver<ProgressUpdate>,
    result: watch::Receiver<Option<DownloadExecutionResult>>,
    worker: JoinHandle<()>,
}

impl DownloadTask {
    async fn stop(self) {
        self.cancel.send_replace(true);
        let _ = self.worker.await;
    }
}

impl Default for VideoDownloaderExtension {
    fn default() -> Self {
        Self {
            revision: AtomicU64::new(1),
            downloads: Mutex::new(HashMap::new()),
        }
    }
}

impl Extension for VideoDownloaderExtension {
    fn id(&self) -> &'static str {
        ID
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn initialize<'a>(&'a self, _ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { Ok(json!({"ready": true})) })
    }

    fn shutdown<'a>(&'a self, _ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let downloads = std::mem::take(&mut *self.downloads.lock().unwrap());
            for task in downloads.values() {
                task.cancel.send_replace(true);
            }
            for task in downloads.into_values() {
                let _ = task.worker.await;
            }
            Ok(unchanged())
        })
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
            if !COMMANDS.contains(&command) {
                return Err(format!("Unknown command: {command}"));
            }

            let mac = is_mac(&ctx.platform);
            let session_key = payload["sessionId"].as_str().ok_or("Missing session ID")?;

            if operation == "extension:dispose-session" {
                let task = self.downloads.lock().unwrap().remove(session_key);
                if let Some(task) = task {
                    task.stop().await;
                }
                *state = json!({});
                return Ok(unchanged());
            }

            let rev = self.revision.fetch_add(1, Ordering::Relaxed);

            if operation == "extension:refresh-session" {
                if state["view"] != "downloading" {
                    return Ok(unchanged());
                }
                let downloads = self.downloads.lock().unwrap();
                let task = downloads.get(session_key).ok_or("Missing download task")?;
                let result = task.result.borrow().clone();
                if let Some(result) = result {
                    set_result(state, result);
                } else if task.worker.is_finished() {
                    set_result(
                        state,
                        DownloadExecutionResult {
                            last_error_line: "Download task stopped unexpectedly".into(),
                            ..Default::default()
                        },
                    );
                } else {
                    let progress = json!(&*task.progress.borrow());
                    if progress["title"] == "" || state["progress"] == progress {
                        return Ok(unchanged());
                    }
                    state["progress"] = progress;
                }
                return Ok(render_current_state(state, rev, mac));
            }

            if operation == "extension:run-command" {
                let prefs = Preferences::from_value(&payload["preferences"]);
                let prefs_val = serde_json::to_value(&prefs).unwrap_or(json!({}));

                if let Some(missing) = check_missing_executable(&prefs) {
                    *state = json!({
                        "view": "installer",
                        "missingExecutable": missing,
                        "preferences": prefs_val,
                        "revision": rev,
                    });
                    return Ok(render_current_state(state, rev, mac));
                }

                let mut initial_url = String::new();

                if prefs.auto_load_url_from_clipboard {
                    if let Ok(clip_val) = ctx.host("host.clipboard.read", json!({})).await {
                        if let Some(text) = clip_val.as_str().or_else(|| clip_val["text"].as_str())
                        {
                            let trimmed = text.trim();
                            if is_valid_url(trimmed) {
                                initial_url = trimmed.to_string();
                            }
                        }
                    }
                }

                if initial_url.is_empty() && prefs.auto_load_url_from_selected_text {
                    if let Ok(sel_val) = ctx.host("host.selection.read", json!({})).await {
                        if let Some(text) = sel_val.as_str().or_else(|| sel_val["text"].as_str()) {
                            let trimmed = text.trim();
                            if is_valid_url(trimmed) {
                                initial_url = trimmed.to_string();
                            }
                        }
                    }
                }

                if initial_url.is_empty() && prefs.enable_browser_extension_support {
                    // Browser tab query is a known API gap on the host. Gracefully no-op.
                }

                *state = json!({
                    "view": "form",
                    "url": initial_url,
                    "video": null,
                    "loading": false,
                    "warning": "",
                    "friendlyError": null,
                    "selectedFormat": "",
                    "selectedAudioLang": null,
                    "downloadPlaylist": false,
                    "preferences": prefs_val,
                    "revision": rev,
                    "result": null,
                    "checked": false,
                    "checkError": "",
                    "upgradingMessage": "",
                    "versions": {},
                    "outdated": {}
                });

                if !initial_url.is_empty() {
                    state["loading"] = json!(true);
                    let ytdl = get_ytdl_path(&prefs);
                    match fetch_video_info(&ytdl, &initial_url, &prefs).await {
                        Ok(video) => {
                            let (video_formats, audio_formats) = get_formats(Some(&video));
                            let default_format = video_formats
                                .first()
                                .map(get_format_value)
                                .or_else(|| audio_formats.first().map(get_format_value))
                                .unwrap_or_default();

                            let original_lang = get_audio_languages(&video).map(|a| a.original);

                            state["video"] = serde_json::to_value(&video).unwrap();
                            state["selectedFormat"] = json!(default_format);
                            state["selectedAudioLang"] = json!(original_lang);
                            state["loading"] = json!(false);
                        }
                        Err(err) => {
                            let friendly = describe_ytdlp_error(&err);
                            state["friendlyError"] = serde_json::to_value(&friendly).unwrap();
                            state["loading"] = json!(false);
                        }
                    }
                }

                return Ok(render_current_state(state, rev, mac));
            }

            if operation == "extension:invoke-action" {
                let action_id = payload["actionId"].as_str().ok_or("Missing actionId")?;
                let prefs = Preferences::from_value(&state["preferences"]);

                if state["cancelAction"].as_str() == Some(action_id) {
                    if state["view"] == "downloading" && state["cancelRequested"] != true {
                        if let Some(task) = self.downloads.lock().unwrap().get(session_key) {
                            if !task.worker.is_finished() {
                                task.cancel.send_replace(true);
                                state["cancelRequested"] = json!(true);
                                return Ok(render_current_state(state, rev, mac));
                            }
                        }
                    }
                    return Ok(unchanged());
                }
                if !state["issuedActions"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == action_id))
                {
                    return Err("Action is no longer available in this view".into());
                }
                let verb = action_id
                    .splitn(3, ':')
                    .nth(2)
                    .ok_or("Malformed action ID")?;
                let current_view = state["view"].as_str().unwrap_or("form");

                if verb.starts_with("change:") {
                    let field = &verb["change:".len()..];
                    let val = payload
                        .get("formValues")
                        .and_then(|f| f.get("value"))
                        .or_else(|| payload.get("value"))
                        .unwrap_or(&Value::Null);

                    handle_field_change(field, val, state, &prefs, rev).await;
                    return Ok(render_current_state(state, rev, mac));
                }

                if verb == "submit" {
                    let form_values = &payload["formValues"];
                    let url = form_values["url"]
                        .as_str()
                        .or_else(|| state["url"].as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();

                    let format = form_values["format"]
                        .as_str()
                        .or_else(|| state["selectedFormat"].as_str())
                        .unwrap_or("")
                        .to_string();

                    let audio_lang = form_values["audioLanguage"]
                        .as_str()
                        .or_else(|| state["selectedAudioLang"].as_str())
                        .map(str::to_string);

                    let download_playlist = form_values["downloadPlaylist"]
                        .as_bool()
                        .or_else(|| state["downloadPlaylist"].as_bool())
                        .unwrap_or(false);

                    if url.is_empty() {
                        return Err("URL is required".into());
                    }
                    if !is_valid_url(&url) {
                        return Err("Invalid URL".into());
                    }
                    if state["loading"].as_bool().unwrap_or(false) {
                        return Err("Formats for this URL are still loading".into());
                    }

                    let video: Video =
                        serde_json::from_value(state["video"].clone()).map_err(|_| {
                            "Video metadata not loaded. Please wait or click Try Again."
                        })?;

                    if video.source_url.as_deref() != Some(&url) {
                        return Err("Formats for this URL are still loading".into());
                    }

                    if is_live_stream(&video) {
                        return Err("Live streams cannot be downloaded".into());
                    }

                    let (video_formats, audio_formats) = get_formats(Some(&video));
                    if !video_formats
                        .iter()
                        .chain(&audio_formats)
                        .any(|item| get_format_value(item) == format)
                    {
                        return Err("Choose a supported format for this video".into());
                    }
                    if download_playlist && !has_playlist(&url) {
                        return Err("This URL does not offer playlist downloads".into());
                    }
                    let audio_lang = audio_lang.filter(|lang| {
                        get_audio_languages(&video).is_some_and(|languages| {
                            languages.options.iter().any(|option| &option.code == lang)
                        })
                    });
                    let mut downloads = self.downloads.lock().unwrap();
                    if downloads
                        .get(session_key)
                        .is_some_and(|task| !task.worker.is_finished())
                    {
                        return Err("A download is already running in this session".into());
                    }

                    let ytdl_path = get_ytdl_path(&prefs);
                    let ffmpeg_path = get_ffmpeg_path(&prefs);
                    let options = DownloadOptions {
                        url,
                        format,
                        download_playlist,
                        ..Default::default()
                    };
                    let (cancel, canceled) = watch::channel(false);
                    let (progress_tx, progress) = watch::channel(ProgressUpdate::default());
                    let (result_tx, result) = watch::channel(None);
                    let ctx = ctx.clone();
                    let task_cancel = cancel.clone();
                    state["view"] = json!("downloading");
                    state["title"] = json!(video.title);
                    state["progress"] = json!({});
                    state["cancelAction"] = json!(format!("download:{rev}:cancel"));
                    state["cancelRequested"] = json!(false);
                    state["result"] = Value::Null;

                    let worker = tokio::spawn(async move {
                        let work = run_download(
                            &ytdl_path,
                            &ffmpeg_path,
                            &options,
                            &video,
                            audio_lang.as_deref(),
                            &prefs,
                            canceled,
                            progress_tx,
                        );
                        tokio::pin!(work);
                        let outcome = tokio::select! {
                            biased;
                            _ = ctx.cancelled() => {
                                task_cancel.send_replace(true);
                                work.await
                            }
                            result = &mut work => result,
                        };
                        result_tx.send_replace(Some(outcome));
                    });
                    downloads.insert(
                        session_key.into(),
                        DownloadTask {
                            cancel,
                            progress,
                            result,
                            worker,
                        },
                    );

                    return Ok(render_current_state(state, rev, mac));
                }

                if matches!(verb, "reveal" | "copy-path" | "copy-file") {
                    let root = state["result"]["outputRoot"]
                        .as_str()
                        .ok_or("Missing download folder")?;
                    let file = state["result"]["filePath"]
                        .as_str()
                        .ok_or("Missing download file")?;
                    let file = checked_file(Path::new(root), Path::new(file))
                        .map_err(|_| "The downloaded file is no longer in the download folder")?;
                    let (method, args) = match verb {
                        "reveal" => ("host.shell.reveal", json!({"path": file})),
                        "copy-file" => ("host.clipboard.writeFiles", json!({"paths": [file]})),
                        _ => ("host.clipboard.write", json!({"text": file})),
                    };
                    ctx.host(method, args).await?;
                    return Ok(unchanged());
                }

                if verb == "copy-logs" {
                    let logs = state["result"]["logs"].as_str().unwrap_or("");
                    if !logs.is_empty() {
                        ctx.host("host.clipboard.write", json!({ "text": logs }))
                            .await?;
                    }
                    return Ok(unchanged());
                }

                if verb == "reset" {
                    state["view"] = json!("form");
                    state["result"] = json!(null);
                    return Ok(render_current_state(state, rev, mac));
                }

                if verb == "try-again" {
                    if current_view == "result" {
                        state["view"] = json!("form");
                        return Ok(render_current_state(state, rev, mac));
                    }
                    let url = state["url"].as_str().unwrap_or("").trim().to_string();
                    if !url.is_empty() && is_valid_url(&url) {
                        state["loading"] = json!(true);
                        let ytdl = get_ytdl_path(&prefs);
                        match fetch_video_info(&ytdl, &url, &prefs).await {
                            Ok(video) => {
                                let (video_formats, audio_formats) = get_formats(Some(&video));
                                let default_format = video_formats
                                    .first()
                                    .map(get_format_value)
                                    .or_else(|| audio_formats.first().map(get_format_value))
                                    .unwrap_or_default();
                                let original_lang = get_audio_languages(&video).map(|a| a.original);

                                state["video"] = serde_json::to_value(&video).unwrap();
                                state["selectedFormat"] = json!(default_format);
                                state["selectedAudioLang"] = json!(original_lang);
                                state["friendlyError"] = json!(null);
                                state["loading"] = json!(false);
                            }
                            Err(err) => {
                                let friendly = describe_ytdlp_error(&err);
                                state["friendlyError"] = serde_json::to_value(&friendly).unwrap();
                                state["video"] = json!(null);
                                state["loading"] = json!(false);
                            }
                        }
                    }
                    return Ok(render_current_state(state, rev, mac));
                }

                if verb == "open-updater" {
                    state["view"] = json!("updater");
                    let (versions, outdated, check_err) =
                        match (get_versions(&prefs).await, get_outdated(&prefs).await) {
                            (Ok(v), Ok(o)) => (v, o, String::new()),
                            (Err(e), _) => (HashMap::new(), HashMap::new(), e),
                            (_, Err(e)) => (HashMap::new(), HashMap::new(), e),
                        };
                    state["versions"] = serde_json::to_value(&versions).unwrap();
                    state["outdated"] = serde_json::to_value(&outdated).unwrap();
                    state["checked"] = json!(true);
                    state["checkError"] = json!(check_err);
                    state["upgradingMessage"] = json!("");
                    return Ok(render_current_state(state, rev, mac));
                }

                if verb == "back" {
                    state["view"] = json!("form");
                    return Ok(render_current_state(state, rev, mac));
                }

                if verb == "refresh" {
                    if current_view == "updater" {
                        let (versions, outdated, check_err) =
                            match (get_versions(&prefs).await, get_outdated(&prefs).await) {
                                (Ok(v), Ok(o)) => (v, o, String::new()),
                                (Err(e), _) => (HashMap::new(), HashMap::new(), e),
                                (_, Err(e)) => (HashMap::new(), HashMap::new(), e),
                            };
                        state["versions"] = serde_json::to_value(&versions).unwrap();
                        state["outdated"] = serde_json::to_value(&outdated).unwrap();
                        state["checked"] = json!(true);
                        state["checkError"] = json!(check_err);
                        state["upgradingMessage"] = json!("");
                        return Ok(render_current_state(state, rev, mac));
                    } else if current_view == "installer" {
                        if check_missing_executable(&prefs).is_none() {
                            state["view"] = json!("form");
                        }
                        return Ok(render_current_state(state, rev, mac));
                    }
                }

                if verb == "upgrade" {
                    state["upgradingMessage"] = json!(
                        "Upgrading... Please do not close Tezbar while the upgrade is in progress."
                    );
                    let upgrade_res = execute_upgrade(&prefs).await;
                    let (versions, outdated, mut check_err) =
                        match (get_versions(&prefs).await, get_outdated(&prefs).await) {
                            (Ok(v), Ok(o)) => (v, o, String::new()),
                            (Err(e), _) => (HashMap::new(), HashMap::new(), e),
                            (_, Err(e)) => (HashMap::new(), HashMap::new(), e),
                        };
                    if let Err(e) = upgrade_res {
                        check_err = e;
                    }
                    state["versions"] = serde_json::to_value(&versions).unwrap();
                    state["outdated"] = serde_json::to_value(&outdated).unwrap();
                    state["upgradingMessage"] = json!("");
                    state["checkError"] = json!(check_err);
                    return Ok(render_current_state(state, rev, mac));
                }

                if verb == "install" {
                    if let Err(error) = execute_install(&prefs).await {
                        return Err(redact_logs(&error, prefs.strict_redaction)
                            .trim_end()
                            .into());
                    }
                    if check_missing_executable(&prefs).is_none() {
                        state["view"] = json!("form");
                    }
                    return Ok(render_current_state(state, rev, mac));
                }

                if verb == "open-preferences" {
                    ctx.host("host.settings.open", json!({"section": "extensions"}))
                        .await?;
                    return Ok(unchanged());
                }

                if verb == "open-guide" {
                    let url = if mac {
                        "https://brew.sh"
                    } else {
                        "https://winget.run"
                    };
                    let _ = ctx.host("host.shell.open", json!({"target": url})).await;
                    return Ok(unchanged());
                }
            }

            Ok(unchanged())
        })
    }
}

async fn handle_field_change(
    field: &str,
    value: &Value,
    state: &mut Value,
    prefs: &Preferences,
    _rev: u64,
) {
    if field == "url" {
        let new_url = value.as_str().unwrap_or("").trim().to_string();
        let old_url = state["url"].as_str().unwrap_or("").to_string();

        state["url"] = json!(new_url);
        state["friendlyError"] = json!(null);
        state["warning"] = json!("");

        if new_url != old_url && is_valid_url(&new_url) {
            state["loading"] = json!(true);
            let ytdl = get_ytdl_path(prefs);
            match fetch_video_info(&ytdl, &new_url, prefs).await {
                Ok(video) => {
                    // Only apply if the URL hasn't changed while loading
                    if state["url"].as_str().unwrap_or("") == new_url {
                        let (video_formats, audio_formats) = get_formats(Some(&video));
                        let default_format = video_formats
                            .first()
                            .map(get_format_value)
                            .or_else(|| audio_formats.first().map(get_format_value))
                            .unwrap_or_default();
                        let original_lang = get_audio_languages(&video).map(|a| a.original);

                        state["video"] = serde_json::to_value(&video).unwrap();
                        state["selectedFormat"] = json!(default_format);
                        state["selectedAudioLang"] = json!(original_lang);
                        state["loading"] = json!(false);
                    }
                }
                Err(err) => {
                    if state["url"].as_str().unwrap_or("") == new_url {
                        let friendly = describe_ytdlp_error(&err);
                        state["friendlyError"] = serde_json::to_value(&friendly).unwrap();
                        state["video"] = json!(null);
                        state["loading"] = json!(false);
                    }
                }
            }
        } else if new_url.is_empty() {
            state["video"] = json!(null);
            state["selectedFormat"] = json!("");
            state["selectedAudioLang"] = json!(null);
            state["loading"] = json!(false);
        } else {
            state["video"] = json!(null);
            state["loading"] = json!(false);
        }
    } else if field == "format" {
        state["selectedFormat"] = json!(value.as_str().unwrap_or(""));
    } else if field == "audioLanguage" {
        state["selectedAudioLang"] = json!(value.as_str().unwrap_or(""));
    } else if field == "downloadPlaylist" || field == "playlist" {
        state["downloadPlaylist"] = json!(value.as_bool().unwrap_or(false));
    }
}

fn set_result(state: &mut Value, result: DownloadExecutionResult) {
    let prefs = Preferences::from_value(&state["preferences"]);
    let outcome = if result.canceled {
        "canceled"
    } else if result.exit_code != Some(0) {
        "failed"
    } else if result.skipped_downloads == 0 {
        "success"
    } else if result.real_downloads == 0 {
        "skipped"
    } else {
        "mixed"
    };
    let error = if result.last_error_line.is_empty() {
        "Download failed"
    } else {
        &result.last_error_line
    };
    let error = redact_logs(error, prefs.strict_redaction)
        .trim_end()
        .to_owned();
    let logs = if result.log_lines.is_empty() {
        error.clone()
    } else {
        redact_logs(&result.log_lines.join("\n"), prefs.strict_redaction)
    };
    state["view"] = json!("result");
    state["result"] = json!({
        "outcome": outcome,
        "title": state["title"],
        "filePath": result.file_path,
        "outputRoot": result.output_root,
        "realDownloads": result.real_downloads,
        "skippedDownloads": result.skipped_downloads,
        "lastError": error,
        "logs": logs
    });
}

fn render_current_state(state: &mut Value, rev: u64, mac: bool) -> Value {
    let reply = render_view(state, rev, mac);
    let mut issued = Vec::new();
    if let Some(actions) = reply["actions"].as_array() {
        issued.extend(actions.iter().filter_map(|action| action["id"].as_str()));
    }
    if let Some(fields) = reply["root"]["children"].as_array() {
        issued.extend(
            fields
                .iter()
                .filter_map(|field| field["props"]["actionId"].as_str()),
        );
    }
    state["issuedActions"] = json!(issued);
    reply
}

fn render_view(state: &Value, rev: u64, mac: bool) -> Value {
    let view_type = state["view"].as_str().unwrap_or("form");

    if view_type == "installer" {
        let missing = state["missingExecutable"].as_str().unwrap_or("yt-dlp");
        return render_installer(missing, mac, rev);
    }

    if view_type == "updater" {
        let versions: HashMap<String, String> =
            serde_json::from_value(state["versions"].clone()).unwrap_or_default();
        let outdated: HashMap<String, String> =
            serde_json::from_value(state["outdated"].clone()).unwrap_or_default();
        let checked = state["checked"].as_bool().unwrap_or(false);
        let check_error = state["checkError"].as_str().unwrap_or("");
        let upgrading_msg = state["upgradingMessage"].as_str().unwrap_or("");
        return render_updater(
            &versions,
            &outdated,
            checked,
            check_error,
            upgrading_msg,
            rev,
        );
    }

    if view_type == "downloading" {
        return render_progress(
            state["title"].as_str().unwrap_or(""),
            &state["progress"],
            state["cancelRequested"] == true,
            state["cancelAction"].as_str().unwrap_or(""),
        );
    }

    if view_type == "result" {
        let result_val = &state["result"];
        return render_result(result_val, mac, rev);
    }

    let url = state["url"].as_str().unwrap_or("");
    let video: Option<Video> = serde_json::from_value(state["video"].clone()).ok();
    let loading = state["loading"].as_bool().unwrap_or(false);
    let warning = state["warning"].as_str().unwrap_or("");
    let friendly: Option<crate::types::FriendlyError> =
        serde_json::from_value(state["friendlyError"].clone()).ok();
    let selected_format = state["selectedFormat"].as_str().unwrap_or("");
    let selected_audio_lang = state["selectedAudioLang"].as_str();
    let download_playlist = state["downloadPlaylist"].as_bool().unwrap_or(false);

    render_form(
        url,
        video.as_ref(),
        loading,
        warning,
        friendly.as_ref(),
        selected_format,
        selected_audio_lang,
        download_playlist,
        rev,
    )
}
