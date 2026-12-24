//! Finds the Docker engine and talks to its HTTP API over a named pipe, a Unix socket or TCP.
use reqwest::{Certificate, Client, Identity, Method};
use serde_json::Value;
use std::{
    error::Error,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

const BODY_LIMIT: usize = 16 * 1024 * 1024;
/// Windows: every instance of the pipe is taken for the moment.
const ERROR_PIPE_BUSY: i32 = 231;

#[derive(Debug)]
pub enum Fault {
    /// Nothing answers at the address.
    Offline(String),
    /// The engine answered with a failed status.
    Api(u16, String),
    Other(String),
}

impl Fault {
    pub fn text(&self) -> &str {
        match self {
            Fault::Offline(text) | Fault::Api(_, text) | Fault::Other(text) => text,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
struct Tls {
    certificates: PathBuf,
    skip_verify: bool,
}

#[derive(Debug, PartialEq)]
enum Address {
    Local(String),
    Web { host: String, tls: Option<Tls> },
}

fn local(path: &str) -> Result<Address, String> {
    if !cfg!(windows) {
        return if path.starts_with('/') {
            Ok(Address::Local(path.to_owned()))
        } else {
            Err("The socket path in the settings must start with /, for example /var/run/docker.sock.".into())
        };
    }
    let path = path.replace('/', "\\");
    let mut parts = path.strip_prefix(r"\\").unwrap_or_default().splitn(3, '\\');
    let (server, kind, name) = (parts.next(), parts.next(), parts.next());
    let valid = server.is_some_and(|s| !s.is_empty())
        && kind.is_some_and(|k| k.eq_ignore_ascii_case("pipe"))
        && name.is_some_and(|n| !n.is_empty());
    if valid {
        Ok(Address::Local(path))
    } else {
        Err("On Windows the socket path must be a named pipe such as //./pipe/docker_engine, or a tcp:// address.".into())
    }
}

/// Reads `unix://`, `npipe://`, `tcp://`, `http(s)://` and plain socket paths.
fn parse(raw: &str) -> Result<Address, String> {
    let raw = raw.trim();
    let Some((scheme, rest)) = raw.split_once("://") else {
        return local(raw);
    };
    let scheme = scheme.to_ascii_lowercase();
    match scheme.as_str() {
        "unix" | "npipe" => local(rest),
        "tcp" | "http" | "https" => {
            // A `tcp` URL has no default port, so an explicit port 80 stays visible.
            let url = Url::parse(&format!("tcp://{rest}")).map_err(|_| "The Docker address is not valid.")?;
            let host = url.host_str().filter(|h| !h.is_empty()).ok_or("The Docker address has no host.")?;
            if !url.username().is_empty() || url.password().is_some() {
                return Err("A Docker address cannot hold a user name or password.".into());
            }
            Ok(Address::Web {
                host: format!("{host}:{}", url.port().unwrap_or(2375)),
                tls: (scheme == "https").then(Tls::default),
            })
        }
        _ => Err("That kind of Docker address is not supported. Use a socket path or a tcp:// address.".into()),
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The endpoint of the context that the `docker` command line currently uses.
fn context(config: &Path, name: &str) -> Option<Result<Address, String>> {
    let digest = ring::digest::digest(&ring::digest::SHA256, name.as_bytes());
    let id: String = digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
    let meta = read_json(&config.join("contexts/meta").join(&id).join("meta.json"))?;
    let endpoint = &meta["Endpoints"]["docker"];
    let host = endpoint["Host"].as_str().filter(|host| !host.is_empty())?;
    // There is no SSH transport here; as upstream does, use the local engine instead.
    if host.starts_with("ssh://") {
        return None;
    }
    let mut address = parse(host);
    if let Ok(Address::Web { tls, .. }) = &mut address {
        let certificates = config.join("contexts/tls").join(&id).join("docker");
        let skip_verify = endpoint["SkipTLSVerify"] == true;
        if skip_verify || certificates.is_dir() || tls.is_some() {
            *tls = Some(Tls { certificates, skip_verify });
        }
    }
    Some(address)
}

/// In order: the setting, `DOCKER_HOST`, the current Docker context, the default socket.
fn resolve(preference: &str, env: &dyn Fn(&str) -> Option<String>, home: &Path) -> Result<Address, String> {
    if !preference.trim().is_empty() {
        return parse(preference);
    }
    let config = env("DOCKER_CONFIG").map_or_else(|| home.join(".docker"), PathBuf::from);
    if let Some(host) = env("DOCKER_HOST") {
        let mut address = parse(&host)?;
        if let Address::Web { host, tls } = &mut address {
            if env("DOCKER_TLS_VERIFY").is_some() || host.ends_with(":2376") || tls.is_some() {
                let certificates = env("DOCKER_CERT_PATH").map_or(config, PathBuf::from);
                *tls = Some(Tls { certificates, skip_verify: false });
            }
        }
        return Ok(address);
    }
    let name = env("DOCKER_CONTEXT").or_else(|| {
        read_json(&config.join("config.json"))?["currentContext"].as_str().map(str::to_owned)
    });
    if let Some(found) = name.filter(|n| !n.is_empty() && n != "default").and_then(|n| context(&config, &n)) {
        return found;
    }
    if cfg!(windows) {
        return local(r"\\.\pipe\docker_engine");
    }
    // Docker Desktop on macOS may only create the socket in the home folder.
    let (system, user) = (Path::new("/var/run/docker.sock"), home.join(".docker/run/docker.sock"));
    let path = if !system.exists() && user.exists() { &user } else { system };
    local(&path.to_string_lossy())
}

pub struct Engine {
    client: Client,
    base: String,
    /// The address, for messages.
    pub place: String,
}

impl Engine {
    /// Prepares a connection. This reads files, so call it from a blocking task.
    pub fn open(preference: &str, home: &Path) -> Result<Self, String> {
        let env = |name: &str| std::env::var(name).ok().filter(|value| !value.trim().is_empty());
        Self::at(resolve(preference, &env, home)?)
    }

    fn at(address: Address) -> Result<Self, String> {
        let mut builder = Client::builder().no_proxy().connect_timeout(Duration::from_secs(5));
        let (base, place) = match address {
            Address::Local(path) => {
                #[cfg(windows)]
                {
                    builder = builder.windows_named_pipe(path.as_str());
                }
                #[cfg(unix)]
                {
                    builder = builder.unix_socket(path.as_str());
                }
                ("http://localhost".to_owned(), path)
            }
            Address::Web { host, tls: None } => (format!("http://{host}"), format!("tcp://{host}")),
            Address::Web { host, tls: Some(tls) } => {
                let read = |name: &str| std::fs::read(tls.certificates.join(name)).ok();
                let bad = |_| "The Docker TLS certificates could not be read".to_owned();
                if let Some(ca) = read("ca.pem") {
                    // Like the Docker command line, trust only this authority.
                    builder = builder.tls_built_in_root_certs(false);
                    for certificate in Certificate::from_pem_bundle(&ca).map_err(bad)? {
                        builder = builder.add_root_certificate(certificate);
                    }
                }
                if let (Some(mut certificate), Some(key)) = (read("cert.pem"), read("key.pem")) {
                    certificate.push(b'\n');
                    certificate.extend(key);
                    builder = builder.identity(Identity::from_pem(&certificate).map_err(bad)?);
                }
                builder = builder.danger_accept_invalid_certs(tls.skip_verify);
                (format!("https://{host}"), format!("tcp://{host} with TLS"))
            }
        };
        let client = builder.build().map_err(|_| "The Docker connection could not be prepared")?;
        Ok(Self { client, base, place })
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.send(Method::GET, path, None, 10).await
    }

    /// Changes something, exactly once: only a connection that never opened is tried again.
    pub async fn change(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value, Fault> {
        self.send(method, path, body, 75).await
    }

    async fn send(&self, method: Method, path: &str, body: Option<&Value>, seconds: u64) -> Result<Value, Fault> {
        let mut attempts = 0;
        let mut response = loop {
            let mut request = self
                .client
                .request(method.clone(), format!("{}{path}", self.base))
                .timeout(Duration::from_secs(seconds));
            if let Some(body) = body {
                request = request.json(body);
            }
            match request.send().await {
                Ok(response) => break response,
                Err(error) if system_code(&error) == Some(ERROR_PIPE_BUSY) && attempts < 40 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(self.fault(&error)),
            }
        };
        let status = response.status().as_u16();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| self.fault(&error))? {
            if bytes.len() + chunk.len() > BODY_LIMIT {
                return Err(Fault::Other("Docker sent more data than can be shown".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let json = serde_json::from_slice::<Value>(&bytes);
        if (200..300).contains(&status) {
            if bytes.is_empty() {
                return Ok(Value::Null);
            }
            return json.map_err(|_| Fault::Other(format!("{} did not answer like a Docker engine", self.place)));
        }
        let message = json
            .ok()
            .and_then(|value| value["message"].as_str().map(|m| tezbar_port_kit::ui::clean_line(m, 400)))
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| format!("Docker answered with status {status}"));
        Err(Fault::Api(status, message))
    }

    fn fault(&self, error: &reqwest::Error) -> Fault {
        if error.is_timeout() && !error.is_connect() {
            return Fault::Other("Docker took too long to answer. The action may still be running.".into());
        }
        if !error.is_connect() {
            return Fault::Other("The connection to Docker broke off".into());
        }
        // 5 is "access denied" on Windows; 13 is the same on macOS.
        let denied = if cfg!(windows) { 5 } else { 13 };
        Fault::Offline(if system_code(error) == Some(denied) {
            format!("This user account may not use Docker at {}.", self.place)
        } else {
            format!("Nothing answers at {}.", self.place)
        })
    }
}

/// The operating system's error number behind a failed request.
fn system_code(error: &reqwest::Error) -> Option<i32> {
    let mut source: Option<&(dyn Error + 'static)> = error.source();
    while let Some(error) = source {
        if let Some(code) = error.downcast_ref::<std::io::Error>().and_then(std::io::Error::raw_os_error) {
            return Some(code);
        }
        source = error.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn web(host: &str) -> Address {
        Address::Web { host: host.into(), tls: None }
    }

    #[test]
    fn addresses() {
        assert_eq!(parse("tcp://build.local:2375"), Ok(web("build.local:2375")));
        assert_eq!(parse(" http://10.0.0.5:80/ "), Ok(web("10.0.0.5:80")));
        assert_eq!(parse("tcp://[::1]"), Ok(web("[::1]:2375")));
        let secure = Address::Web { host: "a:2376".into(), tls: Some(Tls::default()) };
        assert_eq!(parse("HTTPS://a:2376"), Ok(secure));
        for bad in ["ssh://me@host", "ftp://host", "tcp://", "tcp://me:secret@host", "relative/path"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(!parse("tcp://me:secret@host").unwrap_err().contains("secret"));
    }

    #[cfg(windows)]
    #[test]
    fn only_named_pipes_are_local_on_windows() {
        for good in ["//./pipe/docker_engine", r"\\.\pipe\docker_engine", "npipe:////./pipe/docker_engine"] {
            assert_eq!(parse(good), Ok(Address::Local(r"\\.\pipe\docker_engine".into())), "{good}");
        }
        for bad in ["/var/run/docker.sock", r"C:\secret.txt", r"\\.\pipe\", r"\\server\share\file"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_setting_wins_then_the_environment_then_the_context() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".docker");
        let digest = ring::digest::digest(&ring::digest::SHA256, b"remote");
        let id: String = digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
        let meta = config.join("contexts/meta").join(&id);
        std::fs::create_dir_all(&meta).unwrap();
        std::fs::write(config.join("config.json"), r#"{"currentContext":"remote"}"#).unwrap();
        let point = |host: &str, skip: bool| {
            let value = json!({"Endpoints": {"docker": {"Host": host, "SkipTLSVerify": skip}}});
            std::fs::write(meta.join("meta.json"), value.to_string()).unwrap();
        };
        let none = |_: &str| None;
        let env = |name: &str| (name == "DOCKER_HOST").then(|| "tcp://env:1".to_owned());
        let secure = |name: &str| match name {
            "DOCKER_HOST" => Some("tcp://env:2376".to_owned()),
            "DOCKER_CERT_PATH" => Some("certs".to_owned()),
            _ => None,
        };

        point("tcp://context:7", false);
        assert_eq!(resolve("tcp://setting:9", &env, home.path()), Ok(web("setting:9")));
        assert_eq!(resolve("  ", &env, home.path()), Ok(web("env:1")));
        assert_eq!(resolve("", &none, home.path()), Ok(web("context:7")));
        let tls = Some(Tls { certificates: "certs".into(), skip_verify: false });
        assert_eq!(resolve("", &secure, home.path()), Ok(Address::Web { host: "env:2376".into(), tls }));

        point("tcp://context:7", true);
        let Ok(Address::Web { tls: Some(tls), .. }) = resolve("", &none, home.path()) else { panic!("no TLS") };
        assert!(tls.skip_verify);

        // An SSH context, a missing context and no context all mean the default engine.
        point("ssh://me@host", false);
        let default = resolve("", &none, home.path());
        assert!(matches!(&default, Ok(Address::Local(path)) if path.contains("docker")), "{default:?}");
        std::fs::remove_dir_all(&config).unwrap();
        assert!(matches!(resolve("", &none, home.path()), Ok(Address::Local(_))));
    }

    async fn serve(mut stream: impl AsyncReadExt + AsyncWriteExt + Unpin, reply: &str) -> String {
        let mut request = vec![0; 4096];
        let length = stream.read(&mut request).await.unwrap();
        stream.write_all(reply.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        // Stay connected until the client has read everything and hangs up.
        let _ = stream.read(&mut [0; 16]).await;
        String::from_utf8_lossy(&request[..length]).into_owned()
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn requests_travel_over_a_named_pipe() {
        use tokio::net::windows::named_pipe::ServerOptions;
        let path = format!(r"\\.\pipe\tezbar-w13-test-{}", std::process::id());
        let pipe = ServerOptions::new().create(&path).unwrap();
        let server = tokio::spawn(async move {
            pipe.connect().await.unwrap();
            serve(pipe, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n[1,2,\r\n2\r\n3]\r\n0\r\n\r\n").await
        });
        let engine = Engine::at(parse(&path).unwrap()).unwrap();
        assert_eq!(engine.get("/containers/json?all=1").await.unwrap(), json!([1, 2, 3]));
        drop(engine);
        assert!(server.await.unwrap().starts_with("GET /containers/json?all=1 HTTP/1.1\r\n"));
        let gone = Engine::at(parse(&path).unwrap()).unwrap();
        let fault = gone.get("/version").await.unwrap_err();
        assert!(matches!(&fault, Fault::Offline(text) if text.contains("tezbar-w13-test")), "{fault:?}");
    }

    #[tokio::test]
    async fn failures_carry_the_message_of_the_engine() {
        for (reply, expected) in [
            ("HTTP/1.1 409 Conflict\r\nContent-Length: 25\r\n\r\n{\"message\":\"in use\\nnow\"}", (409, "in use now")),
            ("HTTP/1.1 304 Not Modified\r\n\r\n", (304, "Docker answered with status 304")),
            ("HTTP/1.1 500 Oops\r\nContent-Length: 4\r\n\r\noops", (500, "Docker answered with status 500")),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("tcp://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { serve(listener.accept().await.unwrap().0, reply).await });
            let engine = Engine::at(parse(&address).unwrap()).unwrap();
            let fault = engine.change(Method::POST, "/containers/a/stop", None).await.unwrap_err();
            assert!(matches!(&fault, Fault::Api(code, text) if (*code, text.as_str()) == expected), "{fault:?}");
            drop(engine);
            assert!(server.await.unwrap().starts_with("POST /containers/a/stop"));
        }
    }
}
