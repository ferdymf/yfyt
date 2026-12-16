use std::collections::HashSet;
#[cfg(all(unix, not(target_os = "macos")))]
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{expand_tilde, home_dir};
#[cfg(target_os = "windows")]
use crate::config::{windows_local_app_data, windows_roaming_app_data};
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
    let home = home_dir();
    #[cfg(target_os = "windows")]
    {
        detect_browsers_windows(
            &windows_roaming_app_data(&home),
            &windows_local_app_data(&home),
        )
    }
    #[cfg(target_os = "macos")]
    {
        detect_browsers_with_keyring(&home, None, None)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let xdg_config = env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let keyring_suffix = detect_linux_keyring_suffix();
        detect_browsers_with_keyring(&home, xdg_config.as_deref(), keyring_suffix)
    }
}

#[cfg(target_os = "windows")]
fn join_rel(base: &Path, parts: &[&str]) -> PathBuf {
    let mut path = base.to_path_buf();
    for part in parts {
        path.push(part);
    }
    path
}

#[cfg(target_os = "windows")]
pub fn detect_browsers_windows(roaming: &Path, local: &Path) -> Vec<DetectedBrowser> {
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

    // 1. Firefox family first (no Windows DPAPI / App-Bound cookie encryption or open-DB locks)
    if has_firefox_profile(&join_rel(roaming, &["Mozilla", "Firefox"])) {
        push_unique("Firefox", "firefox".to_string(), "recommended");
    }
    for (label, parts) in [
        ("Zen Browser", &["zen"][..]),
        ("LibreWolf", &["librewolf"][..]),
        ("Floorp", &["Floorp"][..]),
        ("Waterfox", &["Waterfox"][..]),
        ("Mullvad Browser", &["Mullvad", "MullvadBrowser"][..]),
    ] {
        let dir = join_rel(roaming, parts);
        if has_firefox_profile(&dir) {
            push_unique(label, format!("firefox:{}", dir.display()), "recommended");
        }
    }

    // 2. Brave variants under %LOCALAPPDATA%\BraveSoftware\<Variant>\User Data
    scan_brave_dir_windows(
        &local.join("BraveSoftware"),
        "close if locked",
        &mut push_unique,
    );

    // 3. Chromium family (native yt-dlp specs)
    for (label, spec, parts) in [
        (
            "Google Chrome",
            "chrome",
            &["Google", "Chrome", "User Data"][..],
        ),
        ("Chromium", "chromium", &["Chromium", "User Data"][..]),
        (
            "Microsoft Edge",
            "edge",
            &["Microsoft", "Edge", "User Data"][..],
        ),
        ("Vivaldi", "vivaldi", &["Vivaldi", "User Data"][..]),
        ("Whale", "whale", &["Naver", "Naver Whale", "User Data"][..]),
    ] {
        if has_chromium_profile(&join_rel(local, parts)) {
            push_unique(
                label,
                format_chromium_spec(spec, None, None),
                "close if locked",
            );
        }
    }

    // Opera & Opera GX live under %APPDATA%\Opera Software\
    if has_chromium_profile(&join_rel(roaming, &["Opera Software", "Opera Stable"])) {
        push_unique("Opera", "opera".to_string(), "close if locked");
    }
    if let Some(profile_dir) =
        find_chromium_profile_subdir(&join_rel(roaming, &["Opera Software", "Opera GX Stable"]))
    {
        push_unique(
            "Opera GX",
            format_chromium_spec("opera", None, Some(&profile_dir)),
            "close if locked",
        );
    }

    // 4. Chromium variants & forks (explicit profile subdir so dirname() finds Local State)
    for (label, browser_key, parts) in [
        (
            "Google Chrome Beta",
            "chrome",
            &["Google", "Chrome Beta", "User Data"][..],
        ),
        (
            "Google Chrome Dev",
            "chrome",
            &["Google", "Chrome Dev", "User Data"][..],
        ),
        (
            "Google Chrome Canary",
            "chrome",
            &["Google", "Chrome SxS", "User Data"][..],
        ),
        (
            "Microsoft Edge Beta",
            "edge",
            &["Microsoft", "Edge Beta", "User Data"][..],
        ),
        (
            "Microsoft Edge Dev",
            "edge",
            &["Microsoft", "Edge Dev", "User Data"][..],
        ),
        ("Thorium", "chromium", &["Thorium", "User Data"][..]),
        ("Helium", "chromium", &["imput", "Helium", "User Data"][..]),
    ] {
        if let Some(profile_dir) = find_chromium_profile_subdir(&join_rel(local, parts)) {
            push_unique(
                label,
                format_chromium_spec(browser_key, None, Some(&profile_dir)),
                "close if locked",
            );
        }
    }

    found
}

#[cfg(unix)]
pub fn detect_browsers_with_keyring(
    home: &Path,
    xdg_config: Option<&Path>,
    keyring_suffix: Option<&str>,
) -> Vec<DetectedBrowser> {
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
        let _ = (xdg_config, keyring_suffix);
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
            None,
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

    #[cfg(all(unix, not(target_os = "macos")))]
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
            keyring_suffix,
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
                push_unique(
                    label,
                    format_chromium_spec(spec, keyring_suffix, None),
                    "may use keyring",
                );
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
                    format_chromium_spec(browser_key, keyring_suffix, Some(&profile_dir)),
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
                    format_chromium_spec(browser_key, keyring_suffix, Some(&profile_dir)),
                    "may use keyring",
                );
            }
        }
    }

    found
}

fn format_chromium_spec(
    browser_key: &str,
    keyring_suffix: Option<&str>,
    profile_dir: Option<&Path>,
) -> String {
    match (keyring_suffix, profile_dir) {
        (Some(kr), Some(dir)) => format!("{browser_key}+{kr}:{}", dir.display()),
        (Some(kr), None) => format!("{browser_key}+{kr}"),
        (None, Some(dir)) => format!("{browser_key}:{}", dir.display()),
        (None, None) => browser_key.to_string(),
    }
}

/// On Linux tiling WMs (Hyprland, Sway, Niri, i3, etc.), `yt-dlp` does not recognize
/// `XDG_CURRENT_DESKTOP` and falls back to `BASICTEXT`, failing to decrypt Chromium `v11`
/// cookies stored in `gnome-keyring-daemon`. When an active GNOME Keyring control socket is
/// present on an unrecognized desktop, return `Some("gnomekeyring")` so `yt-dlp` receives
/// `BROWSER+gnomekeyring[:PROFILE]` (still decrypting `v10` cookies transparently too).
#[cfg(all(unix, not(target_os = "macos")))]
fn detect_linux_keyring_suffix() -> Option<&'static str> {
    let xdg_desktop = env::var("XDG_CURRENT_DESKTOP").ok();
    let desktop_session = env::var("DESKTOP_SESSION").ok();
    let has_gnome_id = env::var_os("GNOME_DESKTOP_SESSION_ID").is_some();
    let has_kde_full = env::var_os("KDE_FULL_SESSION").is_some();
    let gnome_keyring_ctrl = env::var_os("GNOME_KEYRING_CONTROL")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let xdg_runtime = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);

    detect_linux_keyring_suffix_from(
        xdg_desktop.as_deref(),
        desktop_session.as_deref(),
        has_gnome_id,
        has_kde_full,
        gnome_keyring_ctrl.as_deref(),
        xdg_runtime.as_deref(),
    )
}

#[cfg(all(unix, not(target_os = "macos")))]
fn detect_linux_keyring_suffix_from(
    xdg_current_desktop: Option<&str>,
    desktop_session: Option<&str>,
    has_gnome_desktop_session_id: bool,
    has_kde_full_session: bool,
    gnome_keyring_control: Option<&Path>,
    xdg_runtime_dir: Option<&Path>,
) -> Option<&'static str> {
    if has_gnome_desktop_session_id || has_kde_full_session {
        return None;
    }
    if let Some(raw) = xdg_current_desktop {
        for part in raw.split(':').map(str::trim) {
            if matches!(
                part,
                "Unity"
                    | "Deepin"
                    | "GNOME"
                    | "X-Cinnamon"
                    | "KDE"
                    | "Pantheon"
                    | "XFCE"
                    | "UKUI"
                    | "LXQt"
            ) {
                return None;
            }
        }
    }
    if let Some(ds) = desktop_session
        && (matches!(
            ds,
            "deepin" | "mate" | "gnome" | "kde4" | "kde-plasma" | "kde" | "ukui"
        ) || ds.contains("xfce")
            || ds.contains("xubuntu"))
    {
        return None;
    }

    let has_gnome_keyring = gnome_keyring_control.is_some_and(Path::exists)
        || xdg_runtime_dir.is_some_and(|dir| dir.join("keyring/control").exists());
    if has_gnome_keyring {
        Some("gnomekeyring")
    } else {
        None
    }
}

fn brave_variant_label(name: &str) -> String {
    match name {
        "Brave-Origin" => "Brave Origin".to_string(),
        "Brave-Browser-Beta" => "Brave Beta".to_string(),
        "Brave-Browser-Nightly" => "Brave Nightly".to_string(),
        "Brave-Origin-Beta" => "Brave Origin Beta".to_string(),
        "Brave-Origin-Nightly" => "Brave Origin Nightly".to_string(),
        other => other.replace('-', " "),
    }
}

/// Dynamically detect all Brave channels inside `BraveSoftware/` (Brave-Browser, Brave-Origin,
/// Brave-Browser-Beta, Brave-Browser-Nightly, etc.).
#[cfg(unix)]
fn scan_brave_dir(
    brave_root: &Path,
    note: &'static str,
    keyring_suffix: Option<&str>,
    push_unique: &mut impl FnMut(&str, String, &'static str),
) {
    // Check standard Brave-Browser first so yt-dlp's native `"brave"` spec is preferred
    if has_chromium_profile(&brave_root.join("Brave-Browser")) {
        push_unique(
            "Brave",
            format_chromium_spec("brave", keyring_suffix, None),
            note,
        );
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
            let label = brave_variant_label(&name);
            push_unique(
                &label,
                format_chromium_spec("brave", keyring_suffix, Some(&profile_dir)),
                note,
            );
        }
    }
}

#[cfg(target_os = "windows")]
fn scan_brave_dir_windows(
    brave_root: &Path,
    note: &'static str,
    push_unique: &mut impl FnMut(&str, String, &'static str),
) {
    if has_chromium_profile(&brave_root.join("Brave-Browser").join("User Data")) {
        push_unique("Brave", format_chromium_spec("brave", None, None), note);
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
            if name.eq_ignore_ascii_case("Brave-Browser") {
                return None;
            }
            Some((name, p))
        })
        .collect();
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, dir) in subdirs {
        if let Some(profile_dir) = find_chromium_profile_subdir(&dir.join("User Data")) {
            let label = brave_variant_label(&name);
            push_unique(
                &label,
                format_chromium_spec("brave", None, Some(&profile_dir)),
                note,
            );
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
        || dir.join("Network").join("Cookies").is_file()
        || dir.join("Cookies").is_file()
}

/// Find the active Chromium profile subdirectory (`Default` or `Profile N`) by choosing the one
/// with the most recently modified `Cookies` database metadata (never reading cookie contents).
fn find_chromium_profile_subdir(base_dir: &Path) -> Option<PathBuf> {
    if !has_chromium_profile(base_dir) {
        return None;
    }
    // Opera stores Cookies directly at the root directory (or root/Network/Cookies) without profile subdirs
    if (base_dir.join("Network").join("Cookies").is_file() || base_dir.join("Cookies").is_file())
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
        let cookie_mtime = fs::metadata(p.join("Network").join("Cookies"))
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
    let trimmed_lower = lower.trim_end_matches(['/', '\\']);
    let base = spec
        .split([':', '+'])
        .next()
        .unwrap_or(spec)
        .to_ascii_lowercase();

    if matches!(base.as_str(), "firefox" | "zen") {
        if lower.contains(".zen")
            || trimmed_lower.ends_with("/zen")
            || trimmed_lower.ends_with("\\zen")
            || lower.contains("/zen/profiles")
            || lower.contains("\\zen\\profiles")
        {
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
    }
    if base == "brave" {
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
    }
    if base == "chromium" {
        if lower.contains("thorium") {
            return "Thorium".to_string();
        }
        if lower.contains("helium") {
            return "Helium".to_string();
        }
        if lower.contains("ungoogled-chromium") {
            return "Ungoogled Chromium".to_string();
        }
    }
    if base == "vivaldi" && lower.contains("vivaldi-snapshot") {
        return "Vivaldi Snapshot".to_string();
    }
    if base == "chrome" {
        if lower.contains("google-chrome-beta") || lower.contains("chrome beta") {
            return "Google Chrome Beta".to_string();
        }
        if lower.contains("google-chrome-unstable") || lower.contains("chrome dev") {
            return "Google Chrome Dev".to_string();
        }
        if lower.contains("google-chrome-canary")
            || lower.contains("chrome canary")
            || lower.contains("chrome sxs")
        {
            return "Google Chrome Canary".to_string();
        }
    }
    if base == "opera" {
        if lower.contains("opera gx") {
            return "Opera GX".to_string();
        }
        if lower.contains("opera-beta") {
            return "Opera Beta".to_string();
        }
        if lower.contains("opera-developer") {
            return "Opera Developer".to_string();
        }
    }
    if base == "edge" {
        if lower.contains("microsoft-edge-beta") || lower.contains("microsoft edge beta") {
            return "Microsoft Edge Beta".to_string();
        }
        if lower.contains("microsoft-edge-dev") || lower.contains("microsoft edge dev") {
            return "Microsoft Edge Dev".to_string();
        }
    }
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
        } else {
            Some(CookieSource::File(expand_tilde(trimmed, &home_dir())))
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
        || lower.contains("dpapi")
        || lower.contains("app-bound")
        || lower.contains("keyring")
        || lower.contains("secretstorage")
        || lower.contains("kwallet-query")
        || lower.contains("full disk access")
        || (lower.contains("cookies") && lower.contains("permission denied"))
        || (lower.contains("cookies") && lower.contains("database is locked"))
        || (lower.contains("cookie")
            && (lower.contains("in use by another process") || lower.contains("winerror 32")))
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
    if lower.contains("secretstorage")
        && (lower.contains("not available") || lower.contains("not installed"))
    {
        format!(
            "Missing 'secretstorage' for {browser_label} cookies — install python-secretstorage or use --cookies."
        )
    } else if lower.contains("kwallet-query") && lower.contains("not found") {
        format!(
            "Missing 'kwallet-query' for {browser_label} cookies — install kwallet or use --cookies."
        )
    } else if lower.contains("dpapi") || lower.contains("app-bound") {
        format!(
            "Could not decrypt {browser_label} cookies (Windows DPAPI / App-Bound encryption). Try Firefox or --cookies."
        )
    } else if lower.contains("full disk access") || lower.contains("permission denied") {
        format!(
            "Permission denied reading {browser_label} cookies. Grant terminal access or pick another browser."
        )
    } else if lower.contains("keyring")
        || lower.contains("secretstorage")
        || lower.contains("kwallet-query")
        || lower.contains("decrypt")
    {
        format!(
            "Could not decrypt {browser_label} cookies (keyring locked?). Try Firefox or --cookies."
        )
    } else if (lower.contains("could not copy") && lower.contains("cookie"))
        || (lower.contains("cookie")
            && (lower.contains("in use by another process") || lower.contains("winerror 32")))
    {
        format!(
            "{browser_label} cookie database is locked by the open browser. Close {browser_label}, try Firefox, or use --cookies."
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
        assert!(
            summarize_cookie_read_error(
                "ERROR: secretstorage not available as the `secretstorage` module is not installed.",
                "Brave Origin"
            )
            .contains("python-secretstorage")
        );
        assert!(is_cookie_read_error(
            "ERROR: kwallet-query command not found."
        ));
        assert!(
            summarize_cookie_read_error("ERROR: kwallet-query command not found.", "Brave")
                .contains("kwallet")
        );
        assert!(
            summarize_cookie_read_error("ERROR: kwallet-query failed with return code 1.", "Brave")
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

    #[cfg(all(unix, not(target_os = "macos")))]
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

        let detected = detect_browsers_with_keyring(&tmp, Some(&cfg), None);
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

        // With explicit Linux keyring suffix (e.g. Hyprland/Sway + gnome-keyring-daemon),
        // Chromium-family browsers receive `+gnomekeyring` while Firefox stays untouched.
        let detected_kr = detect_browsers_with_keyring(&tmp, Some(&cfg), Some("gnomekeyring"));
        assert_eq!(detected_kr[0].spec, "firefox");
        assert_eq!(
            detected_kr[1].spec,
            format!("firefox:{}", zen_dir.display())
        );
        assert_eq!(detected_kr[2].spec, "brave+gnomekeyring");
        assert_eq!(
            detected_kr[3].spec,
            format!(
                "brave+gnomekeyring:{}",
                brave_origin_dir.join("Default").display()
            )
        );
        assert_eq!(
            detected_kr[4].spec,
            format!(
                "chromium+gnomekeyring:{}",
                thorium_dir.join("Default").display()
            )
        );
        assert_eq!(
            detected_kr[5].spec,
            format!(
                "chrome+gnomekeyring:{}",
                flatpak_chrome.join("Default").display()
            )
        );
        assert_eq!(
            CookieSource::from_browser_spec(&detected_kr[3].spec).display_label(),
            "Brave Origin"
        );
        assert_eq!(
            CookieSource::from_browser_spec(&detected_kr[2].spec).display_label(),
            "Brave"
        );

        // Keyring suffix detection: active socket on Hyprland -> gnomekeyring; GNOME/KDE -> None
        let rt_dir = tmp.join("runtime");
        fs::create_dir_all(rt_dir.join("keyring")).unwrap();
        fs::write(rt_dir.join("keyring/control"), "").unwrap();
        assert_eq!(
            detect_linux_keyring_suffix_from(
                Some("Hyprland"),
                None,
                false,
                false,
                None,
                Some(&rt_dir),
            ),
            Some("gnomekeyring")
        );
        assert_eq!(
            detect_linux_keyring_suffix_from(
                Some("GNOME"),
                None,
                false,
                false,
                None,
                Some(&rt_dir),
            ),
            None
        );
        assert_eq!(
            detect_linux_keyring_suffix_from(Some("KDE"), None, false, false, None, Some(&rt_dir),),
            None
        );
        assert_eq!(
            detect_linux_keyring_suffix_from(Some("Hyprland"), None, false, false, None, None),
            None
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
                assert!(!s.starts_with("~/") || crate::config::home_dir_opt().is_none());
                assert!(!s.contains('\x1b'));
            }
            other => panic!("expected CookieSource::File, got {other:?}"),
        }
        assert!(!loaded.display_label().contains('\x1b'));
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn test_windows_cookie_error_classifiers() {
        assert!(is_cookie_read_error("ERROR: Failed to decrypt with DPAPI"));
        assert!(
            summarize_cookie_read_error("ERROR: Failed to decrypt with DPAPI", "Google Chrome")
                .contains("DPAPI")
        );
        assert!(is_cookie_read_error(
            "ERROR: Could not copy Chrome cookie database. See yt-dlp FAQ."
        ));
        assert!(
            summarize_cookie_read_error(
                "ERROR: Could not copy Chrome cookie database.",
                "Google Chrome"
            )
            .contains("Close Google Chrome")
        );
        // Permission errors on Unix/macOS must not be misclassified as open-browser lock errors
        assert!(
            summarize_cookie_read_error(
                "ERROR: Could not copy Safari cookie database: Permission denied (Full Disk Access)",
                "Safari"
            )
            .contains("Permission denied")
        );
        // Unrelated username/directory named `zen` must not mislabel other browsers as Zen Browser
        assert_eq!(
            pretty_browser_label("brave:/home/zen/.config/BraveSoftware/Brave-Origin/Default"),
            "Brave Origin"
        );
        assert_eq!(
            pretty_browser_label("firefox:/home/zen/.mozilla/firefox"),
            "Firefox"
        );
        assert_eq!(
            pretty_browser_label(r"firefox:C:\Users\alice\AppData\Roaming\zen"),
            "Zen Browser"
        );
        assert_eq!(
            pretty_browser_label(r"firefox:C:\Users\alice\AppData\Roaming\zen\Profiles\default"),
            "Zen Browser"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_detect_browsers_windows_priority_and_variants() {
        let tmp = std::env::temp_dir().join(format!(
            "yfyt_detect_win_browsers_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let roaming = tmp.join("Roaming");
        let local = tmp.join("Local");

        let ff_dir = roaming.join("Mozilla").join("Firefox");
        fs::create_dir_all(&ff_dir).unwrap();
        fs::write(ff_dir.join("profiles.ini"), "[Profile0]\n").unwrap();

        let zen_dir = roaming.join("zen");
        fs::create_dir_all(&zen_dir).unwrap();
        fs::write(zen_dir.join("profiles.ini"), "[Profile0]\n").unwrap();

        let brave_dir = join_rel(&local, &["BraveSoftware", "Brave-Browser", "User Data"]);
        fs::create_dir_all(brave_dir.join("Default")).unwrap();

        let brave_origin = join_rel(&local, &["BraveSoftware", "Brave-Origin", "User Data"]);
        fs::create_dir_all(brave_origin.join("Default")).unwrap();

        let chrome_dir = join_rel(&local, &["Google", "Chrome", "User Data"]);
        fs::create_dir_all(chrome_dir.join("Default")).unwrap();

        let opera_gx = join_rel(&roaming, &["Opera Software", "Opera GX Stable"]);
        fs::create_dir_all(opera_gx.join("Network")).unwrap();
        fs::write(opera_gx.join("Network").join("Cookies"), "").unwrap();

        let detected = detect_browsers_windows(&roaming, &local);
        let labels: Vec<&str> = detected.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Firefox",
                "Zen Browser",
                "Brave",
                "Brave Origin",
                "Google Chrome",
                "Opera GX",
            ]
        );
        assert_eq!(detected[0].spec, "firefox");
        assert_eq!(detected[1].spec, format!("firefox:{}", zen_dir.display()));
        assert_eq!(detected[2].spec, "brave");
        assert_eq!(
            detected[3].spec,
            format!("brave:{}", brave_origin.join("Default").display())
        );
        assert_eq!(detected[4].spec, "chrome");
        assert_eq!(detected[5].spec, format!("opera:{}", opera_gx.display()));
        assert_eq!(
            CookieSource::from_browser_spec(&detected[1].spec).display_label(),
            "Zen Browser"
        );
        assert_eq!(
            CookieSource::from_browser_spec(&detected[5].spec).display_label(),
            "Opera GX"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
