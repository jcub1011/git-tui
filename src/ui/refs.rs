//! The Refs pane: local branches, remotes, tags, stashes, worktrees, submodules.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::hit::{Hit, Pane};
use super::repos::render_row;
use super::{DIM, pane_block, sel_style, spin_frame};
use crate::app::App;
use crate::app::branch_tree::leaf_label;
use crate::app::view::RefRow;

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Refs;
    let block = pane_block("Branches", focused);
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    app.hits.add(area, Hit::Pane(Pane::Refs));
    // A fetch/pull/push in flight: the ahead/behind counts below are about to change.
    let syncing = app.view.as_ref().and_then(|v| app.syncing(&v.path));
    let spin = spin_frame(app.spinner);
    if let Some(kind) = syncing {
        let label = format!(" {spin} {} ", kind.progress_label());
        let w = label.width() as u16;
        // Leave room for the corner and the " Branches " title.
        if area.width >= w + 14 {
            let r = Rect { x: area.x + area.width - 1 - w, y: area.y, width: w, height: 1 };
            f.render_widget(Paragraph::new(Span::styled(label, Style::default().fg(Color::Yellow))), r);
        }
    }
    let Some(v) = &mut app.view else { return };

    // Filter line.
    if v.filter_active || !v.filter.value.is_empty() {
        let fr = Rect { height: 1, ..inner };
        let (text, cur) = v.filter.view(inner.width.saturating_sub(3) as usize);
        render_row(
            f,
            fr,
            Style::default(),
            vec![
                Span::styled("/ ", Style::default().fg(Color::Yellow)),
                Span::styled(text, Style::default().fg(Color::Yellow)),
            ],
            vec![],
            inner.width as usize,
        );
        if v.filter_active && focused {
            f.set_cursor_position(Position { x: fr.x + 2 + cur as u16, y: fr.y });
        }
        inner.y += 1;
        inner.height = inner.height.saturating_sub(1);
    }

    let Some(refs) = &v.refs else {
        let msg = v.refs_error.clone().unwrap_or_else(|| "Loading…".into());
        render_row(
            f,
            Rect { height: 1, ..inner },
            Style::default(),
            vec![Span::styled(msg, Style::default().fg(DIM))],
            vec![],
            inner.width as usize,
        );
        return;
    };

    let h = inner.height as usize;
    v.refs_list.height = h;
    v.refs_list.clamp(v.ref_rows.len());
    if v.refs_list.offset + h > v.ref_rows.len() {
        v.refs_list.offset = v.ref_rows.len().saturating_sub(h);
    }
    let w = inner.width as usize;
    for (vis, idx) in (v.refs_list.offset..v.ref_rows.len()).take(h).enumerate() {
        let rect = Rect { x: inner.x, y: inner.y + vis as u16, width: inner.width, height: 1 };
        let base = if idx == v.refs_list.sel { sel_style(focused) } else { Style::default() };
        let indent = "  ".repeat(1 + v.ref_depth.get(idx).copied().unwrap_or(0) as usize);
        let (left, right): (Vec<Span>, Vec<Span>) = match &v.ref_rows[idx] {
            RefRow::Folder { key, path, count, head } => {
                let collapsed = v.collapsed.contains(key) && v.filter.value.is_empty();
                let mut right = Vec::new();
                if *head && collapsed {
                    // The checked-out branch is hidden inside.
                    right.push(Span::styled("● ", Style::default().fg(Color::Green)));
                }
                right.push(Span::styled(count.to_string(), Style::default().fg(DIM)));
                (
                    vec![
                        Span::raw(indent),
                        Span::styled(if collapsed { "▸ " } else { "▾ " }, Style::default().fg(DIM)),
                        Span::styled(
                            leaf_label(path).to_string(),
                            Style::default().fg(Color::Gray).add_modifier(Modifier::BOLD),
                        ),
                    ],
                    right,
                )
            }
            RefRow::Section(sec, n) => {
                let collapsed = v.collapsed.contains(sec.title()) && v.filter.value.is_empty();
                (
                    vec![
                        Span::styled(if collapsed { "▸ " } else { "▾ " }, Style::default().fg(DIM)),
                        Span::styled(sec.title(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
                    ],
                    vec![Span::styled(n.to_string(), Style::default().fg(DIM))],
                )
            }
            RefRow::Local(i) => {
                let b = &refs.locals[*i];
                let (mark, style) = if b.is_head {
                    ("● ", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD))
                } else {
                    ("  ", Style::default())
                };
                let mut right = Vec::new();
                if b.upstream_gone {
                    right.push(Span::styled("gone", Style::default().fg(Color::Red)));
                } else if b.upstream.is_none() {
                    right.push(Span::styled("local", Style::default().fg(DIM)));
                }
                if b.ahead > 0 {
                    right.push(Span::styled(format!(" ↑{}", b.ahead), Style::default().fg(Color::Green)));
                }
                if b.behind > 0 {
                    right.push(Span::styled(format!(" ↓{}", b.behind), Style::default().fg(Color::LightRed)));
                }
                if syncing.is_some() && b.upstream.is_some() && !b.upstream_gone {
                    right.push(Span::styled(format!(" {spin}"), Style::default().fg(DIM)));
                }
                (
                    vec![
                        Span::raw(indent),
                        Span::styled(mark, Style::default().fg(Color::Green)),
                        Span::styled(leaf_label(&b.name).to_string(), style),
                    ],
                    right,
                )
            }
            RefRow::Remote(ri) => {
                let r = &refs.remotes[*ri];
                let collapsed = v.collapsed.contains(&format!("remote:{}", r.name)) && v.filter.value.is_empty();
                (
                    vec![
                        Span::raw("  "),
                        Span::styled(if collapsed { "▸ " } else { "▾ " }, Style::default().fg(DIM)),
                        Span::styled(
                            r.name.clone(),
                            Style::default().fg(Color::LightBlue).add_modifier(Modifier::BOLD),
                        ),
                    ],
                    vec![Span::styled(r.branches.len().to_string(), Style::default().fg(DIM))],
                )
            }
            RefRow::RemoteBranch(ri, bi) => {
                let b = &refs.remotes[*ri].branches[*bi];
                let tracked = refs.locals.iter().any(|l| l.upstream.as_deref() == Some(&b.name));
                (
                    vec![
                        Span::raw(indent),
                        Span::raw("  "),
                        Span::styled(
                            leaf_label(&b.branch).to_string(),
                            Style::default().fg(if tracked { Color::LightBlue } else { Color::Gray }),
                        ),
                    ],
                    vec![],
                )
            }
            RefRow::Tag(i) => {
                let t = &refs.tags[*i];
                (
                    vec![
                        Span::raw("  "),
                        Span::styled("◆ ", Style::default().fg(Color::Yellow)),
                        Span::raw(t.name.clone()),
                    ],
                    if t.annotated { vec![Span::styled("annotated", Style::default().fg(DIM))] } else { vec![] },
                )
            }
            RefRow::Stash(i) => {
                let s = &refs.stashes[*i];
                (
                    vec![
                        Span::raw("  "),
                        Span::styled(format!("{{{}}} ", s.index), Style::default().fg(Color::Magenta)),
                        Span::raw(s.message.clone()),
                    ],
                    vec![],
                )
            }
            RefRow::Worktree(i) => {
                let wt = &refs.worktrees[*i];
                let mut right = Vec::new();
                if let Some(b) = &wt.branch {
                    right.push(Span::styled(b.clone(), Style::default().fg(DIM)));
                }
                if wt.locked {
                    right.push(Span::styled(" locked", Style::default().fg(Color::Yellow)));
                }
                if wt.prunable {
                    right.push(Span::styled(" prunable", Style::default().fg(Color::Red)));
                }
                (
                    vec![
                        Span::raw("  "),
                        Span::styled("⎇ ", Style::default().fg(Color::Cyan)),
                        Span::raw(wt.name.clone()),
                    ],
                    right,
                )
            }
            RefRow::Submodule(i) => {
                let s = &refs.submodules[*i];
                let right = if !s.initialized {
                    vec![Span::styled("not initialized", Style::default().fg(Color::Yellow))]
                } else {
                    let mut r = Vec::new();
                    if s.out_of_date {
                        r.push(Span::styled("new commits", Style::default().fg(Color::Yellow)));
                    }
                    if s.dirty {
                        r.push(Span::styled(" *", Style::default().fg(Color::Yellow)));
                    }
                    r
                };
                (
                    vec![
                        Span::raw("  "),
                        Span::styled("▣ ", Style::default().fg(Color::Cyan)),
                        // Just the name; the full path is in the tooltip.
                        Span::raw(leaf_label(&s.path).to_string()),
                    ],
                    right,
                )
            }
        };
        render_row(f, rect, base, left, right, w);
        app.hits.add(rect, Hit::RefRow(idx));
    }
}
