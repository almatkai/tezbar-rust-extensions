//! Finds Nanoleaf devices with multicast DNS: they announce the service `_nanoleafapi._tcp`.
//! Copied from `accounts` of wave 16, which finds lamps of another maker this way.
#![cfg_attr(feature = "fixture-network", allow(dead_code))]
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};
use tezbar_port_kit::ui;
use tokio::{
    net::UdpSocket,
    sync::mpsc,
    time::{timeout_at, Instant},
};

pub struct Found {
    pub name: String,
    pub address: Ipv4Addr,
}

const KIND: &str = "_nanoleafapi._tcp.local";
const GROUP: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
const ADDRESS: u16 = 1;
const POINTER: u16 = 12;
const SERVER: u16 = 33;

/// What the answers said so far. Names are lower case, since DNS ignores case.
#[derive(Default)]
struct Answers {
    /// Lower-case service name to the name as written.
    lamps: BTreeMap<String, String>,
    /// Service to host, port, and the address the answer came from.
    servers: BTreeMap<String, (String, u16, IpAddr)>,
    addresses: BTreeMap<String, Ipv4Addr>,
}

fn question(name: &str, kind: u16) -> Vec<u8> {
    // One question. The top bit of the class asks for an answer to this socket only.
    let mut packet = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        let bytes = &label.as_bytes()[..label.len().min(63)];
        packet.push(bytes.len() as u8);
        packet.extend(bytes);
    }
    packet.push(0);
    packet.extend(kind.to_be_bytes());
    packet.extend(0x8001u16.to_be_bytes());
    packet
}

fn number(packet: &[u8], place: usize) -> Option<u16> {
    Some(u16::from_be_bytes(packet.get(place..place + 2)?.try_into().ok()?))
}

/// The labels of a name, and where the data after it starts.
fn labels(packet: &[u8], mut place: usize) -> Option<(Vec<String>, usize)> {
    let (mut labels, mut after) = (vec![], None);
    // The limit ends pointers that go in circles.
    for _ in 0..64 {
        let length = usize::from(*packet.get(place)?);
        match length {
            0 => return Some((labels, after.unwrap_or(place + 1))),
            1..=63 => {
                labels.push(String::from_utf8_lossy(packet.get(place + 1..place + 1 + length)?).into_owned());
                place += 1 + length;
            }
            192.. => {
                after.get_or_insert(place + 2);
                place = usize::from(number(packet, place)? & 0x3fff);
            }
            _ => return None,
        }
    }
    None
}

impl Answers {
    fn read(&mut self, packet: &[u8], from: IpAddr) -> Option<()> {
        // Questions of other computers arrive here too.
        if packet.get(2)? & 0x80 == 0 {
            return None;
        }
        let records = [6, 8, 10].into_iter().map(|place| number(packet, place).map(u32::from)).sum::<Option<u32>>()?;
        let mut place = 12;
        for _ in 0..number(packet, 4)? {
            place = labels(packet, place)?.1 + 4;
        }
        for _ in 0..records {
            let (name, after) = labels(packet, place)?;
            let (kind, length) = (number(packet, after)?, usize::from(number(packet, after + 8)?));
            let start = after + 10;
            let data = packet.get(start..start + length)?;
            let name = name.join(".").to_lowercase();
            match kind {
                POINTER if name == KIND => {
                    let (target, _) = labels(packet, start)?;
                    let shown = target.first()?.clone();
                    self.lamps.insert(target.join(".").to_lowercase(), shown);
                }
                SERVER => {
                    let (host, _) = labels(packet, start + 6)?;
                    let port = number(packet, start + 4)?;
                    self.servers.insert(name, (host.join(".").to_lowercase(), port, from));
                }
                ADDRESS => {
                    let [a, b, c, d] = data.try_into().ok()?;
                    self.addresses.insert(name, Ipv4Addr::new(a, b, c, d));
                }
                _ => {}
            }
            place = start + length;
        }
        Some(())
    }

    /// Lamps that were named but not described yet.
    fn missing(&self) -> Vec<String> {
        self.lamps.keys().filter(|name| !self.servers.contains_key(*name)).cloned().collect()
    }

    fn found(&self) -> Vec<Found> {
        let mut found: Vec<Found> = vec![];
        for (name, shown) in &self.lamps {
            let Some((host, port, from)) = self.servers.get(name) else { continue };
            let IpAddr::V4(address) = self.addresses.get(host).map_or(*from, |ip| IpAddr::V4(*ip)) else { continue };
            if *port == 0 || found.iter().any(|lamp| lamp.address == address) {
                continue;
            }
            let shown = ui::clean_line(shown, 200);
            let shown = if shown.is_empty() { address.to_string() } else { shown };
            found.push(Found { name: shown, address });
        }
        found
    }
}

/// One socket per address of this computer: with a VPN or a virtual network, the question would
/// otherwise go out on only one of them.
async fn sockets() -> Vec<UdpSocket> {
    let mut addresses = vec![Ipv4Addr::UNSPECIFIED];
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        for address in tokio::net::lookup_host((name.as_str(), 0)).await.into_iter().flatten() {
            if let SocketAddr::V4(v4) = address {
                if !addresses.contains(v4.ip()) && !v4.ip().is_loopback() && addresses.len() < 9 {
                    addresses.push(*v4.ip());
                }
            }
        }
    }
    let mut sockets = vec![];
    for address in addresses {
        sockets.extend(UdpSocket::bind((address, 0)).await.ok());
    }
    sockets
}

/// Listens for three seconds, as the original does.
pub async fn browse() -> Result<Vec<Found>, String> {
    let sockets: Vec<_> = sockets().await.into_iter().map(std::sync::Arc::new).collect();
    let (send, mut receive) = mpsc::channel(64);
    let mut readers = tokio::task::JoinSet::new();
    for socket in &sockets {
        let (socket, send) = (socket.clone(), send.clone());
        readers.spawn(async move {
            let mut buffer = vec![0; 9000];
            loop {
                match socket.recv_from(&mut buffer).await {
                    Ok((length, from)) => {
                        if send.send((buffer[..length].to_vec(), from.ip())).await.is_err() {
                            return;
                        }
                    }
                    // Windows reports an unreachable computer here; other answers can still come.
                    Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        });
    }
    let mut answers = Answers::default();
    let (start, mut sent) = (Instant::now(), false);
    for end in [600, 1500, 3000] {
        let mut packets = vec![question(KIND, POINTER)];
        packets.extend(answers.missing().iter().take(20).map(|name| question(name, SERVER)));
        for socket in &sockets {
            for packet in &packets {
                sent |= socket.send_to(packet, GROUP).await.is_ok();
            }
        }
        while let Ok(Some((packet, from))) = timeout_at(start + Duration::from_millis(end), receive.recv()).await {
            answers.read(&packet, from);
        }
    }
    if sent { Ok(answers.found()) } else { Err("This computer is not connected to a network".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &[&str]) -> Vec<u8> {
        let mut bytes = vec![];
        for label in text {
            bytes.push(label.len() as u8);
            bytes.extend(label.as_bytes());
        }
        bytes.push(0);
        bytes
    }

    fn record(owner: Vec<u8>, kind: u16, data: Vec<u8>) -> Vec<u8> {
        let mut bytes = owner;
        bytes.extend(kind.to_be_bytes());
        bytes.extend([0, 1, 0, 0, 0, 120]);
        bytes.extend((data.len() as u16).to_be_bytes());
        bytes.extend(data);
        bytes
    }

    fn answer(records: &[Vec<u8>]) -> Vec<u8> {
        let mut packet = vec![0, 0, 0x84, 0, 0, 0, 0, records.len() as u8, 0, 0, 0, 0];
        packet.extend(records.concat());
        packet
    }

    #[test]
    fn an_answer_becomes_a_lamp() {
        let here: IpAddr = "10.0.0.9".parse().unwrap();
        let service = ["Лампа 🙂 A1B2", "_nanoleafapi", "_tcp", "local"];
        // The owner of the first record starts at byte 12; the pointer refers back to it.
        let mut target = vec![service[0].len() as u8];
        target.extend(service[0].as_bytes());
        target.extend([0xc0, 12]);
        let mut server = vec![0, 0, 0, 0];
        server.extend(16021u16.to_be_bytes());
        server.extend(name(&["lamp", "local"]));
        let packet = answer(&[
            record(name(&["_nanoleafapi", "_tcp", "local"]), POINTER, target),
            record(name(&service), SERVER, server),
            record(name(&["LAMP", "local"]), ADDRESS, vec![192, 168, 1, 20]),
        ]);
        let mut answers = Answers::default();
        answers.read(&packet, here).unwrap();
        assert!(answers.missing().is_empty());
        let found = answers.found();
        assert_eq!((found.len(), found[0].name.as_str(), found[0].address), (1, service[0], Ipv4Addr::new(192, 168, 1, 20)));
        // Any cut of the packet is refused without a crash.
        for end in 0..packet.len() {
            assert!(Answers::default().read(&packet[..end], here).is_none(), "{end}");
        }
    }

    #[test]
    fn circles_and_questions_are_ignored() {
        let here: IpAddr = "10.0.0.9".parse().unwrap();
        let mut packet = answer(&[]);
        packet[7] = 1;
        packet.extend([0xc0, 12, 0, 12, 0, 1]);
        assert!(Answers::default().read(&packet, here).is_none());
        assert!(Answers::default().read(&question(KIND, POINTER), here).is_none());
    }
}
