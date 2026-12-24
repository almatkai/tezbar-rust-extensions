use super::{memory, storage, Process, Snapshot};
use std::{
    io,
    mem::{size_of, MaybeUninit},
    net::Ipv4Addr,
    process::Command,
};

fn output(executable: &str, args: &[&str]) -> io::Result<String> {
    let result = Command::new(executable)
        .args(args)
        .env("LC_ALL", "C")
        .output()?;
    if !result.status.success() {
        return Err(io::Error::other(format!(
            "{executable} returned {}",
            result.status
        )));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

fn read(executable: &str, args: &[&str]) -> String {
    output(executable, args).unwrap_or_default()
}

fn process_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let pid = i32::try_from(pid).ok()?;
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let bytes = size_of::<libc::proc_bsdinfo>() as i32;
    // libproc returns a byte count. Read the structure only after a full write.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            bytes,
        )
    };
    if written != bytes {
        return None;
    }
    let info = unsafe { info.assume_init() };
    if info.pbi_start_tvsec == 0 || info.pbi_pid != pid as u32 {
        return None;
    }
    Some(info)
}

fn identity(info: &libc::proc_bsdinfo) -> String {
    format!("{}:{}", info.pbi_start_tvsec, info.pbi_start_tvusec)
}

fn process_name(info: &libc::proc_bsdinfo) -> String {
    let bytes = info
        .pbi_name
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect::<Vec<_>>();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn disk_usage() -> Option<String> {
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::statfs(c"/System/Volumes/Data".as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    let stat = unsafe { stat.assume_init() };
    let block = u64::from(stat.f_bsize);
    Some(storage(
        stat.f_blocks.saturating_mul(block),
        stat.f_bavail.saturating_mul(block),
    ))
}

fn network() -> Vec<[String; 2]> {
    let interfaces = read("/sbin/ifconfig", &["-a"]);
    let mut name = "";
    let mut addresses = Vec::new();
    for line in interfaces.lines() {
        if !line.starts_with(char::is_whitespace) {
            name = line.split_once(':').map(|(name, _)| name).unwrap_or("");
        } else if let Some(ip) = line
            .trim()
            .strip_prefix("inet ")
            .and_then(|line| line.split_whitespace().next())
            .and_then(|ip| ip.parse::<Ipv4Addr>().ok())
            .filter(|ip| !ip.is_loopback())
        {
            if !name.is_empty() {
                addresses.push([name.into(), ip.to_string()]);
            }
        }
    }
    addresses
}

pub(super) fn snapshot() -> Result<Snapshot, String> {
    let processes =
        output("/bin/ps", &["-ax", "-o", "pid=", "-o", "comm="]).map_err(|e| e.to_string())?;
    let processes = processes
        .lines()
        .filter_map(|line| {
            let (pid, name) = line.trim().split_once(char::is_whitespace)?;
            let pid = pid.parse().ok()?;
            let fallback = name.trim().rsplit('/').next()?.chars().take(160).collect();
            // Bind the displayed process and its start time from the same kernel snapshot.
            let info = process_info(pid);
            let (name, identity) = match info.as_ref().map(process_name) {
                Some(name) if !name.is_empty() => (name, info.as_ref().map(identity)),
                _ => (fallback, None),
            };
            Some(Process {
                pid,
                name,
                identity,
            })
        })
        .take(2048)
        .collect();
    let hardware = read("/usr/sbin/ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"]);
    let serial = hardware
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("\"IOPlatformSerialNumber\" = ")
                .map(|s| s.trim_matches('"').to_owned())
        })
        .unwrap_or_default();
    let version = read("/usr/bin/sw_vers", &["-productVersion"]);
    let processor = read("/usr/sbin/sysctl", &["-n", "machdep.cpu.brand_string"]);
    Ok(Snapshot {
        hostname: read("/bin/hostname", &[]).trim_end_matches(".local").into(),
        processor,
        memory: read("/usr/sbin/sysctl", &["-n", "hw.memsize"])
            .parse()
            .ok()
            .map(memory)
            .unwrap_or_default(),
        serial,
        storage: disk_usage().unwrap_or_else(|| "Failed to retrieve storage information".into()),
        os: read("/usr/bin/sw_vers", &["-productName"]),
        version: format!("Version {version}"),
        kernel: read("/usr/sbin/sysctl", &["-n", "kern.version"]),
        network: network(),
        processes,
    })
}

pub(super) fn terminate(process: &Process) -> Result<(), String> {
    let current = process_info(process.pid).ok_or("The original process is no longer running")?;
    if Some(identity(&current)) != process.identity || process_name(&current) != process.name {
        return Err("The original process is no longer running".into());
    }
    // macOS signals a PID, so there is still a narrow reuse race after this check.
    if unsafe { libc::kill(process.pid as i32, libc::SIGTERM) } != 0 {
        return Err(format!(
            "Could not signal process: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}
