//! Deepcast: one DeepL call behind a translation form and 33 one-language commands.
use crate::shared::{self, ACT, RUN};
use serde_json::{json, Value};
use std::sync::Mutex;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "deepcast";
/// DeepL refuses request bodies over 128 KiB.
const TEXT_LIMIT: usize = 120_000;

/// Command, DeepL target code, name. Commands exist for every target language.
const TARGETS: [(&str, &str, &str); 33] = [
    ("arabic", "AR", "Arabic"),
    ("bulgarian", "BG", "Bulgarian"),
    ("chinese", "ZH", "Chinese"),
    ("czech", "CS", "Czech"),
    ("danish", "DA", "Danish"),
    ("dutch", "NL", "Dutch"),
    ("englishUK", "EN-GB", "English (UK)"),
    ("englishUS", "EN-US", "English (US)"),
    ("estonian", "ET", "Estonian"),
    ("finnish", "FI", "Finnish"),
    ("french", "FR", "French"),
    ("german", "DE", "German"),
    ("greek", "EL", "Greek"),
    ("hungarian", "HU", "Hungarian"),
    ("indonesian", "ID", "Indonesian"),
    ("italian", "IT", "Italian"),
    ("japanese", "JA", "Japanese"),
    ("korean", "KO", "Korean"),
    ("latvian", "LV", "Latvian"),
    ("lithuanian", "LT", "Lithuanian"),
    ("norwegian", "NB", "Norwegian (Bokmål)"),
    ("polish", "PL", "Polish"),
    ("portuguese", "PT-PT", "Portuguese"),
    ("portugueseBrazil", "PT-BR", "Portuguese (Brazil)"),
    ("romanian", "RO", "Romanian"),
    ("russian", "RU", "Russian"),
    ("slovak", "SK", "Slovak"),
    ("slovenian", "SL", "Slovenian"),
    ("spanish", "ES", "Spanish"),
    ("swedish", "SV", "Swedish"),
    ("thai", "TH", "Thai"),
    ("turkish", "TR", "Turkish"),
    ("ukrainian", "UK", "Ukrainian"),
];
const FORMALITY: [&str; 9] = ["DE", "FR", "IT", "JA", "PL", "PT-PT", "PT-BR", "RU", "ES"];

/// A source language has no region: "EN-GB" and "EN-US" are both "EN".
fn base(code: &str) -> &str {
    code.split('-').next().unwrap_or_default()
}

fn is_target(code: &str) -> bool {
    TARGETS.iter().any(|(_, c, _)| *c == code)
}

fn source_name(code: &str) -> Option<&'static str> {
    TARGETS.iter().find(|(_, c, _)| base(c) == code).map(|(_, _, name)| match *name {
        "Norwegian (Bokmål)" => *name,
        name => name.split(" (").next().unwrap_or(name),
    })
}

fn host(key: &str) -> &'static str {
    if key.ends_with(":fx") { "https://api-free.deepl.com" } else { "https://api.deepl.com" }
}

// ---- Links in the text -------------------------------------------------------------------

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Splits "before [label](address) after" at the first Markdown link that is not an image.
fn markdown_link(text: &str) -> Option<(&str, &str, &str, &str)> {
    let mut from = 0;
    while let Some(at) = text[from..].find("](") {
        let middle = from + at;
        from = middle + 2;
        let Some(open) = text[..middle].rfind('[') else { continue };
        let Some(length) = text[from..].find([')', ' ', '\n', '\t']) else { continue };
        let (label, address) = (&text[open + 1..middle], &text[from..from + length]);
        let linked = ["https://", "http://", "mailto:", "www."].iter().any(|p| address.starts_with(p) && address.len() > p.len());
        if linked && !label.is_empty() && text[from + length..].starts_with(')') && !text[..open].ends_with('!') {
            return Some((&text[..open], label, address, &text[from + length + 1..]));
        }
    }
    None
}

/// What goes to DeepL, and whether it is HTML. Links keep their addresses only as HTML; there
/// a line break must be a tag, because DeepL treats a raw one as a space.
fn prepare(text: &str) -> (String, bool) {
    let lower = text.to_ascii_lowercase();
    if lower.match_indices("<a ").any(|(at, _)| lower[at..].split('>').next().is_some_and(|tag| tag.contains("href"))) {
        return (text.to_owned(), true);
    }
    let mut rest = text;
    let mut html = String::new();
    while let Some((before, label, address, after)) = markdown_link(rest) {
        html.push_str(&format!("{}<a href=\"{}\">{}</a>", escape_html(before), escape_html(address), escape_html(label)));
        rest = after;
    }
    if html.is_empty() {
        return (text.to_owned(), false);
    }
    html.push_str(&escape_html(rest));
    (html.replace("\r\n", "\n").replace('\n', "<br>"), true)
}

/// Translated HTML as Markdown for the result screen: text and links, nothing else.
fn html_markdown(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("<a ") {
        let open = from + at;
        let (Some(tag), Some(end)) = (lower[open..].find('>'), lower[open..].find("</a>")) else { break };
        if tag >= end {
            break;
        }
        out.push_str(&plain_markdown(&shared::html_text(&html[from..open])));
        let label = plain_markdown(&ui::clean_line(&shared::html_text(&html[open + tag + 1..open + end]), 2000));
        let attributes = &html[open..open + tag];
        let address = lower[open..open + tag].find("href=").and_then(|h| {
            let value = &attributes[h + 5..];
            let value = match value.chars().next()? {
                quote @ ('"' | '\'') => value[1..].split(quote).next()?,
                _ => value.split_whitespace().next()?,
            };
            web::safe_link(&shared::unescape(value))
        });
        match address {
            Some(address) => out.push_str(&format!("[{label}]({})", address.replace('(', "%28").replace(')', "%29"))),
            None => out.push_str(&label),
        }
        from = open + end + 4;
    }
    out.push_str(&plain_markdown(&shared::html_text(&html[from..])));
    out
}

/// Markdown joins single line breaks, so each one becomes a paragraph.
fn plain_markdown(text: &str) -> String {
    ui::escape_markdown(&text.replace("\r\n", "\n")).replace('\n', "\n\n")
}

// ---- Transliteration ---------------------------------------------------------------------

/// Latin spelling of the alphabets among the target languages. Scripts without a letter-by-letter
/// spelling (Chinese, Japanese, Korean, Thai) are returned unchanged.
fn transliterate(text: &str) -> String {
    const LETTERS: &str = "а=a б=b в=v г=g ґ=g д=d е=e ё=yo є=ye ж=zh з=z и=i і=i ї=yi й=y к=k л=l м=m н=n о=o п=p р=r с=s т=t у=u ф=f х=kh ц=ts ч=ch ш=sh щ=shch ъ= ы=y ь= э=e ю=yu я=ya \
        α=a ά=a β=v γ=g δ=d ε=e έ=e ζ=z η=i ή=i θ=th ι=i ί=i ϊ=i ΐ=i κ=k λ=l μ=m ν=n ξ=x ο=o ό=o π=p ρ=r σ=s ς=s τ=t υ=y ύ=y ϋ=y ΰ=y φ=f χ=ch ψ=ps ω=o ώ=o \
        ا=a أ=a إ=i آ=a ب=b ت=t ث=th ج=j ح=h خ=kh د=d ذ=dh ر=r ز=z س=s ش=sh ص=s ض=d ط=t ظ=z ع=a غ=gh ف=f ق=q ك=k ل=l م=m ن=n ه=h ة=h و=w ؤ=w ي=y ئ=y ى=a ء= ؟=? ،=, \
        ä=ae ö=oe ü=ue ß=ss æ=ae ø=oe å=aa œ=oe à=a á=a â=a ã=a ą=a ā=a ă=a ç=c ć=c č=c ď=d đ=d è=e é=e ê=e ë=e ę=e ě=e ē=e ė=e ğ=g ģ=g ì=i í=i î=i ï=i ī=i į=i ı=i ķ=k ł=l ľ=l ĺ=l ļ=l ñ=n ń=n ň=n ņ=n ò=o ó=o ô=o õ=o ő=o ř=r ŕ=r ś=s š=s ş=s ș=s ť=t ţ=t ț=t ù=u ú=u û=u ů=u ű=u ū=u ų=u ý=y ÿ=y ź=z ż=z ž=z";
    static MAP: std::sync::OnceLock<std::collections::HashMap<char, &'static str>> = std::sync::OnceLock::new();
    let map = MAP.get_or_init(|| {
        LETTERS.split_whitespace().filter_map(|pair| pair.split_once('=')).filter_map(|(c, l)| Some((c.chars().next()?, l))).collect()
    });
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let lower = c.to_lowercase().next().unwrap_or(c);
        match map.get(&lower) {
            Some(latin) if lower != c => {
                let mut letters = latin.chars();
                out.extend(letters.next().into_iter().flat_map(char::to_uppercase));
                out.push_str(letters.as_str());
            }
            Some(latin) => out.push_str(latin),
            None => out.push(c),
        }
    }
    out
}

// ---- The engine --------------------------------------------------------------------------

struct Job<'a> {
    text: &'a str,
    source: &'a str,
    target: &'a str,
    formality: &'a str,
}

/// {"text": translation, "source": detected language, "html": is it HTML}
async fn translate(key: &str, job: Job<'_>) -> Result<Value, String> {
    let (text, html) = prepare(job.text);
    if text.len() > TEXT_LIMIT {
        return Err("The text is too long for one DeepL request. Translate it in smaller parts.".into());
    }
    let mut body = json!({"text": [text], "target_lang": job.target});
    if !job.source.is_empty() {
        body["source_lang"] = json!(job.source);
    }
    if matches!(job.formality, "prefer_more" | "prefer_less") {
        body["formality"] = json!(job.formality);
    }
    if html {
        body["tag_handling"] = json!("html");
    }
    let reply = web::Request::post(format!("{}/v2/translate", host(key)), body)
        .header("Authorization", format!("DeepL-Auth-Key {key}"))
        .timeout(30)
        .send()
        .await?;
    match reply.status {
        401 | 403 => return Err("DeepL rejected the API key. Check it in the extension settings.".into()),
        413 => return Err("The text is too long for one DeepL request. Translate it in smaller parts.".into()),
        429 => return Err("DeepL is receiving too many requests. Try again in a moment.".into()),
        456 => return Err("The character limit of your DeepL plan is used up".into()),
        _ => {}
    }
    let answer = reply.success()?.json()?;
    let first = &answer["translations"][0];
    let translation = first["text"].as_str().ok_or("DeepL answered in an unknown format")?;
    Ok(json!({"text": translation, "source": ui::text(first, "detected_source_language"), "html": html}))
}

fn key(preferences: &Value) -> &str {
    ui::text(preferences, "key").trim()
}

fn plain(result: &Value) -> String {
    match result["html"] == true {
        true => shared::html_text(ui::text(result, "text")).trim().to_owned(),
        false => ui::text(result, "text").to_owned(),
    }
}

async fn copy(ctx: &ExtensionContext, result: &Value) -> Result<(), String> {
    let mut params = json!({"text": plain(result)});
    if result["html"] == true {
        params["html"] = result["text"].clone();
    }
    ui::checked(ctx.host("host.clipboard.write", params).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

async fn paste(ctx: &ExtensionContext, result: &Value) -> Result<(), String> {
    let reply = if result["html"] == true {
        copy(ctx, result).await?;
        ctx.host("host.clipboard.paste", json!({})).await?
    } else {
        ctx.host("host.clipboard.pasteText", json!({"text": plain(result)})).await?
    };
    ui::checked(reply, "Tezbar could not paste the translation").map(|_| ())
}

/// The two "afterwards" settings: back to the first screen, close the launcher.
async fn leave(ctx: &ExtensionContext, preferences: &Value) {
    if preferences["returnToRootState"] == true && ctx.supports("navigation.session.v1") {
        let _ = ctx.pop_to_root(true).await;
    }
    if preferences["closeRaycastAfterTranslation"] == true {
        shared::hide(ctx).await;
    }
}

// ---- One-language commands ---------------------------------------------------------------

/// A finished translation on its way to the `index` command, which runs in the same process.
/// Launch data is limited to 16 KB and translations are not.
static HANDOVER: Mutex<Option<(String, Value)>> = Mutex::new(None);

async fn open_index(ctx: &ExtensionContext, result: Option<Value>) -> CoreResult {
    let mut context = json!({});
    if let Some(result) = result {
        let id = ui::View::default().callback("result", Value::Null);
        context["result"] = json!(id);
        *HANDOVER.lock().map_err(|_| "Could not show the translation")? = Some((id, result));
    }
    ctx.host("host.window.launchCommand", json!({"commandName": "index", "launchContext": context})).await
}

async fn source_text(ctx: &ExtensionContext, preferences: &Value) -> String {
    if preferences["source"] == "clipboard" {
        let text = shared::clipboard(ctx).await;
        return if text.trim().is_empty() { shared::selection(ctx).await } else { text };
    }
    let text = shared::selection(ctx).await;
    if text.trim().is_empty() { shared::clipboard(ctx).await } else { text }
}

async fn quick(ctx: &ExtensionContext, target: &str, payload: &Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if key(preferences).is_empty() {
        // The form explains how to get a key and links to the settings.
        open_index(ctx, None).await?;
        return Ok(sdk::no_view("Add your DeepL API key first"));
    }
    let argument = ui::text(&payload["argumentValues"], "text");
    let text = match argument.trim().is_empty() {
        true => source_text(ctx, preferences).await,
        false => argument.to_owned(),
    };
    if text.trim().is_empty() {
        return Err("Select or copy the text you want to translate".into());
    }
    let formality = ui::text(preferences, "defaultFormality");
    let result = translate(key(preferences), Job { text: &text, source: "", target, formality }).await?;
    match ui::text(preferences, "onTranslateAction") {
        "view" => {
            open_index(ctx, Some(result)).await?;
            Ok(sdk::no_view(""))
        }
        "paste" => {
            paste(ctx, &result).await?;
            Ok(sdk::no_view("Translation pasted"))
        }
        _ => {
            copy(ctx, &result).await?;
            leave(ctx, preferences).await;
            Ok(sdk::no_view("Translation copied"))
        }
    }
}

// ---- The form ----------------------------------------------------------------------------

fn setup(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Settings", "settings", Value::Null),
        view.action("Get a Free API Key", "open", "https://www.deepl.com/pro-api"),
    ];
    let markdown = "# Add your DeepL API key\n\nDeepcast translates with your own DeepL account; the free plan is enough. Copy the key from your DeepL account page into the settings of this extension, then run the command again.";
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    shared::finish(view, state, "Deepcast", root)
}

fn result_view(state: &mut Value) -> Value {
    let result = state["result"].clone();
    let mut view = ui::View::default();
    let actions = [
        view.action("Copy Translation", "copy", Value::Null),
        view.action("Paste Translation", "paste", Value::Null),
    ];
    let markdown = match result["html"] == true {
        true => html_markdown(ui::text(&result, "text")),
        false => plain_markdown(ui::text(&result, "text")),
    };
    let mut props = json!({"markdown": markdown, "actionIds": actions});
    if state["form"].is_object() {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let title = format!("Translated from {}", source_name(ui::text(&result, "source")).unwrap_or("an unknown language"));
    shared::finish(view, state, &title, ui::node("Detail", props, vec![]))
}

fn dropdown(id: &str, title: &str, value: &str, options: Vec<(&str, &str)>) -> Value {
    let items = options.into_iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "value": value}), items.collect())
}

fn form_view(state: &mut Value, preferences: &Value) -> Value {
    let form = state["form"].clone();
    let target = ui::text(&form, "to");
    let translation = if state["result"].is_object() { plain(&state["result"]) } else { String::new() };
    let mut view = ui::View::default();
    view.submit("Translate", "translate", Value::Null);
    if !translation.is_empty() {
        view.action("Copy Translation", "copy", Value::Null);
        view.action("Paste Translation", "paste", Value::Null);
        view.action("View Formatted Translation", "formatted", Value::Null);
    }
    view.submit("Switch Languages", "switch", Value::Null);
    let mut sources: Vec<(&str, &str)> = vec![("", "Detect")];
    for (_, code, _) in TARGETS {
        if !sources.iter().any(|(c, _)| *c == base(code)) {
            sources.push((base(code), source_name(base(code)).unwrap_or(code)));
        }
    }
    let mut to = dropdown("to", "To", target, TARGETS.iter().map(|(_, code, name)| (*code, *name)).collect());
    // The formality choice exists only for some languages, so a change draws the form again.
    to["props"]["actionId"] = json!(view.callback("target", Value::Null));
    let mut fields = vec![
        ui::node("Form.TextArea", json!({"id": "text", "title": "Text", "placeholder": "Enter or paste text here", "value": form["text"]}), vec![]),
        dropdown("from", "From", ui::text(&form, "from"), sources),
        ui::node("Form.Separator", json!({}), vec![]),
        to,
    ];
    if preferences["showFormalityConfig"] == true && FORMALITY.contains(&target) {
        let (more, less) = if target == "JA" { ("Polite", "Plain") } else { ("More Formal", "Less Formal") };
        let options = vec![("default", "Default"), ("prefer_more", more), ("prefer_less", less)];
        fields.push(dropdown("formality", "Formality", ui::text(&form, "formality"), options));
    }
    fields.push(ui::node("Form.TextArea", json!({"id": "translation", "title": "Translation", "value": translation}), vec![]));
    let status = match state["error"].as_str() {
        Some(error) => error.to_owned(),
        None if translation.is_empty() => String::new(),
        None => match source_name(ui::text(&state["result"], "source")) {
            Some(name) => format!("Translated from {name}"),
            None => "Translated".to_owned(),
        },
    };
    if !status.is_empty() {
        fields.push(ui::node("Form.Description", json!({"title": "Status", "text": status}), vec![]));
    }
    let latin = transliterate(&translation);
    let differs = latin != translation;
    if differs && preferences["showTransliteration"] != "never" {
        view.action("Copy Transliteration", "latin", latin.as_str());
    }
    let shown = match ui::text(preferences, "showTransliteration") {
        "never" => None,
        "always" => Some(if differs { latin.as_str() } else { "None for this text" }),
        _ => differs.then_some(latin.as_str()),
    };
    if let Some(text) = shown.filter(|_| !translation.is_empty()) {
        fields.push(ui::node("Form.Description", json!({"title": "Transliteration", "text": text}), vec![]));
    }
    shared::finish(view, state, "Translate", ui::node("Form", json!({}), fields))
}

/// The languages of the last translation come back, until the default target is changed.
async fn new_form(ctx: &ExtensionContext, preferences: &Value, text: String) -> Value {
    let default = Some(ui::text(preferences, "defaultTargetLanguage")).filter(|c| is_target(c)).unwrap_or("EN-US");
    let formality = match ui::text(preferences, "defaultFormality") {
        "" => "default",
        formality => formality,
    };
    let last = sdk::read_store(ctx, STORE).await.unwrap_or_default()["last"].take();
    if last["default"] == default && is_target(ui::text(&last, "to")) {
        return json!({"text": text, "from": last["from"], "to": last["to"], "formality": formality});
    }
    json!({"text": text, "from": "", "to": default, "formality": formality})
}

fn take_fields(state: &mut Value, payload: &Value) {
    for field in ["text", "from", "to", "formality"] {
        if let Some(value) = payload["formValues"][field].as_str() {
            state["form"][field] = json!(value);
        }
    }
}

async fn submit(ctx: &ExtensionContext, preferences: &Value, state: &mut Value) -> CoreResult {
    let form = state["form"].clone();
    let (text, source, target) = (ui::text(&form, "text"), ui::text(&form, "from"), ui::text(&form, "to"));
    state["error"] = Value::Null;
    state["result"] = Value::Null;
    if text.trim().is_empty() {
        state["error"] = json!("Enter the text you want to translate");
        return Ok(form_view(state, preferences));
    }
    if !is_target(target) {
        return Err("Choose a target language".into());
    }
    let formality = if FORMALITY.contains(&target) { ui::text(&form, "formality") } else { "" };
    let result = match translate(key(preferences), Job { text, source, target, formality }).await {
        Ok(result) => result,
        Err(error) => {
            state["error"] = json!(error);
            return Ok(shared::with_toast(form_view(state, preferences), &error, false));
        }
    };
    let last = json!({"from": source, "to": target, "default": preferences["defaultTargetLanguage"]});
    // Losing the remembered languages is no reason to lose the translation.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        store["last"] = last;
        Ok(())
    })
    .await;
    let (delivered, done) = match ui::text(preferences, "onTranslateAction") {
        "view" => (Ok(()), ""),
        "paste" => (paste(ctx, &result).await, "Translation pasted"),
        _ => (copy(ctx, &result).await, "Translation copied"),
    };
    let formatted = result["html"] == true;
    state["result"] = result;
    state["formatted"] = json!(formatted);
    let reply = if formatted { result_view(state) } else { form_view(state, preferences) };
    if let Err(error) = delivered {
        return Ok(shared::with_toast(reply, &error, false));
    }
    if done != "Translation pasted" {
        leave(ctx, preferences).await;
    }
    Ok(if done.is_empty() { reply } else { shared::with_toast(reply, done, true) })
}

fn switch(state: &mut Value, preferences: &Value) -> Value {
    let from = match ui::text(&state["result"], "source") {
        "" => ui::text(&state["form"], "from"),
        detected => detected,
    };
    let Some((_, target, _)) = TARGETS.iter().find(|(_, code, _)| base(code) == from) else {
        let message = "Choose a source language, or translate once so that DeepL detects it";
        return shared::with_toast(form_view(state, preferences), message, false);
    };
    let form = &state["form"];
    let swapped = json!({
        "from": base(ui::text(form, "to")),
        "to": target,
        "formality": form["formality"],
        "text": if state["result"].is_object() { json!(plain(&state["result"])) } else { form["text"].clone() },
    });
    let result = match state["result"].is_object() {
        true => json!({"text": form["text"], "source": base(ui::text(form, "to")), "html": false}),
        false => Value::Null,
    };
    state["form"] = swapped;
    state["result"] = result;
    state["error"] = Value::Null;
    form_view(state, preferences)
}

fn show(state: &mut Value, preferences: &Value) -> Value {
    if state["formatted"] == true { result_view(state) } else { form_view(state, preferences) }
}

async fn index(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if op == RUN {
        if let Some(id) = payload["launchContext"]["result"].as_str() {
            let waiting = HANDOVER.lock().map_err(|_| "Could not show the translation")?.take();
            if let Some((_, result)) = waiting.filter(|(waiting, _)| waiting == id) {
                state["result"] = result;
                state["formatted"] = json!(true);
                return Ok(result_view(state));
            }
        }
        if key(preferences).is_empty() {
            return Ok(setup(state));
        }
        state["form"] = new_form(ctx, preferences, shared::selection(ctx).await).await;
        return Ok(form_view(state, preferences));
    }
    if op != ACT {
        return Ok(sdk::unchanged());
    }
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(if state["form"].is_object() || state["formatted"] == true { show(state, preferences) } else { setup(state) });
    };
    match verb.as_str() {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "settings" => shared::open_settings(ctx).await,
        "latin" => {
            let reply = ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Transliteration copied").await?;
            leave(ctx, preferences).await;
            Ok(reply)
        }
        "copy" => {
            copy(ctx, &state["result"]).await?;
            leave(ctx, preferences).await;
            Ok(ui::hud("Translation copied"))
        }
        "paste" => {
            paste(ctx, &state["result"]).await?;
            Ok(ui::hud("Translation pasted"))
        }
        "formatted" | "back" => {
            state["formatted"] = json!(verb == "formatted");
            Ok(show(state, preferences))
        }
        "target" => {
            let code = payload["formValues"]["value"].as_str().unwrap_or_default();
            if !is_target(code) {
                return Err("Unknown target language".into());
            }
            state["form"]["to"] = json!(code);
            Ok(form_view(state, preferences))
        }
        "switch" => {
            take_fields(state, payload);
            Ok(switch(state, preferences))
        }
        _ => {
            take_fields(state, payload);
            submit(ctx, preferences, state).await
        }
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match TARGETS.iter().find(|(name, ..)| *name == command) {
        Some((_, target, _)) if op == RUN => quick(ctx, target, payload).await,
        Some(_) => Ok(sdk::unchanged()),
        None => index(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_decides_the_host() {
        assert_eq!(host("abc:fx"), "https://api-free.deepl.com");
        assert_eq!(host("abc"), "https://api.deepl.com");
        assert_eq!(host("a:fx:b"), "https://api.deepl.com");
    }

    #[test]
    fn source_languages_have_no_region() {
        assert_eq!(source_name("EN"), Some("English"));
        assert_eq!(source_name("PT"), Some("Portuguese"));
        assert_eq!(source_name("NB"), Some("Norwegian (Bokmål)"));
        assert_eq!(source_name("EN-GB"), None);
        assert_eq!(source_name(""), None);
    }

    #[test]
    fn plain_text_is_sent_as_it_is() {
        for text in ["One\n\n  two\r\n\tthree 😀", "a < b & c", "", "![x](https://a.com/x.png)", "[x](file)", "](", "[]( [ж](https://"] {
            assert_eq!(prepare(text), (text.to_owned(), false));
        }
    }

    #[test]
    fn links_survive_as_html_with_their_line_breaks() {
        assert_eq!(
            prepare("Read [the *docs*](https://a.com/x?a=1&b=2)\n& 1 < 2 [м](www.b.org)!"),
            ("Read <a href=\"https://a.com/x?a=1&amp;b=2\">the *docs*</a><br>&amp; 1 &lt; 2 <a href=\"www.b.org\">м</a>!".to_owned(), true)
        );
        let html = "see <A class=x HREF='https://a.com'>it</A>";
        assert_eq!(prepare(html), (html.to_owned(), true));
    }

    #[test]
    fn translated_html_becomes_safe_markdown() {
        let html = "Да<br>*x* <a href=\"https://a.com/?a=1&amp;b=(2)\"><b>тут</b></a> <a href='javascript:alert(1)'>no</a> &lt;end&gt;";
        assert_eq!(html_markdown(html), "Да\n\n\\*x\\* [тут](https://a.com/?a=1&b=%282%29) no \\<end\\>");
        assert_eq!(html_markdown("<a href=x"), "\\<a href=x");
        assert_eq!(html_markdown("</a> <a é"), " \\<a é");
    }

    #[test]
    fn letters_are_spelled_in_latin() {
        assert_eq!(transliterate("Щука Їжак 1"), "Shchuka Yizhak 1");
        assert_eq!(transliterate("Αθήνα, Grüße"), "Athina, Gruesse");
        assert_eq!(transliterate("漢字 한글 ok 😀"), "漢字 한글 ok 😀");
    }
}
