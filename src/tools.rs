//! Finding and installing the helper programs: yt-dlp itself, FFmpeg (merging
//! and conversion) and Deno (the JavaScript runtime YouTube now requires).
//!
//! Installed copies live in the app's own data folder, so nothing needs admin
//! rights and nothing touches the system PATH.

use crate::util;
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub type Progress<'a> = &'a (dyn Fn(u64, Option<u64>) + Sync);

pub fn data_dir() -> PathBuf {
    directories::ProjectDirs::from("app", "Grabber", "Grabber")
        .map(|d| d.data_local_dir().to_path_buf())
        .unwrap_or_else(|| env::temp_dir().join("grabber"))
}

pub fn bin_dir() -> PathBuf {
    data_dir().join("bin")
}

pub fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// Where to look for tools. Our own folder first, then PATH, then the usual
/// install locations: apps started from Finder or a desktop launcher often
/// don't inherit the shell's PATH.
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![bin_dir()];
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/snap/bin"] {
        dirs.push(PathBuf::from(d));
    }
    if let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".deno/bin"));
        dirs.push(home.join("bin"));
    }
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("WinGet").join("Links"));
    }
    dirs
}

pub fn find_tool(base: &str) -> Option<PathBuf> {
    let name = exe_name(base);
    search_dirs().into_iter().map(|d| d.join(&name)).find(|p| p.is_file())
}

#[derive(Clone, Default, Debug)]
pub struct Tools {
    pub ytdlp: Option<PathBuf>,
    pub ytdlp_version: Option<String>,
    /// True when yt-dlp is our own downloaded copy (so we may self-update it).
    pub ytdlp_managed: bool,
    pub ffmpeg: Option<PathBuf>,
    pub deno: Option<PathBuf>,
}

impl Tools {
    /// Slow-ish (runs `yt-dlp --version`): call it off the UI thread.
    pub fn detect(custom_ytdlp: &str, custom_ffmpeg: &str) -> Tools {
        let custom = |s: &str| {
            let s = s.trim();
            (!s.is_empty()).then(|| PathBuf::from(s)).filter(|p| p.exists())
        };
        let ytdlp = custom(custom_ytdlp).or_else(|| find_tool("yt-dlp"));
        let ytdlp_version = ytdlp.as_deref().and_then(version_of);
        let ytdlp_managed = ytdlp.as_ref().is_some_and(|p| p.starts_with(bin_dir()));
        Tools {
            ytdlp,
            ytdlp_version,
            ytdlp_managed,
            ffmpeg: custom(custom_ffmpeg).or_else(|| find_tool("ffmpeg")),
            deno: find_tool("deno"),
        }
    }
}

fn version_of(path: &Path) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.arg("--version");
    util::configure(&mut cmd);
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|v| !v.is_empty())
}

// ---------------------------------------------------------------------------
// Installing

fn ytdlp_asset() -> Option<&'static str> {
    Some(match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => "yt-dlp.exe",
        ("windows", "aarch64") => "yt-dlp_arm64.exe",
        ("windows", "x86") => "yt-dlp_x86.exe",
        ("macos", _) => "yt-dlp_macos",
        ("linux", "x86_64") if cfg!(target_env = "musl") => "yt-dlp_musllinux",
        ("linux", "aarch64") if cfg!(target_env = "musl") => "yt-dlp_musllinux_aarch64",
        ("linux", "x86_64") => "yt-dlp_linux",
        ("linux", "aarch64") => "yt-dlp_linux_aarch64",
        _ => return None,
    })
}

fn deno_asset() -> Option<&'static str> {
    Some(match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => "deno-x86_64-pc-windows-msvc.zip",
        ("windows", "aarch64") => "deno-aarch64-pc-windows-msvc.zip",
        ("macos", "x86_64") => "deno-x86_64-apple-darwin.zip",
        ("macos", "aarch64") => "deno-aarch64-apple-darwin.zip",
        ("linux", "x86_64") => "deno-x86_64-unknown-linux-gnu.zip",
        ("linux", "aarch64") => "deno-aarch64-unknown-linux-gnu.zip",
        _ => return None,
    })
}

/// yt-dlp's own FFmpeg builds. Only offered on Windows: Linux and macOS users
/// get FFmpeg from their package manager.
fn ffmpeg_asset() -> Option<&'static str> {
    Some(match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => "ffmpeg-master-latest-win64-gpl.zip",
        ("windows", "aarch64") => "ffmpeg-master-latest-winarm64-gpl.zip",
        ("windows", "x86") => "ffmpeg-master-latest-win32-gpl.zip",
        _ => return None,
    })
}

pub fn can_install_ytdlp() -> bool {
    ytdlp_asset().is_some()
}
pub fn can_install_deno() -> bool {
    deno_asset().is_some()
}
pub fn can_install_ffmpeg() -> bool {
    ffmpeg_asset().is_some()
}

/// How to get FFmpeg where we can't install it ourselves: (advice, command).
pub fn ffmpeg_manual_hint() -> (&'static str, Option<&'static str>) {
    match env::consts::OS {
        "macos" => ("Install it with Homebrew:", Some("brew install ffmpeg")),
        "linux" => ("Install it with your package manager, for example:", Some("sudo apt install ffmpeg")),
        _ => ("Download FFmpeg and set its location in Settings.", None),
    }
}

fn io_err(context: &str) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{context}: {e}")
}

fn download_to(url: &str, dest: &Path, progress: Progress) -> Result<(), String> {
    let mut resp = crate::util::http().get(url)
        .call()
        .map_err(|e| format!("Download failed ({url}): {e}"))?;
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let mut reader = resp.body_mut().as_reader();
    let mut file = fs::File::create(dest).map_err(io_err("Can't create file"))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(io_err("Download interrupted"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(io_err("Can't write file"))?;
        done += n as u64;
        progress(done, total);
    }
    file.flush().map_err(io_err("Can't write file"))?;
    if let Some(total) = total
        && done != total
    {
        return Err(format!("Download incomplete ({done} of {total} bytes). Please try again."));
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(io_err("Can't read download"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(io_err("Can't read download"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(io_err("Can't mark as executable"))?;
    }
    let _ = path;
    Ok(())
}

/// Download the official standalone yt-dlp, check it against the release's
/// SHA2-256SUMS, and put it in our bin folder.
pub fn install_ytdlp(progress: Progress) -> Result<PathBuf, String> {
    let asset = ytdlp_asset().ok_or("There's no ready-made yt-dlp for this system. Install it with your package manager.")?;
    let base = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
    fs::create_dir_all(bin_dir()).map_err(io_err("Can't create the tools folder"))?;
    let dest = bin_dir().join(exe_name("yt-dlp"));
    let tmp = bin_dir().join("yt-dlp.download");
    download_to(&format!("{base}/{asset}"), &tmp, progress)?;

    let sums = crate::util::http().get(&format!("{base}/SHA2-256SUMS"))
        .call()
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| format!("Couldn't fetch the checksum list: {e}"))?;
    let expected = sums
        .lines()
        .find_map(|line| {
            let (hash, name) = line.trim().split_once(char::is_whitespace)?;
            (name.trim().trim_start_matches('*') == asset).then(|| hash.to_lowercase())
        })
        .ok_or("The checksum list doesn't mention this download.")?;
    if sha256_file(&tmp)? != expected {
        let _ = fs::remove_file(&tmp);
        return Err("The download was corrupted (checksum mismatch). Please try again.".into());
    }
    make_executable(&tmp)?;
    fs::rename(&tmp, &dest).map_err(io_err("Can't replace yt-dlp (is a download still running?)"))?;
    Ok(dest)
}

pub fn install_deno(progress: Progress) -> Result<PathBuf, String> {
    let asset = deno_asset().ok_or("There's no ready-made Deno for this system.")?;
    fs::create_dir_all(bin_dir()).map_err(io_err("Can't create the tools folder"))?;
    let zip = bin_dir().join("deno.zip.download");
    download_to(&format!("https://github.com/denoland/deno/releases/latest/download/{asset}"), &zip, progress)?;
    let dest = bin_dir().join(exe_name("deno"));
    let result = extract_from_zip(&zip, &[(exe_name("deno"), dest.clone())]);
    let _ = fs::remove_file(&zip);
    result.map(|_| dest)
}

pub fn install_ffmpeg(progress: Progress) -> Result<PathBuf, String> {
    let asset = ffmpeg_asset().ok_or("There's no ready-made FFmpeg download for this system.")?;
    fs::create_dir_all(bin_dir()).map_err(io_err("Can't create the tools folder"))?;
    let zip = bin_dir().join("ffmpeg.zip.download");
    download_to(
        &format!("https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/{asset}"),
        &zip,
        progress,
    )?;
    let ffmpeg = bin_dir().join(exe_name("ffmpeg"));
    let ffprobe = bin_dir().join(exe_name("ffprobe"));
    let result = extract_from_zip(&zip, &[(exe_name("ffmpeg"), ffmpeg.clone()), (exe_name("ffprobe"), ffprobe)]);
    let _ = fs::remove_file(&zip);
    result.map(|_| ffmpeg)
}

/// Extract the entries whose file name (last path component) matches.
fn extract_from_zip(zip_path: &Path, wanted: &[(String, PathBuf)]) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(io_err("Can't open the download"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("The download isn't a valid archive: {e}"))?;
    let mut found = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("Broken archive: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().map(|n| n.rsplit('/').next().unwrap_or_default().to_string()).unwrap_or_default();
        let Some((_, dest)) = wanted.iter().find(|(w, _)| *w == name) else { continue };
        let tmp = dest.with_extension("partial");
        let mut out = fs::File::create(&tmp).map_err(io_err("Can't write file"))?;
        std::io::copy(&mut entry, &mut out).map_err(io_err("Can't extract file"))?;
        drop(out);
        make_executable(&tmp)?;
        fs::rename(&tmp, dest).map_err(io_err("Can't install file (is it in use?)"))?;
        found += 1;
    }
    if found < wanted.len() {
        return Err("The archive didn't contain the expected program.".into());
    }
    Ok(())
}

/// Run `yt-dlp -U`. Returns the human-readable outcome.
pub fn update_ytdlp(ytdlp: &Path) -> Result<String, String> {
    let mut cmd = Command::new(ytdlp);
    cmd.arg("-U");
    util::configure(&mut cmd);
    let out = cmd.output().map_err(|e| format!("Couldn't run yt-dlp: {e}"))?;
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let summary = text
        .lines()
        .map(str::trim)
        .rev()
        .find(|l| !l.is_empty() && !l.starts_with("Current version") && !l.starts_with("Latest version"))
        .unwrap_or("Done")
        .trim_start_matches("ERROR:")
        .trim()
        .to_string();
    if out.status.success() { Ok(summary) } else { Err(summary) }
}
