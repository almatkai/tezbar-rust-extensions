//! Finds Apple TVs with multicast DNS: they announce the service `_companion-link._tcp`. After the
//! accepted search for Key Lights in wave 16. A test build never searches the network.
#![cfg_attr(feature = "fixture-network", allow(dead_code))]
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tezbar_port_kit::ui;
use tokio::{
    net::UdpSocket,
    sync::mpsc,
    time::{timeout_at, Instant},
};

const COMPANION: &str = "_companion-link._tcp.local";
const AIRPLAY: &str = "_airplay._tcp.local";
const INFO: &str = "_device-info._tcp.local";
const GROUP: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
const ADDRESS: u16 = 1;
const POINTER: u16 = 12;
const TEXT: u16 = 16;
const SERVER: u16 = 33;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Device {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub model: String,
    /// Names by which the device is known, the best one first.
    pub ids: Vec<String>,
}

impl Device {
    pub fn json(&self) -> Value {
        json!({"name": self.name, "address": self.address, "port": self.port, "model": self.model, "ids": self.ids})
    }

    pub fn read(value: &Value) -> Option<Self> {
        let device = Self {
            name: ui::clean_line(ui::text(value, "name"), 200),
            address: ui::text(value, "address").to_owned(),
            port: value["port"].as_u64().and_then(|port| port.try_into().ok())?,
            model: ui::clean_line(ui::text(value, "model"), 100),
            ids: crate::kit::strings(&value["ids"]),
        };
        (!device.address.is_empty() && device.port > 0).then_some(device)
    }

    /// How sure it is that `other` is this device: a shared id, then the address, then the name.
    pub fn likeness(&self, other: &Device) -> u8 {
        if self.ids.iter().any(|id| other.ids.iter().any(|known| known.eq_ignore_ascii_case(id))) {
            3
        } else if self.address == other.address {
            2
        } else {
            u8::from(self.name == other.name)
        }
    }
}

/// What the answers said so far. Names are lower case, since DNS ignores case.
#[derive(Default)]
struct Answers {
    /// Lower-case service name to the name as written.
    services: BTreeMap<String, String>,
    /// Service to host, port, and the address the answer came from.
    servers: BTreeMap<String, (String, u16, IpAddr)>,
    /// Service to its properties.
    texts: BTreeMap<String, BTreeMap<String, String>>,
    addresses: BTreeMap<String, Ipv4Addr>,
}

fn question(name: &str, kind: u16) -> Vec<u8> {
    // One question. The top bit of the class asks for an answer to this socket only.
    let mut packet = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    let (first, rest) = [COMPANION, AIRPLAY, INFO]
        .iter()
        .find_map(|service| Some((name.strip_suffix(service)?.strip_suffix('.')?, *service)))
        .unwrap_or(("", name));
    // The name of a device may contain dots itself.
    for label in std::iter::once(first).filter(|label| !label.is_empty()).chain(rest.split('.')) {
        let bytes = &label.as_bytes()[..label.len().min(63)];
        packet.push(u8::try_from(bytes.len()).unwrap_or(63));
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

/// `key=value` texts, each after its length.
fn properties(mut data: &[u8]) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    while let [length, rest @ ..] = data {
        let Some(entry) = rest.get(..usize::from(*length)) else { break };
        if let Some((key, value)) = String::from_utf8_lossy(entry).split_once('=') {
            found.insert(key.to_lowercase(), value.to_owned());
        }
        data = &rest[entry.len()..];
    }
    found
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
                POINTER if name == COMPANION || name == AIRPLAY => {
                    let (target, _) = labels(packet, start)?;
                    let shown = target.first()?.clone();
                    self.services.insert(target.join(".").to_lowercase(), shown);
                }
                SERVER => {
                    let (host, _) = labels(packet, start + 6)?;
                    let port = number(packet, start + 4)?;
                    self.servers.insert(name, (host.join(".").to_lowercase(), port, from));
                }
                TEXT => self.texts.entry(name).or_default().extend(properties(data)),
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

    /// What is still to be asked about the services that were named.
    fn missing(&self) -> Vec<Vec<u8>> {
        let mut packets = vec![];
        for name in self.services.keys().take(40) {
            if !self.servers.contains_key(name) {
                packets.push(question(name, SERVER));
            }
            if !self.texts.contains_key(name) {
                packets.push(question(name, TEXT));
            }
            if let Some(device) = name.strip_suffix(COMPANION) {
                let info = format!("{device}{INFO}");
                if !self.texts.contains_key(&info) {
                    packets.push(question(&info, TEXT));
                }
            }
        }
        packets
    }

    /// Everything that can be controlled, or only Apple TVs: Macs and iPads announce the service too.
    fn found(&self, only_television: bool) -> Vec<Device> {
        let mut found: Vec<Device> = vec![];
        for (service, shown) in &self.services {
            let Some(device) = service.strip_suffix(COMPANION) else { continue };
            let Some((host, port, from)) = self.servers.get(service).filter(|(_, port, _)| *port != 0) else { continue };
            let nothing = BTreeMap::new();
            let of = |service: &str| self.texts.get(&format!("{device}{service}")).unwrap_or(&nothing);
            let (own, airplay, info) = (of(COMPANION), of(AIRPLAY), of(INFO));
            let property = |key: &str| airplay.get(key).or(own.get(key)).filter(|value| !value.is_empty());
            let model = info.get("model").or(property("model")).or(property("rpmd")).cloned().unwrap_or_default();
            if only_television && !(model.starts_with('J') || model.starts_with("AppleTV")) {
                continue;
            }
            let address = self.addresses.get(host).map_or(*from, |ip| IpAddr::V4(*ip)).to_string();
            let shown = ui::clean_line(shown, 200);
            let mut ids: Vec<String> = ["rpmrtid", "deviceid", "macaddress"].iter().filter_map(|key| property(key)).map(|id| ui::clean_line(id, 100)).collect();
            if ids.is_empty() {
                ids.push(shown.clone());
            }
            found.push(Device { name: if shown.is_empty() { address.clone() } else { shown }, address, port: *port, model: ui::clean_line(&model, 100), ids });
        }
        found
    }
}

/// One socket per address of this computer: with a VPN or a virtual network, the question would
/// otherwise go out on only one of them.
async fn sockets() -> Vec<Arc<UdpSocket>> {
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
        sockets.extend(UdpSocket::bind((address, 0)).await.ok().map(Arc::new));
    }
    sockets
}

/// The devices that answer within this time.
#[cfg(not(feature = "fixture-network"))]
pub async fn scan(time: Duration, only_television: bool) -> Result<Vec<Device>, String> {
    search(time, only_television).await
}

/// Tests put the devices into a variable instead.
#[cfg(feature = "fixture-network")]
pub async fn scan(_: Duration, only_television: bool) -> Result<Vec<Device>, String> {
    let given: Value = serde_json::from_str(&std::env::var("TEZBAR_TEST_APPLE_TVS").unwrap_or_default()).unwrap_or_default();
    let television = |device: &Device| !only_television || device.model.starts_with('J');
    Ok(crate::kit::array(&given).iter().filter_map(Device::read).filter(television).collect())
}

async fn search(time: Duration, only_television: bool) -> Result<Vec<Device>, String> {
    let sockets = sockets().await;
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
    for round in 1..=4 {
        let mut packets = vec![question(COMPANION, POINTER), question(AIRPLAY, POINTER)];
        packets.extend(answers.missing());
        for socket in &sockets {
            for packet in &packets {
                sent |= socket.send_to(packet, GROUP).await.is_ok();
            }
        }
        while let Ok(Some((packet, from))) = timeout_at(start + time * round / 4, receive.recv()).await {
            answers.read(&packet, from);
        }
    }
    if sent { Ok(answers.found(only_television)) } else { Err("This computer is not connected to a network".into()) }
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

    fn announced(device: &str, model: &str) -> Vec<Vec<u8>> {
        let service = [device, "_companion-link", "_tcp", "local"];
        let mut server = vec![0, 0, 0, 0];
        server.extend(49153u16.to_be_bytes());
        server.extend(name(&["tv", "local"]));
        let model = format!("model={model}");
        let mut info = vec![model.len() as u8];
        info.extend(model.as_bytes());
        vec![
            record(name(&["_companion-link", "_tcp", "local"]), POINTER, name(&service)),
            record(name(&service), SERVER, server),
            record(name(&service), TEXT, b"\x0drpMRtID=AB-12\x05rpFl=".to_vec()),
            record(name(&[device, "_device-info", "_tcp", "local"]), TEXT, info),
            record(name(&["TV", "local"]), ADDRESS, vec![192, 168, 1, 30]),
        ]
    }

    #[test]
    fn answers_become_devices() {
        let here: IpAddr = "10.0.0.9".parse().unwrap();
        let mut answers = Answers::default();
        for packet in [answer(&announced("Гостиная 2.0 🙂", "J305AP")), answer(&announced("Mac", "Mac14,2"))] {
            answers.read(&packet, here).unwrap();
            for end in 0..packet.len() {
                assert!(Answers::default().read(&packet[..end], here).is_none(), "{end}");
            }
        }
        let found = answers.found(true);
        let ids = vec!["AB-12".to_owned()];
        assert_eq!(found, [Device { name: "Гостиная 2.0 🙂".into(), address: "192.168.1.30".into(), port: 49153, model: "J305AP".into(), ids }]);
        assert_eq!(answers.found(false).len(), 2);
        assert!(answers.missing().is_empty());
        assert_eq!(Device::read(&found[0].json()).as_ref(), Some(&found[0]));
    }

    #[test]
    fn what_was_not_told_is_asked_for() {
        let here: IpAddr = "10.0.0.9".parse().unwrap();
        let mut answers = Answers::default();
        answers.read(&answer(&announced("A.b", "J1")[..1]), here).unwrap();
        assert_eq!((answers.missing().len(), answers.found(true).len()), (3, 0));
        // The dot belongs to the name of the device.
        assert_eq!(&question("a.b._companion-link._tcp.local", TEXT)[12..16], b"\x03a.b");
        let mut circle = answer(&[]);
        circle[7] = 1;
        circle.extend([0xc0, 12, 0, 12, 0, 1]);
        assert!(Answers::default().read(&circle, here).is_none());
        assert!(Answers::default().read(&question(COMPANION, POINTER), here).is_none());
    }

    #[test]
    fn the_same_device_is_recognized() {
        let of = |name: &str, address: &str, ids: &[&str]| Device { name: name.into(), address: address.into(), port: 1, model: String::new(), ids: ids.iter().map(|id| (*id).to_owned()).collect() };
        let saved = of("TV", "10.0.0.1", &["AB-12", "TV"]);
        assert_eq!([of("X", "10.0.0.2", &["ab-12"]), of("X", "10.0.0.1", &[]), of("TV", "10.0.0.2", &[]), of("X", "10.0.0.2", &[])].map(|other| saved.likeness(&other)), [3, 2, 1, 0]);
        assert_eq!(Device::read(&json!({"address": "10.0.0.1", "port": 70000})), None);
    }
}
