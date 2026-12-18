//! The bottom status bar.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::hit::{Button, Hit};
use super::{DIM, fit};
use crate::app::App;
use crate::git::read::RepoOpState;

const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let bg = Style::default().bg(Color::Indexed(235));
    let mut spans: Vec<Span> = Vec::new();
    if let Some(v) = &app.view {
        spans.push(Span::styled(
            format!(" {} ", app.display_name_of(&v.path)),
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
        if let Some(refs) = &v.refs {
            spans.push(Span::styled(format!(" ⎇ {}", refs.head.label()), Style::default().fg(Color::Green)));
            if let Some(b) = refs.current_local() {
                if b.ahead > 0 {
                    spans.push(Span::styled(format!(" ↑{}", b.ahead), Style::default().fg(Color::Green)));
                }
                if b.behind > 0 {
                    spans.push(Span::styled(format!(" ↓{}", b.behind), Style::default().fg(Color::LightRed)));
                }
                if let Some(up) = &b.upstream {
                    spans.push(Span::styled(format!(" → {up}"), Style::default().fg(DIM)));
                }
            }
            if refs.state != RepoOpState::Clean {
                spans.push(Span::styled(
                    format!("  {} ", refs.state.label()),
                    Style::default().fg(Color::White).bg(Color::Red),
                ));
            }
        }
    } else {
        spans.push(Span::styled(
            " git-tui ",
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
    }

    if !app.running.is_empty() {
        let spin = SPIN[app.spinner % SPIN.len()];
        let labels: Vec<&str> = app.running.values().map(|r| r.label.as_str()).collect();
        spans.push(Span::styled(format!("  {spin} {}", labels.join(", ")), Style::default().fg(Color::Yellow)));
    }

    // Right side: pane toggles (so hidden panes can be restored with the mouse) and help.
    let help = " ? Help ";
    let toggles: [(&str, bool, Button); 2] = [
        (" Repos ", app.config.ui.show_repos, Button::ShowRepos),
        (" Branches ", app.config.ui.show_refs, Button::ShowRefs),
    ];
    let toggles_w: usize = toggles.iter().map(|(l, _, _)| l.width() + 1).sum();
    let right_w = help.width() + toggles_w;
    let left_w: usize = spans.iter().map(|s| s.content.width()).sum();
    let avail = (area.width as usize).saturating_sub(left_w + right_w + 2);
    if let Some((msg, err, _)) = &app.toast {
        let style = if *err {
            Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        spans.push(Span::styled(format!("  {}", fit(msg, avail.saturating_sub(2))), style));
    }
    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    spans.push(Span::raw(" ".repeat((area.width as usize).saturating_sub(used + right_w))));
    f.render_widget(Paragraph::new(Line::from(spans)).style(bg), area);

    if area.width as usize > right_w + 20 {
        let mut x = area.x + area.width - right_w as u16;
        for (label, on, b) in toggles {
            let w = label.width() as u16;
            let st = if on {
                Style::default().fg(Color::Black).bg(Color::Indexed(245))
            } else {
                Style::default().fg(DIM).bg(Color::Indexed(237))
            };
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
    f.render_widget(Paragraph::new(Span::styled(help, Style::default().fg(Color::Black).bg(Color::Gray))), hr);
    app.hits.add(hr, Hit::Button(Button::Help));
}
