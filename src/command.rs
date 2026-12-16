//! Turns the friendly choices in the UI into a yt-dlp command line.
//!
//! The GUI talks to yt-dlp through a small line protocol on stdout:
//!   @@P|…   download progress (see `PROGRESS_TEMPLATE`)
//!   @@PP|…  post-processing step started/finished
//!   @@F|…   final path of a finished file

use crate::settings::{Container, Mode, Settings, SubtitleOutput};
use crate::tools::Tools;

pub const PROGRESS_TEMPLATE: &str = "download:@@P|%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s|%(progress.fragment_index)s|%(progress.fragment_count)s|%(info.playlist_index)s|%(info.n_entries)s|%(info.vcodec)s|%(info.title)j";
pub const POSTPROCESS_TEMPLATE: &str = "postprocess:@@PP|%(progress.status)s|%(progress.postprocessor)s";
pub const FILE_TEMPLATE: &str = "after_move:@@F|%(filepath)s";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlaylistChoice {
    /// Let yt-dlp decide (plain video links, or links we haven't inspected).
    Auto,
    /// Link to a video inside a playlist: only that video.
    Single,
    /// Every item of the playlist.
    Whole,
}

/// An exact format the user picked from the format list.
#[derive(Clone, PartialEq, Debug)]
pub struct ExactFormat {
    pub id: String,
    pub video_only: bool,
}

/// Options shared by metadata lookups and downloads: authentication, helper
/// program locations and the user's own extra arguments.
pub fn common_args(opts: &Settings, tools: &Tools) -> Vec<String> {
    let mut a = auth_args(opts);
    if let Some(ffmpeg) = &tools.ffmpeg {
        a.push("--ffmpeg-location".into());
        a.push(ffmpeg.display().to_string());
    }
    if let Some(deno) = &tools.deno {
        a.push("--js-runtimes".into());
        a.push(format!("deno:{}", deno.display()));
    }
    a.extend(extra_args(opts));
    a
}

/// Signing in: a browser's cookies, or else a cookies.txt file.
pub fn auth_args(opts: &Settings) -> Vec<String> {
    if let Some(browser) = &opts.cookies_browser {
        vec!["--cookies-from-browser".into(), browser.clone()]
    } else if !opts.cookies_file.trim().is_empty() {
        vec!["--cookies".into(), opts.cookies_file.trim().to_string()]
    } else {
        Vec::new()
    }
}

/// A queued download's arguments with today's sign-in choice, for "Try again"
/// after picking a browser.
pub fn refresh_auth(args: &[String], opts: &Settings) -> Vec<String> {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let mut out = Vec::with_capacity(args.len() + 2);
    let mut i = 0;
    while i < end {
        if args[i] == "--cookies-from-browser" || args[i] == "--cookies" {
            i += 2;
            continue;
        }
        out.push(args[i].clone());
        i += 1;
    }
    out.extend(auth_args(opts));
    out.extend_from_slice(&args[end..]);
    out
}

pub fn extra_args(opts: &Settings) -> Vec<String> {
    shlex::split(&opts.extra_args).unwrap_or_default()
}

pub fn download_args(
    url: &str,
    opts: &Settings,
    tools: &Tools,
    exact: Option<&ExactFormat>,
    playlist: PlaylistChoice,
) -> Vec<String> {
    let mut a: Vec<String> = [
        "--newline",
        "--progress",
        "--color",
        "never",
        "--progress-template",
        PROGRESS_TEMPLATE,
        "--progress-template",
        POSTPROCESS_TEMPLATE,
        "--print",
        FILE_TEMPLATE,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));

    let template = if opts.playlist_subfolder && playlist != PlaylistChoice::Single {
        // Playlist items go to "<playlist>/007 - <name>"; anything else falls
        // back to "./<name>", so this works for links we never looked up.
        // The replace-in-metadata stops a playlist titled ".." escaping the folder.
        push(&["--replace-in-metadata", "playlist_title,playlist_id", r"^\.+$", "_"]);
        format!("%(playlist_title,playlist_id|.)s/%(playlist_index&{{:03d}} - |)s{}", opts.filename_template)
    } else {
        opts.filename_template.clone()
    };
    push(&["-P", &opts.output_dir.display().to_string(), "-o", &template]);

    match playlist {
        PlaylistChoice::Single => push(&["--no-playlist"]),
        PlaylistChoice::Whole => push(&["--yes-playlist"]),
        PlaylistChoice::Auto => {}
    }

    match opts.mode {
        Mode::Video => {
            if let Some(f) = exact {
                let spec = if f.video_only { format!("{0}+bestaudio/{0}", f.id) } else { f.id.clone() };
                push(&["-f", &spec]);
            } else {
                let mut sort = Vec::new();
                if let Some(h) = opts.max_height {
                    sort.push(format!("res:{h}"));
                }
                if opts.container == Container::Mp4 {
                    // H.264 + AAC: the combination every phone, TV and editor plays.
                    sort.push("+codec:avc:m4a".to_string());
                }
                if !sort.is_empty() {
                    push(&["-S", &sort.join(",")]);
                }
            }
            match opts.container {
                Container::Mp4 => push(&["--merge-output-format", "mp4"]),
                Container::Mkv => push(&["--merge-output-format", "mkv", "--remux-video", "mkv"]),
                Container::Auto => {}
            }
            if opts.subtitles {
                push(&["--write-subs", "--sub-langs", &opts.sub_langs]);
                if opts.auto_subtitles {
                    push(&["--write-auto-subs"]);
                }
                match opts.subtitle_output {
                    // yt-dlp keeps the files it embedded when --write-subs is
                    // given (needed for auto-generated ones too): no-keep-subs
                    // removes them once they're in the video.
                    SubtitleOutput::Embedded => push(&["--embed-subs", "--compat-options", "no-keep-subs"]),
                    SubtitleOutput::EmbeddedAndSrt => push(&["--embed-subs", "--convert-subs", "srt"]),
                    SubtitleOutput::Srt => push(&["--convert-subs", "srt"]),
                    SubtitleOutput::Vtt => push(&["--convert-subs", "vtt"]),
                }
            }
            if opts.embed_chapters {
                push(&["--embed-chapters"]);
            }
        }
        Mode::Audio => {
            let spec = match (exact, opts.audio_format.arg()) {
                (Some(f), _) => f.id.clone(),
                (None, Some("m4a")) => "ba[ext=m4a]/ba/b".to_string(),
                (None, Some("opus")) => "ba[acodec^=opus]/ba/b".to_string(),
                (None, _) => "ba/b".to_string(),
            };
            push(&["-f", &spec, "-x"]);
            if let Some(fmt) = opts.audio_format.arg() {
                push(&["--audio-format", fmt, "--audio-quality", "0"]);
            }
        }
    }

    if opts.embed_thumbnail {
        push(&["--embed-thumbnail"]);
    }
    if opts.embed_metadata {
        push(&["--embed-metadata"]);
    }
    if opts.sponsorblock {
        push(&["--sponsorblock-remove", "sponsor"]);
    }
    let rate = opts.rate_limit.trim();
    if !rate.is_empty() {
        push(&["-r", rate]);
    }
    a.extend(common_args(opts, tools));
    // "--" so a link can never be read as an option.
    a.push("--".into());
    a.push(url.into());
    a
}

/// A copy-pasteable version of the command, for the "show command" box.
pub fn preview(args: &[String]) -> String {
    let quoted: Vec<String> = args
        .iter()
        .map(|a| shlex::try_quote(a).map(|q| q.into_owned()).unwrap_or_else(|_| a.clone()))
        .collect();
    format!("yt-dlp {}", quoted.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::AudioFormat;

    fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    #[test]
    fn mp4_preset_prefers_h264_and_caps_resolution() {
        let opts = Settings { max_height: Some(1080), container: Container::Mp4, ..Settings::default() };
        let args = download_args("https://x.test/v", &opts, &Tools::default(), None, PlaylistChoice::Auto);
        assert!(has_pair(&args, "-S", "res:1080,+codec:avc:m4a"));
        assert!(has_pair(&args, "--merge-output-format", "mp4"));
        assert_eq!(&args[args.len() - 2..], ["--", "https://x.test/v"]);
    }

    #[test]
    fn audio_mp3_extracts_and_converts() {
        let opts = Settings { mode: Mode::Audio, audio_format: AudioFormat::Mp3, ..Settings::default() };
        let args = download_args("https://x.test/v", &opts, &Tools::default(), None, PlaylistChoice::Auto);
        assert!(has_pair(&args, "-f", "ba/b"));
        assert!(args.contains(&"-x".to_string()));
        assert!(has_pair(&args, "--audio-format", "mp3"));
    }

    #[test]
    fn exact_video_only_format_gets_best_audio() {
        let opts = Settings::default();
        let f = ExactFormat { id: "137".into(), video_only: true };
        let args = download_args("https://x.test/v", &opts, &Tools::default(), Some(&f), PlaylistChoice::Single);
        assert!(has_pair(&args, "-f", "137+bestaudio/137"));
        assert!(args.contains(&"--no-playlist".to_string()));
        // A single video from a playlist isn't put into a playlist folder.
        let o = args.iter().position(|a| a == "-o").unwrap();
        assert!(!args[o + 1].contains("playlist_index"));
    }

    #[test]
    fn subtitles_go_where_asked() {
        let tools = Tools::default();
        let args = |output: SubtitleOutput| {
            let opts = Settings { subtitles: true, subtitle_output: output, ..Settings::default() };
            download_args("https://example.com/v", &opts, &tools, None, PlaylistChoice::Auto)
        };
        let embedded = args(SubtitleOutput::Embedded);
        assert!(embedded.contains(&"--embed-subs".to_string()));
        assert!(has_pair(&embedded, "--compat-options", "no-keep-subs"), "no files left next to the video");
        assert!(!embedded.contains(&"--convert-subs".to_string()));

        let both = args(SubtitleOutput::EmbeddedAndSrt);
        assert!(both.contains(&"--embed-subs".to_string()) && has_pair(&both, "--convert-subs", "srt"));
        assert!(!both.contains(&"--compat-options".to_string()), "keeps the file");

        let srt = args(SubtitleOutput::Srt);
        assert!(!srt.contains(&"--embed-subs".to_string()) && has_pair(&srt, "--convert-subs", "srt"));
        let vtt = args(SubtitleOutput::Vtt);
        assert!(!vtt.contains(&"--embed-subs".to_string()) && has_pair(&vtt, "--convert-subs", "vtt"));
        for a in [embedded, both, srt, vtt] {
            assert!(a.contains(&"--write-subs".to_string()) && has_pair(&a, "--sub-langs", "en.*"));
        }
    }

    #[test]
    fn whole_playlist_goes_into_subfolder() {
        let opts = Settings::default();
        let args = download_args("https://x.test/p", &opts, &Tools::default(), None, PlaylistChoice::Whole);
        let o = args.iter().position(|a| a == "-o").unwrap();
        assert_eq!(args[o + 1], "%(playlist_title,playlist_id|.)s/%(playlist_index&{:03d} - |)s%(title)s [%(id)s].%(ext)s");
        assert!(has_pair(&args, "--replace-in-metadata", "playlist_title,playlist_id"));
    }

    #[test]
    fn retry_picks_up_the_new_sign_in_choice() {
        let before = Settings { cookies_file: "/tmp/c.txt".into(), ..Settings::default() };
        let args = download_args("https://x.test/v", &before, &Tools::default(), None, PlaylistChoice::Auto);
        assert!(has_pair(&args, "--cookies", "/tmp/c.txt"));
        let after = Settings { cookies_browser: Some("firefox".into()), ..before };
        let retried = refresh_auth(&args, &after);
        assert!(has_pair(&retried, "--cookies-from-browser", "firefox"));
        assert!(!retried.contains(&"--cookies".to_string()));
        assert_eq!(&retried[retried.len() - 2..], ["--", "https://x.test/v"]);
        assert_eq!(retried.len(), args.len());
    }

    #[test]
    fn extra_args_are_split_like_a_shell() {
        let opts = Settings { extra_args: "--proxy 'socks5://127.0.0.1:9050' --no-mtime".into(), ..Settings::default() };
        assert_eq!(extra_args(&opts), ["--proxy", "socks5://127.0.0.1:9050", "--no-mtime"]);
    }
}
