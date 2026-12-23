//! Commit message generation: gathers the staged changes and recent history, asks the configured
//! backend for a message, and cleans up the answer.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use super::Completion;
use crate::config::AiConfig;
use crate::git::cli::{self, GitCmd};

/// What the user asked for.
#[derive(Debug, Clone)]
pub struct CommitRequest {
    pub repo: PathBuf,
    /// Write the message for `git commit --amend`: the diff covers the whole amended commit.
    pub amend: bool,
    /// Text already in the message box, used as guidance.
    pub hint: String,
}

/// A generated message plus anything the user should know about how it was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generated {
    pub message: String,
    pub note: Option<String>,
}

/// Everything sent to the model about the change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeContext {
    pub branch: Option<String>,
    pub recent_subjects: Vec<String>,
    pub stat: String,
    pub diff: String,
    /// Set when the diff was cut to fit `max_diff_bytes`.
    pub truncated: Option<String>,
}

const SYSTEM: &str = "\
You write git commit messages. Your whole reply is used verbatim as the commit message, so it \
must be the commit message and nothing else: no preamble, quotes, code fences, headings, or \
notes.\n\
\n\
The reader is a developer going through the history months from now. They can open the diff, \
so do not retell it. Tell them what the diff does not: what problem this solves or what it \
makes possible, and anything surprising about how.\n\
\n\
Before writing, work out the one main point of the change. Most of the diff (helpers, wiring, \
tests, docs, renames) only supports that point and should not be mentioned.\n\
\n\
Subject: name the main point, as specifically as fits. Imperative mood (\"Add\", \"Fix\", not \
\"Added\"), at most 72 characters, no trailing period. Prefer the effect over the mechanism: \
\"Fix crash when opening an empty repo\", not \"Add length check to load_repo\". Follow the \
prefixes and capitalization of the recent commit subjects when they show a clear convention.\n\
\n\
Body: separate it from the subject with a blank line and wrap it at 72 columns.\n\
- Leave it out when the subject says enough, as with typo fixes, version bumps, and simple \
renames.\n\
- Otherwise write one short paragraph of one to four sentences. Start with the reason: the \
previous behavior and why it was a problem, or the need being met. Then give the approach only \
if it is not obvious.\n\
- Add a second short paragraph only for something the reader needs and could easily miss: a \
breaking change, a deliberate limitation, or a non-obvious design choice.\n\
- A larger diff does not need a longer body. Do not list every behavior, setting, key, \
function, or file, and do not mention tests unless they are the point. Use bullets only when \
the commit holds several unrelated changes.\n\
\n\
Reason: take it from the author's notes first, then from code comments, the branch name, and \
what the old code did wrong. You may state a problem or benefit that this evidence clearly \
implies. If it does not, leave the reason out and briefly state the effect; never invent \
incidents, users, or measurements, and avoid filler such as \"improves maintainability\" or \"for \
a better experience\".\n\
\n\
Example of a body that retells the diff (bad):\n\
Add a retry_count field and a backoff helper. fetch() now loops up to\n\
three times and sleeps between attempts. Timeouts are retried and other\n\
errors are returned. Add tests for the retry loop.\n\
\n\
The same change, written well:\n\
Retry fetches that time out\n\
\n\
A single dropped connection failed the whole sync, and the only way to\n\
recover was to start it again. Other errors still fail at once, since\n\
retrying a bad credential could lock the account.\n\
\n\
The example shows style only; never reuse its content.\n\
\n\
A commit message is not a code review. Do not judge the code, point out bugs, risks, or \
missing pieces, suggest follow-up work, ask questions, or address the reader.";

/// Gather context, call the backend, and clean up the answer. Blocks; run on a worker thread.
pub fn generate(cfg: &AiConfig, req: &CommitRequest) -> Result<Generated> {
    let ctx = gather(&req.repo, req.amend, cfg.commit.max_diff_bytes)?;
    let completion = build_prompt(&ctx, &req.hint, &cfg.commit.instructions, req.amend);
    let answer = super::backend_from(cfg, &req.repo).complete(&completion)?;
    let (message, stripped) = strip_commentary(&clean_message(&answer));
    if message.is_empty() {
        bail!("the model returned an empty message");
    }
    let note = match (ctx.truncated, stripped) {
        (Some(t), true) => Some(format!("{t}. Removed review comments the model added")),
        (Some(t), false) => Some(t),
        (None, true) => Some("Removed review comments the model added".to_string()),
        (None, false) => None,
    };
    Ok(Generated { message, note })
}

fn git(repo: &Path, args: &[&str]) -> Result<cli::CmdOutput> {
    cli::run(&GitCmd::new(repo, args.iter().copied()))
}

fn git_ok(repo: &Path, args: &[&str]) -> Option<String> {
    git(repo, args).ok().filter(|o| o.success).map(|o| o.stdout)
}

/// Read the staged change (or, when amending, the whole commit as it will be) and recent history.
pub fn gather(repo: &Path, amend: bool, max_diff_bytes: usize) -> Result<ChangeContext> {
    // When amending, diff the index against HEAD's parent (or the empty tree for a root commit).
    let base = if amend {
        match git_ok(repo, &["rev-parse", "--verify", "-q", "HEAD^"]) {
            Some(p) => Some(p.trim().to_string()),
            None => {
                let empty = git(repo, &["hash-object", "-t", "tree", "--stdin"])?;
                Some(empty.stdout.trim().to_string())
            }
        }
    } else {
        None
    };
    let mut diff_args = vec!["diff", "--cached", "--no-ext-diff", "--no-color", "-M"];
    if let Some(b) = &base {
        diff_args.push(b);
    }
    let out = git(repo, &diff_args)?;
    if !out.success {
        bail!("git diff failed: {}", out.stderr.trim());
    }
    if out.stdout.trim().is_empty() {
        bail!(if amend { "The amended commit would have no changes" } else { "Nothing is staged" });
    }
    let (diff, truncated) = cap_diff(&out.stdout, max_diff_bytes);
    let mut stat_args = diff_args.clone();
    stat_args.insert(2, "--stat=100");
    let stat = git_ok(repo, &stat_args).unwrap_or_default();

    let skip = if amend { "--skip=1" } else { "--skip=0" };
    let recent_subjects = git_ok(repo, &["log", "-n", "10", skip, "--format=%s"])
        .map(|s| s.lines().map(str::to_string).filter(|l| !l.trim().is_empty()).collect())
        .unwrap_or_default();
    let branch = git_ok(repo, &["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());
    Ok(ChangeContext { branch, recent_subjects, stat: stat.trim_end().to_string(), diff, truncated })
}

/// Keep whole per-file sections of `diff` while they fit in `max` bytes. The first file is always
/// kept (cut at `max` if it alone is larger) so the model sees some code. Returns a note when
/// anything was left out.
pub fn cap_diff(diff: &str, max: usize) -> (String, Option<String>) {
    if diff.len() <= max {
        return (diff.to_string(), None);
    }
    let sections = split_files(diff);
    let total = sections.len();
    let mut out = String::new();
    let mut kept = 0;
    for s in &sections {
        if out.len() + s.len() > max {
            break;
        }
        out.push_str(s);
        kept += 1;
    }
    let note = if kept == 0 {
        let mut cut = max.min(sections[0].len());
        while !sections[0].is_char_boundary(cut) {
            cut -= 1;
        }
        out.push_str(&sections[0][..cut]);
        if total > 1 {
            format!("Diff truncated: only part of 1 of {total} files was sent")
        } else {
            "Diff truncated: only part of the file was sent".to_string()
        }
    } else {
        format!("Diff truncated: {kept} of {total} files sent in full")
    };
    (out, Some(note))
}

/// Split a unified diff into per-file sections (each starting at `diff --git`).
fn split_files(diff: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = Vec::new();
    let mut pos = 0;
    for line in diff.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(pos);
        }
        pos += line.len();
    }
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    let mut out = Vec::new();
    for (i, &s) in starts.iter().enumerate() {
        let e = starts.get(i + 1).copied().unwrap_or(diff.len());
        if e > s {
            out.push(&diff[s..e]);
        }
    }
    out
}

pub fn build_prompt(ctx: &ChangeContext, hint: &str, instructions: &str, amend: bool) -> Completion {
    let mut system = SYSTEM.to_string();
    if !instructions.trim().is_empty() {
        system.push_str("\n\nAdditional instructions from the user:\n");
        system.push_str(instructions.trim());
    }

    let mut u = String::new();
    if amend {
        u.push_str(
            "This message replaces the message of the commit being amended. The diff below is the whole \
             commit as it will be after amending.\n\n",
        );
    }
    if let Some(b) = &ctx.branch {
        u.push_str(&format!("Branch: {b}\n\n"));
    }
    if !ctx.recent_subjects.is_empty() {
        u.push_str("Recent commit subjects (newest first):\n");
        for s in &ctx.recent_subjects {
            u.push_str(&format!("- {s}\n"));
        }
        u.push('\n');
    }
    if !hint.trim().is_empty() {
        u.push_str("The author's notes for this commit. Use them as guidance; they may be a draft:\n<notes>\n");
        u.push_str(hint.trim());
        u.push_str("\n</notes>\n\n");
    }
    if !ctx.stat.is_empty() {
        u.push_str("Files changed:\n");
        u.push_str(&ctx.stat);
        u.push_str("\n\n");
    }
    match &ctx.truncated {
        Some(note) => u.push_str(&format!("Staged diff ({note}; the file list above is complete):\n")),
        None => u.push_str("Staged diff:\n"),
    }
    u.push_str("<diff>\n");
    u.push_str(&ctx.diff);
    if !ctx.diff.ends_with('\n') {
        u.push('\n');
    }
    u.push_str("</diff>\n\n");
    u.push_str(
        "Write the commit message for this change now. Lead with why the change matters, not a walkthrough of \
         the diff, and keep it short. Reply with only the commit message; do not review it or suggest changes.\n",
    );

    Completion { system, user: u, max_tokens: 16_000 }
}

/// Remove wrapping the model sometimes adds despite instructions: code fences, quotes, and a
/// "Commit message:" label. Trailing whitespace on each line is dropped.
pub fn clean_message(answer: &str) -> String {
    let mut s = answer.trim().to_string();
    if s.starts_with("```") && s.ends_with("```") && s.len() >= 6 {
        let inner = &s[3..s.len() - 3];
        // Drop an info string such as ```text on the opening fence line.
        let inner = match inner.split_once('\n') {
            Some((first, rest)) if !first.trim().contains(' ') => rest,
            _ => inner,
        };
        s = inner.trim().to_string();
    }
    for (open, close) in [('"', '"'), ('\'', '\''), ('`', '`')] {
        if s.len() >= 2 && s.starts_with(open) && s.ends_with(close) && !s[1..s.len() - 1].contains(close) {
            s = s[1..s.len() - 1].trim().to_string();
        }
    }
    let first = s.lines().next().unwrap_or_default();
    let lower = first.to_ascii_lowercase();
    for label in ["commit message:", "subject:"] {
        if lower.starts_with(label) {
            let rest = first[label.len()..].trim();
            let tail = s.split_once('\n').map(|(_, t)| t).unwrap_or("");
            s = if rest.is_empty() { tail.trim_start_matches('\n').to_string() } else { format!("{rest}\n{tail}") };
            break;
        }
    }
    s.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// Openings of paragraphs that review the code or talk to the reader instead of describing the change.
const COMMENTARY: &[&str] = &[
    "note:",
    "notes:",
    "nb:",
    "n.b.",
    "suggestion",
    "recommendation",
    "recommend",
    "consider ",
    "you may want",
    "you might want",
    "you should",
    "you could",
    "you may also",
    "it would be",
    "it may be worth",
    "it might be worth",
    "it may be a good",
    "it might be a good",
    "todo",
    "warning:",
    "caveat",
    "potential issue",
    "possible issue",
    "potential improvement",
    "possible improvement",
    "improvement:",
    "review:",
    "code review",
    "next steps",
    "one thing to",
    "be aware",
    "keep in mind",
];

/// Drop body paragraphs that review the code or advise the reader, and anything after a `---`
/// separator (models put remarks there). The subject line is never dropped. Returns whether
/// anything was removed.
pub fn strip_commentary(message: &str) -> (String, bool) {
    let mut lines: Vec<&str> = message.lines().collect();
    let mut removed = false;
    if let Some(cut) = lines.iter().skip(1).position(|l| {
        let t = l.trim();
        t.len() >= 3 && t.chars().all(|c| c == '-' || c == '*' || c == '_')
    }) {
        lines.truncate(cut + 1);
        removed = true;
    }
    let mut paragraphs: Vec<Vec<&str>> = Vec::new();
    for l in lines {
        if l.trim().is_empty() {
            if paragraphs.last().is_some_and(|p| !p.is_empty()) {
                paragraphs.push(Vec::new());
            }
        } else {
            if paragraphs.is_empty() {
                paragraphs.push(Vec::new());
            }
            paragraphs.last_mut().expect("pushed").push(l);
        }
    }
    let kept: Vec<String> = paragraphs
        .into_iter()
        .filter(|p| !p.is_empty())
        .enumerate()
        .filter(|(i, p)| {
            if *i == 0 {
                return true;
            }
            let first = p[0].trim().trim_start_matches(['-', '*', '•', '>', ' ']).to_lowercase();
            let first = first.trim_start_matches(['*', '_']);
            let advice = COMMENTARY.iter().any(|m| first.starts_with(m));
            removed |= advice;
            !advice
        })
        .map(|(_, p)| p.join("\n"))
        .collect();
    (kept.join("\n\n").trim().to_string(), removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_review_comments() {
        let msg = "Add retry to fetch\n\nRetries the fetch up to three times.\n\nNote: consider adding tests for the retry path.\n\nYou may want to make the count configurable.";
        assert_eq!(
            strip_commentary(msg),
            ("Add retry to fetch\n\nRetries the fetch up to three times.".to_string(), true)
        );
        let msg = "Add X\n\nBody.\n\n---\nThis looks good, but the error handling could be improved.";
        assert_eq!(strip_commentary(msg), ("Add X\n\nBody.".to_string(), true));
        let msg = "Add X\n\n**Suggestion:** split this function.";
        assert_eq!(strip_commentary(msg), ("Add X".to_string(), true));
        // Ordinary descriptions are untouched, including bullet lists.
        let msg = "Fix login\n\n- Check the token expiry\n- Refresh before retrying";
        assert_eq!(strip_commentary(msg), (msg.to_string(), false));
    }

    #[test]
    fn prompt_forbids_review() {
        let c = build_prompt(&ChangeContext::default(), "", "", false);
        assert!(c.system.contains("not a code review"));
        assert!(c.user.trim_end().ends_with("do not review it or suggest changes."));
    }

    #[test]
    fn prompt_asks_for_reason_not_summary() {
        let c = build_prompt(&ChangeContext::default(), "", "", false);
        assert!(c.system.contains("do not retell it"));
        assert!(c.user.contains("Lead with why"));
    }

    fn file(name: &str, body_len: usize) -> String {
        format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -1 +1 @@\n+{}\n", "x".repeat(body_len))
    }

    #[test]
    fn small_diff_is_untouched() {
        let d = file("a", 10);
        assert_eq!(cap_diff(&d, 10_000), (d.clone(), None));
    }

    #[test]
    fn large_diff_keeps_whole_files() {
        let d = format!("{}{}{}", file("a", 50), file("b", 50), file("c", 500));
        let (out, note) = cap_diff(&d, 300);
        assert!(out.contains("a/a") && out.contains("a/b") && !out.contains("a/c"));
        assert_eq!(note.as_deref(), Some("Diff truncated: 2 of 3 files sent in full"));
    }

    #[test]
    fn oversized_first_file_is_cut() {
        let d = format!("{}{}", file("a", 1000), file("b", 10));
        let (out, note) = cap_diff(&d, 100);
        assert_eq!(out.len(), 100);
        assert!(note.unwrap().contains("part of 1 of 2"));
    }

    #[test]
    fn prompt_includes_context_and_hint() {
        let ctx = ChangeContext {
            branch: Some("feature/x".into()),
            recent_subjects: vec!["Add Y".into()],
            stat: " a | 1 +".into(),
            diff: "diff --git a/a b/a\n".into(),
            truncated: Some("Diff truncated: 1 of 2 files sent in full".into()),
        };
        let c = build_prompt(&ctx, "fix login", "Use Conventional Commits", true);
        assert!(c.system.contains("Use Conventional Commits"));
        for needle in
            ["Branch: feature/x", "- Add Y", "<notes>\nfix login\n</notes>", " a | 1 +", "truncated", "amended"]
        {
            assert!(c.user.contains(needle), "missing {needle:?} in\n{}", c.user);
        }
        let c = build_prompt(&ctx, "  ", "", false);
        assert!(!c.user.contains("<notes>") && !c.user.contains("amended") && !c.system.contains("Additional"));
    }

    #[test]
    fn cleans_wrapping() {
        assert_eq!(clean_message("```\nAdd X\n\nBody  \n```"), "Add X\n\nBody");
        assert_eq!(clean_message("```text\nAdd X\n```"), "Add X");
        assert_eq!(clean_message("\"Add X\""), "Add X");
        assert_eq!(clean_message("Commit message:\n\nAdd X\n\nBody"), "Add X\n\nBody");
        assert_eq!(clean_message("Commit message: Add X"), "Add X");
        assert_eq!(clean_message("Add \"quoted\" thing"), "Add \"quoted\" thing");
    }
}
