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
    /// Terminal input could not be read, repeatedly; the main loop ends the app with this.
    InputFailed(String),
    Job(JobMsg),
    /// Something changed on disk in the watched repo.
    FsChanged(PathBuf),
}

pub enum JobMsg {
    /// A repo's tree badge and primary remote URL.
    Summary {
        path: PathBuf,
        result: Result<(RepoSummary, Option<String>), String>,
    },
    /// Every registered repo has been summarized.
    SummarySweepDone,
    Refs {
        epoch: u64,
        result: Result<RefsData, String>,
    },
    Status {
        epoch: u64,
        /// Which refresh this answers (see `RepoView::refresh_seq`).
        seq: u64,
        result: Result<StatusData, String>,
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
    /// The models a provider offers, for the AI Settings model dropdown.
    AiModels {
        key: crate::ai::ModelsKey,
        result: Result<Vec<String>, String>,
    },
    /// A generated commit message (see `RepoView::ai_gen`).
    AiCommitMessage {
        epoch: u64,
        ai_gen: u64,
        result: Result<crate::ai::commit::Generated, String>,
    },
    /// A background fetch ended; the error is git's output.
    AutoFetched {
        path: PathBuf,
        result: Result<(), String>,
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
