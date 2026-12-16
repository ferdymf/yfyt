# Changelog

All notable changes to `yfyt` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.9.0] - 2026-12-16

### Added
- **Native Windows Support (`x86_64-pc-windows-msvc`)**: Full feature, visual, and stability parity with Linux and macOS — including native Win32 UTF-16 clipboard (`clip.exe` and OSC 52 fallbacks), Win32 Job Objects (`KILL_ON_JOB_CLOSE`) for orphan-free `yt-dlp`/`ffmpeg` cleanup, zero-idle-CPU console event waiting (`WaitForMultipleObjects`), UTF-8/Virtual Terminal console setup with clean restoration, `%APPDATA%`/`%LOCALAPPDATA%` default paths, Windows browser profile detection (Firefox, Zen, LibreWolf, Floorp, Waterfox, Mullvad, Brave variants, Chrome/Edge channels, Opera/Opera GX, Vivaldi, Whale, Thorium, Helium), and Windows DPAPI / open-DB lock error guidance.
- **Windows PowerShell Installer & Release Binaries**: Added `install.ps1` (PowerShell 5.1+/7+) with SHA-256 checksum verification, atomic install to `%LOCALAPPDATA%\Programs\yfyt\yfyt.exe`, User `PATH` registration, and `-Version` / `-Dir` / `-Uninstall` options, plus automated `yfyt-vX.Y.Z-windows-x86_64.zip` GitHub Release archives and Windows CI coverage.

### Changed
- **30 FPS Solid Orbit Loading Animations**: Upgraded loading indicators across Search, Browse, and Modals to 30 FPS Solid Orbit spinners with silky wave shimmer and smooth download progress transitions while keeping idle CPU at 0%.
- **Updated Documentation**: Added Windows platform badge, installation, dependency, config path, terminal image support, and cookie troubleshooting guides to `README.md`.

### Fixed
- **Cross-Platform Cookie & Path Edge Cases**: Scoped browser-fork label matching by browser family so unrelated usernames/folders (e.g. `zen`) never mislabel other browsers; prioritized permission / Full Disk Access cookie errors ahead of open-browser lock messages on Unix/macOS; restricted `~\` tilde expansion to Windows; gated the Lua `mpv` position tracker's `os.remove(out_path)` fallback strictly to Windows to preserve atomic POSIX renames; ensured Windows console state restores cleanly on early exit paths; and enforced strict `$LASTEXITCODE` checks in Windows CI/release smoke tests.

## [0.8.1] - 2026-12-16

### Changed
- **Faster Thumbnail Cache & Idle Power Savings**: Preserved decoded RAM thumbnail caches across `Ctrl+G` channel drill-downs and `Halfblocks` protocols across `mpv` playback, evicted only off-screen protocols on genuine terminal resizes (never on title-wrap height changes), and gated 80ms animation ticks strictly to visibly rendered spinners.
- **Smoother Modal & Input Ergonomics**: Added `[0]` / click resume-vs-`0:00` toggling directly inside the Actions menu (with consistent `Resume Audio` / `Play Audio` labels and preserved state across auth retries), added terminal word navigation/deletion (`Ctrl`/`Alt` + `←`/`→`/`Backspace`, `Alt+B`/`F`), and added stable viewport scrolling with `{n}/{total}` overflow indicators across list modals.
- **Broader Channel Fallback**: Expanded InnerTube channel parsing to cover `gridRenderer`, horizontal/vertical/expanded `shelfRenderer`, `richShelfRenderer`, `reelShelfRenderer`, and `gridVideoRenderer` overlay durations/LIVE badges.

### Fixed
- **Deterministic `Sort: Newest` & Strict Metadata Parsing**: Anchored relative publish timestamps per search/browse session so paginated pages stay consistently ordered, and tightened view-count and relative-date classifiers so channel names (e.g. `"5 Minute Crafts"`, `"The View"`) are never misread as metadata.
- **Livestream & Muxed-Only Formats + Download Resilience**: Added height-capped muxed/livestream fallbacks before `/best` (and shared `BEST_AUTO_FORMAT`), added `--no-playlist`, `--socket-timeout 20`, `--retries 5`, and `--fragment-retries 5` to `yt-dlp` downloads, parsed estimated percentages (`~ 45.2%`) and unknown-total-size byte progress cleanly, paused auto-pagination after transient network errors until manual `Ctrl+L`, and excluded cancelled transfers from the `↓ N done` pill.
- **Safe Cookie Retries & Data Recovery**: Pressing `R` on auth/cookie-failed downloads now opens browser selection directly while preserving the failed entry if cancelled (`Esc`); Watch History thumbnails automatically fall back to `hqdefault.jpg` when signed `?sqp=` URLs expire; and corrupt `watch_history.json` files (including non-UTF-8 corruption) are backed up to `.bak` (`0600`) with a startup warning.

## [0.8.0] - 2026-12-15

### Added
- **Configurable Download Formats & Concurrent Fragments**: Added `download_fragments` (`1..=16`, default `4` via `--concurrent-fragments`), `video_format` (`"mkv" | "mp4" | "webm"`), and `audio_format` (`"mp3" | "m4a" | "opus" | "flac"`) in `config.toml`, plus live `Video` / `Audio` stream phase labels in the Downloads modal.
- **Browse Navigation Back-Stack**: Pressing `Esc` after opening a channel (`Ctrl+G`) or Watch History (`Ctrl+H`) now steps back cleanly to the previous Browse results (up to 5 levels) with a dynamic `[Esc] Back` footer hint.
- **Full Modal Mouse Support**: Added direct mouse click selection, resume toggling, and outside-click dismissal across the Resolution, Cookie Consent, Downloads, Help, and Confirmation modals.

### Changed
- **Async `mpv` Handoff & Single-Hop Thumbnails**: Switched `mpv` playback supervision to an async loop that keeps draining background download progress/queue events and handles `SIGTERM`/`SIGHUP` gracefully (saving watch progress before exiting); merged thumbnail decode and protocol encoding into a single blocking-pool hop with generation cancellation and parallel cache writes; tuned Tokio to 2 worker threads.
- **Future-Proof InnerTube Search Parser**: Added `lockupViewModel` video parsing (with content-type filtering to ignore playlist/channel/podcast lockups) to search results and shelves.
- **CI & Packaging Hardening**: Pinned `gitleaks` to `v8.30.1` in CI, hardened `.gitignore` for local state/keys/archives, documented `--hwdec=no` fallback in `README.md`, and added `gcc-libs` to AUR `PKGBUILD`/`.SRCINFO`.

### Fixed
- **Main-Thread Synchronized OSC 52 Clipboard**: Routed OSC 52 clipboard fallback sequences through the main TUI event loop between frames so they never race with buffered frame rendering or `mpv`.
- **Long UTF-8 Download Filenames & Container Muxing**: Capped download output filenames to 180 UTF-8 bytes (`%(title).180B.%(ext)s` + `--trim-filenames 180`) to avoid POSIX `ENAMETOOLONG` errors, and added codec-aware format sorting (`-S`) plus `webm/mkv` fallback for `mp4`/`webm` muxing stability.

## [0.7.1] - 2026-12-14

### Changed
- **Thumbnail & Memory Efficiency**: Downscaled decoded thumbnails to max 640×360, avoided duplicate `DynamicImage` RAM copies on non-Kitty terminals (and capped Kitty rebuild buffers at 20), and gated off-screen/stale thumbnail tasks via generation & focus-distance cancellation.
- **Smoother Rendering & Downloads**: Throttled high-frequency `yt-dlp` download progress events (~100ms) and skipped redundant background redraws, cached watch-history badge presence (`O(1)` per frame), removed per-frame `Video` cloning in preview rendering and `String` cloning in search history filtering, and removed the extra per-download forwarding task.
- **Network & Cache Tuning**: Enabled HTTP/2 keepalive, idle pool timeout, and 1× fast retry on transient InnerTube connection / HTTP 5xx errors; upgraded `format_cache` to true LRU eviction; switched interactive history saves to non-stalling atomic renames.
- **Codebase & Branding**: Modularized `src/youtube/` into focused submodules (`url`, `innertube`, `ytdlp`, `download`, `tests`), and added minimalist red-and-black SVG/PNG logo assets with an updated `README.md` header and `preview.png`.

### Fixed
- **Subprocess & Shutdown Reliability**: Wrapped `yt-dlp` subprocesses in RAII process-group guards (`SIGKILL -pgid` on drop), extended `cancel_active_tasks` shutdown handling to abort remaining tasks instead of detaching, and bounded `yt-dlp` stdout (16 MiB), stderr (512 KiB), and InnerTube JSON responses (16 MiB).
- **Download Pipe & Playback Edge Cases**: Replaced UTF-8-strict line reading in downloads with a bounded (16 KiB/line), lossy-UTF-8 `\n`/`\r` reader to prevent `SIGPIPE` aborts on non-UTF-8 `ffmpeg`/`yt-dlp` output; upgraded `mpv` position tracking to atomic temp-file renames; avoided premature post-`mpv` thumbnail prefetch; and distinguished `mpv` spawn errors from OS signal termination.

## [0.7.0] - 2026-12-13

### Added
- **Unified Per-Video Actions Menu (`Enter`)**: Pressing `Enter` (or double / right-clicking) on any video now opens a clean Actions modal with **Play Video**, **Play Audio Only**, **Download Video (MKV)**, **Download Audio (MP3)**, **Copy URL**, **Open Channel**, and **Remove from History** (in Watch History), while keeping all direct `Ctrl+...` shortcuts as optional fast paths.

### Changed
- **Streamlined Footers & Help**: Reduced the Browse bottom bar to fit cleanly on 80-column terminals (`Actions`, `History`, `Sort`, `Help`, `Search`), removed duplicate hints on the Search screen, and updated Quick Help (`F1`/`?`), `yfyt --help`, and `yfyt --init-config` templates.
- Kept speculative resolution pre-warming active while the Actions menu is open so selecting **Play Video** or **Download Video** still opens with zero wait.

### Fixed
- **Linux Tiling-WM Cookie Decryption**: Auto-append `+gnomekeyring` to detected Chromium/Brave browser specs on unrecognized Linux desktops (Hyprland, Sway, Niri, i3, etc.) when an active `gnome-keyring-daemon` control socket is present, and surface clearer hints when `python-secretstorage` or `kwallet-query` is missing.
- Suppressed leaked `Enter` key-repeat across modal-to-modal transitions (e.g. `Actions → Resolution`), prevented `DirectVideoLoaded` from overwriting an already-open modal, fixed narrow-modal footer clipping at 36 columns, and standardized `q`/`Q` dismissal across all modals.

## [0.6.0] - 2026-12-13

### Added
- **Go to Channel (`Ctrl+G`)**: Open the selected video's channel directly from Browse or Watch History without cluttering search history (`Esc` cancels while loading).
- **Download Queue (Max 3 Active)**: Cap concurrent downloads to 3 with a `Queued` status for waiting items that can be cancelled cleanly before starting.
- **Retry Failed Downloads (`R`)**: Retry failed or cancelled transfers directly from the Downloads modal (`Ctrl+T`) with the same format and cookie settings.
- **CI Security Gate**: Added automated secret scanning (`gitleaks`) and dependency advisory checks (`cargo audit`) to CI.

### Changed
- **Zero-Idle Wakeups**: Replaced 25ms input polling with event-driven `poll(2)` + self-pipe wakeup (0ms handoff to `mpv`), switched toast expiry to a one-shot timer, and stopped spinner ticks for off-screen thumbnails.
- **Size-Based Cache Eviction**: Evicts oldest cached thumbnails until disk usage drops below the 180 MB target watermark (200 MB cap).
- **Cleaner Docs & `.gitignore`**: Simplified `README.md`, `CHANGELOG.md`, and release notes, and hardened `.gitignore` against local secrets and build artifacts.

### Fixed
- Handled `SIGHUP` and `SIGWINCH` cleanly so closing a terminal window cancels active downloads and cleans up staging directories.
- Added startup cleanup for orphaned `.yfyt-dl-*` staging folders left behind by crashes or `SIGKILL`.
- Added wall-clock timeouts (15–30s) to `yt-dlp` metadata commands so stalled fetches cannot hang indefinitely.

### Security
- Updated `serde_json` to `1.0.157` (patching `RUSTSEC-2026-0649`, `RUSTSEC-2026-0650`, and `RUSTSEC-2026-0659`) and `serde` to `1.0.230`.

## [0.5.1] - 2026-12-13

### Changed
- Buffered terminal rendering into a single write per frame for smoother drawing.
- Skipped redundant redraws and idle animation wakeups during background tasks.
- Sped up watch-history badge lookups, column width calculations, and ASCII text measurement.
- Modularized `src/app/` and `src/ui/` for faster builds and cleaner maintenance (no UI or feature changes).
- Updated GitHub Actions workflows and automated changelog and Homebrew/AUR packaging updates on release.

## [0.5.0] - 2026-12-07

### Added
- **Fast Native Channel Browsing**: Opening channel URLs (`/@handle`, `/channel/...`, `/videos`, `/shorts`, `/streams`) now uses YouTube's native API (~0.4s) with live pagination and automatic `yt-dlp` fallback.
- **Instant Resolution Picker Pre-Warming**: Hovering on a video for 350ms pre-fetches formats in the background (0% idle CPU) so the resolution modal opens almost instantly.

### Changed
- Reduced memory copying for cached thumbnails, sped up disk cache lookups, and added periodic background cache cleanup.

## [0.4.2] - 2026-12-07

### Security
- Hardened `mpv` and `yt-dlp` commands against argument injection (`--`) and strictly validated saved watch-history URLs and channel paths.
- Added version-tag validation in `install.sh`, a 10 MiB limit on thumbnail downloads, and symlink-safe cache/download file handling.

### Fixed
- Unified search history, watch history, and cookie preference saves onto private (`0600`) atomic writes, and fixed a config creation race condition.
- Fixed thumbnail prefetch state leaks, mouse double-click resets across filters/screens, duplicate paginated results, and `time_continue=` / `"Yesterday"` / `"Premieres"` metadata parsing.
- Reduced allocations during live fuzzy filtering and added AUR packaging validation to CI.

## [0.4.1] - 2026-12-07

### Fixed
- **Zero-Ghosting Rendering**: Eliminated stray characters when switching videos with emoji or non-ASCII titles using cursor-safe terminal drawing and synchronized frame updates.
- **Unicode & Emoji Widths**: Switched text truncation and highlighting to grapheme-cluster widths and stripped invisible formatting/BiDi characters.
- **Input Hygiene**: Flushed stray terminal input after startup and `mpv` exit, and suppressed accidental key-repeat leaks across screen/modal transitions.
- **Empty Search Enter**: Pressing `Enter` on an empty Search prompt now exits cleanly (with the active-downloads guard if needed), while `Esc` returns to previous results.
- **Narrow Terminal Layout**: Prevented text and preview metadata from overflowing panel borders or crowding the Progress Pill on small windows.

## [0.4.0] - 2026-12-07

### Added
- **Background Downloads & Progress Pill**: Run multiple video (`Ctrl+D`) and MP3 (`Ctrl+A`) downloads concurrently, hide them to the background (`Esc` / `B`), track live progress in the clickable top-bar Progress Pill, and manage transfers via `Ctrl+T` (with a quit guard while downloads are active).
- **Bracketed Paste**: Pasting URLs with newlines, `<...>` wrappers, or `?` now inserts cleanly without auto-submitting or opening Help.
- **Icon Modes & CLI Flags**: Added `icons = "auto" | "nerd" | "plain"` in `config.toml` plus `--plain-icons`, `--nerd-icons`, `--video`, `--resume`, and `--no-ytdlp`.

### Fixed
- Isolated each download in its own staging folder so cancellation never touches other files, and avoided overwriting existing files on duplicate downloads.
- Fixed resolution labels and quality selection for vertical videos (YouTube Shorts).
- Improved Watch History accuracy (ignoring unplayed exits and keeping prior progress on `< 5s` exits), surfaced `mpv` errors as toasts, and improved cookie retry handling.
- Pinned footer hints cleanly on 80-col terminals, prevented horizontal title jitter, moved clipboard copying off the UI thread, and required `Y` on clear-all modals.

## [0.3.1] - 2026-12-06

### Added
- Universal POSIX installer (`install.sh`) for Linux & macOS with SHA-256 verification and `--version` / `--dir` / `--uninstall` options.
- Homebrew formula (`Formula/yfyt.rb`) and Arch Linux `yfyt-bin` packaging (`packaging/aur/`).

### Fixed
- Fixed UTF-8 panics when typing multi-byte characters in Search or parsing malformed upload dates.
- Preserved current Browse results when a new search fails or is cancelled, and kept public URL/playlist/channel fetches cookie-free by default.
- Prevented opening an empty Watch History (`Ctrl+H`) from clearing active search pagination.

## [0.3.0] - 2026-12-06

### Added
- **Direct URLs, Playlists & Channels**: Open YouTube video (with `&t=` timestamps), playlist, and channel URLs directly from CLI or Search.
- **Continue Watching**: Automatic playback tracking via `mpv`, auto-resume for unfinished videos, Watch History browser (`Ctrl+H` / `--history`), and `0` / `R` resume toggle.
- **Quick Help Overlay**: Press `F1` (or `?` on empty input) for a responsive keyboard & mouse cheatsheet showing active settings.

## [0.2.0] - 2026-12-06

### Added
- Optional `config.toml` support (`yfyt --init-config`, `--config`, `YFYT_CONFIG`) with configurable default `--sort` and `--quality`.
- Automated multi-platform GitHub Releases with prebuilt binaries and `SHA256SUMS.txt` for Linux and macOS (`x86_64` & `arm64`).
- On-demand age-restricted video support: detects local browser profiles and prompts before forwarding cookies to `yt-dlp` / `mpv`, plus `--cookies-from-browser`, `--cookies`, and `--no-cookies` flags.

### Fixed
- Reset fuzzy-filter selection to the top match while typing, stopped failed format lookups from poisoning the cache, cleaned up download process groups on cancel, and added a timeout to clipboard commands.

## [0.1.0] - 2026-12-06

### Added
- Initial Rust TUI built with `ratatui` and `tokio`.
- Fast native HTTP/2 YouTube search with background pagination and `yt-dlp` fallback.
- Terminal thumbnail previews (Kitty, iTerm2, Sixel, Halfblocks) with parallel prefetching and a 200 MB disk cache.
- Live fuzzy filtering (`nucleo`), sort cycling (`Ctrl+O`), and Fish-style search history.
- In-TUI resolution picker, MKV/MP3 download modal, responsive monochrome layout, mouse support, `mpv` playback, and cross-platform clipboard support.
