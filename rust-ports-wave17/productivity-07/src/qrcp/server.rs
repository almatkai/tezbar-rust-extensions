//! The web server of qrcp. It offers one page and either takes files or hands out the chosen ones.
use super::{page, Shared, Task};
use crate::kit::Fault;
use futures_util::stream;
use http_body_util::{combinators::BoxBody, BodyExt, Full, StreamBody};
use hyper::{
    body::{Bytes, Frame, Incoming},
    header::{HeaderName, HeaderValue},
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    io::{Error, ErrorKind},
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use tezbar_extension_sdk::encode_component;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinSet,
    time::timeout,
};

/// 20 GB for one file.
const LARGEST: u64 = 20_000_000_000;
const CONNECTIONS: usize = 32;
/// How long a device may be silent in the middle of a file.
const SILENCE: Duration = Duration::from_secs(60);

type Reply = Response<BoxBody<Bytes, Error>>;

/// The address of this computer that other devices in the network can reach.
fn own_address() -> Option<Ipv4Addr> {
    // Connecting a UDP socket sends nothing, it only picks the way out. The private networks are
    // for a computer without internet.
    let mut ways = [[1, 1, 1, 1], [192, 168, 255, 254], [10, 255, 255, 254], [172, 31, 255, 254]].into_iter();
    ways.find_map(|way| {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((Ipv4Addr::from(way), 53)).ok()?;
        match socket.local_addr().ok()?.ip() {
            IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
            _ => None,
        }
    })
}

/// Listens on a free port on all interfaces, as the original does; test builds stay on this computer.
pub async fn listen() -> Result<(TcpListener, String), Fault> {
    let test = cfg!(feature = "fixture-network");
    let place = if test { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
    let failed = |_| Fault::titled("Error Starting Server", "No port could be opened on this computer.");
    let listener = TcpListener::bind((place, 0)).await.map_err(failed)?;
    let port = listener.local_addr().map_err(failed)?.port();
    let ip = if test { Some(Ipv4Addr::LOCALHOST) } else { own_address() };
    let host = ip.map_or("localhost".to_owned(), |ip| ip.to_string());
    Ok((listener, format!("http://{host}:{port}/")))
}

/// Serves until the task is dropped, which closes the port and every connection.
pub async fn run(listener: TcpListener, shared: Arc<Shared>, host: String) {
    let host: Arc<str> = host.into();
    let mut open = JoinSet::new();
    loop {
        while open.len() >= CONNECTIONS {
            open.join_next().await;
        }
        while open.try_join_next().is_some() {}
        let Ok((stream, from)) = listener.accept().await else {
            // Out of handles, for example: try again a little later.
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let (shared, host) = (shared.clone(), host.clone());
        open.spawn(async move {
            let service = service_fn(move |request| {
                let (shared, host) = (shared.clone(), host.clone());
                async move {
                    let mut request = request;
                    let reply = answer(&mut request, &shared, &host, from.ip()).await;
                    if !reply.status().is_success() {
                        read_rest(request.body_mut()).await;
                    }
                    Ok::<_, Infallible>(reply)
                }
            });
            let mut http = hyper::server::conn::http1::Builder::new();
            http.timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(20));
            let _ = http.serve_connection(TokioIo::new(stream), service).await;
        });
    }
}

fn reply(status: StatusCode, kind: &'static str, text: impl Into<Bytes>) -> Reply {
    let mut reply = Response::new(Full::new(text.into()).map_err(|never| match never {}).boxed());
    *reply.status_mut() = status;
    header(&mut reply, "content-type", HeaderValue::from_static(kind));
    header(&mut reply, "x-content-type-options", HeaderValue::from_static("nosniff"));
    header(&mut reply, "cache-control", HeaderValue::from_static("no-store"));
    reply
}

fn header(reply: &mut Reply, name: &'static str, value: HeaderValue) {
    reply.headers_mut().insert(HeaderName::from_static(name), value);
}

fn refuse(status: StatusCode) -> Reply {
    reply(status, "text/plain; charset=utf-8", status.canonical_reason().unwrap_or_default())
}

/// Reads what a refused device is still sending, within limits. Windows may otherwise end the
/// connection before the device has seen the answer.
async fn read_rest(body: &mut Incoming) {
    let _ = timeout(Duration::from_secs(2), async {
        let mut left = 1024 * 1024_usize;
        while let Some(Ok(frame)) = body.frame().await {
            left = left.saturating_sub(frame.data_ref().map_or(1, |bytes| bytes.len().max(1)));
            if left == 0 {
                break;
            }
        }
    })
    .await;
}

async fn answer(request: &mut Request<Incoming>, shared: &Arc<Shared>, host: &str, from: IpAddr) -> Reply {
    // A web page from elsewhere must not reach this server through a visitor's browser.
    let given = |name: &str| request.headers().get(name).and_then(|value| value.to_str().ok());
    let foreign = given("origin").is_some_and(|origin| origin.strip_prefix("http://") != Some(host));
    if given("host") != Some(host) || foreign {
        return refuse(StatusCode::FORBIDDEN);
    }
    let path = request.uri().path().to_owned();
    match (&shared.task, request.method(), path.as_str()) {
        (Task::Receive(_), &Method::GET, "/") => {
            let device = from.to_string();
            shared.tell(|news| {
                if !news.devices.contains(&device) && news.devices.len() < 50 {
                    news.devices.push(device);
                }
            });
            reply(StatusCode::OK, "text/html; charset=utf-8", page::upload())
        }
        (Task::Receive(folder), &Method::POST, "/") => {
            let Some(name) = given("x-filename").map(safe_name) else {
                return refuse(StatusCode::BAD_REQUEST);
            };
            shared.tell(|news| news.arriving += 1);
            let result = take(request, folder, &name).await;
            shared.tell(|news| {
                news.arriving = news.arriving.saturating_sub(1);
                if result.is_ok() {
                    news.received.push(name);
                }
            });
            match result {
                Ok(()) => reply(StatusCode::OK, "text/plain; charset=utf-8", "File received"),
                Err(status) => refuse(status),
            }
        }
        (Task::Send(paths), &Method::GET, "/") => {
            let names: Vec<String> = paths.iter().map(|path| shown(path)).collect();
            reply(StatusCode::OK, "text/html; charset=utf-8", page::download(&names))
        }
        (Task::Send(paths), &Method::GET, path) => {
            let chosen = path.strip_prefix("/file/").and_then(|index| index.parse::<usize>().ok()).and_then(|index| paths.get(index));
            match chosen {
                Some(path) => give(path, shared.clone()).await.unwrap_or_else(|_| refuse(StatusCode::NOT_FOUND)),
                None => refuse(StatusCode::NOT_FOUND),
            }
        }
        _ => refuse(StatusCode::NOT_FOUND),
    }
}

/// The name of a file as people see it.
pub fn shown(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The last part of a name from the other device, without what a file name may not contain.
fn safe_name(raw: &str) -> String {
    let decoded = percent_decode(raw);
    let last = decoded.rsplit(['/', '\\']).find(|part| !part.trim().is_empty()).unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).map(|c| if "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return "received_file".into();
    }
    // A long name loses its middle, never its ending.
    let ending = clean.rfind('.').map_or("", |at| &clean[at..]);
    let ending = if ending.chars().count() > 20 { "" } else { ending };
    let stem: String = clean[..clean.len() - ending.len()].chars().take(80).collect();
    format!("{stem}{ending}")
}

fn percent_decode(raw: &str) -> String {
    // A plus sign means itself here.
    let raw = raw.replace('+', "%2B");
    url::form_urlencoded::parse(format!("={raw}").replace('&', "%26").as_bytes()).next().map(|(_, value)| value.into_owned()).unwrap_or_default()
}

/// Streams an upload into a temporary file, which gets its name only when everything arrived.
async fn take(request: &mut Request<Incoming>, folder: &Path, name: &str) -> Result<(), StatusCode> {
    let failed = |_: Error| StatusCode::INTERNAL_SERVER_ERROR;
    let too_large = |size: u64| if size > LARGEST { Err(StatusCode::PAYLOAD_TOO_LARGE) } else { Ok(()) };
    let announced = request.headers().get("content-length").and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    too_large(announced.unwrap_or_default())?;
    tokio::fs::create_dir_all(folder).await.map_err(failed)?;
    let (file, partial) = tempfile::Builder::new().prefix(".qrcp-").suffix(".part").tempfile_in(folder).map_err(failed)?.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let body = request.body_mut();
    let mut size = 0_u64;
    loop {
        let next = timeout(SILENCE, body.frame()).await.map_err(|_| StatusCode::REQUEST_TIMEOUT)?;
        let Some(frame) = next else { break };
        if let Ok(bytes) = frame.map_err(|_| StatusCode::BAD_REQUEST)?.into_data() {
            size += bytes.len() as u64;
            too_large(size)?;
            file.write_all(&bytes).await.map_err(failed)?;
        }
    }
    file.sync_all().await.map_err(failed)?;
    drop(file.into_std().await);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
    let folder = folder.to_owned();
    let name = name.to_owned();
    let keep = move || keep(partial, &folder, now, &name);
    crate::kit::blocking(keep).await.ok().flatten().ok_or(StatusCode::INTERNAL_SERVER_ERROR)
}

/// `<milliseconds>_<name>`, one millisecond later when that is taken.
fn keep(mut partial: tempfile::TempPath, folder: &Path, now: u128, name: &str) -> Option<()> {
    for later in 0..100 {
        match partial.persist_noclobber(folder.join(format!("{}_{name}", now + later))) {
            Ok(()) => return Some(()),
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => partial = error.path,
            Err(_) => return None,
        }
    }
    None
}

/// A chosen file as a download. The view hears of it when the last byte was handed over.
async fn give(path: &PathBuf, shared: Arc<Shared>) -> Result<Reply, Error> {
    let file = tokio::fs::File::open(path).await?;
    let data = file.metadata().await?;
    if !data.is_file() {
        return Err(ErrorKind::NotFound.into());
    }
    let size = data.len();
    let body = stream::try_unfold((file.take(size), shared, false), |(mut file, shared, ended)| async move {
        if ended {
            return Ok(None);
        }
        let mut chunk = vec![0; 128 * 1024];
        let count = file.read(&mut chunk).await?;
        chunk.truncate(count);
        if file.limit() == 0 {
            shared.tell(|news| news.sent += 1);
        } else if count == 0 {
            // The file became shorter in the meantime.
            return Err(Error::from(ErrorKind::UnexpectedEof));
        }
        let ended = file.limit() == 0;
        Ok(Some((Frame::data(Bytes::from(chunk)), (file, shared, ended))))
    });
    let mut reply = reply(StatusCode::OK, "application/octet-stream", "");
    *reply.body_mut() = StreamBody::new(body).boxed();
    header(&mut reply, "content-length", HeaderValue::from(size));
    if let Ok(value) = HeaderValue::from_str(&disposition(&shown(path))) {
        header(&mut reply, "content-disposition", value);
    }
    Ok(reply)
}

/// Old browsers read the plain name, all others the encoded one.
fn disposition(name: &str) -> String {
    let plain: String = name.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect();
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{}", encode_component(name).replace('\'', "%27"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_outside_stay_in_the_folder() {
        for (raw, name) in [
            ("photo.jpg", "photo.jpg"),
            ("%D0%A4%D0%BE%D1%82%D0%BE%20a%2Bb+c%26d.jpg", "Фото a+b+c&d.jpg"),
            ("..%2F..%2Fetc%2Fpasswd", "passwd"),
            ("C%3A%5Cx%5Cy%3Ftxt", "y_txt"),
            ("..", "received_file"),
            ("%00%0A", "received_file"),
            ("", "received_file"),
            ("a.", "a"),
            ("%zz", "%zz"),
        ] {
            assert_eq!(safe_name(raw), name, "{raw}");
        }
        let long = safe_name(&format!("{}.{}", "я".repeat(500), "jpeg"));
        assert!(long.ends_with("я.jpeg") && long.chars().count() == 85);
        assert_eq!(safe_name(&format!("a.{}", "b".repeat(500))).chars().count(), 80);
    }

    #[test]
    fn download_names_are_header_safe() {
        assert_eq!(disposition("a\"b\r\nЯ'.txt"), "attachment; filename=\"a_b___'.txt\"; filename*=UTF-8''a%22b%0D%0A%D0%AF%27.txt");
        assert!(HeaderValue::from_str(&disposition("😀 \u{7f}")).is_ok());
    }

    #[test]
    fn a_taken_name_moves_on() {
        let folder = tempfile::tempdir().unwrap();
        for _ in 0..3 {
            let partial = tempfile::NamedTempFile::new_in(folder.path()).unwrap().into_temp_path();
            keep(partial, folder.path(), 7, "a.txt").unwrap();
        }
        let mut names: Vec<String> = std::fs::read_dir(folder.path()).unwrap().map(|entry| shown(&entry.unwrap().path())).collect();
        names.sort();
        assert_eq!(names, ["7_a.txt", "8_a.txt", "9_a.txt"]);
    }
}
