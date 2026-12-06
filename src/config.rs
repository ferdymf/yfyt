use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::cookies::CookieSource;

pub const HISTORY_MAX: usize = 500;
pub const CACHE_MAX_BYTES: u64 = 200 * 1024 * 1024; // 200 MB
pub const CACHE_EVICT_COUNT: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    Default,
    Audio,
    Download,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub cache_dir: PathBuf,
    pub download_dir: PathBuf,
    pub history_file: PathBuf,
    pub cookie_pref_file: PathBuf,
    pub mode: LaunchMode,
    pub initial_query: Option<String>,
    pub force_ytdlp_search: bool,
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
    Help,
    Version,
}

impl AppConfig {
    pub fn from_args<I: IntoIterator<Item = String>>(args: I) -> Result<CliOutcome, String> {
        let mut iter = args.into_iter();
        let _bin = iter.next(); // program name

        let mut mode = LaunchMode::Default;
        let mut force_ytdlp_search = false;
        let mut cli_cookies: Option<CookieSource> = None;
        let mut cookies_disabled = false;
        let mut query_parts: Vec<String> = Vec::new();
        let mut parsing_flags = true;

        while let Some(arg) = iter.next() {
            if parsing_flags {
                match arg.as_str() {
                    "--audio" => {
                        mode = LaunchMode::Audio;
                        continue;
                    }
                    "--download" => {
                        mode = LaunchMode::Download;
                        continue;
                    }
                    "--ytdlp" => {
                        force_ytdlp_search = true;
                        continue;
                    }
                    "--cookies-from-browser" => {
                        let Some(val) = iter.next().filter(|v| !v.trim().is_empty()) else {
                            return Err("--cookies-from-browser requires a browser name (e.g. firefox, brave, chrome)".into());
                        };
                        cli_cookies = Some(CookieSource::from_browser_spec(&val));
                        cookies_disabled = false;
                        continue;
                    }
                    "--cookies" => {
                        let Some(val) = iter.next().filter(|v| !v.trim().is_empty()) else {
                            return Err("--cookies requires a path to a cookies.txt file".into());
                        };
                        cli_cookies = Some(CookieSource::File(PathBuf::from(val)));
                        cookies_disabled = false;
                        continue;
                    }
                    "--no-cookies" => {
                        cookies_disabled = true;
                        cli_cookies = None;
                        continue;
                    }
                    "--help" | "-h" => return Ok(CliOutcome::Help),
                    "--version" | "-V" => return Ok(CliOutcome::Version),
                    "--" => {
                        parsing_flags = false;
                        continue;
                    }
                    s if s.starts_with("--cookies-from-browser=") => {
                        let val = s.trim_start_matches("--cookies-from-browser=").trim();
                        if val.is_empty() {
                            return Err("--cookies-from-browser requires a browser name (e.g. firefox, brave, chrome)".into());
                        }
                        cli_cookies = Some(CookieSource::from_browser_spec(val));
                        cookies_disabled = false;
                        continue;
                    }
                    s if s.starts_with("--cookies=") => {
                        let val = s.trim_start_matches("--cookies=").trim();
                        if val.is_empty() {
                            return Err("--cookies requires a path to a cookies.txt file".into());
                        }
                        cli_cookies = Some(CookieSource::File(PathBuf::from(val)));
                        cookies_disabled = false;
                        continue;
                    }
                    s if s.starts_with("--") => {
                        return Err(format!("Unknown flag: {s}"));
                    }
                    _ => {
                        parsing_flags = false;
                    }
                }
            }
            query_parts.push(arg);
        }

        let initial_query = {
            let joined = query_parts.join(" ");
            let trimmed = joined.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        };

        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));

        let cache_dir = resolve_cache_dir(&home);
        let state_dir = resolve_state_dir(&home);
        let download_dir = resolve_download_dir(&home);
        let history_file = state_dir.join("search_history");
        let cookie_pref_file = state_dir.join("cookie_browser");

        let explicit_cookies = if cookies_disabled {
            None
        } else {
            cli_cookies.or_else(resolve_env_cookies)
        };

        let mpv_extra_args = env::var("YFYT_MPV_ARGS")
            .map(|s| split_shell_args(&s))
            .unwrap_or_default();

        Ok(CliOutcome::Run(Box::new(Self {
            cache_dir,
            download_dir,
            history_file,
            cookie_pref_file,
            mode,
            initial_query,
            force_ytdlp_search,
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
            return Err(format!(
                "Missing dependencies: {}\n  ›  Install with your package manager (e.g. pacman, apt, dnf, or brew).",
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
                "ffmpeg not found. Ctrl+D (video merge) and Ctrl+A (MP3) downloads will fail."
                    .into(),
            );
        }

        let has_clipboard = command_exists("wl-copy")
            || command_exists("xclip")
            || command_exists("xsel")
            || command_exists("pbcopy");
        if !has_clipboard {
            self.warnings.push(
                "No clipboard CLI found (wl-copy/xclip/xsel/pbcopy). Using OSC 52 fallback for Ctrl+Y."
                    .into(),
            );
        }

        Ok(())
    }

    pub fn display_download_dir(&self) -> String {
        if let Some(home) = env::var_os("HOME") {
            let home_path = Path::new(&home);
            if let Ok(rel) = self.download_dir.strip_prefix(home_path) {
                if rel.as_os_str().is_empty() {
                    return "~".to_string();
                }
                return format!("~/{}", rel.display());
            }
        }
        self.download_dir.display().to_string()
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

fn resolve_env_cookies() -> Option<CookieSource> {
    if let Ok(browser) = env::var("YFYT_COOKIES_FROM_BROWSER") {
        let trimmed = browser.trim();
        if !trimmed.is_empty() {
            return Some(CookieSource::from_browser_spec(trimmed));
        }
    }
    if let Some(path) = non_empty_env_path("YFYT_COOKIES") {
        return Some(CookieSource::File(path));
    }
    None
}

fn resolve_cache_dir(home: &Path) -> PathBuf {
    if let Some(dir) = non_empty_env_path("YFYT_CACHE_DIR") {
        return dir;
    }
    if let Some(xdg) = non_empty_env_path("XDG_CACHE_HOME") {
        return xdg.join("yfyt");
    }
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("yfyt")
    }
    #[cfg(not(target_os = "macos"))]
    {
        home.join(".cache").join("yfyt")
    }
}

fn resolve_state_dir(home: &Path) -> PathBuf {
    if let Some(dir) = non_empty_env_path("YFYT_STATE_DIR") {
        return dir;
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
    #[cfg(not(target_os = "macos"))]
    {
        home.join(".local").join("state").join("yfyt")
    }
}

fn resolve_download_dir(home: &Path) -> PathBuf {
    if let Some(dir) = non_empty_env_path("YFYT_DOWNLOAD_DIR") {
        return dir;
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
    println!("  \x1b[97mUsage:\x1b[0m  {bin_name} [options] [query]");
    println!();
    println!("  \x1b[90m--audio\x1b[0m                       Play audio only on Enter");
    println!("  \x1b[90m--download\x1b[0m                    Download video directly on Enter");
    println!(
        "  \x1b[90m--ytdlp\x1b[0m                       Force yt-dlp search backend instead of InnerTube"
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
    println!("  \x1b[90mEnter\x1b[0m       Play video (or audio/download per mode)");
    println!("  \x1b[90mCtrl+D\x1b[0m      Download video (select resolution)");
    println!("  \x1b[90mCtrl+A\x1b[0m      Download MP3 audio");
    println!("  \x1b[90mCtrl+Y\x1b[0m      Copy video URL to clipboard");
    println!("  \x1b[90mCtrl+O\x1b[0m      Cycle sort (Newest / Relevance / Views)");
    println!("  \x1b[90mCtrl+S\x1b[0m      New search");
    println!("  \x1b[90mCtrl+L\x1b[0m      Load more results");
    println!("  \x1b[90mEsc\x1b[0m         Clear filter / Back to search / Quit");
    println!();
    println!("  \x1b[97mControls (Search):\x1b[0m");
    println!("  \x1b[90m↓ / ↑\x1b[0m       Navigate search history");
    println!("  \x1b[90m→ / Tab\x1b[0m     Accept ghost-text suggestion");
    println!("  \x1b[90mCtrl+X\x1b[0m      Delete selected history item (or Del)");
    println!("  \x1b[90mCtrl+K\x1b[0m      Clear all search history");
    println!();
    println!("  \x1b[97mEnvironment:\x1b[0m");
    println!("  \x1b[90mYFYT_CACHE_DIR\x1b[0m            Override thumbnail cache directory");
    println!(
        "  \x1b[90mYFYT_STATE_DIR\x1b[0m            Override state directory (history & cookie pref)"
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
        AppConfig::from_args(args.iter().map(ToString::to_string))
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
        assert!(parse(&["bin", "--unknown"]).is_err());

        let Ok(CliOutcome::Run(cfg)) = parse(&["bin", "--audio", "--ytdlp", "rust", "async"])
        else {
            panic!("expected Run");
        };
        assert_eq!(cfg.mode, LaunchMode::Audio);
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

        let Ok(CliOutcome::Run(cfg6)) =
            parse(&["bin", "--cookies-from-browser=brave", "--no-cookies"])
        else {
            panic!("expected Run");
        };
        assert!(cfg6.cookies_disabled);
        assert_eq!(cfg6.explicit_cookies, None);

        assert!(parse(&["bin", "--cookies-from-browser"]).is_err());
        assert!(parse(&["bin", "--cookies="]).is_err());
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
}
