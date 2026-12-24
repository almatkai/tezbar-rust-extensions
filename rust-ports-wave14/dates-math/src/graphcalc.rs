//! GraphCalc: plots a formula, with zoom, movement, themes and image export.
use crate::formula::{self, Formula};
use crate::kit::{self, MAIN};
use crate::scene::{Anchor, Color, Point, Scene};
use chrono::Local;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const WIDTH: f64 = 640.;
const HEIGHT: f64 = 320.;
/// The plot inside the picture: left, top, right, bottom.
const PLOT: (f64, f64, f64, f64) = (52., 14., 626., 290.);
const START: (f64, f64) = (-5., 5.);
const ZOOM: f64 = 0.8;
const PAN: f64 = 0.3;
/// How many steps lead away from the first view.
const STEPS: i64 = 10;
const HISTORY: usize = 100;

struct Theme {
    id: &'static str,
    title: &'static str,
    back: Color,
    grid: Color,
    axis: Color,
    text: Color,
    curve: Color,
}

const THEMES: [Theme; 6] = [
    Theme { id: "system", title: "Standard", back: 0x22252b, grid: 0x363b44, axis: 0x7d8694, text: 0xb7bec9, curve: 0x5cc8ff },
    Theme { id: "paper", title: "Paper", back: 0xfaf6ec, grid: 0xe3dccb, axis: 0x8d8570, text: 0x6b6453, curve: 0xb3372b },
    Theme { id: "noir", title: "Noir", back: 0x000000, grid: 0x262626, axis: 0x737373, text: 0xb0b0b0, curve: 0xffffff },
    Theme { id: "terminal", title: "Terminal", back: 0x07130b, grid: 0x123520, axis: 0x2f7a4a, text: 0x58b57a, curve: 0x4dff88 },
    Theme { id: "blueprint", title: "Blueprint", back: 0x133a6b, grid: 0x24518a, axis: 0x86aede, text: 0xbdd5f2, curve: 0xffffff },
    Theme { id: "synthwave", title: "Synthwave", back: 0x1d1033, grid: 0x3c2263, axis: 0x8a4fd0, text: 0xd7a8ff, curve: 0xff5fc4 },
];

fn theme(id: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}

// ---- The curve ----

#[derive(Clone, Copy, Debug, PartialEq)]
struct Window {
    x: (f64, f64),
    y: (f64, f64),
}

fn percentile(sorted: &[f64], share: f64) -> f64 {
    let place = share * (sorted.len() - 1) as f64;
    let (low, high) = (sorted[place.floor() as usize], sorted[place.ceil() as usize]);
    low + (high - low) * place.fract()
}

/// The first view: x from -5 to 5, and most of the values without the extremes.
fn first_window(formula: &Formula) -> Window {
    let mut values: Vec<f64> = (0..=1000).map(|i| formula.at(START.0 + f64::from(i) / 100.)).filter(|y| y.abs() < 1e300).collect();
    values.sort_by(f64::total_cmp);
    if values.is_empty() {
        return Window { x: START, y: START };
    }
    let (low, high) = (percentile(&values, 0.05), percentile(&values, 0.95));
    let margin = match high - low {
        range if range > low.abs().max(high.abs()) * 1e-9 => range * 0.06,
        _ => (low.abs() * 0.1).max(1.),
    };
    Window { x: START, y: (low - margin, high + margin) }
}

/// Looks closer between two samples. A jump or a pole stays as high; the closest pair is returned.
fn jump(formula: &Formula, mut a: Point, mut b: Point) -> Option<(Point, Point)> {
    let height = (b.1 - a.1).abs();
    for _ in 0..40 {
        let x = (a.0 + b.0) / 2.;
        if x <= a.0 || x >= b.0 {
            break;
        }
        let middle = (x, formula.at(x));
        if !middle.1.is_finite() {
            return Some((a, b));
        }
        if (middle.1 - a.1).abs() > (b.1 - middle.1).abs() {
            b = middle;
        } else {
            a = middle;
        }
        if (b.1 - a.1).abs() < height * 0.25 {
            return None;
        }
    }
    Some((a, b))
}

/// The last point with a value on the way from a point to one without.
fn edge(formula: &Formula, mut good: Point, mut bad: f64) -> Point {
    for _ in 0..40 {
        let x = (good.0 + bad) / 2.;
        match formula.at(x) {
            y if y.is_finite() => good = (x, y),
            _ => bad = x,
        }
    }
    good
}

/// Unbroken pieces of the curve.
fn pieces(formula: &Formula, window: Window, count: usize) -> Vec<Vec<Point>> {
    let steep = (window.y.1 - window.y.0) * 0.05;
    let sample = |i: usize| {
        let x = window.x.0 + (window.x.1 - window.x.0) * i as f64 / (count - 1) as f64;
        (x, formula.at(x))
    };
    let mut out = vec![];
    let mut piece: Vec<Point> = vec![];
    let mut last = (f64::NAN, f64::NAN);
    for i in 0..count {
        let point = sample(i);
        match (last.1.is_finite(), point.1.is_finite()) {
            (true, true) => {
                if (point.1 - last.1).abs() > steep {
                    if let Some((before, after)) = jump(formula, last, point) {
                        piece.push(before);
                        out.push(std::mem::replace(&mut piece, vec![after]));
                    }
                }
                piece.push(point);
            }
            (true, false) => {
                piece.push(edge(formula, last, point.0));
                out.push(std::mem::take(&mut piece));
            }
            (false, true) => {
                if i > 0 {
                    piece.push(edge(formula, point, last.0));
                }
                piece.push(point);
            }
            _ => {}
        }
        last = point;
    }
    out.push(piece);
    out
}

/// Keeps the visible part of a piece, in picture coordinates.
fn visible(piece: &[Point], window: Window) -> Vec<Vec<Point>> {
    let (left, top, right, bottom) = PLOT;
    let place = |(x, y): Point| -> Point {
        let x = left + (x - window.x.0) / (window.x.1 - window.x.0) * (right - left);
        // Far away points stay in a range where the crossing with the frame is exact enough.
        let y = bottom - ((y - window.y.0) / (window.y.1 - window.y.0) * (bottom - top)).clamp(-1e9, 1e9);
        (x, y)
    };
    let mut out: Vec<Vec<Point>> = vec![];
    let mut current: Vec<Point> = vec![];
    for pair in piece.windows(2) {
        let (a, b) = (place(pair[0]), place(pair[1]));
        let at = |y: f64| (a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1), y);
        let hidden = (a.1 < top && b.1 < top) || (a.1 > bottom && b.1 > bottom);
        if !hidden {
            let cut = |p: Point| if p.1 < top { at(top) } else if p.1 > bottom { at(bottom) } else { p };
            if current.is_empty() {
                current.push(cut(a));
            }
            current.push(cut(b));
        }
        let leaves = hidden || b.1 < top || b.1 > bottom;
        if leaves && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
    }
    out.push(current);
    out.retain(|line| line.len() > 1);
    out.iter().map(|line| thin(line)).collect()
}

/// Many samples in half a pixel become at most four: the first, the extremes and the last.
fn thin(line: &[Point]) -> Vec<Point> {
    let mut out = vec![];
    for column in line.chunk_by(|a, b| (a.0 * 2.).floor() == (b.0 * 2.).floor()) {
        if column.len() < 5 {
            out.extend_from_slice(column);
            continue;
        }
        let find = |best: fn(f64, f64) -> bool| (0..column.len()).reduce(|a, b| if best(column[b].1, column[a].1) { b } else { a }).unwrap_or(0);
        let mut keep = vec![0, find(|a, b| a < b), find(|a, b| a > b), column.len() - 1];
        keep.sort_unstable();
        keep.dedup();
        out.extend(keep.into_iter().map(|i| column[i]));
    }
    out
}

// ---- The picture ----

/// Round values between two ends, with their labels.
fn ticks((low, high): (f64, f64), wanted: f64) -> Vec<(f64, String)> {
    let raw = (high - low) / wanted;
    let size = 10f64.powf(raw.log10().floor());
    let step = [1., 2., 5.].into_iter().find(|s| s * size >= raw).unwrap_or(10.) * size;
    let first = (low / step).ceil();
    (0..40)
        .map(|i| (first + f64::from(i)) * step)
        .take_while(|value| *value <= high)
        .map(|value| {
            let value = if value.abs() < step / 2. { 0. } else { value };
            let label = if value == 0. {
                "0".into()
            } else if !(1e-4..1e6).contains(&step) || value.abs() >= 1e7 {
                let text = format!("{value:.2e}");
                let (digits, power) = text.split_once('e').unwrap_or((&text, "0"));
                format!("{}e{power}", digits.trim_end_matches('0').trim_end_matches('.'))
            } else {
                let decimals = (-(step * 1.000001).log10().floor()).max(0.) as usize;
                format!("{value:.decimals$}")
            };
            (value, label)
        })
        .collect()
}

fn draw(formula: &Formula, window: Window, count: usize, theme: &Theme) -> Scene {
    let (left, top, right, bottom) = PLOT;
    let mut scene = Scene::new(WIDTH, HEIGHT);
    scene.panel((0., 0.), (WIDTH, HEIGHT), 12., theme.back);
    let place_x = |x: f64| left + (x - window.x.0) / (window.x.1 - window.x.0) * (right - left);
    let place_y = |y: f64| bottom - (y - window.y.0) / (window.y.1 - window.y.0) * (bottom - top);
    let (columns, rows) = (ticks(window.x, 10.), ticks(window.y, 6.));
    let grid = columns.iter().map(|(x, _)| vec![(place_x(*x), top), (place_x(*x), bottom)]);
    let grid = grid.chain(rows.iter().map(|(y, _)| vec![(left, place_y(*y)), (right, place_y(*y))])).collect();
    scene.lines(grid, theme.grid, 1.);
    let mut axes = vec![];
    if window.x.0 <= 0. && window.x.1 >= 0. {
        axes.push(vec![(place_x(0.), top), (place_x(0.), bottom)]);
    }
    if window.y.0 <= 0. && window.y.1 >= 0. {
        axes.push(vec![(left, place_y(0.)), (right, place_y(0.))]);
    }
    scene.lines(axes, theme.axis, 1.6);
    for (x, label) in &columns {
        scene.number(label, (place_x(*x), bottom + 10.), 9., Anchor::Middle, theme.text);
    }
    for (y, label) in &rows {
        scene.number(label, (left - 8., place_y(*y) - 4.5), 9., Anchor::End, theme.text);
    }
    let curve = pieces(formula, window, count).iter().flat_map(|piece| visible(piece, window)).collect();
    scene.lines(curve, theme.curve, 2.2);
    scene
}

// ---- State ----

/// The view after some zoom and movement steps from the first one.
fn window(state: &Value, first: Window) -> Window {
    let kept = |key: &str| state["window"][key].as_f64();
    match (kept("x0"), kept("x1"), kept("y0"), kept("y1")) {
        (Some(x0), Some(x1), Some(y0), Some(y1)) if x1 > x0 && y1 > y0 => Window { x: (x0, x1), y: (y0, y1) },
        _ => first,
    }
}

fn change(window: Window, verb: &str, step: i64) -> Window {
    let scale = |(low, high): (f64, f64), factor: f64| {
        let (middle, half) = ((low + high) / 2., (high - low) / 2. * factor);
        (middle - half, middle + half)
    };
    let slide = |(low, high): (f64, f64)| {
        let way = (high - low) * PAN * step as f64;
        (low + way, high + way)
    };
    match verb {
        "zoom" => {
            let factor = if step > 0 { ZOOM } else { 1. / ZOOM };
            Window { x: scale(window.x, factor), y: scale(window.y, factor) }
        }
        "slide-x" => Window { x: slide(window.x), ..window },
        _ => Window { y: slide(window.y), ..window },
    }
}

fn detail(payload: &Value) -> usize {
    let count = ui::text(&payload["preferences"], "plotDetail").parse().unwrap_or(1000usize);
    if count < 100 { 1000 } else { count.min(12_000) }
}

/// A number as short as it can be without losing anything.
fn shortest(value: f64) -> String {
    match value.abs() {
        size if size != 0. && !(1e-6..1e21).contains(&size) && value.is_finite() => format!("{value:e}"),
        _ if value.is_infinite() => if value > 0. { "Infinity" } else { "-Infinity" }.into(),
        _ if value.is_nan() => "not a real number".into(),
        _ => value.to_string(),
    }
}

fn saved(store: &Value) -> Vec<String> {
    store["list"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

async fn change_history(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<String>) + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, "history", move |store| {
        let mut list = saved(store);
        change(&mut list);
        list.truncate(HISTORY);
        store["list"] = json!(list);
        Ok(())
    })
    .await
    .map(|_| ())
}

// ---- Views ----

async fn list(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let query = ui::clean_line(ui::text(state, "query"), 2_000);
    let mut history = saved(&sdk::read_store(ctx, "history").await.unwrap_or_default());
    let mut view = ui::View::default();
    let mut sections = vec![];
    if !query.is_empty() {
        let (note, value) = match formula::read(&query) {
            Ok(formula) if formula.has_x() => ("Press Enter to plot".to_owned(), String::new()),
            Ok(formula) => (String::new(), format!("= {}", shortest(formula.at(0.)))),
            Err(problem) => (problem, String::new()),
        };
        let ids = vec![view.action("Plot Graph", "plot", query.as_str()), view.action("Edit Expression", "edit", query.as_str())];
        sections.push(ui::section("Expression", vec![ui::list_item("typed", &ui::clean_line(&query, 300), &note, Some(&value), ids)]));
        history.retain(|known| *known != query && known.contains(&query));
        history.sort();
    }
    let mut rows = vec![];
    for (i, known) in history.iter().enumerate() {
        let ids = vec![
            view.action("Plot Graph", "plot", known.as_str()),
            kit::keyed(&mut view, "Edit Expression", "edit", known.as_str(), &[MAIN, "e"]),
            kit::keyed(&mut view, "Delete from History", "delete", known.as_str(), &["ctrl", if cfg!(windows) { "d" } else { "x" }]),
            view.action("Clear History", "clear", Value::Null),
        ];
        rows.push(ui::list_item(&format!("history-{i}"), &ui::clean_line(known, 300), "", None, ids));
    }
    if !rows.is_empty() {
        sections.push(ui::section("History", rows));
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "Type a formula", "For example sin(x), x^2 - 3 or 1/x", &[]));
    }
    let props = json!({"searchBarPlaceholder": "Formula with x, for example sin(x)", "__hasServerSearch": true, "filtering": false});
    view.finish(state, "GraphCalc", ui::node("List", props, sections))
}

fn edit(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let ids = vec![view.submit("Plot Graph", "plot", Value::Null)];
    let back = view.callback("list", Value::Null);
    let text = ui::text(state, "expression");
    let mut props = json!({"id": "expression", "title": "Expression", "placeholder": "sin(x)", "value": text});
    if let Some(problem) = state["problem"].as_str() {
        props["error"] = json!(problem);
    }
    let help = ui::node("Form.Description", json!({"text": "The variable is x. Examples: x^2 - 3, 2sin(3x), sqrt(x), x > 0 ? ln(x) : 0"}), vec![]);
    let form = ui::node("Form", json!({"actionIds": ids, "backActionId": back}), vec![ui::node("Form.TextField", props, vec![]), help]);
    view.finish(state, "Edit Expression", form)
}

async fn graph(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let text = ui::text(state, "expression").to_owned();
    let formula = formula::read(&text)?;
    let mut view = ui::View::default();
    let back = view.callback("list", Value::Null);
    let heading = ui::escape_markdown(&ui::clean_line(&text, 300));
    if !formula.has_x() {
        let result = shortest(formula.at(0.));
        let mut ids = vec![view.action("Copy Result", "copy", result.as_str())];
        ids.push(view.action("Edit Expression", "edit", text));
        let markdown = format!("# {heading} = {}\n", ui::escape_markdown(&result));
        return Ok(view.finish(state, "Result", ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back}), vec![])));
    }
    let chosen = ui::text(&sdk::read_store(ctx, "settings").await.unwrap_or_default(), "theme").to_owned();
    let theme = theme(&chosen);
    let (now, count) = (state.clone(), detail(payload));
    let drawing = tokio::task::spawn_blocking(move || {
        let window = window(&now, first_window(&formula));
        (window, draw(&formula, window, count, theme).svg())
    });
    let (window, svg) = drawing.await.map_err(|_| "The graph could not be drawn")?;
    state["window"] = json!({"x0": window.x.0, "x1": window.x.1, "y0": window.y.0, "y1": window.y.1});

    let mut ids = vec![];
    for (title, verb, step, key) in [
        ("Zoom In", "zoom", 1, "i"), ("Zoom Out", "zoom", -1, "o"), ("Move Up", "slide-y", 1, "w"), ("Move Down", "slide-y", -1, "s"),
        ("Move Left", "slide-x", -1, "a"), ("Move Right", "slide-x", 1, "d"),
    ] {
        ids.push(kit::keyed(&mut view, title, verb, step, &[key]));
    }
    ids.push(kit::keyed(&mut view, "Reset View", "reset", Value::Null, &["r"]));
    ids.push(kit::keyed(&mut view, "Copy Image", "image", "copy", &[MAIN, "shift", "c"]));
    ids.push(kit::keyed(&mut view, "Paste Image", "image", "paste", &[MAIN, "shift", "v"]));
    ids.push(kit::keyed(&mut view, "Save Image to Downloads", "image", "save", &[MAIN, "shift", "s"]));
    ids.push(view.action("Copy SVG", "image", "svg"));
    ids.push(view.action("Edit Expression", "edit", text));
    let at = THEMES.iter().position(|t| t.id == theme.id).unwrap_or(0);
    ids.push(kit::keyed(&mut view, "Next Theme", "theme", THEMES[(at + 1) % THEMES.len()].id, &["t"]));
    for other in THEMES.iter().filter(|t| t.id != theme.id) {
        ids.push(view.action(&format!("Theme: {}", other.title), "theme", other.id));
    }
    let markdown = format!("### {heading}\n\n![Graph]({})\n", kit::svg_uri(&svg));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back}), vec![]);
    Ok(view.finish(state, "Graph", root))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    match ui::text(state, "screen") {
        "graph" => graph(ctx, payload, state).await,
        "edit" => Ok(edit(state)),
        _ => Ok(list(ctx, state).await),
    }
}

/// Opens the graph of an expression, or the form with the reason why there is none.
async fn plot(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: &str) -> CoreResult {
    let text = ui::clean_line(text, 2_000);
    state["expression"] = json!(text);
    match formula::read(&text) {
        Err(problem) => {
            state["screen"] = json!("edit");
            state["problem"] = json!(problem);
        }
        Ok(_) => {
            state["screen"] = json!("graph");
            state["problem"] = Value::Null;
            state["window"] = Value::Null;
            state["steps"] = json!({});
            change_history(ctx, move |list| {
                list.retain(|known| *known != text);
                list.insert(0, text);
            })
            .await?;
        }
    }
    show(ctx, payload, state).await
}

// ---- Export ----

/// The letters of a formula that every file system accepts.
fn file_name(text: &str) -> String {
    let words: Vec<&str> = text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let name: String = words.join("-").chars().take(60).collect();
    let name = name.trim_end_matches('-');
    if name.is_empty() { "graph".into() } else { name.to_owned() }
}

/// Writes a new file and never replaces one.
fn save_new(folder: &Path, stem: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let failed = |e: std::io::Error| format!("The image could not be saved: {e}");
    std::fs::create_dir_all(folder).map_err(failed)?;
    for n in 1..1000 {
        let path = folder.join(if n == 1 { format!("{stem}.png") } else { format!("{stem}-{n}.png") });
        match std::fs::File::create_new(&path) {
            Ok(mut file) => return std::io::Write::write_all(&mut file, bytes).map(|()| path).map_err(failed),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(e)),
        }
    }
    Err("There are too many images with this name in Downloads".into())
}

async fn export(ctx: &ExtensionContext, payload: &Value, state: &Value, way: &str) -> CoreResult {
    let text = ui::text(state, "expression").to_owned();
    let formula = formula::read(&text)?;
    let store = sdk::read_store(ctx, "settings").await.unwrap_or_default();
    let (theme, now, count) = (theme(ui::text(&store, "theme")), state.clone(), detail(payload));
    let scene = move || draw(&formula, window(&now, first_window(&formula)), count, theme);
    let stopped = |_| "The image could not be made".to_owned();
    if way == "svg" {
        let svg = tokio::task::spawn_blocking(move || scene().svg()).await.map_err(stopped)?;
        return ui::copy_text(ctx, &svg, "SVG copied").await;
    }
    let save = way == "save";
    let (folder, stem) = if save {
        let folder = kit::user_folder("Downloads").ok_or("The Downloads folder was not found")?;
        (folder, format!("graphcalc-{}-{}", file_name(&text), Local::now().format("%Y%m%d-%H%M")))
    } else {
        (ctx.paths.data_dir.join("share"), "graph".into())
    };
    let path = tokio::task::spawn_blocking(move || {
        let png = scene().png(2.)?;
        if save {
            return save_new(&folder, &stem, &png);
        }
        let path = folder.join("graph.png");
        std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, png)).map_err(|e| format!("The image could not be saved: {e}"))?;
        Ok(path)
    })
    .await
    .map_err(stopped)??;
    if save {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Ok(ui::toast(&format!("Saved to Downloads as {name}"), "", true));
    }
    ui::checked(ctx.host("host.clipboard.writeImage", json!({"file": path})).await?, "Tezbar could not copy the image")?;
    if way == "paste" {
        ui::checked(ctx.host("host.clipboard.paste", json!({})).await?, "The image is in the clipboard, but could not be pasted")?;
        return Ok(sdk::unchanged());
    }
    Ok(ui::hud("Image copied"))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"screen": "list", "query": ""});
            let operation = ui::text(&payload["argumentValues"], "operation").trim().to_owned();
            if operation.is_empty() { show(ctx, payload, state).await } else { plot(ctx, payload, state, &operation).await }
        }
        "extension:search-text-changed" if ui::text(state, "screen") == "list" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 2_000));
            show(ctx, payload, state).await
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(ctx, payload, state).await };
            let text = data.as_str().unwrap_or_default().to_owned();
            match verb.as_str() {
                "copy" => return ui::copy_text(ctx, &text, "Copied to clipboard").await,
                "image" => return export(ctx, payload, state, &text).await,
                "plot" => {
                    let typed = ui::text(&payload["formValues"], "expression").to_owned();
                    return plot(ctx, payload, state, if data.is_null() { &typed } else { &text }).await;
                }
                "edit" => {
                    state["expression"] = json!(text);
                    state["problem"] = Value::Null;
                    state["screen"] = json!("edit");
                }
                "list" => state["screen"] = json!("list"),
                "delete" => change_history(ctx, move |list| list.retain(|known| *known != text)).await?,
                "clear" => {
                    if !kit::confirm(ctx, "Clear the history?", "All saved formulas will be deleted.", "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    change_history(ctx, Vec::clear).await?;
                }
                "theme" => {
                    sdk::update_store(ctx, "settings", move |store| {
                        store["theme"] = json!(text);
                        Ok(())
                    })
                    .await?;
                }
                "reset" => {
                    state["window"] = Value::Null;
                    state["steps"] = json!({});
                }
                "zoom" | "slide-x" | "slide-y" => {
                    let step = data.as_i64().unwrap_or(1).signum();
                    let count = state["steps"][&verb].as_i64().unwrap_or(0) + step;
                    if count.abs() > STEPS {
                        return Err(if verb == "zoom" { "This is the closest or the widest view" } else { "The graph cannot be moved further" }.into());
                    }
                    let formula = formula::read(ui::text(state, "expression"))?;
                    let next = change(window(state, first_window(&formula)), &verb, step);
                    state["window"] = json!({"x0": next.x.0, "x1": next.x.1, "y0": next.y.0, "y1": next.y.1});
                    state["steps"][&verb] = json!(count);
                }
                _ => {}
            }
            show(ctx, payload, state).await
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(text: &str) -> (Window, Vec<Vec<Point>>) {
        let formula = formula::read(text).unwrap();
        let window = first_window(&formula);
        (window, pieces(&formula, window, 1000))
    }

    fn parts(text: &str) -> usize {
        curve(text).1.iter().filter(|p| p.len() > 1).count()
    }

    #[test]
    fn the_first_view_shows_most_values() {
        let (window, _) = curve("sin(x)");
        assert!(window.x == START && window.y.0 < -0.99 && window.y.1 > 0.99 && window.y.1 < 1.3, "{window:?}");
        assert_eq!(curve("0x + 7").0.y, (6., 8.));
        assert_eq!(curve("sqrt(x - 100)").0, Window { x: START, y: START });
        let huge = curve("1e20 + 0x").0.y;
        assert!(huge.1 > huge.0);
    }

    #[test]
    fn curves_break_only_where_they_should() {
        assert_eq!((parts("sin(20x)"), parts("x^3"), parts("exp(x)"), parts("abs(x)")), (1, 1, 1, 1));
        assert_eq!((parts("1/x"), parts("tan(x)"), parts("floor(x)")), (2, 5, 11));
        assert_eq!((parts("sqrt(x)"), parts("ln(x)"), parts("sqrt(x-100)")), (1, 1, 0));
        // The root starts exactly at zero, not at the first sample after it.
        assert!(curve("sqrt(x)").1.iter().flatten().next().unwrap().0.abs() < 1e-6);
    }

    #[test]
    fn the_curve_stays_in_its_frame() {
        for text in ["tan(x)", "x^7", "1/x", "exp(exp(x))", "sin(1/x)", "1e300x", "gamma(x)", "1/0*x", "x!"] {
            let (window, pieces) = curve(text);
            let lines: Vec<Vec<Point>> = pieces.iter().flat_map(|p| visible(p, window)).collect();
            for (x, y) in lines.iter().flatten() {
                assert!((PLOT.0 - 0.01..=PLOT.2 + 0.01).contains(x) && (PLOT.1 - 0.01..=PLOT.3 + 0.01).contains(y), "{text}: {x} {y}");
            }
            let svg = draw(&formula::read(text).unwrap(), window, 12_000, &THEMES[0]).svg();
            assert!(!svg.contains("NaN") && !svg.contains("inf") && svg.len() < 200_000, "{text}: {}", svg.len());
        }
    }

    #[test]
    fn steps_can_be_undone() {
        let first = Window { x: (-5., 5.), y: (0., 10.) };
        let near = change(first, "zoom", 1);
        assert_eq!(near, Window { x: (-4., 4.), y: (1., 9.) });
        let far = change(near, "zoom", -1);
        assert!((far.x.0 + 5.).abs() < 1e-9 && (far.y.1 - 10.).abs() < 1e-9);
        assert_eq!(change(first, "slide-x", 1).x, (-2., 8.));
        assert_eq!(change(first, "slide-y", -1).y, (-3., 7.));
    }

    #[test]
    fn axes_have_round_labels() {
        let labels = |low, high| ticks((low, high), 10.).into_iter().map(|t| t.1).collect::<Vec<_>>();
        assert_eq!(labels(-5., 5.), ["-5", "-4", "-3", "-2", "-1", "0", "1", "2", "3", "4", "5"]);
        assert_eq!(labels(0., 1.)[..3], ["0", "0.1", "0.2"]);
        assert_eq!(labels(0., 3e9)[1], "5e8");
    }

    #[test]
    fn values_and_file_names_are_short() {
        assert_eq!((shortest(4.), shortest(0.1 + 0.2), shortest(1e300), shortest(f64::NAN)), ("4".into(), "0.30000000000000004".into(), "1e300".into(), "not a real number".into()));
        assert_eq!((file_name("sin(x)/x"), file_name("π²"), file_name("../x")), ("sin-x-x".into(), "graph".into(), "x".into()));
        let root = tempfile::tempdir().unwrap();
        let names: Vec<_> = (0..2).map(|_| save_new(root.path(), "a", b"x").unwrap()).collect();
        assert_eq!(names, [root.path().join("a.png"), root.path().join("a-2.png")]);
    }
}
