//! Git access: `read` uses libgit2 in-process for queries; `log` streams history from `git log`
//! (much faster than libgit2's topological walk on large repos); `ops` builds CLI invocations
//! for every mutation, executed by `cli`.

pub mod cli;
pub mod graph;
pub mod identity;
pub mod log;
pub mod oid_serde;
pub mod ops;
pub mod patch;
pub mod read;
