//! One download = one yt-dlp process, watched from a background thread.

use crate::util;
use eframe::egui;
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

const MAX_LOG_LINES: usize = 400;

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Queued,
    Starting,
    Downloading,
    Processing(String),
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub fraction: Option<f32>,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed: Option<f64>,
    pub eta: Option<u64>,
    /// "video" or "audio" when yt-dlp downloads the two separately.
    pub stream: Option<&'static str>,
    /// (index, count) inside a playlist.
    pub item: Option<(u32, u32)>,
    pub item_title: Option<String>,
}

#[derive(Debug)]
pub struct JobState {
    pub status: Status,
    pub progress: Progress,
    pub files: Vec<PathBuf>,
    pub saved_bytes: Option<u64>,
    pub errors: Vec<String>,
    pub log: Vec<String>,
}

impl JobState {
    fn new() -> Self {
        Self {
            status: Status::Queued,
            progress: Progress::default(),
            files: Vec::new(),
            saved_bytes: None,
            errors: Vec::new(),
            log: Vec::new(),
        }
    }

    fn push_log(&mut self, line: String) {
        if self.log.len() >= MAX_LOG_LINES {
            self.log.drain(..MAX_LOG_LINES / 4);
        }
        self.log.push(line);
    }
}

/// What the UI needs each frame, copied out so the lock is held briefly.
pub struct Snapshot {
    pub status: Status,
    pub progress: Progress,
    pub files: Vec<PathBuf>,
    /// The saved files' total size, once done.
    pub saved_bytes: Option<u64>,
    pub errors: Vec<String>,
}

pub struct Job {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub thumbnail: Option<String>,
    pub args: Vec<String>,
    pub ytdlp: PathBuf,
    /// Where the files go: only files reported inside it count (handle_line).
    pub output_dir: PathBuf,
    pub state: Arc<Mutex<JobState>>,
    pid: Arc<Mutex<Option<u32>>>,
    cancelled: Arc<AtomicBool>,
    started: bool,
    pub notified: bool,
}

impl Job {
    pub fn new(id: u64, title: String, url: String, thumbnail: Option<String>, args: Vec<String>, ytdlp: PathBuf, output_dir: PathBuf) -> Self {
        Self {
            id,
            title,
            url,
            thumbnail,
            args,
            ytdlp,
            output_dir,
            state: Arc::new(Mutex::new(JobState::new())),
            pid: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(AtomicBool::new(false)),
            started: false,
            notified: false,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = self.state.lock().unwrap();
        Snapshot {
            status: s.status.clone(),
            progress: s.progress.clone(),
            files: s.files.clone(),
            saved_bytes: s.saved_bytes,
            errors: s.errors.clone(),
        }
    }

    pub fn log_text(&self) -> String {
        self.state.lock().unwrap().log.join("\n")
    }

    pub fn status(&self) -> Status {
        self.state.lock().unwrap().status.clone()
    }

    pub fn is_waiting(&self) -> bool {
        !self.started && self.status() == Status::Queued
    }

    pub fn is_running(&self) -> bool {
        self.started && matches!(self.status(), Status::Starting | Status::Downloading | Status::Processing(_))
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.status(), Status::Done | Status::Failed(_) | Status::Cancelled)
    }

    /// Put a finished job back in the queue, as if newly added.
    pub fn reset(&mut self) {
        *self.state.lock().unwrap() = JobState::new();
        self.cancelled.store(false, Ordering::SeqCst);
        self.started = false;
        self.notified = false;
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        match *self.pid.lock().unwrap() {
            Some(pid) => kill_tree(pid),
            None => self.state.lock().unwrap().status = Status::Cancelled,
        }
    }

    pub fn start(&mut self, ctx: egui::Context) {
        self.started = true;
        self.state.lock().unwrap().status = Status::Starting;
        let (state, pid, cancelled) = (self.state.clone(), self.pid.clone(), self.cancelled.clone());
        let (ytdlp, args, output_dir) = (self.ytdlp.clone(), self.args.clone(), self.output_dir.clone());
        thread::spawn(move || run(ytdlp, args, output_dir, state, pid, cancelled, ctx));
    }
}

fn run(
    ytdlp: PathBuf,
    args: Vec<String>,
    output_dir: PathBuf,
    state: Arc<Mutex<JobState>>,
    pid: Arc<Mutex<Option<u32>>>,
    cancelled: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    let mut cmd = Command::new(&ytdlp);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    util::configure(&mut cmd);
    #[cfg(unix)]
    {
        // Own process group, so cancelling also stops the ffmpeg it spawns.
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            state.lock().unwrap().status = Status::Failed(format!("Couldn't start yt-dlp: {e}"));
            ctx.request_repaint();
            return;
        }
    };
    *pid.lock().unwrap() = Some(child.id());
    // The user may have hit Cancel between spawn and recording the pid.
    if cancelled.load(Ordering::SeqCst) {
        kill_tree(child.id());
    }

    let stderr = child.stderr.take().expect("stderr is piped");
    let err_state = state.clone();
    let err_ctx = ctx.clone();
    let err_dir = output_dir.clone();
    let err_thread = thread::spawn(move || {
        for line in lines(stderr) {
            let mut s = err_state.lock().unwrap();
            if line.starts_with("@@") {
                // In --print mode yt-dlp sends some progress lines to stderr.
                handle_line(&mut s, &line, &err_dir);
            } else {
                if let Some(e) = line.trim().strip_prefix("ERROR:") {
                    s.errors.push(e.trim().to_string());
                }
                s.push_log(line);
            }
            drop(s);
            err_ctx.request_repaint();
        }
    });

    let stdout = child.stdout.take().expect("stdout is piped");
    for line in lines(stdout) {
        handle_line(&mut state.lock().unwrap(), &line, &output_dir);
        ctx.request_repaint();
    }
    let _ = err_thread.join();
    let exit = child.wait();
    *pid.lock().unwrap() = None;

    let mut s = state.lock().unwrap();
    s.status = if cancelled.load(Ordering::SeqCst) {
        Status::Cancelled
    } else {
        match exit {
            Ok(code) if code.success() => Status::Done,
            // Some playlist items failed but others were saved.
            Ok(_) if !s.files.is_empty() => Status::Done,
            Ok(code) => Status::Failed(
                s.errors.last().cloned().unwrap_or_else(|| format!("yt-dlp stopped unexpectedly ({code})")),
            ),
            Err(e) => Status::Failed(format!("Lost track of yt-dlp: {e}")),
        }
    };
    if s.status == Status::Done {
        s.progress.fraction = Some(1.0);
        s.saved_bytes = Some(s.files.iter().filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum());
    }
    drop(s);
    ctx.request_repaint();
}

/// Lines of a child's output; tolerant of invalid UTF-8 and CRLF.
fn lines(r: impl Read) -> impl Iterator<Item = String> {
    BufReader::new(r).split(b'\n').map_while(Result::ok).map(|b| String::from_utf8_lossy(&b).trim_end_matches('\r').to_string())
}

fn field<T: std::str::FromStr>(s: &str) -> Option<T> {
    if s == "NA" || s == "None" { None } else { s.parse().ok() }
}

/// A file yt-dlp reports having saved. Its output also carries what sites
/// send (titles, messages), which could fake a report: only a regular file
/// inside the download folder counts. That's decided on the text first, so a
/// forged path never reaches the file system: on Windows, just looking at
/// \\server\share\x connects to that server and offers it the user's login.
/// yt-dlp reports paths starting with the folder Grabber gave it (-P).
fn is_saved_file(output_dir: &Path, path: &Path) -> bool {
    let inside_by_name = output_dir.is_absolute()
        && path.starts_with(output_dir)
        && !path.components().any(|c| matches!(c, Component::ParentDir));
    if !inside_by_name {
        return false;
    }
    // Then as the file system sees it, links followed: still inside, a file.
    match (output_dir.canonicalize(), path.canonicalize()) {
        (Ok(dir), Ok(file)) => file.starts_with(dir) && file.is_file(),
        _ => false,
    }
}

pub(crate) fn handle_line(s: &mut JobState, line: &str, output_dir: &Path) {
    if let Some(rest) = line.strip_prefix("@@P|") {
        let f: Vec<&str> = rest.splitn(12, '|').collect();
        if f.len() < 12 {
            return;
        }
        let p = &mut s.progress;
        p.downloaded = field::<f64>(f[1]).unwrap_or(0.0) as u64;
        p.total = field::<f64>(f[2]).or_else(|| field::<f64>(f[3])).map(|t| t as u64);
        p.speed = field(f[4]);
        p.eta = field::<f64>(f[5]).map(|e| e as u64);
        let by_bytes = p.total.filter(|t| *t > 0).map(|t| (p.downloaded as f64 / t as f64) as f32);
        let by_fragments = match (field::<f64>(f[6]), field::<f64>(f[7])) {
            (Some(i), Some(n)) if n > 0.0 => Some((i / n) as f32),
            _ => None,
        };
        p.fraction = by_bytes.or(by_fragments).map(|x| x.clamp(0.0, 1.0));
        if f[0] == "finished" {
            p.fraction = Some(1.0);
        }
        p.item = match (field::<u32>(f[8]), field::<u32>(f[9])) {
            (Some(i), Some(n)) if n > 1 => Some((i, n)),
            _ => None,
        };
        p.stream = match f[10] {
            "none" => Some("audio"),
            "NA" | "" => None,
            _ => Some("video"),
        };
        // JSON-encoded (%(…)j), so a title can't break the line in two.
        p.item_title = serde_json::from_str::<String>(f[11]).ok().filter(|t| !t.is_empty());
        if f[0] == "downloading" {
            s.status = Status::Downloading;
        }
    } else if let Some(rest) = line.strip_prefix("@@PP|") {
        let (status, name) = rest.split_once('|').unwrap_or((rest, ""));
        if status == "started" {
            s.status = Status::Processing(postprocessor_label(name));
        }
    } else if let Some(path) = line.strip_prefix("@@F|") {
        let path = PathBuf::from(path);
        if is_saved_file(output_dir, &path) && !s.files.contains(&path) {
            s.files.push(path);
        }
    } else if !line.trim().is_empty() {
        s.push_log(line.to_string());
    }
}

fn postprocessor_label(name: &str) -> String {
    match name {
        "Merger" => "Merging video and audio…",
        "ExtractAudio" => "Converting audio…",
        "EmbedThumbnail" | "ThumbnailsConvertor" => "Adding cover art…",
        "Metadata" => "Writing title and tags…",
        "EmbedSubtitle" | "SubtitlesConvertor" => "Adding subtitles…",
        "SponsorBlock" | "ModifyChapters" => "Cutting out sponsor segments…",
        "VideoRemuxer" | "VideoConvertor" => "Converting video…",
        "MoveFiles" => "Finishing up…",
        "MetadataParser" | "MetadataFromField" => "Preparing…",
        n if n.starts_with("Fixup") => "Fixing up the file…",
        _ => return format!("Processing ({name})…"),
    }
    .to_string()
}

fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        // yt-dlp.exe is a launcher plus the real process, and may run ffmpeg:
        // /T stops the whole tree.
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
        util::configure(&mut cmd);
        let _ = cmd.status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-TERM", &format!("-{pid}")]).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress_postprocess_and_file_lines() {
        let dir = std::env::temp_dir().join(format!("grabber-lines-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = JobState::new();
        handle_line(&mut s, "@@P|downloading|1024|4096|NA|2048.5|3|NA|NA|2|5|avc1.64|\"My | Title\"", &dir);
        assert_eq!(s.status, Status::Downloading);
        assert_eq!(s.progress.fraction, Some(0.25));
        assert_eq!(s.progress.item, Some((2, 5)));
        assert_eq!(s.progress.stream, Some("video"));
        assert_eq!(s.progress.item_title.as_deref(), Some("My | Title"));

        // HLS: no byte totals, only fragments; no title.
        handle_line(&mut s, "@@P|downloading|500|NA|NA|NA|NA|3|12|NA|NA|none|NA", &dir);
        assert_eq!(s.progress.fraction, Some(0.25));
        assert_eq!(s.progress.stream, Some("audio"));
        assert_eq!(s.progress.item_title, None);

        handle_line(&mut s, "@@PP|started|Merger", &dir);
        assert_eq!(s.status, Status::Processing("Merging video and audio…".into()));
        let saved = dir.join("out [x].mp4");
        std::fs::write(&saved, b"video").unwrap();
        let line = format!("@@F|{}", saved.display());
        handle_line(&mut s, &line, &dir);
        handle_line(&mut s, &line, &dir);
        assert_eq!(s.files, vec![saved.clone()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A site's title or message can put a line of its own in yt-dlp's
    /// output: one claiming a saved file elsewhere is ignored.
    #[test]
    fn ignores_files_reported_outside_the_download_folder() {
        let dir = std::env::temp_dir().join(format!("grabber-forged-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let outside = std::env::temp_dir().join(format!("grabber-outside-{}.exe", std::process::id()));
        std::fs::write(&outside, b"x").unwrap();
        let mut s = JobState::new();
        for forged in [
            format!("@@F|{}", outside.display()),
            format!("@@F|{}", dir.join("missing.mp4").display()),
            format!("@@F|{}", dir.join("../").join(outside.file_name().unwrap()).display()),
            format!("@@F|{}", dir.join("sub/../..").join(outside.file_name().unwrap()).display()),
            "@@F|\\\\attacker.example\\share\\run.exe".to_string(),
            "@@F|//attacker.example/share/run.exe".to_string(),
            r"@@F|\/attacker.example/share/run.exe".to_string(),
            r"@@F|/\attacker.example\share\run.exe".to_string(),
            r"@@F|\\?\UNC\attacker.example\share\run.exe".to_string(),
            "@@F|relative/run.exe".to_string(),
        ] {
            handle_line(&mut s, &forged, &dir);
        }
        assert!(s.files.is_empty(), "{:?}", s.files);
        std::fs::remove_file(&outside).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Real download through the same code path as the GUI. Needs network,
    /// yt-dlp and ffmpeg:  cargo test -- --ignored --nocapture
    #[test]
    #[ignore]
    fn end_to_end_download_and_audio_conversion() {
        use crate::command::{PlaylistChoice, download_args};
        use crate::settings::{AudioFormat, Mode, Settings};
        use crate::tools::Tools;

        let dir = std::env::temp_dir().join(format!("grabber-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tools = Tools::detect("", "");
        let ytdlp = tools.ytdlp.clone().expect("yt-dlp must be installed");
        let opts = Settings { output_dir: dir.clone(), mode: Mode::Audio, audio_format: AudioFormat::Mp3, ..Settings::default() };
        let url = "https://download.samplelib.com/mp4/sample-5s.mp4";
        let args = download_args(url, &opts, &tools, None, PlaylistChoice::Auto);
        println!("{}", crate::command::preview(&args));

        let mut job = Job::new(1, url.into(), url.into(), None, args, ytdlp, dir.clone());
        job.start(egui::Context::default());
        let started = std::time::Instant::now();
        while !job.is_finished() {
            assert!(started.elapsed().as_secs() < 120, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let snap = job.snapshot();
        println!("status: {:?}\nfiles: {:?}\nlog:\n{}", snap.status, snap.files, job.log_text());
        assert_eq!(snap.status, Status::Done);
        assert!(!job.log_text().contains("@@"), "protocol lines leaked into the log");
        assert_eq!(snap.files.len(), 1);
        let file = &snap.files[0];
        assert_eq!(file.extension().unwrap(), "mp3");
        // Lands in "./" because it isn't a playlist item.
        assert_eq!(file.parent().unwrap().canonicalize().unwrap(), dir.canonicalize().unwrap());
        assert!(std::fs::metadata(file).unwrap().len() > 10_000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore]
    fn end_to_end_cancel_stops_the_process() {
        use crate::command::{PlaylistChoice, download_args};
        use crate::settings::Settings;
        use crate::tools::Tools;

        let dir = std::env::temp_dir().join(format!("grabber-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tools = Tools::detect("", "");
        let opts = Settings { output_dir: dir.clone(), rate_limit: "50K".into(), ..Settings::default() };
        let url = "https://download.samplelib.com/mp4/sample-30s.mp4";
        let args = download_args(url, &opts, &tools, None, PlaylistChoice::Auto);
        let mut job = Job::new(1, url.into(), url.into(), None, args, tools.ytdlp.clone().unwrap(), dir.clone());
        job.start(egui::Context::default());
        let started = std::time::Instant::now();
        while job.snapshot().status != Status::Downloading {
            assert!(started.elapsed().as_secs() < 60, "never started downloading: {}", job.log_text());
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        job.cancel();
        let cancelled_at = std::time::Instant::now();
        while !job.is_finished() {
            assert!(cancelled_at.elapsed().as_secs() < 10, "cancel didn't stop yt-dlp");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(job.status(), Status::Cancelled);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
