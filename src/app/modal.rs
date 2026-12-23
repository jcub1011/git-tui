//! Modal dialogs: context menus, forms, confirmations, the command log, import picker, help.

use std::path::PathBuf;

use super::actions::{Action, FormKind};
use crate::ui::text::TextInput;

#[derive(Debug, Clone)]
pub struct MenuItem {
    pub label: String,
    /// None renders a separator.
    pub action: Option<Action>,
    pub danger: bool,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, action: Action) -> Self {
        Self { label: label.into(), action: Some(action), danger: false }
    }
    pub fn danger(label: impl Into<String>, action: Action) -> Self {
        Self { label: label.into(), action: Some(action), danger: true }
    }
    pub fn sep() -> Self {
        Self { label: String::new(), action: None, danger: false }
    }
}

#[derive(Debug, Clone)]
pub struct Menu {
    pub title: String,
    pub x: u16,
    pub y: u16,
    pub items: Vec<MenuItem>,
    pub sel: usize,
}

impl Menu {
    pub fn new(title: impl Into<String>, x: u16, y: u16, items: Vec<MenuItem>) -> Self {
        let sel = items.iter().position(|i| i.action.is_some()).unwrap_or(0);
        Self { title: title.into(), x, y, items, sel }
    }

    pub fn step(&mut self, delta: isize) {
        let n = self.items.len() as isize;
        if n == 0 {
            return;
        }
        let mut i = self.sel as isize;
        for _ in 0..n {
            i = (i + delta).rem_euclid(n);
            if self.items[i as usize].action.is_some() {
                self.sel = i as usize;
                return;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Path,
    Check,
    /// Free text with a dropdown of suggestions (see [`Form::dropdown`]).
    Combo,
}

/// What Ctrl+O (or the field's button) browses for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browse {
    /// The operating system's folder picker.
    Folder,
    /// The Azure DevOps repository picker.
    AzureRepo,
}

impl Browse {
    pub fn label(self) -> &'static str {
        match self {
            Browse::Folder => " Browse… ",
            Browse::AzureRepo => " Azure DevOps… ",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Field {
    pub label: String,
    pub input: TextInput,
    pub kind: FieldKind,
    pub checked: bool,
    /// Set once the user has typed in this field (used to stop auto-filling it).
    pub touched: bool,
    pub browse: Option<Browse>,
    /// Suggestions offered by a [`FieldKind::Combo`] field.
    pub options: Vec<String>,
    /// Shown as a muted row at the end of the dropdown, e.g. "Loading models…".
    pub options_note: Option<String>,
    /// Not drawn and skipped by focus movement.
    pub hidden: bool,
    /// Drawn greyed out, skipped by focus movement, and not editable.
    pub disabled: bool,
}

impl Field {
    pub fn text(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            input: TextInput::new(value),
            kind: FieldKind::Text,
            checked: false,
            touched: false,
            browse: None,
            options: Vec::new(),
            options_note: None,
            hidden: false,
            disabled: false,
        }
    }
    pub fn combo(label: impl Into<String>, value: impl Into<String>, options: Vec<String>) -> Self {
        Self { kind: FieldKind::Combo, options, ..Self::text(label, value) }
    }
    pub fn path(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self { kind: FieldKind::Path, browse: Some(Browse::Folder), ..Self::text(label, value) }
    }
    pub fn browse(mut self, b: Browse) -> Self {
        self.browse = Some(b);
        self
    }
    pub fn check(label: impl Into<String>, checked: bool) -> Self {
        Self { kind: FieldKind::Check, checked, ..Self::text(label, "") }
    }
    /// Whether focus can land here.
    pub fn focusable(&self) -> bool {
        !self.hidden && !self.disabled
    }
}

#[derive(Debug, Clone)]
pub struct Form {
    pub title: String,
    pub fields: Vec<Field>,
    pub focus: usize,
    pub kind: FormKind,
    pub error: Option<String>,
    /// Shown under the fields (e.g. path completion candidates).
    pub hint: Option<String>,
    pub ok_label: String,
    /// The open suggestion list of a combo field, if any.
    pub dropdown: Option<Dropdown>,
}

/// An open combo-field suggestion list. `sel` and `scroll` index [`Form::filtered_options`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dropdown {
    pub field: usize,
    pub sel: usize,
    pub scroll: usize,
}

/// Rows of an open dropdown shown at once.
pub const DROPDOWN_ROWS: usize = 8;

impl Form {
    pub fn new(title: impl Into<String>, kind: FormKind, fields: Vec<Field>) -> Self {
        Self {
            title: title.into(),
            fields,
            focus: 0,
            kind,
            error: None,
            hint: None,
            ok_label: "OK".into(),
            dropdown: None,
        }
    }

    /// Move focus by `delta` visible fields (wrapping), closing any open dropdown.
    pub fn move_focus(&mut self, delta: isize) {
        self.dropdown = None;
        let n = self.fields.len() as isize;
        if n == 0 {
            return;
        }
        let mut i = self.focus as isize;
        for _ in 0..n {
            i = (i + delta.signum()).rem_euclid(n);
            if self.fields[i as usize].focusable() {
                break;
            }
        }
        self.focus = i as usize;
        if delta.abs() > 1 {
            self.move_focus(delta - delta.signum());
        }
    }

    /// Show or hide field `i`; hiding the focused field moves focus to the next visible one.
    pub fn set_hidden(&mut self, i: usize, hidden: bool) {
        let Some(f) = self.fields.get_mut(i) else { return };
        f.hidden = hidden;
        if hidden {
            if self.dropdown.is_some_and(|d| d.field == i) {
                self.dropdown = None;
            }
            if self.focus == i {
                self.move_focus(1);
            }
        }
    }

    /// Enable or disable field `i`; disabling the focused field moves focus to the next one.
    pub fn set_disabled(&mut self, i: usize, disabled: bool) {
        let Some(f) = self.fields.get_mut(i) else { return };
        f.disabled = disabled;
        if disabled {
            if self.dropdown.is_some_and(|d| d.field == i) {
                self.dropdown = None;
            }
            if self.focus == i {
                self.move_focus(1);
            }
        }
    }

    /// The suggestions of combo field `i` that match its text (case-insensitive substring).
    /// Text equal to an option (or empty) shows every option, so the list works as a picker.
    pub fn filtered_options(&self, i: usize) -> Vec<String> {
        let Some(f) = self.fields.get(i) else { return Vec::new() };
        let text = f.input.value.trim().to_lowercase();
        if text.is_empty() || f.options.iter().any(|o| o.to_lowercase() == text) {
            return f.options.clone();
        }
        f.options.iter().filter(|o| o.to_lowercase().contains(&text)).cloned().collect()
    }

    /// Open the dropdown of combo field `i`, highlighting the option equal to its text.
    pub fn open_dropdown(&mut self, i: usize) {
        if self.fields.get(i).is_none_or(|f| f.kind != FieldKind::Combo || f.hidden) {
            return;
        }
        let text = self.fields[i].input.value.trim().to_lowercase();
        let sel = self.filtered_options(i).iter().position(|o| o.to_lowercase() == text).unwrap_or(0);
        let mut d = Dropdown { field: i, sel, scroll: 0 };
        d.scroll = sel.saturating_sub(DROPDOWN_ROWS - 1);
        self.dropdown = Some(d);
    }

    /// Move the dropdown highlight by `delta`, keeping it in view.
    pub fn step_dropdown(&mut self, delta: isize) {
        let Some(mut d) = self.dropdown else { return };
        let n = self.filtered_options(d.field).len();
        if n == 0 {
            return;
        }
        d.sel = (d.sel as isize + delta).clamp(0, n as isize - 1) as usize;
        if d.sel < d.scroll {
            d.scroll = d.sel;
        } else if d.sel >= d.scroll + DROPDOWN_ROWS {
            d.scroll = d.sel + 1 - DROPDOWN_ROWS;
        }
        self.dropdown = Some(d);
    }

    /// Put filtered option `n` of the open dropdown into its field and close the list.
    /// Returns whether a value was picked.
    pub fn pick_option(&mut self, n: usize) -> bool {
        let Some(d) = self.dropdown.take() else { return false };
        let Some(value) = self.filtered_options(d.field).get(n).cloned() else { return false };
        let f = &mut self.fields[d.field];
        f.input.set(value);
        f.touched = true;
        self.focus = d.field;
        self.error = None;
        true
    }
    pub fn ok_label(mut self, s: &str) -> Self {
        self.ok_label = s.into();
        self
    }
    pub fn value(&self, i: usize) -> String {
        self.fields.get(i).map(|f| f.input.value.trim().to_string()).unwrap_or_default()
    }
    pub fn checked(&self, i: usize) -> bool {
        self.fields.get(i).map(|f| f.checked).unwrap_or(false)
    }
    /// The field Ctrl+O acts on: the focused one if it can browse, else the first that can.
    pub fn browse_target(&self) -> Option<(usize, Browse)> {
        let focused = self.fields.get(self.focus).and_then(|f| f.browse).map(|b| (self.focus, b));
        focused.or_else(|| self.fields.iter().enumerate().find_map(|(i, f)| f.browse.map(|b| (i, b))))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AzureFocus {
    Org,
    Filter,
}

/// Browse an Azure DevOps organization's repositories and pick one to clone.
#[derive(Debug, Clone)]
pub struct AzurePicker {
    pub org: TextInput,
    /// Organizations offered as one-click chips.
    pub orgs: Vec<String>,
    pub filter: TextInput,
    pub focus: AzureFocus,
    /// The organization being loaded, if a request is in flight.
    pub loading: Option<String>,
    /// The organization whose repositories are shown.
    pub loaded: Option<String>,
    pub auth: Option<&'static str>,
    pub repos: Vec<crate::azure::AzRepo>,
    /// Registered clones of each repo in `repos` (same index).
    pub clones: Vec<usize>,
    /// Indices into `repos` that match the filter.
    pub rows: Vec<usize>,
    pub list: super::view::ListState,
    pub error: Option<String>,
    /// A Clone form is underneath, waiting for the chosen URL.
    pub for_form: bool,
}

impl AzurePicker {
    pub fn selected(&self) -> Option<&crate::azure::AzRepo> {
        self.rows.get(self.list.sel).map(|&i| &self.repos[i])
    }

    /// Re-apply the filter: every whitespace-separated word must appear in "project/name".
    pub fn refilter(&mut self) {
        let words: Vec<String> = self.filter.value.split_whitespace().map(str::to_lowercase).collect();
        let keep = |r: &crate::azure::AzRepo| {
            let hay = format!("{}/{}", r.project, r.name).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        };
        let prev = self.selected().map(|r| r.https_url.clone());
        self.rows = (0..self.repos.len()).filter(|&i| keep(&self.repos[i])).collect();
        self.list.sel = prev.and_then(|u| self.rows.iter().position(|&i| self.repos[i].https_url == u)).unwrap_or(0);
        self.list.clamp(self.rows.len());
        self.list.ensure_visible();
    }
}

#[derive(Debug, Clone)]
pub struct Confirm {
    pub title: String,
    pub lines: Vec<String>,
    pub danger: bool,
    /// Text the user must type before OK is enabled.
    pub require: Option<String>,
    pub input: TextInput,
    pub action: Action,
    pub ok_label: String,
    pub cancel_label: String,
    /// Run when the dialog is dismissed without accepting.
    pub on_cancel: Option<Action>,
}

impl Confirm {
    pub fn satisfied(&self) -> bool {
        match &self.require {
            Some(r) => self.input.value.trim() == r,
            None => true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogView {
    pub title: String,
    pub lines: Vec<String>,
    /// The running op this window follows, if any.
    pub op_id: Option<u64>,
    /// None while running; Some(success) when finished.
    pub done: Option<bool>,
    pub offset: usize,
    pub follow: bool,
    pub height: usize,
    pub last_progress: bool,
}

impl LogView {
    pub fn new(title: impl Into<String>, op_id: Option<u64>) -> Self {
        Self {
            title: title.into(),
            lines: Vec::new(),
            op_id,
            done: None,
            offset: 0,
            follow: true,
            height: 10,
            last_progress: false,
        }
    }

    pub fn push(&mut self, line: String, progress: bool) {
        if progress && self.last_progress {
            if let Some(l) = self.lines.last_mut() {
                *l = line;
            }
        } else {
            self.lines.push(line);
        }
        self.last_progress = progress;
    }
}

#[derive(Debug, Clone)]
pub struct ImportItem {
    pub path: PathBuf,
    pub checked: bool,
    pub already: bool,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub root: PathBuf,
    pub items: Vec<ImportItem>,
    pub sel: usize,
    pub offset: usize,
    pub height: usize,
    pub loading: bool,
}

#[derive(Debug, Clone)]
pub enum Modal {
    Menu(Menu),
    Form(Form),
    Confirm(Confirm),
    Log(LogView),
    Import(Import),
    Azure(AzurePicker),
    Help { offset: usize },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Form {
        let opts = ["fable", "opus", "sonnet", "haiku"].map(String::from).to_vec();
        Form::new(
            "T",
            FormKind::AddRemote,
            vec![Field::combo("Model", "", opts), Field::text("Hidden", ""), Field::text("Last", "")],
        )
    }

    #[test]
    fn filtered_options_match_case_insensitively() {
        let mut f = form();
        assert_eq!(f.filtered_options(0).len(), 4);
        f.fields[0].input.set("SON");
        assert_eq!(f.filtered_options(0), ["sonnet"]);
        f.fields[0].input.set("o");
        assert_eq!(f.filtered_options(0), ["opus", "sonnet"]);
        // An exact value shows everything so the list stays a picker.
        f.fields[0].input.set("Opus");
        assert_eq!(f.filtered_options(0).len(), 4);
        f.open_dropdown(0);
        assert_eq!(f.dropdown.unwrap().sel, 1);
    }

    #[test]
    fn pick_and_step() {
        let mut f = form();
        f.open_dropdown(0);
        f.step_dropdown(2);
        f.step_dropdown(10);
        assert_eq!(f.dropdown.unwrap().sel, 3);
        assert!(f.pick_option(3));
        assert_eq!(f.value(0), "haiku");
        assert!(f.dropdown.is_none());
        // Text fields have no dropdown.
        f.open_dropdown(2);
        assert!(f.dropdown.is_none());
    }

    #[test]
    fn focus_skips_hidden_fields() {
        let mut f = form();
        f.set_hidden(1, true);
        f.move_focus(1);
        assert_eq!(f.focus, 2);
        f.move_focus(1);
        assert_eq!(f.focus, 0);
        f.move_focus(-1);
        assert_eq!(f.focus, 2);
        f.focus = 1;
        f.set_hidden(1, true);
        assert_eq!(f.focus, 2);
    }

    #[test]
    fn focus_skips_disabled_fields() {
        let mut f = form();
        f.set_disabled(1, true);
        f.move_focus(1);
        assert_eq!(f.focus, 2);
        f.move_focus(-1);
        assert_eq!(f.focus, 0);
        f.focus = 1;
        f.set_disabled(1, true);
        assert_eq!(f.focus, 2);
        f.set_disabled(1, false);
        f.move_focus(-1);
        assert_eq!(f.focus, 1);
    }
}
