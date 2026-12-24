//! Single Disk Eject: external disks, and safely removing one of them.
//!
//! The disk that runs the system is never offered. When it cannot be told apart from the
//! others, nothing is offered at all.
use crate::shared::{blocking, confirm, with_notice};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

#[cfg(all(windows, feature = "fixture-network"))]
#[path = "single_disk_eject/fake.rs"]
mod system;
#[cfg(any(target_os = "macos", test))]
#[path = "single_disk_eject/macos.rs"]
mod macos;
/// Test builds use the same code with stand-ins for the system's programs and disks.
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(all(windows, not(feature = "fixture-network")))]
#[path = "single_disk_eject/windows.rs"]
mod system;

/// A mounted volume, as the system describes it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Volume {
    /// `E:` on Windows, the name below `/Volumes` on macOS.
    mount: String,
    label: String,
    /// Tells this volume from another one that later gets the same mount.
    identity: String,
    /// The physical disks it is on.
    disks: BTreeSet<u64>,
    /// Removable, or connected from outside.
    external: bool,
    /// The running system is on this volume.
    system: bool,
}

impl Volume {
    fn title(&self) -> String {
        if self.mount == self.label {
            return self.label.clone();
        }
        let label = if self.label.trim().is_empty() { "Removable Drive" } else { &self.label };
        format!("{} ({label})", self.mount)
    }
}

/// The volumes a person may eject.
fn offered(volumes: Vec<Volume>) -> Result<Vec<Volume>, String> {
    let system: BTreeSet<u64> =
        volumes.iter().filter(|v| v.system).flat_map(|v| v.disks.iter().copied()).collect();
    if system.is_empty() {
        return Err("The system disk could not be identified, so no disk is offered.".into());
    }
    Ok(volumes
        .into_iter()
        .filter(|v| v.external && !v.system && !v.disks.is_empty() && v.disks.is_disjoint(&system))
        .collect())
}

/// The preference is a comma-separated list. macOS compares whole names; on Windows a part
/// of `E: (Label)` is enough, so both the letter and the label work.
fn ignored(title: &str, preference: &str, whole: bool) -> bool {
    preference
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .any(|name| if whole { title == name } else { title.contains(name) })
}

/// Other volumes that leave together with this one.
fn companions(volume: &Volume, all: &[Volume]) -> Vec<String> {
    all.iter()
        .filter(|other| other.mount != volume.mount && !other.disks.is_disjoint(&volume.disks))
        .map(Volume::title)
        .collect()
}

/// Looks at the disks again, and ejects only the volume the user agreed to.
fn eject(agreed: &Volume) -> Result<(), String> {
    let now = offered(system::volumes()?)?;
    if !now.contains(agreed) {
        return Err(format!("{} has changed or is gone. Nothing was ejected.", agreed.title()));
    }
    system::eject(agreed)
}

async fn show(state: &mut Value, preference: &str) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let listed = blocking(|| offered(system::volumes()?)).await;
    let children = match listed {
        Err(error) => vec![ui::empty("List.EmptyView", "Could not list the disks", &error, &[refresh])],
        Ok(all) => {
            let shown: Vec<_> = all
                .iter()
                .filter(|v| !ignored(&v.title(), preference, cfg!(target_os = "macos")))
                .collect();
            if shown.is_empty() {
                let text = if all.is_empty() {
                    "Connect a USB drive, a memory card or an external disk."
                } else {
                    "Every connected disk is on the Ignored Volumes list."
                };
                vec![ui::empty("List.EmptyView", "No disks to eject", text, &[refresh])]
            } else {
                shown
                    .into_iter()
                    .map(|volume| {
                        let data = json!({
                            "mount": volume.mount, "identity": volume.identity,
                        });
                        let actions = vec![view.action("Eject Volume", "eject", data), refresh.clone()];
                        let title = ui::clean_line(&volume.title(), 200);
                        ui::list_item(&volume.mount, &title, "Select to eject", None, actions)
                    })
                    .collect()
            }
        }
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter volumes by name"}), children);
    let mut reply = view.finish(state, "Eject Disk", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn ask_and_eject(
    ctx: &ExtensionContext,
    state: &mut Value,
    preference: &str,
    data: &Value,
) -> CoreResult {
    let all = match blocking(|| offered(system::volumes()?)).await {
        Ok(all) => all,
        Err(reason) => return Ok(with_notice(show(state, preference).await, Err(reason))),
    };
    let chosen = all.iter().find(|v| data["mount"] == v.mount && data["identity"] == v.identity);
    let Some(volume) = chosen.cloned() else {
        let gone = Err("That disk is no longer connected. Nothing was ejected.".into());
        return Ok(with_notice(show(state, preference).await, gone));
    };
    let title = volume.title();
    let mut message = "Finish copying and close its files first.".to_owned();
    if cfg!(target_os = "macos") {
        message.push_str(" Every volume on the same disk leaves with it.");
    }
    let others = companions(&volume, &all);
    if !others.is_empty() {
        message.push_str(&format!(" These are on the same disk and leave with it: {}.", others.join(", ")));
    }
    if !confirm(ctx, &format!("Eject {title}?"), &message, "Eject").await? {
        return Ok(sdk::unchanged());
    }
    let outcome = blocking(move || eject(&volume)).await;
    let outcome = outcome
        .map(|()| format!("Ejected {title}. You can unplug it."))
        .map_err(|reason| format!("{title} was not ejected. {reason}"));
    Ok(with_notice(show(state, preference).await, outcome))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preference = ui::text(&payload["preferences"], "ignoredVolumes");
    match op {
        "extension:run-command" => Ok(show(state, preference).await),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "eject" => {
                ask_and_eject(ctx, state, preference, &data).await
            }
            _ => Ok(show(state, preference).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(mount: &str, label: &str, disk: u64, external: bool, system: bool) -> Volume {
        Volume {
            mount: mount.into(),
            label: label.into(),
            identity: format!("id-{mount}"),
            disks: BTreeSet::from([disk]),
            external,
            system,
        }
    }

    #[test]
    fn the_system_disk_is_never_offered() {
        let all = vec![
            // Windows can run from a USB disk. Then every volume on it stays.
            volume("C:", "Windows", 1, true, true),
            volume("D:", "Same disk", 1, true, false),
            volume("F:", "Internal", 2, false, false),
            volume("G:", "Stick", 3, true, false),
        ];
        let mounts: Vec<_> = offered(all.clone()).unwrap().into_iter().map(|v| v.mount).collect();
        assert_eq!(mounts, ["G:"]);
        assert!(offered(all[1..].to_vec()).is_err(), "no system disk known");
        let unknown = Volume { disks: BTreeSet::new(), ..all[0].clone() };
        assert!(offered(vec![unknown, all[3].clone()]).is_err(), "system disk number unknown");
    }

    #[test]
    fn titles_and_ignored_names() {
        assert_eq!(volume("E:", "Копия 🙂", 1, true, false).title(), "E: (Копия 🙂)");
        assert_eq!(volume("E:", " ", 1, true, false).title(), "E: (Removable Drive)");
        assert_eq!(volume("Disk", "Disk", 1, true, false).title(), "Disk");
        assert!(ignored("E: (Backup)", "Photos , Backup", false));
        assert!(ignored("E: (Backup)", "E:", false) && !ignored("E: (Backup)", " , ", false));
        assert!(ignored("Backup", "Backup", true) && !ignored("Backup 2", "Backup", true));
    }

    #[test]
    fn volumes_on_the_same_disk_are_named() {
        let all = [volume("E:", "One", 3, true, false), volume("F:", "Two", 3, true, false),
            volume("G:", "Three", 4, true, false)];
        assert_eq!(companions(&all[0], &all), ["F: (Two)"]);
        assert!(companions(&all[2], &all).is_empty());
    }

    #[test]
    fn mac_folders_that_are_not_disks_are_skipped() {
        assert!(macos::is_disk("My Drive") && macos::is_disk("Диск"));
        assert!(!macos::is_disk("com.apple.TimeMachine.localsnapshots") && !macos::is_disk(".hidden"));
    }

    /// Lists the real disks without touching one.
    #[cfg(windows)]
    #[test]
    fn windows_identifies_its_own_disk() {
        let all = system::volumes().unwrap();
        let system: Vec<_> = all.iter().filter(|v| v.system).collect();
        assert_eq!(system.len(), 1);
        assert!(!system[0].disks.is_empty() && !system[0].identity.is_empty());
        let mount = system[0].mount.clone();
        assert!(offered(all).unwrap().iter().all(|v| v.mount != mount));
    }
}
