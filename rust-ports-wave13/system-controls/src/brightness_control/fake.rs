//! Synthetic displays.
use super::{Change, Display};
use crate::fixture::{act, list, read, text};
use serde_json::{json, Value};

struct Fake(usize, Value);

impl Display for Fake {
    fn name(&self) -> String {
        text(&self.1["name"])
    }

    fn level(&self) -> (u32, u32) {
        let number = |key: &str| self.1[key].as_u64().unwrap_or_default() as u32;
        (number("current"), number("max"))
    }

    fn set(&self, value: u32, _: Change) -> Result<(), String> {
        if self.1["refuses"] == true {
            return Err("The display did not accept the change".into());
        }
        act(json!({"brightness": self.name(), "value": value}), |world| {
            world["displays"][self.0]["current"] = value.into();
        })
    }
}

pub fn displays() -> Result<Vec<Box<dyn Display>>, String> {
    Ok(list(&read()?["displays"])
        .iter()
        .enumerate()
        .map(|(index, display)| Box::new(Fake(index, display.clone())) as Box<dyn Display>)
        .collect())
}
