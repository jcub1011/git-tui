//! Everything a key, click, or menu item can trigger.

use std::path::PathBuf;

use git2::Oid;

use super::App;
use super::modal::{Confirm, Modal};
use crate::git::ops::{self, Op};
use crate::git::patch::{self, Direction};
use crate::git::read::{DiffSource, HeadInfo};
use crate::ui::hit::Pane;
use crate::ui::text::TextInput;

/// What to do after an op succeeds.
#[derive(Debug, Clone)]
pub enum After {
    Nothing,
    RegisterRepo(PathBuf),
    ClearMessage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AliasTarget {
    Clone(PathBuf),
    Group(String),
}

#[derive(Debug, Clone)]
pub enum FormKind {
    /// Set or clear the display name of a clone (by path) or a group (by remote key).
    Alias(AliasTarget),
    /// Edit the branch patterns listed first in the branch trees.
    PriorityBranches,
    /// How often, and how many at once, repos are fetched in the background.
    AutoFetch,
    /// Choose the AI provider and model. Holds the settings being edited: the model and key
    /// fields show the values of `provider`, and switching provider swaps them.
    AiSettings(Box<crate::config::AiConfig>),
    /// Choose between the global identity and a repo-local `user.name` / `user.email`.
    GitConfig(Box<super::forms::GitConfigForm>),
    CloneNew,
    AddExisting,
    Locate(PathBuf),
    NewBranch {
        start: String,
    },
    RenameBranch {
        old: String,
    },
    CheckoutRemote {
        remote_branch: String,
    },
    AddRemote,
    RenameRemote {
        old: String,
    },
    NewTag {
        target: String,
    },
    Stash,
    AddWorktree {
        start: String,
    },
    AddSubmodule,
    PushNew {
        local: String,
    },
}

#[derive(Debug, Clone)]
pub enum Action {
    /// Run a git op in `repo`.
    Run {
        op: Op,
        repo: PathBuf,
        after: After,
    },
    Confirm {
        title: String,
        lines: Vec<String>,
        danger: bool,
        require: Option<String>,
        ok: String,
        then: Box<Action>,
    },
    OpenForm(FormKind),
    /// Open the Clone New form with the URL prefilled.
    CloneLike(String),
    /// Pick a repository from an Azure DevOps organization, then clone it.
    BrowseAzure,
    /// Add an existing clone, choosing it with the OS folder picker.
    AddExistingBrowse,

    OpenRepo(PathBuf),
    RemoveRepo(PathBuf),
    DeleteRepoAsk(PathBuf),
    DeleteRepo {
        path: PathBuf,
        worktree_of: Option<PathBuf>,
    },
    /// Stop offering to initialize the submodules of the repo at this path.
    DeclineSubmoduleInit(PathBuf),
    ToggleGroup(String),
    FetchGroup(String),
    OpenExplorer(PathBuf),
    OpenTerminal(PathBuf),
    OpenFile(PathBuf),

    ShowCommit(Oid),
    JumpTo(Oid),
    ToggleAllBranches,
    ToggleSection(String),
    ToggleHistoryColumn(crate::ui::hit::Column),
    /// Restore one History column's default width (Graph: fit to lanes).
    ResetHistoryColumn(crate::ui::hit::Column),
    ResetHistoryColumns,

    Fetch,
    Pull,
    Push {
        force: bool,
    },
    PushBranch {
        name: String,
        force: bool,
    },
    PullBranch {
        name: String,
    },

    DiffApply,
    DiffDiscard,
    /// Copy the code of the selected diff lines.
    DiffCopy,
    DiffClose,
    Commit,
    ToggleAmend,
    /// Generate a commit message from the staged changes with the configured AI provider.
    AiCommitMessage,
    /// Stop waiting for a generation in progress (its result is dropped).
    AiCancel,
    /// Put back the message the last generation replaced.
    AiUndo,
    /// Copy, or cut, the commit message's selected text.
    MessageCopy,
    MessageCut,
    OpenAiSettings,
    /// Open the Git Config (commit identity) dialog for the repo at this path.
    OpenGitConfig(PathBuf),
    StageSelected,
    UnstageSelected,
    StageAll,
    UnstageAll,
    DiscardSelected,
    /// Switch the Changes pane between a flat list and a folder tree.
    ToggleFileTree,
    /// Collapse or expand a Changes section header or tree folder, by its key.
    ToggleDetailCollapse(String),

    Refresh,
    ShowLog,
    Help,
    Quit,
}

impl Action {
    pub fn run(op: Op, repo: &std::path::Path) -> Self {
        Action::Run { op, repo: repo.to_path_buf(), after: After::Nothing }
    }

    pub fn confirm(title: impl Into<String>, lines: Vec<String>, then: Action) -> Self {
        Action::Confirm {
            title: title.into(),
            lines,
            danger: false,
            require: None,
            ok: "OK".into(),
            then: Box::new(then),
        }
    }

    pub fn confirm_danger(title: impl Into<String>, lines: Vec<String>, ok: &str, then: Action) -> Self {
        Action::Confirm { title: title.into(), lines, danger: true, require: None, ok: ok.into(), then: Box::new(then) }
    }
}

impl App {
    pub fn dispatch(&mut self, action: Action) {
        match action {
            Action::Run { op, repo, after } => self.run_op(op, repo, after),
            Action::Confirm { title, lines, danger, require, ok, then } => {
                self.modals.push(Modal::Confirm(Confirm {
                    title,
                    lines,
                    danger,
                    require,
                    input: TextInput::default(),
                    action: *then,
                    ok_label: ok,
                    cancel_label: "Cancel".into(),
                    on_cancel: None,
                }));
            }
            Action::OpenForm(kind) => self.open_form(kind),
            Action::CloneLike(url) => self.open_clone_form(url),
            Action::BrowseAzure => self.open_azure_picker(false),
            Action::AddExistingBrowse => self.add_existing_browse(),

            Action::OpenRepo(p) => self.open_repo(p),
            Action::RemoveRepo(p) => self.remove_repo(&p),
            Action::DeleteRepoAsk(p) => self.ask_delete_repo(p),
            Action::DeleteRepo { path, worktree_of } => self.delete_repo(path, worktree_of),
            Action::DeclineSubmoduleInit(p) => self.decline_submodule_init(p),
            Action::ToggleGroup(key) => {
                if !self.collapsed_groups.remove(&key) {
                    self.collapsed_groups.insert(key);
                }
                self.rebuild_tree();
                self.persist_ui();
            }
            Action::FetchGroup(key) => {
                let paths: Vec<PathBuf> = self
                    .entries
                    .iter()
                    .filter(|e| e.group_key() == key && !e.missing)
                    .map(|e| e.path.clone())
                    .collect();
                for p in paths {
                    let op = ops::fetch_all(&p);
                    self.run_op_background(op, p);
                }
            }
            Action::OpenExplorer(p) => self.open_external(&p, false),
            Action::OpenTerminal(p) => self.open_external(&p, true),
            Action::OpenFile(p) => self.open_file(&p),

            Action::ShowCommit(oid) | Action::JumpTo(oid) => self.jump_to(oid),
            Action::ToggleHistoryColumn(c) => {
                let h = &mut self.config.ui.history;
                match c {
                    crate::ui::hit::Column::Sha => h.show_sha = !h.show_sha,
                    crate::ui::hit::Column::Author => h.show_author = !h.show_author,
                    crate::ui::hit::Column::Date => h.show_date = !h.show_date,
                    _ => {}
                }
                self.save_config();
            }
            Action::ResetHistoryColumn(c) => {
                let d = crate::config::HistoryColumns::default();
                let h = &mut self.config.ui.history;
                match c {
                    crate::ui::hit::Column::Graph => h.graph = d.graph,
                    crate::ui::hit::Column::Sha => h.sha = d.sha,
                    crate::ui::hit::Column::Author => h.author = d.author,
                    crate::ui::hit::Column::Date => h.date = d.date,
                    crate::ui::hit::Column::Message => {}
                }
                self.save_config();
            }
            Action::ResetHistoryColumns => {
                self.config.ui.history = crate::config::HistoryColumns::default();
                self.save_config();
            }
            Action::ToggleAllBranches => {
                self.config.ui.all_branches = !self.config.ui.all_branches;
                self.persist_ui();
                if let Some(v) = &mut self.view {
                    v.pending_select = v.selected_commit().map(|c| c.oid);
                }
                self.load_log(true);
            }
            Action::ToggleFileTree => self.toggle_file_tree(),
            Action::ToggleDetailCollapse(key) => self.toggle_detail_collapse(&key),
            Action::ToggleSection(key) => {
                if let Some(v) = &mut self.view {
                    if !v.collapsed.remove(&key) {
                        v.collapsed.insert(key);
                    }
                    v.rebuild_ref_rows();
                    self.config.ui.collapsed_ref_sections = v.collapsed.iter().cloned().collect();
                    self.persist_ui();
                }
            }

            Action::Fetch => {
                if let Some(v) = &self.view {
                    let p = v.path.clone();
                    self.run_op(ops::fetch_all(&p), p, After::Nothing);
                }
            }
            Action::Pull => {
                if let Some(v) = &self.view {
                    let p = v.path.clone();
                    self.run_op(ops::pull(&p), p, After::Nothing);
                }
            }
            Action::Push { force } => {
                let head = self.view.as_ref().and_then(|v| v.refs.as_ref()).map(|r| r.head.clone());
                match head {
                    Some(HeadInfo::Branch(b)) => self.dispatch(Action::PushBranch { name: b, force }),
                    _ => self.toast_err("HEAD is not on a branch; nothing to push"),
                }
            }
            Action::PushBranch { name, force } => self.push_branch(&name, force),
            Action::PullBranch { name } => self.pull_branch(&name),

            Action::DiffApply => self.diff_apply(false),
            Action::DiffDiscard => self.diff_apply(true),
            Action::DiffCopy => {
                if let Some(d) = self.view.as_ref().and_then(|v| v.diff.as_ref()) {
                    let text = d.selected_text();
                    if text.is_empty() {
                        self.toast_info("Nothing to copy");
                    } else {
                        self.copy_text(text);
                    }
                }
            }
            Action::DiffClose => {
                if let Some(v) = &mut self.view {
                    v.diff = None;
                    v.diff_maximized = false;
                }
                if self.focus == Pane::Diff {
                    self.focus = Pane::Detail;
                }
            }
            Action::Commit => self.commit(),
            Action::ToggleAmend => self.toggle_amend(),
            Action::AiCommitMessage => self.generate_commit_message(),
            Action::AiCancel => self.cancel_ai(),
            Action::AiUndo => self.undo_ai(),
            Action::MessageCopy | Action::MessageCut => {
                let cut = matches!(action, Action::MessageCut);
                let Some(v) = &mut self.view else { return };
                let Some(text) = v.message.selected_text() else { return };
                if cut {
                    v.message.delete_selection();
                    v.message_backup = None;
                }
                self.copy_text(text);
            }
            Action::OpenAiSettings => self.open_ai_settings(),
            Action::OpenGitConfig(p) => self.open_git_config(p),
            Action::StageSelected => self.stage_selected(true),
            Action::UnstageSelected => self.stage_selected(false),
            Action::StageAll => self.stage_all(true),
            Action::UnstageAll => self.stage_all(false),
            Action::DiscardSelected => self.discard_selected(),

            Action::Refresh => {
                self.refresh(true);
                self.refresh_all_summaries();
            }
            Action::ShowLog => {
                let mut lv = super::modal::LogView::new("Command Log", None);
                lv.lines = self.history.iter().cloned().collect();
                lv.done = Some(true);
                self.modals.push(Modal::Log(lv));
            }
            Action::Help => self.modals.push(Modal::Help { offset: 0 }),
            Action::Quit => self.quit = true,
        }
    }

    fn push_branch(&mut self, name: &str, force: bool) {
        let Some(v) = &self.view else { return };
        let Some(refs) = &v.refs else { return };
        let path = v.path.clone();
        let Some(b) = refs.locals.iter().find(|b| b.name == name) else { return };
        match &b.upstream {
            Some(up) => {
                let (remote, rbranch) =
                    split_remote(up, &refs.remotes.iter().map(|r| r.name.clone()).collect::<Vec<_>>());
                let op = ops::push(&path, &remote, name, &rbranch, false, force);
                if force {
                    self.dispatch(Action::confirm_danger(
                        "Force Push",
                        vec![format!("Force-push '{name}' to {up}?"), "Uses --force-with-lease.".into()],
                        "Force Push",
                        Action::run(op, &path),
                    ));
                } else {
                    self.run_op(op, path, After::Nothing);
                }
            }
            None => {
                if refs.remotes.is_empty() {
                    self.toast_err("This repository has no remotes; add one from the Remotes section");
                } else {
                    self.open_form(FormKind::PushNew { local: name.to_string() });
                }
            }
        }
    }

    fn pull_branch(&mut self, name: &str) {
        let Some(v) = &self.view else { return };
        let Some(refs) = &v.refs else { return };
        let path = v.path.clone();
        let Some(b) = refs.locals.iter().find(|b| b.name == name) else { return };
        if b.is_head {
            self.run_op(ops::pull(&path), path, After::Nothing);
            return;
        }
        match &b.upstream {
            Some(up) => {
                let (remote, rbranch) =
                    split_remote(up, &refs.remotes.iter().map(|r| r.name.clone()).collect::<Vec<_>>());
                let op = ops::fast_forward(&path, &remote, &rbranch, name);
                self.run_op(op, path, After::Nothing);
            }
            None => self.toast_err(format!("'{name}' has no upstream branch")),
        }
    }

    // ----- staging -----

    /// Whether the file lists still come from the disk cache (and so must not drive a stage,
    /// discard, or commit); says so when they do.
    fn status_is_stale(&mut self) -> bool {
        let stale = self.view.as_ref().is_some_and(|v| v.stale_status);
        if stale {
            self.toast_info("Still checking the working tree…");
        }
        stale
    }

    pub fn stage_selected(&mut self, stage: bool) {
        if self.status_is_stale() {
            return;
        }
        use super::view::{DetailRow, FileSection};
        let Some(v) = &self.view else { return };
        let Some(row) = v.detail_rows.get(v.detail_list.sel).cloned() else { return };
        let path = v.path.clone();
        let unborn = v.is_unborn();
        if v.has_multi_select() {
            return self.stage_selected_files(stage);
        }
        if matches!(row, DetailRow::Folder { .. }) {
            return self.stage_selected_files(stage);
        }
        let op = match (row.clone(), stage) {
            (DetailRow::Header(FileSection::Unstaged, _), true)
            | (DetailRow::Header(FileSection::Staged, _), false) => {
                return self.stage_all(stage);
            }
            (DetailRow::File(FileSection::Unstaged | FileSection::Conflicted, i), true) => {
                let list = if matches!(row, DetailRow::File(FileSection::Unstaged, _)) {
                    &v.status.unstaged
                } else {
                    &v.status.conflicted
                };
                list.get(i).map(|f| (ops::stage(&path, &paths_of(f)), paths_of(f)))
            }
            (DetailRow::File(FileSection::Staged, i), false) => {
                v.status.staged.get(i).map(|f| (ops::unstage(&path, &paths_of(f), unborn), paths_of(f)))
            }
            _ => None,
        };
        if let Some((op, paths)) = op {
            self.run_index_op(op, path, stage, paths);
        }
    }

    /// Switch the Changes pane between a flat list and a folder tree, and remember it.
    pub fn toggle_file_tree(&mut self) {
        self.config.ui.file_tree = !self.config.ui.file_tree;
        if let Some(v) = &mut self.view {
            v.file_tree = self.config.ui.file_tree;
            v.clear_multi_select();
            v.rebuild_detail_rows();
        }
        self.persist_ui();
    }

    /// Collapse or expand a Changes header or folder. Section state is remembered across runs;
    /// folders only for this view.
    pub fn toggle_detail_collapse(&mut self, key: &str) {
        let Some(v) = &mut self.view else { return };
        v.toggle_detail_collapse(key);
        if key.starts_with("section:") {
            let mut keys: Vec<String> =
                v.detail_collapsed.iter().filter(|k| k.starts_with("section:")).cloned().collect();
            keys.sort();
            self.config.ui.collapsed_change_sections = keys;
            self.persist_ui();
        }
    }

    /// Stage every change, or unstage everything.
    pub fn stage_all(&mut self, stage: bool) {
        if self.status_is_stale() {
            return;
        }
        let Some(v) = &self.view else { return };
        let path = v.path.clone();
        let s = &v.status;
        let lists = if stage { vec![&s.unstaged, &s.conflicted] } else { vec![&s.staged] };
        let paths: Vec<String> = lists.into_iter().flatten().flat_map(paths_of).collect();
        let op = if stage { ops::stage_all(&path) } else { ops::unstage_all(&path, v.is_unborn()) };
        self.run_index_op(op, path, stage, paths);
    }

    /// Stage (or unstage) just the selected files: the range and Ctrl+click picks, or the
    /// cursor's file. Unlike [`Self::stage_selected`], a cursor on a section header selects
    /// nothing, so this never means "all" (the header buttons rely on that).
    pub fn stage_selected_files(&mut self, stage: bool) {
        if self.status_is_stale() {
            return;
        }
        use super::view::FileSection;
        let Some(v) = &self.view else { return };
        let files = if stage {
            v.selected_files(&[FileSection::Unstaged, FileSection::Conflicted])
        } else {
            v.selected_files(&[FileSection::Staged])
        };
        if files.is_empty() {
            return;
        }
        let path = v.path.clone();
        let paths: Vec<String> = files.iter().flat_map(paths_of).collect();
        let op = if stage { ops::stage(&path, &paths) } else { ops::unstage(&path, &paths, v.is_unborn()) };
        if let Some(v) = &mut self.view {
            v.clear_multi_select();
        }
        self.run_index_op(op, path, stage, paths);
    }

    /// Discard the selection, or every unstaged change when the cursor is on the Unstaged header.
    pub fn discard_selected(&mut self) {
        use super::view::{DetailRow, FileSection};
        let Some(v) = &self.view else { return };
        let Some(row) = v.detail_rows.get(v.detail_list.sel).cloned() else { return };
        let files: Vec<_> = match row {
            _ if v.has_multi_select() => v.selected_files(&[FileSection::Unstaged]),
            DetailRow::Header(FileSection::Unstaged, _) => v.status.unstaged.clone(),
            DetailRow::File(FileSection::Unstaged, i) => v.status.unstaged.get(i).cloned().into_iter().collect(),
            DetailRow::Folder { section: FileSection::Unstaged, path, .. } => {
                v.files_under(FileSection::Unstaged, &path)
            }
            _ => return,
        };
        self.confirm_discard(files);
    }

    /// Discard just the selected unstaged files (never "all"; see [`Self::stage_selected_files`]).
    pub fn discard_selected_files(&mut self) {
        let Some(v) = &self.view else { return };
        let files = v.selected_files(&[super::view::FileSection::Unstaged]);
        self.confirm_discard(files);
    }

    pub fn discard_all(&mut self) {
        let Some(v) = &self.view else { return };
        let files = v.status.unstaged.clone();
        self.confirm_discard(files);
    }

    /// Ask before discarding the working-tree changes to `files` (deleting untracked ones).
    fn confirm_discard(&mut self, files: Vec<crate::git::read::FileEntry>) {
        if self.status_is_stale() {
            return;
        }
        let Some(v) = &self.view else { return };
        let path = v.path.clone();
        if files.is_empty() {
            return;
        }
        let tracked: Vec<String> = files.iter().filter(|f| f.kind != '?').map(|f| f.path.clone()).collect();
        let untracked: Vec<String> = files.iter().filter(|f| f.kind == '?').map(|f| f.path.clone()).collect();
        let mut lines = vec!["Discard all changes to:".to_string()];
        lines.extend(files.iter().take(12).map(|f| format!("  {} {}", f.kind, f.path)));
        if files.len() > 12 {
            lines.push(format!("  … and {} more", files.len() - 12));
        }
        if !untracked.is_empty() {
            lines.push(format!("{} untracked file(s) will be deleted.", untracked.len()));
        }
        lines.push("This cannot be undone.".into());
        let op = ops::discard(&path, &tracked, &untracked);
        self.dispatch(Action::confirm_danger("Discard Changes", lines, "Discard", Action::run(op, &path)));
    }

    /// Stage/unstage (or discard) the selected diff lines or hunk.
    fn diff_apply(&mut self, discard: bool) {
        if self.status_is_stale() {
            return;
        }
        let Some(v) = &self.view else { return };
        let Some(d) = &v.diff else { return };
        if !d.is_stageable() {
            return;
        }
        let Some(diff) = &d.diff else { return };
        let sel = d.selection();
        let path = v.path.clone();
        let (dir, cached, reverse) = match (&d.source, discard) {
            (DiffSource::Unstaged, false) => (Direction::Forward, true, false),
            (DiffSource::Staged, false) => (Direction::Reverse, true, true),
            (DiffSource::Unstaged, true) => (Direction::Reverse, false, true),
            _ => return,
        };
        if discard && d.kind == '?' {
            self.toast_err("Discard the whole file to remove an untracked file");
            return;
        }
        let Some(patch_text) = patch::build(diff, &sel, dir) else {
            self.toast_err("No changed lines selected");
            return;
        };
        let ita = (d.kind == '?' && !discard).then(|| d.file.clone());
        let op = ops::apply_patch(&path, patch_text, cached, reverse, ita.as_deref());
        if let Some(v) = &mut self.view
            && let Some(d) = &mut v.diff
        {
            d.anchor = None;
        }
        if discard {
            let n = sel.len();
            self.dispatch(Action::confirm_danger(
                "Discard Lines",
                vec![format!("Discard {n} changed line(s) from the working tree?"), "This cannot be undone.".into()],
                "Discard",
                Action::run(op, &path),
            ));
        } else {
            self.run_op(op, path, After::Nothing);
        }
    }

    /// While a commit message is being generated the message is read-only and can't be
    /// committed. Returns true (after telling the user) when that is the case.
    pub fn ai_busy(&mut self) -> bool {
        let busy = self.view.as_ref().is_some_and(|v| v.ai_pending);
        if busy {
            self.toast_info("Generating a commit message… (Esc or ✕ Cancel stops it)");
        }
        busy
    }

    fn commit(&mut self) {
        if self.ai_busy() || self.status_is_stale() {
            return;
        }
        let Some(v) = &self.view else { return };
        let msg = v.message.text();
        if msg.trim().is_empty() {
            self.toast_err("Enter a commit message first");
            self.focus = Pane::Message;
            return;
        }
        if !v.amend && v.status.staged.is_empty() {
            self.toast_err("Nothing is staged");
            return;
        }
        let path = v.path.clone();
        let op = ops::commit(&path, &msg, v.amend);
        self.run_op(op, path, After::ClearMessage);
    }

    fn generate_commit_message(&mut self) {
        let Some(v) = &self.view else { return };
        if v.ai_pending {
            self.toast_info("Already generating a commit message…");
            return;
        }
        if !v.amend && v.status.staged.is_empty() {
            if self.status_is_stale() {
                return;
            }
            self.toast_err("Nothing is staged");
            return;
        }
        let cfg = self.config.ai.clone();
        let Some(v) = &mut self.view else { return };
        v.ai_gen += 1;
        v.ai_pending = true;
        let (epoch, ai_gen) = (v.epoch, v.ai_gen);
        let req = crate::ai::commit::CommitRequest { repo: v.path.clone(), amend: v.amend, hint: v.message.text() };
        self.toast_info(format!("Generating a commit message with {}…", crate::ai::describe(&cfg)));
        self.spawn(move || {
            let result = crate::ai::commit::generate(&cfg, &req).map_err(|e| format!("{e:#}"));
            crate::event::JobMsg::AiCommitMessage { epoch, ai_gen, result }
        });
    }

    fn cancel_ai(&mut self) {
        let Some(v) = &mut self.view else { return };
        if v.ai_pending {
            v.ai_gen += 1;
            v.ai_pending = false;
            self.toast_info("Commit message generation canceled");
        }
    }

    fn undo_ai(&mut self) {
        if self.ai_busy() {
            return;
        }
        let Some(v) = &mut self.view else { return };
        if let Some(prev) = v.message_backup.take() {
            v.message.set_text(&prev);
            self.toast_info("Restored the previous message");
        }
    }

    fn toggle_amend(&mut self) {
        // Amend changes what the message is generated from.
        if self.ai_busy() {
            return;
        }
        let Some(v) = &mut self.view else { return };
        v.amend = !v.amend;
        if v.amend && v.message.is_blank() {
            let (path, epoch) = (v.path.clone(), v.epoch);
            self.spawn(move || {
                let message = crate::git::read::commit_message(&path, "HEAD").unwrap_or_default();
                crate::event::JobMsg::AmendMessage { epoch, message }
            });
        }
    }
}

/// Split `origin/feature/x` into (`origin`, `feature/x`) using the known remote names.
pub fn split_remote(full: &str, remotes: &[String]) -> (String, String) {
    remotes
        .iter()
        .filter(|r| full.starts_with(&format!("{r}/")))
        .max_by_key(|r| r.len())
        .map(|r| (r.clone(), full[r.len() + 1..].to_string()))
        .unwrap_or_else(|| match full.split_once('/') {
            Some((a, b)) => (a.to_string(), b.to_string()),
            None => ("origin".into(), full.to_string()),
        })
}

fn paths_of(f: &crate::git::read::FileEntry) -> Vec<String> {
    let mut v = vec![f.path.clone()];
    if let Some(o) = &f.old_path {
        v.push(o.clone());
    }
    v
}
