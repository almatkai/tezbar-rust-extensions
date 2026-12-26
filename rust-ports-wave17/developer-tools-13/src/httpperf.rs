//! How long each part of a web request takes, measured on a connection of our own:
//! name lookup, TCP connection, TLS handshake, waiting for the first byte, and the transfer.
//!
//! Every request uses a new HTTP/1.1 connection without a proxy and without compression. Each
//! redirect is a request of its own and is listed.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{net::SocketAddr, sync::Arc, time::{Duration, Instant}};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::{rustls::{self, pki_types::ServerName, ClientConfig}, TlsConnector};
use url::Url;

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "DELETE", "HEAD", "PATCH", "OPTIONS"];
/// For everything together, redirects included.
const SECONDS: u64 = 30;
const REDIRECTS: usize = 5;
const HEAD: usize = 64 * 1024;
const BODY: u64 = 200 * 1024 * 1024;

type Header = (String, String);

/// Milliseconds of each part, and what came back.
#[derive(Debug, Default, Clone, PartialEq)]
struct Measure {
    dns: f64,
    tcp: f64,
    tls: f64,
    server: f64,
    transfer: f64,
    size: u64,
    status: u16,
    version: String,
    address: String,
    location: Option<String>,
}

impl Measure {
    fn total(&self) -> f64 {
        self.dns + self.tcp + self.tls + self.server + self.transfer
    }
}

fn since(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// How the end of a body is known.
enum Body {
    Fixed(u64),
    /// The digits of the next chunk's size so far.
    Size(String),
    /// What is left of a chunk, with the line end after it.
    Chunk(u64),
    /// The line of the trailer so far has this many bytes.
    Trailer(usize),
    UntilClosed,
}

/// Counts the bytes of a body without keeping them.
struct Counter {
    body: Body,
    size: u64,
}

impl Counter {
    /// Whether the body is complete now.
    fn feed(&mut self, mut bytes: &[u8]) -> Result<bool, String> {
        while !bytes.is_empty() {
            let have = bytes.len() as u64;
            match &mut self.body {
                Body::UntilClosed => {
                    self.size += have;
                    return Ok(false);
                }
                Body::Fixed(left) => {
                    let used = have.min(*left);
                    *left -= used;
                    self.size += used;
                    return Ok(*left == 0);
                }
                Body::Chunk(left) => {
                    let used = have.min(*left);
                    // The last two bytes are the line end.
                    self.size += left.saturating_sub(2).min(used);
                    *left -= used;
                    bytes = &bytes[usize::try_from(used).unwrap_or(bytes.len())..];
                    if *left == 0 {
                        self.body = Body::Size(String::new());
                    }
                }
                Body::Size(digits) => {
                    let (byte, rest) = (bytes[0], &bytes[1..]);
                    bytes = rest;
                    if byte != b'\n' {
                        if digits.len() > 4096 {
                            return Err("The server sent an answer that breaks the rules of HTTP".into());
                        }
                        digits.push(char::from(byte));
                        continue;
                    }
                    let digits = digits.split(';').next().unwrap_or_default().trim();
                    let size = u64::from_str_radix(digits, 16).ok().filter(|size| *size < u64::MAX / 2);
                    self.body = match size.ok_or("The server sent an answer that breaks the rules of HTTP")? {
                        0 => Body::Trailer(0),
                        size => Body::Chunk(size + 2),
                    };
                }
                Body::Trailer(line) => {
                    let (byte, rest) = (bytes[0], &bytes[1..]);
                    bytes = rest;
                    match byte {
                        b'\n' if *line == 0 => return Ok(true),
                        b'\n' => *line = 0,
                        b'\r' => {}
                        _ => *line += 1,
                    }
                }
            }
        }
        Ok(false)
    }
}

/// Status, version and headers of an answer.
fn head(raw: &[u8]) -> Option<(u16, String, Vec<Header>)> {
    let raw = String::from_utf8_lossy(raw);
    let mut lines = raw.lines();
    let mut first = lines.next()?.split_whitespace();
    let version = first.next()?.strip_prefix("HTTP/")?.to_owned();
    let status = first.next()?.parse().ok()?;
    let headers = lines.filter_map(|line| line.split_once(':')).map(|(name, value)| (name.trim().to_lowercase(), value.trim().to_owned()));
    Some((status, version, headers.collect()))
}

fn find<'a>(headers: &'a [Header], name: &str) -> Option<&'a str> {
    headers.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
}

/// The request as it goes over the wire. Headers of the user replace the usual ones.
fn request(method: &str, url: &Url, headers: &[Header]) -> String {
    let host = url.host_str().unwrap_or_default();
    let host = url.port().map_or(host.to_owned(), |port| format!("{host}:{port}"));
    let query = url.query().map(|query| format!("?{query}")).unwrap_or_default();
    let mut lines = vec![format!("{method} {}{query} HTTP/1.1", url.path())];
    for (name, value) in [("Host", host.as_str()), ("User-Agent", "Tezbar-Extension/0.1"), ("Accept", "*/*")] {
        if !headers.iter().any(|(known, _)| known.eq_ignore_ascii_case(name)) {
            lines.push(format!("{name}: {value}"));
        }
    }
    lines.extend(headers.iter().map(|(name, value)| format!("{name}: {value}")));
    if matches!(method, "POST" | "PUT" | "PATCH") {
        lines.push("Content-Length: 0".into());
    }
    lines.push("Connection: close\r\n\r\n".into());
    lines.join("\r\n")
}

/// Sends the request on an open connection and adds the times of the answer to `found`.
async fn exchange(mut stream: impl AsyncRead + AsyncWrite + Unpin, method: &str, wire: &str, found: &mut Measure) -> Result<(), String> {
    let lost = |_| "The connection ended before the answer was complete".to_owned();
    let broken = || "The server sent an answer that breaks the rules of HTTP".to_owned();
    let start = Instant::now();
    stream.write_all(wire.as_bytes()).await.map_err(lost)?;
    stream.flush().await.map_err(lost)?;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut kept: Vec<u8> = vec![];
    let mut first = None;
    let (headers, rest) = loop {
        if let Some(end) = kept.windows(4).position(|four| four == b"\r\n\r\n") {
            let (status, version, headers) = head(&kept[..end]).ok_or_else(broken)?;
            let rest = kept.split_off(end + 4);
            if (100..200).contains(&status) {
                // Only an announcement; the answer follows.
                kept = rest;
                continue;
            }
            (found.status, found.version) = (status, ui::clean_line(&version, 10));
            break (headers, rest);
        }
        if kept.len() > HEAD {
            return Err(broken());
        }
        let count = stream.read(&mut buffer).await.map_err(lost)?;
        if count == 0 {
            return Err(if kept.is_empty() { "The server closed the connection without an answer".into() } else { lost(std::io::Error::other("")) });
        }
        first.get_or_insert_with(Instant::now);
        kept.extend_from_slice(&buffer[..count]);
    };
    let first = first.unwrap_or(start);
    found.server = (first - start).as_secs_f64() * 1000.0;
    found.location = find(&headers, "location").map(str::to_owned);
    let length = find(&headers, "content-length").and_then(|length| length.parse::<u64>().ok());
    let body = if method == "HEAD" || matches!(found.status, 204 | 304) {
        Body::Fixed(0)
    } else if find(&headers, "transfer-encoding").is_some_and(|how| how.to_lowercase().contains("chunked")) {
        Body::Size(String::new())
    } else {
        length.map_or(Body::UntilClosed, Body::Fixed)
    };
    let until_closed = matches!(body, Body::UntilClosed);
    let mut complete = matches!(body, Body::Fixed(0));
    let mut counter = Counter { body, size: 0 };
    if !complete {
        complete = counter.feed(&rest)?;
    }
    while !complete {
        if counter.size > BODY {
            return Err(format!("The answer is larger than {} MB", BODY / 1024 / 1024));
        }
        match stream.read(&mut buffer).await {
            // Many servers end TLS without the farewell that the standard asks for.
            Ok(0) | Err(_) if until_closed => break,
            Ok(0) => return Err(lost(std::io::Error::other(""))),
            Ok(count) => complete = counter.feed(&buffer[..count])?,
            Err(error) => return Err(lost(error)),
        }
    }
    found.transfer = since(first);
    found.size = counter.size;
    Ok(())
}

/// Where to connect. Builds for the protocol tests always go to the server of the test.
#[cfg(feature = "fixture-network")]
fn route(real: &Url) -> Result<Url, String> {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").map_err(|_| "No fixture origin")?;
    let mut routed = Url::parse(&origin).map_err(|_| "Invalid fixture origin")?;
    routed.set_path(&format!("/{}{}", real.host_str().unwrap_or_default(), real.path()));
    routed.set_query(real.query());
    Ok(routed)
}

#[cfg(not(feature = "fixture-network"))]
fn route(real: &Url) -> Result<Url, String> {
    Ok(real.clone())
}

/// The same encryption code that reqwest brings; a second one would only make the program larger.
#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn trusted() -> Result<Arc<ClientConfig>, String> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let builder = ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions();
    Ok(Arc::new(builder.map_err(|_| "TLS could not start")?.with_root_certificates(roots).with_no_client_auth()))
}

/// One request on a new connection.
async fn measure(method: &str, url: &Url, headers: &[Header], config: Arc<ClientConfig>) -> Result<Measure, String> {
    let url = route(url)?;
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']).to_owned();
    let port = url.port_or_known_default().unwrap_or(80);
    let mut found = Measure::default();
    let start = Instant::now();
    let places: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port)).await.map_err(|_| format!("The name {host} could not be found"))?.take(8).collect();
    found.dns = since(start);
    let mut open = None;
    for place in places {
        let start = Instant::now();
        // An address that does not answer leaves time for the next one.
        if let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_secs(6), TcpStream::connect(place)).await {
            found.tcp = since(start);
            found.address = place.ip().to_string();
            open = Some(stream);
            break;
        }
    }
    let stream = open.ok_or_else(|| format!("{host} does not accept a connection on port {port}"))?;
    let _ = stream.set_nodelay(true);
    let wire = request(method, &url, headers);
    if url.scheme() == "http" {
        exchange(stream, method, &wire, &mut found).await?;
        return Ok(found);
    }
    let name = ServerName::try_from(host.clone()).map_err(|_| format!("{host} is not a name that TLS can check"))?;
    let start = Instant::now();
    let secure = TlsConnector::from(config).connect(name, stream).await.map_err(|error| match error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(_)) => format!("The certificate of {host} is not valid"),
        _ => format!("{host} did not agree on a secure connection"),
    })?;
    found.tls = since(start);
    exchange(secure, method, &wire, &mut found).await?;
    Ok(found)
}

fn same_place(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default()
}

/// The method for the address a redirect names, or nothing when following it would repeat a change.
fn next_method(status: u16, method: &str) -> Option<&str> {
    match (status, method) {
        (301 | 302 | 303 | 307 | 308, "GET" | "HEAD" | "OPTIONS") => Some(method),
        (303, _) | (301 | 302, "POST") => Some("GET"),
        _ => None,
    }
}

/// The request and the redirects after it, the oldest first. `bare` marks a request that went
/// without the user's headers, because it left the address they were meant for.
async fn follow(method: &str, first: Url, headers: &[Header], follow: bool) -> Result<Vec<Value>, String> {
    let config = trusted()?;
    let (mut method, mut url, mut headers) = (method.to_owned(), first, headers.to_vec());
    let (mut all, mut bare) = (vec![], false);
    loop {
        let one = measure(&method, &url, &headers, config.clone()).await?;
        let target = one.location.as_deref().and_then(|to| url.join(to).ok()).filter(|to| web::safe_link(to.as_str()).is_some());
        let next = (300..400).contains(&one.status).then_some(target).flatten();
        all.push(json!({
            "method": method, "url": url.as_str(), "status": one.status, "version": one.version, "address": one.address, "size": one.size, "bare": bare,
            "dns": one.dns, "tcp": one.tcp, "tls": one.tls, "server": one.server, "transfer": one.transfer, "total": one.total(),
            "next": next.as_ref().map(Url::as_str),
        }));
        let (Some(mut to), Some(how)) = (next, next_method(one.status, &method).map(str::to_owned)) else { return Ok(all) };
        if !follow || all.len() > REDIRECTS {
            return Ok(all);
        }
        to.set_fragment(None);
        if !same_place(&url, &to) && !headers.is_empty() {
            headers.clear();
            bare = true;
        }
        (method, url) = (how, to);
    }
}

fn grade(total: f64) -> (&'static str, &'static str) {
    match total {
        t if t < 200.0 => ("A+", "🚀"),
        t if t < 500.0 => ("A", "⚡"),
        t if t < 1000.0 => ("B", "✅"),
        t if t < 2000.0 => ("C", "👍"),
        t if t < 3000.0 => ("D", "⚠️"),
        _ => ("F", "🐌"),
    }
}

fn meaning(status: u64) -> (&'static str, &'static str, &'static str) {
    match status {
        200..=299 => ("✅", "Success", "green"),
        300..=399 => ("🔄", "Redirect", "orange"),
        400..=499 => ("❌", "Client Error", "red"),
        500.. => ("🔥", "Server Error", "red"),
        _ => ("ℹ️", "Info", "green"),
    }
}

fn time(ms: f64) -> String {
    if ms < 1.0 { format!("{:.0}μs", ms * 1000.0) } else { format!("{ms:.1}ms") }
}

fn bytes(count: f64) -> String {
    let mut size = count;
    for unit in ["B", "KB", "MB"] {
        if size < 1024.0 {
            return format!("{size:.2} {unit}");
        }
        size /= 1024.0;
    }
    format!("{size:.2} GB")
}

fn number(one: &Value, name: &str) -> f64 {
    one[name].as_f64().unwrap_or(0.0)
}

/// Title, name, the limits for good and acceptable in milliseconds, icon, and what is counted.
const PARTS: [(&str, &str, [f64; 2], &str, &str); 5] = [
    ("DNS Lookup", "dns", [50.0, 150.0], "raycast-globe", "Asking this computer for the address of the name. A remembered answer takes almost no time."),
    ("TCP Connection", "tcp", [100.0, 200.0], "raycast-link", "Opening the connection to the address that answered."),
    ("TLS Handshake", "tls", [200.0, 400.0], "raycast-key", "Agreeing on encryption and checking the certificate."),
    ("Server Processing", "server", [500.0, 1500.0], "raycast-gear", "From sending the request to the first byte of the answer, with one trip through the network and back."),
    ("Content Transfer", "transfer", [200.0, 600.0], "raycast-download", "From the first to the last byte of the answer."),
];

fn speed(one: &Value) -> String {
    let (size, seconds) = (number(one, "size"), number(one, "total") / 1000.0);
    format!("{}/s", bytes(if seconds > 0.0 { size / seconds } else { 0.0 }))
}

fn share(one: &Value, name: &str) -> String {
    let total = number(one, "total");
    format!("{:.1}%", if total > 0.0 { number(one, name) / total * 100.0 } else { 0.0 })
}

fn parts(one: &Value) -> impl Iterator<Item = (&'static str, &'static str, [f64; 2], &'static str, &'static str)> + '_ {
    PARTS.into_iter().filter(|part| part.1 != "tls" || number(one, "tls") > 0.0)
}

fn summary(all: &[Value]) -> String {
    let Some(one) = all.last() else { return String::new() };
    let total = number(one, "total");
    let ((mark, name), (sign, word, _)) = (grade(total), meaning(one["status"].as_u64().unwrap_or(0)));
    let mut lines = vec![
        format!("{} {}", text(one, "method"), text(one, "url")),
        format!("{sign} {} {word} · HTTP/{} · {name} {mark} · {}", one["status"], text(one, "version"), time(total)),
        String::new(),
    ];
    for part in parts(one) {
        lines.push(format!("{:<19}{} ({})", format!("{}:", part.0), time(number(one, part.1)), share(one, part.1)));
    }
    lines.push(format!("{:<19}{}", "Total:", time(total)));
    lines.push(String::new());
    lines.push(format!("Downloaded: {} · Speed: {} · Remote: {}", bytes(number(one, "size")), speed(one), text(one, "address")));
    for hop in &all[..all.len() - 1] {
        lines.push(format!("Redirect: {} {} → {} · {}", hop["status"], text(hop, "url"), text(hop, "next"), time(number(hop, "total"))));
    }
    lines.join("\n")
}

/// The headers that were typed, one per line, or the first line that cannot be used.
fn headers(raw: &str) -> Result<Vec<Header>, String> {
    let mut all = vec![];
    for (at, line) in raw.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()) {
        let wrong = |why: &str| Err(format!("Line {} {why}", at + 1));
        let Some((name, value)) = line.split_once(':').map(|(name, value)| (name.trim(), value.trim())) else {
            return wrong("needs the form Header-Name: Value");
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)) || value.chars().any(char::is_control) {
            return wrong("has a name or value that HTTP does not allow");
        }
        if ["content-length", "transfer-encoding", "connection"].iter().any(|own| name.eq_ignore_ascii_case(own)) {
            return wrong("names a header that the measurement sets itself");
        }
        all.push((name.to_owned(), value.to_owned()));
    }
    Ok(all)
}

fn target(raw: &str) -> Option<Url> {
    // Another kind of address, such as ftp://, is refused by `safe_link` and not taken for a host.
    let named = raw.split_once("://").is_some_and(|(kind, _)| kind.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)));
    let full = if named { raw.to_owned() } else { format!("https://{raw}") };
    let mut url = web::safe_link(&full).and_then(|url| Url::parse(&url).ok())?;
    url.set_fragment(None);
    Some(url)
}

struct Httpperf;

impl Httpperf {
    async fn analyze(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let method = METHODS.into_iter().find(|known| *known == kit::given(payload, "method")).unwrap_or("GET");
        let mut errors = vec![];
        let url = target(kit::given(payload, "url"));
        if url.is_none() {
            errors.push(("url", if kit::given(payload, "url").is_empty() { "URL is required".to_owned() } else { "This is not a web address".to_owned() }));
        }
        let headers = headers(text(&payload["formValues"], "headers")).unwrap_or_else(|why| {
            errors.push(("headers", why));
            vec![]
        });
        let Some(url) = url.filter(|_| errors.is_empty()) else {
            return Err(kit::invalid(screen, payload, &errors));
        };
        kit::typed(screen, payload);
        if !matches!(method, "GET" | "HEAD" | "OPTIONS") {
            let question = format!("{method} {} is sent once, without a body. The server may change or delete something.", ui::bounded(url.as_str(), 500));
            if !kit::confirm(ctx, &format!("Send This {method} Request?"), &question, "Send Request").await? {
                return Ok(After::Stay);
            }
        }
        let work = follow(method, url, &headers, kit::ticked(payload, "followRedirects"));
        let failed = |why: String| Fault::titled("Analysis failed", why);
        let all = tokio::time::timeout(Duration::from_secs(SECONDS), work).await.map_err(|_| failed(format!("There was no complete answer within {SECONDS} seconds")))?.map_err(failed)?;
        Ok(After::Push(kit::listing("result", json!({"all": all}))))
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let submit = view.submit("Analyze", "analyze", Value::Null);
        let methods: Vec<Value> = METHODS.iter().map(|method| json!([method, method])).collect();
        let fields = vec![
            kit::field("TextField", "url", "URL", screen, json!(text(screen, "url")), json!({"placeholder": "https://example.com", "info": "Enter the URL to analyze (protocol is optional, defaults to HTTPS)"})),
            kit::field("Dropdown", "method", "HTTP Method", screen, json!("GET"), json!({"options": methods})),
            kit::field("TextArea", "headers", "Custom Headers", screen, json!(""), json!({"placeholder": "Authorization: Bearer token\nContent-Type: application/json", "info": "Enter one header per line in the format: Header-Name: Value"})),
            kit::field("Checkbox", "followRedirects", "Follow Redirects", screen, json!(true), json!({"label": "Follow HTTP redirects"})),
        ];
        Page::new("Analyze HTTP Performance", kit::form(fields, vec![submit]))
    }
}

impl App for Httpperf {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let all = kit::array(&screen["all"]);
        let Some(one) = all.last() else { return self.form(screen, view) };
        let (total, status) = (number(one, "total"), one["status"].as_u64().unwrap_or(0));
        let ((mark, name), (sign, word, color)) = (grade(total), meaning(status));
        let actions = {
            let back = view.action("Back to Form", "back", Value::Null);
            let copy = kit::copy(view, "Copy Results", &summary(all), "Copied to Clipboard");
            vec![back, copy, kit::copy(view, "Copy URL", text(one, "url"), "Copied to Clipboard")]
        };
        let mut children = vec![];
        let mut row = |id: &str, title: &str, subtitle: String, icon: Value, accessories: Vec<Value>, tooltip: &str| {
            let mut row = Row { id, title, subtitle: &subtitle, icon, accessories, actions: actions.clone() }.build();
            if !tooltip.is_empty() {
                row["props"]["subtitle"] = json!(format!("{subtitle} · {tooltip}"));
            }
            children.push(row);
        };
        let title = format!("{} {}", text(one, "method"), text(one, "url"));
        row("request", &title, format!("{} · HTTP/{} · {sign} {status} {word} · {name} {mark}", text(one, "address"), text(one, "version")), kit::icon("raycast-link", color), vec![], "");
        for (at, hop) in all[..all.len() - 1].iter().enumerate() {
            let mut notes = vec![kit::note(time(number(hop, "total")))];
            if all[at + 1]["bare"] == true && hop["bare"] != true {
                notes.insert(0, kit::note("Custom headers not sent on"));
            }
            row(&format!("hop{at}"), &format!("Redirect {}", hop["status"]), format!("{} → {}", text(hop, "url"), text(hop, "next")), kit::icon("raycast-arrowdown", "orange"), notes, "");
        }
        if let Some(next) = one["next"].as_str() {
            row("next", "Redirect Not Followed", next.to_owned(), kit::icon("raycast-arrowdown", "orange"), vec![], "");
        }
        row("size", "Downloaded", format!("{} at {}", bytes(number(one, "size")), speed(one)), kit::icon("raycast-download", "secondaryText"), vec![], "");
        for (title, name, [good, fair], icon, counted) in parts(one) {
            let took = number(one, name);
            let sign = if took < good { "✅" } else if took < fair { "⚠️" } else { "🔴" };
            row(name, title, time(took), kit::icon(icon, "blue"), vec![kit::note(share(one, name)), kit::note(sign)], counted);
        }
        let counted = if all.len() > 1 { "The parts above, without the redirects before." } else { "The parts above." };
        row("total", "Total Time", time(total), kit::icon("raycast-clock", "purple"), vec![], counted);
        let typed = text(screen, "query").trim();
        if !typed.is_empty() {
            let go = view.action("Go to Form", "form", typed);
            children.insert(0, Row { id: "go", title: &format!("Go to form with: {typed}"), subtitle: "Press Enter to analyze this URL", icon: kit::icon("raycast-globe", "blue"), actions: vec![go], ..Row::default() }.build());
        }
        Page::new(format!("{name} {}", time(total)), kit::searchable(screen, "Enter a new URL (press Enter to go to form)", false, children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "analyze" => self.analyze(ctx, payload, screen).await,
            "form" => Ok(After::Push(json!({"kind": "form", "url": data}))),
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Httpperf, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counted(body: Body, parts: &[&str]) -> Result<(u64, bool), String> {
        let mut counter = Counter { body, size: 0 };
        let mut complete = false;
        for part in parts {
            complete = counter.feed(part.as_bytes())?;
        }
        Ok((counter.size, complete))
    }

    #[test]
    fn bodies_end_where_they_should() {
        assert_eq!(counted(Body::Fixed(4), &["ab", "cdef"]), Ok((4, true)));
        assert_eq!(counted(Body::Fixed(4), &["ab"]), Ok((2, false)));
        assert_eq!(counted(Body::UntilClosed, &["ab", "c"]), Ok((3, false)));
        assert_eq!(counted(Body::Size(String::new()), &["4;x=1\r\nab", "cd\r", "\n3\r\nabc\r\n0\r\nA: b\r\n", "\r\n"]), Ok((7, true)));
        assert_eq!(counted(Body::Size(String::new()), &["2\r\nab\r\n0\r\n\r\n"]), Ok((2, true)));
        for bad in ["zz\r\n", "-1\r\n", "ffffffffffffffff\r\n", "\r\n"] {
            assert!(counted(Body::Size(String::new()), &[bad]).is_err(), "{bad:?}");
        }
        assert!(counted(Body::Size(String::new()), &["1".repeat(9000).as_str()]).is_err());
    }

    #[test]
    fn requests_carry_the_typed_headers() {
        let url = target("example.com:8443/a b?q=ж#part").unwrap();
        let wire = request("POST", &url, &headers("user-agent: me\n\n X-Token :  a:b ").unwrap());
        assert_eq!(wire, "POST /a%20b?q=%D0%B6 HTTP/1.1\r\nHost: example.com:8443\r\nAccept: */*\r\nuser-agent: me\r\nX-Token: a:b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        for bad in ["none", ": x", "a b: c", "A: b\rC: d", "Content-Length: 5"] {
            assert!(headers(bad).unwrap_err().starts_with("Line 1 "), "{bad:?}");
        }
        for bad in ["", "https://u:p@a.example", "ftp://a.example", "file:///srv/x", "mailto:a"] {
            assert!(target(bad).is_none(), "{bad}");
        }
        assert_eq!(target("HTTP://a.example").unwrap().as_str(), "http://a.example/");
        assert_eq!(target("a.example/?to=http://b.example").unwrap().as_str(), "https://a.example/?to=http://b.example");
    }

    #[test]
    fn redirects_never_repeat_a_change() {
        assert_eq!((next_method(301, "GET"), next_method(302, "POST"), next_method(303, "DELETE")), (Some("GET"), Some("GET"), Some("GET")));
        assert_eq!((next_method(307, "POST"), next_method(301, "DELETE"), next_method(300, "GET"), next_method(200, "GET")), (None, None, None, None));
        let url = |raw: &str| Url::parse(raw).unwrap();
        assert!(same_place(&url("https://a.example/1"), &url("https://a.example:443/2")));
        assert!(!same_place(&url("https://a.example"), &url("http://a.example")) && !same_place(&url("http://a.example"), &url("http://b.example")));
    }

    #[test]
    fn numbers_are_readable() {
        assert_eq!((time(0.25), time(12.345), time(1500.0)), ("250μs".into(), "12.3ms".into(), "1500.0ms".into()));
        assert_eq!((bytes(5.0), bytes(2048.0), bytes(3.0 * 1024.0 * 1024.0 * 1024.0)), ("5.00 B".into(), "2.00 KB".into(), "3.00 GB".into()));
        assert_eq!((grade(199.0).0, grade(999.0).0, grade(3000.0).0), ("A+", "B", "F"));
        assert_eq!(head(b"HTTP/1.1 200 OK\r\nA: b: c\r\nbroken"), Some((200, "1.1".into(), vec![("a".into(), "b: c".into())])));
        assert!(head(b"SSH-2.0").is_none() && head(b"").is_none());
    }

    #[cfg(not(feature = "fixture-network"))]
    #[tokio::test]
    async fn a_secure_connection_is_measured() {
        use tokio_rustls::{rustls::ServerConfig, TlsAcceptor};
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let (cert, key) = (made.cert.der().clone(), rustls::pki_types::PrivatePkcs8KeyDer::from(made.key_pair.serialize_der()));
        let ring = provider();
        let server = ServerConfig::builder_with_provider(ring.clone()).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![cert.clone()], key.into()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let acceptor = TlsAcceptor::from(Arc::new(server));
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(mut stream) = acceptor.accept(stream).await else { continue };
                let mut buffer = vec![0; 4096];
                let _ = stream.read(&mut buffer).await;
                tokio::time::sleep(Duration::from_millis(60)).await;
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nhello").await;
                let _ = stream.shutdown().await;
            }
        });
        let url = Url::parse(&format!("https://localhost:{port}/")).unwrap();
        let refused = measure("GET", &url, &[], trusted().unwrap()).await.unwrap_err();
        assert!(refused.contains("certificate"), "{refused}");
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert).unwrap();
        let config = ClientConfig::builder_with_provider(ring).with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
        let found = measure("GET", &url, &[], Arc::new(config)).await.unwrap();
        assert_eq!((found.status, found.size, found.version.as_str()), (200, 5, "1.1"));
        assert!(found.tls > 0.0 && found.tcp > 0.0 && found.server >= 50.0 && found.total() >= found.server, "{found:?}");
    }
}
