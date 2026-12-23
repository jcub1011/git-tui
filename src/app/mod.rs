//! Application state and the reactions to background job results.

pub mod actions;
pub mod autofetch;
pub mod branch_tree;
pub mod browse;
pub mod forms;
pub mod input;
pub mod menus;
pub mod modal;
pub mod tooltip;
pub mod view;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use git2::Oid;
use notify_debouncer_mini::{
    DebounceEventResult, Debouncer, new_debouncer, notify::RecommendedWatcher, notify::RecursiveMode,
};
use ratatui::layout::Rect;

use crate::cache;
use crate::config::Config;
use crate::event::{AppEvent, JobMsg};
use crate::git::cli::{self, OutLine};
use crate::git::ops::{Op, OpKind, SyncKind};
use crate::git::read::{self, DiffSource};
use crate::ui::hit::{Hit, HitMap, Pane, Split};
use crate::workspace::tree::{self, TreeRow};
use crate::workspace::{RepoEntry, registry};
use actions::After;
use modal::{LogView, Modal};
use view::{DetailMode, DiffView, ListState, RepoView};

const LOG_PAGE: usize = 2000;
const HISTORY_MAX: usize = 5000;
pub const SUMMARY_INTERVAL: Duration = Duration::from_secs(120);

pub struct RunningOp {
    pub label: String,
    pub repo: PathBuf,
    pub after: After,
    /// Set for fetch/pull/push, whose results change the repo's ahead/behind counts.
    pub sync: Option<SyncKind>,
    /// Writes the index; other index-writing ops on the same repo wait for it.
    pub index: bool,
}

/// An op waiting for another on the same repo to finish: an index-writing op for an earlier
/// one, a fetch/pull/push for an auto-fetch.
struct QueuedOp {
    id: u64,
    op: Op,
    repo: PathBuf,
    after: After,
    show_log: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drag {
    Split(Split),
    Column(crate::ui::hit::Column),
    DiffSelect,
    /// Drag-selecting a range of files in the staging lists.
    DetailSelect,
    /// Dragging a scrollbar's thumb; `grab` is the thumb row held, relative to its top.
    Scroll {
        target: crate::ui::hit::ScrollTarget,
        grab: u16,
    },
    /// Drag-selecting plain text (see [`TextSel`]).
    Text,
    /// Drag-selecting in the commit message editor.
    MessageSelect,
}

/// A drag selection of plain text, in screen cells. It runs like a terminal's: from the anchor
/// to the end of its row, whole rows between, and the head's row up to the head, all clipped
/// to `rect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSel {
    pub area: crate::ui::hit::TextArea,
    /// The text region the selection started in, as drawn then; the selection ends if the
    /// region is no longer drawn there.
    pub rect: Rect,
    pub anchor: (u16, u16),
    pub head: (u16, u16),
    /// The selected text, read from the last drawn frame.
    pub text: String,
}

impl TextSel {
    /// The selected column span of each row, top to bottom: `(y, x0, x1)` with `x1` exclusive.
    pub fn spans(&self) -> Vec<(u16, u16, u16)> {
        let (a, b) = if (self.anchor.1, self.anchor.0) <= (self.head.1, self.head.0) {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        };
        let (left, right) = (self.rect.x, self.rect.x + self.rect.width);
        (a.1..=b.1)
            .map(|y| {
                let x0 = if y == a.1 { a.0 } else { left };
                let x1 = if y == b.1 { b.0 + 1 } else { right };
                (y, x0, x1.min(right))
            })
            .collect()
    }
}

/// Rectangles from the last draw, used for splitter math.
#[derive(Debug, Default, Clone, Copy)]
pub struct Areas {
    /// The repo and branch bar of the compact layout; empty when it is not drawn.
    pub top_bar: Rect,
    pub main: Rect,
    /// The part of `main` the columns and the diff share: all of it, unless the Commit pane is
    /// a row along the bottom.
    pub upper: Rect,
    pub columns: Rect,
    pub repos: Rect,
    pub refs: Rect,
    pub graph: Rect,
    pub detail: Rect,
    pub diff: Rect,
    /// The Changes pane area shared by the file lists and the commit message box.
    pub wip: Rect,
    /// The commit view's area (message, details and file list).
    pub commit: Rect,
    /// The commit view's scrollable message; empty when no commit is shown.
    pub commit_msg: Rect,
    /// Rows of the commit view between the message and the file list (details and rule).
    pub commit_fixed: u16,
    /// History columns from the last draw: (start x, end x exclusive), indexed by `Column`.
    pub history_cols: [Option<(u16, u16)>; 5],
}

/// A model listing for the AI Settings form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelsState {
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

pub struct App {
    pub config: Config,
    pub config_path: PathBuf,
    pub tx: Sender<AppEvent>,

    pub entries: Vec<RepoEntry>,
    pub tree_rows: Vec<TreeRow>,
    pub tree_list: ListState,
    pub collapsed_groups: HashSet<String>,

    pub view: Option<RepoView>,
    next_gen: u64,
    watcher: Option<Debouncer<RecommendedWatcher>>,

    pub focus: Pane,
    pub modals: Vec<Modal>,
    pub hits: HitMap,
    pub areas: Areas,
    pub drag: Option<Drag>,
    /// The window is too narrow for Repos and Branches as columns; they open as drawers. Set by
    /// each draw (see [`App::set_compact`]).
    pub compact: bool,
    pub text_sel: Option<TextSel>,
    pub last_click: Option<(Instant, Hit)>,

    pub running: HashMap<u64, RunningOp>,
    next_op: u64,
    queued: VecDeque<QueuedOp>,
    pub auto_fetch: autofetch::AutoFetch,
    pub history: VecDeque<String>,
    /// Model lists fetched for the AI Settings form, by provider and connection settings.
    pub ai_models: HashMap<crate::ai::ModelsKey, ModelsState>,
    pub toast: Option<(String, bool, Instant)>,
    pub last_summary_sweep: Instant,
    pub spinner: usize,
    pub quit: bool,
    /// Set when the screen may hold something the app did not draw; the main loop then
    /// repaints everything and turns mouse capture and bracketed paste back on.
    pub redraw_all: bool,
    /// Opened on first copy (see [`App::copy_text`]).
    #[cfg_attr(test, allow(dead_code))]
    clipboard: Option<arboard::Clipboard>,
    /// What the last copy put on the clipboard (tests copy here instead).
    #[cfg(test)]
    pub last_copy: Option<String>,
    /// The native folder picker is open (it runs on its own thread).
    pub picker_open: bool,
    /// What the mouse is resting on, for tooltips.
    pub hover: Option<tooltip::Hover>,
    /// Azure DevOps repository lists fetched this session, by lowercase organization.
    pub azure_cache: HashMap<String, crate::azure::RepoList>,
    /// Where repo snapshots are read from; `None` turns the disk cache off.
    pub cache_dir: Option<PathBuf>,
    cache: Option<cache::Writer>,
}

impl App {
    pub fn new(config_path: PathBuf, cache_dir: Option<PathBuf>, tx: Sender<AppEvent>) -> Self {
        let (config, load_err) = match Config::load(&config_path) {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(format!("{e:#}"))),
        };
        let index = cache_dir.as_deref().map(cache::load_index).unwrap_or_default();
        let entries =
            config.repos.iter().map(|r| RepoEntry::from_config(r, index.get(&registry::path_key(&r.path)))).collect();
        let writer = cache_dir.clone().map(cache::Writer::start);
        let collapsed_groups = config.ui.collapsed_groups.iter().cloned().collect();
        let mut app = Self {
            config,
            config_path,
            tx,
            entries,
            tree_rows: Vec::new(),
            tree_list: ListState::default(),
            collapsed_groups,
            view: None,
            next_gen: 0,
            watcher: None,
            focus: Pane::Repos,
            modals: Vec::new(),
            hits: HitMap::default(),
            areas: Areas::default(),
            drag: None,
            compact: false,
            text_sel: None,
            last_click: None,
            running: HashMap::new(),
            next_op: 0,
            queued: VecDeque::new(),
            auto_fetch: autofetch::AutoFetch::default(),
            history: VecDeque::new(),
            ai_models: HashMap::new(),
            toast: None,
            last_summary_sweep: Instant::now(),
            spinner: 0,
            quit: false,
            redraw_all: false,
            clipboard: None,
            #[cfg(test)]
            last_copy: None,
            picker_open: false,
            hover: None,
            azure_cache: HashMap::new(),
            cache_dir,
            cache: writer,
        };
        app.rebuild_tree();
        if let Some(e) = load_err {
            app.toast_err(e);
        }
        // Reopen the last repo if it is still registered. It goes first so the summary sweep
        // below can skip it (its view keeps its badge up to date).
        if let Some(last) = app.config.ui.last_repo.clone()
            && (app.entries.iter().any(|e| registry::same_path(&e.path, &last) && !e.missing) || last.exists())
        {
            app.open_repo(last);
            if let Some(i) = app.tree_index_of(app.view.as_ref().map(|v| v.path.clone()).as_deref()) {
                app.tree_list.sel = i;
            }
        }
        app.refresh_all_summaries();
        if app.entries.is_empty() {
            app.toast_info(
                "No repos yet: c clones, C browses Azure DevOps, a / Ctrl+O adds an existing clone (? for help)",
            );
        }
        app
    }

    // ---------------------------------------------------------------------------------------
    // Utilities
    // ---------------------------------------------------------------------------------------

    pub fn spawn<F>(&self, f: F)
    where
        F: FnOnce() -> JobMsg + Send + 'static,
    {
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(AppEvent::Job(f()));
        });
    }

    pub fn toast_info(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), false, Instant::now()));
    }

    /// Put `text` on the system clipboard and say so.
    pub fn copy_text(&mut self, text: String) {
        let lines = text.lines().count();
        #[cfg(test)]
        let res: Result<(), arboard::Error> = {
            self.last_copy = Some(text);
            Ok(())
        };
        #[cfg(not(test))]
        // Kept for the app's lifetime: on Linux the clipboard empties when its owner is dropped.
        let res = match &mut self.clipboard {
            Some(c) => c.set_text(text),
            None => arboard::Clipboard::new().and_then(|mut c| {
                let r = c.set_text(text);
                self.clipboard = Some(c);
                r
            }),
        };
        match res {
            Ok(()) => self.toast_info(format!("Copied {lines} line(s) to the clipboard")),
            Err(e) => self.toast_err(format!("Couldn't copy to the clipboard: {e}")),
        }
    }

    pub fn toast_err(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.push_history(format!("! {msg}"));
        self.toast = Some((msg, true, Instant::now()));
    }

    fn push_history(&mut self, line: String) {
        self.history.push_back(line);
        while self.history.len() > HISTORY_MAX {
            self.history.pop_front();
        }
    }

    /// The name to show for an open repo path: its alias if registered with one, else the
    /// folder name (linked worktrees and submodules are not registered, so they use theirs).
    pub fn display_name_of(&self, path: &Path) -> String {
        self.entries
            .iter()
            .find(|e| registry::same_path(&e.path, path))
            .map(|e| e.display_name())
            .unwrap_or_else(|| path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
    }

    pub fn save_config(&mut self) {
        self.config.repos = self
            .entries
            .iter()
            .map(|e| crate::config::RepoConfig { path: e.path.clone(), alias: e.alias.clone() })
            .collect();
        if let Err(e) = self.config.save(&self.config_path) {
            self.toast_err(format!("Could not save config: {e:#}"));
        }
    }

    /// Persist UI settings (layout, collapsed state).
    pub fn persist_ui(&mut self) {
        self.config.ui.collapsed_groups = self.collapsed_groups.iter().cloned().collect();
        self.config.ui.collapsed_groups.sort();
        self.save_config();
    }

    pub fn repo_path(&self) -> Option<PathBuf> {
        self.view.as_ref().map(|v| v.path.clone())
    }

    /// The fetch/pull/push running against `repo`, if any (the earliest started wins, and an
    /// auto-fetch comes last).
    pub fn syncing(&self, repo: &Path) -> Option<SyncKind> {
        self.running
            .iter()
            .filter(|(_, r)| r.sync.is_some() && registry::same_path(&r.repo, repo))
            .min_by_key(|(id, _)| **id)
            .and_then(|(_, r)| r.sync)
            .or_else(|| self.auto_fetch.is_running(repo).then_some(SyncKind::Fetch))
    }

    // ---------------------------------------------------------------------------------------
    // Repo tree
    // ---------------------------------------------------------------------------------------

    pub fn rebuild_tree(&mut self) {
        let prev = self.tree_rows.get(self.tree_list.sel).cloned();
        let prev_path = match &prev {
            Some(TreeRow::Clone { entry, .. }) => self.entries.get(*entry).map(|e| e.path.clone()),
            _ => None,
        };
        self.tree_rows = tree::build(&self.entries, &self.collapsed_groups, &self.config.group_aliases);
        let idx = match (&prev, prev_path) {
            (_, Some(p)) => self.tree_index_of(Some(&p)),
            (Some(TreeRow::Group { key, .. }), _) => {
                self.tree_rows.iter().position(|r| matches!(r, TreeRow::Group { key: k, .. } if k == key))
            }
            _ => None,
        };
        if let Some(i) = idx {
            self.tree_list.sel = i;
        }
        self.tree_list.clamp(self.tree_rows.len());
    }

    pub fn tree_index_of(&self, path: Option<&Path>) -> Option<usize> {
        let path = path?;
        self.tree_rows.iter().position(|r| match r {
            TreeRow::Clone { entry, .. } => registry::same_path(&self.entries[*entry].path, path),
            _ => false,
        })
    }

    pub fn entry_index(&self, path: &Path) -> Option<usize> {
        self.entries.iter().position(|e| registry::same_path(&e.path, path))
    }

    pub fn refresh_summary(&self, path: PathBuf) {
        self.spawn(move || {
            let result = read::summarize_with_remote(&path).map_err(|e| format!("{e:#}"));
            JobMsg::Summary { path, result }
        });
    }

    pub fn refresh_all_summaries(&mut self) {
        self.last_summary_sweep = Instant::now();
        // The open repo's badge comes from its own refreshes; scanning it again is wasted work.
        let open = self.repo_path();
        let paths: Vec<PathBuf> = self
            .entries
            .iter()
            .filter(|e| !e.missing && !open.as_deref().is_some_and(|o| registry::same_path(o, &e.path)))
            .map(|e| e.path.clone())
            .collect();
        let tx = self.tx.clone();
        // One sequential worker keeps the machine quiet even with many clones.
        thread::spawn(move || {
            for path in paths {
                let result = read::summarize_with_remote(&path).map_err(|e| format!("{e:#}"));
                if tx.send(AppEvent::Job(JobMsg::Summary { path, result })).is_err() {
                    return;
                }
            }
            let _ = tx.send(AppEvent::Job(JobMsg::SummarySweepDone));
        });
    }

    /// Set the open repo's badge from what its view has read, instead of scanning it again.
    fn update_open_summary(&mut self) {
        let Some(v) = &self.view else { return };
        let (Some(refs), true) = (&v.refs, v.status_loaded) else { return };
        let summary = read::RepoSummary::from_parts(refs, &v.status_base);
        if let Some(i) = self.entry_index(&v.path) {
            let e = &mut self.entries[i];
            let rebuild = e.summary.as_ref().map(|s| s.worktrees.len()) != Some(summary.worktrees.len());
            e.summary = Some(summary);
            e.error = None;
            e.missing = false;
            if rebuild {
                self.rebuild_tree();
            }
        }
    }

    // ---------------------------------------------------------------------------------------
    // Disk cache
    // ---------------------------------------------------------------------------------------

    /// Queue a save of the open repo's snapshot.
    fn save_view_snapshot(&mut self) {
        let (Some(w), Some(v)) = (&self.cache, &mut self.view) else { return };
        if let Some(snap) = v.snapshot(LOG_PAGE) {
            v.snapshot_saved = true;
            w.send(cache::Write::Snapshot(Box::new(snap)));
        }
    }

    /// Save the open repo's snapshot the first time every read started at open has landed.
    fn maybe_save_snapshot(&mut self) {
        if self.view.as_ref().is_some_and(|v| v.is_fresh() && !v.snapshot_saved) {
            self.save_view_snapshot();
        }
    }

    /// Queue a save of every registered repo's remote and badge.
    fn save_index(&self) {
        let Some(w) = &self.cache else { return };
        let index = self
            .entries
            .iter()
            .map(|e| {
                let entry = cache::IndexEntry { remote: e.remote.clone(), summary: e.summary.clone() };
                (registry::path_key(&e.path), entry)
            })
            .collect();
        w.send(cache::Write::Index(index));
    }

    /// Forget a repo's cached snapshot.
    fn forget_cached(&self, path: &Path) {
        if let Some(w) = &self.cache {
            w.send(cache::Write::Remove(path.to_path_buf()));
        }
    }

    /// Save everything to the cache and wait for the writes to finish. Runs when the app is
    /// dropped, so it happens on every way out of the main loop.
    fn shutdown(&mut self) {
        self.save_view_snapshot();
        self.save_index();
        if let Some(w) = &mut self.cache {
            w.finish();
        }
    }

    pub fn add_existing(&mut self, path: &Path) -> anyhow::Result<bool> {
        let added = registry::add(&mut self.config, path)?;
        if added {
            let p = self.config.repos.last().expect("just added").path.clone();
            self.entries.push(RepoEntry::load(p.clone()));
            self.save_config();
            self.rebuild_tree();
            self.refresh_summary(p);
        }
        Ok(added)
    }

    fn remove_repo(&mut self, path: &Path) {
        if self.view.as_ref().is_some_and(|v| registry::same_path(&v.path, path)) {
            self.close_repo();
        }
        self.forget_cached(path);
        self.auto_fetch.forget(path);
        self.forget_submodule_decline(path);
        registry::remove(&mut self.config, path);
        self.entries.retain(|e| !registry::same_path(&e.path, path));
        self.save_config();
        self.rebuild_tree();
        self.toast_info(format!("Removed {} from the list (files untouched)", path.display()));
    }

    fn ask_delete_repo(&mut self, path: PathBuf) {
        self.toast_info("Checking for unsaved work…");
        self.spawn(move || {
            let warnings = read::delete_warnings(&path).map_err(|e| format!("{e:#}"));
            let worktree_of = read::main_worktree_of(&path);
            JobMsg::DeleteInfo { path, warnings, worktree_of }
        });
    }

    fn delete_repo(&mut self, path: PathBuf, worktree_of: Option<PathBuf>) {
        if self.auto_fetch.is_running(&path) {
            self.toast_err("This repo is being auto-fetched; try again in a moment");
            return;
        }
        // Not while its files are being deleted.
        self.auto_fetch.forget(&path);
        // Release every handle on the folder first; Windows refuses to delete open files.
        if self.view.as_ref().is_some_and(|v| v.path.starts_with(&path) || registry::same_path(&v.path, &path)) {
            self.close_repo();
        }
        self.forget_cached(&path);
        if let Some(main) = worktree_of {
            let op = crate::git::ops::worktree_remove(&main, &path.to_string_lossy(), true);
            self.remove_repo(&path);
            self.run_op(op, main, After::Nothing);
            return;
        }
        self.toast_info(format!("Deleting {}…", path.display()));
        self.spawn(move || {
            let result = registry::delete_from_disk(&path).map_err(|e| format!("{e:#}"));
            JobMsg::Deleted { path, result }
        });
    }

    fn open_external(&mut self, path: &Path, terminal: bool) {
        let res = if cfg!(windows) {
            if terminal {
                launch(std::process::Command::new("wt").args(["-d", &path.to_string_lossy()])).or_else(|_| {
                    launch(std::process::Command::new("cmd").args([
                        "/C",
                        "start",
                        "",
                        "/D",
                        &path.to_string_lossy(),
                        "cmd",
                    ]))
                })
            } else {
                launch(std::process::Command::new("explorer").arg(path))
            }
        } else if cfg!(target_os = "macos") {
            let mut c = std::process::Command::new("open");
            if terminal {
                c.args(["-a", "Terminal"]);
            }
            launch(c.arg(path))
        } else {
            let prog = if terminal {
                std::env::var("TERMINAL").unwrap_or_else(|_| "x-terminal-emulator".into())
            } else {
                "xdg-open".into()
            };
            let mut c = std::process::Command::new(prog);
            if terminal {
                c.current_dir(path);
            } else {
                c.arg(path);
            }
            launch(&mut c)
        };
        if let Err(e) = res {
            self.toast_err(format!("Could not open: {e}"));
        }
        self.redraw_all = true;
    }

    fn open_file(&mut self, path: &Path) {
        let res = if cfg!(windows) {
            launch(std::process::Command::new("cmd").args(["/C", "start", ""]).arg(path))
        } else if cfg!(target_os = "macos") {
            launch(std::process::Command::new("open").arg(path))
        } else {
            launch(std::process::Command::new("xdg-open").arg(path))
        };
        if let Err(e) = res {
            self.toast_err(format!("Could not open file: {e}"));
        }
        self.redraw_all = true;
    }

    // ---------------------------------------------------------------------------------------
    // Active repo
    // ---------------------------------------------------------------------------------------

    pub fn open_repo(&mut self, path: PathBuf) {
        let path = registry::normalize_path(&path);
        if let Err(e) = read::open(&path) {
            self.toast_err(format!("{e:#}"));
            return;
        }
        // Keep what the repo being left looks like now, for the next time it is opened.
        self.save_view_snapshot();
        self.next_gen += 1;
        let collapsed = self.config.ui.collapsed_ref_sections.iter().cloned().collect();
        let mut view = RepoView::new(path.clone(), self.next_gen, collapsed);
        view.priority = self.config.ui.priority_branches.clone();
        view.file_tree = self.config.ui.file_tree;
        view.detail_collapsed = self.config.ui.collapsed_change_sections.iter().cloned().collect();
        // Show the cached snapshot right away; the reads below replace it.
        if let Some(snap) = self.cache_dir.as_deref().and_then(|d| cache::load_snapshot(d, &path)) {
            view.hydrate(snap);
        }
        let hydrated = view.pending_select.is_none() && view.selected_commit().is_some();
        self.view = Some(view);
        self.config.ui.last_repo = Some(path.clone());
        self.save_config();
        self.start_watcher(&path);
        self.prioritize_auto_fetch(&path);
        // History, refs, and status all start now; none waits for another.
        self.load_log(true);
        if let Some(v) = &mut self.view {
            v.log_started_for_open = true;
        }
        self.refresh(false);
        if hydrated {
            self.on_graph_select();
        }
        if self.focus == Pane::Diff || self.focus == Pane::Message {
            self.focus = Pane::Graph;
        }
        self.close_drawer();
    }

    /// Close the open repo. It is not saved to the cache: this only happens when the repo is
    /// being removed or deleted.
    fn close_repo(&mut self) {
        self.watcher = None;
        self.view = None;
        if !matches!(self.focus, Pane::Repos) {
            self.focus = Pane::Repos;
        }
    }

    fn start_watcher(&mut self, path: &Path) {
        self.watcher = None;
        let tx = self.tx.clone();
        let root = path.to_path_buf();
        let repo = git2::Repository::open(path).ok();
        let handler = move |res: DebounceEventResult| {
            let relevant = match res {
                Ok(notify_debouncer_mini::DebouncedEventBatch::Events(events)) => {
                    events.iter().any(|e| is_relevant_change(repo.as_ref(), &root, &e.path))
                }
                Ok(_) => true,
                Err(_) => false,
            };
            if relevant {
                let _ = tx.send(AppEvent::FsChanged(root.clone()));
            }
        };
        match new_debouncer(Duration::from_millis(400), handler) {
            Ok(mut d) => {
                if d.watcher().watch(path, RecursiveMode::Recursive).is_ok() {
                    self.watcher = Some(d);
                }
            }
            Err(e) => self.push_history(format!("! file watcher unavailable: {e}")),
        }
    }

    /// Reload refs and status. `full` forces the history to reload too.
    pub fn refresh(&mut self, full: bool) {
        let Some(v) = &mut self.view else { return };
        if full {
            v.refs_signature = 0;
        }
        if v.refresh_jobs > 0 {
            v.refresh_pending = true;
            return;
        }
        v.refresh_jobs = 2;
        v.refresh_seq += 1;
        let (path, epoch, seq) = (v.path.clone(), v.epoch, v.refresh_seq);
        // Separate jobs: refs are quick, while the working-tree scan can take seconds on a
        // large repo and should not hold the branches (and history) back.
        let p = path.clone();
        self.spawn(move || JobMsg::Refs { epoch, result: read::refs(&p).map_err(|e| format!("{e:#}")) });
        self.spawn(move || JobMsg::Status { epoch, seq, result: read::status(&path).map_err(|e| format!("{e:#}")) });
    }

    /// One of a refresh's two reads landed; start the queued refresh once both have.
    fn refresh_job_done(&mut self) {
        let Some(v) = &mut self.view else { return };
        v.refresh_jobs = v.refresh_jobs.saturating_sub(1);
        if v.refresh_jobs == 0 && std::mem::take(&mut v.refresh_pending) {
            self.refresh(false);
        }
    }

    /// Load history. `reset` starts a new streaming worker (dropping any previous one, which
    /// kills its `git log`); otherwise the current worker is asked for its next page.
    pub fn load_log(&mut self, reset: bool) {
        let all = self.config.ui.all_branches;
        let tx = self.tx.clone();
        let Some(v) = &mut self.view else { return };
        if reset {
            v.log_gen += 1;
            if v.pending_select.is_none() {
                v.pending_select = v.selected_commit().map(|c| c.oid);
            }
            let (demand_tx, demand_rx) = std::sync::mpsc::channel::<()>();
            v.log_demand = Some(demand_tx);
            let (path, epoch, log_gen) = (v.path.clone(), v.epoch, v.log_gen);
            thread::spawn(move || {
                let send =
                    |skip: usize, result| tx.send(AppEvent::Job(JobMsg::Log { epoch, log_gen, skip, result })).is_ok();
                let mut stream = match crate::git::log::LogStream::start(&path, all) {
                    Ok(s) => s,
                    Err(e) => {
                        send(0, Err(format!("{e:#}")));
                        return;
                    }
                };
                let mut loaded = 0;
                while demand_rx.recv().is_ok() {
                    let page = stream.next_page(LOG_PAGE).map_err(|e| format!("{e:#}"));
                    let (n, more) = match &page {
                        Ok((rows, more)) => (rows.len(), *more),
                        Err(_) => (0, false),
                    };
                    if !send(loaded, page) || !more {
                        break;
                    }
                    loaded += n;
                }
            });
        } else if v.log_loading || !v.log_more {
            return;
        }
        v.log_loading = true;
        if let Some(d) = &v.log_demand {
            let _ = d.send(());
        }
    }

    /// Load another page when the view nears the end of what's loaded.
    pub fn maybe_load_more(&mut self) {
        let Some(v) = &self.view else { return };
        let near = v.graph.sel.max(v.graph.offset + v.graph.height) + 300 >= v.commits.len();
        if near && v.log_more && !v.log_loading {
            self.load_log(false);
        }
    }

    /// Select the tip of the checked-out branch: its uncommitted changes, else its HEAD commit.
    fn follow_tip(&mut self) {
        let Some(v) = &mut self.view else { return };
        v.select_tip();
        if v.pending_select.is_none() {
            self.on_graph_select();
        }
        // Leave a pane that is no longer shown, unless a commit message is being written.
        let Some(v) = &self.view else { return };
        if self.focus == Pane::Diff && v.diff.is_none() {
            self.focus = Pane::Detail;
        } else if self.focus == Pane::Message && !matches!(v.detail, DetailMode::Wip) && v.message.is_blank() {
            self.focus = Pane::Graph;
        }
    }

    /// React to a graph selection change.
    pub fn on_graph_select(&mut self) {
        self.maybe_load_more();
        let Some(v) = &mut self.view else { return };
        // A selection made while history reloads replaces the one waiting for it.
        if v.pending_select.is_some() && !v.commits.is_empty() {
            v.pending_select = v.selected_commit().map(|c| c.oid);
        }
        match v.selected_commit().map(|c| c.oid) {
            None => {
                if !matches!(v.detail, DetailMode::Wip) {
                    v.detail = DetailMode::Wip;
                    v.detail_list = ListState::default();
                    v.rebuild_detail_rows();
                    if v.diff.as_ref().is_some_and(|d| matches!(d.source, DiffSource::Commit(_))) {
                        v.diff = None;
                    }
                }
            }
            Some(oid) => {
                let same = match &v.detail {
                    DetailMode::Commit(c) => c.oid == oid,
                    DetailMode::Loading(o) => *o == oid,
                    DetailMode::Wip => false,
                };
                if same {
                    return;
                }
                v.detail = DetailMode::Loading(oid);
                v.detail_list = ListState::default();
                v.rebuild_detail_rows();
                if v.diff.as_ref().is_some_and(|d| d.source != DiffSource::Commit(oid)) {
                    v.diff = None;
                }
                let (path, epoch) = (v.path.clone(), v.epoch);
                self.spawn(move || {
                    let result = read::commit_detail(&path, oid).map_err(|e| format!("{e:#}"));
                    JobMsg::Commit { epoch, oid, result }
                });
            }
        }
    }

    pub fn jump_to(&mut self, oid: Oid) {
        let Some(v) = &mut self.view else { return };
        let wip = usize::from(v.has_wip_row());
        match v.commits.iter().position(|c| c.oid == oid) {
            Some(i) => {
                v.graph.sel = i + wip;
                v.graph.height = v.graph.height.max(1);
                // Center the jumped-to commit.
                v.graph.offset = v.graph.sel.saturating_sub(v.graph.height / 2);
                self.focus = Pane::Graph;
                self.on_graph_select();
            }
            None => {
                if v.log_more {
                    // Not loaded yet: load everything up to it.
                    v.pending_select = Some(oid);
                    self.toast_info("Loading more history…");
                    self.load_log(false);
                } else {
                    self.toast_err("That commit is not in the current history view");
                }
            }
        }
    }

    /// Show the diff for the selected detail row.
    pub fn open_selected_diff(&mut self) {
        use view::{DetailRow, FileSection};
        let Some(v) = &mut self.view else { return };
        let Some(row) = v.detail_rows.get(v.detail_list.sel).cloned() else { return };
        let DetailRow::File(sec, _) = row else { return };
        let Some(entry) = v.detail_row_entry(&row).cloned() else { return };
        let source = match (sec, &v.detail) {
            (FileSection::Unstaged | FileSection::Conflicted, _) => DiffSource::Unstaged,
            (FileSection::Staged, _) => DiffSource::Staged,
            (FileSection::Commit, DetailMode::Commit(c)) => DiffSource::Commit(c.oid),
            _ => return,
        };
        if let Some(d) = &v.diff
            && d.source == source
            && d.file == entry.path
        {
            return;
        }
        v.diff_gen += 1;
        v.diff = Some(DiffView::new(source, entry.path.clone(), entry.kind, v.diff_gen, v.ignore_ws));
        self.load_diff();
    }

    pub fn load_diff(&mut self) {
        let Some(v) = &mut self.view else { return };
        let Some(d) = &mut v.diff else { return };
        v.diff_gen += 1;
        d.epoch = v.diff_gen;
        let (path, epoch, diff_gen, source, file, ws) =
            (v.path.clone(), v.epoch, d.epoch, d.source.clone(), d.file.clone(), d.ignore_ws);
        self.spawn(move || {
            let result = read::file_diff(&path, &source, &file, ws).map_err(|e| format!("{e:#}"));
            JobMsg::Diff { epoch, diff_gen, result }
        });
    }

    // ---------------------------------------------------------------------------------------
    // Running git commands
    // ---------------------------------------------------------------------------------------

    pub fn run_op(&mut self, op: Op, repo: PathBuf, after: After) {
        self.start_op(op, repo, after, true);
    }

    /// Like run_op but never opens the log window (used for batch fetches).
    pub fn run_op_background(&mut self, op: Op, repo: PathBuf) {
        self.start_op(op, repo, After::Nothing, false);
    }

    /// Stage or unstage `paths`, moving them in the file list right away (dimmed until git
    /// confirms; see [`RepoView::recompute_status`]).
    pub fn run_index_op(&mut self, op: Op, repo: PathBuf, stage: bool, paths: Vec<String>) {
        let id = self.reserve_op_id();
        if let Some(v) = &mut self.view
            && registry::same_path(&v.path, &repo)
        {
            v.pending_index.push(view::PendingIndex { op_id: id, stage, paths, settle_seq: None });
            v.recompute_status();
        }
        self.launch_op(id, op, repo, After::Nothing, true);
    }

    fn reserve_op_id(&mut self) -> u64 {
        self.next_op += 1;
        self.next_op
    }

    fn start_op(&mut self, op: Op, repo: PathBuf, after: After, show_log: bool) {
        let id = self.reserve_op_id();
        self.launch_op(id, op, repo, after, show_log);
    }

    /// Run `op` now, or queue it behind an index-writing op already running on the same repo
    /// (two at once would race for `index.lock`, and must apply in the order they were asked).
    /// A fetch, pull or push likewise waits for an auto-fetch: both would lock the same refs.
    fn launch_op(&mut self, id: u64, op: Op, repo: PathBuf, after: After, show_log: bool) {
        if op.index && self.index_busy(&repo) {
            self.queued.push_back(QueuedOp { id, op, repo, after, show_log });
            return;
        }
        if op.sync.is_some() && self.auto_fetch.is_running(&repo) {
            self.toast_info("Waiting for auto-fetch to finish…");
            self.queued.push_back(QueuedOp { id, op, repo, after, show_log });
            return;
        }
        self.spawn_op(id, op, repo, after, show_log);
    }

    /// Start the fetches, pulls and pushes that waited for an auto-fetch of `repo`.
    fn release_queued_syncs(&mut self, repo: &Path) {
        let (ready, rest): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.queued)
            .into_iter()
            .partition(|q| q.op.sync.is_some() && registry::same_path(&q.repo, repo));
        self.queued = rest;
        for q in ready {
            self.spawn_op(q.id, q.op, q.repo, q.after, q.show_log);
        }
    }

    fn index_busy(&self, repo: &Path) -> bool {
        self.running.values().any(|r| r.index && registry::same_path(&r.repo, repo))
            || self.queued.iter().any(|q| q.op.index && registry::same_path(&q.repo, repo))
    }

    fn spawn_op(&mut self, id: u64, op: Op, repo: PathBuf, after: After, show_log: bool) {
        if op.kind == OpKind::Streaming && show_log {
            self.modals.push(Modal::Log(LogView::new(op.label.clone(), Some(id))));
        }
        self.push_history(format!("── {} ({})", op.label, repo.display()));
        self.running.insert(id, RunningOp { label: op.label.clone(), repo, after, sync: op.sync, index: op.index });
        let tx = self.tx.clone();
        thread::spawn(move || {
            let mut output = String::new();
            let mut success = true;
            for cmd in &op.cmds {
                let _ = tx.send(AppEvent::Job(JobMsg::OpOutput {
                    op_id: id,
                    line: OutLine::Line(format!("$ {}", cmd.display())),
                }));
                let res = match op.kind {
                    OpKind::Streaming => {
                        let (ltx, lrx) = std::sync::mpsc::channel::<OutLine>();
                        let tx2 = tx.clone();
                        let fwd = thread::spawn(move || {
                            for line in lrx {
                                let _ = tx2.send(AppEvent::Job(JobMsg::OpOutput { op_id: id, line }));
                            }
                        });
                        let r = cli::run_streaming(cmd, ltx);
                        let _ = fwd.join();
                        r
                    }
                    OpKind::Quick => cli::run(cmd),
                };
                match res {
                    Ok(out) => {
                        let text = out.combined();
                        if op.kind == OpKind::Quick && !text.is_empty() {
                            for l in text.lines() {
                                let _ = tx.send(AppEvent::Job(JobMsg::OpOutput {
                                    op_id: id,
                                    line: OutLine::Line(l.to_string()),
                                }));
                            }
                        }
                        if !text.is_empty() {
                            output.push_str(&text);
                            output.push('\n');
                        }
                        if !out.success {
                            success = false;
                            break;
                        }
                    }
                    Err(e) => {
                        output.push_str(&format!("{e:#}\n"));
                        success = false;
                        break;
                    }
                }
            }
            let _ = tx.send(AppEvent::Job(JobMsg::OpDone { op_id: id, success, output }));
        });
    }

    fn op_finished(&mut self, op_id: u64, success: bool, output: String) {
        let Some(op) = self.running.remove(&op_id) else { return };
        if op.index
            && let Some(i) = self.queued.iter().position(|q| q.op.index && registry::same_path(&q.repo, &op.repo))
            && let Some(q) = self.queued.remove(i)
        {
            self.spawn_op(q.id, q.op, q.repo, q.after, q.show_log);
        }
        if let Some(v) = &mut self.view
            && let Some(i) = v.pending_index.iter().position(|p| p.op_id == op_id)
        {
            if success {
                // The refresh started below (or queued behind one in flight) settles it.
                v.pending_index[i].settle_seq = Some(v.refresh_seq + 1);
            } else {
                v.pending_index.remove(i);
                v.recompute_status();
            }
        }
        self.push_history(if success { format!("✓ {}", op.label) } else { format!("✗ {} failed", op.label) });

        // Update or open the log window.
        let mut had_window = false;
        for m in self.modals.iter_mut() {
            if let Modal::Log(lv) = m
                && lv.op_id == Some(op_id)
            {
                lv.done = Some(success);
                had_window = true;
            }
        }
        if success {
            if had_window {
                // Close it automatically on success; the output stays in the command log (L).
                self.modals.retain(|m| !matches!(m, Modal::Log(lv) if lv.op_id == Some(op_id)));
            }
            self.toast_info(format!("✓ {}", op.label));
        } else {
            if !had_window {
                let mut lv = LogView::new(format!("{} — failed", op.label), Some(op_id));
                for l in output.lines() {
                    lv.push(l.to_string(), false);
                }
                if lv.lines.is_empty() {
                    lv.lines.push("(no output)".into());
                }
                lv.done = Some(false);
                self.modals.push(Modal::Log(lv));
            }
            self.toast_err(format!("✗ {} failed", op.label));
        }

        if success && op.sync.is_some() {
            self.auto_fetch.clear_error(&op.repo);
        }
        if success {
            match &op.after {
                After::Nothing => {}
                After::ClearMessage => {
                    if let Some(v) = &mut self.view
                        && registry::same_path(&v.path, &op.repo)
                    {
                        v.message.clear();
                        v.message_backup = None;
                        v.amend = false;
                    }
                }
                After::RegisterRepo(p) => match self.add_existing(p) {
                    Ok(_) => {
                        let p = p.clone();
                        if let Some(i) = self.tree_index_of(Some(&p)) {
                            self.tree_list.sel = i;
                            self.tree_list.ensure_visible();
                        }
                        self.open_repo(p);
                    }
                    Err(e) => self.toast_err(format!("{e:#}")),
                },
            }
        }

        // Anything may have changed; refresh whatever shows this repo.
        let active = self.view.as_ref().map(|v| v.path.clone());
        if let Some(a) = &active
            && (registry::same_path(a, &op.repo) || a.starts_with(&op.repo) || op.repo.starts_with(a))
        {
            self.refresh(false);
        }
        // The open repo's badge follows its refresh; others need their own read.
        let is_open = active.as_deref().is_some_and(|a| registry::same_path(a, &op.repo));
        if !is_open && self.entry_index(&op.repo).is_some() {
            self.refresh_summary(op.repo.clone());
        }
    }

    // ---------------------------------------------------------------------------------------
    // Events
    // ---------------------------------------------------------------------------------------

    pub fn handle_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Input(e) => self.handle_input(e),
            // Handled by the main loop, which ends the app.
            AppEvent::InputFailed(_) => {}
            AppEvent::Job(j) => self.handle_job(j),
            AppEvent::FsChanged(root) => {
                if self.view.as_ref().is_some_and(|v| v.path == root) {
                    self.refresh(false);
                }
            }
        }
    }

    /// Periodic housekeeping, called when the event loop is idle.
    pub fn tick(&mut self) {
        self.spinner = self.spinner.wrapping_add(1);
        if let Some((_, err, at)) = &self.toast {
            let ttl = if *err { 8 } else { 4 };
            if at.elapsed() > Duration::from_secs(ttl) {
                self.toast = None;
            }
        }
        if self.last_summary_sweep.elapsed() > SUMMARY_INTERVAL {
            self.refresh_all_summaries();
        }
        self.auto_fetch_tick();
        self.maybe_prompt_submodules();
    }

    fn handle_job(&mut self, job: JobMsg) {
        match job {
            JobMsg::Summary { path, result } => {
                if let Some(i) = self.entry_index(&path) {
                    let e = &mut self.entries[i];
                    let had_wt = e.summary.as_ref().map(|s| s.worktrees.len()).unwrap_or(0);
                    match result {
                        Ok((s, remote)) => {
                            let now_wt = s.worktrees.len();
                            e.summary = Some(s);
                            e.error = None;
                            e.missing = false;
                            let regroup = e.set_remote_url(remote.as_deref());
                            if had_wt != now_wt || regroup {
                                self.rebuild_tree();
                            }
                        }
                        Err(err) => {
                            e.missing = !e.path.exists();
                            e.error = Some(err);
                        }
                    }
                }
            }
            JobMsg::SummarySweepDone => self.save_index(),
            JobMsg::Refs { epoch, result } => self.apply_refs(epoch, result),
            JobMsg::Status { epoch, seq, result } => self.apply_status(epoch, seq, result),
            JobMsg::Log { epoch, log_gen, skip, result } => {
                self.apply_log(epoch, log_gen, skip, result);
                // After the selection has settled, so the snapshot keeps the right commit.
                self.maybe_save_snapshot();
            }
            JobMsg::Commit { epoch, oid, result } => {
                let Some(v) = &mut self.view else { return };
                if v.epoch != epoch || !matches!(v.detail, DetailMode::Loading(o) if o == oid) {
                    return;
                }
                match result {
                    Ok(c) => {
                        v.detail = DetailMode::Commit(Box::new(c));
                        v.commit_msg_scroll = 0;
                        v.rebuild_detail_rows();
                    }
                    Err(e) => {
                        v.detail = DetailMode::Wip;
                        v.rebuild_detail_rows();
                        self.toast_err(e);
                    }
                }
            }
            JobMsg::Diff { epoch, diff_gen, result } => {
                let Some(v) = &mut self.view else { return };
                if v.epoch != epoch {
                    return;
                }
                let Some(d) = &mut v.diff else { return };
                if d.epoch != diff_gen {
                    return;
                }
                match result {
                    Ok(fd) => {
                        let keep = d.list;
                        d.error = None;
                        d.set_diff(fd);
                        d.list.sel = keep.sel;
                        d.list.offset = keep.offset;
                        d.list.clamp(d.rows.len());
                    }
                    Err(e) => d.error = Some(e),
                }
            }
            JobMsg::AiModels { key, result } => {
                self.ai_models.insert(
                    key,
                    match result {
                        Ok(list) => ModelsState::Ready(list),
                        Err(e) => ModelsState::Failed(e),
                    },
                );
                // Show the list in any open AI Settings form.
                let mut modals = std::mem::take(&mut self.modals);
                for m in &mut modals {
                    if let Modal::Form(f) = m {
                        self.refresh_model_options(f, false);
                    }
                }
                self.modals = modals;
            }
            JobMsg::AiCommitMessage { epoch, ai_gen, result } => {
                let Some(v) = &mut self.view else { return };
                if v.epoch != epoch || v.ai_gen != ai_gen {
                    return;
                }
                v.ai_pending = false;
                match result {
                    Ok(g) => {
                        v.message_backup = Some(v.message.text());
                        v.message.set_text(&g.message);
                        self.focus = Pane::Message;
                        match g.note {
                            Some(n) => self.toast_info(format!("Commit message generated. {n} (Ctrl+Z restores)")),
                            None => self.toast_info("Commit message generated (Ctrl+Z restores the previous text)"),
                        }
                    }
                    Err(e) => self.toast_err(format!("Couldn't generate a commit message: {e}")),
                }
            }
            JobMsg::AmendMessage { epoch, message } => {
                if let Some(v) = &mut self.view
                    && v.epoch == epoch
                    && v.amend
                    && v.message.is_blank()
                {
                    v.message.set_text(&message);
                }
            }
            JobMsg::OpOutput { op_id, line } => {
                let (text, progress) = match line {
                    OutLine::Line(l) => (l, false),
                    OutLine::Progress(l) => (l, true),
                };
                if !progress {
                    self.push_history(text.clone());
                }
                for m in self.modals.iter_mut() {
                    if let Modal::Log(lv) = m
                        && lv.op_id == Some(op_id)
                    {
                        lv.push(text.clone(), progress);
                    }
                }
            }
            JobMsg::AutoFetched { path, result } => self.auto_fetched(path, result),
            JobMsg::OpDone { op_id, success, output } => self.op_finished(op_id, success, output),
            JobMsg::DeleteInfo { path, warnings, worktree_of } => {
                let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let mut lines = vec![
                    "This permanently deletes the folder and everything in it:".to_string(),
                    format!("  {}", path.display()),
                    String::new(),
                ];
                if let Some(alias) =
                    self.entries.iter().find(|e| registry::same_path(&e.path, &path)).and_then(|e| e.alias.clone())
                {
                    lines.insert(2, format!("  (shown as \"{alias}\")"));
                }
                match warnings {
                    Ok(w) if w.is_empty() => lines.push("No uncommitted or unpushed work was found.".into()),
                    Ok(w) => {
                        lines.push("⚠ The following would be lost:".into());
                        lines.extend(w.into_iter().map(|l| format!("  • {l}")));
                    }
                    Err(e) => lines.push(format!("⚠ Could not inspect the repository: {e}")),
                }
                if worktree_of.is_some() {
                    lines.push("This is a linked worktree; it will be removed with `git worktree remove`.".into());
                }
                lines.push(String::new());
                lines.push(format!("Type the folder name ({name}) to confirm."));
                self.toast = None;
                self.dispatch(actions::Action::Confirm {
                    title: "Delete Repo From Disk".into(),
                    lines,
                    danger: true,
                    require: Some(name),
                    ok: "Delete".into(),
                    then: Box::new(actions::Action::DeleteRepo { path, worktree_of }),
                });
            }
            JobMsg::Deleted { path, result } => match result {
                Ok(()) => {
                    self.forget_cached(&path);
                    self.forget_submodule_decline(&path);
                    registry::remove(&mut self.config, &path);
                    self.entries.retain(|e| !registry::same_path(&e.path, &path));
                    self.save_config();
                    self.rebuild_tree();
                    self.toast_info(format!("Deleted {}", path.display()));
                }
                Err(e) => {
                    self.toast_err(format!("Delete failed: {e}"));
                    if let Some(i) = self.entry_index(&path) {
                        self.entries[i].missing = !path.exists();
                    }
                }
            },
            JobMsg::FolderPicked { form, field, path } => self.folder_picked(form, field, path),
            JobMsg::AzureRepos { org, result } => self.azure_loaded(org, result),
            JobMsg::ImportScan { root, repos } => {
                let already: Vec<bool> = repos.iter().map(|p| registry::contains(&self.config, p)).collect();
                for m in self.modals.iter_mut() {
                    if let Modal::Import(imp) = m
                        && imp.root == root
                    {
                        imp.loading = false;
                        imp.items = repos
                            .iter()
                            .zip(&already)
                            .map(|(p, a)| modal::ImportItem { path: p.clone(), checked: !a, already: *a })
                            .collect();
                    }
                }
            }
        }
    }

    fn apply_refs(&mut self, epoch: u64, result: Result<read::RefsData, String>) {
        let Some(v) = &mut self.view else { return };
        if v.epoch != epoch {
            return;
        }
        let old_head = v.head_oid();
        match result {
            Ok(r) => {
                v.refs = Some(r);
                v.refs_error = None;
            }
            Err(e) => v.refs_error = Some(e),
        }
        v.refs_fresh = true;
        v.rebuild_ref_rows();
        v.rebuild_labels();

        let sig = v.compute_refs_signature();
        // History started at open already reflects these refs: just remember them.
        let reload_log = if std::mem::take(&mut v.log_started_for_open) {
            false
        } else {
            sig != v.refs_signature || (v.commits.is_empty() && !v.log_loading)
        };
        v.refs_signature = sig;

        // Before the reload, which otherwise keeps the current commit selected.
        if v.head_oid() != old_head {
            self.follow_tip();
        }
        if reload_log {
            self.load_log(true);
        } else if let Some(v) = &self.view
            && v.pending_select.is_some()
            && !v.log_loading
        {
            // The history already read does not reach the new HEAD: page on, or read it again.
            let reset = !v.log_more;
            self.load_log(reset);
        }
        self.update_open_summary();
        self.maybe_save_snapshot();
        self.refresh_job_done();
        self.maybe_prompt_submodules();
    }

    /// Offer, once per open, to initialize the open repo's uninitialized submodules. Waits for
    /// refs read from disk (not the cache), and until the dialog would not interrupt another
    /// dialog or typing in the commit message.
    fn maybe_prompt_submodules(&mut self) {
        const SHOWN: usize = 8;
        if !self.modals.is_empty() || self.focus == Pane::Message {
            return;
        }
        let Some(v) = &mut self.view else { return };
        if !v.submodule_prompt_pending || !v.refs_fresh || v.refs_error.is_some() {
            return;
        }
        let Some(refs) = &v.refs else { return };
        v.submodule_prompt_pending = false;
        let (path, subs) = (v.path.clone(), &refs.needs_init);
        if subs.is_empty() || self.config.ui.submodule_prompt_declined.iter().any(|p| registry::same_path(p, &path)) {
            return;
        }
        let mut lines = vec!["These submodules are not initialized:".to_string()];
        lines.extend(subs.iter().take(SHOWN).map(|s| format!("  {s}")));
        if subs.len() > SHOWN {
            lines.push(format!("  … and {} more", subs.len() - SHOWN));
        }
        lines.push("Initialize them now, with any nested inside them?".into());
        lines.push(String::new());
        lines.push("If not, you won't be asked again for this repo.".into());
        lines.push("Right-click it in Repos to do this later.".into());
        let action = actions::Action::run(crate::git::ops::submodule_init(&path, subs), &path);
        self.modals.push(Modal::Confirm(modal::Confirm {
            title: "Initialize Submodules".into(),
            lines,
            danger: false,
            require: None,
            input: Default::default(),
            action,
            ok_label: "Initialize".into(),
            cancel_label: "Not Now".into(),
            on_cancel: Some(actions::Action::DeclineSubmoduleInit(path)),
        }));
    }

    pub fn decline_submodule_init(&mut self, path: PathBuf) {
        self.forget_submodule_decline(&path);
        self.config.ui.submodule_prompt_declined.push(path);
        self.save_config();
    }

    /// Ask about submodules again if a repo at `path` is opened. The caller saves the config.
    fn forget_submodule_decline(&mut self, path: &Path) {
        self.config.ui.submodule_prompt_declined.retain(|p| !registry::same_path(p, path));
    }

    fn apply_status(&mut self, epoch: u64, seq: u64, result: Result<read::StatusData, String>) {
        let Some(v) = &mut self.view else { return };
        if v.epoch != epoch {
            return;
        }
        let had_wip = v.has_wip_row();
        let at_tip = v.at_tip();
        match result {
            Ok(s) => {
                v.status_base = s;
                v.status_loaded = true;
                v.status_error = None;
            }
            Err(e) => v.status_error = Some(e),
        }
        v.stale_status = false;
        v.status_fresh = true;
        v.pending_index.retain(|p| p.settle_seq.is_none_or(|s| s > seq));
        v.recompute_status_only();
        // When the WIP row appears or disappears, a selection at the tip moves to the new tip;
        // any other commit stays selected.
        let has_wip = v.has_wip_row();
        let wip_changed = had_wip != has_wip;
        if wip_changed && !at_tip && !v.commits.is_empty() {
            v.graph.sel = if has_wip { v.graph.sel + 1 } else { v.graph.sel.saturating_sub(1) };
        }
        if matches!(v.detail, DetailMode::Wip) {
            v.rebuild_detail_rows();
        }
        if wip_changed && at_tip {
            self.follow_tip();
        }
        let Some(v) = &mut self.view else { return };

        // Reload or close an open working-tree diff.
        let mut reload_diff = false;
        if let Some(d) = &v.diff {
            let list = match d.source {
                DiffSource::Unstaged => Some(&v.status.unstaged),
                DiffSource::Staged => Some(&v.status.staged),
                DiffSource::Commit(_) => None,
            };
            if let Some(list) = list {
                let still_there = list.iter().any(|f| f.path == d.file)
                    || (d.source == DiffSource::Unstaged && v.status.conflicted.iter().any(|f| f.path == d.file));
                if still_there {
                    reload_diff = true;
                } else {
                    v.diff = None;
                    if self.focus == Pane::Diff {
                        self.focus = Pane::Detail;
                    }
                }
            }
        }
        if reload_diff {
            self.load_diff();
        }
        self.update_open_summary();
        self.maybe_save_snapshot();
        self.refresh_job_done();
    }

    fn apply_log(
        &mut self,
        epoch: u64,
        log_gen: u64,
        skip: usize,
        result: Result<(Vec<read::CommitRow>, bool), String>,
    ) {
        let Some(v) = &mut self.view else { return };
        if v.epoch != epoch || v.log_gen != log_gen {
            return;
        }
        v.log_loading = false;
        let (rows, more) = match result {
            Ok(x) => x,
            Err(e) => {
                v.log_error = Some(e);
                v.log_more = false;
                v.log_fresh = true;
                return;
            }
        };
        v.log_error = None;
        if skip == 0 {
            v.commits.clear();
            v.graph_rows.clear();
            v.builder = crate::git::graph::GraphBuilder::new();
            v.max_lanes = 1;
        } else if skip != v.commits.len() {
            return;
        }
        for c in rows {
            let row = v.builder.push(c.oid, &c.parents);
            v.max_lanes = v.max_lanes.max(row.cells.len() / 2);
            v.graph_rows.push(row);
            v.commits.push(c);
        }
        v.log_more = more;
        v.log_fresh = true;
        if let Some(oid) = v.pending_select {
            if v.select_loaded(oid) {
                v.pending_select = None;
                self.on_graph_select();
                return;
            } else if more {
                // Keep paging until we find it.
                self.load_log(false);
                return;
            } else {
                v.pending_select = None;
            }
        }
        let len = v.graph_len();
        v.graph.clamp(len);
        if skip == 0 {
            self.on_graph_select();
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Decide whether a filesystem event should trigger a refresh.
fn is_relevant_change(repo: Option<&git2::Repository>, root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return true };
    let rel_s = rel.to_string_lossy().replace('\\', "/");
    if let Some(inside) = rel_s.strip_prefix(".git/") {
        // Object writes and reflogs follow ref/index changes we already see.
        return !(inside.starts_with("objects/") || inside.starts_with("logs/") || inside.ends_with(".lock"));
    }
    if rel_s == ".git" {
        return true;
    }
    match repo {
        Some(r) => !r.is_path_ignored(rel).unwrap_or(false),
        None => true,
    }
}

/// Start a program the user asked to open (an editor, file manager, terminal) without letting
/// it share this app's console. An inherited console lets the program (VS Code's launcher, for
/// one) print over the screen and change the console's input modes, which turns mouse
/// capture off so a right-click pastes the clipboard as keystrokes.
fn launch(cmd: &mut std::process::Command) -> std::io::Result<()> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a hidden console of its own. `start` still gives a console program
        // it launches (the "Open Terminal Here" fallback) a new visible window.
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn().map(|_| ())
}
