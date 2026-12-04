//! Laying the browser out as rows of styled text. Knows nothing about terminals.

use why_core::Entry;

use super::app::{App, View};
use crate::render::text;

/// How a piece of text looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Plain,
    Dim,
    Bold,
    /// The line under the cursor.
    Selected,
    /// A commit id, in one of a few colours.
    Commit(usize),
}

/// One row of the screen. Never wider than the screen.
pub type Row = Vec<(Look, String)>;

const HELP: &str = "↑↓ move  n/p change  enter before  ← back  q quit";

/// Below this width the details go under the file instead of beside it.
const WIDE: usize = 90;

/// How many rows the file gets on a screen of this size.
pub fn file_height(width: usize, height: usize) -> usize {
    let body = height.saturating_sub(2);
    if width >= WIDE { body } else { body - body / 2 }
}

/// Draws everything: a title, the file, the details, and a line of help.
pub fn draw(app: &App, width: usize, height: usize) -> Vec<Row> {
    let view = app.view();
    let file_height = file_height(width, height);
    let body = height.saturating_sub(2);

    let mut rows = vec![title(app, width)];
    if width >= WIDE {
        let left = width * 3 / 5;
        let file = file(view, left - 1, file_height);
        let details = details(view, width - left - 2);
        for index in 0..body {
            let mut row = file.get(index).cloned().unwrap_or_default();
            pad(&mut row, left);
            row.push((Look::Dim, "│ ".to_owned()));
            row.extend(details.get(index).cloned().unwrap_or_default());
            rows.push(row);
        }
    } else {
        rows.extend(file(view, width, file_height));
        rows.resize(1 + file_height, Row::new());
        let mut details = details(view, width);
        details.resize(body - file_height, Row::new());
        rows.extend(details);
    }

    let (look, help) = match &app.message {
        None if app.is_loading() => (Look::Bold, "looking further back…  ← cancel  q quit"),
        Some(message) => (Look::Bold, message.as_str()),
        None => (Look::Dim, HELP),
    };
    rows.push(vec![(look, text::truncate(help, width))]);
    rows.truncate(height);
    rows
}

fn title(app: &App, width: usize) -> Row {
    let explanation = &app.view().explanation;
    let path = explanation.target.path.display();
    let back = match app.depth() {
        0 => String::new(),
        steps => format!(" · {} back", text::plural(steps, "step", "steps")),
    };
    let title = format!("{path} @ {}{back}", explanation.revision.short(7));
    vec![(Look::Bold, text::truncate(&title, width))]
}

fn file(view: &View, width: usize, height: usize) -> Vec<Row> {
    let digits = view.lines.len().to_string().len();
    let selected = view.owner(view.cursor);
    let shown = view.lines.iter().enumerate().skip(view.top).take(height);
    let rows = shown.map(|(index, line)| {
        let owner = view.owner(index);
        // The id is only worth repeating where another commit takes over.
        let starts = index == view.top || view.owner(index - 1) != owner;
        let id = owner
            .filter(|_| starts)
            .and_then(|owner| view.explanation.entries.get(owner))
            .map(|entry| entry.commit.oid.short(7))
            .unwrap_or_default();
        let mark = if owner.is_some() && owner == selected { "▌" } else { " " };
        let gutter = format!("{mark}{:>digits$} ", index + 1);
        let room = width.saturating_sub(8 + gutter.chars().count());
        let code = text::truncate(&line.replace('\t', "    "), room);
        let look = if index == view.cursor { Look::Selected } else { Look::Plain };
        vec![
            (Look::Commit(owner.unwrap_or_default()), format!("{id:7} ")),
            (Look::Dim, gutter),
            (look, code),
        ]
    });
    let mut rows: Vec<Row> = rows.map(|row| fit(row, width)).collect();
    if view.lines.is_empty() {
        rows.push(fit(vec![(Look::Dim, "This file is empty.".to_owned())], width));
    }
    rows
}

/// Everything known about the line under the cursor.
fn details(view: &View, width: usize) -> Vec<Row> {
    let Some(entry) = view.entry() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let mut add = |look: Look, text: &str| {
        rows.extend(text::wrap(text, width).into_iter().map(|line| vec![(look, line)]));
    };
    let commit = &entry.commit;
    add(Look::Bold, &commit.summary);
    let when = text::relative_time(commit.author.timestamp);
    add(Look::Dim, &format!("{} · {} · {when}", commit.oid.short(7), commit.author.name));
    add(Look::Dim, &text::describe_spans(&entry.spans, &view.explanation.target.path));
    if !entry.chain.is_empty() {
        add(Look::Dim, &format!("looked past {}", text::describe_chain(&entry.chain)));
    }
    for paragraph in story(entry) {
        match paragraph {
            Some((look, words)) => {
                rows.extend(text::wrap(&words, width).into_iter().map(|line| vec![(look, line)]));
            }
            None => rows.push(Row::new()),
        }
    }
    rows
}

/// The commit message and the pull request. `None` is an empty row.
fn story(entry: &Entry) -> Vec<Option<(Look, String)>> {
    let mut story = Vec::new();
    if let Some(pr) = &entry.pull_request {
        let source = text::describe_provenance(pr.provenance);
        let title = pr.title.as_deref().unwrap_or_default();
        story.push(None);
        story.push(Some((Look::Bold, format!("PR #{} ({source}) {title}", pr.number))));
        let body = text::first_paragraph(pr.body.as_deref().unwrap_or_default());
        story.push(Some((Look::Plain, body)));
        for issue in &pr.closes {
            let title = issue.title.as_deref().unwrap_or_default();
            story.push(Some((Look::Plain, format!("closes #{} {title}", issue.number))));
        }
        for comment in &pr.review_comments {
            let said = text::first_paragraph(&comment.body);
            story.push(Some((Look::Dim, format!("{}: {said}", comment.author))));
        }
    }
    if !entry.commit.body.is_empty() {
        story.push(None);
        story.extend(entry.commit.body.split('\n').map(|line| {
            let line = line.trim();
            (!line.is_empty()).then(|| (Look::Plain, line.to_owned()))
        }));
    }
    story
}

/// Cuts a row to a width.
fn fit(row: Row, width: usize) -> Row {
    let mut room = width;
    row.into_iter()
        .map(|(look, text)| {
            let text: String = text.chars().take(room).collect();
            room -= text.chars().count();
            (look, text)
        })
        .collect()
}

/// Fills a row up to a width.
fn pad(row: &mut Row, width: usize) {
    let used: usize = row.iter().map(|(_, text)| text.chars().count()).sum();
    row.push((Look::Plain, " ".repeat(width.saturating_sub(used))));
}

#[cfg(test)]
mod tests {
    use why_core::{Provenance, PullRequest};

    use super::super::app::{Action, tests::app};
    use super::{Look, Row, draw, file_height};

    fn plain(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|row| row.iter().map(|(_, text)| text.as_str()).collect()).collect()
    }

    #[test]
    fn the_file_and_the_story_are_side_by_side() {
        let mut app = app();
        app.act(Action::NextChange);
        let pr = PullRequest::unresolved(12, Provenance::MergeCommit);
        app.view_mut().explanation.entries[1].pull_request = Some(pr);
        let rows = draw(&app, 100, 10);
        let screen = plain(&rows);
        assert!(screen[0].starts_with("f.rs @ ccccccc"));
        assert!(screen[1].starts_with("aaaaaaa  1 one"), "{:?}", screen[1]);
        assert!(screen[2].starts_with("         2 two"), "{:?}", screen[2]);
        assert!(screen[3].starts_with("bbbbbbb ▌3     three"), "{:?}", screen[3]);
        assert!(screen[1].ends_with("│ commit b"));
        assert!(screen.iter().any(|row| row.contains("PR #12 (merge commit)")));
        assert!(screen[9].contains("q quit"));
        assert_eq!(rows[3][2].0, Look::Selected);
    }

    #[test]
    fn narrow_screens_stack_them() {
        let screen = plain(&draw(&app(), 40, 12));
        assert!(screen[1].contains("one"));
        assert_eq!(screen[1 + file_height(40, 12)], "commit a");
    }

    #[test]
    fn no_screen_is_too_small_and_no_row_too_wide() {
        for width in [0, 1, 5, 9, 20, 40, 89, 90, 200] {
            for height in [0, 1, 2, 3, 5, 24] {
                let rows = draw(&app(), width, height);
                assert!(rows.len() <= height, "{width}x{height}");
                if width >= 20 {
                    for row in plain(&rows) {
                        assert!(row.chars().count() <= width, "{width}x{height}: {row:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn control_characters_are_not_drawn() {
        let mut app = app();
        app.view_mut().lines[0] = "\u{1b}[2J".to_owned();
        app.view_mut().explanation.entries[0].commit.body = "\u{7}".to_owned();
        assert!(!plain(&draw(&app, 100, 10)).concat().contains(['\u{1b}', '\u{7}']));
    }

    #[test]
    fn messages_take_the_place_of_the_help() {
        let mut app = app();
        app.act(Action::Back);
        assert_eq!(plain(&draw(&app, 100, 10))[9], "this is where you started");
    }
}
