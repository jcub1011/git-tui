//! State of the repository currently open in the main panes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use git2::Oid;

use crate::cache::RepoSnapshot;
use crate::git::graph::{GraphBuilder, GraphRow};
use crate::git::read::{CommitDetail, CommitRow, DiffSource, FileDiff, RefsData, StatusData};
use crate::ui::text::{TextArea, TextInput};

/// Scrollable list position.
#[derive(Debug, Clone, Copy, Default)]
pub struct ListState {
    pub sel: usize,
    pub offset: usize,
    /// Visible rows, recorded at the last draw.
    pub height: usize,
}

impl ListState {
    pub fn ensure_visible(&mut self) {
        let h = self.height.max(1);
        if self.sel < self.offset {
            self.offset = self.sel;
        } else if self.sel >= self.offset + h {
            self.offset = self.sel + 1 - h;
        }
    }

    pub fn clamp(&mut self, len: usize) {
        if len == 0 {
            self.sel = 0;
            self.offset = 0;
            return;
        }
        self.sel = self.sel.min(len - 1);
        self.offset = self.offset.min(len.saturating_sub(1));
    }

    pub fn move_by(&mut self, delta: isize, len: usize) {
        if len == 0 {
            return;
        }
        self.sel = (self.sel as isize + delta).clamp(0, len as isize - 1) as usize;
        self.ensure_visible();
    }

    pub fn scroll_by(&mut self, delta: isize, len: usize) {
        let max = len.saturating_sub(self.height.max(1));
        self.offset = (self.offset as isize + delta).clamp(0, max as isize) as usize;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefSection {
    Local,
    Remotes,
    Tags,
    Stashes,
    Worktrees,
    Submodules,
}

impl RefSection {
    pub const ALL: [RefSection; 6] =
        [Self::Local, Self::Remotes, Self::Tags, Self::Stashes, Self::Worktrees, Self::Submodules];

    pub fn title(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Remotes => "Remotes",
            Self::Tags => "Tags",
            Self::Stashes => "Stashes",
            Self::Worktrees => "Worktrees",
            Self::Submodules => "Submodules",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefRow {
    Section(RefSection, usize),
    /// A branch folder. `key` is its collapse key; `head` marks that HEAD's branch is inside.
    Folder {
        key: String,
        path: String,
        count: usize,
        head: bool,
    },
    Remote(usize),
    Local(usize),
    RemoteBranch(usize, usize),
    Tag(usize),
    Stash(usize),
    Worktree(usize),
    Submodule(usize),
}

/// A stage or unstage that has been asked for but is not yet reflected in `status_base`.
/// Its files are shown already moved (see [`RepoView::recompute_status`]).
#[derive(Debug, Clone)]
pub struct PendingIndex {
    pub op_id: u64,
    pub stage: bool,
    pub paths: Vec<String>,
    /// Set once git has finished: the first refresh with this sequence number (or later)
    /// has read the result, so the entry can go.
    pub settle_seq: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileSection {
    Conflicted,
    Unstaged,
    Staged,
    Commit,
}

impl FileSection {
    /// Collapse key of the section (see [`RepoView::detail_collapsed`]).
    pub fn collapse_key(self) -> String {
        format!("section:{self:?}")
    }

    /// Collapse key of a folder in this section's tree.
    pub fn folder_key(self, path: &str) -> String {
        format!("folder:{self:?}:{path}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailRow {
    Header(FileSection, usize),
    /// A folder in the tree view: its full path (`src/app`) and how many files are inside.
    Folder {
        section: FileSection,
        path: String,
        count: usize,
    },
    File(FileSection, usize),
}

impl DetailRow {
    /// Collapse key of a header or folder row.
    pub fn collapse_key(&self) -> Option<String> {
        match self {
            DetailRow::Header(sec, _) => Some(sec.collapse_key()),
            DetailRow::Folder { section, path, .. } => Some(section.folder_key(path)),
            DetailRow::File(..) => None,
        }
    }

    pub fn section(&self) -> FileSection {
        match self {
            DetailRow::Header(s, _) | DetailRow::File(s, _) | DetailRow::Folder { section: s, .. } => *s,
        }
    }
}

#[derive(Debug, Clone)]
pub enum DetailMode {
    Wip,
    Loading(Oid),
    Commit(Box<CommitDetail>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffRow {
    Hunk(usize),
    Line(usize, usize),
}

#[derive(Debug, Clone)]
pub struct DiffView {
    pub source: DiffSource,
    pub file: String,
    /// Status letter of the file (`?` for untracked).
    pub kind: char,
    pub diff: Option<FileDiff>,
    pub error: Option<String>,
    pub rows: Vec<DiffRow>,
    pub list: ListState,
    /// Start of a line-range selection (row index); the cursor is `list.sel`.
    pub anchor: Option<usize>,
    pub ignore_ws: bool,
    pub epoch: u64,
    /// Horizontal scroll in columns.
    pub hscroll: usize,
}

impl DiffView {
    pub fn new(source: DiffSource, file: String, kind: char, epoch: u64, ignore_ws: bool) -> Self {
        Self {
            source,
            file,
            kind,
            diff: None,
            error: None,
            rows: Vec::new(),
            list: ListState::default(),
            anchor: None,
            ignore_ws,
            epoch,
            hscroll: 0,
        }
    }

    pub fn set_diff(&mut self, d: FileDiff) {
        self.rows.clear();
        for (h, hunk) in d.hunks.iter().enumerate() {
            self.rows.push(DiffRow::Hunk(h));
            for l in 0..hunk.lines.len() {
                self.rows.push(DiffRow::Line(h, l));
            }
        }
        self.diff = Some(d);
        self.list.clamp(self.rows.len());
        self.anchor = None;
    }

    /// Whether lines can be staged/unstaged from this diff.
    pub fn is_stageable(&self) -> bool {
        matches!(self.source, DiffSource::Unstaged | DiffSource::Staged)
            && self.diff.as_ref().map(|d| !d.binary).unwrap_or(false)
    }

    /// The hunk containing the cursor.
    pub fn cursor_hunk(&self) -> Option<usize> {
        self.rows.get(self.list.sel).map(|r| match r {
            DiffRow::Hunk(h) | DiffRow::Line(h, _) => *h,
        })
    }

    /// Selected change lines: the anchor..cursor range, or the cursor line, or (on a hunk
    /// header) the whole hunk.
    pub fn selection(&self) -> BTreeSet<(usize, usize)> {
        let Some(diff) = &self.diff else { return BTreeSet::new() };
        let (a, b) = match self.anchor {
            Some(a) => (a.min(self.list.sel), a.max(self.list.sel)),
            None => (self.list.sel, self.list.sel),
        };
        if self.anchor.is_none()
            && let Some(DiffRow::Hunk(h)) = self.rows.get(self.list.sel)
        {
            return crate::git::patch::hunk_selection(diff, *h);
        }
        let mut out = BTreeSet::new();
        for r in self.rows.iter().take(b + 1).skip(a) {
            match *r {
                DiffRow::Line(h, l) => {
                    if matches!(diff.hunks[h].lines[l].origin, '+' | '-') {
                        out.insert((h, l));
                    }
                }
                DiffRow::Hunk(h) => {
                    // A header inside a range selects nothing extra; whole-hunk staging is
                    // done by selecting the header alone.
                    let _ = h;
                }
            }
        }
        out
    }

    /// What a copy takes: the selected range, the line under the cursor, or (on a hunk
    /// header) the whole hunk.
    pub fn copy_what(&self) -> &'static str {
        if self.anchor.is_some() {
            "Lines"
        } else if matches!(self.rows.get(self.list.sel), Some(DiffRow::Hunk(_))) {
            "Hunk"
        } else {
            "Line"
        }
    }

    /// The code of the lines a copy takes (see [`DiffView::copy_what`]), without line numbers,
    /// `+`/`-` markers or hunk headers.
    pub fn selected_text(&self) -> String {
        let Some(diff) = &self.diff else { return String::new() };
        let (a, b) = match self.anchor {
            Some(a) => (a.min(self.list.sel), a.max(self.list.sel)),
            None => (self.list.sel, self.list.sel),
        };
        let mut lines = Vec::new();
        for r in self.rows.iter().take(b + 1).skip(a) {
            match *r {
                DiffRow::Line(h, l) => lines.push(&diff.hunks[h].lines[l]),
                DiffRow::Hunk(h) if self.anchor.is_none() => lines.extend(&diff.hunks[h].lines),
                DiffRow::Hunk(_) => {}
            }
        }
        lines.iter().filter(|l| l.origin != '\\').map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    pub fn in_selection(&self, row: usize) -> bool {
        match self.anchor {
            Some(a) => row >= a.min(self.list.sel) && row <= a.max(self.list.sel),
            None => false,
        }
    }
}

/// A ref label drawn next to a commit in the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefLabel {
    Head(String),
    Local(String),
    Remote(String),
    Tag(String),
}

pub struct RepoView {
    pub path: PathBuf,
    /// Bumped on every open so results from a previous repo are ignored.
    pub epoch: u64,
    pub refs: Option<RefsData>,
    pub refs_error: Option<String>,
    pub status_error: Option<String>,
    /// What the file lists show: `status_base` with `pending_index` applied on top.
    pub status: StatusData,
    /// The status as last read from disk.
    pub status_base: StatusData,
    pub status_loaded: bool,
    /// Stages and unstages still in flight (or queued), oldest first.
    pub pending_index: Vec<PendingIndex>,

    // History graph
    pub commits: Vec<CommitRow>,
    pub graph_rows: Vec<GraphRow>,
    pub builder: GraphBuilder,
    pub max_lanes: usize,
    pub log_gen: u64,
    /// Asks the history streaming worker for the next page; dropping it stops the worker.
    pub log_demand: Option<std::sync::mpsc::Sender<()>>,
    pub log_more: bool,
    pub log_loading: bool,
    pub log_error: Option<String>,
    pub labels: HashMap<Oid, Vec<RefLabel>>,
    pub refs_signature: u64,
    pub graph: ListState,
    /// Oid to reselect once a reload arrives.
    pub pending_select: Option<Oid>,

    // Sidebar
    pub ref_rows: Vec<RefRow>,
    /// Tree depth of each row in `ref_rows` (same index).
    pub ref_depth: Vec<u8>,
    pub refs_list: ListState,
    /// Branch patterns listed first in the branch trees (see `UiConfig::priority_branches`).
    pub priority: Vec<String>,
    pub collapsed: HashSet<String>,
    pub filter: TextInput,
    pub filter_active: bool,

    // Detail / staging
    pub detail: DetailMode,
    pub detail_rows: Vec<DetailRow>,
    /// Tree depth of each row in `detail_rows` (same index).
    pub detail_depth: Vec<u8>,
    /// Show the file lists as folder trees rather than flat lists.
    pub file_tree: bool,
    /// Collapsed sections (`section:Unstaged`) and tree folders (`folder:Unstaged:src/app`).
    pub detail_collapsed: HashSet<String>,
    pub detail_list: ListState,
    /// First wrapped row of the commit view's message on screen.
    pub commit_msg_scroll: usize,
    /// Largest `commit_msg_scroll` at the last draw (0 when the message fits).
    pub commit_msg_max: usize,
    /// Start of a file-range selection in the staging lists (row index); the cursor is
    /// `detail_list.sel`.
    pub detail_anchor: Option<usize>,
    /// Files picked one at a time with Ctrl+click, by section and path so they survive
    /// refreshes. Together with the anchor range they make up the multi-file selection.
    pub detail_picked: HashSet<(FileSection, String)>,
    pub message: TextArea,
    pub amend: bool,
    /// Which commit message generation is current; a result for an older one is dropped.
    pub ai_gen: u64,
    pub ai_pending: bool,
    /// The message as it was before the last generation replaced it (Ctrl+Z restores it).
    pub message_backup: Option<String>,

    pub diff: Option<DiffView>,
    pub diff_gen: u64,
    pub diff_maximized: bool,
    pub ignore_ws: bool,

    /// Refresh reads (refs, status) still running; a new refresh waits for both.
    pub refresh_jobs: u8,
    pub refresh_pending: bool,
    /// Counts refreshes started, so a result can tell whether it saw a finished op.
    pub refresh_seq: u64,

    // Cache
    /// History was started together with the first refresh; that refresh's refs must not
    /// restart it.
    pub log_started_for_open: bool,
    /// The file lists came from the disk cache and git has not confirmed them yet. Nothing
    /// may stage, discard, or commit from them until it has.
    pub stale_status: bool,
    /// Which reads have landed since the repo was opened; once all have, the view is saved
    /// to the cache.
    pub refs_fresh: bool,
    /// Whether to offer to initialize submodules has yet to be decided for this open (see
    /// [`super::App::maybe_prompt_submodules`]).
    pub submodule_prompt_pending: bool,
    pub status_fresh: bool,
    pub log_fresh: bool,
    pub snapshot_saved: bool,
}

impl RepoView {
    pub fn new(path: PathBuf, epoch: u64, collapsed: HashSet<String>) -> Self {
        Self {
            path,
            epoch,
            refs: None,
            refs_error: None,
            status_error: None,
            status: StatusData::default(),
            status_base: StatusData::default(),
            status_loaded: false,
            pending_index: Vec::new(),
            commits: Vec::new(),
            graph_rows: Vec::new(),
            builder: GraphBuilder::new(),
            max_lanes: 1,
            log_gen: 0,
            log_demand: None,
            log_more: false,
            log_loading: false,
            log_error: None,
            labels: HashMap::new(),
            refs_signature: 0,
            graph: ListState::default(),
            pending_select: None,
            ref_rows: Vec::new(),
            ref_depth: Vec::new(),
            refs_list: ListState::default(),
            priority: super::branch_tree::default_priority(),
            collapsed,
            filter: TextInput::default(),
            filter_active: false,
            detail: DetailMode::Wip,
            detail_rows: Vec::new(),
            detail_depth: Vec::new(),
            file_tree: false,
            detail_collapsed: HashSet::new(),
            detail_list: ListState::default(),
            commit_msg_scroll: 0,
            commit_msg_max: 0,
            detail_anchor: None,
            detail_picked: HashSet::new(),
            message: TextArea::default(),
            amend: false,
            ai_gen: 0,
            ai_pending: false,
            message_backup: None,
            diff: None,
            diff_gen: 0,
            diff_maximized: false,
            ignore_ws: false,
            refresh_jobs: 0,
            refresh_pending: false,
            refresh_seq: 0,
            log_started_for_open: false,
            stale_status: false,
            refs_fresh: false,
            submodule_prompt_pending: true,
            status_fresh: false,
            log_fresh: false,
            snapshot_saved: false,
        }
    }

    /// Show what the cache last saw of this repo until fresh reads replace it. The history
    /// is not paged from the cache: the live stream started at open replaces it.
    pub fn hydrate(&mut self, snap: RepoSnapshot) {
        self.refs = Some(snap.refs);
        self.status_base = snap.status;
        self.status_loaded = true;
        self.stale_status = true;
        self.recompute_status_only();
        for c in snap.commits {
            let row = self.builder.push(c.oid, &c.parents);
            self.max_lanes = self.max_lanes.max(row.cells.len() / 2);
            self.graph_rows.push(row);
            self.commits.push(c);
        }
        self.log_more = false;
        self.refs_signature = self.compute_refs_signature();
        self.rebuild_ref_rows();
        self.rebuild_labels();
        self.select_tip();
        self.rebuild_detail_rows();
    }

    /// What to save to the cache, once refs and status have been read.
    pub fn snapshot(&self, max_commits: usize) -> Option<RepoSnapshot> {
        Some(RepoSnapshot {
            version: crate::cache::VERSION,
            path: self.path.clone(),
            refs: self.refs.clone()?,
            status: if self.status_loaded { self.status_base.clone() } else { return None },
            commits: self.commits.iter().take(max_commits).cloned().collect(),
        })
    }

    /// Every read started at open has landed.
    pub fn is_fresh(&self) -> bool {
        self.refs_fresh && self.status_fresh && self.log_fresh
    }

    pub fn name(&self) -> String {
        self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// The graph has a synthetic "uncommitted changes" row at the top when the tree is dirty.
    pub fn has_wip_row(&self) -> bool {
        self.status_loaded && !self.status.is_clean()
    }

    pub fn graph_len(&self) -> usize {
        self.commits.len() + usize::from(self.has_wip_row())
    }

    /// Commit index for a graph row, or None for the WIP row.
    pub fn graph_commit_index(&self, row: usize) -> Option<usize> {
        if self.has_wip_row() { row.checked_sub(1) } else { Some(row) }.filter(|i| *i < self.commits.len())
    }

    pub fn selected_commit(&self) -> Option<&CommitRow> {
        self.graph_commit_index(self.graph.sel).and_then(|i| self.commits.get(i))
    }

    pub fn head_oid(&self) -> Option<Oid> {
        self.refs.as_ref().and_then(|r| r.head_oid)
    }

    /// Select a commit and scroll it into view. Returns false if it is not loaded.
    pub fn select_loaded(&mut self, oid: Oid) -> bool {
        let Some(i) = self.commits.iter().position(|c| c.oid == oid) else { return false };
        self.graph.sel = i + usize::from(self.has_wip_row());
        let h = self.graph.height.max(1);
        if self.graph.sel < self.graph.offset || self.graph.sel >= self.graph.offset + h {
            self.graph.offset = self.graph.sel.saturating_sub(h / 2);
        }
        true
    }

    /// Whether the selection is on the tip of the checked-out branch: the uncommitted changes
    /// when there are any, else the HEAD commit (or that commit is about to be selected).
    pub fn at_tip(&self) -> bool {
        if self.pending_select.is_some() {
            return self.pending_select == self.head_oid();
        }
        if self.has_wip_row() {
            return self.graph.sel == 0;
        }
        self.selected_commit().is_none_or(|c| Some(c.oid) == self.head_oid())
    }

    /// Select the tip (see [`Self::at_tip`]). A HEAD commit that is not loaded yet is left in
    /// `pending_select` for the history reload to find.
    pub fn select_tip(&mut self) {
        self.pending_select = None;
        match self.head_oid() {
            Some(oid) if !self.has_wip_row() => {
                if !self.select_loaded(oid) {
                    self.pending_select = Some(oid);
                }
            }
            _ => {
                self.graph.sel = 0;
                self.graph.offset = 0;
            }
        }
    }

    /// Rebuild the displayed status from `status_base` and the pending stages/unstages, then
    /// the file rows (the cursor stays on the same file).
    pub fn recompute_status(&mut self) {
        self.recompute_status_only();
        if matches!(self.detail, DetailMode::Wip) {
            self.rebuild_detail_rows();
        }
    }

    /// [`Self::recompute_status`] without rebuilding the rows.
    pub fn recompute_status_only(&mut self) {
        let mut s = self.status_base.clone();
        for p in &self.pending_index {
            apply_pending(&mut s, p);
        }
        self.status = s;
    }

    /// Whether `path` is moving between sections and git has not confirmed it yet.
    pub fn is_pending(&self, path: &str) -> bool {
        self.pending_index.iter().any(|p| p.paths.iter().any(|q| q == path))
    }

    pub fn is_unborn(&self) -> bool {
        matches!(self.refs.as_ref().map(|r| &r.head), Some(crate::git::read::HeadInfo::Unborn(_)))
    }

    // ----- sidebar rows -----

    pub fn rebuild_ref_rows(&mut self) {
        let prev = self.ref_rows.get(self.refs_list.sel).cloned();
        self.ref_rows.clear();
        self.ref_depth.clear();
        let Some(refs) = &self.refs else { return };
        let f = self.filter.value.to_lowercase();
        let pass = |s: &str| f.is_empty() || s.to_lowercase().contains(&f);
        for sec in RefSection::ALL {
            let key = sec.title().to_string();
            let collapsed = self.collapsed.contains(&key) && f.is_empty();
            let mut items: Vec<(RefRow, u8)> = Vec::new();
            // While filtering, every folder is open so the matches are visible.
            let filtering = !f.is_empty();
            match sec {
                RefSection::Local => {
                    let names: Vec<(usize, &str)> = refs
                        .locals
                        .iter()
                        .enumerate()
                        .filter(|(_, b)| pass(&b.name))
                        .map(|(i, b)| (i, b.name.as_str()))
                        .collect();
                    let head = refs.current_local().map(|b| b.name.as_str());
                    let key = |path: &str| format!("folder:L:{path}");
                    let is_collapsed = |path: &str| !filtering && self.collapsed.contains(&key(path));
                    for node in super::branch_tree::build(&names, &self.priority, &is_collapsed) {
                        items.push(match node {
                            super::branch_tree::Node::Leaf { index, depth } => (RefRow::Local(index), depth),
                            super::branch_tree::Node::Folder { path, depth, count } => {
                                let head = head.is_some_and(|h| h.starts_with(&format!("{path}/")));
                                (RefRow::Folder { key: key(&path), path, count, head }, depth)
                            }
                        });
                    }
                }
                RefSection::Remotes => {
                    for (ri, r) in refs.remotes.iter().enumerate() {
                        let names: Vec<(usize, &str)> = r
                            .branches
                            .iter()
                            .enumerate()
                            .filter(|(_, b)| pass(&b.name))
                            .map(|(bi, b)| (bi, b.branch.as_str()))
                            .collect();
                        if filtering && names.is_empty() {
                            continue;
                        }
                        items.push((RefRow::Remote(ri), 0));
                        let rkey = format!("remote:{}", r.name);
                        if self.collapsed.contains(&rkey) && !filtering {
                            continue;
                        }
                        let key = |path: &str| format!("folder:R:{}:{path}", r.name);
                        let is_collapsed = |path: &str| !filtering && self.collapsed.contains(&key(path));
                        for node in super::branch_tree::build(&names, &self.priority, &is_collapsed) {
                            items.push(match node {
                                super::branch_tree::Node::Leaf { index, depth } => {
                                    (RefRow::RemoteBranch(ri, index), depth + 1)
                                }
                                super::branch_tree::Node::Folder { path, depth, count } => {
                                    (RefRow::Folder { key: key(&path), path, count, head: false }, depth + 1)
                                }
                            });
                        }
                    }
                }
                RefSection::Tags => {
                    for (i, t) in refs.tags.iter().enumerate() {
                        if pass(&t.name) {
                            items.push((RefRow::Tag(i), 0));
                        }
                    }
                }
                RefSection::Stashes => {
                    for (i, s) in refs.stashes.iter().enumerate() {
                        if pass(&s.message) {
                            items.push((RefRow::Stash(i), 0));
                        }
                    }
                }
                RefSection::Worktrees => {
                    for (i, w) in refs.worktrees.iter().enumerate() {
                        if pass(&w.name) {
                            items.push((RefRow::Worktree(i), 0));
                        }
                    }
                }
                RefSection::Submodules => {
                    for (i, s) in refs.submodules.iter().enumerate() {
                        if pass(&s.path) {
                            items.push((RefRow::Submodule(i), 0));
                        }
                    }
                }
            }
            let count = match sec {
                RefSection::Remotes => refs.remotes.len(),
                RefSection::Local => refs.locals.iter().filter(|b| pass(&b.name)).count(),
                _ => items.len(),
            };
            if !f.is_empty() && items.is_empty() {
                continue;
            }
            self.ref_rows.push(RefRow::Section(sec, count));
            self.ref_depth.push(0);
            if !collapsed {
                for (row, depth) in items {
                    self.ref_rows.push(row);
                    self.ref_depth.push(depth);
                }
            }
        }
        if let Some(prev) = prev
            && let Some(i) = self.ref_rows.iter().position(|r| *r == prev)
        {
            self.refs_list.sel = i;
        }
        self.refs_list.clamp(self.ref_rows.len());
    }

    pub fn rebuild_labels(&mut self) {
        self.labels.clear();
        let Some(refs) = &self.refs else { return };
        let mut local_at: HashSet<(Oid, String)> = HashSet::new();
        for b in &refs.locals {
            if let Some(o) = b.oid {
                let label = if b.is_head { RefLabel::Head(b.name.clone()) } else { RefLabel::Local(b.name.clone()) };
                self.labels.entry(o).or_default().push(label);
                local_at.insert((o, b.name.clone()));
            }
        }
        if let (crate::git::read::HeadInfo::Detached(_), Some(o)) = (&refs.head, refs.head_oid) {
            self.labels.entry(o).or_default().insert(0, RefLabel::Head("HEAD".into()));
        }
        for r in &refs.remotes {
            for b in &r.branches {
                if let Some(o) = b.oid {
                    // A remote branch at the same commit as the same-named local branch is
                    // implied by the local label; skip it to keep rows short.
                    if local_at.contains(&(o, b.branch.clone())) {
                        continue;
                    }
                    self.labels.entry(o).or_default().push(RefLabel::Remote(b.name.clone()));
                }
            }
        }
        for t in &refs.tags {
            if let Some(o) = t.oid {
                self.labels.entry(o).or_default().push(RefLabel::Tag(t.name.clone()));
            }
        }
    }

    /// Hash of every ref target; when it changes the history must be reloaded.
    pub fn compute_refs_signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(r) = &self.refs {
            r.head_oid.hash(&mut h);
            for b in &r.locals {
                b.oid.hash(&mut h);
                b.name.hash(&mut h);
            }
            for rm in &r.remotes {
                for b in &rm.branches {
                    b.oid.hash(&mut h);
                }
            }
            for t in &r.tags {
                t.oid.hash(&mut h);
            }
        }
        h.finish()
    }

    // ----- detail rows -----

    pub fn rebuild_detail_rows(&mut self) {
        let prev = self.detail_rows.get(self.detail_list.sel).cloned();
        let prev_file = prev.as_ref().and_then(|r| self.detail_row_path(r));
        let anchor = self.detail_anchor.and_then(|a| self.detail_rows.get(a).cloned());
        let anchor_file = anchor.as_ref().and_then(|r| self.detail_row_path(r));
        self.detail_rows.clear();
        self.detail_depth.clear();
        let sections: Vec<FileSection> = match &self.detail {
            DetailMode::Wip => {
                let mut v = Vec::new();
                if !self.status.conflicted.is_empty() {
                    v.push(FileSection::Conflicted);
                }
                v.extend([FileSection::Unstaged, FileSection::Staged]);
                v
            }
            DetailMode::Commit(_) => vec![FileSection::Commit],
            DetailMode::Loading(_) => vec![],
        };
        for sec in sections {
            let files = self.section_files(sec);
            let n = files.len();
            let mut rows: Vec<(DetailRow, u8)> = vec![(DetailRow::Header(sec, n), 0)];
            if !self.detail_collapsed.contains(&sec.collapse_key()) {
                if self.file_tree {
                    use super::branch_tree::{Node, build};
                    let names: Vec<(usize, &str)> =
                        files.iter().enumerate().map(|(i, f)| (i, f.path.as_str())).collect();
                    let is_collapsed = |p: &str| self.detail_collapsed.contains(&sec.folder_key(p));
                    for node in build(&names, &[], &is_collapsed) {
                        rows.push(match node {
                            Node::Leaf { index, depth } => (DetailRow::File(sec, index), depth + 1),
                            Node::Folder { path, depth, count } => {
                                (DetailRow::Folder { section: sec, path, count }, depth + 1)
                            }
                        });
                    }
                } else {
                    rows.extend((0..n).map(|i| (DetailRow::File(sec, i), 0)));
                }
            }
            for (r, d) in rows {
                self.detail_rows.push(r);
                self.detail_depth.push(d);
            }
        }
        // Keep the selection on the same file (in the same section) if it still exists, else
        // stay at the same index.
        if let Some(i) = self.find_file_row(prev.as_ref(), prev_file.as_deref()) {
            self.detail_list.sel = i;
        } else if let Some(i) = prev.as_ref().and_then(|p| match p {
            DetailRow::Folder { section, path, .. } => self
                .detail_rows
                .iter()
                .position(|r| matches!(r, DetailRow::Folder { section: s, path: q, .. } if s == section && q == path)),
            DetailRow::Header(sec, _) => {
                self.detail_rows.iter().position(|r| matches!(r, DetailRow::Header(s, _) if s == sec))
            }
            DetailRow::File(..) => None,
        }) {
            self.detail_list.sel = i;
        }
        // The range anchor follows its file too, and is dropped once the file has left its
        // section (e.g. after staging the range).
        self.detail_anchor = match (&self.detail, anchor) {
            (DetailMode::Wip, Some(DetailRow::Header(sec, _))) => {
                self.detail_rows.iter().position(|r| matches!(r, DetailRow::Header(s, _) if *s == sec))
            }
            (DetailMode::Wip, Some(f @ DetailRow::Folder { .. })) => self.detail_rows.iter().position(|r| *r == f),
            (DetailMode::Wip, a) => self.find_file_row(a.as_ref(), anchor_file.as_deref()),
            _ => None,
        };
        // Picked files drop out once they leave their section or the tree is clean of them.
        if matches!(self.detail, DetailMode::Wip) {
            let present: HashSet<(FileSection, String)> =
                self.detail_rows.iter().filter_map(|r| self.pick_key(r)).collect();
            self.detail_picked.retain(|k| present.contains(k));
        } else {
            self.detail_picked.clear();
        }
        self.detail_list.clamp(self.detail_rows.len());
    }

    /// The `detail_picked` key of a file row.
    fn pick_key(&self, r: &DetailRow) -> Option<(FileSection, String)> {
        match r {
            DetailRow::File(sec, _) => self.detail_row_path(r).map(|p| (*sec, p)),
            DetailRow::Header(..) | DetailRow::Folder { .. } => None,
        }
    }

    /// Every file of a section, in list order.
    pub fn section_files(&self, sec: FileSection) -> &[crate::git::read::FileEntry] {
        match sec {
            FileSection::Conflicted => &self.status.conflicted,
            FileSection::Unstaged => &self.status.unstaged,
            FileSection::Staged => &self.status.staged,
            FileSection::Commit => match &self.detail {
                DetailMode::Commit(c) => &c.files,
                _ => &[],
            },
        }
    }

    /// The files of `sec` inside the folder `path` (at any depth).
    pub fn files_under(&self, sec: FileSection, path: &str) -> Vec<crate::git::read::FileEntry> {
        let prefix = format!("{path}/");
        self.section_files(sec).iter().filter(|f| f.path.starts_with(&prefix)).cloned().collect()
    }

    /// Collapse or expand a header or folder by its key.
    pub fn toggle_detail_collapse(&mut self, key: &str) {
        if !self.detail_collapsed.remove(key) {
            self.detail_collapsed.insert(key.to_string());
        }
        self.rebuild_detail_rows();
    }

    /// Collapse (or expand) every tree folder in the shown sections. Section headers are left alone.
    pub fn set_all_folders_collapsed(&mut self, collapsed: bool) {
        self.detail_collapsed.retain(|k| !k.starts_with("folder:"));
        if collapsed {
            let sections: &[FileSection] = match &self.detail {
                DetailMode::Wip => &[FileSection::Conflicted, FileSection::Unstaged, FileSection::Staged],
                DetailMode::Commit(_) => &[FileSection::Commit],
                DetailMode::Loading(_) => &[],
            };
            let mut keys = HashSet::new();
            for &sec in sections {
                for f in self.section_files(sec) {
                    // Every ancestor folder of the file: `a`, `a/b`, … (not the file itself).
                    let mut end = 0;
                    while let Some(i) = f.path[end..].find('/') {
                        end += i;
                        keys.insert(sec.folder_key(&f.path[..end]));
                        end += 1;
                    }
                }
            }
            self.detail_collapsed.extend(keys);
        }
        self.rebuild_detail_rows();
    }

    /// Whether a range or Ctrl+click picks are active (rather than just the cursor row).
    pub fn has_multi_select(&self) -> bool {
        self.detail_anchor.is_some() || !self.detail_picked.is_empty()
    }

    pub fn clear_multi_select(&mut self) {
        self.detail_anchor = None;
        self.detail_picked.clear();
    }

    /// Ctrl+click: add or remove one file from the selection and move the cursor to it. Any
    /// current range is kept (as picks), and so is the cursor file when this starts a
    /// selection, so the click adds to what was already selected.
    pub fn toggle_pick(&mut self, row: usize) {
        let Some(key) = self.detail_rows.get(row).and_then(|r| self.pick_key(r)) else { return };
        if let Some((a, b)) = self.detail_range() {
            let keys: Vec<_> = (a..=b).filter_map(|i| self.pick_key(&self.detail_rows[i])).collect();
            self.detail_picked.extend(keys);
            self.detail_anchor = None;
        } else if self.detail_picked.is_empty()
            && let Some(cur) = self.detail_rows.get(self.detail_list.sel).and_then(|r| self.pick_key(r))
            && cur != key
        {
            self.detail_picked.insert(cur);
        }
        if !self.detail_picked.remove(&key) {
            self.detail_picked.insert(key);
        }
        self.detail_list.sel = row;
    }

    pub fn is_picked(&self, row: usize) -> bool {
        self.detail_rows.get(row).and_then(|r| self.pick_key(r)).is_some_and(|k| self.detail_picked.contains(&k))
    }

    /// Row index of the file `path` in the same section as `row`.
    fn find_file_row(&self, row: Option<&DetailRow>, path: Option<&str>) -> Option<usize> {
        let (Some(row), Some(path)) = (row, path) else { return None };
        let sec = row.section();
        self.detail_rows.iter().position(|r| {
            matches!(r, DetailRow::File(s, _) if *s == sec) && self.detail_row_path(r).as_deref() == Some(path)
        })
    }

    /// The (first, last) rows of the file-range selection, or None without one.
    pub fn detail_range(&self) -> Option<(usize, usize)> {
        let a = self.detail_anchor?;
        let c = self.detail_list.sel;
        Some((a.min(c), a.max(c)))
    }

    /// Whether `row` is in the range or was picked with Ctrl+click.
    pub fn in_detail_selection(&self, row: usize) -> bool {
        self.detail_range().is_some_and(|(a, b)| row >= a && row <= b) || self.is_picked(row)
    }

    /// Selected file rows (range and picks, or just the cursor row when neither is active)
    /// whose section is one of `sections`. A selected tree folder stands for every file in it;
    /// section headers inside a range select nothing.
    pub fn selected_files(&self, sections: &[FileSection]) -> Vec<crate::git::read::FileEntry> {
        let multi = self.has_multi_select();
        let mut seen: HashSet<(FileSection, String)> = HashSet::new();
        let mut out = Vec::new();
        for (i, r) in self.detail_rows.iter().enumerate() {
            if !(if multi { self.in_detail_selection(i) } else { i == self.detail_list.sel }) {
                continue;
            }
            let files = match r {
                DetailRow::File(s, _) if sections.contains(s) => {
                    self.detail_row_entry(r).cloned().into_iter().collect()
                }
                DetailRow::Folder { section, path, .. } if sections.contains(section) => {
                    self.files_under(*section, path)
                }
                _ => continue,
            };
            for f in files {
                if seen.insert((r.section(), f.path.clone())) {
                    out.push(f);
                }
            }
        }
        out
    }

    pub fn detail_row_path(&self, r: &DetailRow) -> Option<String> {
        self.detail_row_entry(r).map(|e| e.path.clone())
    }

    pub fn detail_row_entry(&self, r: &DetailRow) -> Option<&crate::git::read::FileEntry> {
        match r {
            DetailRow::File(FileSection::Conflicted, i) => self.status.conflicted.get(*i),
            DetailRow::File(FileSection::Unstaged, i) => self.status.unstaged.get(*i),
            DetailRow::File(FileSection::Staged, i) => self.status.staged.get(*i),
            DetailRow::File(FileSection::Commit, i) => match &self.detail {
                DetailMode::Commit(c) => c.files.get(*i),
                _ => None,
            },
            DetailRow::Header(..) | DetailRow::Folder { .. } => None,
        }
    }
}

/// Move the files of one pending stage/unstage between the sections of `s`, as git will.
fn apply_pending(s: &mut StatusData, p: &PendingIndex) {
    use crate::git::read::FileEntry;
    let hit = |f: &FileEntry| p.paths.contains(&f.path);
    let insert = |list: &mut Vec<FileEntry>, f: FileEntry| {
        if !list.iter().any(|g| g.path == f.path) {
            let at = list.partition_point(|g| g.path < f.path);
            list.insert(at, f);
        }
    };
    if p.stage {
        let mut moved: Vec<FileEntry> = s.unstaged.extract_if(.., |f| hit(f)).collect();
        moved.extend(s.conflicted.extract_if(.., |f| hit(f)));
        for mut f in moved {
            f.kind = match f.kind {
                '?' => 'A',
                'U' => 'M',
                k => k,
            };
            insert(&mut s.staged, f);
        }
    } else {
        let moved: Vec<FileEntry> = s.staged.extract_if(.., |f| hit(f)).collect();
        for f in moved {
            match (f.kind, f.old_path) {
                // An unstaged rename is a deletion plus a new, untracked file.
                ('R', Some(old)) => {
                    insert(&mut s.unstaged, FileEntry { path: old, old_path: None, kind: 'D' });
                    insert(&mut s.unstaged, FileEntry { path: f.path, old_path: None, kind: '?' });
                }
                ('A', old_path) => insert(&mut s.unstaged, FileEntry { kind: '?', old_path, ..f }),
                (kind, old_path) => insert(&mut s.unstaged, FileEntry { kind, old_path, ..f }),
            }
        }
    }
}
