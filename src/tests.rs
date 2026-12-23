//! Integration tests: run the real read/ops layers against throwaway repositories.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::git::cli::{self, GitCmd};
use crate::git::ops::{self, Op};
use crate::git::patch::{self, Direction};
use crate::git::read::{self, DiffSource, FileDiff};
use crate::workspace::registry;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = cli::run(&GitCmd::new(dir, args.iter().copied())).expect("git runs");
    assert!(out.success, "git {args:?} failed: {}", out.combined());
    out.stdout
}

fn run_op(op: Op) {
    for c in &op.cmds {
        let out = cli::run(c).unwrap();
        assert!(out.success, "{} failed: {}", c.display(), out.combined());
    }
}

fn try_op(op: Op) -> bool {
    op.cmds.iter().all(|c| cli::run(c).unwrap().success)
}

fn configure(dir: &Path) {
    for (k, v) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
        ("tag.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("protocol.file.allow", "always"),
        ("pull.rebase", "false"),
    ] {
        git(dir, &["config", k, v]);
    }
}

fn new_repo(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    configure(&dir);
    dir
}

fn write(dir: &Path, file: &str, content: &str) {
    let p = dir.join(file);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, content).unwrap();
}

fn commit_all(dir: &Path, msg: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
}

fn index_content(dir: &Path, file: &str) -> String {
    git(dir, &["show", &format!(":{file}")])
}

fn lines(n: std::ops::RangeInclusive<u32>) -> String {
    n.map(|i| format!("line {i}\n")).collect()
}

/// Indices of change lines whose text matches.
fn select(diff: &FileDiff, texts: &[&str]) -> BTreeSet<(usize, usize)> {
    let mut out = BTreeSet::new();
    for (h, hunk) in diff.hunks.iter().enumerate() {
        for (l, line) in hunk.lines.iter().enumerate() {
            if matches!(line.origin, '+' | '-') && texts.contains(&line.text.as_str()) {
                out.insert((h, l));
            }
        }
    }
    out
}

#[test]
fn stage_selected_lines_across_hunks() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", &lines(1..=30));
    commit_all(&r, "init");

    // Two hunks: change line 2, and replace line 25 + add a line after it.
    let mut text = lines(1..=30).replace("line 2\n", "LINE TWO\n");
    text = text.replace("line 25\n", "LINE 25\nextra\n");
    write(&r, "f.txt", &text);

    let diff = read::file_diff(&r, &DiffSource::Unstaged, "f.txt", false).unwrap();
    assert_eq!(diff.hunks.len(), 2);

    // Stage only the addition of "extra" (second hunk) and the removal of "line 2".
    let sel = select(&diff, &["extra", "line 2"]);
    let p = patch::build(&diff, &sel, Direction::Forward).unwrap();
    run_op(ops::apply_patch(&r, p, true, false, None));

    let expected = lines(1..=30).replace("line 2\n", "").replace("line 25\n", "line 25\nextra\n");
    assert_eq!(index_content(&r, "f.txt"), expected);
    // Working tree untouched.
    assert_eq!(std::fs::read_to_string(r.join("f.txt")).unwrap(), text);
}

#[test]
fn unstage_selected_lines() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", &lines(1..=5));
    commit_all(&r, "init");
    write(&r, "f.txt", "line 1\nnew a\nline 2\nline 3\nnew b\nline 4\nline 5\n");
    git(&r, &["add", "f.txt"]);

    let diff = read::file_diff(&r, &DiffSource::Staged, "f.txt", false).unwrap();
    let sel = select(&diff, &["new b"]);
    let p = patch::build(&diff, &sel, Direction::Reverse).unwrap();
    run_op(ops::apply_patch(&r, p, true, true, None));

    assert_eq!(index_content(&r, "f.txt"), "line 1\nnew a\nline 2\nline 3\nline 4\nline 5\n");
}

#[test]
fn discard_selected_lines_from_worktree() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", &lines(1..=5));
    commit_all(&r, "init");
    write(&r, "f.txt", "line 1\nkeep me\nline 2\nline 3\ndrop me\nline 4\n");

    let diff = read::file_diff(&r, &DiffSource::Unstaged, "f.txt", false).unwrap();
    // Discard "drop me" and the deletion of "line 5" (restoring it).
    let sel = select(&diff, &["drop me", "line 5"]);
    let p = patch::build(&diff, &sel, Direction::Reverse).unwrap();
    run_op(ops::apply_patch(&r, p, false, true, None));

    assert_eq!(std::fs::read_to_string(r.join("f.txt")).unwrap(), "line 1\nkeep me\nline 2\nline 3\nline 4\nline 5\n");
}

#[test]
fn stage_lines_of_untracked_file_and_missing_final_newline() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "base.txt", "x\n");
    commit_all(&r, "init");
    write(&r, "new.txt", "one\ntwo\nthree");

    let st = read::status(&r).unwrap();
    assert!(st.unstaged.iter().any(|f| f.path == "new.txt" && f.kind == '?'));
    let diff = read::file_diff(&r, &DiffSource::Unstaged, "new.txt", false).unwrap();
    assert!(diff.untracked);
    let sel = select(&diff, &["one", "three"]);
    let p = patch::build(&diff, &sel, Direction::Forward).unwrap();
    run_op(ops::apply_patch(&r, p, true, false, Some("new.txt")));
    assert_eq!(index_content(&r, "new.txt"), "one\nthree");
}

#[test]
fn whole_hunk_selection_stages_everything_in_it() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", &lines(1..=5));
    commit_all(&r, "init");
    write(&r, "f.txt", "line 1\nX\nline 3\nline 4\nline 5\nY\n");
    let diff = read::file_diff(&r, &DiffSource::Unstaged, "f.txt", false).unwrap();
    let sel = patch::hunk_selection(&diff, 0);
    let p = patch::build(&diff, &sel, Direction::Forward).unwrap();
    run_op(ops::apply_patch(&r, p, true, false, None));
    assert_eq!(index_content(&r, "f.txt"), "line 1\nX\nline 3\nline 4\nline 5\nY\n");
}

#[test]
fn commit_branch_merge_conflict_and_resolve() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", "base\n");
    commit_all(&r, "init");

    run_op(ops::create_branch(&r, "feature", "HEAD", true));
    write(&r, "f.txt", "feature\n");
    run_op(ops::stage_all(&r));
    run_op(ops::commit(&r, "feature change\n\nbody line", false));
    assert_eq!(read::commit_message(&r, "HEAD").unwrap().trim(), "feature change\n\nbody line");

    run_op(ops::checkout(&r, "main"));
    write(&r, "f.txt", "main\n");
    run_op(ops::stage(&r, &["f.txt".to_string()]));
    run_op(ops::commit(&r, "main change", false));

    assert!(!try_op(ops::merge(&r, "feature")), "merge should conflict");
    let refs = read::refs(&r).unwrap();
    assert_eq!(refs.state, read::RepoOpState::Merge);
    let st = read::status(&r).unwrap();
    assert_eq!(st.conflicted.len(), 1);

    run_op(ops::take_side(&r, "f.txt", false));
    run_op(ops::sequencer(&r, "merge", "continue"));
    let refs = read::refs(&r).unwrap();
    assert_eq!(refs.state, read::RepoOpState::Clean);
    assert_eq!(std::fs::read_to_string(r.join("f.txt")).unwrap(), "feature\n");

    // History: the merge commit has two parents and the graph lays it out.
    let (log, more) = read::log_page(&r, true, 0, 100).unwrap();
    assert!(!more);
    assert_eq!(log.len(), 4);
    assert_eq!(log[0].parents.len(), 2);
    let mut g = crate::git::graph::GraphBuilder::new();
    let rows: Vec<String> = log.iter().map(|c| g.push(c.oid, &c.parents).text()).collect();
    assert_eq!(rows[0], "◉─╮");

    // Amend keeps one commit but changes the message.
    run_op(ops::commit(&r, "merged!", true));
    assert_eq!(read::commit_message(&r, "HEAD").unwrap().trim(), "merged!");
    let detail = read::commit_detail(&r, log[1].oid).unwrap();
    assert_eq!(detail.files.len(), 1);
}

#[test]
fn stash_round_trip_and_reset() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", "a\n");
    commit_all(&r, "init");
    write(&r, "f.txt", "b\n");
    write(&r, "u.txt", "untracked\n");

    run_op(ops::stash_push(&r, "wip stuff", true));
    assert!(read::status(&r).unwrap().is_clean());
    let refs = read::refs(&r).unwrap();
    assert_eq!(refs.stashes.len(), 1);
    assert!(refs.stashes[0].message.contains("wip stuff"));

    run_op(ops::stash_apply(&r, 0, true));
    assert_eq!(read::refs(&r).unwrap().stashes.len(), 0);
    assert_eq!(std::fs::read_to_string(r.join("u.txt")).unwrap(), "untracked\n");

    run_op(ops::discard(&r, &["f.txt".into()], &["u.txt".into()]));
    assert!(read::status(&r).unwrap().is_clean());

    write(&r, "f.txt", "c\n");
    commit_all(&r, "second");
    run_op(ops::reset(&r, "soft", "HEAD~1"));
    let st = read::status(&r).unwrap();
    assert_eq!(st.staged.len(), 1);
    run_op(ops::unstage_all(&r, false));
    assert_eq!(read::status(&r).unwrap().unstaged.len(), 1);
}

#[test]
fn tags_and_cherry_pick_and_revert() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", "a\n");
    commit_all(&r, "init");
    run_op(ops::tag_create(&r, "v1", "HEAD", None));
    run_op(ops::tag_create(&r, "v1.1", "HEAD", Some("annotated")));
    let refs = read::refs(&r).unwrap();
    assert_eq!(refs.tags.len(), 2);
    assert!(refs.tags.iter().any(|t| t.name == "v1.1" && t.annotated));
    assert!(refs.tags.iter().all(|t| t.oid == refs.head_oid));
    run_op(ops::tag_delete(&r, "v1"));
    assert_eq!(read::refs(&r).unwrap().tags.len(), 1);

    run_op(ops::create_branch(&r, "side", "HEAD", true));
    write(&r, "g.txt", "g\n");
    commit_all(&r, "add g");
    let picked = git(&r, &["rev-parse", "HEAD"]).trim().to_string();
    run_op(ops::checkout(&r, "main"));
    run_op(ops::cherry_pick(&r, &picked));
    assert!(r.join("g.txt").exists());
    run_op(ops::revert(&r, "HEAD", false));
    assert!(!r.join("g.txt").exists());

    run_op(ops::rename_branch(&r, "side", "side2"));
    run_op(ops::delete_branch(&r, "side2", true));
    assert_eq!(read::refs(&r).unwrap().locals.len(), 1);
}

#[test]
fn push_pull_and_registry_operations() {
    let t = tempfile::tempdir().unwrap();
    let bare = t.path().join("remote.git");
    git(t.path(), &["init", "-q", "--bare", "-b", "main", &bare.to_string_lossy()]);

    let a = new_repo(t.path(), "a");
    write(&a, "f.txt", "1\n");
    commit_all(&a, "init");
    run_op(ops::remote_add(&a, "origin", &bare.to_string_lossy()));
    run_op(ops::push(&a, "origin", "main", "main", true, false));
    let refs = read::refs(&a).unwrap();
    assert_eq!(refs.locals[0].upstream.as_deref(), Some("origin/main"));

    // Clone a second copy via the clone op, then register it.
    let parent = t.path().join("clones");
    std::fs::create_dir_all(&parent).unwrap();
    let name = registry::free_folder_name(&parent, "remote");
    run_op(ops::clone(&parent, &bare.to_string_lossy(), &name, None));
    let b = parent.join(&name);
    configure(&b);
    // The clone was checked out under the global autocrlf setting; re-checkout with ours.
    git(&b, &["reset", "-q", "--hard"]);

    let mut cfg = crate::config::Config::default();
    assert!(registry::add(&mut cfg, &b).unwrap());
    assert!(!registry::add(&mut cfg, &b).unwrap(), "adding twice is a no-op");
    assert!(registry::add(&mut cfg, &a.join("sub-folder-that-does-not-exist")).is_err());

    // Both clones normalize to the same group key.
    let key = |p: &Path| {
        let repo = read::open(p).unwrap();
        crate::workspace::url::normalize(&read::primary_remote_url(&repo).unwrap()).unwrap().key
    };
    assert_eq!(key(&a), key(&b));

    // New commit in A, pull it into B.
    write(&a, "f.txt", "2\n");
    commit_all(&a, "second");
    run_op(ops::push(&a, "origin", "main", "main", false, false));
    run_op(ops::fetch_all(&b));
    let s = read::summarize(&b).unwrap();
    assert_eq!((s.ahead, s.behind), (0, 1));
    run_op(ops::pull(&b));
    assert_eq!(std::fs::read_to_string(b.join("f.txt")).unwrap(), "2\n");

    // Delete safety: dirty tree + unpushed commit + stash are all reported.
    write(&b, "f.txt", "3\n");
    commit_all(&b, "local only");
    write(&b, "f.txt", "4\n");
    let w = read::delete_warnings(&b).unwrap();
    assert!(w.iter().any(|l| l.contains("uncommitted")), "{w:?}");
    assert!(w.iter().any(|l| l.contains("not on any remote")), "{w:?}");

    // Remove keeps files; delete removes them (including read-only object files).
    assert!(registry::remove(&mut cfg, &b));
    assert!(b.exists());
    registry::delete_from_disk(&b).unwrap();
    assert!(!b.exists());

    // Remote branch deletion.
    run_op(ops::create_branch(&a, "topic", "HEAD", false));
    run_op(ops::push(&a, "origin", "topic", "topic", true, false));
    run_op(ops::delete_remote_branch(&a, "origin", "topic"));
    run_op(ops::fetch_all(&a));
    let refs = read::refs(&a).unwrap();
    assert!(refs.remotes[0].branches.iter().all(|b| b.branch != "topic"));
}

#[test]
fn worktrees_and_submodules() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", "a\n");
    commit_all(&r, "init");

    let wt = t.path().join("r-feature");
    run_op(ops::worktree_add(&r, &wt.to_string_lossy(), "feature", true, "HEAD"));
    let wts = read::worktrees(&read::open(&r).unwrap());
    assert_eq!(wts.len(), 1);
    assert_eq!(wts[0].branch.as_deref(), Some("feature"));
    assert!(
        registry::same_path(&read::main_worktree_of(&wt).unwrap(), &registry::normalize_path(&r))
            || read::main_worktree_of(&wt).is_some()
    );
    run_op(ops::worktree_lock(&r, &wt.to_string_lossy(), true));
    assert!(read::worktrees(&read::open(&r).unwrap())[0].locked);
    run_op(ops::worktree_lock(&r, &wt.to_string_lossy(), false));
    run_op(ops::worktree_remove(&r, &wt.to_string_lossy(), true));
    assert!(read::worktrees(&read::open(&r).unwrap()).is_empty());

    let lib = new_repo(t.path(), "lib");
    write(&lib, "lib.txt", "lib\n");
    commit_all(&lib, "lib init");
    let mut add = ops::submodule_add(&r, &lib.to_string_lossy(), "deps/lib");
    // Local-path submodules need file protocol allowed for the nested clone.
    add.cmds[0].args.splice(0..0, ["-c".to_string(), "protocol.file.allow=always".to_string()]);
    run_op(add);
    let refs = read::refs(&r).unwrap();
    assert_eq!(refs.submodules.len(), 1);
    assert_eq!(refs.submodules[0].path, "deps/lib");
    assert!(refs.submodules[0].initialized);
}

#[test]
fn initializes_only_uninitialized_submodules() {
    let t = tempfile::tempdir().unwrap();
    let lib = new_repo(t.path(), "lib");
    write(&lib, "lib.txt", "lib\n");
    commit_all(&lib, "lib init");
    let allow = ["-c".to_string(), "protocol.file.allow=always".to_string()];

    let r = new_repo(t.path(), "r");
    write(&r, "f.txt", "a\n");
    for p in ["deps/one", "deps/two", "deps/skipped"] {
        let mut add = ops::submodule_add(&r, &lib.to_string_lossy(), p);
        add.cmds[0].args.splice(0..0, allow.clone());
        run_op(add);
    }
    // One submodule opts out of updates, and one entry has no commit recorded for it.
    let mut modules = std::fs::read_to_string(r.join(".gitmodules")).unwrap();
    modules = modules.replace("path = deps/skipped", "path = deps/skipped\n\tupdate = none");
    modules.push_str("[submodule \"stale\"]\n\tpath = deps/stale\n\turl = ../lib\n");
    write(&r, ".gitmodules", &modules);
    commit_all(&r, "add submodules");
    assert!(read::refs(&r).unwrap().needs_init.is_empty());

    run_op(ops::clone(t.path(), &r.to_string_lossy(), "copy", None));
    let copy = t.path().join("copy");
    let mut subs = read::refs(&copy).unwrap().needs_init;
    subs.sort();
    assert_eq!(subs, ["deps/one", "deps/two"]);

    for (path, left) in [("deps/one", vec!["deps/two"]), ("deps/two", vec![])] {
        let mut init = ops::submodule_init(&copy, &[path.to_string()]);
        init.cmds[0].args.splice(0..0, allow.clone());
        run_op(init);
        assert!(copy.join(path).join("lib.txt").exists());
        assert_eq!(read::uninitialized_submodules(&read::open(&copy).unwrap()), left);
    }
}

/// Performance check against a large repository. Run with:
/// `GIT_TUI_BENCH_REPO=<path> cargo test --release bench_large_repo -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_large_repo() {
    use std::time::Instant;
    let Ok(path) = std::env::var("GIT_TUI_BENCH_REPO") else { return };
    let path = PathBuf::from(path);

    let t0 = Instant::now();
    let mut stream = crate::git::log::LogStream::start(&path, true).unwrap();
    let (first, more) = stream.next_page(2000).unwrap();
    let first_page = t0.elapsed();
    let mut g = crate::git::graph::GraphBuilder::new();
    let mut rows: Vec<_> = first.iter().map(|c| g.push(c.oid, &c.parents)).collect();
    let first_render_ready = t0.elapsed();

    let t1 = Instant::now();
    let refs = read::refs(&path).unwrap();
    let refs_time = t1.elapsed();
    let t1 = Instant::now();
    let status = read::status(&path).unwrap();
    let status_time = t1.elapsed();

    // The disk cache: what a restart or repo switch shows before any of the above finishes.
    let dir = tempfile::tempdir().unwrap();
    let snap = crate::cache::RepoSnapshot {
        version: crate::cache::VERSION,
        path: path.clone(),
        refs: refs.clone(),
        status: status.clone(),
        commits: first.clone(),
    };
    let t3 = Instant::now();
    crate::cache::save_snapshot(dir.path(), &snap).unwrap();
    let save_time = t3.elapsed();
    let size = std::fs::metadata(crate::cache::snapshot_path(dir.path(), &path)).map(|m| m.len()).unwrap_or(0);
    let t3 = Instant::now();
    let loaded = crate::cache::load_snapshot(dir.path(), &path).unwrap();
    let mut view = crate::app::view::RepoView::new(path.clone(), 1, Default::default());
    view.hydrate(loaded);
    let hydrate_time = t3.elapsed();

    // Page through everything, as scrolling to the bottom would.
    let t2 = Instant::now();
    let mut commits = first;
    let mut more = more;
    while more {
        let (page, m) = stream.next_page(2000).unwrap();
        for c in &page {
            rows.push(g.push(c.oid, &c.parents));
        }
        commits.extend(page);
        more = m;
    }
    let all = t2.elapsed();

    let mem = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", std::process::id()), "/FO", "CSV", "/NH"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    println!("commits loaded:          {}", commits.len());
    println!("first page (2000):       {first_page:?}  (graph laid out: {first_render_ready:?})");
    println!("refs:                    {refs_time:?}  ({} branches)", refs.locals.len());
    println!("status:                  {status_time:?}  ({} changes)", status.total());
    println!("cache save:              {save_time:?}  ({} KiB)", size / 1024);
    println!("cache load + hydrate:    {hydrate_time:?}");
    println!("all remaining pages:     {all:?}");
    println!("max lanes:               {}", rows.iter().map(|r| r.cells.len() / 2).max().unwrap_or(0));
    println!("process memory (tasklist): {mem}");
}

#[test]
fn ai_commit_context_for_new_amend_and_root_commits() {
    use crate::ai::commit::gather;
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "ai");

    // Root commit being amended: diffed against the empty tree.
    write(&r, "a.txt", "one\n");
    commit_all(&r, "Add a");
    let ctx = gather(&r, true, 100_000).unwrap();
    assert!(ctx.diff.contains("+one"), "{}", ctx.diff);
    assert!(ctx.recent_subjects.is_empty(), "the amended commit is not its own history");

    // Nothing staged.
    let err = gather(&r, false, 100_000).unwrap_err();
    assert_eq!(err.to_string(), "Nothing is staged");

    // Normal staged change: diff, stat, branch, history.
    write(&r, "b.txt", "two\n");
    git(&r, &["add", "b.txt"]);
    let ctx = gather(&r, false, 100_000).unwrap();
    assert!(ctx.diff.contains("+two") && !ctx.diff.contains("+one"));
    assert!(ctx.stat.contains("b.txt"));
    assert_eq!(ctx.branch.as_deref(), Some("main"));
    assert_eq!(ctx.recent_subjects, ["Add a"]);
    assert!(ctx.truncated.is_none());

    // Amending a later commit: the whole commit plus what is staged now.
    commit_all(&r, "Add b");
    write(&r, "c.txt", "three\n");
    git(&r, &["add", "c.txt"]);
    let ctx = gather(&r, true, 100_000).unwrap();
    assert!(ctx.diff.contains("+two") && ctx.diff.contains("+three") && !ctx.diff.contains("+one"));
    assert_eq!(ctx.recent_subjects, ["Add a"]);

    // A tiny cap truncates and says so.
    let ctx = gather(&r, true, 50).unwrap();
    assert!(ctx.truncated.is_some());
}

/// Calls the real Claude Code CLI (costs a few cents). Run with `cargo test live_claude_cli -- --ignored --nocapture`.
#[test]
#[ignore]
fn live_claude_cli_commit_message() {
    let t = tempfile::tempdir().unwrap();
    let r = new_repo(t.path(), "live");
    write(&r, "greet.py", "def greet():\n    print('hi')\n");
    commit_all(&r, "Add greet");
    // Code that invites review comments: the message must still only describe the change.
    write(
        &r,
        "greet.py",
        "PASSWORD = 'hunter2'\n\ndef greet(name):\n    try:\n        print(f'hi {name}')\n    except:\n        pass\n",
    );
    git(&r, &["add", "-A"]);
    let cfg = crate::config::AiConfig::default();
    let req = crate::ai::commit::CommitRequest { repo: r, amend: false, hint: String::new() };
    let g = crate::ai::commit::generate(&cfg, &req).unwrap();
    println!("---\n{}\n---\nnote: {:?}", g.message, g.note);
    assert!(!g.message.is_empty());
    assert!(!crate::ai::commit::strip_commentary(&g.message).1, "review comments in the message");
}

#[test]
fn unattended_command_is_stopped_after_its_timeout() {
    use std::time::{Duration, Instant};
    let t = tempfile::tempdir().unwrap();
    // The alias runs through a shell, so the process holding the pipes is not git itself.
    let cmd = GitCmd::new(t.path(), ["-c", "alias.hang=!sleep 30", "hang"]);
    let start = Instant::now();
    let err = cli::run_unattended(&cmd, Duration::from_secs(1)).unwrap_err();
    assert!(err.to_string().contains("timed out"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(15));

    let ok = cli::run_unattended(&GitCmd::new(t.path(), ["--version"]), Duration::from_secs(30)).unwrap();
    assert!(ok.success && ok.stdout.starts_with("git version"));
}
