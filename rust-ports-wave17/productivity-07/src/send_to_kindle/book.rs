//! The e-book: an article in Markdown becomes an EPUB file with its pictures inside.
use super::covers::Picture;
use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag, TagEnd};
use std::{collections::HashMap, io::{Cursor, Write}};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

fn parse(markdown: &str) -> Parser<'_> {
    Parser::new_ext(markdown, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH)
}

/// The addresses of the pictures in an article, each once.
pub fn pictures(markdown: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for event in parse(markdown) {
        if let Event::Start(Tag::Image { dest_url, .. }) = event {
            if !found.iter().any(|known| **known == *dest_url) {
                found.push(dest_url.into_string());
            }
        }
    }
    found
}

/// The article as XHTML. A picture that is not in `inside` leaves its description behind, because
/// a book may not point outside. HTML written into the text stays text.
fn body(markdown: &str, inside: &HashMap<String, String>, links: bool) -> String {
    let mut open_pictures = vec![];
    let events = parse(markdown).filter_map(|event| match event {
        Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
            let place = inside.get(dest_url.as_ref()).cloned();
            open_pictures.push(place.is_some());
            place.map(|place| Event::Start(Tag::Image { link_type, dest_url: CowStr::from(place), title, id }))
        }
        Event::End(TagEnd::Image) => open_pictures.pop().unwrap_or(true).then_some(Event::End(TagEnd::Image)),
        Event::Start(Tag::Link { .. }) | Event::End(TagEnd::Link) if !links => None,
        Event::Html(text) | Event::InlineHtml(text) => Some(Event::Text(text)),
        event => Some(event),
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

/// XML forbids most control characters, escaped or not.
fn allowed(text: &str) -> String {
    text.chars().filter(|c| matches!(c, '\n' | '\t') || (!c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}'))).collect()
}

fn escape(text: &str) -> String {
    allowed(text).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub struct Book<'a> {
    pub title: &'a str,
    /// The website, which stands where a book has its author.
    pub author: &'a str,
    pub language: &'a str,
    pub markdown: &'a str,
    pub links: bool,
    /// Mail readers do not show the file name, so there the text begins with the title.
    pub heading: bool,
    /// Pictures with their address in the text.
    pub pictures: Vec<(String, Picture)>,
    /// A JPEG.
    pub cover: Option<Vec<u8>>,
}

fn document(title: &str, language: &str, style: &str, body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" lang=\"{language}\" xml:lang=\"{language}\">\n<head><meta charset=\"UTF-8\"/><title>{title}</title><style>{style}</style></head>\n<body>\n{body}\n</body>\n</html>\n"
    )
}

impl Book<'_> {
    pub fn build(&self) -> Result<Vec<u8>, String> {
        let (title, author, language) = (escape(self.title), escape(self.author), escape(self.language));
        let mut places = HashMap::new();
        let mut items = String::new();
        let mut parts: Vec<(String, &[u8])> = vec![];
        for (index, (address, picture)) in self.pictures.iter().enumerate() {
            let place = format!("images/image-{}{}", index + 1, picture.ending);
            items += &format!("    <item id=\"image-{}\" href=\"{place}\" media-type=\"{}\"/>\n", index + 1, picture.mime);
            parts.push((place.clone(), &picture.bytes));
            places.insert(address.clone(), place);
        }
        let (mut meta, mut first) = (String::new(), "");
        let front = document(&title, &language, "html, body { margin: 0; padding: 0; height: 100%; } img { display: block; width: 100%; height: 100%; object-fit: contain; }", &format!("<img src=\"images/cover.jpg\" alt=\"{title}\"/>"));
        if let Some(cover) = &self.cover {
            meta = "    <meta name=\"cover\" content=\"cover-image\"/>\n".into();
            items += "    <item id=\"cover-image\" href=\"images/cover.jpg\" media-type=\"image/jpeg\" properties=\"cover-image\"/>\n    <item id=\"cover\" href=\"cover.xhtml\" media-type=\"application/xhtml+xml\"/>\n";
            first = "    <itemref idref=\"cover\"/>\n";
            parts.push(("images/cover.jpg".into(), cover));
            parts.push(("cover.xhtml".into(), front.as_bytes()));
        }
        let heading = if self.heading { format!("<header><h1>{title}</h1></header>\n") } else { String::new() };
        let text = document(&title, &language, "h1 { font-size: 1.2em; margin: 0 0 0.6em; line-height: 1.2; } img { max-width: 100%; }", &format!("{heading}<article>\n{}</article>", body(&allowed(self.markdown), &places, self.links)));
        let contents = document(&title, &language, "", &format!("<nav epub:type=\"toc\" id=\"toc\"><ol><li><a href=\"chapter.xhtml\">{title}</a></li></ol></nav>"));
        let mut id = [0_u8; 16];
        getrandom::fill(&mut id).map_err(|_| "The book got no number of its own")?;
        let id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
        let changed = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
        let package = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<package version=\"3.0\" xmlns=\"http://www.idpf.org/2007/opf\" unique-identifier=\"book\">\n  <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n    <dc:identifier id=\"book\">tezbar:{id}</dc:identifier>\n    <dc:title>{title}</dc:title>\n    <dc:language>{language}</dc:language>\n    <dc:creator>{author}</dc:creator>\n    <meta property=\"dcterms:modified\">{changed}</meta>\n{meta}  </metadata>\n  <manifest>\n    <item id=\"nav\" properties=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\"/>\n    <item id=\"chapter\" href=\"chapter.xhtml\" media-type=\"application/xhtml+xml\"/>\n{items}  </manifest>\n  <spine>\n{first}    <itemref idref=\"chapter\"/>\n  </spine>\n</package>\n"
        );
        let container = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n  <rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles>\n</container>\n";

        // The kind of file has to come first and uncompressed.
        let mut zip = ZipWriter::new(Cursor::new(vec![]));
        let mut add = |name: &str, bytes: &[u8]| {
            let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file(name, options).map_err(|_| "The book could not be put together")?;
            zip.write_all(bytes).map_err(|_| "The book could not be put together")
        };
        add("mimetype", b"application/epub+zip")?;
        add("META-INF/container.xml", container.as_bytes())?;
        for (name, bytes) in [("content.opf", package.as_bytes()), ("nav.xhtml", contents.as_bytes()), ("chapter.xhtml", text.as_bytes())] {
            add(&format!("OEBPS/{name}"), bytes)?;
        }
        for (name, bytes) in parts {
            add(&format!("OEBPS/{name}"), bytes)?;
        }
        Ok(zip.finish().map_err(|_| "The book could not be put together")?.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn a_book_has_its_parts_in_order() {
        let picture = || Picture { bytes: vec![1, 2, 3], mime: "image/png", ending: ".png", width: 1, height: 1 };
        let book = Book {
            title: "A & <B> \u{1}", author: "a.example", language: "ru", links: true, heading: true, cover: Some(vec![9]),
            markdown: "Hi **you** <script>x</script>\n\n![One](https://a.example/1.png) ![Two](https://a.example/2.png)\n\n[go](https://a.example/?a=1&b=2)\n\n- a\n- b\n\n---",
            pictures: vec![("https://a.example/1.png".into(), picture())],
        };
        let bytes = book.build().unwrap();
        assert_eq!(&bytes[30..58], b"mimetypeapplication/epub+zip");
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut file = |name: &str| {
            let mut text = String::new();
            zip.by_name(name).unwrap().read_to_string(&mut text).unwrap();
            text
        };
        let chapter = file("OEBPS/chapter.xhtml");
        for part in ["<h1>A &amp; &lt;B&gt; </h1>", "<strong>you</strong> &lt;script&gt;x&lt;/script&gt;", "<img src=\"images/image-1.png\" alt=\"One\" /> Two", "?a=1&amp;b=2\">go</a>", "<hr />"] {
            assert!(chapter.contains(part), "{part} in {chapter}");
        }
        let package = file("OEBPS/content.opf");
        assert!(package.contains("properties=\"cover-image\"") && package.contains("href=\"images/image-1.png\" media-type=\"image/png\"") && package.contains("<dc:language>ru<"));
        assert!(file("OEBPS/cover.xhtml").contains("images/cover.jpg") && file("META-INF/container.xml").contains("OEBPS/content.opf"));
    }

    #[test]
    fn links_can_be_left_out() {
        let text = body("[go **on**](https://a.example/) ![x](y)", &HashMap::new(), false);
        assert_eq!(text.trim(), "<p>go <strong>on</strong> x</p>");
        assert_eq!(pictures("![a](https://a.example/1) ![b](https://a.example/1)\n\n[![c](https://a.example/2)](https://a.example/)"), ["https://a.example/1", "https://a.example/2"]);
    }
}
