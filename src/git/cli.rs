//! Runs the `git` executable. Every mutation in the app goes through here so the user's
//! credential helpers, SSH agent, hooks, and config are honored exactly as on the command line.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

/// One git invocation.
#[derive(Debug, Clone)]
pub struct GitCmd {
    pub cwd: PathBuf,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
}

impl GitCmd {
    pub fn new<I, S>(cwd: &Path, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self { cwd: cwd.to_path_buf(), args: args.into_iter().map(Into::into).collect(), stdin: None }
    }

    pub fn with_stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }

    /// Human-readable form used in the command log.
    pub fn display(&self) -> String {
        let mut s = String::from("git");
        for a in &self.args {
            s.push(' ');
            if a.contains(' ') || a.is_empty() {
                s.push('"');
                s.push_str(a);
                s.push('"');
            } else {
                s.push_str(a);
            }
        }
        s
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("git");
        cmd.args(&self.args)
            .current_dir(&self.cwd)
            // Never block on a terminal prompt: we own the terminal in raw mode.
            .env("GIT_TERMINAL_PROMPT", "0")
            // Accept default messages for merge/revert/rebase --continue instead of opening an editor.
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .env("GIT_MERGE_AUTOEDIT", "no")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if self.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: keep helper processes from flashing a console.
            cmd.creation_flags(0x0800_0000);
        }
        cmd
    }
}

/// A line of output produced while a command runs.
#[derive(Debug, Clone)]
pub enum OutLine {
    /// A complete line.
    Line(String),
    /// A carriage-return progress update; replaces the previous progress line.
    Progress(String),
}

#[derive(Debug, Clone)]
pub struct CmdOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl CmdOutput {
    pub fn combined(&self) -> String {
        let mut s = self.stdout.trim_end().to_string();
        let e = self.stderr.trim_end();
        if !e.is_empty() {
            if !s.is_empty() {
                s.push('\n');
            }
            s.push_str(e);
        }
        s
    }
}

/// Run a command to completion and capture its output.
pub fn run(cmd: &GitCmd) -> anyhow::Result<CmdOutput> {
    let mut child = cmd.command().spawn().map_err(|e| anyhow::anyhow!("failed to start git: {e}"))?;
    if let Some(data) = &cmd.stdin {
        let mut stdin = child.stdin.take().expect("stdin piped");
        let data = data.clone();
        // Write on a thread so a large patch can't deadlock against a full stdout pipe.
        thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let out = child.wait_with_output()?;
    Ok(CmdOutput {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Run a command nobody is waiting on: it never asks for credentials, and it is stopped, with
/// everything it started, after `timeout`. Any `stdin` data is ignored.
pub fn run_unattended(cmd: &GitCmd, timeout: Duration) -> anyhow::Result<CmdOutput> {
    let deadline = Instant::now() + timeout;
    let mut command = cmd.command();
    command
        .stdin(Stdio::null())
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_ASKPASS", "")
        .env_remove("SSH_ASKPASS")
        .env("SSH_ASKPASS_REQUIRE", "never");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group, so `kill_tree` reaches git's helpers.
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|e| anyhow::anyhow!("failed to start git: {e}"))?;
    let stdout = read_all(child.stdout.take().expect("stdout piped"));
    let stderr = read_all(child.stderr.take().expect("stderr piped"));
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            kill_tree(&mut child);
            anyhow::bail!("timed out after {} s", timeout.as_secs());
        }
        thread::sleep(Duration::from_millis(50));
    };
    // Bounded too: a helper that outlives git can keep the pipes open.
    let left = || deadline.saturating_duration_since(Instant::now()).max(Duration::from_secs(1));
    let stdout = stdout.recv_timeout(left()).unwrap_or_default();
    let stderr = stderr.recv_timeout(left()).unwrap_or_default();
    Ok(CmdOutput { success: status.success(), stdout, stderr })
}

/// Read a stream to its end on another thread.
fn read_all(mut r: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.read_to_end(&mut buf);
        let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
    });
    rx
}

/// Stop a process and its descendants (git's transport helpers survive git being killed).
fn kill_tree(child: &mut Child) {
    let pid = child.id();
    #[cfg(windows)]
    let mut killer = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid.to_string()]).creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut killer = {
        let mut c = Command::new("kill");
        c.args(["-KILL", "--", &format!("-{pid}")]);
        c
    };
    let _ = killer.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    let _ = child.kill();
    let _ = child.wait();
}

/// Run a command, forwarding stdout/stderr lines to `sink` as they arrive.
pub fn run_streaming(cmd: &GitCmd, sink: Sender<OutLine>) -> anyhow::Result<CmdOutput> {
    let mut child = cmd.command().spawn().map_err(|e| anyhow::anyhow!("failed to start git: {e}"))?;
    if let Some(data) = &cmd.stdin {
        let mut stdin = child.stdin.take().expect("stdin piped");
        let data = data.clone();
        thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let s1 = sink.clone();
    let t_out = thread::spawn(move || pump(stdout, s1));
    let t_err = thread::spawn(move || pump(stderr, sink));
    let status = child.wait()?;
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    Ok(CmdOutput { success: status.success(), stdout, stderr })
}

/// Read a stream, splitting on `\n` (complete lines) and `\r` (progress updates).
fn pump(mut r: impl Read, sink: Sender<OutLine>) -> String {
    let mut all = Vec::new();
    let mut cur = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        all.extend_from_slice(&buf[..n]);
        for &b in &buf[..n] {
            match b {
                b'\n' => {
                    let line = String::from_utf8_lossy(&cur).into_owned();
                    let _ = sink.send(OutLine::Line(line));
                    cur.clear();
                }
                b'\r' => {
                    if !cur.is_empty() {
                        let line = String::from_utf8_lossy(&cur).into_owned();
                        let _ = sink.send(OutLine::Progress(line));
                    }
                    cur.clear();
                }
                _ => cur.push(b),
            }
        }
    }
    if !cur.is_empty() {
        let _ = sink.send(OutLine::Line(String::from_utf8_lossy(&cur).into_owned()));
    }
    String::from_utf8_lossy(&all).into_owned()
}
