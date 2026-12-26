//! Which sites offer a second factor, from the public list of 2fa.directory.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "The 2FA Directory";
const PAGE: usize = 100;

/// The categories of the directory: the keyword in its data and a title.
const CATEGORIES: [(&str, &str); 40] = [
    ("all", "All"),
    ("backup", "Backup and Sync"),
    ("banking", "Banking"),
    ("betting", "Betting"),
    ("cloud", "Cloud Computing"),
    ("communication", "Communication"),
    ("creativity", "Creativity"),
    ("crowdfunding", "Crowdfunding"),
    ("cryptocurrencies", "Cryptocurrencies"),
    ("developer", "Developer"),
    ("domains", "Domains"),
    ("education", "Education"),
    ("email", "Email"),
    ("entertainment", "Entertainment"),
    ("finance", "Finance"),
    ("food", "Food"),
    ("gaming", "Gaming"),
    ("government", "Government"),
    ("health", "Health"),
    ("hosting", "Hosting/VPS"),
    ("identity", "Identity Management"),
    ("insurance", "Insurance"),
    ("investing", "Investing"),
    ("iot", "IoT"),
    ("legal", "Legal & Compliance"),
    ("marketing", "Marketing & Analytics"),
    ("payments", "Payments"),
    ("post", "Post and Shipping"),
    ("remote", "Remote Access"),
    ("retail", "Retail"),
    ("security", "Security"),
    ("social", "Social"),
    ("task", "Task Management"),
    ("tickets", "Tickets and Events"),
    ("transport", "Transport"),
    ("travel", "Travel and Accommodations"),
    ("universities", "Universities"),
    ("utilities", "Utilities"),
    ("vpn", "VPN"),
    ("other", "Other"),
];

struct Directory;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Directory, ctx, command, op, payload, state).await
}

/// The sites as `[name, details]`, only with a usable domain.
fn sites(answer: Value) -> Option<Vec<Value>> {
    let Value::Array(all) = answer else { return None };
    let good = |site: &Value| site[0].is_string() && web::safe_link(&home(&site[1])).is_some();
    Some(all.into_iter().filter(good).collect())
}

fn home(site: &Value) -> String {
    format!("https://{}", text(site, "domain"))
}

fn list(site: &Value, name: &str) -> String {
    kit::array(&site[name]).iter().map(kit::show).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}

fn facts(name: &str, site: &Value) -> Vec<Fact> {
    let link = |title, field| Fact::Link(title, "Open".into(), text(site, field).into());
    let contact = &site["contact"];
    let mut facts = vec![
        Fact::Label("Name", name.into()),
        Fact::Link("Address", text(site, "url").into(), text(site, "url").into()),
        link("Documentation", "documentation"),
        link("Recovery", "recovery"),
        Fact::Label("Second factors", list(site, "tfa")),
        Fact::Label("Keywords", list(site, "keywords")),
        Fact::Label("Regions", list(site, "regions")),
        Fact::Label("More domains", list(site, "additional-domains")),
        Fact::Label("Own software", list(site, "custom-software")),
        Fact::Label("Own hardware", list(site, "custom-hardware")),
    ];
    if contact.is_object() {
        let account = |title, field, base: &str| {
            let name = text(contact, field);
            // Without a name there is no page to link to.
            let url = if name.is_empty() { String::new() } else { format!("{base}{}", tezbar_extension_sdk::encode_component(name)) };
            Fact::Link(title, name.into(), url)
        };
        facts.extend([
            Fact::Line,
            Fact::Label("Contact by email", text(contact, "email").into()),
            account("Facebook", "facebook", "https://facebook.com/"),
            account("X", "twitter", "https://x.com/"),
            Fact::Link("Contact form", text(contact, "form").into(), text(contact, "form").into()),
            Fact::Label("Contact language", text(contact, "language").into()),
        ]);
    }
    facts
}

fn row(site: &Value, view: &mut View) -> Value {
    let (name, site) = (kit::show(&site[0]), &site[1]);
    let domain = text(site, "domain");
    let mut actions = vec![view.action("Open in Browser", "open", home(site))];
    if let Some(guide) = web::safe_link(text(site, "documentation")) {
        actions.push(view.action("Open Documentation", "open", guide));
    }
    let email = text(&site["contact"], "email");
    if !email.is_empty() {
        actions.push(kit::copy(view, "Copy Contact Email", &ui::clean_line(email, 300), "Copied the email address"));
    }
    actions.push(kit::refresh(view));
    let mut item = Row { id: domain, title: domain, icon: kit::favicon(domain), actions, ..Row::default() }.build();
    kit::aside(&mut item, &ui::escape_markdown(&ui::bounded(text(site, "notes"), 5000)), facts(&name, site));
    item
}

impl App for Directory {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": true, "category": "all"})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let reply = kit::read(|| web::Request::get("https://api.2fa.directory/v3/all.json").limit(8 * 1024 * 1024)).await?;
        screen["sites"] = sites(kit::judge(&reply, SERVICE)?).ok_or_else(|| kit::unreadable(SERVICE))?.into();
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        Some(view.dropdown("Category", text(screen, "category"), "category", CATEGORIES.into_iter()))
    }

    fn draw(&self, screen: &Value, _payload: &Value, view: &mut View) -> (String, Value) {
        let (query, category) = (text(screen, "query"), text(screen, "category"));
        let fits = |site: &&Value| {
            (category == "all" || kit::array(&site[1]["keywords"]).iter().any(|k| k == category))
                && (query.is_empty() || kit::matches(query, &format!("{} {} {}", text(&site[1], "domain"), kit::show(&site[0]), list(&site[1], "additional-domains"))))
        };
        let found: Vec<&Value> = kit::array(&screen["sites"]).iter().filter(fits).collect();
        let limit = kit::shown(screen, PAGE);
        let children = if found.is_empty() {
            let refresh = kit::refresh(view);
            vec![kit::nothing(screen, "No Websites", "No site of the directory matches this search.", &[refresh])]
        } else {
            let rows = found.iter().take(limit).map(|site| row(site, view)).collect();
            vec![ui::section(&format!("{} websites", found.len()), rows)]
        };
        let props = kit::also(kit::props(screen, "Search websites", found.len() > limit), "isShowingDetail", !found.is_empty());
        ("2FA Directory".into(), kit::collection(screen, children, props))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let chosen = text(&payload["formValues"], "value");
        if verb == "category" && CATEGORIES.iter().any(|(id, _)| *id == chosen) {
            screen["category"] = json!(chosen);
            screen["pages"] = json!(1);
        }
        Ok(After::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_domains_are_listed() {
        let answer = json!([["A", {"domain": "a.example"}], ["B", {"domain": "user@evil.example"}], ["C", {}], [1, {"domain": "c.example"}], "x"]);
        assert_eq!(sites(answer).unwrap(), [json!(["A", {"domain": "a.example"}])]);
        assert_eq!(sites(json!({})), None);
    }

    #[test]
    fn strange_details_do_not_stop_the_list() {
        for site in [json!(null), json!({"tfa": "x", "contact": 5}), json!({"contact": {"twitter": "a/../b", "form": "javascript:1"}})] {
            let mut item = json!({});
            kit::aside(&mut item, "", facts("Я", &site));
            assert!(!item.to_string().contains("javascript"), "{item}");
        }
    }
}
