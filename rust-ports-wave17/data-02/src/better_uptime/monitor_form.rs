//! The form for a new monitor. Which fields it has depends on the type.
use crate::kit::{self, array, text, View};
use serde_json::{json, Value};

struct Type {
    id: &'static str,
    title: &'static str,
    about: &'static str,
}

/// The first four look at a web page, the others at a server.
const TYPES: [Type; 11] = [
    Type { id: "status", title: "Status", about: "Up while the page answers with a 2XX status code" },
    Type { id: "expected_status_code", title: "Expected Status Code", about: "Up while the page answers with one of the given status codes" },
    Type { id: "keyword", title: "Keyword Present", about: "Up while the page contains the keyword" },
    Type { id: "keyword_absence", title: "Keyword Absent", about: "Down while the page contains the keyword" },
    Type { id: "ping", title: "Ping", about: "Up while the host answers a ping" },
    Type { id: "tcp", title: "TCP Port", about: "Up while the port accepts connections" },
    Type { id: "udp", title: "UDP Port", about: "Up while the port gives the expected answer" },
    Type { id: "smtp", title: "SMTP Server", about: "Looks for an SMTP server" },
    Type { id: "pop", title: "POP3 Server", about: "Looks for a POP3 server" },
    Type { id: "imap", title: "IMAP Server", about: "Looks for an IMAP server" },
    Type { id: "dns", title: "DNS Server", about: "Up while the DNS server answers the query" },
];
const REGIONS: [(&str, &str); 4] = [("us", "US"), ("eu", "EU"), ("as", "Asia"), ("au", "Australia")];
const FREQUENCIES: [u64; 9] = [30, 45, 60, 120, 180, 300, 600, 900, 1800];
const REQUIRED: &str = "The item is required";

pub fn title(kind: &str) -> String {
    match TYPES.iter().find(|known| known.id == kind) {
        Some(known) => known.title.into(),
        None => kit::title_case(kind),
    }
}

/// 180 is "3 minutes", 5400 is "1 hour 30 minutes".
pub fn duration(seconds: u64) -> String {
    let (mut left, mut parts) = (seconds, vec![]);
    for (size, name) in [(86400, "day"), (3600, "hour"), (60, "minute"), (1, "second")] {
        if left >= size && parts.len() < 2 {
            let count = left / size;
            parts.push(format!("{count} {name}{}", if count == 1 { "" } else { "s" }));
            left %= size;
        }
    }
    if parts.is_empty() { "0 seconds".into() } else { parts.join(" ") }
}

fn is_page(kind: &str) -> bool {
    TYPES.iter().take(4).any(|known| known.id == kind)
}

fn has_keyword(kind: &str) -> bool {
    matches!(kind, "keyword" | "keyword_absence" | "udp")
}

fn has_port(kind: &str) -> bool {
    matches!(kind, "tcp" | "udp") || !usual_ports(kind).is_empty()
}

/// The only ports Better Stack accepts for mail servers.
fn usual_ports(kind: &str) -> &'static [&'static str] {
    match kind {
        "smtp" => &["25", "465", "587"],
        "pop" => &["110", "995"],
        "imap" => &["143", "993"],
        _ => &[],
    }
}

fn split(raw: &str) -> Vec<&str> {
    raw.split(|c: char| c == ',' || c.is_whitespace()).filter(|part| !part.is_empty()).collect()
}

/// The part after "https://", when there is one.
fn without_scheme(raw: &str) -> Option<&str> {
    let (scheme, rest) = raw.split_once("://")?;
    let plain = scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
    plain.then_some(rest)
}

fn page_address(raw: &str) -> String {
    if without_scheme(raw).is_some() { raw.to_owned() } else { format!("https://{raw}") }
}

/// "https://example.com:8080/a" is "example.com" for everything that is not a page.
fn host(raw: &str) -> String {
    let rest = without_scheme(raw).unwrap_or(raw);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if let Some((inside, after)) = host.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        if after.is_empty() || after.starts_with(':') {
            return inside.to_owned();
        }
    }
    match host.split_once(':') {
        // An IPv6 address has several colons.
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name.to_owned(),
        _ => host.to_owned(),
    }
}

fn wrong_address(kind: &str, raw: &str) -> Option<&'static str> {
    const FULL: &str = "Enter a full URL, like https://example.com";
    if raw.is_empty() {
        return Some(REQUIRED);
    }
    if !is_page(kind) {
        let host = host(raw);
        return (host.is_empty() || host.contains(char::is_whitespace)).then_some("Enter a host, like example.com");
    }
    let Ok(url) = url::Url::parse(&page_address(raw)) else { return Some(FULL) };
    if !matches!(url.scheme(), "http" | "https") {
        return Some("Use an http or https URL");
    }
    let name = url.host_str().unwrap_or_default();
    (!name.contains('.') && !name.contains(':') && name != "localhost").then_some(FULL)
}

fn wrong_codes(raw: &str) -> Option<String> {
    let codes = split(raw);
    if codes.is_empty() {
        return Some("Enter at least one status code".into());
    }
    let wrong = codes.iter().find(|code| !code.parse::<u16>().is_ok_and(|code| (100..600).contains(&code)))?;
    Some(format!("“{wrong}” is not a status code between 100 and 599"))
}

fn wrong_ports(kind: &str, raw: &str) -> Option<String> {
    let (ports, usual) = (split(raw), usual_ports(kind));
    if ports.is_empty() {
        return usual.is_empty().then(|| REQUIRED.into());
    }
    if usual.is_empty() && ports.len() > 1 {
        return Some("Enter a single port".into());
    }
    if let Some(wrong) = ports.iter().find(|port| !port.parse::<u16>().is_ok_and(|port| port > 0)) {
        return Some(format!("“{wrong}” is not a port between 1 and 65535"));
    }
    (!usual.is_empty() && ports.iter().any(|port| !usual.contains(port))).then(|| format!("Use only {}", usual.join(", ")))
}

fn whole(raw: &str) -> u64 {
    raw.parse().unwrap_or(0)
}

/// What is wrong with the form, by field.
fn problems(payload: &Value) -> Vec<(&'static str, String)> {
    let given = |id| kit::given(payload, id);
    let kind = given("monitor_type");
    let mut wrong = vec![];
    let mut check = |field, problem: Option<String>| wrong.extend(problem.map(|problem| (field, problem)));
    check("url", wrong_address(kind, given("url")).map(str::to_owned));
    if kind == "expected_status_code" {
        check("expected_status_codes", wrong_codes(given("expected_status_codes")));
    }
    if has_port(kind) {
        check("port", wrong_ports(kind, given("port")));
    }
    if kind == "dns" && given("request_body").is_empty() {
        check("request_body", Some(REQUIRED.into()));
    }
    if has_keyword(kind) && given("required_keyword").is_empty() {
        check("required_keyword", Some(REQUIRED.into()));
    }
    if is_page(kind) && whole(given("http_timeout")) > whole(given("check_frequency")) {
        check("http_timeout", Some("Can't be longer than the time between checks".into()));
    }
    wrong
}

/// The request for a new monitor, with only the fields that apply to its type.
pub fn payload(screen: &mut Value, payload: &Value) -> Result<Value, kit::Fault> {
    let wrong = problems(payload);
    if !wrong.is_empty() {
        return Err(kit::invalid(screen, payload, &wrong));
    }
    let given = |id| kit::given(payload, id);
    let kind = given("monitor_type");
    let page = is_page(kind);
    let mut body = json!({
        "monitor_type": kind,
        "url": if page { page_address(given("url")) } else { host(given("url")) },
        "check_frequency": whole(given("check_frequency")),
        // In seconds for pages, in milliseconds for everything else.
        "request_timeout": whole(given(if page { "http_timeout" } else { "host_timeout" })),
    });
    for channel in ["email", "sms", "call", "push"] {
        body[channel] = json!(kit::ticked(payload, channel));
    }
    for name in ["pronounceable_name", "monitor_group_id"] {
        if !given(name).is_empty() {
            body[name] = json!(given(name));
        }
    }
    if has_keyword(kind) {
        body["required_keyword"] = json!(given("required_keyword"));
    }
    if kind == "expected_status_code" {
        body["expected_status_codes"] = split(given("expected_status_codes")).into_iter().map(whole).collect();
    }
    if has_port(kind) {
        let ports = split(given("port"));
        let ports = if ports.is_empty() { usual_ports(kind) } else { ports.as_slice() };
        body["port"] = json!(ports.join(","));
    }
    if matches!(kind, "dns" | "udp") && !given("request_body").is_empty() {
        body["request_body"] = json!(given("request_body"));
    }
    let regions = kit::chosen(payload, "regions");
    if !regions.is_empty() && regions.len() < REGIONS.len() {
        body["regions"] = json!(regions);
    }
    Ok(body)
}

pub fn fields(screen: &Value, view: &mut View) -> Vec<Value> {
    let kind = text(screen, "type");
    let page = is_page(kind);
    let known = TYPES.iter().find(|known| known.id == kind);
    let mut all = vec![];
    if !text(screen, "note").is_empty() {
        all.push(kit::describe("Note", text(screen, "note")));
    }
    let input = |id: &str, title: &str, hint: &str, info: &str| kit::field("TextField", id, title, screen, json!(""), json!({"placeholder": hint, "info": info}));
    let types: Vec<Value> = TYPES.iter().map(|known| json!([known.id, known.title])).collect();
    let callback = kit::live(view, "type");
    all.push(kit::field("Dropdown", "monitor_type", "Monitor Type", screen, json!("status"), json!({"options": types, "value": kind, "actionId": callback})));
    all.push(kit::describe("", known.map_or("", |known| known.about)));
    all.push(if page { input("url", "URL", "https://example.com", "") } else { input("url", "Host", "example.com", "A domain or IP address, without https://") });
    if kind == "expected_status_code" {
        all.push(input("expected_status_codes", "Expected Status Codes", "200, 201", "The status codes that count as up, separated by commas"));
    }
    if has_port(kind) {
        let usual = usual_ports(kind).join(", ");
        let info = if usual.is_empty() { String::new() } else { format!("Separate several ports with commas. Leave empty to check {usual}.") };
        all.push(input("port", "Port", if usual.is_empty() { "443" } else { &usual }, &info));
    }
    match kind {
        "dns" => all.push(input("request_body", "Domain to Query", "example.com", "")),
        "udp" => all.push(input("request_body", "Content to Send", "ping", "")),
        _ => {}
    }
    if has_keyword(kind) {
        all.push(if kind == "udp" { input("required_keyword", "Expected Answer", "pong", "") } else { input("required_keyword", "Keyword", "Welcome", "") });
    }
    all.push(input("pronounceable_name", "Name", "Example Website", "How the monitor is called in Better Stack and in alerts. The URL is used when this is empty."));
    let groups = array(&screen["groups"]);
    if !groups.is_empty() {
        let options: Vec<Value> = std::iter::once(json!(["", "No Group"])).chain(groups.iter().map(|group| json!([group["id"], group["name"]]))).collect();
        all.push(kit::field("Dropdown", "monitor_group_id", "Group", screen, json!(""), json!({"options": options})));
    }
    let often: Vec<Value> = FREQUENCIES.iter().map(|seconds| json!([seconds.to_string(), duration(*seconds)])).collect();
    all.push(kit::field("Dropdown", "check_frequency", "Check Every", screen, json!("180"), json!({"options": often})));
    all.push(if page {
        let options: Vec<Value> = [2, 3, 5, 10, 15, 30, 45, 60, 90, 120, 180].iter().map(|seconds: &u64| json!([seconds.to_string(), duration(*seconds)])).collect();
        kit::field("Dropdown", "http_timeout", "Request Timeout", screen, json!("30"), json!({"options": options}))
    } else {
        let options = json!([["500", "0.5 seconds"], ["1000", "1 second"], ["2000", "2 seconds"], ["3000", "3 seconds"], ["5000", "5 seconds"]]);
        kit::field("Dropdown", "host_timeout", "Request Timeout", screen, json!("5000"), json!({"options": options}))
    });
    let everywhere: Vec<&str> = REGIONS.iter().map(|(id, _)| *id).collect();
    all.push(kit::field("TagPicker", "regions", "Regions", screen, json!(everywhere), json!({"options": REGIONS, "info": "Leave empty to check from all regions"})));
    for (id, title, label) in [("email", "Alert By", "Email"), ("push", "", "Push Notification"), ("sms", "", "SMS"), ("call", "", "Call")] {
        all.push(kit::field("Checkbox", id, title, screen, json!(id == "email"), json!({"label": label})));
    }
    all.into_iter().flat_map(explain).collect()
}

/// The app has no hints beside a field, so they follow it as text.
fn explain(mut node: Value) -> Vec<Value> {
    let info = node["props"].as_object_mut().and_then(|props| props.remove("info"));
    match info.as_ref().and_then(Value::as_str).filter(|info| !info.is_empty()) {
        Some(info) => vec![node, kit::describe("", info)],
        None => vec![node],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(values: Value) -> Result<Value, String> {
        let mut form = json!({"monitor_type": "status", "url": "", "check_frequency": "180", "http_timeout": "30", "host_timeout": "5000", "regions": ["us", "eu", "as", "au"], "email": true});
        for (name, value) in values.as_object().unwrap() {
            form[name] = value.clone();
        }
        payload(&mut json!({}), &json!({"formValues": form})).map_err(|fault| fault.message)
    }

    #[test]
    fn times_in_words() {
        assert_eq!([0, 45, 60, 180, 5400, 90061].map(duration), ["0 seconds", "45 seconds", "1 minute", "3 minutes", "1 hour 30 minutes", "1 day 1 hour"]);
    }

    #[test]
    fn hosts_and_pages() {
        for (raw, expected) in [("https://example.com:80/a?b", "example.com"), ("[2001:db8::1]:443", "2001:db8::1"), ("2001:db8::1", "2001:db8::1"), ("пример.рф", "пример.рф"), ("example.com:abc", "example.com:abc"), ("[broken", "[broken")] {
            assert_eq!(host(raw), expected);
        }
        for bad in ["", "ftp://a.b", "nodot", "https://", "две части"] {
            assert!(wrong_address("status", bad).is_some(), "{bad}");
        }
        assert!(["example.com", "http://localhost:3000", "https://[::1]/"].iter().all(|good| wrong_address("status", good).is_none()));
        assert!(wrong_address("ping", "a b").is_some() && wrong_address("ping", "a").is_none());
    }

    #[test]
    fn only_fitting_fields_are_sent() {
        let page = build(json!({"url": "example.com", "port": "99", "regions": ["eu"], "pronounceable_name": " Мир 😀 "})).unwrap();
        assert_eq!(page, json!({"monitor_type": "status", "url": "https://example.com", "check_frequency": 180, "request_timeout": 30, "email": true, "sms": false, "call": false, "push": false, "pronounceable_name": "Мир 😀", "regions": ["eu"]}));
        let mail = build(json!({"monitor_type": "imap", "url": "https://mail.example.com/x"})).unwrap();
        assert_eq!((&mail["url"], &mail["port"], &mail["request_timeout"]), (&json!("mail.example.com"), &json!("143,993"), &json!(5000)));
        let codes = build(json!({"monitor_type": "expected_status_code", "url": "a.b", "expected_status_codes": "200, 404"})).unwrap();
        assert_eq!(codes["expected_status_codes"], json!([200, 404]));
        let udp = build(json!({"monitor_type": "udp", "url": "a.b", "port": "53", "required_keyword": "pong", "request_body": "ping"})).unwrap();
        assert_eq!((&udp["port"], &udp["request_body"], &udp["required_keyword"]), (&json!("53"), &json!("ping"), &json!("pong")));
    }

    #[test]
    fn mistakes_are_named() {
        for (values, said) in [
            (json!({"monitor_type": "tcp", "url": "a.b"}), REQUIRED),
            (json!({"monitor_type": "tcp", "url": "a.b", "port": "1 2"}), "Enter a single port"),
            (json!({"monitor_type": "tcp", "url": "a.b", "port": "70000"}), "“70000” is not a port between 1 and 65535"),
            (json!({"monitor_type": "smtp", "url": "a.b", "port": "26"}), "Use only 25, 465, 587"),
            (json!({"monitor_type": "keyword", "url": "a.b"}), REQUIRED),
            (json!({"monitor_type": "dns", "url": "a.b"}), REQUIRED),
            (json!({"monitor_type": "expected_status_code", "url": "a.b", "expected_status_codes": "99"}), "“99” is not a status code between 100 and 599"),
            (json!({"url": "a.b", "check_frequency": "30", "http_timeout": "60"}), "Can't be longer than the time between checks"),
        ] {
            assert_eq!(build(values).unwrap_err(), said);
        }
    }
}
