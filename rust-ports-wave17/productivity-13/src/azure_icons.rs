//! Azure Icons: Microsoft's icons of the Azure services, copied as SVG files.
//!
//! The icons come from Microsoft's own archive and not with Tezbar. They are loaded once, after the
//! user has agreed to the terms, and stay in the private folder of the extension.
use crate::kit::{self, Panel, Step, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    io::Read,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const ARCHIVE: &str = "https://arch-center.azureedge.net/icons/Azure_Public_Service_Icons_V25.zip";
const TERMS: &str = "https://learn.microsoft.com/en-us/azure/architecture/icons/";
/// The folder of this version of the archive.
const FOLDER: &str = "icons-v25";
const MOST_ARCHIVE: usize = 16 * 1024 * 1024;
const MOST_ICON: u64 = 512 * 1024;
const MOST_TOTAL: u64 = 32 * 1024 * 1024;
const MOST_FILES: usize = 5000;
const PAGE: usize = 60;
/// The app takes screens of up to 2 MB, and the pictures are part of the screen.
const MOST_SHOWN: usize = 1_400_000;

#[derive(Clone, Debug, PartialEq)]
struct Icon {
    name: String,
    folder: String,
    file: String,
}

/// "00028-icon-service-Batch-AI.svg" is "Batch AI".
fn name(file: &str) -> String {
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let digits = stem.chars().take_while(char::is_ascii_digit).count();
    let mark = "-icon-service-";
    let service = stem.get(digits..digits + mark.len()).filter(|found| digits > 0 && found.eq_ignore_ascii_case(mark));
    let rest = service.and_then(|_| stem.get(digits + mark.len()..)).filter(|rest| !rest.is_empty());
    rest.unwrap_or(stem).replace('-', " ")
}

/// A part of a path in the archive that can be a file name on every system.
fn harmless(part: &str) -> bool {
    !part.trim_matches([' ', '.']).is_empty() && part.len() <= 200 && !part.ends_with([' ', '.']) && !part.chars().any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c))
}

/// Writes the icons of the archive into `folder`.
fn unpack(archive: &[u8], folder: &Path) -> Result<(), String> {
    let damaged = "The icon archive could not be read. Try again later.";
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(archive)).map_err(|_| damaged)?;
    if archive.len() > MOST_FILES {
        return Err("The icon archive has more files than expected".into());
    }
    let (mut total, mut written) = (0, 0);
    for at in 0..archive.len() {
        let entry = archive.by_index(at).map_err(|_| damaged)?;
        let path = entry.name().to_owned();
        let mut parts = path.rsplit('/');
        let (Some(file), Some(group)) = (parts.next(), parts.next()) else { continue };
        if !entry.is_file() || !file.to_ascii_lowercase().ends_with(".svg") || !harmless(file) || !harmless(group) {
            continue;
        }
        let mut bytes = vec![];
        entry.take(MOST_ICON + 1).read_to_end(&mut bytes).map_err(|_| damaged)?;
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        total += size;
        if size > MOST_ICON || total > MOST_TOTAL {
            return Err("The icon archive is larger than expected".into());
        }
        let full = "The icons could not be saved on this computer";
        std::fs::create_dir_all(folder.join(group)).map_err(|_| full)?;
        std::fs::write(folder.join(group).join(file), bytes).map_err(|_| full)?;
        written += 1;
    }
    if written == 0 { Err("The icon archive holds no icons any more".into()) } else { Ok(()) }
}

/// Puts the finished folder into place. Half a set of icons never appears.
fn install(archive: &[u8], data: &Path) -> Result<(), String> {
    let failed = "The icons could not be saved on this computer";
    std::fs::create_dir_all(data).map_err(|_| failed)?;
    let fresh = tempfile::Builder::new().prefix("icons-").tempdir_in(data).map_err(|_| failed)?;
    unpack(archive, fresh.path())?;
    let place = data.join(FOLDER);
    if place.is_dir() {
        return Ok(());
    }
    std::fs::rename(fresh.path(), place).map_err(|_| failed.into())
}

fn names_in(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().filter_map(Result::ok);
    let mut names: Vec<String> = entries.filter_map(|entry| entry.file_name().into_string().ok()).take(MOST_FILES).collect();
    names.sort();
    names
}

/// The icons in the order of their folders. Of several with one name the first counts.
fn icons(root: &Path) -> Vec<Icon> {
    let (mut icons, mut seen) = (vec![], HashSet::new());
    for folder in names_in(root) {
        for file in names_in(&root.join(&folder)).into_iter().filter(|file| file.to_ascii_lowercase().ends_with(".svg")) {
            let name = name(&file);
            if seen.insert(name.clone()) {
                icons.push(Icon { name, folder: folder.clone(), file });
            }
        }
    }
    icons
}

fn place(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join(FOLDER)
}

async fn download(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = Request::get(ARCHIVE).limit(MOST_ARCHIVE).timeout(120).send().await?;
    if reply.status == 404 {
        return Err("Microsoft no longer offers this version of the icons".into());
    }
    let (archive, data) = (reply.success()?.body, ctx.paths.data_dir.clone());
    kit::blocking(move || install(&archive, &data)).await
}

fn terms(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [view.act("Agree and Load Icons", "load", Value::Null), view.act("Read Microsoft's Terms", "open", TERMS)];
    let text = "# Azure Icons\n\nThe icons belong to Microsoft. Tezbar loads them from Microsoft (about 1 MB) and keeps them on this computer.\n\n\
        Microsoft allows you to use them in **architecture diagrams, training material and documentation**, and to copy, distribute and display them only for that. All other rights stay with Microsoft.\n\n\
        - Show the name of the product near its icon.\n- Do not crop, flip or rotate an icon, and do not change its shape.\n- Do not use an icon to stand for your own product or service.\n\n\
        Load the icons only if you agree to these terms.";
    kit::finish(state, view, "Azure Icons", kit::detail(text, vec![], &actions))
}

/// The grid with its pictures. Reading files makes this work for a background thread.
fn cells(root: &Path, icons: &[&Icon]) -> Vec<(Value, PathBuf)> {
    let (mut cells, mut size) = (vec![], 0);
    for icon in icons {
        let path = root.join(&icon.folder).join(&icon.file);
        let picture = std::fs::read(&path).map(|bytes| format!("data:image/svg+xml;base64,{}", STANDARD.encode(bytes))).unwrap_or_default();
        size += picture.len();
        if size > MOST_SHOWN {
            break;
        }
        let props = json!({"id": icon.name, "title": kit::line(&icon.name), "subtitle": kit::line(&icon.folder), "content": {"source": picture, "tooltip": icon.name}});
        cells.push((props, path));
    }
    cells
}

async fn grid(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (mut view, screen) = (View::default(), kit::top(state));
    let saved = sdk::read_store(ctx, "look").await.unwrap_or_default();
    let size = ["3", "5", "8"].into_iter().find(|size| saved["size"] == *size).unwrap_or("5");
    let (root, query) = (place(ctx), kit::query(state));
    let pages = screen["pages"].as_u64().and_then(|pages| usize::try_from(pages).ok()).unwrap_or(1);
    let (found, cells) = kit::blocking(move || {
        let icons = icons(&root);
        let found: Vec<&Icon> = icons.iter().filter(|icon| kit::matches(&query, &[&icon.name, &icon.folder])).collect();
        let shown = found.len().min(pages.saturating_mul(PAGE));
        Ok((found.len(), cells(&root, &found[..shown])))
    })
    .await?;
    let (shown, wanted) = (cells.len(), found.min(pages.saturating_mul(PAGE)));
    let mut rows = vec![];
    for (mut props, path) in cells {
        props["actionIds"] = json!([view.act("Copy Icon", "copy-icon", path.to_string_lossy()), view.act("Read Microsoft's Terms", "open", TERMS)]);
        rows.push(ui::node("Grid.Item", props, vec![]));
    }
    if rows.is_empty() {
        rows.push(ui::empty("Grid.EmptyView", "No Icons Found", "Try another name.", &[]));
    }
    let title = if shown < wanted { format!("{shown} of {found} icons. Type a name to find the others.") } else { kit::count(found, "icon") };
    let sizes = view.hook("size", Value::Null);
    let choices = [("3", "Large"), ("5", "Medium"), ("8", "Small")].map(|(value, title)| ui::node("Grid.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    let mut props = json!({"columns": size.parse::<u8>().unwrap_or(5), "inset": "large", "searchBarPlaceholder": "Search icons"});
    if shown == wanted && wanted < found {
        props["pagination"] = json!({"hasMore": true});
    }
    props["searchBarAccessory"] = ui::node("Grid.Dropdown", json!({"tooltip": "Size of the Icons", "value": size, "actionId": sizes}), choices.to_vec());
    let root = ui::node("Grid", props, vec![ui::node("Grid.Section", json!({"title": title}), rows)]);
    Ok(kit::finish(state, view, "Azure Icons", root))
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    if place(ctx).is_dir() { grid(ctx, state).await } else { Ok(terms(state)) }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:load-more" && state["nav"].is_array() {
        let pages = kit::top(state)["pages"].as_u64().unwrap_or(1);
        kit::change_top(state, &json!({"pages": pages.saturating_add(1)}));
        return show(ctx, state).await;
    }
    if op == "extension:search-text-changed" {
        kit::change_top(state, &json!({"pages": 1}));
    }
    match kit::step(ctx, op, payload, state, json!({"screen": "icons", "q": "", "pages": 1})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => {}
        Step::Verb(verb, data) => match verb.as_str() {
            "load" => download(ctx).await?,
            "size" => {
                let size = kit::chosen(payload).unwrap_or_default();
                let save = move |saved: &mut Value| {
                    *saved = json!({"size": size});
                    Ok(())
                };
                sdk::update_store(ctx, "look", save).await.map_err(|_| "The size could not be saved")?;
            }
            "copy-icon" => {
                let path = PathBuf::from(data.as_str().unwrap_or_default());
                if !path.is_file() {
                    return Err("This icon is no longer on this computer. Open the command again.".into());
                }
                ui::checked(ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?, "The icon could not be copied")?;
                return Ok(ui::hud("Copied to Clipboard"));
            }
            _ => {}
        },
    }
    show(ctx, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn names_come_from_the_files() {
        for (file, expected) in [
            ("00028-icon-service-Batch-AI.svg", "Batch AI"),
            ("1-ICON-Service-A.B.SVG", "A.B"),
            ("030777508 -icon-service-Groups.svg", "030777508  icon service Groups"),
            ("-icon-service-x.svg", " icon service x"),
            ("1-icon-service-.svg", "1 icon service "),
            ("Значок-1.svg", "Значок 1"),
            ("1-икона", "1 икона"),
        ] {
            assert_eq!(name(file), expected, "{file}");
        }
    }

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        for (name, bytes) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn only_icons_leave_the_archive_and_only_into_their_folder() {
        let data = tempfile::tempdir().unwrap();
        let bytes = archive(&[
            ("Set/Icons/b/1-icon-service-One.svg", b"<svg/>"),
            ("Set/Icons/a + b/2-icon-service-One.svg", b"<svg/>"),
            ("Set/Icons/b/3-icon-service-Two.svg", b"<svg/>"),
            ("Set/Terms.pdf", b"x"),
            ("Set/../../evil.svg", b"x"),
            ("Set/c:d/evil.svg", b"x"),
            ("loose.svg", b"x"),
        ]);
        install(&bytes, data.path()).unwrap();
        install(&bytes, data.path()).unwrap();
        let found = icons(&data.path().join(FOLDER));
        let short: Vec<(&str, &str)> = found.iter().map(|icon| (icon.name.as_str(), icon.folder.as_str())).collect();
        assert_eq!(short, [("One", "a + b"), ("Two", "b")]);
        assert_eq!(names_in(data.path()), [FOLDER]);
        assert!(!data.path().parent().unwrap().join("evil.svg").exists());
    }

    #[test]
    fn bad_archives_leave_nothing_behind() {
        let data = tempfile::tempdir().unwrap();
        let large = vec![b'x'; usize::try_from(MOST_ICON).unwrap() + 1];
        for (bytes, complaint) in [(b"not a zip".to_vec(), "could not be read"), (archive(&[("a/b.txt", b"x")]), "no icons"), (archive(&[("a/b.svg", &large)]), "larger")] {
            assert!(install(&bytes, data.path()).unwrap_err().contains(complaint));
            assert!(names_in(data.path()).is_empty());
        }
    }
}
