//! Folder Cleaner: moves the files of one folder to other folders by their file extension.
//!
//! Only files directly in the folder are moved, never links or folders. The plan is shown before
//! anything moves, and exactly that plan is carried out.
use crate::{files, shared};
use serde_json::{json, Value};
use shared::Step;
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "folders";

/// Files with one of the extensions go to the folder.
#[derive(Clone, Debug, PartialEq)]
struct Rule {
    id: String,
    path: String,
    extensions: Vec<String>,
}

impl Rule {
    fn read(value: &Value) -> Option<Self> {
        let extensions = shared::list(&value["extensions"]).iter().filter_map(|text| text.as_str().map(str::to_owned)).collect();
        Some(Self { id: value["id"].as_str()?.to_owned(), path: value["path"].as_str()?.to_owned(), extensions })
    }

    fn save(&self) -> Value {
        json!({"id": self.id, "path": self.path, "extensions": self.extensions})
    }

    /// The extensions as they are typed: "png, jpg".
    fn typed(&self) -> String {
        self.extensions.iter().map(|text| text.trim_start_matches('.')).collect::<Vec<_>>().join(", ")
    }
}

/// ".png, JPG" becomes [".png", ".jpg"].
fn extensions(typed: &str) -> Result<Vec<String>, String> {
    let mut found: Vec<String> = vec![];
    for part in typed.split(',').map(|part| part.trim().trim_start_matches('.')).filter(|part| !part.is_empty()) {
        if part.contains(['/', '\\', '*', ' ']) {
            return Err(format!("\"{}\" is not a file extension", shared::line(part)));
        }
        let part = format!(".{}", part.to_lowercase());
        if !found.contains(&part) {
            found.push(part);
        }
    }
    if found.is_empty() { Err("Enter at least one extension, such as png".into()) } else { Ok(found) }
}

async fn rules(ctx: &ExtensionContext) -> Result<Vec<Rule>, String> {
    let saved = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved folders could not be read")?;
    Ok(shared::list(&saved["folders"]).iter().filter_map(Rule::read).collect())
}

/// Changes the saved rules. They are read again, so an older screen cannot undo a newer change.
async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Rule>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    let saved = sdk::update_store(ctx, STORE, move |saved| {
        let mut rules: Vec<Rule> = shared::list(&saved["folders"]).iter().filter_map(Rule::read).collect();
        edit(&mut rules)?;
        *saved = json!({"folders": rules.iter().map(Rule::save).collect::<Vec<_>>()});
        Ok(())
    });
    saved.await.map(drop)
}

#[derive(Clone, Debug, PartialEq)]
enum Fate {
    /// No rule names its extension.
    Stay,
    /// Goes into this folder, which the rule with this name points to.
    Move(PathBuf, String),
    /// A rule names its extension, but it cannot be moved.
    Blocked(String),
}

/// The folder of a rule, if files from `folder` may be moved there.
fn destination(folder: &Path, rule: &Rule) -> Result<PathBuf, String> {
    let target = files::expand(&rule.path).ok_or_else(|| format!("The path of {} is not complete", rule.id))?;
    let real = target.canonicalize().ok().filter(|real| real.is_dir()).ok_or_else(|| format!("The folder of {} does not exist", rule.id))?;
    let home = folder.canonicalize().map_err(|_| "The folder to clean does not exist")?;
    if real == home {
        return Err(format!("{} is the folder to clean itself", rule.id));
    }
    let inside = target.ancestors().skip(1).any(|above| above.canonicalize().is_ok_and(|above| above == home));
    if inside && !real.starts_with(&home) {
        return Err(format!("The folder of {} is a link that leads out of the folder to clean", rule.id));
    }
    Ok(target)
}

/// What cleaning would do with each file of the folder.
fn plan(folder: &Path, rules: &[Rule]) -> Result<Vec<(String, Fate)>, String> {
    let entries = std::fs::read_dir(folder).map_err(|error| format!("The folder to clean could not be read: {}. Check it in the settings.", files::reason(&error)))?;
    let targets: Vec<Result<PathBuf, String>> = rules.iter().map(|rule| destination(folder, rule)).collect();
    let mut names: Vec<String> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            files::is_file(&entry.path()).then(|| entry.file_name().into_string().ok())?
        })
        .collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    let fate = |name: &str| {
        let Some(extension) = Path::new(name).extension().map(|text| format!(".{}", text.to_string_lossy().to_lowercase())) else { return Fate::Stay };
        let mut problem = None;
        for (rule, target) in rules.iter().zip(&targets).filter(|(rule, _)| rule.extensions.contains(&extension)) {
            match target {
                Ok(target) if !files::taken(&target.join(name)) => return Fate::Move(target.clone(), rule.id.clone()),
                Ok(_) => problem = problem.or(Some(format!("The name is taken in {}", rule.id))),
                Err(reason) => problem = problem.or(Some(reason.clone())),
            }
        }
        problem.map_or(Fate::Stay, Fate::Blocked)
    };
    Ok(names.into_iter().map(|name| (name.clone(), fate(&name))).collect())
}

/// Moves the files. Returns how many were moved and why the others were not.
fn carry_out(folder: &Path, moves: &[(String, PathBuf)]) -> (usize, Vec<String>) {
    let (mut moved, mut problems) = (0, vec![]);
    for (name, target) in moves {
        let from = folder.join(name);
        // Checked again, because the question may have been open for a while.
        let result = if files::is_file(&from) { files::relocate(&from, &target.join(name)).map_err(|error| files::reason(&error)) } else { Err("it is no longer there".into()) };
        match result {
            Ok(()) => moved += 1,
            Err(reason) => problems.push(format!("{} stayed: {reason}", shared::line(name))),
        }
    }
    (moved, problems)
}

fn root() -> Value {
    json!({"s": "files", "q": ""})
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, root()).await? {
        Step::Done(reply) => Ok(reply),
        Step::Show { .. } => draw(ctx, payload, state).await,
        Step::Verb(verb, data) => act(ctx, payload, state, (&verb, &data)).await,
    }
}

fn folder(payload: &Value) -> Option<PathBuf> {
    files::expand(&shared::preference(payload, "folderToClean"))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, (verb, data): (&str, &Value)) -> CoreResult {
    match verb {
        "clean" => clean(ctx, payload, state, data.as_str()).await,
        "save" => {
            let (id, path) = (shared::entered(payload, "folderId"), shared::entered(payload, "folderPath"));
            if id.is_empty() {
                return Err("Enter a name for the folder".into());
            }
            let place = files::expand(&path).filter(|path| path.is_dir());
            place.ok_or("The folder path must be the full path of a folder that exists")?;
            let rule = Rule { id, path, extensions: extensions(&shared::entered(payload, "extensions"))? };
            let old = data.as_str().map(str::to_owned);
            let said = if old.is_some() { "Folder Edited" } else { "Folder Created: it will be used to clean your files" };
            change(ctx, move |rules| {
                let at = match &old {
                    Some(old) => Some(rules.iter().position(|known| known.id == *old).ok_or("The folder to edit no longer exists")?),
                    None => None,
                };
                if rules.iter().enumerate().any(|(index, known)| known.id == rule.id && at != Some(index)) {
                    return Err("Folder with same ID already exists".into());
                }
                match at {
                    Some(at) => rules[at] = rule,
                    None => rules.push(rule),
                }
                Ok(())
            })
            .await?;
            shared::pop(state);
            Ok(shared::say(draw(ctx, payload, state).await?, said, true))
        }
        "delete" => {
            let id = data.as_str().unwrap_or_default().to_owned();
            let detail = "Its files are not touched. They are only no longer moved there.";
            if !shared::confirm(ctx, &format!("Delete the folder \"{}\" from the list?", shared::line(&id)), detail, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |rules| {
                rules.retain(|rule| rule.id != id);
                Ok(())
            })
            .await?;
            Ok(shared::say(draw(ctx, payload, state).await?, "Folder Deleted", true))
        }
        _ => draw(ctx, payload, state).await,
    }
}

/// Cleans one file, or all of them when there is no name.
async fn clean(ctx: &ExtensionContext, payload: &Value, state: &mut Value, only: Option<&str>) -> CoreResult {
    let folder = folder(payload).ok_or("Choose the folder to clean in the settings")?;
    let rules = rules(ctx).await?;
    let place = folder.clone();
    let plan = shared::blocking(move || plan(&place, &rules)).await?;
    let (mut moves, mut lines, mut blocked) = (vec![], vec![], 0);
    for (name, fate) in plan.into_iter().filter(|(name, _)| only.is_none_or(|only| only == name)) {
        match fate {
            Fate::Move(target, _) => {
                lines.push(format!("{} → {}", shared::line(&name), shared::line(&target.to_string_lossy())));
                moves.push((name, target));
            }
            Fate::Blocked(reason) if only.is_some() => return Err(format!("{reason}. The file stays where it is.")),
            Fate::Blocked(_) => blocked += 1,
            Fate::Stay => {}
        }
    }
    if moves.is_empty() {
        return Err("There is nothing to move".into());
    }
    const LINES: usize = 15;
    let more = lines.len().saturating_sub(LINES);
    lines.truncate(LINES);
    if more > 0 {
        lines.push(format!("and {more} more; the list shows where each goes"));
    }
    if blocked > 0 {
        lines.push(format!("{} cannot be moved and will stay", shared::count(blocked, "file")));
    }
    let title = format!("Move {}?", shared::count(moves.len(), "file"));
    if !shared::confirm(ctx, &title, &lines.join("\n"), "Move").await? {
        return Ok(sdk::unchanged());
    }
    let (moved, problems) = shared::blocking(move || Ok(carry_out(&folder, &moves))).await?;
    let mut said = match only {
        Some(_) if moved == 1 => "File Cleaned".to_owned(),
        _ => format!("{} moved", shared::count(moved, "file")),
    };
    if let Some(first) = problems.first() {
        said = format!("{said}. {first}");
        if problems.len() > 1 {
            said = format!("{said}, and {} more", problems.len() - 1);
        }
    }
    Ok(shared::say(draw(ctx, payload, state).await?, &said, problems.is_empty()))
}

async fn draw(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let rules = match rules(ctx).await {
        Ok(rules) => rules,
        Err(reason) => return Ok(shared::failed(state, "Folder Cleaner", &reason)),
    };
    let screen = shared::top(state);
    Ok(match ui::text(&screen, "s") {
        "rules" => draw_rules(state, &rules),
        "form" => {
            let rule = rules.iter().find(|rule| Some(rule.id.as_str()) == screen["id"].as_str());
            draw_form(state, rule)
        }
        _ => {
            let Some(folder) = folder(payload) else {
                return Ok(shared::setup(state, "No Folder to Clean", "Choose the folder to clean in the settings."));
            };
            let some = !rules.is_empty();
            match shared::blocking(move || plan(&folder, &rules)).await {
                Ok(plan) => draw_files(state, &plan, some),
                Err(reason) => shared::failed(state, "Folder Cleaner", &reason),
            }
        }
    })
}

fn draw_files(state: &mut Value, plan: &[(String, Fate)], rules: bool) -> Value {
    let mut view = View::default();
    let mut general = vec![view.action("List Folders", "push", json!({"s": "rules", "q": ""}))];
    shared::shortcut(&mut view, &["ctrl"], "l");
    general.push(view.action("Refresh", "refresh", Value::Null));
    if plan.is_empty() {
        return shared::notice(state, view, "No Files Found", "There are no files in the folder.", &general);
    }
    let movable = plan.iter().filter(|(_, fate)| matches!(fate, Fate::Move(..))).count();
    let all = (movable > 0).then(|| view.action("Clean All", "clean", Value::Null));
    let rows = plan.iter().map(|(name, fate)| {
        let mut actions = vec![];
        let note = match fate {
            Fate::Move(_, rule) => {
                actions.push(view.action("Clean", "clean", name.as_str()));
                format!("→ {}", shared::line(rule))
            }
            Fate::Blocked(reason) => reason.clone(),
            Fate::Stay if rules => "No folder for it".into(),
            Fate::Stay => String::new(),
        };
        actions.extend(all.clone());
        actions.extend(general.clone());
        shared::row(name, &shared::line(name), "", "Document", &[note], &actions)
    });
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search files", "actionIds": general}), rows.collect());
    shared::finish(state, view, "Clean Folder", root)
}

fn draw_rules(state: &mut Value, rules: &[Rule]) -> Value {
    let mut view = View::default();
    let add = view.action("Add Folder", "push", json!({"s": "form"}));
    if rules.is_empty() {
        let text = "Add a folder and the file extensions that belong in it.";
        return shared::notice(state, view, "Folders not Setup", text, &[add]);
    }
    let rows = rules.iter().map(|rule| {
        let edit = view.action("Edit Folder", "push", json!({"s": "form", "id": rule.id}));
        let delete = view.action("Delete Folder", "delete", rule.id.as_str());
        shared::danger(&mut view);
        let mut row = shared::row(&rule.id, &shared::line(&rule.id), "", "Folder", &[], &[add.clone(), edit, delete]);
        let mut facts = shared::labels(shared::ASIDE, &[("Folder", shared::line(&rule.path))]);
        facts.push(shared::tags(shared::ASIDE, "Extensions", &rule.extensions));
        shared::aside(&mut row, "", facts);
        row
    });
    let rows = rows.collect();
    let root = ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Search folders", "actionIds": [add]}), rows);
    shared::finish(state, view, "Folders", root)
}

fn draw_form(state: &mut Value, rule: Option<&Rule>) -> Value {
    let mut view = View::default();
    let title = if rule.is_some() { "Edit Folder" } else { "Add Folder" };
    let save = view.submit(title, "save", rule.map(|rule| rule.id.clone()));
    let value = |of: fn(&Rule) -> String| rule.map(of).unwrap_or_default();
    let example = if cfg!(windows) { "~\\Pictures" } else { "~/Pictures" };
    let fields = vec![
        shared::required(shared::field("TextField", "folderId", "Folder Identifier", &value(|rule| rule.id.clone()), "e.g. Documents")),
        shared::required(shared::field("TextField", "folderPath", "Folder Path", &value(|rule| rule.path.clone()), &format!("e.g. {example}"))),
        shared::required(shared::field("TextField", "extensions", "Extensions", &value(Rule::typed), "e.g. png, jpeg, pdf")),
        shared::remark("", "Separate extensions with a comma. Files with them are moved to this folder when you clean."),
    ];
    let root = shared::form(&[save], fields);
    shared::finish(state, view, title, root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn typed_extensions_are_cleaned() {
        assert_eq!(extensions(" png, .JPG ,,png").unwrap(), [".png", ".jpg"]);
        for bad in ["", " , ", "a/b", "*", "tar gz"] {
            assert!(extensions(bad).is_err(), "{bad}");
        }
    }

    fn rule(id: &str, path: &Path, extensions: &[&str]) -> Rule {
        Rule { id: id.into(), path: path.to_str().unwrap().into(), extensions: extensions.iter().map(|text| (*text).to_owned()).collect() }
    }

    #[test]
    fn the_plan_names_every_file_and_moves_only_what_it_can() {
        let place = tempfile::tempdir().unwrap();
        let (inbox, images, more) = (place.path().join("inbox"), place.path().join("Картинки"), place.path().join("more"));
        for folder in [&inbox, &images, &more, &inbox.join("folder.png")] {
            fs::create_dir_all(folder).unwrap();
        }
        for name in ["закат.PNG", "taken.png", "notes.txt", ".hidden", "twice.jpg", "full.jpg"] {
            fs::write(inbox.join(name), name).unwrap();
        }
        fs::write(images.join("taken.png"), "older").unwrap();
        fs::write(images.join("twice.jpg"), "older").unwrap();
        for folder in [&images, &more] {
            fs::write(folder.join("full.jpg"), "older").unwrap();
        }
        let rules = [
            rule("Images", &images, &[".png", ".jpg"]),
            rule("More", &more, &[".jpg"]),
            rule("Gone", &place.path().join("gone"), &[".txt"]),
        ];
        let plan = plan(&inbox, &rules).unwrap();
        let fate = |name: &str| plan.iter().find(|(known, _)| known == name).map(|(_, fate)| fate.clone());
        assert_eq!(fate("закат.PNG"), Some(Fate::Move(images.clone(), "Images".into())));
        assert_eq!(fate("twice.jpg"), Some(Fate::Move(more.clone(), "More".into())));
        assert_eq!(fate("taken.png"), Some(Fate::Blocked("The name is taken in Images".into())));
        assert_eq!(fate("full.jpg"), Some(Fate::Blocked("The name is taken in Images".into())));
        assert_eq!(fate("notes.txt"), Some(Fate::Blocked("The folder of Gone does not exist".into())));
        assert_eq!((fate(".hidden"), fate("folder.png")), (Some(Fate::Stay), None));

        // A file that appeared after the plan was made is not replaced.
        fs::write(more.join("twice.jpg"), "newer").unwrap();
        let moves = [("закат.PNG".to_owned(), images.clone()), ("twice.jpg".to_owned(), more.clone()), ("none.png".to_owned(), images.clone())];
        let (moved, problems) = carry_out(&inbox, &moves);
        assert_eq!((moved, problems.len()), (1, 2), "{problems:?}");
        assert!(images.join("закат.PNG").is_file() && inbox.join("twice.jpg").is_file());
        assert_eq!(fs::read(more.join("twice.jpg")).unwrap(), b"newer");
    }

    #[test]
    fn a_folder_is_never_cleaned_into_itself() {
        let place = tempfile::tempdir().unwrap();
        assert!(destination(place.path(), &rule("Self", place.path(), &[])).unwrap_err().contains("itself"));
        fs::create_dir(place.path().join("in")).unwrap();
        assert!(destination(place.path(), &rule("In", &place.path().join("in"), &[])).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_out_of_the_folder() {
        use std::os::unix::fs::symlink;
        let place = tempfile::tempdir().unwrap();
        let (inbox, outside) = (place.path().join("inbox"), place.path().join("outside"));
        fs::create_dir(&inbox).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("real.png"), "x").unwrap();
        symlink(outside.join("real.png"), inbox.join("link.png")).unwrap();
        symlink(&outside, inbox.join("Images")).unwrap();
        assert_eq!(plan(&inbox, &[]).unwrap(), []);
        assert!(destination(&inbox, &rule("Images", &inbox.join("Images"), &[])).unwrap_err().contains("link"));
        assert_eq!(carry_out(&inbox, &[("link.png".into(), outside.clone())]).0, 0);
    }
}
