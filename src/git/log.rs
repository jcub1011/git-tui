//! Streaming history reader.
//!
//! History is the one read that does not use libgit2: its topological sort must walk the entire
//! history before yielding the first commit, and paging re-walks it each time. `git log
//! --date-order` streams (and uses the commit-graph file when present), so one long-lived child
//! process serves every page of a view: measured on a 50k-commit repo, the first 2,000 commits
//! arrive in ~0.1–0.3s versus ~1s, and the full history in ~0.5s versus ~20s.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

use anyhow::{Context, Result};
use git2::Oid;

use super::read::CommitRow;

pub struct LogStream {
    child: Child,
    reader: BufReader<ChildStdout>,
    done: bool,
}

impl LogStream {
    /// `all` walks every local branch, remote branch, and tag (plus HEAD); otherwise only HEAD.
    pub fn start(path: &Path, all: bool) -> Result<Self> {
        let mut cmd = Command::new("git");
        cmd.current_dir(path)
            .args([
                "-c",
                "log.showSignature=false",
                "log",
                "--date-order",
                "--no-color",
                "--format=%H%x00%P%x00%an%x00%at%x00%s",
            ])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if all {
            cmd.args(["--branches", "--remotes", "--tags"]);
        }
        // An unborn HEAD would make `git log HEAD` fail, so only name it when it resolves.
        if git2::Repository::open(path).ok().is_some_and(|r| r.head().is_ok()) {
            cmd.arg("HEAD");
        } else if !all {
            cmd.arg("--branches");
        }
        cmd.arg("--");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().context("failed to start git log")?;
        let stdout = child.stdout.take().expect("piped");
        Ok(Self { child, reader: BufReader::with_capacity(64 * 1024, stdout), done: false })
    }

    /// Read up to `n` more commits. Returns the page and whether more remain.
    pub fn next_page(&mut self, n: usize) -> Result<(Vec<CommitRow>, bool)> {
        let mut out = Vec::with_capacity(n.min(4096));
        let mut buf = Vec::with_capacity(256);
        while !self.done && out.len() < n {
            buf.clear();
            let read = self.reader.read_until(b'\n', &mut buf)?;
            if read == 0 {
                self.done = true;
                break;
            }
            if let Some(row) = parse_line(&buf) {
                out.push(row);
            }
        }
        if self.done {
            let _ = self.child.wait();
        }
        Ok((out, !self.done))
    }
}

impl Drop for LogStream {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn parse_line(line: &[u8]) -> Option<CommitRow> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let mut parts = line.splitn(5, |b| *b == 0);
    let oid = Oid::from_str(std::str::from_utf8(parts.next()?).ok()?).ok()?;
    let parents =
        std::str::from_utf8(parts.next()?).ok()?.split_whitespace().filter_map(|p| Oid::from_str(p).ok()).collect();
    let author = String::from_utf8_lossy(parts.next()?).into_owned();
    let time = std::str::from_utf8(parts.next()?).ok()?.parse().unwrap_or(0);
    let summary = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
    Some(CommitRow { oid, parents, author, time, summary })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_records() {
        let h = "a".repeat(40);
        let p1 = "b".repeat(40);
        let p2 = "c".repeat(40);
        let line = format!("{h}\0{p1} {p2}\0Ann Author\01700000000\0Merge: thing\n");
        let r = parse_line(line.as_bytes()).unwrap();
        assert_eq!(r.parents.len(), 2);
        assert_eq!(r.author, "Ann Author");
        assert_eq!(r.time, 1_700_000_000);
        assert_eq!(r.summary, "Merge: thing");
        let root = format!("{h}\0\0A\01\0root\n");
        assert!(parse_line(root.as_bytes()).unwrap().parents.is_empty());
    }
}
