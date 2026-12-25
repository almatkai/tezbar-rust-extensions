//! The two things the extensions of this lane read from a web page.
use scraper::{Html, Selector};
use tezbar_port_kit::ui;

fn texts(page: &Html, selector: &str) -> Vec<String> {
    let Ok(selector) = Selector::parse(selector) else { return vec![] };
    let words = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    page.select(&selector).map(|found| words(found.text().collect())).filter(|text| !text.is_empty()).collect()
}

/// The title of a page; empty when it has none.
pub fn title(source: &str) -> String {
    let found = texts(&Html::parse_document(source), "head title").into_iter().next().unwrap_or_default();
    ui::clean_line(&found, 300)
}

/// The text of all paragraphs, each on lines of its own.
pub fn paragraphs(source: &str) -> Vec<String> {
    texts(&Html::parse_document(source), "p")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_paragraphs_are_plain_text() {
        let page = "<html><head><title> Новости \n &amp; погода 🌤 </title></head><body><svg><title>icon</title></svg>\
            <p>Первый <b>абзац</b></p><p> </p><div><p>Second</p></div></body></html>";
        assert_eq!(title(page), "Новости & погода 🌤");
        assert_eq!(paragraphs(page), ["Первый абзац", "Second"]);
        assert_eq!(title("<svg><title>icon</title></svg>"), "");
        assert!(title("").is_empty() && paragraphs("not html").is_empty());
        assert!(title(&format!("<title>{}</title>", "ж".repeat(9000))).len() <= 300);
    }
}
