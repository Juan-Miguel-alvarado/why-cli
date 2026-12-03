//! What the browser is showing, and how keys change it. Knows nothing about terminals.

use std::path::PathBuf;

use why_core::{Entry, Error, Explanation, Options, Repo, Target, explain};

/// Something the user asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Move the cursor by some lines.
    Move(isize),
    /// Move to the first line.
    First,
    /// Move to the last line.
    Last,
    /// Move to the next line another commit wrote.
    NextChange,
    /// Move to the previous line another commit wrote.
    PreviousChange,
    /// See the file as it was before the commit that wrote this line.
    Before,
    /// Undo [`Action::Before`].
    Back,
    /// Leave.
    Quit,
}

/// A file at some revision, and who wrote it.
pub struct View {
    pub explanation: Explanation,
    pub lines: Vec<String>,
    /// For each line, the index of the entry that accounts for it.
    owners: Vec<Option<usize>>,
    pub cursor: usize,
    /// The first line on screen.
    pub top: usize,
}

impl View {
    fn load(repo: &Repo, target: &Target, options: &Options) -> Result<Self, Error> {
        let whole = Target { lines: None, ..target.clone() };
        let explanation = explain(repo, &whole, options)?;
        let text = repo.file_at(&explanation.revision, &explanation.target.path)?;
        let first = target.lines.map_or(1, |range| range.start);
        let view = Self::new(explanation, text.lines().map(str::to_owned).collect(), first);
        match target.lines {
            Some(requested) if requested.end as usize > view.lines.len() => {
                Err(Error::LineOutOfRange {
                    path: view.explanation.target.path,
                    requested,
                    file_lines: u32::try_from(view.lines.len()).unwrap_or(u32::MAX),
                })
            }
            _ => Ok(view),
        }
    }

    fn new(explanation: Explanation, lines: Vec<String>, first: u32) -> Self {
        let mut owners = vec![None; lines.len()];
        for (index, entry) in explanation.entries.iter().enumerate() {
            for span in &entry.spans {
                for line in span.current.start..=span.current.end {
                    if let Some(owner) = owners.get_mut(line as usize - 1) {
                        *owner = Some(index);
                    }
                }
            }
        }
        let cursor = (first as usize - 1).min(lines.len().saturating_sub(1));
        Self { explanation, lines, owners, cursor, top: 0 }
    }

    /// The index of the entry that accounts for a line.
    pub fn owner(&self, line: usize) -> Option<usize> {
        self.owners.get(line).copied().flatten()
    }

    /// The entry that accounts for the line under the cursor.
    pub fn entry(&self) -> Option<&Entry> {
        self.explanation.entries.get(self.owner(self.cursor)?)
    }

    /// Scrolls just enough to show the cursor.
    pub fn scroll(&mut self, height: usize) {
        self.top = self.top.min(self.cursor);
        if height > 0 && self.cursor >= self.top + height {
            self.top = self.cursor + 1 - height;
        }
    }

    fn go(&mut self, line: usize) {
        self.cursor = line.min(self.lines.len().saturating_sub(1));
    }

    /// The path and line of the line under the cursor, when it was written.
    fn written_as(&self) -> Option<(PathBuf, u32)> {
        let line = u32::try_from(self.cursor + 1).ok()?;
        let span = self.entry()?.spans.iter().find(|s| s.current.contains(line))?;
        let offset = (line - span.current.start).min(span.original.len() - 1);
        Some((span.original_path.clone(), span.original.start + offset))
    }
}

/// The browser.
pub struct App {
    repo: Repo,
    options: Options,
    /// The views gone through to get here. Never empty.
    views: Vec<View>,
    /// Something to tell the user until the next key.
    pub message: Option<String>,
}

impl App {
    pub fn new(repo: Repo, target: &Target, options: Options) -> Result<Self, Error> {
        let view = View::load(&repo, target, &options)?;
        Ok(Self { repo, options, views: vec![view], message: None })
    }

    pub fn view(&self) -> &View {
        &self.views[self.views.len() - 1]
    }

    pub fn view_mut(&mut self) -> &mut View {
        let last = self.views.len() - 1;
        &mut self.views[last]
    }

    /// How many steps back in time this is.
    pub fn depth(&self) -> usize {
        self.views.len() - 1
    }

    /// Does what was asked. Gives false when it is time to leave.
    pub fn act(&mut self, action: Action) -> bool {
        self.message = None;
        let view = self.view_mut();
        match action {
            Action::Move(by) => view.go(view.cursor.saturating_add_signed(by)),
            Action::First => view.go(0),
            Action::Last => view.go(usize::MAX),
            Action::NextChange => {
                let here = view.owner(view.cursor);
                let next = (view.cursor..view.lines.len()).find(|l| view.owner(*l) != here);
                view.go(next.unwrap_or(view.cursor));
            }
            Action::PreviousChange => {
                let here = view.owner(view.cursor);
                let previous = (0..view.cursor).rev().find(|l| view.owner(*l) != here);
                view.go(previous.unwrap_or(view.cursor));
            }
            Action::Before => self.before(),
            Action::Back if self.depth() > 0 => {
                self.views.pop();
            }
            Action::Back => self.message = Some("this is where you started".to_owned()),
            Action::Quit => return false,
        }
        true
    }

    fn before(&mut self) {
        let view = self.view();
        let (Some(entry), Some((path, line))) = (view.entry(), view.written_as()) else {
            return;
        };
        let Some(parent) = entry.commit.parents.first() else {
            self.message = Some("this is the first commit".to_owned());
            return;
        };
        let target = Target {
            path: self.repo.root().join(path),
            lines: None,
            rev: Some(parent.to_string()),
        };
        match View::load(&self.repo, &target, &self.options) {
            Ok(mut view) => {
                // The line itself did not exist yet, but its surroundings are close by.
                view.go(line as usize - 1);
                self.views.push(view);
            }
            Err(Error::PathNotTracked { .. }) => {
                self.message = Some("the file did not exist before this commit".to_owned());
            }
            Err(error) => self.message = Some(error.to_string()),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use why_core::{
        Commit, Entry, Explanation, LineRange, Options, Repo, SCHEMA_VERSION, Signature, Span,
        Target,
    };

    use super::{Action, App, View};

    fn entry(digit: char, lines: &[(u32, u32)]) -> Entry {
        Entry {
            commit: Commit {
                oid: digit.to_string().repeat(40).parse().unwrap(),
                author: Signature::default(),
                committer: Signature::default(),
                summary: format!("commit {digit}"),
                body: String::new(),
                parents: vec![],
            },
            spans: lines
                .iter()
                .map(|(start, end)| {
                    let range = LineRange::new(*start, *end).unwrap();
                    Span { current: range, original: range, original_path: "f.rs".into() }
                })
                .collect(),
            pull_request: None,
            chain: vec![],
        }
    }

    /// Five lines: 1-2 by a, 3 by b, 4-5 by a.
    pub(in crate::tui) fn view() -> View {
        let explanation = Explanation {
            schema_version: SCHEMA_VERSION,
            repo_root: PathBuf::from("/repo"),
            target: Target::file("f.rs"),
            revision: "c".repeat(40).parse().unwrap(),
            entries: vec![entry('a', &[(1, 2), (4, 5)]), entry('b', &[(3, 3)])],
            notes: vec![],
        };
        let lines = ["one", "two", "\tthree", "four", "five"].map(str::to_owned).to_vec();
        View::new(explanation, lines, 1)
    }

    /// A browser showing `view()`.
    pub(in crate::tui) fn app() -> App {
        // Only has to exist long enough to be opened: nothing is loaded from it.
        let repo = git_repo(tempfile::tempdir().unwrap().path());
        App { repo, options: Options::default(), views: vec![view()], message: None }
    }

    fn git_repo(directory: &Path) -> Repo {
        git(directory, &["init", "-q", "-b", "main"]);
        Repo::discover(directory).unwrap()
    }

    fn git(directory: &Path, args: &[&str]) {
        let identity = ["-c", "user.name=A", "-c", "user.email=a@x", "-c", "commit.gpgsign=false"];
        let done = Command::new("git").current_dir(directory).args(identity).args(args).status();
        assert!(done.unwrap().success(), "{args:?}");
    }

    #[test]
    fn the_cursor_stays_inside_the_file() {
        let mut app = app();
        app.act(Action::Move(-1));
        assert_eq!(app.view().cursor, 0);
        app.act(Action::Move(100));
        assert_eq!(app.view().cursor, 4);
        app.act(Action::First);
        app.act(Action::Last);
        assert_eq!(app.view().cursor, 4);
    }

    #[test]
    fn changes_can_be_jumped_between() {
        let mut app = app();
        let mut cursors = Vec::new();
        for action in [Action::NextChange, Action::NextChange, Action::NextChange] {
            app.act(action);
            cursors.push(app.view().cursor);
        }
        for action in [Action::PreviousChange, Action::PreviousChange] {
            app.act(action);
            cursors.push(app.view().cursor);
        }
        assert_eq!(cursors, [2, 3, 3, 2, 1]);
    }

    #[test]
    fn scrolling_keeps_the_cursor_on_screen() {
        let mut view = view();
        view.go(4);
        view.scroll(2);
        assert_eq!(view.top, 3);
        view.go(1);
        view.scroll(2);
        assert_eq!(view.top, 1);
    }

    #[test]
    fn an_empty_file_is_no_problem() {
        let empty = View::new(view().explanation, vec![], 1);
        let mut app = App { views: vec![empty], ..app() };
        for action in [Action::Move(1), Action::Last, Action::NextChange, Action::Before] {
            assert!(app.act(action));
        }
    }

    #[test]
    fn quitting_is_the_only_way_out() {
        let mut app = app();
        assert!(app.act(Action::Back));
        assert!(app.message.is_some());
        assert!(!app.act(Action::Quit));
    }

    #[test]
    fn one_can_go_back_in_time_and_return() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git_repo(dir.path());
        let file = dir.path().join("f.rs");
        for text in ["one\n", "ONE\n"] {
            std::fs::write(&file, text).unwrap();
            git(dir.path(), &["add", "-A"]);
            git(dir.path(), &["commit", "-q", "-m", text.trim()]);
        }

        let target = Target { path: repo.root().join("f.rs"), lines: None, rev: None };
        let mut app = App::new(repo, &target, Options::default()).unwrap();
        assert_eq!(app.view().lines, ["ONE"]);
        app.act(Action::Before);
        assert_eq!(app.view().lines, ["one"]);
        app.act(Action::Before);
        assert_eq!(app.message.as_deref(), Some("this is the first commit"));
        app.act(Action::Back);
        assert_eq!(app.view().lines, ["ONE"]);
    }
}
