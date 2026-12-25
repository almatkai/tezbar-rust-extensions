//! Reads a text aloud with a voice of its language. After the accepted `productivity-05` lane, which
//! uses only the default voice. A new text stops the one before.
use super::languages::Language;

#[cfg(not(windows))]
use mac as engine;
#[cfg(all(windows, feature = "fixture-network"))]
use silent as engine;
#[cfg(all(windows, not(feature = "fixture-network")))]
use windows_voice as engine;

const LONGEST: usize = 5000;

pub async fn start(text: String, language: &'static Language) -> Result<(), String> {
    let text = crate::kit::clip(text.trim(), LONGEST);
    if text.is_empty() {
        return Err("There is nothing to read aloud".into());
    }
    tokio::task::spawn_blocking(move || engine::start(&text, language)).await.map_err(|_| "Speech stopped unexpectedly")?
}

/// The program `say` of macOS.
#[cfg(not(windows))]
mod mac {
    use super::Language;
    use std::{
        io::Write,
        process::{Child, Command, Stdio},
        sync::{Mutex, PoisonError},
    };

    static PLAYING: Mutex<Option<Child>> = Mutex::new(None);

    fn say() -> Command {
        let mut say = Command::new(tezbar_port_kit::tool::system("/usr/bin/say"));
        say.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        say
    }

    /// Lines such as `Bad News     en_US    # Hello`. The usual voice wins, then the right country.
    pub fn choose(list: &str, language: &Language) -> Option<String> {
        let voices: Vec<(&str, &str)> = list
            .lines()
            .filter_map(|line| line.split('#').next()?.trim_end().rsplit_once(char::is_whitespace))
            .map(|(name, locale)| (name.trim(), locale))
            .collect();
        let family = language.locale.split('_').next().unwrap_or_default();
        let speaks = |locale: &str| locale.split(['_', '-']).next() == Some(family);
        let usual = voices.iter().find(|(name, locale)| name.starts_with(language.voice) && speaks(locale));
        let country = voices.iter().find(|(_, locale)| *locale == language.locale);
        let any = voices.iter().find(|(_, locale)| speaks(locale));
        usual.or(country).or(any).map(|(name, _)| (*name).to_owned())
    }

    pub fn start(text: &str, language: &Language) -> Result<(), String> {
        let list = say().args(["-v", "?"]).stdout(Stdio::piped()).output().map_err(|_| "macOS speech could not start")?;
        let voice = choose(&String::from_utf8_lossy(&list.stdout), language)
            .ok_or_else(|| format!("macOS has no voice for {}. Add one in System Settings, Accessibility, Spoken Content.", language.title))?;
        let mut playing = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut before) = playing.take() {
            let _ = before.kill();
            let _ = before.wait();
        }
        let mut child = say().args(["-v", &voice, "-f", "-"]).stdin(Stdio::piped()).spawn().map_err(|_| "macOS speech could not start")?;
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(text.as_bytes());
        }
        *playing = Some(child);
        Ok(())
    }
}

/// The voices of Windows (SAPI 5). One thread owns the engine.
#[cfg(all(windows, not(feature = "fixture-network")))]
mod windows_voice {
    use super::Language;
    use std::{
        sync::{mpsc, OnceLock},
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

    type Order = (String, &'static Language, mpsc::SyncSender<Result<(), String>>);

    fn speak(engine: &ISpeechVoice, text: &str, language: &Language) -> Result<(), String> {
        let missing = || format!("Windows has no voice for {}. Add one in Settings, Time & language, Speech.", language.title);
        let wanted = BSTR::from(format!("Language={}", language.windows));
        // SAFETY: plain calls on live COM objects of this thread; the engine copies the text.
        unsafe {
            let voice = engine.GetVoices(&wanted, &BSTR::new()).and_then(|voices| voices.Item(0)).map_err(|_| missing())?;
            engine.Speak(&BSTR::new(), SpeechVoiceSpeakFlags(ASYNC | PURGE)).map_err(|_| FAILED)?;
            engine.putref_Voice(&voice).map_err(|_| missing())?;
            engine.Speak(&BSTR::from(text), SpeechVoiceSpeakFlags(ASYNC | NOT_XML)).map_err(|_| FAILED)?;
        }
        Ok(())
    }

    fn serve(orders: &mpsc::Receiver<Order>) {
        // SAFETY: COM is initialised on this thread before its first object is created.
        let engine: Option<ISpeechVoice> = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&SpVoice, None, CLSCTX_ALL).ok()
        };
        while let Ok((text, language, answer)) = orders.recv() {
            let _ = answer.send(engine.as_ref().map_or_else(|| Err(FAILED.into()), |engine| speak(engine, &text, language)));
        }
    }

    pub fn start(text: &str, language: &'static Language) -> Result<(), String> {
        static ORDERS: OnceLock<mpsc::Sender<Order>> = OnceLock::new();
        let orders = ORDERS.get_or_init(|| {
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || serve(&receiver));
            sender
        });
        let (sender, answer) = mpsc::sync_channel(1);
        orders.send((text.to_owned(), language, sender)).map_err(|_| FAILED)?;
        answer.recv_timeout(Duration::from_secs(10)).map_err(|_| FAILED)?
    }
}

/// Tests on Windows: writes down what it would say.
#[cfg(all(windows, feature = "fixture-network"))]
mod silent {
    use super::Language;

    pub fn start(text: &str, language: &Language) -> Result<(), String> {
        let folder = std::env::var_os("TEZBAR_PORT_FIXTURE_TOOLS").ok_or("There is no voice")?;
        let voice = format!("{} {}", language.voice, language.locale);
        std::fs::write(std::path::Path::new(&folder).join("spoken"), format!("{voice}\n{text}")).map_err(|_| "There is no voice".into())
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::{super::languages::by_id, mac::choose};

    #[test]
    fn a_fitting_voice_is_chosen() {
        let list = "Albert              en_US    # Hello\nBad News            en_US    # Hi\nSamantha            en_US    # Hello\nAmélie              fr_CA    # Salut\nJacques             fr_FR    # Salut\nEddy (German (Germany)) de_DE    # Hallo\n";
        let pick = |id: &str| choose(list, by_id(id).unwrap());
        assert_eq!(pick("en").as_deref(), Some("Samantha"));
        assert_eq!(pick("fr").as_deref(), Some("Jacques"));
        assert_eq!(pick("de").as_deref(), Some("Eddy (German (Germany))"));
        assert_eq!((pick("ru"), choose("", by_id("en").unwrap())), (None, None));
    }
}
