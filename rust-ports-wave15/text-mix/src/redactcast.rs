//! RedactCast: replaces private data in the clipboard with placeholders and puts it back later.
use crate::{secrets, shared::{self, RUN}};
use regex::{Regex, RegexBuilder};
use serde_json::{json, Map, Value};
use std::{collections::HashMap, sync::OnceLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const RULES_URL: &str = "https://redactcast-api.themax98000.workers.dev/v1/rules";
/// What each placeholder of the last masking stands for. This is the private data itself.
const MAPPING: &str = "mapping";
const RULES: &str = "rules";
const MAX_RULES: usize = 2000;
const MAX_TERM: usize = 500;

struct Rule {
    pattern: Regex,
    kind: String,
}

fn built_in() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let rules = [
            ("EMAIL", r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}"),
            // Before phone numbers, so that a long address is not read as one.
            ("IP", r"\b[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}\b"),
            ("PHONE", r"(?:\+?[0-9]{1,3}[-.\s]?)?\(?[0-9]{3}\)?[-.\s]?[0-9]{3}[-.\s]?[0-9]{4}"),
        ];
        rules
            .into_iter()
            .filter_map(|(kind, pattern)| Some(Rule { pattern: Regex::new(pattern).ok()?, kind: kind.into() }))
            .collect()
    })
}

/// A placeholder name from the team's list, without anything that would break "[NAME_1]".
fn kind(raw: &str) -> String {
    let name: String = raw.trim().chars().take(40).map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    if name.chars().any(char::is_alphanumeric) { name } else { "TERM".into() }
}

/// The team's terms as literal text; nothing from the server is ever used as a pattern.
fn team_rules(saved: &Value) -> Vec<Rule> {
    let rules = saved["rules"].as_array().into_iter().flatten();
    rules
        .filter_map(|rule| {
            let term = regex::escape(ui::text(rule, "value"));
            let pattern = RegexBuilder::new(&term).case_insensitive(true).build().ok()?;
            Some(Rule { pattern, kind: kind(ui::text(rule, "kind")) })
        })
        .collect()
}

/// Every placeholder that occurs in the text and is known, with its position.
fn placeholders<'a>(text: &'a str, known: &'a Map<String, Value>) -> Vec<(usize, &'a str, &'a str)> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(open) = text[at..].find('[') {
        let start = at + open;
        // No placeholder is longer than this.
        let end = text[start..].char_indices().take(64).find(|(_, c)| *c == ']').map(|(n, _)| start + n + 1);
        let hit = end.and_then(|end| known.get_key_value(&text[start..end]));
        if let Some((token, original)) = hit.and_then(|(k, v)| Some((k.as_str(), v.as_str()?))) {
            found.push((start, token, original));
            at = start + token.len();
        } else {
            at = start + 1;
        }
    }
    found
}

/// The masked text and what the placeholders in it stand for. Placeholders from `before` that
/// are still in the text keep their meaning.
fn mask(text: &str, team: &[Rule], before: &Map<String, Value>) -> (String, Map<String, Value>, usize) {
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    let mut taken = vec![false; text.len()];
    for (start, token, _) in placeholders(text, before) {
        taken[start..start + token.len()].fill(true);
    }
    for rule in team.iter().chain(built_in()) {
        for hit in rule.pattern.find_iter(text).filter(|hit| !hit.is_empty()) {
            // An earlier rule may already cover a part of it; the rest is still private.
            let mut from = hit.start();
            while from < hit.end() {
                let to = from + taken[from..hit.end()].iter().take_while(|used| !**used).count();
                // Separators left over between two parts say nothing.
                let telling = || text.get(from..to).is_some_and(|part| part.chars().any(char::is_alphanumeric));
                if to - from == hit.len() || telling() {
                    spans.push((from, to, rule.kind.as_str()));
                }
                from = to + 1;
            }
            taken[hit.range()].fill(true);
        }
    }
    spans.sort_unstable();
    let mut mapping: Map<String, Value> =
        placeholders(text, before).into_iter().map(|(_, token, original)| (token.to_owned(), json!(original))).collect();
    let mut tokens: HashMap<(&str, &str), String> = HashMap::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, kind) in &spans {
        let original = &text[*start..*end];
        let token = tokens.entry((*kind, original)).or_insert_with(|| loop {
            let count = counts.entry(*kind).or_default();
            *count += 1;
            let token = format!("[{kind}_{count}]");
            // A text can already contain such a placeholder.
            if !text.contains(&token) {
                break token;
            }
        });
        out.push_str(&text[at..*start]);
        out.push_str(token);
        mapping.insert(token.clone(), json!(original));
        at = *end;
    }
    out.push_str(&text[at..]);
    (out, mapping, spans.len())
}

fn restore(text: &str, known: &Map<String, Value>) -> (String, usize) {
    let found = placeholders(text, known);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, token, original) in &found {
        out.push_str(&text[at..*start]);
        out.push_str(original);
        at = start + token.len();
    }
    out.push_str(&text[at..]);
    (out, found.len())
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let text = shared::clipboard(ctx).await?;
    if text.is_empty() {
        return Err("The clipboard is empty or holds no text".into());
    }
    Ok(text)
}

async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(drop)
}

async fn mask_clipboard(ctx: &ExtensionContext) -> CoreResult {
    let text = clipboard(ctx).await?;
    // Masking without the team's terms would look complete and not be.
    let rules = secrets::load(ctx, RULES)
        .await
        .map_err(|reason| format!("{reason}. Run Force Sync Team Rules to load them again."))?;
    let before = match secrets::load(ctx, MAPPING).await {
        Ok(saved) => saved.as_object().cloned().unwrap_or_default(),
        Err(_) => {
            secrets::remove(ctx, MAPPING).await?;
            Map::new()
        }
    };
    let work = move || mask(&text, &team_rules(&rules), &before);
    let (masked, mapping, hits) = tokio::task::spawn_blocking(work).await.map_err(|_| "Masking was interrupted")?;
    if hits == 0 {
        return Ok(sdk::no_view("Nothing to mask: no email, phone number, IP address or team term found"));
    }
    // Saved first: a masked text must never exist without its way back.
    secrets::update(ctx, MAPPING, move |saved| {
        *saved = Value::Object(mapping);
        Ok(())
    })
    .await?;
    copy(ctx, &masked).await?;
    Ok(sdk::no_view(&format!("Clipboard masked: {}", count(hits, "place", "places"))))
}

async fn restore_clipboard(ctx: &ExtensionContext) -> CoreResult {
    let text = clipboard(ctx).await?;
    let saved = secrets::load(ctx, MAPPING).await?;
    let known = saved.as_object().filter(|known| !known.is_empty()).ok_or("Nothing was masked yet. Run Mask Clipboard first.")?;
    let (restored, hits) = restore(&text, known);
    if hits == 0 {
        return Ok(sdk::no_view("No placeholders from the last masking in the clipboard"));
    }
    copy(ctx, &restored).await?;
    Ok(sdk::no_view(&format!("Original data restored: {}", count(hits, "place", "places"))))
}

async fn sync(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let key = shared::preference(payload, "teamApiKey");
    if key.is_empty() {
        secrets::remove(ctx, RULES).await?;
        return Ok(sdk::no_view("No Team API Key in the extension settings. Only the built-in rules are used."));
    }
    let answer = web::Request::get(RULES_URL).bearer(key).json().await?;
    let list = answer.as_array().ok_or("The rules came in an unknown form. The earlier rules are kept.")?;
    let rules: Vec<Value> = list
        .iter()
        .filter_map(|rule| {
            // Older answers call the term "pattern".
            let term = rule["value"].as_str().or_else(|| rule["pattern"].as_str())?.trim();
            (!term.is_empty() && term.len() <= MAX_TERM).then(|| json!({"value": term, "kind": ui::text(rule, "tokenType")}))
        })
        .take(MAX_RULES)
        .collect();
    let (kept, skipped) = (rules.len(), list.len() - rules.len());
    // An unreadable earlier list must not block a new one.
    if secrets::load(ctx, RULES).await.is_err() {
        secrets::remove(ctx, RULES).await?;
    }
    secrets::update(ctx, RULES, move |saved| {
        *saved = json!({"rules": rules});
        Ok(())
    })
    .await?;
    let mut message = format!("{} loaded", count(kept, "team rule", "team rules"));
    if skipped > 0 {
        message.push_str(&format!(", {skipped} skipped because they are empty or too long"));
    }
    Ok(sdk::no_view(&message))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    match (op, command) {
        (RUN, "mask-clipboard") => mask_clipboard(ctx).await,
        (RUN, "rehydrate-clipboard") => restore_clipboard(ctx).await,
        (RUN, "force-sync-rules") => sync(ctx, payload).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(terms: &[(&str, &str)]) -> Vec<Rule> {
        let rules: Vec<_> = terms.iter().map(|(value, kind)| json!({"value": value, "kind": kind})).collect();
        team_rules(&json!({"rules": rules}))
    }

    fn round_trip(text: &str, team: &[Rule]) -> String {
        let (masked, mapping, _) = mask(text, team, &Map::new());
        assert_eq!(restore(&masked, &mapping).0, text);
        masked
    }

    #[test]
    fn private_data_is_numbered_by_kind() {
        let text = "Пиши ann@example.com или bob@example.org, ann@example.com, +1 415-555-0100, 10.0.0.12 👋";
        assert_eq!(round_trip(text, &[]), "Пиши [EMAIL_1] или [EMAIL_2], [EMAIL_1], [PHONE_1], [IP_1] 👋");
        assert_eq!(round_trip("nothing here", &[]), "nothing here");
        assert_eq!(round_trip("", &[]), "");
    }

    #[test]
    fn a_team_term_is_literal_and_ignores_case() {
        let team = team(&[("Project (Titan)+", "PROJECT"), (".*", "x y"), ("ТАЙНА", "--")]);
        assert_eq!(round_trip("project (titan)+ and Project (Titan)+", &team), "[PROJECT_1] and [PROJECT_2]");
        assert_eq!(round_trip("a .* b тайна", &team), "a [x_y_1] b [TERM_1]");
    }

    #[test]
    fn a_term_inside_an_address_does_not_expose_the_rest() {
        let masked = round_trip("mail titan.dev@acme.example now", &team(&[("titan", "PROJECT")]));
        assert_eq!(masked, "mail [PROJECT_1][EMAIL_1] now");
    }

    #[test]
    fn placeholders_in_the_text_are_not_reused() {
        let (masked, mapping, _) = mask("[EMAIL_1] is a@b.example", &[], &Map::new());
        assert_eq!(masked, "[EMAIL_1] is [EMAIL_2]");
        assert_eq!(restore(&masked, &mapping).0, "[EMAIL_1] is a@b.example");
    }

    #[test]
    fn masking_twice_can_still_be_undone() {
        let (first, mapping, _) = mask("a@b.example", &[], &Map::new());
        let (second, mapping, hits) = mask(&format!("{first} and c@d.example"), &[], &mapping);
        assert_eq!((second.as_str(), hits), ("[EMAIL_1] and [EMAIL_2]", 1));
        assert_eq!(restore(&second, &mapping).0, "a@b.example and c@d.example");
    }

    #[test]
    fn restoring_reads_whole_placeholders_once() {
        let known = json!({"[EMAIL_1]": "[EMAIL_10]", "[EMAIL_10]": "$1 ten", "[A_1]": "x"});
        let (text, hits) = restore("[[EMAIL_1] [EMAIL_10] [EMAIL_2] [A_1] [", known.as_object().unwrap());
        assert_eq!((text.as_str(), hits), ("[[EMAIL_10] $1 ten [EMAIL_2] x [", 3));
    }
}
