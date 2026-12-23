//! Background fetches of every registered repo, so incoming commits show up without a manual
//! fetch. Quiet by design: failures go to the command log and the repo's tooltip.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::App;
use crate::event::JobMsg;
use crate::git::{cli, ops, read};
use crate::workspace::registry;

/// A fetch still running after this long is stopped, so a hung connection can't hold up the
/// other repos.
const FETCH_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct AutoFetch {
    /// When the next sweep is due; `None` until [`App::start_auto_fetch`].
    pub next_sweep: Option<Instant>,
    /// Repos the current sweep has yet to fetch, in order.
    pub queue: VecDeque<PathBuf>,
    pub running: Vec<PathBuf>,
    /// Why each repo's last auto-fetch failed, by [`registry::path_key`].
    errors: HashMap<String, String>,
}

impl AutoFetch {
    pub fn is_running(&self, repo: &Path) -> bool {
        self.running.iter().any(|p| registry::same_path(p, repo))
    }

    pub fn error_for(&self, repo: &Path) -> Option<&str> {
        self.errors.get(&registry::path_key(repo)).map(String::as_str)
    }

    pub fn clear_error(&mut self, repo: &Path) {
        self.errors.remove(&registry::path_key(repo));
    }

    /// Drop a repo that is going away.
    pub fn forget(&mut self, repo: &Path) {
        self.queue.retain(|p| !registry::same_path(p, repo));
        self.clear_error(repo);
    }
}

impl App {
    /// Make a sweep due now, and turn auto-fetching on for this session.
    pub fn start_auto_fetch(&mut self) {
        self.auto_fetch.next_sweep = Some(Instant::now());
    }

    /// Start a sweep when one is due, and fetches while there are free slots.
    pub fn auto_fetch_tick(&mut self) {
        let Some(due) = self.auto_fetch.next_sweep else { return };
        let Some(interval) = self.config.auto_fetch.interval() else {
            self.auto_fetch.queue.clear();
            return;
        };
        let now = Instant::now();
        if now >= due && self.auto_fetch.queue.is_empty() && self.auto_fetch.running.is_empty() {
            self.auto_fetch.next_sweep = Some(now + interval);
            self.auto_fetch.queue = self.auto_fetch_targets();
        }
        while self.auto_fetch.running.len() < self.config.auto_fetch.parallel.max(1) {
            // Pass over a repo the user is fetching, pulling or pushing right now.
            let Some(i) = self.auto_fetch.queue.iter().position(|p| self.syncing(p).is_none()) else { break };
            let Some(path) = self.auto_fetch.queue.remove(i) else { break };
            self.auto_fetch.running.push(path.clone());
            self.spawn(move || {
                let result = match cli::run_unattended(&ops::auto_fetch_cmd(&path), FETCH_TIMEOUT) {
                    Ok(out) if out.success => Ok(()),
                    Ok(out) => Err(out.combined()),
                    Err(e) => Err(format!("{e:#}")),
                };
                JobMsg::AutoFetched { path, result }
            });
        }
    }

    /// The repos of one sweep: the open one first, then the other registered ones.
    fn auto_fetch_targets(&self) -> VecDeque<PathBuf> {
        let open = self.repo_path();
        // A linked worktree shares its refs with its main clone, so one fetch covers both.
        let open_main = open.as_deref().and_then(read::main_worktree_of);
        let covered = |p: &Path| [&open, &open_main].into_iter().flatten().any(|o| registry::same_path(o, p));
        let others = self.entries.iter().filter(|e| !e.missing && !covered(&e.path)).map(|e| e.path.clone());
        open.iter().cloned().chain(others).collect()
    }

    /// Fetch a repo that was just opened before the rest of the sweep. A registered one that is
    /// not waiting was already fetched within the interval.
    pub(super) fn prioritize_auto_fetch(&mut self, repo: &Path) {
        if self.auto_fetch.next_sweep.is_none() || self.config.auto_fetch.interval().is_none() {
            return;
        }
        let waiting = self.auto_fetch.queue.iter().position(|p| registry::same_path(p, repo));
        if let Some(i) = waiting {
            self.auto_fetch.queue.remove(i);
        }
        if waiting.is_some() || (self.entry_index(repo).is_none() && !self.auto_fetch.is_running(repo)) {
            self.auto_fetch.queue.push_front(repo.to_path_buf());
        }
    }

    pub(super) fn auto_fetched(&mut self, path: PathBuf, result: Result<(), String>) {
        self.auto_fetch.running.retain(|p| !registry::same_path(p, &path));
        let is_open = self.view.as_ref().is_some_and(|v| registry::same_path(&v.path, &path));
        let registered = self.entry_index(&path).is_some();
        match result {
            Ok(()) => self.auto_fetch.clear_error(&path),
            Err(output) if is_open || registered => {
                let reason = failure_reason(&output);
                // Logged once, not on every sweep.
                if self.auto_fetch.error_for(&path) != Some(reason.as_str()) {
                    self.push_history(format!("! Auto-fetch failed ({}): {reason}", path.display()));
                    self.auto_fetch.errors.insert(registry::path_key(&path), reason);
                }
            }
            Err(_) => {}
        }
        // Even after a failure: with several remotes, some may have been fetched.
        if is_open {
            self.refresh(false);
        } else if registered {
            self.refresh_summary(path.clone());
        }
        self.release_queued_syncs(&path);
    }
}

/// The line of git's output that says what went wrong.
fn failure_reason(output: &str) -> String {
    let lines = || output.lines().map(str::trim).filter(|l| !l.is_empty());
    lines()
        .find(|l| l.starts_with("fatal:") || l.starts_with("error:"))
        .or_else(|| lines().next_back())
        .unwrap_or("git fetch failed")
        .to_string()
}
