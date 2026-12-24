//! Soundboard: plays the user's own MP3 files from a list, a grid or ten favourite commands.
//! The app plays one MP3 of up to 8 MiB per open command, copied into the extension's
//! temporary folder first, and stops it when that command ends.
use crate::shared::{self, list, pref};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "sounds";
const FEATURE: &str = "audio.local.v1";
const MAX_SOUNDS: usize = 200;
/// The app's limit for one sound.
const MAX_PLAYED: usize = 8 * 1024 * 1024;
/// Cover pictures inside a file are left out when it is played, so the file may be larger.
const MAX_FILE: u64 = 32 * 1024 * 1024;
/// A favourite's command must finish within the app's limit of five minutes.
const MAX_FAVOURITE: Duration = Duration::from_secs(290);
const ICONS: [(&str, &str); 10] = [
    ("Music", "Note"),
    ("SpeakerOn", "Speaker"),
    ("Megaphone", "Megaphone"),
    ("Bell", "Bell"),
    ("Star", "Star"),
    ("Heart", "Heart"),
    ("Trophy", "Trophy"),
    ("Bolt", "Bolt"),
    ("Emoji", "Face"),
    ("Alarm", "Alarm"),
];

// MP3

/// Length in bytes and samples per second and per frame of the MPEG Layer III frame that
/// starts with `head`.
fn frame(head: &[u8]) -> Option<(usize, u64, u64)> {
    let &[a, b, c, _, ..] = head else { return None };
    // Eleven sync bits, then two bits of version, and 01 for Layer III.
    if a != 0xFF || b & 0xE0 != 0xE0 || b & 0x06 != 0x02 {
        return None;
    }
    let version = (b >> 3) & 3;
    let rate = [44_100u64, 48_000, 32_000].get(usize::from((c >> 2) & 3)).copied()?;
    let (rate, samples, table): (u64, u64, [u64; 14]) = match version {
        3 => (rate, 1_152, [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320]),
        2 => (rate / 2, 576, [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]),
        0 => (rate / 4, 576, [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]),
        _ => return None,
    };
    let bits = table.get(usize::from(c >> 4).checked_sub(1)?)? * 1_000;
    let bytes = samples / 8 * bits / rate + u64::from((c >> 1) & 1);
    Some((usize::try_from(bytes).ok()?, rate, samples))
}

/// Where the sound starts in an MP3 file, and how long it plays.
fn measure(data: &[u8]) -> Result<(usize, Duration), String> {
    let mut start = 0;
    if let [b'I', b'D', b'3', _, _, flags, a, b, c, d, ..] = *data {
        let size = [a, b, c, d].iter().fold(0usize, |sum, byte| (sum << 7) | usize::from(byte & 0x7F));
        start = 10 + size + if flags & 0x10 != 0 { 10 } else { 0 };
    }
    let at = |position: usize| data.get(position..).and_then(frame);
    // Some encoders leave padding before the first frame. Two frames in a row are proof.
    let first = (start..data.len().min(start.saturating_add(65_536)))
        .find(|position| at(*position).is_some_and(|(bytes, ..)| bytes > 4 && at(position + bytes).is_some()))
        .ok_or_else(|| wrong_format(data))?;
    let (mut position, mut micros) = (first, 0u64);
    while let Some((bytes, rate, samples)) = at(position) {
        micros += samples * 1_000_000 / rate;
        position += bytes.max(4);
    }
    Ok((first, Duration::from_micros(micros)))
}

fn wrong_format(data: &[u8]) -> String {
    let kind = match data {
        [b'R', b'I', b'F', b'F', ..] => "This is a WAV file. ",
        [b'O', b'g', b'g', b'S', ..] => "This is an OGG file. ",
        [b'f', b'L', b'a', b'C', ..] => "This is a FLAC file. ",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "This is an M4A or MP4 file. ",
        _ => "",
    };
    format!("{kind}Only MP3 sounds can be played. Convert the file to MP3 first.")
}

struct Sound {
    data: Vec<u8>,
    start: usize,
    length: Duration,
}

fn read_sound(path: &Path) -> Result<Sound, String> {
    let file = File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "The sound file is no longer there",
        _ => "The sound file could not be read",
    })?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err("Choose a file, not a folder".into());
    }
    let mut data = vec![];
    file.take(MAX_FILE + 1).read_to_end(&mut data).map_err(|_| "The sound file could not be read")?;
    let (start, length) = measure(&data)?;
    if data.len() - start > MAX_PLAYED {
        return Err("This sound is too long. Tezbar plays files of up to 8 MB.".into());
    }
    Ok(Sound { data, start, length })
}

async fn play(ctx: &ExtensionContext, path: &str) -> Result<Duration, String> {
    if !ctx.supports(FEATURE) {
        return Err("This version of Tezbar cannot play sounds. Update Tezbar.".into());
    }
    let (path, folder) = (PathBuf::from(path), ctx.paths.temp_dir.clone());
    let (copy, length) = tokio::task::spawn_blocking(move || {
        let sound = read_sound(&path)?;
        let write = || -> std::io::Result<_> {
            let mut copy = tempfile::Builder::new().prefix("sound-").suffix(".mp3").tempfile_in(folder)?;
            copy.write_all(sound.data.get(sound.start..).unwrap_or_default())?;
            Ok(copy.into_temp_path())
        };
        let copy = write().map_err(|_| "The sound could not be prepared")?;
        Ok::<_, String>((copy, sound.length))
    })
    .await
    .map_err(|_| "The sound could not be prepared")??;
    // The app reads the file before it answers. The copy is deleted when it goes out of scope.
    let reply = ctx.play_audio(&copy.to_string_lossy()).await?;
    if reply["status"] != "accepted" {
        return Err("Tezbar could not play this sound".into());
    }
    Ok(length)
}

// The collection

async fn sounds(ctx: &ExtensionContext) -> Result<Value, String> {
    sdk::read_store(ctx, STORE).await.map_err(|_| "The saved list of sounds is damaged".into())
}

/// Changes the list of sounds in one step.
async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        let mut items = list(&store["items"]).to_vec();
        edit(&mut items)?;
        store["items"] = json!(items);
        Ok(())
    })
    .await
    .map(drop)
}

fn next_id(items: &[Value]) -> u64 {
    items.iter().filter_map(|item| item["id"].as_u64()).max().unwrap_or(0) + 1
}

/// Puts a sound in the list. A favourite number belongs to one sound: the last one wins.
fn put(items: &mut Vec<Value>, mut sound: Value) -> Result<(), String> {
    let favourite = sound["favourite"].as_u64().unwrap_or(0);
    let old = items.iter().position(|item| item["id"] == sound["id"]);
    if old.is_none() {
        if items.len() >= MAX_SOUNDS {
            return Err(format!("The board is full. It holds {MAX_SOUNDS} sounds."));
        }
        sound["id"] = next_id(items).into();
    }
    for item in items.iter_mut().filter(|item| favourite > 0 && item["favourite"] == favourite) {
        item["favourite"] = 0.into();
    }
    match old.and_then(|index| items.get_mut(index)) {
        Some(slot) => *slot = sound,
        None => items.push(sound),
    }
    Ok(())
}

fn shift(items: &mut [Value], id: &Value, up: bool) {
    let Some(from) = items.iter().position(|item| item["id"] == *id) else { return };
    let to = if up { from.checked_sub(1) } else { Some(from + 1).filter(|to| *to < items.len()) };
    if let Some(to) = to {
        items.swap(from, to);
    }
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The sound that is heard now, going by when it started and how long it is.
fn playing(state: &Value) -> Option<&Value> {
    (state["until"].as_i64()? > now()).then(|| &state["playing"])
}

/// The layout chosen in the view counts until the setting itself is changed.
fn layout<'a>(store: &'a Value, payload: &'a Value) -> &'a str {
    let setting = pref(payload, "layout");
    let chosen = if store["layoutSetting"] == setting { ui::text(store, "layout") } else { setting };
    if chosen == "grid" { "grid" } else { "list" }
}

async fn board(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    state["screen"] = "board".into();
    let store = sounds(ctx).await;
    let mut view = ui::View::default();
    let refresh = |view: &mut ui::View| view.action("Refresh", "refresh", Value::Null);
    let store = match store {
        Ok(store) => store,
        Err(error) => {
            let ids = [refresh(&mut view)];
            let empty = ui::empty("List.EmptyView", "The sounds could not be loaded", &error, &ids);
            let root = ui::node("List", json!({"actionIds": ids}), vec![empty]);
            return shared::finish(view, state, "Sounds", root);
        }
    };
    let items = list(&store["items"]).to_vec();
    let paths: Vec<String> = items.iter().map(|item| ui::text(item, "path").to_owned()).collect();
    let present = tokio::task::spawn_blocking(move || paths.iter().map(|path| Path::new(path).is_file()).collect::<Vec<_>>())
        .await
        .unwrap_or_default();
    let grid = layout(&store, payload) == "grid";
    let kind = if grid { "Grid" } else { "List" };
    let heard = playing(state).cloned();
    let mut rows = vec![];
    for (index, item) in items.iter().enumerate() {
        let id = &item["id"];
        let is_heard = heard.as_ref() == Some(id);
        let title = ui::text(item, "title");
        let mut ids = vec![view.action("Play Sound", "play", id.clone())];
        if heard.is_some() {
            let stop = view.action("Stop Sound", "stop", Value::Null);
            ids.insert(usize::from(!is_heard), stop);
        }
        ids.push(view.action("Edit Sound", "edit", id.clone()));
        if index > 0 {
            ids.push(view.action("Move Up", "up", id.clone()));
        }
        if index + 1 < items.len() {
            ids.push(view.action("Move Down", "down", id.clone()));
        }
        ids.push(view.action("Remove Sound", "remove", id.clone()));
        let favourite = item["favourite"].as_u64().filter(|n| *n > 0).map(|n| format!("Favourite {n}"));
        let missing = present.get(index) == Some(&false);
        let facts: Vec<String> = [
            is_heard.then(|| "Playing".to_owned()),
            missing.then(|| "File not found".to_owned()),
            favourite,
        ]
        .into_iter()
        .flatten()
        .collect();
        let icon = if missing { "Warning" } else { known_icon(ui::text(item, "icon")) };
        let id = format!("sound-{id}");
        rows.push(if grid {
            ui::node(
                "Grid.Item",
                json!({"id": id, "title": title, "subtitle": facts.join(" \u{b7} "), "content": icon, "actionIds": ids}),
                vec![],
            )
        } else {
            let mut row = ui::list_item(&id, title, &file_name(ui::text(item, "path")), None, ids);
            row["props"]["icon"] = icon.into();
            row["props"]["accessories"] = facts.iter().map(|text| json!({"text": text})).collect();
            row
        });
    }
    let ids = [
        view.action("Add Sound", "add", Value::Null),
        view.action(if grid { "Show as List" } else { "Show as Grid" }, "layout", if grid { "list" } else { "grid" }),
        refresh(&mut view),
    ];
    if rows.is_empty() {
        rows.push(ui::empty(
            &format!("{kind}.EmptyView"),
            "No sounds yet",
            "Choose Add Sound and pick an MP3 file from your computer.",
            &ids,
        ));
    }
    let mut root = ui::node(kind, json!({"actionIds": ids, "searchBarPlaceholder": "Filter sounds"}), rows);
    if grid {
        root["props"]["columns"] = 6.into();
    }
    shared::finish(view, state, "Sounds", root)
}

fn known_icon(wanted: &str) -> &'static str {
    ICONS.iter().find(|(icon, _)| *icon == wanted).unwrap_or(&ICONS[0]).0
}

async fn form(ctx: &ExtensionContext, state: &mut Value, note: Option<&str>) -> Result<Value, String> {
    state["screen"] = "form".into();
    let store = sounds(ctx).await?;
    let draft = state["draft"].clone();
    let is_new = draft["id"].is_null();
    let mut view = ui::View::default();
    let submit = view.submit(if is_new { "Add Sound" } else { "Save Sound" }, "save", Value::Null);
    let option = |value: String, title: String| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    let mut favourites = vec![option("0".into(), "None".into())];
    for number in 1..=10u64 {
        let owner = list(&store["items"]).iter().find(|item| item["favourite"] == number && item["id"] != draft["id"]);
        let title = match owner {
            Some(owner) => format!("Favourite {number} (now {})", shared::shorten(ui::text(owner, "title"), 40)),
            None => format!("Favourite {number}"),
        };
        favourites.push(option(number.to_string(), title));
    }
    let mut fields = vec![];
    if let Some(note) = note {
        fields.push(ui::node("Form.Description", json!({"text": note}), vec![]));
    }
    let path = ui::text(&draft, "path");
    let paths = if path.is_empty() { json!([]) } else { json!([path]) };
    let icons = ICONS.iter().map(|(value, title)| option((*value).into(), (*title).into())).collect();
    fields.extend([
        ui::node(
            "Form.FilePicker",
            json!({"id": "path", "title": "MP3 File", "allowMultipleSelection": false, "canChooseDirectories": false,
                "required": true, "value": paths}),
            vec![],
        ),
        ui::node(
            "Form.TextField",
            json!({"id": "title", "title": "Name", "placeholder": "Taken from the file if empty", "value": ui::text(&draft, "title")}),
            vec![],
        ),
        ui::node("Form.Dropdown", json!({"id": "icon", "title": "Icon", "value": known_icon(ui::text(&draft, "icon"))}), icons),
        ui::node(
            "Form.Dropdown",
            json!({"id": "favourite", "title": "Play With", "value": draft["favourite"].as_u64().unwrap_or(0).to_string()}),
            favourites,
        ),
    ]);
    let back = view.callback("back", Value::Null);
    let root = ui::node("Form", json!({"actionIds": [submit], "backActionId": back}), fields);
    Ok(shared::finish(view, state, if is_new { "Add Sound" } else { "Edit Sound" }, root))
}

async fn save(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let values = &payload["formValues"];
    let path = values["path"].as_str().or_else(|| values["path"][0].as_str()).unwrap_or_default().to_owned();
    let mut title = ui::clean_line(ui::text(values, "title"), 200);
    if title.is_empty() {
        title = Path::new(&path).file_stem().map(|name| ui::clean_line(&name.to_string_lossy(), 200)).unwrap_or_default();
    }
    let favourite = &values["favourite"];
    let favourite = favourite.as_u64().or_else(|| favourite.as_str()?.parse().ok()).filter(|n| *n <= 10).unwrap_or(0);
    state["draft"] = json!({
        "id": state["draft"]["id"], "path": path, "title": title,
        "icon": known_icon(ui::text(values, "icon")), "favourite": favourite,
    });
    if path.is_empty() || !Path::new(&path).is_absolute() {
        return form(ctx, state, Some("Choose an MP3 file.")).await;
    }
    let file = PathBuf::from(&path);
    let checked = tokio::task::spawn_blocking(move || read_sound(&file).map(drop))
        .await
        .map_err(|_| "The sound file could not be read")?;
    if let Err(error) = checked {
        return form(ctx, state, Some(&error)).await;
    }
    let sound = state["draft"].clone();
    if let Err(error) = change(ctx, move |items| put(items, sound)).await {
        return form(ctx, state, Some(&error)).await;
    }
    state["draft"] = Value::Null;
    Ok(board(ctx, payload, state).await)
}

async fn invoke(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, id) = ui::route(state, payload).unwrap_or_default();
    let find = |store: &Value| list(&store["items"]).iter().find(|item| item["id"] == id).cloned().ok_or("This sound was removed");
    match verb.as_str() {
        "play" => {
            let sound = find(&sounds(ctx).await?)?;
            // Playing replaces what is heard; a sound that fails must not be shown as playing.
            let length = play(ctx, ui::text(&sound, "path")).await?;
            state["playing"] = sound["id"].clone();
            state["until"] = (now() + i64::try_from(length.as_millis()).unwrap_or(i64::MAX / 2)).into();
            let later = ctx.clone();
            ctx.spawn(async move {
                tokio::time::sleep(length + Duration::from_millis(100)).await;
                let _ = later.invalidate();
            })?;
            if shared::flag(payload, "closeOnTrigger") {
                shared::hide_window(ctx).await;
            }
        }
        "stop" => {
            ctx.stop_audio().await?;
            state["until"] = Value::Null;
        }
        "add" => {
            state["draft"] = json!({"id": null});
            return form(ctx, state, None).await;
        }
        "edit" => {
            state["draft"] = find(&sounds(ctx).await?)?;
            return form(ctx, state, None).await;
        }
        "save" => return save(ctx, payload, state).await,
        "up" | "down" => change(ctx, move |items| { shift(items, &id, verb == "up"); Ok(()) }).await?,
        "remove" => {
            let sound = find(&sounds(ctx).await?)?;
            let title = format!("Remove \u{201c}{}\u{201d}?", shared::shorten(ui::text(&sound, "title"), 60));
            if !shared::confirm(ctx, &title, "It leaves the board. The file itself stays on your computer.", "Remove").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |items| { items.retain(|item| item["id"] != id); Ok(()) }).await?;
        }
        "layout" => {
            let setting = pref(payload, "layout").to_owned();
            sdk::update_store(ctx, STORE, move |store| {
                store["layout"] = id;
                store["layoutSetting"] = setting.into();
                Ok(())
            })
            .await?;
        }
        _ => {}
    }
    Ok(board(ctx, payload, state).await)
}

/// The app ends a sound together with the command that started it. This command therefore
/// answers only when the sound is over.
async fn favourite(ctx: &ExtensionContext, payload: &Value, number: u64) -> CoreResult {
    let store = sounds(ctx).await?;
    let Some(sound) = list(&store["items"]).iter().find(|item| item["favourite"] == number) else {
        return Ok(sdk::no_view(&format!("Favourite {number} has no sound yet. Choose one in Sounds.")));
    };
    if shared::flag(payload, "closeOnTrigger") {
        shared::hide_window(ctx).await;
    }
    let length = play(ctx, ui::text(sound, "path")).await?;
    tokio::time::sleep(length.min(MAX_FAVOURITE) + Duration::from_millis(100)).await;
    Ok(sdk::no_view(&format!("Played {}", ui::text(sound, "title"))))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if let Some(number) = command.strip_prefix("favorite").and_then(|number| number.parse().ok()) {
        return match op {
            "extension:run-command" => shared::told(favourite(ctx, payload, number).await),
            _ => Ok(sdk::unchanged()),
        };
    }
    match op {
        "extension:run-command" => Ok(board(ctx, payload, state).await),
        "extension:invoke-action" => shared::told(invoke(ctx, payload, state).await),
        // Sent when a sound has ended.
        "extension:refresh-session" if state["until"].is_i64() && playing(state).is_none() && state["screen"] == "board" => {
            state["until"] = Value::Null;
            Ok(board(ctx, payload, state).await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Silent MPEG-1 Layer III frames: 128 kbit/s at 44.1 kHz, 417 bytes each.
    fn silence(frames: usize) -> Vec<u8> {
        let mut one = vec![0u8; 417];
        one[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        one.repeat(frames)
    }

    #[test]
    fn length_is_counted_from_the_frames() {
        let (start, length) = measure(&silence(100)).unwrap();
        assert_eq!((start, length.as_millis()), (0, 2_612));
    }

    #[test]
    fn tags_in_front_and_behind_are_not_sound() {
        let mut data = b"ID3\x04\x00\x00\x00\x00\x01\x00".to_vec();
        data.extend([0u8; 128]);
        data.extend([0u8; 50]); // padding the tag does not count
        data.extend(silence(10));
        data.extend(b"TAG");
        data.extend([0u8; 125]);
        let (start, length) = measure(&data).unwrap();
        assert_eq!((start, length.as_millis()), (188, 261));
    }

    #[test]
    fn other_formats_are_named_and_damage_does_not_panic() {
        assert!(measure(b"RIFF....WAVE").unwrap_err().contains("WAV"));
        assert!(measure(b"\0\0\0\x20ftypM4A ").unwrap_err().contains("M4A"));
        for bad in [&b""[..], b"I", b"ID3", b"ID3\x04\x00\x10\x7f\x7f\x7f\x7f", b"\xFF\xFB", b"\xFF\xFB\x90\x00", "звук".as_bytes()] {
            assert!(measure(bad).is_err());
        }
        assert!(measure(&[0xFF; 5_000]).is_err());
        // Free-format and reserved values have no length to step by.
        assert!(frame(&[0xFF, 0xFB, 0x00, 0]).is_none());
        assert!(frame(&[0xFF, 0xFB, 0xF0, 0]).is_none());
        assert!(frame(&[0xFF, 0xFB, 0x9C, 0]).is_none());
        assert!(frame(&[0xFF, 0xEB, 0x90, 0]).is_none());
    }

    #[test]
    fn a_favourite_number_belongs_to_one_sound() {
        let mut items = vec![];
        for title in ["a", "b"] {
            put(&mut items, json!({"id": null, "title": title, "favourite": 3})).unwrap();
        }
        assert_eq!(items.iter().map(|i| i["favourite"].as_u64()).collect::<Vec<_>>(), [Some(0), Some(3)]);
        assert_eq!((&items[0]["id"], &items[1]["id"]), (&json!(1), &json!(2)));
        put(&mut items, json!({"id": 1, "title": "a2", "favourite": 0})).unwrap();
        assert_eq!((items.len(), &items[0]["title"]), (2, &json!("a2")));
        let mut full = vec![json!({"id": 1}); MAX_SOUNDS];
        assert!(put(&mut full, json!({"id": null})).is_err());
    }

    #[test]
    fn moving_past_either_end_changes_nothing() {
        let mut items = vec![json!({"id": 1}), json!({"id": 2})];
        shift(&mut items, &json!(1), true);
        shift(&mut items, &json!(2), false);
        shift(&mut items, &json!(9), true);
        assert_eq!(items[0]["id"], 1);
        shift(&mut items, &json!(2), true);
        assert_eq!(items[0]["id"], 2);
    }
}
