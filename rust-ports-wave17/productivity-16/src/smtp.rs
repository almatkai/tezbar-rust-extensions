//! Hands one mail to the user's own mail server, always over TLS with a checked certificate.
//! The conversation follows the accepted Send to Kindle port of the lane `productivity-07`.
use crate::kit::{self, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_rustls::{rustls::{self, pki_types::ServerName, RootCertStore}, TlsConnector};

#[derive(Debug, Clone, Default)]
pub struct Account {
    pub host: String,
    pub port: u16,
    /// Encryption begins after a greeting, with STARTTLS, and not with the connection itself.
    pub starttls: bool,
    pub user: String,
    pub password: String,
}

#[derive(Debug, Default)]
pub struct Mail {
    pub from: String,
    pub name: String,
    pub to: String,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, PartialEq)]
enum Trouble {
    Unreachable,
    /// The encryption could not be set up, for example because of the certificate.
    Untrusted,
    /// The server offers no encryption.
    Unencrypted,
    Rejected(String),
    Refused(String),
    /// The connection ended or stalled in the middle.
    Lost,
}

impl Account {
    fn fault(&self, trouble: Trouble) -> Fault {
        let place = format!("{}:{}", self.host, self.port);
        let because = |said: String| if said.is_empty() { String::new() } else { format!(" It said: {said}") };
        let (title, message) = match trouble {
            Trouble::Unreachable => ("Mail Server Not Reached", format!("Nothing answers at {place}. Check the host, the port and your connection.")),
            Trouble::Untrusted => ("No Secure Connection", format!("The encrypted connection to {place} failed. Its certificate may not be valid, or the port needs the other kind of encryption.")),
            Trouble::Unencrypted => ("No Encryption", format!("{place} does not offer STARTTLS. Nothing was sent, also not the password.")),
            Trouble::Rejected(said) => ("Sign-In Refused", format!("The mail server did not accept the username and password. Check them in the extension settings; many providers need an app password here.{}", because(said))),
            Trouble::Refused(said) => ("Mail Server Refused", format!("The mail server did not take the mail.{}", because(said))),
            Trouble::Lost => ("Connection Lost", format!("{place} stopped answering. The mail was not sent. Try again.")),
        };
        Fault::titled(title, message)
    }

    /// What the server said, without the password.
    fn clean(&self, raw: &[u8]) -> String {
        let mut line = kit::line(&String::from_utf8_lossy(raw));
        for secret in [self.password.clone(), STANDARD.encode(&self.password)] {
            if !secret.is_empty() {
                line = line.replace(&secret, "•••");
            }
        }
        line
    }
}

/// Without an answer in time the connection counts as lost.
async fn within<T>(seconds: u64, work: impl Future<Output = Result<T, Trouble>>) -> Result<T, Trouble> {
    tokio::time::timeout(Duration::from_secs(seconds), work).await.unwrap_or(Err(Trouble::Lost))
}

trait Pipe: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Pipe for T {}

struct Wire {
    io: BufReader<Box<dyn Pipe>>,
}

fn roots() -> RootCertStore {
    #[allow(unused_mut)]
    let mut roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    // The tests bring a certificate for a server on this computer.
    #[cfg(feature = "fixture-network")]
    if let Some(own) = std::env::var("TEZBAR_W17_MAIL_CERTIFICATE").ok().and_then(|text| STANDARD.decode(text).ok()) {
        let _ = roots.add(own.into());
    }
    roots
}

impl Wire {
    async fn connect(account: &Account) -> Result<Self, Trouble> {
        let host = account.host.trim_matches(['[', ']']);
        let stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect((host, account.port))).await;
        let stream = stream.map_err(|_| Trouble::Unreachable)?.map_err(|_| Trouble::Unreachable)?;
        let wire = Self { io: BufReader::new(Box::new(stream)) };
        if account.starttls { Ok(wire) } else { wire.encrypt(account).await }
    }

    /// Goes on over TLS, from the start or after STARTTLS.
    async fn encrypt(self, account: &Account) -> Result<Self, Trouble> {
        // Whatever came before the encryption could be from somebody in between.
        if !self.io.buffer().is_empty() {
            return Err(Trouble::Untrusted);
        }
        // Marked as old only for its lack of post-quantum algorithms, which mail servers do not
        // ask for. The newer provider needs a C compiler and an assembler on every build machine.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(|_| Trouble::Untrusted)?;
        let config = config.with_root_certificates(roots()).with_no_client_auth();
        let name = ServerName::try_from(account.host.trim_matches(['[', ']']).to_owned()).map_err(|_| Trouble::Untrusted)?;
        let work = TlsConnector::from(Arc::new(config)).connect(name, self.io.into_inner());
        match tokio::time::timeout(Duration::from_secs(15), work).await {
            Ok(Ok(stream)) => Ok(Self { io: BufReader::new(Box::new(stream)) }),
            _ => Err(Trouble::Untrusted),
        }
    }

    /// The code and the text of a reply, which may have several lines.
    async fn reply(&mut self) -> Result<(u16, Vec<u8>), Trouble> {
        let mut all = vec![];
        loop {
            let mut line = vec![];
            (&mut self.io).take(10_000).read_until(b'\n', &mut line).await.map_err(|_| Trouble::Lost)?;
            let code = line.get(..3).and_then(|code| std::str::from_utf8(code).ok()?.parse().ok()).ok_or(Trouble::Lost)?;
            all.extend_from_slice(line.get(4..).unwrap_or_default());
            if line.get(3) != Some(&b'-') || all.len() > 100_000 {
                return Ok((code, all));
            }
        }
    }

    async fn send(&mut self, bytes: &[u8]) -> Result<(), Trouble> {
        self.io.write_all(bytes).await.map_err(|_| Trouble::Lost)?;
        self.io.flush().await.map_err(|_| Trouble::Lost)
    }

    /// Sends a line and expects a reply that begins with the digit.
    async fn say(&mut self, account: &Account, line: &str, good: u16) -> Result<Vec<u8>, Trouble> {
        self.send(format!("{line}\r\n").as_bytes()).await?;
        let (code, text) = self.reply().await?;
        if code / 100 == good { Ok(text) } else { Err(Trouble::Refused(account.clean(&text))) }
    }
}

/// Connects, signs in and names both addresses.
async fn begin(account: &Account, mail: &Mail) -> Result<Wire, Trouble> {
    let mut wire = Wire::connect(account).await?;
    let (code, text) = wire.reply().await?;
    if code != 220 {
        return Err(Trouble::Refused(account.clean(&text)));
    }
    let mut abilities = wire.say(account, "EHLO localhost", 2).await?;
    if account.starttls {
        if !String::from_utf8_lossy(&abilities).to_ascii_uppercase().contains("STARTTLS") {
            return Err(Trouble::Unencrypted);
        }
        wire.say(account, "STARTTLS", 2).await?;
        wire = wire.encrypt(account).await?;
        abilities = wire.say(account, "EHLO localhost", 2).await?;
    }
    // A server without sign-in is used without one, as in the original.
    if !account.user.is_empty() && !account.password.is_empty() {
        let abilities = String::from_utf8_lossy(&abilities).to_ascii_uppercase();
        let ways = abilities.lines().find(|line| line.starts_with("AUTH")).unwrap_or_default();
        let (user, password) = (&account.user, &account.password);
        let signed = if ways.contains("LOGIN") && !ways.contains("PLAIN") {
            wire.say(account, "AUTH LOGIN", 3).await?;
            wire.say(account, &STANDARD.encode(user), 3).await?;
            wire.say(account, &STANDARD.encode(password), 2).await
        } else {
            wire.say(account, &format!("AUTH PLAIN {}", STANDARD.encode(format!("\0{user}\0{password}"))), 2).await
        };
        signed.map_err(|trouble| if let Trouble::Refused(said) = trouble { Trouble::Rejected(said) } else { trouble })?;
    }
    wire.say(account, &format!("MAIL FROM:<{}>", mail.from), 2).await?;
    wire.say(account, &format!("RCPT TO:<{}>", mail.to), 2).await?;
    Ok(wire)
}

/// Sends the mail once. There is no second attempt: a repeated mail would arrive twice.
pub async fn send(account: &Account, mail: &Mail) -> Result<(), Fault> {
    let not_sent = |trouble| account.fault(trouble);
    let mut mark = [0_u8; 16];
    getrandom::fill(&mut mark).map_err(|_| "The mail got no number of its own. Try again.")?;
    let mark: String = mark.iter().map(|byte| format!("{byte:02x}")).collect();
    let message = message(mail, &mark);
    let mut wire = within(60, begin(account, mail)).await.map_err(not_sent)?;
    within(20, wire.say(account, "DATA", 3)).await.map_err(not_sent)?;
    // No line of the message begins with a point: they are headers or base64.
    let handed = async {
        wire.send(message.as_bytes()).await?;
        wire.say(account, ".", 2).await
    };
    match within(60, handed).await {
        Ok(_) => {
            // The mail is accepted. How the farewell goes does not matter.
            let _ = within(2, wire.say(account, "QUIT", 2)).await;
            Ok(())
        }
        Err(Trouble::Refused(said)) => Err(not_sent(Trouble::Refused(said))),
        Err(_) => Err(Fault::titled("No Confirmation", "The connection ended before the server confirmed the mail. It may have been sent: look into your inbox before you send it again.")),
    }
}

/// Whether the text is printable ASCII and cannot be taken for encoded text.
fn simple(text: &str) -> bool {
    text.len() < 900 && text.bytes().all(|byte| (b' '..=b'~').contains(&byte)) && !text.contains("=?")
}

/// Header text on one line. Anything but plain ASCII is encoded in pieces (RFC 2047).
fn encoded(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if simple(&text) {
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

fn sender(mail: &Mail) -> String {
    let name = mail.name.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "'").replace('\\', "");
    if name.is_empty() {
        mail.from.clone()
    } else if simple(&name) {
        format!("\"{name}\" <{}>", mail.from)
    } else {
        format!("{} <{}>", encoded(&name), mail.from)
    }
}

fn message(mail: &Mail, mark: &str) -> String {
    let domain = mail.from.rsplit('@').next().unwrap_or("localhost");
    let code = STANDARD.encode(mail.body.replace("\r\n", "\n").replace('\n', "\r\n"));
    let lines: Vec<&str> = code.as_bytes().chunks(76).map(|line| std::str::from_utf8(line).unwrap_or_default()).collect();
    format!(
        "Date: {}\r\nFrom: {}\r\nTo: {}\r\nSubject: {}\r\nMessage-ID: <{mark}@{domain}>\r\nX-Mailer: Tezbar Mail to Self\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
        chrono::Local::now().to_rfc2822(),
        sender(mail),
        mail.to,
        encoded(&mail.subject),
        lines.join("\r\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(subject: &str, name: &str) -> Mail {
        Mail { from: "me@a.example".into(), name: name.into(), to: "me@b.example".into(), subject: subject.into(), body: ".first\nвторая 🙂\n".into() }
    }

    #[test]
    fn line_breaks_never_add_a_header() {
        for (subject, name) in [("Мост\r\nBcc: evil@x.example", "Я\r\nBcc: evil@x.example"), ("A\r\nBcc: evil@x.example", "B\nBcc: evil@x.example")] {
            let raw = message(&mail(subject, name), "abc");
            let (head, body) = raw.split_once("\r\n\r\n").unwrap();
            assert!(!head.lines().any(|line| line.starts_with("Bcc")) && !head.replace("\r\n", "").contains(['\r', '\n']), "{raw}");
            assert!(raw.split("\r\n").all(|line| line.len() < 990 && !line.starts_with('.')), "{raw}");
            assert_eq!(STANDARD.decode(body.replace("\r\n", "")).unwrap(), ".first\r\nвторая 🙂\r\n".as_bytes());
        }
    }

    #[test]
    fn names_are_quoted_or_encoded() {
        assert_eq!(sender(&mail("", "Mail \"to\" \\Self")), "\"Mail 'to' Self\" <me@a.example>");
        assert_eq!(sender(&mail("", " ")), "me@a.example");
        assert!(sender(&mail("", "Почта")).starts_with("=?UTF-8?B?"));
        assert!(encoded(&"я".repeat(300)).split("\r\n").all(|line| line.len() <= 76));
        assert!(encoded("=?UTF-8?B?eA==?=").starts_with("=?UTF-8?B?PT"));
    }

    #[test]
    fn the_password_is_never_repeated() {
        let account = Account { password: "hunter2".into(), ..Account::default() };
        assert_eq!(account.clean(b"bad hunter2 aHVudGVyMg==\r\n"), "bad ••• •••");
        assert_eq!(Account::default().clean(b"no"), "no");
    }

    #[tokio::test]
    async fn nobody_there() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let account = Account { host: "127.0.0.1".into(), port, ..Account::default() };
        assert_eq!(send(&account, &mail("a", "b")).await.unwrap_err().title, "Mail Server Not Reached");
    }
}
