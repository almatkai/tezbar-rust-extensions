//! Calendar words of eleven languages, and dates written by a Unicode date pattern.
//!
//! Patterns follow the rules of date-fns, because people bring their patterns from there.
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Timelike};

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Year,
    Quarter,
    Month,
    Week,
    Date,
    DayOfYear,
    Weekday,
    Hour,
    Minute,
    Second,
}

/// Lists are separated by `|`. Three widths are always: short, long, narrow.
pub struct Language {
    /// First day of the week (0 is Sunday) and the January day that week 1 contains.
    week: (u32, u32),
    /// In a date, and standing alone.
    months: [&'static str; 2],
    short_months: [&'static str; 2],
    narrow_months: [&'static str; 2],
    /// Long, short, two letters, one letter. From Sunday.
    days: [&'static str; 4],
    quarters: [&'static str; 2],
    short_quarters: &'static str,
    narrow_quarters: &'static str,
    halves: [&'static str; 3],
    /// Midnight and noon.
    turns: [&'static str; 3],
    /// Night, morning, afternoon, evening.
    parts: [&'static str; 3],
    eras: [&'static str; 3],
    /// From short to full.
    dates: [&'static str; 4],
    times: [&'static str; 4],
    /// Between a date and a time, for the two short and the two long dates.
    joins: [&'static str; 2],
    ordinal: fn(i64, Unit) -> String,
    /// Titles of a month and of a year in the calendar.
    pub month_title: &'static str,
    pub year_title: &'static str,
    pub month_label: &'static str,
    pub week_label: &'static str,
}

const QUARTERS: &str = "Q1|Q2|Q3|Q4";
const T_QUARTERS: &str = "T1|T2|T3|T4";
const DIGITS: &str = "1|2|3|4";
const MONTH_DIGITS: &str = "1|2|3|4|5|6|7|8|9|10|11|12";
const INITIALS: &str = "J|F|M|A|M|J|J|A|S|O|N|D";
const CHINESE_MONTHS: &str = "一月|二月|三月|四月|五月|六月|七月|八月|九月|十月|十一月|十二月";
const CHINESE_NUMBERS: &str = "一|二|三|四|五|六|七|八|九|十|十一|十二";
const CHINESE_DAYS: &str = "日|一|二|三|四|五|六";
const SUN_MONTHS: &str = "1月|2月|3月|4月|5月|6月|7月|8月|9月|10月|11月|12月";
const KOREAN_MONTHS: &str = "1월|2월|3월|4월|5월|6월|7월|8월|9월|10월|11월|12월";
const JAPANESE_DAYS: &str = "日|月|火|水|木|金|土";
const KOREAN_DAYS: &str = "일|월|화|수|목|금|토";
const THAI_MONTHS: &str = "มกราคม|กุมภาพันธ์|มีนาคม|เมษายน|พฤษภาคม|มิถุนายน|กรกฎาคม|สิงหาคม|กันยายน|ตุลาคม|พฤศจิกายน|ธันวาคม";
const THAI_SHORT_MONTHS: &str = "ม.ค.|ก.พ.|มี.ค.|เม.ย.|พ.ค.|มิ.ย.|ก.ค.|ส.ค.|ก.ย.|ต.ค.|พ.ย.|ธ.ค.";
const THAI_DAYS: &str = "อา.|จ.|อ.|พ.|พฤ.|ศ.|ส.";
const CLOCK: [&str; 4] = ["HH:mm", "HH:mm:ss", "HH:mm:ss z", "HH:mm:ss zzzz"];

fn plain(n: i64, _: Unit) -> String {
    n.to_string()
}

static GERMAN: Language = Language {
    week: (1, 4),
    months: ["Januar|Februar|März|April|Mai|Juni|Juli|August|September|Oktober|November|Dezember"; 2],
    short_months: ["Jan.|Feb.|März|Apr.|Mai|Juni|Juli|Aug.|Sep.|Okt.|Nov.|Dez.", "Jan|Feb|Mär|Apr|Mai|Jun|Jul|Aug|Sep|Okt|Nov|Dez"],
    narrow_months: [INITIALS; 2],
    days: ["Sonntag|Montag|Dienstag|Mittwoch|Donnerstag|Freitag|Samstag", "So.|Mo.|Di.|Mi.|Do.|Fr.|Sa.", "So|Mo|Di|Mi|Do|Fr|Sa", "S|M|D|M|D|F|S"],
    quarters: ["1. Quartal|2. Quartal|3. Quartal|4. Quartal"; 2],
    short_quarters: QUARTERS,
    narrow_quarters: DIGITS,
    halves: ["vorm.|nachm.", "vormittags|nachmittags", "vm.|nm."],
    turns: ["Mitternacht|Mittag"; 3],
    parts: ["nachts|morgens|nachmittags|abends", "nachts|morgens|nachmittags|abends", "nachts|morgens|nachm.|abends"],
    eras: ["n.Chr.", "nach Christus", "n.Chr."],
    dates: ["dd.MM.y", "do MMM y", "do MMMM y", "EEEE, do MMMM y"],
    times: CLOCK,
    joins: [" ", " 'um' "],
    ordinal: |n, _| format!("{n}."),
    month_title: "LLLL yyyy",
    year_title: "yyyy",
    month_label: "LLL",
    week_label: "KW",
};

static ENGLISH: Language = Language {
    week: (0, 1),
    months: ["January|February|March|April|May|June|July|August|September|October|November|December"; 2],
    short_months: ["Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec"; 2],
    narrow_months: [INITIALS; 2],
    days: ["Sunday|Monday|Tuesday|Wednesday|Thursday|Friday|Saturday", "Sun|Mon|Tue|Wed|Thu|Fri|Sat", "Su|Mo|Tu|We|Th|Fr|Sa", "S|M|T|W|T|F|S"],
    quarters: ["1st quarter|2nd quarter|3rd quarter|4th quarter"; 2],
    short_quarters: QUARTERS,
    narrow_quarters: DIGITS,
    halves: ["AM|PM", "a.m.|p.m.", "a|p"],
    turns: ["midnight|noon", "midnight|noon", "mi|n"],
    parts: ["at night|in the morning|in the afternoon|in the evening"; 3],
    eras: ["AD", "Anno Domini", "A"],
    dates: ["MM/dd/yyyy", "MMM d, y", "MMMM do, y", "EEEE, MMMM do, y"],
    times: ["h:mm a", "h:mm:ss a", "h:mm:ss a z", "h:mm:ss a zzzz"],
    joins: [", ", " 'at' "],
    ordinal: |n, _| {
        let ending = match (n % 100, n % 10) {
            (11..=13, _) => "th",
            (_, 1) => "st",
            (_, 2) => "nd",
            (_, 3) => "rd",
            _ => "th",
        };
        format!("{n}{ending}")
    },
    month_title: "LLLL yyyy",
    year_title: "yyyy",
    month_label: "LLL",
    week_label: "Wk",
};

static SPANISH: Language = Language {
    week: (1, 1),
    months: ["enero|febrero|marzo|abril|mayo|junio|julio|agosto|septiembre|octubre|noviembre|diciembre"; 2],
    short_months: ["ene|feb|mar|abr|may|jun|jul|ago|sep|oct|nov|dic"; 2],
    narrow_months: ["e|f|m|a|m|j|j|a|s|o|n|d"; 2],
    days: ["domingo|lunes|martes|miércoles|jueves|viernes|sábado", "dom|lun|mar|mié|jue|vie|sáb", "do|lu|ma|mi|ju|vi|sá", "d|l|m|m|j|v|s"],
    quarters: ["1º trimestre|2º trimestre|3º trimestre|4º trimestre"; 2],
    short_quarters: T_QUARTERS,
    narrow_quarters: DIGITS,
    halves: ["AM|PM", "a.m.|p.m.", "a|p"],
    turns: ["medianoche|mediodia", "medianoche|mediodia", "mn|md"],
    parts: ["de la noche|de la mañana|de la tarde|de la tarde"; 3],
    eras: ["DC", "después de cristo", "DC"],
    dates: ["dd/MM/y", "d MMM y", "d 'de' MMMM 'de' y", "EEEE, d 'de' MMMM 'de' y"],
    times: CLOCK,
    joins: [", ", " 'a las' "],
    ordinal: |n, _| format!("{n}º"),
    month_title: "LLLL yyyy",
    year_title: "yyyy",
    month_label: "LLL",
    week_label: "Sem",
};

static FRENCH: Language = Language {
    week: (1, 4),
    months: ["janvier|février|mars|avril|mai|juin|juillet|août|septembre|octobre|novembre|décembre"; 2],
    short_months: ["janv.|févr.|mars|avr.|mai|juin|juil.|août|sept.|oct.|nov.|déc."; 2],
    narrow_months: [INITIALS; 2],
    days: ["dimanche|lundi|mardi|mercredi|jeudi|vendredi|samedi", "dim.|lun.|mar.|mer.|jeu.|ven.|sam.", "di|lu|ma|me|je|ve|sa", "D|L|M|M|J|V|S"],
    quarters: ["1er trimestre|2ème trimestre|3ème trimestre|4ème trimestre"; 2],
    short_quarters: "1er trim.|2ème trim.|3ème trim.|4ème trim.",
    narrow_quarters: T_QUARTERS,
    halves: ["AM|PM"; 3],
    turns: ["minuit|midi"; 3],
    parts: ["matin|matin|après-midi|soir", "du matin|du matin|de l’après-midi|du soir", "mat.|mat.|ap.m.|soir"],
    eras: ["ap. J.-C", "après Jésus-Christ", "ap. J.-C"],
    dates: ["dd/MM/y", "d MMM y", "d MMMM y", "EEEE d MMMM y"],
    times: CLOCK,
    joins: [", ", " 'à' "],
    ordinal: |n, unit| match (n, unit) {
        (0, _) => "0".into(),
        (1, Unit::Year | Unit::Week | Unit::Hour | Unit::Minute | Unit::Second) => "1ère".into(),
        (1, _) => "1er".into(),
        _ => format!("{n}ème"),
    },
    month_title: "LLLL yyyy",
    year_title: "yyyy",
    month_label: "LLL",
    week_label: "Sem",
};

static ITALIAN: Language = Language {
    week: (1, 4),
    months: ["gennaio|febbraio|marzo|aprile|maggio|giugno|luglio|agosto|settembre|ottobre|novembre|dicembre"; 2],
    short_months: ["gen|feb|mar|apr|mag|giu|lug|ago|set|ott|nov|dic"; 2],
    narrow_months: ["G|F|M|A|M|G|L|A|S|O|N|D"; 2],
    days: ["domenica|lunedì|martedì|mercoledì|giovedì|venerdì|sabato", "dom|lun|mar|mer|gio|ven|sab", "dom|lun|mar|mer|gio|ven|sab", "D|L|M|M|G|V|S"],
    quarters: ["1º trimestre|2º trimestre|3º trimestre|4º trimestre"; 2],
    short_quarters: T_QUARTERS,
    narrow_quarters: DIGITS,
    halves: ["AM|PM", "AM|PM", "m.|p."],
    turns: ["mezzanotte|mezzogiorno"; 3],
    parts: ["di notte|di mattina|del pomeriggio|di sera"; 3],
    eras: ["d.C.", "dopo Cristo", "dC"],
    dates: ["dd/MM/y", "d MMM y", "d MMMM y", "EEEE d MMMM y"],
    times: CLOCK,
    joins: [" "; 2],
    ordinal: plain,
    month_title: "LLLL yyyy",
    year_title: "yyyy",
    month_label: "LLL",
    week_label: "Sett",
};

static JAPANESE: Language = Language {
    week: (0, 1),
    months: [SUN_MONTHS; 2],
    short_months: [SUN_MONTHS; 2],
    narrow_months: [MONTH_DIGITS; 2],
    days: ["日曜日|月曜日|火曜日|水曜日|木曜日|金曜日|土曜日", JAPANESE_DAYS, JAPANESE_DAYS, JAPANESE_DAYS],
    quarters: ["第1四半期|第2四半期|第3四半期|第4四半期"; 2],
    short_quarters: QUARTERS,
    narrow_quarters: DIGITS,
    halves: ["午前|午後"; 3],
    turns: ["深夜|正午"; 3],
    parts: ["深夜|朝|午後|夜"; 3],
    eras: ["西暦", "西暦", "AC"],
    dates: ["y/MM/dd", "y/MM/dd", "y年M月d日", "y年M月d日EEEE"],
    times: ["H:mm", "H:mm:ss", "H:mm:ss z", "H時mm分ss秒 zzzz"],
    joins: [" "; 2],
    ordinal: |n, unit| match unit {
        Unit::Year => format!("{n}年"),
        Unit::Quarter => format!("第{n}四半期"),
        Unit::Month => format!("{n}月"),
        Unit::Week => format!("第{n}週"),
        Unit::Date => format!("{n}日"),
        Unit::Hour => format!("{n}時"),
        Unit::Minute => format!("{n}分"),
        Unit::Second => format!("{n}秒"),
        _ => n.to_string(),
    },
    month_title: "yyyy年M月",
    year_title: "yyyy年",
    month_label: "M月",
    week_label: "週",
};

static KOREAN: Language = Language {
    week: (0, 1),
    months: [KOREAN_MONTHS; 2],
    short_months: [KOREAN_MONTHS; 2],
    narrow_months: [MONTH_DIGITS; 2],
    days: ["일요일|월요일|화요일|수요일|목요일|금요일|토요일", KOREAN_DAYS, KOREAN_DAYS, KOREAN_DAYS],
    quarters: ["1분기|2분기|3분기|4분기"; 2],
    short_quarters: QUARTERS,
    narrow_quarters: DIGITS,
    halves: ["오전|오후"; 3],
    turns: ["자정|정오"; 3],
    parts: ["밤|아침|오후|저녁"; 3],
    eras: ["AD", "서기", "AD"],
    dates: ["y.MM.dd", "y.MM.dd", "y년 M월 d일", "y년 M월 d일 EEEE"],
    times: ["HH:mm", "HH:mm:ss", "a H:mm:ss z", "a H시 mm분 ss초 zzzz"],
    joins: [" "; 2],
    ordinal: |n, unit| match unit {
        Unit::Minute | Unit::Second => n.to_string(),
        Unit::Date => format!("{n}일"),
        _ => format!("{n}번째"),
    },
    month_title: "yyyy년 M월",
    year_title: "yyyy년",
    month_label: "M월",
    week_label: "주",
};

static THAI: Language = Language {
    week: (0, 1),
    months: [THAI_MONTHS; 2],
    short_months: [THAI_SHORT_MONTHS; 2],
    narrow_months: [THAI_SHORT_MONTHS; 2],
    days: ["อาทิตย์|จันทร์|อังคาร|พุธ|พฤหัสบดี|ศุกร์|เสาร์", THAI_DAYS, THAI_DAYS, THAI_DAYS],
    quarters: ["ไตรมาสแรก|ไตรมาสที่สอง|ไตรมาสที่สาม|ไตรมาสที่สี่"; 2],
    short_quarters: QUARTERS,
    narrow_quarters: DIGITS,
    halves: ["ก่อนเที่ยง|หลังเที่ยง"; 3],
    turns: ["เที่ยงคืน|เที่ยง"; 3],
    parts: ["ตอนกลางคืน|ตอนเช้า|ตอนกลางวัน|ตอนเย็น"; 3],
    eras: ["ค.ศ.", "คริสต์ศักราช", "คศ"],
    dates: ["dd/MM/yyyy", "d MMM y", "do MMMM y", "วันEEEEที่ do MMMM y"],
    times: ["H:mm น.", "H:mm:ss น.", "H:mm:ss น. z", "H:mm:ss น. zzzz"],
    joins: [", ", " 'เวลา' "],
    ordinal: plain,
    month_title: "LLLL yyyy",
    year_title: "yyyy",
    month_label: "LLL",
    week_label: "สป.",
};

static VIETNAMESE: Language = Language {
    week: (1, 1),
    months: [
        "tháng 01|tháng 02|tháng 03|tháng 04|tháng 05|tháng 06|tháng 07|tháng 08|tháng 09|tháng 10|tháng 11|tháng 12",
        "Tháng Một|Tháng Hai|Tháng Ba|Tháng Tư|Tháng Năm|Tháng Sáu|Tháng Bảy|Tháng Tám|Tháng Chín|Tháng Mười|Tháng Mười Một|Tháng Mười Hai",
    ],
    short_months: [
        "thg 1|thg 2|thg 3|thg 4|thg 5|thg 6|thg 7|thg 8|thg 9|thg 10|thg 11|thg 12",
        "Thg 1|Thg 2|Thg 3|Thg 4|Thg 5|Thg 6|Thg 7|Thg 8|Thg 9|Thg 10|Thg 11|Thg 12",
    ],
    narrow_months: ["01|02|03|04|05|06|07|08|09|10|11|12", MONTH_DIGITS],
    days: [
        "Chủ Nhật|Thứ Hai|Thứ Ba|Thứ Tư|Thứ Năm|Thứ Sáu|Thứ Bảy",
        "CN|Thứ 2|Thứ 3|Thứ 4|Thứ 5|Thứ 6|Thứ 7",
        "CN|Th 2|Th 3|Th 4|Th 5|Th 6|Th 7",
        "CN|T2|T3|T4|T5|T6|T7",
    ],
    quarters: ["quý I|quý II|quý III|quý IV", "Quý 1|Quý 2|Quý 3|Quý 4"],
    short_quarters: QUARTERS,
    narrow_quarters: DIGITS,
    halves: ["AM|PM", "SA|CH", "am|pm"],
    turns: ["nửa đêm|trưa", "nửa đêm|giữa trưa", "nửa đêm|tr"],
    parts: ["đêm|sáng|chiều|tối", "vào ban đêm|vào buổi sáng|vào buổi chiều|vào buổi tối", "đêm|sg|ch|tối"],
    eras: ["sau CN", "sau Công Nguyên", "SCN"],
    dates: ["dd/MM/y", "d MMM 'năm' y", "'ngày' d MMMM 'năm' y", "EEEE, 'ngày' d MMMM 'năm' y"],
    times: CLOCK,
    joins: [" "; 2],
    ordinal: |n, unit| match (unit, n) {
        (Unit::Quarter, _) => item("I|II|III|IV", n as usize - 1).into(),
        (Unit::Weekday, 7) => "chủ nhật".into(),
        (Unit::Weekday, _) => format!("thứ {}", n + 1),
        (Unit::Week, 1) => "thứ nhất".into(),
        (Unit::DayOfYear, 1) => "đầu tiên".into(),
        (Unit::Week | Unit::DayOfYear, _) => format!("thứ {n}"),
        _ => n.to_string(),
    },
    month_title: "LLLL yyyy",
    year_title: "yyyy",
    month_label: "LLL",
    week_label: "Tuần",
};

const fn chinese(simple: bool) -> Language {
    Language {
        week: (1, 4),
        months: [CHINESE_MONTHS; 2],
        short_months: [SUN_MONTHS; 2],
        narrow_months: [CHINESE_NUMBERS; 2],
        days: [
            "星期日|星期一|星期二|星期三|星期四|星期五|星期六",
            if simple { "周日|周一|周二|周三|周四|周五|周六" } else { "週日|週一|週二|週三|週四|週五|週六" },
            CHINESE_DAYS,
            CHINESE_DAYS,
        ],
        quarters: [if simple { "第一季度|第二季度|第三季度|第四季度" } else { "第一刻鐘|第二刻鐘|第三刻鐘|第四刻鐘" }; 2],
        short_quarters: if simple { "第一季|第二季|第三季|第四季" } else { "第一刻|第二刻|第三刻|第四刻" },
        narrow_quarters: DIGITS,
        halves: ["上午|下午", "上午|下午", "上|下"],
        turns: ["凌晨|中午", "凌晨|中午", "凌晨|午"],
        parts: if simple { ["夜间|早晨|中午|晚上", "夜间|早晨|中午|晚上", "夜|早|下午|晚"] } else { ["夜間|早晨|中午|晚上", "夜間|早晨|中午|晚上", "夜|早|下午|晚"] },
        eras: ["公元"; 3],
        dates: ["yy-MM-dd", "yyyy-MM-dd", "y年M月d日", "y年M月d日 EEEE"],
        times: ["a h:mm", "a h:mm:ss", "z a h:mm:ss", "zzzz a h:mm:ss"],
        joins: [" "; 2],
        ordinal: if simple { |n, unit| chinese_ordinal(n, unit, '时') } else { |n, unit| chinese_ordinal(n, unit, '時') },
        month_title: "yyyy年M月",
        year_title: "yyyy年",
        month_label: "M月",
        week_label: if simple { "周" } else { "週" },
    }
}

fn chinese_ordinal(n: i64, unit: Unit, hour: char) -> String {
    match unit {
        Unit::Date => format!("{n}日"),
        Unit::Hour => format!("{n}{hour}"),
        Unit::Minute => format!("{n}分"),
        Unit::Second => format!("{n}秒"),
        _ => format!("第 {n}"),
    }
}

static SIMPLIFIED: Language = chinese(true);
static TRADITIONAL: Language = chinese(false);

pub fn language(code: &str) -> &'static Language {
    match code {
        "de" => &GERMAN,
        "es" => &SPANISH,
        "fr" => &FRENCH,
        "it" => &ITALIAN,
        "ja" => &JAPANESE,
        "ko" => &KOREAN,
        "th" => &THAI,
        "vi" => &VIETNAMESE,
        "zh-CN" => &SIMPLIFIED,
        "zh-TW" => &TRADITIONAL,
        _ => &ENGLISH,
    }
}

fn item(list: &'static str, at: usize) -> &'static str {
    list.split('|').nth(at).unwrap_or_default()
}

/// The year that owns the week, and the number of the week.
pub fn week_of(date: NaiveDate, starts: u32, first: u32) -> (i32, i64) {
    let monday_first = |d: NaiveDate| d - Duration::days(i64::from((d.weekday().num_days_from_sunday() + 7 - starts) % 7));
    let begin = |year: i32| NaiveDate::from_ymd_opt(year, 1, first).map_or(date, monday_first);
    let year = if date >= begin(date.year() + 1) {
        date.year() + 1
    } else if date >= begin(date.year()) {
        date.year()
    } else {
        date.year() - 1
    };
    (year, (date - begin(year)).num_days() / 7 + 1)
}

enum Part {
    Text(String),
    Token(char, usize, bool),
}

/// Splits a pattern into tokens (letter, length, ordinal) and plain text.
fn parts(pattern: &str) -> Vec<Part> {
    let mut out = vec![];
    let mut rest = pattern.chars().peekable();
    while let Some(c) = rest.next() {
        if c == '\'' {
            if rest.next_if_eq(&'\'').is_some() {
                out.push(Part::Text("'".into()));
                continue;
            }
            let mut text = String::new();
            while let Some(c) = rest.next() {
                if c == '\'' && rest.next_if_eq(&'\'').is_none() {
                    break;
                }
                text.push(c);
            }
            out.push(Part::Text(text));
        } else if c.is_ascii_alphabetic() {
            if "yYQqMLwIdDecihHKkms".contains(c) && rest.next_if_eq(&'o').is_some() {
                out.push(Part::Token(c, 1, true));
                continue;
            }
            let mut length = 1;
            while rest.next_if_eq(&c).is_some() {
                length += 1;
            }
            out.push(Part::Token(c, length, false));
        } else {
            out.push(Part::Text(c.into()));
        }
    }
    out
}

/// Replaces `P` and `p` (the usual date and time of a language) by their patterns.
fn expand(pattern: &str, language: &Language) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    let mut quoted = false;
    while let Some(c) = rest.chars().next() {
        let run = |text: &str, letter: char| text.len() - text.trim_start_matches(letter).len();
        let (dates, times) = (run(rest, 'P'), run(&rest[run(rest, 'P')..], 'p'));
        if quoted || dates + times == 0 {
            quoted ^= c == '\'';
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        if dates > 0 {
            out.push_str(language.dates[dates.min(4) - 1]);
        }
        if dates > 0 && times > 0 {
            out.push_str(language.joins[usize::from(dates > 2)]);
        }
        if times > 0 {
            out.push_str(language.times[times.min(4) - 1]);
        }
        rest = &rest[dates + times..];
    }
    out
}

fn zone(seconds: i32, colon: &str, short: bool) -> String {
    let (sign, minutes) = (if seconds < 0 { '-' } else { '+' }, seconds.abs() / 60);
    match (short, minutes % 60) {
        (true, 0) => format!("{sign}{:02}", minutes / 60),
        (_, rest) => format!("{sign}{:02}{colon}{rest:02}", minutes / 60),
    }
}

fn width(length: usize) -> usize {
    match length {
        4 => 1,
        5 => 2,
        _ => 0,
    }
}

fn token(letter: char, length: usize, ordinal: bool, at: &DateTime<FixedOffset>, language: &Language) -> Result<String, String> {
    let date = at.date_naive();
    let hour = at.hour();
    let weekday = date.weekday().num_days_from_sunday();
    let number = |n: i64, unit: Unit| if ordinal { (language.ordinal)(n, unit) } else { format!("{n:0length$}") };
    let half = usize::from(hour > 11);
    let month = date.month0() as usize;
    let quarter = month / 3;
    let day_name = |length: usize| {
        let form = match length {
            4 => 0,
            5 => 3,
            6 => 2,
            _ => 1,
        };
        item(language.days[form], weekday as usize).to_owned()
    };
    let lower = |text: &str| if length == 3 { text.to_lowercase() } else { text.to_owned() };
    let offset = at.offset().local_minus_utc();
    Ok(match letter {
        'G' => language.eras[width(length)].into(),
        'y' if ordinal => number(date.year().into(), Unit::Year),
        'y' if length == 2 => format!("{:02}", date.year() % 100),
        'y' | 'u' => format!("{:0length$}", date.year()),
        'Y' if length == 2 || length == 4 => {
            return Err(format!("Use \"{}\" for the year, not \"{}\"", "y".repeat(length), "Y".repeat(length)));
        }
        'Y' => number(week_of(date, language.week.0, language.week.1).0.into(), Unit::Year),
        'R' => format!("{:0length$}", date.iso_week().year()),
        'Q' | 'q' => match length {
            3 => item(language.short_quarters, quarter).into(),
            4 => item(language.quarters[usize::from(letter == 'q')], quarter).into(),
            5.. => item(language.narrow_quarters, quarter).into(),
            _ => number(quarter as i64 + 1, Unit::Quarter),
        },
        'M' | 'L' => {
            let alone = usize::from(letter == 'L');
            match length {
                3 => item(language.short_months[alone], month).into(),
                4 => item(language.months[alone], month).into(),
                5.. => item(language.narrow_months[alone], month).into(),
                _ => number(month as i64 + 1, Unit::Month),
            }
        }
        'w' => number(week_of(date, language.week.0, language.week.1).1, Unit::Week),
        'I' => number(date.iso_week().week().into(), Unit::Week),
        'd' => number(date.day().into(), Unit::Date),
        'D' if !ordinal && length < 3 => {
            return Err(format!("Use \"{}\" for the day of the month, not \"{}\"", "d".repeat(length), "D".repeat(length)));
        }
        'D' => number(date.ordinal().into(), Unit::DayOfYear),
        'E' => day_name(length),
        'e' | 'c' | 'i' if length > 2 => day_name(length),
        'e' | 'c' => number(((weekday + 7 - language.week.0) % 7 + 1).into(), Unit::Weekday),
        'i' => number(date.weekday().number_from_monday().into(), Unit::Weekday),
        'a' => lower(item(language.halves[width(length)], half)),
        'b' => lower(match hour {
            0 => item(language.turns[width(length)], 0),
            12 => item(language.turns[width(length)], 1),
            _ => item(language.halves[width(length)], half),
        }),
        'B' => {
            let part = match hour {
                17.. => 3,
                12.. => 2,
                4.. => 1,
                _ => 0,
            };
            item(language.parts[width(length)], part).into()
        }
        'h' => number(i64::from((hour + 11) % 12 + 1), Unit::Hour),
        'H' => number(hour.into(), Unit::Hour),
        'K' => number((hour % 12).into(), Unit::Hour),
        'k' => number(if hour == 0 { 24 } else { hour.into() }, Unit::Hour),
        'm' => number(at.minute().into(), Unit::Minute),
        's' => number(at.second().into(), Unit::Second),
        'S' => {
            let digits = format!("{:03}", at.timestamp_subsec_millis());
            digits.chars().chain(std::iter::repeat('0')).take(length).collect()
        }
        'X' if offset == 0 => "Z".into(),
        'X' | 'x' => match length {
            1 => zone(offset, "", true),
            2 | 4 => zone(offset, "", false),
            _ => zone(offset, ":", false),
        },
        'O' | 'z' if length > 3 => format!("GMT{}", zone(offset, ":", false)),
        'O' | 'z' => {
            let (sign, minutes) = (if offset < 0 { '-' } else { '+' }, offset.abs() / 60);
            match minutes % 60 {
                0 => format!("GMT{sign}{}", minutes / 60),
                rest => format!("GMT{sign}{}:{rest:02}", minutes / 60),
            }
        }
        't' => format!("{:0length$}", at.timestamp()),
        'T' => format!("{:0length$}", at.timestamp_millis()),
        _ => return Err(format!("\"{letter}\" is not a date token. Put plain words in single quotes")),
    })
}

pub fn write(pattern: &str, at: &DateTime<FixedOffset>, language: &Language) -> Result<String, String> {
    if pattern.len() > 500 {
        return Err("The date format is too long".into());
    }
    parts(&expand(pattern, language))
        .into_iter()
        .map(|part| match part {
            Part::Text(text) => Ok(text),
            Part::Token(letter, length, ordinal) => token(letter, length, ordinal, at, language),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(text).unwrap()
    }

    #[test]
    fn patterns_are_written() {
        let time = at("2026-03-03T13:02:03.045+05:30");
        for (code, pattern, expected) in [
            ("en", "yyyy-MM-dd", "2026-03-03"), ("en", "EEEE, MMMM do, yyyy", "Tuesday, March 3rd, 2026"), ("en", "yy yo QQQ Qo", "26 2026th Q1 1st"),
            ("en", "h:mm a|aaa|aaaa|bbbb|B", "1:02 PM|pm|p.m.|p.m.|in the afternoon"), ("en", "HH kk KK SSS SS SSSSS", "13 13 01 045 04 04500"),
            ("en", "X XX XXX x O OOOO", "+0530 +0530 +05:30 +0530 GMT+5:30 GMT+05:30"), ("en", "'Week' w", "Week 10"),
            ("en", "w I e c i DDD", "10 10 3 3 2 062"), ("en", "'it''s' d", "it's 3"), ("en", "d ''", "3 '"), ("en", "PPPp", "March 3rd, 2026 at 1:02 PM"),
            ("de", "EEE, d. MMM / LLL", "Di., 3. März / Mär"), ("de", "PPPp", "3. März 2026 um 13:02"), ("es", "PPPP", "martes, 3 de marzo de 2026"),
            ("fr", "do MMMM ho", "3ème mars 1ère"), ("it", "EEEE d MMMM", "martedì 3 marzo"), ("ja", "yyyy年M月d日(EEE)", "2026年3月3日(火)"),
            ("ko", "PPPP", "2026년 3월 3일 화요일"), ("th", "PP", "3 มี.ค. 2026"), ("vi", "PPPP Qo io", "Thứ Ba, ngày 3 tháng 03 năm 2026 I thứ 3"),
            ("zh-CN", "PPPP a", "2026年3月3日 星期二 下午"), ("zh-TW", "EEE ho", "週二 1時"), ("??", "MMM", "Mar"), ("en", "", ""), ("en", "日 🙂 d", "日 🙂 3"),
        ] {
            assert_eq!(write(pattern, &time, language(code)).as_deref(), Ok(expected), "{code} {pattern}");
        }
    }

    #[test]
    fn confusing_patterns_are_refused() {
        let time = at("2026-03-03T00:00:00Z");
        for pattern in ["YYYY-MM-DD", "DD", "D", "YY", "n", "yyyy j", "Pq P l"] {
            assert!(write(pattern, &time, &ENGLISH).is_err(), "{pattern}");
        }
        assert!(write(&"y".repeat(501), &time, &ENGLISH).is_err());
        assert_eq!(write("XXX xxx O", &time, &ENGLISH).as_deref(), Ok("Z +00:00 GMT+0"));
        assert_eq!(write("'open d", &time, &ENGLISH).as_deref(), Ok("open d"));
    }

    #[test]
    fn weeks_are_counted() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!((week_of(day(2026, 12, 31), 1, 4), week_of(day(2027, 1, 3), 1, 4)), ((2026, 53), (2026, 53)));
        assert_eq!((week_of(day(2026, 12, 27), 0, 1), week_of(day(2026, 12, 26), 0, 1)), ((2027, 1), (2026, 52)));
        assert_eq!(week_of(day(2026, 1, 1), 6, 1), (2026, 1));
    }
}
