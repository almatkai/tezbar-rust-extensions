//! Pagespeed: runs a report on page-speed.dev and keeps the last ten.
use crate::{
    api::Api,
    kit::{self, array, note, tag, text, After, App, Fault, Page, Row, View},
};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;
use url::{Host, Url};

const SITE: &str = "https://page-speed.dev";
const KEPT: usize = 10;
const SCORES: [(&str, &str); 4] =
    [("Performance", "performance"), ("Accessibility", "accessibility"), ("Best Practices", "bestPractices"), ("SEO", "seo")];

struct Pagespeed<'a> {
    command: &'a str,
}

/// The service tests the start page of a domain, so everything after the domain is left out.
fn domain(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let rest = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let url = Url::parse(&format!("https://{rest}")).ok().filter(|u| u.port().is_none() && u.username().is_empty())?;
    match url.host() {
        Some(Host::Domain(name)) => Some(name.trim_end_matches('.').to_owned()).filter(|n| n.contains('.')),
        _ => None,
    }
}

fn color(score: f64) -> &'static str {
    match score {
        s if s >= 90.0 => "green",
        s if s >= 50.0 => "yellow",
        _ => "red",
    }
}

async fn report(domain: &str) -> Result<Value, Fault> {
    let api = Api::new("page-speed.dev", SITE, "", vec![]).without_settings();
    let request = web::Request::get(format!("{SITE}/api/run/{domain}")).timeout(90);
    let reply = request.send().await.map_err(|error| api.unreachable(&error, false))?;
    if reply.status == 422 {
        return Err(Fault::titled("Not Tested", "page-speed.dev cannot test this domain. Check the spelling."));
    }
    let answer = api.answer(reply)?;
    if SCORES.iter().all(|(_, field)| answer[field].is_null()) {
        return Err(Fault::titled("No Report", "page-speed.dev sent no scores for this domain. Try again later."));
    }
    let mut report = json!({"id": domain, "at": Utc::now().to_rfc3339()});
    for (_, field) in SCORES {
        report[field] = answer[field].clone();
    }
    Ok(report)
}

async fn keep(ctx: &ExtensionContext, report: Value) -> Result<(), Fault> {
    let change = move |reports: &mut Vec<Value>| {
        reports.retain(|r| r["id"] != report["id"]);
        reports.insert(0, report);
        reports.truncate(KEPT);
    };
    kit::keep(ctx, "reports", change).await.map_err(|_| Fault::titled("Not Saved", "The report could not be saved on this computer."))
}

impl App for Pagespeed<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "pagespeed" {
            screen["rows"] = json!(kit::kept(ctx, "reports").await?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "form" {
            let fields = vec![
                kit::field("TextField", "domainField", "Domain", screen, json!(""), json!({"placeholder": "example.com"})),
                kit::describe("", "Tests the start page of the site. This can take up to a minute."),
            ];
            let submit = view.submit("Run Report", "run", Value::Null);
            return Page::new("Run Pagespeed Report", kit::form(fields, vec![submit]));
        }
        let form = json!({"kind": "form", "above": true});
        let window = kit::window(screen, array(&screen["rows"]), |r| text(r, "id").to_owned());
        let rows: Vec<Value> = window.rows.iter().map(|report| {
            let id = text(report, "id");
            let actions = vec![
                view.action("Open in Page-Speed.dev", "open", format!("{SITE}/{id}")),
                view.action("Open Website", "open", format!("https://{id}")),
                view.action("Run Again", "again", id),
                view.action("Run New Report", "push", form.clone()),
                kit::danger(view, "Remove Report", "remove", json!(id)),
            ];
            let score = |(title, field): &(&str, &str)| match report[*field].as_f64() {
                Some(score) => tag(format!("{title} {}", score.round()), color(score)),
                None => tag(format!("{title} –"), "secondaryText"),
            };
            let mut accessories: Vec<Value> = SCORES.iter().map(score).collect();
            accessories.push(note(kit::stamp(text(report, "at"))));
            Row { id, title: id, icon: kit::icon("globe", "blue"), accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() {
            let run = [view.action("Run New Report", "push", form)];
            vec![window.nothing("No Reports", "Run a report to see it here.", &run)]
        } else {
            vec![kit::section("Reports", window.total, rows)]
        };
        Page::new("Pagespeed Reports", window.list("Search reports", children, json!({})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "run" => {
                let Some(domain) = domain(text(&payload["formValues"], "domainField")) else {
                    return Err(kit::invalid(screen, payload, &[("domainField", "Enter a domain, for example example.com".into())]));
                };
                kit::typed(screen, payload);
                keep(ctx, report(&domain).await?).await?;
                screen["values"] = Value::Null;
                // Opened from the list of reports: go back to it. Otherwise open it.
                if screen["above"] == true {
                    return Ok(After::Done("Report ready".into(), domain));
                }
                Ok(After::Push(json!({"kind": "pagespeed"})))
            }
            "again" => {
                keep(ctx, report(&id).await?).await?;
                Ok(After::Changed("Report ready".into(), id))
            }
            "remove" => {
                if !kit::confirm(ctx, "Remove this report?", &format!("The saved report for {id} will be deleted."), "Remove").await? {
                    return Ok(After::Stay);
                }
                let gone = id.clone();
                kit::keep(ctx, "reports", move |reports| reports.retain(|r| r["id"] != gone.as_str())).await?;
                Ok(After::Changed("Report removed".into(), id))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Pagespeed { command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_domain_is_used() {
        assert_eq!(domain(" https://Example.com/a?b#c ").as_deref(), Some("example.com"));
        assert_eq!(domain("www.example.co.uk.").as_deref(), Some("www.example.co.uk"));
        assert_eq!(domain("пример.рф").as_deref(), Some("xn--e1afmkfd.xn--p1ai"));
        for bad in ["", "example", "10.0.0.1", "a.com:8080", "me@a.com", "a b.com", "🚀", "https://"] {
            assert_eq!(domain(bad), None, "{bad}");
        }
    }

    #[test]
    fn scores_have_three_colors() {
        assert_eq!([100.0, 90.0, 89.9, 50.0, 49.0, 0.0].map(color), ["green", "green", "yellow", "yellow", "red", "red"]);
    }
}
