use serde_json::Value;
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempPath;
use tokio::process::Command;

pub struct FreeCad {
    interpreter: PathBuf,
    root: PathBuf,
}

impl FreeCad {
    pub fn from_preferences(preferences: &Value) -> Result<Self, String> {
        let configured = &preferences["freeCADPath"];
        let path = configured
            .as_str()
            .or_else(|| configured["path"].as_str())
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(Path::new)
            .ok_or("Configure the FreeCAD installation path in extension preferences.")?;

        if !path.is_absolute() {
            return Err("Enter the full path to the FreeCAD installation.".into());
        }

        let root = installation_root(path);
        let interpreter = interpreter_candidates(&root)
            .into_iter()
            .find(|path| path.is_file())
            .ok_or_else(|| format!("Could not find FreeCAD's Python under {}.", root.display()))?;
        Ok(Self { interpreter, root })
    }

    pub async fn convert(
        &self,
        helper: &Path,
        source: &Path,
        directory: &Path,
        suffix: &str,
    ) -> Result<PathBuf, String> {
        if !directory.is_dir() {
            return Err(format!(
                "Cannot access output folder {}.",
                directory.display()
            ));
        }
        let staging = tempfile::Builder::new()
            .prefix(".tezbar-convert-")
            .tempdir_in(directory)
            .map_err(|error| format!("Cannot stage output in {}: {error}", directory.display()))?;
        let output = staging.path().join(format!("model.{suffix}"));
        let diagnostics = staging.path().join("freecad-error.txt");
        let stderr = File::create(&diagnostics)
            .map_err(|error| format!("Cannot write conversion diagnostics: {error}"))?;
        let mut command = Command::new(&self.interpreter);
        command
            .args(["-I", "-B"])
            .arg(helper)
            .arg(&self.root)
            .arg(source)
            .arg(&output)
            .current_dir(staging.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr)
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW

        let status = tokio::time::timeout(Duration::from_secs(120), command.status())
            .await
            .map_err(|_| "FreeCAD timed out converting this model.")?
            .map_err(|error| format!("Could not start FreeCAD's Python: {error}"))?;
        if !status.success() {
            let details = read_diagnostics(&diagnostics);
            return Err(match details {
                Some(details) => format!("FreeCAD failed ({status}). {details}"),
                None => format!("FreeCAD failed ({status})."),
            });
        }
        let file = fs::symlink_metadata(&output)
            .map_err(|_| "FreeCAD did not create the requested output file.")?;
        if !file.is_file() || file.len() == 0 {
            return Err("FreeCAD did not create a nonempty output file.".into());
        }

        let stem = source
            .file_stem()
            .ok_or("The selected model has no filename.")?;
        publish(TempPath::from_path(output), directory, stem, suffix)
            .map_err(|error| format!("Could not save the converted model: {error}"))
    }
}

fn installation_root(path: &Path) -> PathBuf {
    if cfg!(windows) {
        let directory = if path.is_file() {
            path.parent().unwrap_or(path)
        } else {
            path
        };
        if directory
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
        {
            directory.parent().unwrap_or(directory).into()
        } else {
            directory.into()
        }
    } else {
        path.ancestors()
            .find(|ancestor| ancestor.extension() == Some(OsStr::new("app")))
            .unwrap_or(path)
            .into()
    }
}

fn interpreter_candidates(root: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        return [root.join("bin"), root.into()]
            .into_iter()
            .map(|bin| bin.join("python.exe"))
            .collect();
    }
    [
        root.join("Contents/Resources/bin"),
        root.join("Contents/bin"),
        root.join("Contents/MacOS"),
        root.join("bin"),
    ]
    .iter()
    .flat_map(|bin| [bin.join("python"), bin.join("python3")])
    .collect()
}

fn read_diagnostics(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let offset = file.metadata().ok()?.len().saturating_sub(2048);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut bytes = Vec::new();
    file.take(2048).read_to_end(&mut bytes).ok()?;
    String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

pub fn selected_models(files: Value) -> Result<Vec<PathBuf>, String> {
    let files: Vec<PathBuf> = serde_json::from_value(files)
        .map_err(|_| "The file manager returned an invalid selection.")?;
    Ok(files
        .into_iter()
        .filter(|file| file.is_absolute() && is_model(file) && file.is_file())
        .collect())
}

fn is_model(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(OsStr::to_str) else {
        return false;
    };
    [
        "step", "stp", "stl", "obj", "iges", "igs", "x3d", "x3dz", "3mf", "brep", "brp", "smf",
        "ply", "iv",
    ]
    .iter()
    .any(|model| extension.eq_ignore_ascii_case(model))
}

pub fn destination(source: &Path, preference: &Value) -> Result<PathBuf, String> {
    let home_folder = match preference.as_str() {
        Some("saveToDownloads") => "Downloads",
        Some("saveToDesktop") => "Desktop",
        _ => {
            return source
                .parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| "The model has no containing folder.".into());
        }
    };
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let root = env::var_os(home)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("Cannot determine the current user's home folder.")?;
    Ok(root.join(home_folder))
}

fn publish(
    mut staged: TempPath,
    directory: &Path,
    stem: &OsStr,
    suffix: &str,
) -> io::Result<PathBuf> {
    for number in 1..=10_000 {
        let mut name = OsString::from(stem);
        if number > 1 {
            name.push(format!(" ({number})"));
        }
        name.push(format!(".{suffix}"));
        let output = directory.join(name);
        match staged.persist_noclobber(&output) {
            Ok(()) => return Ok(output),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => staged = error.path,
            Err(error) => return Err(error.error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No available filename for this model.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_selection_filters_unsupported_missing_and_relative_paths() {
        let folder = tempfile::tempdir().unwrap();
        let accepted = folder.path().join("panel.StEp");
        let excluded = folder.path().join("panel.off");
        fs::write(&accepted, b"selected").unwrap();
        fs::write(&excluded, b"export only").unwrap();
        let input = json!([
            accepted,
            excluded,
            folder.path().join("missing.stl"),
            "relative.obj"
        ]);
        assert_eq!(selected_models(input).unwrap(), [accepted]);
        assert!(selected_models(json!({"paths": []})).is_err());
    }

    #[test]
    fn published_models_preserve_originals_and_existing_results() {
        let folder = tempfile::tempdir().unwrap();
        let stem = OsStr::new("panel v2");
        let source = folder.path().join("panel v2.stl");
        let prior = folder.path().join("panel v2 (2).stl");
        let staged = folder.path().join(".staged.stl");
        fs::write(&source, b"source").unwrap();
        fs::write(&prior, b"previous").unwrap();
        fs::write(&staged, b"converted").unwrap();
        let result = publish(TempPath::from_path(staged), folder.path(), stem, "stl").unwrap();
        assert_eq!(result, folder.path().join("panel v2 (3).stl"));
        assert_eq!(fs::read(source).unwrap(), b"source");
        assert_eq!(fs::read(prior).unwrap(), b"previous");
        assert_eq!(fs::read(result).unwrap(), b"converted");
    }

    #[test]
    fn both_step_file_extensions_are_accepted() {
        assert!(is_model(Path::new("as exported.step")));
        assert!(is_model(Path::new("quick export.stp")));
        assert!(is_model(Path::new("solid.BREP")));
        assert!(!is_model(Path::new("file.obj.zip")));
    }

    #[test]
    fn installation_accepts_text_and_file_picker_values() {
        let root = tempfile::tempdir().unwrap();
        let bin = if cfg!(windows) {
            root.path().join("bin")
        } else {
            root.path().join("Contents/Resources/bin")
        };
        fs::create_dir_all(&bin).unwrap();
        let executable = bin.join(if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        });
        fs::write(&executable, b"not executed").unwrap();
        for value in [json!(root.path()), json!({"path": root.path()})] {
            let settings = json!({"freeCADPath": value});
            assert_eq!(
                FreeCad::from_preferences(&settings).unwrap().interpreter,
                executable
            );
        }
    }
}
