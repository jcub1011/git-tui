//! Backend that runs the Claude Code CLI in print mode (`claude -p`), so the user's existing
//! Claude Code login is used and no API key is needed.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use super::{Backend, Completion};
use crate::config::ClaudeCliConfig;

pub struct ClaudeCli {
    path: String,
    model: String,
    timeout: Duration,
    /// Working directory; the CLI picks up that project's CLAUDE.md (e.g. commit conventions).
    cwd: Option<PathBuf>,
}

impl ClaudeCli {
    pub fn new(cfg: &ClaudeCliConfig, timeout: Duration) -> Self {
        let path = if cfg.path.trim().is_empty() { "claude".to_string() } else { cfg.path.trim().to_string() };
        Self { path, model: cfg.model.trim().to_string(), timeout, cwd: None }
    }

    pub fn in_dir(mut self, dir: PathBuf) -> Self {
        self.cwd = Some(dir);
        self
    }

    /// Arguments for one non-interactive, tool-less run. MCP servers, skills and the default
    /// system prompt are left out: they add tens of thousands of tokens to every call.
    fn args(&self, system: &str) -> Vec<String> {
        let mut a: Vec<String> = [
            "-p",
            "--output-format",
            "json",
            "--tools",
            "",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--system-prompt",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        a.push(system.to_string());
        if !self.model.is_empty() {
            a.push("--model".into());
            a.push(self.model.clone());
        }
        a
    }

    fn spawn(&self, program: &str, system: &str) -> std::io::Result<Child> {
        let mut cmd = Command::new(program);
        cmd.args(self.args(system)).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(d) = &self.cwd {
            cmd.current_dir(d);
        }
        super::no_window(&mut cmd);
        cmd.spawn()
    }
}

impl Backend for ClaudeCli {
    fn complete(&self, req: &Completion) -> Result<String> {
        let mut child = match self.spawn(&self.path, &req.system) {
            Ok(c) => c,
            // An npm install puts a `claude.cmd` shim on PATH, which `Command` does not find by bare name.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && cfg!(windows) && !self.path.contains('.') => {
                self.spawn(&format!("{}.cmd", self.path), &req.system).map_err(|_| not_found(&self.path))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(not_found(&self.path)),
            Err(e) => return Err(e).with_context(|| format!("starting {}", self.path)),
        };

        // The prompt goes on stdin: a staged diff can exceed the command-line length limit.
        let mut stdin = child.stdin.take().expect("stdin piped");
        let input = req.user.clone().into_bytes();
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let mut out = child.stdout.take().expect("stdout piped");
        let mut err = child.stderr.take().expect("stderr piped");
        let t_out = thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            s
        });
        let t_err = thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        });

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Claude Code did not answer within {} s", self.timeout.as_secs());
            }
            thread::sleep(Duration::from_millis(50));
        };
        let stdout = t_out.join().unwrap_or_default();
        let stderr = t_err.join().unwrap_or_default();
        parse_output(&stdout).map_err(|e| {
            if status.success() || stderr.trim().is_empty() {
                e
            } else {
                anyhow!("Claude Code failed: {}", stderr.trim())
            }
        })
    }
}

fn not_found(path: &str) -> anyhow::Error {
    anyhow!("Claude Code CLI `{path}` was not found. Install Claude Code or set [ai.claude_cli] path in the config.")
}

/// Extract the answer from `--output-format json` output.
pub fn parse_output(stdout: &str) -> Result<String> {
    let v: Value = serde_json::from_str(stdout.trim())
        .map_err(|_| anyhow!("unexpected output from Claude Code: {}", first_line(stdout)))?;
    let result = v.get("result").and_then(Value::as_str).unwrap_or_default();
    if v.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
        let msg = if result.is_empty() { v.get("subtype").and_then(Value::as_str).unwrap_or("error") } else { result };
        bail!("Claude Code: {}", msg.trim());
    }
    if result.trim().is_empty() {
        bail!("Claude Code returned an empty answer");
    }
    Ok(result.to_string())
}

fn first_line(s: &str) -> &str {
    s.trim().lines().next().unwrap_or("(nothing)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_success() {
        let out = r#"{"type":"result","subtype":"success","is_error":false,"result":"Fix the thing\n"}"#;
        assert_eq!(parse_output(out).unwrap(), "Fix the thing\n");
    }

    #[test]
    fn reports_error_result() {
        let out = r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in"}"#;
        assert_eq!(parse_output(out).unwrap_err().to_string(), "Claude Code: Not logged in");
    }

    #[test]
    fn reports_non_json() {
        assert!(parse_output("Error: boom\nmore").unwrap_err().to_string().contains("Error: boom"));
    }

    #[test]
    fn args_pass_model_only_when_set() {
        // The default is the haiku alias.
        let cfg = ClaudeCliConfig::default();
        let cli = ClaudeCli::new(&cfg, Duration::from_secs(1));
        let a = cli.args("sys");
        assert!(a.contains(&"--strict-mcp-config".to_string()));
        assert!(a.ends_with(&["--model".to_string(), "haiku".to_string()]));
        // An empty model leaves the choice to Claude Code.
        let cli = ClaudeCli::new(&ClaudeCliConfig { model: String::new(), ..cfg }, Duration::from_secs(1));
        assert!(!cli.args("sys").contains(&"--model".to_string()));
    }

    #[test]
    fn missing_binary_has_clear_error() {
        let cfg = ClaudeCliConfig { path: "git-tui-no-such-claude-binary".into(), ..Default::default() };
        let cli = ClaudeCli::new(&cfg, Duration::from_secs(5));
        let req = Completion { system: "s".into(), user: "u".into(), max_tokens: 10 };
        assert!(cli.complete(&req).unwrap_err().to_string().contains("was not found"));
    }
}
