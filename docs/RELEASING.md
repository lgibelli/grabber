# Releasing

A release is the macOS app as a universal disk image (Developer ID signed, notarized, stapled),
the Windows installers (NSIS and MSI) and the Linux packages (AppImage, deb), each with its
signature as an update, and `latest.json`, which tells installed copies about it, all on a GitHub
release. It's the same process as MagnetCut's, with cargo-packager doing what Tauri's bundler
does there.

## How installed copies update

The app reads `https://github.com/<repository>/releases/latest/download/latest.json` (the
`repository` in `Cargo.toml`) once a day, unless that's turned off in Settings, and whenever
someone clicks Check now. That's the `latest.json` attached to the latest *published* release:
drafts and pre-releases are invisible to it, so publishing the release is what ships the update.

The feed is only a hint. An update installs only if it carries a signature made with the
project's private key, whose public half is `packaging/updater.pub`, built into the app.
Whoever controls the feed can't get anything else installed (`src/updater.rs`). Nor an older
release passed off as new: the signature also covers the name of the file it was made for
(minisign's trusted comment, `file:grabber_0.2.0_x64-setup.exe`), and the app installs a file
only if that name is the one it downloaded and carries the feed's version as `_x.y.z_`. So
keep the version in every file name, between underscores, as release.sh does.

Each copy takes the kind of update it was installed from: `latest.json` has an entry per
installer (`windows-x86_64-msi`, `linux-x86_64-deb`, …) besides the default one per system
(NSIS, the AppImage, the macOS app). The NSIS installer is per user and updates without asking;
the MSI shows its progress and may ask for an administrator; the deb asks for the administrator
password (pkexec), as installing it did. A copy that wasn't installed by one of these (run from
`target/`, or unpacked by hand) says so in Settings and links to the releases page.

A build without the `updater` feature (`cargo build --no-default-features`), for a package
manager or a store that updates the app itself, has no updater at all. So does a build made
while `packaging/updater.pub` is empty: release.sh refuses to make a release then.

yt-dlp itself is updated separately and daily, by the app (Settings → Tools), from yt-dlp's own
releases; it isn't part of a Grabber release.

## Once: keys and credentials

Done for this repository on 2026-12-16; this is how, to redo or move it.

1. **The updater key**, made with `cargo packager signer generate --path <file>` and a password.
   It lives in `~/.apple-stardata-certs/grabber/updater.key` (which Time Machine backs up), and
   in the login keychain twice: its password as the generic password `grabber-updater-key`, and
   the key itself as `grabber-updater-private-key`. Its public half is `packaging/updater.pub`,
   committed. **If the key is lost, installed copies can never be updated again**: they'd have
   to be reinstalled by hand from a build with a new public key. To get the file back from the
   keychain: `security find-generic-password -s grabber-updater-private-key -w >
   updater.key`.

2. **`packaging/release.env`** (gitignored; `packaging/release.env.example` explains each
   line): the team id, the Developer ID certificate and its private key, the App Store Connect
   API key (as altool's JSON file) that notarizes, and where the updater key and its password
   are. Paths and ids only: the secrets stay in their files and the keychain.

3. **The repository's `release` environment**, which `.github/workflows/release.yml` signs
   with: run `scripts/set-release-secrets.sh` yourself (it handles the credentials; run it
   again whenever one changes). It makes the environment deployable from main only, so neither
   a pull request's workflows nor `release.yml` changed on a branch can read it, with you as
   required reviewer: a release waits for your approval in the run's page (Review deployments)
   before the macOS app is signed and again before the updates are. Then it checks the
   credentials (the updater key opens and is the one `updater.pub` trusts; the certificate and
   its key belong together) and sets the secrets:

   - `MACOS_CERT_P12_BASE64` and `MACOS_CERT_PASSWORD`: the Developer ID Application
     certificate and its key as a .p12, with a fresh random password; the variable
     `APPLE_TEAM_ID`.
   - `APPLE_API_KEY_B64`, `APPLE_API_KEY_ID` and `APPLE_API_ISSUER`: the App Store Connect API
     key, for notarytool.
   - `UPDATER_KEY` and `UPDATER_KEY_PASSWORD`: the updater key's file and its password.

   The release jobs restore no cache, which other workflows could have written: the build and
   cargo-packager are built afresh each time.

4. **To release from this Mac instead** (the fallback): the tools, `cargo install cargo-packager
   --version '=0.11.8' --locked` (the release workflow's `CARGO_PACKAGER_VERSION`, which
   release.sh checks), `rustup target add aarch64-apple-darwin x86_64-apple-darwin`, `gh`
   (logged in) and `jq`; `packaging/release.env` gives the rest.

## Making a release

1. Bump `version` in `Cargo.toml` (`cargo build` updates `Cargo.lock`). It's the only place the
   version is: the packages, Settings and `latest.json` read it from there.
2. In `CHANGELOG.md`, turn `## Unreleased` into `## [x.y.z] - YYYY-MM-DD`, add a new empty
   Unreleased above it and the `[x.y.z]:` link at the bottom. That section is the release notes,
   on GitHub and in the update dialog.
3. Commit and push.
4. `gh workflow run release.yml --ref main`. The run:
   - builds the Windows and Linux installers and, meanwhile, the macOS app
     (`scripts/release.sh --mac`): both architectures joined into one universal binary,
     packaged, signed with the hardened runtime, notarized, then the disk image, both stapled,
     and the image checked as a download;
   - then signs each update (`release.sh --sign`), checking the signature against
     `packaging/updater.pub`, writes `latest.json`, and creates the draft release `vx.y.z` with
     the files (`release.sh --upload`), or replaces a draft's files. A published release is
     never replaced: a new build is a new version.
5. Read the draft on GitHub, then publish it. Publishing creates the tag.

### From a Mac

`scripts/release.sh` does step 4 on a Mac with the keys, into `target/release-files/`. It
refuses a dirty working tree, then starts the workflow on the pushed commit with `mac=false`,
for the installers alone, unless a run for the commit is already there; builds and notarizes the
macOS app meanwhile; waits for the run and downloads the installers; signs each update and
writes `latest.json`. Then `release.sh --upload` makes the draft.

When the updater's key is on another Mac: `release.sh --unsigned` does that but for the
signatures and `latest.json`. Copy `target/release-files/` to the Mac with the key, at the same
commit, run `release.sh --sign` there (in its Terminal: over SSH the login keychain is locked),
copy the folder back and go on with `--upload`.

## Not signed yet

The Windows installers have no Authenticode signature, so SmartScreen warns the first time one
is opened. The updates themselves are signed with the updater key either way.

## After publishing

- Installed copies see the update within a day; Check now sees it at once.
- `.../releases/latest/download/Grabber.dmg` always downloads the latest macOS app,
  `.../Grabber_x64-setup.exe` the latest Windows installer and `.../Grabber_x86_64.AppImage`
  the latest AppImage, for links that shouldn't change. Updates don't use these: `latest.json`
  names each version's own files.
