use crate::output::checked_file;
use crate::paths::{get_ffmpeg_path, get_ffprobe_path, get_ytdl_path};
use crate::process::{
    fetch_video_info, get_common_args, get_ytdlp_env, run_download, ProgressUpdate,
};
use crate::types::{DownloadOptions, Preferences};
use crate::utils::{
    clean_srt, get_audio_languages, get_format_value, get_formats, is_live_stream,
    normalize_video_url, sanitize_video_title,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;
use tokio::sync::watch;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DownloadVideoToolResult {
    pub downloaded_path: String,
    pub file_name: String,
    pub title: String,
    pub duration: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractTranscriptToolResult {
    pub transcript: String,
    pub title: String,
}

pub async fn download_video_tool(
    url: &str,
    prefs: &Preferences,
) -> Result<DownloadVideoToolResult, String> {
    let ytdl_path = get_ytdl_path(prefs);
    let ffmpeg_path = get_ffmpeg_path(prefs);
    let ffprobe_path = get_ffprobe_path(prefs);

    if !Path::new(&ytdl_path).exists() {
        return Err("yt-dlp is not installed".into());
    }
    if !Path::new(&ffmpeg_path).exists() {
        return Err("ffmpeg is not installed".into());
    }
    if !Path::new(&ffprobe_path).exists() {
        return Err("ffprobe is not installed".into());
    }

    let video = fetch_video_info(&ytdl_path, url, prefs).await?;
    if is_live_stream(&video) {
        return Err("Live streams are not supported".into());
    }

    let (video_formats, _) = get_formats(Some(&video));
    let best_format = video_formats.first().ok_or("No supported video format")?;
    let original = get_audio_languages(&video).map(|languages| languages.original);
    let options = DownloadOptions {
        url: url.into(),
        format: get_format_value(best_format),
        ..Default::default()
    };
    let (_cancel, canceled) = watch::channel(false);
    let (progress, _updates) = watch::channel(ProgressUpdate::default());
    let result = run_download(
        &ytdl_path,
        &ffmpeg_path,
        &options,
        &video,
        original.as_deref(),
        prefs,
        canceled,
        progress,
    )
    .await;
    if result.exit_code != Some(0) {
        return Err(result.last_error_line);
    }
    let resolved_path = result
        .file_path
        .ok_or("Could not determine downloaded file path")?;
    let file_name = Path::new(&resolved_path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "video".into());

    Ok(DownloadVideoToolResult {
        downloaded_path: resolved_path,
        file_name,
        title: sanitize_video_title(&video.title),
        duration: video.duration,
    })
}

pub async fn extract_transcript_tool(
    url: &str,
    language: Option<&str>,
    prefs: &Preferences,
) -> Result<ExtractTranscriptToolResult, String> {
    let ytdl_path = get_ytdl_path(prefs);
    let ffmpeg_path = get_ffmpeg_path(prefs);

    if !Path::new(&ytdl_path).exists() {
        return Err("yt-dlp is not installed".into());
    }
    if !Path::new(&ffmpeg_path).exists() {
        return Err("ffmpeg is not installed".into());
    }

    let video = fetch_video_info(&ytdl_path, url, prefs).await?;
    if is_live_stream(&video) {
        return Err("Live streams are not supported".into());
    }

    let lang = language.unwrap_or("en");
    let root = Path::new(&prefs.resolved_download_path())
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let tmp = tempfile::Builder::new()
        .prefix(".tezbar-subtitles-")
        .tempdir_in(root)
        .map_err(|e| e.to_string())?;
    let tmp_dir = tmp.path();

    let mut args = get_common_args(prefs, true);
    args.push("--write-sub".into());
    args.push("--write-auto-sub".into());
    args.push("--skip-download".into());
    args.push("--sub-lang".into());
    args.push(lang.into());
    args.push("--convert-subs".into());
    args.push("srt".into());
    args.push("--ffmpeg-location".into());
    args.push(ffmpeg_path);
    args.push("-o".into());
    args.push("subtitle-%(id).64S.%(ext)s".into());
    args.push("--".into());
    args.push(normalize_video_url(url));

    let ytdl = Path::new(&ytdl_path)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let mut cmd = Command::new(ytdl);
    cmd.envs(get_ytdlp_env(&ytdl_path));
    cmd.current_dir(tmp_dir);
    cmd.kill_on_drop(true);
    cmd.args(&args);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let output = match cmd.output().await {
        Ok(out) => out,
        Err(e) => {
            return Err(format!("Failed to execute subtitle download: {e}"));
        }
    };

    if !output.status.success() {
        return Err("Failed to download subtitles".into());
    }

    let mut subtitle_file: Option<PathBuf> = None;
    let mut available_langs = Vec::new();

    if let Ok(entries) = fs::read_dir(&tmp_dir) {
        let wanted = lang.to_lowercase();
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(file_name) = path.file_name().and_then(|s| s.to_str()) {
                if file_name.ends_with(".srt") {
                    let base = &file_name[..file_name.len() - ".srt".len()];
                    let ext_lang = base.split('.').last().unwrap_or("").to_lowercase();
                    if !ext_lang.is_empty() {
                        available_langs.push(ext_lang.clone());
                    }
                    if ext_lang == wanted || ext_lang.starts_with(&format!("{wanted}-")) {
                        subtitle_file = checked_file(tmp_dir, &path).ok();
                        break;
                    }
                }
            }
        }
    }

    let srt_path = match subtitle_file {
        Some(p) => p,
        None => {
            let available = available_langs.join(", ");
            return Err(if !available.is_empty() {
                format!("No {lang} subtitles found for this video (available: {available})")
            } else {
                format!("No {lang} subtitles found for this video")
            });
        }
    };

    let content = match fs::read_to_string(&srt_path) {
        Ok(c) => c,
        Err(e) => {
            return Err(format!("Failed to read srt file: {e}"));
        }
    };

    let transcript = clean_srt(&content);

    Ok(ExtractTranscriptToolResult {
        transcript,
        title: sanitize_video_title(&video.title),
    })
}
