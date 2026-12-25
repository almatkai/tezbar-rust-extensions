//! What Speech to Text is made of: recording with SoX and transcription by Groq.
use crate::{shared, tools};
use reqwest::multipart::{Form, Part};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};
use tokio::{io::AsyncReadExt, process::Command, sync::Notify, time};

const TRANSCRIPTIONS: &str = "https://api.groq.com/openai/v1/audio/transcriptions";
/// Groq accepts 25 MB. Thirteen minutes of sound are below that.
const LARGEST: usize = 25 * 1000 * 1000;
/// 16,000 samples of two bytes.
pub const SECOND: usize = 32_000;
const LONGEST: usize = 13 * 60 * SECOND;
const SHORTEST: usize = SECOND / 4;
/// Groq refuses longer prompts.
const PROMPT: usize = 896;
const HEADER: usize = 44;

// ---- Recording ----

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Recording,
    Transcribing,
    Done(String),
    Failed(String),
}

/// One recording, from the first sound to its text.
pub struct Take {
    pub finish: Notify,
    phase: Mutex<Phase>,
    sound: Mutex<Vec<u8>>,
    pub file: Mutex<Option<PathBuf>>,
}

fn locked<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|e| e.into_inner())
}

impl Take {
    pub fn new(phase: Phase, file: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self { finish: Notify::new(), phase: Mutex::new(phase), sound: Mutex::default(), file: Mutex::new(file) })
    }

    pub fn phase(&self) -> Phase {
        locked(&self.phase).clone()
    }

    pub fn set(&self, phase: Phase) {
        *locked(&self.phase) = phase;
    }

    pub fn file(&self) -> Option<PathBuf> {
        locked(&self.file).clone()
    }

    pub fn seconds(&self) -> usize {
        locked(&self.sound).len() / SECOND
    }

    /// Loudness of the last half second, from 0 to 20.
    pub fn level(&self) -> usize {
        let sound = locked(&self.sound);
        level(&sound[sound.len().saturating_sub(SECOND / 2) & !1..])
    }

    /// Keeps the recording as a file, once. `None` when there is nothing worth keeping.
    pub fn keep(&self, folder: &Path) -> Result<Option<PathBuf>, String> {
        let mut file = locked(&self.file);
        let sound = locked(&self.sound);
        if file.is_none() && sound.len() >= SHORTEST {
            let path = folder.join(format!("{}.wav", chrono::Local::now().format("recording-%Y-%m-%d-%H-%M-%S-%3f")));
            shared::write(&path, &wav(&sound))?;
            *file = Some(path);
        }
        Ok(file.clone())
    }
}

pub fn recorder() -> Option<PathBuf> {
    let mut folders = tools::folders();
    if cfg!(all(windows, not(feature = "fixture-network"))) {
        // The installer of SoX leaves the PATH alone. Its folder has the version in its name.
        for all in ["ProgramFiles(x86)", "ProgramFiles"].iter().filter_map(std::env::var_os) {
            let inside = std::fs::read_dir(all).into_iter().flatten().flatten().map(|entry| entry.path());
            folders.extend(inside.filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase().starts_with("sox"))));
        }
    }
    tools::find("sox", &folders)
}

/// The default microphone as raw samples on standard output.
fn command(sox: &Path) -> Command {
    let mut command = Command::new(sox);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.args(["-q", "-V1", "--buffer", "2048"]);
    if cfg!(windows) {
        // SoX for Windows does not choose its sound driver by itself.
        command.args(["-t", "waveaudio"]);
    }
    command.args(["-d", "-t", "raw", "-r", "16000", "-c", "1", "-e", "signed-integer", "-b", "16", "-L", "-"]);
    command
}

/// Records until the user stops it, or until the file would be too large for Groq.
pub async fn record(sox: &Path, take: &Take) -> Result<(), String> {
    let mut child = command(sox).spawn().map_err(|_| "Tezbar could not start SoX")?;
    let (Some(mut stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else { return Err("Tezbar could not start SoX".into()) };
    let mut buffer = vec![0; 16 * 1024];
    let mut ended = false;
    loop {
        tokio::select! {
            _ = take.finish.notified() => break,
            read = stdout.read(&mut buffer) => match read {
                Ok(count) if count > 0 => {
                    let mut sound = locked(&take.sound);
                    sound.extend_from_slice(&buffer[..count]);
                    if sound.len() >= LONGEST {
                        break;
                    }
                }
                _ => {
                    ended = true;
                    break;
                }
            },
        }
    }
    if ended && locked(&take.sound).is_empty() {
        let mut said = vec![];
        let _ = time::timeout(Duration::from_secs(1), stderr.take(8192).read_to_end(&mut said)).await;
        let said = String::from_utf8_lossy(&said).into_owned();
        let reason = tools::Output { ok: false, stdout: String::new(), stderr: said }.reason("Check your microphone.");
        return Err(format!("SoX could not record. {reason}"));
    }
    let _ = child.start_kill();
    // What SoX wrote before it ended.
    let mut rest = vec![];
    let _ = time::timeout(Duration::from_millis(300), stdout.take(256 * 1024).read_to_end(&mut rest)).await;
    let mut sound = locked(&take.sound);
    sound.extend_from_slice(&rest);
    let even = sound.len() & !1;
    sound.truncate(even);
    let problem = if sound.len() < SHORTEST {
        "The recording is too short. Speak, then stop it."
    } else if samples(&sound).all(|s| s.unsigned_abs() <= 2) {
        "The recording is silent. Check your microphone, and that Tezbar may use it in the privacy settings of the system."
    } else {
        return Ok(());
    };
    sound.clear();
    Err(problem.into())
}

fn samples(sound: &[u8]) -> impl Iterator<Item = i16> + '_ {
    sound.as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair))
}

/// Each step is 3 decibels.
fn level(sound: &[u8]) -> usize {
    let peak = samples(sound).map(i16::unsigned_abs).max().unwrap_or(0);
    (0..20).take_while(|step| f64::from(peak) >= 32_768.0 * 10_f64.powf(-3.0 * f64::from(20 - step) / 20.0)).count()
}

/// The samples as a WAV file.
pub fn wav(sound: &[u8]) -> Vec<u8> {
    // A recording is at most `LONGEST`, so its size fits.
    let size = u32::try_from(sound.len()).unwrap_or(u32::MAX - 36);
    let mut file = Vec::with_capacity(sound.len() + HEADER);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + size).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    file.extend_from_slice(&16_u32.to_le_bytes());
    // Plain samples, one channel.
    file.extend_from_slice(&1_u16.to_le_bytes());
    file.extend_from_slice(&1_u16.to_le_bytes());
    file.extend_from_slice(&16_000_u32.to_le_bytes());
    file.extend_from_slice(&32_000_u32.to_le_bytes());
    file.extend_from_slice(&2_u16.to_le_bytes());
    file.extend_from_slice(&16_u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&size.to_le_bytes());
    file.extend_from_slice(sound);
    file
}

/// The length in seconds of a file that `wav` made, from its size.
pub fn length(size: u64) -> u64 {
    size.saturating_sub(44) / 32_000
}

// ---- Transcription ----

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Options {
    pub model: String,
    pub language: String,
    pub prompt: String,
}

/// The model as Groq offers it today. Distil Whisper was switched off in August 2025, and Groq
/// names the turbo model as its successor.
pub fn model(chosen: &str) -> &str {
    match chosen {
        "" => "whisper-large-v3",
        "distil-whisper-large-v3-en" => "whisper-large-v3-turbo",
        other => other,
    }
}

/// Instructions, special words and context in one text that Groq accepts.
pub fn prompt(instructions: &str, terms: &str, context: &str) -> String {
    let terms: Vec<&str> = terms.split(',').map(str::trim).filter(|term| !term.is_empty()).collect();
    let mut parts = vec![instructions.trim().to_owned()];
    if !terms.is_empty() {
        parts.push(format!("Names and terms: {}.", terms.join(", ")));
    }
    if !context.trim().is_empty() {
        parts.push(format!("Context: {}", ui::clean_line(context, 4000)));
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" ").chars().take(PROMPT).collect()
}

/// The kinds of sound files that Groq reads.
fn mime(path: &Path) -> Option<&'static str> {
    let ending = path.extension()?.to_string_lossy().to_lowercase();
    Some(match ending.as_str() {
        "wav" => "audio/wav",
        "mp3" | "mpga" | "mpeg" => "audio/mpeg",
        "m4a" | "mp4" => "audio/mp4",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "webm" => "audio/webm",
        _ => return None,
    })
}

pub async fn transcribe(key: &str, path: &Path, options: &Options) -> Result<String, String> {
    let mime = mime(path).ok_or("Groq reads flac, mp3, mp4, m4a, ogg, wav and webm files")?;
    let file = path.to_owned();
    let bytes = shared::blocking(move || {
        let failed = |_| "The sound file could not be read".to_owned();
        let size = std::fs::metadata(&file).map_err(failed)?.len();
        if usize::try_from(size).is_ok_and(|size| size > LARGEST) {
            return Err("The sound file is larger than 25 MB, which Groq does not accept".into());
        }
        std::fs::read(&file).map_err(failed)
    })
    .await?;
    // The name on this computer is nobody's business.
    let name = format!("audio.{}", path.extension().unwrap_or_default().to_string_lossy().to_lowercase());
    let part = Part::bytes(bytes).file_name(name).mime_str(mime).map_err(|_| "The sound file could not be sent")?;
    let mut form = Form::new().part("file", part).text("model", model(&options.model).to_owned()).text("response_format", "json");
    if !matches!(options.language.as_str(), "" | "auto") {
        form = form.text("language", options.language.clone());
    }
    if !options.prompt.is_empty() {
        form = form.text("prompt", options.prompt.clone());
    }
    let reply = Request::post(TRANSCRIPTIONS, Value::Null).bearer(key).body(Body::Multipart(form)).timeout(150).send().await?;
    if reply.status == 401 {
        return Err("Groq did not accept your API key. Check it in the extension settings.".into());
    }
    if matches!(reply.status, 400 | 413) {
        let said = reply.json().map(|body| shared::show(&body["error"]["message"])).unwrap_or_default();
        return Err(if said.is_empty() { "Groq could not use this recording".into() } else { format!("Groq could not use this recording: {}", said.replace(key, "[hidden]")) });
    }
    let text = ui::bounded(ui::text(&reply.success()?.json()?, "text"), 1_000_000).trim().to_owned();
    if text.is_empty() { Err("Groq heard no speech in this recording".into()) } else { Ok(text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_file_has_the_right_header() {
        let file = wav(&[1, 2, 3, 4]);
        assert_eq!((file.len(), &file[..4], &file[8..16], &file[36..40]), (HEADER + 4, b"RIFF".as_slice(), b"WAVEfmt ".as_slice(), b"data".as_slice()));
        assert_eq!((file[4], file[22], &file[24..28], file[34], file[40]), (40, 1, 16_000_u32.to_le_bytes().as_slice(), 16, 4));
        assert_eq!((length(44 + 64_000), length(3)), (2, 0));
    }

    #[test]
    fn loudness_has_a_range() {
        assert_eq!((level(&[]), level(&[0, 0, 9])), (0, 0));
        assert_eq!(level(&i16::MIN.to_le_bytes()), 20);
        assert!((8..18).contains(&level(&3000_i16.to_le_bytes())));
    }

    #[test]
    fn a_recording_is_kept_once() {
        let folder = tempfile::tempdir().unwrap();
        let take = Take::new(Phase::Recording, None);
        assert_eq!(take.keep(folder.path()), Ok(None));
        locked(&take.sound).extend(vec![7; 2 * SECOND]);
        let path = take.keep(folder.path()).unwrap().unwrap();
        assert_eq!(take.keep(folder.path()), Ok(Some(path)));
        assert_eq!((std::fs::read_dir(folder.path()).unwrap().count(), take.seconds()), (1, 2));
    }

    #[test]
    fn the_prompt_has_all_parts_and_a_limit() {
        assert_eq!(prompt(" Be neat. ", "Tezbar, ,Groq ", "a\nb"), "Be neat. Names and terms: Tezbar, Groq. Context: a b");
        assert_eq!(prompt("", " , ", " "), "");
        assert_eq!(prompt("", "", &"я🙂".repeat(2000)).chars().count(), PROMPT);
    }

    #[test]
    fn files_and_models_are_what_groq_offers() {
        assert_eq!(mime(Path::new("a/Речь.MP3")), Some("audio/mpeg"));
        assert_eq!((mime(Path::new("a.txt")), mime(Path::new("a"))), (None, None));
        assert_eq!([model("distil-whisper-large-v3-en"), model(""), model("whisper-large-v3")], ["whisper-large-v3-turbo", "whisper-large-v3", "whisper-large-v3"]);
    }
}
