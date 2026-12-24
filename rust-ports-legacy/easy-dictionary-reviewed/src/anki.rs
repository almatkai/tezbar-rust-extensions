use crate::http;
use crate::storage::pref_str;
use reqwest::header::HeaderMap;
use serde_json::{json, Value};
use url::Url;

const DEFAULT_ANKI_URL: &str = "http://127.0.0.1:8765";
const DEFAULT_ANKI_DECK: &str = "Easydict";
const ANKI_MODEL_NAME: &str = "Easydict";

pub fn normalize_anki_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let with_scheme = if trimmed.is_empty() {
        DEFAULT_ANKI_URL.to_string()
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let url = Url::parse(&with_scheme).map_err(|_| "Invalid AnkiConnect URL")?;
    if url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Invalid AnkiConnect URL".into());
    }
    if !http::is_loopback(&url) && url.scheme() != "https" {
        return Err("AnkiConnect URL must be loopback HTTP or HTTPS".into());
    }
    #[cfg(feature = "fixture-network")]
    if let Some(origin) = http::fixture_origin()? {
        if !raw.trim().is_empty() && http::is_loopback(&url) {
            return Ok(url);
        }
        return origin.join("anki").map_err(|_| "Invalid Anki fixture URL".into());
    }
    Ok(url)
}

pub fn resolve_deck_name(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        DEFAULT_ANKI_DECK
    } else {
        trimmed
    }
}

async fn invoke_anki(url: Url, action: &str, params: Value) -> Result<Value, String> {
    let body = json!({"action": action, "version": 6, "params": params});
    let resp = http::post_json("AnkiConnect", url, HeaderMap::new(), &body, None).await?;
    if let Some(err) = resp["error"].as_str().filter(|s| !s.is_empty()) {
        return Err(format!("AnkiConnect error: {err}"));
    }
    Ok(resp["result"].clone())
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn extract_translation_and_explanation(fav: &Value) -> (String, String) {
    let mut translations = Vec::new();
    let mut explanations = Vec::new();

    if let Some(services) = fav["services"].as_array() {
        for s in services {
            let label = s["serviceLabel"].as_str().unwrap_or("Service");
            if s["kind"] == "translation" {
                if let Some(text) = s["translation"].as_str().filter(|t| !t.trim().is_empty()) {
                    translations.push(text.trim().to_string());
                }
            } else if s["kind"] == "dictionary" {
                let mut lines = Vec::new();
                if let Some(exps) = s["explanations"].as_array() {
                    for e in exps {
                        if let Some(line) = e.as_str().filter(|l| !l.trim().is_empty()) {
                            lines.push(escape_html(line));
                        }
                    }
                }
                if !lines.is_empty() {
                    explanations.push(format!("<b>{}</b><br>{}", escape_html(label), lines.join("<br>")));
                }
            }
        }
    }

    (
        translations.first().cloned().unwrap_or_default(),
        explanations.join("<br><br>"),
    )
}

pub async fn add_favorites_to_anki(favorites: &[Value], prefs: &Value) -> Result<String, String> {
    if favorites.is_empty() {
        return Err("No favorite words to send to Anki".into());
    }
    let url = normalize_anki_url(pref_str(prefs, "ankiConnectUrl"))?;
    let deck = resolve_deck_name(pref_str(prefs, "ankiDeckName"));

    invoke_anki(url.clone(), "createDeck", json!({"deck": deck})).await?;
    let models = invoke_anki(url.clone(), "modelNames", json!({})).await?;
    let has_model = models
        .as_array()
        .is_some_and(|arr| arr.iter().any(|m| m.as_str() == Some(ANKI_MODEL_NAME)));
    if !has_model {
        let css = ".card { font-family: sans-serif; font-size: 20px; text-align: center; }\n.word { font-size: 32px; font-weight: 600; }\n.phonetic { opacity: 0.7; }\n.explanation { text-align: left; font-size: 15px; margin-top: 12px; }";
        invoke_anki(
            url.clone(),
            "createModel",
            json!({
                "modelName": ANKI_MODEL_NAME,
                "inOrderFields": ["Word", "Phonetic", "Translation", "Explanation", "Audio"],
                "css": css,
                "cardTemplates": [{
                    "Name": "Recognition",
                    "Front": "<div class=\"word\">{{Word}}</div><div class=\"phonetic\">{{Phonetic}}</div>{{Audio}}",
                    "Back": "{{FrontSide}}<hr><div class=\"translation\">{{Translation}}</div><div class=\"explanation\">{{Explanation}}</div>"
                }]
            }),
        )
        .await?;
    }

    let mut notes = Vec::new();
    for fav in favorites {
        let word = fav["word"].as_str().unwrap_or("").trim();
        if word.is_empty() {
            continue;
        }
        let phonetic = fav["phonetic"].as_str().unwrap_or("");
        let (translation, explanation) = extract_translation_and_explanation(fav);
        notes.push(json!({
            "deckName": deck,
            "modelName": ANKI_MODEL_NAME,
            "fields": {
                "Word": escape_html(word),
                "Phonetic": escape_html(phonetic),
                "Translation": escape_html(&translation).replace('\n', "<br>"),
                "Explanation": explanation,
                "Audio": ""
            },
            "options": {
                "allowDuplicate": false,
                "duplicateScope": "deck"
            },
            "tags": ["easydict"]
        }));
    }

    if notes.is_empty() {
        return Err("No valid favorite entries to export".into());
    }

    let result = invoke_anki(url, "addNotes", json!({"notes": notes})).await?;
    let arr = result.as_array().cloned().unwrap_or_default();
    let added = arr.iter().filter(|v| !v.is_null()).count();
    let skipped = arr.len().saturating_sub(added);
    Ok(format!("Anki ({deck}): added {added}, skipped/existing {skipped}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_anki_url_and_deck() {
        assert_eq!(
            normalize_anki_url("").unwrap().as_str(),
            "http://127.0.0.1:8765/"
        );
        assert_eq!(
            normalize_anki_url("127.0.0.1:9999/").unwrap().as_str(),
            "http://127.0.0.1:9999/"
        );
        assert_eq!(resolve_deck_name(""), "Easydict");
        assert_eq!(resolve_deck_name("  Vocab  "), "Vocab");
    }
}
