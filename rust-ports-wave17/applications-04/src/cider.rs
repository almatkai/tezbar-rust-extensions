//! Cider, a player for Apple Music, through the local web interface it offers on port 10767.
use crate::kit::{self, array, icon, line, note, text, After, App, Fact, Fault, Row, View, Why};
use chrono::Datelike;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{safe_link, Request}};

const API: &str = "http://localhost:10767/api/v1";
/// Songs of the queue that are drawn.
const SONGS: usize = 150;
/// Cider reports the position a little late.
const LEAD: f64 = 0.25;

struct Cider {
    token: String,
    command: String,
}

impl Cider {
    async fn ask(&self, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let url = format!("{API}{path}");
        let post = body.is_some();
        let request = match body {
            Some(Value::Null) => Request::new(reqwest::Method::POST, url),
            Some(body) => Request::post(url, body),
            None => Request::get(url),
        };
        let request = request.allow_http().timeout(2).header("apptoken", self.token.as_str());
        let sent = if post { kit::write(request).await } else { request.send().await };
        let reply = sent.map_err(|error| {
            if error.contains("may still") {
                return Fault::titled("Cider Did Not Answer", error);
            }
            Fault::titled("Couldn't Connect to Cider", "Make sure Cider is running and its web interface is on (Settings, Connectivity), then try again.")
        })?;
        let refused = matches!(reply.status, 401 | 403) || reply.json().is_ok_and(|answer| answer["error"] == "UNAUTHORIZED_APP_TOKEN");
        if refused {
            return Err(Fault::setup("Cider Refused the Token", "Create a token in Cider under Settings, Connectivity, and enter it in the extension settings."));
        }
        kit::judge(&reply, "Cider")
    }

    async fn post(&self, path: &str, body: Value) -> Result<(), Fault> {
        self.ask(path, Some(body)).await.map(|_| ())
    }

    /// What is playing, or `None`.
    async fn playing(&self) -> Result<Option<Value>, Fault> {
        let mut answer = self.ask("/playback/now-playing", None).await?;
        let info = answer.get_mut("info").map(Value::take).unwrap_or_default();
        Ok(info["playParams"].is_object().then_some(info))
    }

    async fn queue(&self) -> Result<Vec<Value>, Fault> {
        let answer = self.ask("/playback/queue", None).await?;
        Ok(array(&answer).iter().map(song).collect())
    }

    /// Where the song of a drawn row is now. The queue moves on by itself.
    async fn place(&self, row: &Value) -> Result<(usize, usize), Fault> {
        let queue = self.queue().await?;
        let here = |index: &usize| queue.get(*index).is_some_and(|song| song["id"] == row["id"]);
        let index = row["index"].as_u64().and_then(|index| usize::try_from(index).ok()).filter(here);
        let index = index.or_else(|| queue.iter().position(|song| song["id"] == row["id"]));
        index.map(|index| (index, queue.len())).ok_or_else(|| Fault::titled("The Queue Has Changed", "This song is no longer in the queue."))
    }

    async fn lyrics(&self, song: &str) -> Vec<Value> {
        let answer = self.ask(&format!("/lyrics/{}", sdk::encode_component(song)), None).await.unwrap_or_default();
        array(&answer).iter().take(500).map(|line| json!({"start": line["start"].as_f64().unwrap_or(0.0), "text": ui::clean_line(text(line, "text"), 500)})).collect()
    }
}

fn song_id(info: &Value) -> String {
    let ids = &info["playParams"];
    [&ids["catalogId"], &ids["id"]].into_iter().map(kit::id).find(|id| !id.is_empty()).unwrap_or_default()
}

fn or_unknown(value: String) -> String {
    if value.is_empty() { "Unknown".into() } else { value }
}

fn genres(info: &Value) -> String {
    array(&info["genreNames"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}

/// The address of a cover, asked for in the size that is shown.
fn cover(info: &Value, side: u32) -> String {
    let url = text(&info["artwork"], "url").replace("{w}x{h}", &format!("{side}x{side}")).replace("{w}", &side.to_string()).replace("{h}", &side.to_string());
    safe_link(&url).filter(|url| url.starts_with("https:")).unwrap_or_default()
}

fn date(info: &Value) -> String {
    kit::moment(text(info, "releaseDate")).map(|date| format!("{}/{}/{}", date.month(), date.day(), date.year())).unwrap_or_default()
}

/// Seconds as minutes and seconds.
fn clock(seconds: f64) -> String {
    let seconds = if seconds.is_finite() { seconds.clamp(0.0, 360_000.0) as u64 } else { 0 };
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn length(info: &Value) -> f64 {
    info["durationInMillis"].as_f64().unwrap_or(0.0) / 1000.0
}

fn song(entry: &Value) -> Value {
    let info = &entry["attributes"];
    let own = kit::id(&entry["id"]);
    json!({
        "id": if own.is_empty() { song_id(info) } else { own }, "name": line(info, "name"), "artist": line(info, "artistName"), "album": line(info, "albumName"),
        "genres": genres(info), "length": clock(length(info)), "date": date(info), "art": cover(info, 400), "icon": cover(info, 80),
    })
}

/// The line that is sung at `time`, or -1 before the first.
fn current(lines: &[Value], time: f64) -> i64 {
    let after = lines.iter().position(|line| line["start"].as_f64().is_some_and(|start| start > time)).unwrap_or(lines.len());
    i64::try_from(after).unwrap_or(0) - 1
}

/// `mm:ss`, or up to three digits of seconds.
fn timestamp(raw: &str) -> Option<u64> {
    let digits = |s: &str, most: usize| !s.is_empty() && s.len() <= most && s.bytes().all(|b| b.is_ascii_digit());
    let (minutes, seconds) = raw.trim().split_once(':').unwrap_or(("0", raw.trim()));
    if !digits(minutes, 2) || !digits(seconds, 3) {
        return None;
    }
    Some(minutes.parse::<u64>().ok()? * 60 + seconds.parse::<u64>().ok()?)
}

impl App for Cider {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command, "live": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, _why: Why) -> Result<(), Fault> {
        if screen["kind"] == "show-queue" {
            let queue = self.queue().await?;
            screen["total"] = json!(queue.len());
            screen["songs"] = json!(queue.into_iter().take(SONGS).collect::<Vec<_>>());
            return Ok(());
        }
        let Some(info) = self.playing().await? else {
            screen["song"] = Value::Null;
            return Ok(());
        };
        let id = song_id(&info);
        let wanted = screen["kind"] == "synced-lyrics" || info["hasLyrics"] == true;
        if screen["song"]["id"] != id || (wanted && screen["lyrics"].is_null()) {
            screen["lyrics"] = if wanted { json!(self.lyrics(&id).await) } else { Value::Null };
        }
        let time = info["currentPlaybackTime"].as_f64().unwrap_or(0.0);
        if screen["kind"] == "synced-lyrics" {
            screen["song"] = json!({"id": id, "name": line(&info, "name")});
            screen["line"] = json!(current(array(&screen["lyrics"]), time + LEAD));
            return Ok(());
        }
        screen["song"] = json!({
            "id": id, "name": or_unknown(line(&info, "name")), "artist": or_unknown(line(&info, "artistName")), "album": or_unknown(line(&info, "albumName")),
            "genres": genres(&info), "time": format!("{} / {}", clock(time), clock(length(&info))), "date": date(&info), "art": cover(&info, 600), "hasLyrics": info["hasLyrics"],
        });
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let shared = vec![kit::refresh(view)];
        match text(screen, "kind") {
            "show-queue" => ("Queue".into(), draw_queue(screen, view, &shared)),
            "synced-lyrics" => ("Synced Lyrics".into(), draw_lyrics(screen, view, &shared)),
            _ => ("Now Playing".into(), draw_playing(&screen["song"], array(&screen["lyrics"]), &shared)),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        let after = |title: &str| Ok(After::Changed(title.into(), line(&data, "name")));
        match verb {
            "jump" => {
                let start = data["start"].as_f64().unwrap_or(0.0);
                self.post("/playback/seek", json!({"position": (start - LEAD).max(0.0)})).await?;
                Ok(After::Reload)
            }
            "play" => {
                let (index, _) = self.place(&data).await?;
                self.post("/playback/queue/change-to-index", json!({"index": index})).await?;
                after("Playing")
            }
            "remove" => {
                let (index, _) = self.place(&data).await?;
                self.post("/playback/queue/remove-by-index", json!({"index": index})).await?;
                after("Removed From the Queue")
            }
            "up" | "down" => {
                let (index, total) = self.place(&data).await?;
                let target = if verb == "up" { index.checked_sub(1) } else { Some(index + 1).filter(|target| *target < total) };
                let Some(target) = target else { return Ok(After::Reload) };
                self.post("/playback/queue/move-to-position", json!({"startIndex": index, "destinationIndex": target})).await?;
                Ok(After::Reload)
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear the queue?", "All songs are removed from the queue of Cider.", "Clear Queue").await? {
                    return Ok(After::Stay);
                }
                self.post("/playback/queue/clear-queue", Value::Null).await?;
                Ok(After::Changed("Queue Cleared".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn picture(url: &str) -> String {
    if url.is_empty() { "No album art".into() } else { format!("![Album art]({url})") }
}

fn draw_playing(song: &Value, lyrics: &[Value], shared: &[String]) -> Value {
    if !song.is_object() {
        return kit::list(vec![ui::empty("List.EmptyView", "Not Playing", "Play something in Cider first.", shared)], json!({"actionIds": shared}));
    }
    let art = picture(text(song, "art"));
    let row = |id: &str, title: &str, what: &str, glyph: &str, panel: &str| {
        let mut item = Row { id, title: if title.is_empty() { "Unknown" } else { title }, subtitle: what, icon: icon(glyph, "#FA586A"), actions: shared.to_vec(), ..Row::default() }.build();
        kit::aside(&mut item, panel, vec![]);
        item
    };
    let mut rows = vec![
        row("title", text(song, "name"), "Title", "music", &art),
        row("artist", text(song, "artist"), "Artist", "person", &art),
        row("album", text(song, "album"), "Album", "circle-filled", &art),
        row("genre", text(song, "genres"), "Genre", "star", &art),
        row("albumArt", "Album Art", "Shown at the side", "camera", &art),
    ];
    if song["hasLyrics"] == true {
        let words: Vec<String> = lyrics.iter().map(|line| ui::escape_markdown(text(line, "text"))).collect();
        let words = words.join("\n\n");
        rows.push(row("lyrics", "Lyrics", "Select to read", "document", if words.trim().is_empty() { "No lyrics found" } else { &words }));
    }
    rows.push(row("time", text(song, "time"), "Position and Duration", "clock", &art));
    rows.push(row("date", text(song, "date"), "Release Date", "calendar", &art));
    kit::list(rows, json!({"isShowingDetail": true, "actionIds": shared}))
}

fn draw_queue(screen: &Value, view: &mut View, shared: &[String]) -> Value {
    let songs = array(&screen["songs"]);
    if songs.is_empty() {
        let hint = "Cider has no queue to show. It is empty, or too long for Cider to hand over.";
        return kit::list(vec![ui::empty("List.EmptyView", "Nothing in the Queue", hint, shared)], json!({"actionIds": shared}));
    }
    let mut rows = vec![];
    for (index, song) in songs.iter().enumerate() {
        let about = json!({"index": index, "id": song["id"], "name": song["name"]});
        let mut actions = vec![view.action("Play", "play", about.clone()), kit::danger(view, "Remove", "remove", about.clone())];
        kit::key(view, &["ctrl"], "x");
        actions.push(kit::danger(view, "Clear Queue", "clear", Value::Null));
        if index > 0 {
            actions.push(view.action("Move Up", "up", about.clone()));
            kit::key(view, &["cmd", "shift"], "arrowUp");
        }
        if index + 1 < screen["total"].as_u64().and_then(|total| usize::try_from(total).ok()).unwrap_or(songs.len()) {
            actions.push(view.action("Move Down", "down", about));
            kit::key(view, &["cmd", "shift"], "arrowDown");
        }
        actions.extend_from_slice(shared);
        let small = text(song, "icon");
        let mut item = Row {
            id: &format!("{index}-{}", text(song, "id")),
            title: text(song, "name"),
            subtitle: text(song, "artist"),
            icon: if small.is_empty() { icon("music", "#FA586A") } else { json!({"source": small}) },
            accessories: vec![note(text(song, "length"))],
            keywords: vec![text(song, "album").to_owned()],
            actions,
        }
        .build();
        let fact = |title, key| Fact::Label(title, or_unknown(text(song, key).to_owned()));
        let genre = if text(song, "genres").contains(", ") { "Genres" } else { "Genre" };
        kit::aside(&mut item, &picture(text(song, "art")), vec![
            fact("Name", "name"), fact("Artist", "artist"), fact("Album", "album"), fact(genre, "genres"), fact("Duration", "length"), fact("Release Date", "date"),
        ]);
        rows.push(item);
    }
    let total = screen["total"].as_u64().unwrap_or(0);
    let title = if total > SONGS as u64 { format!("First {SONGS} of {total} songs") } else { format!("{total} songs") };
    kit::list(vec![ui::section(&title, rows)], json!({"isShowingDetail": true, "actionIds": shared}))
}

fn draw_lyrics(screen: &Value, view: &mut View, shared: &[String]) -> Value {
    let lines = array(&screen["lyrics"]);
    if lines.is_empty() || !screen["song"].is_object() {
        let hint = "Nothing is playing, or this song has no lyrics.";
        return kit::list(vec![ui::empty("List.EmptyView", "No Lyrics Found", hint, shared)], json!({"actionIds": shared}));
    }
    let now = screen["line"].as_i64().unwrap_or(-1);
    let rows = lines.iter().enumerate().map(|(index, line)| {
        let words = text(line, "text");
        let place = i64::try_from(index).unwrap_or(i64::MAX);
        let mut actions = vec![view.action("Jump to Lyric", "jump", json!({"start": line["start"]}))];
        if !words.is_empty() {
            actions.push(kit::copy(view, "Copy Lyric", words, "Lyric copied"));
        }
        actions.extend_from_slice(shared);
        Row {
            id: &index.to_string(),
            title: if words.is_empty() { "..." } else { words },
            icon: match place.cmp(&now) {
                std::cmp::Ordering::Less => icon("circle-filled", "#FA586A"),
                std::cmp::Ordering::Equal => icon("play", "#FA586A"),
                std::cmp::Ordering::Greater => icon("circle", "#8E8E93"),
            },
            accessories: if place == now { vec![kit::tag("Now", "red")] } else { vec![] },
            actions,
            ..Row::default()
        }
        .build()
    });
    let rows = rows.collect();
    kit::list(vec![ui::section(text(&screen["song"], "name"), rows)], json!({"actionIds": shared}))
}

/// The commands without a window. The answer is the message for the user.
async fn command(cider: &Cider, arguments: &Value) -> Result<&'static str, Fault> {
    Ok(match cider.command.as_str() {
        "next-track" => cider.post("/playback/next", Value::Null).await.map(|()| "Skipped to the next track")?,
        "previous-track" => cider.post("/playback/previous", Value::Null).await.map(|()| "Went to the previous track")?,
        "toggle-autoplay" => cider.post("/playback/toggle-autoplay", Value::Null).await.map(|()| "Toggled autoplay")?,
        "play-pause" => cider.post("/playback/playpause", Value::Null).await.map(|()| "Toggled playback")?,
        "stop-playback" => cider.post("/playback/stop", Value::Null).await.map(|()| "Stopped playback")?,
        "add-to-library" => cider.post("/playback/add-to-library", Value::Null).await.map(|()| "Added to the library")?,
        "favorite-track" => {
            cider.post("/playback/add-to-library", Value::Null).await?;
            cider.post("/playback/set-rating", json!({"rating": 1})).await.map_err(|fault| Fault { title: "Added to the Library, but Not to the Favorites".into(), ..fault })?;
            "Added to the favorites"
        }
        "adjust-volume" => {
            let volume = text(arguments, "volume").trim().trim_end_matches('%').trim_end().parse::<u8>().ok().filter(|volume| *volume <= 100);
            let volume = volume.ok_or_else(|| Fault::titled("Invalid Volume", "The volume is a whole number from 0 to 100."))?;
            cider.post("/playback/volume", json!({"volume": f64::from(volume) / 100.0})).await?;
            "Volume adjusted. The slider in Cider may not show it."
        }
        "seek" => {
            let position = timestamp(text(arguments, "timestamp")).ok_or_else(|| Fault::titled("Invalid Timestamp", "Enter minutes and seconds (1:23), or up to three digits of seconds."))?;
            let info = cider.playing().await?.ok_or_else(|| Fault::titled("Nothing Is Playing", "Cider is running, but no song is playing."))?;
            if position as f64 >= length(&info) {
                return Err(Fault::titled("Invalid Timestamp", format!("The song is only {} long.", clock(length(&info)))));
            }
            cider.post("/playback/seek", json!({"position": position})).await?;
            "Moved to the timestamp"
        }
        _ => return Err("Unknown command".into()),
    })
}

pub async fn handle(ctx: &ExtensionContext, command_name: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let cider = Cider { token: text(preferences, "token").trim().to_owned(), command: command_name.to_owned() };
    if cider.token.chars().any(|c| c.is_control() || !c.is_ascii()) {
        return Err("The Cider token contains characters that no token has. Enter it again in the extension settings.".into());
    }
    if matches!(command_name, "now-playing" | "show-queue" | "synced-lyrics") {
        return kit::serve(&cider, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    match command(&cider, &payload["argumentValues"]).await {
        Ok(said) => {
            if preferences["exitOnSuccess"] == true {
                kit::hide(ctx).await;
            }
            Ok(sdk::no_view(said))
        }
        Err(fault) => {
            if fault.settings {
                let _ = kit::open_settings(ctx).await;
            }
            Err(fault.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_read_strictly() {
        assert_eq!(["1:23", "0:05", "90", "7", " 12:03 "].map(timestamp), [Some(83), Some(5), Some(90), Some(7), Some(723)]);
        for bad in ["", ":5", "1:", "1:2:3", "-5", "1234", "100:00", "1:1234", "٣", "a", "1.5"] {
            assert_eq!(timestamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_current_line_follows_the_time() {
        let lines = [json!({"start": 1.0}), json!({"start": 4.0}), json!({"start": 9.0})];
        assert_eq!([0.0, 1.0, 3.9, 4.0, 100.0].map(|time| current(&lines, time)), [-1, 0, 0, 1, 2]);
        assert_eq!(current(&[], 5.0), -1);
    }

    #[test]
    fn odd_songs_do_no_harm() {
        let odd = song(&json!({"attributes": {"name": 5, "durationInMillis": -1, "releaseDate": "x", "artwork": {"url": "javascript:{w}x{h}"}}}));
        assert_eq!((text(&odd, "name"), text(&odd, "length"), text(&odd, "date"), text(&odd, "art")), ("", "0:00", "", ""));
        assert_eq!(cover(&json!({"artwork": {"url": "https://a.example/{w}x{h}bb.jpg"}}), 80), "https://a.example/80x80bb.jpg");
        assert_eq!((clock(f64::NAN), clock(200.9), clock(1e300)), ("0:00".into(), "3:20".into(), "6000:00".into()));
        assert_eq!(song_id(&json!({"playParams": {"id": "i.1", "catalogId": 77}})), "77");
    }
}
