//! Spoken audio as plain samples: reading it, changing its pace, and playing it.
//! Only one sound plays at a time, and it plays on when the screen that started it closes.
use std::{
    io::Write,
    path::Path,
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tempfile::TempPath;

/// One channel of 16-bit samples.
#[derive(Debug, PartialEq)]
pub struct Audio {
    pub rate: u32,
    pub samples: Vec<i16>,
}

const RATES: std::ops::RangeInclusive<u32> = 8_000..=48_000;

fn samples(bytes: &[u8]) -> Vec<i16> {
    bytes.as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect()
}

impl Audio {
    pub fn length(&self) -> Duration {
        Duration::from_secs_f64(self.samples.len() as f64 / f64::from(self.rate))
    }

    /// Bare samples, as a service sends them.
    pub fn raw(rate: u32, bytes: &[u8]) -> Option<Self> {
        let samples = samples(bytes);
        (RATES.contains(&rate) && !samples.is_empty()).then_some(Self { rate, samples })
    }

    /// The sound in a WAV file. A service that sends the file while it is made cannot know its
    /// size, so the sizes in the header may be larger than the file.
    pub fn wav(bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes.strip_prefix(b"RIFF")?.get(4..)?.strip_prefix(b"WAVE")?;
        let mut format = None;
        loop {
            let (name, size) = (rest.get(..4)?, rest.get(4..8)?);
            let size = usize::try_from(u32::from_le_bytes(size.try_into().ok()?)).ok()?;
            let body = &rest[8..];
            if name == b"data" {
                return Self::raw(format?, &body[..size.min(body.len())]);
            }
            if name == b"fmt " {
                let word = |at: usize| Some(u16::from_le_bytes(body.get(at..at + 2)?.try_into().ok()?));
                // Uncompressed, one channel, 16 bits.
                if (word(0)?, word(2)?, word(14)?) != (1, 1, 16) {
                    return None;
                }
                format = Some(u32::from_le_bytes(body.get(4..8)?.try_into().ok()?));
            }
            // Parts of an odd size are padded.
            rest = body.get(size.checked_add(size % 2)?..)?;
        }
    }

    fn file(&self) -> Result<Vec<u8>, String> {
        let size = u32::try_from(self.samples.len() * 2).ok().filter(|n| *n < u32::MAX - 36).ok_or("This part of the text is too long to play")?;
        let mut file = Vec::with_capacity(self.samples.len() * 2 + 44);
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(size + 36).to_le_bytes());
        file.extend_from_slice(b"WAVEfmt ");
        file.extend_from_slice(&16u32.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&self.rate.to_le_bytes());
        file.extend_from_slice(&(self.rate * 2).to_le_bytes());
        file.extend_from_slice(&2u16.to_le_bytes());
        file.extend_from_slice(&16u16.to_le_bytes());
        file.extend_from_slice(b"data");
        file.extend_from_slice(&size.to_le_bytes());
        file.extend(self.samples.iter().flat_map(|sample| sample.to_le_bytes()));
        Ok(file)
    }

    /// The same voice, faster or slower. Overlapping pieces of the sound are put closer together or
    /// further apart; each is moved a little to where its wave continues the one before, so the
    /// pitch stays (the "WSOLA" method).
    pub fn paced(self, speed: f64) -> Self {
        let speed = speed.clamp(0.25, 4.0);
        // 20 ms from one piece to the next, moved by at most 10 ms.
        let step = usize::try_from(self.rate / 50).unwrap_or(480);
        let reach = step / 2;
        if (speed - 1.0).abs() < 0.01 || self.samples.len() < step * 4 {
            return self;
        }
        let input = &self.samples;
        let last = input.len() - 2 * step;
        let mut out: Vec<i16> = input[..step].to_vec();
        // Where the piece before would have gone on.
        let mut follow = step;
        for piece in 1u32.. {
            let ideal = (f64::from(piece) * step as f64 * speed) as usize;
            if ideal > last {
                break;
            }
            let from = ideal.saturating_sub(reach);
            let best = (from..=(ideal + reach).min(last)).step_by(2).max_by_key(|at| likeness(&input[follow..follow + step], &input[*at..*at + step])).unwrap_or(ideal);
            for i in 0..step {
                let new = i as f64 / step as f64;
                let mixed = f64::from(input[follow + i]) * (1.0 - new) + f64::from(input[best + i]) * new;
                out.push(mixed as i16);
            }
            follow = best + step;
        }
        out.extend_from_slice(&input[follow..follow + step]);
        Self { rate: self.rate, samples: out }
    }
}

fn likeness(a: &[i16], b: &[i16]) -> i64 {
    a.iter().zip(b).step_by(2).map(|(a, b)| i64::from(*a) * i64::from(*b)).sum()
}

/// Where Windows plays the sound itself, there is nothing to hold on to.
#[cfg(any(windows, test, feature = "fixture-network"))]
pub struct Started;

/// What plays now, with its file.
static PLAYING: Mutex<Option<(speaker::Sound, TempPath)>> = Mutex::new(None);

fn playing() -> MutexGuard<'static, Option<(speaker::Sound, TempPath)>> {
    PLAYING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Writes a sound to a private temporary file.
pub fn prepare(audio: &Audio, folder: &Path) -> Result<TempPath, String> {
    let bytes = audio.file()?;
    let write = || -> std::io::Result<TempPath> {
        let mut file = tempfile::Builder::new().prefix("speech-").suffix(".wav").tempfile_in(folder)?;
        file.write_all(&bytes)?;
        Ok(file.into_temp_path())
    };
    write().map_err(|_| "The speech could not be written to the temporary folder".into())
}

/// Starts a sound in place of the one that plays.
pub fn play(file: TempPath) -> Result<(), String> {
    let mut playing = playing();
    let sound = speaker::play(&file)?;
    *playing = Some((sound, file));
    Ok(())
}

pub fn stop() {
    let mut playing = playing();
    if playing.is_some() {
        speaker::silence();
        *playing = None;
    }
}

/// Test builds never make a sound. They note what would have been played.
#[cfg(any(test, feature = "fixture-network"))]
mod speaker {
    use std::{io::Write, path::Path};

    pub type Sound = super::Started;

    fn note(line: &str) -> Result<(), String> {
        let path = std::env::var_os("TEZBAR_PORT_SOUNDS").ok_or("Test builds make no sound")?;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path);
        file.and_then(|mut file| writeln!(file, "{line}")).map_err(|error| error.to_string())
    }

    pub fn play(path: &Path) -> Result<Sound, String> {
        let audio = std::fs::read(path).ok().and_then(|bytes| super::Audio::wav(&bytes)).ok_or("Not a sound")?;
        note(&format!("play {}", audio.length().as_millis()))?;
        Ok(super::Started)
    }

    pub fn silence() {
        let _ = note("stop");
    }
}

#[cfg(all(windows, not(any(test, feature = "fixture-network"))))]
mod speaker {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path, ptr};

    pub type Sound = super::Started;

    const SND_ASYNC: u32 = 0x1;
    const SND_NODEFAULT: u32 = 0x2;
    const SND_FILENAME: u32 = 0x2_0000;

    #[link(name = "winmm")]
    extern "system" {
        fn PlaySoundW(name: *const u16, module: *mut c_void, flags: u32) -> i32;
    }

    pub fn play(path: &Path) -> Result<Sound, String> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `name` ends with a zero and outlives the call; no module is used.
        let started = unsafe { PlaySoundW(name.as_ptr(), ptr::null_mut(), SND_ASYNC | SND_NODEFAULT | SND_FILENAME) };
        if started == 0 {
            return Err("Windows could not play the speech. Check that a sound output is connected.".into());
        }
        Ok(super::Started)
    }

    pub fn silence() {
        // SAFETY: no name stops the sound this process started.
        unsafe { PlaySoundW(ptr::null(), ptr::null_mut(), 0) };
    }
}

#[cfg(all(not(windows), not(any(test, feature = "fixture-network"))))]
mod speaker {
    use std::path::Path;
    use tokio::process::{Child, Command};

    /// Stops when it is dropped.
    pub type Sound = Child;

    pub fn play(path: &Path) -> Result<Sound, String> {
        let mut command = Command::new("/usr/bin/afplay");
        command.arg(path).kill_on_drop(true);
        command.spawn().map_err(|_| "The speech could not be played".into())
    }

    pub fn silence() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 24_000;

    fn tone(hertz: f64, seconds: f64) -> Audio {
        let count = (seconds * f64::from(RATE)) as usize;
        let wave = |i: usize| (i as f64 / f64::from(RATE) * hertz * std::f64::consts::TAU).sin() * 12_000.0;
        Audio { rate: RATE, samples: (0..count).map(|i| wave(i) as i16).collect() }
    }

    fn pitch(audio: &Audio) -> f64 {
        let rises = audio.samples.windows(2).filter(|pair| pair[0] < 0 && pair[1] >= 0).count();
        rises as f64 / audio.length().as_secs_f64()
    }

    #[test]
    fn another_pace_keeps_the_pitch() {
        for hertz in [110.0, 220.0, 700.0] {
            for speed in [0.5, 0.75, 1.25, 1.6, 2.0, 3.5] {
                let audio = tone(hertz, 1.5).paced(speed);
                let seconds = audio.length().as_secs_f64();
                assert!((seconds - 1.5 / speed).abs() < 0.08, "{hertz} Hz at {speed}: {seconds} s");
                assert!((pitch(&audio) / hertz - 1.0).abs() < 0.06, "{hertz} Hz at {speed}: {} Hz", pitch(&audio));
            }
        }
    }

    #[test]
    fn odd_sounds_and_speeds_are_harmless() {
        for count in [0, 1, 959, 1919, 1920, 1921, 5000] {
            for speed in [f64::MIN, 0.25, 0.999, 4.0, f64::MAX] {
                let loud = Audio { rate: RATE, samples: vec![i16::MIN; count] };
                assert!(loud.paced(speed).samples.len() <= count * 5 + 2000);
            }
        }
        assert_eq!(tone(440.0, 0.3).paced(1.0), tone(440.0, 0.3));
    }

    #[test]
    fn files_are_read_back() {
        let audio = tone(440.0, 0.1);
        let file = audio.file().unwrap();
        assert_eq!(Audio::wav(&file).as_ref(), Some(&audio));
        // A size that was not known, and a part in front that is not needed.
        let mut endless = file.clone();
        endless[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Audio::wav(&endless).as_ref(), Some(&audio));
        let mut listed = file[..12].to_vec();
        listed.extend_from_slice(b"LIST\x03\0\0\0abc\0");
        listed.extend_from_slice(&file[12..]);
        assert_eq!(Audio::wav(&listed).as_ref(), Some(&audio));
    }

    #[test]
    fn other_files_are_refused() {
        let file = tone(440.0, 0.1).file().unwrap();
        for end in 0..46 {
            assert!(Audio::wav(&file[..end]).is_none(), "{end}");
        }
        let mut stereo = file.clone();
        stereo[22] = 2;
        assert!(Audio::wav(&stereo).is_none());
        assert!(Audio::wav(b"{\"error\":1}").is_none() && Audio::raw(RATE, b"x").is_none() && Audio::raw(1, b"xx").is_none());
    }
}
