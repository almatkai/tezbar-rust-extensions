//! Pictures for the book: fetching them, and choosing one for the cover.
use super::article::{css_name, original, picture, srcset};
use crate::{files, html, kit, pictures};
use futures_util::StreamExt;
use image::{imageops::FilterType, DynamicImage, ImageFormat};
use scraper::{node::Element, ElementRef};
use serde_json::{json, Value};
use std::{sync::atomic::{AtomicUsize, Ordering}, time::{Duration, Instant}};
use tezbar_port_kit::web::{self, Request};
use url::Url;

const LARGEST: usize = 15_000_000;
const AT_ONCE: usize = 6;
/// Nothing new is fetched after this time.
const PATIENCE: Duration = Duration::from_secs(45);
/// The screen of a large Kindle.
const COVER: (u32, u32) = (1600, 2560);
const MOST_IMAGES: usize = 120;
const WIDE: u32 = 400;

pub struct Picture {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub ending: &'static str,
    pub width: u32,
    pub height: u32,
}

/// Kindles know JPEG, PNG and GIF. WebP is turned into JPEG.
fn usable(bytes: Vec<u8>) -> Option<Picture> {
    let (mime, ending) = files::picture(&bytes)?;
    if mime == "image/webp" {
        let picture = pictures::open(&bytes)?;
        let bytes = pictures::encode(&DynamicImage::ImageRgb8(on_white(&picture)), ImageFormat::Jpeg)?;
        return Some(Picture { bytes, mime: "image/jpeg", ending: ".jpg", width: picture.width(), height: picture.height() });
    }
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    Some(Picture { bytes, mime, ending, width, height })
}

/// JPEG has no transparency, and see-through parts would turn black.
fn on_white(picture: &DynamicImage) -> image::RgbImage {
    let picture = picture.to_rgba8();
    image::RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
        let [r, g, b, a] = picture.get_pixel(x, y).0;
        let mix = |c: u8| u8::try_from((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a))) / 255).unwrap_or(255);
        image::Rgb([mix(r), mix(g), mix(b)])
    })
}

async fn load(address: &Url, page: &Url) -> Option<Picture> {
    let from = format!("{}{}", page.origin().ascii_serialization(), page.path());
    let request = Request::get(address.as_str()).follow().allow_http().limit(LARGEST).timeout(15);
    let reply = request.header("Accept", "image/jpeg,image/png,image/gif,image/webp;q=0.8").header("Referer", from).send().await.ok()?;
    if !reply.ok() {
        return None;
    }
    kit::blocking(move || usable(reply.body)).await.ok()?
}

/// Fetches a picture, or the original that a resizing service was asked for.
pub async fn fetch(address: &str, page: &Url) -> Option<Picture> {
    let address = Url::parse(&web::safe_link(address)?).ok()?;
    match load(&address, page).await {
        Some(picture) => Some(picture),
        None => load(&original(&address)?, page).await,
    }
}

/// The pictures at `addresses` in the same order, with at most `room` bytes together. Those that
/// fail, come too late or do not fit are `None`.
pub async fn fetch_all(addresses: Vec<String>, page: &Url, room: usize) -> Vec<Option<Picture>> {
    let (began, room) = (Instant::now(), AtomicUsize::new(room));
    let room = &room;
    let work = addresses.into_iter().map(|address| async move {
        if began.elapsed() > PATIENCE {
            return None;
        }
        let picture = fetch(&address, page).await?;
        let fits = room.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(picture.bytes.len())).is_ok();
        fits.then_some(picture)
    });
    futures_util::stream::iter(work).buffered(AT_ONCE).collect().await
}

/// A picture that fills the whole screen of a Kindle, as JPEG.
pub async fn as_cover(bytes: Vec<u8>) -> Option<Vec<u8>> {
    let work = move || {
        let filled = pictures::open(&bytes)?.resize_to_fill(COVER.0, COVER.1, FilterType::Triangle);
        pictures::encode(&DynamicImage::ImageRgb8(on_white(&filled)), ImageFormat::Jpeg)
    };
    kit::blocking(work).await.ok()?
}

/// The addresses of one picture on a page, the largest first, with the width the page claims.
struct Claim {
    css: String,
    addresses: Vec<String>,
    width: Option<u32>,
}

fn number(raw: &str) -> Option<u32> {
    let digits: String = raw.trim().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|width| *width > 0)
}

fn sources(image: ElementRef) -> Vec<(String, Option<u32>)> {
    let parent = image.parent().and_then(ElementRef::wrap).filter(|parent| parent.value().name() == "picture");
    let sets = parent.map(|parent| html::all(parent, "source")).unwrap_or_default();
    let mut found: Vec<_> = sets.iter().filter_map(|source| source.attr("srcset")).flat_map(srcset).collect();
    found.sort_by_key(|(_, width)| std::cmp::Reverse(width.unwrap_or(0)));
    found
}

fn claimed_width(image: ElementRef) -> Option<u32> {
    let style = image.attr("style").unwrap_or_default().to_lowercase();
    let styled = style.split(';').find_map(|rule| rule.trim().strip_prefix("width")?.trim_start().strip_prefix(':').filter(|value| value.trim().ends_with("px")).and_then(number));
    let set = image.attr("srcset").or(image.attr("data-srcset")).unwrap_or_default();
    let listed = srcset(set).into_iter().chain(sources(image)).filter_map(|(_, width)| width).max();
    let asked = || {
        let address = Url::parse("https://a.invalid").ok()?.join(image.attr("src").or(image.attr("data-src"))?).ok()?;
        address.query_pairs().find(|(name, _)| matches!(name.as_ref(), "w" | "width")).and_then(|(_, value)| number(&value))
    };
    image.attr("width").and_then(number).or(styled).or(listed).or_else(asked)
}

fn claim(image: ElementRef, css: String, page: &Url) -> Claim {
    let mut addresses: Vec<String> = vec![];
    let listed = sources(image).into_iter().filter_map(|(address, _)| page.join(&address).ok());
    for address in listed.flat_map(|address| [original(&address), Some(address)]).flatten().chain(picture(image, page)) {
        if matches!(address.scheme(), "http" | "https") && !addresses.contains(&address.to_string()) {
            addresses.push(address.into());
        }
    }
    addresses.truncate(6);
    Claim { css, addresses, width: claimed_width(image) }
}

/// The best selector for a picture: its id, or a telling class of it or of the two elements around.
fn name_of(image: ElementRef) -> String {
    if let Some(id) = image.value().id().filter(|id| !id.trim().is_empty() && !id.contains(char::is_whitespace)) {
        return format!("#{}", css_name(id));
    }
    let passing = ["lazyload", "lazy", "loaded", "loading", "active", "inactive", "visible", "hidden", "entered", "exited", "fade", "show", "hide", "open", "closed"];
    let telling = ["topper", "hero", "featured", "main", "cover", "visual", "banner", "thumbnail", "poster", "article-image"];
    let classes = |element: &Element| -> Vec<String> {
        let all = element.attr("class").unwrap_or_default().split_whitespace();
        all.filter(|class| class.len() <= 100 && !passing.contains(&class.to_lowercase().as_str()) && !["js-", "is-", "has-"].iter().any(|start| class.starts_with(start))).map(str::to_owned).collect()
    };
    let around = std::iter::once(image).chain(image.ancestors().filter_map(ElementRef::wrap)).take(3);
    for (level, element) in around.enumerate() {
        let all = classes(element.value());
        let longest = |fits: &dyn Fn(&str) -> bool| all.iter().filter(|class| fits(class)).max_by_key(|class| class.len());
        let found = longest(&|class| class.contains("__") || class.contains("--")).or_else(|| longest(&|class| telling.iter().any(|word| class.contains(word))));
        let found = found.or_else(|| all.iter().find(|class| level == 0 && class.len() > 3));
        if let Some(class) = found {
            return format!(".{}", css_name(class));
        }
    }
    classes(image.value()).first().map_or("img".into(), |class| format!("img.{}", css_name(class)))
}

/// The pictures that a cover skill points at, those with the largest claimed width first.
fn claims(source: &str, page: &Url, css: &str) -> Option<Vec<String>> {
    let selector = html::selector(css)?;
    let document = html::page(source);
    let mut found = vec![];
    for element in document.select(&selector).take(MOST_IMAGES) {
        let image = if element.value().name() == "img" { Some(element) } else { html::first(element, "img") };
        found.extend(image.map(|image| claim(image, String::new(), page)));
    }
    found.sort_by_key(|claim| std::cmp::Reverse(claim.width.unwrap_or(0)));
    let mut addresses: Vec<String> = vec![];
    for address in found.into_iter().flat_map(|claim| claim.addresses) {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    addresses.truncate(12);
    Some(addresses)
}

pub struct Found {
    pub cover: Option<Picture>,
    /// Cover skills that are not valid CSS.
    pub invalid: usize,
}

/// The largest picture that the first fitting cover skill points at.
pub async fn by_skill(source: &str, page: &Url, skills: &[String]) -> Found {
    let mut invalid = 0;
    for css in skills {
        let (source, base, css) = (source.to_owned(), page.clone(), css.clone());
        let Ok(Some(addresses)) = kit::blocking(move || claims(&source, &base, &css)).await else {
            invalid += 1;
            continue;
        };
        let largest = fetch_all(addresses, page, 120_000_000).await.into_iter().flatten().max_by_key(|picture| u64::from(picture.width) * u64::from(picture.height));
        if largest.is_some() {
            return Found { cover: largest, invalid };
        }
    }
    Found { cover: None, invalid }
}

/// Up to five wide pictures of the page, each with a selector that would make it the cover.
pub async fn candidates(source: String, page: Url) -> Result<Vec<Value>, String> {
    let base = page.clone();
    let claims: Vec<Claim> = kit::blocking(move || {
        let document = html::page(&source);
        let images = html::all(document.root_element(), "img");
        images.into_iter().take(MOST_IMAGES).map(|image| claim(image, name_of(image), &base)).filter(|claim| !claim.addresses.is_empty()).collect()
    })
    .await?;
    let began = Instant::now();
    let page = &page;
    let looks = claims.into_iter().map(|claim| async move {
        for address in &claim.addresses {
            if began.elapsed() > PATIENCE {
                break;
            }
            let Some(picture) = fetch(address, page).await else { continue };
            if picture.width >= WIDE {
                let (width, height) = (picture.width, picture.height);
                let preview = pictures::preview(picture.bytes, 240).await;
                return Some(json!({"css": claim.css, "link": address, "preview": preview, "width": width, "height": height}));
            }
        }
        // A picture that cannot be fetched may still be shown by the app.
        let width = claim.width.filter(|width| *width >= WIDE)?;
        let link = claim.addresses.first()?;
        Some(json!({"css": claim.css, "link": link, "preview": link, "width": width, "height": 0}))
    });
    let mut found: Vec<Value> = vec![];
    let mut looks = std::pin::pin!(futures_util::stream::iter(looks).buffered(AT_ONCE));
    while let Some(look) = looks.next().await {
        if let Some(look) = look.filter(|look| !found.iter().any(|known| known["link"] == look["link"])) {
            found.push(look);
        }
        if found.len() >= 5 {
            break;
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://a.example/n/").unwrap()
    }

    fn name(html: &str) -> String {
        let page = html::page(html);
        name_of(html::first(page.root_element(), "img").unwrap())
    }

    #[test]
    fn pictures_get_telling_names() {
        assert_eq!(name("<img id='top 1' class='lazy'>"), "img");
        assert_eq!(name("<img id='1top'>"), "#\\31 top");
        assert_eq!(name("<div class='card__image--wide'><img class='js-x'></div>"), ".card__image--wide");
        assert_eq!(name("<div class='x hero-image'><p><img></p></div>"), ".hero-image");
        assert_eq!(name("<img class='lazy abcd'>"), ".abcd");
        assert_eq!(name("<img class='ab'>"), "img.ab");
    }

    #[test]
    fn the_widest_claim_comes_first() {
        let html = "<div class=c><img src=/s.jpg width=100></div><div class=c><picture><source srcset='/m.webp 600w, /l.webp 1200w'><img src=/b.jpg></picture></div><div class=c></div>";
        assert_eq!(claims(html, &base(), ".c").unwrap(), ["https://a.example/l.webp", "https://a.example/m.webp", "https://a.example/b.jpg", "https://a.example/s.jpg"]);
        assert!(claims(html, &base(), "p::x(").is_none() && claims(html, &base(), ".none").unwrap().is_empty());
        let width = |html: &str| claimed_width(html::first(html::page(html).root_element(), "img").unwrap());
        assert_eq!((width("<img style='max-width:5px; width: 640px'>"), width("<img src='/a?w=700'>"), width("<img width='50%'>"), width("<img>")), (Some(640), Some(700), Some(50), None));
    }

    #[tokio::test]
    async fn covers_fill_the_screen() {
        let cover = as_cover(pictures::tests::png(30, 20)).await.unwrap();
        let picture = usable(cover).unwrap();
        assert_eq!((picture.mime, picture.width, picture.height), ("image/jpeg", 1600, 2560));
        assert!(as_cover(b"no picture".to_vec()).await.is_none() && usable(vec![]).is_none());
    }
}
