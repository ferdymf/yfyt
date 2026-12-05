# Changelog

All notable changes to `yfyt` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-06

### Added
- Native async Rust TUI built with `ratatui` and `tokio`.
- Direct YouTube InnerTube HTTP/2 search with automatic background pagination and transparent `yt-dlp` fallback (`--ytdlp` flag also available).
- Zero-flicker terminal thumbnail previews via `ratatui-image` (Kitty Graphics Protocol with POSIX shared memory & Unicode placeholders, Sixel, iTerm2, and Halfblocks fallback) with parallel HTTP/2 prefetching and 200 MB LRU-by-mtime disk cache eviction.
- Live fuzzy result filtering powered by `nucleo-matcher` with matched-character highlighting.
- Instant sort cycling (`Newest`, `Relevance`, `Views`) via `Ctrl+O` preserving current selection.
- Search screen with Fish-style ghost-text autosuggestions (`→`/`Tab`), `↓`/`↑` recent history navigation, single-entry deletion (`Ctrl+X`/`Del`), and clear-all confirmation modal (`Ctrl+K`).
- In-TUI resolution picker modal (per-session format cache, AV1 exclusion for wide hardware decode compatibility) and braille download progress modal (`Ctrl+D` MKV video, `Ctrl+A` MP3 audio) with safe `SIGTERM` cancellation and partial-file cleanup.
- Responsive 3-breakpoint monochrome UI (`>= 100` wide split, `72–99` standard `80×24` split with thumbnails, `< 72` compact stacked layout) plus mouse click, double-click, and scroll support.
- Cross-platform XDG/macOS directories, `YFYT_*` environment overrides, portable `mpv` playback handoff (`--hwdec=auto-safe`), and `wl-copy`/`xclip`/`xsel`/`pbcopy`/OSC 52 clipboard support.
