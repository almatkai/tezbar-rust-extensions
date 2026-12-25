//! Reads a text aloud with the default voice of the system. Shorter relative of the accepted port
//! of Say in `../rust-ports-wave13/input-and-shell`.
use std::time::Duration;
use tezbar_extension_sdk::ExtensionContext;

#[cfg(not(windows))]
use mac as engine;
#[cfg(all(windows, feature = "fixture-network"))]
use silent as engine;
#[cfg(all(windows, not(feature = "fixture-network")))]
use windows_voice as engine;

async fn blocking(work: impl FnOnce() -> Result<(), String> + Send + 'static) -> Result<(), String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "Speech stopped unexpectedly")?
}

/// Marks of Markdown are not read.
fn spoken(text: &str) -> String {
    text.chars().filter(|c| !matches!(c, '*' | '#' | '`' | '_' | '|')).collect()
}

pub fn speaking() -> bool {
    engine::speaking()
}

/// Starts to speak, and asks for a new drawing when it is over.
pub async fn start(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let text = spoken(text);
    blocking(move || engine::start(&text)).await?;
    let own = ctx.clone();
    ctx.spawn(async move {
        while engine::speaking() {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let _ = own.invalidate();
    })
}

pub async fn stop() -> Result<(), String> {
    if engine::speaking() { blocking(engine::stop).await } else { Ok(()) }
}

/// The program `say` of macOS.
#[cfg(not(windows))]
mod mac {
    use std::{
        io::Write,
        process::{Child, Command, Stdio},
        sync::{Mutex, MutexGuard, PoisonError},
    };

    static PLAYING: Mutex<Option<Child>> = Mutex::new(None);

    fn playing() -> MutexGuard<'static, Option<Child>> {
        PLAYING.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn start(text: &str) -> Result<(), String> {
        stop()?;
        let mut say = Command::new(tezbar_port_kit::tool::system("/usr/bin/say"));
        let say = say.args(["-f", "-"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = say.spawn().map_err(|_| "macOS speech could not start")?;
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(text.as_bytes());
        }
        *playing() = Some(child);
        Ok(())
    }

    pub fn stop() -> Result<(), String> {
        if let Some(mut child) = playing().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        Ok(())
    }

    pub fn speaking() -> bool {
        let mut playing = playing();
        if playing.as_mut().is_some_and(|child| !matches!(child.try_wait(), Ok(None))) {
            *playing = None;
        }
        playing.is_some()
    }
}

/// The voice of Windows (SAPI 5). One thread owns it.
#[cfg(all(windows, not(feature = "fixture-network")))]
mod windows_voice {
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, OnceLock,
        },
        time::Duration,
    };
    use windows::{
        core::BSTR,
        Win32::{
            Media::Speech::{ISpeechVoice, SpVoice, SpeechVoiceSpeakFlags},
            System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
        },
    };

    const ASYNC: i32 = 1;
    const PURGE: i32 = 2;
    /// A "<" in the text is no markup.
    const NOT_XML: i32 = 16;
    const FAILED: &str = "Windows could not read the text aloud. Check its voices and the sound output.";

    /// What to say, or `None` to be quiet, and where to answer.
    type Order = (Option<String>, mpsc::SyncSender<bool>);

    static SPEAKING: AtomicBool = AtomicBool::new(false);

    fn serve(orders: &mpsc::Receiver<Order>) {
        // SAFETY: COM is initialised on this thread before its only object is created.
        let voice: Option<ISpeechVoice> = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&SpVoice, None, CLSCTX_ALL).ok()
        };
        // SAFETY: plain call on a live COM object; the engine copies the text.
        let speak = |text: &str| voice.as_ref().is_some_and(|voice| unsafe { voice.Speak(&BSTR::from(text), SpeechVoiceSpeakFlags(ASYNC | PURGE | NOT_XML)) }.is_ok());
        loop {
            match orders.recv_timeout(Duration::from_millis(200)) {
                Ok((text, answer)) => {
                    let done = speak(text.as_deref().unwrap_or_default());
                    SPEAKING.store(done && text.is_some(), Ordering::SeqCst);
                    let _ = answer.send(done);
                }
                Err(mpsc::RecvTimeoutError::Timeout) if SPEAKING.load(Ordering::SeqCst) => {
                    // SAFETY: plain call on a live COM object; zero means "do not wait".
                    let over = voice.as_ref().is_none_or(|voice| unsafe { voice.WaitUntilDone(0) }.map_or(true, |done| done.as_bool()));
                    SPEAKING.store(!over, Ordering::SeqCst);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn ask(text: Option<String>) -> Result<(), String> {
        static ORDERS: OnceLock<mpsc::Sender<Order>> = OnceLock::new();
        let orders = ORDERS.get_or_init(|| {
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || serve(&receiver));
            sender
        });
        let (sender, answer) = mpsc::sync_channel(1);
        orders.send((text, sender)).map_err(|_| FAILED)?;
        if answer.recv_timeout(Duration::from_secs(10)).unwrap_or(false) { Ok(()) } else { Err(FAILED.into()) }
    }

    pub fn start(text: &str) -> Result<(), String> {
        ask(Some(text.to_owned()))
    }

    pub fn stop() -> Result<(), String> {
        ask(None)
    }

    pub fn speaking() -> bool {
        SPEAKING.load(Ordering::SeqCst)
    }
}

/// Tests on Windows: writes down what it would say. A text with "short" is over at once.
#[cfg(all(windows, feature = "fixture-network"))]
mod silent {
    use std::sync::atomic::{AtomicBool, Ordering};

    static SPEAKING: AtomicBool = AtomicBool::new(false);

    pub fn start(text: &str) -> Result<(), String> {
        let folder = std::env::var_os("TEZBAR_PORT_FIXTURE_TOOLS").ok_or("There is no voice")?;
        std::fs::write(std::path::Path::new(&folder).join("spoken"), text).map_err(|_| "There is no voice")?;
        SPEAKING.store(!text.contains("short"), Ordering::SeqCst);
        Ok(())
    }

    pub fn stop() -> Result<(), String> {
        SPEAKING.store(false, Ordering::SeqCst);
        Ok(())
    }

    pub fn speaking() -> bool {
        SPEAKING.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn marks_are_not_read() {
        assert_eq!(super::spoken("# Да, *это* `x < y`"), " Да, это x < y");
    }
}
