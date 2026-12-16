use super::*;

pub fn clamp_history_scroll(
    scroll_offset: &mut usize,
    hist_idx: Option<usize>,
    viewport_height: usize,
    total: usize,
) {
    let vh = viewport_height.max(1);
    if let Some(sel) = hist_idx {
        if sel < *scroll_offset {
            *scroll_offset = sel;
        } else if sel >= *scroll_offset + vh {
            *scroll_offset = sel + 1 - vh;
        }
    }
    if total <= vh {
        *scroll_offset = 0;
    } else {
        let max_scroll = total - vh;
        *scroll_offset = (*scroll_offset).min(max_scroll);
    }
}

impl App {
    /// Returns the history list currently visible on the Search screen (zero string clones).
    /// When navigating history with ↓/↑ (`hist_idx.is_some()`), stays filtered by `saved_draft`
    /// so the list doesn't collapse while stepping through items.
    pub fn visible_history(&self) -> Vec<&str> {
        let filter_src = if self.hist_idx.is_some() {
            self.saved_draft.as_str()
        } else {
            self.search_input.as_str()
        };
        self.history.filtered(filter_src)
    }

    pub fn adjust_history_scroll(&mut self, total: usize) {
        clamp_history_scroll(
            &mut self.hist_scroll_offset,
            self.hist_idx,
            self.hist_viewport_height,
            total,
        );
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
        self.auto_load_paused = false;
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
        let anchor_ts = now_unix_secs();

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
                            && let Ok(page) = fetch_playlist_innertube_page(
                                &client,
                                Some(&list_id),
                                None,
                                0,
                                anchor_ts,
                            )
                            .await
                            && !page.videos.is_empty()
                        {
                            let title = page.title.unwrap_or_else(|| list_id.clone());
                            let cont = page.continuation.map(|token| Continuation::Browse {
                                token,
                                default_channel: None,
                                default_channel_url: None,
                                anchor_ts,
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
                                fetch_channel_innertube_page(&client, &url, &label, 0, anchor_ts)
                                    .await
                            && !page.videos.is_empty()
                        {
                            let ch_name = page.title.unwrap_or_else(|| label.clone());
                            let ch_url = page.channel_url;
                            let cont = page.continuation.map(|token| Continuation::Browse {
                                token,
                                default_channel: Some(ch_name.clone()),
                                default_channel_url: ch_url,
                                anchor_ts,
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
                match search_innertube_page(&client, &trimmed, None, 0, anchor_ts).await {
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
                            anchor_ts,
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
                            match search_innertube_page(
                                &client,
                                &trimmed,
                                Some(&tok),
                                rank_offset,
                                anchor_ts,
                            )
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
                                            anchor_ts,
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

        if manual {
            self.auto_load_paused = false;
        }
        self.is_loading_more = true;
        let sid = self.search_id;
        let rank_offset = self.videos.len();
        let client = self.http_client.clone();
        let tx = self.tx.clone();

        self.load_more_task = Some(tokio::spawn(async move {
            match cont {
                Continuation::Search {
                    query,
                    token,
                    anchor_ts,
                } => {
                    match search_innertube_page(
                        &client,
                        &query,
                        Some(&token),
                        rank_offset,
                        anchor_ts,
                    )
                    .await
                    {
                        Ok(page) if !page.videos.is_empty() => {
                            let next = page.continuation.map(|tok| Continuation::Search {
                                query,
                                token: tok,
                                anchor_ts,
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
                Continuation::Browse {
                    token,
                    default_channel,
                    default_channel_url,
                    anchor_ts,
                } => {
                    match fetch_browse_innertube_page(
                        &client,
                        None,
                        Some(&token),
                        rank_offset,
                        anchor_ts,
                        default_channel.as_deref(),
                        default_channel_url.as_deref(),
                    )
                    .await
                    {
                        Ok(page) if !page.videos.is_empty() => {
                            let next = page.continuation.map(|tok| Continuation::Browse {
                                token: tok,
                                default_channel,
                                default_channel_url,
                                anchor_ts,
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

    pub(super) fn handle_search_mouse(&mut self, mouse: MouseEvent, history_area: Rect) -> bool {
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
                    let rel_row = (mouse.row - history_area.y) as usize;
                    let idx = self.hist_scroll_offset + rel_row;
                    let (vis_len, entry) = {
                        let vis = self.visible_history();
                        (vis.len(), vis.get(idx).map(|s| (*s).to_string()))
                    };
                    if let Some(entry) = entry {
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
                        self.adjust_history_scroll(vis_len);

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
    pub(super) fn step_history_down(&mut self) -> bool {
        let (vis_len, next_idx, next_entry) = {
            let vis = self.visible_history();
            if vis.is_empty() {
                return false;
            }
            match self.hist_idx {
                None => (vis.len(), 0, vis[0].to_string()),
                Some(i) if i + 1 < vis.len() => (vis.len(), i + 1, vis[i + 1].to_string()),
                _ => return false,
            }
        };
        if self.hist_idx.is_none() {
            self.saved_draft = self.search_input.clone();
        }
        self.hist_idx = Some(next_idx);
        self.search_input = next_entry;
        self.search_cursor = self.search_input.chars().count();
        self.adjust_history_scroll(vis_len);
        true
    }

    /// Move selection UP visually in the Recent history list (and back to search draft past item 0).
    pub(super) fn step_history_up(&mut self) -> bool {
        match self.hist_idx {
            Some(i) if i > 0 => {
                let prev = i - 1;
                let (vis_len, prev_entry) = {
                    let vis = self.visible_history();
                    (vis.len(), vis.get(prev).map(|s| (*s).to_string()))
                };
                self.hist_idx = Some(prev);
                if let Some(item) = prev_entry {
                    self.search_input = item;
                }
                self.search_cursor = self.search_input.chars().count();
                self.adjust_history_scroll(vis_len);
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

    pub(super) fn delete_selected_history(&mut self) {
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

        let target = self.visible_history().get(idx).map(|s| (*s).to_string());
        let Some(target) = target else {
            self.hist_idx = None;
            return;
        };

        if self.history.remove(&target) {
            let next_state = {
                let new_vis = self.visible_history();
                if new_vis.is_empty() {
                    None
                } else {
                    let next_idx = idx.min(new_vis.len() - 1);
                    Some((new_vis.len(), next_idx, new_vis[next_idx].to_string()))
                }
            };
            if let Some((new_len, next_idx, next_entry)) = next_state {
                self.hist_idx = Some(next_idx);
                self.search_input = next_entry;
                self.adjust_history_scroll(new_len);
            } else {
                self.hist_idx = None;
                self.hist_scroll_offset = 0;
                self.search_input = self.saved_draft.clone();
            }
            self.search_cursor = self.search_input.chars().count();
            self.set_toast(
                ToastKind::Ok,
                format!("Removed \"{target}\" from history."),
                2,
            );
        }
    }

    pub(super) fn handle_search_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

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
            KeyCode::Right if ctrl || alt => {
                let len = self.search_input.chars().count();
                if self.search_cursor == len {
                    if let Some((full, _)) = self.ghost_suggestion() {
                        self.search_input = full;
                        self.search_cursor = self.search_input.chars().count();
                        self.hist_idx = None;
                        self.hist_scroll_offset = 0;
                    }
                } else {
                    self.search_cursor = next_word_cursor(&self.search_input, self.search_cursor);
                }
            }
            KeyCode::Char('f' | 'F') if alt && !ctrl => {
                let len = self.search_input.chars().count();
                if self.search_cursor == len {
                    if let Some((full, _)) = self.ghost_suggestion() {
                        self.search_input = full;
                        self.search_cursor = self.search_input.chars().count();
                        self.hist_idx = None;
                        self.hist_scroll_offset = 0;
                    }
                } else {
                    self.search_cursor = next_word_cursor(&self.search_input, self.search_cursor);
                }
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
            KeyCode::Left if ctrl || alt => {
                self.search_cursor = prev_word_cursor(&self.search_input, self.search_cursor);
            }
            KeyCode::Char('b' | 'B') if alt && !ctrl => {
                self.search_cursor = prev_word_cursor(&self.search_input, self.search_cursor);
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
            KeyCode::Backspace if alt || ctrl => {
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

    /// Open the channel of the currently selected Browse video (`Ctrl+G`) without modifying
    /// search history. Resolves missing channel URLs (e.g., older Watch History entries) via
    /// InnerTube `/player` before fetching the channel's `/videos` tab.
    pub fn open_selected_channel(&mut self) {
        let Some(video) = self.selected_video().cloned() else {
            return;
        };
        self.open_channel_for_video(video);
    }

    pub(super) fn open_channel_for_video(&mut self, video: Video) {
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
        let sid = self.search_id;
        self.is_searching = true;
        self.is_loading_more = false;
        self.auto_load_paused = false;
        self.search_error = None;

        let fallback_label = if video.channel.is_empty() || video.channel == "Unknown" {
            "Channel".to_string()
        } else {
            video.channel.clone()
        };
        self.set_toast(
            ToastKind::Info,
            format!("Opening channel {fallback_label}..."),
            4,
        );

        let client = self.http_client.clone();
        let tx = self.tx.clone();
        let force_ytdlp = self.config.force_ytdlp_search;
        let js_args = self.config.ytdlp_js_args.clone();
        let explicit_cookies = self.config.explicit_cookies.clone();
        let known_url = video.channel_url;
        let video_id = video.id;
        let anchor_ts = now_unix_secs();

        self.search_task = Some(tokio::spawn(async move {
            let channel_url = match known_url {
                Some(u) => Some(u),
                None => resolve_video_channel_url(&client, &video_id).await,
            };
            let Some(url) = channel_url else {
                let _ = tx.send(AppMessage::SearchFailed {
                    search_id: sid,
                    error: format!("Could not resolve channel for {fallback_label}."),
                });
                return;
            };

            if !force_ytdlp
                && let Ok(page) =
                    fetch_channel_innertube_page(&client, &url, &fallback_label, 0, anchor_ts).await
                && !page.videos.is_empty()
            {
                let ch_name = page.title.unwrap_or_else(|| fallback_label.clone());
                let ch_url = page.channel_url.or(Some(url));
                let cont = page.continuation.map(|token| Continuation::Browse {
                    token,
                    default_channel: Some(ch_name.clone()),
                    default_channel_url: ch_url,
                    anchor_ts,
                });
                let _ = tx.send(AppMessage::PlaylistLoaded {
                    search_id: sid,
                    source: BrowseSource::Channel(ch_name),
                    videos: page.videos,
                    continuation: cont,
                    focus_video_id: None,
                    start_secs: None,
                });
                return;
            }

            match fetch_playlist_or_channel_ytdlp(&url, &js_args, explicit_cookies.as_ref()).await {
                Ok((title, videos)) if !videos.is_empty() => {
                    let _ = tx.send(AppMessage::PlaylistLoaded {
                        search_id: sid,
                        source: BrowseSource::Channel(title.unwrap_or(fallback_label)),
                        videos,
                        continuation: None,
                        focus_video_id: None,
                        start_secs: None,
                    });
                }
                Ok(_) => {
                    let _ = tx.send(AppMessage::SearchFailed {
                        search_id: sid,
                        error: format!("No videos found for {fallback_label}."),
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

    pub(super) fn open_search_screen(&mut self) {
        if self.is_searching {
            if let Some(h) = self.search_task.take() {
                h.abort();
            }
            self.search_id = self.search_id.wrapping_add(1);
            self.is_searching = false;
        }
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
}
