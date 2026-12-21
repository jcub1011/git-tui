//! Registry operations: add, remove, and delete-from-disk.
//!
//! "Remove" only forgets a repo; "delete" removes its folder from disk. Deletion is the only
//! destructive operation here and is always preceded by a typed confirmation in the UI.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::config::{Config, RepoConfig};

/// Absolute path without Windows' `\\?\` verbatim prefix, for display and comparison.
pub fn normalize_path(p: &Path) -> PathBuf {
    let abs = std::fs::canonicalize(p).unwrap_or_else(|_| {
        if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(p) }
    });
    let s = abs.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        abs
    }
}

/// The form of `p` that path comparisons use: forward slashes, no trailing slash, and
/// lowercase on Windows. Two paths are the same repo exactly when their keys are equal.
pub fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

pub fn contains(cfg: &Config, path: &Path) -> bool {
    let path = normalize_path(path);
    cfg.repos.iter().any(|r| same_path(&r.path, &path))
}

/// Register a repository. Returns `Ok(false)` if it was already registered.
pub fn add(cfg: &mut Config, path: &Path) -> Result<bool> {
    let path = normalize_path(path);
    // Use the working-tree root even if a subfolder was chosen.
    let repo = git2::Repository::open(&path).with_context(|| format!("{} is not a git repository", path.display()))?;
    let root = match repo.workdir() {
        Some(w) => normalize_path(w),
        None => bail!("{} is a bare repository; only repositories with a working tree can be added", path.display()),
    };
    if contains(cfg, &root) {
        return Ok(false);
    }
    cfg.repos.push(RepoConfig::new(root));
    Ok(true)
}

pub fn remove(cfg: &mut Config, path: &Path) -> bool {
    let before = cfg.repos.len();
    let norm = normalize_path(path);
    cfg.repos.retain(|r| !same_path(&r.path, path) && !same_path(&r.path, &norm));
    cfg.repos.len() != before
}

pub fn relocate(cfg: &mut Config, old: &Path, new: &Path) -> Result<()> {
    let new = normalize_path(new);
    git2::Repository::open(&new).with_context(|| format!("{} is not a git repository", new.display()))?;
    for r in &mut cfg.repos {
        if same_path(&r.path, old) {
            r.path = new.clone();
        }
    }
    Ok(())
}

/// Delete a working tree folder from disk. Git marks object files read-only, which makes a
/// plain `remove_dir_all` fail on Windows, so attributes are cleared first.
pub fn delete_from_disk(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    // Refuse anything that looks like a filesystem root or a home folder.
    let comps = path.components().count();
    if comps < 3 {
        bail!("refusing to delete {}: path is too short to be a repository folder", path.display());
    }
    if let Some(home) = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf())
        && same_path(&home, path)
    {
        bail!("refusing to delete the home directory");
    }
    // Handles from the just-closed view (file watcher, history stream, background status
    // reads) are released asynchronously, and Windows refuses to delete open files, so retry
    // briefly before giving up.
    let mut last_err = None;
    for attempt in 0..12 {
        clear_readonly(path);
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(_) if !path.exists() => return Ok(()),
            Err(e) => last_err = Some(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(100 + attempt * 50));
    }
    Err(last_err.expect("at least one attempt")).with_context(|| format!("deleting {}", path.display()))
}

fn clear_readonly(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            clear_readonly(&p);
        } else if let Ok(meta) = e.metadata() {
            let mut perms = meta.permissions();
            if perms.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = std::fs::set_permissions(&p, perms);
            }
        }
    }
}

/// Suggest a free folder name under `parent`: `name`, then `name-2`, `name-3`, ...
pub fn free_folder_name(parent: &Path, name: &str) -> String {
    if !parent.join(name).exists() {
        return name.to_string();
    }
    (2..).map(|i| format!("{name}-{i}")).find(|n| !parent.join(n).exists()).expect("unbounded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_name_skips_existing() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("repo")).unwrap();
        std::fs::create_dir(t.path().join("repo-2")).unwrap();
        assert_eq!(free_folder_name(t.path(), "repo"), "repo-3");
        assert_eq!(free_folder_name(t.path(), "other"), "other");
    }

    #[test]
    fn same_path_ignores_separators_and_trailing_slash() {
        assert!(same_path(Path::new("C:/a/b/"), Path::new(r"C:\a\b")));
    }
}
