//! Rain Radar: the film of the German weather service.
//!
//! The app loads pictures of at most 2 MB and shows only the first one of a GIF; this film has
//! about 6 MB. So the film is taken apart here, and the view shows one picture after the other.
use crate::kit::{self, After, App, Fault, Page, View};
use base64::Engine;
use image::{codecs::gif::GifDecoder, AnimationDecoder, ImageFormat, Limits};
use serde_json::{json, Value};
use std::{io::Cursor, sync::{Arc, Mutex}, time::{SystemTime, UNIX_EPOCH}};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const FILM: &str = "https://www.dwd.de/DWD/wetter/radar/radfilm_brd_akt.gif";
const SITE: &str = "https://www.dwd.de/DE/leistungen/radarbild_film/radarbild_film.html";
const LARGEST: usize = 24 * 1024 * 1024;
const MOST: usize = 60;
const SIDE: u32 = 1600;
/// A picture as text must leave room for the rest of the view, which may have 2 MB.
const HEAVY: usize = 1_800_000;
/// A new film appears every quarter of an hour.
const QUARTER: u64 = 900;
const TEMPO: u64 = 1000;

/// The pictures as data addresses, and the quarter of an hour they are from.
type Film = (u64, Arc<Vec<String>>);

fn film() -> std::sync::MutexGuard<'static, Option<Film>> {
    static FILM: Mutex<Option<Film>> = Mutex::new(None);
    FILM.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn quarter() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs()) / QUARTER
}

fn pictures(gif: &[u8]) -> Result<Vec<String>, Fault> {
    let unreadable = || Fault::titled("Unreadable Film", "The weather service sent something that is not a radar film. Try again later.");
    let mut decoder = GifDecoder::new(Cursor::new(gif)).map_err(|_| unreadable())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(SIDE);
    limits.max_image_height = Some(SIDE);
    limits.max_alloc = Some(64 * 1024 * 1024);
    image::ImageDecoder::set_limits(&mut decoder, limits).map_err(|_| unreadable())?;
    let mut found = vec![];
    // A film that was cut off still shows its beginning.
    for frame in decoder.into_frames().take(MOST).map_while(Result::ok) {
        let mut png = Cursor::new(vec![]);
        frame.into_buffer().write_to(&mut png, ImageFormat::Png).map_err(|_| unreadable())?;
        let data = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png.into_inner()));
        if data.len() < HEAVY {
            found.push(data);
        }
    }
    if found.is_empty() { Err(unreadable()) } else { Ok(found) }
}

async fn fetch(now: u64) -> Result<usize, Fault> {
    let url = kit::address(FILM, &[("cache", &now.to_string())]);
    let reply = kit::read(|| Request::get(&url).limit(LARGEST).timeout(30).follow()).await?;
    if !reply.ok() {
        kit::judge(reply, "The weather service")?;
        return Ok(0);
    }
    let found = tokio::task::spawn_blocking(move || pictures(&reply.body)).await.map_err(|_| "Reading the film was interrupted")??;
    let count = found.len();
    *film() = Some((now, Arc::new(found)));
    Ok(count)
}

struct Radar;

impl App for Radar {
    fn home(&self, _payload: &Value) -> Value {
        json!({"at": 0, "playing": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let polling = screen["polling"] == true;
        if polling && screen["playing"] != true {
            return Ok(());
        }
        let now = quarter();
        let known = film().as_ref().map(|(from, all)| (*from, all.len()));
        // While the film runs, a newer one is fetched only when it starts again.
        let last = known.is_none_or(|(_, count)| screen["at"].as_u64().is_none_or(|at| at + 1 >= count as u64));
        let old = known.is_none_or(|(from, _)| from != now) || screen["forced"] == true;
        if old && (!polling || last) {
            match fetch(now).await {
                Ok(_) => {}
                // The film that is running is better than none.
                Err(_) if polling && known.is_some() => {
                    if let Some((from, _)) = film().as_mut() {
                        *from = now;
                    }
                }
                Err(fault) => return Err(fault),
            }
        }
        let next = if polling && !last { screen["at"].as_u64().unwrap_or(0) + 1 } else { 0 };
        screen["at"] = json!(next);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let all = film().as_ref().map(|(_, all)| all.clone()).unwrap_or_default();
        let count = all.len();
        let at = screen["at"].as_u64().and_then(|at| usize::try_from(at).ok()).unwrap_or(0).min(count.saturating_sub(1));
        let playing = screen["playing"] == true;
        let picture = all.get(at).map(String::as_str).unwrap_or_default();
        let mut actions = vec![view.action(if playing { "Pause" } else { "Play" }, "toggle", Value::Null)];
        if count > 1 {
            actions.push(view.action("Next Picture", "show", (at + 1) % count));
            actions.push(view.action("Previous Picture", "show", (at + count - 1) % count));
            actions.push(view.action("Latest Picture", "show", count - 1));
        }
        actions.push(view.action("Open Radar Page in Browser", "open", SITE));
        actions.push(kit::refresh(view));
        let markdown = format!("![Rain radar]({picture})\n\nPicture {} of {count} · Source: Deutscher Wetterdienst", at + 1);
        let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
        Page { poll: (playing && count > 1).then_some(TEMPO), ..Page::new("Rain Radar", root) }
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "toggle" => screen["playing"] = json!(screen["playing"] != true),
            "show" => {
                screen["at"] = data;
                screen["playing"] = json!(false);
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Radar, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::gif::GifEncoder, Frame, Rgba, RgbaImage};

    fn gif(count: u8) -> Vec<u8> {
        let mut bytes = vec![];
        let frames = (0..count).map(|shade| Frame::new(RgbaImage::from_pixel(8, 6, Rgba([shade.wrapping_mul(40), 0, 0, 255]))));
        GifEncoder::new(&mut bytes).encode_frames(frames).unwrap();
        bytes
    }

    #[test]
    fn a_film_becomes_pictures() {
        let film = gif(3);
        let found = pictures(&film).unwrap();
        assert!(found.len() == 3 && found[0] != found[1] && found[0].starts_with("data:image/png;base64,iVBOR"));
        assert!(!pictures(&film[..film.len() - 40]).unwrap().is_empty());
        assert_eq!(pictures(&gif(70)).unwrap().len(), MOST);
        for bad in [&b""[..], b"GIF89a", b"<html>", &film[..14]] {
            assert!(pictures(bad).is_err());
        }
        // Too large to be a radar picture.
        let mut wide = film.clone();
        wide[6..10].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
        assert!(pictures(&wide).is_err());
    }
}
