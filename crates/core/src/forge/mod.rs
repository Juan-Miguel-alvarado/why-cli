//! The hosting platform a repository lives on.
//!
//! Pull request numbers are found locally; nothing talks to a forge yet: `why` is deliberately
//! useful with no network and no configuration, and forge enrichment is strictly an upgrade on top
//! of that. Defining the types now keeps the `--json` schema stable from the first release, so the
//! fields below are always present — merely empty until there is something to put in them.
//!
//! In a fork, a locally found number may belong to the repository it was forked from.

pub(crate) mod local;

use crate::error::Result;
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

/// A code hosting platform.
///
/// The commit-to-pull-request lookup returns a bare number rather than a whole [`PullRequest`]
/// because the two halves have opposite caching properties: the mapping can often be derived
/// locally for free, while the pull request body can only come from the network but is immutable
/// once merged and so can be cached forever. Keeping them apart means a cached pull request never
/// needs a request to find it again.
pub trait Forge: Send + Sync {
    /// Finds the pull request number that introduced a commit, if there is one.
    fn pull_request_for_commit(&self, sha: &Oid) -> Result<Option<u64>>;

    /// Fetches a pull request in full.
    fn pull_request(&self, number: u64) -> Result<PullRequest>;

    /// Fetches an issue in full.
    fn issue(&self, number: u64) -> Result<Issue>;
}
