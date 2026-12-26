//! What a User-Agent says: browser, engine, system, device and processor, with the names that
//! ua-parser-js uses.
mod rules;

use crate::kit::{self, text, After, App, Fault, Page, View};
use regex::{Captures, Regex, RegexBuilder};
use rules::{Device, Named};
use serde_json::{json, Map, Value};
use std::{sync::LazyLock, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The library reads no more than this many characters.
const LIMIT: usize = 500;
const WINDOWS: [(&str, &str); 13] = [
    ("4.90", "ME"),
    ("nt3.51", "NT 3.11"),
    ("nt4.0", "NT 4.0"),
    ("nt 5.0", "2000"),
    ("nt 5.1", "XP"),
    ("nt 5.2", "XP"),
    ("nt 6.0", "Vista"),
    ("nt 6.1", "7"),
    ("nt 6.2", "8"),
    ("nt 6.3", "8.1"),
    ("nt 6.4", "10"),
    ("nt 10.0", "10"),
    ("arm", "RT"),
];
/// Early versions of Safari gave only the number of their build.
const SAFARI: [(&str, &str); 7] = [("8", "1.0"), ("1", "1.2"), ("3", "1.3"), ("412", "2.0"), ("416", "2.0.2"), ("417", "2.0.3"), ("419", "2.0.4")];

struct Rule {
    name: &'static str,
    kind: &'static str,
    find: Regex,
    unless: Option<Regex>,
}

struct Rules {
    browsers: Vec<Rule>,
    engines: Vec<Rule>,
    systems: Vec<Rule>,
    processors: Vec<Rule>,
    devices: Vec<Rule>,
    models: Vec<Rule>,
    android: Regex,
    unknown: Regex,
    tablet: Regex,
    mobile: Regex,
}

/// The patterns are part of the program, and a test compiles all of them.
fn regex(pattern: &str) -> Regex {
    RegexBuilder::new(pattern).case_insensitive(true).build().expect("a valid pattern")
}

fn rule(name: &'static str, kind: &'static str, find: &str, unless: &str) -> Rule {
    Rule { name, kind, find: regex(find), unless: (!unless.is_empty()).then(|| regex(unless)) }
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let named = |table: &'static [Named]| table.iter().map(|(name, find, unless)| rule(name, "", find, unless)).collect();
    let models = |(vendor, kind, find, unless): &Device| rule(vendor, kind, &format!("^(?:{find})$"), unless);
    Rules {
        browsers: named(rules::BROWSERS),
        engines: named(rules::ENGINES),
        systems: named(rules::SYSTEMS),
        processors: named(rules::PROCESSORS),
        devices: rules::DEVICES.iter().map(|(vendor, kind, find, unless)| rule(vendor, kind, find, unless)).collect(),
        models: rules::MODELS.iter().map(models).collect(),
        android: regex(rules::ANDROID),
        unknown: regex(r" bui|; wv\)|\) applew"),
        tablet: regex(r"\b(?:tablet|tab)[;/]|focus/\d"),
        mobile: regex(r"phone|mobile(?:[;/]| [ \w/.]*safari)|pda.+windows ce"),
    }
});

/// The first rule that fits, with what it found.
fn first<'r, 't>(rules: &'r [Rule], from: &'t str) -> Option<(&'r Rule, Captures<'t>)> {
    rules.iter().find_map(|rule| {
        let found = rule.find.captures(from)?;
        (!rule.unless.as_ref().is_some_and(|unless| unless.is_match(from))).then_some((rule, found))
    })
}

fn part<'t>(found: &Captures<'t>, name: &str) -> &'t str {
    found.name(name).map_or("", |part| part.as_str())
}

/// The name and the version that the text gives.
fn named(rules: &[Rule], ua: &str) -> (String, String) {
    let Some((rule, found)) = first(rules, ua) else {
        return Default::default();
    };
    let written = part(&found, "n");
    let name = if rule.name.is_empty() { written.to_owned() } else { rule.name.replace('$', written) };
    (name, part(&found, "v").to_owned())
}

/// An object without the parts that are not known.
fn known(parts: &[(&str, &str)]) -> Value {
    Value::Object(parts.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| ((*name).to_owned(), json!(value))).collect::<Map<_, _>>())
}

fn browser(ua: &str) -> Value {
    let (mut name, mut version) = named(&RULES.browsers, ua);
    if name == "Safari 1" {
        name = "Safari".into();
        version = SAFARI.iter().find(|(build, _)| version.starts_with(build)).map(|(_, version)| (*version).to_owned()).unwrap_or_default();
    }
    let version = version.replace("master.", "").replace("lts.", "");
    let digits: String = version.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
    known(&[("name", &name), ("version", &version), ("major", digits.split('.').next().unwrap_or_default())])
}

fn system(ua: &str) -> Value {
    let (name, mut version) = named(&RULES.systems, ua);
    if name.to_ascii_lowercase().starts_with("windows") {
        let written = version.to_ascii_lowercase();
        if let Some((_, known)) = WINDOWS.iter().find(|(part, _)| written.contains(part)) {
            version = (*known).to_owned();
        }
    } else if name == "iOS" || name == "Mac OS" {
        version = version.replace('_', ".");
    }
    known(&[("name", &name), ("version", &version)])
}

fn described((rule, found): (&Rule, Captures)) -> Value {
    let (written, model) = (part(&found, "n"), part(&found, "m"));
    let (vendor, model) = match rule.name.split_once('|') {
        Some((vendor, model)) => (vendor.to_owned(), model.replace('$', written)),
        None if rule.name.contains('$') => (rule.name.replace('$', written), model.to_owned()),
        None => (rule.name.to_owned(), if model.is_empty() { written } else { model }.to_owned()),
    };
    let spaced = ["xiaomi", "nokia", "zte", "alcatel"].contains(&vendor.to_ascii_lowercase().as_str());
    let model = if spaced { model.replace('_', " ") } else { model };
    known(&[("vendor", vendor.trim()), ("model", model.trim()), ("type", rule.kind)])
}

fn device(ua: &str) -> Value {
    let rules = &*RULES;
    if let Some(found) = first(&rules.devices, ua) {
        return described(found);
    }
    let segment = rules.android.captures(ua);
    let model = segment.as_ref().map_or("", |found| part(found, "m").trim());
    if !model.is_empty() {
        if let Some(found) = first(&rules.models, model) {
            return described(found);
        }
    }
    let lower = ua.to_lowercase();
    if !model.is_empty() && lower.contains("safari") && rules.unknown.is_match(ua) {
        return known(&[("model", model), ("type", if lower.contains("mobile safari") { "mobile" } else { "tablet" })]);
    }
    if rules.tablet.is_match(ua) && !(lower.contains("focus/") && lower.contains("mobile")) {
        return known(&[("type", "tablet")]);
    }
    if rules.mobile.is_match(ua) {
        return known(&[("type", "mobile")]);
    }
    known(&[("vendor", if model.is_empty() { "" } else { "Generic" }), ("model", model)])
}

/// The parts in the order of the library.
fn parse(selected: &str) -> Value {
    // Spaces at the start go only when the text is too long, as in the library.
    let long = selected.chars().count() > LIMIT;
    let ua: String = if long { selected.trim_start().chars().take(LIMIT).collect() } else { selected.to_owned() };
    let (engine, engine_version) = named(&RULES.engines, &ua);
    json!({
        "ua": ua,
        "browser": browser(&ua),
        "engine": known(&[("name", &engine), ("version", &engine_version)]),
        "os": system(&ua),
        "device": device(&ua),
        "cpu": known(&[("architecture", &named(&RULES.processors, &ua).0.to_ascii_lowercase())]),
    })
}

/// The text as inline code, whatever is in it.
fn code(raw: &str) -> String {
    let line = ui::clean_line(raw, LIMIT);
    let longest = line.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let space = if longest > 0 { " " } else { "" };
    format!("{fence}{space}{line}{space}{fence}")
}

fn markdown(parsed: &Value) -> String {
    let mut page = String::new();
    for (title, name, parts) in [
        ("Device", "device", &["vendor", "model", "type"][..]),
        ("OS", "os", &["name", "version"]),
        ("Browser", "browser", &["name", "version"]),
        ("Browser Engine", "engine", &["name", "version"]),
        ("CPU Architecture", "cpu", &["architecture"]),
    ] {
        let words: Vec<&str> = parts.iter().map(|part| text(&parsed[name], part)).filter(|word| !word.is_empty()).collect();
        if !words.is_empty() {
            page += &format!("{title}\n\n**{}**\n\n", ui::escape_markdown(&ui::clean_line(&words.join(" "), LIMIT)));
        }
    }
    let empty = if page.is_empty() { "\n\nEmpty user agent" } else { "" };
    let ua = text(parsed, "ua");
    let ua = if ua.is_empty() { String::new() } else { code(ua) };
    format!("{page}From Selected Text\n\n{ua}{empty}")
}

/// The selection of the app behind Tezbar.
async fn selected(ctx: &ExtensionContext) -> Result<String, Fault> {
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await;
    // The window has to come back also when nothing was selected.
    let shown = ctx.host("host.window.visibility", json!({"visible": true})).await;
    let reply = reply.unwrap_or_default();
    shown?;
    let found = reply.as_str().unwrap_or_else(|| ui::text(&reply, "text"));
    if found.trim().is_empty() {
        return Err(Fault::titled("Unable to get selected text", "Select a User-Agent in another app, then try again."));
    }
    Ok(found.chars().take(4 * LIMIT).collect())
}

struct Parser;

impl App for Parser {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "agent"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let selected = selected(ctx).await?;
        // Compiling the patterns takes a moment the first time.
        screen["parsed"] = kit::blocking(move || parse(&selected)).await?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let parsed = &screen["parsed"];
        let json = serde_json::to_string_pretty(parsed).unwrap_or_default();
        let ids = vec![kit::copy(view, "Copy as JSON", &json, "Copied")];
        Page::new("User-Agent", kit::detail(&markdown(parsed), vec![], ids))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Parser, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Browser, engine, system, device and processor in short.
    fn brief(ua: &str) -> [String; 5] {
        let parsed = parse(ua);
        let part = |name: &str, fields: &[&str]| fields.iter().map(|field| text(&parsed[name], field)).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        [part("browser", &["name", "version"]), part("engine", &["name", "version"]), part("os", &["name", "version"]), part("device", &["vendor", "model", "type"]), part("cpu", &["architecture"])]
    }

    /// Texts in the usual forms, with what ua-parser-js 1.0.42 answers for them.
    #[test]
    fn usual_texts_give_what_the_library_gives() {
        let mut seen = 0;
        let mut check = |ua: String, expected: [&str; 5]| {
            assert_eq!(brief(&ua), expected, "{ua}");
            seen += 1;
        };
        let (blink, webkit) = ("AppleWebKit/537.36 (KHTML, like Gecko)", "AppleWebKit/605.1.15 (KHTML, like Gecko)");
        for (place, os, device, cpu) in [
            ("Windows NT 10.0; Win64; x64", "Windows 10", "", "amd64"),
            ("Windows NT 10.0; WOW64", "Windows 10", "", "amd64"),
            ("Windows NT 6.1; Win64; x64", "Windows 7", "", "amd64"),
            ("Windows NT 6.3", "Windows 8.1", "", ""),
            ("Macintosh; Intel Mac OS X 10_15_7", "Mac OS 10.15.7", "Apple Macintosh", ""),
            ("X11; Linux x86_64", "Linux", "", "amd64"),
            ("X11; CrOS x86_64 14541.0.0", "Chromium OS 14541.0.0", "", "amd64"),
            ("X11; Linux aarch64", "Linux aarch64", "", "arm64"),
        ] {
            for (tail, browser) in [("", "Chrome 126.0.0.0"), (" Edg/126.0.2592.87", "Edge 126.0.2592.87"), (" OPR/112.0.0.0", "Opera 112.0.0.0"), (" Vivaldi/6.8.3381.46", "Vivaldi 6.8.3381.46"), (" YaBrowser/24.6.0.0", "Yandex 24.6.0.0")] {
                check(format!("Mozilla/5.0 ({place}) {blink} Chrome/126.0.0.0 Safari/537.36{tail}"), [browser, "Blink 126.0.0.0", os, device, cpu]);
            }
        }
        for (place, os, device, cpu) in [
            ("Windows NT 10.0; Win64; x64", "Windows 10", "", "amd64"),
            ("Macintosh; Intel Mac OS X 10.15", "Mac OS 10.15", "Apple Macintosh", ""),
            ("X11; Linux x86_64", "Linux", "", "amd64"),
            ("X11; Ubuntu; Linux x86_64", "Ubuntu", "", "amd64"),
            ("X11; Fedora; Linux x86_64", "Fedora", "", "amd64"),
            ("X11; FreeBSD amd64", "FreeBSD", "", "amd64"),
            ("X11; Linux i686", "Linux i686", "", "ia32"),
            ("Android 14; Mobile", "Android 14", "mobile", ""),
            ("Android 13; Tablet", "Android 13", "tablet", ""),
        ] {
            for version in ["115.0", "128.0"] {
                check(format!("Mozilla/5.0 ({place}; rv:{version}) Gecko/20100101 Firefox/{version}"), [&format!("Firefox {version}"), &format!("Gecko {version}"), os, device, cpu]);
            }
        }
        for version in ["13.1", "16.6", "17.5"] {
            let safari = format!("Safari {version}");
            check(format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) {webkit} Version/{version} Safari/605.1.15"), [&safari, "WebKit 605.1.15", "Mac OS 10.15.7", "Apple Macintosh", ""]);
            for (place, device) in [("iPhone; CPU iPhone", "Apple iPhone mobile"), ("iPad; CPU", "Apple iPad tablet"), ("iPod touch; CPU iPhone", "Apple iPod touch mobile")] {
                for (product, browser) in [(format!("Version/{version}"), format!("Mobile {safari}")), ("CriOS/126.0.6478.54".into(), "Chrome 126.0.6478.54".into()), ("FxiOS/127.0".into(), "Firefox 127.0".into()), (format!("EdgiOS/125.0.2535.60 Version/{version}"), "Edge 125.0.2535.60".into())] {
                    let ua = format!("Mozilla/5.0 ({place} OS {} like Mac OS X) {webkit} {product} Mobile/15E148 Safari/604.1", version.replace('.', "_"));
                    check(ua, [&browser, "WebKit 605.1.15", &format!("iOS {version}"), device, ""]);
                }
            }
        }
        for (model, device) in [
            ("SM-S928B", "Samsung SM-S928B mobile"), ("SM-G991U", "Samsung SM-G991U mobile"), ("SM-X710", "Samsung SM-X710 tablet"), ("SM-T870", "Samsung SM-T870 tablet"),
            ("Pixel 7", "Google Pixel 7 mobile"), ("Pixel 6a", "Google Pixel 6a mobile"), ("Pixel Tablet", "Google Pixel Tablet tablet"), ("Redmi Note 9 Pro", "Xiaomi Redmi Note 9 Pro mobile"),
            ("M2007J20CG", "Xiaomi M2007J20CG mobile"), ("2201116SG", "Xiaomi 2201116SG mobile"), ("ONEPLUS A6013", "OnePlus A6013 mobile"), ("KB2005", "OnePlus KB2005 mobile"),
            ("CPH2451", "OPPO CPH2451 mobile"), ("RMX3771", "Realme RMX3771 mobile"), ("vivo 1904", "Vivo 1904 mobile"), ("moto g(60)", "Motorola moto g(60) mobile"),
            ("XT2125-4", "XT2125-4 mobile"), ("LM-G900", "LG LM-G900 mobile"), ("ELE-L29", "Huawei ELE-L29 mobile"), ("Lenovo TB-X606F", "Lenovo TB-X606F tablet"),
            ("ASUS_X00TD", "ASUS X00TD mobile"), ("XQ-BC72", "XQ-BC72 mobile"), ("TECNO KI5q", "TECNO KI5q mobile"), ("Infinix X6833B", "Infinix X6833B mobile"),
            ("itel A661W", "itel A661W mobile"), ("SHIELD Android TV", "Nvidia SHIELD Android TV smarttv"), ("K", "K mobile"), ("KFTRWI", "Amazon KFTRWI tablet"),
            ("A063", "Nothing A063 mobile"), ("FP4", "Fairphone FP4 mobile"),
        ] {
            check(format!("Mozilla/5.0 (Linux; Android 13; {model}) {blink} Chrome/126.0.6478.71 Mobile Safari/537.36"), ["Chrome 126.0.6478.71", "Blink 126.0.6478.71", "Android 13", device, ""]);
            check(format!("Mozilla/5.0 (Linux; Android 12; {model} Build/ABC1.230101.001; wv) {blink} Version/4.0 Chrome/110.0.5481.65 Mobile Safari/537.36"), ["Chrome WebView 110.0.5481.65", "Blink 110.0.5481.65", "Android 12", device, ""]);
        }
        for (ua, expected) in [
            ("Mozilla/5.0 (Windows NT 10.0; WOW64; Trident/7.0; rv:11.0) like Gecko", ["IE 11.0", "Trident 7.0", "Windows 10", "", "amd64"]),
            ("Mozilla/4.0 (compatible; MSIE 8.0; Windows NT 6.1; Trident/4.0)", ["IE 8.0", "Trident 4.0", "Windows 7", "", ""]),
            ("Mozilla/5.0 (compatible; MSIE 9.0; Windows NT 6.0; Trident/5.0)", ["IE 9.0", "Trident 5.0", "Windows Vista", "", ""]),
            ("Dalvik/2.1.0 (Linux; U; Android 11; SM-A125F Build/RP1A.200720.012)", ["", "", "Android 11", "Samsung SM-A125F mobile", ""]),
            ("Mozilla/5.0 (PlayStation 5 3.11) AppleWebKit/605.1.15 (KHTML, like Gecko)", ["WebKit 605.1.15", "WebKit 605.1.15", "PlayStation 5", "Sony PlayStation 5 console", ""]),
            ("Mozilla/5.0 (Web0S; Linux/SmartTV) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/79.0.3945.79 Safari/537.36 WebAppManager", ["Chrome 79.0.3945.79", "Blink 79.0.3945.79", "webOS TV", "smarttv", ""]),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/126.0.0.0 Safari/537.36", ["Chrome Headless 126.0.0.0", "Blink 126.0.0.0", "Windows 10", "", "amd64"]),
            ("curl/8.4.0", [""; 5]), ("PostmanRuntime/7.36.0", [""; 5]), ("okhttp/4.12.0", [""; 5]), ("python-requests/2.31.0", [""; 5]), ("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)", [""; 5]), ("Mozilla/5.0", [""; 5]),
        ] {
            check(ua.into(), expected);
        }
        assert!(seen > 160);
    }

    #[test]
    fn odd_text_is_no_problem() {
        let nothing = json!({"ua": "", "browser": {}, "engine": {}, "os": {}, "device": {}, "cpu": {}});
        assert_eq!(parse(""), nothing);
        assert_eq!(text(&parse(" curl/8.4.0"), "ua"), " curl/8.4.0");
        assert_eq!(markdown(&nothing), "From Selected Text\n\n\n\nEmpty user agent");
        let long = parse(&format!(" \n{}", "Ёж🦔".repeat(5000)));
        assert_eq!(text(&long, "ua").chars().count(), LIMIT);
        assert!(markdown(&long).ends_with("Empty user agent"));
        for raw in ["android ; ; (((", "Android; Android; Android build/", "Linux; 1; \u{202e}`x``) Safari Build/", "(; ) ; ／；；"] {
            parse(raw);
        }
        assert_eq!(code("a`b``c"), "``` a`b``c ```");
        assert_eq!(code("a\nb"), "`a b`");
    }

    #[test]
    fn a_page_names_what_is_known() {
        let page = markdown(&parse("Mozilla/5.0 (iPhone; CPU iPhone OS 17_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 Mobile/15E148 Safari/604.1"));
        assert_eq!(page.replace('\\', ""), "Device\n\n**Apple iPhone mobile**\n\nOS\n\n**iOS 17.1**\n\nBrowser\n\n**Mobile Safari 17.1**\n\nBrowser Engine\n\n**WebKit 605.1.15**\n\nFrom Selected Text\n\n`Mozilla/5.0 (iPhone; CPU iPhone OS 17_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 Mobile/15E148 Safari/604.1`");
    }
}
