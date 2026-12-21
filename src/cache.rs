//! On-disk cache of what each repo looked like the last time it was read, so startup and repo
//! switches can show something right away while the fresh reads run in the background.
//!
//! Two kinds of file live in the cache directory (`GIT_TUI_CACHE`, else the platform cache dir):
//! - `index.json`: each registered repo's remote and tree badge, read once at startup.
//! - `repos/<hash>.json`: one [`RepoSnapshot`] per opened repo (refs, working-tree status, and
//!   the first page of history), read when the repo is opened.
//!
//! Everything here is best effort: a missing, corrupt, or outdated file is simply a miss.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use git2::Oid;
use serde::{Deserialize, Serialize};

use crate::git::read::{CommitRow, RefsData, RepoSummary, StatusData};
use crate::workspace::registry::path_key;
use crate::workspace::url::RemoteKey;

/// Bump when a cached type changes shape; older files are then ignored and replaced.
pub const VERSION: u32 = 1;
/// Snapshots not written for this long are deleted at startup.
pub const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub fn default_dir() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("GIT_TUI_CACHE") {
        return Some(PathBuf::from(p));
    }
    directories::BaseDirs::new().map(|d| d.cache_dir().join("git-tui"))
}

// ---------------------------------------------------------------------------------------------
// Index (repo tree)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexEntry {
    pub remote: Option<RemoteKey>,
    pub summary: Option<RepoSummary>,
}

/// Cached tree info by [`path_key`].
pub type Index = HashMap<String, IndexEntry>;

#[derive(Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    repos: BTreeMap<String, IndexEntry>,
}

pub fn load_index(dir: &Path) -> Index {
    let path = dir.join("index.json");
    match read_json::<IndexFile>(&path) {
        Some(f) if f.version == VERSION => f.repos.into_iter().collect(),
        Some(_) => {
            let _ = std::fs::remove_file(&path);
            Index::new()
        }
        None => Index::new(),
    }
}

pub fn save_index(dir: &Path, index: &Index) -> Result<()> {
    let file = IndexFile { version: VERSION, repos: index.iter().map(|(k, v)| (k.clone(), v.clone())).collect() };
    write_atomic(&dir.join("index.json"), &serde_json::to_vec(&file)?)
}

// ---------------------------------------------------------------------------------------------
// Repo snapshots (main panes)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoSnapshot {
    pub version: u32,
    /// The repo this describes; checked on load so a hash collision is only a miss.
    pub path: PathBuf,
    pub refs: RefsData,
    pub status: StatusData,
    /// The newest commits, in the order `git log` gave them.
    pub commits: Vec<CommitRow>,
    /// The commit that was selected in the history.
    #[serde(with = "crate::git::oid_serde::opt")]
    pub selected: Option<Oid>,
}

pub fn snapshot_path(dir: &Path, repo: &Path) -> PathBuf {
    dir.join("repos").join(format!("{:016x}.json", fnv1a(path_key(repo).as_bytes())))
}

pub fn load_snapshot(dir: &Path, repo: &Path) -> Option<RepoSnapshot> {
    let file = snapshot_path(dir, repo);
    if !file.exists() {
        return None;
    }
    match read_json::<RepoSnapshot>(&file) {
        Some(s) if s.version == VERSION && path_key(&s.path) == path_key(repo) => Some(s),
        // Another repo with the same hash: leave its file alone.
        Some(s) if s.version == VERSION => None,
        _ => {
            let _ = std::fs::remove_file(&file);
            None
        }
    }
}

pub fn save_snapshot(dir: &Path, snap: &RepoSnapshot) -> Result<()> {
    write_atomic(&snapshot_path(dir, &snap.path), &serde_json::to_vec(snap)?)
}

/// Forget a repo's snapshot (it was removed or deleted).
pub fn remove(dir: &Path, repo: &Path) {
    let file = snapshot_path(dir, repo);
    if read_json::<RepoSnapshot>(&file).is_none_or(|s| path_key(&s.path) == path_key(repo)) {
        let _ = std::fs::remove_file(file);
    }
}

/// Delete snapshots that have not been written for `max_age`, and leftover temp files.
pub fn prune(dir: &Path, max_age: Duration) {
    let Ok(rd) = std::fs::read_dir(dir.join("repos")) else { return };
    let now = SystemTime::now();
    for e in rd.flatten() {
        let Some(age) = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()) else {
            continue;
        };
        // A temp file this old was left by a write that never finished.
        let tmp = e.path().extension().is_some_and(|x| x == "tmp");
        if age > max_age || (tmp && age > STALE_TMP) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

const STALE_TMP: Duration = Duration::from_secs(3600);

// ---------------------------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------------------------

pub enum Write {
    Snapshot(Box<RepoSnapshot>),
    Index(Index),
    /// Forget the snapshot of this repo.
    Remove(PathBuf),
}

/// Applies cache writes on one background thread, in the order they were sent, so a removal
/// is never overtaken by an earlier save of the same repo. Dropping it waits for the queue to
/// drain, so nothing is lost at exit.
pub struct Writer {
    tx: Option<Sender<Write>>,
    handle: Option<JoinHandle<()>>,
}

impl Writer {
    /// Start the writer; it first prunes old snapshots.
    pub fn start(dir: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<Write>();
        let handle = thread::spawn(move || {
            prune(&dir, MAX_AGE);
            for w in rx {
                // Best effort: a failed write only costs a slower next start.
                let _ = match w {
                    Write::Snapshot(s) => save_snapshot(&dir, &s),
                    Write::Index(i) => save_index(&dir, &i),
                    Write::Remove(p) => {
                        remove(&dir, &p);
                        Ok(())
                    }
                };
            }
        });
        Self { tx: Some(tx), handle: Some(handle) }
    }

    pub fn send(&self, w: Write) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(w);
        }
    }

    /// Wait for every queued write to finish.
    pub fn finish(&mut self) {
        self.tx = None;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.finish();
    }
}

// ---------------------------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------------------------

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Write through a uniquely named temp file and rename it into place, so readers never see a
/// partial file and two writers of the same file never share a temp file.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{n}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// 64-bit FNV-1a: stable across Rust versions, unlike `DefaultHasher`.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::read::{FileEntry, HeadInfo, LocalBranch, RepoOpState, StashInfo};

    fn oid(c: char) -> Oid {
        Oid::from_str(&c.to_string().repeat(40)).unwrap()
    }

    fn snapshot(path: &Path) -> RepoSnapshot {
        let refs = RefsData {
            head: HeadInfo::Detached(oid('a')),
            head_oid: Some(oid('a')),
            state: RepoOpState::Rebase,
            locals: vec![LocalBranch {
                name: "main".into(),
                oid: Some(oid('b')),
                upstream: Some("origin/main".into()),
                upstream_gone: false,
                ahead: 2,
                behind: 1,
                is_head: false,
            }],
            remotes: Vec::new(),
            tags: Vec::new(),
            stashes: vec![StashInfo { index: 0, message: "wip".into(), oid: oid('c') }],
            worktrees: Vec::new(),
            submodules: Vec::new(),
        };
        let status = StatusData {
            unstaged: vec![FileEntry { path: "a.txt".into(), old_path: None, kind: 'M' }],
            staged: vec![FileEntry { path: "new.txt".into(), old_path: Some("old.txt".into()), kind: 'R' }],
            conflicted: Vec::new(),
        };
        let commits = vec![
            CommitRow {
                oid: oid('a'),
                parents: [oid('b'), oid('c')].into_iter().collect(),
                author: "Ann".into(),
                time: 1_700_000_000,
                summary: "merge".into(),
            },
            CommitRow {
                oid: oid('b'),
                parents: Default::default(),
                author: "Bo".into(),
                time: 1,
                summary: "root".into(),
            },
        ];
        RepoSnapshot { version: VERSION, path: path.to_path_buf(), refs, status, commits, selected: Some(oid('b')) }
    }

    #[test]
    fn snapshot_and_index_round_trip() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("Repo");
        save_snapshot(t.path(), &snapshot(&repo)).unwrap();

        let s = load_snapshot(t.path(), &repo).expect("cached");
        assert_eq!(s.refs.head, HeadInfo::Detached(oid('a')));
        assert_eq!(s.refs.state, RepoOpState::Rebase);
        assert_eq!(s.refs.locals[0].oid, Some(oid('b')));
        assert_eq!((s.refs.locals[0].ahead, s.refs.locals[0].behind), (2, 1));
        assert_eq!(s.refs.stashes[0].oid, oid('c'));
        assert_eq!(s.status.staged[0].old_path.as_deref(), Some("old.txt"));
        assert_eq!(s.commits[0].parents.as_slice(), [oid('b'), oid('c')]);
        assert!(s.commits[1].parents.is_empty());
        assert_eq!(s.selected, Some(oid('b')));
        // Paths are compared the way the registry compares them.
        if cfg!(windows) {
            assert!(load_snapshot(t.path(), &t.path().join("repo")).is_some());
        }

        let summary = RepoSummary::from_parts(&s.refs, &s.status);
        assert!(summary.dirty);
        let remote = crate::workspace::url::normalize("https://github.com/o/r.git");
        let index: Index =
            [("k".to_string(), IndexEntry { remote: remote.clone(), summary: Some(summary) })].into_iter().collect();
        save_index(t.path(), &index).unwrap();
        let back = load_index(t.path());
        assert_eq!(back["k"].remote, remote);
        assert_eq!(back["k"].summary.as_ref().unwrap().head, HeadInfo::Detached(oid('a')));
    }

    #[test]
    fn bad_files_are_misses() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        let file = snapshot_path(t.path(), &repo);

        // Corrupt: a miss, and the file is cleared.
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"{not json").unwrap();
        assert!(load_snapshot(t.path(), &repo).is_none());
        assert!(!file.exists());

        // Another version: same.
        let mut s = snapshot(&repo);
        s.version = VERSION + 1;
        save_snapshot(t.path(), &s).unwrap();
        assert!(load_snapshot(t.path(), &repo).is_none());
        assert!(!file.exists());

        // Another repo's snapshot under this hash: a miss, but it is left alone, including by
        // `remove`.
        let mut s = snapshot(&t.path().join("other"));
        s.path = t.path().join("other");
        write_atomic(&file, &serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(load_snapshot(t.path(), &repo).is_none());
        remove(t.path(), &repo);
        assert!(file.exists());

        // An index from another version is ignored.
        std::fs::write(t.path().join("index.json"), br#"{"version":999,"repos":{}}"#).unwrap();
        assert!(load_index(t.path()).is_empty());
    }

    #[test]
    fn remove_and_prune() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        save_snapshot(t.path(), &snapshot(&a)).unwrap();
        save_snapshot(t.path(), &snapshot(&b)).unwrap();
        remove(t.path(), &a);
        assert!(load_snapshot(t.path(), &a).is_none());
        assert!(load_snapshot(t.path(), &b).is_some());

        // Old snapshots and abandoned temp files go; recent ones stay.
        let old = SystemTime::now() - MAX_AGE - Duration::from_secs(60);
        let set_mtime = |p: &Path, t: SystemTime| {
            std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
        };
        let tmp = t.path().join("repos").join("x.1.0.tmp");
        std::fs::write(&tmp, b"").unwrap();
        set_mtime(&tmp, SystemTime::now() - STALE_TMP - Duration::from_secs(60));
        prune(t.path(), MAX_AGE);
        assert!(load_snapshot(t.path(), &b).is_some());
        assert!(!tmp.exists());
        set_mtime(&snapshot_path(t.path(), &b), old);
        prune(t.path(), MAX_AGE);
        assert!(load_snapshot(t.path(), &b).is_none());
    }

    #[test]
    fn writer_applies_writes_in_order() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        let mut w = Writer::start(t.path().to_path_buf());
        w.send(Write::Snapshot(Box::new(snapshot(&repo))));
        w.send(Write::Remove(repo.clone()));
        w.finish();
        assert!(load_snapshot(t.path(), &repo).is_none());
    }
}
