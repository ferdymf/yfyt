mod download;
mod innertube;
#[cfg(test)]
mod tests;
mod url;
mod ytdlp;

pub use download::{DownloadEvent, DownloadKind, cleanup_stale_download_staging, run_download};
pub use innertube::{
    build_http_client, fetch_browse_innertube_page, fetch_channel_innertube_page,
    fetch_playlist_innertube_page, fetch_single_video, resolve_video_channel_url,
    search_innertube_page,
};
pub use url::{YouTubeTarget, normalize_channel_url, parse_youtube_input};
pub use ytdlp::{
    FormatFetchResult, fetch_formats, fetch_playlist_or_channel_ytdlp, probe_auth_required,
    search_ytdlp,
};
