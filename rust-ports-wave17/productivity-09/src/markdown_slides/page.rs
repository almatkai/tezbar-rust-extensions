//! A presentation as one web page to show or print.
//!
//! The page holds no script and forbids any: HTML inside the Markdown appears as text, links lead
//! only to web addresses, and the page's own policy blocks everything but pictures and its styles.
use super::files::{self, Deck};
use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag};
use tezbar_port_kit::web;

/// The first line of every page made here.
pub const MARK: &str = "<!doctype html><!-- Markdown Slides for Tezbar -->";

const POLICY: &str = "default-src 'none'; img-src https: http: data: file:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

const LAYOUT: &str = "\
*{box-sizing:border-box}
body{margin:0;background:#2b2b2e;font-family:system-ui,sans-serif}
section{position:relative;width:1280px;height:720px;margin:24px auto;padding:64px 80px;overflow:hidden;background:var(--paper);color:var(--ink);font-size:28px;line-height:1.45;display:flex;flex-direction:column;justify-content:var(--place);text-align:var(--side)}
h1,h2,h3{color:var(--accent);line-height:1.2;margin:0 0 .5em}
h1{font-size:1.9em}h2{font-size:1.5em}h3{font-size:1.2em}
p,ul,ol,pre,table,blockquote{margin:0 0 .7em}
ul,ol{text-align:left}
a{color:var(--accent)}
img{max-width:100%;max-height:480px;object-fit:contain}
pre,code{font-family:ui-monospace,Consolas,monospace;font-size:.85em;background:var(--shade);border-radius:6px}
code{padding:.1em .3em}pre{padding:.8em;text-align:left;overflow:hidden}pre code{padding:0;background:none;font-size:1em}
table{border-collapse:collapse}td,th{border:1px solid var(--accent);padding:.3em .7em}
blockquote{border-left:6px solid var(--accent);padding-left:.8em}
footer{position:absolute;right:32px;bottom:22px;font-size:20px;opacity:.7}
@media print{@page{size:1280px 720px;margin:0}body{background:none}section{margin:0;break-after:page;print-color-adjust:exact;-webkit-print-color-adjust:exact}}";

/// Paper, ink, accent, shade, vertical place and text side of each look.
fn colors(theme: &str) -> &'static str {
    match theme {
        "gaia" => ":root{--paper:#fbf4df;--ink:#3f4a52;--accent:#0a7a8c;--shade:#efe5c6;--place:flex-start;--side:left}",
        "uncover" => ":root{--paper:#fcfcfa;--ink:#22252a;--accent:#1f6f5c;--shade:#ececea;--place:center;--side:center}",
        _ => ":root{--paper:#ffffff;--ink:#23272e;--accent:#2456a6;--shade:#eef1f6;--place:center;--side:left}",
    }
}

/// Pictures may lie beside the presentation, on the web or in the text itself.
fn picture(target: &str) -> bool {
    let lower = target.trim().to_ascii_lowercase();
    web::safe_link(target).is_some() || lower.starts_with("data:image/") || !lower.contains(':')
}

fn tame(event: Event<'_>) -> Event<'_> {
    match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        // Every line break of the text is one on the slide.
        Event::SoftBreak => Event::HardBreak,
        Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
            let safe = web::safe_link(&dest_url).map_or(CowStr::Borrowed("#"), CowStr::from);
            Event::Start(Tag::Link { link_type, dest_url: safe, title, id })
        }
        Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
            let safe = if picture(&dest_url) { dest_url } else { CowStr::Borrowed("") };
            Event::Start(Tag::Image { link_type, dest_url: safe, title, id })
        }
        other => other,
    }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn render(source: &str, newline: bool, name: &str) -> String {
    let Deck { style, slides, headline, .. } = files::parse(source, newline);
    let title = escaped(if headline.is_empty() { name } else { &headline });
    let theme = colors(style.theme());
    let mut out = format!("{MARK}\n<html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\">");
    out.push_str(&format!("<meta name=\"referrer\" content=\"no-referrer\"><title>{title}</title><style>{theme}\n{LAYOUT}</style></head><body>\n"));
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for (at, slide) in slides.iter().enumerate() {
        out.push_str("<section>\n");
        html::push_html(&mut out, Parser::new_ext(slide, options).map(tame));
        if style.paginate {
            out.push_str(&format!("<footer>{}</footer>", at + 1));
        }
        out.push_str("</section>\n");
    }
    out + "</body></html>\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slides_become_sections() {
        let page = render("---\ntheme: gaia\npaginate: true\n---\n# Привет 👋\none\ntwo\n\n---\n\n| a |\n|---|\n| 1 |", false, "a.md");
        assert!(page.starts_with(MARK));
        assert_eq!(page.matches("<section>").count(), 2);
        assert!(page.contains("<h1>Привет 👋</h1>") && page.contains("one<br />\ntwo") && page.contains("<table>"));
        assert!(page.contains("<title>Привет 👋</title>") && page.contains("<footer>2</footer>") && page.contains("#fbf4df"));
        assert!(!render("a", false, "a.md").contains("<footer>1"));
    }

    #[test]
    fn nothing_in_the_text_can_run() {
        let source = "# <script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n[a](javascript:alert(1)) ![b](javascript:alert(1)) [c](file:///etc/passwd)\n\n<svg/onload=alert(1)>\n\n![\"><script>](https://e.org/\"><script>)\n\n<https://e.org> [d](https://e.org/x)\n\n```\n</code><script>\n```";
        let page = render(source, false, "</title><script>.md");
        let lower = page.to_lowercase();
        for bad in ["<script", "<img src=x", "<svg", "javascript:alert(1)\"", "href=\"file:"] {
            assert!(!lower.contains(bad), "{bad}\n{page}");
        }
        assert!(page.contains("&lt;script&gt;alert(1)") && page.contains("href=\"https://e.org/x\"") && page.contains("default-src 'none'"));
        assert!(picture("img/a.png") && picture("data:image/png;base64,xx") && !picture("data:text/html,x") && !picture("vbscript:x"));
    }
}
