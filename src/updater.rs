//! Grabber updating itself, the way MagnetCut does (docs/RELEASING.md).
//!
//! Once a day, unless that's turned off in Settings, and whenever someone
//! clicks "Check now", the app reads `latest.json` from the latest *published*
//! GitHub release. The feed is only a hint: an update installs only if it
//! carries a minisign signature made with the project's private key, whose
//! public half is built into the app (packaging/updater.pub). Whoever controls
//! the feed can't get anything else installed.
//!
//! `latest.json` is in the format of Tauri's updater (and cargo-packager's),
//! so the same release tooling signs and describes it:
//!
//! ```json
//! { "version": "0.2.0", "notes": "…", "pub_date": "2026-12-16T10:00:00Z",
//!   "platforms": { "darwin-aarch64": { "url": "…app.tar.gz", "signature": "…" },
//!                  "windows-x86_64-msi": { … }, "linux-x86_64-deb": { … }, … } }
//! ```
//!
//! Each copy takes the kind of update it was installed from: it looks for
//! `{os}-{arch}-{installer}` first, then `{os}-{arch}` (which is the NSIS,
//! AppImage or macOS app update), so a copy installed from the .msi updates
//! from the .msi.

use base64::Engine;
use serde::Deserialize;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The public key every update must be signed with, as
/// `cargo packager signer generate` prints it. A test build can be given
/// another one at compile time (never at run time).
const PUBLIC_KEY: &str = match option_env!("GRABBER_UPDATER_PUBKEY") {
    Some(key) => key,
    None => include_str!("../packaging/updater.pub"),
};

/// Same for the feed: the latest release's latest.json, unless a test build
/// was compiled with another.
pub fn feed_url() -> String {
    match option_env!("GRABBER_UPDATE_FEED") {
        Some(url) => url.to_string(),
        // releases_page() ends in /releases already.
        None => format!("{}/latest/download/latest.json", releases_page()),
    }
}

/// Where people can download a release by hand.
pub fn releases_page() -> String {
    format!("{}/releases", env!("CARGO_PKG_REPOSITORY").trim_end_matches('/'))
        .replace("/releases/releases", "/releases")
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// How this copy was installed, which decides how it updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installer {
    /// macOS: the app bundle, from the disk image.
    MacApp,
    /// Windows: the NSIS setup.exe (per-user install, no admin prompt).
    Nsis,
    /// Windows: the .msi.
    Msi,
    /// Linux: the AppImage, replaced in place.
    AppImage,
    /// Linux: the .deb, installed with the administrator password (pkexec).
    Deb,
}

impl Installer {
    fn suffix(self) -> Option<&'static str> {
        match self {
            Installer::MacApp => None,
            Installer::Nsis => Some("nsis"),
            Installer::Msi => Some("msi"),
            Installer::AppImage => Some("appimage"),
            Installer::Deb => Some("deb"),
        }
    }

    /// Whether the plain `{os}-{arch}` entry is this kind of update.
    fn is_default(self) -> bool {
        matches!(self, Installer::MacApp | Installer::Nsis | Installer::AppImage)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Installation {
    pub kind: Installer,
    /// The app bundle (macOS), the AppImage, or the executable.
    pub path: PathBuf,
}

/// This copy's installation, or why it can't update itself.
pub fn installation() -> Result<Installation, String> {
    if !cfg!(feature = "updater") {
        return Err("This edition of Grabber is updated by your package manager or app store.".into());
    }
    if PUBLIC_KEY.trim().is_empty() {
        return Err("This build has no update key, so it can't update itself (a development build?).".into());
    }
    let exe = env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| format!("Can't tell where Grabber is installed: {e}"))?;
    detect(&exe).ok_or_else(|| {
        format!(
            "This copy of Grabber wasn't installed with one of its installers, so it can't update itself. New versions are at {}",
            releases_page()
        )
    })
}

fn detect(exe: &Path) -> Option<Installation> {
    if cfg!(target_os = "macos") {
        // …/Grabber.app/Contents/MacOS/grabber
        let app = exe.parent()?.parent()?.parent()?;
        let is_bundle = app.extension().is_some_and(|e| e == "app")
            && exe.parent()?.file_name()? == "MacOS"
            && exe.parent()?.parent()?.file_name()? == "Contents";
        return is_bundle.then(|| Installation { kind: Installer::MacApp, path: app.to_path_buf() });
    }
    if cfg!(windows) {
        let dir = exe.parent()?;
        // The NSIS installer leaves its uninstaller next to the app; the MSI doesn't.
        if dir.join("uninstall.exe").is_file() {
            return Some(Installation { kind: Installer::Nsis, path: exe.to_path_buf() });
        }
        let program_files = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
            .iter()
            .filter_map(env::var_os)
            .map(PathBuf::from);
        for root in program_files {
            if root.canonicalize().is_ok_and(|root| exe.starts_with(root)) {
                return Some(Installation { kind: Installer::Msi, path: exe.to_path_buf() });
            }
        }
        return None;
    }
    // Linux and other Unixes.
    if let Some(appimage) = env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(Installation { kind: Installer::AppImage, path: appimage });
    }
    let owned_by_dpkg = Command::new("dpkg-query")
        .arg("-S")
        .arg(exe)
        .output()
        .is_ok_and(|o| o.status.success());
    owned_by_dpkg.then(|| Installation { kind: Installer::Deb, path: exe.to_path_buf() })
}

/// The `latest.json` keys this installation accepts, best first.
pub fn platform_keys(kind: Installer, os: &str, arch: &str) -> Vec<String> {
    let os = if os == "macos" { "darwin" } else { os };
    let mut keys = Vec::new();
    if let Some(suffix) = kind.suffix() {
        keys.push(format!("{os}-{arch}-{suffix}"));
    }
    if kind.is_default() {
        keys.push(format!("{os}-{arch}"));
    }
    keys
}

#[derive(Deserialize, Debug)]
struct Feed {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    platforms: HashMap<String, Platform>,
}

#[derive(Deserialize, Debug, Clone)]
struct Platform {
    url: String,
    signature: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    pub notes: String,
    pub url: String,
    pub signature: String,
    pub installation: Installation,
}

/// Ask the feed whether there's a newer version for this installation.
pub fn check() -> Result<Option<Update>, String> {
    let installation = installation()?;
    select(&fetch_feed()?, installation, current_version(), env::consts::OS, env::consts::ARCH)
}

fn fetch_feed() -> Result<String, String> {
    crate::util::http()
        .get(&feed_url())
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(1024 * 1024).read_to_string())
        .map_err(|e| format!("Couldn't reach the update feed: {e}"))
}

fn parse_version(v: &str) -> Result<semver::Version, String> {
    semver::Version::parse(v.trim().trim_start_matches('v')).map_err(|e| format!("Bad version “{v}”: {e}"))
}

pub(crate) fn select(json: &str, installation: Installation, current: &str, os: &str, arch: &str) -> Result<Option<Update>, String> {
    let feed: Feed = serde_json::from_str(json).map_err(|e| format!("The update feed is malformed: {e}"))?;
    if parse_version(&feed.version)? <= parse_version(current)? {
        return Ok(None);
    }
    let keys = platform_keys(installation.kind, os, arch);
    let platform = keys
        .iter()
        .find_map(|k| feed.platforms.get(k))
        .ok_or_else(|| format!("Version {} has no update for this system ({}).", feed.version, keys.join(" or ")))?;
    Ok(Some(Update {
        version: feed.version.trim_start_matches('v').to_string(),
        notes: feed.notes.unwrap_or_default().trim().to_string(),
        url: platform.url.clone(),
        signature: platform.signature.clone(),
        installation,
    }))
}

/// Check `data` against a signature, both in the updater's format: base64 of
/// minisign's own text files. Returns the signature's trusted comment, which
/// the signature covers too.
pub fn verify(data: &[u8], signature_b64: &str, public_key_b64: &str) -> Result<String, String> {
    let text = |b64: &str, what: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| format!("The {what} isn't in the updater's format."))
    };
    let key = minisign_verify::PublicKey::decode(&text(public_key_b64, "public key")?)
        .map_err(|e| format!("Grabber's update key is invalid: {e}"))?;
    let signature = minisign_verify::Signature::decode(&text(signature_b64, "update's signature")?)
        .map_err(|e| format!("The update's signature is invalid: {e}"))?;
    // Legacy (not prehashed) signatures too, as Tauri's updater accepts.
    key.verify(data, &signature, true)
        .map_err(|_| "The update isn't signed with Grabber's key, so it wasn't installed.".to_string())?;
    Ok(signature.trusted_comment().to_string())
}

/// The feed's version isn't signed, but the file's name is: the signature's
/// trusted comment names the file it was made for ("timestamp:…\tfile:
/// grabber_0.2.0_x64-setup.exe"), version included. So an old, genuinely
/// signed release offered as a new version is refused, not installed over a
/// newer one.
pub(crate) fn check_signed_name(trusted_comment: &str, url: &str, version: &str) -> Result<(), String> {
    let signed = trusted_comment.split('\t').find_map(|f| f.strip_prefix("file:")).unwrap_or_default();
    if signed.is_empty() || signed != file_name(url) || !signed.contains(&format!("_{version}_")) {
        return Err(format!(
            "The update's signature is for “{signed}”, not for version {version}, so it wasn't installed."
        ));
    }
    Ok(())
}

/// What starts the new version once the old one has quit.
#[derive(Debug)]
pub enum Relaunch {
    /// macOS: `open -n` the replaced bundle.
    OpenApp(PathBuf),
    /// Linux: run the new executable.
    Exec(PathBuf),
    /// Windows: an installer that replaces this copy, then starts it.
    Installer { program: PathBuf, args: Vec<String> },
}

impl Relaunch {
    pub fn spawn(&self) -> Result<(), String> {
        let mut cmd = match self {
            Relaunch::OpenApp(app) => {
                let mut c = Command::new("/usr/bin/open");
                c.arg("-n").arg(app);
                c
            }
            Relaunch::Exec(exe) => Command::new(exe),
            Relaunch::Installer { program, args } => {
                let mut c = Command::new(program);
                c.args(args);
                c
            }
        };
        crate::util::configure(&mut cmd);
        cmd.spawn().map(|_| ()).map_err(|e| format!("Couldn't start the new version: {e}"))
    }
}

/// Download the update and check its signature; then install what can be
/// installed while running. Returns what to start after quitting.
pub fn download_and_install(update: &Update, progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<Relaunch, String> {
    let bytes = download(&update.url, progress)?;
    let trusted_comment = verify(&bytes, &update.signature, PUBLIC_KEY)?;
    check_signed_name(&trusted_comment, &update.url, &update.version)?;
    install(&update.installation, &file_name(&update.url), &bytes)
}

fn file_name(url: &str) -> String {
    url.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("grabber-update").to_string()
}

fn download(url: &str, progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<Vec<u8>, String> {
    const MAX: u64 = 512 * 1024 * 1024;
    let mut resp = crate::util::http().get(url)
        .call()
        .map_err(|e| format!("Couldn't download the update: {e}"))?;
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let mut reader = resp.body_mut().with_config().limit(MAX).reader();
    let mut bytes = Vec::with_capacity(total.unwrap_or(0).min(MAX) as usize);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("The update's download broke off: {e}"))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        progress(bytes.len() as u64, total);
    }
    Ok(bytes)
}

pub(crate) fn install(installation: &Installation, file_name: &str, bytes: &[u8]) -> Result<Relaunch, String> {
    match installation.kind {
        Installer::MacApp => {
            install_app_bundle(&installation.path, bytes)?;
            Ok(Relaunch::OpenApp(installation.path.clone()))
        }
        Installer::Nsis => {
            let setup = save_privately(file_name, bytes)?;
            // The installer's passive mode, then it starts the app again (/R).
            Ok(Relaunch::Installer { program: setup, args: vec!["/P".into(), "/R".into()] })
        }
        Installer::Msi => {
            let msi = save_privately(file_name, bytes)?;
            // msiexec has no "start it afterwards" for this package: PowerShell
            // waits for it, then starts the app.
            let quote = |p: &Path| p.display().to_string().replace('\'', "''");
            let script = format!(
                "Start-Process msiexec.exe -ArgumentList @('/i', '\"{}\"', '/passive') -Wait; Start-Process '{}'",
                quote(&msi),
                quote(&installation.path)
            );
            let system_root = env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
            Ok(Relaunch::Installer {
                program: PathBuf::from(system_root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe"),
                args: vec!["-NoProfile".into(), "-WindowStyle".into(), "Hidden".into(), "-Command".into(), script],
            })
        }
        Installer::AppImage => {
            replace_file(&installation.path, bytes)?;
            Ok(Relaunch::Exec(installation.path.clone()))
        }
        Installer::Deb => {
            let deb = save_privately(file_name, bytes)?;
            let status = Command::new("pkexec")
                .arg("dpkg")
                .arg("-i")
                .arg(&deb)
                .status()
                .map_err(|e| format!("Couldn't ask for the administrator password (pkexec): {e}"))?;
            let _ = fs::remove_file(&deb);
            if !status.success() {
                return Err("The update wasn't installed (the administrator password was refused, or dpkg failed).".into());
            }
            Ok(Relaunch::Exec(installation.path.clone()))
        }
    }
}

/// A folder of our own, made fresh: it fails if anything is already there,
/// and on Unix only this user may enter it.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(dir)
    }
    // Windows: the user's own data folder is private to them already.
    #[cfg(not(unix))]
    {
        fs::DirBuilder::new().create(dir)
    }
}

/// The verified update, saved where only this user can write: a fresh folder
/// in Grabber's data folder, not the shared temporary folder, where someone
/// else could swap the file before the installer, which may run as
/// administrator (the .deb's pkexec, the .msi), opens it.
fn save_privately(file_name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("Can't save the update: {e}");
    let data = crate::tools::data_dir();
    fs::create_dir_all(&data).map_err(fail)?;
    let dir = data.join("update");
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(fail(e)),
    }
    create_private_dir(&dir).map_err(fail)?;
    let path = dir.join(file_name.replace(['/', '\\'], "_"));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(fail)?;
    file.write_all(bytes).and_then(|()| file.sync_all()).map_err(fail)?;
    Ok(path)
}

/// Replace a file atomically: write next to it, then rename over it.
fn replace_file(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = target.with_extension("update");
    fs::write(&tmp, bytes).map_err(|e| format!("Can't write the update next to {}: {e}", target.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Can't replace {}: {e}", target.display())
    })
}

/// macOS: unpack the new bundle beside the old one (same volume, so renames
/// are atomic), swap them, and only then delete the old one. On any failure
/// the old bundle is put back.
pub(crate) fn install_app_bundle(app: &Path, tar_gz: &[u8]) -> Result<(), String> {
    let parent = app.parent().ok_or("The app has no folder")?;
    let stage = parent.join(format!(".grabber-update-{}", std::process::id()));
    let cant_write = |e: std::io::Error| {
        format!(
            "Grabber can't replace itself in {} ({e}). Download the new version from {}",
            parent.display(),
            releases_page()
        )
    };
    let _ = fs::remove_dir_all(&stage);
    create_private_dir(&stage).map_err(cant_write)?;
    let cleanup = |stage: &Path| {
        let _ = fs::remove_dir_all(stage);
    };

    let archive = stage.join("update.tar.gz");
    if let Err(e) = fs::write(&archive, tar_gz) {
        cleanup(&stage);
        return Err(cant_write(e));
    }
    let unpacked = Command::new("/usr/bin/tar").arg("-xzf").arg(&archive).arg("-C").arg(&stage).status();
    if !unpacked.is_ok_and(|s| s.success()) {
        cleanup(&stage);
        return Err("The update couldn't be unpacked.".into());
    }
    let new_app = fs::read_dir(&stage)
        .ok()
        .and_then(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "app") && p.join("Contents/MacOS").is_dir())
        });
    let Some(new_app) = new_app else {
        cleanup(&stage);
        return Err("The update doesn't contain an app.".into());
    };

    let backup = stage.join("previous.app");
    if let Err(e) = fs::rename(app, &backup) {
        cleanup(&stage);
        return Err(cant_write(e));
    }
    if let Err(e) = fs::rename(&new_app, app) {
        let _ = fs::rename(&backup, app);
        cleanup(&stage);
        return Err(cant_write(e));
    }
    cleanup(&stage);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A throwaway key made for these tests with `cargo packager signer
    // generate`; it signs nothing else. The real key is packaging/updater.pub.
    const TEST_PUBKEY: &str = include_str!("../tests/fixtures/test-updater.pub");
    const TEST_SIGNED: &[u8] = include_bytes!("../tests/fixtures/signed.txt");
    const TEST_SIGNATURE: &str = include_str!("../tests/fixtures/signed.txt.sig");

    fn feed() -> String {
        serde_json::json!({
            "version": "v0.2.0",
            "notes": "  New things  ",
            "pub_date": "2026-12-16T10:00:00Z",
            "platforms": {
                "darwin-aarch64": {"url": "https://x.test/Grabber_0.2.0_universal.app.tar.gz", "signature": "mac"},
                "windows-x86_64": {"url": "https://x.test/grabber_0.2.0_x64-setup.exe", "signature": "nsis"},
                "windows-x86_64-nsis": {"url": "https://x.test/grabber_0.2.0_x64-setup.exe", "signature": "nsis"},
                "windows-x86_64-msi": {"url": "https://x.test/grabber_0.2.0_x64_en-US.msi", "signature": "msi"},
                "linux-x86_64": {"url": "https://x.test/grabber_0.2.0_x86_64.AppImage", "signature": "appimage"}
            }
        })
        .to_string()
    }

    fn at(kind: Installer) -> Installation {
        Installation { kind, path: PathBuf::from("/x") }
    }

    #[test]
    fn picks_the_entry_for_the_installer_it_came_from() {
        let mac = select(&feed(), at(Installer::MacApp), "0.1.0", "macos", "aarch64").unwrap().unwrap();
        assert_eq!((mac.version.as_str(), mac.signature.as_str(), mac.notes.as_str()), ("0.2.0", "mac", "New things"));
        let msi = select(&feed(), at(Installer::Msi), "0.1.0", "windows", "x86_64").unwrap().unwrap();
        assert_eq!(msi.signature, "msi");
        let nsis = select(&feed(), at(Installer::Nsis), "0.1.0", "windows", "x86_64").unwrap().unwrap();
        assert_eq!(nsis.signature, "nsis");
        let appimage = select(&feed(), at(Installer::AppImage), "0.1.0", "linux", "x86_64").unwrap().unwrap();
        assert_eq!(appimage.signature, "appimage");
    }

    #[test]
    fn never_crosses_installer_kinds() {
        // No .deb in this feed: the AppImage (the plain linux entry) isn't for a deb install.
        let err = select(&feed(), at(Installer::Deb), "0.1.0", "linux", "x86_64").unwrap_err();
        assert!(err.contains("linux-x86_64-deb"), "{err}");
        // And an Intel Mac doesn't take the Apple silicon entry.
        assert!(select(&feed(), at(Installer::MacApp), "0.1.0", "macos", "x86_64").is_err());
    }

    #[test]
    fn same_or_older_is_up_to_date() {
        assert_eq!(select(&feed(), at(Installer::MacApp), "0.2.0", "macos", "aarch64").unwrap(), None);
        assert_eq!(select(&feed(), at(Installer::MacApp), "0.10.0", "macos", "aarch64").unwrap(), None);
        assert!(select(&feed(), at(Installer::MacApp), "0.2.0-beta.1", "macos", "aarch64").unwrap().is_some());
    }

    #[test]
    fn accepts_only_what_the_key_signed() {
        let trusted = verify(TEST_SIGNED, TEST_SIGNATURE, TEST_PUBKEY).unwrap();
        assert!(trusted.contains("file:signed.txt"), "{trusted}");
        let mut tampered = TEST_SIGNED.to_vec();
        tampered[0] ^= 1;
        let err = verify(&tampered, TEST_SIGNATURE, TEST_PUBKEY).unwrap_err();
        assert!(err.contains("isn't signed with Grabber's key"), "{err}");
        assert!(verify(TEST_SIGNED, "not base64!", TEST_PUBKEY).is_err());
    }

    /// 0.1.0 and 0.1.1 asked for …/releases/releases/latest/…, a 404, and
    /// so never saw an update.
    #[test]
    fn asks_github_for_the_latest_release_feed() {
        assert_eq!(feed_url(), "https://github.com/lgibelli/grabber/releases/latest/download/latest.json");
        assert_eq!(releases_page(), "https://github.com/lgibelli/grabber/releases");
    }

    /// The whole check against the published release, through the app's own
    /// HTTP client and GitHub's redirects: the feed, this Mac's entry, the
    /// download, its signature with the key built in. Needs the network:
    /// cargo test live_feed -- --ignored
    #[test]
    #[ignore]
    fn the_live_feed_offers_a_verified_update() {
        let json = fetch_feed().unwrap();
        for kind in [Installer::MacApp, Installer::Nsis, Installer::Msi, Installer::AppImage, Installer::Deb] {
            let (os, arch) = match kind {
                Installer::MacApp => ("macos", "aarch64"),
                Installer::Nsis | Installer::Msi => ("windows", "x86_64"),
                Installer::AppImage | Installer::Deb => ("linux", "x86_64"),
            };
            let installation = Installation { kind, path: PathBuf::from("/nowhere") };
            let update = select(&json, installation, "0.0.1", os, arch).unwrap().unwrap_or_else(|| panic!("{kind:?}: no update"));
            if kind == Installer::MacApp {
                let bytes = download(&update.url, &|_, _| {}).unwrap();
                let trusted = verify(&bytes, &update.signature, PUBLIC_KEY).unwrap();
                check_signed_name(&trusted, &update.url, &update.version).unwrap();
                println!("{kind:?}: {} from {}, {} bytes, signature good", update.version, update.url, bytes.len());
            }
        }

        // And installed, on a Mac: over a stand-in for an installed copy, the
        // result a validly signed app of the new version.
        #[cfg(target_os = "macos")]
        {
            let root = env::temp_dir().join(format!("grabber-live-install-{}", std::process::id()));
            let app = root.join("Grabber.app");
            fs::create_dir_all(app.join("Contents")).unwrap();
            fs::write(app.join("Contents/Info.plist"), "the old copy").unwrap();
            let installation = Installation { kind: Installer::MacApp, path: app.clone() };
            let update = select(&json, installation, "0.0.1", "macos", "aarch64").unwrap().unwrap();
            let relaunch = download_and_install(&update, &|_, _| {}).unwrap();
            assert!(matches!(&relaunch, Relaunch::OpenApp(p) if *p == app), "{relaunch:?}");
            let plist = fs::read_to_string(app.join("Contents/Info.plist")).unwrap();
            assert!(plist.contains(&format!("<string>{}</string>", update.version)), "not the new version");
            let signed = std::process::Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&app).status().unwrap();
            assert!(signed.success(), "the installed app's signature is broken");
            println!("installed {} at {}: signature intact", update.version, app.display());
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn refuses_an_old_release_offered_as_a_new_version() {
        let comment = "timestamp:1797451607\tfile:grabber_0.1.0_x64-setup.exe";
        let url = |name: &str| format!("https://github.com/lgibelli/grabber/releases/download/v0.2.0/{name}");
        check_signed_name(comment, &url("grabber_0.1.0_x64-setup.exe"), "0.1.0").unwrap();
        // The feed says 0.2.0 but points at 0.1.0's file, signature and all.
        assert!(check_signed_name(comment, &url("grabber_0.1.0_x64-setup.exe"), "0.2.0").is_err());
        // Or renamed it.
        assert!(check_signed_name(comment, &url("grabber_0.2.0_x64-setup.exe"), "0.2.0").is_err());
        // A signature without the file's name.
        assert!(check_signed_name("timestamp:1797451607", &url("grabber_0.1.0_x64-setup.exe"), "0.1.0").is_err());
        // 0.1.0 isn't 0.1.0-beta's or 10.1.0's.
        let beta = "timestamp:1\tfile:grabber_0.1.0-beta_x64-setup.exe";
        assert!(check_signed_name(beta, &url("grabber_0.1.0-beta_x64-setup.exe"), "0.1.0").is_err());
    }

    #[test]
    fn saves_the_update_in_a_private_folder() {
        let path = save_privately("grabber_9.9.9_amd64.deb", b"deb").unwrap();
        assert!(path.starts_with(crate::tools::data_dir()));
        assert!(!path.starts_with(env::temp_dir()));
        assert_eq!(fs::read(&path).unwrap(), b"deb");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(path.parent().unwrap()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        // Made fresh each time.
        let again = save_privately("grabber_9.9.9_amd64.deb", b"deb2").unwrap();
        assert_eq!(fs::read(&again).unwrap(), b"deb2");
        fs::remove_dir_all(again.parent().unwrap()).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn swaps_the_app_bundle_and_keeps_the_old_one_on_failure() {
        let root = env::temp_dir().join(format!("grabber-bundle-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let make_app = |dir: &Path, version: &str| {
            let macos = dir.join("Grabber.app/Contents/MacOS");
            fs::create_dir_all(&macos).unwrap();
            fs::write(macos.join("grabber"), version).unwrap();
        };
        let installed = root.join("Applications");
        make_app(&installed, "old");
        let build = root.join("build");
        make_app(&build, "new");
        let tar = Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf", "-", "-C"])
            .arg(&build)
            .arg("Grabber.app")
            .output()
            .unwrap();
        let app = installed.join("Grabber.app");

        install_app_bundle(&app, &tar.stdout).unwrap();
        assert_eq!(fs::read_to_string(app.join("Contents/MacOS/grabber")).unwrap(), "new");
        // Nothing left over beside the app.
        let leftovers: Vec<_> = fs::read_dir(&installed).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("Grabber.app")]);

        // A broken archive changes nothing.
        assert!(install_app_bundle(&app, b"not a tarball").is_err());
        assert_eq!(fs::read_to_string(app.join("Contents/MacOS/grabber")).unwrap(), "new");
        fs::remove_dir_all(&root).unwrap();
    }

    /// What scripts/release.sh made, as installed copies read it: run with
    /// GRABBER_RELEASE_FILES (its target/release-files) and
    /// GRABBER_RELEASE_PUBKEY (the key it signed with, as updater.pub has it).
    #[test]
    #[ignore]
    fn accepts_what_release_sh_made() {
        let dir = PathBuf::from(env::var("GRABBER_RELEASE_FILES").expect("GRABBER_RELEASE_FILES"));
        let key = fs::read_to_string(env::var("GRABBER_RELEASE_PUBKEY").expect("GRABBER_RELEASE_PUBKEY")).unwrap();
        let feed = fs::read_to_string(dir.join("latest.json")).unwrap();
        let cases = [
            (Installer::MacApp, "macos", "aarch64"),
            (Installer::MacApp, "macos", "x86_64"),
            (Installer::Nsis, "windows", "x86_64"),
            (Installer::Msi, "windows", "x86_64"),
            (Installer::AppImage, "linux", "x86_64"),
            (Installer::Deb, "linux", "x86_64"),
        ];
        for (kind, os, arch) in cases {
            let update = select(&feed, at(kind), "0.0.1", os, arch).unwrap().expect("an update");
            let file = dir.join(file_name(&update.url));
            let trusted = verify(&fs::read(&file).unwrap(), &update.signature, &key).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
            check_signed_name(&trusted, &update.url, &update.version).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        }
    }

    #[test]
    fn detects_a_mac_bundle_only_inside_one() {
        if cfg!(target_os = "macos") {
            let found = detect(Path::new("/Applications/Grabber.app/Contents/MacOS/grabber")).unwrap();
            assert_eq!(found, Installation { kind: Installer::MacApp, path: PathBuf::from("/Applications/Grabber.app") });
            assert!(detect(Path::new("/Users/me/code/grabber/target/release/grabber")).is_none());
        }
    }
}
