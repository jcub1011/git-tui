//! The set of repos the user has registered, and the grouped tree shown in the Repos pane.

pub mod import;
pub mod registry;
pub mod tree;
pub mod url;

use std::path::PathBuf;

use crate::git::read::RepoSummary;
use url::RemoteKey;

#[derive(Debug, Clone)]
pub struct RepoEntry {
    pub path: PathBuf,
    /// User-chosen display name; the folder name is used when unset.
    pub alias: Option<String>,
    pub remote: Option<RemoteKey>,
    pub missing: bool,
    pub summary: Option<RepoSummary>,
    /// Error from the last summary refresh, if any.
    pub error: Option<String>,
}

impl RepoEntry {
    /// An entry for a registered repo. With a cache entry its remote and badge come from the
    /// cache (the summary sweep corrects them); without one the remote is read synchronously
    /// so the tree is grouped from the first frame.
    pub fn from_config(r: &crate::config::RepoConfig, cached: Option<&crate::cache::IndexEntry>) -> Self {
        match cached {
            Some(c) => Self {
                path: r.path.clone(),
                alias: r.alias.clone(),
                remote: c.remote.clone(),
                missing: !r.path.exists(),
                summary: c.summary.clone(),
                error: None,
            },
            None => Self { alias: r.alias.clone(), ..Self::load(r.path.clone()) },
        }
    }

    /// Set the remote from its URL. Returns whether it changed (the tree must be rebuilt).
    pub fn set_remote_url(&mut self, url: Option<&str>) -> bool {
        let remote = url.and_then(url::normalize);
        let changed = remote != self.remote;
        self.remote = remote;
        changed
    }

    pub fn load(path: PathBuf) -> Self {
        let missing = !path.exists();
        let remote = if missing {
            None
        } else {
            crate::git::read::open(&path)
                .ok()
                .and_then(|r| crate::git::read::primary_remote_url(&r))
                .and_then(|u| url::normalize(&u))
        };
        Self { path, alias: None, remote, missing, summary: None, error: None }
    }

    pub fn folder_name(&self) -> String {
        self.path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// The name shown in the UI: the alias if one is set, else the folder name.
    pub fn display_name(&self) -> String {
        self.alias.clone().unwrap_or_else(|| self.folder_name())
    }

    pub fn group_key(&self) -> String {
        self.remote.as_ref().map(|r| r.key.clone()).unwrap_or_default()
    }
}
