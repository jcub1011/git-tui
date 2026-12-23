//! Keyboard and mouse handling.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::actions::{Action, AliasTarget, FormKind};
use super::modal::{AzureFocus, AzurePicker, FieldKind, Modal};
use super::view::{DetailMode, DiffRow, RefRow};
use super::{App, Drag, TextSel};
use crate::git::ops;
use crate::ui::hit::{Button, Column, Hit, ModalHit, Pane, ScrollTarget, Split};
use crate::workspace::tree::TreeRow;

const DOUBLE_CLICK: Duration = Duration::from_millis(450);
const WHEEL_STEP: isize = 3;

impl App {
    pub fn handle_input(&mut self, ev: Event) {
        // Any input other than plain movement dismisses the tooltip until the mouse moves on.
        if !matches!(ev, Event::Mouse(MouseEvent { kind: MouseEventKind::Moved, .. })) {
            self.hover = None;
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                self.text_sel = None;
                self.handle_key(k)
            }
            Event::Mouse(m) => self.handle_mouse(m),
            Event::Paste(s) => self.handle_paste(&s),
            _ => {}
        }
    }

    fn handle_paste(&mut self, s: &str) {
        if let Some(Modal::Form(mut f)) = self.modals.pop_if(|m| matches!(m, Modal::Form(_))) {
            if let Some(field) = f.fields.get_mut(f.focus)
                && field.kind != FieldKind::Check
                && !field.disabled
            {
                field.input.insert_str(s.trim());
                field.touched = true;
            }
            Self::form_changed(&mut f);
            self.after_form_changed(&mut f);
            self.modals.push(Modal::Form(f));
            return;
        }
        if let Some(m) = self.modals.last_mut() {
            match m {
                Modal::Confirm(c) if c.require.is_some() => c.input.insert_str(s.trim()),
                Modal::Azure(az) => match az.focus {
                    AzureFocus::Org => az.org.insert_str(s.trim()),
                    AzureFocus::Filter => {
                        az.filter.insert_str(s.trim());
                        az.refilter();
                    }
                },
                _ => {}
            }
            return;
        }
        match self.focus {
            Pane::Message => {
                if self.ai_busy() {
                    return;
                }
                if let Some(v) = &mut self.view {
                    v.message.insert_str(s);
                }
            }
            Pane::Refs => {
                if let Some(v) = &mut self.view
                    && v.filter_active
                {
                    v.filter.insert_str(s);
                    v.rebuild_ref_rows();
                }
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------------------------------
    // Keyboard
    // ---------------------------------------------------------------------------------------

    fn handle_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            // Ctrl+C copies a selection in the commit message box; otherwise it quits.
            let copying = self.modals.is_empty()
                && self.focus == Pane::Message
                && self.view.as_ref().is_some_and(|v| v.message.selection().is_some());
            if copying {
                self.dispatch(Action::MessageCopy);
            } else {
                self.quit = true;
            }
            return;
        }
        if !self.modals.is_empty() {
            self.modal_key(k);
            return;
        }
        if self.focus == Pane::Message {
            self.message_key(k);
            return;
        }
        if self.focus == Pane::Refs && self.view.as_ref().is_some_and(|v| v.filter_active) {
            let v = self.view.as_mut().expect("checked");
            match k.code {
                KeyCode::Esc => {
                    v.filter.set("");
                    v.filter_active = false;
                }
                KeyCode::Enter | KeyCode::Down | KeyCode::Up => v.filter_active = false,
                _ => {
                    v.filter.handle_key(&k);
                }
            }
            v.refs_list.sel = 0;
            v.refs_list.offset = 0;
            v.rebuild_ref_rows();
            return;
        }

        // Global keys.
        match k.code {
            KeyCode::Esc if self.drawer_open() && !self.refs_filtered() => return self.close_drawer(),
            KeyCode::Char('q') => return self.dispatch(Action::Quit),
            KeyCode::Char('?') | KeyCode::F(1) => return self.dispatch(Action::Help),
            KeyCode::Tab => return self.cycle_focus(1),
            KeyCode::BackTab => return self.cycle_focus(-1),
            KeyCode::F(5) => return self.dispatch(Action::Refresh),
            KeyCode::Char('r') if ctrl => return self.dispatch(Action::Refresh),
            KeyCode::Char('o') if ctrl => return self.dispatch(Action::AddExistingBrowse),
            KeyCode::Char('L') => return self.dispatch(Action::ShowLog),
            KeyCode::F(2) => return self.toggle_repos_pane(),
            KeyCode::F(3) => return self.toggle_refs_pane(),
            KeyCode::Char('1') => return self.set_focus(Pane::Repos),
            KeyCode::Char('2') => return self.set_focus(Pane::Refs),
            KeyCode::Char('3') => return self.set_focus(Pane::Graph),
            KeyCode::Char('4') => return self.set_focus(Pane::Detail),
            KeyCode::Char('5') => return self.set_focus(Pane::Diff),
            _ => {}
        }
        if self.view.is_some() && self.focus != Pane::Repos {
            match k.code {
                KeyCode::Char('f') => return self.dispatch(Action::Fetch),
                KeyCode::Char('p') => return self.dispatch(Action::Pull),
                KeyCode::Char('P') => return self.dispatch(Action::Push { force: false }),
                KeyCode::Char('c') => {
                    self.set_focus(Pane::Message);
                    return;
                }
                KeyCode::Char('z') => {
                    if let Some(v) = &mut self.view
                        && v.diff.is_some()
                    {
                        v.diff_maximized = !v.diff_maximized;
                    }
                    return;
                }
                _ => {}
            }
        }

        match self.focus {
            Pane::Repos => self.repos_key(k),
            Pane::Refs => self.refs_key(k),
            Pane::Graph => self.graph_key(k),
            Pane::Detail => self.detail_key(k),
            Pane::Diff => self.diff_key(k),
            Pane::Message => {}
        }
    }

    /// Whether Repos or Branches is open as a drawer: in the compact layout, exactly while it has
    /// the focus.
    pub fn drawer_open(&self) -> bool {
        self.compact && matches!(self.focus, Pane::Repos | Pane::Refs)
    }

    /// Close the drawer, if one is open, by moving the focus to the panes behind it.
    pub fn close_drawer(&mut self) {
        if self.drawer_open() {
            let maximized = self.view.as_ref().is_some_and(|v| v.diff_maximized && v.diff.is_some());
            self.focus = if maximized { Pane::Diff } else { Pane::Graph };
        }
    }

    /// Switch between the compact layout and columns. Neither starts with a drawer open or with
    /// the focus on a hidden pane.
    pub fn set_compact(&mut self, compact: bool) {
        if compact == self.compact {
            return;
        }
        self.compact = compact;
        self.close_drawer();
        let hidden = match self.focus {
            Pane::Repos => !self.config.ui.show_repos,
            Pane::Refs => !self.config.ui.show_refs,
            _ => false,
        };
        if hidden && self.view.is_some() {
            self.focus = Pane::Graph;
        }
    }

    fn toggle_drawer(&mut self, p: Pane) {
        if self.focus == p { self.close_drawer() } else { self.set_focus(p) }
    }

    /// Whether Branches has the focus and a filter that Esc should clear first.
    fn refs_filtered(&self) -> bool {
        self.focus == Pane::Refs && self.view.as_ref().is_some_and(|v| !v.filter.value.is_empty())
    }

    pub fn set_focus(&mut self, p: Pane) {
        let ok = match p {
            Pane::Repos => self.config.ui.show_repos || self.compact,
            Pane::Refs => (self.config.ui.show_refs || self.compact) && self.view.is_some(),
            Pane::Graph | Pane::Detail | Pane::Message => self.view.is_some(),
            Pane::Diff => self.view.as_ref().is_some_and(|v| v.diff.is_some()),
        };
        if ok {
            self.focus = p;
        }
    }

    fn cycle_focus(&mut self, dir: isize) {
        if self.drawer_open() {
            return self.close_drawer();
        }
        let mut order = Vec::new();
        let maximized = self.view.as_ref().is_some_and(|v| v.diff_maximized && v.diff.is_some());
        if !maximized {
            if self.config.ui.show_repos && !self.compact {
                order.push(Pane::Repos);
            }
            if self.view.is_some() {
                if self.config.ui.show_refs && !self.compact {
                    order.push(Pane::Refs);
                }
                order.push(Pane::Graph);
                order.push(Pane::Detail);
            }
        }
        if self.view.as_ref().is_some_and(|v| v.diff.is_some()) {
            order.push(Pane::Diff);
        }
        if order.is_empty() {
            return;
        }
        let cur = order.iter().position(|p| *p == self.focus).unwrap_or(0) as isize;
        let next = (cur + dir).rem_euclid(order.len() as isize) as usize;
        self.focus = order[next];
    }

    /// Show or hide the Repos column; in the compact layout, open or close its drawer.
    pub fn toggle_repos_pane(&mut self) {
        if self.compact {
            return self.toggle_drawer(Pane::Repos);
        }
        self.config.ui.show_repos = !self.config.ui.show_repos;
        if !self.config.ui.show_repos && self.focus == Pane::Repos {
            self.focus = Pane::Graph;
        }
        if self.config.ui.show_repos && self.view.is_none() {
            self.focus = Pane::Repos;
        }
        self.persist_ui();
    }

    /// Like [`App::toggle_repos_pane`], for Branches.
    pub fn toggle_refs_pane(&mut self) {
        if self.compact {
            return self.toggle_drawer(Pane::Refs);
        }
        self.config.ui.show_refs = !self.config.ui.show_refs;
        if !self.config.ui.show_refs && self.focus == Pane::Refs {
            self.focus = Pane::Graph;
        }
        self.persist_ui();
    }

    /// Movement keys shared by every list. Returns the delta to apply, or None.
    fn nav_delta(k: &KeyEvent, page: usize) -> Option<isize> {
        let page = page.max(1) as isize;
        match k.code {
            KeyCode::Down | KeyCode::Char('j') => Some(1),
            KeyCode::Up | KeyCode::Char('k') => Some(-1),
            KeyCode::PageDown => Some(page),
            KeyCode::PageUp => Some(-page),
            KeyCode::Char('d') if k.modifiers.contains(KeyModifiers::CONTROL) => Some(page / 2),
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => Some(-page / 2),
            KeyCode::Home | KeyCode::Char('g') => Some(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => Some(isize::MAX / 2),
            _ => None,
        }
    }

    fn is_menu_key(k: &KeyEvent) -> bool {
        matches!(k.code, KeyCode::Char('m') | KeyCode::Menu)
            || (k.code == KeyCode::F(10) && k.modifiers.contains(KeyModifiers::SHIFT))
    }

    /// Where to open a keyboard-invoked context menu: next to the row.
    fn menu_pos_for(&self, hit: Hit) -> (u16, u16) {
        match self.hits.rect_of(hit) {
            Some(r) => (r.x + 2, r.y + 1),
            None => (self.areas.main.x + self.areas.main.width / 3, self.areas.main.y + self.areas.main.height / 3),
        }
    }

    fn repos_key(&mut self, k: KeyEvent) {
        let len = self.tree_rows.len();
        if let Some(d) = Self::nav_delta(&k, self.tree_list.height) {
            self.tree_list.move_by(d, len);
            return;
        }
        let sel = self.tree_list.sel;
        let row = self.tree_rows.get(sel).cloned();
        let clone_path = match &row {
            Some(TreeRow::Clone { entry, .. }) => Some(self.entries[*entry].path.clone()),
            _ => None,
        };
        if Self::is_menu_key(&k) {
            let (x, y) = self.menu_pos_for(Hit::TreeRow(sel));
            return self.tree_menu(sel, x, y);
        }
        match k.code {
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                self.tree_activate(sel);
                if matches!(row, Some(TreeRow::Clone { .. } | TreeRow::Worktree { .. })) && self.view.is_some() {
                    self.focus = Pane::Graph;
                }
            }
            KeyCode::Char(' ') => {
                if let Some(TreeRow::Group { key, .. }) = row {
                    self.dispatch(Action::ToggleGroup(key));
                } else {
                    self.tree_activate(sel);
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                // Jump to the parent group.
                if let Some(i) = (0..sel).rev().find(|&i| matches!(self.tree_rows[i], TreeRow::Group { .. }))
                    && matches!(row, Some(TreeRow::Clone { depth: 1.., .. } | TreeRow::Worktree { .. }))
                {
                    self.tree_list.sel = i;
                    self.tree_list.ensure_visible();
                }
            }
            KeyCode::Char('c') => self.dispatch(Action::OpenForm(FormKind::CloneNew)),
            KeyCode::Char('a') => self.dispatch(Action::OpenForm(FormKind::AddExisting)),
            KeyCode::Char('C') => self.dispatch(Action::BrowseAzure),
            KeyCode::Char('R') => match &row {
                Some(TreeRow::Clone { .. }) => {
                    if let Some(p) = clone_path {
                        self.dispatch(Action::OpenForm(FormKind::Alias(AliasTarget::Clone(p))));
                    }
                }
                Some(TreeRow::Group { key, .. }) if key != crate::workspace::tree::NO_REMOTE_KEY => {
                    self.dispatch(Action::OpenForm(FormKind::Alias(AliasTarget::Group(key.clone()))));
                }
                _ => {}
            },
            KeyCode::Char('x') | KeyCode::Delete => {
                if let Some(p) = clone_path {
                    self.dispatch(Action::confirm(
                        "Remove Repo",
                        vec![
                            format!("Remove {} from the list?", p.display()),
                            "The files on disk are not touched.".into(),
                        ],
                        Action::RemoveRepo(p),
                    ));
                }
            }
            KeyCode::Char('D') => {
                if let Some(p) = clone_path {
                    self.dispatch(Action::DeleteRepoAsk(p));
                }
            }
            KeyCode::Char('f') => {
                if let Some(p) = clone_path {
                    self.dispatch(Action::run(ops::fetch_all(&p), &p));
                } else if let Some(TreeRow::Group { key, .. }) = row {
                    self.dispatch(Action::FetchGroup(key));
                }
            }
            KeyCode::Char('p') => {
                if let Some(p) = clone_path {
                    self.dispatch(Action::run(ops::pull(&p), &p));
                }
            }
            KeyCode::Char('o') => {
                if let Some(p) = clone_path {
                    self.dispatch(Action::OpenExplorer(p));
                }
            }
            KeyCode::Char('t') => {
                if let Some(p) = clone_path {
                    self.dispatch(Action::OpenTerminal(p));
                }
            }
            _ => {}
        }
    }

    fn refs_key(&mut self, k: KeyEvent) {
        let Some(v) = &mut self.view else { return };
        let len = v.ref_rows.len();
        if let Some(d) = Self::nav_delta(&k, v.refs_list.height) {
            v.refs_list.move_by(d, len);
            return;
        }
        let sel = v.refs_list.sel;
        let row = v.ref_rows.get(sel).cloned();
        if Self::is_menu_key(&k) {
            let (x, y) = self.menu_pos_for(Hit::RefRow(sel));
            return self.ref_menu(sel, x, y);
        }
        match k.code {
            KeyCode::Char('/') => {
                v.filter_active = true;
            }
            KeyCode::Esc => {
                if !v.filter.value.is_empty() {
                    v.filter.set("");
                    v.rebuild_ref_rows();
                }
            }
            KeyCode::Enter => self.ref_activate(sel),
            KeyCode::Char(' ') => {
                if let Some(RefRow::Section(..) | RefRow::Remote(_) | RefRow::Folder { .. }) = row {
                    self.ref_activate(sel)
                }
            }
            KeyCode::Char('n') => {
                let start = self.selected_ref_name().unwrap_or_else(|| "HEAD".into());
                self.dispatch(Action::OpenForm(FormKind::NewBranch { start }));
            }
            KeyCode::Char('R') => {
                if let Some(RefRow::Local(i)) = row {
                    let old = v.refs.as_ref().map(|r| r.locals[i].name.clone()).unwrap_or_default();
                    self.dispatch(Action::OpenForm(FormKind::RenameBranch { old }));
                }
            }
            KeyCode::Char('t') => {
                let target = self.selected_ref_name().unwrap_or_else(|| "HEAD".into());
                self.dispatch(Action::OpenForm(FormKind::NewTag { target }));
            }
            KeyCode::Char('a') => {
                // Context-aware "add" for the section the cursor is in.
                let sec = self.view.as_ref().and_then(|v| {
                    v.ref_rows[..=sel.min(v.ref_rows.len().saturating_sub(1))].iter().rev().find_map(|r| match r {
                        RefRow::Section(s, _) => Some(*s),
                        _ => None,
                    })
                });
                use super::view::RefSection as S;
                let kind = match sec {
                    Some(S::Remotes) => FormKind::AddRemote,
                    Some(S::Tags) => FormKind::NewTag { target: "HEAD".into() },
                    Some(S::Stashes) => FormKind::Stash,
                    Some(S::Worktrees) => FormKind::AddWorktree { start: "HEAD".into() },
                    Some(S::Submodules) => FormKind::AddSubmodule,
                    _ => FormKind::NewBranch { start: "HEAD".into() },
                };
                self.dispatch(Action::OpenForm(kind));
            }
            _ => {}
        }
    }

    /// Name of the selected branch/tag (a valid start point), if any.
    fn selected_ref_name(&self) -> Option<String> {
        let v = self.view.as_ref()?;
        let refs = v.refs.as_ref()?;
        match v.ref_rows.get(v.refs_list.sel)? {
            RefRow::Local(i) => Some(refs.locals[*i].name.clone()),
            RefRow::RemoteBranch(r, b) => Some(refs.remotes[*r].branches[*b].name.clone()),
            RefRow::Tag(i) => Some(refs.tags[*i].name.clone()),
            _ => None,
        }
    }

    fn graph_key(&mut self, k: KeyEvent) {
        let Some(v) = &mut self.view else { return };
        let len = v.graph_len();
        if let Some(d) = Self::nav_delta(&k, v.graph.height) {
            v.graph.move_by(d, len);
            self.on_graph_select();
            return;
        }
        let sel = v.graph.sel;
        let oid = v.selected_commit().map(|c| c.oid.to_string());
        if Self::is_menu_key(&k) {
            let (x, y) = self.menu_pos_for(Hit::GraphRow(sel));
            return self.graph_menu(sel, x, y);
        }
        match k.code {
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.set_focus(Pane::Detail),
            KeyCode::Char('a') => self.dispatch(Action::ToggleAllBranches),
            KeyCode::Char('n') => {
                self.dispatch(Action::OpenForm(FormKind::NewBranch { start: oid.unwrap_or_else(|| "HEAD".into()) }))
            }
            KeyCode::Char('t') => {
                self.dispatch(Action::OpenForm(FormKind::NewTag { target: oid.unwrap_or_else(|| "HEAD".into()) }))
            }
            KeyCode::Char('S') => self.dispatch(Action::OpenForm(FormKind::Stash)),
            KeyCode::Char('@') => {
                // Jump to HEAD.
                if let Some(o) = v.refs.as_ref().and_then(|r| r.head_oid) {
                    self.dispatch(Action::JumpTo(o));
                }
            }
            _ => {}
        }
    }

    fn detail_key(&mut self, k: KeyEvent) {
        let Some(v) = &mut self.view else { return };
        let len = v.detail_rows.len();
        // Shift+arrows extend a file-range selection, like the diff pane's line ranges.
        if k.modifiers.contains(KeyModifiers::SHIFT) && matches!(k.code, KeyCode::Up | KeyCode::Down) {
            if matches!(v.detail, DetailMode::Wip) && v.detail_anchor.is_none() {
                v.detail_anchor = Some(v.detail_list.sel);
            }
            v.detail_list.move_by(if k.code == KeyCode::Up { -1 } else { 1 }, len);
            self.open_selected_diff();
            return;
        }
        if let Some(d) = Self::nav_delta(&k, v.detail_list.height) {
            v.clear_multi_select();
            v.detail_list.move_by(d, len);
            self.open_selected_diff();
            return;
        }
        let sel = v.detail_list.sel;
        if Self::is_menu_key(&k) {
            let (x, y) = self.menu_pos_for(Hit::DetailRow(sel));
            return self.detail_menu(sel, x, y);
        }
        match k.code {
            KeyCode::Enter | KeyCode::Char(' ') => self.detail_activate(sel),
            KeyCode::Char('s') => self.stage_selected(true),
            KeyCode::Char('u') => self.stage_selected(false),
            KeyCode::Char('S') => self.stage_all(true),
            KeyCode::Char('U') => self.stage_all(false),
            KeyCode::Char('d') => self.discard_selected(),
            KeyCode::Char('A') => self.dispatch(Action::ToggleAmend),
            KeyCode::Char('t') => self.dispatch(Action::ToggleFileTree),
            KeyCode::Char('v') => {
                if let Some(v) = &mut self.view
                    && matches!(v.detail, DetailMode::Wip)
                {
                    v.detail_anchor = if v.detail_anchor.is_some() { None } else { Some(sel) };
                }
            }
            KeyCode::Esc => {
                if let Some(v) = &mut self.view {
                    v.clear_multi_select();
                }
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.open_selected_diff();
                self.set_focus(Pane::Diff);
            }
            KeyCode::Left | KeyCode::Char('h') => self.set_focus(Pane::Graph),
            _ => {}
        }
    }

    fn diff_key(&mut self, k: KeyEvent) {
        let Some(v) = &mut self.view else { return };
        let Some(d) = &mut v.diff else { return };
        let len = d.rows.len();
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        // Shift+arrows extend a selection, like a text editor.
        if shift && matches!(k.code, KeyCode::Up | KeyCode::Down) {
            if d.anchor.is_none() {
                d.anchor = Some(d.list.sel);
            }
            d.list.move_by(if k.code == KeyCode::Up { -1 } else { 1 }, len);
            return;
        }
        if let Some(delta) = Self::nav_delta(&k, d.list.height) {
            d.list.move_by(delta, len);
            return;
        }
        if Self::is_menu_key(&k) {
            let sel = d.list.sel;
            let (x, y) = self.menu_pos_for(Hit::DiffRow(sel));
            return self.diff_menu(x, y);
        }
        match k.code {
            KeyCode::Char('v') => {
                d.anchor = if d.anchor.is_some() { None } else { Some(d.list.sel) };
            }
            KeyCode::Char(' ') | KeyCode::Char('s') | KeyCode::Enter => self.dispatch(Action::DiffApply),
            KeyCode::Char('u') if d.source == crate::git::read::DiffSource::Staged => self.dispatch(Action::DiffApply),
            KeyCode::Char('d') => self.dispatch(Action::DiffDiscard),
            KeyCode::Char('y') => self.dispatch(Action::DiffCopy),
            KeyCode::Char('H') => {
                if let Some(h) = d.cursor_hunk()
                    && let Some(row) = d.rows.iter().position(|r| *r == DiffRow::Hunk(h))
                {
                    d.list.sel = row;
                    d.anchor = None;
                    self.dispatch(Action::DiffApply);
                }
            }
            KeyCode::Char(']') | KeyCode::Char('}') => {
                let cur = d.list.sel;
                if let Some(i) =
                    d.rows.iter().enumerate().skip(cur + 1).find(|(_, r)| matches!(r, DiffRow::Hunk(_))).map(|(i, _)| i)
                {
                    d.list.sel = i;
                    d.list.offset = i;
                }
            }
            KeyCode::Char('[') | KeyCode::Char('{') => {
                let cur = d.list.sel;
                if let Some(i) = (0..cur).rev().find(|&i| matches!(d.rows[i], DiffRow::Hunk(_))) {
                    d.list.sel = i;
                    d.list.offset = i;
                }
            }
            KeyCode::Left | KeyCode::Char('h') => d.hscroll = d.hscroll.saturating_sub(8),
            KeyCode::Right | KeyCode::Char('l') => d.hscroll += 8,
            KeyCode::Char('w') => {
                d.ignore_ws = !d.ignore_ws;
                v.ignore_ws = d.ignore_ws;
                self.load_diff();
            }
            KeyCode::Esc => {
                if d.anchor.is_some() {
                    d.anchor = None;
                } else {
                    self.dispatch(Action::DiffClose);
                }
            }
            _ => {}
        }
    }

    fn message_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let ai_pending = self.view.as_ref().is_some_and(|v| v.ai_pending);
        match k.code {
            KeyCode::Esc if ai_pending => self.dispatch(Action::AiCancel),
            KeyCode::Esc => self.focus = Pane::Detail,
            KeyCode::Tab => self.cycle_focus(1),
            KeyCode::Char('s') if ctrl => self.dispatch(Action::Commit),
            KeyCode::Enter if ctrl || alt => self.dispatch(Action::Commit),
            KeyCode::Char('a') if ctrl => self.dispatch(Action::ToggleAmend),
            KeyCode::Char('g') if ctrl => self.dispatch(Action::AiCommitMessage),
            KeyCode::Char('z') if ctrl => self.dispatch(Action::AiUndo),
            KeyCode::Char('x') if ctrl && !ai_pending => self.dispatch(Action::MessageCut),
            // The box is read-only until the generated message arrives or is canceled.
            _ if ai_pending => {
                self.ai_busy();
            }
            _ => {
                if let Some(v) = &mut self.view {
                    let before = v.message_backup.is_some().then(|| v.message.lines.clone());
                    v.message.handle_key(&k);
                    // Once the generated text is edited, Ctrl+Z would throw the edits away.
                    if before.is_some_and(|b| b != v.message.lines) {
                        v.message_backup = None;
                    }
                }
            }
        }
    }

    fn modal_key(&mut self, k: KeyEvent) {
        let Some(m) = self.modals.pop() else { return };
        match m {
            Modal::Menu(mut menu) => match k.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                    menu.step(1);
                    self.modals.push(Modal::Menu(menu));
                }
                KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                    menu.step(-1);
                    self.modals.push(Modal::Menu(menu));
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    if let Some(a) = menu.items.get(menu.sel).and_then(|i| i.action.clone()) {
                        self.dispatch(a);
                    }
                }
                _ => self.modals.push(Modal::Menu(menu)),
            },
            Modal::Form(mut form) => {
                // A disabled field takes no input (focus normally never rests on one).
                let kind = form.fields.get(form.focus).filter(|f| !f.disabled).map(|f| f.kind);
                let alt = k.modifiers.contains(KeyModifiers::ALT);
                // An open dropdown takes navigation keys first.
                if form.dropdown.is_some() {
                    let handled = match k.code {
                        KeyCode::Esc => {
                            form.dropdown = None;
                            true
                        }
                        KeyCode::Down => {
                            form.step_dropdown(1);
                            true
                        }
                        KeyCode::Up if alt => {
                            form.dropdown = None;
                            true
                        }
                        KeyCode::Up => {
                            form.step_dropdown(-1);
                            true
                        }
                        KeyCode::PageDown => {
                            form.step_dropdown(crate::app::modal::DROPDOWN_ROWS as isize);
                            true
                        }
                        KeyCode::PageUp => {
                            form.step_dropdown(-(crate::app::modal::DROPDOWN_ROWS as isize));
                            true
                        }
                        KeyCode::Enter => {
                            let sel = form.dropdown.map(|d| d.sel).unwrap_or(0);
                            if form.pick_option(sel) {
                                Self::form_changed(&mut form);
                                self.after_form_changed(&mut form);
                            } else {
                                form.dropdown = None;
                            }
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        self.modals.push(Modal::Form(form));
                        return;
                    }
                }
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Down | KeyCode::F(4)
                        if kind == Some(FieldKind::Combo)
                            && (alt || k.code == KeyCode::F(4) || form.dropdown.is_none()) =>
                    {
                        let i = form.focus;
                        form.open_dropdown(i);
                        self.combo_opened(&mut form, i);
                    }
                    KeyCode::Char('o') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                        let target = form.browse_target();
                        self.modals.push(Modal::Form(form));
                        if let Some((i, b)) = target {
                            self.form_browse(i, b);
                        }
                        return;
                    }
                    KeyCode::Enter => {
                        if let Some(f) = self.submit_form(form) {
                            self.modals.push(Modal::Form(f));
                        }
                        return;
                    }
                    KeyCode::Tab if kind == Some(FieldKind::Path) => {
                        let field = &mut form.fields[form.focus];
                        let cands = field.input.complete_path();
                        field.touched = true;
                        form.hint = if cands.is_empty() {
                            None
                        } else {
                            Some(
                                cands.iter().take(8).cloned().collect::<Vec<_>>().join("  ")
                                    + if cands.len() > 8 { "  …" } else { "" },
                            )
                        };
                        Self::form_changed(&mut form);
                    }
                    KeyCode::Tab | KeyCode::Down => form.move_focus(1),
                    KeyCode::BackTab | KeyCode::Up => form.move_focus(-1),
                    KeyCode::Char(' ') if kind == Some(FieldKind::Check) => {
                        let f = &mut form.fields[form.focus];
                        f.checked = !f.checked;
                        Self::form_changed(&mut form);
                        self.after_form_changed(&mut form);
                    }
                    _ => {
                        if kind.is_some_and(|k| k != FieldKind::Check) {
                            let f = &mut form.fields[form.focus];
                            let before = f.input.value.clone();
                            if f.input.handle_key(&k) {
                                f.touched = true;
                                form.error = None;
                                // Typing in a combo field shows the matching suggestions.
                                if kind == Some(FieldKind::Combo) && form.fields[form.focus].input.value != before {
                                    let i = form.focus;
                                    form.open_dropdown(i);
                                    if let Some(d) = &mut form.dropdown {
                                        d.sel = 0;
                                        d.scroll = 0;
                                    }
                                }
                                Self::form_changed(&mut form);
                                self.after_form_changed(&mut form);
                            }
                        }
                    }
                }
                self.modals.push(Modal::Form(form));
            }
            Modal::Confirm(mut c) => {
                let typing = c.require.is_some();
                match k.code {
                    KeyCode::Esc => self.confirm_canceled(c.on_cancel),
                    KeyCode::Char('n') if !typing => self.confirm_canceled(c.on_cancel),
                    KeyCode::Enter | KeyCode::Char('y') if !typing || k.code == KeyCode::Enter => {
                        if c.satisfied() {
                            self.confirm_accepted(c.action);
                        } else {
                            self.modals.push(Modal::Confirm(c));
                        }
                    }
                    _ => {
                        if typing {
                            c.input.handle_key(&k);
                        }
                        self.modals.push(Modal::Confirm(c));
                    }
                }
            }
            Modal::Log(mut lv) => {
                let len = lv.lines.len();
                let h = lv.height.max(1);
                let max = len.saturating_sub(h);
                match k.code {
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => return,
                    KeyCode::Down | KeyCode::Char('j') => lv.offset = (lv.offset + 1).min(max),
                    KeyCode::Up | KeyCode::Char('k') => lv.offset = lv.offset.saturating_sub(1),
                    KeyCode::PageDown => lv.offset = (lv.offset + h).min(max),
                    KeyCode::PageUp => lv.offset = lv.offset.saturating_sub(h),
                    KeyCode::Home | KeyCode::Char('g') => lv.offset = 0,
                    KeyCode::End | KeyCode::Char('G') => lv.offset = max,
                    KeyCode::Char('c') | KeyCode::Char('y') => self.copy_text(lv.lines.join("\n")),
                    _ => {}
                }
                lv.follow = lv.offset >= max;
                self.modals.push(Modal::Log(lv));
            }
            Modal::Import(mut imp) => {
                let n = imp.items.len();
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => {
                        if !imp.loading {
                            self.submit_import(imp);
                        } else {
                            self.modals.push(Modal::Import(imp));
                        }
                        return;
                    }
                    KeyCode::Down | KeyCode::Char('j') if n > 0 => imp.sel = (imp.sel + 1).min(n - 1),
                    KeyCode::Up | KeyCode::Char('k') => imp.sel = imp.sel.saturating_sub(1),
                    KeyCode::Char(' ') => {
                        if let Some(it) = imp.items.get_mut(imp.sel)
                            && !it.already
                        {
                            it.checked = !it.checked;
                        }
                    }
                    KeyCode::Char('a') => {
                        let all = imp.items.iter().filter(|i| !i.already).all(|i| i.checked);
                        for it in imp.items.iter_mut().filter(|i| !i.already) {
                            it.checked = !all;
                        }
                    }
                    _ => {}
                }
                let h = imp.height.max(1);
                if imp.sel < imp.offset {
                    imp.offset = imp.sel;
                } else if imp.sel >= imp.offset + h {
                    imp.offset = imp.sel + 1 - h;
                }
                self.modals.push(Modal::Import(imp));
            }
            Modal::Azure(az) => self.azure_key(az, k),
            Modal::Help { mut offset } => match k.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Enter => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    offset += 1;
                    self.modals.push(Modal::Help { offset });
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    offset = offset.saturating_sub(1);
                    self.modals.push(Modal::Help { offset });
                }
                KeyCode::PageDown => self.modals.push(Modal::Help { offset: offset + 10 }),
                KeyCode::PageUp => self.modals.push(Modal::Help { offset: offset.saturating_sub(10) }),
                _ => self.modals.push(Modal::Help { offset }),
            },
        }
    }

    fn azure_key(&mut self, mut az: AzurePicker, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let len = az.rows.len();
        let page = az.list.height.max(1) as isize;
        match k.code {
            KeyCode::Esc => return,
            KeyCode::F(5) => {
                self.modals.push(Modal::Azure(az));
                return self.azure_load(true);
            }
            KeyCode::Char('r') if ctrl => {
                self.modals.push(Modal::Azure(az));
                return self.azure_load(true);
            }
            KeyCode::Tab | KeyCode::BackTab => {
                az.focus = if az.focus == AzureFocus::Org { AzureFocus::Filter } else { AzureFocus::Org };
            }
            KeyCode::Enter => {
                let focus = az.focus;
                self.modals.push(Modal::Azure(az));
                return match focus {
                    AzureFocus::Org => self.azure_load(false),
                    AzureFocus::Filter => self.azure_choose(),
                };
            }
            KeyCode::Down if az.focus == AzureFocus::Org => az.focus = AzureFocus::Filter,
            KeyCode::Down => az.list.move_by(1, len),
            KeyCode::Up => az.list.move_by(-1, len),
            KeyCode::PageDown => az.list.move_by(page, len),
            KeyCode::PageUp => az.list.move_by(-page, len),
            _ => match az.focus {
                AzureFocus::Org => {
                    if az.org.handle_key(&k) {
                        az.error = None;
                    }
                }
                AzureFocus::Filter => {
                    if az.filter.handle_key(&k) {
                        az.refilter();
                    }
                }
            },
        }
        self.modals.push(Modal::Azure(az));
    }

    // ---------------------------------------------------------------------------------------
    // Mouse
    // ---------------------------------------------------------------------------------------

    fn handle_mouse(&mut self, m: MouseEvent) {
        let (x, y) = (m.column, m.row);
        if matches!(
            m.kind,
            MouseEventKind::Down(_)
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight
        ) {
            self.text_sel = None;
        }
        // A click anywhere drops the commit message's selection (a click in it starts a new one),
        // except in a menu, which may be about to copy it.
        if m.kind == MouseEventKind::Down(MouseButton::Left)
            && self.modals.is_empty()
            && let Some(v) = &mut self.view
        {
            v.message.anchor = None;
        }
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some((rect, Hit::Text(area))) = self.hits.at_raw(x, y) {
                    self.text_sel = Some(TextSel { area, rect, anchor: (x, y), head: (x, y), text: String::new() });
                }
                let hit = self.hits.at(x, y).map(|(_, h)| h);
                let now = Instant::now();
                let double = matches!((self.last_click, hit), (Some((t, h0)), Some(h1)) if h0 == h1 && now.duration_since(t) < DOUBLE_CLICK);
                self.last_click = if double { None } else { hit.map(|h| (now, h)) };
                if let Some(h) = hit {
                    self.left_click(h, x, y, double, m.modifiers);
                }
                // After the click, which may have set a drag of its own (none of the hits text
                // covers do).
                if self.text_sel.is_some() {
                    self.drag = Some(Drag::Text);
                }
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if !self.modals.is_empty() {
                    if matches!(self.hits.at(x, y).map(|(_, h)| h), Some(Hit::Backdrop)) {
                        self.modals.pop();
                    }
                    return;
                }
                if let Some((_, h)) = self.hits.at(x, y) {
                    self.right_click(h, x, y);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => self.drag_to(x, y),
            MouseEventKind::Up(MouseButton::Left) => {
                if matches!(self.drag, Some(Drag::Split(_) | Drag::Column(_))) {
                    self.save_config();
                }
                if self.drag == Some(Drag::Text) {
                    self.finish_text_select();
                }
                if self.drag == Some(Drag::MessageSelect) {
                    self.finish_message_select();
                }
                self.drag = None;
            }
            MouseEventKind::Moved => {
                self.hover_at(x, y);
                // Hover highlight in menus.
                if let Some(Modal::Menu(menu)) = self.modals.last_mut()
                    && let Some((_, Hit::Modal(ModalHit::Item(i)))) = self.hits.at(x, y)
                    && menu.items.get(i).is_some_and(|it| it.action.is_some())
                {
                    menu.sel = i;
                }
            }
            MouseEventKind::ScrollDown => self.wheel(x, y, WHEEL_STEP),
            MouseEventKind::ScrollUp => self.wheel(x, y, -WHEEL_STEP),
            MouseEventKind::ScrollRight => self.hscroll(8),
            MouseEventKind::ScrollLeft => self.hscroll(-8),
            _ => {}
        }
    }

    /// Mouse released after a text drag: copy what was selected, or drop a selection that
    /// never grew past the clicked cell.
    fn finish_text_select(&mut self) {
        let Some(sel) = &self.text_sel else { return };
        if sel.anchor == sel.head || sel.text.is_empty() {
            self.text_sel = None;
            return;
        }
        let text = sel.text.clone();
        self.copy_text(text);
    }

    /// Mouse released after selecting in the commit message: copy the selection, or drop it
    /// if the click never moved.
    fn finish_message_select(&mut self) {
        let Some(v) = &mut self.view else { return };
        match v.message.selected_text() {
            Some(text) => self.copy_text(text),
            None => v.message.anchor = None,
        }
    }

    fn hscroll(&mut self, d: isize) {
        if let Some(diff) = self.view.as_mut().and_then(|v| v.diff.as_mut()) {
            diff.hscroll = (diff.hscroll as isize + d).max(0) as usize;
        }
    }

    fn left_click(&mut self, hit: Hit, x: u16, y: u16, double: bool, mods: KeyModifiers) {
        // Before the modal check: a modal's own scrollbar must not dismiss it.
        if let Hit::Scrollbar(t) = hit {
            return self.scrollbar_click(t, y);
        }
        if !self.modals.is_empty() {
            return self.modal_click(hit, double);
        }
        match hit {
            Hit::Splitter(Split::Message) if double => {
                self.config.ui.message_height = crate::config::DEFAULT_MESSAGE_HEIGHT;
                self.save_config();
            }
            Hit::Splitter(Split::CommitFiles) if double => {
                self.config.ui.commit_files_height = crate::config::DEFAULT_COMMIT_FILES_HEIGHT;
                self.save_config();
            }
            Hit::Splitter(Split::DetailRow) if double => {
                self.config.ui.detail_height = crate::config::DEFAULT_DETAIL_HEIGHT;
                self.save_config();
            }
            Hit::Splitter(s) => self.drag = Some(Drag::Split(s)),
            Hit::ColumnDivider(c) => {
                if double {
                    self.dispatch(Action::ResetHistoryColumn(c));
                } else {
                    self.drag = Some(Drag::Column(c));
                }
            }
            Hit::ColumnHeader(_) => self.set_focus(Pane::Graph),
            Hit::Pane(p) => {
                if p == Pane::Message {
                    self.focus = Pane::Message;
                    if let (Some(r), Some(v)) = (self.hits.rect_of(Hit::Pane(Pane::Message)), self.view.as_mut())
                        && !v.ai_pending
                    {
                        v.message.click((y - r.y) as usize, (x - r.x) as usize);
                        // Dragging from here selects.
                        v.message.anchor = Some((v.message.row, v.message.col));
                        self.drag = Some(Drag::MessageSelect);
                    }
                } else {
                    self.set_focus(p);
                }
            }
            Hit::TreeRow(i) => {
                self.focus = Pane::Repos;
                let was = self.tree_list.sel;
                self.tree_list.sel = i;
                match self.tree_rows.get(i) {
                    Some(TreeRow::Group { .. }) => {
                        if was == i || double {
                            self.tree_activate(i);
                        }
                    }
                    _ => {
                        if double {
                            self.tree_activate(i);
                        }
                    }
                }
            }
            Hit::RefRow(i) => {
                self.focus = Pane::Refs;
                let Some(v) = &mut self.view else { return };
                v.refs_list.sel = i;
                match v.ref_rows.get(i) {
                    Some(RefRow::Section(..) | RefRow::Remote(_) | RefRow::Folder { .. }) => self.ref_activate(i),
                    _ if double => self.ref_activate(i),
                    _ => {}
                }
            }
            Hit::GraphRow(i) => {
                self.focus = Pane::Graph;
                if let Some(v) = &mut self.view {
                    v.graph.sel = i;
                }
                self.on_graph_select();
                if double {
                    self.set_focus(Pane::Detail);
                }
            }
            Hit::DetailRow(i) => {
                self.focus = Pane::Detail;
                let shift = mods.contains(KeyModifiers::SHIFT);
                let ctrl = mods.contains(KeyModifiers::CONTROL);
                // A plain click on a section header or tree folder collapses or expands it.
                let toggle = (!shift && !ctrl)
                    .then(|| self.view.as_ref().and_then(|v| v.detail_rows.get(i)).and_then(|r| r.collapse_key()))
                    .flatten();
                if let Some(key) = toggle {
                    if let Some(v) = &mut self.view {
                        v.clear_multi_select();
                        v.detail_list.sel = i;
                    }
                    self.toggle_detail_collapse(&key);
                    self.open_selected_diff();
                    return;
                }
                if let Some(v) = &mut self.view {
                    let wip = matches!(v.detail, DetailMode::Wip);
                    if ctrl && wip {
                        // Ctrl+click adds or removes one file from the selection.
                        v.toggle_pick(i);
                    } else if shift && wip {
                        // Shift+click extends a file range from the current cursor.
                        if v.detail_anchor.is_none() {
                            v.detail_anchor = Some(v.detail_list.sel);
                        }
                        v.detail_list.sel = i;
                    } else {
                        v.clear_multi_select();
                        if wip {
                            self.drag = Some(Drag::DetailSelect);
                        }
                        v.detail_list.sel = i;
                    }
                }
                self.open_selected_diff();
                if double && !shift && !ctrl {
                    self.detail_activate(i);
                }
            }
            Hit::DiffRow(i) => {
                self.focus = Pane::Diff;
                let Some(d) = self.view.as_mut().and_then(|v| v.diff.as_mut()) else { return };
                d.anchor = None;
                d.list.sel = i;
                self.drag = Some(Drag::DiffSelect);
                if double && matches!(d.rows.get(i), Some(DiffRow::Hunk(_))) {
                    self.dispatch(Action::DiffApply);
                }
            }
            Hit::DrawerBackdrop => self.close_drawer(),
            Hit::Button(b) => self.button(b, x, y),
            Hit::Modal(_) | Hit::Backdrop | Hit::Scrollbar(_) | Hit::Text(_) => {}
        }
    }

    fn right_click(&mut self, hit: Hit, x: u16, y: u16) {
        match hit {
            Hit::ColumnHeader(_) | Hit::ColumnDivider(_) => self.history_header_menu(x, y),
            Hit::TreeRow(i) => {
                self.focus = Pane::Repos;
                self.tree_list.sel = i;
                self.tree_menu(i, x, y);
            }
            Hit::RefRow(i) => {
                self.focus = Pane::Refs;
                if let Some(v) = &mut self.view {
                    v.refs_list.sel = i;
                }
                self.ref_menu(i, x, y);
            }
            Hit::GraphRow(i) => {
                self.focus = Pane::Graph;
                if let Some(v) = &mut self.view {
                    v.graph.sel = i;
                }
                self.on_graph_select();
                self.graph_menu(i, x, y);
            }
            Hit::DetailRow(i) => {
                self.focus = Pane::Detail;
                if let Some(v) = &mut self.view
                    && !v.in_detail_selection(i)
                {
                    // Keep an existing selection if the click is inside it.
                    v.clear_multi_select();
                    v.detail_list.sel = i;
                }
                self.open_selected_diff();
                let sel = self.view.as_ref().map_or(i, |v| v.detail_list.sel);
                self.detail_menu(sel, x, y);
            }
            Hit::DiffRow(i) => {
                self.focus = Pane::Diff;
                if let Some(d) = self.view.as_mut().and_then(|v| v.diff.as_mut()) {
                    // Keep an existing range if the click is inside it.
                    if !d.in_selection(i) {
                        d.anchor = None;
                        d.list.sel = i;
                    }
                }
                self.diff_menu(x, y);
            }
            Hit::DrawerBackdrop => self.close_drawer(),
            Hit::Pane(Pane::Repos) => self.repos_header_menu(x, y),
            Hit::Pane(Pane::Message) | Hit::Button(Button::AiGenerate) => self.message_menu(x, y),
            Hit::Button(Button::ReposMenu) => self.repos_header_menu(x, y),
            _ => {}
        }
    }

    fn button(&mut self, b: Button, x: u16, y: u16) {
        let path = self.repo_path();
        match b {
            Button::ReposMenu => self.repos_header_menu(x, y + 1),
            Button::ToggleAllBranches => self.dispatch(Action::ToggleAllBranches),
            Button::Fetch => self.dispatch(Action::Fetch),
            Button::Pull => self.dispatch(Action::Pull),
            Button::Push => self.dispatch(Action::Push { force: false }),
            Button::NewBranch => self.dispatch(Action::OpenForm(FormKind::NewBranch { start: "HEAD".into() })),
            Button::Stash => self.dispatch(Action::OpenForm(FormKind::Stash)),
            Button::Pop => {
                let has = self.view.as_ref().and_then(|v| v.refs.as_ref()).is_some_and(|r| !r.stashes.is_empty());
                match (has, path) {
                    (true, Some(p)) => self.dispatch(Action::run(ops::stash_apply(&p, 0, true), &p)),
                    _ => self.toast_err("There are no stashes"),
                }
            }
            Button::StageAll => self.stage_all(true),
            Button::StageSelected => self.stage_selected_files(true),
            Button::UnstageSelected => self.stage_selected_files(false),
            Button::DiscardSelected => self.discard_selected_files(),
            Button::DiscardAll => self.discard_all(),
            Button::UnstageAll => self.stage_all(false),
            Button::ToggleFileTree => self.dispatch(Action::ToggleFileTree),
            Button::CollapseAllFolders | Button::ExpandAllFolders => {
                if let Some(v) = &mut self.view {
                    v.clear_multi_select();
                    v.set_all_folders_collapsed(b == Button::CollapseAllFolders);
                }
            }
            Button::Commit => self.dispatch(Action::Commit),
            Button::ToggleAmend => self.dispatch(Action::ToggleAmend),
            Button::AiGenerate => {
                let pending = self.view.as_ref().is_some_and(|v| v.ai_pending);
                self.dispatch(if pending { Action::AiCancel } else { Action::AiCommitMessage });
            }
            Button::SeqContinue => self.sequencer_action("continue"),
            Button::SeqAbort => self.sequencer_action("abort"),
            Button::SeqSkip => self.sequencer_action("skip"),
            Button::DiffClose => self.dispatch(Action::DiffClose),
            Button::DiffMaximize => {
                if let Some(v) = &mut self.view {
                    v.diff_maximized = !v.diff_maximized;
                }
            }
            Button::DiffApplyLines => self.dispatch(Action::DiffApply),
            Button::DiffDiscardLines => self.dispatch(Action::DiffDiscard),
            Button::DiffWhitespace => {
                if let Some(v) = &mut self.view {
                    v.ignore_ws = !v.ignore_ws;
                    if let Some(d) = &mut v.diff {
                        d.ignore_ws = v.ignore_ws;
                    }
                }
                self.load_diff();
            }
            Button::DiffHunk(h) => {
                if let Some(d) = self.view.as_mut().and_then(|v| v.diff.as_mut())
                    && let Some(row) = d.rows.iter().position(|r| *r == DiffRow::Hunk(h))
                {
                    d.list.sel = row;
                    d.anchor = None;
                }
                self.focus = Pane::Diff;
                self.dispatch(Action::DiffApply);
            }
            Button::ShowRepos => self.toggle_repos_pane(),
            Button::ShowRefs => self.toggle_refs_pane(),
            Button::Help => self.dispatch(Action::Help),
            Button::ErrorToast => self.dispatch(Action::ShowLog),
        }
    }

    fn modal_click(&mut self, hit: Hit, double: bool) {
        let Some(m) = self.modals.pop() else { return };
        match (m, hit) {
            (m, Hit::Backdrop) => {
                // Clicking outside closes menus and help; dialogs need an explicit choice.
                if !matches!(m, Modal::Menu(_) | Modal::Help { .. }) {
                    self.modals.push(m);
                }
            }
            (Modal::Menu(menu), Hit::Modal(ModalHit::Item(i))) => {
                if let Some(a) = menu.items.get(i).and_then(|it| it.action.clone()) {
                    self.dispatch(a);
                } else {
                    self.modals.push(Modal::Menu(menu));
                }
            }
            (Modal::Form(mut form), Hit::Modal(h)) => match h {
                ModalHit::Browse(i) => {
                    let b = form.fields.get(i).and_then(|f| f.browse);
                    self.modals.push(Modal::Form(form));
                    if let Some(b) = b {
                        self.form_browse(i, b);
                    }
                }
                ModalHit::Field(i) if form.fields.get(i).is_some_and(|f| f.disabled) => {
                    self.modals.push(Modal::Form(form));
                }
                ModalHit::Field(i) => {
                    form.focus = i;
                    form.dropdown = None;
                    if form.fields.get(i).is_some_and(|f| f.kind == FieldKind::Check) {
                        form.fields[i].checked = !form.fields[i].checked;
                        Self::form_changed(&mut form);
                        self.after_form_changed(&mut form);
                    }
                    self.modals.push(Modal::Form(form));
                }
                ModalHit::DropToggle(i) => {
                    form.focus = i;
                    if form.dropdown.is_some_and(|d| d.field == i) {
                        form.dropdown = None;
                    } else {
                        form.open_dropdown(i);
                        self.combo_opened(&mut form, i);
                    }
                    self.modals.push(Modal::Form(form));
                }
                ModalHit::Option(n) => {
                    if form.pick_option(n) {
                        Self::form_changed(&mut form);
                        self.after_form_changed(&mut form);
                    }
                    self.modals.push(Modal::Form(form));
                }
                ModalHit::Body => {
                    form.dropdown = None;
                    self.modals.push(Modal::Form(form));
                }
                ModalHit::Ok => {
                    if let Some(f) = self.submit_form(form) {
                        self.modals.push(Modal::Form(f));
                    }
                }
                ModalHit::Cancel => {}
                _ => self.modals.push(Modal::Form(form)),
            },
            (Modal::Confirm(c), Hit::Modal(h)) => match h {
                ModalHit::Ok if c.satisfied() => self.confirm_accepted(c.action),
                ModalHit::Cancel => self.confirm_canceled(c.on_cancel),
                _ => self.modals.push(Modal::Confirm(c)),
            },
            (Modal::Log(lv), Hit::Modal(h)) => match h {
                ModalHit::Ok | ModalHit::Cancel => {}
                ModalHit::Extra => {
                    self.copy_text(lv.lines.join("\n"));
                    self.modals.push(Modal::Log(lv));
                }
                _ => self.modals.push(Modal::Log(lv)),
            },
            (Modal::Import(mut imp), Hit::Modal(h)) => match h {
                ModalHit::Item(i) => {
                    imp.sel = i;
                    if let Some(it) = imp.items.get_mut(i)
                        && !it.already
                    {
                        it.checked = !it.checked;
                    }
                    let _ = double;
                    self.modals.push(Modal::Import(imp));
                }
                ModalHit::Ok if !imp.loading => self.submit_import(imp),
                ModalHit::Cancel => {}
                ModalHit::Extra => {
                    let all = imp.items.iter().filter(|i| !i.already).all(|i| i.checked);
                    for it in imp.items.iter_mut().filter(|i| !i.already) {
                        it.checked = !all;
                    }
                    self.modals.push(Modal::Import(imp));
                }
                _ => self.modals.push(Modal::Import(imp)),
            },
            (Modal::Azure(mut az), Hit::Modal(h)) => match h {
                ModalHit::Field(0) => {
                    az.focus = AzureFocus::Org;
                    self.modals.push(Modal::Azure(az));
                }
                ModalHit::Field(_) => {
                    az.focus = AzureFocus::Filter;
                    self.modals.push(Modal::Azure(az));
                }
                ModalHit::Chip(i) => {
                    if let Some(org) = az.orgs.get(i).cloned() {
                        az.org.set(org);
                    }
                    self.modals.push(Modal::Azure(az));
                    self.azure_load(false);
                }
                ModalHit::Item(i) => {
                    az.list.sel = i;
                    az.focus = AzureFocus::Filter;
                    self.modals.push(Modal::Azure(az));
                    if double {
                        self.azure_choose();
                    }
                }
                ModalHit::Ok => {
                    self.modals.push(Modal::Azure(az));
                    self.azure_choose();
                }
                ModalHit::Extra => {
                    self.modals.push(Modal::Azure(az));
                    self.azure_load(true);
                }
                ModalHit::Cancel => {}
                _ => self.modals.push(Modal::Azure(az)),
            },
            (Modal::Help { .. }, _) => {}
            (m, _) => self.modals.push(m),
        }
    }

    fn drag_to(&mut self, x: u16, y: u16) {
        match self.drag {
            Some(Drag::Split(s)) => {
                let a = self.areas;
                match s {
                    Split::Repos => {
                        let w = x.saturating_sub(a.repos.x) + 1;
                        // Any wider and the columns would turn into drawers mid-drag.
                        let max = crate::ui::max_nav_width(self.config.ui.refs_width, a.columns.width);
                        self.config.ui.repo_width = w.min(max).max(12);
                    }
                    Split::Refs => {
                        let w = x.saturating_sub(a.refs.x) + 1;
                        let max = crate::ui::max_nav_width(self.config.ui.repo_width, a.columns.width);
                        self.config.ui.refs_width = w.min(max).max(12);
                    }
                    Split::Detail => {
                        let right = a.columns.x + a.columns.width;
                        let w = right.saturating_sub(x);
                        // Any wider and the pane would jump to the bottom row mid-drag.
                        let room = crate::ui::max_detail_width(&self.config.ui, a.columns.width);
                        self.config.ui.detail_width = w.min(a.columns.width * 2 / 3).min(room).max(20);
                    }
                    Split::DetailRow => {
                        // The header follows the pointer: everything below it is the pane.
                        let h = (a.main.y + a.main.height).saturating_sub(y);
                        let diff_open = self.view.as_ref().is_some_and(|v| v.diff.is_some());
                        self.config.ui.detail_height = crate::ui::detail_row_height(h, a.main.height, diff_open);
                    }
                    Split::Message => {
                        // The title row follows the pointer: everything below it is the box.
                        let bottom = a.wip.y + a.wip.height;
                        let h = bottom.saturating_sub(y);
                        self.config.ui.message_height = crate::ui::detail::message_height(h, a.wip.height);
                    }
                    Split::CommitFiles => {
                        // The rule follows the pointer: everything below it is the file list.
                        let bottom = a.commit.y + a.commit.height;
                        let h = bottom.saturating_sub(y + 1);
                        self.config.ui.commit_files_height =
                            crate::ui::detail::commit_files_height(h, a.commit.height, a.commit_fixed);
                    }
                    Split::Diff => {
                        let bottom = a.upper.y + a.upper.height;
                        let h = bottom.saturating_sub(y);
                        // Rounded up, as drawing rounds down: the border stays under the pointer.
                        let pct = (h as u32 * 100).div_ceil(a.upper.height.max(1) as u32) as u16;
                        self.config.ui.diff_height_pct = pct.clamp(15, 85);
                    }
                }
            }
            Some(Drag::Column(c)) => self.drag_column(c, x),
            Some(Drag::MessageSelect) => {
                if let (Some(r), Some(v)) = (self.hits.rect_of(Hit::Pane(Pane::Message)), self.view.as_mut()) {
                    v.message.drag_to(y as isize - r.y as isize, x.saturating_sub(r.x) as usize);
                }
            }
            Some(Drag::Text) => {
                if let Some(sel) = &mut self.text_sel {
                    let r = sel.rect;
                    sel.head = (x.clamp(r.x, r.x + r.width - 1), y.clamp(r.y, r.y + r.height - 1));
                }
            }
            Some(Drag::Scroll { target, grab }) => {
                if let Some(g) = self.hits.bar(target) {
                    self.set_scroll(target, g.offset_at(y, grab));
                }
            }
            Some(Drag::DiffSelect) => {
                let row = match self.hits.at(x, y) {
                    Some((_, Hit::DiffRow(i))) => Some(i),
                    _ => None,
                };
                let area = self.areas.diff;
                let Some(d) = self.view.as_mut().and_then(|v| v.diff.as_mut()) else { return };
                drag_select(&mut d.list, &mut d.anchor, d.rows.len(), row, y, area);
            }
            Some(Drag::DetailSelect) => {
                let row = match self.hits.at(x, y) {
                    Some((_, Hit::DetailRow(i))) => Some(i),
                    _ => None,
                };
                let area = self.areas.detail;
                let Some(v) = self.view.as_mut() else { return };
                let before = v.detail_list.sel;
                drag_select(&mut v.detail_list, &mut v.detail_anchor, v.detail_rows.len(), row, y, area);
                if v.detail_list.sel != before {
                    self.open_selected_diff();
                }
            }
            None => {}
        }
    }

    /// Press on a scrollbar: grab the thumb where it was pressed, or (on the track) jump so the
    /// thumb's middle is under the pointer. Either way the thumb then follows the drag.
    fn scrollbar_click(&mut self, target: ScrollTarget, y: u16) {
        let Some(g) = self.hits.bar(target) else { return };
        let (start, len) = (g.thumb_start() as u16, g.thumb_len() as u16);
        let row = y.saturating_sub(g.track.y);
        let grab = if (start..start + len).contains(&row) {
            row - start
        } else {
            let grab = len / 2;
            self.set_scroll(target, g.offset_at(y, grab));
            grab
        };
        self.drag = Some(Drag::Scroll { target, grab });
    }

    /// Scroll a list or text to `offset` (first visible row) without moving its selection or
    /// cursor, like the mouse wheel.
    fn set_scroll(&mut self, target: ScrollTarget, offset: usize) {
        match target {
            ScrollTarget::Repos => self.tree_list.offset = offset,
            ScrollTarget::Log | ScrollTarget::Help | ScrollTarget::Import | ScrollTarget::Azure => {
                match self.modals.last_mut() {
                    Some(Modal::Log(lv)) if target == ScrollTarget::Log => {
                        lv.offset = offset;
                        lv.follow = offset >= lv.lines.len().saturating_sub(lv.height.max(1));
                    }
                    Some(Modal::Help { offset: o }) if target == ScrollTarget::Help => *o = offset,
                    Some(Modal::Import(imp)) if target == ScrollTarget::Import => imp.offset = offset,
                    Some(Modal::Azure(az)) if target == ScrollTarget::Azure => az.list.offset = offset,
                    _ => {}
                }
            }
            _ => {
                let Some(v) = &mut self.view else { return };
                match target {
                    ScrollTarget::Refs => v.refs_list.offset = offset,
                    ScrollTarget::Graph => v.graph.offset = offset,
                    ScrollTarget::DetailFiles => v.detail_list.offset = offset,
                    ScrollTarget::CommitMessage => v.commit_msg_scroll = offset,
                    ScrollTarget::MessageEditor => {
                        v.message.scroll = offset;
                        v.message.follow_cursor = false;
                    }
                    ScrollTarget::Diff => {
                        if let Some(d) = &mut v.diff {
                            d.list.offset = offset;
                        }
                    }
                    _ => {}
                }
                if target == ScrollTarget::Graph {
                    self.maybe_load_more();
                }
            }
        }
    }

    /// Move a History column's resizable edge to `x`.
    fn drag_column(&mut self, c: Column, x: u16) {
        let cols = self.areas.history_cols;
        let Some((start, end)) = cols[c.index()] else { return };
        let msg = cols[Column::Message.index()].map(|(a, b)| b - a).unwrap_or(0);
        // Never squeeze the message below its minimum: that would hide columns mid-drag.
        let spare = msg.saturating_sub(crate::ui::graph::MIN_MESSAGE as u16);
        let h = &mut self.config.ui.history;
        match c {
            Column::Graph => {
                let max = (end - start + spare).min(2 * crate::ui::graph::MAX_LANES as u16);
                h.graph = x.saturating_sub(start).clamp(2, max.max(2));
            }
            Column::Message => {}
            _ => {
                // The divider is the gap just left of the column.
                let w = end.saturating_sub(x + 1);
                let w = w.clamp(3, (end - start + spare).max(3));
                match c {
                    Column::Sha => h.sha = w,
                    Column::Author => h.author = w,
                    _ => h.date = w,
                }
            }
        }
    }

    fn wheel(&mut self, x: u16, y: u16, delta: isize) {
        if let Some(m) = self.modals.last_mut() {
            match m {
                Modal::Log(lv) => {
                    let max = lv.lines.len().saturating_sub(lv.height.max(1));
                    lv.offset = (lv.offset as isize + delta).clamp(0, max as isize) as usize;
                    lv.follow = lv.offset >= max;
                }
                Modal::Import(imp) => {
                    let max = imp.items.len().saturating_sub(imp.height.max(1));
                    imp.offset = (imp.offset as isize + delta).clamp(0, max as isize) as usize;
                }
                Modal::Help { offset } => *offset = (*offset as isize + delta).max(0) as usize,
                Modal::Menu(menu) => menu.step(delta.signum()),
                Modal::Azure(az) => az.list.scroll_by(delta, az.rows.len()),
                _ => {}
            }
            return;
        }
        let Some(pane) = self.hits.pane_at(x, y) else { return };
        match pane {
            Pane::Repos => {
                let n = self.tree_rows.len();
                self.tree_list.scroll_by(delta, n);
            }
            Pane::Refs => {
                if let Some(v) = &mut self.view {
                    let n = v.ref_rows.len();
                    v.refs_list.scroll_by(delta, n);
                }
            }
            Pane::Graph => {
                if let Some(v) = &mut self.view {
                    let n = v.graph_len();
                    v.graph.scroll_by(delta, n);
                }
                self.maybe_load_more();
            }
            Pane::Detail => {
                let over_message = self.areas.commit_msg.contains(ratatui::layout::Position { x, y });
                if let Some(v) = &mut self.view {
                    if over_message && matches!(v.detail, super::view::DetailMode::Commit(_)) {
                        v.commit_msg_scroll =
                            (v.commit_msg_scroll as isize + delta).clamp(0, v.commit_msg_max as isize) as usize;
                        return;
                    }
                    let n = v.detail_rows.len();
                    v.detail_list.scroll_by(delta, n);
                }
            }
            Pane::Diff => {
                if let Some(d) = self.view.as_mut().and_then(|v| v.diff.as_mut()) {
                    let n = d.rows.len();
                    d.list.scroll_by(delta, n);
                }
            }
            Pane::Message => {
                if let Some(v) = &mut self.view {
                    v.message.scroll_by(delta);
                }
            }
        }
    }
}

/// Extend a drag selection in a list to the row under the pointer (`row`), scrolling one row
/// at a time when the pointer is dragged past the top or bottom edge of `area`.
fn drag_select(
    list: &mut super::view::ListState,
    anchor: &mut Option<usize>,
    len: usize,
    row: Option<usize>,
    y: u16,
    area: ratatui::layout::Rect,
) {
    let target = match row {
        Some(i) => i,
        None if y < area.y + 1 => list.sel.saturating_sub(1),
        None if y >= area.y + area.height.saturating_sub(1) => (list.sel + 1).min(len.saturating_sub(1)),
        None => return,
    };
    if target != list.sel && anchor.is_none() {
        *anchor = Some(list.sel);
    }
    list.sel = target;
    list.ensure_visible();
}
