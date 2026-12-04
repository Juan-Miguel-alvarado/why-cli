//! Keeping answers on disk, so the same question is not asked over the network every time.
//!
//! One file per answer, written elsewhere first and then renamed into place. A file that is
//! missing, old or damaged simply counts as no answer, and failing to write one is no reason to
//! withhold the answer from the user.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{Answer, Forge, GitHub, PullRequest};
use crate::oid::Oid;

/// How long an answer is good for. Merged pull requests rarely change, but comments can be added.
const LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// A forge whose answers are kept in a directory.
pub(super) struct Cached<F> {
    forge: F,
    directory: PathBuf,
}

impl Cached<GitHub> {
    /// Keeps answers where the platform wants them, if there is such a place.
    pub(super) fn wrap(github: GitHub) -> Box<dyn Forge> {
        let Some(root) = root() else {
            return Box::new(github);
        };
        // A change of format gets a new version, and leaves the old files behind.
        let directory = root.join("v1/github.com").join(&github.owner).join(&github.name);
        Box::new(Self { forge: github, directory })
    }
}

impl<F: Forge> Forge for Cached<F> {
    fn pull_requests(&self, numbers: &[u64]) -> Answer<u64, PullRequest> {
        self.through(
            numbers,
            |number| format!("pull-{number}.json"),
            |missing| self.forge.pull_requests(missing),
            // An open one can still change in every way.
            |pr| pr.merged == Some(true),
        )
    }

    fn numbers_for_commits(&self, commits: &[Oid]) -> Answer<Oid, u64> {
        self.through(
            commits,
            |oid| format!("commit-{oid}.json"),
            |missing| self.forge.numbers_for_commits(missing),
            |_| true,
        )
    }
}

impl<F> Cached<F> {
    /// Answers what it can from disk, and asks for and keeps the rest.
    fn through<K: Ord + Copy, V: Serialize + DeserializeOwned>(
        &self,
        keys: &[K],
        file: impl Fn(&K) -> String,
        ask: impl FnOnce(&[K]) -> Answer<K, V>,
        lasting: impl Fn(&V) -> bool,
    ) -> Answer<K, V> {
        let path = |key: &K| self.directory.join(file(key));
        let mut found: BTreeMap<K, V> =
            keys.iter().filter_map(|key| Some((*key, read(&path(key))?))).collect();
        let missing: Vec<K> = keys.iter().filter(|key| !found.contains_key(key)).copied().collect();
        let mut error = None;
        if !missing.is_empty() {
            let answer = ask(&missing);
            error = answer.error;
            for (key, value) in answer.found {
                if lasting(&value) {
                    let _ = write(&path(&key), &value);
                }
                found.insert(key, value);
            }
        }
        Answer { found, error }
    }
}

fn read<V: DeserializeOwned>(path: &Path) -> Option<V> {
    let age = fs::metadata(path).ok()?.modified().ok()?.elapsed().ok()?;
    if age > LIFETIME {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write<V: Serialize>(path: &Path, value: &V) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        create_private(directory)?;
    }
    // The process id keeps two runs at once from writing the same file.
    let unfinished = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = fs::write(&unfinished, serde_json::to_vec(value)?)
        .and_then(|()| fs::rename(&unfinished, path));
    if result.is_err() {
        let _ = fs::remove_file(&unfinished);
    }
    result
}

/// Creates a directory only its owner can look into: the repository may be a private one.
fn create_private(directory: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)
}

/// Where this platform keeps files that can be thrown away.
fn root() -> Option<PathBuf> {
    let variable = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(chosen) = variable("WHY_CACHE_DIR") {
        return Some(chosen);
    }
    let base = if cfg!(windows) {
        variable("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Caches"))
    } else {
        variable("XDG_CACHE_HOME").or_else(|| variable("HOME").map(|home| home.join(".cache")))
    };
    base.map(|base| base.join("why"))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::{Answer, Cached, Forge, PullRequest};
    use crate::forge::Provenance;
    use crate::oid::Oid;

    /// Knows every even pull request, merged up to 10, and remembers what it was asked.
    #[derive(Default)]
    struct Fake(RefCell<Vec<u64>>);

    impl Forge for Fake {
        fn pull_requests(&self, numbers: &[u64]) -> Answer<u64, PullRequest> {
            self.0.borrow_mut().extend(numbers);
            let even = numbers.iter().filter(|n| **n % 2 == 0);
            let found = even
                .map(|n| {
                    let mut pr = PullRequest::unresolved(*n, Provenance::Api);
                    pr.merged = Some(*n <= 10);
                    (*n, pr)
                })
                .collect();
            Answer { found, error: None }
        }

        fn numbers_for_commits(&self, _: &[Oid]) -> Answer<Oid, u64> {
            Answer { found: BTreeMap::new(), error: None }
        }
    }

    fn cached(directory: &std::path::Path) -> Cached<Fake> {
        Cached { forge: Fake::default(), directory: directory.join("new/place") }
    }

    #[test]
    fn only_what_is_missing_is_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let cached = cached(dir.path());
        assert_eq!(cached.pull_requests(&[2, 3]).found.len(), 1);
        assert_eq!(cached.pull_requests(&[2, 3, 4]).found.len(), 2);
        assert_eq!(*cached.forge.0.borrow(), [2, 3, 3, 4], "3 may become one later");
    }

    #[test]
    fn unmerged_pull_requests_are_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let cached = cached(dir.path());
        for _ in 0..2 {
            assert_eq!(cached.pull_requests(&[12]).found.len(), 1);
        }
        assert_eq!(*cached.forge.0.borrow(), [12, 12]);
    }

    #[test]
    fn a_damaged_file_counts_as_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let cached = cached(dir.path());
        cached.pull_requests(&[2]);
        let file = cached.directory.join("pull-2.json");
        assert!(file.exists());
        std::fs::write(&file, "{ broken").unwrap();
        assert_eq!(cached.pull_requests(&[2]).found.len(), 1);
        assert_eq!(*cached.forge.0.borrow(), [2, 2]);
    }

    #[test]
    fn a_place_that_cannot_be_written_is_no_problem() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("new"), "a file, not a directory").unwrap();
        assert_eq!(cached(dir.path()).pull_requests(&[2]).found.len(), 1);
    }
}
