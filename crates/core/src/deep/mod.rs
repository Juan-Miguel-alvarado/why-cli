//! Following lines back past commits that did not change what they mean.
//!
//! Each step asks one question of one commit: did it only move, re-space, lay out or rename these
//! lines? If so, the lines as they were before it are blamed in turn.

mod diff;
mod judge;
mod tokens;

use std::collections::BTreeMap;

use self::diff::{Hunk, count};
use self::judge::Verdict;
use crate::blame::{self, Blame, BlameOptions, Group, Span, Version};
use crate::error::Result;
use crate::explain::Note;
use crate::history::{Confidence, Link, Reason};
use crate::oid::Oid;
use crate::range::LineRange;
use crate::repo::Repo;
use crate::target::Target;

/// How many commits may be looked past in one run. Each costs a few git processes.
const BUDGET: usize = 100;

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
    let mut walk = Walk { repo, options, blamed, hunks: BTreeMap::new() };
    let mut pending: Vec<Piece> = Vec::new();
    for group in walk.blamed.groups() {
        let commit = group.commit;
        pending.extend(group.spans.into_iter().map(|span| Piece { commit, span, chain: vec![] }));
    }

    let mut done = Vec::new();
    let mut steps = 0;
    let mut failed = None;
    while let Some(piece) = pending.pop() {
        if steps == BUDGET {
            done.push(piece);
            continue;
        }
        match walk.step(&piece) {
            Ok(Some((settled, further))) => {
                steps += usize::from(!further.is_empty());
                done.extend(settled);
                pending.extend(further);
            }
            Ok(None) => done.push(piece),
            Err(error) => {
                failed = Some(error);
                done.push(piece);
            }
        }
    }

    if steps == BUDGET {
        notes.push(Note::warning(format!(
            "stopped after looking past {BUDGET} changes, so some lines may go back further"
        )));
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
}

impl Walk<'_> {
    /// Looks past one commit. Gives the lines that stay with it and those that go further back, or
    /// `None` when all of them stay.
    fn step(&mut self, piece: &Piece) -> Result<Option<(Vec<Piece>, Vec<Piece>)>> {
        let version = (piece.commit, piece.span.original_path.clone());
        let merge = self.blamed.commits.get(&piece.commit).is_none_or(crate::Commit::is_merge);
        let Some(previous) = self.blamed.previous.get(&version).cloned() else {
            return Ok(None);
        };
        // A merge has several pasts, and its change is against all of them at once.
        if merge {
            return Ok(None);
        }
        self.load_hunks(&version, &previous)?;

        let (mut settled, mut further) = (Vec::new(), Vec::new());
        for part in self.split(piece, &version) {
            match self.origin(&part.span, &version, &previous)? {
                Some((range, verdict)) => {
                    further.extend(self.before(&part, &previous, range, verdict)?);
                }
                None => settled.push(part),
            }
        }
        Ok((!further.is_empty()).then_some((settled, further)))
    }

    fn load_hunks(&mut self, version: &Version, previous: &Version) -> Result<()> {
        if self.hunks.contains_key(version) {
            return Ok(());
        }
        let blob = |(oid, path): &Version| crate::repo::blob_name(oid, path);
        let (old, new) = (blob(previous), blob(version));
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

    /// Which lines of the previous version some lines came from, if their meaning was kept.
    fn origin(
        &self,
        span: &Span,
        version: &Version,
        previous: &Version,
    ) -> Result<Option<(LineRange, Verdict)>> {
        let hunks = &self.hunks[version];
        let range = span.original;
        let Some(hunk) = hunks.iter().find(|h| h.added(range.start) && h.added(range.end)) else {
            return Ok(None);
        };
        let index = |line: u32| usize::try_from(line - hunk.new_start).unwrap_or(usize::MAX);
        let (first, last) = (index(range.start), index(range.end));

        let verdict = match judge::layout(hunk, &version.1) {
            Some(verdict) => Some(verdict),
            None => self.renamed(hunk, version, previous)?,
        };
        if let Some(verdict) = verdict {
            let at = |index: usize| hunk.old_start + u32::try_from(index).unwrap_or(u32::MAX);
            return Ok(judge::origin(hunk, first, last)
                .map(|(start, end)| (LineRange { start: at(start), end: at(end) }, verdict)));
        }

        let added = &hunk.new[first..=last];
        Ok(judge::moved_from(hunks, added).map(|start| {
            let range = LineRange { start, end: start + count(added) - 1 };
            (range, Verdict { reason: Reason::Moved, confidence: Confidence::Likely })
        }))
    }

    fn renamed(&self, hunk: &Hunk, new: &Version, old: &Version) -> Result<Option<Verdict>> {
        let Some(rename) = judge::rename(hunk) else {
            return Ok(None);
        };
        let file = |(oid, path): &Version| self.repo.file_at(oid, path);
        Ok(rename.holds(&file(old)?, &file(new)?))
    }

    /// Blames the lines a piece came from.
    fn before(
        &mut self,
        piece: &Piece,
        (oid, path): &Version,
        range: LineRange,
        verdict: Verdict,
    ) -> Result<Vec<Piece>> {
        let target = Target { path: path.clone(), lines: Some(range), rev: Some(oid.to_string()) };
        let older = blame::blame_at(self.repo, &target, path.clone(), *oid, self.options)?;
        let groups = older.groups();
        let Blame { commits, boundary_commits, previous, .. } = older;
        self.blamed.commits.extend(commits);
        self.blamed.boundary_commits.extend(boundary_commits);
        self.blamed.previous.extend(previous);

        let link = |confidence| Link {
            commit: piece.commit,
            reason: verdict.reason,
            confidence,
            previous_range: range,
            previous_path: path.clone(),
        };
        let extended = |confidence| {
            let mut chain = piece.chain.clone();
            chain.push(link(confidence));
            chain
        };

        if range.len() == piece.span.current.len() {
            let pieces = groups.into_iter().flat_map(|group| {
                let chain = extended(verdict.confidence);
                group.spans.into_iter().map(move |mut span| {
                    let offset = |line: u32| piece.span.current.start + (line - range.start);
                    let (start, end) = (offset(span.current.start), offset(span.current.end));
                    span.current = LineRange { start, end };
                    Piece { commit: group.commit, span, chain: chain.clone() }
                })
            });
            return Ok(pieces.collect());
        }

        // The lines no longer match one to one. The newest change to any of them is the answer,
        // and less certain when there were several.
        let confidence = if groups.len() > 1 { Confidence::Uncertain } else { verdict.confidence };
        let newest = groups.into_iter().next().and_then(|group| {
            let mut spans = group.spans.into_iter();
            let mut span = spans.next()?;
            if let Some(last) = spans.next_back().filter(|s| s.original_path == span.original_path)
            {
                span.original.end = span.original.end.max(last.original.end);
            }
            span.current = piece.span.current;
            Some(Piece { commit: group.commit, span, chain: extended(confidence) })
        });
        Ok(newest.into_iter().collect())
    }
}

/// Puts pieces that share a commit and a trail back together, newest commit first.
fn collect(mut pieces: Vec<Piece>, blamed: &Blame) -> Vec<Origin> {
    pieces.sort_by_key(|piece| piece.span.current.start);
    let mut origins: Vec<Origin> = Vec::new();
    for Piece { commit, span, chain } in pieces {
        let trail = |chain: &[Link]| -> Vec<(Oid, Reason, Confidence)> {
            chain.iter().map(|l| (l.commit, l.reason, l.confidence)).collect()
        };
        let same =
            origins.iter_mut().find(|o| o.commit == commit && trail(&o.chain) == trail(&chain));
        let Some(origin) = same else {
            origins.push(Origin { commit, spans: vec![span], chain });
            continue;
        };
        match origin.spans.last_mut() {
            Some(last)
                if last.current.end + 1 == span.current.start
                    && last.original.end + 1 == span.original.start
                    && last.original_path == span.original_path =>
            {
                last.current.end = span.current.end;
                last.original.end = span.original.end;
            }
            _ => origin.spans.push(span),
        }
    }
    let time = |o: &Origin| blamed.commits.get(&o.commit).map(|c| c.author.timestamp);
    origins.sort_by_key(|o| std::cmp::Reverse(time(o)));
    origins
}
