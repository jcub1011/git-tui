//! Hover tooltips: after the mouse rests on something for a moment, explain it or show what
//! does not fit (full paths, whole commit messages, branch tracking).

use std::time::{Duration, Instant};

use super::App;
use super::modal::{Browse, Modal};
use super::view::{DetailRow, RefRow};
use crate::ui::hit::{Button, Column, Hit, ModalHit};
use crate::workspace::tree::TreeRow;

/// How long the mouse must rest before a tooltip appears.
pub const TOOLTIP_DELAY: Duration = Duration::from_millis(600);

#[derive(Debug, Clone, Copy)]
pub struct Hover {
    pub hit: Hit,
    pub x: u16,
    pub y: u16,
    pub since: Instant,
}

impl App {
    /// Track the mouse; a new target restarts the delay.
    pub fn hover_at(&mut self, x: u16, y: u16) {
        let hit = self.hits.at(x, y).map(|(_, h)| h);
        match (hit, &self.hover) {
            (Some(h), Some(cur)) if cur.hit == h => {}
            (Some(hit), _) => self.hover = Some(Hover { hit, x, y, since: Instant::now() }),
            (None, _) => self.hover = None,
        }
    }

    /// The tooltip to draw now, if the mouse has rested long enough on something that has one.
    pub fn active_tooltip(&self) -> Option<(u16, u16, Vec<String>)> {
        let h = self.hover?;
        if !self.config.ui.tooltips || self.drag.is_some() || h.since.elapsed() < TOOLTIP_DELAY {
            return None;
        }
        self.tooltip_for(h.hit).map(|lines| (h.x, h.y, lines))
    }

    /// How long the event loop may sleep before something on screen needs to change.
    pub fn wake_after(&self) -> Duration {
        // Animate spinners: running ops, and the file lists while they are still the cached ones.
        let busy = !self.running.is_empty()
            || !self.auto_fetch.running.is_empty()
            || self.view.as_ref().is_some_and(|v| v.stale_status || v.ai_pending);
        let base = if busy { Duration::from_millis(120) } else { Duration::from_millis(1000) };
        match self.hover {
            Some(h) if self.config.ui.tooltips && h.since.elapsed() < TOOLTIP_DELAY => {
                base.min(TOOLTIP_DELAY - h.since.elapsed() + Duration::from_millis(10))
            }
            _ => base,
        }
    }

    pub fn tooltip_for(&self, hit: Hit) -> Option<Vec<String>> {
        let one = |s: &str| Some(vec![s.to_string()]);
        match hit {
            Hit::Button(b) => self.button_tooltip(b).map(|s| vec![s]),
            Hit::Splitter(
                crate::ui::hit::Split::Message | crate::ui::hit::Split::CommitFiles | crate::ui::hit::Split::DetailRow,
            ) => one("Drag to resize · double-click to reset"),
            Hit::Splitter(_) => one("Drag to resize"),
            Hit::Scrollbar(_) => one("Drag to scroll · click the track to jump"),
            Hit::ColumnDivider(Column::Graph) => one("Drag to resize the graph · double-click to fit it to the lanes"),
            Hit::ColumnDivider(_) => one("Drag to resize · double-click to reset"),
            Hit::ColumnHeader(c) => Some(vec![
                c.title().to_string(),
                "Right-click to show or hide columns · drag the │ dividers to resize".into(),
            ]),
            Hit::TreeRow(i) => self.tree_tooltip(i),
            Hit::GraphRow(i) => self.graph_tooltip(i),
            Hit::RefRow(i) => self.ref_tooltip(i),
            Hit::DetailRow(i) => self.detail_tooltip(i),
            Hit::Modal(m) => self.modal_tooltip(m),
            Hit::Pane(_) | Hit::DiffRow(_) | Hit::Backdrop | Hit::DrawerBackdrop | Hit::Text(_) => None,
        }
    }

    fn button_tooltip(&self, b: Button) -> Option<String> {
        let all = self.config.ui.all_branches;
        Some(
            match b {
                Button::ReposMenu => "Clone a repo, clone from Azure DevOps, or add an existing clone",
                Button::ToggleAllBranches if all => "Showing every branch · click to show only HEAD's history (a)",
                Button::ToggleAllBranches => "Showing only HEAD's history · click to show every branch (a)",
                Button::Fetch => "Fetch all remotes and prune deleted branches (f)",
                Button::Pull => "Pull the current branch (p)",
                Button::Push => "Push the current branch (P)",
                Button::NewBranch => "Create a branch at the selected commit (n)",
                Button::Stash => "Stash uncommitted changes (S in History)",
                Button::Pop => "Apply the most recent stash and drop it",
                Button::StageAll => "Stage every change (S in Changes)",
                Button::UnstageAll => "Unstage everything (U in Changes)",
                Button::ToggleFileTree => "Show files as a folder tree or a flat list (t in Changes)",
                Button::CollapseAllFolders => "Collapse every folder in the tree",
                Button::ExpandAllFolders => "Expand every folder in the tree",
                Button::StageSelected => {
                    "Stage the selected files (s) · Shift+click, drag, or Ctrl+click to select several"
                }
                Button::UnstageSelected => {
                    "Unstage the selected files (u) · Shift+click, drag, or Ctrl+click to select several"
                }
                Button::DiscardSelected => "Discard changes to the selected files (d, confirms)",
                Button::DiscardAll => "Discard every unstaged change, deleting untracked files (confirms)",
                Button::Commit => "Commit the staged changes (Ctrl+S in the message)",
                Button::AiGenerate => {
                    let v = self.view.as_ref();
                    return Some(if v.is_some_and(|v| v.ai_pending) {
                        "Cancel generating the commit message (Esc in the message)".to_string()
                    } else if v.is_some_and(|v| !v.amend && v.status.staged.is_empty()) {
                        "Stage changes to generate a commit message from them. Right-click for AI Settings.".to_string()
                    } else {
                        format!(
                            "Generate a commit message from the staged changes with {} (Ctrl+G). Text already in the box is used as a hint. Right-click for AI Settings.",
                            crate::ai::describe(&self.config.ai)
                        )
                    });
                }
                Button::ToggleAmend => "Amend the last commit instead of making a new one (A in Changes)",
                Button::SeqContinue => "Continue the merge, rebase, cherry-pick, or revert after resolving conflicts",
                Button::SeqAbort => "Abort and return to the state before it started",
                Button::SeqSkip => "Skip the current commit",
                Button::DiffClose => "Close the diff (Esc)",
                Button::DiffMaximize => "Maximize or restore the diff (z)",
                Button::DiffApplyLines => "Stage or unstage the selected lines (Space)",
                Button::DiffDiscardLines => "Discard the selected lines from the working tree (d)",
                Button::DiffWhitespace => "Ignore whitespace-only changes (w)",
                Button::DiffHunk(_) => "Stage or unstage this whole hunk",
                Button::ShowRepos if self.compact => "Switch repos (1 or F2, Esc closes)",
                Button::ShowRefs if self.compact => "Branches, tags, stashes, and worktrees (2 or F3, Esc closes)",
                Button::ShowRepos => "Show or hide the Repos pane (F2)",
                Button::ShowRefs => "Show or hide the Branches pane (F3)",
                Button::Help => "Every key and mouse action (?)",
                Button::ErrorToast => "Show the full error in the command log, where c copies it (L)",
            }
            .to_string(),
        )
    }

    fn tree_tooltip(&self, i: usize) -> Option<Vec<String>> {
        match self.tree_rows.get(i)? {
            TreeRow::Group { key, name, count, .. } => {
                let mut l = vec![name.clone()];
                if key.is_empty() {
                    l.push("Clones with no remote".into());
                } else {
                    l.push(format!("Remote: {key}"));
                    if self.config.group_aliases.contains_key(key) {
                        l.push("(alias; R to change)".into());
                    }
                }
                l.push(format!("{count} clone{}", if *count == 1 { "" } else { "s" }));
                Some(l)
            }
            TreeRow::Clone { entry, .. } => {
                let e = self.entries.get(*entry)?;
                let mut l = vec![e.display_name(), e.path.display().to_string()];
                if e.alias.is_some() {
                    l.push(format!("Alias for the folder {}", e.folder_name()));
                }
                match &e.remote {
                    Some(r) => l.push(format!("Remote: {}", r.key)),
                    None => l.push("No remote".into()),
                }
                if e.missing {
                    l.push("The folder is missing. Right-click to locate it or remove it.".into());
                } else if let Some(s) = &e.summary {
                    let mut st = format!("On {}", s.head.label());
                    if s.ahead > 0 {
                        st.push_str(&format!(" · {} to push", s.ahead));
                    }
                    if s.behind > 0 {
                        st.push_str(&format!(" · {} to pull", s.behind));
                    }
                    if s.dirty {
                        st.push_str(" · uncommitted changes");
                    }
                    l.push(st);
                }
                if let Some(err) = self.auto_fetch.error_for(&e.path) {
                    l.push(format!("Auto-fetch failed: {err}"));
                }
                Some(l)
            }
            TreeRow::Worktree { entry, wt, .. } => {
                let w = self.entries.get(*entry)?.summary.as_ref()?.worktrees.get(*wt)?;
                let mut l = vec![format!("Worktree {}", w.name), w.path.display().to_string()];
                if let Some(b) = &w.branch {
                    l.push(format!("On {b}"));
                }
                if w.locked {
                    l.push("Locked".into());
                }
                if w.prunable {
                    l.push("Prunable: its folder is gone".into());
                }
                Some(l)
            }
        }
    }

    fn graph_tooltip(&self, row: usize) -> Option<Vec<String>> {
        let v = self.view.as_ref()?;
        let Some(ci) = v.graph_commit_index(row) else {
            let n = v.status.total();
            return Some(vec![format!("{n} uncommitted change{}", if n == 1 { "" } else { "s" })]);
        };
        let c = v.commits.get(ci)?;
        let mut l = vec![c.summary.clone()];
        l.push(format!("{}  ·  {}  ·  {}", crate::git::read::short(&c.oid), c.author, crate::ui::date_time(c.time)));
        if let Some(labels) = v.labels.get(&c.oid) {
            let names: Vec<String> = labels
                .iter()
                .map(|lb| match lb {
                    super::view::RefLabel::Head(n) => format!("{n} (HEAD)"),
                    super::view::RefLabel::Local(n) | super::view::RefLabel::Remote(n) => n.clone(),
                    super::view::RefLabel::Tag(n) => format!("tag {n}"),
                })
                .collect();
            if !names.is_empty() {
                l.push(names.join(", "));
            }
        }
        if c.parents.len() > 1 {
            l.push(format!("Merge of {} parents", c.parents.len()));
        }
        Some(l)
    }

    fn ref_tooltip(&self, i: usize) -> Option<Vec<String>> {
        let v = self.view.as_ref()?;
        let refs = v.refs.as_ref()?;
        match v.ref_rows.get(i)? {
            RefRow::Section(..) => None,
            RefRow::Folder { path, count, head, .. } => {
                let mut l = vec![format!("{path}/"), format!("{count} branch{}", if *count == 1 { "" } else { "es" })];
                if *head {
                    l.push("Contains the checked-out branch".into());
                }
                Some(l)
            }
            RefRow::Local(b) => {
                let b = refs.locals.get(*b)?;
                let mut l = vec![b.name.clone()];
                match &b.upstream {
                    Some(up) if b.upstream_gone => l.push(format!("Tracks {up}, which no longer exists")),
                    Some(up) => l.push(format!("Tracks {up} · {} to push · {} to pull", b.ahead, b.behind)),
                    None => l.push("No upstream branch".into()),
                }
                if b.is_head {
                    l.push("Checked out".into());
                }
                Some(l)
            }
            RefRow::Remote(r) => {
                let r = refs.remotes.get(*r)?;
                Some(vec![r.name.clone(), r.url.clone()])
            }
            RefRow::RemoteBranch(r, b) => {
                let b = refs.remotes.get(*r)?.branches.get(*b)?;
                Some(vec![b.name.clone(), "Double-click to check out as a local branch".into()])
            }
            RefRow::Tag(t) => {
                let t = refs.tags.get(*t)?;
                Some(vec![t.name.clone(), if t.annotated { "Annotated tag" } else { "Lightweight tag" }.into()])
            }
            RefRow::Stash(s) => {
                let s = refs.stashes.get(*s)?;
                Some(vec![format!("stash@{{{}}}", s.index), s.message.clone()])
            }
            RefRow::Worktree(w) => {
                let w = refs.worktrees.get(*w)?;
                let mut l = vec![w.name.clone(), w.path.display().to_string()];
                if let Some(b) = &w.branch {
                    l.push(format!("On {b}"));
                }
                Some(l)
            }
            RefRow::Submodule(s) => {
                let s = refs.submodules.get(*s)?;
                let mut l = vec![s.path.clone(), s.url.clone()];
                if !s.initialized {
                    l.push("Not initialized".into());
                } else if s.out_of_date {
                    l.push("Checked-out commit differs from the one recorded here".into());
                }
                if s.dirty {
                    l.push("Has uncommitted changes".into());
                }
                Some(l)
            }
        }
    }

    fn detail_tooltip(&self, i: usize) -> Option<Vec<String>> {
        let v = self.view.as_ref()?;
        let row = v.detail_rows.get(i)?;
        if matches!(row, DetailRow::Header(..)) {
            return None;
        }
        let e = v.detail_row_entry(row)?;
        let kind = match e.kind {
            'M' => "Modified",
            'A' => "Added",
            'D' => "Deleted",
            'R' => "Renamed",
            'T' => "Type changed",
            '?' => "Untracked",
            'U' => "Conflicted",
            _ => "Changed",
        };
        let mut l = vec![e.path.clone()];
        match &e.old_path {
            Some(old) => l.push(format!("{kind} from {old}")),
            None => l.push(kind.to_string()),
        }
        Some(l)
    }

    fn modal_tooltip(&self, m: ModalHit) -> Option<Vec<String>> {
        match (self.modals.last()?, m) {
            (Modal::Form(f), ModalHit::Browse(i)) => match f.fields.get(i)?.browse? {
                Browse::Folder => Some(vec!["Choose a folder with the system folder picker (Ctrl+O)".into()]),
                Browse::AzureRepo => Some(vec!["Pick a repository from an Azure DevOps organization (Ctrl+O)".into()]),
            },
            (Modal::Azure(p), ModalHit::Chip(i)) => Some(vec![format!("List the repositories in {}", p.orgs.get(i)?)]),
            (Modal::Azure(p), ModalHit::Item(i)) => {
                let r = &p.repos[*p.rows.get(i)?];
                let mut l = vec![format!("{} / {}", r.project, r.name), r.https_url.clone()];
                if let Some(b) = &r.default_branch {
                    l.push(format!("Default branch: {b}"));
                }
                Some(l)
            }
            _ => None,
        }
    }
}
