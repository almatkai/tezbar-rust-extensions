mod status_codes;

use serde_json::{json, Map, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

use status_codes::STATUS_CODES;

const ID: &str = "com.tezbar.native.http-status-codes";
const DOCS: &str = "https://developer.mozilla.org/en-US/docs/Web/HTTP/Status";
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const GROUPS: [(&str, &str); 5] = [
    ("Informational", "#007af9"),
    ("Successful", "#34c759"),
    ("Redirection", "#ffd60a"),
    ("Client error", "#ff9500"),
    ("Server error", "#ff3b30"),
];

#[derive(Clone, Copy)]
enum Animal {
    Cat,
    Dog,
}

impl Animal {
    fn preference(payload: &Value) -> Option<Self> {
        match payload["preferences"]["typeOfPerson"].as_str() {
            Some("cat") => Some(Self::Cat),
            Some("dog") => Some(Self::Dog),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cat => "cat",
            Self::Dog => "dog",
        }
    }

    fn illustration(self, code: u16) -> String {
        format!("https://http.{}/{code}.jpg", self.name())
    }
}

fn documentation(code: u16) -> String {
    match code {
        102 | 207 | 208 | 226 | 305 | 421 | 423 | 424 | 509 => DOCS.into(),
        _ => format!("{DOCS}/{code}"),
    }
}

fn row_action(
    actions: &mut Vec<Value>,
    active: &mut Map<String, Value>,
    generation: u64,
    code: u16,
    kind: &str,
    title: &str,
) -> String {
    let id = format!("{generation}:{code}:{kind}");
    actions.push(json!({"id":id,"kind":"Action","title":title}));
    active.insert(id.clone(), json!({"code":code,"kind":kind}));
    id
}

fn render(state: &mut Value, query: &str, animal: Option<Animal>) -> Value {
    let generation = state["generation"].as_u64().unwrap_or(0) + 1;
    let tokens = query
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    let mut actions = Vec::new();
    let mut active = Map::new();
    let mut sections: [Vec<Value>; 5] = std::array::from_fn(|_| Vec::new());
    for &(code, reason) in STATUS_CODES {
        let searchable = format!("{code} {}", reason.to_lowercase());
        if !tokens.iter().all(|token| searchable.contains(token)) {
            continue;
        }
        let group = (code / 100 - 1) as usize;
        let mut ids = vec![
            row_action(
                &mut actions,
                &mut active,
                generation,
                code,
                "docs",
                "Open in Browser",
            ),
            row_action(
                &mut actions,
                &mut active,
                generation,
                code,
                "copy",
                "Copy Code",
            ),
        ];
        let mut detail = Vec::new();
        if let Some(animal) = animal {
            ids.push(row_action(
                &mut actions,
                &mut active,
                generation,
                code,
                "image",
                "Copy Image",
            ));
            let markdown = format!("![Illustration]({})", animal.illustration(code));
            detail.push(json!({"type":"List.Item.Detail","props":{"markdown":markdown}}));
        }
        sections[group].push(json!({
            "type":"List.Item",
            "props":{
                "id":code.to_string(),"title":code.to_string(),"subtitle":reason,
                "icon":{"source":"Icon.Dot","tintColor":GROUPS[group].1},"actionIds":ids
            },
            "children":detail
        }));
    }
    let mut children: Vec<_> = sections.into_iter().enumerate().filter_map(|(index, rows)| {
        (!rows.is_empty()).then(|| json!({
            "type":"List.Section","props":{"title":format!("{}xx",index+1),"subtitle":GROUPS[index].0},
            "children":rows
        }))
    }).collect();
    if children.is_empty() {
        children
            .push(json!({"type":"List.EmptyView","props":{"title":"No matching status codes"}}));
    }
    let placeholder = match animal {
        Some(animal) => format!(
            "Filter by code or description (you're a {} person!)",
            animal.name()
        ),
        None => "Filter by code or description".into(),
    };
    *state = json!({"generation":generation,"actions":active});
    sdk::view(
        "HTTP Status Codes",
        json!({
            "type":"List","props":{
                "searchBarPlaceholder":placeholder,"searchText":query,"filtering":false,
                "__hasServerSearch":true,"isShowingDetail":animal.is_some()
            },"children":children
        }),
        actions,
    )
}

async fn fetch_image(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "Could not download the illustration")?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(format!(
            "Illustration service returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read the illustration")?
    {
        if bytes.len() + chunk.len() > MAX_IMAGE_BYTES {
            return Err("Illustration exceeded the download size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if !bytes.starts_with(&[0xff, 0xd8, 0xff]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return Err("Illustration service did not return a JPEG image".into());
    }
    Ok(bytes)
}

fn stage_image(directory: &Path, code: u16, bytes: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(directory)
        .map_err(|err| format!("Could not prepare clipboard files: {err}"))?;
    let path = directory.join(format!("{code}.jpg"));
    let mut file = tempfile::NamedTempFile::new_in(directory)
        .map_err(|err| format!("Could not prepare the clipboard image: {err}"))?;
    file.write_all(bytes)
        .map_err(|err| format!("Could not stage the clipboard image: {err}"))?;
    file.persist(&path)
        .map_err(|err| format!("Could not save the clipboard image: {err}"))?;
    Ok(path)
}

async fn action(
    ctx: &ExtensionContext,
    client: &reqwest::Client,
    state: &Value,
    payload: &Value,
    animal: Option<Animal>,
) -> CoreResult {
    let id = payload["actionId"].as_str().unwrap_or_default();
    let active = state["actions"]
        .get(id)
        .ok_or("Action is no longer available")?;
    let code = active["code"].as_u64().ok_or("Invalid status code")? as u16;
    let result = match active["kind"].as_str() {
        Some("docs") => sdk::open(ctx, &documentation(code)).await?,
        Some("copy") => sdk::copy(ctx, &code.to_string()).await?,
        Some("image") => {
            let animal = animal.ok_or("Enable illustrations to copy an image")?;
            let bytes = fetch_image(client, &animal.illustration(code)).await?;
            // The file clipboard retains its path after the command closes.
            let directory = ctx.paths.data_dir.join("clipboard").join(animal.name());
            let path = stage_image(&directory, code, &bytes)?;
            ctx.host("host.clipboard.writeFiles", json!({"paths":[path]}))
                .await?
        }
        _ => return Err("Unknown HTTP status action".into()),
    };
    if result == false || result["ok"] == false || result["success"] == false {
        return Err("Tezbar could not complete the action".into());
    }
    Ok(sdk::unchanged())
}

struct HttpStatusCodes(reqwest::Client);

impl Extension for HttpStatusCodes {
    fn id(&self) -> &'static str {
        ID
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["index"]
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
            let animal = Animal::preference(payload);
            match operation {
                "extension:run-command" => Ok(render(state, "", animal)),
                "extension:search-text-changed" => {
                    let query = payload["searchText"].as_str().unwrap_or_default();
                    if query.len() > 4096 {
                        return Err("Search text is too long".into());
                    }
                    Ok(render(state, query, animal))
                }
                "extension:invoke-action" => action(ctx, &self.0, state, payload, animal).await,
                "extension:refresh-session" | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unsupported operation".into()),
            }
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|err| err.to_string())?;
    tezbar_visible_replies::serve(HttpStatusCodes(client)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    #[test]
    fn search_filters_rows_and_replaces_action_ids() {
        let mut state = json!({});
        let initial = render(&mut state, "", None);
        assert_eq!(initial["root"]["children"].as_array().unwrap().len(), 5);
        assert_eq!(initial["actions"].as_array().unwrap().len(), 126);
        let old = initial["actions"][0]["id"].as_str().unwrap();
        let filtered = render(&mut state, "418 TEAPOT", Some(Animal::Cat));
        let row = &filtered["root"]["children"][0]["children"][0];
        assert_eq!(row["props"]["id"], "418");
        assert_eq!(
            row["children"][0]["props"]["markdown"],
            "![Illustration](https://http.cat/418.jpg)"
        );
        assert_eq!(filtered["actions"].as_array().unwrap().len(), 3);
        assert!(state["actions"].get(old).is_none());
        assert_eq!(documentation(207), DOCS);
        assert_eq!(documentation(418), format!("{DOCS}/418"));
    }

    async fn response(status: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/418.jpg", listener.local_addr().unwrap());
        let mut buffer = format!(
            "HTTP/1.0 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            data.len()
        )
        .into_bytes();
        buffer.extend_from_slice(data);
        let worker = thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            let (connection, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(connection);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                    break;
                }
            }
            let _ = reader.get_mut().write_all(&buffer);
        });
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let result = fetch_image(&client, &url).await;
        worker.join().unwrap();
        result
    }

    #[tokio::test]
    async fn illustration_requires_success_and_jpeg_bytes() {
        let jpeg = [0xff, 0xd8, 0xff, 0xff, 0xd9];
        assert_eq!(response("200 OK", &jpeg).await.unwrap(), jpeg);
        assert!(response("404 Not Found", b"not found")
            .await
            .unwrap_err()
            .contains("404"));
        assert!(response("200 OK", b"<html>")
            .await
            .unwrap_err()
            .contains("JPEG"));
        assert!(response("200 OK", &vec![0; MAX_IMAGE_BYTES + 1])
            .await
            .unwrap_err()
            .contains("size limit"));
        let folder = tempfile::tempdir().unwrap();
        let path = stage_image(folder.path(), 418, &jpeg).unwrap();
        assert_eq!(path.file_name().unwrap(), "418.jpg");
        assert_eq!(fs::read(&path).unwrap(), jpeg);
        stage_image(folder.path(), 418, &jpeg).unwrap();
    }
}
