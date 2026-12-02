//! The awkward cases. Every one of these should either work or fail with a specific, actionable
//! error — never a panic, and never a generic "git said no".

mod support;

use support::{TestRepo, add_submodule, empty_dir};
use why_core::{BlameOptions, Error, Options, Repo, Target, blame, explain};

fn target(spec: &str) -> Target {
    spec.parse().expect("valid target")
}

#[test]
fn a_directory_that_is_not_a_repository() {
    let dir = empty_dir();
    let error = Repo::discover(dir.path()).unwrap_err();
    assert!(matches!(error, Error::NotARepository { .. }), "got {error:?}");
}

#[test]
fn a_path_that_does_not_exist_at_all() {
    let error = Repo::discover("/definitely/not/here/at/all").unwrap_err();
    assert!(matches!(error, Error::NotARepository { .. }), "got {error:?}");
}

#[test]
fn a_repository_with_no_commits_yet() {
    let repo = TestRepo::new();
    let opened = repo.open();

    assert!(matches!(opened.head().unwrap_err(), Error::UnbornHead));

    repo.write("f.txt", "a\n");
    let error = blame(&opened, &target("f.txt"), &BlameOptions::default()).unwrap_err();
    assert!(matches!(error, Error::UnbornHead), "got {error:?}");
}

#[test]
fn a_brand_new_file_with_no_history() {
    let mut repo = TestRepo::new();
    repo.commit_file("tracked.txt", "a\n", "first");
    repo.write("untracked.txt", "brand new\n");

    let error =
        blame(&repo.open(), &target("untracked.txt"), &BlameOptions::default()).unwrap_err();
    assert!(matches!(error, Error::PathNotTracked { .. }), "got {error:?}");
}

#[test]
fn lines_past_the_end_of_the_file() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "1\n2\n3\n4\n", "first");

    let error = blame(&repo.open(), &target("f.txt:10-20"), &BlameOptions::default()).unwrap_err();
    match error {
        Error::LineOutOfRange { file_lines, requested, .. } => {
            assert_eq!(file_lines, 4);
            assert_eq!(requested.to_string(), "10-20");
        }
        other => panic!("expected LineOutOfRange, got {other:?}"),
    }
}

#[test]
fn a_range_that_starts_inside_the_file_and_runs_past_the_end() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "1\n2\n", "first");

    // Git clamps this rather than failing, and so do we: the user gets what exists.
    let blamed = blame(&repo.open(), &target("f.txt:1-99"), &BlameOptions::default());
    match blamed {
        Ok(blame) => assert_eq!(blame.lines.len(), 2),
        Err(Error::LineOutOfRange { file_lines, .. }) => assert_eq!(file_lines, 2),
        Err(other) => panic!("expected either clamping or LineOutOfRange, got {other:?}"),
    }
}

#[test]
fn a_binary_file() {
    let mut repo = TestRepo::new();
    repo.write("blob.bin", [0x00, 0x01, 0x02, b'h', b'i', 0x00]);
    repo.commit("add a binary blob");

    let error = blame(&repo.open(), &target("blob.bin"), &BlameOptions::default()).unwrap_err();
    assert!(matches!(error, Error::BinaryFile { .. }), "got {error:?}");
}

#[test]
fn an_empty_file() {
    let mut repo = TestRepo::new();
    repo.commit_file("empty.txt", "", "add an empty file");

    let explanation = explain(&repo.open(), &target("empty.txt"), &Options::default()).unwrap();

    assert_eq!(explanation.entries, [] as [why_core::Entry; 0]);
    assert_eq!(explanation.author_count(), 0);
    assert!(
        explanation.notes.iter().any(|n| n.message.contains("no lines")),
        "an empty file should be explained, not silently blank: {:?}",
        explanation.notes
    );
}

#[test]
fn a_detached_head() {
    let mut repo = TestRepo::new();
    let first = repo.commit_file("f.txt", "one\n", "first");
    repo.commit_file("f.txt", "one\ntwo\n", "second");
    repo.git(&["checkout", "--quiet", &first]);

    let opened = repo.open();
    let head = opened.head().unwrap();
    assert!(head.is_detached(), "branch should be None when HEAD is detached");
    assert_eq!(head.oid.to_string(), first);

    let blamed = blame(&opened, &target("f.txt"), &BlameOptions::default()).unwrap();
    assert_eq!(blamed.lines.len(), 1, "blame follows the detached HEAD, not the branch");
}

#[test]
fn a_repository_with_no_remote() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "a\n", "first");

    assert_eq!(repo.open().remote_url("origin").unwrap(), None, "no remote is not an error");
}

#[test]
fn a_remote_that_is_not_github() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "a\n", "first");
    repo.git(&["remote", "add", "origin", "https://gitlab.example.com/team/project.git"]);

    let url = repo.open().remote_url("origin").unwrap();
    assert_eq!(url.as_deref(), Some("https://gitlab.example.com/team/project.git"));

    // Non-GitHub remotes must not stop the local answer from being produced.
    let explanation = explain(&repo.open(), &target("f.txt"), &Options::default()).unwrap();
    assert_eq!(explanation.entries.len(), 1);
}

#[test]
fn a_file_inside_a_submodule() {
    let mut parent = TestRepo::new();
    parent.commit_file("top.txt", "top\n", "first");
    let (_inner_dir, submodule_path) = add_submodule(&parent, "vendor");

    // Discovery finds the submodule's own repository, which is where the file's history lives.
    let file = submodule_path.join("inner.txt");
    let repo = Repo::discover(&file).unwrap();
    let blamed = blame(&repo, &Target::file(&file), &BlameOptions::default()).unwrap();

    assert_eq!(blamed.lines.len(), 1);
    assert_eq!(
        blamed.commits.values().next().unwrap().summary,
        "submodule commit",
        "blame should read the submodule's history, not the parent's"
    );
}

#[test]
fn a_path_with_spaces_and_non_ascii_characters() {
    let mut repo = TestRepo::new();
    let path = "diseño de red/año 2024.txt";
    repo.commit_file(path, "línea uno\nlínea dos\n", "add a file with an awkward name");

    let blamed = blame(&repo.open(), &Target::file(path), &BlameOptions::default()).unwrap();

    assert_eq!(blamed.lines.len(), 2);
    assert_eq!(support::as_unix(&blamed.path), path, "the path must survive without octal quoting");
}

#[test]
fn a_file_with_windows_line_endings() {
    let mut repo = TestRepo::new();
    repo.write("crlf.txt", "one\r\ntwo\r\nthree\r\n");
    repo.commit("add a CRLF file");

    let blamed = blame(&repo.open(), &target("crlf.txt"), &BlameOptions::default()).unwrap();
    assert_eq!(blamed.lines.len(), 3, "CR must not be counted as an extra line");
}

#[test]
fn a_file_without_a_trailing_newline() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "no newline at the end", "first");

    let blamed = blame(&repo.open(), &target("f.txt"), &BlameOptions::default()).unwrap();
    assert_eq!(blamed.lines.len(), 1);
}

#[test]
fn a_revision_that_does_not_exist() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.txt", "a\n", "first");

    let spec = Target::file("f.txt").at_rev("no-such-branch");
    let error = blame(&repo.open(), &spec, &BlameOptions::default()).unwrap_err();
    assert!(matches!(error, Error::Parse { what: "revision", .. }), "got {error:?}");
}

#[test]
fn a_file_that_existed_then_was_deleted() {
    let mut repo = TestRepo::new();
    repo.commit_file("gone.txt", "here for now\n", "add it");
    let alive = repo.head();
    repo.git(&["rm", "--quiet", "gone.txt"]);
    repo.commit("delete it");

    // At HEAD the path is gone and we say so...
    let error = blame(&repo.open(), &target("gone.txt"), &BlameOptions::default()).unwrap_err();
    assert!(matches!(error, Error::PathNotTracked { .. }), "got {error:?}");

    // ...but it is still explainable at the revision where it lived.
    let spec = Target::file("gone.txt").at_rev(&alive);
    let blamed = blame(&repo.open(), &spec, &BlameOptions::default()).unwrap();
    assert_eq!(blamed.lines.len(), 1);
}

#[test]
fn a_directory_instead_of_a_file() {
    let mut repo = TestRepo::new();
    repo.commit_file("dir/f.txt", "a\n", "first");

    let error = blame(&repo.open(), &target("dir"), &BlameOptions::default()).unwrap_err();
    assert!(matches!(error, Error::PathNotTracked { .. }), "got {error:?}");
}

#[test]
fn every_error_says_something_a_human_can_act_on() {
    let dir = empty_dir();
    let message = Repo::discover(dir.path()).unwrap_err().to_string();
    assert!(message.contains("not inside a git repository"), "got {message:?}");
    assert!(!message.is_empty() && !message.starts_with("Error"));
}
