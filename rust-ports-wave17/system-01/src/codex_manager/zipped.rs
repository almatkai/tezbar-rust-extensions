//! Skills in ZIP files. Everything in the file is checked before a single file is written.
use crate::{files, shared};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
};
use zip::ZipArchive;

const SKILL: &str = "SKILL.md";
const MOST_ENTRIES: usize = 2000;
const MOST_BYTES: u64 = 50 * 1024 * 1024;

pub struct Zip {
    archive: ZipArchive<File>,
    /// Which entry goes where in the skill folder.
    entries: Vec<(usize, Vec<String>)>,
}

fn broken(_: impl std::fmt::Display) -> String {
    "The ZIP file is damaged or uses a feature that is not supported".into()
}

/// The parts of a path in the ZIP file, if every part is an ordinary name on both systems.
fn parts(name: &str) -> Result<Vec<String>, String> {
    let parts: Vec<&str> = name.trim_end_matches('/').split('/').collect();
    let bad = |part: &&str| part.is_empty() || part.ends_with(['.', ' ']) || part.chars().any(|c| c.is_control() || "<>:\"|?*\\".contains(c));
    if parts.iter().any(bad) {
        return Err(format!("The ZIP file has a file name that is not allowed: {}", shared::line(name)));
    }
    Ok(parts.into_iter().map(str::to_owned).collect())
}

/// What macOS adds to ZIP files, and hidden files at the top.
fn ignored(name: &str) -> bool {
    let first = name.split('/').next().unwrap_or_default();
    first == "__MACOSX" || (first.starts_with('.') && !first.starts_with("..")) || name.ends_with(".DS_Store")
}

pub fn open(path: &Path) -> Result<Zip, String> {
    if !path.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("zip")) {
        return Err("Only .zip files are supported".into());
    }
    let file = File::open(path).map_err(|error| format!("The ZIP file could not be read: {}", files::reason(&error)))?;
    let mut archive = ZipArchive::new(file).map_err(broken)?;
    if archive.len() > MOST_ENTRIES {
        return Err(format!("The ZIP file has more than {MOST_ENTRIES} entries"));
    }
    let (mut entries, mut bytes) = (vec![], 0u64);
    for at in 0..archive.len() {
        let entry = archive.by_index_raw(at).map_err(broken)?;
        if ignored(entry.name()) {
            continue;
        }
        if entry.is_symlink() {
            return Err("The ZIP file has links in it, which are not supported".into());
        }
        let parts = parts(entry.name())?;
        bytes = bytes.saturating_add(entry.size());
        if !entry.is_dir() {
            entries.push((at, parts));
        }
    }
    if bytes > MOST_BYTES {
        return Err(format!("The files in the ZIP file are larger than {}", shared::size(MOST_BYTES)));
    }
    match entries.iter().filter(|(_, parts)| parts.last().is_some_and(|name| name == SKILL)).count() {
        0 => return Err("ZIP must include a SKILL.md file".into()),
        1 => {}
        _ => return Err("ZIP must include exactly one SKILL.md file".into()),
    }
    // A single folder around everything is left out.
    if entries.iter().all(|(_, parts)| parts.len() > 1) {
        let root = entries[0].1[0].clone();
        if entries.iter().any(|(_, parts)| parts[0] != root) {
            return Err("ZIP must have its files at the top or in one folder".into());
        }
        entries.iter_mut().for_each(|(_, parts)| drop(parts.remove(0)));
    }
    if !entries.iter().any(|(_, parts)| parts.len() == 1 && parts[0] == SKILL) {
        return Err("SKILL.md must be next to the other files of the skill, not deeper".into());
    }
    Ok(Zip { archive, entries })
}

impl Zip {
    /// The text of SKILL.md.
    pub fn skill(&mut self) -> Result<String, String> {
        let at = self.entries.iter().find(|(_, parts)| parts.len() == 1 && parts[0] == SKILL).map_or(0, |(at, _)| *at);
        let mut bytes = vec![];
        self.archive.by_index(at).map_err(broken)?.take(super::LIMIT).read_to_end(&mut bytes).map_err(broken)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Writes the files into a new folder. Returns how many there are.
    pub fn extract(&mut self, folder: &Path) -> Result<usize, String> {
        let failed = |error: io::Error| format!("The ZIP file could not be unpacked: {}", files::reason(&error));
        let mut room = MOST_BYTES;
        for (at, parts) in &self.entries {
            let target = parts.iter().fold(folder.to_owned(), |path, part| path.join(part));
            fs::create_dir_all(target.parent().unwrap_or(folder)).map_err(failed)?;
            let entry = self.archive.by_index(*at).map_err(broken)?;
            #[cfg(unix)]
            let runs = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
            // The sizes in the file can be wrong, so what is really written is counted.
            let mut file = File::create_new(&target).map_err(failed)?;
            let written = io::copy(&mut entry.take(room + 1), &mut file).map_err(failed)?;
            room = room.checked_sub(written).ok_or("The files in the ZIP file are too large")?;
            #[cfg(unix)]
            if runs {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755)).map_err(failed)?;
            }
        }
        Ok(self.entries.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    fn zip(files: &[(&str, &str)]) -> (tempfile::TempDir, Result<Zip, String>) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("навык.zip");
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        for (name, text) in files {
            let options = SimpleFileOptions::default().unix_permissions(if name.ends_with(".sh") { 0o755 } else { 0o644 });
            if *text == "->" {
                writer.add_symlink(*name, "/etc", options).unwrap();
            } else {
                writer.start_file(*name, options).unwrap();
                writer.write_all(text.as_bytes()).unwrap();
            }
        }
        writer.finish().unwrap();
        let zip = open(&path);
        (folder, zip)
    }

    #[test]
    fn skills_are_unpacked_with_or_without_a_folder_around_them() {
        for around in ["", "my skill/"] {
            let names = ["SKILL.md", "scripts/запуск.sh", "scripts/.env"].map(|name| format!("{around}{name}"));
            let files = [(names[0].as_str(), "# Привет"), (&names[1], "echo"), (&names[2], "x"), ("__MACOSX/SKILL.md", "?"), (".DS_Store", "?")];
            let (folder, zip) = zip(&files);
            let mut zip = zip.unwrap();
            assert_eq!(zip.skill().unwrap(), "# Привет");
            let target = folder.path().join("out");
            assert_eq!(zip.extract(&target).unwrap(), 3);
            assert_eq!(fs::read_to_string(target.join("scripts").join("запуск.sh")).unwrap(), "echo");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = |name: &str| fs::metadata(target.join(name)).unwrap().permissions().mode() & 0o111;
                assert!(mode("scripts/запуск.sh") != 0 && mode("SKILL.md") == 0);
            }
            // Nothing is replaced.
            assert!(zip.extract(&target).is_err());
        }
    }

    #[test]
    fn unsafe_or_wrong_files_are_refused() {
        let cases: [(&[(&str, &str)], &str); 9] = [
            (&[("SKILL.md", ""), ("../x", "")], "not allowed"),
            (&[("SKILL.md", ""), ("/etc/x", "")], "not allowed"),
            (&[("SKILL.md", ""), ("a/../../x", "")], "not allowed"),
            (&[("SKILL.md", ""), ("C:\\x", "")], "not allowed"),
            (&[("SKILL.md", ""), ("link", "->")], "links"),
            (&[("README.md", "")], "include a SKILL.md"),
            (&[("SKILL.md", ""), ("a/SKILL.md", "")], "exactly one"),
            (&[("a/SKILL.md", ""), ("b/x", "")], "one folder"),
            (&[("README.md", ""), ("a/SKILL.md", "")], "not deeper"),
        ];
        for (files, reason) in cases {
            let error = zip(files).1.err().unwrap_or_default();
            assert!(error.contains(reason), "{files:?}: {error}");
        }
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a.zip"), "not a zip").unwrap();
        assert!(open(&folder.path().join("a.zip")).is_err_and(|error| error.contains("damaged")));
        assert!(open(&folder.path().join("a.tar")).is_err_and(|error| error.contains(".zip")));
    }
}
