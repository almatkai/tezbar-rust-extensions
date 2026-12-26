//! Pages and settings of the user's WordPress.com and Jetpack sites.
//!
//! Most commands show the sites and open one page for the chosen one. An address is put together
//! only from a checked site address, so a site can never send the browser to another host.
use crate::{
    kit::{self, text, After, App, Fault, Row, View},
    signin::{Provider, Session},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};
use url::Url;

const API: &str = "https://public-api.wordpress.com";
const WORDPRESS: &str = "https://wordpress.com";
const JETPACK: &str = "https://cloud.jetpack.com";
/// Rows drawn at first and with every "load more".
const ROWS: u64 = 100;

static WORDPRESS_COM: Provider = Provider {
    service: "WordPress.com",
    authorize: "https://public-api.wordpress.com/oauth2/authorize",
    token: "https://public-api.wordpress.com/oauth2/token",
    scope: Some("global"),
    proof: false,
    secret_needed: true,
    register: ("Register an Application", "https://developer.wordpress.com/apps/new/"),
};

/// The page of a command that is the same for everybody.
fn fixed(command: &str) -> Option<&'static str> {
    Some(match command {
        "add-new-site" => "https://wordpress.com/start?ref=jetpack-commands",
        "import-site" => "https://wordpress.com/start/import?ref=jetpack-commands",
        "add-jetpack" => "https://wordpress.com/jetpack/connect?cta_from=jetpack-commands",
        "open-reader" => "https://wordpress.com/read",
        "open-my-profile" => "https://wordpress.com/me",
        "open-account-settings" => "https://wordpress.com/me/account",
        "view-my-purchases" => "https://wordpress.com/me/purchases",
        "view-my-sites" => "https://wordpress.com/sites",
        "manage-domains" => "https://wordpress.com/me/purchases/domains",
        "register-domain" => "https://wordpress.com/start/domains/domain-only?ref=jetpack-commands",
        _ => return None,
    })
}

/// What the commands need to know of a site.
struct Site<'a> {
    /// The address as the service gave it: checked, without credentials, query or fragment.
    url: &'a str,
    /// The name of the site in addresses of WordPress.com.
    slug: String,
    jetpack: bool,
    atomic: bool,
    /// The user manages it in its own wp-admin instead of on WordPress.com.
    classic: bool,
    p2: bool,
}

impl<'a> Site<'a> {
    fn new(site: &'a Value) -> Option<Self> {
        let url = text(site, "URL");
        let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
        let page = Url::parse(url).ok()?;
        // Nothing that ends a path may be in it, so that whatever is put behind stays a path.
        let strange = |c: char| c.is_control() || c.is_whitespace() || "\\?#".contains(c);
        if url.len() > 1000 || rest.starts_with('/') || rest.contains(strange) || page.host_str().is_none_or(str::is_empty) {
            return None;
        }
        if !page.username().is_empty() || page.password().is_some() {
            return None;
        }
        let (jetpack, atomic) = (site["jetpack"] == true, site["is_wpcom_atomic"] == true);
        Some(Self {
            url,
            slug: rest.replace('/', "::"),
            jetpack,
            atomic,
            classic: jetpack && !atomic || site["options"]["wpcom_admin_interface"] == "wp-admin",
            p2: site["options"]["is_wpforteams_site"] == true,
        })
    }

    /// Hosted elsewhere and only connected through Jetpack.
    fn elsewhere(&self) -> bool {
        self.jetpack && !self.atomic
    }

    fn own_domain(&self) -> bool {
        !self.slug.ends_with(".wordpress.com") && !self.slug.ends_with(".wpcomstaging.com")
    }

    fn root(&self) -> String {
        if self.classic { format!("{}/wp-admin", self.url) } else { WORDPRESS.to_owned() }
    }

    /// The page that `command` opens for this site.
    fn page(&self, command: &str) -> Option<String> {
        let (root, slug) = (self.root(), &self.slug);
        let either = |classic: &str, modern: String| Some(if self.classic { format!("{root}{classic}") } else { format!("{root}{modern}") });
        let hosting = |part: &str| Some(format!("{root}/hosting-config/{slug}{part}"));
        let cloud = |part: &str, other: &str| Some(if self.elsewhere() { format!("{JETPACK}/{part}/{slug}") } else { format!("{root}/{other}/{slug}") });
        match command {
            "add-new-page" => either("/post-new.php?post_type=page", format!("/page/{slug}")),
            "add-new-post" => either("/post-new.php", format!("/post/{slug}")),
            "add-new-user" => either("/user-new.php", format!("/people/new/{slug}")),
            "install-plugin" => either("/plugin-install.php", format!("/plugins/{slug}")),
            "install-theme" => either("/theme-install.php", format!("/themes/{slug}")),
            "manage-comments" => either("/edit-comments.php", format!("/comments/{slug}")),
            "manage-pages" => either("/edit.php?post_type=page", format!("/pages/{slug}")),
            "manage-plugins" => either("/plugins.php", format!("/plugins/{slug}")),
            "manage-posts" => either("/edit.php", format!("/posts/{slug}")),
            "manage-themes" => either("/themes.php", format!("/themes/{slug}")),
            "manage-users" => either("/users.php", format!("/people/team/{slug}")),
            "upload-media" => either("/media-new.php", format!("/media/{slug}")),
            "view-media-uploads" => either("/upload.php", format!("/media/{slug}")),
            "open-general-settings" => either("/options-general.php", format!("/settings/general/{slug}")),
            "open-site-dashboard" => either("", format!("/home/{slug}")),
            "change-admin-interface-style" => hosting("#admin-interface-style"),
            "change-php-version" => hosting("#web-server-settings"),
            "manage-cache-settings" => hosting("#cache"),
            "manage-staging-sites" => hosting("#staging-site"),
            "open-ssh-credentials" => hosting("#sftp-credentials"),
            "manage-hosting-configuration" => hosting(""),
            "manage-dns-records" => Some(format!("{root}/domains/manage/{slug}/dns/{slug}")),
            "open-site-monitoring-metrics" => Some(format!("{root}/site-monitoring/{slug}")),
            "open-php-logs" => Some(format!("{root}/site-monitoring/{slug}/php")),
            "open-web-server-logs" => Some(format!("{root}/{slug}/web")),
            "open-stats" => Some(format!("{root}/stats/day/{slug}")),
            "open-activity-log" => cloud("activity-log", "activity-log"),
            "open-backups" => cloud("backup", "backup"),
            "open-jetpack-social" => cloud("jetpack-social", "marketing/connections"),
            "open-jetpack-scan" => Some(format!("{JETPACK}/scan/{slug}")),
            _ => None,
        }
    }
}

/// Whether `command` makes sense for a site.
fn fits(command: &str, raw: &Value) -> bool {
    let Some(site) = Site::new(raw) else { return false };
    match command {
        "install-plugin" | "install-theme" => site.jetpack,
        "manage-dns-records" => site.own_domain() && !site.elsewhere(),
        "manage-hosting-configuration" => !site.p2 && !site.elsewhere(),
        "open-activity-log" | "open-backups" | "open-jetpack-social" => !site.p2,
        "open-jetpack-scan" => site.elsewhere(),
        "enable-global-edge-cache" | "disable-global-edge-cache" => site.atomic && raw["is_coming_soon"] != true && raw["is_private"] != true,
        "change-admin-interface-style" | "change-php-version" | "manage-cache-settings" | "manage-staging-sites" | "open-ssh-credentials"
        | "open-site-monitoring-metrics" | "open-web-server-logs" | "open-phpmyadmin" | "clear-cache" | "copy-ssh-connection" | "reset-ssh-password" => site.atomic,
        _ => true,
    }
}

fn sites_request() -> String {
    let fields = "ID,URL,is_coming_soon,is_private,icon,name,options,jetpack,is_wpcom_atomic";
    let query = [
        ("site_visibility", "all"),
        ("include_domain_only", "true"),
        ("site_activity", "active"),
        ("fields", fields),
        ("options", "is_wpforteams_site,wpcom_admin_interface"),
    ];
    kit::address(&format!("{API}/rest/v1.2/me/sites"), &query)
}

/// The parts of a site that are kept.
fn kept(site: &Value) -> Option<Value> {
    let options = json!({"wpcom_admin_interface": site["options"]["wpcom_admin_interface"], "is_wpforteams_site": site["options"]["is_wpforteams_site"]});
    Some(json!({
        "ID": site["ID"].as_u64().filter(|id| *id > 0)?, "URL": site["URL"].as_str()?, "name": kit::show(&site["name"]), "picture": kit::picture(&site["icon"]["img"]),
        "jetpack": site["jetpack"], "is_wpcom_atomic": site["is_wpcom_atomic"], "is_coming_soon": site["is_coming_soon"], "is_private": site["is_private"], "options": options,
    }))
}

/// What the action on a site is called, when it is more than opening a page.
fn deed(command: &str) -> Option<&'static str> {
    Some(match command {
        "open-phpmyadmin" => "Open phpMyAdmin",
        "clear-cache" => "Clear Cache",
        "enable-global-edge-cache" => "Enable Edge Cache",
        "disable-global-edge-cache" => "Disable Edge Cache",
        "copy-ssh-connection" => "Copy SSH Connection String",
        "reset-ssh-password" => "Reset SSH/SFTP Password",
        _ => return None,
    })
}

struct Jetpack<'a>(&'a str);

impl Jetpack<'_> {
    /// Does something with a site through the API of WordPress.com.
    async fn work(&self, ctx: &ExtensionContext, payload: &Value, site: &Value) -> Result<After, Fault> {
        let mut session = Session::open(ctx, &WORDPRESS_COM, &payload["preferences"])
            .await?
            .ok_or_else(|| Fault::titled("Signed Out", "Refresh to sign in again."))?;
        let hosting = format!("{API}/wpcom/v2/sites/{}/hosting", site["ID"].as_u64().unwrap_or_default());
        let name = label(site);
        let post = |part: &str, body: Value| {
            let url = format!("{hosting}/{part}");
            move |token: &str| Request::new(Method::POST, url.clone()).body(Body::Json(body.clone())).bearer(token)
        };
        match self.0 {
            "open-phpmyadmin" => {
                let root = Site::new(site).ok_or("This site has an unusual address")?.root();
                if !root.starts_with("https://") {
                    return Err(Fault::titled("Not Secure", "This site has no https address, so the one-time key for phpMyAdmin is not sent to it."));
                }
                let answer = kit::judge(&session.change(post("pma/token", json!({}))).await?, "WordPress.com")?;
                let key = text(&answer, "token");
                if key.is_empty() {
                    return Err(Fault::titled("phpMyAdmin Not Available", "WordPress.com gave no key for it. Try again later."));
                }
                ui::open_url(ctx, &format!("{root}/pma-login?token={}", sdk::encode_component(key))).await?;
                Ok(After::Stay)
            }
            "clear-cache" => {
                let edge = active(&mut session, &hosting).await?;
                let question = format!("Clear the cache of {name}? Its pages load more slowly until the cache has filled again.");
                if !kit::confirm(ctx, "Clear the cache?", &question, "Clear Cache").await? {
                    return Ok(After::Stay);
                }
                if edge {
                    session.change(post("edge-cache/purge", json!({}))).await?;
                } else {
                    session.change(post("clear-cache", json!({"reason": "Manually cleared from Tezbar."}))).await?;
                }
                Ok(After::Said(format!("Cache cleared: {name}")))
            }
            "enable-global-edge-cache" | "disable-global-edge-cache" => {
                let wanted = self.0 == "enable-global-edge-cache";
                let word = if wanted { "active" } else { "off" };
                if active(&mut session, &hosting).await? == wanted {
                    return Ok(After::Said(format!("The edge cache is already {word}")));
                }
                let verb = if wanted { "Enable" } else { "Disable" };
                if !kit::confirm(ctx, &format!("{verb} the edge cache?"), &format!("This changes how the live site {name} is served."), verb).await? {
                    return Ok(After::Stay);
                }
                session.change(post("edge-cache/active", json!({"active": wanted}))).await?;
                Ok(After::Said(format!("The edge cache is {word}")))
            }
            "copy-ssh-connection" => {
                let user = ssh_user(&mut session, &hosting).await?;
                kit::copy_text(ctx, &format!("ssh {user}@sftp.wp.com")).await?;
                Ok(After::Said("Copied SSH connection string".into()))
            }
            "reset-ssh-password" => {
                let question = format!("{name} gets a new SSH/SFTP password. Programs that use the old one can no longer connect.");
                if !kit::confirm(ctx, "Reset the SSH/SFTP password?", &question, "Reset Password").await? {
                    return Ok(After::Stay);
                }
                let user = ssh_user(&mut session, &hosting).await?;
                let answer = kit::judge(&session.change(post(&format!("ssh-user/{user}/reset-password"), json!({}))).await?, "WordPress.com")?;
                let password = text(&answer, "password");
                if password.is_empty() {
                    return Err(Fault::titled("No New Password", "WordPress.com did not send a new password."));
                }
                kit::copy_text(ctx, password).await.map_err(|_| Fault::titled("Password Reset", "The password was changed, but could not be copied. Reset it again to get a new one."))?;
                Ok(After::Said("New SSH/SFTP password copied".into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

async fn active(session: &mut Session<'_>, hosting: &str) -> Result<bool, Fault> {
    let answer = session.read(|token| Request::get(format!("{hosting}/edge-cache/active")).bearer(token)).await?;
    answer.as_bool().ok_or_else(|| kit::unreadable("WordPress.com"))
}

/// The first SSH user of a site. It becomes part of an address and of a command line, so only
/// plain names are taken.
async fn ssh_user(session: &mut Session<'_>, hosting: &str) -> Result<String, Fault> {
    let answer = session.read(|token| Request::get(format!("{hosting}/ssh-users")).bearer(token)).await?;
    let user = answer["users"][0].as_str().unwrap_or_default();
    if user.is_empty() {
        return Err(Fault::titled("No SSH User", "This site has no SSH user yet. Create one in its hosting configuration."));
    }
    let plain = user.len() <= 200 && user.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && user.starts_with(|c: char| c.is_ascii_alphanumeric());
    if plain { Ok(user.to_owned()) } else { Err(kit::unreadable("WordPress.com")) }
}

/// "Name - address", or only the address.
fn label(site: &Value) -> String {
    let (name, url) = (text(site, "name"), text(site, "URL"));
    if name.is_empty() { ui::clean_line(url, 300) } else { ui::clean_line(&format!("{} - {url}", kit::cut(name, 100)), 400) }
}

impl App for Jetpack<'_> {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here", "shown": ROWS})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["appending"] == true {
            screen["shown"] = json!(screen["shown"].as_u64().unwrap_or(ROWS).saturating_add(ROWS));
            return Ok(());
        }
        let preferences = &payload["preferences"];
        screen["signin"] = Value::Null;
        WORDPRESS_COM.id(preferences)?;
        let Some(mut session) = Session::open(ctx, &WORDPRESS_COM, preferences).await? else {
            return WORDPRESS_COM.ask_user(ctx, preferences, screen).await;
        };
        let answer = session.read(|token| Request::get(sites_request()).bearer(token).limit(8 << 20)).await?;
        let sites = kit::rows(&answer, "sites", "WordPress.com")?;
        let fitting: Vec<Value> = sites.iter().filter_map(kept).filter(|site| fits(self.0, site)).collect();
        screen["more"] = json!(fitting.len() as u64 > ROWS);
        screen["all"] = json!(sites.len());
        screen["sites"] = json!(fitting);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["signin"].is_string() {
            return WORDPRESS_COM.draw(screen, view);
        }
        let again = kit::refresh(view);
        let out = view.action("Sign Out of WordPress.com", "signout", Value::Null);
        let query = text(screen, "query");
        let found: Vec<&Value> = kit::array(&screen["sites"]).iter().filter(|site| kit::matches(query, &label(site))).collect();
        let shown = screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
        let mut rows = vec![];
        for site in found.iter().take(shown) {
            let first = match deed(self.0) {
                Some(title) => view.action(title, "work", (*site).clone()),
                None => {
                    let page = Site::new(site).and_then(|site| site.page(self.0)).unwrap_or_default();
                    view.action("Open in Browser", "open", page)
                }
            };
            let icon = site["picture"].as_str().map_or(kit::icon("globe", "secondaryText"), |url| json!({"source": url}));
            rows.push(Row { id: &kit::show(&site["ID"]), title: &label(site), icon, actions: vec![first, again.clone(), out.clone()], ..Row::default() }.build());
        }
        if rows.is_empty() {
            let message = if !query.is_empty() {
                "No site has these words in its name or address."
            } else if screen["all"].as_u64().unwrap_or_default() > 0 {
                "This command is not available for any of your sites."
            } else {
                "Your account has no sites."
            };
            rows.push(kit::nothing(screen, "No Sites", message, &[again, out]));
        }
        ("Choose a Site".into(), kit::collection(screen, rows, kit::props(screen, "Search WordPress sites...", found.len() > shown)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "signin-open" => WORDPRESS_COM.begin(ctx, &payload["preferences"], screen).await.map(|()| After::Redraw),
            "signin-finish" => WORDPRESS_COM.finish(ctx, payload, screen).await.map(|()| After::Changed("Signed in to WordPress.com".into())),
            "signout" => {
                WORDPRESS_COM.sign_out(ctx).await?;
                Ok(After::Changed("Signed out".into()))
            }
            _ => self.work(ctx, payload, &data).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(page) = fixed(command) else {
        return kit::serve(&Jetpack(command), ctx, command, op, payload, state).await;
    };
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    ui::open_url(ctx, page).await?;
    Ok(sdk::no_view("Opened in the browser"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tezbar_port_kit::web::safe_link;

    /// Hosted at WordPress.com, hosted there with a server of its own, connected from elsewhere.
    fn site(url: &str, kind: &str) -> Value {
        json!({"ID": 1, "URL": url, "jetpack": kind != "simple", "is_wpcom_atomic": kind == "atomic", "options": {}})
    }

    fn opened(command: &str, site: &Value) -> Option<String> {
        safe_link(&Site::new(site)?.page(command)?)
    }

    #[test]
    fn pages_of_a_site() {
        let (simple, elsewhere) = (site("https://пример.example/блог", "simple"), site("https://a.example/blog", "elsewhere"));
        let slug = "%D0%BF%D1%80%D0%B8%D0%BC%D0%B5%D1%80.example::%D0%B1%D0%BB%D0%BE%D0%B3";
        for (command, modern, classic) in [
            ("add-new-page", "/page/S", "/post-new.php?post_type=page"),
            ("manage-users", "/people/team/S", "/users.php"),
            ("open-site-dashboard", "/home/S", ""),
        ] {
            assert_eq!(opened(command, &simple).unwrap(), format!("{WORDPRESS}{}", modern.replace('S', slug)));
            assert_eq!(opened(command, &elsewhere).unwrap(), format!("https://a.example/blog/wp-admin{classic}"));
        }
        assert_eq!(opened("open-backups", &elsewhere).unwrap(), "https://cloud.jetpack.com/backup/a.example::blog");
        assert_eq!(opened("open-jetpack-social", &simple).unwrap(), format!("{WORDPRESS}/marketing/connections/{slug}"));
    }

    #[test]
    fn a_site_never_changes_the_host() {
        for bad in [
            "https://a.example@evil.example", "https://u:p@evil.example", "https://a.example\\@evil.example", "https://a.example/?x=//evil.example", "https://a.example/#x",
            "https:///evil.example", "//evil.example", "javascript:alert(1)", "https://", "https://a.example/\n", "https://a b.example", "", "ftp://a.example",
        ] {
            assert!(Site::new(&site(bad, "simple")).is_none(), "{bad}");
        }
        for odd in ["https://a.example/../../evil.example", "https://a.example/%2e%2e//evil.example", "https://a.example:81/'\"<>", "https://a.example/👋"] {
            for kind in ["simple", "atomic", "elsewhere"] {
                let site = site(odd, kind);
                for command in ["open-stats", "manage-posts", "open-web-server-logs", "manage-dns-records", "open-jetpack-scan", "open-backups"] {
                    let page = Url::parse(&opened(command, &site).unwrap()).unwrap();
                    assert!(["wordpress.com", "cloud.jetpack.com", "a.example"].contains(&page.host_str().unwrap()), "{command} {page}");
                }
            }
        }
    }

    #[test]
    fn commands_know_their_sites() {
        let of = |command: &str| ["simple", "atomic", "elsewhere"].map(|kind| fits(command, &site("https://a.example", kind)));
        assert_eq!(of("open-stats"), [true, true, true]);
        assert_eq!(of("install-plugin"), [false, true, true]);
        assert_eq!(of("open-jetpack-scan"), [false, false, true]);
        assert_eq!(of("clear-cache"), [false, true, false]);
        assert_eq!(of("manage-dns-records"), [true, true, false]);
        assert!(!fits("manage-dns-records", &site("https://a.wordpress.com", "simple")));
        let mut hidden = site("https://a.example", "atomic");
        hidden["is_private"] = json!(true);
        assert!(!fits("enable-global-edge-cache", &hidden) && fits("clear-cache", &hidden));
        let mut team = site("https://a.example", "simple");
        team["options"]["is_wpforteams_site"] = json!(true);
        assert!(!fits("open-backups", &team) && !fits("manage-hosting-configuration", &team) && fits("open-stats", &team));
        for broken in [Value::Null, json!([]), json!({"URL": 1})] {
            assert!(!fits("open-stats", &broken) && kept(&broken).is_none());
        }
    }
}
