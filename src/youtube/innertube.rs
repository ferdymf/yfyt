use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Value, json};

use crate::cookies::{CookieSource, is_auth_required_error};
use crate::models::{
    Video, format_age_from_ts, format_duration_secs, format_views, is_valid_video_id,
    is_view_count_text, parse_iso_date_to_ts, parse_published_text_to_ts_at, parse_views_text,
    sanitize_text,
};

use super::url::{
    extract_direct_channel_id, is_valid_playlist_id, normalize_channel_url, normalize_thumb_url,
};
use super::ytdlp::fetch_single_video_ytdlp;

const INNERTUBE_SEARCH_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";
const INNERTUBE_BROWSE_URL: &str = "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false";
const INNERTUBE_RESOLVE_URL: &str =
    "https://www.youtube.com/youtubei/v1/navigation/resolve_url?prettyPrint=false";
const INNERTUBE_PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const INNERTUBE_CLIENT_VERSION: &str = "2.20251201.00.00";
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_INNERTUBE_JSON_BYTES: usize = 16 * 1024 * 1024;
const INNERTUBE_RETRY_DELAY: Duration = Duration::from_millis(150);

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

#[derive(Debug, Clone)]
pub struct PlaylistPage {
    pub title: Option<String>,
    pub channel_url: Option<String>,
    pub videos: Vec<Video>,
    pub continuation: Option<String>,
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
        .pool_idle_timeout(Duration::from_secs(60))
        .http2_keep_alive_interval(Duration::from_secs(30))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(false)
        .tcp_keepalive(Duration::from_secs(60))
        .tcp_nodelay(true)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn is_retryable_reqwest_error(err: &reqwest::Error) -> bool {
    !err.is_builder()
        && !err.is_timeout()
        && (err.is_connect() || err.is_request() || err.is_body())
}

async fn post_innertube_json(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
    http_err_prefix: &str,
    parse_err_label: &str,
) -> Result<Value, String> {
    post_innertube_json_with_limit(
        client,
        url,
        body,
        http_err_prefix,
        parse_err_label,
        MAX_INNERTUBE_JSON_BYTES,
    )
    .await
}

/// POST an InnerTube JSON request with a strict decompressed response cap and a single fast retry
/// on transient network/stale-pool errors or HTTP 5xx responses.
pub(super) async fn post_innertube_json_with_limit(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
    http_err_prefix: &str,
    parse_err_label: &str,
    max_bytes: usize,
) -> Result<Value, String> {
    let mut attempt = 0u8;
    loop {
        let send_res = client
            .post(url)
            .header("Accept-Language", "en-US,en;q=0.9")
            .json(body)
            .send()
            .await;

        let mut resp = match send_res {
            Ok(r) => r,
            Err(e) => {
                if attempt == 0 && is_retryable_reqwest_error(&e) {
                    attempt += 1;
                    tokio::time::sleep(INNERTUBE_RETRY_DELAY).await;
                    continue;
                }
                return Err(format!("Network error: {e}"));
            }
        };

        let status = resp.status();
        if !status.is_success() {
            if attempt == 0 && status.is_server_error() {
                drop(resp);
                attempt += 1;
                tokio::time::sleep(INNERTUBE_RETRY_DELAY).await;
                continue;
            }
            return Err(format!("{http_err_prefix} {}", status.as_u16()));
        }

        if resp
            .content_length()
            .is_some_and(|len| len > max_bytes as u64)
        {
            return Err(format!("{parse_err_label} exceeded size limit."));
        }

        let cap = resp
            .content_length()
            .map_or(16 * 1024, |l| (l as usize).min(max_bytes).min(256 * 1024));
        let mut raw = Vec::with_capacity(cap);
        let mut stream_err: Option<reqwest::Error> = None;
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if raw.len().saturating_add(chunk.len()) > max_bytes {
                        return Err(format!("{parse_err_label} exceeded size limit."));
                    }
                    raw.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) => {
                    stream_err = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = stream_err {
            if attempt == 0 && is_retryable_reqwest_error(&e) {
                drop(resp);
                drop(raw);
                attempt += 1;
                tokio::time::sleep(INNERTUBE_RETRY_DELAY).await;
                continue;
            }
            return Err(format!("Network error: {e}"));
        }

        return serde_json::from_slice(&raw)
            .map_err(|e| format!("Failed to parse {parse_err_label}: {e}"));
    }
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
    anchor_ts: i64,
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

    let root = post_innertube_json(
        client,
        INNERTUBE_SEARCH_URL,
        &body,
        "YouTube HTTP",
        "YouTube response",
    )
    .await?;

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
                    anchor_ts,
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
            anchor_ts,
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

pub(super) fn collect_section_list_items(
    sections: &[Value],
    rank_offset: usize,
    anchor_ts: i64,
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
                extract_item_videos(item, rank_offset, anchor_ts, seen_ids, videos);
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
    anchor_ts: i64,
    seen_ids: &mut HashSet<String>,
    videos: &mut Vec<Video>,
) {
    if let Some(vr) = item.get("videoRenderer") {
        if let Some(video) = parse_video_renderer(vr, rank_offset + videos.len(), anchor_ts)
            && seen_ids.insert(video.id.clone())
        {
            videos.push(video);
        }
    } else if let Some(lv) = item.get("lockupViewModel") {
        if let Some(video) =
            parse_lockup_view_model(lv, rank_offset + videos.len(), anchor_ts, None, None)
            && seen_ids.insert(video.id.clone())
        {
            videos.push(video);
        }
    } else if let Some(shelf_items) = item
        .pointer("/shelfRenderer/content/verticalListRenderer/items")
        .and_then(Value::as_array)
    {
        for sub in shelf_items {
            if let Some(vr) = sub.get("videoRenderer") {
                if let Some(video) = parse_video_renderer(vr, rank_offset + videos.len(), anchor_ts)
                    && seen_ids.insert(video.id.clone())
                {
                    videos.push(video);
                }
            } else if let Some(lv) = sub.get("lockupViewModel")
                && let Some(video) =
                    parse_lockup_view_model(lv, rank_offset + videos.len(), anchor_ts, None, None)
                && seen_ids.insert(video.id.clone())
            {
                videos.push(video);
            }
        }
    }
}

pub(super) fn parse_video_renderer(vr: &Value, rank: usize, anchor_ts: i64) -> Option<Video> {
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

    let overlay_time = vr
        .get("thumbnailOverlays")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find_map(|ov| {
                let r = ov.get("thumbnailOverlayTimeStatusRenderer")?;
                let is_live_style = r
                    .get("style")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("LIVE"));
                let txt = r.get("text").and_then(extract_text);
                Some((txt, is_live_style))
            })
        });
    let overlay_is_live = overlay_time.as_ref().is_some_and(|(txt, is_live_style)| {
        *is_live_style
            || txt
                .as_deref()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("LIVE"))
    });
    let length_text = vr.get("lengthText").and_then(extract_text).or_else(|| {
        if overlay_is_live {
            None
        } else {
            overlay_time.and_then(|(txt, _)| txt)
        }
    });
    let view_text = vr
        .get("viewCountText")
        .and_then(extract_text)
        .or_else(|| vr.get("shortViewCountText").and_then(extract_text));

    let has_live_badge = overlay_is_live
        || vr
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

    let upload_ts = pub_text
        .as_deref()
        .and_then(|t| parse_published_text_to_ts_at(t, anchor_ts));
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

    let root = post_innertube_json(
        client,
        INNERTUBE_PLAYER_URL,
        &body,
        "YouTube HTTP",
        "YouTube video response",
    )
    .await?;

    parse_innertube_player_video(&root, video_id)
        .ok_or_else(|| "Video metadata unavailable.".to_string())
}

pub(super) fn parse_innertube_player_video(root: &Value, fallback_id: &str) -> Option<Video> {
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

/// Fast native InnerTube `/browse` playlist fetcher (supports both `lockupViewModel` and legacy
/// `playlistVideoRenderer`, initial page and continuation pages).
pub async fn fetch_playlist_innertube_page(
    client: &reqwest::Client,
    list_id: Option<&str>,
    continuation: Option<&str>,
    rank_offset: usize,
    anchor_ts: i64,
) -> Result<PlaylistPage, String> {
    fetch_browse_innertube_page(
        client,
        list_id,
        continuation,
        rank_offset,
        anchor_ts,
        None,
        None,
    )
    .await
}

/// Fast native InnerTube `/browse` continuation fetcher for playlists and channels.
/// Preserves `default_channel` across paginated channel responses where YouTube omits redundant author rows.
pub async fn fetch_browse_innertube_page(
    client: &reqwest::Client,
    list_id: Option<&str>,
    continuation: Option<&str>,
    rank_offset: usize,
    anchor_ts: i64,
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

    let root = post_innertube_json(
        client,
        INNERTUBE_BROWSE_URL,
        &body,
        "YouTube HTTP",
        "YouTube browse response",
    )
    .await?;

    parse_innertube_browse_response(
        &root,
        continuation.is_some(),
        rank_offset,
        anchor_ts,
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
    anchor_ts: i64,
) -> Result<PlaylistPage, String> {
    let web_ctx = innertube_web_context();

    let resolved = async {
        let resolve_body = json!({
            "context": web_ctx,
            "url": channel_url
        });
        let res_json = post_innertube_json(
            client,
            INNERTUBE_RESOLVE_URL,
            &resolve_body,
            "YouTube resolve HTTP",
            "resolve_url response",
        )
        .await?;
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

    let root = post_innertube_json(
        client,
        INNERTUBE_BROWSE_URL,
        &body,
        "YouTube HTTP",
        "YouTube channel response",
    )
    .await?;

    parse_innertube_browse_response(
        &root,
        false,
        rank_offset,
        anchor_ts,
        true,
        Some(fallback_label),
        normalize_channel_url(channel_url).as_deref(),
    )
}

#[cfg(test)]
pub(super) fn parse_innertube_playlist_response(
    root: &Value,
    is_continuation: bool,
    rank_offset: usize,
) -> Result<PlaylistPage, String> {
    parse_innertube_browse_response(
        root,
        is_continuation,
        rank_offset,
        crate::models::now_unix_secs(),
        false,
        None,
        None,
    )
}

#[derive(Clone, Copy)]
struct BrowseParseContext<'a> {
    rank_offset: usize,
    anchor_ts: i64,
    default_channel: Option<&'a str>,
    default_channel_url: Option<&'a str>,
}

pub(super) fn parse_innertube_browse_response(
    root: &Value,
    is_continuation: bool,
    rank_offset: usize,
    anchor_ts: i64,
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

    let ctx = BrowseParseContext {
        rank_offset,
        anchor_ts,
        default_channel: effective_channel,
        default_channel_url: effective_channel_url,
    };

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
                            ctx,
                            0,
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
                            ctx,
                            0,
                            &mut seen_ids,
                            &mut videos,
                            &mut next_continuation,
                        );
                    }
                    if next_continuation.is_none()
                        && let Some(tok) = extract_continuation_token(section)
                    {
                        next_continuation = Some(tok);
                    }
                }
            }
            if let Some(grid_items) = tab
                .pointer("/tabRenderer/content/richGridRenderer/contents")
                .and_then(Value::as_array)
            {
                collect_browse_items(
                    grid_items,
                    ctx,
                    0,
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

const MAX_BROWSE_NESTING_DEPTH: usize = 8;

fn collect_browse_items(
    items: &[Value],
    ctx: BrowseParseContext<'_>,
    depth: usize,
    seen_ids: &mut HashSet<String>,
    videos: &mut Vec<Video>,
    next_continuation: &mut Option<String>,
) {
    if depth > MAX_BROWSE_NESTING_DEPTH {
        return;
    }
    for item in items {
        if let Some(inner) = item.pointer("/richItemRenderer/content") {
            collect_browse_items(
                std::slice::from_ref(inner),
                ctx,
                depth + 1,
                seen_ids,
                videos,
                next_continuation,
            );
            continue;
        }
        if let Some(lv) = item.get("lockupViewModel") {
            if let Some(video) = parse_lockup_view_model(
                lv,
                ctx.rank_offset + videos.len(),
                ctx.anchor_ts,
                ctx.default_channel,
                ctx.default_channel_url,
            ) && seen_ids.insert(video.id.clone())
            {
                videos.push(video);
            }
        } else if let Some(slv) = item.get("shortsLockupViewModel") {
            if let Some(video) = parse_shorts_lockup_view_model(
                slv,
                ctx.rank_offset + videos.len(),
                ctx.default_channel,
                ctx.default_channel_url,
            ) && seen_ids.insert(video.id.clone())
            {
                videos.push(video);
            }
        } else if let Some(pvr) = item.get("playlistVideoRenderer") {
            if let Some(video) =
                parse_playlist_video_renderer(pvr, ctx.rank_offset + videos.len(), ctx.anchor_ts)
                && seen_ids.insert(video.id.clone())
            {
                videos.push(video);
            }
        } else if let Some(nested) = item
            .pointer("/playlistVideoListRenderer/contents")
            .or_else(|| item.pointer("/gridRenderer/items"))
            .or_else(|| item.pointer("/shelfRenderer/content/horizontalListRenderer/items"))
            .or_else(|| item.pointer("/shelfRenderer/content/verticalListRenderer/items"))
            .or_else(|| item.pointer("/shelfRenderer/content/expandedShelfContentsRenderer/items"))
            .or_else(|| item.pointer("/shelfRenderer/content/gridRenderer/items"))
            .or_else(|| item.pointer("/richSectionRenderer/content/richShelfRenderer/contents"))
            .or_else(|| item.pointer("/reelShelfRenderer/items"))
            .and_then(Value::as_array)
        {
            collect_browse_items(nested, ctx, depth + 1, seen_ids, videos, next_continuation);
        } else if let Some(vr) = item
            .get("videoRenderer")
            .or_else(|| item.get("gridVideoRenderer"))
            && let Some(mut video) =
                parse_video_renderer(vr, ctx.rank_offset + videos.len(), ctx.anchor_ts)
            && seen_ids.insert(video.id.clone())
        {
            if video.channel == "Unknown"
                && let Some(ch) = ctx.default_channel
            {
                let clean = sanitize_text(ch);
                if !clean.is_empty() {
                    video.channel = clean;
                }
            }
            if video.channel_url.is_none() {
                video.channel_url = ctx.default_channel_url.map(ToString::to_string);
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
    anchor_ts: i64,
    default_channel: Option<&str>,
    default_channel_url: Option<&str>,
) -> Option<Video> {
    if let Some(ct) = lv.get("contentType").and_then(Value::as_str)
        && !matches!(ct, "LOCKUP_CONTENT_TYPE_VIDEO" | "LOCKUP_CONTENT_TYPE_CLIP")
    {
        return None;
    }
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
                if view_text.is_none() && is_view_count_text(&cleaned) {
                    view_text = Some(cleaned);
                } else if pub_text.is_none()
                    && parse_published_text_to_ts_at(&cleaned, anchor_ts).is_some()
                {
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
    let upload_ts = pub_text
        .as_deref()
        .and_then(|t| parse_published_text_to_ts_at(t, anchor_ts));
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

fn parse_playlist_video_renderer(pvr: &Value, rank: usize, anchor_ts: i64) -> Option<Video> {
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
                if view_text.is_none() && is_view_count_text(&clean) {
                    view_text = Some(clean);
                } else if pub_text.is_none()
                    && parse_published_text_to_ts_at(&clean, anchor_ts).is_some()
                {
                    pub_text = Some(clean);
                }
            }
        }
    }

    let view_count = view_text.as_deref().and_then(parse_views_text);
    let views_display = format_views(view_count);
    let upload_ts = pub_text
        .as_deref()
        .and_then(|t| parse_published_text_to_ts_at(t, anchor_ts));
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
