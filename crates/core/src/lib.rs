//! The engine behind [`why`](https://github.com/OWNER/why): line-level git archaeology.
//!
//! `why-core` answers "why does this line exist" by combining `git blame` with the commit, pull
//! request and issue trail behind it. It knows nothing about terminals, colours or command line
//! parsing, so it can be embedded in an editor plugin as readily as in a CLI.
//!
//! # Getting started
//!
//! ```no_run
//! use why_core::{explain, Options, Repo, Target};
//!
//! let repo = Repo::discover(".")?;
//! let target: Target = "src/auth.rs:42-58".parse()?;
//! let explanation = explain(&repo, &target, &Options::default())?;
//!
//! for entry in &explanation.entries {
//!     println!(
//!         "{}  {}  ({} lines)",
//!         entry.commit.oid.short(8),
//!         entry.commit.summary,
//!         entry.line_count(),
//!     );
//! }
//! # Ok::<_, why_core::Error>(())
//! ```
//!
//! # Design
//!
//! * **Local first.** Everything in phase 1 comes from two `git` invocations. Network enrichment
//!   is strictly additive and never required.
//! * **Degrade, don't abort.** [`Error`] is reserved for failures that make *any* answer
//!   impossible. Everything else becomes a [`Note`] on the [`Explanation`], so partial results
//!   still reach the user.
//! * **Stable output.** [`Explanation`] is what `why --json` prints. Fields that later phases
//!   populate ([`Entry::pull_request`], [`Entry::chain`]) already exist and are simply empty.
//! * **Honest about inference.** Anything derived rather than read carries its
//!   [`Confidence`] or [`Provenance`].
//!
//! `why-core` shells out to the `git` executable instead of linking libgit2, because libgit2's
//! blame implements neither move nor copy detection — the exact feature refactor tracking is
//! built on. See the README for the full argument.

#![doc(html_root_url = "https://docs.rs/why-core")]

mod blame;
mod commit;
mod error;
mod explain;
pub mod forge;
mod git;
pub mod history;
mod oid;
mod range;
mod repo;
mod target;

pub use blame::{Blame, BlameLine, BlameOptions, CopyDetection, Group, IgnoreRevs, Span, blame};
pub use commit::{Commit, Signature};
pub use error::{Error, Result};
pub use explain::{Entry, Explanation, Note, NoteLevel, Options, SCHEMA_VERSION, explain};
pub use forge::{Forge, Issue, Provenance, PullRequest, ReviewComment};
pub use history::{Confidence, Link, Reason};
pub use oid::Oid;
pub use range::LineRange;
pub use repo::{Head, Repo};
pub use target::Target;
