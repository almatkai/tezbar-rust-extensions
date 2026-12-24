//! Vietnamese Calendar: a month grid with lunar dates, the holidays of a year and a date converter.
//!
//! Lunar months begin on the day of the new moon in Vietnam. The month with the winter solstice is
//! the 11th, and in a year with thirteen months the first month without a principal solar term is
//! the leap month. Both events come from the short series in Meeus, "Astronomical Algorithms".
use crate::kit::{self, MAIN};
use crate::scene::{Anchor, Scene};
use chrono::{Datelike, Duration, Months, NaiveDate, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FIRST_YEAR: i32 = 1800;
const LAST_YEAR: i32 = 2199;
const SYNODIC: f64 = 29.530588861;
/// Hours ahead of UTC, in days.
const HANOI: f64 = 7.0 / 24.0;

// ---- Astronomy ----

fn sine(degrees: f64) -> f64 {
    degrees.to_radians().sin()
}

/// The difference between uniform time and the earth's rotation, in days.
fn clock_error(year: f64) -> f64 {
    const SECONDS: [(f64, f64); 9] = [
        (1800., 13.7), (1850., 7.1), (1900., -2.7), (1940., 24.3), (1970., 40.2), (2000., 63.8), (2020., 69.4), (2050., 80.), (2200., 250.),
    ];
    let pair = SECONDS.windows(2).find(|p| year <= p[1].0).unwrap_or(&SECONDS[7..]);
    let ((from, low), (to, high)) = (pair[0], pair[1]);
    (low + (high - low) * (year - from) / (to - from)) / 86400.
}

fn julian(date: NaiveDate) -> i64 {
    i64::from(date.num_days_from_ce()) + 1_721_425
}

fn calendar_date(julian: i64) -> Option<NaiveDate> {
    NaiveDate::from_num_days_from_ce_opt(i32::try_from(julian - 1_721_425).ok()?)
}

/// The day in Vietnam of new moon number `k`, counted from January 2000.
fn new_moon(k: i64) -> i64 {
    let k = k as f64;
    let t = k / 1236.85;
    let mean = 2451550.09766 + SYNODIC * k + 0.00015437 * t * t;
    let e = 1. - 0.002516 * t - 0.0000074 * t * t;
    let sun = 2.5534 + 29.1053567 * k - 0.0000014 * t * t;
    let moon = 201.5643 + 385.81693528 * k + 0.0107582 * t * t;
    let node = 160.7108 + 390.67050284 * k - 0.0016118 * t * t;
    let terms = [
        (-0.4072, moon), (0.17241 * e, sun), (0.01608, 2. * moon), (0.01039, 2. * node), (0.00739 * e, moon - sun),
        (-0.00514 * e, moon + sun), (0.00208 * e * e, 2. * sun), (-0.00111, moon - 2. * node), (-0.00057, moon + 2. * node),
        (0.00056 * e, 2. * moon + sun), (-0.00042, 3. * moon), (0.00042 * e, sun + 2. * node), (0.00038 * e, sun - 2. * node),
        (-0.00024 * e, 2. * moon - sun), (-0.00017, 124.7746 - 1.56375588 * k),
    ];
    let time = mean + terms.iter().map(|(size, angle)| size * sine(*angle)).sum::<f64>();
    (time - clock_error(2000. + k / 12.3685) + HANOI + 0.5).floor() as i64
}

/// The sun's apparent longitude in degrees when day `julian` begins in Vietnam.
fn sun(julian: i64) -> f64 {
    let time = julian as f64 - 0.5 - HANOI;
    let t = (time + clock_error(2000. + (time - 2451545.) / 365.25) - 2451545.) / 36525.;
    let anomaly = 357.52911 + 35999.05029 * t - 0.0001537 * t * t;
    let centre = (1.914602 - 0.004817 * t) * sine(anomaly) + 0.019993 * sine(2. * anomaly) + 0.000289 * sine(3. * anomaly);
    let mean = 280.46646 + 36000.76983 * t + 0.0003032 * t * t;
    (mean + centre - 0.00569 - 0.00478 * sine(125.04 - 1934.136 * t)).rem_euclid(360.)
}

/// The last new moon on or before a day.
fn moon_before(day: i64) -> i64 {
    let mut k = ((day as f64 - 2451550.) / SYNODIC).round() as i64;
    while new_moon(k) > day {
        k -= 1;
    }
    while new_moon(k + 1) <= day {
        k += 1;
    }
    k
}

/// How many principal terms (30 degrees each) the sun has passed when month `k` begins.
fn principal(k: i64) -> i64 {
    (sun(new_moon(k)) / 30.) as i64
}

/// The new moon of the 11th month, the one with the winter solstice of a solar year.
fn eleventh(year: i32) -> i64 {
    let k = NaiveDate::from_ymd_opt(year, 12, 31).map_or(0, |d| moon_before(julian(d)));
    if principal(k) >= 9 { k - 1 } else { k }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Lunar {
    day: i64,
    month: i64,
    year: i32,
    leap: bool,
}

fn lunar(date: NaiveDate) -> Lunar {
    let day = julian(date);
    let k = moon_before(day);
    let this = eleventh(date.year());
    let (base, next, end) = if k < this {
        (eleventh(date.year() - 1), this, date.year())
    } else {
        (this, eleventh(date.year() + 1), date.year() + 1)
    };
    let leap = (next - base == 13).then(|| (1..13).find(|i| principal(base + i) == principal(base + i + 1))).flatten();
    let place = k - base;
    let number = place - i64::from(leap.is_some_and(|leap| place >= leap));
    Lunar {
        day: day - new_moon(k) + 1,
        month: (number + 10) % 12 + 1,
        year: if number < 2 { end - 1 } else { end },
        leap: leap == Some(place),
    }
}

/// The solar date of a lunar one, if that month has the day (and is repeated, for a leap month).
fn solar(day: i64, month: i64, year: i32, leap: bool) -> Option<NaiveDate> {
    let start = moon_before(julian(NaiveDate::from_ymd_opt(year, 1, 15)?));
    (start..start + 15).find_map(|k| {
        let first = new_moon(k);
        let found = lunar(calendar_date(first)?);
        let fits = (found.month, found.year, found.leap) == (month, year, leap) && day >= 1 && first + day <= new_moon(k + 1);
        fits.then(|| calendar_date(first + day - 1)).flatten()
    })
}

// ---- Names ----

const STEMS: [&str; 10] = ["Giáp", "Ất", "Bính", "Đinh", "Mậu", "Kỷ", "Canh", "Tân", "Nhâm", "Quý"];
const BRANCHES: [&str; 12] = ["Tý", "Sửu", "Dần", "Mão", "Thìn", "Tỵ", "Ngọ", "Mùi", "Thân", "Dậu", "Tuất", "Hợi"];
const TERMS: [&str; 24] = [
    "Xuân phân", "Thanh minh", "Cốc vũ", "Lập hạ", "Tiểu mãn", "Mang chủng", "Hạ chí", "Tiểu thử", "Đại thử", "Lập thu", "Xử thử",
    "Bạch lộ", "Thu phân", "Hàn lộ", "Sương giáng", "Lập đông", "Tiểu tuyết", "Đại tuyết", "Đông chí", "Tiểu hàn", "Đại hàn",
    "Lập xuân", "Vũ thủy", "Kinh trập",
];
/// From Sunday.
const WEEKDAYS: [&str; 7] = ["CN", "T2", "T3", "T4", "T5", "T6", "T7"];

fn pair(stem: i64, branch: i64) -> String {
    format!("{} {}", STEMS[stem.rem_euclid(10) as usize], BRANCHES[branch.rem_euclid(12) as usize])
}

fn year_name(year: i32) -> String {
    pair(i64::from(year) - 4, i64::from(year) - 4)
}

fn month_name(lunar: &Lunar) -> String {
    let year = (i64::from(lunar.year) - 4).rem_euclid(10);
    pair((year % 5 + 1) * 2 + lunar.month - 1, lunar.month + 1)
}

fn day_name(date: NaiveDate) -> String {
    pair(julian(date) + 9, julian(date) + 1)
}

/// The solar term that has begun by the end of the day.
fn term(date: NaiveDate) -> &'static str {
    TERMS[(sun(julian(date) + 1) / 15.) as usize % 24]
}

fn weekday(date: NaiveDate) -> &'static str {
    WEEKDAYS[date.weekday().num_days_from_sunday() as usize]
}

// ---- Holidays ----

/// Day, month, first year (0: no anniversary), name.
const SOLAR_DAYS: [(u32, u32, i32, &str); 37] = [
    (1, 1, 0, "Tết Dương lịch"), (9, 1, 1950, "Học sinh, sinh viên"), (3, 2, 1930, "Thành lập Đảng"), (14, 2, 0, "Lễ Tình nhân"),
    (27, 2, 1955, "Thầy thuốc Việt Nam"), (8, 3, 0, "Quốc tế Phụ nữ"), (20, 3, 0, "Quốc tế Hạnh phúc"), (26, 3, 1931, "Thành lập Đoàn"),
    (1, 4, 0, "Cá tháng Tư"), (30, 4, 1975, "Thống nhất đất nước"), (1, 5, 0, "Quốc tế Lao động"), (7, 5, 1954, "Điện Biên Phủ"),
    (15, 5, 1941, "Thành lập Đội"), (19, 5, 1890, "Ngày sinh Hồ Chí Minh"), (1, 6, 0, "Quốc tế Thiếu nhi"), (21, 6, 1925, "Báo chí Việt Nam"),
    (28, 6, 2001, "Gia đình Việt Nam"), (11, 7, 0, "Dân số Thế giới"), (27, 7, 1947, "Thương binh Liệt sĩ"), (28, 7, 1929, "Công đoàn Việt Nam"),
    (19, 8, 1945, "Cách mạng tháng Tám"), (2, 9, 1945, "Quốc khánh"), (10, 9, 1955, "Mặt trận Tổ quốc"), (1, 10, 0, "Người cao tuổi"),
    (10, 10, 1954, "Giải phóng Thủ đô"), (13, 10, 2004, "Doanh nhân Việt Nam"), (20, 10, 1930, "Phụ nữ Việt Nam"), (31, 10, 0, "Halloween"),
    (9, 11, 2013, "Pháp luật Việt Nam"), (19, 11, 0, "Quốc tế Nam giới"), (20, 11, 1982, "Nhà giáo Việt Nam"), (23, 11, 1946, "Chữ thập đỏ"),
    (24, 11, 2026, "Văn hóa Việt Nam"), (1, 12, 0, "Phòng chống AIDS"), (19, 12, 1946, "Toàn quốc kháng chiến"), (22, 12, 1944, "Quân đội Nhân dân"),
    (24, 12, 0, "Giáng sinh"),
];

const LUNAR_DAYS: [(i64, i64, &str); 13] = [
    (1, 1, "Tết Nguyên đán"), (15, 1, "Tết Nguyên tiêu"), (3, 3, "Tết Hàn thực"), (10, 3, "Giỗ tổ Hùng Vương"), (15, 4, "Lễ Phật đản"),
    (5, 5, "Tết Đoan ngọ"), (7, 7, "Thất tịch"), (15, 7, "Lễ Vu lan"), (15, 8, "Tết Trung thu"), (9, 9, "Tết Trùng cửu"),
    (10, 10, "Tết Trùng thập"), (15, 10, "Tết Hạ nguyên"), (23, 12, "Ông Công, ông Táo"),
];

/// Which Sunday of a month a day is, from 1.
fn sunday(date: NaiveDate) -> Option<u32> {
    (date.weekday() == chrono::Weekday::Sun).then(|| date.day().div_ceil(7))
}

fn solar_days(date: NaiveDate, anniversary: bool) -> Vec<String> {
    let mut out: Vec<String> = SOLAR_DAYS
        .iter()
        .filter(|(day, month, since, _)| (*day, *month) == (date.day(), date.month()) && date.year() >= *since)
        .map(|(_, _, since, name)| match date.year() - since {
            years if anniversary && *since > 0 && years > 0 => format!("{name} ({years} năm)"),
            _ => (*name).to_owned(),
        })
        .collect();
    match (date.month(), sunday(date)) {
        (5, Some(2)) => out.push("Ngày của Mẹ".into()),
        (6, Some(3)) => out.push("Ngày của Cha".into()),
        _ => {}
    }
    out
}

/// A holiday is not repeated in the leap month.
fn lunar_day(lunar: &Lunar) -> Option<&'static str> {
    LUNAR_DAYS.iter().find(|(day, month, _)| !lunar.leap && (*day, *month) == (lunar.day, lunar.month)).map(|(_, _, name)| *name)
}

fn is_new_years_eve(date: NaiveDate) -> bool {
    date.succ_opt().is_some_and(|next| {
        let next = lunar(next);
        (next.day, next.month, next.leap) == (1, 1, false)
    })
}

fn day_off(date: NaiveDate, lunar: &Lunar) -> bool {
    matches!((date.day(), date.month()), (1, 1) | (30, 4) | (1, 5) | (2, 9))
        || ((date.day(), date.month()) == (24, 11) && date.year() >= 2026)
        || (!lunar.leap && matches!((lunar.day, lunar.month), (10, 3) | (1..=3, 1)))
        || (lunar.month == 12 && lunar.day >= 29 && is_new_years_eve(date))
}

// ---- Views ----

/// Tests may move today, so that they do not depend on the season.
fn today() -> NaiveDate {
    #[cfg(feature = "fixture-network")]
    if let Some(day) = std::env::var("TEZBAR_W14_TODAY").ok().and_then(|day| kit::date(&day)) {
        return day;
    }
    chrono::Local::now().date_naive().clamp(first_date(), last_date())
}

fn first_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(FIRST_YEAR, 1, 1).unwrap_or(Utc::now().date_naive())
}

fn last_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(LAST_YEAR, 12, 31).unwrap_or(Utc::now().date_naive())
}

fn covered(date: NaiveDate) -> Result<NaiveDate, String> {
    (first_date()..=last_date())
        .contains(&date)
        .then_some(date)
        .ok_or_else(|| format!("This calendar covers the years {FIRST_YEAR} to {LAST_YEAR}"))
}

fn stored(value: &Value) -> Option<NaiveDate> {
    kit::date(value.as_str()?).filter(|d| covered(*d).is_ok())
}

fn iso(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn relative(date: NaiveDate, today: NaiveDate) -> String {
    match (date - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        days if days > 0 => format!("In {days} days"),
        days => format!("{} days ago", -days),
    }
}

fn lunar_text(lunar: &Lunar) -> String {
    format!("{}/{}/{}{}", lunar.day, lunar.month, lunar.year, if lunar.leap { " (leap month)" } else { "" })
}

fn tile(date: NaiveDate, lunar: &Lunar, today: NaiveDate, inside: bool) -> Value {
    let picture = |dark: bool| {
        let (plain, faint, quiet) = if dark { (0xf2f2f2, 0x6b6b70, 0xa0a0a6) } else { (0x1d1d1f, 0xb4b4ba, 0x6e6e73) };
        let red = if dark { 0xff6961 } else { 0xc9252d };
        let mut scene = Scene::new(96., 84.);
        let number = if date == today {
            scene.panel((14., 4.), (68., 50.), 12., 0x2f6fdb);
            0xffffff
        } else if !inside {
            faint
        } else if day_off(date, lunar) || date.weekday().num_days_from_monday() > 4 {
            red
        } else {
            plain
        };
        scene.number(&date.day().to_string(), (48., 14.), 30., Anchor::Middle, number);
        let small = match (inside, lunar.day) {
            (false, _) => faint,
            (true, 1 | 15) => red,
            _ => quiet,
        };
        scene.number(&format!("{}/{}", lunar.day, lunar.month), (48., 64.), 12., Anchor::Middle, small);
        kit::svg_uri(&scene.svg())
    };
    json!({"light": picture(false), "dark": picture(true)})
}

fn calendar(state: &mut Value) -> Value {
    let today = today();
    let shown = stored(&state["month"]).unwrap_or(today);
    let first = shown.with_day(1).unwrap_or(shown);
    state["month"] = json!(iso(first));
    let mut view = ui::View::default();
    let mut moves = vec![];
    for (title, months, keys) in [
        ("Next Month", 1, &[MAIN, "]"][..]),
        ("Previous Month", -1, &[MAIN, "["]),
        ("Next Year", 12, &[MAIN, "shift", "]"]),
        ("Previous Year", -12, &[MAIN, "shift", "["]),
    ] {
        moves.push(kit::keyed(&mut view, title, "month", months, keys));
    }
    moves.push(kit::keyed(&mut view, "Go to Today", "today", Value::Null, &[MAIN, "t"]));
    let mut item = |id: &str, date: NaiveDate, inside: bool| {
        let lunar = lunar(date);
        let holiday = if inside {
            solar_days(date, false).into_iter().next().or(lunar_day(&lunar).map(str::to_owned)).unwrap_or_default()
        } else {
            String::new()
        };
        let mut ids = vec![view.action("View Day Details", "day", iso(date))];
        ids.extend(moves.iter().cloned());
        let props = json!({
            "id": id, "title": format!("{} {}", weekday(date), date.day()), "subtitle": holiday, "content": tile(date, &lunar, today, inside),
            "keywords": [iso(date), date.format("%d/%m").to_string(), format!("{}/{}", lunar.day, lunar.month), holiday],
            "actionIds": ids,
        });
        ui::node("Grid.Item", props, vec![])
    };
    let now = ui::node("Grid.Section", json!({"title": "Today"}), vec![item("today", today, true)]);
    let start = first - Duration::days(i64::from(first.weekday().num_days_from_monday()));
    let length = first.checked_add_months(Months::new(1)).map_or(31, |next| (next - start).num_days());
    let days: Vec<NaiveDate> = start.iter_days().take(length.div_euclid(7) as usize * 7 + if length % 7 > 0 { 7 } else { 0 }).collect();
    let tiles = days.iter().map(|d| item(&iso(*d), *d, d.month() == first.month())).collect();
    let middle = lunar(first + Duration::days(14));
    let title = first.format("%B %Y").to_string();
    let subtitle = format!(
        "{} · weeks {} to {}",
        year_name(middle.year),
        start.iso_week().week(),
        days.last().map_or(0, |d| d.iso_week().week()),
    );
    let month = ui::node("Grid.Section", json!({"title": title, "subtitle": subtitle}), tiles);
    let props = json!({"columns": 7, "inset": "small", "searchBarPlaceholder": "Find a date or a holiday in this month"});
    view.finish(state, &title, ui::node("Grid", props, vec![now, month]))
}

fn events(state: &mut Value) -> Value {
    let today = today();
    let year = state["year"].as_i64().map_or(today.year(), |y| y as i32).clamp(FIRST_YEAR, LAST_YEAR);
    state["year"] = json!(year);
    let mut view = ui::View::default();
    let mut moves = vec![];
    for (title, step, keys) in [("Next Year", 1, [MAIN, "]"]), ("Previous Year", -1, [MAIN, "["])] {
        moves.push(kit::keyed(&mut view, title, "year", step, &keys));
    }
    moves.push(kit::keyed(&mut view, "Go to This Year", "today", Value::Null, &[MAIN, "t"]));
    let mut months: Vec<Vec<Value>> = vec![vec![]; 12];
    let mut next: Option<Value> = None;
    let days = NaiveDate::from_ymd_opt(year, 1, 1).unwrap_or(today).iter_days().take_while(|d| d.year() == year);
    for date in days {
        let lunar = lunar(date);
        let mut found: Vec<(String, bool)> = solar_days(date, true).into_iter().map(|name| (name, false)).collect();
        match (lunar_day(&lunar), lunar.day) {
            (Some(name), _) => found.push((name.to_owned(), true)),
            (None, day @ (1 | 15)) => {
                let name = if day == 1 { "Mùng 1" } else { "Rằm" };
                found.push((format!("{name} tháng {}{}", lunar.month, if lunar.leap { " nhuận" } else { "" }), true));
            }
            _ => {}
        }
        for (i, (name, by_moon)) in found.into_iter().enumerate() {
            let mut row = |id: String| {
                let mut ids = vec![view.action("View Day Details", "day", iso(date))];
                ids.push(view.action("Copy Event", "copy", format!("{name} - {}", date.format("%d/%m/%Y"))));
                ids.extend(moves.iter().cloned());
                let when = if by_moon { format!(" · {}/{} lunar", lunar.day, lunar.month) } else { String::new() };
                let mut row = ui::list_item(&id, &name, &format!("{}{when}", date.format("%a, %-d %b")), None, ids);
                let (tag, color) = if by_moon { ("Lunar", "red") } else { ("Solar", "blue") };
                row["props"]["accessories"] = json!([{"tag": {"value": tag, "color": color}}, {"text": relative(date, today)}]);
                row
            };
            if next.is_none() && date >= today && year == today.year() {
                next = Some(row("next".into()));
            }
            let shown = row(format!("{}-{i}", iso(date)));
            months[date.month0() as usize].push(shown);
        }
    }
    let mut sections: Vec<Value> = next.into_iter().map(|row| ui::section("Next", vec![row])).collect();
    for (month, rows) in (1..).zip(months) {
        let title = NaiveDate::from_ymd_opt(year, month, 1).map(|d| d.format("%B").to_string()).unwrap_or_default();
        sections.push(ui::section(&title, rows));
    }
    let props = json!({"searchBarPlaceholder": format!("Search the holidays of {year}")});
    view.finish(state, &format!("Holidays in {year}"), ui::node("List", props, sections))
}

/// The same day in other years, by one of three calendars.
fn occurrences(date: NaiveDate, by: &str) -> Vec<NaiveDate> {
    let moon = lunar(date);
    (date.year()..=LAST_YEAR)
        .filter_map(|year| match by {
            "lunar" => {
                let year = moon.year + year - date.year();
                solar(moon.day, moon.month, year, moon.leap).or_else(|| solar(moon.day, moon.month, year, false))
            }
            "week" => NaiveDate::from_weekday_of_month_opt(year, date.month(), date.weekday(), date.day().div_ceil(7) as u8),
            _ => date.with_year(year),
        })
        .filter(|d| covered(*d).is_ok())
        .take(10)
        .collect()
}

fn day(state: &mut Value) -> Value {
    let today = today();
    let date = stored(&state["day"]).unwrap_or(today);
    let moon = lunar(date);
    let parents = solar_days(date, false).iter().any(|name| name.starts_with("Ngày của"));
    let usual = if parents {
        "week"
    } else if lunar_day(&moon).is_some() || matches!(moon.day, 1 | 15) || (moon.month == 1 && moon.day < 4) || is_new_years_eve(date) {
        "lunar"
    } else {
        "solar"
    };
    let by = state["by"].as_str().unwrap_or(usual).to_owned();
    let mut view = ui::View::default();
    let options = [("solar", "Same Solar Date"), ("lunar", "Same Lunar Date"), ("week", "Same Weekday of the Month")];
    let dropdown = view.dropdown("Repeat by", &by, "by", options.into_iter());
    let back = view.callback("back", Value::Null);
    let mut rows = vec![];
    for date in occurrences(date, &by) {
        let moon = lunar(date);
        let mut holidays = solar_days(date, true);
        holidays.extend(lunar_day(&moon).map(str::to_owned));
        if is_new_years_eve(date) {
            holidays.push("Đêm Giao thừa".into());
        }
        let plain = date.format("%d/%m/%Y").to_string();
        let mut facts = vec![
            ("Date", plain.clone()),
            ("Written out", date.format("%A, %-d %B %Y").to_string()),
            ("Relative", relative(date, today)),
            ("Lunar date", lunar_text(&moon)),
            ("Year", year_name(moon.year)),
            ("Month", month_name(&moon)),
            ("Day", day_name(date)),
            ("Solar term", term(date).into()),
            ("Week", date.iso_week().week().to_string()),
        ];
        if !holidays.is_empty() {
            facts.push(("Holiday", holidays.join(", ")));
        }
        if day_off(date, &moon) {
            facts.push(("Public holiday", "Yes".into()));
        }
        let label = |(title, text): (&str, String)| ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]);
        let mut detail = ui::node("List.Item.Detail", json!({}), vec![]);
        detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), facts.into_iter().map(label).collect());
        let ids = vec![view.action("Copy Solar Date", "copy", plain), view.action("Copy Lunar Date", "copy", lunar_text(&moon))];
        let mut row = ui::list_item(&iso(date), &date.format("%a, %-d %b %Y").to_string(), &relative(date, today), None, ids);
        row["children"] = json!([detail]);
        rows.push(row);
    }
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search years", "searchBarAccessory": dropdown, "backActionId": back});
    view.finish(state, &date.format("%-d %B %Y").to_string(), ui::node("List", props, rows))
}

fn convert(state: &mut Value) -> Value {
    let today = today();
    let query = ui::text(state, "query").trim().to_owned();
    let to_solar = state["mode"] == "lunar-to-solar";
    let mut view = ui::View::default();
    let options = [("solar-to-lunar", "Solar to Lunar"), ("lunar-to-solar", "Lunar to Solar")];
    let dropdown = view.dropdown("Direction", if to_solar { "lunar-to-solar" } else { "solar-to-lunar" }, "mode", options.into_iter());
    let typed = kit::number_groups(&query).and_then(|parts| match parts.as_slice() {
        [(y, 4), (m, 1..=2), (d, 1..=2)] | [(d, 1..=2), (m, 1..=2), (y, 4)] => Some((*d, *m, i32::try_from(*y).ok()?)),
        [(d, 1..=2), (m, 1..=2)] => Some((*d, *m, today.year())),
        _ => None,
    });
    // An empty box answers the usual question: what is today?
    let typed = typed.or_else(|| (query.is_empty() && !to_solar).then(|| (today.day(), today.month(), today.year())));
    let mut rows = vec![];
    let mut problem = ("Enter a date", "For example 17/02/2026, 2026-02-17 or 17/2");
    if let Some((d, m, y)) = typed {
        let results: Vec<(NaiveDate, String, String)> = if !(FIRST_YEAR..=LAST_YEAR).contains(&y) {
            problem = ("That year is not covered", "The calendar covers the years 1800 to 2199");
            vec![]
        } else if to_solar {
            problem = ("That lunar date does not exist", "Lunar months have 29 or 30 days");
            [false, true]
                .into_iter()
                .filter_map(|leap| {
                    let date = solar(i64::from(d), i64::from(m), y, leap)?;
                    let text = date.format("%d/%m/%Y").to_string();
                    let note = if leap { "Leap month" } else { "" };
                    Some((date, text, format!("{} {note}", date.format("%A")).trim().to_owned()))
                })
                .collect()
        } else {
            problem = ("That date does not exist", "Write the day first, for example 28/02/2026");
            NaiveDate::from_ymd_opt(y, m, d)
                .map(|date| {
                    let moon = lunar(date);
                    let note = if moon.leap { "Leap month" } else { "" };
                    (date, format!("{}/{}/{}", moon.day, moon.month, moon.year), note.to_owned())
                })
                .into_iter()
                .collect()
        };
        for (date, text, note) in results {
            let moon = lunar(date);
            let ids = vec![view.action("Copy Date", "copy", text.as_str()), view.action("View Day Details", "day", iso(date))];
            let mut row = ui::list_item(&format!("result-{}", rows.len()), &text, &note, None, ids);
            row["props"]["accessories"] = json!([
                {"text": format!("Year {}", year_name(moon.year))},
                {"text": format!("Month {}", month_name(&moon))},
                {"text": format!("Day {}", day_name(date))},
            ]);
            rows.push(row);
        }
    }
    let title = match (to_solar, query.is_empty()) {
        (true, _) => "Solar date",
        (false, true) => "Today's lunar date",
        (false, false) => "Lunar date",
    };
    let content = if rows.is_empty() { ui::empty("List.EmptyView", problem.0, problem.1, &[]) } else { ui::section(title, rows) };
    let props = json!({
        "searchBarPlaceholder": if to_solar { "Lunar date, for example 1/1/2026" } else { "Solar date, for example 17/2/2026" },
        "searchBarAccessory": dropdown, "__hasServerSearch": true, "filtering": false,
    });
    view.finish(state, "Convert Date", ui::node("List", props, vec![content]))
}

fn show(command: &str, state: &mut Value) -> Value {
    if state["day"].is_string() {
        return day(state);
    }
    match command {
        "view-events" => events(state),
        "convert-date" => convert(state),
        _ => calendar(state),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            Ok(show(command, state))
        }
        "extension:search-text-changed" if command == "convert-date" && !state["day"].is_string() => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 100));
            Ok(show(command, state))
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(show(command, state)) };
            match verb.as_str() {
                "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to clipboard").await,
                "day" => {
                    state["day"] = data;
                    state["by"] = Value::Null;
                }
                "back" => state["day"] = Value::Null,
                "by" => state["by"] = payload["formValues"]["value"].clone(),
                "mode" => state["mode"] = payload["formValues"]["value"].clone(),
                "today" => {
                    state["month"] = Value::Null;
                    state["year"] = Value::Null;
                }
                "year" => {
                    let year = state["year"].as_i64().unwrap_or_default() + data.as_i64().unwrap_or_default();
                    let first = i32::try_from(year).ok().and_then(|y| NaiveDate::from_ymd_opt(y, 1, 1)).unwrap_or(NaiveDate::MAX);
                    covered(first)?;
                    state["year"] = json!(year);
                }
                "month" => {
                    let (from, step) = (stored(&state["month"]).unwrap_or_else(today), data.as_i64().unwrap_or_default());
                    let months = Months::new(step.unsigned_abs() as u32);
                    let to = if step < 0 { from.checked_sub_months(months) } else { from.checked_add_months(months) };
                    state["month"] = json!(iso(covered(to.unwrap_or(NaiveDate::MAX))?));
                }
                _ => {}
            }
            Ok(show(command, state))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ymd(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn new_year_days_are_right() {
        // Including 1985, 2007 and 2030, when Vietnam and China differ.
        for (y, m, d) in [
            (1968, 1, 29), (1975, 2, 11), (1985, 1, 21), (2000, 2, 5), (2007, 2, 17), (2015, 2, 19), (2020, 1, 25), (2021, 2, 12),
            (2022, 2, 1), (2023, 1, 22), (2024, 2, 10), (2025, 1, 29), (2026, 2, 17), (2027, 2, 6), (2028, 1, 26), (2029, 2, 13), (2030, 2, 2),
        ] {
            assert_eq!(lunar(ymd(y, m, d)), Lunar { day: 1, month: 1, year: y, leap: false }, "{y}");
            assert_eq!(solar(1, 1, y, false), Some(ymd(y, m, d)));
            assert!(is_new_years_eve(ymd(y, m, d).pred_opt().unwrap()));
        }
    }

    #[test]
    fn leap_months_are_right() {
        for (year, month) in [(1985, 2), (1987, 7), (2004, 2), (2006, 7), (2009, 5), (2012, 4), (2014, 9), (2017, 6), (2020, 4), (2023, 2), (2025, 6), (2028, 5)] {
            let leaps: Vec<i64> = (1..=12).filter(|m| solar(1, *m, year, true).is_some()).collect();
            assert_eq!(leaps, [month], "{year}");
        }
        assert!((1..=12).all(|m| solar(1, m, 2026, true).is_none()));
        assert_eq!(lunar(ymd(2025, 7, 25)), Lunar { day: 1, month: 6, year: 2025, leap: true });
    }

    #[test]
    fn every_day_converts_back() {
        for start in [ymd(1800, 1, 1), ymd(1899, 11, 1), ymd(2024, 1, 1), ymd(2197, 1, 1)] {
            let mut last = lunar(start);
            for date in start.iter_days().skip(1).take(1090) {
                let moon = lunar(date);
                assert!(moon.day == last.day + 1 || (moon.day == 1 && last.day >= 29), "{date}: {moon:?} after {last:?}");
                assert!((1..=30).contains(&moon.day) && (1..=12).contains(&moon.month));
                last = moon;
                if moon.day % 7 == 1 {
                    assert_eq!(solar(moon.day, moon.month, moon.year, moon.leap), Some(date), "{date}");
                }
            }
        }
        assert_eq!((solar(31, 1, 2026, false), solar(1, 13, 2026, false), solar(0, 1, 2026, false)), (None, None, None));
    }

    #[test]
    fn names_are_right() {
        assert_eq!(year_name(2026), "Bính Ngọ");
        assert_eq!(year_name(1984), "Giáp Tý");
        // Tết 2024 was a Giáp Thìn day in a Bính Dần month.
        let tet = ymd(2024, 2, 10);
        assert_eq!((day_name(tet), month_name(&lunar(tet))), ("Giáp Thìn".into(), "Bính Dần".into()));
        assert_eq!((term(ymd(2026, 12, 21)), term(ymd(2026, 12, 22))), ("Đại tuyết", "Đông chí"));
        assert_eq!((term(ymd(2024, 2, 3)), term(ymd(2024, 2, 4))), ("Đại hàn", "Lập xuân"));
    }

    #[test]
    fn holidays_are_found() {
        assert_eq!(solar_days(ymd(2026, 9, 2), true), ["Quốc khánh (81 năm)"]);
        assert!(solar_days(ymd(1944, 9, 2), true).is_empty());
        assert_eq!(solar_days(ymd(2026, 5, 10), false), ["Ngày của Mẹ"]);
        assert_eq!(solar_days(ymd(2026, 6, 21), false), ["Báo chí Việt Nam", "Ngày của Cha"]);
        assert_eq!(lunar_day(&lunar(ymd(2026, 9, 25))), Some("Tết Trung thu"));
        let off = |y, m, d| day_off(ymd(y, m, d), &lunar(ymd(y, m, d)));
        assert!(off(2026, 2, 16) && off(2026, 2, 19) && !off(2026, 2, 20) && off(2026, 4, 26) && !off(2025, 11, 24) && off(2026, 11, 24));
    }

    #[test]
    fn days_repeat_by_each_calendar() {
        assert_eq!(occurrences(ymd(2026, 2, 17), "lunar")[..3], [ymd(2026, 2, 17), ymd(2027, 2, 6), ymd(2028, 1, 26)]);
        assert_eq!(occurrences(ymd(2024, 2, 29), "solar")[..2], [ymd(2024, 2, 29), ymd(2028, 2, 29)]);
        assert_eq!(occurrences(ymd(2026, 5, 10), "week")[..2], [ymd(2026, 5, 10), ymd(2027, 5, 9)]);
        assert_eq!(occurrences(ymd(2197, 1, 1), "solar").len(), 3);
    }
}
