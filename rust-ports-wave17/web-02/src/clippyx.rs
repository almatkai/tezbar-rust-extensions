//! Search in the user's own pictures through the CLIPPyX server that runs on their computer.
use crate::{
    kit::{self, text, After, App, Fault, View},
    pictures,
};
use serde_json::{json, Value};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const USUAL: &str = "http://localhost:23107";
/// The largest picture that is fetched for a preview.
const PICTURE_LIMIT: usize = 40 << 20;
/// What the previews of one answer may take of the 2 MB of a view.
const VIEW_BUDGET: usize = 1_500_000;
/// Later pictures are listed without a preview.
const PATIENCE: Duration = Duration::from_secs(25);

struct Search {
    address: String,
    threshold: f64,
    most: u64,
}

fn server(preferences: &Value) -> Result<String, Fault> {
    let raw = kit::setting(preferences, "serverAddress").unwrap_or(USUAL);
    let plain = |url: &String| !url.contains(['?', '#']);
    let url = web::safe_link(raw).filter(plain).ok_or_else(|| Fault::setup("Address Not Valid", format!("The server address in the settings has to look like {USUAL}.")))?;
    Ok(url.trim_end_matches('/').to_owned())
}

fn settings(preferences: &Value) -> Result<Search, Fault> {
    let threshold = kit::setting(preferences, "threshold").unwrap_or("0.2").replace(',', ".").parse::<f64>().ok();
    let threshold = threshold.filter(|n| (0.0..=1.0).contains(n)).ok_or_else(|| Fault::setup("Threshold Not Valid", "The threshold in the settings of this command has to be a number from 0 to 1."))?;
    let most = kit::setting(preferences, "topK").unwrap_or("5").parse::<u64>().ok();
    let most = most.filter(|n| (1..=99).contains(n)).ok_or_else(|| Fault::setup("Top K Not Valid", "“Top K” in the settings of this command has to be a whole number from 1 to 99."))?;
    Ok(Search { address: server(preferences)?, threshold, most })
}

/// The route of the server for a command. "ebmed_text" is how the server spells it.
fn route(command: &str) -> &'static str {
    match command {
        "text" => "ebmed_text",
        "similar" => "clip_image",
        _ => "clip_text",
    }
}

fn paths(answer: &Value, most: u64) -> Result<Vec<String>, Fault> {
    let rows = answer.as_array().ok_or_else(|| kit::unreadable("CLIPPyX"))?;
    let usable = rows.iter().filter_map(Value::as_str).filter(|path| !path.is_empty() && path.len() <= 4000 && !path.chars().any(char::is_control));
    Ok(usable.take(usize::try_from(most).unwrap_or(99)).map(str::to_owned).collect())
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(path)
}

/// Only files that a picture viewer opens; never a program with a misleading name.
fn is_picture(path: &str) -> bool {
    let ending = file_name(path).rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default();
    ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "ico", "jfif"].contains(&ending.as_str())
}

/// How large previews may be when there are `count` of them.
fn side(count: usize) -> u32 {
    match count {
        0..=6 => 560,
        7..=20 => 340,
        21..=50 => 220,
        _ => 150,
    }
}

/// A file that is really on this computer. The server only names it.
fn local(path: &str) -> Result<&str, Fault> {
    if Path::new(path).is_absolute() && Path::new(path).is_file() {
        return Ok(path);
    }
    Err(Fault::titled("File Not Found", "The picture is not at this place on this computer any more."))
}

struct Clippyx<'a>(&'a str);

impl App for Clippyx<'_> {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "remote", "grid": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["found"] = Value::Null;
        let search = settings(&payload["preferences"])?;
        // A path copied in Explorer comes in quotation marks.
        let query = text(screen, "query").trim().trim_matches('"').to_owned();
        if query.is_empty() {
            return Ok(());
        }
        // The server takes both numbers as text, as its own programs send them.
        let body = json!({"query": query, "threshold": search.threshold.to_string(), "top_k": search.most.to_string()});
        let url = format!("{}/{}", search.address, route(self.0));
        let request = Request::post(url, body).allow_http().timeout(45);
        let reply = request.send().await.map_err(|error| {
            Fault::setup("CLIPPyX Does Not Answer", format!("{error} Start the CLIPPyX server and check its address in the settings: {}", search.address))
        })?;
        let paths = paths(&kit::judge(&reply, "CLIPPyX")?, search.most)?;
        let (side, began) = (side(paths.len()), Instant::now());
        let previews = kit::fan_out(paths.clone(), 4, |path| {
            let url = format!("{}/images/{}", search.address, sdk::encode_component(&path));
            async move {
                if began.elapsed() > PATIENCE {
                    return None;
                }
                let reply = Request::get(url).allow_http().limit(PICTURE_LIMIT).timeout(10).send().await.ok().filter(web::Reply::ok)?;
                kit::blocking(move || pictures::small(&reply.body, side)).await.ok().flatten()
            }
        })
        .await;
        let mut used = 0;
        let found: Vec<Value> = paths
            .iter()
            .zip(previews)
            .map(|(path, preview)| {
                let preview = preview.filter(|preview| used + preview.len() <= VIEW_BUDGET);
                used += preview.as_ref().map_or(0, String::len);
                json!({"path": path, "preview": preview})
            })
            .collect();
        screen["found"] = json!(found);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = kit::refresh(view);
        let mut tiles = vec![];
        for (index, picture) in kit::array(&screen["found"]).iter().enumerate() {
            let path = text(picture, "path");
            let mut actions = vec![];
            if is_picture(path) {
                actions.push(view.action("Open in Local Viewer", "view", path));
            }
            actions.push(view.action(if cfg!(windows) { "Show in Explorer" } else { "Reveal in Finder" }, "reveal", path));
            kit::shortcut(view, &["cmd"], "o");
            actions.push(kit::copy(view, "Copy Image Path", path, "Copied image path"));
            let content = picture["preview"].as_str().map_or(kit::icon("🖼️", ""), |preview| json!(preview));
            tiles.push(kit::tile(&index.to_string(), file_name(path), "", content, actions));
        }
        if tiles.is_empty() {
            let (title, message) = if screen["found"].is_array() {
                ("No Pictures Found", "Try other words, or a lower threshold in the settings of this command.")
            } else if self.0 == "similar" {
                ("Find Similar Pictures", "Type the path or the web address of a picture.")
            } else if self.0 == "text" {
                ("Find Text in Pictures", "Type words that can be read in the picture.")
            } else {
                ("Find Pictures", "Describe what the picture shows.")
            };
            tiles.push(kit::nothing(screen, title, message, &[again]));
        }
        let placeholder = if self.0 == "similar" { "Path or address of a picture..." } else { "Search images using CLIP..." };
        ("CLIPPyX".into(), kit::collection(screen, tiles, kit::also(kit::props(screen, placeholder, false), "columns", 3)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        let path = local(data.as_str().unwrap_or_default())?;
        if verb == "view" {
            ui::checked(sdk::open(ctx, path).await?, "No program could open this picture")?;
        } else {
            ui::checked(ctx.host("host.shell.reveal", json!({"path": path})).await?, "The folder could not be opened")?;
        }
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Clippyx(command), ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_checked() {
        let of = |threshold: &str, most: &str, address: &str| settings(&json!({"threshold": threshold, "topK": most, "serverAddress": address}));
        let search = of("0,35", "99", "http://192.0.2.7:9/").unwrap();
        assert_eq!((search.address.as_str(), search.threshold, search.most), ("http://192.0.2.7:9", 0.35, 99));
        assert_eq!(of("", "", "").unwrap().address, USUAL);
        for (threshold, most, address) in [("2", "5", ""), ("NaN", "5", ""), ("x", "5", ""), ("0.2", "0", ""), ("0.2", "100", ""), ("0.2", "1.5", ""), ("0.2", "5", "localhost:1"), ("0.2", "5", "file:///x"), ("0.2", "5", "http://u:p@a.example"), ("0.2", "5", "http://a.example/?x")] {
            let fault = of(threshold, most, address).err().unwrap();
            assert!(fault.settings, "{fault:?}");
        }
    }

    #[test]
    fn answers_and_names() {
        assert_eq!(paths(&json!(["/a/б.png", 5, "", "a\nb", "C:\\x\\👋.jpg", "/z.png"]), 2).unwrap(), ["/a/б.png", "C:\\x\\👋.jpg"]);
        assert!(paths(&json!({"detail": "x"}), 5).is_err());
        assert_eq!(["/a/б.png", "C:\\x\\👋.jpg", "/a/", ""].map(file_name), ["б.png", "👋.jpg", "a", ""]);
        assert!(is_picture("/a/б.PNG") && !is_picture("/a/b.png.exe") && !is_picture("/a/png") && !is_picture(""));
        assert!(local("relative.png").is_err() && local("/nonexistent/no.png").is_err());
    }
}
