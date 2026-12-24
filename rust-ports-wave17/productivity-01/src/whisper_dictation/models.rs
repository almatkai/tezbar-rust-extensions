//! The Whisper models: download, choose, delete. A model counts as downloaded only when it arrived
//! completely, because a part has another name.
use super::sound;
use crate::{
    kit::{self, Panel},
    stream,
    task::{self, Fault, Phase, Run},
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::io::AsyncWriteExt;

const STORE: &str = "models";
const SOURCE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";
/// Every model of whisper.cpp starts with these bytes.
const MAGIC: &[u8] = b"lmgg";

/// File, name, size and what it is good for.
const MODELS: [(&str, &str, &str, &str); 10] = [
    ("ggml-tiny.en.bin", "Tiny (English)", "78 MB", "The fastest. English only, with more mistakes."),
    ("ggml-base.en.bin", "Base (English)", "148 MB", "Fast and good enough for clear English."),
    ("ggml-small.en.bin", "Small (English)", "488 MB", "A good balance for English."),
    ("ggml-medium.en.bin", "Medium (English)", "1.53 GB", "Accurate English, but slow without a graphics card."),
    ("ggml-tiny.bin", "Tiny", "78 MB", "The fastest for many languages, with more mistakes."),
    ("ggml-base.bin", "Base", "148 MB", "Fast, for many languages."),
    ("ggml-small.bin", "Small", "488 MB", "A good balance for many languages."),
    ("ggml-medium.bin", "Medium", "1.53 GB", "Accurate in many languages, but slow without a graphics card."),
    ("ggml-large-v3-turbo.bin", "Large v3 Turbo", "1.62 GB", "Nearly as accurate as Large, and much faster."),
    ("ggml-large-v3.bin", "Large v3", "3.1 GB", "The most accurate, and the slowest."),
];

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("whisper-models")
}

/// The downloaded models, in the order of the list.
fn downloaded(ctx: &ExtensionContext) -> Vec<&'static str> {
    let folder = folder(ctx);
    MODELS.iter().map(|m| m.0).filter(|file| folder.join(file).is_file()).collect()
}

/// The chosen model, or the first one when the choice is gone.
async fn chosen(ctx: &ExtensionContext) -> Option<&'static str> {
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let all = downloaded(ctx);
    all.iter().find(|file| store["active"] == **file).or(all.first()).copied()
}

/// The model for the next dictation, or why there is none.
pub async fn current(ctx: &ExtensionContext, payload: &Value) -> Result<PathBuf, String> {
    let own = kit::preference(payload, "modelPath");
    if !own.is_empty() {
        let path = sound::home(&own);
        return if path.is_absolute() && path.is_file() { Ok(path) } else { Err("There is no file at the model path in the extension settings. Correct the path, or empty it to use a downloaded model.".into()) };
    }
    let file = chosen(ctx).await.ok_or("Download a model once. After that, dictation works without the internet.")?;
    Ok(folder(ctx).join(file))
}

async fn choose(ctx: &ExtensionContext, file: &str) -> Result<(), String> {
    let file = file.to_owned();
    let done = sdk::update_store(ctx, STORE, move |store| {
        store.as_object_mut().ok_or("The saved data is damaged")?.insert("active".into(), json!(file));
        Ok(())
    });
    done.await.map(|_| ())
}

pub async fn screen(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value, home: bool) -> CoreResult {
    let known = MODELS.iter().find(|m| *data == m.0);
    match (verb, known) {
        ("search" | "more", _) => return Ok(sdk::unchanged()),
        ("download", Some((file, ..))) => {
            if task::run(payload).is_some_and(|r| r.working()) {
                return Err("Another model is still downloading. Wait, or stop it first.".into());
            }
            task::start(ctx, payload, move |ctx, run| download(ctx, run, file))?;
        }
        ("stop", _) => {
            if let Some(run) = task::run(payload) {
                run.stop().await;
            }
        }
        ("use", Some((file, ..))) => choose(ctx, file).await?,
        ("remove", Some((file, name, ..))) => {
            if !kit::confirm(ctx, &format!("Delete the model \"{name}\"?"), "You can download it again.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            tokio::fs::remove_file(folder(ctx).join(file)).await.map_err(|_| "The model could not be deleted. A program may still be using it.")?;
        }
        ("reveal", Some((file, ..))) => {
            let reply = ctx.host("host.shell.reveal", json!({"path": folder(ctx).join(file)})).await?;
            ui::checked(reply, "Tezbar could not show the file")?;
            return Ok(sdk::unchanged());
        }
        _ => {}
    }
    let active = chosen(ctx).await;
    let own = !kit::preference(payload, "modelPath").is_empty();
    let here = downloaded(ctx);
    let now = task::run(payload).map(|r| r.snapshot());
    let mut view = View::default();
    let row = |(file, name, size, about): &(&str, &str, &str, &str)| {
        let status = now.as_ref().filter(|n| n.extra["file"] == *file);
        let busy = status.is_some_and(|n| n.phase == Phase::Working);
        let (mut actions, mut note, mut subtitle) = (vec![], String::new(), (*about).to_owned());
        if busy {
            actions.push(view.act("Stop Download", "stop", Value::Null));
            note = status.map(|n| progress(&n.extra)).unwrap_or_default();
        } else if here.contains(file) {
            note = if active == Some(*file) && !own { "In use" } else { "Downloaded" }.into();
            actions.push(view.act("Use This Model", "use", *file));
            actions.push(view.act("Show in Folder", "reveal", *file));
            actions.push(view.act("Delete Model", "remove", *file));
        } else {
            actions.push(view.act("Download Model", "download", *file));
            if let Some(Phase::Failed(fault)) = status.map(|n| &n.phase) {
                note = "Failed".into();
                subtitle = fault.text.clone();
            }
        }
        actions.push(view.act("Open Settings", "settings", Value::Null));
        let mut row = ui::list_item(file, name, &subtitle, None, actions);
        kit::accessories(&mut row, &[&note, size]);
        row
    };
    let rows: Vec<Value> = MODELS.iter().map(row).collect();
    let title = if own { "The settings name another model file, which is used instead of these" } else { "Models" };
    let mut props = json!({"navigationTitle": "Whisper Models", "searchBarPlaceholder": "Search models", "isLoading": now.is_some_and(|n| n.phase == Phase::Working)});
    if home {
        props["backActionId"] = json!(view.hook("go", "dictate"));
    }
    Ok(kit::show(view, state, "Whisper Models", ui::node("List", props, vec![ui::section(title, rows)])))
}

fn progress(extra: &Value) -> String {
    let (done, total) = (extra["done"].as_u64().unwrap_or(0), extra["total"].as_u64().unwrap_or(0));
    match (done.saturating_mul(100)).checked_div(total) {
        Some(percent) => format!("{}%", percent.min(100)),
        None => format!("{} MB", done / 1_000_000),
    }
}

async fn download(ctx: ExtensionContext, run: Arc<Run>, file: &'static str) -> Result<(), Fault> {
    run.add("file", file);
    let folder = folder(&ctx);
    let failed = |_| Fault::from("The model could not be saved. Check the free space on your disk.");
    tokio::fs::create_dir_all(&folder).await.map_err(failed)?;
    clear_parts(&folder);
    let mut response = stream::get("Hugging Face", &format!("{SOURCE}/{file}?download=true")).await?;
    match response.status().as_u16() {
        200 => {}
        429 => return Err("Hugging Face is limiting downloads. Try again later.".into()),
        404 => return Err("Hugging Face no longer has this model.".into()),
        status => return Err(format!("Hugging Face did not send the model (HTTP {status}). Try again later.").into()),
    }
    let total = response.content_length();
    run.add("total", total);
    // The part is deleted when this task ends early.
    let part = tempfile::Builder::new().prefix("part-").suffix(".part").tempfile_in(&folder).map_err(failed)?;
    let mut out = tokio::fs::File::from_std(part.reopen().map_err(failed)?);
    let (mut start, mut done, mut drawn) = (vec![], 0_u64, Instant::now());
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped during the download. Try again.")? {
        if start.len() < MAGIC.len() {
            start.extend(chunk.iter().take(MAGIC.len() - start.len()));
            if !MAGIC.starts_with(&start) {
                return Err("What arrived is not a Whisper model. Try again later.".into());
            }
        }
        out.write_all(&chunk).await.map_err(failed)?;
        done += chunk.len() as u64;
        if drawn.elapsed() >= Duration::from_millis(500) {
            drawn = Instant::now();
            run.add("done", done);
            let _ = ctx.invalidate();
        }
    }
    if start != MAGIC || total.is_some_and(|total| total != done) {
        return Err("The download is incomplete. Try again.".into());
    }
    out.flush().await.map_err(failed)?;
    drop(out.into_std().await);
    let target = folder.join(file);
    part.persist(&target).map_err(|_| "The model could not be saved. A program may still be using the old file.")?;
    choose(&ctx, file).await?;
    Ok(())
}

/// Removes what a stopped Tezbar left behind. A part that is a day old belongs to no download.
fn clear_parts(folder: &Path) {
    let old = |entry: &std::fs::DirEntry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        name.starts_with("part-") && name.ends_with(".part") && age.is_some_and(|a| a > Duration::from_secs(24 * 60 * 60))
    };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten().filter(old) {
        let _ = std::fs::remove_file(entry.path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_a_percentage_when_the_size_is_known() {
        assert_eq!(progress(&json!({"done": 50, "total": 200})), "25%");
        assert_eq!(progress(&json!({"done": 7_000_000, "total": null})), "7 MB");
        assert_eq!(progress(&json!({"done": 9, "total": 3})), "100%");
        assert_eq!(progress(&Value::Null), "0 MB");
    }

    #[test]
    fn only_own_old_parts_are_deleted() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["part-new.part", "ggml-tiny.bin"] {
            std::fs::write(folder.path().join(name), "x").unwrap();
        }
        clear_parts(folder.path());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }
}
