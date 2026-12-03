//! The lines a commit replaced, as printed by `git diff -U0`.

/// One run of replaced lines.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Hunk {
    /// Where the removed lines started.
    pub(super) old_start: u32,
    /// The removed lines.
    pub(super) old: Vec<String>,
    /// Where the added lines start.
    pub(super) new_start: u32,
    /// The added lines.
    pub(super) new: Vec<String>,
}

impl Hunk {
    /// Whether the hunk added this line.
    pub(super) fn added(&self, line: u32) -> bool {
        (self.new_start..self.new_start + count(&self.new)).contains(&line)
    }
}

/// Number of lines, in the type line numbers have.
pub(super) fn count(lines: &[String]) -> u32 {
    u32::try_from(lines.len()).unwrap_or(u32::MAX)
}

/// Parses a diff of a single file. Anything that is not a hunk is skipped.
pub(super) fn parse(text: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    // How many lines of the current hunk are still to come: a removed line may well look like
    // `--- a/file`, so only counting tells what is content.
    let (mut old_left, mut new_left) = (0, 0);
    // Not `lines()`, which would eat the carriage return of a Windows line ending.
    for line in text.split('\n') {
        match (line.as_bytes().first(), hunks.last_mut()) {
            (Some(b'-'), Some(hunk)) if old_left > 0 => {
                hunk.old.push(line[1..].to_owned());
                old_left -= 1;
            }
            (Some(b'+'), Some(hunk)) if new_left > 0 => {
                hunk.new.push(line[1..].to_owned());
                new_left -= 1;
            }
            _ => {
                if let Some(((old_start, old_len), (new_start, new_len))) = header(line) {
                    (old_left, new_left) = (old_len, new_len);
                    hunks.push(Hunk { old_start, new_start, ..Hunk::default() });
                }
            }
        }
    }
    hunks
}

/// `@@ -12,3 +14 @@ context`, as start and length on either side.
fn header(line: &str) -> Option<((u32, u32), (u32, u32))> {
    let (ranges, _) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |text: &str| match text.split_once(',') {
        Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
        None => Some((text.parse().ok()?, 1)),
    };
    Some((range(old)?, range(new)?))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn hunks_are_read_with_their_position() {
        let hunks = parse(
            "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1 @@ fn x\n-a\n-b\n+c\n\
             @@ -9,0 +9,2 @@\n+d\n+e\n\\ No newline at end of file\n",
        );
        assert_eq!(hunks.len(), 2);
        assert_eq!((hunks[0].old_start, hunks[0].new_start), (1, 1));
        assert_eq!((hunks[0].old.join(" "), hunks[0].new.join(" ")), ("a b".into(), "c".into()));
        assert_eq!(hunks[1].old, [""; 0]);
        assert!(hunks[1].added(9) && hunks[1].added(10) && !hunks[1].added(11));
    }

    #[test]
    fn content_that_looks_like_a_header_is_still_content() {
        let hunks = parse("--- a/f\n+++ b/f\n@@ -3 +3 @@\n--- a/x\n+++ b/x\n");
        assert_eq!(hunks.len(), 1);
        assert_eq!((&*hunks[0].old[0], &*hunks[0].new[0]), ("-- a/x", "++ b/x"));
    }

    #[test]
    fn carriage_returns_are_kept() {
        assert_eq!(parse("@@ -1 +1 @@\n-a\r\n+a\n")[0].old, ["a\r"]);
    }
}
