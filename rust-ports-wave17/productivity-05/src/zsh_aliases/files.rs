//! The three files that are looked at, and how a line in one of them is changed. All other lines
//! stay byte for byte as they were.
use super::syntax;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::PathBuf,
};

const FILES: [&str; 3] = [".zshrc", ".zsh_aliases", ".aliases"];
const LARGEST: u64 = 4_000_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Alias {
    pub name: String,
    pub command: String,
    pub flag: String,
    pub file: String,
    /// Its place in the file, counted from 0.
    pub line: usize,
    /// The line itself, to recognise it when the file has changed.
    text: String,
    pub simple: bool,
}

pub struct Shown {
    pub aliases: Vec<Alias>,
    pub unreadable: Vec<&'static str>,
}

/// The user's home folder. Test builds take it only from the environment, so that they can never
/// reach the real files.
fn home() -> Result<PathBuf, String> {
    let named = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).filter(|path| path.is_absolute());
    let found = if cfg!(feature = "fixture-network") { named } else { named.or_else(dirs::home_dir) };
    found.ok_or_else(|| "Your home folder was not found".into())
}

fn path(file: &str) -> Result<PathBuf, String> {
    let known = FILES.iter().find(|known| **known == file).ok_or("Choose one of the configuration files")?;
    Ok(home()?.join(known))
}

/// `None` when there is no such file.
fn bytes(file: &str) -> Result<Option<Vec<u8>>, String> {
    let path = path(file)?;
    let failed = || format!("~/{file} could not be read");
    match fs::metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(about) if about.is_file() && about.len() <= LARGEST => {}
        _ => return Err(failed()),
    }
    fs::read(&path).map(Some).map_err(|_| failed())
}

/// The text of a file that is going to be changed.
fn text(file: &str) -> Result<Option<String>, String> {
    let read = |bytes| String::from_utf8(bytes).map_err(|_| format!("~/{file} has text that is not UTF-8. Change it in an editor."));
    bytes(file)?.map(read).transpose()
}

fn aliases(file: &str, text: &str) -> Vec<Alias> {
    let read = |(line, text): (usize, &str)| {
        let text = text.trim_end_matches('\r');
        let found = syntax::read(text)?;
        let (name, flag) = (found.name.to_owned(), found.flag.to_owned());
        Some(Alias { name, command: found.command, flag, file: file.to_owned(), line, text: text.to_owned(), simple: found.simple })
    };
    text.split('\n').enumerate().filter_map(read).collect()
}

/// The aliases of all files by name.
pub fn all() -> Result<Shown, String> {
    home()?;
    let mut shown = Shown { aliases: vec![], unreadable: vec![] };
    for file in FILES {
        match bytes(file) {
            Ok(Some(bytes)) => shown.aliases.extend(aliases(file, &String::from_utf8_lossy(&bytes))),
            Ok(None) => {}
            Err(_) => shown.unreadable.push(file),
        }
    }
    shown.aliases.sort_by_cached_key(|alias| (alias.name.to_lowercase(), alias.name.clone()));
    Ok(shown)
}

/// The files that exist, or the usual one.
pub fn choices() -> Vec<&'static str> {
    let there: Vec<&str> = FILES.into_iter().filter(|file| path(file).is_ok_and(|path| path.is_file())).collect();
    if there.is_empty() { vec![FILES[0]] } else { there }
}

/// Replaces the content in one step, so that a crash cannot leave half a file.
fn write(file: &str, text: &str) -> Result<(), String> {
    let failed = |_| format!("~/{file} could not be written");
    let path = path(file)?;
    // The file is often a link into a folder with settings; the link stays.
    let target = fs::canonicalize(&path).unwrap_or(path);
    let folder = target.parent().ok_or("Your home folder was not found")?;
    let mut temp = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
    temp.write_all(text.as_bytes()).and_then(|()| temp.as_file().sync_all()).map_err(failed)?;
    match fs::metadata(&target) {
        Ok(about) if about.permissions().readonly() => return Err(format!("~/{file} is write-protected")),
        Ok(about) => fs::set_permissions(temp.path(), about.permissions()).map_err(failed)?,
        Err(_) => readable(temp.path()).map_err(failed)?,
    }
    temp.persist(&target).map(drop).map_err(|error| failed(error.error))
}

/// A new file gets the usual permissions instead of those of a temporary one.
#[cfg(unix)]
fn readable(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o644))
}

#[cfg(not(unix))]
fn readable(_: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

/// A name may be used only once, in all files together. `own` is the alias that is being changed.
fn unused(name: &str, own: Option<&Alias>) -> Result<(), String> {
    let same = |alias: &Alias| own.is_some_and(|own| own.file == alias.file && own.text == alias.text);
    match all()?.aliases.iter().find(|alias| alias.name == name && !same(alias)) {
        Some(other) => Err(format!("The alias \"{name}\" is already in ~/{}", other.file)),
        None => Ok(()),
    }
}

pub fn add(name: &str, command: &str, file: &str) -> Result<(), String> {
    unused(name, None)?;
    let mut text = text(file)?.unwrap_or_default();
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str(end);
    }
    text.push_str(&syntax::write(name, command));
    text.push_str(end);
    write(file, &text)
}

/// Changes the line of an alias. `None` deletes it.
fn change(alias: &Alias, new: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let gone = || format!("\"{}\" is no longer in ~/{} as it was. Refresh the list.", alias.name, alias.file);
    let text = text(&alias.file)?.ok_or_else(gone)?;
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let same = |line: &String| line.trim_end_matches('\r') == alias.text;
    let at = if lines.get(alias.line).is_some_and(same) { Some(alias.line) } else { lines.iter().position(same) };
    let at = at.ok_or_else(gone)?;
    match new(&alias.text) {
        Some(new) => {
            let end = if lines[at].ends_with('\r') { "\r" } else { "" };
            lines[at] = new + end;
        }
        None => drop(lines.remove(at)),
    }
    write(&alias.file, &lines.join("\n"))
}

pub fn update(alias: &Alias, name: &str, command: &str) -> Result<(), String> {
    if name != alias.name {
        unused(name, Some(alias))?;
    }
    change(alias, |line| Some(syntax::read(line)?.changed(name, command)))
}

pub fn remove(alias: &Alias) -> Result<(), String> {
    change(alias, |_| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_know_their_line() {
        let found = aliases(".zshrc", "# x\r\nalias b='1'\r\n\r\n  alias a=2\r\n");
        let short: Vec<_> = found.iter().map(|a| (a.name.as_str(), a.line, a.text.as_str())).collect();
        assert_eq!(short, [("b", 1, "alias b='1'"), ("a", 3, "  alias a=2")]);
        assert!(aliases(".zshrc", "").is_empty());
    }

    #[test]
    fn only_the_three_files_can_be_reached() {
        for bad in ["", "../x", "/etc/passwd", ".bashrc"] {
            assert!(path(bad).is_err(), "{bad}");
        }
    }
}
