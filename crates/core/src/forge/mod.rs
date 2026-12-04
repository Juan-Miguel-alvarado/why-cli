//! The hosting platform a repository lives on.
//!
//! Pull request numbers are found locally: `why` is deliberately useful with no network and no
//! configuration. Asking a forge for more is strictly an upgrade on top of that, and only happens
//! on request. The fields below are always present, and merely empty until something fills them.
//!
//! In a fork, a locally found number may belong to the repository it was forked from.

#[cfg(feature = "github")]
pub(crate) mod enrich;
#[cfg(feature = "github")]
pub(crate) mod github;
pub(crate) mod local;

use std::collections::BTreeMap;

use crate::error::Error;
use crate::oid::Oid;

/// How a commit was linked to a pull request.
///
/// Recorded and shown to the user because the strategies differ in how much they can be trusted,
/// and a tool that presents a guess as a fact is worse than no tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Provenance {
    /// The commit summary ended in `(#123)`, as GitHub's squash merges do.
    SquashSuffix,
    /// A trailer in the commit message named the pull request.
    Trailer,
    /// The merge commit that first brought this commit into the default branch named it.
    MergeCommit,
    /// The forge's API was asked directly.
    Api,
}

impl Provenance {
    /// Whether this strategy needs the network.
    pub fn needs_network(self) -> bool {
        matches!(self, Self::Api)
    }
}

/// A pull request, as much of it as could be gathered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct PullRequest {
    /// The pull request number.
    pub number: u64,
    /// How the link to this pull request was established.
    pub provenance: Provenance,
    /// Whether it was merged; `None` when that is not known.
    pub merged: Option<bool>,
    /// The commit that brought it into its branch, when that is known.
    pub merge_commit: Option<Oid>,
    /// Title, when it could be fetched.
    pub title: Option<String>,
    /// Description body, when it could be fetched.
    pub body: Option<String>,
    /// Web URL, when the repository could be identified.
    pub url: Option<String>,
    /// Review comments left on the pull request.
    pub review_comments: Vec<ReviewComment>,
    /// Issues this pull request closes.
    pub closes: Vec<Issue>,
}

impl PullRequest {
    /// A pull request known only by number, which is all the local strategies can determine.
    pub fn unresolved(number: u64, provenance: Provenance) -> Self {
        Self {
            number,
            provenance,
            merged: None,
            merge_commit: None,
            title: None,
            body: None,
            url: None,
            review_comments: Vec::new(),
            closes: Vec::new(),
        }
    }

    /// Whether anything beyond the bare number is known.
    pub fn is_enriched(&self) -> bool {
        self.title.is_some()
    }
}

/// A comment left during code review.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ReviewComment {
    /// Login of whoever wrote it.
    pub author: String,
    /// The comment text.
    pub body: String,
    /// File the comment was anchored to.
    pub path: Option<String>,
    /// Line the comment was anchored to.
    pub line: Option<u32>,
    /// Whether the thread was marked resolved; `None` when the forge did not say.
    pub resolved: Option<bool>,
}

/// An issue.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Issue {
    /// The issue number.
    pub number: u64,
    /// Title, when it could be fetched.
    pub title: Option<String>,
    /// Body, when it could be fetched.
    pub body: Option<String>,
    /// Web URL, when the repository could be identified.
    pub url: Option<String>,
}

/// What a forge had to say. Part of a question can fail without spoiling the rest.
#[derive(Debug)]
pub struct Answer<K, V> {
    /// Everything that was found.
    pub found: BTreeMap<K, V>,
    /// Why something may be missing, if it is.
    pub error: Option<Error>,
}

/// A code hosting platform.
///
/// Both questions take everything there is to ask at once, because each trip over the network
/// costs about as much as a hundred answers do.
pub trait Forge {
    /// Fetches pull requests in full. Numbers that are not pull requests are left out.
    fn pull_requests(&self, numbers: &[u64]) -> Answer<u64, PullRequest>;

    /// Finds the numbers of the pull requests that introduced commits. Commits without one are
    /// left out.
    fn numbers_for_commits(&self, commits: &[Oid]) -> Answer<Oid, u64>;
}
