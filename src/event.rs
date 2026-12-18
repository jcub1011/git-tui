//! Everything the main loop reacts to arrives on one channel as an [`AppEvent`].

use std::path::PathBuf;

use git2::Oid;
use ratatui::crossterm::event::Event;

use crate::git::cli::OutLine;
use crate::git::read::{CommitDetail, CommitRow, FileDiff, RefsData, RepoSummary, StatusData};

// Events are few and short-lived; boxing the larger variants would not save anything.
#[allow(clippy::large_enum_variant)]
pub enum AppEvent {
    Input(Event),
    Job(JobMsg),
    /// Something changed on disk in the watched repo.
    FsChanged(PathBuf),
}

pub enum JobMsg {
    Summary {
        path: PathBuf,
        result: Result<RepoSummary, String>,
    },
    Refreshed {
        epoch: u64,
        refs: Result<RefsData, String>,
        status: Result<StatusData, String>,
    },
    Log {
        epoch: u64,
        log_gen: u64,
        skip: usize,
        result: Result<(Vec<CommitRow>, bool), String>,
    },
    Commit {
        epoch: u64,
        oid: Oid,
        result: Result<CommitDetail, String>,
    },
    Diff {
        epoch: u64,
        diff_gen: u64,
        result: Result<FileDiff, String>,
    },
    AmendMessage {
        epoch: u64,
        message: String,
    },
    OpOutput {
        op_id: u64,
        line: OutLine,
    },
    OpDone {
        op_id: u64,
        success: bool,
        output: String,
    },
    DeleteInfo {
        path: PathBuf,
        warnings: Result<Vec<String>, String>,
        worktree_of: Option<PathBuf>,
    },
    Deleted {
        path: PathBuf,
        result: Result<(), String>,
    },
    ImportScan {
        root: PathBuf,
        repos: Vec<PathBuf>,
    },
    /// The native folder picker closed; `field` of the form titled `form` asked for it.
    FolderPicked {
        form: String,
        field: usize,
        path: Option<PathBuf>,
    },
    AzureRepos {
        org: String,
        result: Result<crate::azure::RepoList, String>,
    },
}
