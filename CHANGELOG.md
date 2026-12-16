# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/).

## Unreleased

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

[0.1.0]: https://github.com/lgibelli/grabber/releases/tag/v0.1.0
