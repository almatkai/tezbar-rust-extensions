//! Say: reads text aloud with the voices of the operating system, without a network.
#[cfg(all(windows, feature = "fixture-network"))]
mod fake;
#[cfg(any(not(windows), test))]
#[cfg_attr(windows, allow(dead_code))]
mod mac;
#[cfg(all(windows, any(test, not(feature = "fixture-network"))))]
#[cfg_attr(feature = "fixture-network", allow(dead_code))]
mod sapi;

#[cfg(all(windows, feature = "fixture-network"))]
use fake as engine;
/// Test builds on macOS start a stand-in for `say`.
#[cfg(not(windows))]
use mac as engine;
#[cfg(all(windows, not(feature = "fixture-network")))]
use sapi as engine;

use crate::lease::Lease;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use whatlang::Lang;

/// These three are stored values, so they stay as they are.
const SYSTEM: &str = "System Settings";
const DETECT: &str = "Auto Detect (Offline)";
const DETECT_AI: &str = "Auto Detect (Raycast AI)";

/// Words per minute.
const SLOWEST: i32 = 50;
const FASTEST: i32 = 300;
const LONGEST_TEXT: usize = 200_000;

static KEEP: Lease = Lease::new("speech");

#[derive(Clone, Debug, PartialEq)]
pub struct Voice {
    name: String,
    /// "en_US"; empty when the system does not tell.
    language: String,
}

pub struct Utterance {
    text: String,
    voice: Option<String>,
    rate: Option<i32>,
    #[cfg_attr(windows, allow(dead_code))]
    device: Option<String>,
}

struct Settings {
    voice: String,
    rate: String,
    device: String,
    quiet: bool,
}

async fn settings(ctx: &ExtensionContext) -> Settings {
    // An unreadable file must not take away the ability to speak.
    let store = sdk::read_store(ctx, "settings").await.unwrap_or_default();
    let text = |key: &str| store[key].as_str().filter(|v| !v.is_empty()).unwrap_or(SYSTEM).to_owned();
    Settings {
        voice: text("voice"),
        rate: text("rate"),
        device: text("audioDevice"),
        quiet: store["keepSilentOnError"] == true,
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "Speech stopped unexpectedly")?
}

/// The language of `text`, picked among the languages that have a voice.
fn detect(text: &str, voices: &[Voice]) -> Option<String> {
    let language = |voice: &Voice| voice.language.split(['_', '-']).next().unwrap_or_default().to_lowercase();
    let spoken: Vec<String> = voices.iter().map(language).collect();
    let known: Vec<Lang> =
        Lang::all().iter().copied().filter(|lang| spoken.iter().any(|code| code == two_letters(*lang))).collect();
    let found = match known.as_slice() {
        [] => return None,
        // One candidate is no choice. Accept it only if the text really is in that language.
        [_] => whatlang::detect_lang(text).filter(|lang| known.contains(lang))?,
        _ => whatlang::Detector::with_allowlist(known).detect_lang(text)?,
    };
    let code = two_letters(found);
    voices.iter().find(|voice| language(voice) == code).map(|voice| voice.name.clone())
}

fn two_letters(lang: Lang) -> &'static str {
    match lang {
        Lang::Eng => "en",
        Lang::Rus => "ru",
        Lang::Cmn => "zh",
        Lang::Spa => "es",
        Lang::Por => "pt",
        Lang::Ita => "it",
        Lang::Ben => "bn",
        Lang::Fra => "fr",
        Lang::Deu => "de",
        Lang::Ukr => "uk",
        Lang::Kat => "ka",
        Lang::Ara => "ar",
        Lang::Hin => "hi",
        Lang::Jpn => "ja",
        Lang::Heb => "he",
        Lang::Pol => "pl",
        Lang::Kor => "ko",
        Lang::Nob => "nb",
        Lang::Dan => "da",
        Lang::Swe => "sv",
        Lang::Fin => "fi",
        Lang::Tur => "tr",
        Lang::Nld => "nl",
        Lang::Hun => "hu",
        Lang::Ces => "cs",
        Lang::Ell => "el",
        Lang::Bul => "bg",
        Lang::Mar => "mr",
        Lang::Kan => "kn",
        Lang::Ron => "ro",
        Lang::Slv => "sl",
        Lang::Hrv => "hr",
        Lang::Lit => "lt",
        Lang::Lav => "lv",
        Lang::Est => "et",
        Lang::Tam => "ta",
        Lang::Vie => "vi",
        Lang::Urd => "ur",
        Lang::Tha => "th",
        Lang::Guj => "gu",
        Lang::Pan => "pa",
        Lang::Ind => "id",
        Lang::Tel => "te",
        Lang::Pes => "fa",
        Lang::Mal => "ml",
        Lang::Slk => "sk",
        Lang::Cat => "ca",
        _ => "",
    }
}

fn sorted(mut voices: Vec<Voice>) -> Vec<Voice> {
    // American English first, then by language and name.
    voices.sort_by_key(|v| (v.language != "en_US", v.language.clone(), v.name.to_lowercase()));
    voices
}

async fn speak(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let settings = settings(ctx).await;
    let text = ui::bounded(text, LONGEST_TEXT);
    if text.trim().is_empty() {
        // Saying nothing ends what is being said.
        return blocking(engine::stop).await;
    }
    let rate = settings.rate.parse().ok().map(|rate: i32| rate.clamp(SLOWEST, FASTEST));
    let device = Some(settings.device).filter(|device| device != SYSTEM);
    let start = blocking(move || {
        let voice = match settings.voice.as_str() {
            SYSTEM => None,
            DETECT | DETECT_AI => detect(&text, &sorted(engine::voices()?)),
            name => Some(name.to_owned()),
        };
        engine::start(Utterance { text, voice, rate, device })
    });
    KEEP.during(start, engine::speaking).await
}

/// Used by `lib.rs` when the process ends.
pub async fn silence() {
    if engine::speaking() {
        let _ = blocking(engine::stop).await;
    }
}

fn settings_link() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("Open Windows Speech Settings", "ms-settings:speech")
    } else {
        ("Open System Settings", "x-apple.systempreferences:com.apple.preference.universalaccess")
    }
}

fn with_notice(mut reply: Value, notice: Option<&str>) -> Value {
    if let Some(notice) = notice {
        reply["effects"] = json!([{"kind": "hud", "title": notice}]);
    }
    reply
}

fn text_form(state: &mut Value, notice: Option<&str>) -> Value {
    let speaking = engine::speaking();
    let mut view = ui::View::default();
    let first = if speaking {
        view.action("Stop Saying", "stop", Value::Null)
    } else {
        view.submit("Say", "say", Value::Null)
    };
    let (title, _) = settings_link();
    let actions = [first, view.action(title, "settings", Value::Null)];
    let field = json!({"id": "content", "title": "Text to Say", "placeholder": "Type or paste text"});
    let root = ui::node("Form", json!({"actionIds": actions}), vec![ui::node("Form.TextArea", field, vec![])]);
    let mut reply = view.finish(state, "Text to Say", root);
    // While speaking, notice the end so that "Say" comes back.
    reply["refreshMs"] = if speaking { json!(1000) } else { Value::Null };
    state["speaking"] = json!(speaking);
    with_notice(reply, notice)
}

#[cfg(windows)]
fn language_name(code: &str) -> String {
    use windows_sys::Win32::Globalization::GetLocaleInfoEx;
    const ENGLISH_LANGUAGE_NAME: u32 = 0x1001;
    // Windows calls an empty code "Invariant Language".
    if code.is_empty() {
        return "Other".into();
    }
    let locale: Vec<u16> = code.replace('_', "-").encode_utf16().chain([0]).collect();
    let mut name = [0u16; 128];
    // SAFETY: the name is zero-terminated and the buffer length matches.
    let written = unsafe { GetLocaleInfoEx(locale.as_ptr(), ENGLISH_LANGUAGE_NAME, name.as_mut_ptr(), 128) };
    match written {
        2..=128 => String::from_utf16_lossy(&name[..written as usize - 1]),
        _ => "Other".into(),
    }
}

#[cfg(not(windows))]
fn language_name(code: &str) -> String {
    code.split('_').next().filter(|c| !c.is_empty()).map_or_else(|| "Other".into(), str::to_uppercase)
}

fn option(value: &str, title: &str) -> Value {
    ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])
}

async fn configure(ctx: &ExtensionContext, state: &mut Value, notice: Option<&str>) -> Value {
    let settings = settings(ctx).await;
    let voices = blocking(engine::voices).await;
    let mut view = ui::View::default();
    let mut fields = vec![];
    let mut actions = vec![];
    match &voices {
        Ok(voices) if !voices.is_empty() => actions.push(view.action("Say Example", "example", Value::Null)),
        other => {
            let reason = match other {
                Err(reason) => reason.as_str(),
                Ok(_) => "No voices are installed. Add one in the system's speech settings.",
            };
            fields.push(ui::node("Form.Description", json!({"title": "Problem", "text": reason}), vec![]));
            actions.push(view.action("Try Again", "reload", Value::Null));
        }
    }
    let (title, _) = settings_link();
    actions.push(view.action(title, "settings", Value::Null));

    let voices = sorted(voices.unwrap_or_default());
    let mut options = vec![option(SYSTEM, "System default"), option(DETECT, "Match the language of the text")];
    let mut languages: Vec<(String, Vec<Value>)> = vec![];
    for voice in &voices {
        let language = language_name(&voice.language);
        let title = match voice.language.as_str() {
            "" => voice.name.clone(),
            code => format!("{} ({code})", voice.name),
        };
        let item = option(&voice.name, &title);
        match languages.iter_mut().find(|(known, _)| *known == language) {
            Some((_, items)) => items.push(item),
            None => languages.push((language, vec![item])),
        }
    }
    options.extend(
        languages.into_iter().map(|(name, items)| ui::node("Form.Dropdown.Section", json!({"title": name}), items)),
    );
    let voice = match settings.voice.as_str() {
        DETECT_AI => DETECT,
        name if name == SYSTEM || name == DETECT || voices.iter().any(|v| v.name == name) => name,
        // Keep showing a saved voice that is missing, instead of silently changing it.
        name => {
            options.push(option(name, &format!("{name} (not installed)")));
            name
        }
    };
    let mut dropdown = |id: &str, title: &str, value: &str, options: Vec<Value>| {
        let change = view.callback("save", id);
        fields.push(ui::node(
            "Form.Dropdown",
            json!({"id": id, "title": title, "value": value, "actionId": change}),
            options,
        ));
    };
    dropdown("voice", "Speaking Voice", voice, options);
    let rates = (SLOWEST..=FASTEST).step_by(25).map(|rate| rate.to_string());
    let rates = std::iter::once(option(SYSTEM, "System default"))
        .chain(rates.map(|rate| option(&rate, &format!("{rate} words per minute"))));
    dropdown("rate", "Speaking Rate", &settings.rate, rates.collect());
    #[cfg(not(windows))]
    {
        let devices = blocking(engine::devices).await.unwrap_or_default();
        let devices = std::iter::once(option(SYSTEM, "System default"))
            .chain(devices.iter().map(|(id, name)| option(id, name)));
        dropdown("audioDevice", "Output Device", &settings.device, devices.collect());
    }
    let change = view.callback("save", "keepSilentOnError");
    fields.push(ui::node(
        "Form.Checkbox",
        json!({
            "id": "keepSilentOnError",
            "title": "When no text is selected",
            "label": "Stay silent instead of reading the problem aloud",
            "value": settings.quiet,
            "actionId": change,
        }),
        vec![],
    ));
    fields.push(ui::node(
        "Form.Description",
        json!({
            "title": "Note",
            "text": "Changes are saved at once and apply only to Say. Voices are added in the system's speech settings.",
        }),
        vec![],
    ));
    let root = ui::node("Form", json!({"actionIds": actions}), fields);
    let mut reply = view.finish(state, "Configure Say", root);
    reply["refreshMs"] = Value::Null;
    with_notice(reply, notice)
}

async fn save(ctx: &ExtensionContext, key: &str, value: Value) -> Result<(), String> {
    let valid = match key {
        "keepSilentOnError" => value.is_boolean(),
        "voice" | "rate" | "audioDevice" => value.as_str().is_some_and(|v| !v.is_empty() && v.len() <= 500),
        _ => false,
    };
    if !valid {
        return Err("That setting cannot be saved".into());
    }
    let key = key.to_owned();
    sdk::update_store(ctx, "settings", move |store| {
        store[&key] = value;
        Ok(())
    })
    .await
    .map(|_| ())
}

fn example(voice: &str) -> String {
    match voice {
        SYSTEM => "This is the default voice of your computer.".into(),
        DETECT | DETECT_AI => "This voice was picked because the text is in English.".into(),
        name => format!("Hello! This is {}.", name.trim_start_matches("Microsoft ").trim_end_matches(" Desktop")),
    }
}

async fn action(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let route = ui::route(state, payload);
    let (verb, data) = route.as_ref().map_or(("", &Value::Null), |(verb, data)| (verb.as_str(), data));
    let mut notice = None;
    match verb {
        "settings" => {
            let (_, target) = settings_link();
            let opened = ctx.host("host.shell.open", json!({"target": target})).await?;
            ui::checked(opened, "Tezbar could not open the speech settings")?;
            return Ok(sdk::unchanged());
        }
        "say" => {
            let text = ui::text(&payload["formValues"], "content");
            if text.trim().is_empty() {
                return Err("Type some text first".into());
            }
            speak(ctx, text).await?;
        }
        "stop" => blocking(engine::stop).await?,
        "example" => {
            let voice = settings(ctx).await.voice;
            speak(ctx, &example(&voice)).await?;
            return Ok(sdk::unchanged());
        }
        "save" => {
            save(ctx, data.as_str().unwrap_or_default(), payload["formValues"]["value"].clone()).await?;
            notice = Some("Saved");
        }
        _ => {}
    }
    Ok(match command {
        "configureSay" => configure(ctx, state, notice).await,
        _ => text_form(state, notice),
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match (op, command) {
        ("extension:run-command", "configureSay") => Ok(configure(ctx, state, None).await),
        ("extension:run-command", "textToSay") => Ok(text_form(state, None)),
        ("extension:run-command", "typeToSay") => {
            let text = ui::text(&payload["argumentValues"], "content");
            speak(ctx, text).await?;
            Ok(sdk::no_view(if text.trim().is_empty() { "Stopped" } else { "Speaking" }))
        }
        ("extension:run-command", "selectedTextToSay") => {
            // The selection belongs to the application behind Tezbar.
            ctx.host("host.window.visibility", json!({"visible": false})).await?;
            tokio::time::sleep(Duration::from_millis(120)).await;
            let selected = ctx.host("host.selection.read", json!({})).await;
            let problem = match selected {
                Ok(Value::String(text)) if !text.trim().is_empty() => {
                    speak(ctx, &text).await?;
                    return Ok(sdk::no_view("Speaking"));
                }
                Ok(_) => "No text is selected".to_owned(),
                Err(problem) => problem,
            };
            if !settings(ctx).await.quiet {
                speak(ctx, &problem).await?;
            }
            Err(problem)
        }
        ("extension:run-command", "stopRunningSay") => {
            ctx.host("host.window.visibility", json!({"visible": false})).await?;
            let speaking = engine::speaking();
            blocking(engine::stop).await?;
            Ok(sdk::no_view(if speaking { "Stopped" } else { "Nothing is being said" }))
        }
        ("extension:invoke-action", _) => action(ctx, command, payload, state).await,
        ("extension:refresh-session", "textToSay") if state["speaking"] == true => Ok(crate::refreshed(state, |state| text_form(state, None))),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voices(list: &[(&str, &str)]) -> Vec<Voice> {
        list.iter().map(|(name, language)| Voice { name: (*name).into(), language: (*language).into() }).collect()
    }

    #[test]
    fn the_voice_follows_the_language_of_the_text() {
        let all = sorted(voices(&[("Hazel", "en_GB"), ("Irina", "ru_RU"), ("David", "en_US"), ("Hedda", "de_DE")]));
        assert_eq!(all[0].name, "David");
        assert_eq!(detect("Привет, как дела?", &all).as_deref(), Some("Irina"));
        assert_eq!(detect("The weather is nice today, is it not?", &all).as_deref(), Some("David"));
        assert_eq!(detect("Das Wetter ist heute wirklich schön und warm", &all).as_deref(), Some("Hedda"));
        assert_eq!(detect("12345 🙂", &all), None);
        assert_eq!(detect("Привет, как дела?", &voices(&[("David", "en_US")])), None);
        assert_eq!(detect("Hello", &[]), None);
    }

    #[test]
    fn languages_have_names() {
        if cfg!(windows) {
            assert_eq!(language_name("ru_RU"), "Russian");
        }
        assert_eq!(language_name(""), "Other");
    }
}
