//! The Commit pane: staging area + commit box for the WIP row, or commit details. A column on the
//! right, or a row along the bottom when the window is narrow.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::hit::{Button, Hit, Pane, Split, TextArea};
use super::repos::render_row;
use super::{
    ACCENT, ADD, AUTHOR, BODY, CONFLICT, DEL_BG, Divider, Emphasis, FAINT, INK, MOD, MUTED, RANGE_BG, RULE, SHA, WHEN,
    action_style, date_time, draw_spans, fit_left, kind_color, pane_frame, pane_title, rel_time, sel_style, spin_frame,
    title_buttons, title_rule,
};
use crate::app::branch_tree::leaf_label;
use crate::app::view::{DetailMode, DetailRow, FileSection};
use crate::app::{App, Drag};
use crate::git::read::{RepoOpState, short};

/// `row`: the pane is a wide row along the bottom, so its parts go side by side.
pub fn draw(app: &mut App, f: &mut Frame, area: Rect, row: bool) {
    app.areas.commit_msg = Rect::default();
    let focused = matches!(app.focus, Pane::Detail | Pane::Message);
    let wip = app.view.as_ref().is_some_and(|v| matches!(v.detail, DetailMode::Wip));
    let title = if wip { "Changes" } else { "Commit" };
    let mut title = pane_title(title, focused);
    // The file lists are the cached ones until git status confirms them.
    if wip && app.view.as_ref().is_some_and(|v| v.stale_status) {
        title.push(Span::styled(format!("  {} refreshing", spin_frame(app.spinner)), Style::default().fg(FAINT)));
    }
    let mut inner = pane_frame(f, area, &title, if row { Divider::None } else { Divider::Left });
    app.hits.add(area, Hit::Pane(Pane::Detail));
    if row {
        // The header resizes the row; the title buttons added next take precedence.
        app.hits.add(Rect { height: area.height.min(1), ..area }, Hit::Splitter(Split::DetailRow));
    }
    let title_w: usize = title.iter().map(|s| s.content.width()).sum();
    let mut buttons_x = area.x + area.width;
    if app.view.as_ref().is_some_and(|v| !matches!(v.detail, DetailMode::Loading(_))) {
        // The toggle shows the current layout; clicking switches to the other one.
        let tree = app.config.ui.file_tree;
        let title_w = title_w + 1;
        let mut buttons: Vec<(String, Hit, Emphasis)> = Vec::new();
        if tree {
            // Dropped first (from the front) when the pane is too narrow for them.
            buttons.push((" Collapse All ".into(), Hit::Button(Button::CollapseAllFolders), Emphasis::Quiet));
            buttons.push((" Expand All ".into(), Hit::Button(Button::ExpandAllFolders), Emphasis::Quiet));
        }
        let full = if tree { " ⊞ Tree " } else { " ≡ List " };
        let width: usize = buttons.iter().map(|(l, ..)| l.width() + 1).sum::<usize>() + full.width() + 1;
        // Room as `title_buttons` reckons it; when the full row doesn't fit, the toggle drops to
        // its icon (the tooltip names it) so Collapse All and Expand All can stay.
        let room = (area.width as usize).saturating_sub(title_w + 4);
        let toggle = if width <= room {
            full
        } else if tree {
            " ⊞ "
        } else {
            " ≡ "
        };
        buttons.push((toggle.into(), Hit::Button(Button::ToggleFileTree), Emphasis::Quiet));
        buttons_x = title_buttons(f, &mut app.hits, area, title_w, &buttons);
    }
    if row {
        title_rule(f, area, title_w, buttons_x);
    }

    let state = app.repo_state();
    let Some(v) = &app.view else { return };

    // In-progress merge/rebase banner.
    if state != RepoOpState::Clean && inner.height > 2 {
        let y = inner.y;
        let banner = Style::default().bg(DEL_BG);
        f.render_widget(Paragraph::new("").style(banner), Rect { height: 1, ..inner });
        let mut parts: Vec<(String, Style, Option<Hit>)> =
            vec![(format!(" ⚠ {} ", state.label()), banner.fg(CONFLICT).add_modifier(Modifier::BOLD), None)];
        if state.command().is_some() {
            // Continue is what you came here to do; Abort throws the operation away.
            parts.push((
                " Continue ".into(),
                action_style(Emphasis::Primary(ADD)),
                Some(Hit::Button(Button::SeqContinue)),
            ));
            parts.push((" ".into(), banner, None));
            if matches!(state, RepoOpState::Rebase | RepoOpState::CherryPick | RepoOpState::Revert) {
                parts.push((" Skip ".into(), action_style(Emphasis::Normal), Some(Hit::Button(Button::SeqSkip))));
                parts.push((" ".into(), banner, None));
            }
            parts.push((
                " Abort ".into(),
                action_style(Emphasis::Danger).bg(DEL_BG),
                Some(Hit::Button(Button::SeqAbort)),
            ));
        }
        draw_spans(f, &mut app.hits, inner.x, y, inner.x + inner.width, &parts);
        inner.y += 1;
        inner.height -= 1;
    }

    match &v.detail {
        DetailMode::Wip => draw_wip(app, f, inner, row),
        DetailMode::Loading(_) => {
            f.render_widget(Paragraph::new(Span::styled("Loading…", Style::default().fg(FAINT))), inner);
        }
        DetailMode::Commit(_) => draw_commit(app, f, inner, row),
    }
}

/// Split the pane into halves with a rule between them.
fn halves(f: &mut Frame, area: Rect) -> (Rect, Rect) {
    let [left, gap, right] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(3), Constraint::Fill(1)]).areas(area);
    let rule: Vec<Line> = (0..gap.height).map(|_| Line::from(" │")).collect();
    f.render_widget(Paragraph::new(rule).style(Style::default().fg(RULE)), gap);
    (left, right)
}

/// Smallest commit message box: title row, one text row, button row.
pub const MIN_MESSAGE_HEIGHT: u16 = 3;

/// The commit message box height for a Changes area `total` rows tall, leaving the file lists
/// at least two rows.
pub fn message_height(wanted: u16, total: u16) -> u16 {
    wanted.max(MIN_MESSAGE_HEIGHT).min(total.saturating_sub(2)).max(MIN_MESSAGE_HEIGHT.min(total))
}

fn draw_wip(app: &mut App, f: &mut Frame, area: Rect, row: bool) {
    app.areas.wip = area;
    if row {
        let (files, message) = halves(f, area);
        draw_file_list(app, f, files);
        draw_message(app, f, message);
        return;
    }
    let msg_h = message_height(app.config.ui.message_height, area.height);
    let [list_area, msg_area] = Layout::vertical([Constraint::Min(2), Constraint::Length(msg_h)]).areas(area);
    draw_file_list(app, f, list_area);
    draw_message(app, f, msg_area);
    // The box's title row resizes it; drawn after so it wins over the file list's last row.
    if msg_area.height > 0 {
        app.hits.add(Rect { height: 1, ..msg_area }, Hit::Splitter(Split::Message));
    }
}

/// Fewest rows the commit view's file list is given (with room for them).
const MIN_COMMIT_FILES: u16 = 2;
/// Fewest rows the commit view's message is given (with room for them).
const MIN_COMMIT_MESSAGE: u16 = 3;

/// The commit view's file list height for an area `total` rows tall with `fixed` rows of details
/// and rule, leaving the message at least three rows and the list at least two.
pub fn commit_files_height(wanted: u16, total: u16, fixed: u16) -> u16 {
    let room = total.saturating_sub(fixed + MIN_COMMIT_MESSAGE).max(MIN_COMMIT_FILES);
    wanted.clamp(MIN_COMMIT_FILES, room)
}

fn draw_commit(app: &mut App, f: &mut Frame, area: Rect, row: bool) {
    app.areas.commit = area;
    // Side by side, the files get their own half and the message and details fill the other.
    let (area, files_area) = if row {
        let (left, right) = halves(f, area);
        (left, Some(right))
    } else {
        (area, None)
    };
    let dragging = app.drag == Some(Drag::Split(Split::CommitFiles));
    let wanted = app.config.ui.commit_files_height;
    let Some(v) = &mut app.view else { return };
    let DetailMode::Commit(c) = &v.detail else { return };
    let w = (area.width as usize).max(1);

    // Read top-down by importance: what changed (subject, body), then who and when, then ids.
    let mut details = vec![Line::from("")];
    details.push(Line::from(vec![
        Span::styled(c.author.clone(), Style::default().fg(AUTHOR)),
        Span::styled(format!("  {}", rel_time(c.author_time)), Style::default().fg(WHEN)),
    ]));
    details.push(Line::from(vec![
        Span::styled(format!("<{}>", c.author_email), Style::default().fg(FAINT)),
        Span::styled(format!("  {}", date_time(c.author_time)), Style::default().fg(FAINT)),
    ]));
    if c.committer != c.author {
        details.push(Line::from(Span::styled(
            format!("committed by {} · {}", c.committer, rel_time(c.commit_time)),
            Style::default().fg(FAINT),
        )));
    }
    details.push(Line::from(vec![
        Span::styled(short(&c.oid), Style::default().fg(SHA)),
        Span::styled(
            if c.parents.is_empty() {
                "  root commit".to_string()
            } else {
                format!(
                    "  parent{} {}",
                    if c.parents.len() > 1 { "s" } else { "" },
                    c.parents.iter().map(short).collect::<Vec<_>>().join(" ")
                )
            },
            Style::default().fg(FAINT),
        ),
    ]));
    // Each detail line gets its own rows, so a wrap that differs from the estimate only clips
    // that line.
    let details: Vec<(Line, u16)> = details
        .into_iter()
        .map(|l| {
            let text: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
            let rows = super::wrap_words(&text, w).len() as u16;
            (l, rows)
        })
        .collect();
    let details_h: u16 = details.iter().map(|(_, h)| h).sum();

    let fixed = details_h + 1;
    app.areas.commit_fixed = fixed;
    let below = match files_area {
        // A short row clips the details rather than hide the message.
        Some(_) => details_h.min(area.height.saturating_sub(MIN_COMMIT_MESSAGE)),
        None => fixed + commit_files_height(wanted, area.height, fixed),
    };
    let room = area.height.saturating_sub(below) as usize;

    // The message wraps to the pane; when it doesn't fit, it scrolls with a scrollbar in the
    // last column.
    let message = c.message.trim_end();
    let wrap = |width: usize| -> Vec<(usize, String)> {
        message
            .lines()
            .enumerate()
            .flat_map(|(i, l)| super::wrap_words(l, width.max(1)).into_iter().map(move |r| (i, r)))
            .collect()
    };
    let mut rows = wrap(w);
    let overflow = rows.len() > room;
    if overflow && w > 1 {
        rows = wrap(w - 1);
    }
    let msg_h = rows.len().min(room);
    v.commit_msg_max = rows.len() - msg_h;
    v.commit_msg_scroll = v.commit_msg_scroll.min(v.commit_msg_max);
    let scroll = v.commit_msg_scroll;

    let msg_area = Rect { height: msg_h as u16, ..area };
    let lines: Vec<Line> = rows
        .iter()
        .skip(scroll)
        .take(msg_h)
        .map(|(i, r)| {
            let st =
                if *i == 0 { Style::default().fg(INK).add_modifier(Modifier::BOLD) } else { Style::default().fg(BODY) };
            Line::from(Span::styled(r.clone(), st))
        })
        .collect();
    f.render_widget(Paragraph::new(lines), msg_area);
    if overflow && msg_h > 0 {
        super::scroll::vbar(
            f,
            &mut app.hits,
            msg_area,
            rows.len(),
            scroll,
            msg_h,
            super::hit::ScrollTarget::CommitMessage,
        );
    }
    app.areas.commit_msg = msg_area;
    let msg_text = Rect { width: msg_area.width - u16::from(overflow && msg_area.width > 1), ..msg_area };
    app.hits.add(msg_text, Hit::Text(TextArea::CommitMessage));

    let bottom = area.y + area.height;
    let mut y = area.y + msg_h as u16;
    for (line, h) in details {
        let h = h.min(bottom.saturating_sub(y));
        if h == 0 {
            break;
        }
        f.render_widget(Paragraph::new(line).wrap(Wrap { trim: false }), Rect { y, height: h, ..area });
        y += h;
    }
    // One region for all the detail lines, so a selection can span them.
    let details_top = area.y + msg_h as u16;
    app.hits.add(Rect { y: details_top, height: y - details_top, ..area }, Hit::Text(TextArea::CommitDetails));

    if let Some(files) = files_area {
        draw_file_list(app, f, files);
        return;
    }

    // The rule above the file list resizes it.
    if y < bottom {
        let rule = Rect { y, height: 1, ..area };
        let color = if dragging { ACCENT } else { RULE };
        f.render_widget(Paragraph::new(Span::styled("─".repeat(w), Style::default().fg(color))), rule);
        y += 1;
        let list = Rect { y, height: bottom - y, ..area };
        draw_file_list(app, f, list);
        app.hits.add(rule, Hit::Splitter(Split::CommitFiles));
    }
}

fn draw_file_list(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Detail;
    let spin = super::spin_frame(app.spinner);
    let Some(v) = &mut app.view else { return };
    // In the staging view the last row is a bar of buttons acting on the selected files.
    let mut area = area;
    if matches!(v.detail, DetailMode::Wip) && area.height >= 3 {
        area.height -= 1;
        let bar = Rect { y: area.y + area.height, height: 1, ..area };
        draw_selection_bar(f, &mut app.hits, v, bar, app.compact);
    }
    let h = area.height as usize;
    v.detail_list.height = h;
    let len = v.detail_rows.len();
    v.detail_list.clamp(len);
    if v.detail_list.offset + h > len {
        v.detail_list.offset = len.saturating_sub(h);
    }
    let area = super::scroll::vbar(
        f,
        &mut app.hits,
        area,
        len,
        v.detail_list.offset,
        h,
        super::hit::ScrollTarget::DetailFiles,
    );
    let w = area.width as usize;
    let mut buttons: Vec<(Rect, Hit)> = Vec::new();
    // With several files selected, the background shows what is selected (so toggling the row
    // under the cursor stays visible) and the cursor is a ▸ marker plus, on an unselected row,
    // a faint background.
    let multi = v.has_multi_select();
    for (vis, idx) in (v.detail_list.offset..len).take(h).enumerate() {
        let rect = Rect { x: area.x, y: area.y + vis as u16, width: area.width, height: 1 };
        let row = &v.detail_rows[idx];
        let cursor = idx == v.detail_list.sel;
        let selected = !matches!(row, DetailRow::Header(..)) && v.in_detail_selection(idx);
        let depth = v.detail_depth.get(idx).copied().unwrap_or(0) as usize;
        let chevron = |key: Option<String>| {
            let collapsed = key.is_some_and(|k| v.detail_collapsed.contains(&k));
            Span::styled(if collapsed { "▸ " } else { "▾ " }, Style::default().fg(FAINT))
        };
        let base = if !multi {
            if cursor { sel_style(focused) } else { Style::default() }
        } else if selected {
            sel_style(focused)
        } else if cursor {
            Style::default().bg(RANGE_BG)
        } else {
            Style::default()
        };
        let lead = if multi && cursor {
            Span::styled("▸ ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        } else {
            Span::raw("  ")
        };
        match row {
            DetailRow::Header(sec, n) => {
                // (label, button, danger), most important first.
                let (title, color, mut btns): (_, _, Vec<(&str, Button, Emphasis)>) = match sec {
                    FileSection::Conflicted => ("Conflicts", CONFLICT, vec![]),
                    FileSection::Unstaged => (
                        "Unstaged",
                        MOD,
                        vec![
                            (" Stage All ", Button::StageAll, Emphasis::Quiet),
                            (" Discard All ", Button::DiscardAll, Emphasis::Danger),
                        ],
                    ),
                    FileSection::Staged => {
                        ("Staged", ADD, vec![(" Unstage All ", Button::UnstageAll, Emphasis::Quiet)])
                    }
                    FileSection::Commit => ("Changed Files", MUTED, vec![]),
                };
                // An empty section fades out; one with files wears its state color.
                let color = if *n == 0 { FAINT } else { color };
                if *n == 0 {
                    btns.clear();
                }
                let left = vec![
                    chevron(row.collapse_key()),
                    Span::styled(title, Style::default().fg(color).add_modifier(Modifier::BOLD)),
                    Span::styled(format!(" ({n})"), Style::default().fg(FAINT)),
                ];
                render_row(f, rect, base, left, vec![], w);
                // Right-aligned, one column apart; the least important are dropped when narrow.
                let width_of =
                    |bs: &[(&str, Button, Emphasis)]| bs.iter().map(|(l, ..)| l.width() as u16 + 1).sum::<u16>();
                while !btns.is_empty() && area.width < width_of(&btns) + 14 {
                    btns.pop();
                }
                let mut x = (area.x + area.width + 1).saturating_sub(width_of(&btns));
                for (label, b, emphasis) in btns {
                    let bw = label.width() as u16;
                    let br = Rect { x, y: rect.y, width: bw, height: 1 };
                    f.render_widget(Paragraph::new(Span::styled(label, base.patch(action_style(emphasis)))), br);
                    buttons.push((br, Hit::Button(b)));
                    x += bw + 1;
                }
            }
            DetailRow::Folder { path, count, .. } => {
                let left = vec![
                    lead,
                    Span::raw("  ".repeat(depth.saturating_sub(1))),
                    chevron(row.collapse_key()),
                    Span::styled(
                        leaf_label(path).to_string(),
                        Style::default().fg(if cursor || selected { INK } else { MUTED }),
                    ),
                ];
                let right = vec![Span::styled(count.to_string(), Style::default().fg(FAINT))];
                render_row(f, rect, base, left, right, w);
            }
            DetailRow::File(..) => {
                let Some(e) = v.detail_row_entry(row) else { continue };
                // In the tree the folders show the directory; the flat list dims it after the name.
                let (dir, name) = match e.path.rsplit_once('/') {
                    Some(_) if v.file_tree => (String::new(), leaf_label(&e.path).to_string()),
                    Some((d, n)) => (format!("{d}/"), n.to_string()),
                    None => (String::new(), e.path.clone()),
                };
                let kind = if e.kind == '?' { 'A' } else { e.kind };
                // A file git has not finished moving shows a spinner and a faded name.
                let pending = v.is_pending(&e.path);
                let (mark, mark_style, name_fg) = if pending {
                    (spin.to_string(), Style::default().fg(MUTED), FAINT)
                } else {
                    (
                        kind.to_string(),
                        Style::default().fg(kind_color(e.kind)).add_modifier(Modifier::BOLD),
                        if cursor || selected { INK } else { BODY },
                    )
                };
                let mut left = vec![
                    lead,
                    Span::raw("  ".repeat(depth.saturating_sub(1))),
                    Span::styled(format!("{mark} "), mark_style),
                    Span::styled(name, Style::default().fg(name_fg)),
                ];
                let room = w.saturating_sub(left.iter().map(|s| s.content.width()).sum::<usize>() + 1);
                if !dir.is_empty() && room > 4 {
                    left.push(Span::styled(format!(" {}", fit_left(&dir, room - 1)), Style::default().fg(FAINT)));
                }
                if let Some(old) = &e.old_path {
                    left.push(Span::styled(format!(" ← {old}"), Style::default().fg(FAINT)));
                }
                render_row(f, rect, base, left, vec![], w);
            }
        }
        app.hits.add(rect, Hit::DetailRow(idx));
    }
    for (r, hit) in buttons {
        app.hits.add(r, hit);
    }
}

/// Buttons for the selected files: the Shift/Ctrl selection, or the file under the cursor.
/// Each shows how many selected files it applies to and is dimmed (left out if `compact`) when
/// that is none.
fn draw_selection_bar(
    f: &mut Frame,
    hits: &mut crate::ui::hit::HitMap,
    v: &crate::app::view::RepoView,
    bar: Rect,
    compact: bool,
) {
    let counts = [
        (
            v.selected_files(&[FileSection::Unstaged, FileSection::Conflicted]).len(),
            "Stage",
            Button::StageSelected,
            false,
        ),
        (v.selected_files(&[FileSection::Staged]).len(), "Unstage", Button::UnstageSelected, false),
        (v.selected_files(&[FileSection::Unstaged]).len(), "Discard", Button::DiscardSelected, true),
    ];
    let label = |verb: &str, n: usize, long: bool| {
        if long { format!(" {verb} Selected ({n}) ") } else { format!(" {verb} ({n}) ") }
    };
    // Long labels when they fit, else short ones (clipped at the edge if even those don't).
    let long_w: usize = counts.iter().map(|(n, verb, ..)| label(verb, *n, true).width() + 1).sum();
    let long = long_w <= bar.width as usize;
    let mut parts: Vec<(String, Style, Option<Hit>)> = Vec::new();
    for (n, verb, b, danger) in counts {
        if compact && n == 0 {
            continue;
        }
        let style = action_style(match (n, danger) {
            (0, _) => Emphasis::Disabled,
            (_, true) => Emphasis::Danger,
            _ => Emphasis::Normal,
        });
        parts.push((label(verb, n, long), style, Some(Hit::Button(b))));
        parts.push((" ".into(), Style::default(), None));
    }
    draw_spans(f, hits, bar.x, bar.y, bar.x + bar.width, &parts);
}

/// Shade the editor's selected chars, and a cell after a row's text where its line break is
/// selected.
fn highlight_selection(f: &mut Frame, ta: &crate::ui::text::TextArea, area: Rect) {
    let rows = ta.visual_rows();
    let buf = f.buffer_mut();
    let right = area.x + area.width;
    for (vis, i) in (ta.scroll..rows.len()).take(area.height as usize).enumerate() {
        let r = rows[i];
        let y = area.y + vis as u16;
        let mut x = area.x;
        for (k, c) in ta.lines[r.line].chars().skip(r.start).take(r.end - r.start).enumerate() {
            let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) as u16;
            if ta.is_selected(r.line, r.start + k) {
                for cx in x..(x + w).min(right) {
                    buf[(cx, y)].set_bg(super::SEL_FOCUSED);
                }
            }
            x += w;
        }
        let ends_line = rows.get(i + 1).is_none_or(|n| n.line != r.line);
        if ends_line && x < right && ta.is_selected(r.line, r.end) {
            buf[(x, y)].set_bg(super::SEL_FOCUSED);
        }
    }
}

fn draw_message(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Message;
    let spin = super::spin_frame(app.spinner);
    let provider = crate::ai::describe(&app.config.ai);
    let Some(v) = &mut app.view else { return };
    let staged = v.status.staged.len();
    let amend = v.amend;
    let ai_pending = v.ai_pending;
    let mut title = vec![Span::styled(
        if amend { "Amend Message " } else { "Commit Message " },
        if focused { super::title_style(true) } else { Style::default().fg(MUTED) },
    )];
    if ai_pending {
        title.push(Span::styled(format!("{spin} Generating… "), Style::default().fg(MOD).add_modifier(Modifier::BOLD)));
    }
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(if ai_pending {
            MOD
        } else if focused {
            ACCENT
        } else {
            RULE
        }))
        .title(Line::from(title));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 2 {
        return;
    }
    let [text_area, btn_row] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    app.hits.add(text_area, Hit::Pane(Pane::Message));

    let ta = &mut v.message;
    // Soft-wrap to the box, keeping the last column free for the cursor. When the text overflows
    // while being edited, a scrollbar takes one more column.
    ta.wrap_width = text_area.width.saturating_sub(1).max(1) as usize;
    let editing = !ai_pending && !(ta.is_blank() && !focused);
    let mut text_area = text_area;
    if editing && ta.visual_rows().len() > text_area.height as usize && text_area.width > 2 {
        ta.wrap_width = text_area.width.saturating_sub(2).max(1) as usize;
        ta.ensure_visible(text_area.height as usize);
        text_area = super::scroll::vbar(
            f,
            &mut app.hits,
            text_area,
            ta.visual_rows().len(),
            ta.scroll,
            text_area.height as usize,
            super::hit::ScrollTarget::MessageEditor,
        );
    }
    ta.ensure_visible(text_area.height as usize);
    if ai_pending {
        // Read-only while generating: say what is happening, with the hint (if any) dimmed below.
        let mut lines = vec![Line::from(Span::styled(
            format!("{spin} Generating a commit message with {provider}…"),
            Style::default().fg(MOD).add_modifier(Modifier::BOLD),
        ))];
        lines.push(Line::from(Span::styled("Esc or ✕ Cancel stops it.", Style::default().fg(FAINT))));
        if !ta.is_blank() {
            lines.push(Line::default());
            lines.push(Line::from(Span::styled("Hint:", Style::default().fg(FAINT))));
            lines.extend(ta.lines.iter().map(|l| Line::from(Span::styled(l.clone(), Style::default().fg(FAINT)))));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), text_area);
    } else if ta.is_blank() && !focused {
        f.render_widget(
            Paragraph::new(Span::styled("Click or press c to write a message…", Style::default().fg(FAINT))),
            text_area,
        );
    } else {
        // Subject past 72 characters (counted on the whole line, across wrapped rows) is
        // highlighted; the subject is what the history shows, so it is brighter than the body.
        const SUBJECT_LIMIT: usize = 72;
        let lines: Vec<Line> = ta
            .visual_rows()
            .into_iter()
            .skip(ta.scroll)
            .take(text_area.height as usize)
            .map(|r| {
                let text = ta.row_text(r);
                if r.line != 0 {
                    return Line::from(Span::styled(text, Style::default().fg(BODY)));
                }
                let ok = SUBJECT_LIMIT.saturating_sub(r.start).min(r.end - r.start);
                let cut: String = text.chars().take(ok).collect();
                let rest: String = text.chars().skip(ok).collect();
                let mut spans = vec![Span::styled(cut, Style::default().fg(INK))];
                if !rest.is_empty() {
                    spans.push(Span::styled(rest, Style::default().fg(MOD).add_modifier(Modifier::UNDERLINED)));
                }
                Line::from(spans)
            })
            .collect();
        f.render_widget(Paragraph::new(lines), text_area);
        if ta.selection().is_some() {
            highlight_selection(f, ta, text_area);
        }
    }
    // No cursor while it is scrolled out of view.
    if focused && !ai_pending && ta.cursor_in_view(text_area.height as usize) {
        let cx = text_area.x + (ta.cursor_col_width() as u16).min(text_area.width.saturating_sub(1));
        let cy = text_area.y + (ta.cursor_visual().0.saturating_sub(ta.scroll)) as u16;
        f.set_cursor_position(Position { x: cx, y: cy });
    }

    let commit_label = if amend { " ✓ Amend ".to_string() } else { format!(" ✓ Commit ({staged}) ") };
    let can = amend || staged > 0;
    let mut parts = vec![
        (
            commit_label,
            action_style(if can && !ai_pending { Emphasis::Primary(ADD) } else { Emphasis::Disabled }),
            Some(Hit::Button(Button::Commit)),
        ),
        ("  ".into(), Style::default(), None),
        (
            format!(" {} Amend ", if amend { "☑" } else { "☐" }),
            action_style(if ai_pending {
                Emphasis::Disabled
            } else if amend {
                Emphasis::Tinted(MOD)
            } else {
                Emphasis::Quiet
            }),
            Some(Hit::Button(Button::ToggleAmend)),
        ),
        ("  ".into(), Style::default(), None),
        (
            // ✨ is a color emoji, which terminals draw at full brightness whatever the style, so the
            // disabled button uses a plain glyph (padded to the same width) that can be dimmed.
            match (ai_pending, can) {
                (true, _) => " ✕ Cancel ".into(),
                (false, true) => " ✨ Generate ".into(),
                (false, false) => " ✧  Generate ".into(),
            },
            action_style(if ai_pending {
                Emphasis::Tinted(super::DEL)
            } else if can {
                Emphasis::Normal
            } else {
                Emphasis::Disabled
            }),
            Some(Hit::Button(Button::AiGenerate)),
        ),
        ("  ".into(), Style::default(), None),
        (
            match (focused, ai_pending) {
                (true, true) => "Esc cancel".into(),
                (true, false) => "Ctrl+S commit · Ctrl+G generate · Esc done".into(),
                _ => String::new(),
            },
            Style::default().fg(FAINT),
            None,
        ),
    ];
    // Close up the gaps when the buttons would not fit otherwise (they pad themselves).
    let buttons_w: usize = parts[..5].iter().map(|(l, ..)| l.width()).sum();
    let over = buttons_w.saturating_sub(btn_row.width as usize);
    let gap = " ".repeat(2_usize.saturating_sub(over.div_ceil(2)));
    parts[1].0 = gap.clone();
    parts[3].0 = gap;
    // The key hint, and the gap before it, only when it can be read whole.
    let total: usize = parts.iter().map(|(l, ..)| l.width()).sum();
    if parts[6].0.is_empty() || total > btn_row.width as usize {
        parts.truncate(5);
    }
    draw_spans(f, &mut app.hits, btn_row.x, btn_row.y, btn_row.x + btn_row.width, &parts);
}
