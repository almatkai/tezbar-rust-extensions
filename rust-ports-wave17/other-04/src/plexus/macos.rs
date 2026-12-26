//! Ports and programs of macOS, read with its own `lsof` and `ps`.
use super::{Listener, Program};
use crate::{kit::{self, Fault}, process::Job};
use std::{collections::HashMap, path::Path, time::Duration};

const PS: &str = "/bin/ps";
const LSOF: &str = "/usr/sbin/lsof";

async fn output(program: &str, args: &[&str]) -> Result<String, Fault> {
    // `lsof` ends with an error when it finds nothing, so only the output counts.
    Ok(Job::new(Path::new(program), args, Path::new("/")).set("LC_ALL", "C").seconds(15).run().await?.stdout)
}

pub async fn listeners() -> Result<Vec<Listener>, Fault> {
    Ok(read_listeners(&output(LSOF, &["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpn"]).await?))
}

/// Reads lines such as `p123` for a process and `n127.0.0.1:3000` for each of its addresses.
fn read_listeners(raw: &str) -> Vec<Listener> {
    let (mut pid, mut found) = (0, vec![]);
    for line in raw.lines() {
        if let Some(id) = line.strip_prefix('p') {
            pid = id.parse().unwrap_or(0);
        } else if let Some(port) = line.strip_prefix('n').and_then(|name| name.rsplit(':').next()?.parse().ok()) {
            found.push(Listener { port, pid, distro: None, program: None });
        }
    }
    found
}

/// The start time is always 24 characters, for example `Fri Dec 25 10:11:12 2026`. The user id
/// and the command line follow.
fn read_program(raw: &str, path: &str, folder: &str, own: Option<u32>) -> Option<Program> {
    let line = raw.lines().next()?.trim();
    let mut words = line.split_whitespace();
    let started = words.by_ref().take(5).collect::<Vec<_>>().join(" ");
    let user: u32 = words.next()?.parse().ok()?;
    let command = words.collect::<Vec<_>>().join(" ");
    let path = path.trim();
    let name = path.rsplit('/').next().unwrap_or(path).to_owned();
    let system = ["/System/", "/usr/libexec/", "/usr/sbin/", "/sbin/", "/Library/Apple/"].iter().any(|folder| path.starts_with(folder));
    let guard = if system {
        Some(format!("{name} is part of macOS and has to keep running."))
    } else if own != Some(user) {
        Some(format!("{name} belongs to another user of this Mac or to macOS."))
    } else {
        None
    };
    Some(Program { name, started, command, folder: folder.to_owned(), guard })
}

fn read_folder(raw: &str) -> &str {
    raw.lines().find_map(|line| line.strip_prefix('n')).filter(|folder| folder.starts_with('/')).unwrap_or_default()
}

async fn program(pid: u32) -> Option<(u32, Program)> {
    let (id, me) = (pid.to_string(), std::process::id().to_string());
    let about = ["-ww", "-p", &id, "-o", "lstart=", "-o", "uid=", "-o", "command="];
    let (path, folder, own) = (["-ww", "-p", &id, "-o", "comm="], ["-a", "-p", &id, "-d", "cwd", "-Fn"], ["-p", &me, "-o", "uid="]);
    let (about, path, folder, own) = tokio::join!(output(PS, &about), output(PS, &path), output(LSOF, &folder), output(PS, &own));
    let own = own.ok().and_then(|own| own.trim().parse().ok());
    let mut found = read_program(&about.ok()?, &path.ok()?, read_folder(&folder.unwrap_or_default()), own)?;
    if pid == std::process::id() || pid <= 1 {
        found.guard = Some("This program has to keep running.".into());
    }
    Some((pid, found))
}

pub async fn programs(pids: Vec<u32>) -> HashMap<u32, Program> {
    kit::fan_out(pids, 8, program).await.into_iter().flatten().collect()
}

/// Asks the program to end. The caller has just checked that it is the right one; the start time
/// is compared once more right before the signal.
pub async fn end(pid: u32, started: &str, _: Option<&str>) -> Result<(), Fault> {
    let id = pid.to_string();
    let question = ["-p", &id, "-o", "lstart="];
    let begun = || output(PS, &question);
    let same = |said: String| said.split_whitespace().collect::<Vec<_>>().join(" ") == started;
    if !same(begun().await?) {
        return Err(Fault::titled("Nothing Was Ended", format!("Process {pid} is a different program now.")));
    }
    let done = Job::new(Path::new("/bin/kill"), &["-TERM", &id], Path::new("/")).seconds(10).run().await?;
    if !done.success {
        return Err(Fault::titled("Could Not End the Program", done.reason()));
    }
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if !same(begun().await?) {
            return Ok(());
        }
    }
    Err(Fault::titled("The Program Is Still Running", "It was asked to end and may need a moment. Refresh the list."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listeners_are_read() {
        let found = read_listeners("p12\nf5\nn127.0.0.1:3000\nf6\nn[::1]:3000\np13\nn*:8080\nn*:*\n");
        assert_eq!(found.iter().map(|one| (one.port, one.pid)).collect::<Vec<_>>(), [(3000, 12), (3000, 12), (8080, 13)]);
        assert!(read_listeners("junk\np\nnx").is_empty());
    }

    #[test]
    fn programs_are_read_and_guarded() {
        let line = "Fri Dec 25 10:11:12 2026   501 node /Users/a/my shop/server.js\n";
        let found = read_program(line, "/opt/homebrew/bin/node\n", "/Users/a", Some(501)).unwrap();
        assert_eq!((found.name.as_str(), found.started.as_str(), found.command.as_str(), &found.guard), ("node", "Fri Dec 25 10:11:12 2026", "node /Users/a/my shop/server.js", &None));
        assert!(read_program(line, "/opt/homebrew/bin/node", "", Some(502)).unwrap().guard.is_some());
        assert!(read_program(line, "/opt/homebrew/bin/node", "", None).unwrap().guard.is_some());
        assert!(read_program(line, "/System/Library/CoreServices/ControlCenter.app/Contents/MacOS/ControlCenter", "", Some(501)).unwrap().guard.unwrap().contains("macOS"));
        assert_eq!((read_program("", "", "", Some(501)), read_folder("p1\nfcwd\nn/Users/ж\n"), read_folder("p1\n")), (None, "/Users/ж", ""));
    }
}
