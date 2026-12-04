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
}

impl Language {
    /// Recognises a language by the name of a file.
    pub(super) fn of(path: &Path) -> Self {
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        let language = |freedom, text, directive| Self { freedom, text, directive };
        match extension {
            "rs" => language(Freedom::Lines, &["\""], None),
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" => {
                language(Freedom::Lines, &["R\""], Some("#"))
            }
            "java" => language(Freedom::Lines, &["\"\"\""], None),
            "cs" => language(Freedom::Lines, &["\"\"\"", "@\""], Some("#")),
            // A line break ends a statement in these.
            "go" | "js" | "mjs" | "cjs" | "ts" => language(Freedom::Indentation, &["`"], None),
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

    /// Whether some lines are of the kind that ends where the line does.
    pub(super) fn has_directive(&self, lines: &[String]) -> bool {
        self.directive.is_some_and(|start| lines.iter().any(|l| l.trim_start().starts_with(start)))
    }
}

/// How often a mark appears in a line, leaving out escaped ones and quoted quotes.
fn count_marks(line: &str, mark: &str) -> usize {
    line.replace("\\\\", "")
        .replace("\\\"", "")
        .replace("\\`", "")
        .replace("'\"'", "")
        .matches(mark)
        .count()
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
    }

    #[test]
    fn directives_are_noticed() {
        assert!(of("a.c").has_directive(&["  #define A 1".to_owned()]));
        assert!(!of("a.rs").has_directive(&["#[test]".to_owned()]));
    }
}
