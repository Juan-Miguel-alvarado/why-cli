//! Linking commits to pull requests using nothing but the clone.

mod support;

use support::TestRepo;
use why_core::{Explanation, Options, Provenance, Repo, explain};

fn explain_in(repo: &Repo, path: &str) -> Explanation {
    let target = repo.root().join(path).to_string_lossy().parse().expect("valid target");
    explain(repo, &target, &Options::default()).expect("explain")
}

/// The pull request of the only commit behind `path`.
fn found(repo: &TestRepo, path: &str) -> Option<(u64, Provenance)> {
    let explanation = explain_in(&repo.open(), path);
    assert_eq!(explanation.entries.len(), 1);
    assert_eq!(explanation.notes, []);
    explanation.entries[0].pull_request.as_ref().map(|pr| (pr.number, pr.provenance))
}

/// A `main` branch with one commit, and `topic` checked out with one more that adds `f.txt`.
fn with_topic() -> TestRepo {
    let mut repo = TestRepo::new();
    repo.commit_file("base.txt", "base\n", "base");
    repo.git(&["switch", "--quiet", "-c", "topic"]);
    repo.commit_file("f.txt", "work\n", "work");
    repo
}

fn merge_into_main(repo: &mut TestRepo, branches: &[&str], title: &str) {
    repo.git(&["switch", "--quiet", "main"]);
    repo.merge(branches, title);
}

#[test]
fn squash_suffix() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "a\n", "Fix the thing (#12)");
    assert_eq!(found(&repo, "f.txt"), Some((12, Provenance::SquashSuffix)));
}

#[test]
fn trailer() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "a\n", "Fix the thing\n\nWhy.\n\nPull-Request: #34");
    assert_eq!(found(&repo, "f.txt"), Some((34, Provenance::Trailer)));
}

#[test]
fn merge_commit() {
    let mut repo = with_topic();
    merge_into_main(&mut repo, &["topic"], "Merge pull request #56 from ana/topic");
    assert_eq!(found(&repo, "f.txt"), Some((56, Provenance::MergeCommit)));
    assert_eq!(found(&repo, "base.txt"), None, "main's own history is not part of the branch");
}

#[test]
fn the_first_strategy_that_answers_wins() {
    let mut repo = TestRepo::new();
    repo.commit_file("base.txt", "base\n", "base");
    repo.git(&["switch", "--quiet", "-c", "topic"]);
    repo.commit_file("a.txt", "a\n", "Fix (#1)\n\nPull-Request: #2");
    repo.commit_file("b.txt", "b\n", "Fix\n\nPull-Request: #2");
    merge_into_main(&mut repo, &["topic"], "Merge pull request #3 from ana/topic");
    assert_eq!(found(&repo, "a.txt"), Some((1, Provenance::SquashSuffix)));
    assert_eq!(found(&repo, "b.txt"), Some((2, Provenance::Trailer)));
}

#[test]
fn no_pull_request_at_all() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "a\n", "fixes #123\n\nFixes: #123");
    assert_eq!(found(&repo, "f.txt"), None);
}

#[test]
fn a_commit_that_never_reached_the_default_branch() {
    let repo = with_topic();
    assert_eq!(found(&repo, "f.txt"), None);
}

#[test]
fn a_repository_without_a_recognisable_default_branch() {
    let mut repo = with_topic();
    merge_into_main(&mut repo, &["topic"], "Merge pull request #56 from ana/topic");
    repo.git(&["branch", "-m", "main", "trunk"]);
    // Must not be taken for `master`.
    repo.git(&["branch", "master/old"]);
    assert_eq!(found(&repo, "f.txt"), None);
}

#[test]
fn the_remote_default_branch_is_preferred_over_the_local_one() {
    let mut repo = with_topic();
    merge_into_main(&mut repo, &["topic"], "Merge pull request #56 from ana/topic");
    repo.git(&["update-ref", "refs/remotes/origin/trunk", "main~1"]);
    repo.git(&["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/trunk"]);
    assert_eq!(found(&repo, "f.txt"), None, "origin has not merged it yet");
}

#[test]
fn nested_branches_resolve_to_the_merge_that_reached_the_default_branch() {
    let mut repo = with_topic();
    repo.git(&["switch", "--quiet", "-c", "outer", "main"]);
    repo.commit("outer work");
    repo.merge(&["topic"], "Merge pull request #1 from ana/topic");
    merge_into_main(&mut repo, &["outer"], "Merge pull request #2 from ana/outer");
    assert_eq!(found(&repo, "f.txt"), Some((2, Provenance::MergeCommit)));
}

#[test]
fn a_later_pull_request_does_not_claim_what_an_earlier_merge_carried() {
    let mut repo = with_topic();
    merge_into_main(&mut repo, &["topic"], "Merge branch 'topic'");
    repo.git(&["switch", "--quiet", "-c", "later"]);
    repo.commit_file("later.txt", "later\n", "later");
    merge_into_main(&mut repo, &["later"], "Merge pull request #2 from ana/later");
    assert_eq!(found(&repo, "f.txt"), None);
    assert_eq!(found(&repo, "later.txt"), Some((2, Provenance::MergeCommit)));
}

#[test]
fn several_commits_are_looked_up_together() {
    let mut repo = with_topic();
    repo.commit_file("f.txt", "work\nmore\n", "more work");
    merge_into_main(&mut repo, &["topic"], "Merge pull request #1 from ana/topic");
    repo.git(&["switch", "--quiet", "-c", "later"]);
    repo.commit_file("f.txt", "work\nmore\nlater\n", "later");
    merge_into_main(&mut repo, &["later"], "Merge pull request #2 from ana/later");

    let numbers: Vec<_> = explain_in(&repo.open(), "f.txt")
        .entries
        .into_iter()
        .map(|entry| entry.pull_request.map(|pr| pr.number))
        .collect();
    assert_eq!(numbers, [Some(2), Some(1), Some(1)]);
}

#[test]
fn a_first_commit_that_was_merged_in() {
    let mut repo = TestRepo::new();
    repo.commit_file("base.txt", "base\n", "base");
    repo.git(&["switch", "--quiet", "--orphan", "imported"]);
    repo.commit_file("f.txt", "work\n", "imported");
    repo.git(&["switch", "--quiet", "main"]);
    repo.merge(&["--allow-unrelated-histories", "imported"], "Merge pull request #4 from a/b");
    assert_eq!(found(&repo, "f.txt"), Some((4, Provenance::MergeCommit)));
}

#[test]
fn octopus_merge() {
    let mut repo = with_topic();
    repo.git(&["switch", "--quiet", "-c", "other", "main"]);
    repo.commit_file("other.txt", "other\n", "other");
    merge_into_main(&mut repo, &["topic", "other"], "Merge pull request #8 from ana/both");
    assert_eq!(found(&repo, "f.txt"), Some((8, Provenance::MergeCommit)));
    assert_eq!(found(&repo, "other.txt"), Some((8, Provenance::MergeCommit)));
}

#[test]
fn lines_written_by_the_merge_itself() {
    let mut repo = with_topic();
    merge_into_main(&mut repo, &["topic"], "Merge pull request #56 from ana/topic");
    repo.write("f.txt", "resolved while merging\n");
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "--quiet", "--amend", "--no-edit"]);
    assert_eq!(found(&repo, "f.txt"), Some((56, Provenance::MergeCommit)));
}

#[test]
fn a_shallow_clone_skips_merges_even_when_asked_about_a_subdirectory() {
    let mut origin = TestRepo::new();
    origin.commit_file("base.txt", "base\n", "base");
    origin.git(&["switch", "--quiet", "-c", "topic"]);
    origin.commit_file("a/b/f.txt", "work\n", "work");
    merge_into_main(&mut origin, &["topic"], "Merge pull request #56 from ana/topic");

    let clones = support::empty_dir();
    let clone = clones.path().join("clone");
    let url = format!("file://{}", support::as_unix(origin.path()));
    origin.git(&["clone", "--quiet", "--depth=2", &url, &clone.to_string_lossy()]);

    let worktree = clones.path().join("worktree");
    let in_clone = ["-C", &clone.to_string_lossy()];
    origin.git(
        &[&in_clone[..], &["worktree", "add", "--quiet", "--detach", &worktree.to_string_lossy()]]
            .concat(),
    );
    assert!(Repo::discover(worktree.join("a/b")).unwrap().is_shallow());

    let repo = Repo::discover(clone.join("a/b")).unwrap();
    assert!(repo.is_shallow());
    let explanation = explain_in(&repo, "a/b/f.txt");
    assert_eq!(explanation.entries[0].pull_request, None);
    assert!(explanation.notes.iter().any(|n| n.message.contains("merge commits")));
}

#[test]
fn a_failed_lookup_is_a_note_and_not_an_error() {
    let repo = with_topic();
    // A default branch that names an object which does not exist.
    repo.write(".git/refs/heads/main", format!("{}\n", "1".repeat(40)));
    let explanation = explain_in(&repo.open(), "f.txt");
    assert_eq!(explanation.entries[0].pull_request, None);
    assert!(explanation.has_warnings());
}

#[test]
fn json_keeps_its_shape() {
    let mut repo = TestRepo::new();
    repo.commit_file("a.txt", "a\n", "Fix (#12)");
    repo.commit_file("b.txt", "b\n", "plain");
    let json = |path| serde_json::to_value(explain_in(&repo.open(), path)).unwrap();

    let with = json("a.txt");
    assert_eq!(with["schema_version"], 1);
    assert_eq!(with["entries"][0]["pull_request"]["number"], 12);
    assert_eq!(with["entries"][0]["pull_request"]["provenance"], "squash_suffix");
    assert!(json("b.txt")["entries"][0]["pull_request"].is_null());
}

#[test]
fn a_branch_stacked_on_another_does_not_claim_its_commits() {
    let mut repo = with_topic();
    repo.git(&["switch", "--quiet", "-c", "stacked"]);
    repo.commit_file("stacked.txt", "stacked\n", "stacked");
    merge_into_main(&mut repo, &["topic"], "Merge pull request #1 from ana/topic");
    merge_into_main(&mut repo, &["stacked"], "Merge pull request #2 from ana/stacked");
    assert_eq!(found(&repo, "f.txt"), Some((1, Provenance::MergeCommit)));
    assert_eq!(found(&repo, "stacked.txt"), Some((2, Provenance::MergeCommit)));
}
