//! Parser for `git blame --porcelain`.
//!
//! This is a pure function over text with no I/O, which makes it the easiest part of the engine
//! to test exhaustively — and the part most worth testing, since everything downstream trusts it.
//!
//! The format, from `git blame`'s documentation and confirmed against git 2.55:
//!
//! ```text
//! <sha> <orig-line> <final-line> <lines-in-group>   ← group header (count only on the first line)
//! author Ana Ruiz                                   ← metadata block, emitted the *first* time
//! author-mail <ana@example.com>                       a commit appears and never repeated
//! author-time 1704067200
//! author-tz +0000
//! committer ...
//! summary Fix token refresh race condition
//! boundary                                          ← optional
//! previous <sha> <path>                             ← optional
//! filename src/auth.rs
//! \tthe actual source line
//! ```
//!
//! Because metadata is not repeated, the parser carries the last known filename per commit
//! forward. `--line-porcelain` repeats every field on every line; the same parser handles it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::commit::Signature;
use crate::error::{Error, Result};
use crate::oid::Oid;

/// One source line and the commit it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BlameLine {
    /// Line number in the file as it exists at the blamed revision.
    pub line: u32,
    /// The commit this line is attributed to.
    pub commit: Oid,
    /// Line number this content had in `original_path` at the time of that commit.
    pub original_line: u32,
    /// Path the line lived at when the commit was made; differs after a rename or a move.
    pub original_path: PathBuf,
}

/// Commit metadata as it appears in blame output, before parents and bodies are filled in.
#[derive(Debug, Clone, Default)]
pub(crate) struct PorcelainCommit {
    pub(crate) author: Signature,
    pub(crate) committer: Signature,
    pub(crate) summary: String,
    /// True when git could not walk past this commit (a shallow clone or a graft point), which
    /// means the real origin of the line may be older than what we can see.
    pub(crate) boundary: bool,
}

/// A commit and the path a file had in it.
pub(crate) type Version = (Oid, PathBuf);

/// Everything a single blame invocation told us.
#[derive(Debug, Default)]
pub(crate) struct Parsed {
    pub(crate) lines: Vec<BlameLine>,
    pub(crate) commits: BTreeMap<Oid, PorcelainCommit>,
    /// The version of a file that came before another one.
    pub(crate) previous: BTreeMap<Version, Version>,
}

/// Parses porcelain blame output.
///
/// `fallback_path` is used for lines whose commit never announced a filename, which cannot happen
/// in well-formed output but should not take the whole run down if it does.
pub(crate) fn parse(text: &str, fallback_path: &Path) -> Result<Parsed> {
    let mut out = Parsed::default();
    let mut filenames: BTreeMap<Oid, PathBuf> = BTreeMap::new();

    let mut lines = text.lines().peekable();
    while let Some(raw) = lines.next() {
        if raw.is_empty() {
            continue;
        }
        let Some(header) = parse_header(raw) else {
            return Err(Error::Parse {
                what: "blame porcelain",
                detail: format!("expected a group header, got {raw:?}"),
            });
        };

        let mut meta = Metadata::default();
        while let Some(peeked) = lines.peek() {
            if peeked.starts_with('\t') {
                lines.next();
                break;
            }
            if parse_header(peeked).is_some() {
                break; // Truncated group: recover by starting the next one.
            }
            meta.absorb(lines.next().unwrap_or_default());
        }

        if let Some(filename) = meta.filename.take() {
            if let Some(previous) = meta.previous.take() {
                out.previous.insert((header.oid, filename.clone()), previous);
            }
            filenames.insert(header.oid, filename);
        }
        if meta.has_commit_details() {
            out.commits.insert(header.oid, meta.into_commit());
        }

        out.lines.push(BlameLine {
            line: header.final_line,
            commit: header.oid,
            original_line: header.original_line,
            original_path: filenames
                .get(&header.oid)
                .cloned()
                .unwrap_or_else(|| fallback_path.to_path_buf()),
        });
    }

    out.lines.sort_by_key(|l| l.line);
    Ok(out)
}

struct Header {
    oid: Oid,
    original_line: u32,
    final_line: u32,
}

/// `<sha> <orig-line> <final-line> [<group-size>]`
fn parse_header(line: &str) -> Option<Header> {
    let mut parts = line.split(' ');
    let oid: Oid = parts.next()?.parse().ok()?;
    let original_line = parts.next()?.parse().ok()?;
    let final_line = parts.next()?.parse().ok()?;
    // A fourth field is the group size; anything beyond that is not a header.
    match parts.next() {
        None => {}
        Some(size) if size.parse::<u32>().is_ok() && parts.next().is_none() => {}
        Some(_) => return None,
    }
    Some(Header { oid, original_line, final_line })
}

#[derive(Default)]
struct Metadata {
    author: Option<String>,
    author_mail: Option<String>,
    author_time: Option<i64>,
    author_tz: Option<i32>,
    committer: Option<String>,
    committer_mail: Option<String>,
    committer_time: Option<i64>,
    committer_tz: Option<i32>,
    summary: Option<String>,
    boundary: bool,
    filename: Option<PathBuf>,
    previous: Option<Version>,
}

impl Metadata {
    fn absorb(&mut self, line: &str) {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        match key {
            "author" => self.author = Some(value.to_owned()),
            "author-mail" => self.author_mail = Some(strip_angles(value)),
            "author-time" => self.author_time = value.parse().ok(),
            "author-tz" => self.author_tz = parse_tz(value),
            "committer" => self.committer = Some(value.to_owned()),
            "committer-mail" => self.committer_mail = Some(strip_angles(value)),
            "committer-time" => self.committer_time = value.parse().ok(),
            "committer-tz" => self.committer_tz = parse_tz(value),
            "summary" => self.summary = Some(value.to_owned()),
            "boundary" => self.boundary = true,
            "filename" => self.filename = Some(unquote(value)),
            "previous" => {
                self.previous = value
                    .split_once(' ')
                    .and_then(|(oid, path)| Some((oid.parse().ok()?, unquote(path))));
            }
            // Anything git adds in the future is not needed here.
            _ => {}
        }
    }

    /// Whether this block carried a full commit description rather than being a bare repeat.
    fn has_commit_details(&self) -> bool {
        self.author.is_some() || self.summary.is_some()
    }

    fn into_commit(self) -> PorcelainCommit {
        PorcelainCommit {
            author: Signature {
                name: self.author.unwrap_or_else(|| "unknown".to_owned()),
                email: self.author_mail.unwrap_or_default(),
                timestamp: self.author_time.unwrap_or_default(),
                utc_offset_secs: self.author_tz.unwrap_or_default(),
            },
            committer: Signature {
                name: self.committer.unwrap_or_else(|| "unknown".to_owned()),
                email: self.committer_mail.unwrap_or_default(),
                timestamp: self.committer_time.unwrap_or_default(),
                utc_offset_secs: self.committer_tz.unwrap_or_default(),
            },
            summary: self.summary.unwrap_or_default(),
            boundary: self.boundary,
        }
    }
}

/// Undoes the quoting git applies to paths with special characters in them.
fn unquote(value: &str) -> PathBuf {
    let Some(quoted) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return PathBuf::from(value);
    };
    let mut bytes = Vec::with_capacity(quoted.len());
    let mut rest = quoted.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        let ([escaped, after @ ..], b'\\') = (tail, first) else {
            bytes.push(*first);
            continue;
        };
        rest = after;
        bytes.push(match escaped {
            b'a' => 0x07,
            b'b' => 0x08,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'r' => b'\r',
            b'0'..=b'3' if after.len() >= 2 => {
                let digit = |b: u8| b.wrapping_sub(b'0') & 7;
                rest = &after[2..];
                (digit(*escaped) << 6) | (digit(after[0]) << 3) | digit(after[1])
            }
            other => *other,
        });
    }
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

fn strip_angles(value: &str) -> String {
    value.trim_start_matches('<').trim_end_matches('>').to_owned()
}

/// `+0200` / `-0500` into seconds east of UTC.
fn parse_tz(value: &str) -> Option<i32> {
    let bytes = value.as_bytes();
    if bytes.len() != 5 {
        return None;
    }
    let sign = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let hours: i32 = value.get(1..3)?.parse().ok()?;
    let minutes: i32 = value.get(3..5)?.parse().ok()?;
    Some(sign * (hours * 3600 + minutes * 60))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{parse, parse_tz, unquote};

    const SHA_A: &str = "d083d23c2718fae9bcbee7300e93463f0dc63944";
    const SHA_B: &str = "664b8e82bde920eda199f83e0b219fc384108b54";

    /// Captured verbatim from git 2.55.
    const SAMPLE: &str = "d083d23c2718fae9bcbee7300e93463f0dc63944 1 1 1\n\
        author Ana Ruiz\n\
        author-mail <ana@example.com>\n\
        author-time 1704067200\n\
        author-tz +0000\n\
        committer Ana Ruiz\n\
        committer-mail <ana@example.com>\n\
        committer-time 1704067200\n\
        committer-tz +0000\n\
        summary first commit\n\
        boundary\n\
        filename f.txt\n\
        \ta\n\
        664b8e82bde920eda199f83e0b219fc384108b54 2 2 1\n\
        author Luis Peña\n\
        author-mail <luis@example.com>\n\
        author-time 1717192800\n\
        author-tz +0200\n\
        committer Luis Peña\n\
        committer-mail <luis@example.com>\n\
        committer-time 1717192800\n\
        committer-tz +0200\n\
        summary second commit (#42)\n\
        previous d083d23c2718fae9bcbee7300e93463f0dc63944 f.txt\n\
        filename f.txt\n\
        \tB2\n\
        d083d23c2718fae9bcbee7300e93463f0dc63944 3 3 1\n\
        \tc\n\
        664b8e82bde920eda199f83e0b219fc384108b54 4 4 1\n\
        \td\n";

    #[test]
    fn quoted_paths_are_unquoted() {
        assert_eq!(unquote("plain name.rs"), Path::new("plain name.rs"));
        assert_eq!(unquote(r#""a\"b\\c\td\033e""#), Path::new("a\"b\\c\td\u{1b}e"));
    }

    #[test]
    fn parses_every_line_including_repeated_commits() {
        let parsed = parse(SAMPLE, Path::new("f.txt")).unwrap();
        assert_eq!(parsed.lines.len(), 4);
        assert_eq!(parsed.commits.len(), 2);

        let numbers: Vec<u32> = parsed.lines.iter().map(|l| l.line).collect();
        assert_eq!(numbers, vec![1, 2, 3, 4]);

        // Line 3 repeats commit A and carries no metadata of its own.
        assert_eq!(parsed.lines[2].commit.to_string(), SHA_A);
        assert_eq!(parsed.lines[2].original_path, Path::new("f.txt"));
        assert_eq!(parsed.lines[3].commit.to_string(), SHA_B);
    }

    #[test]
    fn keeps_authors_timezones_and_summaries() {
        let parsed = parse(SAMPLE, Path::new("f.txt")).unwrap();
        let a = &parsed.commits[&SHA_A.parse().unwrap()];
        assert_eq!(a.author.name, "Ana Ruiz");
        assert_eq!(a.author.email, "ana@example.com");
        assert_eq!(a.author.timestamp, 1_704_067_200);
        assert_eq!(a.summary, "first commit");
        assert!(a.boundary);

        let b = &parsed.commits[&SHA_B.parse().unwrap()];
        assert_eq!(b.author.name, "Luis Peña");
        assert_eq!(b.author.utc_offset_secs, 7200);
        assert_eq!(b.summary, "second commit (#42)");
        assert!(!b.boundary);
    }

    #[test]
    fn tracks_renames_through_the_filename_field() {
        let text = format!(
            "{SHA_A} 7 1 1\n\
             author Ana Ruiz\n\
             summary moved it\n\
             filename old/name.rs\n\
             \tcontent\n\
             {SHA_A} 8 2\n\
             \tmore\n"
        );
        let parsed = parse(&text, Path::new("new/name.rs")).unwrap();
        assert_eq!(parsed.lines[0].original_path, Path::new("old/name.rs"));
        assert_eq!(parsed.lines[0].original_line, 7);
        // The repeated header inherits the filename rather than falling back.
        assert_eq!(parsed.lines[1].original_path, Path::new("old/name.rs"));
        assert_eq!(parsed.lines[1].original_line, 8);
    }

    #[test]
    fn empty_output_is_not_an_error() {
        let parsed = parse("", Path::new("f.txt")).unwrap();
        assert!(parsed.lines.is_empty() && parsed.commits.is_empty());
    }

    #[test]
    fn rejects_output_that_is_not_blame_at_all() {
        assert!(parse("this is not porcelain\n", Path::new("f.txt")).is_err());
    }

    #[test]
    fn survives_a_group_truncated_before_its_content_line() {
        let text = format!("{SHA_A} 1 1 1\nauthor Ana\n{SHA_B} 2 2 1\nauthor Luis\n\tb\n");
        let parsed = parse(&text, Path::new("f.txt")).unwrap();
        assert_eq!(parsed.lines.len(), 2);
    }

    #[test]
    fn timezone_offsets() {
        assert_eq!(parse_tz("+0000"), Some(0));
        assert_eq!(parse_tz("+0200"), Some(7200));
        assert_eq!(parse_tz("-0530"), Some(-19800));
        assert_eq!(parse_tz("bogus"), None);
        assert_eq!(parse_tz("+02"), None);
    }

    #[test]
    fn a_content_line_is_never_mistaken_for_a_header() {
        // A source line that happens to look like "<sha> 1 1" must stay content: it arrives
        // prefixed with a tab, and the parser consumes it as such.
        let text = format!("{SHA_A} 1 1 1\nsummary x\nfilename f.txt\n\t{SHA_B} 1 1\n");
        let parsed = parse(&text, Path::new("f.txt")).unwrap();
        assert_eq!(parsed.lines.len(), 1);
    }
}
