//! A hidden browser with an empty temporary profile, driven over its DevTools connection.
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, process::Child, time::timeout};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    WebSocketStream,
};

/// Browsers cannot draw pictures higher than this.
const MAX_HEIGHT: f64 = 16_384.0;
const WIDTH: u32 = 1280;
const LOST: &str = "The connection to the browser was lost";

pub struct Picture {
    pub png: Vec<u8>,
    /// Notes for the user: what is missing in the picture.
    pub notes: Vec<&'static str>,
}

struct Page {
    socket: WebSocketStream<TcpStream>,
    session: Option<String>,
    next: u64,
    /// Whether the page has finished loading since `navigate`.
    loaded: bool,
}

impl Page {
    async fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.next += 1;
        let mut message = json!({"id": self.next, "method": method, "params": params});
        if let Some(session) = &self.session {
            message["sessionId"] = json!(session);
        }
        self.socket.send(Message::text(message.to_string())).await.map_err(|_| LOST)?;
        Ok(self.next)
    }

    /// The next message of the browser. Dialogs of the page are closed on the way.
    async fn next(&mut self) -> Result<Value, String> {
        loop {
            let message = self.socket.next().await.ok_or(LOST)?.map_err(|_| LOST)?;
            let Message::Text(text) = message else { continue };
            let message: Value = serde_json::from_str(&text).map_err(|_| "The browser gave an unreadable answer")?;
            match message["method"].as_str() {
                Some("Page.loadEventFired") => self.loaded = true,
                Some("Page.javascriptDialogOpening") => {
                    self.send("Page.handleJavaScriptDialog", json!({"accept": false})).await?;
                }
                _ => {}
            }
            return Ok(message);
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.send(method, params).await?;
        let answer = async {
            loop {
                let mut message = self.next().await?;
                if message["id"] == id {
                    return if message["error"].is_null() {
                        Ok(message["result"].take())
                    } else {
                        Err("The browser refused a step of the capture".to_owned())
                    };
                }
            }
        };
        timeout(Duration::from_secs(40), answer).await.map_err(|_| "The browser took too long to answer")?
    }

    async fn wait_for_load(&mut self) -> Result<bool, String> {
        let load = async {
            while !self.loaded {
                self.next().await?;
            }
            Ok::<_, String>(())
        };
        match timeout(Duration::from_secs(30), load).await {
            Ok(done) => done.map(|()| true),
            Err(_) => Ok(false),
        }
    }

    async fn take(&mut self, address: &str) -> Result<Picture, String> {
        let target = self.call("Target.createTarget", json!({"url": "about:blank", "width": WIDTH, "height": 720})).await?;
        let session = self.call("Target.attachToTarget", json!({"targetId": target["targetId"], "flatten": true})).await?;
        self.session = Some(session["sessionId"].as_str().ok_or("The browser gave an unreadable answer")?.to_owned());
        self.call("Page.enable", json!({})).await?;
        self.loaded = false;
        let started = self.call("Page.navigate", json!({"url": address})).await?;
        if let Some(reason) = started["errorText"].as_str().filter(|reason| !reason.is_empty()) {
            return Err(explain(reason));
        }
        let mut notes = vec![];
        if !self.wait_for_load().await? {
            notes.push("The page was still loading after 30 seconds, so parts may be missing.");
        }
        // Many pages draw their last parts just after loading.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let layout = self.call("Page.getLayoutMetrics", json!({})).await?;
        let size = if layout["cssContentSize"].is_object() { &layout["cssContentSize"] } else { &layout["contentSize"] };
        let side = |name: &str| size[name].as_f64().filter(|length| length.is_finite() && *length >= 1.0);
        let (width, height) = (side("width").unwrap_or(f64::from(WIDTH)), side("height").ok_or("The page is empty")?);
        if width > MAX_HEIGHT || height > MAX_HEIGHT {
            notes.push("The page is larger than a browser can draw, so the picture ends after 16384 pixels.");
        }
        let clip = json!({"x": 0, "y": 0, "width": width.min(MAX_HEIGHT), "height": height.min(MAX_HEIGHT), "scale": 1});
        let options = json!({"format": "png", "captureBeyondViewport": true, "clip": clip});
        let picture = self.call("Page.captureScreenshot", options).await?;
        let png = base64::engine::general_purpose::STANDARD
            .decode(picture["data"].as_str().unwrap_or_default())
            .ok()
            .filter(|png| png.starts_with(b"\x89PNG\r\n\x1a\n"))
            .ok_or("The browser did not return a picture")?;
        Ok(Picture { png, notes })
    }
}

/// The usual network errors in plain words.
fn explain(reason: &str) -> String {
    match reason {
        "net::ERR_NAME_NOT_RESOLVED" => "There is no website at this address".into(),
        "net::ERR_INTERNET_DISCONNECTED" => "There is no internet connection".into(),
        "net::ERR_CONNECTION_REFUSED" | "net::ERR_CONNECTION_TIMED_OUT" | "net::ERR_TIMED_OUT" => "The website does not answer".into(),
        "net::ERR_ABORTED" => "The address is a download, not a page".into(),
        reason if reason.starts_with("net::ERR_CERT") => "The website's certificate is not valid".into(),
        reason => format!("The page could not be opened ({})", reason.trim_start_matches("net::")),
    }
}

/// Where the browser listens. It writes port and path into its profile folder when it is ready.
async fn listening(child: &mut Child, profile: &Path) -> Result<(u16, String), String> {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        let text = tokio::fs::read_to_string(profile.join("DevToolsActivePort")).await.unwrap_or_default();
        let mut lines = text.lines();
        if let (Some(port), Some(path)) = (lines.next().and_then(|port| port.trim().parse().ok()), lines.next()) {
            if path.starts_with('/') {
                return Ok((port, path.trim().to_owned()));
            }
        }
        if child.try_wait().is_ok_and(|status| status.is_some()) {
            return Err("The browser closed at once".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("The browser did not start in time".into())
}

async fn connect(port: u16, path: &str) -> Result<Page, String> {
    let stream = TcpStream::connect(("127.0.0.1", port)).await.map_err(|_| LOST)?;
    // A picture of a long page arrives as one message.
    let limit = Some(256 * 1024 * 1024);
    let config = WebSocketConfig::default().max_message_size(limit).max_frame_size(limit);
    let address = format!("ws://127.0.0.1:{port}{path}");
    let shake = timeout(Duration::from_secs(10), client_async_with_config(address, stream, Some(config))).await;
    let (socket, _) = shake.map_err(|_| LOST)?.map_err(|_| "The browser refused the connection")?;
    Ok(Page { socket, session: None, next: 0, loaded: false })
}

pub async fn capture(browser: &Path, address: &str) -> Result<Picture, String> {
    let profile = tempfile::Builder::new().prefix("tezbar-capture-").tempdir().map_err(|_| "No temporary folder could be made")?;
    let mut folder = std::ffi::OsString::from("--user-data-dir=");
    folder.push(profile.path());
    let mut command = tokio::process::Command::new(browser);
    command
        .args(["--headless=new", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check"])
        .args(["--hide-scrollbars", "--mute-audio", "--disable-extensions", "--disable-sync"])
        .arg(folder)
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|_| "The browser could not be started")?;
    let taken = async {
        let (port, path) = listening(&mut child, profile.path()).await?;
        let mut page = connect(port, &path).await?;
        let taken = page.take(address).await;
        page.session = None;
        let _ = page.send("Browser.close", json!({})).await;
        taken
    }
    .await;
    // A browser that closes itself also ends its helper processes and lets go of its files.
    if timeout(Duration::from_secs(5), child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
    for _ in 0..10 {
        if tokio::fs::remove_dir_all(profile.path()).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_errors_are_readable() {
        assert_eq!(explain("net::ERR_NAME_NOT_RESOLVED"), "There is no website at this address");
        assert_eq!(explain("net::ERR_CERT_DATE_INVALID"), "The website's certificate is not valid");
        assert_eq!(explain("net::ERR_ODD"), "The page could not be opened (ERR_ODD)");
    }
}
