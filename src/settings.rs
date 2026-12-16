//! User preferences, persisted between runs by eframe's storage.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Mode {
    Video,
    Audio,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Container {
    Auto,
    Mp4,
    Mkv,
}

impl Container {
    pub const ALL: [Container; 3] = [Container::Auto, Container::Mp4, Container::Mkv];

    pub fn label(self) -> &'static str {
        match self {
            Container::Auto => "Automatic (best quality)",
            Container::Mp4 => "MP4 (plays everywhere)",
            Container::Mkv => "MKV",
        }
    }
}

/// Where subtitles go: a track inside the video, which players can turn on,
/// or a file next to it, which any player, editor or TV can load.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum SubtitleOutput {
    #[default]
    Embedded,
    EmbeddedAndSrt,
    Srt,
    Vtt,
}

impl SubtitleOutput {
    pub const ALL: [SubtitleOutput; 4] =
        [SubtitleOutput::Embedded, SubtitleOutput::EmbeddedAndSrt, SubtitleOutput::Srt, SubtitleOutput::Vtt];

    pub fn label(self) -> &'static str {
        match self {
            SubtitleOutput::Embedded => "Inside the video",
            SubtitleOutput::EmbeddedAndSrt => "Inside the video and an SRT file",
            SubtitleOutput::Srt => "SRT file (most players)",
            SubtitleOutput::Vtt => "VTT file (web players)",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum AudioFormat {
    Best,
    Mp3,
    M4a,
    Opus,
    Flac,
    Wav,
}

impl AudioFormat {
    pub const ALL: [AudioFormat; 6] = [
        AudioFormat::Mp3,
        AudioFormat::M4a,
        AudioFormat::Opus,
        AudioFormat::Flac,
        AudioFormat::Wav,
        AudioFormat::Best,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AudioFormat::Best => "Original (no conversion)",
            AudioFormat::Mp3 => "MP3 (plays everywhere)",
            AudioFormat::M4a => "M4A / AAC",
            AudioFormat::Opus => "Opus (small files)",
            AudioFormat::Flac => "FLAC (lossless container)",
            AudioFormat::Wav => "WAV (uncompressed)",
        }
    }

    /// Value for `--audio-format`, `None` keeps the original codec.
    pub fn arg(self) -> Option<&'static str> {
        match self {
            AudioFormat::Best => None,
            AudioFormat::Mp3 => Some("mp3"),
            AudioFormat::M4a => Some("m4a"),
            AudioFormat::Opus => Some("opus"),
            AudioFormat::Flac => Some("flac"),
            AudioFormat::Wav => Some("wav"),
        }
    }
}

/// Maximum video heights offered in the quality picker; `None` = best.
pub const QUALITIES: [Option<u32>; 8] = [
    None,
    Some(2160),
    Some(1440),
    Some(1080),
    Some(720),
    Some(480),
    Some(360),
    Some(240),
];

pub fn quality_label(q: Option<u32>) -> String {
    match q {
        None => "Best available".to_string(),
        Some(2160) => "4K (2160p)".to_string(),
        Some(1440) => "2K (1440p)".to_string(),
        Some(1080) => "Full HD (1080p)".to_string(),
        Some(720) => "HD (720p)".to_string(),
        Some(h) => format!("{h}p"),
    }
}

/// Browsers yt-dlp can borrow cookies from: (yt-dlp name, label).
pub const BROWSERS: &[(&str, &str)] = &[
    ("chrome", "Chrome"),
    ("firefox", "Firefox"),
    ("edge", "Edge"),
    ("safari", "Safari"),
    ("brave", "Brave"),
    ("opera", "Opera"),
    ("vivaldi", "Vivaldi"),
    ("chromium", "Chromium"),
    ("whale", "Whale"),
];

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Settings {
    pub output_dir: PathBuf,
    pub filename_template: String,
    pub playlist_subfolder: bool,

    pub mode: Mode,
    pub max_height: Option<u32>,
    pub container: Container,
    pub audio_format: AudioFormat,

    pub subtitles: bool,
    pub auto_subtitles: bool,
    pub sub_langs: String,
    pub subtitle_output: SubtitleOutput,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub embed_chapters: bool,
    pub sponsorblock: bool,

    pub cookies_browser: Option<String>,
    /// A cookies.txt file, used when no browser is picked.
    pub cookies_file: String,
    pub rate_limit: String,
    pub extra_args: String,
    pub concurrent: usize,

    pub ytdlp_path: String,
    pub ffmpeg_path: String,
    pub auto_update: bool,
    pub last_update_check: u64,
    pub watch_clipboard: bool,

    /// Grabber's own updates (src/updater.rs): the daily check, on by default.
    pub check_app_updates: bool,
    pub last_app_update_check: u64,
    pub skipped_version: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let output_dir = directories::UserDirs::new()
            .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
            .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            output_dir,
            filename_template: "%(title)s [%(id)s].%(ext)s".to_string(),
            playlist_subfolder: true,
            mode: Mode::Video,
            max_height: None,
            container: Container::Mp4,
            audio_format: AudioFormat::Mp3,
            subtitles: false,
            auto_subtitles: false,
            sub_langs: "en.*".to_string(),
            subtitle_output: SubtitleOutput::Embedded,
            embed_thumbnail: true,
            embed_metadata: true,
            embed_chapters: true,
            sponsorblock: false,
            cookies_browser: None,
            cookies_file: String::new(),
            rate_limit: String::new(),
            extra_args: String::new(),
            concurrent: 2,
            ytdlp_path: String::new(),
            ffmpeg_path: String::new(),
            auto_update: true,
            last_update_check: 0,
            watch_clipboard: false,
            check_app_updates: true,
            last_app_update_check: 0,
            skipped_version: None,
        }
    }
}
