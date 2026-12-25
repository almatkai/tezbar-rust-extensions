//! One sound file, playing until it ends or until the value is dropped.
use std::path::Path;

pub use platform::Sound;

pub fn start(file: &Path) -> Result<Sound, String> {
    platform::start(file)
}

/// macOS plays with `afplay`, which is part of the system. Tests replace that program.
#[cfg(not(windows))]
mod platform {
    use std::{
        path::Path,
        process::{Child, Command, Stdio},
    };
    use tezbar_port_kit::tool;

    pub struct Sound(Child);

    pub fn start(file: &Path) -> Result<Sound, String> {
        let mut command = Command::new(tool::system("/usr/bin/afplay"));
        command.arg(file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command.spawn().map(Sound).map_err(|_| "macOS could not play the track".into())
    }

    impl Sound {
        pub fn ended(&mut self) -> bool {
            !matches!(self.0.try_wait(), Ok(None))
        }
    }

    impl Drop for Sound {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Windows plays with its media control interface, like Tezbar itself. All commands for one file
/// have to come from the thread that opened it.
#[cfg(all(windows, not(feature = "fixture-network")))]
mod platform {
    use std::{
        path::Path,
        sync::mpsc::{self, RecvTimeoutError},
        thread::JoinHandle,
        time::Duration,
    };
    use windows_sys::Win32::Media::Multimedia::mciSendStringW;

    pub struct Sound {
        stop: Option<mpsc::Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    fn send(command: &str) -> Result<String, String> {
        let wide: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
        let mut answer = [0u16; 128];
        // SAFETY: the command ends with a zero, and the answer buffer has the given length.
        let code = unsafe { mciSendStringW(wide.as_ptr(), answer.as_mut_ptr(), answer.len() as u32, std::ptr::null_mut()) };
        if code != 0 {
            return Err(format!("Windows could not play the track (error {code})"));
        }
        let length = answer.iter().position(|unit| *unit == 0).unwrap_or(answer.len());
        Ok(String::from_utf16_lossy(&answer[..length]))
    }

    pub fn start(file: &Path) -> Result<Sound, String> {
        let file = file.to_str().filter(|path| !path.contains('"')).ok_or("The folder for temporary files has an unusual name")?.to_owned();
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready, answer) = mpsc::channel();
        let work = move || {
            let opened = send(&format!("open \"{file}\" type mpegvideo alias getsound"));
            let started = opened.and_then(|_| send("play getsound").inspect_err(|_| drop(send("close getsound"))));
            let failed = started.is_err();
            let _ = ready.send(started.map(|_| ()));
            if failed {
                return;
            }
            while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(Duration::from_millis(250)) {
                if send("status getsound mode").map_or(true, |mode| mode != "playing") {
                    break;
                }
            }
            let _ = send("stop getsound");
            let _ = send("close getsound");
        };
        let thread = std::thread::Builder::new().name("getsound".into()).spawn(work).map_err(|_| "Could not start the player")?;
        answer.recv_timeout(Duration::from_secs(15)).map_err(|_| "Windows did not start the track")??;
        Ok(Sound { stop: Some(stop), thread: Some(thread) })
    }

    impl Sound {
        pub fn ended(&mut self) -> bool {
            self.thread.as_ref().is_none_or(JoinHandle::is_finished)
        }
    }

    impl Drop for Sound {
        fn drop(&mut self) {
            // The thread stops as soon as the other end is gone.
            self.stop = None;
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// Tests on Windows make no sound. A track ends when the file `end-track` appears.
#[cfg(all(windows, feature = "fixture-network"))]
mod platform {
    use std::{io::Write, path::{Path, PathBuf}};

    pub struct Sound(PathBuf);

    fn note(folder: &Path, line: &str) {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(folder.join("player.log"));
        let _ = file.and_then(|mut file| writeln!(file, "{line}"));
    }

    pub fn start(file: &Path) -> Result<Sound, String> {
        let folder = std::env::var_os("TEZBAR_PORT_FIXTURE_TOOLS").map(PathBuf::from).ok_or("Windows could not play the track")?;
        note(&folder, if file.is_file() { "play" } else { "missing file" });
        Ok(Sound(folder))
    }

    impl Sound {
        pub fn ended(&mut self) -> bool {
            self.0.join("end-track").is_file()
        }
    }

    impl Drop for Sound {
        fn drop(&mut self) {
            note(&self.0, "stop");
        }
    }
}
