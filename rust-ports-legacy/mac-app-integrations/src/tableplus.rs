use crate::*;
use plist::Value as Plist;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub const COMMANDS: &[&str] = &["database_list", "menubar"];
const DATA_FOLDER: &str = "Library/Application Support/com.tinyapp.TablePlus";
const ICON: &str = "resources/icon.png";

struct Connection {
    id: String,
    name: String,
    group: String,
    driver: String,
    environment: String,
    subtitle: String,
}

fn paths(state: &Value) -> Result<(PathBuf, PathBuf), String> {
    let home = home()?;
    let setapp = home.join(format!("{DATA_FOLDER}-setapp/Data"));
    let standard_app = PathBuf::from("/Applications/TablePlus.app");
    let setapp_app = PathBuf::from("/Applications/Setapp/TablePlus.app");
    let use_setapp = setapp.is_dir();
    let data = match pref(state, "path").trim() {
        "" if use_setapp => setapp,
        "" => home.join(format!("{DATA_FOLDER}/Data")),
        value => absolute(value)?,
    };
    let application = match pref(state, "applicationPath").trim() {
        "" if use_setapp => setapp_app,
        "" => standard_app,
        value => absolute(value)?,
    };
    Ok((data, application))
}

fn read_array(path: &Path, optional: bool) -> Result<Vec<Plist>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if optional && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(vec![])
        }
        Err(error) => return Err(format!("Could not open {}: {error}", path.display())),
    };
    Plist::from_reader(file)
        .map_err(|error| format!("Invalid {}: {error}", path.display()))?
        .into_array()
        .ok_or_else(|| format!("Expected an array in {}", path.display()))
}

fn field(value: &Plist, key: &str) -> String {
    let Some(value) = value.as_dictionary().and_then(|dict| dict.get(key)) else {
        return String::new();
    };
    value
        .as_string()
        .map(str::to_owned)
        .or_else(|| value.as_unsigned_integer().map(|number| number.to_string()))
        .unwrap_or_default()
}

fn flag(value: &Plist, key: &str) -> bool {
    value
        .as_dictionary()
        .and_then(|dict| dict.get(key))
        .is_some_and(|value| {
            value
                .as_boolean()
                .unwrap_or_else(|| value.as_unsigned_integer() == Some(1))
        })
}

fn load(state: &Value) -> Result<(Vec<Connection>, bool), String> {
    let (data, app) = paths(state)?;
    let groups: BTreeMap<_, _> = read_array(&data.join("ConnectionGroups.plist"), true)?
        .iter()
        .filter_map(|group| {
            let id = field(group, "ID");
            (!id.is_empty()).then(|| (id, (field(group, "Name"), field(group, "GroupID"))))
        })
        .collect();
    let supports_tabs = Plist::from_file(app.join("Contents/Info.plist"))
        .ok()
        .and_then(|info| field(&info, "CFBundleVersion").parse::<u32>().ok())
        .is_some_and(|version| version >= 492);
    let mut seen = BTreeSet::new();
    let home = home()?;
    let connections = read_array(&data.join("Connections.plist"), false)?
        .iter()
        .filter_map(|source| {
            let id = field(source, "ID");
            let name = field(source, "ConnectionName");
            if id.is_empty() || name.is_empty() || !seen.insert(id.clone()) {
                return None;
            }
            let driver = field(source, "Driver");
            let address = field(source, "DatabaseHost");
            let safe_address = if Path::new(&address).is_absolute() {
                Path::new(&address)
                    .strip_prefix(&home)
                    .map(|rel| format!("~/{}", rel.display()))
                    .unwrap_or(address)
            } else {
                address
            };
            let ssh = flag(source, "isOverSSH");
            let mut subtitle = if ssh {
                "SSH".into()
            } else if flag(source, "isUseSocket") || flag(source, "isSocket") {
                "SOCKET".into()
            } else {
                safe_address.clone()
            };
            let database = if driver == "SQLite" && ssh {
                safe_address
            } else if driver != "SQLite" {
                field(source, "DatabaseName")
            } else {
                String::new()
            };
            if !database.is_empty() {
                subtitle = if subtitle.is_empty() {
                    database
                } else {
                    format!("{subtitle} : {database}")
                };
            }
            let mut ancestors = Vec::new();
            let mut next = field(source, "GroupID");
            let mut visited = BTreeSet::new();
            while let Some((name, parent)) = groups.get(&next) {
                if !visited.insert(next.clone()) {
                    break;
                }
                ancestors.push(name.as_str());
                next = parent.clone();
            }
            ancestors.reverse();
            let group = if ancestors.is_empty() {
                "Ungrouped".into()
            } else {
                ancestors.join(" - ")
            };
            let environment = field(source, "Enviroment");
            let environment = if environment.is_empty() {
                field(source, "Environment")
            } else {
                environment
            };
            Some(Connection {
                id,
                name,
                group,
                driver,
                environment,
                subtitle,
            })
        })
        .collect();
    Ok((connections, supports_tabs))
}

fn actions(view: &mut View, connection: &Connection, tabs: bool, tab_first: bool) -> Vec<String> {
    let window = url_with_query("tableplus://", &[("id", &connection.id)]);
    let open = view.action(&connection.id, "Open Database", "open", &window);
    if !tabs {
        return vec![open];
    }
    let tab = view.action(
        &connection.id,
        "Open Database in New Tab",
        "open",
        &format!("{window}&windowMode=tabbed"),
    );
    if tab_first {
        vec![tab, open]
    } else {
        vec![open, tab]
    }
}

fn menu_item(title: &str, action: String) -> Value {
    node(
        "MenuBarExtra.Item",
        json!({"title":title,"actionIds":[action]}),
        vec![],
    )
}

fn menu(state: &Value, view: &mut View, connections: Vec<Connection>, tabs: bool) -> Value {
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for connection in connections {
        let routes = actions(
            view,
            &connection,
            tabs,
            pref(state, "defaultAction") == "tab",
        );
        let subtitle = if !pref_bool(state, "showPathInMenubar", false) {
            ""
        } else if pref(state, "subtitleMenubar") == "environment" {
            &connection.environment
        } else {
            &connection.subtitle
        };
        let title = if subtitle.is_empty() {
            connection.name.clone()
        } else {
            format!("{} · {subtitle}", connection.name)
        };
        let items = groups.entry(connection.group).or_default();
        items.push(menu_item(&title, routes[0].clone()));
        if let Some(alternate) = routes.get(1) {
            let label = if pref(state, "defaultAction") == "tab" {
                "Open in new window"
            } else {
                "Open in new tab"
            };
            items.push(menu_item(
                &format!("{} · {label}", connection.name),
                alternate.clone(),
            ));
        }
    }
    let mut sections: Vec<_> = groups
        .into_iter()
        .map(|(name, items)| node("MenuBarExtra.Section", json!({"title":name}), items))
        .collect();
    if sections.is_empty() {
        sections.push(node(
            "MenuBarExtra.Item",
            json!({"title":"No TablePlus connections"}),
            vec![],
        ));
    }
    let settings = view.action("menu", "Open Preferences", "settings", "");
    sections.push(menu_item("Open Preferences", settings));
    let icon = if pref_bool(state, "showMonochromeIcon", true) {
        json!({"source":{"light":"resources/monochrome@dark.png","dark":"resources/monochrome.png"}})
    } else {
        json!(ICON)
    };
    node(
        "MenuBarExtra",
        json!({"title":"TablePlus","icon":icon,"tooltip":"TablePlus connections"}),
        sections,
    )
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    match text(route, "verb") {
        "open" => {
            open(ctx, text(route, "value")).await?;
            if command != "menubar" {
                return Ok(sdk::no_view("Opened TablePlus connection"));
            }
        }
        "settings" => {
            effect(
                ctx,
                "host.settings.open",
                json!({"section":"extensions"}),
            )
            .await?;
            if command != "menubar" {
                return Ok(sdk::unchanged());
            }
        }
        "driver" => {
            let driver = payload["value"]
                .as_str()
                .or_else(|| payload["selectedValue"].as_str())
                .or_else(|| payload["formValues"]["value"].as_str())
                .unwrap_or_default();
            state["driver"] = json!(input(driver)?);
        }
        _ => {}
    }
    if operation == MORE {
        return Ok(sdk::unchanged());
    }
    let mut view = View::default();
    let data = load(state);
    if command == "menubar" {
        let (connections, tabs) = data.unwrap_or_default();
        let root = menu(state, &mut view, connections, tabs);
        return Ok(view.finish("TablePlus", root, state));
    }
    let (connections, tabs) = match data {
        Ok(data) => data,
        Err(error) => {
            let settings = view.action("empty", "Open Extension Preferences", "settings", "");
            let mut message = empty("Could not load TablePlus connections", &error);
            message["props"]["actionIds"] = json!([settings]);
            return Ok(view.finish(
                "Search Databases",
                list("Filter connections…", state, vec![message]),
                state,
            ));
        }
    };
    let drivers: BTreeSet<_> = connections
        .iter()
        .map(|connection| connection.driver.as_str())
        .filter(|driver| !driver.is_empty())
        .collect();
    let filter = text(state, "driver");
    let filter = if drivers.contains(filter) { filter } else { "" };
    let filter_action = view.bind("connections", "driver", "");
    let dropdown = node("List.Dropdown", json!({"tooltip":"Driver","value":filter,"actionId":filter_action}),
        std::iter::once("").chain(drivers.iter().copied()).map(|driver| {
            node("List.Dropdown.Item", json!({"title":if driver.is_empty() {"All drivers"} else {driver},"value":driver}), vec![])
        }).collect());
    let settings = view.action("list", "Open Extension Preferences", "settings", "");
    let mut groups: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for connection in &connections {
        let search_group = if pref_bool(state, "searchByGroupName", false) {
            &connection.group
        } else {
            ""
        };
        if (!filter.is_empty() && filter != connection.driver)
            || !matches_query(
                text(state, "query"),
                &[
                    &connection.name,
                    &connection.subtitle,
                    &connection.driver,
                    &connection.environment,
                    search_group,
                ],
            )
        {
            continue;
        }
        let mut routes = actions(
            &mut view,
            connection,
            tabs,
            pref(state, "defaultAction") == "tab",
        );
        routes.push(settings.clone());
        let mut row = item(
            &connection.id,
            &connection.name,
            &connection.subtitle,
            routes,
        );
        row["props"]["icon"] = json!(ICON);
        let mut tags = vec![];
        if pref_bool(state, "showConnectionDriver", true) && !connection.driver.is_empty() {
            tags.push(json!({"tag":connection.driver}));
        }
        if !connection.environment.is_empty() {
            tags.push(json!({"tag":connection.environment}));
        }
        row["props"]["accessories"] = json!(tags);
        groups.entry(&connection.group).or_default().push(row);
    }
    let mut rows: Vec<_> = groups
        .into_iter()
        .map(|(group, rows)| section(group, rows))
        .collect();
    if rows.is_empty() {
        let mut message = empty(
            "No matching connections",
            "Add a connection in TablePlus or change the filters.",
        );
        message["props"]["icon"] = json!("resources/no-view.png");
        message["props"]["actionIds"] = json!([settings]);
        rows.push(message);
    }
    let mut root = list("Filter connections…", state, rows);
    root["props"]["searchBarAccessory"] = dropdown;
    Ok(view.finish("Search Databases", root, state))
}
