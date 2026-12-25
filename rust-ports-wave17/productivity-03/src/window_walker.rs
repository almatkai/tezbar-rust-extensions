//! Window Walker: all open windows in one list, with actions to switch, pin, arrange and close.
#[cfg(feature = "fixture-network")]
#[path = "window_walker/fake.rs"]
mod system;
#[cfg(not(feature = "fixture-network"))]
#[path = "window_walker/system.rs"]
mod system;

use crate::shared::{self, blocking, confirm, list, row, say, step, Step};
use serde_json::{json, Value};
use std::hash::{DefaultHasher, Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "pins";
const PINS: &str = "items";

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct Window {
    pub id: i64,
    pub title: String,
    /// The name of its program without ".exe".
    pub program: String,
    pub path: String,
    pub minimized: bool,
    /// The name Windows gives to its screen.
    pub screen: String,
}

pub struct Screen {
    pub name: String,
    pub primary: bool,
    /// Left, top, width and height without the taskbar.
    pub area: [i32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Switch,
    Minimize,
    Close,
    Place { area: [i32; 4], maximize: bool },
}

/// Left, top, width and height as parts of the screen.
const LAYOUTS: [(&str, &str, [f64; 4]); 15] = [
    ("Left Half", "⬅️", [0.0, 0.0, 0.5, 1.0]),
    ("Right Half", "➡️", [0.5, 0.0, 0.5, 1.0]),
    ("Top Half", "⬆️", [0.0, 0.0, 1.0, 0.5]),
    ("Bottom Half", "⬇️", [0.0, 0.5, 1.0, 0.5]),
    ("Top Left", "↖️", [0.0, 0.0, 0.5, 0.5]),
    ("Top Right", "↗️", [0.5, 0.0, 0.5, 0.5]),
    ("Bottom Left", "↙️", [0.0, 0.5, 0.5, 0.5]),
    ("Bottom Right", "↘️", [0.5, 0.5, 0.5, 0.5]),
    ("Center", "🎯", [0.2, 0.1, 0.6, 0.8]),
    (MAXIMIZE, "🔲", [0.0, 0.0, 1.0, 1.0]),
    ("Left Third", "◀️", [0.0, 0.0, 1.0 / 3.0, 1.0]),
    ("Center Third", "⏸️", [1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0]),
    ("Right Third", "▶️", [2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0]),
    ("Left Two Thirds", "⏪", [0.0, 0.0, 2.0 / 3.0, 1.0]),
    ("Right Two Thirds", "⏩", [1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0]),
];
const MAXIMIZE: &str = "Maximize";

/// Neighbors share their edge exactly, because edges are rounded and not sizes.
fn place([left, top, width, height]: [i32; 4], [x, y, w, h]: [f64; 4]) -> [i32; 4] {
    let edge = |start: i32, size: i32, part: f64| start + (f64::from(size) * part).round() as i32;
    let (x1, y1, x2, y2) = (edge(left, width, x), edge(top, height, y), edge(left, width, x + w), edge(top, height, y + h));
    [x1, y1, x2 - x1, y2 - y1]
}

/// The name people know a program by.
fn app_name(window: &Window) -> String {
    let known = match window.program.to_lowercase().as_str() {
        "chrome" => "Google Chrome",
        "msedge" => "Microsoft Edge",
        "firefox" => "Firefox",
        "code" => "Visual Studio Code",
        "devenv" => "Visual Studio",
        "explorer" => "File Explorer",
        "winword" => "Microsoft Word",
        "excel" => "Microsoft Excel",
        "powerpnt" => "Microsoft PowerPoint",
        "outlook" | "olk" => "Outlook",
        "onenote" => "OneNote",
        "ms-teams" | "teams" => "Microsoft Teams",
        "windowsterminal" => "Windows Terminal",
        "taskmgr" => "Task Manager",
        "mspaint" => "Paint",
        "idea64" => "IntelliJ IDEA",
        "pycharm64" => "PyCharm",
        "webstorm64" => "WebStorm",
        "obs64" => "OBS Studio",
        // The frame of Store apps, such as Settings and Calculator.
        "applicationframehost" | "" => return shared::clip(&window.title, 60),
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    let mut letters = window.program.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

async fn windows() -> Result<Vec<Window>, String> {
    let mut found = blocking(system::windows).await?;
    // The launcher itself is no place to switch to.
    found.retain(|window| !window.program.to_lowercase().starts_with("tezbar"));
    Ok(found)
}

/// Which window each saved pin means now. Titles change, so any window of the program will do.
fn resolve(pins: &[Value], windows: &[Window]) -> Vec<Option<i64>> {
    let mut found: Vec<Option<i64>> = vec![None; pins.len()];
    for exact in [true, false] {
        for (place, pin) in pins.iter().enumerate() {
            let taken = |id: i64| found.contains(&Some(id));
            let fits = |window: &&Window| {
                pin["program"] == window.program.as_str() && (!exact || pin["title"] == window.title.as_str()) && !taken(window.id)
            };
            let hit = windows.iter().find(fits).map(|window| window.id);
            if let Some(slot) = found.get_mut(place).filter(|slot| slot.is_none()) {
                *slot = hit;
            }
        }
    }
    found
}

fn fingerprint(windows: &[Window]) -> String {
    let mut print = DefaultHasher::new();
    windows.hash(&mut print);
    format!("{:x}", print.finish())
}

fn session_pins(state: &Value) -> Vec<i64> {
    list(&state["pinned"]).iter().filter_map(Value::as_i64).collect()
}

// ---- Screens ----

struct Pinned {
    session: bool,
    /// The place in the saved list.
    saved: Option<usize>,
}

fn window_row(view: &mut ui::View, window: &Window, pinned: &Pinned, icon: Option<String>, refresh: &str) -> Value {
    let about = json!({"id": window.id, "program": window.program, "title": window.title});
    let mut actions = vec![view.action("Switch to Window", "switch", about.clone())];
    actions.push(view.action(if pinned.session { "Unpin Window" } else { "Pin Window" }, "pin", window.id));
    actions.push(match pinned.saved {
        Some(place) => view.action("Remove Permanent Pin", "unkeep", place),
        None => view.action("Permanently Pin", "keep", about.clone()),
    });
    actions.push(view.action("Focus Mode", "focus", about.clone()));
    actions.push(view.action("Minimize Window", "minimize", about.clone()));
    let layouts = json!({"screen": "layouts", "q": "", "window": about, "on": window.screen});
    actions.push(view.action("Move to Layout…", "push", layouts));
    actions.push(view.action("Close Window", "close", about));
    shared::danger(view);
    actions.push(refresh.to_owned());
    let pin = if pinned.saved.is_some() { "⭐" } else if pinned.session { "📌" } else { "" };
    let marks = [if window.minimized { "Minimized".into() } else { String::new() }, pin.into()];
    let icon = icon.as_deref().unwrap_or("🪟");
    row(&format!("window-{}", window.id), &app_name(window), &window.title, icon, &marks, &actions)
}

fn closed_row(view: &mut ui::View, place: usize, pin: &Value, refresh: &str) -> Value {
    let program = ui::text(pin, "program").to_owned();
    let window = Window { id: 0, title: ui::text(pin, "title").into(), program, path: String::new(), minimized: false, screen: String::new() };
    let actions = [view.action("Remove Permanent Pin", "unkeep", place), refresh.to_owned()];
    row(&format!("closed-{place}"), &app_name(&window), &window.title, "🪟", &["Closed".into(), "⭐".into()], &actions)
}

async fn list_view(ctx: &ExtensionContext, state: &mut Value, windows: &[Window]) -> CoreResult {
    let (saved, query) = (sdk::read_store(ctx, STORE).await?, shared::query(state));
    let (pins, session) = (list(&saved[PINS]), session_pins(state));
    let resolved = resolve(pins, windows);
    let wanted = |window: &Window| shared::matches(&query, &[&app_name(window), &window.program, &window.title]);
    let shown: Vec<Window> = windows.iter().filter(|window| wanted(window)).take(200).cloned().collect();
    let paths: Vec<String> = shown.iter().map(|window| window.path.clone()).collect();
    let icons = blocking(move || Ok(paths.iter().map(|path| system::icon(path)).collect::<Vec<_>>())).await.unwrap_or_default();

    let mut view = ui::View::default();
    let refresh = view.action("Refresh Window List", "refresh", Value::Null);
    let (mut pinned_rows, mut groups): (Vec<Value>, Vec<(String, Vec<Value>)>) = (vec![], vec![]);
    for (place, window) in shown.iter().enumerate() {
        let saved = resolved.iter().position(|id| *id == Some(window.id));
        let pinned = Pinned { session: session.contains(&window.id), saved };
        let row = window_row(&mut view, window, &pinned, icons.get(place).cloned().flatten(), &refresh);
        if pinned.session || pinned.saved.is_some() {
            pinned_rows.push(row);
            continue;
        }
        let name = app_name(window);
        match groups.iter_mut().find(|(known, _)| *known == name) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((name, vec![row])),
        }
    }
    for (place, pin) in pins.iter().enumerate().filter(|(place, _)| resolved.get(*place) == Some(&None)) {
        if shared::matches(&query, &[ui::text(pin, "program"), ui::text(pin, "title")]) {
            pinned_rows.push(closed_row(&mut view, place, pin, &refresh));
        }
    }
    if pinned_rows.is_empty() && groups.is_empty() {
        let text = if query.is_empty() { "Open a program and it appears here." } else { "No open window matches your search." };
        return Ok(shared::notice(state, view, "No Windows Found", text, &[refresh], None));
    }
    let (many, single): (Vec<_>, Vec<_>) = groups.into_iter().partition(|(_, rows)| rows.len() > 1);
    let mut sections = vec![];
    if !pinned_rows.is_empty() {
        sections.push(ui::section("Pinned", pinned_rows));
    }
    sections.extend(many.into_iter().map(|(name, rows)| ui::section(&format!("{name} ({})", rows.len()), rows)));
    let single: Vec<Value> = single.into_iter().flat_map(|(_, rows)| rows).collect();
    if !single.is_empty() {
        sections.push(ui::section("Windows", single));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search open windows"}), sections);
    Ok(shared::finish(state, view, "Switch Windows", root))
}

/// The layouts for every screen, the one with the window first.
async fn layouts_view(state: &mut Value) -> CoreResult {
    let (screen, query) = (shared::top(state), shared::query(state));
    let mut screens = blocking(system::screens).await?;
    screens.sort_by_key(|found| (screen["on"] != found.name.as_str(), !found.primary));
    let (mut view, mut sections, many) = (ui::View::default(), vec![], screens.len() > 1);
    for (number, found) in screens.iter().enumerate() {
        let name = match (many, number) {
            (false, _) => "Layouts".to_owned(),
            (true, 0) => "This Screen".into(),
            (true, _) => format!("Other Screen, {} × {}", found.area[2], found.area[3]),
        };
        let mut rows = vec![];
        for (title, icon, parts) in LAYOUTS.iter().filter(|(title, _, _)| shared::matches(&query, &[title, &name])) {
            let data = json!({"window": screen["window"], "area": place(found.area, *parts), "maximize": *title == MAXIMIZE, "title": title});
            let action = view.action("Move Window", "place", data);
            rows.push(row(&format!("layout-{number}-{title}"), title, "", icon, &[], &[action]));
        }
        if !rows.is_empty() {
            sections.push(ui::section(&name, rows));
        }
    }
    if sections.is_empty() {
        return Ok(shared::notice(state, view, "No Matching Layouts", "Try another word, such as left or half.", &[], None));
    }
    let title = shared::clip(ui::text(&screen["window"], "title"), 60);
    let root = ui::node("List", json!({"searchBarPlaceholder": format!("Layout for {title}")}), sections);
    Ok(shared::finish(state, view, "Move to Layout", root))
}

async fn render(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    if shared::top(state)["screen"] == "layouts" {
        return layouts_view(state).await;
    }
    let found = windows().await;
    remember(state, "print", found.as_deref().map_or_else(|reason| json!(reason), |windows| json!(fingerprint(windows))));
    match found {
        Ok(windows) => list_view(ctx, state, &windows).await,
        Err(reason) => Ok(shared::failed(state, "Could Not List Your Windows", &reason)),
    }
}

/// The app asks once a second. The list is drawn again only when a window changed.
async fn update(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    if shared::top(state)["screen"] != "list" {
        return Ok(sdk::unchanged());
    }
    let print = windows().await.map_or_else(|reason| reason, |windows| fingerprint(&windows));
    if state["print"] == print.as_str() { Ok(sdk::unchanged()) } else { render(ctx, state).await }
}

fn remember(state: &mut Value, key: &str, value: Value) {
    if let Some(state) = state.as_object_mut() {
        state.insert(key.into(), value);
    }
}

// ---- Actions ----

/// The window a row was made for. Windows reuses its numbers, so the program has to be the same.
async fn current(about: &Value) -> Result<Window, String> {
    let same = |window: &Window| about["id"] == window.id && about["program"] == window.program.as_str();
    windows().await?.into_iter().find(same).ok_or_else(|| "This window is closed already".into())
}

async fn act(window: &Window, act: Act) -> Result<(), String> {
    let window = window.clone();
    blocking(move || system::act(&window, act)).await
}

/// Hides the launcher first, because Windows gives the keyboard to one program at a time.
async fn switch(ctx: &ExtensionContext, window: &Window, then: Act) -> Result<(), String> {
    let hidden = ctx.host("host.window.visibility", json!({"visible": false})).await.is_ok();
    let done = act(window, then).await;
    if done.is_err() && hidden {
        let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
    }
    done
}

/// Minimizes all windows but one and switches to it.
async fn focus(ctx: &ExtensionContext, keep: &Window) -> Result<(), String> {
    for other in windows().await?.iter().filter(|other| other.id != keep.id && !other.minimized) {
        // Programs of an administrator cannot be minimized from here; the others still are.
        let _ = act(other, Act::Minimize).await;
    }
    switch(ctx, keep, Act::Switch).await
}

fn area(raw: &Value) -> Option<[i32; 4]> {
    let numbers: Vec<i32> = list(raw).iter().filter_map(|n| i32::try_from(n.as_i64()?).ok()).collect();
    numbers.try_into().ok()
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:refresh-session" {
        return update(ctx, state).await;
    }
    let (verb, data) = match step(ctx, op, payload, state, json!({"screen": "list", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => return render(ctx, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    match verb.as_str() {
        "switch" => {
            switch(ctx, &current(&data).await?, Act::Switch).await?;
            Ok(sdk::unchanged())
        }
        "focus" => {
            focus(ctx, &current(&data).await?).await?;
            Ok(sdk::unchanged())
        }
        "minimize" => {
            act(&current(&data).await?, Act::Minimize).await?;
            render(ctx, state).await
        }
        "close" => {
            let window = current(&data).await?;
            let question = format!("Close {}?", app_name(&window));
            let text = format!("\"{}\" is asked to close. It may ask you to save your work.", shared::clip(&window.title, 120));
            if !confirm(ctx, &question, &text, "Close").await? {
                return Ok(sdk::unchanged());
            }
            act(&current(&data).await?, Act::Close).await?;
            Ok(say(render(ctx, state).await?, &format!("Asked {} to close", app_name(&window))))
        }
        "place" => {
            let area = area(&data["area"]).ok_or("That layout does not fit on the screen")?;
            let window = current(&data["window"]).await?;
            switch(ctx, &window, Act::Place { area, maximize: data["maximize"] == true }).await?;
            shared::pop(state);
            render(ctx, state).await
        }
        "pin" => {
            let (mut pinned, id) = (session_pins(state), data.as_i64().unwrap_or(0));
            let before = pinned.len();
            pinned.retain(|known| *known != id);
            if pinned.len() == before {
                pinned.push(id);
            }
            remember(state, "pinned", json!(pinned));
            render(ctx, state).await
        }
        "keep" => {
            let window = current(&data).await?;
            let pin = json!({"program": window.program, "title": window.title});
            shared::change_list(ctx, STORE, PINS, move |pins| {
                pins.push(pin);
                pins.truncate(100);
                Ok(())
            })
            .await?;
            render(ctx, state).await
        }
        "unkeep" => {
            let place = data.as_u64().unwrap_or(u64::MAX) as usize;
            shared::change_list(ctx, STORE, PINS, move |pins| {
                if place < pins.len() {
                    pins.remove(place);
                }
                Ok(())
            })
            .await?;
            render(ctx, state).await
        }
        _ => render(ctx, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: i64, program: &str, title: &str) -> Window {
        Window { id, title: title.into(), program: program.into(), path: String::new(), minimized: false, screen: String::new() }
    }

    #[test]
    fn layouts_fill_the_screen_without_gaps() {
        let screen = [-1921, 7, 1921, 1033];
        let find = |name: &str| place(screen, LAYOUTS.iter().find(|(title, _, _)| *title == name).unwrap().2);
        let (left, middle, right) = (find("Left Third"), find("Center Third"), find("Right Third"));
        assert_eq!((left[0] + left[2], middle[0] + middle[2]), (middle[0], right[0]));
        assert_eq!(right[0] + right[2], 0);
        assert_eq!(find("Top Half")[3] + find("Bottom Half")[3], 1033);
        assert_eq!(find(MAXIMIZE), screen);
    }

    #[test]
    fn programs_have_readable_names() {
        for (program, title, expected) in [
            ("chrome", "x", "Google Chrome"),
            ("ApplicationFrameHost", "Калькулятор", "Калькулятор"),
            ("notepad", "x", "Notepad"),
            ("яндекс", "x", "Яндекс"),
            ("", "", ""),
        ] {
            assert_eq!(app_name(&window(1, program, title)), expected);
        }
    }

    #[test]
    fn pins_find_their_window_again() {
        let windows = [window(1, "code", "a"), window(2, "code", "b"), window(3, "notepad", "c")];
        let pin = |program: &str, title: &str| json!({"program": program, "title": title});
        let pins = [pin("code", "renamed"), pin("code", "a"), pin("calc", "x"), pin("code", "third")];
        assert_eq!(resolve(&pins, &windows), [Some(2), Some(1), None, None]);
        assert!(resolve(&[], &windows).is_empty());
    }

    #[test]
    fn odd_layout_data_is_refused() {
        assert_eq!(area(&json!([1, 2, 3, 4])), Some([1, 2, 3, 4]));
        for odd in [json!(null), json!([1, 2, 3]), json!([1, 2, 3, 99_999_999_999_i64])] {
            assert_eq!(area(&odd), None);
        }
    }
}
