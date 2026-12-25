//! Reads the metadata of an image: EXIF, XMP and what the file format itself says.
use base64::Engine;
use exif::{Context, Exif, Field, In, Reader, Tag, Value};
use image::{metadata::Orientation, DynamicImage, ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use std::io::Cursor;

type Rows = Vec<(String, String)>;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Facts {
    /// Title of a group and its names and values.
    pub sections: Vec<(String, Rows)>,
    /// Latitude and longitude.
    pub place: Option<(f64, f64)>,
    /// A small picture as an address.
    pub preview: String,
}

/// The picture is kept with the window, so it has to stay small.
const PREVIEW: usize = 200 * 1024;
const SIDE: u32 = 640;
/// More pixels would take seconds and a gigabyte to shrink.
const MOST_PIXELS: u64 = 80_000_000;
const MOST_ROWS: usize = 300;

/// The format by the first bytes, and its type if a viewer can show it as it is.
fn format(bytes: &[u8]) -> Option<(&'static str, Option<&'static str>)> {
    let brand = bytes.get(4..12).filter(|part| part.starts_with(b"ftyp")).and_then(|part| part.get(4..8));
    Some(match bytes {
        [0xff, 0xd8, 0xff, ..] => ("JPEG", Some("image/jpeg")),
        [0x89, b'P', b'N', b'G', ..] => ("PNG", Some("image/png")),
        [b'G', b'I', b'F', b'8', ..] => ("GIF", Some("image/gif")),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ("WebP", Some("image/webp")),
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => ("TIFF", None),
        [b'B', b'M', ..] => ("BMP", None),
        _ => match brand? {
            b"avif" | b"avis" => ("AVIF", None),
            b"heic" | b"heix" | b"hevc" | b"heim" | b"heis" | b"mif1" | b"msf1" => ("HEIC", None),
            _ => return None,
        },
    })
}

pub fn read(bytes: &[u8]) -> Result<Facts, String> {
    let (name, kind) = format(bytes).ok_or("This is not an image in a format that can be read (JPEG, PNG, WebP, TIFF, HEIC, AVIF, GIF or BMP)")?;
    let size = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok().and_then(|reader| reader.into_dimensions().ok());
    let mut file: Rows = vec![("Format".into(), name.into()), ("File Size".into(), size_text(bytes.len()))];
    if let Some((width, height)) = size {
        file.push(("Image Width".into(), format!("{width} px")));
        file.push(("Image Height".into(), format!("{height} px")));
    }
    if name == "PNG" {
        file.extend(png_texts(bytes));
    }
    let mut facts = Facts { sections: vec![("File".into(), file)], ..Facts::default() };
    let found = Reader::new()
        .continue_on_error(true)
        .read_from_container(&mut Cursor::new(bytes))
        .or_else(|error| error.distill_partial_result(|_| {}));
    let exif = match found {
        Ok(exif) => Some(exif),
        Err(exif::Error::NotFound(_)) => None,
        Err(_) => {
            // GIF and BMP hold no EXIF, so the reader does not know them.
            if !matches!(name, "GIF" | "BMP") {
                facts.sections[0].1.push(("Note".into(), "The EXIF data of this file is damaged".into()));
            }
            None
        }
    };
    if let Some(exif) = &exif {
        let mut groups: Vec<(&str, Rows)> = ["Image", "Camera", "Location", "Interoperability", "Thumbnail"].map(|name| (name, vec![])).into();
        for field in exif.fields().take(MOST_ROWS) {
            let at = match (field.ifd_num, field.tag.context()) {
                (In::THUMBNAIL, _) => 4,
                (_, Context::Exif) => 1,
                (_, Context::Gps) => 2,
                (_, Context::Interop) => 3,
                _ => 0,
            };
            groups[at].1.push((tag_name(field.tag), value_text(field, exif)));
        }
        facts.sections.extend(groups.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(name, rows)| (name.to_owned(), rows)));
        facts.place = place(exif);
    }
    let xmp = xmp(bytes);
    if !xmp.is_empty() {
        facts.sections.push(("XMP".into(), xmp));
    }
    facts.preview = preview(bytes, kind, size, exif.as_ref()).unwrap_or_default();
    Ok(facts)
}

fn size_text(bytes: usize) -> String {
    match bytes {
        0..=1023 => format!("{bytes} bytes"),
        1024..=1_048_575 => format!("{:.1} KB ({bytes} bytes)", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB ({bytes} bytes)", bytes as f64 / 1_048_576.0),
    }
}

// ---------------------------------------------------------------- EXIF

/// Tags that Windows writes, as UTF-16.
const WINDOWS_TAGS: &[(u16, &str)] = &[(0x9c9b, "XPTitle"), (0x9c9c, "XPComment"), (0x9c9d, "XPAuthor"), (0x9c9e, "XPKeywords"), (0x9c9f, "XPSubject")];

fn tag_name(tag: Tag) -> String {
    if let Some((_, name)) = WINDOWS_TAGS.iter().find(|(number, _)| tag.context() == Context::Tiff && *number == tag.number()) {
        return (*name).into();
    }
    match tag.description() {
        Some(_) => tag.to_string(),
        None => format!("Tag 0x{:04X}", tag.number()),
    }
}

fn wide(bytes: &[u8], little: bool) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|pair| if little { u16::from_le_bytes(*pair) } else { u16::from_be_bytes(*pair) }).collect();
    String::from_utf16_lossy(&units).trim_matches(['\0', '\u{feff}', ' ']).to_owned()
}

fn value_text(field: &Field, exif: &Exif) -> String {
    let lossy = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_matches(['\0', ' ']).to_owned();
    let text = match &field.value {
        Value::Byte(bytes) if WINDOWS_TAGS.iter().any(|(number, _)| *number == field.tag.number()) => wide(bytes, true),
        Value::Ascii(parts) => parts.iter().map(|part| lossy(part)).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Undefined(bytes, _) if field.tag == Tag::UserComment => match bytes.split_at_checked(8) {
            Some((b"UNICODE\0", rest)) => wide(rest, exif.little_endian()),
            Some((_, rest)) => lossy(rest),
            None => String::new(),
        },
        Value::Undefined(bytes, _) if field.tag == Tag::MakerNote || bytes.len() > 64 => format!("{} bytes", bytes.len()),
        Value::Byte(bytes) if bytes.len() > 64 => format!("{} bytes", bytes.len()),
        _ => field.display_value().with_unit(exif).to_string(),
    };
    crate::shared::shorten(&text, 1000)
}

fn place(exif: &Exif) -> Option<(f64, f64)> {
    let angle = |tag: Tag, side: Tag, negative: u8, most: f64| {
        let Value::Rational(parts) = &exif.get_field(tag, In::PRIMARY)?.value else { return None };
        let part = |at: usize| parts.get(at).map_or(0.0, |part| part.to_f64());
        let degrees = part(0) + part(1) / 60.0 + part(2) / 3600.0;
        let south = matches!(&exif.get_field(side, In::PRIMARY)?.value, Value::Ascii(text) if text.first().and_then(|text| text.first()) == Some(&negative));
        let degrees = (degrees * 1e6).round() / 1e6 * if south { -1.0 } else { 1.0 };
        (degrees.is_finite() && degrees.abs() <= most && !parts.is_empty()).then_some(degrees)
    };
    let latitude = angle(Tag::GPSLatitude, Tag::GPSLatitudeRef, b'S', 90.0)?;
    let longitude = angle(Tag::GPSLongitude, Tag::GPSLongitudeRef, b'W', 180.0)?;
    // Cameras without a signal write zeros.
    (latitude != 0.0 || longitude != 0.0).then_some((latitude, longitude))
}

// ---------------------------------------------------------------- PNG and XMP

/// The plain text chunks of a PNG file.
fn png_texts(bytes: &[u8]) -> Rows {
    let mut out = vec![];
    let mut rest = bytes.get(8..).unwrap_or_default();
    while let (Some(head), true) = (rest.get(..8), out.len() < 50) {
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(data) = rest.get(8..8usize.saturating_add(length)) else { break };
        if matches!(&head[4..], b"tEXt" | b"iTXt") {
            let mut parts = data.splitn(2, |byte| *byte == 0);
            let (name, mut text) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            if head[4] == b'i' {
                // Compression, its method, the language and the translated name stand before the text.
                text = match text {
                    [0, _, more @ ..] => more.splitn(3, |byte| *byte == 0).nth(2).unwrap_or_default(),
                    _ => &[],
                };
            }
            let latin = |bytes: &[u8]| std::str::from_utf8(bytes).map_or_else(|_| bytes.iter().map(|byte| char::from(*byte)).collect(), str::to_owned);
            let name: String = latin(name);
            if !name.starts_with("XML:") && !text.is_empty() {
                out.push((name, crate::shared::shorten(&latin(text), 1000)));
            }
        }
        if &head[4..] == b"IEND" {
            break;
        }
        rest = rest.get(12usize.saturating_add(length)..).unwrap_or_default();
    }
    out
}

fn position(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    let first = *needle.first()?;
    let mut from = 0;
    while let Some(at) = bytes.get(from..)?.iter().position(|byte| *byte == first) {
        if bytes[from + at..].starts_with(needle) {
            return Some(from + at);
        }
        from += at + 1;
    }
    None
}

/// XMP is a piece of XML that every format holds as plain text.
fn xmp(bytes: &[u8]) -> Rows {
    let piece = || {
        let start = position(bytes, b"<x:xmpmeta")?;
        let end = position(&bytes[start..], b"</x:xmpmeta>")? + b"</x:xmpmeta>".len();
        std::str::from_utf8(&bytes[start..start + end]).ok().filter(|text| text.len() < 2 * 1024 * 1024)
    };
    let Some(page) = piece().and_then(|text| roxmltree::Document::parse(text).ok()) else {
        return vec![];
    };
    const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    let name = |node: roxmltree::Node, space: Option<&str>, name: &str| match space.and_then(|space| node.lookup_prefix(space)) {
        Some(prefix) => format!("{prefix}:{name}"),
        None => name.to_owned(),
    };
    let mut out = vec![];
    for about in page.descendants().filter(|node| node.has_tag_name((RDF, "Description")) && node.parent_element().is_some_and(|above| above.has_tag_name((RDF, "RDF")))) {
        for attribute in about.attributes().filter(|attribute| attribute.namespace() != Some(RDF)) {
            out.push((name(about, attribute.namespace(), attribute.name()), attribute.value().to_owned()));
        }
        for child in about.children().filter(roxmltree::Node::is_element) {
            let rows: Vec<&str> = child.descendants().filter(roxmltree::Node::is_text).filter_map(|text| text.text()).map(str::trim).filter(|text| !text.is_empty()).collect();
            if !rows.is_empty() {
                out.push((name(child, child.tag_name().namespace(), child.tag_name().name()), crate::shared::shorten(&rows.join(", "), 1000)));
            }
        }
    }
    out.truncate(MOST_ROWS);
    out
}

// ---------------------------------------------------------------- Preview

fn address(kind: &str, bytes: &[u8]) -> String {
    format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn encoded(image: &DynamicImage) -> Option<String> {
    let mut out = Cursor::new(vec![]);
    if image.color().has_alpha() {
        image.write_to(&mut out, ImageFormat::Png).ok()?;
        if out.get_ref().len() <= PREVIEW {
            return Some(address("image/png", out.get_ref()));
        }
        out = Cursor::new(vec![]);
    }
    DynamicImage::ImageRgb8(image.to_rgb8()).write_to(&mut out, ImageFormat::Jpeg).ok()?;
    (out.get_ref().len() <= 2 * PREVIEW).then(|| address("image/jpeg", out.get_ref()))
}

fn preview(bytes: &[u8], kind: Option<&str>, size: Option<(u32, u32)>, exif: Option<&Exif>) -> Option<String> {
    let number = |tag: Tag, part: In| exif?.get_field(tag, part)?.value.get_uint(0);
    let turned = number(Tag::Orientation, In::PRIMARY).and_then(|n| u8::try_from(n).ok()).and_then(Orientation::from_exif);
    let turned = turned.unwrap_or(Orientation::NoTransforms);
    if let Some(kind) = kind.filter(|_| bytes.len() <= PREVIEW && turned == Orientation::NoTransforms) {
        return Some(address(kind, bytes));
    }
    let shrunk = || {
        let (width, height) = size?;
        if u64::from(width) * u64::from(height) > MOST_PIXELS {
            return None;
        }
        let mut image = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.decode().ok()?;
        if width > SIDE || height > SIDE {
            image = image.thumbnail(SIDE, SIDE);
        }
        image.apply_orientation(turned);
        encoded(&image)
    };
    shrunk().or_else(|| {
        // The small picture that the camera has put into the file.
        let start = number(Tag::JPEGInterchangeFormat, In::THUMBNAIL)? as usize;
        let length = number(Tag::JPEGInterchangeFormatLength, In::THUMBNAIL)? as usize;
        let picture = exif?.buf().get(start..start.checked_add(length)?)?;
        (picture.starts_with(&[0xff, 0xd8]) && picture.len() <= PREVIEW).then(|| address("image/jpeg", picture))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use exif::{experimental::Writer, Rational};

    fn field(tag: Tag, value: Value) -> Field {
        Field { tag, ifd_num: In::PRIMARY, value }
    }

    fn angle(parts: [u32; 3]) -> Value {
        Value::Rational(parts.map(|part| Rational { num: part, denom: 1 }).into())
    }

    /// A JPEG file with the given fields and an XMP part.
    fn photo(fields: &[Field], xmp: &str) -> Vec<u8> {
        let mut picture = Cursor::new(vec![]);
        DynamicImage::new_rgb8(800, 400).write_to(&mut picture, ImageFormat::Jpeg).unwrap();
        let mut writer = Writer::new();
        fields.iter().for_each(|field| writer.push_field(field));
        let mut tiff = Cursor::new(vec![]);
        writer.write(&mut tiff, false).unwrap();
        let mut out = vec![0xff, 0xd8];
        for (head, data) in [(&b"Exif\0\0"[..], tiff.into_inner()), (&b"http://ns.adobe.com/xap/1.0/\0"[..], xmp.as_bytes().to_vec())] {
            out.extend([0xff, 0xe1]);
            out.extend(u16::try_from(head.len() + data.len() + 2).unwrap().to_be_bytes());
            out.extend(head);
            out.extend(data);
        }
        out.extend(&picture.get_ref()[2..]);
        out
    }

    const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="5"><dc:subject><rdf:Bag><rdf:li>море</rdf:li><rdf:li>sun</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>"#;

    fn get<'a>(facts: &'a Facts, section: &str, name: &str) -> Option<&'a str> {
        let (_, rows) = facts.sections.iter().find(|(known, _)| known == section)?;
        rows.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    #[test]
    fn a_photo_tells_everything() {
        let fields = [
            field(Tag::Model, Value::Ascii(vec!["Камера 1".into()])),
            field(Tag::Orientation, Value::Short(vec![6])),
            field(Tag::ExposureTime, Value::Rational(vec![Rational { num: 1, denom: 200 }])),
            field(Tag::GPSLatitude, angle([33, 51, 36])),
            field(Tag::GPSLatitudeRef, Value::Ascii(vec!["S".into()])),
            field(Tag::GPSLongitude, angle([151, 12, 0])),
            field(Tag::GPSLongitudeRef, Value::Ascii(vec!["E".into()])),
        ];
        let facts = read(&photo(&fields, XMP)).unwrap();
        assert_eq!(get(&facts, "File", "Image Width"), Some("800 px"));
        assert_eq!(get(&facts, "Image", "Model"), Some("Камера 1"));
        assert_eq!(get(&facts, "Camera", "ExposureTime"), Some("1/200 s"));
        assert_eq!(facts.place, Some((-33.86, 151.2)));
        assert_eq!((get(&facts, "XMP", "xmp:Rating"), get(&facts, "XMP", "dc:subject")), (Some("5"), Some("море, sun")));
        // The picture lies on its side, so the preview is turned.
        let data = facts.preview.strip_prefix("data:image/jpeg;base64,").unwrap();
        let small = image::load_from_memory(&base64::engine::general_purpose::STANDARD.decode(data).unwrap()).unwrap();
        assert_eq!((small.width(), small.height()), (320, 640));
    }

    #[test]
    fn plain_and_broken_files() {
        let mut png = Cursor::new(vec![]);
        DynamicImage::new_rgba8(4, 2).write_to(&mut png, ImageFormat::Png).unwrap();
        let mut png = png.into_inner();
        let text = b"Author\0\xc9ric";
        let mut chunk = u32::try_from(text.len()).unwrap().to_be_bytes().to_vec();
        chunk.extend(b"tEXt");
        chunk.extend(text);
        chunk.extend([0; 4]);
        png.splice(33..33, chunk);
        let facts = read(&png).unwrap();
        assert_eq!((facts.sections.len(), get(&facts, "File", "Author"), get(&facts, "File", "Image Height")), (1, Some("Éric"), Some("2 px")));
        assert!(facts.preview.starts_with("data:image/png"));
        assert!(read(b"").is_err() && read(b"<html>").is_err() && read("Привет, мир!".as_bytes()).is_err());

        let photo = photo(&[field(Tag::Model, Value::Ascii(vec![b"X".to_vec()]))], XMP);
        for cut in (0..photo.len()).step_by(37) {
            let _ = read(&photo[..cut]);
        }
        let mut damaged = photo.clone();
        for at in (20..120).step_by(3) {
            damaged[at] ^= 0xff;
            let _ = read(&damaged);
        }
    }
}
