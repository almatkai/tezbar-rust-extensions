//! Installs a downloaded family on a Mac, where a font only has to be in `~/Library/Fonts`.
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
    path::Path,
};

const LARGEST_FONT: u64 = 64 * 1024 * 1024;

/// The files worth installing: for each family the desktop OpenType files, else the desktop
/// TrueType files, else the TrueType files meant for the web.
fn choose(names: &[String]) -> Vec<&String> {
    let mut families: BTreeMap<&str, [Vec<&String>; 3]> = BTreeMap::new();
    for name in names {
        let lower = name.to_lowercase();
        let web = name.split('/').any(|part| part == "WEB");
        let group = match (lower.rsplit('.').next(), web) {
            (Some("otf"), false) => 0,
            (Some("ttf"), false) => 1,
            (Some("ttf"), true) => 2,
            _ => continue,
        };
        // A kit has one folder per family, each with a "Fonts" folder inside.
        let family = name.rfind("Fonts/").map_or("", |at| &name[..at]);
        families.entry(family).or_default()[group].push(name);
    }
    families.into_values().filter_map(|groups| groups.into_iter().find(|group| !group.is_empty())).flatten().collect()
}

/// Returns how many fonts were written.
pub fn install(zip: Vec<u8>, folder: &Path) -> Result<usize, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).map_err(|_| "The download is not a valid archive")?;
    let names: Vec<String> = archive.file_names().map(str::to_owned).collect();
    let chosen = choose(&names);
    if chosen.is_empty() {
        return Err("The download contains no fonts for this computer".into());
    }
    let failed = |error: std::io::Error| format!("Could not install the fonts: {error}");
    std::fs::create_dir_all(folder).map_err(failed)?;
    for name in &chosen {
        let mut bytes = Vec::new();
        let file = archive.by_name(name).map_err(|_| "The download is damaged")?;
        file.take(LARGEST_FONT).read_to_end(&mut bytes).map_err(failed)?;
        let own = name.rsplit('/').next().unwrap_or(name);
        std::fs::write(folder.join(crate::shared::file_name(own)), bytes).map_err(failed)?;
    }
    Ok(chosen.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn desktop_fonts_come_before_web_fonts_in_each_family() {
        let names = [
            "Kit/A_Complete/Fonts/OTF/A-Regular.otf",
            "Kit/A_Complete/Fonts/TTF/A-Variable.ttf",
            "Kit/A_Complete/Fonts/WEB/fonts/A-Regular.ttf",
            "Kit/B_Complete/Fonts/WEB/fonts/B-Regular.ttf",
            "Kit/B_Complete/License/FFL.txt",
        ]
        .map(str::to_owned);
        assert_eq!(choose(&names), [&names[0], &names[3]]);
    }

    #[test]
    fn fonts_are_written_into_the_folder_only() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("X/Fonts/OTF/../../../evil.otf", options).unwrap();
        zip.write_all(b"font").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("Library/Fonts");
        assert_eq!(install(bytes, &folder), Ok(1));
        assert_eq!(std::fs::read(folder.join("evil.otf")).unwrap(), b"font");
        assert!(install(b"no archive".to_vec(), &folder).is_err());
    }
}
