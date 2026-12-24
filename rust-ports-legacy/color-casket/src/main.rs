use csscolorparser::{Color, NAMED_COLORS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const ID: &str = "com.tezbar.native.color-casket";
const STORE: &str = "colors";
const LIMIT: usize = 40;
const FORMATS: &[&str] = &["HEX", "RGB", "HSL", "Keyword"];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Swatch {
    rgba: [u8; 4],
    format: String,
}

impl Swatch {
    fn color(&self) -> Color {
        Color::from(self.rgba)
    }

    fn text(&self) -> String {
        let color = self.color();
        match self.format.as_str() {
            "RGB" => color.to_css_rgb().to_string(),
            "HSL" => color.to_css_hsl().to_string(),
            "Keyword" if self.rgba[3] == 255 => keyword(self.rgba).to_owned(),
            "Keyword" if self.rgba[3] == 0 => "transparent".into(),
            _ => color.to_css_hex().to_string(),
        }
    }
}

fn keyword([r, g, b, _]: [u8; 4]) -> &'static str {
    NAMED_COLORS
        .entries()
        .min_by_key(|(name, rgb)| {
            let distance: i32 = [r, g, b]
                .into_iter()
                .zip(**rgb)
                .map(|(a, b)| (i32::from(a) - i32::from(b)).pow(2))
                .sum();
            (distance, name.as_str())
        })
        .map(|(name, _)| name.as_str())
        .unwrap_or("black")
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Store {
    favorites: Vec<Swatch>,
    history: Vec<Swatch>,
}

fn decode_store(raw: Value) -> Result<Store, String> {
    if raw.is_null() {
        return Ok(Store::default());
    }
    serde_json::from_value(raw).map_err(|_| "Could not read saved colors".to_owned())
}

fn remember(values: &mut Vec<Swatch>, color: Swatch) {
    values.retain(|current| *current != color);
    values.insert(0, color);
    values.truncate(LIMIT);
}

async fn save(ctx: &ExtensionContext, action: Action) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |raw| {
        let mut data = decode_store(raw.clone())?;
        match &action {
            Action::Copy(color) => remember(&mut data.history, color.clone()),
            Action::AddFavorite(color) => remember(&mut data.favorites, color.clone()),
            Action::RemoveFavorite(color) => data.favorites.retain(|value| value != color),
            Action::Forget(color) => data.history.retain(|value| value != color),
            _ => return Err("Unknown storage action".into()),
        }
        *raw = serde_json::to_value(&data).map_err(|error| error.to_string())?;
        Ok(())
    })
    .await?;
    Ok(())
}

#[derive(Deserialize, Serialize)]
enum Action {
    Copy(Swatch),
    AddFavorite(Swatch),
    RemoveFavorite(Swatch),
    Forget(Swatch),
    Pick(String),
    Filter,
    Selection,
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

async fn view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let data = decode_store(sdk::read_store(ctx, STORE).await?)?;
    let query = state["query"].as_str().unwrap_or("");
    let filter = state["filter"].as_str().unwrap_or("All");
    let revision = state["revision"].as_u64().unwrap_or(0) + 1;
    let mut actions = Vec::new();
    let mut routes = Vec::new();
    let mut add = |title: &str, operation: Action, listed: bool| {
        let id = format!("{revision}:{}", routes.len());
        routes.push(operation);
        if listed {
            actions.push(json!({"id":id,"title":title,"kind":"action"}));
        }
        id
    };
    let selector = add("Filter formats", Action::Filter, false);
    let mut children = Vec::new();
    if let Ok(color) = csscolorparser::parse(query) {
        let rgba = color.to_rgba8();
        let choices = FORMATS
            .iter()
            .filter(|format| filter == "All" || **format == filter)
            .filter(|format| **format != "Keyword" || rgba[3] == 255 || rgba[3] == 0);
        for format in choices {
            let color = Swatch {
                rgba,
                format: (*format).into(),
            };
            children.push(color_row(&mut add, &data, &color, None));
        }
    } else if query.trim().is_empty() {
        let picker = FORMATS
            .iter()
            .filter(|format| filter == "All" || **format == filter)
            .map(|format| {
                let id = add("Pick Color", Action::Pick((*format).into()), true);
                node(
                    "List.Item",
                    json!({"id":id,"title":format!("Pick Color as {format}"),"actionIds":[id]}),
                    vec![],
                )
            })
            .collect();
        children.push(node(
            "List.Section",
            json!({"title":"Pick a Color"}),
            picker,
        ));
        for (section, values) in [("Favorites", &data.favorites), ("History", &data.history)] {
            let rows: Vec<_> = values
                .iter()
                .take(LIMIT)
                .filter(|color| filter == "All" || color.format == filter)
                .map(|color| color_row(&mut add, &data, color, Some(section)))
                .collect();
            if !rows.is_empty() {
                children.push(node("List.Section", json!({"title":section}), rows));
            }
        }
    } else {
        children.push(node(
            "List.EmptyView",
            json!({"title":"Enter a valid CSS color"}),
            vec![],
        ));
    }
    let selection = add("Use Selected Color", Action::Selection, true);
    children.push(node(
        "List.Item",
        json!({"id":"selection","title":"Use Selected Color","actionIds":[selection]}),
        vec![],
    ));
    let options = std::iter::once(&"All")
        .chain(FORMATS)
        .map(|format| {
            node(
                "List.Dropdown.Item",
                json!({"title":format,"value":format}),
                vec![],
            )
        })
        .collect();
    let root = node(
        "List",
        json!({"__hasServerSearch":true, "filtering":false,
        "searchText":query,"searchBarPlaceholder":"Enter HEX, RGB, HSL, or a color name",
        "searchBarAccessory":node("List.Dropdown",json!({"actionId":selector,"value":filter}),options)}),
        children,
    );
    state["revision"] = json!(revision);
    state["routes"] = serde_json::to_value(routes).map_err(|error| error.to_string())?;
    Ok(sdk::view("Color Casket", root, actions))
}

fn color_row(
    add: &mut impl FnMut(&str, Action, bool) -> String,
    data: &Store,
    color: &Swatch,
    section: Option<&str>,
) -> Value {
    let id = add("Copy Color", Action::Copy(color.clone()), true);
    let (favorite, favorite_action) = if data.favorites.contains(color) {
        (
            "Remove from Favorites",
            Action::RemoveFavorite(color.clone()),
        )
    } else {
        ("Add to Favorites", Action::AddFavorite(color.clone()))
    };
    let mut ids = vec![id.clone(), add(favorite, favorite_action, true)];
    if section == Some("History") {
        ids.push(add(
            "Remove from History",
            Action::Forget(color.clone()),
            true,
        ));
    }
    let [r, g, b, _] = color.rgba;
    node(
        "List.Item",
        json!({"id":id,"title":color.text(),"subtitle":color.format,
        "icon":{"source":"Icon.Circle","tintColor":format!("#{r:02x}{g:02x}{b:02x}")},"actionIds":ids}),
        vec![],
    )
}

fn picker_color(raw: &str, format: String) -> Result<Swatch, String> {
    let parts: Vec<_> = raw
        .trim()
        .split(',')
        .map(|part| part.trim().parse::<u16>())
        .collect::<Result<_, _>>()
        .map_err(|_| "Color panel returned an invalid sample")?;
    let [r, g, b] = parts.as_slice() else {
        return Err("Color panel returned an invalid sample".into());
    };
    let channel = |value: u16| ((u32::from(value) * 255 + 32767) / 65535) as u8;
    Ok(Swatch {
        rgba: [channel(*r), channel(*g), channel(*b), 255],
        format,
    })
}

async fn ask_color(ctx: &ExtensionContext, format: String) -> Result<Option<Swatch>, String> {
    #[cfg(feature = "fixture-picker")]
    if let Ok(raw) = std::env::var("TEZBAR_COLOR_CASKET_TEST_SAMPLE") {
        return if raw == "cancel" {
            Ok(None)
        } else {
            picker_color(&raw, format).map(Some)
        };
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (ctx, format);
        Err("The color panel requires macOS".into())
    }
    #[cfg(target_os = "macos")]
    {
        let mut command = tokio::process::Command::new("/usr/bin/osascript");
        command
            .args(["-e", "choose color default color {65535, 65535, 65535}"])
            .kill_on_drop(true);
        let result = tokio::select! {
            _ = ctx.cancelled() => return Ok(None),
            result = tokio::time::timeout(Duration::from_secs(150), command.output()) => result,
        }
        .map_err(|_| "The color panel timed out")?
        .map_err(|_| "Could not open the macOS color panel")?;
        if !result.status.success() {
            if String::from_utf8_lossy(&result.stderr).contains("(-128)") {
                return Ok(None);
            }
            return Err("The macOS color panel did not return a color".into());
        }
        picker_color(&String::from_utf8_lossy(&result.stdout), format).map(Some)
    }
}

async fn pick(
    ctx: &ExtensionContext,
    format: String,
    restore: bool,
) -> Result<&'static str, String> {
    ctx.host("host.window.visibility", json!({"visible":false}))
        .await?;
    let result = async {
        let Some(color) = ask_color(ctx, format).await? else {
            return Ok("Color selection cancelled");
        };
        copy(ctx, color).await?;
        Ok("Copied to Clipboard")
    }
    .await;
    if restore {
        ctx.host("host.window.visibility", json!({"visible":true}))
            .await?;
    }
    result
}

async fn copy(ctx: &ExtensionContext, color: Swatch) -> Result<(), String> {
    if sdk::copy(ctx, &color.text()).await?["ok"] != true {
        return Err("Could not copy color".into());
    }
    save(ctx, Action::Copy(color)).await
}

fn valid_color(input: &Value) -> Option<&str> {
    input
        .as_str()
        .map(str::trim)
        .filter(|text| text.len() <= 256 && !text.is_empty() && csscolorparser::parse(text).is_ok())
}

async fn use_selection(ctx: &ExtensionContext, state: &Value) -> CoreResult {
    ctx.host("host.window.visibility", json!({"visible":false}))
        .await?;
    let selected = ctx
        .host("host.selection.read", json!({"kind":"text"}))
        .await
        .unwrap_or(Value::Null);
    let color = valid_color(&selected).or_else(|| valid_color(&selected["text"]));
    let query = color.or_else(|| state["query"].as_str()).unwrap_or("");
    let launch = ctx.host("host.window.launchCommand", json!({
        "commandName":"index",
        "launchContext":{"searchText":query,"filter":state["filter"],"selectionUnavailable":color.is_none()}
    })).await;
    if !matches!(launch, Ok(ref reply) if reply["status"] == "accepted") {
        let _ = ctx
            .host("host.window.visibility", json!({"visible":true}))
            .await;
        return Err("Could not reopen Color Casket".into());
    }
    Ok(sdk::unchanged())
}

struct ColorCasket;

impl Extension for ColorCasket {
    fn id(&self) -> &'static str {
        ID
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index", "picker"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" if command == "picker" => {
                    let format = payload["preferences"]["format"]
                        .as_str()
                        .filter(|value| FORMATS.contains(value))
                        .unwrap_or("HEX");
                    let message = pick(ctx, format.into(), false).await?;
                    let mut result = sdk::no_view(message);
                    result["effects"] = json!([{"kind":"hud","title":message}]);
                    Ok(result)
                }
                "extension:run-command" => {
                    let launch = &payload["launchContext"];
                    let query = launch["searchText"]
                        .as_str()
                        .filter(|value| value.len() <= 256)
                        .unwrap_or("");
                    let filter = launch["filter"]
                        .as_str()
                        .filter(|value| FORMATS.contains(value))
                        .unwrap_or("All");
                    *state = json!({"query":query,"filter":filter});
                    let mut result = view(ctx, state).await?;
                    if launch["selectionUnavailable"] == true {
                        result["effects"] =
                            json!([{"kind":"hud","title":"Selection contains no CSS color"}]);
                    }
                    Ok(result)
                }
                "extension:search-text-changed" => {
                    let query = payload["searchText"]
                        .as_str()
                        .filter(|input| input.len() <= 256)
                        .ok_or("Invalid color query")?;
                    state["query"] = json!(query.trim());
                    view(ctx, state).await
                }
                "extension:invoke-action" => {
                    let (revision, route) = payload["actionId"]
                        .as_str()
                        .and_then(|id| id.split_once(':'))
                        .ok_or("Color action expired")?;
                    if revision.parse::<u64>().ok() != state["revision"].as_u64() {
                        return Err("Color action expired".into());
                    }
                    let route = route.parse::<usize>().map_err(|_| "Color action expired")?;
                    let action: Action = serde_json::from_value(
                        state["routes"]
                            .get(route)
                            .cloned()
                            .ok_or("Color action expired")?,
                    )
                    .map_err(|_| "Color action expired")?;
                    let hud = match action {
                        Action::Copy(color) => {
                            copy(ctx, color).await?;
                            Some("Copied to Clipboard")
                        }
                        Action::Pick(format) => Some(pick(ctx, format, true).await?),
                        Action::Selection => return use_selection(ctx, state).await,
                        Action::Filter => {
                            let value = payload["formValues"]["value"]
                                .as_str()
                                .filter(|value| *value == "All" || FORMATS.contains(value))
                                .ok_or("Invalid color format")?;
                            state["filter"] = json!(value);
                            None
                        }
                        action => {
                            save(ctx, action).await?;
                            None
                        }
                    };
                    let mut result = view(ctx, state).await?;
                    if let Some(title) = hud {
                        result["effects"] = json!([{"kind":"hud","title":title}]);
                    }
                    Ok(result)
                }
                "extension:refresh-session" => view(ctx, state).await,
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(ColorCasket).await
}
