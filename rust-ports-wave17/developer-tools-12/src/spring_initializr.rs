//! A new Spring Boot project from start.spring.io, saved as the ZIP file the service makes.
use crate::{files, kit::{self, chosen, given, text, After, App, Fault, Page, View}};
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SITE: &str = "https://start.spring.io";
const SERVICE: &str = "Spring Initializr";
/// A new project is about 100 KB. These limits only keep out what cannot be one.
const DOWNLOAD: usize = 30 * 1024 * 1024;
const UNPACKED: u64 = 200 * 1024 * 1024;
const ENTRIES: usize = 10_000;

/// Id and title of the choices that the service describes.
const CHOICES: [(&str, &str); 5] = [("type", "Project Type"), ("language", "Language"), ("bootVersion", "Spring Boot Version"), ("packaging", "Packaging"), ("javaVersion", "Java Version")];
/// Id, title, example and whether the example is filled in.
const TEXTS: [(&str, &str, &str, bool); 5] = [
    ("groupId", "Group ID", "com.example", true),
    ("artifactId", "Artifact ID", "demo", true),
    ("name", "Name", "demo", true),
    ("description", "Description", "Demo project for Spring Boot", false),
    ("packageName", "Package Name", "com.example.demo", true),
];

/// What the form needs of the description that the service gives of itself.
fn options(answer: &Value) -> Result<Value, Fault> {
    let pair = |value: &Value, before: &str| {
        let (id, name) = (text(value, "id"), ui::clean_line(text(value, "name"), 200));
        (!id.is_empty()).then(|| json!([id, format!("{before}{name}")]))
    };
    let mut kept = json!({});
    for (id, _) in CHOICES {
        let values: Vec<Value> = kit::array(&answer[id]["values"]).iter().filter_map(|value| pair(value, "")).take(200).collect();
        if values.is_empty() {
            return Err(kit::unreadable(SERVICE));
        }
        kept[id] = json!({"default": answer[id]["default"], "options": values});
    }
    let groups = kit::array(&answer["dependencies"]["values"]).iter();
    let dependencies = groups.flat_map(|group| {
        let name = format!("{}: ", ui::clean_line(text(group, "name"), 200));
        kit::array(&group["values"]).iter().filter_map(move |value| pair(value, &name))
    });
    kept["dependencies"] = dependencies.take(2000).collect();
    Ok(kept)
}

fn number(bytes: &[u8], at: usize, size: usize) -> Option<usize> {
    let bytes = bytes.get(at..at.checked_add(size)?)?;
    bytes.iter().rev().try_fold(0usize, |sum, byte| sum.checked_mul(256)?.checked_add(usize::from(*byte)))
}

/// A path that stays inside the folder where the archive is unpacked.
fn stays_inside(name: &str) -> bool {
    let plain = !name.is_empty() && name.len() <= 1000 && !name.starts_with('/') && !name.contains(['\\', ':']) && !name.contains(char::is_control);
    plain && name.split('/').all(|part| part != ".." && part != ".")
}

/// Reads the table of contents at the end of a ZIP file and answers the number of its entries.
fn checked_archive(bytes: &[u8]) -> Result<usize, String> {
    let broken = || "The service did not send a proper ZIP file".to_owned();
    let last = bytes.len().checked_sub(22).ok_or_else(broken)?;
    let end = (last.saturating_sub(65_535)..=last).rev().find(|at| bytes[*at..].starts_with(b"PK\x05\x06")).ok_or_else(broken)?;
    let field = |at: usize, size: usize| number(bytes, at, size).ok_or_else(broken);
    let (count, mut at, mut total) = (field(end + 10, 2)?, field(end + 16, 4)?, 0u64);
    if count == 0 || count > ENTRIES || !bytes.starts_with(b"PK\x03\x04") {
        return Err(broken());
    }
    for _ in 0..count {
        if at >= end || !bytes[at..].starts_with(b"PK\x01\x02") {
            return Err(broken());
        }
        total = total.saturating_add(u64::try_from(field(at + 24, 4)?).unwrap_or(u64::MAX));
        let (name, extra, comment) = (field(at + 28, 2)?, field(at + 30, 2)?, field(at + 32, 2)?);
        let name_at = at + 46;
        let path = bytes.get(name_at..name_at + name).and_then(|name| std::str::from_utf8(name).ok()).ok_or_else(broken)?;
        // The upper half of the attributes holds the file type of Unix; 0o12 is a link.
        let link = field(at + 38, 4)? >> 28 == 0o12;
        if link || !stays_inside(path) {
            return Err("The archive holds a path that leads out of its folder, so it was not saved".into());
        }
        at = name_at + name + extra + comment;
    }
    if total > UNPACKED {
        return Err("The archive would unpack to more than 200 MB, so it was not saved".into());
    }
    Ok(count)
}

struct Spring<'a>(&'a Value);

impl Spring<'_> {
    async fn generate(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let artifact = given(payload, "artifactId").to_owned();
        if artifact.is_empty() {
            return Err(kit::invalid(screen, payload, &[("artifactId", "The file is named after the Artifact ID".into())]));
        }
        kit::typed(screen, payload);
        // The folder comes first: without one there is nothing to generate for.
        let folder = files::expand(match text(self.0, "outputDirectory") {
            "" => "~/Downloads",
            folder => folder,
        });
        let known = folder.clone();
        if !folder.is_absolute() || !kit::blocking(move || known.is_dir()).await? {
            return Err(Fault::setup("Output Folder Not Found", format!("{} is not a folder. Choose another one in the settings.", ui::clean_line(&folder.to_string_lossy(), 300)), None));
        }
        let dependencies = chosen(payload, "dependencies").join(",");
        let mut pairs: Vec<(&str, &str)> = CHOICES.iter().map(|(id, _)| *id).chain(TEXTS.iter().map(|(id, ..)| *id)).map(|id| (id, given(payload, id))).collect();
        pairs.push(("dependencies", &dependencies));
        let reply = kit::read(|| Request::get(kit::address(&format!("{SITE}/starter.zip"), &pairs)).limit(DOWNLOAD).timeout(45)).await?;
        if !reply.ok() {
            // The service names what it does not accept.
            let reason = reply.json().map(|body| ui::clean_line(text(&body, "message"), 300)).unwrap_or_default();
            return Err(match kit::judge(reply, SERVICE) {
                Err(fault) if reason.is_empty() => fault,
                _ => Fault::titled("Project Not Generated", reason),
            });
        }
        let (place, stem) = (folder.clone(), files::safe_stem(&artifact));
        let saved = kit::blocking(move || {
            checked_archive(&reply.body)?;
            files::save(&place, &stem, "zip", &reply.body)
        });
        let saved = saved.await?.map_err(|error| Fault::titled("Project Not Saved", error))?;
        Ok(self.finish(ctx, &folder, &saved).await)
    }

    /// The project is saved. A step that fails here is told, but it is no failure of the project.
    async fn finish(&self, ctx: &ExtensionContext, folder: &Path, saved: &Path) -> After {
        let mut message = format!("Saved to {}", ui::clean_line(&saved.to_string_lossy(), 500));
        if self.0["openOutputDirectory"] != false {
            let opened = sdk::open(ctx, &folder.to_string_lossy()).await.and_then(|reply| ui::checked(reply, ""));
            if opened.is_err() {
                message.push_str(". The folder could not be opened");
            }
        }
        if self.0["popToRootAfterGenerate"] != false && ctx.pop_to_root(false).await.is_ok() {
            return After::Reply(ui::hud(&format!("Project Downloaded: {message}")));
        }
        After::Said("Project Downloaded".into(), message)
    }
}

impl App for Spring<'_> {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let reply = kit::read(|| Request::get(SITE).header("Accept", "application/vnd.initializr.v2.2+json")).await?;
        screen["options"] = options(&kit::judge(reply, SERVICE)?)?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let known = &screen["options"];
        let choice = |(id, title): (&str, &str)| kit::field("Dropdown", id, title, screen, known[id]["default"].clone(), json!({"options": known[id]["options"]}));
        let separator = || ui::node("Form.Separator", json!({}), vec![]);
        let mut fields = vec![kit::describe("", "Create a new Spring Boot project")];
        fields.extend(CHOICES[..3].iter().copied().map(choice));
        fields.push(separator());
        fields.extend(TEXTS.iter().map(|(id, title, example, filled)| kit::field("TextField", id, title, screen, json!(if *filled { example } else { "" }), json!({"placeholder": example}))));
        fields.push(separator());
        fields.extend(CHOICES[3..].iter().copied().map(choice));
        fields.push(separator());
        fields.push(kit::field("TagPicker", "dependencies", "Dependencies", screen, json!([]), json!({"options": known["dependencies"]})));
        let mut ids = vec![view.submit("Generate Project", "generate", Value::Null)];
        kit::link(view, &mut ids, "Open Spring Initializr", SITE);
        Page::new("Spring Initializr", kit::form(fields, ids))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "generate" => self.generate(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Spring(&payload["preferences"]), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ZIP file with empty entries that claim `size` bytes.
    fn archive(names: &[&str], size: u32, attributes: u32) -> Vec<u8> {
        let mut bytes = b"PK\x03\x04".to_vec();
        bytes.resize(30, 0);
        let start = bytes.len() as u32;
        for name in names {
            let mut entry = b"PK\x01\x02".to_vec();
            entry.resize(46, 0);
            entry[24..28].copy_from_slice(&size.to_le_bytes());
            entry[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
            entry[38..42].copy_from_slice(&attributes.to_le_bytes());
            bytes.extend(entry);
            bytes.extend(name.as_bytes());
        }
        let length = bytes.len() as u32 - start;
        bytes.extend(b"PK\x05\x06\0\0\0\0\0\0");
        bytes.extend((names.len() as u16).to_le_bytes());
        bytes.extend(length.to_le_bytes());
        bytes.extend(start.to_le_bytes());
        bytes.extend([0, 0]);
        bytes
    }

    #[test]
    fn only_harmless_archives_are_saved() {
        assert_eq!(checked_archive(&archive(&["demo/", "demo/pom.xml", "демо/a..b"], 10, 0o100644 << 16)), Ok(3));
        for name in ["../a", "a/../../b", "/etc/x", "C:\\x", "a\\..\\b", "c:x", "", "a\nb", "./a"] {
            assert!(checked_archive(&archive(&["ok", name], 0, 0)).unwrap_err().contains("leads out"), "{name:?}");
        }
        assert!(checked_archive(&archive(&["a"], 0, 0o120777 << 16)).unwrap_err().contains("leads out"));
        assert!(checked_archive(&archive(&["a", "b"], 150 * 1024 * 1024, 0)).unwrap_err().contains("200 MB"));
        let good = archive(&["a", "bb"], 1, 0);
        for broken in [&b""[..], b"<html></html> a page that is long enough", &good[..good.len() - 1], &good[4..], &archive(&[], 0, 0)] {
            assert!(checked_archive(broken).unwrap_err().contains("proper ZIP"));
        }
        // No cut and no changed byte may stop the program.
        for at in 0..good.len() {
            let mut damaged = good.clone();
            damaged[at] = 0xff;
            let _ = (checked_archive(&damaged), checked_archive(&good[..at]));
        }
    }

    #[test]
    fn the_description_of_the_service_becomes_choices() {
        let one = json!({"default": "a", "values": [{"id": "a", "name": "A"}, {"name": "no id"}]});
        let mut answer = json!({"dependencies": {"values": [{"name": "Web", "values": [{"id": "web", "name": "Spring Web"}]}, {}]}});
        for (id, _) in CHOICES {
            answer[id] = one.clone();
        }
        let found = options(&answer).unwrap();
        assert_eq!((&found["type"]["options"], &found["dependencies"]), (&json!([["a", "A"]]), &json!([["web", "Web: Spring Web"]])));
        answer["language"] = json!([]);
        assert!(options(&answer).is_err() && options(&json!(null)).is_err());
    }
}
