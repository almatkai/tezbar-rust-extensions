//! The ssh programs behind the tunnels. They keep running after the command closes, so they are
//! found again by their number together with the moment they started: a number alone may belong to
//! another program by now.
use std::path::PathBuf;

/// What has to be started: the ssh program and, in tests, what comes before its arguments.
pub struct Ssh {
    program: PathBuf,
    before: Vec<String>,
}

/// Test builds never start the real ssh: they start the command in `TEZBAR_PORT_FIXTURE_SSH`.
pub fn ssh() -> Option<Ssh> {
    if cfg!(feature = "fixture-network") {
        let command: Vec<String> = serde_json::from_str(&std::env::var("TEZBAR_PORT_FIXTURE_SSH").ok()?).ok()?;
        let (program, before) = command.split_first()?;
        return Some(Ssh { program: program.into(), before: before.to_vec() });
    }
    let program = installed()?;
    Some(Ssh { program, before: vec![] })
}

#[cfg(not(windows))]
fn installed() -> Option<PathBuf> {
    Some(PathBuf::from("/usr/bin/ssh")).filter(|path| path.is_file())
}

/// The ssh of Windows, or else one that came with Git.
#[cfg(windows)]
fn installed() -> Option<PathBuf> {
    let system = std::env::var_os("SystemRoot").map(|root| PathBuf::from(root).join(r"System32\OpenSSH\ssh.exe"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let others = std::env::split_paths(&path).filter(|folder| folder.is_absolute()).map(|folder| folder.join("ssh.exe"));
    system.into_iter().chain(others).find(|path| path.is_file())
}

/// Starts ssh without a window. Answers its number and the moment it started; the moment is
/// missing when ssh has ended already.
pub fn start(ssh: Ssh, arguments: Vec<String>) -> Result<(u32, Option<String>), String> {
    let words: Vec<String> = ssh.before.into_iter().chain(arguments).collect();
    let pid = platform::start(&ssh.program, &words)?;
    Ok((pid, births(&[pid])?.pop().map(|(_, birth)| birth)))
}

/// The moments at which those of the programs started that are running now.
pub fn births(pids: &[u32]) -> Result<Vec<(u32, String)>, String> {
    if pids.is_empty() { Ok(vec![]) } else { platform::births(pids) }
}

/// Ends the program with this number if it is still the one that started at `birth`.
pub fn stop(pid: u32, birth: &str) -> Result<(), String> {
    platform::stop(pid, birth)
}

/// For test builds, which run where there is no desktop; and the usual way on macOS.
#[cfg(any(unix, feature = "fixture-network"))]
fn plain(program: &std::path::Path, arguments: &[String], agent: Option<String>) -> Result<u32, String> {
    use std::process::{Command, Stdio};
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(agent) = agent {
        command.env("SSH_AUTH_SOCK", agent);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        use std::{io, os::windows::io::AsRawHandle};
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        // Otherwise the new program would keep the pipes to the app open for as long as it runs.
        for handle in [io::stdin().as_raw_handle(), io::stdout().as_raw_handle(), io::stderr().as_raw_handle()] {
            // SAFETY: these handles belong to this process; only their inheritance is switched off.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
    command.spawn().map(|child| child.id()).map_err(|error| error.to_string())
}

#[cfg(unix)]
mod platform {
    use std::{
        path::Path,
        process::Command,
        time::{Duration, Instant},
    };
    use tezbar_port_kit::tool;

    pub fn start(program: &Path, arguments: &[String]) -> Result<u32, String> {
        super::plain(program, arguments, agent())
    }

    /// The app does not hand on the address of the key agent, but macOS knows it.
    fn agent() -> Option<String> {
        let answer = Command::new(tool::system("/bin/launchctl")).args(["getenv", "SSH_AUTH_SOCK"]).output().ok()?;
        let path = String::from_utf8(answer.stdout).ok()?.trim().to_owned();
        Path::new(&path).is_absolute().then_some(path)
    }

    pub fn births(pids: &[u32]) -> Result<Vec<(u32, String)>, String> {
        let list = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        // The time zone is fixed because the text is compared later, maybe in another one.
        let answer = Command::new("/bin/ps").env("LC_ALL", "C").env("TZ", "UTC").args(["-o", "pid=,stat=,lstart=", "-p", &list]).output();
        let answer = answer.map_err(|_| "macOS did not tell which programs are running")?;
        Ok(String::from_utf8_lossy(&answer.stdout).lines().filter_map(line).collect())
    }

    /// "  412 Ss   Fri Dec 25 09:00:00 2026". A program that ended but was not collected yet has a Z.
    pub fn line(line: &str) -> Option<(u32, String)> {
        let mut words = line.split_whitespace();
        let (pid, state) = (words.next()?.parse().ok()?, words.next()?);
        let birth = words.collect::<Vec<_>>().join(" ");
        (!state.starts_with('Z') && !birth.is_empty()).then_some((pid, birth))
    }

    fn runs(pid: u32, birth: &str) -> Result<bool, String> {
        Ok(births(&[pid])?.iter().any(|(_, known)| known == birth))
    }

    pub fn stop(pid: u32, birth: &str) -> Result<(), String> {
        for signal in ["-TERM", "-KILL"] {
            if !runs(pid, birth)? {
                return Ok(());
            }
            Command::new("/bin/kill").args([signal, &pid.to_string()]).output().map_err(|error| error.to_string())?;
            let begun = Instant::now();
            while begun.elapsed() < Duration::from_secs(2) {
                if !runs(pid, birth)? {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Err("ssh did not stop".into())
    }
}

#[cfg(windows)]
mod platform {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Threading::{
                CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetProcessTimes, InitializeProcThreadAttributeList, OpenProcess, OpenProcessToken,
                TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
                PROCESS_CREATE_PROCESS, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
                PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, STARTUPINFOEXW,
            },
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    };

    /// Closes the handle at the end of its scope.
    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the handle was opened by this module and is closed only here.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open(pid: u32, rights: u32) -> Option<Owned> {
        // SAFETY: a plain call with numbers; null is the only failure.
        let handle = unsafe { OpenProcess(rights, 0, pid) };
        (!handle.is_null()).then_some(Owned(handle))
    }

    /// When the program started, if it is still running.
    fn birth(process: &Owned) -> Option<String> {
        let mut times = [FILETIME::default(); 4];
        let [created, ended, kernel, user] = &mut times;
        // SAFETY: the handle is open with the needed rights and the four buffers are writable.
        let known = unsafe { WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT && GetProcessTimes(process.0, created, ended, kernel, user) != 0 };
        known.then(|| ((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)).to_string())
    }

    pub fn births(pids: &[u32]) -> Result<Vec<(u32, String)>, String> {
        let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        Ok(pids.iter().filter_map(|pid| Some((*pid, birth(&open(*pid, rights)?)?))).collect())
    }

    pub fn stop(pid: u32, known: &str) -> Result<(), String> {
        let Some(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE) else {
            return if births(&[pid])?.iter().any(|(_, birth)| birth == known) { Err("Windows does not allow to stop this ssh".into()) } else { Ok(()) };
        };
        if birth(&process).as_deref() != Some(known) {
            return Ok(());
        }
        // SAFETY: the handle stays open, so it is still the program that was just checked.
        let ended = unsafe { TerminateProcess(process.0, 1) != 0 && WaitForSingleObject(process.0, 3000) == WAIT_OBJECT_0 };
        if ended { Ok(()) } else { Err("ssh did not stop".into()) }
    }

    pub fn start(program: &Path, arguments: &[String]) -> Result<u32, String> {
        #[cfg(feature = "fixture-network")]
        if true {
            return super::plain(program, arguments, None);
        }
        under_explorer(program, arguments)
    }

    /// Quotes one argument the way Windows programs split them again.
    fn quoted(argument: &str) -> String {
        if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
            return argument.to_owned();
        }
        let (mut out, mut slashes) = (String::from("\""), 0);
        for c in argument.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(slashes + 1));
                    slashes = 0;
                }
                _ => slashes = 0,
            }
            out.push(c);
        }
        out.push_str(&"\\".repeat(slashes));
        out.push('"');
        out
    }

    /// Tezbar runs an extension inside a Windows job and ends the whole job soon after the command
    /// closes. An ssh started the usual way would end with it, so Explorer becomes its parent.
    fn under_explorer(program: &Path, arguments: &[String]) -> Result<u32, String> {
        let program = program.to_string_lossy();
        if program.contains('\0') || arguments.iter().any(|a| a.contains('\0')) {
            return Err("a path contains a character that Windows cannot pass on".into());
        }
        let line = [format!("\"{program}\"")].into_iter().chain(arguments.iter().map(|a| quoted(a))).collect::<Vec<_>>().join(" ");
        let mut line: Vec<u16> = OsStr::new(&line).encode_wide().chain([0]).collect();
        // SAFETY: every buffer lives until the end of the function; the attribute list and the
        // environment are only used after they were made and are freed once; handles close themselves.
        unsafe {
            let mut explorer = 0;
            GetWindowThreadProcessId(GetShellWindow(), &mut explorer);
            let parent = if explorer == 0 { None } else { open(explorer, PROCESS_CREATE_PROCESS) };
            let parent = parent.ok_or("Windows Explorer is not running")?;

            // The app gives an extension only a few variables. ssh gets those of the user.
            let mut token = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let token = Owned(token);
            let mut environment = ptr::null_mut();
            if CreateEnvironmentBlock(&mut environment, token.0, 0) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }

            let mut size = 0;
            InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size);
            let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
            let attributes = storage.as_mut_ptr().cast();
            let mut result = Err(String::new());
            if InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) != 0 {
                let mut startup: STARTUPINFOEXW = std::mem::zeroed();
                startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
                startup.lpAttributeList = attributes;
                let mut process: PROCESS_INFORMATION = std::mem::zeroed();
                let attribute = PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize;
                let ready = UpdateProcThreadAttribute(attributes, 0, attribute, (&raw const parent.0).cast(), size_of::<HANDLE>(), ptr::null_mut(), ptr::null()) != 0;
                let flags = CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
                let made = ready
                    && CreateProcessW(ptr::null(), line.as_mut_ptr(), ptr::null(), ptr::null(), 0, flags, environment, ptr::null(), (&raw const startup).cast(), &mut process) != 0;
                if made {
                    drop((Owned(process.hThread), Owned(process.hProcess)));
                    result = Ok(process.dwProcessId);
                } else {
                    result = Err(std::io::Error::last_os_error().to_string());
                }
                DeleteProcThreadAttributeList(attributes);
            }
            DestroyEnvironmentBlock(environment);
            result
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn arguments_survive_windows_splitting() {
            assert_eq!(quoted("plain"), "plain");
            assert_eq!(quoted(""), "\"\"");
            assert_eq!(quoted(r"C:\two words\"), r#""C:\two words\\""#);
            assert_eq!(quoted(r#"say "hi""#), r#""say \"hi\"""#);
        }

        #[test]
        fn a_missing_program_is_reported() {
            assert!(under_explorer(Path::new(r"C:\no such folder\none.exe"), &[]).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_known_by_its_number_and_start() {
        let own = std::process::id();
        let found = births(&[own]).unwrap();
        assert_eq!((found.len(), found[0].0), (1, own));
        assert_eq!(births(&[own]).unwrap(), found);
        // Another start time means another program, which must be left alone.
        stop(own, "earlier").unwrap();
        assert!(births(&[]).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_line_of_the_program_list() {
        assert_eq!(platform::line("  412 Ss   Fri Dec 25 09:00:00 2026"), Some((412, "Fri Dec 25 09:00:00 2026".into())));
        assert_eq!(platform::line("  412 Z    Fri Dec 25 09:00:00 2026"), None);
        assert!(platform::line("").is_none() && platform::line("я 1 2").is_none());
    }
}
