//! Korean Spell Checker: the checker of Pusan National University and Nara Infotech.
use crate::shared::{self, list, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{Body, Request}};

const SERVICE: &str = "https://nara-speller.co.kr/old_speller/results";
const WEBSITE: &str = "https://nara-speller.co.kr/speller/";
/// The service checks about this many characters at once.
const CHUNK: usize = 1000;
const LONGEST: usize = 10_000;

/// Cuts a text at white space into parts that the service accepts. The parts joined are the text.
fn chunks(text: &str) -> Vec<&str> {
    let mut parts = vec![];
    let mut rest = text;
    while let Some((limit, _)) = rest.char_indices().nth(CHUNK) {
        let space = rest[..limit].rfind(char::is_whitespace).filter(|at| *at > limit / 2);
        // The white space goes to the next part, which starts at a character boundary either way.
        let (part, tail) = rest.split_at(space.unwrap_or(limit));
        parts.push(part);
        rest = tail;
    }
    parts.push(rest);
    parts
}

/// The pages of an answer: checked text and errors. No errors is an answer of its own.
fn pages(html: &str) -> Result<Vec<Value>, String> {
    if let Some(at) = html.find("data = [") {
        let data = &html[at + "data = ".len()..];
        let first = serde_json::Deserializer::from_str(data).into_iter::<Value>().next();
        if let Some(Ok(Value::Array(pages))) = first {
            return Ok(pages);
        }
    }
    let words = html.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.contains("오류를 찾지 못했습니다") {
        return Ok(vec![]);
    }
    Err("The spell checker sent an unexpected answer. Try again later.".into())
}

fn solid(text: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    text.char_indices().filter(|(_, c)| !c.is_whitespace())
}

/// Where a word stands after `skip` other characters. White space does not count, because the
/// service changes line breaks.
fn locate(text: &str, skip: usize, word: &str) -> Option<(usize, usize)> {
    let mut found = solid(text).skip(skip);
    let mut range = None;
    for (_, wanted) in solid(word) {
        let (at, c) = found.next().filter(|(_, c)| *c == wanted)?;
        range = Some((range.map_or(at, |(start, _)| start), at + c.len_utf8()));
    }
    range
}

/// The first `units` UTF-16 units of a text, which is how the service counts.
fn prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, c)| {
        used += c.len_utf16();
        used > units
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

/// The errors of one part with their place in the whole text, which starts `offset` bytes earlier.
fn errors(part: &str, offset: usize, pages: &[Value]) -> Vec<Value> {
    let (mut found, mut before, mut next) = (vec![], 0, 0);
    let total = solid(part).count();
    for page in pages {
        let checked = ui::text(page, "str");
        for error in list(&page["errInfo"]) {
            let word = ui::text(error, "orgStr").trim();
            let start = error["start"].as_u64().unwrap_or(0) as usize;
            let expected = before + solid(prefix(checked, start)).count();
            let place = (expected >= next).then(|| locate(part, expected, word)).flatten().map(|range| (expected, range));
            let place = place.or_else(|| (next..total).find_map(|skip| Some((skip, locate(part, skip, word)?))));
            let Some((skip, (start, end))) = place else { continue };
            next = skip + solid(word).count();
            let candidates = ui::text(error, "candWord").split('|').map(str::trim).filter(|word| !word.is_empty());
            found.push(json!({
                "start": offset + start,
                "end": offset + end,
                "words": candidates.take(20).collect::<Vec<_>>(),
                "help": ui::bounded(shared::html_text(ui::text(error, "help")).trim(), 4000),
            }));
        }
        before += solid(checked).count();
    }
    found
}

async fn check(text: &str) -> Result<Vec<Value>, String> {
    let (mut found, mut offset) = (vec![], 0);
    for part in chunks(text) {
        if !part.trim().is_empty() {
            let fields = vec![("text1".to_owned(), part.replace('\n', "\r\n"))];
            let request = Request::post(SERVICE, Value::Null).body(Body::Form(fields)).follow().timeout(20);
            let reply = request.send().await?.success()?;
            found.extend(errors(part, offset, &pages(&reply.text())?));
        }
        offset += part.len();
    }
    Ok(found)
}

fn span(error: &Value) -> (usize, usize) {
    (error["start"].as_u64().unwrap_or(0) as usize, error["end"].as_u64().unwrap_or(0) as usize)
}

/// The text with every chosen word in place.
fn corrected(text: &str, errors: &[Value]) -> String {
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for error in errors {
        let (start, end) = span(error);
        let Some(word) = error["chosen"].as_str() else { continue };
        if let Some(kept) = text.get(at..start) {
            out.push_str(kept);
            out.push_str(word);
            at = end;
        }
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

fn around(text: &str, start: usize, end: usize) -> String {
    let (head, tail) = (text.get(..start).unwrap_or_default(), text.get(end..).unwrap_or_default());
    let from = head.char_indices().rev().nth(59).map_or(0, |(at, _)| at);
    let to = tail.char_indices().nth(60).map_or(tail.len(), |(at, _)| at);
    format!(
        "{}{}**{}**{}{}",
        if from > 0 { "…" } else { "" },
        ui::escape_markdown(&ui::clean_line(&head[from..], 400)) + if head.ends_with(char::is_whitespace) { " " } else { "" },
        ui::escape_markdown(text.get(start..end).unwrap_or_default()),
        if tail.starts_with(char::is_whitespace) { " " } else { "" }.to_owned() + &ui::escape_markdown(&ui::clean_line(&tail[..to], 400)),
        if to < tail.len() { "…" } else { "" },
    )
}

fn form_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.submit("Check Spelling", "check", Value::Null);
    let site = view.action("Open Website", "open", WEBSITE);
    let fields = vec![shared::field("TextArea", "text", "Text", json!({"value": ui::text(state, "text"), "placeholder": "Korean text to check"}))];
    let root = shared::form(&[submit, site], fields);
    shared::finish(view, state, "Korean Spell Checker", root)
}

fn common_actions(view: &mut View, text: &str) -> Vec<String> {
    let copy = view.action("Copy Original Text", "copy", text);
    shared::shortcut(view, &copy, true, "c");
    let post = view.action("Open in X", "post", Value::Null);
    shared::shortcut(view, &post, false, "t");
    vec![copy, post, view.action("Open Website", "open", WEBSITE)]
}

fn result_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let text = ui::text(state, "text").to_owned();
    let errors = list(&state["errors"]).to_vec();
    if errors.is_empty() {
        let actions = common_actions(&mut view, &text);
        let hint = "The checker does not find every error, so read the text once more before you send it.";
        let mut root = ui::node("List", json!({}), vec![shared::empty("No errors found", hint, &actions)]);
        shared::back(&mut view, &mut root);
        return shared::finish(view, state, "Korean Spell Checker", root);
    }
    let mut rows = vec![];
    for (index, error) in errors.iter().enumerate() {
        let (start, end) = span(error);
        let word = text.get(start..end).unwrap_or_default();
        let chosen = error["chosen"].as_str();
        let candidates: Vec<_> = list(&error["words"]).iter().filter_map(Value::as_str).collect();
        let mut actions = vec![];
        for (number, candidate) in candidates.iter().enumerate().filter(|(_, word)| chosen != Some(**word)) {
            let pick = view.action(&format!("Use \"{candidate}\""), "choose", json!([index, candidate]));
            if number < 9 {
                shared::shortcut(&mut view, &pick, false, &(number + 1).to_string());
            }
            actions.push(pick);
        }
        if chosen.is_some() {
            let keep = view.action(&format!("Keep \"{}\"", ui::clean_line(word, 60)), "choose", json!([index, null]));
            shared::shortcut(&mut view, &keep, false, "0");
            actions.push(keep);
        }
        let all = view.action("Use First Suggestion Everywhere", "all", Value::Null);
        let copy = view.action("Copy Corrected Text", "copy-corrected", Value::Null);
        shared::shortcut(&mut view, &copy, false, "return");
        actions.extend([all, copy]);
        actions.extend(common_actions(&mut view, &text));
        let note = if candidates.is_empty() { "no suggestions".to_owned() } else { shared::count(candidates.len(), "suggestion") };
        let subtitle = chosen.map(|word| format!("→ {word}")).unwrap_or_default();
        let mut row = ui::list_item(&format!("e-{index}"), &ui::clean_line(word, 300), &subtitle, Some(&note), actions);
        let mut markdown = format!("{}\n", around(&text, start, end));
        for candidate in &candidates {
            let mark = if chosen == Some(*candidate) { " ✓" } else { "" };
            markdown.push_str(&format!("\n- {}{mark}", ui::escape_markdown(candidate)));
        }
        let help = ui::text(error, "help");
        if !help.is_empty() {
            markdown.push_str(&format!("\n\n---\n\n{}", shared::paragraphs(help)));
        }
        shared::with_detail(&mut row, &markdown);
        rows.push(row);
    }
    let title = shared::count(errors.len(), "possible error");
    let mut root = ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Search errors"}), vec![ui::section(&title, rows)]);
    shared::back(&mut view, &mut root);
    shared::finish(view, state, "Korean Spell Checker", root)
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == RUN {
        *state = json!({"text": ui::bounded(&shared::selection(ctx).await, 60_000)});
        return Ok(form_view(state));
    }
    if op != ACT {
        return Ok(sdk::unchanged());
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::basic(ctx, &verb, &data).await {
        return done;
    }
    let current = || corrected(ui::text(state, "text"), list(&state["errors"]));
    match verb.as_str() {
        "check" => {
            let text = ui::bounded(&ui::text(&payload["formValues"], "text").replace("\r\n", "\n"), 60_000);
            if text.trim().is_empty() {
                return Err("Enter the text to check".into());
            }
            if text.chars().count() > LONGEST {
                return Err("The checker takes at most 10,000 characters at once".into());
            }
            state["errors"] = json!(check(&text).await?);
            state["text"] = json!(text);
        }
        "copy-corrected" => return ui::copy_text(ctx, &current(), "Corrected text copied").await,
        "post" => {
            let url = format!("https://twitter.com/intent/tweet?text={}", sdk::encode_component(&current()));
            if url.len() > 4000 {
                return Err("This text is too long for a post on X".into());
            }
            return ui::open_url(ctx, &url).await;
        }
        "choose" => {
            let index = data[0].as_u64().unwrap_or(u64::MAX) as usize;
            if let Some(error) = state["errors"].get_mut(index) {
                error["chosen"] = data[1].clone();
            }
        }
        "all" => {
            for error in shared::array(state, "errors") {
                if error["chosen"].is_null() {
                    error["chosen"] = error["words"][0].clone();
                }
            }
        }
        _ => return Ok(form_view(state)),
    }
    Ok(result_view(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(text: &str, found: Value) -> String {
        format!("<script>\n\tdata = {};\n\tdata = eval(data);</script>", json!([{"str": text, "errInfo": found, "idx": 0}]))
    }

    #[test]
    fn answers_are_read() {
        let page = answer("외않되요?", json!([{"orgStr": "외않되요", "start": 0, "end": 4, "candWord": "왜 안 돼요|"}]));
        assert_eq!(pages(&page).unwrap()[0]["str"], "외않되요?");
        assert!(pages("<td>맞춤법과 문법 오류를 찾지\n\t\t못했습니다.<br>").unwrap().is_empty());
        for odd in ["", "data = [", "data = [1", "<html>busy</html>"] {
            assert!(pages(odd).is_err(), "{odd}");
        }
    }

    #[test]
    fn errors_are_found_in_the_original_text() {
        // The service returns one "\r" for a line break, and an emoji counts as two units.
        let text = "😀 사과\n\n사람 입니다. 사과";
        let page = json!({"str": "😀 사과\r\r사람 입니다. 사과", "errInfo": [
            {"orgStr": "사람 입니다", "start": 7, "end": 13, "candWord": "사람입니다", "help": "a<br/>b &lt;c&gt;"},
            {"orgStr": "사과", "start": 15, "end": 17, "candWord": "배|감"},
            {"orgStr": "없다", "start": 0, "end": 2, "candWord": "x"},
        ]});
        let mut found = errors(text, 0, &[page]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0]["help"], "a\nb <c>");
        assert_eq!(corrected(text, &found), text);
        for error in &mut found {
            error["chosen"] = error["words"][0].clone();
        }
        assert_eq!(corrected(text, &found), "😀 사과\n\n사람입니다. 배");
    }

    #[test]
    fn a_moved_error_is_found_by_its_word() {
        let page = json!({"str": "", "errInfo": [{"orgStr": "둘", "start": 900, "end": 901, "candWord": "2"}]});
        assert_eq!(span(&errors("하나 둘 셋", 5, &[page])[0]), (12, 15));
    }

    #[test]
    fn long_texts_are_cut_at_spaces() {
        for text in ["", "가", &"가나다 ".repeat(1500), &"가".repeat(2500), &"😀\n".repeat(1001)] {
            let parts = chunks(text);
            assert_eq!(parts.concat(), *text);
            assert!(parts.iter().all(|part| part.chars().count() <= CHUNK));
        }
    }

    #[test]
    fn the_surroundings_are_short_and_plain() {
        let text = format!("{} *b* {}", "가".repeat(100), "나".repeat(100));
        let shown = around(&text, 301, 304);
        assert!(shown.starts_with('…') && shown.ends_with('…') && shown.contains(" **\\*b\\*** "), "{shown}");
        assert!(shown.chars().count() < 140);
    }
}
