use super::*;

impl App {
    /// Process an async background message. Returns `true` only when visible UI state changed,
    /// allowing the main event loop to skip redundant terminal redraws on background pre-warms
    /// and off-screen thumbnail prefetch completions.
    pub fn handle_message(&mut self, msg: AppMessage) -> bool {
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
                    return false;
                }
                if is_first_page {
                    self.is_searching = false;
                    self.browse_back_stack.clear();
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
                    self.auto_load_paused = false;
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
                    self.auto_load_paused = false;
                    self.rebuild_filtered(keep_id.as_deref());
                    self.thumbs_dirty = true;
                }
                true
            }
            AppMessage::DirectVideoLoaded {
                search_id,
                video,
                start_secs,
            } => {
                if search_id != self.search_id {
                    return false;
                }
                let video = *video;
                self.is_searching = false;
                self.is_loading_more = false;
                self.browse_back_stack.clear();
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
                if self.modal.is_none() {
                    self.open_actions_modal();
                }
                true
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
                    return false;
                }
                let pushed_snapshot = self.screen == Screen::Browse && !self.videos.is_empty();
                if pushed_snapshot {
                    self.push_browse_snapshot();
                } else {
                    self.browse_back_stack.clear();
                }
                self.is_searching = false;
                self.is_loading_more = false;
                self.auto_load_paused = false;
                if pushed_snapshot {
                    // Keep RAM thumbnail caches warm (like `open_watch_history`) so pressing `Esc`
                    // back to the previous Browse view restores previews instantly without re-decoding.
                    self.abort_format_prewarm();
                    self.filter_input.clear();
                    self.url_start_override = None;
                    self.last_browse_click = None;
                    self.thumb_generation.fetch_add(1, Ordering::AcqRel);
                    self.thumbs_in_flight.clear();
                    self.thumbs_failed.clear();
                } else {
                    self.reset_browse_session_cache();
                }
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
                if pushed_snapshot {
                    self.evict_distant_thumbs();
                }
                self.thumbs_dirty = true;
                true
            }
            AppMessage::SearchAutoDone { search_id } => {
                if search_id == self.search_id && self.is_loading_more {
                    self.is_loading_more = false;
                    true
                } else {
                    false
                }
            }
            AppMessage::LoadMoreEnded {
                search_id,
                exhausted,
                error,
                manual,
            } => {
                if search_id != self.search_id {
                    return false;
                }
                let was_loading = self.is_loading_more;
                let had_cont = self.continuation.is_some();
                self.is_loading_more = false;
                self.load_more_task = None;
                let mut showed_toast = false;
                if exhausted {
                    self.continuation = None;
                    self.auto_load_paused = false;
                    if manual {
                        self.set_toast(ToastKind::Info, "No more results to load.", 2);
                        showed_toast = true;
                    }
                } else if let Some(err) = error {
                    // Pause automatic pagination on transient network errors so scrolling near the
                    // bottom does not spam failing requests; manual Ctrl+L resumes immediately.
                    self.auto_load_paused = true;
                    if manual {
                        self.set_toast(ToastKind::Warn, format!("Failed to load more: {err}"), 3);
                        showed_toast = true;
                    }
                }
                was_loading || (exhausted && had_cont) || showed_toast
            }
            AppMessage::SearchFailed { search_id, error } => {
                if search_id != self.search_id {
                    return false;
                }
                self.is_searching = false;
                self.is_loading_more = false;
                self.search_error = Some(error.clone());
                self.set_toast(ToastKind::Err, error, 4);
                true
            }
            AppMessage::ThumbnailReady {
                video_id,
                generation,
                image,
                protocol,
            } => {
                if generation != self.current_thumb_generation() {
                    return false;
                }
                let affects_selected = self.selected_video().is_some_and(|v| v.id == video_id);
                self.thumbs_in_flight.remove(&video_id);
                self.thumbs_failed.remove(&video_id);
                // Ignore stale thumbnail from a previous search
                if self.videos.iter().any(|v| v.id == video_id) {
                    if let Some(img) = image {
                        self.decoded_images.insert(video_id.clone(), img);
                    }
                    self.thumb_protocols.insert(video_id, *protocol);
                    self.evict_distant_thumbs();
                    affects_selected
                } else {
                    false
                }
            }
            AppMessage::ThumbnailFailed {
                video_id,
                generation,
            } => {
                if generation != self.current_thumb_generation() {
                    return false;
                }
                let affects_selected = self.selected_video().is_some_and(|v| v.id == video_id);
                self.thumbs_in_flight.remove(&video_id);
                self.thumbs_failed.insert(video_id);
                affects_selected
            }
            AppMessage::ThumbnailCancelled {
                video_id,
                generation,
            } => {
                if generation != self.current_thumb_generation() {
                    return false;
                }
                self.thumbs_in_flight.remove(&video_id);
                if self.is_video_in_prefetch_window(&video_id) {
                    self.thumbs_dirty = true;
                }
                self.selected_video().is_some_and(|v| v.id == video_id)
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
                            self.insert_format_cache(video_id.clone(), options.clone());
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
                            return true;
                        }
                        false
                    }
                    FormatFetchResult::AuthRequired { reason } => {
                        self.auth_required_videos.insert(video_id.clone());
                        if !is_matching_modal {
                            return false;
                        }
                        let Some(Modal::Resolution {
                            video,
                            purpose,
                            resume_enabled,
                            ..
                        }) = self.modal.take()
                        else {
                            return false;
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
                                Some(resume_enabled),
                            );
                        } else {
                            let error_note = tried_cookies.map(|tried| {
                                format!(
                                    "{} cookies were rejected (not signed in / unverified age). Try another browser.",
                                    tried.display_label()
                                )
                            });
                            self.open_cookie_consent_modal(
                                PendingCookieAction::Resolution {
                                    video,
                                    purpose,
                                    resume_enabled,
                                },
                                reason,
                                error_note,
                            );
                        }
                        true
                    }
                    FormatFetchResult::CookieReadFailed { reason } => {
                        if !is_matching_modal {
                            return false;
                        }
                        let Some(Modal::Resolution {
                            video,
                            purpose,
                            resume_enabled,
                            ..
                        }) = self.modal.take()
                        else {
                            return false;
                        };
                        if self.config.cookies_disabled {
                            self.set_toast(ToastKind::Err, reason, 4);
                        } else {
                            self.open_cookie_consent_modal(
                                PendingCookieAction::Resolution {
                                    video,
                                    purpose,
                                    resume_enabled,
                                },
                                "This video requires signed-in browser cookies.".to_string(),
                                Some(reason),
                            );
                        }
                        true
                    }
                    FormatFetchResult::Failed { reason } => {
                        if !is_matching_modal {
                            return false;
                        }
                        if let Some(Modal::Resolution { loading, task, .. }) = &mut self.modal {
                            *loading = false;
                            *task = None;
                        }
                        self.set_toast(ToastKind::Warn, reason, 4);
                        true
                    }
                }
            }
            AppMessage::PlaybackAuthProbe { req, reason } => {
                let mut req = *req;
                let was_probing = self.probe_task.take().is_some();
                // Never hijack an active modal or Search screen if user already moved on
                if self.modal.is_some() || self.screen != Screen::Browse {
                    return was_probing;
                }
                let Some(reason) = reason else {
                    self.set_toast(
                        ToastKind::Err,
                        "Playback failed (video unavailable or network error).",
                        3,
                    );
                    return true;
                };
                self.auth_required_videos.insert(req.video.id.clone());
                if self.config.cookies_disabled {
                    self.set_toast(
                        ToastKind::Err,
                        format!("{reason} (--no-cookies is active)"),
                        4,
                    );
                    return true;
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
                true
            }
            AppMessage::Download { download_id, event } => {
                if matches!(event, DownloadEvent::ErrorLine(_)) {
                    if let Some(job) = self.downloads.iter_mut().find(|j| j.id == download_id)
                        && let DownloadEvent::ErrorLine(e) = event
                    {
                        let keep_existing =
                            job.last_error.as_deref().is_some_and(is_cookie_read_error)
                                && !is_cookie_read_error(&e);
                        if !keep_existing {
                            job.last_error = Some(e);
                        }
                    }
                    return false;
                }
                let mut dl_cookie_retry: Option<(usize, Video, DownloadKind, CookieSource)> = None;
                let mut dl_cookie_prompt: Option<(
                    usize,
                    u64,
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

                let mut changed = false;
                if let Some(pos) = self.downloads.iter().position(|j| j.id == download_id) {
                    let job = &mut self.downloads[pos];
                    let is_audio = matches!(job.kind, DownloadKind::Audio { .. });
                    match event {
                        DownloadEvent::Progress(s) => {
                            let stage_changed =
                                std::mem::discriminant(&job.stage) != std::mem::discriminant(&s);
                            let phase_changed = matches!(
                                (&job.stage, &s),
                                (
                                    DownloadStage::Downloading { phase: p1, .. },
                                    DownloadStage::Downloading { phase: p2, .. }
                                ) if p1 != p2
                            );
                            job.sync_display_percent_for_stage(&s, phase_changed);
                            job.stage = s;
                            // When the Downloads modal is hidden, the 33ms animation tick already
                            // updates the top-bar Progress Pill; only force immediate redraws on
                            // stage/phase transitions or when the modal is open.
                            if modal_open || stage_changed || phase_changed {
                                changed = true;
                            }
                        }
                        DownloadEvent::ErrorLine(_) => {
                            unreachable!("DownloadEvent::ErrorLine handled before main match")
                        }
                        DownloadEvent::Finished {
                            exit_code,
                            saved_name,
                        } => {
                            changed = true;
                            job.cancel_tx = None;
                            job.task = None;
                            job.cancelling = false;
                            job.display_percent = None;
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
                                            job.id,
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
                                        job.id,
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
                            changed = true;
                            job.cancel_tx = None;
                            job.task = None;
                            job.cancelling = false;
                            job.display_percent = None;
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
                            changed = true;
                            job.cancel_tx = None;
                            job.task = None;
                            job.cancelling = false;
                            job.display_percent = None;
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
                } else if let Some((pos, job_id, video, kind, reason, error_note)) =
                    dl_cookie_prompt
                {
                    // Mark the failed job finished & keep it in `self.downloads` so cancelling
                    // `CookieConsent` (`Esc`) never loses the retryable download entry.
                    if let Some(job) = self.downloads.get_mut(pos) {
                        job.finished_msg = Some((
                            ToastKind::Err,
                            "Requires browser cookies — press R to select browser & retry."
                                .to_string(),
                        ));
                    }
                    self.downloads_unseen_done = true;
                    if self.modal.is_none() || modal_open {
                        self.open_cookie_consent_modal(
                            PendingCookieAction::Download {
                                video,
                                kind,
                                replace_job_id: Some(job_id),
                            },
                            reason,
                            error_note,
                        );
                    } else if let Some(job) = self.downloads.get(pos) {
                        let title = job.video.title.clone();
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
                        changed = true;
                    } else if let Some(Modal::ConfirmQuitDownloads { active_count }) =
                        &mut self.modal
                        && *active_count != live
                    {
                        *active_count = live;
                        changed = true;
                    }
                }
                changed
            }
            AppMessage::ClipboardDone(res) => {
                match res {
                    Ok(ClipboardOutcome::Osc52(seq)) => {
                        self.pending_osc52 = Some(seq);
                        self.set_toast(ToastKind::Ok, "URL copied via OSC 52.", 2);
                    }
                    Ok(ClipboardOutcome::Command(_)) => {
                        self.set_toast(ToastKind::Ok, "URL copied to clipboard.", 2);
                    }
                    Err(e) => {
                        self.set_toast(ToastKind::Err, e, 3);
                    }
                }
                true
            }
        }
    }
}
