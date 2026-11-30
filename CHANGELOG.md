# Changelog

All notable user-facing changes to YtHarbor starting from the end of the `v0.2.x` series are documented in this file.

## [Unreleased]

## [v0.3.0] - 2026-11-30

### Added

- Experimental fallback support for additional public video sites via `yt-dlp`, with automatic best-quality selection (`bv*+ba/b`) alongside extracted format choices while keeping YouTube, Bilibili, Douyin, and TikTok on their dedicated paths.

### Fixed

- Include required `User-Agent` and `Accept: application/octet-stream` headers when downloading app updates, and publish direct GitHub release download URLs in `latest.json` to avoid `403 Forbidden` errors and API rate limits.

## [v0.2.4] - 2026-11-27

### Added

- Open the original video link directly in the system browser from recent download tasks and download history.

### Fixed

- Prevent task cancellation race conditions between queue claiming, cancellation, and task completion.
- Truncate overly long Douyin output filenames to stay within filesystem and Windows `MAX_PATH` limits while preserving existing-file detection by video ID and quality.
- Overwrite stale Douyin `.part` files cleanly on retry.
