//! Folders of saved icons. "Favorites" always exists and comes first.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::mpsc};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "bookmarks";
pub const FAVORITES: &str = "favorites";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Icon {
    pub name: String,
    pub svg: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub color: String,
    pub icon: String,
    pub icons: Vec<Icon>,
}

/// The name and looks that a form asks for.
pub struct Label {
    pub name: String,
    pub color: String,
    pub icon: String,
}

fn parse(store: &Value) -> Result<Vec<Folder>, String> {
    let mut folders: Vec<Folder> = match &store["folders"] {
        Value::Null => vec![],
        folders => serde_json::from_value(folders.clone()).map_err(|_| "The file with your bookmarks is damaged. It was left as it is.")?,
    };
    match folders.iter().position(|folder| folder.id == FAVORITES) {
        Some(at) => folders[..=at].rotate_right(1),
        None => folders.insert(0, Folder { id: FAVORITES.into(), name: "Favorites".into(), color: "Yellow".into(), icon: "Star".into(), icons: vec![] }),
    }
    Ok(folders)
}

pub async fn read(ctx: &ExtensionContext) -> Result<Vec<Folder>, String> {
    parse(&sdk::read_store(ctx, STORE).await?)
}

/// Reads, changes and saves the folders in one step.
async fn change<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Folder>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (answer, answers) = mpsc::channel();
    sdk::update_store(ctx, STORE, move |store| {
        let mut folders = parse(store)?;
        let done = work(&mut folders)?;
        *store = json!({"folders": folders});
        answer.send(done).map_err(|_| "The work was interrupted".into())
    })
    .await?;
    answers.try_recv().map_err(|_| "The work was interrupted".into())
}

fn find<'a>(folders: &'a mut [Folder], id: &str) -> Result<&'a mut Folder, String> {
    folders.iter_mut().find(|folder| folder.id == id).ok_or_else(|| "This folder does not exist any more".into())
}

fn checked(name: &str, folders: &[Folder], except: &str) -> Result<String, String> {
    let name = ui::clean_line(name, 100);
    if name.is_empty() {
        return Err("Please enter a folder name".into());
    }
    let same = |folder: &Folder| folder.id != except && folder.name.trim().to_lowercase() == name.to_lowercase();
    if folders.iter().any(same) {
        return Err(format!("A folder named \"{name}\" already exists"));
    }
    Ok(name)
}

/// Icons that are not in `folder` yet are added to it. Answers their number.
fn fill(folder: &mut Folder, icons: Vec<Icon>) -> usize {
    let mut known: BTreeSet<String> = folder.icons.iter().map(|icon| icon.name.clone()).collect();
    let before = folder.icons.len();
    folder.icons.extend(icons.into_iter().filter(|icon| known.insert(icon.name.clone())));
    folder.icons.len() - before
}

pub async fn create(ctx: &ExtensionContext, label: Label, icons: Vec<Icon>) -> Result<String, String> {
    let mut stamp = chrono::Utc::now().timestamp_millis();
    change(ctx, move |folders| {
        let name = checked(&label.name, folders, "")?;
        while folders.iter().any(|folder| folder.id == format!("folder-{stamp}")) {
            stamp += 1;
        }
        let mut folder = Folder { id: format!("folder-{stamp}"), name: name.clone(), color: label.color, icon: label.icon, icons: vec![] };
        fill(&mut folder, icons);
        folders.push(folder);
        Ok(name)
    })
    .await
}

pub async fn update(ctx: &ExtensionContext, id: String, label: Label) -> Result<String, String> {
    change(ctx, move |folders| {
        let name = checked(&label.name, folders, &id)?;
        let folder = find(folders, &id)?;
        (folder.name, folder.color, folder.icon) = (name.clone(), label.color, label.icon);
        Ok(name)
    })
    .await
}

pub async fn delete(ctx: &ExtensionContext, id: String) -> Result<(), String> {
    change(ctx, move |folders| {
        if id == FAVORITES {
            return Err("Cannot delete Favorites folder".into());
        }
        folders.retain(|folder| folder.id != id);
        Ok(())
    })
    .await
}

/// The name of the folder and how many icons were new to it.
pub async fn add(ctx: &ExtensionContext, id: String, icons: Vec<Icon>) -> Result<(String, usize), String> {
    change(ctx, move |folders| {
        let folder = find(folders, &id)?;
        let added = fill(folder, icons);
        Ok((folder.name.clone(), added))
    })
    .await
}

pub async fn remove(ctx: &ExtensionContext, id: String, name: String) -> Result<(), String> {
    change(ctx, move |folders| {
        find(folders, &id)?.icons.retain(|icon| icon.name != name);
        Ok(())
    })
    .await
}

pub async fn relocate(ctx: &ExtensionContext, from: String, to: String, icon: Icon) -> Result<String, String> {
    change(ctx, move |folders| {
        // Both folders are looked up before anything is taken away.
        find(folders, &to)?;
        find(folders, &from)?.icons.retain(|known| known.name != icon.name);
        let target = find(folders, &to)?;
        fill(target, vec![icon]);
        Ok(target.name.clone())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_always_come_first() {
        let names = |store: Value| parse(&store).unwrap().into_iter().map(|folder| folder.id).collect::<Vec<_>>();
        assert_eq!(names(json!({})), ["favorites"]);
        assert_eq!(names(json!({"folders": [{"id": "a"}, {"id": "b"}, {"id": "favorites"}, {"id": "c"}]})), ["favorites", "a", "b", "c"]);
        assert_eq!(names(json!({"folders": [{"id": "a"}]})), ["favorites", "a"]);
        assert!(parse(&json!({"folders": "x"})).is_err() && parse(&json!({"folders": [5]})).is_err());
    }

    #[test]
    fn folder_names_are_unique() {
        let folders = [Folder { id: "a".into(), name: "Меню".into(), ..Default::default() }];
        assert!(checked("  ", &folders, "").unwrap_err().contains("enter"));
        assert_eq!(checked(" меню ", &folders, "").unwrap_err(), "A folder named \"меню\" already exists");
        assert_eq!(checked(" меню ", &folders, "a").unwrap(), "меню");
        assert!(checked(&"ж".repeat(9000), &folders, "").unwrap().len() <= 100);
    }

    #[test]
    fn an_icon_is_added_once() {
        let icon = |name: &str| Icon { name: name.into(), svg: "<svg/>".into() };
        let mut folder = Folder { icons: vec![icon("a")], ..Default::default() };
        assert_eq!(fill(&mut folder, vec![icon("a"), icon("b"), icon("b")]), 1);
        assert_eq!(folder.icons.len(), 2);
    }
}
