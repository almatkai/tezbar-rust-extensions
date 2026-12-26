//! Moodist: mix ambient sounds of moodist.mvze.net, save mixes as presets, and let a sleep timer
//! end them. The sounds play in this extension's own process (`engine`), which Tezbar keeps alive
//! while there is a mix; the Moodist menu shows it all the time (`mix`).
use crate::kit::{self, Panel, Step, View};
use mix::{Look, Mix, Order, VOLUMES};
use presets::{Preset, Status};
use serde_json::{json, Value};
use sounds::{Sound, CATEGORIES};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod engine;
mod mix;
mod presets;
mod sounds;

const LOOK: &str = "look";
const DURATIONS: [i64; 6] = [15, 30, 45, 60, 90, 120];
const HOUSE: &str = if cfg!(target_os = "macos") { "menu bar" } else { "system tray" };

// ---- The mixer ----

fn title(mix: &Mix) -> String {
    let mut title = "Moodist".to_owned();
    match (mix.playing(), mix.sounds.len()) {
        (0, 0) => return title,
        (0, all) => title += &format!(" — {all} paused"),
        (playing, _) => title += &format!(" — {playing} playing"),
    }
    if mix.master < 100 {
        title += &format!(" · Master {}%", mix.master);
    }
    title
}

/// Actions for the whole mix.
fn mix_actions(view: &mut View, look: &Look) -> Vec<String> {
    let mut actions = vec![];
    if !look.mix.sounds.is_empty() {
        let pause = if look.mix.playing() > 0 { view.act("Pause Mix", "pause", Value::Null) } else { view.act("Resume Mix", "resume", Value::Null) };
        let master = view.act("Master Volume", "push", json!({"screen": "volume", "id": ""}));
        let save = view.act("Save Mix as Preset", "push", name_screen("", ""));
        actions = vec![view.keyed(pause, &["cmd", "shift"], "p"), view.keyed(master, &["cmd"], "m"), view.keyed(save, &["cmd"], "s")];
    }
    if !look.mix.sounds.is_empty() || !look.loading.is_empty() {
        let stop = view.danger("Stop All", "stop-all", Value::Null);
        actions.push(view.keyed(stop, &["cmd", "shift"], "x"));
    }
    actions
}

fn sound_actions(view: &mut View, look: &Look, sound: &Sound, all: &[String]) -> Vec<String> {
    let (id, entry) = (sound.id, look.mix.entry(sound.id));
    let mut actions = match entry {
        _ if look.loading.contains(&id) => vec![view.act("Cancel Download", "stop", id)],
        Some(entry) if entry.playing => vec![view.act("Stop", "stop", id)],
        Some(_) => vec![view.act("Resume", "play", id), view.act("Remove from Mix", "stop", id)],
        None => vec![view.act("Play", "play", id)],
    };
    if entry.is_some() {
        let down = view.act("Decrease Volume", "quieter", id);
        let up = view.act("Increase Volume", "louder", id);
        let set = view.act("Set Volume", "push", json!({"screen": "volume", "id": id}));
        actions.extend([view.keyed(down, &["cmd"], "-"), view.keyed(up, &["cmd"], "="), view.keyed(set, &["cmd", "shift"], "v")]);
    }
    let only = view.act("Play Only This", "only", id);
    actions.push(view.keyed(only, &["cmd"], "o"));
    actions.extend_from_slice(all);
    actions.push(view.act("Open Moodist Website", "open", sounds::SITE));
    let layout = view.act("Toggle Layout", "layout", Value::Null);
    actions.push(view.keyed(layout, &["cmd"], "l"));
    actions
}

fn sound_row(ctx: &ExtensionContext, look: &Look, sound: &Sound, grid: bool, actions: &[String]) -> Value {
    let entry = look.mix.entry(sound.id);
    let (short, long) = match entry {
        _ if look.loading.contains(&sound.id) => ("Downloading…", "Downloading"),
        Some(entry) if entry.playing => ("🔊", "Playing"),
        Some(_) => ("⏸", "Paused"),
        None if !sounds::is_here(ctx, sound.id) => ("↓", "Downloads on first play"),
        None => ("", ""),
    };
    let volume = entry.map(|entry| format!("{}%", entry.volume)).unwrap_or_default();
    if grid {
        let subtitle = [short, &volume].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
        let props = json!({"id": sound.id, "title": sound.label, "content": sound.icon, "subtitle": subtitle, "actionIds": actions});
        return ui::node("Grid.Item", props, vec![]);
    }
    let mut row = kit::row(sound.id, sound.label, "", sound.icon, &[], actions);
    let mut notes = vec![];
    if !short.is_empty() {
        notes.push(json!({"text": short, "tooltip": long}));
    }
    if !volume.is_empty() {
        notes.push(json!({"text": volume}));
    }
    row["props"]["accessories"] = json!(notes);
    row
}

async fn mixer(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let look = mix::look(ctx).await?;
    let grid = sdk::read_store(ctx, LOOK).await.unwrap_or_default()["layout"] == "grid";
    let kind = if grid { "Grid" } else { "List" };
    let (mut view, query, screen) = (View::default(), kit::query(state), kit::top(state));
    let filter = ui::text(&screen, "filter");
    let all = mix_actions(&mut view, &look);
    let mut sections = vec![];
    if let Some(note) = &look.note {
        let props = json!({"id": "note", "title": "That Did Not Work", "subtitle": note, "icon": "⚠️", "content": "⚠️", "actionIds": all});
        sections.push(ui::node(&format!("{kind}.Section"), json!({"title": ""}), vec![ui::node(&format!("{kind}.Item"), props, vec![])]));
    }
    for category in CATEGORIES.iter().filter(|category| matches!(filter, "all" | "in-mix") || category.id == filter) {
        let shown = category.sounds.iter().filter(|sound| (filter != "in-mix" || look.mix.entry(sound.id).is_some()) && kit::matches(&query, &[sound.label, sound.id]));
        let rows: Vec<Value> = shown
            .map(|sound| {
                let actions = sound_actions(&mut view, &look, sound, &all);
                sound_row(ctx, &look, sound, grid, &actions)
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::node(&format!("{kind}.Section"), json!({"title": category.title}), rows));
        }
    }
    if sections.is_empty() {
        let nothing = filter == "in-mix" && look.mix.sounds.is_empty();
        let (title, text) = if nothing { ("Nothing in the Mix", "Pick a sound to start your mix.") } else { ("No Matching Sounds", "Try another word or category.") };
        let layout = view.act("Toggle Layout", "layout", Value::Null);
        sections.push(ui::empty(&format!("{kind}.EmptyView"), title, text, &[layout]));
    }
    let mut options = vec![("all", "All Sounds"), ("in-mix", "In Mix")];
    options.extend(CATEGORIES.iter().map(|category| (category.id, category.title)));
    let menu = kit::menu(&mut view, "Category", filter, "filter", &options);
    let mut props = json!({"searchBarPlaceholder": "Search sounds", "searchBarAccessory": menu, "isLoading": !look.loading.is_empty()});
    if grid {
        props["columns"] = json!(5);
    }
    Ok(kit::finish(state, view, &title(&look.mix), ui::node(kind, props, sections)))
}

/// The volumes to choose from, for one sound or for the master volume.
async fn volume_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let look = mix::look(ctx).await?;
    let (mut view, screen) = (View::default(), kit::top(state));
    let id = ui::text(&screen, "id");
    let now = if id.is_empty() { Some(look.mix.master) } else { look.mix.entry(id).map(|entry| entry.volume) };
    let title = if id.is_empty() { "Master Volume".to_owned() } else { format!("Volume of {}", sounds::label(id)) };
    let mut rows = vec![];
    for volume in VOLUMES {
        let actions = [view.act("Set Volume", "set-volume", json!([id, volume]))];
        let mark = if now == Some(volume) { "✓" } else { "" };
        rows.push(kit::row(&format!("volume-{volume}"), &format!("{volume}%"), "", "🔊", &[mark], &actions));
    }
    Ok(kit::finish(state, view, &title, ui::node("List", json!({}), rows)))
}

// ---- Presets ----

/// The form for the name of a preset. Without an id the current mix is saved.
fn name_screen(id: &str, name: &str) -> Value {
    json!({"screen": "name", "id": id, "name": name})
}

fn name_form(state: &mut Value) -> Value {
    let (mut view, screen) = (View::default(), kit::top(state));
    let title = if ui::text(&screen, "id").is_empty() { "Save Preset" } else { "Rename Preset" };
    let actions = [view.send(title, "save-name", Value::Null)];
    let mut field = kit::field("TextField", "name", "Name", ui::text(&screen, "name"), "Calm Birds");
    field["props"]["autoFocus"] = json!(true);
    kit::finish(state, view, title, kit::form(&actions, vec![field]))
}

fn preset_row(view: &mut View, preset: &Preset, mix: &Mix) -> Value {
    let (id, status) = (preset.id.as_str(), preset.status(mix));
    let pin = view.act(if preset.pinned { "Unpin" } else { "Pin" }, "pin", id);
    let rename = view.act("Rename", "push", name_screen(id, &preset.name));
    let mut actions = vec![
        view.act(if status == Some(Status::Modified) { "Reload Preset" } else { "Load Preset" }, "load", id),
        view.keyed(pin, &["cmd", "shift"], "p"),
        view.keyed(rename, &["cmd"], "e"),
    ];
    if !mix.sounds.is_empty() {
        let overwrite = view.act("Overwrite with Current Mix", "overwrite", id);
        actions.push(view.keyed(overwrite, &["cmd"], "s"));
    }
    let delete = view.danger("Delete Preset", "delete", id);
    actions.push(view.keyed(delete, &["ctrl"], "x"));
    let status = match status {
        Some(Status::Playing) => "Playing",
        Some(Status::Paused) => "Paused",
        Some(Status::Modified) => "Modified",
        None => "",
    };
    let notes = [status, &kit::count(preset.sounds.len(), "sound"), &format!("Master {}%", preset.master)];
    kit::row(id, &kit::line(&preset.name), &preset.describe(), if preset.pinned { "📌" } else { "🎵" }, &notes, &actions)
}

async fn presets_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    if let Some(page) = kit::damaged(ctx, state, &[presets::STORE]).await {
        return Ok(page);
    }
    let (look, all) = (mix::look(ctx).await?, presets::all(ctx).await?);
    let (mut view, query) = (View::default(), kit::query(state));
    let size = look.mix.sounds.len();
    if all.is_empty() && size == 0 {
        let open = view.act("Open Mixer", "push", json!({"screen": "mixer", "q": "", "filter": "all", "live": true}));
        return Ok(kit::notice(state, view, "Nothing in the Mix", "Add sounds in the mixer, then save your mix here.", &[open]));
    }
    let mut sections = vec![];
    if let Some(note) = &look.note {
        sections.push(ui::section("", vec![kit::row("note", "That Did Not Work", note, "⚠️", &[], &[])]));
    }
    if size > 0 && query.trim().is_empty() {
        let save = view.act("Save Current Mix", "push", name_screen("", ""));
        let row = kit::row("save", "Save Current Mix as Preset", &format!("{} in mix", kit::count(size, "sound")), "➕", &[], &[save]);
        sections.push(ui::section("Current Mix", vec![row]));
    }
    let shown = all.iter().filter(|preset| kit::matches(&query, &[&preset.name, &preset.describe()])).take(kit::MAX_ROWS);
    let rows: Vec<Value> = shown.map(|preset| preset_row(&mut view, preset, &look.mix)).collect();
    if rows.is_empty() && !all.is_empty() {
        return Ok(kit::notice(state, view, "No Matching Presets", "Try another word.", &[]));
    }
    if !rows.is_empty() {
        sections.push(ui::section("Saved Presets", rows));
    }
    let props = json!({"searchBarPlaceholder": "Search presets", "isLoading": !look.loading.is_empty()});
    Ok(kit::finish(state, view, "Presets", ui::node("List", props, sections)))
}

// ---- The sleep timer ----

async fn timer_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let look = mix::look(ctx).await?;
    let (mut view, screen) = (View::default(), kit::top(state));
    let chosen = ui::text(&screen, "duration");
    let mut actions = vec![view.send("Start Timer", "start-timer", Value::Null)];
    let mut fields = vec![];
    if let Some(end) = look.mix.timer {
        let cancel = view.danger("Cancel Timer", "cancel-timer", Value::Null);
        actions.push(view.keyed(cancel, &["ctrl"], "x"));
        fields.push(kit::remark("Current Timer", &format!("{} left", mix::left(end))));
    }
    if look.mix.playing() == 0 {
        fields.push(kit::remark("", "Nothing is playing right now. When the timer ends, it pauses whatever is playing."));
    }
    let titles: Vec<(String, String)> = DURATIONS.iter().map(|minutes| (minutes.to_string(), mix::duration(*minutes))).collect();
    let mut options: Vec<(&str, &str)> = titles.iter().map(|(value, title)| (value.as_str(), title.as_str())).collect();
    options.push(("custom", "Custom…"));
    let mut field = kit::choice("duration", "Duration", chosen, &options);
    field["props"]["value"] = json!(chosen);
    field["props"]["actionId"] = json!(view.hook("duration", Value::Null));
    fields.push(field);
    if chosen == "custom" {
        fields.push(kit::field("TextField", "custom", "Minutes", "", "25"));
    }
    Ok(kit::finish(state, view, "Set Sleep Timer", kit::form(&actions, fields)))
}

fn minutes(payload: &Value, state: &Value) -> Result<i64, String> {
    let chosen = kit::entered_line(payload, "duration");
    let chosen = if chosen.is_empty() { ui::text(&kit::top(state), "duration").to_owned() } else { chosen };
    let text = if chosen == "custom" { kit::entered_line(payload, "custom") } else { chosen };
    let minutes = text.parse::<i64>().ok().filter(|minutes| (1..=mix::MOST_MINUTES).contains(minutes));
    minutes.ok_or_else(|| format!("Enter whole minutes from 1 to {}", mix::MOST_MINUTES))
}

// ---- Commands ----

/// The volume for a sound that is new in the mix.
fn first_volume(payload: &Value) -> u8 {
    mix::volume(&payload["preferences"]["defaultVolume"], 50)
}

async fn toggle(ctx: &ExtensionContext) -> Result<String, String> {
    let mix = mix::look(ctx).await?.mix;
    if mix.playing() > 0 {
        return Ok(format!("Paused {}", kit::count(mix::perform(Order::Pause).await?, "sound")));
    }
    if mix.sounds.is_empty() {
        return Ok("Nothing in the mix — open Mix Sounds to add some".into());
    }
    Ok(format!("Playing {}", kit::count(mix::perform(Order::Resume).await?, "sound")))
}

async fn play_preset(ctx: &ExtensionContext, payload: &Value) -> Result<String, String> {
    let query = kit::line(ui::text(&payload["argumentValues"], "preset"));
    if query.is_empty() {
        return Err("Enter the name of a preset".into());
    }
    let all = presets::all(ctx).await?;
    if all.is_empty() {
        return Err("There are no saved presets yet".into());
    }
    let Some(preset) = presets::find(&all, &query) else {
        let names = all.iter().map(|preset| kit::line(&preset.name)).collect::<Vec<_>>().join(", ");
        return Err(format!("No single preset matches “{query}”. Saved presets: {}", kit::clip(&names, 300)));
    };
    mix::load_preset(preset, true).await?;
    Ok(format!("Playing “{}”", kit::line(&preset.name)))
}

/// The commands without a window.
async fn run(ctx: &ExtensionContext, command: &str, payload: &Value) -> Result<String, String> {
    match command {
        "toggle-playback" => toggle(ctx).await,
        "stop-all" => Ok(match mix::perform(Order::StopAll).await? {
            0 => "Nothing was playing".into(),
            count => format!("Stopped {}", kit::count(count, "sound")),
        }),
        "load-preset" => play_preset(ctx, payload).await,
        _ => {
            mix::perform(Order::Menu(true)).await?;
            Ok(format!("Moodist is in the {HOUSE}"))
        }
    }
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    match ui::text(&kit::top(state), "screen") {
        "volume" => volume_view(ctx, state).await,
        "name" => Ok(name_form(state)),
        "presets" => presets_view(ctx, state).await,
        "timer" => timer_view(ctx, state).await,
        _ => mixer(ctx, state).await,
    }
}

// ---- Actions ----

async fn preset(ctx: &ExtensionContext, id: &str) -> Result<Preset, String> {
    presets::all(ctx).await?.into_iter().find(|preset| preset.id == id).ok_or_else(|| "This preset no longer exists".into())
}

/// Does what an action of the list of presets asks for. The text is a notice; `None` changes nothing.
async fn preset_act(ctx: &ExtensionContext, verb: &str, id: &str) -> Result<Option<String>, String> {
    let preset = preset(ctx, id).await?;
    let name = kit::line(&preset.name);
    let notice = match verb {
        "load" => {
            mix::load_preset(&preset, false).await?;
            return Ok(Some(format!("Playing “{name}”")));
        }
        "pin" => {
            presets::pin(ctx, id, !preset.pinned).await?;
            if preset.pinned { "Unpinned".into() } else { "Pinned".into() }
        }
        "overwrite" => {
            if !kit::confirm(ctx, "Overwrite this preset?", &format!("“{name}” is replaced with the current mix."), "Overwrite").await? {
                return Ok(None);
            }
            presets::overwrite(ctx, id, &mix::look(ctx).await?.mix).await?;
            format!("Updated “{name}”")
        }
        _ => {
            if !kit::confirm(ctx, "Delete this preset?", &format!("“{name}” is deleted. This cannot be undone."), "Delete").await? {
                return Ok(None);
            }
            presets::delete(ctx, id).await?;
            format!("Deleted “{name}”")
        }
    };
    mix::perform(Order::Draw).await?;
    Ok(Some(notice))
}

async fn save_name(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<String, String> {
    let (name, id) = (kit::clip(&kit::entered_line(payload, "name"), 100), ui::text(&kit::top(state), "id").to_owned());
    let notice = if id.is_empty() {
        presets::save(ctx, &name, &mix::look(ctx).await?.mix).await?;
        format!("Saved “{name}”")
    } else {
        presets::rename(ctx, &id, &name).await?;
        format!("Renamed to “{name}”")
    };
    kit::pop(state);
    mix::perform(Order::Draw).await?;
    Ok(notice)
}

async fn change_volume(ctx: &ExtensionContext, state: &mut Value, data: &Value) -> Result<(), String> {
    let volume = mix::volume(&data[1], 50);
    let order = match data[0].as_str().filter(|id| !id.is_empty()) {
        Some(id) => Order::Volume(known(id)?, volume),
        None => Order::Master(volume),
    };
    kit::pop(state);
    let _ = mix::look(ctx).await?;
    mix::begin(order).await
}

fn known(id: &str) -> Result<&'static str, String> {
    sounds::find(id).map(|sound| sound.id).ok_or_else(|| "This sound is not known".into())
}

async fn toggle_layout(ctx: &ExtensionContext) -> Result<(), String> {
    let change = |store: &mut Value| {
        *store = json!({"layout": if store["layout"] == "grid" { "list" } else { "grid" }});
        Ok(())
    };
    sdk::update_store(ctx, LOOK, change).await.map(drop).map_err(|_| "The layout could not be saved on this computer".into())
}

/// Does what an action of the mixer asks for.
async fn mixer_act(ctx: &ExtensionContext, verb: &str, id: &str, payload: &Value) -> Result<(), String> {
    let volume = || async { Ok::<_, String>(mix::look(ctx).await?.mix.entry(id).map(|entry| entry.volume)) };
    match verb {
        "play" => mix::begin(Order::Play(known(id)?, first_volume(payload))).await,
        "stop" => mix::begin(Order::Stop(known(id)?)).await,
        "only" => {
            let volume = volume().await?.unwrap_or(first_volume(payload));
            mix::begin(Order::Load { sounds: vec![(known(id)?, volume)], master: None, preset: None }).await
        }
        "quieter" | "louder" => match volume().await? {
            Some(now) => mix::begin(Order::Volume(known(id)?, mix::step(now, verb == "louder"))).await,
            None => Ok(()),
        },
        "pause" => mix::begin(Order::Pause).await,
        "resume" => mix::begin(Order::Resume).await,
        "stop-all" => mix::begin(Order::StopAll).await,
        "layout" => toggle_layout(ctx).await,
        _ => Ok(()),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let session = ui::text(payload, "sessionId");
    let root = match command {
        "mix-sounds" => json!({"screen": "mixer", "q": "", "filter": "all", "live": true}),
        "manage-presets" => json!({"screen": "presets", "q": "", "live": true}),
        "set-timer" => json!({"screen": "timer", "duration": "30"}),
        _ => {
            if op != "extension:run-command" {
                return Ok(sdk::unchanged());
            }
            mix::show_number(payload["preferences"]["showMenuBarCount"] != false).await?;
            return Ok(ui::hud(&run(ctx, command, payload).await?));
        }
    };
    match op {
        "extension:run-command" => {
            mix::watch(session, ctx);
            mix::show_number(payload["preferences"]["showMenuBarCount"] != false).await?;
            mix::perform(Order::Draw).await?;
        }
        "extension:dispose-session" => mix::forget(session),
        _ => {}
    }
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let id = data.as_str().unwrap_or_default();
    let notice = match verb.as_str() {
        "filter" => {
            kit::change_top(state, &json!({"filter": kit::chosen(payload).unwrap_or_default()}));
            None
        }
        "duration" => {
            kit::change_top(state, &json!({"duration": kit::chosen(payload).unwrap_or_default()}));
            None
        }
        "set-volume" => {
            change_volume(ctx, state, &data).await?;
            None
        }
        "start-timer" => {
            let minutes = minutes(payload, state)?;
            mix::perform(Order::Timer(minutes)).await?;
            Some(format!("Sleep timer set for {}", mix::duration(minutes)))
        }
        "cancel-timer" => {
            mix::perform(Order::CancelTimer).await?;
            Some("Sleep timer cancelled".into())
        }
        "save-name" => Some(save_name(ctx, payload, state).await?),
        "load" | "pin" | "overwrite" | "delete" => match preset_act(ctx, &verb, id).await? {
            None => return Ok(sdk::unchanged()),
            notice => notice,
        },
        _ => {
            mixer_act(ctx, &verb, id, payload).await?;
            None
        }
    };
    let reply = show(ctx, state).await?;
    Ok(match notice {
        Some(notice) => kit::say(reply, &notice),
        None => reply,
    })
}

// ---- The background ----

pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    mix::start(ctx)
}

/// Tezbar has started again, and the command Moodist Menu Bar was used before.
pub async fn background_activate(params: &Value) -> CoreResult {
    if params["key"] != mix::KEY {
        return Err("Unknown background key".into());
    }
    mix::perform(Order::Menu(true)).await?;
    Ok(json!(true))
}

pub async fn background_event(params: &Value) -> CoreResult {
    if params["resourceId"] != mix::KEY {
        return Err("Unknown menu".into());
    }
    mix::clicked(ui::text(params, "actionId")).await?;
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_must_be_whole() {
        let state = json!({"nav": [{"screen": "timer", "duration": "30"}]});
        let of = |duration: &str, custom: &str| minutes(&json!({"formValues": {"duration": duration, "custom": custom}}), &state);
        assert_eq!((of("", ""), of("90", "5"), of("custom", " 25 "), of("custom", "1440")), (Ok(30), Ok(90), Ok(25), Ok(1440)));
        for bad in ["", "0", "-5", "1.5", "1441", "x", "99999999999999999999"] {
            assert!(of("custom", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_title_tells_what_plays() {
        let entry = |id, playing| mix::Entry { id, volume: 50, playing };
        let mut mix = Mix::default();
        assert_eq!(title(&mix), "Moodist");
        mix.sounds = vec![entry("river", true), entry("birds", false)];
        assert_eq!(title(&mix), "Moodist — 1 playing");
        mix.sounds.remove(0);
        mix.master = 25;
        assert_eq!(title(&mix), "Moodist — 1 paused · Master 25%");
    }
}
