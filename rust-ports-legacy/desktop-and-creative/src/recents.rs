use crate::{copy, host, open, text, toast, ui, Call, REFRESH, RUN, SEARCH};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult};

#[derive(Clone, Deserialize, Serialize)]
struct Recent {
    path: PathBuf,
    name: String,
    kind: String,
    used: String,
    directory: bool,
}

enum Scope {
    All,
    Applications,
    Documents,
    Downloads,
    Folders,
}

impl Scope {
    fn from_command(command: &str) -> (Self, &'static str) {
        match command {
            "recentApplications" => (Self::Applications, "Recent Applications"),
            "recentDocuments" => (Self::Documents, "Recent Documents"),
            "recentDownloads" => (Self::Downloads, "Recent Downloads"),
            "recentFolders" => (Self::Folders, "Recent Folders"),
            _ => (Self::All, "Recents"),
        }
    }

    fn locations(&self, home: &Path) -> Vec<PathBuf> {
        match self {
            Self::Documents => vec![home.join("Documents")],
            Self::Downloads => vec![home.join("Downloads")],
            Self::Applications => vec![
                home.join("Applications"),
                "/Applications".into(),
                "/System/Applications".into(),
            ],
            _ => vec![home.to_path_buf()],
        }
    }

    fn predicate(&self, exclude: bool) -> String {
        let kind = match self {
            Self::Applications => "kMDItemContentTypeTree == com.apple.application-bundle".into(),
            Self::Folders => "kMDItemContentTypeTree == public.folder".into(),
            _ => format!(
                "(kMDItemContentTypeTree == public.content || kMDItemContentTypeTree == \"com.microsoft.*\"cdw || kMDItemContentTypeTree == public.archive{})",
                if exclude { "" } else { " || kMDItemContentTypeTree == public.folder" }
            ),
        };
        format!("(kMDItemLastUsedDate == \"*\") && ({kind}) && (kMDItemSupportFileType != MDSystemFile)")
    }

    fn includes(&self, path: &Path, directory: bool, exclude: bool) -> bool {
        match self {
            Self::Applications => path.extension().is_some_and(|extension| extension == "app"),
            Self::Folders => {
                directory && path.extension().is_none_or(|extension| extension != "app")
            }
            _ => !(exclude && directory),
        }
    }
}

async fn list(scope: &Scope, exclude: bool, limit: usize) -> Result<Vec<Recent>, String> {
    #[cfg(feature = "fixtures")]
    if let Some(root) = std::env::var_os("TEZBAR_RECENTS_FIXTURE") {
        let root = PathBuf::from(root)
            .canonicalize()
            .map_err(|_| "Fixture directory is missing.")?;
        let value = crate::read_json(&root.join("spotlight.json"), 2 * 1024 * 1024)?;
        let rows: Vec<Recent> =
            serde_json::from_value(value).map_err(|_| "Invalid Spotlight fixture.")?;
        let locations = scope.locations(&root);
        let rows = rows
            .into_iter()
            .filter_map(|mut item| {
                let path = root.join(&item.path);
                if !locations.iter().any(|loc| path.starts_with(loc))
                    || !path.canonicalize().ok()?.starts_with(&root)
                    || !scope.includes(&path, item.directory, exclude)
                {
                    return None;
                }
                item.path = path;
                Some(item)
            })
            .collect();
        return Ok(sorted(rows, limit));
    }
    if !cfg!(target_os = "macos") {
        return Err("Recents requires macOS Spotlight.".into());
    }
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("Home folder is unavailable.")?);
    let mut args = vec![std::ffi::OsString::from("-0")];
    for path in scope
        .locations(&home)
        .into_iter()
        .filter(|path| path.is_dir())
    {
        args.extend(["-onlyin".into(), path.into_os_string()]);
    }
    if args.len() == 1 {
        return Ok(Vec::new());
    }
    args.push(scope.predicate(exclude).into());
    let stdout = crate::process("/usr/bin/mdfind", &args, 6).await?;
    let mut unique = BTreeSet::new();
    let paths: Vec<_> = stdout
        .split(|&b| b == 0)
        .filter_map(|bytes| std::str::from_utf8(bytes).ok())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && unique.insert(p.clone()))
        .take(4000)
        .collect();
    let lanes = 16;
    let mut tasks = tokio::task::JoinSet::new();
    for slice in paths.chunks(paths.len().div_ceil(lanes).max(1)) {
        let paths = slice.to_vec();
        tasks.spawn(async move {
            let mut items = Vec::new();
            for path in paths {
                let mut args: Vec<std::ffi::OsString> = [
                    "-raw",
                    "-name",
                    "kMDItemKind",
                    "-name",
                    "kMDItemLastUsedDate",
                ]
                .into_iter()
                .map(Into::into)
                .collect();
                args.push(path.as_os_str().into());
                let Ok(data) = crate::process("/usr/bin/mdls", &args, 2).await else {
                    continue;
                };
                let raw = String::from_utf8_lossy(&data);
                let mut fields = raw.trim_end_matches('\0').split('\0');
                let kind = fields.next().unwrap_or_default();
                let used = fields.next().unwrap_or_default().trim();
                if !used.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                    continue;
                }
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                let directory = path.is_dir();
                items.push(Recent {
                    path,
                    name,
                    used: used.into(),
                    kind: kind.into(),
                    directory,
                });
            }
            items
        });
    }
    let mut rows = Vec::new();
    let stop = tokio::time::sleep(std::time::Duration::from_secs(15));
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = &mut stop => {
                if rows.is_empty() { return Err("Spotlight metadata lookup timed out. Try a smaller scope.".into()); }
                break;
            }
            next = tasks.join_next() => match next {
                Some(Ok(items)) => rows.extend(items),
                Some(Err(_)) => continue,
                None => break,
            }
        }
    }
    rows.retain(|e| scope.includes(&e.path, e.directory, exclude));
    Ok(sorted(rows, limit))
}

fn sorted(mut rows: Vec<Recent>, limit: usize) -> Vec<Recent> {
    rows.sort_by(|a, b| b.used.cmp(&a.used).then_with(|| a.path.cmp(&b.path)));
    rows.truncate(limit);
    rows
}

async fn finder(call: &Call<'_>, verb: &str, path: &str) -> CoreResult {
    if verb == "trash" {
        let result = host(
            call.ctx,
            "host.dialog.confirm",
            json!({"title":"Move to Trash","message":path,
            "type":"warning","buttons":["Cancel","Move to Trash"],"cancelId":0,"defaultId":0}),
        )
        .await?;
        if result != true && result["response"].as_u64() != Some(1) {
            return Ok(sdk::unchanged());
        }
    }
    #[cfg(feature = "fixtures")]
    if let Some(root) = std::env::var_os("TEZBAR_RECENTS_FIXTURE") {
        let root = PathBuf::from(root)
            .canonicalize()
            .map_err(|_| "Missing fixture directory.")?;
        let item = Path::new(path)
            .canonicalize()
            .map_err(|_| "Missing fixture item.")?;
        if !item.starts_with(&root) {
            return Err("Fixture item is outside the disposable directory.".into());
        }
        if verb == "trash" {
            std::fs::remove_file(item).map_err(|e| e.to_string())?;
        }
        return Ok(toast("Finder action completed", "", true));
    }
    let script = match verb {
        "info" => "on run argv\nset itemRef to (POSIX file (item 1 of argv)) as alias\ntell application \"Finder\"\nopen information window of itemRef\nactivate\nend tell\nend run",
        "trash" => "on run argv\nset itemRef to (POSIX file (item 1 of argv)) as alias\ntell application \"Finder\" to delete itemRef\nend run",
        _ => return Err("Invalid Finder action.".into()),
    };
    crate::process("/usr/bin/osascript", &["-e", script, "--", path], 8).await?;
    Ok(toast(
        if verb == "trash" {
            "Moved to Trash"
        } else {
            "Opened Finder Info"
        },
        "",
        true,
    ))
}

pub async fn handle(call: &mut Call<'_>) -> CoreResult {
    let (scope, title) = Scope::from_command(call.command);
    let limit = text(call.prefs(), "limit")
        .parse::<usize>()
        .unwrap_or(1000)
        .clamp(1, 2000);
    let exclude = call.prefs()["excludeFolders"] == true;
    if matches!(call.op, RUN | REFRESH) || call.verb() == "reload" {
        match list(&scope, exclude, limit).await {
            Ok(rows) => {
                call.state["items"] = json!(rows);
                call.state["issue"] = Value::Null;
            }
            Err(error) => call.state["issue"] = json!(error),
        }
    }
    let route = call.data().clone();
    let path = text(&route, "path");
    match call.verb() {
        "open" => return open(call.ctx, path).await,
        "reveal" => {
            host(call.ctx, "host.shell.reveal", json!({"path":path})).await?;
            return Ok(sdk::unchanged());
        }
        "name" => {
            return copy(
                call.ctx,
                Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default(),
            )
            .await
        }
        "path" => return copy(call.ctx, path).await,
        "file" | "paste" => {
            host(
                call.ctx,
                "host.clipboard.writeFiles",
                json!({"paths":[path]}),
            )
            .await?;
            if call.verb() == "paste" {
                host(call.ctx, "host.clipboard.paste", json!({})).await?;
            }
            return Ok(toast("File Copied", "", true));
        }
        "quicklink" => {
            host(
                call.ctx,
                "host.quicklinks.create",
                json!({"link":path,"name":text(&route,"name")}),
            )
            .await?;
            return Ok(sdk::unchanged());
        }
        "info" | "trash" => {
            let result = finder(call, call.verb(), path).await?;
            if call.verb() == "trash" && result["effects"].is_array() {
                if let Some(items) = call.state["items"].as_array_mut() {
                    items.retain(|item| item["path"] != path);
                }
            } else {
                return Ok(result);
            }
        }
        "kind" => {
            call.state["kind"] = route;
            call.state["page"] = json!(0);
        }
        "filters" => call.state["filters"] = json!(true),
        "back" => call.state["filters"] = json!(false),
        "page" => call.state["page"] = route,
        _ => {}
    }
    if call.op == SEARCH {
        call.state["page"] = json!(0);
    }
    let query = call.query();
    let term = query.to_lowercase();
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    let items = call.state["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if call.state["filters"] == true {
        view.global("Back to Recents", "back", Value::Null);
        let kinds: BTreeSet<_> = items
            .iter()
            .map(|item| text(item, "kind"))
            .filter(|kind| !kind.is_empty())
            .collect();
        for (kind, name) in
            std::iter::once(("", "All Kinds")).chain(kinds.into_iter().map(|kind| (kind, kind)))
        {
            let action = view.action("Apply Kind Filter", "kind", json!(kind));
            rows.push(view.row(name, "", vec![action]));
        }
        call.state["filters"] = json!(call.verb() != "kind");
        if call.state["filters"] == true {
            return Ok(view.list(call.state, "Filter by Kind", None, rows, "No kinds"));
        }
        view = ui::View::default();
        rows = Vec::new();
    }
    view.global("Refresh Recents", "reload", Value::Null);
    view.global("Filter by Kind", "filters", Value::Null);
    let items = call.state["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let kind = text(call.state, "kind");
    let offset = call.state["page"].as_u64().unwrap_or_default() as usize;
    let mut matching = items
        .iter()
        .filter(|item| {
            (kind.is_empty() || item["kind"] == kind)
                && format!(
                    "{} {} {}",
                    text(item, "name"),
                    text(item, "path"),
                    text(item, "kind")
                )
                .to_lowercase()
                .contains(&term)
        })
        .skip(offset);
    for item in matching.by_ref().take(80) {
        let ids = [
            ("Open", "open"),
            ("Show in Finder", "reveal"),
            ("Show Info in Finder", "info"),
            ("Copy File", "file"),
            ("Copy Name", "name"),
            ("Copy Path", "path"),
            ("Paste File", "paste"),
            ("Create Quicklink", "quicklink"),
            ("Move to Trash", "trash"),
        ]
        .into_iter()
        .map(|(title, verb)| {
            view.action(
                title,
                verb,
                json!({"path":item["path"],"name":item["name"]}),
            )
        })
        .collect();
        let subtitle = format!("{} · {}", text(item, "kind"), text(item, "used"));
        rows.push(view.row(text(item, "name"), &subtitle, ids));
    }
    if matching.next().is_some() {
        view.global("Next Page", "page", json!(offset + 80));
    }
    if offset > 0 {
        view.global("Previous Page", "page", json!(offset.saturating_sub(80)));
    }
    let issue = text(call.state, "issue").to_owned();
    Ok(view.list(
        call.state,
        title,
        Some(&query),
        rows,
        if issue.is_empty() {
            "No recent items"
        } else {
            &issue
        },
    ))
}
