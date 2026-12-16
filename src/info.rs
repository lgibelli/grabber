//! Looking up what's behind a link (`yt-dlp -J`) before downloading it.

use crate::util;
use serde_json::Value;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug)]
pub struct FormatInfo {
    pub id: String,
    pub ext: String,
    pub height: Option<u32>,
    pub width: Option<u32>,
    pub fps: Option<f64>,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub filesize: Option<u64>,
    pub tbr: Option<f64>,
    pub note: Option<String>,
}

impl FormatInfo {
    pub fn has_video(&self) -> bool {
        self.vcodec.as_deref().is_some_and(|c| c != "none")
    }
    pub fn has_audio(&self) -> bool {
        self.acodec.as_deref().is_some_and(|c| c != "none")
    }
    pub fn kind(&self) -> &'static str {
        match (self.has_video(), self.has_audio()) {
            (true, true) => "video + audio",
            (true, false) => "video only",
            (false, true) => "audio only",
            (false, false) => "other",
        }
    }
    pub fn resolution(&self) -> String {
        match (self.width, self.height) {
            (Some(w), Some(h)) => format!("{w}×{h}"),
            (None, Some(h)) => format!("{h}p"),
            _ => "—".into(),
        }
    }
    pub fn codecs(&self) -> String {
        let short = |c: &Option<String>| {
            c.as_deref().filter(|c| *c != "none").map(|c| c.split('.').next().unwrap_or(c).to_string())
        };
        match (short(&self.vcodec), short(&self.acodec)) {
            (Some(v), Some(a)) => format!("{v} + {a}"),
            (Some(v), None) => v,
            (None, Some(a)) => a,
            (None, None) => "—".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub title: String,
    pub duration: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct MediaInfo {
    pub url: String,
    pub title: String,
    pub uploader: Option<String>,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub site: Option<String>,
    /// e.g. "soundcloud.com", for showing where the link is from.
    pub domain: Option<String>,
    pub is_playlist: bool,
    pub entries: Vec<Entry>,
    pub formats: Vec<FormatInfo>,
}

impl MediaInfo {
    pub fn max_height(&self) -> Option<u32> {
        self.formats.iter().filter_map(|f| f.height).max()
    }

    /// Every format is explicitly audio without video (SoundCloud, Bandcamp, podcasts…).
    pub fn is_audio_only(&self) -> bool {
        !self.formats.is_empty() && self.formats.iter().all(|f| f.vcodec.as_deref() == Some("none") && f.has_audio())
    }

    pub fn is_youtube(&self) -> bool {
        let site = self.site.as_deref().unwrap_or_default().to_lowercase();
        let domain = self.domain.as_deref().unwrap_or_default();
        site.starts_with("youtube") || domain.contains("youtube.") || domain.contains("youtu.be")
    }
}

pub fn fetch(ytdlp: &Path, url: &str, common_args: &[String]) -> Result<MediaInfo, String> {
    let mut cmd = Command::new(ytdlp);
    cmd.args(["-J", "--flat-playlist", "--no-warnings"])
        .args(common_args)
        .arg("--")
        .arg(url);
    util::configure(&mut cmd);
    let out = cmd.output().map_err(|e| format!("Couldn't run yt-dlp: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(util::last_error(&stderr)
            .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string))
            .unwrap_or_else(|| format!("yt-dlp failed ({})", out.status)));
    }
    let value: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("Unexpected answer from yt-dlp: {e}"))?;
    Ok(parse(&value, url))
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string).filter(|s| !s.is_empty())
}

fn num_of(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

pub fn parse(v: &Value, url: &str) -> MediaInfo {
    let is_playlist = v.get("_type").and_then(Value::as_str) == Some("playlist") || v.get("entries").is_some();
    let thumbnail = str_of(v, "thumbnail").or_else(|| {
        v.get("thumbnails")
            .and_then(Value::as_array)
            .and_then(|t| t.iter().rev().find_map(|t| str_of(t, "url")))
    });
    let entries = v
        .get("entries")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter(|e| !e.is_null())
                .map(|e| Entry {
                    title: str_of(e, "title").or_else(|| str_of(e, "id")).unwrap_or_else(|| "Untitled".into()),
                    duration: num_of(e, "duration"),
                })
                .collect()
        })
        .unwrap_or_default();
    let formats = v
        .get("formats")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|f| FormatInfo {
                    id: str_of(f, "format_id").unwrap_or_default(),
                    ext: str_of(f, "ext").unwrap_or_default(),
                    height: num_of(f, "height").map(|h| h as u32),
                    width: num_of(f, "width").map(|w| w as u32),
                    fps: num_of(f, "fps"),
                    vcodec: str_of(f, "vcodec"),
                    acodec: str_of(f, "acodec"),
                    filesize: num_of(f, "filesize").or_else(|| num_of(f, "filesize_approx")).map(|s| s as u64),
                    tbr: num_of(f, "tbr"),
                    note: str_of(f, "format_note"),
                })
                // Storyboards and other image "formats" are of no use here.
                .filter(|f| !f.id.is_empty() && (f.has_video() || f.has_audio() || (f.vcodec.is_none() && f.ext != "mhtml")))
                .collect()
        })
        .unwrap_or_default();
    MediaInfo {
        url: url.to_string(),
        title: str_of(v, "title").or_else(|| str_of(v, "id")).unwrap_or_else(|| "Untitled".into()),
        uploader: str_of(v, "uploader").or_else(|| str_of(v, "channel")).or_else(|| str_of(v, "uploader_id")),
        duration: num_of(v, "duration"),
        thumbnail,
        site: str_of(v, "extractor_key").or_else(|| str_of(v, "extractor")),
        domain: str_of(v, "webpage_url_domain"),
        is_playlist,
        entries,
        formats,
    }
}

/// A site in the installed yt-dlp's list (`--list-extractors`).
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    pub name: String,
    pub broken: bool,
}

impl Site {
    /// yt-dlp's names are its internal ones ("youtube", "twitter"): spell the
    /// best-known sites the way people do.
    pub fn display_name(&self) -> String {
        let known = [
            ("youtube", "YouTube"), ("twitter", "X (Twitter)"), ("soundcloud", "SoundCloud"), ("tiktok", "TikTok"),
            ("facebook", "Facebook"), ("vimeo", "Vimeo"), ("twitch", "Twitch"), ("reddit", "Reddit"),
            ("bandcamp", "Bandcamp"), ("instagram", "Instagram"), ("dailymotion", "Dailymotion"), ("bilibili", "Bilibili"),
        ];
        if let Some((_, name)) = known.iter().find(|(id, _)| self.name.eq_ignore_ascii_case(id)) {
            return name.to_string();
        }
        let mut chars = self.name.chars();
        match chars.next() {
            Some(first) if self.name.chars().all(|c| !c.is_uppercase()) => first.to_uppercase().chain(chars).collect(),
            _ => self.name.clone(),
        }
    }
}

pub fn list_sites(ytdlp: &Path) -> Result<Vec<Site>, String> {
    let mut cmd = Command::new(ytdlp);
    cmd.arg("--list-extractors");
    util::configure(&mut cmd);
    let out = cmd.output().map_err(|e| format!("Couldn't run yt-dlp: {e}"))?;
    if !out.status.success() {
        return Err("yt-dlp couldn't list its sites.".into());
    }
    Ok(parse_sites(&String::from_utf8_lossy(&out.stdout)))
}

/// One entry per site: "youtube:tab", "youtube:search"… are all YouTube.
pub(crate) fn parse_sites(list: &str) -> Vec<Site> {
    let mut sites: Vec<Site> = Vec::new();
    for line in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let broken = line.contains("(CURRENTLY BROKEN)");
        let name = line.replace("(CURRENTLY BROKEN)", "");
        let name = name.split(':').next().unwrap_or_default().trim();
        if name.is_empty() || name.eq_ignore_ascii_case("generic") {
            continue;
        }
        match sites.iter_mut().find(|s| s.name.eq_ignore_ascii_case(name)) {
            // A site works if any of its parts does.
            Some(site) => site.broken &= broken,
            None => sites.push(Site { name: name.to_string(), broken }),
        }
    }
    sites.sort_by_key(|s| s.name.to_lowercase());
    sites
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_sites_and_marks_broken_ones() {
        let sites = parse_sites("youtube\nyoutube:tab\nVimeo\nvimeo:album\nClipRs (CURRENTLY BROKEN)\ngeneric\nSoundcloud\n");
        let names: Vec<_> = sites.iter().map(|s| (s.name.as_str(), s.broken)).collect();
        assert_eq!(names, [("ClipRs", true), ("Soundcloud", false), ("Vimeo", false), ("youtube", false)]);
    }

    #[test]
    fn parses_video_and_drops_storyboards() {
        let v: Value = serde_json::json!({
            "title": "Clip", "uploader": "Someone", "duration": 61.0, "extractor_key": "Youtube",
            "thumbnail": "https://i.test/t.webp",
            "formats": [
                {"format_id": "sb0", "ext": "mhtml", "vcodec": "none", "acodec": "none", "format_note": "storyboard"},
                {"format_id": "140", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "filesize": 1000},
                {"format_id": "137", "ext": "mp4", "vcodec": "avc1.640028", "acodec": "none", "height": 1080, "width": 1920}
            ]
        });
        let info = parse(&v, "https://x.test");
        assert!(!info.is_playlist);
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.max_height(), Some(1080));
        assert_eq!(info.formats[1].kind(), "video only");
        assert_eq!(info.formats[1].codecs(), "avc1");
    }

    #[test]
    fn parses_flat_playlist() {
        let v: Value = serde_json::json!({
            "_type": "playlist", "title": "Mix", "entries": [{"title": "A", "duration": 3.0}, null, {"id": "b"}]
        });
        let info = parse(&v, "https://x.test");
        assert!(info.is_playlist);
        assert_eq!(info.entries.len(), 2);
        assert_eq!(info.entries[1].title, "b");
    }
}
