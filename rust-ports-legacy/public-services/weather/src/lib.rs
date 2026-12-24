use chrono::{NaiveDate, NaiveTime};
use public_service_support::{node, open_settings, setting, settings_action, Http};
use reqwest::Url;
use serde_json::{json, Value};
use tezbar_extension_sdk::{view, BoxFuture, CoreResult, Extension, ExtensionContext};

struct Weather(Http);

impl Extension for Weather {
    fn id(&self) -> &'static str {
        "com.tezbar.native.weather"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index", "menubar"]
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
            let menu = command == "menubar";
            match operation {
                "extension:run-command"
                | "extension:refresh-session"
                | "extension:search-text-changed" => {
                    if !menu
                        && matches!(
                            operation,
                            "extension:run-command" | "extension:search-text-changed"
                        )
                    {
                        state["query"] = json!(payload["searchText"].as_str().unwrap_or("").trim());
                    }
                    let location = state["query"]
                        .as_str()
                        .filter(|q| !q.is_empty())
                        .unwrap_or_else(|| setting(payload, "defaultquery", "").trim());
                    let result = self
                        .fetch(ctx, location, setting(payload, "language", ""))
                        .await;
                    match result {
                        Ok(report) => state["report"] = report,
                        Err(error) => {
                            state["report"] = Value::Null;
                            return Ok(render(menu, payload, &Value::Null, None, Some(&error)));
                        }
                    }
                    let day = payload["launchContext"]["date"].as_str().and_then(|date| {
                        state["report"]["weather"]
                            .as_array()?
                            .iter()
                            .take(7)
                            .position(|day| day["date"] == date)
                    });
                    Ok(render(
                        menu,
                        payload,
                        &state["report"],
                        if menu { None } else { day },
                        None,
                    ))
                }
                "extension:invoke-action" => {
                    let action = payload["actionId"].as_str().unwrap_or_default();
                    match action {
                        "settings" => open_settings(ctx).await,
                        "provider" => {
                            ctx.host("host.shell.open", json!({"target":"https://wttr.in/"}))
                                .await?;
                            Ok(tezbar_extension_sdk::unchanged())
                        }
                        "forecast" if menu => {
                            ctx.host("host.window.launchCommand", json!({"commandName":"index"}))
                                .await?;
                            Ok(tezbar_extension_sdk::unchanged())
                        }
                        _ if menu && action.starts_with("day:") => {
                            let day = action[4..]
                                .parse::<usize>()
                                .ok()
                                .filter(|index| *index < 7)
                                .ok_or("Invalid forecast day")?;
                            let date = field(&state["report"]["weather"][day], "date");
                            NaiveDate::parse_from_str(date, "%Y-%m-%d")
                                .map_err(|_| "Forecast day is unavailable")?;
                            ctx.host(
                                "host.window.launchCommand",
                                json!({"commandName":"index","launchContext":{"date":date}}),
                            )
                            .await?;
                            Ok(tezbar_extension_sdk::unchanged())
                        }
                        "back" if !menu => Ok(render(false, payload, &state["report"], None, None)),
                        _ if !menu => {
                            let days = state["report"]["weather"]
                                .as_array()
                                .ok_or("Weather data is unavailable")?;
                            let day = action
                                .strip_prefix("day:")
                                .and_then(|id| id.parse::<usize>().ok())
                                .filter(|&id| id < days.len().min(7))
                                .ok_or("Weather action is unavailable")?;
                            Ok(render(false, payload, &state["report"], Some(day), None))
                        }
                        _ => Ok(tezbar_extension_sdk::unchanged()),
                    }
                }
                _ => Ok(tezbar_extension_sdk::unchanged()),
            }
        })
    }
}

impl Weather {
    async fn fetch(
        &self,
        ctx: &ExtensionContext,
        location: &str,
        language: &str,
    ) -> Result<Value, String> {
        if location.len() > 160
            || location.chars().any(char::is_control)
            || matches!(location, "." | "..")
            || location.contains(['/', '\\', '?', '#', '%'])
        {
            return Err("Enter a city, postcode, or coordinates.".into());
        }
        let mut url = Url::parse("https://wttr.in/").expect("constant service URL");
        if !location.is_empty() {
            url.path_segments_mut()
                .expect("HTTPS path")
                .pop_if_empty()
                .push(location);
        }
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("format", "j1");
            if matches!(language, "de" | "fr" | "en") {
                query.append_pair("lang", language);
            }
        }
        let value = self.0.get(ctx, url, None).await?;
        let report = value.get("data").unwrap_or(&value);
        let current = &report["current_condition"][0];
        if current["temp_C"]
            .as_str()
            .and_then(|n| n.parse::<i16>().ok())
            .is_none()
            || report["weather"].as_array().is_none_or(Vec::is_empty)
        {
            return Err("Weather service returned an incomplete forecast.".into());
        }
        Ok(report.clone())
    }
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key]
        .as_str()
        .filter(|s| s.len() <= 160 && !s.chars().any(char::is_control))
        .unwrap_or("—")
}

fn description(value: &Value, language: &str) -> String {
    if matches!(language, "de" | "fr" | "en") {
        let localized = field(&value[format!("lang_{language}")][0], "value");
        if localized != "—" {
            return localized.into();
        }
    }
    field(&value["weatherDesc"][0], "value").into()
}

fn item(menu: bool, title: &str, subtitle: &str, action: Option<&str>) -> Value {
    let mut props = json!({"title":title,"subtitle":subtitle});
    if let Some(id) = action {
        if menu {
            props["actionId"] = json!(id);
        } else {
            props["actionIds"] = json!([id]);
        }
    }
    node(
        if menu {
            "MenuBarExtra.Item"
        } else {
            "List.Item"
        },
        props,
        vec![],
    )
}

fn render(
    menu: bool,
    preferences: &Value,
    report: &Value,
    day: Option<usize>,
    error: Option<&str>,
) -> Value {
    let imperial = setting(preferences, "unitsystem", "metric") == "imperial";
    let language = setting(preferences, "language", "");
    let suffix = if imperial { "°F" } else { "°C" };
    let current = &report["current_condition"][0];
    let area = &report["nearest_area"][0];
    let location = [
        field(&area["areaName"][0], "value"),
        field(&area["region"][0], "value"),
        field(&area["country"][0], "value"),
    ]
    .into_iter()
    .filter(|name| *name != "—")
    .collect::<Vec<_>>()
    .join(", ");
    let mut actions = vec![
        settings_action(),
        json!({"id":"provider","title":"Open wttr.in","kind":"action"}),
    ];
    let mut rows = Vec::new();
    if menu {
        actions.push(json!({"id":"forecast","title":"Show Weather","kind":"action"}));
    }
    let temp = format!(
        "{}{suffix}",
        field(current, if imperial { "temp_F" } else { "temp_C" })
    );
    let feels = format!(
        "{}{suffix}",
        field(current, if imperial { "FeelsLikeF" } else { "FeelsLikeC" })
    );
    if let Some(error) = error {
        rows.push(item(menu, error, "", None));
    } else if let Some(day) = day {
        let forecast = &report["weather"][day];
        actions.push(json!({"id":"back","title":"Back to Forecast","kind":"pop"}));
        rows.push(item(
            menu,
            "Back to Forecast",
            field(forecast, "date"),
            Some("back"),
        ));
        if let Some(hours) = forecast["hourly"].as_array() {
            for hour in hours.iter().take(24) {
                let clock = field(hour, "time")
                    .parse::<u32>()
                    .ok()
                    .and_then(|time| NaiveTime::from_hms_opt(time / 100, time % 100, 0))
                    .map(|time| {
                        time.format(if setting(preferences, "clockformat", "12h") == "12h" {
                            "%-I:%M %p"
                        } else {
                            "%H:%M"
                        })
                        .to_string()
                    })
                    .unwrap_or_else(|| "—".into());
                let temperature = field(hour, if imperial { "tempF" } else { "tempC" });
                rows.push(item(
                    menu,
                    &clock,
                    &format!("{temperature}{suffix} · {}", description(hour, language)),
                    None,
                ));
            }
        }
    } else {
        rows.push(item(
            menu,
            if location.is_empty() {
                "Current conditions"
            } else {
                &location
            },
            &format!("{temp} · {}", description(current, language)),
            None,
        ));
        rows.push(item(menu, "Feels like", &feels, None));
        rows.push(item(
            menu,
            "Humidity",
            &format!("{}%", field(current, "humidity")),
            None,
        ));
        rows.push(item(
            menu,
            "Wind",
            &format!(
                "{} {} {}",
                field(current, "winddir16Point"),
                field(
                    current,
                    if imperial {
                        "windspeedMiles"
                    } else {
                        "windspeedKmph"
                    }
                ),
                if imperial { "mph" } else { "km/h" }
            ),
            None,
        ));
        if let Some(days) = report["weather"].as_array() {
            for (index, forecast) in days.iter().take(7).enumerate() {
                let date = field(forecast, "date");
                let title = NaiveDate::parse_from_str(date, "%Y-%m-%d")
                    .map(|d| d.format("%A, %b %-d").to_string())
                    .unwrap_or_else(|_| date.into());
                let minimum = field(forecast, if imperial { "mintempF" } else { "mintempC" });
                let maximum = field(forecast, if imperial { "maxtempF" } else { "maxtempC" });
                let id = format!("day:{index}");
                actions.push(json!({"id":id,"title":"Show Hourly Forecast","kind": if menu { "action" } else { "push" }}));
                rows.push(item(
                    menu,
                    &title,
                    &format!("{minimum}{suffix} to {maximum}{suffix}"),
                    Some(&id),
                ));
            }
        }
    }

    rows.push(item(menu, "Open wttr.in", "", Some("provider")));
    rows.push(item(
        menu,
        "Open Extension Preferences",
        "",
        Some("settings"),
    ));
    if menu {
        let show_text = preferences["preferences"]["showmenutext"]
            .as_bool()
            .unwrap_or(true);
        let show_icon = preferences["preferences"]["showmenuicon"]
            .as_bool()
            .unwrap_or(true);
        let status = if error.is_some() {
            "Weather unavailable"
        } else if setting(preferences, "menutemperature", "actual") == "feelslike" {
            &feels
        } else {
            &temp
        };
        let mut props = json!({"title": if show_text { status } else { "" }});
        if show_icon || !show_text {
            props["icon"] = json!({"source":"Icon.Cloud"});
        }
        let mut result = view(
            "Weather Menu Bar",
            node("MenuBarExtra", props, rows),
            actions,
        );
        result["refreshMs"] = json!(1_800_000);
        result
    } else {
        let mut props = json!({
            "filtering":false,
            "searchBarPlaceholder":"Search weather by location",
            "hasSearchTextChangeHandler":true,
            "__hasServerSearch":true
        });
        if day.is_some() {
            props["backActionId"] = json!("back");
        }
        view("Show Weather", node("List", props, rows), actions)
    }
}

pub async fn run(http: Http) -> Result<(), String> {
    tezbar_visible_replies::serve(Weather(http))
        .await
        .map_err(|_| "Weather protocol stopped".into())
}
