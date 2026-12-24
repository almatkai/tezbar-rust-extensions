//! Recording with SoX and transcription with whisper.cpp. Both are programs the user installed.
//! SoX hands over raw samples, so a recording is only in memory until whisper reads it from a
//! temporary folder that is deleted right after.
use crate::{
    kit,
    task::{Fault, Run},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::{io::AsyncReadExt, process::Command, sync::Notify, time};

/// 16,000 samples of two bytes.
const SECOND: usize = 32_000;
const LONGEST: usize = 30 * 60 * SECOND;
const SHORTEST: usize = SECOND / 4;

/// One recording. It is kept until the next one, so that a failed transcription can be repeated.
#[derive(Default)]
pub struct Take {
    pub finish: Notify,
    sound: Mutex<Vec<u8>>,
}

impl Take {
    fn sound(&self) -> MutexGuard<'_, Vec<u8>> {
        self.sound.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_empty(&self) -> bool {
        self.sound().is_empty()
    }
}

fn takes() -> MutexGuard<'static, HashMap<String, Arc<Take>>> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Take>>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

pub fn take(payload: &Value) -> Option<Arc<Take>> {
    takes().get(ui::text(payload, "sessionId")).cloned()
}

pub fn new_take(payload: &Value) -> Arc<Take> {
    let take = Arc::new(Take::default());
    takes().insert(ui::text(payload, "sessionId").to_owned(), take.clone());
    take
}

pub fn forget(payload: &Value) {
    takes().remove(ui::text(payload, "sessionId"));
}

/// The program at the path in the settings. The preset path fits only some Macs, so while it is
/// unchanged the usual places are searched as well.
pub fn program(configured: &str, preset: &str, name: &str) -> Option<PathBuf> {
    let path = home(configured);
    if path.is_absolute() && path.is_file() {
        return Some(path);
    }
    if !configured.is_empty() && configured != preset && configured != name {
        return None;
    }
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH").map(|all| std::env::split_paths(&all).collect()).unwrap_or_default();
    if cfg!(target_os = "macos") {
        folders.extend(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"].map(PathBuf::from));
    }
    let names = if cfg!(windows) { vec![format!("{name}.exe"), format!("{name}.cmd")] } else { vec![name.to_owned()] };
    let places = folders.iter().filter(|f| f.is_absolute()).flat_map(|folder| names.iter().map(move |n| folder.join(n)));
    places.into_iter().find(|p| p.is_file())
}

/// A path with `~` for the home folder.
pub fn home(path: &str) -> PathBuf {
    match path.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])) {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(path),
    }
}

fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

/// The default microphone as raw samples on standard output.
fn recorder(sox: &Path) -> Command {
    let mut command = command(sox);
    command.args(["-q", "-V1", "--buffer", "2048"]);
    if cfg!(windows) {
        // SoX for Windows does not choose its sound driver by itself.
        command.args(["-t", "waveaudio"]);
    }
    command.args(["-d", "-t", "raw", "-r", "16000", "-c", "1", "-e", "signed-integer", "-b", "16", "-L", "-"]);
    command
}

/// Records until the user stops it, or for half an hour.
pub async fn record(ctx: &ExtensionContext, run: &Run, take: &Take, sox: &Path) -> Result<(), Fault> {
    let mut child = recorder(sox).spawn().map_err(|_| "Tezbar could not start SoX. Check its path in the extension settings.")?;
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else { return Err("Tezbar could not start SoX.".into()) };
    let mut buffer = vec![0; 16 * 1024];
    let mut tick = time::interval(Duration::from_millis(400));
    let (mut ticks, mut drawn, mut ended) = (0, 0, false);
    loop {
        tokio::select! {
            _ = take.finish.notified() => break,
            read = stdout.read(&mut buffer) => match read {
                Ok(count) if count > 0 => {
                    let mut sound = take.sound();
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
            _ = tick.tick() => {
                ticks += 1;
                let (seconds, level) = {
                    let sound = take.sound();
                    let level = level(&sound[drawn..]);
                    drawn = sound.len();
                    (sound.len() / SECOND, level)
                };
                run.add("seconds", seconds);
                run.add("level", level);
                run.add("waited", ticks > 8);
                let _ = ctx.invalidate();
            }
        }
    }
    if ended && take.is_empty() {
        let mut said = vec![];
        let _ = time::timeout(Duration::from_secs(1), (&mut stderr).take(8192).read_to_end(&mut said)).await;
        return Err(format!("SoX could not record. {}", last_line(&said)).trim().into());
    }
    let _ = child.start_kill();
    // What SoX wrote before it ended.
    let mut rest = vec![];
    let _ = time::timeout(Duration::from_millis(300), (&mut stdout).take(256 * 1024).read_to_end(&mut rest)).await;
    let mut sound = take.sound();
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

/// Loudness from 0 to 20. Each step is 3 decibels.
fn level(sound: &[u8]) -> usize {
    let peak = samples(sound).map(i16::unsigned_abs).max().unwrap_or(0);
    let steps = (0..20).take_while(|step| f64::from(peak) >= 32_768.0 * 10_f64.powf(-3.0 * f64::from(20 - step) / 20.0));
    steps.count()
}

/// The samples as a WAV file.
fn wav(sound: &[u8]) -> Vec<u8> {
    // A recording is at most half an hour, so its size fits.
    let size = u32::try_from(sound.len()).unwrap_or(u32::MAX - 36);
    let mut file = Vec::with_capacity(sound.len() + 44);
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

pub async fn transcribe(ctx: &ExtensionContext, take: &Take, whisper: &Path, model: &Path) -> Result<String, Fault> {
    let failed = |_| Fault::from("Tezbar could not save the recording for whisper.");
    let folder = tempfile::Builder::new().prefix("dictation-").tempdir_in(&ctx.paths.temp_dir).map_err(failed)?;
    let file = folder.path().join("speech.wav");
    let bytes = wav(&take.sound());
    tokio::fs::write(&file, bytes).await.map_err(failed)?;
    let mut command = command(whisper);
    command.arg("-m").arg(model).arg("-f").arg(&file).args(["-l", "auto", "-nt", "-np"]);
    let output = time::timeout(Duration::from_secs(30 * 60), command.output()).await;
    let output = output.map_err(|_| "whisper-cli took too long. Try a smaller model.")?;
    let output = output.map_err(|_| "Tezbar could not start whisper-cli. Check its path in the extension settings.")?;
    if !output.status.success() {
        return Err(format!("whisper-cli failed. {}", last_line(&output.stderr)).trim().into());
    }
    let text = spoken(&String::from_utf8_lossy(&output.stdout));
    if text.is_empty() { Err("No speech was heard in the recording.".into()) } else { Ok(text) }
}

/// The text without the marks for silence.
fn spoken(output: &str) -> String {
    let text = ["[BLANK_AUDIO]", "[PAUSE]"].iter().fold(output.to_owned(), |text, mark| text.replace(mark, " "));
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    kit::clip(&lines.join(" "), kit::MAX_TEXT)
}

/// What a program said last, for an error message.
fn last_line(said: &[u8]) -> String {
    let said = String::from_utf8_lossy(said);
    ui::clean_line(said.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or_default(), 300)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_file_has_the_right_header() {
        let file = wav(&[1, 2, 3, 4]);
        assert_eq!((file.len(), &file[..4], &file[8..16], &file[36..40]), (48, b"RIFF".as_slice(), b"WAVEfmt ".as_slice(), b"data".as_slice()));
        assert_eq!((file[4], file[22], &file[24..28], file[34], file[40]), (40, 1, 16_000_u32.to_le_bytes().as_slice(), 16, 4));
    }

    #[test]
    fn loudness_has_a_range() {
        assert_eq!((level(&[]), level(&[0, 0, 9])), (0, 0));
        assert_eq!(level(&i16::MIN.to_le_bytes()), 20);
        let half = level(&3000_i16.to_le_bytes());
        assert!((8..18).contains(&half), "{half}");
    }

    #[test]
    fn silence_is_no_text() {
        assert_eq!(spoken("\n [BLANK_AUDIO]\n"), "");
        assert_eq!(spoken(" Привет, мир.\n  How are you?\n"), "Привет, мир. How are you?");
        assert_eq!(last_line(b"one\ntwo \n\n"), "two");
    }

    #[test]
    fn only_the_preset_path_is_searched_for() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path().join("my sox");
        std::fs::write(&own, "").unwrap();
        assert_eq!(program(&own.to_string_lossy(), "/preset", "sox"), Some(own.clone()));
        assert_eq!(program(&folder.path().join("gone").to_string_lossy(), "/preset", "sox"), None);
        assert_eq!(program("", "/preset", "no-such-program-here"), None);
        assert!(home("~/a").ends_with("a") && home("~/a") != PathBuf::from("~/a"));
        assert_eq!(home("~b"), PathBuf::from("~b"));
    }
}
