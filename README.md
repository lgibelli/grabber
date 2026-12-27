<p align="center"><img src="docs/images/icon.png" width="128" alt="Grabber icon"></p>

<h1 align="center">Grabber</h1>

A friendly app for Windows, macOS and Linux that downloads video and audio from YouTube and
[over a thousand other sites](https://github.com/yt-dlp/yt-dlp/blob/master/supportedsites.md):
paste a link, pick Video or Audio, press Download.

Grabber is a window around [yt-dlp](https://github.com/yt-dlp/yt-dlp), which does the actual
downloading. Everything yt-dlp can download, Grabber can, and it gets better as yt-dlp does.

## Download

- **macOS** 11 or later, Apple silicon or Intel:
  [Grabber.dmg](https://github.com/lgibelli/grabber/releases/latest/download/Grabber.dmg)
- **Windows**, 64-bit:
  [Grabber_x64-setup.exe](https://github.com/lgibelli/grabber/releases/latest/download/Grabber_x64-setup.exe),
  which installs for you alone, without asking for an administrator. The installer isn't signed
  for Windows yet, so SmartScreen may stop it: click More info, then Run anyway.
- **Linux**, x86_64:
  [Grabber_x86_64.AppImage](https://github.com/lgibelli/grabber/releases/latest/download/Grabber_x86_64.AppImage);
  make it executable and run it. If it complains that `libfuse.so.2` is missing, install
  `libfuse2` (`libfuse2t64` on Ubuntu 24.04 and later).

The [releases page](https://github.com/lgibelli/grabber/releases/latest) also has an `.msi` for
Windows and a `.deb` for Debian and Ubuntu. Grabber updates itself: it checks once a day, which
you can turn off in Settings.

## What it does

- Looks a link up before downloading: title, thumbnail, length, the site, and a playlist's items
  (just this video, or the whole playlist into its own folder).
- Video in a chosen quality as MP4 (plays everywhere) or MKV, or audio as MP3, M4A, Opus, FLAC or
  WAV; subtitles, cover art, chapters, metadata; SponsorBlock on YouTube; or any exact format
  from yt-dlp's list.
- A queue with progress, speed and time left, several downloads at once, cancel and try again,
  and each download's yt-dlp log.
- Sites that need an account: Grabber uses the cookies of a browser you're signed in with, or a
  cookies.txt file, and offers that right where a download fails for want of a login.
- Shows the yt-dlp command for the choices made, and takes extra yt-dlp options.
- Keeps itself and yt-dlp up to date.

## yt-dlp, FFmpeg and Deno

Grabber doesn't bundle them. On first run it uses copies already installed, or sets up its own
with one click:

- **yt-dlp**, from its official releases, checked against the published SHA-256 sums, and
  updated daily. A bundled copy would go stale within weeks, as sites change, and replacing a
  file inside the signed macOS app would break its signature.
- **FFmpeg**, needed to merge the best video with the best audio and to convert audio: set up
  for you on Windows (from yt-dlp's FFmpeg builds); on macOS and Linux, Grabber tells you the
  one command to install it (Homebrew, apt, dnf…).
- **Deno**, the JavaScript runtime YouTube now requires of yt-dlp; only YouTube needs it.

Grabber's own copies live in its data folder (Settings → Tools → Open tools folder), and
Settings can point it at other copies instead.

## Building

Rust 1.95 or later (egui's minimum).

    cargo run --release

Tests: `cargo test`. Those that download from the internet, render the window into PNGs
(`target/ui-snapshots`) or need a GPU are ignored by default:

    cargo test -- --include-ignored

`cargo run --release --example make_icon` redraws the icons in `packaging/icons`.

Releases (installers, signing, notarization, the update feed) are made as `docs/RELEASING.md`
describes.

## License

[Apache License 2.0](LICENSE).

yt-dlp is public domain ([the Unlicense](https://unlicense.org)), so code taken from it may be
used under Grabber's license. yt-dlp, FFmpeg and Deno are separate programs under their own
licenses (yt-dlp: the Unlicense; Deno: MIT; the FFmpeg builds: GPL), downloaded from their
publishers, not distributed with Grabber.
