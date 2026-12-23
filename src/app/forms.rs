//! Opening and submitting form dialogs.

use std::path::{Path, PathBuf};

use super::App;
use super::actions::{Action, After, AliasTarget, FormKind, split_remote};
use super::modal::{Browse, Field, Form, Import, Modal};
use crate::event::JobMsg;
use crate::git::identity::{self, IdentityScopes};
use crate::git::ops;
use crate::workspace::{import, registry, url};

/// State of the Git Config dialog (see [`App::open_git_config`]).
#[derive(Debug, Clone)]
pub struct GitConfigForm {
    pub repo: PathBuf,
    /// The identity as read when the dialog opened.
    pub scopes: IdentityScopes,
    /// Name and email for local mode, kept while the fields show the global values so checking
    /// the box again brings back what was typed.
    pub draft: (String, String),
    /// Whether the fields hold the local draft (the box's state at the last change).
    pub local: bool,
}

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
            FormKind::AutoFetch => {
                let c = self.config.auto_fetch;
                let mut f = Form::new(
                    "Auto-Fetch Settings",
                    kind.clone(),
                    vec![
                        Field::text("Minutes between fetches (0 = off)", c.interval_minutes.to_string()),
                        Field::text("Fetches at once", c.parallel.max(1).to_string()),
                    ],
                )
                .ok_label("Save");
                f.hint = Some(
                    "Every repo in the list is fetched in the background. More at once finishes sooner but uses more of the network.".into(),
                );
                f
            }
            FormKind::AiSettings(_) => return self.open_ai_settings(),
            FormKind::GitConfig(gc) => return self.open_git_config(gc.repo.clone()),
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

    pub fn open_ai_settings(&mut self) {
        let ai = self.config.ai.clone();
        let (model, key_env) = ai_provider_fields(&ai, ai.provider);
        let providers = crate::config::AiProvider::ALL.map(|p| p.id().to_string()).to_vec();
        let mut form = Form::new(
            "AI Settings",
            FormKind::AiSettings(Box::new(ai.clone())),
            vec![
                Field::combo("Provider", ai.provider.id(), providers),
                Field::combo("Model", model, Vec::new()),
                Field::text("API key environment variable", key_env),
                Field::text("Base URL", ai.openai.base_url.clone()),
                Field::text("Commit message instructions (optional)", ai.commit.instructions.clone()),
            ],
        )
        .ok_label("Save");
        Self::form_changed(&mut form);
        self.refresh_model_options(&mut form, true);
        self.modals.push(Modal::Form(form));
    }

    /// The Git Config dialog: use the global identity, or a name and email for this repo only.
    pub fn open_git_config(&mut self, repo: PathBuf) {
        let scopes = match identity::identity_scopes(&repo) {
            Ok(s) => s,
            Err(e) => return self.toast_err(format!("Couldn't read the git config: {e:#}")),
        };
        let local = !scopes.local.is_empty();
        let (l, g) = (&scopes.local, &scopes.global);
        // Local mode starts from the local values, falling back to the global ones.
        let draft = (
            l.name.clone().or_else(|| g.name.clone()).unwrap_or_default(),
            l.email.clone().or_else(|| g.email.clone()).unwrap_or_default(),
        );
        let (name, email) = if local { draft.clone() } else { global_identity_fields(&scopes) };
        let title = format!("Git Config: {}", self.repo_display_name(&repo));
        let mut form = Form::new(
            title,
            FormKind::GitConfig(Box::new(GitConfigForm { repo, scopes, draft, local })),
            vec![
                Field::check("Use a local Git config for this repo", local),
                Field::text("Name", name),
                Field::text("Email", email),
            ],
        )
        .ok_label("Save");
        Self::form_changed(&mut form);
        self.modals.push(Modal::Form(form));
    }

    /// A registered repo's display name (its alias if set), else its folder name.
    fn repo_display_name(&self, path: &Path) -> String {
        self.entries.iter().find(|e| registry::same_path(&e.path, path)).map(|e| e.display_name()).unwrap_or_else(
            || path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string()),
        )
    }

    /// Follow-up to [`Self::form_changed`] that needs the app (background fetches, caches).
    pub fn after_form_changed(&mut self, form: &mut Form) {
        // Don't fetch on every keystroke of the URL or key: the list loads once those are left
        // or the Model list is opened.
        let editing_connection = matches!(form.focus, 2 | 3);
        self.refresh_model_options(form, !editing_connection);
    }

    /// A combo field's dropdown was opened by the user.
    pub fn combo_opened(&mut self, form: &mut Form, field: usize) {
        if matches!(form.kind, FormKind::AiSettings(_)) && field == 1 {
            // An explicit open retries a failed listing.
            if let Some(key) = ai_form_config(form).and_then(|c| crate::ai::ModelsKey::of(&c, c.provider))
                && matches!(self.ai_models.get(&key), Some(super::ModelsState::Failed(_)))
            {
                self.ai_models.remove(&key);
            }
            self.refresh_model_options(form, true);
        }
    }

    /// Fill the AI Settings Model dropdown for the selected provider, starting a fetch of the
    /// live list when `fetch` is set and nothing is cached for these connection settings.
    pub fn refresh_model_options(&mut self, form: &mut Form, fetch: bool) {
        use super::ModelsState;
        use crate::config::AiProvider;
        let Some(cfg) = ai_form_config(form) else { return };
        let provider = cfg.provider;
        let mut options: Vec<String> = match provider {
            // Generic aliases only: never versioned model IDs.
            AiProvider::ClaudeCli | AiProvider::Anthropic => crate::ai::ALIASES.map(String::from).to_vec(),
            AiProvider::OpenaiCompatible => Vec::new(),
        };
        let mut note = None;
        if let Some(key) = crate::ai::ModelsKey::of(&cfg, provider) {
            if fetch && !self.ai_models.contains_key(&key) {
                self.ai_models.insert(key.clone(), ModelsState::Loading);
                let k = key.clone();
                self.spawn(move || {
                    let result = crate::ai::list_models(&cfg, provider).map_err(|e| format!("{e:#}"));
                    crate::event::JobMsg::AiModels { key: k, result }
                });
            }
            note = match self.ai_models.get(&key) {
                Some(ModelsState::Ready(list)) => {
                    options.extend(list.iter().filter(|m| !options.contains(m)).cloned().collect::<Vec<_>>());
                    list.is_empty().then(|| "No models listed · type any model".to_string())
                }
                Some(ModelsState::Loading) => Some("Loading models…".to_string()),
                Some(ModelsState::Failed(e)) => Some(format!("Couldn't list models: {e}")),
                None => Some("Open this list to load the available models".to_string()),
            };
        }
        let field = &mut form.fields[1];
        field.options = options;
        field.options_note = note;
        if let Some(d) = form.dropdown {
            let n = form.filtered_options(d.field).len();
            let d = form.dropdown.as_mut().expect("checked");
            d.sel = d.sel.min(n.saturating_sub(1));
            d.scroll = d.scroll.min(d.sel);
        }
    }

    /// Called after any edit in a form so dependent fields can update.
    pub fn form_changed(form: &mut Form) {
        if matches!(form.kind, FormKind::CloneNew) {
            suggest_clone_folder(form);
        }
        if let FormKind::AiSettings(_) = &form.kind
            && let Some(p) = crate::config::AiProvider::parse(&form.value(0))
        {
            let (model, key_env) = (form.value(1), form.value(2));
            let FormKind::AiSettings(ai) = &mut form.kind else { unreachable!() };
            if p != ai.provider {
                // Keep what was typed for the old provider, then show the new provider's values.
                let old = ai.provider;
                set_ai_provider_fields(ai, old, model, key_env);
                ai.provider = p;
                let (m, k) = ai_provider_fields(ai, p);
                form.fields[1].input.set(m);
                form.fields[2].input.set(k);
            }
        }
        if matches!(form.kind, FormKind::GitConfig(_)) {
            git_config_changed(form);
        }
        if let FormKind::AiSettings(ai) = &form.kind {
            // Only show the connection fields the selected provider uses.
            let p = ai.provider;
            form.hint = Some(ai_settings_hint(p));
            form.set_hidden(2, p == crate::config::AiProvider::ClaudeCli);
            form.set_hidden(3, p != crate::config::AiProvider::OpenaiCompatible);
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
            FormKind::AiSettings(mut ai) => {
                let Some(provider) = crate::config::AiProvider::parse(&form.value(0)) else {
                    fail!("Provider must be one of: claude-cli, anthropic, openai-compatible")
                };
                set_ai_provider_fields(&mut ai, provider, form.value(1), form.value(2));
                ai.provider = provider;
                ai.openai.base_url = form.value(3);
                ai.commit.instructions = form.value(4);
                if provider == crate::config::AiProvider::OpenaiCompatible {
                    if ai.openai.base_url.is_empty() {
                        fail!("Enter the server's base URL, e.g. http://localhost:11434/v1");
                    }
                    if ai.openai.model.is_empty() {
                        fail!("Enter the model to use on that server");
                    }
                }
                self.config.ai = *ai;
                self.save_config();
                self.toast_info(format!("AI provider: {}", crate::ai::describe(&self.config.ai)));
            }
            FormKind::GitConfig(gc) => {
                let GitConfigForm { repo, scopes, .. } = *gc;
                let l = &scopes.local;
                let shown = self.repo_display_name(&repo);
                if form.checked(0) {
                    let (name, email) = (form.value(1), form.value(2));
                    if name.is_empty() {
                        fail!("Enter the name to commit as");
                    }
                    if email.is_empty() {
                        fail!("Enter the email to commit as");
                    }
                    if l.name.as_deref() == Some(name.as_str()) && l.email.as_deref() == Some(email.as_str()) {
                        return None;
                    }
                    let mut op = ops::set_local_identity(&repo, &name, &email);
                    op.label = format!("Commits in {shown} now use {name} <{email}>");
                    self.run_op(op, repo, After::Nothing);
                } else {
                    // Only keys that exist: `--unset` fails on a missing one.
                    let keys: Vec<&str> = [("user.name", l.name.is_some()), ("user.email", l.email.is_some())]
                        .into_iter()
                        .filter_map(|(k, set)| set.then_some(k))
                        .collect();
                    if keys.is_empty() {
                        return None;
                    }
                    let mut op = ops::unset_local_identity(&repo, &keys);
                    op.label = format!("Commits in {shown} now use your global identity");
                    self.run_op(op, repo, After::Nothing);
                }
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
            FormKind::AutoFetch => {
                let max = crate::config::AutoFetchConfig::MAX_MINUTES;
                let Some(interval_minutes) = form.value(0).parse().ok().filter(|m| *m <= max) else {
                    fail!("Minutes must be a whole number from 0 to {max}")
                };
                let Some(parallel) = form.value(1).parse().ok().filter(|n| *n >= 1) else {
                    fail!("Fetches at once must be a whole number, 1 or more")
                };
                self.config.auto_fetch = crate::config::AutoFetchConfig { interval_minutes, parallel };
                self.save_config();
                self.start_auto_fetch();
                self.toast_info(match interval_minutes {
                    0 => "Auto-fetch is off".to_string(),
                    m => format!("Auto-fetching every {m} min, {parallel} at a time"),
                });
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

    /// The confirm dialog was dismissed.
    pub fn confirm_canceled(&mut self, action: Option<Action>) {
        if let Some(a) = action {
            self.dispatch(a);
        }
    }
}

/// The Name and Email fields as global mode shows them.
fn global_identity_fields(scopes: &IdentityScopes) -> (String, String) {
    let g = &scopes.global;
    (g.name.clone().unwrap_or_default(), g.email.clone().unwrap_or_default())
}

/// Keep the Git Config dialog in step with its checkbox: local mode edits the draft, global
/// mode shows the global identity greyed out.
fn git_config_changed(form: &mut Form) {
    let checked = form.checked(0);
    let typed = (form.fields[1].input.value.clone(), form.fields[2].input.value.clone());
    let FormKind::GitConfig(gc) = &mut form.kind else { return };
    if gc.local {
        gc.draft = typed;
    }
    let switched = checked != gc.local;
    gc.local = checked;
    let shown = if checked { gc.draft.clone() } else { global_identity_fields(&gc.scopes) };
    let g = &gc.scopes.global;
    let missing: Vec<&str> = [("name", g.name.as_deref()), ("email", g.email.as_deref())]
        .into_iter()
        .filter_map(|(what, v)| v.is_none_or(str::is_empty).then_some(what))
        .collect();
    // Two lines at most: the form shows no more.
    let hint = if checked {
        "Saved in this repo's .git/config, shared by its worktrees. Uncheck to use your global identity again."
            .to_string()
    } else if missing.is_empty() {
        "Commits use your global identity (~/.gitconfig). Check the box to commit as someone else in this repo."
            .to_string()
    } else {
        format!(
            "Your global config has no {}, so commits will fail. Check the box to set one for this repo.",
            missing.join(" or ")
        )
    };
    if switched {
        form.fields[1].input.set(shown.0);
        form.fields[2].input.set(shown.1);
        form.error = None;
    }
    form.set_disabled(1, !checked);
    form.set_disabled(2, !checked);
    form.hint = Some(hint);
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

/// The model and key variable the AI Settings form shows for `p`.
fn ai_provider_fields(ai: &crate::config::AiConfig, p: crate::config::AiProvider) -> (String, String) {
    use crate::config::AiProvider;
    match p {
        AiProvider::ClaudeCli => (ai.claude_cli.model.clone(), String::new()),
        AiProvider::Anthropic => (ai.anthropic.model.clone(), ai.anthropic.api_key_env.clone()),
        AiProvider::OpenaiCompatible => (ai.openai.model.clone(), ai.openai.api_key_env.clone()),
    }
}

fn set_ai_provider_fields(
    ai: &mut crate::config::AiConfig,
    p: crate::config::AiProvider,
    model: String,
    key_env: String,
) {
    use crate::config::AiProvider;
    match p {
        AiProvider::ClaudeCli => ai.claude_cli.model = model,
        AiProvider::Anthropic => {
            ai.anthropic.model = model;
            ai.anthropic.api_key_env = key_env;
        }
        AiProvider::OpenaiCompatible => {
            ai.openai.model = model;
            ai.openai.api_key_env = key_env;
        }
    }
}

/// The AI settings the form currently describes (its snapshot plus the visible field values).
fn ai_form_config(form: &Form) -> Option<crate::config::AiConfig> {
    let FormKind::AiSettings(ai) = &form.kind else { return None };
    let mut cfg = (**ai).clone();
    let provider = cfg.provider;
    set_ai_provider_fields(&mut cfg, provider, form.value(1), form.value(2));
    cfg.openai.base_url = form.value(3);
    Some(cfg)
}

fn ai_settings_hint(p: crate::config::AiProvider) -> String {
    use crate::config::AiProvider;
    // Two lines at most: the form shows no more.
    match p {
        AiProvider::ClaudeCli => {
            "Uses your Claude Code login (`claude -p`); no key needed. Empty model = Claude Code's default."
        }
        AiProvider::Anthropic => {
            "Claude API. Aliases pick the newest model. Empty key variable = ANTHROPIC_API_KEY or `ant auth login`."
        }
        AiProvider::OpenaiCompatible => {
            "Calls {base URL}/chat/completions (OpenAI, Ollama, LM Studio…). Empty key variable = no auth."
        }
    }
    .to_string()
}
