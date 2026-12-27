//! `mmate` with no command: a dashboard for the terminal. It shows which model answers which session
//! of which harness, how the models are doing, and lets you change the route, the default model and
//! Claude Code's slots, without the Claude Code band or any harness plugin. The Providers tab adds,
//! edits and removes providers and stores their keys, so nothing needs the CLI or a hand edit.
//!
//! It reads what the router and the commands write (the audit log, the config, the route files) and
//! changes them as `mmate mode` and the config do, so it works with a router running or not. ADR 0019
//! has the choices.

mod data;
mod input;
#[cfg(test)]
mod shots;
mod state;
mod view;

use ratatui::crossterm::event::{self, Event, KeyEventKind};
use state::{App, Msg};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn run() -> Result<ExitCode, String> {
    // The keys are read again every second: a locked keyring must not open a dialog each time.
    mmate::keychain::never_prompt();
    let (tx, rx) = mpsc::channel();
    // The window the loader reads, which `w` changes.
    let window = Arc::new(Mutex::new(data::WINDOWS[2]));
    let mut loader = data::Loader::default();
    let first = loader.load(data::WINDOWS[2]);
    let mut app = App::new(first, tx.clone());
    let done = Arc::new(AtomicBool::new(false));
    {
        let (window, done, tx) = (window.clone(), done.clone(), tx);
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1000));
                let minutes = *window.lock().expect("window");
                if tx
                    .send(Msg::Snapshot(Box::new(loader.load(minutes))))
                    .is_err()
                {
                    return;
                }
            }
        });
    }
    let theme = view::Theme::detect();
    // The terminal is put back on a panic first (ratatui's hook), then ours turns the paste mode off.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        bracketed_paste(false);
        hook(info);
    }));
    // `run` starts the alternate screen and raw mode, and puts the terminal back even on a panic.
    let result = ratatui::run(|terminal| -> std::io::Result<()> {
        bracketed_paste(true);
        while !app.quit {
            terminal.draw(|f| view::draw(f, &app, &theme))?;
            if event::poll(Duration::from_millis(200))? {
                // Everything that arrives together, so a paste that arrives as keys is told from typing: a
                // console hands a paste over in pieces a few milliseconds apart, and no one types that fast.
                let mut keys = vec![];
                loop {
                    match event::read()? {
                        // Windows also reports the release and repeat of a key.
                        Event::Key(k) if k.kind == KeyEventKind::Press => keys.push(k),
                        // Text pasted into a terminal that marks it (bracketed paste): it goes to a
                        // field and is never read as keys.
                        Event::Paste(text) => {
                            app.keys(std::mem::take(&mut keys));
                            app.paste(&text);
                        }
                        _ => {}
                    }
                    if keys.len() >= 512 || !event::poll(Duration::from_millis(15))? {
                        break;
                    }
                }
                app.keys(keys);
                *window.lock().expect("window") = app.window_min();
            }
            while let Ok(m) = rx.try_recv() {
                app.msg(m);
            }
        }
        bracketed_paste(false);
        Ok(())
    });
    done.store(true, Ordering::Relaxed);
    result
        .map(|()| ExitCode::SUCCESS)
        .map_err(|e| e.to_string())
}

/// Asks the terminal to mark pasted text, so a paste into a field is one event and never a run of
/// keys. Not on Windows: crossterm reads its console as key events and has no paste event there
/// (`EnableBracketedPaste` says so), so a paste arrives as typed keys, which a field takes the same.
#[cfg(not(windows))]
fn bracketed_paste(on: bool) {
    use ratatui::crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
    let mut out = std::io::stdout();
    let _ = if on {
        ratatui::crossterm::execute!(out, EnableBracketedPaste)
    } else {
        ratatui::crossterm::execute!(out, DisableBracketedPaste)
    };
}

#[cfg(windows)]
fn bracketed_paste(_: bool) {}
