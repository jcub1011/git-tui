//! Typed constructors for every mutating git operation. Each returns an [`Op`]: one or more
//! CLI commands run in sequence (stopping at the first failure).

use std::path::Path;

use super::cli::GitCmd;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    /// Local and fast: no log window unless it fails.
    Quick,
    /// Network or long-running: output is streamed to the log window.
    Streaming,
}

/// Network operations that change a repo's ahead/behind counts, shown as in progress in the
/// Branches and Repos panes while they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    Fetch,
    Pull,
    Push,
}

impl SyncKind {
    pub fn progress_label(self) -> &'static str {
        match self {
            Self::Fetch => "Fetching…",
            Self::Pull => "Pulling…",
            Self::Push => "Pushing…",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Op {
    pub label: String,
    pub cmds: Vec<GitCmd>,
    pub kind: OpKind,
    pub sync: Option<SyncKind>,
    /// Writes the index (takes `index.lock`): such ops run one at a time per repo.
    pub index: bool,
}

impl Op {
    fn quick(label: impl Into<String>, cmds: Vec<GitCmd>) -> Self {
        Self { label: label.into(), cmds, kind: OpKind::Quick, sync: None, index: false }
    }
    fn streaming(label: impl Into<String>, cmds: Vec<GitCmd>) -> Self {
        Self { label: label.into(), cmds, kind: OpKind::Streaming, sync: None, index: false }
    }
    fn writes_index(mut self) -> Self {
        self.index = true;
        self
    }
    fn syncs(mut self, kind: SyncKind) -> Self {
        self.sync = Some(kind);
        self
    }
}

fn g(cwd: &Path, args: &[&str]) -> GitCmd {
    GitCmd::new(cwd, args.iter().copied())
}

fn g_paths(cwd: &Path, args: &[&str], paths: &[String]) -> GitCmd {
    let mut v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    v.push("--".into());
    v.extend(paths.iter().cloned());
    GitCmd::new(cwd, v)
}

// --- branches ---------------------------------------------------------------------------------

pub fn checkout(cwd: &Path, rev: &str) -> Op {
    Op::quick(format!("Checkout {rev}"), vec![g(cwd, &["checkout", rev])])
}

pub fn checkout_detached(cwd: &Path, rev: &str) -> Op {
    Op::quick(format!("Checkout {rev}"), vec![g(cwd, &["checkout", "--detach", rev])])
}

pub fn create_branch(cwd: &Path, name: &str, start: &str, switch: bool) -> Op {
    let cmd = if switch { g(cwd, &["checkout", "-b", name, start]) } else { g(cwd, &["branch", name, start]) };
    Op::quick(format!("Create branch {name}"), vec![cmd])
}

pub fn rename_branch(cwd: &Path, old: &str, new: &str) -> Op {
    Op::quick(format!("Rename {old} → {new}"), vec![g(cwd, &["branch", "-m", old, new])])
}

pub fn delete_branch(cwd: &Path, name: &str, force: bool) -> Op {
    Op::quick(format!("Delete branch {name}"), vec![g(cwd, &["branch", if force { "-D" } else { "-d" }, name])])
}

pub fn set_upstream(cwd: &Path, branch: &str, upstream: &str) -> Op {
    Op::quick(format!("Set upstream of {branch}"), vec![g(cwd, &["branch", "-u", upstream, branch])])
}

/// Check out a remote branch as a new local tracking branch.
pub fn checkout_tracking(cwd: &Path, remote_branch: &str, local: &str) -> Op {
    Op::quick(format!("Checkout {remote_branch}"), vec![g(cwd, &["checkout", "-b", local, "--track", remote_branch])])
}

// --- remotes ----------------------------------------------------------------------------------

pub fn fetch_all(cwd: &Path) -> Op {
    Op::streaming("Fetch all", vec![g(cwd, &["fetch", "--all", "--prune", "--progress"])]).syncs(SyncKind::Fetch)
}

/// The background fetch. One connection at a time, whatever the user's `fetch.parallel`; no
/// pruning and no `FETCH_HEAD`, so it only ever adds commits; and no repository maintenance,
/// which could outlast the time limit.
pub fn auto_fetch_cmd(cwd: &Path) -> GitCmd {
    g(cwd, &["fetch", "--all", "--jobs=1", "--no-write-fetch-head", "--no-auto-maintenance"])
}

pub fn fetch_remote(cwd: &Path, remote: &str) -> Op {
    Op::streaming(format!("Fetch {remote}"), vec![g(cwd, &["fetch", "--prune", "--progress", remote])])
        .syncs(SyncKind::Fetch)
}

pub fn pull(cwd: &Path) -> Op {
    Op::streaming("Pull", vec![g(cwd, &["pull", "--progress"])]).syncs(SyncKind::Pull)
}

/// Fast-forward a branch that is not checked out to its upstream.
pub fn fast_forward(cwd: &Path, remote: &str, remote_branch: &str, local: &str) -> Op {
    let spec = format!("{remote_branch}:{local}");
    Op::streaming(format!("Fast-forward {local}"), vec![g(cwd, &["fetch", "--progress", remote, &spec])])
        .syncs(SyncKind::Fetch)
}

/// Push `local` to `remote`/`remote_branch`, optionally recording it as the upstream.
pub fn push(cwd: &Path, remote: &str, local: &str, remote_branch: &str, set_upstream: bool, force: bool) -> Op {
    let mut args = vec!["push", "--progress"];
    if force {
        args.push("--force-with-lease");
    }
    if set_upstream {
        args.push("-u");
    }
    let spec = format!("refs/heads/{local}:refs/heads/{remote_branch}");
    args.extend([remote, spec.as_str()]);
    Op::streaming(format!("Push {local} → {remote}/{remote_branch}"), vec![g(cwd, &args)]).syncs(SyncKind::Push)
}

pub fn delete_remote_branch(cwd: &Path, remote: &str, branch: &str) -> Op {
    Op::streaming(
        format!("Delete {remote}/{branch}"),
        vec![g(cwd, &["push", "--progress", remote, "--delete", branch])],
    )
}

pub fn remote_add(cwd: &Path, name: &str, url: &str) -> Op {
    Op::quick(format!("Add remote {name}"), vec![g(cwd, &["remote", "add", name, url])])
}

pub fn remote_remove(cwd: &Path, name: &str) -> Op {
    Op::quick(format!("Remove remote {name}"), vec![g(cwd, &["remote", "remove", name])])
}

pub fn remote_rename(cwd: &Path, old: &str, new: &str) -> Op {
    Op::quick(format!("Rename remote {old}"), vec![g(cwd, &["remote", "rename", old, new])])
}

// --- tags -------------------------------------------------------------------------------------

pub fn tag_create(cwd: &Path, name: &str, target: &str, message: Option<&str>) -> Op {
    let cmd = match message.filter(|m| !m.trim().is_empty()) {
        Some(m) => g(cwd, &["tag", "-a", name, target, "-m", m]),
        None => g(cwd, &["tag", name, target]),
    };
    Op::quick(format!("Create tag {name}"), vec![cmd])
}

pub fn tag_delete(cwd: &Path, name: &str) -> Op {
    Op::quick(format!("Delete tag {name}"), vec![g(cwd, &["tag", "-d", name])])
}

pub fn tag_push(cwd: &Path, remote: &str, name: &str) -> Op {
    let spec = format!("refs/tags/{name}");
    Op::streaming(format!("Push tag {name}"), vec![g(cwd, &["push", "--progress", remote, &spec])])
}

pub fn tag_delete_remote(cwd: &Path, remote: &str, name: &str) -> Op {
    let spec = format!("refs/tags/{name}");
    Op::streaming(format!("Delete remote tag {name}"), vec![g(cwd, &["push", "--progress", remote, "--delete", &spec])])
}

// --- stash ------------------------------------------------------------------------------------

pub fn stash_push(cwd: &Path, message: &str, include_untracked: bool) -> Op {
    let mut args = vec!["stash", "push"];
    if include_untracked {
        args.push("--include-untracked");
    }
    if !message.trim().is_empty() {
        args.extend(["-m", message]);
    }
    Op::quick("Stash", vec![g(cwd, &args)])
}

pub fn stash_apply(cwd: &Path, index: usize, pop: bool) -> Op {
    let r = format!("stash@{{{index}}}");
    Op::quick(
        if pop { "Pop stash" } else { "Apply stash" },
        vec![g(cwd, &["stash", if pop { "pop" } else { "apply" }, &r])],
    )
}

pub fn stash_drop(cwd: &Path, index: usize) -> Op {
    let r = format!("stash@{{{index}}}");
    Op::quick("Drop stash", vec![g(cwd, &["stash", "drop", &r])])
}

// --- merge / rebase / history -----------------------------------------------------------------

pub fn merge(cwd: &Path, rev: &str) -> Op {
    Op::quick(format!("Merge {rev}"), vec![g(cwd, &["merge", "--no-edit", rev])])
}

pub fn rebase(cwd: &Path, onto: &str) -> Op {
    Op::quick(format!("Rebase onto {onto}"), vec![g(cwd, &["rebase", onto])])
}

/// `action` is "continue", "abort", or "skip"; `command` is merge/rebase/cherry-pick/revert.
pub fn sequencer(cwd: &Path, command: &str, action: &str) -> Op {
    let flag = format!("--{action}");
    Op::quick(format!("{command} {action}"), vec![g(cwd, &[command, &flag])])
}

pub fn cherry_pick(cwd: &Path, rev: &str) -> Op {
    Op::quick(format!("Cherry-pick {rev}"), vec![g(cwd, &["cherry-pick", rev])])
}

pub fn revert(cwd: &Path, rev: &str, is_merge: bool) -> Op {
    let mut args = vec!["revert", "--no-edit"];
    if is_merge {
        args.extend(["-m", "1"]);
    }
    args.push(rev);
    Op::quick(format!("Revert {rev}"), vec![g(cwd, &args)])
}

pub fn reset(cwd: &Path, mode: &str, rev: &str) -> Op {
    let flag = format!("--{mode}");
    Op::quick(format!("Reset --{mode} {rev}"), vec![g(cwd, &["reset", &flag, rev])])
}

// --- working tree -----------------------------------------------------------------------------

pub fn stage(cwd: &Path, paths: &[String]) -> Op {
    Op::quick("Stage", vec![g_paths(cwd, &["add", "-A"], paths)]).writes_index()
}

pub fn stage_all(cwd: &Path) -> Op {
    Op::quick("Stage all", vec![g(cwd, &["add", "-A"])]).writes_index()
}

pub fn unstage(cwd: &Path, paths: &[String], unborn: bool) -> Op {
    let cmd = if unborn {
        g_paths(cwd, &["rm", "--cached", "-r", "-q"], paths)
    } else {
        g_paths(cwd, &["restore", "--staged"], paths)
    };
    Op::quick("Unstage", vec![cmd]).writes_index()
}

pub fn unstage_all(cwd: &Path, unborn: bool) -> Op {
    let cmd = if unborn { g(cwd, &["rm", "--cached", "-r", "-q", "."]) } else { g(cwd, &["reset", "-q"]) };
    Op::quick("Unstage all", vec![cmd]).writes_index()
}

/// Discard working-tree changes. Tracked files are restored from the index; untracked files are
/// removed.
pub fn discard(cwd: &Path, tracked: &[String], untracked: &[String]) -> Op {
    let mut cmds = Vec::new();
    if !tracked.is_empty() {
        cmds.push(g_paths(cwd, &["restore", "--worktree"], tracked));
    }
    if !untracked.is_empty() {
        cmds.push(g_paths(cwd, &["clean", "-f", "-q"], untracked));
    }
    Op::quick("Discard changes", cmds).writes_index()
}

/// Apply a partial patch. `cached` targets the index; `reverse` un-applies it.
pub fn apply_patch(cwd: &Path, patch: String, cached: bool, reverse: bool, intent_to_add: Option<&str>) -> Op {
    let mut cmds = Vec::new();
    if let Some(p) = intent_to_add {
        cmds.push(g(cwd, &["add", "-N", "--", p]));
    }
    let mut args = vec!["apply", "--recount", "--whitespace=nowarn"];
    if cached {
        args.push("--cached");
    }
    if reverse {
        args.push("-R");
    }
    args.push("-");
    cmds.push(g(cwd, &args).with_stdin(patch));
    let label = match (cached, reverse) {
        (true, false) => "Stage lines",
        (true, true) => "Unstage lines",
        _ => "Discard lines",
    };
    Op::quick(label, cmds).writes_index()
}

pub fn commit(cwd: &Path, message: &str, amend: bool) -> Op {
    let mut args = vec!["commit", "-F", "-"];
    if amend {
        args.push("--amend");
    }
    Op::quick(
        if amend { "Amend commit" } else { "Commit" },
        vec![g(cwd, &args).with_stdin(message.as_bytes().to_vec())],
    )
    .writes_index()
}

// --- identity ---------------------------------------------------------------------------------

/// Commit as `name <email>` in this repo (its `.git/config`, shared by its worktrees).
pub fn set_local_identity(cwd: &Path, name: &str, email: &str) -> Op {
    Op::quick(
        "Set repo identity",
        vec![g(cwd, &["config", "--local", "user.name", name]), g(cwd, &["config", "--local", "user.email", email])],
    )
}

/// Remove the repo's own `keys` (e.g. `user.name`) so the global identity applies. Each key
/// must exist locally: `--unset` fails on a missing key.
pub fn unset_local_identity(cwd: &Path, keys: &[&str]) -> Op {
    Op::quick("Use global identity", keys.iter().map(|k| g(cwd, &["config", "--local", "--unset", k])).collect())
}

pub fn take_side(cwd: &Path, path: &str, ours: bool) -> Op {
    let side = if ours { "--ours" } else { "--theirs" };
    Op::quick(
        format!("Take {} for {path}", if ours { "ours" } else { "theirs" }),
        vec![g(cwd, &["checkout", side, "--", path]), g(cwd, &["add", "--", path])],
    )
}

pub fn mark_resolved(cwd: &Path, path: &str) -> Op {
    Op::quick(format!("Mark {path} resolved"), vec![g(cwd, &["add", "--", path])])
}

// --- worktrees --------------------------------------------------------------------------------

pub fn worktree_add(cwd: &Path, path: &str, branch: &str, new_branch: bool, start: &str) -> Op {
    let args: Vec<&str> = if new_branch {
        vec!["worktree", "add", "-b", branch, path, start]
    } else {
        vec!["worktree", "add", path, branch]
    };
    Op::quick(format!("Add worktree {path}"), vec![g(cwd, &args)])
}

pub fn worktree_remove(cwd: &Path, path: &str, force: bool) -> Op {
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(path);
    Op::quick("Remove worktree", vec![g(cwd, &args)])
}

pub fn worktree_prune(cwd: &Path) -> Op {
    Op::quick("Prune worktrees", vec![g(cwd, &["worktree", "prune", "-v"])])
}

pub fn worktree_lock(cwd: &Path, path: &str, lock: bool) -> Op {
    Op::quick(
        if lock { "Lock worktree" } else { "Unlock worktree" },
        vec![g(cwd, &["worktree", if lock { "lock" } else { "unlock" }, path])],
    )
}

// --- submodules -------------------------------------------------------------------------------

pub fn submodule_update(cwd: &Path, path: Option<&str>) -> Op {
    let mut args = vec!["submodule", "update", "--init", "--recursive", "--progress"];
    if let Some(p) = path {
        args.extend(["--", p]);
    }
    Op::streaming("Update submodules", vec![g(cwd, &args)])
}

/// Initialize and check out just the submodules at `paths`, and any nested inside them.
pub fn submodule_init(cwd: &Path, paths: &[String]) -> Op {
    let args = ["submodule", "update", "--init", "--recursive", "--progress"];
    Op::streaming("Initialize submodules", vec![g_paths(cwd, &args, paths)])
}

pub fn submodule_sync(cwd: &Path) -> Op {
    Op::quick("Sync submodules", vec![g(cwd, &["submodule", "sync", "--recursive"])])
}

pub fn submodule_add(cwd: &Path, url: &str, path: &str) -> Op {
    let mut args = vec!["submodule", "add", "--progress", url];
    if !path.trim().is_empty() {
        args.push(path);
    }
    Op::streaming("Add submodule", vec![g(cwd, &args)])
}

pub fn submodule_deinit(cwd: &Path, path: &str) -> Op {
    Op::quick("Deinit submodule", vec![g(cwd, &["submodule", "deinit", "-f", "--", path])])
}

// --- clone ------------------------------------------------------------------------------------

pub fn clone(parent: &Path, url: &str, folder: &str, branch: Option<&str>) -> Op {
    let mut args = vec!["clone", "--progress"];
    if let Some(b) = branch.filter(|b| !b.trim().is_empty()) {
        args.extend(["--branch", b]);
    }
    args.extend(["--", url, folder]);
    Op::streaming(format!("Clone {url}"), vec![g(parent, &args)])
}
