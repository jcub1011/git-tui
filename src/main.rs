//! git-tui: a fast, mouse-friendly terminal git client.

mod ai;
mod app;
mod azure;
mod cache;
mod config;
mod event;
mod git;
mod picker;
#[cfg(test)]
mod tests;
mod ui;
#[cfg(test)]
mod ui_tests;
mod workspace;

use std::io::stdout;
use std::sync::mpsc;
use std::thread;

use ratatui::crossterm::event::{
    self as ct, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use ratatui::crossterm::execute;

use app::App;
use event::AppEvent;

fn main() -> anyhow::Result<()> {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("git-tui {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // Make sure git is available before taking over the terminal.
    if std::process::Command::new("git").arg("--version").output().is_err() {
        anyhow::bail!("git was not found on PATH");
    }

    // Restore the terminal (including mouse mode) even on panic.
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
        ratatui::restore();
        prev(info);
    }));

    let mut terminal = ratatui::init();
    execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    let result = run(&mut terminal);
    let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();
    result
}

fn run(terminal: &mut ratatui::DefaultTerminal) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<AppEvent>();

    // Terminal input on its own thread so background results never wait behind a read.
    let itx = tx.clone();
    thread::spawn(move || {
        while let Ok(e) = ct::read() {
            if itx.send(AppEvent::Input(e)).is_err() {
                break;
            }
        }
    });

    let mut app = App::new(config::config_path(), cache::default_dir(), tx);
    loop {
        terminal.draw(|f| ui::draw(&mut app, f))?;
        // Wait for something to happen; tick periodically for spinners and timers.
        let timeout = app.wake_after();
        match rx.recv_timeout(timeout) {
            Ok(ev) => {
                app.handle_event(ev);
                // Coalesce bursts (e.g. streamed output, wheel scrolling) into one redraw.
                for _ in 0..256 {
                    match rx.try_recv() {
                        Ok(ev) => app.handle_event(ev),
                        Err(_) => break,
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        app.tick();
        if app.quit {
            break;
        }
    }
    // Dropping the app saves the cache (see `App::shutdown`).
    Ok(())
}
