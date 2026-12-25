//! Runs a saved command in the background: the command before, rsync, and the command after it.
use super::entry::Entry;
use crate::{
    programs,
    task::{Fault, Run},
    tree,
};
use std::{path::Path, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tokio::{io::AsyncReadExt, process::Command, time};

/// The most output that is kept. Its beginning is dropped first.
const MOST: usize = 200_000;

/// The output like a terminal shows it: a carriage return starts the line again.
#[derive(Default)]
struct Output {
    /// The start of a character that is not complete yet.
    rest: Vec<u8>,
    returned: bool,
}

impl Output {
    fn feed(&mut self, bytes: &[u8], text: &mut String) {
        self.rest.extend_from_slice(bytes);
        let whole = match std::str::from_utf8(&self.rest) {
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            _ => self.rest.len(),
        };
        let ready: Vec<u8> = self.rest.drain(..whole).collect();
        for c in String::from_utf8_lossy(&ready).chars() {
            if std::mem::take(&mut self.returned) && c != '\n' {
                text.truncate(text.rfind('\n').map_or(0, |at| at + 1));
            }
            match c {
                '\r' => self.returned = true,
                c if c.is_control() && !matches!(c, '\n' | '\t') => {}
                c => text.push(c),
            }
        }
        if text.len() > MOST {
            let cut = text.len() - MOST;
            let line = text.bytes().enumerate().skip(cut).find(|(_, byte)| *byte == b'\n').map_or(text.len(), |(at, _)| at + 1);
            text.drain(..line);
        }
    }
}

/// The commands of a text field. The Windows command prompt takes only one line at a time.
fn lines(text: &str) -> Vec<String> {
    let whole = if cfg!(windows) { text.lines().collect() } else { vec![text] };
    whole.into_iter().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
}

/// The user's own command line, exactly as typed, in the user's shell.
fn shell(line: &str) -> Command {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut command = programs::command(&Path::new(&root).join(r"System32\cmd.exe"));
        // With /s, cmd removes exactly the outer quotes and takes the rest as typed.
        command.raw_arg(format!("/d /s /c \"{line}\""));
        command
    }
    #[cfg(not(windows))]
    {
        let program = std::env::var_os("SHELL").filter(|_| !cfg!(feature = "fixture-network")).unwrap_or_else(|| "/bin/sh".into());
        let mut command = programs::command(Path::new(&program));
        command.args(["-l", "-c", line]);
        command
    }
}

/// Runs one program to its end. Whether it reported success.
async fn step(ctx: &ExtensionContext, run: &Run, mut command: Command) -> Result<bool, Fault> {
    command.current_dir(programs::home());
    let (mut child, tree) = tree::start(&mut command)?;
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else { return Err("The output could not be read".into()) };
    let (mut first, mut second) = (vec![0; 16 * 1024], vec![0; 4096]);
    let (mut out, mut err) = (Output::default(), Output::default());
    let (mut out_open, mut err_open, mut dirty) = (true, true, false);
    let mut tick = time::interval(Duration::from_millis(250));
    let mut status = None;
    let mut limit = time::Instant::now();
    while status.is_none() || out_open || err_open {
        tokio::select! {
            read = stdout.read(&mut first), if out_open => match read {
                Ok(count) if count > 0 => {
                    run.change(|now| out.feed(&first[..count], &mut now.text));
                    dirty = true;
                }
                _ => out_open = false,
            },
            read = stderr.read(&mut second), if err_open => match read {
                Ok(count) if count > 0 => {
                    run.change(|now| err.feed(&second[..count], &mut now.text));
                    dirty = true;
                }
                _ => err_open = false,
            },
            ended = child.wait(), if status.is_none() => {
                status = Some(ended.map_err(|_| Fault::from("Tezbar lost the connection to the program"))?);
                limit = time::Instant::now() + Duration::from_millis(700);
            }
            // A program left in the background can keep the output open for ever.
            _ = time::sleep_until(limit), if status.is_some() => break,
            _ = tick.tick(), if status.is_none() => {
                if std::mem::take(&mut dirty) {
                    let _ = ctx.invalidate();
                }
            }
        }
    }
    tree.let_go();
    let status = status.ok_or("Tezbar lost the connection to the program")?;
    run.add("code", status.code());
    Ok(status.success())
}

pub async fn execute(ctx: ExtensionContext, run: std::sync::Arc<Run>, entry: Entry) -> Result<(), Fault> {
    let program = programs::find("rsync").ok_or(super::MISSING)?;
    let (given, own) = (entry.clone(), program.clone());
    // Wildcards make this read folders.
    let args = tokio::task::spawn_blocking(move || given.arguments(&own)).await.map_err(|_| "The source could not be read")??;
    for line in lines(&entry.before) {
        if !step(&ctx, &run, shell(&line)).await? {
            return Err("The command before rsync failed, so nothing was copied".into());
        }
    }
    let mut rsync = programs::command(&program);
    rsync.args(args);
    let copied = step(&ctx, &run, rsync).await?;
    let code = run.snapshot().extra["code"].clone();
    // It may clean up, so it also runs after a failure.
    for line in lines(&entry.after) {
        if !step(&ctx, &run, shell(&line)).await? && copied {
            return Err("The files were copied, but the command after rsync failed".into());
        }
    }
    if copied {
        return Ok(());
    }
    let reason = code.as_i64().map(|code| format!(" with code {code}")).unwrap_or_default();
    Err(format!("rsync ended{reason}. Its output says why.").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_stays_on_one_line() {
        let show = |pieces: &[&[u8]]| {
            let (mut output, mut text) = (Output::default(), String::new());
            pieces.iter().for_each(|piece| output.feed(piece, &mut text));
            text
        };
        assert_eq!(show(&[b"a\n 10%\r 50%", b"\r100%\r\nb\n"]), "a\n100%\nb\n");
        let word = "Привет 👋".as_bytes();
        for at in 0..word.len() {
            assert_eq!(show(&[&word[..at], &word[at..]]), "Привет 👋");
        }
        assert_eq!(show(&[b"\xff\xfe\x1b[1m"]), "\u{fffd}\u{fffd}[1m");
        let long = show(&[&b"0123456789\n".repeat(30_000)]);
        assert!(long.len() <= MOST && long.starts_with("0123456789\n"));
    }

    #[test]
    fn empty_commands_are_not_run() {
        assert!(lines(" \n \n").is_empty());
        assert_eq!(lines("a\n\nb").len(), if cfg!(windows) { 2 } else { 1 });
    }
}
