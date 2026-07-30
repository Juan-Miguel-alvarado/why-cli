//! End-to-end behaviour of blame and `explain` against real repositories.

mod support;

use std::path::Path;

use support::TestRepo;
use why_core::{BlameOptions, CopyDetection, Options, Target, blame, explain};

fn target(spec: &str) -> Target {
    spec.parse().expect("valid target")
}

#[test]
fn attributes_each_line_to_the_commit_that_wrote_it() {
    let mut repo = TestRepo::new();
    let first = repo.commit_file("f.txt", "a\nb\nc\n", "first");
    repo.set_author("Luis Peña", "luis@example.com");
    let second = repo.commit_file("f.txt", "a\nB2\nc\n", "second");

    let blamed = blame(&repo.open(), &target("f.txt"), &BlameOptions::default()).unwrap();

    assert_eq!(blamed.lines.len(), 3);
    assert_eq!(blamed.file_lines, Some(3));
    assert_eq!(blamed.lines[0].commit.to_string(), first);
    assert_eq!(blamed.lines[1].commit.to_string(), second);
    assert_eq!(blamed.lines[2].commit.to_string(), first);
    assert_eq!(blamed.author_count(), 2);
}

#[test]
fn groups_contiguous_lines_and_orders_newest_first() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "1\n2\n3\n4\n", "old");
    let new = repo.commit_file("f.txt", "1\nX\nY\n4\n", "new");

    let blamed = blame(&repo.open(), &target("f.txt"), &BlameOptions::default()).unwrap();
    let groups = blamed.groups();

    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].commit.to_string(), new, "newest commit comes first");
    assert_eq!(groups[0].spans.len(), 1);
    assert_eq!(groups[0].spans[0].current.to_string(), "2-3");
    // The old commit owns two separate runs: line 1 and line 4.
    assert_eq!(groups[1].spans.len(), 2);
    assert_eq!(groups[1].line_count(), 2);
}

#[test]
fn a_line_range_narrows_the_answer() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "1\n2\n3\n4\n5\n", "old");
    let new = repo.commit_file("f.txt", "1\n2\nX\n4\n5\n", "new");

    let blamed = blame(&repo.open(), &target("f.txt:3"), &BlameOptions::default()).unwrap();

    assert_eq!(blamed.lines.len(), 1);
    assert_eq!(blamed.lines[0].line, 3);
    assert_eq!(blamed.lines[0].commit.to_string(), new);
    assert_eq!(blamed.file_lines, None, "line count is unknown when only a range was blamed");
}

#[test]
fn full_commit_messages_survive_the_round_trip() {
    let mut repo = TestRepo::new();
    let sha = repo.commit_file(
        "f.txt",
        "x\n",
        "Fix token refresh race condition\n\nThe lock was taken after the read.\n",
    );

    let blamed = blame(&repo.open(), &target("f.txt"), &BlameOptions::default()).unwrap();
    let commit = &blamed.commits[&sha.parse().unwrap()];

    assert_eq!(commit.summary, "Fix token refresh race condition");
    assert_eq!(commit.body, "The lock was taken after the read.");
    assert_eq!(commit.author.name, "Ana Ruiz");
    assert_eq!(commit.author.email, "ana@example.com");
    assert!(!commit.is_merge());
}

#[test]
fn merges_are_recognised_by_their_parents() {
    let mut repo = TestRepo::new();
    repo.commit_file("base.txt", "base\n", "base");
    repo.git(&["checkout", "--quiet", "-b", "side"]);
    repo.commit_file("side.txt", "side\n", "side work");
    repo.git(&["checkout", "--quiet", "main"]);
    repo.commit_file("main.txt", "main\n", "main work");
    repo.git(&["merge", "--no-ff", "--quiet", "-m", "Merge pull request #42 from side", "side"]);

    let blamed = blame(&repo.open(), &target("side.txt"), &BlameOptions::default()).unwrap();
    // The merge itself introduces no lines, so blame points at the real commit.
    let commit = blamed.commits.values().next().unwrap();
    assert_eq!(commit.summary, "side work");
    assert!(!commit.is_merge());
}

#[test]
fn follows_a_file_through_a_rename() {
    let mut repo = TestRepo::new();
    repo.commit_file("old.txt", "kept\nkept two\n", "write it");
    repo.git(&["mv", "old.txt", "new.txt"]);
    repo.write("new.txt", "kept\nkept two\nadded\n");
    repo.commit("rename and extend");

    let blamed = blame(&repo.open(), &target("new.txt"), &BlameOptions::default()).unwrap();

    assert_eq!(blamed.lines.len(), 3);
    assert_eq!(
        blamed.lines[0].original_path,
        Path::new("old.txt"),
        "lines that predate the rename report where they used to live"
    );
    assert_eq!(blamed.lines[2].original_path, Path::new("new.txt"));
}

#[test]
fn copy_detection_finds_lines_moved_between_files() {
    // Git's -C only reports a copy once it has found at least 40 alphanumeric characters of
    // matching content, so the block has to be a realistic one rather than a toy.
    const BLOCK: &str = "\
pub fn refresh_authentication_token(session: &Session) -> Result<Token> {
    let lock = session.token_lock.acquire()?;
    let refreshed = session.transport.request_new_token(&lock)?;
    session.store_token(refreshed.clone());
    Ok(refreshed)
}
";

    let mut repo = TestRepo::new();
    repo.commit_file(
        "source.txt",
        &format!("fn untouched() {{\n    keep();\n}}\n{BLOCK}"),
        "add helper",
    );
    // Extract the block into its own file, in a single commit.
    repo.write("source.txt", "fn untouched() {\n    keep();\n}\n");
    repo.write("dest.txt", BLOCK);
    repo.commit("move helper to its own file");

    let options = BlameOptions {
        detect_moves: true,
        copies: CopyDetection::SameCommit,
        ..BlameOptions::default()
    };
    let blamed = blame(&repo.open(), &target("dest.txt"), &options).unwrap();

    assert_eq!(
        blamed.lines[0].original_path,
        Path::new("source.txt"),
        "with -C the lines are traced back to the file they came from"
    );
    assert_eq!(blamed.commits.values().next().unwrap().summary, "add helper");
}

#[test]
fn honours_the_repositorys_blame_ignore_revs_file() {
    let mut repo = TestRepo::new();
    let real = repo.commit_file("f.txt", "one\ntwo\n", "the commit that matters");
    let cosmetic = repo.commit_file("f.txt", "    one\n    two\n", "reindent everything");

    // Without the ignore file, blame stops at the cosmetic commit.
    let plain = blame(&repo.open(), &target("f.txt"), &BlameOptions::default()).unwrap();
    assert_eq!(plain.lines[0].commit.to_string(), cosmetic);

    // The project declares the commit cosmetic, and blame looks past it.
    repo.write(".git-blame-ignore-revs", format!("{cosmetic}\n"));
    let ignored = blame(&repo.open(), &target("f.txt"), &BlameOptions::default()).unwrap();
    assert_eq!(
        ignored.lines[0].commit.to_string(),
        real,
        "IgnoreRevs::Auto should pick up .git-blame-ignore-revs without being asked"
    );
}

#[test]
fn explain_fills_the_stable_schema_and_leaves_later_phases_empty() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "a\nb\n", "only commit");

    let explanation = explain(&repo.open(), &target("f.txt"), &Options::default()).unwrap();

    assert_eq!(explanation.schema_version, why_core::SCHEMA_VERSION);
    assert_eq!(explanation.entries.len(), 1);
    assert_eq!(explanation.entries[0].line_count(), 2);
    assert_eq!(explanation.author_count(), 1);
    assert!(explanation.entries[0].pull_request.is_none(), "no forge lookups in phase 1");
    assert!(explanation.entries[0].chain.is_empty(), "no refactor tracking in phase 1");
    assert!(!explanation.has_warnings());
}

#[test]
fn explain_reports_a_root_relative_path_whatever_the_caller_passed() {
    let mut repo = TestRepo::new();
    repo.commit_file("nested/deep/f.txt", "a\n", "commit");

    let absolute = repo.path().join("nested/deep/f.txt");
    let spec = Target::file(&absolute);
    let explanation = explain(&repo.open(), &spec, &Options::default()).unwrap();

    assert_eq!(support::as_unix(&explanation.target.path), "nested/deep/f.txt");
    assert_eq!(explanation.repo_root, repo.open().root());
}

#[test]
fn blames_an_older_revision_on_request() {
    let mut repo = TestRepo::new();
    let first = repo.commit_file("f.txt", "original\n", "first");
    repo.commit_file("f.txt", "replaced\n", "second");

    let spec = Target::file("f.txt").at_rev(&first);
    let blamed = blame(&repo.open(), &spec, &BlameOptions::default()).unwrap();

    assert_eq!(blamed.revision.to_string(), first);
    assert_eq!(blamed.lines[0].commit.to_string(), first);
}
