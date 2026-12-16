mod browse;
mod messages;
mod modals;
mod search;
#[cfg(test)]
mod tests;

pub use search::clamp_history_scroll;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use image::DynamicImage;
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};
use ratatui::layout::{Rect, Size};
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, ResizeEncodeRender};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::cache::load_or_fetch_and_encode_thumbnail;
use crate::clipboard::{ClipboardOutcome, copy_to_clipboard};
use crate::config::{AppConfig, DefaultQuality, LaunchMode};
use crate::cookies::{
    CookieSource, DetectedBrowser, clear_saved_cookie_source, detect_system_browsers,
    is_auth_required_error, is_cookie_read_error, load_saved_cookie_source, save_cookie_source,
    summarize_auth_error, summarize_cookie_read_error,
};
use crate::history::SearchHistory;
use crate::models::{
    DownloadStage, FormatOption, SortMode, Video, format_duration_secs, now_unix_secs,
    sanitize_text,
};
use crate::ui::RenderAreas;
use crate::watch_history::{MIN_RESUME_SECS, WatchHistory};
use crate::youtube::{
    DownloadEvent, DownloadKind, FormatFetchResult, YouTubeTarget, fetch_browse_innertube_page,
    fetch_channel_innertube_page, fetch_formats, fetch_playlist_innertube_page,
    fetch_playlist_or_channel_ytdlp, fetch_single_video, parse_youtube_input, probe_auth_required,
    resolve_video_channel_url, run_download, search_innertube_page, search_ytdlp,
};

/// Solid 7-dot Braille orbit ring (1 orbiting gap, constant visual weight — zero flicker).
pub const SPINNER_FRAMES: [&str; 8] = ["⣾", "⣽", "⣻", "⢿", "⡿", "⣟", "⣯", "⣷"];
/// Number of 33ms animation ticks per spinner glyph advance (~66ms/frame, ~1.9 rev/s).
pub const SPINNER_STEP_DIVISOR: usize = 2;
/// Exponential smoothing factor per 33ms tick for download progress bar interpolation.
const DOWNLOAD_LERP_FACTOR: f64 = 0.16;
/// Snap threshold (percentage points) when interpolated progress is effectively at target.
const DOWNLOAD_LERP_SNAP_EPSILON: f64 = 0.08;
/// Downward jump threshold (percentage points) treated as a new stream reset without phase tags.
const DOWNLOAD_STREAM_RESET_DROP: f64 = 15.0;
const DOUBLE_CLICK_MS: u64 = 400;
const FORMAT_PREWARM_DEBOUNCE_MS: u64 = 350;
const MAX_FORMAT_CACHE_ENTRIES: usize = 128;
const MAX_BROWSE_BACK_STACK: usize = 5;
pub const MAX_CONCURRENT_DOWNLOADS: usize = 3;

#[derive(Debug)]
pub struct InFlightFormatPrewarm {
    pub req_id: u64,
    pub video_id: String,
    pub cookie_source: Option<CookieSource>,
    pub task: JoinHandle<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Search,
    Browse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseSource {
    Search(String),
    DirectVideo(String),
    Playlist(String),
    Channel(String),
    WatchHistory,
}

#[derive(Debug, Clone)]
pub struct BrowseSnapshot {
    pub browse_source: BrowseSource,
    pub active_query: String,
    pub videos: Vec<Video>,
    pub continuation: Option<Continuation>,
    pub sort_mode: SortMode,
    pub filter_input: String,
    pub selected_video_id: Option<String>,
    pub selected: usize,
    pub scroll_offset: usize,
}

#[derive(Debug, Clone)]
pub enum Continuation {
    Search {
        query: String,
        token: String,
        anchor_ts: i64,
    },
    Browse {
        token: String,
        default_channel: Option<String>,
        default_channel_url: Option<String>,
        anchor_ts: i64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionPurpose {
    Play,
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoAction {
    Play,
    PlayAudio,
    ChooseResolution,
    DownloadVideo,
    DownloadAudio,
    CopyUrl,
    OpenChannel,
    RemoveFromWatchHistory,
}

#[derive(Debug, Clone)]
pub enum PendingCookieAction {
    Resolution {
        video: Video,
        purpose: ResolutionPurpose,
        resume_enabled: bool,
    },
    Play {
        req: PlaybackRequest,
    },
    Download {
        video: Video,
        kind: DownloadKind,
        replace_job_id: Option<u64>,
    },
}

#[derive(Debug)]
pub struct DownloadJob {
    pub id: u64,
    pub video: Video,
    pub kind: DownloadKind,
    pub used_cookies: Option<CookieSource>,
    pub stage: DownloadStage,
    /// Smoothly interpolated percentage rendered at 30 FPS toward `DownloadStage::Downloading.percent`.
    /// When `None`, falls back directly to the raw target percentage.
    pub display_percent: Option<f64>,
    pub cancelling: bool,
    pub finished_msg: Option<(ToastKind, String)>,
    pub last_error: Option<String>,
    pub cancel_tx: Option<oneshot::Sender<()>>,
    pub task: Option<JoinHandle<()>>,
}

#[inline]
fn sanitize_download_percent(pct: f64) -> f64 {
    if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

impl DownloadJob {
    pub fn is_active(&self) -> bool {
        self.finished_msg.is_none()
    }

    pub fn is_failed(&self) -> bool {
        matches!(self.finished_msg, Some((ToastKind::Err, _)))
    }

    pub fn is_retryable(&self) -> bool {
        matches!(
            self.finished_msg,
            Some((ToastKind::Err | ToastKind::Warn, _))
        )
    }

    pub fn short_kind_label(&self) -> &str {
        match &self.kind {
            DownloadKind::Audio { format } => format.display_label(),
            DownloadKind::Video { label, .. } => label.split("  ·").next().unwrap_or(label),
        }
    }

    /// Return the smoothed percentage to display when downloading with a known total size.
    /// Falls back to the raw stage percentage if interpolation has not been seeded yet.
    pub fn rendered_percent(&self) -> Option<f64> {
        match &self.stage {
            DownloadStage::Downloading {
                percent: Some(target),
                ..
            } => Some(sanitize_download_percent(
                self.display_percent.unwrap_or(*target),
            )),
            _ => None,
        }
    }

    /// Keep `display_percent` aligned with incoming `yt-dlp` stage transitions:
    /// seeds smoothly from `0.0` on initial percentage or Video→Audio stream switches,
    /// snaps cleanly on large untagged stream resets, and clears on non-percentage stages.
    pub(super) fn sync_display_percent_for_stage(
        &mut self,
        next: &DownloadStage,
        phase_changed: bool,
    ) {
        match next {
            DownloadStage::Downloading {
                percent: Some(raw_target),
                ..
            } => {
                let target = sanitize_download_percent(*raw_target);
                match self.display_percent {
                    None => {
                        if !phase_changed
                            && let DownloadStage::Downloading {
                                percent: Some(prev_raw),
                                ..
                            } = self.stage
                        {
                            self.display_percent = Some(sanitize_download_percent(prev_raw));
                        } else {
                            self.display_percent = Some(0.0);
                        }
                    }
                    Some(_) if phase_changed => self.display_percent = Some(0.0),
                    Some(cur) if target <= 0.0 || target + DOWNLOAD_STREAM_RESET_DROP < cur => {
                        self.display_percent = Some(target);
                    }
                    Some(_) => {}
                }
            }
            DownloadStage::Downloading { percent: None, .. }
            | DownloadStage::Queued
            | DownloadStage::Starting
            | DownloadStage::PostProcessing => {
                self.display_percent = None;
            }
        }
    }

    /// Advance smoothed download progress one 33ms frame toward the latest `yt-dlp` target.
    pub(super) fn step_progress_lerp(&mut self) {
        if !self.is_active() {
            return;
        }
        if let DownloadStage::Downloading {
            percent: Some(raw_target),
            ..
        } = self.stage
        {
            let target = sanitize_download_percent(raw_target);
            let cur = sanitize_download_percent(self.display_percent.unwrap_or(target));
            let diff = target - cur;
            let next = if diff.abs() < DOWNLOAD_LERP_SNAP_EPSILON {
                target
            } else {
                sanitize_download_percent(cur + diff * DOWNLOAD_LERP_FACTOR)
            };
            self.display_percent = Some(next);
        }
    }

    /// Snap interpolated progress directly to the latest reported percentage (e.g. after returning
    /// from fullscreen `mpv` playback so the bar never replays stale catch-up motion).
    pub(super) fn snap_display_percent(&mut self) {
        if let DownloadStage::Downloading {
            percent: Some(raw_target),
            ..
        } = self.stage
        {
            self.display_percent = Some(sanitize_download_percent(raw_target));
        } else {
            self.display_percent = None;
        }
    }
}

#[derive(Debug)]
pub enum Modal {
    Actions {
        video: Video,
        items: Vec<VideoAction>,
        selected: usize,
        scroll: usize,
        resume_secs: Option<f64>,
        resume_enabled: bool,
        from_url_timestamp: bool,
    },
    Resolution {
        req_id: u64,
        video: Video,
        purpose: ResolutionPurpose,
        loading: bool,
        loading_msg: String,
        used_cookies: Option<CookieSource>,
        resume_secs: Option<f64>,
        resume_enabled: bool,
        from_url_timestamp: bool,
        options: Vec<FormatOption>,
        selected: usize,
        scroll: usize,
        task: Option<JoinHandle<()>>,
    },
    Download {
        selected: usize,
        scroll: usize,
    },
    CookieConsent {
        action: PendingCookieAction,
        reason: String,
        error_note: Option<String>,
        browsers: Vec<DetectedBrowser>,
        selected: usize,
        scroll: usize,
        has_saved_pref: bool,
    },
    ConfirmClearHistory {
        count: usize,
    },
    ConfirmClearWatchHistory {
        count: usize,
    },
    ConfirmQuitDownloads {
        active_count: usize,
    },
    Help {
        scroll: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Ok,
    Warn,
    Err,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub kind: ToastKind,
    pub message: String,
    pub expires_at: Instant,
}

#[derive(Debug, Clone)]
pub struct FilteredEntry {
    pub video_idx: usize,
    /// Character indices in `video.title` that matched the fuzzy filter.
    pub title_match_indices: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct PlaybackRequest {
    pub video: Video,
    pub audio_only: bool,
    pub format: Option<String>,
    pub format_label: Option<String>,
    pub cookie_source: Option<CookieSource>,
    pub start_secs: Option<f64>,
    pub from_url_timestamp: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PlaybackOutcome {
    pub exit_code: Option<i32>,
    pub spawn_failed: bool,
    pub position_secs: Option<f64>,
    pub duration_secs: Option<f64>,
    pub eof: bool,
    pub played: bool,
}

pub enum AppMessage {
    SearchPageLoaded {
        search_id: u64,
        query: Option<String>,
        videos: Vec<Video>,
        continuation: Option<Continuation>,
        is_first_page: bool,
        more_auto_pages: bool,
    },
    DirectVideoLoaded {
        search_id: u64,
        video: Box<Video>,
        start_secs: Option<u64>,
    },
    PlaylistLoaded {
        search_id: u64,
        source: BrowseSource,
        videos: Vec<Video>,
        continuation: Option<Continuation>,
        focus_video_id: Option<String>,
        start_secs: Option<u64>,
    },
    SearchFailed {
        search_id: u64,
        error: String,
    },
    SearchAutoDone {
        search_id: u64,
    },
    LoadMoreEnded {
        search_id: u64,
        exhausted: bool,
        error: Option<String>,
        manual: bool,
    },
    ThumbnailReady {
        video_id: String,
        generation: u64,
        image: Option<Arc<DynamicImage>>,
        protocol: Box<StatefulProtocol>,
    },
    ThumbnailFailed {
        video_id: String,
        generation: u64,
    },
    ThumbnailCancelled {
        video_id: String,
        generation: u64,
    },
    FormatsLoaded {
        req_id: u64,
        video_id: String,
        result: FormatFetchResult,
        tried_cookies: Option<CookieSource>,
    },
    PlaybackAuthProbe {
        req: Box<PlaybackRequest>,
        reason: Option<String>,
    },
    Download {
        download_id: u64,
        event: DownloadEvent,
    },
    ClipboardDone(Result<ClipboardOutcome, String>),
}

pub struct App {
    pub config: AppConfig,
    pub http_client: reqwest::Client,
    pub picker: Arc<Picker>,
    pub tx: mpsc::UnboundedSender<AppMessage>,

    pub screen: Screen,
    pub modal: Option<Modal>,
    pub should_quit: bool,
    pub pending_playback: Option<PlaybackRequest>,
    /// Deferred OSC 52 escape sequence written on the main TUI thread strictly between frames.
    pub pending_osc52: Option<String>,

    // Search screen state
    pub history: SearchHistory,
    pub watch_history: WatchHistory,
    pub search_input: String,
    pub search_cursor: usize, // char index
    pub hist_idx: Option<usize>,
    pub hist_scroll_offset: usize,
    pub hist_viewport_height: usize,
    pub saved_draft: String,
    pub is_searching: bool,
    pub loading_label: String,
    pub search_error: Option<String>,

    // Browse state
    pub browse_source: BrowseSource,
    pub browse_back_stack: Vec<BrowseSnapshot>,
    pub active_query: String,
    pub search_id: u64,
    pub download_id: u64,
    pub format_req_id: u64,
    pub search_task: Option<JoinHandle<()>>,
    pub load_more_task: Option<JoinHandle<()>>,
    pub is_loading_more: bool,
    pub auto_load_paused: bool,
    pub continuation: Option<Continuation>,
    pub videos: Vec<Video>,
    pub sort_mode: SortMode,
    pub filter_input: String,
    pub filtered: Vec<FilteredEntry>,
    pub filtered_max_channel_width: usize,
    pub filtered_has_watch_badges: bool,
    pub selected: usize,
    pub scroll_offset: usize,
    pub list_viewport_height: usize,
    pub preview_pane_size: Size,
    pub preview_thumb_size: Size,
    pub help_max_scroll: usize,
    pub url_start_override: Option<(String, u64)>,
    matcher: Matcher,

    // Mouse double-click tracking
    last_browse_click: Option<(usize, Instant)>,
    last_history_click: Option<(usize, Instant)>,
    last_cookie_click: Option<(usize, Instant)>,

    // Caches
    pub decoded_images: HashMap<String, Arc<DynamicImage>>,
    pub thumb_protocols: HashMap<String, StatefulProtocol>,
    pub thumbs_in_flight: HashSet<String>,
    pub thumbs_failed: HashSet<String>,
    pub thumbs_dirty: bool,
    thumb_sem: Arc<Semaphore>,
    thumb_generation: Arc<AtomicU64>,
    thumb_focus_pos: Arc<AtomicUsize>,
    pub format_cache: HashMap<String, Vec<FormatOption>>,
    format_cache_order: VecDeque<String>,
    pub format_prewarm_deadline: Option<(String, Instant)>,
    pub format_prewarm_in_flight: Option<InFlightFormatPrewarm>,
    pub format_prewarm_attempted: HashSet<String>,

    // On-demand browser cookie state (for age-restricted / sign-in-required videos)
    pub saved_cookie_source: Option<CookieSource>,
    pub session_cookie_source: Option<CookieSource>,
    pub auth_required_videos: HashSet<String>,
    pub probe_task: Option<JoinHandle<()>>,

    // Background downloads manager (newest job first)
    pub downloads: Vec<DownloadJob>,
    pub downloads_unseen_done: bool,
    pub(super) download_sem: Arc<Semaphore>,

    // UI polish
    pub spinner_tick: usize,
    pub toast: Option<Toast>,
    /// Suppresses leaked key-repeat events right after a modal closes or screen switches.
    ignore_repeat_code: Option<KeyCode>,
}

impl App {
    pub fn new(
        config: AppConfig,
        http_client: reqwest::Client,
        picker: Picker,
        tx: mpsc::UnboundedSender<AppMessage>,
    ) -> Self {
        let history = SearchHistory::load(config.history_file.clone());
        let (watch_history, watch_history_warn) =
            WatchHistory::load_with_warning(config.watch_history_file.clone());
        let saved_cookie_source = if config.cookies_disabled {
            None
        } else {
            load_saved_cookie_source(&config.cookie_pref_file)
        };
        let mut startup_warnings = config.warnings.clone();
        if let Some(warn) = watch_history_warn {
            startup_warnings.push(warn);
        }
        let initial_toast = if startup_warnings.is_empty() {
            None
        } else {
            Some(Toast {
                kind: ToastKind::Warn,
                message: startup_warnings.join(" · "),
                expires_at: Instant::now() + Duration::from_secs(5),
            })
        };

        let default_sort = config.default_sort;
        let mut app = Self {
            config,
            http_client,
            picker: Arc::new(picker),
            tx,
            screen: Screen::Search,
            modal: None,
            should_quit: false,
            pending_playback: None,
            pending_osc52: None,
            history,
            watch_history,
            search_input: String::new(),
            search_cursor: 0,
            hist_idx: None,
            hist_scroll_offset: 0,
            hist_viewport_height: 12,
            saved_draft: String::new(),
            is_searching: false,
            loading_label: String::new(),
            search_error: None,
            browse_source: BrowseSource::Search(String::new()),
            browse_back_stack: Vec::new(),
            active_query: String::new(),
            search_id: 0,
            download_id: 0,
            format_req_id: 0,
            search_task: None,
            load_more_task: None,
            is_loading_more: false,
            auto_load_paused: false,
            continuation: None,
            videos: Vec::new(),
            sort_mode: default_sort,
            filter_input: String::new(),
            filtered: Vec::new(),
            filtered_max_channel_width: 0,
            filtered_has_watch_badges: false,
            selected: 0,
            scroll_offset: 0,
            list_viewport_height: 20,
            preview_pane_size: Size::default(),
            preview_thumb_size: Size::new(40, 18),
            help_max_scroll: 0,
            url_start_override: None,
            matcher: Matcher::new(NucleoConfig::DEFAULT),
            last_browse_click: None,
            last_history_click: None,
            last_cookie_click: None,
            decoded_images: HashMap::new(),
            thumb_protocols: HashMap::new(),
            thumbs_in_flight: HashSet::new(),
            thumbs_failed: HashSet::new(),
            thumbs_dirty: false,
            thumb_sem: Arc::new(Semaphore::new(6)),
            thumb_generation: Arc::new(AtomicU64::new(0)),
            thumb_focus_pos: Arc::new(AtomicUsize::new(0)),
            format_cache: HashMap::new(),
            format_cache_order: VecDeque::new(),
            format_prewarm_deadline: None,
            format_prewarm_in_flight: None,
            format_prewarm_attempted: HashSet::new(),
            saved_cookie_source,
            session_cookie_source: None,
            auth_required_videos: HashSet::new(),
            probe_task: None,
            downloads: Vec::new(),
            downloads_unseen_done: false,
            download_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS)),
            spinner_tick: 0,
            toast: initial_toast,
            ignore_repeat_code: None,
        };

        if let Some(q) = app.config.initial_query.clone() {
            app.search_input = q.clone();
            app.search_cursor = q.chars().count();
            app.start_search(q);
        } else if app.config.start_in_history {
            app.open_watch_history();
        }

        app
    }

    pub fn spinner_char(&self) -> &'static str {
        SPINNER_FRAMES[(self.spinner_tick / SPINNER_STEP_DIVISOR) % SPINNER_FRAMES.len()]
    }

    pub fn reset_animation_phase(&mut self) {
        self.spinner_tick = 0;
    }

    pub fn has_active_downloads(&self) -> bool {
        self.downloads.iter().any(DownloadJob::is_active)
    }

    pub fn active_download_count(&self) -> usize {
        self.downloads.iter().filter(|j| j.is_active()).count()
    }

    pub fn open_downloads_modal(&mut self) {
        if self.downloads.is_empty() {
            self.set_toast(
                ToastKind::Info,
                "No downloads yet — press Enter or Ctrl+D on a video.",
                2,
            );
            return;
        }
        self.downloads_unseen_done = false;
        self.modal = Some(Modal::Download {
            selected: 0,
            scroll: 0,
        });
    }

    pub(super) fn request_quit(&mut self) {
        let active_count = self.active_download_count();
        if active_count > 0 {
            self.modal = Some(Modal::ConfirmQuitDownloads { active_count });
        } else {
            self.should_quit = true;
        }
    }

    /// Returns `true` only when a spinner or animated progress indicator is visibly rendered on
    /// the current screen/modal, avoiding idle 33ms redraw ticks for occluded background activity.
    pub fn has_visible_spinner(&self) -> bool {
        let browse_visible = self.screen == Screen::Browse;
        let thumb_spinner_visible =
            browse_visible && self.modal.is_none() && self.is_selected_thumb_loading();
        let load_more_spinner_visible = browse_visible && self.is_loading_more;
        self.is_searching
            || load_more_spinner_visible
            || thumb_spinner_visible
            || self.has_active_downloads()
            || matches!(self.modal, Some(Modal::Resolution { loading: true, .. }))
    }

    pub fn on_tick(&mut self) -> bool {
        let mut changed = false;
        if self.has_visible_spinner() {
            self.spinner_tick = self.spinner_tick.wrapping_add(1);
            for job in &mut self.downloads {
                job.step_progress_lerp();
            }
            changed = true;
        }
        if self.expire_toast_if_due() {
            changed = true;
        }
        changed
    }

    pub fn next_toast_expiry(&self) -> Option<Instant> {
        self.toast.as_ref().map(|t| t.expires_at)
    }

    pub fn expire_toast_if_due(&mut self) -> bool {
        if let Some(toast) = &self.toast
            && Instant::now() >= toast.expires_at
        {
            self.toast = None;
            return true;
        }
        false
    }

    pub fn effective_smart_cookie(&self) -> Option<CookieSource> {
        if self.config.cookies_disabled {
            return None;
        }
        // In-session browser selection takes precedence over a broken explicit CLI/config browser
        self.session_cookie_source
            .clone()
            .or_else(|| self.config.explicit_cookies.clone())
            .or_else(|| self.saved_cookie_source.clone())
    }

    pub fn cookie_for_video(&self, video_id: &str) -> Option<CookieSource> {
        if self.config.cookies_disabled {
            return None;
        }
        if self.config.explicit_cookies.is_some() {
            return self
                .session_cookie_source
                .clone()
                .or_else(|| self.config.explicit_cookies.clone());
        }
        if self.auth_required_videos.contains(video_id) {
            return self
                .session_cookie_source
                .clone()
                .or_else(|| self.saved_cookie_source.clone());
        }
        None
    }

    /// Resolve start position (in seconds) for a video playback.
    /// Priority: explicit URL `&t=` timestamp > saved Watch History resume position (if enabled).
    /// Returns `(start_secs, from_url_timestamp)`.
    pub fn resolve_start_secs(
        &mut self,
        video: &Video,
        consume_override: bool,
    ) -> (Option<f64>, bool) {
        if video.is_live {
            if consume_override
                && self
                    .url_start_override
                    .as_ref()
                    .is_some_and(|(id, _)| id == &video.id)
            {
                self.url_start_override = None;
            }
            return (None, false);
        }
        if let Some((ref id, secs)) = self.url_start_override
            && id == &video.id
        {
            if consume_override {
                self.url_start_override = None;
            }
            return (Some(secs as f64), true);
        }
        if self.config.resume {
            return (self.watch_history.resume_position(&video.id), false);
        }
        (None, false)
    }

    pub(super) fn push_browse_snapshot(&mut self) {
        if self.screen != Screen::Browse || self.videos.is_empty() {
            return;
        }
        let snap = BrowseSnapshot {
            browse_source: self.browse_source.clone(),
            active_query: self.active_query.clone(),
            videos: self.videos.clone(),
            continuation: self.continuation.clone(),
            sort_mode: self.sort_mode,
            filter_input: self.filter_input.clone(),
            selected_video_id: self.selected_video().map(|v| v.id.clone()),
            selected: self.selected,
            scroll_offset: self.scroll_offset,
        };
        if self.browse_back_stack.len() >= MAX_BROWSE_BACK_STACK {
            self.browse_back_stack.remove(0);
        }
        self.browse_back_stack.push(snap);
    }

    pub(super) fn pop_browse_snapshot(&mut self) -> bool {
        while let Some(snap) = self.browse_back_stack.pop() {
            let videos = if snap.browse_source == BrowseSource::WatchHistory {
                self.watch_history.to_videos()
            } else {
                snap.videos
            };
            if videos.is_empty() {
                continue;
            }
            if let Some(handle) = self.search_task.take() {
                handle.abort();
            }
            if let Some(handle) = self.load_more_task.take() {
                handle.abort();
            }
            if let Some(handle) = self.probe_task.take() {
                handle.abort();
            }
            self.abort_format_prewarm();
            self.search_id = self.search_id.wrapping_add(1);
            self.is_searching = false;
            self.is_loading_more = false;
            self.auto_load_paused = false;
            self.search_error = None;
            self.url_start_override = None;
            self.last_browse_click = None;
            self.browse_source = snap.browse_source;
            self.active_query = snap.active_query;
            self.videos = videos;
            self.continuation = snap.continuation;
            self.sort_mode = snap.sort_mode;
            self.filter_input = snap.filter_input;
            self.selected = snap.selected;
            self.scroll_offset = snap.scroll_offset;
            self.thumb_generation.fetch_add(1, Ordering::AcqRel);
            self.thumbs_in_flight.clear();
            self.thumbs_failed.clear();
            self.screen = Screen::Browse;
            self.rebuild_filtered(snap.selected_video_id.as_deref());
            self.scroll_offset = snap.scroll_offset;
            self.adjust_scroll();
            self.evict_distant_thumbs();
            self.thumbs_dirty = true;
            return true;
        }
        false
    }

    pub fn open_watch_history(&mut self) {
        if self.watch_history.is_empty() {
            self.set_toast(
                ToastKind::Info,
                "Watch history is empty — play a video first.",
                3,
            );
            return;
        }

        if self.screen == Screen::Browse
            && !self.videos.is_empty()
            && self.browse_source != BrowseSource::WatchHistory
        {
            self.push_browse_snapshot();
        } else if self.screen != Screen::Browse {
            self.browse_back_stack.clear();
        }

        if let Some(handle) = self.search_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.load_more_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.probe_task.take() {
            handle.abort();
        }
        self.abort_format_prewarm();
        // Invalidate any in-flight search/pagination messages already queued in `app_rx`
        self.search_id = self.search_id.wrapping_add(1);
        self.is_searching = false;
        self.is_loading_more = false;
        self.auto_load_paused = false;
        self.continuation = None;
        self.search_error = None;
        self.url_start_override = None;

        self.browse_source = BrowseSource::WatchHistory;
        self.active_query = "Watch History".to_string();
        self.sort_mode = SortMode::Relevance; // Preserves MRU watch order
        self.filter_input.clear();
        self.hist_idx = None;
        self.hist_scroll_offset = 0;
        self.saved_draft.clear();
        self.videos = self.watch_history.to_videos();
        self.selected = 0;
        self.scroll_offset = 0;
        self.thumb_generation.fetch_add(1, Ordering::AcqRel);
        self.thumbs_in_flight.clear();
        self.thumbs_failed.clear();
        self.screen = Screen::Browse;
        self.rebuild_filtered(None);
        self.evict_distant_thumbs();
        self.thumbs_dirty = true;
    }

    pub(super) fn delete_selected_watch_history(&mut self) {
        let Some(video) = self.selected_video().cloned() else {
            return;
        };
        self.delete_watch_history_entry(&video.id, &video.title);
    }

    pub(super) fn delete_watch_history_entry(&mut self, video_id: &str, title: &str) {
        if self.browse_source != BrowseSource::WatchHistory {
            return;
        }
        let prev_sel = self.selected;
        if self.watch_history.remove(video_id) {
            self.videos = self.watch_history.to_videos();
            if self.videos.is_empty() {
                if !self.pop_browse_snapshot() {
                    self.reset_browse_session_cache();
                    self.filtered.clear();
                    self.filtered_max_channel_width = 0;
                    self.filtered_has_watch_badges = false;
                    self.selected = 0;
                    self.scroll_offset = 0;
                    self.browse_source = BrowseSource::Search(String::new());
                    self.open_search_screen();
                }
                self.set_toast(ToastKind::Ok, "Removed last watch history entry.", 2);
            } else {
                self.rebuild_filtered(None);
                self.selected = prev_sel.min(self.filtered.len().saturating_sub(1));
                self.adjust_scroll();
                self.thumbs_dirty = true;
                self.set_toast(
                    ToastKind::Ok,
                    format!("Removed \"{title}\" from watch history."),
                    2,
                );
            }
        }
    }

    /// Called right after `mpv` exits. Records Watch History & resume progress whenever playback
    /// actually occurred, probes for YouTube age-restriction / sign-in requirements on exit code 2,
    /// and surfaces unexpected mpv exit failures cleanly as a toast.
    pub fn on_mpv_exit(&mut self, req: PlaybackRequest, outcome: PlaybackOutcome) {
        for job in &mut self.downloads {
            job.snap_display_percent();
        }
        if outcome.played || outcome.eof {
            self.watch_history.record_playback(
                &req.video,
                outcome.position_secs,
                outcome.duration_secs,
                outcome.eof,
            );
            if self.browse_source == BrowseSource::WatchHistory {
                self.videos = self.watch_history.to_videos();
                self.rebuild_filtered(Some(&req.video.id));
                self.thumbs_dirty = true;
            } else {
                self.refresh_filtered_watch_badges();
            }
            if outcome.position_secs.is_some_and(|p| p >= MIN_RESUME_SECS)
                && let Some(pos) = self.watch_history.resume_position(&req.video.id)
            {
                self.set_toast(
                    ToastKind::Info,
                    format!("Saved progress at {}", format_duration_secs(pos)),
                    2,
                );
            } else if outcome.eof && !req.video.is_live {
                self.set_toast(ToastKind::Ok, "Marked as watched.", 2);
            }
        }

        if outcome.played {
            return;
        }

        match outcome.exit_code {
            Some(0) => {}
            Some(2) => {
                if let Some(tried) = req.cookie_source.clone() {
                    if self.config.cookies_disabled {
                        self.set_toast(
                            ToastKind::Warn,
                            "Playback failed (mpv exit 2; --no-cookies is active).",
                            4,
                        );
                    } else {
                        let note = format!(
                            "{} cookies failed (mpv exit 2). Pick another browser or press X to forget.",
                            tried.display_label()
                        );
                        self.open_cookie_consent_modal(
                            PendingCookieAction::Play { req },
                            "Playback failed with the selected browser cookies.".to_string(),
                            Some(note),
                        );
                    }
                    return;
                }
                if self.config.cookies_disabled {
                    self.set_toast(
                        ToastKind::Err,
                        "Playback failed (mpv exit 2; --no-cookies is active).",
                        4,
                    );
                    return;
                }
                if let Some(h) = self.probe_task.take() {
                    h.abort();
                }
                self.set_toast(
                    ToastKind::Info,
                    "Playback failed — checking if video requires sign-in...",
                    4,
                );
                let url = req.video.url.clone();
                let js_args = self.config.ytdlp_js_args.clone();
                let tx = self.tx.clone();
                self.probe_task = Some(tokio::spawn(async move {
                    let reason = probe_auth_required(&url, &js_args).await;
                    let _ = tx.send(AppMessage::PlaybackAuthProbe {
                        req: Box::new(req),
                        reason,
                    });
                }));
            }
            Some(code) => {
                self.set_toast(
                    ToastKind::Err,
                    format!("Playback failed (mpv exit {code}) — check mpv_args or connection."),
                    4,
                );
            }
            None if outcome.spawn_failed => {
                self.set_toast(
                    ToastKind::Err,
                    "Failed to start mpv — verify that mpv is installed and executable.",
                    4,
                );
            }
            None => {
                self.set_toast(
                    ToastKind::Warn,
                    "Playback interrupted (mpv terminated by signal).",
                    4,
                );
            }
        }
    }

    pub(super) fn open_cookie_consent_modal(
        &mut self,
        action: PendingCookieAction,
        reason: String,
        error_note: Option<String>,
    ) {
        let browsers = detect_system_browsers();
        let selected = self
            .effective_smart_cookie()
            .and_then(|cur| match cur {
                CookieSource::Browser { spec, .. } => browsers.iter().position(|b| b.spec == spec),
                CookieSource::File(_) => None,
            })
            .unwrap_or(0);
        self.modal = Some(Modal::CookieConsent {
            action,
            reason,
            error_note,
            browsers,
            selected,
            scroll: 0,
            has_saved_pref: self.saved_cookie_source.is_some(),
        });
    }

    pub fn set_toast(&mut self, kind: ToastKind, msg: impl Into<String>, secs: u64) {
        self.toast = Some(Toast {
            kind,
            message: msg.into(),
            expires_at: Instant::now() + Duration::from_secs(secs),
        });
    }

    pub fn selected_video(&self) -> Option<&Video> {
        let entry = self.filtered.get(self.selected)?;
        self.videos.get(entry.video_idx)
    }

    pub fn is_selected_thumb_loading(&self) -> bool {
        self.selected_video()
            .is_some_and(|v| self.thumbs_in_flight.contains(&v.id))
    }

    pub(super) fn refresh_filtered_watch_badges(&mut self) {
        self.filtered_has_watch_badges = !self.watch_history.is_empty()
            && self.filtered.iter().any(|entry| {
                self.videos.get(entry.video_idx).is_some_and(|v| {
                    matches!(
                        self.watch_history.status(&v.id),
                        Some(
                            crate::watch_history::WatchStatus::InProgress { .. }
                                | crate::watch_history::WatchStatus::Completed { .. }
                        )
                    )
                })
            });
    }

    /// Called after returning from `mpv`: terminal graphics protocols (Kitty/Sixel/iTerm2) may
    /// have had their image memory cleared during fullscreen playback, so invalidate cached
    /// protocols and let the main loop's post-render prefetch rebuild them. `Halfblocks` renders
    /// purely via Unicode cells, so its cached protocols survive playback intact.
    pub fn reset_protocols_after_mpv(&mut self) {
        if self.picker.protocol_type() == ProtocolType::Halfblocks {
            self.thumbs_dirty = true;
            return;
        }
        self.thumb_generation.fetch_add(1, Ordering::AcqRel);
        self.thumb_protocols.clear();
        self.thumbs_in_flight.clear();
        self.thumbs_dirty = true;
    }

    /// Track actual preview-pane terminal resizes (distinct from per-video title-wrap row changes).
    /// Keeps the currently visible video's protocol for smooth in-place rendering while dropping
    /// stale-sized off-screen protocols so neighbors re-encode asynchronously on the blocking pool.
    pub fn on_preview_pane_resized(
        &mut self,
        pane_size: Size,
        fit_size: Size,
        current_video_id: &str,
    ) {
        self.preview_thumb_size = fit_size;
        if self.preview_pane_size == Size::default() {
            self.preview_pane_size = pane_size;
            return;
        }
        if pane_size != self.preview_pane_size {
            self.preview_pane_size = pane_size;
            if !self.thumb_protocols.is_empty() || !self.thumbs_in_flight.is_empty() {
                self.thumb_protocols.retain(|id, _| id == current_video_id);
                self.thumb_generation.fetch_add(1, Ordering::AcqRel);
                self.thumbs_in_flight.clear();
                self.thumbs_dirty = true;
            }
        }
    }

    pub(super) fn current_thumb_generation(&self) -> u64 {
        self.thumb_generation.load(Ordering::Acquire)
    }

    pub(super) fn is_video_in_prefetch_window(&self, video_id: &str) -> bool {
        if self.screen != Screen::Browse || self.filtered.is_empty() {
            return false;
        }
        let lo = self.selected.saturating_sub(3);
        let hi = (self.selected + 9).min(self.filtered.len());
        self.filtered[lo..hi].iter().any(|entry| {
            self.videos
                .get(entry.video_idx)
                .is_some_and(|v| v.id == video_id)
        })
    }

    pub(super) fn insert_format_cache(&mut self, video_id: String, options: Vec<FormatOption>) {
        if self.format_cache.contains_key(&video_id) {
            if let Some(pos) = self.format_cache_order.iter().position(|k| k == &video_id) {
                self.format_cache_order.remove(pos);
            }
            self.format_cache.insert(video_id.clone(), options);
            self.format_cache_order.push_back(video_id);
            return;
        }

        while self.format_cache.len() >= MAX_FORMAT_CACHE_ENTRIES {
            let evicted = loop {
                match self.format_cache_order.pop_front() {
                    Some(oldest) => {
                        if self.format_cache.remove(&oldest).is_some() {
                            break true;
                        }
                    }
                    None => break false,
                }
            };
            if !evicted {
                if let Some(any_key) = self.format_cache.keys().next().cloned() {
                    self.format_cache.remove(&any_key);
                } else {
                    break;
                }
            }
        }

        self.format_cache.insert(video_id.clone(), options);
        self.format_cache_order.push_back(video_id);
    }

    pub(super) fn get_format_cache(&mut self, video_id: &str) -> Option<Vec<FormatOption>> {
        let cached = self.format_cache.get(video_id).cloned()?;
        if let Some(pos) = self.format_cache_order.iter().position(|k| k == video_id) {
            self.format_cache_order.remove(pos);
        }
        self.format_cache_order.push_back(video_id.to_string());
        Some(cached)
    }

    pub(super) fn reset_browse_session_cache(&mut self) {
        self.abort_format_prewarm();
        self.format_prewarm_attempted.clear();
        self.filter_input.clear();
        self.url_start_override = None;
        self.last_browse_click = None;
        self.auto_load_paused = false;
        self.thumb_generation.fetch_add(1, Ordering::AcqRel);
        self.decoded_images.clear();
        self.thumb_protocols.clear();
        self.thumbs_in_flight.clear();
        self.thumbs_failed.clear();
        self.thumbs_dirty = false;
    }

    pub async fn cancel_active_tasks(&mut self) {
        if let Some(h) = self.search_task.take() {
            h.abort();
        }
        if let Some(h) = self.load_more_task.take() {
            h.abort();
        }
        if let Some(h) = self.probe_task.take() {
            h.abort();
        }
        self.abort_format_prewarm();
        if let Some(Modal::Resolution { task, .. }) = &mut self.modal
            && let Some(h) = task.take()
        {
            h.abort();
        }

        // Cleanly terminate ALL active background downloads and wait for partial staging dir cleanup
        let mut handles: Vec<JoinHandle<()>> = Vec::new();
        for job in &mut self.downloads {
            if let Some(tx) = job.cancel_tx.take() {
                job.cancelling = true;
                let _ = tx.send(());
            }
            if let Some(h) = job.task.take() {
                handles.push(h);
            }
        }
        if !handles.is_empty() {
            let deadline = tokio::time::Instant::now() + Duration::from_millis(2000);
            for h in &mut handles {
                let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                if rem.is_zero() {
                    break;
                }
                let _ = tokio::time::timeout(rem, &mut *h).await;
            }
            // Abort any remaining tasks rather than detaching them so RAII `ProcessGroupChild`
            // kills the process group and `StagingDirGuard` removes partial staging files.
            let mut aborted_any = false;
            for h in &handles {
                if !h.is_finished() {
                    h.abort();
                    aborted_any = true;
                }
            }
            if aborted_any {
                let _ = tokio::time::timeout(Duration::from_millis(250), async {
                    for h in handles {
                        let _ = h.await;
                    }
                })
                .await;
            }
        }
    }
}

pub(super) fn same_download_kind(a: &DownloadKind, b: &DownloadKind) -> bool {
    match (a, b) {
        (DownloadKind::Audio { format: fa }, DownloadKind::Audio { format: fb }) => fa == fb,
        (
            DownloadKind::Video {
                format: fa,
                container: ca,
                ..
            },
            DownloadKind::Video {
                format: fb,
                container: cb,
                ..
            },
        ) => fa == fb && ca == cb,
        _ => false,
    }
}

pub(super) fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && col >= rect.x
        && col < rect.x + rect.width
        && row >= rect.y
        && row < rect.y + rect.height
}

pub(super) fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

pub fn clamp_modal_scroll(scroll: usize, selected: usize, viewport: usize, total: usize) -> usize {
    let vh = viewport.max(1);
    let mut off = scroll;
    if selected < off {
        off = selected;
    } else if selected >= off + vh {
        off = selected + 1 - vh;
    }
    if total <= vh { 0 } else { off.min(total - vh) }
}

pub(super) fn prev_word_cursor(s: &str, cursor: usize) -> usize {
    if cursor == 0 {
        return 0;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut cur = cursor.min(chars.len());
    while cur > 0 && chars[cur - 1].is_whitespace() {
        cur -= 1;
    }
    while cur > 0 && !chars[cur - 1].is_whitespace() {
        cur -= 1;
    }
    cur
}

pub(super) fn next_word_cursor(s: &str, cursor: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    let mut cur = cursor.min(len);
    while cur < len && chars[cur].is_whitespace() {
        cur += 1;
    }
    while cur < len && !chars[cur].is_whitespace() {
        cur += 1;
    }
    cur
}

pub(super) fn delete_prev_word(buf: &mut String, cursor: &mut usize) {
    if *cursor == 0 {
        return;
    }
    let new_cur = prev_word_cursor(buf, *cursor);
    let start = char_to_byte_idx(buf, new_cur);
    let end = char_to_byte_idx(buf, *cursor);
    buf.replace_range(start..end, "");
    *cursor = new_cur;
}
