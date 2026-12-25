//! qrcp: files to and from another device on the same network, through a small web server that
//! runs only while the view is open.
use crate::{files, kit::{self, After, App, Fact, Fault, Page, Setup, View}, pictures};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{atomic::{AtomicU64, Ordering}, Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

mod page;
mod server;

/// What the server tells the view.
#[derive(Default)]
struct News {
    /// Files that arrived, in order.
    received: Vec<String>,
    /// How many of them the view was told about, once no more were on the way.
    settled: usize,
    /// Uploads that run at the moment.
    arriving: usize,
    devices: Vec<String>,
    /// Downloads that were finished.
    sent: usize,
}

enum Task {
    Receive(PathBuf),
    Send(Vec<PathBuf>),
}

struct Shared {
    task: Task,
    news: Mutex<News>,
    changed: tokio::sync::Notify,
}

impl Shared {
    fn news(&self) -> MutexGuard<'_, News> {
        self.news.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, change: impl FnOnce(&mut News)) {
        change(&mut self.news());
        self.changed.notify_one();
    }
}

/// The running servers. The session state can only hold their numbers.
static SERVERS: LazyLock<Mutex<HashMap<u64, Arc<Shared>>>> = LazyLock::new(Mutex::default);

fn servers() -> MutexGuard<'static, HashMap<u64, Arc<Shared>>> {
    SERVERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes the server off the list when its task ends, which happens together with the view.
struct Listed(u64);

impl Drop for Listed {
    fn drop(&mut self) {
        servers().remove(&self.0);
    }
}

/// Starts the server and returns its number and address.
async fn start(ctx: &ExtensionContext, task: Task) -> Result<(u64, String), Fault> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let (listener, url) = server::listen().await?;
    let shared = Arc::new(Shared { task, news: Mutex::default(), changed: tokio::sync::Notify::new() });
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let listed = Listed(id);
    servers().insert(id, shared.clone());
    let (view, host) = (ctx.clone(), url.trim_start_matches("http://").trim_end_matches('/').to_owned());
    ctx.spawn(async move {
        let _listed = listed;
        tokio::select! {
            () = server::run(listener, shared.clone(), host) => {}
            () = announce(&view, &shared) => {}
        }
    })?;
    Ok((id, url))
}

/// Asks for a new drawing after a change, and once more when the last upload is over.
async fn announce(ctx: &ExtensionContext, shared: &Shared) {
    // The pause between two files that one device sends is shorter than this.
    let pause = std::time::Duration::from_millis(1200);
    loop {
        shared.changed.notified().await;
        let _ = ctx.invalidate();
        while tokio::time::timeout(pause, shared.changed.notified()).await.is_ok() {
            let _ = ctx.invalidate();
        }
        let settled = {
            let mut news = shared.news();
            let settled = news.arriving == 0 && news.settled < news.received.len();
            if settled {
                news.settled = news.received.len();
            }
            settled
        };
        if settled {
            let _ = ctx.invalidate();
        }
    }
}

struct Qrcp(Setup);

impl Qrcp {
    fn sending(&self) -> bool {
        self.0.command == "send"
    }

    async fn task(&self, ctx: &ExtensionContext) -> Result<Task, Fault> {
        if !self.sending() {
            let folder = self.0.path("downloadDirectory").or_else(files::downloads);
            return Ok(Task::Receive(folder.ok_or("The Downloads folder was not found. Choose a folder in the settings.")?));
        }
        let selected = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.unwrap_or_default();
        let paths: Vec<PathBuf> = kit::chosen(&selected).into_iter().map(PathBuf::from).collect();
        let paths = kit::blocking(move || paths.into_iter().filter(|path| path.is_file()).collect::<Vec<_>>()).await?;
        if paths.is_empty() {
            let place = if cfg!(windows) { "Explorer" } else { "Finder" };
            return Err(Fault::titled("No Files Selected", format!("Select one or more files in {place}, then refresh.")));
        }
        Ok(Task::Send(paths))
    }

    /// Puts the news of the server into the screen.
    async fn update(&self, ctx: &ExtensionContext, shared: &Shared, screen: &mut Value) {
        let (status, sent, received, settled) = {
            let news = shared.news();
            screen["devices"] = json!(news.devices);
            let status = match (news.received.last(), news.sent) {
                (Some(name), _) => format!("Received: {name}"),
                (None, 1..) => "Files downloaded!".into(),
                _ => format!("Ready to {} files", if self.sending() { "send" } else { "receive" }),
            };
            (status, news.sent, news.received.len(), news.settled)
        };
        let before = |key: &str| usize::try_from(screen[key].as_u64().unwrap_or_default()).unwrap_or_default();
        let (first, last) = (before("settled"), before("sent"));
        if settled > first {
            let new = settled - first;
            screen["news"] = json!([if new == 1 { "File received" } else { "Files received" }, status.trim_start_matches("Received: ")]);
            if let (true, Task::Receive(folder)) = (self.0.preferences["openFinderOnReceive"] != false, &shared.task) {
                // The files are safe either way.
                let _ = sdk::open(ctx, &folder.to_string_lossy()).await;
            }
        } else if sent > last {
            screen["news"] = json!(["Files sent", ""]);
        }
        screen["status"] = json!(status);
        screen["received"] = json!(received);
        screen["settled"] = json!(settled);
        screen["sent"] = json!(sent);
    }
}

impl App for Qrcp {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let running = screen["id"].as_u64().and_then(|id| servers().get(&id).cloned());
        let shared = match running {
            Some(shared) => shared,
            None => {
                let task = self.task(ctx).await?;
                screen["about"] = match &task {
                    Task::Receive(folder) => json!(folder.to_string_lossy()),
                    Task::Send(paths) => json!(paths.iter().map(|path| server::shown(path)).collect::<Vec<_>>()),
                };
                let (id, url) = start(ctx, task).await?;
                screen["code"] = json!(pictures::qr(&url));
                screen["url"] = json!(url);
                screen["id"] = json!(id);
                servers().get(&id).cloned().ok_or("The server stopped right away")?
            }
        };
        self.update(ctx, &shared, screen).await;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let url = kit::text(screen, "url");
        let (title, hint) = if self.sending() {
            ("Send Files", "Scan this QR code to download the files on another device in the same network.")
        } else {
            ("Receive Files", "Scan this QR code to send files to this computer from another device in the same network.")
        };
        let mut markdown = format!("# {title}\n\n{hint}\n\n");
        if let Some(code) = screen["code"].as_str() {
            markdown += &format!("![QR Code]({code})\n\n");
        }
        markdown += "Keep this view open until all files are transferred.";
        let mut facts = vec![Fact::Label("Status", kit::text(screen, "status").into()), Fact::Label("Server URL", url.into())];
        if self.sending() {
            facts.push(Fact::Tags("Files", kit::strings(&screen["about"]).into_iter().take(50).collect()));
        } else {
            facts.push(Fact::Label("Download Folder", kit::text(screen, "about").into()));
            facts.push(Fact::Tags("Connected Devices", kit::strings(&screen["devices"])));
        }
        let ids = vec![kit::copy(view, "Copy Server URL", url, "Copied to Clipboard"), view.action("Open Server URL", "open", url)];
        Page { live: true, ..Page::new(title, kit::detail(&markdown, facts, ids)) }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Qrcp(Setup::new(command, op, payload, state)), ctx, op, payload, state).await
}
