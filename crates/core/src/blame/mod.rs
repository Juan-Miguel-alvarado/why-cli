//! Line-level attribution: which commit is responsible for which line.

mod porcelain;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use crate::commit::{self, Commit};
use crate::error::{Error, Result};
use crate::git::command_error;
use crate::oid::Oid;
use crate::range::LineRange;
use crate::repo::Repo;
use crate::target::Target;

pub use porcelain::BlameLine;
pub(crate) use porcelain::Version;

/// How hard to look for lines that moved rather than being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum CopyDetection {
    /// Do not look for copies. Matches plain `git blame`.
    #[default]
    Off,
    /// Look inside the files modified by the same commit (`-C`).
    SameCommit,
    /// Look at every file in the parent commit (`-CC`). Considerably slower.
    AnyCommit,
}

/// Which commits to skip when attributing lines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum IgnoreRevs {
    /// Honour the repository's `.git-blame-ignore-revs` when it exists.
    ///
    /// This is git's own standard mechanism for "this commit was cosmetic, look past it", and
    /// where a project maintains one it beats any heuristic we could invent: it is a statement of
    /// intent by the people who made the change.
    #[default]
    Auto,
    /// Attribute lines exactly as they stand, ignoring nothing.
    None,
    /// Use a specific ignore-revs file.
    File(PathBuf),
}

/// Knobs for [`blame`].
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BlameOptions {
    /// Detect lines moved within a file (`-M`).
    pub detect_moves: bool,
    /// Detect lines copied or moved between files.
    pub copies: CopyDetection,
    /// Which commits to look past.
    pub ignore_revs: IgnoreRevs,
}

/// A contiguous run of lines attributed to one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Span {
    /// The lines as they are numbered today.
    pub current: LineRange,
    /// The lines as they were numbered in the commit that introduced them.
    pub original: LineRange,
    /// The path the lines lived at back then.
    pub original_path: PathBuf,
}

/// Every line attributed to one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Group {
    /// The commit responsible.
    pub commit: Oid,
    /// Runs of lines it accounts for, in file order.
    pub spans: Vec<Span>,
}

impl Group {
    /// Total number of lines this commit accounts for.
    pub fn line_count(&self) -> u32 {
        self.spans.iter().map(|s| s.current.len()).sum()
    }
}

/// The result of blaming a file or a range of it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Blame {
    /// The blamed path, relative to the repository root.
    pub path: PathBuf,
    /// The revision that was blamed.
    pub revision: Oid,
    /// Total lines in the file, known only when the whole file was blamed.
    pub file_lines: Option<u32>,
    /// One entry per blamed line, in file order.
    pub lines: Vec<BlameLine>,
    /// Every commit referenced by [`Blame::lines`].
    pub commits: BTreeMap<Oid, Commit>,
    /// Commits git could not walk past, typically because the clone is shallow or grafted.
    ///
    /// Lines attributed to one of these may actually originate further back than we can see.
    pub boundary_commits: std::collections::BTreeSet<Oid>,
    /// The version of a file that came before another one, for the versions lines came from.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) previous: BTreeMap<Version, Version>,
}

impl Blame {
    /// Groups lines by commit, merging contiguous runs into spans.
    ///
    /// Groups come back newest first by author time, which is the order a reader wants: the most
    /// recent reason a line looks the way it does is usually the reason they are asking about.
    pub fn groups(&self) -> Vec<Group> {
        let mut by_commit: BTreeMap<Oid, Vec<Span>> = BTreeMap::new();
        for line in &self.lines {
            let spans = by_commit.entry(line.commit).or_default();
            let extends = spans.last().is_some_and(|s: &Span| {
                s.current.end.saturating_add(1) == line.line
                    && s.original.end.saturating_add(1) == line.original_line
                    && s.original_path == line.original_path
            });
            if let Some(last) = spans.last_mut().filter(|_| extends) {
                last.current.end = line.line;
                last.original.end = line.original_line;
            } else {
                spans.push(Span {
                    current: LineRange { start: line.line, end: line.line },
                    original: LineRange { start: line.original_line, end: line.original_line },
                    original_path: line.original_path.clone(),
                });
            }
        }

        let mut groups: Vec<Group> =
            by_commit.into_iter().map(|(commit, spans)| Group { commit, spans }).collect();
        groups.sort_by(|a, b| {
            let time = |g: &Group| self.commits.get(&g.commit).map(|c| c.author.timestamp);
            time(b).cmp(&time(a)).then_with(|| {
                a.spans
                    .first()
                    .map(|s| s.current.start)
                    .cmp(&b.spans.first().map(|s| s.current.start))
            })
        });
        groups
    }

    /// Number of distinct authors across all blamed lines.
    pub fn author_count(&self) -> usize {
        self.commits
            .values()
            .map(|c| c.author.email.to_lowercase())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    }
}

/// Blames a file, or a range of it, at a revision.
///
/// Runs exactly two git processes regardless of how many commits are involved: one
/// `git blame --porcelain`, and one `git log --stdin` to fill in parents and message bodies.
///
/// ```no_run
/// # use why_core::{blame, BlameOptions, Repo, Target};
/// let repo = Repo::discover(".")?;
/// let blamed = blame(&repo, &"src/main.rs:1-20".parse::<Target>()?, &BlameOptions::default())?;
/// for group in blamed.groups() {
///     println!("{} lines from {}", group.line_count(), group.commit.short(8));
/// }
/// # Ok::<_, why_core::Error>(())
/// ```
pub fn blame(repo: &Repo, target: &Target, options: &BlameOptions) -> Result<Blame> {
    let path = repo.relative_path(&target.path)?;
    let revision = match &target.rev {
        Some(rev) => repo.resolve(rev)?,
        // Going through `head_oid()` rather than `resolve("HEAD")` so that a repository with no
        // commits reports that, instead of "HEAD does not name a commit".
        None => repo.head_oid()?,
    };
    blame_at(repo, target, path, revision, options)
}

/// Blames a path, relative to the repository root, at a revision that is already resolved.
pub(crate) fn blame_at(
    repo: &Repo,
    target: &Target,
    path: PathBuf,
    revision: Oid,
    options: &BlameOptions,
) -> Result<Blame> {
    let mut args: Vec<OsString> = vec!["blame".into()];
    let line_level = options.detect_moves || options.copies != CopyDetection::Off;
    // Porcelain only announces a filename the first time a commit appears, which is ambiguous once
    // one commit can touch several paths. Line porcelain repeats every field, so it is used
    // exactly when move or copy detection makes that ambiguity possible.
    args.push(if line_level { "--line-porcelain".into() } else { "--porcelain".into() });

    if options.detect_moves {
        args.push("-M".into());
    }
    match options.copies {
        CopyDetection::Off => {}
        CopyDetection::SameCommit => args.push("-C".into()),
        CopyDetection::AnyCommit => {
            args.push("-C".into());
            args.push("-C".into());
        }
    }

    let ignore_file = match &options.ignore_revs {
        IgnoreRevs::None => None,
        IgnoreRevs::File(path) => Some(path.clone()),
        IgnoreRevs::Auto => repo.default_ignore_revs(),
    };
    if let Some(file) = &ignore_file {
        args.push("--ignore-revs-file".into());
        args.push(file.clone().into_os_string());
    }

    if let Some(range) = target.lines {
        args.push("-L".into());
        args.push(format!("{},{}", range.start, range.end).into());
    }

    args.push(revision.to_string().into());
    args.push("--".into());
    args.push(path.clone().into_os_string());

    let out = repo.git().try_run(&args)?;
    if !out.success {
        return Err(interpret_failure(&args, &out, target, &path, &revision));
    }
    // Git happily "blames" a binary blob as a single garbled line. Its own definition of binary is
    // a NUL byte near the start of the content, and a NUL can never appear in porcelain output for
    // a text file, so this both detects the case and costs nothing.
    if out.stdout.contains(&0) {
        return Err(Error::BinaryFile { path });
    }

    let parsed = porcelain::parse(&out.text(), &path)?;
    let oids: Vec<Oid> = parsed.commits.keys().copied().collect();
    let details = commit::load_details(repo, &oids)?;
    let boundary_commits =
        parsed.commits.iter().filter(|(_, c)| c.boundary).map(|(oid, _)| *oid).collect();

    let commits = parsed
        .commits
        .into_iter()
        .map(|(oid, p)| {
            let (summary, body) = match details.get(&oid) {
                // Prefer the full message: porcelain's `summary` is truncated for long lines.
                Some(raw) => commit::split_message(&raw.message),
                None => (p.summary.clone(), String::new()),
            };
            let commit = Commit {
                oid,
                author: p.author,
                committer: p.committer,
                summary: if summary.is_empty() { p.summary } else { summary },
                body,
                parents: details.get(&oid).map(|r| r.parents.clone()).unwrap_or_default(),
            };
            (oid, commit)
        })
        .collect();

    let file_lines =
        target.lines.is_none().then(|| parsed.lines.iter().map(|l| l.line).max().unwrap_or(0));

    Ok(Blame {
        path,
        revision,
        file_lines,
        lines: parsed.lines,
        commits,
        boundary_commits,
        previous: parsed.previous,
    })
}

/// Turns git's diagnostics into the specific error the caller can act on.
fn interpret_failure(
    args: &[OsString],
    out: &crate::git::Output,
    target: &Target,
    path: &std::path::Path,
    revision: &Oid,
) -> Error {
    let stderr = out.stderr.as_str();

    // "fatal: file f.txt has only 4 lines"
    if let Some(rest) = stderr.split("has only ").nth(1)
        && let Some(count) = rest.split_whitespace().next()
        && let Ok(file_lines) = count.parse::<u32>()
        && let Some(requested) = target.lines
    {
        return Error::LineOutOfRange { path: path.to_path_buf(), requested, file_lines };
    }

    // "fatal: no such path 'x' in HEAD"
    if stderr.contains("no such path") {
        return Error::PathNotTracked {
            path: path.to_path_buf(),
            revision: target.rev.clone().unwrap_or_else(|| revision.short(8)),
        };
    }

    if stderr.contains("cannot blame binary") || stderr.contains("binary file") {
        return Error::BinaryFile { path: path.to_path_buf() };
    }

    command_error(args, out)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::{Blame, BlameLine};
    use crate::commit::{Commit, Signature};
    use crate::oid::Oid;

    fn oid(hex_prefix: char) -> Oid {
        std::iter::repeat_n(hex_prefix, 40).collect::<String>().parse().unwrap()
    }

    fn commit(id: Oid, timestamp: i64, email: &str) -> Commit {
        Commit {
            oid: id,
            author: Signature {
                name: "A".to_owned(),
                email: email.to_owned(),
                timestamp,
                utc_offset_secs: 0,
            },
            committer: Signature::default(),
            summary: "s".to_owned(),
            body: String::new(),
            parents: vec![],
        }
    }

    fn line(n: u32, id: Oid, original: u32) -> BlameLine {
        BlameLine {
            line: n,
            commit: id,
            original_line: original,
            original_path: PathBuf::from("f.rs"),
        }
    }

    fn blame_of(lines: Vec<BlameLine>, commits: Vec<Commit>) -> Blame {
        Blame {
            path: PathBuf::from("f.rs"),
            revision: oid('0'),
            file_lines: Some(u32::try_from(lines.len()).unwrap()),
            lines,
            commits: commits.into_iter().map(|c| (c.oid, c)).collect::<BTreeMap<_, _>>(),
            boundary_commits: std::collections::BTreeSet::new(),
            previous: BTreeMap::new(),
        }
    }

    #[test]
    fn merges_contiguous_lines_into_one_span() {
        let a = oid('a');
        let blame = blame_of(
            vec![line(1, a, 1), line(2, a, 2), line(3, a, 3)],
            vec![commit(a, 100, "a@x")],
        );
        let groups = blame.groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].spans.len(), 1);
        assert_eq!(groups[0].spans[0].current.to_string(), "1-3");
        assert_eq!(groups[0].line_count(), 3);
    }

    #[test]
    fn splits_spans_when_the_run_is_interrupted() {
        let (a, b) = (oid('a'), oid('b'));
        let blame = blame_of(
            vec![line(1, a, 1), line(2, b, 1), line(3, a, 2)],
            vec![commit(a, 100, "a@x"), commit(b, 200, "b@x")],
        );
        let groups = blame.groups();
        // Newest first: b (200) before a (100).
        assert_eq!(groups[0].commit, b);
        let a_group = groups.iter().find(|g| g.commit == a).unwrap();
        assert_eq!(a_group.spans.len(), 2);
        assert_eq!(a_group.line_count(), 2);
    }

    #[test]
    fn does_not_merge_across_a_jump_in_original_line_numbers() {
        let a = oid('a');
        let blame = blame_of(vec![line(1, a, 10), line(2, a, 40)], vec![commit(a, 100, "a@x")]);
        assert_eq!(blame.groups()[0].spans.len(), 2);
    }

    #[test]
    fn counts_authors_case_insensitively() {
        let (a, b) = (oid('a'), oid('b'));
        let blame = blame_of(
            vec![line(1, a, 1), line(2, b, 1)],
            vec![commit(a, 100, "Ana@x.com"), commit(b, 200, "ana@X.com")],
        );
        assert_eq!(blame.author_count(), 1);
    }
}
