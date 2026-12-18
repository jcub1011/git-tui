//! Arranges branch names into a folder tree (`feature/a`, `feature/b` → `feature` ▸ `a`, `b`),
//! with priority branches (main, master, release/*, …) ahead of everything else.

/// One row of a branch tree, in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// A folder: its full path (`feature/ui`), depth, and how many branches are inside.
    Folder { path: String, depth: u8, count: usize },
    /// A branch: the caller's index for it, and its depth.
    Leaf { index: usize, depth: u8 },
}

/// Build the tree for `names` (caller index, full branch name). Folders for which
/// `is_collapsed(path)` is true list no children.
pub fn build(names: &[(usize, &str)], priority: &[String], is_collapsed: &dyn Fn(&str) -> bool) -> Vec<Node> {
    let mut out = Vec::new();
    level(names, "", 0, priority, is_collapsed, &mut out);
    out
}

fn level(
    names: &[(usize, &str)],
    prefix: &str,
    depth: u8,
    priority: &[String],
    is_collapsed: &dyn Fn(&str) -> bool,
    out: &mut Vec<Node>,
) {
    // Children of this level: leaves, and folders (by first path segment) with their members.
    let mut leaves: Vec<(usize, &str)> = Vec::new();
    let mut folders: Vec<(String, Vec<(usize, &str)>)> = Vec::new();
    for &(i, full) in names {
        let rest = &full[prefix.len()..];
        match rest.split_once('/') {
            Some((seg, _)) if !seg.is_empty() => {
                let path = format!("{prefix}{seg}");
                match folders.iter_mut().find(|(p, _)| *p == path) {
                    Some((_, m)) => m.push((i, full)),
                    None => folders.push((path, vec![(i, full)])),
                }
            }
            _ => leaves.push((i, full)),
        }
    }

    enum Child<'a> {
        Folder(String, Vec<(usize, &'a str)>),
        Leaf(usize),
    }
    /// (priority rank, 0 = folder / 1 = branch, natural sort key, the child)
    type Sorted<'a> = (usize, u8, Vec<(u8, u64, String)>, Child<'a>);
    let mut children: Vec<Sorted> = Vec::new();
    for (path, members) in folders {
        let rank = rank_of(priority, |p| folder_matches(p, &path));
        children.push((rank, 0, natural_key(&path), Child::Folder(path, members)));
    }
    for (i, full) in leaves {
        let rank = rank_of(priority, |p| glob_match(p, full));
        children.push((rank, 1, natural_key(full), Child::Leaf(i)));
    }
    // Priority order first; then folders before branches; then natural name order.
    children.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));

    for (_, _, _, child) in children {
        match child {
            Child::Leaf(index) => out.push(Node::Leaf { index, depth }),
            Child::Folder(path, members) => {
                out.push(Node::Folder { path: path.clone(), depth, count: members.len() });
                if !is_collapsed(&path) {
                    level(&members, &format!("{path}/"), depth + 1, priority, is_collapsed, out);
                }
            }
        }
    }
}

/// Index of the first matching priority pattern, or `usize::MAX`.
fn rank_of(priority: &[String], matches: impl Fn(&str) -> bool) -> usize {
    priority.iter().position(|p| matches(p.trim())).unwrap_or(usize::MAX)
}

/// A folder ranks with a pattern that names it (`release`, `rel*`) or reaches into it
/// (`release/*`, `develop/v2*`).
fn folder_matches(pattern: &str, folder: &str) -> bool {
    glob_match(pattern, folder)
        || pattern.len() > folder.len()
            && pattern[..folder.len()].eq_ignore_ascii_case(folder)
            && pattern.as_bytes()[folder.len()] == b'/'
}

/// Case-insensitive match where `*` matches any run of characters (including `/`).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Sort key that orders embedded numbers numerically (`release/2.10` after `release/2.9`).
fn natural_key(s: &str) -> Vec<(u8, u64, String)> {
    let mut out = Vec::new();
    let (mut num, mut txt) = (String::new(), String::new());
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            if !txt.is_empty() {
                out.push((1, 0, std::mem::take(&mut txt).to_lowercase()));
            }
            num.push(ch);
        } else {
            if !num.is_empty() {
                out.push((0, std::mem::take(&mut num).parse().unwrap_or(u64::MAX), String::new()));
            }
            txt.push(ch);
        }
    }
    if !num.is_empty() {
        out.push((0, num.parse().unwrap_or(u64::MAX), String::new()));
    }
    if !txt.is_empty() {
        out.push((1, 0, txt.to_lowercase()));
    }
    out
}

/// The label shown for a branch in the tree: the part after its folder.
pub fn leaf_label(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

pub fn default_priority() -> Vec<String> {
    ["main", "master", "develop", "develop/*", "release", "release/*"].into_iter().map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(names: &[&str], priority: &[&str], collapsed: &[&str]) -> Vec<String> {
        let list: Vec<(usize, &str)> = names.iter().copied().enumerate().collect();
        let pri: Vec<String> = priority.iter().map(|s| s.to_string()).collect();
        let is_collapsed = |p: &str| collapsed.contains(&p);
        build(&list, &pri, &is_collapsed)
            .into_iter()
            .map(|n| match n {
                Node::Folder { path, depth, count } => {
                    format!("{}{}/ ({count})", "  ".repeat(depth as usize), leaf_label(&path))
                }
                Node::Leaf { index, depth } => format!("{}{}", "  ".repeat(depth as usize), leaf_label(names[index])),
            })
            .collect()
    }

    #[test]
    fn groups_by_folder_with_priority_first() {
        let names = [
            "feature/login",
            "bugfix/crash",
            "master",
            "zeta",
            "release/2.10",
            "release/2.9",
            "feature/ui/menu",
            "develop/next",
            "alpha",
            "feature/api",
        ];
        let priority: Vec<String> = default_priority();
        let priority: Vec<&str> = priority.iter().map(String::as_str).collect();
        assert_eq!(
            render(&names, &priority, &[]),
            vec![
                "master",
                "develop/ (1)",
                "  next",
                "release/ (2)",
                "  2.9",
                "  2.10",
                "bugfix/ (1)",
                "  crash",
                "feature/ (3)",
                "  ui/ (1)",
                "    menu",
                "  api",
                "  login",
                "alpha",
                "zeta",
            ]
        );
    }

    #[test]
    fn custom_priority_order_and_collapsed_folders() {
        let names = ["main", "rel/1.0", "dev", "hotfix/x", "feature/a"];
        assert_eq!(
            render(&names, &["dev", "rel/*", "main"], &["feature"]),
            vec!["dev", "rel/ (1)", "  1.0", "main", "feature/ (1)", "hotfix/ (1)", "  x"]
        );
    }

    #[test]
    fn globs() {
        assert!(glob_match("release/*", "release/2.0"));
        assert!(glob_match("Release/*", "release/2.0"));
        assert!(!glob_match("release/*", "release"));
        assert!(glob_match("*hotfix*", "team/hotfix-12"));
        assert!(glob_match("master", "master"));
        assert!(!glob_match("master", "master2"));
        assert!(folder_matches("develop/*", "develop"));
        assert!(!folder_matches("develop/*", "dev"));
        assert!(folder_matches("rel*", "release"));
    }
}
