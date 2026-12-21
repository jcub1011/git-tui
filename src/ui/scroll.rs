//! Vertical scrollbars that can be dragged. A bar is drawn only when the content overflows; it
//! takes the last column of the area and registers its geometry in the hit map, so the mouse
//! handler can turn a pointer row back into a scroll offset with the same math used to draw it.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::hit::{HitMap, ScrollTarget};
use super::{ACCENT, FAINT, RULE};

/// A drawn scrollbar: its track (one column wide) and the list it scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarGeom {
    pub track: Rect,
    pub total: usize,
    pub viewport: usize,
    pub offset: usize,
}

impl BarGeom {
    fn max_offset(&self) -> usize {
        self.total.saturating_sub(self.viewport)
    }

    /// Rows the thumb can move through.
    fn travel(&self) -> usize {
        self.track.height as usize - self.thumb_len()
    }

    pub fn thumb_len(&self) -> usize {
        let h = self.track.height as usize;
        let len = (h * self.viewport + self.total / 2) / self.total.max(1);
        // Leave at least one row of travel so the thumb can always be dragged.
        len.clamp(1, h.saturating_sub(1).max(1))
    }

    /// The thumb's first row, relative to the top of the track.
    pub fn thumb_start(&self) -> usize {
        let max = self.max_offset();
        if max == 0 {
            return 0;
        }
        (self.offset.min(max) * self.travel() + max / 2) / max
    }

    /// The offset that puts the thumb's row `grab` (relative to the thumb's top) at screen row `y`.
    pub fn offset_at(&self, y: u16, grab: u16) -> usize {
        let travel = self.travel();
        if travel == 0 {
            return 0;
        }
        let pos = (y as isize - self.track.y as isize - grab as isize).clamp(0, travel as isize) as usize;
        (pos * self.max_offset() + travel / 2) / travel
    }
}

/// Draw a scrollbar in the last column of `area` when `total` rows don't fit in `viewport`, and
/// return the area left for the content (narrowed by one column when a bar was drawn).
pub fn vbar(
    f: &mut Frame,
    hits: &mut HitMap,
    area: Rect,
    total: usize,
    offset: usize,
    viewport: usize,
    target: ScrollTarget,
) -> Rect {
    if total <= viewport || area.width < 2 || area.height < 2 {
        return area;
    }
    let track = Rect { x: area.x + area.width - 1, width: 1, ..area };
    let geom = BarGeom { track, total, viewport, offset };
    let (start, len) = (geom.thumb_start(), geom.thumb_len());
    let thumb = Style::default().fg(if hits.dragging_bar() == Some(target) { ACCENT } else { FAINT });
    let rail = Style::default().fg(RULE);
    let lines: Vec<Line> = (0..track.height as usize)
        .map(|i| {
            if (start..start + len).contains(&i) {
                Line::from(Span::styled("┃", thumb))
            } else {
                Line::from(Span::styled("│", rail))
            }
        })
        .collect();
    f.render_widget(Paragraph::new(lines), track);
    hits.add_bar(target, geom);
    Rect { width: area.width - 1, ..area }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geom(h: u16, total: usize, viewport: usize, offset: usize) -> BarGeom {
        BarGeom { track: Rect { x: 0, y: 10, width: 1, height: h }, total, viewport, offset }
    }

    #[test]
    fn thumb_spans_the_track_ends() {
        let g = geom(20, 100, 20, 0);
        assert_eq!(g.thumb_len(), 4);
        assert_eq!(g.thumb_start(), 0);
        let g = geom(20, 100, 20, 80);
        assert_eq!(g.thumb_start() + g.thumb_len(), 20);
    }

    #[test]
    fn offset_at_inverts_thumb_start() {
        for offset in 0..=80 {
            let g = geom(20, 100, 20, offset);
            let back = g.offset_at(g.track.y + g.thumb_start() as u16, 0);
            // A row of track covers several offsets, so the round trip lands on the same row.
            let again = BarGeom { offset: back, ..g };
            assert_eq!(again.thumb_start(), g.thumb_start(), "offset {offset}");
        }
    }

    #[test]
    fn offset_at_clamps_past_the_ends() {
        let g = geom(20, 100, 20, 0);
        assert_eq!(g.offset_at(0, 0), 0);
        assert_eq!(g.offset_at(200, 0), 80);
    }

    #[test]
    fn tiny_overflow_still_leaves_travel() {
        let g = geom(10, 11, 10, 0);
        assert_eq!(g.thumb_len(), 9);
        assert_eq!(g.offset_at(g.track.y + 1, 0), 1);
    }
}
