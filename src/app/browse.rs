//! Browsing for form values: the native folder picker and the Azure DevOps repository picker.

use std::collections::HashMap;
use std::path::PathBuf;

use super::App;
use super::actions::FormKind;
use super::modal::{AzureFocus, AzurePicker, Browse, Modal};
use crate::azure::{self, RepoList};
use crate::event::JobMsg;
use crate::ui::text::TextInput;
use crate::workspace::url;

impl App {
    /// Ctrl+O or a browse button on field `field` of the form on top of the stack.
    pub fn form_browse(&mut self, field: usize, browse: Browse) {
        let Some(Modal::Form(form)) = self.modals.last_mut() else { return };
        form.focus = field;
        match browse {
            Browse::Folder => {
                let title = form.title.clone();
                let start = form.value(field);
                self.browse_folder(title, field, start);
            }
            Browse::AzureRepo => self.open_azure_picker(true),
        }
    }

    /// Ctrl+O outside any dialog: add an existing clone, starting with the folder picker.
    pub fn add_existing_browse(&mut self) {
        self.open_form(FormKind::AddExisting);
        self.form_browse(0, Browse::Folder);
    }

    fn browse_folder(&mut self, form: String, field: usize, start: String) {
        if self.picker_open {
            self.toast_info("The folder picker is already open");
            return;
        }
        self.picker_open = true;
        self.toast_info("Choose a folder in the folder picker window…");
        let title = format!("{form}: Choose a Folder");
        self.spawn(move || {
            let path = crate::picker::pick_folder(&title, Some(std::path::Path::new(&start)));
            JobMsg::FolderPicked { form, field, path }
        });
    }

    pub(super) fn folder_picked(&mut self, form_title: String, field: usize, path: Option<PathBuf>) {
        self.picker_open = false;
        self.toast = None;
        let Some(path) = path else { return };
        // Only fill the form that asked, and only while it is still the active dialog.
        let Some(Modal::Form(form)) = self.modals.last_mut() else { return };
        if form.title != form_title || field >= form.fields.len() {
            return;
        }
        let f = &mut form.fields[field];
        f.input.set(path.display().to_string());
        f.touched = true;
        form.focus = field;
        form.error = None;
        form.hint = None;
        Self::form_changed(form);
        // Single-field forms have nothing left to fill in: go straight on.
        if matches!(form.kind, FormKind::AddExisting | FormKind::Locate(_))
            && let Some(Modal::Form(form)) = self.modals.pop()
            && let Some(f) = self.submit_form(form)
        {
            self.modals.push(Modal::Form(f));
        }
    }

    // ---------------------------------------------------------------------------------------
    // Azure DevOps
    // ---------------------------------------------------------------------------------------

    /// Open the repository picker. With `for_form`, the chosen URL fills the Clone form below
    /// it; otherwise choosing opens a new Clone form.
    pub fn open_azure_picker(&mut self, for_form: bool) {
        let orgs = azure::known_orgs(&self.config.ui.azure_orgs, self.entries.iter().filter_map(|e| e.remote.as_ref()));
        let first = orgs.first().cloned().unwrap_or_default();
        self.modals.push(Modal::Azure(AzurePicker {
            org: TextInput::new(first.clone()),
            orgs,
            filter: TextInput::new(""),
            focus: if first.is_empty() { AzureFocus::Org } else { AzureFocus::Filter },
            loading: None,
            loaded: None,
            auth: None,
            repos: Vec::new(),
            clones: Vec::new(),
            rows: Vec::new(),
            list: Default::default(),
            error: None,
            for_form,
        }));
        if !first.is_empty() {
            self.azure_load(false);
        }
    }

    /// Load the organization typed in the picker on top (from the session cache unless `force`).
    pub fn azure_load(&mut self, force: bool) {
        let counts = self.clone_counts();
        let Some(Modal::Azure(p)) = self.modals.last_mut() else { return };
        let Some(org) = azure::parse_org(&p.org.value) else {
            p.error = Some("Enter an organization name or URL, e.g. https://dev.azure.com/contoso".into());
            p.focus = AzureFocus::Org;
            return;
        };
        p.org.set(org.clone());
        p.error = None;
        if !force && let Some(list) = self.azure_cache.get(&org.to_lowercase()) {
            apply(p, &org, list, &counts);
            return;
        }
        if p.loading.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(&org)) {
            return;
        }
        p.loading = Some(org.clone());
        self.spawn(move || {
            let result = azure::list_repos(&org).map_err(|e| format!("{e:#}"));
            JobMsg::AzureRepos { org, result }
        });
    }

    pub(super) fn azure_loaded(&mut self, org: String, result: Result<RepoList, String>) {
        if let Ok(list) = &result {
            self.azure_cache.insert(org.to_lowercase(), list.clone());
            let recent = &mut self.config.ui.azure_orgs;
            recent.retain(|o| !o.eq_ignore_ascii_case(&org));
            recent.insert(0, org.clone());
            recent.truncate(10);
            self.save_config();
        }
        let counts = self.clone_counts();
        for m in self.modals.iter_mut() {
            let Modal::Azure(p) = m else { continue };
            if !p.loading.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(&org)) {
                continue;
            }
            match &result {
                Ok(list) => apply(p, &org, list, &counts),
                Err(e) => {
                    p.loading = None;
                    p.error = Some(e.clone());
                }
            }
        }
    }

    /// Clone the repository selected in the picker on top.
    pub fn azure_choose(&mut self) {
        let Some(Modal::Azure(p)) = self.modals.pop() else { return };
        let Some(repo) = p.selected().cloned() else {
            self.modals.push(Modal::Azure(p));
            return;
        };
        if p.for_form
            && let Some(Modal::Form(form)) = self.modals.last_mut()
            && matches!(form.kind, FormKind::CloneNew)
        {
            form.fields[0].input.set(repo.https_url);
            form.fields[0].touched = true;
            // A different repository: suggest its folder name again.
            form.fields[2].touched = false;
            form.error = None;
            Self::form_changed(form);
            form.focus = 2;
            return;
        }
        self.open_clone_form(repo.https_url);
    }

    /// Registered clones per remote key.
    fn clone_counts(&self) -> HashMap<String, usize> {
        let mut m = HashMap::new();
        for e in &self.entries {
            if let Some(r) = &e.remote {
                *m.entry(r.key.clone()).or_default() += 1;
            }
        }
        m
    }
}

fn apply(p: &mut AzurePicker, org: &str, list: &RepoList, counts: &HashMap<String, usize>) {
    p.loading = None;
    p.error = None;
    p.loaded = Some(org.to_string());
    p.auth = Some(list.auth);
    p.repos = list.repos.clone();
    p.clones = p
        .repos
        .iter()
        .map(|r| url::normalize(&r.https_url).and_then(|k| counts.get(&k.key).copied()).unwrap_or(0))
        .collect();
    p.list = Default::default();
    p.focus = AzureFocus::Filter;
    p.refilter();
}
