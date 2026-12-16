use super::*;

pub(super) fn render_browse_body(frame: &mut Frame, app: &mut App, area: Rect) -> Rect {
    if area.width < 20 || area.height < 4 {
        return Rect::default();
    }

    // Responsive breakpoint:
    // - Wide (>= 100 cols): 60% Left list (with duration + channel) / 40% Right preview + Kitty thumbnail
    // - Standard (72..99 cols, incl. default 80-col Kitty): 58% Left / 42% Right preview + Kitty thumbnail
    // - Very narrow (< 72 cols): full-width list + compact bottom metadata strip
    if area.width >= 72 {
        let (left_pct, right_pct) = if area.width >= 100 {
            (60, 40)
        } else {
            (58, 42)
        };
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(left_pct),
                Constraint::Percentage(right_pct),
            ])
            .split(area);

        let list_area = render_left_list_column(frame, app, cols[0]);
        render_preview_pane(frame, app, cols[1]);
        list_area
    } else if area.height >= 16 {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(6), Constraint::Length(5)])
            .split(area);

        let list_area = render_left_list_column(frame, app, rows[0]);
        render_compact_preview_strip(frame, app, rows[1]);
        list_area
    } else {
        render_left_list_column(frame, app, area)
    }
}

pub(super) fn render_left_list_column(frame: &mut Frame, app: &mut App, area: Rect) -> Rect {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Live fuzzy filter prompt
            Constraint::Length(1), // Subtle divider
            Constraint::Min(1),    // Video list
        ])
        .split(area);

    // Row 0: Live fuzzy filter bar (with horizontal scroll for long filter strings)
    let pos_info = if app.filtered.is_empty() {
        "0/0".to_string()
    } else {
        format!("{}/{}", app.selected + 1, app.filtered.len())
    };
    let prompt_prefix = "  ❯ ";
    let prefix_w = UnicodeWidthStr::width(prompt_prefix);
    let right_hint = format!("{pos_info} ");
    let right_w = UnicodeWidthStr::width(right_hint.as_str());
    let avail_w = chunks[0].width as usize;

    let filter_max_w = avail_w.saturating_sub(prefix_w + right_w + 2).max(1);
    let filter_chars = app.filter_input.chars().count();
    let (vis_filter, cursor_col) =
        visible_input_window(&app.filter_input, filter_chars, filter_max_w);
    let left_w = prefix_w + display_width(vis_filter.as_str());

    let mut filter_spans = vec![
        Span::styled(
            prompt_prefix,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(vis_filter, Style::default().fg(Color::White)),
    ];

    if app.filter_input.is_empty() && avail_w > left_w + right_w + 18 {
        let placeholder = "filter results...";
        let ph_w = placeholder.len();
        let pad = avail_w.saturating_sub(left_w + ph_w + right_w);
        filter_spans.push(Span::styled(
            placeholder,
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::DIM),
        ));
        filter_spans.push(Span::raw(" ".repeat(pad)));
        filter_spans.push(Span::styled(
            right_hint,
            Style::default().fg(Color::DarkGray),
        ));
    } else if avail_w > left_w + right_w + 1 {
        let pad = avail_w.saturating_sub(left_w + right_w);
        filter_spans.push(Span::raw(" ".repeat(pad)));
        filter_spans.push(Span::styled(
            right_hint,
            Style::default().fg(Color::DarkGray),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(filter_spans)), chunks[0]);

    if app.modal.is_none() {
        let cx = chunks[0].x.saturating_add((prefix_w + cursor_col) as u16);
        let max_x = chunks[0].x + chunks[0].width.saturating_sub(1);
        frame.set_cursor_position(Position::new(cx.min(max_x), chunks[0].y));
    }

    // Row 1: Subtle hairline under filter bar
    render_hairline(frame, chunks[1]);

    // Row 2: Video list
    let list_area = chunks[2];
    app.list_viewport_height = list_area.height.max(1) as usize;
    app.adjust_scroll();
    render_video_list(frame, app, list_area);
    list_area
}

pub(super) fn render_video_list(frame: &mut Frame, app: &App, area: Rect) {
    if area.width < 12 || area.height == 0 {
        return;
    }

    if app.filtered.is_empty() {
        let msg = Line::from(vec![
            Span::raw("  "),
            Span::styled(
                truncate_width(
                    "No matching videos — press Esc to clear filter",
                    area.width.saturating_sub(2) as usize,
                ),
                Style::default().fg(Color::DarkGray),
            ),
        ]);
        frame.render_widget(Paragraph::new(msg), area);
        return;
    }

    let vh = area.height as usize;
    let start = app.scroll_offset;
    let end = (start + vh).min(app.filtered.len());

    // Precomputed across the entire filtered list on rebuild/watch updates so the title
    // column never shifts left/right while scrolling and per-frame lookup stays O(1).
    let has_watch_badges = app.filtered_has_watch_badges;
    let badge_w: usize = if has_watch_badges { 2 } else { 0 };

    let list_w = area.width.saturating_sub(2) as usize;
    let num_w: usize = app.filtered.len().max(10).to_string().len();
    let prefix_w: usize = 2 + num_w + 2 + badge_w; // "▶ " + index + "  " + optional "↺ "/"✓ "
    let min_title_w: usize = 16;
    let dur_col_target: usize = 8; // e.g. "10:59:12" or "  ● LIVE"
    let show_duration = list_w >= 62 && list_w >= prefix_w + min_title_w + dur_col_target + 2;
    let dur_col: usize = if show_duration { dur_col_target } else { 0 };
    let ch_cap: usize = if list_w >= 74 {
        22
    } else if list_w >= 54 {
        16
    } else {
        12
    };

    let max_ch = app.filtered_max_channel_width;

    // Row layout: `▶ 01  [↺ ]<title>  [dur]  ·  <channel>`
    // Guarantee `prefix_w + title_max + dur_total + ch_total <= list_w` at every terminal width.
    let dur_total = if show_duration { dur_col + 2 } else { 0 };
    let avail_for_ch = list_w.saturating_sub(prefix_w + min_title_w + dur_total + 5);
    let ch_col = max_ch.min(ch_cap).min(avail_for_ch);
    let show_channel = ch_col >= 6;
    let ch_total = if show_channel { 5 + ch_col } else { 0 };
    let title_max = list_w
        .saturating_sub(prefix_w + dur_total + ch_total)
        .max(1);

    let mut lines = Vec::with_capacity(end - start);

    for pos in start..end {
        let entry = &app.filtered[pos];
        let video = &app.videos[entry.video_idx];
        let is_selected = pos == app.selected;

        let mut spans: Vec<Span> = Vec::new();

        // Pointer + aligned 2- or 3-digit index
        if is_selected {
            spans.push(Span::styled(
                "▶ ",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!("{:0width$}", pos + 1, width = num_w),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                format!("{:0width$}", pos + 1, width = num_w),
                Style::default().fg(Color::DarkGray),
            ));
        }
        spans.push(Span::raw("  "));

        if has_watch_badges {
            match app.watch_history.status(&video.id) {
                Some(WatchStatus::InProgress { .. }) => {
                    spans.push(Span::styled(
                        "↺ ",
                        Style::default().fg(if is_selected {
                            Color::Yellow
                        } else {
                            Color::Gray
                        }),
                    ));
                }
                Some(WatchStatus::Completed { .. }) => {
                    spans.push(Span::styled(
                        "✓ ",
                        Style::default().fg(if is_selected {
                            Color::Green
                        } else {
                            Color::DarkGray
                        }),
                    ));
                }
                _ => {
                    spans.push(Span::raw("  "));
                }
            }
        }

        let base_title_style = if is_selected {
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        let hl_style = Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);

        spans.extend(render_highlighted_padded_title(
            &video.title,
            title_max,
            &entry.title_match_indices,
            base_title_style,
            hl_style,
        ));

        if show_duration {
            spans.push(Span::raw("  "));
            if video.is_live {
                let pad = dur_col.saturating_sub(6);
                if pad > 0 {
                    spans.push(Span::raw(" ".repeat(pad)));
                }
                spans.push(Span::styled("● ", Style::default().fg(Color::Red)));
                spans.push(Span::styled(
                    "LIVE",
                    Style::default()
                        .fg(if is_selected {
                            Color::White
                        } else {
                            Color::Gray
                        })
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                let d_trunc = truncate_width(&video.duration, dur_col);
                let d_w = display_width(d_trunc.as_str());
                let pad = dur_col.saturating_sub(d_w);
                if pad > 0 {
                    spans.push(Span::raw(" ".repeat(pad)));
                }
                spans.push(Span::styled(
                    d_trunc,
                    Style::default().fg(if is_selected {
                        Color::Gray
                    } else {
                        Color::DarkGray
                    }),
                ));
            }
        }

        if show_channel {
            spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
            let ch_trunc = truncate_width(&video.channel, ch_col);
            let ch_style = if is_selected {
                Style::default().fg(Color::White)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            spans.push(Span::styled(ch_trunc, ch_style));
        }

        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

pub(super) fn render_compact_preview_strip(frame: &mut Frame, app: &App, area: Rect) {
    if area.width < 16 || area.height < 4 {
        return;
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Hairline
            Constraint::Length(1), // Title
            Constraint::Length(1), // Metadata inline
            Constraint::Length(1), // URL
            Constraint::Min(0),
        ])
        .split(area);

    render_hairline(frame, chunks[0]);

    let Some(video) = app.selected_video() else {
        return;
    };

    let max_w = area.width.saturating_sub(4) as usize;
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                truncate_width(&video.title, max_w),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
        ])),
        chunks[1],
    );

    let views_str = if video.views_display == "N/A" {
        "N/A".to_string()
    } else {
        format!("{} views", video.views_display)
    };
    let (ch_ico, dur_ico, views_ico, age_ico) = if app.config.nerd_icons {
        ("󰀓  ", "  ·  󰔛  ", "  ·  󰈈  ", "  ·  󰃰  ")
    } else {
        ("@ ", "  ·  ", "  ·  ", "  ·  ")
    };
    let meta_budget = area.width.saturating_sub(2) as usize;
    let mut meta_used = 0usize;
    let mut meta_spans = vec![Span::raw("  ")];
    let push_meta = |spans: &mut Vec<Span<'static>>, used: &mut usize, segs: Vec<Span<'static>>| {
        let w: usize = segs.iter().map(|s| display_width(s.content.as_ref())).sum();
        if *used + w <= meta_budget {
            spans.extend(segs);
            *used += w;
        }
    };

    let ch_max = meta_budget.saturating_sub(4).min(22);
    push_meta(
        &mut meta_spans,
        &mut meta_used,
        vec![
            Span::styled(ch_ico, Style::default().fg(Color::DarkGray)),
            Span::styled(
                truncate_width(&video.channel, ch_max),
                Style::default().fg(Color::White),
            ),
        ],
    );
    if video.is_live {
        push_meta(
            &mut meta_spans,
            &mut meta_used,
            vec![
                Span::styled(dur_ico, Style::default().fg(Color::DarkGray)),
                Span::styled("● ", Style::default().fg(Color::Red)),
                Span::styled(
                    "LIVE",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
            ],
        );
    } else {
        push_meta(
            &mut meta_spans,
            &mut meta_used,
            vec![
                Span::styled(dur_ico, Style::default().fg(Color::DarkGray)),
                Span::styled(video.duration.clone(), Style::default().fg(Color::Gray)),
            ],
        );
    }
    push_meta(
        &mut meta_spans,
        &mut meta_used,
        vec![
            Span::styled(views_ico, Style::default().fg(Color::DarkGray)),
            Span::styled(views_str, Style::default().fg(Color::Gray)),
        ],
    );
    push_meta(
        &mut meta_spans,
        &mut meta_used,
        vec![
            Span::styled(age_ico, Style::default().fg(Color::DarkGray)),
            Span::styled(video.age_display.clone(), Style::default().fg(Color::Gray)),
        ],
    );
    match app.watch_history.status(&video.id) {
        Some(WatchStatus::InProgress { position_secs, .. }) => {
            push_meta(
                &mut meta_spans,
                &mut meta_used,
                vec![
                    Span::styled("  ·  ", Style::default().fg(Color::DarkGray)),
                    Span::styled("↺ ", Style::default().fg(Color::Yellow)),
                    Span::styled(
                        format_duration_secs(position_secs),
                        Style::default().fg(Color::White),
                    ),
                ],
            );
        }
        Some(WatchStatus::Completed { .. }) => {
            push_meta(
                &mut meta_spans,
                &mut meta_used,
                vec![
                    Span::styled("  ·  ", Style::default().fg(Color::DarkGray)),
                    Span::styled("✓ Watched", Style::default().fg(Color::Green)),
                ],
            );
        }
        _ => {}
    }
    frame.render_widget(Paragraph::new(Line::from(meta_spans)), chunks[2]);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                truncate_width(&video.url, max_w),
                Style::default().fg(Color::DarkGray),
            ),
        ])),
        chunks[3],
    );
}

pub(super) fn render_preview_pane(frame: &mut Frame, app: &mut App, area: Rect) {
    if area.width < 16 || area.height < 8 {
        return;
    }

    let block = Block::default()
        .borders(Borders::LEFT)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(Color::DarkGray));
    let inner_full = block.inner(area);
    frame.render_widget(block, area);

    let inner = Rect {
        x: inner_full.x + 2,
        y: inner_full.y + 1,
        width: inner_full.width.saturating_sub(4),
        height: inner_full.height.saturating_sub(1),
    };
    if inner.width < 10 || inner.height < 6 {
        return;
    }

    let Some(entry) = app.filtered.get(app.selected) else {
        return;
    };
    let video_idx = entry.video_idx;
    let Some(video) = app.videos.get(video_idx) else {
        return;
    };
    let watch_status = app.watch_history.status(&video.id);

    let title_lines = estimate_wrapped_lines(&video.title, inner.width as usize).clamp(1, 3) as u16;
    let watch_row_h: u16 = if watch_status.is_some() && inner.height >= title_lines + 10 {
        1
    } else {
        0
    };
    let show_url_footer = inner.height >= title_lines + 12 + watch_row_h;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(title_lines), // 0: Bold white title
            Constraint::Length(1),           // 1: Divider
            Constraint::Length(1),           // 2: Channel
            Constraint::Length(1),           // 3: Duration / LIVE
            Constraint::Length(1),           // 4: Views
            Constraint::Length(1),           // 5: Age
            Constraint::Length(watch_row_h), // 6: Optional Watch History / Resume status
            Constraint::Length(1),           // 7: Spacer
            Constraint::Min(2),              // 8: Thumbnail image
            Constraint::Length(if show_url_footer { 1 } else { 0 }), // 9: Subtle URL
        ])
        .split(inner);

    // Title
    frame.render_widget(
        Paragraph::new(Span::styled(
            video.title.as_str(),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ))
        .wrap(Wrap { trim: true }),
        chunks[0],
    );

    // Hairline matching full inner width
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(Color::DarkGray),
        )),
        chunks[1],
    );

    let icon_style = Style::default().fg(Color::DarkGray);
    let val_style = Style::default().fg(Color::White);
    let (ch_ico, dur_ico, views_ico, age_ico) = if app.config.nerd_icons {
        ("󰀓  ", "󰔛  ", "󰈈  ", "󰃰  ")
    } else {
        ("@  ", "▸  ", "·  ", "·  ")
    };

    let val_max_w = inner.width.saturating_sub(3) as usize;
    let ch_text = truncate_width(&video.channel, val_max_w);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(ch_ico, icon_style),
            Span::styled(ch_text, val_style),
        ])),
        chunks[2],
    );

    let dur_line = if video.is_live {
        Line::from(vec![
            Span::styled(dur_ico, icon_style),
            Span::styled("● ", Style::default().fg(Color::Red)),
            Span::styled(
                "LIVE",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(dur_ico, icon_style),
            Span::styled(truncate_width(&video.duration, val_max_w), val_style),
        ])
    };
    frame.render_widget(Paragraph::new(dur_line), chunks[3]);

    let views_str = if video.views_display == "N/A" {
        "N/A".to_string()
    } else {
        format!("{} views", video.views_display)
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(views_ico, icon_style),
            Span::styled(truncate_width(&views_str, val_max_w), val_style),
        ])),
        chunks[4],
    );

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(age_ico, icon_style),
            Span::styled(truncate_width(&video.age_display, val_max_w), val_style),
        ])),
        chunks[5],
    );

    if watch_row_h > 0
        && let Some(status) = watch_status
    {
        let status_line = match status {
            WatchStatus::InProgress {
                position_secs,
                duration_secs,
                percent,
                ..
            } => {
                let mut detail = format!("Resume {}", format_duration_secs(position_secs));
                if let Some(d) = duration_secs {
                    detail.push_str(&format!(" / {}", format_duration_secs(d)));
                }
                if let Some(p) = percent {
                    detail.push_str(&format!(" ({p}%)"));
                }
                Line::from(vec![
                    Span::styled("↺  ", Style::default().fg(Color::Yellow)),
                    Span::styled(
                        truncate_width(&detail, inner.width.saturating_sub(3) as usize),
                        Style::default().fg(Color::White),
                    ),
                ])
            }
            WatchStatus::Completed { last_watched } => {
                let detail = format!("Watched · {}", format_relative_time(last_watched));
                Line::from(vec![
                    Span::styled("✓  ", Style::default().fg(Color::Green)),
                    Span::styled(
                        truncate_width(&detail, inner.width.saturating_sub(3) as usize),
                        Style::default().fg(Color::Gray),
                    ),
                ])
            }
            WatchStatus::Watched { last_watched } => {
                let detail = format!("Watched · {}", format_relative_time(last_watched));
                Line::from(vec![
                    Span::styled("›  ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        truncate_width(&detail, inner.width.saturating_sub(3) as usize),
                        Style::default().fg(Color::Gray),
                    ),
                ])
            }
        };
        frame.render_widget(Paragraph::new(status_line), chunks[6]);
    }

    if show_url_footer {
        let url_trunc = truncate_width(&video.url, inner.width as usize);
        frame.render_widget(
            Paragraph::new(Span::styled(
                url_trunc,
                Style::default().fg(Color::DarkGray),
            )),
            chunks[9],
        );
    }

    // Thumbnail area: uses full clean inner space (Resize::Fit preserves exact 16:9 ratio!)
    let thumb_area = chunks[8];
    if thumb_area.width >= 4 && thumb_area.height >= 2 {
        let target_w = thumb_area.width;
        let target_h = thumb_area.height.saturating_sub(1).max(2);
        let fit_rect = Rect {
            x: thumb_area.x,
            y: thumb_area.y,
            width: target_w,
            height: target_h,
        };
        let pane_size = Size::new(area.width, area.height);
        let fit_size = Size::new(fit_rect.width, fit_rect.height);
        if pane_size != app.preview_pane_size {
            let keep_id = app.videos[video_idx].id.clone();
            app.on_preview_pane_resized(pane_size, fit_size, &keep_id);
        } else {
            app.preview_thumb_size = fit_size;
        }

        let video_id = &app.videos[video_idx].id;
        let is_loading = app.thumbs_in_flight.contains(video_id);
        let spinner =
            crate::app::SPINNER_FRAMES[app.spinner_tick % crate::app::SPINNER_FRAMES.len()];

        if app.modal.is_none() {
            if let Some(proto) = app.thumb_protocols.get_mut(video_id) {
                let widget = StatefulImage::new().resize(Resize::Fit(None));
                frame.render_stateful_widget(widget, fit_rect, proto);
            } else if is_loading {
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(format!("{spinner}  "), Style::default().fg(Color::DarkGray)),
                        Span::styled(
                            truncate_width(
                                "Loading preview...",
                                fit_rect.width.saturating_sub(3) as usize,
                            ),
                            Style::default().fg(Color::DarkGray),
                        ),
                    ])),
                    fit_rect,
                );
            }
        }
    }
}
