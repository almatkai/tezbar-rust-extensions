//! Finding web servers on the local network with multicast DNS.
#![cfg_attr(feature = "fixture-network", allow(dead_code))]
use super::Service;
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};
use tezbar_port_kit::ui;
use tokio::{
    net::UdpSocket,
    time::{timeout_at, Instant},
};

const KIND: &str = "_http._tcp.local";
const GROUP: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
const ADDRESS: u16 = 1;
const POINTER: u16 = 12;
const SERVER: u16 = 33;

/// What the answers said so far. Names are lower case, since DNS ignores case.
#[derive(Debug, Default)]
struct Answers {
    /// Lower-case name to the name as written.
    instances: BTreeMap<String, String>,
    /// Instance to host, port, and the address the answer came from.
    servers: BTreeMap<String, (String, u16, IpAddr)>,
    addresses: BTreeMap<String, Ipv4Addr>,
}

fn question(name: &str, kind: u16) -> Vec<u8> {
    // One question, no flags. The top bit of the class asks for an answer to this socket only.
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

/// The labels of a name, and where the text after it starts.
fn labels(packet: &[u8], mut place: usize) -> Option<(Vec<String>, usize)> {
    let (mut labels, mut after) = (vec![], None);
    // Every jump goes somewhere else in the packet; a limit ends the ones that go in circles.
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
        // Only answers count, not the questions of other computers.
        if packet.get(2)? & 0x80 == 0 {
            return None;
        }
        let records = (6..12).step_by(2).map(|place| number(packet, place)).sum::<Option<u16>>()?;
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
                    self.instances.insert(target.join(".").to_lowercase(), shown);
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

    /// Instances that were named but not described yet.
    fn missing(&self) -> Vec<String> {
        self.instances.keys().filter(|name| !self.servers.contains_key(*name)).cloned().collect()
    }

    fn services(&self) -> Vec<Service> {
        let mut found: Vec<Service> = vec![];
        for (name, shown) in &self.instances {
            let Some((host, port, from)) = self.servers.get(name) else { continue };
            let address = self.addresses.get(host).map_or(*from, |ip| IpAddr::V4(*ip)).to_string();
            if *port == 0 || found.iter().any(|s| s.address == address && s.port == *port) {
                continue;
            }
            let shown = ui::clean_line(shown, 200);
            found.push(Service { name: if shown.is_empty() { address.clone() } else { shown }, address, port: *port });
        }
        // Printers and routers announce web servers too, so TuneBlade goes first.
        found.sort_by_key(|service| (!service.name.to_lowercase().contains("tuneblade"), service.name.to_lowercase()));
        found
    }
}

pub async fn browse() -> Result<Vec<Service>, String> {
    let offline = |_| "This computer is not connected to a network".to_owned();
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.map_err(offline)?;
    let mut answers = Answers::default();
    let start = Instant::now();
    let mut buffer = vec![0; 9000];
    let mut sent = false;
    for end in [500, 1000, 1500] {
        let mut packets = vec![question(KIND, POINTER)];
        packets.extend(answers.missing().iter().take(20).map(|name| question(name, SERVER)));
        for packet in packets {
            sent |= socket.send_to(&packet, GROUP).await.is_ok();
        }
        while let Ok(received) = timeout_at(start + Duration::from_millis(end), socket.recv_from(&mut buffer)).await {
            // Windows reports an unreachable computer here; other answers can still come.
            let Ok((length, from)) = received else { continue };
            answers.read(&buffer[..length], from.ip());
        }
    }
    if !sent {
        return Err("This computer is not connected to a network".into());
    }
    Ok(answers.services())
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
    fn an_answer_becomes_a_service() {
        let service = ["Студия 🙂 TuneBlade", "_http", "_tcp", "local"];
        // The owner of the first record starts at byte 12; the pointer refers back to it.
        let mut target = vec![service[0].len() as u8];
        target.extend(service[0].as_bytes());
        target.extend([0xc0, 12]);
        let mut server = vec![0, 0, 0, 0];
        server.extend(52821u16.to_be_bytes());
        server.extend(name(&["PC", "local"]));
        let packet = answer(&[
            record(name(&["_http", "_tcp", "local"]), POINTER, target),
            record(name(&service), SERVER, server),
            record(name(&["pc", "local"]), ADDRESS, vec![192, 168, 1, 20]),
        ]);
        let mut answers = Answers::default();
        answers.read(&packet, "10.0.0.9".parse().unwrap()).unwrap();
        assert!(answers.missing().is_empty());
        let expected = Service { name: service[0].into(), address: "192.168.1.20".into(), port: 52821 };
        assert_eq!(answers.services(), [expected]);
        // Any cut of the packet is refused without a crash.
        for end in 0..packet.len() {
            assert!(Answers::default().read(&packet[..end], "10.0.0.9".parse().unwrap()).is_none(), "{end}");
        }
    }

    #[test]
    fn circles_and_questions_are_ignored() {
        let mut packet = answer(&[]);
        packet[7] = 1;
        packet.extend([0xc0, 12, 0, 12, 0, 1]);
        assert!(Answers::default().read(&packet, "10.0.0.9".parse().unwrap()).is_none());
        assert!(Answers::default().read(&question(KIND, POINTER), "10.0.0.9".parse().unwrap()).is_none());
    }
}
