use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::cookies::CookieSource;
use crate::models::{FormatOption, SortMode, sanitize_text};

pub const HISTORY_MAX: usize = 500;
pub const CACHE_MAX_BYTES: u64 = 200 * 1024 * 1024; // 200 MB
pub const CACHE_TARGET_BYTES: u64 = 180 * 1024 * 1024; // 180 MB target watermark after eviction
pub const DEFAULT_DOWNLOAD_FRAGMENTS: u8 = 4;

pub const DEFAULT_CONFIG_TEMPLATE: &str = r#"# yfyt configuration file
# Precedence: CLI flags > Environment variables (YFYT_*) > config.toml > defaults

# Default top action in the Actions menu: "default" | "audio" | "download"
# mode = "default"

# Default sort order on Browse screen: "newest" | "relevance" | "views"
# sort = "newest"

# Default video quality for Play Video (skips resolution picker when set; Ctrl+R still opens picker):
# "ask" (default) | "best" | "2160" | "1440" | "1080" | "720" | "480" | "360"
# quality = "ask"

# Automatically resume videos from their last watched position (default: true)
# resume = true

# Metadata icon style in preview pane: "auto" | "nerd" | "plain"
# ("auto" uses plain icons on macOS Terminal.app / Linux TTY / legacy Windows conhost, Nerd Font elsewhere)
# icons = "auto"

# Force yt-dlp search backend instead of fast native InnerTube API
# force_ytdlp_search = false

# Download settings (concurrent DASH/HLS fragments: 1..=16; default 4)
# download_fragments = 4
# video_format = "mkv"    # "mkv" | "mp4" | "webm"
# audio_format = "mp3"    # "mp3" | "m4a" | "opus" | "flac"

# Override default directories (supports leading "~/")
# cache_dir = "~/.cache/yfyt"
# state_dir = "~/.local/state/yfyt"
# download_dir = "~/Videos/yfyt"

# Extra flags passed to mpv (TOML array or shell-quoted string)
# mpv_args = ["--hwdec=vaapi", "--ao=pipewire"]

# Browser cookie settings for age-restricted / sign-in-required videos:
# cookies_from_browser = "firefox"
# cookies_file = "~/.config/yt-dlp/cookies.txt"
# disable_cookies = false
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    Default,
    Audio,
    Download,
}

impl LaunchMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "default" | "video" | "play" => Ok(Self::Default),
            "audio" => Ok(Self::Audio),
            "download" => Ok(Self::Download),
            other => Err(format!(
                "Invalid mode \"{other}\" (expected: default, audio, download)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultQuality {
    /// Open the interactive resolution picker when playing/downloading video (default).
    Ask,
    /// Play/download Best (auto) immediately without waiting for `yt-dlp -F`.
    Best,
    /// Play/download up to this resolution height (e.g. 1080, 720, 2160).
    Height(u32),
}

impl DefaultQuality {
    pub fn parse(s: &str) -> Result<Self, String> {
        let lower = s.trim().to_ascii_lowercase();
        match lower.as_str() {
            "ask" | "prompt" => Ok(Self::Ask),
            "best" | "auto" => Ok(Self::Best),
            "4k" => Ok(Self::Height(2160)),
            "2k" => Ok(Self::Height(1440)),
            _ => {
                let digits = lower.strip_suffix('p').unwrap_or(&lower);
                if let Ok(h) = digits.parse::<u32>()
                    && (144..=4320).contains(&h)
                {
                    return Ok(Self::Height(h));
                }
                Err(format!(
                    "Invalid quality \"{s}\" (expected: ask, best, 2160, 1440, 1080, 720, 480, 360)"
                ))
            }
        }
    }

    pub fn to_format_option(self) -> Option<FormatOption> {
        match self {
            Self::Ask => None,
            Self::Best => Some(FormatOption::best_auto()),
            Self::Height(h) => Some(FormatOption::for_height(h)),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum StringOrVec {
    One(String),
    Many(Vec<String>),
}

impl StringOrVec {
    fn into_args(self) -> Vec<String> {
        match self {
            Self::One(s) => split_shell_args(&s),
            Self::Many(v) => v.into_iter().filter(|s| !s.is_empty()).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconMode {
    Auto,
    Nerd,
    Plain,
}

impl IconMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "nerd" | "nerdfont" => Ok(Self::Nerd),
            "plain" | "unicode" | "ascii" | "none" => Ok(Self::Plain),
            other => Err(format!(
                "Invalid icons mode \"{other}\" (expected: auto, nerd, plain)"
            )),
        }
    }

    pub fn use_nerd_icons(self) -> bool {
        match self {
            Self::Nerd => true,
            Self::Plain => false,
            Self::Auto => {
                #[cfg(target_os = "windows")]
                {
                    env::var_os("WT_SESSION").is_some_and(|v| !v.is_empty())
                        || env::var_os("TERM_PROGRAM").is_some_and(|v| !v.is_empty())
                        || env::var_os("WEZTERM_EXECUTABLE").is_some_and(|v| !v.is_empty())
                        || env::var_os("ALACRITTY_WINDOW_ID").is_some_and(|v| !v.is_empty())
                        || env::var("TERM")
                            .ok()
                            .is_some_and(|t| !t.is_empty() && t != "dumb")
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let term_program = env::var("TERM_PROGRAM").unwrap_or_default();
                    let term = env::var("TERM").unwrap_or_default();
                    !(term_program.eq_ignore_ascii_case("Apple_Terminal")
                        || matches!(term.as_str(), "linux" | "dumb" | "vt100"))
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoDownloadFormat {
    Mkv,
    Mp4,
    Webm,
}

impl VideoDownloadFormat {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mkv" => Ok(Self::Mkv),
            "mp4" => Ok(Self::Mp4),
            "webm" => Ok(Self::Webm),
            other => Err(format!(
                "Invalid video_format \"{other}\" (expected: mkv, mp4, webm)"
            )),
        }
    }

    pub fn merge_output_format(self) -> &'static str {
        match self {
            Self::Mkv => "mkv",
            Self::Mp4 => "mp4",
            // Fall back to MKV when a video lacks WebM-compatible codecs (VP8/VP9/AV1 + Opus/Vorbis)
            Self::Webm => "webm/mkv",
        }
    }

    pub fn ytdlp_format_sort(self) -> Option<&'static str> {
        match self {
            Self::Mkv => None,
            Self::Mp4 => Some("res,fps,vcodec:h264,acodec:aac"),
            Self::Webm => Some("res,fps,vcodec:vp9,acodec:opus"),
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Mkv => "MKV",
            Self::Mp4 => "MP4",
            Self::Webm => "WEBM",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDownloadFormat {
    Mp3,
    M4a,
    Opus,
    Flac,
}

impl AudioDownloadFormat {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mp3" => Ok(Self::Mp3),
            "m4a" => Ok(Self::M4a),
            "opus" => Ok(Self::Opus),
            "flac" => Ok(Self::Flac),
            other => Err(format!(
                "Invalid audio_format \"{other}\" (expected: mp3, m4a, opus, flac)"
            )),
        }
    }

    pub fn as_ytdlp_ext(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Opus => "opus",
            Self::Flac => "flac",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3",
            Self::M4a => "M4A",
            Self::Opus => "OPUS",
            Self::Flac => "FLAC",
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    mode: Option<String>,
    sort: Option<String>,
    quality: Option<String>,
    resume: Option<bool>,
    icons: Option<String>,
    force_ytdlp_search: Option<bool>,
    download_fragments: Option<u8>,
    video_format: Option<String>,
    audio_format: Option<String>,
    cache_dir: Option<String>,
    state_dir: Option<String>,
    download_dir: Option<String>,
    mpv_args: Option<StringOrVec>,
    cookies_from_browser: Option<String>,
    cookies_file: Option<String>,
    disable_cookies: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub cache_dir: PathBuf,
    pub download_dir: PathBuf,
    pub history_file: PathBuf,
    pub watch_history_file: PathBuf,
    pub cookie_pref_file: PathBuf,
    pub mode: LaunchMode,
    pub default_sort: SortMode,
    pub default_quality: DefaultQuality,
    pub resume: bool,
    pub nerd_icons: bool,
    pub start_in_history: bool,
    pub initial_query: Option<String>,
    pub force_ytdlp_search: bool,
    pub download_fragments: u8,
    pub video_format: VideoDownloadFormat,
    pub audio_format: AudioDownloadFormat,
    pub explicit_cookies: Option<CookieSource>,
    pub cookies_disabled: bool,
    pub ytdlp_js_args: Vec<String>,
    pub mpv_js_args: Vec<String>,
    pub mpv_extra_args: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum CliOutcome {
    Run(Box<AppConfig>),
    InitConfig(PathBuf),
    Help,
    Version,
}

impl AppConfig {
    pub fn from_args<I: IntoIterator<Item = String>>(args: I) -> Result<CliOutcome, String> {
        Self::from_args_inner(args, true)
    }

    #[cfg(test)]
    pub fn from_args_no_default_config<I: IntoIterator<Item = String>>(
        args: I,
    ) -> Result<CliOutcome, String> {
        Self::from_args_inner(args, false)
    }

    fn from_args_inner<I: IntoIterator<Item = String>>(
        args: I,
        allow_default_config: bool,
    ) -> Result<CliOutcome, String> {
        let mut iter = args.into_iter();
        let _bin = iter.next(); // program name

        let mut cli_mode: Option<LaunchMode> = None;
        let mut cli_sort: Option<SortMode> = None;
        let mut cli_quality: Option<DefaultQuality> = None;
        let mut cli_resume: Option<bool> = None;
        let mut cli_icons: Option<IconMode> = None;
        let mut cli_start_in_history = false;
        let mut cli_force_ytdlp: Option<bool> = None;
        let mut cli_cookies: Option<CookieSource> = None;
        let mut cli_cookies_disabled: Option<bool> = None;
        let mut cli_config_path: Option<PathBuf> = None;
        let mut init_config = false;
        let mut query_parts: Vec<String> = Vec::new();
        let mut parsing_flags = true;

        while let Some(arg) = iter.next() {
            if parsing_flags {
                match arg.as_str() {
                    "--video" => {
                        cli_mode = Some(LaunchMode::Default);
                        continue;
                    }
                    "--audio" => {
                        cli_mode = Some(LaunchMode::Audio);
                        continue;
                    }
                    "--download" => {
                        cli_mode = Some(LaunchMode::Download);
                        continue;
                    }
                    "--history" => {
                        cli_start_in_history = true;
                        continue;
                    }
                    "--resume" => {
                        cli_resume = Some(true);
                        continue;
                    }
                    "--no-resume" => {
                        cli_resume = Some(false);
                        continue;
                    }
                    "--plain-icons" => {
                        cli_icons = Some(IconMode::Plain);
                        continue;
                    }
                    "--nerd-icons" => {
                        cli_icons = Some(IconMode::Nerd);
                        continue;
                    }
                    "--ytdlp" => {
                        cli_force_ytdlp = Some(true);
                        continue;
                    }
                    "--no-ytdlp" => {
                        cli_force_ytdlp = Some(false);
                        continue;
                    }
                    "--sort" => {
                        let Some(val) = iter.next().filter(|v| !v.trim().is_empty()) else {
                            return Err("--sort requires a value (newest, relevance, views)".into());
                        };
                        cli_sort = Some(SortMode::parse(&val)?);
                        continue;
                    }
                    "--quality" => {
                        let Some(val) = iter.next().filter(|v| !v.trim().is_empty()) else {
                            return Err(
                                "--quality requires a value (ask, best, 2160, 1440, 1080, 720, ...)"
                                    .into(),
                            );
                        };
                        cli_quality = Some(DefaultQuality::parse(&val)?);
                        continue;
                    }
                    "--config" => {
                        let Some(val) = iter.next().filter(|v| !v.trim().is_empty()) else {
                            return Err("--config requires a path to a config.toml file".into());
                        };
                        cli_config_path = Some(PathBuf::from(val));
                        continue;
                    }
                    "--init-config" => {
                        init_config = true;
                        continue;
                    }
                    "--cookies-from-browser" => {
                        let Some(val) = iter.next().filter(|v| !v.trim().is_empty()) else {
                            return Err("--cookies-from-browser requires a browser name (e.g. firefox, brave, chrome)".into());
                        };
                        cli_cookies = Some(CookieSource::from_browser_spec(&val));
                        cli_cookies_disabled = Some(false);
                        continue;
                    }
                    "--cookies" => {
                        let Some(val) = iter.next().filter(|v| !v.trim().is_empty()) else {
                            return Err("--cookies requires a path to a cookies.txt file".into());
                        };
                        cli_cookies = Some(CookieSource::File(PathBuf::from(val)));
                        cli_cookies_disabled = Some(false);
                        continue;
                    }
                    "--no-cookies" => {
                        cli_cookies_disabled = Some(true);
                        cli_cookies = None;
                        continue;
                    }
                    "--help" | "-h" => return Ok(CliOutcome::Help),
                    "--version" | "-V" => return Ok(CliOutcome::Version),
                    "--" => {
                        parsing_flags = false;
                        continue;
                    }
                    s if s.starts_with("--sort=") => {
                        let val = s.trim_start_matches("--sort=");
                        cli_sort = Some(SortMode::parse(val)?);
                        continue;
                    }
                    s if s.starts_with("--quality=") => {
                        let val = s.trim_start_matches("--quality=");
                        cli_quality = Some(DefaultQuality::parse(val)?);
                        continue;
                    }
                    s if s.starts_with("--config=") => {
                        let val = s.trim_start_matches("--config=").trim();
                        if val.is_empty() {
                            return Err("--config requires a path to a config.toml file".into());
                        }
                        cli_config_path = Some(PathBuf::from(val));
                        continue;
                    }
                    s if s.starts_with("--cookies-from-browser=") => {
                        let val = s.trim_start_matches("--cookies-from-browser=").trim();
                        if val.is_empty() {
                            return Err("--cookies-from-browser requires a browser name (e.g. firefox, brave, chrome)".into());
                        }
                        cli_cookies = Some(CookieSource::from_browser_spec(val));
                        cli_cookies_disabled = Some(false);
                        continue;
                    }
                    s if s.starts_with("--cookies=") => {
                        let val = s.trim_start_matches("--cookies=").trim();
                        if val.is_empty() {
                            return Err("--cookies requires a path to a cookies.txt file".into());
                        }
                        cli_cookies = Some(CookieSource::File(PathBuf::from(val)));
                        cli_cookies_disabled = Some(false);
                        continue;
                    }
                    s if s.starts_with("--")
                        || (s.starts_with('-')
                            && s.len() >= 2
                            && s.as_bytes()[1].is_ascii_alphabetic()) =>
                    {
                        return Err(format!(
                            "Unknown flag: {s} (use `--` before queries starting with `-`)"
                        ));
                    }
                    _ => {
                        parsing_flags = false;
                    }
                }
            }
            query_parts.push(arg);
        }

        let home = home_dir();

        let env_config_path = if allow_default_config {
            non_empty_env_path("YFYT_CONFIG").map(|p| expand_tilde_path(&p, &home))
        } else {
            None
        };
        let explicit_config_path = cli_config_path
            .map(|p| expand_tilde_path(&p, &home))
            .or(env_config_path);

        if init_config {
            let target = explicit_config_path.unwrap_or_else(|| default_config_write_path(&home));
            return Ok(CliOutcome::InitConfig(target));
        }

        let file_cfg = if let Some(path) = explicit_config_path {
            load_config_file(&path, true)?
        } else if allow_default_config {
            let default_path = resolve_default_config_read_path(&home);
            load_config_file(&default_path, false)?
        } else {
            FileConfig::default()
        };

        let file_mode = match file_cfg.mode.as_deref() {
            Some(m) => Some(LaunchMode::parse(m)?),
            None => None,
        };
        let file_sort = match file_cfg.sort.as_deref() {
            Some(s) => Some(SortMode::parse(s)?),
            None => None,
        };
        let file_quality = match file_cfg.quality.as_deref() {
            Some(q) => Some(DefaultQuality::parse(q)?),
            None => None,
        };

        let file_icons = match file_cfg.icons.as_deref() {
            Some(i) => Some(IconMode::parse(i)?),
            None => None,
        };
        let download_fragments = match file_cfg.download_fragments {
            Some(n) if (1..=16).contains(&n) => n,
            Some(n) => {
                return Err(format!(
                    "Invalid download_fragments {n} (expected an integer between 1 and 16)"
                ));
            }
            None => DEFAULT_DOWNLOAD_FRAGMENTS,
        };
        let video_format = match file_cfg.video_format.as_deref() {
            Some(v) => VideoDownloadFormat::parse(v)?,
            None => VideoDownloadFormat::Mkv,
        };
        let audio_format = match file_cfg.audio_format.as_deref() {
            Some(a) => AudioDownloadFormat::parse(a)?,
            None => AudioDownloadFormat::Mp3,
        };

        let mode = cli_mode.or(file_mode).unwrap_or(LaunchMode::Default);
        let default_sort = cli_sort.or(file_sort).unwrap_or(SortMode::Newest);
        let default_quality = cli_quality.or(file_quality).unwrap_or(DefaultQuality::Ask);
        let resume = cli_resume.or(file_cfg.resume).unwrap_or(true);
        let nerd_icons = cli_icons
            .or(file_icons)
            .unwrap_or(IconMode::Auto)
            .use_nerd_icons();
        let force_ytdlp_search = cli_force_ytdlp
            .or(file_cfg.force_ytdlp_search)
            .unwrap_or(false);

        let initial_query = {
            let joined = query_parts.join(" ");
            let cleaned = sanitize_text(&joined);
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        };

        let cache_dir = resolve_cache_dir(&home, file_cfg.cache_dir.as_deref());
        let state_dir = resolve_state_dir(&home, file_cfg.state_dir.as_deref());
        let download_dir = resolve_download_dir(&home, file_cfg.download_dir.as_deref());
        let history_file = state_dir.join("search_history");
        let watch_history_file = state_dir.join("watch_history.json");
        let cookie_pref_file = state_dir.join("cookie_browser");

        let env_cookies = if allow_default_config {
            resolve_env_cookies(&home)
        } else {
            None
        };
        let file_cookies = resolve_file_cookies(&file_cfg, &home);

        let cookies_disabled = match cli_cookies_disabled {
            Some(v) => v,
            None => {
                if env_cookies.is_some() {
                    false
                } else {
                    file_cfg.disable_cookies.unwrap_or(false)
                }
            }
        };

        let explicit_cookies = if cookies_disabled {
            None
        } else {
            cli_cookies
                .map(|c| expand_cookie_tilde(c, &home))
                .or(env_cookies)
                .or(file_cookies)
        };

        let env_mpv_args = if allow_default_config {
            env::var("YFYT_MPV_ARGS")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|s| split_shell_args(&s))
        } else {
            None
        };
        let mpv_extra_args = env_mpv_args
            .or_else(|| file_cfg.mpv_args.map(StringOrVec::into_args))
            .unwrap_or_default();

        Ok(CliOutcome::Run(Box::new(Self {
            cache_dir,
            download_dir,
            history_file,
            watch_history_file,
            cookie_pref_file,
            mode,
            default_sort,
            default_quality,
            resume,
            nerd_icons,
            start_in_history: cli_start_in_history,
            initial_query,
            force_ytdlp_search,
            download_fragments,
            video_format,
            audio_format,
            explicit_cookies,
            cookies_disabled,
            ytdlp_js_args: Vec::new(),
            mpv_js_args: Vec::new(),
            mpv_extra_args,
            warnings: Vec::new(),
        })))
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.cache_dir)?;
        fs::create_dir_all(&self.download_dir)?;
        if let Some(parent) = self.history_file.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(())
    }

    /// Verify required external binaries (`yt-dlp`, `mpv`) and detect JS runtime + optional tools.
    pub fn check_deps(&mut self) -> Result<(), String> {
        let required = ["yt-dlp", "mpv"];
        let missing: Vec<&str> = required
            .iter()
            .copied()
            .filter(|cmd| !command_exists(cmd))
            .collect();

        if !missing.is_empty() {
            #[cfg(target_os = "windows")]
            let hint = "Install with Scoop or Winget (e.g. scoop install yt-dlp mpv ffmpeg deno).";
            #[cfg(not(target_os = "windows"))]
            let hint = "Install with your package manager (e.g. pacman, apt, dnf, or brew).";
            return Err(format!(
                "Missing dependencies: {}\n  ›  {hint}",
                missing.join(", ")
            ));
        }

        // yt-dlp >= 2025.11.12 needs an external JS runtime for full YouTube support.
        // Only deno is enabled by default; node / quickjs / bun must be requested explicitly.
        if command_exists("deno") {
            // default
        } else if command_exists("node") {
            self.ytdlp_js_args = vec!["--js-runtimes".into(), "node".into()];
            self.mpv_js_args = vec!["--ytdl-raw-options-append=js-runtimes=node".into()];
        } else if command_exists("qjs") {
            self.ytdlp_js_args = vec!["--js-runtimes".into(), "quickjs".into()];
            self.mpv_js_args = vec!["--ytdl-raw-options-append=js-runtimes=quickjs".into()];
        } else if command_exists("bun") {
            self.ytdlp_js_args = vec!["--js-runtimes".into(), "bun".into()];
            self.mpv_js_args = vec!["--ytdl-raw-options-append=js-runtimes=bun".into()];
        } else {
            self.warnings.push(
                "No JS runtime found (deno recommended). yt-dlp may miss YouTube formats.".into(),
            );
        }

        if !command_exists("ffmpeg") {
            self.warnings.push(
                "ffmpeg not found. Ctrl+D (video merge) and Ctrl+A (audio) downloads will fail."
                    .into(),
            );
        }

        #[cfg(not(target_os = "windows"))]
        {
            let has_wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
            let has_x11 = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
            let has_clipboard = (has_wayland && command_exists("wl-copy"))
                || (has_x11 && (command_exists("xclip") || command_exists("xsel")))
                || command_exists("pbcopy");
            if !has_clipboard {
                self.warnings.push(
                    "No active clipboard CLI found (wl-copy/xclip/xsel/pbcopy). Using OSC 52 fallback for Ctrl+Y."
                        .into(),
                );
            }
        }

        Ok(())
    }

    pub fn display_download_dir(&self) -> String {
        let raw = if let Some(home_path) = home_dir_opt() {
            if let Ok(rel) = self.download_dir.strip_prefix(&home_path) {
                if rel.as_os_str().is_empty() {
                    "~".to_string()
                } else {
                    format!("~{}{}", std::path::MAIN_SEPARATOR, rel.display())
                }
            } else {
                self.download_dir.display().to_string()
            }
        } else {
            self.download_dir.display().to_string()
        };
        sanitize_text(&raw)
    }
}

/// Write a commented default `config.toml` template if it does not already exist.
/// Returns `Ok(true)` if created, `Ok(false)` if a file already existed at `path`.
pub fn write_default_config(path: &Path) -> std::io::Result<bool> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = match create_config_file(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    if let Err(err) = file
        .write_all(DEFAULT_CONFIG_TEMPLATE.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(err);
    }
    Ok(true)
}

#[cfg(unix)]
fn create_config_file(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_config_file(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

fn load_config_file(path: &Path, required: bool) -> Result<FileConfig, String> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => {
            return Ok(FileConfig::default());
        }
        Err(e) => {
            return Err(format!("Failed to read config ({}): {e}", path.display()));
        }
    };

    toml::from_str::<FileConfig>(&content)
        .map_err(|e| format!("Invalid config ({}): {e}", path.display()))
}

fn default_config_write_path(home: &Path) -> PathBuf {
    if let Some(xdg) = non_empty_env_path("XDG_CONFIG_HOME") {
        return xdg.join("yfyt").join("config.toml");
    }
    #[cfg(target_os = "macos")]
    {
        home.join("Library")
            .join("Application Support")
            .join("yfyt")
            .join("config.toml")
    }
    #[cfg(target_os = "windows")]
    {
        windows_roaming_app_data(home)
            .join("yfyt")
            .join("config.toml")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        home.join(".config").join("yfyt").join("config.toml")
    }
}

fn resolve_default_config_read_path(home: &Path) -> PathBuf {
    if let Some(xdg) = non_empty_env_path("XDG_CONFIG_HOME") {
        return xdg.join("yfyt").join("config.toml");
    }
    #[cfg(target_os = "macos")]
    {
        let native = home
            .join("Library")
            .join("Application Support")
            .join("yfyt")
            .join("config.toml");
        if native.is_file() {
            return native;
        }
        let xdg_fallback = home.join(".config").join("yfyt").join("config.toml");
        if xdg_fallback.is_file() {
            return xdg_fallback;
        }
        native
    }
    #[cfg(target_os = "windows")]
    {
        let native = windows_roaming_app_data(home)
            .join("yfyt")
            .join("config.toml");
        if native.is_file() {
            return native;
        }
        let xdg_fallback = home.join(".config").join("yfyt").join("config.toml");
        if xdg_fallback.is_file() {
            return xdg_fallback;
        }
        native
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        home.join(".config").join("yfyt").join("config.toml")
    }
}

pub(crate) fn home_dir_opt() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(p) = non_empty_env_path("USERPROFILE") {
            return Some(p);
        }
        if let (Some(drive), Some(path)) = (env::var_os("HOMEDRIVE"), env::var_os("HOMEPATH"))
            && !drive.is_empty()
            && !path.is_empty()
        {
            let mut combined = drive;
            combined.push(path);
            return Some(PathBuf::from(combined));
        }
        non_empty_env_path("HOME")
    }
    #[cfg(not(target_os = "windows"))]
    {
        non_empty_env_path("HOME")
    }
}

pub(crate) fn home_dir() -> PathBuf {
    home_dir_opt().unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_roaming_app_data(home: &Path) -> PathBuf {
    non_empty_env_path("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"))
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_local_app_data(home: &Path) -> PathBuf {
    non_empty_env_path("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"))
}

pub(crate) fn expand_tilde(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_path_buf();
    }
    #[cfg(windows)]
    let rest = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"));
    #[cfg(not(windows))]
    let rest = trimmed.strip_prefix("~/");
    if let Some(rest) = rest {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

fn expand_tilde_path(path: &Path, home: &Path) -> PathBuf {
    path.to_str()
        .map_or_else(|| path.to_path_buf(), |s| expand_tilde(s, home))
}

fn expand_cookie_tilde(src: CookieSource, home: &Path) -> CookieSource {
    match src {
        CookieSource::File(p) => CookieSource::File(expand_tilde_path(&p, home)),
        other => other,
    }
}

/// Split an environment variable string into CLI arguments, respecting single quotes,
/// double quotes, and backslash escapes (e.g. `--osd-font="Noto Sans"`).
fn split_shell_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    if let Some(&next) = chars.peek()
                        && matches!(next, '"' | '\\' | '$' | '`')
                    {
                        current.push(chars.next().unwrap());
                    } else {
                        current.push('\\');
                    }
                } else {
                    current.push(ch);
                }
            }
            Some(_) => unreachable!(),
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                '\\' => {
                    in_token = true;
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                }
                c if c.is_whitespace() => {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                c => {
                    current.push(c);
                    in_token = true;
                }
            },
        }
    }

    if in_token {
        args.push(current);
    }
    args
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn resolve_env_cookies(home: &Path) -> Option<CookieSource> {
    if let Ok(browser) = env::var("YFYT_COOKIES_FROM_BROWSER") {
        let trimmed = browser.trim();
        if !trimmed.is_empty() {
            return Some(CookieSource::from_browser_spec(trimmed));
        }
    }
    if let Some(path) = non_empty_env_path("YFYT_COOKIES") {
        return Some(CookieSource::File(expand_tilde_path(&path, home)));
    }
    None
}

fn resolve_file_cookies(cfg: &FileConfig, home: &Path) -> Option<CookieSource> {
    if let Some(browser) = cfg.cookies_from_browser.as_deref() {
        let trimmed = browser.trim();
        if !trimmed.is_empty() {
            return Some(CookieSource::from_browser_spec(trimmed));
        }
    }
    if let Some(file) = cfg.cookies_file.as_deref() {
        let trimmed = file.trim();
        if !trimmed.is_empty() {
            return Some(CookieSource::File(expand_tilde(trimmed, home)));
        }
    }
    None
}

fn resolve_cache_dir(home: &Path, cfg_override: Option<&str>) -> PathBuf {
    if let Some(dir) = non_empty_env_path("YFYT_CACHE_DIR") {
        return expand_tilde_path(&dir, home);
    }
    if let Some(raw) = cfg_override.map(str::trim).filter(|s| !s.is_empty()) {
        return expand_tilde(raw, home);
    }
    if let Some(xdg) = non_empty_env_path("XDG_CACHE_HOME") {
        return xdg.join("yfyt");
    }
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("yfyt")
    }
    #[cfg(target_os = "windows")]
    {
        windows_local_app_data(home).join("yfyt").join("cache")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        home.join(".cache").join("yfyt")
    }
}

fn resolve_state_dir(home: &Path, cfg_override: Option<&str>) -> PathBuf {
    if let Some(dir) = non_empty_env_path("YFYT_STATE_DIR") {
        return expand_tilde_path(&dir, home);
    }
    if let Some(raw) = cfg_override.map(str::trim).filter(|s| !s.is_empty()) {
        return expand_tilde(raw, home);
    }
    if let Some(xdg) = non_empty_env_path("XDG_STATE_HOME") {
        return xdg.join("yfyt");
    }
    #[cfg(target_os = "macos")]
    {
        home.join("Library")
            .join("Application Support")
            .join("yfyt")
    }
    #[cfg(target_os = "windows")]
    {
        windows_local_app_data(home).join("yfyt").join("state")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        home.join(".local").join("state").join("yfyt")
    }
}

fn resolve_download_dir(home: &Path, cfg_override: Option<&str>) -> PathBuf {
    if let Some(dir) = non_empty_env_path("YFYT_DOWNLOAD_DIR") {
        return expand_tilde_path(&dir, home);
    }
    if let Some(raw) = cfg_override.map(str::trim).filter(|s| !s.is_empty()) {
        return expand_tilde(raw, home);
    }
    if let Some(xdg_videos) = non_empty_env_path("XDG_VIDEOS_DIR") {
        return xdg_videos.join("yfyt");
    }
    #[cfg(target_os = "macos")]
    {
        home.join("Movies").join("yfyt")
    }
    #[cfg(not(target_os = "macos"))]
    {
        home.join("Videos").join("yfyt")
    }
}

pub fn command_exists(cmd: &str) -> bool {
    if cmd.is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        let has_sep = cmd.contains('/') || cmd.contains('\\');
        if has_sep {
            return windows_command_in_path(Path::new(cmd));
        }
        let Some(path_var) = env::var_os("PATH") else {
            return false;
        };
        for dir in env::split_paths(&path_var) {
            if windows_command_in_path(&dir.join(cmd)) {
                return true;
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        if cmd.contains('/') {
            return is_executable(Path::new(cmd));
        }
        let Some(path_var) = env::var_os("PATH") else {
            return false;
        };
        for dir in env::split_paths(&path_var) {
            if is_executable(&dir.join(cmd)) {
                return true;
            }
        }
        false
    }
}

#[cfg(windows)]
fn windows_command_in_path(candidate: &Path) -> bool {
    if candidate
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("com"))
    {
        return is_executable(candidate);
    }
    let mut with_exe = candidate.as_os_str().to_os_string();
    with_exe.push(".exe");
    is_executable(Path::new(&with_exe))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

pub fn print_help(bin_name: &str) {
    println!();
    println!("  \x1b[1;97myfyt\x1b[0m  —  Minimalist YouTube CLI & TUI (Rust)");
    println!();
    println!("  \x1b[97mUsage:\x1b[0m  {bin_name} [options] [query | YouTube URL]");
    println!();
    println!(
        "  \x1b[90m--video\x1b[0m                       Default Actions menu to Play Video (override config)"
    );
    println!(
        "  \x1b[90m--audio\x1b[0m                       Default Actions menu to Play Audio Only"
    );
    println!(
        "  \x1b[90m--download\x1b[0m                    Default Actions menu to Download Video"
    );
    println!(
        "  \x1b[90m--history\x1b[0m                     Open Watch History directly on startup"
    );
    println!(
        "  \x1b[90m--resume / --no-resume\x1b[0m        Resume from last watched position (or start at 0:00)"
    );
    println!(
        "  \x1b[90m--plain-icons / --nerd-icons\x1b[0m  Force plain Unicode or Nerd Font metadata icons"
    );
    println!(
        "  \x1b[90m--ytdlp / --no-ytdlp\x1b[0m          Toggle yt-dlp search backend instead of InnerTube"
    );
    println!(
        "  \x1b[90m--sort <mode>\x1b[0m                 Default sort order (newest, relevance, views)"
    );
    println!(
        "  \x1b[90m--quality <res>\x1b[0m               Default quality (ask, best, 2160, 1440, 1080, 720, ...)"
    );
    println!("  \x1b[90m--config <file>\x1b[0m               Use a custom config.toml file");
    println!(
        "  \x1b[90m--init-config\x1b[0m                 Generate a commented default config.toml"
    );
    println!(
        "  \x1b[90m--cookies-from-browser <name>\x1b[0m Use browser cookies (e.g. firefox, brave, chrome)"
    );
    println!("  \x1b[90m--cookies <file>\x1b[0m              Use Netscape cookies.txt file");
    println!(
        "  \x1b[90m--no-cookies\x1b[0m                  Disable saved cookie preference & prompts"
    );
    println!("  \x1b[90m--help\x1b[0m                        Show this help");
    println!("  \x1b[90m--version\x1b[0m                     Show version");
    println!();
    println!("  \x1b[97mControls (Browse):\x1b[0m");
    println!(
        "  \x1b[90mEnter\x1b[0m       Open per-video Actions menu (Play, Audio, Download, Copy, Channel)"
    );
    println!("  \x1b[90mCtrl+R\x1b[0m      Always open resolution picker (with resume toggle)");
    println!(
        "  \x1b[90mCtrl+D\x1b[0m      Download video (select resolution; Esc/B runs in background)"
    );
    println!("  \x1b[90mCtrl+A\x1b[0m      Download audio (default: MP3; configurable)");
    println!("  \x1b[90mCtrl+T\x1b[0m      Open Downloads manager / background transfers");
    println!("  \x1b[90mCtrl+Y\x1b[0m      Copy video URL to clipboard");
    println!("  \x1b[90mCtrl+O\x1b[0m      Cycle sort (Newest / Relevance / Views)");
    println!("  \x1b[90mCtrl+G\x1b[0m      Open selected video's channel");
    println!("  \x1b[90mCtrl+H\x1b[0m      Open Watch History (Continue Watching)");
    println!("  \x1b[90mCtrl+S\x1b[0m      New search or paste YouTube URL / playlist");
    println!("  \x1b[90mCtrl+L\x1b[0m      Load more results / playlist items");
    println!("  \x1b[90mF1 / ?\x1b[0m      Quick help overlay (? when filter/input is empty)");
    println!("  \x1b[90mEsc\x1b[0m         Clear filter / Back / Search");
    println!("  \x1b[90mCtrl+C\x1b[0m      Quit");
    println!();
    println!("  \x1b[97mControls (Search):\x1b[0m");
    println!("  \x1b[90mEnter\x1b[0m       Search query / open URL (or Quit when empty)");
    println!("  \x1b[90m↓ / ↑\x1b[0m       Navigate search history");
    println!("  \x1b[90m→ / Tab\x1b[0m     Accept ghost-text suggestion");
    println!("  \x1b[90mCtrl+W / U\x1b[0m  Delete word / delete to start of line");
    println!("  \x1b[90mCtrl+H\x1b[0m      Open Watch History");
    println!("  \x1b[90mCtrl+T\x1b[0m      Open Downloads manager / background transfers");
    println!("  \x1b[90mCtrl+X\x1b[0m      Delete selected history item (or Del)");
    println!("  \x1b[90mCtrl+K\x1b[0m      Clear all search history");
    println!("  \x1b[90mF1 / ?\x1b[0m      Quick help overlay (? when input is empty)");
    println!("  \x1b[90mEsc / Ctrl+C\x1b[0m Back to results or Quit");
    println!();
    println!("  \x1b[97mEnvironment:\x1b[0m");
    println!("  \x1b[90mYFYT_CONFIG\x1b[0m               Path to config.toml");
    println!("  \x1b[90mYFYT_CACHE_DIR\x1b[0m            Override thumbnail cache directory");
    println!(
        "  \x1b[90mYFYT_STATE_DIR\x1b[0m            Override state directory (search/watch history & cookie pref)"
    );
    println!("  \x1b[90mYFYT_DOWNLOAD_DIR\x1b[0m         Override download directory");
    println!(
        "  \x1b[90mYFYT_MPV_ARGS\x1b[0m             Extra flags passed to mpv (supports quotes)"
    );
    println!(
        "  \x1b[90mYFYT_COOKIES_FROM_BROWSER\x1b[0m Browser for YouTube cookies (e.g. firefox)"
    );
    println!("  \x1b[90mYFYT_COOKIES\x1b[0m              Path to cookies.txt file");
    println!();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<CliOutcome, String> {
        AppConfig::from_args_no_default_config(args.iter().map(ToString::to_string))
    }

    #[test]
    fn test_cli_flag_parsing() {
        assert!(matches!(parse(&["bin", "--help"]), Ok(CliOutcome::Help)));
        assert!(matches!(parse(&["bin", "-h"]), Ok(CliOutcome::Help)));
        assert!(matches!(
            parse(&["bin", "--version"]),
            Ok(CliOutcome::Version)
        ));
        assert!(matches!(parse(&["bin", "-V"]), Ok(CliOutcome::Version)));
        assert!(matches!(
            parse(&["bin", "--init-config"]),
            Ok(CliOutcome::InitConfig(_))
        ));
        assert!(parse(&["bin", "--unknown"]).is_err());

        let Ok(CliOutcome::Run(cfg)) = parse(&[
            "bin",
            "--audio",
            "--ytdlp",
            "--sort",
            "views",
            "--quality=1080p",
            "rust",
            "async",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(cfg.mode, LaunchMode::Audio);
        assert_eq!(cfg.default_sort, SortMode::Views);
        assert_eq!(cfg.default_quality, DefaultQuality::Height(1080));
        assert!(cfg.force_ytdlp_search);
        assert_eq!(cfg.initial_query.as_deref(), Some("rust async"));

        // `--` stops flag parsing so queries starting with `--` work safely
        let Ok(CliOutcome::Run(cfg2)) = parse(&["bin", "--download", "--", "--weird-query"]) else {
            panic!("expected Run");
        };
        assert_eq!(cfg2.mode, LaunchMode::Download);
        assert_eq!(cfg2.initial_query.as_deref(), Some("--weird-query"));

        // Whitespace-only query treated as None
        let Ok(CliOutcome::Run(cfg3)) = parse(&["bin", "   "]) else {
            panic!("expected Run");
        };
        assert_eq!(cfg3.initial_query, None);

        // Cookie flags
        let Ok(CliOutcome::Run(cfg4)) =
            parse(&["bin", "--cookies-from-browser", "firefox", "query"])
        else {
            panic!("expected Run");
        };
        assert_eq!(
            cfg4.explicit_cookies,
            Some(CookieSource::from_browser_spec("firefox"))
        );
        assert_eq!(cfg4.initial_query.as_deref(), Some("query"));

        let Ok(CliOutcome::Run(cfg5)) = parse(&["bin", "--cookies=/tmp/c.txt", "test"]) else {
            panic!("expected Run");
        };
        assert_eq!(
            cfg5.explicit_cookies,
            Some(CookieSource::File(PathBuf::from("/tmp/c.txt")))
        );

        let Ok(CliOutcome::Run(cfg6)) = parse(&[
            "bin",
            "--cookies-from-browser=brave",
            "--no-cookies",
            "--history",
            "--no-resume",
        ]) else {
            panic!("expected Run");
        };
        assert!(cfg6.cookies_disabled);
        assert_eq!(cfg6.explicit_cookies, None);
        assert!(cfg6.start_in_history);
        assert!(!cfg6.resume);

        assert!(parse(&["bin", "--cookies-from-browser"]).is_err());
        assert!(parse(&["bin", "--cookies="]).is_err());
        assert!(parse(&["bin", "--sort", "invalid"]).is_err());
        assert!(parse(&["bin", "--quality", "99p"]).is_err());
        assert!(parse(&["bin", "--config"]).is_err());

        // Unknown short flags are rejected, while negative numbers and `-- -v` pass as queries
        assert!(parse(&["bin", "-v"]).is_err());
        assert!(parse(&["bin", "-a"]).is_err());
        let Ok(CliOutcome::Run(neg_q)) = parse(&["bin", "-5", "degrees"]) else {
            panic!("negative numbers should remain search queries");
        };
        assert_eq!(neg_q.initial_query.as_deref(), Some("-5 degrees"));
        let Ok(CliOutcome::Run(esc_short)) = parse(&["bin", "--", "-v"]) else {
            panic!("-- should allow -v as query");
        };
        assert_eq!(esc_short.initial_query.as_deref(), Some("-v"));

        // Override flags (--video, --resume, --no-ytdlp, --plain-icons) + newline sanitization
        let Ok(CliOutcome::Run(overrides)) = parse(&[
            "bin",
            "--audio",
            "--video",
            "--no-resume",
            "--resume",
            "--ytdlp",
            "--no-ytdlp",
            "--plain-icons",
            "line1\nline2",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(overrides.mode, LaunchMode::Default);
        assert!(overrides.resume);
        assert!(!overrides.force_ytdlp_search);
        assert!(!overrides.nerd_icons);
        assert_eq!(overrides.initial_query.as_deref(), Some("line1 line2"));
    }

    #[test]
    fn test_config_file_loading_precedence_and_init_template() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "yfyt_cfg_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        let cfg_path = tmp_dir.join("config.toml");

        // 1. Default template parses cleanly with zero errors and never overwrites existing file
        assert!(write_default_config(&cfg_path).unwrap());
        assert!(!write_default_config(&cfg_path).unwrap());
        let cfg_str = cfg_path.to_string_lossy().into_owned();
        let Ok(CliOutcome::Run(default_loaded)) = parse(&["bin", "--config", &cfg_str]) else {
            panic!("default template must load cleanly");
        };
        assert_eq!(default_loaded.mode, LaunchMode::Default);
        assert_eq!(default_loaded.default_sort, SortMode::Newest);
        assert_eq!(default_loaded.default_quality, DefaultQuality::Ask);
        assert!(default_loaded.resume);
        assert_eq!(
            default_loaded.download_fragments,
            DEFAULT_DOWNLOAD_FRAGMENTS
        );
        assert_eq!(default_loaded.video_format, VideoDownloadFormat::Mkv);
        assert_eq!(default_loaded.audio_format, AudioDownloadFormat::Mp3);

        // 2. Populated config.toml sets defaults; CLI flags override them cleanly
        fs::write(
            &cfg_path,
            r#"
mode = "audio"
sort = "relevance"
quality = "1080p"
resume = false
force_ytdlp_search = true
download_fragments = 8
video_format = "mp4"
audio_format = "opus"
download_dir = "~/CustomVideos"
mpv_args = ["--hwdec=vaapi", "--ao=pipewire"]
cookies_from_browser = "firefox"
"#,
        )
        .unwrap();

        let Ok(CliOutcome::Run(from_file)) = parse(&["bin", "--config", &cfg_str]) else {
            panic!("expected Run");
        };
        assert_eq!(from_file.mode, LaunchMode::Audio);
        assert_eq!(from_file.default_sort, SortMode::Relevance);
        assert_eq!(from_file.default_quality, DefaultQuality::Height(1080));
        assert!(!from_file.resume);
        assert!(from_file.force_ytdlp_search);
        assert_eq!(from_file.download_fragments, 8);
        assert_eq!(from_file.video_format, VideoDownloadFormat::Mp4);
        assert_eq!(from_file.audio_format, AudioDownloadFormat::Opus);
        assert_eq!(VideoDownloadFormat::Mkv.merge_output_format(), "mkv");
        assert_eq!(VideoDownloadFormat::Mkv.ytdlp_format_sort(), None);
        assert_eq!(VideoDownloadFormat::Mp4.merge_output_format(), "mp4");
        assert_eq!(
            VideoDownloadFormat::Mp4.ytdlp_format_sort(),
            Some("res,fps,vcodec:h264,acodec:aac")
        );
        assert_eq!(VideoDownloadFormat::Webm.merge_output_format(), "webm/mkv");
        assert_eq!(
            VideoDownloadFormat::Webm.ytdlp_format_sort(),
            Some("res,fps,vcodec:vp9,acodec:opus")
        );
        assert!(from_file.download_dir.ends_with("CustomVideos"));
        assert_eq!(
            from_file.mpv_extra_args,
            vec!["--hwdec=vaapi", "--ao=pipewire"]
        );
        assert_eq!(
            from_file.explicit_cookies,
            Some(CookieSource::from_browser_spec("firefox"))
        );

        // CLI overrides config.toml
        let Ok(CliOutcome::Run(overridden)) = parse(&[
            "bin",
            "--config",
            &cfg_str,
            "--download",
            "--sort=views",
            "--quality=best",
            "--no-cookies",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(overridden.mode, LaunchMode::Download);
        assert_eq!(overridden.default_sort, SortMode::Views);
        assert_eq!(overridden.default_quality, DefaultQuality::Best);
        assert!(overridden.cookies_disabled);
        assert_eq!(overridden.explicit_cookies, None);

        // 3. Unknown key and out-of-range download settings are rejected cleanly
        fs::write(&cfg_path, "mpv_arg = \"--hwdec=no\"\n").unwrap();
        assert!(parse(&["bin", "--config", &cfg_str]).is_err());
        fs::write(&cfg_path, "download_fragments = 0\n").unwrap();
        assert!(parse(&["bin", "--config", &cfg_str]).is_err());
        fs::write(&cfg_path, "download_fragments = 32\n").unwrap();
        assert!(parse(&["bin", "--config", &cfg_str]).is_err());
        fs::write(&cfg_path, "video_format = \"avi\"\n").unwrap();
        assert!(parse(&["bin", "--config", &cfg_str]).is_err());
        fs::write(&cfg_path, "audio_format = \"wav\"\n").unwrap();
        assert!(parse(&["bin", "--config", &cfg_str]).is_err());

        // 4. String mpv_args is also accepted with shell quote splitting
        fs::write(
            &cfg_path,
            "mpv_args = '--osd-font=\"Noto Sans\" --hwdec=no'\n",
        )
        .unwrap();
        let Ok(CliOutcome::Run(str_args)) = parse(&["bin", "--config", &cfg_str]) else {
            panic!("expected Run");
        };
        assert_eq!(
            str_args.mpv_extra_args,
            vec!["--osd-font=Noto Sans", "--hwdec=no"]
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_split_shell_args_quotes_and_escapes() {
        assert_eq!(
            split_shell_args(r#"--hwdec=vaapi --osd-font="Noto Sans" '--title=My Video'"#),
            vec!["--hwdec=vaapi", "--osd-font=Noto Sans", "--title=My Video"]
        );
        assert_eq!(
            split_shell_args(r#"--msg="hello \"world\"" --path=/a\ b/c"#),
            vec!["--msg=hello \"world\"", "--path=/a b/c"]
        );
        assert!(split_shell_args("   \t  ").is_empty());
    }

    #[test]
    fn test_expand_tilde_unix_and_windows_separators() {
        let home = PathBuf::from("/fake/home");
        assert_eq!(expand_tilde("~", &home), home);
        assert_eq!(
            expand_tilde("~/Videos/yfyt", &home),
            home.join("Videos/yfyt")
        );
        #[cfg(windows)]
        {
            assert_eq!(
                expand_tilde(r"~\Videos\yfyt", &home),
                home.join(r"Videos\yfyt")
            );
            assert!(command_exists("cmd"));
            assert!(command_exists("cmd.exe"));
            assert!(!command_exists("yfyt_nonexistent_binary_99999"));
        }
        #[cfg(not(windows))]
        {
            // On POSIX, backslash is a literal filename character, not a path separator.
            assert_eq!(
                expand_tilde(r"~\Videos\yfyt", &home),
                PathBuf::from(r"~\Videos\yfyt")
            );
        }
    }
}
