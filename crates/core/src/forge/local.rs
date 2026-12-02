//! Finding a commit's pull request from the clone alone.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{Provenance, PullRequest};
use crate::commit::{self, Commit};
use crate::error::Result;
use crate::explain::{Entry, Note};
use crate::git::Background;
use crate::oid::Oid;
use crate::repo::Repo;

/// The default branch's history, read while blame runs so that waiting for both costs little more
/// than waiting for one.
pub(crate) struct History {
    tip: Result<Option<Oid>>,
    reading: Option<Background>,
}

impl History {
    /// Starts reading.
    pub(crate) fn start(repo: &Repo) -> Self {
        if repo.is_shallow() {
            return Self { tip: Ok(None), reading: None };
        }
        let tip = repo.default_branch_tip();
        let reading = match &tip {
            Ok(Some(tip)) => repo.git().start(&["rev-list", "--parents", &tip.to_string(), "--"]),
            _ => None,
        };
        Self { tip, reading }
    }

    /// The part of the history that can say who carried `commits`, and where it ends.
    fn read(self, repo: &Repo, commits: &[Oid]) -> Result<Option<(Oid, String)>> {
        let Some(tip) = self.tip? else {
            return Ok(None);
        };
        let tip_arg = tip.to_string();
        let shorter = if let [only] = commits {
            // Whatever came before a lone commit cannot have carried it, so a shorter history will
            // do. Which is quicker depends on its age: take whichever arrives first. Several
            // commits would need their common ancestor, and finding it costs as much as reading
            // everything.
            let before = format!("^{only}^@");
            repo.git().start(&["rev-list", "--parents", &tip_arg, &before, "--"])
        } else {
            None
        };
        let text = match (self.reading, shorter) {
            (Some(whole), Some(shorter)) => Background::first(whole, shorter),
            (whole, shorter) => whole.or(shorter).and_then(Background::finish),
        };
        if let Some(text) = text {
            return Ok(Some((tip, text)));
        }
        // Asking again, in the foreground, also yields the reason if it fails again.
        let revisions = format!("{tip_arg}\n").into_bytes();
        let text =
            repo.git().run_text_with_stdin(&["rev-list", "--parents", "--stdin"], revisions)?;
        Ok(Some((tip, text)))
    }
}

/// Fills in the pull request of every entry whose commit can be linked to one.
///
/// Never fails: a lookup that goes wrong becomes a note and leaves the entries as they were.
pub(crate) fn link(repo: &Repo, history: History, entries: &mut [Entry], notes: &mut Vec<Note>) {
    for entry in entries.iter_mut() {
        entry.pull_request = from_message(&entry.commit);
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

/// The pull request a commit's own message names.
fn from_message(commit: &Commit) -> Option<PullRequest> {
    if let Some(number) = squash_suffix(&commit.summary) {
        return Some(PullRequest::unresolved(number, Provenance::SquashSuffix));
    }
    trailer(&commit.body).map(|number| PullRequest::unresolved(number, Provenance::Trailer))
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
    let carriers = carriers(&Graph::parse(&text), &tip.to_string(), commits)?;
    let merges: Vec<Oid> =
        carriers.values().copied().collect::<BTreeSet<_>>().into_iter().collect();
    let messages = commit::load_details(repo, &merges)?;

    Ok(carriers
        .into_iter()
        .filter_map(|(oid, merge)| {
            let (summary, _) = commit::split_message(&messages.get(&merge)?.message);
            let number = merge_title(&summary)?;
            Some((oid, PullRequest::unresolved(number, Provenance::MergeCommit)))
        })
        .collect())
}

/// Who descends from whom, as printed by `git rev-list --parents`.
///
/// Borrows the ids as text: parsing every commit in the history would cost more than the walk.
struct Graph<'a> {
    parents: HashMap<&'a str, &'a str>,
}

impl<'a> Graph<'a> {
    fn parse(text: &'a str) -> Self {
        Self { parents: text.lines().map(|l| l.split_once(' ').unwrap_or((l, ""))).collect() }
    }

    fn parents_of(&self, oid: &str) -> impl Iterator<Item = &'a str> + use<'a> {
        self.parents.get(oid).copied().unwrap_or_default().split_whitespace()
    }

    /// The commits made on the branch ending at `tip`, newest first.
    fn branch(&self, tip: &'a str) -> Vec<&'a str> {
        std::iter::successors(Some(tip), |oid| self.parents_of(oid).next()).collect()
    }
}

/// Maps each commit to the merge that first brought it into the branch ending at `tip`.
///
/// A merge made on the branch itself is its own carrier; an ordinary commit made there has none.
fn carriers(graph: &Graph, tip: &str, commits: &[Oid]) -> Result<BTreeMap<Oid, Oid>> {
    let branch = graph.branch(tip);
    let mut wanted: HashMap<String, Oid> = commits.iter().map(|c| (c.to_string(), *c)).collect();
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
    let mut seen: HashSet<&str> = branch.iter().copied().collect();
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

/// `Fix the thing (#123)`
fn squash_suffix(summary: &str) -> Option<u64> {
    let (_, number) = summary.strip_suffix(')')?.rsplit_once("(#")?;
    positive(number)
}

/// `Pull-Request: #123` in the last paragraph, where trailers live.
///
/// Two different numbers name no pull request in particular.
fn trailer(body: &str) -> Option<u64> {
    let mut numbers =
        body.trim_end().lines().rev().take_while(|line| !line.trim().is_empty()).filter_map(
            |line| {
                let (key, value) = line.split_once(':')?;
                if !key.eq_ignore_ascii_case("pull-request") {
                    return None;
                }
                positive(value.trim().strip_prefix('#')?)
            },
        );
    let first = numbers.next()?;
    numbers.all(|number| number == first).then_some(first)
}

/// `Merge pull request #123 from owner/branch`
fn merge_title(summary: &str) -> Option<u64> {
    let (number, _) = summary.strip_prefix("Merge pull request #")?.split_once(" from ")?;
    positive(number)
}

fn positive(digits: &str) -> Option<u64> {
    // `parse` alone would also accept a leading `+`.
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|number| *number > 0)
}

#[cfg(test)]
mod tests {
    use super::{merge_title, squash_suffix, trailer};

    #[test]
    fn squash_suffix_is_read_from_the_end_of_the_title() {
        assert_eq!(squash_suffix("Fix the thing (#123)"), Some(123));
        assert_eq!(squash_suffix("Backport (#1) (#2)"), Some(2));
        assert_eq!(squash_suffix("Revert \"Fix (#12)\" (#15)"), Some(15));
    }

    #[test]
    fn other_numbers_in_a_title_are_not_pull_requests() {
        for title in [
            "fixes #123",
            "Fix (fixes #123)",
            "Fix #123",
            "(#123) at the start",
            "Revert \"Fix (#12)\"",
            "Fix (#)",
            "Fix (#0)",
            "Fix (#+1)",
            "Fix (#12a)",
            "Fix (#99999999999999999999)",
            "",
        ] {
            assert_eq!(squash_suffix(title), None, "{title}");
        }
    }

    #[test]
    fn trailer_is_read_from_the_last_paragraph() {
        assert_eq!(trailer("Pull-Request: #7"), Some(7));
        assert_eq!(trailer("Why.\n\npull-request: #7\nSigned-off-by: A <a@x>"), Some(7));
        assert_eq!(trailer("Why.\r\n\r\nPull-Request: #7\r\n"), Some(7));
        assert_eq!(trailer("Pull-Request: #7\nPull-Request: #7"), Some(7));
    }

    #[test]
    fn other_lines_are_not_trailers() {
        for body in [
            "fixes #123",
            "Fixes: #123",
            "Pull-Request: 123",
            "Pull-Request: #0",
            "Pull-Request: #12 and more",
            "> Pull-Request: #12",
            "  Pull-Request: #12",
            "Pull-Request: #12\n\nThat was quoted from elsewhere.",
            "Pull-Request: #1\nPull-Request: #2",
            "",
        ] {
            assert_eq!(trailer(body), None, "{body:?}");
        }
    }

    #[test]
    fn merge_title_must_be_the_one_github_writes() {
        assert_eq!(merge_title("Merge pull request #9 from ana/fix"), Some(9));
        for title in ["Merge branch 'main'", "Merge #9", "Merge pull request #x from a/b"] {
            assert_eq!(merge_title(title), None, "{title}");
        }
    }
}
