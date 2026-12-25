//! Asks a site whether a profile exists, in the way the Sherlock project describes each site.
use super::links;
use fancy_regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, time::Instant};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web::{Body, Request};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Signal {
    /// A status of 2xx means that the profile exists.
    Status,
    /// The page contains a certain text when it does not.
    Message,
    /// The site leads elsewhere when it does not.
    Redirect,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Check {
    pub signals: Vec<Signal>,
    /// Asked instead of the address of the profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_found_text: Vec<String>,
    /// The whole answer when nobody has the name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_found_body: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_found_status: Vec<u16>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub template: String,
    pub check: Check,
    pub pattern: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Found,
    NotFound,
    /// The site does not allow this name, so it was not asked.
    Invalid,
    /// The site refused to answer.
    Blocked,
    Error,
    /// Nothing can be asked; only opening the profile tells.
    Unchecked,
}

/// Diagnostics on the error output, when the settings ask for them.
#[derive(Clone, Copy, Default)]
pub struct Log {
    pub on: bool,
    pub strict: bool,
}

impl Log {
    pub fn of(preferences: &Value) -> Self {
        Self { on: preferences["verboseLogging"] == true, strict: preferences["strictRedaction"] == true }
    }

    fn line(self, status: Status, url: &str, began: Instant) {
        if self.on {
            let shown = if self.strict { url.split(['?', '#']).next().unwrap_or_default() } else { url };
            eprintln!("[check] {status:?} {shown} {} ms", began.elapsed().as_millis());
        }
    }
}

/// The patterns come from Python and JavaScript: `{,5}` means up to five, `\w` and `\d` are ASCII
/// only, and a `[` inside a class is only a bracket.
fn translated(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut chars = pattern.chars().peekable();
    let mut class = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => match (chars.next(), class) {
                (Some('w'), false) => out.push_str("[0-9A-Za-z_]"),
                (Some('w'), true) => out.push_str("0-9A-Za-z_"),
                (Some('d'), false) => out.push_str("[0-9]"),
                (Some('d'), true) => out.push_str("0-9"),
                (Some(next), _) => out.extend(['\\', next]),
                (None, _) => out.push('\\'),
            },
            '[' if class => out.push_str("\\["),
            '[' => {
                class = true;
                out.push('[');
                if let Some(not) = chars.next_if_eq(&'^') {
                    out.push(not);
                }
                // Right after the start this bracket belongs to the class.
                if chars.next_if_eq(&']').is_some() {
                    out.push_str("\\]");
                }
            }
            ']' if class => {
                class = false;
                out.push(']');
            }
            '{' if !class && chars.peek() == Some(&',') => out.push_str("{0"),
            other => out.push(other),
        }
    }
    out
}

/// Whether a name can exist on a site. A pattern that cannot be read forbids nothing.
pub fn fits(pattern: Option<&str>, name: &str) -> bool {
    let Some(regex) = pattern.and_then(|pattern| Regex::new(&translated(pattern)).ok()) else { return true };
    regex.is_match(name).unwrap_or(true)
}

/// Pages that ask whether the visitor is a robot. They say nothing about the profile.
const WALLS: [&str; 5] = [
    "<span id=\"challenge-error-text\">",
    "AwsWafIntegration.forceRefreshToken",
    "\"perimeterxIdentifiers\"",
    "body.no-js .challenge-running{display:none}",
    "Govt. of India decided to block",
];

fn verdict(check: &Check, status: u16, body: &str) -> Status {
    if matches!(status, 401 | 403 | 406 | 429 | 999) || WALLS.iter().any(|wall| body.contains(wall)) {
        return Status::Blocked;
    }
    let says_so = check.signals.contains(&Signal::Message)
        && (check.not_found_text.iter().any(|mark| body.contains(mark.as_str())) || check.not_found_body.as_deref() == Some(body.trim()));
    let gone = matches!(status, 404 | 410);
    let by_status = check.signals.iter().any(|signal| *signal != Signal::Message);
    // The site does not take this kind of request, or it failed. Neither says anything about the
    // profile. A check that only reads the page has no rule for other refusals.
    if status == 405 || (!says_so && (status >= 500 || (status >= 400 && !by_status && !gone))) {
        return Status::Error;
    }
    let refused = by_status && (!(200..300).contains(&status) || check.not_found_status.contains(&status));
    if gone || says_so || refused { Status::NotFound } else { Status::Found }
}

async fn answer(target: &Target, name: &str, url: &str) -> Option<(u16, String)> {
    let check = &target.check;
    let by_status = check.signals.iter().all(|signal| *signal == Signal::Status);
    let method = check.method.as_deref().unwrap_or(if by_status { "HEAD" } else { "GET" });
    let mut request = Request::new(method.parse().ok()?, url).timeout(10).limit(8 * 1024 * 1024).allow_http();
    if !check.signals.contains(&Signal::Redirect) {
        request = request.follow();
    }
    let mut mime = "application/json".to_owned();
    let mut agent = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:129.0) Gecko/20100101 Firefox/129.0".to_owned();
    for (key, value) in &check.headers {
        match key.to_ascii_lowercase().as_str() {
            "content-type" => mime.clone_from(value),
            "user-agent" => agent.clone_from(value),
            // The client writes these itself.
            "accept-encoding" | "content-length" | "host" => {}
            _ => request = request.header(key, value),
        }
    }
    request = request.header("User-Agent", agent);
    if let Some(body) = &check.body {
        // The name is placed inside a JSON text.
        let quoted = Value::from(name).to_string();
        request = request.body(Body::Bytes(body.replace(links::MARK, quoted.trim_matches('"')).into_bytes(), mime));
    }
    let reply = request.send().await.ok()?;
    Some((reply.status, reply.text()))
}

pub async fn ask(target: &Target, profile: &str, log: Log) -> Status {
    let name = links::clean(profile);
    if !fits(target.pattern.as_deref(), name) {
        return Status::Invalid;
    }
    let template = target.check.probe_url.as_ref().unwrap_or(&target.template);
    let url = template.replace(links::MARK, &sdk::encode_component(name));
    let began = Instant::now();
    let status = answer(target, name, &url).await.map_or(Status::Error, |(status, body)| verdict(&target.check, status, &body));
    log.line(status, &url, began);
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_of_other_languages_are_read() {
        let cases = [
            ("^[a-zA-Z0-9](?:[a-zA-Z0-9]|-(?=[a-zA-Z0-9])){0,38}$", "a-b", "a--b"),
            ("^(?!-)[a-zA-Z0-9_.-]{2,255}(?<!\\.)$", "ab.c", "ab."),
            ("^(?! )[\\w -]{1,12}(?<! )$", "a b", "жук"),
            ("^[^/]{,3}$", "abc", "abcd"),
            ("^[][a]+$", "[a]", "b"),
            ("^((?!\\.).)*$", "ab", "a.b"),
            ("^\\d{2}$", "12", "٣٤"),
        ];
        for (pattern, good, bad) in cases {
            assert!(Regex::new(&translated(pattern)).is_ok(), "{pattern}");
            assert!(fits(Some(pattern), good) && !fits(Some(pattern), bad), "{pattern}");
        }
        assert!(fits(None, "🎉") && fits(Some("("), "x"));
    }

    #[test]
    fn answers_are_judged() {
        let check = |signals: &[Signal]| Check { signals: signals.to_vec(), not_found_text: vec!["nobody".into()], ..Check::default() };
        let status = check(&[Signal::Status]);
        for (code, expected) in [
            (200, Status::Found),
            (404, Status::NotFound),
            (302, Status::NotFound),
            (400, Status::NotFound),
            (403, Status::Blocked),
            (999, Status::Blocked),
            (405, Status::Error),
            (503, Status::Error),
        ] {
            assert_eq!(verdict(&status, code, "nobody"), expected, "{code}");
        }
        let message = check(&[Signal::Message]);
        for (code, body, expected) in [
            (200, "hello", Status::Found),
            (200, "nobody here", Status::NotFound),
            (500, "nobody", Status::NotFound),
            (400, "no rule", Status::Error),
            (404, "", Status::NotFound),
            (200, "<span id=\"challenge-error-text\">", Status::Blocked),
        ] {
            assert_eq!(verdict(&message, code, body), expected, "{code} {body}");
        }
        let empty = Check { signals: vec![Signal::Message], not_found_body: Some("[]".into()), ..Check::default() };
        assert_eq!((verdict(&empty, 200, " []\n"), verdict(&empty, 200, "[1]")), (Status::NotFound, Status::Found));
        let special = Check { signals: vec![Signal::Status], not_found_status: vec![202], ..Check::default() };
        assert_eq!(verdict(&special, 202, ""), Status::NotFound);
    }
}
