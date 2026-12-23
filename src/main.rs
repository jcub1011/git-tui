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

use std::io::{Write, stdout};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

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

    // Restore the terminal (including mouse mode) even on panic, and keep the full report.
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let report = format!("panic: {info}\n\n{}", std::backtrace::Backtrace::force_capture());
        let saved = write_crash_log(&report);
        let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
        ratatui::restore();
        prev(info);
        if let Some(p) = saved {
            eprintln!("\ngit-tui crashed; the full report is in {}", p.display());
        }
    }));

    let mut terminal = ratatui::init();
    execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    let result = run(&mut terminal);
    let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();
    if let Err(e) = &result
        && let Some(p) = write_crash_log(&format!("error: {e:?}"))
    {
        eprintln!("git-tui stopped because of an error; the full report is in {}\n", p.display());
    }
    result
}

/// Where crash reports go: `crash.log` next to the config file.
fn crash_log_path() -> PathBuf {
    config::config_path().with_file_name("crash.log")
}

/// Append a crash report (with the time and version) to the crash log. Returns its path.
fn write_crash_log(report: &str) -> Option<PathBuf> {
    let path = crash_log_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    writeln!(f, "==== git-tui {} · unix time {secs} ====\n{report}\n", env!("CARGO_PKG_VERSION")).ok()?;
    Some(path)
}

fn run(terminal: &mut ratatui::DefaultTerminal) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<AppEvent>();

    // Terminal input on its own thread so background results never wait behind a read.
    // A failed read is retried: another program touching the console can make a few fail.
    let itx = tx.clone();
    thread::spawn(move || {
        let mut failures = 0u32;
        loop {
            match ct::read() {
                Ok(e) => {
                    failures = 0;
                    if itx.send(AppEvent::Input(e)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    failures += 1;
                    if failures >= 100 {
                        let _ = itx.send(AppEvent::InputFailed(e.to_string()));
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    });

    let mut app = App::new(config::config_path(), cache::default_dir(), tx);
    app.start_auto_fetch();
    let mut draw_failures = 0u32;
    loop {
        if std::mem::take(&mut app.redraw_all) {
            let _ = execute!(stdout(), EnableMouseCapture, EnableBracketedPaste);
            let _ = terminal.clear();
        }
        // A failed draw (the console briefly unavailable) is retried with a full repaint;
        // only a terminal that keeps failing ends the app.
        match terminal.draw(|f| ui::draw(&mut app, f)) {
            Ok(_) => draw_failures = 0,
            Err(e) => {
                draw_failures += 1;
                if draw_failures >= 50 {
                    return Err(anyhow::Error::from(e).context("drawing to the terminal kept failing"));
                }
                app.redraw_all = true;
                thread::sleep(Duration::from_millis(100));
            }
        }
        // Wait for something to happen; tick periodically for spinners and timers.
        let timeout = app.wake_after();
        match rx.recv_timeout(timeout) {
            Ok(ev) => {
                handle(&mut app, ev)?;
                // Coalesce bursts (e.g. streamed output, wheel scrolling) into one redraw.
                for _ in 0..256 {
                    match rx.try_recv() {
                        Ok(ev) => handle(&mut app, ev)?,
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

fn handle(app: &mut App, ev: AppEvent) -> anyhow::Result<()> {
    match ev {
        AppEvent::InputFailed(e) => anyhow::bail!("reading keyboard and mouse input kept failing: {e}"),
        ev => app.handle_event(ev),
    }
    Ok(())
}
