#[path = "../src/paths.rs"]
mod paths;
#[path = "../src/types.rs"]
mod types;
#[path = "../src/utils.rs"]
mod utils;
#[path = "../src/views.rs"]
mod views;

use types::{Format, Preferences, Video};
use utils::*;

fn main() {
    println!("Running video-downloader loopback tests...");

    test_url_normalization();
    test_url_validation();
    test_playlist_detection();
    test_title_sanitization();
    test_time_formatting();
    test_filesize_formatting();
    test_codec_formatting();
    test_formats_and_titles();
    test_audio_languages_and_selectors();
    test_friendly_errors();
    test_srt_cleanup();
    test_log_redaction();
    test_paths_and_preferences();
    test_flat_actions_wire_shape();

    println!("All video-downloader loopback tests passed successfully!");
}

fn test_url_normalization() {
    assert_eq!(
        normalize_video_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
    );
    assert_eq!(
        normalize_video_url("https://vimeo.com/123456789/abcdef0123"),
        "https://player.vimeo.com/video/123456789?h=abcdef0123"
    );
    assert_eq!(
        normalize_video_url("vimeo.com/987654321/fedcba9876?param=1"),
        "https://player.vimeo.com/video/987654321?h=fedcba9876"
    );
    println!("  ✔ url_normalization passed");
}

fn test_url_validation() {
    assert!(is_valid_url("https://www.youtube.com/watch?v=abc"));
    assert!(is_valid_url("http://example.com/video.mp4"));
    assert!(is_valid_url("vimeo.com/123456789/abcdef"));
    assert!(is_valid_url("youtube.com/watch?v=abc"));
    assert!(!is_valid_url(""));
    assert!(!is_valid_url("not a url"));
    assert!(!is_valid_url("https://"));
    println!("  ✔ url_validation passed");
}

fn test_playlist_detection() {
    assert!(has_playlist(
        "https://www.youtube.com/watch?v=abc&list=PL12345"
    ));
    assert!(has_playlist(
        "https://www.youtube.com/playlist?list=PL12345"
    ));
    assert!(!has_playlist("https://www.youtube.com/watch?v=abc"));
    println!("  ✔ playlist_detection passed");
}

fn test_title_sanitization() {
    let raw = "Video: Title / With <Invalid> Characters? *Yes* | And \"Quotes\"";
    let sanitized = sanitize_video_title(raw);
    assert!(!sanitized.contains(':'));
    if cfg!(windows) {
        assert!(!sanitized.contains('/'));
        assert!(!sanitized.contains('\\'));
        assert!(!sanitized.contains('<'));
        assert!(!sanitized.contains('>'));
        assert!(!sanitized.contains('"'));
        assert!(!sanitized.contains('|'));
        assert!(!sanitized.contains('?'));
        assert!(!sanitized.contains('*'));
    }

    assert_eq!(
        sanitize_video_title("My Video...   "),
        if cfg!(windows) {
            "My Video"
        } else {
            "My Video..."
        }
    );
    assert_eq!(sanitize_video_title("    "), "untitled");

    let long_title = "Word ".repeat(60);
    let capped = sanitize_video_title(&long_title);
    assert!(capped.chars().count() <= 200);
    assert!(!capped.ends_with(' '));
    println!("  ✔ title_sanitization passed");
}

fn test_time_formatting() {
    assert_eq!(parse_hhmm("03:45").unwrap(), 225);
    assert_eq!(parse_hhmm("01:10:05").unwrap(), 4205);
    assert!(parse_hhmm("invalid").is_err());

    assert_eq!(format_hhmm(225), "03:45");
    assert_eq!(format_hhmm(4205), "01:10:05");
    assert!(is_valid_hhmm("04:30"));
    assert!(is_valid_hhmm(""));
    assert!(!is_valid_hhmm("abc"));
    println!("  ✔ time_formatting passed");
}

fn test_filesize_formatting() {
    assert_eq!(format_filesize(Some(500), None), "500 B");
    assert_eq!(format_filesize(Some(2048), None), "2.00 KiB");
    assert_eq!(format_filesize(Some(10485760), None), "10.00 MiB");
    assert_eq!(format_filesize(Some(1073741824), None), "1.00 GiB");
    assert_eq!(format_filesize(None, Some(5242880)), "5.00 MiB");
    assert_eq!(format_filesize(None, None), "");
    println!("  ✔ filesize_formatting passed");
}

fn test_codec_formatting() {
    let mut f = Format {
        vcodec: "avc1.640028".into(),
        ext: "mp4".into(),
        ..Default::default()
    };
    assert_eq!(format_codec(&f), "H.264");

    f.vcodec = "vp09.00.51.08".into();
    f.ext = "webm".into();
    assert_eq!(format_codec(&f), "VP9");

    f.vcodec = "none".into();
    f.acodec = "opus".into();
    f.ext = "webm".into();
    assert_eq!(format_codec(&f), "Opus");
    println!("  ✔ codec_formatting passed");
}

fn test_formats_and_titles() {
    let video = Video {
        title: "Test Video".into(),
        duration: 60.0,
        live_status: None,
        source_url: Some("https://example.com/test".into()),
        formats: vec![
            Format {
                format_id: "18".into(),
                vcodec: "avc1.42001E".into(),
                acodec: "mp4a.40.2".into(),
                ext: "mp4".into(),
                resolution: "640x360".into(),
                filesize: Some(10485760),
                ..Default::default()
            },
            Format {
                format_id: "137".into(),
                vcodec: "avc1.640028".into(),
                acodec: "none".into(),
                ext: "mp4".into(),
                resolution: "1920x1080".into(),
                filesize: Some(52428800),
                ..Default::default()
            },
            Format {
                format_id: "140".into(),
                vcodec: "none".into(),
                acodec: "mp4a.40.2".into(),
                ext: "m4a".into(),
                resolution: "audio only".into(),
                filesize: Some(2097152),
                ..Default::default()
            },
        ],
    };

    let (video_formats, audio_formats) = get_formats(Some(&video));
    assert_eq!(video_formats.len(), 2);
    assert_eq!(audio_formats.len(), 2); // mp3 synthetic + 140

    assert_eq!(audio_formats[0].format_id, "bestaudio");
    assert_eq!(audio_formats[0].ext, "mp3");
    assert_eq!(get_format_value(&audio_formats[0]), MP3_FORMAT_ID);

    let v_titles = get_format_titles(&video_formats);
    assert_eq!(v_titles.len(), 2);
    println!("  ✔ formats_and_titles passed");
}

fn test_audio_languages_and_selectors() {
    let video = Video {
        title: "Multilingual Video".into(),
        duration: 100.0,
        live_status: None,
        source_url: Some("https://example.com/multi".into()),
        formats: vec![
            Format {
                format_id: "18".into(),
                vcodec: "avc1".into(),
                acodec: "mp4a".into(),
                ext: "mp4".into(),
                language: Some("en".into()),
                ..Default::default()
            },
            Format {
                format_id: "140-1".into(),
                vcodec: "none".into(),
                acodec: "mp4a".into(),
                ext: "m4a".into(),
                language: Some("en".into()),
                format_note: Some("original".into()),
                ..Default::default()
            },
            Format {
                format_id: "140-2".into(),
                vcodec: "none".into(),
                acodec: "mp4a".into(),
                ext: "m4a".into(),
                language: Some("es".into()),
                ..Default::default()
            },
        ],
    };

    let langs = get_audio_languages(&video).expect("audio languages");
    assert_eq!(langs.original, "en");
    assert_eq!(langs.options.len(), 2);

    let mp3 = mp3_format();
    let es_sel = get_language_format_selector(&mp3, &video, "es");
    assert_eq!(es_sel, Some("ba[language=es]".into()));

    let orig_sel = get_language_format_selector(&mp3, &video, "en");
    assert_eq!(orig_sel, Some("ba[language=en]".into()));

    println!("  ✔ audio_languages_and_selectors passed");
}

fn test_friendly_errors() {
    let err = describe_ytdlp_error("ERROR: Private video. Sign in if you've been granted access.");
    assert_eq!(err.title, "Video Requires Sign-In");
    assert!(!err.retryable);

    let err2 = describe_ytdlp_error("HTTP Error 429: Too Many Requests");
    assert_eq!(err2.title, "Rate Limited");
    assert!(err2.retryable);
    println!("  ✔ friendly_errors passed");
}

fn test_srt_cleanup() {
    let raw_srt = "1\n00:00:00,000 --> 00:00:01,000\nHello world\n\n2\n00:00:01,000 --> 00:00:02,000\nHello world and welcome\n\n3\n00:00:02,000 --> 00:00:03,000\nand welcome to this video";
    let cleaned = clean_srt(raw_srt);
    assert!(cleaned.contains("Hello world"));
    assert!(cleaned.contains("welcome to this video"));
    println!("  ✔ srt_cleanup passed");
}

fn test_log_redaction() {
    let input = "ERROR: https://example.com/video?secret=123#token\n--cookies-from-browser chrome";
    let normal = redact_logs(input, false);
    assert!(normal.contains("--cookies-from-browser [REDACTED]"));
    assert!(normal.contains("secret=123")); // preserved when strict=false

    let strict = redact_logs(input, true);
    assert!(strict.contains("--cookies-from-browser [REDACTED]"));
    assert!(!strict.contains("secret=123")); // redacted when strict=true
    assert!(!strict.contains("#token"));
    assert!(strict.contains("https://example.com/video"));
    println!("  ✔ log_redaction passed");
}

fn test_paths_and_preferences() {
    let default_prefs = Preferences::default();
    assert_eq!(default_prefs.download_path, "~/Downloads");
    assert!(default_prefs.resolved_download_path().len() > 1);

    let custom_prefs = Preferences {
        ytdl_path: Some("/custom/bin/yt-dlp".into()),
        ffmpeg_path: Some("/custom/bin/ffmpeg".into()),
        ffprobe_path: Some("/custom/bin/ffprobe".into()),
        ..Default::default()
    };
    assert_eq!(paths::get_ytdl_path(&custom_prefs), "/custom/bin/yt-dlp");
    assert_eq!(paths::get_ffmpeg_path(&custom_prefs), "/custom/bin/ffmpeg");
    assert_eq!(
        paths::get_ffprobe_path(&custom_prefs),
        "/custom/bin/ffprobe"
    );

    let val = serde_json::json!({
        "downloadPath": "/my/downloads",
        "strictRedaction": true
    });
    let parsed = Preferences::from_value(&val);
    assert_eq!(parsed.download_path, "/my/downloads");
    assert!(parsed.strict_redaction);
    assert!(parsed.fast_remux); // preserved default
    println!("  ✔ paths_and_preferences passed");
}

fn test_flat_actions_wire_shape() {
    let form = views::render_form(
        "https://example.com",
        None,
        false,
        "",
        None,
        "18#mp4",
        None,
        false,
        1,
    );
    let actions = form["actions"].as_array().expect("actions array");
    for action in actions {
        assert!(action.get("id").and_then(|v| v.as_str()).is_some());
        assert!(action.get("title").and_then(|v| v.as_str()).is_some());
        assert!(action.get("type").is_none());
        assert!(action.get("props").is_none());
    }

    let installer = views::render_installer("yt-dlp", true, 1);
    let inst_actions = installer["actions"].as_array().expect("inst actions");
    for action in inst_actions {
        assert!(action.get("id").and_then(|v| v.as_str()).is_some());
        assert!(action.get("title").and_then(|v| v.as_str()).is_some());
    }

    let res_val = serde_json::json!({
        "outcome": "success",
        "title": "Video",
        "filePath": "/tmp/test.mp4"
    });
    let result_view = views::render_result(&res_val, true, 1);
    let res_actions = result_view["actions"].as_array().expect("result actions");
    for action in res_actions {
        assert!(action.get("id").and_then(|v| v.as_str()).is_some());
        assert!(action.get("title").and_then(|v| v.as_str()).is_some());
    }

    println!("  ✔ flat_actions_wire_shape passed");
}
