# Changelog

All notable changes to `yfyt` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.5.1] - 2026-12-13

### Changed
- **Single-Syscall Buffered Terminal Rendering**: Wrapped `SafeCrosstermBackend`'s stdout in a 64 KiB `BufWriter`, coalescing an entire frame's ANSI cell updates and DEC 2026 synchronized update sequences into a single `write(2)` syscall per frame.
- **No-Op Redraw & Idle Wakeup Elimination**: Updated `App::handle_message` to return whether visible UI state changed (skipping redundant terminal redraws on background format pre-warms, off-screen thumbnail prefetch completions, stale search messages, and internal `yt-dlp` error lines) and stopped the 80ms animation timer immediately once the selected video's thumbnail finishes loading (`is_selected_thumb_loading`).
- **O(1) Watch History & Fast Column Widths**: Added an internal `HashMap` index to `WatchHistory` for `O(1)` badge/resume lookups per frame, cached `filtered_max_channel_width` during list rebuilds, added an empty-filter fast path to `visible_history`, and added printable-ASCII fast paths to `display_width` and `truncate_width`.
- **Modular Codebase Architecture**: Split `src/app.rs` (~5,196 lines) into `src/app/{mod,search,browse,messages,modals,tests}.rs` and `src/ui.rs` (~3,911 lines) into `src/ui/{mod,bars,search,browse,modals,text,tests}.rs` with zero behavioral changes, speeding up incremental `cargo clippy` checks by ~5×.
- **Modernized CI/Release Pipeline**: Upgraded GitHub Actions workflows to `actions/checkout@v7`, `actions/upload-artifact@v7`, and `actions/download-artifact@v8` (eliminating Node.js 20 deprecation warnings), added `scripts/extract-changelog.sh` to automatically include the matching `CHANGELOG.md` entry in every new GitHub Release, and added `scripts/update-packaging.sh` to automatically update `Formula/yfyt.rb` and Arch `PKGBUILD`/`.SRCINFO` checksums on `main` for stable tags.

## [0.5.0] - 2026-12-07

### Added
- **Native InnerTube Channel Browsing & Infinite Pagination**: Opening YouTube channel URLs (`/@handle`, `/channel/UC...`, `/c/...`, `/user/...` across `/videos`, `/shorts`, and `/streams` tabs) now queries YouTube's InnerTube `resolve_url` + `/browse` endpoints directly over pooled HTTP/2 (~0.35–0.5s vs. ~2.5–4s `yt-dlp` cold start), preserving real upload dates for `Newest` sorting, supporting `shortsLockupViewModel`, and enabling infinite `Ctrl+L` / scroll pagination with transparent fallback to `yt-dlp`.
- **Speculative Background Resolution Pre-Warming**: Resting the selection cursor on a video for `350ms` in Browse mode (`quality = "ask"`) automatically pre-fetches `yt-dlp -F` formats in the background (0% idle CPU via one-shot timer, immediate `kill_on_drop` cancellation on scroll) and adopts any in-flight fetch seamlessly if `Enter`, `Ctrl+D`, or `Ctrl+R` is pressed mid-flight — making the resolution picker open instantaneously.

### Changed
- **Shared `Arc<DynamicImage>` Buffers & Faster Thumbnail Disk Cache**: Eliminated duplicate RGBA buffer clones when rebuilding terminal image protocols after `mpv` playback, reduced disk-cache hit checks to a single symlink-safe `stat` syscall via URL extension hints, and added periodic background disk-cache eviction during long browsing sessions.

## [0.4.2] - 2026-12-07

### Security
- **Subprocess Argument Hardening (`mpv` & `yt-dlp`)**: Added explicit `--` end-of-options separators before positional URL / `ytsearch50:` arguments across `mpv` and all 6 `yt-dlp` invocations, strictly validated `http(s)://` whitespace-free URLs and `https://` thumbnail URLs in `WatchHistory::load`, validated channel handle/custom-URL segments (`is_safe_channel_segment`), and sanitized terminal status lines prior to `mpv` launch.
- **Installer & Cache Hardening**: Added version tag validation (`validate_tag`), exclusive `mktemp` staging, and case-insensitive SHA-256 comparison in `install.sh`; enforced a 10 MiB streamed size cap on HTTP thumbnail responses, exclusive `.part` creation (`create_new(true)`), and `symlink_metadata` checks in `cleanup_cache` and `finalize_staged_downloads`.

### Fixed
- **Unified Atomic State Writer & Config Race Fix**: Consolidated search history, watch history, and cookie preference persistence onto a single exclusive `0600` atomic writer (`write_private_atomic` with automatic `.tmp` cleanup), removed the `path.exists()` TOCTOU check in `write_default_config`, and added `~/` expansion for `file:~/...` saved cookie preferences.
- **TUI State & Metadata Edge Cases**: Handled `spawn_blocking` join failures on the in-RAM thumbnail fast path so `thumbs_in_flight` can never stall, reset mouse double-click timers across filter edits / keypresses / screen switches, normalized `relevance_rank` & duplicate IDs across paginated search pages, upgraded YouTube CDN `http://` thumbnail URLs to `https://`, supported `time_continue=` timestamps, and improved `"Yesterday"` / `"Premieres"` metadata parsing.
- **Fuzzy-Filter Optimization, Docs & CI**: Reused a single buffer in `rebuild_filtered` to eliminate per-item heap allocations while typing, documented `Enter` in `yfyt --help`, clarified `/@channel` in Quick Help, aligned `README.md` Kitty/config docs, and added `PKGBUILD`/`.SRCINFO` validation to CI.

## [0.4.1] - 2026-12-07

### Fixed
- **Zero-Ghosting Terminal Rendering (`SafeCrosstermBackend`)**: Fixed a cursor-desync artifact on Kitty and modern terminals where VS16 emoji (`❤️`, `‼️`, `▶️`, `1️⃣`, etc.) or non-ASCII width mismatches could shift trailing text right by +1 column and leave orphan letters on screen across video switches. Added `SafeCrosstermBackend` (clears trailing blank cells *before* VS16 emoji and forces explicit `MoveTo` after non-ASCII glyphs), DEC 2026 synchronized frame updates, and atomic screen clears on `Search ↔ Browse` transitions while preserving cached Kitty GPU thumbnails.
- **Grapheme-Cluster Widths & Invisible BiDi Sanitization**: Upgraded `truncate_width`, `render_highlighted_padded_title`, `visible_input_window`, and `estimate_wrapped_lines` to iterate extended Unicode grapheme clusters (`unicode-segmentation`), preventing mid-emoji splits and column drift on VS16, ZWJ (`👨‍💻`), flag (`🇮🇩`), CJK, and combining-mark titles. Stripped invisible zero-width and BiDi format controls (`ZWSP`, `LRM/RLM`, BiDi overrides/isolates, `BOM`, soft hyphen) across titles, history, and `yt-dlp` progress/error output.
- **Input Leak Prevention**: Flushed OS `stdin` (`tcflush(TCIFLUSH)`) after terminal capability probing and `mpv` exit, suppressed leaked `KeyEventKind::Repeat` events immediately after closing modals / clearing filters / switching screens, and blocked control characters in text inputs.
- **Search Empty `Enter` Behavior**: Restored pressing `Enter` on an empty Search prompt to always quit (`request_quit()`, still showing the Active Downloads guard when downloads are running), while `Esc` returns to previous Browse results (`[Esc] Back`).
- **Narrow-Terminal Layout Hardening**: Guaranteed `render_video_list` and `render_top_bar` widths never overflow into the split-pane border `│` or crowd out the Progress Pill, truncated preview metadata (`duration`, `views`, `age`, `"Loading preview..."`) and modal labels/footers cleanly, and aligned compact preview Nerd Font spacing.

## [0.4.0] - 2026-12-07

### Added
- **Background Downloads & Progress Pill**:
  - Downloads now run as independent managed jobs (`DownloadJob`), allowing multiple concurrent MKV video (`Ctrl+D`) and MP3 audio (`Ctrl+A`) downloads while continuing to browse or play videos in `mpv`.
  - Press `Esc` or `B` inside the Downloads modal to minimize active transfers to the background, and track live progress from the clickable top-bar **Progress Pill** (`⠋ ↓ 62% · 12.4MiB/s [Ctrl+T]`, adapting smoothly down to 80-column terminals) with completion/error toasts.
  - Press `Ctrl+T` (or click the Progress Pill) anytime to open the Downloads manager (`↑/↓` select, `X`/`Ctrl+C` cancel active or remove finished, `C` clear finished), with automatic duplicate active-download detection and a live **Active Downloads** confirmation guard if you attempt to quit while transfers are running.
- **Bracketed Paste Support**: Enables terminal `EnableBracketedPaste` / `DisableBracketedPaste` so pasting URLs containing newlines, `<...>` wrappers, or leading `?` inserts atomically without auto-submitting or opening Help.
- **Metadata Icon Fallback & CLI Override Flags**: Added `icons = "auto" | "nerd" | "plain"` in `config.toml` (auto-falling back to plain Unicode on macOS `Apple_Terminal` and Linux TTY) plus `--plain-icons`, `--nerd-icons`, `--video`, `--resume`, and `--no-ytdlp` CLI flags.

### Fixed
- **Safe Isolated Download Staging & Collision Disambiguation**: Each download now stages temporary files in a unique `.yfyt-dl-<pid>-<seq>/` directory inside `download_dir`, guaranteeing cancellation can never delete unrelated user files, while atomically moving completed media with non-clobbering ` (2)` suffixes on filename collisions.
- **Vertical Video (YouTube Shorts) Resolution Handling**: Uses the short edge `min(w, h)` when parsing `yt-dlp -F` formats and aspect-ratio-aware format selectors so `1080x1920` Shorts are labeled `1080p · Full HD` and never downgraded to 480p.
- **State-Machine & Cookie Reliability**: Incremented `search_id` on `open_watch_history()` and search cancel, added `req_id` to `FormatsLoaded` to drop stale error toasts, prioritized in-session browser selection over broken `explicit_cookies`, and reopened `CookieConsent` when `mpv` fails with exit code 2 using saved cookies.
- **Watch History & `mpv` Feedback**: Stopped unplayed buffering quits (`played == false`) from polluting Watch History, preserved prior resume/`✓ Completed` progress when closing within `< 5s`, dynamically recomputed `age_display` from `upload_ts`, surfaced non-zero/spawn `mpv` failures as error toasts, and added `♪ Audio only (bestaudio)` + `[0]` restart-from-`0:00` in `--audio` mode's `Ctrl+R` picker.
- **Responsive UI, Async Clipboard & Input Polish**: Pinned `[?]`/`[F1] Help` and `[Esc]` on the right edge of the footer so they never clip on 80–120 col terminals, eliminated horizontal title column jitter while scrolling past watched badges, moved `Ctrl+Y` clipboard copying off the main thread with `tmux`/`screen` OSC 52 passthrough, guarded destructive clear modals to require `Y`, returned empty `Enter` on Search to existing Browse results instead of quitting, and prevented orphaned combining marks in horizontally scrolled inputs.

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
