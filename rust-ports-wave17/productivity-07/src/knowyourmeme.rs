//! Know Your Meme: searches the site and reads its entries.
use crate::{files, html::{self, Converter}, kit::{self, array, text, After, App, Fact, Fault, Page, Setup, View}, pictures};
use base64::{engine::general_purpose::STANDARD, Engine};
use scraper::ElementRef;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, read_store, update_store, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};
use url::Url;

const SITE: &str = "https://knowyourmeme.com";
const SERVICE: &str = "Know Your Meme";
const STORE: &str = "knowyourmeme";
/// The site sends this many results at a time.
const PAGE: usize = 16;
/// The story of a meme ends at these headings.
const ENDS: [&str; 3] = ["search interest", "external references", "meme trends"];

// ---------------------------------------------------------------- Reading the site

fn absolute(address: &str) -> Option<String> {
    web::safe_link(Url::parse(SITE).ok()?.join(address.trim()).ok()?.as_str()).filter(|link| link.starts_with("https://"))
}

/// One search result in the form the views use.
fn found(item: &Value) -> Option<Value> {
    let title = [text(item, "title"), text(item, "censored_title")].into_iter().find(|title| !title.trim().is_empty())?;
    let link = absolute(text(item, "link")).filter(|link| link.starts_with(SITE))?;
    // The smaller copy, because the app shows pictures of up to 2 MB.
    let image = ["image_newsfeed", "image_masonry", "image"].iter().find_map(|size| absolute(text(item, size)).filter(|_| !text(item, size).is_empty()));
    let year = item["year"].as_i64().map(|year| year.to_string()).unwrap_or_default();
    Some(json!({
        "title": ui::clean_line(title, 300), "link": link, "image": image, "views": item["views_count"].as_u64(), "year": year,
        "origin": ui::clean_line(text(item, "origin"), 200), "region": ui::clean_line(text(item, "region"), 200),
        "summary": ui::bounded(text(item, "summary"), 5000),
    }))
}

/// `14,770,217`
fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The picture behind a placeholder: pages load pictures late and hide some of them.
fn picture(element: ElementRef) -> Option<String> {
    let given = |name: &str| element.attr(name).filter(|value| !value.trim().is_empty());
    let hidden = given("data-large-nsfw-src").or(given("data-nsfw-src")).and_then(|code| {
        let code: String = code.split_whitespace().collect();
        String::from_utf8(STANDARD.decode(code).ok()?).ok()
    });
    let small = given("srcset-disabled").and_then(|set| set.split([',', ' ']).find(|part| !part.is_empty()));
    let source = given("data-src").map(str::to_owned).or(hidden).or(small.map(str::to_owned)).or(given("src").map(str::to_owned))?;
    absolute(&source)
}

fn is_hidden(element: ElementRef) -> bool {
    element.attr("class").unwrap_or_default().contains("nsfw-img") || element.attr("data-nsfw-src").is_some() || element.attr("data-large-nsfw-src").is_some()
}

/// Videos in a centred block, or its pictures, or else its text.
fn centred(element: ElementRef, converter: &Converter) -> Vec<Value> {
    let video = |link: Option<String>| link.and_then(|link| web::safe_link(&link)).map(|link| json!({"kind": "video", "link": link}));
    let youtube = html::all(element, "lite-youtube").into_iter().filter_map(|one| {
        let id = one.attr("videoid").filter(|id| id.len() <= 20 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)))?;
        let start = one.attr("params").and_then(|params| params.split(['&', '?']).find_map(|pair| pair.strip_prefix("start=")?.parse::<u32>().ok()));
        video(Some(format!("https://www.youtube.com/watch?v={id}{}", start.map(|at| format!("&start={at}")).unwrap_or_default())))
    });
    let mut out: Vec<Value> = youtube.collect();
    for (css, attribute) in [("lite-tiktok blockquote", "cite"), ("blockquote[data-instgrm-permalink]", "data-instgrm-permalink"), ("div.tumblr-post[data-href]", "data-href")] {
        if out.is_empty() {
            out = html::all(element, css).into_iter().filter_map(|one| video(one.attr(attribute).map(|link| link.split('?').next().unwrap_or_default().to_owned()))).collect();
        }
    }
    if out.is_empty() {
        out = html::all(element, "img").into_iter().filter_map(|one| {
            // Some descriptions are links written as HTML.
            let alt = html::line(html::page(one.attr("title").or(one.attr("alt")).unwrap_or_default()).tree.root());
            Some(json!({"kind": "image", "link": picture(one)?, "alt": ui::clean_line(&alt, 200), "nsfw": is_hidden(one)}))
        }).collect();
    }
    if out.is_empty() {
        out.extend(paragraph(element, converter));
    }
    out
}

fn paragraph(element: ElementRef, converter: &Converter) -> Option<Value> {
    let text = converter.inline(*element);
    (!text.is_empty()).then(|| json!({"kind": "text", "text": text}))
}

fn quote(element: ElementRef, converter: &Converter) -> Option<Value> {
    let tweet = html::all(element, "p a").into_iter().find_map(|link| {
        let link = Url::parse(link.attr("href")?).ok()?;
        let host = link.host_str()?.trim_start_matches("www.").to_owned();
        ["twitter.com", "x.com"].contains(&host.as_str()).then(|| format!("https://x.com{}", link.path()))
    });
    if let Some(link) = tweet.and_then(|link| web::safe_link(&link)) {
        return Some(json!({"kind": "quote", "text": format!("[Tweet]({})", converter.resolve(&link)?)}));
    }
    let text = converter.inline(*html::first(element, "p").unwrap_or(element));
    (!text.is_empty()).then(|| json!({"kind": "quote", "text": text}))
}

/// The headings of the story, each with its paragraphs, quotes, pictures and videos.
fn sections(body: ElementRef, converter: &Converter) -> Vec<Value> {
    let mut found: Vec<(String, u8, Vec<Value>)> = vec![];
    for element in body.child_elements() {
        let name = element.value().name();
        if let Some(level) = name.strip_prefix('h').and_then(|level| level.parse::<u8>().ok()) {
            let title = html::line(*element);
            if ENDS.contains(&title.to_lowercase().as_str()) {
                break;
            }
            if !title.is_empty() {
                found.push((title, level, vec![]));
            }
            continue;
        }
        let Some((_, _, blocks)) = found.last_mut() else { continue };
        match name {
            "p" => blocks.extend(paragraph(element, converter)),
            "blockquote" => blocks.extend(quote(element, converter)),
            "center" => blocks.extend(centred(element, converter)),
            _ => {}
        }
    }
    let top = found.iter().map(|(_, level, _)| *level).min().unwrap_or(2);
    found.into_iter().map(|(title, level, blocks)| json!({"title": title, "level": if level == top { 2 } else { 3 }, "blocks": blocks})).collect()
}

/// Reads an entry page.
fn entry(page: &str) -> Option<Value> {
    let mut page = html::page(page);
    let notes: Vec<_> = html::all(page.root_element(), "sup.footnote, section.bodycopy script").iter().map(|note| note.id()).collect();
    for note in notes {
        if let Some(mut note) = page.tree.get_mut(note) {
            note.detach();
        }
    }
    let article = html::first(page.root_element(), "article.entry")?;
    let base = Url::parse(SITE).ok()?;
    let converter = Converter { base: Some(&base), pictures: &picture };
    let line = |css: &str| html::first(article, css).map(|element| html::line(*element)).unwrap_or_default();
    let title = [line("header h1"), line("h1")].into_iter().find(|title| !title.is_empty())?;
    let photo = html::first(article, "header a.photo").or_else(|| html::first(article, "header > a[href*='kym-cdn.com']"));
    let image = photo.and_then(|link| absolute(link.attr("href")?)).or_else(|| picture(html::first(article, "div.main-image img")?));

    // Facts stand as `<dt>Name</dt><dd>…</dd>`.
    let fact = |name: &str| {
        let term = html::all(article, "aside dl > dt").into_iter().find(|term| html::line(**term).trim_end_matches(':') == name)?;
        term.next_siblings().find_map(ElementRef::wrap).filter(|next| next.value().name() == "dd")
    };
    let links = |value: Option<ElementRef>| value.map(|value| html::all(value, "a").iter().map(|link| html::line(**link)).filter(|text| !text.is_empty()).collect::<Vec<_>>()).unwrap_or_default();
    let plain = |name: &str| fact(name).map(|value| html::line(*value)).unwrap_or_default();
    let generator = fact("Additional References").and_then(|value| {
        let link = html::all(value, "a").into_iter().find_map(|link| absolute(link.attr("href")?).filter(|link| link.starts_with("https://imgflip.com/")))?;
        Some(link.replace("/meme/", "/memegenerator/"))
    });
    let body = html::first(article, "section.bodycopy");
    let trends = html::first(article, "iframe.google-trends-iframe").and_then(|frame| absolute(frame.attr("data-src")?)).filter(|link| link.starts_with("https://trends.google.com/"));
    Some(json!({
        "title": title, "image": image, "views": line("aside.stats dd.views").replace(',', "").parse::<u64>().ok(),
        "types": links(fact("Type")), "year": plain("Year"), "origin": plain("Origin"), "region": plain("Region"),
        "tags": links(html::first(article, "dl#entry_tags > dd")), "trends": trends, "generator": generator,
        "sections": body.map(|body| sections(body, &converter)).unwrap_or_default(),
    }))
}

// ---------------------------------------------------------------- Showing

fn video_label(link: &str) -> &'static str {
    let host = Url::parse(link).ok().and_then(|link| link.host_str().map(str::to_owned)).unwrap_or_default();
    match host.trim_start_matches("www.") {
        "youtube.com" => "Watch on YouTube",
        "tiktok.com" => "Watch on TikTok",
        "instagram.com" => "Watch on Instagram",
        host if host.ends_with("tumblr.com") => "View on Tumblr",
        _ => "Open",
    }
}

fn shown_link(link: &str) -> String {
    link.replace('(', "%28").replace(')', "%29")
}

fn story(meme: &Value, nsfw: bool) -> String {
    let mut out = format!("# {}\n\n", ui::escape_markdown(text(meme, "title")));
    if let Some(image) = meme["image"].as_str() {
        out += &format!("![Thumbnail]({})\n\n", shown_link(image));
    }
    for section in array(&meme["sections"]) {
        out += &format!("{} {}\n\n", if section["level"] == 2 { "##" } else { "###" }, ui::escape_markdown(text(section, "title")));
        for block in array(&section["blocks"]) {
            let link = shown_link(text(block, "link"));
            out += &match text(block, "kind") {
                "quote" => format!("> {}\n\n", text(block, "text").replace('\n', "\n> ")),
                "video" => format!("- [{}]({link})\n\n", video_label(&link)),
                "image" if block["nsfw"] == true && !nsfw => "> This image may not be safe for work. Turn on “NSFW Images” in the settings to see it.\n\n".into(),
                "image" => format!("![{}]({link})\n\n", ui::escape_markdown(text(block, "alt"))),
                _ => format!("{}\n\n", text(block, "text")),
            };
        }
    }
    out
}

/// `views` first, then what is known of the rest.
fn facts(meme: &Value) -> Vec<Fact> {
    let views = meme["views"].as_u64().map_or("No Data".into(), thousands);
    let mut facts = vec![Fact::Label("Views", views)];
    facts.push(Fact::Tags("Type", kit::strings(&meme["types"])));
    for (name, key) in [("Year", "year"), ("Origin", "origin"), ("Region", "region")] {
        facts.push(Fact::Label(name, text(meme, key).into()));
    }
    facts.push(Fact::Tags("Tags", kit::strings(&meme["tags"]).into_iter().take(60).collect()));
    facts
}

/// The last part of an address without its ending.
fn file_name(link: &str) -> String {
    let path = Url::parse(link).map(|link| link.path().to_owned()).unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or_default();
    name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_owned()
}

struct Memes(Setup);

impl Memes {
    fn most(&self) -> usize {
        self.0.text("maxResults").parse().unwrap_or(10).clamp(1, 100)
    }

    async fn search(&self, query: &str) -> Result<Vec<Value>, Fault> {
        let most = self.most();
        let mut found_all: Vec<Value> = vec![];
        let mut offset = 0;
        while found_all.len() < most {
            let start = offset.to_string();
            let mut pairs = vec![("q", query)];
            if offset > 0 {
                pairs.push(("offset", &start));
            }
            let address = kit::address(&format!("{SITE}/search"), &pairs);
            let answer = kit::judge(kit::read(|| Request::get(address.clone()).header("Accept", "application/json")).await?, SERVICE)?;
            let groups = answer["groups"].as_array().ok_or("Know Your Meme sent an unexpected answer. Try again later.")?;
            let items: Vec<&Value> = groups.iter().flat_map(|group| array(&group["items"])).collect();
            for meme in items.iter().filter_map(|item| found(item)) {
                if found_all.len() < most && !found_all.iter().any(|known| known["link"] == meme["link"]) {
                    found_all.push(meme);
                }
            }
            let next = items.last().and_then(|item| item["offset"].as_u64()).unwrap_or(offset).saturating_add(1);
            if items.len() < PAGE || next <= offset {
                break;
            }
            offset = next;
        }
        Ok(found_all)
    }

    async fn download(&self, ctx: &ExtensionContext, link: &str) -> Result<After, Fault> {
        let folder = self.0.path("downloadPath").or_else(files::downloads).ok_or("The Downloads folder was not found. Choose a folder in the settings.")?;
        let (bytes, ending) = pictures::fetch(link, SERVICE).await?;
        let path = files::save(folder, &file_name(link), "image", ending, bytes).await?;
        if self.0.flag("showDownloadedImageInFinder") {
            files::reveal(ctx, &path).await?;
        }
        kit::said("Image Downloaded", path.to_string_lossy())
    }

    fn results(&self, screen: &Value, view: &mut View) -> Page {
        let grid = screen["grid"] == true;
        let kind = if grid { "Grid" } else { "List" };
        let toggle = view.action("Toggle Layout", "toggle", Value::Null);
        let again = kit::refresh(view);
        let mut rows = vec![];
        for meme in array(&screen["memes"]) {
            let (title, link) = (text(meme, "title"), text(meme, "link"));
            let ids = vec![
                view.action("Show Details", "push", json!({"kind": "meme", "link": link})),
                view.action("Open in Browser", "open", link),
                kit::copy(view, "Copy URL", link, "Copied to Clipboard"),
                toggle.clone(),
                again.clone(),
            ];
            let image = meme["image"].as_str().map_or(json!({"source": "▧"}), |image| json!({"source": image}));
            if grid {
                rows.push(ui::node("Grid.Item", json!({"id": link, "title": title, "content": image, "actionIds": ids}), vec![]));
                continue;
            }
            let mut row = kit::Row { id: link, title, icon: image, actions: ids, ..kit::Row::default() }.build();
            let summary = Some(text(meme, "summary").trim()).filter(|summary| !summary.is_empty()).unwrap_or("No summary available.");
            let picture = meme["image"].as_str().map(|image| format!("![Thumbnail]({})\n\n", shown_link(image))).unwrap_or_default();
            kit::aside(&mut row, &format!("# {}\n\n{picture}{}", ui::escape_markdown(title), ui::escape_markdown(summary)), facts(meme));
            rows.push(row);
        }
        if rows.is_empty() {
            let empty = format!("{kind}.EmptyView");
            rows.push(if text(screen, "query").trim().is_empty() {
                ui::empty(&empty, "Start Searching", "Search for a meme to learn more about it", &[toggle])
            } else {
                ui::empty(&empty, "No Memes Found", "Try other words.", &[again, toggle])
            });
        }
        let props = if grid { json!({"columns": 5, "aspectRatio": "4/3", "fit": "fill"}) } else { json!({"isShowingDetail": !array(&screen["memes"]).is_empty()}) };
        let mut props = kit::searchable(screen, props);
        props["searchBarPlaceholder"] = json!("Search for memes");
        Page::new("Search Memes", ui::node(kind, props, rows))
    }

    fn meme(&self, screen: &Value, view: &mut View) -> Page {
        let (meme, link) = (&screen["meme"], text(screen, "link"));
        let mut ids = vec![view.action("Open in Browser", "open", link)];
        if let Some(image) = meme["image"].as_str() {
            ids.push(view.action("Copy Thumbnail", "copy-image", image));
            ids.push(view.action("Download Thumbnail", "download", image));
        }
        let mut images = vec![];
        for section in array(&meme["sections"]) {
            let found: Vec<&Value> = array(&section["blocks"]).iter().filter(|block| block["kind"] == "image").collect();
            if !found.is_empty() {
                images.push(json!({"title": section["title"], "images": found}));
            }
        }
        if !images.is_empty() {
            ids.push(view.action("Get Images", "push", json!({"kind": "images", "title": meme["title"], "sections": images})));
        }
        ids.push(kit::copy(view, "Copy URL", link, "Copied to Clipboard"));
        for (title, key) in [("Open Google Trends", "trends"), ("Open Imgflip Meme Generator", "generator")] {
            if let Some(link) = meme[key].as_str() {
                ids.push(view.action(title, "open", link));
            }
        }
        if !array(&meme["tags"]).is_empty() {
            ids.push(view.action("Browse Tags", "push", json!({"kind": "tags", "tags": meme["tags"]})));
        }
        ids.push(kit::refresh(view));
        Page::new(text(meme, "title"), kit::detail(&story(meme, self.0.flag("nsfwImages")), facts(meme), ids))
    }

    fn images(&self, screen: &Value, view: &mut View) -> Page {
        let nsfw = self.0.flag("nsfwImages");
        let mut number = 0;
        let sections = array(&screen["sections"]).iter().map(|section| {
            let items = array(&section["images"]).iter().map(|image| {
                number += 1;
                let link = text(image, "link");
                let ids = vec![view.action("Copy Image", "copy-image", link), view.action("Download Image", "download", link)];
                let hidden = image["nsfw"] == true && !nsfw;
                let content = if hidden { json!({"source": "▧"}) } else { json!({"source": link}) };
                let title = format!("Image {number} ({})", if hidden { "may be NSFW".into() } else { file_name(link) });
                ui::node("Grid.Item", json!({"id": format!("image-{number}"), "title": title, "content": content, "actionIds": ids}), vec![])
            }).collect();
            ui::node("Grid.Section", json!({"title": text(section, "title")}), items)
        }).collect();
        Page::new(format!("Images: {}", text(screen, "title")), ui::node("Grid", json!({"columns": 4, "searchBarPlaceholder": "Search images"}), sections))
    }
}

fn tags(screen: &Value, view: &mut View) -> Page {
    let rows = kit::strings(&screen["tags"]).into_iter().take(kit::ROWS).map(|tag| {
        let link = format!("{SITE}/search?q={}", encode_component(&format!("tags:(\"{tag}\")")));
        let ids = vec![view.action("Open in Browser", "open", link.clone()), kit::copy(view, "Copy URL", &link, "Copied to Clipboard")];
        kit::Row { id: &tag, title: &tag, actions: ids, ..kit::Row::default() }.build()
    }).collect();
    Page::new("Tags", kit::list(rows, json!({"searchBarPlaceholder": "Search tags"})))
}

impl App for Memes {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": "search", "server": true, "query": text(payload, "searchText"), "new": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "search" => {
                if screen["new"].take() == true {
                    let store = read_store(ctx, STORE).await.unwrap_or_default();
                    screen["grid"] = json!(store["layout"].as_str().unwrap_or(self.0.text("viewType")) != "list");
                }
                let query = text(screen, "query").trim().to_owned();
                screen["memes"] = json!([]);
                if !query.is_empty() {
                    screen["memes"] = json!(self.search(&query).await?);
                }
            }
            "meme" => {
                let link = text(screen, "link").to_owned();
                let reply = kit::read(|| Request::get(link.clone()).follow().header("Accept", "text/html").limit(html::LARGEST).timeout(25)).await?;
                if let Some(fault) = kit::refusal(reply.status, SERVICE) {
                    return Err(fault);
                }
                let page = html::decoded(&reply.body, reply.header("content-type").unwrap_or_default());
                let meme = kit::blocking(move || entry(&page)).await?;
                screen["meme"] = meme.ok_or_else(|| Fault::titled("Unreadable Page", "This page of Know Your Meme is not a meme entry, or the site has changed. Open it in the browser instead."))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "meme" => self.meme(screen, view),
            "images" => self.images(screen, view),
            "tags" => tags(screen, view),
            _ => self.results(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let link = data.as_str().unwrap_or_default();
        match verb {
            "toggle" => {
                let grid = screen["grid"] != true;
                let layout = json!({"layout": if grid { "grid" } else { "list" }});
                update_store(ctx, STORE, move |store| {
                    *store = layout;
                    Ok(())
                })
                .await?;
                screen["grid"] = json!(grid);
                Ok(After::Redraw)
            }
            "copy-image" => {
                let (bytes, _) = pictures::fetch(link, SERVICE).await?;
                pictures::copy(ctx, bytes).await?;
                kit::said("Copied to Clipboard", "")
            }
            "download" => self.download(ctx, link).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Memes(Setup::new(command, op, payload, state)), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r##"<html><body><article class='entry'>
      <div><header class='rel'><a href="https://i.kym-cdn.com/entries/icons/original/1/cat.jpg" class="photo"><img alt="A cat"></a>
        <section class='info'><h1> Grumpy  Cat </h1><aside class='stats'><dl><dd class='views'><a>14,770,221</a></dd></dl></aside></section></header></div>
      <div class='c'><aside><dl><dt> Type: </dt><dd><a>Animal</a>, <a>Image Macro</a></dd><dt> Year </dt><dd><a>2012</a></dd><dt> Origin </dt><dd>Reddit</dd></dl>
        <dl id='entry_tags'><dt>Tags</dt><dd><a>cat</a>, <a>кот</a></dd><dt>Additional References</dt><dd><a href="https://imgflip.com/meme/Grumpy">Meme Generator</a></dd></dl></aside>
      <section class='bodycopy'><table><tr><td>Navigation</td></tr></table>
        <h2><span>About</span></h2><p><strong>Cat</strong> is a <a href="/memes/slang">slang</a><sup class="footnote"><a>[2]</a></sup> *term*.</p>
        <center><a href="/photos/1"><img src="blank.gif" data-src="https://i.kym-cdn.com/photos/1.jpg" title="One"></a><img class="nsfw-img" data-nsfw-src="aHR0cHM6Ly9pLmt5bS1jZG4uY29tL3Bob3Rvcy8yLmpwZw=="></center>
        <h4>Spread</h4><center><lite-youtube params="rel=0&start=7" videoid="tLSgRzCAtXA"></lite-youtube></center><blockquote><p>"She is OK"</p></blockquote>
        <blockquote><p>x <a href="https://twitter.com/a/status/1?s=2">link</a></p></blockquote>
        <h2>Search Interest</h2><p>not shown</p><iframe class="google-trends-iframe" data-src="https://trends.google.com/trends/embed/x?q=cat"></iframe></section></div>
    </article></body></html>"##;

    #[test]
    fn an_entry_is_read() {
        let meme = entry(PAGE).unwrap();
        assert_eq!((text(&meme, "title"), &meme["views"], text(&meme, "year"), text(&meme, "origin"), text(&meme, "region")), ("Grumpy Cat", &json!(14_770_221), "2012", "Reddit", ""));
        assert_eq!((&meme["types"], &meme["tags"]), (&json!(["Animal", "Image Macro"]), &json!(["cat", "кот"])));
        assert_eq!((text(&meme, "generator"), text(&meme, "trends")), ("https://imgflip.com/memegenerator/Grumpy", "https://trends.google.com/trends/embed/x?q=cat"));
        assert_eq!(text(&meme, "image"), "https://i.kym-cdn.com/entries/icons/original/1/cat.jpg");
        let sections = array(&meme["sections"]);
        assert_eq!((sections.len(), &sections[0]["level"], &sections[1]["level"]), (2, &json!(2), &json!(3)));
        assert_eq!(sections[0]["blocks"][0]["text"], "**Cat** is a [slang](https://knowyourmeme.com/memes/slang) \\*term\\*.");
        assert_eq!(sections[0]["blocks"][2], json!({"kind": "image", "link": "https://i.kym-cdn.com/photos/2.jpg", "alt": "", "nsfw": true}));
        assert_eq!(sections[1]["blocks"], json!([{"kind": "video", "link": "https://www.youtube.com/watch?v=tLSgRzCAtXA&start=7"}, {"kind": "quote", "text": "\"She is OK\""}, {"kind": "quote", "text": "[Tweet](https://x.com/a/status/1)"}]));
        let (closed, open) = (story(&meme, false), story(&meme, true));
        assert!(!closed.contains("photos/2.jpg") && closed.contains("photos/1.jpg") && open.contains("photos/2.jpg") && !open.contains("not shown"));
        assert!(entry("<html></html>").is_none() && entry("<article class=entry></article>").is_none());
    }

    #[test]
    fn results_stay_on_the_site() {
        assert_eq!(found(&json!({"title": "A", "link": "/memes/a", "image": "https://i.example/a.jpg", "year": 2010})).unwrap()["link"], "https://knowyourmeme.com/memes/a");
        assert_eq!(found(&json!({"censored_title": "B", "link": "/memes/b"})).unwrap()["image"], Value::Null);
        for bad in [json!({}), json!(3), json!({"title": "A", "link": "https://evil.example/"}), json!({"title": "A", "link": "javascript:x"}), json!({"title": " ", "link": "/a"})] {
            assert!(found(&bad).is_none(), "{bad}");
        }
        assert_eq!((thousands(0), thousands(999), thousands(14_770_217)), ("0".into(), "999".into(), "14,770,217".into()));
        assert_eq!((file_name("https://a.example/x/cat.dog.jpg?w=1"), file_name("https://a.example/"), file_name("")), ("cat.dog".into(), String::new(), String::new()));
    }
}
