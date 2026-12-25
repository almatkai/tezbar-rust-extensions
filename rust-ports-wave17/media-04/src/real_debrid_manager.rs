//! Downloads and torrents in a Real-Debrid account, new ones, and what the account may still load.
//!
//! The service allows 250 requests a minute and counts refused ones too, so nothing here asks by
//! itself. Everything that changes the account is sent once.
use crate::{
    files,
    kit::{self, text, After, App, Fault, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Body, Reply, Request}};

const SERVICE: &str = "Real-Debrid";
const API: &str = "https://api.real-debrid.com/rest/1.0";
const TORRENT_FILE: usize = 1024 * 1024;
/// Files of one torrent that are listed.
const FILES: usize = 1000;

struct Debrid {
    command: String,
    payload: Value,
}

// ---- Requests ----

fn explain(status: u16, code: &str) -> Fault {
    let known = match code {
        "hoster_not_free" => "This needs a premium account.",
        "hoster_unsupported" => "This hoster is not supported.",
        "wrong_torrent_file_invalid" => "The torrent file is not valid.",
        "unknown_ressource" => "Real-Debrid does not have this any more. Refresh the list.",
        "wrong_parameter" => "Real-Debrid did not accept the values it was sent.",
        "bad_token" => return explain(401, ""),
        _ => "",
    };
    if !known.is_empty() {
        return Fault::titled("Real-Debrid Refused This", known);
    }
    match status {
        401 => Fault::setup("Token Not Accepted", "Real-Debrid did not accept the token. Copy it again into the extension settings.").page("Show My Token", "https://real-debrid.com/apitoken"),
        400 | 403 | 503 if !code.is_empty() => Fault::titled("Real-Debrid Refused This", format!("The reason it gives: {}", code.replace('_', " "))),
        _ => kit::refused(status, SERVICE),
    }
}

fn judge(reply: &Reply) -> Result<Value, Fault> {
    if !reply.ok() {
        return Err(explain(reply.status, &kit::show(&reply.json().unwrap_or_default()["error"])));
    }
    if reply.body.is_empty() {
        return Ok(Value::Null);
    }
    kit::judge(reply, SERVICE)
}

impl Debrid {
    fn token(&self) -> Result<String, Fault> {
        kit::key_from(&self.payload, "api_token").ok_or_else(|| Fault::setup("Token Needed", "Enter the API token of your Real-Debrid account in the extension settings.").page("Show My Token", "https://real-debrid.com/apitoken"))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let token = self.token()?;
        judge(&kit::read(|| Request::get(format!("{API}{path}")).bearer(&token).timeout(20)).await?)
    }

    /// A change, sent once.
    async fn send(&self, method: Method, path: &str, body: Body) -> Result<Value, Fault> {
        let request = Request::new(method, format!("{API}{path}")).bearer(&self.token()?).body(body).timeout(30);
        judge(&request.send().await.map_err(|error| kit::unsure(&error, "Look at your downloads and torrents before you try again."))?)
    }

    async fn list(&self, what: &str) -> Result<Vec<Value>, Fault> {
        let limit = kit::preference(&self.payload, "item_limit").parse::<u16>().unwrap_or(100).clamp(1, 1000);
        // Without entries the answer is empty.
        match self.get(&format!("/{what}?limit={limit}")).await? {
            Value::Null => Ok(vec![]),
            Value::Array(list) => Ok(list),
            _ => Err(kit::unreadable(SERVICE)),
        }
    }

    async fn torrent(&self, id: &str) -> Result<Value, Fault> {
        let found = self.get(&format!("/torrents/info/{}", sdk::encode_component(id))).await?;
        if found["id"].is_string() { Ok(found) } else { Err(kit::unreadable(SERVICE)) }
    }

    async fn unlock(&self, link: &str) -> Result<Value, Fault> {
        self.send(Method::POST, "/unrestrict/link", Body::Form(vec![("link".into(), link.into())])).await
    }

    async fn add_magnet(&self, link: &str) -> Result<Value, Fault> {
        self.send(Method::POST, "/torrents/addMagnet", Body::Form(vec![("magnet".into(), link.into())])).await
    }
}

// ---- Values ----

#[derive(Debug, PartialEq)]
enum Link {
    Page,
    Magnet,
}

fn recognize(raw: &str) -> Option<Link> {
    if raw.len() > 16_000 || raw.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let start = "magnet:?xt=urn:btih:";
    if raw.get(..start.len()).is_some_and(|scheme| scheme.eq_ignore_ascii_case(start)) {
        let hash = raw[start.len()..].bytes().take_while(u8::is_ascii_alphanumeric).count();
        return (hash >= 20).then_some(Link::Magnet);
    }
    web::safe_link(raw).map(|_| Link::Page)
}

/// "video", "audio", "application", or the ending of the file name.
fn kind(download: &Value) -> String {
    let name = text(download, "filename");
    let kind = text(download, "mimeType").split('/').next().unwrap_or_default();
    let kind = if kind.is_empty() { name.rsplit_once('.').map_or("unknown", |(_, ending)| ending) } else { kind };
    kit::line(&kind.to_lowercase())
}

fn playable(download: &Value) -> bool {
    matches!(kind(download).as_str(), "audio" | "video")
}

fn size(value: &Value) -> String {
    if kit::number(value).is_some_and(|size| size > 0.0) { kit::bytes(value) } else { "Unknown size".into() }
}

fn thumbnail(download: &Value) -> Option<String> {
    if text(download, "host") != "youtube.com" {
        return None;
    }
    let link = url::Url::parse(text(download, "link")).ok()?;
    let id = link.query_pairs().find(|(name, _)| name == "v")?.1.into_owned();
    (!id.is_empty() && id.len() < 40 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))).then(|| format!("https://img.youtube.com/vi/{id}/0.jpg"))
}

/// The words, the icon and the colour of a torrent's state.
fn state(status: &str) -> (&'static str, &'static str, &'static str) {
    match status {
        "waiting_files_selection" => ("Waiting for File Selection", "raycast-exclamationmark", "yellow"),
        "magnet_conversion" => ("Converting Magnet", "raycast-clock", "yellow"),
        "compressing" => ("Compressing", "raycast-folder", "yellow"),
        "uploading" => ("Uploading", "raycast-upload", "yellow"),
        "queued" => ("Queued", "raycast-clock", "yellow"),
        "downloading" => ("Downloading", "raycast-download", "blue"),
        "downloaded" => ("Downloaded", "raycast-checkmark", "green"),
        "dead" => ("Dead Torrent", "raycast-warning", "red"),
        "virus" => ("Virus Found", "raycast-warning", "red"),
        "magnet_error" => ("Magnet Error", "raycast-xmark", "red"),
        "error" => ("Error", "raycast-xmark", "red"),
        _ => ("Unknown State", "raycast-minus", "orange"),
    }
}

fn waiting(status: &str) -> bool {
    matches!(status, "magnet_conversion" | "waiting_files_selection")
}

fn finished(status: &str) -> bool {
    matches!(status, "downloaded" | "uploading")
}

fn progress(torrent: &Value) -> String {
    match kit::number(&torrent["progress"]) {
        Some(done) if done > 0.0 && done < 100.0 => format!("{done}%"),
        _ => String::new(),
    }
}

fn date(value: &Value) -> String {
    kit::moment(value).map(|at| at.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string()).unwrap_or_default()
}

fn duration(seconds: &Value) -> String {
    let all = kit::number(seconds).unwrap_or(0.0).clamp(0.0, 360_000.0).round();
    let (hours, minutes) = ((all / 3600.0).floor(), (all / 60.0).floor() % 60.0);
    if all < 1.0 { String::new() } else { format!("{hours:02}:{minutes:02}:{:02}", all % 60.0) }
}

/// What each hoster still allows, as a table.
fn traffic(hosts: &Value) -> String {
    let mut table = String::from("# Traffic\n\n| Domain | Remaining | Limit |\n|---|---|---|\n");
    let empty = hosts.as_object().is_none_or(serde_json::Map::is_empty);
    for (domain, info) in hosts.as_object().into_iter().flatten().take(500) {
        let links = info["type"] == "links";
        let left = if links { kit::count(usize::try_from(kit::int(&info["left"]).unwrap_or(0)).unwrap_or(0), "link") } else { size(&info["left"]) };
        let unit = match text(info, "type") { "links" => "links", "megabytes" => "MB", "gigabytes" => "GB", _ => "" };
        let period = match text(info, "reset") { "daily" => "day", "weekly" => "week", "monthly" => "month", _ => "" };
        let limit = match kit::int(&info["limit"]) {
            Some(limit) if limit > 0 && !period.is_empty() => format!("{limit} {unit} / {period}"),
            _ => "–".into(),
        };
        let domain = if domain == "remote" { "Remote" } else { domain };
        table.push_str(&format!("| {} | {left} | {limit} |\n", kit::quoted(&kit::line(domain))));
    }
    if empty { "# Traffic\n\nReal-Debrid reports no limits for this account.".into() } else { table }
}

// ---- Views ----

/// The actions of a download, for its row and its page. `page` is the verb that deletes there.
fn download_actions(download: &Value, players: &Value, delete: &str, view: &mut View) -> Vec<String> {
    let (id, link, original) = (text(download, "id"), text(download, "download"), text(download, "link"));
    let mut actions = vec![];
    if playable(download) {
        for player in kit::array(players) {
            actions.push(view.action(&format!("Stream in {}", text(player, "name")), "play", json!({"url": link, "app": player["path"]})));
        }
        actions.push(view.action("Stream in Browser", "open", format!("https://real-debrid.com/streaming-{}", sdk::encode_component(id))));
    }
    actions.push(view.action("Open in Browser", "open", link));
    actions.push(kit::copy(view, "Copy Download Link", link, "Copied the Download Link"));
    if text(download, "host") != "real-debrid.com" && !original.is_empty() {
        actions.push(kit::copy(view, "Copy Original Link", original, "Copied the Original Link"));
    }
    actions.push(view.action("Delete Download", delete, json!({"id": id, "name": download["filename"], "what": "downloads"})));
    actions
}

fn torrent_actions(torrent: &Value, delete: &str, view: &mut View) -> Vec<String> {
    let (id, status) = (text(torrent, "id"), text(torrent, "status"));
    let mut actions = vec![];
    if waiting(status) {
        actions.push(view.action("Select Files", "push", json!({"select": id})));
    }
    if finished(status) {
        actions.push(view.action("Send to Downloads", "send", id));
    }
    actions.push(view.action("Delete Torrent", delete, json!({"id": id, "name": torrent["filename"], "what": "torrents"})));
    actions
}

fn download_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (download, media) = (&screen["download"], &screen["media"]);
    let name = text(download, "filename");
    let actions = download_actions(download, &screen["players"], "remove", view);
    let host = kit::label("Detail", "Host", text(download, "host"));
    let added = kit::label("Detail", "Date Added", &date(&download["generated"]));
    if media.is_object() {
        let year = Some(kit::show(&media["year"])).filter(|y| !y.is_empty()).map(|y| format!(" ({y})")).unwrap_or_default();
        let mut markdown = format!("# {}\n\n", kit::quoted(&format!("{}{year}", kit::show(&media["filename"]))));
        let backdrop = kit::picture(&media["backdrop_path"]);
        if !backdrop.is_empty() {
            markdown.push_str(&format!("![]({backdrop})\n\n"));
        }
        markdown.push_str(&format!("{}\n\nReal-Debrid found these details by the name of the file. They may be wrong.", kit::quoted(name)));
        let show = media["type"] == "show";
        let kind = match text(media, "type") { "movie" => "Movie", "show" => "TV Show", "audio" => "Audio", _ => "" };
        let names = |field: &str, upper: bool| media[field].as_object().map(|all| all.iter().map(|(name, value)| if upper { kit::show(value).to_uppercase() } else { kit::line(name) }).take(30).collect::<Vec<_>>().join(", ")).unwrap_or_default();
        let rows = vec![
            kit::label("Detail", "Media Type", kind),
            kit::label("Detail", "Season", &if show { kit::show(&media["season"]) } else { String::new() }),
            kit::label("Detail", "Episode", &if show { kit::show(&media["episode"]) } else { String::new() }),
            kit::label("Detail", "Size", &size(&media["size"])),
            kit::label("Detail", "Duration", &duration(&media["duration"])),
            kit::label("Detail", "Formats", &names("availableFormats", true)),
            kit::label("Detail", "Qualities", &names("availableQualities", false)),
            host,
            added,
        ];
        return (kit::line(name), kit::detail(&markdown, rows, actions));
    }
    let picture = thumbnail(download).map(|url| format!("\n\n![]({url})")).unwrap_or_default();
    let rows = vec![host, kit::label("Detail", "File Type", &kind(download)), kit::label("Detail", "Size", &size(&download["filesize"])), kit::label("Detail", "Quality", text(download, "type")), added];
    (kit::line(name), kit::detail(&format!("# {}{picture}", kit::quoted(name)), rows, actions))
}

fn torrent_page(screen: &Value, view: &mut View) -> (String, Value) {
    let torrent = &screen["info"];
    let (name, status) = (text(torrent, "filename"), text(torrent, "status"));
    let mut actions = torrent_actions(torrent, "remove", view);
    actions.push(kit::refresh(view));
    let mut markdown = format!("# {}\n", kit::quoted(name));
    if finished(status) {
        markdown.push_str("\nSend this torrent to your downloads to get its files.\n");
    }
    if waiting(status) {
        markdown.push_str("\nSelect the files first. Real-Debrid loads them after that.\n");
    }
    let all = kit::array(&torrent["files"]);
    if !all.is_empty() {
        markdown.push_str("\n## Files\n\n");
        for file in all.iter().take(FILES) {
            let mark = if kit::int(&file["selected"]) == Some(1) { "✅" } else { "▫️" };
            markdown.push_str(&format!("- {mark} {} ({})\n", kit::quoted(&kit::line(text(file, "path").trim_start_matches('/'))), size(&file["bytes"])));
        }
        if all.len() > FILES {
            markdown.push_str(&format!("\nand {} more\n", all.len() - FILES));
        }
    }
    let rows = vec![
        kit::label("Detail", "Status", state(status).0),
        kit::label("Detail", "Progress", &progress(torrent)),
        kit::label("Detail", "Size", &size(&torrent["bytes"])),
        kit::label("Detail", "Date Added", &date(&torrent["added"])),
    ];
    (kit::line(name), kit::detail(&markdown, rows, actions))
}

fn selection_page(screen: &Value, view: &mut View) -> (String, Value) {
    let all = kit::array(&screen["files"]);
    let chosen = all.iter().filter(|file| file["selected"] == true).count();
    let confirm = view.action("Confirm Selection", "confirm", Value::Null);
    kit::key(view, &["cmd"], "return");
    let every = view.action(if chosen > 0 { "Deselect All" } else { "Select All" }, "every", chosen == 0);
    let rows: Vec<Value> = all.iter().enumerate().take(FILES).map(|(index, file)| {
        let on = file["selected"] == true;
        let toggle = view.action(if on { "Deselect" } else { "Select" }, "toggle", index);
        let icon = if on { kit::tinted("raycast-checkmark", "green") } else { json!("raycast-circle") };
        kit::row(&format!("file-{index}"), text(file, "path"), "", icon, &[&size(&file["bytes"])], vec![toggle, confirm.clone(), every.clone()])
    }).collect();
    let children = if rows.is_empty() {
        let again = kit::refresh(view);
        vec![ui::empty("List.EmptyView", "No Files Yet", "Real-Debrid is still reading this torrent. Refresh in a moment.", &[again])]
    } else {
        vec![ui::section(&format!("{chosen} of {} selected", all.len()), rows)]
    };
    ("Select Files".into(), ui::node("List", json!({"searchBarPlaceholder": "Search files"}), children))
}

fn account_page(screen: &Value) -> (String, Value) {
    let user = &screen["user"];
    let premium = user["type"] == "premium" && kit::number(&user["premium"]).is_some_and(|left| left > 0.0);
    let days = kit::moment(&user["expiration"]).map(|end| (end - chrono::Utc::now()).num_seconds()).filter(|left| *left > 0).map(|left| (left + 86_399) / 86_400);
    let rows = vec![
        kit::label("Detail", "Username", &kit::show(&user["username"])),
        kit::label("Detail", "Email", &kit::show(&user["email"])),
        kit::label("Detail", "Account", if premium { "Premium" } else { "Free" }),
        kit::label("Detail", "Premium Until", &date(&user["expiration"])),
        kit::label("Detail", "Days Remaining", &days.map(|d| d.to_string()).unwrap_or_default()),
        kit::label("Detail", "Fidelity Points", &kit::int(&user["points"]).map(kit::thousands).unwrap_or_else(|| "0".into())),
    ];
    let markdown = match screen["problem"].as_str() {
        Some(problem) => format!("# Traffic\n\n{}", kit::quoted(problem)),
        None => traffic(&screen["traffic"]),
    };
    ("Account & Traffic Info".into(), kit::detail(&markdown, rows, vec![]))
}

impl Debrid {
    fn rows(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (all, torrents) = (kit::array(&screen["rows"]), self.command == "torrents");
        let again = kit::refresh(view);
        let rows: Vec<Value> = all.iter().enumerate().map(|(index, entry)| {
            let id = format!("row-{index}");
            let name = text(entry, "filename");
            if torrents {
                let mut actions = vec![view.action("View More Details", "push", json!({"torrent": entry["id"]}))];
                actions.extend(torrent_actions(entry, "delete", view));
                actions.push(again.clone());
                let (words, icon, color) = state(text(entry, "status"));
                return kit::row(&id, name, "", kit::tinted(icon, color), &[&progress(entry), words, &size(&entry["bytes"])], actions);
            }
            let mut actions = vec![view.action("Show More Details", "push", json!({"download": entry, "players": screen["players"]}))];
            actions.extend(download_actions(entry, &screen["players"], "delete", view));
            actions.push(again.clone());
            let note = if kit::number(&entry["filesize"]).is_some_and(|size| size > 0.0) || text(entry, "type").is_empty() { size(&entry["filesize"]) } else { text(entry, "type").to_owned() };
            let icon = match kind(entry).as_str() { "video" => "🎬", "audio" => "🎵", "application" | "iso" => "📦", _ => "raycast-document" };
            kit::row(&id, name, "", icon, &[&note], actions)
        }).collect();
        let (title, what) = if torrents { ("Torrents", "torrents") } else { ("Downloads", "downloads") };
        let children = if rows.is_empty() { vec![ui::empty("List.EmptyView", &format!("No {title}"), &format!("Your Real-Debrid account has no {what}."), &[again])] } else { rows };
        (title.into(), ui::node("List", json!({"searchBarPlaceholder": format!("Search {what}")}), children))
    }

    /// The next step for a torrent that was just added.
    async fn added(&self, screen: &mut Value, answer: &Value) -> Result<After, Fault> {
        kit::set(screen, "values", Value::Null);
        let id = text(answer, "id");
        let said = |message: &str| Ok(After::Said("Torrent Added".into(), message.into()));
        if id.is_empty() {
            return said("Look at your torrents.");
        }
        // The torrent is there already, whatever happens to this question.
        let Ok(torrent) = self.torrent(id).await else { return said("Look at your torrents to select its files.") };
        if !waiting(text(&torrent, "status")) {
            return said(&kit::line(text(&torrent, "filename")));
        }
        if kit::array(&torrent["files"]).is_empty() {
            return said("Select its files under Torrents as soon as Real-Debrid has read it.");
        }
        Ok(After::Push(json!({"select": id})))
    }

    async fn submit(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let (link, file) = (kit::entered(payload, "link"), kit::picked(payload, "files"));
        let wrong = |screen: &mut Value, field: &str, words: &str| Err(kit::invalid(screen, payload, &[(field, words.to_owned())]));
        match (link.is_empty(), file) {
            (true, None) => wrong(screen, "link", "Enter a link, or choose a torrent file"),
            (false, Some(_)) => wrong(screen, "link", "Use either a link or a torrent file, not both"),
            (false, None) => match recognize(&link) {
                None => wrong(screen, "link", "This is neither a web address nor a magnet link"),
                Some(Link::Magnet) => {
                    let answer = self.add_magnet(&link).await?;
                    self.added(screen, &answer).await
                }
                Some(Link::Page) => {
                    let answer = self.unlock(&link).await?;
                    kit::set(screen, "values", Value::Null);
                    Ok(After::Said("Download Added".into(), kit::show(&answer["filename"])))
                }
            },
            (true, Some(path)) => {
                if !path.extension().is_some_and(|ending| ending.eq_ignore_ascii_case("torrent")) {
                    return wrong(screen, "files", "Choose a .torrent file");
                }
                let title = files::name(&path);
                let bytes = match kit::blocking(move || files::contents(&path, TORRENT_FILE)).await {
                    Ok(bytes) if bytes.starts_with(b"d") => bytes,
                    Ok(_) => return wrong(screen, "files", "This is not a torrent file"),
                    Err(error) => return wrong(screen, "files", &error),
                };
                if !kit::confirm(ctx, "Upload this torrent file?", &format!("{title} goes to your Real-Debrid account."), "Upload").await? {
                    return Ok(After::Stay);
                }
                let answer = self.send(Method::PUT, "/torrents/addTorrent", Body::Bytes(bytes, "application/x-bittorrent".into())).await?;
                self.added(screen, &answer).await
            }
        }
    }

    /// Unlocks every link of a finished torrent. Each one is sent once.
    async fn send_links(&self, id: &str) -> Result<After, Fault> {
        let torrent = self.torrent(id).await?;
        let links: Vec<String> = kit::array(&torrent["links"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
        if links.is_empty() {
            return Err(Fault::titled("Nothing to Send", "This torrent has no links yet."));
        }
        let (all, mut done) = (links.len(), 0);
        for link in links {
            if let Err(fault) = self.unlock(&link).await {
                return Err(Fault { message: format!("{done} of {all} files were sent. {}", fault.message), ..fault });
            }
            done += 1;
        }
        Ok(After::Said("Sent to Downloads".into(), kit::count(done, "file")))
    }

    async fn delete(&self, ctx: &ExtensionContext, data: &Value) -> Result<bool, Fault> {
        let what = if data["what"] == "torrents" { "torrents" } else { "downloads" };
        let question = format!("\"{}\" is removed from your Real-Debrid account. This cannot be undone.", kit::line(text(data, "name")));
        if !kit::confirm(ctx, if what == "torrents" { "Delete this torrent?" } else { "Delete this download?" }, &question, "Delete").await? {
            return Ok(false);
        }
        self.send(Method::DELETE, &format!("/{what}/delete/{}", sdk::encode_component(text(data, "id"))), Body::Empty).await?;
        Ok(true)
    }

    async fn send_copied(&self, ctx: &ExtensionContext) -> CoreResult {
        let reply = ctx.host("host.clipboard.read", json!({"format": "content"})).await?;
        let link = text(&reply, "text").trim().to_owned();
        let kind = recognize(&link).ok_or("The clipboard holds neither a web address nor a magnet link")?;
        self.token().map_err(String::from)?;
        let question = format!("This link from the clipboard goes to your Real-Debrid account:\n\n{}", kit::clip(&link, 300));
        if !kit::confirm(ctx, "Send to Real-Debrid?", &question, "Send").await? {
            return Ok(sdk::no_view("Nothing Was Sent"));
        }
        Ok(sdk::no_view(match kind {
            Link::Page => {
                self.unlock(&link).await.map_err(String::from)?;
                "Download Added"
            }
            Link::Magnet => {
                self.add_magnet(&link).await.map_err(String::from)?;
                "Magnet Added. Select its files under Torrents."
            }
        }))
    }
}

impl App for Debrid {
    fn home(&self) -> Value {
        match self.command.as_str() {
            "new-download" => json!({"form": true}),
            "account-info" => json!({"account": true}),
            _ => json!({"list": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.token()?;
        if screen["list"] == true {
            let rows = self.list(if self.command == "torrents" { "torrents" } else { "downloads" }).await?;
            kit::set(screen, "rows", rows);
            if self.command == "downloads" {
                let apps = ctx.host("host.apps.list", json!({})).await.unwrap_or_default();
                let players: Vec<Value> = files::players(&apps).into_iter().map(|(name, path)| json!({"name": name, "path": path})).collect();
                kit::set(screen, "players", players);
            }
        } else if screen["account"] == true {
            let (user, traffic) = tokio::join!(self.get("/user"), self.get("/traffic"));
            let user = user?;
            if !user.is_object() {
                return Err(kit::unreadable(SERVICE));
            }
            kit::set(screen, "user", user);
            match traffic {
                Ok(traffic) => kit::set(screen, "traffic", traffic),
                Err(fault) => kit::set(screen, "problem", fault.message),
            }
        } else if screen["download"].is_object() {
            let download = &screen["download"];
            if playable(download) && thumbnail(download).is_none() {
                // Many files have no such details; the page then shows what the list knows.
                let media = self.get(&format!("/streaming/mediaInfos/{}", sdk::encode_component(text(download, "id")))).await.unwrap_or_default();
                kit::set(screen, "media", media);
            }
        } else if let Some(id) = screen["torrent"].as_str().map(str::to_owned) {
            kit::set(screen, "info", self.torrent(&id).await?);
        } else if let Some(id) = screen["select"].as_str().map(str::to_owned) {
            let torrent = self.torrent(&id).await?;
            let all: Vec<Value> = kit::array(&torrent["files"]).iter().take(20_000).filter_map(|file| {
                let id = kit::int(&file["id"])?;
                Some(json!({"id": id, "path": text(file, "path").trim_start_matches('/'), "bytes": file["bytes"], "selected": kit::int(&file["selected"]) == Some(1)}))
            }).collect();
            kit::set(screen, "files", all);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["form"] == true {
            let fields = vec![
                kit::field("TextField", "link", "Link", screen, json!(""), json!({"placeholder": "Magnet or hoster link"})),
                kit::one_file("files", "Torrent File", screen),
                kit::describe("", "Use one of the two. A torrent file may have up to 1 MB."),
            ];
            let submit = view.submit("Add to Real-Debrid", "add", Value::Null);
            return ("New Download".into(), kit::form(fields, vec![submit]));
        }
        if screen["account"] == true {
            let (title, mut root) = account_page(screen);
            root["props"]["actionIds"] = json!([kit::refresh(view)]);
            return (title, root);
        }
        if screen["download"].is_object() {
            download_page(screen, view)
        } else if screen["torrent"].is_string() {
            torrent_page(screen, view)
        } else if screen["select"].is_string() {
            selection_page(screen, view)
        } else {
            self.rows(screen, view)
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "add" => self.submit(ctx, payload, screen).await,
            "play" => {
                let url = web::safe_link(text(&data, "url")).ok_or_else(|| Fault::titled("Cannot Play This", "Real-Debrid gave no usable link for this file."))?;
                files::open_with(ctx, &url, text(&data, "app")).await?;
                Ok(After::Stay)
            }
            "send" => self.send_links(data.as_str().unwrap_or_default()).await,
            "delete" => Ok(if self.delete(ctx, &data).await? { After::Changed("Deleted".into(), kit::line(text(&data, "name"))) } else { After::Stay }),
            "remove" => Ok(if self.delete(ctx, &data).await? { After::Return("Deleted".into(), kit::line(text(&data, "name"))) } else { After::Stay }),
            "toggle" | "every" => {
                if let Some(all) = screen.get_mut("files").and_then(Value::as_array_mut) {
                    for (index, file) in all.iter_mut().enumerate() {
                        let on = if verb == "every" { data == true } else { (file["selected"] == true) != (data == index) };
                        kit::set(file, "selected", on);
                    }
                }
                Ok(After::Redraw)
            }
            _ => {
                let all = kit::array(&screen["files"]);
                let chosen: Vec<String> = all.iter().filter(|file| file["selected"] == true).map(|file| file["id"].to_string()).collect();
                if chosen.is_empty() {
                    return Err(Fault::titled("No Files Selected", "Select at least one file."));
                }
                let ids = if chosen.len() == all.len() { "all".to_owned() } else { chosen.join(",") };
                let path = format!("/torrents/selectFiles/{}", sdk::encode_component(text(screen, "select")));
                self.send(Method::POST, &path, Body::Form(vec![("files".into(), ids)])).await?;
                Ok(After::Return("Files Selected".into(), kit::count(chosen.len(), "file")))
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Debrid { command: command.to_owned(), payload: payload.clone() };
    if command == "new-download-from-clipboard" {
        return if op == "extension:run-command" { app.send_copied(ctx).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_magnets_are_told_apart() {
        assert_eq!(recognize("https://hoster.example/file?x=1"), Some(Link::Page));
        assert_eq!(recognize("MAGNET:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=x"), Some(Link::Magnet));
        for bad in ["", "magnet:?xt=urn:btih:short", "ftp://a.b/c", "https://a.b/c d", "два слова", "magnet:?xt=urn:btihй"] {
            assert_eq!(recognize(bad), None, "{bad}");
        }
    }

    #[test]
    fn files_are_described() {
        assert_eq!(kind(&json!({"mimeType": "video/x-matroska", "filename": "a.mkv"})), "video");
        assert_eq!(kind(&json!({"mimeType": null, "filename": "образ.ISO"})), "iso");
        assert_eq!(kind(&json!({})), "unknown");
        assert_eq!((size(&json!(0)), size(&json!(2048))), ("Unknown size".into(), "2.0 KB".into()));
        assert_eq!((duration(&json!(3725.4)), duration(&json!(null))), ("01:02:05".into(), String::new()));
        assert_eq!((progress(&json!({"progress": 42.5})), progress(&json!({"progress": 100}))), ("42.5%".into(), String::new()));
        let video = |link: &str| thumbnail(&json!({"host": "youtube.com", "link": link}));
        assert_eq!(video("https://www.youtube.com/watch?a=1&v=abc_-1").as_deref(), Some("https://img.youtube.com/vi/abc_-1/0.jpg"));
        assert_eq!(video("https://www.youtube.com/watch?v=../x"), None);
    }

    #[test]
    fn traffic_becomes_a_table() {
        let table = traffic(&json!({"remote": {"left": 1_073_741_824, "type": "gigabytes"}, "host.example": {"left": 1, "type": "links", "limit": 10, "reset": "daily"}, "bad": null}));
        assert!(table.contains("| Remote | 1.0 GB | – |") && table.contains("| host\\.example | 1 link | 10 links / day |"), "{table}");
        assert!(traffic(&json!([])).contains("no limits"));
    }

    #[test]
    fn refusals_are_explained() {
        assert!(explain(401, "bad_token").setup && explain(403, "bad_token").setup);
        assert!(explain(403, "hoster_not_free").message.contains("premium"));
        assert!(explain(503, "too_many_active_downloads").message.contains("too many active downloads"));
        assert!(explain(500, "").message.contains("HTTP 500"));
    }
}
