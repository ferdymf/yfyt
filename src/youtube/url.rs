use crate::models::is_valid_video_id;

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

pub(super) fn is_valid_playlist_id(id: &str) -> bool {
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

pub(super) fn normalize_thumb_url(u: &str) -> String {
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

pub(super) fn extract_direct_channel_id(channel_url: &str) -> Option<&str> {
    let (_, after) = channel_url.split_once("/channel/")?;
    let cid = after.split(['/', '?', '#']).next()?;
    is_valid_playlist_id(cid).then_some(cid)
}
