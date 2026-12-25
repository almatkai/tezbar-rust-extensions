//! The folders of Prism Launcher: instances, their servers and their screenshots. Read only.
use super::nbt;
use crate::{kit::{self, array, text}, pictures};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};
use tezbar_port_kit::ui;

/// Folders the launcher uses for itself.
const OWN: [&str; 4] = ["_LAUNCHER_TEMP", "_MMC_TEMP", ".LAUNCHER_TEMP", ".tmp"];
const LOADERS: [(&str, &str); 6] = [
    ("net.minecraftforge", "Forge"),
    ("net.neoforged", "NeoForge"),
    ("net.fabricmc.fabric-loader", "Fabric"),
    ("net.legacyfabric.fabric-loader", "Legacy Fabric"),
    ("org.quiltmc.quilt-loader", "Quilt"),
    ("com.mumfrey.liteloader", "LiteLoader"),
];
/// Bytes of a file that is read into memory.
const LONGEST: u64 = 8 * 1024 * 1024;

fn load(path: &Path) -> Option<Vec<u8>> {
    let known = fs::metadata(path).ok()?;
    (known.is_file() && known.len() <= LONGEST).then(|| fs::read(path).ok()).flatten()
}

/// A value of `instance.cfg`. Characters beyond ASCII may be written as `\x411`.
fn plain(raw: &str) -> String {
    let raw = raw.trim();
    let mut rest = raw.strip_prefix('"').and_then(|inner| inner.strip_suffix('"')).unwrap_or(raw).chars().peekable();
    let mut units: Vec<u16> = vec![];
    while let Some(c) = rest.next() {
        let c = if c == '\\' {
            match rest.next() {
                Some('x') => {
                    let mut code = 0u32;
                    while let Some(digit) = rest.peek().and_then(|c| c.to_digit(16)) {
                        code = (code << 4 | digit) & 0xffff;
                        rest.next();
                    }
                    units.push(u16::try_from(code).unwrap_or_default());
                    continue;
                }
                Some('n' | 'r' | 't') => ' ',
                Some(other) => other,
                None => break,
            }
        } else {
            c
        };
        units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
    ui::clean_line(&String::from_utf16_lossy(&units), 200)
}

/// The keys of the section General. Old files have no sections.
fn config(raw: &str) -> HashMap<&str, String> {
    let (mut general, mut found) = (true, HashMap::new());
    for line in raw.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[') {
            general = section.trim_end_matches(']').eq_ignore_ascii_case("general");
        } else if let Some((key, value)) = line.split_once('=').filter(|_| general) {
            found.insert(key.trim(), plain(value));
        }
    }
    found
}

/// Version of the game, and name and version of the loader. Empty when unknown.
fn version(pack: Option<&Value>, intended: &str) -> (String, &'static str, String) {
    let Some(pack) = pack else { return (intended.to_owned(), "", String::new()) };
    let parts = array(&pack["components"]);
    let number = |part: &Value| [text(part, "version"), text(part, "cachedVersion")].into_iter().find(|s| !s.is_empty()).map(|s| ui::clean_line(s, 60));
    let game = parts.iter().find(|part| part["uid"] == "net.minecraft").and_then(number);
    let loader = parts.iter().find_map(|part| LOADERS.iter().find(|(uid, _)| part["uid"] == *uid).map(|(_, name)| (*name, number(part).unwrap_or_default())));
    let (loader, build) = loader.unwrap_or(("Vanilla", String::new()));
    (game.unwrap_or_else(|| intended.to_owned()), loader, build)
}

/// The folder of the game inside an instance.
pub fn game(root: &Path, id: &str) -> Option<PathBuf> {
    ["minecraft", ".minecraft"].iter().map(|name| root.join(id).join(name)).find(|folder| folder.is_dir())
}

pub fn icon(root: &Path, id: &str) -> Option<String> {
    let file = |name: &str| load(&root.join(id).join(name).join("icon.png"));
    pictures::icon(&file("minecraft").or_else(|| file(".minecraft"))?)
}

fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|end| ["png", "jpg", "jpeg"].iter().any(|known| end.eq_ignore_ascii_case(known)))
}

fn pictures_of(root: &Path, id: &str) -> impl Iterator<Item = fs::DirEntry> {
    let folder = game(root, id).and_then(|game| fs::read_dir(game.join("screenshots")).ok());
    folder.into_iter().flatten().flatten().filter(|entry| is_picture(&entry.path()))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Only {
    All,
    WithServers,
    WithPictures,
}

/// The instances. A folder without a readable `instance.cfg` is none.
pub fn all(root: &Path, favorites: &[String], only: Only) -> io::Result<Vec<Value>> {
    let mut found = vec![];
    for entry in fs::read_dir(root)?.flatten() {
        let Ok(id) = entry.file_name().into_string() else { continue };
        if OWN.contains(&id.as_str()) {
            continue;
        }
        let Some(raw) = load(&entry.path().join("instance.cfg")) else { continue };
        let wanted = match only {
            Only::All => true,
            Only::WithServers => ["minecraft", ".minecraft"].iter().any(|name| entry.path().join(name).join("servers.dat").is_file()),
            Only::WithPictures => pictures_of(root, &id).next().is_some(),
        };
        if !wanted {
            continue;
        }
        let raw = String::from_utf8_lossy(&raw);
        let config = config(&raw);
        let of = |key: &str| config.get(key).filter(|value| !value.is_empty());
        let pack = load(&entry.path().join("mmc-pack.json")).and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
        let (game, loader, build) = version(pack.as_ref(), of("IntendedVersion").map_or("", String::as_str));
        found.push(json!({
            "id": id, "name": of("name").unwrap_or(&id), "version": game, "loader": loader, "build": build,
            "favorite": favorites.contains(&id), "icon": icon(root, &id),
        }));
    }
    sort(&mut found);
    Ok(found)
}

/// Favorites first, then by name.
pub fn sort(rows: &mut [Value]) {
    rows.sort_by_cached_key(|row| (row["favorite"] != true, text(row, "name").to_lowercase()));
}

/// The server list of an instance.
pub fn servers(root: &Path, id: &str) -> Vec<Value> {
    let saved = game(root, id).and_then(|game| nbt::read(&load(&game.join("servers.dat"))?)).unwrap_or_default();
    let row = |(index, server): (usize, &Value)| {
        let name = kit::line(server, "name");
        let picture: String = text(server, "icon").split_ascii_whitespace().collect();
        json!({
            "name": if name.is_empty() { format!("Server {}", index + 1) } else { name },
            "address": kit::line(server, "ip"), "instance": id, "icon": STANDARD.decode(picture).ok().and_then(|raw| pictures::icon(&raw)),
        })
    };
    array(&saved["servers"]).iter().take(500).enumerate().map(row).collect()
}

/// The screenshots of an instance, newest first.
pub fn screenshots(root: &Path, id: &str) -> Vec<Value> {
    let mut found: Vec<(SystemTime, Value)> = pictures_of(root, id)
        .filter_map(|entry| {
            let (path, known) = (entry.path(), entry.metadata().ok()?);
            let time = known.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let stamp = time.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |time| time.as_secs());
            let about = json!({"path": path.to_str()?, "name": path.file_stem()?.to_str()?, "stamp": format!("{stamp}-{}", known.len())});
            known.is_file().then_some((time, about))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| text(&b.1, "name").cmp(text(&a.1, "name"))));
    found.into_iter().map(|(_, about)| about).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_as_the_launcher_wrote_them() {
        let raw = "\u{feff}[General]\nConfigVersion=1.2\nname=\"\\x41c\\x438\\x440 \\\"1\\\"\"\niconKey=default\n[Other]\nname=wrong\n";
        assert_eq!(config(raw)["name"], "Мир \"1\"");
        assert_eq!(config("name=Old One\nIntendedVersion=1.7.10")["IntendedVersion"], "1.7.10");
        assert_eq!(plain("\"\\xd83d\\xde00 a\\\\b\""), "😀 a\\b");
        assert_eq!((plain("\\"), plain("\""), plain("\\x")), (String::new(), "\"".into(), String::new()));
    }

    #[test]
    fn versions_come_from_the_pack_first() {
        let pack = json!({"components": [{"uid": "org.lwjgl"}, {"uid": "net.fabricmc.fabric-loader", "cachedVersion": "0.16"}, {"uid": "net.minecraft", "version": "1.21"}]});
        assert_eq!(version(Some(&pack), "1.0"), ("1.21".into(), "Fabric", "0.16".into()));
        assert_eq!(version(Some(&json!({"components": 5})), "1.0"), ("1.0".into(), "Vanilla", String::new()));
        assert_eq!(version(None, "1.0"), ("1.0".into(), "", String::new()));
    }

    #[test]
    fn only_real_instances_are_listed() {
        let root = tempfile::tempdir().unwrap();
        let at = |path: &str| root.path().join(path);
        for (id, name) in [("b", "beta"), ("a", "Alpha"), ("z", "Zeta"), (".tmp", "hidden")] {
            fs::create_dir_all(at(id).join("minecraft/screenshots")).unwrap();
            fs::write(at(id).join("instance.cfg"), format!("[General]\nname={name}")).unwrap();
        }
        fs::create_dir(at("no instance")).unwrap();
        fs::write(at("instgroups.json"), "{}").unwrap();
        fs::write(at("b/minecraft/screenshots/1.PNG"), "x").unwrap();
        fs::write(at("b/minecraft/screenshots/notes.txt"), "x").unwrap();
        fs::write(at("a/minecraft/servers.dat"), "broken").unwrap();
        let names = |only| all(root.path(), &["z".into()], only).unwrap().iter().map(|row| text(row, "name").to_owned()).collect::<Vec<_>>();
        assert_eq!(names(Only::All), ["Zeta", "Alpha", "beta"]);
        assert_eq!((names(Only::WithServers), names(Only::WithPictures)), (vec!["Alpha".to_owned()], vec!["beta".to_owned()]));
        assert!(servers(root.path(), "a").is_empty() && servers(root.path(), "b").is_empty());
        assert_eq!(screenshots(root.path(), "b")[0]["name"], "1");
        assert!(all(&at("missing"), &[], Only::All).is_err());
    }
}
