//! cURL commands as requests, and requests as cURL commands. A command is only read here, never run.
use super::{model::{Pair, Request, METHODS}, run::{Load, Parts}};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Map, Value};
use url::form_urlencoded;

/// The words of a command as a shell sees them, also of the variant that browsers write for the
/// Windows command line.
fn words(command: &str) -> Result<Vec<String>, String> {
    let plain;
    let command = if command.contains("^\"") {
        plain = command.replace("^\r\n", " ").replace("^\n", " ").replace("^^", "\u{1}").replace('^', "").replace('\u{1}', "^");
        &plain
    } else {
        command
    };
    let (mut all, mut word, mut rest) = (vec![], None::<String>, command.chars().peekable());
    let open = "A quote in the command is not closed.";
    while let Some(c) = rest.next() {
        match c {
            '\\' => match rest.next() {
                Some('\n') | None => {}
                Some('\r') => drop(rest.next_if_eq(&'\n')),
                Some(next) => word.get_or_insert_default().push(next),
            },
            '\'' => {
                let word = word.get_or_insert_default();
                // $'…' knows escapes.
                let escapes = word.ends_with('$');
                if escapes {
                    word.pop();
                }
                loop {
                    match rest.next().ok_or(open)? {
                        '\'' => break,
                        '\\' if escapes => word.push(match rest.next().ok_or(open)? {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            'u' => {
                                let code: String = std::iter::from_fn(|| rest.next_if(char::is_ascii_hexdigit)).take(4).collect();
                                u32::from_str_radix(&code, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}')
                            }
                            other => other,
                        }),
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match rest.next().ok_or(open)? {
                        '"' => break,
                        '\\' => match rest.next().ok_or(open)? {
                            '\n' => {}
                            next @ ('"' | '\\' | '$' | '`') => word.push(next),
                            next => word.extend(['\\', next]),
                        },
                        c => word.push(c),
                    }
                }
            }
            c if c.is_whitespace() => all.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    all.extend(word);
    Ok(all)
}

/// Short options that take a value, and those among the long ones that matter here or could be taken
/// for the address.
const SHORT: &str = "XHdFubAeomxKEwyYzTCDPrQtc";
const LONG: [&str; 38] = [
    "request", "header", "data", "data-raw", "data-binary", "data-ascii", "data-urlencode", "json", "form", "form-string", "user", "cookie", "user-agent", "referer", "url", "output", "max-time", "connect-timeout",
    "proxy", "proxy-user", "cacert", "capath", "cert", "cert-type", "key", "key-type", "pass", "write-out", "retry", "retry-delay", "retry-max-time", "resolve", "connect-to", "cookie-jar", "max-redirs", "interface", "limit-rate", "ciphers",
];

fn long(short: char) -> &'static str {
    match short {
        'X' => "request",
        'H' => "header",
        'd' => "data",
        'F' => "form",
        'u' => "user",
        'b' => "cookie",
        'A' => "user-agent",
        'e' => "referer",
        'G' => "get",
        'I' => "head",
        _ => "other",
    }
}

/// The options of the command as name and value.
fn options(command: &str) -> Result<Vec<(String, String)>, String> {
    let mut words = words(command)?.into_iter();
    if !words.next().is_some_and(|first| first == "curl" || first == "curl.exe") {
        return Err("The clipboard does not hold a cURL command.".into());
    }
    let (mut found, mut plain) = (vec![], false);
    while let Some(word) = words.next() {
        let mut value = |name: &str| words.next().ok_or_else(|| format!("The option {name} has no value."));
        if plain || !word.starts_with('-') || word == "-" {
            found.push(("url".into(), word));
        } else if word == "--" {
            plain = true;
        } else if let Some(name) = word.strip_prefix("--") {
            let given = if LONG.contains(&name) { value(&word)? } else { String::new() };
            found.push((name.into(), given));
        } else {
            // "-sSL" is three options, "-XPOST" is one with its value.
            let mut letters = word[1..].chars();
            while let Some(letter) = letters.next() {
                if SHORT.contains(letter) {
                    let rest = letters.as_str();
                    let given = if rest.is_empty() { value(&word)? } else { rest.to_owned() };
                    found.push((long(letter).into(), given));
                    break;
                }
                found.push((long(letter).into(), String::new()));
            }
        }
    }
    Ok(found)
}

pub fn read(command: &str) -> Result<Request, String> {
    let (mut request, mut method, mut data, mut form) = (Request::default(), None, vec![], vec![]);
    let (mut as_query, mut json_body) = (false, false);
    let mut header = |key: &str, value: &str| request.headers.push(Pair { key: key.trim().into(), value: value.trim().into() });
    let mut address = None;
    for (name, value) in options(command)? {
        match name.as_str() {
            "url" if address.is_none() => address = Some(value),
            "url" => return Err("The command has more than one address.".into()),
            "request" => method = Some(value.to_uppercase()),
            "head" => return Err("HEAD requests are not supported.".into()),
            "get" => as_query = true,
            "header" => {
                if let Some((key, value)) = value.split_once(':').filter(|(key, _)| !key.trim().is_empty()) {
                    header(key, value);
                }
            }
            "user" => header("Authorization", &format!("Basic {}", STANDARD.encode(value))),
            "user-agent" => header("User-Agent", &value),
            "referer" => header("Referer", &value),
            "cookie" if value.contains('=') => header("Cookie", &value),
            "data" | "data-raw" | "data-binary" | "data-ascii" | "json" | "data-urlencode" => {
                if value.starts_with('@') && name != "data-raw" {
                    return Err("The command sends a file. Files are not read here; put the text into the command.".into());
                }
                json_body |= name == "json";
                data.push(match value.split_once('=').filter(|_| name == "data-urlencode") {
                    Some((key, value)) => format!("{key}={}", form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()),
                    None => value,
                });
            }
            "form" | "form-string" => {
                let (key, value) = value.split_once('=').ok_or("A form field has no value.")?;
                if name == "form" && value.starts_with(['@', '<']) {
                    return Err("The command sends a file. Files cannot be sent from here.".into());
                }
                form.push(json!({"key": key, "value": value}));
            }
            _ => {}
        }
    }
    let mut url = address.ok_or("The command has no address.")?;
    if !url.contains("://") && !url.starts_with("{{") {
        // cURL itself takes http here.
        url.insert_str(0, "http://");
    }
    let data = data.join(if json_body { "" } else { "&" });
    if as_query && !data.is_empty() {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&data);
    }
    let sends = !form.is_empty() || (!data.is_empty() && !as_query);
    request.method = method.unwrap_or_else(|| if sends { "POST".into() } else { "GET".into() });
    if !METHODS.iter().any(|(name, _)| *name == request.method) || request.method == "GRAPHQL" {
        return Err(format!("{} requests are not supported.", tezbar_port_kit::ui::clean_line(&request.method, 20)));
    }
    if !form.is_empty() {
        (request.body_type, request.body) = ("FORM_DATA".into(), super::run::pretty(&Value::Array(form).to_string()));
        request.headers.retain(|pair| !pair.key.eq_ignore_ascii_case("content-type"));
    } else if sends {
        if serde_json::from_str::<serde::de::IgnoredAny>(&data).is_err() {
            return Err("The command sends something that is not JSON. Only JSON and form fields can be sent from here.".into());
        }
        (request.body_type, request.body) = ("JSON".into(), data);
    }
    if request.method == "GET" {
        if let Some((base, query)) = url.clone().split_once('?').filter(|(_, query)| !query.contains("{{")) {
            let query = query.split('#').next().unwrap_or_default();
            let (all, mut params) = (form_urlencoded::parse(query.as_bytes()).collect::<Vec<_>>(), Map::new());
            for (key, value) in &all {
                params.insert(key.to_string(), json!(value));
            }
            // An object holds a name once. With names that repeat, the address stays whole.
            if params.len() == all.len() && !params.is_empty() {
                (url, request.params) = (base.into(), super::run::pretty(&Value::Object(params).to_string()));
            }
        }
    }
    request.url = url;
    Ok(request)
}

/// Quoted for a Unix shell: nothing in it has a meaning there.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub fn write(parts: &Parts) -> String {
    let mut url = parts.url.clone();
    if !parts.query.is_empty() {
        let query = form_urlencoded::Serializer::new(String::new()).extend_pairs(&parts.query).finish();
        url = format!("{url}{}{query}", if url.contains('?') { '&' } else { '?' });
    }
    let mut lines = vec![format!("curl --location --request {} {}", parts.method, quoted(&url))];
    lines.extend(parts.headers.iter().map(|(name, value)| format!("--header {}", quoted(&format!("{name}: {value}")))));
    match &parts.body {
        Load::Nothing => {}
        Load::Json(text) => lines.push(format!("--data-raw {}", quoted(text))),
        // "-F" would read a file when a value starts with @.
        Load::Form(pairs) => lines.extend(pairs.iter().map(|pair| format!("--form-string {}", quoted(&format!("{}={}", pair.key, pair.value))))),
    }
    lines.join(" \\\n  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(request: &Request) -> Vec<String> {
        request.headers.iter().map(|pair| format!("{}={}", pair.key, pair.value)).collect()
    }

    #[test]
    fn commands_become_requests() {
        let one = read("curl 'https://a.example/x?q=%D0%B0&n=1' \\\n  -H 'Accept: */*' -H \"X-A: b: \\\"c\\\"\" --compressed -sSL").unwrap();
        assert_eq!((one.method.as_str(), one.url.as_str(), one.params.as_str()), ("GET", "https://a.example/x", "{\n  \"q\": \"а\",\n  \"n\": \"1\"\n}"));
        assert_eq!(headers(&one), ["Accept=*/*", "X-A=b: \"c\""]);
        let one = read("curl -XPUT --data-raw $'{\"a\":\"it\\'s \\u0431\\n\"}' https://a.example/?a=1 -u me:pw -o out.txt").unwrap_err();
        assert!(one.contains("not JSON"), "a line break in a JSON string: {one}");
        let one = read("curl -XPUT --data-raw $'{\"a\":\"it\\'s \\u0431\"}' https://a.example/?a=1 -u me:pw -o out.txt").unwrap();
        assert_eq!((one.method.as_str(), one.url.as_str(), one.body_type.as_str(), one.body.as_str()), ("PUT", "https://a.example/?a=1", "JSON", "{\"a\":\"it's б\"}"));
        assert_eq!(headers(&one), ["Authorization=Basic bWU6cHc="]);
        let one = read("curl a.example -d '{}'").unwrap();
        assert_eq!((one.method.as_str(), one.url.as_str()), ("POST", "http://a.example"));
        let one = read("curl https://a.example -F 'a=b=c' -F d= -H 'Content-Type: multipart/form-data'").unwrap();
        assert_eq!((one.body_type.as_str(), super::super::model::pairs(&one.body).unwrap().len(), one.headers.len()), ("FORM_DATA", 2, 0));
        let one = read("curl -G 'https://a.example/?a=1' --data-urlencode 'q=a b&c' -d a=2").unwrap();
        assert_eq!((one.method.as_str(), one.url.as_str(), one.params.as_str()), ("GET", "https://a.example/?a=1&q=a+b%26c&a=2", ""));
        let one = read("curl ^\"https://a.example/^\" ^\n  -H ^\"X: 1^\" --data-raw ^\"^{^\\^\"a^\\^\":1^}^\"").unwrap();
        assert_eq!((one.url.as_str(), one.body.as_str()), ("https://a.example/", "{\"a\":1}"));
    }

    #[test]
    fn what_cannot_be_read_is_named() {
        for (command, word) in [
            ("wget x", "cURL"), ("", "cURL"), ("curl", "address"), ("curl 'x", "quote"), ("curl a b", "more than one"), ("curl -I a", "HEAD"), ("curl -X OPTIONS a", "OPTIONS"),
            ("curl a -d @/etc/passwd", "file"), ("curl a -F f=@x", "file"), ("curl a -d a=1", "not JSON"), ("curl a -H", "no value"), ("curl -X GRAPHQL a", "GRAPHQL"),
        ] {
            assert!(read(command).unwrap_err().contains(word), "{command}");
        }
    }

    #[test]
    fn requests_become_commands_and_come_back() {
        let parts = Parts {
            method: "POST".into(), url: "https://a.example/x".into(), shown: String::new(), query: vec![("q".into(), "a b".into())],
            headers: vec![("X-A".into(), "it's $(rm)".into())], body: Load::Json("{\"a\":\"'; ls\"}".into()),
        };
        let command = write(&parts);
        assert_eq!(command, "curl --location --request POST 'https://a.example/x?q=a+b' \\\n  --header 'X-A: it'\\''s $(rm)' \\\n  --data-raw '{\"a\":\"'\\''; ls\"}'");
        let again = read(&command).unwrap();
        assert_eq!((headers(&again), again.body.as_str()), (vec!["X-A=it's $(rm)".into()], "{\"a\":\"'; ls\"}"));
        let form = Parts { query: vec![], headers: vec![], body: Load::Form(vec![Pair { key: "f".into(), value: "@/etc/passwd".into() }]), ..parts };
        assert!(write(&form).ends_with("--form-string 'f=@/etc/passwd'"));
    }
}
