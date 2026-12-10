mod action;
mod app;
mod diffview;
mod editor;
mod git;
mod popup;
mod settings;
mod switcher;
mod theme;
mod ui;
mod util;
mod views;

use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

use app::{App, External};
use git::Git;
use settings::Settings;

const USAGE: &str = "cGit - a terminal Git client

USAGE:
    cGit [PATH]

PATH is any folder inside a git repository (default: the current directory).
Press ? inside the app for the full list of keys.";

fn main() -> Result<()> {
    let arg = std::env::args().nth(1);
    if let Some(a) = &arg {
        if a == "-h" || a == "--help" {
            println!("{USAGE}");
            return Ok(());
        }
        if a == "-V" || a == "--version" {
            println!("cGit {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
    }
    let path = arg.map(PathBuf::from).unwrap_or(std::env::current_dir()?);
    let git = Git::discover(&path)?;
    let settings_path = Settings::default_path();
    let settings = settings_path
        .as_deref()
        .map(Settings::load)
        .unwrap_or_default();
    let mut app = App::new_with(git, settings, settings_path);
    ratatui::run(|terminal| run(terminal, &mut app))?;
    Ok(())
}

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    loop {
        terminal.draw(|frame| ui::draw(frame, app))?;

        if event::poll(Duration::from_millis(100))? {
            loop {
                if let Event::Key(key) = event::read()?
                    && key.kind != KeyEventKind::Release
                {
                    app.on_key(key);
                }
                if app.should_quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        app.tick();

        if let Some(ext) = app.external.take() {
            run_external(terminal, app, ext);
        }
        if app.should_quit {
            return Ok(());
        }
    }
}

/// Suspend the TUI, run the user's editor, then restore the screen.
fn run_external(terminal: &mut DefaultTerminal, app: &mut App, ext: External) {
    let External::Editor(path) = ext;
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi").to_string();
    let extra: Vec<String> = parts.map(|s| s.to_string()).collect();

    ratatui::restore();
    let status = Command::new(&program)
        .args(&extra)
        .arg(&path)
        .current_dir(&app.git.root)
        .status();
    *terminal = ratatui::init();

    match status {
        Ok(_) => app.after_external(),
        Err(e) => app.flash_err(format!(
            "Cannot run editor '{editor}': {e} (set $VISUAL or $EDITOR)"
        )),
    }
}
