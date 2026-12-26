//! Pretty PR Link: the pull request open in the browser as a Markdown link with its title.
//!
//! The title comes from the title of the page, which GitHub writes itself, so nothing is asked from
//! GitHub and private repositories work as well.
use crate::{kit::{self, text, Fault}, tab};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

/// "<title> by <login> · Pull Request #5 · owner/repo", with or without "· GitHub" at the end, or
/// "<title> · Issue #5 · owner/repo". A title can contain any of these words itself, so the last
/// ones count.
fn title(page: &str) -> Option<String> {
    let page = tezbar_port_kit::ui::clean_line(page, 2000);
    let numbered = |rest: &str| rest.trim_start_matches(|c: char| c.is_ascii_digit()).len() < rest.len();
    let cut = |mark: &str| page.rmatch_indices(mark).find(|(at, _)| numbered(&page[at + mark.len()..])).map(|(at, _)| &page[..at]);
    let title = match cut(" · Pull Request #") {
        Some(rest) => {
            let person = |name: &str| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_[]".contains(c));
            rest.rsplit_once(" by ").filter(|(_, name)| person(name)).map_or(rest, |(title, _)| title)
        }
        None => cut(" · Issue #")?,
    };
    (!title.trim().is_empty()).then(|| title.trim().to_owned())
}

fn link(prefix: &str, address: &str, page: &str) -> Result<String, Fault> {
    let url = Url::parse(address).ok().filter(|url| url.host_str().is_some_and(|host| host == "github.com" || host.ends_with(".github.com")));
    let url = url.ok_or_else(|| Fault::titled("Not a GitHub Page", "The active tab does not show a page of GitHub."))?;
    let title = title(page).ok_or_else(|| Fault::titled("No Pull Request", "The active tab does not show a pull request. Open one and wait until it has loaded."))?;
    // Brackets would end the text of the link too early.
    let title = title.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
    let address = url.as_str().replace('(', "%28").replace(')', "%29");
    Ok(if prefix.is_empty() { format!("[{title}]({address})") } else { format!("{prefix} [{title}]({address})") })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let prefix = if command == "copy-formatted-urgent-link" { "urgentPrefix" } else { "nonUrgentPrefix" };
    let tab = tab::current().await?;
    kit::copy(ctx, &link(text(&payload["preferences"], prefix).trim(), &tab.url, &tab.title)?).await?;
    Ok(sdk::no_view("Copied formatted link to clipboard"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_is_read_from_the_page_title() {
        for (page, wanted) in [
            ("Remove Clean trait by GuillaumeGomez · Pull Request #100005 · rust-lang/rust · GitHub", Some("Remove Clean trait")),
            ("Bump a from 1 to 2 by dependabot[bot] · Pull Request #7 · o/r", Some("Bump a from 1 to 2")),
            ("Sort by name · Pull Request #7 · o/r by someone · Pull Request #8 · o/r · GitHub", Some("Sort by name · Pull Request #7 · o/r")),
            ("Sort by the name of it · Pull Request #7 · o/r", Some("Sort by the name of it")),
            ("Rust is Beautiful · Issue #100000 · rust-lang/rust · GitHub", Some("Rust is Beautiful")),
            ("rust-lang/rust: Empowering everyone", None),
            ("Pull requests · rust-lang/rust", None),
            (" · Pull Request #x", None),
            ("", None),
        ] {
            assert_eq!(title(page).as_deref(), wanted, "{page}");
        }
    }

    #[test]
    fn the_link_stays_a_link() {
        let page = "[Fix] a\\b by me · Pull Request #1 · o/r";
        assert_eq!(link("📝", "https://github.com/o/r/pull/1?x=(1)", page).unwrap(), "📝 [\\[Fix\\] a\\\\b](https://github.com/o/r/pull/1?x=%281%29)");
        assert_eq!(link("", "https://github.com/o/r/pull/1", "A by b · Pull Request #1 · o/r").unwrap(), "[A](https://github.com/o/r/pull/1)");
        for other in ["https://github.com.example/o/r/pull/1", "https://example.com/?github.com", "nonsense"] {
            assert_eq!(link("", other, page).unwrap_err().title, "Not a GitHub Page");
        }
        assert_eq!(link("", "https://github.com/o/r", "o/r").unwrap_err().title, "No Pull Request");
    }
}
