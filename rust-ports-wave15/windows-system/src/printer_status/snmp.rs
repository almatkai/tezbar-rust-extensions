//! A small SNMP client: version 2c with a fall-back to version 1, reading only.
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    time::{timeout_at, Instant},
};

const GET: u8 = 0xa0;
const GET_NEXT: u8 = 0xa1;
const RESPONSE: u8 = 0xa2;
/// Some printers drop packets when too many arrive at once.
const AT_ONCE: usize = 6;
const TRIES: usize = 3;
const WAIT: Duration = Duration::from_millis(700);

#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Number(i64),
    Text(Vec<u8>),
    /// The printer answered that it has no such value.
    Missing,
}

#[derive(Debug, PartialEq)]
struct Answer {
    request: u32,
    /// Zero when the request was understood.
    error: i64,
    values: Vec<(String, Data)>,
}

/// One element: tag, content, and what follows it.
fn element(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = data.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = match first {
        0..=0x7f => (usize::from(first), rest),
        0x81..=0x84 => {
            let (bytes, rest) = rest.split_at_checked(usize::from(first & 0x7f))?;
            (bytes.iter().fold(0, |n, b| (n << 8) | usize::from(*b)), rest)
        }
        _ => return None,
    };
    let (content, rest) = rest.split_at_checked(length)?;
    Some((tag, content, rest))
}

fn wrap(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match content.len() {
        length @ 0..=0x7f => out.push(length as u8),
        length => {
            out.push(0x82);
            out.extend((length as u16).to_be_bytes());
        }
    }
    out.extend(content);
    out
}

fn number(value: u32) -> Vec<u8> {
    // A leading zero keeps the number positive.
    let bytes = u64::from(value).to_be_bytes();
    let first = bytes.iter().position(|b| *b != 0).unwrap_or(7);
    let first = if bytes[first] >= 0x80 { first - 1 } else { first };
    wrap(2, &bytes[first..])
}

/// "1.3.6.1" as bytes. `None` when it is not an object identifier.
fn encode_oid(text: &str) -> Option<Vec<u8>> {
    let parts: Vec<u32> = text.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
    let [first, second, rest @ ..] = parts.as_slice() else { return None };
    if *first > 2 || (*first < 2 && *second > 39) || rest.len() > 126 {
        return None;
    }
    let mut out = vec![];
    for value in [first.checked_mul(40)?.checked_add(*second)?].iter().chain(rest) {
        let groups = (32 - value.leading_zeros()).div_ceil(7).max(1);
        for group in (0..groups).rev() {
            let bits = ((value >> (group * 7)) & 0x7f) as u8;
            out.push(if group > 0 { bits | 0x80 } else { bits });
        }
    }
    Some(out)
}

fn decode_oid(bytes: &[u8]) -> Option<String> {
    let mut parts: Vec<u32> = vec![];
    let mut value = 0u32;
    for byte in bytes {
        value = value.checked_mul(128)? | u32::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            parts.push(value);
            value = 0;
        }
    }
    let joined = *parts.first()?;
    let first = (joined / 40).min(2);
    let head = format!("{first}.{}", joined - first * 40);
    Some(parts[1..].iter().fold(head, |text, part| format!("{text}.{part}")))
}

fn signed(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() || bytes.len() > 9 {
        return None;
    }
    let start = if bytes[0] & 0x80 == 0 { 0 } else { -1 };
    Some(bytes.iter().fold(start, |n: i64, b| (n << 8) | i64::from(*b)))
}

fn unsigned(bytes: &[u8]) -> Option<i64> {
    (!bytes.is_empty() && bytes.len() <= 9).then(|| bytes.iter().fold(0, |n: i64, b| (n << 8) | i64::from(*b)))
}

fn data(tag: u8, content: &[u8]) -> Option<Data> {
    Some(match tag {
        0x02 => Data::Number(signed(content)?),
        // Counters, gauges and clock ticks.
        0x41..=0x43 | 0x46 => Data::Number(unsigned(content)?),
        0x04 => Data::Text(content.to_vec()),
        0x06 => Data::Text(decode_oid(content)?.into_bytes()),
        _ => Data::Missing,
    })
}

fn request(version: u32, community: &str, kind: u8, id: u32, oid: &[u8]) -> Vec<u8> {
    let value = wrap(0x30, &[wrap(6, oid), wrap(5, &[])].concat());
    let body = [number(id), number(0), number(0), wrap(0x30, &value)].concat();
    wrap(0x30, &[number(version), wrap(4, community.as_bytes()), wrap(kind, &body)].concat())
}

fn answer(packet: &[u8]) -> Option<Answer> {
    let (_, message, _) = element(packet)?;
    let (_, _, rest) = element(message)?;
    let (_, _, rest) = element(rest)?;
    let (kind, body, _) = element(rest)?;
    if kind != RESPONSE {
        return None;
    }
    let (_, id, rest) = element(body)?;
    let (_, error, rest) = element(rest)?;
    let (_, _, rest) = element(rest)?;
    let (_, mut list, _) = element(rest)?;
    let mut values = vec![];
    while !list.is_empty() {
        let (_, pair, rest) = element(list)?;
        list = rest;
        let (_, oid, value) = element(pair)?;
        let (tag, content, _) = element(value)?;
        values.push((decode_oid(oid)?, data(tag, content)?));
    }
    Some(Answer { request: u32::try_from(signed(id)?).ok()?, error: signed(error)?, values })
}

pub struct Client {
    socket: UdpSocket,
    community: String,
    version: u32,
}

impl Client {
    /// Connects to a printer that answers a question about `probe`.
    pub async fn open(address: SocketAddr, community: &str, probe: &str) -> Result<Self, String> {
        let local = if address.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let failed = |_| "This computer is not connected to a network".to_owned();
        let socket = UdpSocket::bind(local).await.map_err(failed)?;
        socket.connect(address).await.map_err(failed)?;
        let mut client = Self { socket, community: community.to_owned(), version: 1 };
        for version in [1, 0] {
            client.version = version;
            if !client.ask(GET, &[probe.to_owned()]).await?.is_empty() {
                return Ok(client);
            }
        }
        Err("The printer did not answer. Check its address, that it is on, and that SNMP is turned on in its settings \
             with the same community name.".into())
    }

    /// Asks for each value on its own, because version 1 refuses a whole packet when one value is
    /// missing. Values that never came are left out.
    async fn ask(&self, kind: u8, oids: &[String]) -> Result<HashMap<String, (String, Data)>, String> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let mut found = HashMap::new();
        for group in oids.chunks(AT_ONCE) {
            let mut open = HashMap::new();
            for oid in group {
                let bytes = encode_oid(oid).ok_or_else(|| format!("\"{oid}\" is not a valid OID. Correct it in the settings."))?;
                let id = NEXT.fetch_add(1, Ordering::Relaxed) & 0x7fff_ffff;
                open.insert(id, (oid.clone(), request(self.version, &self.community, kind, id, &bytes)));
            }
            for _ in 0..TRIES {
                for (_, packet) in open.values() {
                    // A refused packet shows up as a missing answer.
                    let _ = self.socket.send(packet).await;
                }
                self.collect(&mut open, &mut found, Instant::now() + WAIT).await;
                if open.is_empty() {
                    break;
                }
            }
        }
        Ok(found)
    }

    async fn collect(
        &self,
        open: &mut HashMap<u32, (String, Vec<u8>)>,
        found: &mut HashMap<String, (String, Data)>,
        end: Instant,
    ) {
        let mut buffer = vec![0; 65_536];
        while !open.is_empty() {
            let Ok(received) = timeout_at(end, self.socket.recv(&mut buffer)).await else { return };
            let Ok(length) = received else {
                // The computer is there but nothing listens. Give a restarting printer the pause.
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let Some(answer) = answer(&buffer[..length]) else { continue };
            let Some((oid, _)) = open.remove(&answer.request) else { continue };
            let value = match answer.values.into_iter().next() {
                Some(value) if answer.error == 0 => value,
                _ => (oid.clone(), Data::Missing),
            };
            found.insert(oid, value);
        }
    }

    pub async fn get(&self, oids: &[String]) -> Result<HashMap<String, Data>, String> {
        let answers = self.ask(GET, oids).await?;
        Ok(answers.into_iter().map(|(asked, (_, value))| (asked, value)).collect())
    }

    /// Everything below `base`, as (index, value), up to `most` rows.
    pub async fn walk(&self, base: &str, most: usize) -> Result<Vec<(String, Data)>, String> {
        let (mut rows, mut cursor, inside) = (vec![], base.to_owned(), format!("{base}."));
        while rows.len() < most {
            let answer = self.ask(GET_NEXT, std::slice::from_ref(&cursor)).await?.remove(&cursor);
            let Some((next, value)) = answer else { break };
            // A faulty printer may repeat itself for ever.
            let Some(index) = next.strip_prefix(&inside).filter(|_| next != cursor && value != Data::Missing) else { break };
            rows.push((index.to_owned(), value));
            cursor = next;
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_survive_the_round_trip() {
        for oid in ["1.3.6.1.2.1.43.10.2.1.4.1.1", "1.3.6.1.4.1.253.8.53.13.2.1.6.1.20.34", "2.999.4294967295"] {
            assert_eq!(decode_oid(&encode_oid(oid).unwrap()).as_deref(), Some(oid));
        }
        assert_eq!(encode_oid("1.3.6.1.4.1.253"), Some(vec![0x2b, 6, 1, 4, 1, 0x81, 0x7d]));
        for bad in ["", "1", "1.3.x", ".1.3", "1.40.1", "1.3.99999999999", "Привет"] {
            assert_eq!(encode_oid(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_request_has_the_standard_bytes() {
        let expected = [
            0x30, 0x24, 2, 1, 1, 4, 6, b'p', b'u', b'b', b'l', b'i', b'c', 0xa0, 0x17, 2, 1, 5, 2, 1, 0, 2, 1, 0, 0x30,
            0x0c, 0x30, 0x0a, 6, 6, 0x2b, 6, 1, 2, 1, 1, 5, 0,
        ];
        let packet = request(1, "public", GET, 5, &encode_oid("1.3.6.1.2.1.1").unwrap());
        assert_eq!(packet, expected);
        assert_eq!(number(200), [2, 2, 0, 200]);
    }

    #[test]
    fn answers_are_read_and_damage_is_refused() {
        let pair = wrap(0x30, &[wrap(6, &encode_oid("1.3.6.1.2.1.1.3.0").unwrap()), wrap(0x43, &[0, 0xff, 1])].concat());
        let body = [number(77), number(0), number(0), wrap(0x30, &pair)].concat();
        let packet = wrap(0x30, &[number(1), wrap(4, b"public"), wrap(RESPONSE, &body)].concat());
        let values = vec![("1.3.6.1.2.1.1.3.0".to_owned(), Data::Number(0xff01))];
        assert_eq!(answer(&packet), Some(Answer { request: 77, error: 0, values }));
        for end in 0..packet.len() {
            assert_eq!(answer(&packet[..end]), None, "{end}");
        }
        assert_eq!(data(2, &[0xfe]), Some(Data::Number(-2)));
        assert_eq!(data(0x80, &[]), Some(Data::Missing));
        assert_eq!(data(2, &[]), None);
    }
}
