use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui_image::{Resize, StatefulImage};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::{App, BrowseSource, DownloadJob, Modal, ResolutionPurpose, Screen, ToastKind};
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
    pub download_pill_area: Rect,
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

    areas.download_pill_area = render_top_bar(frame, app, shell[0]);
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

fn build_download_pill_spans(app: &App, compact: bool) -> Vec<Span<'static>> {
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
                    DownloadStage::Starting => 0.0,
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

fn render_top_bar(frame: &mut Frame, app: &App, area: Rect) -> Rect {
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
            let spin_w = if app.is_loading_more { 3 } else { 0 };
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

            if app.is_loading_more {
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

fn render_video_list(frame: &mut Frame, app: &App, area: Rect) {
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

    // Check across the entire filtered list (not just the visible viewport) so the title
    // column never shifts left/right while scrolling past watched items.
    let has_watch_badges = app.filtered.iter().any(|entry| {
        let vid = &app.videos[entry.video_idx].id;
        matches!(
            app.watch_history.status(vid),
            Some(WatchStatus::InProgress { .. } | WatchStatus::Completed { .. })
        )
    });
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

    let max_ch = app
        .filtered
        .iter()
        .map(|e| display_width(app.videos[e.video_idx].channel.as_str()))
        .max()
        .unwrap_or(0);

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
            let popup_w = area.width.saturating_sub(4).clamp(36, 58).min(area.width);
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
                let opt_max_w = chunks[3].width.saturating_sub(2) as usize;
                let scroll_start = selected.saturating_sub(max_vis - 1);
                let mut lines = Vec::with_capacity(options.len().min(max_vis));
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
                    Line::from(vec![
                        Span::styled("[Enter]", Style::default().fg(Color::DarkGray)),
                        Span::styled(" Ok  ", Style::default().fg(Color::Gray)),
                        Span::styled("[↑/↓]", Style::default().fg(Color::DarkGray)),
                        Span::styled(" Move  ", Style::default().fg(Color::Gray)),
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
            }
        }
        Modal::Download { selected } => {
            render_downloads_modal(frame, app, *selected, area);
        }
        Modal::CookieConsent {
            reason,
            error_note,
            browsers,
            selected,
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
                let row_max_w = chunks[3].width.saturating_sub(2) as usize;
                let scroll_start = selected.saturating_sub(max_vis - 1);
                let mut lines = Vec::with_capacity(browsers.len().min(max_vis));
                for (i, browser) in browsers.iter().enumerate().skip(scroll_start).take(max_vis) {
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
        Modal::ConfirmQuitDownloads { active_count } => {
            render_confirm_quit_downloads_modal(frame, *active_count, area);
        }
        Modal::Help { .. } => unreachable!("handled before borrow"),
    }
}

fn render_downloads_modal(frame: &mut Frame, app: &App, selected: usize, area: Rect) {
    if app.downloads.is_empty() {
        return;
    }
    if app.downloads.len() == 1 {
        render_single_download_modal(frame, app, &app.downloads[0], area);
    } else {
        render_multi_downloads_modal(frame, app, selected, area);
    }
}

fn render_single_download_modal(frame: &mut Frame, app: &App, job: &DownloadJob, area: Rect) {
    let popup_w = area.width.saturating_sub(4).clamp(44, 74).min(area.width);
    let has_err_detail = job
        .finished_msg
        .as_ref()
        .is_some_and(|(k, _)| matches!(k, ToastKind::Err))
        && job.last_error.is_some();
    let base_h: u16 = if has_err_detail { 11 } else { 10 };
    let popup_h = base_h.min(area.height.saturating_sub(2)).min(area.height);
    let rect = centered_rect(popup_w, popup_h, area);

    frame.render_widget(Clear, rect);

    let title_text = match (&job.kind, &job.used_cookies) {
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
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("[Enter / Esc]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Close   ", Style::default().fg(Color::Gray)),
                Span::styled("[X]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Clear", Style::default().fg(Color::Gray)),
            ])),
            chunks[6],
        );
    } else if job.cancelling {
        let cancel_line = Line::from(vec![
            Span::styled(
                format!("{}  ", app.spinner_char()),
                Style::default().fg(Color::Yellow),
            ),
            Span::styled(
                truncate_width(
                    "Cancelling & cleaning partial files...",
                    chunks[4].width.saturating_sub(3) as usize,
                ),
                Style::default().fg(Color::White),
            ),
        ]);
        frame.render_widget(Paragraph::new(cancel_line), chunks[4]);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("[Esc / B]", Style::default().fg(Color::DarkGray)),
                Span::styled(" Hide", Style::default().fg(Color::Gray)),
            ])),
            chunks[6],
        );
    } else {
        let progress_line = render_job_progress_line(app, &job.stage, chunks[4].width as usize);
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

fn render_job_progress_line(app: &App, stage: &DownloadStage, avail: usize) -> Line<'static> {
    match stage {
        DownloadStage::Starting => Line::from(vec![
            Span::styled(
                format!("{}  ", app.spinner_char()),
                Style::default().fg(Color::DarkGray),
            ),
            Span::styled(
                truncate_width("Starting download...", avail.saturating_sub(3)),
                Style::default().fg(Color::White),
            ),
        ]),
        DownloadStage::Downloading {
            percent,
            speed,
            eta,
        } => {
            let pct_str = format!("  {:5.1}%", percent);
            let tail_full = format!("  ·  {speed}  ·  ETA {eta}");
            let tail_compact = format!("  ·  {speed} {eta}");
            let (tail, bar_w) = if avail >= 3 + 12 + pct_str.len() + tail_full.len() {
                let bw = avail
                    .saturating_sub(3 + pct_str.len() + tail_full.len())
                    .clamp(12, 24);
                (tail_full, bw)
            } else if avail >= 3 + 8 + pct_str.len() + tail_compact.len() {
                let bw = avail
                    .saturating_sub(3 + pct_str.len() + tail_compact.len())
                    .clamp(8, 16);
                (tail_compact, bw)
            } else {
                let bw = avail.saturating_sub(3 + pct_str.len()).clamp(6, 16);
                (String::new(), bw)
            };
            let (filled, empty) = render_braille_bar(*percent, bar_w);
            let mut spans = vec![
                Span::styled(
                    "↓  ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(filled, Style::default().fg(Color::White)),
                Span::styled(empty, Style::default().fg(Color::DarkGray)),
                Span::styled(
                    pct_str,
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if !tail.is_empty() {
                spans.push(Span::styled(tail, Style::default().fg(Color::Gray)));
            }
            Line::from(spans)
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
                truncate_width("Processing & merging media...", avail.saturating_sub(6)),
                Style::default().fg(Color::White),
            ),
        ]),
    }
}

fn render_multi_downloads_modal(frame: &mut Frame, app: &App, selected: usize, area: Rect) {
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
    let scroll_start = sel.saturating_sub(vis_jobs - 1);
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(vis_jobs * 2);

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
            let prog = render_job_progress_line(app, &job.stage, detail_budget);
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
    let x_lbl = if sel_active { "Cancel" } else { "Remove" };
    let esc_lbl = if active_count > 0 {
        "Background"
    } else {
        "Close"
    };
    let narrow = chunks[4].width < 64;
    let footer = if narrow {
        let mut h = vec![
            Span::styled("[Esc/B]", Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" {esc_lbl}  "), Style::default().fg(Color::White)),
            Span::styled("[X]", Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" {x_lbl}"), Style::default().fg(Color::Gray)),
        ];
        if done_count > 0 {
            h.push(Span::styled("  [C]", Style::default().fg(Color::DarkGray)));
            h.push(Span::styled(" Clear", Style::default().fg(Color::Gray)));
        }
        Line::from(h)
    } else {
        let mut h = vec![
            Span::styled("[Esc / B]", Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" {esc_lbl}   "), Style::default().fg(Color::White)),
            Span::styled("[X]", Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" {x_lbl}   "), Style::default().fg(Color::Gray)),
        ];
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
}

fn render_confirm_quit_downloads_modal(frame: &mut Frame, active_count: usize, area: Rect) {
    let popup_w = area.width.saturating_sub(4).clamp(44, 62).min(area.width);
    let popup_h = 7u16.min(area.height.saturating_sub(2)).min(area.height);
    let rect = centered_rect(popup_w, popup_h, area);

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

fn render_confirm_clear_modal(frame: &mut Frame, area: Rect, title: &str, prompt: &str) {
    let popup_w = area.width.saturating_sub(4).clamp(36, 58).min(area.width);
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
            Span::styled("[Y]", Style::default().fg(Color::DarkGray)),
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
        ("Ctrl+T", "Open Downloads / Progress"),
        ("Ctrl+Y", "Copy video URL to clipboard"),
        ("Ctrl+O", "Cycle sort order"),
        ("Ctrl+H", "Open Watch History"),
        ("Ctrl+S", "New search / paste URL"),
        ("Ctrl+L", "Load more results / playlist"),
        ("Esc", "Clear filter / back to search"),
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
        ("0 / R", "Toggle Resume / 0:00 in picker"),
        ("Ctrl+X", "Remove item (in Watch History)"),
        ("Ctrl+K", "Clear all (in Watch History)"),
    ];

    let modal_rows: &[(&str, &str)] = &[
        ("↑/↓  j/k", "Move selection / scroll"),
        ("Enter", "Confirm / skip to Best (auto)"),
        ("Esc / B", "Hide download to background"),
        ("X / C", "Cancel / clear finished downloads"),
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

/// Compute terminal display width for a single extended grapheme cluster, matching
/// `ratatui-core`'s `CellWidth` (including halfwidth katakana dakuten `U+FF9E`/`U+FF9F`).
fn grapheme_width(g: &str) -> usize {
    let base = UnicodeWidthStr::width(g);
    let dakuten = g
        .chars()
        .filter(|&c| matches!(c, '\u{FF9E}' | '\u{FF9F}'))
        .count();
    base.saturating_add(dakuten)
}

/// Compute terminal display width of a full string as the sum of its grapheme widths.
fn display_width(s: &str) -> usize {
    UnicodeSegmentation::graphemes(s, true)
        .map(grapheme_width)
        .sum()
}

/// Horizontally scroll a single-line text input so `cursor_char` (scalar char offset) stays
/// visible within `max_w` terminal display columns without ever splitting a grapheme cluster.
/// Returns `(visible_slice, cursor_column_offset)`.
fn visible_input_window(input: &str, cursor_char: usize, max_w: usize) -> (String, usize) {
    if max_w == 0 {
        return (String::new(), 0);
    }

    // Group input into extended grapheme clusters with (text, display_width, char_start, char_end)
    let mut clusters: Vec<(&str, usize, usize, usize)> = Vec::new();
    let mut char_pos = 0usize;
    for g in UnicodeSegmentation::graphemes(input, true) {
        let len = g.chars().count();
        let w = grapheme_width(g);
        clusters.push((g, w, char_pos, char_pos + len));
        char_pos += len;
    }

    let cur_char = cursor_char.min(char_pos);
    // Map scalar char cursor to the first grapheme cluster boundary at or after `cur_char`
    let cur_cluster = clusters
        .iter()
        .position(|&(_, _, start, _)| start >= cur_char)
        .unwrap_or(clusters.len());

    let total_w: usize = clusters.iter().map(|&(_, w, _, _)| w).sum();
    if total_w <= max_w {
        let cur_w: usize = clusters[..cur_cluster].iter().map(|&(_, w, _, _)| w).sum();
        return (input.to_string(), cur_w);
    }

    // Keep cursor within [0, max_w], scrolling left edge rightwards by whole grapheme clusters
    let mut start = 0usize;
    let mut cur_w: usize = clusters[..cur_cluster].iter().map(|&(_, w, _, _)| w).sum();
    while cur_w > max_w && start < cur_cluster {
        cur_w = cur_w.saturating_sub(clusters[start].1);
        start += 1;
    }
    // Never start the visible slice on a zero-width grapheme
    while start < cur_cluster && clusters[start].1 == 0 {
        start += 1;
    }

    let mut out = String::new();
    let mut used = 0usize;
    for &(g, w, _, _) in &clusters[start..] {
        if used + w > max_w {
            break;
        }
        out.push_str(g);
        used += w;
    }
    (out, cur_w.min(max_w))
}

fn truncate_width(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    if display_width(s) <= max_w {
        return s.to_string();
    }
    if max_w == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    let target = max_w.saturating_sub(1);
    for g in UnicodeSegmentation::graphemes(s, true) {
        let gw = grapheme_width(g);
        if gw == 0 && out.is_empty() {
            continue;
        }
        if w + gw > target {
            break;
        }
        out.push_str(g);
        w += gw;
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
    if max_w == 0 {
        return Vec::new();
    }
    if match_indices.is_empty() {
        let clipped = truncate_width(title, max_w);
        let used_w = display_width(clipped.as_str());
        let mut spans = vec![Span::styled(clipped, base_style)];
        if used_w < max_w {
            spans.push(Span::raw(" ".repeat(max_w - used_w)));
        }
        return spans;
    }

    let total_w = display_width(title);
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
    let mut char_idx = 0usize;

    for g in UnicodeSegmentation::graphemes(title, true) {
        let g_chars = g.chars().count();
        let g_end = char_idx + g_chars;
        let gw = grapheme_width(g);
        if gw == 0 && cur_buf.is_empty() && spans.is_empty() {
            char_idx = g_end;
            continue;
        }
        if used_w + gw > limit {
            break;
        }
        while match_pos < match_indices.len() && (match_indices[match_pos] as usize) < char_idx {
            match_pos += 1;
        }
        let is_hl = match_pos < match_indices.len() && (match_indices[match_pos] as usize) < g_end;
        if !cur_buf.is_empty() && is_hl != cur_hl {
            spans.push(Span::styled(
                std::mem::take(&mut cur_buf),
                if cur_hl { hl_style } else { base_style },
            ));
        }
        cur_hl = is_hl;
        cur_buf.push_str(g);
        used_w += gw;
        char_idx = g_end;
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
        let ww = display_width(word);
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
            req_id: 1,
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

        // 5. Download progress modal with braille bar + top-bar Progress Pill
        app.downloads.push(DownloadJob {
            id: 1,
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
        app.modal = Some(Modal::Download { selected: 0 });
        let s4 = render_to_string(&mut app, 120, 32);
        assert!(s4.contains("62.5%"));
        assert!(s4.contains("12.4MiB/s"));
        assert!(s4.contains('⣿'));
        assert!(s4.contains("Background"));
        assert!(s4.contains("↓ 63%"));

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
        // Never start visible slice on an orphaned zero-width combining accent
        let (vis3, _) = visible_input_window("e\u{0301}abcdefghij", 12, 8);
        assert!(
            !vis3.starts_with('\u{0301}'),
            "visible slice must not start with orphaned combining mark"
        );

        // 9. Responsive footer keeps Help & Esc visible even on 80-col terminals,
        // swaps [?] -> [F1] when filter is non-empty, and hides [Ctrl+L] More without continuation
        app.modal = None;
        app.screen = Screen::Browse;
        app.continuation = None;
        app.filter_input.clear();
        let browse_80 = render_to_string(&mut app, 80, 24);
        assert!(browse_80.contains("[?] Help"));
        assert!(browse_80.contains("[Esc] Search"));
        assert!(!browse_80.contains("[Ctrl+L] More"));

        app.filter_input = "rust".into();
        let browse_80_filtered = render_to_string(&mut app, 80, 24);
        assert!(browse_80_filtered.contains("[F1] Help"));
        assert!(browse_80_filtered.contains("[Esc] Clear"));

        // 10. Plain icon mode renders clean ASCII/Unicode metadata with zero Nerd Font PUA glyphs
        app.filter_input.clear();
        app.config.nerd_icons = false;
        let browse_plain = render_to_string(&mut app, 120, 32);
        assert!(!browse_plain.contains('󰀓'));
        assert!(!browse_plain.contains('󰔛'));
        assert!(!browse_plain.contains('󰈈'));
        assert!(!browse_plain.contains('󰃰'));
        assert!(browse_plain.contains("@  Fireship"));

        // 11. Compact 1-column Help modal includes Direct URLs info & tiny terminal never panics
        app.modal = Some(Modal::Help { scroll: 99 });
        let help_1col_bottom = render_to_string(&mut app, 72, 20);
        assert!(help_1col_bottom.contains("Direct URLs:"));
        let _tiny = render_to_string(&mut app, 24, 8);
    }

    #[test]
    fn test_render_background_download_pill_and_multi_modal() {
        let mut app = make_test_app();
        let v1 = Video {
            id: "11111111111".into(),
            title: "Rust Async Deep Dive".into(),
            channel: "Fireship".into(),
            duration: "12:00".into(),
            is_live: false,
            view_count: Some(50_000),
            views_display: "50.0K".into(),
            age_display: "2 days ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=11111111111".into(),
            relevance_rank: 0,
        };
        let v2 = Video {
            id: "22222222222".into(),
            title: "Lofi Beats Study Mix".into(),
            channel: "ChilledCow".into(),
            duration: "45:00".into(),
            is_live: false,
            view_count: Some(100_000),
            views_display: "100.0K".into(),
            age_display: "1 week ago".into(),
            upload_ts: Some(1_701_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=22222222222".into(),
            relevance_rank: 1,
        };
        app.screen = Screen::Browse;
        app.browse_source = BrowseSource::Search("rust programming".into());
        app.videos = vec![v1.clone(), v2.clone()];
        app.rebuild_filtered(None);

        // Active background download renders clickable Progress Pill on both 80 & 120 cols
        app.downloads.push(DownloadJob {
            id: 2,
            video: v2.clone(),
            kind: DownloadKind::AudioMp3,
            used_cookies: None,
            stage: DownloadStage::Downloading {
                percent: 64.0,
                speed: "5.2MiB/s".into(),
                eta: "00:09".into(),
            },
            cancelling: false,
            finished_msg: None,
            last_error: None,
            cancel_tx: None,
            task: None,
        });

        let mut areas_80 = RenderAreas::default();
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                areas_80 = render(f, &mut app);
            })
            .unwrap();
        assert!(
            areas_80.download_pill_area.width > 0,
            "Progress Pill must remain visible and clickable at 80 cols"
        );
        let s_80 = render_to_string(&mut app, 80, 24);
        assert!(s_80.contains("↓ 64%"));

        let s_120 = render_to_string(&mut app, 120, 32);
        assert!(s_120.contains("↓ 64%"));
        assert!(s_120.contains("5.2MiB/s"));
        assert!(s_120.contains("[Ctrl+T]"));

        // Second download -> multi-job pill & multi-downloads modal
        app.downloads.push(DownloadJob {
            id: 1,
            video: v1,
            kind: DownloadKind::Video {
                format: "best".into(),
                label: "1080p  · Full HD".into(),
            },
            used_cookies: None,
            stage: DownloadStage::PostProcessing,
            cancelling: false,
            finished_msg: Some((
                ToastKind::Ok,
                "Saved: Rust Async.mkv → ~/Videos/yfyt".into(),
            )),
            last_error: None,
            cancel_tx: None,
            task: None,
        });
        app.modal = Some(Modal::Download { selected: 0 });
        let s_multi = render_to_string(&mut app, 100, 28);
        assert!(s_multi.contains("Downloads · 1 active · 1 done"));
        assert!(s_multi.contains("Lofi Beats Study Mix"));
        assert!(s_multi.contains("Rust Async Deep Dive"));
        assert!(s_multi.contains("Clear done"));

        // ConfirmQuitDownloads modal renders cleanly
        app.modal = Some(Modal::ConfirmQuitDownloads { active_count: 1 });
        let s_quit = render_to_string(&mut app, 90, 24);
        assert!(s_quit.contains("Active Downloads"));
        assert!(s_quit.contains("1 active download will be cancelled"));
        assert!(s_quit.contains("Quit & cancel"));

        // Unseen finished pill when no active downloads remain
        app.modal = None;
        app.downloads.remove(0);
        app.downloads_unseen_done = true;
        let s_done = render_to_string(&mut app, 120, 32);
        assert!(s_done.contains("↓ 1 done"));

        let _ = std::fs::remove_file(&app.config.watch_history_file);
    }

    #[test]
    fn test_grapheme_widths_non_overflow_and_search_empty_enter_hint() {
        // 1. Grapheme-safe truncation & highlighted padding never split VS16, ZWJ, flags, or accents
        let vs16_title = "🔥 TOP 10 LAGU ❤️ TERBARU 2026‼️ 👨‍💻 🇮🇩";
        for max_w in 1..=45 {
            let clipped = truncate_width(vs16_title, max_w);
            assert!(
                display_width(&clipped) <= max_w,
                "truncate_width({max_w}) overflowed: {:?} (w={})",
                clipped,
                display_width(&clipped)
            );
            // Must never leave a dangling ZWJ or orphan Regional Indicator half-flag before '…'
            assert!(
                !clipped.contains("\u{200D}…"),
                "dangling ZWJ before ellipsis at max_w={max_w}: {clipped:?}"
            );
            assert!(
                !clipped.ends_with("🇮…"),
                "split flag emoji at max_w={max_w}: {clipped:?}"
            );

            let spans = render_highlighted_padded_title(
                vs16_title,
                max_w,
                &[0, 3, 4, 15, 16, 20],
                Style::default(),
                Style::default().add_modifier(Modifier::UNDERLINED),
            );
            let total_span_w: usize = spans
                .iter()
                .map(|s| display_width(s.content.as_ref()))
                .sum();
            assert_eq!(
                total_span_w, max_w,
                "highlighted padded title width must equal max_w={max_w}, got {total_span_w} ({spans:?})"
            );
        }

        // 2. visible_input_window computes grapheme-accurate cursor column for VS16 & ZWJ inputs
        let (vis_vs16, col_vs16) = visible_input_window("❤️ab", 2, 10);
        assert_eq!(vis_vs16, "❤️ab");
        assert_eq!(col_vs16, 2, "cursor right after '❤️' must be at col 2");
        let (vis_zwj, col_zwj) = visible_input_window("👨‍💻ok", 3, 10);
        assert_eq!(vis_zwj, "👨‍💻ok");
        assert_eq!(col_zwj, 2, "cursor right after '👨‍💻' must be at col 2");

        // 3. Browse split-pane divider '│' stays 100% intact across widths with VS16/ZWJ/CJK titles,
        // and switching Search -> Browse -> Video 0 -> Video 1 -> Search leaves ZERO stray letters.
        let mut app = make_test_app();
        app.videos = vec![
            Video {
                id: "aaaaaaaaaaa".into(),
                title: "🔥 LIVE ❤️ SPECIAL ‼️ EXTRA LONG THREE LINE PREVIEW TITLE WITH EMOJI 👨‍💻 🇮🇩 AND JAPANESE 日本語テスト 2026".into(),
                channel: "SuperLongChannelNameWithEmoji ❤️ ‼️ 2026".into(),
                duration: "10:59:12".into(),
                is_live: false,
                view_count: Some(9_876_543),
                views_display: "9.9M".into(),
                age_display: "Streamed 11 months ago".into(),
                upload_ts: Some(1_710_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=aaaaaaaaaaa".into(),
                relevance_rank: 0,
            },
            Video {
                id: "bbbbbbbbbbb".into(),
                title: "Short".into(),
                channel: "Ch".into(),
                duration: "1:05".into(),
                is_live: false,
                view_count: Some(10),
                views_display: "10".into(),
                age_display: "Today".into(),
                upload_ts: Some(1_700_000_000),
                thumb_url: None,
                url: "https://www.youtube.com/watch?v=bbbbbbbbbbb".into(),
                relevance_rank: 1,
            },
        ];
        app.watch_history
            .record_playback(&app.videos[0], Some(600.0), Some(3600.0), false);
        app.browse_source = BrowseSource::Search("lofi ❤️".into());
        app.rebuild_filtered(None);

        // Empty Search with populated videos MUST advertise [Enter] Quit and [Esc] Back
        app.screen = Screen::Search;
        app.search_input.clear();
        let search_s = render_to_string(&mut app, 100, 28);
        assert!(search_s.contains("[Enter] Quit"));
        assert!(search_s.contains("[Esc] Back"));

        // Verify split-pane border integrity & clean frame switching on 72, 80, 100, 120 cols
        for (w, h) in [(72u16, 20u16), (80, 24), (100, 28), (120, 32)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();

            // Frame 1: Search
            app.screen = Screen::Search;
            terminal
                .draw(|f| {
                    let _ = render(f, &mut app);
                })
                .unwrap();

            // Frame 2: Browse Video 0 (long 3-line VS16/ZWJ/CJK title)
            app.screen = Screen::Browse;
            app.selected = 0;
            terminal
                .draw(|f| {
                    let _ = render(f, &mut app);
                })
                .unwrap();
            let buf0 = terminal.backend().buffer();
            let border_x = (2..h - 2)
                .filter_map(|y| (0..w).find(|&x| buf0[(x, y)].symbol() == "│"))
                .next()
                .expect("split-pane border must exist");
            for y in 2..h - 2 {
                assert_eq!(
                    buf0[(border_x, y)].symbol(),
                    "│",
                    "left list overflowed into border at {w}x{h} row {y}"
                );
            }

            // Frame 3: Browse Video 1 (short 1-line title) — preview pane must contain ZERO leftover text from Video 0!
            app.selected = 1;
            terminal
                .draw(|f| {
                    let _ = render(f, &mut app);
                })
                .unwrap();
            let buf1 = terminal.backend().buffer();
            let mut preview_text = String::new();
            for y in 2..h - 2 {
                for x in (border_x + 1)..w {
                    preview_text.push_str(buf1[(x, y)].symbol());
                }
                preview_text.push('\n');
            }
            assert!(preview_text.contains("Short"));
            assert!(
                !preview_text.contains("EXTRA LONG"),
                "stale preview title leaked on {w}x{h}: {preview_text}"
            );
            assert!(
                !preview_text.contains("Streamed 11"),
                "stale preview metadata leaked on {w}x{h}: {preview_text}"
            );
            assert!(
                !preview_text.contains("Resume 10:00"),
                "stale watch status leaked on {w}x{h}: {preview_text}"
            );
        }

        // Narrow & tiny terminals never panic across all screens
        for (w, h) in [(60u16, 18u16), (40, 14), (24, 8)] {
            app.screen = Screen::Browse;
            let _ = render_to_string(&mut app, w, h);
            app.screen = Screen::Search;
            let _ = render_to_string(&mut app, w, h);
        }

        let _ = std::fs::remove_file(&app.config.watch_history_file);
    }
}
