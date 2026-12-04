//! What may change in a file without changing what it means.

use std::path::Path;

/// How much of a language's layout is free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Freedom {
    /// Nothing but line endings. Unknown languages, prose and data count as such.
    None,
    /// Space within a line, but not before it.
    Space,
    /// Space within and before a line.
    Indentation,
    /// All of that, and where lines break.
    Lines,
}

/// The little that has to be known about a language.
pub(super) struct Language {
    pub(super) freedom: Freedom,
    /// What opens and closes text that goes on over several lines.
    text: &'static [&'static str],
    /// Lines starting with this end where the line does.
    directive: Option<&'static str>,
    /// Whether slashes can enclose a regular expression.
    regex: bool,
}

impl Language {
    /// Recognises a language by the name of a file.
    pub(super) fn of(path: &Path) -> Self {
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        let language = |freedom, text, directive| Self { freedom, text, directive, regex: false };
        match extension {
            "rs" => language(Freedom::Lines, &["\""], None),
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" => {
                language(Freedom::Lines, &["R\""], Some("#"))
            }
            "java" => language(Freedom::Lines, &["\"\"\""], None),
            "cs" => language(Freedom::Lines, &["\"\"\"", "@\""], Some("#")),
            // A line break ends a statement in these.
            "go" => language(Freedom::Indentation, &["`"], None),
            "js" | "mjs" | "cjs" | "ts" => {
                Self { regex: true, ..language(Freedom::Indentation, &["`"], None) }
            }
            "kt" | "swift" | "scala" => language(Freedom::Indentation, &["\"\"\""], None),
            "py" => language(Freedom::Space, &["\"\"\"", "'''"], None),
            _ => language(Freedom::None, &[], None),
        }
    }

    /// Whether lines `first..=last` of a file, counted from one, may lie inside text that goes on
    /// over several lines. Counting marks is crude, and may say yes when the answer is no.
    pub(super) fn may_be_text(&self, file: &str, first: u32, last: u32) -> bool {
        let (first, last) = (first as usize, last as usize);
        self.text.iter().any(|mark| {
            let lines = file.lines().enumerate().map(|(index, line)| (index + 1, line));
            let (mut before, mut within) = (0, 0);
            for (number, line) in lines.take_while(|(number, _)| *number <= last) {
                let marks = count_marks(line, mark);
                if number < first {
                    before += marks;
                } else {
                    within += marks % 2;
                }
            }
            before % 2 == 1 || within > 0
        })
    }

    /// Whether a line is of the kind that ends where the line does.
    pub(super) fn is_directive(&self, line: &str) -> bool {
        self.directive.is_some_and(|start| line.trim_start().starts_with(start))
    }

    /// Whether some lines may hold a regular expression: a slash that is no comment.
    pub(super) fn has_regex(&self, lines: &[String]) -> bool {
        let plain = |l: &String| l.replace("//", "").replace("/*", "").replace("*/", "");
        self.regex && lines.iter().any(|l| plain(l).contains('/'))
    }
}

/// How often a mark appears in a line, leaving out escaped ones, the quote as a character, and
/// comments.
fn count_marks(line: &str, mark: &str) -> usize {
    let mut count = 0;
    let mut rest = line;
    while !rest.is_empty() {
        let step = if rest.starts_with("'\"'") {
            3
        } else if let Some(escaped) = rest.strip_prefix('\\') {
            1 + escaped.chars().next().map_or(0, char::len_utf8)
        } else if rest.starts_with(mark) {
            count += 1;
            mark.len()
        } else if mark == "\"" && count % 2 == 0 && rest.starts_with("//") {
            break;
        } else {
            rest.chars().next().map_or(1, char::len_utf8)
        };
        rest = &rest[step..];
    }
    count
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Freedom, Language};

    fn of(path: &str) -> Language {
        Language::of(Path::new(path))
    }

    #[test]
    fn only_known_languages_are_free() {
        for path in ["a.css", "a.sh", "a.md", "a.json", "a.yaml", "a.jsx", "Makefile", "a"] {
            assert_eq!(of(path).freedom, Freedom::None, "{path}");
        }
        assert_eq!(of("a.py").freedom, Freedom::Space);
        assert_eq!(of("a.js").freedom, Freedom::Indentation);
        assert_eq!(of("a.rs").freedom, Freedom::Lines);
    }

    #[test]
    fn text_over_several_lines_is_noticed() {
        let js = "let a = `\n  text\n`;\nlet b = 1;";
        assert!(of("a.js").may_be_text(js, 2, 2));
        assert!(!of("a.js").may_be_text(js, 4, 4));
        let rust = "let q = '\"';\nlet a = \"one \\\" two\";\nlet b = \"x\n  y\";";
        assert!(!of("a.rs").may_be_text(rust, 2, 2));
        assert!(of("a.rs").may_be_text(rust, 4, 4));
        assert!(of("a.rs").may_be_text("// say \"\nlet a = \"x\n  y\";", 3, 3));
    }

    #[test]
    fn directives_are_noticed() {
        assert!(of("a.c").is_directive("  #define A 1"));
        assert!(!of("a.rs").is_directive("#[test]"));
    }
}
