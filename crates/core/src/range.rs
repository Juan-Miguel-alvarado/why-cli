//! Line ranges.

use std::fmt;
use std::str::FromStr;

use crate::error::{Error, Result};

/// A range of lines, **1-indexed and inclusive on both ends**, matching `git blame -L`.
///
/// ```
/// # use why_core::LineRange;
/// let range: LineRange = "42-58".parse().unwrap();
/// assert_eq!(range.len(), 17);
/// assert!(range.contains(42) && range.contains(58));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LineRange {
    /// First line of the range.
    pub start: u32,
    /// Last line of the range, inclusive.
    pub end: u32,
}

impl LineRange {
    /// A range covering a single line.
    ///
    /// # Panics
    ///
    /// Panics if `line` is zero; lines are 1-indexed.
    pub fn single(line: u32) -> Self {
        assert!(line > 0, "line numbers are 1-indexed");
        Self { start: line, end: line }
    }

    /// Builds a range, rejecting zero-based or inverted input.
    pub fn new(start: u32, end: u32) -> Result<Self> {
        if start == 0 {
            return Err(Error::InvalidRange("line numbers start at 1".to_owned()));
        }
        if start > end {
            return Err(Error::InvalidRange(format!("{start} is past {end}")));
        }
        Ok(Self { start, end })
    }

    /// Number of lines covered.
    pub fn len(&self) -> u32 {
        self.end - self.start + 1
    }

    /// Always false: a `LineRange` covers at least one line by construction.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Whether `line` falls inside the range.
    pub fn contains(&self, line: u32) -> bool {
        (self.start..=self.end).contains(&line)
    }

    /// Whether the two ranges touch or overlap, i.e. can be merged into one.
    pub fn adjacent_or_overlapping(&self, other: &Self) -> bool {
        self.start <= other.end.saturating_add(1) && other.start <= self.end.saturating_add(1)
    }
}

impl FromStr for LineRange {
    type Err = Error;

    /// Accepts `42`, `42-58` and git's own `42,58`, so muscle memory from `git blame -L` works.
    fn from_str(s: &str) -> Result<Self> {
        let bad = |detail: &str| Error::InvalidRange(format!("{s}: {detail}"));
        match s.split_once(['-', ',']) {
            None => {
                let n = s.parse::<u32>().map_err(|_| bad("not a number"))?;
                Self::new(n, n)
            }
            Some((start, end)) => {
                let start = start.parse::<u32>().map_err(|_| bad("bad start"))?;
                let end = end.parse::<u32>().map_err(|_| bad("bad end"))?;
                Self::new(start, end)
            }
        }
    }
}

impl fmt::Display for LineRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.start == self.end {
            write!(f, "{}", self.start)
        } else {
            write!(f, "{}-{}", self.start, self.end)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LineRange;

    #[test]
    fn parses_single_and_span() {
        assert_eq!("42".parse::<LineRange>().unwrap(), LineRange::single(42));
        assert_eq!("42-58".parse::<LineRange>().unwrap(), LineRange::new(42, 58).unwrap());
    }

    #[test]
    fn accepts_gits_own_comma_syntax() {
        assert_eq!("42,58".parse::<LineRange>().unwrap(), LineRange::new(42, 58).unwrap());
    }

    #[test]
    fn rejects_zero_and_inverted() {
        assert!("0".parse::<LineRange>().is_err());
        assert!("0-5".parse::<LineRange>().is_err());
        assert!("58-42".parse::<LineRange>().is_err());
        assert!("x".parse::<LineRange>().is_err());
        assert!("1-".parse::<LineRange>().is_err());
    }

    #[test]
    fn displays_round_trip() {
        for s in ["1", "42", "42-58"] {
            assert_eq!(s.parse::<LineRange>().unwrap().to_string(), s);
        }
    }

    #[test]
    fn merging_predicate() {
        let a = LineRange::new(1, 5).unwrap();
        assert!(a.adjacent_or_overlapping(&LineRange::new(6, 9).unwrap()));
        assert!(a.adjacent_or_overlapping(&LineRange::new(3, 9).unwrap()));
        assert!(!a.adjacent_or_overlapping(&LineRange::new(7, 9).unwrap()));
    }
}
