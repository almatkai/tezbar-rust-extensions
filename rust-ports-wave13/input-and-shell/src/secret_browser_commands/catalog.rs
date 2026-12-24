//! The list of internal pages. The full list, with what each browser supports, is a dataset
//! that others maintain, so it is downloaded and kept for a week. A short list of pages that
//! practically every Chromium browser has is built in for the time without a network.
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::web;

const FILE: &str = "extensions/secret-browser-commands/src/data/paths.ts";
const LATEST: &str = "https://raw.githubusercontent.com/raycast/extensions/main";
/// A version whose format is known, in case the latest one can no longer be read.
const KNOWN: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778";
const WEEK: u64 = 7 * 24 * 60 * 60;
pub const FEWEST: usize = 50;

pub struct Browser {
    pub key: &'static str,
    pub name: &'static str,
    pub scheme: &'static str,
    /// The application on macOS.
    pub application: &'static str,
}

const fn browser(key: &'static str, name: &'static str, scheme: &'static str, application: &'static str) -> Browser {
    Browser { key, name, scheme, application }
}

pub const BROWSERS: &[Browser] = &[
    browser("arc", "Arc", "arc://", "Arc"),
    browser("brave", "Brave", "brave://", "Brave Browser"),
    browser("chrome", "Google Chrome", "chrome://", "Google Chrome"),
    browser("dia", "Dia", "dia://", "Dia"),
    browser("edge", "Microsoft Edge", "edge://", "Microsoft Edge"),
    browser("opera", "Opera", "opera://", "Opera"),
    browser("comet", "Perplexity Comet", "comet://", "Comet"),
    browser("vivaldi", "Vivaldi", "vivaldi://", "Vivaldi"),
];

pub fn find_browser(key: &str) -> Option<&'static Browser> {
    BROWSERS.iter().find(|b| b.key == key)
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Page {
    pub id: String,
    pub name: String,
    pub path: String,
    /// "{browser}" stands for the name of the selected browser.
    pub description: String,
    pub supported_browsers: Vec<String>,
    pub platforms: Vec<String>,
    pub excluded_platforms: Vec<String>,
    pub deprecation_note: String,
    pub requires_feature_flag: String,
    pub is_internal_debugging: bool,
    pub is_debug_command: bool,
    pub is_untrusted: bool,
    pub is_deprecated: bool,
    pub not_directly_reachable: bool,
}

impl Page {
    pub fn usable(&self) -> bool {
        let address =
            !self.path.is_empty() && self.path.len() <= 200 && self.path.bytes().all(|b| b.is_ascii_graphic());
        let foreign = self.path.contains("://") && !self.path.starts_with("chrome-untrusted://");
        address && !foreign && !self.id.is_empty() && self.id.len() <= 200 && !self.name.is_empty()
    }
}

pub struct Catalog {
    pub pages: Vec<Page>,
    /// Why the list could not be downloaded.
    pub problem: Option<String>,
}

static LOADED: Mutex<Option<Arc<Catalog>>> = Mutex::new(None);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs())
}

async fn download() -> Result<Vec<Page>, String> {
    let mut problem = String::new();
    for base in [LATEST, KNOWN] {
        let answer = web::Request::get(format!("{base}/{FILE}")).timeout(8).limit(2 * 1024 * 1024).send().await?;
        // 404 means that the file has moved; the known version stays where it is.
        if answer.status != 404 {
            let text = answer.success()?.text();
            let pages: Vec<Page> = super::parse::pages(&text).into_iter().filter(Page::usable).collect();
            if pages.len() >= FEWEST {
                return Ok(pages);
            }
        }
        problem = "The published list has moved or changed".into();
    }
    Err(problem)
}

/// Whether the last download failed.
pub fn failed() -> bool {
    let loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    loaded.as_ref().is_some_and(|catalog| catalog.problem.is_some())
}

/// `again` downloads even if the kept list is recent.
pub async fn load(ctx: &ExtensionContext, again: bool) -> Arc<Catalog> {
    let ready = LOADED.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(ready) = ready.filter(|_| !again) {
        return ready;
    }
    let store = sdk::read_store(ctx, "catalog").await.unwrap_or_default();
    let kept: Vec<Page> = serde_json::from_value(store["pages"].clone()).unwrap_or_default();
    let kept = Some(kept).filter(|pages| pages.len() >= FEWEST);
    let age = now().abs_diff(store["savedAt"].as_u64().unwrap_or(0));
    let catalog = match kept {
        Some(pages) if !again && age < WEEK => Catalog { pages, problem: None },
        kept => match download().await {
            Ok(pages) => {
                let saved = json!(pages);
                // Without the saved copy the next start downloads again; nothing else is lost.
                let _ = sdk::update_store(ctx, "catalog", move |store| {
                    *store = json!({"savedAt": now(), "pages": saved});
                    Ok(())
                })
                .await;
                Catalog { pages, problem: None }
            }
            Err(reason) => Catalog { pages: kept.unwrap_or_else(built_in), problem: Some(reason) },
        },
    };
    let catalog = Arc::new(catalog);
    *LOADED.lock().unwrap_or_else(PoisonError::into_inner) = Some(catalog.clone());
    catalog
}

fn built_in() -> Vec<Page> {
    const COMMON: &[(&str, &str, &str)] = &[
        ("extensions", "Extensions", "Turn extensions on and off, and change what they may do."),
        ("bookmarks", "Bookmarks", "Search and arrange saved bookmarks."),
        ("downloads", "Downloads", "Files that were downloaded, with their status."),
        ("history", "History", "Pages visited before."),
        ("flags", "Flags", "Switches for unfinished features. They can make {browser} unstable."),
        ("settings", "Settings", "All settings of {browser}."),
        ("version", "Version", "Exact version, command line and profile folder."),
        ("gpu", "GPU", "Which graphics features use the graphics card, and why others do not."),
        ("policy", "Policy", "Rules set by an administrator."),
        ("system", "System", "Details about this computer, for a support request."),
        ("components", "Components", "Parts of {browser} that update separately."),
        ("net-export", "Net Export", "Record network activity to a file."),
        ("net-internals", "Net Internals", "Clear the DNS cache and look up security rules of a domain."),
        ("inspect", "Inspect", "Open developer tools for other pages, workers and devices."),
        ("serviceworker-internals", "Service Worker Internals", "Registered service workers and their state."),
        ("media-internals", "Media Internals", "Details about audio and video being played."),
        ("webrtc-internals", "WebRTC Internals", "Statistics about video and voice calls in progress."),
        ("process-internals", "Process Internals", "How pages are split over processes."),
        ("sync-internals", "Sync Internals", "State of synchronisation between devices."),
        ("autofill-internals", "Autofill Internals", "Live log of form filling decisions."),
        ("site-engagement", "Site Engagement", "How much each site is used, as {browser} counts it."),
        ("indexeddb-internals", "IndexedDB Internals", "Databases that sites keep on this computer."),
        ("blob-internals", "Blob Internals", "Large temporary objects held for pages."),
        ("tracing", "Tracing", "Record a performance trace."),
        ("histograms", "Histograms", "Counters that {browser} has collected."),
        ("accessibility", "Accessibility", "Accessibility information for each tab."),
        ("credits", "Credits", "Licences of the software inside {browser}."),
        ("dino", "Dino", "The game shown when there is no connection."),
    ];
    let page = |(path, name, description): &(&str, &str, &str)| Page {
        id: (*path).into(),
        name: (*name).into(),
        path: (*path).into(),
        description: (*description).into(),
        supported_browsers: BROWSERS.iter().map(|b| b.key.to_owned()).collect(),
        ..Page::default()
    };
    COMMON.iter().map(page).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_pages_are_usable() {
        assert!(built_in().iter().all(Page::usable));
        assert!(built_in().len() < FEWEST, "the size tells the built-in list from the full one");
    }

    #[test]
    fn strange_addresses_are_dropped() {
        let page = |path: &str| Page { id: "x".into(), name: "X".into(), path: path.into(), ..Page::default() };
        assert!(page("chrome-untrusted://compose").usable());
        for bad in ["", "https://example.com", "a b", "a\nb", "привет"] {
            assert!(!page(bad).usable(), "{bad}");
        }
    }
}
