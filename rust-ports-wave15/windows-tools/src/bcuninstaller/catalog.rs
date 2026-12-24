//! The list of applications that BC Uninstaller exports, and the lists it takes back.
use serde::{Deserialize, Serialize};
use serde_json::json;

/// What an application is recognised by. BC Uninstaller can compare exactly these texts.
/// The first ones are always used; the last two only when the others fit several applications.
const FIELDS: [&str; 6] = ["RegistryKeyName", "DisplayName", "Publisher", "DisplayVersion", "InstallLocation", "UninstallString"];
const ALWAYS: usize = 4;

type Conditions = Vec<(String, String)>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct App {
    /// All fields together. Equal for two applications that nothing tells apart.
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub location: String,
    pub quiet: bool,
    /// `None` when a filter would also hit another application.
    pub filter: Option<Conditions>,
}

/// Whether BC Uninstaller would find an entry with these conditions. It ignores a condition when
/// the entry has no such text, and it ignores case.
fn hits(conditions: &[(String, String)], entry: &[String; 6]) -> bool {
    let mut tested = false;
    for (field, wanted) in conditions {
        let own = FIELDS.iter().position(|known| known == field).map_or("", |at| entry[at].as_str());
        if !own.is_empty() {
            tested = true;
            if own.to_lowercase() != wanted.to_lowercase() {
                return false;
            }
        }
    }
    tested
}

fn filter(entry: &[String; 6], all: &[[String; 6]]) -> Option<Conditions> {
    (ALWAYS..=FIELDS.len()).find_map(|count| {
        let used = FIELDS.iter().zip(entry).take(count).filter(|(_, value)| !value.is_empty());
        let conditions: Conditions = used.map(|(field, value)| ((*field).to_owned(), value.clone())).collect();
        (all.iter().filter(|other| hits(&conditions, other)).count() == 1).then_some(conditions)
    })
}

/// Reads an export. Protected parts, system components and updates are left out, as BC Uninstaller
/// does by default, but still count when a filter is checked.
pub fn parse(xml: &str) -> Result<Vec<App>, String> {
    let document = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}')).map_err(|_| "BC Uninstaller wrote a list that cannot be read")?;
    let entries: Vec<_> = document.descendants().filter(|n| n.has_tag_name("ApplicationUninstallerEntry")).collect();
    let text = |entry: &roxmltree::Node, name: &str| {
        let child = entry.children().find(|n| n.has_tag_name(name));
        child.and_then(|n| n.text()).unwrap_or_default().to_owned()
    };
    let all: Vec<[String; 6]> = entries
        .iter()
        .map(|entry| {
            let mut fields = FIELDS.map(|name| text(entry, name));
            if fields[1].is_empty() {
                fields[1] = text(entry, "RawDisplayName");
            }
            fields
        })
        .collect();
    let mut apps = vec![];
    for (entry, fields) in entries.iter().zip(&all) {
        let yes = |name: &str| text(entry, name).trim().eq_ignore_ascii_case("true");
        if yes("IsProtected") || yes("SystemComponent") || yes("IsUpdate") {
            continue;
        }
        let name = fields[1].trim();
        let name = if name.is_empty() { fields[0].trim() } else { name };
        apps.push(App {
            id: json!(fields).to_string(),
            name: if name.is_empty() { "Unnamed application".into() } else { name.to_owned() },
            publisher: fields[2].trim().to_owned(),
            version: fields[3].trim().to_owned(),
            location: fields[4].trim().to_owned(),
            quiet: !text(entry, "QuietUninstallString").trim().is_empty() || text(entry, "UninstallerKind") == "Msiexec",
            filter: filter(fields, &all),
        });
    }
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.version.clone()));
    Ok(apps)
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r')) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push_str(&format!("&#{};", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The uninstall list for the chosen applications, in UTF-16 as BC Uninstaller writes it.
pub fn uninstall_list(apps: &[App]) -> Vec<u8> {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-16\"?>\r\n<UninstallList>\r\n<Filters>\r\n");
    for app in apps {
        // An application without a filter is never written: an empty filter could hit others.
        let Some(conditions) = app.filter.as_ref().filter(|list| !list.is_empty()) else { continue };
        xml.push_str(&format!("<Filter>\r\n<Name>{}</Name>\r\n<Exclude>false</Exclude>\r\n<ComparisonEntries>\r\n", escape(&app.name)));
        for (field, value) in conditions {
            xml.push_str(&format!(
                "<FilterCondition><InvertResults>false</InvertResults><ComparisonMethod>Equals</ComparisonMethod>\
                 <FilterText>{}</FilterText><TargetPropertyId>{field}</TargetPropertyId><Enabled>true</Enabled></FilterCondition>\r\n",
                escape(value)
            ));
        }
        xml.push_str("</ComparisonEntries>\r\n<Enabled>true</Enabled>\r\n</Filter>\r\n");
    }
    xml.push_str("</Filters>\r\n<Enabled>true</Enabled>\r\n</UninstallList>\r\n");
    [0xfeff].into_iter().chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(fields: &[(&str, &str)]) -> String {
        let body: String = fields.iter().map(|(name, value)| format!("<{name}>{}</{name}>", escape(value))).collect();
        format!("<ApplicationUninstallerEntry>{body}</ApplicationUninstallerEntry>")
    }

    fn export(entries: &[String]) -> String {
        format!("\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?><ApplicationEntrySerializer><Items>{}</Items></ApplicationEntrySerializer>", entries.concat())
    }

    #[test]
    fn an_export_is_read() {
        let apps = parse(&export(&[
            entry(&[("DisplayName", "Zed & Co <x>"), ("DisplayVersion", "1.0"), ("RegistryKeyName", "zed"), ("QuietUninstallString", "z /S")]),
            entry(&[("RawDisplayName", "Блокнот 🚀"), ("Publisher", " Я ")]),
            entry(&[("DisplayName", "Hidden"), ("SystemComponent", "true")]),
            entry(&[("DisplayName", "Part"), ("IsProtected", "True")]),
            entry(&[("DisplayName", "KB1"), ("IsUpdate", "true")]),
            entry(&[]),
        ]))
        .unwrap();
        let names: Vec<_> = apps.iter().map(|a| (a.name.as_str(), a.quiet, a.filter.is_some())).collect();
        assert_eq!(names, [("Unnamed application", false, false), ("Zed & Co <x>", true, true), ("Блокнот 🚀", false, true)]);
        assert_eq!(apps[2].publisher, "Я");
        assert!(parse("").is_err() && parse("<a>").is_err());
        assert_eq!(parse("<a/>").unwrap(), []);
    }

    #[test]
    fn a_filter_never_hits_a_second_application() {
        let twin = [("DisplayName", "Twin"), ("DisplayVersion", "1")];
        let apps = parse(&export(&[
            entry(&[("DisplayName", "Tool"), ("InstallLocation", r"C:\a")]),
            entry(&[("DisplayName", "TOOL"), ("InstallLocation", r"C:\b")]),
            entry(&twin),
            entry(&twin),
            // Without a version of its own, this one would be hit by a filter for "Pro 2".
            entry(&[("DisplayName", "Pro"), ("SystemComponent", "true")]),
            entry(&[("DisplayName", "Pro"), ("DisplayVersion", "2")]),
        ]))
        .unwrap();
        let of = |name: &str| apps.iter().filter(|a| a.name == name).map(|a| a.filter.as_ref().map(Vec::len)).collect::<Vec<_>>();
        assert_eq!((of("Tool"), of("TOOL")), (vec![Some(2)], vec![Some(2)]));
        assert_eq!((of("Twin"), of("Pro")), (vec![None, None], vec![None]));
    }

    #[test]
    fn an_uninstall_list_names_only_what_was_chosen() {
        let mut apps = parse(&export(&[entry(&[("DisplayName", "A & \"B\" я"), ("RegistryKeyName", "{1}")]), entry(&[("DisplayName", "C")])])).unwrap();
        apps[1].filter = None;
        let bytes = uninstall_list(&apps);
        let units: Vec<u16> = bytes.chunks(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        let text = String::from_utf16(&units).unwrap();
        let document = roxmltree::Document::parse(text.trim_start_matches('\u{feff}')).unwrap();
        let all = |name: &str| document.descendants().filter(|n| n.has_tag_name(name)).filter_map(|n| n.text()).collect::<Vec<_>>();
        assert_eq!(all("Name"), ["A & \"B\" я"]);
        assert_eq!(all("FilterText"), ["{1}", "A & \"B\" я"]);
        assert_eq!(all("TargetPropertyId"), ["RegistryKeyName", "DisplayName"]);
    }
}
