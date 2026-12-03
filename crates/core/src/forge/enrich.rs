//! Filling in what only a forge knows.

use std::collections::BTreeSet;

use super::{Forge, Provenance, PullRequest};
use crate::error::Result;
use crate::explain::{Entry, Note};
use crate::oid::Oid;

/// Completes the pull requests of entries with what the forge knows about them.
///
/// Never fails: when the forge cannot be asked, a note says why and the entries keep what was
/// found locally.
pub(crate) fn enrich(forge: &dyn Forge, entries: &mut [Entry], notes: &mut Vec<Note>) {
    if let Err(error) = try_enrich(forge, entries) {
        notes.push(Note::warning(format!("pull request details are missing: {error}")));
    }
}

fn try_enrich(forge: &dyn Forge, entries: &mut [Entry]) -> Result<()> {
    fill(forge, entries)?;

    // Also asks about commits whose number just turned out not to be a pull request's.
    let unknown: Vec<Oid> =
        entries.iter().filter(|e| e.pull_request.is_none()).map(|e| e.commit.oid).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let numbers = forge.numbers_for_commits(&unknown)?;
    for entry in entries.iter_mut().filter(|e| e.pull_request.is_none()) {
        entry.pull_request = numbers
            .get(&entry.commit.oid)
            .map(|number| PullRequest::unresolved(*number, Provenance::Api));
    }
    fill(forge, entries)
}

/// Replaces bare numbers with whole pull requests, or with nothing when there is no such pull
/// request: local strategies cannot tell one from an issue.
fn fill(forge: &dyn Forge, entries: &mut [Entry]) -> Result<()> {
    let bare = |entry: &Entry| entry.pull_request.as_ref().is_some_and(|pr| !pr.is_enriched());
    let numbers: BTreeSet<u64> = entries
        .iter()
        .filter(|e| bare(e))
        .filter_map(|e| e.pull_request.as_ref())
        .map(|pr| pr.number)
        .collect();
    if numbers.is_empty() {
        return Ok(());
    }
    let found = forge.pull_requests(&numbers.into_iter().collect::<Vec<_>>())?;
    for entry in entries.iter_mut().filter(|e| bare(e)) {
        entry.pull_request = entry.pull_request.take().and_then(|known| {
            let fetched = found.get(&known.number)?.clone();
            Some(PullRequest { provenance: known.provenance, ..fetched })
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Forge, Provenance, PullRequest, enrich};
    use crate::commit::{Commit, Signature};
    use crate::error::{Error, Result};
    use crate::explain::Entry;
    use crate::oid::Oid;

    /// Knows pull request 1, and that it introduced the commit "bbb…".
    struct Fake;

    impl Forge for Fake {
        fn pull_requests(&self, numbers: &[u64]) -> Result<BTreeMap<u64, PullRequest>> {
            let mut one = PullRequest::unresolved(1, Provenance::Api);
            one.title = Some("One".to_owned());
            Ok(numbers.iter().filter(|n| **n == 1).map(|n| (*n, one.clone())).collect())
        }

        fn numbers_for_commits(&self, commits: &[Oid]) -> Result<BTreeMap<Oid, u64>> {
            Ok(commits.iter().filter(|c| **c == oid('b')).map(|c| (*c, 1)).collect())
        }
    }

    struct Offline;

    impl Forge for Offline {
        fn pull_requests(&self, _: &[u64]) -> Result<BTreeMap<u64, PullRequest>> {
            Err(Error::Forge("offline".to_owned()))
        }

        fn numbers_for_commits(&self, _: &[Oid]) -> Result<BTreeMap<Oid, u64>> {
            Err(Error::Forge("offline".to_owned()))
        }
    }

    fn oid(digit: char) -> Oid {
        digit.to_string().repeat(40).parse().unwrap()
    }

    fn entry(digit: char, number: Option<u64>) -> Entry {
        Entry {
            commit: Commit {
                oid: oid(digit),
                author: Signature::default(),
                committer: Signature::default(),
                summary: String::new(),
                body: String::new(),
                parents: vec![],
            },
            spans: vec![],
            pull_request: number.map(|n| PullRequest::unresolved(n, Provenance::SquashSuffix)),
            chain: vec![],
        }
    }

    fn enriched(forge: &dyn Forge, entry: Entry) -> (Option<PullRequest>, usize) {
        let (mut entries, mut notes) = ([entry], Vec::new());
        enrich(forge, &mut entries, &mut notes);
        let [entry] = entries;
        (entry.pull_request, notes.len())
    }

    #[test]
    fn details_are_added_and_the_way_it_was_found_is_kept() {
        let (pr, notes) = enriched(&Fake, entry('a', Some(1)));
        let pr = pr.unwrap();
        assert_eq!((pr.title.as_deref(), pr.provenance), (Some("One"), Provenance::SquashSuffix));
        assert_eq!(notes, 0);
    }

    #[test]
    fn a_number_that_is_not_a_pull_request_is_dropped_or_corrected() {
        assert_eq!(enriched(&Fake, entry('a', Some(7))), (None, 0));
        let (pr, _) = enriched(&Fake, entry('b', Some(7)));
        assert_eq!(pr.map(|pr| (pr.number, pr.provenance)), Some((1, Provenance::Api)));
    }

    #[test]
    fn a_commit_without_a_number_is_asked_about() {
        assert_eq!(enriched(&Fake, entry('b', None)).0.unwrap().title.as_deref(), Some("One"));
        assert_eq!(enriched(&Fake, entry('a', None)), (None, 0));
    }

    #[test]
    fn without_an_answer_what_is_known_is_kept() {
        let (pr, notes) = enriched(&Offline, entry('a', Some(1)));
        assert_eq!((pr.unwrap().number, notes), (1, 1));
    }
}
