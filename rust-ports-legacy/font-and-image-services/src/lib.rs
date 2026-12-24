use reqwest::{Client, RequestBuilder, Response, Url};
use serde_json::{json, Value};
use std::{io::Write, path::Path, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult};

pub mod credentials;

pub const JSON_LIMIT: usize = 2 * 1024 * 1024;

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub fn caption(value: &Value, key: &str, limit: usize) -> String {
    text(value, key)
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

pub fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

pub fn query(value: &Value) -> Result<&str, String> {
    let value = text(value, "searchText").trim();
    if value.len() > 256 {
        return Err("Search text exceeds 256 bytes.".into());
    }
    Ok(value)
}

pub fn action(id: &str, title: &str) -> Value {
    json!({"id":id,"kind":"Action","title":title})
}

pub fn dropdown(
    id: &str,
    selected: &str,
    items: impl IntoIterator<Item = (String, String)>,
) -> Value {
    let children: Vec<Value> = items.into_iter().map(|(value,title)| {
        json!({"type":"List.Dropdown.Item","props":{"value":value,"title":title}})
    }).collect();
    json!({"type":"List.Dropdown","props":{"actionId":id,"value":selected},"children":children})
}

pub fn row(kind: &str, id: &str, title: &str, subtitle: &str, actions: &[String]) -> Value {
    json!({"type":format!("{kind}.Item"),"props":{"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}})
}

pub fn view(
    kind: &str,
    title: &str,
    placeholder: &str,
    search: &str,
    empty: &str,
    mut rows: Vec<Value>,
    actions: Vec<Value>,
    extras: Value,
) -> Value {
    if rows.is_empty() {
        rows.push(json!({"type":format!("{kind}.EmptyView"),"props":{"title":empty}}));
    }
    let mut props = json!({
        "searchBarPlaceholder":placeholder,"searchText":search,
        "filtering":false,"__hasServerSearch":true
    });
    if let Some(fields) = extras.as_object() {
        props
            .as_object_mut()
            .expect("view properties")
            .extend(fields.clone());
    }
    sdk::view(
        title,
        json!({"type":kind,"props":props,"children":rows}),
        actions,
    )
}

pub fn generation(state: &Value) -> u64 {
    state["generation"].as_u64().unwrap_or_default()
}

pub fn next_generation(state: &mut Value) {
    state["generation"] = json!(generation(state) + 1);
}

pub fn item_action(state: &Value, id: &str, verb: &str) -> String {
    format!("{}:{id}:{verb}", generation(state))
}

pub fn parse_item_action<'a>(state: &Value, id: &'a str) -> Result<(&'a str, &'a str), String> {
    let (epoch, rest) = id.split_once(':').ok_or("Unknown action.")?;
    let (key, verb) = rest.rsplit_once(':').ok_or("Unknown action.")?;
    if epoch.parse::<u64>().ok() != Some(generation(state)) {
        return Err("This action belongs to an older view.".into());
    }
    Ok((key, verb))
}

pub fn effect(reply: Value) -> CoreResult {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the desktop action.".into());
    }
    Ok(sdk::unchanged())
}

pub struct Network {
    pub client: Client,
    fixture: Option<Url>,
}

impl Network {
    pub fn new() -> Result<Self, String> {
        #[cfg(feature = "fixture-network")]
        let fixture = match std::env::var("TEZBAR_FONT_IMAGE_FIXTURE") {
            Ok(raw) => {
                let url = Url::parse(&raw).map_err(|_| "Invalid fixture origin.")?;
                if url.scheme() != "http"
                    || url.host_str() != Some("127.0.0.1")
                    || url.port().is_none()
                    || url.path() != "/"
                    || !clean_url(&url)
                    || url.query().is_some()
                {
                    return Err(
                        "Fixture origin must be a literal IPv4 loopback HTTP origin.".into(),
                    );
                }
                Some(url)
            }
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => return Err("Invalid fixture origin.".into()),
        };
        #[cfg(not(feature = "fixture-network"))]
        let fixture: Option<Url> = None;

        let mut builder = Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .https_only(fixture.is_none())
            .user_agent("Tezbar native image services");
        if fixture.is_some() {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|_| "Could not start the HTTP client.")?;
        Ok(Self { client, fixture })
    }

    pub fn is_fixture(&self) -> bool {
        self.fixture.is_some()
    }

    pub fn endpoint(&self, base: &str, path: &str) -> Url {
        let origin = self
            .fixture
            .clone()
            .unwrap_or_else(|| Url::parse(base).expect("fixed origin"));
        origin.join(path).expect("absolute provider path")
    }

    pub fn provider_url(&self, raw: &str, hosts: &[&str]) -> Option<Url> {
        let url = Url::parse(raw).ok()?;
        if raw.len() > 4096 || !clean_url(&url) {
            return None;
        }
        match &self.fixture {
            Some(fixture) if fixture.origin() == url.origin() => Some(url),
            None if url.scheme() == "https"
                && url.port().is_none()
                && url.host_str().is_some_and(|host| hosts.contains(&host)) =>
            {
                Some(url)
            }
            _ => None,
        }
    }
}

fn clean_url(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
}

pub async fn request(request: RequestBuilder, service: &str) -> Result<Response, String> {
    let reply = request
        .send()
        .await
        .map_err(|_| format!("Could not reach {service}."))?;
    if reply.status().as_u16() == 401 {
        return Err(format!(
            "{service} did not accept your key. Check it in this extension's settings."
        ));
    }
    if !reply.status().is_success() {
        return Err(format!(
            "{service} returned HTTP {}.",
            reply.status().as_u16()
        ));
    }
    Ok(reply)
}

pub async fn bytes(mut response: Response, limit: usize) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err("Provider response exceeds the size limit.".into());
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read provider response.")?
    {
        if data.len() + chunk.len() > limit {
            return Err("Provider response exceeds the size limit.".into());
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

pub async fn fetch_json(
    request_builder: RequestBuilder,
    service: &str,
    limit: usize,
) -> CoreResult {
    let data = bytes(request(request_builder, service).await?, limit).await?;
    serde_json::from_slice(&data).map_err(|_| format!("{service} returned invalid JSON."))
}

pub fn atomic_write(path: &Path, data: &[u8], replace: bool) -> Result<(), String> {
    let dir = path.parent().ok_or("Invalid destination folder.")?;
    std::fs::create_dir_all(dir).map_err(|_| "Could not create the destination folder.")?;
    let mut file =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Could not stage the output file.")?;
    file.write_all(data)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|_| "Could not write the output file.")?;
    let result = if replace {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    };
    result.map_err(|_| "Could not save the output file. Check permissions and existing files.")?;
    Ok(())
}

pub fn image_type(data: &[u8]) -> Option<&'static str> {
    match data {
        [137, b'P', b'N', b'G', 13, 10, 26, 10, ..] => Some("png"),
        [255, 216, 255, ..] => Some("jpg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        [a, b, c, d, b'f', b't', b'y', b'p', ..] => {
            let end = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
            let major = data.get(8..12)?;
            let compatible = data.get(16..end)?.chunks_exact(4);
            std::iter::once(major)
                .chain(compatible)
                .any(|brand| matches!(brand, b"avif" | b"avis"))
                .then_some("avif")
        }
        _ => None,
    }
}
