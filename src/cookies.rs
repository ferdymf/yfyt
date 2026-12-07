use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::models::{sanitize_text, write_private_atomic};

/// Authenticated cookie source forwarded to `yt-dlp` and `mpv`.
/// `yfyt` never reads, parses, copies, or stores actual cookie data itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CookieSource {
    /// `--cookies-from-browser <spec>` (e.g. `"firefox"`, `"brave"`, or `"firefox:/path/to/dir"`).
    Browser { label: String, spec: String },
    /// `--cookies <path/to/cookies.txt>`
    File(PathBuf),
}

impl CookieSource {
    pub fn from_browser_spec(spec: &str) -> Self {
        let trimmed = spec.trim();
        Self::Browser {
            label: pretty_browser_label(trimmed),
            spec: trimmed.to_string(),
        }
    }

    pub fn display_label(&self) -> String {
        let raw = match self {
            Self::Browser { label, .. } => label.clone(),
            Self::File(path) => path
                .file_name()
                .and_then(|n| n.to_str())
                .map_or_else(|| "cookies file".to_string(), ToOwned::to_owned),
        };
        let cleaned = sanitize_text(&raw);
        if cleaned.is_empty() {
            "cookies".to_string()
        } else {
            cleaned
        }
    }

    pub fn ytdlp_args(&self) -> Vec<String> {
        match self {
            Self::Browser { spec, .. } => {
                vec!["--cookies-from-browser".to_string(), spec.clone()]
            }
            Self::File(path) => vec!["--cookies".to_string(), path.to_string_lossy().into_owned()],
        }
    }

    pub fn mpv_args(&self) -> Vec<String> {
        match self {
            Self::Browser { spec, .. } => {
                vec![format!(
                    "--ytdl-raw-options-append=cookies-from-browser={spec}"
                )]
            }
            Self::File(path) => {
                vec![format!(
                    "--ytdl-raw-options-append=cookies={}",
                    path.to_string_lossy()
                )]
            }
        }
    }
}

/// A locally detected browser profile directory that `yt-dlp` can extract cookies from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedBrowser {
    pub label: String,
    pub spec: String,
    pub note: &'static str,
}

impl DetectedBrowser {
    pub fn to_cookie_source(&self) -> CookieSource {
        CookieSource::Browser {
            label: self.label.clone(),
            spec: self.spec.clone(),
        }
    }
}

/// Detect browsers installed with an initialized profile on this machine.
/// Checks only directory/metadata existence — never opens or reads cookie databases.
pub fn detect_system_browsers() -> Vec<DetectedBrowser> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let xdg_config = env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    detect_browsers(&home, xdg_config.as_deref())
}

pub fn detect_browsers(home: &Path, xdg_config: Option<&Path>) -> Vec<DetectedBrowser> {
    let mut found = Vec::new();
    let mut seen_specs = HashSet::new();

    let mut push_unique = |label: &str, spec: String, note: &'static str| {
        if seen_specs.insert(spec.clone()) {
            found.push(DetectedBrowser {
                label: label.to_string(),
                spec,
                note,
            });
        }
    };

    #[cfg(target_os = "macos")]
    {
        let _ = xdg_config;
        let app_support = home.join("Library").join("Application Support");

        // Firefox family first (no Keychain decryption prompts)
        if has_firefox_profile(&app_support.join("Firefox")) {
            push_unique("Firefox", "firefox".to_string(), "recommended");
        }
        for (label, rel) in [
            ("Zen Browser", "zen"),
            ("LibreWolf", "librewolf"),
            ("Floorp", "Floorp"),
            ("Waterfox", "Waterfox"),
        ] {
            let dir = app_support.join(rel);
            if has_firefox_profile(&dir) {
                push_unique(label, format!("firefox:{}", dir.display()), "recommended");
            }
        }

        // Brave variants (Brave-Browser, Brave-Origin, Brave-Browser-Beta, Nightly, etc.)
        scan_brave_dir(
            &app_support.join("BraveSoftware"),
            "uses Keychain",
            &mut push_unique,
        );

        // Chromium family (native yt-dlp specs)
        for (label, spec, rel) in [
            ("Google Chrome", "chrome", "Google/Chrome"),
            ("Chromium", "chromium", "Chromium"),
            ("Vivaldi", "vivaldi", "Vivaldi"),
            ("Microsoft Edge", "edge", "Microsoft Edge"),
            ("Opera", "opera", "com.operasoftware.Opera"),
            ("Whale", "whale", "Naver/Whale"),
        ] {
            if has_chromium_profile(&app_support.join(rel)) {
                push_unique(label, spec.to_string(), "uses Keychain");
            }
        }

        // Chromium variants & forks (explicit profile path)
        for (label, browser_key, rel) in [
            ("Google Chrome Beta", "chrome", "Google/Chrome Beta"),
            ("Google Chrome Dev", "chrome", "Google/Chrome Dev"),
            ("Google Chrome Canary", "chrome", "Google/Chrome Canary"),
            ("Microsoft Edge Beta", "edge", "Microsoft Edge Beta"),
            ("Microsoft Edge Dev", "edge", "Microsoft Edge Dev"),
            ("Thorium", "chromium", "Thorium"),
            ("Helium", "chromium", "net.imput.helium"),
        ] {
            if let Some(profile_dir) = find_chromium_profile_subdir(&app_support.join(rel)) {
                push_unique(
                    label,
                    format!("{browser_key}:{}", profile_dir.display()),
                    "uses Keychain",
                );
            }
        }

        // Safari (requires Full Disk Access for terminal)
        let safari_container =
            home.join("Library/Containers/com.apple.Safari/Data/Library/Cookies");
        let safari_legacy = home.join("Library/Cookies/Cookies.binarycookies");
        if safari_container.is_dir() || safari_legacy.is_file() {
            push_unique("Safari", "safari".to_string(), "needs Full Disk Access");
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let cfg = xdg_config
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join(".config"));

        // 1. Firefox (native XDG FF147+, legacy ~/.mozilla, Flatpak XDG/legacy, Snap — all supported natively by yt-dlp)
        let ff_native_dirs = [
            cfg.join("mozilla/firefox"),
            home.join(".mozilla/firefox"),
            home.join(".var/app/org.mozilla.firefox/config/mozilla/firefox"),
            home.join(".var/app/org.mozilla.firefox/.mozilla/firefox"),
            home.join("snap/firefox/common/.mozilla/firefox"),
        ];
        if ff_native_dirs.iter().any(|d| has_firefox_profile(d)) {
            push_unique("Firefox", "firefox".to_string(), "recommended");
        }

        // 2. Firefox-based forks (pass explicit profile root via `firefox:<path>`)
        let ff_forks = [
            ("Zen Browser", home.join(".zen")),
            ("Zen Browser", cfg.join("zen")),
            (
                "Zen Browser (Flatpak)",
                home.join(".var/app/app.zen_browser.zen/.zen"),
            ),
            (
                "Zen Browser (Flatpak)",
                home.join(".var/app/app.zen_browser.zen/config/zen"),
            ),
            ("LibreWolf", home.join(".librewolf")),
            ("LibreWolf", cfg.join("librewolf")),
            (
                "LibreWolf (Flatpak)",
                home.join(".var/app/io.gitlab.librewolf-community/.librewolf"),
            ),
            ("Floorp", home.join(".floorp")),
            ("Floorp", cfg.join("floorp")),
            (
                "Floorp (Flatpak)",
                home.join(".var/app/one.ablaze.floorp/.floorp"),
            ),
            ("Waterfox", home.join(".waterfox")),
            ("Waterfox", cfg.join("waterfox")),
            ("Mullvad Browser", home.join(".mullvad/mullvadbrowser")),
            ("Cachy Browser", home.join(".cachy")),
        ];
        for (label, dir) in ff_forks {
            if has_firefox_profile(&dir) {
                push_unique(label, format!("firefox:{}", dir.display()), "recommended");
            }
        }

        // 3. Brave variants under $XDG_CONFIG_HOME/BraveSoftware/ (Brave-Browser, Brave-Origin, Beta, Nightly, etc.)
        scan_brave_dir(
            &cfg.join("BraveSoftware"),
            "may use keyring",
            &mut push_unique,
        );

        // 4. Chromium family (native paths supported directly by yt-dlp)
        for (label, spec, rel) in [
            ("Google Chrome", "chrome", "google-chrome"),
            ("Chromium", "chromium", "chromium"),
            ("Vivaldi", "vivaldi", "vivaldi"),
            ("Microsoft Edge", "edge", "microsoft-edge"),
            ("Opera", "opera", "opera"),
            ("Whale", "whale", "naver-whale"),
        ] {
            if has_chromium_profile(&cfg.join(rel)) {
                push_unique(label, spec.to_string(), "may use keyring");
            }
        }

        // 5. Chromium variants & forks (yt-dlp expects the profile subdir so dirname() finds Local State)
        let chromium_variants = [
            (
                "Google Chrome Beta",
                "chrome",
                cfg.join("google-chrome-beta"),
            ),
            (
                "Google Chrome Dev",
                "chrome",
                cfg.join("google-chrome-unstable"),
            ),
            (
                "Google Chrome Canary",
                "chrome",
                cfg.join("google-chrome-canary"),
            ),
            ("Vivaldi Snapshot", "vivaldi", cfg.join("vivaldi-snapshot")),
            (
                "Microsoft Edge Beta",
                "edge",
                cfg.join("microsoft-edge-beta"),
            ),
            ("Microsoft Edge Dev", "edge", cfg.join("microsoft-edge-dev")),
            ("Opera Beta", "opera", cfg.join("opera-beta")),
            ("Opera Developer", "opera", cfg.join("opera-developer")),
            ("Thorium", "chromium", cfg.join("thorium")),
            ("Helium", "chromium", cfg.join("helium")),
            ("Helium", "chromium", cfg.join("net.imput.helium")),
            (
                "Ungoogled Chromium",
                "chromium",
                cfg.join("ungoogled-chromium"),
            ),
        ];
        for (label, browser_key, base_dir) in chromium_variants {
            if let Some(profile_dir) = find_chromium_profile_subdir(&base_dir) {
                push_unique(
                    label,
                    format!("{browser_key}:{}", profile_dir.display()),
                    "may use keyring",
                );
            }
        }

        // 6. Chromium Flatpaks
        let chromium_flatpaks = [
            (
                "Brave (Flatpak)",
                "brave",
                home.join(".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser"),
            ),
            (
                "Google Chrome (Flatpak)",
                "chrome",
                home.join(".var/app/com.google.Chrome/config/google-chrome"),
            ),
            (
                "Chromium (Flatpak)",
                "chromium",
                home.join(".var/app/org.chromium.Chromium/config/chromium"),
            ),
            (
                "Vivaldi (Flatpak)",
                "vivaldi",
                home.join(".var/app/com.vivaldi.Vivaldi/config/vivaldi"),
            ),
            (
                "Microsoft Edge (Flatpak)",
                "edge",
                home.join(".var/app/com.microsoft.Edge/config/microsoft-edge"),
            ),
        ];
        for (label, browser_key, base_dir) in chromium_flatpaks {
            if let Some(profile_dir) = find_chromium_profile_subdir(&base_dir) {
                push_unique(
                    label,
                    format!("{browser_key}:{}", profile_dir.display()),
                    "may use keyring",
                );
            }
        }
    }

    found
}

/// Dynamically detect all Brave channels inside `BraveSoftware/` (Brave-Browser, Brave-Origin,
/// Brave-Browser-Beta, Brave-Browser-Nightly, etc.).
fn scan_brave_dir(
    brave_root: &Path,
    note: &'static str,
    push_unique: &mut impl FnMut(&str, String, &'static str),
) {
    // Check standard Brave-Browser first so yt-dlp's native `"brave"` spec is preferred
    if has_chromium_profile(&brave_root.join("Brave-Browser")) {
        push_unique("Brave", "brave".to_string(), note);
    }

    let Ok(entries) = fs::read_dir(brave_root) else {
        return;
    };
    let mut subdirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_dir() {
                return None;
            }
            let name = e.file_name().to_str()?.to_string();
            if name == "Brave-Browser" {
                return None;
            }
            Some((name, p))
        })
        .collect();
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, dir) in subdirs {
        if let Some(profile_dir) = find_chromium_profile_subdir(&dir) {
            let label = match name.as_str() {
                "Brave-Origin" => "Brave Origin".to_string(),
                "Brave-Browser-Beta" => "Brave Beta".to_string(),
                "Brave-Browser-Nightly" => "Brave Nightly".to_string(),
                "Brave-Origin-Beta" => "Brave Origin Beta".to_string(),
                "Brave-Origin-Nightly" => "Brave Origin Nightly".to_string(),
                other => other.replace('-', " "),
            };
            push_unique(&label, format!("brave:{}", profile_dir.display()), note);
        }
    }
}

fn has_firefox_profile(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    if dir.join("profiles.ini").is_file() || dir.join("Profiles").is_dir() {
        return true;
    }
    // Check if any immediate subdirectory contains cookies.sqlite
    fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.path().join("cookies.sqlite").is_file())
    })
}

fn has_chromium_profile(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    dir.join("Local State").is_file()
        || dir.join("Default").is_dir()
        || dir.join("Network/Cookies").is_file()
        || dir.join("Cookies").is_file()
}

/// Find the active Chromium profile subdirectory (`Default` or `Profile N`) by choosing the one
/// with the most recently modified `Cookies` database metadata (never reading cookie contents).
fn find_chromium_profile_subdir(base_dir: &Path) -> Option<PathBuf> {
    if !has_chromium_profile(base_dir) {
        return None;
    }
    // Opera stores Cookies directly at the root directory (or root/Network/Cookies) without profile subdirs
    if (base_dir.join("Network/Cookies").is_file() || base_dir.join("Cookies").is_file())
        && !base_dir.join("Default").is_dir()
    {
        return Some(base_dir.to_path_buf());
    }

    let entries = fs::read_dir(base_dir).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut fallback_default: Option<PathBuf> = None;
    let mut fallback_profile: Option<PathBuf> = None;

    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if name != "Default" && !name.starts_with("Profile ") {
            continue;
        }
        if name == "Default" {
            fallback_default = Some(p.clone());
        } else if fallback_profile.is_none() {
            fallback_profile = Some(p.clone());
        }
        let cookie_mtime = fs::metadata(p.join("Network/Cookies"))
            .or_else(|_| fs::metadata(p.join("Cookies")))
            .ok()
            .and_then(|m| m.modified().ok());
        if let Some(mtime) = cookie_mtime
            && best.as_ref().is_none_or(|(prev, _)| mtime > *prev)
        {
            best = Some((mtime, p));
        }
    }

    best.map(|(_, p)| p)
        .or(fallback_default)
        .or(fallback_profile)
}

/// Convert a `yt-dlp --cookies-from-browser` spec into a clean display label.
pub fn pretty_browser_label(spec: &str) -> String {
    let lower = spec.to_ascii_lowercase();
    if lower.contains(".zen") || lower.ends_with("/zen") {
        return "Zen Browser".to_string();
    }
    if lower.contains("librewolf") {
        return "LibreWolf".to_string();
    }
    if lower.contains("floorp") {
        return "Floorp".to_string();
    }
    if lower.contains("waterfox") {
        return "Waterfox".to_string();
    }
    if lower.contains("mullvad") {
        return "Mullvad Browser".to_string();
    }
    if lower.contains(".cachy") {
        return "Cachy Browser".to_string();
    }
    if lower.contains("brave-origin-nightly") {
        return "Brave Origin Nightly".to_string();
    }
    if lower.contains("brave-origin-beta") {
        return "Brave Origin Beta".to_string();
    }
    if lower.contains("brave-origin") {
        return "Brave Origin".to_string();
    }
    if lower.contains("brave-browser-beta") {
        return "Brave Beta".to_string();
    }
    if lower.contains("brave-browser-nightly") {
        return "Brave Nightly".to_string();
    }
    if lower.contains("thorium") {
        return "Thorium".to_string();
    }
    if lower.contains("helium") {
        return "Helium".to_string();
    }
    if lower.contains("ungoogled-chromium") {
        return "Ungoogled Chromium".to_string();
    }
    if lower.contains("vivaldi-snapshot") {
        return "Vivaldi Snapshot".to_string();
    }
    if lower.contains("google-chrome-beta") || lower.contains("chrome beta") {
        return "Google Chrome Beta".to_string();
    }
    if lower.contains("google-chrome-unstable") || lower.contains("chrome dev") {
        return "Google Chrome Dev".to_string();
    }
    if lower.contains("google-chrome-canary") || lower.contains("chrome canary") {
        return "Google Chrome Canary".to_string();
    }
    if lower.contains("microsoft-edge-beta") || lower.contains("microsoft edge beta") {
        return "Microsoft Edge Beta".to_string();
    }
    if lower.contains("microsoft-edge-dev") || lower.contains("microsoft edge dev") {
        return "Microsoft Edge Dev".to_string();
    }
    if lower.contains("opera-beta") {
        return "Opera Beta".to_string();
    }
    if lower.contains("opera-developer") {
        return "Opera Developer".to_string();
    }
    let base = spec
        .split([':', '+'])
        .next()
        .unwrap_or(spec)
        .to_ascii_lowercase();
    match base.as_str() {
        "firefox" => "Firefox".to_string(),
        "brave" => "Brave".to_string(),
        "chrome" => "Google Chrome".to_string(),
        "chromium" => "Chromium".to_string(),
        "vivaldi" => "Vivaldi".to_string(),
        "edge" => "Microsoft Edge".to_string(),
        "opera" => "Opera".to_string(),
        "safari" => "Safari".to_string(),
        "whale" => "Whale".to_string(),
        _ => spec.to_string(),
    }
}

/// Load the user's saved preferred cookie browser spec (only the browser name/spec, never cookies).
pub fn load_saved_cookie_source(path: &Path) -> Option<CookieSource> {
    let content = fs::read_to_string(path).ok()?;
    let line = content.lines().map(sanitize_text).find(|l| !l.is_empty())?;
    if let Some(file_path) = line.strip_prefix("file:") {
        let trimmed = file_path.trim();
        if trimmed.is_empty() {
            None
        } else if let Some(rest) = trimmed.strip_prefix("~/") {
            let home = env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            Some(CookieSource::File(home.join(rest)))
        } else {
            Some(CookieSource::File(PathBuf::from(trimmed)))
        }
    } else {
        Some(CookieSource::from_browser_spec(&line))
    }
}

/// Persist the user's preferred cookie browser spec atomically with `0600` permissions on Unix.
pub fn save_cookie_source(path: &Path, source: &CookieSource) -> std::io::Result<()> {
    let serialized = match source {
        CookieSource::Browser { spec, .. } => format!("{}\n", sanitize_text(spec)),
        CookieSource::File(p) => format!("file:{}\n", sanitize_text(&p.to_string_lossy())),
    };
    write_private_atomic(path, serialized.as_bytes())
}

/// Delete the saved cookie browser preference file if it exists.
pub fn clear_saved_cookie_source(path: &Path) -> bool {
    fs::remove_file(path).is_ok()
}

/// Detect whether `yt-dlp` stderr indicates YouTube requires an authenticated / age-verified account.
pub fn is_auth_required_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("sign in to confirm your age")
        || lower.contains("sign in to confirm you")
        || lower.contains("use --cookies-from-browser or --cookies")
        || lower.contains("this video may be inappropriate for some users")
        || lower.contains("age-restricted")
        || lower.contains("age restricted")
        || lower.contains("sign in if you've been granted access")
        || lower.contains("join this channel to get access")
}

/// Detect whether `yt-dlp` stderr indicates failure reading/decrypting browser cookies.
pub fn is_cookie_read_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    (lower.contains("could not find") && lower.contains("cookies database"))
        || (lower.contains("could not copy") && lower.contains("cookie"))
        || lower.contains("failed to decrypt")
        || lower.contains("cannot decrypt")
        || lower.contains("cannot extract cookies")
        || lower.contains("unsupported browser")
        || lower.contains("keyring")
        || lower.contains("secretstorage")
        || lower.contains("full disk access")
        || (lower.contains("cookies") && lower.contains("permission denied"))
        || (lower.contains("cookies") && lower.contains("database is locked"))
}

/// Produce a clean, human-readable summary of an auth or cookie failure from `yt-dlp` stderr.
pub fn summarize_auth_error(stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("sign in to confirm your age")
        || lower.contains("inappropriate for some users")
        || lower.contains("age-restricted")
        || lower.contains("age restricted")
    {
        "This video is age-restricted and requires an age-verified YouTube account.".to_string()
    } else if lower.contains("sign in to confirm you") {
        "YouTube requested sign-in verification to play this video.".to_string()
    } else if lower.contains("join this channel") {
        "This video is members-only and requires a signed-in channel member account.".to_string()
    } else if lower.contains("granted access") {
        "This private video requires a signed-in account with access.".to_string()
    } else {
        "This video requires a signed-in YouTube account.".to_string()
    }
}

pub fn summarize_cookie_read_error(stderr: &str, browser_label: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("keyring") || lower.contains("secretstorage") || lower.contains("decrypt") {
        format!(
            "Could not decrypt {browser_label} cookies (keyring locked?). Try Firefox or --cookies."
        )
    } else if lower.contains("full disk access") || lower.contains("permission denied") {
        format!(
            "Permission denied reading {browser_label} cookies. Grant terminal access or pick another browser."
        )
    } else if lower.contains("could not find") && lower.contains("cookies database") {
        format!("No cookie database found for {browser_label}. Pick another browser.")
    } else if lower.contains("database is locked") {
        format!("{browser_label} cookie database is locked. Close the browser or try another.")
    } else {
        format!("Failed to load cookies from {browser_label}. Try another browser.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cookie_source_ytdlp_and_mpv_args() {
        let ff = CookieSource::from_browser_spec("firefox");
        assert_eq!(ff.display_label(), "Firefox");
        assert_eq!(ff.ytdlp_args(), vec!["--cookies-from-browser", "firefox"]);
        assert_eq!(
            ff.mpv_args(),
            vec!["--ytdl-raw-options-append=cookies-from-browser=firefox"]
        );

        let zen = CookieSource::from_browser_spec("firefox:/home/user/.zen");
        assert_eq!(zen.display_label(), "Zen Browser");

        let brave_origin = CookieSource::from_browser_spec(
            "brave:/home/user/.config/BraveSoftware/Brave-Origin/Default",
        );
        assert_eq!(brave_origin.display_label(), "Brave Origin");

        let file = CookieSource::File(PathBuf::from("/tmp/my dir/cookies.txt"));
        assert_eq!(file.display_label(), "cookies.txt");
        assert_eq!(
            file.ytdlp_args(),
            vec!["--cookies", "/tmp/my dir/cookies.txt"]
        );
        assert_eq!(
            file.mpv_args(),
            vec!["--ytdl-raw-options-append=cookies=/tmp/my dir/cookies.txt"]
        );
    }

    #[test]
    fn test_auth_and_cookie_error_classifiers() {
        assert!(is_auth_required_error(
            "ERROR: [youtube] abc: Sign in to confirm your age. This video may be inappropriate for some users."
        ));
        assert!(is_auth_required_error(
            "ERROR: [youtube] abc: Sign in to confirm you\u{2019}re not a bot. Use --cookies-from-browser or --cookies for the authentication."
        ));
        assert!(is_auth_required_error(
            "ERROR: [youtube] abc: Join this channel to get access to members-only content."
        ));
        assert!(!is_auth_required_error(
            "ERROR: [youtube] abc: Video unavailable. This video has been removed by the uploader."
        ));
        assert!(!is_auth_required_error(
            "ERROR: Unable to download webpage: HTTP Error 404"
        ));

        assert!(is_cookie_read_error(
            "ERROR: could not find firefox cookies database in '/home/user/.mozilla/firefox'"
        ));
        assert!(is_cookie_read_error(
            "ERROR: Failed to decrypt with keyring / secretstorage"
        ));
        assert!(is_cookie_read_error(
            "WARNING: cannot decrypt v11 cookies: no key found"
        ));
        assert!(
            summarize_cookie_read_error(
                "WARNING: cannot decrypt v11 cookies: no key found",
                "Brave Origin"
            )
            .contains("keyring locked")
        );
        assert!(!is_cookie_read_error("ERROR: Video unavailable"));
    }

    #[test]
    fn test_cookie_pref_save_load_clear_atomic() {
        let tmp = std::env::temp_dir().join(format!(
            "yfyt_cookie_pref_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        assert!(load_saved_cookie_source(&tmp).is_none());

        let ff = CookieSource::from_browser_spec("firefox");
        save_cookie_source(&tmp, &ff).unwrap();
        assert_eq!(load_saved_cookie_source(&tmp), Some(ff));

        let file_src = CookieSource::File(PathBuf::from("/tmp/cookies.txt"));
        save_cookie_source(&tmp, &file_src).unwrap();
        assert_eq!(load_saved_cookie_source(&tmp), Some(file_src));

        assert!(clear_saved_cookie_source(&tmp));
        assert!(load_saved_cookie_source(&tmp).is_none());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn test_detect_browsers_linux_priority_and_flatpak() {
        let tmp = std::env::temp_dir().join(format!(
            "yfyt_detect_browsers_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let cfg = tmp.join(".config");

        // Create Firefox 147+ XDG dir, Zen dir, Brave dir, and Flatpak Chrome dir
        let ff_dir = cfg.join("mozilla/firefox");
        fs::create_dir_all(&ff_dir).unwrap();
        fs::write(ff_dir.join("profiles.ini"), "[Profile0]\n").unwrap();

        let zen_dir = tmp.join(".zen");
        fs::create_dir_all(&zen_dir).unwrap();
        fs::write(zen_dir.join("profiles.ini"), "[Profile0]\n").unwrap();

        let brave_dir = cfg.join("BraveSoftware/Brave-Browser");
        fs::create_dir_all(brave_dir.join("Default")).unwrap();

        let brave_origin_dir = cfg.join("BraveSoftware/Brave-Origin");
        fs::create_dir_all(brave_origin_dir.join("Default")).unwrap();

        let thorium_dir = cfg.join("thorium");
        fs::create_dir_all(thorium_dir.join("Default")).unwrap();

        let flatpak_chrome = tmp.join(".var/app/com.google.Chrome/config/google-chrome");
        fs::create_dir_all(flatpak_chrome.join("Default")).unwrap();
        fs::write(flatpak_chrome.join("Local State"), "{}").unwrap();

        // Empty uninitialized Chromium dir must NOT be detected
        fs::create_dir_all(cfg.join("chromium")).unwrap();

        let detected = detect_browsers(&tmp, Some(&cfg));
        let labels: Vec<&str> = detected.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Firefox",
                "Zen Browser",
                "Brave",
                "Brave Origin",
                "Thorium",
                "Google Chrome (Flatpak)"
            ]
        );
        assert_eq!(detected[0].spec, "firefox");
        assert_eq!(detected[1].spec, format!("firefox:{}", zen_dir.display()));
        assert_eq!(detected[2].spec, "brave");
        assert_eq!(
            detected[3].spec,
            format!("brave:{}", brave_origin_dir.join("Default").display())
        );
        assert_eq!(
            detected[4].spec,
            format!("chromium:{}", thorium_dir.join("Default").display())
        );
        assert_eq!(
            detected[5].spec,
            format!("chrome:{}", flatpak_chrome.join("Default").display())
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_cookie_pref_tilde_expansion_and_sanitization() {
        let tmp = std::env::temp_dir().join(format!(
            "yfyt_cookie_tilde_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        fs::write(&tmp, "file:~/my-cookies.txt\x1b[31m\n").unwrap();
        let loaded = load_saved_cookie_source(&tmp).expect("should load file cookie pref");
        match &loaded {
            CookieSource::File(p) => {
                let s = p.to_string_lossy();
                assert!(!s.starts_with("~/") || std::env::var_os("HOME").is_none());
                assert!(!s.contains('\x1b'));
            }
            other => panic!("expected CookieSource::File, got {other:?}"),
        }
        assert!(!loaded.display_label().contains('\x1b'));
        let _ = fs::remove_file(&tmp);
    }
}
