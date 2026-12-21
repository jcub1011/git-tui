//! Mouse hit-testing. Every frame, panes register the rectangles of their clickable parts; mouse
//! events are resolved against the most recently registered (top-most) region.

use ratatui::layout::{Position, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pane {
    Repos,
    Refs,
    Graph,
    Detail,
    Message,
    Diff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    Repos,
    Refs,
    Detail,
    Diff,
    /// The top edge of the commit message box (resizes it vertically).
    Message,
    /// The rule above the commit view's Changed Files list.
    CommitFiles,
}

/// Columns of the History pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Graph,
    Message,
    Sha,
    Author,
    Date,
}

impl Column {
    pub fn title(self) -> &'static str {
        match self {
            Column::Graph => "Graph",
            Column::Message => "Message",
            Column::Sha => "SHA",
            Column::Author => "Author",
            Column::Date => "Date",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    ReposMenu,
    ToggleAllBranches,
    Fetch,
    Pull,
    Push,
    NewBranch,
    Stash,
    Pop,
    StageAll,
    UnstageAll,
    /// Switch the Changes pane between a flat list and a folder tree.
    ToggleFileTree,
    /// Collapse or expand every folder of the Changes tree.
    CollapseAllFolders,
    ExpandAllFolders,
    StageSelected,
    UnstageSelected,
    DiscardSelected,
    DiscardAll,
    Commit,
    ToggleAmend,
    /// Generate a commit message with AI (cancels while one is being generated).
    AiGenerate,
    SeqContinue,
    SeqAbort,
    SeqSkip,
    DiffClose,
    DiffMaximize,
    DiffApplyLines,
    DiffDiscardLines,
    DiffWhitespace,
    DiffHunk(usize),
    ShowRepos,
    ShowRefs,
    Help,
    /// The error message in the status bar: opens the command log with the full text.
    ErrorToast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalHit {
    /// Anywhere inside the modal not covered by something more specific.
    Body,
    Item(usize),
    Field(usize),
    Ok,
    Cancel,
    Extra,
    /// A form field's browse button.
    Browse(usize),
    /// An organization chip in the Azure DevOps picker.
    Chip(usize),
    /// The ▾ button of a combo field: opens or closes its suggestions.
    DropToggle(usize),
    /// A row of the open combo dropdown (index into the filtered options).
    Option(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Pane(Pane),
    TreeRow(usize),
    RefRow(usize),
    GraphRow(usize),
    DetailRow(usize),
    DiffRow(usize),
    Button(Button),
    Splitter(Split),
    /// A History column header.
    ColumnHeader(Column),
    /// The draggable divider at a History column's resizable edge (the right edge of Graph,
    /// the left edge of SHA/Author/Date).
    ColumnDivider(Column),
    Modal(ModalHit),
    /// Outside every modal while one is open.
    Backdrop,
}

#[derive(Debug, Default)]
pub struct HitMap {
    regions: Vec<(Rect, Hit)>,
}

impl HitMap {
    pub fn clear(&mut self) {
        self.regions.clear();
    }

    pub fn add(&mut self, r: Rect, h: Hit) {
        if r.width > 0 && r.height > 0 {
            self.regions.push((r, h));
        }
    }

    pub fn at(&self, x: u16, y: u16) -> Option<(Rect, Hit)> {
        let p = Position { x, y };
        self.regions.iter().rev().find(|(r, _)| r.contains(p)).copied()
    }

    /// The pane (if any) under a point, ignoring finer-grained regions.
    pub fn pane_at(&self, x: u16, y: u16) -> Option<Pane> {
        let p = Position { x, y };
        self.regions.iter().rev().find_map(|(r, h)| match h {
            Hit::Pane(pane) if r.contains(p) => Some(*pane),
            _ => None,
        })
    }

    pub fn rect_of(&self, hit: Hit) -> Option<Rect> {
        self.regions.iter().rev().find(|(_, h)| *h == hit).map(|(r, _)| *r)
    }
}
