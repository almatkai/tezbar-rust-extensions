//! Finds ayahs and copies them with a reference. The text comes from Quran.com, is checked for
//! completeness, saved once and never changed: after the first use everything works offline.
use crate::shared::{self, common, failure, list, ACT, MORE, PAGE, RUN, SEARCH};
use regex::Regex;
use serde_json::{json, Value};
use std::{fmt::Write, sync::Arc};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;
use unicode_normalization::UnicodeNormalization;

const API: &str = "https://api.quran.com/api/v4";
const SITE: &str = "https://quran.com";
const AYAHS: usize = 6236;
const FOUND: usize = 30;
/// Vowel signs, pause marks and the letter extender that may follow a letter.
const MARKS: &str = "[\u{640}\u{64B}-\u{65F}\u{670}\u{6D6}-\u{6ED}]*";
const ALIKE: [&str; 4] = ["اأإآٱ", "يىئ", "هة", "وؤ"];

struct Surah {
    name: String,
    latin: String,
    count: usize,
    /// Index of its first ayah.
    first: usize,
}

struct Ayah {
    surah: usize,
    number: usize,
    uthmani: String,
    imlai: String,
}

struct Quran {
    surahs: Vec<Surah>,
    ayahs: Vec<Ayah>,
}

fn is_mark(c: char) -> bool {
    matches!(c, '\u{640}' | '\u{64B}'..='\u{65F}' | '\u{670}' | '\u{6D6}'..='\u{6ED}')
}

/// Letters and digits in one spelling, for finding surah names.
fn searchable(text: &str) -> String {
    let mut out = String::new();
    for c in text.nfkc().filter(|c| !is_mark(*c)).flat_map(char::to_lowercase) {
        match c {
            'أ' | 'إ' | 'آ' | 'ٱ' => out.push('ا'),
            'ى' | 'ئ' => out.push('ي'),
            'ؤ' => out.push('و'),
            'ة' => out.push('ه'),
            'ء' | '\'' | '’' => {}
            c if c.is_alphanumeric() => out.push(c),
            _ if out.ends_with(' ') || out.is_empty() => {}
            _ => out.push(' '),
        }
    }
    out.trim_end().to_owned()
}

impl Quran {
    /// Accepts the saved text only when every ayah of every surah is there, in order.
    fn new(saved: &Value) -> Option<Self> {
        let mut surahs = vec![];
        let mut first = 0;
        for row in list(&saved["surahs"]) {
            let count = row[2].as_u64().filter(|n| (1..=286).contains(n))? as usize;
            let (name, latin) = (row[0].as_str()?.to_owned(), row[1].as_str()?.to_owned());
            surahs.push(Surah { name, latin, count, first });
            first += count;
        }
        let (uthmani, imlai) = (list(&saved["uthmani"]), list(&saved["imlai"]));
        if surahs.len() != 114 || first != AYAHS || uthmani.len() != AYAHS || imlai.len() != AYAHS {
            return None;
        }
        let mut ayahs = Vec::with_capacity(AYAHS);
        for (index, surah) in surahs.iter().enumerate() {
            for number in 1..=surah.count {
                let at = surah.first + number - 1;
                let text = |rows: &[Value]| rows[at].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
                ayahs.push(Ayah { surah: index + 1, number, uthmani: text(uthmani)?, imlai: text(imlai)? });
            }
        }
        Some(Self { surahs, ayahs })
    }

    fn index(&self, surah: usize, ayah: usize) -> Option<usize> {
        let found = self.surahs.get(surah.checked_sub(1)?)?;
        (1..=found.count).contains(&ayah).then(|| found.first + ayah - 1)
    }

    fn surah_of(&self, ayah: &Ayah) -> &Surah {
        &self.surahs[ayah.surah - 1]
    }

    /// The best match for a name: the same, then one that starts with it, then one that has it.
    fn find_surah(&self, name: &str) -> Option<usize> {
        let wanted = searchable(name);
        if wanted.is_empty() {
            return None;
        }
        let names: Vec<[String; 2]> =
            self.surahs.iter().map(|s| [searchable(&s.name), searchable(&s.latin)]).collect();
        let find = |test: &dyn Fn(&str) -> bool| names.iter().position(|n| n.iter().any(|name| test(name)));
        find(&|name| name == wanted)
            .or_else(|| find(&|name| name.starts_with(&wanted)))
            .or_else(|| find(&|name| name.contains(&wanted)))
            .map(|index| index + 1)
    }
}

/// The saved form of what Quran.com answered, or `None` when anything is missing or misplaced.
fn assemble(chapters: &Value, uthmani: &Value, imlai: &Value) -> Option<Value> {
    let mut surahs = vec![];
    let mut keys = vec![];
    for (index, chapter) in list(&chapters["chapters"]).iter().enumerate() {
        let count = chapter["verses_count"].as_u64()?;
        if chapter["id"] != json!(index + 1) || count > 286 {
            return None;
        }
        surahs.push(json!([ui::text(chapter, "name_arabic"), ui::text(chapter, "name_simple"), count]));
        keys.extend((1..=count).map(|ayah| format!("{}:{ayah}", index + 1)));
    }
    let texts = |answer: &Value, field: &str| -> Option<Vec<Value>> {
        let verses = list(&answer["verses"]);
        if verses.len() != keys.len() {
            return None;
        }
        let row = |(verse, key): (&Value, &String)| {
            (verse["verse_key"] == json!(key)).then(|| json!(ui::text(verse, field).trim()))
        };
        verses.iter().zip(&keys).map(row).collect()
    };
    let saved = json!({
        "surahs": surahs,
        "uthmani": texts(uthmani, "text_uthmani")?,
        "imlai": texts(imlai, "text_imlaei")?,
    });
    Some(saved)
}

async fn load(ctx: &ExtensionContext) -> Result<Arc<Quran>, String> {
    static LOADED: Mutex<Option<Arc<Quran>>> = Mutex::const_new(None);
    let mut loaded = LOADED.lock().await;
    if let Some(quran) = loaded.as_ref() {
        return Ok(quran.clone());
    }
    let saved = sdk::read_store(ctx, "quran").await.unwrap_or_default();
    let quran = match Quran::new(&saved) {
        Some(quran) => quran,
        None => {
            let get = |path: &str| web::Request::get(format!("{API}{path}")).timeout(40).json();
            let (chapters, uthmani, imlai) = tokio::try_join!(
                get("/chapters?language=en"),
                get("/quran/verses/uthmani"),
                get("/quran/verses/imlaei"),
            )?;
            let incomplete = "Quran.com sent an incomplete text, so it was not saved. Try again later.";
            let fresh = assemble(&chapters, &uthmani, &imlai).ok_or(incomplete)?;
            let quran = Quran::new(&fresh).ok_or(incomplete)?;
            // Without the saved copy it still works, until the next start.
            let _ = sdk::update_store(ctx, "quran", move |store| {
                *store = fresh;
                Ok(())
            })
            .await;
            quran
        }
    };
    let quran = Arc::new(quran);
    *loaded = Some(quran.clone());
    Ok(quran)
}

struct Options<'a> {
    imlai: bool,
    reference: &'a str,
    prefix: &'a str,
}

impl<'a> Options<'a> {
    fn new(preferences: &'a Value) -> Self {
        let prefix = match ui::text(preferences, "prefix") {
            "qaal" => "قال تعالى:",
            "istiadhah" => "أعوذ بالله من الشيطان الرجيم",
            "basmalah" => "بسم الله الرحمن الرحيم",
            _ => "",
        };
        let reference = match ui::text(preferences, "reference_style") {
            "" => "arabic",
            style => style,
        };
        Self { imlai: preferences["text_style"] == "imlai", reference, prefix }
    }
}

fn arabic_digits(number: usize) -> String {
    number.to_string().bytes().filter_map(|b| char::from_u32(0x660 + u32::from(b - b'0'))).collect()
}

/// `ayahs` is a run of neighbours.
fn reference(quran: &Quran, ayahs: &[Ayah], style: &str) -> String {
    let (Some(first), Some(last)) = (ayahs.first(), ayahs.last()) else { return String::new() };
    let (s, a, t, b) = (first.surah, first.number, last.surah, last.number);
    let name = &quran.surah_of(first).name;
    let arabic = style == "arabic";
    let place = match (s == t, a == b, arabic) {
        (true, true, true) => format!("{name}: {a}"),
        (true, false, true) => format!("{name}: {a}-{b}"),
        (false, _, true) => format!("{name}: {a}-{}: {b}", quran.surah_of(last).name),
        (true, true, false) => format!("{s}:{a}"),
        (true, false, false) => format!("{s}:{a}-{b}"),
        (false, _, false) => format!("{s}:{a}-{t}:{b}"),
    };
    match style {
        "none" => String::new(),
        "arabic" => format!("[{place}]"),
        "quran" => format!("Quran {place}"),
        _ => format!("({place})"),
    }
}

fn output(quran: &Quran, ayahs: &[Ayah], options: &Options, format: &str) -> String {
    let range = ayahs.len() > 1;
    let mut text = String::from("﴿");
    for (index, ayah) in ayahs.iter().enumerate() {
        if index > 0 {
            text.push(' ');
        }
        text.push_str(if options.imlai { &ayah.imlai } else { &ayah.uthmani });
        if range {
            let _ = write!(text, " ({})", arabic_digits(ayah.number));
        }
    }
    text.push('﴾');
    let reference = reference(quran, ayahs, options.reference);
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let parts = match format {
        "html" => {
            let lines = [options.prefix, &text, &reference].map(escape);
            let lines: String = lines.iter().filter(|l| !l.is_empty()).map(|l| format!("<p>{l}</p>")).collect();
            return format!("<div dir=\"rtl\">{lines}</div>");
        }
        "markdown" => {
            let bold = if reference.is_empty() { reference } else { format!("**{reference}**") };
            [options.prefix.to_owned(), format!("> {text}"), bold]
        }
        _ if range && !reference.is_empty() => [options.prefix.to_owned(), format!("{text} {reference}"), String::new()],
        _ => [options.prefix.to_owned(), text, reference],
    };
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// The pattern for a search. Diacritics and look-alike letters are handled per the preferences.
fn pattern(query: &str, preferences: &Value) -> String {
    let harakat = ui::text(preferences, "harakat");
    let simplify = preferences["simplify_words"] != false;
    let raw = if preferences["use_regex"] == true { query.to_owned() } else { regex::escape(query) };
    let letters: Vec<char> = match harakat {
        "exact" | "existing_only" => raw.chars().collect(),
        _ => raw.chars().filter(|c| !is_mark(*c)).collect(),
    };
    let mut out = String::new();
    let mut class = false;
    for (index, letter) in letters.iter().enumerate() {
        let escaped = index > 0 && letters[index - 1] == '\\';
        let alike = ALIKE.iter().find(|group| simplify && group.contains(*letter));
        match alike {
            Some(group) if class => out.push_str(group),
            Some(group) => out.push_str(&format!("[{group}]")),
            None => out.push(*letter),
        }
        let closed = class && !escaped && *letter == ']';
        if !escaped && *letter == '[' {
            class = true;
        } else if closed {
            class = false;
        }
        let marked = letters.get(index + 1).is_some_and(|next| is_mark(*next));
        let loose = harakat != "exact" && !(harakat == "existing_only" && marked);
        if !class && loose && (closed || matches!(letter, '\u{621}'..='\u{64A}' | 'ٱ')) {
            out.push_str(MARKS);
        }
    }
    out
}

fn search(quran: &Quran, query: &str, preferences: &Value) -> Result<Vec<usize>, String> {
    let expression = Regex::new(&format!("(?i){}", pattern(query, preferences)))
        .map_err(|_| "This is not a valid regular expression. Regex Search can be turned off in the settings.")?;
    let found = quran.ayahs.iter().enumerate().filter(|(_, ayah)| expression.is_match(&ayah.imlai));
    Ok(found.map(|(index, _)| index).take(FOUND).collect())
}

/// Reads "2:255", "2:255-257", "2:285-3:5", "البقرة 255" and "Al-Baqarah 1-5". `None`: not a
/// reference. `Some(None)`: a reference to something that does not exist.
fn parse_reference(quran: &Quran, raw: &str) -> Option<Option<(usize, usize)>> {
    let digit = |c: char| match c {
        '٠'..='٩' => char::from_digit(c as u32 - '٠' as u32, 10).unwrap_or(c),
        '：' => ':',
        '–' | '—' => '-',
        c => c,
    };
    let text: String = raw.trim().chars().map(digit).collect();
    let number = |s: &str| -> Option<usize> {
        let s = s.trim();
        (1..=3).contains(&s.len()).then(|| s.parse().ok()).flatten().filter(|_| s.bytes().all(|b| b.is_ascii_digit()))
    };
    let pair = |s: &str| {
        let s = s.trim();
        let (a, b) = s.split_once(':').or_else(|| s.split_once(' '))?;
        Some((number(a)?, number(b)?))
    };
    let (left, right) = match text.rsplit_once('-') {
        // A name may have a hyphen: "Al-Baqarah 5".
        Some((left, right)) if pair(right).is_some() || number(right).is_some() => (left.trim(), Some(right)),
        _ => (text.as_str(), None),
    };
    let start = pair(left).or_else(|| {
        let (name, ayah) = left.rsplit_once(' ')?;
        Some((quran.find_surah(name)?, number(ayah)?))
    })?;
    let end = match right {
        None => start,
        Some(right) => pair(right).or_else(|| Some((start.0, number(right)?)))?,
    };
    let places = quran.index(start.0, start.1).zip(quran.index(end.0, end.1));
    Some(places.map(|(a, b)| (a.min(b), a.max(b))))
}

struct Screen<'a> {
    view: ui::View,
    quran: &'a Quran,
    /// First and last index of the chosen range; the end is missing until it is set.
    start: Option<usize>,
    end: Option<usize>,
    range: Vec<String>,
}

impl Screen<'_> {
    fn text_actions(&mut self, from: usize, to: usize, copy: &str, paste: &str) -> Vec<String> {
        let first = &self.quran.ayahs[from];
        let link = format!("{SITE}/{}/{}", first.surah, first.number);
        let mut text = |title: &str, format: &str| {
            self.view.action(title, "text", json!({"from": from, "to": to, "format": format}))
        };
        let mut ids = vec![
            text(copy, "plain"),
            text(paste, "paste"),
            text("Copy Imlai Text", "imlai"),
            text("Copy Markdown", "markdown"),
            text("Copy HTML", "html"),
        ];
        ids.push(self.view.action("Open on Quran.com", "open", link));
        ids
    }

    fn selected(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.start.or(self.end)?, self.end.or(self.start)?);
        Some((a.min(b), a.max(b)))
    }

    /// The row of the chosen range. Its actions are offered on every other row too.
    fn range_section(&mut self) -> Option<Value> {
        let (from, to) = self.selected()?;
        self.range = self.text_actions(from, to, "Copy Selected Range", "Paste Selected Range");
        self.range.push(self.view.action("Clear Range", "clear", Value::Null));
        let ayahs = &self.quran.ayahs[from..=to];
        let name = |ayah: &Ayah| format!("{} {}", self.quran.surah_of(ayah).name, ayah.number);
        let title = match from == to {
            true => name(&ayahs[0]),
            false => format!("{} - {}", name(&ayahs[0]), name(&ayahs[to - from])),
        };
        let count = if from == to { "1 ayah".into() } else { format!("{} ayahs", to - from + 1) };
        let subtitle = reference(self.quran, ayahs, "arabic");
        let row = ui::list_item("range", &title, &subtitle, Some(&count), self.range.clone());
        let heading = if self.end.is_some() { "Selected Range" } else { "Selected Start" };
        Some(ui::section(heading, vec![row]))
    }

    fn ayah(&mut self, index: usize) -> Value {
        let mut ids = self.text_actions(index, index, "Copy Plain Text", "Paste Plain Text");
        let mut marks = [("Set as Range Start", "start"), ("Set as Range End", "end")];
        if self.start.is_some() && self.end.is_none() {
            marks.reverse();
        }
        ids.extend(marks.map(|(title, verb)| self.view.action(title, verb, index)));
        ids.extend(self.range.iter().cloned());
        let ayah = &self.quran.ayahs[index];
        let mut title: String = ayah.imlai.chars().take(118).collect();
        if title.len() < ayah.imlai.len() {
            title.push('…');
        }
        let name = format!("{} {}", self.quran.surah_of(ayah).name, ayah.number);
        let place = format!("{}:{}", ayah.surah, ayah.number);
        ui::list_item(&place, &format!("﴿{title}﴾"), &name, Some(&place), ids)
    }
}

fn show(quran: &Quran, preferences: &Value, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let limit = PAGE * state["pages"].as_u64().unwrap_or(1).clamp(1, 100) as usize;
    let place = |key: &str| state[key].as_u64().map(|n| n as usize).filter(|n| *n < AYAHS);
    let mut screen =
        Screen { view: ui::View::default(), quran, start: place("start"), end: place("end"), range: vec![] };
    let mut sections: Vec<Value> = screen.range_section().into_iter().collect();
    let mut empty = ("Nothing found", "Try other words, or change how letters and harakat are matched in the settings.".to_owned());
    let wanted = searchable(&query);

    // One surah.
    if let Some(surah) = state["surah"].as_u64().and_then(|n| quran.surahs.get((n as usize).checked_sub(1)?)) {
        let ayahs: Vec<usize> = (surah.first..surah.first + surah.count)
            .filter(|at| {
                let ayah = &quran.ayahs[*at];
                wanted.is_empty() || ayah.number.to_string() == wanted || searchable(&ayah.imlai).contains(&wanted)
            })
            .collect();
        let rows: Vec<Value> = ayahs.iter().take(limit).map(|at| screen.ayah(*at)).collect();
        if rows.is_empty() {
            sections = vec![ui::empty("List.EmptyView", empty.0, "Search this surah by words or by ayah number.", &[])];
        } else {
            sections.push(ui::section("Ayahs", rows));
        }
        let mut root = shared::search_list(&query, &format!("Search {}", surah.name), sections);
        root["props"]["pagination"] = json!({"hasMore": ayahs.len() > limit});
        root["props"]["backActionId"] = json!(screen.view.callback("back", Value::Null));
        return screen.view.finish(state, &surah.name, root);
    }

    let surahs = state["mode"] == "surah";
    let mut more = false;
    if surahs {
        let mut rows = vec![];
        for (index, surah) in quran.surahs.iter().enumerate() {
            let number = (index + 1).to_string();
            let names = [&surah.name, &surah.latin].map(|n| searchable(n));
            if !(wanted.is_empty() || number.starts_with(&wanted) || names.iter().any(|n| n.contains(&wanted))) {
                continue;
            }
            let mut ids = vec![screen.view.action("Open Surah", "surah", index + 1)];
            ids.extend(screen.text_actions(
                surah.first,
                surah.first + surah.count - 1,
                "Copy Plain Text",
                "Paste Plain Text",
            ));
            let subtitle = format!("{number} · {}", surah.latin);
            rows.push(ui::list_item(&number, &surah.name, &subtitle, Some(&format!("{} ayahs", surah.count)), ids));
        }
        if !rows.is_empty() {
            sections.push(ui::section("Surahs", rows));
        }
    } else {
        let found: Vec<usize> = match parse_reference(quran, &query) {
            Some(Some((from, to))) => (from..=to).collect(),
            Some(None) => {
                empty = ("No such ayah", "That surah has fewer ayahs. Check the numbers of the reference.".into());
                vec![]
            }
            None if query.chars().count() < 2 => {
                empty = ("Search the Quran", "Type a word, or a reference like 2:255, 2:255-257 or البقرة 255.".into());
                vec![]
            }
            None => search(quran, &query, preferences).unwrap_or_else(|reason| {
                empty = ("Cannot search", reason);
                vec![]
            }),
        };
        more = found.len() > limit;
        let rows: Vec<Value> = found.into_iter().take(limit).map(|at| screen.ayah(at)).collect();
        if !rows.is_empty() {
            sections.push(ui::section("Ayahs", rows));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", empty.0, &empty.1, &[]));
    }
    let placeholder = if surahs { "Search surahs" } else { "Search Quran or enter 2:255" };
    let mut root = shared::search_list(&query, placeholder, sections);
    root["props"]["pagination"] = json!({"hasMore": more});
    let modes = [("ayah", "Ayahs"), ("surah", "Surahs")];
    let mode = if surahs { "surah" } else { "ayah" };
    root["props"]["searchBarAccessory"] = screen.view.dropdown("Picker Mode", mode, "mode", modes.into_iter());
    screen.view.finish(state, "Search Quran", root)
}

/// Copies or pastes the ayahs an action stands for.
async fn hand_over(ctx: &ExtensionContext, quran: &Quran, preferences: &Value, data: &Value) -> CoreResult {
    let index = |key: &str| data[key].as_u64().map(|n| n as usize);
    let ayahs = index("from").zip(index("to")).and_then(|(a, b)| quran.ayahs.get(a..=b));
    let ayahs = ayahs.filter(|a| !a.is_empty()).ok_or("These ayahs are no longer available")?;
    let format = ui::text(data, "format");
    let mut options = Options::new(preferences);
    options.imlai |= format == "imlai";
    let text = output(quran, ayahs, &options, format);
    match format {
        "paste" => shared::paste(ctx, &text).await,
        _ => ui::copy_text(ctx, &text, "Copied").await,
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    match op {
        RUN => *state = json!({"mode": "ayah", "query": shared::term(payload)}),
        SEARCH => {
            state["query"] = shared::term(payload).into();
            state["pages"] = json!(1);
        }
        MORE => state["pages"] = json!(state["pages"].as_u64().unwrap_or(1) + 1),
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = common(ctx, &verb, &data).await {
                    return done;
                }
                match verb.as_str() {
                    "text" => return hand_over(ctx, &*load(ctx).await?, preferences, &data).await,
                    "start" | "end" => state[&verb] = data,
                    "clear" => {
                        state["start"] = Value::Null;
                        state["end"] = Value::Null;
                    }
                    "surah" => {
                        state["outer"] = state["query"].take();
                        state["query"] = "".into();
                        state["surah"] = data;
                        state["pages"] = json!(1);
                    }
                    "back" => {
                        state["query"] = state["outer"].take();
                        state["surah"] = Value::Null;
                        state["pages"] = json!(1);
                    }
                    "mode" => {
                        state["mode"] = payload["formValues"]["value"].clone();
                        state["pages"] = json!(1);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    match load(ctx).await {
        Ok(quran) => Ok(show(&quran, preferences, state)),
        Err(reason) => {
            let mut view = ui::View::default();
            let text = format!("{reason} The text is downloaded once and then works offline.");
            let row = failure(&mut view, "The Quran text could not be loaded", &text, SITE, false);
            Ok(view.finish(state, "Search Quran", shared::search_list("", "Search Quran", vec![row])))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Surah sizes add up to the real total; the words are placeholders, not scripture.
    fn sample() -> (Value, Value, Value) {
        let counts = [(1usize, 7u64), (2, 286), (3, 200)];
        let rest = (AYAHS as u64 - 493) / 111;
        let extra = (AYAHS as u64 - 493) % 111;
        let mut chapters = vec![];
        let (mut uthmani, mut imlai) = (vec![], vec![]);
        for id in 1..=114usize {
            let count = counts.iter().find(|c| c.0 == id).map_or_else(|| rest + u64::from(id as u64 - 4 < extra), |c| c.1);
            let (name, latin) = match id {
                2 => ("البقرة", "Al-Baqarah".to_owned()),
                3 => ("آل عمران", "Ali 'Imran".to_owned()),
                38 => ("ص", "Sad".to_owned()),
                28 => ("القصص", "Al-Qasas".to_owned()),
                _ => ("سورة", format!("Surah {id}")),
            };
            chapters.push(json!({"id": id, "name_arabic": name, "name_simple": latin, "verses_count": count}));
            for ayah in 1..=count {
                let key = format!("{id}:{ayah}");
                let word = if key == "2:5" { "كَلِمَةٌ مُؤْمِنٌ" } else { "نَصٌّ" };
                uthmani.push(json!({"verse_key": key, "text_uthmani": format!(" u{key}")}));
                imlai.push(json!({"verse_key": key, "text_imlaei": word}));
            }
        }
        (json!({"chapters": chapters}), json!({"verses": uthmani}), json!({"verses": imlai}))
    }

    fn quran() -> Quran {
        let (chapters, uthmani, imlai) = sample();
        Quran::new(&assemble(&chapters, &uthmani, &imlai).unwrap()).unwrap()
    }

    fn place(quran: &Quran, raw: &str) -> Option<Option<String>> {
        let text = |(a, b): (usize, usize)| reference(quran, &quran.ayahs[a..=b], "paren");
        parse_reference(quran, raw).map(|r| r.map(text))
    }

    #[test]
    fn an_incomplete_text_is_refused() {
        let (chapters, uthmani, mut imlai) = sample();
        assert!(assemble(&chapters, &uthmani, &json!({"verses": []})).is_none());
        imlai["verses"][10]["verse_key"] = json!("2:5");
        assert!(assemble(&chapters, &uthmani, &imlai).is_none());
        assert!(Quran::new(&Value::Null).is_none());
        assert!(Quran::new(&assemble(&json!({"chapters": []}), &json!({}), &json!({})).unwrap()).is_none());
    }

    #[test]
    fn references_are_read() {
        let quran = quran();
        for (raw, expected) in [
            ("2:255", "(2:255)"),
            ("٢:٢٥٥", "(2:255)"),
            ("2 255", "(2:255)"),
            ("2:257-255", "(2:255-257)"),
            ("2:285 – 3:5", "(2:285-3:5)"),
            ("البقرة 255", "(2:255)"),
            ("al-baqarah 1-5", "(2:1-5)"),
            ("ص 3", "(38:3)"),
            ("ال عمران ١", "(3:1)"),
        ] {
            assert_eq!(place(&quran, raw), Some(Some(expected.to_owned())), "{raw}");
        }
        for missing in ["2:287", "115:1", "0:1", "1:0", "1:1-8"] {
            assert_eq!(place(&quran, missing), Some(None), "{missing}");
        }
        for words in ["", "الحمد", "255", "2:", "-", ":", "unknownname 5", "2:2555", "😀 1"] {
            assert_eq!(place(&quran, words), None, "{words}");
        }
    }

    #[test]
    fn output_has_the_text_and_its_reference() {
        let quran = quran();
        let with = |style: &str, prefix: &str| json!({"reference_style": style, "prefix": prefix});
        let one = &quran.ayahs[quran.index(2, 255).unwrap()..][..1];
        let many = &quran.ayahs[quran.index(2, 1).unwrap()..][..2];
        let text = |ayahs: &[Ayah], preferences: &Value, format: &str| output(&quran, ayahs, &Options::new(preferences), format);
        assert_eq!(text(one, &with("arabic", "none"), "plain"), "﴿u2:255﴾\n\n[البقرة: 255]");
        assert_eq!(text(one, &json!({}), "plain"), "﴿u2:255﴾\n\n[البقرة: 255]");
        assert_eq!(text(one, &with("none", "none"), "plain"), "﴿u2:255﴾");
        assert_eq!(text(many, &with("quran", "none"), "paste"), "﴿u2:1 (١) u2:2 (٢)﴾ Quran 2:1-2");
        assert_eq!(text(many, &with("paren", "qaal"), "markdown"), "قال تعالى:\n\n> ﴿u2:1 (١) u2:2 (٢)﴾\n\n**(2:1-2)**");
        assert_eq!(text(one, &with("arabic", "none"), "html"), "<div dir=\"rtl\"><p>﴿u2:255﴾</p><p>[البقرة: 255]</p></div>");
        let across = &quran.ayahs[quran.index(2, 286).unwrap()..][..2];
        assert_eq!(reference(&quran, across, "arabic"), "[البقرة: 286-آل عمران: 1]");
        assert_eq!(arabic_digits(1064), "١٠٦٤");
    }

    #[test]
    fn letters_and_harakat_follow_the_preferences() {
        let quran = quran();
        let count = |query: &str, preferences: Value| search(&quran, query, &preferences).map(|f| f.len());
        assert_eq!(count("كلمه مومن", json!({})), Ok(1));
        assert_eq!(count("مومن", json!({"simplify_words": false})), Ok(0));
        assert_eq!(count("مؤمن", json!({"simplify_words": false})), Ok(1));
        assert_eq!(count("مؤمن", json!({"harakat": "exact"})), Ok(0));
        assert_eq!(count("مُؤْمِنٌ", json!({"harakat": "exact"})), Ok(1));
        assert_eq!(count("مُؤمن", json!({"harakat": "existing_only"})), Ok(1));
        assert_eq!(count("مَؤمن", json!({"harakat": "existing_only"})), Ok(0));
        assert_eq!(count("مؤمن|xyz", json!({"use_regex": true})), Ok(1));
        assert_eq!(count("مؤمن|xyz", json!({})), Ok(0));
        assert_eq!(count("م[وب]م[ن]", json!({"use_regex": true})), Ok(1));
        assert_eq!(count("نص", json!({})), Ok(FOUND));
        assert!(count("(", json!({"use_regex": true})).is_err());
        assert_eq!(count("(", json!({})), Ok(0));
    }
}