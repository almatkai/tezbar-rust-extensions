//! A Git branch name from a Jira issue.
use crate::kit::{self, text, Fault, Service};
use regex::Regex;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TOKENS: (&str, &str) = ("Create an API Token", "https://id.atlassian.com/manage-profile/security/api-tokens");

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let branch = transform(payload).await.map_err(Fault::line)?;
    let copied = sdk::copy(ctx, &branch).await?;
    ui::checked(copied, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(&format!("Copied {branch}")))
}

/// The first thing that looks like `ABC-123`.
fn issue_key(raw: &str) -> Option<String> {
    let pattern = Regex::new(r"[A-Z][A-Z0-9]+-[0-9]+").ok()?;
    pattern.find(raw).map(|found| found.as_str().to_owned())
}

/// `feature/ABC-123-what-it-is-about`. Letters of every alphabet stay.
fn branch(prefix: &str, key: &str, summary: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let title: Vec<&str> = summary.split(|c| !word(c)).filter(|part| !part.is_empty()).collect();
    let title = title.join("-").to_lowercase();
    let prefix: Vec<String> = prefix
        .split('/')
        .map(|part| part.split(|c| !(word(c) || "-.".contains(c))).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-"))
        .map(|part| part.trim_matches(['.', '-']).to_owned())
        .filter(|part| !part.is_empty())
        .collect();
    let prefix = if prefix.is_empty() { "feature".into() } else { prefix.join("/") };
    let name = if title.is_empty() { key.to_owned() } else { format!("{key}-{title}") };
    // A file system takes names of up to 255 bytes, and Git adds `.lock`.
    let name: String = ui::bounded(&name, 200);
    format!("{prefix}/{}", name.trim_end_matches('-'))
}

async fn transform(payload: &Value) -> Result<String, Fault> {
    let arguments = &payload["argumentValues"];
    let key = issue_key(text(arguments, "url")).ok_or("There is no Jira issue key such as ABC-123 in that address")?;
    let (site, user) = (kit::pref(payload, "domain"), kit::pref(payload, "user"));
    let missing = "Fill in the Jira domain, user name and API token in the extension settings.";
    let token = kit::secret(payload, "token", "Jira Is Not Set Up", missing, Some(TOKENS))?;
    if user.is_empty() {
        return Err(missing.into());
    }
    let site = kit::base_url(&site).ok_or("The Jira domain in the extension settings is not an address such as my.atlassian.net")?;
    let issue = Service::basic(&user, &token).get(&format!("{site}/rest/api/2/issue/{key}?fields=summary")).await?;
    let summary = issue["fields"]["summary"].as_str().ok_or("Jira sent an answer this extension does not understand")?;
    // An issue that was moved answers with its new key.
    let key = issue["key"].as_str().and_then(issue_key).unwrap_or(key);
    Ok(branch(text(arguments, "prefix"), &key, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_found_in_addresses() {
        assert_eq!(issue_key("https://my.atlassian.net/browse/AB2-17?x=1").as_deref(), Some("AB2-17"));
        assert_eq!(issue_key("https://my.atlassian.net/jira/boards/1?selectedIssue=XY-9").as_deref(), Some("XY-9"));
        assert_eq!(issue_key("задача ab-1 😀"), None);
    }

    #[test]
    fn branch_names_are_valid() {
        assert_eq!(branch("", "AB-1", "Fix: the (old) parser's bug!"), "feature/AB-1-fix-the-old-parser-s-bug");
        assert_eq!(branch(" bug fix/ ", "AB-1", "Ошибка входа 😀"), "bug-fix/AB-1-ошибка-входа");
        assert_eq!(branch("../~x", "AB-1", "???"), "x/AB-1");
        assert!(branch("", "AB-1", &"длинно ".repeat(200)).len() < 220);
    }
}
