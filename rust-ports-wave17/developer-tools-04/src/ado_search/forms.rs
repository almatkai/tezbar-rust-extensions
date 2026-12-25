//! The forms: settings of the lists, a new work item, a branch, a comment and worked hours.
//!
//! Tezbar keeps what was typed while the same form is drawn again. Fields that depend on the
//! project get a new id when it changes, so a value of the old project cannot stay behind.
use super::{api::{self, distinct, relation, segment, set, Azure}, html, items::{self, COMMENTS, STORE}};
use crate::kit::{self, array, field, given, next_round, number, slot, text, After, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const NO_COMMIT: &str = "0000000000000000000000000000000000000000";
const FILE_LIMIT: u64 = 60 * 1024 * 1024;
const ANY: &str = "*";

fn options(names: &[String]) -> Vec<Value> {
    names.iter().map(|name| json!([name, name])).collect()
}

/// The types of a project and all their states.
async fn kinds(azure: &Azure, project: &str) -> Result<(Vec<String>, Vec<String>), Fault> {
    let types = azure.types(project).await?;
    let answers = kit::fan_out(types.clone(), 6, |kind| {
        let (azure, project) = (azure.clone(), project.to_owned());
        async move { azure.states(&project, &kind).await }
    })
    .await;
    let mut states = vec![];
    for answer in answers {
        states.extend(answer?);
    }
    Ok((types, distinct(&states, "name")))
}

// --- settings of "My Work Items" --------------------------------------------------------------

pub async fn load_items_settings(azure: &Azure, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    if screen["saved"].is_null() {
        screen["saved"] = match kit::recall(ctx, STORE).await["items"].take() {
            Value::Null => json!({}),
            saved => saved,
        };
        screen["project"] = json!(items::chosen_project(azure, &screen["saved"]));
        screen["projects"] = json!(azure.projects().await?);
        screen["repos"] = json!(azure.repos().await?);
    }
    let project = text(screen, "project").to_owned();
    let (types, states) = if project.is_empty() { (vec![], vec![]) } else { kinds(azure, &project).await? };
    (screen["types"], screen["states"]) = (json!(types), json!(states));
    Ok(())
}

pub fn draw_items_settings(screen: &Value, view: &mut View) -> Page {
    let saved = &screen["saved"];
    let project = text(screen, "project");
    let mut projects = vec![json!([ANY, "All Projects"])];
    let mut names = kit::strings(&screen["projects"]);
    if !project.is_empty() && !names.iter().any(|name| name == project) {
        names.insert(0, project.to_owned());
    }
    projects.extend(options(&names));
    let pick = view.callback("settings-project", Value::Null);
    let shown = if project.is_empty() { ANY } else { project };
    let mut fields = vec![
        field("Dropdown", "project", "Project", screen, json!(shown), json!({"value": shown, "actionId": pick, "options": projects})),
        field("Checkbox", "mine", "Assigned To", screen, json!(saved["everyone"] != true), json!({"label": "Only work items assigned to me"})),
    ];
    if project.is_empty() {
        fields.push(kit::describe("States and Types", "Choose one project to pick its states and types. In all projects the list holds your open work items."));
    } else {
        // Choices of another project mean nothing here.
        let known = |key: &str| -> Vec<String> { kit::strings(&saved[key]).into_iter().filter(|name| array(&screen[key]).iter().any(|one| one == name)).collect() };
        for (key, title, info) in [("states", "States", "Without a choice: everything except Closed, Removed and Done."), ("types", "Types", "Without a choice: all types.")] {
            fields.push(field("TagPicker", &slot(screen, key), title, screen, json!(known(key)), json!({"info": info, "options": options(&kit::strings(&screen[key]))})));
        }
    }
    fields.push(field("TextField", "order", "Order of States", screen, json!(text(saved, "order")), json!({"placeholder": "Active, New, Resolved", "info": "The list shows these states first."})));
    let repos: Vec<String> = array(&screen["repos"]).iter().filter(|repo| project.is_empty() || text(repo, "project") == project).map(|repo| text(repo, "name").to_owned()).collect();
    let mut choices = vec![json!([ANY, "No Default"])];
    choices.extend(options(&repos));
    let repo = if repos.iter().any(|name| name == text(saved, "repo")) { text(saved, "repo") } else { ANY };
    fields.push(field("Dropdown", &slot(screen, "repo"), "Repository for Branches", screen, json!(repo), json!({"options": choices})));
    fields.push(field("TextField", "base", "Base Branch", screen, json!(text(saved, "base")), json!({"placeholder": "Default branch of the repository"})));
    let ids = vec![view.submit("Save Settings", "save-items-settings", Value::Null)];
    Page::new("Settings of My Work Items", kit::form(fields, ids))
}

async fn save_items_settings(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let project = match given(payload, "project") { ANY => "", name => name }.to_owned();
    let everyone = payload["formValues"]["mine"] == false;
    let (states, types) = (kit::chosen(payload, &slot(screen, "states")), kit::chosen(payload, &slot(screen, "types")));
    if everyone && (project.is_empty() || states.is_empty() || types.is_empty()) {
        let message = "To see the work items of everybody, choose one project, its states and its types".to_owned();
        return Err(kit::invalid(screen, payload, &[("mine", message)]));
    }
    let repo = match given(payload, &slot(screen, "repo")) { ANY => "", name => name }.to_owned();
    let settings = json!({"project": project, "everyone": everyone, "states": states, "types": types, "order": given(payload, "order"), "repo": repo, "base": given(payload, "base")});
    kit::remember(ctx, STORE, "items", settings).await?;
    kit::done("Saved the Settings", "")
}

// --- settings of "Sprint Work Items" -------------------------------------------------------------

pub async fn load_sprint_settings(azure: &Azure, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    screen["saved"] = kit::recall(ctx, STORE).await["sprint"].take();
    screen["states"] = json!(kinds(azure, &azure.project).await?.1);
    Ok(())
}

pub fn draw_sprint_settings(screen: &Value, view: &mut View) -> Page {
    let saved = &screen["saved"];
    let states = kit::strings(&screen["states"]);
    let chosen: Vec<String> = kit::strings(&saved["states"]).into_iter().filter(|name| states.contains(name)).collect();
    let fields = vec![
        field("Dropdown", "group", "Group By", screen, json!(if saved["group"] == "state" { "state" } else { "story" }), json!({"options": [["story", "Story"], ["state", "State"]]})),
        field("Dropdown", "whose", "Show", screen, json!(if saved["everyone"] == true { "team" } else { "me" }), json!({"options": [["me", "My Work Items"], ["team", "Work Items of the Team"]]})),
        field("Dropdown", "mode", "States", screen, json!(if saved["hide"] == true { "hide" } else { "only" }), json!({"options": [["only", "Show Only the Chosen States"], ["hide", "Hide the Chosen States"]]})),
        field("TagPicker", "states", "Chosen States", screen, json!(chosen), json!({"info": "Without a choice every state except Removed is shown.", "options": options(&states)})),
    ];
    let ids = vec![view.submit("Save Settings", "save-sprint-settings", Value::Null)];
    Page::new("Settings of the Sprint", kit::form(fields, ids))
}

async fn save_sprint_settings(ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
    let is = |id: &str, value: &str| given(payload, id) == value;
    let mut settings = json!({"group": if is("group", "state") { "state" } else { "story" }, "everyone": is("whose", "team"), "hide": is("mode", "hide"), "states": kit::chosen(payload, "states")});
    kit::change(ctx, STORE, move |saved| {
        settings["id"] = saved["sprint"]["id"].clone();
        saved["sprint"] = settings;
        Ok(())
    })
    .await?;
    kit::done("Saved the Settings", "")
}

// --- a new work item --------------------------------------------------------------------------------

/// Every area of a project with its full path.
fn areas(node: &Value, above: &str, found: &mut Vec<String>) {
    let name = text(node, "name");
    if name.is_empty() || found.len() >= 2000 {
        return;
    }
    let path = if above.is_empty() { name.to_owned() } else { format!("{above}\\{name}") };
    found.push(path.clone());
    for child in array(&node["children"]) {
        areas(child, &path, found);
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

pub async fn load_create(azure: &Azure, prefs: &Value, screen: &mut Value) -> Result<(), Fault> {
    let parent = screen["parent"].clone();
    let fixed = if parent.is_object() { text(&parent, "project").to_owned() } else { text(prefs, "defaultProject").trim().to_owned() };
    if fixed.is_empty() && screen["projects"].is_null() {
        screen["projects"] = json!(azure.projects().await?);
    }
    let projects = kit::strings(&screen["projects"]);
    let picked = text(screen, "picked_project");
    let project = if !fixed.is_empty() {
        fixed.clone()
    } else if !picked.is_empty() {
        picked.to_owned()
    } else {
        projects.iter().find(|name| same(name, &azure.project)).or(projects.first()).cloned().unwrap_or(azure.project.clone())
    };
    let types = azure.types(&project).await?;
    let known = |wanted: &str| types.iter().find(|name| !wanted.is_empty() && same(name, wanted)).cloned();
    // A child of a story is a task even if new items usually are something else.
    let fixed_type = if parent.is_object() { None } else { known(text(prefs, "defaultType").trim()) };
    let usual = ["Task", "Issue", "User Story"];
    let usual = if parent.is_object() { usual } else { ["Issue", "Task", "User Story"] };
    let kind = fixed_type.clone().or_else(|| known(text(screen, "picked_type"))).or_else(|| usual.iter().find_map(|name| known(name))).or_else(|| types.first().cloned());
    let Some(kind) = kind else {
        return Err(Fault::titled("No Work Item Types", format!("The project {project} has no work item types you may use.")));
    };
    let here = same(&project, &azure.project);
    let tree_path = format!("/{}/_apis/wit/classificationnodes/Areas", segment(&project));
    let wiql = "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project AND [System.WorkItemType] IN ('User Story', 'Product Backlog Item', 'Requirement', 'Issue', 'Feature', 'Epic') AND [System.State] NOT IN ('Closed', 'Removed', 'Done') ORDER BY [System.ChangedDate] DESC";
    let (fields, tree, sprints, stories) = tokio::join!(
        azure.type_fields(&project, &kind),
        azure.get(&tree_path, &[("$depth", "10")]),
        async { if here { azure.sprints().await } else { Ok(vec![]) } },
        async {
            if parent.is_object() {
                return Ok(vec![]);
            }
            let (ids, _) = azure.query(&project, wiql, 80).await?;
            azure.items(&ids).await
        },
    );
    let (fields, mut found) = (fields?, vec![]);
    areas(&tree?, "", &mut found);
    let sprints = sprints.unwrap_or_default();
    let current = sprints.iter().find(|sprint| sprint["when"] == "current").cloned();
    let open: Vec<Value> = sprints.into_iter().filter(|sprint| sprint["when"] != "past").collect();
    let estimate = if !azure.estimate.is_empty() && fields.contains(&azure.estimate) {
        azure.estimate.clone()
    } else if fields.contains(api::ESTIMATE) {
        api::ESTIMATE.to_owned()
    } else {
        String::new()
    };
    let area = found.iter().find(|path| same(path, text(prefs, "defaultArea").trim())).cloned();
    screen["form"] = json!({
        "project": project, "project_fixed": !fixed.is_empty(), "type": kind, "type_fixed": fixed_type.is_some(), "types": types,
        "areas": found, "area": area, "sprints": open, "current": current, "here": here, "estimate": estimate, "left": fields.contains(api::LEFT),
        "stories": stories.unwrap_or_default().iter().map(|item| json!([item["id"], format!("#{} {}", text(item, "id"), text(item, "title"))])).collect::<Vec<_>>(),
        "sprint_rule": text(prefs, "defaultSprint"), "person_rule": text(prefs, "defaultAssignee"), "branch_rule": text(prefs, "defaultCreateBranch"),
    });
    Ok(())
}

pub fn draw_create(screen: &Value, view: &mut View) -> Page {
    let form = &screen["form"];
    let parent = &screen["parent"];
    let (project, kind) = (text(form, "project"), text(form, "type"));
    let mut fixed = vec![];
    let mut fields = vec![];
    if form["project_fixed"] == true {
        fixed.push(format!("Project: {project}"));
    } else {
        let pick = view.callback("create-project", Value::Null);
        fields.push(field("Dropdown", "project", "Project", screen, json!(project), json!({"value": project, "actionId": pick, "options": options(&kit::strings(&screen["projects"]))})));
    }
    if form["type_fixed"] == true {
        fixed.push(format!("Type: {kind}"));
    } else {
        let pick = view.callback("create-type", Value::Null);
        fields.push(field("Dropdown", &slot(screen, "type"), "Type", screen, json!(kind), json!({"value": kind, "actionId": pick, "options": options(&kit::strings(&form["types"]))})));
    }
    fields.push(field("TextField", "title", "Title", screen, json!(""), json!({"required": true, "placeholder": "What has to be done"})));
    fields.push(field("TextArea", "description", "Description", screen, json!(""), json!({})));
    if let Some(area) = form["area"].as_str() {
        fixed.push(format!("Area: {area}"));
    } else {
        let areas = kit::strings(&form["areas"]);
        let root = areas.first().cloned().unwrap_or_default();
        fields.push(if areas.len() <= 100 {
            field("Dropdown", &slot(screen, "area"), "Area", screen, json!(root), json!({"options": options(&areas)}))
        } else {
            field("TextField", &slot(screen, "area"), "Area", screen, json!(root), json!({"info": "The full path of the area, as Azure DevOps shows it."}))
        });
    }
    match text(form, "person_rule") {
        "me" => fixed.push("Assigned to me".into()),
        "unassigned" => fixed.push("Assigned to nobody".into()),
        _ => fields.push(field("Dropdown", "person", "Assigned To", screen, json!("me"), json!({"options": [["me", "Me"], ["", "Nobody"]]}))),
    }
    if form["here"] == true {
        match (text(form, "sprint_rule"), &form["current"]) {
            ("current", current) if current.is_object() => fixed.push(format!("Sprint: {}", text(current, "name"))),
            ("none", _) => {}
            _ => {
                let mut choices = vec![json!(["", "No Sprint"])];
                choices.extend(array(&form["sprints"]).iter().take(100).map(|sprint| json!([sprint["path"], if sprint["when"] == "current" { format!("{} (current)", text(sprint, "name")) } else { text(sprint, "name").to_owned() }])));
                fields.push(field("Dropdown", &slot(screen, "sprint"), "Sprint", screen, json!(""), json!({"options": choices})));
            }
        }
    }
    if parent.is_object() {
        fixed.push(format!("Parent: #{} {}", text(parent, "id"), text(parent, "title")));
    } else {
        let mut choices = vec![json!(["", "No Parent"])];
        choices.extend(array(&form["stories"]).iter().cloned());
        fields.push(field("Dropdown", &slot(screen, "parent"), "Parent", screen, json!(""), json!({"options": choices})));
        fields.push(field("TextField", "parent_number", "Other Parent", screen, json!(""), json!({"placeholder": "Number of a work item", "info": "For a parent that is not in the list above."})));
    }
    if !text(form, "estimate").is_empty() {
        fields.push(field("TextField", "estimate", "Estimate in Hours", screen, json!(""), json!({"placeholder": "4.5"})));
    }
    fields.push(field("FilePicker", "file", "Attachment", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false})));
    match text(form, "branch_rule") {
        "always" => fixed.push("A branch is created next".into()),
        "never" => {}
        _ => fields.push(field("Checkbox", "branch", "Branch", screen, json!(false), json!({"label": "Create a branch next"}))),
    }
    if !fixed.is_empty() {
        fields.insert(0, kit::describe("Already Set", &fixed.join("\n")));
    }
    let ids = vec![view.submit("Create Work Item", "save-item", Value::Null)];
    Page::new("New Work Item", kit::form(fields, ids))
}

/// Hours as people type them: `1,5` or `1.5`.
pub fn decimal(raw: &str) -> Option<f64> {
    let digits = raw.trim().replace(',', ".");
    if !digits.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    digits.parse::<f64>().ok().filter(|n| *n <= 10_000.0).map(|n| (n * 100.0).round() / 100.0)
}

async fn upload(azure: &Azure, project: &str, path: &str) -> Result<Value, String> {
    let file = std::path::Path::new(path);
    let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).ok_or("Choose a file")?;
    let about = tokio::fs::metadata(file).await.map_err(|_| "This file cannot be read")?;
    if !about.is_file() || about.len() > FILE_LIMIT {
        return Err("Choose a file of at most 60 MB".into());
    }
    let bytes = tokio::fs::read(file).await.map_err(|_| "This file cannot be read")?;
    let answer = azure
        .post(&format!("/{}/_apis/wit/attachments", segment(project)), &[("fileName", &name)], Body::Bytes(bytes, "application/octet-stream".into()))
        .await
        .map_err(|fault| format!("The file was not uploaded: {}", fault.message))?;
    match text(&answer, "url") {
        "" => Err("Azure DevOps did not say where it put the file".into()),
        url => Ok(relation("AttachedFile", url, json!({"name": name}))),
    }
}

async fn save_item(azure: &Azure, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let form = screen["form"].clone();
    let (project, kind) = (text(&form, "project"), text(&form, "type"));
    let title = ui::clean_line(given(payload, "title"), 1000);
    let mut errors = vec![];
    if title.is_empty() || title.chars().count() > 255 {
        errors.push(("title", "Enter a title of at most 255 characters".to_owned()));
    }
    let mut changes = vec![set("System.Title", title.as_str())];
    let description = given(payload, "description");
    if !description.is_empty() {
        changes.push(set("System.Description", html::from_text(description)));
    }
    let area = form["area"].as_str().unwrap_or(given(payload, &slot(screen, "area")));
    if !area.is_empty() {
        changes.push(set("System.AreaPath", area));
    }
    let person = match text(&form, "person_rule") {
        rule @ ("me" | "unassigned") => rule,
        _ => given(payload, "person"),
    };
    if person == "me" && !azure.email.is_empty() {
        changes.push(set("System.AssignedTo", azure.email.as_str()));
    }
    if form["here"] == true {
        let sprint = match text(&form, "sprint_rule") {
            "none" => "",
            "current" if form["current"].is_object() => text(&form["current"], "path"),
            _ => given(payload, &slot(screen, "sprint")),
        };
        if !sprint.is_empty() {
            changes.push(set("System.IterationPath", sprint));
        }
    }
    let typed = given(payload, "parent_number").trim_start_matches('#');
    let parent = match (text(&screen["parent"], "id"), typed) {
        ("", "") => given(payload, &slot(screen, "parent")).to_owned(),
        ("", typed) => typed.to_owned(),
        (fixed, _) => fixed.to_owned(),
    };
    if !parent.is_empty() {
        if parent.parse::<u32>().is_err() {
            errors.push(("parent_number", "Enter the number of a work item".into()));
        }
        changes.push(relation("System.LinkTypes.Hierarchy-Reverse", &azure.page(&format!("/_apis/wit/workItems/{parent}")), json!({})));
    }
    let estimate = given(payload, "estimate");
    if !estimate.is_empty() {
        match decimal(estimate) {
            Some(hours) => {
                changes.push(set(text(&form, "estimate"), hours));
                // Azure DevOps counts the work left separately. A custom field stands alone.
                if text(&form, "estimate") == api::ESTIMATE && form["left"] == true {
                    changes.push(set(api::LEFT, hours));
                }
            }
            None => errors.push(("estimate", "Enter hours as a number, such as 4.5".into())),
        }
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    if let Some(path) = kit::chosen(payload, "file").first() {
        match upload(azure, project, path).await {
            Ok(file) => changes.push(file),
            Err(error) => return Err(kit::invalid(screen, payload, &[("file", error)])),
        }
    }
    let path = format!("/{}/_apis/wit/workitems/${}", segment(project), segment(kind));
    let made = azure.brief(&azure.post(&path, &[], api::patch_body(&json!(changes))).await?);
    let number = text(&made, "id").to_owned();
    let branch = match text(&form, "branch_rule") {
        "always" => true,
        "never" => false,
        _ => kit::ticked(payload, "branch"),
    };
    let next = json!({"kind": if branch { "branch" } else { "item" }, "number": number, "item": made, "rows": [made], "created": true});
    Ok(After::Next(next, format!("Created #{number}"), title))
}

// --- a branch ------------------------------------------------------------------------------------------

fn plain_letter(c: char) -> Option<&'static str> {
    Some(match c {
        'æ' => "ae",
        'ø' | 'œ' => "oe",
        'å' => "aa",
        'ß' => "ss",
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'ā' | 'ă' | 'ą' => "a",
        'ç' | 'ć' | 'č' => "c",
        'ď' | 'đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => "e",
        'ğ' => "g",
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'ı' => "i",
        'ł' => "l",
        'ñ' | 'ń' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ő' => "o",
        'ř' => "r",
        'ś' | 'š' | 'ş' | 'ș' => "s",
        'ţ' | 'ț' | 'ť' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => return None,
    })
}

/// A branch name from the number and the title of a work item, at most 80 characters.
pub fn branch_name(number: &str, title: &str) -> String {
    let mut name = number.to_owned();
    let mut gap = true;
    for c in title.chars().flat_map(char::to_lowercase) {
        let one = c.to_string();
        let letters = plain_letter(c).or(c.is_alphanumeric().then_some(one.as_str()));
        let Some(letters) = letters else {
            // A combining accent belongs to the letter before it.
            gap |= !('\u{300}'..='\u{36f}').contains(&c);
            continue;
        };
        if name.chars().count() + letters.len() + usize::from(gap) > 80 {
            break;
        }
        if gap {
            name.push('-');
        }
        gap = false;
        name.push_str(letters);
    }
    name
}

/// Whether Git accepts the name.
fn valid_branch(name: &str) -> bool {
    let bad = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\u{7f}');
    !name.is_empty()
        && name.len() <= 240
        && !name.contains(bad)
        && !["..", "@{", "//"].iter().any(|part| name.contains(part))
        && name.split('/').all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with('.') && !part.ends_with(".lock"))
        && !name.starts_with('-')
        && name != "@"
}

/// The branch to start from: the saved one, the usual names, the default of the repository.
fn base<'a>(names: &[&'a str], saved: &str, default: &str) -> Option<&'a str> {
    [saved, "development", "develop", "dev", default, "main", "master"].iter().find_map(|wanted| names.iter().find(|name| !wanted.is_empty() && *name == wanted)).or(names.first()).copied()
}

pub async fn load_branch(azure: &Azure, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let saved = kit::recall(ctx, STORE).await["items"].take();
    if screen["repos"].is_null() {
        let project = text(&screen["item"], "project").to_owned();
        let repos: Vec<Value> = azure.repos().await?.into_iter().filter(|repo| text(repo, "project") == project).collect();
        if repos.is_empty() {
            return Err(Fault::titled("No Repositories", format!("The project {project} has no Git repository you can use.")));
        }
        screen["repos"] = json!(repos);
    }
    let repos = array(&screen["repos"]).to_vec();
    let picked = text(screen, "picked_repo");
    let repo = repos.iter().find(|repo| !picked.is_empty() && repo["id"] == picked).or_else(|| repos.iter().find(|repo| !text(&saved, "repo").is_empty() && repo["name"] == saved["repo"])).or(repos.first()).cloned().unwrap_or_default();
    let path = format!("/{}/_apis/git/repositories/{}/refs", segment(text(&repo, "project")), segment(text(&repo, "id")));
    let answer = azure.get(&path, &[("filter", "heads/"), ("$top", "1000")]).await?;
    let heads: Vec<Value> = array(&answer["value"]).iter().map(|head| json!([api::short_branch(text(head, "name")), text(head, "objectId")])).filter(|head| head[0] != "" && head[1] != "").collect();
    let names: Vec<&str> = heads.iter().filter_map(|head| head[0].as_str()).collect();
    screen["base"] = json!(base(&names, text(&saved, "base"), text(&repo, "branch")));
    (screen["heads"], screen["repo"]) = (json!(heads), repo);
    Ok(())
}

pub fn draw_branch(screen: &Value, view: &mut View) -> Page {
    let item = &screen["item"];
    let repo = &screen["repo"];
    let repos: Vec<Value> = array(&screen["repos"]).iter().map(|repo| json!([repo["id"], repo["name"]])).collect();
    let pick = view.callback("branch-repo", Value::Null);
    let base = text(screen, "base");
    let heads: Vec<String> = array(&screen["heads"]).iter().filter_map(|head| head[0].as_str()).map(str::to_owned).collect();
    let mut choices = vec![base.to_owned()];
    choices.extend(heads.iter().filter(|name| *name != base).take(99).cloned());
    let mut fields = vec![
        kit::describe("Work Item", &format!("#{} {}", text(item, "id"), text(item, "title"))),
        field("Dropdown", "repo", "Repository", screen, repo["id"].clone(), json!({"value": repo["id"], "actionId": pick, "options": repos})),
    ];
    if heads.is_empty() {
        fields.push(kit::describe("No Branches", "This repository is empty, so there is nothing a branch could start from. Choose another one."));
        return Page::new("New Branch", kit::form(fields, vec![]));
    }
    fields.push(field("Dropdown", &slot(screen, "base"), "Start From", screen, json!(base), json!({"options": options(&choices)})));
    if heads.len() > choices.len() {
        fields.push(field("TextField", &slot(screen, "other"), "Other Branch", screen, json!(""), json!({"placeholder": "Name of a branch that is not in the list"})));
    }
    fields.push(field("TextField", "name", "Name", screen, json!(branch_name(text(item, "id"), text(item, "title"))), json!({"required": true})));
    let ids = vec![view.submit("Create Branch", "save-branch", Value::Null)];
    Page::new("New Branch", kit::form(fields, ids))
}

async fn save_branch(azure: &Azure, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let name = given(payload, "name").to_owned();
    if !valid_branch(&name) {
        return Err(kit::invalid(screen, payload, &[("name", "Git does not allow this name".into())]));
    }
    let other = slot(screen, "other");
    let from = match given(payload, &other) { "" => given(payload, &slot(screen, "base")), typed => typed };
    let Some(commit) = array(&screen["heads"]).iter().find(|head| head[0] == from).and_then(|head| head[1].as_str()).map(str::to_owned) else {
        return Err(kit::invalid(screen, payload, &[(other.as_str(), "The repository has no branch with this name".into())]));
    };
    kit::typed(screen, payload);
    let (repo, item) = (screen["repo"].clone(), screen["item"].clone());
    let path = format!("/{}/_apis/git/repositories/{}/refs", segment(text(&repo, "project")), segment(text(&repo, "id")));
    let body = json!([{"name": format!("refs/heads/{name}"), "oldObjectId": NO_COMMIT, "newObjectId": commit}]);
    let answer = azure.post(&path, &[], Body::Json(body)).await?;
    let result = &answer["value"][0];
    if result["success"] != true {
        let why = match text(result, "updateStatus") {
            "staleOldObjectId" => "A branch with this name exists already.".to_owned(),
            "" => "Azure DevOps did not say why.".to_owned(),
            status => format!("Azure DevOps says: {}.", ui::clean_line(status, 100)),
        };
        return Err(Fault::titled("The Branch Was Not Created", why));
    }
    let number = text(&item, "id");
    let target = format!("vstfs:///Git/Ref/{}%2F{}%2FGB{}", segment(text(&repo, "project_id")), segment(text(&repo, "id")), sdk::encode_component(&name));
    let linked = azure.change(number, &json!([relation("ArtifactLink", &target, json!({"name": "Branch"}))])).await.is_ok();
    let copied = ui::copy_text(ctx, &name, "").await.is_ok();
    let mut message = if linked { format!("{name} is linked to #{number}") } else { format!("{name} exists, but could not be linked to #{number}") };
    if copied {
        message.push_str(". Its name is on the clipboard");
    }
    if screen["created"] == true {
        // The form of the new work item is gone: show the item.
        return Ok(After::Next(json!({"kind": "item", "number": number, "item": item, "rows": [item]}), "Created the Branch".into(), message));
    }
    kit::done("Created the Branch", message)
}

// --- a comment and hours -----------------------------------------------------------------------------

pub fn draw_comment(screen: &Value, view: &mut View) -> Page {
    let item = &screen["item"];
    let fields = vec![
        kit::describe("Work Item", &format!("#{} {}", text(item, "id"), text(item, "title"))),
        field("TextArea", "comment", "Comment", screen, json!(""), json!({"required": true, "info": "Everybody who can see the work item can read it."})),
    ];
    let ids = vec![view.submit("Send Comment", "save-comment", Value::Null)];
    Page::new("New Comment", kit::form(fields, ids))
}

async fn save_comment(azure: &Azure, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let comment = given(payload, "comment");
    if comment.is_empty() {
        return Err(kit::invalid(screen, payload, &[("comment", "Write something first".into())]));
    }
    kit::typed(screen, payload);
    let item = &screen["item"];
    azure.post(&items::comments_path(item), &[COMMENTS], Body::Json(json!({"text": html::from_text(comment)}))).await?;
    kit::done("Sent the Comment", format!("On #{}", text(item, "id")))
}

pub async fn load_hours(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let item = &screen["item"];
    let fields = azure.type_fields(text(item, "project"), text(item, "type")).await?;
    if !fields.contains(api::DONE) {
        return Err(Fault::titled("No Hours Here", format!("Work items of the type {} have no field for completed work.", text(item, "type"))));
    }
    let fresh = azure.items(&api::numbers(&[text(item, "id")])).await?;
    let Some(fresh) = fresh.into_iter().next() else {
        return Err(Fault::titled("Not Found", "This work item does not exist any more."));
    };
    (screen["item"], screen["left"]) = (fresh, json!(fields.contains(api::LEFT)));
    Ok(())
}

pub fn draw_hours(screen: &Value, view: &mut View) -> Page {
    let item = &screen["item"];
    let now = |key: &str| item[key].as_f64().map_or("none".to_owned(), |hours| format!("{hours} h"));
    let mut state = format!("Completed: {}\nEstimate: {}", now("done"), now("estimate"));
    if screen["left"] == true {
        state.push_str(&format!("\nRemaining: {}", now("left")));
    }
    let fields = vec![
        kit::describe("Work Item", &format!("#{} {}", text(item, "id"), text(item, "title"))),
        kit::describe("Now", &state),
        field("TextField", "hours", "Hours to Add", screen, json!(""), json!({"required": true, "placeholder": "1.5", "info": "They are added to the completed work and taken off the remaining work."})),
    ];
    let ids = vec![view.submit("Log Hours", "save-hours", Value::Null)];
    Page::new("Log Hours", kit::form(fields, ids))
}

fn cents(hours: f64) -> f64 {
    (hours * 100.0).round() / 100.0
}

/// The changes that add worked hours to what a work item says now. They fail if it was changed
/// since it was read.
fn work(item: &Value, brief: &Value, hours: f64, left: bool) -> Vec<Value> {
    let done = number(&item["fields"][api::DONE]).unwrap_or(0.0);
    let mut changes = vec![json!({"op": "test", "path": "/rev", "value": item["rev"]}), set(api::DONE, cents(done + hours))];
    if left {
        let before = number(&item["fields"][api::LEFT]).or(brief["estimate"].as_f64()).unwrap_or(0.0);
        changes.push(set(api::LEFT, cents((before - hours).max(0.0))));
    }
    changes
}

async fn save_hours(azure: &Azure, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let Some(hours) = decimal(given(payload, "hours")).filter(|hours| *hours > 0.0) else {
        return Err(kit::invalid(screen, payload, &[("hours", "Enter hours as a number above zero, such as 1.5".into())]));
    };
    kit::typed(screen, payload);
    let id = text(&screen["item"], "id").to_owned();
    for _ in 0..3 {
        let item = azure.get(&format!("/_apis/wit/workitems/{}", segment(&id)), &[]).await?;
        let changes = work(&item, &azure.brief(&item), hours, screen["left"] == true);
        // Somebody else changed the item in between: read it again.
        if azure.patch(&id, &json!(changes)).await?.is_ok() {
            return kit::done(&format!("Logged {hours} h"), format!("On #{id}"));
        }
    }
    Err(Fault::titled("Hours Not Logged", "The work item keeps changing. Try again in a moment."))
}

pub async fn act(azure: &Azure, ctx: &ExtensionContext, verb: &str, payload: &Value, screen: &mut Value) -> Option<Result<After, Fault>> {
    let value = text(&payload["formValues"], "value").to_owned();
    Some(match verb {
        "items-settings" | "sprint-settings" => Ok(After::Push(json!({"kind": verb}))),
        "settings-project" => {
            screen["project"] = json!(if value == ANY { "" } else { value.as_str() });
            next_round(screen);
            Ok(After::Reload)
        }
        "create-project" => {
            (screen["picked_project"], screen["picked_type"]) = (json!(value), Value::Null);
            next_round(screen);
            Ok(After::Reload)
        }
        "create-type" => {
            screen["picked_type"] = json!(value);
            Ok(After::Reload)
        }
        "branch-repo" => {
            screen["picked_repo"] = json!(value);
            next_round(screen);
            Ok(After::Reload)
        }
        "save-items-settings" => save_items_settings(ctx, payload, screen).await,
        "save-sprint-settings" => save_sprint_settings(ctx, payload).await,
        "save-item" => save_item(azure, payload, screen).await,
        "save-branch" => save_branch(azure, ctx, payload, screen).await,
        "save-comment" => save_comment(azure, payload, screen).await,
        "save-hours" => save_hours(azure, payload, screen).await,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_names_are_short_and_plain() {
        assert_eq!(branch_name("12", "Fix: Crème brûlée & Ærø (v2)!"), "12-fix-creme-brulee-aeroe-v2");
        assert_eq!(branch_name("7", "Ошибка 😀 входа"), "7-ошибка-входа");
        assert_eq!((branch_name("7", ""), branch_name("7", "😀 …")), ("7".into(), "7".into()));
        assert_eq!(branch_name("1", "cafe\u{301} x"), "1-cafe-x");
        let long = branch_name("123", &"слово ".repeat(50));
        assert!(long.chars().count() <= 80 && valid_branch(&long) && !long.ends_with('-'), "{long}");
        for bad in ["", "a b", "a..b", "/a", "a/", "a//b", "a.lock", ".a", "a/.b", "a~1", "a:b", "-a", "a.", "@"] {
            assert!(!valid_branch(bad), "{bad}");
        }
        assert!(valid_branch("feature/12-x.y") && valid_branch("я/ю"));
    }

    #[test]
    fn a_base_branch_is_found() {
        let names = ["a", "develop", "main", "release"];
        assert_eq!((base(&names, "", "main"), base(&names, "release", "main"), base(&names, "gone", "a")), (Some("develop"), Some("release"), Some("develop")));
        assert_eq!((base(&["x", "main"], "", "x"), base(&["q", "w"], "", ""), base(&[], "", "")), (Some("x"), Some("q"), None));
    }

    #[test]
    fn hours_are_read_and_added() {
        assert_eq!((decimal("1,5"), decimal(" 2 "), decimal("0.126")), (Some(1.5), Some(2.0), Some(0.13)));
        for bad in ["", "x", "-1", "1e3", "NaN", "1.2.3", "99999999", "inf"] {
            assert_eq!(decimal(bad), None, "{bad}");
        }
        let item = json!({"rev": 3, "fields": {api::DONE: 1.1, api::LEFT: 1}});
        let changes = work(&item, &json!({"estimate": 8.0}), 2.2, true);
        assert_eq!((&changes[0]["value"], &changes[1]["value"], &changes[2]["value"]), (&json!(3), &json!(3.3), &json!(0.0)));
        assert_eq!(work(&json!({"rev": 1}), &json!({"estimate": 8.0}), 2.0, true)[2]["value"], json!(6.0));
        assert_eq!(work(&item, &json!({}), 1.0, false).len(), 2);
    }

    #[test]
    fn areas_get_their_full_path() {
        let mut found = vec![];
        areas(&json!({"name": "Shop", "children": [{"name": "Web", "children": [{"name": "Оплата"}]}, {"name": "App"}]}), "", &mut found);
        assert_eq!(found, ["Shop", "Shop\\Web", "Shop\\Web\\Оплата", "Shop\\App"]);
    }
}
