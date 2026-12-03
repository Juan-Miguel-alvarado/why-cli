//! Command line surface.

use std::path::PathBuf;

use clap::{ArgAction, Parser, ValueEnum};
use why_core::{BlameOptions, CopyDetection, IgnoreRevs, Options};

/// git blame that answers *why*, not just *who*.
// Each is a flag of its own, not a state that could be an enum.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Parser)]
#[command(
    name = "why",
    version,
    about,
    long_about = "Point why at some lines and it tells you the story behind them: the commit, the \
                  pull request that carried it, and the issue it closed.\n\n\
                  Everything comes from your local clone — no network, no token, no configuration — \
                  unless you ask for --online.",
    after_help = "EXAMPLES:\n  \
                  why src/auth.rs:42          one line\n  \
                  why src/auth.rs:42-58       a range\n  \
                  why src/auth.rs             the whole file, grouped by commit\n  \
                  why src/auth.rs:42 --json   machine readable output\n  \
                  why src/auth.rs:42 --deep   look past reformatting and renames\n  \
                  why src/auth.rs:42 --online what was said about it on GitHub\n  \
                  why src/auth.rs --tui       browse the file and its history"
)]
pub struct Cli {
    /// What to explain: `path`, `path:LINE`, `path:START-END`, optionally `REV:path`.
    #[arg(value_name = "TARGET")]
    pub target: Option<String>,

    /// Blame at this revision instead of the working tree.
    #[arg(short = 'r', long, value_name = "REV")]
    pub rev: Option<String>,

    /// Print the full explanation as JSON.
    #[arg(short, long)]
    pub json: bool,

    /// Browse the file and its history side by side.
    #[arg(short, long, requires = "target", conflicts_with = "json")]
    pub tui: bool,

    /// When to colourise output.
    #[arg(long, value_name = "WHEN", default_value = "auto")]
    pub color: ColorChoice,

    /// Follow lines that moved within a file (`git blame -M`).
    #[arg(short = 'M', long)]
    pub detect_moves: bool,

    /// Follow lines that moved between files. Repeat to search every file in the parent commit.
    #[arg(short = 'C', long, action = ArgAction::Count)]
    pub detect_copies: u8,

    /// Follow lines back past commits that only moved, re-spaced, laid out or renamed them.
    #[arg(short, long)]
    pub deep: bool,

    /// Ask GitHub, through `gh`, for pull request descriptions, review comments and issues.
    #[arg(short, long)]
    pub online: bool,

    /// Which commits to look past: `auto`, `none`, or a path to an ignore-revs file.
    ///
    /// `auto` honours the repository's `.git-blame-ignore-revs`, which is git's own way of
    /// marking a commit as cosmetic.
    #[arg(long, value_name = "AUTO|NONE|FILE", default_value = "auto")]
    pub ignore_revs: String,
}

/// Mirrors `--color` so that clap can parse it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorChoice {
    /// Colour when writing to a terminal.
    Auto,
    /// Always colour.
    Always,
    /// Never colour.
    Never,
}

impl From<ColorChoice> for anstream::ColorChoice {
    fn from(value: ColorChoice) -> Self {
        match value {
            ColorChoice::Auto => Self::Auto,
            ColorChoice::Always => Self::Always,
            ColorChoice::Never => Self::Never,
        }
    }
}

impl Cli {
    /// Translates the flags into engine options.
    pub fn engine_options(&self) -> Options {
        let copies = match self.detect_copies {
            0 => CopyDetection::Off,
            1 => CopyDetection::SameCommit,
            _ => CopyDetection::AnyCommit,
        };
        let ignore_revs = match self.ignore_revs.as_str() {
            "auto" => IgnoreRevs::Auto,
            "none" => IgnoreRevs::None,
            path => IgnoreRevs::File(PathBuf::from(path)),
        };
        Options {
            blame: BlameOptions { detect_moves: self.detect_moves, copies, ignore_revs },
            deep: self.deep,
            online: self.online,
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use why_core::{CopyDetection, IgnoreRevs};

    use super::Cli;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("why").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn target_is_optional() {
        assert!(parse(&[]).target.is_none());
    }

    #[test]
    fn copy_detection_counts_repeats() {
        assert_eq!(parse(&["f"]).engine_options().blame.copies, CopyDetection::Off);
        assert_eq!(parse(&["f", "-C"]).engine_options().blame.copies, CopyDetection::SameCommit);
        assert_eq!(parse(&["f", "-CC"]).engine_options().blame.copies, CopyDetection::AnyCommit);
    }

    #[test]
    fn ignore_revs_accepts_a_path() {
        let options = parse(&["f", "--ignore-revs", "custom.txt"]).engine_options();
        assert_eq!(options.blame.ignore_revs, IgnoreRevs::File("custom.txt".into()));
        assert_eq!(parse(&["f"]).engine_options().blame.ignore_revs, IgnoreRevs::Auto);
        let none = parse(&["f", "--ignore-revs", "none"]).engine_options();
        assert_eq!(none.blame.ignore_revs, IgnoreRevs::None);
    }

    #[test]
    fn the_tui_needs_a_file_and_a_screen() {
        assert!(parse(&["f", "--tui"]).tui);
        assert!(Cli::try_parse_from(["why", "--tui"]).is_err());
        assert!(Cli::try_parse_from(["why", "f", "--tui", "--json"]).is_err());
    }

    #[test]
    fn rejects_unknown_flags() {
        assert!(Cli::try_parse_from(["why", "--nonsense"]).is_err());
    }
}
