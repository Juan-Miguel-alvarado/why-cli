//! Finding a commit's pull request from the clone alone.

mod graph;
mod history;
mod message;

use std::collections::{BTreeMap, BTreeSet};

use self::graph::Graph;
pub(crate) use self::history::History;
use super::{Provenance, PullRequest};
use crate::commit;
use crate::error::Result;
use crate::explain::{Entry, Note};
use crate::oid::Oid;
use crate::repo::Repo;

/// Fills in the pull request of every entry whose commit can be linked to one.
///
/// Never fails: a lookup that goes wrong becomes a note and leaves the entries as they were.
pub(crate) fn link(repo: &Repo, history: History, entries: &mut [Entry], notes: &mut Vec<Note>) {
    for entry in entries.iter_mut() {
        entry.pull_request = message::named_by(&entry.commit);
    }

    let pending: Vec<Oid> =
        entries.iter().filter(|e| e.pull_request.is_none()).map(|e| e.commit.oid).collect();
    if pending.is_empty() {
        return;
    }
    if repo.is_shallow() {
        // With history cut off, a merge can appear to be the first to carry a commit that an
        // older, missing one already had.
        notes.push(Note::info(
            "pull requests were not looked up in merge commits because this is a shallow clone",
        ));
        return;
    }

    match from_merges(repo, history, &pending) {
        Ok(mut found) => {
            for entry in entries.iter_mut().filter(|e| e.pull_request.is_none()) {
                entry.pull_request = found.remove(&entry.commit.oid);
            }
        }
        Err(error) => notes.push(Note::warning(format!(
            "pull requests could not be looked up in merge commits: {error}"
        ))),
    }
}

/// The pull requests named by the merges that first carried each commit into the default branch.
///
/// Costs the same few git processes however many commits are asked about.
fn from_merges(
    repo: &Repo,
    history: History,
    commits: &[Oid],
) -> Result<BTreeMap<Oid, PullRequest>> {
    let Some((tip, text)) = history.read(repo, commits)? else {
        return Ok(BTreeMap::new());
    };
    let carriers = graph::carriers(&Graph::parse(&text), &tip.to_string(), commits)?;
    let merges: Vec<Oid> =
        carriers.values().copied().collect::<BTreeSet<_>>().into_iter().collect();
    let messages = commit::load_details(repo, &merges)?;

    Ok(carriers
        .into_iter()
        .filter_map(|(oid, merge)| {
            let (summary, _) = commit::split_message(&messages.get(&merge)?.message);
            let number = message::merge_title(&summary)?;
            let mut pr = PullRequest::unresolved(number, Provenance::MergeCommit);
            pr.merge_commit = Some(merge);
            Some((oid, pr))
        })
        .collect())
}
