//! Smallpdf: a list of the tools of smallpdf.com, which open in the browser.
//!
//! The original marks every address with its name for the statistics of the website. That is left out.
use crate::kit::{self, Panel, Step, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Name, page and purpose.
type Tool = (&'static str, &'static str, &'static str);

const SECTIONS: [(&str, &str, &[Tool]); 10] = [
    ("Compress", "🗜️", &[("Compress PDF", "compress-pdf", "Make a PDF file smaller")]),
    ("Convert", "🔄", &[("PDF Converter", "pdf-converter", "Turn files into PDF and back")]),
    (
        "AI PDF",
        "✨",
        &[
            ("Chat with PDF", "chat-pdf", "Ask a document questions"),
            ("AI PDF Summarizer", "pdf-summarizer", "Get a short version of a document"),
            ("Translate PDF", "translate-pdf", "Read a document in another language"),
            ("AI Question Generator", "question-generator", "Make questions from a document"),
        ],
    ),
    (
        "Organize",
        "🗂️",
        &[
            ("Merge PDF", "merge-pdf", "Join several files into one"),
            ("Split PDF", "split-pdf", "Make several files out of one"),
            ("Rotate PDF", "rotate-pdf", "Turn pages the right way up"),
            ("Delete PDF Pages", "delete-pages-from-pdf", "Take pages out"),
            ("Extract PDF Pages", "extract-pdf-pages", "Save some pages as a file of their own"),
            ("Organize PDF", "organize-pdf", "Change the order of pages"),
        ],
    ),
    (
        "View & Edit",
        "✏️",
        &[
            ("Edit PDF", "edit-pdf", "Add text, pictures and shapes"),
            ("PDF Annotator", "pdf-annotator", "Highlight and comment"),
            ("PDF Reader", "pdf-reader", "Read a document in the browser"),
            ("Number Pages", "add-page-numbers-to-pdf", "Put numbers on the pages"),
            ("Crop PDF", "crop-pdf", "Cut the margins"),
            ("Redact PDF", "redact-pdf", "Black out what others must not read"),
            ("Watermark PDF", "watermark-pdf", "Put a text or picture over the pages"),
            ("Share PDF", "share-document", "Send a document as a link"),
        ],
    ),
    (
        "Convert from PDF",
        "📤",
        &[
            ("PDF to Word", "pdf-to-word", "Get a Word document"),
            ("PDF to Excel", "pdf-to-excel", "Get tables as a spreadsheet"),
            ("PDF to PPT", "pdf-to-ppt", "Get a PowerPoint presentation"),
            ("PDF to JPG", "pdf-to-jpg", "Get the pages as pictures"),
        ],
    ),
    (
        "Convert to PDF",
        "📥",
        &[
            ("Word to PDF", "word-to-pdf", "From a Word document"),
            ("Excel to PDF", "excel-to-pdf", "From a spreadsheet"),
            ("PPT to PDF", "ppt-to-pdf", "From a PowerPoint presentation"),
            ("JPG to PDF", "jpg-to-pdf", "From pictures"),
            ("PDF OCR", "pdf-ocr", "Make scanned text searchable"),
        ],
    ),
    (
        "Sign",
        "🖊️",
        &[("Sign PDF", "sign-pdf", "Put your signature on a document"), ("Request Signatures (Sign.com)", "https://sign.com/smallpdf", "Let other people sign")],
    ),
    (
        "More",
        "🔒",
        &[
            ("Unlock PDF", "unlock-pdf", "Take the password off"),
            ("Protect PDF", "protect-pdf", "Set a password"),
            ("Flatten PDF", "flatten-pdf", "Make form fields and notes part of the page"),
        ],
    ),
    ("Scan", "📷", &[("PDF Scanner", "pdf-scanner", "Scan paper with your phone")]),
];

fn address(page: &str) -> String {
    if page.starts_with("https://") { page.into() } else { format!("https://smallpdf.com/{page}") }
}

fn draw(state: &mut Value) -> Value {
    let (mut view, query) = (View::default(), kit::query(state));
    let mut sections = vec![];
    for (section, icon, tools) in SECTIONS {
        let found = tools.iter().filter(|(name, _, purpose)| kit::matches(&query, &[name, purpose, section]));
        let rows: Vec<Value> = found
            .map(|(name, page, purpose)| {
                let url = address(page);
                let actions = [view.act(&format!("Open {name}"), "open", url.as_str()), view.act("Copy Link", "copy", url.as_str())];
                kit::row(name, name, purpose, icon, &[], &actions)
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::section(section, rows));
        }
    }
    if sections.is_empty() {
        return kit::notice(state, view, "No Matching Tools", "Try another word.", &[]);
    }
    kit::finish(state, view, "Smallpdf Tools", ui::node("List", json!({"searchBarPlaceholder": "Search Smallpdf tools"}), sections))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    Ok(match kit::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => reply,
        Step::Show => draw(state),
        Step::Verb(..) => sdk::unchanged(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_an_address_of_its_own() {
        let all: Vec<String> = SECTIONS.iter().flat_map(|(_, _, tools)| tools.iter()).map(|(_, page, _)| address(page)).collect();
        let different: std::collections::BTreeSet<&String> = all.iter().collect();
        assert_eq!((all.len(), different.len()), (35, 35));
        assert!(all.iter().all(|url| tezbar_port_kit::web::safe_link(url).as_ref() == Some(url)));
    }
}
