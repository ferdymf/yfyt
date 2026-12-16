use super::*;

pub(super) fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

/// Compute terminal display width for a single extended grapheme cluster, matching
/// `ratatui-core`'s `CellWidth` (including halfwidth katakana dakuten `U+FF9E`/`U+FF9F`).
pub(super) fn grapheme_width(g: &str) -> usize {
    let base = UnicodeWidthStr::width(g);
    let dakuten = g
        .chars()
        .filter(|&c| matches!(c, '\u{FF9E}' | '\u{FF9F}'))
        .count();
    base.saturating_add(dakuten)
}

#[inline]
pub(super) fn is_printable_ascii(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, 0x20..=0x7E))
}

/// Compute terminal display width of a full string as the sum of its grapheme widths.
pub fn display_width(s: &str) -> usize {
    if is_printable_ascii(s) {
        return s.len();
    }
    UnicodeSegmentation::graphemes(s, true)
        .map(grapheme_width)
        .sum()
}

/// Horizontally scroll a single-line text input so `cursor_char` (scalar char offset) stays
/// visible within `max_w` terminal display columns without ever splitting a grapheme cluster.
/// Returns `(visible_slice, cursor_column_offset)`.
pub(super) fn visible_input_window(
    input: &str,
    cursor_char: usize,
    max_w: usize,
) -> (String, usize) {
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

pub(super) fn truncate_width(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    if is_printable_ascii(s) {
        if s.len() <= max_w {
            return s.to_string();
        }
        if max_w == 1 {
            return "…".to_string();
        }
        let mut out = String::with_capacity(max_w + 2);
        out.push_str(&s[..max_w - 1]);
        out.push('…');
        return out;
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

pub(super) fn render_highlighted_padded_title(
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

pub(super) fn estimate_wrapped_lines(text: &str, width: usize) -> usize {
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

const SHIMMER_LEAD_IN: f64 = 6.0;
const SHIMMER_TRAIL_PAUSE: f64 = 16.0;
const SHIMMER_COLS_PER_TICK: f64 = 0.55;

/// Compute the current shimmer highlight center in terminal display columns for `text_cols`.
/// Sweeps slowly from `-SHIMMER_LEAD_IN` across the text with a calm breath before repeating.
fn shimmer_head(text_cols: usize, tick: usize) -> f64 {
    let cycle = (text_cols.max(1) as f64) + SHIMMER_LEAD_IN + SHIMMER_TRAIL_PAUSE;
    ((tick as f64) * SHIMMER_COLS_PER_TICK) % cycle - SHIMMER_LEAD_IN
}

/// Render theme-safe, transparent monochrome shimmer spans over `text` without ever splitting
/// Unicode grapheme clusters, coalescing adjacent graphemes that share the same style.
/// Uses pure luminance transitions (`DarkGray -> Gray -> White`) without `BOLD` to prevent
/// font-weight jitter across terminal emulators.
pub(super) fn render_shimmer_spans(text: &str, tick: usize, subtle: bool) -> Vec<Span<'static>> {
    if text.is_empty() {
        return Vec::new();
    }

    let total_cols = display_width(text).max(1);
    let head = shimmer_head(total_cols, tick);
    let (hi_radius, mid_radius) = if subtle { (1.4, 3.4) } else { (1.8, 4.2) };

    let mut spans: Vec<Span<'static>> = Vec::with_capacity(5);
    let mut cur_buf = String::new();
    let mut cur_style: Option<Style> = None;
    let mut col = 0usize;

    for g in UnicodeSegmentation::graphemes(text, true) {
        let gw = grapheme_width(g);
        let center = (col as f64) + (gw as f64) * 0.5;
        let d = (center - head).abs();
        let style = if d <= hi_radius {
            Style::default().fg(Color::White)
        } else if d <= mid_radius {
            Style::default().fg(Color::Gray)
        } else {
            Style::default().fg(Color::DarkGray)
        };

        if cur_style == Some(style) {
            cur_buf.push_str(g);
        } else {
            if let Some(prev) = cur_style.replace(style) {
                spans.push(Span::styled(std::mem::take(&mut cur_buf), prev));
            }
            cur_buf.push_str(g);
        }
        col += gw;
    }

    if let Some(prev) = cur_style
        && !cur_buf.is_empty()
    {
        spans.push(Span::styled(cur_buf, prev));
    }

    spans
}
