//! Real processes on Windows.
use super::{Process, Reading};
use crate::win::{narrow, problem, wide, Handle};
use std::{
    collections::HashMap,
    ffi::c_void,
    mem::{size_of, size_of_val},
    ptr::null_mut,
    sync::{Mutex, OnceLock},
    time::Instant,
};
use windows::{
    core::{w, BOOL, PWSTR},
    Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemProcessInformation, SystemProcessorPerformanceInformation,
    },
    Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, FILETIME, STATUS_INFO_LENGTH_MISMATCH, WAIT_OBJECT_0},
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::{
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{
                GetProcessTimes, IsProcessCritical, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
                WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                PROCESS_TERMINATE,
            },
        },
    },
};

/// The start of the record that Windows keeps for a process, up to the last field used here.
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Record {
    next: u32,
    threads: u32,
    private_memory: i64,
    hard_faults: u32,
    most_threads: u32,
    cycles: u64,
    created: i64,
    user: i64,
    kernel: i64,
    name_bytes: u16,
    name_room: u16,
    name: *const u16,
    priority: i32,
    pid: usize,
    parent: usize,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Core {
    idle: i64,
    /// Includes the idle time.
    kernel: i64,
    user: i64,
    deferred: i64,
    interrupt: i64,
    interrupts: u32,
}

/// Times come in steps of 100 nanoseconds.
fn millis(ticks: i64) -> f64 {
    ticks as f64 / 10_000.0
}

fn cores() -> Result<Vec<(f64, f64)>, String> {
    let mut cores = vec![Core::default(); 256];
    let mut used = 0;
    // SAFETY: the buffer has the length that is passed.
    unsafe {
        NtQuerySystemInformation(
            SystemProcessorPerformanceInformation,
            cores.as_mut_ptr().cast(),
            (cores.len() * size_of::<Core>()) as u32,
            &mut used,
        )
    }
    .ok()
    .map_err(problem("The processor could not be read"))?;
    cores.truncate(used as usize / size_of::<Core>());
    Ok(cores.iter().map(|c| (millis(c.kernel + c.user - c.idle), millis(c.kernel + c.user))).collect())
}

fn records() -> Result<Vec<Process>, String> {
    let mut size = 512 * 1024u32;
    for _ in 0..6 {
        // u64 keeps the records aligned.
        let mut buffer = vec![0u64; size as usize / 8];
        let mut needed = 0;
        // SAFETY: the buffer has the length that is passed.
        let status = unsafe {
            NtQuerySystemInformation(SystemProcessInformation, buffer.as_mut_ptr().cast(), size, &mut needed)
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            size = needed.max(size).saturating_add(128 * 1024) & !7;
            continue;
        }
        status.ok().map_err(problem("The processes could not be read"))?;
        return Ok(parse(&buffer));
    }
    Err("The list of processes keeps growing. Try again.".into())
}

fn parse(buffer: &[u64]) -> Vec<Process> {
    let (start, length) = (buffer.as_ptr().cast::<u8>(), size_of_val(buffer));
    let mut found = vec![];
    let mut place = 0;
    while place + size_of::<Record>() <= length {
        // SAFETY: the record is inside the buffer, checked above; its name points into the buffer
        // as well, which is checked before it is read.
        let (record, name) = unsafe {
            let record = start.add(place).cast::<Record>().read_unaligned();
            let (first, bytes) = (record.name as usize, usize::from(record.name_bytes));
            let inside = first >= start as usize && first + bytes <= start as usize + length;
            let name = if inside && bytes > 0 {
                String::from_utf16_lossy(std::slice::from_raw_parts(record.name, bytes / 2))
            } else {
                String::new()
            };
            (record, name)
        };
        // Number 0 stands for the time nobody used.
        if record.pid != 0 {
            found.push(Process {
                pid: record.pid as u32,
                parent: record.parent as u32,
                started: record.created as u64,
                name: if name.is_empty() { "System".into() } else { name },
                description: String::new(),
                cpu: millis(record.user + record.kernel),
                memory: record.private_memory.max(0) as u64,
            });
        }
        if record.next == 0 {
            break;
        }
        place += record.next as usize;
    }
    found
}

fn path(pid: u32) -> Option<String> {
    // SAFETY: the handle closes itself; the buffer has the length that is passed.
    unsafe {
        let process = Handle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut buffer = vec![0u16; 1024];
        let mut length = buffer.len() as u32;
        QueryFullProcessImageNameW(process.raw(), PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length).ok()?;
        Some(narrow(&buffer))
    }
}

/// The name a program gives itself in its file, such as "Windows Explorer".
fn file_description(path: &str) -> Option<String> {
    let path = wide(path);
    // SAFETY: the pointers Windows returns point into `data`, which outlives them, and their
    // lengths are checked.
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;
        let (mut value, mut length): (*mut c_void, u32) = (null_mut(), 0);
        let found = VerQueryValueW(data.as_ptr().cast(), w!("\\VarFileInfo\\Translation"), &mut value, &mut length);
        if !found.as_bool() || value.is_null() || length < 4 {
            return None;
        }
        let [language, code_page] = value.cast::<[u16; 2]>().read_unaligned();
        let question = wide(&format!("\\StringFileInfo\\{language:04x}{code_page:04x}\\FileDescription"));
        let found = VerQueryValueW(data.as_ptr().cast(), &question, &mut value, &mut length);
        if !found.as_bool() || value.is_null() || length == 0 {
            return None;
        }
        let words = narrow(std::slice::from_raw_parts(value.cast::<u16>(), length as usize));
        Some(words.trim().to_owned()).filter(|words| !words.is_empty())
    }
}

/// Descriptions by process, then by file. A process keeps its file until it ends.
#[derive(Default)]
struct Known {
    processes: HashMap<(u32, u64), String>,
    files: HashMap<String, String>,
}

fn describe(processes: &mut [Process]) {
    static KNOWN: OnceLock<Mutex<Known>> = OnceLock::new();
    let mut known = KNOWN.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
    let known = &mut *known;
    let mut current = HashMap::new();
    for process in processes {
        let id = (process.pid, process.started);
        let words = known.processes.remove(&id).unwrap_or_else(|| {
            let Some(path) = path(process.pid) else { return String::new() };
            known.files.entry(path).or_insert_with_key(|path| file_description(path).unwrap_or_default()).clone()
        });
        process.description.clone_from(&words);
        current.insert(id, words);
    }
    known.processes = current;
}

pub fn read() -> Result<Reading, String> {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure holds its own size.
    unsafe { GlobalMemoryStatusEx(&mut memory) }.map_err(problem("The memory could not be read"))?;
    let mut processes = records()?;
    let at = start.elapsed().as_secs_f64() * 1000.0;
    let cores = cores()?;
    describe(&mut processes);
    Ok(Reading {
        at,
        cores,
        memory_used: memory.ullTotalPhys.saturating_sub(memory.ullAvailPhys),
        memory_total: memory.ullTotalPhys,
        processes,
    })
}

/// Ends the process if it is still the same one. `Ok(false)` means it was gone already.
pub fn stop(pid: u32, started: u64) -> Result<bool, String> {
    let access = PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    // SAFETY: the handle closes itself and refers to one process from here on, whatever happens
    // to its number.
    unsafe {
        let process = match OpenProcess(access, false, pid) {
            Ok(process) => Handle::new(process),
            Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(false),
            Err(error) => return Err(problem("it could not be opened")(error)),
        };
        let [mut created, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
        GetProcessTimes(process.raw(), &mut created, &mut ended, &mut kernel, &mut user)
            .map_err(problem("it could not be checked"))?;
        let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        if created != started {
            return Ok(false);
        }
        let mut critical = BOOL(0);
        IsProcessCritical(process.raw(), &mut critical).map_err(problem("it could not be checked"))?;
        if critical.as_bool() || pid <= 4 {
            return Err("Windows needs this process and would stop working without it".into());
        }
        if let Err(error) = TerminateProcess(process.raw(), 1) {
            // A process that has just ended by itself refuses too.
            if WaitForSingleObject(process.raw(), 0) == WAIT_OBJECT_0 {
                return Ok(false);
            }
            return Err(problem("it could not be ended")(error));
        }
        if WaitForSingleObject(process.raw(), 2000) != WAIT_OBJECT_0 {
            return Err("it is still closing".into());
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads this computer once; nothing is changed.
    #[test]
    fn this_process_is_found() {
        let reading = read().unwrap();
        let me = reading.processes.iter().find(|p| p.pid == std::process::id()).unwrap();
        assert!(me.memory > 0 && !me.name.is_empty());
        assert!(!reading.cores.is_empty() && reading.memory_used < reading.memory_total);
        assert!(reading.cores.iter().all(|(busy, total)| busy <= total));
    }

    #[test]
    fn a_reused_number_is_not_ended() {
        // The start time does not match, so nothing may happen to this very process.
        assert_eq!(stop(std::process::id(), 1), Ok(false));
        assert_eq!(size_of::<Core>(), 48);
        assert_eq!(std::mem::offset_of!(Record, pid), 80);
    }
}
