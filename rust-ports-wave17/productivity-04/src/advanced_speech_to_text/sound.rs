//! Recording with SoX, a program the user installed, and the folder with the recordings.
use crate::{
    kit, programs,
    task::{Fault, Run},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::{io::AsyncReadExt, process::Command, sync::Notify, time};

/// 16,000 samples of two bytes.
const SECOND: usize = 32_000;
/// OpenAI takes files of up to 25 MB.
pub const LONGEST: usize = 13 * 60 * SECOND;
const SHORTEST: usize = SECOND / 4;
const HEADER: usize = 44;
/// How long recordings are kept.
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// The recording that is running. `mode` is what its text is for, chosen when it is stopped.
#[derive(Default)]
pub struct Take {
    finish: Notify,
    mode: Mutex<String>,
}

impl Take {
    pub fn finish(&self, mode: &str) {
        mode.clone_into(&mut self.mode.lock().unwrap_or_else(|e| e.into_inner()));
        self.finish.notify_one();
    }

    pub fn mode(&self) -> String {
        self.mode.lock().unwrap_or_else(|e| e.into_inner()).clone()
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

/// The default microphone as raw samples on standard output.
fn recorder(sox: &Path) -> Command {
    let mut command = programs::command(sox);
    command.args(["-q", "-V1", "--buffer", "2048"]);
    if cfg!(windows) {
        // SoX for Windows does not choose its sound driver by itself.
        command.args(["-t", "waveaudio"]);
    }
    command.args(["-d", "-t", "raw", "-r", "16000", "-c", "1", "-e", "signed-integer", "-b", "16", "-L", "-"]);
    command
}

/// Records until the user stops it, or until the recording is as long as OpenAI allows. It is
/// only in memory until then, so a recording that is cancelled leaves nothing behind.
pub async fn record(ctx: &ExtensionContext, run: &Run, take: &Take, sox: &Path) -> Result<Vec<u8>, Fault> {
    let mut child = recorder(sox).spawn().map_err(|_| "Tezbar could not start SoX.")?;
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else { return Err("Tezbar could not start SoX.".into()) };
    let (mut sound, mut buffer) = (vec![], vec![0; 16 * 1024]);
    let mut tick = time::interval(Duration::from_millis(400));
    let (mut ticks, mut drawn, mut ended) = (0, 0, false);
    loop {
        tokio::select! {
            _ = take.finish.notified() => break,
            read = stdout.read(&mut buffer) => match read {
                Ok(count) if count > 0 => {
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
                run.add("seconds", sound.len() / SECOND);
                run.add("level", level(&sound[drawn..]));
                run.add("waited", ticks > 8);
                drawn = sound.len();
                let _ = ctx.invalidate();
            }
        }
    }
    if ended && sound.is_empty() {
        let mut said = vec![];
        let _ = time::timeout(Duration::from_secs(1), (&mut stderr).take(8192).read_to_end(&mut said)).await;
        return Err(format!("SoX could not record. {}", last_line(&said)).trim().into());
    }
    let _ = child.start_kill();
    // What SoX wrote before it ended.
    let mut rest = vec![];
    let _ = time::timeout(Duration::from_millis(300), (&mut stdout).take(256 * 1024).read_to_end(&mut rest)).await;
    sound.extend_from_slice(&rest);
    sound.truncate(sound.len() & !1);
    if sound.len() < SHORTEST {
        return Err("The recording is too short. Speak, then stop it.".into());
    }
    if samples(&sound).all(|sample| sample.unsigned_abs() <= 2) {
        return Err("The recording is silent. Check your microphone, and that Tezbar may use it in the privacy settings of the system.".into());
    }
    Ok(sound)
}

fn samples(sound: &[u8]) -> impl Iterator<Item = i16> + '_ {
    sound.as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair))
}

/// Loudness from 0 to 10. Each step is 6 decibels.
fn level(sound: &[u8]) -> usize {
    let peak = samples(sound).map(i16::unsigned_abs).max().unwrap_or(0);
    (0..10).take_while(|step| f64::from(peak) >= 32_768.0 / 2_f64.powi(10 - step)).count()
}

/// The samples as a WAV file.
fn wav(sound: &[u8]) -> Vec<u8> {
    // `LONGEST` keeps the size far below the limit of the format.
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

/// What a program said last, for an error message.
fn last_line(said: &[u8]) -> String {
    let said = String::from_utf8_lossy(said);
    ui::clean_line(said.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default(), 300)
}

// ---- The folder with the recordings ----

pub struct Recording {
    pub name: String,
    pub size: u64,
    /// Milliseconds since 1970.
    pub made: i64,
}

impl Recording {
    pub fn seconds(&self) -> u64 {
        self.size.saturating_sub(HEADER as u64) / SECOND as u64
    }
}

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("recordings")
}

/// Whether this is a name that `save` gives.
fn own(name: &str) -> bool {
    let stem = name.strip_prefix("recording-").and_then(|rest| rest.strip_suffix(".wav"));
    stem.is_some_and(|stem| !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
}

/// Writes a recording and says what its file is called.
pub async fn save(ctx: &ExtensionContext, sound: &[u8]) -> Result<String, Fault> {
    let (folder, bytes) = (folder(ctx), wav(sound));
    let name = format!("recording-{}.wav", chrono::Local::now().format("%Y-%m-%d-%H-%M-%S-%3f"));
    let path = folder.join(&name);
    let write = move || fs::create_dir_all(&folder).and_then(|()| fs::write(path, bytes)).map_err(|_| "The recording could not be saved".to_owned());
    kit::blocking(write).await?;
    Ok(name)
}

pub async fn load(ctx: &ExtensionContext, name: &str) -> Result<Vec<u8>, Fault> {
    if !own(name) {
        return Err("This is not a recording".into());
    }
    tokio::fs::read(folder(ctx).join(name)).await.map_err(|_| "This recording no longer exists".into())
}

/// All recordings, the newest first. Those that are too old are deleted.
pub async fn recordings(ctx: &ExtensionContext) -> Result<Vec<Recording>, String> {
    let folder = folder(ctx);
    kit::blocking(move || Ok(read_folder(&folder, SystemTime::now()))).await
}

fn read_folder(folder: &Path, now: SystemTime) -> Vec<Recording> {
    let mut all = vec![];
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(about) = entry.metadata().ok().filter(|about| about.is_file() && own(&name)) else { continue };
        let made = about.modified().unwrap_or(now);
        if now.duration_since(made).is_ok_and(|age| age > KEPT) {
            let _ = fs::remove_file(entry.path());
            continue;
        }
        let millis = made.duration_since(UNIX_EPOCH).map_or(0, |time| i64::try_from(time.as_millis()).unwrap_or(0));
        all.push(Recording { name, size: about.len(), made: millis });
    }
    all.sort_by(|a, b| b.name.cmp(&a.name));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_file_has_the_right_header() {
        let file = wav(&[1, 2, 3, 4]);
        assert_eq!((file.len(), &file[..4], &file[8..16], &file[36..40]), (HEADER + 4, b"RIFF".as_slice(), b"WAVEfmt ".as_slice(), b"data".as_slice()));
        assert_eq!((file[4], file[22], &file[24..28], file[34], file[40]), (40, 1, 16_000_u32.to_le_bytes().as_slice(), 16, 4));
        assert!(LONGEST + HEADER < 25_000_000);
    }

    #[test]
    fn loudness_has_a_range() {
        assert_eq!((level(&[]), level(&[0, 0, 9])), (0, 0));
        assert_eq!(level(&i16::MIN.to_le_bytes()), 10);
        assert!((4..9).contains(&level(&3000_i16.to_le_bytes())));
        assert_eq!(last_line("one\nдва \n\n".as_bytes()), "два");
    }

    #[test]
    fn only_own_old_recordings_are_deleted() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["recording-2026-01-02.wav", "recording-2026-01-03.wav", "music.wav", "recording-.wav", "recording-x.wav"] {
            fs::write(folder.path().join(name), vec![0; HEADER + 2 * SECOND]).unwrap();
        }
        let now = SystemTime::now();
        let found = read_folder(folder.path(), now);
        assert_eq!((found.len(), found[0].name.as_str(), found[0].seconds()), (2, "recording-2026-01-03.wav", 2));
        assert!(read_folder(folder.path(), now + KEPT * 2).is_empty());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
        assert!(read_folder(&folder.path().join("none"), now).is_empty());
        assert!(!own("recording-../../a.wav") && !own("recording-1.mp3"));
    }
}
