//! Writing a message and handing it to Bridge over SMTP.
use super::{imap::Account, net::{reason, within, Server, Trouble, Wire}};
use crate::kit;
use base64::{engine::general_purpose::STANDARD, Engine};
use pulldown_cmark::{html, Event, Options, Parser};

#[derive(Debug, Default)]
pub struct Letter {
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// Also send the body as HTML made from Markdown.
    pub markdown: bool,
    /// `Message-ID` of the e-mail that this one answers, and the ones before it.
    pub answers: String,
    pub references: String,
}

/// Why a message was not sent, or may have been.
#[derive(Debug, PartialEq)]
pub enum Failure {
    NotSent(Trouble),
    /// The connection ended after the message was handed over.
    Unclear,
}

impl From<Trouble> for Failure {
    fn from(trouble: Trouble) -> Self {
        Self::NotSent(trouble)
    }
}

/// Header text. Anything but plain ASCII is encoded in pieces (RFC 2047).
fn encoded(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.len() < 900 && text.bytes().all(|byte| (b' '..=b'~').contains(&byte)) && !text.contains("=?") {
        return text;
    }
    let mut pieces = vec![String::new()];
    for c in text.chars().filter(|c| !c.is_control()) {
        if pieces.last().is_some_and(|piece| piece.len() + c.len_utf8() > 45) {
            pieces.push(String::new());
        }
        if let Some(piece) = pieces.last_mut() {
            piece.push(c);
        }
    }
    pieces.iter().map(|piece| format!("=?UTF-8?B?{}?=", STANDARD.encode(piece))).collect::<Vec<_>>().join("\r\n ")
}

/// `<id>` words only: these come from other people's messages.
fn ids(raw: &str) -> String {
    let fits = |id: &&str| id.starts_with('<') && id.ends_with('>') && id.len() < 900 && id.bytes().all(|byte| (b'!'..=b'~').contains(&byte));
    let all: Vec<&str> = raw.split_whitespace().filter(fits).collect();
    all[all.len().saturating_sub(20)..].join("\r\n ")
}

fn part(kind: &str, text: &str) -> String {
    let code = STANDARD.encode(text.replace("\r\n", "\n").replace('\n', "\r\n"));
    let lines: Vec<&str> = code.as_bytes().chunks(76).map(|line| std::str::from_utf8(line).unwrap_or_default()).collect();
    format!("Content-Type: text/{kind}; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n", lines.join("\r\n"))
}

/// Tags in the text stay text, and every line stays a line.
fn to_html(markdown: &str) -> String {
    let events = Parser::new_ext(markdown, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH).map(|event| match event {
        Event::Html(tag) | Event::InlineHtml(tag) => Event::Text(tag),
        Event::SoftBreak => Event::HardBreak,
        event => event,
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

impl Letter {
    /// The message as it goes over the wire. `mark` makes its id and boundary unique.
    fn message(&self, date: &str, mark: &str) -> String {
        let domain = self.from.rsplit('@').next().unwrap_or("localhost");
        let mut head = format!("From: {}\r\nTo: {}\r\n", self.from, self.to.join(",\r\n "));
        for (name, value) in [("Cc", self.cc.join(",\r\n ")), ("Subject", encoded(&self.subject)), ("In-Reply-To", ids(&self.answers)), ("References", ids(&format!("{} {}", self.references, self.answers)))] {
            if !value.is_empty() {
                head += &format!("{name}: {value}\r\n");
            }
        }
        head += &format!("Date: {date}\r\nMessage-ID: <{mark}@{domain}>\r\nMIME-Version: 1.0\r\n");
        if !self.markdown {
            return head + &part("plain", &self.body);
        }
        let (plain, html) = (part("plain", &self.body), part("html", &to_html(&self.body)));
        format!("{head}Content-Type: multipart/alternative; boundary=\"{mark}\"\r\n\r\n--{mark}\r\n{plain}--{mark}\r\n{html}--{mark}--\r\n")
    }
}

/// The code and the text of a reply, which may have several lines.
async fn reply(wire: &mut Wire) -> Result<(u16, Vec<u8>), Trouble> {
    let mut all = vec![];
    loop {
        let line = wire.line().await?;
        let code = line.get(..3).and_then(|code| std::str::from_utf8(code).ok()?.parse().ok()).ok_or(Trouble::Lost)?;
        all.extend_from_slice(line.get(4..).unwrap_or_default());
        if line.get(3) != Some(&b'-') || all.len() > 100_000 {
            return Ok((code, all));
        }
    }
}

/// Sends a line and expects a reply that begins with one of the digits.
async fn say(wire: &mut Wire, line: &str, good: u16, secret: &str) -> Result<Vec<u8>, Trouble> {
    wire.send(format!("{line}\r\n").as_bytes()).await?;
    let (code, text) = reply(wire).await?;
    if code / 100 == good { Ok(text) } else { Err(Trouble::Refused(reason(&text, secret))) }
}

async fn sign_in(server: &Server, account: &Account) -> Result<Wire, Trouble> {
    let mut wire = Wire::connect(server).await?;
    let (code, text) = reply(&mut wire).await?;
    if code != 220 {
        return Err(Trouble::Refused(reason(&text, "")));
    }
    let mut abilities = say(&mut wire, "EHLO localhost", 2, "").await?;
    if !wire.secure {
        if String::from_utf8_lossy(&abilities).to_ascii_uppercase().contains("STARTTLS") {
            say(&mut wire, "STARTTLS", 2, "").await?;
            wire = wire.encrypt(server).await?;
            abilities = say(&mut wire, "EHLO localhost", 2, "").await?;
        } else if !server.local() {
            return Err(Trouble::Unencrypted);
        }
    }
    let abilities = String::from_utf8_lossy(&abilities).to_ascii_uppercase();
    let ways = abilities.lines().find(|line| line.starts_with("AUTH")).unwrap_or_default();
    let (user, password) = (&account.username, &account.password);
    let result = if ways.contains("PLAIN") || !ways.contains("LOGIN") {
        say(&mut wire, &format!("AUTH PLAIN {}", STANDARD.encode(format!("\0{user}\0{password}"))), 2, password).await
    } else {
        say(&mut wire, "AUTH LOGIN", 3, password).await?;
        say(&mut wire, &STANDARD.encode(user), 3, password).await?;
        say(&mut wire, &STANDARD.encode(password), 2, password).await
    };
    result.map_err(|trouble| if matches!(trouble, Trouble::Refused(_)) { Trouble::Rejected } else { trouble })?;
    Ok(wire)
}

pub async fn send(server: &Server, account: &Account, letter: &Letter) -> Result<(), Failure> {
    let mark = kit::random_hex(16).map_err(|error| Failure::NotSent(Trouble::Refused(error)))?;
    let message = letter.message(&chrono::Local::now().to_rfc2822(), &mark);
    let mut wire = within(40, sign_in(server, account)).await?;
    let before = async {
        say(&mut wire, &format!("MAIL FROM:<{}>", letter.from), 2, "").await?;
        // One refused address refuses the whole message, so nobody is left out unnoticed.
        for address in letter.to.iter().chain(&letter.cc).chain(&letter.bcc) {
            say(&mut wire, &format!("RCPT TO:<{address}>"), 2, "").await?;
        }
        say(&mut wire, "DATA", 3, "").await
    };
    within(60, before).await?;
    // No line of the message begins with a point: they are headers, boundaries or base64.
    let after = async {
        wire.send(message.as_bytes()).await?;
        say(&mut wire, ".", 2, "").await
    };
    match within(180, after).await {
        Ok(_) => {
            // The message is accepted. How the farewell goes does not matter.
            let _ = within(2, say(&mut wire, "QUIT", 2, "")).await;
            Ok(())
        }
        Err(Trouble::Refused(text)) => Err(Failure::NotSent(Trouble::Refused(text))),
        Err(_) => Err(Failure::Unclear),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_parser::MessageParser;

    #[test]
    fn a_message_reads_back_as_written() {
        let letter = Letter {
            from: "me@a.example".into(),
            to: vec!["b@b.example".into(), "c@c.example".into()],
            bcc: vec!["secret@d.example".into()],
            subject: "Отчёт\r\nBcc: evil@x.example и ещё немного текста про Мост".into(),
            body: "Hi **you**\n.\n<script>alert(1)</script>".into(),
            markdown: true,
            answers: "<1@x.example>".into(),
            references: "<0@x.example> junk <2@x\r\n.example>".into(),
            ..Letter::default()
        };
        let raw = letter.message("Thu, 5 Mar 2026 14:22:01 +0000", "abc");
        assert!(!raw.contains("secret@") && raw.split("\r\n").all(|line| line.len() < 990 && !line.starts_with('.') && !line.contains('\n')), "{raw}");
        let read = MessageParser::default().parse(raw.as_bytes()).unwrap();
        assert_eq!(read.subject(), Some("Отчёт Bcc: evil@x.example и ещё немного текста про Мост"));
        assert_eq!(read.to().unwrap().mailboxes().count(), 2);
        assert!(read.bcc().is_none());
        assert_eq!(read.body_text(0).unwrap().replace("\r\n", "\n").trim(), "Hi **you**\n.\n<script>alert(1)</script>");
        let html = read.body_html(0).unwrap();
        assert!(html.contains("<strong>you</strong>") && html.contains("&lt;script&gt;"), "{html}");
        assert_eq!(read.message_id(), Some("abc@a.example"));
        assert!(raw.contains("In-Reply-To: <1@x.example>\r\nReferences: <0@x.example>\r\n <1@x.example>\r\n"), "{raw}");
        assert!(!Letter { markdown: false, ..letter }.message("", "abc").contains("text/html"));
    }

    #[test]
    fn header_text_is_encoded_when_needed() {
        assert_eq!(encoded("Plain (text)"), "Plain (text)");
        assert_eq!(encoded("é"), "=?UTF-8?B?w6k=?=");
        assert!(encoded("=?x").starts_with("=?UTF-8?B?"));
        assert!(encoded(&"я".repeat(300)).split("\r\n").all(|line| line.len() <= 76));
    }
}
