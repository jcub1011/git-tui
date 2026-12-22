//! The compact layout's top bar: the open repo and its branch, each opening its list as a drawer.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::hit::{Button, Hit, Pane};
use super::{ACCENT, ADD, CONFLICT, DEL, FAINT, LOCAL, MOD, REPO, SURFACE, TREE_DIM, draw_spans, fit};
use crate::app::App;
use crate::git::read::RepoOpState;

/// The least a long branch name is cut to before the repo name gives way too.
const MIN_BRANCH: usize = 12;

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let Some(v) = &app.view else { return };
    let bg = Style::default().bg(SURFACE);
    f.render_widget(Paragraph::new("").style(bg), area);

    let repos = Some(Hit::Button(Button::ShowRepos));
    let branches = Some(Hit::Button(Button::ShowRefs));
    let chevron = |p: Pane| (" ▾ ".to_string(), bg.fg(if app.focus == p { ACCENT } else { FAINT }));
    let name_style = |p: Pane, fg| bg.fg(if app.focus == p { ACCENT } else { fg }).add_modifier(Modifier::BOLD);

    // What follows each name; the names share the room these leave.
    let mut repo_tail = Vec::new();
    if v.status.total() > 0 {
        repo_tail.push((" *".to_string(), bg.fg(MOD).add_modifier(Modifier::BOLD), repos));
    }
    let (text, style) = chevron(Pane::Repos);
    repo_tail.push((text, style, repos));

    let mut branch_tail = Vec::new();
    if let Some(refs) = &v.refs {
        if let Some(b) = refs.current_local() {
            if b.ahead > 0 {
                branch_tail.push((format!(" ↑{}", b.ahead), bg.fg(ADD), branches));
            }
            if b.behind > 0 {
                branch_tail.push((format!(" ↓{}", b.behind), bg.fg(DEL), branches));
            }
        }
        let (text, style) = chevron(Pane::Refs);
        branch_tail.push((text, style, branches));
        if refs.state != RepoOpState::Clean {
            branch_tail.push((format!(" {} ", refs.state.label()), bg.fg(CONFLICT).add_modifier(Modifier::BOLD), None));
        }
    }

    let name = app.display_name_of(&v.path);
    let branch = v.refs.as_ref().map(|r| r.head.label()).unwrap_or_default();
    let tails: usize = repo_tail.iter().chain(&branch_tail).map(|(t, ..)| t.width()).sum();
    // The leading blank, the gap between the two, and the branch icon.
    let room = (area.width as usize).saturating_sub(tails + 5);
    let name = fit(&name, room.saturating_sub(branch.width().min(MIN_BRANCH)));
    let branch = fit(&branch, room.saturating_sub(name.width()));

    let mut parts = vec![(format!(" {name}"), name_style(Pane::Repos, REPO), repos)];
    parts.extend(repo_tail);
    if v.refs.is_some() {
        parts.push(("  ".into(), bg, None));
        parts.push(("⎇ ".into(), bg.fg(TREE_DIM), branches));
        parts.push((branch, name_style(Pane::Refs, LOCAL), branches));
        parts.extend(branch_tail);
    }
    draw_spans(f, &mut app.hits, area.x, area.y, area.x + area.width, &parts);
}
