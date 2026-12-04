//! Following lines back past commits that did not change what they mean.
//!
//! Each step asks one question of one commit: did it only move, re-space, lay out or rename these
//! lines? If so, the lines as they were before it are blamed in turn.

mod diff;
mod judge;
mod language;
mod tokens;

use std::collections::BTreeMap;

use self::diff::{Hunk, count};
use self::judge::Verdict;
use self::language::{Freedom, Language};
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

/// Some lines, and how far back they have been followed.
#[derive(Debug, Clone)]
struct Piece {
    commit: Oid,
    span: Span,
    chain: Vec<Link>,
}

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
    let mut walk =
        Walk { repo, options, blamed, hunks: BTreeMap::new(), files: BTreeMap::new(), spent: 0 };
    let mut pending: Vec<Piece> = Vec::new();
    for group in walk.blamed.groups() {
        let commit = group.commit;
        pending.extend(group.spans.into_iter().map(|span| Piece { commit, span, chain: vec![] }));
    }

    let mut done = Vec::new();
    let mut skipped = false;
    let mut failed = None;
    while let Some(piece) = pending.pop() {
        if walk.spent >= BUDGET {
            skipped |= walk.can_look_past(&piece);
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

    if skipped {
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
        if current.len() != original.len() {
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
            verdict: Verdict { reason: Reason::Moved, confidence: Confidence::Likely },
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
        self.blamed.commits.extend(older.commits.clone());
        self.blamed.boundary_commits.extend(&older.boundary_commits);
        self.blamed.previous.extend(older.previous.clone());

        let follow = |current: LineRange, range: LineRange| {
            let (line, several) = newest(&older, range)?;
            let confidence =
                if several { Confidence::Uncertain } else { origin.verdict.confidence };
            let mut chain = piece.chain.clone();
            chain.push(Link {
                commit: piece.commit,
                reason: origin.verdict.reason,
                confidence,
                previous_range: range,
                previous_path: path.clone(),
            });
            let span = Span {
                current,
                original: LineRange::single(line.original_line),
                original_path: line.original_path.clone(),
            };
            Some(Piece { commit: line.commit, span, chain })
        };

        let Span { current, original, .. } = &piece.span;
        if current.len() != original.len() || origin.lines.len() != current.len() as usize {
            // Already lost track of which line is which, so the lines stay together.
            return Ok(match follow(*current, range) {
                Some(piece) => (Vec::new(), vec![piece]),
                None => (vec![piece.clone()], Vec::new()),
            });
        }
        let (mut settled, mut further) = (Vec::new(), Vec::new());
        for (offset, range) in (0..).zip(&origin.lines) {
            let here = LineRange::single(current.start + offset);
            if let Some(piece) = range.and_then(|range| follow(here, range)) {
                further.push(piece);
            } else {
                let mut stays = piece.clone();
                stays.span.current = here;
                stays.span.original = LineRange::single(original.start + offset);
                settled.push(stays);
            }
        }
        Ok((settled, join(further)))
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

/// Whether two trails are the same, but for where exactly they passed through.
fn same_trail(a: &[Link], b: &[Link]) -> bool {
    let steps = |chain: &[Link]| -> Vec<_> {
        chain.iter().map(|l| (l.commit, l.reason, l.confidence, l.previous_path.clone())).collect()
    };
    steps(a) == steps(b)
}

/// Widens a trail to also cover where another one passed through.
fn cover(chain: &mut [Link], other: &[Link]) {
    for (link, other) in chain.iter_mut().zip(other) {
        let (range, more) = (&mut link.previous_range, other.previous_range);
        *range = LineRange { start: range.start.min(more.start), end: range.end.max(more.end) };
    }
}

/// Adds a span to the previous one where it simply goes on, or where both came from one place.
fn extends(last: &mut Span, next: &Span) -> bool {
    let one_to_one = |s: &Span| s.current.len() == s.original.len();
    let goes_on =
        last.original.end + 1 == next.original.start && one_to_one(last) && one_to_one(next);
    let joins = last.current.end + 1 == next.current.start
        && last.original_path == next.original_path
        && (goes_on || last.original == next.original);
    if joins {
        last.current.end = next.current.end;
        last.original.end = next.original.end;
    }
    joins
}

/// Joins pieces that simply go on, so that they are looked at together.
fn join(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut joined: Vec<Piece> = Vec::new();
    for piece in pieces {
        if let Some(last) = joined.last_mut()
            && last.commit == piece.commit
            && same_trail(&last.chain, &piece.chain)
            && extends(&mut last.span, &piece.span)
        {
            cover(&mut last.chain, &piece.chain);
            continue;
        }
        joined.push(piece);
    }
    joined
}

/// Puts pieces that share a commit and a trail back together, newest commit first.
fn collect(mut pieces: Vec<Piece>, blamed: &Blame) -> Vec<Origin> {
    pieces.sort_by_key(|piece| piece.span.current.start);
    let mut origins: Vec<Origin> = Vec::new();
    for Piece { commit, span, chain } in pieces {
        let same = origins.iter_mut().find(|o| o.commit == commit && same_trail(&o.chain, &chain));
        let Some(origin) = same else {
            origins.push(Origin { commit, spans: vec![span], chain });
            continue;
        };
        cover(&mut origin.chain, &chain);
        if !origin.spans.last_mut().is_some_and(|last| extends(last, &span)) {
            origin.spans.push(span);
        }
    }
    let time = |o: &Origin| blamed.commits.get(&o.commit).map(|c| c.author.timestamp);
    origins.sort_by_key(|o| std::cmp::Reverse(time(o)));
    origins
}
