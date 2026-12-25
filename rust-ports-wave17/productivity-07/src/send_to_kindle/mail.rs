//! Hands the book to the user's own mail server. The conversation follows the accepted Proton Mail
//! port, with ordinary certificate checks and the three kinds of security the settings offer.
use crate::kit::Fault;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{future::Future, sync::Arc, time::Duration};
use tezbar_extension_sdk::encode_component;
use tezbar_port_kit::ui;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_rustls::{rustls::{self, pki_types::ServerName, RootCertStore}, TlsConnector};

#[derive(Debug, Clone, Default)]
pub struct Account {
    pub kindle: String,
    pub sender: String,
    pub host: String,
    pub port: u16,
    /// `ssl`, `starttls` or `none`.
    pub security: String,
    pub user: String,
    pub password: String,
}

#[derive(Debug, PartialEq)]
enum Trouble {
    Unreachable,
    /// The encryption could not be set up, for example because of the certificate.
    Untrusted,
    /// The server offers no encryption although the settings ask for it.
    Unencrypted,
    Rejected(String),
    Refused(String),
    /// The connection ended or stalled in the middle.
    Lost,
}

/// Why a book was not sent, or may have been.
#[derive(Debug)]
pub enum Failure {
    NotSent(Fault),
    /// The connection ended after the mail was handed over.
    Unclear,
}

impl Account {
    fn fault(&self, trouble: Trouble) -> Fault {
        let place = format!("{}:{}", self.host, self.port);
        let because = |said: String| if said.is_empty() { String::new() } else { format!(" It said: {said}") };
        let (title, message) = match trouble {
            Trouble::Unreachable => ("Mail Server Not Reached", format!("Nothing answers at {place}. Check the server, the port and your connection.")),
            Trouble::Untrusted => ("No Secure Connection", format!("The encrypted connection to {place} failed. Its certificate may not be valid, or the port needs the other kind of security.")),
            Trouble::Unencrypted => ("No Encryption", format!("{place} does not offer STARTTLS. The password was not sent.")),
            Trouble::Rejected(said) => ("Sign-In Refused", format!("The mail server did not accept the username and password. Many providers need an app password here.{}", because(said))),
            Trouble::Refused(said) => ("Mail Server Refused", format!("The mail server did not accept this.{}", because(said))),
            Trouble::Lost => ("Connection Lost", format!("{place} stopped answering. Try again.")),
        };
        Fault::titled(title, message)
    }

    fn clean(&self, raw: &[u8]) -> String {
        let line = ui::clean_line(&String::from_utf8_lossy(raw), 300);
        if self.password.is_empty() { line } else { line.replace(&self.password, "…") }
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
        let host = account.host.trim_start_matches('[').trim_end_matches(']');
        let stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect((host, account.port))).await;
        let stream = stream.map_err(|_| Trouble::Unreachable)?.map_err(|_| Trouble::Unreachable)?;
        let wire = Self { io: BufReader::new(Box::new(stream)) };
        if account.security == "ssl" { wire.encrypt(account).await } else { Ok(wire) }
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
        let host = account.host.trim_start_matches('[').trim_end_matches(']').to_owned();
        let name = ServerName::try_from(host).map_err(|_| Trouble::Untrusted)?;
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
async fn begin(account: &Account) -> Result<Wire, Trouble> {
    let mut wire = Wire::connect(account).await?;
    let (code, text) = wire.reply().await?;
    if code != 220 {
        return Err(Trouble::Refused(account.clean(&text)));
    }
    let mut abilities = wire.say(account, "EHLO localhost", 2).await?;
    if account.security == "starttls" {
        if !String::from_utf8_lossy(&abilities).to_ascii_uppercase().contains("STARTTLS") {
            return Err(Trouble::Unencrypted);
        }
        wire.say(account, "STARTTLS", 2).await?;
        wire = wire.encrypt(account).await?;
        abilities = wire.say(account, "EHLO localhost", 2).await?;
    }
    if !account.user.is_empty() {
        let abilities = String::from_utf8_lossy(&abilities).to_ascii_uppercase();
        let ways = abilities.lines().find(|line| line.starts_with("AUTH")).unwrap_or_default();
        let (user, password) = (&account.user, &account.password);
        let signed = if ways.contains("PLAIN") && !ways.contains("LOGIN") {
            wire.say(account, &format!("AUTH PLAIN {}", STANDARD.encode(format!("\0{user}\0{password}"))), 2).await
        } else {
            wire.say(account, "AUTH LOGIN", 3).await?;
            wire.say(account, &STANDARD.encode(user), 3).await?;
            wire.say(account, &STANDARD.encode(password), 2).await
        };
        signed.map_err(|trouble| if let Trouble::Refused(said) = trouble { Trouble::Rejected(said) } else { trouble })?;
    }
    wire.say(account, &format!("MAIL FROM:<{}>", account.sender), 2).await?;
    wire.say(account, &format!("RCPT TO:<{}>", account.kindle), 2).await?;
    Ok(wire)
}

/// Goes through everything but the mail itself.
pub async fn test(account: &Account) -> Result<(), Fault> {
    let mut wire = within(45, begin(account)).await.map_err(|trouble| account.fault(trouble))?;
    let _ = within(5, wire.say(account, "RSET", 2)).await;
    let _ = within(2, wire.say(account, "QUIT", 2)).await;
    Ok(())
}

/// Sends the book once. There is no second attempt: a repeated mail would be a second book.
pub async fn send(account: &Account, title: &str, file: &str, book: &[u8]) -> Result<(), Failure> {
    let not_sent = |trouble| Failure::NotSent(account.fault(trouble));
    let mut mark = [0_u8; 16];
    getrandom::fill(&mut mark).map_err(|_| Failure::NotSent("The mail got no number of its own".into()))?;
    let mark: String = mark.iter().map(|byte| format!("{byte:02x}")).collect();
    let message = message(account, title, file, book, &mark);
    let mut wire = within(60, begin(account)).await.map_err(not_sent)?;
    within(30, wire.say(account, "DATA", 3)).await.map_err(not_sent)?;
    // No line of the message begins with a point: they are headers, boundaries, plain words or base64.
    let handed = async {
        wire.send(message.as_bytes()).await?;
        wire.say(account, ".", 2).await
    };
    match within(150, handed).await {
        Ok(_) => {
            // The mail is accepted. How the farewell goes does not matter.
            let _ = within(2, wire.say(account, "QUIT", 2)).await;
            Ok(())
        }
        Err(Trouble::Refused(said)) => Err(not_sent(Trouble::Refused(said))),
        Err(_) => Err(Failure::Unclear),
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

fn message(account: &Account, title: &str, file: &str, book: &[u8], mark: &str) -> String {
    let domain = account.sender.rsplit('@').next().unwrap_or("localhost");
    let date = chrono::Local::now().to_rfc2822();
    let plain: String = file.chars().filter(|c| !matches!(c, '"' | '\\')).collect();
    let (plain, name) = if plain.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        (plain.trim(), format!("filename=\"{}\"", plain.trim()))
    } else {
        // With a plain name beside it, many programs would ignore the encoded one.
        let whole = encode_component(file).replace('\'', "%27").replace('(', "%28").replace(')', "%29").replace('*', "%2A");
        ("Article.epub", format!("filename*=UTF-8''{whole}"))
    };
    let code = STANDARD.encode(book);
    let lines: Vec<&str> = code.as_bytes().chunks(76).map(|line| std::str::from_utf8(line).unwrap_or_default()).collect();
    format!(
        "Date: {date}\r\nFrom: {}\r\nTo: {}\r\nSubject: {}\r\nMessage-ID: <{mark}@{domain}>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"{mark}\"\r\n\r\n--{mark}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThis e-book was made from a web page.\r\n--{mark}\r\nContent-Type: application/epub+zip; name=\"{plain}\"\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: attachment;\r\n {name}\r\n\r\n{}\r\n--{mark}--\r\n",
        account.sender,
        account.kindle,
        encoded(title),
        lines.join("\r\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> Account {
        Account { kindle: "reader@kindle.example".into(), sender: "me@a.example".into(), host: "127.0.0.1".into(), security: "none".into(), password: "hunter2".into(), ..Account::default() }
    }

    #[test]
    fn the_mail_is_well_formed() {
        let raw = message(&account(), "Мост\r\nBcc: evil@x.example", "Мост 'a'.epub", &[7; 200], "abc");
        assert!(raw.split("\r\n").all(|line| line.len() < 990 && !line.starts_with('.') && !line.contains('\n')), "{raw}");
        assert!(!raw.contains("evil@") && raw.contains("To: reader@kindle.example\r\nSubject: =?UTF-8?B?"));
        assert!(raw.contains(" name=\"Article.epub\"") && raw.contains("attachment;\r\n filename*=UTF-8''%D0%9C") && raw.contains("%27a%27.epub\r\n"), "{raw}");
        assert!(message(&account(), "A", "My \"Book\".epub", &[], "abc").contains("filename=\"My Book.epub\""));
        assert!(encoded(&"я".repeat(300)).split("\r\n").all(|line| line.len() <= 76));
    }

    #[test]
    fn the_password_is_never_repeated() {
        assert_eq!(account().clean(b"bad password hunter2\r\n"), "bad password …");
    }

    #[tokio::test]
    async fn nobody_there() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let fault = test(&Account { port, ..account() }).await.unwrap_err();
        assert_eq!(fault.title, "Mail Server Not Reached");
    }
}
