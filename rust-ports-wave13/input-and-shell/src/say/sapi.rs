//! The speech engine built into Windows (SAPI 5), owned by one thread.
use super::{Utterance, Voice};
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
        Media::Speech::{ISpeechObjectToken, ISpeechVoice, SpVoice, SpeechVoiceSpeakFlags},
        System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
    },
};
use windows_sys::Win32::Globalization::LCIDToLocaleName;

const ASYNC: i32 = 1;
const PURGE: i32 = 2;
/// The text is text: a "<" in it is not markup.
const NOT_XML: i32 = 16;
const UNAVAILABLE: &str = "Windows speech is not available on this computer";

type Reply<T> = mpsc::SyncSender<Result<T, String>>;

enum Order {
    Voices(Reply<Vec<Voice>>),
    Start(Utterance, Reply<()>),
    Stop(Reply<()>),
}

static SPEAKING: AtomicBool = AtomicBool::new(false);

struct Engine(ISpeechVoice);

impl Engine {
    fn new() -> Result<Self, String> {
        // SAFETY: COM is initialised on this thread before the first object is created.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&SpVoice, None, CLSCTX_ALL).map(Self).map_err(|_| UNAVAILABLE.into())
        }
    }

    fn tokens(&self) -> windows::core::Result<Vec<(ISpeechObjectToken, Voice)>> {
        // SAFETY: plain calls on live COM objects.
        unsafe {
            let list = self.0.GetVoices(&BSTR::new(), &BSTR::new())?;
            let mut found = vec![];
            for index in 0..list.Count()? {
                let token = list.Item(index)?;
                let name = token.GetAttribute(&BSTR::from("Name")).or_else(|_| token.GetDescription(0))?;
                let language = token.GetAttribute(&BSTR::from("Language")).unwrap_or_default();
                let voice = Voice { name: name.to_string(), language: locale(&language.to_string()) };
                found.push((token, voice));
            }
            Ok(found)
        }
    }

    fn start(&self, what: &Utterance) -> Result<(), String> {
        let tokens = self.tokens().map_err(|_| UNAVAILABLE)?;
        if tokens.is_empty() {
            return Err("Windows has no voices installed. Add one in Settings, Time & language, Speech.".into());
        }
        let chosen = tokens.iter().find(|(_, voice)| Some(&voice.name) == what.voice.as_ref());
        // SAFETY: plain calls on live COM objects; the engine copies the text.
        let spoken = unsafe {
            (|| {
                self.0.Speak(&BSTR::new(), SpeechVoiceSpeakFlags(ASYNC | PURGE))?;
                self.0.putref_Voice(chosen.map(|(token, _)| token))?;
                self.0.SetRate(what.rate.map_or(0, engine_rate))?;
                self.0.Speak(&BSTR::from(what.text.as_str()), SpeechVoiceSpeakFlags(ASYNC | NOT_XML))
            })()
        };
        spoken.map(|_| ()).map_err(|_| "Windows could not play the speech. Check the sound output.".into())
    }

    fn stop(&self) -> Result<(), String> {
        // SAFETY: plain call on a live COM object.
        unsafe { self.0.Speak(&BSTR::new(), SpeechVoiceSpeakFlags(ASYNC | PURGE)) }
            .map(|_| ())
            .map_err(|_| "Windows could not stop the speech".into())
    }

    fn done(&self) -> bool {
        // SAFETY: plain call on a live COM object; zero means "do not wait".
        unsafe { self.0.WaitUntilDone(0) }.map_or(true, |done| done.as_bool())
    }
}

/// SAPI goes from -10 to 10; the settings use words per minute.
fn engine_rate(words_per_minute: i32) -> i32 {
    let (low, high) = (super::SLOWEST, super::FASTEST);
    (f64::from(words_per_minute.clamp(low, high) - low) * 20.0 / f64::from(high - low) - 10.0).round() as i32
}

/// "409" or "409;9" becomes "en_US".
fn locale(attribute: &str) -> String {
    let first = attribute.split(';').next().unwrap_or_default().trim();
    let Ok(id) = u32::from_str_radix(first, 16) else {
        return String::new();
    };
    let mut name = [0u16; 85];
    // SAFETY: the buffer and its length match.
    let written = unsafe { LCIDToLocaleName(id, name.as_mut_ptr(), name.len() as i32, 0) };
    String::from_utf16_lossy(&name[..written.clamp(1, 85) as usize - 1]).replace('-', "_")
}

fn serve(orders: mpsc::Receiver<Order>) {
    let engine = Engine::new();
    loop {
        let speaking = SPEAKING.load(Ordering::SeqCst);
        let order = if speaking {
            orders.recv_timeout(Duration::from_millis(100))
        } else {
            orders.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        match order {
            Ok(Order::Voices(reply)) => {
                let voices = engine.as_ref().map_err(Clone::clone).and_then(|engine| {
                    let tokens = engine.tokens().map_err(|_| UNAVAILABLE.to_owned())?;
                    Ok(tokens.into_iter().map(|(_, voice)| voice).collect())
                });
                let _ = reply.send(voices);
            }
            Ok(Order::Start(what, reply)) => {
                let started = engine.as_ref().map_err(Clone::clone).and_then(|engine| engine.start(&what));
                SPEAKING.store(started.is_ok(), Ordering::SeqCst);
                let _ = reply.send(started);
            }
            Ok(Order::Stop(reply)) => {
                SPEAKING.store(false, Ordering::SeqCst);
                let _ = reply.send(engine.as_ref().map_or(Ok(()), Engine::stop));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if engine.as_ref().map_or(true, Engine::done) {
                    SPEAKING.store(false, Ordering::SeqCst);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn ask<T>(order: impl FnOnce(Reply<T>) -> Order) -> Result<T, String> {
    static ORDERS: OnceLock<mpsc::Sender<Order>> = OnceLock::new();
    let orders = ORDERS.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || serve(receiver));
        sender
    });
    let (reply, answer) = mpsc::sync_channel(1);
    orders.send(order(reply)).map_err(|_| UNAVAILABLE)?;
    answer.recv_timeout(Duration::from_secs(10)).map_err(|_| "Windows speech did not answer")?
}

pub fn voices() -> Result<Vec<Voice>, String> {
    ask(Order::Voices)
}

pub fn start(what: Utterance) -> Result<(), String> {
    ask(|reply| Order::Start(what, reply))
}

pub fn stop() -> Result<(), String> {
    ask(Order::Stop)
}

pub fn speaking() -> bool {
    SPEAKING.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Speech::{ISpeechMemoryStream, SpMemoryStream};

    #[test]
    fn rates_and_languages_are_converted() {
        assert_eq!([50, 175, 300, 9999].map(engine_rate), [-10, 0, 10, 10]);
        assert_eq!(["409", "419;19", "", "zz"].map(locale), ["en_US", "ru_RU", "", ""]);
    }

    /// Silent: the engine writes into memory and never opens a sound device.
    #[test]
    fn the_real_engine_speaks_into_memory() {
        let Ok(engine) = Engine::new() else { return };
        let voices = engine.tokens().expect("voices");
        let Some((_, last)) = voices.last() else { return };
        // SAFETY: plain calls on live COM objects.
        let stream: ISpeechMemoryStream = unsafe {
            let stream = CoCreateInstance(&SpMemoryStream, None, CLSCTX_ALL).expect("stream");
            engine.0.putref_AudioOutputStream(&stream).expect("silent output");
            stream
        };
        let what = Utterance { text: "one < two".into(), voice: Some(last.name.clone()), rate: Some(300), device: None };
        engine.start(&what).expect("start");
        // SAFETY: as above.
        unsafe {
            assert!(engine.0.WaitUntilDone(10_000).expect("wait").as_bool());
            let sound = stream.GetData().expect("sound");
            // A byte array of more than a tenth of a second.
            let bytes = (*sound.Anonymous.Anonymous.Anonymous.parray).rgsabound[0].cElements;
            assert!(bytes > 4_000, "{bytes}");
        }
        assert!(engine.done());
        engine.stop().expect("stop");
    }
}