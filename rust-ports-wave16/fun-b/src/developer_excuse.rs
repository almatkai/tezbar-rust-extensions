//! Developer Excuses: pastes one excuse, never the same twice in a row.
use crate::{random, shared};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const STORE: &str = "excuses";

/// Written for this port. The original's list is not included.
const EXCUSES: [&str; 60] = [
    "The build is green, so the problem must be somewhere else",
    "It is a race condition, and today it won",
    "The ticket did not say it had to work twice",
    "I fixed it, but the fix is still on a train without Wi-Fi",
    "That part of the code is older than the company",
    "The linter and I are not on speaking terms",
    "It fails only when somebody looks at it",
    "I am waiting for a review from someone on parental leave",
    "The test passes if you run it before lunch",
    "Somebody renamed the main branch to something meaningful",
    "I spent the morning choosing a name for the variable",
    "The documentation describes a version that was never released",
    "My laptop chose this meeting to install updates",
    "The bug was closed as a duplicate of itself",
    "There is a cron job that only the previous team understood",
    "It is a caching problem, and so was the last one",
    "The staging server is somebody's old desktop, and they took it home",
    "The regular expression was right, reality was not",
    "We are blocked by a pull request that is blocked by us",
    "The certificate expired over the weekend, like every year",
    "I was told that nobody uses that button",
    "The estimate was for a different definition of done",
    "It is technically finished, only the technical part is missing",
    "The API answers with success and an error message inside",
    "I had to upgrade one dependency, and it brought its friends",
    "The time zones changed and did not tell the calendar service",
    "The intern's script is now critical infrastructure",
    "The logs were deleted to make room for more logs",
    "I cannot reproduce it, and I have stopped wanting to",
    "Production is the only environment that looks like production",
    "The semicolon was there yesterday",
    "It would have worked if the user had followed the unit test",
    "I am refactoring it, so for now there are two of everything",
    "The database is thinking about it",
    "Someone put an emoji in the surname field",
    "The merge conflict had better arguments than I did",
    "It is behind a feature flag that nobody can find",
    "The null came from upstream",
    "We agreed to do it in the next sprint, every sprint",
    "The container works, but only inside my container",
    "I ran out of coffee before the compiler ran out of errors",
    "The feature is ready, the network cable is not",
    "The password is on a sticky note in the old office",
    "It depends on a package whose author has become a farmer",
    "The clock on that server is living in its own year",
    "I left a comment there that says not to touch it",
    "The monitoring was down, so officially nothing happened",
    "The design changed while I was reading the design",
    "It is slow because it is being careful",
    "The migration is at 99 percent and has been since Tuesday",
    "The staging data contains a customer called Test, and they complained",
    "I optimised it, and now it finishes before it starts",
    "There was a rounding error in the deadline",
    "The keyboard shortcut for save is also the one for close",
    "My branch is so far behind that it counts as history",
    "The bot reopened the ticket",
    "It was a one-line change in four hundred files",
    "The error message was helpful, so I did not trust it",
    "That is not a crash, it is an early return",
    "I am in the middle of a rebase and cannot be moved",
];

/// An index other than `last`, chosen from `draw(count)`.
fn next(last: Option<usize>, draw: impl Fn(usize) -> Result<usize, String>) -> Result<usize, String> {
    match last.filter(|last| *last < EXCUSES.len()) {
        Some(last) => draw(EXCUSES.len() - 1).map(|index| if index >= last { index + 1 } else { index }),
        None => draw(EXCUSES.len()),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let index = next(store["last"].as_u64().map(|last| last as usize), random::below)?;
    shared::paste(ctx, EXCUSES[index]).await?;
    // Without the note the same excuse could simply come again.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        *store = json!({"last": index});
        Ok(())
    })
    .await;
    Ok(sdk::no_view("Pasted an excuse"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn excuses_are_different_and_tidy() {
        assert_eq!(EXCUSES.iter().collect::<HashSet<_>>().len(), EXCUSES.len());
        assert!(EXCUSES.iter().all(|excuse| excuse.len() > 10 && excuse.trim() == *excuse));
    }

    #[test]
    fn the_last_excuse_is_skipped_and_all_others_can_come() {
        let count = EXCUSES.len();
        for last in [0, 7, count - 1] {
            let reachable: HashSet<usize> = (0..count - 1).map(|n| next(Some(last), |_| Ok(n)).unwrap()).collect();
            assert!(reachable.len() == count - 1 && !reachable.contains(&last) && reachable.iter().all(|i| *i < count));
        }
        // A damaged note does not matter.
        assert_eq!(next(Some(9999), |limit| Ok(limit - 1)), Ok(count - 1));
        assert_eq!(next(None, |limit| Ok(limit - 1)), Ok(count - 1));
    }
}
