//! Finding FFmpeg, running it, and reading what it says about a file.
use crate::{files, kit};
use serde_json::{json, Value};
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
    process::{Child, Command},
    time::timeout,
};

#[derive(Clone)]
pub struct Tools {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

/// Package managers put a small starter program on PATH. Stopping that one would leave the real
/// FFmpeg running, so look behind it.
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

/// An override first, then `beside`, PATH and the usual places.
fn program(name: &str, variable: &str, beside: Option<&Path>) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let below = |variable: &str, rest: &str| std::env::var_os(variable).map(|root| Path::new(&root).join(rest));
    let usual = if cfg!(windows) {
        vec![below("LOCALAPPDATA", "Microsoft/WinGet/Links"), below("PROGRAMDATA", "chocolatey/bin"), below("USERPROFILE", "scoop/shims")]
    } else if cfg!(feature = "fixture-network") {
        vec![]
    } else {
        ["/opt/homebrew/bin", "/usr/local/bin"].map(|dir| Some(dir.into())).to_vec()
    };
    let chosen = std::env::var_os(variable).map(PathBuf::from);
    let folders = beside.map(Path::to_path_buf).into_iter().chain(std::env::split_paths(&path)).chain(usual.into_iter().flatten());
    let found = chosen.into_iter().chain(folders.map(|dir| dir.join(&file))).find(|p| p.is_absolute() && p.is_file())?;
    Some(behind_shim(found))
}

pub fn find() -> Option<Tools> {
    let ffmpeg = program("ffmpeg", "FFMPEG_PATH", None)?;
    let ffprobe = program("ffprobe", "FFPROBE_PATH", ffmpeg.parent())?;
    Some(Tools { ffmpeg, ffprobe })
}

/// A child process that never flashes a console and dies with its handle.
fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.kill_on_drop(true).stdin(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

/// The beginning and the end of what FFmpeg wrote. A log can be very long.
#[derive(Default)]
pub struct Log {
    pub head: String,
    pub tail: String,
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.start_kill();
            // Windows cannot delete the unfinished file until the process is really gone.
            for _ in 0..200 {
                if !matches!(self.0.try_wait(), Ok(None)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

const KEPT: usize = 64 * 1024;

pub fn words(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

/// Runs FFmpeg on `input`. `total` is the length of the result in seconds, for the progress.
pub async fn run(tools: &Tools, input: &Path, options: Vec<OsString>, total: f64, progress: impl Fn(f64)) -> Result<Log, String> {
    let mut child = command(&tools.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-nostats", "-progress", "pipe:1", "-y", "-i"])
        .arg(input)
        .args(options)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("FFmpeg could not be started: {error}"))?;
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("FFmpeg could not be started".into());
    };
    let mut child = Running(child);
    let watch = async {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            let line = timeout(Duration::from_secs(600), lines.next_line()).await.map_err(|_| "FFmpeg stopped responding")?;
            let Some(line) = line.map_err(|_| "FFmpeg stopped unexpectedly")? else { return Ok::<_, String>(()) };
            let done = line.strip_prefix("out_time_us=").and_then(|n| n.trim().parse::<f64>().ok());
            if let Some(done) = done.filter(|_| total > 0.0) {
                progress(done / 1_000_000.0 / total);
            }
        }
    };
    let listen = async {
        let (mut head, mut tail, mut chunk) = (Vec::new(), Vec::new(), [0; 4096]);
        while let Ok(count) = stderr.read(&mut chunk).await {
            if count == 0 {
                break;
            }
            if head.len() < KEPT {
                head.extend_from_slice(&chunk[..count]);
            }
            tail.extend_from_slice(&chunk[..count]);
            if tail.len() > 2 * KEPT {
                tail.drain(..tail.len() - KEPT);
            }
        }
        Log { head: String::from_utf8_lossy(&head).into_owned(), tail: String::from_utf8_lossy(&tail).into_owned() }
    };
    let (watched, log) = tokio::join!(watch, listen);
    watched?;
    let status = child.0.wait().await.map_err(|_| "FFmpeg stopped unexpectedly")?;
    if !status.success() {
        let reason = log.tail.lines().rev().find(|line| !line.trim().is_empty() && !line.contains("Conversion failed!"));
        return Err(format!("FFmpeg failed: {}", ui::clean_line(reason.unwrap_or("no reason given"), 300)));
    }
    Ok(log)
}

fn own_extension(input: &Path) -> String {
    input.extension().unwrap_or_default().to_string_lossy().into_owned()
}

/// Runs FFmpeg and leaves its result in an unfinished file next to `input`.
pub async fn draft(tools: &Tools, input: &Path, mut options: Vec<OsString>, extension: Option<&str>, total: f64, progress: impl Fn(f64)) -> Result<TempPath, String> {
    let folder = input.parent().ok_or("The folder of the file is unknown")?;
    let output = files::temporary(folder, extension.unwrap_or(&own_extension(input)))?;
    options.push(output.as_os_str().to_owned());
    run(tools, input, options, total, progress).await?;
    Ok(output)
}

/// Gives a draft its name: "name_suffix.extension".
pub async fn keep(output: TempPath, input: &Path, suffix: &str, extension: Option<&str>) -> Result<PathBuf, String> {
    let folder = input.parent().ok_or("The folder of the file is unknown")?.to_owned();
    let extension = extension.map_or_else(|| own_extension(input), str::to_owned);
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    let name = format!("{stem}_{suffix}{}{extension}", if extension.is_empty() { "" } else { "." });
    files::blocking(move || {
        if std::fs::metadata(&output).map_or(0, |m| m.len()) == 0 {
            return Err("FFmpeg wrote an empty file".into());
        }
        files::place(output, &folder, &name)
    })
    .await
}

/// What a new sound file needs to be like the old one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sound {
    pub codec: String,
    pub rate: u64,
    pub format: String,
    pub bit_rate: u64,
    pub bits: u64,
    pub duration: f64,
}

/// What ffprobe says about a file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    /// "video", "audio", or empty for a file FFmpeg cannot read.
    pub kind: &'static str,
    pub sound: Option<Sound>,
    pub duration: f64,
    pub width: u64,
    pub height: u64,
    /// Per stream: heading and facts.
    pub sections: Vec<(String, Vec<(String, String)>)>,
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite() && *n > 0.0)
}

fn whole(value: &Value) -> u64 {
    number(value).map_or(0, |n| n as u64)
}

fn show(value: &Value) -> String {
    value.as_str().map_or_else(|| value.as_u64().map(|n| n.to_string()).unwrap_or_default(), |s| ui::clean_line(s, 200))
}

fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let parts: Vec<&str> = digits.as_bytes().rchunks(3).rev().filter_map(|part| std::str::from_utf8(part).ok()).collect();
    parts.join(",")
}

fn facts(stream: &Value, format: &Value) -> Vec<(String, String)> {
    let video = stream["codec_type"] == "video";
    let bit_rate = Some(whole(&stream["bit_rate"])).filter(|n| *n > 0).unwrap_or_else(|| whole(&format["bit_rate"]));
    let duration = number(&stream["duration"]).or_else(|| number(&format["duration"])).unwrap_or(0.0);
    let mut encoding = show(&stream["codec_long_name"]);
    if !kit::text(stream, "profile").is_empty() {
        encoding.push_str(&format!(" ({})", show(&stream["profile"])));
    }
    let tag = kit::text(stream, "codec_tag_string");
    if !tag.is_empty() && !tag.contains("[0]") {
        encoding.push_str(&format!(" ({} / {})", show(&stream["codec_tag_string"]), show(&stream["codec_tag"])));
    }
    let mut list = vec![("Duration", if duration >= 1.0 { format!("{}s", duration.floor()) } else { format!("{duration:.2}s") }), ("Encoding", encoding)];
    if video {
        let (top, bottom) = kit::text(stream, "r_frame_rate").split_once('/').unwrap_or_default();
        let fps = top.parse::<f64>().unwrap_or(0.0) / bottom.parse::<f64>().unwrap_or(0.0);
        list.push(("Resolution", format!("{}x{}", whole(&stream["width"]), whole(&stream["height"]))));
        list.push(("Color Space", show(&stream["color_space"])));
        list.push(("Color Range", show(&stream["color_range"])));
        list.push(("FPS", if fps.is_finite() { fps.round().to_string() } else { String::new() }));
        list.push(("Bits Per Raw Sample", show(&stream["bits_per_raw_sample"])));
    } else {
        list.push(("Sampling Rate", show(&stream["sample_rate"])));
        list.push(("Audio Channels", show(&stream["channels"])));
    }
    if bit_rate > 0 {
        list.push(("Bit Rate", format!("{:.2} Mbit/s ({} bit)", bit_rate as f64 / 1_000_000.0, grouped(bit_rate))));
    }
    list.into_iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| (name.to_owned(), value)).collect()
}

fn read(answer: &Value) -> Info {
    let (streams, format) = (kit::array(&answer["streams"]), &answer["format"]);
    // The cover of a song is a video stream, but it does not make the song a video.
    let of = |kind: &str| streams.iter().filter(|s| s["codec_type"] == kind && s["disposition"]["attached_pic"] != 1).collect::<Vec<_>>();
    let (pictures, sounds) = (of("video"), of("audio"));
    let length = |stream: &Value| number(&stream["duration"]).or_else(|| number(&format["duration"])).unwrap_or(0.0);
    let mut sections = vec![];
    for (name, list) in [("Video", &pictures), ("Audio", &sounds)] {
        sections.extend(list.iter().take(20).enumerate().map(|(index, stream)| (format!("{name} Stream {}", index + 1), facts(stream, format))));
    }
    Info {
        kind: if !pictures.is_empty() { "video" } else if !sounds.is_empty() { "audio" } else { "" },
        sound: sounds.first().map(|s| Sound {
            codec: kit::text(s, "codec_name").into(),
            rate: whole(&s["sample_rate"]),
            format: kit::text(s, "sample_fmt").into(),
            bit_rate: Some(whole(&s["bit_rate"])).filter(|n| *n > 0).unwrap_or_else(|| whole(&format["bit_rate"])),
            bits: whole(&s["bits_per_raw_sample"]),
            duration: length(s),
        }),
        duration: number(&format["duration"]).or_else(|| pictures.first().map(|s| length(s))).unwrap_or(0.0),
        width: pictures.first().map_or(0, |s| whole(&s["width"])),
        height: pictures.first().map_or(0, |s| whole(&s["height"])),
        sections,
    }
}

/// A file FFmpeg cannot read gives an empty answer, not an error.
pub async fn probe(tools: &Tools, file: &Path) -> Info {
    let output = command(&tools.ffprobe).args(["-v", "error", "-of", "json", "-show_format", "-show_streams"]).arg(file).stderr(Stdio::null()).output();
    match timeout(Duration::from_secs(20), output).await {
        Ok(Ok(output)) if output.status.success() => read(&serde_json::from_slice(&output.stdout).unwrap_or(json!({}))),
        _ => Info::default(),
    }
}

/// A small picture of a file: its first video frame, its waveform or its spectrogram.
pub async fn preview(tools: &Tools, file: &Path, folder: &Path, kind: &str) -> Result<String, String> {
    let sound = |filter: &str| words(&["-filter_complex", &format!("[0:a:0]{filter}"), "-frames:v", "1"]);
    let (extension, mime, options) = match kind {
        "waveform" => ("png", "image/png", sound("showwavespic=s=800x200:split_channels=1:colors=0x8E8E93|0x8E8E93:filter=peak")),
        "spectrogram" => ("jpg", "image/jpeg", sound("showspectrumpic=s=800x250:legend=0:fscale=log:color=intensity:mode=combined")),
        _ => ("jpg", "image/jpeg", words(&["-map", "0:v:0", "-vf", "scale=w='min(480,iw)':h=-2", "-q:v", "6", "-frames:v", "1"])),
    };
    let output = files::temporary(folder, extension)?;
    let mut options = options;
    options.push(output.as_os_str().to_owned());
    timeout(Duration::from_secs(90), run(tools, file, options, 0.0, |_| {})).await.map_err(|_| "The preview took too long")??;
    let bytes = files::blocking(move || std::fs::read(&output).map_err(|error| error.to_string())).await?;
    if bytes.is_empty() || bytes.len() > 400_000 {
        return Err("The preview is empty or too large".into());
    }
    Ok(kit::data_uri(mime, &bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_answer_becomes_facts() {
        let answer = json!({"format": {"duration": "12.5", "bit_rate": "1500000"}, "streams": [
            {"codec_type": "video", "disposition": {"attached_pic": 1}},
            {"codec_type": "video", "codec_long_name": "H.264", "profile": "Main", "codec_tag_string": "avc1", "codec_tag": "0x31", "width": 1920, "height": 1080, "r_frame_rate": "30000/1001"},
            {"codec_type": "audio", "codec_name": "aac", "codec_long_name": "AAC", "sample_rate": "48000", "channels": 2, "sample_fmt": "fltp", "bit_rate": "128000", "duration": "12.4"}]});
        let info = read(&answer);
        assert_eq!((info.kind, info.width, info.duration), ("video", 1920, 12.5));
        assert_eq!(info.sections.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Video Stream 1", "Audio Stream 1"]);
        let video = &info.sections[0].1;
        for (name, value) in [("Duration", "12s"), ("Encoding", "H.264 (Main) (avc1 / 0x31)"), ("Resolution", "1920x1080"), ("FPS", "30"), ("Bit Rate", "1.50 Mbit/s (1,500,000 bit)")] {
            assert!(video.contains(&(name.into(), value.into())), "{name} in {video:?}");
        }
        assert_eq!(info.sound, Some(Sound { codec: "aac".into(), rate: 48000, format: "fltp".into(), bit_rate: 128_000, bits: 0, duration: 12.4 }));
        assert_eq!(read(&json!({"streams": [{"codec_type": "audio"}, {"codec_type": "video", "disposition": {"attached_pic": 1}}]})).kind, "audio");
        for bad in [json!(null), json!([]), json!({"streams": [1, {"codec_type": "data"}], "format": "x"})] {
            assert_eq!(read(&bad), Info::default());
        }
    }

    #[test]
    fn digits_are_grouped() {
        assert_eq!([0, 999, 1000, 1_234_567].map(grouped), ["0", "999", "1,000", "1,234,567"]);
    }
}
