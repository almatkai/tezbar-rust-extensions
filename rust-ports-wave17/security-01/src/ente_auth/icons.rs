//! Pictures of the services from Ente's public collection. The app loads each picture by its
//! address, which tells GitHub the services somebody uses, so this is off until it is chosen.
use crate::shared::{self, list, show};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::{collections::HashMap, path::Path, sync::Arc};
use tezbar_port_kit::web::Request;

const COLLECTION: &str = "https://raw.githubusercontent.com/ente-io/ente/refs/heads/main/mobile/apps/auth/assets/custom-icons";

/// Lowercase names of services and the file for each.
#[derive(Clone, Default)]
pub struct Icons(Arc<HashMap<String, String>>);

impl Icons {
    fn read(value: &Value) -> Self {
        let mut all = HashMap::new();
        for icon in list(&value["icons"]) {
            let title = show(&icon["title"]).to_lowercase();
            let slug = Some(show(&icon["slug"])).filter(|slug| !slug.is_empty()).unwrap_or_else(|| title.clone());
            let others = list(&icon["altNames"]).iter().map(|name| show(name).to_lowercase());
            for name in [title, slug.to_lowercase()].into_iter().chain(others).filter(|name| !name.is_empty()) {
                all.entry(name).or_insert_with(|| slug.clone());
            }
        }
        Self(Arc::new(all))
    }

    /// The picture of a service. "Example Cloud (work)" also finds "Example Cloud" and "Example".
    pub fn of(&self, service: &str) -> Option<String> {
        let service = service.to_lowercase();
        let plain = service.split('(').next().unwrap_or_default().split_whitespace().collect::<Vec<_>>();
        let shorter = (1..=plain.len()).rev().map(|count| plain[..count].join(" "));
        let slug = std::iter::once(service.trim().to_owned()).chain(shorter).find_map(|name| self.0.get(&name))?;
        Some(format!("{COLLECTION}/icons/{}.svg", utf8_percent_encode(slug, NON_ALPHANUMERIC)))
    }
}

/// The list from the last download.
pub fn saved(file: &Path) -> Icons {
    std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).map(|value| Icons::read(&value)).unwrap_or_default()
}

pub async fn load(file: &Path) -> Result<Icons, String> {
    let value = Request::get(format!("{COLLECTION}/_data/custom-icons.json")).json().await?;
    let icons = Icons::read(&value);
    if icons.0.is_empty() {
        return Err("Ente's collection of icons could not be read".into());
    }
    let file = file.to_owned();
    shared::blocking(move || shared::write(&file, value.to_string().as_bytes())).await?;
    Ok(icons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn services_are_found_by_any_of_their_names() {
        let icons = Icons::read(&json!({"icons": [{"title": "GitHub"}, {"title": "Example Bank", "slug": "ex_bank", "altNames": ["EB", 5]}, {"slug": "x"}, null, {"title": ""}]}));
        let file = |name: &str| icons.of(name).map(|link| link.rsplit('/').next().unwrap_or_default().to_owned());
        assert_eq!(file("github").as_deref(), Some("github.svg"));
        assert_eq!(file("Example Bank (work)").as_deref(), Some("ex%5Fbank.svg"));
        assert_eq!((file("eb"), file("GitHub  Enterprise Cloud")), (file("example bank"), file("github")));
        assert_eq!((file(""), file("Почта 🔐"), file("(")), (None, None, None));
        assert!(Icons::read(&json!(5)).0.is_empty());
    }
}
