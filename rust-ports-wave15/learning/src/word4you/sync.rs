//! Git for the notebook folder. Commits hold only the notebook file, and nothing is pushed
//! without the user asking for it. Git's own messages are never shown: they can contain the
//! remote address, and that can contain a token.
use super::notebook::{self, FILE};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

const LIMIT: usize = 16 * 1024 * 1024;
/// Seconds for a step without the network. A busy computer can need long to start a program.
const LOCAL: u64 = 60;

struct Output {
    ok: bool,
    text: String,
}

async fn git(folder: &Path, seconds: u64, arguments: &[&str]) -> Result<Output, String> {
    let mut command = Command::new("git");
    command
        // No clean-up in the background, which could outlive the extension.
        .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
        .args(arguments)
        .current_dir(folder)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(Duration::from_secs(seconds), command.output())
        .await
        .map_err(|_| "Git took too long. Does the address need a password?")?
        .map_err(|_| "Git could not be started. Is it installed?")?;
    if output.stdout.len() > LIMIT {
        return Err("The notebook in Git is too large".into());
    }
    Ok(Output { ok: output.status.success(), text: String::from_utf8_lossy(&output.stdout).into_owned() })
}

/// Runs Git and turns a failure into `error`.
async fn must(folder: &Path, seconds: u64, arguments: &[&str], error: &str) -> Result<String, String> {
    let output = git(folder, seconds, arguments).await?;
    if output.ok { Ok(output.text) } else { Err(error.into()) }
}

async fn commit_file(folder: &Path, message: &str) -> Result<(), String> {
    if !folder.join(FILE).is_file() {
        return Err("The notebook is still empty".into());
    }
    if !folder.join(".git").exists() {
        let error = "Git could not create a repository in the notebook folder";
        must(folder, LOCAL, &["init", "-q"], error).await?;
        // The same author as the original, only in this repository.
        let mut config = tokio::fs::OpenOptions::new().append(true).open(folder.join(".git").join("config")).await.map_err(|_| error)?;
        config.write_all(b"[user]\n\tname = word4you\n\temail = word4you@example.com\n").await.map_err(|_| error)?;
        config.flush().await.map_err(|_| error)?;
    }
    if folder.join(".git").join("MERGE_HEAD").exists() {
        return Err("a merge is unfinished in the notebook folder".into());
    }
    let error = "Git could not commit the notebook";
    must(folder, LOCAL, &["add", "--", FILE], error).await?;
    let same = git(folder, LOCAL, &["diff", "--cached", "--quiet", "--", FILE]).await?.ok;
    if !same {
        must(folder, LOCAL, &["commit", "-q", "-m", message, "--", FILE], error).await?;
    }
    Ok(())
}

pub async fn commit(folder: &Path, message: &str) -> Result<(), String> {
    let _guard = notebook::LOCK.lock().await;
    commit_file(folder, message).await
}

async fn stored(folder: &Path, revision: &str) -> Result<Vec<String>, String> {
    let output = git(folder, LOCAL, &["show", &format!("{revision}:{FILE}")]).await?;
    Ok(if output.ok { notebook::sections(&output.text) } else { vec![] })
}

/// Joins the fetched commit with the local one. The notebook is merged entry by entry; other
/// files of the repository are left to Git, and a conflict in one of them stops the merge.
async fn merge(folder: &Path, remote: &str) -> Result<(), String> {
    let base = git(folder, LOCAL, &["merge-base", "HEAD", remote]).await?;
    let base = if base.ok { stored(folder, base.text.trim()).await? } else { vec![] };
    let merged = notebook::merge(&base, &stored(folder, "HEAD").await?, &stored(folder, remote).await?);
    let options = ["merge", "-q", "--no-ff", "--no-commit", "--allow-unrelated-histories", "-X", "ours", remote];
    // A conflict makes this fail, but then there is a merge to finish.
    git(folder, 60, &options).await?;
    let error = "Git could not merge the changes from the remote address";
    if !folder.join(".git").join("MERGE_HEAD").exists() {
        return Err(error.into());
    }
    let finish = async {
        notebook::write_file(folder, &notebook::join(&merged))?;
        must(folder, LOCAL, &["add", "--", FILE], error).await?;
        must(folder, LOCAL, &["commit", "-q", "-m", "Merge vocabulary notebooks"], error).await
    };
    if let Err(error) = finish.await {
        git(folder, LOCAL, &["merge", "--abort"]).await?;
        return Err(error);
    }
    Ok(())
}

/// Fetches, merges and pushes. Returns what was done.
pub async fn sync(folder: &Path, url: &str) -> Result<String, String> {
    if url.starts_with('-') || url.chars().any(char::is_control) {
        return Err("The Git remote address in the settings is not valid".into());
    }
    let _guard = notebook::LOCK.lock().await;
    if !folder.join(FILE).is_file() {
        // Nothing local yet: an empty notebook lets the remote one arrive.
        notebook::write_file(folder, "")?;
    }
    commit_file(folder, "Update vocabulary notebook").await?;
    let branch = "refs/heads/main";
    let reach = "Git could not read the remote address. Check it and your access.";
    let mut fetched = false;
    if !must(folder, 60, &["ls-remote", "--", url, branch], reach).await?.trim().is_empty() {
        must(folder, 90, &["fetch", "-q", "--no-tags", "--", url, branch], reach).await?;
        let remote = must(folder, LOCAL, &["rev-parse", "--verify", "FETCH_HEAD"], reach).await?;
        let remote = remote.trim();
        if !git(folder, LOCAL, &["merge-base", "--is-ancestor", remote, "HEAD"]).await?.ok {
            merge(folder, remote).await?;
            fetched = true;
        }
    }
    let target = format!("HEAD:{branch}");
    must(folder, 90, &["push", "-q", "--", url, &target], "Git could not push the notebook. Check your access.").await?;
    Ok(if fetched { "Notebook merged and pushed" } else { "Notebook pushed" }.into())
}
