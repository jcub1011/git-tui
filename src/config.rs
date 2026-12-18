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
    /// Height of the diff pane as a percentage of the main area.
    pub diff_height_pct: u16,
    pub show_repos: bool,
    pub show_refs: bool,
    /// Graph shows every branch (true) or only HEAD's history (false).
    pub all_branches: bool,
    pub collapsed_groups: Vec<String>,
    pub collapsed_ref_sections: Vec<String>,
    pub last_clone_parent: Option<PathBuf>,
    pub last_repo: Option<PathBuf>,
    /// Azure DevOps organizations browsed for repos, most recent first.
    pub azure_orgs: Vec<String>,
    pub history: HistoryColumns,
    /// Branch name patterns (`*` matches anything) listed first in the branch trees, in this
    /// order. A pattern like `release/*` also lifts the `release` folder.
    pub priority_branches: Vec<String>,
    /// Show a tooltip after the mouse rests on something.
    pub tooltips: bool,
}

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
            diff_height_pct: 50,
            show_repos: true,
            show_refs: true,
            all_branches: true,
            collapsed_groups: Vec::new(),
            collapsed_ref_sections: vec!["Tags".into()],
            last_clone_parent: None,
            last_repo: None,
            azure_orgs: Vec::new(),
            history: HistoryColumns::default(),
            priority_branches: crate::app::branch_tree::default_priority(),
            tooltips: true,
        }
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
