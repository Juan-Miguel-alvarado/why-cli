//! Commits and the people who wrote them.

use std::collections::BTreeMap;

use crate::error::{Error, Result};
use crate::oid::Oid;
use crate::repo::Repo;

/// An author or committer, with the timestamp git recorded for them.
///
/// The time is kept as a raw Unix timestamp plus the UTC offset the commit was made in, exactly
/// as git stores it. Formatting a date is presentation, so it lives in the front end and this
/// crate stays free of a date library.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Signature {
    /// Display name, after `.mailmap` has been applied.
    pub name: String,
    /// Email address, without the angle brackets.
    pub email: String,
    /// Seconds since the Unix epoch.
    pub timestamp: i64,
    /// Offset from UTC in seconds, e.g. `7200` for `+0200`.
    pub utc_offset_secs: i32,
}

impl Default for Signature {
    fn default() -> Self {
        Self { name: "unknown".to_owned(), email: String::new(), timestamp: 0, utc_offset_secs: 0 }
    }
}

/// A commit, with everything `why` needs to explain it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Commit {
    /// The commit's object id.
    pub oid: Oid,
    /// Who wrote the change.
    pub author: Signature,
    /// Who applied it (differs after a rebase or a cherry-pick).
    pub committer: Signature,
    /// First line of the commit message.
    pub summary: String,
    /// The rest of the commit message, trimmed. Empty when there is none.
    pub body: String,
    /// Parent commits; more than one means this is a merge.
    pub parents: Vec<Oid>,
}

impl Commit {
    /// Whether this commit has more than one parent.
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }

    /// The full commit message, summary and body joined back together.
    pub fn message(&self) -> String {
        if self.body.is_empty() {
            self.summary.clone()
        } else {
            format!("{}\n\n{}", self.summary, self.body)
        }
    }
}

// Record and field separators. Commit messages can contain anything printable, but not these
// C0 control characters, which is exactly why git's pretty formats offer them.
const RECORD: char = '\x1e';
const FIELD: char = '\x1f';

/// Fetches parents and full messages for many commits in **one** git invocation.
///
/// `git log --stdin --no-walk` takes the object ids on stdin, so this does not run into command
/// line length limits no matter how many distinct commits a blame turned up.
pub(crate) fn load_details(repo: &Repo, oids: &[Oid]) -> Result<BTreeMap<Oid, RawCommit>> {
    if oids.is_empty() {
        return Ok(BTreeMap::new());
    }

    let mut stdin = String::with_capacity(oids.len() * 41);
    for oid in oids {
        stdin.push_str(&oid.to_string());
        stdin.push('\n');
    }

    let format = format!("--format=%H{FIELD}%P{FIELD}%B{RECORD}");
    let text = repo
        .git()
        .run_text_with_stdin(&["log", "--no-walk", "--stdin", &format], stdin.into_bytes())?;

    let mut out = BTreeMap::new();
    for record in text.split(RECORD) {
        let record = record.trim_start_matches('\n');
        if record.trim().is_empty() {
            continue;
        }
        let mut fields = record.splitn(3, FIELD);
        let (Some(oid), Some(parents), Some(message)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(Error::Parse {
                what: "commit record",
                detail: format!("expected three fields in {record:?}"),
            });
        };

        let oid: Oid = oid.trim().parse()?;
        let parents = parents.split_whitespace().map(str::parse).collect::<Result<Vec<Oid>>>()?;
        out.insert(oid, RawCommit { parents, message: message.to_owned() });
    }
    Ok(out)
}

/// The parts of a commit that blame's porcelain output does not already give us.
pub(crate) struct RawCommit {
    pub(crate) parents: Vec<Oid>,
    pub(crate) message: String,
}

/// Splits a commit message into its summary line and the remaining body.
pub(crate) fn split_message(message: &str) -> (String, String) {
    let message = message.trim_end();
    match message.split_once('\n') {
        Some((summary, body)) => (summary.trim_end().to_owned(), body.trim().to_owned()),
        None => (message.to_owned(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::split_message;

    #[test]
    fn splits_summary_and_body() {
        let (summary, body) = split_message("Fix the thing\n\nBecause it was broken.\n");
        assert_eq!(summary, "Fix the thing");
        assert_eq!(body, "Because it was broken.");
    }

    #[test]
    fn handles_summary_only() {
        let (summary, body) = split_message("Fix the thing\n");
        assert_eq!(summary, "Fix the thing");
        assert!(body.is_empty());
    }

    #[test]
    fn handles_empty_message() {
        let (summary, body) = split_message("");
        assert!(summary.is_empty() && body.is_empty());
    }
}
