//! Finds the shortcut that a query means and suggests others, by the rules of Trovu's own engine.
use super::address::{self, Setting};
use crate::kit::{self, text};
use chrono::{DateTime, Local};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use tezbar_port_kit::ui;

/// The languages of the original, by their two letters.
const LANGUAGES: &str = "aa ab af ak am an ar as av ay az ba be bg bh bi bm bn bo br bs ca ce ch co cr cs cu cv cy da de dv dz ee el en eo es et eu fa ff fi fj fo fr fy ga gd gl gn gu gv ha he hi ho hr ht hu hy hz ia id ie ig ii ik io is it iu ja jv ka kg ki kj kk kl km kn ko kr ks ku kv kw ky la lb lg li ln lo lt lu lv mg mh mi mk ml mn mo mr ms mt my na nb nd ne ng nl nn no nr nv ny oc oj om or os pa pi pl ps pt qu rm rn ro ru rw sa sc sd se sg sh si sk sl sm sn so sq sr ss st su sv sw ta te tg th ti tk tl tn to tr ts tt tw ty ug uk ur uz ve vi vo wa wo xh yi yo za zh zu";
/// How far one shortcut may point to another, and how many steps one search may take.
const DEEPEST: u8 = 10;
const MOST_STEPS: u32 = 300;

pub fn is_language(code: &str) -> bool {
    code.len() == 2 && LANGUAGES.split(' ').any(|known| known == code)
}

pub fn is_country(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase())
}

pub struct Query {
    pub whole: String,
    pub keyword: String,
    arguments: String,
    typed: Vec<String>,
    /// The namespace in front of the keyword: "de" in `de.w` and ".de" in `.de.a`.
    extra: Option<String>,
}

impl Query {
    pub fn parse(raw: &str) -> Self {
        let mut whole = raw.trim();
        // The site offers these two for its own page; here they change nothing.
        for flag in ["debug:", "reload:"] {
            whole = whole.strip_prefix(flag).unwrap_or(whole);
        }
        let (keyword, arguments) = whole.split_once(' ').unwrap_or((whole, ""));
        let typed = if arguments.is_empty() { vec![] } else { arguments.split(',').map(str::to_owned).collect() };
        let (extra, keyword) = namespace(&keyword.to_lowercase());
        Self { whole: whole.into(), keyword, arguments: arguments.into(), typed, extra }
    }

    pub fn is_reload(&self) -> bool {
        self.whole == "reload"
    }
}

/// Splits `de.w` and `.de.a`. A dot at the beginning belongs to the name of a country.
fn namespace(word: &str) -> (Option<String>, String) {
    let (dot, rest) = word.strip_prefix('.').map_or(("", word), |rest| (".", rest));
    match rest.split_once('.') {
        Some((name, keyword)) if !(dot.is_empty() && name.is_empty()) => (Some(format!("{dot}{name}")), keyword.into()),
        _ => (None, word.into()),
    }
}

#[derive(Default)]
pub struct Shortcut {
    pub namespace: String,
    pub keyword: String,
    pub count: usize,
    pub url: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    /// The arguments and what they are for.
    pub examples: Vec<(String, String)>,
    /// The query to use instead.
    deprecated: Option<String>,
    removed: bool,
    /// Whether the keyword alone leads here.
    pub reachable: bool,
    /// The names of the arguments, with a sign for dates, times and cities.
    pub arguments: String,
}

impl Shortcut {
    pub fn is(&self, tag: &str) -> bool {
        self.tags.iter().any(|known| known == tag)
    }

    /// The keyword as it has to be typed.
    pub fn call(&self) -> String {
        if self.reachable { self.keyword.clone() } else { format!("{}.{}", self.namespace, self.keyword) }
    }
}

/// Keeps what is needed of one shortcut from outside, in limited sizes.
pub fn tidy(raw: &Value) -> Option<Value> {
    if let Some(url) = raw.as_str() {
        return (url.len() <= 4000).then(|| json!({"url": url}));
    }
    let raw = raw.as_object()?;
    let mut out = Map::new();
    if let Some(url) = raw.get("url").and_then(Value::as_str).filter(|url| url.len() <= 4000) {
        out.insert("url".into(), json!(url));
    }
    for (name, limit) in [("title", 300), ("description", 1000)] {
        if let Some(value) = raw.get(name).map(kit::show).filter(|value| !value.is_empty()) {
            out.insert(name.into(), json!(ui::clean_line(&value, limit)));
        }
    }
    if let Some(tags) = raw.get("tags").filter(|tags| tags.is_array()) {
        out.insert("tags".into(), kit::array(tags).iter().take(30).map(|tag| json!(ui::clean_line(&kit::show(tag), 60))).collect());
    }
    if let Some(examples) = raw.get("examples").filter(|examples| examples.is_array()) {
        let pair = |example: &Value| json!([ui::clean_line(&kit::show(&example["arguments"]), 200), ui::clean_line(&kit::show(&example["description"]), 300)]);
        out.insert("examples".into(), kit::array(examples).iter().take(10).map(pair).collect());
    }
    if let Some(include) = raw.get("include") {
        let one = std::slice::from_ref(include);
        let all: Vec<Value> = include.as_array().map_or(one, Vec::as_slice).iter().take(20).filter_map(target).collect();
        out.insert("include".into(), all.into());
    }
    if let Some(deprecated) = raw.get("deprecated").filter(|value| !value.is_null()) {
        out.insert("deprecated".into(), json!(ui::clean_line(text(&deprecated["alternative"], "query"), 300)));
    }
    if raw.get("removed").is_some_and(|value| !value.is_null() && *value != false) {
        out.insert("removed".into(), json!(true));
    }
    Some(out.into())
}

/// Where an include points: `[key, namespace]`.
fn target(raw: &Value) -> Option<Value> {
    let key = raw.as_str().or_else(|| raw["key"].as_str()).filter(|key| key.len() <= 200)?;
    Some(json!([key, raw["namespace"].as_str().filter(|name| name.len() <= 100)]))
}

/// The namespaces that the includes of these shortcuts point to.
pub fn needed(shortcuts: &Map<String, Value>) -> HashSet<String> {
    shortcuts.values().flat_map(|shortcut| kit::array(&shortcut["include"])).filter_map(|include| include[1].as_str().map(str::to_owned)).collect()
}

/// Everything loaded, as it is kept on the disk:
/// `{"language", "country", "keyword", "namespaces": [...], "shortcuts": {namespace: {key: shortcut}}, "cities", "weekdays"}`.
pub struct Engine {
    pub language: String,
    pub country: String,
    keyword: Option<String>,
    pub shortcuts: Vec<Shortcut>,
    /// The place in `shortcuts` by namespace and key such as "g 1".
    places: HashMap<String, HashMap<String, usize>>,
    /// The namespaces that count for a query, the last one first.
    subscribed: Vec<String>,
}

impl Engine {
    /// `query` can bring its own language, country and namespace.
    pub fn new(data: &Value, query: Option<&Query>, now: DateTime<Local>) -> Self {
        let extra = query.and_then(|query| query.extra.clone());
        let language = extra.clone().filter(|name| is_language(name)).unwrap_or_else(|| text(data, "language").into());
        let country = extra.as_deref().and_then(|name| name.strip_prefix('.')).filter(|code| is_country(code)).unwrap_or(text(data, "country")).to_owned();
        let setting = Setting { language: &language, country: &country, cities: &data["cities"], weekdays: &data["weekdays"], now };
        let mut subscribed: Vec<String> = kit::array(&data["namespaces"]).iter().filter_map(Value::as_str).map(|name| address::variables(name, &setting)).collect();
        subscribed.extend(extra);
        subscribed.reverse();

        let mut shortcuts = vec![];
        let mut places: HashMap<String, HashMap<String, usize>> = HashMap::new();
        for (namespace, all) in data["shortcuts"].as_object().into_iter().flatten() {
            for (key, shortcut) in all.as_object().into_iter().flatten() {
                let mut steps = MOST_STEPS;
                let whole = resolve(&data["shortcuts"], namespace, shortcut, &setting, (0, &mut steps));
                if let Some(shortcut) = whole.and_then(|whole| finish(namespace, key, &whole)) {
                    places.entry(namespace.clone()).or_default().insert(key.clone(), shortcuts.len());
                    shortcuts.push(shortcut);
                }
            }
        }
        let mut seen: HashSet<String> = HashSet::new();
        for namespace in &subscribed {
            for (key, place) in places.get(namespace).into_iter().flatten() {
                // A namespace can be in the list twice.
                if !shortcuts[*place].reachable {
                    shortcuts[*place].reachable = seen.insert(key.clone());
                }
            }
        }
        let keyword = data["keyword"].as_str().map(str::to_owned);
        Self { language, country, keyword, shortcuts, places, subscribed }
    }

    fn at(&self, namespace: &str, key: &str) -> Option<&Shortcut> {
        self.shortcuts.get(*self.places.get(namespace)?.get(key)?)
    }

    fn reachable(&self, keyword: &str, count: usize) -> Option<&Shortcut> {
        let key = format!("{keyword} {count}");
        self.subscribed.iter().find_map(|namespace| self.at(namespace, &key))
    }

    /// The address for a query, or what is wrong with it. `self` was made for this very query.
    pub fn call(&self, query: &Query, data: &Value, now: DateTime<Local>) -> Result<String, String> {
        if query.whole.is_empty() {
            return Err("Type a shortcut first, for example: w berlin".into());
        }
        let known = |name: &str| self.places.contains_key(name) || is_language(name) || name.strip_prefix('.').is_some_and(is_country);
        let keyword = if query.extra.as_deref().is_none_or(known) { query.keyword.as_str() } else { "" };
        let mut typed = query.typed.clone();
        let mut found = self.reachable(keyword, typed.len());
        if found.is_none() && !typed.is_empty() {
            // The commas may belong to a single argument.
            found = self.reachable(keyword, 1);
            typed = if found.is_some() { vec![query.arguments.clone()] } else { typed };
        }
        if let (None, Some(fallback)) = (found, &self.keyword) {
            found = self.reachable(fallback, 1);
            typed = if found.is_some() { vec![query.whole.clone()] } else { typed };
        }
        let Some(shortcut) = found else {
            let key = format!("{keyword} {}", typed.len());
            let elsewhere = self.places.keys().filter(|name| self.at(name, &key).is_some()).min();
            return Err(match elsewhere {
                Some(name) => format!("“{keyword}” belongs to the namespace {name}. Type {name}.{keyword} to use it."),
                None => "No matching shortcut found".into(),
            });
        };
        if let Some(other) = &shortcut.deprecated {
            let mut other = other.clone();
            for (index, argument) in typed.iter().enumerate() {
                other = other.replace(&format!("<{}>", index + 1), argument);
            }
            return Err(if other.is_empty() { "This shortcut is no longer used".into() } else { format!("This shortcut is no longer used. Type instead: {}", ui::clean_line(&other, 300)) });
        }
        if shortcut.removed {
            return Err("This shortcut was removed because the site is gone".into());
        }
        let setting = Setting { language: &self.language, country: &self.country, cities: &data["cities"], weekdays: &data["weekdays"], now };
        address::fill(&shortcut.url, &typed, &setting)
    }

    /// The shortcuts for what is typed so far, the best ones first.
    pub fn suggest(&self, typed: &str) -> Vec<&Shortcut> {
        let keyword = Query::parse(typed).keyword;
        let (mut in_namespace, mut with_tag, mut with_url) = (None, None, None);
        let mut words = vec![];
        for part in typed.split(' ') {
            if let Some(name) = part.strip_prefix("ns:") {
                in_namespace = Some(name.to_owned());
            } else if let Some(tag) = part.strip_prefix("tag:") {
                with_tag = Some(tag);
            } else if let Some(url) = part.strip_prefix("url:") {
                with_url = Some(url);
            } else {
                match namespace(part) {
                    (Some(name), rest) if self.places.contains_key(&name) => {
                        in_namespace = Some(name);
                        words.push(rest);
                    }
                    _ => words.push(part.to_owned()),
                }
            }
        }
        let wanted = words.join(" ").to_lowercase();
        let unset = |filter: &Option<String>| filter.as_deref().is_none_or(str::is_empty);
        let mut found: Vec<(u8, bool, &Shortcut)> = vec![];
        for shortcut in &self.shortcuts {
            if shortcut.deprecated.is_some()
                || shortcut.removed
                || (!unset(&in_namespace) && in_namespace.as_deref() != Some(&shortcut.namespace))
                || with_tag.is_some_and(|tag| !tag.is_empty() && !shortcut.is(tag))
                || with_url.is_some_and(|url| !shortcut.url.contains(url))
            {
                continue;
            }
            let place = |text: &str| text.to_lowercase().find(&wanted);
            let class = if shortcut.keyword == keyword {
                0
            } else if place(&shortcut.keyword) == Some(0) {
                1
            } else {
                match place(&shortcut.title) {
                    Some(0) => 2,
                    Some(_) => 3,
                    None if shortcut.tags.iter().any(|tag| place(tag).is_some()) => 4,
                    None if place(&shortcut.url).is_some_and(|at| at > 0) => 5,
                    None => continue,
                }
            };
            found.push((class, !shortcut.reachable, shortcut));
        }
        found.sort_by_cached_key(|(class, distant, shortcut)| (*class, *distant, order(&shortcut.keyword)));
        found.into_iter().map(|(_, _, shortcut)| shortcut).collect()
    }
}

/// The shortcut together with what it includes: its own parts win. `None` when nothing that it
/// points to exists. The steps are counted, because files of strangers can point in circles.
fn resolve(all: &Value, namespace: &str, shortcut: &Value, setting: &Setting, limits: (u8, &mut u32)) -> Option<Map<String, Value>> {
    let (depth, steps) = limits;
    let own = shortcut.as_object()?;
    let Some(includes) = own.get("include") else { return Some(own.clone()) };
    if depth >= DEEPEST {
        return None;
    }
    let mut namespace = namespace;
    for include in kit::array(includes) {
        *steps = steps.checked_sub(1)?;
        // As in the original, a namespace also holds for the includes after it.
        namespace = include[1].as_str().unwrap_or(namespace);
        let key = address::variables(include[0].as_str().unwrap_or_default(), setting);
        let base = resolve(all, namespace, &all[namespace][key.as_str()], setting, (depth + 1, &mut *steps));
        if let Some(mut whole) = base.filter(|base| !base.is_empty()) {
            whole.extend(own.iter().map(|(name, value)| (name.clone(), value.clone())));
            return Some(whole);
        }
    }
    None
}

/// `None` for a shortcut that leads nowhere.
fn finish(namespace: &str, key: &str, whole: &Map<String, Value>) -> Option<Shortcut> {
    let (keyword, count) = key.split_once(' ')?;
    let words = |name: &str| whole.get(name).map(kit::show).unwrap_or_default();
    let list = |name: &str| whole.get(name).map(kit::array).unwrap_or_default().to_vec();
    let url = whole.get("url").and_then(Value::as_str).unwrap_or_default().to_owned();
    let deprecated = whole.get("deprecated").map(kit::show);
    if url.is_empty() && deprecated.is_none() {
        return None;
    }
    let sign = |(name, kind): (String, String)| match kind.as_str() {
        "city" => format!("🏙️ {name}"),
        "date" => format!("📅 {name}"),
        "time" => format!("🕒 {name}"),
        _ => name,
    };
    Some(Shortcut {
        namespace: namespace.into(),
        keyword: keyword.into(),
        count: count.parse().ok()?,
        title: words("title"),
        description: words("description"),
        tags: list("tags").iter().map(kit::show).collect(),
        examples: list("examples").iter().map(|example| (kit::show(&example[0]), kit::show(&example[1]))).collect(),
        deprecated,
        removed: whole.contains_key("removed"),
        reachable: false,
        arguments: address::arguments(&url).into_iter().map(sign).collect::<Vec<_>>().join(", "),
        url,
    })
}

/// Signs before digits before letters, as the original compares keywords.
fn order(keyword: &str) -> Vec<u32> {
    const SIGNS: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789";
    let place = |c: char| {
        let plain = match c {
            'à'..='å' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è'..='ë' | 'ę' | 'ě' => 'e',
            'ì'..='ï' => 'i',
            'ñ' | 'ń' => 'n',
            'ò'..='ö' | 'ø' => 'o',
            'ù'..='ü' => 'u',
            'ś' | 'š' => 's',
            'ź' | 'ż' | 'ž' => 'z',
            _ => c,
        };
        SIGNS.chars().position(|sign| sign == plain).and_then(|at| u32::try_from(at).ok()).unwrap_or(u32::from(plain) + 100)
    };
    keyword.to_lowercase().chars().map(place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 24, 15, 4, 5).unwrap()
    }

    fn data(shortcuts: Value) -> Value {
        let shortcuts: Map<String, Value> = shortcuts
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, all)| (name.clone(), all.as_object().unwrap().iter().filter_map(|(key, value)| Some((key.clone(), tidy(value)?))).collect::<Map<_, _>>().into()))
            .collect();
        json!({
            "language": "en", "country": "us", "namespaces": ["o", "<$language>", ".<$country>"], "shortcuts": shortcuts,
            "cities": {"de": {"b": "Berlin"}}, "weekdays": {"en": ["su mo tu we th fr sa"]},
        })
    }

    fn call(data: &Value, query: &str) -> Result<String, String> {
        let query = Query::parse(query);
        Engine::new(data, Some(&query), now()).call(&query, data, now())
    }

    fn sample() -> Value {
        data(json!({
            "o": {
                "g 0": "https://g.example/", "g 1": {"url": "https://g.example/?hl=<$language>&q=<query>", "title": "Search", "tags": ["web-search"]},
                "w 1": "https://<$language>.wiki.example/<article>", "gd 2": "https://maps.example/<from: {type: city}>/<to: {type: city}>",
                "old 1": {"deprecated": {"alternative": {"query": "g x,<1>"}}}, "gone 0": {"url": "https://gone.example", "removed": "2023-01-01"},
            },
            "de": {"g 1": "https://g.example/de?q=<query>", "only 0": "https://only.example"},
            ".de": {"a 1": "https://a.example/de/<q>"},
            ".us": {"a 1": "https://a.example/us/<q>"},
        }))
    }

    #[test]
    fn namespaces_languages_and_commas_follow_the_original() {
        let data = sample();
        for (query, expected) in [
            ("g foo bar", "https://g.example/?hl=en&q=foo%20bar"),
            ("g foo, bar", "https://g.example/?hl=en&q=foo%2C%20bar"),
            ("G Foo", "https://g.example/?hl=en&q=Foo"),
            ("reload:g x", "https://g.example/?hl=en&q=x"),
            ("debug:g x", "https://g.example/?hl=en&q=x"),
            ("g", "https://g.example/"),
            ("fr.w berlin", "https://fr.wiki.example/berlin"),
            ("de.g x", "https://g.example/de?q=x"),
            (".de.a kaffee & tee", "https://a.example/de/kaffee%20%26%20tee"),
            ("a tee", "https://a.example/us/tee"),
            ("gd london, liverpool", "https://maps.example/london/liverpool"),
            (".de.gd b, x", "https://maps.example/Berlin/x"),
            ("g ünï/?#@", "https://g.example/?hl=en&q=%C3%BCn%C3%AF%2F%3F%23%40"),
        ] {
            assert_eq!(call(&data, query).as_deref(), Ok(expected), "{query}");
        }
        for (query, words) in [
            ("foo bar", "No matching"),
            ("zzzz", "No matching"),
            ("de.fr.g x", "No matching"),
            ("node.js tutorial", "No matching"),
            ("only", "Type de.only"),
            ("old a", "Type instead: g x,a"),
            ("gone", "removed"),
            ("", "Type a shortcut"),
            ("..", "No matching"),
        ] {
            let problem = call(&data, query).unwrap_err();
            assert!(problem.contains(words), "{query}: {problem}");
        }
    }

    #[test]
    fn the_keyword_of_the_user_catches_the_rest() {
        let mut data = sample();
        data["keyword"] = json!("g");
        assert_eq!(call(&data, "node.js tutorial").as_deref(), Ok("https://g.example/?hl=en&q=node.js%20tutorial"));
        assert_eq!(call(&data, "foo bar, x").as_deref(), Ok("https://g.example/?hl=en&q=foo%20bar%2C%20x"));
    }

    #[test]
    fn includes_are_followed_with_limits() {
        let data = data(json!({"o": {
            "a 0": {"url": "https://a.example", "title": "A", "tags": ["t"]},
            "a 1": {"url": "https://a.example/<q>", "include": "a 0"},
            "b 1": {"url": "https://b.example/<q>", "title": "B", "include": {"key": "a 1"}},
            "c 0": {"include": ["none 0", {"key": "x-<$language> 0", "namespace": "ama"}]},
            "loop 0": {"url": "https://l.example", "include": "pool 0"}, "pool 0": {"url": "https://p.example", "include": "loop 0"},
            "wide 0": {"include": (0..20).map(|_| json!("wide 0")).collect::<Vec<_>>()},
            "bad 0": {"include": "none 0"}, "no-url 0": {"title": "x"},
        }, "ama": {"x-en 0": "https://en.example"}}));
        let engine = Engine::new(&data, None, now());
        let title = |key: &str| engine.at("o", key).map(|shortcut| shortcut.title.as_str());
        assert_eq!([title("a 1"), title("b 1"), title("c 0")], [Some("A"), Some("B"), Some("")]);
        assert_eq!(engine.at("o", "c 0").unwrap().url, "https://en.example");
        assert!(["loop 0", "pool 0", "wide 0", "bad 0", "no-url 0"].iter().all(|key| engine.at("o", key).is_none()));
    }

    #[test]
    fn suggestions_are_ordered_as_in_the_original() {
        let data = data(json!({
            "o": {"w 0": "https://w.example", "wg! 1": "https://a.example/<q>", "wg 1": "https://a.example/<q>", "wgo 1": "https://a.example/<q>", "wg* 1": "https://a.example/<q>", "x 0": {"url": "https://x.example", "title": "World"},
                  "y 0": {"url": "https://y.example", "title": "The World", "tags": ["news"]}, "z 0": {"url": "https://site.example/w", "tags": ["weather"]}, "v 0": "https://v.example/wow"},
            ".at": {"w 0": "https://at.example", "wa 0": "https://at.example"},
        }));
        let engine = Engine::new(&data, None, now());
        let names = |typed: &str| engine.suggest(typed).iter().map(|s| format!("{}.{}", s.namespace, s.keyword)).collect::<Vec<_>>();
        // First the keyword itself, then its beginning, the title, the tags and the address; in each the reachable ones first.
        assert_eq!(names("w"), ["o.w", ".at.w", "o.wg", "o.wg!", "o.wg*", "o.wgo", ".at.wa", "o.x", "o.y", "o.z", "o.v"]);
        assert_eq!(names("ns:.at w"), [".at.w", ".at.wa"]);
        assert_eq!(names(".at.w"), [".at.w", ".at.wa"]);
        assert_eq!(names("tag:news w"), ["o.y"]);
        assert_eq!(names("url:site w"), ["o.z"]);
        assert!(names("нет").is_empty());
    }

    #[test]
    fn shortcuts_from_outside_are_cut_to_size() {
        assert_eq!(tidy(&json!({"url": 5, "title": "a\u{1b}\nb", "tags": [1, {}], "examples": "x", "include": 7})).unwrap(), json!({"title": "a b", "tags": ["1", ""], "include": []}));
        assert!(tidy(&json!(5)).is_none() && tidy(&json!("x".repeat(5000))).is_none());
    }
}
