use super::*;

const TITLE: &str = "I Don't Have Spotify";
const DEFAULT_INSTANCE: &str = "https://idonthavespotify.sjdonado.com";
const ADAPTERS: &[(&str, &str, &str)] = &[
    ("toSpotify", "spotify", "Spotify"),
    ("toYouTube", "youTube", "YouTube Music"),
    ("toAppleMusic", "appleMusic", "Apple Music"),
    ("toDeezer", "deezer", "Deezer"),
    ("toSoundCloud", "soundCloud", "SoundCloud"),
    ("toTidal", "tidal", "Tidal"),
    ("toQobuz", "qobuz", "Qobuz"),
    ("toBandcamp", "bandcamp", "Bandcamp"),
    ("toPandora", "pandora", "Pandora"),
];

fn clipboard_music_url(value: &str) -> Option<Url> {
    let url = web::url(value)?;
    let host = url.host_str()?;
    let allowed = matches!(
        host,
        "open.spotify.com"
            | "spotify.link"
            | "spotify.app.link"
            | "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "youtu.be"
            | "music.apple.com"
            | "itunes.apple.com"
            | "deezer.com"
            | "www.deezer.com"
            | "link.deezer.com"
            | "deezer.page.link"
            | "soundcloud.com"
            | "www.soundcloud.com"
            | "m.soundcloud.com"
            | "on.soundcloud.com"
            | "tidal.com"
            | "www.tidal.com"
            | "listen.tidal.com"
            | "www.qobuz.com"
            | "qobuz.com"
            | "play.qobuz.com"
            | "open.qobuz.com"
            | "bandcamp.com"
            | "pandora.com"
            | "www.pandora.com"
            | "pandora.app.link"
    ) || host.ends_with(".bandcamp.com");
    (allowed && url.port().is_none()).then_some(url)
}

fn instance(prefs: &Value) -> Result<Url, String> {
    let configured = text(prefs, "instanceUrl").trim();
    let setup = "Set a self-hosted converter URL in Extension Settings. The public website has no conversion API.";
    if configured.is_empty() {
        return Err(setup.into());
    }
    let url = if !configured.contains("://") {
        format!("https://{configured}")
    } else {
        configured.to_owned()
    };
    let url = web::url(&url)
        .filter(|url| {
            (url.scheme() == "https" || web::is_loopback(url))
                && url.query().is_none()
                && url.fragment().is_none()
        })
        .ok_or("Enter a valid HTTPS or loopback HTTP instance URL in Extension Settings")?;
    if url.host_str() == Some("idonthavespotify.sjdonado.com") {
        return Err(setup.into());
    }
    Ok(url)
}

fn universal_link(site: &Url, value: &str) -> Option<Url> {
    if let Some(url) = web::url(value) {
        return (url.origin() == site.origin() && url.query_pairs().any(|(key, _)| key == "id"))
            .then_some(url);
    }
    if value.is_empty()
        || value.len() > MAX_URL
        || value.contains("://")
        || value.chars().any(char::is_control)
    {
        return None;
    }
    Some(query_url(site.as_str(), "id", value))
}

async fn convert(site: &Url, link: &str, adapter: Option<&str>) -> CoreResult {
    let link = web::url(link).ok_or("Invalid or unsupported music link")?;
    let mut endpoint = site.clone();
    let mut segments = endpoint
        .path_segments_mut()
        .map_err(|_| "Invalid conversion instance URL")?;
    segments.pop_if_empty().extend(["api", "search"]);
    drop(segments);
    endpoint.set_query(Some("v=1"));
    let body = adapter.map_or_else(
        || json!({"link":link.as_str()}),
        |adapter| json!({"link":link.as_str(),"adapters":[adapter]}),
    );
    let result = web::request(endpoint, Some(&body), None).await?;
    if result["code"] == "VALIDATION" {
        return Err("Invalid or unsupported music link".into());
    }
    if !result["links"].is_array() {
        return Err("Invalid conversion service reply".into());
    }
    Ok(result)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let instance = instance(&payload["preferences"]);
    if let Some((_, adapter, _)) = ADAPTERS.iter().find(|(id, _, _)| *id == command) {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        let instance = instance?;
        let link = clipboard(ctx)
            .await
            .ok_or("Copy a music link to the clipboard first")?;
        let link = clipboard_music_url(&link)
            .ok_or("Clipboard does not contain a supported music link")?;
        let result = convert(&instance, link.as_str(), Some(adapter)).await?;
        let target = array(&result["links"])
            .iter()
            .filter(|entry| text(entry, "type") == *adapter && entry["notAvailable"] != true)
            .find_map(|entry| web::url(text(entry, "url")))
            .ok_or("Link is unavailable on this platform")?;
        copy(ctx, target.as_str()).await?;
        return Ok(sdk::no_view("Converted link copied to the clipboard"));
    }

    let query = match operation {
        RUN if instance.is_ok() => clipboard(ctx)
            .await
            .and_then(|value| clipboard_music_url(&value))
            .map(|url| url.to_string())
            .unwrap_or_default(),
        RUN => String::new(),
        SEARCH => clipped(text(payload, "searchText").trim(), MAX_URL),
        REFRESH => text(state, "query").to_owned(),
        ACTION => match text(route, "operation") {
            "open" => return open(ctx, text(route, "value")).await,
            "copy" => return copy(ctx, text(route, "value")).await,
            "settings" => return settings(ctx).await,
            "retry" => text(state, "query").to_owned(),
            _ => return Err("Unsupported conversion action".into()),
        },
        _ => return Ok(sdk::unchanged()),
    };
    state["query"] = json!(query);
    let converted = match &instance {
        Ok(_) if query.is_empty() => Ok(Value::Null),
        Ok(site) => convert(site, &query, None).await,
        Err(error) => Err(error.clone()),
    };
    Ok(render(state, instance.as_ref().ok(), &query, converted))
}

fn render(state: &mut Value, site: Option<&Url>, query: &str, result: CoreResult) -> Value {
    let mut view = View::default();
    let settings = view.action("Open Extension Settings", "settings", "");
    let mut rows = Vec::new();
    match result {
        Ok(result) if result.is_object() => {
            let mut actions = Vec::new();
            if let Some(summary) =
                site.and_then(|site| universal_link(site, text(&result, "universalLink")))
            {
                actions.push(view.action("Open Universal Link", "open", summary.as_str()));
                actions.push(view.action("Copy Universal Link", "copy", summary.as_str()));
            }
            if let Some(audio) =
                web::url(text(&result, "audio")).filter(|audio| audio.scheme() == "https")
            {
                actions.push(view.action("Open Audio Preview", "open", audio.as_str()));
            }
            let title = text(&result, "title");
            rows.push(row(
                "track",
                if title.is_empty() {
                    "Converted Link"
                } else {
                    title
                },
                &clipped(text(&result, "description"), 350),
                actions,
            ));
            let mut seen = std::collections::HashSet::new();
            for entry in array(&result["links"]).iter().take(50) {
                if entry["notAvailable"] == true {
                    continue;
                }
                let platform = text(entry, "type");
                let Some(url) = web::url(text(entry, "url")) else {
                    continue;
                };
                if !seen.insert((platform, url.clone())) {
                    continue;
                }
                let name = ADAPTERS
                    .iter()
                    .find(|(_, adapter, _)| *adapter == platform)
                    .map(|(_, _, title)| *title)
                    .unwrap_or(platform);
                let actions = vec![
                    view.action("Open in Browser", "open", url.as_str()),
                    view.action("Copy Link", "copy", url.as_str()),
                ];
                let detail = if entry["isVerified"] == true {
                    format!("Verified | {url}")
                } else {
                    url.to_string()
                };
                rows.push(row(
                    &format!("platform-{}", rows.len()),
                    name,
                    &detail,
                    actions,
                ));
            }
            if rows.len() == 1 {
                rows.push(row(
                    "no-links",
                    "No matching links on other platforms",
                    "",
                    vec![],
                ));
            }
        }
        Ok(_) => rows.push(row(
            "prompt",
            "Paste a music link",
            "Spotify, Apple Music, YouTube Music, and more",
            vec![settings.clone()],
        )),
        Err(error) => {
            let mut actions = Vec::new();
            if site.is_some() && web::url(query).is_some() {
                actions.push(view.action("Retry", "retry", ""));
            }
            let website = site.map(Url::as_str).unwrap_or(DEFAULT_INSTANCE);
            actions.push(view.action("Open Website", "open", website));
            actions.push(settings.clone());
            rows.push(row("error", "Could not convert link", &error, actions));
        }
    }
    let mut props = list_props("Paste a music link", query);
    props["actionIds"] = json!([settings]);
    view.finish(state, TITLE, node("List", props, rows))
}
