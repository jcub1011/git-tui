//! AI integration. Every feature builds a [`Completion`] and hands it to the configured
//! [`Backend`]; backends know nothing about git, and features know nothing about providers.
//!
//! Calls block; run them on a worker thread (see `App::spawn`).

pub mod anthropic;
pub mod claude_cli;
pub mod commit;
pub mod openai;

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::config::{AiConfig, AiProvider};

/// The model names offered for the Claude providers (Claude Code and the Anthropic API): generic
/// aliases only, never versioned IDs. Claude Code resolves them itself; the Anthropic backend maps
/// them to the newest matching model ID.
pub const ALIASES: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];

/// Default model for the Claude providers.
pub const DEFAULT_ALIAS: &str = "haiku";

/// The models `provider` offers with `cfg`'s connection settings (blocking; network only for
/// OpenAI-compatible servers). The Claude providers offer the aliases.
pub fn list_models(cfg: &AiConfig, provider: AiProvider) -> Result<Vec<String>> {
    let timeout = Duration::from_secs(cfg.timeout_secs.clamp(1, 30));
    match provider {
        AiProvider::ClaudeCli | AiProvider::Anthropic => Ok(ALIASES.map(String::from).to_vec()),
        AiProvider::OpenaiCompatible => openai::OpenAi::new(&cfg.openai, timeout).list_models(),
    }
}

/// Identifies a model listing: the provider plus the connection settings it depends on, so a
/// changed URL or key gets a fresh list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelsKey {
    pub provider: AiProvider,
    pub base_url: String,
    pub key_env: String,
    pub key_cmd: String,
}

impl ModelsKey {
    /// `None` for providers whose list needs no network call (the Claude providers' aliases).
    pub fn of(cfg: &AiConfig, provider: AiProvider) -> Option<Self> {
        match provider {
            AiProvider::ClaudeCli | AiProvider::Anthropic => None,
            AiProvider::OpenaiCompatible => Some(Self {
                provider,
                base_url: cfg.openai.base_url.trim().to_string(),
                key_env: cfg.openai.api_key_env.trim().to_string(),
                key_cmd: cfg.openai.api_key_cmd.trim().to_string(),
            }),
        }
    }
}

/// One single-turn request: instructions plus the material to work on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub system: String,
    pub user: String,
    /// Output ceiling for providers that need one.
    pub max_tokens: u32,
}

/// A model provider that turns a [`Completion`] into text.
pub trait Backend: Send {
    fn complete(&self, req: &Completion) -> Result<String>;
}

/// The backend `cfg` selects. `cwd` is the repo the request is about (the Claude Code CLI runs
/// there so it picks up the project's CLAUDE.md).
pub fn backend_from(cfg: &AiConfig, cwd: &Path) -> Box<dyn Backend> {
    let timeout = Duration::from_secs(cfg.timeout_secs.max(1));
    match cfg.provider {
        AiProvider::ClaudeCli => {
            Box::new(claude_cli::ClaudeCli::new(&cfg.claude_cli, timeout).in_dir(cwd.to_path_buf()))
        }
        AiProvider::Anthropic => Box::new(anthropic::Anthropic::new(&cfg.anthropic, timeout)),
        AiProvider::OpenaiCompatible => Box::new(openai::OpenAi::new(&cfg.openai, timeout)),
    }
}

/// Short description of the active provider for tooltips and toasts, e.g. `anthropic · haiku`.
pub fn describe(cfg: &AiConfig) -> String {
    let model = match cfg.provider {
        AiProvider::ClaudeCli => &cfg.claude_cli.model,
        AiProvider::Anthropic => &cfg.anthropic.model,
        AiProvider::OpenaiCompatible => &cfg.openai.model,
    };
    if model.trim().is_empty() {
        cfg.provider.id().to_string()
    } else {
        format!("{} · {}", cfg.provider.id(), model.trim())
    }
}

/// Resolve an API key from a command (preferred when set) or an environment variable.
/// Returns `None` when neither is configured; an error when one is configured but yields nothing.
pub fn resolve_key(env_name: &str, cmd: &str) -> Result<Option<String>> {
    let cmd = cmd.trim();
    if !cmd.is_empty() {
        let out = shell_command(cmd).output().with_context(|| format!("running key command `{cmd}`"))?;
        if !out.status.success() {
            bail!("key command `{cmd}` failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let key = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if key.is_empty() {
            bail!("key command `{cmd}` printed nothing");
        }
        return Ok(Some(key));
    }
    let env_name = env_name.trim();
    if env_name.is_empty() {
        return Ok(None);
    }
    match std::env::var(env_name) {
        Ok(v) if !v.trim().is_empty() => Ok(Some(v.trim().to_string())),
        _ => bail!("environment variable {env_name} is not set"),
    }
}

fn shell_command(cmd: &str) -> std::process::Command {
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").raw_arg(cmd);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    };
    no_window(&mut c);
    c.stdin(std::process::Stdio::null());
    c
}

/// Keep helper processes from flashing a console window on Windows.
pub(crate) fn no_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_includes_model_when_set() {
        let mut cfg = AiConfig::default();
        assert_eq!(describe(&cfg), "claude-cli · haiku");
        cfg.provider = AiProvider::Anthropic;
        assert_eq!(describe(&cfg), "anthropic · haiku");
        cfg.claude_cli.model.clear();
        cfg.provider = AiProvider::ClaudeCli;
        assert_eq!(describe(&cfg), "claude-cli");
    }

    #[test]
    fn resolve_key_reports_missing_env_var() {
        assert!(resolve_key("", "").unwrap().is_none());
        let err = resolve_key("GIT_TUI_TEST_SURELY_UNSET_VAR", "").unwrap_err();
        assert!(err.to_string().contains("GIT_TUI_TEST_SURELY_UNSET_VAR"));
    }

    #[test]
    fn resolve_key_runs_command() {
        assert_eq!(resolve_key("IGNORED", "echo sk-test").unwrap().as_deref(), Some("sk-test"));
    }
}
