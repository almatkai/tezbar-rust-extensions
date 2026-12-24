use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const MODES: [(&str, &str); 4] = [
    ("d", "Driving"),
    ("w", "Walking"),
    ("r", "Transit"),
    ("c", "Cycling"),
];
const ORIGINS: [(&str, &str); 3] = [
    ("home", "Home"),
    ("current", "Current Location"),
    ("custom", "Custom Address"),
];

fn field<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

fn choice<'a>(selected: &'a str, options: &[(&str, &str)], fallback: &'a str) -> &'a str {
    if options.iter().any(|(id, _)| *id == selected) {
        selected
    } else {
        fallback
    }
}

fn maps_url(is_mac: bool, params: &[(&str, &str)]) -> Result<String, String> {
    let base = if is_mac {
        "maps://"
    } else {
        "https://maps.apple.com/"
    };
    let query = params
        .iter()
        .map(|(name, value)| format!("{name}={}", sdk::encode_component(value.trim())))
        .collect::<Vec<_>>()
        .join("&");
    if query.len() > 16_384 {
        return Err("Address or search text is too long".into());
    }
    Ok(format!("{base}?{query}"))
}

fn route(is_mac: bool, origin: &str, destination: &str, mode: &str) -> Result<String, String> {
    if destination.trim().is_empty() {
        return Err("Enter a destination".into());
    }
    maps_url(
        is_mac,
        &[("saddr", origin), ("daddr", destination), ("dirflg", mode)],
    )
}

fn address(value: &str, message: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(message.into());
    }
    Ok(trimmed.to_owned())
}

fn dropdown(
    id: &str,
    title: &str,
    selected: &str,
    options: &[(&str, &str)],
    callback: Option<&str>,
) -> Value {
    let mut props = json!({"id":id,"title":title,"defaultValue":selected});
    if let Some(callback) = callback {
        props["actionId"] = json!(callback);
    }
    let items: Vec<Value> = options.iter().map(|(value, title)| {
        json!({"type":"Form.Dropdown.Item","props":{"value":value,"title":title}})
    }).collect();
    json!({"type":"Form.Dropdown","props":props,"children":items})
}

fn directions_form(origin: &str, mode: &str) -> Value {
    let mut fields = vec![
        json!({"type":"Form.TextField","props":{
            "id":"destination","title":"Destination","placeholder":"Name or Address","required":true
        }}),
        dropdown(
            "origin",
            "Starting from",
            origin,
            &ORIGINS,
            Some("change-origin"),
        ),
    ];
    if origin == "custom" {
        fields.push(json!({"type":"Form.TextField","props":{
            "id":"originAddress","title":"Origin Address","placeholder":"Name or Address","required":true
        }}));
    }
    fields.push(dropdown(
        "transport-type",
        "Transport Type",
        mode,
        &MODES,
        None,
    ));
    sdk::view(
        "Directions To",
        json!({"type":"Form","props":{},"children":fields}),
        vec![
            json!({"id":"open-directions","title":"Open in Apple Maps","kind":"submit-form"}),
            json!({"id":"copy-directions","title":"Copy Directions URL","kind":"submit-form"}),
        ],
    )
}

async fn apply(ctx: &ExtensionContext, url: &str, copy: bool) -> Result<(), String> {
    let reply = if copy {
        sdk::copy(ctx, url).await?
    } else {
        sdk::open(ctx, url).await?
    };
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the Apple Maps action".into());
    }
    Ok(())
}

struct AppleMaps;

impl Extension for AppleMaps {
    fn id(&self) -> &'static str {
        "com.tezbar.native.apple-maps-search"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["directionsHome", "directionsTo", "searchMaps"]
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
            let preferences = &payload["preferences"];
            let mode = choice(field(preferences, "preferredMode"), &MODES, "r");
            let home = || {
                address(
                    field(preferences, "homeAddress"),
                    "Set a home address in extension settings",
                )
            };
            let is_mac = cfg!(target_os = "macos");
            match (command, operation) {
                ("directionsHome", "extension:run-command") => {
                    let url = route(is_mac, "", &home()?, mode)?;
                    apply(ctx, &url, false).await?;
                    Ok(sdk::no_view(""))
                }
                ("searchMaps", "extension:run-command") => {
                    let query = [
                        field(&payload["argumentValues"], "query"),
                        field(payload, "fallbackText"),
                        field(payload, "searchText"),
                    ]
                    .into_iter()
                    .find(|value| !value.trim().is_empty())
                    .ok_or("Enter a place or category")?;
                    let url = maps_url(is_mac, &[("q", query)])?;
                    apply(ctx, &url, false).await?;
                    Ok(sdk::no_view(""))
                }
                ("directionsTo", "extension:run-command") => {
                    let origin = if home().is_ok() { "home" } else { "current" };
                    state["origin"] = json!(origin);
                    Ok(directions_form(origin, mode))
                }
                ("directionsTo", "extension:invoke-action") => {
                    let values = &payload["formValues"];
                    let previous_origin = choice(field(state, "origin"), &ORIGINS, "current");
                    let action = field(payload, "actionId");
                    if action == "change-origin" {
                        let origin = choice(field(values, "value"), &ORIGINS, previous_origin);
                        let view = directions_form(origin, mode);
                        state["origin"] = json!(origin);
                        return Ok(view);
                    }
                    if !matches!(action, "open-directions" | "copy-directions") {
                        return Err("Unknown Apple Maps action".into());
                    }
                    let origin = match choice(field(values, "origin"), &ORIGINS, previous_origin) {
                        "home" => home()?,
                        "custom" => address(
                            field(values, "originAddress"),
                            "Enter a custom starting address",
                        )?,
                        _ => String::new(),
                    };
                    let transport = choice(field(values, "transport-type"), &MODES, mode);
                    let url = route(is_mac, &origin, field(values, "destination"), transport)?;
                    apply(ctx, &url, action == "copy-directions").await?;
                    Ok(sdk::unchanged())
                }
                (_, "extension:refresh-session" | "extension:dispose-session") => {
                    Ok(sdk::unchanged())
                }
                _ => Err("Unsupported Apple Maps operation".into()),
            }
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(AppleMaps).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_escape_reserved_query_characters_and_keep_mode() {
        assert_eq!(
            route(false, "A+B", " Café & Restaurant #1 ", "w").unwrap(),
            "https://maps.apple.com/?saddr=A%2BB&daddr=Caf%C3%A9%20%26%20Restaurant%20%231&dirflg=w"
        );
        assert_eq!(
            route(true, "", "Park", "c").unwrap(),
            "maps://?saddr=&daddr=Park&dirflg=c"
        );
        assert!(route(false, "", " ", "r").is_err());
        assert!(maps_url(false, &[("q", &"x".repeat(16385))]).is_err());
    }

    #[test]
    fn custom_origin_has_its_own_address_field() {
        let custom = directions_form("custom", "w");
        let rows = custom["root"]["children"].as_array().unwrap();
        assert_eq!(rows[2]["props"]["id"], "originAddress");
        assert_eq!(rows[3]["props"]["defaultValue"], "w");
        assert_eq!(
            directions_form("current", "r")["root"]["children"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }
}
