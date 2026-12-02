//! Git object ids.

use std::fmt;
use std::str::FromStr;

use crate::error::{Error, Result};

/// A git object id.
///
/// Stored inline as raw bytes so that a blame of thousands of lines does not allocate once per
/// line. Both SHA-1 (20 byte) and SHA-256 (32 byte) repositories are supported, which is why the
/// length is carried alongside the buffer rather than being a constant.
///
/// ```
/// # use why_core::Oid;
/// let oid: Oid = "a3f8c21ecafe0000000000000000000000000000".parse().unwrap();
/// assert_eq!(oid.short(7), "a3f8c21");
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid {
    bytes: [u8; 32],
    len: u8,
}

impl Oid {
    /// The raw bytes of the object id.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    /// The first `n` hex characters, the way git abbreviates object ids.
    ///
    /// `n` is clamped to the full width of the id.
    pub fn short(&self, n: usize) -> String {
        let full = self.to_string();
        let n = n.min(full.len());
        full[..n].to_owned()
    }

    /// Parses a full hex object id.
    fn parse(hex: &str) -> Result<Self> {
        let invalid = || Error::InvalidOid(hex.to_owned());
        if !hex.len().is_multiple_of(2) || !(4..=64).contains(&hex.len()) {
            return Err(invalid());
        }
        let mut bytes = [0u8; 32];
        for (i, chunk) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let hi = (chunk[0] as char).to_digit(16).ok_or_else(invalid)?;
            let lo = (chunk[1] as char).to_digit(16).ok_or_else(invalid)?;
            bytes[i] = u8::try_from(hi * 16 + lo).map_err(|_| invalid())?;
        }
        Ok(Self { bytes, len: u8::try_from(hex.len() / 2).map_err(|_| invalid())? })
    }
}

impl FromStr for Oid {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.as_bytes() {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Oid({self})")
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Oid {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Oid {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = <std::borrow::Cow<'de, str> as serde::Deserialize>::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::Oid;

    const SHA1: &str = "a3f8c21ecafe000000000000000000000000beef";

    #[test]
    fn round_trips_sha1() {
        let oid: Oid = SHA1.parse().unwrap();
        assert_eq!(oid.to_string(), SHA1);
        assert_eq!(oid.as_bytes().len(), 20);
    }

    #[test]
    fn round_trips_sha256() {
        let hex = "b".repeat(64);
        let oid: Oid = hex.parse().unwrap();
        assert_eq!(oid.to_string(), hex);
        assert_eq!(oid.as_bytes().len(), 32);
    }

    #[test]
    fn short_is_clamped_not_panicking() {
        let oid: Oid = SHA1.parse().unwrap();
        assert_eq!(oid.short(7), "a3f8c21");
        assert_eq!(oid.short(999), SHA1);
    }

    #[test]
    fn rejects_garbage() {
        assert!("nothex".parse::<Oid>().is_err());
        assert!("abc".parse::<Oid>().is_err()); // odd length
        assert!("".parse::<Oid>().is_err());
        assert!("zz".repeat(20).parse::<Oid>().is_err());
    }

    #[test]
    fn sha1_and_sha256_of_same_prefix_differ() {
        let a: Oid = SHA1.parse().unwrap();
        let b: Oid = format!("{SHA1}{}", "0".repeat(24)).parse().unwrap();
        assert_ne!(a, b);
    }
}
