//! The top level answer: everything known about why some lines exist.

use std::path::PathBuf;

use crate::blame::{self, BlameOptions, Span};
use crate::commit::Commit;
use crate::deep;
use crate::error::Result;
use crate::forge::{self, PullRequest};
use crate::history::Link;
use crate::oid::Oid;
use crate::repo::Repo;
use crate::target::Target;

/// Version of the [`Explanation`] serialisation.
///
/// Bumped only for changes that would break a consumer. Adding a field does not count, which is
/// why every field a later phase will populate already exists.
pub const SCHEMA_VERSION: u32 = 1;

/// Severity of a [`Note`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum NoteLevel {
    /// Context worth mentioning.
    Info,
    /// Something was degraded or skipped; the answer is incomplete.
    Warning,
}

/// Something that went wrong, or is worth knowing, without preventing an answer.
///
/// This is the pressure valve that keeps a single unresolvable commit from taking down the whole
/// run: anything that is not strictly fatal ends up here and the rest of the output still prints.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Note {
    /// How much the user should care.
    pub level: NoteLevel,
    /// What happened.
    pub message: String,
}

impl Note {
    /// An informational note.
    pub fn info(message: impl Into<String>) -> Self {
        Self { level: NoteLevel::Info, message: message.into() }
    }

    /// A warning that the answer is incomplete.
    pub fn warning(message: impl Into<String>) -> Self {
        Self { level: NoteLevel::Warning, message: message.into() }
    }
}

/// One commit's contribution to the requested lines, with whatever context could be gathered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Entry {
    /// The commit responsible.
    pub commit: Commit,
    /// Which of the requested lines it accounts for.
    pub spans: Vec<Span>,
    /// The pull request that introduced it, when the local history names one.
    pub pull_request: Option<PullRequest>,
    /// The trail of commits looked past to get here. Empty unless [`Options::deep`] is set.
    pub chain: Vec<Link>,
}

impl Entry {
    /// Total number of requested lines this commit accounts for.
    pub fn line_count(&self) -> u32 {
        self.spans.iter().map(|s| s.current.len()).sum()
    }
}

/// The complete answer to "why do these lines exist".
///
/// This is exactly what `why --json` prints, so its shape is a public contract.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Explanation {
    /// Serialisation version, see [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Absolute path of the repository root.
    pub repo_root: PathBuf,
    /// What was asked about, with the path normalised relative to the repository root.
    pub target: Target,
    /// The revision the answer is about.
    pub revision: Oid,
    /// One entry per contributing commit, newest first.
    pub entries: Vec<Entry>,
    /// Anything degraded along the way.
    pub notes: Vec<Note>,
}

impl Explanation {
    /// Number of distinct authors across all entries.
    pub fn author_count(&self) -> usize {
        self.entries
            .iter()
            .map(|e| e.commit.author.email.to_lowercase())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    }

    /// Whether anything was degraded.
    pub fn has_warnings(&self) -> bool {
        self.notes.iter().any(|n| n.level == NoteLevel::Warning)
    }
}

/// Everything [`explain`] needs to know.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// How to attribute lines.
    pub blame: BlameOptions,
    /// Whether to follow lines back past commits that did not change what they mean.
    pub deep: bool,
    /// Whether to ask GitHub about pull requests. This is the only thing that uses the network.
    #[cfg(feature = "github")]
    pub online: bool,
}

/// Explains why the targeted lines exist.
///
/// Answers from local git data, with no network, configuration or credentials, unless
/// [`Options::online`] asks for more.
///
/// ```no_run
/// # use why_core::{explain, Options, Repo, Target};
/// let repo = Repo::discover(".")?;
/// let target: Target = "src/main.rs:1-20".parse()?;
/// let explanation = explain(&repo, &target, &Options::default())?;
/// for entry in &explanation.entries {
///     println!("{} — {}", entry.commit.oid.short(8), entry.commit.summary);
/// }
/// # Ok::<_, why_core::Error>(())
/// ```
pub fn explain(repo: &Repo, target: &Target, options: &Options) -> Result<Explanation> {
    let history = forge::local::History::start(repo);
    let mut blamed = blame::blame(repo, target, &options.blame)?;
    let mut notes = Vec::new();

    if blamed.lines.is_empty() {
        notes.push(Note::info(format!(
            "{} has no lines at {}",
            blamed.path.display(),
            blamed.revision.short(8)
        )));
    }

    let origins = if options.deep {
        deep::follow(repo, &mut blamed, &options.blame, &mut notes)
    } else {
        blamed.groups().into_iter().map(deep::Origin::from).collect()
    };

    let mut entries = Vec::new();
    for deep::Origin { commit: oid, spans, chain } in origins {
        let Some(commit) = blamed.commits.get(&oid) else {
            // Cannot happen with well-formed blame output, but a missing commit degrades one
            // entry rather than the whole answer.
            notes.push(Note::warning(format!(
                "commit {} could not be resolved; {} line(s) are unattributed",
                oid.short(8),
                spans.iter().map(|s| s.current.len()).sum::<u32>()
            )));
            continue;
        };
        entries.push(Entry { commit: commit.clone(), spans, pull_request: None, chain });
    }

    forge::local::link(repo, history, &mut entries, &mut notes);

    #[cfg(feature = "github")]
    if options.online && !entries.is_empty() {
        match forge::github::for_repo(repo) {
            Ok(github) => forge::enrich::enrich(&*github, &mut entries, &mut notes),
            Err(error) => {
                notes.push(Note::warning(format!("pull request details are missing: {error}")));
            }
        }
    }

    // Git marks a commit it could not walk past as a boundary. For a root commit that is simply
    // the truth; in a shallow clone it means the trail does not end where it appears to, and
    // saying so is the difference between archaeology and invention.
    if !blamed.boundary_commits.is_empty() && repo.is_shallow() {
        notes.push(Note::warning(
            "this is a shallow clone, so the oldest commit shown may not be the real origin \
             (run `git fetch --unshallow` for the full history)",
        ));
    }

    Ok(Explanation {
        schema_version: SCHEMA_VERSION,
        repo_root: repo.root().to_path_buf(),
        target: Target { path: blamed.path, lines: target.lines, rev: target.rev.clone() },
        revision: blamed.revision,
        entries,
        notes,
    })
}
