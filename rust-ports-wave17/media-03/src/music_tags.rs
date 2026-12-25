//! Reading and changing the tags of an audio file, in all formats that `lofty` knows.
//!
//! A change is made in a copy beside the file. The copy takes its place only when it is complete
//! and its tags can be read back.
use crate::files;
use lofty::{
    config::{ParseOptions, WriteOptions},
    file::{AudioFile, FileType, TaggedFile, TaggedFileExt},
    probe::Probe,
    tag::{items::ENGLISH, ItemKey, ItemValue, Tag, TagItem, TagType},
};
use serde_json::{json, Map, Value};
use std::{fs, path::Path};

/// The tags shown and edited, with their titles.
pub const FIELDS: [(&str, &str); 12] = [
    ("artist", "Artist"),
    ("title", "Title"),
    ("album", "Album"),
    ("albumArtist", "Album Artist"),
    ("composer", "Composer"),
    ("genre", "Genre"),
    ("year", "Year"),
    ("trackNumber", "Track Number"),
    ("trackTotal", "All Tracks"),
    ("discNumber", "Disc Number"),
    ("discTotal", "All Discs"),
    ("comment", "Comments"),
];

fn open(path: &Path, everything: bool) -> Result<TaggedFile, String> {
    let options = ParseOptions::new().read_properties(false).read_cover_art(everything);
    let probe = Probe::open(path).map_err(|_| "The file could not be opened")?;
    let probe = probe.options(options).guess_file_type().map_err(|_| "The file could not be read")?;
    probe.read().map_err(|_| "This is not an audio file whose tags can be read".into())
}

/// A positive whole number as text without leading zeros, or nothing.
pub fn whole(raw: &str) -> Option<u32> {
    let raw = raw.trim();
    raw.bytes().all(|b| b.is_ascii_digit()).then(|| raw.parse().ok())?.filter(|number| *number > 0)
}

fn number(raw: &str) -> String {
    whole(raw).map(|number| number.to_string()).unwrap_or_default()
}

fn joined(tag: &Tag, key: ItemKey, between: &str) -> String {
    tag.get_strings(key).map(str::trim).filter(|value| !value.is_empty()).collect::<Vec<_>>().join(between)
}

/// The two halves of a number such as "3/12"; some programs write both into one place.
fn halves(tag: &Tag, first: ItemKey, second: ItemKey) -> (String, String) {
    let raw = tag.get_string(first).unwrap_or_default();
    let (left, right) = raw.split_once('/').unwrap_or((raw, ""));
    let total = tag.get_string(second).map(number).filter(|total| !total.is_empty()).unwrap_or_else(|| number(right));
    (number(left), total)
}

/// The place of the comment to show: the one without a description, if there is one. The order in
/// the file does not decide, because writing can change it. iTunes keeps technical values in
/// comments; those are left out.
fn shown_comment<'a>(comments: impl Iterator<Item = &'a TagItem>) -> Option<usize> {
    let shown = |comment: &TagItem| comment.value().text().is_some_and(|text| !text.trim().is_empty()) && !comment.description().starts_with("iTun");
    let all = comments.enumerate().filter(|(_, comment)| shown(comment));
    all.min_by_key(|(_, comment)| (comment.description().to_owned(), *comment.lang())).map(|(index, _)| index)
}

fn value_in(tag: &Tag, field: &str) -> String {
    match field {
        "title" => joined(tag, ItemKey::TrackTitle, ", "),
        "artist" => joined(tag, ItemKey::TrackArtist, ", "),
        "album" => joined(tag, ItemKey::AlbumTitle, ", "),
        "albumArtist" => joined(tag, ItemKey::AlbumArtist, "; "),
        "composer" => joined(tag, ItemKey::Composer, "; "),
        "genre" => joined(tag, ItemKey::Genre, "; "),
        "year" => {
            let of = |key| tag.get_string(key).map(|date| number(date.get(..4).unwrap_or(date))).filter(|year| !year.is_empty());
            of(ItemKey::RecordingDate).or_else(|| of(ItemKey::Year)).unwrap_or_default()
        }
        "trackNumber" => halves(tag, ItemKey::TrackNumber, ItemKey::TrackTotal).0,
        "trackTotal" => halves(tag, ItemKey::TrackNumber, ItemKey::TrackTotal).1,
        "discNumber" => halves(tag, ItemKey::DiscNumber, ItemKey::DiscTotal).0,
        "discTotal" => halves(tag, ItemKey::DiscNumber, ItemKey::DiscTotal).1,
        "comment" => {
            let shown = shown_comment(tag.get_items(ItemKey::Comment)).and_then(|index| tag.get_items(ItemKey::Comment).nth(index));
            shown.and_then(|item| item.value().text()).unwrap_or_default().to_owned()
        }
        _ => String::new(),
    }
}

/// The value of a field in the main tag of the format, otherwise in any other tag of the file.
fn fields(file: &TaggedFile) -> Map<String, Value> {
    let main = file.primary_tag_type();
    let ordered = || file.tag(main).into_iter().chain(file.tags().iter().filter(move |tag| tag.tag_type() != main));
    FIELDS.iter().map(|(name, _)| ((*name).to_owned(), json!(ordered().map(|tag| value_in(tag, name)).find(|value| !value.is_empty()).unwrap_or_default()))).collect()
}

/// The tags of the file as an object with the names of `FIELDS`; what is not set is empty.
pub fn read(path: &Path) -> Result<Value, String> {
    Ok(Value::Object(fields(&open(path, false)?)))
}

fn parts(value: &str) -> impl Iterator<Item = &str> {
    value.split(';').map(str::trim).filter(|part| !part.is_empty())
}

/// Puts `values` in place of what `key` has. Formats without the key ignore it.
fn put<'a>(tag: &mut Tag, key: ItemKey, values: impl Iterator<Item = &'a str>) {
    tag.remove_key(key);
    let values: Vec<&str> = values.collect();
    if matches!(tag.tag_type(), TagType::RiffInfo | TagType::AiffText | TagType::DffText) {
        // These hold one value for each key.
        if !values.is_empty() {
            tag.insert_text(key, values.join("; "));
        }
        return;
    }
    for value in values {
        tag.push(TagItem::new(key, ItemValue::Text(value.to_owned())));
    }
}

fn change(tag: &mut Tag, field: &str, value: &str) {
    let value = value.trim();
    let one = || Some(value).filter(|value| !value.is_empty()).into_iter();
    let halved = |tag: &mut Tag, keys: [ItemKey; 2], at: usize| {
        let (first, second) = halves(tag, keys[0], keys[1]);
        let mut both = [first, second];
        both[at] = number(value);
        for (key, value) in keys.into_iter().zip(&both) {
            put(tag, key, Some(value.as_str()).filter(|value| !value.is_empty()).into_iter());
        }
    };
    match field {
        "title" => put(tag, ItemKey::TrackTitle, one()),
        "album" => put(tag, ItemKey::AlbumTitle, one()),
        "artist" => {
            put(tag, ItemKey::TrackArtist, one());
            // Players prefer the list of artists, which would still name the previous one.
            put(tag, ItemKey::TrackArtists, one());
        }
        "albumArtist" => {
            put(tag, ItemKey::AlbumArtist, one());
            put(tag, ItemKey::AlbumArtists, parts(value));
        }
        "composer" => put(tag, ItemKey::Composer, parts(value)),
        "genre" => put(tag, ItemKey::Genre, parts(value)),
        "year" => {
            put(tag, ItemKey::RecordingDate, one());
            if tag.get(ItemKey::Year).is_some() {
                put(tag, ItemKey::Year, one());
            }
        }
        "trackNumber" => halved(tag, [ItemKey::TrackNumber, ItemKey::TrackTotal], 0),
        "trackTotal" => halved(tag, [ItemKey::TrackNumber, ItemKey::TrackTotal], 1),
        "discNumber" => halved(tag, [ItemKey::DiscNumber, ItemKey::DiscTotal], 0),
        "discTotal" => halved(tag, [ItemKey::DiscNumber, ItemKey::DiscTotal], 1),
        "comment" => comment(tag, value),
        _ => {}
    }
}

/// Changes only the comment that is shown and keeps its language; the others stay.
fn comment(tag: &mut Tag, value: &str) {
    let mut all: Vec<TagItem> = tag.take(ItemKey::Comment).collect();
    let shown = shown_comment(all.iter());
    if value.is_empty() {
        if let Some(shown) = shown {
            all.remove(shown);
        }
    } else {
        let mut item = TagItem::new(ItemKey::Comment, ItemValue::Text(value.to_owned()));
        match shown {
            Some(shown) => {
                item.set_lang(*all[shown].lang());
                item.set_description(all[shown].description().to_owned());
                all[shown] = item;
            }
            None => {
                item.set_lang(ENGLISH);
                all.insert(0, item);
            }
        }
    }
    for item in all {
        tag.push(item);
    }
}

/// Takes over what only an outdated tag has.
fn absorb(main: &mut Tag, old: &Tag) {
    let known: Vec<ItemKey> = main.items().map(TagItem::key).collect();
    for item in old.items().filter(|item| !known.contains(&item.key())) {
        main.push(item.clone());
    }
    if main.pictures().is_empty() {
        for picture in old.pictures() {
            main.push_picture(picture.clone());
        }
    }
}

/// Tags that do not belong into a file of this type, or that cannot hold long texts. Their
/// content moves into the main tag.
fn outdated(kind: FileType) -> &'static [TagType] {
    match kind {
        FileType::Flac => &[TagType::Id3v2, TagType::Id3v1],
        FileType::Mpeg | FileType::Aac | FileType::Wav => &[TagType::Id3v1],
        _ => &[],
    }
}

fn change_copy(copy: &Path, changes: &[(&str, String)]) -> Result<(), String> {
    let refused = |_| "The tags of this file could not be changed. The file is as it was.".to_owned();
    let mut file = open(copy, true)?;
    let mut main = file.remove(file.primary_tag_type()).unwrap_or_else(|| Tag::new(file.primary_tag_type()));
    for kind in outdated(file.file_type()) {
        if let Some(old) = file.remove(*kind) {
            absorb(&mut main, &old);
            kind.remove_from_path(copy, WriteOptions::default()).map_err(refused)?;
        }
    }
    let others: Vec<TagType> = file.tags().iter().map(Tag::tag_type).collect();
    for (field, value) in changes {
        change(&mut main, field, value);
        for kind in &others {
            if let Some(tag) = file.tag_mut(*kind) {
                change(tag, field, value);
            }
        }
    }
    file.insert_tag(main);
    file.save_to_path(copy, WriteOptions::default()).map_err(refused)?;
    let written = fields(&open(copy, false)?);
    // Behind a removed comment there may be another one, which is shown from now on.
    for (field, value) in changes.iter().filter(|(field, value)| *field != "comment" || !value.trim().is_empty()) {
        let kept = written.get(*field).and_then(Value::as_str).is_some_and(|now| !now.is_empty());
        if kept == value.trim().is_empty() {
            let title = FIELDS.iter().find(|(name, _)| name == field).map_or(*field, |(_, title)| title);
            return Err(format!("This type of file cannot take this value for {title}. The file is as it was."));
        }
    }
    Ok(())
}

/// Writes the given fields and leaves all others as they are. An empty value removes a tag.
pub fn write(path: &Path, changes: &[(&str, String)]) -> Result<(), String> {
    let failed = |error: std::io::Error| files::failed("The file could not be changed", &error);
    // A link stays a link: the file it leads to is changed.
    let linked = path.symlink_metadata().is_ok_and(|file| file.file_type().is_symlink());
    let path = if linked { path.canonicalize().map_err(failed)? } else { path.to_owned() };
    let folder = path.parent().ok_or("The file could not be found")?;
    let ending = path.extension().map(|ending| format!(".{}", ending.to_string_lossy())).unwrap_or_default();
    let copy = files::fresh(folder, &ending).map_err(failed)?.into_temp_path();
    fs::copy(&path, &copy).map_err(failed)?;
    change_copy(&copy, changes)?;
    fs::OpenOptions::new().write(true).open(&copy).and_then(|file| file.sync_all()).map_err(failed)?;
    copy.persist(&path).map_err(|error| failed(error.error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A few silent MPEG frames.
    fn sound() -> Vec<u8> {
        let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
        frame.resize(417, 0);
        frame.repeat(4)
    }

    fn id3(version: u8, frames: &[(&str, &[u8])]) -> Vec<u8> {
        let mut body = vec![];
        for (name, data) in frames {
            body.extend_from_slice(name.as_bytes());
            body.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
            body.extend_from_slice(&[0, 0]);
            body.extend_from_slice(data);
        }
        let size = u32::try_from(body.len()).unwrap();
        let size = [21, 14, 7, 0].map(|shift| u8::try_from(size >> shift & 0x7f).unwrap());
        [b"ID3".as_slice(), &[version, 0, 0], &size, &body].concat()
    }

    fn id3v1(title: &str, album: &str) -> Vec<u8> {
        let mut tag = b"TAG".to_vec();
        for (text, width) in [(title, 30), ("", 30), (album, 30), ("1999", 4), ("", 30)] {
            let mut field = text.as_bytes().to_vec();
            field.resize(width, 0);
            tag.extend(field);
        }
        tag.push(17);
        tag
    }

    fn file(folder: &tempfile::TempDir, name: &str, parts: &[&[u8]]) -> PathBuf {
        let path = folder.path().join(name);
        fs::write(&path, parts.concat()).unwrap();
        path
    }

    fn edit(path: &Path, changes: &[(&str, &str)]) -> Result<(), String> {
        write(path, &changes.iter().map(|(field, value)| (*field, (*value).to_owned())).collect::<Vec<_>>())
    }

    #[test]
    fn an_old_mp3_gets_one_new_tag_and_keeps_the_rest() {
        let folder = tempfile::tempdir().unwrap();
        let old = id3(3, &[
            ("TIT2", b"\0Old"), ("TPE1", b"\0Ann"), ("TRCK", b"\x003/12"), ("TYER", b"\x001998"), ("TBPM", b"\x00120"),
            ("COMM", b"\0deuiTunNORM\0 0001"), ("COMM", b"\0deu\0Gut"), ("COMM", b"\0fraX\0Bon"), ("PRIV", b"owner\0data"),
        ]);
        let path = file(&folder, "a.mp3", &[&old, &sound(), &id3v1("Old", "Only here")]);
        let tags = read(&path).unwrap();
        let of = |name: &str| tags[name].as_str().unwrap().to_owned();
        assert_eq!([of("title"), of("artist"), of("album"), of("year"), of("trackNumber"), of("trackTotal"), of("comment")], ["Old", "Ann", "Only here", "1998", "3", "12", "Gut"]);

        edit(&path, &[("title", "Новая 🎵"), ("genre", "Rock; Folk ;"), ("trackNumber", "4"), ("comment", "Besser"), ("albumArtist", "A; B")]).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!((&bytes[..4], &bytes[bytes.len() - sound().len()..] == sound().as_slice()), (b"ID3\x04".as_slice(), true));
        let has = |needle: &[u8]| bytes.windows(needle.len()).any(|part| part == needle);
        assert!(has(b"owner\0data") && has(b"TBPM") && has(b"deu") && has(b"Bon") && has(b"iTunNORM"));
        let tags = read(&path).unwrap();
        for (name, value) in [("title", "Новая 🎵"), ("artist", "Ann"), ("album", "Only here"), ("genre", "Rock; Folk"), ("trackNumber", "4"), ("trackTotal", "12"), ("comment", "Besser"), ("albumArtist", "A; B"), ("year", "1998")] {
            assert_eq!(tags[name], value, "{name}");
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn empty_values_remove_tags() {
        let folder = tempfile::tempdir().unwrap();
        let path = file(&folder, "a.mp3", &[&id3(4, &[("TIT2", b"\0Old"), ("TPOS", b"\x001/2"), ("COMM", b"\0eng\0One"), ("COMM", b"\0engsecond\0Two")]), &sound()]);
        edit(&path, &[("title", " "), ("discTotal", ""), ("comment", ""), ("year", "")]).unwrap();
        let tags = read(&path).unwrap();
        assert_eq!([&tags["title"], &tags["discNumber"], &tags["discTotal"], &tags["comment"]], ["", "1", "", "Two"]);
    }

    #[test]
    fn a_file_without_tags_gets_them() {
        let folder = tempfile::tempdir().unwrap();
        let mut wav = b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0data\x08\0\0\0".to_vec();
        wav.extend([0u8; 8]);
        for path in [file(&folder, "a.mp3", &[&sound()]), file(&folder, "b.wav", &[&wav])] {
            assert_eq!(read(&path).unwrap()["title"], "");
            edit(&path, &[("title", "One"), ("year", "2020"), ("composer", "C")]).unwrap();
            let tags = read(&path).unwrap();
            assert_eq!([&tags["title"], &tags["year"], &tags["composer"]], ["One", "2020", "C"]);
        }
    }

    #[test]
    fn a_tag_before_flac_moves_into_its_comments() {
        let folder = tempfile::tempdir().unwrap();
        let info = [b"fLaC".as_slice(), &[0, 0, 0, 34], &[0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0x0a, 0xc4, 0x42, 0xf0, 0, 0, 0, 0], &[0; 16]].concat();
        let comments = b"\x01\0\0\0TRACKNUMBER=2/9";
        let mut block = b"\x03\0\0\0Abc".to_vec();
        block.extend([1, 0, 0, 0, 15, 0, 0, 0]);
        block.extend(&comments[4..]);
        let block = [&[0x84, 0, 0, u8::try_from(block.len()).unwrap()], block.as_slice()].concat();
        let path = file(&folder, "a.flac", &[&id3(3, &[("TPE1", b"\0Ann")]), &info, &block, &[0xff, 0xf8]]);
        assert_eq!([&read(&path).unwrap()["artist"], &read(&path).unwrap()["trackTotal"]], ["Ann", "9"]);
        edit(&path, &[("trackNumber", "3")]).unwrap();
        let tags = read(&path).unwrap();
        assert_eq!([&tags["artist"], &tags["trackNumber"], &tags["trackTotal"]], ["Ann", "3", "9"]);
        assert!(fs::read(&path).unwrap().starts_with(b"fLaC"));
    }

    #[test]
    fn other_files_are_refused_and_untouched() {
        let folder = tempfile::tempdir().unwrap();
        for (name, content) in [("a.mp3", b"not music at all".as_slice()), ("b.flac", b""), ("c.wav", b"RIFF")] {
            let path = file(&folder, name, &[content]);
            assert!(edit(&path, &[("title", "x")]).is_err(), "{name}");
            assert_eq!(fs::read(&path).unwrap(), content);
        }
        assert!(read(&folder.path().join("missing.mp3")).is_err());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
    }

    #[test]
    fn numbers_are_positive_and_whole() {
        assert_eq!((whole(" 012 "), whole("0"), whole("-1"), whole("1a"), whole(""), whole("99999999999")), (Some(12), None, None, None, None, None));
    }
}
