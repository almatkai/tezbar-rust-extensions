//! Parrot Translate: Youdao translations with an application of the user. The text can be copied as it
//! is, as `camelCase` (typed after `>`) or as `UPPER_CASE` (typed after `>>`).
mod languages;
mod speech;

use crate::kit::{self, Listing, Next, Panel};
use languages::{Language, LANGUAGES};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fmt::Write, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{self, Body},
};

const HELP: &str = "https://github.com/Haojen/raycast-Parrot#error-code-information";
const FEEDBACK: &str = "https://github.com/Haojen/raycast-Parrot";
/// Youdao separates the meanings of a word with this sign.
const BETWEEN: char = '；';

// ---------------------------------------------------------------- Settings

struct Setup {
    first: &'static Language,
    second: &'static Language,
    app: String,
    key: String,
    delay: Duration,
    switch: bool,
    sound: bool,
    /// Name and identifier of the chosen dictionary app.
    dictionary: Option<(String, String)>,
}

impl Setup {
    fn read(preferences: &Value) -> Result<Self, (&'static str, &'static str)> {
        let text = |name: &str| ui::text(preferences, name).trim().to_owned();
        let on = |name: &str| preferences[name] != false;
        let languages = (languages::by_id(&text("lang1")), languages::by_id(&text("lang2")));
        let (Some(first), Some(second)) = languages else {
            return Err(("Choose Two Languages", "Set your first and second language in the settings of this extension."));
        };
        if first.id == second.id {
            return Err(("Language Conflict", "Your first and second language must be different. Change one of them in the settings."));
        }
        let (app, key) = (text("appId"), text("appKey"));
        if app.is_empty() || key.is_empty() {
            return Err(("Youdao Application Needed", "Create a translation application at ai.youdao.com and enter its App ID and App Key in the settings."));
        }
        // The setting allows up to 600 ms, but a view should not wait longer than 300 ms.
        let delay = text("delayFetchTranslateAPITime").parse::<u64>().unwrap_or(400).clamp(50, 300);
        Ok(Self {
            first, second, app, key,
            delay: Duration::from_millis(delay),
            switch: on("isQuickSwitchLanguage"),
            sound: on("isPlayTTS"),
            dictionary: dictionary(&preferences["openThirdPartyDict"]),
        })
    }
}

/// The app picker gives an object, or only the path of the app.
fn dictionary(value: &Value) -> Option<(String, String)> {
    let path = value.as_str().unwrap_or_else(|| ui::text(value, "path"));
    let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let file = file.trim_end_matches(".app").trim_end_matches(".exe").trim_end_matches(".lnk");
    let name = Some(ui::text(value, "name")).filter(|name| !name.is_empty()).unwrap_or(file);
    (!name.is_empty()).then(|| (ui::clean_line(name, 80), ui::text(value, "bundleId").to_owned()))
}

/// Eudic is the only dictionary the original can open. It looks a word up through its own links.
fn is_eudic((name, bundle): &(String, String)) -> bool {
    bundle.to_lowercase().starts_with("com.eusoft.") || name.to_lowercase().contains("eudic") || name.contains("欧路")
}

// ---------------------------------------------------------------- What is typed and copied

#[derive(Clone, Copy, Debug, PartialEq)]
enum Style {
    Plain,
    Camel,
    Upper,
}

fn typed(text: &str) -> (Style, &str) {
    let text = text.trim();
    match (text.strip_prefix(">>"), text.strip_prefix('>')) {
        (Some(rest), _) => (Style::Upper, rest.trim()),
        (None, Some(rest)) => (Style::Camel, rest.trim()),
        _ => (Style::Plain, text),
    }
}

fn styled(text: &str, style: Style) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    match style {
        Style::Upper => words.join("_").to_uppercase(),
        Style::Camel if words.len() > 1 => words
            .iter()
            .enumerate()
            .map(|(index, word)| {
                let mut letters = word.chars();
                match (index, letters.next()) {
                    (0, _) | (_, None) => word.to_lowercase(),
                    (_, Some(first)) => first.to_uppercase().chain(letters).collect(),
                }
            })
            .collect(),
        _ => text.to_owned(),
    }
}

/// Names and texts of the copy actions: up to three meanings, and all of them together.
fn copies(text: &str, style: Style) -> Vec<(String, String)> {
    let parts: Vec<&str> = text.split(BETWEEN).map(str::trim).filter(|part| !part.is_empty()).collect();
    let short = |part: &str| {
        let part = styled(&ui::clean_line(part, 400), style);
        if part.chars().count() <= 16 { part } else { part.chars().take(16).chain("..".chars()).collect() }
    };
    let most = if parts.len() > 4 { 3 } else { parts.len() };
    let mut all: Vec<_> = parts.iter().take(most).map(|part| (format!("Copy {}", short(part)), styled(part, style))).collect();
    if parts.len() > 1 {
        all.push(("Copy All".into(), styled(text, style)));
    }
    all
}

// ---------------------------------------------------------------- Youdao

/// Long texts are signed by their beginning, length and end, counted in UTF-16 units.
fn signed_part(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= 20 {
        return text.to_owned();
    }
    format!("{}{}{}", String::from_utf16_lossy(&units[..10]), units.len(), String::from_utf16_lossy(&units[units.len() - 10..]))
}

fn signature(setup: &Setup, text: &str, salt: &str, time: &str) -> String {
    let digest = Sha256::digest(format!("{}{}{salt}{time}{}", setup.app, signed_part(text), setup.key));
    digest.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

async fn request(setup: &Setup, text: &str, from: &str, to: &str) -> Result<Value, String> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|_| "The system gave no random number")?;
    let (salt, time) = (u64::from_le_bytes(random).to_string(), chrono::Utc::now().timestamp().to_string());
    let sign = signature(setup, text, &salt, &time);
    let fields = [
        ("q", text), ("from", from), ("to", to), ("appKey", &setup.app), ("salt", &salt), ("sign", &sign),
        ("signType", "v3"), ("curtime", &time), ("strict", "true"),
    ];
    let form = fields.into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
    web::Request::new(reqwest::Method::POST, "https://openapi.youdao.com/api").body(Body::Form(form)).json().await
}

fn code(answer: &Value) -> String {
    answer["errorCode"].as_str().map_or_else(|| answer["errorCode"].to_string(), str::to_owned)
}

/// Asks again when the service takes the request for a repeated one.
async fn ask(setup: &Setup, text: &str, from: &str, to: &str) -> Result<Value, String> {
    let mut answer = request(setup, text, from, to).await?;
    for _ in 0..2 {
        if code(&answer) != "207" {
            break;
        }
        tokio::time::sleep(setup.delay).await;
        answer = request(setup, text, from, to).await?;
    }
    Ok(answer)
}

fn direction(answer: &Value) -> (String, String) {
    let (from, to) = ui::text(answer, "l").split_once('2').unwrap_or_default();
    (from.to_owned(), to.to_owned())
}

/// Translates into `target`, or into the other language when the text is already in it.
async fn translate(setup: &Setup, text: &str, target: &str) -> Result<Value, String> {
    let answer = ask(setup, text, "auto", target).await?;
    let (from, to) = direction(&answer);
    if from.is_empty() || from != to || code(&answer) != "0" {
        return Ok(answer);
    }
    let other = if from == setup.first.id { setup.second } else { setup.first };
    ask(setup, text, &from, other.id).await
}

fn explained(code: &str) -> String {
    let why = match code {
        "102" => "Youdao cannot translate between these languages.",
        "103" => "The text is too long for Youdao.",
        "108" => "Youdao does not know this App ID. The ID that came with the extension has expired: create an application at ai.youdao.com and enter its App ID and App Key in the settings.",
        "110" => "This Youdao application has no text translation service. Add the service to it at ai.youdao.com.",
        "111" => "The Youdao account of this application is not valid.",
        "113" => "There is nothing to translate.",
        "202" => "The App Key does not belong to the App ID. Check both in the settings.",
        "203" => "Youdao does not accept requests from this network address.",
        "206" => "The clock of this computer is wrong, so Youdao refused the request.",
        "207" => "Youdao took this for a repeated request. Try again.",
        "401" => "The Youdao account has no credit left.",
        "411" | "412" => "Too many requests. Wait a moment and try again.",
        _ => "Youdao could not translate this text.",
    };
    format!("{why} (code {code})")
}

// ---------------------------------------------------------------- Results

struct Meaning {
    title: String,
    subtitle: String,
    sound: String,
}

fn strings(value: &Value) -> Vec<String> {
    kit::list(value).iter().filter_map(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned).collect()
}

/// The translation, the meanings from the dictionary and phrases from the web, as (heading, rows).
fn meanings(answer: &Value) -> Vec<(String, Vec<Meaning>)> {
    let plain = |title: String| Meaning { title, subtitle: String::new(), sound: String::new() };
    let (from, to) = direction(answer);
    let name = |id: &str| languages::by_id(id).map_or_else(|| ui::clean_line(id, 20), |language| language.title.to_owned());
    let translated = strings(&answer["translation"]);
    let mut explained = strings(&answer["basic"]["explains"]);
    if !explained.is_empty() && explained.first() == translated.first() {
        explained.remove(0);
    }
    let sound = ui::clean_line(ui::text(&answer["basic"], "phonetic"), 100);
    let first = translated.into_iter().map(|title| Meaning { sound: sound.clone(), ..plain(title) }).collect();
    let web = kit::list(&answer["web"]).iter().filter_map(|entry| {
        let title = ui::clean_line(ui::text(entry, "key"), 300);
        let subtitle = strings(&entry["value"]).join(&BETWEEN.to_string());
        (!title.is_empty()).then_some(Meaning { subtitle, ..plain(title) })
    });
    let all = [
        (format!("{} -> {}", name(&from), name(&to)), first),
        ("Dictionary".to_owned(), explained.into_iter().map(plain).collect::<Vec<_>>()),
        ("Derivatives".to_owned(), web.collect()),
    ];
    all.into_iter().filter(|(_, rows)| !rows.is_empty()).collect()
}

/// What the actions of a row need besides its text.
struct Scene<'a> {
    setup: &'a Setup,
    query: &'a str,
    style: Style,
    from: String,
    to: String,
}

fn google(scene: &Scene) -> String {
    let code = |id: &str| languages::by_id(id).map_or(id.to_owned(), |language| language.google.to_owned());
    let (from, to) = (code(&scene.from), code(&scene.to));
    let text = kit::encoded(&kit::clip(scene.query, 1000));
    format!("https://translate.google.com/?sl={}&tl={}&text={text}&op=translate", kit::encoded(&from), kit::encoded(&to))
}

fn row_actions(view: &mut View, scene: &Scene, text: &str) -> Vec<String> {
    let setup = scene.setup;
    let mut ids: Vec<String> = copies(text, scene.style).into_iter().map(|(title, value)| view.act(&title, "take", value)).collect();
    if let Some((name, _)) = &setup.dictionary {
        ids.push(view.act(&format!("Query Text with {name}"), "dictionary", scene.query));
    }
    if setup.sound {
        ids.push(view.act("Play Query Text Sound", "say", json!([scene.query, scene.from])));
        ids.push(view.act("Play Result Text Sound", "say", json!([text, scene.to])));
    }
    if setup.switch {
        for language in LANGUAGES.iter().filter(|language| language.id != scene.from) {
            let mark = if language.id == scene.to { "→ " } else { "" };
            ids.push(view.act(&format!("{mark}{}", language.title), "language", language.id));
        }
    }
    ids.push(view.act("See Google Translate Results", "open", google(scene)));
    ids.push(view.act("Feedback", "open", FEEDBACK));
    ids
}

fn rows(view: &mut View, scene: &Scene, groups: Vec<(String, Vec<Meaning>)>) -> Vec<Value> {
    let mut number = 0;
    let mut row = |meaning: Meaning| {
        number += 1;
        let copied = if meaning.subtitle.is_empty() { &meaning.title } else { &meaning.subtitle };
        let actions = row_actions(view, scene, copied);
        let title = ui::clean_line(&meaning.title, 2000);
        let mut row = ui::list_item(&format!("{number}"), &title, &meaning.subtitle, Some(&meaning.sound), actions);
        row["children"] = json!([kit::beside(&ui::escape_markdown(&meaning.title), vec![])]);
        kit::with_icon(row, "raycast-dot")
    };
    let mut sections = vec![];
    for (title, meanings) in groups {
        let made = meanings.into_iter().map(&mut row).collect();
        sections.push(ui::section(&title, made));
    }
    sections
}

fn message(state: &mut Value, title: &str, body: &str) -> Value {
    let mut view = View::default();
    let ways = vec![view.act("Open Settings", "settings", Value::Null), view.act("Help", "open", HELP)];
    kit::finish(view, state, Listing { title: "Translate", hint: "Translate text", empty: (title, body), ways, ..Default::default() })
}

async fn show(payload: &Value, state: &mut Value) -> CoreResult {
    let setup = match Setup::read(&payload["preferences"]) {
        Ok(setup) => setup,
        Err((title, body)) => return Ok(message(state, title, body)),
    };
    let search = kit::search(state).to_owned();
    let (style, query) = typed(&search);
    if query.is_empty() {
        return Ok(message(state, "Type Something to Translate", "Start with > to copy the result as camelCase, or with >> for UPPER_CASE."));
    }
    let target = languages::by_id(ui::text(state, "target")).unwrap_or(setup.first);
    let answer = match translate(&setup, query, target.id).await {
        Ok(answer) => answer,
        Err(reason) => return Ok(message(state, "The Translation Failed", &reason)),
    };
    let code = code(&answer);
    if code != "0" {
        return Ok(message(state, "The Translation Failed", &explained(&code)));
    }
    let groups = meanings(&answer);
    // One long text is easier to read beside the list.
    let detail = matches!(groups.as_slice(), [(_, only)] if only.len() == 1 && only[0].title.chars().count() > 50);
    let (from, to) = direction(&answer);
    let mut view = View::default();
    let rows = rows(&mut view, &Scene { setup: &setup, query, style, from, to }, groups);
    let empty = ("No Translation", "Youdao has no translation for this text.");
    Ok(kit::finish(view, state, Listing { title: "Translate", hint: "Translate text", rows, empty, detail, ..Default::default() }))
}

// ---------------------------------------------------------------- Actions

async fn take(ctx: &ExtensionContext, payload: &Value, text: &str) -> CoreResult {
    let copied = ui::copy_text(ctx, text, "Copied").await?;
    if payload["preferences"]["isAutomaticPaste"] == false {
        return Ok(copied);
    }
    let pasted = ctx.host("host.clipboard.pasteText", json!({"text": text})).await;
    match pasted.and_then(|reply| ui::checked(reply, "")) {
        Ok(_) => Ok(ui::hud("Copied and pasted")),
        Err(_) => Ok(ui::toast("The text was copied, but Tezbar could not paste it", "", false)),
    }
}

async fn open_dictionary(ctx: &ExtensionContext, payload: &Value, query: &str) -> CoreResult {
    let chosen = dictionary(&payload["preferences"]["openThirdPartyDict"]).ok_or("Choose a dictionary app in the settings first")?;
    if !is_eudic(&chosen) {
        return Err(format!("{} cannot be opened with a word. Only Eudic is supported.", chosen.0));
    }
    let target = format!("eudic://dict/{}", kit::encoded(&kit::clip(query, 1000)));
    ui::checked(sdk::open(ctx, &target).await?, "Tezbar could not open Eudic")?;
    Ok(sdk::unchanged())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => return result,
        Next::Draw(_) => {
            // A newer letter cancels this call, so only the last text is sent.
            if op == "extension:search-text-changed" && !kit::search(state).is_empty() {
                if let Ok(setup) = Setup::read(&payload["preferences"]) {
                    tokio::time::sleep(setup.delay).await;
                }
            }
        }
        Next::Act(verb, data) => match verb.as_str() {
            "take" => return take(ctx, payload, data.as_str().unwrap_or_default()).await,
            "dictionary" => return open_dictionary(ctx, payload, data.as_str().unwrap_or_default()).await,
            "say" => {
                let language = languages::by_id(data[1].as_str().unwrap_or_default()).ok_or("There is no voice for this language")?;
                speech::start(data[0].as_str().unwrap_or_default().to_owned(), language).await?;
                return Ok(sdk::unchanged());
            }
            _ => state["target"] = data,
        },
    }
    show(payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(extra: Value) -> Result<Setup, &'static str> {
        let mut all = json!({"lang1": "en", "lang2": "zh-CHS", "appId": "app", "appKey": "key"});
        all.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        Setup::read(&all).map_err(|(title, _)| title)
    }

    #[test]
    fn settings_are_checked() {
        assert_eq!(setup(json!({"lang2": "en"})).err(), Some("Language Conflict"));
        assert_eq!(setup(json!({"lang2": null})).err(), Some("Choose Two Languages"));
        assert_eq!(setup(json!({"appKey": " "})).err(), Some("Youdao Application Needed"));
        let delay = |text: &str| setup(json!({"delayFetchTranslateAPITime": text})).ok().unwrap().delay.as_millis();
        assert_eq!([delay("1"), delay("120"), delay("9999"), delay("x")], [50, 120, 300, 300]);
    }

    #[test]
    fn the_typed_sign_chooses_the_style() {
        assert_eq!(typed(" >> make it "), (Style::Upper, "make it"));
        assert_eq!(typed(">make it"), (Style::Camel, "make it"));
        assert_eq!(typed("a > b"), (Style::Plain, "a > b"));
        assert_eq!(styled("Make it Big", Style::Camel), "makeItBig");
        assert_eq!(styled("Make", Style::Camel), "Make");
        assert_eq!(styled("сделай это", Style::Upper), "СДЕЛАЙ_ЭТО");
    }

    #[test]
    fn copy_actions_are_few_and_short() {
        let names = |text: &str| copies(text, Style::Plain).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(names("one"), ["Copy one"]);
        assert_eq!(names("a；b"), ["Copy a", "Copy b", "Copy All"]);
        assert_eq!(names("a；b；c；d；e"), ["Copy a", "Copy b", "Copy c", "Copy All"]);
        assert_eq!(names("очень длинный перевод"), ["Copy очень длинный пе.."]);
        assert_eq!(copies("a；b", Style::Plain)[2].1, "a；b");
        assert!(names("").is_empty());
    }

    #[test]
    fn requests_are_signed_as_documented() {
        assert_eq!(signed_part("12345678901234567890"), "12345678901234567890");
        assert_eq!(signed_part("abcdefghijklmnopqrstuvwxyz"), "abcdefghij26qrstuvwxyz");
        assert_eq!(signed_part(&"👋".repeat(11)), format!("{}22{}", "👋".repeat(5), "👋".repeat(5)));
        let setup = setup(json!({})).ok().unwrap();
        // sha256("app" + "hi" + "1" + "2" + "key")
        let expected = Sha256::digest("apphi12key").iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        assert_eq!(signature(&setup, "hi", "1", "2"), expected);
    }

    #[test]
    fn answers_become_sections() {
        let answer = json!({"l": "en2zh-CHS", "translation": ["好"], "web": [{"key": "Good", "value": ["好", "善"]}, {"key": 3}, null],
            "basic": {"phonetic": "ɡʊd", "explains": ["好", "adj. 好的"]}});
        let found = meanings(&answer);
        let brief: Vec<_> = found.iter().map(|(name, rows)| (name.as_str(), rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>())).collect();
        assert_eq!(brief, [("English -> Chinese-Simplified", vec!["好"]), ("Dictionary", vec!["adj. 好的"]), ("Derivatives", vec!["Good"])]);
        assert_eq!((found[0].1[0].sound.as_str(), found[2].1[0].subtitle.as_str()), ("ɡʊd", "好；善"));
        assert!(meanings(&json!({})).is_empty() && meanings(&json!([1])).is_empty());
    }

    #[test]
    fn the_dictionary_app_is_recognised() {
        let app = |value: Value| dictionary(&value).map(|app| (app.0.clone(), is_eudic(&app)));
        assert_eq!(app(json!({"name": "Eudic", "bundleId": "com.eusoft.freeeudic", "path": "/Applications/Eudic.app"})), Some(("Eudic".into(), true)));
        assert_eq!(app(json!("C:\\Programs\\eudic.exe")), Some(("eudic".into(), true)));
        assert_eq!(app(json!({"name": "Notes"})), Some(("Notes".into(), false)));
        assert_eq!((app(json!("")), app(Value::Null)), (None, None));
    }
}
