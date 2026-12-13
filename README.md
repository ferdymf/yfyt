<div align="center">

# ▶ yfyt

**Minimalist, fast YouTube TUI & CLI written in Rust.**

[![CI](https://github.com/ferdymf/yfyt/actions/workflows/ci.yml/badge.svg)](https://github.com/ferdymf/yfyt/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ferdymf/yfyt?label=Release)](https://github.com/ferdymf/yfyt/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-white.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](https://www.rust-lang.org/)

*Inspired by the [`ytfzf`](https://github.com/pystardust/ytfzf) workflow — rebuilt from scratch with [`ratatui`](https://ratatui.rs/), native HTTP/2 search, [`nucleo`](https://github.com/helix-editor/nucleo) fuzzy matching, and zero-flicker terminal thumbnail previews.*

</div>

---

## Preview

<p align="center">
  <img src="preview.png" alt="yfyt minimalist YouTube TUI preview in Kitty" width="100%" />
</p>

> Uses your terminal's native background (`Color::Reset`) so transparency and monochrome/minimal themes blend seamlessly.

---

## Features

- **Fast Native HTTP/2 Search**: Queries YouTube's InnerTube API directly (first page appears in ~0.5–0.8s while pages 2–3 stream asynchronously in the background), with automatic transparent fallback to `yt-dlp` if InnerTube is unavailable.
- **Direct URL, Playlist & Channel Support**: Pass or paste any YouTube video URL (`watch?v=`, `youtu.be/`, `shorts/`, `live/`, including `&t=` timestamps), playlist URL (`playlist?list=`, or `watch?v=...&list=...` focusing the exact video in playlist order), or channel URL (`/@handle`, `/channel/...`, including `/videos`, `/shorts`, and `/streams` tabs) directly via CLI or inside the Search box — powered by fast native InnerTube `/browse` with live pagination and automatic `yt-dlp` fallback.
- **Continue Watching (Watch History & Resume)**: Automatically tracks playback progress via a lightweight ephemeral `mpv` Lua hook (stored privately at `0600` in `watch_history.json`) and resumes half-watched videos right where you left off. Press `Ctrl+H` (or run `yfyt --history`) to browse your Watch History with inline `↺` / `✓` progress badges, toggle resume vs. `0:00` (`0` / `R`) in the resolution picker, or disable auto-resume with `--no-resume` / `resume = false`.
- **Quick Help Overlay**: Press `F1` anywhere (or `?` when the search/filter box is empty) to open a responsive cheatsheet modal (2-column layout on wide screens, scrollable single column on compact terminals) with your active session settings.
- **Zero-Flicker Thumbnail Previews**: Parallel HTTP/2 prefetch worker pool + atomic disk cache (auto-evicts oldest thumbnails above 200 MB) rendered via Kitty Graphics Protocol (Unicode virtual placeholders), Sixel, iTerm2, or Unicode Halfblocks.
- **Instant Live Fuzzy Filtering & Sorting**: Type directly on the results screen to fuzzy-filter with `nucleo-matcher` (Helix's fuzzy engine) with matched-character highlighting, and cycle sort order (**Newest** → **Relevance** → **Views**) via `Ctrl+O` while preserving your selected video.
- **Fish-Style Search History**: Inline ghost-text autosuggestions (`→` / `Tab`), scrollable recent history (`↓` / `↑`), single-entry deletion (`Ctrl+X` / `Del`), and clear-all confirmation modal (`Ctrl+K`), stored privately (`0600`) with atomic writes.
- **In-TUI Resolution Picker, Background Downloads & Progress Pill**:
  - Fetches available resolutions (`4K`, `2K`, `1080p`, `720p`, etc., with proper short-edge handling for vertical YouTube Shorts) via `yt-dlp -F` with debounced background pre-warming (`350ms` idle hover for instant picker opening), per-session caching, and AV1 exclusion by default for smooth hardware decode compatibility.
  - Press `Enter` while formats are loading to jump straight into `Best (auto)`.
  - Streams live MKV video (`Ctrl+D`) or MP3 audio (`Ctrl+A`) downloads with a smooth braille progress bar (`⣿` / `⣀`), supporting multiple concurrent downloads in isolated per-job staging directories (safe non-clobbering filenames on re-downloads).
  - Press `Esc` or `B` inside the Downloads modal to send active downloads to the **background**—keep browsing or even watching videos in `mpv` while tracking live progress in the clickable top-bar **Progress Pill** (`⠋ ↓ 62% · 12.4MiB/s [Ctrl+T]`).
  - Press `Ctrl+T` (or click the Progress Pill) anytime to inspect all active/finished transfers, cancel a job (`X` / `Ctrl+C`, cleaning only its isolated staging files), or clear completed entries (`C`), with a quit confirmation guard if you try to exit while downloads are still running.
- **Responsive Monochrome Layout**: Automatically adapts across wide split-pane monitors (`>= 100` cols), standard `80×24` terminals (`72–99` cols, keeping thumbnail previews visible), and narrow tiling-WM splits (`< 72` cols), with Unicode/CJK/emoji-accurate column alignment and full mouse click, double-click, and scroll support.
- **On-Demand Age-Restricted Video Support**: Normal browsing and playback stay 100% cookie-free; when YouTube requires an age-verified / signed-in account, `yfyt` detects local browser profiles (Firefox, Zen, LibreWolf, Floorp, Waterfox, Brave & Brave Origin/Beta/Nightly, Chrome, Chromium, Thorium, Helium, Vivaldi, Edge, Opera, Safari) and asks for explicit confirmation (`Enter` for session only, `S` to remember the browser name, `Esc` to cancel). `yfyt` never reads or stores cookie data itself — it forwards `--cookies-from-browser` directly to `yt-dlp` and `mpv`.
- **Cross-Platform Friendly**: Follows XDG Base Directory paths on Linux and native paths on macOS, respects your `~/.config/mpv/mpv.conf`, supports `wl-copy`, `xclip`, `xsel`, `pbcopy`, and falls back to OSC 52 terminal clipboard.

---

## Terminal Image Support

Thumbnail previews are powered by [`ratatui-image`](https://github.com/benjajaja/ratatui-image) and auto-detected on startup:

| Terminal | Graphics Protocol |
|---|---|
| **Kitty**, **Ghostty** | Kitty Graphics Protocol (Unicode virtual placeholders) |
| **WezTerm**, **iTerm2** | iTerm2 inline images |
| **Foot**, **XTerm**, **mlterm**, **Contour** | Sixel |
| **Alacritty**, **GNOME Terminal**, **SSH / tmux** | Unicode Halfblocks fallback |

---

## Dependencies

### Required
- **`yt-dlp`** — format extraction, video/audio downloads, and search fallback
- **`mpv`** — video and audio playback

### Recommended / Optional
- **JavaScript runtime (`deno`, `node`, `qjs`, or `bun`)** — required by `yt-dlp >= 2025.11.12` for full YouTube format support (auto-detected)
- **`ffmpeg`** — required for merging video+audio (`Ctrl+D`) and MP3 conversion (`Ctrl+A`)
- **Clipboard CLI** (`wl-copy`, `xclip`, `xsel`, or macOS `pbcopy`) — automatic OSC 52 fallback if absent
- **Nerd Font** — recommended for metadata icons (`󰀓`, `󰔛`, `󰈈`, `󰃰`)

<details>
<summary>Quick install commands by platform</summary>

**Arch Linux**
```bash
sudo pacman -S yt-dlp mpv ffmpeg deno wl-clipboard
```

**Debian / Ubuntu**
```bash
sudo apt install mpv ffmpeg wl-clipboard # or xclip
# Install latest yt-dlp via pipx or official release binary:
# https://github.com/yt-dlp/yt-dlp#installation
```

**Fedora**
```bash
sudo dnf install yt-dlp mpv ffmpeg wl-clipboard
```

**macOS (Homebrew)**
```bash
brew install yt-dlp mpv ffmpeg deno
```

</details>

---

## Installation

### Quick Install (Linux & macOS — Recommended, no Rust required)

Auto-detects Linux/macOS (`x86_64` or `arm64`, including native Apple Silicon under Rosetta), verifies `SHA256SUMS.txt`, and installs to `~/.local/bin/yfyt`:

```bash
curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh
```

Optional installer flags:
```bash
# Install a specific version:
curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh -s -- --version v0.5.1

# Install system-wide (e.g. /usr/local/bin):
curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sudo sh -s -- --dir /usr/local/bin

# Uninstall:
curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh -s -- --uninstall
```

### Homebrew (macOS & Linux)

Installs `yfyt` together with its runtime dependencies (`yt-dlp`, `mpv`, `ffmpeg`, `deno`):

```bash
brew tap ferdymf/yfyt https://github.com/ferdymf/yfyt
brew install yfyt
```

### Arch Linux (`PKGBUILD`)

Build and install the prebuilt binary package (`yfyt-bin`, supports `x86_64` & `aarch64`):

```bash
git clone https://github.com/ferdymf/yfyt.git
cd yfyt/packaging/aur
makepkg -si
```

### Manual Prebuilt Binaries

Download the latest release archive (`linux`/`macos`, `x86_64`/`arm64`) from [**GitHub Releases**](https://github.com/ferdymf/yfyt/releases/latest):

```bash
# Example (Linux x86_64 — adjust os & arch for your platform):
tar -xzf yfyt-v0.5.1-linux-x86_64.tar.gz
install -Dm755 yfyt-v0.5.1-linux-x86_64/yfyt ~/.local/bin/yfyt
```

### Install directly with Cargo

Requires Rust **1.88+** (Edition 2024).

```bash
cargo install --git https://github.com/ferdymf/yfyt.git
```

### Build from source
```bash
git clone https://github.com/ferdymf/yfyt.git
cd yfyt
cargo install --path .
```

Or build a standalone stripped release binary:
```bash
cargo build --release
# Binary is produced at ./target/release/yfyt
```

Optional shell alias (`~/.zshrc` or `~/.bashrc`):
```sh
alias yt='yfyt'
```

---

## Usage

```bash
yfyt                                     # Open interactive search screen
yfyt "rust programming"                  # Search directly
yfyt "https://youtu.be/5C_HPTJg5ek?t=45" # Open a direct YouTube video (honors &t= timestamp)
yfyt "https://www.youtube.com/playlist?list=PL..." # Browse & filter a playlist in order
yfyt "https://www.youtube.com/@Fireship" # Browse a channel's latest videos
yfyt --history                           # Open Watch History (Continue Watching) directly
yfyt --no-resume "rust"                  # Start videos from 0:00 instead of auto-resuming
yfyt --audio "lofi beats"                # Default Enter plays audio only via mpv
yfyt --download "tutorial"               # Default Enter opens download resolution picker
yfyt --sort views --quality 1080 "rust"  # Custom default sort & direct 1080p playback
yfyt --ytdlp "query"                     # Force yt-dlp search backend instead of InnerTube
yfyt --cookies-from-browser firefox "q"  # Explicitly use browser cookies for playback/downloads
yfyt --cookies ~/cookies.txt "q"         # Explicitly use a Netscape cookies.txt file
yfyt --no-cookies "q"                    # Disable saved cookie preference & prompts
yfyt --init-config                       # Generate a commented default config.toml
yfyt --config ~/my-yfyt.toml "q"         # Load a custom config file
yfyt -- --query-with-dashes              # Pass queries beginning with "--"
yfyt --help                              # Show CLI help & environment variables
yfyt --version                           # Print version
```

> Note: `--audio` and `--download` only change what plain `Enter` does — explicit shortcuts (`Ctrl+D`, `Ctrl+A`, `Ctrl+Y`) always keep their dedicated actions.

---

## Keybindings

### Search Screen
| Key / Mouse | Action |
|---|---|
| `Enter` | Search query or open pasted video / playlist / channel URL (or quit if empty) |
| `Ctrl+H` | Open Watch History (Continue Watching) |
| `Ctrl+T` | Open Downloads manager / view background transfers |
| `↓` / `↑` *(or `Ctrl+N` / `Ctrl+P`)* | Navigate recent search history |
| `→` / `Tab` | Accept Fish-style ghost-text suggestion |
| `Ctrl+X` *(or `Del` at end of line)* | Delete selected history entry |
| `Ctrl+K` | Clear all search history (confirmation modal) |
| `←` / `→` / `Home` / `End` *(or `Ctrl+A` / `Ctrl+E`)* | Move text cursor |
| `Ctrl+W` / `Ctrl+U` | Delete previous word / clear to start of line |
| `F1` *(or `?` when input is empty)* | Toggle Quick Help overlay |
| `Esc` | Unselect history / return to previous results / quit |
| `Ctrl+C` / `Ctrl+D` *(when empty)* | Quit |
| Click / Double-click / Scroll | Select / search immediately / scroll history |

### Browse Screen
| Key / Mouse | Action |
|---|---|
| Any printable characters | Live fuzzy filter results |
| `↑` / `↓` *(or `Ctrl+P` / `Ctrl+N`)* | Move selection |
| `PgUp` / `PgDn` / `Home` / `End` | Jump half-page / top / bottom |
| `Enter` *(or double-click)* | Play / resume video (or audio / download per CLI flag & `quality`) |
| `Ctrl+R` | Always open resolution picker (with `0`/`R` resume toggle) |
| `Ctrl+D` | Download video (select resolution → MKV) |
| `Ctrl+A` | Download best-quality MP3 audio |
| `Ctrl+T` *(or click Progress Pill)* | Open Downloads manager / view background transfers |
| `Ctrl+Y` | Copy video URL to clipboard |
| `Ctrl+O` | Cycle sort order (`Newest` → `Relevance`/`Order`/`Recent` → `Views`) |
| `Ctrl+H` | Open Watch History (Continue Watching) |
| `Ctrl+X` / `Ctrl+K` *(in Watch History)* | Remove selected entry / clear all Watch History |
| `Ctrl+S` | Open Search screen for a new query or URL |
| `Ctrl+L` | Load next page of results / playlist *(also auto-loads near bottom)* |
| `F1` *(or `?` when filter is empty)* | Toggle Quick Help overlay |
| `Backspace` / `Ctrl+W` / `Ctrl+U` | Edit / clear fuzzy filter |
| `Esc` | Clear filter (first press) / back to Search |
| `Ctrl+C` | Quit |

### Modals (Resolution / Download / Cookie Consent / Quick Help / Confirm)
| Key | Action |
|---|---|
| `↑` / `↓` / `j` / `k` / `PgUp` / `PgDn` / `Home` / `End` / `Ctrl+P` / `Ctrl+N` | Move selection / scroll Quick Help |
| `Enter` | Confirm selection (skip loading to `Best (auto)`, or allow browser cookies for this session) |
| `0` / `R` *(Resolution Play modal)* | Toggle resume at last timestamp vs. start from `0:00` |
| `Esc` / `B` *(Downloads modal)* | Hide active downloads to background (keep running with top-bar Progress Pill) |
| `X` / `C` *(Downloads modal)* | Cancel active (or remove finished) download / clear all finished entries |
| `S` / `X` *(Cookie Consent modal)* | Remember selected browser preference / forget saved preference |
| `Esc` / `Ctrl+C` *(or `F1` / `?` in Help)* | Close modal (or cancel active download with `Ctrl+C`) |

---

## Configuration

Configuration precedence: **CLI flags > Environment variables (`YFYT_*`) > `config.toml` > defaults**.

### Config File (`config.toml`)

Generate a commented starter config file (never overwrites an existing file):

```bash
yfyt --init-config
```

Default config path:
- **Linux**: `$XDG_CONFIG_HOME/yfyt/config.toml` (`~/.config/yfyt/config.toml`)
- **macOS**: `~/Library/Application Support/yfyt/config.toml` *(also checks `~/.config/yfyt/config.toml`)*

Example `config.toml`:

```toml
# Default launch mode: "default" | "audio" | "download"
mode = "default"

# Default sort order: "newest" | "relevance" | "views"
sort = "newest"

# Default video quality on Enter ("ask" opens picker; e.g. "best", "1080", "720" plays directly)
quality = "ask"

# Automatically resume videos from their last watched position (default: true)
resume = true

# Force yt-dlp search instead of InnerTube
force_ytdlp_search = false

# UI glyph set: "auto" (Nerd Font unless NO_NERD_FONT=1) | "nerd" | "plain"
icons = "auto"

# Custom directories (supports leading "~/")
download_dir = "~/Videos/yfyt"
# cache_dir = "~/.cache/yfyt"
# state_dir = "~/.local/state/yfyt"

# Extra flags passed to mpv (array or shell-quoted string)
mpv_args = ["--hwdec=vaapi", "--ao=pipewire"]

# Optional explicit browser cookies
# cookies_from_browser = "firefox"
# cookies_file = "~/.config/yt-dlp/cookies.txt"
# disable_cookies = false
```

### Environment Variables

| Variable | Linux Default | macOS Default | Purpose |
|---|---|---|---|
| `YFYT_CONFIG` | `~/.config/yfyt/config.toml` | `~/Library/Application Support/yfyt/config.toml` | Custom `config.toml` path |
| `YFYT_CACHE_DIR` | `$XDG_CACHE_HOME/yfyt` (`~/.cache/yfyt`) | `~/Library/Caches/yfyt` | Thumbnail disk cache |
| `YFYT_STATE_DIR` | `$XDG_STATE_HOME/yfyt` (`~/.local/state/yfyt`) | `~/Library/Application Support/yfyt` | Search history, watch history & saved cookie browser name |
| `YFYT_DOWNLOAD_DIR` | `$XDG_VIDEOS_DIR/yfyt` (`~/Videos/yfyt`) | `~/Movies/yfyt` | Video & MP3 downloads |
| `YFYT_MPV_ARGS` | *(empty)* | *(empty)* | Extra flags passed to `mpv` (supports quotes) |
| `YFYT_COOKIES_FROM_BROWSER` | *(empty)* | *(empty)* | Default browser for YouTube cookies (e.g. `firefox`) |
| `YFYT_COOKIES` | *(empty)* | *(empty)* | Path to a Netscape `cookies.txt` file |

---

## Architecture

| Module | Responsibility |
|---|---|
| [`src/main.rs`](src/main.rs) | CLI entrypoint, async event loop, signal handling (`SIGINT`/`SIGTERM`), terminal & `mpv` handoff |
| [`src/app/`](src/app) | Modular state machine (`search`, `browse`, `messages`, `modals`), fuzzy filtering (`nucleo`), sorting, history navigation, thumbnail & format prefetch |
| [`src/ui/`](src/ui) | Modular monochrome `ratatui` renderer (`bars`, `search`, `browse`, `modals`, `text`), grapheme-safe layout, Kitty/Sixel/Halfblock image pane |
| [`src/youtube.rs`](src/youtube.rs) | Native HTTP/2 YouTube InnerTube search, direct URL/playlist/channel fetching, `yt-dlp` fallback, `-F` format parser, cancellable downloader |
| [`src/cache.rs`](src/cache.rs) | Atomic thumbnail disk cache, background size eviction (200 MB cap), stale `.part` cleanup |
| [`src/history.rs`](src/history.rs) | Deduplicated MRU search history (`0600` atomic writes), prefix autosuggestion |
| [`src/watch_history.rs`](src/watch_history.rs) | Persistent MRU Watch History & playback resume positions (`watch_history.json`, `0600` atomic writes) |
| [`src/models.rs`](src/models.rs) | Data models, view/duration/age formatters, control-char sanitizer, braille progress bar renderer |
| [`src/config.rs`](src/config.rs) | CLI flag parser, XDG/macOS path resolution, dependency & JS runtime auto-detection |
| [`src/cookies.rs`](src/cookies.rs) | Cross-platform browser profile detection, auth-error classification, and `yt-dlp`/`mpv` cookie forwarding |
| [`src/clipboard.rs`](src/clipboard.rs) | Wayland (`wl-copy`), X11 (`xclip`/`xsel`), macOS (`pbcopy`), and OSC 52 clipboard support |

---

## Troubleshooting

- **Missing resolutions or `yt-dlp` format warnings**: Install `deno` (recommended) or `node` — `yfyt` detects them automatically and passes `--js-runtimes` to `yt-dlp` and `mpv`.
- **Icons show as boxes (`□`)**: Configure your terminal to use a [Nerd Font](https://www.nerdfonts.com/) (e.g. JetBrainsMono Nerd Font, FiraCode Nerd Font), or switch to standard Unicode glyphs with `yfyt --plain-icons` / `icons = "plain"` in `config.toml`.
- **Hardware decoding issues in `mpv`**: By default `yfyt` passes `--hwdec=auto-safe` and respects `~/.config/mpv/mpv.conf`. Override via `YFYT_MPV_ARGS="--hwdec=no"` or your preferred backend.
- **Age-restricted / sign-in required videos**: `yfyt` automatically detects age-restricted videos and prompts to use your local browser's cookies via `yt-dlp` / `mpv`. On Linux, **Firefox** works out of the box without keyring decryption; Chromium/Brave require an unlocked OS keyring (or pass `--cookies /path/to/cookies.txt`). On macOS, Safari requires Full Disk Access for your terminal.
- **InnerTube search fails or returns unexpected results**: Run with `yfyt --ytdlp "<query>"` (note that `yfyt` already falls back to `yt-dlp` automatically on network/schema errors).

---

## Development & Testing

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                    # Offline unit & UI snapshot tests
cargo test -- --ignored       # Live InnerTube, yt-dlp fallback, format & cancel-cleanup tests
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines and [CHANGELOG.md](CHANGELOG.md) for release notes.

---

## License

Licensed under the [MIT License](LICENSE).
