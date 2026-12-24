//! Brightness on macOS through the Lunar command line, for the display under the pointer.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
use super::{Change, Display};
use crate::mac::run;
use serde_json::Value;
use std::path::PathBuf;
use tezbar_port_kit::tool;

pub struct Lunar {
    tool: PathBuf,
    name: String,
    pub serial: String,
    pub brightness: u32,
    pub adaptive: bool,
}

/// Picks the display under the pointer, else the main one, else the first.
pub fn choose(listing: &str, cursor: &str) -> Result<Lunar, String> {
    let missing = || "Lunar reports no active display. Check that Lunar is running.".to_string();
    // Lunar may print a line before the document.
    let start = listing.find('{').ok_or_else(missing)?;
    let mut documents = serde_json::Deserializer::from_str(&listing[start..]).into_iter::<Value>();
    let document = documents.next().and_then(Result::ok).ok_or_else(missing)?;
    let cursor = cursor.trim().trim_start_matches("Serial:").trim_start_matches("serial:").trim();
    document
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, display)| display["active"] == true)
        .min_by_key(|(serial, display)| match () {
            () if serial.as_str() == cursor => 0,
            () if display["main"] == true => 1,
            () => 2,
        })
        .map(|(serial, display)| Lunar {
            tool: PathBuf::new(),
            name: display["name"].as_str().unwrap_or_default().into(),
            serial: serial.clone(),
            brightness: display["brightness"].as_f64().unwrap_or_default().clamp(0.0, 100.0) as u32,
            adaptive: display["adaptive"] == true,
        })
        .ok_or_else(missing)
}

impl Display for Lunar {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn level(&self) -> (u32, u32) {
        (self.brightness, 100)
    }

    fn set(&self, value: u32, change: Change) -> Result<(), String> {
        let send = |rest: &[&str]| {
            run(&self.tool, &[&["displays", &self.serial], rest].concat(), 8).map(|_| ())
        };
        match change {
            // A step works together with Lunar's adaptive mode; an exact level does not.
            Change::By(step) => send(&["brightness", "--", &format!("{step:+}")]),
            Change::To(_) => {
                if self.adaptive {
                    send(&["adaptive", "off"])?;
                }
                send(&["brightness", &value.to_string()])
            }
        }
    }
}

pub fn displays() -> Result<Vec<Box<dyn Display>>, String> {
    let tool = if cfg!(feature = "fixture-network") {
        tool::system("lunar")
    } else {
        dirs::home_dir().unwrap_or_default().join(".local/bin/lunar")
    };
    if !tool.is_file() {
        return Err("Install Lunar from https://lunar.fyi, then choose Install CLI in its settings.".into());
    }
    let listing = run(&tool, &["displays", "--json"], 8)?;
    let cursor = run(&tool, &["displays", "cursor", "serial"], 5).unwrap_or_default();
    Ok(vec![Box::new(Lunar { tool, ..choose(&listing, &cursor)? })])
}
