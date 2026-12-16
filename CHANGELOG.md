# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/).

## Unreleased

## [0.1.2] - 2026-12-17

### Fixed
- Checking for updates asked GitHub for a wrong address and always failed ("http status 404"),
  so 0.1.0 and 0.1.1 can't update themselves: download this version once from the releases
  page. From this version on, Grabber updates itself.

## [0.1.1] - 2026-12-16

### Added
- Subtitles can be saved inside the video, as an SRT file, as a VTT file, or both inside the video
  and as an SRT file. Inside the video no longer leaves subtitle files next to it.

### Changed
- A new icon: a download arrow with a play button, white and mint on charcoal. It's in
  the window's title bar too.
- A look closer to the platform's own apps: its system font (SF Pro on macOS, Segoe UI on
  Windows), white buttons with a thin border, a blue default button, a segmented Video/Audio
  switch and pop-up menus with chevrons.
- Downloads show their buttons on the right, and the file's type and size instead of its name.
  Show in Finder (Explorer on Windows) and a ✕ to remove one from the list.
- The light/dark switch moved into Settings, under Appearance.

### Fixed
- ⌘V / Ctrl+V pastes into the link box, and the Copy buttons copy. Links in the app open in the
  browser.

## [0.1.0] - 2026-12-16

### Added
- Download video or audio from YouTube and the other sites yt-dlp supports (over a thousand), by
  pasting one link or several. Each link is looked up first: title, thumbnail, length and, for a
  playlist, its items.
- Simple choices: Video (quality, MP4 or MKV) or Audio only (MP3, M4A, Opus, FLAC, WAV),
  subtitles, cover art, chapters, SponsorBlock for YouTube, or any exact format from the list.
- A download queue with progress, speed and time left, several at once, cancel and retry.
- Signing in with a browser's cookies or a cookies.txt file, offered right where a download
  fails for want of a login.
- yt-dlp, FFmpeg (Windows) and Deno set up with one click, checked against their published
  checksums, and yt-dlp kept up to date daily.
- A searchable list of the supported sites.
- Grabber updates itself: once a day, or with Check now, from signed releases.

[0.1.2]: https://github.com/lgibelli/grabber/releases/tag/v0.1.2
[0.1.1]: https://github.com/lgibelli/grabber/releases/tag/v0.1.1
[0.1.0]: https://github.com/lgibelli/grabber/releases/tag/v0.1.0
