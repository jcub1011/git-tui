//! Rendering. `draw` lays out the panes, renders them, and records every clickable region in the
//! app's hit map for mouse handling.

pub mod detail;
pub mod diff;
pub mod graph;
pub mod hit;
pub mod modal;
pub mod refs;
pub mod repos;
pub mod status;
pub mod text;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use unicode_width::UnicodeWidthStr;

use crate::app::App;
use hit::{Hit, HitMap, Pane, Split};

// ---------------------------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------------------------

pub const ACCENT: Color = Color::Cyan;
pub const DIM: Color = Color::DarkGray;
pub const SEL_FOCUSED: Color = Color::Indexed(24);
pub const SEL_UNFOCUSED: Color = Color::Indexed(237);
pub const ADD_BG: Color = Color::Indexed(22);
pub const DEL_BG: Color = Color::Indexed(52);
pub const RANGE_BG: Color = Color::Indexed(238);

pub const LANE_COLORS: [Color; 8] = [
    Color::Cyan,
    Color::Green,
    Color::Yellow,
    Color::Magenta,
    Color::LightBlue,
    Color::LightRed,
    Color::LightGreen,
    Color::LightMagenta,
];

const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

/// The spinner glyph for animation frame `n` (`App::spinner`).
pub fn spin_frame(n: usize) -> &'static str {
    SPIN[n % SPIN.len()]
}

pub fn sel_style(focused: bool) -> Style {
    Style::default().bg(if focused { SEL_FOCUSED } else { SEL_UNFOCUSED })
}

pub fn pane_block(title: &str, focused: bool) -> Block<'static> {
    let color = if focused { ACCENT } else { DIM };
    Block::default()
        .borders(Borders::ALL)
        .border_type(if focused { BorderType::Thick } else { BorderType::Rounded })
        .border_style(Style::default().fg(color))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(if focused { ACCENT } else { Color::Gray }).add_modifier(Modifier::BOLD),
        ))
}

pub fn kind_color(kind: char) -> Color {
    match kind {
        'A' | '?' => Color::Green,
        'D' => Color::Red,
        'R' | 'C' => Color::Magenta,
        'U' => Color::LightRed,
        'T' => Color::Blue,
        _ => Color::Yellow,
    }
}

/// Truncate to a display width, adding an ellipsis.
pub fn fit(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// Truncate from the left (keeps the end of paths visible).
pub fn fit_left(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut w = 0;
    for c in chars.iter().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(*c).unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(*c);
        w += cw;
    }
    out.push('…');
    out.reverse();
    out.into_iter().collect()
}

/// Render a row of spans; spans paired with a Hit become clickable. Returns the end x.
pub fn draw_spans(
    f: &mut Frame,
    hits: &mut HitMap,
    x: u16,
    y: u16,
    max_x: u16,
    parts: &[(String, Style, Option<Hit>)],
) -> u16 {
    let mut cx = x;
    for (text, style, hit) in parts {
        let w = text.width() as u16;
        if cx >= max_x {
            break;
        }
        let w = w.min(max_x - cx);
        let r = Rect { x: cx, y, width: w, height: 1 };
        f.render_widget(Paragraph::new(Span::styled(fit(text, w as usize), *style)), r);
        if let Some(h) = hit {
            hits.add(r, *h);
        }
        cx += w;
    }
    cx
}

pub fn button_style(danger: bool) -> Style {
    if danger {
        Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White).bg(Color::Indexed(238))
    }
}

/// Render buttons right-aligned on a pane's top border, after a title of `title_w` columns.
/// Buttons that don't fit are dropped from the front of the list.
pub fn title_buttons(f: &mut Frame, hits: &mut HitMap, area: Rect, title_w: usize, buttons: &[(String, Hit, bool)]) {
    let avail = (area.width as usize).saturating_sub(title_w + 4);
    let mut start = 0;
    let width_of = |bs: &[(String, Hit, bool)]| bs.iter().map(|(l, _, _)| l.width() + 1).sum::<usize>();
    while start < buttons.len() && width_of(&buttons[start..]) > avail {
        start += 1;
    }
    let buttons = &buttons[start..];
    if buttons.is_empty() {
        return;
    }
    let total = width_of(buttons) as u16;
    let mut x = area.x + area.width - 1 - total;
    for (label, hit, danger) in buttons {
        let w = label.width() as u16;
        let r = Rect { x, y: area.y, width: w, height: 1 };
        f.render_widget(Paragraph::new(Span::styled(label.clone(), button_style(*danger))), r);
        hits.add(r, *hit);
        x += w + 1;
    }
}

// ---------------------------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------------------------

pub fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn rel_time(ts: i64) -> String {
    let d = (now_secs() - ts).max(0);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", d / 60),
        3600..86400 => format!("{}h ago", d / 3600),
        86400..2_592_000 => format!("{}d ago", d / 86400),
        _ => date(ts),
    }
}

/// `YYYY-MM-DD` (UTC).
pub fn date(ts: i64) -> String {
    let (y, m, d) = civil_from_days(ts.div_euclid(86400));
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn date_time(ts: i64) -> String {
    let secs = ts.rem_euclid(86400);
    format!("{} {:02}:{:02} UTC", date(ts), secs / 3600, (secs % 3600) / 60)
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------------------------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------------------------

pub fn draw(app: &mut App, f: &mut Frame) {
    app.hits.clear();
    let area = f.area();
    let [main, status_area] = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(area);
    app.areas.main = main;

    let diff_open = app.view.as_ref().is_some_and(|v| v.diff.is_some());
    let maximized = diff_open && app.view.as_ref().is_some_and(|v| v.diff_maximized);
    let (cols, diff_area) = if maximized {
        (None, Some(main))
    } else if diff_open {
        let pct = app.config.ui.diff_height_pct.clamp(15, 85);
        let diff_h = (main.height as u32 * pct as u32 / 100) as u16;
        let [top, bottom] = Layout::vertical([Constraint::Min(5), Constraint::Length(diff_h.max(5))]).areas(main);
        (Some(top), Some(bottom))
    } else {
        (Some(main), None)
    };

    if let Some(cols) = cols {
        app.areas.columns = cols;
        draw_columns(app, f, cols);
    }
    if let Some(d) = diff_area {
        app.areas.diff = d;
        if !maximized {
            // The diff pane's top border resizes it (title buttons drawn later take precedence).
            app.hits.add(Rect { x: d.x, y: d.y, width: d.width, height: 1 }, Hit::Splitter(Split::Diff));
        }
        diff::draw(app, f, d);
    }
    status::draw(app, f, status_area);
    modal::draw(app, f, area);
    draw_tooltip(app, f, area);
}

/// Wrap at spaces where possible; words longer than a line (paths, URLs) are split.
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ') {
        let sep = usize::from(!cur.is_empty());
        if cur.width() + sep + word.width() <= width {
            if sep == 1 {
                cur.push(' ');
            }
            cur.push_str(word);
            continue;
        }
        if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        for ch in word.chars() {
            if cur.width() + ch.to_string().width() > width {
                out.push(std::mem::take(&mut cur));
            }
            cur.push(ch);
        }
    }
    out.push(cur);
    out
}

/// Draw the hover tooltip, below and right of the pointer, flipped to stay on screen.
fn draw_tooltip(app: &mut App, f: &mut Frame, area: Rect) {
    let Some((mx, my, lines)) = app.active_tooltip() else { return };
    let max_w = (area.width as usize).saturating_sub(4).clamp(10, 72);
    // Wrap long lines (paths, commit messages) to the box width.
    let wrapped: Vec<String> = lines.iter().flat_map(|l| wrap_words(l, max_w)).collect();
    let mut wrapped = wrapped;
    wrapped.truncate(10);
    let w = wrapped.iter().map(|l| l.width()).max().unwrap_or(0) as u16 + 2;
    let h = wrapped.len() as u16 + 2;
    let right = area.x + area.width;
    let bottom = area.y + area.height;
    let x = if mx + 1 + w <= right { mx + 1 } else { right.saturating_sub(w) };
    let y = if my + 1 + h <= bottom { my + 1 } else { my.saturating_sub(h) };
    let r = Rect { x, y, width: w.min(area.width), height: h.min(area.height) };
    f.render_widget(ratatui::widgets::Clear, r);
    let block = ratatui::widgets::Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(DIM))
        .style(Style::default().bg(Color::Indexed(236)).fg(Color::White));
    let text: Vec<Line> = wrapped
        .into_iter()
        .enumerate()
        .map(|(i, l)| {
            let st =
                if i == 0 { Style::default().add_modifier(Modifier::BOLD) } else { Style::default().fg(Color::Gray) };
            Line::from(Span::styled(l, st))
        })
        .collect();
    f.render_widget(Paragraph::new(text).block(block), r);
}

fn draw_columns(app: &mut App, f: &mut Frame, area: Rect) {
    let ui = &app.config.ui;
    let has_view = app.view.is_some();
    let show_repos = ui.show_repos || !has_view;
    let show_refs = ui.show_refs && has_view;

    if !has_view {
        let repos_w = if show_repos { ui.repo_width.max(30).min(area.width) } else { 0 };
        let [r, rest] = Layout::horizontal([Constraint::Length(repos_w), Constraint::Min(0)]).areas(area);
        app.areas.repos = r;
        if show_repos {
            repos::draw(app, f, r);
        }
        draw_welcome(app, f, rest);
        return;
    }

    let mut constraints = Vec::new();
    if show_repos {
        constraints.push(Constraint::Length(ui.repo_width));
    }
    if show_refs {
        constraints.push(Constraint::Length(ui.refs_width));
    }
    constraints.push(Constraint::Min(20));
    constraints.push(Constraint::Length(ui.detail_width));
    let rects = Layout::default().direction(Direction::Horizontal).constraints(constraints).split(area);
    let mut i = 0;
    if show_repos {
        app.areas.repos = rects[i];
        repos::draw(app, f, rects[i]);
        let r = rects[i];
        app.hits.add(
            Rect { x: r.x + r.width - 1, y: r.y + 1, width: 1, height: r.height.saturating_sub(2) },
            Hit::Splitter(Split::Repos),
        );
        i += 1;
    }
    if show_refs {
        app.areas.refs = rects[i];
        refs::draw(app, f, rects[i]);
        let r = rects[i];
        app.hits.add(
            Rect { x: r.x + r.width - 1, y: r.y + 1, width: 1, height: r.height.saturating_sub(2) },
            Hit::Splitter(Split::Refs),
        );
        i += 1;
    }
    app.areas.graph = rects[i];
    graph::draw(app, f, rects[i]);
    app.areas.detail = rects[i + 1];
    detail::draw(app, f, rects[i + 1]);
    let r = rects[i + 1];
    app.hits
        .add(Rect { x: r.x, y: r.y + 1, width: 1, height: r.height.saturating_sub(2) }, Hit::Splitter(Split::Detail));
}

fn draw_welcome(app: &mut App, f: &mut Frame, area: Rect) {
    let block = pane_block("git-tui", false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hits.add(area, Hit::Pane(Pane::Graph));
    let key = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled("  No repository open", Style::default().add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(vec![
            Span::raw("  Select a repo on the left and press "),
            Span::styled("Enter", key),
            Span::raw(" (or double-click it)."),
        ]),
        Line::from(vec![Span::raw("  "), Span::styled("c", key), Span::raw("       clone a new repo from a URL")]),
        Line::from(vec![
            Span::raw("  "),
            Span::styled("C", key),
            Span::raw("       clone from a list of Azure DevOps repos"),
        ]),
        Line::from(vec![
            Span::raw("  "),
            Span::styled("a", key),
            Span::raw("       add an existing clone, or import a folder of clones"),
        ]),
        Line::from(vec![
            Span::raw("  "),
            Span::styled("Ctrl+O", key),
            Span::raw("  add an existing clone with the folder picker"),
        ]),
        Line::from(vec![Span::raw("  "), Span::styled("?", key), Span::raw("       all keys and mouse actions")]),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod wrap_tests {
    use super::wrap_words;

    #[test]
    fn wraps_at_spaces_and_splits_long_words() {
        assert_eq!(wrap_words("one two three", 7), vec!["one two", "three"]);
        assert_eq!(wrap_words("C:/a/very/long/path", 8), vec!["C:/a/ver", "y/long/p", "ath"]);
        assert_eq!(wrap_words("short", 20), vec!["short"]);
    }
}
