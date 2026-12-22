//! The bottom status bar.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::hit::{Button, Hit};
use super::{ADD, BODY, CONFLICT, DEL, FAINT, LOCAL, MOD, MUTED, REMOTE_DIM, REPO, SURFACE, fit, spin_frame};
use crate::app::App;
use crate::git::read::RepoOpState;

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let bg = Style::default().bg(SURFACE);
    let mut spans: Vec<Span> = Vec::new();
    // The top bar, when there is one, names the repo and branch and opens their lists.
    let top_bar = app.areas.top_bar.height > 0;
    if top_bar {
        spans.push(Span::raw(" "));
    } else if let Some(v) = &app.view {
        spans.push(Span::styled(
            format!(" {} ", app.display_name_of(&v.path)),
            Style::default().fg(REPO).add_modifier(Modifier::BOLD),
        ));
        if let Some(refs) = &v.refs {
            spans.push(Span::styled(format!(" ⎇ {}", refs.head.label()), Style::default().fg(LOCAL)));
            if let Some(b) = refs.current_local() {
                if b.ahead > 0 {
                    spans.push(Span::styled(format!(" ↑{}", b.ahead), Style::default().fg(ADD)));
                }
                if b.behind > 0 {
                    spans.push(Span::styled(format!(" ↓{}", b.behind), Style::default().fg(DEL)));
                }
                if let Some(up) = &b.upstream {
                    spans.push(Span::styled(format!(" → {up}"), Style::default().fg(REMOTE_DIM)));
                }
            }
            if refs.state != RepoOpState::Clean {
                spans.push(Span::styled(
                    format!("  {} ", refs.state.label()),
                    Style::default().fg(CONFLICT).add_modifier(Modifier::BOLD),
                ));
            }
        }
    } else {
        spans.push(Span::styled(" git-tui ", Style::default().fg(MUTED).add_modifier(Modifier::BOLD)));
    }

    if !app.running.is_empty() {
        let spin = spin_frame(app.spinner);
        let labels: Vec<&str> = app.running.values().map(|r| r.label.as_str()).collect();
        spans.push(Span::styled(format!("  {spin} {}", labels.join(", ")), Style::default().fg(MOD)));
    }

    // Right side: pane toggles (so hidden panes can be restored with the mouse) and help.
    let help = " ? Help ";
    let toggles: &[(&str, bool, Button)] = &[
        (" Repos ", app.config.ui.show_repos, Button::ShowRepos),
        (" Branches ", app.config.ui.show_refs, Button::ShowRefs),
    ];
    let toggles = if top_bar { &[] } else { toggles };
    let toggles_w: usize = toggles.iter().map(|(l, _, _)| l.width() + 1).sum();
    let right_w = help.width() + toggles_w;
    let left_w: usize = spans.iter().map(|s| s.content.width()).sum();
    let avail = (area.width as usize).saturating_sub(left_w + right_w + 2);
    let mut toast_hit = None;
    if let Some((msg, err, _)) = &app.toast {
        let style =
            if *err { Style::default().fg(CONFLICT).add_modifier(Modifier::BOLD) } else { Style::default().fg(BODY) };
        // An error points at the command log, which holds its full text and can copy it.
        let more = if *err { " · L for details" } else { "" };
        let room = avail.saturating_sub(2);
        let more = if msg.width() + more.width() <= room || room > 40 { more } else { "" };
        let text = format!("  {}", fit(msg, room.saturating_sub(more.width())));
        let w = (text.width() + more.width()) as u16;
        spans.push(Span::styled(text, style));
        if !more.is_empty() {
            spans.push(Span::styled(more, Style::default().fg(MUTED)));
        }
        if *err {
            toast_hit = Some(Rect { x: area.x + left_w as u16, y: area.y, width: w, height: 1 });
        }
    }
    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    spans.push(Span::raw(" ".repeat((area.width as usize).saturating_sub(used + right_w))));
    f.render_widget(Paragraph::new(Line::from(spans)).style(bg), area);
    if let Some(r) = toast_hit {
        app.hits.add(r, Hit::Button(Button::ErrorToast));
    }

    if area.width as usize > right_w + 20 {
        let mut x = area.x + area.width - right_w as u16;
        for &(label, on, b) in toggles {
            let w = label.width() as u16;
            let st = if on { Style::default().fg(MUTED) } else { Style::default().fg(FAINT) };
            let r = Rect { x, y: area.y, width: w, height: 1 };
            f.render_widget(Paragraph::new(Span::styled(label, st)), r);
            app.hits.add(r, Hit::Button(b));
            x += w + 1;
        }
    }

    let hr = Rect {
        x: area.x + area.width.saturating_sub(help.width() as u16),
        y: area.y,
        width: help.width() as u16,
        height: 1,
    };
    f.render_widget(Paragraph::new(Span::styled(help, Style::default().fg(MUTED))), hr);
    app.hits.add(hr, Hit::Button(Button::Help));
}
