//! One answer of a chat completions service (Groq, Zhipu), taken in while it arrives.
use crate::{kit, task::Fault};
use reqwest::header::HeaderValue;
use serde_json::Value;
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const MAX_BODY: usize = 4 * 1024 * 1024;
const REDRAW: Duration = Duration::from_millis(220);

pub struct Service {
    pub name: &'static str,
    pub url: &'static str,
    /// Says in the service's own terms what is wrong, if it is more than the status tells.
    pub refusal: fn(u16, &Value) -> Option<Fault>,
}

/// What was told besides the text.
#[derive(Default)]
pub struct Told {
    pub usage: Value,
    /// The model stopped at a length limit.
    pub cut: bool,
}

type Sink<'a> = &'a (dyn Fn(&str) -> Result<(), Fault> + Sync);

/// Explains a refusal. Some come with the status 200 inside a stream.
fn refusal(service: &Service, status: u16, body: &Value, key: &str) -> Option<Fault> {
    if (200..300).contains(&status) && body["error"].is_null() {
        return None;
    }
    let name = service.name;
    let said = kit::said(body, key);
    Some(match status {
        _ if (service.refusal)(status, body).is_some() => (service.refusal)(status, body)?,
        401 => Fault::key(format!("{name} rejected the API key. Check it in the extension settings.")),
        413 => format!("This text is too long for the model or for your {name} plan. Use a shorter one.").into(),
        429 => format!("{name} is limiting your requests. Wait a moment and try again.").into(),
        500..=599 => format!("{name} is having problems (HTTP {status}). Try again later.").into(),
        _ if !said.is_empty() => format!("{name} refused the request: {said}").into(),
        _ => format!("{name} refused the request (HTTP {status}).").into(),
    })
}

/// Removes `<think>…</think>` from an answer, whatever the borders of its pieces are.
#[derive(Default)]
struct Thoughts {
    held: String,
    inside: bool,
    began: bool,
}

impl Thoughts {
    /// The part of the answer that is certain now.
    fn push(&mut self, piece: &str) -> String {
        self.held.push_str(piece);
        let mut out = String::new();
        loop {
            let tag = if self.inside { "</think>" } else { "<think>" };
            let found = self.held.find(tag);
            // Without the tag, only its possible beginning at the very end is kept back.
            let open = || (1..tag.len()).rev().find(|n| self.held.ends_with(&tag[..*n])).unwrap_or(0);
            let end = found.unwrap_or_else(|| self.held.len() - open());
            let before: String = self.held.drain(..end).collect();
            if !self.inside {
                out.push_str(&before);
            }
            if found.is_none() {
                return self.trimmed(out);
            }
            self.held.drain(..tag.len());
            self.inside = !self.inside;
        }
    }

    fn rest(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        if self.inside { String::new() } else { self.trimmed(held) }
    }

    /// Nothing empty comes before the first word.
    fn trimmed(&mut self, text: String) -> String {
        if self.began {
            return text;
        }
        let text = text.trim_start().to_owned();
        self.began = !text.is_empty();
        text
    }
}

/// The complete lines in a stream of bytes.
#[derive(Default)]
struct Lines(Vec<u8>);

impl Lines {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(bytes);
        let end = self.0.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let whole: Vec<u8> = self.0.drain(..end).collect();
        String::from_utf8_lossy(&whole).lines().map(str::to_owned).collect()
    }
}

struct Reader<'a> {
    service: &'a Service,
    key: &'a str,
    add: Sink<'a>,
    thoughts: Thoughts,
    told: Told,
    ended: bool,
}

impl Reader<'_> {
    /// Takes in one event of a stream, or a whole answer. `part` is `delta` or `message`.
    fn event(&mut self, event: &Value, part: &str) -> Result<(), Fault> {
        if let Some(fault) = refusal(self.service, 200, event, self.key) {
            return Err(fault);
        }
        // Groq tells the usage of a stream in its own field.
        for usage in [&event["usage"], &event["x_groq"]["usage"]] {
            if usage.is_object() {
                self.told.usage = usage.clone();
            }
        }
        let choice = &event["choices"][0];
        let text = self.thoughts.push(ui::text(&choice[part], "content"));
        if !text.is_empty() {
            (self.add)(&text)?;
        }
        match choice["finish_reason"].as_str() {
            None | Some("") => {}
            Some("length" | "model_context_window_exceeded") => (self.ended, self.told.cut) = (true, true),
            Some("sensitive" | "content_filter") => return Err(format!("{} withheld the answer because of its content rules.", self.service.name).into()),
            Some("network_error") => return Err(format!("{} broke off the answer. Try again.", self.service.name).into()),
            Some(_) => self.ended = true,
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Told, Fault> {
        let rest = self.thoughts.rest();
        if !rest.is_empty() {
            (self.add)(&rest)?;
        }
        match (self.ended, self.thoughts.began) {
            (false, _) => Err("The connection ended before the answer was complete.".into()),
            (true, false) if self.told.cut => Err("The model reached its length limit before it began to answer.".into()),
            (true, false) => Err("The model returned an empty answer. Try again.".into()),
            (true, true) => Ok(self.told),
        }
    }
}

/// Sends `body` and gives each new part of the answer to `add`, whether it is streamed or not.
pub async fn answer(ctx: &ExtensionContext, service: &Service, key: &str, body: &Value, add: Sink<'_>) -> Result<Told, Fault> {
    let name = service.name;
    let mut response = connect(service, key, body).await?;
    let status = response.status().as_u16();
    let mut reader = Reader { service, key, add, thoughts: Thoughts::default(), told: Told::default(), ended: false };
    let streamed = response.headers().get("content-type").and_then(|t| t.to_str().ok()).is_some_and(|t| t.contains("event-stream"));
    if status != 200 || !streamed {
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while the answer arrived.")? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_BODY {
                return Err(format!("{name} sent more than Tezbar accepts at once.").into());
            }
        }
        let reply: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        if let Some(fault) = refusal(service, status, &reply, key) {
            return Err(fault);
        }
        if !reply["choices"][0]["message"].is_object() {
            return Err(format!("{name} sent an answer Tezbar could not read.").into());
        }
        reader.event(&reply, "message")?;
        reader.ended = true;
        return reader.finish();
    }
    let mut lines = Lines::default();
    let (mut dirty, mut drawn) = (false, None::<Instant>);
    loop {
        let wait = drawn.map_or(Duration::ZERO, |at| REDRAW.saturating_sub(at.elapsed()));
        let chunk = tokio::select! {
            chunk = response.chunk() => chunk,
            _ = tokio::time::sleep(wait), if dirty => {
                (dirty, drawn) = (false, Some(Instant::now()));
                let _ = ctx.invalidate();
                continue;
            }
        };
        // The last line may lack its end.
        let (ready, over) = match chunk {
            Ok(Some(bytes)) => (lines.push(&bytes), false),
            Ok(None) | Err(_) => (lines.push(b"\n"), true),
        };
        if lines.0.len() > MAX_BODY {
            return Err(format!("{name} sent more than Tezbar accepts at once.").into());
        }
        // Lines that start with ":" only keep the connection open.
        for data in ready.iter().filter_map(|line| line.trim().strip_prefix("data:")).map(str::trim) {
            if data == "[DONE]" {
                reader.ended = true;
                continue;
            }
            // Half an event at a cut is reported by the missing end.
            let Ok(event) = serde_json::from_str::<Value>(data) else { continue };
            reader.event(&event, "delta")?;
            dirty = true;
        }
        if over {
            return reader.finish();
        }
    }
}

async fn connect(service: &Service, key: &str, body: &Value) -> Result<reqwest::Response, Fault> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // A redirect must never carry the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(120))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    let client = client.as_ref().ok_or("Could not start the HTTP client.")?;
    let mut header = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| Fault::key("The API key contains characters a key cannot have."))?;
    header.set_sensitive(true);
    client.post(address(service.url)).header("Authorization", header).json(body).send().await.map_err(|error| {
        if error.is_timeout() {
            format!("{} took too long to answer. Try again.", service.name).into()
        } else {
            format!("Could not reach {}. Check your connection.", service.name).into()
        }
    })
}

/// Tests only: the same rerouting as `web::Request`, which cannot stream.
#[cfg(feature = "fixture-network")]
fn address(url: &str) -> String {
    match std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        Ok(origin) if origin.starts_with("http://127.0.0.1:") => format!("{origin}/{}", url.trim_start_matches("https://")),
        _ => url.to_owned(),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: &str) -> &str {
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    const SERVICE: Service = Service { name: "Test", url: "https://test.example", refusal: |_, _| None };

    fn read(events: &[Value]) -> (String, Result<bool, String>) {
        let text = Mutex::new(String::new());
        let add = |new: &str| {
            text.lock().unwrap().push_str(new);
            Ok(())
        };
        let mut reader = Reader { service: &SERVICE, key: "k-1", add: &add, thoughts: Thoughts::default(), told: Told::default(), ended: false };
        let failed = events.iter().find_map(|event| reader.event(event, "delta").err());
        let result = match failed {
            Some(fault) => Err(fault.text),
            None => reader.finish().map(|told| told.cut).map_err(|fault| fault.text),
        };
        let text = text.lock().unwrap().clone();
        (text, result)
    }

    fn piece(text: &str, end: Option<&str>) -> Value {
        json!({"choices": [{"delta": {"content": text}, "finish_reason": end}]})
    }

    #[test]
    fn thoughts_are_removed_across_pieces() {
        let whole = "<think>Hmm, ответ?</think>\n\nДа <b>";
        let pieces: Vec<Value> = whole.chars().map(|c| piece(&c.to_string(), None)).chain([piece("", Some("stop"))]).collect();
        assert_eq!(read(&pieces), ("Да <b>".into(), Ok(false)));
        assert_eq!(read(&[piece("a <", None), piece("", Some("length"))]), ("a <".into(), Ok(true)));
    }

    #[test]
    fn an_answer_without_its_end_is_not_complete() {
        assert!(read(&[piece("Half", None)]).1.unwrap_err().contains("before the answer was complete"));
        assert!(read(&[piece("<think>x", Some("stop"))]).1.unwrap_err().contains("empty answer"));
        assert!(read(&[json!({"error": {"message": "Bad k-1"}})]).1.unwrap_err().contains("[hidden]"));
        assert!(read(&[json!([]), json!("x"), piece("ok", Some("stop"))]).1.is_ok());
    }

    #[test]
    fn lines_wait_for_their_end() {
        let mut lines = Lines::default();
        let bytes = "data: Привет\r\ndata: x".as_bytes();
        assert!(lines.push(&bytes[..8]).is_empty());
        assert_eq!(lines.push(&bytes[8..]), ["data: Привет"]);
        assert_eq!(lines.push(b"\n"), ["data: x"]);
    }

    #[test]
    fn refusals_name_the_way_out() {
        let of = |status, body: Value| refusal(&SERVICE, status, &body, "k-1").unwrap();
        assert!(of(401, json!({})).key);
        assert!(of(429, json!({})).text.contains("limiting"));
        assert!(of(413, json!({})).text.contains("too long"));
        assert!(of(503, json!(null)).text.contains("503"));
        assert!(of(400, json!({"error": {"message": "no k-1"}})).text.ends_with("no [hidden]"));
        assert!(refusal(&SERVICE, 200, &json!({}), "").is_none());
    }
}
