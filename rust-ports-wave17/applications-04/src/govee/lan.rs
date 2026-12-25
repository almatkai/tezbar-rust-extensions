//! Govee's "LAN Control": small JSON messages over UDP. Lights answer a search on one fixed port of
//! this computer and take commands on another one of theirs. Commands are not answered.
use super::{colors::{self, Rgb}, State};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{net::{IpAddr, SocketAddr}, time::Duration};
use tezbar_port_kit::ui::{clean_line, text};
use tokio::{net::UdpSocket, sync::Mutex, time::{sleep, timeout_at, Instant}};

/// Between two searches; messages get lost.
const AGAIN: Duration = Duration::from_millis(500);
const MOST: usize = 200;

/// Models that take colours for single segments over the network, and how many segments they have.
/// Known from govee-local-api, which Home Assistant uses.
const SEGMENTS: &[(u64, &str)] = &[
    (2, "H7093"),
    (3, "H60B1 H60B2 H60C1 H70B5"),
    (4, "H61F2 H7078"),
    (5, "H6042 H612F H808A"),
    (6, "H6088"),
    (7, "H16C0 H6076 H610E H610F"),
    (8, "H6072 H8072"),
    (9, "H705D H805C"),
    (10, "H6043 H6046 H6047 H612C H619A H619B H619C H619D H619E H61F5 H70C4 H70C5 H70C7 H70D1 H70D2 H80C5"),
    (11, "H60A4"),
    (12, "H6039 H6087 H6167 H61E5"),
    (13, "H607C H60A1"),
    (14, "H6640 H6641 H6671 H80A1"),
    (15, "H6048 H6069 H608B H6169 H616D H618A H618C H618E H618F H61A2 H61B3 H61B8 H61D3 H61E6 H61F6 H7025 H7026 H702A H7039 H7052 H705E H705F H7076 H70A1 H70A3"),
];

pub fn segments(model: &str) -> Option<u64> {
    SEGMENTS.iter().find(|(_, models)| models.split(' ').any(|known| known == model)).map(|(count, _)| *count)
}

pub struct Found {
    pub id: String,
    pub model: String,
    pub ip: IpAddr,
    /// `None` until the light has told it.
    pub state: Option<State>,
}

struct Ports {
    search: SocketAddr,
    listen: SocketAddr,
    control: u16,
}

#[cfg(not(feature = "fixture-network"))]
fn ports() -> Option<Ports> {
    Some(Ports { search: ([239, 255, 255, 250], 4001).into(), listen: ([0, 0, 0, 0], 4002).into(), control: 4003 })
}

/// Test builds reach only the lamp of the test, on this computer.
#[cfg(feature = "fixture-network")]
fn ports() -> Option<Ports> {
    let numbers: Vec<u16> = std::env::var("TEZBAR_W17_GOVEE").ok()?.split(',').filter_map(|port| port.parse().ok()).collect();
    let [search, listen, control] = numbers[..] else { return None };
    Some(Ports { search: ([127, 0, 0, 1], search).into(), listen: ([127, 0, 0, 1], listen).into(), control })
}

fn message(command: &str, data: Value) -> Vec<u8> {
    json!({"msg": {"cmd": command, "data": data}}).to_string().into_bytes()
}

/// Takes one answer into the list. Only what belongs to a known light or names a new one counts.
fn take(found: &mut Vec<Found>, bytes: &[u8], from: IpAddr) -> bool {
    let answer: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let (kind, data) = (text(&answer["msg"], "cmd"), &answer["msg"]["data"]);
    match kind {
        "scan" => {
            let (id, model) = (clean_line(text(data, "device"), 100), clean_line(text(data, "sku"), 40));
            if id.is_empty() || model.is_empty() {
                return false;
            }
            if let Some(light) = found.iter_mut().find(|light| light.id.eq_ignore_ascii_case(&id)) {
                // The router may have given it another address.
                return std::mem::replace(&mut light.ip, from) != from;
            }
            let room = found.len() < MOST;
            if room {
                found.push(Found { id, model, ip: from, state: None });
            }
            room
        }
        "devStatus" => {
            let Some(light) = found.iter_mut().find(|light| light.ip == from) else { return false };
            let part = |name: &str| data["color"][name].as_f64().unwrap_or_default();
            let kelvin = data["colorTemInKelvin"].as_u64().and_then(|kelvin| u32::try_from(kelvin).ok()).unwrap_or_default();
            let brightness = data["brightness"].as_u64().unwrap_or_default().min(100) as u8;
            light.state = Some(State { on: data["onOff"] == 1, brightness, color: colors::from_parts(["r", "g", "b"].map(part)), kelvin });
            true
        }
        _ => false,
    }
}

/// Looks for lights and asks each one for its state. `known` ones are asked right away. It ends when
/// all have answered and nothing new was heard for the time of `quiet`, at the latest after `longest`.
pub async fn look(known: Vec<Found>, longest: Duration, quiet: Duration) -> Result<Vec<Found>, String> {
    // Only one can listen on the port.
    static ONE: Mutex<()> = Mutex::const_new(());
    let _one = ONE.lock().await;
    let Some(ports) = ports() else { return Ok(known) };
    let socket = UdpSocket::bind(ports.listen).await.map_err(|_| "Port 4002 of this computer, where Govee lights answer, is used by another program. Close other programs that control Govee lights.")?;
    let (mut found, mut buffer) = (known, [0; 4096]);
    let start = Instant::now();
    let (end, mut news, mut next) = (start + longest, start, start);
    loop {
        let now = Instant::now();
        let settled = !found.is_empty() && found.iter().all(|light| light.state.is_some()) && now >= news + quiet;
        if now >= end || settled {
            return Ok(found);
        }
        if now >= next {
            // Without a network nothing is sent, and nothing will be found.
            let _ = socket.send_to(&message("scan", json!({"account_topic": "reserve"})), ports.search).await;
            for light in found.iter().filter(|light| light.state.is_none()) {
                let _ = socket.send_to(&message("devStatus", json!({})), (light.ip, ports.control)).await;
            }
            next = now + AGAIN;
        }
        let until = end.min(next).min(if news + quiet > now { news + quiet } else { next });
        match timeout_at(until, socket.recv_from(&mut buffer)).await {
            Ok(Ok((length, from))) => {
                let before = found.len();
                if take(&mut found, &buffer[..length], from.ip()) {
                    news = Instant::now();
                }
                if found.len() > before {
                    let _ = socket.send_to(&message("devStatus", json!({})), (from.ip(), ports.control)).await;
                }
            }
            // Windows reports a closed port at the other end here.
            Ok(Err(_)) => sleep(Duration::from_millis(10)).await,
            Err(_) => {}
        }
    }
}

async fn send(ip: IpAddr, messages: Vec<Vec<u8>>, pause: Duration) -> Result<(), String> {
    let ports = ports().ok_or("There is no network")?;
    let sent = async {
        let socket = UdpSocket::bind(if ip.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).await?;
        let mut messages = messages.into_iter().peekable();
        while let Some(message) = messages.next() {
            socket.send_to(&message, (ip, ports.control)).await?;
            if messages.peek().is_some() {
                sleep(pause).await;
            }
        }
        Ok::<(), std::io::Error>(())
    };
    sent.await.map_err(|_| "The light could not be reached over the network".into())
}

pub async fn power(ip: IpAddr, on: bool) -> Result<(), String> {
    send(ip, vec![message("turn", json!({"value": u8::from(on)}))], Duration::ZERO).await
}

pub async fn brightness(ip: IpAddr, percent: u8) -> Result<(), String> {
    send(ip, vec![message("brightness", json!({"value": percent}))], Duration::ZERO).await
}

fn color_message(color: Rgb, kelvin: u32) -> Vec<u8> {
    let [r, g, b] = colors::parts(color);
    message("colorwc", json!({"color": {"r": r, "g": g, "b": b}, "colorTemInKelvin": kelvin}))
}

pub async fn color(ip: IpAddr, color: Rgb) -> Result<(), String> {
    send(ip, vec![color_message(color, 0)], Duration::ZERO).await
}

pub async fn white(ip: IpAddr, kelvin: u32) -> Result<(), String> {
    send(ip, vec![color_message(0, kelvin)], Duration::ZERO).await
}

/// Ten steps within half a second.
pub async fn fade(ip: IpAddr, from: Rgb, to: Rgb) -> Result<(), String> {
    let (from, to) = (colors::parts(from), colors::parts(to));
    let step = |step: i32| {
        let part = |index: usize| f64::from(from[index]) + (f64::from(to[index]) - f64::from(from[index])) * f64::from(step) / 10.0;
        color_message(colors::from_parts([part(0), part(1), part(2)]), 0)
    };
    send(ip, (1..=10).map(step).collect(), Duration::from_millis(50)).await
}

/// The light's own Bluetooth packet for one colour on some segments: a head, the colour, the
/// segments as bits and a checksum.
fn packet(color: Rgb, segments: &[u64]) -> [u8; 20] {
    let bits = segments.iter().filter(|segment| **segment < 16).fold(0u16, |bits, segment| bits | 1 << segment);
    let mut packet = [0; 20];
    packet[..4].copy_from_slice(&[0x33, 0x05, 0x15, 0x01]);
    packet[4..7].copy_from_slice(&colors::parts(color));
    packet[12..14].copy_from_slice(&bits.to_le_bytes());
    packet[19] = packet.iter().fold(0, |sum, byte| sum ^ byte);
    packet
}

pub async fn paint(ip: IpAddr, groups: &[(Rgb, Vec<u64>)]) -> Result<(), String> {
    let messages = groups.iter().map(|(color, segments)| message("ptReal", json!({"command": [STANDARD.encode(packet(*color, segments))]}))).collect();
    send(ip, messages, Duration::from_millis(30)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_checked() {
        let (one, two): (IpAddr, IpAddr) = ([10, 0, 0, 1].into(), [10, 0, 0, 2].into());
        let mut found = vec![];
        let scan = br#"{"msg":{"cmd":"scan","data":{"ip":"6.6.6.6","device":"AA:BB","sku":"H6072"}}}"#;
        assert!(take(&mut found, scan, one));
        assert!(!take(&mut found, scan, one), "nothing new");
        assert_eq!((found.len(), found[0].ip), (1, one), "the address the message came from");
        let status = br#"{"msg":{"cmd":"devStatus","data":{"onOff":1,"brightness":180,"color":{"r":255,"g":0,"b":900},"colorTemInKelvin":0}}}"#;
        assert!(!take(&mut found, status, two) && take(&mut found, status, one));
        let state = found[0].state.unwrap();
        assert_eq!((state.on, state.brightness, state.color), (true, 100, 0xFF00FF));
        assert!(take(&mut found, scan, two) && found[0].ip == two);
        for junk in [&b""[..], b"[]", b"{", b"\xff\xfe", br#"{"msg":{"cmd":"scan","data":{"device":5}}}"#, br#"{"msg":7}"#] {
            assert!(!take(&mut found, junk, one));
        }
    }

    #[test]
    fn packets_have_a_checksum() {
        let packet = packet(0xFF8000, &[0, 1, 9]);
        assert_eq!(packet[..7], [0x33, 5, 0x15, 1, 0xFF, 0x80, 0]);
        assert_eq!(packet[12..14], [0b11, 0b10]);
        assert_eq!(packet.iter().fold(0, |sum, byte| sum ^ byte), 0);
    }

    #[test]
    fn models_with_segments_are_known() {
        assert_eq!((segments("H61A2"), segments("H6072"), segments("H6009"), segments("")), (Some(15), Some(8), None, None));
        assert!(SEGMENTS.iter().all(|(count, _)| *count <= 15));
    }
}
