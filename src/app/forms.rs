//! Opening and submitting form dialogs.

use std::path::PathBuf;

use super::App;
use super::actions::{Action, After, AliasTarget, FormKind, split_remote};
use super::modal::{Browse, Field, Form, Import, Modal};
use crate::event::JobMsg;
use crate::git::ops;
use crate::workspace::{import, registry, url};

impl App {
    pub fn open_clone_form(&mut self, url_value: String) {
        let parent = self
            .config
            .ui
            .last_clone_parent
            .clone()
            .or_else(|| self.view.as_ref().and_then(|v| v.path.parent().map(|p| p.to_path_buf())))
            .or_else(|| directories::UserDirs::new().map(|d| d.home_dir().to_path_buf()))
            .unwrap_or_default();
        let mut form = Form::new(
            "Clone Repository",
            FormKind::CloneNew,
            vec![
                Field::text("Remote URL", url_value).browse(Browse::AzureRepo),
                Field::path("Parent folder", parent.display().to_string()),
                Field::text("Folder name", ""),
                Field::text("Branch (optional)", ""),
            ],
        )
        .ok_label("Clone");
        form.hint =
            Some("Ctrl+O browses: Azure DevOps repos from the URL field, folders from the parent folder.".into());
        suggest_clone_folder(&mut form);
        if !form.fields[0].input.value.is_empty() {
            form.focus = 2;
        }
        self.modals.push(Modal::Form(form));
    }

    pub fn open_form(&mut self, kind: FormKind) {
        let current_branch = self
            .view
            .as_ref()
            .and_then(|v| v.refs.as_ref())
            .and_then(|r| r.head.branch().map(str::to_string))
            .unwrap_or_default();
        let form = match &kind {
            FormKind::Alias(target) => {
                let (title, current, real) = match target {
                    AliasTarget::Clone(p) => {
                        let Some(e) = self.entries.iter().find(|e| registry::same_path(&e.path, p)) else { return };
                        ("Set Alias for Clone", e.alias.clone(), format!("folder {}", e.path.display()))
                    }
                    AliasTarget::Group(key) => {
                        let real = self
                            .entries
                            .iter()
                            .find(|e| &e.group_key() == key)
                            .and_then(|e| e.remote.as_ref())
                            .map(|r| format!("{} ({})", r.name, r.context))
                            .unwrap_or_else(|| key.clone());
                        ("Set Alias for Repo Group", self.config.group_aliases.get(key).cloned(), real)
                    }
                };
                let mut f = Form::new(title, kind.clone(), vec![Field::text("Alias", current.unwrap_or_default())])
                    .ok_label("Save");
                f.hint = Some(format!(
                    "Shown instead of the real name of {real}. Leave empty to remove the alias. Nothing on disk changes."
                ));
                f
            }
            FormKind::PriorityBranches => {
                let current = self.config.ui.priority_branches.join(", ");
                let mut f = Form::new("Priority Branches", kind.clone(), vec![Field::text("Patterns", current)])
                    .ok_label("Save");
                f.hint = Some(format!(
                    "Listed first, in this order, comma-separated. * matches anything; release/* also lifts the release folder. Empty to turn off. Default: {}",
                    crate::app::branch_tree::default_priority().join(", ")
                ));
                f
            }
            FormKind::CloneNew => return self.open_clone_form(String::new()),
            FormKind::AddExisting => {
                let start = self
                    .config
                    .ui
                    .last_clone_parent
                    .clone()
                    .map(|p| format!("{}{}", p.display(), std::path::MAIN_SEPARATOR))
                    .unwrap_or_default();
                let mut f =
                    Form::new("Add Existing Clone", kind.clone(), vec![Field::path("Folder", start)]).ok_label("Add");
                f.hint = Some(
                    "A repo folder, or a folder containing repos to import. Tab completes · Ctrl+O opens the folder picker."
                        .into(),
                );
                f
            }
            FormKind::Locate(old) => Form::new(
                "Locate Moved Repo",
                kind.clone(),
                vec![Field::path("New location", old.display().to_string())],
            ),
            FormKind::NewBranch { start } => Form::new(
                format!("New Branch From {start}"),
                kind.clone(),
                vec![Field::text("Branch name", ""), Field::check("Check out after creating", true)],
            )
            .ok_label("Create"),
            FormKind::RenameBranch { old } => {
                Form::new(format!("Rename {old}"), kind.clone(), vec![Field::text("New name", old.clone())])
                    .ok_label("Rename")
            }
            FormKind::CheckoutRemote { remote_branch } => {
                let remotes = self.remote_names();
                let (_, branch) = split_remote(remote_branch, &remotes);
                Form::new(
                    format!("Check Out {remote_branch}"),
                    kind.clone(),
                    vec![Field::text("Local branch name", branch)],
                )
                .ok_label("Check Out")
            }
            FormKind::AddRemote => Form::new(
                "Add Remote",
                kind.clone(),
                vec![
                    Field::text("Name", if self.remote_names().is_empty() { "origin" } else { "" }),
                    Field::text("URL", ""),
                ],
            )
            .ok_label("Add"),
            FormKind::RenameRemote { old } => {
                Form::new(format!("Rename Remote {old}"), kind.clone(), vec![Field::text("New name", old.clone())])
                    .ok_label("Rename")
            }
            FormKind::NewTag { target } => Form::new(
                format!("New Tag at {}", short_rev(target)),
                kind.clone(),
                vec![Field::text("Tag name", ""), Field::text("Message (makes it annotated)", "")],
            )
            .ok_label("Create"),
            FormKind::Stash => Form::new(
                "Stash Changes",
                kind.clone(),
                vec![Field::text("Message (optional)", ""), Field::check("Include untracked files", true)],
            )
            .ok_label("Stash"),
            FormKind::AddWorktree { start } => {
                let base = self
                    .view
                    .as_ref()
                    .map(|v| {
                        let parent = v.path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                        format!("{}{}{}-", parent.display(), std::path::MAIN_SEPARATOR, v.name())
                    })
                    .unwrap_or_default();
                Form::new(
                    "Add Worktree",
                    kind.clone(),
                    vec![
                        Field::text("Branch", if start == "HEAD" { String::new() } else { start.clone() }),
                        Field::check("Create a new branch (from the start point)", start == "HEAD"),
                        Field::path("Folder", base),
                    ],
                )
                .ok_label("Add")
            }
            FormKind::AddSubmodule => Form::new(
                "Add Submodule",
                kind.clone(),
                vec![Field::text("Repository URL", ""), Field::text("Path in this repo (optional)", "")],
            )
            .ok_label("Add"),
            FormKind::PushNew { local } => {
                let remotes = self.remote_names();
                let remote = if remotes.iter().any(|r| r == "origin") {
                    "origin".to_string()
                } else {
                    remotes.first().cloned().unwrap_or_default()
                };
                Form::new(
                    format!("Push {local}"),
                    kind.clone(),
                    vec![
                        Field::text("Remote", remote),
                        Field::text("Remote branch", local.clone()),
                        Field::check("Set as upstream", true),
                    ],
                )
                .ok_label("Push")
            }
        };
        let _ = current_branch;
        self.modals.push(Modal::Form(form));
    }

    fn remote_names(&self) -> Vec<String> {
        self.view
            .as_ref()
            .and_then(|v| v.refs.as_ref())
            .map(|r| r.remotes.iter().map(|r| r.name.clone()).collect())
            .unwrap_or_default()
    }

    /// Called after any edit in a form so dependent fields can update.
    pub fn form_changed(form: &mut Form) {
        if matches!(form.kind, FormKind::CloneNew) {
            suggest_clone_folder(form);
        }
    }

    /// Validate and run a form. Returns the form back (with an error) if it should stay open.
    pub fn submit_form(&mut self, mut form: Form) -> Option<Form> {
        macro_rules! fail {
            ($($t:tt)*) => {{
                form.error = Some(format!($($t)*));
                return Some(form);
            }};
        }
        let repo = self.view.as_ref().map(|v| v.path.clone());
        let need_repo = || repo.clone();

        match form.kind.clone() {
            FormKind::Alias(target) => {
                let alias = Some(form.value(0)).filter(|a| !a.is_empty());
                self.set_alias(&target, alias);
            }
            FormKind::PriorityBranches => {
                let list: Vec<String> =
                    form.value(0).split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
                self.config.ui.priority_branches = list.clone();
                self.save_config();
                if let Some(v) = &mut self.view {
                    v.priority = list;
                    v.rebuild_ref_rows();
                }
            }
            FormKind::CloneNew => {
                let (u, parent, folder, branch) = (form.value(0), form.value(1), form.value(2), form.value(3));
                if u.is_empty() {
                    fail!("Enter the remote URL");
                }
                if parent.is_empty() || folder.is_empty() {
                    fail!("Choose a parent folder and folder name");
                }
                let parent = PathBuf::from(parent);
                let dest = parent.join(&folder);
                if dest.exists() && std::fs::read_dir(&dest).map(|mut d| d.next().is_some()).unwrap_or(true) {
                    fail!("{} already exists and is not empty", dest.display());
                }
                if let Err(e) = std::fs::create_dir_all(&parent) {
                    fail!("Cannot create {}: {e}", parent.display());
                }
                self.config.ui.last_clone_parent = Some(parent.clone());
                self.save_config();
                let op = ops::clone(&parent, &u, &folder, Some(&branch));
                self.run_op(op, parent, After::RegisterRepo(dest));
            }
            FormKind::AddExisting => {
                let p = form.value(0);
                if p.is_empty() {
                    fail!("Enter a folder");
                }
                let path = PathBuf::from(&p);
                if !path.is_dir() {
                    fail!("{} is not a folder", path.display());
                }
                if git2::Repository::open(&path).is_ok() {
                    match self.add_existing(&path) {
                        Ok(true) => {
                            self.toast_info(format!("Added {}", path.display()));
                            let n = registry::normalize_path(&path);
                            if let Some(i) = self.tree_index_of(Some(&n)) {
                                self.tree_list.sel = i;
                                self.tree_list.ensure_visible();
                            }
                        }
                        Ok(false) => self.toast_info("That repo is already in the list"),
                        Err(e) => fail!("{e:#}"),
                    }
                } else {
                    // Not a repo: offer a one-time import of the repos inside it.
                    let root = registry::normalize_path(&path);
                    self.modals.push(Modal::Import(Import {
                        root: root.clone(),
                        items: Vec::new(),
                        sel: 0,
                        offset: 0,
                        height: 10,
                        loading: true,
                    }));
                    self.spawn(move || {
                        let repos =
                            import::find_repos(&root, 3).into_iter().map(|p| registry::normalize_path(&p)).collect();
                        JobMsg::ImportScan { root, repos }
                    });
                }
            }
            FormKind::Locate(old) => {
                let p = PathBuf::from(form.value(0));
                if let Err(e) = registry::relocate(&mut self.config, &old, &p) {
                    fail!("{e:#}");
                }
                // Keep what is known about the other repos; only the moved one is read again.
                let old_entries = std::mem::take(&mut self.entries);
                self.entries = self
                    .config
                    .repos
                    .iter()
                    .map(|r| match old_entries.iter().find(|e| registry::same_path(&e.path, &r.path)) {
                        Some(e) => e.clone(),
                        None => crate::workspace::RepoEntry::from_config(r, None),
                    })
                    .collect();
                self.save_config();
                self.rebuild_tree();
                self.refresh_all_summaries();
            }
            FormKind::NewBranch { start } => {
                let repo = need_repo()?;
                let name = form.value(0);
                if name.is_empty() {
                    fail!("Enter a branch name");
                }
                self.run_op(ops::create_branch(&repo, &name, &start, form.checked(1)), repo, After::Nothing);
            }
            FormKind::RenameBranch { old } => {
                let repo = need_repo()?;
                let new = form.value(0);
                if new.is_empty() || new == old {
                    return None;
                }
                self.run_op(ops::rename_branch(&repo, &old, &new), repo, After::Nothing);
            }
            FormKind::CheckoutRemote { remote_branch } => {
                let repo = need_repo()?;
                let local = form.value(0);
                if local.is_empty() {
                    fail!("Enter a local branch name");
                }
                self.run_op(ops::checkout_tracking(&repo, &remote_branch, &local), repo, After::Nothing);
            }
            FormKind::AddRemote => {
                let repo = need_repo()?;
                let (name, u) = (form.value(0), form.value(1));
                if name.is_empty() || u.is_empty() {
                    fail!("Enter a name and URL");
                }
                let mut op = ops::remote_add(&repo, &name, &u);
                op.cmds.extend(ops::fetch_remote(&repo, &name).cmds);
                op.kind = crate::git::ops::OpKind::Streaming;
                self.run_op(op, repo, After::Nothing);
            }
            FormKind::RenameRemote { old } => {
                let repo = need_repo()?;
                let new = form.value(0);
                if new.is_empty() || new == old {
                    return None;
                }
                self.run_op(ops::remote_rename(&repo, &old, &new), repo, After::Nothing);
            }
            FormKind::NewTag { target } => {
                let repo = need_repo()?;
                let name = form.value(0);
                if name.is_empty() {
                    fail!("Enter a tag name");
                }
                let msg = form.value(1);
                self.run_op(ops::tag_create(&repo, &name, &target, Some(&msg)), repo, After::Nothing);
            }
            FormKind::Stash => {
                let repo = need_repo()?;
                self.run_op(ops::stash_push(&repo, &form.value(0), form.checked(1)), repo, After::Nothing);
            }
            FormKind::AddWorktree { start } => {
                let repo = need_repo()?;
                let (branch, new_branch, folder) = (form.value(0), form.checked(1), form.value(2));
                if branch.is_empty() || folder.is_empty() {
                    fail!("Enter a branch and folder");
                }
                if PathBuf::from(&folder).exists() {
                    fail!("{folder} already exists");
                }
                let start = if start.is_empty() { "HEAD".to_string() } else { start };
                self.run_op(ops::worktree_add(&repo, &folder, &branch, new_branch, &start), repo, After::Nothing);
            }
            FormKind::AddSubmodule => {
                let repo = need_repo()?;
                let (u, p) = (form.value(0), form.value(1));
                if u.is_empty() {
                    fail!("Enter the submodule URL");
                }
                self.run_op(ops::submodule_add(&repo, &u, &p), repo, After::Nothing);
            }
            FormKind::PushNew { local } => {
                let repo = need_repo()?;
                let (remote, rb) = (form.value(0), form.value(1));
                if remote.is_empty() || rb.is_empty() {
                    fail!("Enter the remote and branch name");
                }
                self.run_op(ops::push(&repo, &remote, &local, &rb, form.checked(2), false), repo, After::Nothing);
            }
        }
        None
    }

    /// Set (or with `None`, clear) an alias, then save and redraw the tree.
    pub fn set_alias(&mut self, target: &AliasTarget, alias: Option<String>) {
        match target {
            AliasTarget::Clone(p) => {
                let Some(e) = self.entries.iter_mut().find(|e| registry::same_path(&e.path, p)) else { return };
                // An alias equal to the folder name would only hide that it is unaliased.
                e.alias = alias.filter(|a| *a != e.folder_name());
            }
            AliasTarget::Group(key) => match alias {
                Some(a) => {
                    self.config.group_aliases.insert(key.clone(), a);
                }
                None => {
                    self.config.group_aliases.remove(key);
                }
            },
        }
        self.save_config();
        self.rebuild_tree();
    }

    pub fn submit_import(&mut self, imp: Import) {
        let mut added = 0;
        let mut errors = Vec::new();
        for it in imp.items.iter().filter(|i| i.checked && !i.already) {
            match registry::add(&mut self.config, &it.path) {
                Ok(true) => {
                    let p = self.config.repos.last().expect("added").path.clone();
                    self.entries.push(crate::workspace::RepoEntry::load(p));
                    added += 1;
                }
                Ok(false) => {}
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        self.save_config();
        self.rebuild_tree();
        self.refresh_all_summaries();
        if errors.is_empty() {
            self.toast_info(format!("Imported {added} repo(s)"));
        } else {
            self.toast_err(format!("Imported {added}; {} failed: {}", errors.len(), errors[0]));
        }
    }

    /// Dispatch helper for the confirm dialog.
    pub fn confirm_accepted(&mut self, action: Action) {
        self.dispatch(action);
    }
}

fn short_rev(r: &str) -> String {
    if r.len() == 40 && r.chars().all(|c| c.is_ascii_hexdigit()) { r[..8].to_string() } else { r.to_string() }
}

/// Fill "Folder name" from the URL (unless the user edited it), avoiding existing folders.
fn suggest_clone_folder(form: &mut Form) {
    if form.fields.len() < 3 || form.fields[2].touched {
        return;
    }
    let u = form.fields[0].input.value.trim().to_string();
    let Some(key) = url::normalize(&u) else {
        form.fields[2].input.set("");
        return;
    };
    let parent = PathBuf::from(form.fields[1].input.value.trim());
    let name =
        if parent.as_os_str().is_empty() { key.name.clone() } else { registry::free_folder_name(&parent, &key.name) };
    form.fields[2].input.set(name);
}
