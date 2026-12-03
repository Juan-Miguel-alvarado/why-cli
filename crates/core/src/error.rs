//! Error type for fatal failures.
//!
//! Only conditions that make it impossible to produce *any* output live here. Everything that
//! merely degrades the answer — a commit that cannot be resolved, an unreadable remote, a missing
//! token — is reported as a [`Note`](crate::Note) attached to the
//! [`Explanation`](crate::Explanation), so partial results still reach the user.

use std::path::PathBuf;

use crate::LineRange;

/// Result alias used throughout `why-core`.
pub type Result<T> = std::result::Result<T, Error>;

/// A fatal error: `why` cannot produce output at all.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The `git` executable could not be found or could not be started.
    #[error("`git` was not found on PATH — why shells out to git, so git must be installed")]
    GitNotFound,

    /// The starting directory is not inside a git working tree.
    #[error("not inside a git repository: {path}")]
    NotARepository {
        /// The directory the search started from.
        path: PathBuf,
    },

    /// `HEAD` points at a branch that has no commits yet.
    #[error("the repository has no commits yet, so there is nothing to blame")]
    UnbornHead,

    /// The requested path does not exist at the requested revision.
    #[error("path `{path}` is not tracked at {revision}")]
    PathNotTracked {
        /// The path as requested.
        path: PathBuf,
        /// The revision it was looked up in.
        revision: String,
    },

    /// The requested path is a binary blob; line-level attribution is meaningless.
    #[error("`{path}` is a binary file, so it has no lines to blame")]
    BinaryFile {
        /// The offending path.
        path: PathBuf,
    },

    /// The requested line range extends past the end of the file.
    #[error("`{path}` has only {file_lines} lines, but {requested} was requested")]
    LineOutOfRange {
        /// The file that was blamed.
        path: PathBuf,
        /// The range the caller asked for.
        requested: LineRange,
        /// How many lines the file actually has.
        file_lines: u32,
    },

    /// A line range was syntactically or semantically invalid.
    #[error("invalid line range: {0}")]
    InvalidRange(String),

    /// A string could not be parsed as an object id.
    #[error("invalid object id: {0}")]
    InvalidOid(String),

    /// A `git` invocation exited non-zero.
    #[error("`git {args}` failed ({status}): {stderr}")]
    GitCommand {
        /// The arguments passed to git, space separated.
        args: String,
        /// Human readable exit status.
        status: String,
        /// Whatever git wrote to stderr, trimmed.
        stderr: String,
    },

    /// Git produced output that did not match the documented format.
    #[error("could not parse {what} from git output: {detail}")]
    Parse {
        /// What was being parsed, e.g. `"blame porcelain"`.
        what: &'static str,
        /// Details about the offending input.
        detail: String,
    },

    /// A forge could not be asked, or did not answer.
    #[error("{0}")]
    Forge(String),

    /// An I/O error unrelated to running git.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
