//! Sends the requests of rhttp and reads the answers. Nothing here repeats a request by itself.
use super::{cookies, model::{self, Collection, Pair, Request, Rule, Variables}};
use crate::{kit::{self, Fault}, wire};
use chrono::Utc;
use reqwest::{header::{HeaderMap, HeaderName, HeaderValue}, multipart, Client, Method, StatusCode};
use serde_json::{json, Value};
use std::{collections::BTreeMap, error::Error, io::Read, sync::OnceLock, time::{Duration, Instant}};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use url::Url;

/// How much of an answer is read.
const LARGEST: usize = 5 * 1024 * 1024;
/// How much of it the history keeps.
const KEPT: usize = 200 * 1024;
const HOPS: usize = 5;

/// A request with its variables filled in, as text.
pub struct Parts {
    pub method: String,
    pub url: String,
    /// The address with secret values covered.
    pub shown: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Load,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Load {
    Nothing,
    Json(String),
    Form(Vec<Pair>),
}

/// The query of a JSON object, written as the original does: `a[]=1&a[]=2&b[c]=3`.
fn query(name: &str, value: &Value, found: &mut Vec<(String, String)>) {
    match value {
        Value::Null => {}
        Value::Array(all) => all.iter().for_each(|one| match one {
            Value::Object(_) => query(&format!("{name}[]"), one, found),
            _ => found.push((format!("{name}[]"), plain(one))),
        }),
        Value::Object(all) => all.iter().for_each(|(key, one)| query(&if name.is_empty() { key.clone() } else { format!("{name}[{key}]") }, one, found)),
        _ => found.push((name.into(), plain(value))),
    }
}

/// A string without its quotes, everything else as JSON.
fn plain(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

/// Later headers win over earlier ones of the same name.
fn put(headers: &mut Vec<(String, String)>, name: String, value: String) {
    if !name.trim().is_empty() {
        headers.retain(|(old, _)| !old.eq_ignore_ascii_case(name.trim()));
        headers.push((name.trim().into(), value));
    }
}

fn has(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(old, _)| old.eq_ignore_ascii_case(name))
}

pub fn parts(request: &Request, shared: &[Pair], variables: &Variables, jar: &[cookies::Cookie]) -> Result<Parts, Fault> {
    let unfit = |what: &str| Fault::titled("The Request Is Not Valid", format!("{what} is not valid JSON once the variables are filled in."));
    let url = variables.fill(request.url.trim());
    let mut headers = vec![];
    if let Some(cookie) = Url::parse(&url).ok().and_then(|url| cookies::header(jar, &url, Utc::now())) {
        put(&mut headers, "Cookie".into(), cookie);
    }
    for pair in shared.iter().chain(&request.headers) {
        put(&mut headers, variables.fill(&pair.key), variables.fill(&pair.value));
    }
    let mut pairs = vec![];
    let params = variables.fill(&request.params);
    if !params.trim().is_empty() {
        let params: Value = serde_json::from_str(&params).ok().filter(Value::is_object).ok_or_else(|| Fault::titled("The Request Is Not Valid", "The params must be a JSON object once the variables are filled in."))?;
        query("", &params, &mut pairs);
    }
    let text = variables.fill(&request.body);
    let body = match request.method.as_str() {
        "GRAPHQL" => {
            let given = variables.fill(&request.variables);
            let mut body = json!({"query": variables.fill(&request.query)});
            if !given.trim().is_empty() {
                body["variables"] = serde_json::from_str(&given).map_err(|_| unfit("The text of the GraphQL variables"))?;
            }
            Load::Json(body.to_string())
        }
        "GET" => Load::Nothing,
        _ if text.trim().is_empty() => Load::Nothing,
        _ => match request.body_type.as_str() {
            "JSON" => {
                serde_json::from_str::<serde::de::IgnoredAny>(&text).map_err(|_| unfit("The body"))?;
                Load::Json(text)
            }
            "FORM_DATA" => Load::Form(model::pairs(&text).ok_or_else(|| unfit("The body"))?),
            _ => Load::Nothing,
        },
    };
    match body {
        Load::Json(_) if !has(&headers, "content-type") => put(&mut headers, "Content-Type".into(), "application/json".into()),
        // Its border between the parts is made when it is sent.
        Load::Form(_) => headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-type")),
        _ => {}
    }
    let method = if request.method == "GRAPHQL" { "POST" } else { &request.method };
    Ok(Parts { method: method.into(), url, shown: covered(&variables.shown(request.url.trim())), query: pairs, headers, body })
}

/// An address without the password somebody wrote into it.
fn covered(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut url) if url.password().is_some() => {
            let _ = url.set_password(Some(model::MASK));
            url.into()
        }
        _ => raw.to_owned(),
    }
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
    cut: bool,
    url: Url,
}

/// No connection is used twice: on an old one the client could not tell whether a request arrived.
fn client(careless: bool) -> Result<&'static Client, String> {
    static CLIENTS: [OnceLock<Option<Client>>; 2] = [const { OnceLock::new() }; 2];
    let make = || {
        Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(0)
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(300))
            .danger_accept_invalid_certs(careless)
            .build()
            .ok()
    };
    CLIENTS[usize::from(careless)].get_or_init(make).as_ref().ok_or_else(|| "Could not start the HTTP client.".into())
}

/// Why no answer came. The words of the network library may hold the address, so they stay here.
fn lost(error: &reqwest::Error, changes: bool) -> Fault {
    let (mut words, mut refused, mut source) = (String::new(), false, error.source());
    while let Some(inner) = source {
        words.push_str(&inner.to_string().to_lowercase());
        refused |= inner.downcast_ref::<std::io::Error>().is_some_and(|inner| inner.kind() == std::io::ErrorKind::ConnectionRefused);
        source = inner.source();
    }
    let (title, message, sent) = if words.contains("certificate") {
        ("Certificate Not Trusted", "The certificate of the server is not valid for this address or was not issued by a known authority. For your own test servers the check can be turned off in the extension settings.", false)
    } else if refused {
        ("Connection Refused", "No server answers at this address and port. Is it running?", false)
    } else if words.contains("dns") || words.contains("resolve") {
        ("Host Not Found", "Check the address, your connection and your VPN.", false)
    } else if error.is_timeout() {
        ("Request Timed Out", "The server took too long to answer.", !error.is_connect())
    } else if error.is_builder() {
        ("The Request Is Not Valid", "It cannot be sent like this. Check the address and the headers.", false)
    } else {
        ("Request Failed", "The connection failed before an answer came.", !error.is_connect())
    };
    let message = if sent && changes { format!("{message} The server may still have carried the request out.") } else { message.into() };
    Fault::titled(title, message)
}

fn header_map(headers: &[(String, String)]) -> Result<HeaderMap, Fault> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        // The length and the connection are up to the client; a wrong length would break the request.
        if ["content-length", "transfer-encoding", "connection"].iter().any(|own| name.eq_ignore_ascii_case(own)) {
            continue;
        }
        let bad = || Fault::titled("The Request Is Not Valid", format!("The header “{}” has characters that cannot be sent.", ui::clean_line(name, 80)));
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad())?;
        let mut value = value.trim().to_owned();
        if name == "accept-encoding" {
            // Only what can be unpacked here is asked for.
            let known: Vec<&str> = value.split(',').map(str::trim).filter(|one| ["gzip", "deflate", "identity"].iter().any(|known| one.to_lowercase().starts_with(known))).collect();
            value = if known.is_empty() { "identity".into() } else { known.join(", ") };
        }
        map.insert(name, HeaderValue::from_bytes(value.as_bytes()).map_err(|_| bad())?);
    }
    for (name, value) in [("accept", "application/json, text/plain, */*"), ("accept-encoding", "gzip, deflate"), ("user-agent", "Tezbar-Extension/0.1")] {
        map.entry(name).or_insert(HeaderValue::from_static(value));
    }
    Ok(map)
}

/// Where an answer sends the client next, or `None` when the answer itself is shown. Only a GET
/// moves on to another server; a body or a change is not given to one the user did not name.
fn next(status: u16, method: &Method, url: &Url, location: Option<&str>) -> Option<(Method, Url)> {
    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let to = url.join(location?).ok().filter(|to| matches!(to.scheme(), "http" | "https") && to.host_str().is_some())?;
    let method = match status {
        303 => Method::GET,
        301 | 302 if *method == Method::POST => Method::GET,
        _ => method.clone(),
    };
    (method == Method::GET || to.origin() == url.origin()).then_some((method, to))
}

async fn send(parts: &Parts, careless: bool) -> Result<Answer, Fault> {
    let mut url = Url::parse(&parts.url).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.contains("{{"))).ok_or_else(|| {
        let hint = if parts.shown.contains("{{") { " A variable in it has no value; choose the environment that has it." } else { "" };
        Fault::titled("The Address Is Not Valid", format!("“{}” is not an address that starts with https:// or http://.{hint}", ui::clean_line(&parts.shown, 200)))
    })?;
    for (name, value) in &parts.query {
        url.query_pairs_mut().append_pair(name, value);
    }
    let mut method = Method::from_bytes(parts.method.as_bytes()).map_err(|_| "This method is not supported.")?;
    let (mut headers, mut body) = (header_map(&parts.headers)?, parts.body.clone());
    for hop in 0..=HOPS {
        let mut request = client(careless)?.request(method.clone(), wire::route(url.clone())).headers(headers.clone());
        request = match &body {
            Load::Nothing => request,
            Load::Json(text) => request.body(text.clone()),
            Load::Form(pairs) => request.multipart(pairs.iter().fold(multipart::Form::new(), |form, pair| form.text(pair.key.clone(), pair.value.clone()))),
        };
        let response = request.send().await.map_err(|error| lost(&error, method != Method::GET))?;
        let status = response.status();
        let location = response.headers().get("location").and_then(|raw| raw.to_str().ok());
        if let Some((then, to)) = next(status.as_u16(), &method, &url, location).filter(|_| hop < HOPS) {
            if to.origin() != url.origin() {
                // Keys, cookies and whatever else the user wrote stay with the first server.
                let harmless = ["accept", "accept-encoding", "accept-language", "user-agent"];
                headers = headers.iter().filter(|(name, _)| harmless.contains(&name.as_str())).map(|(name, value)| (name.clone(), value.clone())).collect();
            }
            if then != method {
                body = Load::Nothing;
                headers.remove("content-type");
            }
            (method, url) = (then, to);
            continue;
        }
        let headers = response.headers().clone();
        let (body, cut) = wire::body(response, LARGEST).await.map_err(|_| Fault::titled("Request Failed", "The connection dropped while the answer arrived."))?;
        let packed = headers.get("content-encoding").and_then(|raw| raw.to_str().ok()).unwrap_or_default().to_lowercase();
        let (body, over) = unpacked(body, packed.trim());
        return Ok(Answer { status, headers, body, cut: cut || over, url });
    }
    Err("The server sent the request in circles.".into())
}

/// Undoes the compression, up to the same size.
fn unpacked(body: Vec<u8>, how: &str) -> (Vec<u8>, bool) {
    fn all(reader: impl Read) -> Option<(Vec<u8>, bool)> {
        let mut out = vec![];
        // A body that was cut short still gives its beginning.
        let end = reader.take(LARGEST as u64 + 1).read_to_end(&mut out);
        let over = out.len() > LARGEST;
        out.truncate(LARGEST);
        (end.is_ok() || !out.is_empty()).then_some((out, over))
    }
    let done = match how {
        "gzip" | "x-gzip" => all(flate2::read::MultiGzDecoder::new(&body[..])),
        "deflate" => all(flate2::read::ZlibDecoder::new(&body[..])).or_else(|| all(flate2::read::DeflateDecoder::new(&body[..]))),
        _ => None,
    };
    done.unwrap_or((body, false))
}

/// JSON with line breaks. Works on the text, so numbers and the order of keys stay as they came.
pub fn pretty(raw: &str) -> String {
    let (mut out, mut depth, mut quoted, mut escaped) = (String::with_capacity(raw.len() * 2), 0usize, false, false);
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    let mut rest = raw.chars();
    while let Some(c) = rest.next() {
        if quoted {
            out.push(c);
            quoted = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            '{' | '[' => {
                out.push(c);
                let ahead = rest.as_str().trim_start();
                if ahead.starts_with(['}', ']']) {
                    out.push_str(&ahead[..1]);
                    rest = ahead[1..].chars();
                } else {
                    depth += 1;
                    line(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_ascii_whitespace() => {}
            c => {
                out.push(c);
                quoted = c == '"';
            }
        }
    }
    out
}

fn is_text(kind: &str, body: &[u8]) -> bool {
    let known = ["image/", "audio/", "video/", "font/", "application/pdf", "application/zip", "application/octet-stream"];
    (kind.contains("svg") || !known.iter().any(|one| kind.starts_with(one))) && !body.iter().take(4096).any(|byte| *byte == 0)
}

/// An answer as the screens and the history hold it, and its JSON.
fn described(parts: &Parts, asked: &str, answer: &Answer, checked: bool, took: Duration) -> (Value, Value) {
    let mut headers = serde_json::Map::new();
    for name in answer.headers.keys() {
        let all: Vec<String> = answer.headers.get_all(name).iter().map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned()).collect();
        // Several cookies cannot share one line: their dates have commas.
        headers.insert(name.as_str().into(), if name == "set-cookie" { json!(all) } else { json!(all.join(", ")) });
    }
    let kind = headers.get("content-type").and_then(Value::as_str).unwrap_or_default().to_lowercase();
    let parsed: Option<Value> = if answer.cut { None } else { serde_json::from_slice(&answer.body).ok() };
    let text = String::from_utf8_lossy(&answer.body);
    let body = match &parsed {
        Some(_) => pretty(&text),
        None if is_text(&kind, &answer.body) => text.into_owned(),
        None => String::new(),
    };
    let binary = body.is_empty() && !answer.body.is_empty();
    let shown = if answer.url.as_str().split('?').next() == parts.url.split('?').next() { parts.shown.clone() } else { covered(&parts.shown) };
    let response = json!({
        "requestMethod": asked, "requestUrl": shown, "status": answer.status.as_u16(), "statusText": answer.status.canonical_reason().unwrap_or_default(), "headers": headers,
        "body": body, "json": parsed.is_some(), "cut": answer.cut, "binary": binary, "size": answer.body.len(), "unchecked": !checked, "ms": u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
    });
    (response, parsed.unwrap_or(Value::Null))
}

/// The value at a path such as `data.items.0.id`.
fn value_at<'a>(body: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(body, |value, key| match value {
        Value::Array(all) => all.get(key.parse::<usize>().ok()?),
        _ => value.get(key),
    })
}

/// What a rule finds in an answer: only text and numbers can be kept.
fn extracted(rule: &Rule, response: &Value, body: &Value) -> Option<String> {
    let found = match rule.source.as_str() {
        "HEADER" => &response["headers"][rule.source_path.trim().to_lowercase()],
        _ => value_at(body, rule.source_path.trim())?,
    };
    match found {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// An entry for the history. Secret values that came back are covered.
pub fn entry(request: &Request, response: &Value, environment: Option<&str>, variables: &Variables) -> Result<Value, String> {
    let mut response = response.clone();
    let body = ui::text(&response, "body");
    let cut = body.len() > KEPT;
    let body = variables.cover(&if cut { body.chars().scan(0, |used, c| { *used += c.len_utf8(); (*used <= KEPT).then_some(c) }).collect() } else { body.to_owned() });
    let headers: Value = serde_json::from_str(&variables.cover(&response["headers"].to_string())).unwrap_or_default();
    if let Some(all) = response.as_object_mut() {
        all.insert("body".into(), body.into());
        all.insert("headers".into(), headers);
        if cut {
            all.extend([("cut".into(), json!(true)), ("json".into(), json!(false))]);
        }
    }
    Ok(json!({"id": model::uuid()?, "createdAt": Utc::now().to_rfc3339(), "requestSnapshot": request, "sourceRequestId": request.id, "response": response, "activeEnvironmentId": environment}))
}

pub async fn remember(ctx: &ExtensionContext, entry: Value) -> Result<(), Fault> {
    model::edit_history(ctx, move |all| all.insert(0, entry)).await
}

/// One request with everything that follows from its answer.
async fn one(ctx: &ExtensionContext, request: &Request, shared: &[Pair], passing: &BTreeMap<String, String>, careless: bool) -> Result<(Value, Value), Fault> {
    let vault = model::open(ctx).await?;
    let variables = vault.variables().with(passing);
    let mut texts = vec![&request.url, &request.body, &request.params, &request.query, &request.variables];
    texts.extend(shared.iter().chain(&request.headers).flat_map(|pair| [&pair.key, &pair.value]));
    if let Some(name) = texts.iter().find_map(|text| variables.missing(text)) {
        return Err(Fault::titled("A Secret Cannot Be Read", format!("The value of the secret variable “{name}” cannot be read on this computer. Enter it again under Manage Environments.")));
    }
    let parts = parts(request, shared, &variables, &cookies::load(ctx).await)?;
    let began = Instant::now();
    let answer = send(&parts, careless).await?;
    let (response, body) = described(&parts, &request.method, &answer, !careless, began.elapsed());
    // The answer is here. Trouble with keeping something of it must not hide it.
    let lines: Vec<&str> = answer.headers.get_all("set-cookie").iter().filter_map(|raw| raw.to_str().ok()).collect();
    let mut trouble = cookies::keep(ctx, &lines, &answer.url).await.err();
    if let Some(environment) = &vault.data.environment {
        for rule in request.response_actions.iter().filter(|rule| rule.storage == "ENVIRONMENT" && !rule.variable_key.trim().is_empty()) {
            if let Some(value) = extracted(rule, &response, &body) {
                let saved = model::set_variable(ctx, environment, rule.variable_key.trim(), &value, None).await;
                trouble = trouble.or(saved.err().map(|fault| fault.message));
            }
        }
    }
    if !vault.data.history_off {
        let kept = remember(ctx, entry(request, &response, vault.data.environment.as_deref(), &variables)?).await;
        trouble = trouble.or(kept.err().map(|fault| fault.message));
    }
    let response = kit::with(response, json!({"trouble": trouble}));
    Ok((response, body))
}

/// Runs a request after the ones it needs. When one of those gets an answer that is not a good one,
/// the chain ends there and that answer is the result.
pub async fn chain(ctx: &ExtensionContext, request: &Request, collection: &Collection, careless: bool, step: impl Fn(String)) -> Result<Value, Fault> {
    let mut passing = BTreeMap::new();
    for before in request.pre_request_actions.iter().filter(|before| before.enabled).take(50) {
        let Some(first) = collection.requests.iter().find(|one| one.id == before.request_id) else { continue };
        let name = ui::clean_line(first.name(), 200);
        step(format!("First: {name}"));
        let failed = |fault: Fault| Fault { message: format!("“{name}”, which runs first, did not work, so the request itself was not sent. {}", fault.message), ..fault };
        if let Some((_, problem)) = first.problems().first() {
            return Err(failed(Fault::titled("The Request Is Not Valid", format!("{problem}."))));
        }
        let (response, body) = one(ctx, first, &collection.headers, &passing, careless).await.map_err(failed)?;
        if !(200..300).contains(&response["status"].as_u64().unwrap_or(0)) {
            return Ok(kit::with(response, json!({"stopped": name, "request": first})));
        }
        for rule in first.response_actions.iter().filter(|rule| rule.storage != "ENVIRONMENT" && !rule.variable_key.trim().is_empty()) {
            if let Some(value) = extracted(rule, &response, &body) {
                passing.insert(rule.variable_key.trim().to_owned(), value);
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    step(String::new());
    one(ctx, request, &collection.headers, &passing, careless).await.map(|(response, _)| response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(key: &str, value: &str) -> Pair {
        Pair { key: key.into(), value: value.into() }
    }

    #[test]
    fn a_request_is_put_together() {
        let variables = Variables::default().with(&BTreeMap::from([("base".into(), "https://a.example".into()), ("n".into(), "7".into())]));
        let mut request = Request { url: " {{base}}/x ".into(), params: "{\"q\":\"Мост {{n}}\",\"no\":null,\"a\":[1,\"b\"],\"f\":{\"g\":true}}".into(), headers: vec![pair("accept", "text/{{n}}"), pair("", "x")], ..Default::default() };
        let all = parts(&request, &[pair("Accept", "a"), pair("X-Key", "{{none}}")], &variables, &[]).ok().unwrap();
        assert_eq!((all.url.as_str(), all.method.as_str(), &all.body), ("https://a.example/x", "GET", &Load::Nothing));
        assert_eq!(all.headers, [("X-Key".into(), "{{none}}".into()), ("accept".into(), "text/7".into())]);
        let pairs: Vec<String> = all.query.iter().map(|(key, value)| format!("{key}={value}")).collect();
        assert_eq!(pairs, ["q=Мост 7", "a[]=1", "a[]=b", "f[g]=true"]);

        (request.method, request.body_type, request.body, request.params) = ("POST".into(), "JSON".into(), "{\"n\": {{n}}.10}".into(), String::new());
        assert!(!request.problems().is_empty());
        let all = parts(&request, &[], &variables, &[]).ok().unwrap();
        assert_eq!(all.body, Load::Json("{\"n\": 7.10}".into()));
        assert!(has(&all.headers, "Content-Type"));
        request.body = "{{none}}".into();
        assert!(parts(&request, &[], &variables, &[]).err().unwrap().message.starts_with("The body"));
        (request.body_type, request.body) = ("FORM_DATA".into(), "[{\"key\":\"a\",\"value\":\"{{n}}\"}]".into());
        request.headers = vec![pair("content-type", "multipart/form-data")];
        let all = parts(&request, &[], &variables, &[]).ok().unwrap();
        assert_eq!((all.body, all.headers.len()), (Load::Form(vec![pair("a", "7")]), 0));
        (request.method, request.query, request.variables) = ("GRAPHQL".into(), "{ a }".into(), "{\"n\":{{n}}}".into());
        let all = parts(&request, &[], &variables, &[]).ok().unwrap();
        assert_eq!((all.method.as_str(), all.body), ("POST", Load::Json("{\"query\":\"{ a }\",\"variables\":{\"n\":7}}".into())));
    }

    #[test]
    fn a_redirect_never_carries_a_change_elsewhere() {
        let from = Url::parse("https://a.example/x/y").unwrap();
        let of = |status, method: Method, to: &str| next(status, &method, &from, Some(to)).map(|(method, url)| format!("{method} {url}"));
        assert_eq!(of(302, Method::POST, "/z").as_deref(), Some("GET https://a.example/z"));
        assert_eq!(of(303, Method::DELETE, "z").as_deref(), Some("GET https://a.example/x/z"));
        assert_eq!(of(307, Method::POST, "/z").as_deref(), Some("POST https://a.example/z"));
        assert_eq!(of(301, Method::GET, "https://b.example/").as_deref(), Some("GET https://b.example/"));
        for (status, method, to) in [(307, Method::POST, "https://b.example/"), (308, Method::PUT, "http://a.example/"), (301, Method::DELETE, "https://a.example:444/"), (302, Method::GET, "file:///etc"), (304, Method::GET, "/z")] {
            assert_eq!(of(status, method, to), None, "{to}");
        }
        assert_eq!(next(302, &Method::GET, &from, None), None);
    }

    #[test]
    fn json_is_laid_out_without_changing_it() {
        assert_eq!(pretty("{\"b\":1.10,\"a\":[12345678901234567890,{}],\"c\":\"x, {y}: \\\"z\\\\\"}"), "{\n  \"b\": 1.10,\n  \"a\": [\n    12345678901234567890,\n    {}\n  ],\n  \"c\": \"x, {y}: \\\"z\\\\\"\n}");
        assert_eq!([pretty(" [ ] "), pretty("[1, [ 2 ]]"), pretty("null"), pretty("\"a b\"")], ["[]", "[\n  1,\n  [\n    2\n  ]\n]", "null", "\"a b\""]);
    }

    #[test]
    fn packed_answers_are_unpacked_within_the_limit() {
        use std::io::Write;
        let pack = |size: usize| {
            let mut packer = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
            packer.write_all(&vec![b'a'; size]).unwrap();
            packer.finish().unwrap()
        };
        assert_eq!(unpacked(pack(5), "gzip"), (b"aaaaa".to_vec(), false));
        let (body, over) = unpacked(pack(LARGEST + 9), "gzip");
        assert_eq!((body.len(), over), (LARGEST, true));
        assert_eq!(unpacked(b"plain".to_vec(), "gzip"), (b"plain".to_vec(), false));
        assert_eq!(unpacked(b"plain".to_vec(), "br").0, b"plain");
    }

    #[test]
    fn values_are_taken_out_of_answers() {
        let (response, body) = (json!({"headers": {"x-token": "h"}}), json!({"data": {"items": [{"id": 5}], "ok": true}, "t": "é"}));
        let of = |source: &str, path: &str| extracted(&Rule { source: source.into(), source_path: path.into(), ..Default::default() }, &response, &body);
        assert_eq!([of("BODY_JSON", "data.items.0.id"), of("BODY_JSON", "t"), of("HEADER", "X-Token")], [Some("5".into()), Some("é".into()), Some("h".into())]);
        for path in ["data", "data.ok", "data.items.9.id", "", "t.length", "data.items.-1"] {
            assert_eq!(of("BODY_JSON", path), None, "{path}");
        }
    }

    #[test]
    fn headers_are_checked() {
        let of = |name: &str, value: &str| header_map(&[(name.into(), value.into())]);
        assert!(of("X Y", "1").is_err() && of("X", "a\nb").is_err());
        let map = of("Accept-Encoding", "br, GZIP;q=1, zstd").unwrap();
        assert_eq!((map["accept-encoding"].to_str().unwrap(), map.len()), ("GZIP;q=1", 3));
        assert!(!of("Content-Length", "5").unwrap().contains_key("content-length"));
        assert_eq!(covered("https://me:pass@a.example/x"), "https://me:********@a.example/x");
    }
}
