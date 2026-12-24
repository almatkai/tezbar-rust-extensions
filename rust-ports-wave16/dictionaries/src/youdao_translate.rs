//! Youdao Translate: typed or selected text through the user's own Youdao application.
use crate::shared::{self, list, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Body, Request}};

const LONGEST: usize = 5000;
const LANGUAGES: [(&str, &str); 111] = [
    ("zh-CHS", "Chinese"), ("en", "English"), ("ja", "Japanese"), ("ko", "Korean"), ("fr", "French"),
    ("es", "Spanish"), ("pt", "Portuguese"), ("it", "Italian"), ("ru", "Russian"), ("vi", "Vietnamese"),
    ("de", "German"), ("ar", "Arabic"), ("id", "Indonesian"), ("af", "Afrikaans"), ("bs", "Bosnian"),
    ("bg", "Bulgarian"), ("yue", "Cantonese"), ("ca", "Catalan"), ("hr", "Croatian"), ("cs", "Czech"),
    ("da", "Danish"), ("nl", "Dutch"), ("et", "Estonian"), ("fj", "Fijian"), ("fi", "Finnish"), ("el", "Greek"),
    ("ht", "Haitian Creole"), ("he", "Hebrew"), ("hi", "Hindi"), ("hu", "Hungarian"), ("sw", "Swahili"),
    ("lv", "Latvian"), ("lt", "Lithuanian"), ("ms", "Malay"), ("mt", "Maltese"), ("no", "Norwegian"),
    ("fa", "Persian"), ("pl", "Polish"), ("ro", "Romanian"), ("sk", "Slovak"), ("sl", "Slovenian"), ("sv", "Swedish"),
    ("ty", "Tahitian"), ("th", "Thai"), ("to", "Tongan"), ("tr", "Turkish"), ("uk", "Ukrainian"), ("ur", "Urdu"),
    ("cy", "Welsh"), ("sq", "Albanian"), ("am", "Amharic"), ("hy", "Armenian"), ("az", "Azerbaijani"),
    ("bn", "Bengali"), ("eu", "Basque"), ("be", "Belarusian"), ("co", "Corsican"), ("eo", "Esperanto"),
    ("tl", "Filipino"), ("fy", "Frisian"), ("gl", "Galician"), ("ka", "Georgian"), ("gu", "Gujarati"),
    ("ha", "Hausa"), ("is", "Icelandic"), ("ig", "Igbo"), ("ga", "Irish"), ("jw", "Javanese"), ("kn", "Kannada"),
    ("kk", "Kazakh"), ("km", "Cambodian"), ("ku", "Kurdish"), ("ky", "Kirgiz"), ("lo", "Lao"), ("la", "Latin"),
    ("lb", "Luxembourgish"), ("mk", "Macedonian"), ("mg", "Malagasy"), ("ml", "Malayalam"), ("mi", "Maori"),
    ("mr", "Marathi"), ("mn", "Mongolian"), ("my", "Burmese"), ("ne", "Nepali"), ("ny", "Chichewa"), ("ps", "Pashto"),
    ("pa", "Punjabi"), ("sm", "Samoan"), ("gd", "Scottish Gaelic"), ("st", "Sesotho"), ("sn", "Shona"),
    ("sd", "Sindhi"), ("si", "Sinhala"), ("so", "Somali"), ("su", "Sundanese"), ("tg", "Tajik"), ("ta", "Tamil"),
    ("te", "Telugu"), ("uz", "Uzbek"), ("xh", "South African Xhosa"), ("yi", "Yiddish"), ("yo", "Yoruba"),
    ("zu", "Zulu, South Africa"), ("haw", "Hawaiian"), ("ceb", "Cebuano"), ("yua", "Yucatan Maya"),
    ("sr-Cyrl", "Serbian-Cyrillic"), ("sr-Latn", "Serbian-Latin"), ("otq", "Queretaro Otomi"), ("tlh", "Klingon"),
    ("mww", "Bai Hmong"),
];

/// Removes comment markers, but not the slashes inside a web address.
fn without_markers(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(next) = rest.chars().next() {
        let marker = ["///", "//!", "//", "/*", "*/"].iter().find(|marker| rest.starts_with(**marker));
        match marker.filter(|marker| **marker == "*/" || out.is_empty() || out.ends_with(char::is_whitespace)) {
            Some(marker) => rest = &rest[marker.len()..],
            None => {
                out.push(next);
                rest = &rest[next.len_utf8()..];
            }
        }
    }
    out
}

/// Joins wrapped lines into paragraphs, so that a sentence is translated as a whole.
fn prepare(raw: &str, comments: bool) -> String {
    let mut paragraphs: Vec<String> = vec![String::new()];
    for line in raw.lines() {
        let line = if comments { without_markers(line) } else { line.to_owned() };
        let line = line.trim();
        let Some(last) = paragraphs.last_mut() else { continue };
        if line.is_empty() {
            if !last.is_empty() {
                paragraphs.push(String::new());
            }
        } else {
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(line);
        }
    }
    paragraphs.join("\n\n").trim().to_owned()
}

fn problem(code: &str) -> String {
    match code {
        "102" => "Youdao does not support this pair of languages".into(),
        "103" => "The text is too long for Youdao".into(),
        "101" | "108" | "110" | "111" => "Youdao does not accept the app key, or no translation service is bound to it. Check the extension settings.".into(),
        "202" => "The Youdao signature is wrong. Check the app secret in the extension settings.".into(),
        "203" => "Youdao does not allow requests from this IP address. Check the allowed addresses of your Youdao app.".into(),
        "205" => "This app key belongs to another platform. Choose the API platform for your Youdao app.".into(),
        "206" => "Youdao refused the time of the request. Check the clock of this computer.".into(),
        "401" => "Your Youdao account has no credit left".into(),
        "411" | "412" => "Too many requests to Youdao. Try again in a moment.".into(),
        code => format!("Youdao could not translate this (error {})", ui::clean_line(code, 20)),
    }
}

async fn translate(state: &Value, text: &str, from: &str, to: &str) -> Result<Value, String> {
    let (key, secret) = (shared::pref(state, "app_key"), shared::pref(state, "app_secret"));
    let salt = shared::now().to_string();
    let sign = shared::md5(&format!("{key}{text}{salt}{secret}")).to_uppercase();
    let fields = [("q", text), ("appKey", key), ("from", from), ("to", to), ("salt", &salt), ("sign", &sign)];
    let fields = fields.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
    let request = Request::post("https://openapi.youdao.com/api", Value::Null).body(Body::Form(fields));
    let reply = request.json().await?;
    match ui::text(&reply, "errorCode") {
        "0" => Ok(reply),
        "" => Err("Youdao sent no translation".into()),
        code => Err(problem(code)),
    }
}

fn form_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.submit("Translate", "translate", Value::Null);
    let languages = || std::iter::once(("auto", "Detect automatically")).chain(LANGUAGES);
    let fields = vec![
        shared::field("TextArea", "content", "Content", json!({"value": ui::text(state, "text"), "placeholder": "Text to translate"})),
        ui::node("Form.Separator", json!({}), vec![]),
        shared::choice("from_language", "From", ui::text(state, "from"), languages()),
        shared::choice("to_language", "To", ui::text(state, "to"), languages()),
    ];
    let root = shared::form(&[submit], fields);
    shared::finish(view, state, "Youdao Translate", root)
}

fn setup_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let open = view.action("Open Extension Settings", "settings", Value::Null);
    let site = view.action("Open Youdao Console", "open", "https://ai.youdao.com/console/");
    let root = shared::page("Set up Youdao first", "Enter the app key and app secret of your own Youdao application.", &[open, site]);
    shared::finish(view, state, "Youdao Translate", root)
}

fn strings(value: &Value) -> Vec<String> {
    list(value).iter().filter_map(Value::as_str).map(|text| ui::bounded(text, 20_000)).filter(|text| !text.is_empty()).collect()
}

fn result_view(state: &mut Value, text: &str, reply: &Value) -> Value {
    let mut view = View::default();
    let url = web::safe_link(ui::text(&reply["webdict"], "url"));
    let actions = |view: &mut View, text: &str| {
        let mut actions = vec![view.action("Copy to Clipboard", "copy", text)];
        if let Some(url) = &url {
            let open = view.action("Open in Browser", "open", url.as_str());
            shared::shortcut(view, &open, false, "o");
            actions.push(open);
        }
        actions
    };
    let translations = strings(&reply["translation"]);
    let mut root = if text.contains(char::is_whitespace) {
        let translated = translations.join("\n");
        let actions = actions(&mut view, &translated);
        shared::detail(&shared::paragraphs(&translated), &actions)
    } else {
        let web = list(&reply["web"]).iter().map(|entry| (strings(&entry["value"]).join(", "), ui::clean_line(ui::text(entry, "key"), 300)));
        let phonetic = ui::clean_line(ui::text(&reply["basic"], "phonetic"), 100);
        let phonetic = if phonetic.is_empty() { phonetic } else { format!("[{phonetic}]") };
        let groups: [(&str, Vec<(String, String)>); 3] = [
            ("Translation", translations.into_iter().map(|text| (text, phonetic.clone())).collect()),
            ("Dictionary", strings(&reply["basic"]["explains"]).into_iter().map(|text| (text, String::new())).collect()),
            ("Web Translations", web.filter(|(text, _)| !text.is_empty()).collect()),
        ];
        let mut sections = vec![];
        for (title, group) in groups.into_iter().filter(|(_, group)| !group.is_empty()) {
            let rows = group.iter().take(100).enumerate().map(|(index, (text, note))| {
                let actions = actions(&mut view, text);
                ui::list_item(&format!("{title}-{index}"), &ui::clean_line(text, 2000), note, None, actions)
            });
            sections.push(ui::section(title, rows.collect()));
        }
        if sections.is_empty() {
            sections.push(shared::empty("No translation found", "Go back and try another word.", &[]));
        }
        ui::node("List", json!({"searchBarPlaceholder": "Filter translations"}), sections)
    };
    shared::back(&mut view, &mut root);
    shared::finish(view, state, "Translation", root)
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == RUN {
        *state = json!({"prefs": payload["preferences"], "from": "auto", "to": "auto"});
        if shared::pref(state, "app_key").is_empty() || shared::pref(state, "app_secret").is_empty() {
            return Ok(setup_view(state));
        }
        state["text"] = json!(ui::bounded(&shared::selection(ctx).await, 60_000));
        return Ok(form_view(state));
    }
    if op != ACT {
        return Ok(sdk::unchanged());
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::basic(ctx, &verb, &data).await {
        return done;
    }
    if verb != "translate" {
        return Ok(form_view(state));
    }
    let form = &payload["formValues"];
    let raw = ui::bounded(ui::text(form, "content"), 60_000);
    let text = prepare(&raw, shared::on(state, "handle_annotation"));
    if text.is_empty() {
        return Err("Enter the text to translate".into());
    }
    if text.chars().count() > LONGEST {
        return Err(format!("Youdao translates at most {LONGEST} characters at once"));
    }
    for (field, key) in [("from_language", "from"), ("to_language", "to")] {
        let code = ui::text(form, field);
        state[key] = json!(if LANGUAGES.iter().any(|(known, _)| *known == code) { code } else { "auto" });
    }
    let reply = translate(state, &text, ui::text(state, "from"), ui::text(state, "to")).await?;
    state["text"] = json!(raw);
    Ok(result_view(state, &text, &reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_become_paragraphs() {
        assert_eq!(prepare(" one\r\ntwo \n\n\n дом 😀\n", false), "one two\n\nдом 😀");
        assert_eq!(prepare("/// Adds one.\n//! See https://example.com//x\n/* a */ b // c", true), "Adds one. See https://example.com//x a  b  c");
        assert_eq!(prepare("a // b", false), "a // b");
        assert_eq!((prepare("", true), prepare("///\n\n//", true)), (String::new(), String::new()));
        assert_eq!(prepare(&"/".repeat(40_000), true), "/");
    }

    #[test]
    fn languages_have_unique_codes() {
        let mut codes: Vec<_> = LANGUAGES.iter().map(|(code, _)| code).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), LANGUAGES.len());
    }

    #[test]
    fn known_errors_are_explained() {
        assert!(problem("202").contains("settings") && problem("401").contains("credit"));
        assert_eq!(problem("999"), "Youdao could not translate this (error 999)");
    }
}
