//! In-process, read-only git queries via libgit2. Nothing here mutates a repository.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use git2::{
    BranchType, Delta, DiffFindOptions, DiffOptions, ObjectType, Oid, Repository, RepositoryState, Status,
    StatusOptions, SubmoduleIgnore, SubmoduleStatus, SubmoduleUpdate,
};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

pub fn open(path: &Path) -> Result<Repository> {
    Repository::open(path).with_context(|| format!("not a git repository: {}", path.display()))
}

// ---------------------------------------------------------------------------------------------
// Repo summary (repo tree badges)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeadInfo {
    Branch(String),
    Detached(#[serde(with = "super::oid_serde::oid")] Oid),
    Unborn(String),
}

impl HeadInfo {
    pub fn label(&self) -> String {
        match self {
            HeadInfo::Branch(b) => b.clone(),
            HeadInfo::Detached(o) => format!("({})", short(o)),
            HeadInfo::Unborn(b) => format!("{b} (no commits)"),
        }
    }
    pub fn branch(&self) -> Option<&str> {
        match self {
            HeadInfo::Branch(b) | HeadInfo::Unborn(b) => Some(b),
            HeadInfo::Detached(_) => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoSummary {
    pub head: HeadInfo,
    pub ahead: usize,
    pub behind: usize,
    pub dirty: bool,
    pub state: RepoOpState,
    pub worktrees: Vec<WorktreeInfo>,
}

/// URL of `origin`, or of the first remote if there is no origin.
pub fn primary_remote_url(repo: &Repository) -> Option<String> {
    if let Ok(r) = repo.find_remote("origin")
        && let Ok(u) = r.url()
    {
        return Some(u.to_string());
    }
    let names = repo.remotes().ok()?;
    let first = names.iter().flatten().flatten().next()?.to_string();
    repo.find_remote(&first).ok()?.url().ok().map(str::to_string)
}

pub fn head_info(repo: &Repository) -> HeadInfo {
    match repo.head() {
        Ok(h) => {
            if h.is_branch() {
                HeadInfo::Branch(h.shorthand().unwrap_or("HEAD").to_string())
            } else {
                HeadInfo::Detached(h.target().unwrap_or(Oid::ZERO_SHA1))
            }
        }
        Err(_) => {
            // Unborn branch: read the symbolic target of HEAD.
            let name = repo
                .find_reference("HEAD")
                .ok()
                .and_then(|r| {
                    r.symbolic_target().ok().flatten().map(|s| s.trim_start_matches("refs/heads/").to_string())
                })
                .unwrap_or_else(|| "HEAD".into());
            HeadInfo::Unborn(name)
        }
    }
}

impl RepoSummary {
    /// The summary of an open repo, built from what its view already read (no second scan).
    pub fn from_parts(refs: &RefsData, status: &StatusData) -> Self {
        let (ahead, behind) = refs.current_local().map(|b| (b.ahead, b.behind)).unwrap_or((0, 0));
        Self {
            head: refs.head.clone(),
            ahead,
            behind,
            dirty: !status.is_clean(),
            state: refs.state,
            worktrees: refs.worktrees.clone(),
        }
    }
}

/// [`summarize`] plus the primary remote URL, read from the same open repository.
pub fn summarize_with_remote(path: &Path) -> Result<(RepoSummary, Option<String>)> {
    let repo = open(path)?;
    Ok((summarize_repo(&repo), primary_remote_url(&repo)))
}

#[cfg(test)]
pub fn summarize(path: &Path) -> Result<RepoSummary> {
    Ok(summarize_repo(&open(path)?))
}

fn summarize_repo(repo: &Repository) -> RepoSummary {
    let head = head_info(repo);
    let (mut ahead, mut behind) = (0, 0);
    if let HeadInfo::Branch(name) = &head
        && let Ok(b) = repo.find_branch(name, BranchType::Local)
        && let (Some(local), Ok(up)) = (b.get().target(), b.upstream())
        && let Some(remote) = up.get().target()
        && let Ok((a, bh)) = repo.graph_ahead_behind(local, remote)
    {
        ahead = a;
        behind = bh;
    }
    let mut opts = StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(false).exclude_submodules(true);
    let dirty = repo.statuses(Some(&mut opts)).map(|s| !s.is_empty()).unwrap_or(false);
    RepoSummary { head, ahead, behind, dirty, state: RepoOpState::from(repo.state()), worktrees: worktrees(repo) }
}

// ---------------------------------------------------------------------------------------------
// Refs
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepoOpState {
    Clean,
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
}

impl From<RepositoryState> for RepoOpState {
    fn from(s: RepositoryState) -> Self {
        use RepositoryState as S;
        match s {
            S::Clean => Self::Clean,
            S::Merge => Self::Merge,
            S::Rebase | S::RebaseInteractive | S::RebaseMerge | S::ApplyMailbox | S::ApplyMailboxOrRebase => {
                Self::Rebase
            }
            S::CherryPick | S::CherryPickSequence => Self::CherryPick,
            S::Revert | S::RevertSequence => Self::Revert,
            S::Bisect => Self::Bisect,
        }
    }
}

impl RepoOpState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Clean => "",
            Self::Merge => "MERGING",
            Self::Rebase => "REBASING",
            Self::CherryPick => "CHERRY-PICKING",
            Self::Revert => "REVERTING",
            Self::Bisect => "BISECTING",
        }
    }
    /// The git subcommand whose `--continue`/`--abort` resolves this state.
    pub fn command(self) -> Option<&'static str> {
        match self {
            Self::Merge => Some("merge"),
            Self::Rebase => Some("rebase"),
            Self::CherryPick => Some("cherry-pick"),
            Self::Revert => Some("revert"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalBranch {
    pub name: String,
    #[serde(with = "super::oid_serde::opt")]
    pub oid: Option<Oid>,
    pub upstream: Option<String>,
    pub upstream_gone: bool,
    pub ahead: usize,
    pub behind: usize,
    pub is_head: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteBranch {
    /// Full short name, e.g. `origin/feature/x`.
    pub name: String,
    /// Branch part, e.g. `feature/x`.
    pub branch: String,
    #[serde(with = "super::oid_serde::opt")]
    pub oid: Option<Oid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteInfo {
    pub name: String,
    pub url: String,
    pub branches: Vec<RemoteBranch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagInfo {
    pub name: String,
    /// The commit the tag ultimately points at.
    #[serde(with = "super::oid_serde::opt")]
    pub oid: Option<Oid>,
    pub annotated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StashInfo {
    pub index: usize,
    pub message: String,
    #[serde(with = "super::oid_serde::oid")]
    pub oid: Oid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub name: String,
    pub path: PathBuf,
    pub branch: Option<String>,
    pub locked: bool,
    pub prunable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmoduleInfo {
    pub path: String,
    pub url: String,
    pub initialized: bool,
    pub dirty: bool,
    /// The checked-out commit differs from the one recorded in the superproject.
    pub out_of_date: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefsData {
    pub head: HeadInfo,
    #[serde(with = "super::oid_serde::opt")]
    pub head_oid: Option<Oid>,
    pub state: RepoOpState,
    pub locals: Vec<LocalBranch>,
    pub remotes: Vec<RemoteInfo>,
    pub tags: Vec<TagInfo>,
    pub stashes: Vec<StashInfo>,
    pub worktrees: Vec<WorktreeInfo>,
    pub submodules: Vec<SubmoduleInfo>,
    /// Paths of the submodules to offer to initialize (see [`uninitialized_submodules`]).
    #[serde(default)]
    pub needs_init: Vec<String>,
}

impl RefsData {
    pub fn current_local(&self) -> Option<&LocalBranch> {
        self.locals.iter().find(|b| b.is_head)
    }
}

pub fn refs(path: &Path) -> Result<RefsData> {
    // Repository is opened mutably because stash_foreach requires &mut.
    let mut repo = open(path)?;
    let head = head_info(&repo);
    let head_oid = repo.head().ok().and_then(|h| h.target());

    let mut locals = Vec::new();
    for b in repo.branches(Some(BranchType::Local))? {
        let (b, _) = b?;
        let name = b.name()?.unwrap_or("").to_string();
        let oid = b.get().target();
        let is_head = b.is_head();
        let upstream_cfg =
            repo.config().ok().and_then(|c| c.get_string(&format!("branch.{name}.merge")).ok()).is_some();
        let (mut upstream, mut ahead, mut behind, mut gone) = (None, 0, 0, false);
        match b.upstream() {
            Ok(up) => {
                upstream = up.name().ok().flatten().map(str::to_string);
                if let (Some(l), Some(r)) = (oid, up.get().target())
                    && let Ok((a, bh)) = repo.graph_ahead_behind(l, r)
                {
                    ahead = a;
                    behind = bh;
                }
            }
            Err(_) => gone = upstream_cfg,
        }
        locals.push(LocalBranch { name, oid, upstream, upstream_gone: gone, ahead, behind, is_head });
    }
    locals.sort_by_key(|a| natural_key(&a.name));

    let mut remotes = Vec::new();
    if let Ok(names) = repo.remotes() {
        for name in names.iter().flatten().flatten() {
            let url = repo.find_remote(name).ok().and_then(|r| r.url().ok().map(str::to_string)).unwrap_or_default();
            remotes.push(RemoteInfo { name: name.to_string(), url, branches: Vec::new() });
        }
    }
    for b in repo.branches(Some(BranchType::Remote))? {
        let (b, _) = b?;
        let Some(full) = b.name()?.map(str::to_string) else { continue };
        // Skip symbolic refs like origin/HEAD.
        if b.get().symbolic_target().ok().flatten().is_some() || full.ends_with("/HEAD") {
            continue;
        }
        let oid = b.get().target();
        if let Some(r) =
            remotes.iter_mut().filter(|r| full.starts_with(&format!("{}/", r.name))).max_by_key(|r| r.name.len())
        {
            let branch = full[r.name.len() + 1..].to_string();
            r.branches.push(RemoteBranch { name: full, branch, oid });
        }
    }
    for r in &mut remotes {
        r.branches.sort_by_key(|a| natural_key(&a.branch));
    }

    let mut tags = Vec::new();
    let _ = repo.tag_foreach(|oid, name| {
        let name = String::from_utf8_lossy(name).trim_start_matches("refs/tags/").to_string();
        let (target, annotated) = match repo.find_object(oid, None) {
            Ok(obj) => {
                let annotated = obj.kind() == Some(ObjectType::Tag);
                (obj.peel_to_commit().ok().map(|c| c.id()), annotated)
            }
            Err(_) => (None, false),
        };
        tags.push(TagInfo { name, oid: target, annotated });
        true
    });
    tags.sort_by_key(|t| std::cmp::Reverse(natural_key(&t.name)));

    let worktrees = worktrees(&repo);
    let submodules = submodules(&repo);
    let needs_init = uninitialized_submodules(&repo);
    let state = RepoOpState::from(repo.state());

    let mut stashes = Vec::new();
    let _ = repo.stash_foreach(|index, message, oid| {
        stashes.push(StashInfo { index, message: message.to_string(), oid: *oid });
        true
    });

    Ok(RefsData { head, head_oid, state, locals, remotes, tags, stashes, worktrees, submodules, needs_init })
}

pub fn worktrees(repo: &Repository) -> Vec<WorktreeInfo> {
    let mut out = Vec::new();
    let Ok(names) = repo.worktrees() else { return out };
    for name in names.iter().flatten().flatten() {
        let Ok(wt) = repo.find_worktree(name) else { continue };
        let path = wt.path().to_path_buf();
        let prunable = wt.validate().is_err();
        let locked = !matches!(wt.is_locked(), Ok(git2::WorktreeLockStatus::Unlocked));
        let branch =
            if prunable { None } else { Repository::open_from_worktree(&wt).ok().map(|r| head_info(&r).label()) };
        out.push(WorktreeInfo { name: name.to_string(), path, branch, locked, prunable });
    }
    out
}

/// Paths of the submodules that `git submodule update --init` would check out for the first
/// time. Leaves out those set to `update = none`, and `.gitmodules` entries that are not in the
/// index (git fails on them). Does not look for changes inside submodules, so it is quick.
pub fn uninitialized_submodules(repo: &Repository) -> Vec<String> {
    let Ok(subs) = repo.submodules() else { return Vec::new() };
    subs.iter()
        .filter(|sm| {
            sm.workdir_id().is_none()
                && sm.index_id().is_some()
                && !matches!(sm.update_strategy(), SubmoduleUpdate::None)
        })
        .map(|sm| sm.path().to_string_lossy().replace('\\', "/"))
        .collect()
}

fn submodules(repo: &Repository) -> Vec<SubmoduleInfo> {
    let mut out = Vec::new();
    let Ok(subs) = repo.submodules() else { return out };
    for sm in subs {
        let name = sm.name().unwrap_or("").to_string();
        let st = repo.submodule_status(&name, SubmoduleIgnore::None).unwrap_or(SubmoduleStatus::empty());
        let initialized = !st.contains(SubmoduleStatus::WD_UNINITIALIZED);
        let dirty = st.intersects(
            SubmoduleStatus::WD_INDEX_MODIFIED | SubmoduleStatus::WD_WD_MODIFIED | SubmoduleStatus::WD_UNTRACKED,
        );
        let out_of_date = initialized && st.contains(SubmoduleStatus::WD_MODIFIED);
        out.push(SubmoduleInfo {
            path: sm.path().to_string_lossy().replace('\\', "/"),
            url: sm.url().ok().flatten().unwrap_or("").to_string(),
            initialized,
            dirty,
            out_of_date,
        });
    }
    out
}

/// Sort key that orders `v2` before `v10`.
fn natural_key(s: &str) -> Vec<(u8, u64, String)> {
    let mut out = Vec::new();
    let mut num = String::new();
    let mut txt = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            if !txt.is_empty() {
                out.push((1, 0, std::mem::take(&mut txt).to_lowercase()));
            }
            num.push(ch);
        } else {
            if !num.is_empty() {
                out.push((0, num.parse().unwrap_or(u64::MAX), String::new()));
                num.clear();
            }
            txt.push(ch);
        }
    }
    if !txt.is_empty() {
        out.push((1, 0, txt.to_lowercase()));
    }
    if !num.is_empty() {
        out.push((0, num.parse().unwrap_or(u64::MAX), String::new()));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Working tree status
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub old_path: Option<String>,
    /// One of M A D R T ? U
    pub kind: char,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatusData {
    pub unstaged: Vec<FileEntry>,
    pub staged: Vec<FileEntry>,
    pub conflicted: Vec<FileEntry>,
}

impl StatusData {
    pub fn is_clean(&self) -> bool {
        self.unstaged.is_empty() && self.staged.is_empty() && self.conflicted.is_empty()
    }
    pub fn total(&self) -> usize {
        self.unstaged.len() + self.staged.len() + self.conflicted.len()
    }
}

pub fn status(path: &Path) -> Result<StatusData> {
    let repo = open(path)?;
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .renames_head_to_index(true)
        .renames_index_to_workdir(true)
        .exclude_submodules(false);
    let statuses = repo.statuses(Some(&mut opts))?;
    let mut data = StatusData::default();
    for e in statuses.iter() {
        let s = e.status();
        let path = e.path().unwrap_or("").to_string();
        if s.contains(Status::CONFLICTED) {
            data.conflicted.push(FileEntry { path, old_path: None, kind: 'U' });
            continue;
        }
        let idx = if s.contains(Status::INDEX_NEW) {
            Some('A')
        } else if s.contains(Status::INDEX_DELETED) {
            Some('D')
        } else if s.contains(Status::INDEX_RENAMED) {
            Some('R')
        } else if s.contains(Status::INDEX_TYPECHANGE) {
            Some('T')
        } else if s.contains(Status::INDEX_MODIFIED) {
            Some('M')
        } else {
            None
        };
        if let Some(k) = idx {
            let (p, old) = match e.head_to_index() {
                Some(d) if k == 'R' => (
                    d.new_file().path().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or(path.clone()),
                    d.old_file().path().map(|p| p.to_string_lossy().replace('\\', "/")),
                ),
                _ => (path.clone(), None),
            };
            data.staged.push(FileEntry { path: p, old_path: old, kind: k });
        }
        let wt = if s.contains(Status::WT_NEW) {
            Some('?')
        } else if s.contains(Status::WT_DELETED) {
            Some('D')
        } else if s.contains(Status::WT_RENAMED) {
            Some('R')
        } else if s.contains(Status::WT_TYPECHANGE) {
            Some('T')
        } else if s.contains(Status::WT_MODIFIED) {
            Some('M')
        } else {
            None
        };
        if let Some(k) = wt {
            let (p, old) = match e.index_to_workdir() {
                Some(d) if k == 'R' => (
                    d.new_file().path().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or(path.clone()),
                    d.old_file().path().map(|p| p.to_string_lossy().replace('\\', "/")),
                ),
                _ => (path.clone(), None),
            };
            data.unstaged.push(FileEntry { path: p, old_path: old, kind: k });
        }
    }
    Ok(data)
}

// ---------------------------------------------------------------------------------------------
// Log
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitRow {
    #[serde(with = "super::oid_serde::oid")]
    pub oid: Oid,
    #[serde(with = "super::oid_serde::small")]
    pub parents: SmallVec<[Oid; 2]>,
    pub author: String,
    pub time: i64,
    pub summary: String,
}

/// Load one page of history (date order, children before parents). The app streams pages from
/// a single long-lived [`super::log::LogStream`]; this one-shot form is for tests and tools.
#[cfg(test)]
pub fn log_page(path: &Path, all: bool, skip: usize, limit: usize) -> Result<(Vec<CommitRow>, bool)> {
    let mut s = super::log::LogStream::start(path, all)?;
    if skip > 0 {
        s.next_page(skip)?;
    }
    s.next_page(limit)
}

#[derive(Debug, Clone)]
pub struct CommitDetail {
    pub oid: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
    pub author_email: String,
    pub author_time: i64,
    pub committer: String,
    pub commit_time: i64,
    pub message: String,
    pub files: Vec<FileEntry>,
}

pub fn commit_detail(path: &Path, oid: Oid) -> Result<CommitDetail> {
    let repo = open(path)?;
    let c = repo.find_commit(oid)?;
    let tree = c.tree()?;
    let parent_tree = c.parent(0).ok().map(|p| p.tree()).transpose()?;
    let mut diff = repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), None)?;
    let mut find = DiffFindOptions::new();
    find.renames(true);
    diff.find_similar(Some(&mut find))?;
    let files = diff
        .deltas()
        .map(|d| {
            let kind = delta_char(d.status());
            let p = |f: git2::DiffFile| f.path().map(|p| p.to_string_lossy().replace('\\', "/"));
            let path = p(d.new_file()).or_else(|| p(d.old_file())).unwrap_or_default();
            let old_path = if kind == 'R' { p(d.old_file()) } else { None };
            FileEntry { path, old_path, kind }
        })
        .collect();
    Ok(CommitDetail {
        oid,
        parents: c.parent_ids().collect(),
        author: c.author().name().unwrap_or("").to_string(),
        author_email: c.author().email().unwrap_or("").to_string(),
        author_time: c.author().when().seconds(),
        committer: c.committer().name().unwrap_or("").to_string(),
        commit_time: c.time().seconds(),
        message: c.message().unwrap_or("").to_string(),
        files,
    })
}

/// Full message of a commit (used to prefill amend).
pub fn commit_message(path: &Path, rev: &str) -> Result<String> {
    let repo = open(path)?;
    let obj = repo.revparse_single(rev)?;
    let c = obj.peel_to_commit()?;
    Ok(c.message().unwrap_or("").to_string())
}

fn delta_char(d: Delta) -> char {
    match d {
        Delta::Added => 'A',
        Delta::Deleted => 'D',
        Delta::Modified => 'M',
        Delta::Renamed => 'R',
        Delta::Copied => 'C',
        Delta::Typechange => 'T',
        Delta::Untracked => '?',
        Delta::Conflicted => 'U',
        _ => 'M',
    }
}

// ---------------------------------------------------------------------------------------------
// Diffs
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffSource {
    /// Index -> working tree.
    Unstaged,
    /// HEAD -> index.
    Staged,
    /// A commit against its first parent.
    Commit(Oid),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// ' ', '+', '-', or '\\' (no newline at end of file).
    pub origin: char,
    pub text: String,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// The full `@@ ... @@ section` header line.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub old_path: String,
    pub binary: bool,
    pub untracked: bool,
    pub hunks: Vec<Hunk>,
}

pub fn file_diff(path: &Path, source: &DiffSource, file: &str, ignore_ws: bool) -> Result<FileDiff> {
    let repo = open(path)?;
    let mut opts = DiffOptions::new();
    opts.pathspec(file).disable_pathspec_match(true).context_lines(3).ignore_whitespace(ignore_ws);
    let diff = match source {
        DiffSource::Unstaged => {
            opts.include_untracked(true).show_untracked_content(true).recurse_untracked_dirs(true);
            repo.diff_index_to_workdir(None, Some(&mut opts))?
        }
        DiffSource::Staged => {
            let head = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
            repo.diff_tree_to_index(head.as_ref(), None, Some(&mut opts))?
        }
        DiffSource::Commit(oid) => {
            let c = repo.find_commit(*oid)?;
            let tree = c.tree()?;
            let parent = c.parent(0).ok().map(|p| p.tree()).transpose()?;
            repo.diff_tree_to_tree(parent.as_ref(), Some(&tree), Some(&mut opts))?
        }
    };
    let mut out = FileDiff { path: file.to_string(), old_path: file.to_string(), ..Default::default() };
    for idx in 0..diff.deltas().len() {
        let delta = diff.get_delta(idx).expect("delta in range");
        out.untracked |= delta.status() == Delta::Untracked;
        if let Some(p) = delta.old_file().path() {
            out.old_path = p.to_string_lossy().replace('\\', "/");
        }
        let Some(patch) = git2::Patch::from_diff(&diff, idx)? else {
            out.binary = true;
            continue;
        };
        if patch.delta().flags().is_binary() {
            out.binary = true;
            continue;
        }
        for h in 0..patch.num_hunks() {
            let (hunk, n) = patch.hunk(h)?;
            let mut lines = Vec::with_capacity(n);
            for l in 0..n {
                let line = patch.line_in_hunk(h, l)?;
                let raw = String::from_utf8_lossy(line.content());
                let (origin, text) = match line.origin() {
                    '+' | '-' | ' ' => (line.origin(), raw.trim_end_matches(['\n', '\r']).to_string()),
                    '=' | '>' | '<' => ('\\', "\\ No newline at end of file".to_string()),
                    _ => continue,
                };
                lines.push(DiffLine { origin, text, old_no: line.old_lineno(), new_no: line.new_lineno() });
            }
            out.hunks.push(Hunk {
                old_start: hunk.old_start(),
                old_lines: hunk.old_lines(),
                new_start: hunk.new_start(),
                new_lines: hunk.new_lines(),
                header: String::from_utf8_lossy(hunk.header()).trim_end().to_string(),
                lines,
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Delete safety
// ---------------------------------------------------------------------------------------------

/// Everything that would be lost if this clone's folder were deleted.
pub fn delete_warnings(path: &Path) -> Result<Vec<String>> {
    let repo = open(path)?;
    let mut warnings = Vec::new();

    let mut opts = StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(false).exclude_submodules(true);
    let n = repo.statuses(Some(&mut opts))?.len();
    if n > 0 {
        warnings.push(format!("{n} uncommitted change(s) in the working tree"));
    }

    // Commits on local branches that are not reachable from any remote-tracking ref.
    let remote_tips: Vec<Oid> =
        repo.branches(Some(BranchType::Remote))?.flatten().filter_map(|(b, _)| b.get().target()).collect();
    for b in repo.branches(Some(BranchType::Local))?.flatten() {
        let (b, _) = b;
        let Some(tip) = b.get().target() else { continue };
        let name = b.name().ok().flatten().unwrap_or("?").to_string();
        let mut walk = repo.revwalk()?;
        walk.push(tip)?;
        for t in &remote_tips {
            let _ = walk.hide(*t);
        }
        let count = walk.take(1000).count();
        if count > 0 {
            let plus = if count >= 1000 { "+" } else { "" };
            warnings.push(format!("branch '{name}' has {count}{plus} commit(s) not on any remote"));
        }
    }

    let mut repo = repo;
    let mut stashes = 0;
    let _ = repo.stash_foreach(|_, _, _| {
        stashes += 1;
        true
    });
    if stashes > 0 {
        warnings.push(format!("{stashes} stash(es)"));
    }
    let wts = worktrees(&repo);
    if !wts.is_empty() {
        warnings.push(format!(
            "{} linked worktree(s) depend on this clone: {}",
            wts.len(),
            wts.iter().map(|w| w.path.display().to_string()).collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(warnings)
}

/// For a linked worktree, the path of the main working tree that owns it.
pub fn main_worktree_of(path: &Path) -> Option<PathBuf> {
    let repo = open(path).ok()?;
    if !repo.is_worktree() {
        return None;
    }
    let common = repo.commondir();
    common.parent().map(Path::to_path_buf)
}

pub fn short(oid: &Oid) -> String {
    let s = oid.to_string();
    s[..s.len().min(8)].to_string()
}
