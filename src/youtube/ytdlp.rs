use std::collections::{BTreeSet, HashSet};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};

use crate::cookies::{
    CookieSource, is_auth_required_error, is_cookie_read_error, summarize_auth_error,
    summarize_cookie_read_error,
};
use crate::models::{
    FormatOption, Video, format_age_from_ts, format_duration_secs, format_views, is_valid_video_id,
    parse_yyyymmdd_to_ts, sanitize_text,
};

use super::url::{normalize_channel_url, normalize_thumb_url};

const YTDLP_SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
const YTDLP_METADATA_TIMEOUT: Duration = Duration::from_secs(25);
const YTDLP_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_YTDLP_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_YTDLP_STDERR_BYTES: usize = 512 * 1024;

#[cfg(windows)]
struct WinJobObject(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
// SAFETY: Win32 Job Object HANDLEs are kernel-managed and safe to transfer across threads.
unsafe impl Send for WinJobObject {}

#[cfg(windows)]
impl WinJobObject {
    fn assign_child(child: &Child) -> Option<Self> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        let proc_handle = child.raw_handle()?;
        // SAFETY: Creates an anonymous job object with default security attributes.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` matches `JobObjectExtendedLimitInformation` and byte size is exact.
        let configured = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            // SAFETY: `job` is a valid owned handle not yet exposed elsewhere.
            unsafe {
                let _ = CloseHandle(job);
            }
            return None;
        }

        // SAFETY: `job` is valid and `proc_handle` is our live child process handle.
        if unsafe { AssignProcessToJobObject(job, proc_handle) } == 0 {
            // SAFETY: `job` is a valid owned handle not yet exposed elsewhere.
            unsafe {
                let _ = CloseHandle(job);
            }
            return None;
        }

        Some(Self(job))
    }

    fn terminate(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: `self.0` is an active Job Object handle owned by `Self`.
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for WinJobObject {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        // SAFETY: `self.0` is uniquely owned by `Self` and closed exactly once on drop.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// RAII wrapper around a `tokio::process::Child` isolated in its own process group (Unix)
/// or Win32 Job Object with `KILL_ON_JOB_CLOSE` (Windows).
/// If the owning async task is aborted or dropped before the child is reaped, `Drop` terminates
/// the entire process tree so helper subprocesses (`deno`/`node`/`ffmpeg`/PyInstaller children)
/// can never be left behind as orphans.
pub(super) struct ProcessGroupChild {
    child: Child,
    #[cfg(windows)]
    job: Option<WinJobObject>,
}

impl ProcessGroupChild {
    pub(super) fn new(child: Child) -> Self {
        #[cfg(windows)]
        let job = WinJobObject::assign_child(&child);
        Self {
            child,
            #[cfg(windows)]
            job,
        }
    }

    pub(super) fn inner_mut(&mut self) -> &mut Child {
        &mut self.child
    }

    pub(super) async fn terminate(&mut self) {
        #[cfg(unix)]
        {
            let pgid = self
                .child
                .id()
                .and_then(|pid| libc::pid_t::try_from(pid).ok());
            if let Some(pgid) = pgid
                && pgid > 0
            {
                // SAFETY: `child` was spawned with `process_group(0)` and has not been reaped.
                unsafe {
                    libc::kill(-pgid, libc::SIGTERM);
                }
            }
            let exited = tokio::time::timeout(Duration::from_millis(500), self.child.wait()).await;
            if exited.is_err() {
                if let Some(pgid) = pgid
                    && pgid > 0
                {
                    unsafe {
                        libc::kill(-pgid, libc::SIGKILL);
                    }
                }
                let _ = self.child.kill().await;
                let _ = tokio::time::timeout(Duration::from_secs(1), self.child.wait()).await;
            }
        }
        #[cfg(windows)]
        {
            if let Some(ref job) = self.job {
                job.terminate();
            }
            let _ = self.child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(1), self.child.wait()).await;
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = self.child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(1), self.child.wait()).await;
        }
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupChild {
    fn drop(&mut self) {
        if let Some(pid) = self.child.id()
            && let Ok(pgid) = libc::pid_t::try_from(pid)
            && pgid > 0
        {
            // SAFETY: `child` was spawned with `process_group(0)` and has not been reaped yet
            // (`id()` returns `Some`), so `pgid == pid` is still owned by this child's process
            // group and cannot have been recycled by the OS.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessGroupChild {
    fn drop(&mut self) {
        if self.child.id().is_some()
            && let Some(ref job) = self.job
        {
            job.terminate();
        }
    }
}

enum PipeRunError {
    Wait(std::io::Error),
    StdoutTooLarge,
}

async fn read_stdout_bounded<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    max_bytes: usize,
) -> Result<Vec<u8>, PipeRunError> {
    let Some(out) = pipe else {
        return Ok(Vec::new());
    };
    let mut buf = Vec::new();
    let mut limited = out.take((max_bytes as u64).saturating_add(1));
    let _ = limited.read_to_end(&mut buf).await;
    if buf.len() > max_bytes {
        return Err(PipeRunError::StdoutTooLarge);
    }
    Ok(buf)
}

async fn read_stderr_bounded<R: AsyncRead + Unpin>(pipe: Option<R>, max_bytes: usize) -> Vec<u8> {
    let Some(mut err) = pipe else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    {
        let mut limited = (&mut err).take(max_bytes as u64);
        let _ = limited.read_to_end(&mut buf).await;
    }
    // Drain any excess stderr without allocating so the child never stalls on a full pipe buffer.
    if buf.len() >= max_bytes {
        let _ = tokio::io::copy(&mut err, &mut tokio::io::sink()).await;
    }
    buf
}

/// Spawn a metadata `yt-dlp` command in its own process group (on Unix) and enforce a hard
/// wall-clock timeout and strict stdout/stderr memory bounds so stalled JS challenges or
/// abnormal responses can never hang the TUI or exhaust RAM.
pub(super) async fn run_ytdlp_output_with_timeout(
    cmd: Command,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    run_ytdlp_output_with_limits(cmd, timeout, MAX_YTDLP_STDOUT_BYTES, MAX_YTDLP_STDERR_BYTES).await
}

pub(super) async fn run_ytdlp_output_with_limits(
    mut cmd: Command,
    timeout: Duration,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
) -> Result<std::process::Output, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

    let mut child = ProcessGroupChild::new(
        cmd.spawn()
            .map_err(|e| format!("Failed to run yt-dlp: {e}"))?,
    );

    let stdout_pipe = child.inner_mut().stdout.take();
    let stderr_pipe = child.inner_mut().stderr.take();

    let wait_and_read = async {
        let wait_fut = async { child.inner_mut().wait().await.map_err(PipeRunError::Wait) };
        let stdout_fut = read_stdout_bounded(stdout_pipe, max_stdout_bytes);
        let stderr_fut = async {
            Ok::<Vec<u8>, PipeRunError>(read_stderr_bounded(stderr_pipe, max_stderr_bytes).await)
        };
        tokio::try_join!(wait_fut, stdout_fut, stderr_fut)
    };

    match tokio::time::timeout(timeout, wait_and_read).await {
        Ok(Ok((status, stdout, stderr))) => Ok(std::process::Output {
            status,
            stdout,
            stderr,
        }),
        Ok(Err(PipeRunError::StdoutTooLarge)) => {
            child.terminate().await;
            Err("yt-dlp output exceeded size limit.".into())
        }
        Ok(Err(PipeRunError::Wait(e))) => {
            child.terminate().await;
            Err(format!("Failed to wait for yt-dlp: {e}"))
        }
        Err(_) => {
            child.terminate().await;
            Err(format!("yt-dlp timed out after {}s.", timeout.as_secs()))
        }
    }
}

pub(super) async fn fetch_single_video_ytdlp(
    video_id: &str,
    ytdlp_js_args: &[String],
    cookie_source: Option<&CookieSource>,
) -> Result<Video, String> {
    let url = format!("https://www.youtube.com/watch?v={video_id}");
    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "--no-playlist",
        "--skip-download",
        "--dump-single-json",
        "--socket-timeout",
        "15",
        "--retries",
        "2",
    ]);
    if cookie_source.is_none() {
        cmd.arg("--no-warnings");
    }
    cmd.args(ytdlp_js_args);
    if let Some(src) = cookie_source {
        cmd.args(src.ytdlp_args());
    }
    cmd.arg("--").arg(&url);

    let output = run_ytdlp_output_with_timeout(cmd, YTDLP_METADATA_TIMEOUT).await?;

    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_auth_required_error(&stderr) {
            return Err(stderr.into_owned());
        }
        let first_err = stderr
            .lines()
            .find(|l| l.trim_start().starts_with("ERROR:"))
            .map(sanitize_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Failed to load video metadata.".into());
        return Err(first_err);
    }

    let root: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Failed to parse yt-dlp JSON: {e}"))?;
    parse_ytdlp_video_entry(&root, 0).ok_or_else(|| "Failed to extract video metadata.".to_string())
}

/// Fetch a YouTube playlist or channel via `yt-dlp --flat-playlist` (capped to 100 entries for responsiveness).
pub async fn fetch_playlist_or_channel_ytdlp(
    url: &str,
    ytdlp_js_args: &[String],
    cookie_source: Option<&CookieSource>,
) -> Result<(Option<String>, Vec<Video>), String> {
    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "--flat-playlist",
        "--skip-download",
        "--dump-single-json",
        "--playlist-end",
        "100",
        "--socket-timeout",
        "15",
        "--retries",
        "2",
        "--no-warnings",
        "--quiet",
        "--extractor-args",
        "youtubetab:approximate_date",
    ])
    .args(ytdlp_js_args);
    if let Some(src) = cookie_source {
        cmd.args(src.ytdlp_args());
    }
    cmd.arg("--").arg(url);

    let output = run_ytdlp_output_with_timeout(cmd, YTDLP_SEARCH_TIMEOUT).await?;

    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_err = stderr
            .lines()
            .find(|l| l.trim_start().starts_with("ERROR:"))
            .map(sanitize_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                "Failed to load playlist/channel. Check the URL and your connection.".into()
            });
        return Err(first_err);
    }

    let root: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Failed to parse yt-dlp JSON: {e}"))?;

    let title = root
        .get("title")
        .and_then(Value::as_str)
        .map(sanitize_text)
        .filter(|s| !s.is_empty());

    let mut videos = Vec::new();
    let mut seen = HashSet::new();
    if let Some(entries) = root.get("entries").and_then(Value::as_array) {
        collect_ytdlp_entries(entries, &mut seen, &mut videos, 0);
    }

    Ok((title, videos))
}

fn collect_ytdlp_entries(
    entries: &[Value],
    seen: &mut HashSet<String>,
    videos: &mut Vec<Video>,
    depth: usize,
) {
    for entry in entries {
        if let Some(video) = parse_ytdlp_video_entry(entry, videos.len()) {
            if seen.insert(video.id.clone()) {
                videos.push(video);
            }
        } else if depth < 1
            && let Some(nested) = entry.get("entries").and_then(Value::as_array)
        {
            collect_ytdlp_entries(nested, seen, videos, depth + 1);
        }
    }
}

pub(super) fn parse_ytdlp_video_entry(entry: &Value, rank: usize) -> Option<Video> {
    let id = entry.get("id").and_then(Value::as_str)?;
    if !is_valid_video_id(id) {
        return None;
    }
    let raw_title = entry.get("title").and_then(Value::as_str)?;
    let title = sanitize_text(raw_title);
    if title.is_empty() || title == "[Private video]" || title == "[Deleted video]" {
        return None;
    }

    let raw_channel = entry
        .get("uploader")
        .and_then(Value::as_str)
        .or_else(|| entry.get("channel").and_then(Value::as_str))
        .unwrap_or("Unknown");
    let channel = {
        let s = sanitize_text(raw_channel);
        if s.is_empty() {
            "Unknown".to_string()
        } else {
            s
        }
    };

    let is_live = entry
        .get("live_status")
        .and_then(Value::as_str)
        .map(|s| s == "is_live")
        .unwrap_or(false);

    let duration = if let Some(ds) = entry.get("duration_string").and_then(Value::as_str) {
        sanitize_text(ds)
    } else if let Some(d) = entry.get("duration").and_then(Value::as_f64) {
        format_duration_secs(d)
    } else if is_live {
        "LIVE".to_string()
    } else {
        "N/A".to_string()
    };

    let view_count = entry.get("view_count").and_then(Value::as_u64);
    let views_display = format_views(view_count);

    let upload_ts = entry
        .get("timestamp")
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite() && *t > 0.0)
        .map(|t| t.floor() as i64)
        .or_else(|| {
            entry
                .get("release_timestamp")
                .and_then(Value::as_f64)
                .filter(|t| t.is_finite() && *t > 0.0)
                .map(|t| t.floor() as i64)
        })
        .or_else(|| {
            entry
                .get("upload_date")
                .and_then(Value::as_str)
                .and_then(parse_yyyymmdd_to_ts)
        });

    let age_display = if is_live && upload_ts.is_none() {
        "Live now".to_string()
    } else {
        format_age_from_ts(upload_ts)
    };

    let thumb_url = entry
        .get("thumbnails")
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .or_else(|| entry.get("thumbnail").and_then(Value::as_str))
        .map(normalize_thumb_url);

    let channel_url = entry
        .get("channel_url")
        .and_then(Value::as_str)
        .and_then(normalize_channel_url)
        .or_else(|| {
            entry
                .get("uploader_url")
                .and_then(Value::as_str)
                .and_then(normalize_channel_url)
        })
        .or_else(|| {
            entry
                .get("channel_id")
                .and_then(Value::as_str)
                .filter(|cid| cid.starts_with("UC"))
                .and_then(|cid| normalize_channel_url(&format!("/channel/{cid}")))
        });

    Some(Video {
        id: id.to_string(),
        title,
        channel,
        channel_url,
        duration,
        is_live,
        view_count,
        views_display,
        age_display,
        upload_ts,
        thumb_url,
        url: format!("https://www.youtube.com/watch?v={id}"),
        relevance_rank: rank,
    })
}

/// Automatic fallback search using `yt-dlp` (parsed natively in Rust without `jq`/`date`/`awk`).
pub async fn search_ytdlp(query: &str, ytdlp_js_args: &[String]) -> Result<Vec<Video>, String> {
    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "--flat-playlist",
        "--skip-download",
        "--dump-single-json",
        "--socket-timeout",
        "15",
        "--retries",
        "2",
        "--no-warnings",
        "--quiet",
        "--extractor-args",
        "youtubetab:approximate_date",
    ])
    .args(ytdlp_js_args)
    .arg("--")
    .arg(format!("ytsearch50:{query}"));

    let output = run_ytdlp_output_with_timeout(cmd, YTDLP_SEARCH_TIMEOUT).await?;

    if !output.status.success() || output.stdout.is_empty() {
        return Err("Failed to fetch data. Check your internet connection and try again.".into());
    }

    let root: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Failed to parse yt-dlp JSON: {e}"))?;

    let Some(entries) = root.get("entries").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut videos = Vec::with_capacity(entries.len());
    let mut seen = HashSet::new();
    collect_ytdlp_entries(entries, &mut seen, &mut videos, 0);

    Ok(videos)
}

#[derive(Debug, Clone)]
pub enum FormatFetchResult {
    Ok(Vec<FormatOption>),
    AuthRequired { reason: String },
    CookieReadFailed { reason: String },
    Failed { reason: String },
}

/// Fetch available non-AV1 video resolutions via `yt-dlp -F` for broad hardware-decode compatibility.
pub async fn fetch_formats(
    url: &str,
    ytdlp_js_args: &[String],
    cookie_source: Option<&CookieSource>,
) -> FormatFetchResult {
    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--no-playlist", "-F", "--socket-timeout", "15"]);
    // Keep yt-dlp stderr warnings when reading cookies so Linux v11 keyring failures are surfaced cleanly
    if cookie_source.is_none() {
        cmd.arg("--no-warnings");
    }
    cmd.args(ytdlp_js_args);
    if let Some(src) = cookie_source {
        cmd.args(src.ytdlp_args());
    }
    cmd.arg("--").arg(url);

    let output = match run_ytdlp_output_with_timeout(cmd, YTDLP_METADATA_TIMEOUT).await {
        Ok(o) => o,
        Err(reason) => {
            return FormatFetchResult::Failed { reason };
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if let Some(src) = cookie_source
            && is_cookie_read_error(&stderr)
        {
            return FormatFetchResult::CookieReadFailed {
                reason: summarize_cookie_read_error(&stderr, &src.display_label()),
            };
        }
        if is_auth_required_error(&stderr) {
            return FormatFetchResult::AuthRequired {
                reason: summarize_auth_error(&stderr),
            };
        }
        let first_err = stderr
            .lines()
            .find(|l| l.trim_start().starts_with("ERROR:"))
            .map(sanitize_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Could not fetch resolutions; falling back to Best (auto).".into());
        return FormatFetchResult::Failed { reason: first_err };
    }

    let mut options = vec![FormatOption::best_auto()];
    let stdout = String::from_utf8_lossy(&output.stdout);
    let heights = parse_ytdlp_format_heights(&stdout);
    for h in heights.into_iter().rev() {
        options.push(FormatOption::for_height(h));
    }
    FormatFetchResult::Ok(options)
}

/// Probe whether a failed direct playback (e.g. `mpv --no-video` exit code 2) was caused by
/// YouTube age-restriction / sign-in requirement.
pub async fn probe_auth_required(url: &str, ytdlp_js_args: &[String]) -> Option<String> {
    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "--no-playlist",
        "--simulate",
        "--skip-download",
        "--no-warnings",
        "--socket-timeout",
        "10",
    ])
    .args(ytdlp_js_args)
    .arg("--")
    .arg(url);

    let output = run_ytdlp_output_with_timeout(cmd, YTDLP_PROBE_TIMEOUT)
        .await
        .ok()?;
    if output.status.success() {
        return None;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if is_auth_required_error(&stderr) {
        Some(summarize_auth_error(&stderr))
    } else {
        None
    }
}

pub fn parse_ytdlp_format_heights(output: &str) -> BTreeSet<u32> {
    let mut heights = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty()
            || trimmed.starts_with('[')
            || trimmed.starts_with("Available")
            || trimmed.starts_with("format")
            || trimmed.starts_with('-')
        {
            continue;
        }
        if !trimmed.as_bytes()[0].is_ascii_digit() {
            continue;
        }
        if trimmed.contains("audio only")
            || trimmed.contains("storyboard")
            || trimmed.contains("images")
        {
            continue;
        }

        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 2 {
            continue;
        }

        // Skip av01 codec for broad hardware-decode compatibility
        let mut is_av01 = false;
        for &tok in &tokens[1..] {
            if tok.starts_with("av01") {
                is_av01 = true;
                break;
            }
            if tok.starts_with("avc")
                || tok.starts_with("vp9")
                || tok.starts_with("vp09")
                || tok.starts_with("h264")
                || tok.starts_with("h265")
                || tok.starts_with("hevc")
            {
                break;
            }
        }
        if is_av01 {
            continue;
        }

        // First look for WxH (e.g. 1920x1080 or portrait Shorts 1080x1920).
        // Use the short edge `min(w, h)` so vertical 1080x1920 Shorts map to 1080p, not 1920p.
        let mut h_found: Option<u32> = None;
        for &tok in &tokens[1..] {
            if let Some((w_str, h_str)) = tok.split_once('x')
                && !w_str.is_empty()
                && !h_str.is_empty()
                && w_str.bytes().all(|b| b.is_ascii_digit())
                && h_str.bytes().all(|b| b.is_ascii_digit())
                && let Ok(w) = w_str.parse::<u32>()
                && let Ok(h) = h_str.parse::<u32>()
                && w > 0
                && h > 0
            {
                h_found = Some(w.min(h));
                break;
            }
        }

        // Fallback: look for NNNp (e.g. 1080p) >= 144
        if h_found.is_none() {
            for &tok in &tokens[1..] {
                if let Some(num) = tok.strip_suffix('p')
                    && !num.is_empty()
                    && num.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(h) = num.parse::<u32>()
                    && h >= 144
                {
                    h_found = Some(h);
                    break;
                }
            }
        }

        if let Some(h) = h_found {
            heights.insert(h);
        }
    }

    heights
}
