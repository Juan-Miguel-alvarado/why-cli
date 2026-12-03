//! Deciding whether a change kept the meaning of some lines.
//!
//! Every check errs towards "no": stopping too early gives a true answer that could have gone
//! further, while going too far blames a commit that did not write the code.

use std::path::Path;

use super::diff::Hunk;
use super::tokens::{Token, tokens};
use crate::history::{Confidence, Reason};

/// Why a hunk is thought to have kept the meaning of its lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Verdict {
    pub(super) reason: Reason,
    pub(super) confidence: Confidence,
}

/// A hunk that gave one name another.
pub(super) struct Rename<'a> {
    pub(super) from: &'a str,
    pub(super) to: &'a str,
}

/// Whether a hunk only changed how its lines are laid out.
pub(super) fn layout(hunk: &Hunk, path: &Path) -> Option<Verdict> {
    let (old, new) = (tokens(&hunk.old), tokens(&hunk.new));
    if old.is_empty() || new.is_empty() {
        return None;
    }
    let indentation_matters = indentation_matters(path);

    let same_lines = hunk.old.len() == hunk.new.len()
        && old.iter().map(|t| (t.text, t.line)).eq(new.iter().map(|t| (t.text, t.line)));
    if same_lines {
        if indentation_matters
            && !hunk.old.iter().map(|l| indent(l)).eq(hunk.new.iter().map(|l| indent(l)))
        {
            return None;
        }
        return Some(Verdict { reason: Reason::Whitespace, confidence: Confidence::Likely });
    }

    if !texts(&old).eq(texts(&new)) {
        return None;
    }
    // A comment ends with its line, so joining lines can pull code into it.
    let comments = hunk.old.iter().chain(&hunk.new).any(|l| l.contains("//") || l.contains('#'));
    let confidence =
        if comments || indentation_matters { Confidence::Uncertain } else { Confidence::Likely };
    Some(Verdict { reason: Reason::Formatting, confidence })
}

/// The single name a hunk replaced throughout, when that is all it did.
pub(super) fn rename(hunk: &Hunk) -> Option<Rename<'_>> {
    let (old, new) = (tokens(&hunk.old), tokens(&hunk.new));
    if old.len() != new.len() {
        return None;
    }
    let mut changed = old.iter().zip(&new).filter(|(a, b)| a.text != b.text).peekable();
    let (from, to) = *changed.peek()?;
    let consistent = changed.all(|(a, b)| a.text == from.text && b.text == to.text);
    let kept = old.iter().zip(&new).any(|(a, b)| a.text == from.text && b.text == from.text);
    (from.is_name() && to.is_name() && consistent && !kept)
        .then_some(Rename { from: from.text, to: to.text })
}

impl Rename<'_> {
    /// Whether the rest of the file agrees: the old name is gone and the new one is new.
    ///
    /// Calling another function instead looks just like a rename from within a hunk. This is what
    /// tells them apart, most of the time; hence a verdict that is never more than uncertain.
    pub(super) fn holds(&self, old_file: &str, new_file: &str) -> Option<Verdict> {
        let names = |file: &str, name: &str| {
            let lines: Vec<String> = file.lines().map(str::to_owned).collect();
            tokens(&lines).iter().any(|t| t.text == name)
        };
        (!names(new_file, self.from) && !names(old_file, self.to))
            .then_some(Verdict { reason: Reason::Renamed, confidence: Confidence::Uncertain })
    }
}

/// Where some added lines sat among the removed ones, as first and last index, found by following
/// their words. `None` when the lines have no words.
pub(super) fn origin(hunk: &Hunk, first: usize, last: usize) -> Option<(usize, usize)> {
    let (old, new) = (tokens(&hunk.old), tokens(&hunk.new));
    let within = |t: &Token| (first..=last).contains(&t.line);
    let (start, end) = (new.iter().position(within)?, new.iter().rposition(within)?);
    Some((old.get(start)?.line, old.get(end)?.line))
}

/// Where in the file a run of added lines was before, if it was removed elsewhere by the same
/// change. Gives the line number it started at.
pub(super) fn moved_from(hunks: &[Hunk], added: &[String]) -> Option<u32> {
    // Closing braces and blank lines are found everywhere.
    let substance: usize =
        added.iter().map(|l| l.chars().filter(|c| c.is_alphanumeric()).count()).sum();
    if substance < 20 {
        return None;
    }
    let mut places = hunks.iter().flat_map(|hunk| {
        hunk.old
            .windows(added.len())
            .enumerate()
            .filter(|(_, lines)| *lines == added)
            .map(|(at, _)| hunk.old_start + u32::try_from(at).unwrap_or(u32::MAX))
    });
    let place = places.next()?;
    // Two equally good places are no answer.
    places.next().is_none().then_some(place)
}

fn texts<'a>(tokens: &'a [Token<'a>]) -> impl Iterator<Item = &'a str> {
    tokens.iter().map(|t| t.text)
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// Whether the language of a file gives meaning to indentation. Unknown languages count as such.
fn indentation_matters(path: &Path) -> bool {
    const FREE_FORM: [&str; 24] = [
        "rs", "go", "c", "h", "cc", "cpp", "cxx", "hpp", "cs", "java", "kt", "js", "jsx", "mjs",
        "cjs", "ts", "tsx", "php", "swift", "scala", "css", "scss", "json", "dart",
    ];
    let extension = path.extension().and_then(|e| e.to_str()).map(str::to_lowercase);
    !extension.is_some_and(|e| FREE_FORM.contains(&e.as_str()))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Hunk, layout, moved_from, origin, rename};
    use crate::history::{Confidence, Reason};

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_owned).collect()
    }

    fn hunk(old: &str, new: &str) -> Hunk {
        Hunk { old_start: 1, old: lines(old), new_start: 1, new: lines(new) }
    }

    fn judged(old: &str, new: &str, path: &str) -> Option<(Reason, Confidence)> {
        layout(&hunk(old, new), Path::new(path)).map(|v| (v.reason, v.confidence))
    }

    #[test]
    fn layout_changes_are_recognised() {
        let likely = Confidence::Likely;
        assert_eq!(judged("  f(a,b);", "\tf(a, b);", "x.rs"), Some((Reason::Whitespace, likely)));
        assert_eq!(
            judged("f(a, b);", "f(\n  a,\n  b);", "x.rs"),
            Some((Reason::Formatting, likely))
        );
        assert_eq!(judged("a;\r", "a;", "x.rs"), Some((Reason::Whitespace, likely)));
    }

    #[test]
    fn changes_of_meaning_are_not_layout() {
        for (old, new) in [
            ("f(a, b);", "f(b, a);"),
            ("f(1);", "f(2);"),
            ("say(\"a b\");", "say(\"a  b\");"),
            ("f(a);", "f(a); g();"),
            ("", "f(a);"),
        ] {
            assert_eq!(judged(old, new, "x.rs"), None, "{old:?} {new:?}");
        }
    }

    #[test]
    fn indentation_is_not_layout_where_it_has_meaning() {
        assert_eq!(judged("  x = 1", "x = 1", "x.py"), None);
        assert_eq!(judged("  x = 1", "x = 1", "Makefile"), None);
        assert!(judged("x=1", "x = 1", "x.py").is_some());
    }

    #[test]
    fn joining_lines_is_uncertain_around_comments() {
        let verdict = judged("f(a, // why\nb);", "f(a, // why b);", "x.rs");
        assert_eq!(verdict, Some((Reason::Formatting, Confidence::Uncertain)));
    }

    #[test]
    fn a_rename_is_one_name_everywhere() {
        let renamed =
            |old, new| rename(&hunk(old, new)).map(|r| (r.from.to_owned(), r.to.to_owned()));
        assert_eq!(renamed("a = a + 1", "b = b + 1"), Some(("a".into(), "b".into())));
        assert_eq!(renamed("a = a + 1", "b = a + 1"), None, "not everywhere");
        assert_eq!(renamed("a = c", "b = d"), None, "two names");
        assert_eq!(renamed("a = 1", "a = 2"), None, "not a name");
        assert_eq!(renamed("a = 1", "a = 1"), None, "nothing changed");
    }

    #[test]
    fn a_rename_needs_the_rest_of_the_file_to_agree() {
        let hunk = hunk("open(x)", "close(x)");
        let rename = rename(&hunk).unwrap();
        assert!(rename.holds("open(x)", "close(x)").is_some());
        assert!(rename.holds("open(x)\nclose(y)", "close(x)\nclose(y)").is_none());
        assert!(rename.holds("open(x)\nopen(y)", "close(x)\nopen(y)").is_none());
    }

    #[test]
    fn lines_are_followed_by_their_words() {
        let hunk = hunk("f(a);\ng(b, c);", "f(\n  a);\ng(b,\n  c);");
        assert_eq!(origin(&hunk, 0, 1), Some((0, 0)));
        assert_eq!(origin(&hunk, 3, 3), Some((1, 1)));
        assert_eq!(origin(&hunk, 0, 3), Some((0, 1)));
    }

    #[test]
    fn moved_lines_are_found_once_or_not_at_all() {
        let long = "let something_long = compute_it_now();";
        let removed = hunk(&format!("x\n{long}"), "");
        let removed = Hunk { old_start: 10, ..removed };
        assert_eq!(moved_from(std::slice::from_ref(&removed), &lines(long)), Some(11));
        assert_eq!(moved_from(std::slice::from_ref(&removed), &lines("x")), None, "too little");
        let twice = [hunk(long, ""), removed];
        assert_eq!(moved_from(&twice, &lines(long)), None, "two places");
    }
}
