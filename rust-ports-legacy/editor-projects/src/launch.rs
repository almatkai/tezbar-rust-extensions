use crate::{jetbrains, local_path, metadata, plain, text, Editor, Project};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;

pub async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> Result<Value, String> {
    let result = ctx.host(method, params).await?;
    if result == false || result["ok"] == false || result["success"] == false {
        Err("Tezbar rejected the requested desktop action".into())
    } else {
        Ok(result)
    }
}

pub async fn open(ctx: &ExtensionContext, target: &str) -> Result<Value, String> {
    effect(ctx, "host.shell.open", json!({"target":target})).await
}

pub async fn with_app(ctx: &ExtensionContext, path: &str, app: &str) -> Result<Value, String> {
    effect(
        ctx,
        "host.shell.openWithApp",
        json!({"path":path,"appPath":app}),
    )
    .await
}

pub async fn app(ctx: &ExtensionContext, editor: Editor, prefs: &Value) -> Result<String, String> {
    let preferred = match editor {
        Editor::VsCode => metadata::selected_app(prefs, "vscodeApp"),
        Editor::JetBrains => text(prefs, "toolsInstall"),
        _ => "",
    };
    if local_path(preferred) && Path::new(preferred).exists() {
        if editor != Editor::JetBrains || preferred.ends_with(".app") || preferred.ends_with(".exe")
        {
            return Ok(preferred.into());
        }
    }
    let catalog = effect(ctx, "host.apps.list", json!({})).await?;
    let (bundle, aliases): (&str, &[&str]) = match editor {
        Editor::VsCode => match metadata::code_product(preferred) {
            "Code" => (
                "com.microsoft.VSCode",
                &["Visual Studio Code", "Visual Studio Code (User)", "VS Code"],
            ),
            "Code - Insiders" => (
                "com.microsoft.VSCodeInsiders",
                &[
                    "Visual Studio Code - Insiders",
                    "Visual Studio Code - Insiders (User)",
                    "Visual Studio Code Insiders",
                ],
            ),
            "VSCodium" => ("com.vscodium", &["VSCodium", "VSCodium (User)"]),
            "Cursor" => (
                "com.todesktop.230313mzl4w4u92",
                &["Cursor", "Cursor (User)"],
            ),
            _ => return Err("The selected VS Code application could not be found".into()),
        },
        Editor::Cursor => (
            "com.todesktop.230313mzl4w4u92",
            &["Cursor", "Cursor (User)"],
        ),
        Editor::Zed => match metadata::build(prefs) {
            "Zed Preview" => (
                "dev.zed.Zed-Preview",
                &["Zed Preview", "Zed Preview (User)"],
            ),
            "Zed Dev" => ("dev.zed.Zed-Dev", &["Zed Dev", "Zed Dev (User)"]),
            _ => ("dev.zed.Zed", &["Zed", "Zed (User)"]),
        },
        Editor::JetBrains => (
            "com.jetbrains.toolbox",
            &["JetBrains Toolbox", "JetBrains Toolbox (User)"],
        ),
    };
    catalog
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|record| {
            let matches = if cfg!(target_os = "macos") {
                record["bundleId"] == bundle
            } else {
                aliases
                    .iter()
                    .any(|alias| text(record, "name").eq_ignore_ascii_case(alias))
            };
            let path = text(record, "path");
            (matches && local_path(path)).then(|| path.to_owned())
        })
        .ok_or_else(|| format!("{} is missing from Tezbar's application list", aliases[0]))
}

pub async fn auxiliary(ctx: &ExtensionContext, prefs: &Value, key: &str) -> Result<String, String> {
    let selected = metadata::selected_app(prefs, key);
    if local_path(selected) && Path::new(selected).exists() {
        return Ok(selected.into());
    }
    let catalog = effect(ctx, "host.apps.list", json!({})).await?;
    catalog
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|item| {
            let path = text(item, "path");
            let matches = item["bundleId"] == selected && !selected.is_empty()
                || (cfg!(windows)
                    && key == "terminalApp"
                    && matches!(text(item, "name"), "Terminal" | "Windows Terminal"));
            (matches && local_path(path)).then(|| path.to_owned())
        })
        .ok_or_else(|| "Choose an installed application in extension preferences".into())
}

pub async fn selected(ctx: &ExtensionContext) -> Result<Vec<String>, String> {
    let value = effect(
        ctx,
        "host.selection.read",
        json!({
            "kind":"files","includeDirectories":true,"fallbackToCurrentDirectory":true
        }),
    )
    .await?;
    let mut seen = std::collections::HashSet::new();
    let paths: Vec<_> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|path| local_path(path) && seen.insert(*path))
        .take(64)
        .map(str::to_owned)
        .collect();
    if paths.is_empty() {
        return Err("Select a file or folder in Finder or File Explorer".into());
    }
    Ok(paths)
}

struct Cli {
    executable: PathBuf,
    node_script: Option<PathBuf>,
}

fn windows_candidates(app: &str, name: &str, tail: &str) -> Vec<PathBuf> {
    let mut result = Vec::new();
    if let Some(parent) = Path::new(app)
        .parent()
        .filter(|_| app.to_ascii_lowercase().ends_with(".exe"))
    {
        result.push(parent.join(tail));
    }
    if let Ok(base) = metadata::local_data() {
        result.push(base.join("Programs").join(name).join(tail));
    }
    if let Some(base) = std::env::var_os("ProgramFiles") {
        result.push(PathBuf::from(base).join(name).join(tail));
    }
    result
}

fn cli(editor: Editor, app: &str, prefs: &Value) -> Option<Cli> {
    let executable = match (editor, cfg!(windows)) {
        (Editor::Cursor, false) => Path::new(app).join("Contents/Resources/app/bin/cursor"),
        (Editor::Cursor, true) => {
            let (executable, node_script) = windows_candidates(app, "Cursor", "Cursor.exe")
                .into_iter()
                .find_map(|exe| {
                    let js = exe.parent()?.join("resources/app/out/cli.js");
                    (exe.is_file() && js.is_file()).then_some((exe, js))
                })?;
            return Some(Cli {
                executable,
                node_script: Some(node_script),
            });
        }
        (Editor::Zed, false) => Path::new(app).join("Contents/MacOS/cli"),
        (Editor::Zed, true) => windows_candidates(app, metadata::build(prefs), "bin/zed.exe")
            .into_iter()
            .find(|path| path.is_file())?,
        _ => return None,
    };
    executable.is_file().then_some(Cli {
        executable,
        node_script: None,
    })
}

pub async fn run_cli(
    editor: Editor,
    app: &str,
    prefs: &Value,
    args: &[String],
) -> Result<(), String> {
    let cli = cli(editor, app, prefs)
        .ok_or("This action requires the editor's installed command-line launcher")?;
    if !args.iter().all(|arg| plain(arg, 16_384)) {
        return Err("Invalid editor command argument".into());
    }
    // Tezbar ends every process this extension started soon after the command closes. The editor
    // window has to stay, so it is started outside; managing editor extensions opens no window.
    #[cfg(windows)]
    if !args.iter().any(|arg| arg.ends_with("install-extension")) {
        return crate::detached::start(&cli.executable, args)
            .map_err(|error| format!("Could not start the editor: {error}"));
    }
    let mut command = tokio::process::Command::new(cli.executable);
    if let Some(script) = cli.node_script {
        command.env("ELECTRON_RUN_AS_NODE", "1").arg(script);
    }
    command.args(args);
    run_command(command).await
}

async fn run_command(mut command: tokio::process::Command) -> Result<(), String> {
    use std::process::Stdio;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let status = tokio::time::timeout(Duration::from_secs(20), command.status())
        .await
        .map_err(|_| "The editor launcher timed out")?
        .map_err(|_| "Could not start the editor launcher")?;
    if !status.success() {
        return Err("The editor launcher rejected the request".into());
    }
    Ok(())
}

pub async fn project(
    ctx: &ExtensionContext,
    editor: Editor,
    project: &Project,
    prefs: &Value,
) -> Result<(), String> {
    if editor == Editor::JetBrains {
        if !Path::new(&project.path).exists() && project.protocol.is_empty() {
            return Err("The project path is no longer available".into());
        }
        if let Some(script) = jetbrains::script(&project.extra, prefs) {
            let mut command = tokio::process::Command::new(script);
            command.arg(&project.path);
            run_command(command).await?;
        } else if !project.protocol.is_empty() {
            open(ctx, &project.protocol).await?;
        } else if !project.app.is_empty() {
            with_app(ctx, &project.path, &project.app).await?;
        } else {
            return Err("Install this IDE in Toolbox or configure its shell scripts".into());
        }
        return Ok(());
    }
    if project.path.starts_with("vscode-remote://") {
        let scheme = match editor {
            Editor::Cursor => "cursor",
            _ => match metadata::code_product(metadata::selected_app(prefs, "vscodeApp")) {
                "Code - Insiders" => "vscode-insiders",
                "VSCodium" => "vscodium",
                "Cursor" => "cursor",
                _ => "vscode",
            },
        };
        let url = metadata::vscode_uri(
            &project.path,
            scheme,
            editor == Editor::Cursor && prefs["closeOtherWindows"] != true,
        )
        .ok_or("Invalid remote project URI")?;
        open(ctx, &url).await?;
        return Ok(());
    }
    let app = app(ctx, editor, prefs).await?;
    if editor == Editor::Zed
        && (prefs["openInNewWindow"] == true
            || project.paths.len() > 1
            || project.group == "WSL"
            || project.group == "SSH")
    {
        let args = (prefs["openInNewWindow"] == true)
            .then(|| "-n".into())
            .into_iter();
        let wsl = (project.group == "WSL")
            .then(|| ["--wsl".into(), project.extra.clone()])
            .into_iter()
            .flatten();
        let args: Vec<_> = args.chain(wsl).chain(project.paths.clone()).collect();
        run_cli(editor, &app, prefs, &args).await?;
    } else if editor == Editor::Cursor && prefs["closeOtherWindows"] == true {
        run_cli(
            editor,
            &app,
            prefs,
            &["--reuse-window".into(), project.path.clone()],
        )
        .await?;
    } else {
        with_app(ctx, &project.path, &app).await?;
    }
    Ok(())
}
