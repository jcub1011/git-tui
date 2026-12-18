//! Application state and the reactions to background job results.

pub mod actions;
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drag {
    Split(Split),
    Column(crate::ui::hit::Column),
    DiffSelect,
    /// Drag-selecting a range of files in the staging lists.
    DetailSelect,
}

/// Rectangles from the last draw, used for splitter math.
#[derive(Debug, Default, Clone, Copy)]
pub struct Areas {
    pub main: Rect,
    pub columns: Rect,
    pub repos: Rect,
    pub refs: Rect,
    pub graph: Rect,
    pub detail: Rect,
    pub diff: Rect,
    /// History columns from the last draw: (start x, end x exclusive), indexed by `Column`.
    pub history_cols: [Option<(u16, u16)>; 5],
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
    pub last_click: Option<(Instant, Hit)>,

    pub running: HashMap<u64, RunningOp>,
    next_op: u64,
    pub history: VecDeque<String>,
    pub toast: Option<(String, bool, Instant)>,
    pub last_summary_sweep: Instant,
    pub spinner: usize,
    pub quit: bool,
    /// The native folder picker is open (it runs on its own thread).
    pub picker_open: bool,
    /// What the mouse is resting on, for tooltips.
    pub hover: Option<tooltip::Hover>,
    /// Azure DevOps repository lists fetched this session, by lowercase organization.
    pub azure_cache: HashMap<String, crate::azure::RepoList>,
}

impl App {
    pub fn new(config_path: PathBuf, tx: Sender<AppEvent>) -> Self {
        let (config, load_err) = match Config::load(&config_path) {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(format!("{e:#}"))),
        };
        let entries = config.repos.iter().map(RepoEntry::from_config).collect();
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
            last_click: None,
            running: HashMap::new(),
            next_op: 0,
            history: VecDeque::new(),
            toast: None,
            last_summary_sweep: Instant::now(),
            spinner: 0,
            quit: false,
            picker_open: false,
            hover: None,
            azure_cache: HashMap::new(),
        };
        app.rebuild_tree();
        if let Some(e) = load_err {
            app.toast_err(e);
        }
        app.refresh_all_summaries();
        // Reopen the last repo if it is still registered.
        if let Some(last) = app.config.ui.last_repo.clone()
            && (app.entries.iter().any(|e| registry::same_path(&e.path, &last) && !e.missing) || last.exists())
        {
            app.open_repo(last);
            if let Some(i) = app.tree_index_of(app.view.as_ref().map(|v| v.path.clone()).as_deref()) {
                app.tree_list.sel = i;
            }
        }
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

    /// The fetch/pull/push running against `repo`, if any (the earliest started wins).
    pub fn syncing(&self, repo: &Path) -> Option<SyncKind> {
        self.running
            .iter()
            .filter(|(_, r)| r.sync.is_some() && registry::same_path(&r.repo, repo))
            .min_by_key(|(id, _)| **id)
            .and_then(|(_, r)| r.sync)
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
            let result = read::summarize(&path).map_err(|e| format!("{e:#}"));
            JobMsg::Summary { path, result }
        });
    }

    pub fn refresh_all_summaries(&mut self) {
        self.last_summary_sweep = Instant::now();
        let paths: Vec<PathBuf> = self.entries.iter().filter(|e| !e.missing).map(|e| e.path.clone()).collect();
        let tx = self.tx.clone();
        // One sequential worker keeps the machine quiet even with many clones.
        thread::spawn(move || {
            for path in paths {
                let result = read::summarize(&path).map_err(|e| format!("{e:#}"));
                if tx.send(AppEvent::Job(JobMsg::Summary { path, result })).is_err() {
                    break;
                }
            }
        });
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
        // Release every handle on the folder first; Windows refuses to delete open files.
        if self.view.as_ref().is_some_and(|v| v.path.starts_with(&path) || registry::same_path(&v.path, &path)) {
            self.close_repo();
        }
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
                std::process::Command::new("wt")
                    .args(["-d", &path.to_string_lossy()])
                    .spawn()
                    .or_else(|_| {
                        std::process::Command::new("cmd")
                            .args(["/C", "start", "", "/D", &path.to_string_lossy(), "cmd"])
                            .spawn()
                    })
                    .map(|_| ())
            } else {
                std::process::Command::new("explorer").arg(path).spawn().map(|_| ())
            }
        } else if cfg!(target_os = "macos") {
            let mut c = std::process::Command::new("open");
            if terminal {
                c.args(["-a", "Terminal"]);
            }
            c.arg(path).spawn().map(|_| ())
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
            c.spawn().map(|_| ())
        };
        if let Err(e) = res {
            self.toast_err(format!("Could not open: {e}"));
        }
    }

    fn open_file(&mut self, path: &Path) {
        let res = if cfg!(windows) {
            std::process::Command::new("cmd").args(["/C", "start", ""]).arg(path).spawn().map(|_| ())
        } else if cfg!(target_os = "macos") {
            std::process::Command::new("open").arg(path).spawn().map(|_| ())
        } else {
            std::process::Command::new("xdg-open").arg(path).spawn().map(|_| ())
        };
        if let Err(e) = res {
            self.toast_err(format!("Could not open file: {e}"));
        }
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
        self.next_gen += 1;
        let collapsed = self.config.ui.collapsed_ref_sections.iter().cloned().collect();
        let mut view = RepoView::new(path.clone(), self.next_gen, collapsed);
        view.priority = self.config.ui.priority_branches.clone();
        self.view = Some(view);
        self.config.ui.last_repo = Some(path.clone());
        self.save_config();
        self.start_watcher(&path);
        self.refresh(true);
        if self.focus == Pane::Diff || self.focus == Pane::Message {
            self.focus = Pane::Graph;
        }
    }

    pub fn close_repo(&mut self) {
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
        if v.refresh_in_flight {
            v.refresh_pending = true;
            return;
        }
        v.refresh_in_flight = true;
        let (path, epoch) = (v.path.clone(), v.epoch);
        self.spawn(move || {
            let refs = read::refs(&path).map_err(|e| format!("{e:#}"));
            let status = read::status(&path).map_err(|e| format!("{e:#}"));
            JobMsg::Refreshed { epoch, refs, status }
        });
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

    /// React to a graph selection change.
    pub fn on_graph_select(&mut self) {
        self.maybe_load_more();
        let Some(v) = &mut self.view else { return };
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

    fn start_op(&mut self, op: Op, repo: PathBuf, after: After, show_log: bool) {
        self.next_op += 1;
        let id = self.next_op;
        if op.kind == OpKind::Streaming && show_log {
            self.modals.push(Modal::Log(LogView::new(op.label.clone(), Some(id))));
        }
        self.push_history(format!("── {} ({})", op.label, repo.display()));
        self.running.insert(id, RunningOp { label: op.label.clone(), repo, after, sync: op.sync });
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

        if success {
            match &op.after {
                After::Nothing => {}
                After::ClearMessage => {
                    if let Some(v) = &mut self.view
                        && registry::same_path(&v.path, &op.repo)
                    {
                        v.message.clear();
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
        if let Some(a) = active
            && (registry::same_path(&a, &op.repo) || a.starts_with(&op.repo) || op.repo.starts_with(&a))
        {
            self.refresh(false);
        }
        if self.entry_index(&op.repo).is_some() {
            self.refresh_summary(op.repo.clone());
        }
    }

    // ---------------------------------------------------------------------------------------
    // Events
    // ---------------------------------------------------------------------------------------

    pub fn handle_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Input(e) => self.handle_input(e),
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
    }

    fn handle_job(&mut self, job: JobMsg) {
        match job {
            JobMsg::Summary { path, result } => {
                if let Some(i) = self.entry_index(&path) {
                    let e = &mut self.entries[i];
                    let had_wt = e.summary.as_ref().map(|s| s.worktrees.len()).unwrap_or(0);
                    match result {
                        Ok(s) => {
                            let now_wt = s.worktrees.len();
                            e.summary = Some(s);
                            e.error = None;
                            e.missing = false;
                            if had_wt != now_wt {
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
            JobMsg::Refreshed { epoch, refs, status } => self.apply_refresh(epoch, refs, status),
            JobMsg::Log { epoch, log_gen, skip, result } => self.apply_log(epoch, log_gen, skip, result),
            JobMsg::Commit { epoch, oid, result } => {
                let Some(v) = &mut self.view else { return };
                if v.epoch != epoch || !matches!(v.detail, DetailMode::Loading(o) if o == oid) {
                    return;
                }
                match result {
                    Ok(c) => {
                        v.detail = DetailMode::Commit(Box::new(c));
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

    fn apply_refresh(
        &mut self,
        epoch: u64,
        refs: Result<read::RefsData, String>,
        status: Result<read::StatusData, String>,
    ) {
        let Some(v) = &mut self.view else { return };
        if v.epoch != epoch {
            return;
        }
        v.refresh_in_flight = false;
        let had_wip = v.has_wip_row();

        match refs {
            Ok(r) => {
                v.refs = Some(r);
                v.refs_error = None;
            }
            Err(e) => v.refs_error = Some(e),
        }
        v.rebuild_ref_rows();
        v.rebuild_labels();

        match status {
            Ok(s) => {
                v.status = s;
                v.status_loaded = true;
            }
            Err(e) => v.refs_error = Some(e),
        }
        // Keep the same commit selected when the WIP row appears or disappears.
        let has_wip = v.has_wip_row();
        if had_wip != has_wip && !v.commits.is_empty() {
            if has_wip {
                if !(v.graph.sel == 0 && matches!(v.detail, DetailMode::Wip)) {
                    v.graph.sel += 1;
                }
            } else {
                v.graph.sel = v.graph.sel.saturating_sub(1);
            }
        }
        if matches!(v.detail, DetailMode::Wip) {
            v.rebuild_detail_rows();
        }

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

        let sig = v.compute_refs_signature();
        let reload_log = sig != v.refs_signature || v.commits.is_empty();
        v.refs_signature = sig;
        let pending = std::mem::take(&mut v.refresh_pending);
        let path = v.path.clone();

        if reload_diff {
            self.load_diff();
        }
        if reload_log {
            self.load_log(true);
        }
        if pending {
            self.refresh(false);
        }
        // Keep the tree badge in sync with what we just saw.
        if self.entry_index(&path).is_some() {
            self.refresh_summary(path);
        }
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
        let wip = usize::from(v.has_wip_row());
        if let Some(oid) = v.pending_select {
            if let Some(i) = v.commits.iter().position(|c| c.oid == oid) {
                v.pending_select = None;
                v.graph.sel = i + wip;
                let h = v.graph.height.max(1);
                if v.graph.sel < v.graph.offset || v.graph.sel >= v.graph.offset + h {
                    v.graph.offset = v.graph.sel.saturating_sub(h / 2);
                }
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
