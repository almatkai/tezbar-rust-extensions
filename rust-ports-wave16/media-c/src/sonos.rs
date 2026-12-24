//! Sonos: controls the speakers on the local network over their own UPnP interface.
//!
//! The speakers are found with one SSDP question to the network. The address of a speaker that
//! answered is kept, so that the next command can go straight to it.
use crate::shared::{self, between, Step};
use serde_json::{json, Value};
use std::{net::Ipv4Addr, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;
use url::Url;

const MENU: &str = "now-playing";
const NO_SYSTEM: &str = "No Sonos system detected. Check that this computer is in the same network as your speakers.";
/// The speaker understood the request but cannot do it right now.
const REFUSED: &str = "The speaker refused this";

// ---- Finding the speakers ----

/// The address in a speaker's answer. Anything that is not a Sonos device in a private network
/// is ignored.
fn answered(reply: &str) -> Option<String> {
    let field = |name: &str| {
        let line = reply.lines().find(|line| line.split(':').next().is_some_and(|key| key.trim().eq_ignore_ascii_case(name)))?;
        Some(line.split_once(':')?.1.trim())
    };
    let sonos = field("server").is_some_and(|server| server.contains("Sonos")) || field("st").is_some_and(|st| st.contains("ZonePlayer"));
    speaker_host(field("location").filter(|_| sonos)?)
}

fn speaker_host(location: &str) -> Option<String> {
    let host = Url::parse(location).ok()?.host_str()?.to_owned();
    host.parse::<Ipv4Addr>().ok().filter(|ip| ip.is_private() || ip.is_link_local())?;
    Some(host)
}

/// Test builds never ask the network: the answer comes from the local test server.
#[cfg(feature = "fixture-network")]
async fn discover() -> Vec<String> {
    match web::Request::get("http://239.255.255.250/ssdp").allow_http().send().await {
        Ok(reply) => reply.text().split("\n\n").filter_map(answered).collect(),
        Err(_) => vec![],
    }
}

#[cfg(not(feature = "fixture-network"))]
async fn discover() -> Vec<String> {
    use tokio::net::UdpSocket;
    const ASK: &str = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:ZonePlayer:1\r\n\r\n";
    async fn listen(from: Ipv4Addr) -> Vec<String> {
        let Ok(socket) = UdpSocket::bind((from, 0)).await else { return vec![] };
        let mut hosts = vec![];
        let mut buffer = [0_u8; 2048];
        // Datagrams get lost, so the question is asked up to three times.
        for _ in 0..3 {
            if socket.send_to(ASK.as_bytes(), ("239.255.255.250", 1900)).await.is_err() {
                return hosts;
            }
            let until = tokio::time::Instant::now() + Duration::from_millis(1100);
            while let Ok(Ok((size, _))) = tokio::time::timeout_at(until, socket.recv_from(&mut buffer)).await {
                let text = String::from_utf8_lossy(buffer.get(..size).unwrap_or_default());
                hosts.extend(answered(&text).filter(|host| !hosts.contains(host)));
            }
            if !hosts.is_empty() {
                break;
            }
        }
        hosts
    }
    // With a VPN the system may pick the wrong network for multicast. The address used for the
    // way to the internet is a better guess; "connecting" UDP sends nothing.
    let mut main = Ipv4Addr::UNSPECIFIED;
    if let Ok(probe) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await {
        if probe.connect(("192.0.2.1", 9)).await.is_ok() {
            if let Ok(std::net::SocketAddr::V4(address)) = probe.local_addr() {
                main = *address.ip();
            }
        }
    }
    let (mut first, second) = tokio::join!(listen(main), listen(Ipv4Addr::UNSPECIFIED));
    first.extend(second);
    first
}

// ---- Talking to a speaker ----

/// Calls one action. `Err(REFUSED)` means that the speaker answered with a UPnP error.
async fn call(host: &str, service: &str, action: &str, arguments: &str) -> Result<String, String> {
    let instance = if service == "ZoneGroupTopology" { "" } else { "<InstanceID>0</InstanceID>" };
    let path = if service == "ZoneGroupTopology" { "/ZoneGroupTopology/Control".to_owned() } else { format!("/MediaRenderer/{service}/Control") };
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
         <u:{action} xmlns:u=\"urn:schemas-upnp-org:service:{service}:1\">{instance}{arguments}</u:{action}></s:Body></s:Envelope>"
    );
    let reply = web::Request::new(reqwest::Method::POST, format!("http://{host}:1400{path}"))
        .allow_http()
        .timeout(4)
        .limit(1024 * 1024)
        .header("SOAPACTION", format!("\"urn:schemas-upnp-org:service:{service}:1#{action}\""))
        .body(web::Body::Bytes(body.into_bytes(), "text/xml; charset=\"utf-8\"".into()))
        .send()
        .await
        .map_err(|_| "The speaker does not answer. Check that it is switched on.".to_owned())?;
    match reply.status {
        200..=299 => Ok(reply.text()),
        500 => Err(REFUSED.into()),
        status => Err(format!("The speaker answered with HTTP {status}")),
    }
}

/// The text of an element, with its entities replaced once.
fn element(xml: &str, name: &str) -> String {
    let text = between(xml, &format!("<{name}>"), &format!("</{name}>")).map(|(text, _)| text).unwrap_or_default();
    shared::unescape(text)
}

fn attribute(tag: &str, name: &str) -> String {
    let text = between(tag, &format!(" {name}=\""), "\"").map(|(text, _)| text).unwrap_or_default();
    shared::unescape(text)
}

#[derive(Debug, Clone, PartialEq)]
struct Group {
    /// The identifier of the speaker that leads the group.
    leader: String,
    host: String,
    name: String,
    rooms: Vec<String>,
    members: Vec<String>,
}

fn read_groups(state: &str) -> Vec<Group> {
    let mut out: Vec<Group> = vec![];
    for piece in state.split("<ZoneGroup ").skip(1) {
        let piece = piece.split("</ZoneGroup>").next().unwrap_or_default();
        let leader = attribute(&format!(" {}", piece.split('>').next().unwrap_or_default()), "Coordinator");
        let (mut host, mut lead, mut rooms, mut members) = (None, String::new(), vec![], vec![]);
        for member in piece.split("<ZoneGroupMember").skip(1) {
            let tag = member.split('>').next().unwrap_or_default();
            let (id, room) = (attribute(tag, "UUID"), ui::clean_line(&attribute(tag, "ZoneName"), 100));
            if id == leader {
                host = speaker_host(&attribute(tag, "Location"));
                lead.clone_from(&room);
            }
            // The second speaker of a stereo pair is hidden, and so are bridges.
            if attribute(tag, "Invisible") != "1" && !room.is_empty() {
                rooms.push(room);
                members.push(id);
            }
        }
        if let (Some(host), false) = (host, rooms.is_empty()) {
            let name = if rooms.len() > 1 { format!("{lead} + {}", rooms.len() - 1) } else { lead };
            out.push(Group { leader, host, name, rooms, members });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

async fn topology(host: &str) -> Result<Vec<Group>, String> {
    let answer = call(host, "ZoneGroupTopology", "GetZoneGroupState", "").await?;
    let groups = read_groups(&element(&answer, "ZoneGroupState"));
    if groups.is_empty() { Err(NO_SYSTEM.into()) } else { Ok(groups) }
}

/// All groups of the household, asked from any speaker of it.
async fn groups(ctx: &ExtensionContext) -> Result<Vec<Group>, String> {
    let known = shared::choices(ctx).await;
    let known = speaker_host(&format!("http://{}/", ui::text(&known, "speaker")));
    if let Some(host) = &known {
        if let Ok(groups) = topology(host).await {
            return Ok(groups);
        }
    }
    for host in discover().await.into_iter().take(4) {
        if let Ok(groups) = topology(&host).await {
            // Only a shortcut for the next time, so failing to save it does not matter.
            let _ = shared::choose(ctx, "speaker", json!(host)).await;
            return Ok(groups);
        }
    }
    Err(NO_SYSTEM.into())
}

/// The group that contains the chosen room, or the only group there is.
fn pick(groups: &[Group], chosen: &str) -> Option<Group> {
    let found = groups.iter().find(|group| !chosen.is_empty() && group.members.iter().any(|id| id == chosen));
    found.or(if let [only] = groups { Some(only) } else { None }).cloned()
}

async fn active(ctx: &ExtensionContext) -> Result<Option<Group>, String> {
    let groups = groups(ctx).await?;
    let choices = shared::choices(ctx).await;
    Ok(pick(&groups, ui::text(&choices, "room")))
}

// ---- What plays ----

fn line(title: &str, artist: &str) -> String {
    let (title, artist) = (ui::clean_line(title, 300), ui::clean_line(artist, 200));
    if title.is_empty() || artist.is_empty() { format!("{title}{artist}") } else { format!("{title} - {artist}") }
}

/// The name of what plays, from the descriptions of the source and of the current track.
fn playing(media: &str, track: &str) -> String {
    let title = |xml: &str| element(xml, "dc:title");
    let song = line(&title(track), &element(track, "dc:creator"));
    // Spotify Connect and similar sources describe themselves as a line-in; the song is in the
    // track then. Otherwise a described source is a radio station.
    let virtual_line = element(media, "upnp:class").contains("linein");
    if (!media.contains("<DIDL") || virtual_line) && !song.is_empty() {
        return song;
    }
    let station = line(&title(media), "");
    if station.is_empty() { song } else { station }
}

struct Now {
    group: String,
    playing: bool,
    text: String,
}

async fn now(group: &Group) -> Result<Now, String> {
    let ask = |action: &'static str| call(&group.host, "AVTransport", action, "");
    let (state, media, position) = tokio::join!(ask("GetTransportInfo"), ask("GetMediaInfo"), ask("GetPositionInfo"));
    let state = element(&state?, "CurrentTransportState");
    let media = element(&media.unwrap_or_default(), "CurrentURIMetaData");
    let track = element(&position.unwrap_or_default(), "TrackMetaData");
    Ok(Now { group: group.name.clone(), playing: matches!(state.as_str(), "PLAYING" | "TRANSITIONING"), text: playing(&media, &track) })
}

// ---- Actions ----

async fn toggle(group: &Group) -> Result<String, String> {
    let state = element(&call(&group.host, "AVTransport", "GetTransportInfo", "").await?, "CurrentTransportState");
    let plays = matches!(state.as_str(), "PLAYING" | "TRANSITIONING");
    let (action, arguments) = if plays { ("Pause", "") } else { ("Play", "<Speed>1</Speed>") };
    call(&group.host, "AVTransport", action, arguments).await.map_err(|reason| match reason == REFUSED {
        true => "Can't toggle playback in the current state".into(),
        false => reason,
    })?;
    Ok(if plays { format!("Paused in {}", group.name) } else { format!("Playing in {}", group.name) })
}

async fn skip(group: &Group, forward: bool) -> Result<String, String> {
    let action = if forward { "Next" } else { "Previous" };
    call(&group.host, "AVTransport", action, "").await.map_err(|reason| match reason == REFUSED {
        true => "The current media cannot be skipped".into(),
        false => reason,
    })?;
    Ok(if forward { "Skipped to the next track".into() } else { "Went back to the previous track".into() })
}

async fn volume(group: &Group, change: i64) -> Result<String, String> {
    let service = "GroupRenderingControl";
    // Keeps the balance between the rooms while the group's volume changes.
    call(&group.host, service, "SnapshotGroupVolume", "").await?;
    let answer = call(&group.host, service, "SetRelativeGroupVolume", &format!("<Adjustment>{change}</Adjustment>")).await?;
    let level = element(&answer, "NewVolume").parse::<u8>().map_err(|_| "The speaker did not say how loud it is now")?;
    Ok(format!("{} volume to {level}%", if change > 0 { "Increased" } else { "Decreased" }))
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
    let Some(group) = active(ctx).await? else {
        ctx.host("host.window.launchCommand", json!({"commandName": "set-group", "launchContext": {}})).await.map_err(|_| "Choose a group with “Set Active Group” first")?;
        return Ok(sdk::no_view("Choose which group to control"));
    };
    let step = shared::int(&payload["preferences"]["volumeStep"]).filter(|n| (1..=20).contains(n)).unwrap_or(2);
    let said = match command {
        "increase-volume" => volume(&group, step).await?,
        "decrease-volume" => volume(&group, -step).await?,
        "next-track" => skip(&group, true).await?,
        "previous-track" => skip(&group, false).await?,
        _ => toggle(&group).await?,
    };
    // The menu shows the change right away. It is only a mirror, so it cannot fail the command.
    let _ = update(ctx).await;
    Ok(sdk::no_view(&said))
}

// ---- Choosing the group ----

async fn choose_group(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut said = None;
    match shared::step(ctx, op, payload, state, json!({"screen": "groups"})).await? {
        Step::Show { .. } => {}
        Step::Verb(_, data) => {
            shared::choose(ctx, "room", data["leader"].clone()).await?;
            said = Some(format!("Now controlling “{}”", ui::text(&data, "name")));
            let _ = update(ctx).await;
        }
        Step::Done(reply) => return Ok(reply),
    }
    let groups = match groups(ctx).await {
        Ok(groups) => groups,
        Err(reason) => return Ok(shared::failed(state, "No Sonos system detected", &reason, "")),
    };
    let choices = shared::choices(ctx).await;
    let current = pick(&groups, ui::text(&choices, "room"));
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows = groups
        .iter()
        .map(|group| {
            let mark = if current.as_ref() == Some(group) { "✓ Active" } else { "" };
            let actions = [view.action("Control This Group", "group", json!({"leader": group.leader, "name": group.name})), refresh.clone()];
            let rooms = if group.rooms.len() > 1 { group.rooms.join(", ") } else { String::new() };
            shared::row(&group.leader, &group.name, &rooms, "🔊", &[mark.to_owned()], &actions)
        })
        .collect();
    let reply = shared::finish(state, view, "Set Active Group", ui::node("List", json!({"searchBarPlaceholder": "Which group would you like to control?"}), rows));
    Ok(match said {
        Some(text) => shared::say(reply, &text),
        None => reply,
    })
}

// ---- The menu in the menu bar or system tray ----

struct Menu {
    on: bool,
    /// Changes with every start and stop, so that a slow answer from before is dropped.
    turn: u64,
    /// The number of the newest question, and of the one whose answer is shown.
    asked: u64,
    answered: u64,
    /// How many rounds to wait after a failure, so that a missing system is not searched for all day.
    pause: u32,
    shown: Option<Value>,
}

static STATE: Mutex<Menu> = Mutex::const_new(Menu { on: false, turn: 0, asked: 0, answered: 0, pause: 0, shown: None });

fn menu_text(raw: &str) -> String {
    let line = shared::clip(&ui::clean_line(raw, 400), 60);
    if line.is_empty() { "-".into() } else { line }
}

/// What the menu shows for the state of the system.
fn menu(state: &Result<Option<Now>, String>, note: Option<&str>) -> Value {
    let fixed = |id: &str, text: &str| json!({"id": id, "title": menu_text(text), "enabled": false});
    let mut items = vec![];
    let title = match state {
        Ok(Some(now)) => {
            let what = if now.text.is_empty() { "Nothing is playing" } else { &now.text };
            items.push(fixed("status", what));
            items.push(fixed("group", &format!("Group: {}", now.group)));
            items.push(json!({"id": "toggle", "title": if now.playing { "Pause" } else { "Play" }}));
            items.push(json!({"id": "next", "title": "Next Track"}));
            items.push(json!({"id": "previous", "title": "Previous Track"}));
            if now.text.is_empty() { "Sonos".to_owned() } else { format!("{} {}", if now.playing { "▶" } else { "⏸" }, now.text) }
        }
        Ok(None) => {
            items.push(fixed("status", "Choose which group to control"));
            "Sonos: no group chosen".to_owned()
        }
        Err(reason) => {
            items.push(fixed("status", reason));
            "No Sonos system".to_owned()
        }
    };
    items.extend(note.map(|note| fixed("note", note)));
    items.extend([
        json!({"id": "line", "kind": "separator", "title": "-"}),
        json!({"id": "choose", "title": "Set Active Group", "commandName": "set-group"}),
        json!({"id": "refresh", "title": "Refresh Now"}),
        json!({"id": "remove", "title": "Remove This Menu"}),
    ]);
    let title = menu_text(&title);
    json!({"resourceId": MENU, "title": title, "tooltip": title, "icon": "resources/icon.png", "items": items})
}

async fn look(ctx: &ExtensionContext) -> Result<Option<Now>, String> {
    match active(ctx).await? {
        Some(group) => now(&group).await.map(Some),
        None => Ok(None),
    }
}

/// Asks the speakers without holding the menu, so that it stays usable meanwhile. A slow answer
/// never replaces the answer to a later question.
async fn update_with(ctx: &ExtensionContext, note: Option<&str>) -> Result<(), String> {
    let (turn, number) = {
        let mut menu = STATE.lock().await;
        if !menu.on {
            return Ok(());
        }
        menu.asked += 1;
        (menu.turn, menu.asked)
    };
    let state = look(ctx).await;
    let mut menu = STATE.lock().await;
    if menu.turn != turn || number < menu.answered {
        return Ok(());
    }
    menu.answered = number;
    menu.pause = if state.is_err() { 8 } else { 0 };
    let spec = self::menu(&state, note);
    if menu.shown.as_ref() != Some(&spec) {
        ui::checked(ctx.host("host.tray.set", spec.clone()).await?, "Tezbar could not show the menu")?;
        menu.shown = Some(spec);
    }
    Ok(())
}

async fn update(ctx: &ExtensionContext) -> Result<(), String> {
    update_with(ctx, None).await
}

async fn stop() {
    let mut menu = STATE.lock().await;
    (menu.on, menu.shown) = (false, None);
    menu.turn += 1;
}

async fn activate(ctx: &ExtensionContext) -> Result<(), String> {
    {
        let mut menu = STATE.lock().await;
        (menu.on, menu.shown) = (true, None);
        menu.turn += 1;
    }
    let shown = update(ctx).await;
    if shown.is_ok() {
        let lease = ctx.host("host.background.retain", json!({"key": MENU, "durable": true, "data": {}})).await;
        if lease.is_ok_and(|reply| reply["retained"] == true && reply["key"] == MENU) {
            return Ok(());
        }
        // Without the lease the menu would freeze, so it is taken away again.
        let _ = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await;
    }
    stop().await;
    shown.and(Err("Tezbar could not keep the menu running. Try again.".into()))
}

/// Refreshes the menu every fifteen seconds. It does nothing until the menu is switched on.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    let pause = if cfg!(feature = "fixture-network") { Duration::from_millis(60) } else { Duration::from_secs(15) };
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(pause).await;
            let wait = {
                let mut menu = STATE.lock().await;
                let wait = menu.pause > 0;
                menu.pause = menu.pause.saturating_sub(1);
                wait
            };
            if !wait {
                let _ = update(&background).await;
            }
        }
    })
}

/// Tezbar restarted while the menu was on.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != MENU {
        return Err("Unknown background key".into());
    }
    activate(ctx).await?;
    Ok(json!(true))
}

async fn remove(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = ctx.host("host.background.release", json!({"key": MENU})).await?;
    if reply["retained"] != false {
        return Err("Tezbar could not stop the menu. Try again.".into());
    }
    stop().await;
    ui::checked(ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?, "Tezbar could not remove the menu. Try again.")?;
    Ok(())
}

async fn from_menu(ctx: &ExtensionContext, action: &str) -> Result<(), String> {
    match action {
        "toggle" | "next" | "previous" => {
            let group = active(ctx).await?.ok_or("Choose which group to control")?;
            match action {
                "toggle" => toggle(&group).await?,
                action => skip(&group, action == "next").await?,
            };
            update(ctx).await
        }
        "refresh" => update(ctx).await,
        "remove" => remove(ctx).await,
        _ => Ok(()),
    }
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENU {
        return Err("Unknown tray resource".into());
    }
    // An error here would end the whole extension, so the menu shows it instead.
    if let Err(reason) = from_menu(ctx, ui::text(params, "actionId")).await {
        let _ = update_with(ctx, Some(&reason)).await;
    }
    Ok(json!(true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "set-group" {
        return choose_group(ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if command != "now-playing" {
        return act(ctx, command, payload).await;
    }
    activate(ctx).await?;
    let place = if cfg!(target_os = "macos") { "menu bar" } else { "system tray" };
    Ok(sdk::no_view(&format!("Sonos is in the {place} now")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_speakers_in_a_private_network_are_accepted() {
        let reply = |server: &str, location: &str| format!("HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age = 1800\r\nLocation: {location}\r\nSERVER: {server}\r\n\r\n");
        let good = "http://192.168.1.20:1400/xml/device_description.xml";
        assert_eq!(answered(&reply("Linux UPnP/1.0 Sonos/83.1 (ZPS9)", good)).as_deref(), Some("192.168.1.20"));
        for (server, location) in [("Router", good), ("Sonos", "http://8.8.8.8:1400/"), ("Sonos", "http://evil.example/"), ("Sonos", ""), ("Sonos", "http://127.0.0.1/")] {
            assert_eq!(answered(&reply(server, location)), None, "{server} {location}");
        }
        assert_eq!(answered("привет"), None);
    }

    const STATE: &str = "<ZoneGroupState><ZoneGroups>\
        <ZoneGroup Coordinator=\"R1\" ID=\"R1:1\"><ZoneGroupMember UUID=\"R2\" Location=\"http://192.168.1.22:1400/x\" ZoneName=\"Bad\"/>\
        <ZoneGroupMember UUID=\"R1\" Location=\"http://192.168.1.21:1400/x\" ZoneName=\"Кухня &amp; Bar\"><Satellite UUID=\"S\" ZoneName=\"Sub\"/></ZoneGroupMember></ZoneGroup>\
        <ZoneGroup Coordinator=\"R3\" ID=\"R3:1\"><ZoneGroupMember UUID=\"R3\" Location=\"http://192.168.1.23:1400/x\" ZoneName=\"Attic\"/>\
        <ZoneGroupMember UUID=\"R4\" Location=\"http://192.168.1.24:1400/x\" ZoneName=\"Attic\" Invisible=\"1\"/></ZoneGroup>\
        <ZoneGroup Coordinator=\"B\" ID=\"B:1\"><ZoneGroupMember UUID=\"B\" Location=\"http://192.168.1.25:1400/x\" ZoneName=\"BOOST\" Invisible=\"1\"/></ZoneGroup>\
        </ZoneGroups></ZoneGroupState>";

    #[test]
    fn groups_are_named_after_their_leader() {
        let groups = read_groups(STATE);
        assert_eq!(groups.iter().map(|g| (g.name.as_str(), g.host.as_str())).collect::<Vec<_>>(), [("Attic", "192.168.1.23"), ("Кухня & Bar + 1", "192.168.1.21")]);
        assert_eq!(pick(&groups, "R2").unwrap().leader, "R1");
        assert!(pick(&groups, "").is_none() && pick(&groups, "gone").is_none());
        assert_eq!(pick(&groups[..1], "gone").unwrap().leader, "R3");
        for odd in ["", "<ZoneGroup ", "<ZoneGroup Coordinator=\"R\"><ZoneGroupMember UUID=\"R\"", "🔊"] {
            assert!(read_groups(odd).is_empty());
        }
    }

    #[test]
    fn songs_and_stations_are_told_apart() {
        let song = "<DIDL-Lite><item><dc:title>Rock &amp; Roll</dc:title><dc:creator>Кино</dc:creator></item></DIDL-Lite>";
        let radio = "<DIDL-Lite><item><dc:title>Radio 1</dc:title><upnp:class>object.item.audioItem.audioBroadcast</upnp:class></item></DIDL-Lite>";
        let connect = "<DIDL-Lite><item><dc:title>Spotify</dc:title><upnp:class>object.item.audioItem.linein</upnp:class></item></DIDL-Lite>";
        assert_eq!(playing("", song), "Rock & Roll - Кино");
        assert_eq!(playing("NOT_IMPLEMENTED", song), "Rock & Roll - Кино");
        assert_eq!(playing(radio, song), "Radio 1");
        assert_eq!(playing(connect, song), "Rock & Roll - Кино");
        assert_eq!((playing(connect, ""), playing("", "")), ("Spotify".into(), String::new()));
    }

    #[test]
    fn the_menu_fits_every_state() {
        let now = |text: &str, playing| Ok(Some(Now { group: "Attic".into(), playing, text: text.into() }));
        let shown = menu(&now("Song", true), None);
        assert_eq!((shown["title"].as_str(), shown["items"][2]["title"].as_str()), (Some("▶ Song"), Some("Pause")));
        assert_eq!(menu(&now("", false), None)["title"], "Sonos");
        assert!(menu(&now(&"ж".repeat(900), false), None)["title"].as_str().unwrap().chars().count() <= 61);
        assert_eq!(menu(&Err(NO_SYSTEM.into()), Some("x"))["items"][1]["title"], "x");
    }
}
