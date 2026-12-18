//! Flattens registered repos into the rows of the Repos pane: grouped by normalized remote,
//! clones under each group, linked worktrees under each clone.

use std::collections::{BTreeMap, HashSet};

use super::RepoEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRow {
    Group { key: String, name: String, context: String, count: usize, collapsed: bool },
    Clone { entry: usize, depth: u8, single: bool },
    Worktree { entry: usize, wt: usize, depth: u8 },
}

pub const NO_REMOTE_KEY: &str = "";

/// `group_aliases` maps a remote key to the name shown for its group.
pub fn build(
    entries: &[RepoEntry],
    collapsed: &HashSet<String>,
    group_aliases: &BTreeMap<String, String>,
) -> Vec<TreeRow> {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, e) in entries.iter().enumerate() {
        groups.entry(e.group_key()).or_default().push(i);
    }
    for members in groups.values_mut() {
        members.sort_by_key(|&i| (entries[i].display_name().to_lowercase(), entries[i].folder_name().to_lowercase()));
    }

    // Order by the name each group is shown under; "No Remote" goes last.
    let mut ordered: Vec<(bool, String, String, Vec<usize>)> = groups
        .into_iter()
        .map(|(key, members)| {
            let no_remote = key == NO_REMOTE_KEY;
            let shown = if members.len() == 1 && !no_remote {
                entries[members[0]].display_name()
            } else {
                group_name(entries, &members, &key, group_aliases)
            };
            (no_remote, shown.to_lowercase(), key, members)
        })
        .collect();
    ordered.sort();

    let mut rows = Vec::new();
    for (no_remote, _, key, members) in ordered {
        if members.len() == 1 && !no_remote {
            let i = members[0];
            rows.push(TreeRow::Clone { entry: i, depth: 0, single: true });
            push_worktrees(&mut rows, entries, i, 1);
            continue;
        }
        let name = group_name(entries, &members, &key, group_aliases);
        let context = match &entries[members[0]].remote {
            // An aliased group still shows the real repo name, dimmed, alongside org/project.
            Some(r) if group_aliases.contains_key(&key) => format!("{}  {}", r.name, r.context),
            Some(r) => r.context.clone(),
            None => String::new(),
        };
        let is_collapsed = collapsed.contains(&key);
        rows.push(TreeRow::Group { key, name, context, count: members.len(), collapsed: is_collapsed });
        if is_collapsed {
            continue;
        }
        for i in members {
            rows.push(TreeRow::Clone { entry: i, depth: 1, single: false });
            push_worktrees(&mut rows, entries, i, 2);
        }
    }
    rows
}

fn group_name(entries: &[RepoEntry], members: &[usize], key: &str, aliases: &BTreeMap<String, String>) -> String {
    if key == NO_REMOTE_KEY {
        return "No Remote".to_string();
    }
    aliases
        .get(key)
        .cloned()
        .unwrap_or_else(|| entries[members[0]].remote.as_ref().map(|r| r.name.clone()).unwrap_or_default())
}

fn push_worktrees(rows: &mut Vec<TreeRow>, entries: &[RepoEntry], i: usize, depth: u8) {
    if let Some(s) = &entries[i].summary {
        for wt in 0..s.worktrees.len() {
            rows.push(TreeRow::Worktree { entry: i, wt, depth });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::url::normalize;
    use std::path::PathBuf;

    fn entry(path: &str, url: Option<&str>) -> RepoEntry {
        RepoEntry {
            path: PathBuf::from(path),
            alias: None,
            remote: url.and_then(normalize),
            missing: false,
            summary: None,
            error: None,
        }
    }

    #[test]
    fn clones_of_the_same_remote_are_grouped() {
        let entries = vec![
            entry("C:/r/KnockBoxAlt", Some("https://github.com/jcub1011/KnockBox")),
            entry("C:/r/KnockBox", Some("https://github.com/jcub1011/KnockBox.git")),
            entry("C:/r/Alpha", Some("git@github.com:jcub1011/Alpha.git")),
            entry("C:/r/scratch", None),
        ];
        let rows = build(&entries, &HashSet::new(), &BTreeMap::new());
        assert_eq!(
            rows,
            vec![
                TreeRow::Clone { entry: 2, depth: 0, single: true },
                TreeRow::Group {
                    key: "github.com/jcub1011/knockbox".into(),
                    name: "KnockBox".into(),
                    context: "jcub1011".into(),
                    count: 2,
                    collapsed: false
                },
                TreeRow::Clone { entry: 1, depth: 1, single: false },
                TreeRow::Clone { entry: 0, depth: 1, single: false },
                TreeRow::Group {
                    key: "".into(),
                    name: "No Remote".into(),
                    context: "".into(),
                    count: 1,
                    collapsed: false
                },
                TreeRow::Clone { entry: 3, depth: 1, single: false },
            ]
        );
    }

    #[test]
    fn collapsed_groups_hide_children() {
        let entries = vec![entry("C:/a", Some("https://x.com/o/r")), entry("C:/b", Some("https://x.com/o/r"))];
        let collapsed: HashSet<String> = ["x.com/o/r".to_string()].into_iter().collect();
        assert_eq!(build(&entries, &collapsed, &BTreeMap::new()).len(), 1);
    }

    #[test]
    fn aliases_rename_and_reorder_without_changing_grouping() {
        let mut entries = vec![
            entry("C:/r/widget-main", Some("https://x.com/o/Widget")),
            entry("C:/r/widget-2", Some("https://x.com/o/Widget.git")),
            entry("C:/r/Zed", Some("https://x.com/o/Zed")),
        ];
        // Alias the second clone so it sorts first, and alias Zed so it sorts before Widget.
        entries[1].alias = Some("Hotfix Sandbox".into());
        entries[2].alias = Some("Alpha Tools".into());
        let mut aliases = BTreeMap::new();
        aliases.insert("x.com/o/widget".to_string(), "Widget (Prod)".to_string());
        let rows = build(&entries, &HashSet::new(), &aliases);
        assert_eq!(
            rows,
            vec![
                TreeRow::Clone { entry: 2, depth: 0, single: true },
                TreeRow::Group {
                    key: "x.com/o/widget".into(),
                    name: "Widget (Prod)".into(),
                    context: "Widget  o".into(),
                    count: 2,
                    collapsed: false
                },
                TreeRow::Clone { entry: 1, depth: 1, single: false },
                TreeRow::Clone { entry: 0, depth: 1, single: false },
            ]
        );
    }
}
