use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui_image::{Resize, StatefulImage};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, BrowseSource, Modal, ResolutionPurpose, Screen, ToastKind};
use crate::config::{DefaultQuality, LaunchMode};
use crate::models::{
    DownloadStage, format_duration_secs, format_relative_time, render_braille_bar,
};
use crate::watch_history::WatchStatus;
use crate::youtube::{DownloadKind, parse_youtube_input};

#[derive(Debug, Default, Clone, Copy)]
pub struct RenderAreas {
    pub list_area: Rect,
    pub history_area: Rect,
}

pub fn render(frame: &mut Frame, app: &mut App) -> RenderAreas {
    let area = frame.area();
    let mut areas = RenderAreas::default();

    if area.width < 20 || area.height < 8 {
        return areas;
    }

    // Consistent, jitter-free chrome:
    // Row 0: Full-width top header bar
    // Row 1: Hairline divider
    // Middle: Responsive body (Search or Browse)
    // N-2:   Hairline divider
    // N-1:   Fixed bottom footer bar (shows Toast in-place with ZERO layout shift!)
    let shell = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    render_top_bar(frame, app, shell[0]);
    render_hairline(frame, shell[1]);

    match app.screen {
        Screen::Search => {
            areas.history_area = render_search_body(frame, app, shell[2]);
        }
        Screen::Browse => {
            areas.list_area = render_browse_body(frame, app, shell[2]);
        }
    }

    render_hairline(frame, shell[3]);
    render_bottom_bar(frame, app, shell[4]);

    if app.modal.is_some() {
        render_modal(frame, app, area);
    }

    areas
}

fn render_hairline(frame: &mut Frame, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(area.width as usize),
            Style::default().fg(Color::DarkGray),
        )),
        area,
    );
}

fn render_top_bar(frame: &mut Frame, app: &App, area: Rect) {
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
            if area.width >= 48 {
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

            let q_max = (area.width as usize).saturating_sub(58).clamp(10, 40);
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

            if app.is_loading_more {
                left_spans.push(Span::styled(
                    format!("  {}", app.spinner_char()),
                    Style::default().fg(Color::DarkGray),
                ));
            }
        }
    }

    // Right-aligned pills (History badge / Sort mode + Launch mode)
    let mut right_spans: Vec<Span> = Vec::new();
    match app.screen {
        Screen::Search => {
            let wh_len = app.watch_history.entries().len();
            if wh_len > 0 && area.width >= 56 {
                right_spans.push(Span::styled("↺ ", Style::default().fg(Color::DarkGray)));
                right_spans.push(Span::styled(
                    format!("Watch History: {wh_len}"),
                    Style::default().fg(Color::Gray),
                ));
                right_spans.push(Span::styled(
                    " [Ctrl+H]",
                    Style::default().fg(Color::DarkGray),
                ));
            }
        }
        Screen::Browse => {
            right_spans.push(Span::styled("Sort: ", Style::default().fg(Color::DarkGray)));
            right_spans.push(Span::styled(
                app.sort_label(),
                Style::default().fg(Color::Gray),
            ));
        }
    }
    match app.config.mode {
        LaunchMode::Audio => {
            if !right_spans.is_empty() {
                right_spans.push(Span::styled("   ", Style::default()));
            }
            right_spans.push(Span::styled(
                "[AUDIO]",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        LaunchMode::Download => {
            if !right_spans.is_empty() {
                right_spans.push(Span::styled("   ", Style::default()));
            }
            right_spans.push(Span::styled(
                "[DOWNLOAD]",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        LaunchMode::Default => {}
    }
    if !right_spans.is_empty() {
        right_spans.push(Span::raw("  "));
    }

    let left_w: usize = left_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let right_w: usize = right_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let avail = area.width as usize;

    if avail > left_w + right_w + 1 {
        left_spans.push(Span::raw(" ".repeat(avail - left_w - right_w)));
        left_spans.extend(right_spans);
    }

    frame.render_widget(Paragraph::new(Line::from(left_spans)), area);
}

fn render_bottom_bar(frame: &mut Frame, app: &App, area: Rect) {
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

    let w = area.width as usize;
    let hints: Vec<(&str, &str)> = match app.screen {
        Screen::Search => {
            if app.is_searching {
                vec![("[Esc]", "Cancel")]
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
                vec![
                    ("[Enter]", enter_lbl),
                    ("[Ctrl+H]", "History"),
                    ("[↓/↑]", "Recent"),
                    ("[→/Tab]", "Complete"),
                    ("[Ctrl+X]", "Delete"),
                    ("[?]", "Help"),
                    ("[Esc]", esc_lbl),
                ]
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
            if app.browse_source == BrowseSource::WatchHistory {
                vec![
                    ("[Enter]", enter_lbl),
                    ("[Ctrl+D]", "Download"),
                    ("[Ctrl+A]", "MP3"),
                    ("[Ctrl+Y]", "Copy"),
                    ("[Ctrl+X]", "Remove"),
                    ("[Ctrl+K]", "Clear"),
                    ("[Ctrl+S]", "Search"),
                    ("[?]", "Help"),
                    ("[Esc]", esc_lbl),
                ]
            } else {
                vec![
                    ("[Enter]", enter_lbl),
                    ("[Ctrl+D]", "Download"),
                    ("[Ctrl+A]", "MP3"),
                    ("[Ctrl+Y]", "Copy"),
                    ("[Ctrl+O]", "Sort"),
                    ("[Ctrl+H]", "History"),
                    ("[Ctrl+S]", "Search"),
                    ("[Ctrl+L]", "More"),
                    ("[?]", "Help"),
                    ("[Esc]", esc_lbl),
                ]
            }
        }
    };

    let mut spans = vec![Span::raw("  ")];
    let mut used = 2usize;
    for (i, (key, label)) in hints.iter().enumerate() {
        let gap = if i == 0 { "" } else { "   " };
        let piece_w = gap.len() + UnicodeWidthStr::width(*key) + 1 + UnicodeWidthStr::width(*label);
        if used + piece_w + 1 > w {
            break;
        }
        if !gap.is_empty() {
            spans.push(Span::raw(gap));
        }
        spans.push(Span::styled(*key, Style::default().fg(Color::DarkGray)));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*label, Style::default().fg(Color::Gray)));
        used += piece_w;
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_search_body(frame: &mut Frame, app: &mut App, area: Rect) -> Rect {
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
        let vis_w = UnicodeWidthStr::width(vis_input.as_str());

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

    let visible = app.visible_history();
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
        "[↓/↑] Select  [Ctrl+X] Delete  [Ctrl+K] Clear "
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
    app.adjust_history_scroll(visible.len());

    if visible.is_empty() {
        let empty_msg = if total_all == 0 {
            "  No search history yet — type a query and press Enter."
        } else {
            "  No matching history entries."
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                empty_msg,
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
            let clipped_w = UnicodeWidthStr::width(clipped.as_str());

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

fn render_browse_body(frame: &mut Frame, app: &mut App, area: Rect) -> Rect {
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

fn render_left_list_column(frame: &mut Frame, app: &mut App, area: Rect) -> Rect {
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
    let left_w = prefix_w + UnicodeWidthStr::width(vis_filter.as_str());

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

fn render_video_list(frame: &mut Frame, app: &App, area: Rect) {
    if area.width < 12 || area.height == 0 {
        return;
    }

    if app.filtered.is_empty() {
        let msg = Line::from(vec![
            Span::raw("  "),
            Span::styled(
                "No matching videos — press Esc to clear filter",
                Style::default().fg(Color::DarkGray),
            ),
        ]);
        frame.render_widget(Paragraph::new(msg), area);
        return;
    }

    let vh = area.height as usize;
    let start = app.scroll_offset;
    let end = (start + vh).min(app.filtered.len());

    let has_watch_badges = (start..end).any(|pos| {
        let vid = &app.videos[app.filtered[pos].video_idx].id;
        matches!(
            app.watch_history.status(vid),
            Some(WatchStatus::InProgress { .. } | WatchStatus::Completed { .. })
        )
    });
    let badge_w: usize = if has_watch_badges { 2 } else { 0 };

    let list_w = area.width.saturating_sub(2) as usize;
    let num_w: usize = app.filtered.len().max(10).to_string().len();
    let prefix_w: usize = 2 + num_w + 2 + badge_w; // "▶ " + index + "  " + optional "↺ "/"✓ "
    let show_duration = list_w >= 62;
    let dur_col: usize = if show_duration { 8 } else { 0 }; // e.g. "10:59:12" or "  ● LIVE"
    let ch_cap: usize = if list_w >= 74 {
        22
    } else if list_w >= 54 {
        16
    } else {
        12
    };

    let max_ch = app
        .filtered
        .iter()
        .map(|e| UnicodeWidthStr::width(app.videos[e.video_idx].channel.as_str()))
        .max()
        .unwrap_or(0);
    let ch_col = max_ch.min(ch_cap);

    // Row layout: `▶ 01  [↺ ]<title>  [dur]  ·  <channel>`
    let dur_total = if show_duration { dur_col + 2 } else { 0 };
    let show_channel = list_w >= prefix_w + 18 + dur_total + 5 + 6 && ch_col > 0;
    let title_max = if show_channel {
        list_w
            .saturating_sub(prefix_w + dur_total + 5 + ch_col)
            .max(16)
    } else if show_duration {
        list_w.saturating_sub(prefix_w + dur_total).max(16)
    } else {
        list_w.saturating_sub(prefix_w).max(16)
    };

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
                let d_w = UnicodeWidthStr::width(d_trunc.as_str());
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

fn render_compact_preview_strip(frame: &mut Frame, app: &App, area: Rect) {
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
    let mut meta_spans = vec![
        Span::raw("  "),
        Span::styled("󰀓 ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            truncate_width(&video.channel, 22),
            Style::default().fg(Color::White),
        ),
        Span::styled("  ·  󰔛 ", Style::default().fg(Color::DarkGray)),
    ];
    if video.is_live {
        meta_spans.push(Span::styled("● ", Style::default().fg(Color::Red)));
        meta_spans.push(Span::styled(
            "LIVE",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        meta_spans.push(Span::styled(
            video.duration.as_str(),
            Style::default().fg(Color::Gray),
        ));
    }
    meta_spans.extend([
        Span::styled("  ·  󰈈 ", Style::default().fg(Color::DarkGray)),
        Span::styled(views_str, Style::default().fg(Color::Gray)),
        Span::styled("  ·  󰃰 ", Style::default().fg(Color::DarkGray)),
        Span::styled(video.age_display.as_str(), Style::default().fg(Color::Gray)),
    ]);
    match app.watch_history.status(&video.id) {
        Some(WatchStatus::InProgress { position_secs, .. }) => {
            meta_spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
            meta_spans.push(Span::styled("↺ ", Style::default().fg(Color::Yellow)));
            meta_spans.push(Span::styled(
                format_duration_secs(position_secs),
                Style::default().fg(Color::White),
            ));
        }
        Some(WatchStatus::Completed { .. }) => {
            meta_spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
            meta_spans.push(Span::styled("✓ Watched", Style::default().fg(Color::Green)));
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

fn render_preview_pane(frame: &mut Frame, app: &mut App, area: Rect) {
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

    let Some(video) = app.selected_video().cloned() else {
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

    let ch_text = truncate_width(&video.channel, inner.width.saturating_sub(4) as usize);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("󰀓  ", icon_style),
            Span::styled(ch_text, val_style),
        ])),
        chunks[2],
    );

    let dur_line = if video.is_live {
        Line::from(vec![
            Span::styled("󰔛  ", icon_style),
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
            Span::styled("󰔛  ", icon_style),
            Span::styled(video.duration.as_str(), val_style),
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
            Span::styled("󰈈  ", icon_style),
            Span::styled(views_str, val_style),
        ])),
        chunks[4],
    );

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("󰃰  ", icon_style),
            Span::styled(video.age_display.as_str(), val_style),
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
        app.preview_thumb_size = Size::new(fit_rect.width, fit_rect.height);

        let is_loading = app.thumbs_in_flight.contains(&video.id);
        let spinner = app.spinner_char();

        if app.modal.is_none() {
            if let Some(proto) = app.current_thumbnail_protocol_mut() {
                let widget = StatefulImage::new().resize(Resize::Fit(None));
                frame.render_stateful_widget(widget, fit_rect, proto);
            } else if is_loading {
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(format!("{spinner}  "), Style::default().fg(Color::DarkGray)),
                        Span::styled("Loading preview...", Style::default().fg(Color::DarkGray)),
                    ])),
                    fit_rect,
                );
            }
        }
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
}

fn render_modal(frame: &mut Frame, app: &mut App, area: Rect) {
    if let Some(Modal::Help { scroll }) = app.modal {
        let clamped = render_help_modal(frame, app, scroll, area);
        if let Some(Modal::Help { scroll: ref mut s }) = app.modal {
            *s = clamped;
        }
        return;
    }
    let Some(modal) = &app.modal else {
        return;
    };
    match modal {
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
            ..
        } => {
            let show_resume_row = *purpose == ResolutionPurpose::Play && resume_secs.is_some();
            let popup_w = area.width.saturating_sub(4).clamp(36, 58);
            let list_rows = if *loading {
                3u16
            } else {
                (options.len() as u16).clamp(2, 10)
            };
            let extra_h: u16 = if show_resume_row { 1 } else { 0 };
            let popup_h = (list_rows + 6 + extra_h).min(area.height.saturating_sub(2));
            let rect = centered_rect(popup_w, popup_h, area);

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

            if inner.width < 10 || inner.height < 4 {
                return;
            }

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

            let clipped_title = truncate_width(&video.title, chunks[0].width as usize);
            frame.render_widget(
                Paragraph::new(Span::styled(
                    clipped_title,
                    Style::default().fg(Color::DarkGray),
                )),
                chunks[0],
            );

            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(chunks[1].width as usize),
                    Style::default().fg(Color::DarkGray),
                )),
                chunks[1],
            );

            if show_resume_row && let Some(secs) = *resume_secs {
                let ts = format_duration_secs(secs);
                let row_w = chunks[2].width as usize;
                let (left_txt, right_hint, icon_color, left_color) = if *resume_enabled {
                    let verb = if *from_url_timestamp {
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
                frame.render_widget(Paragraph::new(Line::from(r_spans)), chunks[2]);
            }

            if *loading {
                let status_text = if loading_msg.is_empty() {
                    "Fetching available formats..."
                } else {
                    loading_msg.as_str()
                };
                let clipped_status =
                    truncate_width(status_text, chunks[3].width.saturating_sub(3) as usize);
                let lines = vec![
                    Line::default(),
                    Line::from(vec![
                        Span::styled(
                            format!("{}  ", app.spinner_char()),
                            Style::default().fg(Color::DarkGray),
                        ),
                        Span::styled(clipped_status, Style::default().fg(Color::White)),
                    ]),
                ];
                frame.render_widget(Paragraph::new(lines), chunks[3]);
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
                        Span::styled(" Best (auto)   ", Style::default().fg(Color::Gray)),
                        Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
                        Span::styled(" Cancel", Style::default().fg(Color::Gray)),
                    ])),
                    chunks[4],
                );
            } else {
                let max_vis = (chunks[3].height as usize).max(1);
                let scroll_start = selected.saturating_sub(max_vis - 1);
                let mut lines = Vec::with_capacity(options.len().min(max_vis));
                for (i, opt) in options.iter().enumerate().skip(scroll_start).take(max_vis) {
                    let is_sel = i == *selected;
                    let line = if is_sel {
                        Line::from(vec![
                            Span::styled(
                                "▶ ",
                                Style::default()
                                    .fg(Color::White)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                opt.label.as_str(),
                                Style::default()
                                    .fg(Color::White)
                                    .add_modifier(Modifier::BOLD),
                            ),
                        ])
                    } else {
                        Line::from(vec![
                            Span::raw("  "),
                            Span::styled(opt.label.as_str(), Style::default().fg(Color::Gray)),
                        ])
                    };
                    lines.push(line);
                }
                frame.render_widget(Paragraph::new(lines), chunks[3]);
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
                        Span::styled(" Select   ", Style::default().fg(Color::Gray)),
                        Span::styled("[↑/↓]", Style::default().fg(Color::DarkGray)),
                        Span::styled(" Move   ", Style::default().fg(Color::Gray)),
                        Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
                        Span::styled(" Cancel", Style::default().fg(Color::Gray)),
                    ])),
                    chunks[4],
                );
            }
        }
        Modal::Download {
            video,
            kind,
            used_cookies,
            stage,
            cancelling,
            finished_msg,
            last_error,
            ..
        } => {
            let popup_w = area.width.saturating_sub(4).clamp(42, 72);
            let popup_h = 10u16.min(area.height.saturating_sub(2));
            let rect = centered_rect(popup_w, popup_h, area);

            frame.render_widget(Clear, rect);

            let title_text = match (kind, used_cookies) {
                (DownloadKind::Video { .. }, Some(src)) => {
                    format!(" ↓ Download Video · {} cookies ", src.display_label())
                }
                (DownloadKind::AudioMp3, Some(src)) => {
                    format!(" ♪ Download MP3 · {} cookies ", src.display_label())
                }
                (DownloadKind::Video { .. }, None) => " ↓ Download Video ".to_string(),
                (DownloadKind::AudioMp3, None) => " ♪ Download MP3 ".to_string(),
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
            let target_line = match kind {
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
                DownloadKind::AudioMp3 => {
                    let lbl = "MP3 (Best Quality)";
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

            let clipped_title = truncate_width(&video.title, chunks[1].width as usize);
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

            if let Some((toast_kind, msg)) = finished_msg {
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
                    && let Some(err_line) = last_error
                {
                    let clipped = truncate_width(err_line, chunks[5].width as usize);
                    frame.render_widget(
                        Paragraph::new(Span::styled(clipped, Style::default().fg(Color::Red))),
                        chunks[5],
                    );
                }
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("[Enter / Esc]", Style::default().fg(Color::DarkGray)),
                        Span::styled(" Back to list", Style::default().fg(Color::Gray)),
                    ])),
                    chunks[6],
                );
            } else if *cancelling {
                let cancel_line = Line::from(vec![
                    Span::styled(
                        format!("{}  ", app.spinner_char()),
                        Style::default().fg(Color::Yellow),
                    ),
                    Span::styled(
                        "Cancelling & cleaning partial files...",
                        Style::default().fg(Color::White),
                    ),
                ]);
                frame.render_widget(Paragraph::new(cancel_line), chunks[4]);
            } else {
                let progress_line = match stage {
                    DownloadStage::Starting => Line::from(vec![
                        Span::styled(
                            format!("{}  ", app.spinner_char()),
                            Style::default().fg(Color::DarkGray),
                        ),
                        Span::styled("Starting download...", Style::default().fg(Color::White)),
                    ]),
                    DownloadStage::Downloading {
                        percent,
                        speed,
                        eta,
                    } => {
                        let bar_w = if chunks[4].width >= 60 { 24 } else { 16 };
                        let (filled, empty) = render_braille_bar(*percent, bar_w);
                        Line::from(vec![
                            Span::styled(
                                "↓  ",
                                Style::default()
                                    .fg(Color::White)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(filled, Style::default().fg(Color::White)),
                            Span::styled(empty, Style::default().fg(Color::DarkGray)),
                            Span::styled(
                                format!("  {:5.1}%", percent),
                                Style::default()
                                    .fg(Color::White)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled("  ·  ", Style::default().fg(Color::DarkGray)),
                            Span::styled(speed.as_str(), Style::default().fg(Color::Gray)),
                            Span::styled("  ·  ", Style::default().fg(Color::DarkGray)),
                            Span::styled("ETA ", Style::default().fg(Color::DarkGray)),
                            Span::styled(eta.as_str(), Style::default().fg(Color::Gray)),
                        ])
                    }
                    DownloadStage::PostProcessing => Line::from(vec![
                        Span::styled(
                            format!("{}  ", app.spinner_char()),
                            Style::default().fg(Color::DarkGray),
                        ),
                        Span::styled(
                            "⚙  ",
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            "Processing & merging media...",
                            Style::default().fg(Color::White),
                        ),
                    ]),
                };
                frame.render_widget(Paragraph::new(progress_line), chunks[4]);
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("[Esc / Ctrl+C]", Style::default().fg(Color::DarkGray)),
                        Span::styled(
                            " Cancel & clean partial files",
                            Style::default().fg(Color::Gray),
                        ),
                    ])),
                    chunks[6],
                );
            }
        }
        Modal::CookieConsent {
            reason,
            error_note,
            browsers,
            selected,
            has_saved_pref,
            ..
        } => {
            let popup_w = area.width.saturating_sub(4).clamp(44, 66);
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

            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(chunks[2].width as usize),
                    Style::default().fg(Color::DarkGray),
                )),
                chunks[2],
            );

            if browsers.is_empty() {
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
            } else {
                let max_vis = (chunks[3].height as usize).max(1);
                let scroll_start = selected.saturating_sub(max_vis - 1);
                let mut lines = Vec::with_capacity(browsers.len().min(max_vis));
                for (i, browser) in browsers.iter().enumerate().skip(scroll_start).take(max_vis) {
                    let is_sel = i == *selected;
                    let mut spans = if is_sel {
                        vec![
                            Span::styled(
                                "▶ ",
                                Style::default()
                                    .fg(Color::White)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                browser.label.as_str(),
                                Style::default()
                                    .fg(Color::White)
                                    .add_modifier(Modifier::BOLD),
                            ),
                        ]
                    } else {
                        vec![
                            Span::raw("  "),
                            Span::styled(browser.label.as_str(), Style::default().fg(Color::Gray)),
                        ]
                    };
                    if !browser.note.is_empty() {
                        spans.push(Span::styled(
                            format!("  ·  {}", browser.note),
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    lines.push(Line::from(spans));
                }
                frame.render_widget(Paragraph::new(lines), chunks[3]);
            }

            let privacy = truncate_width(
                "Cookies stay local — forwarded directly to yt-dlp/mpv.",
                chunks[4].width as usize,
            );
            frame.render_widget(
                Paragraph::new(Span::styled(privacy, Style::default().fg(Color::DarkGray))),
                chunks[4],
            );

            let hints = if browsers.is_empty() {
                vec![
                    Span::styled("[Esc]", Style::default().fg(Color::DarkGray)),
                    Span::styled(" Close", Style::default().fg(Color::Gray)),
                ]
            } else {
                let gap = if *has_saved_pref { "  " } else { "   " };
                let mut h = vec![
                    Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
                    Span::styled(format!(" Session{gap}"), Style::default().fg(Color::White)),
                    Span::styled("[S]", Style::default().fg(Color::DarkGray)),
                    Span::styled(format!(" Remember{gap}"), Style::default().fg(Color::Gray)),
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
        }
        Modal::ConfirmClearHistory { count } => {
            render_confirm_clear_modal(
                frame,
                area,
                " Clear Search History ",
                &format!(
                    "Delete all {count} saved history {}?",
                    if *count == 1 { "entry" } else { "entries" }
                ),
            );
        }
        Modal::ConfirmClearWatchHistory { count } => {
            render_confirm_clear_modal(
                frame,
                area,
                " Clear Watch History ",
                &format!(
                    "Delete all {count} watch history {} & resume points?",
                    if *count == 1 { "entry" } else { "entries" }
                ),
            );
        }
        Modal::Help { .. } => unreachable!("handled before borrow"),
    }
}

fn render_confirm_clear_modal(frame: &mut Frame, area: Rect, title: &str, prompt: &str) {
    let popup_w = area.width.saturating_sub(4).clamp(36, 58);
    let popup_h = 7u16.min(area.height.saturating_sub(2));
    let rect = centered_rect(popup_w, popup_h, area);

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
            Span::styled("[Enter / Y]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Clear all   ", Style::default().fg(Color::White)),
            Span::styled("[Esc / N]", Style::default().fg(Color::DarkGray)),
            Span::styled(" Cancel", Style::default().fg(Color::Gray)),
        ])),
        chunks[3],
    );
}

fn help_section_header(title: &str) -> Line<'static> {
    Line::from(Span::styled(
        title.to_string(),
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    ))
}

fn help_row(key: &str, desc: &str, key_w: usize, total_w: usize) -> Line<'static> {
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

fn render_help_modal(frame: &mut Frame, app: &mut App, scroll: usize, area: Rect) -> usize {
    let browse_rows: &[(&str, &str)] = &[
        ("Type", "Live fuzzy-filter results"),
        ("↑/↓  PgUp/Dn", "Move / jump selection"),
        ("Enter", "Play or resume video"),
        ("Ctrl+R", "Always open resolution picker"),
        ("Ctrl+D", "Download video (MKV)"),
        ("Ctrl+A", "Download audio (MP3)"),
        ("Ctrl+Y", "Copy video URL to clipboard"),
        ("Ctrl+O", "Cycle sort order"),
        ("Ctrl+H", "Open Watch History"),
        ("Ctrl+S", "New search / paste URL"),
        ("Ctrl+L", "Load more results / playlist"),
        ("Esc", "Clear filter / back to search"),
    ];

    let search_rows: &[(&str, &str)] = &[
        ("Enter", "Search query or open URL"),
        ("Paste URL", "Video, playlist, or @channel"),
        ("↓/↑  Ctrl+N/P", "Navigate search history"),
        ("→ / Tab", "Accept ghost-text suggestion"),
        ("Ctrl+H", "Open Watch History"),
        ("Ctrl+X / Del", "Delete selected history item"),
        ("Ctrl+K", "Clear all search history"),
        ("Ctrl+W / U", "Delete word / clear line"),
    ];

    let history_rows: &[(&str, &str)] = &[
        ("Ctrl+H", "Open Watch History (MRU)"),
        ("0 / R", "Toggle Resume / 0:00 in picker"),
        ("Ctrl+X", "Remove item (in Watch History)"),
        ("Ctrl+K", "Clear all (in Watch History)"),
    ];

    let modal_rows: &[(&str, &str)] = &[
        ("↑/↓  j/k", "Move selection / scroll"),
        ("Enter", "Confirm / skip to Best (auto)"),
        ("S / X", "Remember / forget cookie browser"),
        ("Esc / Ctrl+C", "Cancel modal or download"),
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
            "shorts/, playlist?list=, @channel",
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
        lines
    };

    let desired_h = (content_lines.len() as u16).saturating_add(6);
    let popup_h = desired_h.min(area.height.saturating_sub(2)).max(10);
    let rect = centered_rect(popup_w, popup_h, area);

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

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

/// Horizontally scroll a single-line text input so `cursor_char` stays visible within `max_w`
/// terminal display columns. Returns `(visible_slice, cursor_column_offset)`.
fn visible_input_window(input: &str, cursor_char: usize, max_w: usize) -> (String, usize) {
    if max_w == 0 {
        return (String::new(), 0);
    }
    let chars: Vec<(char, usize)> = input
        .chars()
        .map(|c| (c, UnicodeWidthChar::width(c).unwrap_or(0)))
        .collect();
    let cur = cursor_char.min(chars.len());
    let total_w: usize = chars.iter().map(|(_, w)| *w).sum();

    if total_w <= max_w {
        let cur_w: usize = chars[..cur].iter().map(|(_, w)| *w).sum();
        return (input.to_string(), cur_w);
    }

    // Keep cursor within [0, max_w], scrolling the left edge rightwards as needed
    let mut start = 0usize;
    let mut cur_w: usize = chars[..cur].iter().map(|(_, w)| *w).sum();
    while cur_w > max_w && start < cur {
        cur_w = cur_w.saturating_sub(chars[start].1);
        start += 1;
    }

    let mut out = String::new();
    let mut used = 0usize;
    for &(ch, w) in &chars[start..] {
        if used + w > max_w {
            break;
        }
        out.push(ch);
        used += w;
    }
    (out, cur_w.min(max_w))
}

fn truncate_width(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    let target = max_w.saturating_sub(1);
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > target {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn render_highlighted_padded_title(
    title: &str,
    max_w: usize,
    match_indices: &[u32],
    base_style: Style,
    hl_style: Style,
) -> Vec<Span<'static>> {
    if match_indices.is_empty() {
        let clipped = truncate_width(title, max_w);
        let used_w = UnicodeWidthStr::width(clipped.as_str());
        let mut spans = vec![Span::styled(clipped, base_style)];
        if used_w < max_w {
            spans.push(Span::raw(" ".repeat(max_w - used_w)));
        }
        return spans;
    }

    let total_w = UnicodeWidthStr::width(title);
    let needs_ellipsis = total_w > max_w;
    let limit = if needs_ellipsis {
        max_w.saturating_sub(1)
    } else {
        max_w
    };

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_buf = String::new();
    let mut cur_hl = false;
    let mut used_w = 0usize;
    let mut match_pos = 0usize;

    for (char_idx, ch) in title.chars().enumerate() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used_w + cw > limit {
            break;
        }
        while match_pos < match_indices.len() && (match_indices[match_pos] as usize) < char_idx {
            match_pos += 1;
        }
        let is_hl =
            match_pos < match_indices.len() && (match_indices[match_pos] as usize) == char_idx;
        if !cur_buf.is_empty() && is_hl != cur_hl {
            spans.push(Span::styled(
                std::mem::take(&mut cur_buf),
                if cur_hl { hl_style } else { base_style },
            ));
        }
        cur_hl = is_hl;
        cur_buf.push(ch);
        used_w += cw;
    }

    if !cur_buf.is_empty() {
        spans.push(Span::styled(
            cur_buf,
            if cur_hl { hl_style } else { base_style },
        ));
    }

    if needs_ellipsis {
        spans.push(Span::styled("…", base_style));
        used_w += 1;
    }

    if used_w < max_w {
        spans.push(Span::raw(" ".repeat(max_w - used_w)));
    }

    spans
}

fn estimate_wrapped_lines(text: &str, width: usize) -> usize {
    if width == 0 {
        return 1;
    }
    let mut lines = 1usize;
    let mut cur_w = 0usize;
    for word in text.split_whitespace() {
        let ww = UnicodeWidthStr::width(word);
        if cur_w == 0 {
            if ww > width {
                lines += (ww - 1) / width;
                cur_w = ww % width;
                if cur_w == 0 {
                    cur_w = width;
                }
            } else {
                cur_w = ww;
            }
        } else if cur_w + 1 + ww <= width {
            cur_w += 1 + ww;
        } else {
            lines += 1;
            if ww > width {
                lines += (ww - 1) / width;
                cur_w = ww % width;
                if cur_w == 0 {
                    cur_w = width;
                }
            } else {
                cur_w = ww;
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui_image::picker::Picker;
    use tokio::sync::mpsc;

    use crate::app::{AppMessage, Modal, ResolutionPurpose, Screen};
    use crate::config::{AppConfig, CliOutcome};
    use crate::models::{DownloadStage, FormatOption, Video};
    use crate::youtube::{DownloadKind, build_http_client};

    fn make_test_app() -> App {
        let CliOutcome::Run(mut cfg) =
            AppConfig::from_args_no_default_config(["yfyt".to_string()]).unwrap()
        else {
            panic!("expected Run");
        };
        let unique = format!(
            "yfyt_ui_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        );
        let tmp_base = std::env::temp_dir().join(unique);
        cfg.history_file = tmp_base.with_extension("search_history");
        cfg.watch_history_file = tmp_base.with_extension("watch_history.json");
        cfg.cookie_pref_file = tmp_base.with_extension("cookie_browser");
        let (tx, _rx) = mpsc::unbounded_channel::<AppMessage>();
        App::new(*cfg, build_http_client(), Picker::halfblocks(), tx)
    }

    fn render_to_string(app: &mut App, w: u16, h: u16) -> String {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let _ = render(f, app);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..h {
            for x in 0..w {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn test_render_all_screens_modals_and_responsive_breakpoints() {
        let mut app = make_test_app();
        app.search_input = "rust".into();
        app.search_cursor = 4;

        // 1. Search screen (wide & compact) + live URL badge detection
        let s1 = render_to_string(&mut app, 120, 32);
        assert!(s1.contains("yfyt"));
        assert!(s1.contains("Search"));
        let _s1_small = render_to_string(&mut app, 72, 20);

        app.search_input =
            "https://www.youtube.com/playlist?list=PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN".into();
        app.search_cursor = app.search_input.chars().count();
        let s1_pl = render_to_string(&mut app, 120, 32);
        assert!(s1_pl.contains("Playlist URL"));
        assert!(s1_pl.contains("Open Playlist"));

        // 2. ConfirmClearHistory & ConfirmClearWatchHistory modals
        app.modal = Some(Modal::ConfirmClearHistory { count: 5 });
        let s_clr = render_to_string(&mut app, 120, 32);
        assert!(s_clr.contains("Clear Search History"));
        assert!(s_clr.contains("Delete all 5 saved history entries?"));
        app.modal = Some(Modal::ConfirmClearWatchHistory { count: 3 });
        let s_clr_wh = render_to_string(&mut app, 120, 32);
        assert!(s_clr_wh.contains("Clear Watch History"));
        assert!(s_clr_wh.contains("Delete all 3 watch history entries"));
        app.modal = None;

        // 3. Browse screen with Unicode / Emoji / CJK + Watch History badge + fuzzy filter
        app.screen = Screen::Browse;
        app.browse_source = BrowseSource::Search("rust programming".into());
        app.active_query = "rust programming".into();
        app.videos = vec![
            Video {
                id: "5C_HPTJg5ek".into(),
                title: "Learn Rust Programming 🦀 日本語テスト Complete Course".into(),
                channel: "Fireship".into(),
                duration: "2:29".into(),
                is_live: false,
                view_count: Some(2_727_698),
                views_display: "2.7M".into(),
                age_display: "5 years ago".into(),
                upload_ts: Some(1_600_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=5C_HPTJg5ek".into(),
                relevance_rank: 0,
            },
            Video {
                id: "BpPEoZW5IiY".into(),
                title: "Live Coding Rust TUI".into(),
                channel: "Live Channel".into(),
                duration: "LIVE".into(),
                is_live: true,
                view_count: Some(1_234),
                views_display: "1.2K".into(),
                age_display: "Live now".into(),
                upload_ts: None,
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=BpPEoZW5IiY".into(),
                relevance_rank: 1,
            },
        ];
        app.watch_history
            .record_playback(&app.videos[0], Some(90.0), Some(149.0), false);
        app.filter_input = "rust".into();
        app.rebuild_filtered(None);

        // Wide split-pane (>= 100 cols)
        let s2 = render_to_string(&mut app, 120, 32);
        assert!(s2.contains("Fireship"));
        assert!(s2.contains("2.7M views"));
        assert!(s2.contains("2:29"));
        assert!(s2.contains("Resume 1:30"));

        // Standard 80-col Kitty split-pane (72..99 cols — STILL shows preview pane!)
        let s2_std = render_to_string(&mut app, 80, 24);
        assert!(s2_std.contains("rust programming"));
        assert!(s2_std.contains("2.7M views"));
        assert!(s2_std.contains('│'));

        // Very narrow (< 72 cols) compact single-column + bottom preview strip
        let s2_narrow = render_to_string(&mut app, 64, 22);
        assert!(s2_narrow.contains("2.7M views"));

        // Ultra-compact (< 16 rows)
        let _s2_tiny = render_to_string(&mut app, 64, 12);

        // 4. Resolution picker modal with Resume row
        let vid = app.videos[0].clone();
        app.modal = Some(Modal::Resolution {
            video: vid.clone(),
            purpose: ResolutionPurpose::Play,
            loading: false,
            loading_msg: String::new(),
            used_cookies: None,
            resume_secs: Some(90.0),
            resume_enabled: true,
            from_url_timestamp: false,
            options: vec![FormatOption::best_auto(), FormatOption::for_height(1080)],
            selected: 1,
            task: None,
        });
        let s3 = render_to_string(&mut app, 120, 32);
        assert!(s3.contains("Resolution ❯"));
        assert!(s3.contains("1080p  · Full HD"));
        assert!(s3.contains("Resumes at 1:30"));
        assert!(s3.contains("[0] From 0:00"));

        // 5. Download progress modal with braille bar
        app.modal = Some(Modal::Download {
            download_id: 1,
            video: vid.clone(),
            kind: DownloadKind::Video {
                format: "best".into(),
                label: "1080p  · Full HD".into(),
            },
            used_cookies: None,
            stage: DownloadStage::Downloading {
                percent: 62.5,
                speed: "12.4MiB/s".into(),
                eta: "00:08".into(),
            },
            cancelling: false,
            finished_msg: None,
            last_error: None,
            cancel_tx: None,
            task: None,
        });
        let s4 = render_to_string(&mut app, 120, 32);
        assert!(s4.contains("62.5%"));
        assert!(s4.contains("12.4MiB/s"));
        assert!(s4.contains('⣿'));

        // 6. Cookie consent modal (age-restricted video)
        app.modal = Some(Modal::CookieConsent {
            action: crate::app::PendingCookieAction::Resolution {
                video: vid,
                purpose: ResolutionPurpose::Play,
            },
            reason: "This video is age-restricted and requires an age-verified YouTube account."
                .into(),
            error_note: None,
            browsers: vec![
                crate::cookies::DetectedBrowser {
                    label: "Firefox".into(),
                    spec: "firefox".into(),
                    note: "recommended",
                },
                crate::cookies::DetectedBrowser {
                    label: "Brave".into(),
                    spec: "brave".into(),
                    note: "may use keyring",
                },
            ],
            selected: 0,
            has_saved_pref: false,
        });
        let s5 = render_to_string(&mut app, 100, 28);
        assert!(s5.contains("Age-Restricted"));
        assert!(s5.contains("Firefox"));
        assert!(s5.contains("Remember"));

        // 7. Quick Help overlay (wide 2-column & compact 1-column scrollable)
        app.modal = Some(Modal::Help { scroll: 0 });
        let s6_wide = render_to_string(&mut app, 120, 32);
        assert!(s6_wide.contains("Quick Help & Shortcuts"));
        assert!(s6_wide.contains("Browse & Playback"));
        assert!(s6_wide.contains("Watch History & Resume"));
        assert!(s6_wide.contains("Search & Direct URLs"));
        assert_eq!(app.help_max_scroll, 0);

        let s6_compact = render_to_string(&mut app, 80, 20);
        assert!(s6_compact.contains("Quick Help & Shortcuts"));
        assert!(s6_compact.contains("Scroll"));
        assert!(app.help_max_scroll > 0);
        let _ = std::fs::remove_file(&app.config.watch_history_file);

        // 8. Horizontal scroll window keeps long inputs & Unicode cursors visible
        let (vis, col) = visible_input_window("abcdefghijklmnopqrstuvwxyz", 26, 10);
        assert_eq!(vis, "qrstuvwxyz");
        assert_eq!(col, 10);
        let (vis2, col2) = visible_input_window("🦀rust🦀", 3, 5);
        assert_eq!(col2, 4); // 🦀(2) + r(1) + u(1)
        assert!(UnicodeWidthStr::width(vis2.as_str()) <= 5);
    }
}
