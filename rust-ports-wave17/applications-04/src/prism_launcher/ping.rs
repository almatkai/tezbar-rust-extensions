//! Asking Minecraft servers how many people play, the way the server list of the game does.
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinSet,
};

const PORT: u16 = 25565;
const PATIENCE: Duration = Duration::from_secs(5);
/// Servers asked at the same time, and at most.
const TOGETHER: usize = 8;
const MOST: usize = 200;
const LONGEST: usize = 512 * 1024;

/// What is known by address. Results arrive one by one while the list is already shown.
static KNOWN: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);

fn known<T>(work: impl FnOnce(&mut HashMap<String, Value>) -> T) -> T {
    let mut guard = KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    work(guard.get_or_insert_with(HashMap::new))
}

/// `null` while the server is being asked.
pub fn status(address: &str) -> Value {
    known(|known| known.get(address).cloned().unwrap_or_default())
}

/// Asks all servers in the background. The view is told about every answer.
pub fn ask_all(ctx: &ExtensionContext, mut addresses: Vec<String>) -> Result<(), String> {
    addresses.sort();
    addresses.dedup();
    addresses.truncate(MOST);
    known(|known| addresses.iter().for_each(|address| drop(known.remove(address))));
    let work = ctx.clone();
    ctx.spawn(async move {
        let mut waiting = addresses.into_iter();
        let mut running = JoinSet::new();
        loop {
            while running.len() < TOGETHER {
                let Some(address) = waiting.next() else { break };
                running.spawn(async move { (ask(&address).await, address) });
            }
            match running.join_next().await {
                Some(Ok((answer, address))) => {
                    known(|known| known.insert(address, answer));
                    let _ = work.invalidate();
                }
                Some(Err(_)) => {}
                None => break,
            }
        }
    })
}

async fn ask(address: &str) -> Value {
    for _ in 0..2 {
        if let Ok(Some(answer)) = tokio::time::timeout(PATIENCE, status_of(address)).await {
            return answer;
        }
    }
    json!({"online": false})
}

/// Host and port. An IPv6 address with a port is written in brackets.
fn split(address: &str) -> (String, Option<u16>) {
    let bare = |host: &str| host.trim_start_matches('[').trim_end_matches(']').to_owned();
    match address.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => match port.parse() {
            Ok(port) => (bare(host), Some(port)),
            Err(_) => (bare(address), None),
        },
        _ => (bare(address), None),
    }
}

/// A server without a port may name another machine in the name service.
#[cfg(not(feature = "fixture-network"))]
async fn moved(host: &str) -> Option<(String, u16)> {
    use hickory_resolver::{proto::rr::RecordType, Resolver};
    if host.parse::<std::net::IpAddr>().is_ok() || !host.contains('.') {
        return None;
    }
    let mut builder = Resolver::builder_tokio().ok()?;
    let options = builder.options_mut();
    options.timeout = Duration::from_secs(2);
    options.attempts = 1;
    let resolver = builder.build().ok()?;
    let answer = resolver.lookup(format!("_minecraft._tcp.{}.", host.trim_end_matches('.')).as_str(), RecordType::SRV).await.ok()?;
    let found = answer.answers().iter().filter(|one| one.record_type() == RecordType::SRV).find_map(|one| service(&one.data.to_string()));
    found
}

/// Test builds know no name service, and reach nothing but this computer.
#[cfg(feature = "fixture-network")]
async fn moved(_host: &str) -> Option<(String, u16)> {
    None
}

/// `priority weight port host`
#[cfg(any(test, not(feature = "fixture-network")))]
fn service(record: &str) -> Option<(String, u16)> {
    let mut parts = record.split_whitespace().skip(2);
    let port = parts.next()?.parse().ok()?;
    Some((parts.next()?.trim_end_matches('.').to_owned(), port)).filter(|(host, _)| !host.is_empty())
}

fn number(mut value: usize) -> Vec<u8> {
    let mut out = vec![];
    loop {
        let low = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(low);
            return out;
        }
        out.push(low | 0x80);
    }
}

async fn read_number(stream: &mut TcpStream) -> Option<usize> {
    let mut value = 0;
    for shift in 0..4 {
        let byte = stream.read_u8().await.ok()?;
        value |= usize::from(byte & 0x7f) << (7 * shift);
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn packet(body: &[u8]) -> Vec<u8> {
    [number(body.len()), body.to_vec()].concat()
}

/// A greeting that asks for the status, and the question itself.
fn question(host: &str, port: u16) -> Vec<u8> {
    let name = host.as_bytes();
    // Protocol -1: the version of the game does not matter.
    let greeting = [&[0, 0xff, 0xff, 0xff, 0xff, 0x0f][..], &number(name.len()), name, &port.to_be_bytes(), &[1]].concat();
    [packet(&greeting), packet(&[0])].concat()
}

async fn status_of(address: &str) -> Option<Value> {
    let (mut host, port) = split(address);
    if host.is_empty() || host.len() > 255 {
        return None;
    }
    if cfg!(feature = "fixture-network") && host != "127.0.0.1" {
        return None;
    }
    let mut target = port.unwrap_or(PORT);
    if port.is_none_or(|port| port == PORT) {
        if let Some(place) = moved(&host).await {
            (host, target) = place;
        }
    }
    let mut stream = TcpStream::connect((host.as_str(), target)).await.ok()?;
    stream.write_all(&question(&host, target)).await.ok()?;
    let length = read_number(&mut stream).await.filter(|length| *length <= LONGEST)?;
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.ok()?;
    read(&body)
}

fn read(body: &[u8]) -> Option<Value> {
    // The kind of the packet, then the length of the text, which goes on to the end.
    let rest = body.strip_prefix(&[0])?;
    let start = rest.iter().position(|byte| byte & 0x80 == 0)? + 1;
    let answer: Value = serde_json::from_slice(rest.get(start..)?).ok()?;
    let count = |key: &str| answer["players"][key].as_i64().unwrap_or(0);
    answer.is_object().then(|| json!({"online": true, "players": count("online"), "most": count("max"), "version": crate::kit::line(&answer["version"], "name")}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_split() {
        assert_eq!(split("play.example.org"), ("play.example.org".into(), None));
        assert_eq!(split("play.example.org:25570"), ("play.example.org".into(), Some(25570)));
        assert_eq!(split("[::1]:7"), ("::1".into(), Some(7)));
        assert_eq!(split("::1"), ("::1".into(), None));
        assert_eq!(split("host:99999").1, None);
        assert_eq!(service("0 5 25570 mc.example.org."), Some(("mc.example.org".into(), 25570)));
        assert_eq!(service("0 5"), None);
    }

    #[test]
    fn questions_and_answers_have_the_right_form() {
        assert_eq!([number(0), number(127), number(300)], [vec![0], vec![127], vec![0xac, 2]]);
        assert_eq!(question("ab", 25565), [12, 0, 255, 255, 255, 255, 15, 2, b'a', b'b', 0x63, 0xdd, 1, 1, 0]);
        let text = br#"{"players": {"online": 3, "max": 20}, "version": {"name": "1.21"}}"#;
        let body = [&[0][..], &number(text.len()), text].concat();
        assert_eq!(read(&body).unwrap(), json!({"online": true, "players": 3, "most": 20, "version": "1.21"}));
        assert!(read(&[]).is_none() && read(&[0, 0x80]).is_none() && read(b"\x00\x02[]").is_none());
    }
}
