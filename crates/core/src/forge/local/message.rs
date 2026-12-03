//! Reading pull request numbers out of commit messages.

use super::super::{Provenance, PullRequest};
use crate::commit::Commit;

/// The pull request a commit's own message names.
pub(super) fn named_by(commit: &Commit) -> Option<PullRequest> {
    if let Some(number) = squash_suffix(&commit.summary) {
        return Some(PullRequest::unresolved(number, Provenance::SquashSuffix));
    }
    trailer(&commit.body).map(|number| PullRequest::unresolved(number, Provenance::Trailer))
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
pub(super) fn merge_title(summary: &str) -> Option<u64> {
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
