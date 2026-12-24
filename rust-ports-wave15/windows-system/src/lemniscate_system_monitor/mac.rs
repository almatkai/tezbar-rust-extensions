//! Real processes on a Mac: `ps` and `vm_stat`, and the kernel's counters for each core.
use super::{unix_text, Process, Reading};
use std::{process::Command, sync::OnceLock, time::Instant};

const LOAD_INFO: i32 = 2;
/// User, system, idle and nice ticks.
const STATES: usize = 4;

#[allow(non_upper_case_globals)]
extern "C" {
    static mach_task_self_: u32;
    fn mach_host_self() -> u32;
    fn host_processor_info(host: u32, kind: i32, cores: *mut u32, info: *mut *mut i32, length: *mut u32) -> i32;
    fn vm_deallocate(task: u32, address: usize, size: usize) -> i32;
}

fn cores() -> Vec<(f64, f64)> {
    let (mut count, mut info, mut length) = (0, std::ptr::null_mut(), 0);
    // SAFETY: the kernel allocates `length` numbers, which are copied and then given back once.
    let ticks = unsafe {
        let code = host_processor_info(mach_host_self(), LOAD_INFO, &mut count, &mut info, &mut length);
        if code != 0 || info.is_null() {
            return vec![];
        }
        let ticks = std::slice::from_raw_parts(info, length as usize).to_vec();
        vm_deallocate(mach_task_self_, info as usize, length as usize * 4);
        ticks
    };
    ticks
        .as_chunks::<STATES>()
        .0
        .iter()
        .map(|core| {
            let [user, system, idle, nice] = core.map(|ticks| f64::from(ticks as u32));
            (user + system + nice, user + system + nice + idle)
        })
        .collect()
}

fn text(program: &str, arguments: &[&str]) -> Result<String, String> {
    let done = Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("{program} could not start: {e}"))?;
    Ok(String::from_utf8_lossy(&done.stdout).into_owned())
}

fn processes(chosen: &[&str]) -> Result<Vec<Process>, String> {
    let mut arguments = chosen.to_vec();
    arguments.extend(["-o", "pid=,ppid=,lstart=,time=,rss=,comm="]);
    Ok(text("/bin/ps", &arguments)?.lines().filter_map(unix_text::process).collect())
}

pub fn read() -> Result<Reading, String> {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    let processes = processes(&["-ax"])?;
    if processes.is_empty() {
        return Err("The list of processes is empty".into());
    }
    let total = text("/usr/sbin/sysctl", &["-n", "hw.memsize"])?;
    Ok(Reading {
        at: start.elapsed().as_secs_f64() * 1000.0,
        cores: cores(),
        memory_used: unix_text::memory_used(&text("/usr/bin/vm_stat", &[])?).ok_or("The memory could not be read")?,
        memory_total: total.trim().parse().map_err(|_| "The memory could not be read")?,
        processes,
    })
}

/// Ends the process if it is still the same one. `Ok(false)` means it was gone already.
pub fn stop(pid: u32, started: u64) -> Result<bool, String> {
    let number = pid.to_string();
    let same = || {
        let found = processes(&["-p", &number])?;
        Ok::<_, String>(found.iter().any(|p| p.pid == pid && p.started == started))
    };
    if !same()? {
        return Ok(false);
    }
    if pid <= 1 {
        return Err("macOS needs this process".into());
    }
    let done = Command::new("/bin/kill").args(["-KILL", &number]).output().map_err(|e| e.to_string())?;
    if done.status.success() || !same()? {
        return Ok(true);
    }
    Err("macOS did not allow it. The process belongs to another user.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads this computer once; nothing is changed.
    #[test]
    fn this_process_is_found() {
        let reading = read().unwrap();
        assert!(reading.processes.iter().any(|p| p.pid == std::process::id()));
        assert!(!reading.cores.is_empty() && reading.memory_used < reading.memory_total);
        assert_eq!(stop(std::process::id(), 1), Ok(false));
    }
}
