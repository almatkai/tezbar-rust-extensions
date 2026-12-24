//! PHP Toolbox: Unix timestamps of common moments or typed dates, and PHP date formats.
use crate::kit::{self, Spec};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, Offset, TimeZone, Timelike, Utc};
use chrono_tz::{OffsetComponents, OffsetName, Tz};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod when;

// ---------------------------------------------------------------- Timestamps

const TIMESTAMPS: Spec = Spec { title: "Unix Timestamps", placeholder: "Enter any date", hint: "" };

type Moment = (&'static str, DateTime<Local>);

/// The common moments, by section. Weeks start on Sunday, as in the original.
fn moments(now: &DateTime<Local>) -> Vec<(&'static str, Vec<Moment>)> {
    let (today, clock) = (now.date_naive(), now.time());
    let at = |day: Option<NaiveDate>, time: NaiveTime| when::resolve(&Local, day?.and_time(time));
    let days = |count: i64| today.checked_add_signed(Duration::days(count));
    let last_second = NaiveTime::from_hms_opt(23, 59, 59).unwrap_or(NaiveTime::MIN);
    let midnight = NaiveTime::MIN;
    let all = |moments: Vec<(&'static str, Option<DateTime<Local>>)>| -> Vec<Moment> {
        moments.into_iter().filter_map(|(label, moment)| Some((label, moment?))).collect()
    };
    vec![
        ("Today", all(vec![("Now", Some(*now)), ("Start of Today", at(Some(today), midnight)), ("End of Today", at(Some(today), last_second))])),
        (
            "Past",
            all(vec![
                ("Yesterday", at(days(-1), clock)),
                ("Start of Week", at(days(-i64::from(today.weekday().num_days_from_sunday())), midnight)),
                ("Start of Month", at(today.with_day(1), midnight)),
                ("Start of Year", at(NaiveDate::from_ymd_opt(today.year(), 1, 1), midnight)),
            ]),
        ),
        (
            "Future",
            all(vec![
                ("Tomorrow", at(days(1), clock)),
                ("Next Week", at(days(7), clock)),
                ("Next Month", at(when::add_months(today, 1), clock)),
                ("Next Year", at(when::add_months(today, 12), clock)),
            ]),
        ),
    ]
}

fn moment_row(view: &mut ui::View, label: &str, moment: &DateTime<Local>) -> Value {
    let seconds = moment.timestamp().to_string();
    let actions = vec![
        view.action("Copy Timestamp", "copy", seconds.as_str()),
        view.action("Copy as ISO 8601", "copy", moment.format("%Y-%m-%dT%H:%M:%S%:z").to_string()),
    ];
    let said = moment.format("%Y-%m-%d %-I:%M:%S%P GMT%:z").to_string();
    kit::row(label, "raycast-Clock", &seconds, label, &[&said], actions)
}

fn timestamps(state: &mut Value) -> Value {
    let now = Local::now();
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let mut input = vec![];
    if !query.is_empty() {
        match when::parse(&query, &now) {
            Some(moment) => input.push(moment_row(&mut view, &format!("\u{201c}{}\u{201d}", kit::short(&query, 60)), &moment)),
            None => {
                let hint = "Try \u{201c}tomorrow at 5pm\u{201d}, \u{201c}3 weeks ago\u{201d} or \u{201c}2026-12-25 08:30\u{201d}";
                input.push(kit::row("unknown", "raycast-QuestionMark", "This is not a date yet", hint, &[], vec![]));
            }
        }
    }
    let copied = state["copied"].as_i64().and_then(|seconds| Local.timestamp_opt(seconds, 0).single());
    if let Some(moment) = copied {
        input.push(moment_row(&mut view, "From Your Clipboard", &moment));
    }
    let mut sections = vec![];
    if !input.is_empty() {
        sections.push(ui::section("Input", input));
    }
    for (title, moments) in moments(&now) {
        let rows = moments.iter().map(|(label, moment)| moment_row(&mut view, label, moment)).collect();
        sections.push(ui::section(title, rows));
    }
    kit::results(view, state, &TIMESTAMPS, sections, json!({}))
}

/// The timestamp on the clipboard, when it holds nothing else.
async fn copied(ctx: &ExtensionContext) -> Option<i64> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.ok()?;
    let text = reply.as_str().or_else(|| reply["text"].as_str())?.trim();
    (text.len() <= 13 && text.starts_with(|c: char| c.is_ascii_digit())).then(|| when::timestamp(text))?
}

// ---------------------------------------------------------------- Date formats

const FORMATS: Spec = Spec { title: "PHP Date Formats", placeholder: "Enter a PHP date format, such as Y-m-d", hint: "" };

/// The characters of PHP's `date()`, by section.
const CHARACTERS: [(&str, &[(char, &str)]); 7] = [
    (
        "Day",
        &[
            ('d', "Day of the month with two digits"),
            ('D', "Day of the week, three letters"),
            ('j', "Day of the month"),
            ('l', "Day of the week, full name"),
            ('N', "Day of the week as a number, Monday is 1"),
            ('S', "English ending for the day of the month"),
            ('w', "Day of the week as a number, Sunday is 0"),
            ('z', "Day of the year, starting from 0"),
        ],
    ),
    ("Week", &[('W', "ISO 8601 week of the year")]),
    (
        "Month",
        &[
            ('F', "Month, full name"),
            ('m', "Month with two digits"),
            ('M', "Month, three letters"),
            ('n', "Month as a number"),
            ('t', "Number of days in the month"),
        ],
    ),
    (
        "Year",
        &[
            ('L', "1 in a leap year, otherwise 0"),
            ('o', "Year that the ISO 8601 week belongs to"),
            ('Y', "Year with four digits"),
            ('y', "Year with two digits"),
        ],
    ),
    (
        "Time",
        &[
            ('a', "am or pm"),
            ('A', "AM or PM"),
            ('B', "Swatch Internet Time"),
            ('g', "Hour from 1 to 12"),
            ('G', "Hour from 0 to 23"),
            ('h', "Hour from 01 to 12, two digits"),
            ('H', "Hour from 00 to 23, two digits"),
            ('i', "Minutes with two digits"),
            ('s', "Seconds with two digits"),
            ('u', "Microseconds"),
            ('v', "Milliseconds"),
        ],
    ),
    (
        "Timezone",
        &[
            ('e', "Timezone name"),
            ('I', "1 during daylight saving time, otherwise 0"),
            ('O', "Difference to UTC without a colon"),
            ('P', "Difference to UTC with a colon"),
            ('p', "Like P, but Z for UTC (PHP 8.0)"),
            ('T', "Timezone abbreviation, or the difference to UTC"),
            ('Z', "Difference to UTC in seconds"),
        ],
    ),
    ("Full Date and Time", &[('c', "ISO 8601 date"), ('r', "RFC 2822 date"), ('U', "Unix timestamp in seconds")]),
];

/// The system's timezone. Its name is unknown on a few systems; the time is then given in UTC.
fn zone() -> Tz {
    iana_time_zone::get_timezone().ok().and_then(|name| name.parse().ok()).unwrap_or(Tz::UTC)
}

/// The value of one format character, or `None` when PHP prints the character itself.
fn value(character: char, time: &DateTime<Tz>) -> Option<String> {
    let print = |pattern: &str| time.format(pattern).to_string();
    let east = time.offset().fix().local_minus_utc();
    Some(match character {
        'd' => print("%d"),
        'D' => print("%a"),
        'j' => print("%-d"),
        'l' => print("%A"),
        'N' => print("%u"),
        'S' => match (time.day() % 10, time.day()) {
            (_, 11..=13) => "th",
            (1, _) => "st",
            (2, _) => "nd",
            (3, _) => "rd",
            _ => "th",
        }
        .into(),
        'w' => print("%w"),
        'z' => time.ordinal0().to_string(),
        'W' => print("%V"),
        'F' => print("%B"),
        'm' => print("%m"),
        'M' => print("%b"),
        'n' => print("%-m"),
        't' => time.date_naive().num_days_in_month().to_string(),
        'L' => u8::from(time.date_naive().leap_year()).to_string(),
        'o' => print("%G"),
        'Y' => print("%Y"),
        'y' => print("%y"),
        'a' => print("%P"),
        'A' => print("%p"),
        // A thousand beats a day, counted in Swiss winter time.
        'B' => {
            let seconds = (time.timestamp() + 3600).rem_euclid(86_400);
            format!("{:03}", seconds * 10 / 864)
        }
        'g' => print("%-I"),
        'G' => print("%-H"),
        'h' => print("%I"),
        'H' => print("%H"),
        'i' => print("%M"),
        's' => print("%S"),
        'u' => format!("{:06}", time.nanosecond() % 1_000_000_000 / 1000),
        'v' => format!("{:03}", time.nanosecond() % 1_000_000_000 / 1_000_000),
        'e' => time.timezone().name().into(),
        'I' => u8::from(!time.offset().dst_offset().is_zero()).to_string(),
        'O' => print("%z"),
        'P' => print("%:z"),
        'p' if east == 0 => "Z".into(),
        'p' => print("%:z"),
        // Zones without letters of their own are written as +05 or +0545.
        'T' => time.offset().abbreviation().map_or_else(|| print("%:z").replace(":00", "").replace(':', ""), str::to_owned),
        'Z' => east.to_string(),
        'c' => print("%Y-%m-%dT%H:%M:%S%:z"),
        'r' => print("%a, %d %b %Y %H:%M:%S %z"),
        'U' => time.timestamp().to_string(),
        _ => return None,
    })
}

/// What `date($format)` prints. A backslash protects the character after it.
fn format(input: &str, time: &DateTime<Tz>) -> String {
    let (mut out, mut characters) = (String::new(), input.chars());
    while let Some(character) = characters.next() {
        if character == '\\' {
            out.extend(characters.next());
        } else {
            match value(character, time) {
                Some(value) => out.push_str(&value),
                None => out.push(character),
            }
        }
    }
    out
}

/// Actions add characters to the input, but the app leaves its search field as it was. So a
/// change in the field is repeated at the end of the input instead of replacing it.
fn edited(input: &str, before: &str, after: &str) -> String {
    if after.is_empty() {
        return String::new();
    }
    if let Some(added) = after.strip_prefix(before) {
        return format!("{input}{added}");
    }
    if let Some(removed) = before.strip_prefix(after) {
        let keep = input.chars().count().saturating_sub(removed.chars().count());
        return input.chars().take(keep).collect();
    }
    after.to_owned()
}

/// The field as it is: spaces belong to a format.
fn field(payload: &Value) -> String {
    ui::bounded(ui::text(payload, "searchText"), 200).replace(['\n', '\t'], " ")
}

async fn favorites(ctx: &ExtensionContext) -> Result<Vec<String>, String> {
    let store = sdk::read_store(ctx, "favorites").await?;
    Ok(kit::list(&store["formats"]).iter().filter_map(Value::as_str).map(str::to_owned).take(kit::MOST_ROWS).collect())
}

fn quoted(text: &str) -> String {
    format!("\u{201c}{}\u{201d}", kit::short(text, 40))
}

async fn formats(ctx: &ExtensionContext, state: &mut Value) -> Result<Value, String> {
    let now = Utc::now().with_timezone(&zone());
    let input = ui::text(state, "input").to_owned();
    let saved = favorites(ctx).await?;
    let mut view = ui::View::default();
    let mut sections = vec![];
    let copies = |view: &mut ui::View, text: &str| {
        vec![
            view.action(&format!("Copy {}", quoted(text)), "copy", text),
            view.action("Copy Formatted Date", "copy", format(text, &now)),
        ]
    };
    if !input.trim().is_empty() {
        let mut actions = copies(&mut view, &input);
        if !saved.contains(&input) {
            actions.push(view.action(&format!("Add {} to Favorites", quoted(&input)), "add", input.as_str()));
        }
        actions.push(view.action("Clear Input", "input", ""));
        let said = quoted(&format(&input, &now));
        sections.push(ui::section("Your Input", vec![kit::row("input", "raycast-Text", &input, "", &[&said], actions)]));
    }
    if !saved.is_empty() {
        let rows = saved
            .iter()
            .map(|favorite| {
                let mut actions = copies(&mut view, favorite);
                actions.push(view.action(&format!("Remove {} from Favorites", quoted(favorite)), "remove", favorite.as_str()));
                let said = quoted(&format(favorite, &now));
                kit::row(&format!("favorite-{favorite}"), "raycast-Star", favorite, "", &[&said], actions)
            })
            .collect();
        sections.push(ui::section("Your Favorites", rows));
    }
    for (title, characters) in CHARACTERS {
        let rows = characters
            .iter()
            .map(|(character, about)| {
                let next = format!("{input}{character}");
                let mut actions = vec![view.action(&format!("Add \u{201c}{character}\u{201d} to Input"), "input", next.as_str())];
                if input.is_empty() {
                    actions.push(view.action(&format!("Copy {}", quoted(&next)), "copy", next.as_str()));
                } else {
                    actions.push(view.action(&format!("Copy {}", quoted(&next)), "copy", next.as_str()));
                    actions.push(view.action("Clear Input", "input", ""));
                }
                let said = quoted(&value(*character, &now).unwrap_or_default());
                kit::row(&format!("character-{character}"), "raycast-Calendar", &character.to_string(), about, &[&said], actions)
            })
            .collect();
        sections.push(ui::section(title, rows));
    }
    let typed = ui::text(state, "field").to_owned();
    Ok(kit::results(view, state, &FORMATS, sections, json!({"searchText": typed})))
}

async fn change_favorites(ctx: &ExtensionContext, format: &str, add: bool) -> Result<(), String> {
    let format = format.to_owned();
    sdk::update_store(ctx, "favorites", move |store| {
        let mut kept: Vec<Value> = kit::list(&store["formats"]).iter().filter(|f| **f != format).cloned().collect();
        if add {
            kept.push(json!(format));
        }
        *store = json!({"formats": kept});
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn formats_command(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        kit::RUN => {
            let typed = field(payload);
            (state["field"], state["input"]) = (json!(typed), json!(typed));
        }
        kit::SEARCH => {
            let typed = field(payload);
            state["input"] = json!(edited(ui::text(state, "input"), ui::text(state, "field"), &typed));
            state["field"] = json!(typed);
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "input" => state["input"] = json!(ui::bounded(text, 400)),
                "add" | "remove" => change_favorites(ctx, text, verb == "add").await?,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    formats(ctx, state).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "php-date-formats" {
        return formats_command(ctx, op, payload, state).await;
    }
    match op {
        kit::RUN => {
            state["query"] = json!(kit::typed(payload));
            state["copied"] = json!(copied(ctx).await);
        }
        kit::SEARCH => state["query"] = json!(kit::typed(payload)),
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            if verb == "refresh" {
                state["copied"] = json!(copied(ctx).await);
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(timestamps(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(zone: &str, y: i32, m: u32, d: u32, time: (u32, u32, u32)) -> DateTime<Tz> {
        zone.parse::<Tz>().unwrap().with_ymd_and_hms(y, m, d, time.0, time.1, time.2).unwrap()
    }

    #[test]
    fn formats_match_php() {
        // Checked against the tables in the PHP manual.
        let winter = at("America/New_York", 2027, 1, 3, (0, 5, 9));
        for (input, expected) in [
            ("Y-m-d H:i:s", "2027-01-03 00:05:09"),
            ("D, l jS F y", "Sun, Sunday 3rd January 27"),
            ("N w z W o t L", "7 0 2 53 2026 31 0"),
            ("g G h H a A", "12 0 12 00 am AM"),
            ("O P p T I Z e", "-0500 -05:00 -05:00 EST 0 -18000 America/New_York"),
            ("c", "2027-01-03T00:05:09-05:00"),
            ("r", "Sun, 03 Jan 2027 00:05:09 -0500"),
            ("U B u v", "1798952709 253 000000 000"),
            ("\\Y\\\\ \u{0434}\u{0435}\u{043D}\u{044C} \u{1F389} \\", "Y\\ \u{0434}\u{0435}\u{043D}\u{044C} \u{1F389} "),
            ("", ""),
        ] {
            assert_eq!(format(input, &winter), expected, "{input}");
        }
        let summer = at("Europe/Berlin", 2028, 7, 12, (13, 0, 0));
        assert_eq!(format("jS g A T I L", &summer), "12th 1 PM CEST 1 1");
        assert_eq!(format("p", &at("UTC", 2026, 1, 1, (0, 0, 0))), "Z");
        assert_eq!(format("T", &at("Asia/Almaty", 2026, 1, 1, (0, 0, 0))), "+05");
        let ends: Vec<_> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 31].iter().map(|d| format("S", &at("UTC", 2026, 1, *d, (0, 0, 0)))).collect();
        assert_eq!(ends, ["st", "nd", "rd", "th", "th", "th", "th", "st", "nd", "rd", "st"]);
    }

    #[test]
    fn every_listed_character_has_a_value() {
        let now = at("UTC", 2026, 12, 24, (1, 2, 3));
        for (_, characters) in CHARACTERS {
            for (character, _) in characters {
                assert!(value(*character, &now).is_some_and(|v| !v.is_empty()), "{character}");
            }
        }
    }

    #[test]
    fn typing_continues_an_input_built_with_actions() {
        assert_eq!(edited("dm", "d", "dY"), "dmY");
        assert_eq!(edited("dmY", "dY", "d"), "dm");
        assert_eq!(edited("dm", "d", ""), "");
        assert_eq!(edited("", "dm", "dmY"), "Y");
        assert_eq!(edited("dm", "d", "x"), "x");
        assert_eq!(edited("\u{0434}\u{1F389}", "\u{0434}\u{1F389}", "\u{0434}"), "\u{0434}");
    }

    #[test]
    fn common_moments_are_in_order() {
        let now = Local::now();
        let sections = moments(&now);
        let of = |label: &str| sections.iter().flat_map(|(_, m)| m).find(|(l, _)| *l == label).unwrap().1;
        assert!(of("Start of Year") <= of("Start of Month") && of("Start of Month") <= of("Start of Today"));
        assert!(of("Start of Week") <= of("Start of Today") && of("Start of Today") <= now && now <= of("End of Today") + Duration::seconds(1));
        assert!(of("Tomorrow") < of("Next Week") && of("Next Week") < of("Next Month") && of("Next Month") < of("Next Year"));
        assert_eq!(of("Start of Week").weekday(), chrono::Weekday::Sun);
    }
}
