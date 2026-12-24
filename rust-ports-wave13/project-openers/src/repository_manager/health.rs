//! What `git status` says about every repository, gathered in the background.
use crate::git;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::ExtensionContext;

const AT_ONCE: usize = 4;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    /// `None` when no branch is checked out.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub changed: usize,
}

impl Health {
    /// Reads `git status --porcelain=v2 --branch`.
    pub fn parse(text: &str) -> Self {
        let mut health = Self::default();
        for line in text.lines() {
            if let Some(head) = line.strip_prefix("# branch.head ") {
                health.branch = Some(head.to_owned()).filter(|head| head != "(detached)");
            } else if let Some(name) = line.strip_prefix("# branch.upstream ") {
                health.upstream = Some(name.to_owned());
            } else if let Some(counts) = line.strip_prefix("# branch.ab ") {
                let mut counts = counts.split_whitespace().map(|n| n.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                health.ahead = counts.next().unwrap_or(0);
                health.behind = counts.next().unwrap_or(0);
            } else if line.starts_with("? ") {
                health.untracked += 1;
                health.changed += 1;
            } else if line.starts_with(['1', '2', 'u']) {
                let mut state = line.split(' ').nth(1).unwrap_or("..").chars();
                health.staged += usize::from(state.next().is_some_and(|c| c != '.'));
                health.unstaged += usize::from(state.next().is_some_and(|c| c != '.'));
                health.changed += 1;
            }
        }
        health
    }

    pub fn needs_attention(&self) -> bool {
        self.changed > 0 || self.ahead > 0 || self.behind > 0 || self.upstream.is_none()
    }

    pub fn labels(&self) -> Vec<String> {
        let mut labels = Vec::new();
        for (count, label) in [(self.changed as u64, "changed"), (self.ahead, "ahead"), (self.behind, "behind")] {
            if count > 0 {
                labels.push(format!("{count} {label}"));
            }
        }
        if self.upstream.is_none() {
            labels.push("no upstream".into());
        }
        labels
    }
}

pub async fn read(folder: &str) -> Result<Health, String> {
    Ok(Health::parse(&git::text(folder, &["status", "--porcelain=v2", "--branch"]).await?))
}

#[derive(Default)]
struct Board {
    /// `None` for a repository that Git cannot read.
    known: HashMap<String, Option<Health>>,
    round: u64,
    left: usize,
}

static BOARD: Mutex<Option<Board>> = Mutex::new(None);

fn board<T>(work: impl FnOnce(&mut Board) -> T) -> T {
    work(BOARD.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Board::default))
}

/// The states known so far, and whether more are coming.
pub fn known() -> (HashMap<String, Option<Health>>, bool) {
    board(|board| (board.known.clone(), board.left > 0))
}

/// Looks at all repositories again. Earlier states stay visible until they are replaced, and
/// the open list is asked to redraw a few times a second.
pub fn check(ctx: &ExtensionContext, paths: Vec<String>) -> Result<(), String> {
    let round = board(|board| {
        board.round += 1;
        board.left = paths.len();
        board.round
    });
    if paths.is_empty() {
        return Ok(());
    }
    let context = ctx.clone();
    let queue = Arc::new(Mutex::new(VecDeque::from(paths)));
    let started = ctx.spawn(async move {
        let mut workers = tokio::task::JoinSet::new();
        let drawn = Arc::new(Mutex::new(Instant::now()));
        for _ in 0..AT_ONCE {
            let (queue, context, drawn) = (queue.clone(), context.clone(), drawn.clone());
            workers.spawn(async move {
                loop {
                    let Some(path) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { return };
                    let health = read(&path).await.ok();
                    let current = board(|board| {
                        if board.round == round {
                            board.known.insert(path, health);
                            board.left = board.left.saturating_sub(1);
                        }
                        board.round == round
                    });
                    if !current {
                        return;
                    }
                    let mut last = drawn.lock().unwrap_or_else(|e| e.into_inner());
                    if last.elapsed() > Duration::from_millis(400) {
                        *last = Instant::now();
                        let _ = context.invalidate();
                    }
                }
            });
        }
        while workers.join_next().await.is_some() {}
        let _ = context.invalidate();
    });
    if started.is_err() {
        board(|board| board.left = 0);
    }
    started
}

/// Replaces one state, after something changed the repository.
pub fn update(path: &str, health: Health) {
    board(|board| board.known.insert(path.to_owned(), Some(health)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_counted() {
        let health = Health::parse(concat!(
            "# branch.oid abc\n# branch.head ветка\n# branch.upstream origin/ветка\n# branch.ab +2 -13\n",
            "1 M. N... 100644 100644 100644 a b a.txt\n1 .M N... 1 1 1 a b b c.txt\n2 RM N... 1 1 1 a b R100 x\ty\n? новый файл\n",
        ));
        assert_eq!((health.ahead, health.behind), (2, 13));
        assert_eq!((health.staged, health.unstaged, health.untracked, health.changed), (2, 2, 1, 4));
        assert_eq!(health.labels(), ["4 changed", "2 ahead", "13 behind"]);
    }

    #[test]
    fn a_new_or_detached_checkout_has_no_upstream() {
        let health = Health::parse("# branch.oid (initial)\n# branch.head (detached)\n");
        assert_eq!((health.branch.clone(), health.needs_attention()), (None, true));
        assert_eq!(health.labels(), ["no upstream"]);
        assert_eq!(Health::parse("# branch.ab x\n1").changed, 1);
    }
}
