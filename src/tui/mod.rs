//! `mmate` with no command: a dashboard for the terminal. It shows which model answers which session
//! of which harness, how the models are doing, and lets you change the route, the default model and
//! Claude Code's slots, without the Claude Code band or any harness plugin.
//!
//! It reads what the router and the commands write (the audit log, the config, the route files) and
//! changes them as `mmate mode` and the config do, so it works with a router running or not. ADR 0019
//! has the choices.

mod data;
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
    // `run` starts the alternate screen and raw mode, and puts the terminal back even on a panic.
    let result = ratatui::run(|terminal| -> std::io::Result<()> {
        while !app.quit {
            terminal.draw(|f| view::draw(f, &app, &theme))?;
            if event::poll(Duration::from_millis(200))? {
                match event::read()? {
                    // Windows also reports the release and repeat of a key.
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        app.key(k);
                        *window.lock().expect("window") = app.window_min();
                    }
                    _ => {}
                }
            }
            while let Ok(m) = rx.try_recv() {
                app.msg(m);
            }
        }
        Ok(())
    });
    done.store(true, Ordering::Relaxed);
    result
        .map(|()| ExitCode::SUCCESS)
        .map_err(|e| e.to_string())
}
