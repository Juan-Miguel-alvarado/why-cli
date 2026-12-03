//! Splitting source code into words, without knowing the language.

/// A word of source code and the line, counted from zero, it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Token<'a> {
    pub(super) text: &'a str,
    pub(super) line: usize,
}

impl Token<'_> {
    /// Whether this could be the name of something.
    pub(super) fn is_name(&self) -> bool {
        self.text.starts_with(|c: char| c == '_' || c.is_alphabetic())
    }
}

/// Names, numbers, quoted text and runs of symbols, leaving out the space between them.
///
/// Quoted text and runs of symbols are kept whole, so that space which might matter, inside a
/// string or between two symbols, is never ignored.
pub(super) fn tokens(lines: &[String]) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    for (number, line) in lines.iter().enumerate() {
        let mut rest = line.trim_start();
        while let Some(first) = rest.chars().next() {
            let len = length(rest, first);
            out.push(Token { text: &rest[..len], line: number });
            rest = rest[len..].trim_start();
        }
    }
    out
}

fn length(text: &str, first: char) -> usize {
    let run = |part: fn(char) -> bool| text.find(|c| !part(c)).unwrap_or(text.len());
    if is_word(first) {
        run(is_word)
    } else if matches!(first, '"' | '\'' | '`') {
        closing(text, first).unwrap_or(1)
    } else if is_symbol(first) {
        run(is_symbol)
    } else {
        first.len_utf8()
    }
}

/// Where text that starts with a quote ends, if it does on the same line.
fn closing(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            _ if c == quote => return Some(at + c.len_utf8()),
            _ => {}
        }
    }
    None
}

fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn is_symbol(c: char) -> bool {
    "+-*/%=<>!&|^~?:.@#$\\".contains(c)
}

#[cfg(test)]
mod tests {
    use super::tokens;

    fn split(line: &str) -> Vec<String> {
        tokens(&[line.to_owned()]).iter().map(|t| t.text.to_owned()).collect()
    }

    #[test]
    fn space_between_words_does_not_count() {
        assert_eq!(split("let x=f( 1,y );"), split("let  x = f(1, y);"));
    }

    #[test]
    fn space_that_might_matter_does_count() {
        assert_ne!(split("\"a b\""), split("\"a  b\""), "inside a string");
        assert_ne!(split("a - -b"), split("a --b"), "between symbols");
        assert_ne!(split("int x"), split("intx"), "between words");
    }

    #[test]
    fn odd_text_does_not_break_it() {
        assert_eq!(split("'a \"\\\"\" ñ→é"), ["'", "a", "\"\\\"\"", "ñ", "→", "é"]);
        assert_eq!(split("   "), [""; 0]);
    }
}
