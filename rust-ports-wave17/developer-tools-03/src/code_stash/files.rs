//! Reading snippets from files and writing them to a ZIP archive.
use std::{
    collections::HashSet,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
};
use zip::write::SimpleFileOptions;

const LARGEST: u64 = super::LONGEST as u64;
const MOST: usize = super::MOST;
const DEEPEST: usize = 8;
const NOT_TEXT: [&str; 22] = [
    "pdf", "jpg", "jpeg", "png", "gif", "webp", "ico", "bmp", "heic", "mp4", "mov", "avi", "mkv", "webm", "mp3", "wav", "ogg", "flac", "m4a", "zip", "gz", "exe",
];

#[derive(Default)]
pub struct Found {
    /// Name and content.
    pub texts: Vec<(String, String)>,
    pub skipped: usize,
}

/// The text files among `paths`, also those inside folders. Hidden files and `node_modules` of a
/// folder are passed over.
pub fn collect(paths: &[String]) -> Found {
    let mut found = Found::default();
    for path in paths {
        visit(Path::new(path), 0, &mut found);
    }
    found
}

fn visit(path: &Path, depth: usize, found: &mut Found) {
    if path.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            found.skipped += 1;
            return;
        };
        let mut inside: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).filter(|path| wanted(path)).collect();
        inside.sort();
        for path in inside {
            // A link could lead back to a folder above.
            if depth < DEEPEST && !path.is_symlink() {
                visit(&path, depth + 1, found);
            }
        }
        return;
    }
    match text(path) {
        Some(entry) if found.texts.len() < MOST => found.texts.push(entry),
        _ => found.skipped += 1,
    }
}

fn wanted(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        !name.starts_with('.') && name != "node_modules"
    })
}

fn text(path: &Path) -> Option<(String, String)> {
    let ending = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if NOT_TEXT.contains(&ending.as_str()) {
        return None;
    }
    let mut bytes = vec![];
    std::fs::File::open(path).ok()?.take(LARGEST + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LARGEST || bytes.contains(&0) {
        return None;
    }
    let content = String::from_utf8(bytes).ok()?.trim_start_matches('\u{feff}').to_owned();
    let name = path.file_name()?.to_string_lossy().into_owned();
    let title = if ending == "txt" { path.file_stem()?.to_string_lossy().into_owned() } else { name };
    (!content.trim().is_empty() && !title.trim().is_empty()).then_some((title, content))
}

/// Tests never write to the real folder: they set the home folder.
pub fn downloads() -> Option<PathBuf> {
    if cfg!(feature = "fixture-network") {
        return crate::kit::home().map(|home| home.join("Downloads"));
    }
    dirs::download_dir()
}

/// A file name that is allowed on both systems.
fn file_name(title: &str) -> String {
    let safe: String = title.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let safe = crate::kit::clip(safe.trim().trim_matches('.').trim(), 120);
    let reserved = ["con", "prn", "aux", "nul"].contains(&safe.to_lowercase().as_str());
    if safe.is_empty() || reserved { format!("{safe}_") } else { safe }
}

fn archive(texts: &[(String, String)]) -> zip::result::ZipResult<Vec<u8>> {
    let mut writer = zip::ZipWriter::new(Cursor::new(vec![]));
    let mut taken = HashSet::new();
    for (title, code) in texts {
        let base = file_name(title);
        let mut name = base.clone();
        let mut number = 1;
        while !taken.insert(name.to_lowercase()) {
            number += 1;
            name = format!("{base} ({number})");
        }
        writer.start_file(format!("{name}.txt"), SimpleFileOptions::default())?;
        writer.write_all(code.as_bytes())?;
    }
    Ok(writer.finish()?.into_inner())
}

/// Writes the archive under a name that is still free and returns that name.
pub fn export(folder: &Path, date: &str, texts: &[(String, String)]) -> Result<String, String> {
    let failed = |_| "The export could not be written to Downloads".to_owned();
    let bytes = archive(texts).map_err(|_| "The export could not be created")?;
    std::fs::create_dir_all(folder).map_err(failed)?;
    let mut file = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
    file.write_all(&bytes).map_err(failed)?;
    for number in 1..1000 {
        let name = if number == 1 { format!("code-stash-{date}.zip") } else { format!("code-stash-{date} ({number}).zip") };
        match file.persist_noclobber(folder.join(&name)) {
            Ok(_) => return Ok(name),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => file = error.file,
            Err(error) => return Err(failed(error.error)),
        }
    }
    Err("Downloads already has too many exports of today".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_archive_keeps_every_snippet_and_no_older_file() {
        let folder = tempfile::tempdir().unwrap();
        let texts = [("a/b", "1"), ("A:b", "2"), ("Привет 👋", "3"), ("..", "4"), ("con", "5")].map(|(a, b)| (a.to_owned(), b.to_owned()));
        assert_eq!(export(folder.path(), "01-02-2026", &texts).unwrap(), "code-stash-01-02-2026.zip");
        assert_eq!(export(folder.path(), "01-02-2026", &texts).unwrap(), "code-stash-01-02-2026 (2).zip");
        let file = std::fs::File::open(folder.path().join("code-stash-01-02-2026.zip")).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let names: Vec<String> = (0..archive.len()).map(|at| archive.by_index(at).unwrap().name().to_owned()).collect();
        assert_eq!(names, ["a_b.txt", "A_b (2).txt", "Привет 👋.txt", "_.txt", "con_.txt"]);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn only_text_is_imported() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        std::fs::create_dir_all(root.join("sub/node_modules")).unwrap();
        for (name, bytes) in [
            ("note.txt", "Привет".as_bytes()),
            ("sub/a.rs", b"fn main() {}"),
            ("sub/node_modules/b.js", b"1"),
            (".hidden", b"1"),
            ("film.MP4", b"text"),
            ("data.bin", &[1, 0, 2]),
            ("empty.txt", b" "),
        ] {
            std::fs::write(root.join(name), bytes).unwrap();
        }
        let found = collect(&[root.to_string_lossy().into_owned()]);
        let names: Vec<&str> = found.texts.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!((names, found.skipped), (vec!["note", "a.rs"], 3));
        assert_eq!(collect(&["/no/such/file".into()]).skipped, 1);
    }
}
