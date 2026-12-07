use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use image::DynamicImage;
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};
use ratatui::layout::{Rect, Size};
use ratatui_image::picker::Picker;
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, ResizeEncodeRender};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::cache::load_or_fetch_thumbnail;
use crate::clipboard::copy_to_clipboard;
use crate::config::{AppConfig, LaunchMode};
use crate::cookies::{
    CookieSource, DetectedBrowser, clear_saved_cookie_source, detect_system_browsers,
    is_auth_required_error, is_cookie_read_error, load_saved_cookie_source, save_cookie_source,
    summarize_auth_error, summarize_cookie_read_error,
};
use crate::history::SearchHistory;
use crate::models::{
    DownloadStage, FormatOption, SortMode, Video, format_duration_secs, sanitize_text,
};
use crate::ui::RenderAreas;
use crate::watch_history::{MIN_RESUME_SECS, WatchHistory};
use crate::youtube::{
    DownloadEvent, DownloadKind, FormatFetchResult, YouTubeTarget, fetch_browse_innertube_page,
    fetch_channel_innertube_page, fetch_formats, fetch_playlist_innertube_page,
    fetch_playlist_or_channel_ytdlp, fetch_single_video, parse_youtube_input, probe_auth_required,
    run_download, search_innertube_page, search_ytdlp,
};

pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const DOUBLE_CLICK_MS: u64 = 400;
const FORMAT_PREWARM_DEBOUNCE_MS: u64 = 350;
const MAX_FORMAT_CACHE_ENTRIES: usize = 128;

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
pub enum Continuation {
    Search {
        query: String,
        token: String,
    },
    Browse {
        token: String,
        default_channel: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionPurpose {
    Play,
    Download,
}

#[derive(Debug, Clone)]
pub enum PendingCookieAction {
    Resolution {
        video: Video,
        purpose: ResolutionPurpose,
    },
    Play {
        req: PlaybackRequest,
    },
    Download {
        video: Video,
        kind: DownloadKind,
    },
}

#[derive(Debug)]
pub struct DownloadJob {
    pub id: u64,
    pub video: Video,
    pub kind: DownloadKind,
    pub used_cookies: Option<CookieSource>,
    pub stage: DownloadStage,
    pub cancelling: bool,
    pub finished_msg: Option<(ToastKind, String)>,
    pub last_error: Option<String>,
    pub cancel_tx: Option<oneshot::Sender<()>>,
    pub task: Option<JoinHandle<()>>,
}

impl DownloadJob {
    pub fn is_active(&self) -> bool {
        self.finished_msg.is_none()
    }

    pub fn is_failed(&self) -> bool {
        matches!(self.finished_msg, Some((ToastKind::Err, _)))
    }

    pub fn short_kind_label(&self) -> &str {
        match &self.kind {
            DownloadKind::AudioMp3 => "MP3",
            DownloadKind::Video { label, .. } => label.split("  ·").next().unwrap_or(label),
        }
    }
}

#[derive(Debug)]
pub enum Modal {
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
        task: Option<JoinHandle<()>>,
    },
    Download {
        selected: usize,
    },
    CookieConsent {
        action: PendingCookieAction,
        reason: String,
        error_note: Option<String>,
        browsers: Vec<DetectedBrowser>,
        selected: usize,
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
        image: Option<Arc<DynamicImage>>,
        protocol: Box<StatefulProtocol>,
    },
    ThumbnailFailed {
        video_id: String,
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
    ClipboardDone(Result<&'static str, String>),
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
    pub active_query: String,
    pub search_id: u64,
    pub download_id: u64,
    pub format_req_id: u64,
    pub search_task: Option<JoinHandle<()>>,
    pub load_more_task: Option<JoinHandle<()>>,
    pub is_loading_more: bool,
    pub continuation: Option<Continuation>,
    pub videos: Vec<Video>,
    pub sort_mode: SortMode,
    pub filter_input: String,
    pub filtered: Vec<FilteredEntry>,
    pub selected: usize,
    pub scroll_offset: usize,
    pub list_viewport_height: usize,
    pub preview_thumb_size: Size,
    pub help_max_scroll: usize,
    pub url_start_override: Option<(String, u64)>,
    matcher: Matcher,

    // Mouse double-click tracking
    last_browse_click: Option<(usize, Instant)>,
    last_history_click: Option<(usize, Instant)>,

    // Caches
    pub decoded_images: HashMap<String, Arc<DynamicImage>>,
    pub thumb_protocols: HashMap<String, StatefulProtocol>,
    pub thumbs_in_flight: HashSet<String>,
    pub thumbs_failed: HashSet<String>,
    pub thumbs_dirty: bool,
    thumb_sem: Arc<Semaphore>,
    pub format_cache: HashMap<String, Vec<FormatOption>>,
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
        let watch_history = WatchHistory::load(config.watch_history_file.clone());
        let saved_cookie_source = if config.cookies_disabled {
            None
        } else {
            load_saved_cookie_source(&config.cookie_pref_file)
        };
        let initial_toast = if config.warnings.is_empty() {
            None
        } else {
            Some(Toast {
                kind: ToastKind::Warn,
                message: config.warnings.join(" · "),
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
            active_query: String::new(),
            search_id: 0,
            download_id: 0,
            format_req_id: 0,
            search_task: None,
            load_more_task: None,
            is_loading_more: false,
            continuation: None,
            videos: Vec::new(),
            sort_mode: default_sort,
            filter_input: String::new(),
            filtered: Vec::new(),
            selected: 0,
            scroll_offset: 0,
            list_viewport_height: 20,
            preview_thumb_size: Size::new(40, 18),
            help_max_scroll: 0,
            url_start_override: None,
            matcher: Matcher::new(NucleoConfig::DEFAULT),
            last_browse_click: None,
            last_history_click: None,
            decoded_images: HashMap::new(),
            thumb_protocols: HashMap::new(),
            thumbs_in_flight: HashSet::new(),
            thumbs_failed: HashSet::new(),
            thumbs_dirty: false,
            thumb_sem: Arc::new(Semaphore::new(6)),
            format_cache: HashMap::new(),
            format_prewarm_deadline: None,
            format_prewarm_in_flight: None,
            format_prewarm_attempted: HashSet::new(),
            saved_cookie_source,
            session_cookie_source: None,
            auth_required_videos: HashSet::new(),
            probe_task: None,
            downloads: Vec::new(),
            downloads_unseen_done: false,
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
        SPINNER_FRAMES[self.spinner_tick % SPINNER_FRAMES.len()]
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
                "No downloads yet — press Ctrl+D or Ctrl+A on a video.",
                2,
            );
            return;
        }
        self.downloads_unseen_done = false;
        self.modal = Some(Modal::Download { selected: 0 });
    }

    fn request_quit(&mut self) {
        let active_count = self.active_download_count();
        if active_count > 0 {
            self.modal = Some(Modal::ConfirmQuitDownloads { active_count });
        } else {
            self.should_quit = true;
        }
    }

    pub fn on_tick(&mut self) -> bool {
        let mut changed = false;
        if self.is_searching
            || self.is_loading_more
            || self.probe_task.is_some()
            || !self.thumbs_in_flight.is_empty()
            || self.has_active_downloads()
            || matches!(self.modal, Some(Modal::Resolution { loading: true, .. }))
        {
            self.spinner_tick = self.spinner_tick.wrapping_add(1);
            changed = true;
        }
        if let Some(toast) = &self.toast
            && Instant::now() >= toast.expires_at
        {
            self.toast = None;
            changed = true;
        }
        changed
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

    pub fn open_watch_history(&mut self) {
        if self.watch_history.is_empty() {
            self.set_toast(
                ToastKind::Info,
                "Watch history is empty — play a video first.",
                3,
            );
            return;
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
        self.screen = Screen::Browse;
        self.rebuild_filtered(None);
        self.thumbs_dirty = true;
    }

    fn delete_selected_watch_history(&mut self) {
        if self.browse_source != BrowseSource::WatchHistory {
            return;
        }
        let Some(video) = self.selected_video().cloned() else {
            return;
        };
        let prev_sel = self.selected;
        if self.watch_history.remove(&video.id) {
            self.videos = self.watch_history.to_videos();
            if self.videos.is_empty() {
                self.filtered.clear();
                self.selected = 0;
                self.scroll_offset = 0;
                self.browse_source = BrowseSource::Search(String::new());
                self.open_search_screen();
                self.set_toast(ToastKind::Ok, "Removed last watch history entry.", 2);
            } else {
                self.rebuild_filtered(None);
                self.selected = prev_sel.min(self.filtered.len().saturating_sub(1));
                self.adjust_scroll();
                self.thumbs_dirty = true;
                self.set_toast(
                    ToastKind::Ok,
                    format!("Removed \"{}\" from watch history.", video.title),
                    2,
                );
            }
        }
    }

    /// Called right after `mpv` exits. Records Watch History & resume progress whenever playback
    /// actually occurred, probes for YouTube age-restriction / sign-in requirements on exit code 2,
    /// and surfaces unexpected mpv exit failures cleanly as a toast.
    pub fn on_mpv_exit(&mut self, req: PlaybackRequest, outcome: PlaybackOutcome) {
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
            None => {
                self.set_toast(
                    ToastKind::Err,
                    "Failed to start mpv — verify that mpv is installed and executable.",
                    4,
                );
            }
        }
    }

    fn open_cookie_consent_modal(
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

    /// Returns the history list currently visible on the Search screen.
    /// When navigating history with ↓/↑ (`hist_idx.is_some()`), stays filtered by `saved_draft`
    /// so the list doesn't collapse while stepping through items.
    pub fn visible_history(&self) -> Vec<String> {
        let filter_src = if self.hist_idx.is_some() {
            self.saved_draft.as_str()
        } else {
            self.search_input.as_str()
        };
        let filter_lower = filter_src.trim().to_lowercase();
        self.history
            .entries()
            .iter()
            .filter(|e| filter_lower.is_empty() || e.to_lowercase().contains(&filter_lower))
            .cloned()
            .collect()
    }

    pub fn adjust_history_scroll(&mut self, total: usize) {
        let vh = self.hist_viewport_height.max(1);
        if let Some(sel) = self.hist_idx {
            if sel < self.hist_scroll_offset {
                self.hist_scroll_offset = sel;
            } else if sel >= self.hist_scroll_offset + vh {
                self.hist_scroll_offset = sel + 1 - vh;
            }
        }
        if total <= vh {
            self.hist_scroll_offset = 0;
        } else {
            let max_scroll = total - vh;
            self.hist_scroll_offset = self.hist_scroll_offset.min(max_scroll);
        }
    }

    pub fn ghost_suggestion(&self) -> Option<(String, String)> {
        if self.hist_idx.is_some() {
            return None;
        }
        let char_len = self.search_input.chars().count();
        if self.search_cursor != char_len || self.search_input.is_empty() {
            return None;
        }
        self.history.suggest(&self.search_input)
    }

    pub fn selected_video(&self) -> Option<&Video> {
        let entry = self.filtered.get(self.selected)?;
        self.videos.get(entry.video_idx)
    }

    pub fn current_thumbnail_protocol_mut(&mut self) -> Option<&mut StatefulProtocol> {
        let id = self.selected_video()?.id.clone();
        self.thumb_protocols.get_mut(&id)
    }

    /// Called after returning from `mpv`: Kitty's graphics memory was cleared via `a=d,d=A`,
    /// so we rebuild `StatefulProtocol`s cleanly from our in-RAM `DynamicImage` cache.
    pub fn reset_protocols_after_mpv(&mut self) {
        self.thumb_protocols.clear();
        self.thumbs_dirty = true;
        self.flush_thumbnail_prefetch();
    }

    fn reset_browse_session_cache(&mut self) {
        self.abort_format_prewarm();
        self.format_prewarm_attempted.clear();
        self.filter_input.clear();
        self.url_start_override = None;
        self.last_browse_click = None;
        self.decoded_images.clear();
        self.thumb_protocols.clear();
        self.thumbs_in_flight.clear();
        self.thumbs_failed.clear();
        self.thumbs_dirty = false;
    }

    pub fn start_search(&mut self, query: String) {
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            return;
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

        self.history.add(&trimmed);
        self.search_id = self.search_id.wrapping_add(1);
        let sid = self.search_id;

        self.is_searching = true;
        self.is_loading_more = false;
        self.search_error = None;
        self.hist_idx = None;
        self.hist_scroll_offset = 0;
        self.saved_draft.clear();

        let client = self.http_client.clone();
        let tx = self.tx.clone();
        let force_ytdlp = self.config.force_ytdlp_search;
        let js_args = self.config.ytdlp_js_args.clone();
        // Keep public URL/playlist/channel fetches cookie-free unless cookies were explicitly configured
        let explicit_cookies = self.config.explicit_cookies.clone();

        if let Some(target) = parse_youtube_input(&trimmed) {
            match target {
                YouTubeTarget::Video {
                    video_id,
                    start_secs,
                } => {
                    self.loading_label = "Loading video...".to_string();
                    self.search_task = Some(tokio::spawn(async move {
                        match fetch_single_video(
                            &client,
                            &video_id,
                            force_ytdlp,
                            &js_args,
                            explicit_cookies.as_ref(),
                        )
                        .await
                        {
                            Ok(video) => {
                                let _ = tx.send(AppMessage::DirectVideoLoaded {
                                    search_id: sid,
                                    video: Box::new(video),
                                    start_secs,
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppMessage::SearchFailed {
                                    search_id: sid,
                                    error: err,
                                });
                            }
                        }
                    }));
                    return;
                }
                YouTubeTarget::Playlist {
                    list_id,
                    focus_video_id,
                    start_secs,
                } => {
                    self.loading_label = "Loading playlist...".to_string();
                    let playlist_url = format!("https://www.youtube.com/playlist?list={list_id}");
                    self.search_task = Some(tokio::spawn(async move {
                        if !force_ytdlp
                            && let Ok(page) =
                                fetch_playlist_innertube_page(&client, Some(&list_id), None, 0)
                                    .await
                            && !page.videos.is_empty()
                        {
                            let title = page.title.unwrap_or_else(|| list_id.clone());
                            let cont = page.continuation.map(|token| Continuation::Browse {
                                token,
                                default_channel: None,
                            });
                            let _ = tx.send(AppMessage::PlaylistLoaded {
                                search_id: sid,
                                source: BrowseSource::Playlist(title),
                                videos: page.videos,
                                continuation: cont,
                                focus_video_id,
                                start_secs,
                            });
                            return;
                        }

                        match fetch_playlist_or_channel_ytdlp(
                            &playlist_url,
                            &js_args,
                            explicit_cookies.as_ref(),
                        )
                        .await
                        {
                            Ok((title, videos)) if !videos.is_empty() => {
                                let _ = tx.send(AppMessage::PlaylistLoaded {
                                    search_id: sid,
                                    source: BrowseSource::Playlist(
                                        title.unwrap_or_else(|| list_id.clone()),
                                    ),
                                    videos,
                                    continuation: None,
                                    focus_video_id,
                                    start_secs,
                                });
                            }
                            Ok(_) => {
                                let _ = tx.send(AppMessage::SearchFailed {
                                    search_id: sid,
                                    error: "Playlist is empty or private.".into(),
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppMessage::SearchFailed {
                                    search_id: sid,
                                    error: err,
                                });
                            }
                        }
                    }));
                    return;
                }
                YouTubeTarget::Channel { url, label } => {
                    self.loading_label = format!("Loading channel {label}...");
                    let tab_suffix = if url.ends_with("/shorts") {
                        " · Shorts"
                    } else if url.ends_with("/streams") {
                        " · Live"
                    } else {
                        ""
                    };
                    self.search_task = Some(tokio::spawn(async move {
                        if !force_ytdlp
                            && let Ok(page) =
                                fetch_channel_innertube_page(&client, &url, &label, 0).await
                            && !page.videos.is_empty()
                        {
                            let ch_name = page.title.unwrap_or_else(|| label.clone());
                            let cont = page.continuation.map(|token| Continuation::Browse {
                                token,
                                default_channel: Some(ch_name.clone()),
                            });
                            let _ = tx.send(AppMessage::PlaylistLoaded {
                                search_id: sid,
                                source: BrowseSource::Channel(format!("{ch_name}{tab_suffix}")),
                                videos: page.videos,
                                continuation: cont,
                                focus_video_id: None,
                                start_secs: None,
                            });
                            return;
                        }

                        match fetch_playlist_or_channel_ytdlp(
                            &url,
                            &js_args,
                            explicit_cookies.as_ref(),
                        )
                        .await
                        {
                            Ok((title, videos)) if !videos.is_empty() => {
                                let _ = tx.send(AppMessage::PlaylistLoaded {
                                    search_id: sid,
                                    source: BrowseSource::Channel(title.unwrap_or(label)),
                                    videos,
                                    continuation: None,
                                    focus_video_id: None,
                                    start_secs: None,
                                });
                            }
                            Ok(_) => {
                                let _ = tx.send(AppMessage::SearchFailed {
                                    search_id: sid,
                                    error: format!("No videos found for {label}."),
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppMessage::SearchFailed {
                                    search_id: sid,
                                    error: err,
                                });
                            }
                        }
                    }));
                    return;
                }
            }
        }

        self.loading_label = format!("Searching \"{trimmed}\"...");

        self.search_task = Some(tokio::spawn(async move {
            if !force_ytdlp {
                match search_innertube_page(&client, &trimmed, None, 0).await {
                    Ok(page1) if page1.videos.is_empty() => {
                        let _ = tx.send(AppMessage::SearchFailed {
                            search_id: sid,
                            error: format!("No results for \"{trimmed}\"."),
                        });
                        return;
                    }
                    Ok(page1) => {
                        let mut rank_offset = page1.videos.len();
                        let mut next_tok = page1.continuation.clone();
                        let has_more = next_tok.is_some();
                        let cont1 = page1.continuation.map(|token| Continuation::Search {
                            query: trimmed.clone(),
                            token,
                        });
                        let _ = tx.send(AppMessage::SearchPageLoaded {
                            search_id: sid,
                            query: Some(trimmed.clone()),
                            videos: page1.videos,
                            continuation: cont1,
                            is_first_page: true,
                            more_auto_pages: has_more,
                        });

                        // Auto-stream up to 2 more pages (~50 results total) over the warm HTTP/2 connection
                        for page_idx in 0..2 {
                            let Some(tok) = next_tok.take() else {
                                break;
                            };
                            match search_innertube_page(&client, &trimmed, Some(&tok), rank_offset)
                                .await
                            {
                                Ok(page) if !page.videos.is_empty() => {
                                    rank_offset += page.videos.len();
                                    next_tok = page.continuation.clone();
                                    let still_more = page_idx == 0 && next_tok.is_some();
                                    let cont_next =
                                        page.continuation.map(|token| Continuation::Search {
                                            query: trimmed.clone(),
                                            token,
                                        });
                                    let _ = tx.send(AppMessage::SearchPageLoaded {
                                        search_id: sid,
                                        query: None,
                                        videos: page.videos,
                                        continuation: cont_next,
                                        is_first_page: false,
                                        more_auto_pages: still_more,
                                    });
                                }
                                _ => break,
                            }
                        }

                        let _ = tx.send(AppMessage::SearchAutoDone { search_id: sid });
                        return;
                    }
                    Err(_) => {
                        // Transparent fallback to yt-dlp on network/schema error
                    }
                }
            }

            match search_ytdlp(&trimmed, &js_args).await {
                Ok(videos) if !videos.is_empty() => {
                    let _ = tx.send(AppMessage::SearchPageLoaded {
                        search_id: sid,
                        query: Some(trimmed),
                        videos,
                        continuation: None,
                        is_first_page: true,
                        more_auto_pages: false,
                    });
                    let _ = tx.send(AppMessage::SearchAutoDone { search_id: sid });
                }
                Ok(_) => {
                    let _ = tx.send(AppMessage::SearchFailed {
                        search_id: sid,
                        error: format!("No results for \"{trimmed}\"."),
                    });
                }
                Err(err) => {
                    let _ = tx.send(AppMessage::SearchFailed {
                        search_id: sid,
                        error: err,
                    });
                }
            }
        }));
    }

    pub fn load_more_results(&mut self, manual: bool) {
        if self.is_loading_more || self.is_searching {
            return;
        }
        let Some(cont) = self.continuation.clone() else {
            if manual {
                self.set_toast(ToastKind::Info, "No more results to load.", 2);
            }
            return;
        };

        if let Some(handle) = self.load_more_task.take() {
            handle.abort();
        }

        self.is_loading_more = true;
        let sid = self.search_id;
        let rank_offset = self.videos.len();
        let client = self.http_client.clone();
        let tx = self.tx.clone();

        self.load_more_task = Some(tokio::spawn(async move {
            match cont {
                Continuation::Search { query, token } => {
                    match search_innertube_page(&client, &query, Some(&token), rank_offset).await {
                        Ok(page) if !page.videos.is_empty() => {
                            let next = page
                                .continuation
                                .map(|tok| Continuation::Search { query, token: tok });
                            let _ = tx.send(AppMessage::SearchPageLoaded {
                                search_id: sid,
                                query: None,
                                videos: page.videos,
                                continuation: next,
                                is_first_page: false,
                                more_auto_pages: false,
                            });
                        }
                        Ok(_) => {
                            let _ = tx.send(AppMessage::LoadMoreEnded {
                                search_id: sid,
                                exhausted: true,
                                error: None,
                                manual,
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(AppMessage::LoadMoreEnded {
                                search_id: sid,
                                exhausted: false,
                                error: Some(err),
                                manual,
                            });
                        }
                    }
                }
                Continuation::Browse {
                    token,
                    default_channel,
                } => {
                    match fetch_browse_innertube_page(
                        &client,
                        None,
                        Some(&token),
                        rank_offset,
                        default_channel.as_deref(),
                    )
                    .await
                    {
                        Ok(page) if !page.videos.is_empty() => {
                            let next = page.continuation.map(|tok| Continuation::Browse {
                                token: tok,
                                default_channel,
                            });
                            let _ = tx.send(AppMessage::SearchPageLoaded {
                                search_id: sid,
                                query: None,
                                videos: page.videos,
                                continuation: next,
                                is_first_page: false,
                                more_auto_pages: false,
                            });
                        }
                        Ok(_) => {
                            let _ = tx.send(AppMessage::LoadMoreEnded {
                                search_id: sid,
                                exhausted: true,
                                error: None,
                                manual,
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(AppMessage::LoadMoreEnded {
                                search_id: sid,
                                exhausted: false,
                                error: Some(err),
                                manual,
                            });
                        }
                    }
                }
            }
        }));
    }

    pub fn handle_message(&mut self, msg: AppMessage) {
        match msg {
            AppMessage::SearchPageLoaded {
                search_id,
                query,
                videos,
                continuation,
                is_first_page,
                more_auto_pages,
            } => {
                if search_id != self.search_id {
                    return;
                }
                if is_first_page {
                    self.is_searching = false;
                    self.reset_browse_session_cache();
                    if let Some(q) = query {
                        self.browse_source = BrowseSource::Search(q.clone());
                        self.active_query = q;
                        self.sort_mode = self.config.default_sort;
                    }
                    let mut seen_ids = HashSet::with_capacity(videos.len());
                    self.videos.clear();
                    for mut v in videos {
                        if seen_ids.insert(v.id.clone()) {
                            v.relevance_rank = self.videos.len();
                            self.videos.push(v);
                        }
                    }
                    self.continuation = continuation;
                    self.is_loading_more = more_auto_pages;
                    self.selected = 0;
                    self.scroll_offset = 0;
                    self.screen = Screen::Browse;
                    self.rebuild_filtered(None);
                    self.thumbs_dirty = true;
                } else {
                    let keep_id = self.selected_video().map(|v| v.id.clone());
                    let mut existing_ids: HashSet<String> =
                        self.videos.iter().map(|v| v.id.clone()).collect();
                    for mut v in videos {
                        if existing_ids.insert(v.id.clone()) {
                            v.relevance_rank = self.videos.len();
                            self.videos.push(v);
                        }
                    }
                    self.continuation = continuation;
                    self.is_loading_more = more_auto_pages;
                    self.rebuild_filtered(keep_id.as_deref());
                    self.thumbs_dirty = true;
                }
            }
            AppMessage::DirectVideoLoaded {
                search_id,
                video,
                start_secs,
            } => {
                if search_id != self.search_id {
                    return;
                }
                let video = *video;
                self.is_searching = false;
                self.is_loading_more = false;
                self.reset_browse_session_cache();
                self.continuation = None;
                self.browse_source = BrowseSource::DirectVideo(video.title.clone());
                self.active_query = video.title.clone();
                self.sort_mode = SortMode::Relevance;
                if let Some(secs) = start_secs {
                    self.url_start_override = Some((video.id.clone(), secs));
                }
                self.videos = vec![video];
                self.selected = 0;
                self.scroll_offset = 0;
                self.screen = Screen::Browse;
                self.rebuild_filtered(None);
                self.thumbs_dirty = true;
                self.trigger_primary_action();
            }
            AppMessage::PlaylistLoaded {
                search_id,
                source,
                videos,
                continuation,
                focus_video_id,
                start_secs,
            } => {
                if search_id != self.search_id {
                    return;
                }
                self.is_searching = false;
                self.is_loading_more = false;
                self.reset_browse_session_cache();
                self.active_query = match &source {
                    BrowseSource::Playlist(title)
                    | BrowseSource::Channel(title)
                    | BrowseSource::Search(title)
                    | BrowseSource::DirectVideo(title) => title.clone(),
                    BrowseSource::WatchHistory => "Watch History".to_string(),
                };
                self.browse_source = source;
                self.sort_mode = SortMode::Relevance; // Preserve playlist / channel order by default
                self.videos = videos;
                self.continuation = continuation;
                if let (Some(fid), Some(secs)) = (&focus_video_id, start_secs) {
                    self.url_start_override = Some((fid.clone(), secs));
                }
                self.selected = 0;
                self.scroll_offset = 0;
                self.screen = Screen::Browse;
                self.rebuild_filtered(focus_video_id.as_deref());
                self.thumbs_dirty = true;
            }
            AppMessage::SearchAutoDone { search_id } => {
                if search_id == self.search_id {
                    self.is_loading_more = false;
                }
            }
            AppMessage::LoadMoreEnded {
                search_id,
                exhausted,
                error,
                manual,
            } => {
                if search_id != self.search_id {
                    return;
                }
                self.is_loading_more = false;
                self.load_more_task = None;
                if exhausted {
                    self.continuation = None;
                    if manual {
                        self.set_toast(ToastKind::Info, "No more results to load.", 2);
                    }
                } else if let Some(err) = error
                    && manual
                {
                    self.set_toast(ToastKind::Warn, format!("Failed to load more: {err}"), 3);
                }
            }
            AppMessage::SearchFailed { search_id, error } => {
                if search_id != self.search_id {
                    return;
                }
                self.is_searching = false;
                self.is_loading_more = false;
                self.search_error = Some(error.clone());
                self.set_toast(ToastKind::Err, error, 4);
            }
            AppMessage::ThumbnailReady {
                video_id,
                image,
                protocol,
            } => {
                self.thumbs_in_flight.remove(&video_id);
                self.thumbs_failed.remove(&video_id);
                // Ignore stale thumbnail from a previous search
                if self.videos.iter().any(|v| v.id == video_id) {
                    if let Some(img) = image {
                        self.decoded_images.insert(video_id.clone(), img);
                    }
                    self.thumb_protocols.insert(video_id, *protocol);
                    self.evict_distant_thumbs();
                }
            }
            AppMessage::ThumbnailFailed { video_id } => {
                self.thumbs_in_flight.remove(&video_id);
                self.thumbs_failed.insert(video_id);
            }
            AppMessage::FormatsLoaded {
                req_id,
                video_id,
                result,
                tried_cookies,
            } => {
                if self
                    .format_prewarm_in_flight
                    .as_ref()
                    .is_some_and(|f| f.req_id == req_id)
                {
                    self.format_prewarm_in_flight = None;
                }
                let is_matching_modal = matches!(
                    &self.modal,
                    Some(Modal::Resolution {
                        req_id: active_req_id,
                        video,
                        ..
                    }) if *active_req_id == req_id && video.id == video_id
                );

                match result {
                    FormatFetchResult::Ok(options) => {
                        if tried_cookies.is_some() {
                            self.auth_required_videos.insert(video_id.clone());
                        }
                        // Only cache successful multi-option lookups so transient errors don't stick
                        if options.len() > 1 {
                            if self.format_cache.len() >= MAX_FORMAT_CACHE_ENTRIES
                                && !self.format_cache.contains_key(&video_id)
                            {
                                self.format_cache.clear();
                            }
                            self.format_cache.insert(video_id.clone(), options.clone());
                        }
                        let prepend_audio = self.config.mode == LaunchMode::Audio;
                        if let Some(Modal::Resolution {
                            req_id: active_req_id,
                            video,
                            purpose,
                            loading,
                            used_cookies,
                            options: modal_opts,
                            selected,
                            task,
                            ..
                        }) = &mut self.modal
                            && *active_req_id == req_id
                            && video.id == video_id
                        {
                            *loading = false;
                            *used_cookies = tried_cookies;
                            if prepend_audio && *purpose == ResolutionPurpose::Play {
                                let mut with_audio = Vec::with_capacity(options.len() + 1);
                                with_audio.push(FormatOption::audio_only());
                                with_audio.extend(options);
                                *modal_opts = with_audio;
                            } else {
                                *modal_opts = options;
                            }
                            if *selected >= modal_opts.len() {
                                *selected = 0;
                            }
                            *task = None;
                        }
                    }
                    FormatFetchResult::AuthRequired { reason } => {
                        self.auth_required_videos.insert(video_id.clone());
                        if !is_matching_modal {
                            return;
                        }
                        let Some(Modal::Resolution { video, purpose, .. }) = self.modal.take()
                        else {
                            return;
                        };
                        if self.config.cookies_disabled {
                            self.set_toast(
                                ToastKind::Err,
                                format!("{reason} (--no-cookies is active)"),
                                4,
                            );
                        } else if tried_cookies.is_none()
                            && let Some(src) = self.effective_smart_cookie()
                        {
                            let msg = format!(
                                "Age-restricted — retrying with {} cookies...",
                                src.display_label()
                            );
                            self.open_resolution_modal_with_cookies(
                                video,
                                purpose,
                                Some(src),
                                Some(msg),
                            );
                        } else {
                            let error_note = tried_cookies.map(|tried| {
                                format!(
                                    "{} cookies were rejected (not signed in / unverified age). Try another browser.",
                                    tried.display_label()
                                )
                            });
                            self.open_cookie_consent_modal(
                                PendingCookieAction::Resolution { video, purpose },
                                reason,
                                error_note,
                            );
                        }
                    }
                    FormatFetchResult::CookieReadFailed { reason } => {
                        if !is_matching_modal {
                            return;
                        }
                        let Some(Modal::Resolution { video, purpose, .. }) = self.modal.take()
                        else {
                            return;
                        };
                        if self.config.cookies_disabled {
                            self.set_toast(ToastKind::Err, reason, 4);
                        } else {
                            self.open_cookie_consent_modal(
                                PendingCookieAction::Resolution { video, purpose },
                                "This video requires signed-in browser cookies.".to_string(),
                                Some(reason),
                            );
                        }
                    }
                    FormatFetchResult::Failed { reason } => {
                        if !is_matching_modal {
                            return;
                        }
                        if let Some(Modal::Resolution { loading, task, .. }) = &mut self.modal {
                            *loading = false;
                            *task = None;
                        }
                        self.set_toast(ToastKind::Warn, reason, 4);
                    }
                }
            }
            AppMessage::PlaybackAuthProbe { req, reason } => {
                let mut req = *req;
                self.probe_task = None;
                // Never hijack an active modal or Search screen if user already moved on
                if self.modal.is_some() || self.screen != Screen::Browse {
                    return;
                }
                let Some(reason) = reason else {
                    self.set_toast(
                        ToastKind::Err,
                        "Playback failed (video unavailable or network error).",
                        3,
                    );
                    return;
                };
                self.auth_required_videos.insert(req.video.id.clone());
                if self.config.cookies_disabled {
                    self.set_toast(
                        ToastKind::Err,
                        format!("{reason} (--no-cookies is active)"),
                        4,
                    );
                    return;
                }
                if let Some(src) = self.effective_smart_cookie() {
                    let lbl = src.display_label();
                    req.cookie_source = Some(src);
                    self.pending_playback = Some(req);
                    self.set_toast(
                        ToastKind::Info,
                        format!("Age-restricted — retrying playback with {lbl} cookies..."),
                        3,
                    );
                } else {
                    self.open_cookie_consent_modal(PendingCookieAction::Play { req }, reason, None);
                }
            }
            AppMessage::Download { download_id, event } => {
                let mut dl_cookie_retry: Option<(usize, Video, DownloadKind, CookieSource)> = None;
                let mut dl_cookie_prompt: Option<(
                    usize,
                    Video,
                    DownloadKind,
                    String,
                    Option<String>,
                )> = None;
                let mut bg_toast: Option<(ToastKind, String, u64)> = None;
                let modal_open = matches!(self.modal, Some(Modal::Download { .. }));
                let dl_dir = self.config.display_download_dir();
                let cookies_disabled = self.config.cookies_disabled;
                let smart_cookie = self.effective_smart_cookie();

                if let Some(pos) = self.downloads.iter().position(|j| j.id == download_id) {
                    let job = &mut self.downloads[pos];
                    let is_audio = matches!(job.kind, DownloadKind::AudioMp3);
                    match event {
                        DownloadEvent::Progress(s) => {
                            job.stage = s;
                        }
                        DownloadEvent::ErrorLine(e) => {
                            // Preserve an earlier cookie-decryption warning so downstream age-gate errors don't mask it
                            let keep_existing =
                                job.last_error.as_deref().is_some_and(is_cookie_read_error)
                                    && !is_cookie_read_error(&e);
                            if !keep_existing {
                                job.last_error = Some(e);
                            }
                        }
                        DownloadEvent::Finished {
                            exit_code,
                            saved_name,
                        } => {
                            job.cancel_tx = None;
                            job.task = None;
                            job.cancelling = false;
                            if exit_code == 0 {
                                let label = match (is_audio, saved_name) {
                                    (true, Some(name)) => format!("Saved: {name} → {dl_dir}"),
                                    (false, Some(name)) => format!("Saved: {name} → {dl_dir}"),
                                    (true, None) => format!("Audio download complete → {dl_dir}"),
                                    (false, None) => format!("Download complete → {dl_dir}"),
                                };
                                job.finished_msg = Some((ToastKind::Ok, label.clone()));
                                if !modal_open {
                                    self.downloads_unseen_done = true;
                                    bg_toast = Some((ToastKind::Ok, label, 4));
                                }
                            } else {
                                let err_str = job.last_error.as_deref().unwrap_or("");
                                if !cookies_disabled
                                    && job.used_cookies.is_none()
                                    && is_auth_required_error(err_str)
                                {
                                    self.auth_required_videos.insert(job.video.id.clone());
                                    if let Some(src) = smart_cookie {
                                        dl_cookie_retry =
                                            Some((pos, job.video.clone(), job.kind.clone(), src));
                                    } else {
                                        dl_cookie_prompt = Some((
                                            pos,
                                            job.video.clone(),
                                            job.kind.clone(),
                                            summarize_auth_error(err_str),
                                            None,
                                        ));
                                    }
                                } else if !cookies_disabled
                                    && let Some(tried) = job.used_cookies.clone()
                                    && (is_cookie_read_error(err_str)
                                        || is_auth_required_error(err_str))
                                {
                                    let note = if is_cookie_read_error(err_str) {
                                        summarize_cookie_read_error(err_str, &tried.display_label())
                                    } else {
                                        format!(
                                            "{} cookies were rejected (not signed in / unverified age). Try another browser.",
                                            tried.display_label()
                                        )
                                    };
                                    dl_cookie_prompt = Some((
                                        pos,
                                        job.video.clone(),
                                        job.kind.clone(),
                                        "This video requires signed-in browser cookies."
                                            .to_string(),
                                        Some(note),
                                    ));
                                } else {
                                    let label = if is_audio {
                                        format!("Audio download failed (exit: {exit_code}).")
                                    } else {
                                        format!("Download failed (exit: {exit_code}).")
                                    };
                                    job.finished_msg = Some((ToastKind::Err, label));
                                    if !modal_open {
                                        self.downloads_unseen_done = true;
                                        bg_toast = Some((
                                            ToastKind::Err,
                                            format!(
                                                "Download failed: {} (Ctrl+T for details)",
                                                job.video.title
                                            ),
                                            5,
                                        ));
                                    }
                                }
                            }
                        }
                        DownloadEvent::Cancelled => {
                            job.cancel_tx = None;
                            job.task = None;
                            job.cancelling = false;
                            let label = if is_audio {
                                "Audio download cancelled. Partial files removed.".to_string()
                            } else {
                                "Download cancelled. Partial files removed.".to_string()
                            };
                            job.finished_msg = Some((ToastKind::Warn, label.clone()));
                            if !modal_open {
                                bg_toast = Some((ToastKind::Warn, label, 3));
                            }
                        }
                        DownloadEvent::SpawnFailed(e) => {
                            job.cancel_tx = None;
                            job.task = None;
                            job.cancelling = false;
                            job.finished_msg = Some((ToastKind::Err, e.clone()));
                            if !modal_open {
                                self.downloads_unseen_done = true;
                                bg_toast = Some((ToastKind::Err, e, 4));
                            }
                        }
                    }
                }

                if let Some((pos, video, kind, src)) = dl_cookie_retry {
                    if pos < self.downloads.len() {
                        self.downloads.remove(pos);
                    }
                    let lbl = src.display_label();
                    self.start_download_with_cookies(video, kind, Some(src), modal_open);
                    self.set_toast(
                        ToastKind::Info,
                        format!("Age-restricted — retrying download with {lbl} cookies..."),
                        3,
                    );
                } else if let Some((pos, video, kind, reason, error_note)) = dl_cookie_prompt {
                    if self.modal.is_none() || modal_open {
                        if pos < self.downloads.len() {
                            self.downloads.remove(pos);
                        }
                        self.open_cookie_consent_modal(
                            PendingCookieAction::Download { video, kind },
                            reason,
                            error_note,
                        );
                    } else if let Some(job) = self.downloads.get_mut(pos) {
                        let title = job.video.title.clone();
                        job.finished_msg = Some((
                            ToastKind::Err,
                            "Requires browser cookies — retry download from Browse.".to_string(),
                        ));
                        self.downloads_unseen_done = true;
                        self.set_toast(
                            ToastKind::Warn,
                            format!("Download needs cookies: {title} (Ctrl+T)"),
                            4,
                        );
                    }
                } else if let Some((kind, msg, secs)) = bg_toast {
                    self.set_toast(kind, msg, secs);
                }

                // Keep ConfirmQuitDownloads count fresh (or auto-dismiss once all downloads finish)
                if matches!(self.modal, Some(Modal::ConfirmQuitDownloads { .. })) {
                    let live = self.active_download_count();
                    if live == 0 {
                        self.modal = None;
                    } else if let Some(Modal::ConfirmQuitDownloads { active_count }) =
                        &mut self.modal
                    {
                        *active_count = live;
                    }
                }
            }
            AppMessage::ClipboardDone(res) => match res {
                Ok("OSC 52") => {
                    self.set_toast(ToastKind::Ok, "URL copied via OSC 52.", 2);
                }
                Ok(_) => {
                    self.set_toast(ToastKind::Ok, "URL copied to clipboard.", 2);
                }
                Err(e) => {
                    self.set_toast(ToastKind::Err, e, 3);
                }
            },
        }
    }

    pub fn rebuild_filtered(&mut self, preserve_video_id: Option<&str>) {
        // 1. Build sorted index list according to sort_mode
        let mut indices: Vec<usize> = (0..self.videos.len()).collect();
        match self.sort_mode {
            SortMode::Newest => {
                indices.sort_by(|&a, &b| {
                    let ta = self.videos[a].upload_ts.unwrap_or(0);
                    let tb = self.videos[b].upload_ts.unwrap_or(0);
                    tb.cmp(&ta).then_with(|| {
                        self.videos[a]
                            .relevance_rank
                            .cmp(&self.videos[b].relevance_rank)
                    })
                });
            }
            SortMode::Relevance => {
                indices.sort_by_key(|&i| self.videos[i].relevance_rank);
            }
            SortMode::Views => {
                indices.sort_by(|&a, &b| {
                    let va = self.videos[a].view_count.unwrap_or(0);
                    let vb = self.videos[b].view_count.unwrap_or(0);
                    vb.cmp(&va).then_with(|| {
                        self.videos[a]
                            .relevance_rank
                            .cmp(&self.videos[b].relevance_rank)
                    })
                });
            }
        }

        // 2. Apply live fuzzy filter via nucleo-matcher if filter_input is non-empty
        let query = self.filter_input.trim();
        if query.is_empty() {
            self.filtered = indices
                .into_iter()
                .map(|video_idx| FilteredEntry {
                    video_idx,
                    title_match_indices: Vec::new(),
                })
                .collect();
        } else {
            let pattern = Pattern::new(
                query,
                CaseMatching::Ignore,
                Normalization::Smart,
                AtomKind::Fuzzy,
            );
            let mut scored: Vec<(u32, usize, FilteredEntry)> = Vec::new();
            let mut buf = Vec::new();
            let mut combined = String::new();

            for (pos, idx) in indices.into_iter().enumerate() {
                let v = &self.videos[idx];
                let mut title_indices = Vec::new();
                buf.clear();
                let title_haystack = Utf32Str::new(&v.title, &mut buf);
                let title_score =
                    pattern.indices(title_haystack, &mut self.matcher, &mut title_indices);

                if let Some(score) = title_score {
                    title_indices.sort_unstable();
                    title_indices.dedup();
                    scored.push((
                        score.saturating_add(100),
                        pos,
                        FilteredEntry {
                            video_idx: idx,
                            title_match_indices: title_indices,
                        },
                    ));
                } else {
                    combined.clear();
                    combined.reserve(v.title.len() + 1 + v.channel.len());
                    combined.push_str(&v.title);
                    combined.push(' ');
                    combined.push_str(&v.channel);
                    buf.clear();
                    let hay = Utf32Str::new(&combined, &mut buf);
                    if let Some(score) = pattern.score(hay, &mut self.matcher) {
                        scored.push((
                            score,
                            pos,
                            FilteredEntry {
                                video_idx: idx,
                                title_match_indices: Vec::new(),
                            },
                        ));
                    }
                }
            }

            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            self.filtered = scored.into_iter().map(|(_, _, entry)| entry).collect();
        }

        self.last_browse_click = None;

        // 3. Restore selection cleanly (reset to top match when user edits fuzzy filter)
        if let Some(target_id) = preserve_video_id {
            if let Some(new_pos) = self
                .filtered
                .iter()
                .position(|e| self.videos[e.video_idx].id == target_id)
            {
                self.selected = new_pos;
            } else {
                self.selected = self.selected.min(self.filtered.len().saturating_sub(1));
            }
        } else {
            self.selected = 0;
        }
        self.adjust_scroll();
    }

    /// Cap in-RAM decoded thumbnail buffers (~48 entries) while keeping entries near `selected`
    /// hot for zero-flicker scrolling and instant rebuild after returning from `mpv`.
    fn evict_distant_thumbs(&mut self) {
        const MAX_RAM_THUMBS: usize = 48;
        if self.decoded_images.len() <= MAX_RAM_THUMBS {
            return;
        }
        let keep_lo = self.selected.saturating_sub(12);
        let keep_hi = (self.selected + 24).min(self.filtered.len());
        let mut keep_ids: HashSet<String> = HashSet::with_capacity(keep_hi.saturating_sub(keep_lo));
        for entry in self.filtered.get(keep_lo..keep_hi).unwrap_or(&[]) {
            if let Some(v) = self.videos.get(entry.video_idx) {
                keep_ids.insert(v.id.clone());
            }
        }
        self.decoded_images.retain(|id, _| keep_ids.contains(id));
        self.thumb_protocols.retain(|id, _| keep_ids.contains(id));
    }

    pub fn adjust_scroll(&mut self) {
        let vh = self.list_viewport_height.max(1);
        if self.selected < self.scroll_offset {
            self.scroll_offset = self.selected;
        } else if self.selected >= self.scroll_offset + vh {
            self.scroll_offset = self.selected + 1 - vh;
        }
        if self.filtered.len() <= vh {
            self.scroll_offset = 0;
        } else {
            let max_scroll = self.filtered.len() - vh;
            self.scroll_offset = self.scroll_offset.min(max_scroll);
        }
    }

    /// Coalesced thumbnail prefetching: called once per frame after draining input bursts
    /// so rapid key-repeat scrolling stays locked at 120 FPS without spawning wasted downloads.
    pub fn flush_thumbnail_prefetch(&mut self) {
        if !self.thumbs_dirty {
            return;
        }
        self.thumbs_dirty = false;
        if self.screen != Screen::Browse || self.filtered.is_empty() {
            return;
        }

        let len = self.filtered.len();
        let cur = self.selected;
        let mut order = Vec::with_capacity(12);
        order.push(cur);
        for d in 1..=8usize {
            if cur + d < len {
                order.push(cur + d);
            }
            if d <= 3 && cur >= d {
                order.push(cur - d);
            }
        }

        for pos in order {
            let v_idx = self.filtered[pos].video_idx;
            let video = &self.videos[v_idx];
            let vid = video.id.clone();

            if self.thumb_protocols.contains_key(&vid) || self.thumbs_in_flight.contains(&vid) {
                continue;
            }

            // Fast path: already decoded in RAM (e.g. after returning from mpv) — O(1) Arc clone
            if let Some(img) = self.decoded_images.get(&vid).cloned() {
                self.thumbs_in_flight.insert(vid.clone());
                let picker = self.picker.clone();
                let target_size = self.preview_thumb_size;
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let vid_encode = vid.clone();
                    let encoded = tokio::task::spawn_blocking(move || {
                        let mut proto = picker.new_resize_protocol((*img).clone());
                        if target_size.width >= 4
                            && target_size.height >= 2
                            && let Some(sz) = proto.needs_resize(&Resize::Fit(None), target_size)
                        {
                            proto.resize_encode(&Resize::Fit(None), sz);
                        }
                        proto
                    })
                    .await;
                    if let Ok(protocol) = encoded {
                        let _ = tx.send(AppMessage::ThumbnailReady {
                            video_id: vid_encode,
                            image: None,
                            protocol: Box::new(protocol),
                        });
                    } else {
                        let _ = tx.send(AppMessage::ThumbnailFailed { video_id: vid });
                    }
                });
                continue;
            }

            if self.thumbs_failed.contains(&vid) {
                continue;
            }
            let Some(thumb_url) = video.thumb_url.clone() else {
                continue;
            };

            self.thumbs_in_flight.insert(vid.clone());
            let client = self.http_client.clone();
            let cache_dir = self.config.cache_dir.clone();
            let picker = self.picker.clone();
            let target_size = self.preview_thumb_size;
            let tx = self.tx.clone();
            let sem = self.thumb_sem.clone();

            tokio::spawn(async move {
                let _permit = sem.acquire().await.ok();
                match load_or_fetch_thumbnail(client, cache_dir, vid.clone(), thumb_url).await {
                    Some(img) => {
                        let vid_encode = vid.clone();
                        let encoded = tokio::task::spawn_blocking(move || {
                            let mut proto = picker.new_resize_protocol(img.clone());
                            if target_size.width >= 4
                                && target_size.height >= 2
                                && let Some(sz) =
                                    proto.needs_resize(&Resize::Fit(None), target_size)
                            {
                                proto.resize_encode(&Resize::Fit(None), sz);
                            }
                            (Arc::new(img), proto)
                        })
                        .await;
                        if let Ok((image, protocol)) = encoded {
                            let _ = tx.send(AppMessage::ThumbnailReady {
                                video_id: vid_encode,
                                image: Some(image),
                                protocol: Box::new(protocol),
                            });
                        } else {
                            let _ = tx.send(AppMessage::ThumbnailFailed { video_id: vid });
                        }
                    }
                    None => {
                        let _ = tx.send(AppMessage::ThumbnailFailed { video_id: vid });
                    }
                }
            });
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Repeat {
            if self.ignore_repeat_code == Some(key.code) {
                return;
            }
        } else {
            self.ignore_repeat_code = None;
        }

        let had_modal = self.modal.is_some();
        let prev_screen = self.screen;
        let had_filter = !self.filter_input.is_empty();
        let was_searching = self.is_searching;

        self.last_browse_click = None;
        self.last_history_click = None;

        if self.modal.is_some() {
            self.handle_modal_key(key);
        } else {
            match self.screen {
                Screen::Search => self.handle_search_key(key),
                Screen::Browse => self.handle_browse_key(key),
            }
        }

        let closed_modal = had_modal && self.modal.is_none();
        let switched_screen = self.screen != prev_screen;
        let cleared_filter_via_esc =
            key.code == KeyCode::Esc && had_filter && self.filter_input.is_empty();
        let started_search = !was_searching && self.is_searching;
        if closed_modal
            || switched_screen
            || cleared_filter_via_esc
            || started_search
            || self.pending_playback.is_some()
        {
            self.ignore_repeat_code = Some(key.code);
        }
    }

    /// Handle terminal Bracketed Paste atomically so pasting URLs with trailing newlines
    /// or leading `?` never auto-submits or accidentally triggers modal shortcuts.
    pub fn handle_paste(&mut self, raw: &str) -> bool {
        if self.modal.is_some() || (self.screen == Screen::Search && self.is_searching) {
            return false;
        }
        let mut cleaned = sanitize_text(raw);
        // Strip matching shell/markdown wrappers around pasted URLs (`<url>`, `"url"`, `'url'`)
        if cleaned.len() >= 2
            && ((cleaned.starts_with('<') && cleaned.ends_with('>'))
                || (cleaned.starts_with('"') && cleaned.ends_with('"'))
                || (cleaned.starts_with('\'') && cleaned.ends_with('\'')))
        {
            cleaned = cleaned[1..cleaned.len() - 1].trim().to_string();
        }
        if cleaned.is_empty() {
            return false;
        }
        self.last_browse_click = None;
        self.last_history_click = None;
        match self.screen {
            Screen::Search => {
                let byte_idx = char_to_byte_idx(&self.search_input, self.search_cursor);
                self.search_input.insert_str(byte_idx, &cleaned);
                self.search_cursor += cleaned.chars().count();
                self.hist_idx = None;
                self.hist_scroll_offset = 0;
                self.search_error = None;
                true
            }
            Screen::Browse => {
                self.filter_input.push_str(&cleaned);
                self.rebuild_filtered(None);
                self.thumbs_dirty = true;
                true
            }
        }
    }

    pub fn sort_label(&self) -> &'static str {
        match self.sort_mode {
            SortMode::Relevance => match &self.browse_source {
                BrowseSource::Playlist(_) => "Order",
                BrowseSource::Channel(_) => "Order",
                BrowseSource::WatchHistory => "Recent",
                BrowseSource::Search(_) | BrowseSource::DirectVideo(_) => "Relevance",
            },
            other => other.label(),
        }
    }

    /// Returns `true` only if UI state changed (avoids redrawing on MouseMoved!).
    pub fn handle_mouse(&mut self, mouse: MouseEvent, areas: &RenderAreas) -> bool {
        // Handle scroll inside Resolution, CookieConsent & Help modals
        match &mut self.modal {
            Some(Modal::Resolution {
                options, selected, ..
            }) => match mouse.kind {
                MouseEventKind::ScrollDown => {
                    if *selected + 1 < options.len() {
                        *selected += 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::ScrollUp => {
                    if *selected > 0 {
                        *selected -= 1;
                        return true;
                    }
                    return false;
                }
                _ => return false,
            },
            Some(Modal::CookieConsent {
                browsers, selected, ..
            }) => match mouse.kind {
                MouseEventKind::ScrollDown => {
                    if *selected + 1 < browsers.len() {
                        *selected += 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::ScrollUp => {
                    if *selected > 0 {
                        *selected -= 1;
                        return true;
                    }
                    return false;
                }
                _ => return false,
            },
            Some(Modal::Download { selected }) => {
                let len = self.downloads.len();
                match mouse.kind {
                    MouseEventKind::ScrollDown => {
                        if *selected + 1 < len {
                            *selected += 1;
                            return true;
                        }
                        return false;
                    }
                    MouseEventKind::ScrollUp => {
                        if *selected > 0 {
                            *selected -= 1;
                            return true;
                        }
                        return false;
                    }
                    _ => return false,
                }
            }
            Some(Modal::Help { scroll }) => match mouse.kind {
                MouseEventKind::ScrollDown => {
                    let next = (*scroll + 2).min(self.help_max_scroll);
                    if next != *scroll {
                        *scroll = next;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::ScrollUp => {
                    let next = scroll.saturating_sub(2);
                    if next != *scroll {
                        *scroll = next;
                        return true;
                    }
                    return false;
                }
                _ => return false,
            },
            Some(_) => return false,
            None => {}
        }

        // Clicking the top-bar Progress Pill opens the Downloads manager directly
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && rect_contains(areas.download_pill_area, mouse.column, mouse.row)
        {
            self.open_downloads_modal();
            return true;
        }

        match self.screen {
            Screen::Browse => self.handle_browse_mouse(mouse, areas.list_area),
            Screen::Search => self.handle_search_mouse(mouse, areas.history_area),
        }
    }

    fn handle_browse_mouse(&mut self, mouse: MouseEvent, list_area: Rect) -> bool {
        match mouse.kind {
            MouseEventKind::ScrollDown => {
                let prev = self.selected;
                self.move_selection(2);
                self.selected != prev
            }
            MouseEventKind::ScrollUp => {
                let prev = self.selected;
                self.move_selection(-2);
                self.selected != prev
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if rect_contains(list_area, mouse.column, mouse.row) {
                    let rel_row = (mouse.row - list_area.y) as usize;
                    let idx = self.scroll_offset + rel_row;
                    if idx < self.filtered.len() {
                        let now = Instant::now();
                        let is_double = self
                            .last_browse_click
                            .map(|(prev_i, prev_t)| {
                                prev_i == idx
                                    && now.duration_since(prev_t)
                                        <= Duration::from_millis(DOUBLE_CLICK_MS)
                            })
                            .unwrap_or(false);
                        self.last_browse_click = Some((idx, now));

                        if self.selected != idx {
                            self.selected = idx;
                            self.adjust_scroll();
                            self.thumbs_dirty = true;
                            self.maybe_trigger_auto_load_more();
                        }
                        if is_double {
                            self.last_browse_click = None;
                            self.trigger_primary_action();
                        }
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn handle_search_mouse(&mut self, mouse: MouseEvent, history_area: Rect) -> bool {
        if self.is_searching {
            return false;
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => {
                if rect_contains(history_area, mouse.column, mouse.row) {
                    self.step_history_down()
                } else {
                    false
                }
            }
            MouseEventKind::ScrollUp => {
                if rect_contains(history_area, mouse.column, mouse.row) {
                    self.step_history_up()
                } else {
                    false
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if rect_contains(history_area, mouse.column, mouse.row) {
                    let vis = self.visible_history();
                    let rel_row = (mouse.row - history_area.y) as usize;
                    let idx = self.hist_scroll_offset + rel_row;
                    if let Some(entry) = vis.get(idx).cloned() {
                        let now = Instant::now();
                        let is_double = self
                            .last_history_click
                            .map(|(prev_i, prev_t)| {
                                prev_i == idx
                                    && now.duration_since(prev_t)
                                        <= Duration::from_millis(DOUBLE_CLICK_MS)
                            })
                            .unwrap_or(false);
                        self.last_history_click = Some((idx, now));

                        if self.hist_idx.is_none() {
                            self.saved_draft = self.search_input.clone();
                        }
                        self.hist_idx = Some(idx);
                        self.search_input = entry.clone();
                        self.search_cursor = self.search_input.chars().count();
                        self.adjust_history_scroll(vis.len());

                        if is_double {
                            self.last_history_click = None;
                            self.start_search(entry);
                        }
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }

    /// Move selection DOWN visually in the Recent history list below the search box.
    fn step_history_down(&mut self) -> bool {
        let vis = self.visible_history();
        if vis.is_empty() {
            return false;
        }
        match self.hist_idx {
            None => {
                self.saved_draft = self.search_input.clone();
                self.hist_idx = Some(0);
                self.search_input = vis[0].clone();
                self.search_cursor = self.search_input.chars().count();
                self.adjust_history_scroll(vis.len());
                true
            }
            Some(i) if i + 1 < vis.len() => {
                let next = i + 1;
                self.hist_idx = Some(next);
                self.search_input = vis[next].clone();
                self.search_cursor = self.search_input.chars().count();
                self.adjust_history_scroll(vis.len());
                true
            }
            _ => false,
        }
    }

    /// Move selection UP visually in the Recent history list (and back to search draft past item 0).
    fn step_history_up(&mut self) -> bool {
        let vis = self.visible_history();
        match self.hist_idx {
            Some(i) if i > 0 => {
                let prev = i - 1;
                self.hist_idx = Some(prev);
                if let Some(item) = vis.get(prev) {
                    self.search_input = item.clone();
                }
                self.search_cursor = self.search_input.chars().count();
                self.adjust_history_scroll(vis.len());
                true
            }
            Some(0) => {
                self.hist_idx = None;
                self.search_input = self.saved_draft.clone();
                self.search_cursor = self.search_input.chars().count();
                self.hist_scroll_offset = 0;
                true
            }
            _ => false,
        }
    }

    fn delete_selected_history(&mut self) {
        let Some(idx) = self.hist_idx else {
            if self.history.entries().is_empty() {
                self.set_toast(ToastKind::Info, "Search history is already empty.", 2);
            } else {
                self.set_toast(
                    ToastKind::Info,
                    "Press ↓ to select a history item to delete, or Ctrl+K to clear all.",
                    3,
                );
            }
            return;
        };

        let vis = self.visible_history();
        let Some(target) = vis.get(idx).cloned() else {
            self.hist_idx = None;
            return;
        };

        if self.history.remove(&target) {
            let new_vis = self.visible_history();
            if new_vis.is_empty() {
                self.hist_idx = None;
                self.hist_scroll_offset = 0;
                self.search_input = self.saved_draft.clone();
            } else {
                let next_idx = idx.min(new_vis.len() - 1);
                self.hist_idx = Some(next_idx);
                self.search_input = new_vis[next_idx].clone();
                self.adjust_history_scroll(new_vis.len());
            }
            self.search_cursor = self.search_input.chars().count();
            self.set_toast(
                ToastKind::Ok,
                format!("Removed \"{target}\" from history."),
                2,
            );
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        if self.is_searching {
            if matches!(key.code, KeyCode::Esc)
                || (ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d')))
            {
                if let Some(handle) = self.search_task.take() {
                    handle.abort();
                }
                // Invalidate any result already pushed into `app_rx` just before abort
                self.search_id = self.search_id.wrapping_add(1);
                self.is_searching = false;
                self.set_toast(ToastKind::Warn, "Search cancelled.", 2);
            }
            return;
        }

        match key.code {
            KeyCode::F(1) => {
                self.modal = Some(Modal::Help { scroll: 0 });
            }
            KeyCode::Char('?')
                if self.search_input.is_empty()
                    && !key.modifiers.intersects(
                        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                    ) =>
            {
                self.modal = Some(Modal::Help { scroll: 0 });
            }
            KeyCode::Char('h') if ctrl => {
                self.open_watch_history();
            }
            KeyCode::Char('t') if ctrl => {
                self.open_downloads_modal();
            }
            KeyCode::Char('c') if ctrl => {
                self.request_quit();
            }
            KeyCode::Char('d') if ctrl => {
                if self.search_input.is_empty() {
                    self.request_quit();
                } else {
                    self.search_input.clear();
                    self.search_cursor = 0;
                    self.hist_idx = None;
                    self.hist_scroll_offset = 0;
                    self.search_error = None;
                }
            }
            KeyCode::Char('x') if ctrl => {
                self.delete_selected_history();
            }
            KeyCode::Char('k') if ctrl => {
                let count = self.history.entries().len();
                if count == 0 {
                    self.set_toast(ToastKind::Info, "Search history is already empty.", 2);
                } else {
                    self.modal = Some(Modal::ConfirmClearHistory { count });
                }
            }
            KeyCode::Esc => {
                if self.hist_idx.is_some() {
                    // First Esc exits history selection back to draft
                    self.hist_idx = None;
                    self.hist_scroll_offset = 0;
                    self.search_input = self.saved_draft.clone();
                    self.search_cursor = self.search_input.chars().count();
                } else if !self.videos.is_empty() {
                    // Return cleanly to existing results
                    self.screen = Screen::Browse;
                    self.thumbs_dirty = true;
                } else {
                    self.request_quit();
                }
            }
            KeyCode::Enter => {
                let q = self.search_input.trim().to_string();
                if q.is_empty() {
                    self.request_quit();
                } else {
                    self.start_search(q);
                }
            }
            // FIXED DIRECTION: Down moves DOWN visually into the Recent list; Up moves UP!
            KeyCode::Down | KeyCode::Char('n') if key.code == KeyCode::Down || ctrl => {
                self.step_history_down();
            }
            KeyCode::Up | KeyCode::Char('p') if key.code == KeyCode::Up || ctrl => {
                self.step_history_up();
            }
            KeyCode::Right => {
                let len = self.search_input.chars().count();
                if self.search_cursor == len {
                    if let Some((full, _)) = self.ghost_suggestion() {
                        self.search_input = full;
                        self.search_cursor = self.search_input.chars().count();
                        self.hist_idx = None;
                        self.hist_scroll_offset = 0;
                    }
                } else {
                    self.search_cursor += 1;
                }
            }
            KeyCode::Tab => {
                if let Some((full, _)) = self.ghost_suggestion() {
                    self.search_input = full;
                    self.search_cursor = self.search_input.chars().count();
                    self.hist_idx = None;
                    self.hist_scroll_offset = 0;
                }
            }
            KeyCode::Left => {
                self.search_cursor = self.search_cursor.saturating_sub(1);
            }
            KeyCode::Home | KeyCode::Char('a') if key.code == KeyCode::Home || ctrl => {
                self.search_cursor = 0;
            }
            KeyCode::End | KeyCode::Char('e') if key.code == KeyCode::End || ctrl => {
                self.search_cursor = self.search_input.chars().count();
            }
            KeyCode::Char('u') if ctrl => {
                let byte_idx = char_to_byte_idx(&self.search_input, self.search_cursor);
                self.search_input.drain(..byte_idx);
                self.search_cursor = 0;
                self.hist_idx = None;
                self.hist_scroll_offset = 0;
                self.search_error = None;
            }
            KeyCode::Char('w') if ctrl => {
                delete_prev_word(&mut self.search_input, &mut self.search_cursor);
                self.hist_idx = None;
                self.hist_scroll_offset = 0;
                self.search_error = None;
            }
            KeyCode::Backspace => {
                if self.search_cursor > 0 {
                    let start = char_to_byte_idx(&self.search_input, self.search_cursor - 1);
                    let end = char_to_byte_idx(&self.search_input, self.search_cursor);
                    self.search_input.replace_range(start..end, "");
                    self.search_cursor -= 1;
                    self.hist_idx = None;
                    self.hist_scroll_offset = 0;
                    self.search_error = None;
                }
            }
            KeyCode::Delete => {
                let len = self.search_input.chars().count();
                if self.search_cursor < len {
                    let start = char_to_byte_idx(&self.search_input, self.search_cursor);
                    let end = char_to_byte_idx(&self.search_input, self.search_cursor + 1);
                    self.search_input.replace_range(start..end, "");
                    self.hist_idx = None;
                    self.hist_scroll_offset = 0;
                    self.search_error = None;
                } else if self.hist_idx.is_some() {
                    // Delete at end of line while a history item is selected deletes that item!
                    self.delete_selected_history();
                }
            }
            KeyCode::Char(c)
                if !c.is_control()
                    && !key.modifiers.intersects(
                        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                    ) =>
            {
                let byte_idx = char_to_byte_idx(&self.search_input, self.search_cursor);
                self.search_input.insert(byte_idx, c);
                self.search_cursor += 1;
                self.hist_idx = None;
                self.hist_scroll_offset = 0;
                self.search_error = None;
            }
            _ => {}
        }
    }

    fn trigger_primary_action(&mut self) {
        if let Some(h) = self.probe_task.take() {
            h.abort();
        }
        if let Some(video) = self.selected_video().cloned() {
            match self.config.mode {
                LaunchMode::Audio => {
                    let cookie_source = self.cookie_for_video(&video.id);
                    let (start_secs, from_url_timestamp) = self.resolve_start_secs(&video, true);
                    self.pending_playback = Some(PlaybackRequest {
                        video,
                        audio_only: true,
                        format: None,
                        format_label: None,
                        cookie_source,
                        start_secs,
                        from_url_timestamp,
                    });
                }
                LaunchMode::Download => {
                    if let Some(opt) = self.config.default_quality.to_format_option() {
                        self.start_download(
                            video,
                            DownloadKind::Video {
                                format: opt.ytdl_format,
                                label: opt.label,
                            },
                        );
                    } else {
                        self.open_resolution_modal(video, ResolutionPurpose::Download);
                    }
                }
                LaunchMode::Default => {
                    if let Some(opt) = self.config.default_quality.to_format_option() {
                        let cookie_source = self.cookie_for_video(&video.id);
                        let (start_secs, from_url_timestamp) =
                            self.resolve_start_secs(&video, true);
                        self.pending_playback = Some(PlaybackRequest {
                            video,
                            audio_only: false,
                            format: Some(opt.ytdl_format),
                            format_label: Some(opt.label),
                            cookie_source,
                            start_secs,
                            from_url_timestamp,
                        });
                    } else {
                        self.open_resolution_modal(video, ResolutionPurpose::Play);
                    }
                }
            }
        }
    }

    fn handle_browse_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let non_text_mod = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);

        match key.code {
            KeyCode::F(1) => {
                self.modal = Some(Modal::Help { scroll: 0 });
            }
            KeyCode::Char('?') if !non_text_mod && self.filter_input.is_empty() => {
                self.modal = Some(Modal::Help { scroll: 0 });
            }
            KeyCode::Char('h') if ctrl => {
                self.open_watch_history();
            }
            KeyCode::Char('t') if ctrl => {
                self.open_downloads_modal();
            }
            KeyCode::Char('x') if ctrl && self.browse_source == BrowseSource::WatchHistory => {
                self.delete_selected_watch_history();
            }
            KeyCode::Char('k') if ctrl && self.browse_source == BrowseSource::WatchHistory => {
                let count = self.watch_history.entries().len();
                if count == 0 {
                    self.set_toast(ToastKind::Info, "Watch history is already empty.", 2);
                } else {
                    self.modal = Some(Modal::ConfirmClearWatchHistory { count });
                }
            }
            KeyCode::Char('c') if ctrl => {
                self.request_quit();
            }
            KeyCode::Esc => {
                if !self.filter_input.is_empty() {
                    let keep_id = self.selected_video().map(|v| v.id.clone());
                    self.filter_input.clear();
                    self.rebuild_filtered(keep_id.as_deref());
                    self.thumbs_dirty = true;
                } else {
                    self.open_search_screen();
                }
            }
            KeyCode::Char('s') if ctrl => {
                self.open_search_screen();
            }
            KeyCode::Char('r') if ctrl => {
                if let Some(video) = self.selected_video().cloned() {
                    self.open_resolution_modal(video, ResolutionPurpose::Play);
                }
            }
            KeyCode::Char('o') if ctrl => {
                let keep_id = self.selected_video().map(|v| v.id.clone());
                self.sort_mode = self.sort_mode.next();
                self.rebuild_filtered(keep_id.as_deref());
                self.thumbs_dirty = true;
                self.set_toast(
                    ToastKind::Info,
                    format!("Sorted by {}", self.sort_label()),
                    2,
                );
            }
            KeyCode::Char('l') if ctrl => {
                self.load_more_results(true);
            }
            KeyCode::Up | KeyCode::Char('p') if key.code == KeyCode::Up || ctrl => {
                self.move_selection(-1);
            }
            KeyCode::Down | KeyCode::Char('n') if key.code == KeyCode::Down || ctrl => {
                self.move_selection(1);
            }
            KeyCode::PageUp => {
                let step = (self.list_viewport_height / 2).max(1) as isize;
                self.move_selection(-step);
            }
            KeyCode::PageDown => {
                let step = (self.list_viewport_height / 2).max(1) as isize;
                self.move_selection(step);
            }
            KeyCode::Home => {
                if !self.filtered.is_empty() {
                    self.selected = 0;
                    self.adjust_scroll();
                    self.thumbs_dirty = true;
                }
            }
            KeyCode::End => {
                if !self.filtered.is_empty() {
                    self.selected = self.filtered.len() - 1;
                    self.adjust_scroll();
                    self.thumbs_dirty = true;
                    self.maybe_trigger_auto_load_more();
                }
            }
            KeyCode::Char('y') if ctrl => {
                if let Some(video) = self.selected_video().cloned() {
                    let url = video.url;
                    let tx = self.tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let res = copy_to_clipboard(&url);
                        let _ = tx.send(AppMessage::ClipboardDone(res));
                    });
                }
            }
            KeyCode::Char('d') if ctrl => {
                if let Some(video) = self.selected_video().cloned() {
                    self.open_resolution_modal(video, ResolutionPurpose::Download);
                }
            }
            KeyCode::Char('a') if ctrl => {
                if let Some(video) = self.selected_video().cloned() {
                    self.start_download(video, DownloadKind::AudioMp3);
                }
            }
            KeyCode::Enter => {
                self.trigger_primary_action();
            }
            KeyCode::Char('u') if ctrl => {
                if !self.filter_input.is_empty() {
                    let keep_id = self.selected_video().map(|v| v.id.clone());
                    self.filter_input.clear();
                    self.rebuild_filtered(keep_id.as_deref());
                    self.thumbs_dirty = true;
                }
            }
            KeyCode::Char('w') if ctrl => {
                if !self.filter_input.is_empty() {
                    let keep_id = self.selected_video().map(|v| v.id.clone());
                    let mut c = self.filter_input.chars().count();
                    delete_prev_word(&mut self.filter_input, &mut c);
                    let preserve = if self.filter_input.is_empty() {
                        keep_id.as_deref()
                    } else {
                        None
                    };
                    self.rebuild_filtered(preserve);
                    self.thumbs_dirty = true;
                }
            }
            KeyCode::Backspace => {
                let keep_id = self.selected_video().map(|v| v.id.clone());
                if self.filter_input.pop().is_some() {
                    let preserve = if self.filter_input.is_empty() {
                        keep_id.as_deref()
                    } else {
                        None
                    };
                    self.rebuild_filtered(preserve);
                    self.thumbs_dirty = true;
                }
            }
            KeyCode::Char(c) if !non_text_mod && !c.is_control() => {
                self.filter_input.push(c);
                self.rebuild_filtered(None);
                self.thumbs_dirty = true;
            }
            _ => {}
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        let mut close_modal = false;
        let mut launch_download: Option<(Video, DownloadKind, Option<CookieSource>)> = None;
        let mut launch_play: Option<PlaybackRequest> = None;
        let mut confirm_clear_history = false;
        let mut confirm_clear_watch_history = false;
        let mut confirm_quit = false;
        let mut open_downloads = false;
        let mut dl_cancel_or_remove: Option<usize> = None;
        let mut dl_clear_finished = false;
        let mut dl_background_toast = false;
        let mut approve_cookie: Option<(PendingCookieAction, CookieSource, bool)> = None;
        let mut forget_saved_cookie = false;
        let help_max = self.help_max_scroll;
        let downloads_len = self.downloads.len();
        let has_active_dl = self.has_active_downloads();
        let selected_dl_active = match self.modal {
            Some(Modal::Download { selected }) => self
                .downloads
                .get(selected.min(downloads_len.saturating_sub(1)))
                .is_some_and(DownloadJob::is_active),
            _ => false,
        };

        if let Some(modal) = &mut self.modal {
            match modal {
                Modal::Resolution {
                    video,
                    purpose,
                    used_cookies,
                    resume_secs,
                    resume_enabled,
                    from_url_timestamp,
                    options,
                    selected,
                    task,
                    ..
                } => match key.code {
                    KeyCode::Esc => {
                        if let Some(h) = task.take() {
                            h.abort();
                        }
                        close_modal = true;
                    }
                    KeyCode::Char('q') if !ctrl => {
                        if let Some(h) = task.take() {
                            h.abort();
                        }
                        close_modal = true;
                    }
                    KeyCode::Char('c') if ctrl => {
                        if let Some(h) = task.take() {
                            h.abort();
                        }
                        close_modal = true;
                    }
                    KeyCode::Char('0' | 'r' | 'R')
                        if !ctrl
                            && *purpose == ResolutionPurpose::Play
                            && resume_secs.is_some() =>
                    {
                        *resume_enabled = !*resume_enabled;
                    }
                    KeyCode::Up => {
                        if !options.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Char('k') if !ctrl => {
                        if !options.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Char('p') if ctrl => {
                        if !options.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Down => {
                        if *selected + 1 < options.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Char('j') if !ctrl => {
                        if *selected + 1 < options.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Char('n') if ctrl => {
                        if *selected + 1 < options.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Home => {
                        *selected = 0;
                    }
                    KeyCode::End => {
                        if !options.is_empty() {
                            *selected = options.len() - 1;
                        }
                    }
                    KeyCode::Enter => {
                        if let Some(h) = task.take() {
                            h.abort();
                        }
                        let chosen = options
                            .get(*selected)
                            .cloned()
                            .unwrap_or_else(FormatOption::best_auto);
                        let cookie_src = used_cookies.clone();
                        match *purpose {
                            ResolutionPurpose::Play => {
                                let start_secs = if *resume_enabled { *resume_secs } else { None };
                                launch_play = Some(PlaybackRequest {
                                    video: video.clone(),
                                    audio_only: chosen.audio_only,
                                    format: if chosen.audio_only {
                                        None
                                    } else {
                                        Some(chosen.ytdl_format)
                                    },
                                    format_label: if chosen.audio_only {
                                        None
                                    } else {
                                        Some(chosen.label)
                                    },
                                    cookie_source: cookie_src,
                                    start_secs,
                                    from_url_timestamp: *from_url_timestamp && *resume_enabled,
                                });
                            }
                            ResolutionPurpose::Download => {
                                launch_download = Some((
                                    video.clone(),
                                    DownloadKind::Video {
                                        format: chosen.ytdl_format,
                                        label: chosen.label,
                                    },
                                    cookie_src,
                                ));
                            }
                        }
                        close_modal = true;
                    }
                    _ => {}
                },
                Modal::Download { selected } => {
                    if downloads_len > 0 && *selected >= downloads_len {
                        *selected = downloads_len - 1;
                    }
                    match key.code {
                        KeyCode::Esc => {
                            close_modal = true;
                            if has_active_dl {
                                dl_background_toast = true;
                            }
                        }
                        KeyCode::Char('b' | 'B' | 'q' | 'Q') if !ctrl => {
                            close_modal = true;
                            if has_active_dl {
                                dl_background_toast = true;
                            }
                        }
                        KeyCode::Char('t') if ctrl => {
                            close_modal = true;
                            if has_active_dl {
                                dl_background_toast = true;
                            }
                        }
                        KeyCode::Enter | KeyCode::Char(' ') if !has_active_dl => {
                            close_modal = true;
                        }
                        KeyCode::Up => {
                            *selected = selected.saturating_sub(1);
                        }
                        KeyCode::Char('k') if !ctrl => {
                            *selected = selected.saturating_sub(1);
                        }
                        KeyCode::Char('p') if ctrl => {
                            *selected = selected.saturating_sub(1);
                        }
                        KeyCode::Down => {
                            if *selected + 1 < downloads_len {
                                *selected += 1;
                            }
                        }
                        KeyCode::Char('j') if !ctrl => {
                            if *selected + 1 < downloads_len {
                                *selected += 1;
                            }
                        }
                        KeyCode::Char('n') if ctrl => {
                            if *selected + 1 < downloads_len {
                                *selected += 1;
                            }
                        }
                        KeyCode::Home => {
                            *selected = 0;
                        }
                        KeyCode::End => {
                            if downloads_len > 0 {
                                *selected = downloads_len - 1;
                            }
                        }
                        KeyCode::Char('x' | 'X') if !ctrl => {
                            if downloads_len > 0 {
                                dl_cancel_or_remove = Some(*selected);
                            }
                        }
                        KeyCode::Char('c') if ctrl => {
                            if downloads_len > 0 && selected_dl_active {
                                dl_cancel_or_remove = Some(*selected);
                            } else {
                                close_modal = true;
                            }
                        }
                        KeyCode::Char('c' | 'C') if !ctrl => {
                            dl_clear_finished = true;
                        }
                        _ => {}
                    }
                }
                Modal::CookieConsent {
                    action,
                    browsers,
                    selected,
                    has_saved_pref,
                    ..
                } => match key.code {
                    KeyCode::Esc => {
                        close_modal = true;
                    }
                    KeyCode::Char('q') if !ctrl => {
                        close_modal = true;
                    }
                    KeyCode::Char('c') if ctrl => {
                        close_modal = true;
                    }
                    KeyCode::Up => {
                        if !browsers.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Char('k') if !ctrl => {
                        if !browsers.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Char('p') if ctrl => {
                        if !browsers.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Down => {
                        if *selected + 1 < browsers.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Char('j') if !ctrl => {
                        if *selected + 1 < browsers.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Char('n') if ctrl => {
                        if *selected + 1 < browsers.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Home => {
                        *selected = 0;
                    }
                    KeyCode::End => {
                        if !browsers.is_empty() {
                            *selected = browsers.len() - 1;
                        }
                    }
                    KeyCode::Enter => {
                        if let Some(browser) = browsers.get(*selected) {
                            approve_cookie =
                                Some((action.clone(), browser.to_cookie_source(), false));
                        }
                        close_modal = true;
                    }
                    KeyCode::Char('s' | 'S') if !ctrl => {
                        if let Some(browser) = browsers.get(*selected) {
                            approve_cookie =
                                Some((action.clone(), browser.to_cookie_source(), true));
                            close_modal = true;
                        }
                    }
                    KeyCode::Char('x' | 'X') if !ctrl && *has_saved_pref => {
                        *has_saved_pref = false;
                        forget_saved_cookie = true;
                    }
                    _ => {}
                },
                Modal::ConfirmClearHistory { .. } => match key.code {
                    KeyCode::Char('y' | 'Y') if !ctrl => {
                        confirm_clear_history = true;
                        close_modal = true;
                    }
                    KeyCode::Esc => {
                        close_modal = true;
                    }
                    KeyCode::Char('n' | 'N' | 'q') if !ctrl => {
                        close_modal = true;
                    }
                    KeyCode::Char('c') if ctrl => {
                        close_modal = true;
                    }
                    _ => {}
                },
                Modal::ConfirmClearWatchHistory { .. } => match key.code {
                    KeyCode::Char('y' | 'Y') if !ctrl => {
                        confirm_clear_watch_history = true;
                        close_modal = true;
                    }
                    KeyCode::Esc => {
                        close_modal = true;
                    }
                    KeyCode::Char('n' | 'N' | 'q') if !ctrl => {
                        close_modal = true;
                    }
                    KeyCode::Char('c') if ctrl => {
                        close_modal = true;
                    }
                    _ => {}
                },
                Modal::ConfirmQuitDownloads { .. } => match key.code {
                    KeyCode::Char('y' | 'Y') if !ctrl => {
                        confirm_quit = true;
                        close_modal = true;
                    }
                    KeyCode::Char('c') if ctrl => {
                        confirm_quit = true;
                        close_modal = true;
                    }
                    KeyCode::Char('t' | 'T') if !ctrl => {
                        open_downloads = true;
                    }
                    KeyCode::Esc => {
                        close_modal = true;
                    }
                    KeyCode::Char('n' | 'N' | 'q') if !ctrl => {
                        close_modal = true;
                    }
                    _ => {}
                },
                Modal::Help { scroll } => match key.code {
                    KeyCode::Esc | KeyCode::F(1) | KeyCode::Enter => {
                        close_modal = true;
                    }
                    KeyCode::Char('q' | 'Q' | '?') if !ctrl => {
                        close_modal = true;
                    }
                    KeyCode::Char('c') if ctrl => {
                        close_modal = true;
                    }
                    KeyCode::Up => {
                        *scroll = scroll.saturating_sub(1);
                    }
                    KeyCode::Char('k') if !ctrl => {
                        *scroll = scroll.saturating_sub(1);
                    }
                    KeyCode::Char('p') if ctrl => {
                        *scroll = scroll.saturating_sub(1);
                    }
                    KeyCode::Down => {
                        *scroll = (*scroll + 1).min(help_max);
                    }
                    KeyCode::Char('j') if !ctrl => {
                        *scroll = (*scroll + 1).min(help_max);
                    }
                    KeyCode::Char('n') if ctrl => {
                        *scroll = (*scroll + 1).min(help_max);
                    }
                    KeyCode::PageUp => {
                        *scroll = scroll.saturating_sub(6);
                    }
                    KeyCode::PageDown => {
                        *scroll = (*scroll + 6).min(help_max);
                    }
                    KeyCode::Home => {
                        *scroll = 0;
                    }
                    KeyCode::End => {
                        *scroll = help_max;
                    }
                    _ => {}
                },
            }
        }

        if forget_saved_cookie {
            let _ = clear_saved_cookie_source(&self.config.cookie_pref_file);
            self.saved_cookie_source = None;
            self.session_cookie_source = None;
            self.set_toast(ToastKind::Ok, "Cleared saved cookie browser preference.", 3);
        }
        if close_modal {
            self.modal = None;
        }
        if dl_background_toast {
            self.set_toast(
                ToastKind::Info,
                "Downloading in background — press Ctrl+T to view.",
                3,
            );
        }
        if let Some(idx) = dl_cancel_or_remove
            && idx < self.downloads.len()
        {
            if self.downloads[idx].is_active() {
                if let Some(tx) = self.downloads[idx].cancel_tx.take() {
                    self.downloads[idx].cancelling = true;
                    let _ = tx.send(());
                }
            } else {
                self.downloads.remove(idx);
                if self.downloads.is_empty() {
                    self.modal = None;
                } else if let Some(Modal::Download { selected }) = &mut self.modal {
                    *selected = (*selected).min(self.downloads.len() - 1);
                }
            }
        }
        if dl_clear_finished {
            let before = self.downloads.len();
            self.downloads.retain(DownloadJob::is_active);
            let cleared = before.saturating_sub(self.downloads.len());
            if self.downloads.is_empty() {
                self.modal = None;
            } else if let Some(Modal::Download { selected }) = &mut self.modal {
                *selected = (*selected).min(self.downloads.len() - 1);
            }
            if cleared > 0 {
                let noun = if cleared == 1 {
                    "download"
                } else {
                    "downloads"
                };
                self.set_toast(
                    ToastKind::Ok,
                    format!("Cleared {cleared} finished {noun}."),
                    2,
                );
            }
        }
        if open_downloads {
            self.open_downloads_modal();
        }
        if confirm_quit {
            self.should_quit = true;
        }
        if confirm_clear_history {
            let removed = self.history.clear();
            if self.hist_idx.is_some() {
                self.search_input = std::mem::take(&mut self.saved_draft);
                self.search_cursor = self.search_input.chars().count();
            } else {
                self.saved_draft.clear();
            }
            self.hist_idx = None;
            self.hist_scroll_offset = 0;
            let noun = if removed == 1 { "entry" } else { "entries" };
            self.set_toast(
                ToastKind::Ok,
                format!("Cleared {removed} search history {noun}."),
                3,
            );
        }
        if confirm_clear_watch_history {
            let removed = self.watch_history.clear();
            if self.browse_source == BrowseSource::WatchHistory {
                self.videos.clear();
                self.filtered.clear();
                self.selected = 0;
                self.scroll_offset = 0;
                self.browse_source = BrowseSource::Search(String::new());
                self.open_search_screen();
            }
            let noun = if removed == 1 { "entry" } else { "entries" };
            self.set_toast(
                ToastKind::Ok,
                format!("Cleared {removed} watch history {noun}."),
                3,
            );
        }
        if let Some((action, src, save_pref)) = approve_cookie {
            let lbl = src.display_label();
            self.session_cookie_source = Some(src.clone());
            self.format_prewarm_attempted.clear();
            if save_pref {
                if save_cookie_source(&self.config.cookie_pref_file, &src).is_ok() {
                    self.saved_cookie_source = Some(src.clone());
                    self.set_toast(
                        ToastKind::Ok,
                        format!("Saved {lbl} for age-restricted videos."),
                        3,
                    );
                } else {
                    self.set_toast(
                        ToastKind::Warn,
                        format!("Using {lbl} for this session (could not save preference)."),
                        3,
                    );
                }
            } else {
                self.set_toast(
                    ToastKind::Info,
                    format!("Using {lbl} cookies for this session."),
                    2,
                );
            }
            match action {
                PendingCookieAction::Resolution { video, purpose } => {
                    self.open_resolution_modal_with_cookies(
                        video,
                        purpose,
                        Some(src),
                        Some(format!("Fetching formats with {lbl} cookies...")),
                    );
                }
                PendingCookieAction::Play { mut req } => {
                    req.cookie_source = Some(src);
                    self.pending_playback = Some(req);
                }
                PendingCookieAction::Download { video, kind } => {
                    self.start_download_with_cookies(video, kind, Some(src), true);
                }
            }
        }
        if let Some(mut req) = launch_play {
            if req.cookie_source.is_none() {
                req.cookie_source = self.cookie_for_video(&req.video.id);
            }
            // Consume any one-shot URL timestamp override for this video
            if self
                .url_start_override
                .as_ref()
                .is_some_and(|(id, _)| id == &req.video.id)
            {
                self.url_start_override = None;
            }
            self.pending_playback = Some(req);
        }
        if let Some((video, kind, cookie_src)) = launch_download {
            let effective = cookie_src.or_else(|| self.cookie_for_video(&video.id));
            self.start_download_with_cookies(video, kind, effective, true);
        }
    }

    fn open_search_screen(&mut self) {
        if let Some(h) = self.probe_task.take() {
            h.abort();
        }
        self.abort_format_prewarm();
        self.search_input.clear();
        self.search_cursor = 0;
        self.hist_idx = None;
        self.hist_scroll_offset = 0;
        self.saved_draft.clear();
        self.search_error = None;
        self.last_history_click = None;
        self.last_browse_click = None;
        self.screen = Screen::Search;
    }

    fn move_selection(&mut self, delta: isize) {
        if self.filtered.is_empty() {
            return;
        }
        let max_idx = self.filtered.len() - 1;
        let next = (self.selected as isize + delta).clamp(0, max_idx as isize) as usize;
        if next != self.selected {
            self.selected = next;
            self.adjust_scroll();
            self.thumbs_dirty = true;
            self.maybe_trigger_auto_load_more();
        }
    }

    fn maybe_trigger_auto_load_more(&mut self) {
        if self.filter_input.is_empty()
            && !self.is_loading_more
            && self.continuation.is_some()
            && self.videos.len() < 150
            && self.selected + 3 >= self.filtered.len()
        {
            self.load_more_results(false);
        }
    }

    pub fn abort_format_prewarm(&mut self) {
        self.format_prewarm_deadline = None;
        if let Some(inflight) = self.format_prewarm_in_flight.take() {
            inflight.task.abort();
            self.format_prewarm_attempted.remove(&inflight.video_id);
        }
    }

    pub fn next_prewarm_deadline(&self) -> Option<Instant> {
        self.format_prewarm_deadline.as_ref().map(|(_, t)| *t)
    }

    /// Synchronize speculative `yt-dlp -F` pre-warming whenever the active Browse selection changes.
    /// Cancels any stale pre-warm immediately during rapid scrolling and arms a 350ms idle timer
    /// so `Enter`, `Ctrl+D`, and `Ctrl+R` open with 0ms wait once the cursor rests on a video.
    pub fn sync_format_prewarm_schedule(&mut self) {
        let uses_picker_on_enter = self.config.mode != LaunchMode::Audio
            && self.config.default_quality.to_format_option().is_none();
        if !uses_picker_on_enter
            || self.screen != Screen::Browse
            || self.modal.is_some()
            || self.should_quit
            || self.pending_playback.is_some()
        {
            self.abort_format_prewarm();
            return;
        }

        let Some(vid) = self.selected_video().map(|v| v.id.clone()) else {
            self.abort_format_prewarm();
            return;
        };

        if self
            .format_prewarm_in_flight
            .as_ref()
            .is_some_and(|f| f.video_id != vid)
        {
            self.abort_format_prewarm();
        }

        if self.format_cache.contains_key(&vid)
            || self.format_prewarm_attempted.contains(&vid)
            || self.format_prewarm_in_flight.is_some()
        {
            self.format_prewarm_deadline = None;
            return;
        }

        if self
            .format_prewarm_deadline
            .as_ref()
            .is_none_or(|(d_vid, _)| d_vid != &vid)
        {
            self.format_prewarm_deadline = Some((
                vid,
                Instant::now() + Duration::from_millis(FORMAT_PREWARM_DEBOUNCE_MS),
            ));
        }
    }

    pub fn trigger_format_prewarm_if_due(&mut self) {
        let Some((target_vid, deadline)) = self.format_prewarm_deadline.clone() else {
            return;
        };
        if Instant::now() < deadline {
            return;
        }
        self.format_prewarm_deadline = None;

        if self.screen != Screen::Browse
            || self.modal.is_some()
            || self.should_quit
            || self.pending_playback.is_some()
        {
            return;
        }
        let Some(video) = self.selected_video().cloned() else {
            return;
        };
        if video.id != target_vid
            || self.format_cache.contains_key(&video.id)
            || self.format_prewarm_attempted.contains(&video.id)
            || self.format_prewarm_in_flight.is_some()
        {
            return;
        }

        self.format_prewarm_attempted.insert(video.id.clone());
        self.format_req_id = self.format_req_id.wrapping_add(1);
        let req_id = self.format_req_id;
        let cookie_source = self.cookie_for_video(&video.id);
        let tried = cookie_source.clone();
        let vid = video.id.clone();
        let url = video.url;
        let js_args = self.config.ytdlp_js_args.clone();
        let tx = self.tx.clone();

        let task = tokio::spawn(async move {
            let result = fetch_formats(&url, &js_args, tried.as_ref()).await;
            let _ = tx.send(AppMessage::FormatsLoaded {
                req_id,
                video_id: vid,
                result,
                tried_cookies: tried,
            });
        });

        self.format_prewarm_in_flight = Some(InFlightFormatPrewarm {
            req_id,
            video_id: video.id,
            cookie_source,
            task,
        });
    }

    fn open_resolution_modal(&mut self, video: Video, purpose: ResolutionPurpose) {
        if let Some(h) = self.probe_task.take() {
            h.abort();
        }
        self.format_prewarm_deadline = None;
        let used_cookies = self.cookie_for_video(&video.id);
        let (resume_secs, from_url_timestamp) = if purpose == ResolutionPurpose::Play {
            self.resolve_start_secs(&video, false)
        } else {
            (None, false)
        };
        if let Some(cached) = self.format_cache.get(&video.id).cloned() {
            self.abort_format_prewarm();
            self.format_req_id = self.format_req_id.wrapping_add(1);
            let options =
                if purpose == ResolutionPurpose::Play && self.config.mode == LaunchMode::Audio {
                    let mut opts = Vec::with_capacity(cached.len() + 1);
                    opts.push(FormatOption::audio_only());
                    opts.extend(cached);
                    opts
                } else {
                    cached
                };
            self.modal = Some(Modal::Resolution {
                req_id: self.format_req_id,
                video,
                purpose,
                loading: false,
                loading_msg: String::new(),
                used_cookies,
                resume_secs,
                resume_enabled: resume_secs.is_some(),
                from_url_timestamp,
                options,
                selected: 0,
                task: None,
            });
            return;
        }

        // Zero-waste adoption: if background pre-warm is already fetching this exact video & cookies,
        // attach its in-flight task directly to the modal instead of restarting `yt-dlp -F`.
        if self
            .format_prewarm_in_flight
            .as_ref()
            .is_some_and(|f| f.video_id == video.id && f.cookie_source == used_cookies)
            && let Some(inflight) = self.format_prewarm_in_flight.take()
        {
            let loading_msg = match &used_cookies {
                Some(src) => format!("Fetching formats ({} cookies)...", src.display_label()),
                None => "Fetching available formats...".to_string(),
            };
            let initial_options =
                if purpose == ResolutionPurpose::Play && self.config.mode == LaunchMode::Audio {
                    vec![FormatOption::audio_only(), FormatOption::best_auto()]
                } else {
                    vec![FormatOption::best_auto()]
                };
            self.modal = Some(Modal::Resolution {
                req_id: inflight.req_id,
                video,
                purpose,
                loading: true,
                loading_msg,
                used_cookies,
                resume_secs,
                resume_enabled: resume_secs.is_some(),
                from_url_timestamp,
                options: initial_options,
                selected: 0,
                task: Some(inflight.task),
            });
            return;
        }

        self.open_resolution_modal_with_cookies(video, purpose, used_cookies, None);
    }

    fn open_resolution_modal_with_cookies(
        &mut self,
        video: Video,
        purpose: ResolutionPurpose,
        cookie_source: Option<CookieSource>,
        custom_loading_msg: Option<String>,
    ) {
        self.abort_format_prewarm();
        self.format_req_id = self.format_req_id.wrapping_add(1);
        let req_id = self.format_req_id;
        let (resume_secs, from_url_timestamp) = if purpose == ResolutionPurpose::Play {
            self.resolve_start_secs(&video, false)
        } else {
            (None, false)
        };
        let vid = video.id.clone();
        let url = video.url.clone();
        let js_args = self.config.ytdlp_js_args.clone();
        let tx = self.tx.clone();
        let tried = cookie_source.clone();

        let loading_msg = custom_loading_msg.unwrap_or_else(|| match &cookie_source {
            Some(src) => format!("Fetching formats ({} cookies)...", src.display_label()),
            None => "Fetching available formats...".to_string(),
        });

        let task = tokio::spawn(async move {
            let result = fetch_formats(&url, &js_args, tried.as_ref()).await;
            let _ = tx.send(AppMessage::FormatsLoaded {
                req_id,
                video_id: vid,
                result,
                tried_cookies: tried,
            });
        });

        let initial_options =
            if purpose == ResolutionPurpose::Play && self.config.mode == LaunchMode::Audio {
                vec![FormatOption::audio_only(), FormatOption::best_auto()]
            } else {
                vec![FormatOption::best_auto()]
            };

        self.modal = Some(Modal::Resolution {
            req_id,
            video,
            purpose,
            loading: true,
            loading_msg,
            used_cookies: cookie_source,
            resume_secs,
            resume_enabled: resume_secs.is_some(),
            from_url_timestamp,
            options: initial_options,
            selected: 0,
            task: Some(task),
        });
    }

    fn start_download(&mut self, video: Video, kind: DownloadKind) {
        if let Some(h) = self.probe_task.take() {
            h.abort();
        }
        let cookie_source = self.cookie_for_video(&video.id);
        self.start_download_with_cookies(video, kind, cookie_source, true);
    }

    fn start_download_with_cookies(
        &mut self,
        video: Video,
        kind: DownloadKind,
        cookie_source: Option<CookieSource>,
        open_modal: bool,
    ) {
        // Deduplicate exact active download (same video + same format/MP3)
        if let Some(existing_idx) = self.downloads.iter().position(|j| {
            j.is_active() && j.video.id == video.id && same_download_kind(&j.kind, &kind)
        }) {
            self.downloads_unseen_done = false;
            if open_modal {
                self.modal = Some(Modal::Download {
                    selected: existing_idx,
                });
            }
            self.set_toast(ToastKind::Info, "Already downloading this item.", 2);
            return;
        }

        self.download_id = self.download_id.wrapping_add(1);
        let dl_id = self.download_id;
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let (dl_tx, mut dl_rx) = mpsc::unbounded_channel();
        let app_tx = self.tx.clone();

        tokio::spawn(async move {
            while let Some(event) = dl_rx.recv().await {
                let _ = app_tx.send(AppMessage::Download {
                    download_id: dl_id,
                    event,
                });
            }
        });

        let url = video.url.clone();
        let download_dir = self.config.download_dir.clone();
        let js_args = self.config.ytdlp_js_args.clone();
        let kind_clone = kind.clone();
        let cookie_clone = cookie_source.clone();

        let task = tokio::spawn(async move {
            run_download(
                url,
                kind_clone,
                download_dir,
                js_args,
                cookie_clone,
                dl_tx,
                cancel_rx,
            )
            .await;
        });

        self.downloads.insert(
            0,
            DownloadJob {
                id: dl_id,
                video,
                kind,
                used_cookies: cookie_source,
                stage: DownloadStage::Starting,
                cancelling: false,
                finished_msg: None,
                last_error: None,
                cancel_tx: Some(cancel_tx),
                task: Some(task),
            },
        );
        self.prune_old_finished_downloads();

        if open_modal {
            self.downloads_unseen_done = false;
            self.modal = Some(Modal::Download { selected: 0 });
        }
    }

    fn prune_old_finished_downloads(&mut self) {
        const MAX_FINISHED_DOWNLOADS: usize = 20;
        let mut finished_seen = 0usize;
        self.downloads.retain(|j| {
            if j.is_active() {
                true
            } else {
                finished_seen += 1;
                finished_seen <= MAX_FINISHED_DOWNLOADS
            }
        });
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
            let _ = tokio::time::timeout(Duration::from_millis(1500), async move {
                for h in handles {
                    let _ = h.await;
                }
            })
            .await;
        }
    }
}

fn same_download_kind(a: &DownloadKind, b: &DownloadKind) -> bool {
    match (a, b) {
        (DownloadKind::AudioMp3, DownloadKind::AudioMp3) => true,
        (DownloadKind::Video { format: fa, .. }, DownloadKind::Video { format: fb, .. }) => {
            fa == fb
        }
        _ => false,
    }
}

fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && col >= rect.x
        && col < rect.x + rect.width
        && row >= rect.y
        && row < rect.y + rect.height
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn delete_prev_word(buf: &mut String, cursor: &mut usize) {
    if *cursor == 0 {
        return;
    }
    let chars: Vec<char> = buf.chars().collect();
    let mut new_cur = *cursor;
    while new_cur > 0 && chars[new_cur - 1].is_whitespace() {
        new_cur -= 1;
    }
    while new_cur > 0 && !chars[new_cur - 1].is_whitespace() {
        new_cur -= 1;
    }
    let start = char_to_byte_idx(buf, new_cur);
    let end = char_to_byte_idx(buf, *cursor);
    buf.replace_range(start..end, "");
    *cursor = new_cur;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CliOutcome;
    use crate::youtube::build_http_client;

    fn make_app_with_history(entries: &[&str]) -> (App, std::path::PathBuf) {
        let tmp = std::env::temp_dir().join(format!(
            "yfyt_app_hist_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        let CliOutcome::Run(mut cfg) =
            AppConfig::from_args_no_default_config(["yfyt".into()]).unwrap()
        else {
            panic!();
        };
        cfg.history_file = tmp.clone();
        cfg.watch_history_file = tmp.with_extension("watch_history.json");
        cfg.cookie_pref_file = tmp.with_extension("cookie_browser");
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(*cfg, build_http_client(), Picker::halfblocks(), tx);
        for &e in entries.iter().rev() {
            app.history.add(e);
        }
        (app, tmp)
    }

    #[test]
    fn test_history_down_up_direction_and_delete() {
        let (mut app, tmp) = make_app_with_history(&["alpha", "beta", "gamma"]);
        // Initial: nothing selected
        assert_eq!(app.hist_idx, None);

        // Down moves visually downward: None -> 0 ("alpha") -> 1 ("beta")
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.hist_idx, Some(0));
        assert_eq!(app.search_input, "alpha");

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.hist_idx, Some(1));
        assert_eq!(app.search_input, "beta");

        // Ctrl+X deletes "beta", keeping cursor cleanly on next item ("gamma")
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert_eq!(app.history.entries(), &["alpha", "gamma"]);
        assert_eq!(app.hist_idx, Some(1));
        assert_eq!(app.search_input, "gamma");

        // Up moves visually upward: 1 ("gamma") -> 0 ("alpha") -> None ("")
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(app.hist_idx, Some(0));
        assert_eq!(app.search_input, "alpha");

        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(app.hist_idx, None);
        assert_eq!(app.search_input, "");

        // Ctrl+K -> ConfirmClearHistory -> 'y' clears all
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert!(matches!(
            app.modal,
            Some(Modal::ConfirmClearHistory { count: 2 })
        ));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert!(app.history.entries().is_empty());

        let _ = std::fs::remove_file(tmp);
    }

    #[test]
    fn test_filtered_history_delete_key_and_browse_sort_filter() {
        let (mut app, tmp) = make_app_with_history(&["rust async", "python tips", "rust tui"]);

        // Type "rust" -> visible history filters to ["rust async", "rust tui"]
        for c in "rust".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(app.visible_history(), vec!["rust async", "rust tui"]);

        // Tab accepts Fish-style ghost suggestion ("rust async")
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.search_input, "rust async");
        assert_eq!(app.hist_idx, None);

        // Ctrl+U clears input, then type "rust", press Down twice to step filtered list
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.search_input, "");
        for c in "rust".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.search_input, "rust async");
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.search_input, "rust tui");

        // Delete at end of line deletes selected history entry ("rust tui")
        app.handle_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(app.history.entries(), &["rust async", "python tips"]);
        assert_eq!(app.search_input, "rust async");

        // Left arrow moves cursor inside text -> Delete deletes 1 char, NOT history
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(app.search_input, "rust asyn");
        assert_eq!(app.history.entries(), &["rust async", "python tips"]);

        // Browse screen: sort preserves selected video ID + Esc clears filter before leaving
        app.screen = Screen::Browse;
        app.videos = vec![
            Video {
                id: "aaaaaaaaaaa".into(),
                title: "Old Popular Video".into(),
                channel: "ChA".into(),
                duration: "5:00".into(),
                is_live: false,
                view_count: Some(9_000_000),
                views_display: "9.0M".into(),
                age_display: "3 years ago".into(),
                upload_ts: Some(1_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=aaaaaaaaaaa".into(),
                relevance_rank: 0,
            },
            Video {
                id: "bbbbbbbbbbb".into(),
                title: "Brand New Video".into(),
                channel: "ChB".into(),
                duration: "2:00".into(),
                is_live: false,
                view_count: Some(500),
                views_display: "500".into(),
                age_display: "Today".into(),
                upload_ts: Some(2_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=bbbbbbbbbbb".into(),
                relevance_rank: 1,
            },
        ];
        app.rebuild_filtered(None);
        // Default sort = Newest -> "bbbbbbbbbbb" first
        assert_eq!(app.selected_video().unwrap().id, "bbbbbbbbbbb");

        // Ctrl+O -> Relevance (preserves selection on "bbbbbbbbbbb"!)
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert_eq!(app.sort_mode, SortMode::Relevance);
        assert_eq!(app.selected_video().unwrap().id, "bbbbbbbbbbb");
        assert_eq!(app.selected, 1);

        // Ctrl+O -> Views -> "aaaaaaaaaaa" is index 0, selection preserved on "bbbbbbbbbbb" (index 1)
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert_eq!(app.sort_mode, SortMode::Views);
        assert_eq!(app.selected_video().unwrap().id, "bbbbbbbbbbb");

        // Type fuzzy filter "old" -> matches only "Old Popular Video"
        for c in "old".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(app.filtered.len(), 1);
        assert_eq!(app.selected_video().unwrap().id, "aaaaaaaaaaa");

        // First Esc clears filter, stays on Browse
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.screen, Screen::Browse);
        assert!(app.filter_input.is_empty());
        assert_eq!(app.filtered.len(), 2);

        // Second Esc goes to Search; Esc on Search goes back to Browse
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.screen, Screen::Search);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.screen, Screen::Browse);

        // Fuzzy filter resets selection to top match (index 0) even when scrolled down
        app.selected = 1;
        for c in "video".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(app.filtered.len(), 2);
        assert_eq!(app.selected, 0);

        // Single-option FormatsLoaded fallback must not poison format_cache
        app.handle_message(AppMessage::FormatsLoaded {
            req_id: 1,
            video_id: "aaaaaaaaaaa".into(),
            result: FormatFetchResult::Ok(vec![FormatOption::best_auto()]),
            tried_cookies: None,
        });
        assert!(!app.format_cache.contains_key("aaaaaaaaaaa"));

        app.handle_message(AppMessage::FormatsLoaded {
            req_id: 1,
            video_id: "aaaaaaaaaaa".into(),
            result: FormatFetchResult::Ok(vec![
                FormatOption::best_auto(),
                FormatOption::for_height(1080),
            ]),
            tried_cookies: None,
        });
        assert_eq!(app.format_cache["aaaaaaaaaaa"].len(), 2);

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(tmp.with_extension("cookie_browser"));
    }

    #[test]
    fn test_cookie_consent_modal_flow_session_save_forget_and_no_loop() {
        let (mut app, tmp) = make_app_with_history(&[]);
        let pref_path = tmp.with_extension("cookie_browser");
        let video = Video {
            id: "age12345678".into(),
            title: "Age Restricted Video".into(),
            channel: "Creator".into(),
            duration: "4:20".into(),
            is_live: false,
            view_count: Some(1000),
            views_display: "1.0K".into(),
            age_display: "1 year ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=age12345678".into(),
            relevance_rank: 0,
        };

        // 1. AuthRequired without saved cookies -> opens Modal::CookieConsent
        app.modal = Some(Modal::Resolution {
            req_id: 1,
            video: video.clone(),
            purpose: ResolutionPurpose::Play,
            loading: true,
            loading_msg: "Fetching available formats...".into(),
            used_cookies: None,
            resume_secs: None,
            resume_enabled: false,
            from_url_timestamp: false,
            options: vec![FormatOption::best_auto()],
            selected: 0,
            task: None,
        });
        app.handle_message(AppMessage::FormatsLoaded {
            req_id: 1,
            video_id: video.id.clone(),
            result: FormatFetchResult::AuthRequired {
                reason: "Age-restricted".into(),
            },
            tried_cookies: None,
        });
        assert!(matches!(app.modal, Some(Modal::CookieConsent { .. })));
        assert!(app.auth_required_videos.contains(&video.id));

        // 2. Inject mock detected browsers & approve for session only (Enter) on Play action
        app.modal = Some(Modal::CookieConsent {
            action: PendingCookieAction::Play {
                req: PlaybackRequest {
                    video: video.clone(),
                    audio_only: true,
                    format: None,
                    format_label: None,
                    cookie_source: None,
                    start_secs: None,
                    from_url_timestamp: false,
                },
            },
            reason: "Age-restricted".into(),
            error_note: None,
            browsers: vec![
                DetectedBrowser {
                    label: "Firefox".into(),
                    spec: "firefox".into(),
                    note: "recommended",
                },
                DetectedBrowser {
                    label: "Brave".into(),
                    spec: "brave".into(),
                    note: "may use keyring",
                },
            ],
            selected: 0,
            has_saved_pref: false,
        });

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert_eq!(
            app.session_cookie_source,
            Some(CookieSource::from_browser_spec("firefox"))
        );
        assert!(app.saved_cookie_source.is_none());
        assert!(
            !pref_path.exists(),
            "session-only consent must not write to disk"
        );
        let pb = app
            .pending_playback
            .take()
            .expect("expected playback launch");
        assert_eq!(
            pb.cookie_source,
            Some(CookieSource::from_browser_spec("firefox"))
        );

        // 3. Approve with 'S' (Remember) persists browser spec to disk
        app.modal = Some(Modal::CookieConsent {
            action: PendingCookieAction::Play {
                req: PlaybackRequest {
                    video: video.clone(),
                    audio_only: true,
                    format: None,
                    format_label: None,
                    cookie_source: None,
                    start_secs: None,
                    from_url_timestamp: false,
                },
            },
            reason: "Age-restricted".into(),
            error_note: None,
            browsers: vec![
                DetectedBrowser {
                    label: "Firefox".into(),
                    spec: "firefox".into(),
                    note: "recommended",
                },
                DetectedBrowser {
                    label: "Brave".into(),
                    spec: "brave".into(),
                    note: "may use keyring",
                },
            ],
            selected: 1,
            has_saved_pref: false,
        });
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        assert_eq!(
            app.saved_cookie_source,
            Some(CookieSource::from_browser_spec("brave"))
        );
        assert_eq!(
            load_saved_cookie_source(&pref_path),
            Some(CookieSource::from_browser_spec("brave"))
        );
        app.pending_playback = None;

        // 4. If cookies WERE tried and STILL rejected -> reopens CookieConsent with error_note (no infinite loop!)
        app.modal = Some(Modal::Resolution {
            req_id: 2,
            video: video.clone(),
            purpose: ResolutionPurpose::Play,
            loading: true,
            loading_msg: "Retrying...".into(),
            used_cookies: Some(CookieSource::from_browser_spec("brave")),
            resume_secs: None,
            resume_enabled: false,
            from_url_timestamp: false,
            options: vec![FormatOption::best_auto()],
            selected: 0,
            task: None,
        });
        app.handle_message(AppMessage::FormatsLoaded {
            req_id: 2,
            video_id: video.id.clone(),
            result: FormatFetchResult::AuthRequired {
                reason: "Age-restricted".into(),
            },
            tried_cookies: Some(CookieSource::from_browser_spec("brave")),
        });
        match &app.modal {
            Some(Modal::CookieConsent {
                error_note: Some(note),
                has_saved_pref,
                ..
            }) => {
                assert!(note.contains("Brave"));
                assert!(*has_saved_pref);
            }
            other => panic!("expected CookieConsent with error_note, got {other:?}"),
        }

        // 5. Pressing 'X' forgets saved preference cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(app.saved_cookie_source.is_none());
        assert!(!pref_path.exists());

        // 6. --no-cookies disables prompt and shows error toast instead
        app.config.cookies_disabled = true;
        app.modal = Some(Modal::Resolution {
            req_id: 3,
            video: video.clone(),
            purpose: ResolutionPurpose::Play,
            loading: true,
            loading_msg: String::new(),
            used_cookies: None,
            resume_secs: None,
            resume_enabled: false,
            from_url_timestamp: false,
            options: vec![FormatOption::best_auto()],
            selected: 0,
            task: None,
        });
        app.handle_message(AppMessage::FormatsLoaded {
            req_id: 3,
            video_id: video.id.clone(),
            result: FormatFetchResult::AuthRequired {
                reason: "Age-restricted".into(),
            },
            tried_cookies: None,
        });
        assert!(app.modal.is_none());
        assert!(app.toast.as_ref().unwrap().message.contains("--no-cookies"));

        // 7. Stale PlaybackAuthProbe must NOT overwrite an already-open modal
        app.config.cookies_disabled = false;
        app.screen = Screen::Browse;
        app.modal = Some(Modal::ConfirmClearHistory { count: 3 });
        app.handle_message(AppMessage::PlaybackAuthProbe {
            req: Box::new(PlaybackRequest {
                video: video.clone(),
                audio_only: true,
                format: None,
                format_label: None,
                cookie_source: None,
                start_secs: None,
                from_url_timestamp: false,
            }),
            reason: Some("Age-restricted".into()),
        });
        assert!(matches!(
            app.modal,
            Some(Modal::ConfirmClearHistory { count: 3 })
        ));
        assert!(app.pending_playback.is_none());

        // 8. Default quality skips resolution picker on Enter and launches playback directly
        app.modal = None;
        app.config.default_quality = crate::config::DefaultQuality::Height(1080);
        app.videos = vec![video.clone()];
        app.rebuild_filtered(None);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        let direct_pb = app
            .pending_playback
            .take()
            .expect("direct playback expected");
        assert_eq!(direct_pb.format_label.as_deref(), Some("1080p  · Full HD"));
        assert!(!direct_pb.audio_only);

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&pref_path);
        let _ = std::fs::remove_file(tmp.with_extension("watch_history.json"));
    }

    #[test]
    fn test_watch_history_resume_direct_url_playlist_and_help_modal() {
        let (mut app, tmp) = make_app_with_history(&[]);
        let wh_path = tmp.with_extension("watch_history.json");

        // 1. Quick Help modal via '?' when input empty; typing '?' when non-empty inserts '?'
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::Help { scroll: 0 })));
        app.help_max_scroll = 10;
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::Help { scroll: 1 })));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert_eq!(app.search_input, "a?");
        // F1 opens Quick Help even when search input is non-empty!
        app.handle_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::Help { .. })));
        app.handle_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        assert!(app.modal.is_none());

        // 2. PlaylistLoaded preserves playlist order & pre-selects focused video
        let v1 = Video {
            id: "11111111111".into(),
            title: "Episode 1".into(),
            channel: "Creator".into(),
            duration: "10:00".into(),
            is_live: false,
            view_count: Some(500),
            views_display: "500".into(),
            age_display: "2 weeks ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=11111111111".into(),
            relevance_rank: 0,
        };
        let v2 = Video {
            id: "22222222222".into(),
            title: "Episode 2".into(),
            channel: "Creator".into(),
            duration: "15:00".into(),
            is_live: false,
            view_count: Some(900),
            views_display: "900".into(),
            age_display: "1 week ago".into(),
            upload_ts: Some(1_701_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=22222222222".into(),
            relevance_rank: 1,
        };
        app.search_id = 1;
        app.handle_message(AppMessage::PlaylistLoaded {
            search_id: 1,
            source: BrowseSource::Playlist("Rust Course".into()),
            videos: vec![v1.clone(), v2.clone()],
            continuation: None,
            focus_video_id: Some("22222222222".into()),
            start_secs: Some(75),
        });
        assert_eq!(app.screen, Screen::Browse);
        assert_eq!(app.sort_mode, SortMode::Relevance);
        assert_eq!(app.sort_label(), "Order");
        assert_eq!(app.selected, 1);
        assert_eq!(app.selected_video().unwrap().id, "22222222222");

        // 3. Resolution modal shows URL timestamp & toggles resume on '0'
        app.format_cache
            .insert("22222222222".into(), vec![FormatOption::best_auto()]);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Resolution {
                resume_secs: Some(s),
                resume_enabled: true,
                from_url_timestamp: true,
                ..
            }) => assert!((*s - 75.0).abs() < 1e-6),
            other => panic!("expected Resolution modal with resume=75s, got {other:?}"),
        }
        // Toggle off with '0' -> launches from 0:00
        app.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let pb0 = app.pending_playback.take().unwrap();
        assert_eq!(pb0.start_secs, None);

        // 4. Simulate mpv exit at 240s / 900s -> recorded in Watch History & auto-resumes next time
        app.on_mpv_exit(
            pb0,
            PlaybackOutcome {
                exit_code: Some(0),
                position_secs: Some(240.0),
                duration_secs: Some(900.0),
                eof: false,
                played: true,
            },
        );
        assert_eq!(
            app.watch_history.resume_position("22222222222"),
            Some(240.0)
        );

        // 5. Ctrl+H opens Watch History view; Ctrl+X removes entry cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL));
        assert_eq!(app.browse_source, BrowseSource::WatchHistory);
        assert_eq!(app.sort_label(), "Recent");
        assert_eq!(app.videos.len(), 1);
        assert_eq!(app.selected_video().unwrap().id, "22222222222");

        // Direct play with default_quality uses saved resume_position (240s)
        app.config.default_quality = crate::config::DefaultQuality::Best;
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let pb_resume = app.pending_playback.take().unwrap();
        assert_eq!(pb_resume.start_secs, Some(240.0));
        assert!(!pb_resume.from_url_timestamp);

        // Ctrl+K opens ConfirmClearWatchHistory -> 'y' clears and returns to Search
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert!(matches!(
            app.modal,
            Some(Modal::ConfirmClearWatchHistory { count: 1 })
        ));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.watch_history.is_empty());
        assert_eq!(app.screen, Screen::Search);

        // 6. Ctrl+H when Watch History is empty must NOT wipe active search continuation
        app.watch_history.clear();
        app.browse_source = BrowseSource::Search("rust".into());
        app.videos = vec![v1.clone()];
        app.continuation = Some(Continuation::Search {
            query: "rust".into(),
            token: "TOK_KEEP".into(),
        });
        app.screen = Screen::Browse;
        app.rebuild_filtered(None);
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL));
        assert!(app.continuation.is_some());
        assert_eq!(app.browse_source, BrowseSource::Search("rust".into()));

        // 7. Failed/cancelled new search preserves previous BrowseSource & continuation
        app.handle_message(AppMessage::SearchFailed {
            search_id: app.search_id,
            error: "No results".into(),
        });
        assert_eq!(app.browse_source, BrowseSource::Search("rust".into()));
        assert!(app.continuation.is_some());

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&wh_path);
        let _ = std::fs::remove_file(tmp.with_extension("cookie_browser"));
    }

    #[test]
    fn test_bugfix_regressions_races_cookies_paste_audio_and_modals() {
        let (mut app, tmp) = make_app_with_history(&[]);
        let wh_path = tmp.with_extension("watch_history.json");
        let pref_path = tmp.with_extension("cookie_browser");

        let v1 = Video {
            id: "11111111111".into(),
            title: "Alpha Video".into(),
            channel: "Creator".into(),
            duration: "10:00".into(),
            is_live: false,
            view_count: Some(500),
            views_display: "500".into(),
            age_display: "2 weeks ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=11111111111".into(),
            relevance_rank: 0,
        };
        let v2 = Video {
            id: "22222222222".into(),
            title: "Beta Video".into(),
            channel: "Creator".into(),
            duration: "12:00".into(),
            is_live: false,
            view_count: Some(800),
            views_display: "800".into(),
            age_display: "1 week ago".into(),
            upload_ts: Some(1_701_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=22222222222".into(),
            relevance_rank: 1,
        };

        // 1. open_watch_history() bumps search_id so stale SearchPageLoaded cannot pollute Watch History
        app.watch_history
            .record_playback(&v1, Some(120.0), Some(600.0), false);
        app.search_id = 5;
        app.open_watch_history();
        assert_ne!(app.search_id, 5);
        app.handle_message(AppMessage::SearchPageLoaded {
            search_id: 5,
            query: None,
            videos: vec![v2.clone()],
            continuation: Some(Continuation::Search {
                query: "stale".into(),
                token: "TOK".into(),
            }),
            is_first_page: false,
            more_auto_pages: false,
        });
        assert_eq!(app.videos.len(), 1);
        assert!(app.continuation.is_none());

        // 2. Cancelling active search bumps search_id so stale DirectVideoLoaded cannot hijack or play
        app.screen = Screen::Search;
        app.is_searching = true;
        let pre_cancel_id = app.search_id;
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.is_searching);
        assert_ne!(app.search_id, pre_cancel_id);
        app.handle_message(AppMessage::DirectVideoLoaded {
            search_id: pre_cancel_id,
            video: Box::new(v2.clone()),
            start_secs: None,
        });
        assert_eq!(app.screen, Screen::Search);
        assert!(app.pending_playback.is_none());

        // 3. Stale FormatsLoaded(Failed) must NOT trigger toast or mutate unrelated modal
        app.toast = None;
        app.modal = None;
        app.handle_message(AppMessage::FormatsLoaded {
            req_id: 999,
            video_id: v1.id.clone(),
            result: FormatFetchResult::Failed {
                reason: "stale failure".into(),
            },
            tried_cookies: None,
        });
        assert!(app.toast.is_none());

        // 4. Session cookie override takes precedence over broken explicit_cookies
        app.config.explicit_cookies = Some(CookieSource::from_browser_spec("chrome"));
        app.session_cookie_source = Some(CookieSource::from_browser_spec("firefox"));
        assert_eq!(
            app.effective_smart_cookie(),
            Some(CookieSource::from_browser_spec("firefox"))
        );
        assert_eq!(
            app.cookie_for_video(&v1.id),
            Some(CookieSource::from_browser_spec("firefox"))
        );
        app.config.explicit_cookies = None;
        app.session_cookie_source = None;

        // 5. on_mpv_exit: unplayed exit 0 does NOT pollute Watch History; exit 1 shows error toast;
        //    exit 2 with tried cookie opens CookieConsent instead of dead-ending
        let base_req = PlaybackRequest {
            video: v2.clone(),
            audio_only: true,
            format: None,
            format_label: None,
            cookie_source: None,
            start_secs: None,
            from_url_timestamp: false,
        };
        app.on_mpv_exit(
            base_req.clone(),
            PlaybackOutcome {
                exit_code: Some(0),
                position_secs: None,
                duration_secs: None,
                eof: false,
                played: false,
            },
        );
        assert!(
            app.watch_history.status(&v2.id).is_none(),
            "closing mpv during buffering must not insert unplayed video into Watch History"
        );

        app.on_mpv_exit(
            base_req.clone(),
            PlaybackOutcome {
                exit_code: Some(1),
                position_secs: None,
                duration_secs: None,
                eof: false,
                played: false,
            },
        );
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.kind == ToastKind::Err && t.message.contains("exit 1"))
        );

        let mut req_with_cookie = base_req;
        req_with_cookie.cookie_source = Some(CookieSource::from_browser_spec("brave"));
        app.on_mpv_exit(
            req_with_cookie,
            PlaybackOutcome {
                exit_code: Some(2),
                position_secs: None,
                duration_secs: None,
                eof: false,
                played: false,
            },
        );
        assert!(matches!(
            app.modal,
            Some(Modal::CookieConsent {
                error_note: Some(_),
                ..
            })
        ));
        app.modal = None;

        // 6. Bracketed paste strips newlines/wrappers and never triggers '?' Help or auto-submit
        app.screen = Screen::Search;
        app.search_input.clear();
        app.search_cursor = 0;
        assert!(app.handle_paste("?https://youtu.be/11111111111\n"));
        assert!(app.modal.is_none());
        assert!(!app.is_searching);
        assert_eq!(app.search_input, "?https://youtu.be/11111111111");

        app.search_input.clear();
        app.search_cursor = 0;
        assert!(app.handle_paste("<https://youtu.be/11111111111>\r\n"));
        assert_eq!(app.search_input, "https://youtu.be/11111111111");

        // 7. Empty Enter on Search always quits (even when previous results exist); Esc goes back to Browse
        app.search_input.clear();
        app.search_cursor = 0;
        app.videos = vec![v1.clone(), v2.clone()];
        app.rebuild_filtered(None);
        app.should_quit = false;
        app.screen = Screen::Search;
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.should_quit);
        assert_eq!(app.screen, Screen::Search);

        // Esc on Search (without active history selection) returns cleanly to previous Browse results
        app.should_quit = false;
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.should_quit);
        assert_eq!(app.screen, Screen::Browse);

        // 7b. Key-repeat right after closing a modal or clearing filter never leaks into filter_input
        app.modal = Some(Modal::Help { scroll: 0 });
        app.filter_input.clear();
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert!(app.modal.is_none());
        let mut rep_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        rep_q.kind = KeyEventKind::Repeat;
        app.handle_key(rep_q);
        assert!(
            app.filter_input.is_empty(),
            "held 'q' repeat after modal close must not leak into Browse filter_input"
        );
        // Pressing 'q' fresh (Press) still types normally
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert_eq!(app.filter_input, "q");
        // Holding Esc while clearing filter must not immediately jump back to Search
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.filter_input.is_empty());
        assert_eq!(app.screen, Screen::Browse);
        let mut rep_esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        rep_esc.kind = KeyEventKind::Repeat;
        app.handle_key(rep_esc);
        assert_eq!(app.screen, Screen::Browse);
        // Control chars never enter filter_input
        app.handle_key(KeyEvent::new(KeyCode::Char('\x1b'), KeyModifiers::NONE));
        assert!(app.filter_input.is_empty());

        // 8. Clearing filter via Backspace preserves selected video (consistent with Esc / Ctrl+U)
        app.filter_input = "b".into();
        app.rebuild_filtered(None);
        assert_eq!(app.selected_video().unwrap().id, "22222222222");
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert!(app.filter_input.is_empty());
        assert_eq!(app.selected_video().unwrap().id, "22222222222");

        // 9. ConfirmClearWatchHistory requires bare 'y'/'Y', rejecting Enter and Ctrl+Y
        app.modal = Some(Modal::ConfirmClearWatchHistory { count: 1 });
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_some());
        assert!(!app.watch_history.is_empty());
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert!(app.modal.is_some());
        assert!(!app.watch_history.is_empty());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());

        // 10. --audio mode Ctrl+R opens picker with Audio-only option + [0] restart from 0:00
        app.config.mode = LaunchMode::Audio;
        app.videos = vec![v1.clone()];
        app.rebuild_filtered(None);
        app.format_cache
            .insert(v1.id.clone(), vec![FormatOption::best_auto()]);
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
        assert!(matches!(app.modal, Some(Modal::Resolution { .. })));
        app.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let audio_restart = app.pending_playback.take().expect("audio restart playback");
        assert!(audio_restart.audio_only);
        assert_eq!(audio_restart.start_secs, None);

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&wh_path);
        let _ = std::fs::remove_file(&pref_path);
    }

    #[test]
    fn test_background_downloads_progress_pill_multi_queue_and_quit_guard() {
        let (mut app, tmp) = make_app_with_history(&[]);
        let wh_path = tmp.with_extension("watch_history.json");
        let pref_path = tmp.with_extension("cookie_browser");

        let v1 = Video {
            id: "11111111111".into(),
            title: "First Background Video".into(),
            channel: "Creator".into(),
            duration: "10:00".into(),
            is_live: false,
            view_count: Some(500),
            views_display: "500".into(),
            age_display: "2 weeks ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=11111111111".into(),
            relevance_rank: 0,
        };
        let v2 = Video {
            id: "22222222222".into(),
            title: "Second Audio Track".into(),
            channel: "Creator".into(),
            duration: "4:00".into(),
            is_live: false,
            view_count: Some(900),
            views_display: "900".into(),
            age_display: "1 week ago".into(),
            upload_ts: Some(1_701_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=22222222222".into(),
            relevance_rank: 1,
        };

        let (tx1, mut rx1) = oneshot::channel();
        let (tx2, _rx2) = oneshot::channel();
        app.downloads.push(DownloadJob {
            id: 10,
            video: v2.clone(),
            kind: DownloadKind::AudioMp3,
            used_cookies: None,
            stage: DownloadStage::Starting,
            cancelling: false,
            finished_msg: None,
            last_error: None,
            cancel_tx: Some(tx2),
            task: None,
        });
        app.downloads.push(DownloadJob {
            id: 9,
            video: v1.clone(),
            kind: DownloadKind::Video {
                format: "best".into(),
                label: "1080p  · Full HD".into(),
            },
            used_cookies: None,
            stage: DownloadStage::Starting,
            cancelling: false,
            finished_msg: None,
            last_error: None,
            cancel_tx: Some(tx1),
            task: None,
        });
        app.screen = Screen::Browse;
        app.videos = vec![v1, v2];
        app.rebuild_filtered(None);
        app.modal = Some(Modal::Download { selected: 0 });

        // 1. Esc hides active downloads to background instead of cancelling them
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert_eq!(app.active_download_count(), 2);
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.message.contains("background"))
        );

        // 2. Independent background progress updates & completion toast while modal is closed
        app.handle_message(AppMessage::Download {
            download_id: 9,
            event: DownloadEvent::Progress(DownloadStage::Downloading {
                percent: 45.0,
                speed: "8.0MiB/s".into(),
                eta: "00:15".into(),
            }),
        });
        app.handle_message(AppMessage::Download {
            download_id: 10,
            event: DownloadEvent::Finished {
                exit_code: 0,
                saved_name: Some("Second Audio Track.mp3".into()),
            },
        });
        assert_eq!(app.active_download_count(), 1);
        assert!(app.downloads_unseen_done);
        assert!(app.toast.as_ref().is_some_and(
            |t| t.kind == ToastKind::Ok && t.message.contains("Second Audio Track.mp3")
        ));

        // 3. Clicking the top-bar Progress Pill opens Downloads modal & clears unseen flag
        let areas = RenderAreas {
            list_area: Rect::default(),
            history_area: Rect::default(),
            download_pill_area: Rect::new(50, 0, 18, 1),
        };
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 55,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        assert!(app.handle_mouse(click, &areas));
        assert!(matches!(app.modal, Some(Modal::Download { selected: 0 })));
        assert!(!app.downloads_unseen_done);

        // 4. 'C' clears finished downloads while keeping the active job running
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.downloads.len(), 1);
        assert_eq!(app.downloads[0].id, 9);

        // 5. 'B' sends back to background; empty Enter on Search & Ctrl+C both trigger ConfirmQuitDownloads guard
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(app.modal.is_none());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.screen, Screen::Search);
        assert!(app.search_input.is_empty());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.should_quit);
        assert!(matches!(
            app.modal,
            Some(Modal::ConfirmQuitDownloads { active_count: 1 })
        ));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.screen, Screen::Browse);
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(!app.should_quit);
        assert!(matches!(
            app.modal,
            Some(Modal::ConfirmQuitDownloads { active_count: 1 })
        ));

        // 'T' jumps from ConfirmQuitDownloads straight to Downloads manager
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::Download { selected: 0 })));

        // 'X' cancels the active download cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(app.downloads[0].cancelling);
        assert!(rx1.try_recv().is_ok());

        // ConfirmQuitDownloads auto-dismisses cleanly if the last active download finishes
        app.modal = Some(Modal::ConfirmQuitDownloads { active_count: 1 });
        app.handle_message(AppMessage::Download {
            download_id: 9,
            event: DownloadEvent::Cancelled,
        });
        assert!(app.modal.is_none());

        // ConfirmQuitDownloads 'Y' confirms exit when active downloads exist
        app.modal = Some(Modal::ConfirmQuitDownloads { active_count: 1 });
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.should_quit);
        assert!(app.modal.is_none());

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&wh_path);
        let _ = std::fs::remove_file(&pref_path);
    }

    #[test]
    fn test_double_click_state_resets_across_filter_and_keypress() {
        let (mut app, tmp) = make_app_with_history(&[]);
        let wh_path = tmp.with_extension("watch_history.json");
        let pref_path = tmp.with_extension("cookie_browser");
        app.config.mode = LaunchMode::Audio; // Direct play on double-click without format fetch
        app.screen = Screen::Browse;
        app.videos = vec![
            Video {
                id: "11111111111".into(),
                title: "Alpha Video".into(),
                channel: "Creator".into(),
                duration: "5:00".into(),
                is_live: false,
                view_count: Some(100),
                views_display: "100".into(),
                age_display: "1d ago".into(),
                upload_ts: Some(1_701_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=11111111111".into(),
                relevance_rank: 0,
            },
            Video {
                id: "22222222222".into(),
                title: "Lofi Beats".into(),
                channel: "Music".into(),
                duration: "10:00".into(),
                is_live: false,
                view_count: Some(200),
                views_display: "200".into(),
                age_display: "2d ago".into(),
                upload_ts: Some(1_700_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=22222222222".into(),
                relevance_rank: 1,
            },
        ];
        app.rebuild_filtered(None);

        let areas = RenderAreas {
            list_area: Rect::new(0, 2, 60, 10),
            history_area: Rect::default(),
            download_pill_area: Rect::default(),
        };
        let click_row0 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 2,
            modifiers: KeyModifiers::NONE,
        };

        // First click selects row 0 without triggering playback
        assert!(app.handle_mouse(click_row0, &areas));
        assert!(app.pending_playback.is_none());

        // Typing a fuzzy-filter character changes row 0 and must reset double-click state
        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert!(app.handle_mouse(click_row0, &areas));
        assert!(
            app.pending_playback.is_none(),
            "clicking row 0 right after filtering must not falsely double-click a different video"
        );

        // Consecutive click on the SAME unfiltered row without intervening keys triggers double-click
        assert!(app.handle_mouse(click_row0, &areas));
        assert!(app.pending_playback.is_some());

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&wh_path);
        let _ = std::fs::remove_file(&pref_path);
    }

    #[tokio::test]
    async fn test_format_prewarm_debounce_cancel_cache_and_inflight_adoption() {
        let (mut app, tmp) = make_app_with_history(&[]);
        let wh_path = tmp.with_extension("watch_history.json");
        let pref_path = tmp.with_extension("cookie_browser");

        app.screen = Screen::Browse;
        app.videos = vec![
            Video {
                id: "11111111111".into(),
                title: "First Video".into(),
                channel: "Creator".into(),
                duration: "5:00".into(),
                is_live: false,
                view_count: Some(100),
                views_display: "100".into(),
                age_display: "1d ago".into(),
                upload_ts: Some(1_701_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=11111111111".into(),
                relevance_rank: 0,
            },
            Video {
                id: "22222222222".into(),
                title: "Second Video".into(),
                channel: "Creator".into(),
                duration: "8:00".into(),
                is_live: false,
                view_count: Some(200),
                views_display: "200".into(),
                age_display: "2d ago".into(),
                upload_ts: Some(1_700_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=22222222222".into(),
                relevance_rank: 1,
            },
        ];
        app.rebuild_filtered(None);

        // 1. Audio mode does NOT schedule speculative format pre-warming
        app.config.mode = LaunchMode::Audio;
        app.sync_format_prewarm_schedule();
        assert!(app.next_prewarm_deadline().is_none());

        // 2. Default mode (`quality = "ask"`) schedules 350ms debounce for selected video
        app.config.mode = LaunchMode::Default;
        app.sync_format_prewarm_schedule();
        assert_eq!(
            app.format_prewarm_deadline
                .as_ref()
                .map(|(id, _)| id.as_str()),
            Some("11111111111")
        );

        // 3. Simulate an in-flight pre-warm on video 1; moving to video 2 aborts it & clears attempted
        let dummy_handle = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        app.format_prewarm_attempted.insert("11111111111".into());
        app.format_prewarm_in_flight = Some(InFlightFormatPrewarm {
            req_id: 77,
            video_id: "11111111111".into(),
            cookie_source: None,
            task: dummy_handle,
        });
        app.move_selection(1);
        app.sync_format_prewarm_schedule();
        assert!(app.format_prewarm_in_flight.is_none());
        assert!(
            !app.format_prewarm_attempted.contains("11111111111"),
            "aborted pre-warm must allow re-attempting when returning to video 1"
        );
        assert_eq!(
            app.format_prewarm_deadline
                .as_ref()
                .map(|(id, _)| id.as_str()),
            Some("22222222222")
        );

        // 4. Zero-waste adoption: pressing Enter while video 2 pre-warm is in flight adopts `req_id` & task
        let adopt_handle = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        app.format_prewarm_attempted.insert("22222222222".into());
        app.format_prewarm_in_flight = Some(InFlightFormatPrewarm {
            req_id: 88,
            video_id: "22222222222".into(),
            cookie_source: None,
            task: adopt_handle,
        });
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.format_prewarm_in_flight.is_none());
        match &app.modal {
            Some(Modal::Resolution {
                req_id,
                loading,
                video,
                ..
            }) => {
                assert_eq!(*req_id, 88);
                assert!(*loading);
                assert_eq!(video.id, "22222222222");
            }
            other => panic!("expected adopted Resolution modal, got {other:?}"),
        }

        // 5. Delivering FormatsLoaded populates both the adopted modal AND format_cache
        app.handle_message(AppMessage::FormatsLoaded {
            req_id: 88,
            video_id: "22222222222".into(),
            result: FormatFetchResult::Ok(vec![
                FormatOption::best_auto(),
                FormatOption::for_height(1080),
                FormatOption::for_height(720),
            ]),
            tried_cookies: None,
        });
        match &app.modal {
            Some(Modal::Resolution {
                loading, options, ..
            }) => {
                assert!(!*loading);
                assert_eq!(options.len(), 3);
            }
            other => panic!("expected loaded Resolution modal, got {other:?}"),
        }
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());

        // 6. Subsequent Ctrl+D / Enter on cached video opens instantly with loading == false
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        match &app.modal {
            Some(Modal::Resolution {
                loading, options, ..
            }) => {
                assert!(!*loading, "pre-warmed cache hit must open with 0ms wait");
                assert_eq!(options.len(), 3);
            }
            other => panic!("expected instant Resolution modal, got {other:?}"),
        }

        app.cancel_active_tasks().await;
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&wh_path);
        let _ = std::fs::remove_file(&pref_path);
    }
}
