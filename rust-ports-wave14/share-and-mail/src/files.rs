//! Files chosen for an upload.
use serde_json::Value;
use std::path::PathBuf;
use tezbar_port_kit::ui;

pub struct Picked {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

/// Checks the whole choice first, so a bad file at the end does not leave half an upload behind.
pub async fn inspect(paths: &Value) -> Result<Vec<Picked>, String> {
    let mut picked: Vec<Picked> = vec![];
    for path in super::kit::array(paths).iter().filter_map(Value::as_str).map(PathBuf::from) {
        if picked.iter().any(|p| p.path == path) {
            continue;
        }
        let name = ui::clean_line(&path.file_name().unwrap_or_default().to_string_lossy(), 400);
        let bytes = match tokio::fs::metadata(&path).await {
            Ok(info) if info.is_file() => info.len(),
            Ok(_) => return Err(format!("{name} is a folder. Choose files only.")),
            Err(_) => return Err(format!("{name} cannot be read. Check that it still exists.")),
        };
        if bytes == 0 {
            return Err(format!("{name} is empty"));
        }
        picked.push(Picked { path, name, bytes });
    }
    if picked.is_empty() {
        return Err("Choose a file first".into());
    }
    Ok(picked)
}

/// The file as a form part. It is streamed, so a large file does not fill the memory.
pub async fn part(file: &Picked) -> Result<reqwest::multipart::Part, String> {
    let open = tokio::fs::File::open(&file.path).await.map_err(|_| format!("{} cannot be read", file.name))?;
    reqwest::multipart::Part::stream_with_length(open, file.bytes)
        .file_name(file.name.clone())
        .mime_str("application/octet-stream")
        .map_err(|_| "The file cannot be sent".into())
}

pub fn size(bytes: u64) -> String {
    match bytes {
        1_000_000_000.. => format!("{:.1} GB", bytes as f64 / 1e9),
        1_000_000.. => format!("{:.1} MB", bytes as f64 / 1e6),
        1000.. => format!("{:.1} KB", bytes as f64 / 1e3),
        _ => format!("{bytes} B"),
    }
}

/// "a.txt, b.txt and 3 more (2.0 MB)"
pub fn summary(files: &[Picked]) -> String {
    let names = files.iter().take(5).map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ");
    let more = if files.len() > 5 { format!(" and {} more", files.len() - 5) } else { String::new() };
    format!("{names}{more} ({})", size(files.iter().map(|f| f.bytes).sum()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn a_bad_choice_is_explained() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("отчёт 🙂.txt");
        std::fs::write(&file, "abc").unwrap();
        std::fs::write(folder.path().join("empty"), "").unwrap();
        let good = inspect(&json!([file, file])).await.unwrap();
        assert_eq!((good.len(), good[0].name.as_str(), good[0].bytes), (1, "отчёт 🙂.txt", 3));
        assert_eq!(summary(&good), "отчёт 🙂.txt (3 B)");
        for (bad, words) in [
            (json!([]), "Choose"),
            (json!(null), "Choose"),
            (json!([file, folder.path()]), "folder"),
            (json!([folder.path().join("gone")]), "gone cannot be read"),
            (json!([folder.path().join("empty")]), "is empty"),
        ] {
            assert!(inspect(&bad).await.is_err_and(|e| e.contains(words)), "{bad}");
        }
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!([size(12), size(2000), size(3_500_000), size(1_000_000_000)], ["12 B", "2.0 KB", "3.5 MB", "1.0 GB"]);
    }
}
