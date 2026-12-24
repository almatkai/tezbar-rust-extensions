//! FreshRSS: reads articles through the Google Reader interface of the server.
//!
//! That interface cannot search. Searching therefore signs in to the website itself, which
//! works when the API password is also the password of the account.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, Tokens, View},
    xml::{self, entities},
};
use base64::{
    alphabet,
    engine::{general_purpose::GeneralPurpose, GeneralPurposeConfig},
    Engine,
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{safe_link, Body, Reply, Request},
};

const NAME: &str = "FreshRSS";
const PAGE: usize = 50;
const READ: &str = "user/-/state/com.google/read";
const STARRED: &str = "user/-/state/com.google/starred";
const ALL: &str = "user/-/state/com.google/reading-list";

/// API tokens and website cookies.
static TOKENS: Tokens = Tokens::new();
static COOKIES: Tokens = Tokens::new();

const STATUSES: [(&str, &str); 3] = [("unread", "Unread"), ("starred", "Starred"), ("all", "All")];
const PERIODS: [(&str, &str); 4] = [("all_time", "All Time"), ("today", "Today"), ("week", "Last 7 Days"), ("month", "Last 30 Days")];

struct Server {
    base: String,
    user: String,
    password: String,
    log: bool,
}

struct FreshRss {
    server: Result<Server, Fault>,
    command: String,
}

/// Which articles a list shows.
#[derive(Clone, Copy)]
struct Filter<'a> {
    stream: &'a str,
    status: &'a str,
    since: Option<i64>,
}

// ---------------------------------------------------------------- the server

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        Ok(Self {
            base: kit::base_address(text(&payload["preferences"], "baseUrl"), NAME)?,
            user: kit::required(payload, "username", "user name", NAME)?,
            password: kit::required(payload, "apiPassword", "API password", NAME)?,
            log: payload["preferences"]["debugLogging"] == true,
        })
    }

    fn account(&self) -> [&str; 3] {
        [&self.base, &self.user, &self.password]
    }

    /// The debug setting: what was asked and how it ended, never an address, name or password.
    fn note(&self, what: &str, result: &Result<Reply, Fault>) {
        if self.log {
            let status = match result {
                Ok(reply) => reply.status,
                Err(fault) => fault.status,
            };
            eprintln!("[FreshRSS] {what}: HTTP {status}");
        }
    }

    async fn token(&self) -> Result<String, Fault> {
        if let Some(token) = TOKENS.get(self.account()) {
            return Ok(token);
        }
        let fields = vec![("Email".to_owned(), self.user.clone()), ("Passwd".to_owned(), self.password.clone())];
        let request = Request::new(Method::POST, format!("{}/api/greader.php/accounts/ClientLogin", self.base)).allow_http().body(Body::Form(fields));
        let result = kit::call(request, NAME, &[&self.password]).await;
        self.note("sign in", &result);
        let reply = result.map_err(|mut fault| {
            match fault.status {
                401 | 403 => fault.message.push_str(" The API password is set in FreshRSS under Settings, Profile."),
                503 => fault.message.push_str(" Access through the API may be switched off in FreshRSS under Administration, Authentication."),
                _ => {}
            }
            fault
        })?;
        let body = reply.text();
        let token = body.lines().find_map(|line| line.trim().strip_prefix("Auth=")).map(str::trim).unwrap_or_default();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(kit::unreadable(NAME));
        }
        TOKENS.put(self.account(), Some(token.to_owned()));
        Ok(token.to_owned())
    }

    /// Signs in when needed, and once more when the token is no longer valid.
    async fn api(&self, what: &str, path: &str, form: Option<Vec<(String, String)>>) -> Result<Reply, Fault> {
        let mut retry = true;
        loop {
            let token = self.token().await?;
            let method = if form.is_some() { Method::POST } else { Method::GET };
            let request = Request::new(method, format!("{}/api/greader.php/reader/api/0/{path}", self.base))
                .allow_http()
                .limit(24 * 1024 * 1024)
                .header("Authorization", format!("GoogleLogin auth={token}"))
                .body(form.clone().map_or(Body::Empty, Body::Form));
            let result = kit::call(request, NAME, &[&self.password, &token]).await;
            self.note(what, &result);
            match result {
                Err(fault) if matches!(fault.status, 401 | 403) && std::mem::take(&mut retry) => TOKENS.put(self.account(), None),
                result => return result,
            }
        }
    }

    async fn api_json(&self, what: &str, path: &str, form: Option<Vec<(String, String)>>) -> Result<Value, Fault> {
        self.api(what, path, form).await?.json().map_err(|_| kit::unreadable(NAME))
    }

    /// One page of a stream and the mark where the next one starts.
    async fn stream(&self, filter: Filter<'_>, next: &str) -> Result<(Vec<Value>, Value), Fault> {
        let path: Vec<String> = filter.stream.split('/').map(kit::part).collect();
        // A label may contain a slash, which belongs to its name.
        let path = match filter.stream.strip_prefix("user/-/label/") {
            Some(label) => format!("user/-/label/{}", kit::part(label)),
            None => path.join("/"),
        };
        let mut path = format!("stream/contents/{path}?output=json&n={PAGE}");
        if !next.is_empty() {
            path.push_str(&format!("&c={}", kit::part(next)));
        }
        if filter.status == "unread" {
            path.push_str(&format!("&xt={READ}"));
        }
        if filter.status == "starred" && filter.stream != STARRED {
            path.push_str(&format!("&it={STARRED}"));
        }
        if let Some(since) = filter.since {
            path.push_str(&format!("&ot={since}"));
        }
        let reply = self.api_json("list articles", &path, None).await?;
        let rows = kit::listed(&reply, "items", NAME)?.iter().filter_map(article).collect();
        let next = match &reply["continuation"] {
            Value::String(mark) if !mark.is_empty() => json!(mark),
            Value::Number(mark) => json!(mark.to_string()),
            _ => json!(false),
        };
        Ok((rows, next))
    }

    /// Articles by id, with their content.
    async fn items(&self, ids: &[String]) -> Result<Vec<Value>, Fault> {
        let form = ids.iter().map(|id| ("i".to_owned(), id.clone())).collect();
        let reply = self.api_json("read articles", "stream/items/contents?output=json", Some(form)).await?;
        kit::listed(&reply, "items", NAME)
    }

    async fn tag(&self, id: &str, tag: &str, on: bool) -> Result<(), Fault> {
        let token = self.api("get a token", "token", None).await?.text().trim().to_owned();
        let form = [("i", id), (if on { "a" } else { "r" }, tag), ("T", &token)];
        let form = form.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect();
        self.api("change an article", "edit-tag", Some(form)).await.map(|_| ())
    }

    // ------------------------------------------------ searching through the website

    fn web(&self, method: Method, query: &str, cookies: &[(String, String)]) -> Request {
        let request = Request::new(method, format!("{}/i/?{query}", self.base)).allow_http();
        if cookies.is_empty() {
            return request;
        }
        let line: Vec<String> = cookies.iter().map(|(name, value)| format!("{name}={value}")).collect();
        request.header("Cookie", line.join("; "))
    }

    async fn web_sign_in(&self) -> Result<String, Fault> {
        if let Some(cookie) = COOKIES.get(self.account()) {
            return Ok(cookie);
        }
        let mut cookies = vec![];
        let result = kit::call(self.web(Method::GET, "c=auth&a=login", &cookies), NAME, &[]).await;
        self.note("open the sign-in page", &result);
        let reply = result?;
        collect_cookies(&reply, &mut cookies);
        let csrf = csrf(&reply.text()).ok_or_else(|| Fault::titled("Search Is Not Available", "The sign-in page of FreshRSS has no password form. Searching needs the form sign-in."))?;
        let mut fields = vec![("username".to_owned(), self.user.clone()), ("_csrf".to_owned(), csrf)];
        // Version 1.24 wants a proof of the password; the development version has no such step.
        let nonce = self.web(Method::GET, &format!("c=javascript&a=nonce&user={}", kit::part(&self.user)), &cookies).send().await;
        let nonce = nonce.ok().filter(Reply::ok).and_then(|reply| {
            collect_cookies(&reply, &mut cookies);
            reply.json().ok()
        });
        match nonce.filter(|n| !text(n, "salt1").is_empty() && !text(n, "nonce").is_empty()) {
            Some(nonce) => {
                let password = self.password.clone();
                let answer = kit::blocking(move || challenge(&password, text(&nonce, "salt1"), text(&nonce, "nonce"))).await?;
                fields.push(("challenge".to_owned(), answer));
            }
            None => fields.push(("passwordPlain".to_owned(), self.password.clone())),
        }
        let request = self.web(Method::POST, "c=auth&a=login", &cookies).body(Body::Form(fields));
        let refused = || {
            Fault::setup(
                NAME,
                "FreshRSS can only search on its website, and that sign-in was refused. Search works when your API password is the same as your normal password. Everything else works without it.",
            )
        };
        // A good sign-in answers with a redirect, which is not followed.
        let reply = request.send().await.map_err(|message| Fault::titled("Could Not Reach FreshRSS", message))?;
        if !(200..400).contains(&reply.status) {
            return Err(if reply.status >= 500 { kit::explain(&reply, NAME, &[&self.password]) } else { refused() });
        }
        collect_cookies(&reply, &mut cookies);
        if cookies.is_empty() {
            return Err(refused());
        }
        let cookie = cookies.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ");
        COOKIES.put(self.account(), Some(cookie.clone()));
        Ok(cookie)
    }

    /// The numbers of the articles that match, newest first.
    async fn search_page(&self, query: &str, offset: usize) -> Result<Vec<String>, Fault> {
        let mut retry = true;
        loop {
            let cookie = self.web_sign_in().await?;
            // state=3: read and unread, whatever the user's own view is set to.
            let address = format!("a=rss&state=3&search={}&nb={PAGE}&offset={offset}", kit::part(query));
            let request = self.web(Method::GET, &address, &[]).header("Cookie", cookie).limit(24 * 1024 * 1024).timeout(25);
            let result = kit::call(request, NAME, &[&self.password]).await;
            self.note("search", &result);
            let found = match result {
                Ok(reply) => rss_ids(&reply.text()),
                // Without a session the server refuses or sends the browser to the sign-in page.
                Err(fault) if matches!(fault.status, 300..=399 | 401 | 403) => None,
                Err(fault) => return Err(fault),
            };
            match found {
                Some(ids) => return Ok(ids),
                None if std::mem::take(&mut retry) => COOKIES.put(self.account(), None),
                None => return Err(Fault::setup(NAME, "FreshRSS did not let this account search on its website. Search works when your API password is the same as your normal password.")),
            }
        }
    }

    async fn search(&self, query: &str, filter: Filter<'_>, mut offset: usize) -> Result<(Vec<Value>, Value), Fault> {
        let mut rows = vec![];
        for _ in 0..4 {
            let ids = self.search_page(query, offset).await?;
            offset += ids.len();
            if !ids.is_empty() {
                let mut found: Vec<Value> = self.items(&ids).await?.iter().filter_map(article).collect();
                found.sort_by_key(|row| ids.iter().position(|id| Some(id.as_str()) == number(text(row, "id")).as_deref()));
                rows.extend(found.into_iter().filter(|row| matches_filter(row, filter)));
            }
            if ids.len() < PAGE {
                return Ok((rows, json!(false)));
            }
            if rows.len() >= PAGE / 2 {
                break;
            }
        }
        Ok((rows, json!(offset.to_string())))
    }
}

fn collect_cookies(reply: &Reply, cookies: &mut Vec<(String, String)>) {
    for line in reply.headers.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()) {
        let pair = line.split(';').next().unwrap_or_default();
        if let Some((name, value)) = pair.split_once('=').map(|(n, v)| (n.trim(), v.trim())).filter(|(n, _)| !n.is_empty()) {
            cookies.retain(|(known, _)| known != name);
            if value != "deleted" && !value.is_empty() {
                cookies.push((name.to_owned(), value.to_owned()));
            }
        }
    }
}

fn csrf(page: &str) -> Option<String> {
    let at = page.find("name=\"_csrf\"")?;
    let tag = &page[page[..at].rfind('<')?..];
    let tag = &tag[..xml::tag_end(tag)?];
    attribute(tag, "value").filter(|value| !value.is_empty())
}

/// What the FreshRSS sign-in page computes: bcrypt(nonce + bcrypt(password, salt)).
fn challenge(password: &str, salt: &str, nonce: &str) -> Result<String, String> {
    const FAILED: &str = "FreshRSS sent a sign-in question that could not be answered.";
    let alphabet = GeneralPurpose::new(&alphabet::BCRYPT, GeneralPurposeConfig::new().with_encode_padding(false).with_decode_allow_trailing_bits(true).with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone));
    let mut parts = salt.split('$').skip(1);
    let version = match parts.next() {
        Some("2a") => bcrypt::Version::TwoA,
        Some("2y") => bcrypt::Version::TwoY,
        Some("2b") => bcrypt::Version::TwoB,
        _ => return Err(FAILED.into()),
    };
    // Every step doubles the work; servers use 9 to 12.
    let cost: u32 = parts.next().and_then(|c| c.parse().ok()).filter(|c| (4..=15).contains(c)).ok_or(FAILED)?;
    let raw = parts.next().and_then(|s| s.get(..22)).and_then(|s| alphabet.decode(s).ok()).ok_or(FAILED)?;
    let raw: [u8; 16] = raw.try_into().map_err(|_| FAILED)?;
    let first = bcrypt::hash_with_salt(password, cost, raw).map_err(|_| FAILED)?.format_for_version(version);
    let mut fresh = [0; 16];
    getrandom::fill(&mut fresh).map_err(|_| FAILED)?;
    let answer = bcrypt::hash_with_salt(format!("{nonce}{first}"), 4, fresh).map_err(|_| FAILED)?;
    Ok(answer.format_for_version(bcrypt::Version::TwoA))
}

/// The article numbers in a feed, or `None` if this is not a feed.
fn rss_ids(document: &str) -> Option<Vec<String>> {
    let root = xml::parse(document)?;
    let mut items = vec![];
    root.child("rss")?.all("item", &mut items);
    Some(items.iter().filter_map(|item| number(item.value("guid"))).collect())
}

/// An article id as a plain number: the feed writes it that way, the API in hexadecimal.
fn number(id: &str) -> Option<String> {
    let id = id.trim();
    match id.strip_prefix("tag:google.com,2005:reader/item/") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => id.parse().ok(),
    }
    .map(|n| n.to_string())
}

// ---------------------------------------------------------------- articles

fn article(raw: &Value) -> Option<Value> {
    let id = text(raw, "id");
    let has = |tag: &str| kit::array(&raw["categories"]).iter().filter_map(Value::as_str).any(|c| c.ends_with(tag));
    let labels: Vec<&str> = kit::array(&raw["categories"]).iter().filter_map(Value::as_str).filter(|c| c.contains("/label/")).collect();
    let title = ui::clean_line(&text(raw, "title").replace('\u{fffc}', ""), 500);
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "title": if title.is_empty() { "Untitled".into() } else { title }, "time": raw["published"].as_i64().unwrap_or(0),
            "author": ui::clean_line(text(raw, "author"), 200), "url": text(&raw["alternate"][0], "href"),
            "stream": text(&raw["origin"], "streamId"), "source": ui::clean_line(&entities(text(&raw["origin"], "title")), 200),
            "labels": labels, "read": has("/state/com.google/read"), "starred": has("/state/com.google/starred"),
        })
    })
}

/// The website searches everything, so the filter of the list is applied here.
fn matches_filter(row: &Value, filter: Filter<'_>) -> bool {
    let status = match filter.status {
        "unread" => row["read"] != true,
        "starred" => row["starred"] == true,
        _ => true,
    };
    let stream = match filter.stream {
        ALL => true,
        STARRED => row["starred"] == true,
        label if label.starts_with("user/") => {
            let name = label.rsplit_once("/label/").map(|(_, name)| name).unwrap_or_default();
            kit::array(&row["labels"]).iter().filter_map(Value::as_str).any(|l| l.rsplit_once("/label/").is_some_and(|(_, known)| known == name))
        }
        feed => text(row, "stream") == feed,
    };
    status && stream && filter.since.is_none_or(|since| row["time"].as_i64().unwrap_or(0) >= since)
}

fn since(period: &str, now: chrono::DateTime<chrono::Local>) -> Option<i64> {
    match period {
        "today" => now.date_naive().and_hms_opt(0, 0, 0)?.and_local_timezone(chrono::Local).earliest().map(|t| t.timestamp()),
        "week" => Some(now.timestamp() - 7 * 86400),
        "month" => Some(now.timestamp() - 30 * 86400),
        _ => None,
    }
}

/// "5m", "3h" or a date
fn ago(time: i64, now: i64) -> String {
    match now.saturating_sub(time) {
        _ if time <= 0 => String::new(),
        ..60 => "now".into(),
        seconds @ 60..3600 => format!("{}m", seconds / 60),
        seconds @ 3600..86400 => format!("{}h", seconds / 3600),
        _ => chrono::DateTime::from_timestamp(time, 0).map(|t| t.with_timezone(&chrono::Local).format("%b %-d").to_string()).unwrap_or_default(),
    }
}

// ---------------------------------------------------------------- article text as Markdown

fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    while let Some(at) = rest.find('=') {
        let key = rest[..at].trim_end().rsplit(|c: char| c.is_whitespace() || matches!(c, '"' | '\'')).next().unwrap_or_default();
        let value = rest[at + 1..].trim_start();
        let (value, after) = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].split_once(quote).unwrap_or((&value[1..], "")),
            _ => value.split_at(value.find(char::is_whitespace).unwrap_or(value.len())),
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(entities(value));
        }
        rest = after;
    }
    None
}

fn link_target(raw: &str) -> Option<String> {
    safe_link(raw).map(|url| url.replace('(', "%28").replace(')', "%29").replace(' ', "%20"))
}

/// One open element: its name, its link and the Markdown inside it so far.
struct Part {
    name: String,
    link: Option<String>,
    body: String,
}

/// Bold, links, lists, headings, quotes, code and pictures of an HTML article.
fn markdown(html: &str) -> String {
    let mut open = vec![Part { name: String::new(), link: None, body: String::new() }];
    let mut rest = html;
    while !rest.is_empty() {
        let start = rest.find('<').unwrap_or(rest.len());
        write_text(&mut open, &rest[..start]);
        rest = &rest[start..];
        if rest.is_empty() {
            break;
        }
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let is_tag = rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
        let Some(end) = xml::tag_end(rest).filter(|_| is_tag) else {
            write_text(&mut open, "<");
            rest = &rest[1..];
            continue;
        };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default().to_ascii_lowercase();
        match name.as_str() {
            "script" | "style" | "noscript" | "iframe" | "svg" if !closing && !tag.ends_with('/') => {
                let end = format!("</{name}");
                rest = find_ignoring_case(rest, &end).map_or("", |at| &rest[at..]);
            }
            "br" => write_raw(&mut open, "  \n"),
            "hr" => write_raw(&mut open, "\n\n---\n\n"),
            "img" => {
                if let Some(source) = attribute(tag, "src").as_deref().and_then(link_target).filter(|s| s.starts_with("https://")) {
                    let about = ui::escape_markdown(&ui::clean_line(&attribute(tag, "alt").unwrap_or_default(), 200));
                    write_raw(&mut open, &format!("![{about}]({source})"));
                }
            }
            "td" | "th" => write_raw(&mut open, " "),
            "a" | "b" | "strong" | "i" | "em" | "code" | "pre" | "li" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if closing {
                    if let Some(at) = open.iter().rposition(|part| part.name == name) {
                        while open.len() > at.max(1) {
                            close(&mut open);
                        }
                    }
                } else if open.len() < 100 && !tag.ends_with('/') {
                    let link = attribute(tag, "href").as_deref().and_then(link_target).filter(|_| name == "a");
                    open.push(Part { name, link, body: String::new() });
                }
            }
            "p" | "div" | "ul" | "ol" | "table" | "tr" | "section" | "article" | "figure" | "figcaption" | "header" | "footer" => write_raw(&mut open, "\n\n"),
            _ => {}
        }
    }
    while open.len() > 1 {
        close(&mut open);
    }
    let mut out = String::new();
    let mut empty = 0;
    for line in open.remove(0).body.lines() {
        empty = if line.trim().is_empty() { empty + 1 } else { 0 };
        if empty < 2 {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_owned()
}

fn find_ignoring_case(text: &str, needle: &str) -> Option<usize> {
    text.as_bytes().windows(needle.len()).position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

fn write_raw(open: &mut [Part], markdown: &str) {
    if let Some(part) = open.last_mut() {
        part.body.push_str(markdown);
    }
}

fn write_text(open: &mut [Part], raw: &str) {
    let exact = open.iter().any(|part| part.name == "pre");
    let code = exact || open.iter().any(|part| part.name == "code");
    let decoded = entities(raw).replace('\u{fffc}', "");
    let Some(part) = open.last_mut() else { return };
    if exact {
        part.body.push_str(&decoded);
        return;
    }
    let mut line = String::new();
    for c in decoded.chars() {
        if !c.is_whitespace() {
            line.push(c);
        } else if !line.ends_with(' ') {
            line.push(' ');
        }
    }
    let fresh = part.body.is_empty() || part.body.ends_with(char::is_whitespace);
    let line = if fresh { line.trim_start() } else { &line };
    part.body.push_str(&if code { line.to_owned() } else { ui::escape_markdown(line) });
}

/// Puts the innermost element into the one around it.
fn close(open: &mut Vec<Part>) {
    let (Some(part), Some(outer)) = (open.pop(), open.last_mut()) else { return };
    let inner = part.body.trim();
    if inner.is_empty() {
        return;
    }
    let one_block = !inner.contains("\n\n");
    let done = match part.name.as_str() {
        "a" => match part.link.filter(|_| one_block) {
            Some(link) => format!("[{inner}]({link})"),
            None => inner.to_owned(),
        },
        "b" | "strong" if one_block => format!("**{inner}**"),
        "i" | "em" if one_block => format!("*{inner}*"),
        "code" if !inner.contains('`') && one_block && !open_pre(&part.body) => format!("`{inner}`"),
        "pre" => {
            let longest = inner.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(longest.max(2) + 1);
            format!("\n\n{fence}\n{inner}\n{fence}\n\n")
        }
        "li" => format!("\n- {}\n", inner.replace("\n\n", "\n").replace('\n', "\n  ")),
        "blockquote" => format!("\n\n> {}\n\n", inner.replace('\n', "\n> ")),
        name if name.starts_with('h') => format!("\n\n## {}\n\n", inner.replace('\n', " ")),
        _ => inner.to_owned(),
    };
    // Spaces at the edges belong outside of the markers.
    let edge = |has: bool| if has { " " } else { "" };
    if !outer.body.is_empty() && !outer.body.ends_with(char::is_whitespace) {
        outer.body.push_str(edge(part.body.starts_with(' ')));
    }
    outer.body.push_str(&done);
    outer.body.push_str(edge(part.body.ends_with(' ')));
}

/// Code in several lines is not inline code.
fn open_pre(body: &str) -> bool {
    body.trim().contains('\n')
}

// ---------------------------------------------------------------- the screens

impl FreshRss {
    fn server(&self) -> Result<&Server, Fault> {
        self.server.as_ref().map_err(Clone::clone)
    }

    async fn load_list(&self, server: &Server, screen: &mut Value) -> Result<(), Fault> {
        let chosen = text(screen, "filter").to_owned();
        let (status, period) = chosen.split_once(":::").unwrap_or(("unread", "all_time"));
        let own = text(screen, "stream").to_owned();
        let stream = match (own.as_str(), status) {
            ("", "starred") => STARRED,
            ("", _) => ALL,
            (own, _) => own,
        };
        let filter = Filter { stream, status, since: since(period, chrono::Local::now()) };
        let query = text(screen, "query").trim().to_owned();
        let next = if screen["appending"] == true { text(screen, "more").to_owned() } else { String::new() };
        let (rows, more) = if query.is_empty() {
            server.stream(filter, &next).await?
        } else {
            server.search(&query, filter, next.parse().unwrap_or(0)).await?
        };
        screen["more"] = more;
        if screen["appending"] != true {
            // Only a number for the title, so the list is shown without it if this fails.
            let counts = if query.is_empty() && chosen == "unread:::all_time" {
                server.api_json("count unread", "unread-count?output=json", None).await.ok()
            } else {
                None
            };
            screen["unread"] = counts.map(|c| unread(&c, stream)).unwrap_or_default().into();
        }
        kit::collect(screen, rows);
        Ok(())
    }

    async fn load_article(&self, server: &Server, screen: &mut Value) -> Result<(), Fault> {
        if screen["random"] == true && screen["keep"] != true {
            let (rows, _) = server.stream(Filter { stream: ALL, status: "unread", since: None }, "").await?;
            let last = text(screen, "id").to_owned();
            let others: Vec<&Value> = rows.iter().filter(|row| rows.len() == 1 || text(row, "id") != last).collect();
            let mut dice = [0; 8];
            getrandom::fill(&mut dice).map_err(|_| "No random number could be made.")?;
            let pick = usize::from_le_bytes(dice) % others.len().max(1);
            let row = others.get(pick).ok_or_else(|| Fault::titled("No Unread Articles", "You have read everything."))?;
            screen["id"] = row["id"].clone();
        }
        let id = text(screen, "id").to_owned();
        let raw = server.items(std::slice::from_ref(&id)).await?;
        let raw = raw.first().ok_or_else(|| Fault::titled("Article Not Found", "FreshRSS no longer has this article."))?;
        let mut row = article(raw).ok_or_else(|| kit::unreadable(NAME))?;
        let html = [&raw["content"]["content"], &raw["summary"]["content"]].iter().find_map(|v| v.as_str()).unwrap_or_default();
        let html = ui::bounded(html, 600_000);
        screen["body"] = json!(ui::bounded(&markdown(&html), 300_000));
        screen["warning"] = Value::Null;
        // Opening an article reads it, except after "Mark as Unread".
        if row["read"] != true && screen["keep"] != true {
            match server.tag(&id, READ, true).await {
                Ok(()) => row["read"] = json!(true),
                Err(fault) => screen["warning"] = json!(format!("The article could not be marked as read. {}", fault.message)),
            }
        }
        screen["row"] = row;
        screen["keep"] = json!(true);
        Ok(())
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let now = chrono::Utc::now().timestamp();
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let (read, starred) = (row["read"] == true, row["starred"] == true);
                let mut ids = vec![view.action("Read Article", "push", json!({"view": "article", "id": row["id"]}))];
                ids.push(kit::button(view, if read { "Mark as Unread" } else { "Mark as Read" }, "read", json!({"id": row["id"], "on": !read}), "e"));
                ids.push(kit::button(view, if starred { "Remove Star" } else { "Star" }, "starred", json!({"id": row["id"], "on": !starred}), "s"));
                if !text(row, "url").is_empty() {
                    ids.push(kit::button(view, "Open in Browser", "open", row["url"].clone(), "o"));
                }
                ids.push(kit::refresh(view));
                Row {
                    id: text(row, "id"),
                    title: &kit::clip(text(row, "title"), 120),
                    icon: kit::icon("Circle", if read { "SecondaryText" } else { "Blue" }),
                    accessories: vec![
                        kit::note(if starred { "\u{2605}" } else { "" }),
                        kit::note(kit::clip(text(row, "source"), 24)),
                        kit::note(ago(row["time"].as_i64().unwrap_or(0), now)),
                    ],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            let (title, message) = if text(screen, "query").trim().is_empty() {
                ("No Articles", "There is nothing for this filter right now.")
            } else {
                ("Nothing Found", "No article matches this search and filter.")
            };
            rows.push(kit::nothing(title, message, &[refresh]));
        }
        let options: Vec<(String, String)> = STATUSES
            .iter()
            .filter(|(status, _)| screen["status"].is_null() || screen["status"] == *status)
            .flat_map(|(status, name)| PERIODS.iter().map(move |(period, time)| (*period, format!("{status}:::{period}"), format!("{name}, {time}"))))
            .filter(|(period, _, _)| screen["period"].is_null() || screen["period"] == *period)
            .map(|(_, value, title)| (value, title))
            .collect();
        let options: Vec<(&str, &str)> = options.iter().map(|(value, title)| (value.as_str(), title.as_str())).collect();
        let mut props = kit::server_search("Search articles");
        props["searchBarAccessory"] = kit::choice(view, "Filter", "filter", text(screen, "filter"), true, &options);
        let name = match text(screen, "name") {
            "" => "Articles",
            name => name,
        };
        let title = screen["unread"].as_u64().filter(|n| *n > 0).map_or_else(|| name.to_owned(), |n| format!("{name}, {n} unread"));
        Page::new(title, kit::paged(kit::list(rows, props), screen))
    }

    fn draw_article(&self, screen: &Value, view: &mut View) -> Page {
        let row = &screen["row"];
        let (read, starred, url) = (row["read"] == true, row["starred"] == true, text(row, "url"));
        let mut ids = vec![];
        if screen["random"] == true {
            ids.push(view.action("Try Another", "another", Value::Null));
            ids.push(view.action("Mark as Read and Try Another", "read-another", Value::Null));
        }
        if !url.is_empty() {
            ids.push(kit::button(view, "Open in Browser", "open", url, "o"));
            ids.push(kit::copy(view, "Copy URL", url, "URL copied"));
        }
        ids.push(kit::button(view, if read { "Mark as Unread" } else { "Mark as Read" }, "read", json!({"id": row["id"], "on": !read}), "e"));
        ids.push(kit::button(view, if starred { "Remove Star" } else { "Star" }, "starred", json!({"id": row["id"], "on": !starred}), "s"));
        ids.push(kit::refresh(view));
        let title = text(row, "title");
        let body = match text(screen, "body") {
            "" => "This article has no text in the feed. Open it in the browser.",
            body => body,
        };
        let warning = screen["warning"].as_str().map(|w| format!("> {}\n\n", ui::escape_markdown(w))).unwrap_or_default();
        let rows = [
            ("Source", text(row, "source").to_owned()),
            ("Author", text(row, "author").to_owned()),
            ("Published", row["time"].as_i64().filter(|t| *t > 0).map(kit::from_unix).unwrap_or_default()),
            ("Status", if read { "Read" } else { "Unread" }.to_owned()),
            ("Starred", if starred { "Yes" } else { "No" }.to_owned()),
            ("URL", url.to_owned()),
        ];
        Page::new(title, kit::detail(&format!("{warning}# {}\n\n{body}", ui::escape_markdown(title)), &rows, ids))
    }

    fn draw_feeds(&self, screen: &Value, view: &mut View) -> Page {
        let web = self.server.as_ref().map(|s| s.base.clone()).unwrap_or_default();
        let list = |row: &Value| json!({"view": "list", "server": true, "stream": row["id"], "name": row["name"], "filter": "unread:::all_time"});
        let groups: Vec<Value> = kit::array(&screen["groups"])
            .iter()
            .map(|row| {
                let ids = vec![view.action("Browse Group", "push", list(row)), kit::button(view, "Open FreshRSS", "open", web.as_str(), "o"), kit::refresh(view)];
                Row {
                    id: text(row, "id"),
                    title: text(row, "name"),
                    icon: kit::icon("Folder", "SecondaryText"),
                    accessories: vec![kit::note(kit::count(row["feeds"].as_u64().unwrap_or(0), "feed")), kit::note(format!("{} unread", row["unread"].as_u64().unwrap_or(0)))],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let feeds: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let mut ids = vec![view.action("Browse Articles", "push", list(row))];
                for group in kit::array(&row["groups"]) {
                    ids.push(view.action(&format!("Browse Group {}", text(group, "name")), "push", list(group)));
                }
                if !text(row, "url").is_empty() {
                    ids.push(view.action("Open Website", "open", row["url"].clone()));
                }
                ids.push(kit::button(view, "Open FreshRSS", "open", web.as_str(), "o"));
                ids.push(kit::refresh(view));
                let host = url::Url::parse(text(row, "url")).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
                Row {
                    id: text(row, "id"),
                    title: text(row, "name"),
                    subtitle: text(&row["groups"][0], "name"),
                    icon: kit::icon("Document", "SecondaryText"),
                    accessories: vec![kit::note(host), kit::note(format!("{} unread", row["unread"].as_u64().unwrap_or(0)))],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let mut children = vec![];
        for (title, rows) in [("Groups", groups), ("Feeds", feeds)] {
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        if children.is_empty() {
            let refresh = kit::refresh(view);
            children.push(kit::nothing("No Feeds", "Subscribe to a feed in FreshRSS and it appears here.", &[refresh]));
        }
        Page::new("Feeds", kit::list(children, json!({"searchBarPlaceholder": "Search feeds"})))
    }
}

fn unread(counts: &Value, stream: &str) -> u64 {
    let entry = kit::array(&counts["unreadcounts"]).iter().find(|c| c["id"] == stream);
    entry.and_then(|c| c["count"].as_u64().or_else(|| c["count"].as_str()?.parse().ok())).unwrap_or(0)
}

/// Feeds and groups, both by name.
fn feeds(subscriptions: &[Value], counts: &Value) -> (Vec<Value>, Vec<Value>) {
    let mut groups: Vec<Value> = vec![];
    let mut feeds: Vec<Value> = vec![];
    for raw in subscriptions.iter().filter(|raw| !text(raw, "id").is_empty()) {
        let own: Vec<Value> = kit::array(&raw["categories"])
            .iter()
            .filter(|c| !text(c, "id").is_empty())
            .map(|c| json!({"id": c["id"], "name": ui::clean_line(&entities(text(c, "label")), 200)}))
            .collect();
        for group in &own {
            match groups.iter_mut().find(|known| known["id"] == group["id"]) {
                Some(known) => known["feeds"] = json!(known["feeds"].as_u64().unwrap_or(0) + 1),
                None => groups.push(json!({"id": group["id"], "name": group["name"], "feeds": 1, "unread": unread(counts, text(group, "id"))})),
            }
        }
        feeds.push(json!({
            "id": raw["id"], "name": ui::clean_line(&entities(text(raw, "title")), 300), "url": text(raw, "htmlUrl"),
            "groups": own, "unread": unread(counts, text(raw, "id")),
        }));
    }
    for rows in [&mut feeds, &mut groups] {
        rows.sort_by_key(|row| text(row, "name").to_lowercase());
    }
    (feeds, groups)
}

impl App for FreshRss {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "today" => json!({"view": "list", "server": true, "name": "Today", "filter": "unread:::today", "period": "today"}),
            "starred" => json!({"view": "list", "server": true, "name": "Starred", "filter": "starred:::all_time", "status": "starred"}),
            "random" => json!({"view": "article", "random": true}),
            "feeds" => json!({"view": "feeds"}),
            _ => json!({"view": "list", "server": true, "name": "", "filter": "unread:::all_time"}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        match text(screen, "view") {
            "article" => self.load_article(server, screen).await,
            "feeds" => {
                let reply = server.api_json("list feeds", "subscription/list?output=json", None).await?;
                let subscriptions = kit::listed(&reply, "subscriptions", NAME)?;
                let counts = server.api_json("count unread", "unread-count?output=json", None).await.unwrap_or_default();
                let (rows, groups) = feeds(&subscriptions, &counts);
                screen["rows"] = json!(rows);
                screen["groups"] = json!(groups);
                Ok(())
            }
            _ => self.load_list(server, screen).await,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "article" => self.draw_article(screen, view),
            "feeds" => self.draw_feeds(screen, view),
            _ => self.draw_list(screen, view),
        }
    }

    /// What was read or starred in the article shows in the list without asking again.
    fn merge(&self, left: &Value, below: &mut Value) {
        let row = &left["row"];
        for known in below["rows"].as_array_mut().into_iter().flatten().filter(|known| row["id"].is_string() && known["id"] == row["id"]) {
            known["read"] = row["read"].clone();
            known["starred"] = row["starred"].clone();
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let server = self.server()?;
        match verb {
            "read" | "starred" => {
                let on = data["on"] == true;
                server.tag(text(&data, "id"), if verb == "read" { READ } else { STARRED }, on).await?;
                if screen["row"]["id"] == data["id"] {
                    screen["row"][verb] = json!(on);
                    screen["warning"] = Value::Null;
                }
                for row in screen["rows"].as_array_mut().into_iter().flatten().filter(|row| row["id"] == data["id"]) {
                    row[verb] = json!(on);
                }
                let said = match (verb, on) {
                    ("read", true) => "Marked as Read",
                    ("read", false) => "Marked as Unread",
                    (_, true) => "Starred",
                    _ => "Star Removed",
                };
                Ok(After::Told(said.into(), String::new()))
            }
            "another" | "read-another" => {
                if verb == "read-another" && screen["row"]["read"] != true {
                    server.tag(text(&screen["row"], "id"), READ, true).await?;
                }
                screen["keep"] = json!(false);
                Ok(After::Reload)
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&FreshRss { server: Server::new(payload), command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_markdown() {
        for (html, expected) in [
            ("<p>One <b>two </b>three</p><p>Четыре &amp; five</p>", "One **two** three\n\nЧетыре \\& five"),
            ("<a href=\"https://e.example/a_(b)\">go <i>on</i></a>", "[go *on*](https://e.example/a_%28b%29)"),
            ("<a href='javascript:alert(1)'>x</a>", "x"),
            ("<ul><li>a</li><li>b</li></ul>", "- a\n\n- b"),
            ("<script>bad()</SCRIPT>ok<style>p{}</style>", "ok"),
            ("<h2>T</h2>a<br>b", "## T\n\na  \nb"),
            ("<pre>x &lt; 1\n  y</pre>", "```\nx < 1\n  y\n```"),
            ("<img src=\"http://e.example/a.png\"><img alt=\"A\" src=\"https://e.example/a.png\">", "![A](https://e.example/a.png)"),
            ("1 < 2 <b>x", "1 \\< 2 **x**"),
            ("</b></p>plain", "plain"),
            ("", ""),
        ] {
            assert_eq!(markdown(html), expected, "{html}");
        }
        markdown(&"<b>".repeat(50_000));
        markdown(&"<".repeat(5_000));
    }

    #[test]
    fn attributes_are_read_with_any_quotes() {
        assert_eq!(attribute("a class=x href='b&amp;c' id=\"d\"", "href").as_deref(), Some("b&c"));
        assert_eq!(attribute("img alt=\"src=1\" src=y", "src").as_deref(), Some("y"));
        assert_eq!(attribute("a", "href"), None);
        assert_eq!(csrf("<form><input type=\"hidden\" name=\"_csrf\" value=\"t0\" /></form>").as_deref(), Some("t0"));
        assert_eq!(csrf("<form></form>"), None);
    }

    #[test]
    fn both_forms_of_an_id_are_the_same_number() {
        assert_eq!(number("tag:google.com,2005:reader/item/000000000000000a").as_deref(), Some("10"));
        assert_eq!(number(" 10 ").as_deref(), Some("10"));
        assert_eq!(number("https://e.example"), None);
        let feed = "<rss version=\"2.0\"><channel><item><guid isPermaLink=\"false\">1700000000000001</guid></item><item><title>x</title></item></channel></rss>";
        assert_eq!(rss_ids(feed), Some(vec!["1700000000000001".into()]));
        assert_eq!(rss_ids("<html><body></body></html>"), None);
    }

    #[test]
    fn the_challenge_is_what_the_server_checks() {
        let salt = "$2a$04$abcdefghijklmnopqrstuu";
        let answer = challenge("пароль", salt, "0123456789abcdef").unwrap();
        // The server keeps the hash and checks the nonce followed by it.
        let raw = GeneralPurpose::new(&alphabet::BCRYPT, GeneralPurposeConfig::new().with_encode_padding(false).with_decode_allow_trailing_bits(true).with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone))
            .decode("abcdefghijklmnopqrstuu")
            .unwrap();
        let stored = bcrypt::hash_with_salt("пароль", 4, raw.try_into().unwrap()).unwrap().format_for_version(bcrypt::Version::TwoA);
        assert!(stored.starts_with(salt));
        assert!(bcrypt::verify(format!("0123456789abcdef{stored}"), &answer).unwrap());
        for bad in ["", "$2a$04$short", "$2a$31$abcdefghijklmnopqrstuu", "$1$x", "$2a$04$жжжжжжжжжжжж"] {
            assert!(challenge("p", bad, "n").is_err(), "{bad}");
        }
    }

    #[test]
    fn search_results_respect_the_filter() {
        let row = article(&json!({
            "id": "i", "title": "T\u{fffc}", "published": 100, "origin": {"streamId": "feed/1", "title": "S &amp; T"},
            "categories": ["user/-/state/com.google/read", "user/-/label/Новости"],
        }))
        .unwrap();
        assert_eq!((text(&row, "title"), text(&row, "source")), ("T", "S & T"));
        let check = |stream, status, since| matches_filter(&row, Filter { stream, status, since });
        assert!(check(ALL, "all", None) && check("feed/1", "all", Some(100)) && check("user/-/label/Новости", "all", None));
        assert!(!check(ALL, "unread", None) && !check(STARRED, "all", None) && !check("feed/2", "all", None) && !check(ALL, "all", Some(101)));
        assert!(!check("user/-/label/Нов", "all", None));
    }

    #[test]
    fn feeds_are_grouped_and_sorted() {
        let raw = json!([
            {"id": "feed/2", "title": "beta", "categories": [{"id": "user/-/label/N", "label": "N"}]},
            {"id": "feed/1", "title": "Alpha", "categories": [{"id": "user/-/label/N", "label": "N"}]}, {"title": "no id"},
        ]);
        let (rows, groups) = feeds(kit::array(&raw), &json!({"unreadcounts": [{"id": "user/-/label/N", "count": 7}, {"id": "feed/1", "count": "3"}]}));
        assert_eq!(rows.iter().map(|r| text(r, "name")).collect::<Vec<_>>(), ["Alpha", "beta"]);
        assert_eq!((rows[0]["unread"].as_u64(), groups[0]["feeds"].as_u64(), groups[0]["unread"].as_u64()), (Some(3), Some(2), Some(7)));
    }

    #[test]
    fn age_is_short() {
        assert_eq!((ago(970, 1000), ago(100, 1000), ago(1000, 10_000), ago(2000, 1000), ago(0, 1000)), ("now".into(), "15m".into(), "2h".into(), "now".into(), String::new()));
        assert_eq!(since("all_time", chrono::Local::now()), None);
        assert!(since("today", chrono::Local::now()).is_some_and(|t| t <= chrono::Utc::now().timestamp()));
    }
}
