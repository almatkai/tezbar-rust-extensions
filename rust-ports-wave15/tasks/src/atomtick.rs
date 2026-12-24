//! A clock set by a public time server (SNTP), drawn as an analog face.
use crate::{kit, time, time::Zone};
use base64::Engine;
use chrono::{DateTime, NaiveDateTime, Timelike, Utc};
use serde_json::{json, Value};
use std::{f64::consts::PI, fmt::Write, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::net::UdpSocket;

const SERVERS: [&str; 2] = ["time.nist.gov", "pool.ntp.org"];
const STORE: &str = "clock";
/// Seconds between 1900, where NTP starts counting, and 1970.
const NTP_EPOCH: f64 = 2_208_988_800.0;
const FRESH_MS: i64 = 6 * 60 * 60 * 1000;
const PATIENCE: Duration = Duration::from_secs(5);

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn ntp_time(ms: i64) -> [u8; 8] {
    let seconds = ms as f64 / 1000.0 + NTP_EPOCH;
    let mut out = [0; 8];
    out[..4].copy_from_slice(&(seconds.floor() as u32).to_be_bytes());
    out[4..].copy_from_slice(&((seconds.fract() * 4_294_967_296.0) as u32).to_be_bytes());
    out
}

fn unix_ms(raw: &[u8]) -> Option<f64> {
    let seconds = u32::from_be_bytes(raw.get(..4)?.try_into().ok()?);
    let fraction = u32::from_be_bytes(raw.get(4..8)?.try_into().ok()?);
    (seconds != 0).then(|| (f64::from(seconds) - NTP_EPOCH) * 1000.0 + f64::from(fraction) / 4_294_967.296)
}

/// How far the server clock is ahead of ours, from its answer to a request sent at `sent`.
fn offset_ms(answer: &[u8], stamp: [u8; 8], sent: i64, received: i64) -> Option<f64> {
    let header = *answer.first()?;
    // An answer of a server (mode 4) with a set clock to this very request.
    let valid = answer.len() >= 48 && header & 7 == 4 && header >> 6 != 3 && answer[1] != 0 && answer[24..32] == stamp;
    if !valid {
        return None;
    }
    let (arrived, left) = (unix_ms(&answer[32..40])?, unix_ms(&answer[40..48])?);
    Some(((arrived - sent as f64) + (left - received as f64)) / 2.0)
}

fn address(server: &str) -> String {
    #[cfg(feature = "fixture-network")]
    if let Ok(fixture) = std::env::var("TEZBAR_W15_NTP") {
        return fixture;
    }
    format!("{server}:123")
}

async fn ask(server: &str) -> Result<Value, String> {
    let exchange = async {
        let socket = UdpSocket::bind("0.0.0.0:0").await.ok()?;
        let target = tokio::net::lookup_host(address(server)).await.ok()?.find(|a| a.is_ipv4())?;
        socket.connect(target).await.ok()?;
        let sent = now_ms();
        let stamp = ntp_time(sent);
        let mut packet = [0_u8; 48];
        packet[0] = 0x1b;
        packet[40..].copy_from_slice(&stamp);
        socket.send(&packet).await.ok()?;
        let mut answer = [0_u8; 128];
        let size = socket.recv(&mut answer).await.ok()?;
        let received = now_ms();
        let offset = offset_ms(&answer[..size], stamp, sent, received)?;
        Some(json!({"offset": offset, "at": received, "server": server}))
    };
    match tokio::time::timeout(PATIENCE, exchange).await {
        Ok(Some(sync)) => Ok(sync),
        Ok(None) => Err(format!("{server} did not send a usable answer")),
        Err(_) => Err(format!("{server} did not answer in time")),
    }
}

async fn sync(ctx: &ExtensionContext) -> Result<Value, String> {
    let mut problem = String::new();
    for server in SERVERS {
        match ask(server).await {
            Ok(sync) => {
                let saved = sync.clone();
                sdk::update_store(ctx, STORE, move |store| {
                    *store = saved;
                    Ok(())
                })
                .await?;
                return Ok(sync);
            }
            Err(reason) => problem = reason,
        }
    }
    Err(problem)
}

/// The last measurement, or `null`.
async fn saved(ctx: &ExtensionContext) -> Value {
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    if store["offset"].is_number() && store["at"].is_i64() { store } else { Value::Null }
}

fn fresh(sync: &Value) -> bool {
    sync["at"].as_i64().is_some_and(|at| (0..FRESH_MS).contains(&(now_ms() - at)))
}

fn exact(sync: &Value) -> DateTime<Utc> {
    let ms = now_ms() + sync["offset"].as_f64().unwrap_or_default().round() as i64;
    DateTime::from_timestamp_millis(ms).unwrap_or_else(Utc::now)
}

/// The zone a setting names, with a remark if there is no such zone.
fn zone(preferences: &Value, name: &str, fallback: Zone) -> (Zone, String) {
    let wanted = ui::text(preferences, name).trim();
    match Zone::find(wanted) {
        _ if wanted.is_empty() => (fallback, String::new()),
        Some(zone) => (zone, String::new()),
        None => (fallback, format!("\u{201c}{}\u{201d} is not a time zone, using ", ui::clean_line(wanted, 60))),
    }
}

fn drift(offset: Option<f64>) -> String {
    match offset.map(|ms| -ms.round() as i64) {
        None => "unsynced".into(),
        Some(0) => "0 ms".into(),
        Some(ms) => format!("{} ms {}", ms.abs(), if ms > 0 { "ahead" } else { "behind" }),
    }
}

fn since(at: Option<i64>) -> String {
    let Some(at) = at else { return "never".into() };
    match (now_ms() - at).max(0) / 1000 {
        seconds @ 0..=59 => format!("{seconds}s ago"),
        seconds @ 60..=3599 => format!("{}m ago", seconds / 60),
        seconds => format!("{}h ago", seconds / 3600),
    }
}

const SIZE: f64 = 280.0;
const MIDDLE: f64 = SIZE / 2.0;

/// The point at `turn` (0 to 1, clockwise from the top) and `radius`.
fn spot(turn: f64, radius: f64) -> (f64, f64) {
    let angle = turn * 2.0 * PI;
    (MIDDLE + radius * angle.sin(), MIDDLE - radius * angle.cos())
}

fn ray(turn: f64, from: f64, to: f64, style: &str) -> String {
    let ((x1, y1), (x2, y2)) = (spot(turn, from), spot(turn, to));
    format!("<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke-linecap=\"round\" {style}/>")
}

fn day_part(clock: NaiveDateTime) -> f64 {
    f64::from(clock.num_seconds_from_midnight()) / 86_400.0
}

/// `number` as lines around the middle point, like a digital watch. The app draws SVG without fonts.
fn figures(x: f64, y: f64, number: u32) -> String {
    // Top, right upper, right lower, bottom, left lower, left upper, middle.
    const LINES: [(f64, f64, f64, f64); 7] =
        [(0.0, 0.0, 4.0, 0.0), (4.0, 0.0, 4.0, 4.0), (4.0, 4.0, 4.0, 8.0), (0.0, 8.0, 4.0, 8.0), (0.0, 4.0, 0.0, 8.0), (0.0, 0.0, 0.0, 4.0), (0.0, 4.0, 4.0, 4.0)];
    const DIGITS: [&[usize]; 10] = [
        &[0, 1, 2, 3, 4, 5],
        &[1, 2],
        &[0, 1, 6, 4, 3],
        &[0, 1, 6, 2, 3],
        &[5, 6, 1, 2],
        &[0, 5, 6, 2, 3],
        &[0, 5, 6, 4, 3, 2],
        &[0, 1, 2],
        &[0, 1, 2, 3, 4, 5, 6],
        &[0, 1, 2, 3, 5, 6],
    ];
    let digits: Vec<usize> = number.to_string().bytes().map(|b| usize::from(b - b'0')).collect();
    let mut left = x - (digits.len() as f64 * 6.5 - 2.5) / 2.0;
    let mut path = String::new();
    for digit in digits {
        for &line in DIGITS[digit] {
            let (x1, y1, x2, y2) = LINES[line];
            let _ = write!(path, "M{:.1} {:.1}L{:.1} {:.1}", left + x1, y - 4.0 + y1, left + x2, y - 4.0 + y2);
        }
        left += 6.5;
    }
    path
}

fn face(clock: NaiveDateTime, second: Option<NaiveDateTime>) -> String {
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{SIZE}\" height=\"{SIZE}\" viewBox=\"0 0 {SIZE} {SIZE}\">\
         <circle cx=\"{MIDDLE}\" cy=\"{MIDDLE}\" r=\"134\" fill=\"#f7f7f5\" stroke=\"#2b2d33\" stroke-width=\"5\"/>"
    );
    for minute in 0..60 {
        let turn = f64::from(minute) / 60.0;
        svg += &if minute % 5 == 0 {
            ray(turn, 112.0, 126.0, "stroke=\"#2b2d33\" stroke-width=\"4\"")
        } else {
            ray(turn, 121.0, 126.0, "stroke=\"#8b8e96\" stroke-width=\"1.5\"")
        };
    }
    if let Some(other) = second {
        for hour in 0..24 {
            let (x, y) = spot(f64::from(hour) / 24.0, 98.0);
            // Writing to a String cannot fail.
            let _ = if hour % 2 == 0 {
                write!(svg, "<path d=\"{}\" fill=\"none\" stroke=\"#1f6feb\" stroke-width=\"1.3\" stroke-linecap=\"round\"/>", figures(x, y, if hour == 0 { 24 } else { hour }))
            } else {
                write!(svg, "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"1.2\" fill=\"#1f6feb\"/>")
            };
        }
        let turn = day_part(other);
        svg += &ray(turn, 0.0, 72.0, "stroke=\"#1f6feb\" stroke-width=\"3\"");
        let ((tip_x, tip_y), (left_x, left_y), (right_x, right_y)) = (spot(turn, 86.0), spot(turn - 0.012, 72.0), spot(turn + 0.012, 72.0));
        let _ = write!(svg, "<polygon points=\"{tip_x:.1},{tip_y:.1} {left_x:.1},{left_y:.1} {right_x:.1},{right_y:.1}\" fill=\"#1f6feb\" stroke=\"#1f6feb\" stroke-width=\"3\"/>");
    }
    svg += &ray(day_part(clock) * 2.0, 0.0, 62.0, "stroke=\"#2b2d33\" stroke-width=\"8\"");
    svg += &ray(f64::from(clock.minute() * 60 + clock.second()) / 3600.0, 0.0, 92.0, "stroke=\"#2b2d33\" stroke-width=\"5\"");
    svg += &ray(f64::from(clock.second()) / 60.0, -20.0, 106.0, "stroke=\"#d1341f\" stroke-width=\"2\"");
    svg + &format!("<circle cx=\"{MIDDLE}\" cy=\"{MIDDLE}\" r=\"6\" fill=\"#d1341f\"/></svg>")
}

fn draw(preferences: &Value, state: &mut Value) -> Value {
    let sync = state["sync"].clone();
    let moment = exact(&sync);
    let (home, home_note) = zone(preferences, "timezoneOverride", Zone::System);
    let clock = home.at(moment);
    let mut label = format!("{home_note}{}", home.name());
    if home == Zone::System {
        label += " (system)";
    }
    let mut facts = vec![("System Clock Drift", drift(sync["offset"].as_f64())), ("Time Zone", label)];
    let mut other = None;
    if preferences["showGmtHand"] == true {
        let (zone, note) = zone(preferences, "gmtTimezone", Zone::Named(chrono_tz::UTC));
        let clock = zone.at(moment);
        facts.push(("GMT Hand", format!("{} ({note}{})", clock.format("%H:%M:%S"), zone.name())));
        other = Some(clock);
    }
    let server = if sync.is_null() { "unsynced" } else { ui::text(&sync, "server") };
    facts.push(("Time Server", server.to_owned()));
    facts.push(("Last Synced", since(sync["at"].as_i64())));
    let picture = base64::engine::general_purpose::STANDARD.encode(face(clock, other));
    let mut markdown = format!("![Clock](data:image/svg+xml;base64,{picture})\n\n# {}", clock.format("%H:%M:%S"));
    if let Some(problem) = state["problem"].as_str() {
        markdown += &format!("\n\n**Could not sync.** {} This is the time of {}.", kit::prose(problem),
            if sync.is_null() { "your computer" } else { "the last sync" });
    } else if state["due"] == true {
        markdown += "\n\nAsking a time server\u{2026}";
    }
    let mut view = View::default();
    let actions = vec![view.action("Resync Now", "sync", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    let root = kit::detail(&markdown, &facts, actions);
    view.finish(state, "Atomic Clock", root)
}

async fn run_sync(ctx: &ExtensionContext, state: &mut Value) {
    state["due"] = json!(false);
    match sync(ctx).await {
        Ok(sync) => {
            state["sync"] = sync;
            state["problem"] = Value::Null;
        }
        Err(problem) => state["problem"] = json!(problem),
    }
}

async fn copy_time(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let mut measured = saved(ctx).await;
    let mut good = fresh(&measured);
    if !good {
        if let Ok(new) = sync(ctx).await {
            (measured, good) = (new, true);
        }
    }
    if !good {
        measured = Value::Null;
    }
    let moment = exact(&measured);
    let stamp = time::iso(moment);
    ui::copy_text(ctx, &stamp, "").await?;
    let clock = zone(preferences, "timezoneOverride", Zone::System).0.at(moment).format("%H:%M:%S");
    let kind = if good { "" } else { "system time (no time server answered) " };
    Ok(sdk::no_view(&format!("Copied {kind}{clock} ({stamp})")))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command == "copy-atomic-time" {
        return if op == "extension:run-command" { copy_time(ctx, preferences).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        // The clock is on screen at once; the first tick asks the server if the last answer is old.
        "extension:run-command" => {
            state["sync"] = saved(ctx).await;
            state["due"] = json!(!fresh(&state["sync"]));
        }
        "extension:refresh-session" => {
            if state["due"] == true {
                run_sync(ctx, state).await;
            }
        }
        "extension:invoke-action" => match ui::route(state, payload).map(|(verb, _)| verb).as_deref() {
            Some("settings") => return kit::open_settings(ctx).await,
            Some("sync") => run_sync(ctx, state).await,
            _ => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(preferences, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(stamp: [u8; 8], server_ms: i64) -> Vec<u8> {
        let mut raw = vec![0x1c, 1];
        raw.resize(24, 0);
        raw.extend(stamp);
        raw.extend(ntp_time(server_ms));
        raw.extend(ntp_time(server_ms));
        raw
    }

    #[test]
    fn the_offset_leaves_out_the_travel_time() {
        let sent = 1_780_000_000_123;
        let stamp = ntp_time(sent);
        // The server is 5 s ahead and 100 ms away in each direction.
        let offset = offset_ms(&answer(stamp, sent + 5100), stamp, sent, sent + 200).unwrap();
        assert!((offset - 5000.0).abs() < 2.0, "{offset}");
        assert_eq!(offset_ms(&answer(ntp_time(sent + 1), sent), stamp, sent, sent), None);
        assert_eq!(offset_ms(&[], stamp, sent, sent), None);
        assert_eq!(offset_ms(&answer(stamp, sent)[..40], stamp, sent, sent), None);
        let mut unset = answer(stamp, sent);
        unset[1] = 0;
        assert_eq!(offset_ms(&unset, stamp, sent, sent), None);
    }

    #[test]
    fn hands_point_the_right_way() {
        assert_eq!(spot(0.0, 100.0), (MIDDLE, MIDDLE - 100.0));
        let (x, y) = spot(0.25, 100.0);
        assert!((x - MIDDLE - 100.0).abs() < 1e-9 && (y - MIDDLE).abs() < 1e-9);
        let noon = time::midnight(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()) + chrono::Duration::hours(12);
        assert_eq!(day_part(noon), 0.5);
        assert!(face(noon, None).matches("<line").count() == 63 && !face(noon, None).contains("polygon"));
        assert!(face(noon, Some(noon)).contains("polygon") && !face(noon, Some(noon)).contains("<text"));
        assert_eq!(figures(10.0, 10.0, 1), "M12.0 6.0L12.0 10.0M12.0 10.0L12.0 14.0");
    }

    #[test]
    fn drift_is_told_from_the_view_of_this_computer() {
        assert_eq!(drift(None), "unsynced");
        assert_eq!(drift(Some(0.2)), "0 ms");
        assert_eq!(drift(Some(12.4)), "12 ms behind");
        assert_eq!(drift(Some(-7.0)), "7 ms ahead");
        let (fallback, note) = zone(&json!({"z": "Мир/Город"}), "z", Zone::System);
        assert!(fallback == Zone::System && note.contains("Мир/Город"));
    }
}
