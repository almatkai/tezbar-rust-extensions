use crate::{label, metadata, plain, text};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use url::Url;

#[derive(Debug)]
pub struct CursorExtension {
    pub id: String,
    pub title: String,
    pub description: String,
    pub path: Option<String>,
}

pub fn extension_id(text: &str) -> bool {
    text.len() <= 256
        && text.split_once('.').is_some_and(|(publisher, package)| {
            [publisher, package].iter().all(|part| {
                !part.is_empty()
                    && !part.starts_with('-')
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
        })
}

pub fn marketplace_details(id: &str) -> String {
    format!("https://marketplace.visualstudio.com/items?itemName={id}")
}

pub fn uri(id: &str) -> String {
    format!("cursor:extension/{id}")
}

pub fn installed() -> Result<Vec<CursorExtension>, String> {
    let home = metadata::home().ok_or("Could not locate Cursor's extensions directory")?;
    installed_at(&home.join(".cursor/extensions"))
}

fn installed_at(root: &Path) -> Result<Vec<CursorExtension>, String> {
    let Some(value) = metadata::json_file(&root.join("extensions.json"))? else {
        return Ok(Vec::new());
    };
    let canonical_root = root
        .canonicalize()
        .map_err(|_| "Could not locate the Cursor extensions directory")?;
    let mut result: Vec<_> = value
        .as_array()
        .into_iter()
        .flatten()
        .take(500)
        .filter_map(|item| {
            let id = text(&item["identifier"], "id");
            if !extension_id(id) {
                return None;
            }
            let path = if let Some(relative) = item["location"].as_str() {
                root.join(relative)
            } else {
                let location = &item["location"];
                let relative = item["relativeLocation"].as_str();
                if let Some(relative) = relative {
                    root.join(relative)
                } else if let Some(fs_path) = location["fsPath"].as_str() {
                    root.join(fs_path)
                } else if location["scheme"] == "file" {
                    let mut url = Url::parse("file:///").ok()?;
                    url.set_path(text(location, "path"));
                    url.to_file_path().ok()?
                } else {
                    return None;
                }
            };
            let path = path
                .canonicalize()
                .ok()
                .filter(|path| path.starts_with(&canonical_root) && path != &canonical_root);
            let (package, localized) = path
                .as_ref()
                .map(|root| {
                    (
                        metadata::json_file(&root.join("package.json"))
                            .ok()
                            .flatten()
                            .unwrap_or_default(),
                        metadata::json_file(&root.join("package.nls.json"))
                            .ok()
                            .flatten()
                            .unwrap_or_default(),
                    )
                })
                .unwrap_or_default();
            let title = text(&package, "displayName");
            let title = title
                .strip_prefix('%')
                .and_then(|key| key.strip_suffix('%'))
                .map_or(title, |key| text(&localized, key));
            let publisher = text(&item["metadata"], "publisherDisplayName");
            let version = text(item, "version");
            let description = [publisher, version]
                .into_iter()
                .filter(|part| plain(part, 160))
                .collect::<Vec<_>>()
                .join(" - ");
            Some(CursorExtension {
                id: id.into(),
                title: label(title, id),
                description,
                path: path.and_then(|path| path.into_os_string().into_string().ok()),
            })
        })
        .collect();
    result.sort_by_key(|extension| extension.title.to_lowercase());
    Ok(result)
}

pub async fn search(query: &str) -> Result<Vec<CursorExtension>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Could not start marketplace search")?;
    let mut response = client.post("https://marketplace.visualstudio.com/_apis/public/gallery/extensionquery?api-version=3.0-preview.1")
        .json(&json!({"filters":[{"criteria":[
            {"filterType":8,"value":"Microsoft.VisualStudio.Code"},
            {"filterType":10,"value":query},
            {"filterType":12,"value":"4096"}
        ],"pageNumber":1,"pageSize":25,"sortBy":0,"sortOrder":0}],"assetTypes":[],"flags":256}))
        .send().await.and_then(reqwest::Response::error_for_status)
        .map_err(|_| "The Visual Studio Marketplace is unavailable")?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Marketplace response could not be read")?
    {
        if bytes.len() + chunk.len() > 2_000_000 {
            return Err("Marketplace response was too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let data = serde_json::from_slice(&bytes).map_err(|_| "Invalid marketplace results")?;
    Ok(gallery_results(&data))
}

fn gallery_results(data: &Value) -> Vec<CursorExtension> {
    data["results"][0]["extensions"]
        .as_array()
        .into_iter()
        .flatten()
        .take(25)
        .filter_map(|item| {
            let id = format!(
                "{}.{}",
                text(&item["publisher"], "publisherName"),
                text(item, "extensionName")
            );
            extension_id(&id).then(|| CursorExtension {
                title: label(text(item, "displayName"), &id),
                description: text(item, "shortDescription")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(300)
                    .collect(),
                id,
                path: None,
            })
        })
        .collect()
}

pub fn browser_search(query: &str) -> String {
    let mut url = Url::parse("https://marketplace.visualstudio.com/search").unwrap();
    url.query_pairs_mut()
        .append_pair("term", query)
        .append_pair("target", "VSCode");
    url.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_valid_gallery_ids() {
        let data = json!({"results":[{"extensions":[
            {"publisher":{"publisherName":"tools"},"extensionName":"demo","displayName":"Demo"},
            {"publisher":{"publisherName":"--bad"},"extensionName":"demo"}
        ]}]});
        let extensions = gallery_results(&data);
        assert_eq!(extensions.len(), 1);
        assert_eq!(extensions[0].id, "tools.demo");
    }
}
