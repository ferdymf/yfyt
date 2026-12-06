# Changelog

All notable changes to `yfyt` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.1] - 2026-12-06

### Added
- Universal POSIX installer script (`install.sh`) for Linux & macOS (`x86_64` / `arm64`, Rosetta 2 native `arm64` detection, mandatory `SHA256SUMS.txt` verification, atomic upgrades, `--version`, `--dir`, and `--uninstall`).
- Homebrew Formula (`Formula/yfyt.rb`) for macOS & Linux and Arch Linux `yfyt-bin` packaging (`packaging/aur/PKGBUILD` + `.SRCINFO`).

### Fixed
- Fixed a UTF-8 char-boundary panic in `parse_youtube_input` (`strip_prefix_ascii_ci`) when typing multi-byte characters (CJK/emoji) without spaces in the Search box.
- Added an ASCII guard to `parse_iso_date_to_ts` to prevent slicing panics on malformed non-ASCII date strings.
- Preserved the active Browse context (`browse_source`, sort order, filter, pagination token, and thumbnail cache) when a new search fails or is cancelled.
- Kept public direct URL, playlist, and channel fetches strictly cookie-free unless cookies were explicitly configured via CLI/env/`config.toml`.
- Prevented `Ctrl+H` on an empty Watch History from clearing active search pagination, and preserved existing resume progress when `mpv` closes before playback starts.

## [0.3.0] - 2026-12-06

### Added
- **Direct URL, Playlist & Channel Support**: Pass or paste any YouTube video URL (`watch?v=`, `youtu.be/`, `shorts/`, `live/`, `embed/`, including `&t=` timestamps), playlist URL (`playlist?list=` or `watch?v=...&list=...` pre-focusing that video in playlist order with live InnerTube `/browse` pagination & `yt-dlp` fallback), or channel URL (`/@handle`, `/channel/...`, `/c/...`, `/user/...`) via CLI or the Search screen.
- **Continue Watching (Watch History & Resume)**: Captures playback progress cleanly via an ephemeral `mpv` Lua tracker hook, persists MRU watch history privately (`0600` atomic JSON in `watch_history.json`), auto-resumes unfinished videos (`>= 5s` and `< 95%`), shows inline `↺` / `✓` badges and progress timestamps, adds a `Ctrl+H` Watch History browser (plus `--history` CLI flag, `Ctrl+X` delete, `Ctrl+K` clear), a `0`/`R` resume toggle in the resolution modal, and `--no-resume` / `resume = false` configuration.
- **Quick Help Overlay**: Press `F1` anywhere (or `?` when the search/filter box is empty) to open a responsive keyboard & mouse cheatsheet modal (2-column on wide terminals, scrollable 1-column on compact terminals) displaying active session settings.

## [0.2.0] - 2026-12-06

### Added
- Optional TOML configuration file (`~/.config/yfyt/config.toml` on Linux, `~/Library/Application Support/yfyt/config.toml` on macOS, or `--config` / `YFYT_CONFIG`) with `yfyt --init-config` starter generator and strict unknown-key validation.
- Configurable default sort order (`sort` / `--sort`) and default playback/download quality (`quality` / `--quality`, skipping the resolution picker when set; `Ctrl+R` always opens the picker on demand).
- Automated GitHub Releases workflow (`.github/workflows/release.yml`) building stripped prebuilt binaries + `SHA256SUMS.txt` for Linux (`x86_64`, `aarch64`) and macOS (`aarch64`, `x86_64`).
- Native on-demand age-restricted / sign-in-required video handling: detects initialized local browser profiles across Linux & macOS (Firefox incl. XDG/Flatpak/Snap, Zen, LibreWolf, Floorp, Waterfox, Brave & Brave Origin/Beta/Nightly, Chrome, Chromium, Thorium, Helium, Vivaldi, Edge, Opera, Safari) and shows an explicit confirmation modal (`Enter` for session only, `S` to save browser name, `X` to forget, `Esc` to cancel) without ever reading or storing cookie data in `yfyt`.
- Smart automatic retry with browser cookies across resolution fetching (`yt-dlp -F`), video/MP3 downloads (`Ctrl+D`/`Ctrl+A`), and direct playback (`mpv` / `--audio` mode).
- Explicit CLI flags (`--cookies-from-browser`, `--cookies`, `--no-cookies`) and environment variables (`YFYT_COOKIES_FROM_BROWSER`, `YFYT_COOKIES`).

### Fixed
- Fuzzy filter selection now resets to the top match when editing the filter query, failed `yt-dlp -F` lookups no longer poison the format cache, download cancellation terminates the full `yt-dlp`/`ffmpeg` process group without deleting pre-existing `.part` files, and clipboard commands use a 500 ms timeout so they never freeze the TUI.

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
