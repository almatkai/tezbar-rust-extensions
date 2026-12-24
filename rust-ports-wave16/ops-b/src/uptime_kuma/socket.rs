//! The part of Socket.IO that Uptime Kuma needs, over plain HTTP requests (long polling).
use serde_json::{json, Value};
use std::{collections::VecDeque, time::Duration};
use tezbar_port_kit::web::{Body, Reply, Request};
use tokio::time::{timeout_at, Instant};

/// Between two packets in one body.
const BREAK: char = '\u{1e}';

#[derive(Debug, PartialEq)]
pub enum Message {
    Event(String, Vec<Value>),
    /// The answer to the event with this number.
    Answer(u64, Value),
}

pub struct Socket {
    url: String,
    sent: u64,
    waiting: VecDeque<Message>,
    /// A request was given up, and with it the connection.
    broken: bool,
}

#[derive(Debug, PartialEq)]
enum Packet {
    Ping,
    Close,
    Ready,
    Refused(String),
    Message(Message),
    Other,
}

fn packet(raw: &str) -> Packet {
    let Some(message) = raw.strip_prefix('4') else {
        return match raw.chars().next() {
            Some('1') => Packet::Close,
            Some('2') => Packet::Ping,
            _ => Packet::Other,
        };
    };
    let mut chars = message.chars();
    let kind = chars.next();
    let rest = chars.as_str();
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, body) = rest.split_at(digits);
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    match kind {
        Some('0') => Packet::Ready,
        Some('1') => Packet::Close,
        Some('4') => Packet::Refused(parsed.and_then(|e| e["message"].as_str().map(str::to_owned)).unwrap_or_default()),
        Some('2') => match parsed {
            Some(Value::Array(mut parts)) if parts.first().is_some_and(Value::is_string) => {
                let name = parts.remove(0).as_str().unwrap_or_default().to_owned();
                Packet::Message(Message::Event(name, parts))
            }
            _ => Packet::Other,
        },
        Some('3') => match (number.parse(), parsed) {
            (Ok(number), Some(mut parts)) => {
                let answer = parts.get_mut(0).map(Value::take).unwrap_or_default();
                Packet::Message(Message::Answer(number, answer))
            }
            _ => Packet::Other,
        },
        _ => Packet::Other,
    }
}

fn good(reply: Reply) -> Result<String, String> {
    if reply.ok() {
        return Ok(reply.text());
    }
    Err(match reply.status {
        404 => "There is no Uptime Kuma at this address.".into(),
        300..=399 => "The server redirects to another address. Enter that address instead; it may need https://.".into(),
        401 | 403 => format!("Something in front of Uptime Kuma refused the connection (HTTP {}).", reply.status),
        500..=599 => format!("The server is having problems (HTTP {}). Try again later.", reply.status),
        status => format!("The server ended the connection (HTTP {status}). Try again."),
    })
}

fn named(error: String) -> String {
    error.replace("The service", "Uptime Kuma").replace("the service", "Uptime Kuma")
}

impl Socket {
    /// Opens a connection, ready for events.
    pub async fn open(base: &str) -> Result<Self, String> {
        let url = format!("{base}/socket.io/?EIO=4&transport=polling");
        let reply = Request::get(url.as_str()).allow_http().timeout(10).send().await.map_err(named)?;
        let hello = good(reply)?;
        let hello: Option<Value> = hello.split(BREAK).next().and_then(|p| p.strip_prefix('0')).and_then(|p| serde_json::from_str(p).ok());
        let session = hello.as_ref().and_then(|h| h["sid"].as_str()).filter(|s| !s.is_empty()).ok_or("There is no Uptime Kuma at this address.")?;
        let session: String = url::form_urlencoded::byte_serialize(session.as_bytes()).collect();
        let mut socket = Self { url: format!("{url}&sid={session}"), sent: 0, waiting: VecDeque::new(), broken: false };
        socket.post("40").await?;
        let end = Instant::now() + Duration::from_secs(10);
        while !socket.poll(end).await? {
            if Instant::now() >= end {
                return Err("Uptime Kuma took too long to answer".into());
            }
        }
        Ok(socket)
    }

    async fn post(&self, body: &str) -> Result<(), String> {
        let body = Body::Bytes(body.as_bytes().to_vec(), "text/plain;charset=UTF-8".into());
        let request = Request::new(reqwest::Method::POST, self.url.as_str()).allow_http().timeout(10).body(body);
        good(request.send().await.map_err(named)?).map(|_| ())
    }

    /// Fetches what the server has to say. Answers whether the connection was confirmed.
    async fn poll(&mut self, end: Instant) -> Result<bool, String> {
        let request = Request::get(self.url.as_str()).allow_http().limit(24 * 1024 * 1024).timeout(40);
        let Ok(reply) = timeout_at(end, request.send()).await else {
            self.broken = true;
            return Ok(false);
        };
        let body = good(reply.map_err(named)?)?;
        let mut ready = false;
        for raw in body.split(BREAK) {
            match packet(raw) {
                Packet::Ping => self.post("3").await?,
                Packet::Close => return Err("Uptime Kuma closed the connection. Try again.".into()),
                Packet::Refused(reason) => return Err(format!("Uptime Kuma refused the connection. {reason}").trim().to_owned()),
                Packet::Ready => ready = true,
                Packet::Message(message) => self.waiting.push_back(message),
                Packet::Other => {}
            }
        }
        Ok(ready)
    }

    /// Sends an event. Its answer arrives with the number that this gives back.
    pub async fn emit(&mut self, name: &str, mut data: Vec<Value>) -> Result<u64, String> {
        let number = self.sent;
        self.sent += 1;
        data.insert(0, json!(name));
        self.post(&format!("42{number}{}", Value::Array(data))).await?;
        Ok(number)
    }

    /// The next message, or `None` when none comes until `end`.
    pub async fn next(&mut self, end: Instant) -> Result<Option<Message>, String> {
        while self.waiting.is_empty() && !self.broken && Instant::now() < end {
            self.poll(end).await?;
        }
        Ok(self.waiting.pop_front())
    }

    /// Puts messages back in front of those that wait.
    pub fn keep(&mut self, messages: Vec<Message>) {
        for message in messages.into_iter().rev() {
            self.waiting.push_front(message);
        }
    }

    /// Waits for the answer to one event. Other messages are dropped.
    pub async fn answer(&mut self, number: u64) -> Result<Value, String> {
        let end = Instant::now() + Duration::from_secs(12);
        while let Some(message) = self.next(end).await? {
            if let Message::Answer(n, value) = message {
                if n == number {
                    return Ok(value);
                }
            }
        }
        Err("Uptime Kuma took too long to answer".into())
    }

    pub async fn close(self) {
        // Not worth an error: the server forgets silent connections by itself.
        if !self.broken {
            let _ = tokio::time::timeout(Duration::from_secs(2), self.post("1")).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_read() {
        assert_eq!(packet("2"), Packet::Ping);
        assert_eq!(packet("1"), Packet::Close);
        assert_eq!(packet("40{\"sid\":\"x\"}"), Packet::Ready);
        assert_eq!(packet("44{\"message\":\"нет\"}"), Packet::Refused("нет".into()));
        assert_eq!(packet("42[\"uptime\",1,24,0.5]"), Packet::Message(Message::Event("uptime".into(), vec![json!(1), json!(24), json!(0.5)])));
        assert_eq!(packet("4312[{\"ok\":true}]"), Packet::Message(Message::Answer(12, json!({"ok": true}))));
    }

    #[test]
    fn damaged_packets_are_ignored() {
        for raw in ["", "4", "42", "42[]", "42[1]", "43[1]", "43", "4399999999999999999999[1]", "42{", "bAAAA", "ж", "4ж"] {
            assert_eq!(packet(raw), Packet::Other, "{raw}");
        }
        assert_eq!(packet("431{}"), Packet::Message(Message::Answer(1, Value::Null)));
    }
}
