//! Following lines back past commits that did not change what they mean.

mod support;

use support::TestRepo;
use why_core::{Confidence, Entry, Explanation, Options, Reason, explain};

fn deep(repo: &TestRepo, spec: &str) -> Explanation {
    let repo = repo.open();
    let target = repo.root().join(spec).to_string_lossy().parse().expect("valid target");
    explain(&repo, &target, &Options { deep: true, ..Options::default() }).expect("explain")
}

fn trail(entry: &Entry) -> Vec<(String, Reason, Confidence)> {
    entry.chain.iter().map(|l| (l.commit.to_string(), l.reason, l.confidence)).collect()
}

fn current(entry: &Entry) -> String {
    entry.spans.iter().map(|s| s.current.to_string()).collect::<Vec<_>>().join(", ")
}

#[test]
fn without_the_option_nothing_is_followed() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.rs", "f(a,b);\n", "write");
    let format = repo.commit_file("f.rs", "f(a, b);\n", "format");
    let open = repo.open();
    let target = open.root().join("f.rs").to_string_lossy().parse().unwrap();
    let explanation = explain(&open, &target, &Options::default()).unwrap();
    assert_eq!(explanation.entries[0].commit.oid.to_string(), format);
    assert_eq!(explanation.entries[0].chain, []);
}

#[test]
fn spacing_is_looked_past() {
    let mut repo = TestRepo::new();
    let write = repo.commit_file("f.rs", "f(a,b);\ng();\n", "write");
    let format = repo.commit_file("f.rs", "f(a, b);\ng();\n", "format");
    let found = deep(&repo, "f.rs:1");
    assert_eq!(found.entries.len(), 1);
    assert_eq!(found.entries[0].commit.oid.to_string(), write);
    assert_eq!(trail(&found.entries[0]), [(format, Reason::Whitespace, Confidence::Likely)]);
    assert_eq!(found.notes, []);
}

#[test]
fn a_chain_of_changes_is_followed_to_the_logic() {
    let mut repo = TestRepo::new();
    let write = repo.commit_file("f.rs", "total = add(total,one);\n", "write");
    let rename = repo.commit_file("f.rs", "sum = add(sum,one);\n", "rename");
    let format = repo.commit_file("f.rs", "sum = add(\n    sum,\n    one);\n", "format");
    let found = deep(&repo, "f.rs");
    assert_eq!(found.entries.len(), 1);
    assert_eq!(found.entries[0].commit.oid.to_string(), write);
    assert_eq!(current(&found.entries[0]), "1-3");
    assert_eq!(
        trail(&found.entries[0]),
        [
            (format, Reason::Formatting, Confidence::Likely),
            (rename, Reason::Renamed, Confidence::Uncertain)
        ]
    );
}

#[test]
fn a_change_of_meaning_is_where_it_stops() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.rs", "f(1);\n", "write");
    let change = repo.commit_file("f.rs", "f(2);\n", "change");
    repo.commit_file("f.rs", "f( 2 );\n", "format");
    let found = deep(&repo, "f.rs");
    assert_eq!(found.entries[0].commit.oid.to_string(), change);
}

#[test]
fn calling_something_else_is_not_a_rename() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.rs", "open(x);\nkeep();\nclose(y);\n", "write");
    let change = repo.commit_file("f.rs", "close(x);\nkeep();\nclose(y);\n", "change");
    let found = deep(&repo, "f.rs:1");
    assert_eq!(found.entries[0].commit.oid.to_string(), change);
}

#[test]
fn moved_lines_are_followed() {
    let mut repo = TestRepo::new();
    let block = "let the_answer = compute_everything();\n";
    let write = repo.commit_file("f.rs", &format!("{block}1\n2\n3\n4\n5\n"), "write");
    let moved = repo.commit_file("f.rs", &format!("1\n2\n3\n4\n5\n{block}"), "move");
    let found = deep(&repo, "f.rs:6");
    assert_eq!(found.entries[0].commit.oid.to_string(), write);
    assert_eq!(trail(&found.entries[0]), [(moved, Reason::Moved, Confidence::Likely)]);
}

#[test]
fn formatting_in_a_renamed_file_is_followed() {
    let mut repo = TestRepo::new();
    let filler = "one();\ntwo();\nthree();\nfour();\nfive();\nsix();\n";
    let write = repo.commit_file("old.rs", &format!("{filler}f(a,b);\n"), "write");
    repo.git(&["mv", "old.rs", "new.rs"]);
    repo.commit_file("new.rs", &format!("{filler}f(a, b);\n"), "rename and format");
    let found = deep(&repo, "new.rs:7");
    assert_eq!(found.entries[0].commit.oid.to_string(), write);
    assert_eq!(support::as_unix(&found.entries[0].spans[0].original_path), "old.rs");
}

#[test]
fn every_line_is_accounted_for_exactly_once() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.rs", "a(x,y);\nb(x,y);\nc(x,y);\n", "write");
    repo.commit_file("f.rs", "a(x,y);\nB(x,z);\nc(x,y);\n", "change");
    repo.commit_file("f.rs", "a(x, y);\nB(x, z);\nc(\n  x, y);\nnew();\n", "format and add");
    let found = deep(&repo, "f.rs");
    let mut lines: Vec<u32> = found
        .entries
        .iter()
        .flat_map(|e| &e.spans)
        .flat_map(|s| s.current.start..=s.current.end)
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [1, 2, 3, 4, 5]);
}

#[test]
fn indentation_in_python_is_meaning() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.py", "if a:\n    b()\n    c()\n", "write");
    let change = repo.commit_file("f.py", "if a:\n    b()\nc()\n", "always c");
    let found = deep(&repo, "f.py:3");
    assert_eq!(found.entries[0].commit.oid.to_string(), change);
}

#[test]
fn merges_are_not_looked_past() {
    let mut repo = TestRepo::new();
    repo.commit_file("f.rs", "f(a,b);\n", "base");
    repo.git(&["switch", "--quiet", "-c", "topic"]);
    repo.commit_file("other.rs", "x\n", "topic");
    repo.git(&["switch", "--quiet", "main"]);
    repo.merge(&["topic"], "merge");
    repo.write("f.rs", "f(a, b);\n");
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "--quiet", "--amend", "--no-edit"]);
    let merge = repo.head();
    assert_eq!(deep(&repo, "f.rs").entries[0].commit.oid.to_string(), merge);
}

#[test]
fn user_configuration_does_not_get_in_the_way() {
    let mut repo = TestRepo::new();
    for (key, value) in
        [("diff.interHunkContext", "10"), ("color.diff", "always"), ("diff.noprefix", "true")]
    {
        repo.git(&["config", key, value]);
    }
    let write = repo.commit_file("f.rs", "f(a,b);\nkeep();\ng(1);\n", "write");
    repo.commit_file("f.rs", "f(a, b);\nkeep();\ng(2);\n", "format and change");
    assert_eq!(deep(&repo, "f.rs:1").entries[0].commit.oid.to_string(), write);
}
