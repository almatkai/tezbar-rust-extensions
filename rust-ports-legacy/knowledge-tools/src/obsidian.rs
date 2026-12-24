use crate::*;
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};
use url::Url;

const TITLE: &str = "Obsidian Smart Capture";

fn local_vault(configured: &str) -> Result<PathBuf, String> {
    let path = Path::new(configured.trim());
    if !path.is_absolute() {
        return Err("Set an absolute Obsidian vault path in Preferences".into());
    }
    let root = path
        .canonicalize()
        .map_err(|_| "Configured vault folder does not exist")?;
    if !root.join(".obsidian").is_dir() {
        return Err("Select an Obsidian vault containing an .obsidian directory".into());
    }
    Ok(root)
}

fn portable_name(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with([' ', '.'])
        || name
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "0" | "1"
                    | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        })
    })
}

fn save(vault: &Path, values: &Value) -> Result<(), String> {
    let mut filename = text(values, "fileName").trim().to_owned();
    if filename.len() > 200 || filename.starts_with('.') || !portable_name(&filename) {
        return Err("Enter a valid note name using ordinary filename characters".into());
    }
    if !filename.to_ascii_lowercase().ends_with(".md") {
        filename.push_str(".md");
    }
    let folder = text(values, "path").trim();
    let relative = Path::new(folder);
    if relative.components().any(|part| {
        !matches!(part, Component::Normal(name) if name.to_str().is_some_and(portable_name)
            && !name.to_string_lossy().starts_with('.'))
    }) {
        return Err(
            "Use an existing vault-relative folder without hidden folders or parent traversal"
                .into(),
        );
    }
    let directory = vault.join(relative);
    let resolved = directory
        .canonicalize()
        .map_err(|_| "The destination folder must already exist inside the vault")?;
    if directory != resolved || !resolved.starts_with(vault) || !resolved.is_dir() {
        return Err("The destination must be a regular directory inside the vault".into());
    }

    let note = text(values, "content").trim();
    let quote = text(values, "highlight").trim();
    let source = text(values, "link").trim();
    if note.len() + quote.len() + source.len() > 128 * 1024 {
        return Err("Capture exceeds 128 KiB".into());
    }
    let mut parts = Vec::new();
    if !note.is_empty() {
        parts.push(note.to_owned());
    }
    if !source.is_empty() {
        let url = Url::parse(source).map_err(|_| "Enter a valid source URL")?;
        if !matches!(url.scheme(), "https" | "http")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(
                "The source must be an HTTP or HTTPS URL without embedded credentials".into(),
            );
        }
        parts.push(format!(
            "<{}>",
            url.as_str().replace('<', "%3C").replace('>', "%3E")
        ));
    }
    if !quote.is_empty() {
        parts.push(
            quote
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    if parts.is_empty() {
        return Err("Enter a note, source URL, or quote".into());
    }
    let path = resolved.join(filename);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                "A note with that name already exists"
            } else {
                "Could not create the Markdown note"
            }
        })?;
    if writeln!(file, "{}", parts.join("\n\n")).is_err() {
        drop(file);
        let _ = fs::remove_file(path);
        return Err("Could not write the Markdown note".into());
    }
    Ok(())
}

pub async fn handle(
    ctx: &ExtensionContext,
    op: &str,
    payload: &Value,
    state: &mut Value,
    verb: &str,
) -> CoreResult {
    if op == SEARCH {
        return Ok(sdk::unchanged());
    }
    let configured = text(&state["preferences"], "vaultPath");
    let vault = match local_vault(configured) {
        Ok(path) => path,
        Err(message) => {
            return Ok(View::default().finish(state, TITLE, list("", "", vec![], &message)))
        }
    };
    if op == RUN {
        let mut selected = selection(ctx).await;
        if selected.len() > 32 * 1024 {
            let end = selected.floor_char_boundary(32 * 1024);
            selected.truncate(end);
        }
        state["selection"] = json!(selected);
    }
    let mut saved = false;
    if verb == "capture" {
        save(&vault, &payload["formValues"])?;
        state["selection"] = Value::Null;
        saved = true;
    }
    let fields = vec![
        description("Vault", text(&state["preferences"], "vaultPath")),
        field("Form.TextField", "fileName", "Note Name", "", true),
        field(
            "Form.TextField",
            "path",
            "Vault Folder (optional)",
            text(&state["preferences"], "captureFolder"),
            false,
        ),
        field("Form.TextArea", "content", "Note", "", false),
        field("Form.TextField", "link", "Source URL", "", false),
        field(
            "Form.TextArea",
            "highlight",
            "Quote",
            text(state, "selection"),
            false,
        ),
    ];
    let view = View::default().form(state, TITLE, "Capture Note", "capture", fields);
    Ok(if saved {
        notice(view, "Note captured")
    } else {
        view
    })
}
