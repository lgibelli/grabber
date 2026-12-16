//! Small helpers shared across the app: formatting, URL detection, friendly
//! error hints and process plumbing.

use std::path::Path;
use std::process::Command;

pub fn human_bytes(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes.max(0.0);
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn human_duration(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Pull every http(s) link out of free text (one per line, space separated,
/// quoted, …), without duplicates and in order.
pub fn extract_urls(text: &str) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for token in text.split_whitespace() {
        let token = token.trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>' | ',' | '(' | ')'));
        let Some((scheme, rest)) = token.split_once("://") else { continue };
        if !(scheme == "http" || scheme == "https") || rest.is_empty() {
            continue;
        }
        if !urls.iter().any(|u| u == token) {
            urls.push(token.to_string());
        }
    }
    urls
}

/// True for links like `watch?v=…&list=…`: a single video inside a playlist.
pub fn url_has_video_id(url: &str) -> bool {
    url.contains("v=") || url.contains("youtu.be/")
}

/// Turn a raw yt-dlp error into a sentence a non-technical person can act on.
pub fn friendly_hint(error: &str) -> Option<&'static str> {
    let e = error.to_lowercase();
    // Order matters: several yt-dlp messages mention cookies or signing in.
    const RULES: &[(&[&str], &str)] = &[
        (
            &["not a bot", "sign in to confirm"],
            "YouTube wants to check that you're human. Sign in with a browser where you're logged in to YouTube, then try again.",
        ),
        (
            &["private video", "members-only", "join this channel", "login required", "requires authentication", "sign in", "log in"],
            "This needs you to be signed in. Pick a browser where you're logged in to the site, then try again.",
        ),
        (
            &["confirm your age", "age-restricted", "inappropriate for some users"],
            "This video is age-restricted. Sign in with a browser where you're logged in, then try again.",
        ),
        (
            &["could not copy", "cookie database", "keyring", "failed to decrypt", "dpapi"],
            "Couldn't read your browser's cookies. Close that browser completely and try again, or pick another browser in Settings → Cookies.",
        ),
        (
            &["unsupported url"],
            "This link isn't supported. Make sure it points at a video or playlist page.",
        ),
        (
            &["ffmpeg", "ffprobe"],
            "This needs FFmpeg (to merge video and audio or convert files). Install it from Settings → Tools.",
        ),
        (
            &["javascript runtime", "js runtime", "n challenge", "signature solving", "js challenge"],
            "YouTube needs a JavaScript runtime for this. Install Deno from Settings → Tools.",
        ),
        (
            &["http error 403", "forbidden"],
            "The site refused the download. Updating yt-dlp (Settings → Tools → Update) usually fixes this.",
        ),
        (
            &["requested format is not available", "requested format not available"],
            "That quality or format isn't available for this video. Pick “Best available” or another format.",
        ),
        (
            &["http error 429", "too many requests", "rate-limit", "rate limit"],
            "The site is limiting how fast you can download. Wait a while, or use browser cookies (Settings → Cookies).",
        ),
        (
            &["video unavailable", "this video is unavailable", "has been removed", "not available in your country", "geo restriction", "geo-restricted"],
            "The video is unavailable: it may have been removed, made private, or blocked in your country.",
        ),
        (
            &["no space left", "disk full"],
            "Your disk is full. Free some space or choose another download folder in Settings.",
        ),
        (
            &["permission denied", "access is denied"],
            "Grabber can't write to the download folder. Choose another folder in Settings.",
        ),
        (
            &["unable to download webpage", "getaddrinfo", "timed out", "connection", "network is unreachable", "name or service not known", "nodename nor servname", "failed to resolve"],
            "Couldn't reach the site. Check your internet connection and try again.",
        ),
    ];
    RULES
        .iter()
        .find(|(needles, _)| needles.iter().any(|n| e.contains(n)))
        .map(|(_, hint)| *hint)
}

/// Whether signing in (browser cookies) is the likely fix for this error.
pub fn needs_sign_in(error: &str) -> bool {
    let e = error.to_lowercase();
    [
        "not a bot", "sign in", "log in", "login required", "requires authentication", "private video",
        "members-only", "join this channel", "confirm your age", "age-restricted", "inappropriate for some users",
        "use --cookies", "--cookies-from-browser", "cookies for the authentication", "only available for registered users",
        "you need to log in", "requested content is not available, rate-limit",
    ]
    .iter()
    .any(|n| e.contains(n))
}

/// The HTTP client: the system's TLS and trusted certificates (Cargo.toml).
pub fn http() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| http_config().build().into())
}

/// The settings every HTTP client of Grabber's starts from.
pub fn http_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
        .user_agent(concat!("Grabber/", env!("CARGO_PKG_VERSION")))
}

/// Settings every child process gets: UTF-8 output, and no console window
/// flashing up on Windows.
pub fn configure(cmd: &mut Command) {
    cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

/// Show a file selected in the system file manager.
pub fn reveal(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg("-R").arg(path).spawn();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = open::that_detached(path.parent().unwrap_or(path));
    }
}

/// Last non-empty "ERROR:" line from yt-dlp's stderr, without the prefix.
pub fn last_error(stderr: &str) -> Option<String> {
    stderr
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("ERROR:").map(|e| e.trim().to_string()))
        .filter(|e| !e.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_urls_from_messy_text() {
        let text = "watch this: https://www.youtube.com/watch?v=abc&list=PL1\n\"https://vimeo.com/1\" https://vimeo.com/1 ftp://nope http://";
        assert_eq!(
            extract_urls(text),
            vec!["https://www.youtube.com/watch?v=abc&list=PL1", "https://vimeo.com/1"]
        );
    }

    #[test]
    fn hints_pick_most_specific_rule() {
        let bot = "[youtube] x: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies";
        assert!(friendly_hint(bot).unwrap().contains("human"));
        let private = "[youtube] x: Private video. Sign in if you've been granted access. Use --cookies-from-browser";
        assert!(friendly_hint(private).unwrap().contains("signed in"));
        assert!(friendly_hint("Could not copy Chrome cookie database").unwrap().contains("Close that browser"));
        assert!(friendly_hint("something else entirely").is_none());
        assert!(needs_sign_in(bot) && needs_sign_in(private));
        assert!(!needs_sign_in("[generic] x: Unsupported URL"));
    }

    #[test]
    #[ignore] // needs the network
    fn https_with_the_system_tls() {
        let mut resp = http().get("https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS").call().unwrap();
        let body = resp.body_mut().read_to_string().unwrap();
        assert!(body.contains("yt-dlp.exe"), "{body}");
    }

    #[test]
    fn formats_sizes_and_durations() {
        assert_eq!(human_bytes(512.0), "512 B");
        assert_eq!(human_bytes(1536.0), "1.5 KiB");
        assert_eq!(human_duration(59.6), "1:00");
        assert_eq!(human_duration(3723.0), "1:02:03");
    }

    #[test]
    fn finds_last_error_line() {
        let err = "WARNING: x\nERROR: first\nsome trace\nERROR: [youtube] abc: Video unavailable\n";
        assert_eq!(last_error(err).as_deref(), Some("[youtube] abc: Video unavailable"));
    }
}
