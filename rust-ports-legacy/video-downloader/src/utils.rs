use crate::types::{AudioLanguages, Format, FriendlyError, LanguageOption, Video};
use std::collections::{HashMap, HashSet};

pub const MP3_FORMAT_ID: &str = "bestaudio#mp3";

pub fn mp3_format() -> Format {
    Format {
        format_id: "bestaudio".into(),
        ext: "mp3".into(),
        video_ext: "none".into(),
        protocol: "https".into(),
        resolution: "audio only".into(),
        vcodec: "none".into(),
        acodec: "mp3".into(),
        tbr: None,
        filesize: None,
        filesize_approx: None,
        fps: None,
        dynamic_range: None,
        language: None,
        format_note: None,
    }
}

pub fn has_playlist(url: &str) -> bool {
    url.contains("?list=") || url.contains("&list=")
}

pub fn normalize_video_url(url: &str) -> String {
    let trimmed = url.trim();
    // Check for Vimeo share link: vimeo.com/<id>/<hash>
    // e.g. https://vimeo.com/123456789/abcdef0123
    if let Some(idx) = trimmed.find("vimeo.com/") {
        let after = &trimmed[idx + "vimeo.com/".len()..];
        let parts: Vec<&str> = after.split('/').collect();
        if parts.len() >= 2 {
            let id = parts[0];
            let hash_and_rest = parts[1];
            let hash = hash_and_rest
                .split(|c| c == '?' || c == '#' || c == '&')
                .next()
                .unwrap_or(hash_and_rest);

            if id.chars().all(|c| c.is_ascii_digit())
                && !id.is_empty()
                && hash.chars().all(|c| c.is_ascii_alphanumeric())
                && !hash.is_empty()
            {
                return format!("https://player.vimeo.com/video/{id}?h={hash}");
            }
        }
    }

    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") && trimmed.contains('.')
    {
        format!("https://{trimmed}")
    } else {
        trimmed.to_string()
    }
}

pub fn is_valid_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let without_proto = if let Some(rest) = trimmed.strip_prefix("https://") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        rest
    } else {
        trimmed
    };
    if let Some(host) = without_proto.split('/').next() {
        let host_clean = host.split(':').next().unwrap_or(host).trim();
        return !host_clean.is_empty()
            && host_clean.contains('.')
            && !host_clean.starts_with('.')
            && !host_clean.ends_with('.');
    }
    false
}

pub fn format_tbr(tbr: Option<f64>) -> String {
    match tbr {
        Some(val) if val > 0.0 => format!("{} kbps", val.floor() as u64),
        _ => String::new(),
    }
}

pub fn format_filesize(filesize: Option<u64>, filesize_approx: Option<u64>) -> String {
    let size = match filesize.or(filesize_approx) {
        Some(s) if s > 0 => s,
        _ => return String::new(),
    };

    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.2} KiB", size as f64 / 1024.0)
    } else if size < 1024 * 1024 * 1024 {
        format!("{:.2} MiB", size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GiB", size as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn format_short_filesize(filesize: Option<u64>, filesize_approx: Option<u64>) -> String {
    let full = format_filesize(filesize, filesize_approx);
    if full.is_empty() {
        return full;
    }
    let parts: Vec<&str> = full.split_whitespace().collect();
    if parts.len() == 2 {
        if let Ok(num) = parts[0].parse::<f64>() {
            let unit = parts[1];
            if num >= 100.0 {
                return format!("{} {}", num.round() as u64, unit);
            } else {
                return format!("{:.1} {}", num, unit);
            }
        }
    }
    full
}

fn video_container(ext: &str) -> bool {
    matches!(ext, "avi" | "flv" | "gif" | "mkv" | "mov" | "mp4" | "webm")
}

fn audio_container(ext: &str) -> bool {
    matches!(
        ext,
        "aac"
            | "aiff"
            | "alac"
            | "flac"
            | "m4a"
            | "mka"
            | "mp3"
            | "ogg"
            | "opus"
            | "vorbis"
            | "wav"
            | "webm"
    )
}

pub fn has_codec(format: &Format) -> (bool, bool) {
    let has_vcodec = !format.vcodec.is_empty() && format.vcodec != "none";
    let has_acodec = !format.acodec.is_empty() && format.acodec != "none";
    if format.vcodec.is_empty()
        && format.acodec.is_empty()
        && matches!(format.protocol.as_str(), "http" | "https")
    {
        // yt-dlp's generic extractor can report a direct file with both codecs
        // unknown. Download that source as one stream, without adding a track.
        let video = video_container(&format.ext);
        return (video, video || audio_container(&format.ext));
    }
    (has_vcodec, has_acodec)
}

pub fn track_family(format: &Format) -> Option<String> {
    let (_, has_acodec) = has_codec(format);
    if !has_acodec || format.language.is_none() {
        return None;
    }
    let id = &format.format_id;
    if let Some(pos) = id.rfind('-') {
        let suffix = &id[pos + 1..];
        if suffix == "drc" || suffix.chars().all(|c| c.is_ascii_digit()) {
            return Some(id[..pos].to_string());
        }
    }
    None
}

pub fn base_language(lang: Option<&str>) -> String {
    match lang {
        Some(s) => s.split('-').next().unwrap_or(s).to_lowercase(),
        None => String::new(),
    }
}

pub fn is_original_track(format: &Format) -> bool {
    format
        .format_note
        .as_deref()
        .map(|n| n.contains("original"))
        .unwrap_or(false)
}

pub fn is_drc_track(format: &Format) -> bool {
    format.format_id.ends_with("-drc")
}

pub fn format_language(lang: Option<&str>, base: bool) -> String {
    let code = match lang {
        Some(c) if !c.trim().is_empty() => c.trim(),
        _ => return String::new(),
    };

    let lookup_code = if base {
        code.split('-').next().unwrap_or(code)
    } else {
        code
    };

    match lookup_code.to_lowercase().as_str() {
        "en" => "English".into(),
        "en-us" => "English (US)".into(),
        "en-gb" => "English (UK)".into(),
        "es" => "Spanish".into(),
        "es-419" => "Latin American Spanish".into(),
        "fr" => "French".into(),
        "de" => "German".into(),
        "it" => "Italian".into(),
        "pt" => "Portuguese".into(),
        "pt-br" => "Brazilian Portuguese".into(),
        "ru" => "Russian".into(),
        "ja" => "Japanese".into(),
        "ko" => "Korean".into(),
        "zh" | "zh-hans" | "zh-cn" => "Chinese".into(),
        "zh-hant" | "zh-tw" => "Traditional Chinese".into(),
        "ar" => "Arabic".into(),
        "hi" => "Hindi".into(),
        "tr" => "Turkish".into(),
        "pl" => "Polish".into(),
        "nl" => "Dutch".into(),
        "uk" => "Ukrainian".into(),
        "id" => "Indonesian".into(),
        "vi" => "Vietnamese".into(),
        "th" => "Thai".into(),
        _ => lookup_code.to_string(),
    }
}

pub fn get_audio_languages(video: &Video) -> Option<AudioLanguages> {
    let original = video
        .formats
        .iter()
        .find(|f| track_family(f).is_some() && is_original_track(f))
        .and_then(|f| f.language.clone())?;

    let orig_base = base_language(Some(&original));
    let mut others = HashSet::new();

    for format in &video.formats {
        if track_family(format).is_some() {
            if let Some(ref lang) = format.language {
                if base_language(Some(lang)) != orig_base {
                    others.insert(lang.clone());
                }
            }
        }
    }

    if others.is_empty() {
        return None;
    }

    let mut options: Vec<LanguageOption> = others
        .into_iter()
        .map(|code| LanguageOption {
            name: format_language(Some(&code), false),
            code,
        })
        .collect();
    options.sort_by(|a, b| a.name.cmp(&b.name));

    let mut all_options = Vec::with_capacity(options.len() + 1);
    all_options.push(LanguageOption {
        code: original.clone(),
        name: format!("{} (original)", format_language(Some(&original), false)),
    });
    all_options.extend(options);

    Some(AudioLanguages {
        original,
        options: all_options,
    })
}

pub fn get_language_format_selector(
    format: &Format,
    video: &Video,
    language: &str,
) -> Option<String> {
    let (has_vcodec, has_acodec) = has_codec(format);
    let family = track_family(format);

    if let Some(ref fam) = family {
        return video
            .formats
            .iter()
            .find(|other| {
                track_family(other).as_deref() == Some(fam)
                    && other.language.as_deref() == Some(language)
                    && is_drc_track(other) == is_drc_track(format)
            })
            .map(|f| f.format_id.clone());
    }

    let is_mp3_target = get_format_value(format) == MP3_FORMAT_ID
        || (format.format_id == "bestaudio" && format.ext == "mp3");
    if has_acodec && !is_mp3_target {
        return None;
    }

    let has_audio = video
        .formats
        .iter()
        .any(|other| !has_codec(other).0 && other.language.as_deref() == Some(language));

    if !has_audio {
        return None;
    }

    if !has_vcodec {
        return Some(format!("ba[language={language}]"));
    }

    if format.ext == "webm" {
        Some(format!(
            "{}+ba[ext=webm][language={}]/{}+ba[language={}]",
            format.format_id, language, format.format_id, language
        ))
    } else {
        Some(format!("{}+ba[language={}]", format.format_id, language))
    }
}

pub fn get_format_value(format: &Format) -> String {
    let (has_vcodec, has_acodec) = has_codec(format);
    let id = &format.format_id;
    let target_ext = format!("#{}", format.ext);

    if has_acodec && !has_vcodec {
        return format!("{id}{target_ext}");
    }
    if has_acodec && has_vcodec {
        return format!("{id}{target_ext}");
    }

    let download_format = if format.ext == "webm" {
        format!("{id}+ba[ext=webm]/{id}+ba[acodec^=opus]/{id}+ba[acodec^=vorbis]/{id}+bestaudio")
    } else {
        format!("{id}+bestaudio")
    };

    format!("{download_format}{target_ext}")
}

pub fn format_codec(format: &Format) -> String {
    let (has_vcodec, _) = has_codec(format);
    let raw = if has_vcodec {
        &format.vcodec
    } else {
        &format.acodec
    };
    let codec = raw.split('.').next().unwrap_or("").trim();
    if codec.is_empty() || codec == "none" || codec == format.ext {
        return String::new();
    }
    match codec {
        "avc1" => "H.264".into(),
        "hev1" | "hvc1" => "HEVC".into(),
        "vp09" | "vp9" => "VP9".into(),
        "av01" => "AV1".into(),
        "mp4a" => "AAC".into(),
        "opus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        _ => codec.to_string(),
    }
}

pub fn format_dynamic_range(format: &Format) -> String {
    match format.dynamic_range.as_deref() {
        Some(dr) if dr != "SDR" => dr.to_string(),
        _ => String::new(),
    }
}

pub fn format_fps(fps: Option<f64>) -> String {
    match fps {
        Some(f) if f > 30.0 => format!("{}fps", f.round() as u64),
        _ => String::new(),
    }
}

pub fn get_formats(video: Option<&Video>) -> (Vec<Format>, Vec<Format>) {
    let mut video_with_audio = Vec::new();
    let mut audio_only = Vec::new();

    let vid = match video {
        Some(v) => v,
        None => return (video_with_audio, audio_only),
    };

    audio_only.push(mp3_format());

    let original = get_audio_languages(vid).map(|a| a.original);
    let families_with_original: HashSet<String> = if let Some(ref orig) = original {
        vid.formats
            .iter()
            .filter(|f| track_family(f).is_some() && f.language.as_deref() == Some(orig))
            .filter_map(track_family)
            .collect()
    } else {
        HashSet::new()
    };

    for format in vid.formats.iter().rev() {
        if let Some(ref orig) = original {
            if let Some(fam) = track_family(format) {
                if families_with_original.contains(&fam) && format.language.as_deref() != Some(orig)
                {
                    continue;
                }
            }
        }

        let (has_vcodec, has_acodec) = has_codec(format);
        if format.format_id.contains('#') {
            continue;
        }
        if has_vcodec && video_container(&format.ext) {
            video_with_audio.push(format.clone());
        } else if !has_vcodec && has_acodec && audio_container(&format.ext) {
            audio_only.push(format.clone());
        }
    }

    (video_with_audio, audio_only)
}

pub fn get_format_title(format: &Format, show_video_language: bool) -> String {
    let (has_vcodec, has_acodec) = has_codec(format);
    let language = if has_acodec {
        format_language(format.language.as_deref(), true)
    } else {
        String::new()
    };

    let lead = if has_vcodec {
        if !format.resolution.is_empty() {
            format.resolution.clone()
        } else {
            "video".into()
        }
    } else if !language.is_empty() {
        language.clone()
    } else if !format.resolution.is_empty() {
        format.resolution.clone()
    } else {
        "audio".into()
    };

    let mut traits = Vec::new();
    if has_vcodec && show_video_language && !is_original_track(format) && !language.is_empty() {
        traits.push(language);
    }
    if has_vcodec {
        let fps = format_fps(format.fps);
        if !fps.is_empty() {
            traits.push(fps);
        }
        let dr = format_dynamic_range(format);
        if !dr.is_empty() {
            traits.push(dr);
        }
    } else {
        if is_original_track(format) {
            traits.push("original".into());
        }
        if is_drc_track(format) {
            traits.push("DRC".into());
        }
    }

    traits.push(format.ext.clone());

    let codec = format_codec(format);
    if !codec.is_empty() {
        traits.push(codec);
    }

    let tbr = format_tbr(format.tbr);
    if !tbr.is_empty() {
        traits.push(tbr);
    }

    let size = format_short_filesize(format.filesize, format.filesize_approx);
    if !size.is_empty() {
        traits.push(size);
    }

    let joined = traits.join(", ");
    if !joined.is_empty() {
        format!("{lead} ({joined})")
    } else {
        lead
    }
}

pub fn get_format_titles(formats: &[Format]) -> Vec<String> {
    let mut video_languages = HashSet::new();
    for f in formats {
        let (has_vcodec, has_acodec) = has_codec(f);
        if has_vcodec && has_acodec {
            video_languages.insert(base_language(f.language.as_deref()));
        }
    }

    let show_video_language = video_languages.len() > 1;
    let base_titles: Vec<String> = formats
        .iter()
        .map(|f| get_format_title(f, show_video_language))
        .collect();

    let mut counts = HashMap::new();
    for title in &base_titles {
        *counts.entry(title.clone()).or_insert(0usize) += 1;
    }

    base_titles
        .into_iter()
        .enumerate()
        .map(|(i, title)| {
            if counts.get(&title).copied().unwrap_or(0) > 1 {
                if title.ends_with(')') {
                    format!("{}, #{})", &title[..title.len() - 1], formats[i].format_id)
                } else {
                    format!("{title} (#{})", formats[i].format_id)
                }
            } else {
                title
            }
        })
        .collect()
}

pub fn sanitize_video_title(name: &str) -> String {
    let max_len = 200;
    let mut safe = String::new();

    for ch in name.trim().chars() {
        if (ch as u32) < 32 {
            continue;
        }
        if cfg!(windows) {
            if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                continue;
            }
        } else if ch == ':' {
            continue;
        }
        safe.push(ch);
    }

    if cfg!(windows) {
        while safe.ends_with('.') || safe.ends_with(' ') {
            safe.pop();
        }
    }

    let mut normalized = String::new();
    let mut prev_space = false;
    for ch in safe.chars() {
        if ch.is_whitespace() {
            if !prev_space && !normalized.is_empty() {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
        }
    }

    let mut trimmed = normalized.trim().to_string();
    if trimmed.is_empty() {
        return "untitled".into();
    }

    if trimmed.chars().count() > max_len {
        let chars: Vec<char> = trimmed.chars().collect();
        let mut slice = &chars[..max_len];
        if let Some(pos) = slice.iter().rposition(|&c| c == ' ') {
            if pos > 0 {
                slice = &slice[..pos];
            }
        }
        trimmed = slice.iter().collect::<String>().trim().to_string();
    }

    trimmed
}

pub fn describe_ytdlp_error(raw: &str) -> FriendlyError {
    let lower = raw.to_lowercase();
    if lower.contains("private video")
        || lower.contains("sign in")
        || lower.contains("this video is only available to")
        || lower.contains("login required")
    {
        FriendlyError {
            title: "Video Requires Sign-In".into(),
            message: "This video is private or restricted. Try the 'Use Cookies from Browser' preference.".into(),
            retryable: false,
        }
    } else if lower.contains("copyright") || lower.contains("blocked") {
        FriendlyError {
            title: "Video Unavailable".into(),
            message: "This video is unavailable due to copyright or geographic restrictions."
                .into(),
            retryable: false,
        }
    } else if lower.contains("is not a valid url")
        || lower.contains("unsupported url")
        || lower.contains("no video formats found")
    {
        FriendlyError {
            title: "Unsupported URL".into(),
            message: "yt-dlp could not find downloadable media at this URL.".into(),
            retryable: false,
        }
    } else if lower.contains("rate-limit")
        || lower.contains("too many requests")
        || lower.contains("http error 429")
    {
        FriendlyError {
            title: "Rate Limited".into(),
            message: "The server is rate limiting requests. Please wait a moment and try again."
                .into(),
            retryable: true,
        }
    } else {
        FriendlyError {
            title: "Couldn't Load Video".into(),
            message: if raw.trim().is_empty() {
                "Failed to query video info".into()
            } else {
                raw.lines().next().unwrap_or(raw).trim().to_string()
            },
            retryable: true,
        }
    }
}

pub fn is_live_stream(video: &Video) -> bool {
    video
        .live_status
        .as_deref()
        .map(|s| s == "is_live" || s == "is_upcoming")
        .unwrap_or(false)
}

pub fn parse_hhmm(s: &str) -> Result<u64, String> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() == 2 {
        let m: u64 = parts[0].parse().map_err(|_| "Invalid minutes")?;
        let sec: u64 = parts[1].parse().map_err(|_| "Invalid seconds")?;
        Ok(m * 60 + sec)
    } else if parts.len() == 3 {
        let h: u64 = parts[0].parse().map_err(|_| "Invalid hours")?;
        let m: u64 = parts[1].parse().map_err(|_| "Invalid minutes")?;
        let sec: u64 = parts[2].parse().map_err(|_| "Invalid seconds")?;
        Ok(h * 3600 + m * 60 + sec)
    } else {
        Err("Expected MM:SS or HH:MM:SS".into())
    }
}

pub fn format_hhmm(seconds: u64) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn is_valid_hhmm(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    parse_hhmm(s).is_ok()
}

pub fn clean_srt(srt_content: &str) -> String {
    let mut cleaned_text = String::new();
    let mut previous_text = String::new();

    for block in srt_content.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        if lines.len() < 3 {
            continue;
        }
        let text_lines = &lines[2..];
        let raw_text = text_lines.join(" ");
        process_subtitle_line(&raw_text, &mut cleaned_text, &mut previous_text);
    }

    clean_text_formatting(&cleaned_text)
}

fn process_subtitle_line(raw: &str, out: &mut String, prev: &mut String) {
    let current = raw.trim();
    if current.is_empty() || current == *prev {
        return;
    }

    if !prev.is_empty() && current.contains(prev.as_str()) {
        let new_part = current[prev.len()..].trim();
        if !new_part.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(new_part);
        }
    } else if !prev.contains(current) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(current);
    }

    *prev = current.to_string();
}

fn clean_text_formatting(text: &str) -> String {
    let mut result = String::new();
    let mut in_tag = false;
    let mut in_curly = false;
    let mut in_square = false;
    let mut in_paren = false;

    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                continue;
            }
            '{' => in_curly = true,
            '}' => {
                in_curly = false;
                continue;
            }
            '[' => in_square = true,
            ']' => {
                in_square = false;
                continue;
            }
            '(' => in_paren = true,
            ')' => {
                in_paren = false;
                continue;
            }
            '♪' | '♫' => continue,
            _ => {}
        }

        if !in_tag && !in_curly && !in_square && !in_paren {
            result.push(ch);
        }
    }

    let mut normalized = String::new();
    let mut prev_space = false;
    for ch in result.chars() {
        if ch.is_whitespace() {
            if !prev_space && !normalized.is_empty() {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
        }
    }

    normalized.trim().to_string()
}

pub fn redact_logs(text: &str, strict: bool) -> String {
    let mut output = String::new();
    for line in text.lines() {
        let mut line_str = line.to_string();

        // Authentication diagnostics can contain quoted values, headers or
        // complete argv arrays. Drop the whole line when their boundaries vary.
        let lower = line_str.to_ascii_lowercase();
        if lower.contains("--cookies-from-browser") {
            line_str = "--cookies-from-browser [REDACTED]".into();
        } else if lower.contains("--cookies") {
            line_str = "--cookies [REDACTED]".into();
        } else if [
            "authorization:",
            "proxy-authorization:",
            "cookie:",
            "set-cookie:",
        ]
        .iter()
        .any(|header| lower.contains(header))
        {
            line_str = "[REDACTED authentication header]".into();
        }

        if strict {
            // Hide URL query strings and fragments
            let mut redacted_line = String::new();
            let mut remaining = line_str.as_str();

            while let Some(proto_pos) = remaining
                .find("http://")
                .into_iter()
                .chain(remaining.find("https://"))
                .min()
            {
                redacted_line.push_str(&remaining[..proto_pos]);
                let url_and_rest = &remaining[proto_pos..];
                // URL ends at whitespace or end of string
                let url_len = url_and_rest
                    .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
                    .unwrap_or(url_and_rest.len());
                let url = &url_and_rest[..url_len];

                let clean_url = if let Some(q_pos) = url.find(['?', '#']) {
                    &url[..q_pos]
                } else {
                    url
                };

                redacted_line.push_str(clean_url);
                remaining = &url_and_rest[url_len..];
            }
            redacted_line.push_str(remaining);
            line_str = redacted_line;
        }

        output.push_str(&line_str);
        output.push('\n');
    }
    output
}
