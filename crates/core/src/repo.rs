//! Opening a repository and asking it cheap questions.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::git::{Git, command_error};
use crate::oid::Oid;

/// Where `HEAD` points.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Head {
    /// The commit `HEAD` resolves to.
    pub oid: Oid,
    /// The branch name, or `None` when `HEAD` is detached.
    pub branch: Option<String>,
}

impl Head {
    /// Whether `HEAD` is detached.
    pub fn is_detached(&self) -> bool {
        self.branch.is_none()
    }
}

/// A git working tree.
///
/// ```no_run
/// # use why_core::Repo;
/// let repo = Repo::discover(".")?;
/// println!("{}", repo.root().display());
/// # Ok::<_, why_core::Error>(())
/// ```
#[derive(Debug, Clone)]
pub struct Repo {
    root: PathBuf,
    git_dir: PathBuf,
    git: Git,
}

impl Repo {
    /// Finds the repository containing `from`, walking up the directory tree the way git does.
    pub fn discover(from: impl AsRef<Path>) -> Result<Self> {
        let from = from.as_ref();
        let start = if from.is_file() { from.parent().unwrap_or(from) } else { from };
        if !start.exists() {
            return Err(Error::NotARepository { path: from.to_path_buf() });
        }

        let git = Git::new(start);
        // Both facts in one invocation: discovery must not cost more processes than it has to.
        let out = git.try_run(&["rev-parse", "--show-toplevel", "--git-common-dir"])?;
        if !out.success {
            return Err(Error::NotARepository { path: from.to_path_buf() });
        }

        let text = out.text();
        let mut lines = text.lines();
        let root = PathBuf::from(lines.next().unwrap_or_default().trim());
        if root.as_os_str().is_empty() {
            return Err(Error::NotARepository { path: from.to_path_buf() });
        }
        let git_dir = match lines.next().map(str::trim).filter(|d| !d.is_empty()) {
            // Git answers relative to where it was run, which need not be the root.
            Some(dir) => std::path::absolute(start)?.join(dir),
            None => root.join(".git"),
        };

        Ok(Self { git: Git::new(&root), root, git_dir })
    }

    /// Opens a known working tree root without searching upwards.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        Self::discover(root.into())
    }

    /// The absolute path of the working tree root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where `HEAD` points, tolerating a detached `HEAD`.
    pub fn head(&self) -> Result<Head> {
        let oid = self.head_oid()?;

        // Exits non-zero (rather than failing) when HEAD is detached.
        let branch = self.git.try_run(&["symbolic-ref", "--quiet", "--short", "HEAD"])?;
        let branch =
            branch.success.then(|| branch.text().trim().to_owned()).filter(|b| !b.is_empty());

        Ok(Head { oid, branch })
    }

    /// The commit `HEAD` resolves to, for when the branch does not matter.
    pub(crate) fn head_oid(&self) -> Result<Oid> {
        let out = self.git.try_run(&["rev-parse", "--verify", "HEAD"])?;
        if !out.success {
            return Err(Error::UnbornHead);
        }
        out.text().trim().parse()
    }

    /// Resolves any revision expression to the commit it names.
    pub fn resolve(&self, rev: &str) -> Result<Oid> {
        let spec = format!("{rev}^{{commit}}");
        let out = self.git.try_run(&["rev-parse", "--verify", "--quiet", &spec])?;
        if !out.success || out.text().trim().is_empty() {
            return Err(Error::Parse {
                what: "revision",
                detail: format!("`{rev}` does not name a commit in this repository"),
            });
        }
        out.text().trim().parse()
    }

    /// The contents of a file, whose path is relative to the repository root, in a commit.
    pub fn file_at(&self, commit: &Oid, path: &Path) -> Result<String> {
        self.git.run_text(&["cat-file", "blob", &blob_name(commit, path)])
    }

    /// The URL of a remote, or `None` when the remote is not configured.
    ///
    /// A repository with no remotes is perfectly normal, so this is not an error.
    pub fn remote_url(&self, name: &str) -> Result<Option<String>> {
        let out = self.git.try_run(&["remote", "get-url", name])?;
        if !out.success {
            return Ok(None);
        }
        let url = out.text().trim().to_owned();
        Ok((!url.is_empty()).then_some(url))
    }

    /// The commit at the tip of the default branch, or `None` when there is no telling which
    /// branch that is.
    pub(crate) fn default_branch_tip(&self) -> Result<Option<Oid>> {
        const CANDIDATES: [&str; 3] =
            ["refs/remotes/origin/HEAD", "refs/heads/main", "refs/heads/master"];

        let mut args = vec!["for-each-ref", "--format=%(refname) %(objectname)"];
        args.extend(CANDIDATES);
        let out = self.git.try_run(&args)?;
        if !out.success {
            return Err(command_error(&args, &out));
        }

        let text = out.text();
        // Patterns also match whole directories of refs, so `refs/heads/main/x` can show up here.
        let tips: Vec<_> = text.lines().filter_map(|line| line.split_once(' ')).collect();
        CANDIDATES
            .iter()
            .find_map(|name| tips.iter().find(|(refname, _)| refname == name))
            .map(|(_, oid)| oid.parse())
            .transpose()
    }

    /// Whether this is a shallow clone, in which case history stops before it really ends.
    ///
    /// Read from the filesystem rather than by asking git, so it costs nothing.
    pub fn is_shallow(&self) -> bool {
        self.git_dir.join("shallow").exists()
    }

    /// Rewrites a user-supplied path as a path relative to the repository root.
    ///
    /// Relative paths are resolved against the process's current directory, matching what the user
    /// typed in their shell. Paths that do not exist — a file deleted or renamed since the
    /// revision being blamed — are resolved lexically and passed through, so git gets the chance
    /// to give its own, better, diagnosis.
    pub fn relative_path(&self, path: &Path) -> Result<PathBuf> {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };
        let absolute = std::fs::canonicalize(&absolute).unwrap_or(absolute);
        let root = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());

        // A file that is gone cannot be made canonical, so it may still start with the plain root.
        let relative = absolute.strip_prefix(&root).or_else(|_| absolute.strip_prefix(&self.root));
        Ok(relative.map_or_else(|_| path.to_path_buf(), Path::to_path_buf))
    }

    /// Path of the repository's `.git-blame-ignore-revs`, if the file exists.
    ///
    /// Only consulted when the user has not configured `blame.ignoreRevsFile` themselves, which
    /// git already honours on our behalf.
    pub(crate) fn default_ignore_revs(&self) -> Option<PathBuf> {
        let path = self.root.join(".git-blame-ignore-revs");
        if !path.is_file() {
            return None;
        }
        let configured =
            self.git.try_run(&["config", "--get", "blame.ignoreRevsFile"]).is_ok_and(|o| o.success);
        (!configured).then_some(path)
    }

    pub(crate) fn git(&self) -> &Git {
        &self.git
    }
}

/// What git calls a file in a commit.
pub(crate) fn blob_name(commit: &Oid, path: &Path) -> String {
    // Git separates directories the same way everywhere.
    let path = path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    format!("{commit}:{path}")
}
