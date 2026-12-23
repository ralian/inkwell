//! The start of an object ID.

use crate::hash::{HashAlgo, ObjectId};
use crate::hex_ll::hex_to_bytes;

/// The first hex digits of an object ID, such as `1a2b3`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OidPrefix {
    /// The digits, with zeros after them.
    first: ObjectId,
    len: usize,
}

impl OidPrefix {
    /// The empty prefix, which all IDs start with.
    ///
    /// * `algo`: the hash algorithm of the IDs.
    pub fn all(algo: HashAlgo) -> Self {
        let first = algo.null_oid();
        Self { first, len: 0 }
    }

    /// `parse_oid_prefix`: read hex digits in either case. `None` if there
    /// is anything else, or more than a whole ID.
    ///
    /// * `algo`: the hash algorithm of the IDs.
    /// * `digits`: the digits.
    pub fn parse(algo: HashAlgo, digits: &[u8]) -> Option<Self> {
        let mut padded = vec![b'0'; algo.hexsz()];
        padded.get_mut(..digits.len())?.copy_from_slice(digits);
        let mut first = algo.null_oid();
        hex_to_bytes(&mut first.hash[..algo.rawsz()], &padded)?;
        let len = digits.len();
        Some(Self { first, len })
    }

    /// The first digits of `oid`.
    ///
    /// * `oid`: the whole ID.
    /// * `len`: how many digits; at most all of them are used.
    pub fn of(oid: &ObjectId, len: usize) -> Self {
        let len = len.min(oid.as_bytes().len() * 2);
        let mut first = *oid;
        first.hash[len.div_ceil(2)..].fill(0);
        if len % 2 == 1 {
            first.hash[len / 2] &= 0xf0;
        }
        Self { first, len }
    }

    /// The number of digits.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are no digits.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The first ID that can match: the digits, followed by zeros.
    pub fn first(&self) -> &ObjectId {
        &self.first
    }

    /// Whether `oid` starts with these digits.
    ///
    /// * `oid`: the ID to compare.
    pub fn matches(&self, oid: &ObjectId) -> bool {
        self.first.algo == oid.algo && self.matches_raw(oid.as_bytes())
    }

    /// Like [`Self::matches`], for the raw bytes of an ID.
    pub(super) fn matches_raw(&self, raw: &[u8]) -> bool {
        let first = self.first.as_bytes();
        let whole = self.len / 2;
        raw[..whole] == first[..whole]
            && (self.len.is_multiple_of(2) || raw[whole] & 0xf0 == first[whole])
    }
}

/// How many hex digits two IDs have in common at the start.
pub(crate) fn common_digits(a: &ObjectId, b: &ObjectId) -> usize {
    let pairs = || a.as_bytes().iter().zip(b.as_bytes());
    let same = pairs().take_while(|(a, b)| a == b).count();
    let half = pairs().nth(same).is_some_and(|(a, b)| a >> 4 == b >> 4);
    same * 2 + usize::from(half)
}

#[cfg(test)]
mod tests {
    use super::{OidPrefix, common_digits};
    use crate::hash::HashAlgo;

    #[test]
    fn digits_are_compared_one_by_one() {
        let algo = HashAlgo::Sha1;
        let parse = |digits: &str| OidPrefix::parse(algo, digits.as_bytes());
        let oid = *parse("12ab").unwrap().first();
        for (digits, matches) in [
            ("", true),
            ("1", true),
            ("2", false),
            ("12A", true),
            ("12b", false),
            ("12ab0", true),
            ("12ab01", false),
        ] {
            let prefix = parse(digits).unwrap();
            assert_eq!(prefix.matches(&oid), matches, "{digits}");
            assert_eq!(OidPrefix::of(&oid, digits.len()) == prefix, matches);
        }
        assert_eq!(parse("12x"), None);
        assert_eq!(parse(&"1".repeat(41)), None);
        let other = *parse("12a").unwrap().first();
        assert_eq!(common_digits(&oid, &other), 3);
        assert_eq!(common_digits(&oid, &oid), 40);
    }
}
