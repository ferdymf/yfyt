mod bars;
mod browse;
mod modals;
mod search;
#[cfg(test)]
mod tests;
mod text;

pub use text::display_width;

use bars::*;
use browse::*;
use modals::*;
use search::*;
use text::*;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui_image::{Resize, StatefulImage};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::{
    App, BrowseSource, DownloadJob, Modal, ResolutionPurpose, Screen, ToastKind, VideoAction,
    clamp_modal_scroll,
};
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
    pub actions_modal_area: Rect,
    pub actions_list_area: Rect,
    pub actions_scroll_offset: usize,
    pub modal_area: Rect,
    pub modal_list_area: Rect,
    pub modal_resume_area: Rect,
    pub modal_scroll_offset: usize,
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
        render_modal(frame, app, area, &mut areas);
    }

    areas
}

pub(super) fn render_hairline(frame: &mut Frame, area: Rect) {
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
