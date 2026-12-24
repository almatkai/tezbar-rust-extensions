//! Finding FFmpeg, choosing its options, and running it without leaving partial files.
use crate::shared;
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempPath;
use tezbar_port_kit::ui;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Child,
    time::timeout,
};

pub struct Format {
    pub name: &'static str,
    muxer: &'static str,
    pub codecs: &'static [&'static str],
}

pub const FORMATS: &[Format] = &[
    Format { name: "mp4", muxer: "mp4", codecs: &["h264", "h265"] },
    Format { name: "mov", muxer: "mov", codecs: &["h264", "h265"] },
    Format { name: "avi", muxer: "avi", codecs: &["mpeg4", "h264"] },
    Format { name: "mkv", muxer: "matroska", codecs: &["h264", "vp9"] },
    Format { name: "webm", muxer: "webm", codecs: &["vp8", "vp9"] },
    Format { name: "mpeg", muxer: "mpeg", codecs: &["mpeg1", "mpeg2"] },
    Format { name: "gif", muxer: "gif", codecs: &[] },
];

pub const PRESETS: &[&str] = &["ultrafast", "superfast", "veryfast", "faster", "fast", "medium", "slow", "veryslow"];

#[derive(Clone)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

/// Package managers put a small starter program on PATH. Stopping that one would leave the
/// real FFmpeg running, so look behind it.
fn behind_shim(found: PathBuf) -> PathBuf {
    let scoop = std::fs::read_to_string(found.with_extension("shim")).ok().and_then(|text| {
        let line = text.lines().find_map(|line| line.trim().strip_prefix("path"))?;
        Some(PathBuf::from(line.trim_start().strip_prefix('=')?.trim().trim_matches('"')))
    });
    let chocolatey = found.parent().filter(|dir| dir.ends_with("chocolatey/bin")).and_then(|dir| {
        Some(dir.parent()?.join("lib/ffmpeg/tools/ffmpeg/bin").join(found.file_name()?))
    });
    scoop.into_iter().chain(chocolatey).find(|real| real.is_file()).unwrap_or(found)
}

pub fn find() -> Option<Tools> {
    let ffmpeg = behind_shim(shared::find_program("ffmpeg", Some("FFMPEG_PATH"), &[])?);
    let beside: Vec<_> = ffmpeg.parent().map(Path::to_path_buf).into_iter().collect();
    let ffprobe = behind_shim(shared::find_program("ffprobe", Some("FFPROBE_PATH"), &beside)?);
    Some(Tools { ffmpeg, ffprobe })
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Media {
    pub duration: f64,
    pub fps: f64,
    pub width: u64,
    pub audio: bool,
}

fn media(json: &Value) -> Result<Media, String> {
    let streams = json["streams"].as_array().map(Vec::as_slice).unwrap_or_default();
    let of = |kind: &str| streams.iter().find(|s| s["codec_type"] == kind && s["disposition"]["attached_pic"] != 1);
    let video = of("video").ok_or("The file has no video")?;
    let number = |value: &Value| value.as_str().and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n > 0.0);
    let rate = |key: &str| {
        let (top, bottom) = ui::text(video, key).split_once('/')?;
        let rate = top.parse::<f64>().ok()? / bottom.parse::<f64>().ok()?;
        (rate.is_finite() && rate > 0.0).then_some(rate)
    };
    Ok(Media {
        duration: number(&json["format"]["duration"]).or_else(|| number(&video["duration"])).unwrap_or(0.0),
        fps: rate("avg_frame_rate").or_else(|| rate("r_frame_rate")).unwrap_or(25.0),
        width: video["width"].as_u64().unwrap_or(0),
        audio: of("audio").is_some(),
    })
}

pub async fn inspect(tools: &Tools, file: &Path) -> Result<Media, String> {
    let output = shared::command(&tools.ffprobe)
        .args(["-v", "error", "-of", "json", "-show_format", "-show_streams"])
        .arg(file)
        .output();
    let output = timeout(Duration::from_secs(30), output)
        .await
        .map_err(|_| "ffprobe took too long to read the file")?
        .map_err(|e| format!("ffprobe could not be started: {e}"))?;
    if !output.status.success() {
        return Err("The file is not a video that FFmpeg can read".into());
    }
    media(&serde_json::from_slice(&output.stdout).map_err(|_| "ffprobe gave an unreadable answer")?)
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub format: String,
    pub codec: String,
    pub preset: String,
    pub by_size: bool,
    pub bitrate: u32,
    pub max_size: f64,
    pub audio_bitrate: u32,
    pub remove_audio: bool,
    pub audio: Option<PathBuf>,
    pub hardware: bool,
    pub gif_quality: u32,
    pub gif_fps: Option<f64>,
    pub folder: PathBuf,
    pub rename: String,
    pub delete: bool,
}

impl Settings {
    pub fn container(&self) -> Result<&'static Format, String> {
        FORMATS.iter().find(|f| f.name == self.format).ok_or_else(|| "Choose an output format".into())
    }

    fn sound(&self, media: &Media) -> bool {
        !self.remove_audio && (self.audio.is_some() || media.audio)
    }

    /// Video kbit/s; in file size mode, what is left after the sound and the container.
    pub fn video_bitrate(&self, media: &Media) -> Result<u32, String> {
        if !self.by_size {
            return Ok(self.bitrate);
        }
        if media.duration <= 0.0 {
            return Err("The length of this video is unknown, so a file size cannot be targeted. Use a bitrate.".into());
        }
        let sound = if self.sound(media) { f64::from(self.audio_bitrate) } else { 0.0 };
        let rate = self.max_size * 8000.0 * 0.98 / media.duration - sound;
        if rate < 10.0 {
            return Err("The maximum file size is too small for this video".into());
        }
        Ok(rate.min(1_000_000.0) as u32)
    }

    pub fn estimate(&self, media: &Media) -> Result<u64, String> {
        let sound = if self.sound(media) { self.audio_bitrate } else { 0 };
        Ok(((f64::from(self.video_bitrate(media)?) + f64::from(sound)) * 125.0 * media.duration) as u64)
    }
}

pub fn software_encoder(codec: &str) -> Result<&'static str, String> {
    Ok(match codec {
        "h264" => "libx264",
        "h265" => "libx265",
        "mpeg4" => "mpeg4",
        "vp8" => "libvpx",
        "vp9" => "libvpx-vp9",
        "mpeg1" => "mpeg1video",
        "mpeg2" => "mpeg2video",
        _ => return Err("Choose a codec".into()),
    })
}

/// The first hardware encoder that really works here. FFmpeg lists encoders even when the
/// graphics card is missing, so each one encodes a single frame first.
pub async fn hardware_encoder(tools: &Tools, codec: &str) -> Option<String> {
    let name = match codec {
        "h264" => "h264",
        "h265" => "hevc",
        _ => return None,
    };
    let makers: &[&str] = if cfg!(target_os = "macos") { &["videotoolbox"] } else { &["nvenc", "qsv", "amf"] };
    for maker in makers {
        let encoder = format!("{name}_{maker}");
        let trial = shared::command(&tools.ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i", "color=black:s=256x256:d=0.2"])
            .args(["-frames:v", "1", "-pix_fmt", "yuv420p", "-c:v", &encoder, "-f", "null", "-"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if matches!(timeout(Duration::from_secs(10), trial).await, Ok(Ok(status)) if status.success()) {
            return Some(encoder);
        }
    }
    None
}

fn add(list: &mut Vec<OsString>, words: &[&str]) {
    list.extend(words.iter().map(OsString::from));
}

/// One conversion.
pub struct Task<'a> {
    pub settings: &'a Settings,
    pub media: &'a Media,
    pub encoder: &'a str,
    pub input: &'a Path,
    /// Start and length of a part of the source, for size estimates.
    pub clip: Option<(f64, f64)>,
}

fn arguments(task: &Task<'_>, output: &Path) -> Result<Vec<OsString>, String> {
    let Task { settings, media, encoder, input, clip } = *task;
    let format = settings.container()?;
    let mut list: Vec<OsString> = vec![];
    // `-y` only ever replaces the empty temporary file made for this run.
    add(&mut list, &["-hide_banner", "-loglevel", "error", "-nostdin", "-nostats", "-progress", "pipe:1", "-y"]);
    if let Some((start, length)) = clip {
        add(&mut list, &["-ss", &format!("{start:.3}"), "-t", &format!("{length:.3}")]);
    }
    add(&mut list, &["-i"]);
    list.push(input.into());
    if format.name == "gif" {
        let rate = settings.gif_fps.unwrap_or(media.fps).clamp(0.1, 100.0);
        let colors = 8 + settings.gif_quality.min(100) * 248 / 100;
        // One palette per frame: better colours, and no need to hold the whole video in memory.
        let filter = format!(
            "[0:v:0]fps={rate:.3}:round=up,split[a][b];[a]palettegen=max_colors={colors}:stats_mode=single[p];[b][p]paletteuse=new=1"
        );
        add(&mut list, &["-filter_complex", &filter, "-an", "-loop", "0"]);
    } else {
        let rate = settings.video_bitrate(media)?;
        let replaced = settings.audio.as_ref().filter(|_| !settings.remove_audio);
        if let Some(audio) = replaced {
            list.push("-i".into());
            list.push(audio.into());
        }
        add(&mut list, &["-map", "0:v:0", "-c:v", encoder]);
        add(&mut list, &["-b:v", &format!("{rate}k"), "-maxrate", &format!("{rate}k"), "-bufsize", &format!("{}k", rate * 2)]);
        // Most encoders need even sides, and most players need 4:2:0 colour.
        add(&mut list, &["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p"]);
        if encoder.starts_with("libx26") {
            add(&mut list, &["-preset", &settings.preset]);
        }
        if encoder.starts_with("libvpx") {
            add(&mut list, &["-deadline", "good", "-cpu-used", "4", "-row-mt", "1"][..if encoder == "libvpx" { 4 } else { 6 }]);
        }
        if settings.codec == "h265" {
            add(&mut list, &["-tag:v", "hvc1"]);
        }
        if settings.remove_audio {
            add(&mut list, &["-an"]);
        } else {
            let codec = match format.name {
                "webm" => "libopus",
                "mpeg" => "mp2",
                _ => "aac",
            };
            let source = if replaced.is_some() { "1:a:0" } else { "0:a:0?" };
            add(&mut list, &["-map", source, "-c:a", codec, "-b:a", &format!("{}k", settings.audio_bitrate)]);
            if replaced.is_some() && media.duration > 0.0 {
                add(&mut list, &["-t", &format!("{:.3}", media.duration)]);
            }
        }
        if matches!(format.name, "mp4" | "mov") {
            add(&mut list, &["-movflags", "+faststart"]);
        }
    }
    add(&mut list, &["-f", format.muxer]);
    list.push(output.into());
    Ok(list)
}

/// A running FFmpeg and its unfinished file. However this ends, neither survives it.
struct Run {
    child: Child,
    output: Option<TempPath>,
}

impl Drop for Run {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.start_kill();
            // Windows cannot delete the file until the process is really gone.
            for _ in 0..200 {
                if !matches!(self.child.try_wait(), Ok(None)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if let Some(output) = self.output.take() {
            // FFmpeg behind a starter program may hold the file for a moment longer.
            for _ in 0..200 {
                match std::fs::remove_file(&output) {
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => break,
                }
            }
        }
    }
}

/// Runs FFmpeg into a temporary file in `folder` and hands it over once it is complete.
pub async fn run(
    tools: &Tools,
    task: &Task<'_>,
    folder: &Path,
    progress: impl Fn(f64),
) -> Result<TempPath, String> {
    let output = tempfile::Builder::new()
        .prefix(".tezbar-video-")
        .suffix(&format!(".{}", task.settings.format))
        .tempfile_in(folder)
        .map_err(|e| format!("The output folder cannot be written to: {e}"))?
        .into_temp_path();
    let arguments = arguments(task, &output)?;
    let child = shared::command(&tools.ffmpeg)
        .args(arguments)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg could not be started: {e}"))?;
    let mut run = Run { child, output: Some(output) };
    let (Some(stdout), Some(mut stderr)) = (run.child.stdout.take(), run.child.stderr.take()) else {
        return Err("FFmpeg could not be started".into());
    };
    let total = task.clip.map_or(task.media.duration, |(_, length)| length);
    let watch = async {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            let line = timeout(Duration::from_secs(600), lines.next_line())
                .await
                .map_err(|_| "FFmpeg stopped responding")?
                .map_err(|_| "FFmpeg stopped unexpectedly")?;
            let Some(line) = line else { return Ok::<_, String>(()) };
            let done = line.strip_prefix("out_time_us=").and_then(|n| n.trim().parse::<f64>().ok());
            if let Some(done) = done.filter(|_| total > 0.0) {
                progress((done / 1_000_000.0 / total).clamp(0.0, 1.0));
            }
        }
    };
    let complain = async {
        let (mut tail, mut chunk) = (Vec::new(), [0; 4096]);
        while let Ok(count) = stderr.read(&mut chunk).await {
            if count == 0 {
                break;
            }
            tail.extend_from_slice(&chunk[..count]);
            if tail.len() > 16_384 {
                tail.drain(..tail.len() - 8192);
            }
        }
        String::from_utf8_lossy(&tail).into_owned()
    };
    let (watched, complaint) = tokio::join!(watch, complain);
    watched?;
    let status = run.child.wait().await.map_err(|_| "FFmpeg stopped unexpectedly")?;
    if !status.success() {
        let reason = complaint.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("no reason given");
        return Err(format!("FFmpeg failed: {}", ui::clean_line(reason, 300)));
    }
    run.output.take().ok_or_else(|| "FFmpeg gave no file".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(format: &str, codec: &str) -> Settings {
        Settings {
            format: format.into(),
            codec: codec.into(),
            preset: "fast".into(),
            by_size: false,
            bitrate: 5000,
            max_size: 10.0,
            audio_bitrate: 128,
            remove_audio: false,
            audio: None,
            hardware: false,
            gif_quality: 50,
            gif_fps: None,
            folder: "out".into(),
            rename: String::new(),
            delete: false,
        }
    }

    fn line(settings: &Settings, media: &Media, clip: Option<(f64, f64)>) -> String {
        let encoder = software_encoder(&settings.codec).unwrap_or_default();
        let task = Task { settings, media, encoder, input: Path::new("in.mov"), clip };
        let list = arguments(&task, Path::new("out.tmp")).unwrap();
        list.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ")
    }

    const MEDIA: Media = Media { duration: 80.0, fps: 24.0, width: 640, audio: true };

    #[test]
    fn options_match_the_chosen_format() {
        let mp4 = line(&settings("mp4", "h265"), &MEDIA, None);
        assert!(mp4.contains("-c:v libx265 -b:v 5000k") && mp4.contains("-preset fast") && mp4.contains("hvc1"), "{mp4}");
        assert!(mp4.contains("-map 0:a:0? -c:a aac -b:a 128k") && mp4.ends_with("-f mp4 out.tmp"), "{mp4}");
        let webm = line(&settings("webm", "vp8"), &MEDIA, None);
        assert!(webm.contains("libopus") && !webm.contains("-preset") && !webm.contains("-row-mt"), "{webm}");
        assert!(line(&settings("mpeg", "mpeg1"), &MEDIA, None).contains("-c:a mp2"));
        let mut silent = settings("mkv", "vp9");
        (silent.remove_audio, silent.audio) = (true, Some("new.mp3".into()));
        let silent = line(&silent, &MEDIA, None);
        assert!(silent.contains("-an") && !silent.contains("new.mp3") && silent.contains("-f matroska"), "{silent}");
        let mut replaced = settings("mp4", "h264");
        replaced.audio = Some("new.mp3".into());
        let replaced = line(&replaced, &MEDIA, None);
        assert!(replaced.contains("-i in.mov -i new.mp3") && replaced.contains("-map 1:a:0"), "{replaced}");
        assert!(replaced.contains("-t 80.000"), "{replaced}");
        let gif = line(&settings("gif", ""), &MEDIA, Some((3.0, 2.0)));
        assert!(gif.contains("-ss 3.000 -t 2.000 -i in.mov") && gif.contains("fps=24.000") && gif.contains("max_colors=132"), "{gif}");
    }

    #[test]
    fn a_size_limit_leaves_room_for_the_sound() {
        let mut settings = settings("mp4", "h264");
        settings.by_size = true;
        assert_eq!(settings.video_bitrate(&MEDIA), Ok(852));
        assert!(settings.estimate(&MEDIA).unwrap() < 10_000_000);
        settings.max_size = 1.0;
        assert!(settings.video_bitrate(&MEDIA).unwrap_err().contains("too small"));
        assert!(settings.video_bitrate(&Media::default()).unwrap_err().contains("unknown"));
    }

    #[test]
    fn probe_answers_are_read_defensively() {
        let probe = json!({"format": {"duration": "12.5"}, "streams": [
            {"codec_type": "video", "disposition": {"attached_pic": 1}},
            {"codec_type": "video", "width": 1920, "avg_frame_rate": "30000/1001"},
            {"codec_type": "audio"}]});
        let found = media(&probe).unwrap();
        assert_eq!((found.duration, found.width, found.audio), (12.5, 1920, true));
        assert!((found.fps - 29.97).abs() < 0.01);
        let odd = media(&json!({"streams": [{"codec_type": "video", "avg_frame_rate": "0/0"}], "format": {"duration": "N/A"}}));
        assert_eq!(odd.unwrap(), Media { duration: 0.0, fps: 25.0, width: 0, audio: false });
        for bad in [json!(null), json!([]), json!({"streams": [{"codec_type": "audio"}]})] {
            assert!(media(&bad).is_err());
        }
    }
}
