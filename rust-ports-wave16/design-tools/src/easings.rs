//! Easings: common easing curves and own ones, copied for CSS, Figma and Motion.
use crate::shared::{self, Draw, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod curve;

use curve::{Curve, Spring};

const TITLE: &str = "Easings";
const STORE: &str = "easings";
const EDITOR: &str = "https://easings.dev/create";
const DIRECTIONS: [(&str, &str); 3] = [("in-out", "Ease In Out"), ("in", "Ease In"), ("out", "Ease Out")];
const TYPES: [(&str, &str); 4] = [("in-out", "Ease In Out"), ("in", "Ease In"), ("out", "Ease Out"), ("spring", "Spring")];
const VALUE_TYPES: [(&str, &str); 2] = [("linear", "Linear"), ("raw", "Raw")];

/// Name, and the control points for in-out, in and out.
type Family = (&'static str, [[f64; 4]; 3]);
const FAMILIES: [Family; 8] = [
    ("Sine", [[0.445, 0.05, 0.55, 0.95], [0.47, 0.0, 0.745, 0.715], [0.39, 0.575, 0.565, 1.0]]),
    ("Quad", [[0.455, 0.03, 0.515, 0.955], [0.55, 0.085, 0.68, 0.53], [0.25, 0.46, 0.45, 0.94]]),
    ("Cubic", [[0.645, 0.045, 0.355, 1.0], [0.55, 0.055, 0.675, 0.19], [0.215, 0.61, 0.355, 1.0]]),
    ("Quart", [[0.77, 0.0, 0.175, 1.0], [0.895, 0.03, 0.685, 0.22], [0.165, 0.84, 0.44, 1.0]]),
    ("Circ", [[0.785, 0.135, 0.15, 0.86], [0.755, 0.05, 0.855, 0.06], [0.23, 1.0, 0.32, 1.0]]),
    ("Quint", [[0.86, 0.0, 0.07, 1.0], [0.95, 0.05, 0.795, 0.035], [0.19, 1.0, 0.22, 1.0]]),
    ("Expo", [[1.0, 0.0, 0.0, 1.0], [0.6, 0.04, 0.98, 0.335], [0.075, 0.82, 0.165, 1.0]]),
    ("Back", [[0.68, -0.55, 0.265, 1.55], [0.6, -0.28, 0.735, 0.045], [0.175, 0.885, 0.32, 1.275]]),
];

/// What a saved easing copies for each tool: title and text.
fn texts(curve: &Curve) -> Vec<(&'static str, String)> {
    match curve {
        Curve::Bezier(points) => {
            let points = curve::points(points);
            vec![
                ("Copy CSS Value", format!("cubic-bezier({points})")),
                ("Copy Figma Value", points.clone()),
                ("Copy Motion Value", format!("cubicBezier({points});")),
            ]
        }
        Curve::Linear(stops) => {
            let stops = curve::stops(stops);
            vec![("Copy CSS Value", format!("linear({stops});")), ("Copy Figma Value", stops.clone()), ("Copy Motion Value", stops)]
        }
        Curve::Spring(spring) => {
            let values = spring.text();
            vec![
                ("Copy CSS Value", format!("linear({})", curve::stops(&spring.stops()))),
                ("Copy Figma Value", values.clone()),
                ("Copy Motion Value", values),
                ("Copy Duration", format!("{}ms", spring.duration())),
            ]
        }
    }
}

/// The curve of a saved easing.
fn saved_curve(entry: &Value) -> Option<Curve> {
    let value = &entry["value"];
    match entry["type"].as_str()? {
        "spring" if value.is_object() => Spring::parse(|key| ui::text(value, key).to_owned()).ok().map(Curve::Spring),
        "spring" => curve::parse_stops(value.as_str()?).map(Curve::Linear),
        _ => curve::parse_points(value.as_str()?).map(Curve::Bezier),
    }
}

fn type_title(kind: &str) -> &'static str {
    TYPES.iter().find(|(id, _)| *id == kind).map_or("Custom", |(_, title)| title)
}

fn standard(view: &mut ui::View, family: &Family, at: usize) -> Value {
    let (name, curves) = family;
    let (direction, heading) = DIRECTIONS[at];
    let points = curve::points(&curves[at]);
    let motion = format!("{}{name}", heading.replace("Ease", "ease").replace(' ', ""));
    let actions = vec![
        view.action("Copy Cubic Bezier Value", "copy", format!("cubic-bezier({points});")),
        view.action("Copy Figma Easing Value", "copy", points.as_str()),
        view.action("Copy Motion Basic Value", "copy", motion.as_str()),
        view.action("Copy Motion Custom Value", "copy", format!("cubicBezier({points});")),
        view.action("View Motion", "push", json!({"title": format!("{heading} {name}"), "type": direction, "value": points})),
    ];
    let picture = shared::picture(&Curve::Bezier(curves[at]).drawing()).unwrap_or_else(shared::blank);
    shared::tile(&motion, name, "", picture, actions)
}

fn own(view: &mut ui::View, entry: &Value) -> Option<Value> {
    let (id, title, kind) = (entry["id"].as_str()?, ui::text(entry, "title"), ui::text(entry, "type"));
    let curve = saved_curve(entry);
    let mut actions = Vec::new();
    for (label, text) in curve.iter().flat_map(texts) {
        actions.push(view.action(label, "copy", text));
    }
    if curve.is_some() {
        actions.push(view.action("View Motion", "push", json!({"title": title, "type": kind, "value": entry["value"]})));
    }
    actions.push(view.action("Delete Custom Easing", "delete", json!({"id": id, "title": title})));
    let picture = curve.and_then(|curve| shared::picture(&curve.drawing())).unwrap_or_else(shared::blank);
    Some(shared::tile(&format!("own-{id}"), title, type_title(kind), picture, actions))
}

/// Shows how something moves with the easing: its place after equal steps of time.
fn detail(state: &mut Value) -> Value {
    let entry = shared::top(state).clone();
    let title = ui::text(&entry, "title");
    let mut view = ui::View::default();
    let Some(curve) = saved_curve(&entry) else {
        return shared::finish(view, state, TITLE, ui::node("Detail", json!({"markdown": "This easing can no longer be read."}), vec![]));
    };
    let mut ids: Vec<_> = texts(&curve).into_iter().map(|(label, text)| view.action(label, "copy", text)).collect();
    if entry["valueType"].is_string() {
        // Only an easing that was added a moment ago has this.
        ids.push(view.action("Add Another Easing", "back", Value::Null));
    }
    let facts = match &curve {
        Curve::Bezier([x1, y1, x2, y2]) => format!("X1: {x1} | Y1: {y1} | X2: {x2} | Y2: {y2}"),
        Curve::Linear(stops) => format!("{} stops", stops.len()),
        Curve::Spring(spring) => format!("{}, settles in {} ms", spring.text(), spring.duration()),
    };
    let image = |label: &str, svg: &str| format!("![{label}]({})", shared::data_uri(svg));
    let markdown = format!(
        "# {}\n\n**{}**\n\n{}\n\nPosition after equal steps of time:\n\n{}",
        ui::escape_markdown(title),
        ui::escape_markdown(&facts),
        image("Curve", &curve.drawing().replace("currentColor", "#5b8def")),
        image("Motion", &curve.motion()),
    );
    shared::finish(view, state, title, ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]))
}

async fn show(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> CoreResult {
    if shared::top(state)["value"].is_null() {
        let query = ui::text(shared::top(state), "q");
        let entries = shared::entries(ctx, STORE).await?;
        let mut view = ui::View::default();
        let mut shelves = Vec::new();
        for (at, (_, heading)) in DIRECTIONS.iter().enumerate() {
            let fits = |family: &&Family| shared::has_words(&format!("{heading} {}", family.0).to_lowercase(), query);
            shelves.push((*heading, FAMILIES.iter().filter(fits).map(|family| standard(&mut view, family, at)).collect::<Vec<_>>()));
        }
        let fits = |entry: &&Value| {
            let kind = ui::text(entry, "type");
            shared::has_words(&format!("{} {kind} {}", ui::text(entry, "title"), type_title(kind)).to_lowercase(), query)
        };
        shelves.push(("Custom", entries.iter().filter(fits).filter_map(|entry| own(&mut view, entry)).collect()));
        let mut children: Vec<_> =
            shelves.into_iter().filter(|(_, tiles)| !tiles.is_empty()).map(|(heading, tiles)| shared::shelf(heading, tiles)).collect();
        if children.is_empty() {
            children.push(ui::empty("Grid.EmptyView", "No easings found", "Use Add Custom Easing to save your own", &[]));
        }
        let mut props = shared::searchable(state, "Search easings");
        props["columns"] = json!(8);
        return Ok(draw.reply(shared::finish(view, state, TITLE, ui::node("Grid", props, children)), None));
    }
    Ok(detail(state))
}

// ---------------------------------------------------------------- Add Custom Easing

/// The entry to save, or what is wrong with the form.
fn read_form(form: &Value) -> Result<Value, String> {
    let entry = |key: &str| ui::clean_line(ui::text(form, key), 4000);
    let title: String = entry("title").chars().take(100).collect();
    if title.is_empty() {
        return Err("Give the easing a title".into());
    }
    let kind = entry("type");
    let kind = TYPES.iter().find(|(id, _)| *id == kind).map(|(id, _)| *id).ok_or("Choose an easing type")?;
    let (value_type, value) = match (kind, entry("valueType").as_str()) {
        ("spring", "raw") => {
            let spring = Spring::parse(entry)?;
            ("raw", json!({"stiffness": spring.stiffness.to_string(), "damping": spring.damping.to_string(), "mass": spring.mass.to_string()}))
        }
        ("spring", _) => {
            let stops = curve::parse_stops(&entry("value")).ok_or("Enter a value such as linear(0, 0.5 20%, 1)")?;
            ("linear", json!(curve::stops(&stops)))
        }
        _ => {
            let reason = "Enter four numbers such as 0.25, 0.1, 0.25, 1. The first and the third must be from 0 to 1.";
            ("custom", json!(curve::points(&curve::parse_points(&entry("value")).ok_or(reason)?)))
        }
    };
    Ok(json!({"title": title, "type": kind, "valueType": value_type, "value": value}))
}

fn add_form(state: &mut Value) -> Value {
    let top = shared::top(state);
    let choice = |key: &str, options: &[(&'static str, &'static str)]| {
        options.iter().map(|(id, _)| *id).find(|id| top[key] == *id).unwrap_or(options[0].0)
    };
    let (kind, value_type) = (choice("type", &TYPES), choice("valueType", &VALUE_TYPES));
    let mut view = ui::View::default();
    let ids = [view.submit("Add Custom Easing", "add", Value::Null), view.action("Create Easings at easings.dev", "open", EDITOR)];
    let mut menu = |id: &str, title: &str, value: &str, options: &[(&str, &str)]| {
        let mut field = shared::choices(id, title, value, options);
        // The other fields depend on this choice.
        field["props"]["actionId"] = json!(view.callback("choose", id));
        field
    };
    let mut fields = vec![shared::text_field("title", "Title", "", "A name for the easing"), menu("type", "Easing Type", kind, &TYPES)];
    if kind == "spring" {
        fields.push(menu("valueType", "Value Type", value_type, &VALUE_TYPES));
    }
    if kind == "spring" && value_type == "raw" {
        let hint = "More stiffness is faster, more damping bounces less, and more mass is slower.";
        fields.push(ui::node("Form.Description", json!({"text": hint}), vec![]));
        for (id, title, example) in [("stiffness", "Stiffness", "550"), ("damping", "Damping", "30"), ("mass", "Mass", "1.2")] {
            fields.push(shared::text_field(id, title, "", example));
        }
    } else {
        let example = if kind == "spring" { "linear(0, 0.5 20%, 1)" } else { "0.25, 0.1, 0.25, 1 or cubic-bezier(0.25, 0.1, 0.25, 1)" };
        fields.push(shared::text_field("value", "Value", "", example));
    }
    shared::finish(view, state, "Add Custom Easing", ui::node("Form", json!({"actionIds": ids}), fields))
}

async fn add(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut draw = Draw::default();
    match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, key) if verb == "choose" => {
            shared::set(state, key.as_str().unwrap_or_default(), ui::text(&payload["formValues"], "value"));
        }
        Step::Act(verb, _) if verb == "add" => {
            let entry = read_form(&payload["formValues"])?;
            shared::add_entry(ctx, STORE, entry.clone()).await?;
            draw = Draw::said(format!("Saved {}", ui::text(&entry, "title")));
            shared::push(state, entry);
        }
        _ => {}
    }
    let reply = if shared::top(state)["value"].is_null() { add_form(state) } else { detail(state) };
    Ok(draw.reply(reply, None))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == "add" {
        return add(ctx, op, payload, state).await;
    }
    let draw = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) if verb == "delete" => {
            let title = ui::text(&data, "title");
            if !shared::confirm(ctx, &format!("Delete the easing \"{title}\"?"), "Delete").await? {
                return Ok(sdk::unchanged());
            }
            shared::remove_entries(ctx, STORE, data["id"].as_str()).await?;
            Draw::said(format!("Deleted {title}"))
        }
        Step::Act(..) => Draw::default(),
        Step::Draw(draw) => draw,
    };
    show(ctx, state, draw).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_becomes_an_entry() {
        let form = json!({"title": " Snappy ", "type": "in", "value": "cubicBezier(1,0.25,.25,0.5);"});
        assert_eq!(read_form(&form), Ok(json!({"title": "Snappy", "type": "in", "valueType": "custom", "value": "1, 0.25, 0.25, 0.5"})));
        let form = json!({"title": "Б 🎨", "type": "spring", "valueType": "raw", "stiffness": "100", "damping": "10", "mass": "1,5"});
        let entry = read_form(&form).unwrap();
        assert_eq!(entry["value"], json!({"stiffness": "100", "damping": "10", "mass": "1.5"}));
        assert!(matches!(saved_curve(&entry), Some(Curve::Spring(_))));
        let form = json!({"title": "L", "type": "spring", "valueType": "linear", "value": "linear(0, 0.5 20%, 1)"});
        assert_eq!(read_form(&form).unwrap()["value"], "0 0%, 0.5 20%, 1 100%");
    }

    #[test]
    fn a_wrong_form_is_refused() {
        for form in [
            json!({}),
            json!({"title": "A", "type": "sideways", "value": "0,0,1,1"}),
            json!({"title": "A", "type": "in", "value": "2, 0, 1, 1"}),
            json!({"title": "A", "type": "in", "value": "мягко"}),
            json!({"title": "A", "type": "spring", "valueType": "linear", "value": "0.5"}),
            json!({"title": "A", "type": "spring", "valueType": "raw", "stiffness": "0", "damping": "1", "mass": "1"}),
        ] {
            assert!(read_form(&form).is_err(), "{form}");
        }
    }

    #[test]
    fn every_tool_gets_its_own_text() {
        let bezier = texts(&Curve::Bezier([0.68, -0.55, 0.265, 1.55]));
        assert_eq!(bezier[0].1, "cubic-bezier(0.68, -0.55, 0.265, 1.55)");
        assert_eq!((&*bezier[1].1, &*bezier[2].1), ("0.68, -0.55, 0.265, 1.55", "cubicBezier(0.68, -0.55, 0.265, 1.55);"));
        let spring = Spring { stiffness: 100.0, damping: 10.0, mass: 1.0 };
        let spring = texts(&Curve::Spring(spring));
        assert_eq!(spring[1].1, "mass: 1, stiffness: 100, damping: 10");
        assert!(spring[0].1.starts_with("linear(0 0%, ") && spring[0].1.ends_with(", 1 100%)") && spring[3].1.ends_with("ms"));
    }
}
