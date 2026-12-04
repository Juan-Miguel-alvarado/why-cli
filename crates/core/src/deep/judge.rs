//! Deciding whether a change kept the meaning of some lines.
//!
//! Every check errs towards "no": stopping too early gives a true answer that could have gone
//! further, while going too far blames a commit that did not write the code.

use super::diff::Hunk;
use super::language::{Freedom, Language};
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
pub(super) fn layout(hunk: &Hunk, language: &Language) -> Option<Verdict> {
    let verdict = |reason, confidence| Some(Verdict { reason, confidence });
    let same_count = hunk.old.len() == hunk.new.len();
    let pairs = || hunk.old.iter().zip(&hunk.new);

    if same_count && pairs().all(|(a, b)| a.trim_end_matches('\r') == b.trim_end_matches('\r')) {
        return verdict(Reason::Whitespace, Confidence::Likely);
    }
    let (old, new) = (tokens(&hunk.old), tokens(&hunk.new));
    if language.freedom == Freedom::None || old.is_empty() || new.is_empty() {
        return None;
    }
    if same_count && places(&old).eq(places(&new)) {
        let alike = if language.has_regex(&hunk.old) || language.has_regex(&hunk.new) {
            pairs().all(|(a, b)| a.trim() == b.trim())
        } else {
            language.freedom >= Freedom::Indentation || pairs().all(|(a, b)| indent(a) == indent(b))
        };
        return if alike { verdict(Reason::Whitespace, Confidence::Likely) } else { None };
    }
    // A line comment ends with its line, so moving a line break can switch code on or off.
    let lines = || hunk.old.iter().chain(&hunk.new);
    if language.freedom < Freedom::Lines
        || lines().any(|l| l.contains("//") || language.is_directive(l))
        || !texts(&old).eq(texts(&new))
    {
        return None;
    }
    verdict(Reason::Formatting, Confidence::Likely)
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
    /// Whether the file shows that the same thing got another name: it was declared under the old
    /// name, is declared under the new one, and neither file knows both.
    ///
    /// Calling another function, or turning `true` into `false`, looks just like a rename from
    /// within a hunk. Even so the verdict is never more than uncertain.
    pub(super) fn holds(&self, old_file: &str, new_file: &str) -> Option<Verdict> {
        let (old, new) = (lines(old_file), lines(new_file));
        let (old, new) = (tokens(&old), tokens(&new));
        let knows = |file: &[Token], name| file.iter().any(|t| t.text == name);
        let holds =
            !knows(&new, self.from) && !knows(&old, self.to) && self.same_declaration(&old, &new);
        holds.then_some(Verdict { reason: Reason::Renamed, confidence: Confidence::Uncertain })
    }

    /// Whether a line declares the old name in one file, and the same line with the new name does
    /// so in the other.
    fn same_declaration(&self, old: &[Token], new: &[Token]) -> bool {
        let line = |file: &[Token], name: &str| -> Option<Vec<String>> {
            let at = declaration(file, name)?;
            let words = file.iter().filter(|t| t.line == at);
            Some(words.map(|t| if t.text == name { "" } else { t.text }.to_owned()).collect())
        };
        let declared = line(old, self.from);
        declared.is_some() && declared == line(new, self.to)
    }
}

fn lines(file: &str) -> Vec<String> {
    file.lines().map(str::to_owned).collect()
}

/// The line on which a file says that something has this name.
fn declaration(file: &[Token], name: &str) -> Option<usize> {
    const INTRODUCTIONS: [&str; 20] = [
        "let",
        "mut",
        "const",
        "static",
        "var",
        "val",
        "fn",
        "func",
        "fun",
        "function",
        "def",
        "class",
        "struct",
        "enum",
        "trait",
        "interface",
        "type",
        "mod",
        "macro_rules",
        "union",
    ];
    file.windows(2)
        .find(|pair| INTRODUCTIONS.contains(&pair[0].text) && pair[1].text == name)
        .map(|pair| pair[1].line)
}

/// Where some added lines sat among the removed ones, as first and last index, found by following
/// their words. `None` when the lines have no words.
pub(super) fn origin(hunk: &Hunk, first: usize, last: usize) -> Option<(usize, usize)> {
    let (old, new) = (tokens(&hunk.old), tokens(&hunk.new));
    let within = |t: &Token| (first..=last).contains(&t.line);
    let (start, end) = (new.iter().position(within)?, new.iter().rposition(within)?);
    Some((old.get(start)?.line, old.get(end)?.line))
}

/// Where in the file a run of added lines was before, if the same change removed it in one place
/// and added it in one. Gives the line number it started at.
pub(super) fn moved_from(hunks: &[Hunk], added: &[String]) -> Option<u32> {
    // Closing braces and blank lines are found everywhere.
    let substance: usize =
        added.iter().map(|l| l.chars().filter(|c| c.is_alphanumeric()).count()).sum();
    if substance < 20 {
        return None;
    }
    let count = |lines: &[String]| lines.windows(added.len()).filter(|w| *w == added).count();
    if hunks.iter().map(|hunk| count(&hunk.new)).sum::<usize>() != 1 {
        return None;
    }
    let mut places = hunks.iter().flat_map(|hunk| {
        let windows = hunk.old.windows(added.len()).enumerate();
        windows
            .filter(|(_, lines)| *lines == added)
            .map(|(at, _)| hunk.old_start + u32::try_from(at).unwrap_or(u32::MAX))
    });
    let place = places.next()?;
    places.next().is_none().then_some(place)
}

fn places<'a>(tokens: &'a [Token<'a>]) -> impl Iterator<Item = (&'a str, usize)> {
    tokens.iter().map(|t| (t.text, t.line))
}

fn texts<'a>(tokens: &'a [Token<'a>]) -> impl Iterator<Item = &'a str> {
    tokens.iter().map(|t| t.text)
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Hunk, Language, layout, moved_from, origin, rename};
    use crate::history::{Confidence, Reason};

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_owned).collect()
    }

    fn hunk(old: &str, new: &str) -> Hunk {
        Hunk { old_start: 1, old: lines(old), new_start: 1, new: lines(new) }
    }

    fn judged(old: &str, new: &str, path: &str) -> Option<(Reason, Confidence)> {
        layout(&hunk(old, new), &Language::of(Path::new(path))).map(|v| (v.reason, v.confidence))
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
        assert_eq!(judged("x=1", "x = 1", "x.sh"), None);
        assert_eq!(judged(".card .title {", ".card.title {", "x.css"), None);
        assert!(judged("x=1\r", "x=1", "x.sh").is_some(), "line endings are never meaning");
    }

    #[test]
    fn line_breaks_are_not_layout_where_they_end_a_statement() {
        assert_eq!(judged("return\nx", "return x", "x.js"), None);
        assert_eq!(judged("#define A\nint b;", "#define A int b;", "x.c"), None);
    }

    #[test]
    fn line_breaks_matter_around_line_comments() {
        assert_eq!(judged("f(); // g();", "f(); //\ng();", "x.rs"), None);
        assert_eq!(judged("// one\nfoo();", "// one foo();", "x.c"), None);
    }

    #[test]
    fn space_in_a_regular_expression_is_meaning() {
        assert_eq!(judged("let r = /a b/;", "let r = /a  b/;", "x.js"), None);
        assert!(judged("let r = /a b/;", "  let r = /a b/;", "x.js").is_some());
        assert!(judged("f(a,b) // c", "f(a, b) // c", "x.js").is_some());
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
        let declared = |name| format!("fn {name}() {{}}\n{name}(x)");
        let (open, close) = (declared("open"), declared("close"));
        assert!(rename.holds(&open, &close).is_some());
        assert!(rename.holds("open(x)", "close(x)").is_none(), "not declared here");
        assert!(rename.holds(&format!("{open} close"), &close).is_none(), "both known");
        assert!(rename.holds(&open, &format!("{close} open")).is_none(), "both known");
        let other = "fn close() { other }\nclose(x)";
        assert!(rename.holds(&open, other).is_none(), "declared differently");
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
        let once = [removed, hunk("", long)];
        assert_eq!(moved_from(&once, &lines(long)), Some(11));
        assert_eq!(moved_from(&once, &lines("x")), None, "too little");
        let [removed, added] = once;
        let twice = [hunk(long, ""), removed, added];
        assert_eq!(moved_from(&twice, &lines(long)), None, "two places");
        let copied = [hunk(long, long), hunk("", long)];
        assert_eq!(moved_from(&copied, &lines(long)), None, "one of them is new");
    }
}
