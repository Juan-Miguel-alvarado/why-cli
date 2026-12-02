//! Programmatic git fixtures.
//!
//! Every test builds the repository it needs from scratch in a temporary directory. Nothing is
//! committed to the tree, so the fixtures cannot drift from what they claim to test, and each test
//! is free to be as strange as it needs to be — binary blobs, detached heads, submodules.
//!
//! Timestamps are deterministic: the clock starts at a fixed instant and advances one day per
//! commit, so assertions about ordering are stable everywhere.

#![allow(dead_code)] // Each integration test binary uses only part of this.

use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use why_core::Repo;

/// 2024-01-01T00:00:00Z, the epoch for fixture commits.
const EPOCH: i64 = 1_704_067_200;
const DAY: i64 = 86_400;

pub struct TestRepo {
    dir: TempDir,
    clock: i64,
    author: (String, String),
}

impl TestRepo {
    /// Creates an initialised repository with one branch, `main`, and no commits.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = Self {
            dir,
            clock: EPOCH,
            author: ("Ana Ruiz".to_owned(), "ana@example.com".to_owned()),
        };
        repo.git(&["init", "-b", "main", "--quiet"]);
        // Keep the fixture independent of whatever the developer has configured globally.
        repo.git(&["config", "core.autocrlf", "false"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo.git(&["config", "gc.auto", "0"]);
        repo
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Opens the fixture through the public API.
    pub fn open(&self) -> Repo {
        Repo::discover(self.path()).expect("fixture should be a repository")
    }

    /// Switches the identity used for subsequent commits.
    pub fn set_author(&mut self, name: &str, email: &str) {
        self.author = (name.to_owned(), email.to_owned());
    }

    pub fn write(&self, path: impl AsRef<Path>, contents: impl AsRef<[u8]>) {
        let full = self.path().join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(full, contents).expect("write file");
    }

    /// Stages everything and commits, returning the new commit's full sha.
    pub fn commit(&mut self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.run_dated(&["commit", "--quiet", "--allow-empty", "-m", message]);
        self.head()
    }

    /// Merges branches into the current one, always creating a merge commit.
    pub fn merge(&mut self, branches: &[&str], message: &str) {
        let mut args = vec!["merge", "--quiet", "--no-ff", "-m", message];
        args.extend(branches);
        self.run_dated(&args);
    }

    /// Runs a git command that commits, one day later and as the current author.
    fn run_dated(&mut self, args: &[&str]) {
        self.clock += DAY;
        let date = format!("{} +0000", self.clock);
        let (name, email) = self.author.clone();
        self.run(
            args,
            &[
                ("GIT_AUTHOR_NAME", name.as_str()),
                ("GIT_AUTHOR_EMAIL", email.as_str()),
                ("GIT_AUTHOR_DATE", date.as_str()),
                ("GIT_COMMITTER_NAME", name.as_str()),
                ("GIT_COMMITTER_EMAIL", email.as_str()),
                ("GIT_COMMITTER_DATE", date.as_str()),
            ],
        );
    }

    /// Writes a file and commits it in one step.
    pub fn commit_file(&mut self, path: &str, contents: &str, message: &str) -> String {
        self.write(path, contents);
        self.commit(message)
    }

    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    /// Runs git in the fixture and returns trimmed stdout, panicking on failure.
    pub fn git(&self, args: &[&str]) -> String {
        self.run(args, &[])
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> String {
        let mut cmd = Command::new("git");
        cmd.current_dir(self.path()).args(args).env("LC_ALL", "C");
        for (key, value) in env {
            cmd.env(key, value);
        }
        let out = cmd.output().expect("git should be installed to run these tests");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }
}

/// A directory that is not a git repository.
pub fn empty_dir() -> TempDir {
    tempfile::tempdir().expect("temp dir")
}

/// Convenience for asserting on paths regardless of separator.
pub fn as_unix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Builds a nested repository and adds it as a submodule of `parent`.
pub fn add_submodule(parent: &TestRepo, name: &str) -> (TempDir, PathBuf) {
    let mut inner = TestRepo::new();
    inner.commit_file("inner.txt", "from the submodule\n", "submodule commit");
    let url = inner.path().to_string_lossy().into_owned();
    // Git refuses file-protocol submodules by default; these are local fixtures, not clones of
    // anything a third party controls.
    parent.git(&["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", &url, name]);
    let path = parent.path().join(name);
    (inner.dir, path)
}
