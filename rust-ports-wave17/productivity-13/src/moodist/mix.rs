//! The mix: which sounds play, how loud, until when. There is one for all windows and the menu.
//!
//! While there are sounds in the mix, Tezbar shows the Moodist menu and keeps this process alive.
//! Without sounds, and without the command Moodist Menu Bar, both go away. All work runs in the
//! context of the extension and not of a window, so that a closed window interrupts nothing.
use super::{
    engine::{self, Track},
    presets::{self, Status},
    sounds,
};
use crate::kit;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    sync::OnceLock,
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{oneshot, Mutex, MutexGuard};

/// The menu, the lease that keeps the process, and the file.
pub const KEY: &str = "moodist";
const STORE: &str = "mix";
pub const VOLUMES: [u8; 5] = [10, 25, 50, 75, 100];
pub const MOST_MINUTES: i64 = 24 * 60;
/// The app accepts 128 entries in a menu.
const MENU_SOUNDS: usize = 12;
const MENU_PRESETS: usize = 10;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: &'static str,
    /// 5 to 100 percent, like the master volume.
    pub volume: u8,
    pub playing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mix {
    pub master: u8,
    pub sounds: Vec<Entry>,
    /// When the sleep timer ends, in milliseconds since 1970.
    pub timer: Option<i64>,
    pub preset: Option<String>,
    /// Counts what cancels a download: pauses for all sounds, stops for one.
    pub(super) pauses: u64,
    pub(super) stops: HashMap<&'static str, u64>,
}

impl Default for Mix {
    fn default() -> Self {
        Mix { master: 100, sounds: vec![], timer: None, preset: None, pauses: 0, stops: HashMap::new() }
    }
}

impl Mix {
    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.sounds.iter().find(|entry| entry.id == id)
    }

    pub fn playing(&self) -> usize {
        self.sounds.iter().filter(|entry| entry.playing).count()
    }

    fn stopped(&self, id: &str) -> u64 {
        self.stops.get(id).copied().unwrap_or_default()
    }

    fn pause(&mut self) -> usize {
        let count = self.playing();
        self.pauses += 1;
        self.sounds.iter_mut().for_each(|entry| entry.playing = false);
        count
    }

    fn read(saved: &Value) -> Self {
        let mut mix = Mix { master: volume(&saved["master"], 100), ..Mix::default() };
        for one in kit::list(&saved["sounds"]) {
            if let Some(sound) = sounds::find(ui::text(one, "id")).filter(|sound| mix.entry(sound.id).is_none()) {
                // Nothing plays after a start; the mix can be resumed.
                mix.sounds.push(Entry { id: sound.id, volume: volume(&one["volume"], 50), playing: false });
            }
        }
        mix.timer = saved["timer"].as_i64().filter(|end| *end > kit::now());
        mix.preset = saved["preset"].as_str().map(str::to_owned);
        mix
    }

    fn written(&self) -> Value {
        let sounds: Vec<Value> = self.sounds.iter().map(|entry| json!({"id": entry.id, "volume": entry.volume})).collect();
        json!({"master": self.master, "sounds": sounds, "timer": self.timer, "preset": self.preset})
    }
}

/// A volume from a file or a setting.
pub fn volume(value: &Value, otherwise: u8) -> u8 {
    let number = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|number: &f64| number.is_finite() && *number > 0.0);
    // Between 5 and 100, so nothing is lost.
    number.map_or(otherwise, |number| number.round().clamp(5.0, 100.0) as u8)
}

/// The next step of 5 percent, between 10 and 100.
pub fn step(volume: u8, up: bool) -> u8 {
    match (up, volume) {
        (true, 100..) | (false, ..=10) => volume,
        (true, _) => (volume + 5).min(100),
        (false, _) => (volume - 5).max(10),
    }
}

/// "45m", "1h", "1h 30m"
pub fn duration(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

pub fn left(end: i64) -> String {
    duration((end.saturating_sub(kit::now()).saturating_add(59_999) / 60_000).max(1))
}

// ---- What this process knows ----

struct Table {
    mix: Mix,
    loaded: bool,
    /// Downloads that are on their way.
    loading: Vec<(u64, Vec<&'static str>)>,
    /// Why something in the background did not work.
    note: Option<String>,
    /// Whether the menu stays without sounds, and shows their number.
    menu: bool,
    number: bool,
    /// The menu as the app has it, and whether the app keeps it after a restart.
    shown: Option<Value>,
    kept: Option<bool>,
}

static TABLE: Mutex<Option<Table>> = Mutex::const_new(None);
static OWN: OnceLock<ExtensionContext> = OnceLock::new();
static VIEWERS: std::sync::Mutex<Vec<(String, ExtensionContext)>> = std::sync::Mutex::new(vec![]);

struct Held(MutexGuard<'static, Option<Table>>);

impl Held {
    async fn new(ctx: &ExtensionContext) -> Self {
        let mut held = TABLE.lock().await;
        if held.as_ref().is_none_or(|table| !table.loaded) {
            // Like the original: a damaged file is an empty mix.
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            *held = Some(Table {
                mix: Mix::read(&saved),
                loaded: true,
                loading: vec![],
                note: None,
                menu: saved["menu"] == true,
                number: saved["number"] != false,
                shown: None,
                kept: None,
            });
        }
        Held(held)
    }

    /// `new` has filled it.
    fn change<T>(&mut self, change: impl FnOnce(&mut Table) -> T) -> Result<T, String> {
        self.0.as_mut().map(change).ok_or_else(|| "The mix is not available".into())
    }
}

/// The context of the extension itself, which no closed window ends.
fn own() -> Result<ExtensionContext, String> {
    OWN.get().cloned().ok_or_else(|| "The extension did not start correctly".into())
}

/// Remembers the extension's context and starts its clock.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let _ = OWN.set(ctx.clone());
    let clock = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            tick(&clock).await;
        }
    })
}

/// Ends the mix when the sleep timer is over, and keeps the time in the menu right.
async fn tick(ctx: &ExtensionContext) {
    let mut table = TABLE.lock().await;
    let Some(table) = table.as_mut() else { return };
    let Some(end) = table.mix.timer else { return };
    if end <= kit::now() {
        halt(table);
        table.mix.timer = None;
        let _ = apply(ctx, table).await;
    } else if table.kept.is_some() {
        let _ = draw(ctx, table).await;
    }
}

/// Windows that show the mix. They are drawn again when it changes.
pub fn watch(session: &str, ctx: &ExtensionContext) {
    let mut viewers = VIEWERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    viewers.retain(|(id, _)| id != session);
    viewers.push((session.to_owned(), ctx.clone()));
}

pub fn forget(session: &str) {
    VIEWERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|(id, _)| id != session);
}

fn redraw() {
    for (_, ctx) in VIEWERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter() {
        let _ = ctx.invalidate();
    }
}

/// What a view shows.
pub struct Look {
    pub mix: Mix,
    pub loading: Vec<&'static str>,
    pub note: Option<String>,
}

pub async fn look(ctx: &ExtensionContext) -> Result<Look, String> {
    Held::new(ctx).await.change(|table| Look {
        mix: table.mix.clone(),
        loading: table.loading.iter().flat_map(|(_, ids)| ids.iter().copied()).collect(),
        note: table.note.clone(),
    })
}

// ---- Making it so ----

fn tracks(ctx: &ExtensionContext, mix: &Mix) -> Vec<Track> {
    let playing = mix.sounds.iter().filter(|entry| entry.playing);
    playing.map(|entry| Track { id: entry.id, file: sounds::file(ctx, entry.id), loudness: loudness(entry.volume, mix.master) }).collect()
}

/// Never silent, as in the original.
fn loudness(volume: u8, master: u8) -> u8 {
    let product = (u32::from(volume) * u32::from(master) + 50) / 100;
    u8::try_from(product.clamp(1, 100)).unwrap_or(100)
}

/// Brings menu, sound, file and windows in line with the table. The menu comes first: nothing
/// plays without it.
async fn apply(ctx: &ExtensionContext, table: &mut Table) -> Result<(), String> {
    let mut trouble = None;
    if let Err(reason) = draw(ctx, table).await {
        halt(table);
        trouble = Some(reason);
    }
    let failed = engine::arrange(ctx, tracks(ctx, &table.mix)).await;
    if !failed.is_empty() {
        let all = failed.iter().any(|(id, _)| id.is_empty());
        for entry in table.mix.sounds.iter_mut().filter(|entry| all || failed.iter().any(|(id, _)| *id == entry.id)) {
            entry.playing = false;
        }
        let first = failed.first().map(|(id, reason)| if id.is_empty() { reason.clone() } else { format!("{}: {reason}", sounds::label(id)) });
        trouble = trouble.or(first);
        let _ = draw(ctx, table).await;
    }
    let mut saved = table.mix.written();
    if let Some(saved) = saved.as_object_mut() {
        saved.extend([("menu".to_owned(), json!(table.menu)), ("number".to_owned(), json!(table.number))]);
    }
    let kept = sdk::update_store(ctx, STORE, move |store| {
        *store = saved;
        Ok(())
    });
    if kept.await.is_err() {
        trouble = trouble.or(Some("The mix could not be saved on this computer".into()));
    }
    redraw();
    trouble.map_or(Ok(()), Err)
}

pub enum Order {
    /// With the volume for a sound that is new in the mix.
    Play(&'static str, u8),
    Resume,
    Load { sounds: Vec<(&'static str, u8)>, master: Option<u8>, preset: Option<String> },
    Stop(&'static str),
    Pause,
    StopAll,
    Volume(&'static str, u8),
    Master(u8),
    Timer(i64),
    CancelTimer,
    /// Whether the menu stays without sounds.
    Menu(bool),
    /// The presets or the settings have changed.
    Draw,
}

/// What the mix was when a download began.
struct Ticket {
    number: u64,
    ids: Vec<&'static str>,
    pauses: u64,
    stops: Vec<u64>,
}

impl Order {
    /// The sounds that have to be on this computer first.
    fn needs(&self, mix: &Mix) -> Vec<&'static str> {
        match self {
            Order::Play(id, _) => vec![id],
            Order::Resume => mix.sounds.iter().filter(|entry| !entry.playing).map(|entry| entry.id).collect(),
            Order::Load { sounds, .. } => sounds.iter().map(|(id, _)| *id).collect(),
            _ => vec![],
        }
    }
}

const STOPPED: &str = "Playback was cancelled";

/// Whether the menu shows the number of sounds, from its next drawing on.
pub async fn show_number(number: bool) -> Result<(), String> {
    Held::new(&own()?).await.change(|table| table.number = number)
}

/// Pauses everything, also what is still on its way.
fn halt(table: &mut Table) -> usize {
    table.loading.clear();
    table.mix.pause()
}

/// Changes the mix. The number is how many sounds the order was about.
fn carry_out(table: &mut Table, order: Order, ticket: &Ticket) -> Result<usize, String> {
    let mix = &mut table.mix;
    let going = |mix: &Mix, id: &str| ticket.ids.iter().position(|known| *known == id).is_some_and(|at| ticket.stops.get(at) == Some(&mix.stopped(id)));
    Ok(match order {
        Order::Play(id, volume) => {
            if !going(mix, id) {
                return Err(STOPPED.into());
            }
            match mix.sounds.iter_mut().find(|entry| entry.id == id) {
                Some(entry) => entry.playing = true,
                None => mix.sounds.push(Entry { id, volume, playing: true }),
            }
            1
        }
        Order::Resume => {
            let ready: Vec<&str> = ticket.ids.iter().copied().filter(|id| going(mix, id)).collect();
            let mut count = 0;
            for entry in mix.sounds.iter_mut().filter(|entry| !entry.playing && ready.contains(&entry.id)) {
                entry.playing = true;
                count += 1;
            }
            count
        }
        Order::Load { sounds, master, preset } => {
            let remaining: Vec<Entry> = sounds.into_iter().filter(|(id, _)| going(mix, id)).map(|(id, volume)| Entry { id, volume, playing: true }).collect();
            if remaining.is_empty() {
                return Err(STOPPED.into());
            }
            mix.master = master.unwrap_or(mix.master);
            mix.preset = preset;
            mix.sounds = remaining;
            mix.sounds.len()
        }
        Order::Stop(id) => {
            // Its download goes on and is kept, but no longer matters.
            table.loading.iter_mut().for_each(|(_, ids)| ids.retain(|known| *known != id));
            table.loading.retain(|(_, ids)| !ids.is_empty());
            *mix.stops.entry(id).or_default() += 1;
            let before = mix.sounds.len();
            mix.sounds.retain(|entry| entry.id != id);
            before - mix.sounds.len()
        }
        Order::Pause => halt(table),
        Order::StopAll => {
            halt(table);
            table.mix.preset = None;
            std::mem::take(&mut table.mix.sounds).len()
        }
        Order::Volume(id, volume) => {
            let entry = mix.sounds.iter_mut().find(|entry| entry.id == id);
            entry.map(|entry| entry.volume = volume).map_or(0, |()| 1)
        }
        Order::Master(volume) => {
            mix.master = volume;
            mix.sounds.len()
        }
        Order::Timer(minutes) => {
            if !(1..=MOST_MINUTES).contains(&minutes) {
                return Err(format!("Enter whole minutes from 1 to {MOST_MINUTES}"));
            }
            mix.timer = Some(kit::now() + minutes * 60_000);
            1
        }
        Order::CancelTimer => usize::from(mix.timer.take().is_some()),
        Order::Menu(menu) => {
            table.menu = menu;
            1
        }
        Order::Draw => 0,
    })
}

async fn ticket(ctx: &ExtensionContext, order: &Order) -> Result<Ticket, String> {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut held = Held::new(ctx).await;
    held.change(|table| {
        let ids = order.needs(&table.mix);
        if ids.is_empty() && matches!(order, Order::Load { .. }) {
            return Err("This mix has no playable sounds".into());
        }
        let stops = ids.iter().map(|id| table.mix.stopped(id)).collect();
        let number = LAST.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        table.note = None;
        let missing: Vec<&'static str> = ids.iter().copied().filter(|id| !sounds::is_here(ctx, id)).collect();
        if !missing.is_empty() {
            table.loading.push((number, missing));
        }
        Ok(Ticket { number, ids, pauses: table.mix.pauses, stops })
    })?
}

async fn complete(ctx: ExtensionContext, order: Order, ticket: Ticket) -> Result<usize, String> {
    let loaded = sounds::fetch_all(&ctx, &ticket.ids).await;
    let mut held = Held::new(&ctx).await;
    let Some(table) = held.0.as_mut() else { return Err("The mix is not available".into()) };
    table.loading.retain(|(number, _)| *number != ticket.number);
    let outcome = match loaded {
        Err(reason) => Err(reason),
        Ok(()) if !ticket.ids.is_empty() && table.mix.pauses != ticket.pauses => Err(STOPPED.into()),
        Ok(()) => carry_out(table, order, &ticket),
    };
    match outcome {
        Ok(count) => apply(&ctx, table).await.map(|()| count),
        Err(reason) => {
            redraw();
            Err(reason)
        }
    }
}

/// Runs work that a closed window does not end.
async fn detached<T: Send + 'static>(ctx: &ExtensionContext, work: impl Future<Output = Result<T, String>> + Send + 'static) -> Result<T, String> {
    let (sender, result) = oneshot::channel();
    ctx.spawn(async move {
        let _ = sender.send(work.await);
    })?;
    result.await.map_err(|_| "The work ended unexpectedly")?
}

/// Does it and waits for the result, also for downloads.
pub async fn perform(order: Order) -> Result<usize, String> {
    let ctx = own()?;
    let ticket = ticket(&ctx, &order).await?;
    detached(&ctx, complete(ctx.clone(), order, ticket)).await
}

/// Does it at once when no download is needed. Otherwise it goes on in the background, and a
/// failure becomes a note.
pub async fn begin(order: Order) -> Result<(), String> {
    let ctx = own()?;
    let ticket = ticket(&ctx, &order).await?;
    if ticket.ids.iter().all(|id| sounds::is_here(&ctx, id)) {
        return detached(&ctx, complete(ctx.clone(), order, ticket)).await.map(drop);
    }
    let own = ctx.clone();
    ctx.spawn(async move {
        match complete(own.clone(), order, ticket).await {
            Err(reason) if reason != STOPPED => remark(&own, reason).await,
            _ => {}
        }
    })
}

async fn remark(ctx: &ExtensionContext, reason: String) {
    let mut held = Held::new(ctx).await;
    if let Some(table) = held.0.as_mut() {
        table.note = Some(reason);
        let _ = draw(ctx, table).await;
    }
    redraw();
}

/// Loads a preset and notes that it was used.
pub async fn load_preset(preset: &presets::Preset, wait: bool) -> Result<(), String> {
    let order = Order::Load { sounds: preset.sounds.clone(), master: Some(preset.master), preset: Some(preset.id.clone()) };
    if wait {
        perform(order).await?;
    } else {
        begin(order).await?;
    }
    presets::mark_used(&own()?, &preset.id).await?;
    perform(Order::Draw).await.map(drop)
}

// ---- The menu ----

fn menu_items(table: &Table, presets: &[presets::Preset]) -> Vec<Value> {
    let mix = &table.mix;
    let entry = |id: &str, title: &str| json!({"id": id, "title": if title.is_empty() { "-" } else { title }});
    let heading = |id: &str, title: &str| json!({"id": id, "title": title, "kind": "section"});
    let opens = |id: &str, title: &str, command: &str| json!({"id": id, "title": title, "commandName": command});
    let volumes = |id: &str, now: u8| -> Vec<Value> {
        VOLUMES.iter().map(|volume| entry(&format!("{id}:{volume}"), &format!("{}{volume}%", if *volume == now { "✓ " } else { "" }))).collect()
    };
    let mut items = vec![];
    if let Some(note) = &table.note {
        items.push(json!({"id": "note", "title": kit::clip(&kit::line(note), 90), "enabled": false}));
    }
    if !table.loading.is_empty() {
        items.push(json!({"id": "loading", "title": "Downloading…", "enabled": false}));
    }
    if !mix.sounds.is_empty() {
        let playing = mix.playing() > 0;
        items.push(if playing { entry("pause", "Pause") } else { entry("resume", "Resume") });
        items.push(heading("sounds", if playing { "Playing" } else { "Paused" }));
        for sound in mix.sounds.iter().take(MENU_SOUNDS) {
            let mut inside = volumes(&format!("volume:{}", sound.id), sound.volume);
            inside.push(entry(&format!("remove:{}", sound.id), "Remove from Mix"));
            let title = format!("{} · {}%", sounds::label(sound.id), sound.volume);
            items.push(json!({"id": format!("sound:{}", sound.id), "title": title, "kind": "submenu", "items": inside}));
        }
        if mix.sounds.len() > MENU_SOUNDS {
            items.push(opens("more", &format!("{} more in the mixer…", mix.sounds.len() - MENU_SOUNDS), "mix-sounds"));
        }
        items.push(json!({"id": "master", "title": format!("Master Volume · {}%", mix.master), "kind": "submenu", "items": volumes("master", mix.master)}));
    }
    if !presets.is_empty() {
        items.push(heading("presets", "Presets"));
        for preset in presets.iter().take(MENU_PRESETS) {
            let status = preset.status(mix);
            let mark = match status {
                Some(Status::Playing | Status::Paused) => "✓ ",
                _ if preset.pinned => "📌 ",
                _ => "",
            };
            let note = if status == Some(Status::Modified) { "Modified".into() } else { kit::count(preset.sounds.len(), "sound") };
            items.push(entry(&format!("preset:{}", preset.id), &format!("{mark}{} · {note}", kit::clip(&kit::line(&preset.name), 60))));
        }
    }
    items.push(json!({"id": "line", "title": "-", "kind": "separator"}));
    items.push(match mix.timer {
        Some(end) => json!({"id": "timer", "title": format!("Sleep Timer · {} left", left(end)), "kind": "submenu",
            "items": [entry("cancel-timer", "Cancel Timer"), opens("new-timer", "Set New Timer…", "set-timer")]}),
        None => opens("set-timer", "Set Sleep Timer…", "set-timer"),
    });
    items.push(opens("mixer", "Open Mixer", "mix-sounds"));
    items.push(opens("manage", "Manage Presets", "manage-presets"));
    if !mix.sounds.is_empty() || !table.loading.is_empty() {
        items.push(entry("stop-all", "Stop All"));
    }
    if table.menu {
        items.push(entry("remove-menu", if mix.sounds.is_empty() { "Remove This Menu" } else { "Stop All and Remove This Menu" }));
    }
    items
}

fn menu(table: &Table, presets: &[presets::Preset]) -> Value {
    let (all, playing) = (table.mix.sounds.len(), table.mix.playing());
    let tooltip = match (playing, all) {
        (0, 0) => "Moodist".to_owned(),
        (0, _) => "Moodist — Paused".to_owned(),
        _ => format!("Moodist — {} playing", kit::count(playing, "sound")),
    };
    let title = if table.number && playing > 0 { playing.to_string() } else { String::new() };
    json!({"resourceId": KEY, "title": title, "tooltip": tooltip, "icon": "resources/icon.png", "items": menu_items(table, presets)})
}

/// Shows the menu while it is wanted, and takes it away otherwise.
async fn draw(ctx: &ExtensionContext, table: &mut Table) -> Result<(), String> {
    if !table.menu && table.mix.sounds.is_empty() {
        if table.kept.is_some() {
            let reply = ctx.host("host.background.release", json!({"key": KEY})).await?;
            if reply["retained"] != false {
                return Err("Tezbar could not remove the Moodist menu".into());
            }
            table.kept = None;
        }
        if table.shown.is_some() {
            ui::checked(ctx.host("host.tray.remove", json!({"resourceId": KEY})).await?, "Tezbar could not remove the Moodist menu")?;
            table.shown = None;
        }
        return Ok(());
    }
    let menu = menu(table, &presets::all(ctx).await.unwrap_or_default());
    if table.shown.as_ref() != Some(&menu) {
        ui::checked(ctx.host("host.tray.set", menu.clone()).await?, "Tezbar could not show the Moodist menu, so nothing is played")?;
        table.shown = Some(menu);
    }
    // Only the command Moodist Menu Bar brings the menu back after a restart of Tezbar.
    if table.kept != Some(table.menu) {
        let reply = ctx.host("host.background.retain", json!({"key": KEY, "durable": table.menu, "data": {}})).await;
        if !reply.is_ok_and(|reply| reply["retained"] == true) {
            let _ = ctx.host("host.tray.remove", json!({"resourceId": KEY})).await;
            (table.shown, table.kept) = (None, None);
            return Err("Tezbar could not keep Moodist running, so nothing is played".into());
        }
        table.kept = Some(table.menu);
    }
    Ok(())
}

async fn chosen(ctx: &ExtensionContext, action: &str) -> Result<(), String> {
    let mut parts = action.split(':');
    let (what, one, two) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let sound = || sounds::find(one).map(|sound| sound.id).ok_or("This sound is not known");
    let percent = |text: &str| text.parse::<u8>().ok().filter(|volume| VOLUMES.contains(volume)).ok_or("This volume is not known");
    match what {
        "pause" => begin(Order::Pause).await,
        "resume" => begin(Order::Resume).await,
        "volume" => begin(Order::Volume(sound()?, percent(two)?)).await,
        "remove" => begin(Order::Stop(sound()?)).await,
        "master" => begin(Order::Master(percent(one)?)).await,
        "cancel-timer" => begin(Order::CancelTimer).await,
        "stop-all" => begin(Order::StopAll).await,
        "remove-menu" => {
            perform(Order::StopAll).await?;
            begin(Order::Menu(false)).await
        }
        "preset" => {
            let all = presets::all(ctx).await?;
            load_preset(all.iter().find(|preset| preset.id == one).ok_or("This preset no longer exists")?, false).await
        }
        _ => Ok(()),
    }
}

/// A click in the menu. An error would end the whole extension, so the menu shows it instead.
pub async fn clicked(action: &str) -> Result<(), String> {
    let ctx = own()?;
    if let Err(reason) = chosen(&ctx, action).await {
        remark(&ctx, reason).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(sounds: Vec<Entry>) -> Table {
        Table { mix: Mix { sounds, ..Mix::default() }, loaded: true, loading: vec![], note: None, menu: true, number: true, shown: None, kept: None }
    }

    fn entry(id: &'static str, playing: bool) -> Entry {
        Entry { id, volume: 50, playing }
    }

    fn before(table: &Table, ids: &[&'static str]) -> Ticket {
        Ticket { number: 0, ids: ids.to_vec(), pauses: table.mix.pauses, stops: ids.iter().map(|id| table.mix.stopped(id)).collect() }
    }

    #[test]
    fn volumes_stay_in_their_range() {
        assert_eq!((volume(&json!(55), 1), volume(&json!("25"), 1), volume(&json!(0.4), 1), volume(&json!(400), 1)), (55, 25, 5, 100));
        assert_eq!((volume(&json!(0), 50), volume(&json!("x"), 50), volume(&Value::Null, 50)), (50, 50, 50));
        assert_eq!((step(50, true), step(98, true), step(100, true), step(12, false), step(10, false), step(5, false)), (55, 100, 100, 10, 10, 5));
        assert_eq!((loudness(50, 50), loudness(5, 5), loudness(100, 100), loudness(25, 75)), (25, 1, 100, 19));
    }

    #[test]
    fn times_read_well() {
        assert_eq!([1, 59, 60, 90, 1440].map(duration), ["1m", "59m", "1h", "1h 30m", "24h"]);
        assert_eq!((left(0), left(kit::now() + 90_000).as_str()), ("1m".into(), "2m"));
    }

    #[test]
    fn a_stop_cancels_what_is_still_loading() {
        let mut table = table(vec![entry("river", false), entry("birds", false)]);
        let ticket = before(&table, &["river", "birds"]);
        assert_eq!(carry_out(&mut table, Order::Stop("river"), &ticket), Ok(1));
        assert_eq!(carry_out(&mut table, Order::Play("river", 50), &ticket), Err(STOPPED.into()));
        assert_eq!(carry_out(&mut table, Order::Resume, &ticket), Ok(1));
        assert_eq!(table.mix.sounds, [entry("birds", true)]);
        let load = |sounds: Vec<(&'static str, u8)>| Order::Load { sounds, master: Some(80), preset: Some("p".into()) };
        assert_eq!(carry_out(&mut table, load(vec![("river", 10)]), &ticket), Err(STOPPED.into()));
        assert_eq!(carry_out(&mut table, load(vec![("river", 10), ("birds", 20)]), &ticket), Ok(1));
        assert_eq!((table.mix.master, table.mix.sounds[0].volume, table.mix.preset.as_deref()), (80, 20, Some("p")));
    }

    #[test]
    fn a_paused_sound_keeps_its_volume() {
        let mut table = table(vec![Entry { id: "river", volume: 15, playing: false }]);
        let ticket = before(&table, &["river"]);
        carry_out(&mut table, Order::Play("river", 50), &ticket).unwrap();
        assert_eq!(table.mix.sounds, [Entry { id: "river", volume: 15, playing: true }]);
        assert_eq!((carry_out(&mut table, Order::Pause, &ticket), table.mix.playing(), table.mix.pauses), (Ok(1), 0, 1));
        assert_eq!((carry_out(&mut table, Order::StopAll, &ticket), table.mix.sounds.len()), (Ok(1), 0));
    }

    #[test]
    fn a_mix_is_read_again_paused() {
        let mut mix = Mix { master: 70, sounds: vec![entry("river", true)], timer: Some(kit::now() + 60_000), ..Mix::default() };
        mix.preset = Some("p".into());
        let again = Mix::read(&mix.written());
        assert_eq!((again.master, again.sounds, again.timer, again.preset), (70, vec![entry("river", false)], mix.timer, mix.preset));
        let damaged = Mix::read(&json!({"master": "x", "sounds": [{"id": "gone"}, 5], "timer": 7}));
        assert_eq!(damaged, Mix::default());
    }

    #[test]
    fn a_full_menu_fits_into_the_app() {
        let every = sounds::CATEGORIES.iter().flat_map(|category| category.sounds).map(|sound| entry(sound.id, true)).collect();
        let mut table = table(every);
        table.mix.timer = Some(kit::now() + 60_000);
        table.note = Some("x".into());
        table.loading.push((1, vec![]));
        let menu = menu(&table, &[]);
        fn ids(items: &Value, all: &mut Vec<String>) {
            for item in kit::list(items) {
                all.push(ui::text(item, "id").to_owned());
                ids(&item["items"], all);
            }
        }
        let mut all = vec![];
        ids(&menu["items"], &mut all);
        let different: std::collections::HashSet<&String> = all.iter().collect();
        assert_eq!((all.len(), &menu["title"]), (different.len(), &json!("89")));
        assert!(all.len() + 1 + MENU_PRESETS <= 128, "{}", all.len());
    }
}
