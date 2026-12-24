//! Metronome: steady clicks at a chosen tempo, with an accent on the first of every group.
//!
//! The clicks are written into short sound files, about a minute each, so their rhythm does not
//! depend on how busy the computer is.
use crate::kit;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock, Mutex,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::{sync::watch, time::Instant};

const RATE: f64 = 22_050.0;
/// Seconds until a click has faded.
const CLICK: f64 = 0.03;
const ACCENT_HZ: f64 = 1500.0;
const NORMAL_HZ: f64 = 1000.0;
/// Seconds of clicks in one file.
const PART: f64 = 60.0;
/// Groups up to this size are drawn as dots.
const DOTS: u64 = 16;

/// The id of the metronome that may be heard; 0 for none. Only one sounds at a time.
static CURRENT: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);
/// Why the last metronome fell silent by itself.
static PROBLEM: Mutex<String> = Mutex::new(String::new());

fn problem(text: Option<String>) -> String {
    let mut problem = PROBLEM.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(text) = text {
        *problem = text;
    }
    problem.clone()
}

/// Ends that metronome. False if it is not the one that sounds.
fn end(id: u64) -> bool {
    CURRENT.send_if_modified(|current| {
        let own = *current == id && id != 0;
        if own {
            *current = 0;
        }
        own
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Tempo {
    bpm: f64,
    group: u64,
}

impl Tempo {
    fn read(arguments: &Value) -> Result<Self, String> {
        let text = |key: &str| match &arguments[key] {
            Value::Number(number) => number.to_string(),
            other => other.as_str().unwrap_or_default().trim().replace(',', "."),
        };
        let bpm = text("bpm").parse().ok().filter(|bpm| (1.0..500.0).contains(bpm));
        let group = match text("group") {
            empty if empty.is_empty() => Some(1),
            group => group.parse().ok().filter(|group| (1..500).contains(group)),
        };
        Ok(Self {
            bpm: bpm.ok_or("The BPM has to be a number from 1 to 499")?,
            group: group.ok_or("The accents have to be a whole number from 1 to 499")?,
        })
    }

    /// Seconds from one click to the next.
    fn interval(self) -> f64 {
        60.0 / self.bpm
    }

    /// Clicks in one file.
    fn beats(self) -> u64 {
        (PART / self.interval()).ceil() as u64
    }
}

/// A WAV file with the clicks from `first` on. It ends with the last click, not with silence.
fn render(tempo: Tempo, first: u64) -> Vec<u8> {
    let beats = tempo.beats();
    let click = (CLICK * RATE) as usize;
    let start = |beat: u64| (beat as f64 * tempo.interval() * RATE).round() as usize;
    let mut samples = vec![0i16; start(beats - 1) + click];
    for beat in 0..beats {
        let pitch = if (first + beat).is_multiple_of(tempo.group) { ACCENT_HZ } else { NORMAL_HZ };
        for (index, sample) in samples.iter_mut().skip(start(beat)).take(click).enumerate() {
            let time = index as f64 / RATE;
            let wave = (std::f64::consts::TAU * pitch * time).sin() * (-time * 150.0).exp();
            *sample = (wave * 0.7 * f64::from(i16::MAX)) as i16;
        }
    }
    let size = samples.len() as u32 * 2;
    let mut file = Vec::with_capacity(size as usize + 44);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(size + 36).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    file.extend_from_slice(&16u32.to_le_bytes());
    // Uncompressed, one channel.
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&(RATE as u32).to_le_bytes());
    file.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    file.extend_from_slice(&2u16.to_le_bytes());
    file.extend_from_slice(&16u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&size.to_le_bytes());
    file.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    file
}

/// Test builds never make a sound. They note what would have been played.
#[cfg(feature = "fixture-network")]
mod speaker {
    use std::{io::Write, path::Path};

    pub type Sound = ();

    fn note(line: &str) -> Result<(), String> {
        let path = std::env::var_os("TEZBAR_PORT_SOUNDS").ok_or("Test builds make no sound")?;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path);
        file.and_then(|mut file| writeln!(file, "{line}")).map_err(|error| error.to_string())
    }

    pub fn play(path: &Path) -> Result<Sound, String> {
        let size = std::fs::metadata(path).map_err(|error| error.to_string())?.len();
        note(&format!("play {size}"))
    }

    pub fn silence() {
        let _ = note("stop");
    }
}

#[cfg(all(windows, not(feature = "fixture-network")))]
mod speaker {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path, ptr::null_mut};

    pub type Sound = ();

    const SND_ASYNC: u32 = 0x1;
    const SND_NODEFAULT: u32 = 0x2;
    const SND_FILENAME: u32 = 0x2_0000;

    #[link(name = "winmm")]
    extern "system" {
        fn PlaySoundW(name: *const u16, module: *mut c_void, flags: u32) -> i32;
    }

    /// Replaces the file that is playing.
    pub fn play(path: &Path) -> Result<Sound, String> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `name` ends with a zero and outlives the call; no module is used.
        let started = unsafe { PlaySoundW(name.as_ptr(), null_mut(), SND_ASYNC | SND_NODEFAULT | SND_FILENAME) };
        if started == 0 {
            return Err("Windows could not play the clicks. Check that a sound output is connected.".into());
        }
        Ok(())
    }

    pub fn silence() {
        // SAFETY: no name stops the sound this process started.
        unsafe { PlaySoundW(std::ptr::null(), null_mut(), 0) };
    }
}

#[cfg(all(not(windows), not(feature = "fixture-network")))]
mod speaker {
    use std::path::Path;
    use tokio::process::{Child, Command};

    /// Stops when it is dropped.
    pub type Sound = Child;

    pub fn play(path: &Path) -> Result<Sound, String> {
        let mut command = Command::new("/usr/bin/afplay");
        command.arg(path).kill_on_drop(true);
        command.spawn().map_err(|_| "The clicks could not be played".into())
    }

    pub fn silence() {}
}

/// Owns the sound of one metronome. However its task ends, the sound ends with it.
struct Player {
    id: u64,
    files: [PathBuf; 2],
    sound: Option<speaker::Sound>,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.sound = None;
        // A newer metronome has already replaced the sound of this one.
        if end(self.id) {
            speaker::silence();
        }
        for file in &self.files {
            let _ = std::fs::remove_file(file);
        }
    }
}

async fn play(folder: PathBuf, id: u64, tempo: Tempo) -> Result<(), String> {
    let mut current = CURRENT.subscribe();
    let files = ["a", "b"].map(|part| folder.join(format!("metronome-{}-{id}-{part}.wav", std::process::id())));
    let mut player = Player { id, files, sound: None };
    let mut begin = None;
    for part in 0u64.. {
        let first = part * tempo.beats();
        let file = &player.files[(part % 2) as usize];
        let sound = tokio::task::spawn_blocking(move || render(tempo, first)).await.map_err(|error| error.to_string())?;
        tokio::fs::write(file, sound).await.map_err(|_| "The clicks could not be written to the temporary folder")?;
        let due = *begin.get_or_insert_with(Instant::now) + Duration::from_secs_f64(first as f64 * tempo.interval());
        tokio::select! {
            () = tokio::time::sleep_until(due) => {}
            _ = current.wait_for(|current| *current != id) => break,
        }
        if *current.borrow() != id {
            break;
        }
        player.sound = Some(speaker::play(file)?);
    }
    Ok(())
}

/// Starts the clicks and gives the id of this metronome.
fn start(ctx: &ExtensionContext, tempo: Tempo) -> Result<u64, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    problem(Some(String::new()));
    CURRENT.send_replace(id);
    let (context, folder) = (ctx.clone(), ctx.paths.temp_dir.clone());
    ctx.spawn(async move {
        if let Err(error) = play(folder, id, tempo).await {
            problem(Some(error));
            let _ = context.invalidate();
        }
    })?;
    Ok(id)
}

fn stop(id: u64) {
    if end(id) {
        speaker::silence();
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn screen(state: &mut Value, tempo: Tempo) -> Value {
    let running = state["id"].as_u64().is_some_and(|id| id == *CURRENT.borrow() && id != 0);
    let Tempo { bpm, group } = tempo;
    let mut view = View::default();
    let mut text = format!("# {bpm} BPM\n\n");
    let error = problem(None);
    if running {
        let elapsed = (now() - state["startedAt"].as_i64().unwrap_or_default()).max(0) as f64 / 1000.0;
        let clicks = (elapsed / tempo.interval()) as u64 + 1;
        if (2..=DOTS).contains(&group) {
            let place = (clicks - 1) % group;
            let dots: Vec<&str> = (0..group).map(|dot| if dot == place { "●" } else { "○" }).collect();
            text.push_str(&format!("## {}\n\n", dots.join(" ")));
        }
        text.push_str(&format!("**{clicks}** {}\n\n", if clicks == 1 { "click" } else { "clicks" }));
    } else if !error.is_empty() {
        text.push_str(&format!("**Stopped.** {}\n\n", ui::escape_markdown(&error)));
    } else {
        text.push_str("**Paused**\n\n");
    }
    text.push_str(&match group {
        1 => "Every click sounds the same.".into(),
        _ => format!("The first of every {group} clicks is accented."),
    });
    let (title, verb) = if running { ("Pause", "pause") } else { ("Play", "play") };
    let action = kit::fixed(&mut view, title, verb, Value::Null);
    state["running"] = json!(running);
    state["problem"] = json!(error);
    view.finish(state, "Metronome", ui::node("Detail", json!({"markdown": text, "actionIds": [action]}), vec![]))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let tempo = Tempo::read(&payload["argumentValues"])?;
    match op {
        "extension:run-command" => {
            state["id"] = json!(start(ctx, tempo)?);
            state["startedAt"] = json!(now());
        }
        "extension:invoke-action" => match ui::route(state, payload).unwrap_or_default().0.as_str() {
            "pause" => stop(state["id"].as_u64().unwrap_or_default()),
            "play" => {
                state["id"] = json!(start(ctx, tempo)?);
                state["startedAt"] = json!(now());
            }
            _ => {}
        },
        "extension:refresh-session" => {
            // Nothing moves while the metronome is paused.
            if state["running"] == false && state["problem"] == problem(None) {
                return Ok(sdk::unchanged());
            }
        }
        "extension:dispose-session" => {
            stop(state["id"].as_u64().unwrap_or_default());
            return Ok(sdk::unchanged());
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(screen(state, tempo))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempo(bpm: &str, group: &str) -> Result<Tempo, String> {
        Tempo::read(&json!({"bpm": bpm, "group": group}))
    }

    #[test]
    fn the_tempo_has_limits() {
        assert_eq!(tempo("120", ""), Ok(Tempo { bpm: 120.0, group: 1 }));
        assert_eq!(tempo(" 92,5 ", "4"), Ok(Tempo { bpm: 92.5, group: 4 }));
        for (bpm, group) in [("", ""), ("0", ""), ("500", ""), ("-5", ""), ("NaN", ""), ("inf", ""), ("сто", ""), ("60", "0"), ("60", "2.5"), ("60", "500")] {
            assert!(tempo(bpm, group).is_err(), "{bpm} {group}");
        }
    }

    /// Start and pitch of each click in the file.
    fn clicks(file: &[u8]) -> Vec<(usize, bool)> {
        let samples: Vec<i16> = file[44..].chunks(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect();
        let click = (CLICK * RATE) as usize;
        let (mut found, mut at) = (vec![], 0);
        while at < samples.len() {
            if samples[at] == 0 {
                at += 1;
                continue;
            }
            let part = &samples[at..(at + 200).min(samples.len())];
            let crossings = part.windows(2).filter(|pair| (pair[0] >= 0) != (pair[1] >= 0)).count();
            // 200 samples hold nine periods at 1000 Hz and almost fourteen at 1500 Hz.
            found.push((at, crossings > 22));
            at += click;
        }
        found
    }

    #[test]
    fn clicks_are_evenly_spaced_with_accents() {
        let tempo = tempo("120", "4").unwrap();
        let file = render(tempo, 0);
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(file.len(), 44 + 2 * (119 * 11_025 + 661));
        let found = clicks(&file);
        assert_eq!(found.len(), 120);
        for (beat, (at, accent)) in found.iter().enumerate() {
            // The first sample of a wave is zero.
            assert_eq!((*at, *accent), (beat * 11_025 + 1, beat % 4 == 0), "{beat}");
        }
    }

    #[test]
    fn the_next_file_continues_the_group() {
        let tempo = tempo("100", "7").unwrap();
        assert_eq!(tempo.beats(), 100);
        let accents = |first| clicks(&render(tempo, first)).iter().position(|(_, accent)| *accent);
        // 100 clicks are 14 groups of 7 and 2 more, so the next accent is 5 clicks away.
        assert_eq!((accents(0), accents(100)), (Some(0), Some(5)));
    }

    #[test]
    fn slow_and_fast_tempos_stay_small() {
        for (bpm, beats) in [("1", 1), ("0.99", 0), ("499", 499), ("1.5", 2)] {
            let Ok(tempo) = tempo(bpm, "1") else {
                assert_eq!(beats, 0);
                continue;
            };
            assert_eq!(tempo.beats(), beats, "{bpm}");
            assert!(render(tempo, 0).len() < 3_000_000);
        }
    }
}
