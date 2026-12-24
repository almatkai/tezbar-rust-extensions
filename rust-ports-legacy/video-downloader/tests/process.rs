mod support;

use serde_json::json;
use std::collections::HashMap;
use support::{make_fake_cli, Peer};

const FAKE_YTDL_SCRIPT: &str = r#"
import sys, json
from pathlib import Path

args = sys.argv[1:]
if "--dump-json" in args:
    url = args[-1]
    video = {
        "title": "Fake Video Title",
        "duration": 120.0,
        "sourceUrl": url,
        "formats": [
            {
                "format_id": "18",
                "vcodec": "avc1.42001E",
                "acodec": "mp4a.40.2",
                "ext": "mp4",
                "resolution": "640x360",
                "filesize": 10485760
            },
            {
                "format_id": "140",
                "vcodec": "none",
                "acodec": "mp4a.40.2",
                "ext": "m4a",
                "resolution": "audio only",
                "filesize": 2097152
            }
        ]
    }
    print(json.dumps(video))
    sys.exit(0)
elif "--print" in args:
    print("[download]  50.0% of ~ 10.00MiB at  2.00MiB/s")
    Path("media-fixture.mp4").write_bytes(b"synthetic fixture")
    print("tezbar-output: " + json.dumps("media-fixture.mp4"))
    sys.exit(0)
else:
    print("yt-dlp fake CLI")
    sys.exit(0)
"#;

const FAKE_MANAGER_SCRIPT: &str = r#"
import sys, json

args = sys.argv[1:]
if "info" in args:
    info = {
        "formulae": [
            {
                "name": "yt-dlp",
                "installed": [{"version": "2026.01.01"}]
            },
            {
                "name": "ffmpeg",
                "installed": [{"version": "7.0"}]
            }
        ]
    }
    print(json.dumps(info))
    sys.exit(0)
elif "outdated" in args:
    outdated = {
        "formulae": [
            {
                "name": "yt-dlp",
                "current_version": "2026.02.01"
            }
        ]
    }
    print(json.dumps(outdated))
    sys.exit(1)
elif "upgrade" in args:
    print("Upgraded successfully")
    sys.exit(0)
else:
    sys.exit(0)
"#;

#[cfg(unix)]
#[tokio::test]
async fn real_protocol_handshake_and_form_view() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let fake_ytdl = make_fake_cli(temp_dir.path(), "fake_ytdl.py", FAKE_YTDL_SCRIPT);
    let fake_ffmpeg = make_fake_cli(temp_dir.path(), "fake_ffmpeg.py", "import sys; sys.exit(0)");
    let fake_ffprobe = make_fake_cli(
        temp_dir.path(),
        "fake_ffprobe.py",
        "import sys; sys.exit(0)",
    );

    let mut peer = Peer::spawn(
        HashMap::new(),
        Box::new(|method, _params| match method {
            "host.clipboard.read" => Ok(json!({ "text": "" })),
            "host.selection.read" => Ok(json!({ "text": "" })),
            _ => Ok(json!(null)),
        }),
    )
    .await
    .expect("Spawn peer");

    let reply = peer
        .session_open(
            "sess-1",
            "index",
            json!({
                "downloadPath": temp_dir.path().to_str().unwrap(),
                "ytdlPath": fake_ytdl,
                "ffmpegPath": fake_ffmpeg,
                "ffprobePath": fake_ffprobe,
            }),
        )
        .await
        .expect("session.open");

    assert_eq!(reply["mode"], "view");
    assert_eq!(reply["title"], "Download Video");
    assert_eq!(reply["root"]["type"], "Form");

    // Verify flat actions shape
    let actions = reply["actions"].as_array().expect("Flat actions array");
    assert!(!actions.is_empty());
    assert_eq!(actions[0]["kind"], "submit-form");
    assert!(actions[0]["id"].as_str().unwrap().starts_with("video:"));
    assert_eq!(actions[0]["title"], "Download Video");

    peer.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn url_change_loads_metadata_and_populates_formats() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let fake_ytdl = make_fake_cli(temp_dir.path(), "fake_ytdl.py", FAKE_YTDL_SCRIPT);
    let fake_ffmpeg = make_fake_cli(temp_dir.path(), "fake_ffmpeg.py", "import sys; sys.exit(0)");
    let fake_ffprobe = make_fake_cli(
        temp_dir.path(),
        "fake_ffprobe.py",
        "import sys; sys.exit(0)",
    );

    let mut peer = Peer::spawn(HashMap::new(), Box::new(|_method, _params| Ok(json!(null))))
        .await
        .expect("Spawn peer");

    let initial = peer
        .session_open(
            "sess-2",
            "index",
            json!({
                "downloadPath": temp_dir.path().to_str().unwrap(),
                "ytdlPath": fake_ytdl,
                "ffmpegPath": fake_ffmpeg,
                "ffprobePath": fake_ffprobe,
            }),
        )
        .await
        .expect("session.open");

    // Extract actionId for url change from the rendered textfield
    let children = initial["root"]["children"].as_array().unwrap();
    let url_field = children
        .iter()
        .find(|c| c["props"]["id"] == "url")
        .expect("URL textfield");
    let url_action_id = url_field["props"]["actionId"].as_str().expect("actionId");

    let updated = peer
        .session_call(
            "sess-2",
            "extension:invoke-action",
            json!({
                "actionId": url_action_id,
                "formValues": { "value": "https://example.com/watch?v=123" }
            }),
        )
        .await
        .expect("session.call url change");

    assert_eq!(updated["mode"], "view");
    let updated_children = updated["root"]["children"].as_array().unwrap();

    // Verify Title description is updated
    let title_desc = updated_children
        .iter()
        .find(|c| c["props"]["title"] == "Title")
        .expect("Title desc");
    assert_eq!(title_desc["props"]["text"], "Fake Video Title");

    // Verify format dropdown is populated
    let format_dropdown = updated_children
        .iter()
        .find(|c| c["props"]["id"] == "format")
        .expect("Format dropdown");
    assert_eq!(format_dropdown["props"]["title"], "Format");

    peer.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn submit_download_transitions_to_result_view() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let fake_ytdl = make_fake_cli(temp_dir.path(), "fake_ytdl.py", FAKE_YTDL_SCRIPT);
    let fake_ffmpeg = make_fake_cli(temp_dir.path(), "fake_ffmpeg.py", "import sys; sys.exit(0)");
    let fake_ffprobe = make_fake_cli(
        temp_dir.path(),
        "fake_ffprobe.py",
        "import sys; sys.exit(0)",
    );

    let mut peer = Peer::spawn(HashMap::new(), Box::new(|_method, _params| Ok(json!(null))))
        .await
        .expect("Spawn peer");

    let initial = peer
        .session_open(
            "sess-3",
            "index",
            json!({
                "downloadPath": temp_dir.path().to_str().unwrap(),
                "ytdlPath": fake_ytdl,
                "ffmpegPath": fake_ffmpeg,
                "ffprobePath": fake_ffprobe,
            }),
        )
        .await
        .expect("session.open");

    let children = initial["root"]["children"].as_array().unwrap();
    let url_field = children.iter().find(|c| c["props"]["id"] == "url").unwrap();
    let url_action_id = url_field["props"]["actionId"].as_str().unwrap();

    // Load metadata
    let loaded = peer
        .session_call(
            "sess-3",
            "extension:invoke-action",
            json!({
                "actionId": url_action_id,
                "formValues": { "value": "https://example.com/watch?v=123" }
            }),
        )
        .await
        .expect("load metadata");

    let submit_action = loaded["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "submit-form")
        .expect("submit action");
    let submit_action_id = submit_action["id"].as_str().unwrap();

    // Submit form
    let running_view = peer
        .session_call(
            "sess-3",
            "extension:invoke-action",
            json!({
                "actionId": submit_action_id,
                "formValues": {
                    "url": "https://example.com/watch?v=123",
                    "format": "18#mp4",
                    "downloadPlaylist": false
                }
            }),
        )
        .await
        .expect("submit download");

    assert_eq!(running_view["title"], "Preparing Download");
    let result_view = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let reply = peer
                .session_call("sess-3", "extension:refresh-session", json!({}))
                .await
                .unwrap();
            if reply["title"] == "Download Complete" {
                break reply;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("download result");
    assert_eq!(
        std::fs::read(temp_dir.path().join("Fake Video Title (fixture).mp4")).unwrap(),
        b"synthetic fixture"
    );
    let stale = peer
        .session_call(
            "sess-3",
            "extension:invoke-action",
            json!({"actionId": submit_action_id}),
        )
        .await
        .unwrap_err();
    assert!(stale.to_string().contains("no longer available"));

    assert_eq!(result_view["mode"], "view");
    assert_eq!(result_view["root"]["type"], "Detail");
    assert_eq!(result_view["title"], "Download Complete");

    let res_actions = result_view["actions"].as_array().unwrap();
    assert!(res_actions
        .iter()
        .any(|a| a["id"].as_str().unwrap().contains(":reveal")));
    assert!(res_actions
        .iter()
        .any(|a| a["id"].as_str().unwrap().contains(":copy-path")));
    assert!(res_actions
        .iter()
        .any(|a| a["id"].as_str().unwrap().contains(":reset")));

    peer.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn stale_edited_url_submit_is_rejected() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let fake_ytdl = make_fake_cli(temp_dir.path(), "fake_ytdl.py", FAKE_YTDL_SCRIPT);
    let fake_ffmpeg = make_fake_cli(temp_dir.path(), "fake_ffmpeg.py", "import sys; sys.exit(0)");
    let fake_ffprobe = make_fake_cli(
        temp_dir.path(),
        "fake_ffprobe.py",
        "import sys; sys.exit(0)",
    );

    let mut peer = Peer::spawn(HashMap::new(), Box::new(|_method, _params| Ok(json!(null))))
        .await
        .expect("Spawn peer");

    let initial = peer
        .session_open(
            "sess-4",
            "index",
            json!({
                "downloadPath": temp_dir.path().to_str().unwrap(),
                "ytdlPath": fake_ytdl,
                "ffmpegPath": fake_ffmpeg,
                "ffprobePath": fake_ffprobe,
            }),
        )
        .await
        .expect("session.open");

    let children = initial["root"]["children"].as_array().unwrap();
    let url_action_id = children[1]["props"]["actionId"].as_str().unwrap();

    let loaded = peer
        .session_call(
            "sess-4",
            "extension:invoke-action",
            json!({
                "actionId": url_action_id,
                "formValues": { "value": "https://example.com/url_A" }
            }),
        )
        .await
        .expect("load metadata A");

    let submit_action_id = loaded["actions"][0]["id"].as_str().unwrap();

    // Submit with edited URL B without loading metadata for B
    let err = peer
        .session_call(
            "sess-4",
            "extension:invoke-action",
            json!({
                "actionId": submit_action_id,
                "formValues": {
                    "url": "https://example.com/url_B",
                    "format": "18#mp4"
                }
            }),
        )
        .await
        .unwrap_err();

    assert!(err
        .to_string()
        .contains("Formats for this URL are still loading"));

    peer.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn missing_executable_renders_installer_detail_and_refresh_recovers() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let missing_path = temp_dir.path().join("missing_ytdl.py");
    let ffmpeg_path = make_fake_cli(temp_dir.path(), "fake_ffmpeg.py", "pass");
    let ffprobe_path = make_fake_cli(temp_dir.path(), "fake_ffprobe.py", "pass");

    let mut peer = Peer::spawn(HashMap::new(), Box::new(|_method, _params| Ok(json!(null))))
        .await
        .expect("Spawn peer");

    let initial = peer
        .session_open(
            "sess-5",
            "index",
            json!({
                "downloadPath": temp_dir.path().to_str().unwrap(),
                "ytdlPath": missing_path.to_str().unwrap(),
                "ffmpegPath": ffmpeg_path,
                "ffprobePath": ffprobe_path,
            }),
        )
        .await
        .expect("session.open");

    assert_eq!(initial["mode"], "view");
    assert_eq!(initial["title"], "Install Dependencies");
    assert_eq!(initial["root"]["type"], "Detail");

    let refresh_action = initial["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"].as_str().unwrap().contains(":refresh"))
        .expect("installer refresh action");
    let refresh_id = refresh_action["id"].as_str().unwrap();

    make_fake_cli(temp_dir.path(), "missing_ytdl.py", "pass");
    let recovered = peer
        .session_call(
            "sess-5",
            "extension:invoke-action",
            json!({"actionId": refresh_id}),
        )
        .await
        .expect("refresh after install");

    assert_eq!(recovered["mode"], "view");
    assert_eq!(recovered["title"], "Download Video");
    assert_eq!(recovered["root"]["type"], "Form");

    peer.shutdown().await.expect("shutdown");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn updater_view_and_package_manager() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let fake_mgr = make_fake_cli(temp_dir.path(), "fake_brew.py", FAKE_MANAGER_SCRIPT);
    let fake_cli = make_fake_cli(temp_dir.path(), "fake_tools.py", "pass");

    let mut peer = Peer::spawn(HashMap::new(), Box::new(|_method, _params| Ok(json!(null))))
        .await
        .expect("Spawn peer");

    let initial = peer
        .session_open(
            "sess-6",
            "index",
            json!({
                "downloadPath": temp_dir.path().to_str().unwrap(),
                "homebrewPath": fake_mgr,
                "ytdlPath": fake_cli, "ffmpegPath": fake_cli, "ffprobePath": fake_cli,
            }),
        )
        .await
        .expect("session.open");

    let open_updater = initial["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"].as_str().unwrap().contains(":open-updater"))
        .expect("open-updater action");
    let open_updater_id = open_updater["id"].as_str().unwrap();

    let updater_view = peer
        .session_call(
            "sess-6",
            "extension:invoke-action",
            json!({
                "actionId": open_updater_id
            }),
        )
        .await
        .expect("open updater");

    assert_eq!(updater_view["mode"], "view");
    assert_eq!(updater_view["title"], "Update Libraries");
    let md = updater_view["root"]["props"]["markdown"].as_str().unwrap();
    assert!(md.contains("yt-dlp"));

    peer.shutdown().await.expect("shutdown");
}
