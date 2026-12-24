//! The real port tables and processes, read from Windows without console tools.
use super::{Process, Socket};
use crate::win::{last_error, narrow, problem, Handle};
use std::{
    collections::HashMap,
    ffi::c_void,
    mem::size_of,
    net::{Ipv4Addr, Ipv6Addr},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, FILETIME, NO_ERROR, WAIT_OBJECT_0},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
        UDP_TABLE_OWNER_PID,
    },
    Networking::WinSock::{AF_INET, AF_INET6},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            GetProcessTimes, IsProcessCritical, OpenProcess, TerminateProcess, WaitForSingleObject,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        },
    },
};

/// Reads one IP Helper table: a row count followed by the rows.
fn table<R: Copy>(fetch: impl Fn(*mut c_void, *mut u32) -> u32) -> Result<Vec<R>, String> {
    let mut buffer: Vec<u32> = vec![];
    // The table can grow between asking for its size and reading it.
    for _ in 0..8 {
        let mut size = (buffer.len() * 4) as u32;
        let into = if buffer.is_empty() { null_mut() } else { buffer.as_mut_ptr().cast() };
        match fetch(into, &mut size) {
            NO_ERROR => {
                let Some((&count, rows)) = buffer.split_first() else {
                    return Ok(vec![]);
                };
                let room = std::mem::size_of_val(rows) / size_of::<R>();
                let first = rows.as_ptr().cast::<R>();
                return Ok((0..room.min(count as usize))
                    // SAFETY: `room` keeps every row inside the buffer Windows filled, and
                    // all row types are plain integers.
                    .map(|index| unsafe { first.add(index).read_unaligned() })
                    .collect());
            }
            ERROR_INSUFFICIENT_BUFFER => buffer = vec![0; size as usize / 4 + 1024],
            code => return Err(problem("Could not read the port table", code)),
        }
    }
    Err("The port table keeps changing. Try again.".into())
}

/// The low 16 bits hold the port in network byte order.
fn port(raw: u32) -> u16 {
    u16::from_be(raw as u16)
}

fn v4(raw: u32) -> String {
    Ipv4Addr::from(raw.to_ne_bytes()).to_string()
}

fn v6(raw: [u8; 16], scope: u32) -> String {
    match (Ipv6Addr::from(raw), scope) {
        (address, 0) => format!("[{address}]"),
        (address, scope) => format!("[{address}%{scope}]"),
    }
}

pub fn sockets() -> Result<Vec<Socket>, String> {
    let (ip4, ip6) = (u32::from(AF_INET), u32::from(AF_INET6));
    // SAFETY: for all four calls `table` passes either no buffer or one of the stated size.
    let tcp4 = table::<MIB_TCPROW_OWNER_PID>(|into, size| unsafe {
        GetExtendedTcpTable(into, size, 0, ip4, TCP_TABLE_OWNER_PID_LISTENER, 0)
    })?;
    let tcp6 = table::<MIB_TCP6ROW_OWNER_PID>(|into, size| unsafe {
        GetExtendedTcpTable(into, size, 0, ip6, TCP_TABLE_OWNER_PID_LISTENER, 0)
    })?;
    let udp4 = table::<MIB_UDPROW_OWNER_PID>(|into, size| unsafe {
        GetExtendedUdpTable(into, size, 0, ip4, UDP_TABLE_OWNER_PID, 0)
    })?;
    let udp6 = table::<MIB_UDP6ROW_OWNER_PID>(|into, size| unsafe {
        GetExtendedUdpTable(into, size, 0, ip6, UDP_TABLE_OWNER_PID, 0)
    })?;
    let socket = |udp, address, raw_port, pid| Socket { port: port(raw_port), udp, address, pid };
    let mut all = vec![];
    all.extend(tcp4.iter().map(|r| socket(false, v4(r.dwLocalAddr), r.dwLocalPort, r.dwOwningPid)));
    all.extend(tcp6.iter().map(|r| {
        socket(false, v6(r.ucLocalAddr, r.dwLocalScopeId), r.dwLocalPort, r.dwOwningPid)
    }));
    all.extend(udp4.iter().map(|r| socket(true, v4(r.dwLocalAddr), r.dwLocalPort, r.dwOwningPid)));
    all.extend(udp6.iter().map(|r| {
        socket(true, v6(r.ucLocalAddr, r.dwLocalScopeId), r.dwLocalPort, r.dwOwningPid)
    }));
    Ok(all)
}

fn started(process: &Handle) -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: a live handle and four valid out pointers.
    let ok = unsafe { GetProcessTimes(process.raw(), created, exited, kernel, user) };
    (ok != 0).then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

/// Errs on the safe side: a process Windows will not describe counts as critical.
fn critical(process: &Handle) -> bool {
    let mut flag = 0;
    // SAFETY: a live handle and a valid out pointer.
    let ok = unsafe { IsProcessCritical(process.raw(), &mut flag) };
    ok == 0 || flag != 0
}

pub fn processes() -> Result<HashMap<u32, Process>, String> {
    // SAFETY: takes no pointers; the result is checked and owned by `Handle`.
    let snapshot = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })
        .ok_or_else(|| problem("Could not list processes", last_error()))?;
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut all = HashMap::new();
    // SAFETY: a live snapshot and an entry with its size set, for both calls.
    let mut more = unsafe { Process32FirstW(snapshot.raw(), &mut entry) };
    while more != 0 {
        let pid = entry.th32ProcessID;
        // SAFETY: asks only for permission to query; the result is checked.
        let handle = Handle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) });
        let process = Process {
            name: narrow(&entry.szExeFile),
            started: handle.as_ref().and_then(started),
            critical: handle.as_ref().is_some_and(critical),
        };
        all.insert(pid, process);
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.raw(), &mut entry) };
    }
    Ok(all)
}

/// Ends the process that has this id and start time. Both checks and the termination use one
/// handle, so the id cannot pass to another program in between.
pub fn terminate(pid: u32, expected: u64) -> Result<(), String> {
    let access = PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    // SAFETY: takes no pointers; the result is checked and owned by `Handle`.
    let process = Handle::new(unsafe { OpenProcess(access, 0, pid) }).ok_or_else(|| {
        match last_error() {
            ERROR_INVALID_PARAMETER => "The process has already ended".to_string(),
            code => problem("Could not stop the process", code),
        }
    })?;
    if started(&process) != Some(expected) {
        return Err(format!("Process {pid} is a different program now. Nothing was stopped."));
    }
    if critical(&process) {
        return Err("Windows needs this process. Nothing was stopped.".into());
    }
    // SAFETY: a live handle opened with the right to terminate.
    if unsafe { TerminateProcess(process.raw(), 1) } == 0 {
        return Err(problem("Could not stop the process", last_error()));
    }
    // SAFETY: a live handle opened with the right to wait.
    match unsafe { WaitForSingleObject(process.raw(), 5000) } {
        WAIT_OBJECT_0 => Ok(()),
        _ => Err("Windows is still closing the process. Refresh in a moment.".into()),
    }
}
