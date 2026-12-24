//! Classic DNS: one question over UDP, repeated over TCP when the answer does not fit.
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(1);
const TRIES: usize = 2;

#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub code: u8,
    cut: bool,
    /// Record type and value, in the format that DNS over HTTPS uses.
    pub records: Vec<(u16, String)>,
    pub authority: Vec<(u16, String)>,
}

fn question(id: u16, name: &str, kind: u16) -> Option<Vec<u8>> {
    let mut out = vec![];
    // Recursion desired, one question.
    for part in [id, 0x0100, 1, 0, 0, 0] {
        out.extend_from_slice(&part.to_be_bytes());
    }
    for label in name.trim_end_matches('.').split('.') {
        let length = u8::try_from(label.len()).ok().filter(|n| (1..=63).contains(n))?;
        out.push(length);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    (out.len() <= 12 + 255 + 4).then_some(out)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let part = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(part)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn short(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn long(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    /// A name, following compression pointers. A message cannot make this run forever.
    fn name(&mut self) -> Option<String> {
        let mut out = String::new();
        let mut back = None;
        for _ in 0..255 {
            let length = self.byte()?;
            match length {
                0 => {
                    self.at = back.unwrap_or(self.at);
                    return Some(if out.is_empty() { ".".into() } else { out });
                }
                1..=63 => {
                    for byte in self.take(length.into())? {
                        match byte {
                            b'.' | b'\\' => out.extend(['\\', char::from(*byte)]),
                            0x21..=0x7e => out.push(char::from(*byte)),
                            _ => out.push_str(&format!("\\{byte:03}")),
                        }
                    }
                    out.push('.');
                }
                0xc0.. => {
                    let target = usize::from(length & 0x3f) << 8 | usize::from(self.byte()?);
                    back = back.or(Some(self.at));
                    self.at = target;
                }
                _ => return None,
            }
        }
        None
    }

    fn record(&mut self) -> Option<(u16, String)> {
        self.name()?;
        let kind = self.short()?;
        self.take(6)?;
        let length = usize::from(self.short()?);
        let end = self.at.checked_add(length).filter(|end| *end <= self.bytes.len())?;
        let value = match kind {
            1 => Ipv4Addr::from(<[u8; 4]>::try_from(self.take(4)?).ok()?).to_string(),
            28 => Ipv6Addr::from(<[u8; 16]>::try_from(self.take(16)?).ok()?).to_string(),
            2 | 5 | 12 => self.name()?,
            257 => {
                let (flags, length) = (self.byte()?, self.byte()?);
                let tag = String::from_utf8_lossy(self.take(length.into())?).into_owned();
                let value = String::from_utf8_lossy(self.take(end.checked_sub(self.at)?)?).into_owned();
                format!("{flags} {tag} \"{value}\"")
            }
            15 => format!("{} {}", self.short()?, self.name()?),
            33 => format!("{} {} {} {}", self.short()?, self.short()?, self.short()?, self.name()?),
            6 => {
                let (server, contact) = (self.name()?, self.name()?);
                let numbers = [self.long()?, self.long()?, self.long()?, self.long()?, self.long()?];
                format!("{server} {contact} {}", numbers.map(|n| n.to_string()).join(" "))
            }
            16 => {
                let mut text = vec![];
                while self.at < end {
                    let length = self.byte()?;
                    text.extend_from_slice(self.take(length.into())?);
                }
                String::from_utf8_lossy(&text).into_owned()
            }
            _ => String::new(),
        };
        self.at = end;
        Some((kind, value))
    }
}

/// `None` when this is not a readable answer to `asked`, so that a stray packet is ignored.
fn parse(bytes: &[u8], asked: &[u8]) -> Option<Answer> {
    let mut reader = Reader { bytes, at: 0 };
    let id = reader.take(2)?;
    let flags = reader.short()?;
    let counts = [reader.short()?, reader.short()?, reader.short()?, reader.short()?];
    let same = reader.take(asked.len() - 12).is_some_and(|q| q.eq_ignore_ascii_case(&asked[12..]));
    if id != &asked[..2] || flags & 0x8000 == 0 || counts[0] != 1 || !same {
        return None;
    }
    let mut answer = Answer { code: (flags & 0x0f) as u8, cut: flags & 0x0200 != 0, ..Answer::default() };
    if answer.cut {
        return Some(answer);
    }
    for _ in 0..counts[1] {
        answer.records.push(reader.record()?);
    }
    for _ in 0..counts[2] {
        answer.authority.push(reader.record()?);
    }
    Some(answer)
}

async fn over_udp(server: SocketAddr, asked: &[u8]) -> Option<Answer> {
    let local: IpAddr = if server.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let socket = UdpSocket::bind((local, 0)).await.ok()?;
    // Connected: the system drops packets from any other address.
    socket.connect(server).await.ok()?;
    socket.send(asked).await.ok()?;
    let mut buffer = [0; 4096];
    loop {
        let length = socket.recv(&mut buffer).await.ok()?;
        if let Some(answer) = parse(buffer.get(..length)?, asked) {
            return Some(answer);
        }
    }
}

async fn over_tcp(server: SocketAddr, asked: &[u8]) -> Option<Answer> {
    let mut stream = TcpStream::connect(server).await.ok()?;
    let mut message = u16::try_from(asked.len()).ok()?.to_be_bytes().to_vec();
    message.extend_from_slice(asked);
    stream.write_all(&message).await.ok()?;
    let length = stream.read_u16().await.ok()?;
    let mut body = vec![0; length.into()];
    stream.read_exact(&mut body).await.ok()?;
    parse(&body, asked).filter(|answer| !answer.cut)
}

pub async fn ask(server: SocketAddr, name: &str, kind: u16) -> Result<Answer, &'static str> {
    let mut problem = "Unavailable";
    for _ in 0..TRIES {
        let mut id = [0; 2];
        getrandom::fill(&mut id).map_err(|_| "Unavailable")?;
        let asked = question(u16::from_be_bytes(id), name, kind).ok_or("Invalid name")?;
        match timeout(WAIT, over_udp(server, &asked)).await {
            Ok(Some(answer)) if answer.cut => {
                let whole = timeout(2 * WAIT, over_tcp(server, &asked)).await;
                return whole.map_err(|_| "Timeout")?.ok_or("Unavailable");
            }
            Ok(Some(answer)) => return Ok(answer),
            Ok(None) => problem = "Unavailable",
            Err(_) => problem = "Timeout",
        }
    }
    Err(problem)
}

/// Tests only: every question goes to one local server, or nowhere.
#[cfg(feature = "fixture-network")]
pub fn system_servers() -> Vec<SocketAddr> {
    let given = std::env::var("TEZBAR_PORT_FIXTURE_DNS").unwrap_or_default();
    given.split(',').filter_map(|a| a.parse().ok()).filter(|a: &SocketAddr| a.ip().is_loopback()).collect()
}

/// The DNS servers of the active network adapters, the preferred adapter first.
#[cfg(all(windows, not(feature = "fixture-network")))]
pub fn system_servers() -> Vec<SocketAddr> {
    use windows_sys::Win32::NetworkManagement::{
        IpHelper::{
            GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST,
            IP_ADAPTER_ADDRESSES_LH,
        },
        Ndis::IfOperStatusUp,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};
    const OVERFLOW: u32 = 111;
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_UNICAST;
    let mut size = 32 * 1024u32;
    let mut found: Vec<(u32, IpAddr)> = vec![];
    for _ in 0..4 {
        // u64 gives the alignment that the adapter records need.
        let mut buffer = vec![0u64; size as usize / 8 + 1];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `buffer` holds at least `size` writable bytes and outlives the call.
        let code = unsafe { GetAdaptersAddresses(AF_UNSPEC.into(), flags, std::ptr::null(), first, &mut size) };
        if code == OVERFLOW {
            continue;
        }
        if code != 0 {
            break;
        }
        let mut adapter = first.cast_const();
        // SAFETY: on success the call filled `buffer` with a list whose links are null or point
        // into `buffer`, and each socket address has the layout that its family names.
        unsafe {
            while let Some(item) = adapter.as_ref() {
                let mut server = item.FirstDnsServerAddress.cast_const();
                while let Some(entry) = server.as_ref().filter(|_| item.OperStatus == IfOperStatusUp) {
                    let address = entry.Address.lpSockaddr;
                    match address.as_ref().map(|a| a.sa_family) {
                        Some(AF_INET) => {
                            let raw = (*address.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr;
                            found.push((item.Ipv4Metric, Ipv4Addr::from(raw.to_ne_bytes()).into()));
                        }
                        Some(AF_INET6) => {
                            let raw = (*address.cast::<SOCKADDR_IN6>()).sin6_addr.u.Byte;
                            found.push((item.Ipv6Metric, Ipv6Addr::from(raw).into()));
                        }
                        _ => {}
                    }
                    server = entry.Next.cast_const();
                }
                adapter = item.Next.cast_const();
            }
        }
        break;
    }
    found.sort_by_key(|(metric, _)| *metric);
    usable(found.into_iter().map(|(_, address)| address))
}

#[cfg(all(not(windows), not(feature = "fixture-network")))]
pub fn system_servers() -> Vec<SocketAddr> {
    let file = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let servers = file.lines().filter_map(|line| line.trim().strip_prefix("nameserver"));
    usable(servers.filter_map(|address| address.trim().parse().ok()))
}

/// Without repeats, and without addresses that need a network interface or are placeholders.
#[cfg(any(test, not(feature = "fixture-network")))]
fn usable(servers: impl Iterator<Item = IpAddr>) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = vec![];
    for server in servers {
        let local = matches!(server, IpAddr::V6(v6) if matches!(v6.segments()[0] & 0xffc0, 0xfe80 | 0xfec0));
        if !local && !server.is_unspecified() && !out.contains(&(server, 53).into()) {
            out.push((server, 53).into());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer to `asked` with records given as (type, data).
    fn reply(asked: &[u8], flags: u16, answers: &[(u16, Vec<u8>)], authority: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut out = asked[..2].to_vec();
        for part in [flags, 1, answers.len() as u16, authority.len() as u16, 0] {
            out.extend_from_slice(&part.to_be_bytes());
        }
        out.extend_from_slice(&asked[12..]);
        for (kind, data) in answers.iter().chain(authority) {
            out.extend_from_slice(&[0xc0, 12]);
            out.extend_from_slice(&kind.to_be_bytes());
            out.extend_from_slice(&[0, 1, 0, 0, 0, 60]);
            out.extend_from_slice(&(data.len() as u16).to_be_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    #[test]
    fn every_record_type_is_read() {
        let asked = question(7, "example.com", 255).unwrap();
        let mut soa = vec![2, b'n', b's', 0xc0, 12, 0];
        for number in [9u32, 1, 2, 3, 300] {
            soa.extend_from_slice(&number.to_be_bytes());
        }
        let answers = [
            (1, vec![1, 2, 3, 4]),
            (28, [vec![0x20, 1], vec![0; 13], vec![1]].concat()),
            (15, vec![0, 10, 2, b'm', b'x', 0xc0, 12]),
            (16, [vec![3, b'a', b'b', b'c', 2], "д".as_bytes().to_vec()].concat()),
            (33, vec![0, 1, 0, 2, 0, 80, 0]),
            (99, vec![1, 2]),
            (257, vec![0, 5, b'i', b's', b's', b'u', b'e', b'c', b'a']),
            (5, vec![3, b'a', b'.', 1, 0]),
        ];
        let answer = parse(&reply(&asked, 0x8180, &answers, &[(6, soa)]), &asked).unwrap();
        let values: Vec<&str> = answer.records.iter().map(|(_, v)| v.as_str()).collect();
        assert_eq!(values, ["1.2.3.4", "2001::1", "10 mx.example.com.", "abcд", "1 2 80 .", "", "0 issue \"ca\"", "a\\.\\001."]);
        assert_eq!(answer.authority, [(6, "ns.example.com. . 9 1 2 3 300".to_owned())]);
    }

    #[test]
    fn damaged_messages_are_refused() {
        let asked = question(7, "example.com", 1).unwrap();
        let whole = reply(&asked, 0x8180, &[(1, vec![1, 2, 3, 4])], &[]);
        for length in 0..whole.len() {
            assert_eq!(parse(&whole[..length], &asked), None, "{length}");
        }
        let mut other = whole.clone();
        other[0] ^= 1;
        assert_eq!(parse(&other, &asked), None);
        assert_eq!(parse(&reply(&asked, 0x0180, &[], &[]), &asked), None);
        // A pointer to itself.
        let at = asked.len() as u16;
        let mut looped = reply(&asked, 0x8180, &[(1, vec![1, 2, 3, 4])], &[]);
        looped[at.into()..usize::from(at) + 2].copy_from_slice(&(0xc000 | at).to_be_bytes());
        assert_eq!(parse(&looped, &asked), None);
        assert_eq!(question(1, "a..b", 1), None);
        assert_eq!(question(1, &"abc.".repeat(80), 1), None);
    }

    #[tokio::test]
    async fn a_cut_answer_is_asked_again_over_tcp() {
        // The same port has to be free for both protocols.
        let (udp, tcp) = loop {
            let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            if let Ok(tcp) = tokio::net::TcpListener::bind(udp.local_addr().unwrap()).await {
                break (udp, tcp);
            }
        };
        let server = udp.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buffer = [0; 512];
            let (length, from) = udp.recv_from(&mut buffer).await.unwrap();
            udp.send_to(b"noise", from).await.unwrap();
            udp.send_to(&reply(&buffer[..length], 0x8380, &[], &[]), from).await.unwrap();
            let (mut stream, _) = tcp.accept().await.unwrap();
            let mut asked = vec![0; stream.read_u16().await.unwrap().into()];
            stream.read_exact(&mut asked).await.unwrap();
            let body = reply(&asked, 0x8180, &[(1, vec![9, 9, 9, 9])], &[]);
            stream.write_u16(body.len() as u16).await.unwrap();
            stream.write_all(&body).await.unwrap();
        });
        let answer = ask(server, "example.com", 1).await.unwrap();
        assert_eq!(answer.records, [(1, "9.9.9.9".to_owned())]);
    }

    #[tokio::test]
    async fn silence_is_a_timeout() {
        let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        assert_eq!(ask(silent.local_addr().unwrap(), "example.com", 1).await, Err("Timeout"));
    }

    #[test]
    fn system_servers_are_listed_once() {
        let given = ["1.1.1.1", "fec0:0:0:ffff::1", "1.1.1.1", "fe80::1", "0.0.0.0", "2606:4700::1111"];
        let kept = usable(given.iter().map(|a| a.parse().unwrap()));
        assert_eq!(kept, ["1.1.1.1", "2606:4700::1111"].map(|a| SocketAddr::from((a.parse::<IpAddr>().unwrap(), 53))));
        // Reads the real list; it may be empty on a machine without a network.
        assert!(system_servers().iter().all(|s| !s.ip().is_unspecified()));
    }
}
