//! The `say` program of macOS.
use super::{Utterance, Voice};
use std::{
    io::Write,
    process::{Child, Command, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
};

static PLAYING: Mutex<Option<Child>> = Mutex::new(None);

fn playing() -> MutexGuard<'static, Option<Child>> {
    PLAYING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn say() -> Command {
    Command::new(tezbar_port_kit::tool::system("/usr/bin/say"))
}

fn list(kind: &str) -> Result<String, String> {
    let output = say().args([kind, "?"]).output().map_err(|_| "macOS speech is not available")?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// "Bad News            en_US    # Hello! My name is Bad News."
fn parse_voices(text: &str) -> Vec<Voice> {
    let mut voices: Vec<Voice> = vec![];
    for line in text.lines() {
        let described = line.split_once('#').map_or(line, |(voice, _)| voice).trim_end();
        let Some((name, language)) = described.rsplit_once(char::is_whitespace) else {
            continue;
        };
        let voice = Voice { name: name.trim().into(), language: language.into() };
        if !voice.name.is_empty() && !voices.iter().any(|known| known.name == voice.name) {
            voices.push(voice);
        }
    }
    voices
}

/// "   42 Built-in Output"
fn parse_devices(text: &str) -> Vec<(String, String)> {
    let rows = text.lines().filter_map(|line| line.trim().split_once(char::is_whitespace));
    rows.filter(|(id, _)| id.bytes().all(|b| b.is_ascii_digit()))
        .map(|(id, name)| (id.to_owned(), name.trim().to_owned()))
        .collect()
}

fn arguments(what: &Utterance) -> Vec<String> {
    let mut all = vec!["-f".to_owned(), "-".to_owned()];
    for (flag, value) in
        [("-v", what.voice.clone()), ("-r", what.rate.map(|r| r.to_string())), ("-a", what.device.clone())]
    {
        if let Some(value) = value {
            all.extend([flag.to_owned(), value]);
        }
    }
    all
}

pub fn voices() -> Result<Vec<Voice>, String> {
    list("-v").map(|text| parse_voices(&text))
}

pub fn devices() -> Result<Vec<(String, String)>, String> {
    list("-a").map(|text| parse_devices(&text))
}

pub fn start(what: Utterance) -> Result<(), String> {
    stop()?;
    let mut child = say()
        .args(arguments(&what))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "macOS speech could not start")?;
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(what.text.as_bytes());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_are_read() {
        let voices = parse_voices(
            "Alex                en_US    # Most people recognize me\nBad News            en_US    # x\nBad News            en_US    # y\n\nMilena (Enhanced)   ru_RU    # Привет\n",
        );
        let found: Vec<_> = voices.iter().map(|v| (v.name.as_str(), v.language.as_str())).collect();
        assert_eq!(found, [("Alex", "en_US"), ("Bad News", "en_US"), ("Milena (Enhanced)", "ru_RU")]);
        assert_eq!(parse_devices("   42 Built-in Output\nnoise\n"), [("42".into(), "Built-in Output".into())]);
    }

    #[test]
    fn text_is_not_an_argument() {
        let what = Utterance { text: "-o /tmp/x".into(), voice: Some("Alex".into()), rate: Some(200), device: None };
        assert_eq!(arguments(&what), ["-f", "-", "-v", "Alex", "-r", "200"]);
    }
}