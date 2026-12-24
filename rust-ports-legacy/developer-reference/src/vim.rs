use crate::*;
use std::sync::OnceLock;

const STORE: &str = "vim-bro";
const FAVORITES: &str = "favorites";

fn catalog() -> &'static Value {
    static CATALOG: OnceLock<Value> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../data/vim-commands.json"))
            .expect("valid pinned Vim data")
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    state: &mut Value,
    action: &str,
    data: &Value,
    selected: &str,
) -> CoreResult {
    match action {
        RUN | SEARCH => {}
        "dropdown" => {
            if !matches!(selected, "all" | FAVORITES) {
                return Err("Invalid Vim filter".into());
            }
            state["filter"] = json!(selected);
        }
        "add" | "remove" => {
            let item = json!({"kbd":data});
            let operation = action.to_owned();
            sdk::update_store(ctx, STORE, move |store| {
                update_items(store, FAVORITES, &item, "kbd", &operation, usize::MAX);
                Ok(())
            })
            .await?;
        }
        _ => return Err("Unsupported Vim action".into()),
    }

    let favorites = sdk::read_store(ctx, STORE).await?;
    let filter = state["filter"].as_str().unwrap_or("all");
    let query = text(state, "query").to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let rank = |candidate: &str| {
        let lower = candidate.to_lowercase();
        let count = words.iter().filter(|word| lower.contains(**word)).count();
        if count == words.len() {
            0
        } else if count > 0 {
            1
        } else {
            2
        }
    };
    let mut groups: Vec<_> = values(catalog()).collect();
    groups.sort_by_cached_key(|group| rank(text(group, "key")));
    let mut view = View::default();
    let dropdown = view.dropdown(
        "Filter",
        filter,
        &[("all", "All"), (FAVORITES, "Favorites")],
    );
    let mut sections = Vec::new();
    for group in groups {
        let group_name = text(group, "key");
        let group_matches = rank(group_name) < 2;
        let mut commands: Vec<_> = values(&group["commands"]).enumerate().collect();
        let command_rank =
            |cmd: &Value| rank(&format!("{} {}", text(cmd, "text"), text(cmd, "kbd")));
        if !group_matches {
            commands.sort_by_cached_key(|(_, cmd)| command_rank(cmd));
        }
        let mut rows = Vec::new();
        for (index, cmd) in commands {
            let kbd = text(cmd, "kbd");
            let description = text(cmd, "text");
            let is_favorite = values(&favorites[FAVORITES]).any(|item| item["kbd"] == kbd);
            if (filter == FAVORITES && !is_favorite) || (!group_matches && command_rank(cmd) == 2) {
                continue;
            }
            let copy = view.action("Copy Command", "copy", kbd.strip_prefix(':').unwrap_or(kbd));
            let favorite = if is_favorite {
                view.action("Remove from Favorites", "remove", kbd)
            } else {
                view.action("Add to Favorites", "add", kbd)
            };
            let mut item = row(
                &format!("{group_name}:{index}"),
                kbd,
                description,
                vec![copy, favorite],
            );
            if is_favorite {
                item["props"]["accessories"] = json!([{"text":"Favorite"}]);
            }
            rows.push(item);
        }
        if !rows.is_empty() {
            sections.push(section(group_name, rows));
        }
    }
    if sections.is_empty() {
        sections.push(empty(if filter == FAVORITES && words.is_empty() {
            "No favorite Vim commands"
        } else {
            "No matching Vim commands"
        }));
    }
    Ok(view.list(
        state,
        "Search Vim Commands",
        "Search commands and shortcuts",
        json!({"searchBarAccessory":dropdown}),
        sections,
    ))
}
