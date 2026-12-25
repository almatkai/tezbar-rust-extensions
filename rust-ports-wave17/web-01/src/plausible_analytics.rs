//! The last thirty days of the websites in a Plausible account.
use crate::kit::{self, After, App, Fact, Fault, Page, Row};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, text, View},
    web::Request,
};

const STORE: &str = "websites";
const SERVICE: &str = "Plausible";
/// Name in the API, title, and what stands behind the number.
const METRICS: [(&str, &str, &str); 5] = [
    ("visitors", "Unique visitors", ""),
    ("pageviews", "Pageviews", ""),
    ("bounce_rate", "Bounce rate", "%"),
    ("visit_duration", "Visit duration", "s"),
    ("visits", "Visits/Sessions", ""),
];

#[derive(Clone)]
struct Api {
    server: String,
    key: String,
}

impl Api {
    fn new(preferences: &Value) -> Result<Self, Fault> {
        let server = kit::server(preferences, "hostedDomain", "https://plausible.io")?;
        Ok(Self { server, key: kit::key(preferences, "apiKey", "Plausible API Key")? })
    }

    async fn results(&self, site: &str, metrics: &str) -> Result<Value, Fault> {
        let url = kit::address(&format!("{}/api/v1/stats/aggregate", self.server), &[("metrics", metrics), ("site_id", site)]);
        let reply = kit::read(|| {
            let mut request = Request::get(url.as_str()).bearer(&self.key);
            // A server of one's own may stand in the home network.
            request.allow_http = self.server.starts_with("http://");
            request
        })
        .await?;
        if matches!(reply.status, 400 | 401 | 404) {
            // Plausible gives the same answer for a wrong key and for a website the key cannot see.
            return Err(Fault::setup("No Access", "Plausible does not know this website, or the API key cannot read it."));
        }
        let mut answer = kit::judge(reply, SERVICE)?;
        if answer["results"].is_object() { Ok(answer["results"].take()) } else { Err("Plausible sent an answer without numbers.".into()) }
    }

    async fn stats(self, site: String) -> Value {
        let names: Vec<&str> = METRICS.iter().map(|(name, ..)| *name).collect();
        match self.results(&site, &names.join(",")).await {
            Ok(results) => {
                let values = METRICS.iter().map(|(name, ..)| kit::number(&results[*name]["value"])).collect::<Vec<_>>();
                json!({"site": site, "values": values})
            }
            Err(fault) => json!({"site": site, "trouble": fault.message}),
        }
    }
}

/// The rule Plausible has for the names of websites.
fn valid(domain: &str) -> Result<(), String> {
    if domain.is_empty() {
        return Err("The domain is required".into());
    }
    let allowed = |c: char| c.is_alphabetic() || c.is_numeric() || "-.\\/:".contains(c);
    if !domain.chars().all(allowed) || domain.chars().count() > 253 {
        return Err("Only letters, numbers, hyphens, slashes, colons and periods are allowed".into());
    }
    Ok(())
}

fn sites(store: &Value) -> Vec<String> {
    kit::array(&store["domains"]).iter().filter_map(|site| site.as_str().map(str::to_owned)).collect()
}

/// With the settings of this call.
struct Websites<'a>(&'a Value);

impl Websites<'_> {
    fn row(&self, screen: &Value, site: &Value, view: &mut View) -> Value {
        let name = text(site, "site");
        let page = format!("{}/{}", text(screen, "server"), sdk::encode_component(name));
        let trouble = text(site, "trouble");
        let mut actions = vec![view.action("Show in Plausible", "open", page), kit::refresh(view)];
        if !trouble.is_empty() {
            actions.push(view.action("Open Settings", "settings", Value::Null));
        }
        actions.push(kit::danger(view, &format!("Remove {name}"), "remove", json!(name)));
        // Only the host is asked for its icon, not a path that belongs to the name of the site.
        let host = name.split(['/', '\\', ':']).next().unwrap_or_default();
        let mut row = Row { id: name, title: name, icon: kit::site_icon(host), actions, ..Row::default() }.build();
        let facts = METRICS.iter().zip(kit::array(&site["values"])).map(|((_, title, unit), value)| {
            Fact::label(title, value.as_f64().map_or("No data".into(), |n| format!("{}{unit}", kit::grouped(n))))
        });
        let markdown = if trouble.is_empty() { "**Last 30 days**".into() } else { ui::escape_markdown(trouble) };
        kit::aside(&mut row, &markdown, facts.collect());
        row
    }
}

impl App for Websites<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "list"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "add" {
            return Ok(());
        }
        let api = Api::new(self.0)?;
        let all = sites(&sdk::read_store(ctx, STORE).await?);
        screen["server"] = json!(api.server);
        screen["sites"] = kit::fan_out(all, 6, |site| api.clone().stats(site)).await.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "add" {
            let submit = view.submit("Add Website", "save", Value::Null);
            let domain = kit::field("TextField", "domain", "Domain", screen, json!(""), json!({"placeholder": "example.com, blog.example.com", "required": true}));
            let hint = kit::describe("", "The bare domain or subdomain, without \"www\" or \"https\".");
            return Page::new("Add Website", kit::form(vec![domain, hint], vec![submit]));
        }
        let mut rows: Vec<Value> = kit::array(&screen["sites"]).iter().map(|site| self.row(screen, site, view)).collect();
        let any = !rows.is_empty();
        let add = view.action("Add Website", "push", json!({"kind": "add"}));
        rows.push(Row { id: "add-site", title: "Add Website from Plausible", icon: json!("➕"), actions: vec![add], ..Row::default() }.build());
        Page::new("Plausible Analytics", kit::list(rows, json!({"isShowingDetail": any, "searchBarPlaceholder": "Search websites"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                let domain = text(&payload["formValues"], "domain").trim().to_owned();
                if let Err(error) = valid(&domain) {
                    return Err(kit::invalid(screen, payload, &[("domain", error)]));
                }
                if let Err(fault) = Api::new(self.0)?.results(&domain, "visits").await {
                    return Err(kit::invalid(screen, payload, &[("domain", fault.message)]));
                }
                kit::change(ctx, STORE, move |store| {
                    let mut all = sites(store);
                    if !all.contains(&domain) {
                        all.push(domain);
                    }
                    *store = json!({"domains": all});
                    Ok(())
                })
                .await?;
                Ok(After::Done("Website successfully added".into()))
            }
            "remove" => {
                let gone = data.as_str().unwrap_or_default().to_owned();
                kit::change(ctx, STORE, move |store| {
                    let mut all = sites(store);
                    all.retain(|site| *site != gone);
                    *store = json!({"domains": all});
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Website successfully removed".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Websites(&payload["preferences"]), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_follow_the_rule_of_plausible() {
        for good in ["example.com", "пример.рф", "a.example/blog", "x-1.example:8000"] {
            assert_eq!(valid(good), Ok(()), "{good}");
        }
        for bad in ["", "a b.example", "a.example?x=1", "🎉.example", &"a".repeat(300)] {
            assert!(valid(bad).is_err(), "{bad}");
        }
    }
}
