use super::*;

pub(super) fn render_search_body(frame: &mut Frame, app: &mut App, area: Rect) -> Rect {
    if area.width < 16 || area.height < 5 {
        return Rect::default();
    }

    // Center container gracefully on wide monitors (max 96 cols), full width on smaller screens
    let container_w = area.width.saturating_sub(4).min(96);
    let container_x = area.x + (area.width.saturating_sub(container_w)) / 2;
    let top_pad = if area.height >= 16 { 1 } else { 0 };
    let container = Rect {
        x: container_x,
        y: area.y + top_pad,
        width: container_w,
        height: area.height.saturating_sub(top_pad),
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Rounded search input box
            Constraint::Length(1), // Spacer / Error / Spinner
            Constraint::Min(1),    // Recent history list
        ])
        .split(container);

    // 1. Rounded Search Box
    let box_border_color = if app.is_searching {
        Color::DarkGray
    } else {
        Color::Gray
    };
    let box_title = match parse_youtube_input(&app.search_input) {
        Some(target) => format!(" {} ", target.kind_badge()),
        None => " Search ".to_string(),
    };
    let search_block = Block::default()
        .title(Span::styled(
            box_title,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(box_border_color));

    let box_inner = search_block.inner(chunks[0]);
    frame.render_widget(search_block, chunks[0]);

    if box_inner.width > 4 && box_inner.height >= 1 {
        let prefix = " ❯ ";
        let prefix_w = UnicodeWidthStr::width(prefix);
        let input_max_w = (box_inner.width as usize)
            .saturating_sub(prefix_w + 1)
            .max(1);
        let (vis_input, cursor_col) =
            visible_input_window(&app.search_input, app.search_cursor, input_max_w);
        let vis_w = display_width(vis_input.as_str());

        let mut prompt_spans = vec![
            Span::styled(
                prefix,
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(vis_input, Style::default().fg(Color::White)),
        ];

        if !app.is_searching {
            let rem_w = input_max_w.saturating_sub(vis_w);
            if let Some((_, suffix)) = app.ghost_suggestion() {
                if rem_w > 0 {
                    prompt_spans.push(Span::styled(
                        truncate_width(&suffix, rem_w),
                        Style::default()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::DIM),
                    ));
                }
            } else if app.search_input.is_empty() && rem_w > 0 {
                prompt_spans.push(Span::styled(
                    truncate_width("Search YouTube or paste a video / playlist URL...", rem_w),
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::DIM),
                ));
            }
        }

        frame.render_widget(Paragraph::new(Line::from(prompt_spans)), box_inner);

        if !app.is_searching && app.modal.is_none() {
            let cx = box_inner.x.saturating_add((prefix_w + cursor_col) as u16);
            let max_x = box_inner.x + box_inner.width.saturating_sub(1);
            frame.set_cursor_position(Position::new(cx.min(max_x), box_inner.y));
        }
    }

    // 2. Searching spinner OR Error message
    if app.is_searching {
        let status = if app.loading_label.is_empty() {
            format!("Searching \"{}\"...", app.active_query)
        } else {
            app.loading_label.clone()
        };
        let spin_line = Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!("{}  ", app.spinner_char()),
                Style::default().fg(Color::White),
            ),
            Span::styled(
                truncate_width(&status, chunks[1].width.saturating_sub(5) as usize),
                Style::default().fg(Color::White),
            ),
        ]);
        frame.render_widget(Paragraph::new(spin_line), chunks[1]);
        return Rect::default();
    }

    if let Some(err) = &app.search_error {
        let err_line = Line::from(vec![
            Span::raw(" "),
            Span::styled(
                "✗  ",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                truncate_width(err, chunks[1].width.saturating_sub(5) as usize),
                Style::default().fg(Color::White),
            ),
        ]);
        frame.render_widget(Paragraph::new(err_line), chunks[1]);
    }

    // 3. Recent History Section
    let hist_section = chunks[2];
    if hist_section.height < 3 {
        return Rect::default();
    }

    let filter_src = if app.hist_idx.is_some() {
        app.saved_draft.as_str()
    } else {
        app.search_input.as_str()
    };
    let visible = app.history.filtered(filter_src);
    let total_all = app.history.entries().len();

    let h_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Recent header + hints
            Constraint::Length(1), // Hairline
            Constraint::Min(1),    // Scrollable history rows
        ])
        .split(hist_section);

    // Recent header row
    let count_badge = if total_all == 0 {
        "(empty)".to_string()
    } else if visible.len() == total_all {
        if let Some(hi) = app.hist_idx {
            format!("({}/{total_all})", hi + 1)
        } else {
            format!("({total_all})")
        }
    } else if let Some(hi) = app.hist_idx {
        format!("({}/{} of {total_all})", hi + 1, visible.len())
    } else {
        format!("({}/{total_all})", visible.len())
    };

    let left_hdr = format!(" Recent  {count_badge}");
    let right_hdr = if total_all > 0 {
        "[Ctrl+X] Delete  [Ctrl+K] Clear "
    } else {
        ""
    };

    let mut hdr_spans = vec![
        Span::styled(
            " Recent",
            Style::default()
                .fg(Color::Gray)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {count_badge}"),
            Style::default().fg(Color::DarkGray),
        ),
    ];

    let lh_w = UnicodeWidthStr::width(left_hdr.as_str());
    let rh_w = UnicodeWidthStr::width(right_hdr);
    let avail = h_chunks[0].width as usize;
    if !right_hdr.is_empty() && avail > lh_w + rh_w + 2 {
        hdr_spans.push(Span::raw(" ".repeat(avail - lh_w - rh_w)));
        hdr_spans.push(Span::styled(
            right_hdr,
            Style::default().fg(Color::DarkGray),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(hdr_spans)), h_chunks[0]);

    // Hairline
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(h_chunks[1].width as usize),
            Style::default().fg(Color::DarkGray),
        )),
        h_chunks[1],
    );

    let rows_area = h_chunks[2];
    app.hist_viewport_height = rows_area.height.max(1) as usize;
    crate::app::clamp_history_scroll(
        &mut app.hist_scroll_offset,
        app.hist_idx,
        app.hist_viewport_height,
        visible.len(),
    );

    if visible.is_empty() {
        let empty_msg = if total_all == 0 {
            "  No search history yet — type a query and press Enter."
        } else {
            "  No matching history entries."
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_width(empty_msg, rows_area.width as usize),
                Style::default().fg(Color::DarkGray),
            )),
            rows_area,
        );
        return Rect::default();
    }

    let vh = rows_area.height as usize;
    let start = app.hist_scroll_offset;
    let end = (start + vh).min(visible.len());
    let row_w = rows_area.width as usize;

    let mut lines = Vec::with_capacity(end - start);
    for (pos, item) in visible.iter().enumerate().take(end).skip(start) {
        let is_selected = app.hist_idx == Some(pos);
        if is_selected {
            let del_hint = "[Ctrl+X] ";
            let show_hint = row_w >= 34;
            let reserved = if show_hint { 4 + del_hint.len() + 2 } else { 4 };
            let text_max = row_w.saturating_sub(reserved);
            let clipped = truncate_width(item, text_max);
            let clipped_w = display_width(clipped.as_str());

            let mut spans = vec![
                Span::raw(" "),
                Span::styled(
                    "▶  ",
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
            ];
            if show_hint {
                let pad = row_w.saturating_sub(4 + clipped_w + del_hint.len());
                spans.push(Span::raw(" ".repeat(pad)));
                spans.push(Span::styled(del_hint, Style::default().fg(Color::DarkGray)));
            }
            lines.push(Line::from(spans));
        } else {
            let text_max = row_w.saturating_sub(5);
            let clipped = truncate_width(item, text_max);
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::styled("›  ", Style::default().fg(Color::DarkGray)),
                Span::styled(clipped, Style::default().fg(Color::Gray)),
            ]));
        }
    }

    frame.render_widget(Paragraph::new(lines), rows_area);
    rows_area
}
