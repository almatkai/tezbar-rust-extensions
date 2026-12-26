//! The sounds of moodist.mvze.net and their copies on this computer. The sounds belong to their
//! authors and are not part of this extension; each is loaded from the site when it is first played.
use std::{io::Write, path::PathBuf, sync::Arc};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::Request;
use tokio::{sync::Semaphore, task::JoinSet};

pub const SITE: &str = "https://moodist.mvze.net";
/// The largest sound has about 4 MB.
const MOST_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub struct Sound {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
}

pub struct Category {
    pub id: &'static str,
    pub title: &'static str,
    pub sounds: &'static [Sound],
}

const fn s(id: &'static str, label: &'static str, icon: &'static str) -> Sound {
    Sound { id, label, icon }
}

pub static CATEGORIES: [Category; 9] = [
    Category {
        id: "nature",
        title: "Nature",
        sounds: &[
            s("river", "River", "🏞️"),
            s("waves", "Waves", "🌊"),
            s("campfire", "Campfire", "🔥"),
            s("wind", "Wind", "💨"),
            s("howling-wind", "Howling Wind", "🌬️"),
            s("wind-in-trees", "Wind in Trees", "🌳"),
            s("waterfall", "Waterfall", "💦"),
            s("walk-in-snow", "Walk in Snow", "❄️"),
            s("walk-on-leaves", "Walk on Leaves", "🍂"),
            s("walk-on-gravel", "Walk on Gravel", "🥾"),
            s("droplets", "Droplets", "💧"),
            s("jungle", "Jungle", "🌴"),
        ],
    },
    Category {
        id: "rain",
        title: "Rain",
        sounds: &[
            s("light-rain", "Light Rain", "🌦️"),
            s("heavy-rain", "Heavy Rain", "🌧️"),
            s("thunder", "Thunder", "⛈️"),
            s("rain-on-window", "Rain on Window", "🪟"),
            s("rain-on-car-roof", "Rain on Car Roof", "🚗"),
            s("rain-on-umbrella", "Rain on Umbrella", "☔"),
            s("rain-on-tent", "Rain on Tent", "⛺"),
            s("rain-on-leaves", "Rain on Leaves", "🌿"),
        ],
    },
    Category {
        id: "animals",
        title: "Animals",
        sounds: &[
            s("birds", "Birds", "🐦"),
            s("seagulls", "Seagulls", "🕊️"),
            s("crickets", "Crickets", "🦗"),
            s("wolf", "Wolf", "🐺"),
            s("owl", "Owl", "🦉"),
            s("frog", "Frog", "🐸"),
            s("dog-barking", "Dog Barking", "🐕"),
            s("horse-gallop", "Horse Gallop", "🐎"),
            s("cat-purring", "Cat Purring", "🐈"),
            s("crows", "Crows", "🪶"),
            s("whale", "Whale", "🐋"),
            s("beehive", "Beehive", "🐝"),
            s("woodpecker", "Woodpecker", "🪵"),
            s("chickens", "Chickens", "🐔"),
            s("cows", "Cows", "🐄"),
            s("sheep", "Sheep", "🐑"),
        ],
    },
    Category {
        id: "urban",
        title: "Urban",
        sounds: &[
            s("highway", "Highway", "🛣️"),
            s("road", "Road", "🚙"),
            s("ambulance-siren", "Ambulance Siren", "🚑"),
            s("busy-street", "Busy Street", "🚦"),
            s("crowd", "Crowd", "👥"),
            s("traffic", "Traffic", "🚕"),
            s("fireworks", "Fireworks", "🎆"),
        ],
    },
    Category {
        id: "places",
        title: "Places",
        sounds: &[
            s("cafe", "Cafe", "☕"),
            s("airport", "Airport", "🛫"),
            s("church", "Church", "⛪"),
            s("temple", "Temple", "🛕"),
            s("construction-site", "Construction Site", "🏗️"),
            s("underwater", "Underwater", "🤿"),
            s("crowded-bar", "Crowded Bar", "🍻"),
            s("night-village", "Night Village", "🏘️"),
            s("subway-station", "Subway Station", "🚇"),
            s("office", "Office", "🏢"),
            s("supermarket", "Supermarket", "🛒"),
            s("carousel", "Carousel", "🎠"),
            s("laboratory", "Laboratory", "🔬"),
            s("laundry-room", "Laundry Room", "🧺"),
            s("restaurant", "Restaurant", "🍽️"),
            s("library", "Library", "📚"),
        ],
    },
    Category {
        id: "transport",
        title: "Transport",
        sounds: &[
            s("train", "Train", "🚂"),
            s("inside-a-train", "Inside a Train", "🚆"),
            s("airplane", "Airplane", "✈️"),
            s("submarine", "Submarine", "🌀"),
            s("sailboat", "Sailboat", "⛵"),
            s("rowing-boat", "Rowing Boat", "🚣"),
        ],
    },
    Category {
        id: "things",
        title: "Things",
        sounds: &[
            s("keyboard", "Keyboard", "⌨️"),
            s("typewriter", "Typewriter", "📝"),
            s("paper", "Paper", "📄"),
            s("clock", "Clock", "🕰️"),
            s("wind-chimes", "Wind Chimes", "🎐"),
            s("singing-bowl", "Singing Bowl", "🥣"),
            s("ceiling-fan", "Ceiling Fan", "🪭"),
            s("dryer", "Dryer", "♨️"),
            s("slide-projector", "Slide Projector", "📽️"),
            s("boiling-water", "Boiling Water", "🫖"),
            s("bubbles", "Bubbles", "🫧"),
            s("tuning-radio", "Tuning Radio", "📻"),
            s("morse-code", "Morse Code", "📟"),
            s("washing-machine", "Washing Machine", "👕"),
            s("vinyl-effect", "Vinyl Effect", "💿"),
            s("windshield-wipers", "Windshield Wipers", "🚘"),
        ],
    },
    Category {
        id: "noise",
        title: "Noise",
        sounds: &[s("white-noise", "White Noise", "⚪"), s("pink-noise", "Pink Noise", "🩷"), s("brown-noise", "Brown Noise", "🟤")],
    },
    Category {
        id: "binaural",
        title: "Binaural Beats",
        sounds: &[
            s("binaural-delta", "Delta", "😴"),
            s("binaural-theta", "Theta", "🧘"),
            s("binaural-alpha", "Alpha", "😌"),
            s("binaural-beta", "Beta", "🧠"),
            s("binaural-gamma", "Gamma", "⚡"),
        ],
    },
];

pub fn find(id: &str) -> Option<&'static Sound> {
    CATEGORIES.iter().flat_map(|category| category.sounds).find(|sound| sound.id == id)
}

pub fn label(id: &str) -> &str {
    find(id).map_or(id, |sound| sound.label)
}

/// "nature/river.mp3", in the address and on this computer.
fn place(id: &str) -> Option<(&'static str, String)> {
    let category = CATEGORIES.iter().find(|category| category.sounds.iter().any(|sound| sound.id == id))?;
    let kind = if matches!(category.id, "noise" | "binaural") { "wav" } else { "mp3" };
    Some((category.id, format!("{id}.{kind}")))
}

pub fn file(ctx: &ExtensionContext, id: &str) -> PathBuf {
    let (folder, name) = place(id).unwrap_or(("unknown", "unknown".into()));
    ctx.paths.data_dir.join("sounds").join(folder).join(name)
}

pub fn is_here(ctx: &ExtensionContext, id: &str) -> bool {
    file(ctx, id).is_file()
}

/// Whether this is a sound and not, for example, a page of a network that asks for a login.
fn is_sound(bytes: &[u8]) -> bool {
    bytes.starts_with(b"ID3") || bytes.starts_with(b"RIFF") || matches!(bytes, [0xff, second, ..] if second & 0xe0 == 0xe0)
}

async fn fetch(ctx: &ExtensionContext, id: &'static str) -> Result<(), String> {
    if is_here(ctx, id) {
        return Ok(());
    }
    let (folder, name) = place(id).ok_or("This sound is not known")?;
    let label = label(id);
    let reply = Request::get(format!("{SITE}/sounds/{folder}/{name}")).limit(MOST_BYTES).timeout(150).send().await;
    let reply = reply.map_err(|reason| format!("{label} could not be downloaded. {reason}"))?;
    if !reply.ok() {
        return Err(format!("{label} could not be downloaded (HTTP {}). Try again later.", reply.status));
    }
    if !is_sound(&reply.body) {
        return Err(format!("{label} could not be downloaded: the site sent something else. Try again later."));
    }
    let target = file(ctx, id);
    let saved = tokio::task::spawn_blocking(move || {
        let folder = target.parent().ok_or(std::io::ErrorKind::NotFound)?;
        std::fs::create_dir_all(folder)?;
        // Never half a sound under the final name.
        let mut draft = tempfile::NamedTempFile::new_in(folder)?;
        draft.write_all(&reply.body)?;
        draft.persist(&target).map(drop).or_else(|error| if target.is_file() { Ok(()) } else { Err(error.error) })
    });
    let saved: std::io::Result<()> = saved.await.map_err(|_| "The download failed unexpectedly")?;
    saved.map_err(|_| format!("{label} could not be saved on this computer"))
}

/// Loads what is missing, a few files at a time.
pub async fn fetch_all(ctx: &ExtensionContext, ids: &[&'static str]) -> Result<(), String> {
    let (gate, mut all) = (Arc::new(Semaphore::new(6)), JoinSet::new());
    for id in ids.iter().copied() {
        let (ctx, gate) = (ctx.clone(), gate.clone());
        all.spawn(async move {
            let _turn = gate.acquire_owned().await;
            fetch(&ctx, id).await
        });
    }
    let mut result = Ok(());
    while let Some(one) = all.join_next().await {
        // The other downloads go on: they are kept for the next time.
        result = result.and(one.unwrap_or_else(|_| Err("The download failed unexpectedly".into())));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_sound_has_its_own_name() {
        let all: Vec<&Sound> = CATEGORIES.iter().flat_map(|category| category.sounds).collect();
        let ids: HashSet<&str> = all.iter().map(|sound| sound.id).collect();
        let icons: HashSet<&str> = all.iter().map(|sound| sound.icon).collect();
        assert_eq!((all.len(), ids.len(), icons.len()), (89, 89, 89));
        // The app draws an icon of up to four characters.
        assert!(all.iter().all(|sound| sound.icon.chars().count() <= 4 && !sound.icon.is_ascii()));
    }

    #[test]
    fn files_have_the_names_of_the_site() {
        assert_eq!(place("river"), Some(("nature", "river.mp3".into())));
        assert_eq!(place("binaural-beta"), Some(("binaural", "binaural-beta.wav".into())));
        assert_eq!((place("../x"), label("light-rain"), label("x")), (None, "Light Rain", "x"));
    }

    #[test]
    fn a_page_is_not_a_sound() {
        assert!(is_sound(b"ID3\x04") && is_sound(b"RIFF....WAVE") && is_sound(&[0xff, 0xfb, 0x90]));
        assert!(!is_sound(b"<!doctype html>") && !is_sound(b"") && !is_sound(&[0xff, 0x10]));
    }
}
