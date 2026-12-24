use tokio::process::{Child, Command};

pub struct ProcessTree(Option<u32>);

impl ProcessTree {
    pub fn spawn(command: &mut Command) -> std::io::Result<(Self, Child)> {
        command.kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let child = command.spawn()?;
        Ok((Self(child.id()), child))
    }

    pub fn stop(&mut self) {
        let Some(pid) = self.0.take() else { return };
        #[cfg(unix)]
        // A negative PID signals the new process group, including FFmpeg.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new(
                std::env::var_os("SystemRoot")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
                    .join("System32/taskkill.exe"),
            )
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        }
    }

    pub fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.stop();
    }
}
