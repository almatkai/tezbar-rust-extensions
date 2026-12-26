//! Ports and programs of Windows from its own tables, and those of Linux distributions (WSL).
use super::{Listener, Program};
use crate::{kit::{self, Fault}, places, process::Job};
use std::{
    collections::HashMap,
    ffi::c_void,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};
use windows_sys::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation},
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME, NO_ERROR, UNICODE_STRING, WAIT_OBJECT_0},
        NetworkManagement::IpHelper::{GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER},
        Networking::WinSock::{AF_INET, AF_INET6},
        System::Threading::{
            GetProcessTimes, IsProcessCritical, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
            PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        },
    },
};

/// Windows stops working, or restarts, without these.
const NEEDED: [&str; 12] = [
    "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "lsaiso.exe", "svchost.exe", "fontdrvhost.exe",
    "dwm.exe", "explorer.exe", "wslrelay.exe",
];

/// Lists what listens in a distribution: port, process, start time, folder, name and command line
/// between tabs. It is the same text every time; nothing is ever inserted into it.
const LISTING: &str = r#"PATH=/usr/sbin:/usr/bin:/sbin:/bin:$PATH
ss -H -ltnp 2>/dev/null | while read -r _ _ _ address _ users; do
  pid=${users#*pid=}; pid=${pid%%,*}
  case $pid in ''|*[!0-9]*) continue;; esac
  start=$(cut -d')' -f2- /proc/$pid/stat 2>/dev/null | cut -d' ' -f21)
  folder=$(readlink /proc/$pid/cwd 2>/dev/null | tr '\t\n' '  ')
  name=$(tr '\t\n' '  ' 2>/dev/null </proc/$pid/comm)
  command=$(tr '\0\t\n' '   ' 2>/dev/null </proc/$pid/cmdline)
  printf '%s\t%s\t%s\t%s\t%s\t%s\n' "${address##*:}" "$pid" "$start" "$folder" "$name" "$command"
done"#;

/// Ends process `$1` when it still is the one that started at `$2`.
const ENDING: &str = r#"start=$(cut -d')' -f2- "/proc/$1/stat" | cut -d' ' -f21); [ "$start" = "$2" ] && kill "$1""#;

/// Reads one table of the system: a row count followed by the rows.
fn table<R: Copy>(family: u32) -> Result<Vec<R>, Fault> {
    let mut buffer: Vec<u32> = vec![];
    // The table can grow between asking for its size and reading it.
    for _ in 0..8 {
        let mut size = u32::try_from(buffer.len() * 4).unwrap_or(u32::MAX);
        let into: *mut c_void = if buffer.is_empty() { null_mut() } else { buffer.as_mut_ptr().cast() };
        // SAFETY: `into` is either null or a buffer of `size` bytes.
        match unsafe { GetExtendedTcpTable(into, &mut size, 0, family, TCP_TABLE_OWNER_PID_LISTENER, 0) } {
            NO_ERROR => {
                let Some((&count, rows)) = buffer.split_first() else { return Ok(vec![]) };
                let room = std::mem::size_of_val(rows) / size_of::<R>();
                let first = rows.as_ptr().cast::<R>();
                // SAFETY: `room` keeps every row inside the buffer that Windows filled, and both
                // row types are plain integers.
                return Ok((0..room.min(count as usize)).map(|index| unsafe { first.add(index).read_unaligned() }).collect());
            }
            ERROR_INSUFFICIENT_BUFFER => buffer = vec![0; size as usize / 4 + 1024],
            code => return Err(Fault::titled("Could Not Read the Ports", format!("Windows reported error {code}."))),
        }
    }
    Err(Fault::titled("Could Not Read the Ports", "They keep changing. Try again."))
}

fn windows_listeners() -> Result<Vec<Listener>, Fault> {
    // The low 16 bits hold the port in network byte order.
    let one = |raw: u32, pid| Listener { port: u16::from_be(raw as u16), pid, distro: None, program: None };
    let mut all: Vec<Listener> = table::<MIB_TCPROW_OWNER_PID>(AF_INET.into())?.iter().map(|row| one(row.dwLocalPort, row.dwOwningPid)).collect();
    all.extend(table::<MIB_TCP6ROW_OWNER_PID>(AF_INET6.into())?.iter().map(|row| one(row.dwLocalPort, row.dwOwningPid)));
    Ok(all)
}

async fn wsl(args: &[&str]) -> Result<String, Fault> {
    let program = places::system_root().join("System32").join("wsl.exe");
    if !program.is_file() {
        return Ok(String::new());
    }
    let done = Job::new(&program, args, &places::system_root()).set("WSL_UTF8", "1").seconds(12).run().await?;
    if done.success { Ok(done.stdout) } else { Err(Fault::titled("The Distribution Did Not Answer", done.reason().replace('\0', ""))) }
}

/// Names of distributions; older versions of WSL write them as UTF-16.
fn read_distros(raw: &str) -> Vec<String> {
    let plain = raw.replace(['\0', '\u{fffd}', '\u{feff}'], "");
    plain.lines().map(str::trim).filter(|name| !name.is_empty() && !name.starts_with('-') && name.len() <= 200).take(20).map(str::to_owned).collect()
}

fn read_linux(raw: &str, distro: &str) -> Vec<Listener> {
    let read = |line: &str| {
        let mut parts = line.splitn(6, '\t');
        let (port, pid, started) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.to_owned());
        let (folder, name, command) = (parts.next()?, parts.next()?.trim().to_owned(), parts.next().unwrap_or_default().trim().to_owned());
        let guard = (pid <= 1 || name.starts_with("systemd") || started.is_empty()).then(|| format!("{name} is part of {distro} and has to keep running."));
        let folder = format!(r"\\wsl.localhost\{distro}{}", folder.trim().replace('/', r"\"));
        Some(Listener { port, pid, distro: Some(distro.to_owned()), program: Some(Program { name, started, command, folder, guard }) })
    };
    raw.lines().filter_map(read).collect()
}

async fn linux_listeners() -> Vec<Listener> {
    // Without WSL, or when a distribution does not answer, the ports of Windows are still shown.
    let distros = read_distros(&wsl(&["--list", "--running", "--quiet"]).await.unwrap_or_default());
    let ask = |distro: String| async move { read_linux(&wsl(&["-d", &distro, "-e", "sh", "-c", LISTING]).await.unwrap_or_default(), &distro) };
    kit::fan_out(distros, 4, ask).await.into_iter().flatten().collect()
}

pub async fn listeners() -> Result<Vec<Listener>, Fault> {
    let (windows, linux) = tokio::join!(kit::blocking(windows_listeners), linux_listeners());
    let mut all = windows?;
    all.extend(linux);
    Ok(all)
}

fn open(pid: u32, access: u32) -> Option<OwnedHandle> {
    // SAFETY: takes no pointers; a handle that is not null is owned here from now on.
    unsafe {
        let raw = OpenProcess(access, 0, pid);
        (!raw.is_null()).then(|| OwnedHandle::from_raw_handle(raw))
    }
}

fn started(process: &OwnedHandle) -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: a live handle and four valid places to write to.
    let ok = unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) };
    (ok != 0).then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

/// Errs on the safe side: a process that Windows does not describe counts as needed.
fn critical(process: &OwnedHandle) -> bool {
    let mut flag = 0;
    // SAFETY: a live handle and a valid place to write to.
    let ok = unsafe { IsProcessCritical(process.as_raw_handle(), &mut flag) };
    ok == 0 || flag != 0
}

fn path(process: &OwnedHandle) -> Option<String> {
    let mut buffer = vec![0_u16; 32 * 1024];
    let mut size = u32::try_from(buffer.len()).ok()?;
    // SAFETY: a live handle and a buffer of `size` characters.
    let ok = unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut size) };
    (ok != 0).then(|| String::from_utf16_lossy(buffer.get(..size as usize).unwrap_or_default()))
}

fn command(process: &OwnedHandle) -> Option<String> {
    // Of u64, because the answer starts with a structure that holds a pointer. A command line has
    // at most 32,767 characters.
    let mut buffer = vec![0_u64; 9 * 1024];
    let bytes = buffer.len() * 8;
    let mut size = 0;
    // SAFETY: a live handle, and a buffer of `bytes` bytes that outlives the call.
    let status = unsafe { NtQueryInformationProcess(process.as_raw_handle(), ProcessCommandLineInformation, buffer.as_mut_ptr().cast(), u32::try_from(bytes).ok()?, &mut size) };
    if status != 0 {
        return None;
    }
    // SAFETY: on success the buffer, which is large enough and aligned, starts with this structure.
    let text = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read() };
    let start = (text.Buffer as usize).checked_sub(buffer.as_ptr() as usize)?;
    let length = usize::from(text.Length);
    if start % 2 != 0 || start.checked_add(length)? > bytes {
        return None;
    }
    // SAFETY: the characters lie inside the buffer, as just checked, and are aligned for u16.
    let units = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u16>().add(start / 2), length / 2) };
    Some(String::from_utf16_lossy(units))
}

fn look_at(pid: u32) -> Program {
    let hidden = |name: String| Program { guard: Some(format!("{name} belongs to Windows or was started as administrator, so Tezbar leaves it alone.")), name, ..Program::default() };
    if pid <= 4 {
        return hidden("Windows".into());
    }
    let Some(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return hidden(format!("Process {pid}")) };
    let name = path(&process).and_then(|path| path.rsplit('\\').next().map(str::to_owned)).unwrap_or_else(|| format!("Process {pid}"));
    // Only a process that this user may end gets the action.
    let Some(begun) = started(&process).filter(|_| open(pid, PROCESS_TERMINATE).is_some()) else { return hidden(name) };
    let needed = pid == std::process::id() || critical(&process) || NEEDED.contains(&name.to_lowercase().as_str());
    let guard = needed.then(|| format!("{name} is part of Windows or of Tezbar and has to keep running."));
    Program { command: command(&process).unwrap_or_default(), started: begun.to_string(), folder: String::new(), name, guard }
}

pub async fn programs(pids: Vec<u32>) -> HashMap<u32, Program> {
    kit::blocking(move || Ok(pids.into_iter().map(|pid| (pid, look_at(pid))).collect())).await.unwrap_or_default()
}

/// Ends the process with this id and start time. Both checks and the end use one handle, so the id
/// cannot pass to another program in between.
fn terminate(pid: u32, expected: &str) -> Result<(), Fault> {
    let trouble = |message: &str| Err(Fault::titled("Nothing Was Ended", message));
    let Some(process) = open(pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) else {
        return trouble("The program has already ended, or Windows does not let Tezbar end it.");
    };
    if started(&process).is_none_or(|begun| begun.to_string() != expected) {
        return trouble("The process is a different program now.");
    }
    if critical(&process) {
        return trouble("Windows needs this process.");
    }
    // SAFETY: a live handle that was opened with the right to end the process.
    if unsafe { TerminateProcess(process.as_raw_handle(), 1) } == 0 {
        return trouble("Windows refused.");
    }
    // SAFETY: a live handle that was opened with the right to wait.
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 5000) } {
        WAIT_OBJECT_0 => Ok(()),
        _ => Err(Fault::titled("The Program Is Still Closing", "Refresh the list in a moment.")),
    }
}

pub async fn end(pid: u32, started: &str, distro: Option<&str>) -> Result<(), Fault> {
    if let Some(distro) = distro {
        return wsl(&["-d", distro, "-e", "sh", "-c", ENDING, "sh", &pid.to_string(), started]).await.map(|_| ());
    }
    let started = started.to_owned();
    kit::blocking(move || terminate(pid, &started)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_show_our_own_listeners() {
        let four = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let six = std::net::TcpListener::bind("[::1]:0").ok();
        let found = windows_listeners().unwrap();
        for port in [Some(&four), six.as_ref()].into_iter().flatten().map(|one| one.local_addr().unwrap().port()) {
            assert!(found.contains(&Listener { port, pid: std::process::id(), distro: None, program: None }), "{port}");
        }
    }

    #[test]
    fn programs_are_described_and_guarded() {
        let own = look_at(std::process::id());
        assert!(own.name.ends_with(".exe") && !own.started.is_empty() && own.guard.is_some(), "{own:?}");
        let first = std::env::args().next().unwrap();
        assert!(own.command.contains(first.rsplit(['\\', '/']).next().unwrap()), "{own:?}");
        assert!(look_at(4).guard.is_some() && look_at(0).guard.is_some());
    }

    /// Ends only a program that this test started itself.
    #[test]
    fn only_the_same_program_is_ended() {
        let ping = places::system_root().join("System32").join("PING.EXE");
        let mut child = std::process::Command::new(ping).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let about = look_at(child.id());
        assert_eq!((about.guard, about.name.to_lowercase().as_str()), (None, "ping.exe"));
        assert!(about.command.contains("-n 30 127.0.0.1"));
        assert!(terminate(child.id(), "1").is_err() && child.try_wait().unwrap().is_none());
        let done = terminate(child.id(), &about.started);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(done, Ok(()));
    }

    #[test]
    fn distributions_are_read() {
        assert_eq!(read_distros("\u{fffd}\u{fffd}U\0b\0u\0n\0t\0u\0\r\0\n\0"), ["Ubuntu"]);
        assert_eq!(read_distros("Debian\n\n-x\nКириллица\n"), ["Debian", "Кириллица"]);
        let found = read_linux("3000\t77\t1234\t/srv/shop\tnode\tnode server.js \n22\t1\t5\t/\tsystemd\t\nbroken\nx\ty\n", "Ubuntu");
        let program = found[0].program.clone().unwrap();
        assert_eq!((found.len(), found[0].port, found[0].pid, program.started.as_str(), program.folder.as_str()), (2, 3000, 77, "1234", r"\\wsl.localhost\Ubuntu\srv\shop"));
        assert!(program.guard.is_none() && found[1].program.as_ref().unwrap().guard.is_some());
    }
}
