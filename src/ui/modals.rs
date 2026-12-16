use super::*;

pub(super) fn render_modal(frame: &mut Frame, app: &mut App, area: Rect, areas: &mut RenderAreas) {
    if let Some(Modal::Help { scroll }) = app.modal {
        let clamped = render_help_modal(frame, app, scroll, area, areas);
        if let Some(Modal::Help { scroll: ref mut s }) = app.modal {
            *s = clamped;
        }
        return;
    }
    let Some(modal) = &app.modal else {
        return;
    };
    let clamped_scroll: Option<usize> = match modal {
        Modal::Actions {
            video,
            items,
            selected,
            scroll,
            resume_secs,
            resume_enabled,
            from_url_timestamp,
        } => Some(render_actions_modal(
            frame,
            app,
            video,
            items,
            *selected,
            *scroll,
            *resume_secs,
            *resume_enabled,
            *from_url_timestamp,
            area,
            areas,
        )),
        Modal::Resolution {
            video,
            purpose,
            loading,
            loading_msg,
            used_cookies,
            resume_secs,
            resume_enabled,
            from_url_timestamp,
            options,
            selected,
            scroll,
            ..
        } => {
            let show_resume_row = *purpose == ResolutionPurpose::Play && resume_secs.is_some();
            let popup_w = area.width.saturating_sub(4).clamp(36, 58).min(area.width);
            let list_rows = if *loading {
                3u16
            } else {
                (options.len() as u16).clamp(2, 10)
            };
            let extra_h: u16 = if show_resume_row { 1 } else { 0 };
            let popup_h = (list_rows + 6 + extra_h).min(area.height.saturating_sub(2));
            let rect = centered_rect(popup_w, popup_h, area);
            areas.modal_area = rect;

            frame.render_widget(Clear, rect);

            let title_badge = match (purpose, used_cookies) {
                (ResolutionPurpose::Play, Some(src)) => {
                    format!(" Resolution · {} cookies ❯ ", src.display_label())
                }
                (ResolutionPurpose::Download, Some(src)) => {
                    format!(" Download · {} cookies ❯ ", src.display_label())
                }
                (ResolutionPurpose::Play, None) => " Resolution ❯ ".to_string(),
                (ResolutionPurpose::Download, None) => " Download Resolution ❯ ".to_string(),
            };

            let block = Block::default()
                .title(Span::styled(
                    title_badge,
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Gray));

            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            if inner.width < 10 || inner.height < 4 + extra_h {
                None
            } else {
                let chunks = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Length(1),       // 0: Video title
                        Constraint::Length(1),       // 1: Divider
                        Constraint::Length(extra_h), // 2: Optional Resume toggle row
                        Constraint::Min(1),          // 3: Loading / options list
                        Constraint::Length(1),       // 4: Hints
                    ])
                    .split(Rect {
                        x: inner.x + 1,
                        y: inner.y,
                        width: inner.width.saturating_sub(2),
                        height: inner.height,
                    });

                let max_vis = (chunks[3].height as usize).max(1);
                let overflow_badge = (!*loading && options.len() > max_vis).then(|| {
                    format!(
                        "{}/{}",
                        (*selected).min(options.len().saturating_sub(1)) + 1,
                        options.len()
                    )
                });
                render_modal_title_row(frame, chunks[0], &video.title, overflow_badge.as_deref());

                frame.render_widget(
                    Paragraph::new(Span::styled(
                        "─".repeat(chunks[1].width as usize),
                        Style::default().fg(Color::DarkGray),
                    )),
                    chunks[1],
                );

                if show_resume_row && let Some(secs) = *resume_secs {
                    areas.modal_resume_area = chunks[2];
                    render_resume_toggle_row(
                        frame,
                        chunks[2],
                        secs,
                        *resume_enabled,
                        *from_url_timestamp,
                    );
                }

                if *loading {
                    let status_text = if loading_msg.is_empty() {
                        "Fetching available formats..."
                    } else {
                        loading_msg.as_str()
                    };
                    let clipped_status =
                        truncate_width(status_text, chunks[3].width.saturating_sub(3) as usize);
                    let mut status_spans = vec![Span::styled(
                        format!("{}  ", app.spinner_char()),
                        Style::default().fg(Color::White),
                    )];
                    status_spans.extend(render_shimmer_spans(
                        &clipped_status,
                        app.spinner_tick,
                        false,
                    ));
                    let lines = vec![Line::default(), Line::from(status_spans)];
                    frame.render_widget(Paragraph::new(lines), chunks[3]);
                    let fast_enter_lbl = if *purpose == ResolutionPurpose::Play
                        && app.config.mode == LaunchMode::Audio
                    {
                        " Audio only   "
                    } else {
                        " Best (auto)   "
                    };
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
                            Span::styled(fast_enter_lbl, Style::default().fg(Color::Gray)),
                            Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
                            Span::styled(" Cancel", Style::default().fg(Color::Gray)),
                        ])),
                        chunks[4],
                    );
                    Some(0)
                } else {
                    let opt_max_w = chunks[3].width.saturating_sub(2) as usize;
                    let scroll_start =
                        clamp_modal_scroll(*scroll, *selected, max_vis, options.len());
                    let vis_count = options.len().saturating_sub(scroll_start).min(max_vis);
                    areas.modal_scroll_offset = scroll_start;
                    areas.modal_list_area = Rect {
                        x: chunks[3].x,
                        y: chunks[3].y,
                        width: chunks[3].width,
                        height: vis_count as u16,
                    };
                    let mut lines = Vec::with_capacity(vis_count);
                    for (i, opt) in options.iter().enumerate().skip(scroll_start).take(max_vis) {
                        let is_sel = i == *selected;
                        let lbl = truncate_width(&opt.label, opt_max_w);
                        let line = if is_sel {
                            Line::from(vec![
                                Span::styled(
                                    "▶ ",
                                    Style::default()
                                        .fg(Color::White)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    lbl,
                                    Style::default()
                                        .fg(Color::White)
                                        .add_modifier(Modifier::BOLD),
                                ),
                            ])
                        } else {
                            Line::from(vec![
                                Span::raw("  "),
                                Span::styled(lbl, Style::default().fg(Color::Gray)),
                            ])
                        };
                        lines.push(line);
                    }
                    frame.render_widget(Paragraph::new(lines), chunks[3]);
                    let narrow = chunks[4].width < 42;
                    let res_hints = if narrow {
                        let gap = if chunks[4].width < 34 { " " } else { "  " };
                        Line::from(vec![
                            Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
                            Span::styled(format!(" Ok{gap}"), Style::default().fg(Color::Gray)),
                            Span::styled("[↑/↓]", Style::default().fg(Color::DarkGray)),
                            Span::styled(format!(" Move{gap}"), Style::default().fg(Color::Gray)),
                            Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
                            Span::styled(" Back", Style::default().fg(Color::Gray)),
                        ])
                    } else {
                        Line::from(vec![
                            Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
                            Span::styled(" Select   ", Style::default().fg(Color::Gray)),
                            Span::styled("[↑/↓]", Style::default().fg(Color::DarkGray)),
                            Span::styled(" Move   ", Style::default().fg(Color::Gray)),
                            Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
                            Span::styled(" Cancel", Style::default().fg(Color::Gray)),
                        ])
                    };
                    frame.render_widget(Paragraph::new(res_hints), chunks[4]);
                    Some(scroll_start)
                }
            }
        }
        Modal::Download { selected, scroll } => Some(render_downloads_modal(
            frame, app, *selected, *scroll, area, areas,
        )),
        Modal::CookieConsent {
            reason,
            error_note,
            browsers,
            selected,
            scroll,
            has_saved_pref,
            ..
        } => {
            let popup_w = area.width.saturating_sub(4).clamp(44, 66).min(area.width);
            let inner_w_est = popup_w.saturating_sub(4) as usize;
            let reason_rows =
                estimate_wrapped_lines(reason, inner_w_est.saturating_sub(3)).clamp(1, 2) as u16;
            let err_rows = error_note.as_deref().map_or(0, |e| {
                estimate_wrapped_lines(e, inner_w_est.saturating_sub(3)).clamp(1, 2) as u16
            });
            let list_rows = if browsers.is_empty() {
                3u16
            } else {
                (browsers.len() as u16).clamp(1, 6)
            };
            let popup_h =
                (reason_rows + err_rows + list_rows + 7).min(area.height.saturating_sub(2));
            let rect = centered_rect(popup_w, popup_h, area);
            areas.modal_area = rect;

            frame.render_widget(Clear, rect);

            let block = Block::default()
                .title(Span::styled(
                    " ⚠ Sign-In / Age-Restricted Video ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Gray));

            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            if inner.width < 16 || inner.height < 6 {
                None
            } else {
                let pad_area = Rect {
                    x: inner.x + 1,
                    y: inner.y,
                    width: inner.width.saturating_sub(2),
                    height: inner.height,
                };

                let chunks = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Length(reason_rows), // Explanation
                        Constraint::Length(err_rows),    // Optional previous cookie error
                        Constraint::Length(1),           // Divider
                        Constraint::Min(1),              // Browser list / fallback help
                        Constraint::Length(1),           // Privacy reassurance
                        Constraint::Length(1),           // Key hints
                    ])
                    .split(pad_area);

                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(
                            "⚠  ",
                            Style::default()
                                .fg(Color::Yellow)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(reason.as_str(), Style::default().fg(Color::White)),
                    ]))
                    .wrap(Wrap { trim: true }),
                    chunks[0],
                );

                if let Some(err) = error_note {
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::styled(
                                "✗  ",
                                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(err.as_str(), Style::default().fg(Color::Red)),
                        ]))
                        .wrap(Wrap { trim: true }),
                        chunks[1],
                    );
                }

                let max_vis = (chunks[3].height as usize).max(1);
                let div_w = chunks[2].width as usize;
                let divider_line = if !browsers.is_empty() && browsers.len() > max_vis {
                    let badge = format!(
                        " {}/{}",
                        (*selected).min(browsers.len().saturating_sub(1)) + 1,
                        browsers.len()
                    );
                    if div_w > badge.len() + 2 {
                        format!("{}{badge}", "─".repeat(div_w - badge.len()))
                    } else {
                        "─".repeat(div_w)
                    }
                } else {
                    "─".repeat(div_w)
                };
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        divider_line,
                        Style::default().fg(Color::DarkGray),
                    )),
                    chunks[2],
                );

                let new_scroll = if browsers.is_empty() {
                    let help_lines = vec![
                        Line::from(Span::styled(
                            "No initialized browser profile detected on this device.",
                            Style::default().fg(Color::Gray),
                        )),
                        Line::from(vec![
                            Span::styled("Pass ", Style::default().fg(Color::DarkGray)),
                            Span::styled(
                                "--cookies-from-browser <name>",
                                Style::default().fg(Color::White),
                            ),
                            Span::styled(" or ", Style::default().fg(Color::DarkGray)),
                            Span::styled("--cookies <file>", Style::default().fg(Color::White)),
                        ]),
                        Line::from(vec![
                            Span::styled("or set ", Style::default().fg(Color::DarkGray)),
                            Span::styled(
                                "YFYT_COOKIES_FROM_BROWSER",
                                Style::default().fg(Color::Gray),
                            ),
                            Span::styled(" / ", Style::default().fg(Color::DarkGray)),
                            Span::styled("YFYT_COOKIES", Style::default().fg(Color::Gray)),
                        ]),
                    ];
                    frame.render_widget(
                        Paragraph::new(help_lines).wrap(Wrap { trim: true }),
                        chunks[3],
                    );
                    0
                } else {
                    let row_max_w = chunks[3].width.saturating_sub(2) as usize;
                    let scroll_start =
                        clamp_modal_scroll(*scroll, *selected, max_vis, browsers.len());
                    let vis_count = browsers.len().saturating_sub(scroll_start).min(max_vis);
                    areas.modal_scroll_offset = scroll_start;
                    areas.modal_list_area = Rect {
                        x: chunks[3].x,
                        y: chunks[3].y,
                        width: chunks[3].width,
                        height: vis_count as u16,
                    };
                    let mut lines = Vec::with_capacity(vis_count);
                    for (i, browser) in browsers.iter().enumerate().skip(scroll_start).take(max_vis)
                    {
                        let is_sel = i == *selected;
                        let lbl = truncate_width(&browser.label, row_max_w);
                        let lbl_w = display_width(&lbl);
                        let mut spans = if is_sel {
                            vec![
                                Span::styled(
                                    "▶ ",
                                    Style::default()
                                        .fg(Color::White)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    lbl,
                                    Style::default()
                                        .fg(Color::White)
                                        .add_modifier(Modifier::BOLD),
                                ),
                            ]
                        } else {
                            vec![
                                Span::raw("  "),
                                Span::styled(lbl, Style::default().fg(Color::Gray)),
                            ]
                        };
                        if !browser.note.is_empty() && row_max_w > lbl_w + 7 {
                            let note_max = row_max_w.saturating_sub(lbl_w + 5);
                            spans.push(Span::styled(
                                format!("  ·  {}", truncate_width(browser.note, note_max)),
                                Style::default().fg(Color::DarkGray),
                            ));
                        }
                        lines.push(Line::from(spans));
                    }
                    frame.render_widget(Paragraph::new(lines), chunks[3]);
                    scroll_start
                };

                let privacy = truncate_width(
                    "Cookies stay local — forwarded directly to yt-dlp/mpv.",
                    chunks[4].width as usize,
                );
                frame.render_widget(
                    Paragraph::new(Span::styled(privacy, Style::default().fg(Color::DarkGray))),
                    chunks[4],
                );

                let hints = if browsers.is_empty() {
                    let mut h = Vec::new();
                    if *has_saved_pref {
                        h.push(Span::styled("[X]", Style::default().fg(Color::DarkGray)));
                        h.push(Span::styled(" Forget   ", Style::default().fg(Color::Gray)));
                    }
                    h.push(Span::styled("[Esc]", Style::default().fg(Color::DarkGray)));
                    h.push(Span::styled(" Close", Style::default().fg(Color::Gray)));
                    h
                } else {
                    let narrow = chunks[5].width < 54;
                    let gap = if narrow {
                        " "
                    } else if *has_saved_pref {
                        "  "
                    } else {
                        "   "
                    };
                    let rem_lbl = if narrow { "Save" } else { "Remember" };
                    let mut h = vec![
                        Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
                        Span::styled(format!(" Session{gap}"), Style::default().fg(Color::White)),
                        Span::styled("[S]", Style::default().fg(Color::DarkGray)),
                        Span::styled(format!(" {rem_lbl}{gap}"), Style::default().fg(Color::Gray)),
                    ];
                    if *has_saved_pref {
                        h.push(Span::styled("[X]", Style::default().fg(Color::DarkGray)));
                        h.push(Span::styled(
                            format!(" Forget{gap}"),
                            Style::default().fg(Color::Gray),
                        ));
                    }
                    h.push(Span::styled("[Esc]", Style::default().fg(Color::DarkGray)));
                    h.push(Span::styled(" Cancel", Style::default().fg(Color::Gray)));
                    h
                };
                frame.render_widget(Paragraph::new(Line::from(hints)), chunks[5]);
                Some(new_scroll)
            }
        }
        Modal::ConfirmClearHistory { count } => {
            render_confirm_clear_modal(
                frame,
                area,
                areas,
                " Clear Search History ",
                &format!(
                    "Delete all {count} saved history {}?",
                    if *count == 1 { "entry" } else { "entries" }
                ),
            );
            None
        }
        Modal::ConfirmClearWatchHistory { count } => {
            render_confirm_clear_modal(
                frame,
                area,
                areas,
                " Clear Watch History ",
                &format!(
                    "Delete all {count} watch history {} & resume points?",
                    if *count == 1 { "entry" } else { "entries" }
                ),
            );
            None
        }
        Modal::ConfirmQuitDownloads { active_count } => {
            render_confirm_quit_downloads_modal(frame, *active_count, area, areas);
            None
        }
        Modal::Help { .. } => unreachable!("handled before borrow"),
    };

    if let Some(clamped) = clamped_scroll {
        match &mut app.modal {
            Some(Modal::Actions { scroll, .. })
            | Some(Modal::Resolution { scroll, .. })
            | Some(Modal::CookieConsent { scroll, .. })
            | Some(Modal::Download { scroll, .. }) => *scroll = clamped,
            _ => {}
        }
    }
}

fn render_modal_title_row(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    overflow_badge: Option<&str>,
) {
    let avail = area.width as usize;
    if let Some(badge) = overflow_badge
        && avail > badge.len() + 6
    {
        let title_max = avail.saturating_sub(badge.len() + 2);
        let clipped = truncate_width(title, title_max);
        let title_w = display_width(&clipped);
        let pad = avail.saturating_sub(title_w + badge.len());
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(clipped, Style::default().fg(Color::DarkGray)),
                Span::raw(" ".repeat(pad)),
                Span::styled(badge.to_string(), Style::default().fg(Color::DarkGray)),
            ])),
            area,
        );
        return;
    }
    let clipped_title = truncate_width(title, avail);
    frame.render_widget(
        Paragraph::new(Span::styled(
            clipped_title,
            Style::default().fg(Color::DarkGray),
        )),
        area,
    );
}

fn render_resume_toggle_row(
    frame: &mut Frame,
    area: Rect,
    secs: f64,
    resume_enabled: bool,
    from_url_timestamp: bool,
) {
    let ts = format_duration_secs(secs);
    let row_w = area.width as usize;
    let (left_txt, right_hint, icon_color, left_color) = if resume_enabled {
        let verb = if from_url_timestamp {
            "Starts at"
        } else {
            "Resumes at"
        };
        (
            format!("{verb} {ts}"),
            "[0] From 0:00",
            Color::Yellow,
            Color::White,
        )
    } else {
        (
            "Starting from 0:00".to_string(),
            "[0] Resume",
            Color::DarkGray,
            Color::DarkGray,
        )
    };
    let mut r_spans = vec![
        Span::styled("↺ ", Style::default().fg(icon_color)),
        Span::styled(left_txt.clone(), Style::default().fg(left_color)),
    ];
    let left_w = 2 + UnicodeWidthStr::width(left_txt.as_str());
    let right_w = UnicodeWidthStr::width(right_hint);
    if row_w > left_w + right_w + 2 {
        r_spans.push(Span::raw(" ".repeat(row_w - left_w - right_w)));
        r_spans.push(Span::styled(
            right_hint,
            Style::default().fg(Color::DarkGray),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(r_spans)), area);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_actions_modal(
    frame: &mut Frame,
    app: &App,
    video: &crate::models::Video,
    items: &[VideoAction],
    selected: usize,
    scroll: usize,
    resume_secs: Option<f64>,
    resume_enabled: bool,
    from_url_timestamp: bool,
    area: Rect,
    areas: &mut RenderAreas,
) -> usize {
    let show_resume_row = resume_secs.is_some();
    let popup_w = area.width.saturating_sub(4).clamp(36, 56).min(area.width);
    let list_rows = (items.len() as u16).clamp(1, 10);
    let extra_h: u16 = if show_resume_row { 1 } else { 0 };
    let popup_h = (list_rows + 6 + extra_h)
        .min(area.height.saturating_sub(2))
        .min(area.height);
    let rect = centered_rect(popup_w, popup_h, area);
    areas.actions_modal_area = rect;

    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " Actions ❯ ",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Gray));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.width < 12 || inner.height < 4 + extra_h {
        return scroll;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),       // 0: Video title (+ optional overflow badge)
            Constraint::Length(1),       // 1: Divider
            Constraint::Length(extra_h), // 2: Optional Resume toggle row
            Constraint::Min(1),          // 3: Actions list
            Constraint::Length(1),       // 4: Footer hints
        ])
        .split(Rect {
            x: inner.x + 1,
            y: inner.y,
            width: inner.width.saturating_sub(2),
            height: inner.height,
        });

    let max_vis = (chunks[3].height as usize).max(1);
    let overflow_badge = (items.len() > max_vis).then(|| {
        format!(
            "{}/{}",
            selected.min(items.len().saturating_sub(1)) + 1,
            items.len()
        )
    });
    render_modal_title_row(frame, chunks[0], &video.title, overflow_badge.as_deref());

    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(chunks[1].width as usize),
            Style::default().fg(Color::DarkGray),
        )),
        chunks[1],
    );

    if show_resume_row && let Some(secs) = resume_secs {
        areas.modal_resume_area = chunks[2];
        render_resume_toggle_row(frame, chunks[2], secs, resume_enabled, from_url_timestamp);
    }

    let scroll_start = clamp_modal_scroll(scroll, selected, max_vis, items.len());
    let visible_count = items.len().saturating_sub(scroll_start).min(max_vis);
    areas.actions_scroll_offset = scroll_start;
    areas.actions_list_area = Rect {
        x: chunks[3].x,
        y: chunks[3].y,
        width: chunks[3].width,
        height: visible_count as u16,
    };

    let effective_resume = if resume_enabled { resume_secs } else { None };
    let row_w = chunks[3].width as usize;
    let mut lines = Vec::with_capacity(visible_count);
    for (i, &action) in items.iter().enumerate().skip(scroll_start).take(max_vis) {
        let is_sel = i == selected;
        let (label, hint) =
            action_label_and_hint(action, video, app, effective_resume, from_url_timestamp);
        let hint_w = if !hint.is_empty() && row_w >= 2 + 12 + 2 + hint.len() {
            hint.len()
        } else {
            0
        };
        let label_max = if hint_w > 0 {
            row_w.saturating_sub(4 + hint_w)
        } else {
            row_w.saturating_sub(2)
        };
        let clipped = truncate_width(&label, label_max);
        let clipped_w = display_width(&clipped);

        let mut spans = if is_sel {
            vec![
                Span::styled(
                    "▶ ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    clipped,
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
            ]
        } else {
            vec![
                Span::raw("  "),
                Span::styled(clipped, Style::default().fg(Color::Gray)),
            ]
        };

        if hint_w > 0 {
            let pad = row_w.saturating_sub(2 + clipped_w + hint_w);
            if pad > 0 {
                spans.push(Span::raw(" ".repeat(pad)));
            }
            spans.push(Span::styled(hint, Style::default().fg(Color::DarkGray)));
        }

        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), chunks[3]);

    let narrow = chunks[4].width < 42;
    let hints = if narrow {
        let gap = if chunks[4].width < 34 { " " } else { "  " };
        Line::from(vec![
            Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" Ok{gap}"), Style::default().fg(Color::Gray)),
            Span::styled("[↑/↓]", Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" Move{gap}"), Style::default().fg(Color::Gray)),
            Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Back", Style::default().fg(Color::Gray)),
        ])
    } else {
        Line::from(vec![
            Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Select   ", Style::default().fg(Color::Gray)),
            Span::styled("[↑/↓]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Move   ", Style::default().fg(Color::Gray)),
            Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Close", Style::default().fg(Color::Gray)),
        ])
    };
    frame.render_widget(Paragraph::new(hints), chunks[4]);
    scroll_start
}

fn action_label_and_hint(
    action: VideoAction,
    video: &crate::models::Video,
    app: &App,
    resume_secs: Option<f64>,
    from_url_timestamp: bool,
) -> (String, &'static str) {
    let has_fixed_quality = app.config.default_quality != DefaultQuality::Ask;
    match action {
        VideoAction::Play => {
            let lbl = match resume_secs {
                Some(secs) if from_url_timestamp => {
                    format!("Play Video (from {})", format_duration_secs(secs))
                }
                Some(secs) => format!("Resume Video ({})", format_duration_secs(secs)),
                None => "Play Video".to_string(),
            };
            let hint = if !has_fixed_quality { "[Ctrl+R]" } else { "" };
            (lbl, hint)
        }
        VideoAction::PlayAudio => {
            let lbl = match resume_secs {
                Some(secs) if from_url_timestamp => {
                    format!("Play Audio (from {})", format_duration_secs(secs))
                }
                Some(secs) => format!("Resume Audio ({})", format_duration_secs(secs)),
                None => "Play Audio Only".to_string(),
            };
            (lbl, "")
        }
        VideoAction::ChooseResolution => ("Choose Resolution".to_string(), "[Ctrl+R]"),
        VideoAction::DownloadVideo => (
            format!(
                "Download Video ({})",
                app.config.video_format.display_label()
            ),
            "[Ctrl+D]",
        ),
        VideoAction::DownloadAudio => (
            format!(
                "Download Audio ({})",
                app.config.audio_format.display_label()
            ),
            "[Ctrl+A]",
        ),
        VideoAction::CopyUrl => ("Copy URL".to_string(), "[Ctrl+Y]"),
        VideoAction::OpenChannel => {
            let lbl = if video.channel.is_empty() || video.channel == "Unknown" {
                "Open Channel".to_string()
            } else {
                format!("Open Channel · {}", video.channel)
            };
            (lbl, "[Ctrl+G]")
        }
        VideoAction::RemoveFromWatchHistory => ("Remove from History".to_string(), "[Ctrl+X]"),
    }
}

pub(super) fn render_downloads_modal(
    frame: &mut Frame,
    app: &App,
    selected: usize,
    scroll: usize,
    area: Rect,
    areas: &mut RenderAreas,
) -> usize {
    if app.downloads.is_empty() {
        return 0;
    }
    if app.downloads.len() == 1 {
        render_single_download_modal(frame, app, &app.downloads[0], area, areas);
        0
    } else {
        render_multi_downloads_modal(frame, app, selected, scroll, area, areas)
    }
}

pub(super) fn render_single_download_modal(
    frame: &mut Frame,
    app: &App,
    job: &DownloadJob,
    area: Rect,
    areas: &mut RenderAreas,
) {
    let popup_w = area.width.saturating_sub(4).clamp(44, 74).min(area.width);
    let has_err_detail = job
        .finished_msg
        .as_ref()
        .is_some_and(|(k, _)| matches!(k, ToastKind::Err))
        && job.last_error.is_some();
    let base_h: u16 = if has_err_detail { 11 } else { 10 };
    let popup_h = base_h.min(area.height.saturating_sub(2)).min(area.height);
    let rect = centered_rect(popup_w, popup_h, area);
    areas.modal_area = rect;

    frame.render_widget(Clear, rect);

    let title_text = match (&job.kind, &job.used_cookies) {
        (DownloadKind::Video { .. }, Some(src)) => {
            format!(" ↓ Download Video · {} cookies ", src.display_label())
        }
        (DownloadKind::Audio { format }, Some(src)) => {
            format!(
                " ♪ Download {} · {} cookies ",
                format.display_label(),
                src.display_label()
            )
        }
        (DownloadKind::Video { .. }, None) => " ↓ Download Video ".to_string(),
        (DownloadKind::Audio { format }, None) => {
            format!(" ♪ Download {} ", format.display_label())
        }
    };

    let block = Block::default()
        .title(Span::styled(
            title_text,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Gray));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.width < 12 || inner.height < 5 {
        return;
    }

    let pad_area = Rect {
        x: inner.x + 1,
        y: inner.y,
        width: inner.width.saturating_sub(2),
        height: inner.height,
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(pad_area);

    let dl_dir = app.config.display_download_dir();
    let target_line = match &job.kind {
        DownloadKind::Video { label, .. } => {
            let max_dir = (chunks[0].width as usize)
                .saturating_sub(3 + UnicodeWidthStr::width(label.as_str()) + 5);
            Line::from(vec![
                Span::styled(
                    "↓  ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(label.as_str(), Style::default().fg(Color::White)),
                Span::styled("  →  ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    truncate_width(&dl_dir, max_dir),
                    Style::default().fg(Color::Gray),
                ),
            ])
        }
        DownloadKind::Audio { format } => {
            let lbl = format!("{} (Best Quality)", format.display_label());
            let max_dir = (chunks[0].width as usize).saturating_sub(3 + lbl.len() + 5);
            Line::from(vec![
                Span::styled(
                    "↓  ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(lbl, Style::default().fg(Color::White)),
                Span::styled("  →  ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    truncate_width(&dl_dir, max_dir),
                    Style::default().fg(Color::Gray),
                ),
            ])
        }
    };
    frame.render_widget(Paragraph::new(target_line), chunks[0]);

    let clipped_title = truncate_width(&job.video.title, chunks[1].width as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(
            clipped_title,
            Style::default().fg(Color::DarkGray),
        )),
        chunks[1],
    );

    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(chunks[2].width as usize),
            Style::default().fg(Color::DarkGray),
        )),
        chunks[2],
    );

    if let Some((toast_kind, msg)) = &job.finished_msg {
        let (icon, color) = match toast_kind {
            ToastKind::Ok => ("✓", Color::Green),
            ToastKind::Warn => ("⚠", Color::Yellow),
            ToastKind::Err => ("✗", Color::Red),
            ToastKind::Info => ("›", Color::DarkGray),
        };
        let clipped_msg = truncate_width(msg, chunks[4].width.saturating_sub(3) as usize);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("{icon}  "),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(clipped_msg, Style::default().fg(Color::White)),
            ])),
            chunks[4],
        );
        if matches!(toast_kind, ToastKind::Err)
            && let Some(err_line) = &job.last_error
        {
            if chunks[5].height >= 2 {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        err_line.as_str(),
                        Style::default().fg(Color::Red),
                    ))
                    .wrap(Wrap { trim: true }),
                    chunks[5],
                );
            } else {
                let clipped = truncate_width(err_line, chunks[5].width as usize);
                frame.render_widget(
                    Paragraph::new(Span::styled(clipped, Style::default().fg(Color::Red))),
                    chunks[5],
                );
            }
        }
        let narrow = chunks[6].width < 46;
        let mut footer_spans = if narrow {
            vec![
                Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Close  ", Style::default().fg(Color::Gray)),
            ]
        } else {
            vec![
                Span::styled("[Enter / Esc]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Close   ", Style::default().fg(Color::Gray)),
            ]
        };
        if job.is_retryable() {
            footer_spans.push(Span::styled("[R]", Style::default().fg(Color::DarkGray)));
            footer_spans.push(Span::styled(
                if narrow { " Retry  " } else { " Retry   " },
                Style::default().fg(Color::White),
            ));
        }
        footer_spans.push(Span::styled("[X]", Style::default().fg(Color::DarkGray)));
        footer_spans.push(Span::styled(" Clear", Style::default().fg(Color::Gray)));
        frame.render_widget(Paragraph::new(Line::from(footer_spans)), chunks[6]);
    } else if job.cancelling {
        let clipped = truncate_width(
            "Cancelling & cleaning partial files...",
            chunks[4].width.saturating_sub(3) as usize,
        );
        let mut cancel_spans = vec![Span::styled(
            format!("{}  ", app.spinner_char()),
            Style::default().fg(Color::Yellow),
        )];
        cancel_spans.extend(render_shimmer_spans(&clipped, app.spinner_tick, false));
        frame.render_widget(Paragraph::new(Line::from(cancel_spans)), chunks[4]);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("[Esc / B]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Hide", Style::default().fg(Color::Gray)),
            ])),
            chunks[6],
        );
    } else {
        let show_phase = matches!(job.kind, DownloadKind::Video { .. });
        let progress_line =
            render_job_progress_line(app, job, show_phase, chunks[4].width as usize);
        frame.render_widget(Paragraph::new(progress_line), chunks[4]);
        let narrow = chunks[6].width < 46;
        let hints = if narrow {
            Line::from(vec![
                Span::styled("[Esc/B]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Bg  ", Style::default().fg(Color::White)),
                Span::styled("[X]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Cancel", Style::default().fg(Color::Gray)),
            ])
        } else {
            Line::from(vec![
                Span::styled("[Esc / B]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Background   ", Style::default().fg(Color::White)),
                Span::styled("[X / Ctrl+C]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Cancel download", Style::default().fg(Color::Gray)),
            ])
        };
        frame.render_widget(Paragraph::new(hints), chunks[6]);
    }
}

pub(super) fn render_job_progress_line(
    app: &App,
    job: &DownloadJob,
    show_phase: bool,
    avail: usize,
) -> Line<'static> {
    match &job.stage {
        DownloadStage::Queued => {
            let clipped = truncate_width(
                "Queued — waiting for download slot...",
                avail.saturating_sub(3),
            );
            let mut spans = vec![Span::styled("…  ", Style::default().fg(Color::DarkGray))];
            spans.extend(render_shimmer_spans(&clipped, app.spinner_tick, true));
            Line::from(spans)
        }
        DownloadStage::Starting => {
            let clipped = truncate_width("Starting download...", avail.saturating_sub(3));
            let mut spans = vec![Span::styled(
                format!("{}  ", app.spinner_char()),
                Style::default().fg(Color::White),
            )];
            spans.extend(render_shimmer_spans(&clipped, app.spinner_tick, false));
            Line::from(spans)
        }
        DownloadStage::Downloading {
            downloaded,
            speed,
            eta,
            phase,
            ..
        } => {
            let phase_tag = if show_phase {
                phase.map(|p| format!("{}  ", p.label()))
            } else {
                None
            };
            let Some(pct) = job.rendered_percent() else {
                let mut detail = downloaded
                    .clone()
                    .unwrap_or_else(|| "Downloading...".to_string());
                if !speed.is_empty() && speed != "0B/s" {
                    detail.push_str("  ·  ");
                    detail.push_str(speed);
                }
                if !eta.is_empty() && eta != "--:--" {
                    detail.push_str("  ·  ETA ");
                    detail.push_str(eta);
                }
                let use_phase = phase_tag
                    .as_deref()
                    .filter(|tag| avail >= 3 + tag.len() + 12);
                let prefix_w = 3 + use_phase.map_or(0, str::len);
                let mut spans = vec![Span::styled(
                    format!("{}  ", app.spinner_char()),
                    Style::default().fg(Color::White),
                )];
                if let Some(tag) = use_phase {
                    spans.push(Span::styled(
                        tag.to_string(),
                        Style::default().fg(Color::Gray),
                    ));
                }
                let clipped = truncate_width(&detail, avail.saturating_sub(prefix_w));
                if downloaded.is_none() && (speed.is_empty() || speed == "0B/s") {
                    spans.extend(render_shimmer_spans(&clipped, app.spinner_tick, false));
                } else {
                    spans.push(Span::styled(clipped, Style::default().fg(Color::White)));
                }
                return Line::from(spans);
            };
            let pct_str = format!("  {:5.1}%", pct);
            let tail_full = format!("  ·  {speed}  ·  ETA {eta}");
            let tail_compact = format!("  ·  {speed} {eta}");
            let use_phase = phase_tag
                .as_deref()
                .filter(|tag| avail >= 3 + tag.len() + 10 + pct_str.len() + tail_compact.len());
            let prefix_w = 3 + use_phase.map_or(0, str::len);
            let (tail, bar_w) = if avail >= prefix_w + 12 + pct_str.len() + tail_full.len() {
                let bw = avail
                    .saturating_sub(prefix_w + pct_str.len() + tail_full.len())
                    .clamp(12, 24);
                (tail_full, bw)
            } else if avail >= prefix_w + 8 + pct_str.len() + tail_compact.len() {
                let bw = avail
                    .saturating_sub(prefix_w + pct_str.len() + tail_compact.len())
                    .clamp(8, 16);
                (tail_compact, bw)
            } else {
                let bw = avail.saturating_sub(prefix_w + pct_str.len()).clamp(6, 16);
                (String::new(), bw)
            };
            let (filled, empty) = render_braille_bar(pct, bar_w);
            let mut spans = vec![Span::styled(
                "↓  ",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )];
            if let Some(tag) = use_phase {
                spans.push(Span::styled(
                    tag.to_string(),
                    Style::default().fg(Color::Gray),
                ));
            }
            spans.extend([
                Span::styled(filled, Style::default().fg(Color::White)),
                Span::styled(empty, Style::default().fg(Color::DarkGray)),
                Span::styled(
                    pct_str,
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
            ]);
            if !tail.is_empty() {
                spans.push(Span::styled(tail, Style::default().fg(Color::Gray)));
            }
            Line::from(spans)
        }
        DownloadStage::PostProcessing => {
            let clipped = truncate_width("Processing & merging media...", avail.saturating_sub(6));
            let mut spans = vec![
                Span::styled(
                    format!("{}  ", app.spinner_char()),
                    Style::default().fg(Color::White),
                ),
                Span::styled(
                    "⚙  ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            spans.extend(render_shimmer_spans(&clipped, app.spinner_tick, false));
            Line::from(spans)
        }
    }
}

pub(super) fn render_multi_downloads_modal(
    frame: &mut Frame,
    app: &App,
    selected: usize,
    scroll: usize,
    area: Rect,
    areas: &mut RenderAreas,
) -> usize {
    let total = app.downloads.len();
    let sel = selected.min(total.saturating_sub(1));
    let active_count = app.active_download_count();
    let done_count = total.saturating_sub(active_count);

    let popup_w = area.width.saturating_sub(4).clamp(52, 82).min(area.width);
    let desired_rows = (total.min(6) as u16) * 2;
    let popup_h = (desired_rows + 6)
        .min(area.height.saturating_sub(2))
        .max(10)
        .min(area.height);
    let rect = centered_rect(popup_w, popup_h, area);
    areas.modal_area = rect;

    frame.render_widget(Clear, rect);

    let title_text = match (active_count, done_count) {
        (a, 0) => format!(" ↓ Downloads · {a} active "),
        (0, d) => format!(" ↓ Downloads · {d} finished "),
        (a, d) => format!(" ↓ Downloads · {a} active · {d} done "),
    };

    let block = Block::default()
        .title(Span::styled(
            title_text,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Gray));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.width < 16 || inner.height < 6 {
        return scroll;
    }

    let pad_area = Rect {
        x: inner.x + 1,
        y: inner.y,
        width: inner.width.saturating_sub(2),
        height: inner.height,
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // 0: Destination dir + index counter
            Constraint::Length(1), // 1: Divider
            Constraint::Min(2),    // 2: Scrollable jobs list (2 lines per job)
            Constraint::Length(1), // 3: Divider
            Constraint::Length(1), // 4: Footer hints
        ])
        .split(pad_area);

    let dl_dir = app.config.display_download_dir();
    let idx_badge = format!("{}/{total}", sel + 1);
    let dir_max = (chunks[0].width as usize).saturating_sub(idx_badge.len() + 6);
    let dir_str = truncate_width(&dl_dir, dir_max);
    let dir_w = 3 + display_width(dir_str.as_str());
    let mut hdr_spans = vec![
        Span::styled("→  ", Style::default().fg(Color::DarkGray)),
        Span::styled(dir_str, Style::default().fg(Color::Gray)),
    ];
    let avail0 = chunks[0].width as usize;
    if avail0 > dir_w + idx_badge.len() + 1 {
        hdr_spans.push(Span::raw(" ".repeat(avail0 - dir_w - idx_badge.len())));
        hdr_spans.push(Span::styled(
            idx_badge,
            Style::default().fg(Color::DarkGray),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(hdr_spans)), chunks[0]);

    let div = "─".repeat(chunks[1].width as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(
            div.clone(),
            Style::default().fg(Color::DarkGray),
        )),
        chunks[1],
    );

    let list_w = chunks[2].width as usize;
    let vis_jobs = ((chunks[2].height as usize) / 2).max(1);
    let scroll_start = clamp_modal_scroll(scroll, sel, vis_jobs, total);
    let visible_jobs = total.saturating_sub(scroll_start).min(vis_jobs);
    areas.modal_scroll_offset = scroll_start;
    areas.modal_list_area = Rect {
        x: chunks[2].x,
        y: chunks[2].y,
        width: chunks[2].width,
        height: (visible_jobs * 2).min(chunks[2].height as usize) as u16,
    };
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(visible_jobs * 2);

    for (i, job) in app
        .downloads
        .iter()
        .enumerate()
        .skip(scroll_start)
        .take(vis_jobs)
    {
        let is_sel = i == sel;
        let kind_tag = format!(" [{}]", job.short_kind_label());
        let status_ico: (&str, Color) = if let Some((tk, _)) = &job.finished_msg {
            match tk {
                ToastKind::Ok => ("✓ ", Color::Green),
                ToastKind::Warn => ("⚠ ", Color::Yellow),
                ToastKind::Err => ("✗ ", Color::Red),
                ToastKind::Info => ("› ", Color::DarkGray),
            }
        } else if job.cancelling {
            (app.spinner_char(), Color::Yellow)
        } else if matches!(job.stage, DownloadStage::Queued) {
            ("… ", Color::DarkGray)
        } else {
            (app.spinner_char(), Color::White)
        };

        let cookie_w = if job.used_cookies.is_some() && list_w >= 64 {
            10
        } else {
            0
        };
        let title_budget = list_w.saturating_sub(4 + kind_tag.len() + cookie_w + 2);
        let title_trunc = truncate_width(&job.video.title, title_budget);
        let title_style = if is_sel {
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        let mut row1 = vec![
            if is_sel {
                Span::styled(
                    "▶ ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::raw("  ")
            },
            Span::styled(
                if status_ico.0.ends_with(' ') {
                    status_ico.0.to_string()
                } else {
                    format!("{} ", status_ico.0)
                },
                Style::default().fg(status_ico.1),
            ),
            Span::styled(title_trunc, title_style),
            Span::styled(kind_tag, Style::default().fg(Color::DarkGray)),
        ];
        // Avoid borrowing title_trunc twice; already moved into row1
        if job.used_cookies.is_some() && list_w >= 64 {
            row1.push(Span::styled(
                " · cookies",
                Style::default().fg(Color::DarkGray),
            ));
        }
        lines.push(Line::from(row1));

        // Second line: indented live progress bar or completion/error detail
        let detail_budget = list_w.saturating_sub(4);
        let mut row2_spans = vec![Span::raw("    ")];
        if let Some((tk, msg)) = &job.finished_msg {
            let detail_text = if matches!(tk, ToastKind::Err)
                && let Some(err) = &job.last_error
            {
                err.as_str()
            } else {
                msg.as_str()
            };
            let color = match tk {
                ToastKind::Ok => Color::DarkGray,
                ToastKind::Warn => Color::Yellow,
                ToastKind::Err => Color::Red,
                ToastKind::Info => Color::DarkGray,
            };
            row2_spans.push(Span::styled(
                truncate_width(detail_text, detail_budget),
                Style::default().fg(color),
            ));
        } else if job.cancelling {
            row2_spans.push(Span::styled(
                truncate_width("Cancelling & cleaning partial files...", detail_budget),
                Style::default().fg(Color::Yellow),
            ));
        } else {
            let show_phase = matches!(job.kind, DownloadKind::Video { .. });
            let prog = render_job_progress_line(app, job, show_phase, detail_budget);
            row2_spans.extend(prog.spans);
        }
        lines.push(Line::from(row2_spans));
    }

    frame.render_widget(Paragraph::new(lines), chunks[2]);
    frame.render_widget(
        Paragraph::new(Span::styled(div, Style::default().fg(Color::DarkGray))),
        chunks[3],
    );

    let sel_active = app.downloads.get(sel).is_some_and(DownloadJob::is_active);
    let sel_retryable = app
        .downloads
        .get(sel)
        .is_some_and(DownloadJob::is_retryable);
    let x_lbl = if sel_active { "Cancel" } else { "Remove" };
    let esc_lbl = if active_count > 0 {
        "Background"
    } else {
        "Close"
    };
    let narrow = chunks[4].width
        < if sel_retryable && done_count > 0 {
            78
        } else {
            64
        };
    let footer = if narrow {
        let mut h = vec![
            Span::styled("[Esc/B]", Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" {esc_lbl}  "), Style::default().fg(Color::White)),
        ];
        if sel_retryable {
            h.push(Span::styled("[R]", Style::default().fg(Color::DarkGray)));
            h.push(Span::styled(" Retry  ", Style::default().fg(Color::White)));
        }
        h.push(Span::styled("[X]", Style::default().fg(Color::DarkGray)));
        h.push(Span::styled(
            format!(" {x_lbl}"),
            Style::default().fg(Color::Gray),
        ));
        if done_count > 0 {
            h.push(Span::styled("  [C]", Style::default().fg(Color::DarkGray)));
            h.push(Span::styled(" Clear", Style::default().fg(Color::Gray)));
        }
        Line::from(h)
    } else {
        let mut h = vec![
            Span::styled("[Esc / B]", Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" {esc_lbl}   "), Style::default().fg(Color::White)),
        ];
        if sel_retryable {
            h.push(Span::styled("[R]", Style::default().fg(Color::DarkGray)));
            h.push(Span::styled(" Retry   ", Style::default().fg(Color::White)));
        }
        h.push(Span::styled("[X]", Style::default().fg(Color::DarkGray)));
        h.push(Span::styled(
            format!(" {x_lbl}   "),
            Style::default().fg(Color::Gray),
        ));
        if done_count > 0 {
            h.push(Span::styled("[C]", Style::default().fg(Color::DarkGray)));
            h.push(Span::styled(
                " Clear done   ",
                Style::default().fg(Color::Gray),
            ));
        }
        h.push(Span::styled("[↑/↓]", Style::default().fg(Color::DarkGray)));
        h.push(Span::styled(" Select", Style::default().fg(Color::Gray)));
        Line::from(h)
    };
    frame.render_widget(Paragraph::new(footer), chunks[4]);
    scroll_start
}

pub(super) fn render_confirm_quit_downloads_modal(
    frame: &mut Frame,
    active_count: usize,
    area: Rect,
    areas: &mut RenderAreas,
) {
    let popup_w = area.width.saturating_sub(4).clamp(44, 62).min(area.width);
    let popup_h = 7u16.min(area.height.saturating_sub(2)).min(area.height);
    let rect = centered_rect(popup_w, popup_h, area);
    areas.modal_area = rect;

    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " Active Downloads ",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Gray));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.width < 14 || inner.height < 4 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(Rect {
            x: inner.x + 1,
            y: inner.y,
            width: inner.width.saturating_sub(2),
            height: inner.height,
        });

    let noun = if active_count == 1 {
        "download"
    } else {
        "downloads"
    };
    let prompt = format!("{active_count} active {noun} will be cancelled if you quit.");
    let prompt_msg = truncate_width(&prompt, chunks[1].width.saturating_sub(3) as usize);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "⚠  ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(prompt_msg, Style::default().fg(Color::White)),
        ])),
        chunks[1],
    );

    let narrow = chunks[3].width < 52;
    let footer = if narrow {
        Line::from(vec![
            Span::styled("[Y]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Quit  ", Style::default().fg(Color::White)),
            Span::styled("[T]", Style::default().fg(Color::DarkGray)),
            Span::styled(" View  ", Style::default().fg(Color::Gray)),
            Span::styled("[Esc/N]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Keep", Style::default().fg(Color::Gray)),
        ])
    } else {
        Line::from(vec![
            Span::styled("[Y]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Quit & cancel   ", Style::default().fg(Color::White)),
            Span::styled("[T]", Style::default().fg(Color::DarkGray)),
            Span::styled(" View   ", Style::default().fg(Color::Gray)),
            Span::styled("[Esc / N]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Keep running", Style::default().fg(Color::Gray)),
        ])
    };
    frame.render_widget(Paragraph::new(footer), chunks[3]);
}

pub(super) fn render_confirm_clear_modal(
    frame: &mut Frame,
    area: Rect,
    areas: &mut RenderAreas,
    title: &str,
    prompt: &str,
) {
    let popup_w = area.width.saturating_sub(4).clamp(36, 58).min(area.width);
    let popup_h = 7u16.min(area.height.saturating_sub(2));
    let rect = centered_rect(popup_w, popup_h, area);
    areas.modal_area = rect;

    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Gray));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.width < 12 || inner.height < 4 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(Rect {
            x: inner.x + 1,
            y: inner.y,
            width: inner.width.saturating_sub(2),
            height: inner.height,
        });

    let prompt_msg = truncate_width(prompt, chunks[1].width.saturating_sub(3) as usize);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "⚠  ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(prompt_msg, Style::default().fg(Color::White)),
        ])),
        chunks[1],
    );

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("[Y]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Clear all   ", Style::default().fg(Color::White)),
            Span::styled("[Esc / N]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Cancel", Style::default().fg(Color::Gray)),
        ])),
        chunks[3],
    );
}

pub(super) fn help_section_header(title: &str) -> Line<'static> {
    Line::from(Span::styled(
        title.to_string(),
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    ))
}

pub(super) fn help_row(key: &str, desc: &str, key_w: usize, total_w: usize) -> Line<'static> {
    let kw = UnicodeWidthStr::width(key);
    let pad = key_w.saturating_sub(kw);
    let desc_max = total_w.saturating_sub(key_w + 2);
    Line::from(vec![
        Span::styled(key.to_string(), Style::default().fg(Color::White)),
        Span::raw(" ".repeat(pad + 2)),
        Span::styled(
            truncate_width(desc, desc_max),
            Style::default().fg(Color::Gray),
        ),
    ])
}

pub(super) fn render_help_modal(
    frame: &mut Frame,
    app: &mut App,
    scroll: usize,
    area: Rect,
    areas: &mut RenderAreas,
) -> usize {
    let dl_video_desc = format!(
        "Download video ({})",
        app.config.video_format.display_label()
    );
    let dl_audio_desc = format!(
        "Download audio ({})",
        app.config.audio_format.display_label()
    );
    let browse_rows: &[(&str, &str)] = &[
        ("Type", "Live fuzzy-filter results"),
        ("↑/↓  PgUp/Dn", "Move / jump selection"),
        ("Enter", "Open video Actions menu"),
        ("Ctrl+R", "Direct resolution picker"),
        ("Ctrl+D", dl_video_desc.as_str()),
        ("Ctrl+A", dl_audio_desc.as_str()),
        ("Ctrl+T", "Open Downloads / Progress"),
        ("Ctrl+Y", "Copy video URL to clipboard"),
        ("Ctrl+O", "Cycle sort order"),
        ("Ctrl+G", "Open video's channel"),
        ("Ctrl+H", "Open Watch History"),
        ("Ctrl+S", "New search / paste URL"),
        ("Ctrl+L", "Load more results / playlist"),
        ("Esc", "Clear filter / back / search"),
    ];

    let search_rows: &[(&str, &str)] = &[
        ("Enter", "Search / URL (empty=quit)"),
        ("Paste URL", "Video, playlist, or @channel"),
        ("↓/↑  Ctrl+N/P", "Navigate search history"),
        ("→ / Tab", "Accept ghost-text suggestion"),
        ("Ctrl+H", "Open Watch History"),
        ("Ctrl+T", "Open Downloads / Progress"),
        ("Ctrl+X / Del", "Delete selected history item"),
        ("Ctrl+K", "Clear all search history"),
        ("Ctrl+W / U", "Delete word / to start"),
    ];

    let history_rows: &[(&str, &str)] = &[
        ("Ctrl+H", "Open Watch History (MRU)"),
        ("0", "Toggle Resume / 0:00 in modal"),
        ("Ctrl+X", "Remove item (in Watch History)"),
        ("Ctrl+K", "Clear all (in Watch History)"),
    ];

    let modal_rows: &[(&str, &str)] = &[
        ("↑/↓  j/k", "Move selection / scroll"),
        ("Enter", "Confirm / skip to Best (auto)"),
        ("Esc / B", "Hide download to background"),
        ("R / X / C", "Retry / cancel / clear downloads"),
        ("S / X", "Remember / forget cookie browser"),
        ("Ctrl+C", "Quit app / cancel active modal"),
        ("F1 / ?", "Toggle Quick Help (? if empty)"),
    ];

    let two_col = area.width >= 94 && area.height >= 24;
    let popup_w = if two_col {
        area.width.saturating_sub(6).clamp(88, 102)
    } else {
        area.width.saturating_sub(4).clamp(44, 72)
    }
    .min(area.width);

    let inner_w = popup_w.saturating_sub(4) as usize;
    let content_lines: Vec<Line<'static>> = if two_col {
        let col_w = (inner_w.saturating_sub(3)) / 2;
        let key_w = 13usize;

        let mut left: Vec<Line<'static>> = Vec::new();
        left.push(help_section_header("Browse & Playback"));
        for &(k, d) in browse_rows {
            left.push(help_row(k, d, key_w, col_w));
        }
        left.push(Line::default());
        left.push(help_section_header("Watch History & Resume"));
        for &(k, d) in history_rows {
            left.push(help_row(k, d, key_w, col_w));
        }

        let mut right: Vec<Line<'static>> = Vec::new();
        right.push(help_section_header("Search & Direct URLs"));
        for &(k, d) in search_rows {
            right.push(help_row(k, d, key_w, col_w));
        }
        right.push(Line::default());
        right.push(help_section_header("Modals & Global"));
        for &(k, d) in modal_rows {
            right.push(help_row(k, d, key_w, col_w));
        }
        right.push(Line::default());
        right.push(Line::from(Span::styled(
            "Direct URLs: watch?v=, youtu.be/,",
            Style::default().fg(Color::DarkGray),
        )));
        right.push(Line::from(Span::styled(
            "shorts/, playlist?list=, /@channel",
            Style::default().fg(Color::DarkGray),
        )));

        let max_rows = left.len().max(right.len());
        let mut combined = Vec::with_capacity(max_rows);
        for i in 0..max_rows {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut lw = 0usize;
            if let Some(l) = left.get(i) {
                for s in &l.spans {
                    lw += UnicodeWidthStr::width(s.content.as_ref());
                    spans.push(s.clone());
                }
            }
            if lw < col_w {
                spans.push(Span::raw(" ".repeat(col_w - lw)));
            }
            spans.push(Span::styled(" │ ", Style::default().fg(Color::DarkGray)));
            if let Some(r) = right.get(i) {
                spans.extend(r.spans.iter().cloned());
            }
            combined.push(Line::from(spans));
        }
        combined
    } else {
        let key_w = 13usize;
        let mut lines: Vec<Line<'static>> = Vec::new();
        lines.push(help_section_header("Browse & Playback"));
        for &(k, d) in browse_rows {
            lines.push(help_row(k, d, key_w, inner_w));
        }
        lines.push(Line::default());
        lines.push(help_section_header("Search & Direct URLs"));
        for &(k, d) in search_rows {
            lines.push(help_row(k, d, key_w, inner_w));
        }
        lines.push(Line::default());
        lines.push(help_section_header("Watch History & Resume"));
        for &(k, d) in history_rows {
            lines.push(help_row(k, d, key_w, inner_w));
        }
        lines.push(Line::default());
        lines.push(help_section_header("Modals & Global"));
        for &(k, d) in modal_rows {
            lines.push(help_row(k, d, key_w, inner_w));
        }
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            truncate_width(
                "Direct URLs: watch?v=, youtu.be/, shorts/, playlist?list=, /@channel",
                inner_w,
            ),
            Style::default().fg(Color::DarkGray),
        )));
        lines
    };

    let desired_h = (content_lines.len() as u16).saturating_add(6);
    let popup_h = desired_h
        .min(area.height.saturating_sub(2))
        .max(10)
        .min(area.height);
    let rect = centered_rect(popup_w, popup_h, area);
    areas.modal_area = rect;

    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ❯ Quick Help & Shortcuts ",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Gray));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.width < 16 || inner.height < 5 {
        app.help_max_scroll = 0;
        return 0;
    }

    let pad_area = Rect {
        x: inner.x + 1,
        y: inner.y,
        width: inner.width.saturating_sub(2),
        height: inner.height,
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),    // 0: Scrollable shortcut body
            Constraint::Length(1), // 1: Divider
            Constraint::Length(1), // 2: Active session summary
            Constraint::Length(1), // 3: Footer hints
        ])
        .split(pad_area);

    let vis_h = chunks[0].height as usize;
    let max_scroll = content_lines.len().saturating_sub(vis_h);
    app.help_max_scroll = max_scroll;
    let clamped_scroll = scroll.min(max_scroll);

    let slice: Vec<Line<'static>> = content_lines
        .into_iter()
        .skip(clamped_scroll)
        .take(vis_h)
        .collect();
    frame.render_widget(Paragraph::new(slice), chunks[0]);

    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(chunks[1].width as usize),
            Style::default().fg(Color::DarkGray),
        )),
        chunks[1],
    );

    let mode_lbl = match app.config.mode {
        LaunchMode::Default => "video",
        LaunchMode::Audio => "audio",
        LaunchMode::Download => "download",
    };
    let qual_lbl = match app.config.default_quality {
        DefaultQuality::Ask => "ask".to_string(),
        DefaultQuality::Best => "best".to_string(),
        DefaultQuality::Height(h) => format!("{h}p"),
    };
    let resume_lbl = if app.config.resume { "on" } else { "off" };
    let session_str = format!(
        "Session: mode={mode_lbl} · sort={} · quality={qual_lbl} · resume={resume_lbl} · history={}",
        app.sort_label(),
        app.watch_history.entries().len()
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_width(&session_str, chunks[2].width as usize),
            Style::default().fg(Color::DarkGray),
        )),
        chunks[2],
    );

    let mut footer_spans = Vec::new();
    if max_scroll > 0 {
        footer_spans.push(Span::styled("[↑/↓]", Style::default().fg(Color::DarkGray)));
        footer_spans.push(Span::styled(" Scroll   ", Style::default().fg(Color::Gray)));
        footer_spans.push(Span::styled(
            format!("({}/{})   ", clamped_scroll + 1, max_scroll + 1),
            Style::default().fg(Color::DarkGray),
        ));
    }
    footer_spans.push(Span::styled(
        "[Esc / F1 / ?]",
        Style::default().fg(Color::DarkGray),
    ));
    footer_spans.push(Span::styled(" Close", Style::default().fg(Color::White)));
    frame.render_widget(Paragraph::new(Line::from(footer_spans)), chunks[3]);

    clamped_scroll
}
