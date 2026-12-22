//! Rendering. `draw` lays out the panes, renders them, and records every clickable region in the
//! app's hit map for mouse handling.

pub mod detail;
pub mod diff;
pub mod graph;
pub mod hit;
pub mod modal;
pub mod refs;
pub mod repos;
pub mod scroll;
pub mod status;
pub mod text;
pub mod topbar;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::App;
use crate::config::UiConfig;
use hit::{Hit, HitMap, Pane, Split};

// ---------------------------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------------------------

// Brightness and weight say how much something matters; hue says what kind of thing it is.
// Every kind of git object keeps one color family wherever it appears (Branches pane, graph
// chips, status bar, repo badges), so it can be spotted by color alone.

pub const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

// Text ladder, most to least important.
/// Tier 1: the current repo, HEAD, commit subjects, the selected row. Use with BOLD.
pub const INK: Color = rgb(0xF2F5FA);
/// Tier 2: content — summaries, file names, branch names.
pub const BODY: Color = rgb(0xC5CEDE);
/// Tier 3: labels and quiet actions.
pub const MUTED: Color = rgb(0x8791A8);
/// Tier 4: counts, directories, column headers, empty sections.
pub const FAINT: Color = rgb(0x59627A);
/// Pane dividers.
pub const RULE: Color = rgb(0x2C3242);
/// Back-compat name for the faintest readable tier.
pub const DIM: Color = FAINT;

// Entities: a bright form for the one that matters (HEAD, the open repo), a dim form for the rest.
pub const LOCAL: Color = rgb(0xB4F07A);
pub const LOCAL_DIM: Color = rgb(0x86C77E);
pub const REMOTE: Color = rgb(0x6CB8F0);
pub const REMOTE_DIM: Color = rgb(0x4F7FA8);
pub const TAG: Color = rgb(0xF0C36A);
pub const TAG_DIM: Color = rgb(0xA88A50);
pub const STASH: Color = rgb(0xCD9CF0);
pub const STASH_DIM: Color = rgb(0x8C6BA6);
pub const TREE: Color = rgb(0x5FD0C0);
pub const TREE_DIM: Color = rgb(0x3F8F86);
pub const REPO: Color = rgb(0xFFD27A);

// Commit metadata: distinct hues so the columns separate without rules.
pub const AUTHOR: Color = rgb(0xB7A3E6);
pub const WHEN: Color = rgb(0x7D8FB8);
pub const SHA: Color = rgb(0xA38660);

// State.
pub const ADD: Color = rgb(0x9CD67A);
pub const DEL: Color = rgb(0xF2788C);
pub const MOD: Color = rgb(0xE6B062);
pub const CONFLICT: Color = rgb(0xFF5C5C);

// Focus and selection.
pub const ACCENT: Color = rgb(0x8AB4FF);
pub const SEL_FOCUSED: Color = rgb(0x263A5E);
pub const SEL_UNFOCUSED: Color = rgb(0x22283A);
pub const RANGE_BG: Color = rgb(0x2E2A44);
pub const ADD_BG: Color = rgb(0x1E3A24);
pub const DEL_BG: Color = rgb(0x45202A);
/// Raised surfaces: chips, the status bar, hunk headers, floating panels.
pub const SURFACE: Color = rgb(0x1A1E2A);
pub const CHIP_BG: Color = rgb(0x2C3346);

pub const LANE_COLORS: [Color; 8] = [LOCAL, REMOTE, TAG, STASH, TREE, rgb(0xF28C6B), rgb(0xF07AB0), rgb(0x7AF0C0)];

const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

/// The spinner glyph for animation frame `n` (`App::spinner`).
pub fn spin_frame(n: usize) -> &'static str {
    SPIN[n % SPIN.len()]
}

pub fn sel_style(focused: bool) -> Style {
    Style::default().bg(if focused { SEL_FOCUSED } else { SEL_UNFOCUSED })
}

/// Which edge of a pane carries its divider rule.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Divider {
    Left,
    Right,
    None,
}

/// The style of a pane title: periwinkle and underlined when focused, quiet otherwise.
pub fn title_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    } else {
        Style::default().fg(MUTED)
    }
}

/// Draw an open (borderless) pane: a header row with the title, and a one-column rule on the
/// `divider` side. Returns the content area, `(x+1, y+1, w-2, h-1)` — the same width a boxed
/// pane had, one row taller.
pub fn pane_frame(f: &mut Frame, area: Rect, title: &[Span<'static>], divider: Divider) -> Rect {
    if area.width < 3 || area.height < 2 {
        return Rect { width: 0, height: 0, ..area };
    }
    let rule_x = match divider {
        Divider::Left => Some(area.x),
        Divider::Right => Some(area.x + area.width - 1),
        Divider::None => None,
    };
    if let Some(x) = rule_x {
        let lines: Vec<Line> = (0..area.height).map(|_| Line::from("│")).collect();
        f.render_widget(
            Paragraph::new(lines).style(Style::default().fg(RULE)),
            Rect { x, y: area.y, width: 1, height: area.height },
        );
    }
    let mut spans = vec![Span::raw(" ")];
    spans.extend(title.iter().cloned());
    f.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect { x: area.x + 1, y: area.y, width: area.width - 2, height: 1 },
    );
    Rect { x: area.x + 1, y: area.y + 1, width: area.width - 2, height: area.height - 1 }
}

/// A plain text title for [`pane_frame`].
pub fn pane_title(title: &str, focused: bool) -> Vec<Span<'static>> {
    vec![Span::styled(title.to_string(), title_style(focused))]
}

/// Color for a file-status letter.
pub fn kind_color(kind: char) -> Color {
    match kind {
        'A' | '?' => ADD,
        'D' => DEL,
        'R' | 'C' => STASH,
        'U' => CONFLICT,
        'T' => REMOTE,
        _ => MOD,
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

/// How loudly an action asks for attention. Keep at most one `Primary` per pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Emphasis {
    /// The action that matters right now: dark text on a solid fill of the given color.
    Primary(Color),
    /// A real action with something to act on: a raised chip.
    Normal,
    /// A raised chip whose text wears an entity color (e.g. Pop in stash orchid).
    Tinted(Color),
    /// Always available, rarely urgent: plain muted text.
    Quiet,
    /// Destroys work: rose text.
    Danger,
    /// Nothing to act on.
    Disabled,
}

pub fn action_style(e: Emphasis) -> Style {
    match e {
        Emphasis::Primary(bg) => Style::default().fg(rgb(0x10131A)).bg(bg).add_modifier(Modifier::BOLD),
        Emphasis::Normal => Style::default().fg(BODY).bg(CHIP_BG),
        Emphasis::Tinted(fg) => Style::default().fg(fg).bg(CHIP_BG),
        Emphasis::Quiet => Style::default().fg(MUTED),
        Emphasis::Danger => Style::default().fg(DEL),
        Emphasis::Disabled => Style::default().fg(FAINT),
    }
}

/// Render buttons right-aligned on a pane's header row, after a title of `title_w` columns.
/// Buttons that don't fit are dropped from the front of the list. Returns the x where the
/// buttons start (the pane's right edge when none are drawn).
pub fn title_buttons(
    f: &mut Frame,
    hits: &mut HitMap,
    area: Rect,
    title_w: usize,
    buttons: &[(String, Hit, Emphasis)],
) -> u16 {
    let avail = (area.width as usize).saturating_sub(title_w + 4);
    let mut start = 0;
    let width_of = |bs: &[(String, Hit, Emphasis)]| bs.iter().map(|(l, _, _)| l.width() + 1).sum::<usize>();
    while start < buttons.len() && width_of(&buttons[start..]) > avail {
        start += 1;
    }
    let buttons = &buttons[start..];
    if buttons.is_empty() {
        return area.x + area.width;
    }
    let total = width_of(buttons) as u16;
    let start_x = area.x + area.width - 1 - total;
    let mut x = start_x;
    for (label, hit, emphasis) in buttons {
        let w = label.width() as u16;
        let r = Rect { x, y: area.y, width: w, height: 1 };
        f.render_widget(Paragraph::new(Span::styled(label.clone(), action_style(*emphasis))), r);
        hits.add(r, *hit);
        x += w + 1;
    }
    start_x
}

/// Draw a rule on a pane's header row from after its title (`title_w` columns) to its buttons,
/// which start at `buttons_x`, separating the pane from the ones above.
pub fn title_rule(f: &mut Frame, area: Rect, title_w: usize, buttons_x: u16) {
    let x = area.x + title_w as u16 + 3;
    if buttons_x > x + 2 {
        let width = buttons_x - x - 2;
        f.render_widget(
            Paragraph::new("─".repeat(width as usize)).style(Style::default().fg(RULE)),
            Rect { x, y: area.y, width, height: 1 },
        );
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

/// The narrowest History may get before the Commit pane moves from beside it to a bottom row.
pub const MIN_HISTORY_WIDTH: u16 = 50;

/// The widest the Commit column can be in a window `width` columns wide while leaving History
/// [`MIN_HISTORY_WIDTH`].
pub fn max_detail_width(ui: &UiConfig, width: u16) -> u16 {
    let repos = if ui.show_repos { ui.repo_width } else { 0 };
    let refs = if ui.show_refs { ui.refs_width } else { 0 };
    width.saturating_sub(repos).saturating_sub(refs).saturating_sub(MIN_HISTORY_WIDTH)
}

/// Whether a window `width` columns wide is too narrow for the Commit pane to be a column.
pub fn detail_as_row(ui: &UiConfig, width: u16) -> bool {
    ui.detail_width > max_detail_width(ui, width)
}

/// Whether a window `width` columns wide is too narrow for Repos and Branches as columns, so they
/// open as drawers over the other panes instead. Hiding either pane makes no difference: a toggle
/// must not switch the layout.
pub fn is_compact(ui: &UiConfig, width: u16) -> bool {
    width < ui.repo_width.saturating_add(ui.refs_width).saturating_add(MIN_HISTORY_WIDTH)
}

/// The widest Repos or Branches can be dragged in a window `width` columns wide, with the other
/// one `other` columns wide, without the window becoming too narrow for columns.
pub fn max_nav_width(other: u16, width: u16) -> u16 {
    width.saturating_sub(other).saturating_sub(MIN_HISTORY_WIDTH).min(width / 2)
}

/// The preferred width of an open Repos or Branches drawer.
pub const DRAWER_WIDTH: u16 = 44;

/// Windows shorter than this have no top bar.
const MIN_TOP_BAR_ROWS: u16 = 8;

/// The height of the Commit pane as a bottom row, in a main area `total` rows tall: at least six
/// rows, leaving room above for the columns and an open diff. When there isn't room for both,
/// it gets at most half.
pub fn detail_row_height(wanted: u16, total: u16, diff_open: bool) -> u16 {
    const MIN: u16 = 6;
    let room = total.saturating_sub(if diff_open { 12 } else { 5 });
    wanted.clamp(MIN, room.max(MIN)).min(room.max(total / 2))
}

pub fn draw(app: &mut App, f: &mut Frame) {
    app.hits.clear();
    let dragging = match app.drag {
        Some(crate::app::Drag::Scroll { target, .. }) => Some(target),
        _ => None,
    };
    app.hits.set_dragging_bar(dragging);
    let area = f.area();
    app.set_compact(app.view.is_some() && is_compact(&app.config.ui, area.width));
    let bar_h = u16::from(app.compact && area.height >= MIN_TOP_BAR_ROWS);
    let [top_bar, main, status_area] =
        Layout::vertical([Constraint::Length(bar_h), Constraint::Min(3), Constraint::Length(1)]).areas(area);
    app.areas.top_bar = top_bar;
    app.areas.main = main;

    let diff_open = app.view.as_ref().is_some_and(|v| v.diff.is_some());
    let maximized = diff_open && app.view.as_ref().is_some_and(|v| v.diff_maximized);
    let as_row = app.view.is_some() && !maximized && detail_as_row(&app.config.ui, main.width);
    let (upper, detail_row) = if as_row {
        let h = detail_row_height(app.config.ui.detail_height, main.height, diff_open);
        let [upper, row] = Layout::vertical([Constraint::Min(0), Constraint::Length(h)]).areas(main);
        (upper, Some(row))
    } else {
        (main, None)
    };
    app.areas.upper = upper;
    let (cols, diff_area) = if maximized {
        (None, Some(main))
    } else if diff_open {
        let pct = app.config.ui.diff_height_pct.clamp(15, 85);
        let diff_h = (upper.height as u32 * pct as u32 / 100) as u16;
        let [top, bottom] = Layout::vertical([Constraint::Min(5), Constraint::Length(diff_h.max(5))]).areas(upper);
        (Some(top), Some(bottom))
    } else {
        (Some(upper), None)
    };

    if let Some(cols) = cols {
        app.areas.columns = cols;
        draw_columns(app, f, cols, !as_row);
    }
    if let Some(d) = diff_area {
        app.areas.diff = d;
        if !maximized {
            // The diff pane's top border resizes it (title buttons drawn later take precedence).
            app.hits.add(Rect { x: d.x, y: d.y, width: d.width, height: 1 }, Hit::Splitter(Split::Diff));
        }
        diff::draw(app, f, d);
    }
    if let Some(r) = detail_row {
        app.areas.detail = r;
        detail::draw(app, f, r, true);
    }
    if app.drawer_open() {
        draw_drawer(app, f, main);
    }
    if bar_h > 0 {
        topbar::draw(app, f, top_bar);
    }
    status::draw(app, f, status_area);
    modal::draw(app, f, area);
    draw_text_selection(app, f);
    draw_tooltip(app, f, area);
}

/// Draw the focused one of Repos and Branches over the left of `area`, fading what is behind it.
fn draw_drawer(app: &mut App, f: &mut Frame, area: Rect) {
    let area = area.intersection(f.area());
    let buf = f.buffer_mut();
    for pos in area.positions() {
        let cell = &mut buf[pos];
        let fg = if cell.fg == RULE { RULE } else { FAINT };
        cell.set_style(Style::reset().fg(fg));
    }
    app.hits.add(area, Hit::DrawerBackdrop);
    let width = DRAWER_WIDTH.min(area.width.saturating_sub(8)).max(20).min(area.width);
    let r = Rect { width, ..area };
    f.render_widget(ratatui::widgets::Clear, r);
    if app.focus == Pane::Repos {
        app.areas.repos = r;
        repos::draw(app, f, r);
    } else {
        app.areas.refs = r;
        refs::draw(app, f, r);
    }
}

/// Highlight the text selection and read its text from the frame. The selection is dropped
/// once its region is no longer drawn where it was, or something now covers it.
fn draw_text_selection(app: &mut App, f: &mut Frame) {
    let Some(sel) = &mut app.text_sel else { return };
    if app.hits.at_raw(sel.anchor.0, sel.anchor.1) != Some((sel.rect, Hit::Text(sel.area))) {
        app.text_sel = None;
        return;
    }
    let buf = f.buffer_mut();
    let mut rows = Vec::new();
    for (y, x0, x1) in sel.spans() {
        let mut row = String::new();
        let mut x = x0;
        while x < x1 {
            let cell = &mut buf[(x, y)];
            let sym = cell.symbol();
            row.push_str(sym);
            // A wide character's trailing cells are blanks the character covers.
            let w = sym.width().max(1) as u16;
            for cx in x..(x + w).min(x1) {
                buf[(cx, y)].set_bg(SEL_FOCUSED);
            }
            x += w;
        }
        rows.push(row.trim_end().to_string());
    }
    sel.text = rows.join("\n");
}

/// Wrap at spaces where possible; words longer than a line (paths, URLs) are split.
pub(super) fn wrap_words(text: &str, width: usize) -> Vec<String> {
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
        .border_style(Style::default().fg(FAINT))
        .style(Style::default().bg(SURFACE).fg(BODY));
    let text: Vec<Line> = wrapped
        .into_iter()
        .enumerate()
        .map(|(i, l)| {
            let st =
                if i == 0 { Style::default().fg(INK).add_modifier(Modifier::BOLD) } else { Style::default().fg(MUTED) };
            Line::from(Span::styled(l, st))
        })
        .collect();
    f.render_widget(Paragraph::new(text).block(block), r);
}

/// Draw the side-by-side panes, the Commit pane among them if `with_detail`.
fn draw_columns(app: &mut App, f: &mut Frame, area: Rect, with_detail: bool) {
    let ui = &app.config.ui;
    let has_view = app.view.is_some();
    let show_repos = (ui.show_repos && !app.compact) || !has_view;
    let show_refs = ui.show_refs && !app.compact && has_view;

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
    if with_detail {
        constraints.push(Constraint::Length(ui.detail_width));
    }
    let rects = Layout::default().direction(Direction::Horizontal).constraints(constraints).split(area);
    let mut i = 0;
    if show_repos {
        app.areas.repos = rects[i];
        repos::draw(app, f, rects[i]);
        let r = rects[i];
        app.hits.add(
            Rect { x: (r.x + r.width).saturating_sub(1), y: r.y, width: r.width.min(1), height: r.height },
            Hit::Splitter(Split::Repos),
        );
        i += 1;
    }
    if show_refs {
        app.areas.refs = rects[i];
        refs::draw(app, f, rects[i]);
        let r = rects[i];
        app.hits.add(
            Rect { x: (r.x + r.width).saturating_sub(1), y: r.y, width: r.width.min(1), height: r.height },
            Hit::Splitter(Split::Refs),
        );
        i += 1;
    }
    app.areas.graph = rects[i];
    graph::draw(app, f, rects[i]);
    if !with_detail {
        return;
    }
    app.areas.detail = rects[i + 1];
    detail::draw(app, f, rects[i + 1], false);
    let r = rects[i + 1];
    app.hits.add(Rect { x: r.x, y: r.y, width: 1, height: r.height }, Hit::Splitter(Split::Detail));
}

fn draw_welcome(app: &mut App, f: &mut Frame, area: Rect) {
    let inner = pane_frame(f, area, &[], Divider::None);
    app.hits.add(area, Hit::Pane(Pane::Graph));
    let key = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
    let say = Style::default().fg(MUTED);
    let row = |k: &'static str, pad: usize, text: &'static str| {
        Line::from(vec![Span::raw("  "), Span::styled(k, key), Span::raw(" ".repeat(pad)), Span::styled(text, say)])
    };
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled("  No repository open", Style::default().fg(INK).add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Select a repo on the left and press ", Style::default().fg(BODY)),
            Span::styled("Enter", key),
            Span::styled(" (or double-click it).", Style::default().fg(BODY)),
        ]),
        Line::from(""),
        row("c", 7, "clone a new repo from a URL"),
        row("C", 7, "clone from a list of Azure DevOps repos"),
        row("a", 7, "add an existing clone, or import a folder of clones"),
        row("Ctrl+O", 2, "add an existing clone with the folder picker"),
        row("?", 7, "all keys and mouse actions"),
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
