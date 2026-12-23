//! Persistent settings and the repo registry, stored as TOML in `%APPDATA%\git-tui\config.toml`
//! (or the path in `GIT_TUI_CONFIG`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub repos: Vec<RepoConfig>,
    /// Display names for repo groups, keyed by normalized remote (`host/org/.../repo`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub group_aliases: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub ai: AiConfig,
    #[serde(default)]
    pub auto_fetch: AutoFetchConfig,
}

/// Fetching every registered repo in the background.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AutoFetchConfig {
    /// Minutes between fetches of each repo; 0 turns auto-fetching off.
    pub interval_minutes: u64,
    /// How many repos are fetched at once (at least 1).
    pub parallel: usize,
}

impl Default for AutoFetchConfig {
    fn default() -> Self {
        Self { interval_minutes: 5, parallel: 1 }
    }
}

impl AutoFetchConfig {
    /// The longest interval, one week.
    pub const MAX_MINUTES: u64 = 7 * 24 * 60;

    /// Time between sweeps, or `None` when auto-fetching is off.
    pub fn interval(&self) -> Option<std::time::Duration> {
        let minutes = self.interval_minutes.min(Self::MAX_MINUTES);
        (minutes > 0).then(|| std::time::Duration::from_secs(minutes * 60))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoConfig {
    pub path: PathBuf,
    /// Display name shown instead of the folder name. Never renames anything on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

impl RepoConfig {
    pub fn new(path: PathBuf) -> Self {
        Self { path, alias: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub repo_width: u16,
    pub refs_width: u16,
    pub detail_width: u16,
    /// Rows of the Commit pane, its header included, when it is a row along the bottom because
    /// the window is too narrow for it as a column.
    pub detail_height: u16,
    /// Height of the diff pane as a percentage of the main area.
    pub diff_height_pct: u16,
    /// Rows of the commit message box in the Changes pane, its title row included.
    pub message_height: u16,
    /// Rows of the Changed Files list in the commit view; the message above takes the rest.
    pub commit_files_height: u16,
    pub show_repos: bool,
    pub show_refs: bool,
    /// Graph shows every branch (true) or only HEAD's history (false).
    pub all_branches: bool,
    pub collapsed_groups: Vec<String>,
    pub collapsed_ref_sections: Vec<String>,
    /// The Changes pane shows files as a folder tree (true) or a flat list (false).
    pub file_tree: bool,
    /// Collapsed Changes sections (`section:Unstaged`, …).
    pub collapsed_change_sections: Vec<String>,
    pub last_clone_parent: Option<PathBuf>,
    pub last_repo: Option<PathBuf>,
    /// Repos whose offer to initialize submodules was declined; they are not asked about again.
    pub submodule_prompt_declined: Vec<PathBuf>,
    /// Azure DevOps organizations browsed for repos, most recent first.
    pub azure_orgs: Vec<String>,
    pub history: HistoryColumns,
    /// Branch name patterns (`*` matches anything) listed first in the branch trees, in this
    /// order. A pattern like `release/*` also lifts the `release` folder.
    pub priority_branches: Vec<String>,
    /// Show a tooltip after the mouse rests on something.
    pub tooltips: bool,
}

/// Default height of the Commit pane as a bottom row (see [`UiConfig::detail_height`]).
pub const DEFAULT_DETAIL_HEIGHT: u16 = 14;

/// Default height of the commit message box (see [`UiConfig::message_height`]).
pub const DEFAULT_MESSAGE_HEIGHT: u16 = 8;

/// Default height of the commit view's file list (see [`UiConfig::commit_files_height`]).
pub const DEFAULT_COMMIT_FILES_HEIGHT: u16 = 12;

/// Column widths and visibility in the History pane. The message column takes what is left.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct HistoryColumns {
    /// Graph width in cells; 0 sizes it to fit the lanes.
    pub graph: u16,
    pub sha: u16,
    pub author: u16,
    pub date: u16,
    pub show_sha: bool,
    pub show_author: bool,
    pub show_date: bool,
}

impl Default for HistoryColumns {
    fn default() -> Self {
        Self { graph: 0, sha: 8, author: 14, date: 10, show_sha: true, show_author: true, show_date: true }
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            repo_width: 30,
            refs_width: 30,
            detail_width: 46,
            detail_height: DEFAULT_DETAIL_HEIGHT,
            diff_height_pct: 50,
            message_height: DEFAULT_MESSAGE_HEIGHT,
            commit_files_height: DEFAULT_COMMIT_FILES_HEIGHT,
            show_repos: true,
            show_refs: true,
            all_branches: true,
            collapsed_groups: Vec::new(),
            collapsed_ref_sections: vec!["Tags".into()],
            file_tree: false,
            collapsed_change_sections: Vec::new(),
            last_clone_parent: None,
            last_repo: None,
            submodule_prompt_declined: Vec::new(),
            azure_orgs: Vec::new(),
            history: HistoryColumns::default(),
            priority_branches: crate::app::branch_tree::default_priority(),
            tooltips: true,
        }
    }
}

/// AI features (commit message generation for now). Keys are never stored here: only the name
/// of an environment variable or a command that prints the key.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AiConfig {
    pub provider: AiProvider,
    /// Upper bound on one generation, in seconds.
    pub timeout_secs: u64,
    pub claude_cli: ClaudeCliConfig,
    pub anthropic: AnthropicConfig,
    pub openai: OpenAiConfig,
    pub commit: AiCommitConfig,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            provider: AiProvider::ClaudeCli,
            timeout_secs: 120,
            claude_cli: ClaudeCliConfig::default(),
            anthropic: AnthropicConfig::default(),
            openai: OpenAiConfig::default(),
            commit: AiCommitConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum AiProvider {
    /// The Claude Code CLI (`claude -p`), using the user's Claude Code login.
    ClaudeCli,
    /// The Anthropic API through the official SDK.
    Anthropic,
    /// Any server speaking the OpenAI Chat Completions API (OpenAI, Ollama, LM Studio, ...).
    OpenaiCompatible,
}

impl AiProvider {
    pub const ALL: [AiProvider; 3] = [AiProvider::ClaudeCli, AiProvider::Anthropic, AiProvider::OpenaiCompatible];

    /// The name used in the config file and the settings form.
    pub fn id(self) -> &'static str {
        match self {
            AiProvider::ClaudeCli => "claude-cli",
            AiProvider::Anthropic => "anthropic",
            AiProvider::OpenaiCompatible => "openai-compatible",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id().eq_ignore_ascii_case(s.trim()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ClaudeCliConfig {
    /// Executable name or path.
    pub path: String,
    /// Model alias or name; empty uses the CLI's default.
    pub model: String,
}

impl Default for ClaudeCliConfig {
    fn default() -> Self {
        Self { path: "claude".into(), model: crate::ai::DEFAULT_ALIAS.into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AnthropicConfig {
    pub model: String,
    /// Environment variable holding the key; empty uses the SDK's own lookup
    /// (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, or an `ant auth login` profile).
    pub api_key_env: String,
    /// Command whose standard output is the key (e.g. a password manager CLI).
    pub api_key_cmd: String,
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        // An alias: resolved to the newest matching model when a request is made.
        Self { model: crate::ai::DEFAULT_ALIAS.into(), api_key_env: String::new(), api_key_cmd: String::new() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OpenAiConfig {
    /// Base URL up to and including the version segment, e.g. `http://localhost:11434/v1`.
    pub base_url: String,
    pub model: String,
    /// Environment variable holding the key; a server without auth (Ollama) needs none.
    pub api_key_env: String,
    pub api_key_cmd: String,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".into(),
            model: String::new(),
            api_key_env: "OPENAI_API_KEY".into(),
            api_key_cmd: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AiCommitConfig {
    /// Extra instructions appended to the prompt, e.g. "Use Conventional Commits".
    pub instructions: String,
    /// Staged diff sent to the model is cut (at file boundaries) beyond this many bytes.
    pub max_diff_bytes: usize,
}

impl Default for AiCommitConfig {
    fn default() -> Self {
        Self { instructions: String::new(), max_diff_bytes: 200_000 }
    }
}

pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("GIT_TUI_CONFIG") {
        return PathBuf::from(p);
    }
    directories::BaseDirs::new()
        .map(|d| d.config_dir().join("git-tui"))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("config.toml")
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("invalid config file {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Write atomically: a crash mid-save never leaves a truncated registry.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_without_ai_section_loads_defaults() {
        let cfg: Config = toml::from_str("[ui]\nshow_repos = false\n").unwrap();
        assert_eq!(cfg.ai, AiConfig::default());
        assert_eq!(cfg.ai.provider, AiProvider::ClaudeCli);
    }

    #[test]
    fn ai_section_round_trips() {
        let mut cfg = Config::default();
        cfg.ai.provider = AiProvider::OpenaiCompatible;
        cfg.ai.openai.model = "llama3".into();
        cfg.ai.commit.instructions = "Use Conventional Commits".into();
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert!(text.contains("provider = \"openai-compatible\""), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.ai, cfg.ai);
        // Partial sections fill in the rest.
        let cfg: Config = toml::from_str("[ai.anthropic]\napi_key_env = \"MY_KEY\"\n").unwrap();
        assert_eq!(cfg.ai.anthropic.model, "haiku");
        assert_eq!(cfg.ai.claude_cli.model, "haiku");
        assert_eq!(cfg.ai.anthropic.api_key_env, "MY_KEY");
    }

    #[test]
    fn auto_fetch_defaults_and_limits() {
        let cfg: Config = toml::from_str("[ui]\nshow_repos = false\n").unwrap();
        assert_eq!(cfg.auto_fetch, AutoFetchConfig { interval_minutes: 5, parallel: 1 });
        let cfg: Config = toml::from_str("[auto_fetch]\ninterval_minutes = 0\n").unwrap();
        assert_eq!((cfg.auto_fetch.interval(), cfg.auto_fetch.parallel), (None, 1));
        let huge = AutoFetchConfig { interval_minutes: u64::MAX, parallel: 1 };
        assert_eq!(huge.interval().unwrap().as_secs(), 7 * 24 * 3600);
    }

    #[test]
    fn provider_parse() {
        assert_eq!(AiProvider::parse(" Anthropic "), Some(AiProvider::Anthropic));
        assert_eq!(AiProvider::parse("gpt"), None);
    }
}
