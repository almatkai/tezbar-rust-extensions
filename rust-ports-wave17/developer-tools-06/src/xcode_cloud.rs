//! Xcode Cloud: the newest builds of a product, and a form that starts a build.
use crate::kit::{self, array, text, After, App, Fault, Page, View};
use crate::places;
use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use ring::{rand::SystemRandom, signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Reply, Request}};
use url::Url;

const HOST: &str = "https://api.appstoreconnect.apple.com/";
const STORE: &str = "choice";
/// Apple refuses tokens that live longer than 20 minutes.
const LIFE: i64 = 1199;
/// A repository can have an endless number of merged branches.
const MOST_BRANCHES: usize = 5000;

struct Xcode<'a> {
    settings: &'a Value,
    form: bool,
}

/// The private key inside the text of a `.p8` file.
fn private_key(pem: &str) -> Option<EcdsaKeyPair> {
    let body: String = pem.split("-----BEGIN PRIVATE KEY-----").nth(1)?.split("-----END PRIVATE KEY-----").next()?.split_whitespace().collect();
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &STANDARD.decode(body).ok()?, &SystemRandom::new()).ok()
}

fn sign(pem: &str, key: &str, issuer: &str, now: i64) -> Option<String> {
    let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let claims = json!({"iss": issuer, "iat": now, "exp": now.checked_add(LIFE)?, "aud": "appstoreconnect-v1"});
    let message = format!("{}.{}", part(json!({"alg": "ES256", "kid": key, "typ": "JWT"})), part(claims));
    let signature = private_key(pem)?.sign(&SystemRandom::new(), message.as_bytes()).ok()?;
    Some(format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

fn judge(reply: Reply) -> Result<Value, Fault> {
    if reply.ok() {
        return reply.json().map_err(|_| Fault::new("Unreadable Answer", "App Store Connect did not answer with data. Try again later."));
    }
    let error = reply.json().map(|body| body["errors"][0].clone()).unwrap_or_default();
    let said = ui::clean_line(Some(text(&error, "detail")).filter(|said| !said.is_empty()).unwrap_or(text(&error, "title")), 500);
    Err(match reply.status {
        401 => Fault::setup("Key Not Accepted", "App Store Connect did not accept the key. Check the Issuer ID, the Key ID and the key file in the settings. A wrong clock on this computer has the same effect."),
        403 => Fault::new("Not Allowed", format!("The role of this key does not allow it. {said}").trim_end()),
        404 => Fault::new("Not Found", format!("App Store Connect does not know this item any more. {said}").trim_end()),
        429 => Fault::new("Too Many Requests", "App Store Connect limits how often it can be asked. Try again in a while."),
        status @ 500..=599 => Fault::new("App Store Connect Has Problems", format!("It answered with HTTP {status}. Try again later.")),
        status => Fault::new("Request Refused", if said.is_empty() { format!("App Store Connect answered with HTTP {status}.") } else { said }),
    })
}

fn address(path: &str, query: &[(&str, &str)]) -> Result<String, Fault> {
    let mut url = Url::parse(HOST).map_err(|error| error.to_string())?;
    url.path_segments_mut().map_err(|()| "The address is not valid")?.pop_if_empty().push("v1").extend(path.split('/'));
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Ok(url.into())
}

/// The record that a relationship of `row` names, out of `included`.
fn related<'a>(answer: &'a Value, row: &Value, relation: &str) -> Option<&'a Value> {
    let wanted = &row["relationships"][relation]["data"];
    array(&answer["included"]).iter().find(|one| wanted["id"].is_string() && one["id"] == wanted["id"] && one["type"] == wanted["type"])
}

fn option(row: &Value, name: impl Into<String>) -> Option<Value> {
    Some(json!({"id": row["id"].as_str()?, "name": ui::clean_line(&name.into(), 300)}))
}

fn products(answer: &Value) -> Vec<Value> {
    let read = |product: &Value| {
        let (app, name) = (text(&related(answer, product, "app")?["attributes"], "name"), text(&product["attributes"], "name"));
        option(product, if app.is_empty() || name.is_empty() { "unknown".to_owned() } else { format!("{app} - {name}") })
    };
    array(&answer["data"]).iter().filter_map(read).collect()
}

fn builds(answer: &Value) -> Vec<Value> {
    let read = |build: &Value| {
        let (facts, workflow) = (&build["attributes"], related(answer, build, "workflow")?);
        Some(json!({
            "id": build["id"].as_str()?, "number": facts["number"].as_u64().unwrap_or(0),
            "title": ui::clean_line(text(&facts["sourceCommit"], "message"), 300),
            "progress": facts["executionProgress"], "status": facts["completionStatus"],
            "workflow": ui::clean_line(text(&workflow["attributes"], "name"), 200),
        }))
    };
    let mut all: Vec<Value> = array(&answer["data"]).iter().filter_map(read).collect();
    all.sort_by_key(|build| std::cmp::Reverse(build["number"].as_u64()));
    all
}

/// Glyph, colour and words for the state of a build.
fn state(build: &Value) -> (&'static str, &'static str, &'static str) {
    match (text(build, "progress"), text(build, "status")) {
        ("PENDING", _) => ("⊖", "secondaryText", "Pending"),
        ("RUNNING", _) => ("◔", "secondaryText", "Running"),
        ("COMPLETE", "SUCCEEDED") => ("✓", "green", "Succeeded"),
        ("COMPLETE", "FAILED") => ("✕", "red", "Failed"),
        ("COMPLETE", "ERRORED") => ("✕", "red", "Errored"),
        ("COMPLETE", "CANCELED") => ("○", "yellow", "Canceled"),
        ("COMPLETE", "SKIPPED") => ("○", "secondaryText", "Skipped"),
        _ => ("?", "secondaryText", "Unknown"),
    }
}

/// The id to use from a list: the wanted one while it exists, otherwise the first.
fn pick<'a>(options: &'a [Value], wanted: &[&str]) -> &'a str {
    let known = wanted.iter().find_map(|wanted| options.iter().find(|one| one["id"] == *wanted));
    known.or(options.first()).map(|one| text(one, "id")).unwrap_or_default()
}

fn named<'a>(options: &'a Value, id: &str) -> Option<&'a str> {
    array(options).iter().find(|one| one["id"] == id).map(|one| text(one, "name"))
}

impl Xcode<'_> {
    async fn token(&self) -> Result<String, Fault> {
        let [issuer, key, path] = ["issuerId", "keyId", "privateKey"].map(|name| text(self.settings, name).trim());
        if issuer.is_empty() || key.is_empty() || path.is_empty() {
            return Err(Fault::setup("Key Needed", "Enter the Issuer ID, the Key ID and the path of the .p8 file in the settings. You can create a key in App Store Connect under Users and Access, Integrations."));
        }
        let file = places::expand(path);
        let pem = tokio::fs::read(&file).await.map_err(|error| Fault::setup("Key File Not Readable", format!("{} could not be read: {error}", file.display())))?;
        sign(&String::from_utf8_lossy(&pem), key, issuer, chrono::Utc::now().timestamp())
            .ok_or_else(|| Fault::setup("Unusable Key", format!("{} is not a private key of App Store Connect. Choose the .p8 file that you downloaded there.", file.display())))
    }

    async fn get(&self, url: String) -> Result<Value, Fault> {
        judge(Request::get(url).bearer(&self.token().await?).limit(16 * 1024 * 1024).timeout(30).send().await.map_err(offline)?)
    }

    /// Reads the products and settles on one.
    async fn products(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let answer = self.get(address("ciProducts", &[("filter[productType]", "APP"), ("fields[ciProducts]", "app,createdDate,name"), ("fields[apps]", "name"), ("include", "app"), ("limit", "200")])?).await?;
        let all = products(&answer);
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        // The form of the original does not remember its product.
        let wanted = [text(screen, "product"), if self.form { "" } else { text(&saved, "product") }];
        let product = pick(&all, &wanted).to_owned();
        kit::set(screen, "product", product);
        kit::set(screen, "products", all);
        Ok(())
    }

    async fn builds(&self, screen: &mut Value) -> Result<(), Fault> {
        let fields = "cancelReason,completionStatus,createdDate,executionProgress,finishedDate,number,sourceBranchOrTag,sourceCommit,startReason,startedDate,workflow";
        let query = [("fields[ciBuildRuns]", fields), ("fields[ciWorkflows]", "name"), ("include", "workflow"), ("sort", "-number"), ("limit", "50")];
        let answer = self.get(address(&format!("ciProducts/{}/buildRuns", text(screen, "product")), &query)?).await?;
        kit::set(screen, "builds", builds(&answer));
        Ok(())
    }

    async fn workflows(&self, screen: &mut Value) -> Result<(), Fault> {
        let query = [("fields[scmRepositories]", "gitReferences,ownerName,repositoryName"), ("include", "repository"), ("limit", "200")];
        let answer = self.get(address(&format!("ciProducts/{}/workflows", text(screen, "product")), &query)?).await?;
        let all: Vec<Value> = array(&answer["data"])
            .iter()
            .filter_map(|workflow| {
                let mut found = option(workflow, workflow["attributes"]["name"].as_str().unwrap_or("unknown"))?;
                kit::set(&mut found, "repository", workflow["relationships"]["repository"]["data"]["id"].clone());
                Some(found)
            })
            .collect();
        let workflow = pick(&all, &[text(screen, "workflow")]).to_owned();
        kit::set(screen, "workflow", workflow);
        kit::set(screen, "workflows", all);
        Ok(())
    }

    /// The branches of the repository that the chosen workflow builds.
    async fn branches(&self, screen: &mut Value) -> Result<(), Fault> {
        let workflow = array(&screen["workflows"]).iter().find(|one| one["id"] == screen["workflow"]);
        let repository = workflow.map(|one| text(one, "repository")).unwrap_or_default().to_owned();
        if repository == text(screen, "repository") && !repository.is_empty() && screen["branches"].is_array() {
            return Ok(());
        }
        let (mut all, mut cut) = (vec![], false);
        let query = [("fields[scmGitReferences]", "canonicalName,isDeleted,kind,name"), ("limit", "200")];
        let mut next = if repository.is_empty() { String::new() } else { address(&format!("scmRepositories/{repository}/gitReferences"), &query)? };
        while !next.is_empty() {
            if all.len() >= MOST_BRANCHES {
                cut = true;
                break;
            }
            let answer = self.get(next.clone()).await?;
            let page = array(&answer["data"]).iter().filter(|one| one["attributes"]["kind"] == "BRANCH" && one["attributes"]["isDeleted"] != true);
            all.extend(page.filter_map(|one| option(one, one["attributes"]["name"].as_str().unwrap_or("unknown"))));
            // The key must not go to another host.
            let after = text(&answer["links"], "next");
            next = if after.starts_with(HOST) && after != next { after.to_owned() } else { String::new() };
        }
        let round = screen["round"].as_u64().unwrap_or(0).wrapping_add(1);
        kit::set(screen, "round", round);
        kit::set(screen, "repository", repository);
        kit::set(screen, "branches", all);
        kit::set(screen, "cut", cut);
        Ok(())
    }

    fn draw_builds(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query");
        let products = array(&screen["products"]);
        let mut rows: Vec<Value> = vec![];
        for build in array(&screen["builds"]) {
            let title = format!("#{}: {}", build["number"], text(build, "title"));
            let ((glyph, tint, words), workflow) = (state(build), text(build, "workflow"));
            if kit::matches(query, &title) {
                let ids = vec![kit::refresh(view), view.action("Copy Title", "copy", title.as_str())];
                rows.push(kit::row(text(build, "id"), &title, kit::icon(glyph, tint), vec![kit::note(workflow), kit::tag(words)], ids));
            }
        }
        if rows.is_empty() {
            let ids = [kit::refresh(view)];
            let (title, message) = if products.is_empty() { ("No Products", "None of your apps uses Xcode Cloud yet.") } else { ("No Builds", "This product has no build yet.") };
            rows.push(kit::nothing(screen, title, message, &ids));
        }
        let mut root = kit::list(screen, "Search builds…", false, rows);
        if !products.is_empty() {
            let names = products.iter().map(|one| (text(one, "id"), text(one, "name")));
            let dropdown = view.dropdown("Select Product", text(screen, "product"), "product", names);
            kit::prop(&mut root, "searchBarAccessory", dropdown);
        }
        Page::new(named(&screen["products"], text(screen, "product")).unwrap_or("Xcode Cloud Builds"), root)
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        if array(&screen["products"]).is_empty() {
            let ids = vec![kit::refresh(view)];
            return Page::new("Start Build", kit::detail("# No Products\n\nNone of your apps uses Xcode Cloud yet.", ids));
        }
        let mut fields = vec![field("product", "Product", &screen["products"], text(screen, "product"), Some(view.callback("product", Value::Null)))];
        let missing = match [&screen["workflows"], &screen["branches"]].map(|list| !array(list).is_empty()) {
            [false, _] => Some("This product has no workflow. Create one in Xcode."),
            [true, false] => Some("The repository of this workflow has no branch that Xcode Cloud knows."),
            _ => None,
        };
        if !array(&screen["workflows"]).is_empty() {
            fields.push(field("workflow", "Workflow", &screen["workflows"], text(screen, "workflow"), Some(view.callback("workflow", Value::Null))));
        }
        let mut ids = vec![];
        match missing {
            Some(message) => fields.push(ui::node("Form.Description", json!({"title": "", "text": message}), vec![])),
            None => {
                fields.push(field(&branch_field(screen), "Branch", &screen["branches"], pick(array(&screen["branches"]), &[]), None));
                if screen["cut"] == true {
                    let message = format!("Only the first {MOST_BRANCHES} branches are listed.");
                    fields.push(ui::node("Form.Description", json!({"title": "", "text": message}), vec![]));
                }
                ids.push(view.submit("Start Build", "start", Value::Null));
            }
        }
        ids.push(kit::refresh(view));
        Page::new("Start Build", ui::node("Form", json!({"actionIds": ids}), fields))
    }

    async fn start(&self, ctx: &ExtensionContext, payload: &Value, screen: &Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let chosen = |list: &str, field: &str| {
            let id = text(values, field);
            named(&screen[list], id).map(|name| (id, name)).ok_or_else(|| Fault::new("Nothing Started", "The form has changed. Choose again."))
        };
        let (product, workflow, branch) = (chosen("products", "product")?, chosen("workflows", "workflow")?, chosen("branches", &branch_field(screen))?);
        if product.0 != text(screen, "product") || workflow.0 != text(screen, "workflow") {
            return Err(Fault::new("Nothing Started", "The form has changed. Choose again."));
        }
        let question = format!("Product: {}\nWorkflow: {}\nBranch: {}\n\nThe build uses compute hours of your Xcode Cloud plan.", product.1, workflow.1, branch.1);
        if !kit::confirm(ctx, "Start a build in Xcode Cloud?", &question, "Start Build").await? {
            return Ok(After::Stay);
        }
        let body = json!({"data": {"type": "ciBuildRuns", "relationships": {
            "workflow": {"data": {"type": "ciWorkflows", "id": workflow.0}},
            "sourceBranchOrTag": {"data": {"type": "scmGitReferences", "id": branch.0}},
        }}});
        let request = Request::post(address("ciBuildRuns", &[])?, body).bearer(&self.token().await?).timeout(30);
        let reply = request.send().await.map_err(|why| Fault::new("Build May Not Have Started", format!("{why} Look at the builds before you try again.")))?;
        let answer = judge(reply)?;
        let number = answer["data"]["attributes"]["number"].as_u64().map(|number| format!(" #{number}")).unwrap_or_default();
        Ok(After::Said(format!("Build{number} started")))
    }
}

fn offline(why: String) -> Fault {
    Fault::new("App Store Connect Not Reachable", why)
}

/// The app keeps what was chosen in a field as long as its id stays, so new options need a new id.
fn branch_field(screen: &Value) -> String {
    format!("branch-{}", screen["round"].as_u64().unwrap_or(0))
}

fn field(id: &str, title: &str, options: &Value, value: &str, changed: Option<String>) -> Value {
    let items = array(options).iter().map(|one| ui::node("Form.Dropdown.Item", json!({"value": one["id"], "title": one["name"]}), vec![])).collect();
    let mut node = ui::node("Form.Dropdown", json!({"id": id, "title": title}), items);
    match changed {
        Some(action) => {
            kit::prop(&mut node, "value", value);
            kit::prop(&mut node, "actionId", action);
        }
        None => kit::prop(&mut node, "defaultValue", value),
    }
    node
}

impl App for Xcode<'_> {
    fn home(&self) -> Value {
        json!({"kind": if self.form { "form" } else { "builds" }, "search": !self.form})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let picked = screen["picked"].take();
        if picked.is_null() {
            kit::set(screen, "branches", Value::Null);
            self.products(ctx, screen).await?;
        }
        if text(screen, "product").is_empty() {
            return Ok(());
        }
        if !self.form {
            return self.builds(screen).await;
        }
        if picked != "workflow" {
            self.workflows(screen).await?;
        }
        self.branches(screen).await
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if self.form { self.draw_form(screen, view) } else { self.draw_builds(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "product" | "workflow" => {
                let value = text(&payload["formValues"], "value").to_owned();
                let list = if verb == "product" { "products" } else { "workflows" };
                if value == text(screen, verb) || named(&screen[list], &value).is_none() {
                    return Ok(After::Redraw);
                }
                if !self.form {
                    kit::remember(ctx, STORE, "product".into(), json!(value)).await?;
                }
                kit::set(screen, verb, value);
                kit::set(screen, "picked", verb);
                Ok(After::Reload)
            }
            "start" => self.start(ctx, payload, screen).await,
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Xcode { settings: &payload["preferences"], form: command == "start-build.command" };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{KeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};

    #[test]
    fn tokens_are_signed_with_the_key() {
        // A key made for this test and forgotten after it.
        let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(document.as_ref()));
        let token = sign(&pem, "KEY123", "iss-1", 1000).unwrap();
        let parts: Vec<&str> = token.split('.').collect();
        let read = |part: &str| serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap();
        assert_eq!(read(parts[0]), json!({"alg": "ES256", "kid": "KEY123", "typ": "JWT"}));
        assert_eq!(read(parts[1]), json!({"iss": "iss-1", "iat": 1000, "exp": 2199, "aud": "appstoreconnect-v1"}));
        let public = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, private_key(&pem).unwrap().public_key().as_ref().to_vec());
        public.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).unwrap();
        for bad in ["", "ключ", "-----BEGIN PRIVATE KEY-----\n!!\n-----END PRIVATE KEY-----", "-----BEGIN PRIVATE KEY-----\nAAAA"] {
            assert!(sign(bad, "K", "I", 1).is_none(), "{bad}");
        }
    }

    #[test]
    fn answers_become_rows() {
        let answer = json!({
            "data": [
                {"id": "1", "attributes": {"number": 7, "sourceCommit": {"message": "Привет\nдальше"}, "executionProgress": "COMPLETE", "completionStatus": "FAILED"}, "relationships": {"workflow": {"data": {"type": "ciWorkflows", "id": "w"}}}},
                {"id": "2", "attributes": {"number": 9}, "relationships": {"workflow": {"data": {"type": "ciWorkflows", "id": "w"}}}},
                {"id": "3", "attributes": {"number": 8}}, 5],
            "included": [{"type": "ciWorkflows", "id": "w", "attributes": {"name": "CI"}}]});
        let found = builds(&answer);
        assert_eq!(found.iter().map(|one| text(one, "id")).collect::<Vec<_>>(), ["2", "1"]);
        assert_eq!((text(&found[1], "title"), state(&found[1]).2, state(&found[0]).2), ("Привет дальше", "Failed", "Unknown"));
        let answer = json!({
            "data": [
                {"id": "a", "attributes": {"name": "Default"}, "relationships": {"app": {"data": {"type": "apps", "id": "1"}}}},
                {"id": "b", "attributes": {}, "relationships": {"app": {"data": {"type": "apps", "id": "1"}}}}, {"id": "c"}],
            "included": [{"type": "apps", "id": "1", "attributes": {"name": "Магазин"}}]});
        assert_eq!(products(&answer), [json!({"id": "a", "name": "Магазин - Default"}), json!({"id": "b", "name": "unknown"})]);
        assert!(products(&json!([])).is_empty() && builds(&Value::Null).is_empty());
    }

    #[test]
    fn refusals_say_what_to_do() {
        let fault = |status, body: Value| judge(Reply { status, headers: Default::default(), body: body.to_string().into_bytes() }).unwrap_err();
        assert!(fault(401, json!({})).settings);
        assert_eq!(fault(409, json!({"errors": [{"title": "T", "detail": "The workflow is disabled."}]})).message, "The workflow is disabled.");
        assert!(fault(500, json!([])).message.contains("HTTP 500") && fault(422, json!("x")).message.contains("422"));
    }

    #[test]
    fn addresses_are_escaped() {
        assert_eq!(address("ciProducts/a?b/workflows", &[("limit", "1")]).unwrap(), "https://api.appstoreconnect.apple.com/v1/ciProducts/a%3Fb/workflows?limit=1");
        assert_eq!(pick(&[json!({"id": "a"}), json!({"id": "b"})], &["x", "b"]), "b");
        assert_eq!(pick(&[], &["x"]), "");
    }
}
