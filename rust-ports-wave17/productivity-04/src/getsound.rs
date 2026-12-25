//! GetSound: focus music that plays on after the command has closed. One track follows the other
//! until it is stopped.
use crate::lease::{self, Lease};
use player::Sound;
use serde_json::Value;
use std::{
    io::Write,
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tempfile::TempPath;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

mod player;

/// The service has tracks with the numbers 0 to 50. A few of them are missing.
const TRACKS: u8 = 51;
const MOST_BYTES: usize = 24 * 1024 * 1024;

static LEASE: Lease = Lease::new("getsound");
static RADIO: Mutex<Radio> = Mutex::new(Radio { on: false, followed: false, now: None });

struct Radio {
    /// Until the user stops it, also while the next track is loading.
    on: bool,
    /// Whether a task waits for the end of the track.
    followed: bool,
    now: Option<Playing>,
}

struct Playing {
    // Dropped first, so that the file is no longer in use when it is deleted.
    sound: Sound,
    track: u8,
    _file: TempPath,
}

fn radio() -> MutexGuard<'static, Radio> {
    RADIO.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn on() -> bool {
    radio().on
}

/// Stops the music. Whether there was any.
pub fn silence() -> bool {
    let mut radio = radio();
    let was = std::mem::take(&mut radio.on);
    radio.now = None;
    was
}

/// A track number, not the one that was played last.
fn pick(last: Option<u8>) -> Result<u8, String> {
    let mut byte = [0u8; 1];
    getrandom::fill(&mut byte).map_err(|_| "The system's random source is not available")?;
    let track = byte[0] % TRACKS;
    Ok(if Some(track) == last { (track + 1) % TRACKS } else { track })
}

fn is_mp3(bytes: &[u8]) -> bool {
    bytes.starts_with(b"ID3") || matches!(bytes, [0xff, second, ..] if second & 0xe0 == 0xe0)
}

/// Loads a random track. Numbers without a file are skipped.
async fn load(ctx: &ExtensionContext) -> Result<(u8, TempPath), String> {
    let last = radio().now.as_ref().map(|playing| playing.track);
    let mut reply = Err("GetSound has no music at the moment. Try again later.".to_owned());
    for _ in 0..6 {
        let track = pick(last)?;
        let address = format!("https://gs-raycast.s3.amazonaws.com/raycast_gs_{track}.mp3");
        let answer = web::Request::get(address).limit(MOST_BYTES).timeout(90).send().await?;
        if !matches!(answer.status, 403 | 404) {
            reply = answer.success().map(|answer| (track, answer.body));
            break;
        }
    }
    let (track, bytes) = reply?;
    if !is_mp3(&bytes) {
        return Err("GetSound sent something that is not music. Try again later.".into());
    }
    let folder = ctx.paths.temp_dir.clone();
    let write = move || {
        let mut file = tempfile::Builder::new().prefix("getsound-").suffix(".mp3").tempfile_in(folder)?;
        file.write_all(&bytes)?;
        Ok::<_, std::io::Error>(file.into_temp_path())
    };
    let written = tokio::task::spawn_blocking(write).await.map_err(|_| "Could not save the track")?;
    Ok((track, written.map_err(|_| "Could not save the track on this computer")?))
}

/// Plays a loaded track in the place of the current one.
fn play((track, file): (u8, TempPath)) -> Result<(), String> {
    radio().now = None;
    let sound = player::start(&file)?;
    radio().now = Some(Playing { sound, track, _file: file });
    Ok(())
}

/// The next track. What is playing now goes on until the new one has arrived.
async fn next() -> CoreResult {
    let start = async {
        let root = lease::root()?;
        play(load(root).await?)?;
        let mut radio = radio();
        radio.on = true;
        if !std::mem::replace(&mut radio.followed, true) {
            root.spawn(follow(root))?;
        }
        Ok(())
    };
    LEASE.during(start, on).await?;
    Ok(ui::hud("Playing focus music"))
}

/// Starts another track whenever one ends. Without a connection it tries for a few minutes.
async fn follow(root: &'static ExtensionContext) {
    let (mut failures, mut pause) = (0, Duration::from_millis(400));
    loop {
        tokio::time::sleep(pause).await;
        let ended = {
            let mut radio = radio();
            if !radio.on || failures > 12 {
                (radio.on, radio.followed, radio.now) = (false, false, None);
                return;
            }
            radio.now.as_mut().is_none_or(|playing| playing.sound.ended())
        };
        if !ended {
            continue;
        }
        let loaded = load(root).await;
        // The user may have stopped it, or skipped to another track, in the meantime.
        if !on() || radio().now.as_mut().is_some_and(|playing| !playing.sound.ended()) {
            continue;
        }
        let failed = loaded.and_then(play).is_err();
        failures = if failed { failures + 1 } else { 0 };
        pause = if failed { Duration::from_secs(15) } else { Duration::from_millis(400) };
    }
}

pub async fn handle(_ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    match command {
        "stop" if silence() => Ok(ui::hud("Music stopped")),
        "stop" => Ok(ui::hud("No music is playing")),
        "play" if on() => Ok(ui::hud("The music is already playing. Skip Track plays another one.")),
        _ => next().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_is_not_repeated() {
        for last in 0..TRACKS {
            let track = pick(Some(last)).unwrap();
            assert!(track != last && track < TRACKS);
        }
        assert!(pick(None).unwrap() < TRACKS);
    }

    #[test]
    fn only_music_is_played() {
        assert!(is_mp3(b"ID3\x04") && is_mp3(&[0xff, 0xfb, 0x90]));
        assert!(!is_mp3(b"<?xml version") && !is_mp3(&[0xff]) && !is_mp3(b""));
    }
}
