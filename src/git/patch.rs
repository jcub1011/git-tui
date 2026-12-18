//! Builds partial patches so individual hunks or lines can be staged, unstaged, or discarded
//! with `git apply`.
//!
//! The patch is always built from a diff the user is looking at, with a set of selected
//! `+`/`-` lines. Unselected changes are rewritten so the patch still applies cleanly:
//!
//! * **Forward** (staging an unstaged diff with `git apply --cached`): an unselected `-` line
//!   is still present in the target (the index), so it becomes context; an unselected `+`
//!   line does not exist there, so it is dropped.
//! * **Reverse** (unstaging with `git apply --cached -R`, or discarding with `git apply -R`):
//!   the patch is matched against the *new* side, so the roles flip: an unselected `+` line
//!   becomes context and an unselected `-` line is dropped.

use std::collections::BTreeSet;

use super::read::{FileDiff, Hunk};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Forward,
    Reverse,
}

/// `selected` holds (hunk index, line index within the hunk). Returns `None` if nothing
/// selected is a change line.
pub fn build(diff: &FileDiff, selected: &BTreeSet<(usize, usize)>, dir: Direction) -> Option<String> {
    let mut body = String::new();
    // Running offset between old and new line numbers produced by earlier hunks in this patch.
    let mut offset: i64 = 0;
    let mut any = false;

    for (hi, hunk) in diff.hunks.iter().enumerate() {
        let picked: BTreeSet<usize> = selected
            .iter()
            .filter(|(h, l)| *h == hi && matches!(hunk.lines.get(*l).map(|x| x.origin), Some('+' | '-')))
            .map(|(_, l)| *l)
            .collect();
        if picked.is_empty() {
            continue;
        }
        any = true;
        let (text, old_count, new_count) = hunk_body(hunk, &picked, dir);
        // The side git matches against keeps its exact position from the diff (forward: the
        // old side / index; reverse: the new side). The other side shifts by the net line
        // change of the earlier hunks in this patch.
        let (old_start, new_start) = match dir {
            Direction::Forward => (hunk.old_start as i64, hunk.old_start as i64 + offset),
            Direction::Reverse => (hunk.new_start as i64 - offset, hunk.new_start as i64),
        };
        // A zero-length side may legitimately start at line 0.
        let fix = |start: i64, count: u32| if count == 0 { start.max(0) } else { start.max(1) };
        body.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            fix(old_start, old_count),
            old_count,
            fix(new_start, new_count),
            new_count
        ));
        body.push_str(&text);
        offset += new_count as i64 - old_count as i64;
    }
    if !any {
        return None;
    }
    let mut patch = String::new();
    let a = &diff.old_path;
    let b = &diff.path;
    patch.push_str(&format!("diff --git a/{a} b/{b}\n--- a/{a}\n+++ b/{b}\n"));
    patch.push_str(&body);
    Some(patch)
}

/// Rewrite one hunk. Returns (text, old line count, new line count).
fn hunk_body(hunk: &Hunk, picked: &BTreeSet<usize>, dir: Direction) -> (String, u32, u32) {
    let mut out = String::new();
    let (mut old, mut new) = (0u32, 0u32);
    // Whether the previously emitted line survived; a "\ No newline" marker follows it.
    let mut last_kept = false;
    for (i, line) in hunk.lines.iter().enumerate() {
        let sel = picked.contains(&i);
        let emit = match (line.origin, sel, dir) {
            ('\\', _, _) => {
                if last_kept {
                    out.push_str("\\ No newline at end of file\n");
                }
                continue;
            }
            (' ', _, _) => Some(' '),
            ('+', true, _) | ('-', true, _) => Some(line.origin),
            ('-', false, Direction::Forward) => Some(' '),
            ('+', false, Direction::Forward) => None,
            ('+', false, Direction::Reverse) => Some(' '),
            ('-', false, Direction::Reverse) => None,
            _ => None,
        };
        last_kept = emit.is_some();
        if let Some(c) = emit {
            match c {
                ' ' => {
                    old += 1;
                    new += 1;
                }
                '+' => new += 1,
                '-' => old += 1,
                _ => {}
            }
            out.push(c);
            out.push_str(&line.text);
            out.push('\n');
        }
    }
    (out, old, new)
}

/// All change-line indices of one hunk (for whole-hunk operations).
pub fn hunk_selection(diff: &FileDiff, hunk: usize) -> BTreeSet<(usize, usize)> {
    diff.hunks
        .get(hunk)
        .map(|h| {
            h.lines.iter().enumerate().filter(|(_, l)| matches!(l.origin, '+' | '-')).map(|(i, _)| (hunk, i)).collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::read::DiffLine;

    fn l(origin: char, text: &str) -> DiffLine {
        DiffLine { origin, text: text.into(), old_no: None, new_no: None }
    }

    fn sample() -> FileDiff {
        FileDiff {
            path: "f.txt".into(),
            old_path: "f.txt".into(),
            binary: false,
            untracked: false,
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: 3,
                new_start: 1,
                new_lines: 3,
                header: "@@ -1,3 +1,3 @@".into(),
                lines: vec![l(' ', "a"), l('-', "b"), l('+', "B"), l('-', "c"), l('+', "C")],
            }],
        }
    }

    #[test]
    fn forward_keeps_unselected_removals_as_context() {
        let sel: BTreeSet<_> = [(0, 1), (0, 2)].into_iter().collect();
        let p = build(&sample(), &sel, Direction::Forward).unwrap();
        assert!(p.contains("@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"), "{p}");
    }

    #[test]
    fn reverse_keeps_unselected_additions_as_context() {
        let sel: BTreeSet<_> = [(0, 1), (0, 2)].into_iter().collect();
        let p = build(&sample(), &sel, Direction::Reverse).unwrap();
        assert!(p.contains("@@ -1,3 +1,3 @@\n a\n-b\n+B\n C\n"), "{p}");
    }

    #[test]
    fn nothing_selected_is_none() {
        let sel: BTreeSet<_> = [(0, 0)].into_iter().collect();
        assert!(build(&sample(), &sel, Direction::Forward).is_none());
    }
}
