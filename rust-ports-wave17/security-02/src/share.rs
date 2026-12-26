//! What Cryptgeon and Yopass have in common: something is encrypted here, sent once after a
//! question, and opened by a link that carries the key behind `#`, which browsers never send.
//!
//! A finished link is a secret. It goes to the clipboard and stays in this process for "Copy Link
//! Again"; pages, their state, errors and files never contain it.
use crate::kit::{self, detail, After, Call, Fault, Page, View};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard},
};
use tezbar_port_kit::ui;

fn links() -> MutexGuard<'static, BTreeMap<String, String>> {
    static ALL: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Called when a session closes.
pub fn forget(session: &str) {
    links().remove(session);
}

/// The host of a server address, for questions and messages.
pub fn host(server: &str) -> String {
    let url = url::Url::parse(server).ok();
    url.and_then(|url| Some(url.host_str()?.to_owned())).unwrap_or_else(|| server.to_owned())
}

/// Asks once before anything leaves this computer.
pub async fn asked(call: Call<'_>, server: &str, what: &str, until: &str) -> Result<bool, String> {
    let message = format!("{what} is encrypted on this computer and then sent to {}. {until} Whoever has the link can open it.", host(server));
    kit::confirm(call.ctx, "Create the link?", &message, "Create Link").await
}

/// The id a service gave, if it can be part of a link.
pub fn id(answer: &Value, key: &str) -> Result<String, Fault> {
    let id = ui::text(answer, key);
    let fine = (1..=256).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if fine { Ok(id.to_owned()) } else { Err(Fault::titled("Unreadable Answer", "The server did not give an address for the link. Nobody can open what was sent; try again.")) }
}

/// A failed attempt to send. It is never repeated by itself.
pub fn unsent(reason: &str) -> Fault {
    Fault::titled("Not Sent", format!("{reason}. If it arrived after all, nobody can open it, because the link was not made."))
}

/// Copies the finished link and shows the page that says so.
pub async fn done(call: Call<'_>, screen: &mut Value, link: String, about: &str) -> Result<After, Fault> {
    let copied = kit::copy(call.ctx, &link).await;
    links().insert(call.session().to_owned(), link);
    *screen = json!({"at": "done", "about": about, "copied": copied.is_ok()});
    Ok(if copied.is_ok() { After::Said("Link copied".into()) } else { After::Redraw })
}

pub fn done_page(screen: &Value, view: &mut View) -> Page {
    let copied = screen["copied"] == true;
    let text = if copied { "The link is in the clipboard." } else { "Tezbar could not write to the clipboard. Copy the link with the action below; it is gone when you close this page." };
    let actions = vec![view.action(if copied { "Copy Link Again" } else { "Copy Link" }, "copy-link", Value::Null), view.action("Create Another", "again", Value::Null)];
    let page = format!("# Link Created\n\n{text}\n\n{}\n\nThe part behind # is the key. Send the whole link, only to the person it is for.", ui::text(screen, "about"));
    Page::new("Link Created", detail(&page, vec![], actions))
}

pub async fn copy_again(call: Call<'_>) -> Result<After, Fault> {
    let link = links().get(call.session()).cloned().ok_or("The link is no longer known. Create a new one.")?;
    kit::copy(call.ctx, &link).await?;
    Ok(After::Said("Link copied".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_must_fit_into_a_link() {
        assert_eq!(id(&json!({"id": "aB3-_"}), "id"), Ok("aB3-_".into()));
        for bad in [json!({}), json!({"id": ""}), json!({"id": "a/b"}), json!({"id": "a#b"}), json!({"id": "ж"}), json!({"id": 5}), json!("x")] {
            assert!(id(&bad, "id").is_err(), "{bad}");
        }
        assert_eq!(host("https://a.example:8443/x"), "a.example");
    }

    #[test]
    fn the_page_has_no_link() {
        let mut view = View::default();
        let page = done_page(&json!({"copied": true, "about": "One view."}), &mut view);
        assert!(!page.root.to_string().contains("http"));
    }
}
