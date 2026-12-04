//! Following lines back past commits that did not change what they mean.
//!
//! Each step asks one question of one commit: did it only move, re-space, lay out or rename these
//! lines? If so, the lines as they were before it are blamed in turn.

mod diff;
mod judge;
mod language;
mod piece;
mod tokens;

use std::collections::BTreeMap;
use std::path::Path;

use self::diff::{Hunk, count};
use self::judge::Verdict;
use self::language::{Freedom, Language};
use self::piece::{Piece, collect, join};
use crate::blame::{self, Blame, BlameLine, BlameOptions, Group, Span, Version};
use crate::error::Result;
use crate::explain::Note;
use crate::history::{Confidence, Link, Reason};
use crate::oid::Oid;
use crate::range::LineRange;
use crate::repo::Repo;
use crate::target::Target;

/// How many git processes one run may take.
const BUDGET: usize = 300;

/// Everything one commit is responsible for, reached by one trail.
pub(crate) struct Origin {
    pub(crate) commit: Oid,
    pub(crate) spans: Vec<Span>,
    pub(crate) chain: Vec<Link>,
}

impl From<Group> for Origin {
    fn from(group: Group) -> Self {
        Self { commit: group.commit, spans: group.spans, chain: Vec::new() }
    }
}

/// Follows every blamed line back. Commits met on the way are added to `blamed`.
///
/// Never fails: lines that cannot be followed stay where they are, and a note says so.
pub(crate) fn follow(
    repo: &Repo,
    blamed: &mut Blame,
    options: &BlameOptions,
    notes: &mut Vec<Note>,
) -> Vec<Origin> {
    let mut walk = Walk {
        repo,
        options,
        blamed,
        hunks: BTreeMap::new(),
        files: BTreeMap::new(),
        spent: 0,
        skipped: false,
    };
    let mut pending: Vec<Piece> = Vec::new();
    for group in walk.blamed.groups() {
        let commit = group.commit;
        pending.extend(group.spans.into_iter().map(|span| Piece { commit, span, chain: vec![] }));
    }

    let mut done = Vec::new();
    let mut failed = None;
    while let Some(piece) = pending.pop() {
        if walk.spent >= BUDGET {
            walk.skipped |= walk.can_look_past(&piece);
            done.push(piece);
            continue;
        }
        match walk.step(&piece) {
            Ok((settled, further)) => {
                done.extend(settled);
                pending.extend(further);
            }
            Err(error) => {
                failed = Some(error);
                done.push(piece);
            }
        }
    }

    if walk.skipped {
        notes.push(Note::warning(
            "there was too much to look past, so some lines may go back further (try fewer lines)",
        ));
    }
    if let Some(error) = failed {
        notes.push(Note::warning(format!("some lines could not be followed back: {error}")));
    }
    collect(done, walk.blamed)
}

struct Walk<'a> {
    repo: &'a Repo,
    options: &'a BlameOptions,
    blamed: &'a mut Blame,
    /// What each version of a file changed.
    hunks: BTreeMap<Version, Vec<Hunk>>,
    /// The contents of versions of files.
    files: BTreeMap<Version, String>,
    /// How many git processes this has taken.
    spent: usize,
    /// Whether some lines were left alone because of that.
    skipped: bool,
}

impl Walk<'_> {
    /// Whether there is anything before a commit to compare it with. A merge has several pasts,
    /// and its change is against all of them at once.
    fn can_look_past(&self, piece: &Piece) -> bool {
        let version = (piece.commit, piece.span.original_path.clone());
        let commit = self.blamed.commits.get(&piece.commit);
        self.blamed.previous.contains_key(&version) && commit.is_some_and(|c| !c.is_merge())
    }

    /// Looks past one commit. Gives the lines that stay with it and those that go further back.
    fn step(&mut self, piece: &Piece) -> Result<(Vec<Piece>, Vec<Piece>)> {
        if !self.can_look_past(piece) {
            return Ok((vec![piece.clone()], Vec::new()));
        }
        let version = (piece.commit, piece.span.original_path.clone());
        let previous = self.blamed.previous[&version].clone();
        self.load_hunks(&version, &previous)?;

        let (mut settled, mut further) = (Vec::new(), Vec::new());
        for part in self.split(piece, &version) {
            // One piece can have many parts.
            if self.spent >= BUDGET {
                self.skipped = true;
                settled.push(part);
                continue;
            }
            match self.origin(&part.span, &version, &previous)? {
                Some(origin) => {
                    let (stays, goes) = self.before(&part, &previous, &origin)?;
                    settled.extend(stays);
                    further.extend(goes);
                }
                None => settled.push(part),
            }
        }
        Ok((settled, further))
    }

    fn load_hunks(&mut self, version: &Version, previous: &Version) -> Result<()> {
        if self.hunks.contains_key(version) {
            return Ok(());
        }
        let blob = |(oid, path): &Version| crate::repo::blob_name(oid, path);
        let (old, new) = (blob(previous), blob(version));
        self.spent += 1;
        let text = self.repo.git().run_text(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--inter-hunk-context=0",
            "-U0",
            &old,
            &new,
        ])?;
        self.hunks.insert(version.clone(), diff::parse(&text));
        Ok(())
    }

    /// Cuts a piece wherever another hunk starts, so that each is judged on its own.
    ///
    /// A piece whose lines no longer match today's one to one stays whole.
    fn split(&self, piece: &Piece, version: &Version) -> Vec<Piece> {
        let Span { current, original, .. } = &piece.span;
        if !piece.is_one_to_one() {
            return vec![piece.clone()];
        }
        let hunks = &self.hunks[version];
        let hunk_of = |line| hunks.iter().position(|hunk| hunk.added(line));
        let mut parts: Vec<(Option<usize>, Piece)> = Vec::new();
        for offset in 0..original.len() {
            let (line, hunk) = (original.start + offset, hunk_of(original.start + offset));
            match parts.last_mut() {
                Some((last, part)) if *last == hunk => {
                    part.span.current.end += 1;
                    part.span.original.end += 1;
                }
                _ => {
                    let mut part = piece.clone();
                    part.span.current = LineRange::single(current.start + offset);
                    part.span.original = LineRange::single(line);
                    parts.push((hunk, part));
                }
            }
        }
        parts.into_iter().map(|(_, part)| part).collect()
    }

    /// Reads the contents of a version of a file, once.
    fn load_file(&mut self, version: &Version) -> Result<()> {
        if !self.files.contains_key(version) {
            self.spent += 1;
            let text = self.repo.file_at(&version.0, &version.1)?;
            self.files.insert(version.clone(), text);
        }
        Ok(())
    }

    /// Which lines of the previous version some lines came from, if their meaning was kept.
    fn origin(
        &mut self,
        span: &Span,
        version: &Version,
        previous: &Version,
    ) -> Result<Option<Before>> {
        let hunks = &self.hunks[version];
        let range = span.original;
        let Some(at) = hunks.iter().position(|h| h.added(range.start) && h.added(range.end)) else {
            return Ok(None);
        };
        let language = Language::of(&version.1);
        let layout = judge::layout(&hunks[at], &language);
        let may_be_rename = language.freedom > Freedom::None && judge::rename(&hunks[at]).is_some();
        if layout.is_some() || may_be_rename {
            self.load_file(version)?;
            self.load_file(previous)?;
        }

        let hunks = &self.hunks[version];
        let hunk = &hunks[at];
        let verdict = layout.filter(|_| !self.may_be_text(hunk, version, previous)).or_else(|| {
            let rename = judge::rename(hunk).filter(|_| may_be_rename)?;
            rename.holds(&self.files[previous], &self.files[version])
        });

        let index = |line: u32| (line - hunk.new_start) as usize;
        let added = &hunk.new[index(range.start)..=index(range.end)];
        if let Some(verdict) = verdict {
            let old_line = |index: usize| hunk.old_start + u32::try_from(index).unwrap_or(u32::MAX);
            let origins = (range.start..=range.end).map(|line| {
                let (start, end) = judge::origin(hunk, index(line), index(line))?;
                Some(LineRange { start: old_line(start), end: old_line(end) })
            });
            return Ok(Some(Before { lines: origins.collect(), verdict }));
        }
        Ok(judge::moved_from(hunks, added).map(|start| Before {
            lines: (start..start + count(added)).map(|l| Some(LineRange::single(l))).collect(),
            verdict: Verdict {
                reason: Reason::Moved,
                // A single line may well do something else in another place.
                confidence: if added.len() > 1 {
                    Confidence::Likely
                } else {
                    Confidence::Uncertain
                },
            },
        }))
    }

    /// Whether a hunk may be about the inside of text, where every space counts. Line endings
    /// were compared as they are, and need no such care.
    fn may_be_text(&self, hunk: &Hunk, version: &Version, previous: &Version) -> bool {
        let language = Language::of(&version.1);
        let check = |version: &Version, start: u32, lines: &[String]| {
            let end = (start + count(lines)).saturating_sub(1);
            language.may_be_text(&self.files[version], start, end)
        };
        check(previous, hunk.old_start, &hunk.old) || check(version, hunk.new_start, &hunk.new)
    }

    /// Blames the lines a piece came from. Gives the lines that stay after all, for want of words
    /// to follow them by, and those that go further back.
    fn before(
        &mut self,
        piece: &Piece,
        (oid, path): &Version,
        origin: &Before,
    ) -> Result<(Vec<Piece>, Vec<Piece>)> {
        let known = || origin.lines.iter().flatten();
        let Some(range) = known()
            .copied()
            .reduce(|a, b| LineRange { start: a.start.min(b.start), end: a.end.max(b.end) })
        else {
            return Ok((vec![piece.clone()], Vec::new()));
        };
        let target = Target { path: path.clone(), lines: Some(range), rev: Some(oid.to_string()) };
        self.spent += 2;
        let older = blame::blame_at(self.repo, &target, path.clone(), *oid, self.options)?;
        let trail = Trail { piece, origin, path };
        let outcome = if piece.is_one_to_one() {
            trail.line_by_line(&older)
        } else {
            // Already lost track of which line is which, so the lines stay together.
            match trail.follow(&older, piece.span.current, range) {
                Some(piece) => (Vec::new(), vec![piece]),
                None => (vec![piece.clone()], Vec::new()),
            }
        };
        self.blamed.commits.extend(older.commits);
        self.blamed.boundary_commits.extend(older.boundary_commits);
        self.blamed.previous.extend(older.previous);
        Ok(outcome)
    }
}

/// A step from a piece to the lines it came from.
struct Trail<'a> {
    piece: &'a Piece,
    origin: &'a Before,
    path: &'a Path,
}

impl Trail<'_> {
    /// Follows each line on its own.
    fn line_by_line(&self, older: &Blame) -> (Vec<Piece>, Vec<Piece>) {
        let Span { current, original, .. } = &self.piece.span;
        let (mut settled, mut further) = (Vec::new(), Vec::new());
        for (offset, range) in (0..).zip(&self.origin.lines) {
            let here = LineRange::single(current.start + offset);
            if let Some(piece) = range.and_then(|range| self.follow(older, here, range)) {
                further.push(piece);
            } else {
                let mut stays = self.piece.clone();
                stays.span.current = here;
                stays.span.original = LineRange::single(original.start + offset);
                settled.push(stays);
            }
        }
        (settled, join(further))
    }

    /// Follows today's lines `current` to whoever last wrote the lines `range` back then.
    fn follow(&self, older: &Blame, current: LineRange, range: LineRange) -> Option<Piece> {
        let (line, several) = newest(older, range)?;
        let verdict = self.origin.verdict;
        let mut chain = self.piece.chain.clone();
        chain.push(Link {
            commit: self.piece.commit,
            reason: verdict.reason,
            confidence: if several { Confidence::Uncertain } else { verdict.confidence },
            previous_range: range,
            previous_path: self.path.to_path_buf(),
        });
        let span = Span {
            current,
            original: LineRange::single(line.original_line),
            original_path: line.original_path.clone(),
        };
        Some(Piece { commit: line.commit, span, chain })
    }
}

/// Where some lines were before a change, and why they are thought to be the same.
struct Before {
    /// For each line, the lines its words were on.
    lines: Vec<Option<LineRange>>,
    verdict: Verdict,
}

/// The line of a range that was written last, and whether several commits wrote the range.
fn newest(blamed: &Blame, range: LineRange) -> Option<(&BlameLine, bool)> {
    let lines = || blamed.lines.iter().filter(|l| range.contains(l.line));
    let time = |l: &&BlameLine| blamed.commits.get(&l.commit).map(|c| c.author.timestamp);
    let newest = lines().max_by_key(time)?;
    Some((newest, lines().any(|l| l.commit != newest.commit)))
}
