//! All prompts of a prompts.chat site. They are loaded once, kept in a file and searched here.
use crate::{kit, task::Fault};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const FILE: &str = "prompts.json";
/// Today the whole library is about 22 MB.
const LARGEST: usize = 96 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prompt {
    pub id: String,
    pub title: String,
    pub slug: String,
    pub description: String,
    pub content: String,
    /// The site gave only the beginning of the text.
    pub cut: bool,
    pub kind: String,
    /// The user name of the author, and the name shown for them.
    pub author: String,
    pub author_name: String,
    pub category: String,
    pub category_slug: String,
    pub tags: Vec<String>,
    pub votes: i64,
    /// Everything the search looks through, in lower case.
    #[serde(skip)]
    pub(super) words: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    /// The site it was loaded from.
    pub base: String,
    pub loaded: i64,
    /// The newest first, as the site sends them.
    pub prompts: Vec<Prompt>,
}

impl Library {
    pub fn find(&self, id: &str) -> Option<&Prompt> {
        self.prompts.iter().find(|prompt| prompt.id == id)
    }

    /// Name, address part and number of prompts of every category, the largest first.
    pub fn categories(&self) -> Vec<(&str, &str, usize)> {
        let mut found: Vec<(&str, &str, usize)> = vec![];
        for prompt in self.prompts.iter().filter(|prompt| !prompt.category_slug.is_empty()) {
            match found.iter_mut().find(|(_, slug, _)| *slug == prompt.category_slug) {
                Some((_, _, count)) => *count += 1,
                None => found.push((&prompt.category, &prompt.category_slug, 1)),
            }
        }
        found.sort_by_key(|(name, _, count)| (std::cmp::Reverse(*count), name.to_lowercase()));
        found
    }

    /// The prompts that contain `query`, in the order of the site.
    pub fn search<'a>(&'a self, query: &str) -> impl Iterator<Item = &'a Prompt> {
        let query = query.trim().to_lowercase();
        self.prompts.iter().filter(move |prompt| prompt.words.contains(&query))
    }

    fn index(mut self) -> Self {
        for prompt in &mut self.prompts {
            let words = [&prompt.title, &prompt.description, &prompt.author, &prompt.author_name, &prompt.category, &prompt.content].map(String::as_str);
            prompt.words = format!("{}\n{}", words.join("\n"), prompt.tags.join("\n")).to_lowercase();
        }
        self
    }
}

/// One entry of the site's list, or of its answer about one prompt.
fn read(value: &Value) -> Option<Prompt> {
    let text = |value: &Value, name: &str| kit::line(ui::text(value, name));
    let (author, category) = (&value["author"], &value["category"]);
    let whole = value["content"].as_str();
    let content = whole.or_else(|| value["contentPreview"].as_str()).unwrap_or_default();
    let tag = |tag: &Value| text(if tag["tag"].is_object() { &tag["tag"] } else { tag }, "name");
    let prompt = Prompt {
        id: ui::text(value, "id").to_owned(),
        title: text(value, "title"),
        slug: ui::text(value, "slug").to_owned(),
        description: ui::bounded(ui::text(value, "description").trim(), 4000),
        content: content.to_owned(),
        // A short text is whole in the preview too.
        cut: whole.is_none() && content.ends_with("..."),
        kind: text(value, "type").to_uppercase(),
        author: text(author, "username"),
        author_name: text(author, "name"),
        category: text(category, "name"),
        category_slug: ui::text(category, "slug").to_owned(),
        tags: kit::list(&value["tags"]).iter().map(tag).filter(|tag| !tag.is_empty()).collect(),
        votes: value["voteCount"].as_i64().unwrap_or_default(),
        words: String::new(),
    };
    (!prompt.id.is_empty() && !prompt.title.is_empty() && !prompt.content.trim().is_empty()).then_some(prompt)
}

/// The library is large, so it is read from its file only once.
fn memory() -> MutexGuard<'static, Option<Arc<Library>>> {
    static MEMORY: OnceLock<Mutex<Option<Arc<Library>>>> = OnceLock::new();
    MEMORY.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn file(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join(FILE)
}

/// What was loaded from this site before.
pub async fn kept(ctx: &ExtensionContext, base: &str) -> Option<Arc<Library>> {
    let known = memory().clone();
    if let Some(library) = known {
        return (library.base == base).then_some(library);
    }
    let path = file(ctx);
    // A file that cannot be read counts as none: the prompts can be loaded again.
    let read = kit::blocking(move || {
        let bytes = std::fs::read(path).map_err(|_| "")?;
        serde_json::from_slice::<Library>(&bytes).map(Library::index).map_err(|_| String::new())
    });
    let library = Arc::new(read.await.ok()?);
    *memory() = Some(library.clone());
    (library.base == base).then_some(library)
}

pub async fn load(ctx: &ExtensionContext, base: &str) -> Result<usize, Fault> {
    let address = format!("{base}/prompts.json?full_content=true");
    let reply = Request::get(address).allow_http().follow().timeout(180).limit(LARGEST).send().await?.success()?;
    let (path, base) = (file(ctx), base.to_owned());
    let made = kit::blocking(move || {
        let list = reply.json()?;
        let prompts: Vec<Prompt> = kit::list(&list["prompts"]).iter().filter_map(read).collect();
        if prompts.is_empty() {
            return Err("This address has no list of prompts. Check the Base URL in the extension settings.".into());
        }
        let library = Library { base, loaded: kit::now(), prompts }.index();
        write(&path, &library).map_err(|_| "The prompts could not be saved on this computer. Is the disk full?")?;
        Ok(library)
    });
    let library = Arc::new(made.await?);
    let count = library.prompts.len();
    *memory() = Some(library);
    Ok(count)
}

fn write(path: &std::path::Path, library: &Library) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(path);
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(std::io::BufWriter::new(&mut temp), library)?;
    temp.persist(path)?;
    Ok(())
}

pub async fn clear(ctx: &ExtensionContext) -> Result<(), String> {
    let path = file(ctx);
    kit::blocking(move || match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err("The prompts could not be deleted".into()),
        _ => Ok(()),
    })
    .await?;
    *memory() = None;
    Ok(())
}

/// The prompt with its whole text.
pub async fn whole(library: &Library, id: &str) -> Result<Prompt, String> {
    let prompt = library.find(id).ok_or("This prompt is no longer in the library")?;
    if !prompt.cut {
        return Ok(prompt.clone());
    }
    let address = format!("{}/api/prompts/{}", library.base, sdk::encode_component(id));
    let reply = Request::get(address).allow_http().send().await?;
    if reply.status == 404 {
        return Err("This prompt was removed from the site".into());
    }
    let content = ui::text(&reply.success()?.json()?, "content").to_owned();
    if content.trim().is_empty() {
        return Err("The site did not send the text of this prompt".into());
    }
    Ok(Prompt { content, cut: false, ..prompt.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn entries_of_the_site_are_read() {
        let entry = json!({"id": "a", "title": "Привет\n👋", "slug": "s", "content": "Текст...", "type": "text", "voteCount": 3, "description": null,
            "author": {"username": "u", "name": null}, "category": {"name": "Код", "slug": "code"}, "tags": [{"name": "x"}, {"tag": {"name": "y"}}, 5]});
        let prompt = read(&entry).unwrap();
        assert_eq!((prompt.title.as_str(), prompt.kind.as_str(), prompt.votes, prompt.cut), ("Привет 👋", "TEXT", 3, false));
        assert_eq!((prompt.tags, prompt.category_slug.as_str()), (vec!["x".to_owned(), "y".into()], "code"));
        let cut = |text: &str| read(&json!({"id": "a", "title": "t", "contentPreview": text})).unwrap().cut;
        assert!(cut("begins ...") && !cut("short"));
        for bad in [json!({}), json!(5), json!({"id": "a", "title": "t", "content": " "}), json!({"id": 1, "title": "t", "content": "x"})] {
            assert!(read(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn prompts_are_searched_and_counted() {
        let prompt = |id: &str, slug: &str, content: &str| Prompt { id: id.into(), category: slug.to_uppercase(), category_slug: slug.into(), content: content.into(), ..Prompt::default() };
        let prompts = vec![prompt("1", "a", "Кот"), prompt("2", "b", "кОТ и пёс"), prompt("3", "b", ""), prompt("4", "", "x")];
        let library = Library { prompts, ..Library::default() }.index();
        assert_eq!(library.search(" КОТ ").map(|p| p.id.as_str()).collect::<Vec<_>>(), ["1", "2"]);
        assert_eq!((library.search("").count(), library.search("zzz").count()), (4, 0));
        assert_eq!(library.categories(), [("B", "b", 2), ("A", "a", 1)]);
    }
}
