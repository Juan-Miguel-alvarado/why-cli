//! Human readable output.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;

use anstyle::{AnsiColor, Color, Style};
use why_core::{
    Confidence, Entry, Explanation, LineRange, Link, NoteLevel, Provenance, PullRequest, Reason,
    Span,
};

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
        "{BOLD}{}{BOLD:#} {DIM}·{DIM:#} {} {DIM}·{DIM:#} {}",
        printable(&target.to_string()),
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
                NoteLevel::Warning => {
                    writeln!(out, "{WARN}!{WARN:#} {}", printable(&note.message))?;
                }
                // Info, and anything a future release adds: informational until proven otherwise.
                _ => writeln!(out, "{DIM}· {}{DIM:#}", printable(&note.message))?,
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
    let right = format!("{} · {when}", printable(&entry.commit.author.name));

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

    write!(out, "  ")?;
    if let Some(pr) = &entry.pull_request {
        let source = describe_provenance(pr.provenance);
        write!(out, "PR #{} {DIM}({source}) · {DIM:#}", pr.number)?;
    }
    writeln!(out, "{DIM}{}{DIM:#}", describe_spans(&entry.spans, blamed))?;
    if !entry.chain.is_empty() {
        writeln!(out, "  {DIM}looked past {}{DIM:#}", describe_chain(&entry.chain))?;
    }
    if let Some(pr) = entry.pull_request.as_ref().filter(|pr| pr.is_enriched()) {
        render_discussion(out, pr, width)?;
    }
    Ok(())
}

/// What was said about a change: the description, the issues it closed and the review.
fn render_discussion(out: &mut impl Write, pr: &PullRequest, width: usize) -> io::Result<()> {
    const BAR: &str = "  │ ";
    const LINES: usize = 4;
    const COMMENTS: usize = 3;

    let room = width.saturating_sub(BAR.chars().count()).max(20);
    let title = truncate(pr.title.as_deref().unwrap_or_default(), room);
    writeln!(out, "{DIM}{BAR}{DIM:#}{title}")?;
    let body = wrap(&first_paragraph(pr.body.as_deref().unwrap_or_default()), room);
    for line in body.iter().take(LINES) {
        writeln!(out, "{DIM}{BAR}{line}{DIM:#}")?;
    }
    if body.len() > LINES {
        writeln!(out, "{DIM}{BAR}…{DIM:#}")?;
    }
    for issue in &pr.closes {
        let title = issue.title.as_deref().unwrap_or_default();
        let line = truncate(&format!("closes #{} {title}", issue.number), room);
        writeln!(out, "{DIM}{BAR}{DIM:#}{line}")?;
    }
    for comment in pr.review_comments.iter().take(COMMENTS) {
        let said = format!("{}: {}", comment.author, first_paragraph(&comment.body));
        writeln!(out, "{DIM}{BAR}{}{DIM:#}", truncate(&said, room))?;
    }
    if pr.review_comments.len() > COMMENTS {
        let more = pr.review_comments.len() - COMMENTS;
        writeln!(out, "{DIM}{BAR}+{}{DIM:#}", plural(more, "more comment", "more comments"))?;
    }
    if let Some(url) = &pr.url {
        writeln!(out, "{DIM}{BAR}{}{DIM:#}", printable(url))?;
    }
    Ok(())
}

/// The first paragraph that says something, on one line. Skips the headings and hidden hints that
/// pull request templates are made of.
pub(crate) fn first_paragraph(markdown: &str) -> String {
    let mut visible = String::new();
    let mut rest = markdown;
    while let Some((before, hidden)) = rest.split_once("<!--") {
        visible.push_str(before);
        rest = hidden.split_once("-->").map_or("", |(_, after)| after);
    }
    visible.push_str(rest);

    let spoken = visible.lines().map(str::trim).skip_while(|l| l.is_empty() || l.starts_with('#'));
    spoken.take_while(|l| !l.is_empty() && !l.starts_with('#')).collect::<Vec<_>>().join(" ")
}

/// Breaks text into lines that fit, between words where possible.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in printable(text).split_whitespace() {
        let word = truncate(word, width);
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(&word);
            }
            _ => lines.push(word),
        }
    }
    lines
}

/// "formatting b2c1234 (likely) → renaming 9f1abcd (uncertain)", newest first.
pub(crate) fn describe_chain(chain: &[Link]) -> String {
    let links = chain.iter().map(|link| {
        let reason = match link.reason {
            Reason::Moved => "moving",
            Reason::Whitespace => "spacing",
            Reason::Formatting => "formatting",
            Reason::Renamed => "renaming",
            Reason::MarkedIgnorable => "ignored",
            // Anything a future release adds.
            _ => "change",
        };
        let confidence = match link.confidence {
            Confidence::Certain => "certain",
            Confidence::Likely => "likely",
            _ => "uncertain",
        };
        format!("{reason} {} ({confidence})", link.commit.short(7))
    });
    links.collect::<Vec<_>>().join(" → ")
}

/// Where a pull request number came from, so the reader can judge how far to trust it.
pub(crate) fn describe_provenance(provenance: Provenance) -> &'static str {
    match provenance {
        Provenance::SquashSuffix => "commit title",
        Provenance::Trailer => "commit message",
        Provenance::MergeCommit => "merge commit",
        Provenance::Api => "forge",
        // Anything a future release adds.
        _ => "source unknown",
    }
}

/// "lines 42-51" plus, when the lines were in another file at the time, which one.
///
/// Lines that only shifted within the file are not worth a reader's attention; `--json` has the
/// exact numbers. `blamed` is the file being explained. Comparing against it — rather than against
/// the group's own first span — is what surfaces a whole group that arrived from a renamed or split
/// file, which is precisely the case worth reporting.
pub(crate) fn describe_spans(spans: &[Span], blamed: &Path) -> String {
    let here: Vec<LineRange> = spans.iter().map(|s| s.current).collect();
    let label = if here.iter().map(LineRange::len).sum::<u32>() == 1 { "line" } else { "lines" };

    let mut elsewhere: BTreeMap<&Path, Vec<LineRange>> = BTreeMap::new();
    for span in spans.iter().filter(|s| s.original_path != blamed) {
        elsewhere.entry(&span.original_path).or_default().push(span.original);
    }
    let was: Vec<String> = elsewhere
        .into_iter()
        .map(|(path, ranges)| {
            format!("{}:{}", printable(&path.to_string_lossy()), list_ranges(ranges))
        })
        .collect();

    let here = list_ranges(here);
    if was.is_empty() {
        format!("{label} {here}")
    } else {
        format!("{label} {here} — was {}", was.join("; "))
    }
}

/// "1-6, 9, 12-14", joining ranges that touch and stopping before the list gets out of hand.
fn list_ranges(mut ranges: Vec<LineRange>) -> String {
    const SHOWN: usize = 8;

    ranges.sort_by_key(|r| r.start);
    let mut joined: Vec<LineRange> = Vec::new();
    for range in ranges {
        match joined.last_mut() {
            Some(last) if range.start <= last.end.saturating_add(1) => {
                last.end = last.end.max(range.end);
            }
            _ => joined.push(range),
        }
    }

    let mut parts: Vec<String> = joined.iter().take(SHOWN).map(ToString::to_string).collect();
    if joined.len() > SHOWN {
        parts.push(format!("+{} more", joined.len() - SHOWN));
    }
    parts.join(", ")
}

/// Replaces control characters, so that a commit message can neither drive the reader's terminal
/// nor show its words in another order than they have.
pub(crate) fn printable(text: &str) -> String {
    let unsafe_to_print = |c: char| {
        c.is_control()
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    text.chars().map(|c| if unsafe_to_print(c) { '\u{fffd}' } else { c }).collect()
}

pub(crate) fn truncate(text: &str, max: usize) -> String {
    let text = printable(text);
    if text.chars().count() <= max {
        return text;
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub(crate) fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Turns a Unix timestamp into "4 months ago".
///
/// Deliberately arithmetic rather than calendar-accurate: the exact instant is in `--json`, and
/// approximating here keeps a date library out of the dependency tree entirely.
pub(crate) fn relative_time(timestamp: i64) -> String {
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

    use super::{describe_spans, first_paragraph, humanize, list_ranges, render, truncate, wrap};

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
        let shifted = [span((42, 51), (12, 21), "a.rs")];
        assert_eq!(describe_spans(&shifted, here), "lines 42-51", "same file, other lines");
    }

    #[test]
    fn a_whole_group_that_came_from_a_renamed_file_still_reports_the_old_name() {
        // The line numbers did not move, only the file did. Comparing each span against the
        // group's own first span (rather than against the file being blamed) hid this entirely:
        // every span matched the first one, so nothing was ever reported as moved.
        let spans = [span((1, 3), (1, 3), "src/auth.rs"), span((5, 6), (5, 6), "src/auth.rs")];
        assert_eq!(
            describe_spans(&spans, Path::new("src/session.rs")),
            "lines 1-3, 5-6 — was src/auth.rs:1-3, 5-6"
        );
    }

    #[test]
    fn lines_that_touch_are_one_range_however_they_moved() {
        let spans = [span((22, 23), (20, 21), "a.rs"), span((24, 24), (23, 23), "a.rs")];
        assert_eq!(describe_spans(&spans, Path::new("a.rs")), "lines 22-24");
    }

    #[test]
    fn long_lists_of_lines_are_cut_short() {
        let every_other = |count| (0..count).map(|n| LineRange::new(n * 2 + 1, n * 2 + 1).unwrap());
        assert_eq!(list_ranges(every_other(8).collect()), "1, 3, 5, 7, 9, 11, 13, 15");
        assert_eq!(list_ranges(every_other(10).collect()), "1, 3, 5, 7, 9, 11, 13, 15, +2 more");
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        assert_eq!(truncate("red \u{1b}[31m", 40), "red \u{fffd}[31m");
        assert_eq!(truncate("a\u{202e}b", 40), "a\u{fffd}b");
        let spans = [span((1, 1), (1, 1), "o\u{1b}ld.rs")];
        assert_eq!(describe_spans(&spans, Path::new("a.rs")), "line 1 — was o\u{fffd}ld.rs:1");
    }

    #[test]
    fn the_first_paragraph_is_what_someone_wrote() {
        let body = "<!-- Read this first -->\r\n## Why\r\n\r\nIt broke\r\nat night.\r\n\r\nMore.";
        assert_eq!(first_paragraph(body), "It broke at night.");
        assert_eq!(first_paragraph("<!-- never closed"), "");
        assert_eq!(first_paragraph("## Only a heading"), "");
    }

    #[test]
    fn text_is_wrapped_between_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("unbreakable", 5), ["unbr…"]);
        assert_eq!(wrap("", 5), [""; 0]);
    }

    #[test]
    fn several_old_files_are_listed_once_each() {
        let spans = [
            span((1, 2), (8, 9), "one.rs"),
            span((3, 3), (5, 5), "two.rs"),
            span((7, 7), (20, 20), "one.rs"),
        ];
        assert_eq!(
            describe_spans(&spans, Path::new("a.rs")),
            "lines 1-3, 7 — was one.rs:8-9, 20; two.rs:5"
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
            (Provenance::SquashSuffix, "PR #12 (commit title) · line 1"),
            (Provenance::Trailer, "PR #12 (commit message) · line 1"),
            (Provenance::MergeCommit, "PR #12 (merge commit) · line 1"),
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
