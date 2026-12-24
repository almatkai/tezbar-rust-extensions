mod chrome;
mod crypto;
mod meme;
mod recents;
mod ui;

use reqwest::{Client, RequestBuilder, Url};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const ACTION: &str = "extension:invoke-action";
const SEARCH: &str = "extension:search-text-changed";
const REFRESH: &str = "extension:refresh-session";

#[derive(Clone, Copy)]
pub enum Port {
    Meme,
    Crypto,
    Recents,
    Chrome,
}

struct Adapter {
    port: Port,
    client: Client,
}

pub async fn run(port: Port) -> Result<(), String> {
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Could not initialize the HTTP client.")?;
    tezbar_visible_replies::serve(Adapter { port, client }).await
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.port {
            Port::Meme => "com.tezbar.native.meme-generator",
            Port::Crypto => "com.tezbar.native.crypto-portfolio-tracker",
            Port::Recents => "com.tezbar.native.recents",
            Port::Chrome => "com.tezbar.native.google-chrome-profiles",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.port {
            Port::Meme => &["generateMeme", "generateMemeMemegen"],
            Port::Crypto => &["add-ethereum-address", "portfolio"],
            Port::Recents => &[
                "recents",
                "recentApplications",
                "recentDocuments",
                "recentDownloads",
                "recentFolders",
            ],
            Port::Chrome => &["index", "move-current-tab", "open-profile"],
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        input: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if !matches!(op, RUN | ACTION | SEARCH | REFRESH) {
                return Ok(sdk::unchanged());
            }
            if op == RUN {
                *state = json!({});
            }
            let route = if op == ACTION {
                let Some(route) = state["actions"].get(text(input, "actionId")) else {
                    return Ok(toast(
                        "Action expired",
                        "Refresh the view and try again.",
                        false,
                    ));
                };
                route.clone()
            } else {
                Value::Null
            };
            let mut call = Call {
                ctx,
                command,
                op,
                input,
                state,
                route,
            };
            let result = match self.port {
                Port::Meme => meme::handle(&self.client, &mut call).await,
                Port::Crypto => crypto::handle(&self.client, &mut call).await,
                Port::Recents => recents::handle(&mut call).await,
                Port::Chrome => chrome::handle(&mut call).await,
            };
            if op == ACTION {
                Ok(result.unwrap_or_else(|e| toast("Action failed", &e, false)))
            } else if matches!(command, "add-ethereum-address" | "open-profile") {
                Ok(result.unwrap_or_else(|e| no_view("Action failed", &e, false)))
            } else {
                result
            }
        })
    }
}

struct Call<'a> {
    ctx: &'a ExtensionContext,
    command: &'a str,
    op: &'a str,
    input: &'a Value,
    state: &'a mut Value,
    route: Value,
}

impl Call<'_> {
    fn verb(&self) -> &str {
        text(&self.route, "verb")
    }
    fn data(&self) -> &Value {
        &self.route["data"]
    }
    fn prefs(&self) -> &Value {
        &self.input["preferences"]
    }
    fn query(&mut self) -> String {
        if self.op == SEARCH {
            self.state["query"] = json!(ui::clean(text(self.input, "searchText"), 400));
        }
        text(self.state, "query").to_owned()
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn effects(mut out: Value, title: &str, message: &str, success: bool) -> Value {
    out["effects"] = json!([{"kind":"toast","style":if success {"success"} else {"failure"},"title":title,"message":message}]);
    out
}

fn toast(title: &str, message: &str, success: bool) -> Value {
    effects(sdk::unchanged(), title, message, success)
}

fn no_view(title: &str, message: &str, success: bool) -> Value {
    effects(sdk::no_view(message), title, message, success)
}

async fn host(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let reply = ctx.host(method, params).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the desktop action.".into());
    }
    Ok(reply)
}

async fn copy(ctx: &ExtensionContext, value: &str) -> CoreResult {
    host(ctx, "host.clipboard.write", json!({"text":value})).await?;
    Ok(toast("Copied to Clipboard", "", true))
}

async fn open(ctx: &ExtensionContext, target: &str) -> CoreResult {
    host(ctx, "host.shell.open", json!({"target":target})).await?;
    Ok(sdk::unchanged())
}

async fn bytes(request: RequestBuilder, limit: usize) -> Result<Vec<u8>, String> {
    let mut res = request
        .send()
        .await
        .map_err(|_| "Could not connect to the provider.")?;
    if !res.status().is_success() {
        return Err(format!("Provider returned HTTP {}.", res.status().as_u16()));
    }
    if res.content_length().is_some_and(|len| len > limit as u64) {
        return Err("Provider response was too large.".into());
    }
    let mut data = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| "Could not read the provider response.")?
    {
        if data.len() + chunk.len() > limit {
            return Err("Provider response was too large.".into());
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

async fn response(request: RequestBuilder) -> CoreResult {
    serde_json::from_slice(&bytes(request, 2 * 1024 * 1024).await?)
        .map_err(|_| "Provider returned invalid JSON.".into())
}

fn routed(url: Url, service: &str) -> Result<Url, String> {
    #[cfg(feature = "fixtures")]
    if let Ok(origin) = std::env::var("TEZBAR_DESKTOP_FIXTURE_HTTP") {
        let mut fixture = Url::parse(&origin).map_err(|_| "Malformed HTTP fixture origin.")?;
        if fixture.scheme() != "http"
            || fixture.host_str() != Some("127.0.0.1")
            || fixture.port().is_none()
            || !fixture.username().is_empty()
            || fixture.password().is_some()
            || fixture.path() != "/"
            || fixture.query().is_some()
            || fixture.fragment().is_some()
        {
            return Err("The fixture origin must be a numeric loopback address.".into());
        }
        fixture.set_path(&format!("/{service}{}", url.path()));
        fixture.set_query(url.query());
        return Ok(fixture);
    }
    let _ = service;
    Ok(url)
}

fn read_json(path: &Path, limit: u64) -> CoreResult {
    use std::io::Read;
    let file =
        std::fs::File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let mut data = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > limit {
        return Err("JSON file is too large.".into());
    }
    serde_json::from_slice(&data).map_err(|_| format!("Invalid JSON in {}.", path.display()))
}

fn web_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

async fn process(
    program: &str,
    args: &[impl AsRef<std::ffi::OsStr>],
    seconds: u64,
) -> Result<Vec<u8>, String> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|_| format!("Could not start {program}."))?;
    let mut data = Vec::new();
    let stdout = child
        .stdout
        .take()
        .ok_or("Could not read command output.")?;
    let max = 16 * 1024 * 1024;
    tokio::time::timeout(Duration::from_secs(seconds), async {
        stdout.take(max + 1).read_to_end(&mut data).await?;
        if data.len() as u64 > max {
            return Err(std::io::Error::other("Command output too large"));
        }
        child.wait().await
    })
    .await
    .map_err(|_| format!("{program} timed out."))?
    .map_err(|_| format!("Could not read {program} output."))?
    .success()
    .then_some(data)
    .ok_or_else(|| format!("{program} did not complete successfully."))
}
