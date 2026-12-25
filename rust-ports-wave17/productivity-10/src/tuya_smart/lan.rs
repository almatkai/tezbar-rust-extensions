//! Tuya devices also listen on the local network. This is used when the cloud refuses to help.
//!
//! A device is asked what it shows first. Only if that fits what the cloud last reported is the one
//! change sent, once. From that moment on nothing is tried again, whatever happens.
use crate::kit::text;
use aes::{
    cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit},
    Aes128,
};
use aes_gcm::{
    aead::{Aead, Payload},
    Aes128Gcm,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use serde_json::{json, Value};
use sha2::Sha256;
use std::{net::SocketAddr, time::Duration};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpStream, time::timeout};

/// What devices speak, the most common first. Nothing in the cloud tells which one it is.
const VERSIONS: [&str; 4] = ["3.3", "3.4", "3.5", "3.1"];
const PATIENCE: Duration = Duration::from_secs(4);
/// The state of a device is far smaller.
const LARGEST: usize = 64 * 1024;

const START: u32 = 3;
const FINISH: u32 = 5;
const CONTROL: u32 = 7;
const STATUS: u32 = 8;
const QUERY: u32 = 10;
const CONTROL_NEW: u32 = 13;
const QUERY_NEW: u32 = 16;

type Key = [u8; 16];

/// Why a change did not happen, or that nobody knows.
#[derive(Debug)]
pub struct Miss {
    pub message: String,
    /// It was sent, but the device did not say what became of it.
    pub unsure: bool,
}

impl From<&str> for Miss {
    fn from(message: &str) -> Self {
        Self { message: message.into(), unsure: false }
    }
}

/// The number of a data point in the standard set of Tuya. The cloud knows only names.
pub fn index(code: &str) -> Option<u32> {
    if let Some(number) = code.strip_prefix("switch_").and_then(|n| n.parse().ok()) {
        return (number > 0).then_some(number);
    }
    Some(match code {
        "switch" | "control" => 1,
        "bright_value" | "percent_control" => 2,
        "temp_value" => 3,
        "colour_data" => 5,
        "switch_led" => 20,
        "work_mode" => 21,
        "bright_value_v2" => 22,
        "temp_value_v2" => 23,
        "colour_data_v2" => 24,
        "scene_data_v2" => 25,
        _ => return None,
    })
}

fn number(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |sum, byte| (sum << 8) | u32::from(*byte))
}

fn crc(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |mut sum, byte| {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = if sum & 1 == 1 { (sum >> 1) ^ 0xedb8_8320 } else { sum >> 1 };
        }
        sum
    })
}

fn mac(key: &Key, data: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes keys of any length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// Encrypts whole blocks.
fn lock(key: &Key, mut data: Vec<u8>) -> Vec<u8> {
    let cipher = Aes128::new(&(*key).into());
    for block in data.as_chunks_mut::<16>().0 {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    data
}

fn padded(mut data: Vec<u8>) -> Vec<u8> {
    let missing = 16 - data.len() % 16;
    data.extend(std::iter::repeat_n(u8::try_from(missing).unwrap_or(16), missing));
    data
}

/// The text inside, if the key fits.
fn unlock(key: &Key, data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return None;
    }
    let cipher = Aes128::new(&(*key).into());
    let mut data = data.to_vec();
    for block in data.as_chunks_mut::<16>().0 {
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
    }
    let count = usize::from(*data.last()?);
    let end = data.len().checked_sub(count).filter(|_| (1..=16).contains(&count))?;
    data[end..].iter().all(|byte| usize::from(*byte) == count).then(|| data[..end].to_vec())
}

struct Frame {
    command: u32,
    /// 0 when the device agrees.
    code: u32,
    /// The device spoke as its version does. Complaints come without encryption.
    proper: bool,
    data: Vec<u8>,
}

impl Frame {
    /// The data points in this message. A state told in the way of another version does not count:
    /// the device would not understand the change either.
    fn points(&self) -> Option<Value> {
        if !self.proper {
            return None;
        }
        let message: Value = serde_json::from_slice(&self.data).ok()?;
        let inner = if message["data"].is_object() { &message["data"] } else { &message };
        Some(inner["dps"].clone()).filter(Value::is_object)
    }
}

struct Cipher {
    version: &'static str,
    key: Key,
}

impl Cipher {
    /// Version 3.4 and 3.5 agree on a new key for every connection.
    fn modern(&self) -> bool {
        self.version > "3.3"
    }

    /// Some messages carry the version in front.
    fn marked(&self, command: u32, data: Vec<u8>) -> Vec<u8> {
        if matches!(command, START | FINISH | QUERY | QUERY_NEW) {
            return data;
        }
        [self.version.as_bytes(), &[0; 12], &data].concat()
    }

    fn sign(&self, text: &str) -> String {
        let mut hash = Md5::new();
        hash.update(format!("data={text}||lpv={}||", self.version));
        hash.update(self.key);
        hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>()[8..24].to_owned()
    }

    /// A whole message. `code` stands in front of answers only; `iv` counts for version 3.5.
    fn seal(&self, sequence: u32, command: u32, code: &[u8], data: &[u8], iv: [u8; 12]) -> Vec<u8> {
        let size = |length: usize| u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes();
        let numbers = [sequence.to_be_bytes(), command.to_be_bytes()].concat();
        if self.version == "3.5" {
            let plain = [code, &self.marked(command, data.to_vec())].concat();
            let head = [&[0, 0][..], &numbers, &size(plain.len() + 28)].concat();
            // It fails only for texts of many gigabytes.
            let hidden = Aes128Gcm::new(&self.key.into()).encrypt(&iv.into(), Payload { msg: &plain, aad: &head }).unwrap_or_default();
            return [&[0, 0, 0x66, 0x99][..], &head, &iv, &hidden, &[0, 0, 0x99, 0x66]].concat();
        }
        let body = match self.version {
            "3.4" => lock(&self.key, padded(self.marked(command, data.to_vec()))),
            "3.3" => self.marked(command, lock(&self.key, padded(data.to_vec()))),
            _ if command == CONTROL => {
                let text = STANDARD.encode(lock(&self.key, padded(data.to_vec())));
                format!("{}{}{text}", self.version, self.sign(&text)).into_bytes()
            }
            _ => data.to_vec(),
        };
        let trailer = if self.modern() { 36 } else { 8 };
        let mut frame = [&[0, 0, 0x55, 0xaa][..], &numbers, &size(code.len() + body.len() + trailer), code, &body].concat();
        if self.modern() {
            frame.extend(mac(&self.key, &frame));
        } else {
            frame.extend(crc(&frame).to_be_bytes());
        }
        frame.extend([0, 0, 0xaa, 0x55]);
        frame
    }

    /// Takes one message apart. `head` holds what stands before the counted part.
    fn open(&self, head: &[u8], rest: &[u8]) -> Result<Frame, &'static str> {
        const BROKEN: &str = "The device sent something that could not be read";
        // Answers start with a code of four bytes, of which the first three are zero.
        let split = |data: &[u8]| match data.split_at_checked(4) {
            Some((code, rest)) if code[..3] == [0, 0, 0] => (number(code), rest.to_vec()),
            _ => (0, data.to_vec()),
        };
        let mark = |data: Vec<u8>| if data.starts_with(self.version.as_bytes()) { data.get(15..).unwrap_or_default().to_vec() } else { data };
        if head.len() == 18 {
            let (iv, hidden) = rest.split_at_checked(12).ok_or(BROKEN)?;
            let hidden = hidden.strip_suffix(&[0, 0, 0x99, 0x66]).ok_or(BROKEN)?;
            let plain = Aes128Gcm::new(&self.key.into()).decrypt(GenericArray::from_slice(iv), Payload { msg: hidden, aad: &head[4..] });
            let (code, data) = split(&plain.map_err(|_| BROKEN)?);
            return Ok(Frame { command: number(&head[10..14]), code, proper: true, data: mark(data) });
        }
        let end = rest.len().checked_sub(if self.modern() { 36 } else { 8 }).ok_or(BROKEN)?;
        let (body, trailer) = rest.split_at(end);
        let whole = [head, body].concat();
        let sum = if self.modern() { mac(&self.key, &whole).to_vec() } else { crc(&whole).to_be_bytes().to_vec() };
        if *trailer != [&sum[..], &[0, 0, 0xaa, 0x55]].concat() {
            return Err(BROKEN);
        }
        let (code, body) = split(body);
        let data = if self.modern() {
            unlock(&self.key, &body).map(mark)
        } else if self.version == "3.3" {
            unlock(&self.key, &mark(body.clone()))
        } else if body.starts_with(b"3.1") {
            body.get(19..).and_then(|text| STANDARD.decode(text).ok()).and_then(|body| unlock(&self.key, &body))
        } else {
            // Version 3.1 encrypts only changes.
            Some(body.clone())
        };
        Ok(Frame { command: number(&head[8..12]), code, proper: data.is_some(), data: data.unwrap_or(body) })
    }
}

fn random<const N: usize>() -> Result<[u8; N], Miss> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random numbers")?;
    Ok(bytes)
}

struct Link {
    stream: TcpStream,
    cipher: Cipher,
    sequence: u32,
}

impl Link {
    async fn write(&mut self, command: u32, data: &[u8]) -> Result<(), Miss> {
        self.sequence += 1;
        let frame = self.cipher.seal(self.sequence, command, &[], data, random()?);
        match timeout(PATIENCE, self.stream.write_all(&frame)).await {
            Ok(Ok(())) => Ok(()),
            _ => Err("The connection to the device broke".into()),
        }
    }

    async fn read(&mut self) -> Result<Frame, Miss> {
        const BROKE: &str = "The device closed the connection";
        let mut head = vec![0; 16];
        self.stream.read_exact(&mut head).await.map_err(|_| BROKE)?;
        let rest = match number(&head[..4]) {
            0x55aa => number(&head[12..]),
            0x6699 => {
                let mut more = [0; 2];
                self.stream.read_exact(&mut more).await.map_err(|_| BROKE)?;
                head.extend(more);
                number(&head[14..]).saturating_add(4)
            }
            _ => return Err("This is not a Tuya device".into()),
        };
        let rest = usize::try_from(rest).ok().filter(|length| *length <= LARGEST).ok_or("The answer of the device is too long")?;
        let mut body = vec![0; rest];
        self.stream.read_exact(&mut body).await.map_err(|_| BROKE)?;
        Ok(self.cipher.open(&head, &body)?)
    }

    async fn open(mut self) -> Result<Self, Miss> {
        if !self.cipher.modern() {
            return Ok(self);
        }
        const REFUSED: &str = "The device did not accept the saved key";
        let mine: Key = random()?;
        self.write(START, &mine).await?;
        let answer = timeout(PATIENCE, self.read()).await.map_err(|_| REFUSED)??;
        let (theirs, proof) = answer.data.split_at_checked(16).ok_or(REFUSED)?;
        if proof != mac(&self.cipher.key, &mine) {
            return Err(REFUSED.into());
        }
        self.write(FINISH, &mac(&self.cipher.key, theirs)).await?;
        let mut mixed = mine;
        mixed.iter_mut().zip(theirs).for_each(|(a, b)| *a ^= b);
        let nonce = GenericArray::from_slice(&mine[..12]);
        let session = match self.cipher.version {
            "3.4" => lock(&self.cipher.key, mixed.to_vec()),
            _ => Aes128Gcm::new(&self.cipher.key.into()).encrypt(nonce, &mixed[..]).unwrap_or_default(),
        };
        self.cipher.key = session.get(..16).and_then(|key| key.try_into().ok()).ok_or(REFUSED)?;
        Ok(self)
    }

    /// All data points the device tells about.
    async fn points(&mut self, id: &str) -> Result<Value, Miss> {
        let now = chrono::Utc::now().timestamp().to_string();
        let question = json!({"gwId": id, "devId": id, "uid": id, "t": now, "dps": {}});
        self.write(if self.cipher.modern() { QUERY_NEW } else { QUERY }, question.to_string().as_bytes()).await?;
        let answer = async {
            loop {
                let frame = self.read().await?;
                if let Some(points) = frame.points() {
                    return Ok(points);
                }
                if matches!(frame.command, QUERY | QUERY_NEW) {
                    return Err(Miss::from("The device does not tell its state"));
                }
            }
        };
        timeout(PATIENCE, answer).await.unwrap_or_else(|_| Err("The device did not answer".into()))
    }

    /// Sends the change. Afterwards every problem means that the outcome is not known, except a
    /// refusal by the device. Gives back what the device reports for this data point.
    async fn set(&mut self, id: &str, index: &str, value: &Value) -> Result<Option<Value>, Miss> {
        let now = chrono::Utc::now().timestamp();
        let mut order = json!({"devId": id, "gwId": id, "uid": "", "dps": {index: value}});
        if !self.cipher.modern() {
            order["t"] = json!(now);
        } else {
            order["ctype"] = json!(0);
            order = json!({"protocol": 5, "t": now, "data": order});
        }
        let unknown = || Miss { message: "The device did not confirm the change, so it may or may not have happened. Look before trying again.".into(), unsure: true };
        self.write(if self.cipher.modern() { CONTROL_NEW } else { CONTROL }, order.to_string().as_bytes()).await.map_err(|_| unknown())?;
        let (mut agreed, mut wait) = (false, PATIENCE);
        while let Ok(frame) = timeout(wait, self.read()).await {
            let Ok(frame) = frame else { break };
            let point = frame.points().map(|points| points[index].clone()).filter(|point| !point.is_null());
            match frame.command {
                CONTROL | CONTROL_NEW if frame.code != 0 => return Err("The device refused the change".into()),
                CONTROL | CONTROL_NEW | STATUS if point.is_some() => return Ok(point),
                CONTROL | CONTROL_NEW => (agreed, wait) = (true, Duration::from_millis(700)),
                _ => {}
            }
        }
        if !agreed {
            return Err(unknown());
        }
        Ok(self.points(id).await.ok().map(|points| points[index].clone()).filter(|point| !point.is_null()))
    }
}

pub struct Device<'a> {
    pub address: SocketAddr,
    pub id: &'a str,
    pub key: &'a str,
}

/// Changes the data point `index`, which has the value `expected` as far as the cloud knows.
pub async fn send(device: &Device<'_>, index: u32, expected: &Value, value: &Value) -> Result<Option<Value>, Miss> {
    let key: Key = device.key.as_bytes().try_into().map_err(|_| "The key of this device cannot be used")?;
    let index = index.to_string();
    let mut last = Miss::from("The device did not answer");
    for version in VERSIONS {
        // Without a connection there is no point in trying the other versions.
        let Ok(Ok(stream)) = timeout(PATIENCE, TcpStream::connect(device.address)).await else {
            return Err("The device cannot be reached in this network".into());
        };
        let link = Link { stream, cipher: Cipher { version, key }, sequence: 0 }.open().await;
        let (mut link, points) = match link {
            Err(miss) => {
                last = miss;
                continue;
            }
            Ok(mut link) => match link.points(device.id).await {
                Ok(points) => (link, points),
                Err(miss) => {
                    last = miss;
                    continue;
                }
            },
        };
        if !same(&points[&index], expected) {
            return Err("The device numbers its functions differently, or its state changed meanwhile. Nothing was sent.".into());
        }
        return link.set(device.id, &index, value).await;
    }
    Err(last)
}

pub fn same(a: &Value, b: &Value) -> bool {
    (a == b && !a.is_null()) || a.as_f64().is_some_and(|a| b.as_f64() == Some(a))
}

/// The address of the device, if it lies in a home network. The cloud often knows only the public
/// address of the router, where nothing should be sent.
#[cfg(not(feature = "fixture-network"))]
pub fn address(route: &Value) -> Option<SocketAddr> {
    let ip: std::net::Ipv4Addr = text(route, "ip").parse().ok()?;
    (ip.is_private() || ip.is_link_local()).then(|| SocketAddr::from((ip, 6668)))
}

/// Test builds talk to a device on this computer only.
#[cfg(feature = "fixture-network")]
pub fn address(route: &Value) -> Option<SocketAddr> {
    let port = std::env::var("TEZBAR_PORT_FIXTURE_TUYA_PORT").ok()?.parse::<u16>().ok()?;
    (!text(route, "ip").is_empty()).then(|| SocketAddr::from(([127, 0, 0, 1], port)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    const KEY: &str = "bbe88b3f4106d354";

    fn cipher(version: &'static str) -> Cipher {
        Cipher { version, key: KEY.as_bytes().try_into().unwrap() }
    }

    fn reread(cipher: &Cipher, frame: &[u8]) -> Result<Frame, &'static str> {
        let (head, rest) = frame.split_at(if cipher.version == "3.5" { 18 } else { 16 });
        cipher.open(head, rest)
    }

    #[test]
    fn known_values() {
        assert_eq!(crc(b"123456789"), 0xcbf4_3926);
        // Published with the tests of the open implementation this protocol is known from.
        let known = "3.133ed3d4a21effe90zrA8OK3r3JMiUXpXDWauNppY4Am2c8rZ6sb4Yf15MjM8n5ByDx+QWeCZtcrPqddxLrhm906bSKbQAFtT1uCp+zP5AxlqJf5d0Pp2OxyXyjg=";
        let old = cipher("3.1");
        assert_eq!(old.sign(&known[19..]), known[3..19]);
        let text = unlock(&old.key, &STANDARD.decode(&known[19..]).unwrap()).unwrap();
        assert!(serde_json::from_slice::<Value>(&text).unwrap()["dps"].is_object());
        let sealed = old.seal(1, CONTROL, &[], &text, [0; 12]);
        assert_eq!(&sealed[16..sealed.len() - 8], known.as_bytes());
        assert_eq!(reread(&old, &sealed).unwrap().data, text);
        assert_eq!(STANDARD.encode(lock(&old.key, padded(b"gw id invalid".to_vec()))), "rt1hJFzMJPF3x9UhPTCiXw==");
        let codes = ["switch_1", "switch_0", "switch_x", "switch", "switch_led", "bright_value_v2", "percent_control", "doorbell"];
        assert_eq!(codes.map(index), [Some(1), None, None, Some(1), Some(20), Some(22), Some(2), None]);
    }

    #[test]
    fn every_version_reads_what_it_writes() {
        for version in VERSIONS {
            let cipher = cipher(version);
            for command in [START, CONTROL, STATUS, QUERY, QUERY_NEW] {
                for code in [&[][..], &[0, 0, 0, 0], &[0, 0, 0, 1]] {
                    let frame = cipher.seal(7, command, code, b"{\"dps\":{\"1\":true}}", [9; 12]);
                    let read = reread(&cipher, &frame).unwrap();
                    assert_eq!((read.command, read.code), (command, u32::from(code.last().copied().unwrap_or(0))), "{version}");
                    assert_eq!(read.points().unwrap(), json!({"1": true}), "{version} {command}");
                }
            }
            // One wrong bit anywhere, or a cut, is noticed and never panics.
            let frame = cipher.seal(7, CONTROL, &[], b"{}", [9; 12]);
            for at in [4, frame.len() / 2, frame.len() - 5, frame.len() - 1] {
                let mut wrong = frame.clone();
                wrong[at] ^= 1;
                assert!(reread(&cipher, &wrong).is_err(), "{version} {at}");
            }
            for length in 18..frame.len() {
                assert!(reread(&cipher, &frame[..length]).is_err());
            }
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mood {
        Fine,
        Refuses,
        Silent,
    }

    /// A device that takes one version and counts the changes it gets.
    async fn device(version: &'static str, mood: Mood) -> (SocketAddr, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let door = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = door.local_addr().unwrap();
        let (send, receive) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut points = json!({"1": false, "2": 25});
            while let Ok((stream, _)) = door.accept().await {
                let mut link = Link { stream, cipher: cipher(version), sequence: 0 };
                let mut nonces = ([0; 16], [5; 16]);
                while let Ok(frame) = link.read().await {
                    let (code, answer) = match frame.command {
                        START => {
                            nonces.0 = frame.data[..].try_into().unwrap();
                            ([0; 4], [&nonces.1[..], &mac(&link.cipher.key, &nonces.0)].concat())
                        }
                        FINISH => {
                            assert_eq!(frame.data, mac(&link.cipher.key, &nonces.1));
                            let mixed: Vec<u8> = nonces.0.iter().zip(nonces.1).map(|(a, b)| a ^ b).collect();
                            let key = match version {
                                "3.4" => lock(&link.cipher.key, mixed),
                                _ => Aes128Gcm::new(&link.cipher.key.into()).encrypt(GenericArray::from_slice(&nonces.0[..12]), &mixed[..]).unwrap(),
                            };
                            link.cipher.key = key[..16].try_into().unwrap();
                            continue;
                        }
                        // Asked in the words of another version.
                        QUERY if !frame.data.starts_with(b"{") => ([0; 4], b"json obj data unvalid".to_vec()),
                        QUERY | QUERY_NEW => ([0; 4], json!({"dps": points}).to_string().into_bytes()),
                        _ => {
                            let order: Value = serde_json::from_slice(&frame.data).unwrap();
                            let wanted = if version > "3.3" { &order["data"]["dps"] } else { &order["dps"] };
                            send.send(wanted.clone()).unwrap();
                            match mood {
                                Mood::Silent => continue,
                                Mood::Refuses => ([0, 0, 0, 1], vec![]),
                                Mood::Fine => {
                                    points["1"] = wanted["1"].clone();
                                    ([0; 4], vec![])
                                }
                            }
                        }
                    };
                    let command = if frame.command == START { 4 } else { frame.command };
                    let reply = link.cipher.seal(1, command, &code, &answer, [3; 12]);
                    link.stream.write_all(&reply).await.unwrap();
                }
            }
        });
        (address, receive)
    }

    async fn turn_on(address: SocketAddr, expected: Value) -> Result<Option<Value>, Miss> {
        send(&Device { address, id: "device", key: KEY }, 1, &expected, &json!(true)).await
    }

    #[tokio::test]
    async fn a_change_is_sent_once_and_the_device_reports_it() {
        for version in VERSIONS {
            let (address, mut orders) = device(version, Mood::Fine).await;
            assert_eq!(turn_on(address, json!(false)).await.unwrap(), Some(json!(true)), "{version}");
            assert_eq!(orders.try_recv().unwrap(), json!({"1": true}));
            assert!(orders.try_recv().is_err(), "{version} was asked twice");
        }
    }

    #[test]
    fn a_state_told_as_another_version_does_not_count() {
        let state = b"{\"dps\":{\"1\":true}}";
        let frame = cipher("3.1").seal(1, QUERY, &[0; 4], state, [0; 12]);
        assert!(reread(&cipher("3.1"), &frame).unwrap().points().is_some());
        let read = reread(&cipher("3.3"), &frame).unwrap();
        assert!(read.data == state && read.points().is_none());
        assert!(reread(&cipher("3.1"), &cipher("3.3").seal(1, QUERY, &[0; 4], state, [0; 12])).unwrap().points().is_none());
    }

    #[tokio::test]
    async fn an_unexpected_state_stops_the_change() {
        let (address, mut orders) = device("3.3", Mood::Fine).await;
        for expected in [json!(true), json!("false"), json!(0), Value::Null] {
            let miss = turn_on(address, expected).await.unwrap_err();
            assert!(!miss.unsure && miss.message.contains("Nothing was sent"), "{miss:?}");
        }
        let miss = send(&Device { address, id: "device", key: "short" }, 1, &json!(false), &json!(true)).await.unwrap_err();
        assert!(!miss.unsure && !miss.message.contains("short"));
        assert!(orders.try_recv().is_err());
    }

    #[tokio::test]
    async fn without_a_confirmation_nothing_is_tried_again() {
        for (mood, unsure) in [(Mood::Silent, true), (Mood::Refuses, false)] {
            let (address, mut orders) = device("3.4", mood).await;
            assert_eq!(turn_on(address, json!(false)).await.unwrap_err().unsure, unsure);
            assert!(orders.try_recv().is_ok() && orders.try_recv().is_err());
        }
    }

    #[cfg(not(feature = "fixture-network"))]
    #[test]
    fn only_home_networks_are_used() {
        for (ip, used) in [("192.168.1.9", true), ("10.0.0.2", true), ("203.0.113.7", false), ("127.0.0.1", false), ("", false), ("home.example", false)] {
            assert_eq!(address(&json!({"ip": ip})).is_some(), used, "{ip}");
        }
    }
}
