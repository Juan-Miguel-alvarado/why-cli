//! `why` — git blame that answers *why*, not just *who*.

mod args;
mod render;
mod tui;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anstyle::{AnsiColor, Color, Style};
use clap::{CommandFactory, Parser};
use why_core::{Error, Repo, Target, explain};

use crate::args::Cli;

const ERROR: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Red))).bold();
const HINT: Style = Style::new().dimmed();

fn main() -> ExitCode {
    let cli = Cli::parse();
    anstream::ColorChoice::from(cli.color).write_global();

    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        // `why file --json | head` closes the pipe on us. That is the reader saying "enough",
        // not a failure, and printing an error about it would be noise.
        Err(Error::Io(io)) if io.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            let mut stderr = anstream::stderr();
            let _ = writeln!(stderr, "{ERROR}error:{ERROR:#} {error}");
            if let Some(hint) = hint_for(&error) {
                let _ = writeln!(stderr, "{HINT}hint: {hint}{HINT:#}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<(), Error> {
    let Some(spec) = cli.target.as_deref() else {
        // Showing the user what the tool can do beats an error telling them what is missing.
        let mut stdout = anstream::stdout();
        let _ = Cli::command().print_help();
        let _ = writeln!(stdout);
        return Ok(());
    };

    let mut target = Target::parse(spec)?;
    if let Some(rev) = &cli.rev {
        target.rev = Some(rev.clone());
    }

    let repo = Repo::discover(search_root(&target.path))?;
    if cli.tui {
        return tui::run(repo, &target, cli.engine_options());
    }
    let explanation = explain(&repo, &target, &cli.engine_options())?;

    let mut stdout = anstream::stdout().lock();
    if cli.json {
        render::json::render(&mut stdout, &explanation)?;
    } else {
        render::text::render(&mut stdout, &explanation, terminal_width())?;
    }
    Ok(())
}

/// Where to start looking for the repository.
///
/// Searching from the target's own directory means `why /elsewhere/repo/src/a.rs` works from
/// anywhere, rather than only from inside the repository being asked about.
fn search_root(path: &Path) -> PathBuf {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
    };
    let dir = if candidate.is_dir() {
        candidate.as_path()
    } else {
        candidate.parent().unwrap_or(&candidate)
    };
    if dir.exists() {
        dir.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    }
}

/// How wide to lay the output out.
///
/// The terminal is asked first; `COLUMNS` is honoured when there is no terminal to ask, which is
/// what makes output reproducible when piped into a file or a recording.
fn terminal_width() -> usize {
    if let Some((terminal_size::Width(width), _)) = terminal_size::terminal_size() {
        return width as usize;
    }
    std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()).unwrap_or(100)
}

/// An extra line of help for the errors where the fix is not obvious.
fn hint_for(error: &Error) -> Option<&'static str> {
    match error {
        Error::GitNotFound => Some("install git and make sure it is on your PATH"),
        Error::NotARepository { .. } => Some("run why from inside a git repository"),
        Error::UnbornHead => Some("make a commit first — there is no history to read yet"),
        Error::PathNotTracked { .. } => {
            Some("the file may be untracked, or renamed since that revision")
        }
        Error::LineOutOfRange { .. } => {
            Some("blame is relative to the revision, not your editor buffer")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use crate::args::Cli;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
