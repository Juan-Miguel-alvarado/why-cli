//! Following a line's history back through refactors.
//!
//! Phase 1 defines the vocabulary; the walk itself lands in phase 3. The types exist now so that
//! `Entry::chain` is part of the `--json` schema from the first release rather than a breaking
//! addition later.

use crate::oid::Oid;
use crate::range::LineRange;

/// How much to trust a link in a history chain.
///
/// Every inference `why` makes is labelled. Archaeology that invents history is worse than no
/// archaeology, so a guess is never rendered as a fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Confidence {
    /// Git itself told us, or the project marked the commit as cosmetic.
    Certain,
    /// The content is equivalent under a well-defined normalisation.
    Likely,
    /// A heuristic suggested it; treat with suspicion.
    Uncertain,
}

/// Why a link was followed past a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Reason {
    /// The lines are byte-identical either side of the commit; they only moved.
    Moved,
    /// The lines differ only in whitespace.
    Whitespace,
    /// The lines are the same tokens laid out differently.
    Formatting,
    /// The lines are the same but for a consistently substituted identifier.
    Renamed,
    /// The project listed the commit in `.git-blame-ignore-revs`.
    MarkedIgnorable,
}

/// One step backwards through the history of a range of lines.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Link {
    /// The commit that was looked past.
    pub commit: Oid,
    /// Why it was considered cosmetic.
    pub reason: Reason,
    /// How much to trust that judgement.
    pub confidence: Confidence,
    /// Where the lines lived before this commit.
    pub previous_range: LineRange,
    /// The path they lived at before this commit.
    pub previous_path: std::path::PathBuf,
}
