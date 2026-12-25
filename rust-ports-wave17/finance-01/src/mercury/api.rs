//! Requests to Mercury, its amounts and its names.
use crate::{kit::{self, text}, money};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::time::Instant;
use tezbar_port_kit::{ui, web::{Reply, Request}};

pub const API: &str = "https://api.mercury.com/api/v1";
pub const TOKENS: &str = "https://app.mercury.com/settings/tokens";
const PAGES: usize = 50;

/// One organization. Mercury gives a token for each of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Login {
    pub id: String,
    pub token: String,
    pub org: String,
    pub name: String,
    pub kind: String,
}

/// Why a request failed. The message never holds the token or an address.
#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    /// The HTTP status, or 0 when no answer came.
    pub status: u16,
    pub message: String,
}

impl Refusal {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }

    pub fn json(&self, login: &Login, what: &str) -> Value {
        json!({"login": login.id, "name": login.name, "what": what, "auth": self.status == 401, "message": self.message})
    }
}

/// How to ask. The two settings only change what is written to the log.
#[derive(Clone, Copy, Default)]
pub struct Mercury {
    verbose: bool,
    strict: bool,
}

/// What Mercury itself says about a refused request, or the general reason.
fn refused(reply: Reply) -> Refusal {
    let status = reply.status;
    let reason = reply.json().map(|answer| ui::clean_line(text(&answer["errors"], "message"), 300)).unwrap_or_default();
    if !reason.is_empty() && status < 500 {
        return Refusal::new(status, reason);
    }
    let fault = kit::judge(reply, "Mercury").err().map_or_else(|| "Mercury sent something unexpected.".into(), |fault| fault.message);
    Refusal::new(status, fault)
}

/// The part of a path that may be written to the log.
fn logged(path: &str, strict: bool) -> &str {
    if strict { path.split('?').next().unwrap_or_default() } else { path }
}

impl Mercury {
    pub fn new(preferences: &Value) -> Self {
        Self { verbose: preferences["verboseLogging"] == true, strict: preferences["strictRedaction"] == true }
    }

    pub fn log(self, line: &str) {
        if self.verbose {
            eprintln!("[Mercury] {}", ui::clean_line(line, 2000));
        }
    }

    pub async fn get(self, token: &str, path: &str) -> Result<Value, Refusal> {
        let began = Instant::now();
        // Treasury takes about ten seconds to answer.
        let asked = kit::read(|| Request::get(format!("{API}{path}")).bearer(token).header("Accept", "application/json").limit(16 * 1024 * 1024).timeout(30)).await;
        let answer = asked.map_err(|error| Refusal::new(0, error)).and_then(|reply| if reply.ok() { reply.json().map_err(|_| Refusal::new(0, "Mercury sent something unreadable. Try again later.")) } else { Err(refused(reply)) });
        let result = answer.as_ref().map_or_else(|refusal| format!("{} {}", refusal.status, refusal.message), |_| "ok".into());
        self.log(&format!("GET {} -> {result} ({} ms)", logged(path, self.strict), began.elapsed().as_millis()));
        answer
    }

    /// A list that comes in pages.
    pub async fn pages(self, token: &str, path: &str, name: &str) -> Result<Vec<Value>, Refusal> {
        let (mut all, mut cursor) = (vec![], String::new());
        for _ in 0..PAGES {
            let sign = if path.contains('?') { '&' } else { '?' };
            let page = if cursor.is_empty() { path.to_owned() } else { format!("{path}{sign}start_after={}", segment(&cursor)) };
            let mut answer = self.get(token, &page).await?;
            match kit::take(&mut answer, name) {
                Value::Array(rows) => all.extend(rows),
                Value::Null if answer.is_object() => {}
                _ => return Err(Refusal::new(0, "Mercury sent something unexpected. Try again later.")),
            }
            let next = kit::id(&answer["page"]["nextPage"]);
            if next.is_empty() || next == cursor {
                break;
            }
            cursor = next;
        }
        Ok(all)
    }

    pub async fn accounts(self, token: &str) -> Result<Vec<Value>, Refusal> {
        self.pages(token, "/accounts?limit=1000", "accounts").await
    }

    /// Something only some organizations have. The others get a 403.
    async fn optional(self, token: &str, path: &str) -> Result<Vec<Value>, Refusal> {
        match self.pages(token, path, "accounts").await {
            Err(refusal) if refusal.status == 403 => Ok(vec![]),
            answer => answer,
        }
    }

    pub async fn credit(self, token: &str) -> Result<Vec<Value>, Refusal> {
        self.optional(token, "/credit").await
    }

    pub async fn treasury(self, token: &str) -> Result<Vec<Value>, Refusal> {
        self.optional(token, "/treasury").await
    }

    pub async fn cards(self, token: &str) -> Result<Vec<Value>, Refusal> {
        self.pages(token, "/cards", "cards").await
    }
}

pub fn segment(id: &str) -> String {
    tezbar_extension_sdk::encode_component(id)
}

/// An amount in cents.
pub fn cents(value: &Value) -> i64 {
    money::from_json(value, 2).unwrap_or(0)
}

pub fn dollars(cents: i64) -> String {
    money::write(cents, &money::currency("USD"))
}

fn size(cents: i64) -> String {
    dollars(cents.checked_abs().unwrap_or(i64::MAX))
}

/// The number of a fund without the "cusip:" Mercury puts before it.
pub fn fund(id: &str) -> String {
    let bare = id.get(..6).filter(|start| start.eq_ignore_ascii_case("cusip:")).and_then(|_| id.get(6..));
    ui::clean_line(bare.unwrap_or(id), 40)
}

/// "−$6.75" or "+$1,900.00".
pub fn signed(cents: i64) -> String {
    format!("{}{}", if cents < 0 { '−' } else { '+' }, size(cents))
}

/// "$1,235", for the menu bar.
pub fn whole(cents: i64) -> String {
    money::write(cents, &money::Style { digits: 0, ..money::currency("USD") })
}

/// "interestPosted" as "Interest Posted".
pub fn words(raw: &str) -> String {
    let mut out = String::new();
    for sign in raw.chars().take(200) {
        if sign.is_ascii_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        if out.is_empty() { out.extend(sign.to_uppercase()) } else { out.push(sign) }
    }
    ui::clean_line(&out, 200)
}

pub fn label(account: &Value) -> String {
    let name = [text(account, "nickname"), text(account, "name")].into_iter().find(|name| !name.trim().is_empty()).unwrap_or("Account");
    ui::clean_line(name, 200)
}

pub fn card_label(card: &Value) -> String {
    let name = [text(card, "nickname"), text(card, "nameOnCard")].into_iter().find(|name| !name.trim().is_empty()).unwrap_or("Card");
    format!("{} ••{}", ui::clean_line(name, 200), ui::clean_line(text(card, "lastFour"), 8))
}

/// The name of an organization: its default trade name, or the legal one.
pub fn organization(organization: &Value) -> String {
    let trade = kit::array(&organization["dbas"]).iter().find(|dba| dba["dbaIsDefault"] == true).map(|dba| text(dba, "dbaName"));
    let name = trade.filter(|name| !name.is_empty()).unwrap_or(text(organization, "legalBusinessName"));
    let name = ui::clean_line(name, 200);
    if name.is_empty() { "Mercury".into() } else { name }
}

fn time(raw: &str) -> Option<DateTime<Local>> {
    raw.parse::<DateTime<Utc>>().ok().map(|time| time.with_timezone(&Local))
}

pub fn date_time(raw: &str) -> String {
    time(raw).map_or_else(|| ui::clean_line(raw, 40), |time| time.format("%b %-d, %Y, %H:%M").to_string())
}

/// The day of a moment in the user's time, or a plain calendar day.
pub fn day(raw: &str) -> Option<NaiveDate> {
    if raw.len() > 10 {
        if let Some(time) = time(raw) {
            return Some(time.date_naive());
        }
    }
    raw.get(..10).and_then(|day| day.parse().ok())
}

pub fn date(raw: &str) -> String {
    day(raw).map_or_else(|| ui::clean_line(raw, 40), |day| day.format("%b %-d, %Y").to_string())
}

/// The heading of a day: "Today", "Yesterday" or "Mon, Mar 9".
pub fn heading(day: Option<NaiveDate>, today: NaiveDate) -> String {
    let Some(day) = day else { return "Unknown Day".into() };
    match today.signed_duration_since(day).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ if day.format("%Y").to_string() == today.format("%Y").to_string() => day.format("%a, %b %-d").to_string(),
        _ => day.format("%a, %b %-d, %Y").to_string(),
    }
}

/// Labels and values in two columns, a blank line between groups. For pasting into an email.
pub fn aligned(heading: &str, groups: &[Vec<(&str, String)>]) -> String {
    let width = groups.iter().flatten().filter(|(_, value)| !value.is_empty()).map(|(label, _)| label.chars().count()).max().unwrap_or(0) + 3;
    let mut parts = vec![heading.to_owned()];
    for group in groups {
        let lines: Vec<String> = group.iter().filter(|(_, value)| !value.is_empty()).map(|(label, value)| format!("{label:<width$}{value}")).collect();
        if !lines.is_empty() {
            parts.push(lines.join("\n"));
        }
    }
    parts.join("\n\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_exact() {
        assert_eq!([json!(1234.56), json!(0.29), json!(-6.75), json!("5"), json!(null)].map(|value| cents(&value)), [123_456, 29, -675, 500, 0]);
        assert_eq!((signed(-675), signed(190_000), whole(123_456)), ("−$6.75".into(), "+$1,900.00".into(), "$1,235".into()));
        assert_eq!([fund("cusip:12A"), fund("CUSIP:1"), fund("Ёжик"), fund("")], ["12A", "1", "Ёжик", ""]);
    }

    #[test]
    fn names_and_days() {
        assert_eq!((words("interestPosted"), words("éa"), words("")), ("Interest Posted".into(), "Éa".into(), String::new()));
        assert_eq!(label(&json!({"nickname": null, "name": "Счёт"})), "Счёт");
        assert_eq!(card_label(&json!({"nameOnCard": "Ann", "lastFour": "1234"})), "Ann ••1234");
        assert_eq!(organization(&json!({"legalBusinessName": "Big LLC", "dbas": [{"dbaName": "Shop", "dbaIsDefault": true}]})), "Shop");
        assert_eq!((organization(&json!({"legalBusinessName": "Big LLC", "dbas": null})), organization(&json!(null))), ("Big LLC".into(), "Mercury".into()));
        let today = NaiveDate::from_ymd_opt(2026, 3, 11).unwrap();
        let name = |raw: &str| heading(day(raw), today);
        assert_eq!([name("2026-03-11"), name("2026-03-10"), name("2026-03-02"), name("2025-12-31"), name("ёёёёёёёё")], ["Today", "Yesterday", "Mon, Mar 2", "Wed, Dec 31, 2025", "Unknown Day"]);
    }

    #[test]
    fn text_is_lined_up() {
        let groups = [vec![("To", "Ann".to_owned()), ("Account", "12".into()), ("Memo", String::new())], vec![], vec![("Id", "x".into())]];
        assert_eq!(aligned("Payment", &groups), "Payment\n\nTo        Ann\nAccount   12\n\nId        x\n");
    }

    #[test]
    fn a_refusal_has_a_reason_and_the_log_can_hide_a_search() {
        let reply = |status, body: &str| Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(refused(reply(401, "{\"errors\":{\"message\":\"No matching token found\"}}")), Refusal::new(401, "No matching token found"));
        assert!(refused(reply(500, "<html>")).message.contains("500") && refused(reply(404, "[]")).status == 404);
        assert_eq!((logged("/a?search=x", true), logged("/a?search=x", false)), ("/a", "/a?search=x"));
    }
}
