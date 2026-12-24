use crate::{copy, message, pref_flag, ACTION, RUN};
use chrono::{DateTime, Days, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const FIELDS: [(&str, &str, u32); 6] = [
    ("year", "Year", u32::MAX),
    ("month", "Month", 12),
    ("day", "Day", 31),
    ("hours", "Hours", 23),
    ("minutes", "Minutes", 59),
    ("seconds", "Seconds", 59),
];

#[derive(Default)]
pub struct Adapter;

fn integer(input: &str) -> Option<i64> {
    let input = input.trim_start();
    let (sign, rest) = match input.as_bytes().first() {
        Some(b'-') => (-1, &input[1..]),
        Some(b'+') => (1, &input[1..]),
        _ => (1, input),
    };
    let (radix, digits) = rest
        .strip_prefix("0x")
        .or_else(|| rest.strip_prefix("0X"))
        .map_or((10, rest), |digits| (16, digits));
    let end = digits
        .find(|c: char| !c.is_ascii() || !c.is_digit(radix))
        .unwrap_or(digits.len());
    i64::from_str_radix(&digits[..end], radix)
        .ok()?
        .checked_mul(sign)
}

fn timestamp_ms(value: &str) -> Result<i64, String> {
    if value.is_empty() {
        return Err("Empty input".into());
    }
    match integer(value).ok_or("Invalid value")? {
        value if value < 0 => Err("Negative value".into()),
        value if value > 8_640_000_000_000 => Err("The value is too high".into()),
        value if value >= 1_000_000_000_000 => Ok(value),
        value => Ok(value * 1_000),
    }
}

fn date_input(values: &Value) -> Result<chrono::NaiveDateTime, String> {
    let mut parts = [0; 6];
    for (i, (key, label, max)) in FIELDS.iter().enumerate() {
        let input = values[key].as_str().unwrap_or_default();
        let value = if input.is_empty() {
            0
        } else {
            integer(input).ok_or_else(|| format!("Not a number: {label}"))?
        };
        if value < 0 {
            return Err(format!("Negative value: {label}"));
        }
        if value > i64::from(*max) {
            return Err(format!("The value is too high: {label}"));
        }
        parts[i] = value as u32;
    }
    let [year, month, day, hours, minutes, seconds] = parts;
    let year = i32::try_from(if year < 100 { year + 1900 } else { year })
        .map_err(|_| "Year is outside the supported date range")?;
    // The upstream Date constructor rolls zero and overflowing days into adjacent months.
    let (year, month) = if month == 0 {
        (year - 1, 12)
    } else {
        (year, month)
    };
    let first = NaiveDate::from_ymd_opt(year, month, 1)
        .ok_or("Year is outside the supported date range")?;
    let date = if day == 0 {
        first.pred_opt()
    } else {
        first.checked_add_days(Days::new(u64::from(day - 1)))
    };
    date.and_then(|d| d.and_hms_opt(hours, minutes, seconds))
        .ok_or_else(|| "Date is outside the supported range".into())
}

fn date_millis(values: &Value, zone: Option<&str>) -> Result<i64, String> {
    let date = date_input(values)?;
    match zone {
        None => Ok(date.and_utc().timestamp_millis()),
        Some(zone) => {
            crate::timezone::time::picker(&date.format("%Y-%m-%dT%H:%M:%S").to_string(), zone)
        }
    }
}

fn relative(ms: i64, now: i64) -> String {
    let diff = (ms - now).div_euclid(1_000);
    let (scale, suffix) = match diff.abs() {
        0..=59 => (1, "s"),
        60..=3599 => (60, "m"),
        3600..=86399 => (3600, "h"),
        86400..=2_591_999 => (86_400, "d"),
        2_592_000..=31_535_999 => (2_592_000, "mo"),
        _ => (31_536_000, "y"),
    };
    let n = (diff + scale / 2).div_euclid(scale);
    if n < 0 {
        format!("{}{suffix} ago", -n)
    } else {
        format!("in {n}{suffix}")
    }
}

fn date_label(ms: i64, now: i64, local: bool) -> Result<String, String> {
    let date = DateTime::from_timestamp_millis(ms)
        .ok_or("Timestamp is outside the supported date range")?;
    let date_text = if local {
        let local_date = date.with_timezone(&Local);
        let zone = iana_time_zone::get_timezone()
            .ok()
            .and_then(|zone| crate::timezone::time::short(ms, &zone).ok())
            .unwrap_or_else(|| local_date.format("%:z").to_string());
        format!("{} {zone}", local_date.format("%b %-d, %Y, %-I:%M:%S %p"))
    } else {
        format!("{} UTC", date.format("%b %-d, %Y, %-I:%M:%S %p"))
    };
    Ok(format!("{date_text} ({})", relative(ms, now)))
}

fn form(command: &str, state: &Value, notice: Option<&str>) -> Value {
    let to_date = command == "timestamp-to-date";
    let title = if to_date {
        "Convert Timestamp to Date"
    } else {
        "Convert Date to Timestamp"
    };
    let fields = if to_date {
        &[("timestamp", "Timestamp", 0)][..]
    } else {
        &FIELDS[..]
    };
    let mut children = fields
        .iter()
        .map(|(key, label, _)| {
            json!({
                "type":"Form.TextField",
                "props":{"id":key,"title":label}
            })
        })
        .collect::<Vec<_>>();
    if let Some(notice) = notice {
        children.push(json!({"type":"Form.Description","props":{"title":"Result","text":notice}}));
    }
    let id = &state["submit"];
    let response = sdk::view(
        title,
        json!({"type":"Form","props":{"submitActionId":id},"children":children}),
        vec![json!({"id":id,"title":"Convert","kind":"submit-form"})],
    );
    match notice {
        Some(text) => message(response, text),
        None => response,
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.unix-timestamp"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &[
            "current-timestamp",
            "timestamp-to-date",
            "date-to-timestamp",
        ]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation == RUN {
                let prefs = &payload["preferences"];
                let divisor = if prefs["format"] == "milliseconds" {
                    1
                } else {
                    1_000
                };
                if command == "current-timestamp" {
                    let timestamp = Utc::now().timestamp_millis().div_euclid(divisor);
                    copy(ctx, &timestamp.to_string()).await?;
                    return Ok(sdk::no_view("Copied to clipboard"));
                }
                *state = json!({
                    "submit":uuid::Uuid::new_v4().to_string(),
                    "divisor":divisor,
                    "utc":pref_flag(prefs, "isUTC", true)
                });
                return Ok(form(command, state, None));
            }
            if operation != ACTION
                || payload["actionId"].as_str().is_none()
                || payload["actionId"] != state["submit"]
            {
                return Ok(sdk::unchanged());
            }
            let utc = pref_flag(state, "utc", true);
            let divisor = state["divisor"].as_i64().unwrap_or(1_000);
            let values = &payload["formValues"];
            let result = if !values.is_object() {
                Err("Enter the values to convert.".into())
            } else if command == "timestamp-to-date" {
                let now = Utc::now().timestamp_millis().div_euclid(divisor) * divisor;
                timestamp_ms(values["timestamp"].as_str().unwrap_or_default())
                    .and_then(|ms| date_label(ms, now, !utc))
            } else {
                async {
                    let zone = if utc {
                        None
                    } else {
                        Some(
                            iana_time_zone::get_timezone()
                                .map_err(|_| "Cannot detect the local timezone")?,
                        )
                    };
                    let ms = date_millis(values, zone.as_deref())?;
                    copy(ctx, &ms.div_euclid(divisor).to_string()).await?;
                    Ok(String::from("Copied to clipboard"))
                }
                .await
            };
            let text = result.unwrap_or_else(|error| error);
            Ok(form(command, state, Some(&text)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_units_and_validates_source_form_input() {
        assert_eq!(timestamp_ms("1700000000").unwrap(), 1_700_000_000_000);
        assert_eq!(timestamp_ms("1700000000123").unwrap(), 1_700_000_000_123);
        assert_eq!(timestamp_ms("0x10").unwrap(), 16_000);
        for input in ["", "nothing", "-1", "8640000000001"] {
            assert!(timestamp_ms(input).is_err(), "{input}");
        }
        assert!(date_input(&json!({"month":"13"})).is_err());
        assert_eq!(
            date_input(&json!({"year":"2024","month":"2","day":"30"}))
                .unwrap()
                .to_string(),
            "2024-03-01 00:00:00"
        );
    }

    #[test]
    fn en_us_result_and_dst_gap_fold() {
        assert_eq!(
            date_label(0, 60_000, false).unwrap(),
            "Jan 1, 1970, 12:00:00 AM UTC (1m ago)"
        );
        let march = json!({"year":"2024","month":"3","day":"10","hours":"2","minutes":"30"});
        let november = json!({"year":"2024","month":"11","day":"3","hours":"1","minutes":"30"});
        assert_eq!(
            date_millis(&march, Some("America/New_York")).unwrap(),
            1_710_055_800_000
        );
        assert_eq!(
            date_millis(&november, Some("America/New_York")).unwrap(),
            1_730_611_800_000
        );
    }
}
