//! What sounds. One thread owns the audio device; it gets the whole list of what has to sound and
//! makes it so. Without sounds the device is closed. Everything ends with this process.
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player};
use std::{
    collections::HashMap,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::oneshot;

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: &'static str,
    pub file: PathBuf,
    /// 1 to 100.
    pub loudness: u8,
}

/// Sounds that could not be started, with the reason.
pub type Failed = Vec<(&'static str, String)>;

struct Order(Vec<Track>, oneshot::Sender<Failed>);

const NO_DEVICE: &str = "No sound output was found. Check your speakers or headphones.";

/// Makes exactly these sounds play.
pub async fn arrange(ctx: &ExtensionContext, tracks: Vec<Track>) -> Failed {
    if cfg!(feature = "fixture-network") {
        return pretend(ctx, tracks);
    }
    let everything = |reason: &str| -> Failed { vec![("", reason.to_owned())] };
    let (sender, result) = oneshot::channel();
    if worker().is_none_or(|orders| orders.send(Order(tracks, sender)).is_err()) {
        return everything("The sound output could not be started");
    }
    result.await.unwrap_or_else(|_| everything("The sound output stopped unexpectedly"))
}

/// Tests write down what would sound and never open an audio device.
fn pretend(ctx: &ExtensionContext, tracks: Vec<Track>) -> Failed {
    let bad = |track: &Track| std::fs::read(&track.file).map_or(true, |bytes| bytes.ends_with(b"BROKEN"));
    let (failed, good): (Vec<Track>, Vec<Track>) = tracks.into_iter().partition(bad);
    let good: serde_json::Map<String, serde_json::Value> = good.into_iter().map(|track| (track.id.into(), track.loudness.into())).collect();
    let _ = std::fs::write(ctx.paths.data_dir.join("fixture-audio.json"), serde_json::Value::Object(good).to_string());
    failed.into_iter().map(|track| (track.id, unreadable())).collect()
}

fn unreadable() -> String {
    "The sound file could not be played".into()
}

fn worker() -> Option<&'static mpsc::Sender<Order>> {
    static WORKER: OnceLock<Option<mpsc::Sender<Order>>> = OnceLock::new();
    let start = || {
        let (sender, orders) = mpsc::channel();
        std::thread::Builder::new().name("moodist-audio".into()).spawn(move || work(&orders)).ok()?;
        Some(sender)
    };
    WORKER.get_or_init(start).as_ref()
}

fn work(orders: &mpsc::Receiver<Order>) {
    let (mut output, mut now) = (None::<Output>, Vec::<Track>::new());
    loop {
        match orders.recv_timeout(Duration::from_secs(2)) {
            Ok(Order(tracks, done)) => {
                let failed = play(&mut output, &tracks);
                now = tracks;
                now.retain(|track| !failed.iter().any(|(id, _)| *id == track.id));
                let _ = done.send(failed);
            }
            // The device was unplugged: go on with the next one as soon as there is one.
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !now.is_empty() && output.as_ref().is_none_or(|output| output.lost.load(Ordering::SeqCst)) {
                    output = None;
                    play(&mut output, &now);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

struct Output {
    players: HashMap<&'static str, Player>,
    device: MixerDeviceSink,
    lost: Arc<AtomicBool>,
}

impl Output {
    fn open() -> Option<Self> {
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        let builder = DeviceSinkBuilder::from_default_device().ok()?;
        let mut device = builder.with_error_callback(move |_| flag.store(true, Ordering::SeqCst)).open_stream().ok()?;
        device.log_on_drop(false);
        Some(Self { players: HashMap::new(), device, lost })
    }
}

fn play(output: &mut Option<Output>, tracks: &[Track]) -> Failed {
    if tracks.is_empty() {
        *output = None;
        return vec![];
    }
    if output.is_none() {
        *output = Output::open();
    }
    let Some(output) = output else {
        return tracks.iter().map(|track| (track.id, NO_DEVICE.to_owned())).collect();
    };
    // A player that is dropped falls silent.
    output.players.retain(|id, _| tracks.iter().any(|track| track.id == *id));
    let mut failed = vec![];
    for track in tracks {
        let loudness = f32::from(track.loudness) / 100.0;
        if let Some(player) = output.players.get(track.id) {
            player.set_volume(loudness);
            continue;
        }
        let Some(sound) = endless(&track.file) else {
            failed.push((track.id, unreadable()));
            continue;
        };
        let player = Player::connect_new(output.device.mixer());
        player.set_volume(loudness);
        player.append(sound);
        output.players.insert(track.id, player);
    }
    failed
}

/// The sound again and again.
fn endless(file: &Path) -> Option<impl rodio::Source + Send + 'static> {
    Decoder::new_looped(BufReader::new(File::open(file).ok()?)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_sound_starts_again_at_its_end() {
        let samples: Vec<i16> = (0..800).map(|n| if n < 400 { 8000 } else { -8000 }).collect();
        let data: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        let size = data.len() as u32;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let number = |file: &mut tempfile::NamedTempFile, value: u32| file.write_all(&value.to_le_bytes()).unwrap();
        file.write_all(b"RIFF").unwrap();
        number(&mut file, 36 + size);
        file.write_all(b"WAVEfmt ").unwrap();
        number(&mut file, 16);
        file.write_all(&[1, 0, 1, 0]).unwrap();
        number(&mut file, 8000);
        number(&mut file, 16000);
        file.write_all(&[2, 0, 16, 0]).unwrap();
        file.write_all(b"data").unwrap();
        number(&mut file, size);
        file.write_all(&data).unwrap();
        file.flush().unwrap();
        let heard: Vec<f32> = endless(file.path()).unwrap().take(2000).collect();
        assert_eq!(heard.len(), 2000);
        assert!(heard[10] > 0.1 && heard[500] < -0.1 && heard[810] > 0.1 && heard[1900] > 0.1);
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"<!doctype html>").unwrap();
        assert!(endless(file.path()).is_none() && endless(Path::new("missing.mp3")).is_none());
    }
}
