use super::*;

impl App {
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

        self.filtered_max_channel_width = self
            .filtered
            .iter()
            .map(|e| crate::ui::display_width(self.videos[e.video_idx].channel.as_str()))
            .max()
            .unwrap_or(0);
        self.refresh_filtered_watch_badges();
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

    /// Cap in-RAM encoded thumbnail protocols (48 entries) and Kitty decoded rebuild buffers
    /// (20 entries) while keeping entries near `selected` hot for zero-flicker scrolling.
    pub(super) fn evict_distant_thumbs(&mut self) {
        const MAX_RAM_PROTOCOLS: usize = 48;
        const MAX_RAM_DECODED: usize = 20;
        if self.thumb_protocols.len() <= MAX_RAM_PROTOCOLS
            && self.decoded_images.len() <= MAX_RAM_DECODED
        {
            return;
        }
        if self.thumb_protocols.len() > MAX_RAM_PROTOCOLS {
            let keep_lo = self.selected.saturating_sub(12);
            let keep_hi = (self.selected + 24).min(self.filtered.len());
            let mut keep_ids: HashSet<&str> =
                HashSet::with_capacity(keep_hi.saturating_sub(keep_lo));
            for entry in self.filtered.get(keep_lo..keep_hi).unwrap_or(&[]) {
                if let Some(v) = self.videos.get(entry.video_idx) {
                    keep_ids.insert(v.id.as_str());
                }
            }
            self.thumb_protocols
                .retain(|id, _| keep_ids.contains(id.as_str()));
        }
        if self.decoded_images.len() > MAX_RAM_DECODED {
            let keep_lo = self.selected.saturating_sub(6);
            let keep_hi = (self.selected + 14).min(self.filtered.len());
            let mut keep_ids: HashSet<&str> =
                HashSet::with_capacity(keep_hi.saturating_sub(keep_lo));
            for entry in self.filtered.get(keep_lo..keep_hi).unwrap_or(&[]) {
                if let Some(v) = self.videos.get(entry.video_idx) {
                    keep_ids.insert(v.id.as_str());
                }
            }
            self.decoded_images
                .retain(|id, _| keep_ids.contains(id.as_str()));
        }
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
        let generation = self.current_thumb_generation();
        self.thumb_focus_pos.store(cur, Ordering::Relaxed);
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
                let sem = self.thumb_sem.clone();
                let gen_counter = self.thumb_generation.clone();
                let focus_pos = self.thumb_focus_pos.clone();
                tokio::spawn(async move {
                    if gen_counter.load(Ordering::Acquire) != generation {
                        return;
                    }
                    let _permit = sem.acquire().await.ok();
                    if gen_counter.load(Ordering::Acquire) != generation {
                        return;
                    }
                    if pos.abs_diff(focus_pos.load(Ordering::Relaxed)) > 16 {
                        let _ = tx.send(AppMessage::ThumbnailCancelled {
                            video_id: vid,
                            generation,
                        });
                        return;
                    }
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
                    if gen_counter.load(Ordering::Acquire) != generation {
                        return;
                    }
                    if let Ok(protocol) = encoded {
                        let _ = tx.send(AppMessage::ThumbnailReady {
                            video_id: vid_encode,
                            generation,
                            image: None,
                            protocol: Box::new(protocol),
                        });
                    } else {
                        let _ = tx.send(AppMessage::ThumbnailFailed {
                            video_id: vid,
                            generation,
                        });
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
            let gen_counter = self.thumb_generation.clone();
            let focus_pos = self.thumb_focus_pos.clone();

            tokio::spawn(async move {
                if gen_counter.load(Ordering::Acquire) != generation {
                    return;
                }
                let _permit = sem.acquire().await.ok();
                if gen_counter.load(Ordering::Acquire) != generation {
                    return;
                }
                if pos.abs_diff(focus_pos.load(Ordering::Relaxed)) > 16 {
                    let _ = tx.send(AppMessage::ThumbnailCancelled {
                        video_id: vid,
                        generation,
                    });
                    return;
                }
                match load_or_fetch_and_encode_thumbnail(
                    client,
                    cache_dir,
                    vid.clone(),
                    thumb_url,
                    picker,
                    target_size,
                    gen_counter.clone(),
                    generation,
                )
                .await
                {
                    Some((image, protocol)) => {
                        if gen_counter.load(Ordering::Acquire) == generation {
                            let _ = tx.send(AppMessage::ThumbnailReady {
                                video_id: vid,
                                generation,
                                image,
                                protocol: Box::new(protocol),
                            });
                        }
                    }
                    None => {
                        if gen_counter.load(Ordering::Acquire) == generation {
                            let _ = tx.send(AppMessage::ThumbnailFailed {
                                video_id: vid,
                                generation,
                            });
                        }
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

        let prev_modal_disc = self.modal.as_ref().map(std::mem::discriminant);
        let prev_screen = self.screen;
        let had_filter = !self.filter_input.is_empty();
        let was_searching = self.is_searching;

        self.last_browse_click = None;
        self.last_history_click = None;
        self.last_cookie_click = None;

        if self.modal.is_some() {
            self.handle_modal_key(key);
        } else {
            match self.screen {
                Screen::Search => self.handle_search_key(key),
                Screen::Browse => self.handle_browse_key(key),
            }
        }

        let modal_changed = self.modal.as_ref().map(std::mem::discriminant) != prev_modal_disc;
        let switched_screen = self.screen != prev_screen;
        let cleared_filter_via_esc =
            key.code == KeyCode::Esc && had_filter && self.filter_input.is_empty();
        let started_search = !was_searching && self.is_searching;
        if modal_changed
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
        self.last_cookie_click = None;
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
        // Handle mouse events inside active modals (Actions, Resolution, CookieConsent, Download, Help)
        if matches!(self.modal, Some(Modal::Actions { .. })) {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    if let Some(Modal::Actions {
                        items, selected, ..
                    }) = &mut self.modal
                        && *selected + 1 < items.len()
                    {
                        *selected += 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::ScrollUp => {
                    if let Some(Modal::Actions { selected, .. }) = &mut self.modal
                        && *selected > 0
                    {
                        *selected -= 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if rect_contains(areas.modal_resume_area, mouse.column, mouse.row) {
                        if let Some(Modal::Actions {
                            resume_secs: Some(_),
                            resume_enabled,
                            ..
                        }) = &mut self.modal
                        {
                            *resume_enabled = !*resume_enabled;
                            return true;
                        }
                        return false;
                    }
                    if rect_contains(areas.actions_list_area, mouse.column, mouse.row) {
                        let rel = (mouse.row - areas.actions_list_area.y) as usize;
                        let idx = areas.actions_scroll_offset + rel;
                        let chosen = if let Some(Modal::Actions {
                            video,
                            items,
                            resume_enabled,
                            ..
                        }) = &self.modal
                        {
                            items
                                .get(idx)
                                .copied()
                                .map(|act| (video.clone(), act, *resume_enabled))
                        } else {
                            None
                        };
                        if let Some((video, action, resume_enabled)) = chosen {
                            self.modal = None;
                            self.execute_video_action(video, action, resume_enabled);
                            return true;
                        }
                        return false;
                    }
                    if areas.actions_modal_area.width > 0
                        && !rect_contains(areas.actions_modal_area, mouse.column, mouse.row)
                    {
                        self.modal = None;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::Down(MouseButton::Right) => {
                    if areas.actions_modal_area.width == 0
                        || rect_contains(areas.actions_modal_area, mouse.column, mouse.row)
                    {
                        return false;
                    }
                    self.modal = None;
                    if self.screen == Screen::Browse
                        && rect_contains(areas.list_area, mouse.column, mouse.row)
                    {
                        let rel_row = (mouse.row - areas.list_area.y) as usize;
                        let idx = self.scroll_offset + rel_row;
                        if idx < self.filtered.len() {
                            if self.selected != idx {
                                self.selected = idx;
                                self.adjust_scroll();
                                self.thumbs_dirty = true;
                                self.maybe_trigger_auto_load_more();
                            }
                            self.open_actions_modal();
                        }
                    }
                    return true;
                }
                _ => return false,
            }
        }

        // Handle mouse events inside active modals (Resolution, CookieConsent, Download, Help, Confirm*)
        if matches!(self.modal, Some(Modal::Resolution { .. })) {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    if let Some(Modal::Resolution {
                        options, selected, ..
                    }) = &mut self.modal
                        && *selected + 1 < options.len()
                    {
                        *selected += 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::ScrollUp => {
                    if let Some(Modal::Resolution { selected, .. }) = &mut self.modal
                        && *selected > 0
                    {
                        *selected -= 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if rect_contains(areas.modal_resume_area, mouse.column, mouse.row) {
                        if let Some(Modal::Resolution {
                            purpose: ResolutionPurpose::Play,
                            resume_secs: Some(_),
                            resume_enabled,
                            ..
                        }) = &mut self.modal
                        {
                            *resume_enabled = !*resume_enabled;
                            return true;
                        }
                        return false;
                    }
                    if rect_contains(areas.modal_list_area, mouse.column, mouse.row) {
                        let rel = (mouse.row - areas.modal_list_area.y) as usize;
                        let idx = areas.modal_scroll_offset + rel;
                        let can_confirm = matches!(
                            &self.modal,
                            Some(Modal::Resolution {
                                loading: false,
                                options,
                                ..
                            }) if idx < options.len()
                        );
                        if can_confirm {
                            return self.confirm_resolution_at(idx);
                        }
                        return false;
                    }
                    if areas.modal_area.width > 0
                        && !rect_contains(areas.modal_area, mouse.column, mouse.row)
                    {
                        if let Some(Modal::Resolution { task, .. }) = &mut self.modal
                            && let Some(h) = task.take()
                        {
                            h.abort();
                        }
                        self.modal = None;
                        return true;
                    }
                    return false;
                }
                _ => return false,
            }
        }

        if matches!(self.modal, Some(Modal::CookieConsent { .. })) {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    if let Some(Modal::CookieConsent {
                        browsers, selected, ..
                    }) = &mut self.modal
                        && *selected + 1 < browsers.len()
                    {
                        *selected += 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::ScrollUp => {
                    if let Some(Modal::CookieConsent { selected, .. }) = &mut self.modal
                        && *selected > 0
                    {
                        *selected -= 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if rect_contains(areas.modal_list_area, mouse.column, mouse.row) {
                        let rel = (mouse.row - areas.modal_list_area.y) as usize;
                        let idx = areas.modal_scroll_offset + rel;
                        let now = Instant::now();
                        let is_double = self.last_cookie_click.is_some_and(|(prev_i, prev_t)| {
                            prev_i == idx
                                && now.duration_since(prev_t)
                                    <= Duration::from_millis(DOUBLE_CLICK_MS)
                        });
                        let approved = if let Some(Modal::CookieConsent {
                            action,
                            browsers,
                            selected,
                            ..
                        }) = &mut self.modal
                        {
                            if idx >= browsers.len() {
                                return false;
                            }
                            *selected = idx;
                            if is_double {
                                Some((action.clone(), browsers[idx].to_cookie_source()))
                            } else {
                                None
                            }
                        } else {
                            return false;
                        };
                        if let Some((action, src)) = approved {
                            self.last_cookie_click = None;
                            self.modal = None;
                            self.apply_cookie_approval(action, src, false);
                        } else {
                            self.last_cookie_click = Some((idx, now));
                        }
                        return true;
                    }
                    if areas.modal_area.width > 0
                        && !rect_contains(areas.modal_area, mouse.column, mouse.row)
                    {
                        self.last_cookie_click = None;
                        self.modal = None;
                        return true;
                    }
                    return false;
                }
                _ => return false,
            }
        }

        if matches!(self.modal, Some(Modal::Download { .. })) {
            let len = self.downloads.len();
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    if let Some(Modal::Download { selected, .. }) = &mut self.modal
                        && *selected + 1 < len
                    {
                        *selected += 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::ScrollUp => {
                    if let Some(Modal::Download { selected, .. }) = &mut self.modal
                        && *selected > 0
                    {
                        *selected -= 1;
                        return true;
                    }
                    return false;
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if len > 1 && rect_contains(areas.modal_list_area, mouse.column, mouse.row) {
                        let rel = ((mouse.row - areas.modal_list_area.y) as usize) / 2;
                        let idx = areas.modal_scroll_offset + rel;
                        if idx < len
                            && let Some(Modal::Download { selected, .. }) = &mut self.modal
                            && *selected != idx
                        {
                            *selected = idx;
                            return true;
                        }
                        return false;
                    }
                    if areas.modal_area.width > 0
                        && !rect_contains(areas.modal_area, mouse.column, mouse.row)
                    {
                        self.modal = None;
                        if self.has_active_downloads() {
                            self.set_toast(
                                ToastKind::Info,
                                "Downloading in background — press Ctrl+T to view.",
                                3,
                            );
                        }
                        return true;
                    }
                    return false;
                }
                _ => return false,
            }
        }

        match &mut self.modal {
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
                MouseEventKind::Down(MouseButton::Left)
                    if areas.modal_area.width > 0
                        && !rect_contains(areas.modal_area, mouse.column, mouse.row) =>
                {
                    self.modal = None;
                    return true;
                }
                _ => return false,
            },
            Some(_) => {
                if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                    && areas.modal_area.width > 0
                    && !rect_contains(areas.modal_area, mouse.column, mouse.row)
                {
                    self.modal = None;
                    return true;
                }
                return false;
            }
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

    pub(super) fn handle_browse_mouse(&mut self, mouse: MouseEvent, list_area: Rect) -> bool {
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
                            self.open_actions_modal();
                        }
                        return true;
                    }
                }
                false
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if rect_contains(list_area, mouse.column, mouse.row) {
                    let rel_row = (mouse.row - list_area.y) as usize;
                    let idx = self.scroll_offset + rel_row;
                    if idx < self.filtered.len() {
                        self.last_browse_click = None;
                        if self.selected != idx {
                            self.selected = idx;
                            self.adjust_scroll();
                            self.thumbs_dirty = true;
                            self.maybe_trigger_auto_load_more();
                        }
                        self.open_actions_modal();
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }

    pub(super) fn copy_video_url(&self, url: String) {
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let res = copy_to_clipboard(&url);
            let _ = tx.send(AppMessage::ClipboardDone(res));
        });
    }

    pub(super) fn open_actions_modal(&mut self) {
        let Some(video) = self.selected_video().cloned() else {
            return;
        };
        let (resume_secs, from_url_timestamp) = self.resolve_start_secs(&video, false);
        let has_fixed_quality = self.config.default_quality != DefaultQuality::Ask;

        let mut items = match self.config.mode {
            LaunchMode::Default => {
                let mut v = vec![VideoAction::Play, VideoAction::PlayAudio];
                if has_fixed_quality {
                    v.push(VideoAction::ChooseResolution);
                }
                v.extend([
                    VideoAction::DownloadVideo,
                    VideoAction::DownloadAudio,
                    VideoAction::CopyUrl,
                    VideoAction::OpenChannel,
                ]);
                v
            }
            LaunchMode::Audio => {
                let mut v = vec![VideoAction::PlayAudio];
                if has_fixed_quality {
                    v.push(VideoAction::Play);
                }
                v.push(VideoAction::ChooseResolution);
                v.extend([
                    VideoAction::DownloadVideo,
                    VideoAction::DownloadAudio,
                    VideoAction::CopyUrl,
                    VideoAction::OpenChannel,
                ]);
                v
            }
            LaunchMode::Download => {
                let mut v = vec![
                    VideoAction::DownloadVideo,
                    VideoAction::DownloadAudio,
                    VideoAction::Play,
                    VideoAction::PlayAudio,
                ];
                if has_fixed_quality {
                    v.push(VideoAction::ChooseResolution);
                }
                v.extend([VideoAction::CopyUrl, VideoAction::OpenChannel]);
                v
            }
        };

        if self.browse_source == BrowseSource::WatchHistory {
            items.push(VideoAction::RemoveFromWatchHistory);
        }

        self.modal = Some(Modal::Actions {
            video,
            items,
            selected: 0,
            scroll: 0,
            resume_secs,
            resume_enabled: resume_secs.is_some(),
            from_url_timestamp,
        });
    }

    pub(super) fn execute_video_action(
        &mut self,
        video: Video,
        action: VideoAction,
        resume_enabled: bool,
    ) {
        match action {
            VideoAction::Play => {
                if let Some(h) = self.probe_task.take() {
                    h.abort();
                }
                if let Some(opt) = self.config.default_quality.to_format_option() {
                    let cookie_source = self.cookie_for_video(&video.id);
                    let (resolved_secs, from_url_timestamp) = self.resolve_start_secs(&video, true);
                    let start_secs = if resume_enabled { resolved_secs } else { None };
                    self.pending_playback = Some(PlaybackRequest {
                        video,
                        audio_only: false,
                        format: Some(opt.ytdl_format),
                        format_label: Some(opt.label),
                        cookie_source,
                        start_secs,
                        from_url_timestamp: from_url_timestamp && resume_enabled,
                    });
                } else {
                    self.open_resolution_modal(video, ResolutionPurpose::Play);
                    if !resume_enabled
                        && let Some(Modal::Resolution {
                            resume_enabled: re, ..
                        }) = &mut self.modal
                    {
                        *re = false;
                    }
                }
            }
            VideoAction::PlayAudio => {
                if let Some(h) = self.probe_task.take() {
                    h.abort();
                }
                let cookie_source = self.cookie_for_video(&video.id);
                let (resolved_secs, from_url_timestamp) = self.resolve_start_secs(&video, true);
                let start_secs = if resume_enabled { resolved_secs } else { None };
                self.pending_playback = Some(PlaybackRequest {
                    video,
                    audio_only: true,
                    format: None,
                    format_label: None,
                    cookie_source,
                    start_secs,
                    from_url_timestamp: from_url_timestamp && resume_enabled,
                });
            }
            VideoAction::ChooseResolution => {
                self.open_resolution_modal(video, ResolutionPurpose::Play);
                if !resume_enabled
                    && let Some(Modal::Resolution {
                        resume_enabled: re, ..
                    }) = &mut self.modal
                {
                    *re = false;
                }
            }
            VideoAction::DownloadVideo => {
                if self.config.mode == LaunchMode::Download
                    && let Some(opt) = self.config.default_quality.to_format_option()
                {
                    let container = self.config.video_format;
                    self.start_download(
                        video,
                        DownloadKind::Video {
                            format: opt.ytdl_format,
                            label: opt.label,
                            container,
                        },
                    );
                } else {
                    self.open_resolution_modal(video, ResolutionPurpose::Download);
                }
            }
            VideoAction::DownloadAudio => {
                let format = self.config.audio_format;
                self.start_download(video, DownloadKind::Audio { format });
            }
            VideoAction::CopyUrl => {
                self.copy_video_url(video.url);
            }
            VideoAction::OpenChannel => {
                self.open_channel_for_video(video);
            }
            VideoAction::RemoveFromWatchHistory => {
                self.delete_watch_history_entry(&video.id, &video.title);
            }
        }
    }

    pub(super) fn handle_browse_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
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
                if self.is_searching {
                    if let Some(handle) = self.search_task.take() {
                        handle.abort();
                    }
                    self.search_id = self.search_id.wrapping_add(1);
                    self.is_searching = false;
                    self.set_toast(ToastKind::Warn, "Channel load cancelled.", 2);
                } else if !self.filter_input.is_empty() {
                    let keep_id = self.selected_video().map(|v| v.id.clone());
                    self.filter_input.clear();
                    self.rebuild_filtered(keep_id.as_deref());
                    self.thumbs_dirty = true;
                } else if !self.pop_browse_snapshot() {
                    self.open_search_screen();
                }
            }
            KeyCode::Char('s') if ctrl => {
                self.open_search_screen();
            }
            KeyCode::Char('g') if ctrl => {
                self.open_selected_channel();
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
                if let Some(video) = self.selected_video() {
                    self.copy_video_url(video.url.clone());
                }
            }
            KeyCode::Char('d') if ctrl => {
                if let Some(video) = self.selected_video().cloned() {
                    self.open_resolution_modal(video, ResolutionPurpose::Download);
                }
            }
            KeyCode::Char('a') if ctrl => {
                if let Some(video) = self.selected_video().cloned() {
                    let format = self.config.audio_format;
                    self.start_download(video, DownloadKind::Audio { format });
                }
            }
            KeyCode::Enter => {
                self.open_actions_modal();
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
            KeyCode::Backspace if alt || ctrl => {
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

    pub(super) fn move_selection(&mut self, delta: isize) {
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

    pub(super) fn maybe_trigger_auto_load_more(&mut self) {
        if self.filter_input.is_empty()
            && !self.is_loading_more
            && !self.auto_load_paused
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
            || (self.modal.is_some() && !matches!(self.modal, Some(Modal::Actions { .. })))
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
            || (self.modal.is_some() && !matches!(self.modal, Some(Modal::Actions { .. })))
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

    pub(super) fn open_resolution_modal(&mut self, video: Video, purpose: ResolutionPurpose) {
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
        if let Some(cached) = self.get_format_cache(&video.id) {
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
                scroll: 0,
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
                scroll: 0,
                task: Some(inflight.task),
            });
            return;
        }

        self.open_resolution_modal_with_cookies(video, purpose, used_cookies, None, None);
    }

    pub(super) fn open_resolution_modal_with_cookies(
        &mut self,
        video: Video,
        purpose: ResolutionPurpose,
        cookie_source: Option<CookieSource>,
        custom_loading_msg: Option<String>,
        resume_enabled_override: Option<bool>,
    ) {
        self.abort_format_prewarm();
        self.format_req_id = self.format_req_id.wrapping_add(1);
        let req_id = self.format_req_id;
        let (resume_secs, from_url_timestamp) = if purpose == ResolutionPurpose::Play {
            self.resolve_start_secs(&video, false)
        } else {
            (None, false)
        };
        let resume_enabled = resume_secs.is_some() && resume_enabled_override.unwrap_or(true);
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
            resume_enabled,
            from_url_timestamp,
            options: initial_options,
            selected: 0,
            scroll: 0,
            task: Some(task),
        });
    }

    pub(super) fn start_download(&mut self, video: Video, kind: DownloadKind) {
        if let Some(h) = self.probe_task.take() {
            h.abort();
        }
        let cookie_source = self.cookie_for_video(&video.id);
        self.start_download_with_cookies(video, kind, cookie_source, true);
    }

    pub(super) fn start_download_with_cookies(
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
                    scroll: 0,
                });
            }
            self.set_toast(ToastKind::Info, "Already downloading this item.", 2);
            return;
        }

        self.download_id = self.download_id.wrapping_add(1);
        let dl_id = self.download_id;
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let app_tx = self.tx.clone();

        let url = video.url.clone();
        let download_dir = self.config.download_dir.clone();
        let download_fragments = self.config.download_fragments;
        let js_args = self.config.ytdlp_js_args.clone();
        let kind_clone = kind.clone();
        let cookie_clone = cookie_source.clone();
        let download_sem = self.download_sem.clone();
        let initial_stage = if download_sem.available_permits() == 0 {
            DownloadStage::Queued
        } else {
            DownloadStage::Starting
        };

        let task = tokio::spawn(async move {
            run_download(
                url,
                kind_clone,
                download_dir,
                download_fragments,
                js_args,
                cookie_clone,
                download_sem,
                move |event| {
                    let _ = app_tx.send(AppMessage::Download {
                        download_id: dl_id,
                        event,
                    });
                },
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
                stage: initial_stage,
                display_percent: None,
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
            self.modal = Some(Modal::Download {
                selected: 0,
                scroll: 0,
            });
        }
    }

    pub(super) fn prune_old_finished_downloads(&mut self) {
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
}
