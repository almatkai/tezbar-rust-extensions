//! Short links on the user's own Sink server: list, look up, create, change and delete them.
//!
//! The list is kept on this computer until it is refreshed, as Sink gives it out in parts.
use crate::kit::{self, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Body, Request}};

const STORE: &str = "links";
const SERVICE: &str = "Your Sink server";
/// Parts of 500 links that are fetched at most.
const PARTS: usize = 20;
/// Rows shown at once; the search looks through all links.
const ROWS: usize = 200;

struct Sink {
    command: String,
    payload: Value,
}

/// What the views need of a link.
fn slim(link: &Value) -> Option<Value> {
    let (slug, url) = (text(link, "slug"), text(link, "url"));
    if slug.is_empty() || url.is_empty() {
        return None;
    }
    Some(json!({
        "id": link["id"].as_str(), "slug": slug, "url": url, "comment": text(link, "comment"),
        "createdAt": kit::int(&link["createdAt"]), "updatedAt": kit::int(&link["updatedAt"]),
    }))
}

/// Links whose name contains the text: first the same name, then those that begin with it.
fn found<'a>(links: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.trim().to_lowercase();
    let rank = |link: &Value| {
        let slug = text(link, "slug").to_lowercase();
        if slug == query { 0 } else if slug.starts_with(&query) { 1 } else { 2 }
    };
    let mut hits: Vec<&Value> = links.iter().filter(|link| text(link, "slug").to_lowercase().contains(&query)).collect();
    hits.sort_by_key(|link| rank(link));
    hits
}

/// The whole link with a new target and note. Sink clears every field that an edit leaves out, so
/// the others are sent back as they are. An absent password means that it stays.
fn edited(current: &Value, url: &str, comment: &str, now: i64) -> Value {
    let mut link = current.clone();
    if let Some(fields) = link.as_object_mut() {
        fields.retain(|name, value| !matches!(name.as_str(), "id" | "createdAt" | "updatedAt" | "password") && !value.is_null());
        if fields.get("expiration").and_then(kit::int).is_some_and(|end| end <= now) {
            fields.remove("expiration");
        }
    }
    kit::set(&mut link, "url", url);
    kit::set(&mut link, "comment", comment);
    link
}

fn day(link: &Value, field: &str, format: &str) -> String {
    let moment = link[field].as_i64().and_then(|at| chrono::DateTime::from_timestamp(at, 0));
    moment.map(|at| at.with_timezone(&chrono::Local).format(format).to_string()).unwrap_or_default()
}

fn target(raw: &str) -> Option<String> {
    web::safe_link(raw.trim())
}

impl Sink {
    /// The English or the Chinese words, as chosen in the settings.
    fn t<'a>(&self, english: &'a str, chinese: &'a str) -> &'a str {
        if kit::preference(&self.payload, "language") == "zh" { chinese } else { english }
    }

    fn host(&self) -> Result<String, Fault> {
        let raw = kit::preference(&self.payload, "host");
        let full = if raw.is_empty() || raw.contains("://") { raw } else { format!("https://{raw}") };
        let url = kit::server(&full).and_then(|full| url::Url::parse(&full).ok());
        url.map(|url| url.origin().ascii_serialization()).ok_or_else(|| Fault::setup("Server Address Needed", "Enter the address of your Sink server, such as https://links.example.com, in the extension settings."))
    }

    fn short(&self, slug: &str) -> String {
        format!("{}/{}", self.host().unwrap_or_default(), sdk::encode_component(slug))
    }

    fn request(&self, method: Method, path: &str) -> Result<Request, Fault> {
        let token = kit::key_from(&self.payload, "token").ok_or_else(|| Fault::setup("Token Needed", "Enter the site token of your Sink server in the extension settings."))?;
        Ok(Request::new(method, format!("{}/api/{path}", self.host()?)).allow_http().bearer(&token).timeout(20))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.request(Method::GET, path)?;
        let reply = kit::read(|| self.request(Method::GET, path).unwrap_or_else(|_| Request::get(""))).await?;
        kit::judge(&reply, SERVICE)
    }

    /// A change, sent once.
    async fn send(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        let reply = self.request(method, path)?.body(Body::Json(body)).send().await.map_err(|error| kit::unsure(&error, "Refresh the list before you try again."))?;
        let reason = kit::show(&reply.json().unwrap_or_default()["statusText"]);
        match reply.status {
            400 | 422 => Err(Fault::titled("Not Accepted by the Server", if reason.is_empty() { "The server did not accept these values. Check the URL and the slug.".into() } else { reason })),
            409 => Err(Fault::titled("Not Saved", "A link with this slug exists already, or it was changed at the same moment.")),
            _ if reply.ok() => Ok(reply.json().unwrap_or_default()),
            status => Err(kit::refused(status, SERVICE)),
        }
    }

    async fn everything(&self) -> Result<Vec<Value>, Fault> {
        let (mut links, mut cursor) = (vec![], String::new());
        for _ in 0..PARTS {
            let mut query = vec![("limit", "500")];
            if !cursor.is_empty() {
                query.push(("cursor", &cursor));
            }
            let part = self.get(&kit::address("link/list", &query)).await?;
            let list = part["links"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
            links.extend(list.iter().filter_map(slim));
            let next = kit::show(&part["cursor"]);
            if next.is_empty() || next == cursor || part["list_complete"] == true {
                break;
            }
            cursor = next;
        }
        Ok(links)
    }

    /// The links kept on this computer, if they came from this server.
    async fn kept(&self, ctx: &ExtensionContext) -> Vec<Value> {
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let mine = self.host().is_ok_and(|host| saved["host"] == host.as_str());
        if mine { kit::array(&saved["links"]).to_vec() } else { vec![] }
    }

    async fn keep(&self, ctx: &ExtensionContext, screen: &Value, links: Vec<Value>) -> Result<(), Fault> {
        let host = self.host()?;
        kit::shelve(screen, links.clone());
        sdk::update_store(ctx, STORE, move |saved| {
            *saved = json!({"host": host, "links": links});
            Ok(())
        })
        .await?;
        Ok(())
    }

    /// Puts a new version of one link into the list, or takes it out.
    async fn note(&self, ctx: &ExtensionContext, screen: &Value, slug: &str, link: Option<Value>) -> Result<(), Fault> {
        let mut links = self.kept(ctx).await;
        if links.is_empty() {
            // Nothing is kept, so the next list comes from the server anyway.
            return Ok(());
        }
        let place = links.iter().position(|known| text(known, "slug") == slug);
        match (place, link) {
            (Some(at), Some(link)) => links[at] = link,
            (Some(at), None) => {
                links.remove(at);
            }
            (None, Some(link)) => links.insert(0, link),
            (None, None) => return Ok(()),
        }
        self.keep(ctx, screen, links).await
    }

    async fn details(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let slug = text(&screen["link"], "slug").to_owned();
        let known = self.kept(ctx).await.into_iter().find(|link| text(link, "slug") == slug).unwrap_or_else(|| screen["link"].clone());
        let (path, id) = (kit::address("link/query", &[("slug", &slug)]), text(&known, "id").to_owned());
        let counters = kit::address("stats/counters", &[("id", &id)]);
        let (current, stats) = tokio::join!(self.get(&path), self.get(&counters));
        // Sink may answer with an older version for a moment after a change.
        let newer = current.ok().and_then(|link| slim(&link)).filter(|link| link["updatedAt"].as_i64() >= known["updatedAt"].as_i64());
        let link = newer.unwrap_or_else(|| known.clone());
        if link != known {
            self.note(ctx, screen, &slug, Some(link.clone())).await?;
        }
        kit::set(screen, "link", link);
        kit::set(screen, "stats", match stats {
            Ok(stats) => stats["data"][0].clone(),
            Err(fault) => json!({"error": fault.message}),
        });
        Ok(())
    }

    async fn delete(&self, ctx: &ExtensionContext, screen: &Value, slug: &str) -> Result<bool, Fault> {
        let question = format!("{}\n\n{}", self.short(slug), self.t("The short link stops working for everybody. This cannot be undone.", "该短链接将对所有人失效，且无法恢复。"));
        if !kit::confirm(ctx, self.t("Delete this short link?", "要删除这个短链接吗？"), &question, self.t("Delete", "删除")).await? {
            return Ok(false);
        }
        self.send(Method::POST, "link/delete", json!({"slug": slug})).await?;
        self.note(ctx, screen, slug, None).await?;
        Ok(true)
    }

    fn deleted(&self) -> String {
        self.t("Short Link Deleted", "短链接已删除").to_owned()
    }

    // ---- Views ----

    fn list(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (links, query) = (kit::shelved(screen), text(screen, "query"));
        let title = self.t("Short Links", "短链接").to_owned();
        let create = view.action(self.t("Create Short Link", "创建短链接"), "push", json!({"form": "create"}));
        let reload = view.action(self.t("Refresh List", "刷新列表"), "reload", Value::Null);
        kit::key(view, &["cmd"], "r");
        if links.is_empty() && query.is_empty() {
            let empty = ui::empty("List.EmptyView", self.t("No Links", "还没有链接"), self.t("Create the first short link on your server.", "在您的服务器上创建第一个短链接。"), &[create, reload]);
            return (title, ui::node("List", self.frame(screen, view), vec![empty]));
        }
        let clear = view.action(self.t("Clear Cache", "清除缓存"), "clear", Value::Null);
        let hits = found(&links, query);
        let pictures = self.payload["preferences"]["showWebsitePreview"] != false;
        let rows: Vec<Value> = hits.iter().take(ROWS).enumerate().map(|(index, link)| {
            let (slug, url) = (text(link, "slug"), text(link, "url"));
            let short = self.short(slug);
            let show = view.action(self.t("View Link Details", "查看链接详情"), "push", json!({"link": link}));
            let open_short = view.action(self.t("Open Short Link", "打开短链接"), "open", short.as_str());
            let open = view.action(self.t("Open Target URL", "打开目标网址"), "open", url);
            let copy = kit::copy(view, self.t("Copy Short Link", "复制短链接"), &short, self.t("Copied the Short Link", "已复制短链接"));
            let delete = view.action(self.t("Delete Link", "删除链接"), "delete", slug);
            let site = url::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).filter(|_| pictures);
            let icon = site.map_or("raycast-link".to_owned(), |site| format!("https://unavatar.io/{}?fallback=https://sink.cool/sink.png", sdk::encode_component(&site)));
            kit::row(&format!("link-{index}"), slug, url, icon, &[&day(link, "createdAt", "%Y-%m-%d")], vec![show, open_short, open, copy, delete, reload.clone(), clear.clone(), create.clone()])
        }).collect();
        let mut children = vec![];
        if !query.trim().is_empty() {
            let search = view.action(self.t("Search", "搜索"), "find", query);
            let wanted = format!("{} \"{}\"", self.t("Search online for", "在线搜索"), kit::line(query));
            children.push(kit::row("online", &wanted, "", "raycast-globe", &[], vec![search]));
        }
        let shown = if hits.len() > ROWS { format!("{ROWS} / {}", hits.len()) } else { hits.len().to_string() };
        children.push(ui::section(&format!("{title} ({shown})"), rows));
        (title, ui::node("List", self.frame(screen, view), children))
    }

    fn page(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (link, stats) = (&screen["link"], &screen["stats"]);
        let (slug, url) = (text(link, "slug"), text(link, "url"));
        let short = self.short(slug);
        let manager = format!("{}/dashboard/link?slug={}", self.host().unwrap_or_default(), sdk::encode_component(slug));
        let number = |name: &str| Some(kit::show(&stats[name])).filter(|n| !n.is_empty()).unwrap_or_else(|| if stats["error"].is_string() { "–".into() } else { "0".into() });
        let mut markdown = format!(
            "## 📊 {}\n\n| {} | {} | {} |\n|---|---|---|\n| {} | {} | {} |\n",
            self.t("Statistics", "统计"), self.t("Visits", "访问次数"), self.t("Visitors", "访客"), self.t("Referers", "来源"),
            number("visits"), number("visitors"), number("referers"),
        );
        if let Some(error) = stats["error"].as_str() {
            markdown.push_str(&format!("\n{} {}\n", self.t("The statistics could not be loaded.", "无法加载统计。"), kit::quoted(error)));
        }
        markdown.push_str(&format!("\n## {}\n\n{}\n\n## {}\n\n{}\n", self.t("Short Link", "短链接"), kit::quoted(&short), self.t("Target URL", "目标网址"), kit::quoted(url)));
        let actions = vec![
            view.action(self.t("Open Target URL", "打开目标网址"), "open", url),
            kit::copy(view, self.t("Copy Short Link", "复制短链接"), &short, self.t("Copied the Short Link", "已复制短链接")),
            view.action(self.t("Open in Dashboard", "在管理页面中打开"), "open", manager.as_str()),
            view.action(self.t("Edit Link", "编辑链接"), "push", json!({"form": "edit", "link": link})),
            view.action(self.t("Delete Link", "删除链接"), "remove", slug),
            kit::refresh(view),
        ];
        let rows = vec![
            kit::label("Detail", "Slug", slug),
            kit::label("Detail", self.t("Created", "创建时间"), &day(link, "createdAt", "%Y-%m-%d %H:%M")),
            kit::label("Detail", self.t("Updated", "更新时间"), &day(link, "updatedAt", "%Y-%m-%d %H:%M")),
            kit::label("Detail", self.t("Comment", "备注"), text(link, "comment")),
            kit::link("Detail", self.t("Dashboard", "管理页面"), &manager, &manager),
        ];
        (kit::line(slug), kit::detail(&markdown, rows, actions))
    }

    fn form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (link, edit) = (&screen["link"], screen["form"] == "edit");
        let hint = |english: &str, chinese: &str| json!({"placeholder": self.t(english, chinese)});
        let mut fields = vec![kit::field("TextField", "url", "URL", screen, json!(text(link, "url")), hint("https://example.com/a-long-address", "要缩短的网址"))];
        if !edit {
            fields.push(kit::field("TextField", "slug", "Slug", screen, json!(""), hint("Leave empty for a random one", "留空则随机生成")));
        }
        fields.push(kit::field("TextField", "comment", self.t("Comment", "备注"), screen, json!(text(link, "comment")), hint("Only you see it", "仅自己可见")));
        let title = if edit { format!("{}: {}", self.t("Edit Link", "编辑链接"), kit::line(text(link, "slug"))) } else { self.t("Create Short Link", "创建短链接").to_owned() };
        let submit = view.submit(&title, if edit { "change" } else { "create" }, Value::Null);
        (title, kit::form(fields, vec![submit]))
    }

    /// The target in the form, or what is wrong with it.
    fn typed_url(&self, screen: &mut Value, payload: &Value) -> Result<String, Fault> {
        kit::typed(screen, payload);
        target(&kit::entered(payload, "url")).ok_or_else(|| kit::invalid(screen, payload, &[("url", self.t("Enter a web address that starts with https:// or http://", "请输入以 https:// 或 http:// 开头的网址").into())]))
    }
}

impl App for Sink {
    fn home(&self) -> Value {
        if self.command == "createLink" { json!({"form": "create"}) } else { json!({"search": kit::LOCAL}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["link"].is_object() && screen["form"].is_null() {
            return self.details(ctx, screen).await;
        }
        self.request(Method::GET, "")?;
        if screen["form"].is_string() {
            return Ok(());
        }
        let mut links = self.kept(ctx).await;
        if links.is_empty() {
            links = self.everything().await?;
            self.keep(ctx, screen, links).await
        } else {
            kit::shelve(screen, links);
            Ok(())
        }
    }

    fn frame(&self, screen: &Value, _view: &mut View) -> Value {
        kit::searched(screen, self.t("Search short links or enter a slug", "搜索短链接或输入 slug"))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["form"].is_string() {
            self.form(screen, view)
        } else if screen["link"].is_object() {
            self.page(screen, view)
        } else {
            self.list(screen, view)
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let slug = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "reload" => {
                let links = self.everything().await?;
                self.keep(ctx, screen, links).await?;
                Ok(After::Redraw)
            }
            "clear" => {
                self.keep(ctx, &json!({}), vec![]).await?;
                Ok(After::Said(self.t("Cache Cleared", "缓存已清除").into(), self.t("The next list comes from the server.", "下次将从服务器加载列表。").into()))
            }
            "find" => {
                let slug = slug.trim();
                let answer = self.get(&kit::address("link/query", &[("slug", slug)])).await.map_err(|fault| {
                    let absent = fault.title == "Not Found";
                    if absent { Fault::titled(self.t("Link Not Found", "未找到链接"), kit::line(slug)) } else { fault }
                })?;
                let link = slim(&answer).ok_or_else(|| kit::unreadable(SERVICE))?;
                Ok(After::Push(json!({"link": link})))
            }
            "delete" => Ok(if self.delete(ctx, screen, &slug).await? { After::Said(self.deleted(), kit::line(&slug)) } else { After::Stay }),
            "remove" => Ok(if self.delete(ctx, screen, &slug).await? { After::Return(self.deleted(), kit::line(&slug)) } else { After::Stay }),
            "create" => {
                let url = self.typed_url(screen, payload)?;
                let mut body = json!({"url": url});
                for name in ["slug", "comment"] {
                    let value = kit::entered(payload, name);
                    if !value.is_empty() {
                        kit::set(&mut body, name, value);
                    }
                }
                let answer = self.send(Method::POST, "link/create", body).await?;
                let link = slim(&answer["link"]).ok_or_else(|| Fault::titled("Unexpected Answer", "The server did not describe the new link. Refresh the list to see it."))?;
                self.note(ctx, screen, text(&link, "slug"), Some(link.clone())).await?;
                kit::set(screen, "values", Value::Null);
                Ok(After::Push(json!({"link": link})))
            }
            _ => {
                let url = self.typed_url(screen, payload)?;
                let slug = text(&screen["link"], "slug").to_owned();
                let current = self.get(&kit::address("link/query", &[("slug", &slug)])).await?;
                if slim(&current).is_none() {
                    return Err(kit::unreadable(SERVICE));
                }
                let answer = self.send(Method::PUT, "link/edit", edited(&current, &url, &kit::entered(payload, "comment"), chrono::Utc::now().timestamp())).await?;
                if let Some(link) = slim(&answer["link"]).or_else(|| slim(&answer)) {
                    self.note(ctx, screen, &slug, Some(link)).await?;
                }
                Ok(After::Return(self.t("Link Updated", "链接已更新").into(), kit::line(&slug)))
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sink { command: command.to_owned(), payload: payload.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(host: &str, language: &str) -> Sink {
        Sink { command: "listLink".into(), payload: json!({"preferences": {"host": host, "token": "t", "language": language}}) }
    }

    #[test]
    fn the_best_names_come_first() {
        let links: Vec<Value> = ["my-blog", "blog", "Blog-2", "news"].iter().map(|slug| json!({"slug": slug})).collect();
        let names = |query| found(&links, query).iter().map(|link| text(link, "slug")).collect::<Vec<_>>();
        assert_eq!(names("blog"), ["blog", "Blog-2", "my-blog"]);
        assert_eq!(names("").len(), 4);
        assert!(names("нет").is_empty());
    }

    #[test]
    fn an_edit_keeps_the_other_fields() {
        let current = json!({"id": "1", "slug": "a", "url": "https://old.example/", "title": "T", "tags": ["x"], "password": "****", "createdAt": 1, "updatedAt": 2, "expiration": 50, "geo": null});
        assert_eq!(edited(&current, "https://new.example/", "", 100), json!({"slug": "a", "url": "https://new.example/", "comment": "", "title": "T", "tags": ["x"]}));
        assert_eq!(edited(&current, "https://new.example/", "n", 10)["expiration"], 50);
    }

    #[test]
    fn links_belong_to_the_server_in_the_settings() {
        assert_eq!(sink("links.example/dashboard", "en").short("a b"), "https://links.example/a%20b");
        assert_eq!(sink("http://10.0.0.2:8787/", "en").short("x"), "http://10.0.0.2:8787/x");
        assert!(sink("", "en").host().is_err() && sink("https://u:p@a.b", "en").host().is_err());
        assert_eq!((sink("a.b", "zh").t("Search", "搜索"), sink("a.b", "").t("Search", "搜索")), ("搜索", "Search"));
    }

    #[test]
    fn broken_links_are_left_out() {
        assert_eq!((slim(&json!(null)), slim(&json!({"slug": "a"}))), (None, None));
        assert_eq!(day(&json!({"createdAt": i64::MAX}), "createdAt", "%Y"), "");
    }
}
