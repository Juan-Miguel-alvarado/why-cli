//! Human readable output.

use std::io::{self, Write};
use std::path::Path;

use anstyle::{AnsiColor, Color, Style};
use why_core::{Entry, Explanation, NoteLevel, Provenance, Span};

const DIM: Style = Style::new().dimmed();
const BOLD: Style = Style::new().bold();
const SHA: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Yellow)));
const WARN: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Yellow))).bold();

/// Colours cycled across commits so that adjacent groups stay visually distinct.
const BULLETS: [AnsiColor; 6] = [
    AnsiColor::Cyan,
    AnsiColor::Magenta,
    AnsiColor::Green,
    AnsiColor::Blue,
    AnsiColor::Red,
    AnsiColor::BrightCyan,
];

/// Width below which the author moves to its own line instead of being right aligned.
const NARROW: usize = 60;

/// Renders an explanation for a human.
pub fn render(out: &mut impl Write, explanation: &Explanation, width: usize) -> io::Result<()> {
    let target = &explanation.target;
    let commits = explanation.entries.len();
    let authors = explanation.author_count();

    writeln!(
        out,
        "{BOLD}{target}{BOLD:#} {DIM}·{DIM:#} {} {DIM}·{DIM:#} {}",
        plural(commits, "commit", "commits"),
        plural(authors, "author", "authors"),
    )?;

    if explanation.entries.is_empty() {
        writeln!(out, "\n{DIM}Nothing to attribute here.{DIM:#}")?;
    }

    for (index, entry) in explanation.entries.iter().enumerate() {
        writeln!(out)?;
        render_entry(out, entry, index, width, &target.path)?;
    }

    if !explanation.notes.is_empty() {
        writeln!(out)?;
        for note in &explanation.notes {
            match note.level {
                NoteLevel::Warning => writeln!(out, "{WARN}!{WARN:#} {}", note.message)?,
                // Info, and anything a future release adds: informational until proven otherwise.
                _ => writeln!(out, "{DIM}· {}{DIM:#}", note.message)?,
            }
        }
    }

    Ok(())
}

fn render_entry(
    out: &mut impl Write,
    entry: &Entry,
    index: usize,
    width: usize,
    blamed: &Path,
) -> io::Result<()> {
    let bullet = Style::new().fg_color(Some(Color::Ansi(BULLETS[index % BULLETS.len()])));
    let sha = entry.commit.oid.short(7);
    let when = relative_time(entry.commit.author.timestamp);
    let right = format!("{} · {when}", entry.commit.author.name);

    // "● a3f8c21  " — the visible prefix before the summary starts.
    let prefix_width = 2 + sha.chars().count() + 2;
    let right_width = right.chars().count();
    let budget = width.saturating_sub(prefix_width).saturating_sub(right_width + 2);
    let inline_author = width >= NARROW && budget >= 12;

    let summary = if inline_author {
        truncate(&entry.commit.summary, budget)
    } else {
        truncate(&entry.commit.summary, width.saturating_sub(prefix_width).max(12))
    };

    write!(out, "{bullet}●{bullet:#} {SHA}{sha}{SHA:#}  {BOLD}{summary}{BOLD:#}")?;
    if inline_author {
        let pad = budget.saturating_sub(summary.chars().count()) + 2;
        writeln!(out, "{:pad$}{DIM}{right}{DIM:#}", "")?;
    } else {
        writeln!(out)?;
        writeln!(out, "  {DIM}{right}{DIM:#}")?;
    }

    writeln!(out, "  {DIM}{}{DIM:#}", describe_spans(&entry.spans, blamed))?;
    if let Some(pr) = &entry.pull_request {
        writeln!(out, "  PR #{} {DIM}· {}{DIM:#}", pr.number, describe_provenance(pr.provenance))?;
    }
    Ok(())
}

/// Where a pull request number came from, so the reader can judge how far to trust it.
fn describe_provenance(provenance: Provenance) -> &'static str {
    match provenance {
        Provenance::SquashSuffix => "from the commit title",
        Provenance::Trailer => "from the commit message",
        Provenance::MergeCommit => "from the merge commit",
        Provenance::Api => "from the forge",
        // Anything a future release adds.
        _ => "source unknown",
    }
}

/// "lines 42-51" plus, when the lines were somewhere else at the time, where they came from.
///
/// `blamed` is the file being explained. Comparing against it — rather than against the group's
/// own first span — is what surfaces a whole group that arrived from a renamed or split file,
/// which is precisely the case worth reporting.
fn describe_spans(spans: &[Span], blamed: &Path) -> String {
    let here = spans.iter().map(|s| s.current.to_string()).collect::<Vec<_>>().join(", ");
    let label = if spans.len() == 1 && spans[0].current.len() == 1 { "line" } else { "lines" };

    let moved: Vec<String> = spans
        .iter()
        .filter(|s| s.original != s.current || s.original_path != blamed)
        .map(|s| format!("{}:{}", s.original_path.display(), s.original))
        .collect();

    if moved.is_empty() {
        format!("{label} {here}")
    } else {
        format!("{label} {here} — was {}", moved.join(", "))
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Turns a Unix timestamp into "4 months ago".
///
/// Deliberately arithmetic rather than calendar-accurate: the exact instant is in `--json`, and
/// approximating here keeps a date library out of the dependency tree entirely.
fn relative_time(timestamp: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    humanize(now - timestamp)
}

fn humanize(seconds: i64) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    const MONTH: i64 = 30 * DAY;
    const YEAR: i64 = 365 * DAY;

    if seconds < 0 {
        return "in the future".to_owned();
    }
    let (count, unit) = match seconds {
        s if s < MINUTE => return "just now".to_owned(),
        s if s < HOUR => (s / MINUTE, "minute"),
        s if s < DAY => (s / HOUR, "hour"),
        s if s < MONTH => (s / DAY, "day"),
        s if s < YEAR => (s / MONTH, "month"),
        s => (s / YEAR, "year"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use why_core::{
        Commit, Entry, Explanation, LineRange, Note, Provenance, PullRequest, SCHEMA_VERSION,
        Signature, Span, Target,
    };

    use super::{describe_spans, humanize, render, truncate};

    fn span(current: (u32, u32), original: (u32, u32), path: &str) -> Span {
        Span {
            current: LineRange::new(current.0, current.1).unwrap(),
            original: LineRange::new(original.0, original.1).unwrap(),
            original_path: PathBuf::from(path),
        }
    }

    #[test]
    fn relative_times_read_naturally() {
        assert_eq!(humanize(10), "just now");
        assert_eq!(humanize(60), "1 minute ago");
        assert_eq!(humanize(3 * 3600), "3 hours ago");
        assert_eq!(humanize(4 * 30 * 86_400), "4 months ago");
        assert_eq!(humanize(400 * 86_400), "1 year ago");
        assert_eq!(humanize(-5), "in the future");
    }

    #[test]
    fn span_description_mentions_the_old_location_only_when_it_moved() {
        let here = Path::new("a.rs");
        assert_eq!(describe_spans(&[span((42, 51), (42, 51), "a.rs")], here), "lines 42-51");
        assert_eq!(describe_spans(&[span((7, 7), (7, 7), "a.rs")], here), "line 7");
        assert_eq!(
            describe_spans(&[span((42, 51), (12, 21), "old.rs")], here),
            "lines 42-51 — was old.rs:12-21"
        );
    }

    #[test]
    fn a_whole_group_that_came_from_a_renamed_file_still_reports_the_old_name() {
        // The line numbers did not move, only the file did. Comparing each span against the
        // group's own first span (rather than against the file being blamed) hid this entirely:
        // every span matched the first one, so nothing was ever reported as moved.
        let spans = [span((1, 3), (1, 3), "src/auth.rs"), span((5, 6), (5, 6), "src/auth.rs")];
        assert_eq!(
            describe_spans(&spans, Path::new("src/session.rs")),
            "lines 1-3, 5-6 — was src/auth.rs:1-3, src/auth.rs:5-6"
        );
    }

    #[test]
    fn truncation_is_marked_and_never_exceeds_the_budget() {
        assert_eq!(truncate("short", 10), "short");
        let cut = truncate("a very long summary line indeed", 10);
        assert_eq!(cut.chars().count(), 10);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn truncation_counts_characters_not_bytes() {
        // Would panic on a byte slice: every character here is multi-byte.
        let cut = truncate("ñññññññññññ", 5);
        assert_eq!(cut.chars().count(), 5);
    }

    #[test]
    fn empty_explanation_still_renders_a_header() {
        let explanation = Explanation {
            schema_version: SCHEMA_VERSION,
            repo_root: PathBuf::from("/repo"),
            target: Target::file("empty.rs"),
            revision: "a".repeat(40).parse().unwrap(),
            entries: vec![],
            notes: vec![Note::info("empty.rs has no lines at aaaaaaaa")],
        };
        let mut out = Vec::new();
        render(&mut out, &explanation, 80).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("0 commits"));
        assert!(text.contains("0 authors"));
        assert!(text.contains("Nothing to attribute here."));
        assert!(text.contains("has no lines"));
    }

    #[test]
    fn a_pull_request_is_shown_with_how_it_was_found() {
        let shown = |pull_request| {
            let explanation = Explanation {
                schema_version: SCHEMA_VERSION,
                repo_root: PathBuf::from("/repo"),
                target: Target::file("a.rs"),
                revision: "a".repeat(40).parse().unwrap(),
                entries: vec![Entry {
                    commit: Commit {
                        oid: "a".repeat(40).parse().unwrap(),
                        author: Signature::default(),
                        committer: Signature::default(),
                        summary: "s".to_owned(),
                        body: String::new(),
                        parents: vec![],
                    },
                    spans: vec![span((1, 1), (1, 1), "a.rs")],
                    pull_request,
                    chain: vec![],
                }],
                notes: vec![],
            };
            let mut out = Vec::new();
            render(&mut out, &explanation, 80).unwrap();
            anstream::adapter::strip_str(&String::from_utf8(out).unwrap()).to_string()
        };

        for (provenance, how) in [
            (Provenance::SquashSuffix, "PR #12 · from the commit title"),
            (Provenance::Trailer, "PR #12 · from the commit message"),
            (Provenance::MergeCommit, "PR #12 · from the merge commit"),
        ] {
            assert!(shown(Some(PullRequest::unresolved(12, provenance))).contains(how));
        }
        assert!(!shown(None).contains("PR"));
    }

    #[test]
    fn narrow_terminals_do_not_panic_or_overflow() {
        let explanation = Explanation {
            schema_version: SCHEMA_VERSION,
            repo_root: PathBuf::from("/repo"),
            target: Target::file("a.rs"),
            revision: "a".repeat(40).parse().unwrap(),
            entries: vec![],
            notes: vec![],
        };
        for width in [0, 1, 10, 40, 200] {
            let mut out = Vec::new();
            render(&mut out, &explanation, width).unwrap();
        }
    }
}
