//! Torrents on the user's own TorrServer, played in a media player, and a search with the user's
//! own Jackett.
//!
//! Links from Jackett hold its key, as Jackett takes the key only in the address. They are opened
//! and fetched, but never shown.
use crate::{
    files,
    kit::{self, text, After, App, Fault, View},
};
use reqwest::{multipart, Method};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Body, Reply, Request}};

const SERVICE: &str = "Your TorrServer";
const STORE: &str = "favorites";
const TORRENT_FILE: usize = 10 * 1024 * 1024;
const ROWS: usize = 100;
/// The size of the test file in megabytes, and how long loading it may take.
const TEST_SIZE: u64 = 80;
const TEST_TIME: Duration = Duration::from_secs(90);

/// Kinds of torrents by the names of their settings, with the numbers that Jackett uses.
const CATEGORIES: [(&str, u32); 48] = [
    ("Console", 1000), ("ConsoleNDS", 1010), ("ConsolePSP", 1020), ("ConsoleWii", 1030), ("ConsoleXbox", 1040), ("ConsoleXbox360", 1050), ("ConsolePS3", 1080), ("ConsoleOther", 1090), ("ConsolePSVita", 1120), ("ConsolePS4", 1180),
    ("Movies", 2000), ("MoviesForeign", 2010), ("MoviesOther", 2020), ("MoviesHD", 2040), ("MoviesUHD", 2045), ("Movies3D", 2060), ("MoviesDVD", 2070),
    ("Audio", 3000), ("AudioMP3", 3010), ("AudioVideo", 3020), ("AudioAudiobook", 3030), ("AudioLossless", 3040),
    ("PC", 4000), ("PC0Day", 4010), ("PCISO", 4020), ("PCMac", 4030), ("PCMobileOther", 4040), ("PCGames", 4050), ("PCMobileiOS", 4060), ("PCMobileAndroid", 4070),
    ("TV", 5000), ("TVForeign", 5020), ("TVSD", 5030), ("TVHD", 5040), ("TVUHD", 5045), ("TVOther", 5050), ("TVSport", 5060), ("TVAnime", 5070), ("TVDocumentary", 5080),
    ("XXX", 6000),
    ("Books", 7000), ("BooksMags", 7010), ("BooksEBook", 7020), ("BooksComics", 7030), ("BooksTechnical", 7040), ("BooksOther", 7050),
    ("Other", 8000), ("OtherMisc", 8010),
];

struct Torr {
    command: String,
    payload: Value,
}

/// A torrent file, or a magnet link in its place.
enum Source {
    Magnet(String),
    File(Vec<u8>),
}

fn is_magnet(link: &str) -> bool {
    link.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("magnet:?")) && link.len() <= 16_000
}

fn judge(reply: &Reply) -> Result<(), Fault> {
    match reply.status {
        _ if reply.ok() => Ok(()),
        401 => Err(Fault::setup("Login Not Accepted", "Your TorrServer did not accept the login or the password. Check them in the extension settings.")),
        status => Err(kit::refused(status, SERVICE)),
    }
}

/// The address that a player loads. The name in it is only for display.
fn stream(server: &str, title: &str, hash: &str) -> String {
    let title = sdk::encode_component(&kit::clip(&kit::line(title), 120));
    format!("{server}/stream/{title}.m3u?link={hash}&m3u&fn=file.m3u")
}

fn hash_of(torrent: &Value) -> Option<String> {
    let hash = text(torrent, "hash");
    (!hash.is_empty() && hash.len() <= 128 && hash.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| hash.to_owned())
}

/// What the views need of a search result.
fn result(found: &Value) -> Option<Value> {
    let (seeders, title) = (kit::int(&found["Seeders"]).unwrap_or(0), text(found, "Title"));
    if seeders <= 0 || title.is_empty() {
        return None;
    }
    let link = web::safe_link(text(found, "Link"));
    let magnet = Some(text(found, "MagnetUri")).filter(|magnet| is_magnet(magnet));
    // Some trackers put the magnet link into the other field.
    let magnet = magnet.or_else(|| Some(text(found, "Link")).filter(|link| is_magnet(link)));
    let tracker = [text(found, "TrackerId"), text(found, "Tracker")].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
    Some(json!({
        "title": title, "seeders": seeders, "peers": kit::int(&found["Peers"]).unwrap_or(0), "size": found["Size"], "tracker": tracker,
        "category": text(found, "CategoryDesc"), "date": text(found, "PublishDate").get(..10), "about": kit::clip(text(found, "Description"), 600),
        "link": link, "magnet": magnet, "page": web::safe_link(text(found, "Details")),
    }))
}

impl Torr {
    fn server(&self) -> Result<String, Fault> {
        kit::server(&kit::preference(&self.payload, "torrserverUrl")).ok_or_else(|| Fault::setup("Server Address Needed", "Enter the address of your TorrServer, such as http://192.168.1.10:8090, in the extension settings."))
    }

    fn sign_in(&self) -> Option<String> {
        let (login, password) = (kit::preference(&self.payload, "login"), text(&self.payload["preferences"], "password"));
        (!login.is_empty() && !password.is_empty()).then(|| kit::basic(&login, password))
    }

    fn request(&self, method: Method, path: &str) -> Result<Request, Fault> {
        let request = Request::new(method, format!("{}{path}", self.server()?)).allow_http().timeout(15);
        Ok(match self.sign_in() {
            Some(value) => request.header("Authorization", value),
            None => request,
        })
    }

    async fn torrents(&self) -> Result<Vec<Value>, Fault> {
        let reply = self.request(Method::POST, "/torrents")?.body(Body::Json(json!({"action": "list"}))).send().await?;
        judge(&reply)?;
        match reply.json() {
            Ok(Value::Null) => Ok(vec![]),
            Ok(Value::Array(list)) => Ok(list.iter().filter_map(|torrent| {
                let hash = hash_of(torrent)?;
                let title = [text(torrent, "title"), text(torrent, "name"), &hash].into_iter().find(|title| !title.is_empty()).map(kit::line);
                Some(json!({"hash": hash, "title": title, "size": torrent["torrent_size"]}))
            }).collect()),
            _ => Err(kit::unreadable(SERVICE)),
        }
    }

    /// The chosen player: its name and its setting.
    fn player(&self) -> (String, Value) {
        let chosen = &self.payload["preferences"]["mediaPlayerApp"];
        let raw = [text(chosen, "name"), chosen.as_str().unwrap_or_default(), text(chosen, "path")].into_iter().find(|name| !name.trim().is_empty()).unwrap_or("Media Player");
        let name = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
        (kit::line(name.trim_end_matches(".app").trim_end_matches(".exe").trim_end_matches(".lnk")), chosen.clone())
    }

    async fn play(&self, ctx: &ExtensionContext, title: &str, hash: &str) -> Result<After, Fault> {
        let app = files::application(ctx, &self.player().1).await?.ok_or_else(|| Fault::setup("Media Player Needed", "Choose a media player, such as VLC or IINA, in the extension settings."))?;
        files::open_with(ctx, &stream(&self.server()?, title, hash), &app).await?;
        Ok(After::Stay)
    }

    /// Hands a torrent to the server, once, and gives its hash there. Without `save` the server
    /// forgets it after playing.
    async fn add(&self, title: &str, source: Source, poster: &str, save: bool) -> Result<String, Fault> {
        let request = match source {
            Source::Magnet(link) => self.request(Method::POST, "/torrents")?.body(Body::Json(json!({"action": "add", "title": title, "link": link, "save_to_db": save}))),
            Source::File(bytes) => {
                let part = multipart::Part::bytes(bytes).file_name("upload.torrent");
                let mut form = multipart::Form::new().part("file", part).text("title", title.to_owned());
                if save {
                    // The server only looks whether this field is there.
                    form = form.text("save", "true");
                }
                if !poster.is_empty() {
                    form = form.text("poster", poster.to_owned());
                }
                self.request(Method::POST, "/torrent/upload")?.body(Body::Multipart(form))
            }
        };
        let reply = request.timeout(60).send().await.map_err(|error| kit::unsure(&error, "Look at your torrents before you try again."))?;
        judge(&reply)?;
        let answer = reply.json().unwrap_or_default();
        hash_of(&answer).or_else(|| hash_of(&answer[0])).ok_or_else(|| Fault::titled("Not Added", "Your TorrServer could not use this torrent."))
    }

    /// The torrent behind a search result. Jackett may answer with a file, or lead to a magnet.
    async fn source(&self, data: &Value) -> Result<Source, Fault> {
        if let Some(magnet) = data["magnet"].as_str() {
            return Ok(Source::Magnet(magnet.to_owned()));
        }
        let failed = |why: &str| Fault::titled("Torrent File Not Loaded", why);
        let mut link = url::Url::parse(text(data, "link")).map_err(|_| failed("This result has no usable link."))?;
        for _ in 0..5 {
            let reply = Request::get(link.as_str()).allow_http().limit(TORRENT_FILE).timeout(60).send().await?;
            if let Some(next) = reply.header("location").filter(|_| (300..400).contains(&reply.status)) {
                if is_magnet(next) {
                    return Ok(Source::Magnet(next.to_owned()));
                }
                link = link.join(next).map_err(|_| failed("The link leads to an address that is not valid."))?;
                continue;
            }
            if !reply.ok() {
                return Err(failed(&format!("The tracker answered with HTTP {}.", reply.status)));
            }
            return if reply.body.starts_with(b"d") { Ok(Source::File(reply.body)) } else { Err(failed("The tracker sent something else than a torrent file.")) };
        }
        Err(failed("The link was redirected too often."))
    }

    async fn search(&self, query: &str) -> Result<Vec<Value>, Fault> {
        let settings = "Enter the address of your Jackett, such as http://192.168.1.10:9117, in the extension settings.";
        let base = kit::server(&kit::preference(&self.payload, "jackettParserUrl")).ok_or_else(|| Fault::setup("Jackett Address Needed", settings))?;
        let (key, wanted) = (kit::preference(&self.payload, "jackettApiKey"), self.categories());
        let mut pairs = vec![("Query", query)];
        if !key.is_empty() {
            pairs.push(("apikey", &key));
        }
        pairs.extend(wanted.iter().map(|number| ("Category", number.as_str())));
        let url = kit::address(&format!("{base}/api/v2.0/indexers/all/results"), &pairs);
        let reply = Request::get(url).allow_http().limit(24 * 1024 * 1024).timeout(90).send().await.map_err(|error| Fault::titled("Jackett Did Not Answer", error))?;
        if matches!(reply.status, 300..=399 | 401 | 403) {
            return Err(Fault::setup("Jackett Did Not Accept This", "Check the address and the API key of Jackett in the extension settings."));
        }
        let answer = kit::judge(&reply, "Jackett")?;
        let mut found: Vec<Value> = answer["Results"].as_array().ok_or_else(|| kit::unreadable("Jackett"))?.iter().filter_map(result).collect();
        found.sort_by_key(|item| std::cmp::Reverse(item["seeders"].as_i64()));
        Ok(found)
    }

    fn categories(&self) -> Vec<String> {
        CATEGORIES.iter().filter(|(name, _)| self.payload["preferences"][name] == true).map(|(_, number)| number.to_string()).collect()
    }

    async fn favorites(&self, ctx: &ExtensionContext) -> Vec<String> {
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        kit::array(&saved["hashes"]).iter().filter_map(Value::as_str).map(str::to_owned).collect()
    }

    async fn upload(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let Some(path) = kit::picked(payload, "torrentFile") else {
            return Err(kit::invalid(screen, payload, &[("torrentFile", "Choose a torrent file".into())]));
        };
        let (name, poster) = (files::name(&path), kit::entered(payload, "posterUrl"));
        if !poster.is_empty() && web::safe_link(&poster).is_none() {
            return Err(kit::invalid(screen, payload, &[("posterUrl", "Enter a web address, or leave this empty".into())]));
        }
        let bytes = match kit::blocking(move || files::contents(&path, TORRENT_FILE)).await {
            Ok(bytes) if bytes.starts_with(b"d") => bytes,
            Ok(_) => return Err(kit::invalid(screen, payload, &[("torrentFile", "This is not a torrent file".into())])),
            Err(error) => return Err(kit::invalid(screen, payload, &[("torrentFile", error)])),
        };
        let title = Some(kit::entered(payload, "title")).filter(|title| !title.is_empty()).unwrap_or(name);
        if !kit::confirm(ctx, "Upload this torrent?", &format!("\"{}\" goes to your TorrServer at {}.", kit::line(&title), self.server()?), "Upload").await? {
            return Ok(After::Stay);
        }
        self.add(&title, Source::File(bytes), &poster, true).await?;
        kit::set(screen, "values", Value::Null);
        Ok(After::Said("Torrent Added".into(), kit::line(&title)))
    }

    // ---- Views ----

    fn mine(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let favorites = kit::array(&screen["favorites"]);
        let mut torrents: Vec<&Value> = kit::array(&screen["torrents"]).iter().collect();
        torrents.sort_by_key(|torrent| !favorites.contains(&torrent["hash"]));
        let again = kit::refresh(view);
        let open = format!("Open in {}", self.player().0);
        let rows: Vec<Value> = torrents.iter().enumerate().take(2000).map(|(index, torrent)| {
            let loved = favorites.contains(&torrent["hash"]);
            let play = view.action(&open, "play", (*torrent).clone());
            let love = view.action(if loved { "Remove from Favorites" } else { "Add to Favorites" }, "love", torrent["hash"].clone());
            kit::key(view, &["cmd", "shift"], "p");
            let remove = view.action("Remove Torrent", "remove", (*torrent).clone());
            let size = Some(&torrent["size"]).filter(|size| kit::number(size).is_some_and(|size| size > 0.0)).map(kit::bytes).unwrap_or_default();
            kit::row(&format!("torrent-{index}"), text(torrent, "title"), "", "🎬", &[&size, if loved { "★ Favorite" } else { "" }], vec![play, love, remove, again.clone()])
        }).collect();
        let children = if rows.is_empty() { vec![ui::empty("List.EmptyView", "No Torrents Found", "Your TorrServer has no torrents yet.", &[again])] } else { rows };
        ("My Torrents".into(), ui::node("List", json!({"searchBarPlaceholder": "Search your torrents"}), children))
    }

    fn found(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut frame = self.frame(screen, view);
        let found = kit::array(&screen["found"]);
        if found.is_empty() {
            let (title, words) = if text(screen, "query").chars().count() < 3 { ("Search Torrents", "Enter at least 3 characters. Jackett then asks all its trackers, which can take a while.") } else { ("No Torrents Found", "No tracker has a shared torrent of this name.") };
            return ("Search Torrents".into(), ui::node("List", frame, vec![ui::empty("List.EmptyView", title, words, &[])]));
        }
        frame["isShowingDetail"] = json!(true);
        let open = format!("Open in {}", self.player().0);
        let rows = found.iter().enumerate().map(|(index, item)| {
            let mut actions = vec![];
            if item["magnet"].is_string() || item["link"].is_string() {
                actions.push(view.action(&open, "watch", item.clone()));
                actions.push(view.action("Add Torrent to Server", "add", item.clone()));
            }
            if let Some(link) = item["link"].as_str() {
                actions.push(view.action("Download Torrent File", "open", link));
            }
            if let Some(magnet) = item["magnet"].as_str() {
                actions.push(kit::copy(view, "Copy Magnet", magnet, "Copied the Magnet Link"));
            }
            if let Some(page) = item["page"].as_str() {
                actions.push(view.action("Open in Browser", "open", page));
            }
            let title = text(item, "title");
            let mut row = kit::row(&format!("found-{index}"), title, "", "", &[], actions);
            let count = |name: &str| kit::int(&item[name]).map(kit::thousands).unwrap_or_default();
            let about = text(item, "about");
            let mut markdown = format!("**{}**", kit::quoted(&kit::line(title)));
            if !about.is_empty() {
                markdown.push_str(&format!("\n\n{}", kit::quoted(about)));
            }
            let facts = vec![
                kit::label(kit::ASIDE, "Category", text(item, "category")),
                kit::label(kit::ASIDE, "Size", &kit::bytes(&item["size"])),
                kit::label(kit::ASIDE, "Seeds", &count("seeders")),
                kit::label(kit::ASIDE, "Peers", &count("peers")),
                kit::label(kit::ASIDE, "Tracker", text(item, "tracker")),
                kit::label(kit::ASIDE, "Publish Date", text(item, "date")),
            ];
            kit::aside(&mut row, &markdown, facts);
            row
        });
        let rows = rows.collect();
        let total = usize::try_from(screen["total"].as_u64().unwrap_or(0)).unwrap_or(0);
        let title = if total > found.len() { format!("{} of {}", found.len(), kit::count(total, "result")) } else { kit::count(total, "result") };
        ("Search Torrents".into(), ui::node("List", frame, vec![ui::section(&title, rows)]))
    }

    fn checks(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let test = tests().get(text(screen, "session")).cloned().unwrap_or_default();
        let retry = view.action("Retry", "retry", Value::Null);
        let row = |id: &str, title: &str, icon: Value, note: &str| kit::row(id, title, "", icon, &[note], vec![retry.clone()]);
        let mut rows = vec![
            row("connection", "Connection Status", json!("raycast-globe"), &test.connection),
            row("login", "Login Status", json!("raycast-person"), &test.login),
            row("speed", "Connection Speed", json!("raycast-download"), &test.progress),
        ];
        if let Some(speed) = &test.speed {
            rows.push(row("done", "All Checks Finished", kit::tinted("raycast-checkmark", "green"), speed));
        }
        ("Test Connection".into(), ui::node("List", json!({"searchBarPlaceholder": "Checks"}), rows))
    }

    /// Starts the checks. They go on in the background and ask for a new drawing.
    fn start(&self, ctx: &ExtensionContext, session: &str) -> Result<(), Fault> {
        let (server, sign_in) = (self.server()?, self.sign_in());
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let run = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let first = Test { run, changed: true, connection: "Trying to connect…".into(), login: "Waiting…".into(), progress: "Waiting…".into(), speed: None };
        tests().insert(session.to_owned(), first);
        let probe = Probe { ctx: ctx.clone(), session: session.to_owned(), run };
        ctx.spawn(async move { check(probe, server, sign_in).await })?;
        Ok(())
    }
}

// ---- Connection test ----

/// What the test has found so far.
#[derive(Clone, Default)]
struct Test {
    run: u64,
    changed: bool,
    connection: String,
    login: String,
    progress: String,
    speed: Option<String>,
}

/// The tests of the open commands.
fn tests() -> MutexGuard<'static, BTreeMap<String, Test>> {
    static TESTS: Mutex<BTreeMap<String, Test>> = Mutex::new(BTreeMap::new());
    TESTS.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Probe {
    ctx: ExtensionContext,
    session: String,
    run: u64,
}

impl Probe {
    /// Notes something. `false` when the command was closed or the test started again.
    fn note(&self, change: impl FnOnce(&mut Test)) -> bool {
        let known = match tests().get_mut(&self.session).filter(|test| test.run == self.run) {
            Some(test) => {
                change(test);
                test.changed = true;
                true
            }
            None => false,
        };
        known && self.ctx.invalidate().is_ok()
    }
}

async fn ask(server: &str, path: &str, sign_in: Option<&str>, timeout: Duration) -> Result<reqwest::Response, String> {
    let url = url::Url::parse(&format!("{server}{path}")).map_err(|_| "Invalid address")?;
    let mut request = kit::client()?.get(kit::routed(&url)).timeout(timeout);
    if let Some(value) = sign_in {
        request = request.header("Authorization", value);
    }
    request.send().await.map_err(|error| if error.is_timeout() { "No answer in time".into() } else { "Could not connect".to_owned() })
}

async fn check(probe: Probe, server: String, sign_in: Option<String>) {
    const REFUSED: &str = "Login failed: the login or the password is wrong";
    let stopped = |connection: String, login: &str| {
        probe.note(|test| (test.connection, test.login, test.progress) = (connection, login.into(), "–".into()));
    };
    match ask(&server, "/", sign_in.as_deref(), Duration::from_secs(10)).await {
        Err(problem) => return stopped(format!("{problem}: {server}"), "–"),
        Ok(reply) if reply.status() == 401 => return stopped("The server answers, but refuses the login".into(), REFUSED),
        Ok(reply) if !reply.status().is_success() => return stopped(format!("The server answers with HTTP {}", reply.status().as_u16()), "–"),
        Ok(_) => {}
    }
    if !probe.note(|test| (test.connection, test.login, test.progress) = (format!("Connected to {server}"), "Checking…".into(), "0%".into())) {
        return;
    }
    let begun = Instant::now();
    let mut reply = match ask(&server, &format!("/download/{TEST_SIZE}"), sign_in.as_deref(), TEST_TIME).await {
        Ok(reply) if reply.status().is_success() => reply,
        Ok(reply) if reply.status() == 401 => return stopped(format!("Connected to {server}"), REFUSED),
        _ => {
            probe.note(|test| (test.login, test.progress) = ("Login successful".into(), "The test file could not be loaded".into()));
            return;
        }
    };
    let (mut loaded, all, mut drawn) = (0u64, TEST_SIZE * 1024 * 1024, Instant::now());
    if !probe.note(|test| test.login = "Login successful".into()) {
        return;
    }
    while loaded < all {
        match reply.chunk().await {
            Ok(Some(part)) => loaded += part.len() as u64,
            Ok(None) => break,
            Err(_) => {
                probe.note(|test| test.progress = "The test stopped before its end".into());
                return;
            }
        }
        if drawn.elapsed() > Duration::from_millis(500) {
            drawn = Instant::now();
            if !probe.note(|test| test.progress = format!("{}%", (loaded * 100 / all).min(100))) {
                return;
            }
        }
    }
    if loaded == 0 {
        probe.note(|test| test.progress = "The test file is empty".into());
        return;
    }
    let speed = megabits(loaded, begun.elapsed());
    probe.note(|test| (test.progress, test.speed) = ("100%".into(), Some(format!("Average speed: {speed:.2} Mbps"))));
}

fn megabits(bytes: u64, time: Duration) -> f64 {
    bytes as f64 * 8.0 / 1_000_000.0 / time.as_secs_f64().max(0.001)
}

impl App for Torr {
    fn home(&self) -> Value {
        match self.command.as_str() {
            "upload" => json!({"form": true}),
            "jackett-parser" => json!({"search": kit::REMOTE}),
            "test-connection" => json!({"test": true}),
            _ => json!({}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match self.command.as_str() {
            "upload" => self.server().map(|_| ()),
            "test-connection" => self.start(ctx, text(screen, "session")),
            "jackett-parser" => {
                let query = text(screen, "query").trim().to_owned();
                kit::set(screen, "found", Value::Null);
                if query.chars().count() < 3 {
                    return Ok(());
                }
                let mut found = self.search(&query).await?;
                kit::set(screen, "total", found.len());
                found.truncate(ROWS);
                kit::set(screen, "found", found);
                Ok(())
            }
            _ => {
                let torrents = self.torrents().await?;
                kit::set(screen, "torrents", torrents);
                kit::set(screen, "favorites", self.favorites(ctx).await);
                Ok(())
            }
        }
    }

    async fn tick(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let changed = tests().get_mut(text(screen, "session")).is_some_and(|test| std::mem::take(&mut test.changed));
        Ok(if changed { After::Redraw } else { After::Stay })
    }

    fn frame(&self, screen: &Value, _view: &mut View) -> Value {
        kit::searched(screen, "Search torrents (min 3 characters)")
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match self.command.as_str() {
            "upload" => {
                let fields = vec![
                    kit::describe("", "Upload a new torrent to your TorrServer."),
                    kit::one_file("torrentFile", "Torrent File", screen),
                    kit::field("TextField", "title", "Title", screen, json!(""), json!({"placeholder": "The file name is used when this is empty"})),
                    kit::field("TextField", "posterUrl", "Poster URL", screen, json!(""), json!({"placeholder": "https://example.com/poster.jpg"})),
                ];
                let submit = view.submit("Upload Torrent", "upload", Value::Null);
                ("Upload Torrent".into(), kit::form(fields, vec![submit]))
            }
            "jackett-parser" => self.found(screen, view),
            "test-connection" => self.checks(screen, view),
            _ => self.mine(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let title = kit::line(text(&data, "title"));
        match verb {
            "upload" => self.upload(ctx, payload, screen).await,
            "retry" => {
                self.start(ctx, text(screen, "session"))?;
                Ok(After::Redraw)
            }
            "play" => self.play(ctx, &title, text(&data, "hash")).await,
            "watch" => {
                let hash = self.add(&title, self.source(&data).await?, "", false).await?;
                self.play(ctx, &title, &hash).await
            }
            "add" => {
                if !kit::confirm(ctx, "Add this torrent?", &format!("\"{title}\" goes to your TorrServer at {}.", self.server()?), "Add").await? {
                    return Ok(After::Stay);
                }
                self.add(&title, self.source(&data).await?, "", true).await?;
                Ok(After::Said("Torrent Added".into(), title))
            }
            "love" => {
                let hash = data.as_str().unwrap_or_default().to_owned();
                let mut loved = self.favorites(ctx).await;
                let known = loved.contains(&hash);
                if known {
                    loved.retain(|other| *other != hash);
                } else {
                    loved.push(hash);
                }
                kit::remember(ctx, STORE, "hashes", json!(loved)).await?;
                kit::set(screen, "favorites", loved);
                Ok(After::Said(if known { "Removed from Favorites" } else { "Added to Favorites" }.into(), String::new()))
            }
            _ => {
                let hash = text(&data, "hash").to_owned();
                if !kit::confirm(ctx, "Remove this torrent?", &format!("\"{title}\" is removed from your TorrServer."), "Remove").await? {
                    return Ok(After::Stay);
                }
                let request = self.request(Method::POST, "/torrents")?.body(Body::Json(json!({"action": "rem", "hash": hash})));
                judge(&request.send().await.map_err(|error| kit::unsure(&error, "Refresh the list before you try again."))?)?;
                let mut loved = self.favorites(ctx).await;
                if loved.contains(&hash) {
                    loved.retain(|other| *other != hash);
                    kit::remember(ctx, STORE, "hashes", json!(loved)).await?;
                }
                Ok(After::Changed("Torrent Removed".into(), title))
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        // A running test notices this and ends.
        tests().remove(text(payload, "sessionId"));
    }
    kit::serve(&Torr { command: command.to_owned(), payload: payload.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests_of_values {
    use super::*;

    #[test]
    fn a_player_gets_an_address_of_one_piece() {
        assert_eq!(stream("http://nas:8090", "Мой дом/2", "abc1"), "http://nas:8090/stream/%D0%9C%D0%BE%D0%B9%20%D0%B4%D0%BE%D0%BC%2F2.m3u?link=abc1&m3u&fn=file.m3u");
        assert_eq!(hash_of(&json!({"hash": "ab12"})).as_deref(), Some("ab12"));
        assert_eq!((hash_of(&json!({"hash": "a&b"})), hash_of(&json!(null))), (None, None));
    }

    #[test]
    fn only_shared_torrents_are_results() {
        let item = result(&json!({"Title": "T", "Seeders": 3, "Link": "http://j/dl?x=1", "TrackerId": "", "Tracker": "One", "PublishDate": "2026-01-02T00:00:00"})).unwrap();
        assert_eq!((&item["link"], &item["magnet"], &item["tracker"], &item["date"]), (&json!("http://j/dl?x=1"), &json!(null), &json!("One"), &json!("2026-01-02")));
        let item = result(&json!({"Title": "T", "Seeders": 1, "Link": "magnet:?xt=urn:btih:1"})).unwrap();
        assert_eq!((&item["link"], &item["magnet"]), (&json!(null), &json!("magnet:?xt=urn:btih:1")));
        for bad in [json!(null), json!({"Title": "T"}), json!({"Title": "T", "Seeders": 0}), json!({"Seeders": 1})] {
            assert_eq!(result(&bad), None);
        }
    }

    #[test]
    fn categories_and_the_player_come_from_the_settings() {
        let torr = Torr { command: "list".into(), payload: json!({"preferences": {"Movies": true, "TV": false, "OtherMisc": true, "mediaPlayerApp": "/Applications/IINA.app", "login": "a", "password": "b"}}) };
        assert_eq!(torr.categories(), ["2000", "8010"]);
        assert_eq!((torr.player().0.as_str(), torr.sign_in().as_deref()), ("IINA", Some("Basic YTpi")));
        let torr = Torr { command: "list".into(), payload: json!({"preferences": {"mediaPlayerApp": {"name": "VLC", "path": "C:\\VLC\\vlc.exe"}, "login": "a"}}) };
        assert_eq!((torr.player().0.as_str(), torr.sign_in()), ("VLC", None));
    }

    #[test]
    fn speed_is_in_megabits() {
        assert!((megabits(10_000_000, Duration::from_secs(4)) - 20.0).abs() < 1e-9);
    }
}
