mod action;
mod app;
mod cache;
mod diffview;
mod editor;
mod gh;
mod git;
mod graph;
mod graphview;
mod hits;
mod jobs;
mod listview;
mod mouse;
mod panes;
mod popup;
mod settings;
mod snapshot;
mod switcher;
mod syntax;
mod theme;
mod ui;
mod update;
mod util;
mod views;
mod vsdiff;
#[cfg(test)]
#[rustfmt::skip]
mod vsdiff_cases;

use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind,
};
use ratatui::crossterm::execute;

use app::{App, External};
use git::Git;
use settings::Settings;

const USAGE: &str = "cGit - a terminal Git client

USAGE:
    cGit [PATH]
    cGit --check-update [--channel stable|pre-release]
    cGit --update [--channel stable|pre-release]

PATH is any folder inside a git repository (default: the current directory).
Press ? inside the app for the full list of keys.

--check-update says whether a newer cGit exists; --update replaces this copy with it (only
for a copy that was not installed by a package manager such as cargo or Homebrew).
cGit looks for updates by itself at most once a day; turn that off in Settings, or set
CGIT_NO_UPDATE_CHECK=1.";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = args.first()
        && update::cli::wants(first)
    {
        std::process::exit(update::cli::run(&args));
    }
    let arg = args.first().cloned();
    if let Some(a) = &arg {
        if a == "-h" || a == "--help" {
            println!("{USAGE}");
            return Ok(());
        }
        if a == "-V" || a == "--version" {
            // CGIT_VERSION is set by the release workflow (e.g. to add a pre-release suffix).
            println!("cGit {}", update::current_version_str());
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
    ratatui::run(|terminal| {
        // ratatui's panic hook restores the screen but knows nothing about the mouse
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            set_mouse(false);
            previous(info);
        }));
        set_mouse(app.settings.mouse);
        let result = run(terminal, &mut app);
        set_mouse(false);
        result
    })?;
    Ok(())
}

/// Ask the terminal to report clicks, drags and the wheel (or stop doing so).
fn set_mouse(on: bool) {
    let mut out = io::stdout();
    let _ = if on {
        execute!(out, EnableMouseCapture)
    } else {
        execute!(out, DisableMouseCapture)
    };
}

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    loop {
        terminal.draw(|frame| ui::draw(frame, app))?;

        // wake up quickly while something is loading in the background
        if event::poll(app.poll_wait())? {
            // handle everything that is queued before drawing again, so a fast wheel or a
            // held key costs one redraw rather than one per event
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => app.on_key(key),
                    Event::Mouse(mouse) => app.on_mouse(mouse),
                    _ => {}
                }
                if app.should_quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        app.tick();
        if let Some(on) = app.mouse_request.take() {
            set_mouse(on);
        }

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
    let path = match ext {
        External::Editor(path) => path,
        External::Command { program, args } => {
            set_mouse(false);
            ratatui::restore();
            let status = Command::new(&program)
                .args(&args)
                .current_dir(&app.git.root)
                .status();
            *terminal = ratatui::init();
            set_mouse(app.settings.mouse);
            match status {
                Ok(_) => app.after_command(),
                Err(e) => app.flash_err(format!("Cannot run {}: {e}", program.display())),
            }
            return;
        }
    };
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi").to_string();
    let extra: Vec<String> = parts.map(|s| s.to_string()).collect();

    set_mouse(false);
    ratatui::restore();
    let status = Command::new(&program)
        .args(&extra)
        .arg(&path)
        .current_dir(&app.git.root)
        .status();
    *terminal = ratatui::init();
    set_mouse(app.settings.mouse);

    match status {
        Ok(_) => app.after_external(),
        Err(e) => app.flash_err(format!(
            "Cannot run editor '{editor}': {e} (set $VISUAL or $EDITOR)"
        )),
    }
}
