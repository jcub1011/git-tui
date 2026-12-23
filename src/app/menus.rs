//! Context menus (right-click or `m`) and default actions (Enter or double-click) per row type.

use super::App;
use super::actions::{Action, After, AliasTarget, FormKind};
use super::modal::{Menu, MenuItem, Modal};
use super::view::{DetailRow, FileSection, RefRow, RefSection};
use crate::git::ops;
use crate::git::read::{DiffSource, RepoOpState, short};
use crate::workspace::tree::TreeRow;

impl App {
    fn push_menu(&mut self, title: impl Into<String>, x: u16, y: u16, items: Vec<MenuItem>) {
        if items.iter().any(|i| i.action.is_some()) {
            self.modals.push(Modal::Menu(Menu::new(title, x, y, items)));
        }
    }

    // ----- History column header -----

    pub fn history_header_menu(&mut self, x: u16, y: u16) {
        use crate::ui::hit::Column;
        let h = self.config.ui.history;
        let check = |on: bool, name: &str| format!("{} {name}", if on { "☑" } else { "☐" });
        let items = vec![
            MenuItem::new(check(h.show_sha, "SHA"), Action::ToggleHistoryColumn(Column::Sha)),
            MenuItem::new(check(h.show_author, "Author"), Action::ToggleHistoryColumn(Column::Author)),
            MenuItem::new(check(h.show_date, "Date"), Action::ToggleHistoryColumn(Column::Date)),
            MenuItem::sep(),
            MenuItem::new("Fit Graph to Lanes", Action::ResetHistoryColumn(Column::Graph)),
            MenuItem::new("Reset Column Widths", Action::ResetHistoryColumns),
        ];
        self.push_menu("Columns", x, y, items);
    }

    // ----- Repos pane -----

    pub fn repos_header_menu(&mut self, x: u16, y: u16) {
        let items = vec![
            MenuItem::new("Clone New Repo…", Action::OpenForm(FormKind::CloneNew)),
            MenuItem::new("Clone From Azure DevOps…", Action::BrowseAzure),
            MenuItem::new("Add Existing Clone…", Action::OpenForm(FormKind::AddExisting)),
            MenuItem::new("Add Existing Clone (Folder Picker)…", Action::AddExistingBrowse),
            MenuItem::sep(),
            MenuItem::new("Refresh All", Action::Refresh),
            MenuItem::new("Auto-Fetch Settings…", Action::OpenForm(FormKind::AutoFetch)),
            MenuItem::new("AI Settings…", Action::OpenAiSettings),
        ];
        self.push_menu("Repos", x, y, items);
    }

    // ----- Commit message -----

    pub fn message_menu(&mut self, x: u16, y: u16) {
        let Some(v) = &self.view else { return };
        let mut items = Vec::new();
        if v.ai_pending {
            items.push(MenuItem::new("Cancel Generation", Action::AiCancel));
        } else {
            items.push(MenuItem::new("Generate Commit Message", Action::AiCommitMessage));
        }
        if v.message_backup.is_some() {
            items.push(MenuItem::new("Restore Previous Message", Action::AiUndo));
        }
        if !v.ai_pending && v.message.selection().is_some() {
            items.push(MenuItem::sep());
            items.push(MenuItem::new("Cut", Action::MessageCut));
            items.push(MenuItem::new("Copy", Action::MessageCopy));
        }
        items.push(MenuItem::sep());
        items.push(MenuItem::new("Git Config…", Action::OpenGitConfig(v.path.clone())));
        items.push(MenuItem::new("AI Settings…", Action::OpenAiSettings));
        self.push_menu("Commit Message", x, y, items);
    }

    pub fn tree_menu(&mut self, idx: usize, x: u16, y: u16) {
        let Some(row) = self.tree_rows.get(idx).cloned() else { return };
        let mut items = Vec::new();
        match row {
            TreeRow::Group { key, .. } => {
                let url_hint = self
                    .entries
                    .iter()
                    .find(|e| e.group_key() == key)
                    .and_then(|e| git2::Repository::open(&e.path).ok())
                    .and_then(|r| crate::git::read::primary_remote_url(&r));
                if let Some(u) = url_hint {
                    items.push(MenuItem::new("Clone Another Copy…", Action::CloneLike(u)));
                }
                items.push(MenuItem::new("Fetch All Clones", Action::FetchGroup(key.clone())));
                items.push(MenuItem::new("Collapse / Expand", Action::ToggleGroup(key.clone())));
                if key != crate::workspace::tree::NO_REMOTE_KEY {
                    items.push(MenuItem::sep());
                    items.push(MenuItem::new(
                        "Set Group Alias…",
                        Action::OpenForm(FormKind::Alias(AliasTarget::Group(key))),
                    ));
                }
            }
            TreeRow::Clone { entry, single, .. } => {
                let e = &self.entries[entry];
                let p = e.path.clone();
                if e.missing {
                    items.push(MenuItem::new("Locate…", Action::OpenForm(FormKind::Locate(p.clone()))));
                    items.push(MenuItem::new("Remove Repo", Action::RemoveRepo(p)));
                } else {
                    items.push(MenuItem::new("Open", Action::OpenRepo(p.clone())));
                    items.push(MenuItem::new("Fetch", Action::run(ops::fetch_all(&p), &p)));
                    items.push(MenuItem::new("Pull", Action::run(ops::pull(&p), &p)));
                    let repo = git2::Repository::open(&p).ok();
                    items.extend(repo.as_ref().and_then(|r| submodule_init_item(r, &p)));
                    items.push(MenuItem::sep());
                    if let Some(u) = repo.as_ref().and_then(crate::git::read::primary_remote_url) {
                        items.push(MenuItem::new("Clone Another Copy…", Action::CloneLike(u)));
                    }
                    items.push(MenuItem::new("Open in File Explorer", Action::OpenExplorer(p.clone())));
                    items.push(MenuItem::new("Open Terminal Here", Action::OpenTerminal(p.clone())));
                    items.push(MenuItem::sep());
                    items.push(MenuItem::new(
                        "Set Alias…",
                        Action::OpenForm(FormKind::Alias(AliasTarget::Clone(p.clone()))),
                    ));
                    items.push(MenuItem::new("Git Config…", Action::OpenGitConfig(p.clone())));
                    if single && let Some(key) = e.remote.as_ref().map(|r| r.key.clone()) {
                        // Its group has no header row yet; let the alias be set ahead of time.
                        items.push(MenuItem::new(
                            "Set Group Alias…",
                            Action::OpenForm(FormKind::Alias(AliasTarget::Group(key))),
                        ));
                    }
                    items.push(MenuItem::sep());
                    items.push(MenuItem::new("Remove Repo (keep files)", Action::RemoveRepo(p.clone())));
                    items.push(MenuItem::danger("Delete Repo From Disk…", Action::DeleteRepoAsk(p)));
                }
            }
            TreeRow::Worktree { entry, wt, .. } => {
                let main = self.entries[entry].path.clone();
                if let Some(w) = self.entries[entry].summary.as_ref().and_then(|s| s.worktrees.get(wt)).cloned() {
                    items.push(MenuItem::new("Open", Action::OpenRepo(w.path.clone())));
                    let repo = git2::Repository::open(&w.path).ok();
                    items.extend(repo.as_ref().and_then(|r| submodule_init_item(r, &w.path)));
                    items.push(MenuItem::new("Open in File Explorer", Action::OpenExplorer(w.path.clone())));
                    items.push(MenuItem::new("Open Terminal Here", Action::OpenTerminal(w.path.clone())));
                    items.push(MenuItem::sep());
                    items.push(worktree_remove_item(&main, &w.path.to_string_lossy()));
                }
            }
        }
        self.push_menu("", x, y, items);
    }

    pub fn tree_activate(&mut self, idx: usize) {
        let Some(row) = self.tree_rows.get(idx).cloned() else { return };
        match row {
            TreeRow::Group { key, .. } => self.dispatch(Action::ToggleGroup(key)),
            TreeRow::Clone { entry, .. } => {
                let e = &self.entries[entry];
                if e.missing {
                    let p = e.path.clone();
                    self.dispatch(Action::OpenForm(FormKind::Locate(p)));
                } else {
                    let p = e.path.clone();
                    self.open_repo(p);
                }
            }
            TreeRow::Worktree { entry, wt, .. } => {
                if let Some(w) = self.entries[entry].summary.as_ref().and_then(|s| s.worktrees.get(wt)) {
                    let p = w.path.clone();
                    self.open_repo(p);
                }
            }
        }
    }

    // ----- Refs pane -----

    pub fn ref_menu(&mut self, idx: usize, x: u16, y: u16) {
        let Some(v) = &self.view else { return };
        let Some(refs) = &v.refs else { return };
        let Some(row) = v.ref_rows.get(idx).cloned() else { return };
        let p = v.path.clone();
        let remotes: Vec<String> = refs.remotes.iter().map(|r| r.name.clone()).collect();
        let current = refs.head.branch().map(str::to_string);
        let mut items = Vec::new();
        let title: String;
        match row {
            RefRow::Folder { key, path, .. } => {
                title = format!("{path}/");
                items.push(MenuItem::new("Collapse / Expand", Action::ToggleSection(key)));
                items.push(MenuItem::new("Priority Branches…", Action::OpenForm(FormKind::PriorityBranches)));
            }
            RefRow::Section(sec, _) => {
                title = sec.title().into();
                match sec {
                    RefSection::Local => {
                        items.push(MenuItem::new(
                            "New Branch From HEAD…",
                            Action::OpenForm(FormKind::NewBranch { start: "HEAD".into() }),
                        ));
                        items.push(MenuItem::new("Priority Branches…", Action::OpenForm(FormKind::PriorityBranches)));
                    }
                    RefSection::Remotes => {
                        items.push(MenuItem::new("Fetch All", Action::Fetch));
                        items.push(MenuItem::new("Add Remote…", Action::OpenForm(FormKind::AddRemote)));
                    }
                    RefSection::Tags => {
                        items.push(MenuItem::new(
                            "New Tag at HEAD…",
                            Action::OpenForm(FormKind::NewTag { target: "HEAD".into() }),
                        ));
                    }
                    RefSection::Stashes => {
                        items.push(MenuItem::new("Stash Changes…", Action::OpenForm(FormKind::Stash)));
                    }
                    RefSection::Worktrees => {
                        items.push(MenuItem::new(
                            "Add Worktree…",
                            Action::OpenForm(FormKind::AddWorktree { start: "HEAD".into() }),
                        ));
                        items.push(MenuItem::new("Prune Stale Worktrees", Action::run(ops::worktree_prune(&p), &p)));
                    }
                    RefSection::Submodules => {
                        items.push(MenuItem::new("Add Submodule…", Action::OpenForm(FormKind::AddSubmodule)));
                        items.push(MenuItem::new(
                            "Update All (init, recursive)",
                            Action::run(ops::submodule_update(&p, None), &p),
                        ));
                        items.push(MenuItem::new("Sync URLs", Action::run(ops::submodule_sync(&p), &p)));
                    }
                }
                items.push(MenuItem::new("Collapse / Expand", Action::ToggleSection(sec.title().into())));
            }
            RefRow::Local(i) => {
                let b = refs.locals[i].clone();
                title = b.name.clone();
                if !b.is_head {
                    items.push(MenuItem::new("Check Out", Action::run(ops::checkout(&p, &b.name), &p)));
                }
                if let Some(o) = b.oid {
                    items.push(MenuItem::new("Show in Graph", Action::JumpTo(o)));
                }
                items.push(MenuItem::sep());
                items.push(MenuItem::new("Pull", Action::PullBranch { name: b.name.clone() }));
                items.push(MenuItem::new("Push", Action::PushBranch { name: b.name.clone(), force: false }));
                if b.upstream.is_some() {
                    items.push(MenuItem::danger(
                        "Force Push (with lease)…",
                        Action::PushBranch { name: b.name.clone(), force: true },
                    ));
                }
                items.push(MenuItem::sep());
                if let Some(cur) = current.as_ref().filter(|c| **c != b.name) {
                    items.push(MenuItem::new(
                        format!("Merge {} into {cur}", b.name),
                        Action::run(ops::merge(&p, &b.name), &p),
                    ));
                    items.push(MenuItem::new(
                        format!("Rebase {cur} onto {}", b.name),
                        Action::run(ops::rebase(&p, &b.name), &p),
                    ));
                }
                items.push(MenuItem::new(
                    "New Branch From Here…",
                    Action::OpenForm(FormKind::NewBranch { start: b.name.clone() }),
                ));
                items.push(MenuItem::new(
                    "New Worktree for This Branch…",
                    Action::OpenForm(FormKind::AddWorktree { start: b.name.clone() }),
                ));
                items.push(MenuItem::new("Rename…", Action::OpenForm(FormKind::RenameBranch { old: b.name.clone() })));
                for r in &refs.remotes {
                    for rb in &r.branches {
                        if rb.branch == b.name && b.upstream.as_deref() != Some(&rb.name) {
                            items.push(MenuItem::new(
                                format!("Set Upstream to {}", rb.name),
                                Action::run(ops::set_upstream(&p, &b.name, &rb.name), &p),
                            ));
                        }
                    }
                }
                if !b.is_head {
                    items.push(MenuItem::sep());
                    items.push(MenuItem::danger(
                        "Delete…",
                        Action::confirm_danger(
                            "Delete Branch",
                            vec![format!("Delete local branch '{}'?", b.name)],
                            "Delete",
                            Action::run(ops::delete_branch(&p, &b.name, false), &p),
                        ),
                    ));
                    items.push(MenuItem::danger(
                        "Force Delete (unmerged)…",
                        Action::confirm_danger(
                            "Force Delete Branch",
                            vec![
                                format!("Force-delete '{}' even if it is not merged?", b.name),
                                "Unmerged commits may be lost.".into(),
                            ],
                            "Force Delete",
                            Action::run(ops::delete_branch(&p, &b.name, true), &p),
                        ),
                    ));
                }
            }
            RefRow::Remote(ri) => {
                let r = refs.remotes[ri].clone();
                title = format!("{} — {}", r.name, r.url);
                items.push(MenuItem::new("Fetch", Action::run(ops::fetch_remote(&p, &r.name), &p)));
                items.push(MenuItem::new("Rename…", Action::OpenForm(FormKind::RenameRemote { old: r.name.clone() })));
                items.push(MenuItem::new("Collapse / Expand", Action::ToggleSection(format!("remote:{}", r.name))));
                items.push(MenuItem::sep());
                items.push(MenuItem::danger(
                    "Remove Remote…",
                    Action::confirm_danger(
                        "Remove Remote",
                        vec![format!("Remove remote '{}' and its remote-tracking branches?", r.name)],
                        "Remove",
                        Action::run(ops::remote_remove(&p, &r.name), &p),
                    ),
                ));
            }
            RefRow::RemoteBranch(ri, bi) => {
                let r = &refs.remotes[ri];
                let b = r.branches[bi].clone();
                title = b.name.clone();
                let local_exists = refs.locals.iter().any(|l| l.name == b.branch);
                if local_exists {
                    items.push(MenuItem::new(
                        format!("Check Out Local {}", b.branch),
                        Action::run(ops::checkout(&p, &b.branch), &p),
                    ));
                } else {
                    items.push(MenuItem::new(
                        "Check Out as Local Branch",
                        Action::run(ops::checkout_tracking(&p, &b.name, &b.branch), &p),
                    ));
                }
                items.push(MenuItem::new(
                    "Check Out With New Name…",
                    Action::OpenForm(FormKind::CheckoutRemote { remote_branch: b.name.clone() }),
                ));
                if let Some(o) = b.oid {
                    items.push(MenuItem::new("Show in Graph", Action::JumpTo(o)));
                }
                items.push(MenuItem::sep());
                if let Some(cur) = &current {
                    items.push(MenuItem::new(format!("Merge into {cur}"), Action::run(ops::merge(&p, &b.name), &p)));
                    items.push(MenuItem::new(
                        format!("Rebase {cur} onto This"),
                        Action::run(ops::rebase(&p, &b.name), &p),
                    ));
                    items.push(MenuItem::new(
                        format!("Set as Upstream of {cur}"),
                        Action::run(ops::set_upstream(&p, cur, &b.name), &p),
                    ));
                }
                items.push(MenuItem::new(
                    "New Branch From Here…",
                    Action::OpenForm(FormKind::NewBranch { start: b.name.clone() }),
                ));
                items.push(MenuItem::sep());
                let remote = r.name.clone();
                items.push(MenuItem::danger(
                    "Delete Remote Branch…",
                    Action::confirm_danger(
                        "Delete Remote Branch",
                        vec![
                            format!("Delete '{}' from the remote '{remote}'?", b.branch),
                            "This affects everyone using the remote.".into(),
                        ],
                        "Delete",
                        Action::run(ops::delete_remote_branch(&p, &remote, &b.branch), &p),
                    ),
                ));
            }
            RefRow::Tag(i) => {
                let t = refs.tags[i].clone();
                title = t.name.clone();
                if let Some(o) = t.oid {
                    items.push(MenuItem::new("Show in Graph", Action::JumpTo(o)));
                }
                items.push(MenuItem::new("Check Out (detached)", Action::run(ops::checkout_detached(&p, &t.name), &p)));
                items.push(MenuItem::new(
                    "New Branch From Tag…",
                    Action::OpenForm(FormKind::NewBranch { start: t.name.clone() }),
                ));
                for r in &remotes {
                    items.push(MenuItem::new(format!("Push to {r}"), Action::run(ops::tag_push(&p, r, &t.name), &p)));
                }
                items.push(MenuItem::sep());
                items.push(MenuItem::danger(
                    "Delete Local Tag…",
                    Action::confirm_danger(
                        "Delete Tag",
                        vec![format!("Delete local tag '{}'?", t.name)],
                        "Delete",
                        Action::run(ops::tag_delete(&p, &t.name), &p),
                    ),
                ));
                for r in &remotes {
                    items.push(MenuItem::danger(
                        format!("Delete From {r}…"),
                        Action::confirm_danger(
                            "Delete Remote Tag",
                            vec![format!("Delete tag '{}' from '{r}'?", t.name)],
                            "Delete",
                            Action::run(ops::tag_delete_remote(&p, r, &t.name), &p),
                        ),
                    ));
                }
            }
            RefRow::Stash(i) => {
                let s = refs.stashes[i].clone();
                title = format!("stash@{{{}}}", s.index);
                items.push(MenuItem::new("Show Changes", Action::ShowCommit(s.oid)));
                items.push(MenuItem::new("Apply", Action::run(ops::stash_apply(&p, s.index, false), &p)));
                items.push(MenuItem::new("Pop", Action::run(ops::stash_apply(&p, s.index, true), &p)));
                items.push(MenuItem::sep());
                items.push(MenuItem::danger(
                    "Drop…",
                    Action::confirm_danger(
                        "Drop Stash",
                        vec![format!("Drop stash@{{{}}}: {}?", s.index, s.message)],
                        "Drop",
                        Action::run(ops::stash_drop(&p, s.index), &p),
                    ),
                ));
            }
            RefRow::Worktree(i) => {
                let w = refs.worktrees[i].clone();
                title = w.name.clone();
                let wp = w.path.to_string_lossy().to_string();
                if !w.prunable {
                    items.push(MenuItem::new("Open", Action::OpenRepo(w.path.clone())));
                    items.push(MenuItem::new("Open in File Explorer", Action::OpenExplorer(w.path.clone())));
                    items.push(MenuItem::new("Open Terminal Here", Action::OpenTerminal(w.path.clone())));
                }
                items.push(MenuItem::new(
                    if w.locked { "Unlock" } else { "Lock" },
                    Action::run(ops::worktree_lock(&p, &wp, !w.locked), &p),
                ));
                items.push(MenuItem::sep());
                if w.prunable {
                    items.push(MenuItem::new("Prune (folder is gone)", Action::run(ops::worktree_prune(&p), &p)));
                } else {
                    items.push(worktree_remove_item(&p, &wp));
                }
            }
            RefRow::Submodule(i) => {
                let s = refs.submodules[i].clone();
                title = format!("{} — {}", s.path, s.url);
                let sp = p.join(&s.path);
                if s.initialized {
                    items.push(MenuItem::new("Open", Action::OpenRepo(sp)));
                }
                items.push(MenuItem::new(
                    if s.initialized { "Update" } else { "Initialize & Update" },
                    Action::run(ops::submodule_update(&p, Some(&s.path)), &p),
                ));
                items.push(MenuItem::new("Sync URL", Action::run(ops::submodule_sync(&p), &p)));
                if s.initialized {
                    items.push(MenuItem::sep());
                    items.push(MenuItem::danger(
                        "Deinit…",
                        Action::confirm_danger(
                            "Deinit Submodule",
                            vec![format!("Deinitialize '{}'? Its working tree will be removed.", s.path)],
                            "Deinit",
                            Action::run(ops::submodule_deinit(&p, &s.path), &p),
                        ),
                    ));
                }
            }
        }
        self.push_menu(title, x, y, items);
    }

    pub fn ref_activate(&mut self, idx: usize) {
        let Some(v) = &self.view else { return };
        let Some(refs) = &v.refs else { return };
        let Some(row) = v.ref_rows.get(idx).cloned() else { return };
        let p = v.path.clone();
        let folds = matches!(row, RefRow::Section(..) | RefRow::Folder { .. } | RefRow::Remote(_));
        let action = match row {
            RefRow::Section(sec, _) => Action::ToggleSection(sec.title().into()),
            RefRow::Folder { key, .. } => Action::ToggleSection(key),
            RefRow::Remote(ri) => Action::ToggleSection(format!("remote:{}", refs.remotes[ri].name)),
            RefRow::Local(i) => {
                let b = &refs.locals[i];
                if b.is_head {
                    match b.oid {
                        Some(o) => Action::JumpTo(o),
                        None => return,
                    }
                } else {
                    Action::run(ops::checkout(&p, &b.name), &p)
                }
            }
            RefRow::RemoteBranch(ri, bi) => {
                let b = &refs.remotes[ri].branches[bi];
                if refs.locals.iter().any(|l| l.name == b.branch) {
                    match b.oid {
                        Some(o) => Action::JumpTo(o),
                        None => return,
                    }
                } else {
                    Action::run(ops::checkout_tracking(&p, &b.name, &b.branch), &p)
                }
            }
            RefRow::Tag(i) => match refs.tags[i].oid {
                Some(o) => Action::JumpTo(o),
                None => return,
            },
            RefRow::Stash(i) => Action::ShowCommit(refs.stashes[i].oid),
            RefRow::Worktree(i) => {
                let w = &refs.worktrees[i];
                if w.prunable {
                    return;
                }
                Action::OpenRepo(w.path.clone())
            }
            RefRow::Submodule(i) => {
                let s = &refs.submodules[i];
                if s.initialized {
                    Action::OpenRepo(p.join(&s.path))
                } else {
                    Action::run(ops::submodule_update(&p, Some(&s.path)), &p)
                }
            }
        };
        self.dispatch(action);
        if !folds {
            self.close_drawer();
        }
    }

    // ----- Graph -----

    pub fn graph_menu(&mut self, row: usize, x: u16, y: u16) {
        let Some(v) = &self.view else { return };
        let p = v.path.clone();
        let Some(ci) = v.graph_commit_index(row) else {
            // WIP row.
            let items = vec![
                MenuItem::new("Stage All", Action::StageAll),
                MenuItem::new("Stash Changes…", Action::OpenForm(FormKind::Stash)),
                MenuItem::sep(),
                MenuItem::danger(
                    "Discard All Changes…",
                    Action::confirm_danger(
                        "Discard All Changes",
                        vec![
                            "Reset tracked files to HEAD and delete untracked files?".into(),
                            "This cannot be undone.".into(),
                        ],
                        "Discard All",
                        Action::Run {
                            op: {
                                let mut op = ops::reset(&p, "hard", "HEAD");
                                op.cmds.push(crate::git::cli::GitCmd::new(&p, ["clean", "-fd", "-q"]));
                                op.label = "Discard all changes".into();
                                op
                            },
                            repo: p.clone(),
                            after: After::Nothing,
                        },
                    ),
                ),
            ];
            self.push_menu("Uncommitted Changes", x, y, items);
            return;
        };
        let c = &v.commits[ci];
        let oid = c.oid.to_string();
        let sh = short(&c.oid);
        let is_merge = c.parents.len() > 1;
        let current = v.refs.as_ref().and_then(|r| r.head.branch().map(str::to_string));
        let mut items = vec![
            MenuItem::new("Check Out (detached)", Action::run(ops::checkout_detached(&p, &oid), &p)),
            MenuItem::new("New Branch Here…", Action::OpenForm(FormKind::NewBranch { start: oid.clone() })),
            MenuItem::new("New Tag Here…", Action::OpenForm(FormKind::NewTag { target: oid.clone() })),
            MenuItem::new("New Worktree Here…", Action::OpenForm(FormKind::AddWorktree { start: oid.clone() })),
            MenuItem::sep(),
            MenuItem::new(format!("Cherry-Pick {sh}"), Action::run(ops::cherry_pick(&p, &oid), &p)),
            MenuItem::new(format!("Revert {sh}"), Action::run(ops::revert(&p, &oid, is_merge), &p)),
        ];
        if let Some(cur) = current {
            items.push(MenuItem::new(format!("Merge {sh} into {cur}"), Action::run(ops::merge(&p, &oid), &p)));
            items.push(MenuItem::new(format!("Rebase {cur} onto {sh}"), Action::run(ops::rebase(&p, &oid), &p)));
            items.push(MenuItem::sep());
            for (mode, desc) in [("soft", "keep changes staged"), ("mixed", "keep changes unstaged")] {
                items.push(MenuItem::new(
                    format!("Reset {cur} to Here ({mode})"),
                    Action::confirm(
                        format!("Reset --{mode}"),
                        vec![format!("Move '{cur}' to {sh} and {desc}?")],
                        Action::run(ops::reset(&p, mode, &oid), &p),
                    ),
                ));
            }
            items.push(MenuItem::danger(
                format!("Reset {cur} to Here (hard)…"),
                Action::confirm_danger(
                    "Reset --hard",
                    vec![
                        format!("Move '{cur}' to {sh} and DISCARD all uncommitted changes?"),
                        "Commits after this one stay reachable only through the reflog.".into(),
                    ],
                    "Reset Hard",
                    Action::run(ops::reset(&p, "hard", &oid), &p),
                ),
            ));
        }
        self.push_menu(format!("{sh} {}", truncate(&c.summary, 40)), x, y, items);
    }

    // ----- Detail / staging -----

    pub fn detail_menu(&mut self, idx: usize, x: u16, y: u16) {
        let Some(v) = &self.view else { return };
        let Some(row) = v.detail_rows.get(idx).cloned() else { return };
        let p = v.path.clone();
        let mut items = Vec::new();
        if v.has_multi_select() {
            let files = |n: usize| if n == 1 { "1 File".to_string() } else { format!("{n} Files") };
            let to_stage = v.selected_files(&[FileSection::Unstaged, FileSection::Conflicted]).len();
            let to_unstage = v.selected_files(&[FileSection::Staged]).len();
            let to_discard = v.selected_files(&[FileSection::Unstaged]).len();
            if to_stage > 0 {
                items.push(MenuItem::new(format!("Stage {}", files(to_stage)), Action::StageSelected));
            }
            if to_unstage > 0 {
                items.push(MenuItem::new(format!("Unstage {}", files(to_unstage)), Action::UnstageSelected));
            }
            if to_discard > 0 {
                items.push(MenuItem::danger(format!("Discard {}…", files(to_discard)), Action::DiscardSelected));
            }
            if !items.is_empty() {
                self.push_menu("", x, y, items);
            }
            return;
        }
        if let Some(key) = row.collapse_key() {
            let label = if v.detail_collapsed.contains(&key) { "Expand" } else { "Collapse" };
            items.push(MenuItem::new(label, Action::ToggleDetailCollapse(key)));
            items.push(MenuItem::sep());
        }
        match &row {
            DetailRow::Header(FileSection::Unstaged, _) => {
                items.push(MenuItem::new("Stage All", Action::StageAll));
                items.push(MenuItem::new("Stash Changes…", Action::OpenForm(FormKind::Stash)));
                items.push(MenuItem::danger("Discard All Unstaged…", Action::DiscardSelected));
            }
            DetailRow::Header(FileSection::Staged, _) => {
                items.push(MenuItem::new("Unstage All", Action::UnstageAll));
            }
            DetailRow::Folder { section, path, .. } => {
                match section {
                    FileSection::Unstaged => {
                        items.push(MenuItem::new("Stage Folder", Action::StageSelected));
                        items.push(MenuItem::danger("Discard Folder…", Action::DiscardSelected));
                    }
                    FileSection::Conflicted => items.push(MenuItem::new("Stage Folder", Action::StageSelected)),
                    FileSection::Staged => items.push(MenuItem::new("Unstage Folder", Action::UnstageSelected)),
                    FileSection::Commit => {}
                }
                let full = p.join(path);
                if *section != FileSection::Commit || full.exists() {
                    if !matches!(section, FileSection::Commit) {
                        items.push(MenuItem::sep());
                    }
                    items.push(MenuItem::new("Open Folder", Action::OpenExplorer(full)));
                }
            }
            DetailRow::File(sec, _) => {
                let Some(f) = v.detail_row_entry(&row).cloned() else { return };
                let full = p.join(&f.path);
                match sec {
                    FileSection::Unstaged => {
                        items.push(MenuItem::new("Stage File", Action::StageSelected));
                        items.push(MenuItem::danger("Discard Changes…", Action::DiscardSelected));
                    }
                    FileSection::Staged => items.push(MenuItem::new("Unstage File", Action::UnstageSelected)),
                    FileSection::Conflicted => {
                        items.push(MenuItem::new(
                            "Take Ours (current branch)",
                            Action::run(ops::take_side(&p, &f.path, true), &p),
                        ));
                        items.push(MenuItem::new(
                            "Take Theirs (incoming)",
                            Action::run(ops::take_side(&p, &f.path, false), &p),
                        ));
                        items.push(MenuItem::new(
                            "Mark Resolved (stage)",
                            Action::run(ops::mark_resolved(&p, &f.path), &p),
                        ));
                    }
                    FileSection::Commit => {}
                }
                if *sec != FileSection::Commit || full.exists() {
                    items.push(MenuItem::sep());
                    items.push(MenuItem::new("Open File", Action::OpenFile(full.clone())));
                    if let Some(dir) = full.parent() {
                        items.push(MenuItem::new("Open Containing Folder", Action::OpenExplorer(dir.to_path_buf())));
                    }
                }
            }
            _ => {}
        }
        if matches!(row, DetailRow::Header(..) | DetailRow::Folder { .. }) {
            if !matches!(items.last(), Some(i) if i.action.is_none()) {
                items.push(MenuItem::sep());
            }
            let label = if v.file_tree { "Show as List" } else { "Show as Tree" };
            items.push(MenuItem::new(label, Action::ToggleFileTree));
        }
        self.push_menu("", x, y, items);
    }

    /// Enter/double-click on a staging row toggles staged state; on a commit file opens the diff.
    /// On a section header or tree folder it collapses or expands it.
    pub fn detail_activate(&mut self, idx: usize) {
        let Some(v) = &self.view else { return };
        let Some(row) = v.detail_rows.get(idx).cloned() else { return };
        if let Some(key) = row.collapse_key() {
            return self.toggle_detail_collapse(&key);
        }
        if v.has_multi_select() {
            // A file range moves the way the cursor's section does.
            match row {
                DetailRow::File(FileSection::Unstaged | FileSection::Conflicted, _) => self.stage_selected(true),
                DetailRow::File(FileSection::Staged, _) => self.stage_selected(false),
                _ => {}
            }
            return;
        }
        match row {
            DetailRow::File(FileSection::Unstaged | FileSection::Conflicted, _) => self.stage_selected(true),
            DetailRow::File(FileSection::Staged, _) => self.stage_selected(false),
            DetailRow::File(FileSection::Commit, _) => {
                self.open_selected_diff();
                self.focus = crate::ui::hit::Pane::Diff;
            }
            _ => {}
        }
    }

    pub fn diff_menu(&mut self, x: u16, y: u16) {
        let Some(v) = &self.view else { return };
        let Some(d) = &v.diff else { return };
        let mut items = Vec::new();
        if d.is_stageable() {
            let what = d.copy_what();
            match d.source {
                DiffSource::Unstaged => {
                    items.push(MenuItem::new(format!("Stage {what}"), Action::DiffApply));
                    if d.kind != '?' {
                        items.push(MenuItem::danger(format!("Discard {what}…"), Action::DiffDiscard));
                    }
                }
                DiffSource::Staged => items.push(MenuItem::new(format!("Unstage {what}"), Action::DiffApply)),
                DiffSource::Commit(_) => {}
            }
            items.push(MenuItem::sep());
        }
        if d.diff.as_ref().is_some_and(|f| !f.binary) {
            items.push(MenuItem::new(format!("Copy {}", d.copy_what()), Action::DiffCopy));
            items.push(MenuItem::sep());
        }
        items.push(MenuItem::new("Close Diff", Action::DiffClose));
        self.push_menu("", x, y, items);
    }

    /// Continue/abort/skip actions for an in-progress merge/rebase/cherry-pick/revert.
    pub fn sequencer_action(&mut self, action: &str) {
        let Some(v) = &self.view else { return };
        let Some(refs) = &v.refs else { return };
        let Some(cmd) = refs.state.command() else { return };
        let p = v.path.clone();
        let op = ops::sequencer(&p, cmd, action);
        if action == "abort" {
            self.dispatch(Action::confirm_danger(
                format!("Abort {}", refs.state.label().to_lowercase()),
                vec![format!("Abort the {cmd} and return to the previous state?")],
                "Abort",
                Action::run(op, &p),
            ));
        } else {
            self.run_op(op, p, After::Nothing);
        }
    }

    pub fn repo_state(&self) -> RepoOpState {
        self.view.as_ref().and_then(|v| v.refs.as_ref()).map(|r| r.state).unwrap_or(RepoOpState::Clean)
    }
}

/// "Initialize Submodules (N)" for the repo at `path`, when it has any to initialize.
fn submodule_init_item(repo: &git2::Repository, path: &std::path::Path) -> Option<MenuItem> {
    let subs = crate::git::read::uninitialized_submodules(repo);
    (!subs.is_empty()).then(|| {
        MenuItem::new(
            format!("Initialize Submodules ({})", subs.len()),
            Action::run(ops::submodule_init(path, &subs), path),
        )
    })
}

fn worktree_remove_item(main: &std::path::Path, wt_path: &str) -> MenuItem {
    MenuItem::danger(
        "Remove Worktree…",
        Action::confirm_danger(
            "Remove Worktree",
            vec![
                format!("Remove the worktree at {wt_path}?"),
                "Its folder is deleted. Uncommitted changes in it are lost (uses --force).".into(),
            ],
            "Remove",
            Action::run(ops::worktree_remove(main, wt_path, true), main),
        ),
    )
}

pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>())
    }
}
