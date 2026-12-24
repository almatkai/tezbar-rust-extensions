//! Loads a web page as Markdown or as HTML, and the transcript of a YouTube video.
use crate::{
    html::{self, Converter},
    kit,
    task::Fault,
};
use serde_json::{json, Value};
use tezbar_port_kit::{
    ui,
    web::{self, Reply, Request},
};
use url::Url;

const MAX_PAGE: usize = 6 * 1024 * 1024;
const MAX_TEXT: usize = 1_000_000;

#[derive(Debug, Default)]
pub struct Loaded {
    pub title: String,
    pub text: String,
    /// The end was left out.
    pub cut: bool,
}

/// The address in a form, with or without `https://`.
pub fn address(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    let full = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
    let known = web::safe_link(&full).filter(|url| Url::parse(url).is_ok_and(|u| u.host_str().is_some_and(|h| h.contains('.') || h == "localhost")));
    known.ok_or_else(|| "Enter the address of a web page, such as example.com".into())
}

pub async fn load(address: &str, raw: bool) -> Result<Loaded, Fault> {
    let url = web::safe_link(address).ok_or("The current tab does not show a web page.")?;
    let request = Request::get(&url).follow().allow_http().limit(MAX_PAGE).timeout(30);
    let reply = request.header("Accept", "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.5").send().await?;
    match reply.status {
        200..=299 => {}
        401 | 403 => return Err("The website did not let Tezbar read this page. Tezbar loads pages without your browser's sign-in.".into()),
        404 | 410 => return Err("The website says this page does not exist.".into()),
        429 => return Err("The website is limiting requests. Wait a moment and try again.".into()),
        status => return Err(format!("The website could not deliver this page (HTTP {status}).").into()),
    }
    let kind = reply.header("content-type").unwrap_or("text/html").to_ascii_lowercase();
    let text = decoded(&reply, &kind);
    let markup = kind.contains("html") || kind.contains("xml");
    if !markup && !kind.starts_with("text/") && !kind.contains("json") {
        return Err(format!("This address holds a file ({}), not a web page.", ui::clean_line(&kind, 80)).into());
    }
    let base = Url::parse(&url).ok();
    let host = base.as_ref().and_then(Url::host_str).unwrap_or_default().to_owned();
    // Reading a large page takes a moment.
    let work = tokio::task::spawn_blocking(move || {
        let title = Some(title(&text)).filter(|t| markup && !t.is_empty()).unwrap_or(host);
        let text = if raw || !markup { text } else { markdown(&text, base.as_ref()) };
        Loaded { title, cut: text.len() > MAX_TEXT, text: kit::clip(text.trim(), MAX_TEXT) }
    });
    let page = work.await.map_err(|_| "This page could not be read.")?;
    if page.text.is_empty() {
        return Err("This page has no text of its own. Some pages fill themselves only inside a browser.".into());
    }
    Ok(page)
}

/// Older pages are not in UTF-8 and say so in the header or at their start.
fn decoded(reply: &Reply, kind: &str) -> String {
    let start = String::from_utf8_lossy(&reply.body[..reply.body.len().min(2048)]).to_ascii_lowercase();
    let label = [kind, start.as_str()].into_iter().find_map(|text| {
        let rest = text.split_once("charset=")?.1.trim_start_matches(['"', '\'', ' ']);
        rest.split(['"', '\'', ';', ' ', '>', '/']).next().filter(|l| !l.is_empty()).map(str::to_owned)
    });
    let encoding = label.and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes())).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(&reply.body).0.into_owned()
}

fn title(page: &str) -> String {
    let lower = page.to_ascii_lowercase();
    let inner = lower.find("<title").and_then(|at| {
        let start = at + lower[at..].find('>')? + 1;
        page.get(start..start + lower[start..].find("</title")?)
    });
    ui::clean_line(&html::decode(inner.unwrap_or_default()), 300)
}

/// The main part of a page. Menus and footers stay out when the page marks its content.
fn markdown(page: &str, base: Option<&Url>) -> String {
    let root = html::parse(page);
    let converter = Converter { base, images: false };
    let named = |name: &'static str| root.find(&move |e| e.name == name);
    let main = root.find(&|e| e.attribute("role") == "main");
    let parts = [named("main"), main, named("article")];
    let body = named("body").unwrap_or(&root);
    let part = parts.into_iter().flatten().find(|e| e.text().trim().len() >= 200).unwrap_or(body);
    converter.page(part)
}

// ---- YouTube

/// The id in the address of a video.
pub fn video_id(address: &str) -> Result<String, String> {
    let find = || {
        let url = Url::parse(address).ok()?;
        let host = url.host_str()?.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.").to_owned();
        let mut path = url.path_segments()?;
        let id = match (host.as_str(), path.next()?) {
            ("youtu.be", id) => id.to_owned(),
            ("youtube.com" | "youtube-nocookie.com", "watch") => url.query_pairs().find(|(name, _)| name == "v")?.1.into_owned(),
            ("youtube.com" | "youtube-nocookie.com", "shorts" | "live" | "embed" | "v") => path.next()?.to_owned(),
            _ => return None,
        };
        (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))).then_some(id)
    };
    find().ok_or_else(|| "Open a YouTube video first, or enter its address".into())
}

/// What is said in a video. YouTube gives captions to its own Android app without a key; the
/// captions of the web player come back empty outside a browser (checked in December 2026).
pub async fn transcript(address: &str) -> Result<Loaded, Fault> {
    let id = video_id(address)?;
    let client = json!({"clientName": "ANDROID", "clientVersion": "20.10.38", "androidSdkVersion": 30, "hl": "en"});
    let ask = json!({"context": {"client": client}, "videoId": id});
    let player = Request::post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", ask).send().await?;
    if player.status == 429 {
        return Err("YouTube is limiting requests. Wait a moment and try again.".into());
    }
    if !player.ok() {
        return Err(format!("YouTube did not describe this video (HTTP {}).", player.status).into());
    }
    let player = player.json().map_err(|_| "YouTube sent an answer Tezbar could not read.")?;
    let status = &player["playabilityStatus"];
    let tracks = kit::list(&player["captions"]["playerCaptionsTracklistRenderer"]["captionTracks"]);
    let Some(track) = track(tracks) else {
        let reason = ui::clean_line(ui::text(status, "reason"), 200);
        let playable = matches!(ui::text(status, "status"), "" | "OK");
        return Err(if playable || reason.is_empty() { "This video has no captions, so there is nothing to summarize.".into() } else { format!("YouTube does not play this video: {reason}").into() });
    };
    let link = captions(ui::text(track, "baseUrl"), &id).ok_or("YouTube sent an answer Tezbar could not read.")?;
    let events = Request::get(link).limit(MAX_PAGE).timeout(30).send().await?;
    if !events.ok() {
        return Err(format!("YouTube did not send the captions (HTTP {}). Try again.", events.status).into());
    }
    let text = spoken(&events.json().unwrap_or_default());
    if text.is_empty() {
        return Err("YouTube sent empty captions for this video. Try again later.".into());
    }
    let title = ui::clean_line(ui::text(&player["videoDetails"], "title"), 300);
    Ok(Loaded { title: if title.is_empty() { id } else { title }, cut: text.len() > MAX_TEXT, text: kit::clip(&text, MAX_TEXT) })
}

/// Captions a person wrote in the language of the video, then the automatic ones, then any.
fn track(tracks: &[Value]) -> Option<&Value> {
    let automatic = tracks.iter().find(|t| t["kind"] == "asr");
    let written = automatic.and_then(|a| tracks.iter().find(|t| t["kind"] != "asr" && t["languageCode"] == a["languageCode"]));
    written.or(automatic).or(tracks.first())
}

/// The address of the captions as JSON. Only an address of YouTube for this video is accepted.
fn captions(base: &str, id: &str) -> Option<String> {
    let mut url = Url::parse(base).ok()?;
    let own = url.scheme() == "https" && url.host_str() == Some("www.youtube.com") && url.path() == "/api/timedtext";
    let pairs: Vec<(String, String)> = url.query_pairs().filter(|(name, _)| name != "fmt").map(|(a, b)| (a.into_owned(), b.into_owned())).collect();
    if !own || !pairs.iter().any(|(name, value)| name == "v" && value == id) {
        return None;
    }
    url.query_pairs_mut().clear().extend_pairs(pairs).append_pair("fmt", "json3");
    Some(url.into())
}

fn spoken(body: &Value) -> String {
    let mut out = String::new();
    for event in kit::list(&body["events"]) {
        let line: String = kit::list(&event["segs"]).iter().map(|s| ui::text(s, "utf8")).collect();
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() {
            out.push_str(if out.is_empty() { "" } else { " " });
            out.push_str(&line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(kind: &str, body: &[u8]) -> (Reply, String) {
        (Reply { status: 200, headers: Default::default(), body: body.to_vec() }, kind.to_owned())
    }

    #[test]
    fn typed_addresses() {
        assert_eq!(address(" example.com/a ").as_deref(), Ok("https://example.com/a"));
        assert_eq!(address("http://localhost:3000").as_deref(), Ok("http://localhost:3000/"));
        for bad in ["", "hello", "file:///etc/x", "javascript:alert(1)", "https://a:b@example.com"] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn pages_become_their_main_text() {
        let long = "Слово ".repeat(60);
        let page = format!("<html><head><TITLE lang=en>A &amp; B\n</TITLE><script>evil()</script></head><body><nav>Menu</nav><main><h1>Head</h1><p>{long}</p></main></body></html>");
        assert_eq!(title(&page), "A & B");
        let text = markdown(&page, None);
        assert!(text.contains("# Head") && text.contains("Слово") && !text.contains("Menu") && !text.contains("evil"), "{text}");
        assert!(markdown("<p>Short</p>", None).contains("Short"));
        assert_eq!((title("<title>open"), title("İ<title>x</title>")), (String::new(), "x".into()));
    }

    #[test]
    fn older_encodings_are_read() {
        let cyrillic = [0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2];
        let (page, kind) = reply("text/html; charset=windows-1251", &cyrillic);
        assert_eq!(decoded(&page, &kind), "Привет");
        let marked = [b"<meta charset=\"windows-1251\">".as_slice(), &cyrillic].concat();
        let (page, kind) = reply("text/html", &marked);
        assert!(decoded(&page, &kind).ends_with("Привет"));
        let (page, kind) = reply("text/html; charset=nonsense", "Привет".as_bytes());
        assert_eq!(decoded(&page, &kind), "Привет");
    }

    #[test]
    fn videos_are_recognised() {
        for url in [
            "https://www.youtube.com/watch?t=3&v=abcDEF_-123",
            "https://youtu.be/abcDEF_-123?si=x",
            "https://m.youtube.com/shorts/abcDEF_-123",
            "https://music.youtube.com/watch?v=abcDEF_-123",
        ] {
            assert_eq!(video_id(url).as_deref(), Ok("abcDEF_-123"), "{url}");
        }
        for url in ["https://www.youtube.com/", "https://evil.example/watch?v=abcDEF_-123", "https://youtu.be/short", "x"] {
            assert!(video_id(url).is_err(), "{url}");
        }
    }

    #[test]
    fn captions_come_only_from_youtube() {
        let good = captions("https://www.youtube.com/api/timedtext?v=abc&fmt=srv3&lang=en&sig=a%2Cb", "abc").unwrap();
        assert!(good.ends_with("v=abc&lang=en&sig=a%2Cb&fmt=json3"), "{good}");
        for bad in ["https://evil.example/api/timedtext?v=abc", "https://www.youtube.com/other?v=abc", "https://www.youtube.com/api/timedtext?v=zzz", ""] {
            assert!(captions(bad, "abc").is_none(), "{bad}");
        }
        assert_eq!(spoken(&json!({"events": [{}, {"segs": [{"utf8": "Hi"}, {"utf8": " you"}]}, {"segs": [{"utf8": "\n"}]}, {"segs": [{"utf8": "Да"}]}]})), "Hi you Да");
        let tracks = [json!({"languageCode": "de"}), json!({"languageCode": "en", "kind": "asr"}), json!({"languageCode": "en", "n": 1})];
        assert_eq!(track(&tracks).unwrap()["n"], 1);
        assert_eq!(track(&tracks[..2]).unwrap()["kind"], "asr");
        assert!(track(&tracks[..1]).is_some() && track(&[]).is_none());
    }
}
