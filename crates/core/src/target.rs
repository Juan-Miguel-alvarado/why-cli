//! What the user pointed at: a path, optionally narrowed to a line range and/or a revision.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::error::{Error, Result};
use crate::range::LineRange;

/// A file, optionally narrowed to some lines and/or pinned to a revision.
///
/// The accepted syntax is `[<rev>:]<path>[:<lines>]`:
///
/// ```
/// # use why_core::Target;
/// let t: Target = "src/auth.rs:42-58".parse().unwrap();
/// assert_eq!(t.lines.unwrap().start, 42);
///
/// let t: Target = "HEAD~3:src/auth.rs:42".parse().unwrap();
/// assert_eq!(t.rev.as_deref(), Some("HEAD~3"));
/// ```
///
/// Windows paths keep working because a one-character prefix before `:` is treated as a drive
/// letter rather than a revision, and because the trailing `:<lines>` suffix is only recognised
/// when it is entirely digits (optionally two of them joined by `-`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Target {
    /// Path to the file, as the user wrote it.
    pub path: PathBuf,
    /// Lines of interest. `None` means the whole file.
    pub lines: Option<LineRange>,
    /// Revision to blame from. `None` means the working tree / `HEAD`.
    pub rev: Option<String>,
}

impl Target {
    /// A target covering a whole file.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), lines: None, rev: None }
    }

    /// Narrows the target to a line range.
    #[must_use]
    pub fn with_lines(mut self, lines: LineRange) -> Self {
        self.lines = Some(lines);
        self
    }

    /// Pins the target to a revision.
    #[must_use]
    pub fn at_rev(mut self, rev: impl Into<String>) -> Self {
        self.rev = Some(rev.into());
        self
    }

    /// Parses a target, consulting the filesystem to break ties.
    ///
    /// If `spec` names an existing file verbatim it is taken as a plain path, so a file literally
    /// called `notes:42` still works. Otherwise this behaves exactly like the [`FromStr`] impl.
    /// Prefer this in command line front ends; prefer [`FromStr`] when no filesystem is around.
    pub fn parse(spec: &str) -> Result<Self> {
        if !spec.is_empty() && Path::new(spec).exists() {
            return Ok(Self::file(spec));
        }
        // A prefix that names a real file is a path, not a revision. Without this,
        // `why src/auth.rs:notes` would report that `src/auth.rs` is not a commit.
        parse_with(spec, |head| head.chars().count() > 1 && !Path::new(head).exists())
    }
}

impl FromStr for Target {
    type Err = Error;

    /// Purely syntactic parse; does not touch the filesystem. See [`Target::parse`] for the
    /// filesystem-aware version used by command line front ends.
    fn from_str(spec: &str) -> Result<Self> {
        parse_with(spec, |head| head.chars().count() > 1)
    }
}

/// Shared parser. `is_rev` decides whether the text before the first `:` is a revision; the two
/// entry points differ only in whether they are allowed to consult the filesystem to find out.
fn parse_with(spec: &str, is_rev: impl Fn(&str) -> bool) -> Result<Target> {
    if spec.is_empty() {
        return Err(Error::InvalidRange("empty target".to_owned()));
    }

    let (rest, lines) = match spec.rsplit_once(':') {
        Some((head, tail)) if looks_like_line_spec(tail) => {
            if head.is_empty() {
                return Err(Error::InvalidRange(format!("{spec}: no path")));
            }
            (head, Some(tail.parse::<LineRange>()?))
        }
        _ => (spec, None),
    };

    // A single leading character before `:` is a Windows drive letter, not a revision.
    let (rev, path) = match rest.split_once(':') {
        Some((head, tail)) if !tail.is_empty() && is_rev(head) => (Some(head.to_owned()), tail),
        _ => (None, rest),
    };

    if path.is_empty() {
        return Err(Error::InvalidRange(format!("{spec}: no path")));
    }

    Ok(Target { path: PathBuf::from(path), lines, rev })
}

/// `42`, `42-58` or git's `42,58` — digits only, so a path ending in `:something` stays a path.
fn looks_like_line_spec(s: &str) -> bool {
    let (start, end) = s.split_once(['-', ',']).unwrap_or((s, "1"));
    !start.is_empty()
        && !end.is_empty()
        && start.bytes().all(|b| b.is_ascii_digit())
        && end.bytes().all(|b| b.is_ascii_digit())
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(rev) = &self.rev {
            write!(f, "{rev}:")?;
        }
        write!(f, "{}", self.path.display())?;
        if let Some(lines) = self.lines {
            write!(f, ":{lines}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::Target;
    use crate::range::LineRange;

    fn t(s: &str) -> Target {
        s.parse().unwrap()
    }

    #[test]
    fn plain_path() {
        let target = t("src/auth.rs");
        assert_eq!(target.path.to_str().unwrap(), "src/auth.rs");
        assert!(target.lines.is_none() && target.rev.is_none());
    }

    #[test]
    fn single_line_and_range() {
        assert_eq!(t("src/auth.rs:42").lines, Some(LineRange::single(42)));
        assert_eq!(t("src/auth.rs:42-58").lines, Some(LineRange::new(42, 58).unwrap()));
    }

    #[test]
    fn revision_prefix() {
        let target = t("HEAD~3:src/auth.rs:42");
        assert_eq!(target.rev.as_deref(), Some("HEAD~3"));
        assert_eq!(target.path.to_str().unwrap(), "src/auth.rs");
        assert_eq!(target.lines, Some(LineRange::single(42)));
    }

    #[test]
    fn windows_drive_letter_is_not_a_revision() {
        let target = t(r"C:\src\auth.rs:42");
        assert!(target.rev.is_none());
        assert_eq!(target.path.to_str().unwrap(), r"C:\src\auth.rs");
        assert_eq!(target.lines, Some(LineRange::single(42)));
    }

    #[test]
    fn colon_suffix_that_is_not_a_line_spec_is_never_read_as_lines() {
        // Syntactically `notes:draft` is a revision plus a path, which is what git would do too.
        // `Target::parse` resolves the ambiguity in favour of a real file when one exists.
        let target = t("notes:draft");
        assert_eq!(target.lines, None);
        assert_eq!(target.rev.as_deref(), Some("notes"));
        assert_eq!(target.path.to_str().unwrap(), "draft");
    }

    #[test]
    fn parse_prefers_an_existing_file_over_the_revision_reading() {
        let dir = tempfile::tempdir().unwrap();
        let weird = dir.path().join("notes:42");
        std::fs::write(&weird, "x").unwrap();
        let target = Target::parse(weird.to_str().unwrap()).unwrap();
        assert_eq!(target.path, weird);
        assert_eq!(target.lines, None);
    }

    #[test]
    fn parse_does_not_mistake_a_real_file_for_a_revision() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("auth.rs");
        std::fs::write(&file, "x").unwrap();
        let spec = format!("{}:draft", file.display());
        let target = Target::parse(&spec).unwrap();
        assert_eq!(target.rev, None);
        assert_eq!(target.path, PathBuf::from(spec));
    }

    #[test]
    fn accepts_gits_comma_range_syntax() {
        assert_eq!(t("src/auth.rs:42,58").lines, Some(LineRange::new(42, 58).unwrap()));
    }

    #[test]
    fn display_round_trips() {
        for spec in ["src/auth.rs", "src/auth.rs:42", "src/auth.rs:42-58", "HEAD~3:src/a.rs:1-2"] {
            assert_eq!(t(spec).to_string(), spec);
        }
    }

    #[test]
    fn rejects_empty_and_pathless() {
        assert!("".parse::<Target>().is_err());
        assert!(":42".parse::<Target>().is_err());
    }
}
