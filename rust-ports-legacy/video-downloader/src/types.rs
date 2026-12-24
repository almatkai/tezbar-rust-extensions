use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

fn default_on_null<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Format {
    pub format_id: String,
    #[serde(default, deserialize_with = "default_on_null")]
    pub vcodec: String,
    #[serde(default, deserialize_with = "default_on_null")]
    pub acodec: String,
    #[serde(default, deserialize_with = "default_on_null")]
    pub ext: String,
    #[serde(default, deserialize_with = "default_on_null")]
    pub video_ext: String,
    #[serde(default, deserialize_with = "default_on_null")]
    pub protocol: String,
    #[serde(default)]
    pub filesize: Option<u64>,
    #[serde(default)]
    pub filesize_approx: Option<u64>,
    #[serde(default, deserialize_with = "default_on_null")]
    pub resolution: String,
    #[serde(default)]
    pub tbr: Option<f64>,
    #[serde(default)]
    pub fps: Option<f64>,
    #[serde(default)]
    pub dynamic_range: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub format_note: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Video {
    #[serde(default, deserialize_with = "default_on_null")]
    pub title: String,
    #[serde(default, deserialize_with = "default_on_null")]
    pub duration: f64,
    #[serde(default)]
    pub live_status: Option<String>,
    #[serde(default)]
    pub formats: Vec<Format>,
    #[serde(default, rename = "sourceUrl", alias = "source_url")]
    pub source_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LanguageOption {
    pub code: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioLanguages {
    pub original: String,
    pub options: Vec<LanguageOption>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FriendlyError {
    pub title: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
    pub download_path: String,
    pub homebrew_path: Option<String>,
    pub ytdl_path: Option<String>,
    pub ffmpeg_path: Option<String>,
    pub ffprobe_path: Option<String>,
    #[serde(default)]
    pub auto_load_url_from_clipboard: bool,
    #[serde(default)]
    pub auto_load_url_from_selected_text: bool,
    #[serde(default)]
    pub enable_browser_extension_support: bool,
    #[serde(default)]
    pub force_ipv4: bool,
    #[serde(default = "default_cookies")]
    pub cookies_from_browser: String,
    #[serde(default = "default_true")]
    pub fast_remux: bool,
    #[serde(default)]
    pub verbose_logging: bool,
    #[serde(default)]
    pub strict_redaction: bool,
}

fn default_cookies() -> String {
    "none".into()
}

fn default_true() -> bool {
    true
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            download_path: "~/Downloads".into(),
            homebrew_path: Some("/opt/homebrew/bin/brew".into()),
            ytdl_path: None,
            ffmpeg_path: None,
            ffprobe_path: None,
            auto_load_url_from_clipboard: false,
            auto_load_url_from_selected_text: false,
            enable_browser_extension_support: false,
            force_ipv4: false,
            cookies_from_browser: "none".into(),
            fast_remux: true,
            verbose_logging: false,
            strict_redaction: false,
        }
    }
}

impl Preferences {
    pub fn from_value(val: &Value) -> Self {
        if let Ok(p) = serde_json::from_value::<Self>(val.clone()) {
            return p;
        }
        let default = Self::default();
        let download_path = val
            .get("downloadPath")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(default.download_path);
        let homebrew_path = val
            .get("homebrewPath")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(default.homebrew_path);
        let ytdl_path = val
            .get("ytdlPath")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(default.ytdl_path);
        let ffmpeg_path = val
            .get("ffmpegPath")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(default.ffmpeg_path);
        let ffprobe_path = val
            .get("ffprobePath")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(default.ffprobe_path);
        let auto_load_url_from_clipboard = val
            .get("autoLoadUrlFromClipboard")
            .and_then(Value::as_bool)
            .unwrap_or(default.auto_load_url_from_clipboard);
        let auto_load_url_from_selected_text = val
            .get("autoLoadUrlFromSelectedText")
            .and_then(Value::as_bool)
            .unwrap_or(default.auto_load_url_from_selected_text);
        let enable_browser_extension_support = val
            .get("enableBrowserExtensionSupport")
            .and_then(Value::as_bool)
            .unwrap_or(default.enable_browser_extension_support);
        let force_ipv4 = val
            .get("forceIpv4")
            .and_then(Value::as_bool)
            .unwrap_or(default.force_ipv4);
        let cookies_from_browser = val
            .get("cookiesFromBrowser")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(default.cookies_from_browser);
        let fast_remux = val
            .get("fastRemux")
            .and_then(Value::as_bool)
            .unwrap_or(default.fast_remux);
        let verbose_logging = val
            .get("verboseLogging")
            .and_then(Value::as_bool)
            .unwrap_or(default.verbose_logging);
        let strict_redaction = val
            .get("strictRedaction")
            .and_then(Value::as_bool)
            .unwrap_or(default.strict_redaction);

        Self {
            download_path,
            homebrew_path,
            ytdl_path,
            ffmpeg_path,
            ffprobe_path,
            auto_load_url_from_clipboard,
            auto_load_url_from_selected_text,
            enable_browser_extension_support,
            force_ipv4,
            cookies_from_browser,
            fast_remux,
            verbose_logging,
            strict_redaction,
        }
    }

    pub fn resolved_download_path(&self) -> String {
        let p = self.download_path.trim();
        if p.starts_with("~/") || p == "~" || p.starts_with("~\\") {
            let home = std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .unwrap_or_else(|_| ".".into());
            if p == "~" {
                home
            } else {
                format!("{home}{}", &p[1..])
            }
        } else {
            p.to_string()
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DownloadOptions {
    pub url: String,
    pub format: String,
    #[serde(default)]
    pub copy_to_clipboard: bool,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    #[serde(default)]
    pub download_playlist: bool,
}
