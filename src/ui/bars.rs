use super::*;

pub(super) fn build_download_pill_spans(app: &App, compact: bool) -> Vec<Span<'static>> {
    let active: Vec<&DownloadJob> = app.downloads.iter().filter(|j| j.is_active()).collect();
    if !active.is_empty() {
        let spin = format!("{} ", app.spinner_char());
        if active.len() == 1 {
            let job = active[0];
            if job.cancelling {
                let mut s = vec![
                    Span::styled(spin, Style::default().fg(Color::Yellow)),
                    Span::styled("Cancelling", Style::default().fg(Color::Gray)),
                ];
                if !compact {
                    s.push(Span::styled(
                        " [Ctrl+T]",
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                return s;
            }
            match &job.stage {
                DownloadStage::Queued => {
                    let mut s = vec![
                        Span::styled(spin, Style::default().fg(Color::DarkGray)),
                        Span::styled("↓ Queued", Style::default().fg(Color::Gray)),
                    ];
                    if !compact {
                        s.push(Span::styled(
                            " [Ctrl+T]",
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    return s;
                }
                DownloadStage::Starting => {
                    let mut s = vec![
                        Span::styled(spin, Style::default().fg(Color::White)),
                        Span::styled(
                            "↓ 0%",
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ];
                    if !compact {
                        s.push(Span::styled(
                            " [Ctrl+T]",
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    return s;
                }
                DownloadStage::Downloading { percent, speed, .. } => {
                    let pct = percent.round().clamp(0.0, 100.0) as u32;
                    let mut s = vec![
                        Span::styled(spin, Style::default().fg(Color::White)),
                        Span::styled(
                            format!("↓ {pct}%"),
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ];
                    if !compact {
                        if !speed.is_empty() && speed != "0B/s" {
                            s.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
                            s.push(Span::styled(
                                speed.clone(),
                                Style::default().fg(Color::Gray),
                            ));
                        }
                        s.push(Span::styled(
                            " [Ctrl+T]",
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    return s;
                }
                DownloadStage::PostProcessing => {
                    let mut s = vec![
                        Span::styled(spin, Style::default().fg(Color::White)),
                        Span::styled(
                            "⚙ Merging",
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ];
                    if !compact {
                        s.push(Span::styled(
                            " [Ctrl+T]",
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    return s;
                }
            }
        } else {
            let sum_pct: f64 = active
                .iter()
                .map(|j| match &j.stage {
                    DownloadStage::Queued | DownloadStage::Starting => 0.0,
                    DownloadStage::Downloading { percent, .. } => percent.clamp(0.0, 100.0),
                    DownloadStage::PostProcessing => 99.0,
                })
                .sum();
            let avg_pct = (sum_pct / active.len() as f64).round() as u32;
            let mut s = vec![
                Span::styled(spin, Style::default().fg(Color::White)),
                Span::styled(
                    format!("↓ {} ({avg_pct}%)", active.len()),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if !compact {
                s.push(Span::styled(
                    " [Ctrl+T]",
                    Style::default().fg(Color::DarkGray),
                ));
            }
            return s;
        }
    }

    if app.downloads_unseen_done && !app.downloads.is_empty() {
        let failed = app.downloads.iter().filter(|j| j.is_failed()).count();
        let total = app.downloads.len();
        let mut s = if failed > 0 {
            vec![
                Span::styled(
                    "✗ ",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("↓ {failed} failed"),
                    Style::default().fg(Color::White),
                ),
            ]
        } else {
            vec![
                Span::styled(
                    "✓ ",
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("↓ {total} done"), Style::default().fg(Color::Gray)),
            ]
        };
        if !compact {
            s.push(Span::styled(
                " [Ctrl+T]",
                Style::default().fg(Color::DarkGray),
            ));
        }
        return s;
    }

    Vec::new()
}

pub(super) fn render_top_bar(frame: &mut Frame, app: &App, area: Rect) -> Rect {
    let avail = area.width as usize;
    let compact_pill = avail < 104;
    let pill_spans = build_download_pill_spans(app, compact_pill);
    let pill_w: usize = pill_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();

    // Secondary right-aligned badges (Watch History / Sort mode + Launch mode)
    let mut other_right: Vec<Span> = Vec::new();
    match app.screen {
        Screen::Search => {
            let wh_len = app.watch_history.entries().len();
            if wh_len > 0 && area.width >= 56 {
                other_right.push(Span::styled("↺ ", Style::default().fg(Color::DarkGray)));
                if pill_w > 0 && avail < 96 {
                    other_right.push(Span::styled(
                        format!("{wh_len}"),
                        Style::default().fg(Color::Gray),
                    ));
                } else {
                    other_right.push(Span::styled(
                        format!("Watch History: {wh_len}"),
                        Style::default().fg(Color::Gray),
                    ));
                }
                other_right.push(Span::styled(
                    " [Ctrl+H]",
                    Style::default().fg(Color::DarkGray),
                ));
            }
        }
        Screen::Browse => {
            other_right.push(Span::styled("Sort: ", Style::default().fg(Color::DarkGray)));
            other_right.push(Span::styled(
                app.sort_label(),
                Style::default().fg(Color::Gray),
            ));
        }
    }
    match app.config.mode {
        LaunchMode::Audio => {
            if !other_right.is_empty() {
                other_right.push(Span::styled("   ", Style::default()));
            }
            other_right.push(Span::styled(
                "[AUDIO]",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        LaunchMode::Download => {
            if !other_right.is_empty() {
                other_right.push(Span::styled("   ", Style::default()));
            }
            other_right.push(Span::styled(
                "[DOWNLOAD]",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        LaunchMode::Default => {}
    }

    let other_right_w: usize = other_right
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let combined_right_w = match (pill_w > 0, other_right_w > 0) {
        (true, true) => pill_w + 3 + other_right_w + 2,
        (true, false) => pill_w + 2,
        (false, true) => other_right_w + 2,
        (false, false) => 0,
    };

    let mut left_spans: Vec<Span> = vec![
        Span::raw("  "),
        Span::styled(
            "▶  yfyt",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ];

    match app.screen {
        Screen::Search => {
            if area.width >= 48 && avail > 38 + combined_right_w {
                left_spans.push(Span::styled(
                    "   ·   ",
                    Style::default().fg(Color::DarkGray),
                ));
                left_spans.push(Span::styled(
                    "Minimalist YouTube CLI",
                    Style::default().fg(Color::DarkGray),
                ));
            }
        }
        Screen::Browse => {
            let total = app.videos.len();
            let shown = app.filtered.len();
            let (unit_sg, unit_pl) = match &app.browse_source {
                BrowseSource::Search(_) => ("result", "results"),
                _ => ("video", "videos"),
            };
            let count_str = if app.filter_input.is_empty() {
                if total == 1 {
                    format!("1 {unit_sg}")
                } else {
                    format!("{total} {unit_pl}")
                }
            } else {
                format!("{shown}/{total}")
            };

            left_spans.push(Span::styled(
                "   ·   ",
                Style::default().fg(Color::DarkGray),
            ));

            // Dynamically budget query/source title width from exact prefix + suffix overhead
            // so the live Progress Pill is never pushed off-screen on 80-col terminals.
            let count_suffix = format!("  ({count_str})");
            let spin_w = if app.is_loading_more || app.is_searching {
                3
            } else {
                0
            };
            let source_overhead: usize = match &app.browse_source {
                BrowseSource::Search(_) => 2 + display_width(&count_suffix),
                BrowseSource::DirectVideo(_) => 11,
                BrowseSource::Playlist(_) => 13 + display_width(&count_suffix),
                BrowseSource::Channel(_) => 12 + display_width(&count_suffix),
                BrowseSource::WatchHistory => 0,
            };
            let base_left_fixed = 16 + source_overhead + spin_w + 2; // "  ▶  yfyt   ·   " + ... + gap
            let right_budget = if avail > base_left_fixed + combined_right_w + 8 {
                combined_right_w
            } else if pill_w > 0 && avail > base_left_fixed + pill_w + 8 {
                pill_w + 2
            } else {
                0
            };
            let q_max = avail
                .saturating_sub(base_left_fixed + right_budget)
                .clamp(1, 40);
            match &app.browse_source {
                BrowseSource::Search(q) => {
                    let q_trunc = truncate_width(q, q_max);
                    left_spans.push(Span::styled(
                        format!("\"{q_trunc}\""),
                        Style::default().fg(Color::White),
                    ));
                    left_spans.push(Span::styled(
                        format!("  ({count_str})"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                BrowseSource::DirectVideo(title) => {
                    left_spans.push(Span::styled(
                        "Direct",
                        Style::default()
                            .fg(Color::Gray)
                            .add_modifier(Modifier::BOLD),
                    ));
                    left_spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
                    left_spans.push(Span::styled(
                        truncate_width(title, q_max),
                        Style::default().fg(Color::White),
                    ));
                }
                BrowseSource::Playlist(title) => {
                    left_spans.push(Span::styled(
                        "Playlist",
                        Style::default()
                            .fg(Color::Gray)
                            .add_modifier(Modifier::BOLD),
                    ));
                    left_spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
                    left_spans.push(Span::styled(
                        truncate_width(title, q_max),
                        Style::default().fg(Color::White),
                    ));
                    left_spans.push(Span::styled(
                        format!("  ({count_str})"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                BrowseSource::Channel(title) => {
                    left_spans.push(Span::styled(
                        "Channel",
                        Style::default()
                            .fg(Color::Gray)
                            .add_modifier(Modifier::BOLD),
                    ));
                    left_spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
                    left_spans.push(Span::styled(
                        truncate_width(title, q_max),
                        Style::default().fg(Color::White),
                    ));
                    left_spans.push(Span::styled(
                        format!("  ({count_str})"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                BrowseSource::WatchHistory => {
                    left_spans.push(Span::styled(
                        "Watch History",
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    ));
                    left_spans.push(Span::styled(
                        format!("  ({count_str})"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
            }

            if app.is_loading_more || app.is_searching {
                left_spans.push(Span::styled(
                    format!("  {}", app.spinner_char()),
                    Style::default().fg(Color::DarkGray),
                ));
            }
        }
    }

    let left_w: usize = left_spans
        .iter()
        .map(|s| display_width(s.content.as_ref()))
        .sum();

    let mut pill_rect = Rect::default();
    if combined_right_w > 0 && avail > left_w + combined_right_w + 1 {
        let gap = avail - left_w - combined_right_w;
        left_spans.push(Span::raw(" ".repeat(gap)));
        if pill_w > 0 {
            let pill_x = area.x.saturating_add((left_w + gap) as u16);
            pill_rect = Rect::new(pill_x, area.y, pill_w as u16, 1);
            left_spans.extend(pill_spans);
            if other_right_w > 0 {
                left_spans.push(Span::raw("   "));
            }
        }
        left_spans.extend(other_right);
        left_spans.push(Span::raw("  "));
    } else if pill_w > 0 && avail > left_w + pill_w + 3 {
        // Prioritize keeping the live Progress Pill visible even on narrow terminals
        let gap = avail - left_w - pill_w - 2;
        left_spans.push(Span::raw(" ".repeat(gap)));
        let pill_x = area.x.saturating_add((left_w + gap) as u16);
        pill_rect = Rect::new(pill_x, area.y, pill_w as u16, 1);
        left_spans.extend(pill_spans);
        left_spans.push(Span::raw("  "));
    } else if other_right_w > 0 && avail > left_w + other_right_w + 3 {
        let gap = avail - left_w - other_right_w - 2;
        left_spans.push(Span::raw(" ".repeat(gap)));
        left_spans.extend(other_right);
        left_spans.push(Span::raw("  "));
    }

    frame.render_widget(Paragraph::new(Line::from(left_spans)), area);
    pill_rect
}

pub(super) fn render_bottom_bar(frame: &mut Frame, app: &App, area: Rect) {
    // Active toast takes over the fixed footer cleanly with ZERO layout jump
    if let Some(toast) = &app.toast {
        let (icon, color) = match toast.kind {
            ToastKind::Ok => ("✓", Color::Green),
            ToastKind::Warn => ("⚠", Color::Yellow),
            ToastKind::Err => ("✗", Color::Red),
            ToastKind::Info => ("›", Color::DarkGray),
        };
        let max_msg = area.width.saturating_sub(6) as usize;
        let msg = truncate_width(&toast.message, max_msg);
        let line = Line::from(vec![
            Span::raw("  "),
            Span::styled(
                format!("{icon}  "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(msg, Style::default().fg(Color::White)),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }

    type HintList = Vec<(&'static str, &'static str)>;

    let w = area.width as usize;
    let (left_hints, right_hints): (HintList, HintList) = match app.screen {
        Screen::Search => {
            if app.is_searching {
                (vec![], vec![("[Esc]", "Cancel")])
            } else {
                let enter_lbl = if app.search_input.trim().is_empty() {
                    "Quit"
                } else if let Some(target) = parse_youtube_input(&app.search_input) {
                    target.open_hint()
                } else {
                    "Search"
                };
                let esc_lbl = if app.hist_idx.is_some() {
                    "Unselect"
                } else if app.videos.is_empty() {
                    "Quit"
                } else {
                    "Back"
                };
                let help_key = if app.search_input.is_empty() {
                    "[?]"
                } else {
                    "[F1]"
                };
                (
                    vec![
                        ("[Enter]", enter_lbl),
                        ("[Ctrl+H]", "History"),
                        ("[↓/↑]", "Recent"),
                        ("[→/Tab]", "Complete"),
                        ("[Ctrl+X]", "Delete"),
                    ],
                    vec![(help_key, "Help"), ("[Esc]", esc_lbl)],
                )
            }
        }
        Screen::Browse => {
            let enter_lbl = match app.config.mode {
                LaunchMode::Audio => "Audio",
                LaunchMode::Download => "Download",
                LaunchMode::Default => {
                    if app
                        .selected_video()
                        .and_then(|v| app.watch_history.resume_position(&v.id))
                        .is_some()
                        && app.config.resume
                    {
                        "Resume"
                    } else {
                        "Play"
                    }
                }
            };
            let esc_lbl = if app.filter_input.is_empty() {
                "Search"
            } else {
                "Clear"
            };
            let help_key = if app.filter_input.is_empty() {
                "[?]"
            } else {
                "[F1]"
            };
            let show_quality_hint = app.config.default_quality != DefaultQuality::Ask
                || app.config.mode == LaunchMode::Audio;

            let mut left = vec![("[Enter]", enter_lbl)];
            if show_quality_hint {
                left.push(("[Ctrl+R]", "Quality"));
            }
            if app.browse_source == BrowseSource::WatchHistory {
                left.extend([
                    ("[Ctrl+D]", "Download"),
                    ("[Ctrl+A]", "MP3"),
                    ("[Ctrl+Y]", "Copy"),
                    ("[Ctrl+O]", "Sort"),
                    ("[Ctrl+X]", "Remove"),
                    ("[Ctrl+K]", "Clear"),
                    ("[Ctrl+S]", "Search"),
                ]);
            } else {
                left.extend([
                    ("[Ctrl+D]", "Download"),
                    ("[Ctrl+A]", "MP3"),
                    ("[Ctrl+Y]", "Copy"),
                    ("[Ctrl+O]", "Sort"),
                    ("[Ctrl+H]", "History"),
                    ("[Ctrl+S]", "Search"),
                ]);
                if app.continuation.is_some() {
                    left.push(("[Ctrl+L]", "More"));
                }
            }
            (left, vec![(help_key, "Help"), ("[Esc]", esc_lbl)])
        }
    };

    let hint_width = |items: &[(&str, &str)]| -> usize {
        items
            .iter()
            .enumerate()
            .map(|(i, (k, l))| {
                (if i == 0 { 0 } else { 3 })
                    + UnicodeWidthStr::width(*k)
                    + 1
                    + UnicodeWidthStr::width(*l)
            })
            .sum()
    };

    // Pin essential navigation hints (Help / Esc) on the right so they stay visible at 80-120 cols.
    let pinned_right: Vec<(&str, &str)> = if right_hints.is_empty() {
        Vec::new()
    } else if hint_width(&right_hints) + 4 <= w {
        right_hints
    } else if let Some(last) = right_hints.last().copied()
        && hint_width(&[last]) + 4 <= w
    {
        vec![last]
    } else {
        Vec::new()
    };

    let right_w = hint_width(&pinned_right);
    let right_reserve = if right_w > 0 { right_w + 5 } else { 2 }; // gap (3) + right + trailing pad (2)
    let left_budget = w.saturating_sub(right_reserve);

    let mut spans = vec![Span::raw("  ")];
    let mut used = 2usize;
    let mut left_count = 0usize;
    for (key, label) in &left_hints {
        let gap = if left_count == 0 { "" } else { "   " };
        let piece_w = gap.len() + UnicodeWidthStr::width(*key) + 1 + UnicodeWidthStr::width(*label);
        if used + piece_w > left_budget {
            break;
        }
        if !gap.is_empty() {
            spans.push(Span::raw(gap));
        }
        spans.push(Span::styled(*key, Style::default().fg(Color::DarkGray)));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*label, Style::default().fg(Color::Gray)));
        used += piece_w;
        left_count += 1;
    }

    if !pinned_right.is_empty() {
        let target_right_start = w.saturating_sub(right_w + 2);
        if target_right_start > used {
            spans.push(Span::raw(" ".repeat(target_right_start - used)));
        } else if left_count > 0 {
            spans.push(Span::raw("   "));
        }
        for (i, (key, label)) in pinned_right.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw("   "));
            }
            spans.push(Span::styled(*key, Style::default().fg(Color::DarkGray)));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(*label, Style::default().fg(Color::Gray)));
        }
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}
