//! Lines of a reflog, from `refs.c` and `refs/files-backend.c`.

use super::parse_oid;
use crate::ctype::is_space;
use crate::hash::{HashAlgo, ObjectId};

/// What an update writes to the reflogs of the refs it changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefLog {
    /// Who makes the change and when, as in a commit:
    /// `Name <email> 1700000000 +0100`.
    pub committer: Vec<u8>,
    /// Why. White space, including line breaks, becomes single spaces.
    pub message: Vec<u8>,
    /// `REF_FORCE_CREATE_REFLOG`: start a reflog even if the store's
    /// settings would not.
    pub create: bool,
}

/// One change in a reflog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflogEntry {
    /// The value before, or the null ID if the ref was created.
    pub old: ObjectId,
    /// The value after, or the null ID if the ref was deleted.
    pub new: ObjectId,
    /// Who made the change: `Name <email>`.
    pub committer: Vec<u8>,
    /// When, in seconds since the epoch.
    pub time: u64,
    /// The time zone as git writes it: `-130` for `-0130`.
    pub time_zone: i32,
    /// Why, in one line. It may be empty.
    pub message: Vec<u8>,
}

impl RefLog {
    /// Whether `committer` has the form that [`ReflogEntry::parse`] reads.
    pub(super) fn check_committer(&self) -> Option<()> {
        let (_, _, _, rest) = parse_committer(&self.committer)?;
        let clean = !self.committer.iter().any(|byte| b"\n\0".contains(byte));
        (rest.is_empty() && clean).then_some(())
    }

    /// `log_ref_write_fd`: the line for one change.
    pub(super) fn line(&self, old: &ObjectId, new: &ObjectId) -> Vec<u8> {
        let mut line = format!("{old} {new} ").into_bytes();
        line.extend(&self.committer);
        // `copy_reflog_msg`.
        let words = self.message.split(|&byte| is_space(byte));
        let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
        if !words.is_empty() {
            line.push(b'\t');
            line.extend(words.join(&b' '));
        }
        line.push(b'\n');
        line
    }
}

impl ReflogEntry {
    /// `show_one_reflog_ent`: read a line, without its line break. `None` if
    /// it is damaged.
    pub(super) fn parse(algo: HashAlgo, line: &[u8]) -> Option<Self> {
        let (old, rest) = parse_oid(algo, line)?;
        let (new, rest) = parse_oid(algo, rest.strip_prefix(b" ")?)?;
        let (committer, time, time_zone, rest) = parse_committer(rest.strip_prefix(b" ")?)?;
        Some(Self {
            old,
            new,
            committer: committer.to_vec(),
            time,
            time_zone,
            message: rest.strip_prefix(b"\t").unwrap_or(rest).to_vec(),
        })
    }
}

/// Split `Name <email> time zone` and what follows. Git counts a time of 0
/// as damaged.
fn parse_committer(text: &[u8]) -> Option<(&[u8], u64, i32, &[u8])> {
    let end = text.iter().position(|&byte| byte == b'>')? + 1;
    let (committer, rest) = text.split_at(end);
    let rest = rest.strip_prefix(b" ")?;
    let (time, rest) = rest.split_at(rest.iter().position(|&byte| byte == b' ')?);
    let (zone, rest) = rest[1..].split_at_checked(5)?;
    let sign = match zone[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let time = number(time).filter(|&time| time != 0)?;
    let zone = i32::try_from(number(&zone[1..])?).ok()?;
    Some((committer, time, sign * zone, rest))
}

fn number(digits: &[u8]) -> Option<u64> {
    let valid = digits.iter().all(u8::is_ascii_digit);
    let digits = std::str::from_utf8(digits).ok()?;
    digits.parse().ok().filter(|_| valid)
}

#[cfg(test)]
mod tests {
    use super::{RefLog, ReflogEntry};
    use crate::hash::HashAlgo;

    fn log(committer: &str, message: &str) -> RefLog {
        RefLog {
            committer: committer.into(),
            message: message.into(),
            create: false,
        }
    }

    #[test]
    fn lines_round_trip() {
        let null = HashAlgo::Sha1.null_oid();
        let line = log("A B <a@b> 1700000000 -0130", " one\n\n two\t").line(&null, &null);
        let entry = ReflogEntry::parse(HashAlgo::Sha1, line.strip_suffix(b"\n").unwrap());
        let entry = entry.unwrap();
        assert_eq!(entry.committer, b"A B <a@b>");
        assert_eq!((entry.time, entry.time_zone), (1_700_000_000, -130));
        assert_eq!(entry.message, b"one two");
        let line = log("A <a@b> 1 +0000", "\n").line(&null, &null);
        assert!(line.ends_with(b"<a@b> 1 +0000\n"));
    }

    #[test]
    fn committers_are_checked() {
        let valid = |committer| log(committer, "").check_committer().is_some();
        assert!(valid("A <a@b> 1 +0000"));
        for committer in [
            "",
            "A <a@b>",
            "A <a@b> 0 +0000",
            "A <a@b> x +0000",
            "A <a@b> +1 +0000",
            "A <a@b> 1 0000",
            "A <a@b> 1 +00",
            "A <a@b> 1 +0000 ",
            "A\n <a@b> 1 +0000",
        ] {
            assert!(!valid(committer), "{committer:?}");
        }
    }
}
