//! Machine readable output.
//!
//! The serialised shape is [`why_core::Explanation`] verbatim, and it is a public contract: the
//! fields later phases will fill in (`pull_request`, `chain`) are already there and merely empty,
//! so a script written against v0.1 keeps working.

use std::io::{self, Write};

use why_core::Explanation;

/// Writes the explanation as pretty-printed JSON, with a trailing newline.
pub fn render(out: &mut impl Write, explanation: &Explanation) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *out, explanation)?;
    writeln!(out)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use why_core::{Explanation, SCHEMA_VERSION, Target};

    use super::render;

    #[test]
    fn emits_the_stable_schema_including_the_fields_later_phases_fill_in() {
        let explanation = Explanation {
            schema_version: SCHEMA_VERSION,
            repo_root: PathBuf::from("/repo"),
            target: Target::file("a.rs"),
            revision: "a".repeat(40).parse().unwrap(),
            entries: vec![],
            notes: vec![],
        };
        let mut out = Vec::new();
        render(&mut out, &explanation).unwrap();

        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value["schema_version"], 1);
        assert!(value.get("entries").is_some());
        assert!(value.get("notes").is_some());
        assert!(out.ends_with(b"\n"));
    }
}
