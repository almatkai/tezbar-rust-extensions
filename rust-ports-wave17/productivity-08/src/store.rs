//! Files with the user's own entries. A file that cannot be read is never replaced, so whatever is
//! in it can still be rescued.
use crate::kit::{self, Fault};
use serde_json::{json, Value};
use std::{fs::File, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

pub struct Store {
    pub name: &'static str,
    /// What is in it, for messages: "your time logs".
    pub what: &'static str,
    /// The entries that have to be lists.
    pub lists: &'static [&'static str],
}

impl Store {
    fn sound(&self, value: &Value) -> bool {
        value.is_object() && self.lists.iter().all(|list| value[*list].is_null() || value[*list].is_array())
    }

    /// Keeps other processes away from the file until the answer is dropped. The app normally runs
    /// one process for an extension, but two versions of the app may be open at once.
    async fn alone(&self, ctx: &ExtensionContext) -> Result<File, Fault> {
        let folder = ctx.paths.data_dir.clone();
        let path = folder.join(format!("{}.lock", self.name));
        let open = move || -> std::io::Result<File> {
            std::fs::create_dir_all(folder)?;
            File::options().create(true).truncate(false).write(true).open(path)
        };
        let busy = || Fault::titled("The File Is in Use", format!("Another program is using the file with {}. Nothing was changed. Try again.", self.what));
        let file = tokio::task::spawn_blocking(open).await.map_err(|_| busy())?.map_err(|_| busy())?;
        let began = Instant::now();
        while file.try_lock().is_err() {
            if began.elapsed() > Duration::from_secs(10) {
                return Err(busy());
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        Ok(file)
    }

    pub async fn read(&self, ctx: &ExtensionContext) -> Result<Value, Fault> {
        let _alone = self.alone(ctx).await?;
        self.look(ctx).await
    }

    async fn look(&self, ctx: &ExtensionContext) -> Result<Value, Fault> {
        if let Some(value) = sdk::read_store(ctx, self.name).await.ok().filter(|value| self.sound(value)) {
            return Ok(value);
        }
        let path = ctx.paths.data_dir.join(self.name).join("storage.json");
        Err(Fault::titled(
            "Saved Data Cannot Be Read",
            format!("The file with {} is damaged or locked. It was left as it is: repair it, or move it away to start with an empty list. File: {}", self.what, path.display()),
        ))
    }

    /// One atomic change. Nothing is written when `work` fails.
    pub async fn change<T: Send + 'static>(
        &'static self,
        ctx: &ExtensionContext,
        work: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static,
    ) -> Result<T, Fault> {
        let checked = move |value: &mut Value| if self.sound(value) { work(value) } else { Err("The file is damaged".into()) };
        let _alone = self.alone(ctx).await?;
        match kit::change(ctx, self.name, checked).await {
            Ok(done) => Ok(done),
            Err(why) => {
                // For a damaged file `look` has the better explanation.
                self.look(ctx).await?;
                Err(Fault::titled("Not Saved", why))
            }
        }
    }
}

/// A list in the file, which is made when it is not there yet.
pub fn list<'a>(value: &'a mut Value, name: &str) -> Result<&'a mut Vec<Value>, String> {
    const DAMAGED: &str = "The file has an unexpected form";
    let list = value.as_object_mut().ok_or(DAMAGED)?.entry(name).or_insert_with(|| json!([]));
    if list.is_null() {
        *list = json!([]);
    }
    list.as_array_mut().ok_or_else(|| DAMAGED.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unexpected_form_is_noticed() {
        let store = Store { name: "a", what: "tests", lists: &["rows"] };
        assert!(store.sound(&json!({})) && store.sound(&json!({"rows": [1], "more": "x"})) && store.sound(&json!({"rows": null})));
        assert!(!store.sound(&json!({"rows": {"a": 1}})) && !store.sound(&json!([])) && !store.sound(&json!(null)));
        let mut value = json!({"rows": null});
        list(&mut value, "rows").unwrap().push(json!(1));
        assert_eq!(value, json!({"rows": [1]}));
        assert!(list(&mut json!({"rows": "x"}), "rows").is_err() && list(&mut json!([]), "rows").is_err());
    }
}
