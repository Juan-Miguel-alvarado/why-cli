//! Lines on their way back, and putting them together again.

use super::Origin;
use crate::blame::{Blame, Span};
use crate::history::Link;
use crate::oid::Oid;
use crate::range::LineRange;

/// Some lines, and how far back they have been followed.
#[derive(Debug, Clone)]
pub(super) struct Piece {
    pub(super) commit: Oid,
    pub(super) span: Span,
    pub(super) chain: Vec<Link>,
}

impl Piece {
    /// Whether its lines still match today's one by one.
    pub(super) fn is_one_to_one(&self) -> bool {
        self.span.current.len() == self.span.original.len()
    }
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
pub(super) fn join(pieces: Vec<Piece>) -> Vec<Piece> {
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
pub(super) fn collect(mut pieces: Vec<Piece>, blamed: &Blame) -> Vec<Origin> {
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
