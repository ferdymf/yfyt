use super::*;

impl App {
    pub(super) fn handle_modal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt_or_super = key
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SUPER);

        let mut close_modal = false;
        let mut run_video_action: Option<(Video, VideoAction, bool)> = None;
        let mut launch_download: Option<(Video, DownloadKind, Option<CookieSource>)> = None;
        let mut launch_play: Option<PlaybackRequest> = None;
        let mut confirm_clear_history = false;
        let mut confirm_clear_watch_history = false;
        let mut confirm_quit = false;
        let mut open_downloads = false;
        let mut dl_cancel_or_remove: Option<usize> = None;
        let mut dl_retry: Option<usize> = None;
        let mut dl_clear_finished = false;
        let mut dl_background_toast = false;
        let mut approve_cookie: Option<(PendingCookieAction, CookieSource, bool)> = None;
        let mut forget_saved_cookie = false;
        let help_max = self.help_max_scroll;
        let downloads_len = self.downloads.len();
        let video_container = self.config.video_format;
        let has_active_dl = self.has_active_downloads();
        let selected_dl_active = match self.modal {
            Some(Modal::Download { selected, .. }) => self
                .downloads
                .get(selected.min(downloads_len.saturating_sub(1)))
                .is_some_and(DownloadJob::is_active),
            _ => false,
        };

        if let Some(modal) = &mut self.modal {
            match modal {
                Modal::Actions {
                    video,
                    items,
                    selected,
                    resume_secs,
                    resume_enabled,
                    ..
                } => match key.code {
                    KeyCode::Esc => {
                        close_modal = true;
                    }
                    KeyCode::Char('q' | 'Q') if !ctrl && !alt_or_super => {
                        close_modal = true;
                    }
                    KeyCode::Char('c') if ctrl => {
                        close_modal = true;
                    }
                    KeyCode::Char('0') if !ctrl && !alt_or_super && resume_secs.is_some() => {
                        *resume_enabled = !*resume_enabled;
                    }
                    KeyCode::Up => {
                        if !items.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Char('k') if !ctrl && !alt_or_super => {
                        if !items.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Char('p') if ctrl => {
                        if !items.is_empty() {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Down => {
                        if *selected + 1 < items.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Char('j') if !ctrl && !alt_or_super => {
                        if *selected + 1 < items.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Char('n') if ctrl => {
                        if *selected + 1 < items.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Home => {
                        *selected = 0;
                    }
                    KeyCode::End => {
                        if !items.is_empty() {
                            *selected = items.len() - 1;
                        }
                    }
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        if let Some(&act) = items.get(*selected) {
                            run_video_action = Some((video.clone(), act, *resume_enabled));
                        }
                        close_modal = true;
                    }
                    KeyCode::Char('p' | 'P') if !ctrl && !alt_or_super => {
                        if items.contains(&VideoAction::Play) {
                            run_video_action =
                                Some((video.clone(), VideoAction::Play, *resume_enabled));
                            close_modal = true;
                        } else if items.contains(&VideoAction::PlayAudio) {
                            run_video_action =
                                Some((video.clone(), VideoAction::PlayAudio, *resume_enabled));
                            close_modal = true;
                        }
                    }
                    KeyCode::Char('r' | 'R') if !alt_or_super => {
                        run_video_action = Some((
                            video.clone(),
                            VideoAction::ChooseResolution,
                            *resume_enabled,
                        ));
                        close_modal = true;
                    }
                    KeyCode::Char('d' | 'D')
                        if !alt_or_super && items.contains(&VideoAction::DownloadVideo) =>
                    {
                        run_video_action =
                            Some((video.clone(), VideoAction::DownloadVideo, *resume_enabled));
                        close_modal = true;
                    }
                    KeyCode::Char('a' | 'A')
                        if !alt_or_super && items.contains(&VideoAction::DownloadAudio) =>
                    {
                        run_video_action =
                            Some((video.clone(), VideoAction::DownloadAudio, *resume_enabled));
                        close_modal = true;
                    }
                    KeyCode::Char('y' | 'Y')
                        if !alt_or_super && items.contains(&VideoAction::CopyUrl) =>
                    {
                        run_video_action =
                            Some((video.clone(), VideoAction::CopyUrl, *resume_enabled));
                        close_modal = true;
                    }
                    KeyCode::Char('g' | 'G')
                        if !alt_or_super && items.contains(&VideoAction::OpenChannel) =>
                    {
                        run_video_action =
                            Some((video.clone(), VideoAction::OpenChannel, *resume_enabled));
                        close_modal = true;
                    }
                    KeyCode::Char('x' | 'X')
                        if !alt_or_super
                            && items.contains(&VideoAction::RemoveFromWatchHistory) =>
                    {
                        run_video_action = Some((
                            video.clone(),
                            VideoAction::RemoveFromWatchHistory,
                            *resume_enabled,
                        ));
                        close_modal = true;
                    }
                    _ => {}
                },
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
                    KeyCode::Char('q' | 'Q') if !ctrl => {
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
                                        container: video_container,
                                    },
                                    cookie_src,
                                ));
                            }
                        }
                        close_modal = true;
                    }
                    _ => {}
                },
                Modal::Download { selected, .. } => {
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
                        KeyCode::Char('r' | 'R') if !ctrl => {
                            if downloads_len > 0 {
                                dl_retry = Some(*selected);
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
                    KeyCode::Char('q' | 'Q') if !ctrl => {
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
                    KeyCode::Char('n' | 'N' | 'q' | 'Q') if !ctrl => {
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
                    KeyCode::Char('n' | 'N' | 'q' | 'Q') if !ctrl => {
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
                    KeyCode::Char('n' | 'N' | 'q' | 'Q') if !ctrl => {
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
        if let Some((video, action, resume_enabled)) = run_video_action {
            self.execute_video_action(video, action, resume_enabled);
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
                } else if let Some(Modal::Download { selected, .. }) = &mut self.modal {
                    *selected = (*selected).min(self.downloads.len() - 1);
                }
            }
        }
        if let Some(idx) = dl_retry
            && idx < self.downloads.len()
            && self.downloads[idx].is_retryable()
        {
            let job_id = self.downloads[idx].id;
            let video_id = self.downloads[idx].video.id.clone();
            let err_str = self.downloads[idx]
                .last_error
                .as_deref()
                .unwrap_or("")
                .to_string();
            let is_failed = self.downloads[idx].is_failed();
            let prev_cookies = self.downloads[idx].used_cookies.clone();
            let auth_err = is_failed && is_auth_required_error(&err_str);
            let cookie_err = is_failed && prev_cookies.is_some() && is_cookie_read_error(&err_str);
            let current_cookie = self.cookie_for_video(&video_id);

            if !self.config.cookies_disabled
                && auth_err
                && prev_cookies.is_none()
                && current_cookie.is_none()
            {
                let video = self.downloads[idx].video.clone();
                let kind = self.downloads[idx].kind.clone();
                self.open_cookie_consent_modal(
                    PendingCookieAction::Download {
                        video,
                        kind,
                        replace_job_id: Some(job_id),
                    },
                    summarize_auth_error(&err_str),
                    None,
                );
            } else if !self.config.cookies_disabled
                && (cookie_err || (auth_err && prev_cookies.is_some()))
                && (current_cookie.is_none() || current_cookie == prev_cookies)
            {
                let video = self.downloads[idx].video.clone();
                let kind = self.downloads[idx].kind.clone();
                let tried_label = prev_cookies
                    .as_ref()
                    .map(CookieSource::display_label)
                    .unwrap_or_else(|| "Browser".to_string());
                let note = if cookie_err {
                    summarize_cookie_read_error(&err_str, &tried_label)
                } else {
                    format!(
                        "{tried_label} cookies were rejected (not signed in / unverified age). Try another browser."
                    )
                };
                self.open_cookie_consent_modal(
                    PendingCookieAction::Download {
                        video,
                        kind,
                        replace_job_id: Some(job_id),
                    },
                    "This video requires signed-in browser cookies.".to_string(),
                    Some(note),
                );
            } else {
                let prev = self.downloads.remove(idx);
                let effective = current_cookie.or(prev.used_cookies);
                self.start_download_with_cookies(prev.video, prev.kind, effective, true);
                self.set_toast(ToastKind::Info, "Retrying download...", 2);
            }
        }
        if dl_clear_finished {
            let before = self.downloads.len();
            self.downloads.retain(DownloadJob::is_active);
            let cleared = before.saturating_sub(self.downloads.len());
            if self.downloads.is_empty() {
                self.modal = None;
            } else if let Some(Modal::Download { selected, .. }) = &mut self.modal {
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
            self.filtered_has_watch_badges = false;
            if self.browse_source == BrowseSource::WatchHistory && !self.pop_browse_snapshot() {
                self.reset_browse_session_cache();
                self.videos.clear();
                self.filtered.clear();
                self.filtered_max_channel_width = 0;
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
            self.apply_cookie_approval(action, src, save_pref);
        }
        if let Some(req) = launch_play {
            self.queue_resolution_playback(req);
        }
        if let Some((video, kind, cookie_src)) = launch_download {
            let effective = cookie_src.or_else(|| self.cookie_for_video(&video.id));
            self.start_download_with_cookies(video, kind, effective, true);
        }
    }

    pub(super) fn queue_resolution_playback(&mut self, mut req: PlaybackRequest) {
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

    pub(super) fn confirm_resolution_at(&mut self, idx: usize) -> bool {
        if !matches!(
            &self.modal,
            Some(Modal::Resolution {
                loading: false,
                options,
                ..
            }) if idx < options.len()
        ) {
            return false;
        }
        let Some(Modal::Resolution {
            video,
            purpose,
            used_cookies,
            resume_secs,
            resume_enabled,
            from_url_timestamp,
            options,
            mut task,
            ..
        }) = self.modal.take()
        else {
            return false;
        };
        if let Some(h) = task.take() {
            h.abort();
        }
        let chosen = options[idx].clone();
        match purpose {
            ResolutionPurpose::Play => {
                let start_secs = if resume_enabled { resume_secs } else { None };
                self.queue_resolution_playback(PlaybackRequest {
                    video,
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
                    cookie_source: used_cookies,
                    start_secs,
                    from_url_timestamp: from_url_timestamp && resume_enabled,
                });
            }
            ResolutionPurpose::Download => {
                let effective = used_cookies.or_else(|| self.cookie_for_video(&video.id));
                let container = self.config.video_format;
                self.start_download_with_cookies(
                    video,
                    DownloadKind::Video {
                        format: chosen.ytdl_format,
                        label: chosen.label,
                        container,
                    },
                    effective,
                    true,
                );
            }
        }
        true
    }

    pub(super) fn apply_cookie_approval(
        &mut self,
        action: PendingCookieAction,
        src: CookieSource,
        save_pref: bool,
    ) {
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
            PendingCookieAction::Resolution {
                video,
                purpose,
                resume_enabled,
            } => {
                self.open_resolution_modal_with_cookies(
                    video,
                    purpose,
                    Some(src),
                    Some(format!("Fetching formats with {lbl} cookies...")),
                    Some(resume_enabled),
                );
            }
            PendingCookieAction::Play { mut req } => {
                req.cookie_source = Some(src);
                self.pending_playback = Some(req);
            }
            PendingCookieAction::Download {
                video,
                kind,
                replace_job_id,
            } => {
                if let Some(old_id) = replace_job_id {
                    self.downloads.retain(|j| j.id != old_id || j.is_active());
                }
                self.start_download_with_cookies(video, kind, Some(src), true);
            }
        }
    }
}
