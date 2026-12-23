//! Rendering for modal dialogs.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::hit::{Hit, ModalHit, TextArea};
use super::{ACCENT, DIM, Emphasis, SEL_FOCUSED, SURFACE, action_style, fit};
use crate::app::App;
use crate::app::modal::{AzureFocus, AzurePicker, FieldKind, Modal};

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    if app.modals.is_empty() {
        return;
    }
    app.hits.add(area, Hit::Backdrop);
    let spinner = app.spinner;
    let n = app.modals.len();
    for i in 0..n {
        let top = i == n - 1;
        // Temporarily take the modal so we can borrow app.hits mutably.
        let mut m = std::mem::replace(&mut app.modals[i], Modal::Help { offset: 0 });
        match &mut m {
            Modal::Menu(menu) => draw_menu(f, app, area, menu),
            Modal::Form(form) => draw_form(f, app, area, form, top),
            Modal::Confirm(c) => draw_confirm(f, app, area, c, top),
            Modal::Log(lv) => draw_log(f, app, area, lv, spinner),
            Modal::Import(imp) => draw_import(f, app, area, imp),
            Modal::Azure(az) => draw_azure(f, app, area, az, top, spinner),
            Modal::Help { offset } => draw_help(f, app, area, offset),
        }
        app.modals[i] = m;
    }
}

fn frame_block(title: &str, danger: bool) -> Block<'static> {
    let color = if danger { super::DEL } else { ACCENT };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .title(Span::styled(format!(" {title} "), Style::default().fg(color).add_modifier(Modifier::BOLD)))
        .style(Style::default().bg(SURFACE).fg(super::BODY))
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2)).max(10.min(area.width));
    let h = h.min(area.height.saturating_sub(2)).max(3.min(area.height));
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

/// Draw OK/Cancel style buttons right-aligned on row `y` of `r`.
fn buttons(f: &mut Frame, app: &mut App, r: Rect, y: u16, items: &[(String, ModalHit, Style)]) {
    let total: u16 = items.iter().map(|(l, _, _)| l.width() as u16 + 2).sum();
    let mut x = (r.x + r.width).saturating_sub(total + 1).max(r.x + 1);
    for (label, hit, style) in items {
        let w = label.width() as u16;
        let br = Rect { x, y, width: w, height: 1 };
        f.render_widget(Paragraph::new(Span::styled(label.clone(), *style)), br);
        app.hits.add(br, Hit::Modal(*hit));
        x += w + 2;
    }
}

fn primary(danger: bool, enabled: bool) -> Style {
    if !enabled {
        return action_style(Emphasis::Disabled).bg(super::CHIP_BG);
    }
    if danger { action_style(Emphasis::Primary(super::DEL)) } else { action_style(Emphasis::Primary(ACCENT)) }
}

fn draw_menu(f: &mut Frame, app: &mut App, area: Rect, menu: &mut crate::app::modal::Menu) {
    let w = menu.items.iter().map(|i| i.label.width()).max().unwrap_or(10).max(menu.title.width().min(50)) as u16 + 4;
    let w = w.min(area.width.saturating_sub(2));
    let h = (menu.items.len() as u16 + 2).min(area.height.saturating_sub(1));
    let x = menu.x.min(area.x + area.width.saturating_sub(w));
    let y = if menu.y + h > area.y + area.height { area.y + area.height.saturating_sub(h) } else { menu.y };
    let r = Rect { x, y, width: w, height: h };
    f.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .title(Span::styled(fit(&menu.title, w.saturating_sub(4) as usize), Style::default().fg(super::MUTED)))
        .style(Style::default().bg(SURFACE).fg(super::BODY));
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.hits.add(r, Hit::Modal(ModalHit::Body));
    for (i, item) in menu.items.iter().enumerate().take(inner.height as usize) {
        let row = Rect { x: inner.x, y: inner.y + i as u16, width: inner.width, height: 1 };
        if item.action.is_none() {
            f.render_widget(
                Paragraph::new(Span::styled("─".repeat(inner.width as usize), Style::default().fg(DIM))),
                row,
            );
            continue;
        }
        let mut st = if item.danger { Style::default().fg(super::DEL) } else { Style::default() };
        if i == menu.sel {
            st = st.bg(SEL_FOCUSED).add_modifier(Modifier::BOLD);
        }
        f.render_widget(
            Paragraph::new(format!(" {}", fit(&item.label, inner.width.saturating_sub(1) as usize))).style(st),
            row,
        );
        app.hits.add(row, Hit::Modal(ModalHit::Item(i)));
    }
}

fn draw_form(f: &mut Frame, app: &mut App, area: Rect, form: &mut crate::app::modal::Form, top: bool) {
    let visible = form.fields.iter().filter(|fl| !fl.hidden);
    let field_rows: u16 = visible.map(|fl| if fl.kind == FieldKind::Check { 2 } else { 3 }).sum::<u16>();
    let extra = u16::from(form.hint.is_some()) * 2 + u16::from(form.error.is_some()) * 2;
    let r = centered(area, 76, field_rows + extra + 4);
    f.render_widget(Clear, r);
    let block = frame_block(&form.title, false);
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.hits.add(r, Hit::Modal(ModalHit::Body));

    let mut y = inner.y;
    let bottom = inner.y + inner.height;
    // Where the open dropdown's field input sits, to draw the list over everything after it.
    let mut dropdown_anchor: Option<Rect> = None;
    for (i, field) in form.fields.iter().enumerate() {
        if field.hidden {
            continue;
        }
        if y >= bottom.saturating_sub(1) {
            break;
        }
        let focused = i == form.focus && !field.disabled;
        let label_style = if field.disabled {
            Style::default().fg(DIM)
        } else if focused {
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(super::MUTED)
        };
        match field.kind {
            FieldKind::Check => {
                let row = Rect { x: inner.x + 1, y, width: inner.width.saturating_sub(2), height: 1 };
                let mark = if field.checked { "☑" } else { "☐" };
                f.render_widget(Paragraph::new(Span::styled(format!("{mark} {}", field.label), label_style)), row);
                app.hits.add(row, Hit::Modal(ModalHit::Field(i)));
                y += 2;
            }
            _ => {
                let lr = Rect { x: inner.x + 1, y, width: inner.width.saturating_sub(2), height: 1 };
                f.render_widget(Paragraph::new(Span::styled(field.label.clone(), label_style)), lr);
                // Registered after the field's own hit area below, so it wins.
                let browse = field.browse.map(|b| {
                    let label = b.label();
                    let w = label.width() as u16;
                    (Rect { x: (lr.x + lr.width).saturating_sub(w), y, width: w, height: 1 }, label)
                });
                let full = Rect { x: inner.x + 1, y: y + 1, width: inner.width.saturating_sub(2), height: 1 };
                let combo = field.kind == FieldKind::Combo;
                // A combo field keeps its last three cells for the ▾ button.
                let ir = if combo { Rect { width: full.width.saturating_sub(3), ..full } } else { full };
                let (text, cur) = field.input.view(ir.width.saturating_sub(1) as usize);
                let st = if field.disabled {
                    Style::default().fg(DIM)
                } else {
                    Style::default().bg(if focused { super::CHIP_BG } else { super::SEL_UNFOCUSED })
                };
                f.render_widget(Paragraph::new(text).style(st), ir);
                if focused && top {
                    f.set_cursor_position(Position { x: ir.x + cur as u16, y: ir.y });
                }
                app.hits.add(Rect { height: 2, ..lr }, Hit::Modal(ModalHit::Field(i)));
                if combo {
                    let open = form.dropdown.is_some_and(|d| d.field == i);
                    let tr = Rect { x: ir.x + ir.width, y: ir.y, width: 3, height: 1 };
                    let st = if open { action_style(Emphasis::Tinted(ACCENT)) } else { action_style(Emphasis::Normal) };
                    f.render_widget(Paragraph::new(Span::styled(if open { " ▴ " } else { " ▾ " }, st)), tr);
                    app.hits.add(tr, Hit::Modal(ModalHit::DropToggle(i)));
                    if open {
                        dropdown_anchor = Some(full);
                    }
                }
                if let Some((br, label)) = browse {
                    f.render_widget(Paragraph::new(Span::styled(label, action_style(Emphasis::Normal))), br);
                    app.hits.add(br, Hit::Modal(ModalHit::Browse(i)));
                }
                y += 3;
            }
        }
    }
    if let Some(hint) = &form.hint {
        let hr = Rect {
            x: inner.x + 1,
            y,
            width: inner.width.saturating_sub(2),
            height: 2.min(bottom.saturating_sub(y + 1)),
        };
        f.render_widget(
            Paragraph::new(Span::styled(hint.clone(), Style::default().fg(DIM))).wrap(Wrap { trim: true }),
            hr,
        );
        y += 2;
    }
    if let Some(err) = &form.error {
        let er = Rect {
            x: inner.x + 1,
            y,
            width: inner.width.saturating_sub(2),
            height: 2.min(bottom.saturating_sub(y + 1)),
        };
        f.render_widget(
            Paragraph::new(Span::styled(err.clone(), Style::default().fg(super::DEL))).wrap(Wrap { trim: true }),
            er,
        );
    }
    let by = inner.y + inner.height.saturating_sub(1);
    buttons(
        f,
        app,
        inner,
        by,
        &[
            (format!(" {} ", form.ok_label), ModalHit::Ok, primary(false, true)),
            (" Cancel ".into(), ModalHit::Cancel, action_style(Emphasis::Normal)),
        ],
    );
    if let (Some(anchor), Some(d)) = (dropdown_anchor, form.dropdown) {
        draw_dropdown(f, app, area, anchor, form, d);
    }
}

/// The open suggestion list of a combo field, drawn over the form under (or above) `anchor`.
fn draw_dropdown(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    anchor: Rect,
    form: &crate::app::modal::Form,
    d: crate::app::modal::Dropdown,
) {
    use crate::app::modal::DROPDOWN_ROWS;
    let options = form.filtered_options(d.field);
    let note = form.fields[d.field]
        .options_note
        .clone()
        .or_else(|| options.is_empty().then(|| "No suggestions · type any value".to_string()));
    let shown = options.len().saturating_sub(d.scroll).min(DROPDOWN_ROWS);
    let rows = shown + usize::from(note.is_some());
    let h = rows as u16 + 2;
    let below = area.y + area.height - (anchor.y + 1);
    let y = if h <= below { anchor.y + 1 } else { anchor.y.saturating_sub(h).max(area.y) };
    let r = Rect { x: anchor.x, y, width: anchor.width, height: h.min(area.height) };
    f.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(SURFACE).fg(super::BODY));
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.hits.add(r, Hit::Modal(ModalHit::Body));
    let w = inner.width.saturating_sub(1) as usize;
    for (row, (n, opt)) in options.iter().enumerate().skip(d.scroll).take(shown).enumerate() {
        let rr = Rect { x: inner.x, y: inner.y + row as u16, width: inner.width, height: 1 };
        let st =
            if n == d.sel { Style::default().bg(SEL_FOCUSED).add_modifier(Modifier::BOLD) } else { Style::default() };
        f.render_widget(Paragraph::new(format!(" {}", fit(opt, w))).style(st), rr);
        app.hits.add(rr, Hit::Modal(ModalHit::Option(n)));
    }
    if let Some(note) = note {
        let rr = Rect { x: inner.x, y: inner.y + shown as u16, width: inner.width, height: 1 };
        f.render_widget(Paragraph::new(Span::styled(format!(" {}", fit(&note, w)), Style::default().fg(DIM))), rr);
    }
}

fn draw_confirm(f: &mut Frame, app: &mut App, area: Rect, c: &mut crate::app::modal::Confirm, top: bool) {
    let w = 72u16;
    let text_w = w.saturating_sub(4) as usize;
    let body_h: u16 = c.lines.iter().map(|l| (l.width().max(1).div_ceil(text_w)) as u16).sum();
    let r = centered(area, w, body_h + 4 + if c.require.is_some() { 2 } else { 0 });
    f.render_widget(Clear, r);
    let block = frame_block(&c.title, c.danger);
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.hits.add(r, Hit::Modal(ModalHit::Body));
    let lines: Vec<Line> = c
        .lines
        .iter()
        .map(|l| {
            let st = if l.starts_with('⚠') {
                Style::default().fg(super::MOD).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            Line::from(Span::styled(l.clone(), st))
        })
        .collect();
    let body = Rect {
        x: inner.x + 1,
        y: inner.y,
        width: inner.width.saturating_sub(2),
        height: body_h.min(inner.height.saturating_sub(1)),
    };
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
    if c.require.is_some() {
        let ir = Rect {
            x: inner.x + 1,
            y: body.y + body.height + 1,
            width: inner.width.saturating_sub(2).min(40),
            height: 1,
        };
        if ir.y < inner.y + inner.height.saturating_sub(1) {
            let (text, cur) = c.input.view(ir.width.saturating_sub(1) as usize);
            f.render_widget(Paragraph::new(text).style(Style::default().bg(super::CHIP_BG)), ir);
            if top {
                f.set_cursor_position(Position { x: ir.x + cur as u16, y: ir.y });
            }
        }
    }
    let by = inner.y + inner.height.saturating_sub(1);
    let ok = c.satisfied();
    buttons(
        f,
        app,
        inner,
        by,
        &[
            (format!(" {} ", c.ok_label), ModalHit::Ok, primary(c.danger, ok)),
            (format!(" {} ", c.cancel_label), ModalHit::Cancel, action_style(Emphasis::Normal)),
        ],
    );
}

fn draw_log(f: &mut Frame, app: &mut App, area: Rect, lv: &mut crate::app::modal::LogView, spinner: usize) {
    let r = centered(area, area.width.saturating_sub(8).min(120), area.height.saturating_sub(6).min(30));
    f.render_widget(Clear, r);
    let status = match lv.done {
        None => format!("{} running", super::spin_frame(spinner)),
        Some(true) => "✓ done".into(),
        Some(false) => "✗ failed".into(),
    };
    let block = frame_block(&format!("{} — {status}", lv.title), lv.done == Some(false));
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.hits.add(r, Hit::Modal(ModalHit::Body));
    let h = inner.height.saturating_sub(1) as usize;
    lv.height = h;
    let max = lv.lines.len().saturating_sub(h);
    if lv.follow {
        lv.offset = max;
    }
    lv.offset = lv.offset.min(max);
    // The text is inset a column on each side, so the bar fits in the right margin.
    super::scroll::vbar(
        f,
        &mut app.hits,
        Rect { height: h as u16, ..inner },
        lv.lines.len(),
        lv.offset,
        h,
        super::hit::ScrollTarget::Log,
    );
    let lines: Vec<Line> = lv
        .lines
        .iter()
        .skip(lv.offset)
        .take(h)
        .map(|l| {
            let st = if l.starts_with("$ ") || l.starts_with("── ") {
                Style::default().fg(ACCENT)
            } else if l.starts_with("! ") || l.starts_with("✗") || l.contains("error") || l.contains("fatal") {
                Style::default().fg(super::DEL)
            } else if l.starts_with('✓') {
                Style::default().fg(super::ADD)
            } else {
                Style::default()
            };
            Line::from(Span::styled(l.clone(), st))
        })
        .collect();
    let text = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), height: h as u16, ..inner };
    f.render_widget(Paragraph::new(lines), text);
    app.hits.add(text, Hit::Text(TextArea::Log));
    let by = inner.y + inner.height.saturating_sub(1);
    let hint = if lv.done.is_none() {
        "c copies · Esc hides this window; the command keeps running"
    } else {
        "c copies everything · Esc to close"
    };
    f.render_widget(
        Paragraph::new(Span::styled(hint, Style::default().fg(DIM))),
        Rect { x: inner.x + 1, y: by, width: inner.width.saturating_sub(20), height: 1 },
    );
    buttons(
        f,
        app,
        inner,
        by,
        &[
            (" Copy ".into(), ModalHit::Extra, action_style(Emphasis::Normal)),
            (" Close ".into(), ModalHit::Ok, action_style(Emphasis::Normal)),
        ],
    );
}

fn draw_import(f: &mut Frame, app: &mut App, area: Rect, imp: &mut crate::app::modal::Import) {
    let r = centered(area, 90, area.height.saturating_sub(6).min(30));
    f.render_widget(Clear, r);
    let block = frame_block(&format!("Import Repos From {}", imp.root.display()), false);
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.hits.add(r, Hit::Modal(ModalHit::Body));
    let h = inner.height.saturating_sub(2) as usize;
    imp.height = h;
    if imp.loading {
        f.render_widget(Paragraph::new(Span::styled(" Scanning for repositories…", Style::default().fg(DIM))), inner);
    } else if imp.items.is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled(
                " No git repositories were found (searched 3 levels deep).",
                Style::default().fg(DIM),
            )),
            inner,
        );
    } else {
        imp.offset = imp.offset.min(imp.items.len().saturating_sub(h));
        let inner = super::scroll::vbar(
            f,
            &mut app.hits,
            Rect { height: h as u16, ..inner },
            imp.items.len(),
            imp.offset,
            h,
            super::hit::ScrollTarget::Import,
        );
        for (vis, i) in (imp.offset..imp.items.len()).take(h).enumerate() {
            let it = &imp.items[i];
            let row = Rect { x: inner.x, y: inner.y + vis as u16, width: inner.width, height: 1 };
            let rel = it
                .path
                .strip_prefix(&imp.root)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| it.path.display().to_string());
            let (mark, st) = if it.already {
                ("☑", Style::default().fg(DIM))
            } else if it.checked {
                ("☑", Style::default())
            } else {
                ("☐", Style::default().fg(super::MUTED))
            };
            let suffix = if it.already { "  (already added)" } else { "" };
            let mut style = st;
            if i == imp.sel {
                style = style.bg(SEL_FOCUSED);
            }
            f.render_widget(Paragraph::new(format!(" {mark} {rel}{suffix}")).style(style), row);
            app.hits.add(row, Hit::Modal(ModalHit::Item(i)));
        }
    }
    let n = imp.items.iter().filter(|i| i.checked && !i.already).count();
    let by = inner.y + inner.height.saturating_sub(1);
    f.render_widget(
        Paragraph::new(Span::styled("Space toggles · a toggles all", Style::default().fg(DIM))),
        Rect { x: inner.x + 1, y: by, width: inner.width.saturating_sub(2), height: 1 },
    );
    buttons(
        f,
        app,
        inner,
        by,
        &[
            (format!(" Import {n} "), ModalHit::Ok, primary(false, n > 0 && !imp.loading)),
            (" Toggle All ".into(), ModalHit::Extra, action_style(Emphasis::Normal)),
            (" Cancel ".into(), ModalHit::Cancel, action_style(Emphasis::Normal)),
        ],
    );
}

fn draw_azure(f: &mut Frame, app: &mut App, area: Rect, az: &mut AzurePicker, top: bool, spinner: usize) {
    let r = centered(area, area.width.saturating_sub(8).min(110), area.height.saturating_sub(4).min(34));
    f.render_widget(Clear, r);
    let block = frame_block("Clone From Azure DevOps", false);
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.hits.add(r, Hit::Modal(ModalHit::Body));
    let x = inner.x + 1;
    let w = inner.width.saturating_sub(2);
    let label_style = |on: bool| {
        if on { Style::default().fg(ACCENT).add_modifier(Modifier::BOLD) } else { Style::default().fg(super::MUTED) }
    };
    let input_bg = |on: bool| Style::default().bg(if on { super::CHIP_BG } else { super::SEL_UNFOCUSED });

    // Row 0: organization input, then known organizations as chips.
    let y0 = inner.y;
    let org_on = az.focus == AzureFocus::Org;
    f.render_widget(
        Paragraph::new(Span::styled("Organization", label_style(org_on))),
        Rect { x, y: y0, width: 13, height: 1 },
    );
    let ir = Rect { x: x + 14, y: y0, width: 28.min(w.saturating_sub(14)), height: 1 };
    let (text, cur) = az.org.view(ir.width.saturating_sub(1) as usize);
    f.render_widget(Paragraph::new(text).style(input_bg(org_on)), ir);
    app.hits.add(Rect { x, y: y0, width: ir.x + ir.width - x, height: 1 }, Hit::Modal(ModalHit::Field(0)));
    if top && org_on {
        f.set_cursor_position(Position { x: ir.x + cur as u16, y: y0 });
    }
    let mut cx = ir.x + ir.width + 2;
    for (i, org) in az.orgs.iter().enumerate() {
        let label = format!(" {org} ");
        let cw = label.width() as u16;
        if cx + cw > x + w {
            break;
        }
        let current = az.loaded.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(org));
        let st = if current { Style::default().fg(super::SURFACE).bg(ACCENT) } else { action_style(Emphasis::Normal) };
        let cr = Rect { x: cx, y: y0, width: cw, height: 1 };
        f.render_widget(Paragraph::new(Span::styled(label, st)), cr);
        app.hits.add(cr, Hit::Modal(ModalHit::Chip(i)));
        cx += cw + 1;
    }

    // Row 2: filter input and match count.
    let y2 = y0 + 2;
    let filter_on = az.focus == AzureFocus::Filter;
    let count = if az.loaded.is_some() { format!("{} of {}", az.rows.len(), az.repos.len()) } else { String::new() };
    f.render_widget(
        Paragraph::new(Span::styled("Filter", label_style(filter_on))),
        Rect { x, y: y2, width: 13, height: 1 },
    );
    let fr = Rect { x: x + 14, y: y2, width: w.saturating_sub(14 + count.width() as u16 + 2), height: 1 };
    let (text, cur) = az.filter.view(fr.width.saturating_sub(1) as usize);
    f.render_widget(Paragraph::new(text).style(input_bg(filter_on)), fr);
    app.hits.add(Rect { x, y: y2, width: fr.x + fr.width - x, height: 1 }, Hit::Modal(ModalHit::Field(1)));
    if top && filter_on {
        f.set_cursor_position(Position { x: fr.x + cur as u16, y: y2 });
    }
    f.render_widget(
        Paragraph::new(Span::styled(count.clone(), Style::default().fg(DIM))),
        Rect { x: (x + w).saturating_sub(count.width() as u16), y: y2, width: count.width() as u16, height: 1 },
    );

    // Rows 4..: the repository list (or status), then a status line and the buttons.
    let list_top = y2 + 2;
    let by = inner.y + inner.height.saturating_sub(1);
    let status_y = by.saturating_sub(1);
    let list = Rect { x: inner.x, y: list_top, width: inner.width, height: status_y.saturating_sub(list_top + 1) };
    az.list.height = list.height as usize;
    let spin = super::spin_frame(spinner);
    if let Some(org) = &az.loading {
        let lines = vec![
            Line::from(Span::styled(
                format!(" {spin} Signing in and listing repositories in {org}…"),
                Style::default().fg(super::MOD),
            )),
            Line::from(Span::styled(
                "   Uses AZURE_DEVOPS_EXT_PAT, then Git Credential Manager (it may show its sign-in window), then the Azure CLI.",
                Style::default().fg(DIM),
            )),
        ];
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), list);
    } else if let Some(err) = &az.error {
        f.render_widget(
            Paragraph::new(Span::styled(format!(" {err}"), Style::default().fg(super::DEL))).wrap(Wrap { trim: false }),
            list,
        );
    } else if az.loaded.is_none() {
        f.render_widget(
            Paragraph::new(Span::styled(
                " Enter an organization (name or https://dev.azure.com/<org>) and press Enter.",
                Style::default().fg(DIM),
            )),
            list,
        );
    } else if az.rows.is_empty() {
        f.render_widget(Paragraph::new(Span::styled(" No repositories match.", Style::default().fg(DIM))), list);
    } else {
        az.list.clamp(az.rows.len());
        let max_off = az.rows.len().saturating_sub(list.height as usize);
        az.list.offset = az.list.offset.min(max_off);
        let list = super::scroll::vbar(
            f,
            &mut app.hits,
            list,
            az.rows.len(),
            az.list.offset,
            list.height as usize,
            super::hit::ScrollTarget::Azure,
        );
        let proj_w = az.rows.iter().map(|&i| az.repos[i].project.width()).max().unwrap_or(0).min(32);
        for (vis, ri) in (az.list.offset..az.rows.len()).take(list.height as usize).enumerate() {
            let repo = &az.repos[az.rows[ri]];
            let clones = az.clones[az.rows[ri]];
            let row = Rect { x: list.x, y: list.y + vis as u16, width: list.width, height: 1 };
            let right = format!(
                "{}{:>9} ",
                match clones {
                    0 => String::new(),
                    1 => "● 1 clone  ".into(),
                    n => format!("● {n} clones  "),
                },
                human_size(repo.size)
            );
            let name_w = (row.width as usize).saturating_sub(proj_w + 4 + right.width());
            let selected = ri == az.list.sel;
            let base = if selected { Style::default().bg(SEL_FOCUSED) } else { Style::default() };
            let line = Line::from(vec![
                Span::styled(format!(" {:<proj_w$}", fit(&repo.project, proj_w)), base.fg(DIM)),
                Span::styled("  ", base),
                Span::styled(
                    format!("{:<name_w$}", fit(&repo.name, name_w)),
                    if selected { base.add_modifier(Modifier::BOLD) } else { base },
                ),
                Span::styled(right, base.fg(if clones > 0 { super::ADD } else { DIM })),
            ]);
            f.render_widget(Paragraph::new(line).style(base), row);
            app.hits.add(row, Hit::Modal(ModalHit::Item(ri)));
        }
    }

    let status = match (&az.loaded, az.auth) {
        (Some(org), Some(auth)) if az.loading.is_none() => format!("{org} · signed in with {auth}"),
        _ => String::new(),
    };
    f.render_widget(
        Paragraph::new(Span::styled(status, Style::default().fg(DIM))),
        Rect { x, y: status_y, width: w, height: 1 },
    );
    f.render_widget(
        Paragraph::new(Span::styled(
            "Type to filter · ↑↓ select · Enter clones · Tab organization · Ctrl+R reload",
            Style::default().fg(DIM),
        )),
        Rect { x, y: by, width: w.saturating_sub(34), height: 1 },
    );
    let can_clone = az.loading.is_none() && az.selected().is_some();
    buttons(
        f,
        app,
        inner,
        by,
        &[
            (" Clone… ".into(), ModalHit::Ok, primary(false, can_clone)),
            (" Reload ".into(), ModalHit::Extra, action_style(Emphasis::Normal)),
            (" Cancel ".into(), ModalHit::Cancel, action_style(Emphasis::Normal)),
        ],
    );
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    if bytes == 0 {
        return String::new();
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

const HELP: &[(&str, &str)] = &[
    ("", "GLOBAL"),
    ("Tab / Shift+Tab", "cycle panes (1–5 jump to Repos/Branches/History/Changes/Diff)"),
    ("f / p / P", "fetch all · pull · push current branch"),
    ("c", "write commit message (Ctrl+S commits, Esc leaves)"),
    ("Ctrl+G / Ctrl+Z", "in the message: generate it with AI (text there is a hint) · restore the previous text"),
    ("Shift+arrows / drag", "in the message: select (Ctrl+Shift+←/→ by word) · Ctrl+C copies · Ctrl+X cuts"),
    ("z", "maximize / restore the diff"),
    ("F2 / F3", "show/hide Repos · Branches (in a narrow window they open over the left side; Esc closes)"),
    ("F5 / Ctrl+R", "refresh everything"),
    ("L", "command log (every git command and its output)"),
    ("Ctrl+O", "in a dialog: browse for the field (folder picker, Azure DevOps repos)"),
    ("m / Menu key", "context menu for the selected row (same as right-click)"),
    ("q / Ctrl+C", "quit"),
    ("", ""),
    ("", "REPOS"),
    ("Enter", "open clone / expand group"),
    ("c / C", "clone from a URL · clone from a list of Azure DevOps repos"),
    ("a / Ctrl+O", "add existing clone (or import a folder) · same, via the folder picker"),
    ("x / D", "remove from list (keep files) · delete from disk (confirms)"),
    ("R", "set an alias for the clone or group (display name only)"),
    ("f / p / o / t", "fetch · pull · open folder · open terminal"),
    ("right-click repo", "Initialize Submodules, when it has any that are not (also offered when it is opened)"),
    ("right-click title", "Auto-Fetch Settings… sets how often repos are fetched in the background"),
    ("", ""),
    ("", "BRANCHES"),
    ("Enter", "check out branch / jump to tag / open worktree or submodule"),
    ("n / R / t", "new branch from selection · rename · new tag"),
    ("a", "add item to the current section (remote, tag, stash, worktree…)"),
    ("/", "filter branches and tags (Esc clears)"),
    ("Enter / click folder", "collapse or expand a branch folder (feature/, release/…)"),
    ("right-click Local", "Priority Branches… sets which branches are listed first"),
    ("", ""),
    ("", "HISTORY"),
    ("Enter", "show commit · a toggles all branches / HEAD only"),
    ("n / t / S / @", "branch here · tag here · stash · jump to HEAD"),
    ("right-click", "cherry-pick, revert, reset, merge, rebase, checkout"),
    ("", ""),
    ("", "CHANGES"),
    ("Enter / Space", "stage or unstage the file · collapse or expand a header or folder"),
    ("t / click header", "toggle folder tree / flat list · click a header or folder to collapse it"),
    ("s / u / S / U", "stage · unstage · stage all · unstage all"),
    ("d", "discard changes (confirms) · A toggles amend"),
    ("Shift+↑/↓ / v / drag", "select a range of files; s · u · d · Enter act on the whole selection"),
    ("Ctrl+click", "add or remove a single file from the selection"),
    ("", ""),
    ("", "DIFF"),
    ("j / k", "move · Shift+↑/↓ or v select lines · drag with the mouse"),
    ("Space / s", "stage (or unstage) the selected lines, or the hunk on a header"),
    ("H / d", "stage whole hunk · discard selected lines"),
    ("y", "copy the selected lines' code (no line numbers or +/-), or the hunk on a header"),
    ("[ / ]", "previous / next hunk · ←/→ scroll · w ignore whitespace"),
    ("Esc", "clear selection, then close the diff"),
    ("", ""),
    ("", "MOUSE"),
    ("click / double-click", "select / default action (open, check out, stage)"),
    ("drag over text", "select and copy (commit view, log, help, and the commit box, where typing replaces it)"),
    ("right-click", "context menu everywhere"),
    ("wheel", "scroll the pane under the pointer"),
    ("drag borders", "resize panes"),
    ("drag scrollbars", "scroll · click the track to jump there"),
    ("drag History │ divider", "resize columns · double-click resets · right-click shows/hides"),
    ("rest the pointer", "tooltip with details (turn off with tooltips = false in config.toml)"),
];

fn draw_help(f: &mut Frame, app: &mut App, area: Rect, offset: &mut usize) {
    let r = centered(area, 90, area.height.saturating_sub(4));
    f.render_widget(Clear, r);
    let block = frame_block("Help", false);
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.hits.add(r, Hit::Modal(ModalHit::Body));
    let h = inner.height as usize;
    *offset = (*offset).min(HELP.len().saturating_sub(h));
    let inner = super::scroll::vbar(f, &mut app.hits, inner, HELP.len(), *offset, h, super::hit::ScrollTarget::Help);
    let lines: Vec<Line> = HELP
        .iter()
        .skip(*offset)
        .take(h)
        .map(|(k, d)| {
            if k.is_empty() {
                Line::from(Span::styled(format!(" {d}"), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)))
            } else {
                Line::from(vec![
                    Span::styled(format!("   {k:<22}"), Style::default().fg(super::MOD)),
                    Span::raw(d.to_string()),
                ])
            }
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
    app.hits.add(inner, Hit::Text(TextArea::Help));
}
