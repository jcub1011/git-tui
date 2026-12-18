//! Incremental commit-graph lane layout.
//!
//! Commits are fed in topological order (children before parents). Each lane is a column that
//! "expects" a particular commit next. Every commit renders as a single text row: two cells per
//! lane (a glyph and a horizontal connector), so the graph stays compact and can be extended
//! page by page without re-laying out what was already drawn.

use git2::Oid;

pub const NO_COLOR: u8 = u8::MAX;
pub const PALETTE_SIZE: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub color: u8,
}

const BLANK: Cell = Cell { ch: ' ', color: NO_COLOR };

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphRow {
    /// Lane the commit sits in.
    pub col: usize,
    /// Two cells per lane: glyph, then connector to the next lane.
    pub cells: Vec<Cell>,
}

impl GraphRow {
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.cells.iter().map(|c| c.ch).collect::<String>().trim_end().to_string()
    }
}

#[derive(Debug, Default, Clone)]
pub struct GraphBuilder {
    lanes: Vec<Option<Oid>>,
    colors: Vec<u8>,
    next_color: u8,
}

impl GraphBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocate a lane that was empty before this row (so glyphs never collide).
    fn alloc(&mut self, before: &[Option<Oid>]) -> usize {
        let free =
            (0..self.lanes.len()).find(|&i| self.lanes[i].is_none() && before.get(i).copied().flatten().is_none());
        let idx = match free {
            Some(i) => i,
            None => {
                self.lanes.push(None);
                self.colors.push(NO_COLOR);
                self.lanes.len() - 1
            }
        };
        self.colors[idx] = self.next_color;
        self.next_color = (self.next_color + 1) % PALETTE_SIZE;
        idx
    }

    pub fn push(&mut self, oid: Oid, parents: &[Oid]) -> GraphRow {
        let before = self.lanes.clone();
        let colors_before = self.colors.clone();

        let matching: Vec<usize> = (0..self.lanes.len()).filter(|&i| self.lanes[i] == Some(oid)).collect();
        let col = match matching.first() {
            Some(&c) => c,
            None => self.alloc(&before),
        };
        let merging: Vec<usize> = matching.iter().skip(1).copied().collect();
        for &j in &merging {
            self.lanes[j] = None;
        }
        self.lanes[col] = parents.first().copied();

        let mut branch_out = Vec::new();
        let mut joins = Vec::new();
        for p in parents.iter().skip(1) {
            if let Some(k) = (0..self.lanes.len()).find(|&k| k != col && self.lanes[k] == Some(*p)) {
                joins.push(k);
            } else {
                let k = self.alloc(&before);
                self.lanes[k] = Some(*p);
                branch_out.push(k);
            }
        }

        let n = before.len().max(self.lanes.len());
        let mut cells = vec![BLANK; n * 2];
        let color_of = |i: usize, use_before: bool| -> u8 {
            if use_before { colors_before.get(i).copied().unwrap_or(NO_COLOR) } else { self.colors[i] }
        };

        // Pass-through lanes.
        for i in 0..n {
            let was = before.get(i).copied().flatten().is_some();
            let is = self.lanes.get(i).copied().flatten().is_some();
            if i != col && was && is {
                cells[i * 2] = Cell { ch: '│', color: color_of(i, false) };
            }
        }

        // Specials: (lane, glyph, color), sorted farthest-first so nearer connectors win.
        let mut specials: Vec<(usize, char, u8)> = Vec::new();
        for &j in &merging {
            specials.push((j, if j > col { '╯' } else { '╰' }, color_of(j, true)));
        }
        for &k in &branch_out {
            specials.push((k, if k > col { '╮' } else { '╭' }, color_of(k, false)));
        }
        for &k in &joins {
            specials.push((k, if k > col { '┤' } else { '├' }, color_of(k, false)));
        }
        specials.sort_by_key(|s| std::cmp::Reverse(s.0.abs_diff(col)));
        for &(k, ch, color) in &specials {
            let (lo, hi) = if k > col { (col, k) } else { (k, col) };
            for i in lo..hi {
                cells[i * 2 + 1] = Cell { ch: '─', color };
                if i > lo && cells[i * 2].ch == '│' {
                    cells[i * 2] = Cell { ch: '┼', color: cells[i * 2].color };
                }
            }
            cells[k * 2] = Cell { ch, color };
        }

        let commit_ch = if parents.len() > 1 { '◉' } else { '●' };
        cells[col * 2] = Cell { ch: commit_ch, color: self.colors[col] };

        while self.lanes.last() == Some(&None) {
            self.lanes.pop();
            self.colors.pop();
        }
        GraphRow { col, cells }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(n: u8) -> Oid {
        Oid::from_bytes(&[n; 20]).unwrap()
    }

    fn layout(commits: &[(u8, &[u8])]) -> Vec<String> {
        let mut g = GraphBuilder::new();
        commits
            .iter()
            .map(|(c, ps)| {
                let ps: Vec<Oid> = ps.iter().map(|p| oid(*p)).collect();
                g.push(oid(*c), &ps).text()
            })
            .collect()
    }

    #[test]
    fn linear_history_stays_in_one_lane() {
        let rows = layout(&[(3, &[2]), (2, &[1]), (1, &[])]);
        assert_eq!(rows, vec!["●", "●", "●"]);
    }

    #[test]
    fn branch_and_merge() {
        // 4 = merge(3, 2); 3 -> 1; 2 -> 1; 1 root
        let rows = layout(&[(4, &[3, 2]), (3, &[1]), (2, &[1]), (1, &[])]);
        assert_eq!(rows, vec!["◉─╮", "● │", "│ ●", "●─╯"]);
    }

    #[test]
    fn two_tips_sharing_a_parent() {
        // Tips 3 and 2 both have parent 1.
        let rows = layout(&[(3, &[1]), (2, &[1]), (1, &[])]);
        assert_eq!(rows, vec!["●", "│ ●", "●─╯"]);
    }

    #[test]
    fn octopus_merge() {
        let rows = layout(&[(5, &[4, 3, 2]), (4, &[1]), (3, &[1]), (2, &[1]), (1, &[])]);
        assert_eq!(rows[0], "◉─╮─╮");
        assert_eq!(rows[4], "●─╯─╯");
    }

    #[test]
    fn criss_cross_merge_crosses_lanes() {
        // 6 = merge(5, 4); 5 = merge(3, 2); 4 = merge(2, 3); 3 -> 1; 2 -> 1
        let rows = layout(&[(6, &[5, 4]), (5, &[3, 2]), (4, &[2, 3]), (3, &[1]), (2, &[1]), (1, &[])]);
        // Every row must contain exactly one commit glyph.
        for r in &rows {
            assert_eq!(r.chars().filter(|c| *c == '●' || *c == '◉').count(), 1, "row {r:?}");
        }
        assert!(rows.iter().any(|r| r.contains('┤') || r.contains('├')), "{rows:?}");
    }

    #[test]
    fn crossing_a_pass_through_lane() {
        // Lane 1 passes through while lane 0 merges with lane 2.
        // 9 -> 1 ; 8 = merge(7, 5) ; 7 -> 1 ; 5 -> 1
        let rows = layout(&[(9, &[1]), (8, &[7, 5]), (7, &[1]), (5, &[1]), (1, &[])]);
        assert_eq!(rows[1], "│ ◉─╮");
        assert!(rows[4].starts_with('●'));
    }
}
