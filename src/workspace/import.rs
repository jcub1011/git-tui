//! One-time import: find the repositories underneath a folder.

use std::path::{Path, PathBuf};

const SKIP: &[&str] = &["target", "node_modules", ".vs", "bin", "obj", ".git", ".idea", ".vscode"];

pub fn find_repos(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, 0, max_depth, &mut out);
    out.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    out
}

fn walk(dir: &Path, depth: usize, max: usize, out: &mut Vec<PathBuf>) {
    if dir.join(".git").exists() {
        out.push(dir.to_path_buf());
        return;
    }
    if depth >= max {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || SKIP.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
            continue;
        }
        walk(&e.path(), depth + 1, max, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_nested_repos_and_stops_at_repo_roots() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        for p in ["a/.git", "group/b/.git", "group/b/inner/.git", "node_modules/c/.git", "x/y/z/w/.git"] {
            std::fs::create_dir_all(r.join(p)).unwrap();
        }
        let found: Vec<String> =
            find_repos(r, 3).iter().map(|p| p.strip_prefix(r).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(found, vec!["a", "group/b"]);
    }
}
