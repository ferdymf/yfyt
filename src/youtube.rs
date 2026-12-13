use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::cookies::{
    CookieSource, is_auth_required_error, is_cookie_read_error, summarize_auth_error,
    summarize_cookie_read_error,
};
use crate::models::{
    DownloadStage, FormatOption, Video, format_age_from_ts, format_duration_secs, format_views,
    is_valid_video_id, parse_iso_date_to_ts, parse_published_text_to_ts, parse_views_text,
    parse_yyyymmdd_to_ts, sanitize_text,
};

const INNERTUBE_SEARCH_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";
const INNERTUBE_BROWSE_URL: &str = "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false";
const INNERTUBE_RESOLVE_URL: &str =
    "https://www.youtube.com/youtubei/v1/navigation/resolve_url?prettyPrint=false";
const INNERTUBE_PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const INNERTUBE_CLIENT_VERSION: &str = "2.20251201.00.00";
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const YTDLP_SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
const YTDLP_METADATA_TIMEOUT: Duration = Duration::from_secs(25);
const YTDLP_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

fn innertube_web_context() -> Value {
    json!({
        "client": {
            "clientName": "WEB",
            "clientVersion": INNERTUBE_CLIENT_VERSION,
            "hl": "en",
            "gl": "US"
        }
    })
}

/// Spawn a metadata `yt-dlp` command in its own process group (on Unix) and enforce a hard
/// wall-clock timeout so stalled JS challenges or redirects can never hang the TUI indefinitely.
async fn run_ytdlp_output_with_timeout(
    mut cmd: Command,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to run yt-dlp: {e}"))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe.take() {
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut out, &mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut err) = stderr_pipe.take() {
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut err, &mut buf).await;
        }
        buf
    });

    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => {
            let stdout = out_task.await.unwrap_or_default();
            let stderr = err_task.await.unwrap_or_default();
            Ok(std::process::Output {
                status,
                stdout,
                stderr,
            })
        }
        Ok(Err(e)) => {
            out_task.abort();
            err_task.abort();
            Err(format!("Failed to wait for yt-dlp: {e}"))
        }
        Err(_) => {
            terminate_child(&mut child).await;
            out_task.abort();
            err_task.abort();
            Err(format!("yt-dlp timed out after {}s.", timeout.as_secs()))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YouTubeTarget {
    Video {
        video_id: String,
        start_secs: Option<u64>,
    },
    Playlist {
        list_id: String,
        focus_video_id: Option<String>,
        start_secs: Option<u64>,
    },
    Channel {
        url: String,
        label: String,
    },
}

impl YouTubeTarget {
    pub fn kind_badge(&self) -> &'static str {
        match self {
            Self::Video { .. } => "Direct Video",
            Self::Playlist { .. } => "Playlist URL",
            Self::Channel { .. } => "Channel URL",
        }
    }

    pub fn open_hint(&self) -> &'static str {
        match self {
            Self::Video { .. } => "Open Video",
            Self::Playlist { .. } => "Open Playlist",
            Self::Channel { .. } => "Open Channel",
        }
    }
}

/// Detect whether user input is a direct YouTube video, playlist, or channel URL.
/// Returns `None` for normal search queries (never misclassifies queries containing spaces or non-YouTube domains).
pub fn parse_youtube_input(raw: &str) -> Option<YouTubeTarget> {
    let mut s = raw.trim();
    if s.starts_with('<') && s.ends_with('>') && s.len() > 2 {
        s = &s[1..s.len() - 1];
    }
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }

    let without_scheme = if let Some(rest) = strip_prefix_ascii_ci(s, "https://") {
        rest
    } else if let Some(rest) = strip_prefix_ascii_ci(s, "http://") {
        rest
    } else {
        s
    };

    let split_idx = without_scheme
        .find(['/', '?', '#'])
        .unwrap_or(without_scheme.len());
    let authority = &without_scheme[..split_idx];
    let rest = &without_scheme[split_idx..];

    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_youtu_be = matches!(host.as_str(), "youtu.be" | "www.youtu.be");
    let is_youtube = matches!(
        host.as_str(),
        "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "youtube-nocookie.com"
            | "www.youtube-nocookie.com"
    );
    if !is_youtu_be && !is_youtube {
        return None;
    }

    let (before_frag, fragment) = match rest.split_once('#') {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    let (path, query) = match before_frag.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (before_frag, None),
    };

    let mut q_v: Option<&str> = None;
    let mut q_list: Option<&str> = None;
    let mut q_t: Option<&str> = None;
    if let Some(qs) = query {
        for pair in qs.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if v.is_empty() {
                    continue;
                }
                match k {
                    "v" if q_v.is_none() => q_v = Some(v),
                    "list" if q_list.is_none() => q_list = Some(v),
                    "t" | "start" | "time_continue" if q_t.is_none() => q_t = Some(v),
                    _ => {}
                }
            }
        }
    }
    if q_t.is_none()
        && let Some(frag) = fragment
    {
        for pair in frag.split('&') {
            if let Some((k, v)) = pair.split_once('=')
                && matches!(k, "t" | "start" | "time_continue")
                && !v.is_empty()
            {
                q_t = Some(v);
                break;
            }
        }
    }
    let start_secs = q_t.and_then(parse_youtube_timestamp);
    let segs: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();

    if is_youtu_be {
        let vid = *segs.first()?;
        if !is_valid_video_id(vid) {
            return None;
        }
        if let Some(list_id) = q_list
            && is_valid_playlist_id(list_id)
            && !is_ephemeral_mix_list(list_id)
        {
            return Some(YouTubeTarget::Playlist {
                list_id: list_id.to_string(),
                focus_video_id: Some(vid.to_string()),
                start_secs,
            });
        }
        return Some(YouTubeTarget::Video {
            video_id: vid.to_string(),
            start_secs,
        });
    }

    match segs.as_slice() {
        ["playlist"] => {
            let list_id = q_list.filter(|id| is_valid_playlist_id(id))?;
            Some(YouTubeTarget::Playlist {
                list_id: list_id.to_string(),
                focus_video_id: None,
                start_secs: None,
            })
        }
        ["watch"] | [] => {
            let valid_v = q_v.filter(|id| is_valid_video_id(id));
            let valid_list = q_list.filter(|id| is_valid_playlist_id(id));
            if let Some(list_id) = valid_list {
                if let Some(vid) = valid_v
                    && is_ephemeral_mix_list(list_id)
                {
                    return Some(YouTubeTarget::Video {
                        video_id: vid.to_string(),
                        start_secs,
                    });
                }
                return Some(YouTubeTarget::Playlist {
                    list_id: list_id.to_string(),
                    focus_video_id: valid_v.map(ToString::to_string),
                    start_secs,
                });
            }
            valid_v.map(|vid| YouTubeTarget::Video {
                video_id: vid.to_string(),
                start_secs,
            })
        }
        ["shorts" | "live" | "embed" | "v", vid, ..] if is_valid_video_id(vid) => {
            Some(YouTubeTarget::Video {
                video_id: (*vid).to_string(),
                start_secs,
            })
        }
        [handle, rest @ ..] if handle.starts_with('@') && is_safe_channel_segment(&handle[1..]) => {
            let tab = normalize_channel_tab(rest.first().copied());
            Some(YouTubeTarget::Channel {
                url: format!("https://www.youtube.com/{handle}/{tab}"),
                label: (*handle).to_string(),
            })
        }
        ["channel", cid, rest @ ..] if is_valid_playlist_id(cid) => {
            let tab = normalize_channel_tab(rest.first().copied());
            Some(YouTubeTarget::Channel {
                url: format!("https://www.youtube.com/channel/{cid}/{tab}"),
                label: (*cid).to_string(),
            })
        }
        [kind @ ("c" | "user"), name, rest @ ..] if is_safe_channel_segment(name) => {
            let tab = normalize_channel_tab(rest.first().copied());
            Some(YouTubeTarget::Channel {
                url: format!("https://www.youtube.com/{kind}/{name}/{tab}"),
                label: (*name).to_string(),
            })
        }
        _ => None,
    }
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

fn normalize_channel_tab(tab: Option<&str>) -> &'static str {
    match tab {
        Some("streams" | "live") => "streams",
        Some("shorts") => "shorts",
        _ => "videos",
    }
}

fn is_valid_playlist_id(id: &str) -> bool {
    (2..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validate a YouTube channel handle/custom URL path segment (blocks `..`, control chars, or
/// URL injection characters while allowing standard handles, dots, hyphens, and percent-encoded UTF-8).
fn is_safe_channel_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 128
        && seg != "."
        && seg != ".."
        && !seg.starts_with('-')
        && seg
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '%'))
}

/// Mix lists (`RD*`, except official `RDCLAK*`) and private user lists (`WL`, `LL`)
/// cannot be fetched anonymously; when accompanied by a video ID, open that video directly.
fn is_ephemeral_mix_list(id: &str) -> bool {
    (id.starts_with("RD") && !id.starts_with("RDCLAK")) || matches!(id, "WL" | "LL")
}

/// Parse YouTube URL timestamp values (`"90"`, `"90s"`, `"1m30s"`, `"1h2m3s"`).
pub fn parse_youtube_timestamp(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse::<u64>().ok().filter(|&v| v > 0);
    }

    let mut total: u64 = 0;
    let mut num: u64 = 0;
    let mut has_digit = false;
    for ch in s.chars() {
        if let Some(d) = ch.to_digit(10) {
            num = num.checked_mul(10)?.checked_add(u64::from(d))?;
            has_digit = true;
        } else if has_digit {
            let mult = match ch {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => return None,
            };
            total = total.checked_add(num.checked_mul(mult)?)?;
            num = 0;
            has_digit = false;
        } else {
            return None;
        }
    }
    if has_digit {
        total = total.checked_add(num)?;
    }
    (total > 0).then_some(total)
}

#[derive(Debug, Clone)]
pub struct PlaylistPage {
    pub title: Option<String>,
    pub channel_url: Option<String>,
    pub videos: Vec<Video>,
    pub continuation: Option<String>,
}

/// Validate and normalize a YouTube channel URL or relative path (`/@handle`, `/channel/UC...`,
/// `/c/...`, `/user/...`) into a safe `https://www.youtube.com/...` URL.
pub fn normalize_channel_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let candidate = if trimmed.starts_with('/') {
        format!("https://www.youtube.com{trimmed}")
    } else {
        trimmed.to_string()
    };
    match parse_youtube_input(&candidate) {
        Some(YouTubeTarget::Channel { url, .. }) => Some(url),
        _ => None,
    }
}

fn extract_channel_url_from_browse_endpoint(ep: &Value) -> Option<String> {
    if let Some(base) = ep.get("canonicalBaseUrl").and_then(Value::as_str)
        && let Some(url) = normalize_channel_url(base)
    {
        return Some(url);
    }
    if let Some(bid) = ep.get("browseId").and_then(Value::as_str)
        && bid.starts_with("UC")
        && let Some(url) = normalize_channel_url(&format!("/channel/{bid}"))
    {
        return Some(url);
    }
    None
}

fn extract_channel_url_from_text_runs(val: &Value) -> Option<String> {
    let runs = val.get("runs")?.as_array()?;
    for run in runs {
        if let Some(ep) = run.pointer("/navigationEndpoint/browseEndpoint")
            && let Some(url) = extract_channel_url_from_browse_endpoint(ep)
        {
            return Some(url);
        }
    }
    None
}

/// Resolve the channel URL for a video ID via fast InnerTube `/player` (used when `Ctrl+G` is
/// pressed on a video without a pre-populated `channel_url`, e.g., older Watch History entries).
pub async fn resolve_video_channel_url(client: &reqwest::Client, video_id: &str) -> Option<String> {
    fetch_single_video_innertube(client, video_id)
        .await
        .ok()
        .and_then(|v| v.channel_url)
}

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
            "context": innertube_web_context(),
            "continuation": token
        }),
        None => json!({
            "context": innertube_web_context(),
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

    let channel_url = vr
        .get("ownerText")
        .and_then(extract_channel_url_from_text_runs)
        .or_else(|| {
            vr.get("longBylineText")
                .and_then(extract_channel_url_from_text_runs)
        })
        .or_else(|| {
            vr.get("shortBylineText")
                .and_then(extract_channel_url_from_text_runs)
        });

    let thumb_url = vr
        .pointer("/thumbnail/thumbnails")
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(normalize_thumb_url);

    Some(Video {
        url: format!("https://www.youtube.com/watch?v={id}"),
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

/// Fetch metadata for a single YouTube video by ID (fast native InnerTube `/player`,
/// with transparent `yt-dlp` fallback and a clean placeholder fallback for auth-gated videos).
pub async fn fetch_single_video(
    client: &reqwest::Client,
    video_id: &str,
    force_ytdlp: bool,
    ytdlp_js_args: &[String],
    cookie_source: Option<&CookieSource>,
) -> Result<Video, String> {
    if !is_valid_video_id(video_id) {
        return Err(format!("Invalid YouTube video ID: {video_id}"));
    }

    if !force_ytdlp && let Ok(video) = fetch_single_video_innertube(client, video_id).await {
        return Ok(video);
    }

    match fetch_single_video_ytdlp(video_id, ytdlp_js_args, cookie_source).await {
        Ok(video) => Ok(video),
        Err(err) if is_auth_required_error(&err) => Ok(placeholder_video_for_id(video_id)),
        Err(err) => Err(err),
    }
}

fn placeholder_video_for_id(video_id: &str) -> Video {
    Video {
        id: video_id.to_string(),
        title: format!("YouTube Video ({video_id})"),
        channel: "YouTube".to_string(),
        channel_url: None,
        duration: "N/A".to_string(),
        is_live: false,
        view_count: None,
        views_display: "N/A".to_string(),
        age_display: "N/A".to_string(),
        upload_ts: None,
        thumb_url: Some(format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg")),
        url: format!("https://www.youtube.com/watch?v={video_id}"),
        relevance_rank: 0,
    }
}

async fn fetch_single_video_innertube(
    client: &reqwest::Client,
    video_id: &str,
) -> Result<Video, String> {
    let body = json!({
        "context": innertube_web_context(),
        "videoId": video_id
    });

    let resp = client
        .post(INNERTUBE_PLAYER_URL)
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
        .map_err(|e| format!("Failed to parse YouTube video response: {e}"))?;

    parse_innertube_player_video(&root, video_id)
        .ok_or_else(|| "Video metadata unavailable.".to_string())
}

fn parse_innertube_player_video(root: &Value, fallback_id: &str) -> Option<Video> {
    let vd = root.get("videoDetails");
    let mf = root.pointer("/microformat/playerMicroformatRenderer");

    let id = vd
        .and_then(|v| v.get("videoId"))
        .and_then(Value::as_str)
        .filter(|s| is_valid_video_id(s))
        .unwrap_or(fallback_id);
    if !is_valid_video_id(id) {
        return None;
    }

    let raw_title = vd
        .and_then(|v| v.get("title"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or_else(|| mf.and_then(|m| m.get("title")).and_then(extract_text))?;
    let title = sanitize_text(&raw_title);
    if title.is_empty() {
        return None;
    }

    let raw_channel = vd
        .and_then(|v| v.get("author"))
        .and_then(Value::as_str)
        .or_else(|| {
            mf.and_then(|m| m.get("ownerChannelName"))
                .and_then(Value::as_str)
        })
        .unwrap_or("Unknown");
    let channel = {
        let s = sanitize_text(raw_channel);
        if s.is_empty() {
            "Unknown".to_string()
        } else {
            s
        }
    };

    let len_secs = vd
        .and_then(|v| v.get("lengthSeconds"))
        .and_then(json_as_u64)
        .or_else(|| {
            mf.and_then(|m| m.get("lengthSeconds"))
                .and_then(json_as_u64)
        });

    let is_live_now = vd
        .and_then(|v| v.get("isLive"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || mf
            .and_then(|m| m.pointer("/liveBroadcastDetails/isLiveNow"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || (vd
            .and_then(|v| v.get("isLiveContent"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && len_secs.unwrap_or(0) == 0);

    let duration = if is_live_now {
        "LIVE".to_string()
    } else if let Some(secs) = len_secs.filter(|&s| s > 0) {
        format_duration_secs(secs as f64)
    } else {
        "N/A".to_string()
    };

    let view_count = vd
        .and_then(|v| v.get("viewCount"))
        .and_then(json_as_u64)
        .or_else(|| mf.and_then(|m| m.get("viewCount")).and_then(json_as_u64));
    let views_display = format_views(view_count);

    let upload_ts = mf
        .and_then(|m| m.get("publishDate"))
        .and_then(Value::as_str)
        .and_then(parse_iso_date_to_ts)
        .or_else(|| {
            mf.and_then(|m| m.get("uploadDate"))
                .and_then(Value::as_str)
                .and_then(parse_iso_date_to_ts)
        });
    let age_display = if is_live_now && upload_ts.is_none() {
        "Live now".to_string()
    } else {
        format_age_from_ts(upload_ts)
    };

    let thumb_url = vd
        .and_then(|v| v.pointer("/thumbnail/thumbnails"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .or_else(|| {
            mf.and_then(|m| m.pointer("/thumbnail/thumbnails"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.last())
                .and_then(|t| t.get("url"))
                .and_then(Value::as_str)
        })
        .map(normalize_thumb_url)
        .or_else(|| Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")));

    let channel_url = mf
        .and_then(|m| m.get("ownerProfileUrl"))
        .and_then(Value::as_str)
        .and_then(normalize_channel_url)
        .or_else(|| {
            vd.and_then(|v| v.get("channelId"))
                .and_then(Value::as_str)
                .filter(|cid| cid.starts_with("UC"))
                .and_then(|cid| normalize_channel_url(&format!("/channel/{cid}")))
        })
        .or_else(|| {
            mf.and_then(|m| m.get("externalChannelId"))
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
        is_live: is_live_now,
        view_count,
        views_display,
        age_display,
        upload_ts,
        thumb_url,
        url: format!("https://www.youtube.com/watch?v={id}"),
        relevance_rank: 0,
    })
}

fn json_as_u64(val: &Value) -> Option<u64> {
    val.as_u64()
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn normalize_thumb_url(u: &str) -> String {
    if u.starts_with("//") {
        format!("https:{u}")
    } else if let Some(rest) = strip_prefix_ascii_ci(u, "http://") {
        // Upgrade HTTP thumbnail URLs on YouTube image CDNs so HTTPS-only cache fetches succeed
        let host = rest.split('/').next().unwrap_or("").to_ascii_lowercase();
        if host.ends_with("ytimg.com")
            || host.ends_with("ggpht.com")
            || host.ends_with("googleusercontent.com")
        {
            format!("https://{rest}")
        } else {
            u.to_string()
        }
    } else {
        u.to_string()
    }
}

async fn fetch_single_video_ytdlp(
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

/// Fast native InnerTube `/browse` playlist fetcher (supports both `lockupViewModel` and legacy
/// `playlistVideoRenderer`, initial page and continuation pages).
pub async fn fetch_playlist_innertube_page(
    client: &reqwest::Client,
    list_id: Option<&str>,
    continuation: Option<&str>,
    rank_offset: usize,
) -> Result<PlaylistPage, String> {
    fetch_browse_innertube_page(client, list_id, continuation, rank_offset, None, None).await
}

/// Fast native InnerTube `/browse` continuation fetcher for playlists and channels.
/// Preserves `default_channel` across paginated channel responses where YouTube omits redundant author rows.
pub async fn fetch_browse_innertube_page(
    client: &reqwest::Client,
    list_id: Option<&str>,
    continuation: Option<&str>,
    rank_offset: usize,
    default_channel: Option<&str>,
    default_channel_url: Option<&str>,
) -> Result<PlaylistPage, String> {
    let body = match (continuation, list_id) {
        (Some(token), _) => json!({
            "context": innertube_web_context(),
            "continuation": token
        }),
        (None, Some(lid)) => json!({
            "context": innertube_web_context(),
            "browseId": format!("VL{lid}")
        }),
        (None, None) => return Err("Missing playlist ID or continuation token.".into()),
    };

    let resp = client
        .post(INNERTUBE_BROWSE_URL)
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
        .map_err(|e| format!("Failed to parse YouTube browse response: {e}"))?;

    parse_innertube_browse_response(
        &root,
        continuation.is_some(),
        rank_offset,
        false,
        default_channel,
        default_channel_url,
    )
}

/// Fast native InnerTube channel fetcher (`/@handle`, `/channel/UC...`, `/c/...`, `/user/...`
/// across `videos`, `shorts`, and `streams` tabs) with live continuation token support.
pub async fn fetch_channel_innertube_page(
    client: &reqwest::Client,
    channel_url: &str,
    fallback_label: &str,
    rank_offset: usize,
) -> Result<PlaylistPage, String> {
    let web_ctx = innertube_web_context();

    let resolved = async {
        let resp = client
            .post(INNERTUBE_RESOLVE_URL)
            .header("Accept-Language", "en-US,en;q=0.9")
            .json(&json!({
                "context": web_ctx,
                "url": channel_url
            }))
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("YouTube resolve HTTP {}", resp.status().as_u16()));
        }
        let res_json: Value = resp
            .json()
            .await
            .map_err(|e| format!("Failed to parse resolve_url response: {e}"))?;
        let browse_id = res_json
            .pointer("/endpoint/browseEndpoint/browseId")
            .and_then(Value::as_str)
            .filter(|id| is_valid_playlist_id(id))
            .ok_or_else(|| "Channel browseId not found".to_string())?
            .to_string();
        let params = res_json
            .pointer("/endpoint/browseEndpoint/params")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(ToString::to_string);
        Ok::<(String, Option<String>), String>((browse_id, params))
    }
    .await;

    let (browse_id, params) = match resolved {
        Ok(pair) => pair,
        Err(err) => {
            if let Some(cid) = extract_direct_channel_id(channel_url) {
                (cid.to_string(), None)
            } else {
                return Err(err);
            }
        }
    };

    let mut body = json!({
        "context": innertube_web_context(),
        "browseId": browse_id
    });
    if let Some(p) = params {
        body["params"] = Value::String(p);
    }

    let resp = client
        .post(INNERTUBE_BROWSE_URL)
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
        .map_err(|e| format!("Failed to parse YouTube channel response: {e}"))?;

    parse_innertube_browse_response(
        &root,
        false,
        rank_offset,
        true,
        Some(fallback_label),
        normalize_channel_url(channel_url).as_deref(),
    )
}

fn extract_direct_channel_id(channel_url: &str) -> Option<&str> {
    let (_, after) = channel_url.split_once("/channel/")?;
    let cid = after.split(['/', '?', '#']).next()?;
    is_valid_playlist_id(cid).then_some(cid)
}

#[cfg(test)]
fn parse_innertube_playlist_response(
    root: &Value,
    is_continuation: bool,
    rank_offset: usize,
) -> Result<PlaylistPage, String> {
    parse_innertube_browse_response(root, is_continuation, rank_offset, false, None, None)
}

fn parse_innertube_browse_response(
    root: &Value,
    is_continuation: bool,
    rank_offset: usize,
    is_channel: bool,
    fallback_channel: Option<&str>,
    fallback_channel_url: Option<&str>,
) -> Result<PlaylistPage, String> {
    let title = root
        .pointer("/metadata/channelMetadataRenderer/title")
        .and_then(Value::as_str)
        .map(sanitize_text)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            root.pointer("/metadata/playlistMetadataRenderer/title")
                .and_then(Value::as_str)
                .map(sanitize_text)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            root.pointer("/header/pageHeaderRenderer/pageTitle")
                .and_then(Value::as_str)
                .map(sanitize_text)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            root.pointer("/header/c4TabbedHeaderRenderer/title")
                .and_then(Value::as_str)
                .map(sanitize_text)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            root.pointer("/header/playlistHeaderRenderer/title")
                .and_then(extract_text)
                .map(|s| sanitize_text(&s))
                .filter(|s| !s.is_empty())
        });

    let page_channel_url = root
        .pointer("/metadata/channelMetadataRenderer/vanityChannelUrl")
        .and_then(Value::as_str)
        .and_then(normalize_channel_url)
        .or_else(|| {
            root.pointer("/metadata/channelMetadataRenderer/channelUrl")
                .and_then(Value::as_str)
                .and_then(normalize_channel_url)
        })
        .or_else(|| {
            root.pointer("/metadata/channelMetadataRenderer/externalId")
                .and_then(Value::as_str)
                .filter(|cid| cid.starts_with("UC"))
                .and_then(|cid| normalize_channel_url(&format!("/channel/{cid}")))
        })
        .or_else(|| fallback_channel_url.map(ToString::to_string));

    let effective_channel: Option<&str> = if is_channel {
        title.as_deref().or(fallback_channel)
    } else {
        fallback_channel
    };
    let effective_channel_url = page_channel_url.as_deref();

    let mut videos = Vec::new();
    let mut next_continuation: Option<String> = None;
    let mut seen_ids = HashSet::new();

    if is_continuation {
        let mut found_actions = false;
        for key in ["onResponseReceivedActions", "onResponseReceivedCommands"] {
            if let Some(actions) = root.get(key).and_then(Value::as_array) {
                found_actions = true;
                for action in actions {
                    if let Some(items) = action
                        .pointer("/appendContinuationItemsAction/continuationItems")
                        .and_then(Value::as_array)
                    {
                        collect_browse_items(
                            items,
                            rank_offset,
                            effective_channel,
                            effective_channel_url,
                            &mut seen_ids,
                            &mut videos,
                            &mut next_continuation,
                        );
                    }
                }
            }
        }
        if !found_actions {
            return Err("Unexpected InnerTube browse continuation schema".into());
        }
    } else {
        let Some(tabs) = root
            .pointer("/contents/twoColumnBrowseResultsRenderer/tabs")
            .and_then(Value::as_array)
        else {
            return Err("Unexpected InnerTube browse schema".into());
        };
        let has_selected = tabs
            .iter()
            .any(|t| t.pointer("/tabRenderer/selected") == Some(&Value::Bool(true)));

        for tab in tabs {
            if has_selected && tab.pointer("/tabRenderer/selected") != Some(&Value::Bool(true)) {
                continue;
            }
            if let Some(sections) = tab
                .pointer("/tabRenderer/content/sectionListRenderer/contents")
                .and_then(Value::as_array)
            {
                for section in sections {
                    if let Some(items) = section
                        .pointer("/itemSectionRenderer/contents")
                        .and_then(Value::as_array)
                    {
                        collect_browse_items(
                            items,
                            rank_offset,
                            effective_channel,
                            effective_channel_url,
                            &mut seen_ids,
                            &mut videos,
                            &mut next_continuation,
                        );
                    }
                }
            }
            if let Some(grid_items) = tab
                .pointer("/tabRenderer/content/richGridRenderer/contents")
                .and_then(Value::as_array)
            {
                collect_browse_items(
                    grid_items,
                    rank_offset,
                    effective_channel,
                    effective_channel_url,
                    &mut seen_ids,
                    &mut videos,
                    &mut next_continuation,
                );
            }
        }
    }

    Ok(PlaylistPage {
        title,
        channel_url: page_channel_url,
        videos,
        continuation: next_continuation,
    })
}

fn collect_browse_items(
    items: &[Value],
    rank_offset: usize,
    default_channel: Option<&str>,
    default_channel_url: Option<&str>,
    seen_ids: &mut HashSet<String>,
    videos: &mut Vec<Video>,
    next_continuation: &mut Option<String>,
) {
    for item in items {
        if let Some(inner) = item.pointer("/richItemRenderer/content") {
            collect_browse_items(
                std::slice::from_ref(inner),
                rank_offset,
                default_channel,
                default_channel_url,
                seen_ids,
                videos,
                next_continuation,
            );
            continue;
        }
        if let Some(lv) = item.get("lockupViewModel") {
            if let Some(video) = parse_lockup_view_model(
                lv,
                rank_offset + videos.len(),
                default_channel,
                default_channel_url,
            ) && seen_ids.insert(video.id.clone())
            {
                videos.push(video);
            }
        } else if let Some(slv) = item.get("shortsLockupViewModel") {
            if let Some(video) = parse_shorts_lockup_view_model(
                slv,
                rank_offset + videos.len(),
                default_channel,
                default_channel_url,
            ) && seen_ids.insert(video.id.clone())
            {
                videos.push(video);
            }
        } else if let Some(pvr) = item.get("playlistVideoRenderer") {
            if let Some(video) = parse_playlist_video_renderer(pvr, rank_offset + videos.len())
                && seen_ids.insert(video.id.clone())
            {
                videos.push(video);
            }
        } else if let Some(pvl) = item
            .pointer("/playlistVideoListRenderer/contents")
            .and_then(Value::as_array)
        {
            collect_browse_items(
                pvl,
                rank_offset,
                default_channel,
                default_channel_url,
                seen_ids,
                videos,
                next_continuation,
            );
        } else if let Some(vr) = item
            .get("videoRenderer")
            .or_else(|| item.get("gridVideoRenderer"))
            && let Some(mut video) = parse_video_renderer(vr, rank_offset + videos.len())
            && seen_ids.insert(video.id.clone())
        {
            if video.channel == "Unknown"
                && let Some(ch) = default_channel
            {
                let clean = sanitize_text(ch);
                if !clean.is_empty() {
                    video.channel = clean;
                }
            }
            if video.channel_url.is_none() {
                video.channel_url = default_channel_url.map(ToString::to_string);
            }
            videos.push(video);
        }

        if next_continuation.is_none()
            && let Some(tok) = extract_continuation_token(item)
        {
            *next_continuation = Some(tok);
        }
    }
}

fn parse_shorts_lockup_view_model(
    slv: &Value,
    rank: usize,
    default_channel: Option<&str>,
    default_channel_url: Option<&str>,
) -> Option<Video> {
    let id = slv
        .pointer("/onTap/innertubeCommand/reelWatchEndpoint/videoId")
        .and_then(Value::as_str)
        .or_else(|| {
            slv.get("entityId")
                .and_then(Value::as_str)
                .and_then(|e| e.strip_prefix("shorts-shelf-item-"))
        })?;
    if !is_valid_video_id(id) {
        return None;
    }

    let raw_title = slv
        .pointer("/overlayMetadata/primaryText/content")
        .and_then(Value::as_str)
        .or_else(|| {
            slv.get("accessibilityText")
                .and_then(Value::as_str)
                .and_then(|s| s.split_once(',').map(|(t, _)| t))
        })?;
    let title = sanitize_text(raw_title);
    if title.is_empty() {
        return None;
    }

    let view_text = slv
        .pointer("/overlayMetadata/secondaryText/content")
        .and_then(Value::as_str)
        .map(sanitize_text);
    let view_count = view_text.as_deref().and_then(parse_views_text);
    let views_display = format_views(view_count);

    let channel = default_channel
        .map(sanitize_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown".to_string());

    let thumb_url = slv
        .pointer("/thumbnailViewModel/thumbnailViewModel/image/sources")
        .or_else(|| slv.pointer("/onTap/innertubeCommand/reelWatchEndpoint/thumbnail/thumbnails"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(normalize_thumb_url)
        .or_else(|| Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")));

    Some(Video {
        id: id.to_string(),
        title,
        channel,
        channel_url: default_channel_url.map(ToString::to_string),
        duration: "SHORT".to_string(),
        is_live: false,
        view_count,
        views_display,
        age_display: "N/A".to_string(),
        upload_ts: None,
        thumb_url,
        url: format!("https://www.youtube.com/watch?v={id}"),
        relevance_rank: rank,
    })
}

fn extract_continuation_token(item: &Value) -> Option<String> {
    item.pointer(
        "/continuationItemViewModel/continuationCommand/innertubeCommand/continuationCommand/token",
    )
    .or_else(|| {
        item.pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
    })
    .and_then(Value::as_str)
    .filter(|t| !t.is_empty())
    .map(ToString::to_string)
}

fn parse_lockup_view_model(
    lv: &Value,
    rank: usize,
    default_channel: Option<&str>,
    default_channel_url: Option<&str>,
) -> Option<Video> {
    let id = lv.get("contentId")?.as_str()?;
    if !is_valid_video_id(id) {
        return None;
    }

    let raw_title = lv
        .pointer("/metadata/lockupMetadataViewModel/title/content")
        .and_then(Value::as_str)?;
    let title = sanitize_text(raw_title);
    if title.is_empty() {
        return None;
    }

    let mut channel: Option<String> = None;
    let mut view_text: Option<String> = None;
    let mut pub_text: Option<String> = None;

    if let Some(rows) = lv
        .pointer("/metadata/lockupMetadataViewModel/metadata/contentMetadataViewModel/metadataRows")
        .and_then(Value::as_array)
    {
        for (row_idx, row) in rows.iter().enumerate() {
            let Some(parts) = row.get("metadataParts").and_then(Value::as_array) else {
                continue;
            };
            for part in parts {
                let Some(text) = part.pointer("/text/content").and_then(Value::as_str) else {
                    continue;
                };
                let cleaned = sanitize_text(text);
                if cleaned.is_empty() {
                    continue;
                }
                let lower = cleaned.to_ascii_lowercase();
                if view_text.is_none() && (lower.contains("view") || lower.contains("watching")) {
                    view_text = Some(cleaned);
                } else if pub_text.is_none() && parse_published_text_to_ts(&cleaned).is_some() {
                    pub_text = Some(cleaned);
                } else if channel.is_none()
                    && row_idx == 0
                    && !lower.contains("premiere")
                    && !lower.contains("scheduled")
                    && !lower.contains("waiting")
                    && !lower.starts_with("streamed")
                {
                    channel = Some(cleaned);
                }
            }
        }
    }

    let channel = channel
        .or_else(|| default_channel.map(sanitize_text).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Unknown".to_string());

    let channel_url = lv
        .pointer("/metadata/lockupMetadataViewModel/image/decoratedAvatarViewModel/rendererContext/commandContext/onTap/innertubeCommand/browseEndpoint")
        .and_then(extract_channel_url_from_browse_endpoint)
        .or_else(|| {
            lv.pointer(
                "/metadata/lockupMetadataViewModel/metadata/contentMetadataViewModel/metadataRows",
            )
            .and_then(Value::as_array)
            .and_then(|rows| {
                rows.iter().find_map(|row| {
                    row.get("metadataParts")
                        .and_then(Value::as_array)?
                        .iter()
                        .find_map(|part| {
                            part.pointer("/text/commandRuns")
                                .and_then(Value::as_array)?
                                .iter()
                                .find_map(|cr| {
                                    cr.pointer("/onTap/innertubeCommand/browseEndpoint")
                                        .and_then(extract_channel_url_from_browse_endpoint)
                                })
                        })
                })
            })
        })
        .or_else(|| default_channel_url.map(ToString::to_string));

    let mut duration_text: Option<String> = None;
    let mut is_live = false;
    if let Some(overlays) = lv
        .pointer("/contentImage/thumbnailViewModel/overlays")
        .and_then(Value::as_array)
    {
        for ov in overlays {
            if let Some(badges) = ov
                .pointer("/thumbnailBottomOverlayViewModel/badges")
                .and_then(Value::as_array)
            {
                for badge in badges {
                    if let Some(bvm) = badge.get("thumbnailBadgeViewModel") {
                        if let Some(style) = bvm.get("badgeStyle").and_then(Value::as_str)
                            && style.contains("LIVE")
                        {
                            is_live = true;
                        }
                        if let Some(txt) = bvm.get("text").and_then(Value::as_str) {
                            let clean = sanitize_text(txt);
                            if clean.eq_ignore_ascii_case("LIVE") {
                                is_live = true;
                            } else if !clean.is_empty() && duration_text.is_none() {
                                duration_text = Some(clean);
                            }
                        }
                    }
                }
            }
        }
    }

    if !is_live
        && duration_text.is_none()
        && view_text
            .as_deref()
            .is_some_and(|v| v.to_ascii_lowercase().contains("watching"))
    {
        is_live = true;
    }

    let duration = if let Some(d) = duration_text {
        d
    } else if is_live {
        "LIVE".to_string()
    } else {
        "N/A".to_string()
    };

    let view_count = view_text.as_deref().and_then(parse_views_text);
    let views_display = format_views(view_count);
    let upload_ts = pub_text.as_deref().and_then(parse_published_text_to_ts);
    let age_display = match pub_text {
        Some(t) => t,
        None if is_live => "Live now".to_string(),
        None => "N/A".to_string(),
    };

    let thumb_url = lv
        .pointer("/contentImage/thumbnailViewModel/image/sources")
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(normalize_thumb_url)
        .or_else(|| Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")));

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

fn parse_playlist_video_renderer(pvr: &Value, rank: usize) -> Option<Video> {
    let id = pvr.get("videoId")?.as_str()?;
    if !is_valid_video_id(id) {
        return None;
    }

    let raw_title = extract_text(pvr.get("title")?)?;
    let title = sanitize_text(&raw_title);
    if title.is_empty() {
        return None;
    }

    let raw_channel = pvr
        .get("shortBylineText")
        .and_then(extract_text)
        .or_else(|| pvr.get("longBylineText").and_then(extract_text))
        .unwrap_or_else(|| "Unknown".to_string());
    let channel = {
        let s = sanitize_text(&raw_channel);
        if s.is_empty() {
            "Unknown".to_string()
        } else {
            s
        }
    };

    let length_text = pvr
        .get("lengthText")
        .and_then(extract_text)
        .map(|s| sanitize_text(&s))
        .filter(|s| !s.is_empty());
    let length_secs = pvr
        .get("lengthSeconds")
        .and_then(json_as_u64)
        .filter(|&s| s > 0);
    let is_live = length_text
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("LIVE"));

    let duration = if let Some(len) = length_text {
        len
    } else if let Some(secs) = length_secs {
        format_duration_secs(secs as f64)
    } else {
        "N/A".to_string()
    };

    let mut view_text: Option<String> = None;
    let mut pub_text: Option<String> = None;
    if let Some(runs) = pvr.pointer("/videoInfo/runs").and_then(Value::as_array) {
        for run in runs {
            if let Some(txt) = run.get("text").and_then(Value::as_str) {
                let clean = sanitize_text(txt);
                let lower = clean.to_ascii_lowercase();
                if view_text.is_none() && (lower.contains("view") || lower.contains("watching")) {
                    view_text = Some(clean);
                } else if pub_text.is_none() && parse_published_text_to_ts(&clean).is_some() {
                    pub_text = Some(clean);
                }
            }
        }
    }

    let view_count = view_text.as_deref().and_then(parse_views_text);
    let views_display = format_views(view_count);
    let upload_ts = pub_text.as_deref().and_then(parse_published_text_to_ts);
    let age_display = match pub_text {
        Some(t) => t,
        None if is_live => "Live now".to_string(),
        None => "N/A".to_string(),
    };

    let thumb_url = pvr
        .pointer("/thumbnail/thumbnails")
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(normalize_thumb_url)
        .or_else(|| Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")));

    let channel_url = pvr
        .get("shortBylineText")
        .and_then(extract_channel_url_from_text_runs)
        .or_else(|| {
            pvr.get("longBylineText")
                .and_then(extract_channel_url_from_text_runs)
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

fn parse_ytdlp_video_entry(entry: &Value, rank: usize) -> Option<Video> {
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
    cmd.args(["-F", "--socket-timeout", "15"]);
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

#[derive(Debug, Clone)]
pub enum DownloadKind {
    Video { format: String, label: String },
    AudioMp3,
}

#[derive(Debug, Clone)]
pub enum DownloadEvent {
    Progress(DownloadStage),
    ErrorLine(String),
    Finished {
        exit_code: i32,
        saved_name: Option<String>,
    },
    Cancelled,
    SpawnFailed(String),
}

static DOWNLOAD_STAGING_SEQ: AtomicU64 = AtomicU64::new(1);
const STALE_STAGING_GRACE: Duration = Duration::from_secs(5);
const STALE_STAGING_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Best-effort background cleanup of orphaned `.yfyt-dl-<pid>-<seq>` staging directories
/// left behind by previous crashes or `SIGKILL`. Never follows symlinks and never touches
/// directories belonging to the current running process.
pub fn cleanup_stale_download_staging(download_dir: &Path) {
    cleanup_stale_download_staging_inner(download_dir, STALE_STAGING_GRACE, STALE_STAGING_MAX_AGE);
}

fn parse_staging_dir_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(".yfyt-dl-")?;
    let (pid_str, seq_str) = rest.split_once('-')?;
    if pid_str.is_empty()
        || seq_str.is_empty()
        || !pid_str.bytes().all(|b| b.is_ascii_digit())
        || !seq_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    pid_str.parse::<u32>().ok().filter(|&p| p > 0)
}

#[cfg(unix)]
fn is_pid_definitely_dead(pid: u32) -> bool {
    let Ok(raw) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw <= 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(raw, 0) };
    if rc == 0 {
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn is_pid_definitely_dead(_pid: u32) -> bool {
    false
}

fn cleanup_stale_download_staging_inner(
    download_dir: &Path,
    dead_pid_grace: Duration,
    max_age: Duration,
) {
    let Ok(entries) = fs::read_dir(download_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let self_pid = std::process::id();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(pid) = parse_staging_dir_pid(name_str) else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or_default();

        let should_remove =
            (is_pid_definitely_dead(pid) && age >= dead_pid_grace) || age >= max_age;
        if should_remove {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Owns a per-download hidden staging directory inside `download_dir` so cancellation or
/// failure removes ONLY files created by this download and can never touch unrelated user files.
struct StagingDirGuard(PathBuf);

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_staging_dir(download_dir: &Path) -> std::io::Result<StagingDirGuard> {
    fs::create_dir_all(download_dir)?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = DOWNLOAD_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = download_dir.join(format!(".yfyt-dl-{pid}-{seq}"));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(StagingDirGuard(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Could not allocate unique download staging directory",
    ))
}

fn move_file_unique(src: &Path, dest_dir: &Path) -> std::io::Result<PathBuf> {
    let file_name = src
        .file_name()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Missing filename"))?;
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = src.extension().and_then(|e| e.to_str());

    for n in 1u32..=9999 {
        let candidate = if n == 1 {
            dest_dir.join(file_name)
        } else if let Some(ext) = ext {
            dest_dir.join(format!("{stem} ({n}).{ext}"))
        } else {
            dest_dir.join(format!("{stem} ({n})"))
        };

        // Atomic non-clobbering link + unlink on POSIX; falls back gracefully on filesystems
        // without hard-link support (e.g. FAT32/exFAT).
        match fs::hard_link(src, &candidate) {
            Ok(()) => {
                let _ = fs::remove_file(src);
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                if candidate.try_exists().unwrap_or(true) {
                    continue;
                }
                fs::rename(src, &candidate)?;
                return Ok(candidate);
            }
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Too many duplicate filenames in download directory",
    ))
}

fn is_temp_partial_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.ends_with(".part") || name.ends_with(".ytdl")
}

/// Move finished media file(s) from `staging_dir` into `download_dir` without overwriting
/// pre-existing files.
fn finalize_staged_downloads(
    staging_dir: &Path,
    download_dir: &Path,
) -> std::io::Result<Vec<PathBuf>> {
    let mut staged_files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(staging_dir)?.flatten() {
        let path = entry.path();
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file())
            && !is_temp_partial_file(&path)
        {
            staged_files.push(path);
        }
    }
    staged_files.sort();

    let mut moved = Vec::with_capacity(staged_files.len());
    for src in staged_files {
        moved.push(move_file_unique(&src, download_dir)?);
    }
    Ok(moved)
}

#[allow(clippy::too_many_arguments)]
pub async fn run_download(
    url: String,
    kind: DownloadKind,
    download_dir: PathBuf,
    ytdlp_js_args: Vec<String>,
    cookie_source: Option<CookieSource>,
    download_sem: Arc<Semaphore>,
    tx: mpsc::UnboundedSender<DownloadEvent>,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let _permit = match download_sem.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            let _ = tx.send(DownloadEvent::Progress(DownloadStage::Queued));
            tokio::select! {
                res = download_sem.acquire_owned() => match res {
                    Ok(permit) => permit,
                    Err(_) => {
                        let _ = tx.send(DownloadEvent::Cancelled);
                        return;
                    }
                },
                _ = &mut cancel_rx => {
                    let _ = tx.send(DownloadEvent::Cancelled);
                    return;
                }
            }
        }
    };
    let _ = tx.send(DownloadEvent::Progress(DownloadStage::Starting));

    let dir_init = download_dir.clone();
    let prep = tokio::task::spawn_blocking(move || create_staging_dir(&dir_init)).await;

    let staging_guard = match prep {
        Ok(Ok(guard)) => guard,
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

    let output_tmpl = staging_guard
        .0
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
                "--",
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
                "--",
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
            let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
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
            if code == 0 {
                let dest = download_dir.clone();
                let finalized = tokio::task::spawn_blocking(move || {
                    let res = finalize_staged_downloads(&staging_guard.0, &dest);
                    drop(staging_guard);
                    res
                })
                .await;
                match finalized {
                    Ok(Ok(moved)) if !moved.is_empty() => {
                        let saved_name = moved
                            .first()
                            .and_then(|p| p.file_name())
                            .map(|n| sanitize_text(&n.to_string_lossy()))
                            .filter(|s| !s.is_empty());
                        let _ = tx.send(DownloadEvent::Finished {
                            exit_code: 0,
                            saved_name,
                        });
                    }
                    Ok(Ok(_)) => {
                        let _ = tx.send(DownloadEvent::ErrorLine(
                            "yt-dlp finished without writing an output file.".to_string(),
                        ));
                        let _ = tx.send(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = tx.send(DownloadEvent::ErrorLine(format!(
                            "Failed to save downloaded file: {e}"
                        )));
                        let _ = tx.send(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(DownloadEvent::ErrorLine(format!(
                            "Download finalization failed: {e}"
                        )));
                        let _ = tx.send(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                }
            } else {
                let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
                let _ = tx.send(DownloadEvent::Finished {
                    exit_code: code,
                    saved_name: None,
                });
            }
        }
        _ = &mut cancel_rx => {
            terminate_child(&mut child).await;
            out_task.abort();
            err_task.abort();
            let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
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
        let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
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
        let speed_clean = sanitize_text(speed_raw);
        let speed = if speed_clean.is_empty()
            || speed_clean.eq_ignore_ascii_case("unknown")
            || speed_clean.starts_with("Unknown")
            || speed_clean == "NA"
            || speed_clean == "N/A"
        {
            "0B/s".to_string()
        } else {
            speed_clean
        };
        let eta_clean = sanitize_text(eta_raw);
        let eta = if eta_clean.is_empty()
            || eta_clean.eq_ignore_ascii_case("unknown")
            || eta_clean.starts_with("Unknown")
            || eta_clean == "NA"
            || eta_clean == "N/A"
        {
            "--:--".to_string()
        } else {
            eta_clean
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
        let _ = tx.send(DownloadEvent::ErrorLine(sanitize_text(trimmed)));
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
    fn test_staging_dir_cancel_never_deletes_unrelated_or_concurrent_files() {
        let tmp = std::env::temp_dir().join(format!("yfyt_staging_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let existing_browser_part = tmp.join("ubuntu.iso.part");
        fs::write(&existing_browser_part, b"browser download").unwrap();

        let guard = create_staging_dir(&tmp).unwrap();
        let staging_path = guard.0.clone();

        // Simulate an unrelated file created in download_dir WHILE yfyt is downloading
        let concurrent_unrelated = tmp.join("invoice.pdf");
        fs::write(&concurrent_unrelated, b"important user file").unwrap();

        // Simulate yt-dlp partial files inside staging dir
        fs::write(staging_path.join("video.f248.webm.part"), b"partial").unwrap();
        fs::write(staging_path.join("video.mkv"), b"partial mkv").unwrap();

        // Cancel drops StagingDirGuard
        drop(guard);

        assert!(
            existing_browser_part.exists(),
            "pre-existing .part file must be preserved"
        );
        assert!(
            concurrent_unrelated.exists(),
            "unrelated file created during download must NEVER be deleted on cancel"
        );
        assert!(
            !staging_path.exists(),
            "staging dir and partial files must be removed"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_finalize_staged_downloads_disambiguates_collisions() {
        let tmp = std::env::temp_dir().join(format!("yfyt_finalize_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let existing = tmp.join("Song.mkv");
        fs::write(&existing, b"720p version").unwrap();

        let guard = create_staging_dir(&tmp).unwrap();
        fs::write(guard.0.join("Song.mkv"), b"1080p version").unwrap();
        fs::write(guard.0.join("Song.mkv.part"), b"stale temp").unwrap();

        let moved = finalize_staged_downloads(&guard.0, &tmp).unwrap();
        drop(guard);

        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0], tmp.join("Song (2).mkv"));
        assert_eq!(fs::read(&existing).unwrap(), b"720p version");
        assert_eq!(fs::read(&moved[0]).unwrap(), b"1080p version");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_parse_ytdlp_vertical_shorts_uses_short_edge() {
        let sample = "\
135 mp4 480x854   30 │ 2MiB │ avc1.4d401e video only
136 mp4 720x1280  30 │ 4MiB │ avc1.4d401f video only
248 webm 1080x1920 30 │ 8MiB │ vp9 video only
";
        let heights = parse_ytdlp_format_heights(sample);
        assert_eq!(
            heights.into_iter().collect::<Vec<_>>(),
            vec![480, 720, 1080]
        );
    }

    #[test]
    fn test_parse_watch_later_and_channel_live_urls() {
        let wl = parse_youtube_input("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=WL")
            .expect("should parse as direct video instead of private WL playlist");
        assert_eq!(
            wl,
            YouTubeTarget::Video {
                video_id: "dQw4w9WgXcQ".to_string(),
                start_secs: None,
            }
        );

        let ch_live = parse_youtube_input("https://www.youtube.com/@rust/live")
            .expect("should parse @channel/live");
        assert_eq!(
            ch_live,
            YouTubeTarget::Channel {
                url: "https://www.youtube.com/@rust/streams".to_string(),
                label: "@rust".to_string(),
            }
        );
    }

    #[test]
    fn test_url_channel_segment_validation_time_continue_and_thumb_upgrade() {
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/@--exec=id"),
            None
        );
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/c/bad;cmd"),
            None
        );
        let tc =
            parse_youtube_input("https://www.youtube.com/watch?v=dQw4w9WgXcQ&time_continue=95")
                .expect("should parse time_continue");
        assert_eq!(
            tc,
            YouTubeTarget::Video {
                video_id: "dQw4w9WgXcQ".to_string(),
                start_secs: Some(95),
            }
        );

        assert_eq!(
            normalize_thumb_url("http://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg"),
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg".to_string()
        );
        assert_eq!(
            normalize_thumb_url("http://evil.example/thumb.jpg"),
            "http://evil.example/thumb.jpg".to_string()
        );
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
        let dl_sem = Arc::new(Semaphore::new(3));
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
                dl_sem,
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

    #[test]
    fn test_parse_youtube_input_variants() {
        // Direct videos
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/watch?v=5C_HPTJg5ek"),
            Some(YouTubeTarget::Video {
                video_id: "5C_HPTJg5ek".into(),
                start_secs: None,
            })
        );
        assert_eq!(
            parse_youtube_input("https://youtu.be/5C_HPTJg5ek?t=1m30s&si=abc"),
            Some(YouTubeTarget::Video {
                video_id: "5C_HPTJg5ek".into(),
                start_secs: Some(90),
            })
        );
        assert_eq!(
            parse_youtube_input("m.youtube.com/watch?v=5C_HPTJg5ek&t=45"),
            Some(YouTubeTarget::Video {
                video_id: "5C_HPTJg5ek".into(),
                start_secs: Some(45),
            })
        );
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/shorts/5C_HPTJg5ek"),
            Some(YouTubeTarget::Video {
                video_id: "5C_HPTJg5ek".into(),
                start_secs: None,
            })
        );
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/live/5C_HPTJg5ek#t=2h1m5s"),
            Some(YouTubeTarget::Video {
                video_id: "5C_HPTJg5ek".into(),
                start_secs: Some(7265),
            })
        );
        // Ephemeral auto-mix RD list on watch URL prefers single video
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/watch?v=5C_HPTJg5ek&list=RD5C_HPTJg5ek"),
            Some(YouTubeTarget::Video {
                video_id: "5C_HPTJg5ek".into(),
                start_secs: None,
            })
        );

        // Playlists (standalone and watch+list with focus video)
        assert_eq!(
            parse_youtube_input(
                "https://www.youtube.com/playlist?list=PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN"
            ),
            Some(YouTubeTarget::Playlist {
                list_id: "PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN".into(),
                focus_video_id: None,
                start_secs: None,
            })
        );
        assert_eq!(
            parse_youtube_input(
                "<https://www.youtube.com/watch?v=5C_HPTJg5ek&list=PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN&t=12s>"
            ),
            Some(YouTubeTarget::Playlist {
                list_id: "PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN".into(),
                focus_video_id: Some("5C_HPTJg5ek".into()),
                start_secs: Some(12),
            })
        );

        // Channels
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/@Fireship"),
            Some(YouTubeTarget::Channel {
                url: "https://www.youtube.com/@Fireship/videos".into(),
                label: "@Fireship".into(),
            })
        );
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/@Fireship/streams"),
            Some(YouTubeTarget::Channel {
                url: "https://www.youtube.com/@Fireship/streams".into(),
                label: "@Fireship".into(),
            })
        );

        // Normal search queries, multi-byte UTF-8 strings, & non-YouTube URLs MUST return None without panicking
        assert_eq!(parse_youtube_input("rust programming tutorial"), None);
        assert_eq!(parse_youtube_input("日本語テスト"), None);
        assert_eq!(parse_youtube_input("🦀🦀🦀🦀"), None);
        assert_eq!(parse_youtube_input("youtube.com"), None);
        assert_eq!(
            parse_youtube_input("https://example.com/watch?v=5C_HPTJg5ek"),
            None
        );
        assert_eq!(parse_youtube_input("https://youtu.be/too_short"), None);
        assert_eq!(
            parse_youtube_input("HTTPS://YOUTU.BE/5C_HPTJg5ek"),
            Some(YouTubeTarget::Video {
                video_id: "5C_HPTJg5ek".into(),
                start_secs: None,
            })
        );
    }

    #[test]
    fn test_parse_youtube_timestamp() {
        assert_eq!(parse_youtube_timestamp("90"), Some(90));
        assert_eq!(parse_youtube_timestamp("90s"), Some(90));
        assert_eq!(parse_youtube_timestamp("1m30s"), Some(90));
        assert_eq!(parse_youtube_timestamp("1h2m3s"), Some(3723));
        assert_eq!(parse_youtube_timestamp("0"), None);
        assert_eq!(parse_youtube_timestamp("abc"), None);
    }

    #[test]
    fn test_parse_innertube_player_and_playlist_schemas() {
        // Past livestream VOD has isLiveContent=true + isLive=false + positive lengthSeconds -> NOT live
        let player_json = json!({
            "videoDetails": {
                "videoId": "3LJqIE4dQdk",
                "title": "Past Stream VOD",
                "author": "Streamer",
                "lengthSeconds": "22455",
                "viewCount": "704000",
                "isLiveContent": true,
                "isLive": false,
                "thumbnail": { "thumbnails": [{ "url": "https://i.ytimg.com/vi/3LJqIE4dQdk/hqdefault.jpg" }] }
            },
            "microformat": {
                "playerMicroformatRenderer": {
                    "publishDate": "2025-11-20T08:00:00-08:00"
                }
            }
        });
        let vid = parse_innertube_player_video(&player_json, "3LJqIE4dQdk").unwrap();
        assert_eq!(vid.title, "Past Stream VOD");
        assert!(!vid.is_live);
        assert_eq!(vid.duration, "6:14:15");
        assert_eq!(vid.views_display, "704.0K");
        assert!(vid.upload_ts.is_some());

        // Playlist with lockupViewModel + continuationItemViewModel
        let pl_json = json!({
            "metadata": { "playlistMetadataRenderer": { "title": "100 Seconds of Code" } },
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [{
                                        "itemSectionRenderer": {
                                            "contents": [
                                                {
                                                    "lockupViewModel": {
                                                        "contentId": "DC471a9qrU4",
                                                        "metadata": {
                                                            "lockupMetadataViewModel": {
                                                                "title": { "content": "Array Map in 100 Seconds" },
                                                                "metadata": {
                                                                    "contentMetadataViewModel": {
                                                                        "metadataRows": [
                                                                            { "metadataParts": [{ "text": { "content": "Fireship" } }] },
                                                                            { "metadataParts": [
                                                                                { "text": { "content": "441K views" } },
                                                                                { "text": { "content": "6 years ago" } }
                                                                            ]}
                                                                        ]
                                                                    }
                                                                }
                                                            }
                                                        },
                                                        "contentImage": {
                                                            "thumbnailViewModel": {
                                                                "image": { "sources": [{ "url": "https://i.ytimg.com/vi/DC471a9qrU4/hqdefault.jpg" }] },
                                                                "overlays": [{
                                                                    "thumbnailBottomOverlayViewModel": {
                                                                        "badges": [{
                                                                            "thumbnailBadgeViewModel": { "text": "1:41", "badgeStyle": "THUMBNAIL_OVERLAY_BADGE_STYLE_DEFAULT" }
                                                                        }]
                                                                    }
                                                                }]
                                                            }
                                                        }
                                                    }
                                                },
                                                {
                                                    "continuationItemViewModel": {
                                                        "continuationCommand": {
                                                            "innertubeCommand": {
                                                                "continuationCommand": { "token": "NEXT_TOK_123" }
                                                            }
                                                        }
                                                    }
                                                }
                                            ]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            }
        });
        let page = parse_innertube_playlist_response(&pl_json, false, 0).unwrap();
        assert_eq!(page.title.as_deref(), Some("100 Seconds of Code"));
        assert_eq!(page.videos.len(), 1);
        assert_eq!(page.videos[0].id, "DC471a9qrU4");
        assert_eq!(page.videos[0].channel, "Fireship");
        assert_eq!(page.videos[0].duration, "1:41");
        assert_eq!(page.videos[0].views_display, "441.0K");
        assert_eq!(page.continuation.as_deref(), Some("NEXT_TOK_123"));
    }

    #[test]
    fn test_parse_innertube_channel_rich_grid_shorts_and_continuation() {
        let ch_json = json!({
            "metadata": { "channelMetadataRenderer": { "title": "Fireship" } },
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [
                        {
                            "tabRenderer": {
                                "title": "Home",
                                "selected": false
                            }
                        },
                        {
                            "tabRenderer": {
                                "title": "Videos",
                                "selected": true,
                                "content": {
                                    "richGridRenderer": {
                                        "contents": [
                                            {
                                                "richItemRenderer": {
                                                    "content": {
                                                        "lockupViewModel": {
                                                            "contentId": "jB7dhzsucMs",
                                                            "metadata": {
                                                                "lockupMetadataViewModel": {
                                                                    "title": { "content": "Open-weight model benchmark" },
                                                                    "metadata": {
                                                                        "contentMetadataViewModel": {
                                                                            "metadataRows": [
                                                                                {
                                                                                    "metadataParts": [
                                                                                        { "text": { "content": "1.2M views" } },
                                                                                        { "text": { "content": "2 days ago" } }
                                                                                    ]
                                                                                }
                                                                            ]
                                                                        }
                                                                    }
                                                                }
                                                            },
                                                            "contentImage": {
                                                                "thumbnailViewModel": {
                                                                    "image": {
                                                                        "sources": [{ "url": "https://i.ytimg.com/vi/jB7dhzsucMs/hq720.jpg" }]
                                                                    },
                                                                    "overlays": [{
                                                                        "thumbnailBottomOverlayViewModel": {
                                                                            "badges": [{
                                                                                "thumbnailBadgeViewModel": { "text": "5:47" }
                                                                            }]
                                                                        }
                                                                    }]
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            },
                                            {
                                                "richItemRenderer": {
                                                    "content": {
                                                        "shortsLockupViewModel": {
                                                            "entityId": "shorts-shelf-item-fwBIZRq-vzY",
                                                            "onTap": {
                                                                "innertubeCommand": {
                                                                    "reelWatchEndpoint": { "videoId": "fwBIZRq-vzY" }
                                                                }
                                                            },
                                                            "overlayMetadata": {
                                                                "primaryText": { "content": "5 Linux tips" },
                                                                "secondaryText": { "content": "1.7M views" }
                                                            }
                                                        }
                                                    }
                                                }
                                            },
                                            {
                                                "continuationItemRenderer": {
                                                    "continuationEndpoint": {
                                                        "continuationCommand": { "token": "CH_CONT_TOK" }
                                                    }
                                                }
                                            }
                                        ]
                                    }
                                }
                            }
                        }
                    ]
                }
            }
        });

        let page = parse_innertube_browse_response(
            &ch_json,
            false,
            0,
            true,
            Some("@Fireship"),
            Some("https://www.youtube.com/@Fireship/videos"),
        )
        .unwrap();
        assert_eq!(page.title.as_deref(), Some("Fireship"));
        assert_eq!(page.videos.len(), 2);
        assert_eq!(page.videos[0].id, "jB7dhzsucMs");
        assert_eq!(page.videos[0].channel, "Fireship");
        assert_eq!(page.videos[0].duration, "5:47");
        assert_eq!(page.videos[0].views_display, "1.2M");
        assert_eq!(page.videos[0].age_display, "2 days ago");
        assert!(page.videos[0].upload_ts.is_some());

        assert_eq!(page.videos[1].id, "fwBIZRq-vzY");
        assert_eq!(page.videos[1].channel, "Fireship");
        assert_eq!(page.videos[1].duration, "SHORT");
        assert_eq!(page.videos[1].views_display, "1.7M");
        assert_eq!(page.continuation.as_deref(), Some("CH_CONT_TOK"));

        let cont_json = json!({
            "onResponseReceivedActions": [{
                "appendContinuationItemsAction": {
                    "continuationItems": [{
                        "richItemRenderer": {
                            "content": {
                                "lockupViewModel": {
                                    "contentId": "5C_HPTJg5ek",
                                    "metadata": {
                                        "lockupMetadataViewModel": {
                                            "title": { "content": "Rust in 100 Seconds" },
                                            "metadata": {
                                                "contentMetadataViewModel": {
                                                    "metadataRows": [{
                                                        "metadataParts": [
                                                            { "text": { "content": "2.8M views" } },
                                                            { "text": { "content": "3 years ago" } }
                                                        ]
                                                    }]
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }]
                }
            }]
        });
        let page2 = parse_innertube_browse_response(
            &cont_json,
            true,
            2,
            false,
            Some("Fireship"),
            Some("https://www.youtube.com/@Fireship/videos"),
        )
        .unwrap();
        assert_eq!(page2.videos.len(), 1);
        assert_eq!(page2.videos[0].channel, "Fireship");
        assert_eq!(page2.videos[0].relevance_rank, 2);

        // An empty selected tab (e.g. a channel with 0 Live streams) must NOT leak items from unselected Home tab
        let empty_live_tab = json!({
            "metadata": { "channelMetadataRenderer": { "title": "Creator" } },
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [
                        {
                            "tabRenderer": {
                                "title": "Home",
                                "selected": false,
                                "content": {
                                    "richGridRenderer": {
                                        "contents": [{
                                            "richItemRenderer": {
                                                "content": {
                                                    "lockupViewModel": {
                                                        "contentId": "5C_HPTJg5ek",
                                                        "metadata": {
                                                            "lockupMetadataViewModel": {
                                                                "title": { "content": "Home Featured Video" }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }]
                                    }
                                }
                            }
                        },
                        {
                            "tabRenderer": {
                                "title": "Live",
                                "selected": true,
                                "content": { "richGridRenderer": { "contents": [] } }
                            }
                        }
                    ]
                }
            }
        });
        let empty_page = parse_innertube_browse_response(
            &empty_live_tab,
            false,
            0,
            true,
            Some("@Creator"),
            None,
        )
        .unwrap();
        assert!(empty_page.videos.is_empty());
    }

    #[tokio::test]
    #[ignore = "requires live internet access"]
    async fn test_live_direct_video_and_playlist_fetch() {
        let client = build_http_client();
        let v = fetch_single_video(&client, "5C_HPTJg5ek", false, &[], None)
            .await
            .expect("single video should load");
        println!("Direct video: {} ({}, {})", v.title, v.duration, v.channel);
        assert_eq!(v.id, "5C_HPTJg5ek");
        assert!(v.title.contains("Rust"));

        let p = fetch_playlist_innertube_page(
            &client,
            Some("PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN"),
            None,
            0,
        )
        .await
        .expect("playlist should load");
        println!(
            "Playlist {:?}: page 1 = {} videos, continuation = {}",
            p.title,
            p.videos.len(),
            p.continuation.is_some()
        );
        assert!(!p.videos.is_empty());
        assert_eq!(p.title.as_deref(), Some("100 Seconds of Code"));

        if let Some(tok) = p.continuation.as_deref() {
            let p2 = fetch_playlist_innertube_page(&client, None, Some(tok), p.videos.len())
                .await
                .expect("playlist page 2 should load");
            println!("Playlist page 2 = +{} videos", p2.videos.len());
            assert!(!p2.videos.is_empty());
        }

        let ch = fetch_channel_innertube_page(
            &client,
            "https://www.youtube.com/@Fireship/videos",
            "@Fireship",
            0,
        )
        .await
        .expect("channel videos should load via InnerTube");
        println!(
            "Channel {:?}: page 1 = {} videos, continuation = {}",
            ch.title,
            ch.videos.len(),
            ch.continuation.is_some()
        );
        assert!(!ch.videos.is_empty());
        assert_eq!(ch.title.as_deref(), Some("Fireship"));
        assert_eq!(ch.videos[0].channel, "Fireship");

        if let Some(tok) = ch.continuation.as_deref() {
            let ch2 = fetch_browse_innertube_page(
                &client,
                None,
                Some(tok),
                ch.videos.len(),
                Some("Fireship"),
                ch.channel_url.as_deref(),
            )
            .await
            .expect("channel page 2 should load");
            println!("Channel page 2 = +{} videos", ch2.videos.len());
            assert!(!ch2.videos.is_empty());
            assert_eq!(ch2.videos[0].channel, "Fireship");
        }
    }

    #[test]
    fn test_channel_url_extraction_across_parsers() {
        assert_eq!(
            normalize_channel_url("/@Fireship").as_deref(),
            Some("https://www.youtube.com/@Fireship/videos")
        );
        assert_eq!(
            normalize_channel_url("https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA")
                .as_deref(),
            Some("https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA/videos")
        );
        assert!(normalize_channel_url("https://evil.example/@Fireship").is_none());
        assert!(normalize_channel_url("https://www.youtube.com/@Bad Space").is_none());

        let vr = json!({
            "videoId": "5C_HPTJg5ek",
            "title": { "runs": [{ "text": "Rust in 100 Seconds" }] },
            "ownerText": {
                "runs": [{
                    "text": "Fireship",
                    "navigationEndpoint": {
                        "browseEndpoint": {
                            "browseId": "UCsBjURrPoezykLs9EqgamOA",
                            "canonicalBaseUrl": "/@Fireship"
                        }
                    }
                }]
            }
        });
        let v_search = parse_video_renderer(&vr, 0).expect("parsed videoRenderer");
        assert_eq!(
            v_search.channel_url.as_deref(),
            Some("https://www.youtube.com/@Fireship/videos")
        );

        let player = json!({
            "videoDetails": {
                "videoId": "5C_HPTJg5ek",
                "title": "Rust in 100 Seconds",
                "author": "Fireship",
                "channelId": "UCsBjURrPoezykLs9EqgamOA",
                "lengthSeconds": "155"
            }
        });
        let v_player = parse_innertube_player_video(&player, "5C_HPTJg5ek").expect("player video");
        assert_eq!(
            v_player.channel_url.as_deref(),
            Some("https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA/videos")
        );

        let ytdlp_entry = json!({
            "id": "5C_HPTJg5ek",
            "title": "Rust in 100 Seconds",
            "uploader": "Fireship",
            "uploader_url": "https://www.youtube.com/@Fireship"
        });
        let v_ytdlp = parse_ytdlp_video_entry(&ytdlp_entry, 0).expect("ytdlp video");
        assert_eq!(
            v_ytdlp.channel_url.as_deref(),
            Some("https://www.youtube.com/@Fireship/videos")
        );
    }

    #[test]
    fn test_cleanup_stale_download_staging_safety() {
        let tmp = std::env::temp_dir().join(format!(
            "yfyt_stale_staging_{}_{}",
            std::process::id(),
            DOWNLOAD_STAGING_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let self_dir = tmp.join(format!(".yfyt-dl-{}-1", std::process::id()));
        let dead_dir = tmp.join(".yfyt-dl-99999999-1");
        let user_dir = tmp.join("my_videos");
        let keep_target = tmp.join("real_target");
        fs::create_dir_all(&self_dir).unwrap();
        fs::create_dir_all(&dead_dir).unwrap();
        fs::write(dead_dir.join("video.part"), b"partial").unwrap();
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(&keep_target).unwrap();

        #[cfg(unix)]
        let link_path = tmp.join(".yfyt-dl-99999998-2");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&keep_target, &link_path).unwrap();

        cleanup_stale_download_staging_inner(&tmp, Duration::ZERO, Duration::from_secs(86_400));

        assert!(self_dir.is_dir(), "own process staging dir must remain");
        assert!(user_dir.is_dir(), "unrelated dir must remain");
        assert!(keep_target.is_dir(), "symlink target must remain untouched");
        #[cfg(unix)]
        {
            assert!(
                !dead_dir.exists(),
                "dead PID staging dir must be cleaned up"
            );
            assert!(
                fs::symlink_metadata(&link_path).is_ok(),
                "symlink must never be followed or deleted"
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_run_download_queues_and_cancels_before_spawning() {
        let sem = Arc::new(Semaphore::new(1));
        let _held = sem.clone().acquire_owned().await.unwrap();

        let tmp = std::env::temp_dir().join(format!("yfyt_dl_queue_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let dl_dir = tmp.clone();

        let handle = tokio::spawn(async move {
            run_download(
                "https://www.youtube.com/watch?v=5C_HPTJg5ek".to_string(),
                DownloadKind::AudioMp3,
                dl_dir,
                vec![],
                None,
                sem,
                tx,
                cancel_rx,
            )
            .await;
        });

        let ev1 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("queued event timed out")
            .expect("channel closed");
        assert!(matches!(
            ev1,
            DownloadEvent::Progress(DownloadStage::Queued)
        ));

        let _ = cancel_tx.send(());
        let ev2 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("cancel event timed out")
            .expect("channel closed");
        assert!(matches!(ev2, DownloadEvent::Cancelled));
        handle.await.unwrap();
        assert!(
            !tmp.exists(),
            "queued cancelled download must not create staging dir"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_ytdlp_timeout_helper_terminates_stalled_child() {
        let mut cmd = Command::new("sleep");
        cmd.arg("5");
        let start = std::time::Instant::now();
        let res = run_ytdlp_output_with_timeout(cmd, Duration::from_millis(80)).await;
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("timed out"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
