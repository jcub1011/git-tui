//! The Repos pane: registered clones grouped by remote.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::hit::{Button, Hit, Pane};
use super::{
    ACCENT, ADD, BODY, CONFLICT, DEL, Divider, Emphasis, FAINT, LOCAL, LOCAL_DIM, MOD, MUTED, REPO, fit, pane_frame,
    pane_title, sel_style, spin_frame, title_buttons,
};
use crate::app::App;
use crate::git::read::RepoOpState;
use crate::workspace::registry::same_path;
use crate::workspace::tree::TreeRow;

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Repos;
    let inner = pane_frame(f, area, &pane_title("Repos", focused), Divider::Right);
    app.hits.add(area, Hit::Pane(Pane::Repos));
    title_buttons(f, &mut app.hits, area, 6, &[(" + ".into(), Hit::Button(Button::ReposMenu), Emphasis::Quiet)]);

    if app.tree_rows.is_empty() {
        let key = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
        let say = Style::default().fg(MUTED);
        let lines = vec![
            Line::from(Span::styled("No repos yet.", Style::default().fg(BODY))),
            Line::from(""),
            Line::from(vec![Span::styled("c", key), Span::styled("      clone new", say)]),
            Line::from(vec![Span::styled("C", key), Span::styled("      Azure DevOps", say)]),
            Line::from(vec![Span::styled("a", key), Span::styled("      add existing", say)]),
            Line::from(vec![Span::styled("Ctrl+O", key), Span::styled(" browse", say)]),
            Line::from(Span::styled("or click + above", Style::default().fg(FAINT))),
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
    let inner = super::scroll::vbar(
        f,
        &mut app.hits,
        inner,
        app.tree_rows.len(),
        app.tree_list.offset,
        h,
        super::hit::ScrollTarget::Repos,
    );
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
                    Span::styled(arrow, Style::default().fg(FAINT)),
                    Span::styled(name.clone(), Style::default().fg(MUTED)),
                ];
                if !context.is_empty() {
                    extra.push(Span::styled(format!("  {context}"), Style::default().fg(FAINT)));
                }
                (l, vec![Span::styled(format!(" {count}"), Style::default().fg(FAINT))])
            }
            TreeRow::Clone { entry, depth, .. } => {
                let e = &app.entries[*entry];
                let is_active = active.as_ref().is_some_and(|a| same_path(a, &e.path));
                let indent = "  ".repeat(*depth as usize);
                let marker = if is_active { "● " } else { "  " };
                let mut name_style = Style::default().fg(BODY);
                if is_active {
                    name_style = name_style.fg(REPO).add_modifier(Modifier::BOLD);
                }
                if e.missing {
                    name_style = name_style.fg(FAINT).add_modifier(Modifier::CROSSED_OUT);
                }
                let l = vec![
                    Span::raw(indent),
                    Span::styled(marker, Style::default().fg(REPO)),
                    Span::styled(e.display_name(), name_style),
                ];
                // The folder and remote names are in the tooltip.
                let spin = app.syncing(&e.path).map(|_| spin_frame(app.spinner));
                let mut right = badges(e, spin);
                if let Some(s) = e.summary.as_ref().filter(|_| !e.missing) {
                    add_branch(&l, &mut right, s.head.label(), is_active, w);
                }
                (l, right)
            }
            TreeRow::Worktree { entry, wt, depth } => {
                let e = &app.entries[*entry];
                let tree = e.summary.as_ref().and_then(|s| s.worktrees.get(*wt));
                let is_active = match (tree, &active) {
                    (Some(w), Some(a)) => same_path(&w.path, a),
                    _ => false,
                };
                let indent = "  ".repeat(*depth as usize);
                let name = tree.map(|t| t.name.clone()).unwrap_or_default();
                let branch = tree.and_then(|t| t.branch.clone()).unwrap_or_default();
                let style = if is_active {
                    Style::default().fg(REPO).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(BODY)
                };
                let l = vec![
                    Span::raw(indent),
                    Span::styled(if is_active { "● " } else { "  " }, Style::default().fg(REPO)),
                    Span::styled("⎇ ", Style::default().fg(super::TREE_DIM)),
                    Span::styled(name, style),
                ];
                let mut right = Vec::new();
                add_branch(&l, &mut right, branch, is_active, w);
                (l, right)
            }
        };
        render_row_with_extra(f, row_rect, base, left, extra, right, w);
        app.hits.add(row_rect, Hit::TreeRow(idx));
    }
}

/// Put `branch` before the badges in `right`, but only when all of it fits beside the whole name
/// in `left`: a row of cut-off names is harder to read than one without the branch, which the
/// tooltip gives. `active` brightens it for the open clone.
fn add_branch(left: &[Span], right: &mut Vec<Span<'static>>, branch: String, active: bool, width: usize) {
    const GAP: usize = 2;
    let used: usize = left.iter().chain(right.iter()).map(|s| s.content.width()).sum();
    if used + GAP + branch.width() <= width {
        right.insert(0, Span::styled(branch, Style::default().fg(if active { LOCAL } else { LOCAL_DIM })));
    }
}

/// The state of a clone, always shown whole. `spin` is the spinner glyph to show while a
/// fetch/pull/push runs against it.
fn badges(e: &crate::workspace::RepoEntry, spin: Option<&'static str>) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    if e.missing {
        out.push(Span::styled("missing", Style::default().fg(CONFLICT)));
        return out;
    }
    let Some(s) = &e.summary else {
        if e.error.is_some() {
            out.push(Span::styled("error", Style::default().fg(CONFLICT)));
        }
        return out;
    };
    if s.state != RepoOpState::Clean {
        out.push(Span::styled(
            format!(" {}", s.state.label()),
            Style::default().fg(CONFLICT).add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(spin) = spin {
        out.push(Span::styled(format!(" {spin}"), Style::default().fg(MOD)));
    }
    if s.ahead > 0 {
        out.push(Span::styled(format!(" ↑{}", s.ahead), Style::default().fg(ADD)));
    }
    if s.behind > 0 {
        out.push(Span::styled(format!(" ↓{}", s.behind), Style::default().fg(DEL)));
    }
    if s.dirty {
        out.push(Span::styled(" *", Style::default().fg(MOD).add_modifier(Modifier::BOLD)));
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
