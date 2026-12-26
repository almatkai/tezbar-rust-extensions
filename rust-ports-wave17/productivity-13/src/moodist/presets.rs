//! Saved mixes.
use super::{
    mix::{self, Mix},
    sounds,
};
use crate::kit;
use serde_json::{json, Value};
use std::cmp::Reverse;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

pub const STORE: &str = "presets";
const MOST: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub sounds: Vec<(&'static str, u8)>,
    pub master: u8,
    pub pinned: bool,
    created: i64,
    used: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Playing,
    Paused,
    /// It was loaded, and then the mix was changed.
    Modified,
}

fn parse(row: &Value) -> Option<Preset> {
    let mut found: Vec<(&'static str, u8)> = vec![];
    for one in kit::list(&row["sounds"]) {
        if let Some(sound) = sounds::find(ui::text(one, "id")).filter(|sound| !found.iter().any(|(id, _)| *id == sound.id)) {
            found.push((sound.id, mix::volume(&one["volume"], 50)));
        }
    }
    Some(Preset {
        id: row["id"].as_str().filter(|id| !id.is_empty())?.to_owned(),
        name: row["name"].as_str()?.to_owned(),
        sounds: found,
        master: mix::volume(&row["master"], 100),
        pinned: row["pinned"] == true,
        created: row["created"].as_i64().unwrap_or_default(),
        used: row["used"].as_i64().unwrap_or_default(),
    })
}

fn rows_of(mix: &Mix) -> Value {
    mix.sounds.iter().map(|entry| json!({"id": entry.id, "volume": entry.volume})).collect()
}

impl Preset {
    pub fn describe(&self) -> String {
        self.sounds.iter().map(|(id, _)| sounds::label(id)).collect::<Vec<_>>().join(", ")
    }

    pub fn status(&self, mix: &Mix) -> Option<Status> {
        if mix.sounds.is_empty() {
            return None;
        }
        let has = |(id, volume): &(&str, u8)| mix.entry(id).is_some_and(|entry| entry.volume == *volume);
        if mix.master == self.master && mix.sounds.len() == self.sounds.len() && self.sounds.iter().all(has) {
            return Some(if mix.playing() > 0 { Status::Playing } else { Status::Paused });
        }
        (mix.preset.as_deref() == Some(&self.id)).then_some(Status::Modified)
    }
}

/// Pinned ones first, then the ones used last, then the newest.
pub async fn all(ctx: &ExtensionContext) -> Result<Vec<Preset>, String> {
    let mut presets: Vec<Preset> = kit::read_list(ctx, STORE).await?.iter().filter_map(parse).collect();
    presets.sort_by_key(|preset| (!preset.pinned, Reverse(preset.used), Reverse(preset.created)));
    Ok(presets)
}

/// By id, by its whole name, or by a part of the name that only one preset has.
pub fn find<'a>(presets: &'a [Preset], query: &str) -> Option<&'a Preset> {
    let (id, name) = (query.trim(), query.trim().to_lowercase());
    let whole = presets.iter().find(|preset| preset.id == id).or_else(|| presets.iter().find(|preset| preset.name.to_lowercase() == name));
    if whole.is_some() {
        return whole;
    }
    let mut partly = presets.iter().filter(|preset| preset.name.to_lowercase().contains(&name));
    let first = partly.next();
    if partly.next().is_some() { None } else { first }
}

fn check(rows: &[Value], name: &str, except: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    match rows.iter().find(|row| row["id"] != except && ui::text(row, "name").to_lowercase() == name.to_lowercase()) {
        Some(taken) => Err(format!("A preset named “{}” already exists", ui::text(taken, "name"))),
        None => Ok(()),
    }
}

pub async fn save(ctx: &ExtensionContext, name: &str, mix: &Mix) -> Result<(), String> {
    if mix.sounds.is_empty() {
        return Err("The mix is empty".into());
    }
    let (name, now) = (name.to_owned(), kit::now());
    let row = json!({"id": kit::new_id()?, "name": name, "sounds": rows_of(mix), "master": mix.master, "created": now, "updated": now});
    kit::change_list(ctx, STORE, move |rows| {
        check(rows, &name, "")?;
        if rows.len() >= MOST {
            return Err(format!("There can be at most {MOST} presets. Delete one first."));
        }
        rows.push(row);
        Ok(())
    })
    .await
}

/// Changes parts of one preset.
async fn change(ctx: &ExtensionContext, id: &str, parts: Value) -> Result<(), String> {
    let id = id.to_owned();
    kit::change_list(ctx, STORE, move |rows| {
        if let Some(name) = parts["name"].as_str() {
            check(rows, name, &id)?;
        }
        let row = rows.iter_mut().find(|row| row["id"] == id.as_str()).and_then(Value::as_object_mut);
        let row = row.ok_or("This preset no longer exists")?;
        row.extend(parts.as_object().cloned().unwrap_or_default());
        Ok(())
    })
    .await
}

pub async fn rename(ctx: &ExtensionContext, id: &str, name: &str) -> Result<(), String> {
    change(ctx, id, json!({"name": name, "updated": kit::now()})).await
}

pub async fn pin(ctx: &ExtensionContext, id: &str, pinned: bool) -> Result<(), String> {
    change(ctx, id, json!({"pinned": pinned})).await
}

pub async fn mark_used(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    change(ctx, id, json!({"used": kit::now()})).await
}

pub async fn overwrite(ctx: &ExtensionContext, id: &str, mix: &Mix) -> Result<(), String> {
    if mix.sounds.is_empty() {
        return Err("The mix is empty".into());
    }
    change(ctx, id, json!({"sounds": rows_of(mix), "master": mix.master, "updated": kit::now()})).await
}

pub async fn delete(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let id = id.to_owned();
    kit::change_list(ctx, STORE, move |rows| {
        rows.retain(|row| row["id"] != id.as_str());
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moodist::mix::Entry;

    fn preset(id: &str, name: &str) -> Preset {
        Preset { id: id.into(), name: name.into(), sounds: vec![("river", 50), ("birds", 20)], master: 80, pinned: false, created: 0, used: 0 }
    }

    #[test]
    fn a_preset_is_found_by_id_name_or_one_partial_match() {
        let all = [preset("1", "Calm"), preset("2", "Calm Birds"), preset("3", "Дождь ночью")];
        let id = |query: &str| find(&all, query).map(|preset| preset.id.as_str());
        assert_eq!((id("3"), id(" calm "), id("birds"), id("ДОЖДЬ")), (Some("3"), Some("1"), Some("2"), Some("3")));
        assert_eq!((id("cal"), id("x"), find(&[], "a")), (None, None, None));
    }

    #[test]
    fn the_status_compares_volumes() {
        let entry = |id, volume, playing| Entry { id, volume, playing };
        let mut mix = Mix { master: 80, sounds: vec![entry("birds", 20, true), entry("river", 50, false)], ..Mix::default() };
        let one = preset("1", "x");
        assert_eq!(one.status(&mix), Some(Status::Playing));
        mix.sounds[0].playing = false;
        assert_eq!(one.status(&mix), Some(Status::Paused));
        mix.master = 100;
        assert_eq!(one.status(&mix), None);
        mix.preset = Some("1".into());
        assert_eq!((one.status(&mix), one.status(&Mix::default())), (Some(Status::Modified), None));
    }

    #[test]
    fn damaged_rows_do_not_disturb() {
        let row = json!({"id": "1", "name": "x", "sounds": [{"id": "river", "volume": 900}, {"id": "gone", "volume": 5}, {"id": "river", "volume": 10}, 7]});
        let read = parse(&row).unwrap();
        assert_eq!((read.sounds, read.master), (vec![("river", 100)], 100));
        assert!(parse(&json!({"id": "", "name": "x"})).is_none() && parse(&json!([])).is_none());
        assert!(check(&[json!({"id": "1", "name": "Ночь"})], "НОЧЬ", "2").unwrap_err().contains("Ночь"));
        assert!(check(&[json!({"id": "1", "name": "Ночь"})], "НОЧЬ", "1").is_ok() && check(&[], "", "").is_err());
    }
}
