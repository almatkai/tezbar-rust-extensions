//! Helm Chart: finds charts on Artifact Hub and opens their pages.
use crate::kit::{self, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};

const HUB: &str = "https://artifacthub.io";

struct Charts;

/// What a row needs. Entries without a name or repository have no page.
fn slim(package: &Value) -> Option<Value> {
    let repository = &package["repository"];
    let (name, home) = (kit::line(&package["normalized_name"]), kit::line(&repository["name"]));
    let name = if name.is_empty() { kit::line(&package["name"]) } else { name };
    if name.is_empty() || home.is_empty() {
        return None;
    }
    let owner = [&repository["organization_name"], &repository["user_alias"]].map(kit::line).into_iter().find(|owner| !owner.is_empty()).unwrap_or_default();
    let logo = package["logo_image_id"].as_str().filter(|id| kit::plain_name(id)).map(|id| format!("{HUB}/image/{id}@1x")).unwrap_or_default();
    Some(json!({
        "title": kit::line(&package["name"]), "about": kit::line(&package["description"]), "owner": owner, "logo": logo,
        "url": format!("{HUB}/packages/helm/{}/{}", encode_component(&home), encode_component(&name)),
    }))
}

impl App for Charts {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"search": "remote", "query": ""})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let query = encode_component(kit::text(screen, "query"));
        // Kind 0 is Helm. The hub also has operators and policies, which have other addresses.
        let url = format!("{HUB}/api/v1/packages/search?ts_query_web={query}&kind=0&facets=false&sort=relevance&limit=10&offset=0");
        let answer = kit::fetch(&url, "Artifact Hub").await?;
        let packages = answer["packages"].as_array().ok_or_else(|| kit::unreadable("Artifact Hub"))?;
        screen["rows"] = packages.iter().take(60).filter_map(slim).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let rows = kit::array(&screen["rows"]);
        let query = kit::text(screen, "query");
        let everything = format!("{HUB}/packages/search?ts_query_web={}&kind=0&sort=relevance&page=1", encode_component(query));
        let mut items: Vec<Value> = rows
            .iter()
            .enumerate()
            .map(|(at, chart)| {
                let url = kit::text(chart, "url");
                let actions = vec![kit::open(view, "Open in Browser", url), kit::copy(view, "Copy URL", url, "URL copied")];
                Row {
                    id: &at.to_string(),
                    title: kit::text(chart, "title"),
                    subtitle: kit::text(chart, "about"),
                    icon: kit::picture_or(kit::text(chart, "logo"), kit::icon("⎈", "#3b82f6")),
                    extras: vec![kit::text(chart, "owner").into()],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let more = kit::open(view, "Open in Browser", &everything);
        let refresh = kit::refresh(view);
        if items.is_empty() {
            let page = kit::nothing("No Charts Found", "Artifact Hub knows no Helm chart for this text.", &[refresh, more]);
            return ("Helm Chart".into(), kit::list(vec![page], kit::props(screen, "Search Helm charts", false)));
        }
        items.push(Row { id: "more", title: "Show More on Artifact Hub", icon: kit::icon("globe", "#3b82f6"), actions: vec![more, refresh], ..Row::default() }.build());
        let results = tezbar_port_kit::ui::section("Results", items);
        ("Helm Chart".into(), kit::list(vec![results], kit::props(screen, "Search Helm charts", false)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Charts, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chart_leads_to_its_page() {
        let chart = slim(&json!({"name": "Redis 🚀", "normalized_name": "redis", "repository": {"name": "bit nami", "user_alias": "me"}, "logo_image_id": "../x"})).unwrap();
        assert_eq!(chart["url"], "https://artifacthub.io/packages/helm/bit%20nami/redis");
        assert_eq!((&chart["owner"], &chart["logo"]), (&json!("me"), &json!("")));
        for bad in [json!(null), json!([]), json!({"name": 5}), json!({"name": "a", "repository": []})] {
            assert!(slim(&bad).is_none(), "{bad}");
        }
    }
}
