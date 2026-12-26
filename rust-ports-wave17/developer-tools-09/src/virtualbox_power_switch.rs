//! Virtual machines of VirtualBox: a list, on, off and delete, through the user's `VBoxManage`.
use crate::kit::{self, changed, tag, text, After, App, Fault, Page, Row, View};
use crate::{places, process::{Job, Output, Trouble}};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const DOWNLOAD: (&str, &str) = ("Open the VirtualBox Website", "https://www.virtualbox.org/wiki/Downloads");

/// The names and ids that `VBoxManage list vms` prints, one `"name" {uuid}` per line. A name may
/// hold spaces, quotes and braces, so a line is read from its end.
fn machines(output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .filter_map(|line| {
            let (name, id) = line.trim().strip_suffix('}')?.rsplit_once('{')?;
            let name = name.trim().strip_prefix('"')?.strip_suffix('"')?;
            let id_ok = id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') && !id.starts_with('-');
            id_ok.then(|| (ui::clean_line(name, 300), id.to_owned()))
        })
        .collect()
}

fn manager() -> Result<PathBuf, Fault> {
    let folders = if cfg!(windows) {
        vec![places::on_system_drive("Program Files").join("Oracle").join("VirtualBox")]
    } else {
        vec![PathBuf::from("/Applications/VirtualBox.app/Contents/MacOS")]
    };
    places::program("VBoxManage", &folders).ok_or_else(|| {
        let message = "VBoxManage, the command-line program of VirtualBox, was not found. Install VirtualBox, then press Refresh.";
        Fault { settings: false, ..Fault::setup("VirtualBox Not Found", message, Some(DOWNLOAD)) }
    })
}

async fn manage(args: &[&str], seconds: u64) -> Result<Output, Fault> {
    let done = Job::new(&manager()?, args, &places::home()).seconds(seconds).run().await.map_err(|trouble| match trouble {
        Trouble::Start(why) => Fault::titled("VirtualBox Did Not Start", why),
        Trouble::Late(seconds) => Fault::titled("No Answer From VirtualBox", format!("VBoxManage did not finish within {seconds} seconds and was stopped. Refresh and look at the machine before trying again.")),
    })?;
    if done.success { Ok(done) } else { Err(Fault::titled("VirtualBox Reported a Problem", done.reason())) }
}

struct Machines;

impl App for Machines {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("machines", Value::Null)
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let all = machines(&manage(&["list", "vms"], 30).await?.stdout);
        let running = machines(&manage(&["list", "runningvms"], 30).await?.stdout);
        screen["machines"] = all.iter().map(|(name, id)| json!({"name": name, "id": id, "on": running.iter().any(|(_, other)| other == id)})).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, kit::array(&screen["machines"]).iter(), |vm| text(vm, "name").to_owned());
        let mut rows = vec![];
        for vm in found {
            let on = vm["on"] == true;
            let mut actions = if on { vec![view.action("Turn Off", "off", vm.clone())] } else { vec![view.action("Turn On", "on", vm.clone())] };
            if !on {
                actions.push(kit::danger(view, "Delete VM", "delete", vm.clone()));
            }
            actions.push(kit::refresh(view));
            let state = if on { tag("Running", "green") } else { tag("Not Running", "red") };
            rows.push(Row { id: text(vm, "id"), title: text(vm, "name"), icon: kit::icon("▦", "blue"), accessories: vec![state], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let ids = [kit::refresh(view)];
            rows.push(kit::nothing(screen, "No Virtual Machines", "Machines you create in VirtualBox appear here.", &ids));
        }
        Page::new("VirtualBox", kit::searchable(screen, "Search virtual machines", hidden, rows))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        let (id, name) = (text(&data, "id"), text(&data, "name"));
        match verb {
            "on" => {
                manage(&["startvm", id], 120).await?;
                changed("Turned On", name)
            }
            "off" => {
                let message = format!("“{name}” is switched off at once, as if its power cable were pulled. Unsaved work inside it is lost.\n\nID: {id}");
                if !kit::confirm(ctx, "Turn Off This Virtual Machine?", &message, "Turn Off").await? {
                    return Ok(After::Stay);
                }
                manage(&["controlvm", id, "poweroff"], 60).await?;
                changed("Turned Off", name)
            }
            "delete" => {
                let message = format!("“{name}” is removed from VirtualBox, and all its files are deleted as well: its virtual disks with everything on them, its snapshots, saved states and logs. This cannot be undone.\n\nID: {id}");
                if !kit::confirm(ctx, "Delete This Virtual Machine and Its Disks?", &message, "Delete With Disks").await? {
                    return Ok(After::Stay);
                }
                manage(&["unregistervm", id, "--delete"], 120).await?;
                changed("Deleted", name)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Machines, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_with_spaces_quotes_and_braces_are_read() {
        let id = "8b8dfa5e-1f0c-4d4a-9f0e-0c9b0e1f2a3b";
        let output = format!("\"Тест 🚀 {{old}} \"x\"\" {{{id}}}\r\n\"plain\" {{{id}}}\nWARNING: something\n\"bad\" {{--delete}}\n\n");
        assert_eq!(machines(&output), [("Тест 🚀 {old} \"x\"".to_owned(), id.to_owned()), ("plain".into(), id.into())]);
        assert_eq!(machines(""), []);
    }
}
