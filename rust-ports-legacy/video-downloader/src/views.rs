use crate::types::{Format, FriendlyError, LanguageOption, Video};
use crate::utils::{
    get_format_titles, get_format_value, get_formats, get_language_format_selector, has_playlist,
    is_valid_url, mp3_format, MP3_FORMAT_ID,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::view;

pub fn render_form(
    url: &str,
    video: Option<&Video>,
    loading: bool,
    warning: &str,
    friendly_error: Option<&FriendlyError>,
    selected_format: &str,
    selected_audio_lang: Option<&str>,
    download_playlist: bool,
    revision: u64,
) -> Value {
    let (video_formats, audio_formats) = get_formats(video);

    let mut all_formats = Vec::new();
    all_formats.extend_from_slice(&video_formats);
    all_formats.extend_from_slice(&audio_formats);

    let synthetic_mp3 = mp3_format();
    let is_mp3 = selected_format == MP3_FORMAT_ID;
    let active_format: Option<&Format> = if is_mp3 {
        Some(&synthetic_mp3)
    } else {
        all_formats
            .iter()
            .find(|f| get_format_value(f) == selected_format)
    };

    let medium = if is_mp3 || active_format.map(|f| f.vcodec == "none").unwrap_or(false) {
        "Audio"
    } else {
        "Video"
    };

    let title_placeholder = if let Some(v) = video {
        if !v.title.is_empty() {
            v.title.clone()
        } else {
            "—".into()
        }
    } else if let Some(err) = friendly_error {
        if err.retryable {
            "Couldn't load — click Try Again".into()
        } else {
            err.title.clone()
        }
    } else {
        "—".into()
    };

    let mut children = vec![
        json!({
            "type": "Form.Description",
            "props": {
                "title": "Title",
                "text": title_placeholder
            }
        }),
        json!({
            "type": "Form.TextField",
            "props": {
                "id": "url",
                "title": "URL",
                "value": url,
                "placeholder": "https://www.youtube.com/watch?v=ykaj0pS4A1A",
                "autoFocus": true,
                "actionId": format!("video:{revision}:change:url")
            }
        }),
    ];

    if !warning.is_empty() {
        children.push(json!({
            "type": "Form.Description",
            "props": {
                "text": warning
            }
        }));
    }

    if let Some(err) = friendly_error {
        children.push(json!({
            "type": "Form.Description",
            "props": {
                "title": "Error",
                "text": format!("{}: {}", err.title, err.message)
            }
        }));
    }

    if video.is_some() && !all_formats.is_empty() {
        let mut dropdown_children = Vec::new();

        if !video_formats.is_empty() {
            let titles = get_format_titles(&video_formats);
            let items: Vec<Value> = video_formats
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    json!({
                        "type": "Form.Dropdown.Item",
                        "props": {
                            "value": get_format_value(f),
                            "title": titles[i]
                        }
                    })
                })
                .collect();
            dropdown_children.push(json!({
                "type": "Form.Dropdown.Section",
                "props": { "title": "Video" },
                "children": items
            }));
        }

        if !audio_formats.is_empty() {
            let titles = get_format_titles(&audio_formats);
            let items: Vec<Value> = audio_formats
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    json!({
                        "type": "Form.Dropdown.Item",
                        "props": {
                            "value": get_format_value(f),
                            "title": titles[i]
                        }
                    })
                })
                .collect();
            dropdown_children.push(json!({
                "type": "Form.Dropdown.Section",
                "props": { "title": "Audio Only" },
                "children": items
            }));
        }

        children.push(json!({
            "type": "Form.Dropdown",
            "props": {
                "id": "format",
                "title": "Format",
                "value": selected_format,
                "actionId": format!("video:{revision}:change:format")
            },
            "children": dropdown_children
        }));
    }

    if let Some(vid) = video {
        if let Some(audio_langs) = crate::utils::get_audio_languages(vid) {
            if let Some(fmt) = active_format {
                if !download_playlist {
                    let available_options: Vec<&LanguageOption> = audio_langs
                        .options
                        .iter()
                        .filter(|opt| {
                            opt.code == audio_langs.original
                                || get_language_format_selector(fmt, vid, &opt.code).is_some()
                        })
                        .collect();

                    if available_options.len() > 1 {
                        let items: Vec<Value> = available_options
                            .iter()
                            .map(|opt| {
                                json!({
                                    "type": "Form.Dropdown.Item",
                                    "props": {
                                        "value": opt.code,
                                        "title": opt.name
                                    }
                                })
                            })
                            .collect();

                        let current_lang = selected_audio_lang.unwrap_or(&audio_langs.original);
                        children.push(json!({
                            "type": "Form.Dropdown",
                            "props": {
                                "id": "audioLanguage",
                                "title": "Audio Language",
                                "value": current_lang,
                                "actionId": format!("video:{revision}:change:audioLanguage")
                            },
                            "children": items
                        }));
                    }
                }
            }
        }
    }

    if has_playlist(url) {
        children.push(json!({
            "type": "Form.Checkbox",
            "props": {
                "id": "downloadPlaylist",
                "title": "Playlist",
                "label": "Download entire playlist",
                "info": "This URL is part of a playlist. Leave unchecked to download only the video shown above.",
                "value": download_playlist,
                "actionId": format!("video:{revision}:change:playlist")
            }
        }));
    }

    let root = json!({
        "type": "Form",
        "props": {
            "isLoading": loading,
            "searchBarAccessory": {
                "text": "Supported Sites",
                "target": "https://github.com/yt-dlp/yt-dlp/blob/master/supportedsites.md"
            }
        },
        "children": children
    });

    let mut actions = vec![json!({
        "id": format!("video:{revision}:submit"),
        "title": format!("Download {medium}"),
        "kind": "submit-form"
    })];

    let can_retry = (friendly_error.map(|e| e.retryable).unwrap_or(false))
        || (video.is_none() && !loading && friendly_error.is_none() && is_valid_url(url));

    if can_retry {
        actions.push(json!({
            "id": format!("video:{revision}:try-again"),
            "title": "Try Again"
        }));
    }

    actions.push(json!({
        "id": format!("video:{revision}:open-updater"),
        "title": "Update Libraries"
    }));

    view("Download Video", root, actions)
}

pub fn render_installer(missing_binary: &str, is_mac: bool, revision: u64) -> Value {
    let markdown = if is_mac {
        format!(
            "# Install {missing_binary}\n\n\
            The `{missing_binary}` executable was not found. Please install it using Homebrew:\n\n\
            ```bash\n\
            brew install yt-dlp ffmpeg\n\
            ```"
        )
    } else {
        format!(
            "# Install {missing_binary}\n\n\
            The `{missing_binary}` executable was not found. Please install it using Winget:\n\n\
            ```cmd\n\
            winget install --id=yt-dlp.yt-dlp -e\n\
            ```"
        )
    };

    let root = json!({
        "type": "Detail",
        "props": {
            "markdown": markdown
        }
    });

    let install_title = if is_mac {
        "Install with Homebrew"
    } else {
        "Install with Winget"
    };

    let actions = vec![
        json!({
            "id": format!("installer:{revision}:install"),
            "title": install_title
        }),
        json!({
            "id": format!("installer:{revision}:refresh"),
            "title": "Refresh"
        }),
        json!({
            "id": format!("installer:{revision}:open-preferences"),
            "title": "Open Extension Preferences"
        }),
        json!({
            "id": format!("installer:{revision}:open-guide"),
            "title": "Open Installation Guide"
        }),
    ];

    view("Install Dependencies", root, actions)
}

pub fn render_updater(
    versions: &HashMap<String, String>,
    outdated: &HashMap<String, String>,
    checked: bool,
    check_error: &str,
    upgrading_message: &str,
    revision: u64,
) -> Value {
    let mut lines = Vec::new();
    lines.push("## Versions\n".into());

    if !checked && check_error.is_empty() && upgrading_message.is_empty() {
        lines.push("Checking versions...\n".into());
    } else if !check_error.is_empty() {
        lines.push(format!("> ⚠️ Couldn't check versions: {check_error}\n"));
    } else {
        for (cli, version) in versions {
            let status = if let Some(new_v) = outdated.get(cli) {
                if !new_v.is_empty() {
                    format!("(update available: {new_v})")
                } else {
                    "(up to date)".into()
                }
            } else {
                "(up to date)".into()
            };
            lines.push(format!("- **{cli}**: {version} {status}\n"));
        }
    }

    if !upgrading_message.is_empty() {
        lines.push(format!("\n> 🔄 **{upgrading_message}**\n"));
    }

    let root = json!({
        "type": "Detail",
        "props": {
            "markdown": lines.join("\n"),
            "isLoading": !checked && upgrading_message.is_empty() && check_error.is_empty()
        }
    });

    let mut actions = vec![
        json!({
            "id": format!("updater:{revision}:back"),
            "title": "Back"
        }),
        json!({
            "id": format!("updater:{revision}:refresh"),
            "title": "Refresh"
        }),
    ];

    if !outdated.is_empty() {
        actions.push(json!({
            "id": format!("updater:{revision}:upgrade"),
            "title": "Upgrade All"
        }));
    }

    view("Update Libraries", root, actions)
}

pub fn render_progress(title: &str, progress: &Value, canceling: bool, cancel_id: &str) -> Value {
    let (heading, status) = if canceling {
        (
            "Canceling Download",
            "Stopping yt-dlp and its media processes?",
        )
    } else {
        (
            progress["title"].as_str().unwrap_or("Preparing Download"),
            progress["message"].as_str().unwrap_or("Starting yt-dlp?"),
        )
    };
    let actions = if canceling {
        vec![]
    } else {
        vec![json!({"id": cancel_id, "title": "Cancel Download"})]
    };
    view(
        heading,
        json!({"type": "Detail", "props": {"markdown": format!("# {heading}\n\n{status}\n\n{}", markdown_text(title))}}),
        actions,
    )
}

fn markdown_text(text: &str) -> String {
    text.chars()
        .flat_map(|ch| {
            let escaped = matches!(
                ch,
                '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '~' | '!'
            );
            escaped
                .then_some('\\')
                .into_iter()
                .chain(std::iter::once(ch))
        })
        .collect()
}

pub fn render_result(result_val: &Value, is_mac: bool, revision: u64) -> Value {
    let outcome = result_val["outcome"].as_str().unwrap_or("failed");
    let title = markdown_text(result_val["title"].as_str().unwrap_or("Video"));
    let file_path = markdown_text(result_val["filePath"].as_str().unwrap_or(""));
    let last_error = markdown_text(
        result_val["lastError"]
            .as_str()
            .unwrap_or("Download failed"),
    );
    let logs = result_val["logs"].as_str().unwrap_or("");
    let real_downloads = result_val["realDownloads"].as_u64().unwrap_or(0);
    let skipped_downloads = result_val["skippedDownloads"].as_u64().unwrap_or(0);

    let reveal_title = if is_mac {
        "Open in Finder"
    } else {
        "Open in Explorer"
    };

    let (heading, markdown, actions) = match outcome {
        "success" => {
            let md = format!(
                "# Download Complete\n\n\
                **{title}** has been successfully downloaded.\n\n\
                **File:** {file_path}"
            );
            let mut acts = vec![];
            if !file_path.is_empty() {
                acts.push(json!({
                    "id": format!("video:{revision}:reveal"),
                    "title": reveal_title
                }));
                acts.push(json!({
                    "id": format!("video:{revision}:copy-file"),
                    "title": "Copy File"
                }));
                acts.push(json!({
                    "id": format!("video:{revision}:copy-path"),
                    "title": "Copy File Path"
                }));
            }
            acts.push(json!({
                "id": format!("video:{revision}:reset"),
                "title": "Download Another Video"
            }));
            ("Download Complete", md, acts)
        }
        "skipped" => {
            let md = format!(
                "# Media Already Downloaded\n\n\
                **{title}** was already in your download folder and was skipped by yt-dlp.\n\n\
                **File:** {file_path}"
            );
            let mut acts = vec![];
            if !file_path.is_empty() {
                acts.push(json!({
                    "id": format!("video:{revision}:reveal"),
                    "title": reveal_title
                }));
                acts.push(json!({
                    "id": format!("video:{revision}:copy-file"),
                    "title": "Copy File"
                }));
                acts.push(json!({
                    "id": format!("video:{revision}:copy-path"),
                    "title": "Copy File Path"
                }));
            }
            acts.push(json!({
                "id": format!("video:{revision}:reset"),
                "title": "Download Another Video"
            }));
            ("Media Already Downloaded", md, acts)
        }
        "mixed" => {
            let md = format!(
                "# Download Complete (Mixed)\n\n\
                **{title}**: {real_downloads} downloaded, {skipped_downloads} already present.\n\n\
                **File:** {file_path}"
            );
            let mut acts = vec![];
            if !file_path.is_empty() {
                acts.push(json!({
                    "id": format!("video:{revision}:reveal"),
                    "title": reveal_title
                }));
                acts.push(json!({
                    "id": format!("video:{revision}:copy-file"),
                    "title": "Copy File"
                }));
                acts.push(json!({
                    "id": format!("video:{revision}:copy-path"),
                    "title": "Copy File Path"
                }));
            }
            acts.push(json!({
                "id": format!("video:{revision}:reset"),
                "title": "Download Another Video"
            }));
            ("Download Complete", md, acts)
        }
        "canceled" => {
            let md = format!(
                "# Download Cancelled\n\n\
                The download for **{title}** was cancelled."
            );
            let acts = vec![
                json!({
                    "id": format!("video:{revision}:try-again"),
                    "title": "Try Again"
                }),
                json!({
                    "id": format!("video:{revision}:reset"),
                    "title": "Back to Form"
                }),
            ];
            ("Download Cancelled", md, acts)
        }
        _ => {
            let mut md = format!(
                "# Download Failed\n\n\
                > **Error:** {last_error}\n\n"
            );
            if !logs.is_empty() {
                md.push_str("### Logs\n\n");
                for line in logs.lines() {
                    md.push_str(&format!("    {line}\n"));
                }
            }
            let mut acts = vec![];
            if !logs.is_empty() {
                acts.push(json!({
                    "id": format!("video:{revision}:copy-logs"),
                    "title": "Copy Logs"
                }));
            }
            if !file_path.is_empty() {
                acts.push(json!({"id": format!("video:{revision}:reveal"), "title": reveal_title}));
            } else {
                acts.push(json!({"id": format!("video:{revision}:open-updater"), "title": "Update Libraries"}));
            }
            acts.push(json!({
                "id": format!("video:{revision}:try-again"),
                "title": "Try Again"
            }));
            acts.push(json!({
                "id": format!("video:{revision}:reset"),
                "title": "Back to Form"
            }));
            ("Download Failed", md, acts)
        }
    };

    let root = json!({
        "type": "Detail",
        "props": {
            "markdown": markdown,
            "isLoading": false
        }
    });

    view(heading, root, actions)
}
