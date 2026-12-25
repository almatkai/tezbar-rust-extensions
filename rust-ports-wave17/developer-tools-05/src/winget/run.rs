//! Starting WinGet and understanding how it ended. Its exit codes mean the same in every language.
use super::parse::{self, Package};
use crate::job::Job;
use crate::places;
use crate::process::{Call, Output};
use std::path::{Path, PathBuf};
use std::time::Duration;

const BASE: [&str; 2] = ["--disable-interactivity", "--accept-source-agreements"];

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Install,
    /// Installs this version and pins it, or the next update would replace it.
    Version(String),
    Upgrade,
    /// The version matters when several are installed side by side.
    Uninstall,
    Force,
    Repair,
    Download,
    Pin,
    Unpin,
}

/// What an exit code means for the next step.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Done,
    /// There was nothing to change.
    Nothing(&'static str),
    NotApplicable,
    Admin,
    Busy,
    Modified,
    Failed(String),
}

pub fn program(typed: &str) -> Option<PathBuf> {
    if typed.trim().is_empty() {
        return places::program("winget");
    }
    // An app alias is a link that cannot be opened as a file, so only the entry is checked.
    Some(places::expand(typed)).filter(|path| path.is_absolute() && path.symlink_metadata().is_ok())
}

pub fn judge(code: u32, text: &str) -> Verdict {
    let failed = |reason: &str| Verdict::Failed(reason.to_owned());
    match code {
        0 | 0x8A15_0109 | 0x8A15_010B => Verdict::Done,
        0x8A15_0061 | 0x8A15_010D => Verdict::Nothing("It is already installed."),
        0x8A15_0062 => Verdict::Nothing("It is already pinned."),
        0x8A15_0063 => Verdict::Nothing("It was not pinned."),
        0x8A15_002B => Verdict::NotApplicable,
        0x8A15_0019 | 0x8007_3D28 => Verdict::Admin,
        0x8A15_0102 => Verdict::Busy,
        0x8A15_0057 => Verdict::Modified,
        0x8A15_0006 | 0x8A15_0030 => match parse::installer_code(text) {
            Some(740) => Verdict::Admin,
            Some(1618) => Verdict::Busy,
            Some(3010 | 1641) => Verdict::Done,
            Some(1602) => failed("It was cancelled in the installer."),
            Some(code) => Verdict::Failed(format!("Its installer ended with code {code}.")),
            None => failed("Its installer reported an error."),
        },
        0x8A15_0008 => failed("The download failed."),
        0x8A15_000F => failed("WinGet's package source is damaged. Run winget source reset --force as administrator."),
        0x8A15_0010 => failed("There is no installer for this computer."),
        0x8A15_0011 => failed("The downloaded file is not the one its publisher registered, so it was not run."),
        0x8A15_0014 => failed("WinGet does not know this package."),
        0x8A15_0056 => failed("Its installer refuses to run as administrator."),
        0x8A15_0101 | 0x8A15_0103 | 0x8A15_0111 => failed("It is in use. Close it and try again."),
        0x8A15_0104 | 0x8A15_0110 => failed("Something it depends on is missing."),
        0x8A15_0105 => failed("The disk is full."),
        0x8A15_0106 => failed("There is not enough memory."),
        0x8A15_0107 => failed("There is no connection to the internet."),
        0x8A15_010A => failed("Restart Windows first, then try again."),
        0x8A15_010C => failed("It was cancelled in the installer."),
        0x8A15_010E => failed("A newer version is installed."),
        0x8A15_010F | 0x8A15_003A | 0x8A15_001B | 0x8A15_001C => failed("The rules of your organization do not allow it."),
        0x8A15_0113 | 0x8A15_0114 => failed("Its installer does not support this."),
        code => {
            let line = text.lines().rev().map(str::trim).find(|l| l.chars().filter(|c| c.is_alphabetic()).count() > 3).unwrap_or_default();
            Verdict::Failed(format!("WinGet ended with code 0x{code:08X}. {}", tezbar_port_kit::ui::clean_line(line, 300)).trim().to_owned())
        }
    }
}

/// Runs a question that changes nothing. "Nothing found" is an answer too.
pub async fn ask(program: &Path, args: &[&str], seconds: u64) -> Result<String, String> {
    let done = Call::new(program, args.iter().copied().chain(BASE)).seconds(seconds).keep(48 * 1024 * 1024).run().await?;
    let text = done.text();
    match judge(done.code, &text) {
        Verdict::Done | Verdict::NotApplicable => Ok(text),
        _ if done.code == 0x8A15_0014 => Ok(String::new()),
        Verdict::Failed(reason) => Err(reason),
        _ => Err(format!("WinGet ended with code 0x{:08X}.", done.code)),
    }
}

pub fn target(package: &Package) -> [&str; 5] {
    ["--exact", "--id", &package.id, "--source", &package.source]
}

pub fn arguments(change: &Change, package: &Package, silent: bool, force: bool) -> Vec<String> {
    let verb: &[&str] = match change {
        Change::Install | Change::Version(_) => &["install"],
        Change::Upgrade => &["upgrade"],
        Change::Uninstall | Change::Force => &["uninstall"],
        Change::Repair => &["repair"],
        Change::Download => &["download"],
        Change::Pin => &["pin", "add"],
        Change::Unpin => &["pin", "remove"],
    };
    let mut args: Vec<&str> = verb.iter().copied().chain(target(package)).chain(BASE).collect();
    if !matches!(change, Change::Uninstall | Change::Force | Change::Pin | Change::Unpin) {
        args.push("--accept-package-agreements");
    }
    if silent && matches!(change, Change::Install | Change::Version(_) | Change::Repair) {
        args.push("--silent");
    }
    if let Change::Version(version) = change {
        args.extend(["--version", version]);
    }
    if *change == Change::Uninstall && !package.version.is_empty() && package.explicit {
        args.extend(["--version", &package.version]);
    }
    if *change == Change::Pin {
        args.push("--blocking");
    }
    if force || *change == Change::Force {
        args.push("--force");
    }
    args.into_iter().map(str::to_owned).collect()
}

/// The result of a change: whether something changed, and the text for a person.
pub struct Outcome {
    pub applicable: bool,
    pub said: String,
}

/// Runs one change to its end, with the retries that are known to help.
pub async fn perform(program: &Path, change: &Change, package: &Package, job: &Job) -> Result<Outcome, String> {
    let name = &package.name;
    let (mut silent, mut force, mut elevated, mut waited) = (true, false, false, false);
    loop {
        let args = arguments(change, package, silent, force);
        let (code, text) = if elevated {
            job.step(format!("{name} needs administrator rights. Windows asks for your permission."));
            (elevate(program, &args).await?, String::new())
        } else {
            let done: Output = Call::new(program, &args).seconds(3600).tail(&job.tail).run().await?;
            (done.code, done.text())
        };
        let quiet = matches!(change, Change::Install | Change::Version(_) | Change::Repair);
        match judge(code, &text) {
            Verdict::Done => break,
            Verdict::Nothing(said) => return Ok(Outcome { applicable: true, said: format!("{name}: {said}") }),
            Verdict::NotApplicable => return Ok(Outcome { applicable: false, said: format!("{name}: WinGet has no update that fits this computer. It is hidden until the next version.") }),
            Verdict::Busy if !waited => {
                waited = true;
                job.step("Another installer is running. Waiting for it to finish.".into());
                tokio::time::sleep(Duration::from_secs(if places::TEST_BUILD { 1 } else { 30 })).await;
                job.step(String::new());
            }
            Verdict::Busy => return Err("Another installer is still running. Try again when it is finished.".into()),
            // Without --silent an installer can ask for the rights by itself.
            Verdict::Admin if silent && quiet && !elevated => silent = false,
            Verdict::Admin if !elevated => (elevated, silent) = (true, true),
            Verdict::Admin => return Err("It needs administrator rights, and even with them it failed.".into()),
            Verdict::Modified if *change == Change::Upgrade && !force => force = true,
            Verdict::Modified => return Err("Its files were changed after it was installed. Uninstall by Force removes it anyway.".into()),
            Verdict::Failed(reason) => return Err(reason),
        }
    }
    let done = match change {
        Change::Install => "is installed",
        Change::Version(version) => {
            let args = arguments(&Change::Pin, package, false, false);
            let pinned = Call::new(program, &args).seconds(60).run().await?;
            let good = matches!(judge(pinned.code, ""), Verdict::Done | Verdict::Nothing(_));
            let pin = if good { "pinned, so updates leave it alone" } else { "but could not be pinned, so the next update replaces it" };
            return Ok(Outcome { applicable: true, said: format!("{name} {version} is installed and {pin}.") });
        }
        Change::Upgrade => "is up to date",
        Change::Uninstall | Change::Force => "is uninstalled",
        Change::Repair => "is repaired",
        Change::Download => "is downloaded. The installer is in your Downloads folder",
        Change::Pin => "is pinned, so updates leave it alone",
        Change::Unpin => "is updated again with the others",
    };
    Ok(Outcome { applicable: true, said: format!("{name} {done}.") })
}

/// Tests run the same program with a mark, and never ask Windows for rights.
#[cfg(feature = "fixture-network")]
pub async fn elevate(program: &Path, args: &[String]) -> Result<u32, String> {
    let done = Call::new(program, args).seconds(60).variable("TEZBAR_TEST_ELEVATED", "1").run().await?;
    if done.code == 1223 { Err("You did not allow administrator rights.".into()) } else { Ok(done.code) }
}

/// Starts WinGet with administrator rights, waits for it, and returns its exit code. Windows
/// shows its own question first.
#[cfg(not(feature = "fixture-network"))]
pub async fn elevate(program: &Path, args: &[String]) -> Result<u32, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NO_CONSOLE, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let wide = |text: &std::ffi::OsStr| text.encode_wide().chain([0]).collect::<Vec<u16>>();
    let (file, line) = (wide(program.as_os_str()), wide(command_line(args).as_ref()));
    let verb = wide("runas".as_ref());
    crate::kit::blocking(move || {
        // SAFETY: a zeroed structure is valid here, all texts end with a zero and outlive the
        // call, and the process handle is closed once.
        unsafe {
            let mut start: SHELLEXECUTEINFOW = std::mem::zeroed();
            start.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            start.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_NO_CONSOLE;
            (start.lpVerb, start.lpFile, start.lpParameters, start.nShow) = (verb.as_ptr(), file.as_ptr(), line.as_ptr(), SW_HIDE);
            if ShellExecuteExW(&mut start) == 0 {
                let error = std::io::Error::last_os_error();
                let declined = error.raw_os_error() == Some(ERROR_CANCELLED as i32);
                return Err(if declined { "You did not allow administrator rights.".into() } else { format!("Windows did not start WinGet as administrator: {error}") });
            }
            if start.hProcess.is_null() {
                return Err("Windows did not start WinGet as administrator.".into());
            }
            let mut code = 1;
            WaitForSingleObject(start.hProcess, 3_600_000);
            GetExitCodeProcess(start.hProcess, &mut code);
            CloseHandle(start.hProcess);
            Ok(code)
        }
    })
    .await?
}

/// Joins arguments the way Windows programs split them again.
#[cfg(any(test, not(feature = "fixture-network")))]
fn command_line(args: &[String]) -> String {
    let quoted = |argument: &String| {
        if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '"']) {
            return argument.clone();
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
        out + &"\\".repeat(slashes) + "\""
    };
    args.iter().map(quoted).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_lead_to_the_right_step() {
        let installer = |n: u32| judge(0x8A15_0006, &format!("Installer failed with exit code: {n}\n"));
        assert_eq!((installer(740), installer(1618), installer(3010)), (Verdict::Admin, Verdict::Busy, Verdict::Done));
        assert!(matches!(installer(2), Verdict::Failed(reason) if reason.contains("code 2")));
        assert_eq!(judge(0x8A15_002B, ""), Verdict::NotApplicable);
        assert!(matches!(judge(0x8A15_0099, "- \nСбой источника\n 12%"), Verdict::Failed(reason) if reason == "WinGet ended with code 0x8A150099. Сбой источника"));
    }

    #[test]
    fn packages_are_always_named_exactly() {
        let package = Package { id: "A.B".into(), source: "winget".into(), version: "1".into(), ..Package::default() };
        let line = |change: Change| arguments(&change, &package, true, false).join(" ");
        let base = "--disable-interactivity --accept-source-agreements";
        assert_eq!(line(Change::Install), format!("install --exact --id A.B --source winget {base} --accept-package-agreements --silent"));
        assert_eq!(line(Change::Upgrade), format!("upgrade --exact --id A.B --source winget {base} --accept-package-agreements"));
        assert_eq!(line(Change::Uninstall), format!("uninstall --exact --id A.B --source winget {base}"));
        assert_eq!(line(Change::Force), format!("uninstall --exact --id A.B --source winget {base} --force"));
        assert_eq!(line(Change::Pin), format!("pin add --exact --id A.B --source winget {base} --blocking"));
        assert!(line(Change::Version("1.2".into())).ends_with("--silent --version 1.2"));
    }

    #[test]
    fn arguments_are_quoted() {
        let args = ["a", "b c", "d\"e", "f \\", ""].map(str::to_owned);
        assert_eq!(command_line(&args), r#"a "b c" "d\"e" "f \\" """#);
    }
}
