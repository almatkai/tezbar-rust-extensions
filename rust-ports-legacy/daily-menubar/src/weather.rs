use crate::{
    effect, flag, native, setting, settings, shell_open, text,
    tray::{wait, Menu, Tray, Writer},
    REFRESH, RUN,
};
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::Notify;

const KEY: &str = "menubar-weather";
const STORE: &str = "weather-cache";
const PROVIDER: &str = "https://open-meteo.com/en";
const CURRENT: &str = "temperature_2m,apparent_temperature,relative_humidity_2m,surface_pressure,wind_speed_10m,wind_direction_10m,weather_code";
const DAILY: &str = "weather_code,temperature_2m_min,temperature_2m_max,sunrise,sunset,uv_index_max,wind_speed_10m_max,wind_direction_10m_dominant,rain_sum";

#[derive(Clone)]
enum Action {
    Copy(String),
    Source,
    Settings,
    Refresh,
    Remove,
}

pub struct Weather {
    tray: Tray<Action>,
}

impl Default for Weather {
    fn default() -> Self {
        Self {
            tray: Tray::new(KEY),
        }
    }
}

impl Extension for Weather {
    fn id(&self) -> &'static str {
        "com.tezbar.native.menubar-weather"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") {
            &[KEY]
        } else {
            &[]
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation == RUN || operation == REFRESH {
                if payload["preferences"].is_object() {
                    *state = payload["preferences"].clone();
                }
                self.start(ctx, state.clone()).await?;
            }
            Ok(sdk::unchanged())
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["key"] != KEY {
                return Err("Unknown Menubar Weather lease".into());
            }
            self.start(ctx, params["data"]["preferences"].clone()).await
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.tray.action(params).await? {
                Action::Copy(value) => {
                    effect(ctx, "host.clipboard.write", json!({"text": value})).await
                }
                Action::Source => shell_open(ctx, PROVIDER).await,
                Action::Settings => settings(ctx).await,
                Action::Refresh => {
                    self.tray.refresh();
                    Ok(json!(true))
                }
                Action::Remove => self.tray.remove(ctx).await,
            }
        })
    }
}

impl Weather {
    async fn start(&self, ctx: &ExtensionContext, prefs: Value) -> CoreResult {
        self.tray
            .start(ctx, prefs.clone(), |writer, wake| {
                update(writer, wake, prefs)
            })
            .await
    }
}

async fn update(writer: Writer<Action>, wake: Arc<Notify>, prefs: Value) {
    let client = Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build();
    let key = json!([
        text(&prefs, "cityName"),
        text(&prefs, "latitude"),
        text(&prefs, "longitude"),
        setting(&prefs, "tempUnits", "celsius"),
        setting(&prefs, "windSpeedUnits", "ms"),
        setting(&prefs, "precipitationUnits", "mm")
    ]);
    let mut cache = sdk::read_store(&writer.ctx, STORE)
        .await
        .unwrap_or(Value::Null);
    if cache["key"] != key {
        cache = Value::Null;
    }
    let mut location = cache["location"].clone();
    let mut report = cache["report"].clone();
    let _ = publish(
        &writer,
        &prefs,
        &location,
        &report,
        Some("Updating weather…"),
    )
    .await;
    loop {
        let result = async {
            let client = client
                .as_ref()
                .map_err(|_| "Weather connection is unavailable")?;
            if !location.is_object() {
                location = coordinates(&prefs).await?;
            }
            let forecast = forecast(client, &prefs, &location).await?;
            let saved = json!({"key": key, "location": location, "report": forecast});
            let _ = sdk::update_store(&writer.ctx, STORE, move |store| {
                *store = saved;
                Ok(())
            })
            .await;
            report = forecast;
            Ok::<_, String>(())
        }
        .await;
        let error = result.as_ref().err().map(String::as_str);
        let published = publish(&writer, &prefs, &location, &report, error)
            .await
            .is_ok();
        wait(&wake, published, if result.is_ok() { 1800 } else { 60 }).await;
    }
}

async fn coordinates(prefs: &Value) -> Result<Value, String> {
    let lat = text(prefs, "latitude").trim();
    let lon = text(prefs, "longitude").trim();
    let address = text(prefs, "cityName").trim();
    if !lat.is_empty() || !lon.is_empty() {
        let lat = lat
            .parse::<f64>()
            .ok()
            .filter(|x| (-90.0..=90.0).contains(x));
        let lon = lon
            .parse::<f64>()
            .ok()
            .filter(|x| (-180.0..=180.0).contains(x));
        return match (lat, lon) {
            (Some(lat), Some(lon)) => {
                Ok(json!({"latitude": lat, "longitude": lon, "city": address}))
            }
            _ => Err("Enter a valid latitude and longitude together".into()),
        };
    }
    if address.is_empty() || address.len() > 300 || address.chars().any(char::is_control) {
        return Err("Enter a weather address in Settings".into());
    }
    native::geocode(address).await
}

async fn forecast(client: &Client, prefs: &Value, location: &Value) -> Result<Value, String> {
    let lat = location["latitude"]
        .as_f64()
        .ok_or("Latitude is unavailable")?;
    let lon = location["longitude"]
        .as_f64()
        .ok_or("Longitude is unavailable")?;
    let url = Url::parse("https://api.open-meteo.com/v1/forecast").unwrap();
    #[cfg(feature = "protocol-fixtures")]
    let url = {
        let _ = url;
        let origin = std::env::var("TEZBAR_WEATHER_FIXTURE_ORIGIN")
            .map_err(|_| "Weather fixture required")?;
        let origin = Url::parse(&origin).map_err(|_| "Invalid weather fixture origin")?;
        if origin.scheme() != "http" || origin.host_str() != Some("127.0.0.1") {
            return Err("Weather fixture must use IPv4 loopback".into());
        }
        origin
            .join("/v1/forecast")
            .map_err(|_| "Invalid weather fixture path")?
    };
    let mut response = client
        .get(url)
        .query(&[
            ("latitude", lat.to_string()),
            ("longitude", lon.to_string()),
            ("current", CURRENT.into()),
            ("hourly", "visibility".into()),
            ("daily", DAILY.into()),
            (
                "temperature_unit",
                setting(prefs, "tempUnits", "celsius").into(),
            ),
            (
                "wind_speed_unit",
                setting(prefs, "windSpeedUnits", "ms").into(),
            ),
            (
                "precipitation_unit",
                setting(prefs, "precipitationUnits", "mm").into(),
            ),
            ("timezone", "auto".into()),
            ("forecast_days", "7".into()),
        ])
        .send()
        .await
        .map_err(|_| "Could not reach Open-Meteo")?;
    if !response.status().is_success() {
        return Err(format!(
            "Open-Meteo returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read Open-Meteo response")?
    {
        if body.len() + chunk.len() > 256 * 1024 {
            return Err("Open-Meteo response is too large".into());
        }
        body.extend(chunk);
    }
    let response: Value =
        serde_json::from_slice(&body).map_err(|_| "Invalid Open-Meteo response")?;
    if !valid(&response) {
        return Err("Incomplete weather data from Open-Meteo".into());
    }
    Ok(json!({"weather": response}))
}

fn valid(value: &Value) -> bool {
    let daily = &value["daily"];
    let Some(days) = daily["time"].as_array() else {
        return false;
    };
    !days.is_empty()
        && days.len() <= 7
        && days.iter().all(|date| {
            date.as_str()
                .is_some_and(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok())
        })
        && DAILY.split(',').all(|key| {
            daily[key]
                .as_array()
                .is_some_and(|series| series.len() == days.len())
        })
        && value["current"]["temperature_2m"].is_number()
        && value["current"]["weather_code"].is_number()
        && value["current"]["time"].is_string()
}

fn condition(code: i64) -> (&'static str, &'static str, &'static str) {
    match code {
        0 => ("Clear sky", "☀", "sun.max"),
        1 => ("Mainly clear", "🌤", "sun.max"),
        2 => ("Partly cloudy", "🌤", "cloud.sun"),
        3 => ("Overcast", "☁", "cloud"),
        45 | 48 => ("Fog", "🌫", "cloud.fog"),
        51 | 53 | 55 => ("Drizzle", "🌧", "cloud.drizzle"),
        56 | 57 | 66 | 67 => ("Freezing precipitation", "🌧", "cloud.sleet"),
        61 | 80 => ("Light rain", "🌧", "cloud.rain"),
        63..=65 | 81 | 82 => ("Rain", "🌧", "cloud.heavyrain"),
        71..=77 | 85 | 86 => ("Snow", "🌨", "cloud.snow"),
        95 => ("Thunderstorm", "⛈", "cloud.bolt"),
        96 | 99 => ("Thunderstorm with hail", "⛈", "cloud.bolt.rain"),
        _ => ("Unknown conditions", "☁", "cloud"),
    }
}

fn number(value: &Value, unit: &str, precision: usize) -> String {
    value
        .as_f64()
        .map(|n| format!("{n:.precision$}{unit}"))
        .unwrap_or_else(|| "—".into())
}

fn direction(value: &Value) -> &'static str {
    const POINTS: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    value
        .as_f64()
        .map(|n| POINTS[((n.rem_euclid(360.0) / 22.5).round() as usize) % 16])
        .unwrap_or("—")
}

fn item(menu: &mut Menu<Action>, title: &str, value: &str) {
    menu.item(&format!("{title} · {value}"), Action::Copy(value.into()));
}

async fn publish(
    writer: &Writer<Action>,
    prefs: &Value,
    location: &Value,
    report: &Value,
    error: Option<&str>,
) -> CoreResult {
    let mut menu = Menu::new();
    let mut title = "Weather".to_string();
    let mut tooltip = "Menubar Weather".to_string();
    let mut icon = Some("resources/extension-icon.png".to_string());
    let weather = &report["weather"];
    if valid(weather) {
        let current = &weather["current"];
        let units = &weather["current_units"];
        let daily = &weather["daily"];
        let (description, glyph, symbol) =
            condition(current["weather_code"].as_i64().unwrap_or(-1));
        tooltip = description.into();
        let temp_unit = if setting(prefs, "tempUnits", "celsius") == "fahrenheit" {
            "°F"
        } else {
            "°C"
        };
        let temperature = number(&current["temperature_2m"], temp_unit, 0);
        let apparent = number(&current["apparent_temperature"], temp_unit, 0);
        title = if text(prefs, "tempType") == "apparent_temperature" && apparent != "—" {
            apparent.clone()
        } else {
            temperature.clone()
        };
        if text(prefs, "iconStyle") == "sf-symbols" {
            icon = Some(format!("resources/weather/{symbol}.png"));
        } else {
            title = format!("{glyph} {title}");
            icon = None;
        }
        let humidity = number(&current["relative_humidity_2m"], "%", 0);
        let pressure = number(&current["surface_pressure"], " hPa", 0);
        let wind = format!(
            "{} {}",
            number(&current["wind_speed_10m"], "", 1),
            text(units, "wind_speed_10m")
        );
        let uvi = number(&daily["uv_index_max"][0], "", 0);
        for (pref, value) in [
            ("menuUVI", format!("UV {uvi}")),
            ("menuPressure", pressure.clone()),
            ("menuHumidity", humidity.clone()),
            ("menuWind", wind.clone()),
        ] {
            if flag(prefs, pref, false) {
                title.push_str(&format!(" | {value}"));
            }
        }
        if let Some(error) = error {
            menu.label(&format!("{error} · Showing saved forecast"));
            tooltip.push_str(" · Saved forecast");
        }
        item(&mut menu, "Conditions", description);
        item(&mut menu, "Temperature", &temperature);
        item(&mut menu, "Feels Like", &apparent);
        item(
            &mut menu,
            "Min / Max",
            &format!(
                "{} / {}",
                number(&daily["temperature_2m_min"][0], temp_unit, 0),
                number(&daily["temperature_2m_max"][0], temp_unit, 0)
            ),
        );
        item(&mut menu, "Humidity", &humidity);
        item(&mut menu, "Pressure", &pressure);
        if let (Some(times), Some(hour)) = (
            weather["hourly"]["time"].as_array(),
            current["time"].as_str().and_then(|time| time.get(..13)),
        ) {
            if let Some(index) = times
                .iter()
                .position(|t| t.as_str().is_some_and(|s| s.starts_with(hour)))
            {
                item(
                    &mut menu,
                    "Visibility",
                    &number(&weather["hourly"]["visibility"][index], " m", 0),
                );
            }
        }
        item(
            &mut menu,
            "Wind",
            &format!("{wind} {}", direction(&current["wind_direction_10m"])),
        );
        if flag(prefs, "showUVI", true) {
            item(&mut menu, "UV Index", &uvi);
        }
        if flag(prefs, "showSun", true) {
            for (key, label) in [("sunrise", "Sunrise"), ("sunset", "Sunset")] {
                let time = daily[key][0]
                    .as_str()
                    .and_then(|s| s.split_once('T'))
                    .map(|(_, time)| time)
                    .unwrap_or("—");
                item(&mut menu, label, time);
            }
        }
        if flag(prefs, "showLocation", true) {
            let mut submenu = Menu::new();
            for (key, label) in [
                ("street", "Street"),
                ("city", "City"),
                ("country", "Country"),
            ] {
                let label_value = text(location, key);
                if !label_value.is_empty() {
                    item(&mut submenu, label, label_value);
                }
            }
            if let (Some(lat), Some(lon)) = (
                location["latitude"].as_f64(),
                location["longitude"].as_f64(),
            ) {
                item(
                    &mut submenu,
                    "Latitude, Longitude",
                    &format!("{lat:.4}, {lon:.4}"),
                );
            }
            menu.submenu("Location", submenu);
        }
        if flag(prefs, "showForecast", true) {
            let mut submenu = Menu::new();
            if let Some(days) = daily["time"].as_array() {
                for (i, day) in days.iter().enumerate() {
                    let date = day.as_str().unwrap_or_default();
                    let (description, _, _) =
                        condition(daily["weather_code"][i].as_i64().unwrap_or(-1));
                    let low = number(&daily["temperature_2m_min"][i], temp_unit, 0);
                    let high = number(&daily["temperature_2m_max"][i], temp_unit, 0);
                    let day_wind = number(&daily["wind_speed_10m_max"][i], "", 1);
                    let rain = number(
                        &daily["rain_sum"][i],
                        text(&weather["daily_units"], "rain_sum"),
                        1,
                    );
                    let name = format!("{date} · {description} · {low} / {high}");
                    let mut detail = Menu::new();
                    item(
                        &mut detail,
                        "Weather",
                        &format!("{description} · {low} / {high}"),
                    );
                    item(
                        &mut detail,
                        "Wind",
                        &format!(
                            "{day_wind} {} {}",
                            text(units, "wind_speed_10m"),
                            direction(&daily["wind_direction_10m_dominant"][i])
                        ),
                    );
                    item(&mut detail, "Rain", &rain);
                    if flag(prefs, "showUVI", true) {
                        item(
                            &mut detail,
                            "UV Index",
                            &number(&daily["uv_index_max"][i], "", 0),
                        );
                    }
                    submenu.submenu(&name, detail);
                }
            }
            menu.submenu("7-day Forecast", submenu);
        }
        item(
            &mut menu,
            "Last Updated (local to forecast)",
            text(current, "time"),
        );
    } else {
        menu.label(error.unwrap_or("Weather data is unavailable"));
    }
    menu.item("Open-Meteo", Action::Source);
    menu.item("Refresh Weather", Action::Refresh);
    menu.item("Settings…", Action::Settings);
    menu.item("Remove Menubar Weather", Action::Remove);
    writer.show(title, tooltip, icon.as_deref(), menu).await
}
