//! Finds one-time codes in the e-mails of the last ten minutes.
use super::{cli, when};
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_port_kit::ui;

const WINDOW: i64 = 10 * 60;
const MAILS: usize = 20;
const CODES: usize = 50;
/// Characters shown on each side of a code, so that it can be told from an order number.
const AROUND: usize = 40;
/// Parts of words, so that “passcode” and “Sicherheitscode” count.
const PARTS: [&str; 9] = ["code", "verif", "one-time", "one time", "authenticat", "验证码", "驗證碼", "認証", "인증"];
const WORDS: [&str; 5] = ["otp", "pin", "2fa", "mfa", "totp"];

/// Where the words are that announce a code: start and end, in characters of the lower-case text.
fn announcements(letters: &[char]) -> Vec<(usize, usize)> {
    let mut found = vec![];
    let edge = |at: Option<usize>| at.and_then(|at| letters.get(at)).is_none_or(|c| !c.is_alphanumeric());
    for (words, whole) in [(PARTS.as_slice(), false), (WORDS.as_slice(), true)] {
        for word in words {
            let word: Vec<char> = word.chars().collect();
            for (start, window) in letters.windows(word.len()).enumerate() {
                let end = start + word.len();
                if window == word && (!whole || (edge(start.checked_sub(1)) && edge(Some(end)))) {
                    found.push((start, end));
                }
            }
        }
    }
    found
}

/// Lower case, one character for one, so that places stay the same.
fn lower(text: &str) -> Vec<char> {
    text.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

pub fn announced(subject: &str) -> bool {
    !announcements(&lower(subject)).is_empty()
}

/// Numbers of five to eight digits that are not part of a longer word: start and end.
fn numbers(letters: &[char]) -> Vec<(usize, usize)> {
    let mut found = vec![];
    let word = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
    let mut at = 0;
    while at < letters.len() {
        if !word(&letters[at]) {
            at += 1;
            continue;
        }
        let end = letters[at..].iter().position(|c| !word(c)).map_or(letters.len(), |length| at + length);
        if (5..=8).contains(&(end - at)) && letters[at..end].iter().all(char::is_ascii_digit) {
            found.push((at, end));
        }
        at = end;
    }
    found
}

/// The numbers in a text with the words around them, the likeliest code first: the one closest to an
/// announcing word, and after that word rather than before it.
fn ranked(body: &str) -> Vec<(String, String)> {
    let kept = |word: &&str| {
        let low = word.to_lowercase();
        !(low.contains("://") || low.starts_with("www.") || (low.contains('@') && low.contains('.')))
    };
    let line = ui::bounded(body, 200_000).split_whitespace().filter(kept).collect::<Vec<_>>().join(" ");
    let letters: Vec<char> = line.chars().collect();
    let words = announcements(&lower(&line));
    let mut found: Vec<(usize, (usize, usize))> = numbers(&letters)
        .into_iter()
        .map(|(start, end)| {
            let distance = words.iter().map(|word| if start >= word.1 { start - word.1 } else { word.0.saturating_sub(end) + 1 }).min();
            (distance.unwrap_or(usize::MAX), (start, end))
        })
        .collect();
    found.sort_by_key(|(distance, _)| *distance);
    let mut codes: Vec<(String, String)> = vec![];
    for (_, (start, end)) in found {
        let code: String = letters[start..end].iter().collect();
        if !codes.iter().any(|(known, _)| *known == code) {
            codes.push((code, context(&letters, start, end)));
        }
    }
    codes
}

fn context(letters: &[char], start: usize, end: usize) -> String {
    let mut from = start.saturating_sub(AROUND);
    let mut to = (end + AROUND).min(letters.len());
    // Whole words only.
    while from > 0 && from < start && !letters[from - 1].is_whitespace() {
        from += 1;
    }
    while to < letters.len() && to > end && !letters[to].is_whitespace() {
        to -= 1;
    }
    let middle: String = letters[from..to].iter().collect();
    format!("{}{}{}", if from > 0 { "…" } else { "" }, middle.trim(), if to < letters.len() { "…" } else { "" })
}

/// Every code of the last minutes, newest e-mail first, as `{code, context, subject, from, date, id}`.
pub async fn recent(preferences: &Value) -> Result<Vec<Value>, Fault> {
    let answer = cli::run(preferences, &["search".into(), cli::option("filter", "newer_than:1d")], 60).await?;
    let since = chrono::Utc::now().timestamp() - WINDOW;
    let mut mails: Vec<(i64, Value)> = kit::array(&answer["emails"])
        .iter()
        // A comment of the team has its text in the place of the subject.
        .filter(|mail| mail["is_comment"] != true && announced(text(mail, "subject")))
        .filter_map(|mail| Some((when(text(mail, "date"))?.timestamp(), mail.clone())))
        .filter(|(at, _)| *at >= since)
        .collect();
    mails.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    mails.truncate(MAILS);
    let preferences = Arc::new(preferences.clone());
    let found = kit::fan_out(mails, 4, |(_, mail)| {
        let preferences = preferences.clone();
        async move {
            let subject: Vec<char> = text(&mail, "subject").chars().collect();
            let codes = if let Some((start, end)) = numbers(&subject).first() {
                vec![(subject[*start..*end].iter().collect(), String::new())]
            } else {
                let id = kit::id(&mail["id"]);
                let thread = cli::run(&preferences, &["thread".into(), id.clone()], 60).await?;
                let message = kit::array(&thread["messages"]).iter().find(|message| kit::id(&message["id"]) == id);
                ranked(message.map_or("", |message| text(message, "body")))
            };
            let about = |(code, context): (String, String)| json!({"code": code, "context": context, "subject": mail["subject"], "from": mail["from"], "date": mail["date"], "id": mail["id"]});
            Ok::<_, Fault>(codes.into_iter().map(about).collect::<Vec<_>>())
        }
    })
    .await;
    // One unread e-mail makes the answer incomplete, and the missing code might be the wanted one.
    let mut all = vec![];
    for codes in found {
        all.extend(codes?);
    }
    all.truncate(CODES);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_that_announce_a_code() {
        for subject in ["Your code", "Ihr Sicherheitscode", "Verify your email", "One-time password", "PIN: 12345", "您的验证码", "2FA"] {
            assert!(announced(subject), "{subject}");
        }
        for subject in ["", "Spinning class", "Happy birthday 🎉", "Shopping list", "Встреча"] {
            assert!(!announced(subject), "{subject}");
        }
    }

    #[test]
    fn the_number_closest_to_the_word_comes_first() {
        let body = "Order 5551234 from https://x.example/99999 was placed.\nYour login code is 482913. It ends in 10 minutes. Ask 77777@mail.example, ZIP 90210.";
        let codes: Vec<String> = ranked(body).into_iter().map(|(code, _)| code).collect();
        assert_eq!(codes, ["482913", "5551234", "90210"]);
        assert_eq!(ranked("Код 123456 для входа 🙂")[0], ("123456".into(), "Код 123456 для входа 🙂".into()));
        assert!(ranked("1234 123456789 ab12345 no").is_empty() && ranked("").is_empty());
        assert_eq!(ranked("code 11111 and 11111").len(), 1);
    }

    #[test]
    fn the_context_has_whole_words() {
        let (_, context) = ranked(&format!("{} code 482913 {}", "слово ".repeat(30), "word ".repeat(30))).remove(0);
        assert!(context.starts_with("…слово") && context.ends_with("word…") && context.contains("code 482913 word"), "{context}");
    }
}
