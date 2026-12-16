//! The window: link box, preview, options, and the list of downloads.

use crate::command::{self, ExactFormat, PlaylistChoice};
use crate::download::{Job, Snapshot, Status};
use crate::info::{self, FormatInfo, MediaInfo};
use crate::settings::{self, AudioFormat, Container, Mode, Settings};
use crate::tools::{self, Tools};
use crate::updater::{self, Relaunch, Update};
use crate::util;
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, Layout, Margin, RichText, ScrollArea, vec2};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ACCENT: Color32 = Color32::from_rgb(0x63, 0x66, 0xf1);

/// Status colours, in shades that stay readable on both themes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tone {
    Warn,
    Danger,
    Success,
}

fn tone(ui: &egui::Ui, t: Tone) -> Color32 {
    match (t, ui.visuals().dark_mode) {
        (Tone::Warn, true) => Color32::from_rgb(0xf0, 0xa0, 0x20),
        (Tone::Warn, false) => Color32::from_rgb(0xb4, 0x53, 0x09),
        (Tone::Danger, true) => Color32::from_rgb(0xf8, 0x71, 0x71),
        (Tone::Danger, false) => Color32::from_rgb(0xb9, 0x1c, 0x1c),
        (Tone::Success, true) => Color32::from_rgb(0x4a, 0xde, 0x80),
        (Tone::Success, false) => Color32::from_rgb(0x15, 0x80, 0x3d),
    }
}

enum Fetch {
    Idle,
    Loading { url: String, rx: Receiver<Result<MediaInfo, String>> },
    Ready(Box<MediaInfo>),
    Failed { url: String, error: String },
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum ToolTask {
    InstallYtDlp,
    InstallFfmpeg,
    InstallDeno,
    UpdateYtDlp,
}

impl ToolTask {
    fn busy_label(self) -> &'static str {
        match self {
            ToolTask::InstallYtDlp => "Downloading yt-dlp…",
            ToolTask::InstallFfmpeg => "Downloading FFmpeg (about 150 MB)…",
            ToolTask::InstallDeno => "Downloading Deno…",
            ToolTask::UpdateYtDlp => "Checking for yt-dlp updates…",
        }
    }
}

struct ToolJob {
    task: ToolTask,
    progress: Arc<Mutex<(u64, Option<u64>)>>,
    rx: Receiver<Result<String, String>>,
    /// Background auto-update: only speak up if something changed.
    silent: bool,
}

/// Grabber's own update, as MagnetCut's updates.ts does it.
enum AppUpdate {
    Idle,
    Checking { manual: bool, rx: Receiver<Result<Option<Update>, String>> },
    Available(Update),
    Installing { update: Update, progress: Arc<Mutex<(u64, Option<u64>)>>, rx: Receiver<Result<Relaunch, String>> },
    Failed { update: Update, error: String },
    /// Installed: save, start the new version, quit.
    Relaunching(Relaunch),
}

enum Sites {
    NotLoaded,
    Loading(Receiver<Result<Vec<info::Site>, String>>),
    Loaded(Vec<info::Site>),
    Failed(String),
}

enum JobAction {
    Cancel(u64),
    Retry(u64),
    Remove(u64),
}

pub struct GrabberApp {
    settings: Settings,
    tools: Tools,
    tools_rx: Option<Receiver<Tools>>,
    tools_checked: bool,
    url_input: String,
    fetch: Fetch,
    exact: Option<(Mode, ExactFormat)>,
    playlist_choice: PlaylistChoice,
    jobs: Vec<Job>,
    next_id: u64,
    tool_job: Option<ToolJob>,
    dismissed: Vec<ToolTask>,
    show_settings: bool,
    toast: Option<(String, Instant)>,
    last_clipboard: String,
    was_focused: bool,
    auto_update_checked: bool,
    app_update: AppUpdate,
    installation: Result<updater::Installation, String>,
    last_failed_app_check: Option<Instant>,
    sites: Sites,
    show_sites: bool,
    sites_query: String,
    /// Switched to Audio only because the link had no video: switch back for the next one.
    auto_audio: bool,
}

impl GrabberApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        cc.egui_ctx.add_bytes_loader(std::sync::Arc::new(crate::thumbs::HttpLoader::default()));
        setup_fonts(&cc.egui_ctx);
        setup_style(&cc.egui_ctx);
        let settings: Settings = cc.storage.and_then(|s| eframe::get_value(s, eframe::APP_KEY)).unwrap_or_default();
        let mut app = Self {
            settings,
            tools: Tools::default(),
            tools_rx: None,
            tools_checked: false,
            url_input: String::new(),
            fetch: Fetch::Idle,
            exact: None,
            playlist_choice: PlaylistChoice::Auto,
            jobs: Vec::new(),
            next_id: 0,
            tool_job: None,
            dismissed: Vec::new(),
            show_settings: false,
            toast: None,
            last_clipboard: String::new(),
            was_focused: false,
            auto_update_checked: false,
            app_update: AppUpdate::Idle,
            installation: updater::installation(),
            last_failed_app_check: None,
            sites: Sites::NotLoaded,
            show_sites: false,
            sites_query: String::new(),
            auto_audio: false,
        };
        app.detect_tools(&cc.egui_ctx);
        app
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    // -- background work ----------------------------------------------------

    fn detect_tools(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let (custom_ytdlp, custom_ffmpeg) = (self.settings.ytdlp_path.clone(), self.settings.ffmpeg_path.clone());
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(Tools::detect(&custom_ytdlp, &custom_ffmpeg));
            ctx.request_repaint();
        });
        self.tools_rx = Some(rx);
    }

    fn run_tool_task(&mut self, task: ToolTask, ctx: &egui::Context, silent: bool) {
        if self.tool_job.is_some() {
            return;
        }
        let progress = Arc::new(Mutex::new((0u64, None)));
        let (tx, rx) = mpsc::channel();
        let (p, ctx2, ytdlp) = (progress.clone(), ctx.clone(), self.tools.ytdlp.clone());
        thread::spawn(move || {
            let report = |done: u64, total: Option<u64>| {
                *p.lock().unwrap() = (done, total);
                ctx2.request_repaint();
            };
            let result = match task {
                ToolTask::InstallYtDlp => tools::install_ytdlp(&report).map(|_| "yt-dlp is installed and ready.".to_string()),
                ToolTask::InstallFfmpeg => tools::install_ffmpeg(&report).map(|_| "FFmpeg is installed.".to_string()),
                ToolTask::InstallDeno => tools::install_deno(&report).map(|_| "Deno is installed.".to_string()),
                ToolTask::UpdateYtDlp => match ytdlp {
                    Some(path) => tools::update_ytdlp(&path),
                    None => Err("yt-dlp isn't installed.".to_string()),
                },
            };
            let _ = tx.send(result);
            ctx2.request_repaint();
        });
        self.tool_job = Some(ToolJob { task, progress, rx, silent });
    }

    fn start_fetch(&mut self, url: String, ctx: &egui::Context) {
        let Some(ytdlp) = self.tools.ytdlp.clone() else {
            self.fetch = Fetch::Failed { url, error: "Install yt-dlp first (see the top of the window).".into() };
            return;
        };
        let args = command::common_args(&self.settings, &self.tools);
        let (tx, rx) = mpsc::channel();
        let (u, ctx) = (url.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(info::fetch(&ytdlp, &u, &args));
            ctx.request_repaint();
        });
        self.fetch = Fetch::Loading { url, rx };
        self.exact = None;
    }

    fn fetched_url(&self) -> Option<&str> {
        match &self.fetch {
            Fetch::Loading { url, .. } | Fetch::Failed { url, .. } => Some(url),
            Fetch::Ready(info) => Some(&info.url),
            Fetch::Idle => None,
        }
    }

    fn on_link_changed(&mut self, ctx: &egui::Context) {
        let urls = util::extract_urls(&self.url_input);
        if self.auto_audio && self.fetched_url() != urls.first().map(String::as_str) {
            self.settings.mode = Mode::Video;
            self.auto_audio = false;
        }
        if urls.len() == 1 {
            if self.fetched_url() != Some(urls[0].as_str()) {
                self.start_fetch(urls[0].clone(), ctx);
            }
        } else {
            self.fetch = Fetch::Idle;
        }
    }

    /// Check in on everything running in the background.
    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(tools) = self.tools_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.tools = tools;
            self.tools_rx = None;
            self.tools_checked = true;
            if !self.auto_update_checked {
                self.auto_update_checked = true;
                let day_passed = now_secs().saturating_sub(self.settings.last_update_check) > 24 * 3600;
                if self.settings.auto_update && self.tools.ytdlp_managed && day_passed {
                    self.run_tool_task(ToolTask::UpdateYtDlp, ctx, true);
                }
            }
        }

        if let Fetch::Loading { url, rx } = &self.fetch
            && let Ok(result) = rx.try_recv()
        {
            let url = url.clone();
            self.fetch = match result {
                Ok(info) => {
                    self.playlist_choice = if info.is_playlist && util::url_has_video_id(&url) {
                        PlaylistChoice::Single
                    } else if info.is_playlist {
                        PlaylistChoice::Whole
                    } else {
                        PlaylistChoice::Auto
                    };
                    if info.is_audio_only() && self.settings.mode == Mode::Video {
                        self.settings.mode = Mode::Audio;
                        self.auto_audio = true;
                    } else if !info.is_audio_only() && self.auto_audio {
                        self.settings.mode = Mode::Video;
                        self.auto_audio = false;
                    }
                    Fetch::Ready(Box::new(info))
                }
                Err(error) => Fetch::Failed { url, error },
            };
        }

        if let Some(job) = &self.tool_job
            && let Ok(result) = job.rx.try_recv()
        {
            let (task, silent) = (job.task, job.silent);
            self.tool_job = None;
            if task == ToolTask::UpdateYtDlp {
                self.settings.last_update_check = now_secs();
            }
            match result {
                Ok(msg) if !silent || msg.to_lowercase().contains("updated") => self.toast(msg),
                Ok(_) => {}
                Err(e) if !silent => self.toast(format!("Something went wrong: {e}")),
                Err(_) => {}
            }
            self.detect_tools(ctx);
        }

        self.poll_app_update(ctx);
        if let Sites::Loading(rx) = &self.sites
            && let Ok(result) = rx.try_recv()
        {
            self.sites = match result {
                Ok(list) => Sites::Loaded(list),
                Err(e) => Sites::Failed(e),
            };
        }

        // Ask for attention when a download finishes while the window is in the background.
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        for job in &mut self.jobs {
            if !job.notified && job.is_finished() {
                job.notified = true;
                if !focused && job.status() != Status::Cancelled {
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                }
            }
        }
    }

    // -- Grabber's own updates ----------------------------------------------

    /// The daily check: quiet, unless there's a version the user hasn't skipped.
    fn maybe_check_app_update(&mut self, ctx: &egui::Context) {
        if !self.settings.check_app_updates || self.installation.is_err() || !matches!(self.app_update, AppUpdate::Idle) {
            return;
        }
        const DAY: u64 = 24 * 3600;
        // A last check in the future means the clock was wrong: it doesn't count.
        let checked_recently = now_secs()
            .checked_sub(self.settings.last_app_update_check)
            .is_some_and(|elapsed| elapsed < DAY);
        // A failed check counts too, so a broken feed isn't asked every frame.
        let failed_recently = self.last_failed_app_check.is_some_and(|t| t.elapsed() < Duration::from_secs(DAY));
        if !checked_recently && !failed_recently {
            self.check_app_update(ctx, false);
        }
    }

    /// "Check now" (manual) or the daily check.
    fn check_app_update(&mut self, ctx: &egui::Context, manual: bool) {
        if matches!(self.app_update, AppUpdate::Checking { .. } | AppUpdate::Installing { .. }) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(updater::check());
            ctx.request_repaint();
        });
        self.app_update = AppUpdate::Checking { manual, rx };
    }

    fn install_app_update(&mut self, ctx: &egui::Context) {
        let update = match std::mem::replace(&mut self.app_update, AppUpdate::Idle) {
            AppUpdate::Available(u) | AppUpdate::Failed { update: u, .. } => u,
            other => {
                self.app_update = other;
                return;
            }
        };
        let progress = Arc::new(Mutex::new((0u64, None)));
        let (tx, rx) = mpsc::channel();
        let (p, ctx, u) = (progress.clone(), ctx.clone(), update.clone());
        thread::spawn(move || {
            let report = |done: u64, total: Option<u64>| {
                *p.lock().unwrap() = (done, total);
                ctx.request_repaint();
            };
            let _ = tx.send(updater::download_and_install(&u, &report));
            ctx.request_repaint();
        });
        self.app_update = AppUpdate::Installing { update, progress, rx };
    }

    fn poll_app_update(&mut self, ctx: &egui::Context) {
        match &self.app_update {
            AppUpdate::Checking { manual, rx } => {
                let Ok(result) = rx.try_recv() else { return };
                let manual = *manual;
                self.app_update = AppUpdate::Idle;
                match result {
                    Ok(Some(update)) => {
                        self.settings.last_app_update_check = now_secs();
                        if manual || self.settings.skipped_version.as_deref() != Some(update.version.as_str()) {
                            self.app_update = AppUpdate::Available(update);
                        }
                    }
                    Ok(None) => {
                        self.settings.last_app_update_check = now_secs();
                        if manual {
                            self.toast(format!("Grabber is up to date: version {} is the newest.", updater::current_version()));
                        }
                    }
                    Err(e) => {
                        if manual {
                            self.toast(format!("Couldn't check for updates: {e}"));
                        } else {
                            self.last_failed_app_check = Some(Instant::now());
                        }
                    }
                }
            }
            AppUpdate::Installing { update, rx, .. } => {
                let Ok(result) = rx.try_recv() else { return };
                let update = update.clone();
                self.app_update = match result {
                    Ok(relaunch) => AppUpdate::Relaunching(relaunch),
                    Err(error) => AppUpdate::Failed { update, error },
                };
            }
            AppUpdate::Idle => self.maybe_check_app_update(ctx),
            _ => {}
        }
    }

    fn update_dialog(&mut self, ctx: &egui::Context) {
        let (update, installing, error) = match &self.app_update {
            AppUpdate::Available(u) => (u.clone(), None, None),
            AppUpdate::Installing { update, progress, .. } => (update.clone(), Some(*progress.lock().unwrap()), None),
            AppUpdate::Failed { update, error } => (update.clone(), None, Some(error.clone())),
            _ => return,
        };
        let busy = self.jobs.iter().filter(|j| j.is_running() || j.is_waiting()).count();
        #[derive(PartialEq)]
        enum Choice {
            Install,
            Skip,
            Later,
        }
        let mut choice = None;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(Margin::same(22)).corner_radius(CornerRadius::same(12));
        let response = egui::Modal::new(egui::Id::unique("app-update")).frame(frame).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.heading(format!("Grabber {} is available", update.version));
            ui.label(RichText::new(format!("You have version {}.", updater::current_version())).weak());
            if !update.notes.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("What's new").strong());
                ScrollArea::vertical().max_height(240.0).show(ui, |ui| release_notes(ui, &update.notes));
            }
            ui.add_space(6.0);
            if let Some((done, total)) = installing {
                let bar = match total {
                    Some(t) if t > 0 && done < t => egui::ProgressBar::new(done as f32 / t as f32).text(format!(
                        "Downloading the update: {} of {}",
                        util::human_bytes(done as f64),
                        util::human_bytes(t as f64)
                    )),
                    _ if done > 0 => egui::ProgressBar::new(1.0).animate(true).text("Installing…"),
                    _ => egui::ProgressBar::new(0.0).animate(true).text("Starting the download…"),
                };
                ui.add(bar.desired_height(20.0));
                return;
            }
            if let Some(error) = &error {
                ui.label(RichText::new(error).color(tone(ui, Tone::Danger)));
                ui.hyperlink_to("Download it from the website instead", updater::releases_page());
            }
            if busy > 0 {
                ui.label(
                    RichText::new(format!(
                        "Installing restarts Grabber: finish or cancel the {busy} download{} first.",
                        if busy == 1 { "" } else { "s" }
                    ))
                    .color(tone(ui, Tone::Warn)),
                );
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = if error.is_some() { "Try again" } else { "Install and relaunch" };
                if ui.add_enabled(busy == 0, primary_button(label, 14.0)).clicked() {
                    choice = Some(Choice::Install);
                }
                if ui.button("Skip this version").clicked() {
                    choice = Some(Choice::Skip);
                }
                if ui.button("Later").clicked() {
                    choice = Some(Choice::Later);
                }
            });
        });
        if installing.is_none() && choice.is_none() && response.should_close() {
            choice = Some(Choice::Later);
        }
        match choice {
            Some(Choice::Install) => self.install_app_update(ctx),
            Some(Choice::Skip) => {
                self.settings.skipped_version = Some(update.version.clone());
                self.app_update = AppUpdate::Idle;
            }
            Some(Choice::Later) => self.app_update = AppUpdate::Idle,
            None => {}
        }
    }

    // -- supported sites ----------------------------------------------------

    fn open_sites(&mut self, ctx: &egui::Context) {
        self.show_sites = true;
        if matches!(self.sites, Sites::NotLoaded | Sites::Failed(_))
            && let Some(ytdlp) = self.tools.ytdlp.clone()
        {
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            thread::spawn(move || {
                let _ = tx.send(info::list_sites(&ytdlp));
                ctx.request_repaint();
            });
            self.sites = Sites::Loading(rx);
        }
    }

    fn sites_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_sites;
        egui::Window::new("Supported sites")
            .open(&mut open)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .default_size(vec2(380.0, 520.0))
            .collapsible(false)
            .show(ctx, |ui| match &self.sites {
                Sites::NotLoaded if self.tools.ytdlp.is_none() => {
                    ui.label("Install yt-dlp first: the list comes from it.");
                }
                Sites::NotLoaded | Sites::Loading(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Asking yt-dlp…");
                    });
                }
                Sites::Failed(e) => {
                    ui.label(RichText::new(e).color(tone(ui, Tone::Danger)));
                }
                Sites::Loaded(list) => {
                    let working = list.iter().filter(|s| !s.broken).count();
                    ui.label(format!(
                        "Your yt-dlp downloads from {working} sites, and tries any other page with a video on it too."
                    ));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.sites_query)
                            .hint_text("Search, e.g. vimeo, bandcamp, twitch")
                            .desired_width(f32::INFINITY),
                    );
                    let q = self.sites_query.trim().to_lowercase();
                    let matches: Vec<&info::Site> = list
                        .iter()
                        .filter(|s| s.name.to_lowercase().contains(&q) || s.display_name().to_lowercase().contains(&q))
                        .collect();
                    if matches.is_empty() {
                        ui.label(RichText::new("No site by that name. Paste the link anyway: yt-dlp may still find the video.").weak());
                    }
                    let row_height = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
                    ScrollArea::vertical().auto_shrink(false).show_rows(ui, row_height, matches.len(), |ui, rows| {
                        for site in &matches[rows] {
                            if site.broken {
                                ui.label(RichText::new(format!("{}  (currently broken)", site.display_name())).weak());
                            } else {
                                ui.label(site.display_name());
                            }
                        }
                    });
                }
            });
        self.show_sites = open;
    }

    /// Start waiting downloads while there are free slots (oldest first).
    fn schedule(&mut self, ctx: &egui::Context) {
        let running = self.jobs.iter().filter(|j| j.is_running()).count();
        let mut free = self.settings.concurrent.max(1).saturating_sub(running);
        for job in self.jobs.iter_mut().rev() {
            if free == 0 {
                break;
            }
            if job.is_waiting() {
                job.start(ctx.clone());
                free -= 1;
            }
        }
    }

    /// When the window comes to the front with a fresh link on the clipboard
    /// and nothing typed yet, pick the link up.
    fn watch_clipboard(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let gained = focused && !self.was_focused;
        self.was_focused = focused;
        if !gained || !self.settings.watch_clipboard || !self.url_input.trim().is_empty() {
            return;
        }
        let Some(text) = read_clipboard() else { return };
        let text = text.trim().to_string();
        if text == self.last_clipboard {
            return;
        }
        self.last_clipboard = text.clone();
        if util::extract_urls(&text) == [text.clone()] {
            self.url_input = text;
            self.on_link_changed(ctx);
            self.toast("Picked up the link you copied");
        }
    }

    // -- queueing -----------------------------------------------------------

    fn add_job(&mut self, url: String, title: String, thumbnail: Option<String>, exact: Option<ExactFormat>, playlist: PlaylistChoice) {
        let Some(ytdlp) = self.tools.ytdlp.clone() else { return };
        let args = command::download_args(&url, &self.settings, &self.tools, exact.as_ref(), playlist);
        self.next_id += 1;
        let output_dir = self.settings.output_dir.clone();
        self.jobs.insert(0, Job::new(self.next_id, title, url, thumbnail, args, ytdlp, output_dir));
    }

    fn enqueue_from_input(&mut self) {
        let urls = util::extract_urls(&self.url_input);
        if urls.is_empty() {
            return;
        }
        let looked_up = match &self.fetch {
            Fetch::Ready(info) if urls.len() == 1 && info.url == urls[0] => Some(info.as_ref().clone()),
            _ => None,
        };
        if let Some(info) = looked_up {
            let exact = self.current_exact().cloned();
            let playlist = if info.is_playlist { self.playlist_choice } else { PlaylistChoice::Auto };
            if playlist == PlaylistChoice::Single {
                // The flat playlist lookup only knows the playlist's title; the
                // video's own title arrives with the first progress line.
                self.add_job(info.url.clone(), info.url.clone(), None, exact, playlist);
            } else {
                self.add_job(info.url.clone(), info.title.clone(), info.thumbnail.clone(), exact, playlist);
            }
            self.toast("Added to downloads");
        } else {
            let n = urls.len();
            for url in urls {
                self.add_job(url.clone(), url, None, None, PlaylistChoice::Auto);
            }
            self.toast(if n == 1 { "Added to downloads".to_string() } else { format!("Added {n} downloads") });
        }
        self.url_input.clear();
        self.fetch = Fetch::Idle;
        self.exact = None;
    }

    fn current_exact(&self) -> Option<&ExactFormat> {
        self.exact.as_ref().filter(|(mode, _)| *mode == self.settings.mode).map(|(_, f)| f)
    }

    fn preview_args(&self) -> Vec<String> {
        let urls = util::extract_urls(&self.url_input);
        let url = urls.first().map(String::as_str).unwrap_or("LINK");
        let playlist = match &self.fetch {
            Fetch::Ready(info) if info.is_playlist => self.playlist_choice,
            _ => PlaylistChoice::Auto,
        };
        command::download_args(url, &self.settings, &self.tools, self.current_exact(), playlist)
    }

    // -- UI -----------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("⬇").size(22.0).color(ACCENT).strong());
            ui.label(RichText::new("Grabber").size(20.0).strong());
            let sub = match (&self.tools.ytdlp_version, self.tools_checked) {
                (Some(v), _) => format!("powered by yt-dlp {v}"),
                (None, false) => "checking tools…".into(),
                (None, true) => "yt-dlp not installed".into(),
            };
            ui.label(RichText::new(sub).weak());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if self.show_settings { "✖  Close settings" } else { "⚙  Settings" };
                if ui.button(label).clicked() {
                    self.show_settings = !self.show_settings;
                }
                egui::widgets::global_theme_preference_buttons(ui);
            });
        });
    }

    fn main_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.setup_banners(ui, &ctx);
        self.link_box(ui, &ctx);
        self.preview(ui);
        self.options(ui);
        self.download_row(ui);
        ui.add_space(18.0);
        self.downloads(ui);
    }

    fn tool_progress(&self, ui: &mut egui::Ui, task: ToolTask) -> bool {
        let Some(job) = self.tool_job.as_ref().filter(|j| j.task == task) else { return false };
        let (done, total) = *job.progress.lock().unwrap();
        let bar = match total {
            Some(t) if t > 0 => egui::ProgressBar::new(done as f32 / t as f32)
                .text(format!("{} of {}", util::human_bytes(done as f64), util::human_bytes(t as f64))),
            _ => egui::ProgressBar::new(0.0).animate(true).text(task.busy_label()),
        };
        ui.add(bar.desired_height(18.0));
        true
    }

    fn setup_banners(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if !self.tools_checked {
            return;
        }
        let mut banners: Vec<(ToolTask, &str, &str, bool)> = Vec::new();
        if self.tools.ytdlp.is_none() {
            banners.push((
                ToolTask::InstallYtDlp,
                "One-time setup: yt-dlp",
                "Grabber uses yt-dlp to download from YouTube, TikTok, Vimeo, SoundCloud and over a thousand other sites. It's free and takes a few seconds to set up.",
                tools::can_install_ytdlp(),
            ));
        }
        if self.tools.ffmpeg.is_none() {
            banners.push((
                ToolTask::InstallFfmpeg,
                "FFmpeg isn't installed",
                "Without it you only get lower-quality single-file downloads, and no MP3 conversion or cover art.",
                tools::can_install_ffmpeg(),
            ));
        }
        if self.tools.deno.is_none() {
            banners.push((
                ToolTask::InstallDeno,
                "Deno isn't installed",
                "Only YouTube needs it: it now requires a JavaScript runtime, and without Deno some YouTube videos fail or only come in low quality.",
                tools::can_install_deno(),
            ));
        }
        for (task, title, body, can_install) in banners {
            if self.dismissed.contains(&task) {
                continue;
            }
            let mut start = false;
            let mut dismiss = false;
            card_with(ui, Some(Tone::Warn), |ui| {
                ui.label(RichText::new(title).strong().color(tone(ui, Tone::Warn)));
                ui.label(body);
                if !self.tool_progress(ui, task) {
                    ui.horizontal(|ui| {
                        if can_install {
                            let busy = self.tool_job.is_some();
                            if ui.add_enabled(!busy, primary_button("Set it up for me", 14.0)).clicked() {
                                start = true;
                            }
                        } else if task == ToolTask::InstallFfmpeg {
                            let (how, command) = tools::ffmpeg_manual_hint();
                            ui.label(how);
                            if let Some(command) = command {
                                ui.label(RichText::new(command).monospace());
                            }
                        } else {
                            ui.label("Install it with your package manager, then press “Check again” in Settings.");
                        }
                        if task != ToolTask::InstallYtDlp && ui.button("Not now").clicked() {
                            dismiss = true;
                        }
                    });
                }
            });
            if start {
                self.run_tool_task(task, ctx, false);
            }
            if dismiss {
                self.dismissed.push(task);
            }
        }
    }

    fn link_box(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
            ui.label(RichText::new("Paste a link").strong().size(15.0));
            let before = self.url_input.len();
            let mut changed_by_button = false;
            let mut submit = false;
            ui.horizontal(|ui| {
                let buttons_width = 190.0;
                let edit = egui::TextEdit::singleline(&mut self.url_input)
                    .hint_text("A link from YouTube, TikTok, Instagram, Vimeo, SoundCloud…  (several at once is fine)")
                    .desired_width((ui.available_width() - buttons_width).max(120.0))
                    .margin(Margin::symmetric(10, 8));
                let resp = ui.add(edit);
                if resp.changed() && self.url_input.len() >= before + 8 {
                    changed_by_button = true; // looks like a paste: look it up right away
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                if ui.button("Paste").on_hover_text("Paste from the clipboard").clicked()
                    && let Some(text) = read_clipboard()
                {
                    self.url_input = text.trim().to_string();
                    changed_by_button = true;
                }
                if !self.url_input.is_empty() && ui.button("✖").on_hover_text("Clear").clicked() {
                    self.url_input.clear();
                    self.fetch = Fetch::Idle;
                    self.exact = None;
                }
            });
            if changed_by_button || submit {
                self.on_link_changed(ctx);
            }
            if submit && let Fetch::Ready(_) = self.fetch {
                // Enter on an already looked-up link: nothing more to do, the
                // Download button is right below.
            }
            let urls = util::extract_urls(&self.url_input);
            if self.url_input.trim().is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(
                        RichText::new("Works with YouTube, TikTok, Instagram, X, Facebook, Vimeo, SoundCloud, Bandcamp, Twitch, Reddit, Bilibili, Dailymotion and")
                            .weak(),
                    );
                    if ui.link("over a thousand more sites").clicked() {
                        self.open_sites(ctx);
                    }
                });
            }
            if urls.len() > 1 {
                ui.label(RichText::new(format!("{} links found. They'll be downloaded with the options below.", urls.len())).weak());
            } else if urls.is_empty() && !self.url_input.trim().is_empty() {
                ui.label(RichText::new("That doesn't look like a link. Links start with https://").color(tone(ui, Tone::Warn)));
            }
        });
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        match &self.fetch {
            Fetch::Idle => {}
            Fetch::Loading { .. } => {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking up the link…");
                    });
                });
            }
            Fetch::Failed { error, url } => {
                let (error, url) = (error.clone(), url.clone());
                let mut retry = false;
                let settings = &mut self.settings;
                card_with(ui, Some(Tone::Danger), |ui| {
                    ui.label(RichText::new("Couldn't open this link").strong().color(tone(ui, Tone::Danger)));
                    if let Some(hint) = util::friendly_hint(&error) {
                        ui.label(hint);
                    }
                    ui.label(RichText::new(&error).small().weak());
                    if util::needs_sign_in(&error) {
                        sign_in_row(ui, settings, "fetch_sign_in");
                    }
                    if ui.button("↻  Try again").clicked() {
                        retry = true;
                    }
                });
                if retry {
                    let ctx = ui.ctx().clone();
                    self.start_fetch(url, &ctx);
                }
            }
            Fetch::Ready(info) => {
                let playlist_choice = &mut self.playlist_choice;
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        if let Some(thumb) = &info.thumbnail {
                            ui.add(egui::Image::new(thumb.as_str()).fit_to_exact_size(vec2(192.0, 108.0)).corner_radius(8));
                        }
                        ui.vertical(|ui| {
                            ui.add(egui::Label::new(RichText::new(&info.title).strong().size(16.0)).wrap());
                            let mut meta = Vec::new();
                            if let Some(u) = &info.uploader {
                                meta.push(u.clone());
                            }
                            if let Some(d) = info.duration {
                                meta.push(util::human_duration(d));
                            }
                            if let Some(site) = info.domain.as_ref().or(info.site.as_ref()) {
                                meta.push(site.clone());
                            }
                            if info.is_playlist {
                                meta.push(format!("Playlist · {} items", info.entries.len()));
                            }
                            ui.label(RichText::new(meta.join("  ·  ")).weak());
                            if info.is_playlist && util::url_has_video_id(&info.url) {
                                ui.add_space(4.0);
                                ui.label("This link is a video inside a playlist.");
                                ui.radio_value(playlist_choice, PlaylistChoice::Single, "Just this video");
                                ui.radio_value(
                                    playlist_choice,
                                    PlaylistChoice::Whole,
                                    format!("The whole playlist ({} items)", info.entries.len()),
                                );
                            }
                        });
                    });
                    if info.is_playlist && !info.entries.is_empty() {
                        egui::CollapsingHeader::new(format!("Show the {} items", info.entries.len())).show(ui, |ui| {
                            ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                                for (i, e) in info.entries.iter().enumerate() {
                                    let dur = e.duration.map(util::human_duration).unwrap_or_default();
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(format!("{:>3}.", i + 1)).monospace().weak());
                                        ui.label(&e.title);
                                        ui.label(RichText::new(dur).weak());
                                    });
                                }
                            });
                        });
                    }
                });
            }
        }
    }

    fn options(&mut self, ui: &mut egui::Ui) {
        let command_preview = command::preview(&self.preview_args());
        let info = match &self.fetch {
            Fetch::Ready(info) => Some(info.as_ref()),
            _ => None,
        };
        let settings = &mut self.settings;
        let exact = &mut self.exact;
        let auto_audio = &mut self.auto_audio;
        // SponsorBlock only knows YouTube.
        let show_sponsorblock = info.is_none_or(MediaInfo::is_youtube);
        card(ui, |ui| {
            ui.label(RichText::new("What do you want?").strong().size(15.0));
            ui.horizontal(|ui| {
                let video = segment(ui, &mut settings.mode, Mode::Video, "🎬  Video");
                let audio = segment(ui, &mut settings.mode, Mode::Audio, "🎵  Audio only");
                if video || audio {
                    *auto_audio = false;
                }
            });
            if *auto_audio && settings.mode == Mode::Audio {
                ui.label(RichText::new("This link has no video, so Audio only is selected.").weak());
            }
            ui.add_space(2.0);

            let using_exact = exact.as_ref().is_some_and(|(m, _)| *m == settings.mode);
            ui.add_enabled_ui(!using_exact, |ui| {
                egui::Grid::new("format_options").num_columns(2).spacing(vec2(14.0, 8.0)).show(ui, |ui| match settings.mode {
                    Mode::Video => {
                        let label = ui.label("Quality");
                        let max = info.and_then(MediaInfo::max_height);
                        egui::ComboBox::from_id_salt("quality")
                            .selected_text(settings::quality_label(settings.max_height))
                            .width(230.0)
                            .show_ui(ui, |ui| {
                                for q in settings::QUALITIES {
                                    // Hide resolutions above what this video offers.
                                    if let (Some(q), Some(max)) = (q, max)
                                        && q > max.max(240)
                                    {
                                        continue;
                                    }
                                    ui.selectable_value(&mut settings.max_height, q, settings::quality_label(q));
                                }
                            })
                            .response
                            .labelled_by(label.id);
                        ui.end_row();
                        let label = ui.label("File type");
                        egui::ComboBox::from_id_salt("container")
                            .selected_text(settings.container.label())
                            .width(230.0)
                            .show_ui(ui, |ui| {
                                for c in Container::ALL {
                                    ui.selectable_value(&mut settings.container, c, c.label());
                                }
                            })
                            .response
                            .labelled_by(label.id);
                        ui.end_row();
                    }
                    Mode::Audio => {
                        let label = ui.label("File type");
                        egui::ComboBox::from_id_salt("audio_format")
                            .selected_text(settings.audio_format.label())
                            .width(230.0)
                            .show_ui(ui, |ui| {
                                for f in AudioFormat::ALL {
                                    ui.selectable_value(&mut settings.audio_format, f, f.label());
                                }
                            })
                            .response
                            .labelled_by(label.id);
                        ui.end_row();
                    }
                });
            });

            ui.horizontal_wrapped(|ui| {
                if settings.mode == Mode::Video {
                    ui.checkbox(&mut settings.subtitles, "Subtitles");
                }
                ui.checkbox(&mut settings.embed_thumbnail, "Cover art").on_hover_text("Embed the thumbnail in the file");
                if show_sponsorblock {
                    ui.checkbox(&mut settings.sponsorblock, "Skip sponsors (YouTube)")
                        .on_hover_text("Cut sponsored segments out of YouTube videos, using SponsorBlock's community data");
                }
            });
            if settings.mode == Mode::Video && settings.subtitles {
                ui.horizontal(|ui| {
                    ui.label("Languages");
                    ui.add(egui::TextEdit::singleline(&mut settings.sub_langs).desired_width(120.0))
                        .on_hover_text("Comma-separated language codes, e.g. en.*,es,fr, or 'all'");
                    ui.checkbox(&mut settings.auto_subtitles, "include auto-generated");
                });
            }

            if let Some(info) = info
                && !info.formats.is_empty()
            {
                egui::CollapsingHeader::new("Advanced: choose an exact format").id_salt("exact_formats").show(ui, |ui| {
                    format_table(ui, info, settings.mode, exact);
                });
            }
            if let Some(id) = exact.as_ref().filter(|(m, _)| *m == settings.mode).map(|(_, f)| f.id.clone()) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Using exact format {id}")).color(ACCENT));
                    if ui.small_button("Use the simple choices instead").clicked() {
                        *exact = None;
                    }
                });
            }

            egui::CollapsingHeader::new("Show the yt-dlp command").id_salt("cmd_preview").show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&command_preview).monospace().small())
                        .wrap()
                        .selectable(true),
                );
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(command_preview.clone());
                }
            });
        });
    }

    fn download_row(&mut self, ui: &mut egui::Ui) {
        let urls = util::extract_urls(&self.url_input);
        let ready = self.tools.ytdlp.is_some() && !urls.is_empty();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let label = if urls.len() > 1 { format!("⬇  Download {} links", urls.len()) } else { "⬇  Download".into() };
            if ui.add_enabled(ready, primary_button(&label, 16.0).min_size(vec2(200.0, 42.0))).clicked() {
                self.enqueue_from_input();
            }
            ui.vertical(|ui| {
                ui.label(RichText::new("Saving to").small().weak());
                ui.horizontal(|ui| {
                    ui.label(self.settings.output_dir.display().to_string());
                    if ui.small_button("Change…").clicked() {
                        pick_folder(&mut self.settings.output_dir);
                    }
                });
            });
        });
    }

    fn downloads(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Downloads").strong().size(17.0));
            let active = self.jobs.iter().filter(|j| j.is_running()).count();
            let waiting = self.jobs.iter().filter(|j| j.is_waiting()).count();
            if active + waiting > 0 {
                ui.label(RichText::new(format!("{active} running · {waiting} waiting")).weak());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.jobs.iter().any(Job::is_finished) && ui.button("Clear finished").clicked() {
                    self.jobs.retain(|j| !j.is_finished());
                }
            });
        });
        if self.jobs.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Nothing here yet").size(15.0).weak());
                ui.label(RichText::new("Paste a link above and press Download.").weak());
            });
            return;
        }
        let mut actions = Vec::new();
        for job in &self.jobs {
            job_card(ui, job, &mut self.settings, &mut actions);
        }
        for action in actions {
            match action {
                JobAction::Cancel(id) => {
                    if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
                        j.cancel();
                    }
                }
                JobAction::Retry(id) => {
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
                        // With the sign-in chosen since, if any.
                        j.args = command::refresh_auth(&j.args, &self.settings);
                        j.reset();
                    }
                }
                JobAction::Remove(id) => self.jobs.retain(|j| j.id != id),
            }
        }
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.add_space(6.0);
        ui.heading("Settings");

        section(ui, "Saving");
        ui.label(RichText::new("Download folder").weak());
        ui.label(self.settings.output_dir.display().to_string());
        ui.horizontal(|ui| {
            if ui.button("Change…").clicked() {
                pick_folder(&mut self.settings.output_dir);
            }
            if ui.button("Open").clicked() {
                let _ = open::that_detached(&self.settings.output_dir);
            }
        });
        ui.label(RichText::new("File names").weak());
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.settings.filename_template).desired_width(220.0).font(egui::TextStyle::Monospace))
                .on_hover_text("A yt-dlp output template. %(title)s is the title, %(id)s the video id, %(uploader)s the channel, %(upload_date)s the date.");
            if ui.small_button("Reset").clicked() {
                self.settings.filename_template = Settings::default().filename_template;
            }
        });
        ui.checkbox(&mut self.settings.playlist_subfolder, "Put playlists in their own folder");

        let cookies_heading = section(ui, "Sign-in (cookies)");
        ui.horizontal(|ui| {
            ui.label("Sign in with");
            cookie_source_combo(ui, &mut self.settings, "settings_cookies").labelled_by(cookies_heading.id);
        });
        if self.settings.cookies_browser.is_none() && !self.settings.cookies_file.is_empty() {
            ui.label(RichText::new(&self.settings.cookies_file).small().weak());
        }
        ui.label(
            RichText::new(
                "Most videos need no login. Pick a browser where you're signed in for private, members-only or age-restricted videos, sites that need an account, or when YouTube asks to confirm you're not a bot. The cookies are read on this computer and sent only to the site you download from.",
            )
            .small()
            .weak(),
        );
        if cfg!(windows) {
            ui.label(
                RichText::new(
                    "On Windows, Chrome-based browsers (Chrome, Edge, Brave…) often refuse: they lock their cookies while open and encrypt them for themselves. Firefox works best; otherwise export a cookies.txt file with a browser extension.",
                )
                .small()
                .color(tone(ui, Tone::Warn)),
            );
        } else if cfg!(target_os = "macos") {
            ui.label(
                RichText::new("macOS may ask once to let yt-dlp read the browser's saved passwords key, or (for Safari) for Full Disk Access.")
                    .small()
                    .weak(),
            );
        }

        section(ui, "Downloads");
        ui.add(egui::Slider::new(&mut self.settings.concurrent, 1..=6).text("at the same time"));
        ui.horizontal(|ui| {
            ui.label("Speed limit");
            ui.add(egui::TextEdit::singleline(&mut self.settings.rate_limit).hint_text("e.g. 2M").desired_width(80.0))
                .on_hover_text("Bytes per second, e.g. 500K or 2M. Leave empty for no limit.");
        });
        ui.checkbox(&mut self.settings.embed_metadata, "Save title, artist and date inside the file");
        ui.checkbox(&mut self.settings.embed_chapters, "Keep chapter marks");
        ui.checkbox(&mut self.settings.watch_clipboard, "Pick up links I copy to the clipboard");

        section(ui, "Advanced");
        ui.label(RichText::new("Extra yt-dlp options").weak());
        ui.add(
            egui::TextEdit::multiline(&mut self.settings.extra_args)
                .hint_text("--proxy socks5://127.0.0.1:9050 --no-mtime")
                .font(egui::TextStyle::Monospace)
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        );
        if shlex::split(&self.settings.extra_args).is_none() {
            ui.label(RichText::new("Unbalanced quotes: these options will be ignored.").color(tone(ui, Tone::Warn)));
        }
        ui.hyperlink_to("All yt-dlp options", "https://github.com/yt-dlp/yt-dlp#usage-and-options");

        section(ui, "Tools");
        let mut recheck = false;
        let mut task = None;
        egui::Grid::new("tools_grid").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
            ui.label(RichText::new("yt-dlp").strong());
            ui.vertical(|ui| {
                match (&self.tools.ytdlp, &self.tools.ytdlp_version) {
                    (Some(path), version) => {
                        let origin = if self.tools.ytdlp_managed { "managed by Grabber" } else { "installed on your system" };
                        ui.label(format!("{} · {origin}", version.as_deref().unwrap_or("unknown version")));
                        ui.label(RichText::new(path.display().to_string()).small().weak());
                    }
                    (None, _) => {
                        ui.label(RichText::new("not found").color(tone(ui, Tone::Danger)));
                    }
                }
                ui.horizontal(|ui| {
                    let busy = self.tool_job.is_some();
                    if self.tools.ytdlp.is_some() && ui.add_enabled(!busy, egui::Button::new("Update")).clicked() {
                        task = Some(ToolTask::UpdateYtDlp);
                    }
                    if !self.tools.ytdlp_managed
                        && tools::can_install_ytdlp()
                        && ui
                            .add_enabled(!busy, egui::Button::new("Install Grabber's own copy"))
                            .on_hover_text("Download the official standalone yt-dlp into Grabber's tools folder; it can then update itself.")
                            .clicked()
                    {
                        task = Some(ToolTask::InstallYtDlp);
                    }
                });
                self.tool_progress(ui, ToolTask::UpdateYtDlp);
                self.tool_progress(ui, ToolTask::InstallYtDlp);
            });
            ui.end_row();

            for (name, found, kind, can_install) in [
                ("FFmpeg", self.tools.ffmpeg.clone(), ToolTask::InstallFfmpeg, tools::can_install_ffmpeg()),
                ("Deno", self.tools.deno.clone(), ToolTask::InstallDeno, tools::can_install_deno()),
            ] {
                ui.label(RichText::new(name).strong());
                ui.vertical(|ui| {
                    match found {
                        Some(path) => {
                            ui.label(RichText::new("✔ found").color(tone(ui, Tone::Success)));
                            ui.label(RichText::new(path.display().to_string()).small().weak());
                        }
                        None => {
                            ui.label(RichText::new("not found").color(tone(ui, Tone::Danger)));
                            if can_install {
                                if ui.add_enabled(self.tool_job.is_none(), egui::Button::new("Install")).clicked() {
                                    task = Some(kind);
                                }
                            } else if kind == ToolTask::InstallFfmpeg {
                                let (how, command) = tools::ffmpeg_manual_hint();
                                ui.label(RichText::new(format!("{how} {}", command.unwrap_or_default())).small());
                            }
                        }
                    }
                    self.tool_progress(ui, kind);
                });
                ui.end_row();
            }
        });
        ui.checkbox(&mut self.settings.auto_update, "Keep Grabber's yt-dlp up to date (checked daily)");

        ui.collapsing("Use specific programs", |ui| {
            for (label, value) in [("yt-dlp", &mut self.settings.ytdlp_path), ("FFmpeg", &mut self.settings.ffmpeg_path)] {
                ui.label(RichText::new(format!("{label} location (leave empty to find it automatically)")).weak());
                ui.horizontal(|ui| {
                    if ui.add(egui::TextEdit::singleline(value).desired_width(200.0)).lost_focus() {
                        recheck = true;
                    }
                    if ui.small_button("Browse…").clicked()
                        && let Some(file) = rfd::FileDialog::new().pick_file()
                    {
                        *value = file.display().to_string();
                        recheck = true;
                    }
                });
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Check again").clicked() {
                recheck = true;
            }
            if ui.button("Open tools folder").clicked() {
                let _ = std::fs::create_dir_all(tools::bin_dir());
                let _ = open::that_detached(tools::bin_dir());
            }
        });
        if let Some(task) = task {
            self.run_tool_task(task, ctx, false);
        }
        if recheck {
            self.detect_tools(ctx);
        }

        section(ui, "Grabber updates");
        ui.label(format!("Version {}", updater::current_version()));
        match &self.installation {
            Ok(_) => {
                ui.checkbox(&mut self.settings.check_app_updates, "Check for updates once a day");
                ui.horizontal(|ui| {
                    let checking = matches!(self.app_update, AppUpdate::Checking { .. });
                    if ui.add_enabled(!checking, egui::Button::new("Check now")).clicked() {
                        self.check_app_update(ctx, true);
                    }
                    if checking {
                        ui.spinner();
                    }
                });
            }
            Err(reason) => {
                ui.label(RichText::new(reason).small().weak());
                ui.hyperlink_to("Download the latest version", updater::releases_page());
            }
        }

        section(ui, "About");
        ui.label("Grabber is a friendly window around yt-dlp, which does the actual downloading: from YouTube and over a thousand other sites.");
        if ui.link("Supported sites").clicked() {
            self.open_sites(ctx);
        }
        ui.add_space(12.0);
    }

    fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some((msg, at)) = &self.toast else { return };
        if at.elapsed() > Duration::from_secs(5) {
            self.toast = None;
            return;
        }
        let msg = msg.clone();
        egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0)).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
                ui.label(msg);
            });
        });
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

impl eframe::App for GrabberApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        if matches!(self.app_update, AppUpdate::Relaunching(_))
            && let AppUpdate::Relaunching(relaunch) = std::mem::replace(&mut self.app_update, AppUpdate::Idle)
        {
            // Settings first: the new version reads them as it starts.
            if let Some(storage) = frame.storage_mut() {
                self.save(storage);
                storage.flush();
            }
            match relaunch.spawn() {
                Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Err(e) => self.toast(e),
            }
        }
        self.schedule(&ctx);
        self.watch_clipboard(&ctx);

        egui::Panel::top("top_bar")
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(Margin::symmetric(16, 10)))
            .show(ui, |ui| self.top_bar(ui));
        if self.show_settings {
            egui::Panel::right("settings")
                .resizable(true)
                .default_size(340.0)
                .min_size(280.0)
                .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(Margin::symmetric(14, 8)))
                .show(ui, |ui| {
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.settings_panel(ui, &ctx));
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(Margin::same(16)))
            .show(ui, |ui| {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.main_view(ui));
            });
        self.sites_window(&ctx);
        self.update_dialog(&ctx);
        self.toast_ui(&ctx);

        let busy = matches!(self.fetch, Fetch::Loading { .. })
            || self.tool_job.is_some()
            || self.jobs.iter().any(Job::is_running)
            || matches!(self.app_update, AppUpdate::Checking { .. } | AppUpdate::Installing { .. })
            || matches!(self.sites, Sites::Loading(_));
        if busy {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Don't leave yt-dlp running in the background after the window closes.
        for job in self.jobs.iter().filter(|j| j.is_running()) {
            job.cancel();
        }
    }
}

// ---------------------------------------------------------------------------
// Widgets

fn job_card(ui: &mut egui::Ui, job: &Job, settings: &mut Settings, actions: &mut Vec<JobAction>) {
    let snap = job.snapshot();
    let title = if job.title == job.url {
        snap.progress.item_title.clone().unwrap_or_else(|| job.title.clone())
    } else {
        job.title.clone()
    };
    card(ui, |ui| {
        ui.horizontal(|ui| {
            if let Some(thumb) = &job.thumbnail {
                ui.add(egui::Image::new(thumb.as_str()).fit_to_exact_size(vec2(112.0, 63.0)).corner_radius(6));
            }
            ui.vertical(|ui| {
                ui.add(egui::Label::new(RichText::new(&title).strong()).truncate());
                let (line, color) = status_line(&snap);
                let color = color.map_or(ui.visuals().weak_text_color(), |t| tone(ui, t));
                ui.label(RichText::new(line).color(color));
                let bar = |f: f32| egui::ProgressBar::new(f).desired_height(6.0).corner_radius(3);
                match &snap.status {
                    Status::Starting => {
                        ui.add(bar(0.0).animate(true));
                    }
                    Status::Downloading => {
                        ui.add(bar(snap.progress.fraction.unwrap_or(0.0)).fill(ACCENT));
                    }
                    Status::Processing(_) => {
                        ui.add(bar(1.0).animate(true).fill(ACCENT));
                    }
                    Status::Failed(e) => {
                        if let Some(hint) = util::friendly_hint(e) {
                            ui.label(hint);
                        }
                        ui.label(RichText::new(e).small().weak());
                        if util::needs_sign_in(e) {
                            sign_in_row(ui, settings, ("job_sign_in", job.id));
                        }
                    }
                    _ => {}
                }
                if snap.progress.item.is_some()
                    && matches!(snap.status, Status::Downloading | Status::Processing(_))
                    && let Some(t) = &snap.progress.item_title
                {
                    ui.label(RichText::new(t).small().weak());
                }

                ui.horizontal(|ui| {
                    match &snap.status {
                        Status::Queued | Status::Starting | Status::Downloading | Status::Processing(_) => {
                            if ui.button("Cancel").clicked() {
                                actions.push(JobAction::Cancel(job.id));
                            }
                        }
                        Status::Done => {
                            if snap.files.len() == 1 {
                                let file = &snap.files[0];
                                if ui.button("▶  Open").clicked() {
                                    let _ = open::that_detached(file);
                                }
                                if ui.button("Show in folder").clicked() {
                                    util::reveal(file);
                                }
                            } else if ui.button("Open folder").clicked() {
                                let dir = common_parent(&snap.files).unwrap_or_else(|| settings.output_dir.clone());
                                let _ = open::that_detached(dir);
                            }
                        }
                        Status::Failed(_) | Status::Cancelled => {
                            if ui.button("↻  Try again").clicked() {
                                actions.push(JobAction::Retry(job.id));
                            }
                        }
                    }
                    if job.is_finished() && ui.button("Remove").clicked() {
                        actions.push(JobAction::Remove(job.id));
                    }
                });

                if matches!(snap.status, Status::Failed(_)) || !snap.errors.is_empty() {
                    egui::CollapsingHeader::new("Details").id_salt(("job_log", job.id)).show(ui, |ui| {
                        let log = job.log_text();
                        ScrollArea::vertical().max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(&log).monospace().small()).selectable(true).wrap());
                        });
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(format!("{}\n\n{log}", command::preview(&job.args)));
                        }
                    });
                }
            });
        });
    });
}

fn status_line(snap: &Snapshot) -> (String, Option<Tone>) {
    let p = &snap.progress;
    let item = p.item.map(|(i, n)| format!("Item {i} of {n}"));
    match &snap.status {
        Status::Queued => ("Waiting for a free slot…".into(), None),
        Status::Starting => ("Starting…".into(), None),
        Status::Downloading => {
            let mut parts: Vec<String> = item.into_iter().collect();
            if let Some(s) = p.stream {
                parts.push(if s == "audio" { "Audio".into() } else { "Video".into() });
            }
            parts.push(match p.total {
                Some(t) => format!("{} of {}", util::human_bytes(p.downloaded as f64), util::human_bytes(t as f64)),
                None => util::human_bytes(p.downloaded as f64),
            });
            if let Some(f) = p.fraction {
                parts.push(format!("{:.0}%", f * 100.0));
            }
            if let Some(s) = p.speed {
                parts.push(format!("{}/s", util::human_bytes(s)));
            }
            if let Some(e) = p.eta {
                parts.push(format!("{} left", util::human_duration(e as f64)));
            }
            (parts.join("  ·  "), None)
        }
        Status::Processing(what) => (item.map(|i| format!("{i}  ·  {what}")).unwrap_or_else(|| what.clone()), None),
        Status::Done => {
            let saved = match snap.files.len() {
                0 => "Finished".to_string(),
                1 => format!("✔ Saved  ·  {}", snap.files[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                n => format!("✔ Saved {n} files"),
            };
            if snap.errors.is_empty() {
                (saved, Some(Tone::Success))
            } else {
                (format!("{saved}  ·  {} couldn't be downloaded", snap.errors.len()), Some(Tone::Warn))
            }
        }
        Status::Failed(_) => ("✖ Failed".into(), Some(Tone::Danger)),
        Status::Cancelled => ("Cancelled".into(), None),
    }
}

fn format_table(ui: &mut egui::Ui, info: &MediaInfo, mode: Mode, exact: &mut Option<(Mode, ExactFormat)>) {
    let mut list: Vec<&FormatInfo> = info
        .formats
        .iter()
        .filter(|f| match mode {
            Mode::Video => f.has_video(),
            Mode::Audio => f.has_audio() && !f.has_video(),
        })
        .collect();
    if list.is_empty() {
        list = info.formats.iter().collect();
    }
    list.reverse(); // yt-dlp lists worst first
    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
        egui::Grid::new("formats_grid").striped(true).num_columns(7).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
            for h in ["", "ID", "Kind", "Resolution", "Codec", "Size", "Note"] {
                ui.label(RichText::new(h).small().strong());
            }
            ui.end_row();
            for f in list {
                let selected = exact.as_ref().is_some_and(|(m, e)| *m == mode && e.id == f.id);
                if ui.radio(selected, "").clicked() {
                    *exact = Some((mode, ExactFormat { id: f.id.clone(), video_only: f.has_video() && !f.has_audio() }));
                }
                ui.label(RichText::new(&f.id).monospace());
                ui.label(f.kind());
                let fps = f.fps.filter(|fps| *fps > 0.0).map(|fps| format!(" {fps:.0}fps")).unwrap_or_default();
                ui.label(format!("{}{fps}", f.resolution()));
                ui.label(format!("{} ({})", f.codecs(), f.ext));
                let size = f
                    .filesize
                    .map(|s| util::human_bytes(s as f64))
                    .or_else(|| f.tbr.map(|t| format!("{t:.0} kbps")))
                    .unwrap_or_else(|| "—".into());
                ui.label(size);
                ui.label(RichText::new(f.note.clone().unwrap_or_default()).weak());
                ui.end_row();
            }
        });
    });
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    card_with(ui, None, add)
}

fn card_with<R>(ui: &mut egui::Ui, accent: Option<Tone>, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let dark = ui.visuals().dark_mode;
    let fill = if dark { Color32::from_gray(34) } else { Color32::WHITE };
    let stroke = match accent {
        Some(t) => egui::Stroke::new(1.0, tone(ui, t)),
        None => egui::Stroke::new(1.0, if dark { Color32::from_gray(48) } else { Color32::from_gray(222) }),
    };
    let inner = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(10)
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner;
    ui.add_space(10.0);
    inner
}

fn primary_button(text: &str, size: f32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).size(size).strong().color(Color32::WHITE))
        .fill(ACCENT)
        .corner_radius(CornerRadius::same(8))
}

fn segment<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, option: T, label: &str) -> bool {
    let selected = *value == option;
    let text = RichText::new(label).size(15.0);
    let button = if selected {
        egui::Button::new(text.color(Color32::WHITE)).fill(ACCENT)
    } else {
        egui::Button::new(text)
    };
    let clicked = ui.add(button.min_size(vec2(150.0, 36.0)).corner_radius(8)).clicked();
    if clicked {
        *value = option;
    }
    clicked
}

/// The release notes: CHANGELOG.md's section for the version, so a little Markdown.
fn release_notes(ui: &mut egui::Ui, notes: &str) {
    ui.spacing_mut().item_spacing.y = 3.0;
    for line in notes.lines().map(str::trim_end) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            ui.add_space(4.0);
        } else if let Some(heading) = trimmed.strip_prefix('#') {
            ui.label(RichText::new(heading.trim_start_matches('#').trim()).strong());
        } else if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            ui.horizontal_wrapped(|ui| {
                ui.label("•");
                ui.add(egui::Label::new(item.replace("**", "").replace('`', "")).wrap());
            });
        } else {
            ui.add(egui::Label::new(trimmed.replace("**", "").replace('`', "")).wrap());
        }
    }
}

/// "Sign in with: [browser]" where a download failed for want of a login.
fn sign_in_row(ui: &mut egui::Ui, settings: &mut Settings, id_salt: impl egui::AsIdSalt) {
    ui.horizontal_wrapped(|ui| {
        let label = ui.label("Sign in with");
        cookie_source_combo(ui, settings, id_salt).labelled_by(label.id);
        ui.label(RichText::new("then Try again.").weak());
    });
}

/// Where yt-dlp gets your logins from: nothing, a browser, or a cookies.txt.
fn cookie_source_combo(ui: &mut egui::Ui, settings: &mut Settings, id_salt: impl egui::AsIdSalt) -> egui::Response {
    let current = match (&settings.cookies_browser, settings.cookies_file.trim()) {
        (Some(b), _) => settings::BROWSERS
            .iter()
            .find(|(id, _)| id == b)
            .map(|(_, label)| format!("my {label} login"))
            .unwrap_or_else(|| b.clone()),
        (None, f) if !f.is_empty() => "a cookies.txt file".into(),
        _ => "no login".into(),
    };
    let mut pick_file = false;
    let response = egui::ComboBox::from_id_salt(id_salt).selected_text(current).width(200.0).show_ui(ui, |ui| {
        if ui.selectable_label(settings.cookies_browser.is_none() && settings.cookies_file.is_empty(), "no login").clicked() {
            settings.cookies_browser = None;
            settings.cookies_file.clear();
        }
        for (id, label) in settings::BROWSERS {
            ui.selectable_value(&mut settings.cookies_browser, Some(id.to_string()), format!("my {label} login"));
        }
        if ui.selectable_label(settings.cookies_browser.is_none() && !settings.cookies_file.is_empty(), "a cookies.txt file…").clicked() {
            pick_file = true;
        }
    });
    if pick_file && let Some(file) = rfd::FileDialog::new().add_filter("cookies.txt", &["txt"]).pick_file() {
        settings.cookies_browser = None;
        settings.cookies_file = file.display().to_string();
    }
    response.response
}

fn section(ui: &mut egui::Ui, title: &str) -> egui::Response {
    ui.add_space(14.0);
    let heading = ui.label(RichText::new(title).strong().size(15.0));
    ui.separator();
    heading
}

fn pick_folder(dir: &mut PathBuf) {
    if let Some(folder) = rfd::FileDialog::new().set_directory(&*dir).pick_folder() {
        *dir = folder;
    }
}

fn read_clipboard() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

fn common_parent(files: &[PathBuf]) -> Option<PathBuf> {
    let first = files.first()?.parent()?.to_path_buf();
    files.iter().all(|f| f.starts_with(&first)).then_some(first)
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Look and feel

fn setup_style(ctx: &egui::Context) {
    ctx.style_mut_of(egui::Theme::Light, |style| {
        style.visuals.extreme_bg_color = Color32::from_gray(238);
        style.visuals.panel_fill = Color32::from_gray(246);
    });
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.interact_size.y = 28.0;
        for (text_style, font) in style.text_styles.iter_mut() {
            font.size = match text_style {
                egui::TextStyle::Heading => 22.0,
                egui::TextStyle::Small => 12.0,
                egui::TextStyle::Monospace => 13.0,
                _ => 14.5,
            };
        }
        let v = &mut style.visuals;
        v.selection.bg_fill = ACCENT;
        v.hyperlink_color = ACCENT;
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(6);
        }
    });
}

/// egui's built-in fonts only cover Latin, Greek and Cyrillic. Borrow a
/// system font so Japanese, Chinese, Korean, … titles render instead of boxes.
fn setup_fonts(ctx: &egui::Context) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        for p in [
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            "/Library/Fonts/Arial Unicode.ttf",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
        ] {
            candidates.push(p.into());
        }
    } else if cfg!(windows) {
        let fonts = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
        for f in ["msyh.ttc", "YuGothR.ttc", "meiryo.ttc", "malgun.ttf"] {
            candidates.push(fonts.join(f));
        }
    } else {
        for p in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
        ] {
            candidates.push(p.into());
        }
    }
    let mut fonts = egui::FontDefinitions::default();
    if let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert("system-fallback".into(), Arc::new(egui::FontData::from_owned(bytes)));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("system-fallback".into());
        }
    }
    ctx.set_fonts(fonts);
}

/// Renders the real window off-screen into PNGs for a visual check. Needs a
/// GPU:  GRABBER_SHOTS=/some/dir cargo test ui_snapshots -- --ignored
#[cfg(test)]
mod ui_snapshots {
    use super::*;
    use crate::download::JobState;
    use crate::info::Entry;
    use egui_kittest::Harness;

    fn fmt(id: &str, ext: &str, h: Option<u32>, v: &str, a: &str, size: u64, note: &str) -> FormatInfo {
        FormatInfo {
            id: id.into(),
            ext: ext.into(),
            height: h,
            width: h.map(|h| h * 16 / 9),
            fps: h.map(|_| 30.0),
            vcodec: Some(v.into()),
            acodec: Some(a.into()),
            filesize: Some(size),
            tbr: None,
            note: Some(note.into()),
        }
    }

    fn sample_info() -> MediaInfo {
        MediaInfo {
            url: "https://www.youtube.com/watch?v=abc123&list=PL42".into(),
            title: "How a 200-year-old clock keeps perfect time — 東京の時計職人".into(),
            uploader: Some("Some Channel".into()),
            duration: Some(754.0),
            // A real thumbnail, through the app's own loader (thumbs.rs).
            thumbnail: Some("https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.jpg".into()),
            site: Some("YoutubeTab".into()),
            domain: Some("youtube.com".into()),
            is_playlist: true,
            entries: (1..=12).map(|i| Entry { title: format!("Episode {i}"), duration: Some(600.0 + i as f64) }).collect(),
            formats: vec![
                fmt("140", "m4a", None, "none", "mp4a.40.2", 12_000_000, "medium"),
                fmt("251", "webm", None, "none", "opus", 11_000_000, "medium"),
                fmt("136", "mp4", Some(720), "avc1.4d401f", "none", 60_000_000, "720p"),
                fmt("137", "mp4", Some(1080), "avc1.640028", "none", 120_000_000, "1080p"),
                fmt("313", "webm", Some(2160), "vp9", "none", 900_000_000, "2160p"),
            ],
        }
    }

    fn fake_job(id: u64, title: &str, setup: impl FnOnce(&mut JobState)) -> Job {
        let mut job = Job::new(id, title.into(), format!("https://example.com/{id}"), None, vec![], "/nonexistent/yt-dlp".into(), "/Users/you/Downloads".into());
        setup(&mut job.state.lock().unwrap());
        job.notified = true;
        job
    }

    fn save(harness: &mut Harness<'_, GrabberApp>, dir: &std::path::Path, name: &str) {
        harness.run_steps(4);
        let image = harness.render().expect("render failed (no GPU?)");
        image.save(dir.join(format!("{name}.png"))).unwrap();
    }

    #[test]
    #[ignore]
    fn ui_snapshots() {
        let dir = PathBuf::from(std::env::var("GRABBER_SHOTS").unwrap_or_else(|_| "target/ui-snapshots".into()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut harness = Harness::builder()
            .with_size(vec2(920.0, 1320.0))
            .with_pixels_per_point(1.5)
            .wgpu()
            .build_eframe(|cc| GrabberApp::new(cc));
        for _ in 0..100 {
            harness.step();
            if harness.state().tools_checked {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        harness.state_mut().settings = Settings::default();
        harness.state_mut().settings.output_dir = PathBuf::from("/Users/you/Downloads");
        save(&mut harness, &dir, "1-empty");

        // A looked-up playlist link, plus downloads in every state.
        {
            let app = harness.state_mut();
            app.url_input = sample_info().url;
            app.fetch = Fetch::Ready(Box::new(sample_info()));
            app.playlist_choice = PlaylistChoice::Single;
            app.settings.max_height = Some(1080);
            app.jobs = vec![
                fake_job(4, "Lo-fi beats to download to", |s| {
                    s.status = Status::Downloading;
                    s.progress = crate::download::Progress {
                        fraction: Some(0.42),
                        downloaded: 52_000_000,
                        total: Some(124_000_000),
                        speed: Some(3_400_000.0),
                        eta: Some(21),
                        stream: Some("video"),
                        ..Default::default()
                    };
                }),
                fake_job(3, "Conference talk: Rust in production", |s| {
                    s.status = Status::Processing("Merging video and audio…".into());
                }),
                fake_job(2, "Morning podcast #212", |s| {
                    s.status = Status::Done;
                    s.files = vec![PathBuf::from("/Users/you/Downloads/Morning podcast #212 [xyz].mp3")];
                }),
                fake_job(1, "https://www.youtube.com/watch?v=blocked", |s| {
                    let e = "[youtube] blocked: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication.";
                    s.errors = vec![e.into()];
                    s.status = Status::Failed(e.into());
                }),
            ];
        }
        for _ in 0..50 {
            harness.step();
            let loaders = harness.ctx.loaders();
            let loading = loaders.bytes.lock().iter().any(|l| l.has_pending())
                || loaders.image.lock().iter().any(|l| l.has_pending());
            if !loading {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        save(&mut harness, &dir, "2-preview-and-downloads");

        harness.state_mut().show_settings = true;
        harness.state_mut().settings.mode = Mode::Audio;
        save(&mut harness, &dir, "3-settings-audio");

        harness.ctx.set_theme(egui::Theme::Light);
        harness.state_mut().show_settings = false;
        harness.state_mut().settings.mode = Mode::Video;
        save(&mut harness, &dir, "4-light");

        // Tool setup banners as a first-time user without yt-dlp would see them.
        {
            let app = harness.state_mut();
            app.tools = Tools::default();
            app.jobs.clear();
            app.fetch = Fetch::Idle;
            app.url_input.clear();
        }
        save(&mut harness, &dir, "5-first-run");

        // Back to dark, with yt-dlp: a link that needs a login.
        harness.ctx.set_theme(egui::Theme::Dark);
        {
            let app = harness.state_mut();
            app.tools = Tools { ytdlp: Some("/usr/local/bin/yt-dlp".into()), ytdlp_version: Some("2026.12.12".into()), ..Tools::default() };
            app.url_input = "https://www.instagram.com/p/private-post/".into();
            app.fetch = Fetch::Failed {
                url: app.url_input.clone(),
                error: "ERROR: [Instagram] private-post: Requested content is not available, rate-limit reached or login required. Use --cookies, --cookies-from-browser, --username and --password, --netrc-cmd, or --netrc (instagram) to provide account credentials".into(),
            };
        }
        save(&mut harness, &dir, "6-needs-login");

        // An audio-only site: switches to Audio, no SponsorBlock.
        {
            let app = harness.state_mut();
            let mut info = sample_info();
            info.url = "https://soundcloud.com/artist/track".into();
            info.title = "Night drive (extended mix)".into();
            info.site = Some("Soundcloud".into());
            info.domain = Some("soundcloud.com".into());
            info.is_playlist = false;
            info.entries.clear();
            info.formats.retain(|f| f.height.is_none());
            app.url_input = info.url.clone();
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(info)).unwrap();
            app.fetch = Fetch::Loading { url: app.url_input.clone(), rx };
        }
        save(&mut harness, &dir, "7-audio-only-site");
        assert_eq!(harness.state().settings.mode, Mode::Audio);

        // The supported sites window.
        {
            let app = harness.state_mut();
            app.fetch = Fetch::Idle;
            app.url_input.clear();
            app.settings.mode = Mode::Video;
            app.sites = Sites::Loaded(crate::info::parse_sites(
                "Bandcamp\nbandcamp:album\nBilibili\nDailymotion\nFacebook\nInstagram\nNebula (CURRENTLY BROKEN)\nReddit\nSoundcloud\nTikTok\nTwitch:vod\ntwitter\nVimeo\nyoutube\nyoutube:tab\n",
            ));
            app.show_sites = true;
        }
        save(&mut harness, &dir, "8-supported-sites");

        // Grabber's own update.
        {
            let app = harness.state_mut();
            app.show_sites = false;
            app.app_update = AppUpdate::Available(Update {
                version: "0.2.0".into(),
                notes: "### Added\n- Download whole channels.\n- Supported sites list.\n\n### Fixed\n- Instagram links that needed a login.".into(),
                url: "https://example.com/Grabber.app.tar.gz".into(),
                signature: String::new(),
                installation: updater::Installation { kind: updater::Installer::MacApp, path: "/Applications/Grabber.app".into() },
            });
        }
        save(&mut harness, &dir, "9-update-available");
    }
}
