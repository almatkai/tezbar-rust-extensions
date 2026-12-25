//! The web pages of the open previews. They can be large, so the session state holds only their
//! number, and a page that is not here any more is fetched again.
use crate::{html, kit::{self, Fault}, tab};
use std::sync::{Arc, Mutex, PoisonError, atomic::{AtomicU64, Ordering}};
use tezbar_port_kit::web::Request;
use url::Url;

const MOST: usize = 8;

pub struct Source {
    pub url: Url,
    pub html: String,
    /// The picture chosen for the cover.
    cover: Mutex<Option<Arc<Vec<u8>>>>,
}

impl Source {
    pub fn cover(&self) -> Option<Arc<Vec<u8>>> {
        self.cover.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set_cover(&self, bytes: Option<Vec<u8>>) {
        *self.cover.lock().unwrap_or_else(PoisonError::into_inner) = bytes.map(Arc::new);
    }
}

static SHELF: Mutex<Vec<(String, Arc<Source>)>> = Mutex::new(vec![]);

/// The page with this number, the page at `address`, or the one in the browser.
pub async fn open(number: &str, address: &str) -> Result<(String, Arc<Source>), Fault> {
    let known = |number: &str| SHELF.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(own, _)| own == number).cloned();
    if let Some(known) = known(number) {
        return Ok(known);
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let address = if address.is_empty() { tab::current().await.map_err(|error| Fault::titled("No Web Page", error))? } else { address.to_owned() };
    let entry = (NEXT.fetch_add(1, Ordering::Relaxed).to_string(), Arc::new(fetch(&address).await?));
    let mut shelf = SHELF.lock().unwrap_or_else(PoisonError::into_inner);
    if shelf.len() >= MOST {
        shelf.remove(0);
    }
    shelf.push(entry.clone());
    Ok(entry)
}

async fn fetch(address: &str) -> Result<Source, Fault> {
    let url = Url::parse(address).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
    let url = url.ok_or_else(|| Fault::titled("No Web Page", "The browser shows a page that is not on the web. Open an article and try again."))?;
    let request = || Request::get(url.as_str()).follow().allow_http().limit(html::LARGEST).timeout(30).header("Accept", "text/html,application/xhtml+xml");
    let reply = kit::read(request).await?;
    if matches!(reply.status, 401..=403) {
        return Err(Fault::titled("Page Not Available", format!("The website refused the page (HTTP {}). It is loaded without the sign-in of your browser, so pages behind an account or a robot check do not work.", reply.status)));
    }
    if let Some(fault) = kit::refusal(reply.status, "The website") {
        return Err(fault);
    }
    let kind = reply.header("content-type").unwrap_or_default().to_lowercase();
    if !kind.is_empty() && !["html", "xml", "text/plain"].iter().any(|known| kind.contains(known)) {
        return Err(Fault::titled("Not an Article", "This address leads to a file, not to a web page."));
    }
    let html = html::decoded(&reply.body, &kind);
    if html.trim().is_empty() {
        return Err(Fault::titled("Empty Page", "The website sent an empty page. Try again later."));
    }
    Ok(Source { url, html, cover: Mutex::new(None) })
}
