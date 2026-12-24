//! DLmoji: text to emojis and back, and emojis that fit a word, in English and Chinese.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use scraper::{Html, Selector};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{Body, Request}};

const STORE: &str = "dlmoji";
/// The emoji names and keywords of Unicode, as published by Emojibase.
const DATA: &str = "https://cdn.jsdelivr.net/npm/emojibase-data@16.0.3";
const RELATED: usize = 10;

fn chinese(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fa5}').contains(&c))
}

fn emoji_part(c: char) -> bool {
    matches!(c, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}' | '\u{20e3}' | '\u{2190}'..='\u{2bff}' | '\u{1f000}'..='\u{1fbff}'
        | '\u{e0020}'..='\u{e007f}' | '©' | '®' | '™' | '‼' | '⁉' | '〰' | '〽' | '㊗' | '㊙')
}

fn only_emojis(text: &str) -> bool {
    text.chars().any(|c| !c.is_whitespace()) && text.chars().all(|c| c.is_whitespace() || emoji_part(c))
}

/// Emojis can be written with and without the sign that asks for a colored picture.
fn bare(emoji: &str) -> String {
    emoji.replace(['\u{fe0e}', '\u{fe0f}'], "")
}

/// How well an emoji fits one word. A name counts more than a keyword.
fn fits(entry: &Value, word: &str) -> u32 {
    let term = |term: &str, name: bool| {
        let term = term.to_lowercase();
        if term == word {
            if name { 12 } else { 9 }
        } else if name && term.split(|c: char| !c.is_alphanumeric()).any(|part| part == word) {
            7
        } else if chinese(word) && term.chars().count() > 1 && word.contains(&term) {
            5
        } else if (word.chars().count() > 2 || chinese(word)) && term.starts_with(word) {
            3
        } else {
            0
        }
    };
    let tags = list(&entry["tags"]).iter().filter_map(Value::as_str).map(|tag| term(tag, false)).max().unwrap_or(0);
    tags.max(term(ui::text(entry, "label"), true))
}

/// The emojis in the text itself, or the ones whose name and keywords fit its words best.
fn related(data: &Value, text: &str) -> Vec<Value> {
    let known = list(data).iter().filter(|entry| !ui::text(entry, "unicode").is_empty());
    let mut found: Vec<(u32, &Value)> = if only_emojis(text) {
        let text = bare(text);
        let mut found: Vec<_> = known.filter_map(|entry| Some((text.find(&bare(ui::text(entry, "unicode")))?, entry))).collect();
        // Longer sequences first: the family before each of its members.
        found.sort_by_key(|(at, entry)| (*at, usize::MAX - ui::text(entry, "unicode").len()));
        found.into_iter().map(|(_, entry)| (1, entry)).collect()
    } else {
        let lower = text.to_lowercase();
        let mut words: Vec<_> = lower.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).take(20).collect();
        if words.len() > 1 {
            // Words like "a" and "I" would find the emojis for single letters.
            words.retain(|word| word.len() > 1);
        }
        known.map(|entry| (words.iter().map(|word| fits(entry, word)).sum(), entry)).collect()
    };
    found.retain(|(score, _)| *score > 0);
    found.sort_by_key(|(score, _)| u32::MAX - score);
    found
        .iter()
        .take(RELATED)
        .map(|(_, entry)| {
            let emoji = ui::text(entry, "unicode");
            let tags: Vec<_> = list(&entry["tags"]).iter().filter_map(Value::as_str).collect();
            json!({"title": shared::capitalize(ui::text(entry, "label")), "emoji": emoji, "copies": [emoji], "tags": tags, "code": ui::text(entry, "hexcode")})
        })
        .collect()
}

fn service_key(html: &str) -> Option<String> {
    let page = Html::parse_document(html);
    let input = Selector::parse("#apiKey").ok()?;
    let element = page.select(&input).next()?;
    let value = element.value().attr("value").map(str::to_owned).unwrap_or_else(|| element.text().collect());
    let value = value.trim().to_owned();
    (!value.is_empty() && value.len() <= 200 && value.bytes().all(|byte| byte.is_ascii_graphic())).then_some(value)
}

/// EmojiTranslate gives every visitor of its page a public key that changes from time to time.
async fn page_key(ctx: &ExtensionContext, renew: bool) -> Result<String, String> {
    let saved = sdk::read_store(ctx, STORE).await?;
    if let Some(key) = saved["key"].as_str().filter(|_| !renew) {
        return Ok(key.to_owned());
    }
    let page = Request::get("https://emojitranslate.com/").follow().send().await?.success()?;
    let key = service_key(&page.text()).ok_or("EmojiTranslate has changed its website")?;
    let saved = key.clone();
    shared::change(ctx, STORE, move |data| {
        data["key"] = json!(saved);
        Ok(())
    })
    .await?;
    Ok(key)
}

async fn translate(ctx: &ExtensionContext, text: &str, from: &str, to: &str) -> Result<Value, String> {
    for renew in [false, true] {
        let key = page_key(ctx, renew).await?;
        let fields = [("d", text), ("f", from), ("t", to), ("o", "ft01-"), ("k", &key)];
        let fields = fields.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
        let reply = Request::post("https://api.emojitranslate.com/", Value::Null).body(Body::Form(fields)).send().await?;
        let answer = reply.text().replace(['\u{200b}', '\u{feff}', '\u{2060}'], "");
        let answer = ui::bounded(answer.trim(), 8000);
        if reply.ok() && !answer.is_empty() {
            return Ok(json!({"title": "Emoji Translate", "emoji": answer, "copies": [answer]}));
        }
        if reply.status >= 500 {
            reply.success()?;
        }
    }
    Err("no answer for this text".into())
}

/// Chinese to English with the user's own Baidu application, because Deepmoji reads English.
async fn english(state: &Value, text: &str) -> Result<String, String> {
    let (id, secret) = (shared::pref(state, "baiduAppId"), shared::pref(state, "baiduAppSecret"));
    if id.is_empty() || secret.is_empty() {
        return Err("Chinese text needs your own Baidu app ID and secret in the extension settings".into());
    }
    let salt = shared::now().to_string();
    let sign = shared::md5(&format!("{id}{text}{salt}{secret}"));
    let fields = [("q", text), ("from", "auto"), ("to", "en"), ("appid", id), ("salt", &salt), ("sign", &sign)];
    let fields = fields.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
    let request = Request::post("https://fanyi-api.baidu.com/api/trans/vip/translate", Value::Null).body(Body::Form(fields));
    let reply = request.json().await?;
    match ui::text(&reply["trans_result"][0], "dst") {
        "" => Err(format!("Baidu could not translate the text (error {})", ui::clean_line(ui::text(&reply, "error_code"), 20))),
        translated => Ok(translated.to_owned()),
    }
}

fn feelings(reply: &Value) -> Result<Value, String> {
    let mut scores: Vec<_> = list(&reply["emoji"][0])
        .iter()
        .map(|score| (score["prob"].as_f64().unwrap_or(0.0), ui::clean_line(ui::text(score, "emoji"), 40)))
        .filter(|(_, emoji)| !emoji.is_empty())
        .collect();
    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    let best: Vec<_> = scores.into_iter().take(5).map(|(_, emoji)| emoji).collect();
    if best.is_empty() {
        return Err("the Deepmoji service sent no emojis".into());
    }
    let all = best.join(" ");
    let mut copies = vec![all.clone()];
    if best.len() > 1 {
        copies.extend(best);
    }
    Ok(json!({"title": "Emotion Analysis", "emoji": all, "copies": copies}))
}

async fn deepmoji(state: &Value, text: &str) -> Result<Value, String> {
    let url = shared::pref(state, "deepmojiURL");
    let url = if url.contains("://") { url.to_owned() } else { format!("http://{url}") };
    let text = if chinese(text) { english(state, text).await? } else { text.to_owned() };
    let request = Request::post(url, json!({"sentences": [text]})).allow_http();
    feelings(&request.json().await?)
}

async fn find(ctx: &ExtensionContext, state: &mut Value) -> Result<(), String> {
    let text = ui::text(state, "query").to_owned();
    for key in ["translated", "related", "failed"] {
        state[key] = json!([]);
    }
    if text.is_empty() {
        return Ok(());
    }
    let (emojis, zh) = (only_emojis(&text), chinese(&text));
    let language = if emojis {
        // Emojis are translated into the language that was used last.
        let recent = sdk::read_store(ctx, STORE).await?;
        if recent["recent"] == "zh" { "zh" } else { "en" }
    } else {
        let language = if zh { "zh" } else { "en" };
        shared::change(ctx, STORE, move |data| {
            data["recent"] = json!(language);
            Ok(())
        })
        .await?;
        language
    };
    let both = shared::on(state, "useBidirectTranslate");
    let wanted = if emojis { both } else { shared::on(state, "useEmojiTranslate") || (zh && both) };
    let state_now = &*state;
    let translation = async {
        let (from, to) = if emojis { ("emoji", language) } else { (language, "emoji") };
        if wanted { Some(translate(ctx, &text, from, to).await) } else { None }
    };
    let analysis = async {
        if emojis || shared::pref(state_now, "deepmojiURL").is_empty() { None } else { Some(deepmoji(state_now, &text).await) }
    };
    let dictionary = async {
        if !shared::on(state_now, "useEmojiAll") {
            return None;
        }
        let url = format!("{DATA}/{language}/compact.json");
        Some(shared::cached(ctx, &format!("emojis-16.0.3-{language}.json"), &url).await)
    };
    let (translation, analysis, dictionary) = tokio::join!(translation, analysis, dictionary);
    let (mut translated, mut failed) = (vec![], vec![]);
    for (name, result) in [("Emoji Translate", translation), ("Emotion Analysis", analysis)] {
        match result {
            Some(Ok(row)) => translated.push(row),
            Some(Err(error)) => failed.push(format!("{name}: {error}")),
            None => {}
        }
    }
    match dictionary {
        Some(Ok(data)) => state["related"] = json!(related(&data, &text)),
        Some(Err(error)) => failed.push(format!("Related Emojis: {error}")),
        None => {}
    }
    state["translated"] = json!(translated);
    state["failed"] = json!(failed);
    Ok(())
}

fn links(item: &Value) -> Option<(String, String)> {
    let code = ui::text(item, "code");
    let emoji = sdk::encode_component(ui::text(item, "emoji"));
    (!code.is_empty()).then(|| {
        let code = code.split('-').next().unwrap_or(code).to_lowercase();
        (format!("https://www.emojiall.com/en/emoji/{emoji}"), format!("https://www.emojiall.com/en/code/{code}"))
    })
}

fn copy_actions(view: &mut View, item: &Value) -> Vec<String> {
    let mut actions = vec![];
    for (index, text) in list(&item["copies"]).iter().filter_map(Value::as_str).take(6).enumerate() {
        let short: String = text.chars().take(40).collect();
        let copy = view.action(&format!("Copy {short}"), "emoji", text);
        if index > 0 {
            shared::shortcut(view, &copy, false, &index.to_string());
        }
        actions.push(copy);
    }
    actions
}

fn details_view(state: &mut Value, item: &Value) -> Value {
    let mut view = View::default();
    let mut actions = copy_actions(&mut view, item);
    let title = ui::text(item, "title");
    let tags: Vec<_> = list(&item["tags"]).iter().filter_map(Value::as_str).collect();
    let mut facts = vec![shared::label("Detail", "Code", ui::text(item, "code"))];
    if !tags.is_empty() {
        facts.push(shared::tags("Detail", "Keywords", tags.iter().copied()));
    }
    if let Some((page, code)) = links(item) {
        actions.push(view.action("Open in Browser", "open", page.as_str()));
        for (title, text, target) in [("Basic", "Detail Page", page), ("Advanced Usage", "Unicode Information", code)] {
            facts.push(ui::node("Detail.Metadata.Link", json!({"title": title, "text": text, "target": target}), vec![]));
        }
    }
    let mut root = shared::detail(&format!("# {}  {}", ui::text(item, "emoji"), ui::escape_markdown(title)), &actions);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    shared::back(&mut view, &mut root);
    shared::finish(view, state, title, root)
}

fn show(state: &mut Value) -> Value {
    if state["item"].is_object() {
        let item = state["item"].clone();
        return details_view(state, &item);
    }
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let mut body = vec![];
    for (title, key) in [("Translate", "translated"), ("Related Emojis", "related")] {
        let mut rows = vec![];
        for (index, item) in list(&state[key]).iter().enumerate() {
            let mut actions = copy_actions(&mut view, item);
            if let Some((page, _)) = links(item) {
                let details = view.action("View Description", "details", item.clone());
                shared::shortcut(&mut view, &details, false, "enter");
                let open = view.action("Open in Browser", "open", page);
                shared::shortcut(&mut view, &open, false, ".");
                actions.extend([details, open]);
            }
            rows.push(ui::list_item(&format!("{key}-{index}"), ui::text(item, "title"), ui::text(item, "emoji"), None, actions));
        }
        if !rows.is_empty() {
            body.push(ui::section(title, rows));
        }
    }
    let failed = list(&state["failed"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
    if body.is_empty() {
        body.push(if !failed.is_empty() {
            shared::trouble(&mut view, "Nothing could be translated", &failed)
        } else if query.is_empty() {
            shared::empty("Type something to translate", "Text in English or Chinese becomes emojis, and emojis become text.", &[])
        } else {
            shared::empty("No emojis found", "Try other words, or switch on more sources in the extension settings.", &[])
        });
    }
    let partly = !failed.is_empty() && body.iter().any(|node| node["type"] == "List.Section");
    let root = shared::search_list(&query, "Text or emojis to translate", body);
    let reply = shared::finish(view, state, "DLmoji", root);
    if partly { shared::with_toast(reply, &failed, false) } else { reply }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::basic(ctx, &verb, &data).await {
        return done;
    }
    match verb.as_str() {
        "emoji" => {
            let copied = shared::basic(ctx, "copy", &data).await.unwrap_or_else(|| Ok(sdk::unchanged()))?;
            if !shared::on(state, "isAutomaticPaste") {
                return Ok(copied);
            }
            let pasted = shared::basic(ctx, "paste", &data).await.unwrap_or_else(|| Ok(sdk::unchanged()));
            return pasted.map_err(|_| "Copied, but Tezbar could not paste into the active app".into());
        }
        "details" => state["item"] = data,
        "back" => state["item"] = Value::Null,
        "retry" => find(ctx, state).await?,
        _ => {}
    }
    Ok(show(state))
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"prefs": payload["preferences"]});
            shared::typed(payload, state, 2000);
        }
        SEARCH => {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            shared::typed(payload, state, 2000);
        }
        ACT => return act(ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    find(ctx, state).await?;
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Value {
        json!([
            {"unicode": "🇦", "label": "regional indicator A", "hexcode": "1F1E6"},
            {"unicode": "🐱", "label": "cat face", "hexcode": "1F431", "tags": ["pet", "face"]},
            {"unicode": "🐈", "label": "cat", "hexcode": "1F408", "tags": ["pet"]},
            {"unicode": "❤️", "label": "red heart", "hexcode": "2764", "tags": ["love"]},
            {"unicode": "😀", "label": "嘿嘿", "hexcode": "1F600", "tags": ["笑脸", "开心"]},
        ])
    }

    fn emojis(text: &str) -> Vec<String> {
        related(&data(), text).iter().map(|item| ui::text(item, "emoji").to_owned()).collect()
    }

    #[test]
    fn the_best_fitting_emojis_come_first() {
        assert_eq!(emojis("Cat"), ["🐈", "🐱"]);
        assert_eq!(emojis("a pet, with LOVE!"), ["🐱", "🐈", "❤️"]);
        assert_eq!(emojis("a"), ["🇦"]);
        assert_eq!(emojis("今天很开心"), ["😀"]);
        assert_eq!(emojis("❤ 🐱"), ["❤️", "🐱"]);
        for nothing in ["", "дом", "!!!", "xyz"] {
            assert!(emojis(nothing).is_empty(), "{nothing}");
        }
        assert!(related(&Value::Null, &"cat ".repeat(5000)).is_empty());
    }

    #[test]
    fn text_and_emojis_are_told_apart() {
        for text in ["😀", "👩‍👩‍👧 ❤️", "👍🏽", "🏴󠁧󠁢󠁥󠁮󠁧󠁿"] {
            assert!(only_emojis(text), "{text}");
        }
        for text in ["", " ", "a 😀", "12", "дом", "猫"] {
            assert!(!only_emojis(text), "{text}");
        }
        assert!(chinese("a 猫") && !chinese("ねこ"));
    }

    #[test]
    fn the_page_key_is_read() {
        assert_eq!(service_key("<input type='hidden' id=\"apiKey\" value=' ab12 '>").as_deref(), Some("ab12"));
        assert_eq!(service_key("<span id=apiKey>x-1</span>").as_deref(), Some("x-1"));
        for page in ["", "<input id=apiKey value=''>", "<input id=apiKey value='a b'>"] {
            assert_eq!(service_key(page), None);
        }
    }

    #[test]
    fn feelings_are_sorted() {
        let reply = json!({"emoji": [[{"emoji": "😢", "prob": 0.1}, {"emoji": "😀", "prob": 0.7}, {"prob": 1}]]});
        assert_eq!(feelings(&reply).unwrap()["copies"], json!(["😀 😢", "😀", "😢"]));
        assert!(feelings(&json!({"emoji": []})).is_err());
    }
}
