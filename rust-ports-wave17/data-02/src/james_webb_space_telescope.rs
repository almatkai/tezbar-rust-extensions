//! Observations of the James Webb Space Telescope from jwstapi.com, by program or by file type.
use crate::kit::{self, array, text, After, App, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.jwstapi.com";
const TYPES: [&str; 6] = ["jpg", "png", "json", "csv", "ecsv", "fits"];
const PAGE: usize = 20;

struct Telescope {
    key: String,
}

fn symbol(file: &str) -> Value {
    match file {
        "jpg" | "png" => kit::icon("image", "blue"),
        "json" | "csv" | "ecsv" => kit::icon("document", "blue"),
        "fits" => kit::icon("layers", "blue"),
        _ => kit::icon("star", "blue"),
    }
}

fn color(file: &str) -> &'static str {
    match file {
        "jpg" => "#77ee35",
        "png" => "#35eed5",
        "json" => "#e56e5a",
        "csv" => "#a673e8",
        "ecsv" => "#eed535",
        "fits" => "#ebe6d9",
        _ => "secondary-text",
    }
}

fn brief(raw: &Value) -> Value {
    let details = &raw["details"];
    let instruments: Vec<String> = array(&details["instruments"]).iter().map(|i| ui::clean_line(text(i, "instrument"), 100)).filter(|i| !i.is_empty()).collect();
    json!({
        "id": kit::id(&raw["id"]),
        "name": kit::id(&raw["observation_id"]),
        "file": ui::clean_line(text(raw, "file_type"), 20),
        "location": web::safe_link(text(raw, "location")),
        "mission": ui::clean_line(text(details, "mission"), 100),
        "description": ui::bounded(text(details, "description"), 5000),
        "instruments": instruments,
    })
}

impl Telescope {
    async fn ask(&self, path: &str) -> Result<Vec<Value>, Fault> {
        let link = Some(("Get a Free Key", "https://jwstapi.com/"));
        if self.key.is_empty() {
            return Err(Fault::setup("API Key Needed", "The observations come from jwstapi.com, which asks for a key. Request a free one there and enter it in the extension settings.", link));
        }
        let url = format!("{API}{path}");
        let reply = kit::read(|| web::Request::get(&url).header("X-API-KEY", &self.key).timeout(15)).await?;
        if matches!(reply.status, 401 | 403) {
            return Err(Fault::setup("Key Not Accepted", "jwstapi.com did not accept the API key. Check it in the extension settings.", link));
        }
        let answer = kit::judge(reply, "jwstapi.com")?;
        match (&answer["body"], text(&answer, "error")) {
            (Value::Array(rows), _) => Ok(rows.clone()),
            (Value::Null, "") => Ok(vec![]),
            (_, "") => Err(Fault::titled("Unreadable Answer", "jwstapi.com sent something other than a list.")),
            (_, error) => Err(Fault::titled("Request Refused", ui::clean_line(error, 300))),
        }
    }

    async fn observations(&self, screen: &mut Value) -> Result<(), Fault> {
        let appending = screen["appending"] == true;
        let page = if appending { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
        let of = if text(screen, "kind") == "types" {
            format!("/all/type/{}", text(screen, "file"))
        } else {
            format!("/program/id/{}", sdk::encode_component(text(screen, "program")))
        };
        let found = self.ask(&format!("{of}?page={page}&perPage={PAGE}")).await?;
        let mut rows = if appending { array(&screen["rows"]).to_vec() } else { vec![] };
        rows.extend(found.iter().map(brief));
        // The service does not say whether another page follows. A full one may have a successor.
        screen["more"] = json!(found.len() >= PAGE);
        screen["page"] = json!(page);
        screen["rows"] = json!(rows);
        Ok(())
    }
}

impl App for Telescope {
    fn home(&self, _: &Value) -> Value {
        kit::listing("programs", json!({}))
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "programs" => {
                let programs = self.ask("/program/list").await?;
                screen["rows"] = programs.iter().map(|p| kit::id(&p["program"])).filter(|id| !id.is_empty()).map(Value::from).collect();
                Ok(())
            }
            "types" | "program" => self.observations(screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "programs" => draw_programs(screen, view),
            "observation" => draw_observation(&screen["row"], view),
            _ => draw_observations(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "file" {
            if let Some(file) = TYPES.iter().find(|file| **file == kit::given(payload, "value")) {
                screen["file"] = json!(file);
                return Ok(After::Reload);
            }
        }
        Ok(After::Redraw)
    }
}

fn draw_programs(screen: &Value, view: &mut View) -> Page {
    const BY_TYPE: &str = "Get all observation by file type";
    let all = std::iter::once("").chain(array(&screen["rows"]).iter().filter_map(Value::as_str));
    let title = |id: &str| if id.is_empty() { BY_TYPE.to_owned() } else { format!("Program #{id}") };
    let (found, hidden) = kit::window(screen, all, |id| title(id));
    let mut rows = vec![];
    for id in found {
        let (icon, action) = if id.is_empty() {
            (kit::icon("document", "blue"), view.action("View Data", "push", kit::listing("types", json!({"file": TYPES[0]}))))
        } else {
            (kit::icon("box", "blue"), view.action("View Program", "push", kit::listing("program", json!({"program": id}))))
        };
        let actions = vec![action, kit::refresh(view)];
        rows.push(Row { id: if id.is_empty() { "types" } else { id }, title: &title(id), icon, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Programs", "jwstapi.com lists no programs at the moment.", &ids));
    }
    Page::new("James Webb Space Telescope", kit::searchable(screen, "Search programs", hidden, rows))
}

fn draw_observations(screen: &Value, view: &mut View) -> Page {
    let words = |(_, row): &(usize, &Value)| format!("{}\n{}\n{}", text(row, "name"), text(row, "file"), text(row, "description"));
    let (found, hidden) = kit::window(screen, array(&screen["rows"]).iter().enumerate(), words);
    let mut rows = vec![];
    for (index, row) in found {
        let mut actions = vec![view.action("View Observation", "push", json!({"kind": "observation", "row": row}))];
        kit::link(view, &mut actions, "Open File in Browser", text(row, "location"));
        actions.push(kit::refresh(view));
        let file = text(row, "file");
        rows.push(Row {
            id: &format!("{index}-{}", text(row, "id")),
            title: &format!("{}. Observation {}", index + 1, text(row, "name")),
            icon: symbol(file),
            accessories: vec![kit::tag(file, color(file))],
            actions,
            ..Row::default()
        }
        .build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Observations", "jwstapi.com has no observations here.", &ids));
    }
    let title = if text(screen, "kind") == "types" {
        rows.push(view.dropdown("File Type", text(screen, "file"), "file", TYPES.iter().map(|file| (*file, *file))));
        "Observations by File Type".to_owned()
    } else {
        format!("Program #{}", text(screen, "program"))
    };
    Page::new(title, kit::searchable(screen, "Search the loaded observations", hidden, rows))
}

fn draw_observation(row: &Value, view: &mut View) -> Page {
    let (name, file, location) = (text(row, "name"), text(row, "file"), text(row, "location"));
    let mut markdown = format!("# Observation {}\n\n{}", ui::escape_markdown(name), ui::escape_markdown(text(row, "description")));
    if matches!(file, "jpg" | "png") && !location.is_empty() {
        markdown.push_str(&format!("\n\n![Image](<{}>)", location.replace(['<', '>'], "")));
    }
    let instruments = kit::strings(&row["instruments"]).into_iter().map(|name| (name, "#eed535".to_owned())).collect();
    let facts = vec![
        kit::fact("Mission", text(row, "mission")),
        Fact::Line,
        Fact::Tags("Instruments".into(), instruments),
        Fact::Line,
        kit::fact("File Type", file),
        kit::linked("File Link", location, location),
    ];
    let mut actions = vec![];
    kit::link(view, &mut actions, "Open File in Browser", location);
    if !location.is_empty() {
        actions.push(kit::copy(view, "Copy File Link", location, "File Link Copied"));
    }
    Page::new(format!("Observation {name}"), kit::detail(&markdown, facts, actions))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = text(&payload["preferences"], "apiKey").trim().to_owned();
    kit::serve(&Telescope { key }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_observation_is_read_with_gaps() {
        let full = brief(&json!({"id": "x", "observation_id": "jw1", "file_type": "jpg", "location": "https://a.example/мир.jpg",
            "details": {"mission": "JWST", "instruments": [{"instrument": "NIRCAM"}, {}], "description": "Туманность 😀"}}));
        assert_eq!((&full["instruments"], text(&full, "location")), (&json!(["NIRCAM"]), "https://a.example/%D0%BC%D0%B8%D1%80.jpg"));
        let empty = brief(&json!({"location": "javascript:alert(1)"}));
        assert!(empty["location"].is_null() && text(&empty, "name").is_empty());
    }

    #[test]
    fn a_picture_is_shown_only_for_picture_files() {
        for (file, shown) in [("jpg", true), ("fits", false)] {
            let page = draw_observation(&json!({"name": "a", "file": file, "location": "https://a.example/a"}), &mut View::default());
            assert_eq!(text(&page.root["props"], "markdown").contains("![Image]"), shown);
        }
    }
}
