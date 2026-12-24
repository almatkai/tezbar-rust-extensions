//! Seafile: finds files and folders, shows their properties and downloads them in the browser.
use crate::kit::{self, text, After, App, Fault, Page, Row, Tokens, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const NAME: &str = "Seafile";

static TOKENS: Tokens = Tokens::new();

struct Server {
    base: String,
    user: String,
    password: String,
}

struct Seafile {
    server: Result<Server, Fault>,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        Ok(Self {
            base: kit::base_address(text(&payload["preferences"], "seafile_url"), NAME)?,
            user: kit::required(payload, "username", "user name", NAME)?,
            password: kit::required(payload, "password", "password", NAME)?,
        })
    }

    async fn token(&self) -> Result<String, Fault> {
        let account = [self.base.as_str(), &self.user, &self.password];
        if let Some(token) = TOKENS.get(account) {
            return Ok(token);
        }
        let request = Request::post(format!("{}/api2/auth-token/", self.base), json!({"username": self.user, "password": self.password}));
        // A wrong password is answered with 400 here.
        let reply = kit::json(request.allow_http().header("Accept", "application/json"), NAME, &[&self.password]).await.map_err(|fault| match fault.status {
            400 => Fault { settings: true, ..Fault::titled("Seafile Did Not Accept the Sign-In", format!("Check your user name and password in the settings. {}", fault.message)) },
            _ => fault,
        })?;
        let token = text(&reply, "token").to_owned();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(kit::unreadable(NAME));
        }
        TOKENS.put(account, Some(token.clone()));
        Ok(token)
    }

    /// Signs in when needed, and once more when the token is no longer valid.
    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let mut retry = true;
        loop {
            let token = self.token().await?;
            let request = Request::new(Method::GET, format!("{}/api2/{path}", self.base))
                .allow_http()
                .header("Accept", "application/json")
                .header("Authorization", format!("Token {token}"));
            match kit::json(request, NAME, &[&self.password, &token]).await {
                Err(fault) if fault.status == 401 && std::mem::take(&mut retry) => {
                    TOKENS.put([&self.base, &self.user, &self.password], None);
                }
                result => return result,
            }
        }
    }

    /// The page of a file or folder on the Seafile website.
    fn page(&self, row: &Value) -> String {
        let (path, name) = (text(row, "path"), text(row, "name"));
        let shown = if path == "/" { format!("/{name}") } else { path.to_owned() };
        let shown: Vec<String> = shown.split('/').map(kit::part).collect();
        let place = if row["dir"] == true { "library" } else { "lib" };
        let file = if row["dir"] == true { "" } else { "/file" };
        format!("{}/{place}/{}{file}{}", self.base, kit::part(text(row, "repo")), shown.join("/"))
    }
}

fn result_row(raw: &Value) -> Option<Value> {
    let (repo, path) = (text(raw, "repo_id"), text(raw, "fullpath"));
    (!repo.is_empty() && !path.is_empty()).then(|| {
        json!({
            "repo": repo, "path": path, "name": text(raw, "name"), "dir": raw["is_dir"] == true,
            "size": raw["size"].as_f64(), "time": raw["mtime"].as_i64(), "library": text(raw, "repo_name"),
        })
    })
}

impl App for Seafile {
    fn home(&self, _: &Value) -> Value {
        json!({"view": "search", "server": true})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server.as_ref().map_err(Clone::clone)?;
        if text(screen, "view") == "file" {
            let row = &screen["row"];
            let path = format!("repos/{}/file/detail/?p={}", kit::part(text(row, "repo")), kit::part(text(row, "path")));
            let file = server.get(&path).await?;
            if !file.is_object() {
                return Err(kit::unreadable(NAME));
            }
            screen["file"] = file;
            return Ok(());
        }
        let query = text(screen, "query").trim().to_owned();
        if query.is_empty() {
            screen["rows"] = json!([]);
            screen["more"] = json!(false);
            return Ok(());
        }
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let reply = server.get(&format!("search/?q={}&page={page}&per_page=25", kit::part(&query))).await.map_err(|mut fault| {
            if fault.status == 404 {
                fault.message.push_str(" Searching needs Seafile Professional or a server with search switched on.");
            }
            fault
        })?;
        let raw = kit::listed(&reply, "results", NAME)?;
        screen["page"] = json!(page);
        screen["more"] = json!(reply["has_more"] == true && !raw.is_empty());
        kit::collect(screen, raw.iter().filter_map(result_row).collect());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "view") == "file" {
            let (row, file) = (&screen["row"], &screen["file"]);
            let actions = vec![view.action("Download", "download", row.clone()), kit::button(view, "Open in Browser", "page", row.clone(), "o"), kit::refresh(view)];
            let edited = file["mtime"].as_i64().or(row["time"].as_i64()).map(kit::from_unix).unwrap_or_default();
            let rows = [
                ("Name", kit::show(&file["name"])),
                ("Type", kit::show(&file["type"])),
                ("Size", file["size"].as_f64().or(row["size"].as_f64()).map(kit::size).unwrap_or_default()),
                ("Library", text(row, "library").to_owned()),
                ("Path", text(row, "path").to_owned()),
                ("Changed", edited),
                ("Changed By", kit::show(&file["last_modifier_name"])),
                ("Permission", kit::show(&file["permission"])),
                ("Starred", kit::show(&file["starred"])),
                ("Comments", kit::show(&file["comment_total"])),
                ("ID", kit::show(&file["id"])),
            ];
            let title = text(row, "name");
            return Page::new(title, kit::detail(&format!("# {}", ui::escape_markdown(title)), &rows, actions));
        }
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let mut ids = vec![];
                if row["dir"] != true {
                    ids.push(view.action("Show Properties", "push", json!({"view": "file", "row": row})));
                    ids.push(view.action("Download", "download", row.clone()));
                }
                ids.push(kit::button(view, "Open in Browser", "page", row.clone(), "o"));
                ids.push(kit::refresh(view));
                Row {
                    id: &format!("{}:{}", text(row, "repo"), text(row, "path")),
                    title: text(row, "name"),
                    subtitle: text(row, "path"),
                    icon: kit::icon(if row["dir"] == true { "Folder" } else { "Document" }, "SecondaryText"),
                    accessories: vec![
                        kit::note(text(row, "library")),
                        kit::note(row["size"].as_f64().filter(|s| *s > 0.0).map(kit::size).unwrap_or_default()),
                        kit::note(row["time"].as_i64().map(kit::from_unix).unwrap_or_default()),
                    ],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            let (title, message) = if text(screen, "query").trim().is_empty() {
                ("Search Your Files", "Type a part of a file name.")
            } else {
                ("Nothing Found", "No file or folder in your libraries matches.")
            };
            rows.push(kit::nothing(title, message, &[refresh]));
        }
        Page::new("Search Files", kit::paged(kit::list(rows, kit::server_search("Search files")), screen))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        let server = self.server.as_ref().map_err(Clone::clone)?;
        match verb {
            "page" => {
                ui::open_url(ctx, &server.page(&data)).await?;
                Ok(After::Stay)
            }
            "download" => {
                let path = format!("repos/{}/file/?p={}", kit::part(text(&data, "repo")), kit::part(text(&data, "path")));
                let link = server.get(&path).await?;
                let link = link.as_str().ok_or_else(|| kit::unreadable(NAME))?;
                ui::open_url(ctx, link).await?;
                Ok(After::Reply(ui::hud("The browser downloads the file")))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Seafile { server: Server::new(payload) }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_follow_the_website() {
        let server = Server { base: "https://sea.example/x".into(), user: String::new(), password: String::new() };
        let page = |dir: bool, path: &str| server.page(&json!({"repo": "r-1", "path": path, "name": "Мои файлы", "dir": dir}));
        assert_eq!(page(false, "/a b/c#.txt"), "https://sea.example/x/lib/r-1/file/a%20b/c%23.txt");
        assert_eq!(page(true, "/docs"), "https://sea.example/x/library/r-1/docs");
        assert!(page(true, "/").starts_with("https://sea.example/x/library/r-1/%D0%9C"));
    }

    #[test]
    fn results_without_a_place_are_left_out() {
        assert!(result_row(&json!({"name": "x"})).is_none());
        assert_eq!(result_row(&json!({"repo_id": "r", "fullpath": "/x", "size": null})).unwrap()["size"], Value::Null);
    }
}
