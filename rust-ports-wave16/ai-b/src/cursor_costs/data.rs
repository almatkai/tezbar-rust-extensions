//! Cursor's own dashboard data, read with the session of the user, and how numbers are written.
use crate::{kit, task::Fault};
use chrono::{DateTime, Datelike, Local, TimeZone};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web::Request};

const SUMMARY: &str = "https://cursor.com/api/usage-summary";
const EVENTS: &str = "https://cursor.com/api/dashboard/get-aggregated-usage-events";
const COOKIE: &str = "WorkosCursorSessionToken";

/// The token as Cursor expects it. People also paste the whole cookie, or its encoded form.
pub fn token(raw: &str) -> Result<String, String> {
    let raw = raw.trim().trim_matches('"');
    let raw = raw.split(';').map(str::trim).find_map(|part| part.strip_prefix(COOKIE)?.trim_start().strip_prefix('=')).unwrap_or(raw).trim();
    if raw.is_empty() {
        return Err("Add your Cursor session token in the extension settings".into());
    }
    let token = decoded(raw).filter(|t| t.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b';' | b',' | b'"')));
    token.ok_or_else(|| "The Cursor session token in the extension settings contains characters it cannot have".into())
}

fn decoded(raw: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut rest = raw.as_bytes();
    while let Some((first, tail)) = rest.split_first() {
        let code = tail.get(..2).filter(|_| *first == b'%').and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        bytes.push(code.unwrap_or(*first));
        rest = if code.is_some() { tail.get(2..)? } else { tail };
    }
    String::from_utf8(bytes).ok()
}

/// Minutes between two updates.
pub fn minutes(preferences: &Value) -> u64 {
    ui::text(preferences, "revalidationIntervalMinutes").parse().ok().filter(|m| (1..=1440).contains(m)).unwrap_or(1)
}

async fn call(request: Request, token: &str) -> Result<Value, Fault> {
    let expired = || Fault::key("Cursor did not accept the session token. It may have expired, so copy a new one.");
    let reply = request
        .header("Cookie", format!("{COOKIE}={token}"))
        .header("Origin", "https://cursor.com")
        .header("Referer", "https://cursor.com/dashboard?tab=usage")
        .timeout(20)
        .send()
        .await?;
    // Without a valid session Cursor answers with a status, a redirect or its login page.
    let page = reply.ok() && reply.body.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'<');
    if page || matches!(reply.status, 300..=399 | 401 | 403) {
        return Err(expired());
    }
    let body = kit::read(reply, token)?;
    if body.is_object() { Ok(body) } else { Err("Cursor sent data Tezbar could not read.".into()) }
}

/// `{usage, summary, month, warning}`: the two answers, whether they are for the calendar month,
/// and whether that is not what the settings ask for.
pub async fn fetch(token: &str, billing: bool) -> Result<Value, Fault> {
    let summary = match call(Request::get(SUMMARY), token).await {
        Err(fault) if fault.key => return Err(fault),
        summary => summary.unwrap_or_default(),
    };
    let now = Local::now();
    let cycle = time(&summary["billingCycleStart"]).filter(|start| billing && *start < now);
    let start = cycle.map_or_else(|| month(now), |start| start.timestamp_millis());
    let body = json!({"teamId": -1, "startDate": start, "endDate": now.timestamp_millis()});
    let usage = call(Request::post(EVENTS, body), token).await?;
    Ok(json!({"usage": usage, "summary": summary, "month": cycle.is_none(), "warning": billing && cycle.is_none()}))
}

fn month(now: DateTime<Local>) -> i64 {
    let first = now.date_naive().with_day(1).and_then(|day| day.and_hms_opt(0, 0, 0));
    first.and_then(|first| Local.from_local_datetime(&first).earliest()).unwrap_or(now).timestamp_millis()
}

fn time(value: &Value) -> Option<DateTime<Local>> {
    if let Some(millis) = kit::number(value) {
        return DateTime::from_timestamp_millis(millis as i64).map(|t| t.with_timezone(&Local));
    }
    DateTime::parse_from_rfc3339(value.as_str()?.trim()).ok().map(|t| t.with_timezone(&Local))
}

#[derive(Default, Clone, Copy)]
pub struct Tokens {
    read: f64,
    write: f64,
    input: f64,
    output: f64,
}

impl Tokens {
    pub fn sum(&self) -> f64 {
        self.read + self.write + self.input + self.output
    }

    pub fn facts(&self, format: fn(f64) -> String) -> Vec<(&'static str, String)> {
        let rows = [("Cache Read", self.read), ("Cache Write", self.write), ("Input", self.input), ("Output", self.output), ("Total Tokens", self.sum())];
        rows.map(|(title, number)| (title, format(number))).to_vec()
    }
}

pub struct Model {
    pub name: String,
    pub tokens: Tokens,
    pub cents: f64,
}

/// The included usage of a subscription, in cents.
pub struct Plan {
    pub used: f64,
    pub limit: f64,
    pub remaining: f64,
    pub included: f64,
    pub bonus: f64,
    pub total: f64,
    auto: Option<f64>,
    api: Option<f64>,
    all: Option<f64>,
}

impl Plan {
    /// Cursor counts gifted usage apart from the used amount.
    pub fn part(&self) -> f64 {
        share(self.used + self.bonus, self.limit)
    }

    pub fn percent(&self) -> String {
        if self.limit > 0.0 { format!("{:.0}%", self.part()) } else { "N/A".into() }
    }

    pub fn fraction(&self) -> String {
        format!("{} / {}", dollars(self.used + self.bonus), dollars(self.limit))
    }

    /// What Cursor itself says for its automatic choice, for named models, and for both.
    pub fn percents(&self) -> Vec<(&'static str, String)> {
        let known = [("Auto", self.auto), ("API", self.api), ("Total", self.all)];
        known.into_iter().filter_map(|(title, part)| Some((title, format!("{:.1}%", part?)))).collect()
    }
}

pub struct Summary {
    pub plan: String,
    start: Option<DateTime<Local>>,
    end: Option<DateTime<Local>>,
    pub usage: Option<Plan>,
}

impl Summary {
    /// `Nov 21 - Dec 21, 2025`
    pub fn period(&self) -> String {
        match (self.start, self.end) {
            (Some(start), Some(end)) => format!("{} - {}", start.format("%b %-d"), end.format("%b %-d, %Y")),
            _ => "Unknown".into(),
        }
    }
}

pub struct Usage {
    /// The most expensive one first.
    pub models: Vec<Model>,
    pub tokens: Tokens,
    pub cents: f64,
    pub summary: Option<Summary>,
    pub month: bool,
    pub warning: bool,
}

impl Usage {
    pub fn read(data: &Value) -> Self {
        let usage = &data["usage"];
        let count = |value: &Value| kit::number(value).unwrap_or(0.0).max(0.0);
        let mut models: Vec<Model> = kit::list(&usage["aggregations"])
            .iter()
            .map(|model| Model {
                name: Some(ui::clean_line(ui::text(model, "modelIntent"), 100)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Unknown model".into()),
                tokens: Tokens {
                    read: count(&model["cacheReadTokens"]),
                    write: count(&model["cacheWriteTokens"]),
                    input: count(&model["inputTokens"]),
                    output: count(&model["outputTokens"]),
                },
                cents: kit::number(&model["totalCents"]).unwrap_or(0.0),
            })
            .collect();
        models.sort_by(|a, b| b.cents.total_cmp(&a.cents));
        let tokens = Tokens {
            read: count(&usage["totalCacheReadTokens"]),
            write: count(&usage["totalCacheWriteTokens"]),
            input: count(&usage["totalInputTokens"]),
            output: count(&usage["totalOutputTokens"]),
        };
        Self {
            models,
            tokens,
            cents: kit::number(&usage["totalCostCents"]).unwrap_or(0.0),
            summary: summary(&data["summary"]),
            month: data["month"] == true,
            warning: data["warning"] == true,
        }
    }

    /// Cents beyond the plan, which Cursor counts for free models.
    pub fn free(&self) -> f64 {
        self.summary.as_ref().and_then(|s| s.usage.as_ref()).map_or(0.0, |plan| (self.cents - plan.total).max(0.0))
    }
}

fn summary(data: &Value) -> Option<Summary> {
    data.as_object().filter(|fields| !fields.is_empty())?;
    let plan = &data["individualUsage"]["plan"];
    let cents = |value: &Value| kit::number(value).unwrap_or(0.0);
    let parts = &plan["breakdown"];
    let usage = (plan["enabled"] == true).then(|| Plan {
        used: cents(&plan["used"]),
        limit: cents(&plan["limit"]),
        remaining: cents(&plan["remaining"]),
        included: cents(&parts["included"]),
        bonus: cents(&parts["bonus"]),
        total: cents(&parts["total"]),
        auto: kit::number(&plan["autoPercentUsed"]),
        api: kit::number(&plan["apiPercentUsed"]),
        all: kit::number(&plan["totalPercentUsed"]),
    });
    let name = ui::clean_line(ui::text(data, "membershipType"), 60).replace('_', " ");
    let mut letters = name.chars();
    let plan = letters.next().map_or("Unknown".into(), |first| first.to_uppercase().chain(letters).collect());
    Some(Summary { plan, start: time(&data["billingCycleStart"]), end: time(&data["billingCycleEnd"]), usage })
}

pub fn share(part: f64, whole: f64) -> f64 {
    if whole > 0.0 { part / whole * 100.0 } else { 0.0 }
}

pub fn dollars(cents: f64) -> String {
    amount(cents, 2, true)
}

pub fn amount(cents: f64, decimals: usize, sign: bool) -> String {
    let number = format!("{:.decimals$}", (cents / 100.0).abs());
    let minus = if cents < 0.0 && number.bytes().any(|b| (b'1'..=b'9').contains(&b)) { "-" } else { "" };
    format!("{minus}{}{number}", if sign { "$" } else { "" })
}

/// `15.8m`
pub fn short(number: f64) -> String {
    match number {
        n if n >= 1e9 => format!("{:.1}b", n / 1e9),
        n if n >= 1e6 => format!("{:.1}m", n / 1e6),
        n if n >= 1e3 => format!("{:.1}k", n / 1e3),
        n => format!("{n:.0}"),
    }
}

/// `15,800,000`
pub fn full(number: f64) -> String {
    let digits = format!("{number:.0}");
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_in_every_form_people_paste() {
        let cookie = "a=b; WorkosCursorSessionToken=user_1::ey.J; c=d";
        for raw in ["user_1::ey.J", " user_1%3A%3Aey.J ", "WorkosCursorSessionToken=user_1%3A%3Aey.J", cookie, "\"user_1%3a%3aey.J\""] {
            assert_eq!(token(raw).as_deref(), Ok("user_1::ey.J"), "{raw}");
        }
        assert!(token(" ").unwrap_err().contains("Add your"));
        for bad in ["ключ", "a%0d%0aX: y", "a b", "a%3Bb"] {
            assert!(token(bad).unwrap_err().contains("characters"), "{bad}");
        }
        assert_eq!(token("100%").as_deref(), Ok("100%"));
    }

    #[test]
    fn numbers_come_as_text_or_not_at_all() {
        let data = json!({"usage": {"aggregations": [
            {"modelIntent": "small", "totalCents": 1},
            {"modelIntent": "big", "totalCents": 300.5, "inputTokens": "1200", "cacheReadTokens": "-4"},
            {"totalCents": null},
        ], "totalCostCents": 301.5, "totalInputTokens": "1200"}, "summary": null, "month": true});
        let usage = Usage::read(&data);
        assert_eq!(usage.models.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["big", "small", "Unknown model"]);
        assert_eq!((usage.models[0].tokens.sum(), usage.tokens.sum(), usage.free()), (1200.0, 1200.0, 0.0));
        assert!(usage.summary.is_none() && usage.month && !usage.warning);
        assert!(Usage::read(&json!({})).models.is_empty());
    }

    #[test]
    fn a_plan_counts_its_bonus() {
        let data = json!({
            "membershipType": "pro_plus", "billingCycleStart": "2025-11-21T12:00:00Z", "billingCycleEnd": "2025-12-21T12:00:00Z",
            "individualUsage": {"plan": {"enabled": true, "used": 2000, "limit": 2000, "remaining": 0,
                "breakdown": {"included": 2000, "bonus": 99, "total": 2099}, "autoPercentUsed": 12.34}},
        });
        let summary = summary(&data).unwrap();
        let plan = summary.usage.as_ref().unwrap();
        assert_eq!((summary.plan.as_str(), summary.period().as_str()), ("Pro plus", "Nov 21 - Dec 21, 2025"));
        assert_eq!((plan.percent().as_str(), plan.fraction().as_str()), ("105%", "$20.99 / $20.00"));
        assert_eq!(plan.percents(), [("Auto", "12.3%".to_owned())]);
    }

    #[test]
    fn numbers_are_written_like_cursor_does() {
        assert_eq!((dollars(1207.0), dollars(-0.1), dollars(-150.0)), ("$12.07".into(), "$0.00".into(), "-$1.50".into()));
        assert_eq!((amount(1207.0, 0, false), amount(1207.0, 1, true)), ("12".into(), "$12.1".into()));
        assert_eq!([0.0, 999.0, 1500.0, 15.8e6, 2e9].map(short), ["0", "999", "1.5k", "15.8m", "2.0b"]);
        assert_eq!([0.0, 999.0, 1000.0, 15.8e6].map(full), ["0", "999", "1,000", "15,800,000"]);
        let every = |minutes_text: &str| minutes(&json!({"revalidationIntervalMinutes": minutes_text}));
        assert_eq!((every("10"), every("0"), every("")), (10, 1, 1));
    }
}
