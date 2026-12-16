<div align="center">

<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/logo-light.svg" />
    <img src="assets/logo-dark.svg" alt="yfyt" width="210" />
  </picture>
</p>

**Minimalist, fast YouTube TUI & CLI written in Rust.**

[![CI](https://github.com/ferdymf/yfyt/actions/workflows/ci.yml/badge.svg)](https://github.com/ferdymf/yfyt/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ferdymf/yfyt?label=Release)](https://github.com/ferdymf/yfyt/releases/latest)
[![Platforms](https://img.shields.io/badge/Platforms-Linux%20%7C%20macOS%20%7C%20Windows-blue.svg)](#installation)
[![License: MIT](https://img.shields.io/badge/License-MIT-white.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](https://www.rust-lang.org/)

*Inspired by [`ytfzf`](https://github.com/pystardust/ytfzf) — rebuilt in Rust with [`ratatui`](https://ratatui.rs/), fast native search, fuzzy filtering, and terminal thumbnail previews.*

</div>

---

<p align="center">
  <img src="preview.png" alt="yfyt minimalist YouTube TUI preview in Kitty" width="100%" />
</p>

> Uses your terminal's native background (`Color::Reset`) so transparency and custom themes blend seamlessly.

## Features

- **Cross-Platform (Linux, macOS & Windows)**: Native binaries and platform integrations (native clipboard, process-tree cleanup, browser profile detection, and 0% idle CPU) across all three operating systems.
- **Fast Native Search**: Queries YouTube directly over HTTP/2 (~0.5s) with background pagination and automatic `yt-dlp` fallback.
- **Videos, Playlists & Channels**: Open any YouTube video (`&t=` supported), playlist, or channel URL (`/@handle`, `/videos`, `/shorts`, `/streams`) via CLI or Search, and step back from channels or Watch History with `Esc`.
- **Thumbnail Previews**: Zero-flicker cached previews via Kitty, iTerm2, Sixel, or Unicode Halfblocks.
- **Live Fuzzy Filter & Sorting**: Type to filter results instantly, and cycle `Newest` / `Relevance` / `Views` with `Ctrl+O`.
- **Continue Watching**: Tracks `mpv` playback progress privately and resumes where you left off (`Ctrl+H` or `--history`).
- **Resolution Picker & Background Downloads**: Pick video quality (with instant background pre-warming) or download video (`Ctrl+D`, MKV/MP4/WebM) and audio (`Ctrl+A`, MP3/M4A/Opus/FLAC) in the background with multi-fragment acceleration, live `Video`/`Audio` phase progress, and a Progress Pill (`Ctrl+T`).
- **Fish-Style Search History**: Ghost-text autosuggestions (`→` / `Tab`), recent history navigation, and quick delete.
- **On-Demand Age-Restricted Support**: Cookie-free by default; prompts to forward your local browser cookies to `yt-dlp`/`mpv` only when required.
- **Responsive & Mouse-Ready**: Adapts cleanly to wide, `80×24`, and narrow splits with click, double-click, scroll, and full modal mouse support.

---

## Requirements

- **Required**: [`yt-dlp`](https://github.com/yt-dlp/yt-dlp) and [`mpv`](https://mpv.io/)
- **Recommended**: `ffmpeg` (video merge & audio conversion), `deno` or `node` (for full `yt-dlp` YouTube formats), and a [Nerd Font](https://www.nerdfonts.com/) (or use `--plain-icons`)

<details>
<summary>Install dependencies by platform</summary>

```bash
# Arch Linux
sudo pacman -S yt-dlp mpv ffmpeg deno wl-clipboard

# Debian / Ubuntu (install latest yt-dlp via pipx or GitHub release)
sudo apt install mpv ffmpeg wl-clipboard

# Fedora
sudo dnf install yt-dlp mpv ffmpeg wl-clipboard

# macOS (Homebrew)
brew install yt-dlp mpv ffmpeg deno

# Windows (Scoop — recommended)
scoop install yt-dlp mpv ffmpeg deno

# Windows (Winget — plus mpv in PATH; clipboard works natively)
winget install yt-dlp.yt-dlp Gyan.FFmpeg DenoLand.Deno
```

</details>

---

## Installation

### Quick Install (Linux & macOS — Recommended)

Downloads the verified prebuilt binary to `~/.local/bin/yfyt` (supports `x86_64` & `arm64`):

```bash
curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh
```

<details>
<summary>Installer options (pin version, custom dir, uninstall)</summary>

```bash
# Pin a specific version
curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh -s -- --version v0.9.0

# Install system-wide
curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sudo sh -s -- --dir /usr/local/bin

# Uninstall
curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh -s -- --uninstall
```

</details>

### Quick Install (Windows — PowerShell)

Downloads the verified prebuilt binary (`x86_64`, also runs on Windows ARM64) to `%LOCALAPPDATA%\Programs\yfyt\yfyt.exe` and adds it to your User `PATH`:

```powershell
irm https://raw.githubusercontent.com/ferdymf/yfyt/main/install.ps1 | iex
```

<details>
<summary>Windows installer options (pin version, custom dir, uninstall)</summary>

```powershell
# Pin a specific version
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/ferdymf/yfyt/main/install.ps1))) -Version v0.9.0

# Install to a custom directory
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/ferdymf/yfyt/main/install.ps1))) -Dir "$HOME\bin"

# Uninstall
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/ferdymf/yfyt/main/install.ps1))) -Uninstall
```

</details>

### Homebrew (macOS & Linux)

Installs `yfyt` along with `yt-dlp`, `mpv`, `ffmpeg`, and `deno`:

```bash
brew tap ferdymf/yfyt https://github.com/ferdymf/yfyt
brew install yfyt
```

### Arch Linux (`PKGBUILD`)

```bash
git clone https://github.com/ferdymf/yfyt.git
cd yfyt/packaging/aur && makepkg -si
```

### Cargo (Rust 1.88+)

```bash
cargo install --git https://github.com/ferdymf/yfyt.git
```

> Prebuilt `.tar.gz` (Linux/macOS) and `.zip` (Windows) archives are also available on [**GitHub Releases**](https://github.com/ferdymf/yfyt/releases/latest). Optional shell alias: `alias yt='yfyt'`.

---

## Usage

```bash
yfyt                                     # Open interactive search
yfyt "rust programming"                  # Search directly
yfyt "https://youtu.be/5C_HPTJg5ek?t=45" # Open a video (honors &t= timestamp)
yfyt "https://www.youtube.com/playlist?list=PL..." # Browse a playlist
yfyt "https://www.youtube.com/@Fireship" # Browse a channel
yfyt --history                           # Open Watch History (Continue Watching)
yfyt --audio "lofi beats"                # Defaults Actions to Play Audio Only
yfyt --download "tutorial"               # Defaults Actions to Download Video
yfyt --sort views --quality 1080 "rust"  # Custom sort & direct 1080p playback
yfyt --init-config                       # Generate starter config.toml
yfyt --help                              # View all CLI flags & options
```

---

## Keybindings

> Press `F1` (or `?` when input is empty) anywhere in `yfyt` to open the built-in cheatsheet.

### Browse Screen
| Key / Mouse | Action |
|---|---|
| Type any text | Live fuzzy filter (`Backspace` / `Ctrl+W` / `Ctrl+U` to edit) |
| `↑` / `↓` *(or `Ctrl+P` / `Ctrl+N`)* | Move selection (`PgUp`/`PgDn`/`Home`/`End` to jump) |
| `Enter` *(or double / right-click)* | Open per-video **Actions** menu *(Play, Audio, Download, Copy, Channel…)* |
| `Ctrl+R` | Direct resolution picker *(bypasses Actions menu)* |
| `Ctrl+D` / `Ctrl+A` | Download video / audio *(format configurable in `config.toml`)* |
| `Ctrl+T` *(or click Progress Pill)* | Open Downloads manager |
| `Ctrl+Y` | Copy video URL to clipboard |
| `Ctrl+O` | Cycle sort (`Newest` → `Relevance` → `Views`) |
| `Ctrl+G` | Open selected video's channel |
| `Ctrl+H` | Open Watch History (`Ctrl+X` delete, `Ctrl+K` clear all) |
| `Ctrl+S` | Open Search screen |
| `Ctrl+L` | Load next page *(also auto-loads near bottom)* |
| `Esc` / `Ctrl+C` | Clear filter / back (channel, history, or Search) · Quit |

### Search Screen
| Key / Mouse | Action |
|---|---|
| `Enter` | Run search or open URL *(quits if empty)* |
| `↓` / `↑` | Navigate recent search history |
| `→` / `Tab` | Accept ghost-text suggestion |
| `Ctrl+X` / `Ctrl+K` | Delete selected history entry / clear all history |
| `Ctrl+H` / `Ctrl+T` | Open Watch History / Downloads manager |
| `Esc` / `Ctrl+C` | Return to previous results / quit |

### Modals
| Key / Mouse | Action |
|---|---|
| `↑` / `↓` / `j` / `k` | Navigate list or scroll Help |
| `Enter` | Confirm *(skips loading straight to `Best (auto)` / `Audio only` in picker)* |
| Click / outside click | Select option, toggle resume, or dismiss modal |
| `0` | Toggle resume vs. start from `0:00` *(Actions & Resolution modals)* |
| `B` / `Esc` | Send active downloads to background *(Downloads modal)* |
| `R` / `X` / `C` | Retry failed/cancelled, cancel/remove, or clear finished downloads |

---

## Configuration

Precedence: **CLI flags > Environment variables (`YFYT_*`) > `config.toml` > defaults**.

Generate a starter config file with `yfyt --init-config`:
- **Linux**: `~/.config/yfyt/config.toml`
- **macOS**: `~/Library/Application Support/yfyt/config.toml`
- **Windows**: `%APPDATA%\yfyt\config.toml`

```toml
mode = "default"        # "default" | "audio" | "download"
sort = "newest"         # "newest" | "relevance" | "views"
quality = "ask"         # "ask" | "best" | "1080" | "720" | ...
resume = true           # Auto-resume unfinished videos
icons = "auto"          # "auto" | "nerd" | "plain"
download_fragments = 4  # Concurrent DASH/HLS fragments (1..=16)
video_format = "mkv"    # "mkv" | "mp4" | "webm"
audio_format = "mp3"    # "mp3" | "m4a" | "opus" | "flac"
download_dir = "~/Videos/yfyt"
# mpv_args = ["--hwdec=vaapi"]
# cookies_from_browser = "firefox"
# cookies_file = "~/.config/yt-dlp/cookies.txt"
```

<details>
<summary>Environment variables</summary>

| Variable | Purpose |
|---|---|
| `YFYT_CONFIG` | Custom `config.toml` path |
| `YFYT_CACHE_DIR` | Thumbnail cache directory |
| `YFYT_STATE_DIR` | Search history, watch history & saved cookie browser |
| `YFYT_DOWNLOAD_DIR` | Video & audio download directory |
| `YFYT_MPV_ARGS` | Extra flags passed to `mpv` (supports quotes) |
| `YFYT_COOKIES_FROM_BROWSER` | Default browser for YouTube cookies (e.g. `firefox`) |
| `YFYT_COOKIES` | Path to a Netscape `cookies.txt` file |

</details>

---

## Terminal Image Support

Auto-detected on startup via [`ratatui-image`](https://github.com/benjajaja/ratatui-image):

| Terminal | Protocol |
|---|---|
| **Kitty**, **Ghostty** | Kitty Graphics Protocol |
| **WezTerm**, **iTerm2** | iTerm2 inline images |
| **Foot**, **XTerm**, **Contour**, **Windows Terminal** | Sixel *(or Halfblocks fallback)* |
| **Alacritty**, **GNOME Terminal**, **PowerShell**, **tmux / SSH** | Unicode Halfblocks |

---

## Troubleshooting

- **Missing resolutions / format warnings**: Install `deno` or `node` — `yfyt` auto-detects and passes it to `yt-dlp` and `mpv`.
- **Icons show as `□`**: Use a [Nerd Font](https://www.nerdfonts.com/) in your terminal, or run with `--plain-icons` (`icons = "plain"`).
- **Hardware decode issues in `mpv`**: Override via `mpv_args = ["--hwdec=no"]` in `config.toml` or `YFYT_MPV_ARGS="--hwdec=no"` (CLI flags take precedence over `mpv.conf`).
- **Age-restricted videos**: `yfyt` prompts to reuse a local browser profile. Firefox works out of the box across Linux, macOS, and Windows. On Linux, Chromium/Brave require an unlocked keyring and `python-secretstorage` (e.g. `sudo pacman -S python-secretstorage`); on Windows, Chromium/Edge/Brave may require closing the browser or using `--cookies /path/to/cookies.txt` due to Windows DPAPI / App-Bound cookie encryption.

---

## Development & License

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

See [CONTRIBUTING.md](CONTRIBUTING.md), [CHANGELOG.md](CHANGELOG.md), and [LICENSE](LICENSE) (MIT).
