//! Hashes of files and texts.
use crate::kit::{self, text, After, App, Fault, Row, View};
use serde_json::{json, Value};
use sha2::digest::DynDigest;
use std::{fs::File, io::Read, path::Path};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TRAY: &str = "menubar";
/// Shown for every file and text.
const COMMON: [&str; 4] = ["md5", "sha1", "sha256", "sha512"];
/// Section, value and name.
const ALGORITHMS: [(&str, &str, &str); 13] = [
    ("MD5", "md5", "MD5"),
    ("SHA-1", "sha1", "SHA-1"),
    ("SHA-2 Family", "sha224", "SHA-224"),
    ("SHA-2 Family", "sha256", "SHA-256"),
    ("SHA-2 Family", "sha384", "SHA-384"),
    ("SHA-2 Family", "sha512", "SHA-512"),
    ("SHA-3 Family", "sha3-224", "SHA3-224"),
    ("SHA-3 Family", "sha3-256", "SHA3-256"),
    ("SHA-3 Family", "sha3-384", "SHA3-384"),
    ("SHA-3 Family", "sha3-512", "SHA3-512"),
    ("BLAKE2", "blake2b512", "BLAKE2b-512"),
    ("BLAKE2", "blake2s256", "BLAKE2s-256"),
    ("Other", "ripemd160", "RIPEMD-160"),
];

struct Checksum;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != TRAY {
        return kit::serve(&Checksum, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    show_menu(ctx).await?;
    if let Err(error) = retain(ctx).await {
        // Without the lease the item would vanish with this process.
        let _ = ctx.host("host.tray.remove", json!({"resourceId": TRAY})).await;
        return Err(error);
    }
    Ok(sdk::no_view(if cfg!(windows) { "Checksum is now in the notification area" } else { "Checksum is now in the menu bar" }))
}

// ---------------------------------------------------------------- menu bar

async fn show_menu(ctx: &ExtensionContext) -> Result<(), String> {
    let items = json!([
        {"id": "verify", "title": "Verify File Checksum", "commandName": "checksum"},
        {"id": "line-1", "title": "-", "kind": "separator"},
        {"id": "file", "title": "Calculate File Hash", "commandName": "hashfile"},
        {"id": "text", "title": "Calculate Text Hash", "commandName": "hashtext"},
        {"id": "line-2", "title": "-", "kind": "separator"},
        {"id": "remove", "title": "Remove This Item"},
    ]);
    let menu = json!({"resourceId": TRAY, "title": "", "tooltip": "Checksum Tools", "icon": "resources/icon.png", "items": items});
    ui::checked(ctx.host("host.tray.set", menu).await?, "Tezbar could not show the item").map(|_| ())
}

async fn retain(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": TRAY, "durable": true, "data": {}})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the item running. Try again.".into()) }
}

/// The app restarted and hands the lease back.
pub async fn activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != TRAY {
        return Err("Unknown background key".into());
    }
    retain(ctx).await?;
    show_menu(ctx).await?;
    Ok(json!(true))
}

pub async fn event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != TRAY || params["actionId"] != "remove" {
        return Err("That entry is no longer available".into());
    }
    let released = ctx.host("host.background.release", json!({"key": TRAY})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    ctx.host("host.tray.remove", json!({"resourceId": TRAY})).await?;
    Ok(json!(true))
}

// ---------------------------------------------------------------- hashes

fn hasher(name: &str) -> Option<Box<dyn DynDigest>> {
    Some(match name {
        "md5" => Box::<md5::Md5>::default(),
        "sha1" => Box::<sha1::Sha1>::default(),
        "sha224" => Box::<sha2::Sha224>::default(),
        "sha256" => Box::<sha2::Sha256>::default(),
        "sha384" => Box::<sha2::Sha384>::default(),
        "sha512" => Box::<sha2::Sha512>::default(),
        "sha3-224" => Box::<sha3::Sha3_224>::default(),
        "sha3-256" => Box::<sha3::Sha3_256>::default(),
        "sha3-384" => Box::<sha3::Sha3_384>::default(),
        "sha3-512" => Box::<sha3::Sha3_512>::default(),
        "blake2b512" => Box::<blake2::Blake2b512>::default(),
        "blake2s256" => Box::<blake2::Blake2s256>::default(),
        "ripemd160" => Box::<ripemd::Ripemd160>::default(),
        _ => return None,
    })
}

/// The number of bytes read and one hash for every name.
fn digest(mut source: impl Read, names: &[String]) -> Result<(u64, Vec<String>), String> {
    let mut hashers = names.iter().map(|name| hasher(name).ok_or("Unknown hash algorithm")).collect::<Result<Vec<_>, _>>()?;
    let mut buffer = vec![0u8; 1 << 20];
    let mut size = 0;
    loop {
        let count = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("The file could not be read to its end".into()),
        };
        size += count as u64;
        for hasher in &mut hashers {
            hasher.update(&buffer[..count]);
        }
    }
    let hex = |hasher: Box<dyn DynDigest>| hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((size, hashers.into_iter().map(hex).collect()))
}

/// The chosen algorithm first when it is not one of the common ones.
fn names(chosen: &str) -> Vec<String> {
    let extra = Some(chosen).filter(|one| !COMMON.contains(one));
    extra.into_iter().chain(COMMON).map(str::to_owned).collect()
}

/// Name, size in megabytes and hashes of a file.
async fn file_hashes(path: String, names: Vec<String>) -> Result<(String, String, Vec<String>), Fault> {
    let work = move || {
        let path = Path::new(&path);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let file = File::open(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!("“{name}” does not exist any more"),
            std::io::ErrorKind::PermissionDenied => format!("You may not read “{name}”, or it is a folder"),
            _ => format!("“{name}” could not be opened"),
        })?;
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(format!("“{name}” is not a file"));
        }
        let (size, hashes) = digest(file, &names)?;
        Ok((name, format!("{:.2}", size as f64 / 1024.0 / 1024.0), hashes))
    };
    let done = tokio::task::spawn_blocking(work).await.map_err(|_| "The file could not be read")?;
    done.map_err(|error: String| Fault::titled("Could Not Read the File", error))
}

fn picked(values: &Value) -> Result<String, Fault> {
    let path = values["file"].as_str().or(values["file"][0].as_str()).unwrap_or_default();
    if path.is_empty() { Err(Fault::titled("No File", "Choose a file first")) } else { Ok(path.to_owned()) }
}

fn algorithm_field() -> Value {
    let mut node = kit::field("Dropdown", "dropdown", "Hash Algorithm", json!("sha256"), json!({}));
    let mut sections: Vec<Value> = vec![];
    for (section, value, title) in ALGORITHMS {
        let item = ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
        match sections.last_mut().filter(|last| last["props"]["title"] == section).and_then(|last| last["children"].as_array_mut()) {
            Some(items) => items.push(item),
            None => sections.push(ui::node("Form.Dropdown.Section", json!({"title": section}), vec![item])),
        }
    }
    node["children"] = json!(sections);
    node
}

fn file_field() -> Value {
    kit::field("FilePicker", "file", "Select File", json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true}))
}

impl App for Checksum {
    fn home(&self, command: &str) -> Value {
        json!({"kind": command})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "hashes" => {
                let head = Row { id: "source", title: text(screen, "label"), subtitle: text(screen, "source"), icon: kit::icon("document", "secondary"), ..Row::default() };
                let mut rows = vec![head.build()];
                for pair in kit::array(&screen["hashes"]) {
                    let (name, hash) = (pair[0].as_str().unwrap_or_default(), pair[1].as_str().unwrap_or_default());
                    let actions = vec![kit::copy(view, "Copy Hash", hash, &format!("{name} Hash Copied")), view.action("Back to Form", "back", Value::Null)];
                    rows.push(Row { id: name, title: name, subtitle: hash, icon: kit::icon("key", "yellow"), actions, ..Row::default() }.build());
                }
                (text(screen, "title").to_owned(), kit::list(rows, json!({})))
            }
            "checksum" => {
                let mut children = vec![
                    kit::field("TextField", "textfield", "Expected Checksum", json!(""), json!({"placeholder": "Paste the hash value you were given"})),
                    file_field(),
                    algorithm_field(),
                ];
                if let Some(result) = screen["result"].as_str() {
                    children.push(kit::describe("Result", result));
                }
                ("Verify File Checksum".into(), kit::form(children, vec![view.submit("Verify Checksum", "verify", Value::Null)]))
            }
            "hashfile" => ("Get File Hash".into(), kit::form(vec![file_field(), algorithm_field()], vec![view.submit("Calculate Hash", "file", Value::Null)])),
            _ => {
                let input = kit::field("TextArea", "textfield", "Text to Hash", json!(""), json!({"placeholder": "The hash is made of exactly this text"}));
                ("Get Text Hash".into(), kit::form(vec![input, algorithm_field()], vec![view.submit("Calculate Hash", "text", Value::Null)]))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let chosen = Some(text(values, "dropdown")).filter(|name| !name.is_empty()).unwrap_or("sha256").to_owned();
        if verb == "verify" {
            screen["result"] = Value::Null;
            let expected = text(values, "textfield").trim().to_lowercase();
            if expected.is_empty() {
                return Err(Fault::titled("No Checksum", "Enter the expected checksum"));
            }
            let (name, size, hashes) = file_hashes(picked(values)?, vec![chosen]).await?;
            let actual = hashes.into_iter().next().unwrap_or_default();
            if actual == expected {
                screen["result"] = json!(format!("✓ The checksums match. {name} ({size} MB) is verified."));
                return Ok(After::Said(format!("Checksums Match: {name} ({size} MB) is verified")));
            }
            let expected = ui::clean_line(&expected, 300);
            screen["result"] = json!(format!("✗ The checksums do not match. {name} ({size} MB)\nExpected: {expected}\nActual: {actual}"));
            return Err(Fault::titled("Checksums Do Not Match", format!("Expected {expected}, actual {actual}")));
        }
        let names = names(&chosen);
        let (label, title, source, hashes) = if verb == "file" {
            let (name, size, hashes) = file_hashes(picked(values)?, names.clone()).await?;
            ("File Information", format!("Hashes for {name}"), format!("{name} • {size} MB"), hashes)
        } else {
            let raw = text(values, "textfield");
            if raw.trim().is_empty() {
                return Err(Fault::titled("No Text", "Enter some text to hash"));
            }
            let start: String = raw.chars().take(50).collect();
            let dots = if start.len() < raw.len() { "…" } else { "" };
            let (_, hashes) = digest(raw.as_bytes(), &names)?;
            ("Original Text", "Text Hashes".into(), format!("{start}{dots} • {} characters", raw.chars().count()), hashes)
        };
        let pairs: Vec<(String, String)> = names.iter().map(|name| name.to_uppercase()).zip(hashes).collect();
        let wanted = chosen.to_uppercase();
        let hash = pairs.iter().find(|(name, _)| *name == wanted).map(|(_, hash)| hash.as_str()).unwrap_or_default();
        kit::copy_text(ctx, hash).await?;
        let said = format!("{wanted} Hash Copied: {source}");
        // The setting is on unless it was turned off.
        if payload["preferences"]["popRootAfterSubmit"] != false {
            return Ok(After::Left(said));
        }
        Ok(After::Push(json!({"kind": "hashes", "label": label, "title": title, "source": source, "hashes": pairs}), said))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_hashes() {
        // Published test values for "abc" and for the empty text.
        for (name, value) in [
            ("md5", "900150983cd24fb0d6963f7d28e17f72"),
            ("sha1", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            ("sha224", "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"),
            ("sha256", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            ("sha3-256", "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"),
            ("blake2s256", "508c5e8c327c14e2e1a72ba34eeb452f37458b209ed63a294d999b4c86675982"),
            ("ripemd160", "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc"),
        ] {
            assert_eq!(digest("abc".as_bytes(), &[name.into()]).unwrap(), (3, vec![value.to_owned()]), "{name}");
        }
        assert_eq!(digest("".as_bytes(), &["md5".into()]).unwrap().1, ["d41d8cd98f00b204e9800998ecf8427e"]);
    }

    #[test]
    fn every_choice_works_and_has_its_length() {
        for (_, name, _) in ALGORITHMS {
            let bits = match name {
                "md5" => 128,
                "sha1" | "ripemd160" => 160,
                _ => name[name.len() - 3..].parse::<usize>().unwrap(),
            };
            assert_eq!(digest("Привет 👋".as_bytes(), &[name.into()]).unwrap().1[0].len(), bits / 4, "{name}");
        }
        assert!(digest("".as_bytes(), &["crc".into()]).is_err());
    }

    #[test]
    fn a_long_source_is_read_in_parts() {
        let long = vec![b'a'; 1_000_000 * 3];
        let whole = digest(long.as_slice(), &["sha1".into()]).unwrap();
        assert_eq!(whole.0, 3_000_000);
        let million = digest(&long[..1_000_000], &["sha1".into()]).unwrap();
        assert_eq!(million.1, ["34aa973cd4c4daa4f61eeb2bdbad27316534016f"]);
    }

    #[test]
    fn the_chosen_one_is_first_only_when_uncommon() {
        assert_eq!(names("sha1"), COMMON);
        assert_eq!(names("ripemd160")[..2], ["ripemd160", "md5"]);
        assert_eq!(picked(&json!({"file": ["/a"]})), Ok("/a".into()));
        assert_eq!(picked(&json!({"file": "/a"})), Ok("/a".into()));
        assert!(picked(&json!({"file": []})).is_err());
    }
}
