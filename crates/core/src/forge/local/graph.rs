//! The shape of a branch's history, and which merge brought in what.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use crate::error::Result;
use crate::oid::Oid;

/// Hashes object ids as text.
///
/// They are evenly spread already, so a few of their characters do: the default hasher takes
/// longer than everything else done with the history put together.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn write(&mut self, bytes: &[u8]) {
        // Hashing a `str` ends with a one byte write, which says nothing about the id.
        if let [low, high, ..] = bytes.as_chunks::<8>().0 {
            // Hex digits only vary in the low bits of each byte; overlap two runs of them and mix.
            let (low, high) = (u64::from_le_bytes(*low), u64::from_le_bytes(*high));
            self.0 = (low ^ high.rotate_left(4)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            self.0 ^= self.0 >> 32;
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;
type IdSet<K> = HashSet<K, BuildHasherDefault<IdHasher>>;

/// Who descends from whom, as printed by `git rev-list --parents`.
///
/// Borrows the ids as text: parsing every commit in the history would cost more than the walk.
pub(super) struct Graph<'a> {
    parents: IdMap<&'a str, &'a str>,
}

impl<'a> Graph<'a> {
    pub(super) fn parse(text: &'a str) -> Self {
        Self { parents: text.lines().map(|l| l.split_once(' ').unwrap_or((l, ""))).collect() }
    }

    // `use<'a>`: the ids live as long as the text, not as long as this borrow of the graph.
    fn parents_of(&self, oid: &str) -> impl Iterator<Item = &'a str> + use<'a> {
        let parents = self.parents.get(oid).copied().unwrap_or_default();
        parents.split(' ').filter(|parent| !parent.is_empty())
    }

    /// The commits made on the branch ending at `tip`, newest first.
    fn branch(&self, tip: &'a str) -> Vec<&'a str> {
        std::iter::successors(Some(tip), |oid| self.parents_of(oid).next()).collect()
    }
}

/// Maps each commit to the merge that first brought it into the branch ending at `tip`.
///
/// A merge made on the branch itself is its own carrier; an ordinary commit made there has none.
pub(super) fn carriers(graph: &Graph, tip: &str, commits: &[Oid]) -> Result<BTreeMap<Oid, Oid>> {
    let branch = graph.branch(tip);
    let mut wanted: IdMap<String, Oid> = commits.iter().map(|c| (c.to_string(), *c)).collect();
    let mut found = BTreeMap::new();

    // Commits made on the branch itself are settled first, so that the history a side branch
    // started from is never mistaken for part of it.
    for oid in &branch {
        if let Some(commit) = wanted.remove(*oid) {
            let is_merge = graph.parents_of(oid).nth(1).is_some();
            if is_merge {
                found.insert(commit, commit);
            }
        }
    }

    // Oldest merge first: whichever reaches a commit first is the one that brought it in. The
    // branch counts as seen, which ends each walk where its side branch began.
    let mut seen: IdSet<&str> =
        IdSet::with_capacity_and_hasher(graph.parents.len(), BuildHasherDefault::default());
    seen.extend(branch.iter().copied());
    for merge in branch.iter().rev() {
        if wanted.is_empty() {
            break;
        }
        let mut stack: Vec<&str> = graph.parents_of(merge).skip(1).collect();
        while let Some(oid) = stack.pop() {
            if !seen.insert(oid) {
                continue;
            }
            if let Some(commit) = wanted.remove(oid) {
                found.insert(commit, merge.parse()?);
            }
            stack.extend(graph.parents_of(oid));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{Graph, carriers};
    use crate::oid::Oid;

    /// A full id made out of one hex digit.
    fn id(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    /// Which merge carried `commit`, in a history whose lines are like "c b a" and whose newest
    /// commit comes first.
    fn carrier(history: &[&str], commit: char) -> Option<char> {
        let text: Vec<String> = history
            .iter()
            .map(|line| line.split(' ').map(|c| id(c.chars().next().unwrap())).collect::<Vec<_>>())
            .map(|ids| ids.join(" "))
            .collect();
        let tip = text[0][..40].to_owned();
        let commit: Oid = id(commit).parse().unwrap();
        let found = carriers(&Graph::parse(&text.join("\n")), &tip, &[commit]).unwrap();
        found.get(&commit).map(|merge| merge.to_string().chars().next().unwrap())
    }

    #[test]
    fn a_side_branch_is_carried_by_its_merge() {
        // a ── d   with b on the side
        let history = ["d a b", "b a", "a"];
        assert_eq!(carrier(&history, 'b'), Some('d'));
        assert_eq!(carrier(&history, 'a'), None, "made on the branch");
        assert_eq!(carrier(&history, 'd'), Some('d'), "a merge carries itself");
        assert_eq!(carrier(&history, 'f'), None, "not in the history");
    }

    #[test]
    fn the_oldest_merge_wins() {
        // c merges b; e merges d, which was built on b.
        let history = ["e c d", "d b", "c a b", "b a", "a"];
        assert_eq!(carrier(&history, 'b'), Some('c'));
        assert_eq!(carrier(&history, 'd'), Some('e'));
    }

    #[test]
    fn a_merge_inside_a_side_branch_does_not_count() {
        // c merges b on the side; d brings both in.
        let history = ["d a c", "c a b", "b a", "a"];
        assert_eq!(carrier(&history, 'b'), Some('d'));
        assert_eq!(carrier(&history, 'c'), Some('d'));
    }

    #[test]
    fn history_may_end_before_the_first_commit() {
        // What `^b^@` leaves: a is named as a parent but has no line of its own.
        assert_eq!(carrier(&["d a b", "b a"], 'b'), Some('d'));
    }

    #[test]
    fn there_may_be_no_merges() {
        assert_eq!(carrier(&["b a", "a"], 'a'), None);
    }
}
