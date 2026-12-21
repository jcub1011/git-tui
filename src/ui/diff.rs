//! The diff pane, with hunk and line selection for partial staging.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::hit::{Button, Hit, Pane};
use super::{
    ADD, ADD_BG, DEL, DEL_BG, Divider, Emphasis, FAINT, LOCAL, MOD, RANGE_BG, RULE, SEL_FOCUSED, SEL_UNFOCUSED, SHA,
    SURFACE, WHEN, action_style, fit_left, pane_frame, title_buttons, title_style,
};
use crate::app::App;
use crate::app::view::DiffRow;
use crate::git::read::{DiffSource, short};

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Diff;
    let Some(v) = &mut app.view else { return };
    let Some(d) = &mut v.diff else { return };
    // The source wears its color: staged is branch-green, unstaged is modified-amber, a commit
    // is its SHA in brass.
    let (src, src_color) = match &d.source {
        DiffSource::Unstaged => ("unstaged".to_string(), MOD),
        DiffSource::Staged => ("staged".to_string(), LOCAL),
        DiffSource::Commit(o) => (short(o), SHA),
    };
    let file = fit_left(&d.file, (area.width as usize / 2).max(10));
    let title = format!("{file}  {src}");
    let inner = pane_frame(
        f,
        area,
        &[
            Span::styled(file.clone(), title_style(focused)),
            Span::raw("  "),
            Span::styled(src, Style::default().fg(src_color)),
        ],
        Divider::None,
    );
    app.hits.add(Rect { y: area.y + 1, height: area.height.saturating_sub(1), ..area }, Hit::Pane(Pane::Diff));

    let stageable = d.is_stageable();
    let what = if d.anchor.is_some() {
        "Lines"
    } else if matches!(d.rows.get(d.list.sel), Some(DiffRow::Hunk(_))) {
        "Hunk"
    } else {
        "Line"
    };
    // Least important first: buttons are dropped from the front when the pane is narrow.
    let mut buttons: Vec<(String, Hit, Emphasis)> = vec![(
        format!(" {} Ignore WS ", if d.ignore_ws { "☑" } else { "☐" }),
        Hit::Button(Button::DiffWhitespace),
        Emphasis::Quiet,
    )];
    match d.source {
        DiffSource::Unstaged if stageable => {
            buttons.push((format!(" Stage {what} "), Hit::Button(Button::DiffApplyLines), Emphasis::Normal));
            if d.kind != '?' {
                buttons.push((format!(" Discard {what} "), Hit::Button(Button::DiffDiscardLines), Emphasis::Danger));
            }
        }
        DiffSource::Staged if stageable => {
            buttons.push((format!(" Unstage {what} "), Hit::Button(Button::DiffApplyLines), Emphasis::Normal))
        }
        _ => {}
    }
    buttons.push((
        if v.diff_maximized { " ⤡ ".into() } else { " ⤢ ".into() },
        Hit::Button(Button::DiffMaximize),
        Emphasis::Quiet,
    ));
    buttons.push((" ✕ ".into(), Hit::Button(Button::DiffClose), Emphasis::Quiet));
    let buttons_x = title_buttons(f, &mut app.hits, area, title.width() + 3, &buttons);
    // A rule runs from the title to the buttons, separating the diff from the panes above.
    let rule_x = area.x + title.width() as u16 + 3;
    if buttons_x > rule_x + 2 {
        f.render_widget(
            Paragraph::new("─".repeat((buttons_x - rule_x - 2) as usize)).style(Style::default().fg(RULE)),
            Rect { x: rule_x, y: area.y, width: buttons_x - rule_x - 2, height: 1 },
        );
    }

    let Some(diff) = &d.diff else {
        let msg = d.error.clone().unwrap_or_else(|| "Loading diff…".into());
        f.render_widget(Paragraph::new(Span::styled(msg, Style::default().fg(FAINT))), inner);
        return;
    };
    if diff.binary {
        f.render_widget(Paragraph::new(Span::styled("Binary file — no text diff.", Style::default().fg(FAINT))), inner);
        return;
    }
    if d.rows.is_empty() {
        let msg = if d.ignore_ws { "No changes (whitespace ignored)." } else { "No changes." };
        f.render_widget(Paragraph::new(Span::styled(msg, Style::default().fg(FAINT))), inner);
        return;
    }

    let h = inner.height as usize;
    d.list.height = h;
    d.list.clamp(d.rows.len());
    if d.list.offset + h > d.rows.len() {
        d.list.offset = d.rows.len().saturating_sub(h);
    }
    let inner =
        super::scroll::vbar(f, &mut app.hits, inner, d.rows.len(), d.list.offset, h, super::hit::ScrollTarget::Diff);
    let num_w = diff
        .hunks
        .iter()
        .map(|hk| (hk.old_start + hk.old_lines).max(hk.new_start + hk.new_lines))
        .max()
        .unwrap_or(1)
        .to_string()
        .len()
        .max(3);
    let gutter = num_w * 2 + 2;
    let text_w = (inner.width as usize).saturating_sub(gutter + 1);
    let hunk_btn = match d.source {
        DiffSource::Unstaged if stageable => Some(" Stage Hunk "),
        DiffSource::Staged if stageable => Some(" Unstage Hunk "),
        _ => None,
    };

    let mut extra_hits = Vec::new();
    for (vis, ri) in (d.list.offset..d.rows.len()).take(h).enumerate() {
        let rect = Rect { x: inner.x, y: inner.y + vis as u16, width: inner.width, height: 1 };
        let cursor = ri == d.list.sel;
        let in_range = d.in_selection(ri);
        let (line, mut style) = match d.rows[ri] {
            DiffRow::Hunk(hi) => {
                let hk = &diff.hunks[hi];
                (Line::from(Span::styled(hk.header.clone(), Style::default().fg(WHEN))), Style::default().bg(SURFACE))
            }
            DiffRow::Line(hi, li) => {
                let l = &diff.hunks[hi].lines[li];
                let num = |n: Option<u32>| n.map(|n| format!("{n:>num_w$}")).unwrap_or_else(|| " ".repeat(num_w));
                let (fg, bg) = match l.origin {
                    '+' => (ADD, Some(ADD_BG)),
                    '-' => (DEL, Some(DEL_BG)),
                    '\\' => (FAINT, None),
                    _ => (super::BODY, None),
                };
                let text = hscroll(&expand_tabs(&l.text), d.hscroll, text_w);
                let mut st = Style::default();
                if let Some(bg) = bg {
                    st = st.bg(bg);
                }
                (
                    Line::from(vec![
                        Span::styled(format!("{} {} ", num(l.old_no), num(l.new_no)), Style::default().fg(FAINT)),
                        Span::styled(l.origin.to_string(), Style::default().fg(fg).add_modifier(Modifier::BOLD)),
                        Span::styled(text, Style::default().fg(fg)),
                    ]),
                    st,
                )
            }
        };
        if in_range {
            style = style.bg(RANGE_BG);
        }
        if cursor {
            style = style.bg(if focused { SEL_FOCUSED } else { SEL_UNFOCUSED });
        }
        f.render_widget(Paragraph::new(line).style(style), rect);
        app.hits.add(rect, Hit::DiffRow(ri));
        if let (DiffRow::Hunk(hi), Some(label)) = (d.rows[ri], hunk_btn) {
            let bw = label.width() as u16;
            if inner.width > bw + 30 {
                let br = Rect { x: inner.x + inner.width - bw, y: rect.y, width: bw, height: 1 };
                f.render_widget(Paragraph::new(Span::styled(label, action_style(Emphasis::Quiet))), br);
                extra_hits.push((br, Hit::Button(Button::DiffHunk(hi))));
            }
        }
    }
    for (r, hit) in extra_hits {
        app.hits.add(r, hit);
    }
}

fn expand_tabs(s: &str) -> String {
    if !s.contains('\t') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    let mut col = 0;
    for c in s.chars() {
        if c == '\t' {
            let n = 4 - col % 4;
            out.push_str(&" ".repeat(n));
            col += n;
        } else {
            out.push(c);
            col += c.width().unwrap_or(0);
        }
    }
    out
}

/// Skip `skip` display columns, then take up to `width`.
fn hscroll(s: &str, skip: usize, width: usize) -> String {
    let mut out = String::new();
    let mut col = 0;
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if col < skip {
            col += cw;
            continue;
        }
        if used + cw > width {
            break;
        }
        out.push(c);
        used += cw;
    }
    out
}
