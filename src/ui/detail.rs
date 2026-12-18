//! The right-hand pane: staging area + commit box for the WIP row, or commit details.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::hit::{Button, Hit, Pane};
use super::repos::render_row;
use super::{ACCENT, DIM, button_style, date_time, draw_spans, fit_left, kind_color, pane_block, rel_time, sel_style};
use crate::app::App;
use crate::app::view::{DetailMode, DetailRow, FileSection};
use crate::git::read::{RepoOpState, short};

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = matches!(app.focus, Pane::Detail | Pane::Message);
    let wip = app.view.as_ref().is_some_and(|v| matches!(v.detail, DetailMode::Wip));
    let title = if wip { "Changes" } else { "Commit" };
    let block = pane_block(title, focused);
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    app.hits.add(area, Hit::Pane(Pane::Detail));

    let state = app.repo_state();
    let Some(v) = &app.view else { return };

    // In-progress merge/rebase banner.
    if state != RepoOpState::Clean && inner.height > 2 {
        let y = inner.y;
        f.render_widget(Paragraph::new("").style(Style::default().bg(Color::Indexed(52))), Rect { height: 1, ..inner });
        let mut parts: Vec<(String, Style, Option<Hit>)> = vec![(
            format!(" ⚠ {} ", state.label()),
            Style::default().fg(Color::White).bg(Color::Indexed(52)).add_modifier(Modifier::BOLD),
            None,
        )];
        if state.command().is_some() {
            parts.push((" Continue ".into(), button_style(false), Some(Hit::Button(Button::SeqContinue))));
            parts.push((" ".into(), Style::default().bg(Color::Indexed(52)), None));
            if matches!(state, RepoOpState::Rebase | RepoOpState::CherryPick | RepoOpState::Revert) {
                parts.push((" Skip ".into(), button_style(false), Some(Hit::Button(Button::SeqSkip))));
                parts.push((" ".into(), Style::default().bg(Color::Indexed(52)), None));
            }
            parts.push((
                " Abort ".into(),
                button_style(true).bg(Color::Indexed(238)),
                Some(Hit::Button(Button::SeqAbort)),
            ));
        }
        draw_spans(f, &mut app.hits, inner.x, y, inner.x + inner.width, &parts);
        inner.y += 1;
        inner.height -= 1;
    }

    match &v.detail {
        DetailMode::Wip => draw_wip(app, f, inner),
        DetailMode::Loading(_) => {
            f.render_widget(Paragraph::new(Span::styled("Loading…", Style::default().fg(DIM))), inner);
        }
        DetailMode::Commit(_) => draw_commit(app, f, inner),
    }
}

fn draw_wip(app: &mut App, f: &mut Frame, area: Rect) {
    let msg_h = 8u16.min(area.height / 2).max(4);
    let [list_area, msg_area] = Layout::vertical([Constraint::Min(2), Constraint::Length(msg_h)]).areas(area);
    draw_file_list(app, f, list_area);
    draw_message(app, f, msg_area);
}

fn draw_commit(app: &mut App, f: &mut Frame, area: Rect) {
    let Some(v) = &app.view else { return };
    let DetailMode::Commit(c) = &v.detail else { return };
    let w = area.width as usize;
    let mut lines = vec![
        Line::from(vec![
            Span::styled(short(&c.oid), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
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
                Style::default().fg(DIM),
            ),
        ]),
        Line::from(vec![
            Span::styled(c.author.clone(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" <{}>", c.author_email), Style::default().fg(DIM)),
        ]),
        Line::from(Span::styled(
            format!("{} · {}", date_time(c.author_time), rel_time(c.author_time)),
            Style::default().fg(DIM),
        )),
    ];
    if c.committer != c.author {
        lines.push(Line::from(Span::styled(
            format!("committed by {} · {}", c.committer, rel_time(c.commit_time)),
            Style::default().fg(DIM),
        )));
    }
    lines.push(Line::from(""));
    let mut msg_lines: Vec<&str> = c.message.trim_end().lines().collect();
    let max_msg = (area.height as usize / 3).max(3);
    let truncated = msg_lines.len() > max_msg;
    msg_lines.truncate(max_msg);
    for (i, l) in msg_lines.iter().enumerate() {
        let st = if i == 0 { Style::default().add_modifier(Modifier::BOLD) } else { Style::default() };
        lines.push(Line::from(Span::styled(l.to_string(), st)));
    }
    if truncated {
        lines.push(Line::from(Span::styled("…", Style::default().fg(DIM))));
    }
    // Rough wrapped height for the header block.
    let header_h: u16 = lines
        .iter()
        .map(|l| (l.width().max(1).div_ceil(w.max(1))) as u16)
        .sum::<u16>()
        .min(area.height.saturating_sub(3));
    let [head, list] = Layout::vertical([Constraint::Length(header_h), Constraint::Min(1)]).areas(area);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), head);
    draw_file_list(app, f, list);
}

fn draw_file_list(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Detail;
    let Some(v) = &mut app.view else { return };
    let h = area.height as usize;
    v.detail_list.height = h;
    let len = v.detail_rows.len();
    v.detail_list.clamp(len);
    if v.detail_list.offset + h > len {
        v.detail_list.offset = len.saturating_sub(h);
    }
    let w = area.width as usize;
    let mut buttons: Vec<(Rect, Hit)> = Vec::new();
    for (vis, idx) in (v.detail_list.offset..len).take(h).enumerate() {
        let rect = Rect { x: area.x, y: area.y + vis as u16, width: area.width, height: 1 };
        let row = &v.detail_rows[idx];
        let base = if idx == v.detail_list.sel { sel_style(focused) } else { Style::default() };
        match row {
            DetailRow::Header(sec, n) => {
                let (title, color, btn) = match sec {
                    FileSection::Conflicted => ("Conflicts", Color::LightRed, None),
                    FileSection::Unstaged => {
                        ("Unstaged", Color::Yellow, (*n > 0).then_some((" Stage All ", Button::StageAll)))
                    }
                    FileSection::Staged => {
                        ("Staged", Color::Green, (*n > 0).then_some((" Unstage All ", Button::UnstageAll)))
                    }
                    FileSection::Commit => ("Changed Files", Color::Gray, None),
                };
                let left = vec![
                    Span::styled(title, Style::default().fg(color).add_modifier(Modifier::BOLD)),
                    Span::styled(format!(" ({n})"), Style::default().fg(DIM)),
                ];
                render_row(f, rect, base, left, vec![], w);
                if let Some((label, b)) = btn {
                    let bw = label.width() as u16;
                    if area.width > bw + 14 {
                        let br = Rect { x: area.x + area.width - bw, y: rect.y, width: bw, height: 1 };
                        f.render_widget(Paragraph::new(Span::styled(label, button_style(false))), br);
                        buttons.push((br, Hit::Button(b)));
                    }
                }
            }
            DetailRow::File(..) => {
                let Some(e) = v.detail_row_entry(row) else { continue };
                let (dir, name) = match e.path.rsplit_once('/') {
                    Some((d, n)) => (format!("{d}/"), n.to_string()),
                    None => (String::new(), e.path.clone()),
                };
                let kind = if e.kind == '?' { 'A' } else { e.kind };
                let mut left = vec![
                    Span::raw("  "),
                    Span::styled(
                        format!("{kind} "),
                        Style::default().fg(kind_color(e.kind)).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(name),
                ];
                let room = w.saturating_sub(left.iter().map(|s| s.content.width()).sum::<usize>() + 1);
                if !dir.is_empty() && room > 4 {
                    left.push(Span::styled(format!(" {}", fit_left(&dir, room - 1)), Style::default().fg(DIM)));
                }
                if let Some(old) = &e.old_path {
                    left.push(Span::styled(format!(" ← {old}"), Style::default().fg(DIM)));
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

fn draw_message(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Message;
    let Some(v) = &mut app.view else { return };
    let staged = v.status.staged.len();
    let amend = v.amend;
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(if focused { ACCENT } else { DIM }))
        .title(Span::styled(
            if amend { " Amend Message " } else { " Commit Message " },
            Style::default().fg(if focused { ACCENT } else { Color::Gray }),
        ));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 2 {
        return;
    }
    let [text_area, btn_row] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    app.hits.add(text_area, Hit::Pane(Pane::Message));

    let ta = &mut v.message;
    ta.ensure_visible(text_area.height as usize);
    if ta.is_blank() && !focused {
        f.render_widget(
            Paragraph::new(Span::styled("Click or press c to write a message…", Style::default().fg(DIM))),
            text_area,
        );
    } else {
        let lines: Vec<Line> = ta
            .lines
            .iter()
            .skip(ta.scroll)
            .take(text_area.height as usize)
            .enumerate()
            .map(|(i, l)| {
                // Subject line longer than 72 columns is highlighted past the limit.
                if i + ta.scroll == 0 && l.width() > 72 {
                    let cut: String = l.chars().take(72).collect();
                    let rest: String = l.chars().skip(72).collect();
                    Line::from(vec![Span::raw(cut), Span::styled(rest, Style::default().fg(Color::Yellow))])
                } else {
                    Line::from(l.clone())
                }
            })
            .collect();
        f.render_widget(Paragraph::new(lines), text_area);
    }
    if focused {
        let cx = text_area.x + (ta.cursor_col_width() as u16).min(text_area.width.saturating_sub(1));
        let cy = text_area.y + (ta.row - ta.scroll) as u16;
        f.set_cursor_position(Position { x: cx, y: cy });
    }

    let commit_label = if amend { " ✔ Amend ".to_string() } else { format!(" ✔ Commit ({staged}) ") };
    let can = amend || staged > 0;
    let parts = vec![
        (
            commit_label,
            if can {
                Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
            } else {
                button_style(false).fg(DIM)
            },
            Some(Hit::Button(Button::Commit)),
        ),
        ("  ".into(), Style::default(), None),
        (
            format!(" {} Amend ", if amend { "☑" } else { "☐" }),
            button_style(false),
            Some(Hit::Button(Button::ToggleAmend)),
        ),
        ("  ".into(), Style::default(), None),
        (if focused { "Ctrl+S commit · Esc done".into() } else { String::new() }, Style::default().fg(DIM), None),
    ];
    draw_spans(f, &mut app.hits, btn_row.x, btn_row.y, btn_row.x + btn_row.width, &parts);
}
