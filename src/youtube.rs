use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::cookies::{
    CookieSource, is_auth_required_error, is_cookie_read_error, summarize_auth_error,
    summarize_cookie_read_error,
};
use crate::models::{
    DownloadStage, FormatOption, Video, format_age_from_ts, format_duration_secs, format_views,
    is_valid_video_id, parse_published_text_to_ts, parse_views_text, parse_yyyymmdd_to_ts,
    sanitize_text,
};

const INNERTUBE_SEARCH_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .pool_max_idle_per_host(8)
        .tcp_nodelay(true)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

#[derive(Debug, Clone)]
pub struct SearchPage {
    pub videos: Vec<Video>,
    pub continuation: Option<String>,
}

/// Fast native InnerTube HTTP/2 search (initial page or continuation).
pub async fn search_innertube_page(
    client: &reqwest::Client,
    query: &str,
    continuation: Option<&str>,
    rank_offset: usize,
) -> Result<SearchPage, String> {
    let body = match continuation {
        Some(token) => json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20251201.00.00",
                    "hl": "en",
                    "gl": "US"
                }
            },
            "continuation": token
        }),
        None => json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20251201.00.00",
                    "hl": "en",
                    "gl": "US"
                }
            },
            "query": query
        }),
    };

    let resp = client
        .post(INNERTUBE_SEARCH_URL)
        .header("Accept-Language", "en-US,en;q=0.9")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("YouTube HTTP {}", resp.status().as_u16()));
    }

    let root: Value = resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse YouTube response: {e}"))?;

    let mut videos = Vec::new();
    let mut next_continuation: Option<String> = None;
    let mut seen_ids = HashSet::new();

    if continuation.is_some() {
        let Some(commands) = root
            .get("onResponseReceivedCommands")
            .and_then(Value::as_array)
        else {
            return Err("Unexpected InnerTube continuation schema".into());
        };
        for cmd in commands {
            if let Some(items) = cmd
                .pointer("/appendContinuationItemsAction/continuationItems")
                .and_then(Value::as_array)
            {
                collect_section_list_items(
                    items,
                    rank_offset,
                    &mut seen_ids,
                    &mut videos,
                    &mut next_continuation,
                );
            }
        }
    } else {
        let Some(sections) = root
            .pointer(
                "/contents/twoColumnSearchResultsRenderer/primaryContents/sectionListRenderer/contents",
            )
            .and_then(Value::as_array)
        else {
            return Err("Unexpected InnerTube search schema".into());
        };
        collect_section_list_items(
            sections,
            rank_offset,
            &mut seen_ids,
            &mut videos,
            &mut next_continuation,
        );
    }

    Ok(SearchPage {
        videos,
        continuation: next_continuation,
    })
}

fn collect_section_list_items(
    sections: &[Value],
    rank_offset: usize,
    seen_ids: &mut HashSet<String>,
    videos: &mut Vec<Video>,
    next_continuation: &mut Option<String>,
) {
    for section in sections {
        if let Some(items) = section
            .pointer("/itemSectionRenderer/contents")
            .and_then(Value::as_array)
        {
            for item in items {
                extract_item_videos(item, rank_offset, seen_ids, videos);
            }
        }
        if next_continuation.is_none()
            && let Some(tok) = section
                .pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                .and_then(Value::as_str)
            && !tok.is_empty()
        {
            *next_continuation = Some(tok.to_string());
        }
    }
}

fn extract_item_videos(
    item: &Value,
    rank_offset: usize,
    seen_ids: &mut HashSet<String>,
    videos: &mut Vec<Video>,
) {
    if let Some(vr) = item.get("videoRenderer") {
        if let Some(video) = parse_video_renderer(vr, rank_offset + videos.len())
            && seen_ids.insert(video.id.clone())
        {
            videos.push(video);
        }
    } else if let Some(shelf_items) = item
        .pointer("/shelfRenderer/content/verticalListRenderer/items")
        .and_then(Value::as_array)
    {
        for sub in shelf_items {
            if let Some(vr) = sub.get("videoRenderer")
                && let Some(video) = parse_video_renderer(vr, rank_offset + videos.len())
                && seen_ids.insert(video.id.clone())
            {
                videos.push(video);
            }
        }
    }
}

fn parse_video_renderer(vr: &Value, rank: usize) -> Option<Video> {
    let id = vr.get("videoId")?.as_str()?;
    if !is_valid_video_id(id) {
        return None;
    }

    let raw_title = extract_text(vr.get("title")?)?;
    let title = sanitize_text(&raw_title);
    if title.is_empty() {
        return None;
    }

    let raw_channel = vr
        .get("ownerText")
        .and_then(extract_text)
        .or_else(|| vr.get("longBylineText").and_then(extract_text))
        .or_else(|| vr.get("shortBylineText").and_then(extract_text))
        .unwrap_or_else(|| "Unknown".to_string());
    let channel = {
        let s = sanitize_text(&raw_channel);
        if s.is_empty() {
            "Unknown".to_string()
        } else {
            s
        }
    };

    let length_text = vr.get("lengthText").and_then(extract_text);
    let view_text = vr
        .get("viewCountText")
        .and_then(extract_text)
        .or_else(|| vr.get("shortViewCountText").and_then(extract_text));

    let has_live_badge = vr
        .get("badges")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter().any(|b| {
                b.pointer("/metadataBadgeRenderer/style")
                    .and_then(Value::as_str)
                    .map(|s| s.contains("LIVE"))
                    .unwrap_or(false)
                    || b.pointer("/metadataBadgeRenderer/label")
                        .and_then(Value::as_str)
                        .map(|s| s.eq_ignore_ascii_case("LIVE"))
                        .unwrap_or(false)
            })
        })
        .unwrap_or(false);

    let is_live = has_live_badge
        || (length_text.is_none()
            && view_text
                .as_deref()
                .map(|v| v.to_ascii_lowercase().contains("watching"))
                .unwrap_or(false));

    let duration = if let Some(len) = length_text {
        sanitize_text(&len)
    } else if is_live {
        "LIVE".to_string()
    } else {
        "N/A".to_string()
    };

    let view_count = view_text.as_deref().and_then(parse_views_text);
    let views_display = format_views(view_count);

    let pub_text = vr
        .get("publishedTimeText")
        .and_then(extract_text)
        .map(|s| sanitize_text(&s))
        .filter(|s| !s.is_empty());

    let upload_ts = pub_text.as_deref().and_then(parse_published_text_to_ts);
    let age_display = match pub_text {
        Some(t) => t,
        None if is_live => "Live now".to_string(),
        None => "N/A".to_string(),
    };

    let thumb_url = vr
        .pointer("/thumbnail/thumbnails")
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(|u| {
            if u.starts_with("//") {
                format!("https:{u}")
            } else {
                u.to_string()
            }
        });

    Some(Video {
        url: format!("https://www.youtube.com/watch?v={id}"),
        id: id.to_string(),
        title,
        channel,
        duration,
        is_live,
        view_count,
        views_display,
        age_display,
        upload_ts,
        thumb_url,
        relevance_rank: rank,
    })
}

fn extract_text(val: &Value) -> Option<String> {
    if let Some(s) = val.get("simpleText").and_then(Value::as_str) {
        return Some(s.to_string());
    }
    if let Some(runs) = val.get("runs").and_then(Value::as_array) {
        let mut out = String::new();
        for run in runs {
            if let Some(t) = run.get("text").and_then(Value::as_str) {
                out.push_str(t);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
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
    .arg(format!("ytsearch50:{query}"))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to run yt-dlp: {e}"))?;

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

    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_video_id(id) || !seen.insert(id.to_string()) {
            continue;
        }
        let Some(raw_title) = entry.get("title").and_then(Value::as_str) else {
            continue;
        };
        let title = sanitize_text(raw_title);
        if title.is_empty() {
            continue;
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
            .map(|u| {
                if u.starts_with("//") {
                    format!("https:{u}")
                } else {
                    u.to_string()
                }
            });

        videos.push(Video {
            id: id.to_string(),
            title,
            channel,
            duration,
            is_live,
            view_count,
            views_display,
            age_display,
            upload_ts,
            thumb_url,
            url: format!("https://www.youtube.com/watch?v={id}"),
            relevance_rank: videos.len(),
        });
    }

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
    cmd.args(["-F", "--socket-timeout", "15"]);
    // Keep yt-dlp stderr warnings when reading cookies so Linux v11 keyring failures are surfaced cleanly
    if cookie_source.is_none() {
        cmd.arg("--no-warnings");
    }
    cmd.args(ytdlp_js_args);
    if let Some(src) = cookie_source {
        cmd.args(src.ytdlp_args());
    }
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = match cmd.output().await {
        Ok(o) => o,
        Err(e) => {
            return FormatFetchResult::Failed {
                reason: format!("Failed to run yt-dlp: {e}"),
            };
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
        "--simulate",
        "--skip-download",
        "--no-warnings",
        "--socket-timeout",
        "10",
    ])
    .args(ytdlp_js_args)
    .arg(url)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let output = cmd.output().await.ok()?;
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

        // First look for WxH (e.g. 1920x1080)
        let mut h_found: Option<u32> = None;
        for &tok in &tokens[1..] {
            if let Some((w_str, h_str)) = tok.split_once('x')
                && !w_str.is_empty()
                && !h_str.is_empty()
                && w_str.bytes().all(|b| b.is_ascii_digit())
                && h_str.bytes().all(|b| b.is_ascii_digit())
                && let Ok(h) = h_str.parse::<u32>()
                && h > 0
            {
                h_found = Some(h);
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

#[derive(Debug, Clone)]
pub enum DownloadKind {
    Video { format: String, label: String },
    AudioMp3,
}

#[derive(Debug, Clone)]
pub enum DownloadEvent {
    Progress(DownloadStage),
    ErrorLine(String),
    Finished { exit_code: i32 },
    Cancelled,
    SpawnFailed(String),
}

/// Snapshot existing regular files in `download_dir` so cancellation removes
/// only files created by this download without touching pre-existing files.
fn snapshot_dir_files(dir: &Path) -> HashSet<PathBuf> {
    let mut set = HashSet::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if entry.metadata().is_ok_and(|m| m.is_file()) {
                set.insert(p);
            }
        }
    }
    set
}

fn cleanup_partial_downloads(dir: &Path, before_snapshot: &HashSet<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            if !before_snapshot.contains(&path) {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

pub async fn run_download(
    url: String,
    kind: DownloadKind,
    download_dir: PathBuf,
    ytdlp_js_args: Vec<String>,
    cookie_source: Option<CookieSource>,
    tx: mpsc::UnboundedSender<DownloadEvent>,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let dir_init = download_dir.clone();
    let prep = tokio::task::spawn_blocking(move || -> std::io::Result<HashSet<PathBuf>> {
        fs::create_dir_all(&dir_init)?;
        Ok(snapshot_dir_files(&dir_init))
    })
    .await;

    let before_snap = match prep {
        Ok(Ok(snap)) => snap,
        Ok(Err(e)) => {
            let _ = tx.send(DownloadEvent::SpawnFailed(format!(
                "Cannot create download directory: {e}"
            )));
            return;
        }
        Err(e) => {
            let _ = tx.send(DownloadEvent::SpawnFailed(format!(
                "Failed to prepare download directory: {e}"
            )));
            return;
        }
    };

    let output_tmpl = download_dir
        .join("%(title)s.%(ext)s")
        .to_string_lossy()
        .into_owned();

    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "--progress",
        "--newline",
        "--progress-template",
        "download:PROG:dl|%(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s",
        "--progress-template",
        "postprocess:PROG:post|%(progress.status)s",
    ]);
    if cookie_source.is_none() {
        cmd.arg("--no-warnings");
    }
    cmd.args(&ytdlp_js_args);
    if let Some(src) = &cookie_source {
        cmd.args(src.ytdlp_args());
    }

    match &kind {
        DownloadKind::Video { format, .. } => {
            cmd.args([
                "-f",
                format,
                "--merge-output-format",
                "mkv",
                "--no-overwrites",
                "-o",
                &output_tmpl,
                &url,
            ]);
        }
        DownloadKind::AudioMp3 => {
            cmd.args([
                "-x",
                "--audio-format",
                "mp3",
                "--audio-quality",
                "0",
                "--no-overwrites",
                "-o",
                &output_tmpl,
                &url,
            ]);
        }
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(DownloadEvent::SpawnFailed(format!(
                "Failed to start yt-dlp: {e}"
            )));
            return;
        }
    };

    let _ = tx.send(DownloadEvent::Progress(DownloadStage::Starting));

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let tx_out = tx.clone();
    let out_task = tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut reader = BufReader::new(out).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                parse_progress_line(&line, &tx_out);
            }
        }
    });

    let tx_err = tx.clone();
    let err_task = tokio::spawn(async move {
        if let Some(err) = stderr {
            let mut reader = BufReader::new(err).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                parse_progress_line(&line, &tx_err);
            }
        }
    });

    tokio::select! {
        status_res = child.wait() => {
            let _ = out_task.await;
            let _ = err_task.await;
            let code = status_res.ok().and_then(|s| s.code()).unwrap_or(1);
            let _ = tx.send(DownloadEvent::Finished { exit_code: code });
        }
        _ = &mut cancel_rx => {
            terminate_child(&mut child).await;
            out_task.abort();
            err_task.abort();
            let dir_clean = download_dir.clone();
            let _ = tokio::task::spawn_blocking(move || {
                cleanup_partial_downloads(&dir_clean, &before_snap);
            })
            .await;
            let _ = tx.send(DownloadEvent::Cancelled);
        }
    }
}

async fn terminate_child(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    let pgid = child.id().and_then(|pid| libc::pid_t::try_from(pid).ok());

    #[cfg(unix)]
    if let Some(pgid) = pgid
        && pgid > 0
    {
        unsafe {
            libc::kill(-pgid, libc::SIGTERM);
        }
    }
    let exited = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
    if exited.is_err() {
        #[cfg(unix)]
        if let Some(pgid) = pgid
            && pgid > 0
        {
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

fn parse_progress_line(line: &str, tx: &mpsc::UnboundedSender<DownloadEvent>) {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("PROG:dl|") {
        let mut parts = rest.split('|');
        let pct_raw = parts.next().unwrap_or("0");
        let speed_raw = parts.next().unwrap_or("").trim();
        let eta_raw = parts.next().unwrap_or("").trim();

        let pct_clean = pct_raw.replace(['%', ' '], "");
        let percent = pct_clean
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(0.0, 100.0);
        let speed = if speed_raw.is_empty()
            || speed_raw.eq_ignore_ascii_case("unknown")
            || speed_raw.starts_with("Unknown")
            || speed_raw == "NA"
            || speed_raw == "N/A"
        {
            "0B/s".to_string()
        } else {
            speed_raw.to_string()
        };
        let eta = if eta_raw.is_empty()
            || eta_raw.eq_ignore_ascii_case("unknown")
            || eta_raw.starts_with("Unknown")
            || eta_raw == "NA"
            || eta_raw == "N/A"
        {
            "--:--".to_string()
        } else {
            eta_raw.to_string()
        };

        let _ = tx.send(DownloadEvent::Progress(DownloadStage::Downloading {
            percent,
            speed,
            eta,
        }));
    } else if trimmed.starts_with("PROG:post") {
        let _ = tx.send(DownloadEvent::Progress(DownloadStage::PostProcessing));
    } else if trimmed.starts_with("ERROR:")
        || (trimmed.starts_with("WARNING:") && is_cookie_read_error(trimmed))
    {
        let _ = tx.send(DownloadEvent::ErrorLine(trimmed.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_ytdlp_formats() {
        let sample = r#"
[youtube] Extracting URL: https://www.youtube.com/watch?v=5C_HPTJg5ek
ID  EXT   RESOLUTION FPS CH │   FILESIZE   TBR PROTO │ VCODEC        VBR ACODEC
────────────────────────────────────────────────────────────────────────────────
sb2 mhtml 48x27        0    │                  mhtml │ images
251 webm  audio only      2 │    2.40MiB  135k https │ audio only        opus
160 mp4   256x144     30    │    1.01MiB   56k https │ avc1.4d400c   56k video only
248 webm  1920x1080   30    │   14.20MiB  799k https │ vp9          799k video only
399 mp4   1920x1080   30    │   10.10MiB  560k https │ av01.0.08M   560k video only
313 webm  3840x2160   30    │   50.10MiB 2800k https │ vp9         2800k video only
401 mp4   3840x2160   30    │   40.10MiB 2200k https │ av01.0.12M  2200k video only
136 mp4   1280x720    30    │    8.00MiB  450k https │ avc1.4d401f  450k video only
"#;
        let heights = parse_ytdlp_format_heights(sample);
        assert_eq!(
            heights.into_iter().collect::<Vec<_>>(),
            vec![144, 720, 1080, 2160]
        );
    }

    #[test]
    fn test_av01_only_height_excluded() {
        let sample = "401 mp4 3840x2160 30 │ 40MiB │ av01.0.12M video only\n136 mp4 1280x720 30 │ 8MiB │ avc1.4d401f video only\n";
        let heights = parse_ytdlp_format_heights(sample);
        assert_eq!(heights.into_iter().collect::<Vec<_>>(), vec![720]);
    }

    #[test]
    fn test_parse_progress_line_edge_cases() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        parse_progress_line("PROG:dl| NaN% | Unknown B/s | N/A ", &tx);
        let ev = rx.try_recv().unwrap();
        match ev {
            DownloadEvent::Progress(DownloadStage::Downloading {
                percent,
                speed,
                eta,
            }) => {
                assert_eq!(percent, 0.0);
                assert_eq!(speed, "0B/s");
                assert_eq!(eta, "--:--");
            }
            other => panic!("unexpected event: {other:?}"),
        }

        parse_progress_line("PROG:dl| 42.5% | 5.2MiB/s | 00:12 ", &tx);
        match rx.try_recv().unwrap() {
            DownloadEvent::Progress(DownloadStage::Downloading {
                percent,
                speed,
                eta,
            }) => {
                assert!((percent - 42.5).abs() < 1e-6);
                assert_eq!(speed, "5.2MiB/s");
                assert_eq!(eta, "00:12");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn test_cleanup_partial_downloads_preserves_preexisting_part_files() {
        let tmp = std::env::temp_dir().join(format!("yfyt_cleanup_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let existing_browser_part = tmp.join("ubuntu.iso.part");
        fs::write(&existing_browser_part, b"browser download").unwrap();
        let snap = snapshot_dir_files(&tmp);

        let new_ytdlp_part = tmp.join("video.f248.webm.part");
        let new_ytdlp_mkv = tmp.join("video.mkv");
        fs::write(&new_ytdlp_part, b"partial").unwrap();
        fs::write(&new_ytdlp_mkv, b"partial mkv").unwrap();

        cleanup_partial_downloads(&tmp, &snap);

        assert!(
            existing_browser_part.exists(),
            "unrelated pre-existing .part file must be preserved"
        );
        assert!(!new_ytdlp_part.exists());
        assert!(!new_ytdlp_mkv.exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    #[ignore = "requires live internet access"]
    async fn test_live_innertube_search_and_continuation() {
        let client = build_http_client();
        let t0 = std::time::Instant::now();
        let p1 = search_innertube_page(&client, "rust programming", None, 0)
            .await
            .expect("page 1 should succeed");
        let t1 = t0.elapsed();
        println!(
            "Page 1: {} videos in {:?}, continuation={}",
            p1.videos.len(),
            t1,
            p1.continuation.is_some()
        );
        assert!(!p1.videos.is_empty());
        assert!(p1.continuation.is_some());

        let tok = p1.continuation.as_deref().unwrap();
        let p2 = search_innertube_page(&client, "rust programming", Some(tok), p1.videos.len())
            .await
            .expect("page 2 should succeed");
        let t2 = t0.elapsed();
        println!(
            "Page 2: +{} videos (total {}) in {:?} cumulative",
            p2.videos.len(),
            p1.videos.len() + p2.videos.len(),
            t2
        );
        assert!(!p2.videos.is_empty());
    }

    #[tokio::test]
    #[ignore = "requires live internet access and yt-dlp"]
    async fn test_live_ytdlp_fallback_formats_and_cancel_cleanup() {
        // 1. Verify yt-dlp fallback search
        let fallback_videos = search_ytdlp("rust in 100 seconds", &[])
            .await
            .expect("yt-dlp fallback should succeed");
        println!("yt-dlp fallback returned {} videos", fallback_videos.len());
        assert!(!fallback_videos.is_empty());

        // 2. Verify live format fetching (`yt-dlp -F`)
        let url = "https://www.youtube.com/watch?v=5C_HPTJg5ek";
        let FormatFetchResult::Ok(formats) = fetch_formats(url, &[], None).await else {
            panic!("expected FormatFetchResult::Ok");
        };
        println!(
            "fetch_formats returned {} options: {:?}",
            formats.len(),
            formats.iter().map(|f| &f.label).collect::<Vec<_>>()
        );
        assert!(formats.len() > 1, "expected multiple resolutions");

        // 3. Verify mid-download cancellation cleans up all partial/new files while keeping existing ones
        let tmp_dir = std::env::temp_dir().join(format!("yfyt_dl_cancel_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let keeper = tmp_dir.join("keep_me.txt");
        fs::write(&keeper, b"important").unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (cancel_tx, cancel_rx) = oneshot::channel();

        let dl_dir = tmp_dir.clone();
        let handle = tokio::spawn(async move {
            run_download(
                url.to_string(),
                DownloadKind::Video {
                    format: "bestvideo[vcodec!*=av01]+bestaudio/best".to_string(),
                    label: "Best (auto)".to_string(),
                },
                dl_dir,
                vec![],
                None,
                tx,
                cancel_rx,
            )
            .await;
        });

        // Wait until download starts or first progress arrives, then cancel immediately
        let mut saw_progress = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
                && matches!(
                    ev,
                    DownloadEvent::Progress(DownloadStage::Downloading { .. })
                )
            {
                saw_progress = true;
                break;
            }
        }
        println!("Saw live download progress before cancel: {saw_progress}");
        let _ = cancel_tx.send(());
        handle.await.unwrap();

        let remaining: Vec<_> = fs::read_dir(&tmp_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        println!("Remaining files after cancel: {remaining:?}");
        assert_eq!(remaining, vec!["keep_me.txt"]);

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
