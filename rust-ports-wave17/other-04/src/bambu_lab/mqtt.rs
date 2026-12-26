//! The few parts of MQTT 3.1.1 that a printer needs: sign in, listen to one topic, send messages.
//! Messages are sent with quality of service 0, that is once and never again.
use crate::kit::Fault;
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

/// A full report of a printer has about 20 KB.
const LARGEST: usize = 2 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(5);

pub struct Client<S> {
    stream: S,
}

fn broken() -> Fault {
    Fault::titled("Connection Lost", "The printer closed the connection. If it accepts only a few connections, close other apps that use it.")
}

fn text(out: &mut Vec<u8>, text: &str) -> Result<(), Fault> {
    let length = u16::try_from(text.len()).map_err(|_| "A text for the printer is too long")?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

/// Puts the kind and the length before the body.
fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    let mut rest = body.len();
    loop {
        let byte = (rest % 128) as u8;
        rest /= 128;
        out.push(if rest > 0 { byte | 128 } else { byte });
        if rest == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

/// The topic and the content of a message.
fn message(kind: u8, body: &[u8]) -> Option<(String, Vec<u8>)> {
    let (length, rest) = body.split_at_checked(2)?;
    let (topic, rest) = rest.split_at_checked(usize::from(u16::from_be_bytes([length[0], length[1]])))?;
    // A message with a higher quality of service has a number here.
    let rest = if kind & 0b110 == 0 { rest } else { rest.get(2..)? };
    Some((String::from_utf8(topic.to_vec()).ok()?, rest.to_vec()))
}

impl<S: AsyncRead + AsyncWrite + Unpin> Client<S> {
    pub async fn connect(stream: S, user: &str, password: &str) -> Result<Self, Fault> {
        let mut id = [0_u8; 8];
        getrandom::fill(&mut id).map_err(|_| "This computer gave no random numbers")?;
        let mut body = vec![];
        text(&mut body, "MQTT")?;
        // Version 4; a user name, a password and a clean start; a minute without a sign of life.
        body.extend_from_slice(&[4, 0b1100_0010, 0, 60]);
        text(&mut body, &format!("tezbar-{:016x}", u64::from_be_bytes(id)))?;
        text(&mut body, user)?;
        text(&mut body, password)?;
        let mut client = Self { stream };
        client.write(&packet(0x10, &body)).await?;
        let (kind, answer) = client.read().await?;
        match (kind, answer.get(1)) {
            (0x20, Some(0)) => Ok(client),
            (0x20, Some(4 | 5)) => Err(Fault::titled("Access Refused", "The printer did not accept the access code or the account. Check them, and check that the printer allows access over the network.")),
            _ => Err(broken()),
        }
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        let work = async {
            self.stream.write_all(bytes).await?;
            self.stream.flush().await
        };
        timeout(PATIENCE, work).await.map_err(|_| broken())?.map_err(|_| broken())
    }

    /// The next packet: its kind and its body.
    async fn read(&mut self) -> Result<(u8, Vec<u8>), Fault> {
        let work = async {
            let kind = self.stream.read_u8().await.map_err(|_| broken())?;
            let (mut length, mut shift) = (0_usize, 0);
            loop {
                let byte = self.stream.read_u8().await.map_err(|_| broken())?;
                length |= usize::from(byte & 127) << shift;
                shift += 7;
                if byte < 128 {
                    break;
                }
                if shift > 21 {
                    return Err(broken());
                }
            }
            if length > LARGEST {
                return Err(Fault::titled("Answer Too Large", "The printer sent more than this extension reads."));
            }
            let mut body = vec![0; length];
            self.stream.read_exact(&mut body).await.map_err(|_| broken())?;
            Ok((kind, body))
        };
        timeout(PATIENCE, work).await.map_err(|_| Fault::titled("No Report", "The printer accepted the connection but sent no report. Check its serial number."))?
    }

    pub async fn subscribe(&mut self, topic: &str) -> Result<(), Fault> {
        let mut body = vec![0, 1];
        text(&mut body, topic)?;
        body.push(0);
        self.write(&packet(0x82, &body)).await
    }

    pub async fn publish(&mut self, topic: &str, content: &str) -> Result<(), Fault> {
        let mut body = vec![];
        text(&mut body, topic)?;
        body.extend_from_slice(content.as_bytes());
        self.write(&packet(0x30, &body)).await
    }

    /// Waits for a message; other packets are passed over.
    pub async fn next(&mut self) -> Result<(String, Vec<u8>), Fault> {
        loop {
            let (kind, body) = self.read().await?;
            if kind & 0xf0 == 0x90 && body.last() == Some(&0x80) {
                return Err(Fault::titled("Access Refused", "The printer does not let Tezbar read its reports. Check its serial number."));
            }
            if kind & 0xf0 == 0x30 {
                if let Some(found) = message(kind, &body) {
                    return Ok(found);
                }
            }
        }
    }

    /// Says goodbye, so that everything sent before arrives.
    pub async fn close(mut self) {
        let _ = self.write(&[0xe0, 0]).await;
        let _ = timeout(PATIENCE, self.stream.shutdown()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_have_the_right_length() {
        assert_eq!(packet(0xe0, &[]), [0xe0, 0]);
        assert_eq!(packet(0x30, &[1; 127])[..2], [0x30, 127]);
        assert_eq!(packet(0x30, &[1; 321])[..3], [0x30, 0b1100_0001, 2]);
        assert_eq!(message(0x30, b"\0\x03a/bhi"), Some(("a/b".into(), b"hi".to_vec())));
        assert_eq!(message(0x32, b"\0\x01a\0\x07hi"), Some(("a".into(), b"hi".to_vec())));
        for bad in [&b""[..], b"\0", b"\0\x09a", b"\xff\xff"] {
            assert_eq!(message(0x30, bad), None);
        }
    }

    #[tokio::test]
    async fn a_conversation_goes_through() {
        let (near, mut far) = tokio::io::duplex(4096);
        let printer = tokio::spawn(async move {
            let mut buffer = [0; 1024];
            let count = far.read(&mut buffer).await.unwrap();
            let hello = String::from_utf8_lossy(&buffer[..count]).into_owned();
            far.write_all(&[0x20, 2, 0, 0]).await.unwrap();
            let count = far.read(&mut buffer).await.unwrap();
            assert_eq!((buffer[0], &buffer[6..count - 1]), (0x82, &b"device/1/report"[..]));
            far.write_all(&[0x90, 3, 0, 1, 0]).await.unwrap();
            // Two packets at once, and one in two parts.
            far.write_all(b"\xd0\0\x30\x04\0\x01tx\x30\x05\0").await.unwrap();
            far.write_all(b"\x01u\xd0\xb6").await.unwrap();
            hello
        });
        let mut client = Client::connect(near, "bblp", "code").await.unwrap_or_else(|fault| panic!("{fault:?}"));
        client.subscribe("device/1/report").await.unwrap();
        assert_eq!(client.next().await.unwrap(), ("t".into(), b"x".to_vec()));
        assert_eq!(client.next().await.unwrap(), ("u".into(), "ж".as_bytes().to_vec()));
        assert!(printer.await.unwrap().ends_with("\0\u{4}bblp\0\u{4}code"));
        assert_eq!(client.next().await.unwrap_err().title, "Connection Lost");
    }

    #[tokio::test]
    async fn odd_answers_are_refused() {
        for (answer, title) in [(&[0x20, 2, 0, 5][..], "Access Refused"), (&[0x48, 0x54, 1][..], "Connection Lost"), (&[0x20, 0xff, 0xff, 0xff, 0xff][..], "Connection Lost"), (&[0x20, 0xff, 0xff, 0xff, 0x7f][..], "Answer Too Large")] {
            let (near, mut far) = tokio::io::duplex(4096);
            far.write_all(answer).await.unwrap();
            // The writing half stays open, or closes in the middle of a packet.
            let _ = far.shutdown().await;
            let fault = Client::connect(near, "u", "p").await.err().unwrap();
            assert_eq!(fault.title, title);
        }
    }
}
