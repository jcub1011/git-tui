//! The History pane: commit graph, ref labels, summaries.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::hit::{Button, Column, Hit, Pane};
use super::{
    AUTHOR, BODY, Divider, Emphasis, FAINT, INK, LANE_COLORS, LOCAL, LOCAL_DIM, MOD, REMOTE, REMOTE_DIM, RULE, SHA,
    STASH, TAG, WHEN, fit, pane_frame, pane_title, rel_time, sel_style, title_buttons,
};
use crate::app::App;
use crate::app::view::RefLabel;
use crate::config::HistoryColumns;
use crate::git::graph::NO_COLOR;
use crate::git::read::short;

/// Maximum lanes drawn; wider graphs are clipped with a marker.
pub const MAX_LANES: usize = 16;
/// The message column never shrinks below this; optional columns are dropped first.
pub const MIN_MESSAGE: usize = 20;

/// Column spans (start, end exclusive), relative to the pane's left edge, in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnLayout {
    pub cols: Vec<(Column, usize, usize)>,
}

impl ColumnLayout {
    pub fn get(&self, c: Column) -> Option<(usize, usize)> {
        self.cols.iter().find(|(k, _, _)| *k == c).map(|&(_, a, b)| (a, b))
    }
    fn width(&self, c: Column) -> usize {
        self.get(c).map(|(a, b)| b - a).unwrap_or(0)
    }
}

/// Lay out the History columns: Graph | Message | SHA | Author | Date, one space between each.
/// If the message would get narrower than [`MIN_MESSAGE`], SHA, then Author, then Date are
/// hidden (for this draw only; the saved settings are untouched).
pub fn layout(width: usize, lanes: usize, cfg: &HistoryColumns) -> ColumnLayout {
    let want = if cfg.graph == 0 { lanes.max(1) * 2 } else { cfg.graph as usize };
    let graph = want.clamp(2, MAX_LANES * 2).min((width / 2).max(2));
    let mut right: Vec<(Column, usize)> = [
        (Column::Sha, cfg.show_sha, cfg.sha),
        (Column::Author, cfg.show_author, cfg.author),
        (Column::Date, cfg.show_date, cfg.date),
    ]
    .into_iter()
    .filter(|&(_, show, w)| show && w > 0)
    .map(|(c, _, w)| (c, w as usize))
    .collect();
    let used = |right: &[(Column, usize)]| graph + 1 + right.iter().map(|(_, w)| w + 1).sum::<usize>();
    while !right.is_empty() && width.saturating_sub(used(&right)) < MIN_MESSAGE {
        right.remove(0);
    }
    let msg = width.saturating_sub(used(&right));
    let mut cols = vec![(Column::Graph, 0, graph), (Column::Message, graph + 1, graph + 1 + msg)];
    let mut x = graph + 1 + msg;
    for (c, w) in right {
        cols.push((c, x + 1, x + 1 + w));
        x += w + 1;
    }
    ColumnLayout { cols }
}

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let focused = app.focus == Pane::Graph;
    let all = app.config.ui.all_branches;
    let title = "History";
    let inner = pane_frame(f, area, &pane_title(title, focused), Divider::None);
    app.hits.add(area, Hit::Pane(Pane::Graph));
    // Only the action that matters right now stands out: Pull when behind (pull before you
    // push), else Push when ahead. Pop is live only when there is a stash to pop.
    let (ahead, behind, stashes) = app
        .view
        .as_ref()
        .and_then(|v| v.refs.as_ref())
        .map(|r| {
            let (a, b) = r.current_local().map(|b| (b.ahead, b.behind)).unwrap_or((0, 0));
            (a, b, r.stashes.len())
        })
        .unwrap_or((0, 0, 0));
    let pull = if behind > 0 {
        (format!(" Pull ↓{behind} "), Emphasis::Primary(REMOTE))
    } else {
        (" Pull ".into(), Emphasis::Quiet)
    };
    let push = match (ahead > 0, behind > 0) {
        (true, false) => (format!(" Push ↑{ahead} "), Emphasis::Primary(LOCAL)),
        (true, true) => (format!(" Push ↑{ahead} "), Emphasis::Normal),
        _ => (" Push ".into(), Emphasis::Quiet),
    };
    let pop = if stashes > 0 { Emphasis::Tinted(STASH) } else { Emphasis::Disabled };
    // Least important first: buttons are dropped from the front when the pane is narrow.
    title_buttons(
        f,
        &mut app.hits,
        area,
        title.width() + 1,
        &[
            (" Pop ".into(), Hit::Button(Button::Pop), pop),
            (" Stash ".into(), Hit::Button(Button::Stash), Emphasis::Quiet),
            (" Branch ".into(), Hit::Button(Button::NewBranch), Emphasis::Quiet),
            (" Fetch ".into(), Hit::Button(Button::Fetch), Emphasis::Quiet),
            (pull.0, Hit::Button(Button::Pull), pull.1),
            (push.0, Hit::Button(Button::Push), push.1),
            (
                (if all { " All branches ▾ " } else { " HEAD only ▾ " }).into(),
                Hit::Button(Button::ToggleAllBranches),
                Emphasis::Quiet,
            ),
        ],
    );

    let Some(v) = &mut app.view else { return };

    // One row for the column header when there is room for it.
    let header = inner.height >= 3;
    let body = Rect { y: inner.y + u16::from(header), height: inner.height.saturating_sub(u16::from(header)), ..inner };
    let h = body.height as usize;
    v.graph.height = h;
    let len = v.graph_len();
    if len == 0 {
        let msg = if let Some(e) = &v.log_error {
            e.clone()
        } else if v.log_loading || !v.status_loaded {
            "Loading history…".into()
        } else {
            "No commits yet.".into()
        };
        f.render_widget(Paragraph::new(Span::styled(msg, Style::default().fg(FAINT))), inner);
        return;
    }
    v.graph.clamp(len);
    if v.graph.offset + h > len {
        v.graph.offset = len.saturating_sub(h);
    }
    // The scrollbar runs beside the rows only; the header and every column give up its column.
    let body = super::scroll::vbar(f, &mut app.hits, body, len, v.graph.offset, h, super::hit::ScrollTarget::Graph);
    let inner = Rect { width: body.width, ..inner };

    let width = inner.width as usize;
    let lanes = v.max_lanes.clamp(1, MAX_LANES);
    let cols = layout(width, lanes, &app.config.ui.history);
    let graph_w = cols.width(Column::Graph);
    let msg_w = cols.width(Column::Message);
    let mut spans_at = [None; 5];
    for &(c, a, b) in &cols.cols {
        spans_at[c.index()] = Some((inner.x + a as u16, inner.x + b as u16));
    }
    app.areas.history_cols = spans_at;
    if header {
        draw_header(f, &mut app.hits, inner, &cols);
    }
    let Some(v) = &mut app.view else { return };
    let wip = v.has_wip_row();
    let head_lane = v.graph_rows.first().map(|r| r.col).unwrap_or(0);

    for (vis, row) in (v.graph.offset..len).take(h).enumerate() {
        let rect = Rect { x: inner.x, y: body.y + vis as u16, width: inner.width, height: 1 };
        let selected = row == v.graph.sel;
        let base = if selected { sel_style(focused) } else { Style::default() };
        let mut spans: Vec<Span> = Vec::new();

        match v.graph_commit_index(row) {
            None if wip => {
                // Uncommitted changes, drawn in HEAD's lane.
                let mut g = String::new();
                for i in 0..lanes {
                    g.push_str(if i == head_lane { "◌ " } else { "  " });
                }
                let g: String = format!("{g:<graph_w$}").chars().take(graph_w).collect();
                spans.push(Span::styled(g, Style::default().fg(MOD)));
                spans.push(Span::raw(" "));
                let n = v.status.total();
                let label = fit(&format!("WIP · {n} changed file{}", if n == 1 { "" } else { "s" }), msg_w);
                spans.push(Span::styled(label, Style::default().fg(MOD).add_modifier(Modifier::ITALIC)));
            }
            None => continue,
            Some(ci) => {
                let c = &v.commits[ci];
                let gr = &v.graph_rows[ci];
                // Graph cells.
                let cells = gr.cells.len().min(graph_w);
                for cell in &gr.cells[..cells] {
                    let color = if cell.color == NO_COLOR {
                        Color::Reset
                    } else {
                        LANE_COLORS[cell.color as usize % LANE_COLORS.len()]
                    };
                    let mut st = Style::default().fg(color);
                    if matches!(cell.ch, '●' | '◉') {
                        st = st.add_modifier(Modifier::BOLD);
                    }
                    spans.push(Span::styled(cell.ch.to_string(), st));
                }
                if gr.cells.len() > graph_w {
                    spans.pop();
                    spans.push(Span::styled("›", Style::default().fg(FAINT)));
                }
                spans.push(Span::raw(" ".repeat(graph_w.saturating_sub(cells))));

                // Message column: ref labels, then the summary.
                let text_budget = msg_w;
                let mut tw = 0;
                spans.push(Span::raw(" "));
                if let Some(labels) = v.labels.get(&c.oid) {
                    for l in labels {
                        let (text, style) = label_style(l);
                        let t = format!("{text} ");
                        if tw + t.width() > text_budget.saturating_sub(10) {
                            spans.push(Span::styled("… ", Style::default().fg(FAINT)));
                            tw += 2;
                            break;
                        }
                        tw += t.width();
                        spans.push(Span::styled(text, style));
                        spans.push(Span::raw(" "));
                    }
                }
                let summary = fit(&c.summary, text_budget.saturating_sub(tw));
                tw += summary.width();
                let summary_style = if selected {
                    Style::default().fg(INK).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(BODY)
                };
                spans.push(Span::styled(summary, summary_style));
                spans.push(Span::raw(" ".repeat(text_budget.saturating_sub(tw))));
                for &(col, a, b) in &cols.cols[2..] {
                    let w = b - a;
                    let (text, style) = match col {
                        Column::Sha => (format!("{:<w$}", fit(&short(&c.oid), w)), Style::default().fg(SHA)),
                        Column::Author => (format!("{:<w$}", fit(&c.author, w)), Style::default().fg(AUTHOR)),
                        _ => (format!("{:>w$}", fit(&rel_time(c.time), w)), Style::default().fg(WHEN)),
                    };
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(text, style));
                }
            }
        }
        f.render_widget(Paragraph::new(Line::from(spans)).style(base), rect);
        app.hits.add(rect, Hit::GraphRow(row));
    }

    if v.log_loading && !v.commits.is_empty() && inner.height > 0 {
        let r = Rect {
            x: inner.x + inner.width.saturating_sub(12),
            y: inner.y + inner.height - 1,
            width: 12.min(inner.width),
            height: 1,
        };
        f.render_widget(Paragraph::new(Span::styled(" loading… ", Style::default().fg(FAINT))), r);
    }
}

/// Column titles, with a draggable divider at each resizable edge.
fn draw_header(f: &mut Frame, hits: &mut super::hit::HitMap, inner: Rect, cols: &ColumnLayout) {
    let y = inner.y;
    let style = Style::default().fg(FAINT);
    f.render_widget(Paragraph::new("").style(style), Rect { height: 1, ..inner });
    for &(c, a, b) in &cols.cols {
        let r = Rect { x: inner.x + a as u16, y, width: (b - a) as u16, height: 1 };
        // A clipped title ("G…") reads worse than none; the tooltip names the column anyway.
        let title = if c.title().width() <= b - a { c.title() } else { "" };
        let text = if c == Column::Date { format!("{title:>w$}", w = b - a) } else { title.to_string() };
        f.render_widget(Paragraph::new(Span::styled(text, style)), r);
        hits.add(r, Hit::ColumnHeader(c));
    }
    // A divider sits in the gap before each column after Graph. Graph's own right edge resizes
    // Graph; each right-hand column resizes from its left edge. Message has no handle.
    for &(c, a, _) in &cols.cols[1..] {
        let x = inner.x + a as u16 - 1;
        let handle = match c {
            Column::Message => Column::Graph,
            other => other,
        };
        let r = Rect { x, y, width: 1, height: 1 };
        f.render_widget(Paragraph::new(Span::styled("│", style.fg(RULE))), r);
        hits.add(r, Hit::ColumnDivider(handle));
    }
}

fn label_style(l: &RefLabel) -> (String, Style) {
    match l {
        RefLabel::Head(n) => {
            (format!("[{n}]"), Style::default().fg(super::rgb(0x10131A)).bg(LOCAL).add_modifier(Modifier::BOLD))
        }
        RefLabel::Local(n) => (format!("[{n}]"), Style::default().fg(LOCAL_DIM)),
        RefLabel::Remote(n) => (format!("[{n}]"), Style::default().fg(REMOTE_DIM)),
        RefLabel::Tag(n) => (format!("<{n}>"), Style::default().fg(TAG)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(l: &ColumnLayout) -> Vec<(Column, usize, usize)> {
        l.cols.clone()
    }

    #[test]
    fn columns_tile_the_width_with_single_gaps() {
        let cfg = HistoryColumns::default();
        let l = layout(100, 3, &cfg);
        assert_eq!(
            spans(&l),
            vec![
                (Column::Graph, 0, 6),
                (Column::Message, 7, 65),
                (Column::Sha, 66, 74),
                (Column::Author, 75, 89),
                (Column::Date, 90, 100),
            ]
        );
    }

    #[test]
    fn fixed_graph_width_clips_and_hidden_columns_give_space_to_the_message() {
        let cfg = HistoryColumns { graph: 4, show_sha: false, author: 20, ..Default::default() };
        let l = layout(80, 9, &cfg);
        assert_eq!(l.get(Column::Graph), Some((0, 4)));
        assert_eq!(l.get(Column::Sha), None);
        assert_eq!(l.get(Column::Author).map(|(a, b)| b - a), Some(20));
        assert_eq!(l.get(Column::Message), Some((5, 80 - 20 - 1 - 10 - 1)));
    }

    #[test]
    fn narrow_panes_drop_sha_then_author_then_date() {
        let cfg = HistoryColumns::default();
        let have = |w| layout(w, 1, &cfg).cols.iter().map(|c| c.0).collect::<Vec<_>>();
        assert_eq!(have(70), vec![Column::Graph, Column::Message, Column::Sha, Column::Author, Column::Date]);
        assert_eq!(have(55), vec![Column::Graph, Column::Message, Column::Author, Column::Date]);
        assert_eq!(have(40), vec![Column::Graph, Column::Message, Column::Date]);
        assert_eq!(have(25), vec![Column::Graph, Column::Message]);
        assert!(layout(25, 1, &cfg).get(Column::Message).unwrap().1 <= 25);
    }
}
