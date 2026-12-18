//! The Repos pane: registered clones grouped by remote.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::hit::{Button, Hit, Pane};
use super::{DIM, fit, pane_block, sel_style, spin_frame, title_buttons};
use crate::app::App;
use crate::git::read::RepoOpState;
use crate::workspace::registry::same_path;
use crate::workspace::tree::TreeRow;

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Repos;
    let block = pane_block("Repos", focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hits.add(area, Hit::Pane(Pane::Repos));
    title_buttons(f, &mut app.hits, area, 5, &[(" + ".into(), Hit::Button(Button::ReposMenu), false)]);

    if app.tree_rows.is_empty() {
        let lines = vec![
            Line::from(Span::styled("No repos yet.", Style::default().fg(Color::Gray))),
            Line::from(""),
            Line::from(vec![Span::styled("c", Style::default().fg(Color::Cyan)), Span::raw("      clone new")]),
            Line::from(vec![Span::styled("C", Style::default().fg(Color::Cyan)), Span::raw("      Azure DevOps")]),
            Line::from(vec![Span::styled("a", Style::default().fg(Color::Cyan)), Span::raw("      add existing")]),
            Line::from(vec![Span::styled("Ctrl+O", Style::default().fg(Color::Cyan)), Span::raw(" browse")]),
            Line::from(Span::styled("or click + above", Style::default().fg(DIM))),
        ];
        f.render_widget(Paragraph::new(lines), inner);
        return;
    }

    let h = inner.height as usize;
    app.tree_list.height = h;
    app.tree_list.clamp(app.tree_rows.len());
    if app.tree_list.offset + h > app.tree_rows.len() {
        app.tree_list.offset = app.tree_rows.len().saturating_sub(h);
    }
    let active = app.view.as_ref().map(|v| v.path.clone());
    let w = inner.width as usize;

    for (vis, idx) in (app.tree_list.offset..app.tree_rows.len()).take(h).enumerate() {
        let y = inner.y + vis as u16;
        let row_rect = Rect { x: inner.x, y, width: inner.width, height: 1 };
        let selected = idx == app.tree_list.sel;
        let base = if selected { sel_style(focused) } else { Style::default() };
        let mut extra: Vec<Span> = Vec::new();
        let (left, right): (Vec<Span>, Vec<Span>) = match &app.tree_rows[idx] {
            TreeRow::Group { name, context, count, collapsed, .. } => {
                let arrow = if *collapsed { "▸ " } else { "▾ " };
                let l = vec![
                    Span::styled(arrow, Style::default().fg(DIM)),
                    Span::styled(name.clone(), Style::default().add_modifier(Modifier::BOLD)),
                ];
                if !context.is_empty() {
                    extra.push(Span::styled(format!("  {context}"), Style::default().fg(DIM)));
                }
                (l, vec![Span::styled(format!(" {count}"), Style::default().fg(DIM))])
            }
            TreeRow::Clone { entry, depth, single } => {
                let e = &app.entries[*entry];
                let is_active = active.as_ref().is_some_and(|a| same_path(a, &e.path));
                let indent = "  ".repeat(*depth as usize);
                let marker = if is_active { "● " } else { "  " };
                let mut name_style = Style::default();
                if is_active {
                    name_style = name_style.fg(Color::Cyan).add_modifier(Modifier::BOLD);
                }
                if e.missing {
                    name_style = name_style.fg(DIM).add_modifier(Modifier::CROSSED_OUT);
                }
                let l = vec![
                    Span::raw(indent),
                    Span::styled(marker, Style::default().fg(Color::Cyan)),
                    Span::styled(e.display_name(), name_style),
                ];
                if e.alias.is_some() {
                    // Keep the real folder visible (space permitting) so aliased clones can't be
                    // confused.
                    extra.push(Span::styled(format!("  {}", e.folder_name()), Style::default().fg(DIM)));
                } else if *single
                    && let Some(r) = &e.remote
                    && !r.name.eq_ignore_ascii_case(&e.folder_name())
                {
                    // A single-clone group has no header, so show the repo name if it differs.
                    extra.push(Span::styled(format!(" ({})", r.name), Style::default().fg(DIM)));
                }
                let spin = app.syncing(&e.path).map(|_| spin_frame(app.spinner));
                (l, badges(e, spin))
            }
            TreeRow::Worktree { entry, wt, depth } => {
                let e = &app.entries[*entry];
                let w = e.summary.as_ref().and_then(|s| s.worktrees.get(*wt));
                let is_active = match (w, &active) {
                    (Some(w), Some(a)) => same_path(&w.path, a),
                    _ => false,
                };
                let indent = "  ".repeat(*depth as usize);
                let name = w.map(|w| w.name.clone()).unwrap_or_default();
                let branch = w.and_then(|w| w.branch.clone()).unwrap_or_default();
                let style = if is_active {
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Gray)
                };
                (
                    vec![
                        Span::raw(indent),
                        Span::styled(if is_active { "● " } else { "  " }, Style::default().fg(Color::Cyan)),
                        Span::styled(format!("⎇ {name}"), style),
                    ],
                    vec![Span::styled(branch, Style::default().fg(DIM))],
                )
            }
        };
        render_row_with_extra(f, row_rect, base, left, extra, right, w);
        app.hits.add(row_rect, Hit::TreeRow(idx));
    }
}

/// `spin` is the spinner glyph to show while a fetch/pull/push runs against the clone.
fn badges(e: &crate::workspace::RepoEntry, spin: Option<&'static str>) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    if e.missing {
        out.push(Span::styled("missing", Style::default().fg(Color::Red)));
        return out;
    }
    let Some(s) = &e.summary else {
        if e.error.is_some() {
            out.push(Span::styled("error", Style::default().fg(Color::Red)));
        }
        return out;
    };
    if s.state != RepoOpState::Clean {
        out.push(Span::styled(format!("{} ", s.state.label()), Style::default().fg(Color::LightRed)));
    }
    out.push(Span::styled(fit(&s.head.label(), 18), Style::default().fg(Color::Gray)));
    if let Some(spin) = spin {
        out.push(Span::styled(format!(" {spin}"), Style::default().fg(Color::Yellow)));
    }
    if s.ahead > 0 {
        out.push(Span::styled(format!(" ↑{}", s.ahead), Style::default().fg(Color::Green)));
    }
    if s.behind > 0 {
        out.push(Span::styled(format!(" ↓{}", s.behind), Style::default().fg(Color::LightRed)));
    }
    if s.dirty {
        out.push(Span::styled(" *", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)));
    }
    out
}

/// Render `left` and right-aligned `right`; when space runs out, the right side shrinks first
/// down to a minimum, then the left side is truncated.
pub fn render_row(f: &mut Frame, rect: Rect, base: Style, left: Vec<Span>, right: Vec<Span>, width: usize) {
    render_row_with_extra(f, rect, base, left, Vec::new(), right, width);
}

/// Like [`render_row`], with `extra` spans after `left` that only use space left over once
/// `left` and `right` are placed (so secondary text is dropped before names or badges).
pub fn render_row_with_extra(
    f: &mut Frame,
    rect: Rect,
    base: Style,
    left: Vec<Span>,
    extra: Vec<Span>,
    right: Vec<Span>,
    width: usize,
) {
    let lw: usize = left.iter().map(|s| s.content.width()).sum();
    let rw: usize = right.iter().map(|s| s.content.width()).sum();
    let mut spans = Vec::new();
    let right_budget = rw.min(width.saturating_sub(lw.min(width / 2) + 1));
    let left_budget = width.saturating_sub(right_budget + usize::from(right_budget > 0));
    let mut used = 0;
    for s in left {
        let sw = s.content.width();
        if used + sw <= left_budget {
            used += sw;
            spans.push(s);
        } else {
            let rest = left_budget.saturating_sub(used);
            if rest > 0 {
                spans.push(Span::styled(fit(&s.content, rest), s.style));
                used += fit(&s.content, rest).width();
            }
            break;
        }
    }
    if used == lw {
        // `left` fit entirely; fill the gap before the right side with `extra`.
        let room = left_budget.saturating_sub(used);
        let mut taken = 0;
        for s in extra {
            let sw = s.content.width();
            if taken + sw <= room {
                taken += sw;
                spans.push(s);
            } else {
                // Only worth truncating if a few characters of it remain readable.
                let rest = room - taken;
                if rest >= 4 {
                    let t = fit(&s.content, rest);
                    taken += t.width();
                    spans.push(Span::styled(t, s.style));
                }
                break;
            }
        }
        used += taken;
    }
    let pad = width.saturating_sub(used + right_budget);
    spans.push(Span::raw(" ".repeat(pad)));
    let mut rused = 0;
    for s in right {
        let sw = s.content.width();
        if rused + sw <= right_budget {
            rused += sw;
            spans.push(s);
        } else {
            let rest = right_budget - rused;
            if rest > 0 {
                spans.push(Span::styled(fit(&s.content, rest), s.style));
            }
            break;
        }
    }
    f.render_widget(Paragraph::new(Line::from(spans)).style(base), rect);
}
