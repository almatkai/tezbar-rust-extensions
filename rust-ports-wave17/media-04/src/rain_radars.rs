//! Rain radar pictures of cities in the United States and New Zealand.
//!
//! The app draws only the first picture of an animation, which is the oldest one. So the tiles
//! show the newest picture, and the animation opens in the browser.
use crate::{
    files,
    kit::{self, text, After, App, Fault, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

enum Radar {
    /// A station or region of the US National Weather Service.
    Weather(&'static str),
    /// A map of Weather Underground. It exists only as an animation.
    Underground(&'static str),
    /// A city on MetService in New Zealand; always one picture.
    MetService(&'static str),
}
use Radar::{MetService, Underground, Weather};

const RADARS: [(&str, Radar); 24] = [
    ("Alaska", Weather("ALASKA")),
    ("All USA", Weather("CONUS")),
    ("Auckland", MetService("Auckland")),
    ("Austin San Antonio", Weather("KEWX")),
    ("Bakersfield", Underground("bfl")),
    ("Boston", Weather("KBOX")),
    ("Charlotte", Underground("clt")),
    ("Charleston", Weather("KCLX")),
    ("Chicago", Weather("KLOT")),
    ("Cleveland", Weather("KCLE")),
    ("Dallas", Weather("KFWS")),
    ("Dayton", Underground("day")),
    ("Denver", Underground("den")),
    ("Detroit", Weather("KDTX")),
    ("Hawaii", Weather("HAWAII")),
    ("Las Vegas", Weather("KESX")),
    ("Miami", Weather("KAMX")),
    ("New York", Weather("KOKX")),
    ("Philadelphia", Weather("KDIX")),
    ("Sacramento", Weather("KDAX")),
    ("San Diego", Weather("KNKX")),
    ("San Francisco", Weather("KMUX")),
    ("Seattle", Weather("KATX")),
    ("Wellington", MetService("Wellington")),
];

/// The radars change every few minutes. This part of the address keeps an older picture from
/// being shown again.
fn stamp() -> i64 {
    chrono::Utc::now().timestamp() / 600 * 600
}

impl Radar {
    /// The page or animation for the browser.
    fn full(&self, stamp: i64) -> String {
        match self {
            Weather(station) => format!("https://radar.weather.gov/ridge/standard/{station}_loop.gif?{stamp}"),
            Underground(place) => format!("https://s.w-x.co/staticmaps/wu/wxtype/county_loc/{place}/animate.png?{stamp}"),
            MetService(city) => format!("https://www.metservice.com/publicData/rainRadar/image/{city}/300K/?{stamp}"),
        }
    }

    /// One picture for the app; the newest one where the service offers it by itself.
    fn still(&self, stamp: i64) -> String {
        match self {
            Weather(station) => format!("https://radar.weather.gov/ridge/standard/{station}_0.gif?{stamp}"),
            _ => self.full(stamp),
        }
    }
}

struct Radars;

impl App for Radars {
    fn home(&self) -> Value {
        json!({"grid": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["grid"] != true {
            return Ok(());
        }
        let stamp = stamp();
        kit::set(screen, "stamp", stamp);
        let animated: Vec<(&str, String)> = RADARS.iter().filter(|(_, radar)| matches!(radar, Underground(_))).map(|(name, radar)| (*name, radar.full(stamp))).collect();
        let newest = kit::fan_out(animated, 4, |(name, url)| async move {
            let reply = Request::get(url).timeout(10).send().await.ok().filter(|reply| reply.ok())?;
            let picture = kit::blocking(move || Ok(files::last_frame(&reply.body, 800))).await.ok()??;
            Some((name.to_owned(), json!(picture)))
        });
        let newest: serde_json::Map<_, _> = newest.await.into_iter().flatten().collect();
        kit::set(screen, "newest", newest);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["grid"] != true {
            let name = text(screen, "name");
            let open = view.action("Open in Browser", "open", text(screen, "url"));
            let markdown = format!("# {name}\n\n![{name}]({})", text(screen, "image"));
            return (name.to_owned(), kit::detail(&markdown, vec![], vec![open]));
        }
        let stamp = screen["stamp"].as_i64().unwrap_or_else(stamp);
        let again = kit::refresh(view);
        let tiles = RADARS.iter().map(|(name, radar)| {
            let url = radar.full(stamp);
            let image = screen["newest"][name].as_str().map_or_else(|| radar.still(stamp), str::to_owned);
            let enlarge = view.action("Enlarge Radar View", "push", json!({"name": name, "image": image, "url": url}));
            let open = view.action("Open in Browser", "open", url);
            kit::tile(name, name, "", &image, "🌧", vec![enlarge, open, again.clone()])
        });
        let section = ui::node("Grid.Section", json!({"title": "Available Radars"}), tiles.collect());
        let empty = ui::empty("Grid.EmptyView", "No Radars Found", "No radar matches this name.", &[]);
        ("Rain Radars".into(), ui::node("Grid", json!({"columns": 3, "searchBarPlaceholder": "Search radars"}), vec![section, empty]))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Radars, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_radar_has_its_own_address() {
        let mut addresses: Vec<String> = RADARS.iter().map(|(_, radar)| radar.full(600)).collect();
        addresses.sort();
        addresses.dedup();
        assert_eq!(addresses.len(), RADARS.len());
        assert!(addresses.iter().all(|url| url.starts_with("https://") && url.ends_with("?600")));
        assert_eq!(Weather("KBOX").still(600), "https://radar.weather.gov/ridge/standard/KBOX_0.gif?600");
        assert_eq!(stamp() % 600, 0);
    }
}
