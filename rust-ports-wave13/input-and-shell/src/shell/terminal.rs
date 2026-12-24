//! Opens a command in a separate terminal window.

/// `(preference value, name shown to the user)`, in the order the actions are listed.
pub const WINDOWS: &[(&str, &str)] =
    &[("powershell7", "PowerShell 7"), ("powershell", "PowerShell"), ("commandPrompt", "Command Prompt")];
pub const MACOS: &[(&str, &str)] =
    &[("Terminal", "Terminal"), ("iTerm", "iTerm"), ("kitty", "kitty"), ("Warp", "Warp"), ("ghostty", "Ghostty")];

pub fn all() -> &'static [(&'static str, &'static str)] {
    if cfg!(windows) {
        WINDOWS
    } else {
        MACOS
    }
}

/// The terminal behind a stored preference. A value from the other system means the default.
pub fn chosen(preference: &str) -> (&'static str, &'static str) {
    let fallback = if cfg!(windows) { WINDOWS[1] } else { MACOS[0] };
    all().iter().copied().find(|(key, _)| key.eq_ignore_ascii_case(preference)).unwrap_or(fallback)
}

/// PowerShell takes the command as base64 of UTF-16, so no quoting can change it.
#[cfg(any(windows, test))]
fn encoded(command: &str) -> String {
    use base64::Engine;
    let bytes: Vec<u8> = command.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(any(windows, test))]
fn powershell_arguments(command: &str) -> String {
    format!("-NoLogo -NoProfile -NoExit -EncodedCommand {}", encoded(command))
}

/// Opens the window and returns the name of the terminal that was used.
#[cfg(windows)]
pub fn open(key: &str, command: &str) -> Result<&'static str, String> {
    let (key, name) = chosen(key);
    let (program, arguments, name) = match key {
        "commandPrompt" => (super::process::command_prompt(), format!("/d /s /k \"{command}\""), name),
        "powershell7" => match powershell_7() {
            Some(program) => (program, powershell_arguments(command), name),
            None => (windows_powershell(), powershell_arguments(command), "PowerShell"),
        },
        _ => (windows_powershell(), powershell_arguments(command), name),
    };
    let line = format!("\"{}\" {arguments}", program.display());
    // Windows refuses longer command lines, and cmd silently cuts them.
    if line.encode_utf16().count() > if key == "commandPrompt" { 8_000 } else { 32_000 } {
        return Err("This command is too long for a terminal window".into());
    }
    #[cfg(feature = "fixture-network")]
    crate::fake::record(serde_json::json!({"terminal": program, "line": line}));
    #[cfg(not(feature = "fixture-network"))]
    window::launch(&line, false)?;
    Ok(name)
}

#[cfg(windows)]
fn windows_powershell() -> std::path::PathBuf {
    super::process::command_prompt().with_file_name(r"WindowsPowerShell\v1.0\powershell.exe")
}

#[cfg(windows)]
fn powershell_7() -> Option<std::path::PathBuf> {
    let environment = super::process::environment();
    let folder = |name: &str| {
        let found = environment.iter().find(|(key, _)| key.eq_ignore_ascii_case(name));
        found.map(|(_, value)| std::path::PathBuf::from(value))
    };
    let mut places = vec![];
    for (variable, rest) in [
        ("ProgramFiles", r"PowerShell\7"),
        ("ProgramFiles", r"PowerShell\7-preview"),
        ("ProgramFiles(x86)", r"PowerShell\7"),
        ("LocalAppData", r"Microsoft\WindowsApps"),
    ] {
        places.extend(folder(variable).map(|base| base.join(rest)));
    }
    if let Some(path) = folder("PATH") {
        places.extend(std::env::split_paths(&path));
    }
    // An app alias in WindowsApps is not a regular file, so ask only whether something is there.
    places.into_iter().map(|p| p.join("pwsh.exe")).find(|p| p.symlink_metadata().is_ok())
}

/// Starting a program outside this process's job. Tezbar ends the job soon after the command
/// closes, which would take the terminal window with it.
#[cfg(all(windows, any(test, not(feature = "fixture-network"))))]
mod window {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcess,
            UpdateProcThreadAttribute, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
            EXTENDED_STARTUPINFO_PRESENT, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION,
            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, STARTUPINFOEXW,
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    };

    const FAILED: &str = "Windows could not open the terminal window";

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    pub fn launch(line: &str, hidden: bool) -> Result<(), String> {
        let mut block: Vec<u16> = vec![];
        for (name, value) in super::super::process::environment() {
            block.extend(name.encode_wide());
            block.push(u16::from(b'='));
            block.extend(wide(&value));
        }
        block.push(0);
        let mut line = wide(OsStr::new(line));
        let folder = wide(super::super::process::home().as_os_str());
        // SAFETY: every buffer lives until the end of the function; the attribute list is
        // initialised before use and deleted once; all handles are closed.
        unsafe {
            let mut explorer = 0;
            GetWindowThreadProcessId(GetShellWindow(), &mut explorer);
            let parent = if explorer == 0 {
                std::ptr::null_mut()
            } else {
                OpenProcess(PROCESS_CREATE_PROCESS, 0, explorer)
            };
            if parent.is_null() {
                return Err("Windows Explorer is not running, so a terminal window cannot be opened".into());
            }
            let mut size = 0;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
            let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
            let attributes = storage.as_mut_ptr().cast();
            let mut created = 0;
            if InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) != 0 {
                let mut startup: STARTUPINFOEXW = std::mem::zeroed();
                startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
                startup.lpAttributeList = attributes;
                let mut process: PROCESS_INFORMATION = std::mem::zeroed();
                if UpdateProcThreadAttribute(
                    attributes,
                    0,
                    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                    (&raw const parent).cast(),
                    size_of_val(&parent),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ) != 0
                {
                    created = CreateProcessW(
                        std::ptr::null(),
                        line.as_mut_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                        if hidden { CREATE_NO_WINDOW } else { CREATE_NEW_CONSOLE }
                            | EXTENDED_STARTUPINFO_PRESENT
                            | CREATE_UNICODE_ENVIRONMENT,
                        block.as_ptr().cast(),
                        folder.as_ptr(),
                        (&raw const startup).cast(),
                        &mut process,
                    );
                }
                if created != 0 {
                    CloseHandle(process.hThread);
                    CloseHandle(process.hProcess);
                }
                DeleteProcThreadAttributeList(attributes);
            }
            CloseHandle(parent);
            if created == 0 {
                return Err(FAILED.into());
            }
        }
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn a_program_starts_with_explorer_as_its_parent() {
        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("answer.txt");
        let prompt = super::super::process::command_prompt();
        let line = format!("\"{}\" /d /s /c \"echo %PATHEXT%>\"{}\"\"", prompt.display(), file.display());
        launch(&line, true).expect("started");
        for _ in 0..1200 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if std::fs::read_to_string(&file).is_ok_and(|text| text.contains(".EXE")) {
                return;
            }
        }
        panic!("the program did not run: {:?}", std::fs::read(&file));
    }
}

#[cfg(not(windows))]
pub fn open(key: &str, command: &str) -> Result<&'static str, String> {
    let (key, name) = chosen(key);
    if key != "Terminal" && !std::path::Path::new(&format!("/Applications/{name}.app")).exists() {
        return Err(format!("{name} is not in the Applications folder"));
    }
    let (program, arguments) = macos(key, command);
    let status = std::process::Command::new(tezbar_port_kit::tool::system(program))
        .args(arguments)
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|_| format!("Could not open {name}"))?;
    if !status.success() {
        return Err(format!("{name} did not accept the command. Allow Tezbar to control it in Privacy & Security."));
    }
    Ok(name)
}

/// The command travels as a script argument, never as script text.
#[cfg(any(not(windows), test))]
fn macos(key: &str, command: &str) -> (&'static str, Vec<String>) {
    let script = match key {
        "Terminal" => "on run argv\ntell application \"Terminal\"\ndo script (item 1 of argv)\nactivate\nend tell\nend run",
        "iTerm" => {
            "on run argv\ntell application \"iTerm\"\nactivate\nset target to (create window with default profile)\n\
             tell current session of target to write text (item 1 of argv)\nend tell\nend run"
        }
        "kitty" => {
            let arguments = ["-na", "kitty", "--args", "--hold", "/bin/zsh", "-l", "-i", "-c", command];
            return ("/usr/bin/open", arguments.map(String::from).to_vec());
        }
        "ghostty" => {
            let arguments = ["-na", "Ghostty", "--args", "--wait-after-command=true", "-e", "/bin/zsh", "-l", "-i", "-c", command];
            return ("/usr/bin/open", arguments.map(String::from).to_vec());
        }
        // Warp has no way to receive a command, so it is typed into a new window.
        _ => {
            "on run argv\ntell application \"Warp\" to activate\ndelay 1\ntell application \"System Events\"\n\
             keystroke \"n\" using command down\ndelay 1\nkeystroke (item 1 of argv)\nkey code 36\nend tell\nend run"
        }
    };
    ("/usr/bin/osascript", vec!["-e".into(), script.into(), "--".into(), command.into()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_receives_the_exact_text() {
        assert_eq!(encoded("dir"), "ZABpAHIA");
        let line = powershell_arguments("Write-Host 'Привет' \"& del *\"");
        assert!(!line.contains("del") && line.is_ascii(), "{line}");
    }

    #[test]
    fn unknown_preferences_use_the_default_terminal() {
        let default = if cfg!(windows) { "PowerShell" } else { "Terminal" };
        assert_eq!(chosen("").1, default);
        assert_eq!(chosen(if cfg!(windows) { "Warp" } else { "powershell" }).1, default);
        assert_eq!(chosen(if cfg!(windows) { "COMMANDPROMPT" } else { "GHOSTTY" }).0, if cfg!(windows) { "commandPrompt" } else { "ghostty" });
    }

    #[test]
    fn macos_scripts_do_not_contain_the_command() {
        for (key, _) in MACOS {
            let (_, arguments) = macos(key, "echo \"x\" & quit");
            assert_eq!(arguments.last().map(String::as_str), Some("echo \"x\" & quit"));
            assert_eq!(arguments.iter().filter(|a| a.contains("quit")).count(), 1);
        }
    }
}
