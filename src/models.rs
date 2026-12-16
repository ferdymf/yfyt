use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_url: Option<String>,
    pub duration: String,
    pub is_live: bool,
    pub view_count: Option<u64>,
    pub views_display: String,
    pub age_display: String,
    /// Approximate upload unix timestamp (higher = newer). `None` if unknown.
    pub upload_ts: Option<i64>,
    pub thumb_url: Option<String>,
    pub url: String,
    /// Original search rank (0-based) for stable tie-breaking & Relevance sort.
    pub relevance_rank: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Newest,
    Relevance,
    Views,
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            SortMode::Newest => SortMode::Relevance,
            SortMode::Relevance => SortMode::Views,
            SortMode::Views => SortMode::Newest,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortMode::Newest => "Newest",
            SortMode::Relevance => "Relevance",
            SortMode::Views => "Views",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "newest" | "date" => Ok(SortMode::Newest),
            "relevance" => Ok(SortMode::Relevance),
            "views" => Ok(SortMode::Views),
            other => Err(format!(
                "Invalid sort mode \"{other}\" (expected: newest, relevance, views)"
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FormatOption {
    pub label: String,
    pub ytdl_format: String,
    pub audio_only: bool,
}

pub const BEST_AUTO_FORMAT: &str = "bestvideo[vcodec!*=av01]+bestaudio/best[vcodec!*=av01]/best";

impl FormatOption {
    pub fn best_auto() -> Self {
        Self {
            label: "Best (auto)".to_string(),
            ytdl_format: BEST_AUTO_FORMAT.to_string(),
            audio_only: false,
        }
    }

    pub fn audio_only() -> Self {
        Self {
            label: "♪ Audio only (bestaudio)".to_string(),
            ytdl_format: "bestaudio".to_string(),
            audio_only: true,
        }
    }

    pub fn for_height(h: u32) -> Self {
        let tier = if h >= 2160 {
            "4K Ultra HD"
        } else if h >= 1440 {
            "2K QHD"
        } else if h >= 1080 {
            "Full HD"
        } else if h >= 720 {
            "HD"
        } else if h >= 480 {
            "SD"
        } else {
            "Low"
        };
        Self {
            label: format!("{h}p  · {tier}"),
            ytdl_format: format!(
                "bestvideo[height<={h}][aspect_ratio>=1][vcodec!*=av01]+bestaudio/bestvideo[width<={h}][aspect_ratio<1][vcodec!*=av01]+bestaudio/bestvideo[height<={h}][vcodec!*=av01]+bestaudio/best[height<={h}][vcodec!*=av01]/best[height<={h}]/best"
            ),
            audio_only: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStreamPhase {
    Video,
    Audio,
}

impl DownloadStreamPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
        }
    }
}

#[derive(Debug, Clone)]
pub enum DownloadStage {
    Queued,
    Starting,
    Downloading {
        percent: Option<f64>,
        downloaded: Option<String>,
        speed: String,
        eta: String,
        phase: Option<DownloadStreamPhase>,
    },
    PostProcessing,
}

/// Strip ALL ASCII/C1 control characters (`\x00-\x1f`, `\x7f-\u{9f}`) and invisible BiDi /
/// zero-width format characters (ZWSP, LRM/RLM, BiDi overrides/isolates, BOM, soft hyphen)
/// to prevent terminal injection, cursor desync, and broken layout rows.
pub fn sanitize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let code = ch as u32;
        if code <= 0x1F || (0x7F..=0x9F).contains(&code) {
            out.push(' ');
        } else if matches!(
            code,
            0x00AD         // Soft Hyphen
            | 0x034F       // Combining Grapheme Joiner
            | 0x061C       // Arabic Letter Mark
            | 0x115F..=0x1160 // Hangul Choseong/Jungseong Filler
            | 0x17B4..=0x17B5 // Khmer Vowel Inherent Aq/Aa
            | 0x180E       // Mongolian Vowel Separator
            | 0x200B       // Zero-Width Space
            | 0x200E..=0x200F // Left-to-Right / Right-to-Left Mark
            | 0x202A..=0x202E // BiDi Embedding / Override
            | 0x2060..=0x206F // Word Joiner, Invisible Operators, BiDi Isolates
            | 0xFEFF       // BOM / Zero-Width No-Break Space
            | 0xFFF9..=0xFFFB // Interlinear Annotation Controls
        ) {
            // Drop invisible format/BiDi chars silently so terminal cell tracking stays exact
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

pub fn is_valid_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_safe_cache_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Atomically write `bytes` to `path` via an exclusive (`create_new`, `0600` on Unix) temporary
/// sibling file + `fsync` + `rename`, cleaning up the temporary file on any intermediate error.
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_private_atomic_inner(path, bytes, true)
}

/// Atomically write `bytes` to `path` via an exclusive (`create_new`, `0600` on Unix) temporary
/// sibling file + `rename` without a synchronous `fsync` barrier. Ideal for frequent interactive
/// state updates (search/watch history) so key-repeat edits never stall when concurrent downloads
/// saturate disk I/O.
pub fn write_private_atomic_fast(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_private_atomic_inner(path, bytes, false)
}

fn write_private_atomic_inner(path: &Path, bytes: &[u8], sync: bool) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());

    let (mut file, tmp_path) = {
        let mut opened = None;
        let mut last_err = None;
        for _ in 0..16 {
            let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let mut raw = path.as_os_str().to_os_string();
            raw.push(format!(".{pid}.{seq}.{nanos}.tmp"));
            let candidate = PathBuf::from(raw);
            match open_exclusive_private_file(&candidate) {
                Ok(f) => {
                    opened = Some((f, candidate));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_err = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        match opened {
            Some(pair) => pair,
            None => {
                return Err(last_err.unwrap_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "Failed to create unique temporary state file",
                    )
                }));
            }
        }
    };

    let write_res = if sync {
        file.write_all(bytes).and_then(|()| file.sync_all())
    } else {
        file.write_all(bytes)
    };
    if let Err(err) = write_res {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);

    rename_atomic_replace(&tmp_path, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp_path);
    })
}

/// Rename `from` onto `to`, replacing an existing destination atomically.
/// On Windows, briefly retries transient sharing/access errors (e.g. antivirus/indexer scans).
pub(crate) fn rename_atomic_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
    #[cfg(windows)]
    {
        const BACKOFF_MS: [u64; 4] = [5, 10, 20, 40];
        let mut attempt = 0;
        loop {
            match fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(err)
                    if attempt < BACKOFF_MS.len()
                        && (err.kind() == std::io::ErrorKind::PermissionDenied
                            || matches!(err.raw_os_error(), Some(5 | 32))) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(BACKOFF_MS[attempt]));
                    attempt += 1;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

#[cfg(unix)]
fn open_exclusive_private_file(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_exclusive_private_file(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Format view counts compactly without printing `1000.0K` / `1000.0M`.
pub fn format_views(count: Option<u64>) -> String {
    let Some(n) = count else {
        return "N/A".to_string();
    };
    if n >= 999_950_000 {
        let t = (n + 50_000_000) / 100_000_000;
        format!("{}.{}B", t / 10, t % 10)
    } else if n >= 999_950 {
        let t = (n + 50_000) / 100_000;
        format!("{}.{}M", t / 10, t % 10)
    } else if n >= 1_000 {
        let t = (n + 50) / 100;
        format!("{}.{}K", t / 10, t % 10)
    } else {
        n.to_string()
    }
}

/// Parse YouTube view strings like `"2,727,698 views"`, `"1.4M views"`, `"12K watching"`, `"No views"`.
pub fn parse_views_text(raw: &str) -> Option<u64> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("no views") {
        return Some(0);
    }
    if lower.contains("premiere") || lower.contains("scheduled") || lower.contains("waiting") {
        return None;
    }

    // Grab the first token containing digits
    let num_token = lower
        .split_whitespace()
        .find(|tok| tok.chars().any(|c| c.is_ascii_digit()))?;

    let cleaned = num_token.replace(',', "");
    let last = cleaned.chars().last()?;
    let (digits, mult) = match last {
        'k' => (&cleaned[..cleaned.len() - 1], Some(1_000.0_f64)),
        'm' => (&cleaned[..cleaned.len() - 1], Some(1_000_000.0_f64)),
        'b' => (&cleaned[..cleaned.len() - 1], Some(1_000_000_000.0_f64)),
        _ => (cleaned.as_str(), None),
    };

    match mult {
        None => digits.parse::<u64>().ok(),
        Some(m) => digits
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| (v * m).round() as u64),
    }
}

/// Returns `true` when `raw` looks specifically like a YouTube view/viewer counter
/// (e.g. `"2,727,698 views"`, `"1.4M views"`, `"42K watching"`, `"No views"`), rejecting
/// channel names that merely contain `"view"` or `"watching"` (e.g. `"The View"`, `"123 Review"`).
pub fn is_view_count_text(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "no views" {
        return true;
    }
    if parse_views_text(raw).is_none() {
        return false;
    }
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    tokens.windows(2).any(|w| {
        let count_tok = w[0];
        let unit_tok = w[1].trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        count_tok.bytes().next().is_some_and(|b| b.is_ascii_digit())
            && matches!(unit_tok, "view" | "views" | "watching")
    })
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Format relative age from a Unix timestamp.
pub fn format_age_from_ts(upload_ts: Option<i64>) -> String {
    let Some(ts) = upload_ts else {
        return "N/A".to_string();
    };
    let diff = now_unix_secs().saturating_sub(ts).max(0);
    if diff < 86_400 {
        "Today".to_string()
    } else if diff < 172_800 {
        "Yesterday".to_string()
    } else if diff < 604_800 {
        format!("{} days ago", diff / 86_400)
    } else if diff < 1_209_600 {
        "1 week ago".to_string()
    } else if diff < 2_592_000 {
        format!("{} weeks ago", diff / 604_800)
    } else if diff < 5_184_000 {
        "1 month ago".to_string()
    } else if diff < 31_536_000 {
        format!("{} months ago", diff / 2_592_000)
    } else if diff < 63_072_000 {
        "1 year ago".to_string()
    } else {
        format!("{} years ago", diff / 31_536_000)
    }
}

/// Parse YouTube `publishedTimeText` (e.g. `"Streamed 5 hours ago"`, `"3 days ago"`, `"2 years ago"`)
/// into an approximate Unix timestamp anchored to the current wall clock.
#[cfg(test)]
pub fn parse_published_text_to_ts(raw: &str) -> Option<i64> {
    parse_published_text_to_ts_at(raw, now_unix_secs())
}

/// Parse YouTube `publishedTimeText` anchored to a fixed `anchor_ts` (e.g. captured once when a
/// search/browse session begins) so multi-page results sharing the same relative bucket tie-break
/// deterministically by `relevance_rank` under `Sort: Newest`.
pub fn parse_published_text_to_ts_at(raw: &str, anchor_ts: i64) -> Option<i64> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }

    if lower == "just now" || lower.ends_with(" just now") {
        return Some(anchor_ts);
    }
    if lower == "yesterday" || lower.ends_with(" yesterday") {
        return Some(anchor_ts.saturating_sub(86_400));
    }

    let tokens: Vec<&str> = lower.split_whitespace().collect();
    if tokens
        .last()
        .is_some_and(|t| t.trim_end_matches('.') == "ago")
        && tokens.iter().any(|t| matches!(*t, "moment" | "moments"))
    {
        return Some(anchor_ts);
    }

    // Require `<non-negative integer> <unit> ago` so channel names like "5 Minute Crafts"
    // or "24 Hours News" are never misclassified as publish dates.
    for window in tokens.windows(3) {
        if window[2].trim_end_matches('.') != "ago" {
            continue;
        }
        if let Ok(n_u64) = window[0].parse::<u64>()
            && let Ok(n) = i64::try_from(n_u64)
        {
            let secs = match window[1] {
                "second" | "seconds" => n,
                "minute" | "minutes" => n.saturating_mul(60),
                "hour" | "hours" => n.saturating_mul(3_600),
                "day" | "days" => n.saturating_mul(86_400),
                "week" | "weeks" => n.saturating_mul(604_800),
                "month" | "months" => n.saturating_mul(2_592_000),
                "year" | "years" => n.saturating_mul(31_536_000),
                _ => continue,
            };
            return Some(anchor_ts.saturating_sub(secs));
        }
    }
    None
}

/// Convert YYYYMMDD (e.g. "20241125") to approximate unix timestamp without spawning `date`.
pub fn parse_yyyymmdd_to_ts(s: &str) -> Option<i64> {
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: i64 = s[4..6].parse().ok()?;
    let d: i64 = s[6..8].parse().ok()?;
    civil_ymd_to_ts(y, m, d)
}

/// Parse ISO-8601 date prefix `YYYY-MM-DD...` (e.g. `"2021-10-12T08:24:43-07:00"`) into Unix timestamp.
pub fn parse_iso_date_to_ts(s: &str) -> Option<i64> {
    let prefix = s.trim().get(0..10)?;
    if !prefix.is_ascii() {
        return None;
    }
    let bytes = prefix.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y: i64 = prefix[0..4].parse().ok()?;
    let m: i64 = prefix[5..7].parse().ok()?;
    let d: i64 = prefix[8..10].parse().ok()?;
    civil_ymd_to_ts(y, m, d)
}

fn civil_ymd_to_ts(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Howard Hinnant's civil-to-days algorithm (exact Gregorian calendar)
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_epoch = era * 146_097 + doe - 719_468;
    Some(days_since_epoch * 86_400)
}

/// Parse formatted duration text (`"1:23:45"` or `"12:34"`) into total seconds.
pub fn parse_duration_str_to_secs(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("live") {
        return None;
    }
    let mut parts = trimmed.split(':');
    let a: u64 = parts.next()?.parse().ok()?;
    let b: u64 = parts.next()?.parse().ok()?;
    match (parts.next(), parts.next()) {
        (None, None) if b < 60 => Some((a * 60 + b) as f64),
        (Some(c_str), None) => {
            let c: u64 = c_str.parse().ok()?;
            if b < 60 && c < 60 {
                Some((a * 3600 + b * 60 + c) as f64)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Format compact relative elapsed time since a Unix timestamp (e.g. `"Just now"`, `"12m ago"`, `"3h ago"`).
pub fn format_relative_time(ts: i64) -> String {
    let diff = now_unix_secs().saturating_sub(ts).max(0);
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3_600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3_600)
    } else if diff < 172_800 {
        "Yesterday".to_string()
    } else if diff < 604_800 {
        format!("{}d ago", diff / 86_400)
    } else if diff < 2_592_000 {
        format!("{}w ago", diff / 604_800)
    } else if diff < 31_536_000 {
        format!("{}mo ago", diff / 2_592_000)
    } else {
        format!("{}y ago", diff / 31_536_000)
    }
}

pub fn format_duration_secs(secs_f: f64) -> String {
    if !secs_f.is_finite() || secs_f <= 0.0 {
        return "N/A".to_string();
    }
    let total = secs_f.floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Render the signature minimalist braille progress bar: `(filled, empty)`.
pub fn render_braille_bar(pct: f64, width: usize) -> (String, String) {
    const FRAC: [char; 7] = ['⡀', '⡄', '⡆', '⡇', '⣇', '⣧', '⣷'];
    let clamped = if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let total_units = (clamped / 100.0) * (width as f64);
    let mut full_blocks = (total_units.floor() as usize).min(width);
    let remainder = total_units - (full_blocks as f64);
    let frac_idx = ((remainder * 8.0).floor() as usize).min(7);

    let mut filled = String::with_capacity(width * 3);
    for _ in 0..full_blocks {
        filled.push('⣿');
    }
    if frac_idx > 0 && full_blocks < width {
        filled.push(FRAC[frac_idx - 1]);
        full_blocks += 1;
    }

    let empty_count = width.saturating_sub(full_blocks);
    let mut empty = String::with_capacity(empty_count * 3);
    for _ in 0..empty_count {
        empty.push('⣀');
    }
    (filled, empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_views_thresholds() {
        assert_eq!(format_views(None), "N/A");
        assert_eq!(format_views(Some(0)), "0");
        assert_eq!(format_views(Some(999)), "999");
        assert_eq!(format_views(Some(1_000)), "1.0K");
        assert_eq!(format_views(Some(999_949)), "999.9K");
        assert_eq!(format_views(Some(999_950)), "1.0M");
        assert_eq!(format_views(Some(2_727_698)), "2.7M");
        assert_eq!(format_views(Some(999_950_000)), "1.0B");
    }

    #[test]
    fn test_parse_views_text() {
        assert_eq!(parse_views_text("2,727,698 views"), Some(2_727_698));
        assert_eq!(parse_views_text("1.5M views"), Some(1_500_000));
        assert_eq!(parse_views_text("42K watching"), Some(42_000));
        assert_eq!(parse_views_text("No views"), Some(0));
    }

    #[test]
    fn test_parse_yyyymmdd() {
        assert_eq!(parse_yyyymmdd_to_ts("19700101"), Some(0));
        assert_eq!(parse_yyyymmdd_to_ts("20240101"), Some(1_704_067_200));
    }

    #[test]
    fn test_sanitize_text() {
        assert_eq!(
            sanitize_text("Hello\x1b[31mWorld\nLine2"),
            "Hello [31mWorld Line2"
        );
        // Strips invisible zero-width & BiDi format controls while preserving valid emoji
        assert_eq!(
            sanitize_text("\u{FEFF}Test\u{200B}Title\u{202E}ABC\u{00AD} ❤️ 👨‍💻"),
            "TestTitleABC ❤️ 👨‍💻"
        );
    }

    #[test]
    fn test_braille_bar_and_numeric_edge_cases() {
        let (f, e) = render_braille_bar(50.0, 24);
        assert_eq!(f.chars().count() + e.chars().count(), 24);
        assert_eq!(f.chars().count(), 12);

        // Non-finite inputs must never panic or produce malformed width
        let (f_nan, e_nan) = render_braille_bar(f64::NAN, 16);
        assert_eq!(f_nan.chars().count(), 0);
        assert_eq!(e_nan.chars().count(), 16);

        let (f_inf, e_inf) = render_braille_bar(f64::INFINITY, 16);
        assert_eq!(f_inf.chars().count(), 0);
        assert_eq!(e_inf.chars().count(), 16);

        // Negative values must not parse into views or future timestamps
        assert_eq!(parse_views_text("-5K views"), None);
        assert_eq!(parse_published_text_to_ts("-5 days ago"), None);
        assert_eq!(format_age_from_ts(Some(now_unix_secs() + 3_600)), "Today");

        // ISO-8601 date & duration string parsing
        assert_eq!(
            parse_iso_date_to_ts("2024-01-01T08:24:43-07:00"),
            Some(1_704_067_200)
        );
        assert_eq!(parse_iso_date_to_ts("bad"), None);
        assert_eq!(parse_iso_date_to_ts("🦀-01-01-xx"), None);
        assert_eq!(parse_duration_str_to_secs("2:29"), Some(149.0));
        assert_eq!(parse_duration_str_to_secs("1:02:03"), Some(3723.0));
        assert_eq!(parse_duration_str_to_secs("LIVE"), None);
        assert_eq!(parse_duration_str_to_secs("12:99"), None);
        assert_eq!(format_relative_time(now_unix_secs()), "Just now");
        assert_eq!(format_relative_time(now_unix_secs() - 3_600), "1h ago");
    }

    #[test]
    fn test_write_private_atomic_and_metadata_edge_cases() {
        assert_eq!(parse_views_text("Premieres 12/25/25, 4:00 PM"), None);
        assert_eq!(parse_views_text("120 waiting"), None);
        assert_eq!(parse_views_text("Scheduled for tomorrow"), None);

        let now = now_unix_secs();
        let y_ts = parse_published_text_to_ts("Streamed yesterday").expect("yesterday timestamp");
        assert!((now - y_ts - 86_400).abs() <= 5);
        let m_ts = parse_published_text_to_ts("moments ago").expect("moments ago timestamp");
        assert!((now - m_ts).abs() <= 5);

        let dir = std::env::temp_dir().join(format!(
            "yfyt_atomic_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        let target = dir.join("state.txt");
        write_private_atomic(&target, b"first").unwrap();
        write_private_atomic(&target, b"second").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"second");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(entries.len(), 1, "no leftover .tmp files should remain");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_format_option_muxed_fallback_and_strict_metadata_parsers() {
        let opt720 = FormatOption::for_height(720);
        assert!(
            opt720
                .ytdl_format
                .contains("/best[height<=720][vcodec!*=av01]/best[height<=720]/best"),
            "for_height must cap muxed/livestream fallback before /best: {}",
            opt720.ytdl_format
        );
        assert!(
            FormatOption::best_auto()
                .ytdl_format
                .ends_with("/best[vcodec!*=av01]/best")
        );

        // Anchored relative date parsing gives identical timestamps across paginated requests
        let anchor = 1_750_000_000;
        assert_eq!(
            parse_published_text_to_ts_at("2 days ago", anchor),
            Some(anchor - 2 * 86_400)
        );
        assert_eq!(
            parse_published_text_to_ts_at("Streamed 5 hours ago", anchor),
            Some(anchor - 5 * 3_600)
        );
        assert_eq!(
            parse_published_text_to_ts_at("Just now", anchor),
            Some(anchor)
        );
        assert_eq!(
            parse_published_text_to_ts_at("Streamed yesterday", anchor),
            Some(anchor - 86_400)
        );
        // Channel names must NOT be misclassified as dates or view counts
        assert_eq!(
            parse_published_text_to_ts_at("5 Minute Crafts", anchor),
            None
        );
        assert_eq!(parse_published_text_to_ts_at("24 Hours News", anchor), None);
        assert_eq!(parse_published_text_to_ts_at("Moment", anchor), None);
        assert_eq!(
            parse_published_text_to_ts_at("Yesterday Band", anchor),
            None
        );

        assert!(is_view_count_text("2,727,698 views"));
        assert!(is_view_count_text("1 view"));
        assert!(is_view_count_text("42K watching"));
        assert!(is_view_count_text("No views"));
        assert!(!is_view_count_text("The View"));
        assert!(!is_view_count_text("123 Review"));
        assert!(!is_view_count_text("Overview"));
        assert!(!is_view_count_text("Street View 360"));
    }
}
