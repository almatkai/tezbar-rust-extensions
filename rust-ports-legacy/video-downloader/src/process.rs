use crate::output::{Output, PATH_MARKER, TEMPLATE};
use crate::process_tree::ProcessTree;
use crate::types::{DownloadOptions, Preferences, Video};
use crate::utils::{
    format_language, get_audio_languages, get_format_value, get_language_format_selector,
    mp3_format, normalize_video_url, redact_logs, MP3_FORMAT_ID,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProgressUpdate {
    pub percentage: Option<u32>,
    pub packaging: bool,
    pub title: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DownloadExecutionResult {
    pub exit_code: Option<i32>,
    pub file_path: Option<String>,
    pub output_root: Option<PathBuf>,
    pub real_downloads: u64,
    pub skipped_downloads: u64,
    pub last_error_line: String,
    pub log_lines: Vec<String>,
    pub canceled: bool,
}

pub fn get_common_args(prefs: &Preferences, throttle: bool) -> Vec<String> {
    let mut args = vec!["--ignore-config".into(), "--no-plugin-dirs".into()];
    if throttle {
        args.push("--extractor-retries".into());
        args.push("3".into());
        args.push("--sleep-requests".into());
        args.push("1".into());
    }
    if prefs.force_ipv4 {
        args.push("--force-ipv4".into());
    }
    if !prefs.cookies_from_browser.is_empty() && prefs.cookies_from_browser != "none" {
        args.push("--cookies-from-browser".into());
        args.push(prefs.cookies_from_browser.clone());
    }
    args
}

pub fn get_ytdlp_env(ytdl_path: &str) -> HashMap<String, String> {
    let mut envs = HashMap::from([("PYTHONUNBUFFERED".into(), "1".into())]);
    if let Ok(path_var) = std::env::var("PATH") {
        if let Some(parent) = Path::new(ytdl_path).parent() {
            let delimiter = if cfg!(windows) { ";" } else { ":" };
            let new_path = format!("{}{delimiter}{path_var}", parent.display());
            envs.insert("PATH".into(), new_path);
        }
    }
    envs
}

pub async fn fetch_video_info(
    ytdl_path: &str,
    url: &str,
    prefs: &Preferences,
) -> Result<Video, String> {
    let mut cmd = Command::new(ytdl_path);
    cmd.envs(get_ytdlp_env(ytdl_path));
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.kill_on_drop(true);

    for arg in get_common_args(prefs, true) {
        cmd.arg(arg);
    }
    cmd.arg("--no-playlist");
    cmd.arg("--dump-json");
    cmd.arg("--format-sort=res,ext,tbr");
    cmd.arg("--");
    cmd.arg(normalize_video_url(url));

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to spawn yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(redact_logs(stderr.trim(), prefs.strict_redaction)
            .trim_end()
            .into());
    }

    let stdout_str = String::from_utf8_lossy(&output.stdout);
    let mut video: Video = serde_json::from_str(&stdout_str)
        .map_err(|e| format!("Failed to parse video info JSON: {e}"))?;
    video.source_url = Some(url.to_string());
    Ok(video)
}

struct LineBuffer {
    buf: Vec<u8>,
}

impl LineBuffer {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut lines = Vec::new();
        let mut start = 0;
        let len = self.buf.len();

        let mut i = 0;
        while i < len {
            if self.buf[i] == b'\n' || self.buf[i] == b'\r' {
                let line_bytes = &self.buf[start..i];
                let line = String::from_utf8_lossy(line_bytes).to_string();
                lines.push(line);
                if self.buf[i] == b'\r' && i + 1 < len && self.buf[i + 1] == b'\n' {
                    i += 1;
                }
                start = i + 1;
            }
            i += 1;
        }

        if start > 0 {
            self.buf.drain(..start);
        }

        if self.buf.len() > 65536 {
            let line = String::from_utf8_lossy(&self.buf).to_string();
            lines.push(line);
            self.buf.clear();
        }

        lines
    }

    fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            None
        } else {
            let line = String::from_utf8_lossy(&self.buf).to_string();
            self.buf.clear();
            Some(line)
        }
    }
}

pub async fn run_download(
    ytdl_path: &str,
    ffmpeg_path: &str,
    options: &DownloadOptions,
    video: &Video,
    audio_language: Option<&str>,
    prefs: &Preferences,
    mut canceled: watch::Receiver<bool>,
    progress: watch::Sender<ProgressUpdate>,
) -> DownloadExecutionResult {
    let output = match Output::new(Path::new(&prefs.resolved_download_path())) {
        Ok(output) => output,
        Err(error) => return download_error(format!("Cannot open download folder: {error}")),
    };

    let format_val = &options.format;
    let parts: Vec<&str> = format_val.split('#').collect();
    let download_format = parts[0];
    let recode_format = parts.get(1).copied().unwrap_or("mp4");

    let is_mp3 = format_val == MP3_FORMAT_ID;
    let synthetic_mp3 = mp3_format();
    let selected_format = if is_mp3 {
        Some(&synthetic_mp3)
    } else {
        video
            .formats
            .iter()
            .find(|f| get_format_value(f) == *format_val)
    };

    let audio_languages = get_audio_languages(video);
    let original_lang = audio_languages.as_ref().map(|a| a.original.as_str());

    let language_selector = if let (Some(lang), Some(f)) = (audio_language, selected_format) {
        if !options.download_playlist {
            get_language_format_selector(f, video, lang)
        } else {
            None
        }
    } else {
        None
    };

    let dub_suffix = if let (Some(ref _sel), Some(lang), Some(orig)) =
        (&language_selector, audio_language, original_lang)
    {
        if lang != orig && !options.download_playlist {
            let formatted = format_language(Some(lang), false);
            format!(" [{formatted}]")
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let ytdl = Path::new(ytdl_path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(ytdl_path));
    let ffmpeg = Path::new(ffmpeg_path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(ffmpeg_path));
    let mut cmd = Command::new(ytdl);
    cmd.envs(get_ytdlp_env(ytdl_path));
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.current_dir(output.stage.path());
    cmd.args(["--no-overwrites", "--no-simulate", "-o", TEMPLATE]);

    if options.download_playlist {
        cmd.arg("--yes-playlist");
    } else {
        cmd.arg("--no-playlist");
    }

    cmd.arg("--ffmpeg-location");
    cmd.arg(ffmpeg);

    if is_mp3 {
        if let Some(ref sel) = language_selector {
            cmd.arg("--format");
            cmd.arg(sel);
        }
        cmd.arg("--extract-audio");
        cmd.arg("--audio-format");
        cmd.arg("mp3");
        cmd.arg("--audio-quality");
        cmd.arg("0");
    } else {
        let fmt = language_selector.unwrap_or_else(|| download_format.to_string());
        cmd.arg("--format");
        cmd.arg(&fmt);

        let has_webm_audio = video
            .formats
            .iter()
            .any(|f| f.acodec.contains("opus") || f.acodec.contains("vorbis"));
        let can_remux = prefs.fast_remux && (recode_format != "webm" || has_webm_audio);
        if can_remux {
            cmd.arg("--remux-video");
        } else {
            cmd.arg("--recode-video");
        }
        cmd.arg(recode_format);
    }

    cmd.args(["--progress", "--newline", "--color", "never", "--print"]);
    cmd.arg(format!("after_move:{PATH_MARKER}%(filepath)j"));
    cmd.args(get_common_args(prefs, false));
    cmd.arg("--");
    cmd.arg(normalize_video_url(&options.url));

    if *canceled.borrow() {
        return DownloadExecutionResult {
            canceled: true,
            ..Default::default()
        };
    }

    let (mut tree, mut child) = match ProcessTree::spawn(&mut cmd) {
        Ok(child) => child,
        Err(error) => return download_error(format!("Failed to spawn yt-dlp: {error}")),
    };
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut reported = Vec::new();
    let mut result = DownloadExecutionResult {
        output_root: Some(output.root.clone()),
        ..Default::default()
    };

    let medium = if is_mp3 || selected_format.map(|f| f.vcodec == "none").unwrap_or(false) {
        "Audio"
    } else {
        "Video"
    };

    let mut stdout_buf = [0u8; 4096];
    let mut stderr_buf = [0u8; 4096];
    let mut stdout_lines = LineBuffer::new();
    let mut stderr_lines = LineBuffer::new();
    let mut stdout_done = false;
    let mut stderr_done = false;

    let status = loop {
        tokio::select! {
            biased;
            _ = async { let _ = canceled.wait_for(|flag| *flag).await; } => {
                tree.stop();
                let _ = child.kill().await;
                result.canceled = true;
                return result;
            }
            res = stdout.read(&mut stdout_buf), if !stdout_done => {
                for line in read_lines(res, &stdout_buf, &mut stdout_lines, &mut stdout_done) {
                    if let Some(value) = line.strip_prefix(PATH_MARKER) {
                        match serde_json::from_str::<String>(value) {
                            Ok(path) => reported.push(PathBuf::from(path)),
                            Err(_) => result.last_error_line = "yt-dlp reported an invalid output path".into(),
                        }
                    }
                    track_progress(&line, medium, &progress);
                }
            }
            res = stderr.read(&mut stderr_buf), if !stderr_done => {
                for line in read_lines(res, &stderr_buf, &mut stderr_lines, &mut stderr_done) {
                    let line = line.trim();
                    track_progress(line, medium, &progress);
                    if line.starts_with("ERROR:") {
                        result.last_error_line = line.into();
                    }
                    if !line.is_empty() && result.log_lines.len() < 1000 {
                        result.log_lines.push(line.chars().take(2048).collect());
                    }
                }
            }
            status = child.wait(), if stdout_done && stderr_done => break status,
        }
    };
    tree.disarm();
    result.exit_code = status.ok().and_then(|status| status.code());

    // Validate the whole reported set before publishing any result.
    let mut seen = std::collections::HashSet::new();
    let validated = reported
        .iter()
        .map(|path| output.reported_file(path))
        .collect::<Result<Vec<_>, _>>();
    match validated {
        Ok(paths) => {
            for path in paths.into_iter().filter(|path| seen.insert(path.clone())) {
                if *canceled.borrow() {
                    result.canceled = true;
                    break;
                }
                match output.publish(&path, &video.title, &dub_suffix) {
                    Ok((file, added)) => {
                        result.file_path = file.to_str().map(str::to_owned);
                        if added {
                            result.real_downloads += 1;
                        } else {
                            result.skipped_downloads += 1;
                        }
                    }
                    Err(error) => {
                        result.exit_code = Some(1);
                        result.last_error_line = format!("Could not save download: {error}");
                        break;
                    }
                }
            }
        }
        Err(error) => {
            result.exit_code = Some(1);
            result.last_error_line = format!("Rejected yt-dlp output: {error}");
        }
    }
    if result.exit_code == Some(0)
        && (result.file_path.is_none() || !result.last_error_line.is_empty())
    {
        result.exit_code = Some(1);
        if result.last_error_line.is_empty() {
            result.last_error_line = "yt-dlp did not produce a verified media file".into();
        }
    }
    result
}

fn download_error(message: String) -> DownloadExecutionResult {
    DownloadExecutionResult {
        exit_code: Some(1),
        last_error_line: message,
        ..Default::default()
    }
}

fn read_lines(
    read: std::io::Result<usize>,
    buffer: &[u8],
    lines: &mut LineBuffer,
    done: &mut bool,
) -> Vec<String> {
    match read {
        Ok(n) if n > 0 => lines.push(&buffer[..n]),
        _ => {
            *done = true;
            lines.finish().into_iter().collect()
        }
    }
}

fn track_progress(line: &str, medium: &str, progress: &watch::Sender<ProgressUpdate>) {
    let line = line.trim();
    let update = if [
        "[Merger]",
        "[VideoConvertor]",
        "[VideoRemuxer]",
        "[ExtractAudio]",
        "[Fixup",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
    {
        ProgressUpdate {
            packaging: true,
            title: format!("Packaging {medium}"),
            message: "Finalizing?".into(),
            ..Default::default()
        }
    } else if let Some(percentage) = line
        .strip_prefix("[download]")
        .and_then(|rest| rest.split_once('%'))
        .and_then(|(percentage, _)| percentage.trim().parse::<f64>().ok())
        .filter(|value| (0.0..=100.0).contains(value))
    {
        let percentage = percentage as u32;
        ProgressUpdate {
            percentage: Some(percentage),
            packaging: false,
            title: format!("Downloading {medium}"),
            message: format!("{percentage}%"),
        }
    } else {
        return;
    };
    progress.send_replace(update);
}

pub async fn get_versions(prefs: &Preferences) -> Result<HashMap<String, String>, String> {
    let mut versions = HashMap::new();
    if cfg!(target_os = "macos") {
        let brew = prefs
            .homebrew_path
            .as_deref()
            .unwrap_or("/opt/homebrew/bin/brew");
        let output = Command::new(brew)
            .args(["info", "--json=v2", "yt-dlp", "ffmpeg"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("Failed to run brew info: {e}"))?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "brew info exited with {}: {}",
                output.status,
                err.trim()
            ));
        }

        let val: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|e| format!("Invalid brew info JSON: {e}"))?;

        if let Some(formulae) = val.get("formulae").and_then(serde_json::Value::as_array) {
            for formula in formulae {
                let name = formula["name"].as_str().unwrap_or("").to_string();
                let version = formula["installed"]
                    .as_array()
                    .and_then(|a| a.last())
                    .and_then(|v| v["version"].as_str())
                    .or_else(|| formula["versions"]["stable"].as_str())
                    .unwrap_or("")
                    .to_string();
                if !name.is_empty() {
                    versions.insert(name, version);
                }
            }
        }
    } else if cfg!(windows) {
        let winget = crate::paths::get_winget_path()?;
        let output = Command::new(&winget)
            .args(["list", "--id", "yt-dlp.yt-dlp", "--exact"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("Failed to run winget list: {e}"))?;

        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                if line.contains("yt-dlp") {
                    for word in line.split_whitespace() {
                        if word
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_digit())
                            .unwrap_or(false)
                            && word.contains('.')
                        {
                            versions.insert("yt-dlp".into(), word.to_string());
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(versions)
}

pub async fn get_outdated(prefs: &Preferences) -> Result<HashMap<String, String>, String> {
    let mut outdated = HashMap::new();
    if cfg!(target_os = "macos") {
        let brew = prefs
            .homebrew_path
            .as_deref()
            .unwrap_or("/opt/homebrew/bin/brew");
        let output = Command::new(brew)
            .args(["outdated", "--json=v2", "yt-dlp", "ffmpeg"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("Failed to run brew outdated: {e}"))?;

        // Note: brew outdated exits 0 when nothing is outdated, and exits 1 when outdated formulae exist.
        // Both cases output valid JSON on stdout.
        let val: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|e| {
            let err = String::from_utf8_lossy(&output.stderr);
            format!(
                "Invalid brew outdated JSON: {e} (status: {}, stderr: {})",
                output.status,
                err.trim()
            )
        })?;

        if let Some(formulae) = val.get("formulae").and_then(serde_json::Value::as_array) {
            for formula in formulae {
                let name = formula["name"].as_str().unwrap_or("").to_string();
                let cur = formula["current_version"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                if !name.is_empty() {
                    outdated.insert(name, cur);
                }
            }
        }
    } else if cfg!(windows) {
        if let Ok(winget) = crate::paths::get_winget_path() {
            let output = Command::new(&winget)
                .args(["upgrade"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .await
                .map_err(|e| format!("Failed to run winget upgrade check: {e}"))?;

            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                for line in text.lines() {
                    if line.contains("yt-dlp.yt-dlp") {
                        let version_matches: Vec<&str> = line
                            .split_whitespace()
                            .filter(|w| {
                                w.chars()
                                    .next()
                                    .map(|c| c.is_ascii_digit())
                                    .unwrap_or(false)
                                    && w.contains('.')
                            })
                            .collect();
                        if version_matches.len() >= 2 {
                            outdated.insert("yt-dlp".into(), version_matches[1].to_string());
                        }
                    }
                }
            }
        }
    }
    Ok(outdated)
}

pub async fn execute_upgrade(prefs: &Preferences) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        let brew = prefs
            .homebrew_path
            .as_deref()
            .unwrap_or("/opt/homebrew/bin/brew");
        let output = Command::new(brew)
            .args(["upgrade", "yt-dlp", "ffmpeg"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("Failed to spawn brew upgrade: {e}"))?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "brew upgrade exited with {}: {}",
                output.status,
                err.trim()
            ));
        }
    } else if cfg!(windows) {
        let winget = crate::paths::get_winget_path()?;
        let output = Command::new(&winget)
            .args([
                "upgrade",
                "--id",
                "yt-dlp.yt-dlp",
                "--accept-source-agreements",
                "--accept-package-agreements",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("Failed to spawn winget upgrade: {e}"))?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "winget upgrade exited with {}: {}",
                output.status,
                err.trim()
            ));
        }
    }
    Ok(())
}

pub async fn execute_install(prefs: &Preferences) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        let brew = prefs
            .homebrew_path
            .as_deref()
            .unwrap_or("/opt/homebrew/bin/brew");
        let output = Command::new(brew)
            .args(["install", "yt-dlp", "ffmpeg"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("Failed to spawn brew install: {e}"))?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "brew install exited with {}: {}",
                output.status,
                err.trim()
            ));
        }
    } else if cfg!(windows) {
        let winget = crate::paths::get_winget_path()?;
        let output = Command::new(&winget)
            .args([
                "install",
                "--accept-source-agreements",
                "--accept-package-agreements",
                "--id=yt-dlp.yt-dlp",
                "-e",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("Failed to spawn winget install: {e}"))?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "winget install exited with {}: {}",
                output.status,
                err.trim()
            ));
        }
    }
    Ok(())
}
