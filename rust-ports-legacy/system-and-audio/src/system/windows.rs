use super::{memory, storage, Process, Snapshot};
use serde_json::Value;
use std::{io, os::windows::process::CommandExt, path::PathBuf, process::Command};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE},
    System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    },
};

const SNAPSHOT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$os = Get-CimInstance Win32_OperatingSystem
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$bios = Get-CimInstance Win32_BIOS -ErrorAction SilentlyContinue
$ubr = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -ErrorAction SilentlyContinue).UBR
$drives = Get-CimInstance Win32_LogicalDisk -Filter 'DriveType=3' -ErrorAction SilentlyContinue
$addresses = @(Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue |
    Where-Object { $_.IPAddress -notlike '127.*' } |
    ForEach-Object { @{name=$_.InterfaceAlias; ip=$_.IPAddress} })
$processes = @(Get-Process | Select-Object -First 2048 | ForEach-Object {
    $started = $null
    try { $started = $_.StartTime.ToFileTimeUtc().ToString() } catch {}
    @{pid=$_.Id; name=$_.ProcessName; identity=$started}
})
@{
    hostname=$os.CSName; processor=$cpu.Name; serial=$bios.SerialNumber
    memory=[long]$os.TotalVisibleMemorySize * 1024; os=$os.Caption -replace '^Microsoft ', ''
    version="OS Build $($os.BuildNumber).$ubr".TrimEnd('.'); kernel=$os.Version
    capacity=($drives | Measure-Object -Property Size -Sum).Sum
    free=($drives | Measure-Object -Property FreeSpace -Sum).Sum
    network=$addresses; processes=$processes
} | ConvertTo-Json -Depth 5 -Compress
"#;

pub(super) fn snapshot() -> Result<Snapshot, String> {
    let root = std::env::var_os("SystemRoot").ok_or("Windows system directory unavailable")?;
    let powershell = PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let output = Command::new(powershell)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            SNAPSHOT,
        ])
        .creation_flags(0x08000000)
        .output()
        .map_err(|e| format!("Could not query Windows: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "Windows system information query failed ({})",
            output.status
        ));
    }
    let data: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    let text = |key: &str| data[key].as_str().unwrap_or_default().trim().to_owned();
    let storage_text = match (data["capacity"].as_f64(), data["free"].as_f64()) {
        (Some(total), Some(free)) => storage(total as u64, free as u64),
        _ => "Failed to retrieve storage information".into(),
    };
    let network = data["network"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|address| {
            Some([
                address["name"].as_str()?.to_owned(),
                address["ip"].as_str()?.to_owned(),
            ])
        })
        .collect();
    let mut processes: Vec<Process> =
        serde_json::from_value(data["processes"].clone()).map_err(|e| e.to_string())?;
    for process in &mut processes {
        process.name = process.name.chars().take(160).collect();
    }
    Ok(Snapshot {
        hostname: text("hostname"),
        processor: text("processor"),
        memory: data["memory"].as_u64().map(memory).unwrap_or_default(),
        serial: text("serial"),
        storage: storage_text,
        os: text("os"),
        version: text("version"),
        kernel: text("kernel"),
        network,
        processes,
    })
}

struct ProcessHandle(HANDLE);
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub(super) fn terminate(process: &Process) -> Result<(), String> {
    let expected: u64 = process
        .identity
        .as_deref()
        .and_then(|s| s.parse().ok())
        .ok_or("Missing original process identity")?;
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            0,
            process.pid,
        )
    };
    if handle.is_null() {
        return Err(format!(
            "Could not open process: {}",
            io::Error::last_os_error()
        ));
    }
    let handle = ProcessHandle(handle);
    let [mut creation, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    // Checking and terminating through the same handle prevents PID reuse from selecting another process.
    if unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) } == 0 {
        return Err(format!(
            "Could not verify process: {}",
            io::Error::last_os_error()
        ));
    }
    let created = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    if created != expected {
        return Err("The original process is no longer running".into());
    }
    let mut image = vec![0u16; 32768];
    let mut length = image.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            image.as_mut_ptr(),
            &mut length,
        )
    } == 0
    {
        return Err(format!(
            "Could not verify the process name: {}",
            io::Error::last_os_error()
        ));
    }
    let image = String::from_utf16_lossy(&image[..length as usize]);
    let name: String = std::path::Path::new(&image)
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect();
    if name.to_lowercase() != process.name.to_lowercase() {
        return Err("The original process no longer matches the displayed name".into());
    }
    if unsafe { TerminateProcess(handle.0, 1) } == 0 {
        return Err(format!(
            "Could not terminate process: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}
