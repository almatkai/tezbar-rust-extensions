use crate::{checked, process};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

pub const OUTPUTS: &[&str] = &[
    "jpg", "png", "webp", "tiff", "avif", "gif", "mp4", "mov", "mkv", "webm", "avi", "mpg", "mp3",
    "wav", "flac", "aac", "m4a",
];
const IMAGE: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "tiff", "tif", "bmp", "avif", "heic", "heif", "ico", "ppm",
];
const AUDIO: &[&str] = &[
    "mp3", "wav", "flac", "aac", "m4a", "ogg", "oga", "opus", "wma", "aif", "aiff", "caf", "amr",
    "ape", "au", "wv", "alac",
];
const VIDEO: &[&str] = &[
    "mp4", "mov", "mkv", "webm", "avi", "mpg", "mpeg", "m4v", "ts", "m2ts", "mts", "3gp", "vob",
    "flv", "ogv", "wmv", "mxf",
];

#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub command: String,
    pub inputs: Vec<PathBuf>,
    pub format: String,
    pub folder: Option<PathBuf>,
    pub suffix: String,
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub strip: bool,
    pub edit: String,
    pub parameter: String,
    pub quality: Option<u32>,
    pub gif_fps: u32,
    pub gif_width: Option<u32>,
}

#[derive(Clone)]
pub struct Tools {
    pub encode: PathBuf,
    probe: PathBuf,
}

impl Tools {
    pub fn from_preferences(prefs: &Value) -> Result<Self, String> {
        let exe = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        let probe_exe = if cfg!(windows) {
            "ffprobe.exe"
        } else {
            "ffprobe"
        };
        if let Some(configured) = prefs["ffmpeg_path"]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let path = PathBuf::from(configured);
            if !path.is_absolute()
                || !path.is_file()
                || !path
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case(exe))
            {
                return Err(format!("Choose the absolute path to an installed {exe}."));
            }
            return Ok(Self {
                probe: path.with_file_name(probe_exe),
                encode: path,
            });
        }
        let dirs = std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .unwrap_or_default();
        let installed = dirs
            .into_iter()
            .chain(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from))
            .filter(|p| p.is_absolute())
            .map(|p| p.join(exe))
            .find(|p| p.is_file())
            .ok_or("FFmpeg is required. Install FFmpeg and FFprobe or set Custom FFmpeg Path.")?;
        Ok(Self {
            probe: installed.with_file_name(probe_exe),
            encode: installed,
        })
    }

    pub async fn inspect(&self, input: &Path) -> Result<Value, String> {
        let path = validate_input(input)?;
        if !self.probe.is_file() {
            return Err("Install FFprobe beside FFmpeg for inspection and merging.".into());
        }
        let args: Vec<&OsStr> = [
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
            "-i",
        ]
        .iter()
        .map(OsStr::new)
        .chain(std::iter::once(path.as_os_str()))
        .collect();
        let result = checked(process(&self.probe, &args, 15).await?, "FFprobe")?;
        serde_json::from_slice(&result)
            .map_err(|err| format!("FFprobe returned invalid JSON: {err}"))
    }
}

fn extension(input: &Path) -> String {
    input
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub fn default_format(input: &Path, prefs: &Value) -> String {
    let ext = extension(input);
    let (key, fallback) = if AUDIO.contains(&ext.as_str()) {
        ("defaultAudioOutputFormat", "mp3")
    } else if VIDEO.contains(&ext.as_str()) {
        ("defaultVideoOutputFormat", "mp4")
    } else {
        ("defaultImageOutputFormat", "jpg")
    };
    let preferred = prefs[key]
        .as_str()
        .unwrap_or(fallback)
        .trim_start_matches('.');
    if OUTPUTS.contains(&preferred) {
        preferred
    } else {
        fallback
    }
    .into()
}

pub fn validate_input(input: &Path) -> Result<PathBuf, String> {
    if !input.is_absolute() || !input.is_file() {
        return Err(format!(
            "Choose an existing absolute media file path: {}",
            input.display()
        ));
    }
    let ext = extension(input);
    if !IMAGE.contains(&ext.as_str())
        && !AUDIO.contains(&ext.as_str())
        && !VIDEO.contains(&ext.as_str())
    {
        return Err(format!("Unsupported media file extension: {ext}"));
    }
    // Keep the native local path. On Windows canonicalize adds a verbatim prefix
    // that some FFmpeg builds do not understand.
    Ok(input.to_path_buf())
}

pub fn time(text: &str) -> Result<Option<f64>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let segments: Vec<_> = text.trim().split(':').collect();
    let parsed = segments
        .iter()
        .enumerate()
        .try_fold(0., |seconds, (i, segment)| {
            let value = segment.parse::<f64>().ok()?;
            let last = i + 1 == segments.len();
            (value.is_finite()
                && value >= 0.
                && (i == 0 || value < 60.)
                && (last || value.fract() == 0.))
                .then_some(seconds * 60. + value)
        });
    match parsed {
        Some(seconds) if segments.len() <= 3 && seconds <= 24. * 3600. => Ok(Some(seconds)),
        _ => Err("Enter a time in seconds, MM:SS, or HH:MM:SS.".into()),
    }
}

fn number<T: std::str::FromStr + PartialOrd + Copy>(
    value: &str,
    min: T,
    max: T,
) -> Result<T, String> {
    value
        .trim()
        .parse::<T>()
        .ok()
        .filter(|n| *n >= min && *n <= max)
        .ok_or_else(|| "Invalid edit parameter.".into())
}

fn add(args: &mut Vec<OsString>, parts: &[&str]) {
    args.extend(parts.iter().map(OsString::from));
}

fn edit_args(args: &mut Vec<OsString>, job: &Job) -> Result<(), String> {
    let parameter = &job.parameter;
    match job.edit.as_str() {
        "" => {}
        "resize" | "crop" => {
            let values: Result<Vec<_>, _> = parameter
                .split(':')
                .enumerate()
                .map(|(i, n)| number(n, if i < 2 { 1 } else { 0 }, 8192))
                .collect();
            let dims = values?;
            let filter = match (job.edit.as_str(), dims.as_slice()) {
                ("resize", [w, h]) => format!("scale={w}:{h}"),
                ("crop", [w, h, x, y]) => format!("crop={w}:{h}:{x}:{y}"),
                _ => return Err("Use width:height for resize or width:height:x:y for crop.".into()),
            };
            add(args, &["-vf", &filter]);
        }
        "speed" => {
            let speed = number(parameter, 0.25_f64, 40.)?;
            if !AUDIO.contains(&job.format.as_str()) {
                add(args, &["-vf", &format!("setpts=PTS/{speed}")]);
            }
            let mut step = speed;
            let mut atempo = Vec::new();
            while step > 2. {
                atempo.push("atempo=2".to_string());
                step /= 2.;
            }
            while step < 0.5 {
                atempo.push("atempo=0.5".to_string());
                step *= 2.;
            }
            atempo.push(format!("atempo={step}"));
            add(args, &["-af", &atempo.join(",")]);
        }
        "fps" => {
            let fps = number(parameter, 1_u32, 120)?;
            add(args, &["-r", &fps.to_string()]);
        }
        "mute" => add(args, &["-an"]),
        "extract" => {
            if !AUDIO.contains(&job.format.as_str()) {
                return Err("Select an audio output format to extract audio.".into());
            }
        }
        "normalize" => {
            let lufs = if parameter.trim().is_empty() {
                -16_f64
            } else {
                number(parameter, -35_f64, -5.)?
            };
            add(args, &["-af", &format!("loudnorm=I={lufs}:TP=-1.5:LRA=11")]);
        }
        "subtitles" => add(args, &["-sn"]),
        _ => return Err("Choose an edit operation.".into()),
    }
    Ok(())
}

async fn merge_args(args: &mut Vec<OsString>, tools: &Tools, job: &Job) -> Result<(), String> {
    let video = !AUDIO.contains(&job.format.as_str());
    let mut audio_present = None;
    let mut dimensions = None;
    for path in &job.inputs {
        let report = tools.inspect(path).await?;
        let streams = report["streams"]
            .as_array()
            .ok_or("An input has no media streams.")?;
        let picture = streams
            .iter()
            .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);
        let audio = streams.iter().any(|s| s["codec_type"] == "audio");
        if video {
            let picture = picture.ok_or("All video merge inputs must contain a video stream.")?;
            let size = (picture["width"].as_u64(), picture["height"].as_u64());
            if size.0.is_none() || size.1.is_none() || dimensions.is_some_and(|first| first != size)
            {
                return Err(
                    "Video merge requires matching frame dimensions. Resize the clips first."
                        .into(),
                );
            }
            dimensions = Some(size);
        } else if !audio || picture.is_some() {
            return Err("Select audio-only inputs for an audio merge.".into());
        }
        if audio_present
            .replace(audio)
            .is_some_and(|first| first != audio)
        {
            return Err("All video merge inputs must have audio, or all must be silent.".into());
        }
    }
    let has_audio = audio_present.unwrap_or(false);
    let mut filters = Vec::new();
    let mut concat_inputs = String::new();
    for i in 0..job.inputs.len() {
        if video {
            filters.push(format!("[{i}:v:0]setpts=PTS-STARTPTS,setsar=1[v{i}]"));
            concat_inputs.push_str(&format!("[v{i}]"));
        }
        if has_audio {
            filters.push(format!("[{i}:a:0]asetpts=PTS-STARTPTS[a{i}]"));
            concat_inputs.push_str(&format!("[a{i}]"));
        }
    }
    let out_video = if video { "[v]" } else { "" };
    let out_audio = if has_audio { "[a]" } else { "" };
    filters.push(format!(
        "{concat_inputs}concat=n={}:v={}:a={}{out_video}{out_audio}",
        job.inputs.len(),
        u8::from(video),
        u8::from(has_audio)
    ));
    add(args, &["-filter_complex", &filters.join(";")]);
    if video {
        add(args, &["-map", "[v]"]);
    }
    if has_audio {
        add(args, &["-map", "[a]"]);
    }
    Ok(())
}

fn safe_stem(input: &Path) -> &str {
    input
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("converted")
}

async fn encode_one(tools: &Tools, job: &Job, inputs: &[PathBuf]) -> Result<PathBuf, String> {
    let first = &inputs[0];
    let folder = job
        .folder
        .as_deref()
        .or_else(|| first.parent())
        .ok_or("Choose an output folder.")?;
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("The output folder must be an existing absolute directory.".into());
    }
    let stem = format!("{}-{}", safe_stem(first), job.suffix);
    let tmp = tempfile::Builder::new()
        .prefix(".tezbar-media-")
        .suffix(&format!(".{}", job.format))
        .tempfile_in(folder)
        .map_err(|err| format!("Could not create output in {}: {err}", folder.display()))?
        .into_temp_path();
    let mut args = Vec::new();
    add(
        &mut args,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-y",
            "-filter_complex_threads",
            "1",
        ],
    );
    for input in inputs {
        add(&mut args, &["-protocol_whitelist", "file", "-i"]);
        args.push(input.as_os_str().to_owned());
    }
    if job.command == "merge" {
        merge_args(&mut args, tools, job).await?;
    }
    if let Some(start) = job.start {
        add(&mut args, &["-ss", &start.to_string()]);
    }
    if let Some(end) = job.end {
        add(
            &mut args,
            &["-t", &(end - job.start.unwrap_or(0.)).to_string()],
        );
    }
    if job.strip {
        add(&mut args, &["-map_metadata", "-1", "-map_chapters", "-1"]);
    }
    edit_args(&mut args, job)?;
    if AUDIO.contains(&job.format.as_str()) && job.edit != "mute" {
        add(&mut args, &["-vn"]);
    }
    if IMAGE.contains(&job.format.as_str()) && job.format != "gif" {
        add(&mut args, &["-frames:v", "1", "-update", "1"]);
    }
    if job.format == "gif" && job.edit.is_empty() {
        let rate = format!("fps={}", job.gif_fps);
        let scale = job
            .gif_width
            .map(|w| format!(",scale={w}:-1"))
            .unwrap_or_default();
        let filter = format!("{rate}{scale},split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse");
        add(&mut args, &["-filter_complex", &filter]);
    }
    match (job.format.as_str(), job.quality) {
        ("jpg", Some(q)) => add(&mut args, &["-q:v", &(31 - q * 29 / 100).to_string()]),
        ("webp", Some(q)) => add(&mut args, &["-quality", &q.to_string()]),
        ("mp3", Some(q)) => add(&mut args, &["-q:a", &(9 - q * 9 / 100).to_string()]),
        _ => {}
    }
    args.push(tmp.as_os_str().to_owned());
    checked(process(&tools.encode, &args, 100).await?, "FFmpeg")?;
    if std::fs::metadata(&tmp).map_err(|e| e.to_string())?.len() == 0 {
        return Err("FFmpeg produced an empty output file.".into());
    }

    let mut tmp = tmp;
    for i in 0..1000 {
        let file = if i == 0 {
            format!("{stem}.{}", job.format)
        } else {
            format!("{stem}-{i}.{}", job.format)
        };
        let output = folder.join(file);
        match tmp.persist_noclobber(&output) {
            Ok(()) => return Ok(output),
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => tmp = err.path,
            Err(err) => {
                return Err(format!(
                    "Could not save {}: {}",
                    output.display(),
                    err.error
                ))
            }
        }
    }
    Err("There are too many conflicting output filenames.".into())
}

pub async fn encode(tools: &Tools, job: &Job) -> Result<Vec<PathBuf>, String> {
    if !OUTPUTS.contains(&job.format.as_str()) {
        return Err("Unsupported output format.".into());
    }
    let inputs: Vec<PathBuf> = job
        .inputs
        .iter()
        .map(|p| validate_input(p))
        .collect::<Result<_, _>>()?;
    if !(1..=12).contains(&inputs.len()) {
        return Err("Select between 1 and 12 media files.".into());
    }
    match job.command.as_str() {
        "merge"
            if inputs.len() >= 2
                && (AUDIO.contains(&job.format.as_str())
                    || VIDEO.contains(&job.format.as_str())) =>
        {
            Ok(vec![encode_one(tools, job, &inputs).await?])
        }
        "merge" => Err("Select at least two inputs and an audio or video output format.".into()),
        "edit" if inputs.len() != 1 => Err("Select one file to edit.".into()),
        "convert" | "edit" => {
            let mut outputs = Vec::new();
            for input in &inputs {
                match encode_one(tools, job, std::slice::from_ref(input)).await {
                    Ok(output) => outputs.push(output),
                    Err(err) if outputs.is_empty() => return Err(err),
                    Err(err) => {
                        return Err(format!(
                            "{err}. Saved {} previous output(s): {}",
                            outputs.len(),
                            outputs
                                .iter()
                                .map(|p| p.display().to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                    }
                }
            }
            Ok(outputs)
        }
        _ => Err("Unknown media job.".into()),
    }
}
