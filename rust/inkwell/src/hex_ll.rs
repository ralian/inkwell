//! Low-level hexadecimal helpers from `git/hex-ll.c` and `git/hex-ll.h`.
//!
//! `hexval` is `char::from(c).to_digit(16)`; `plan/hex-ll.md` lists the
//! correspondence.

/// Convert two consecutive hexadecimal digits into a byte (`hex2chr`).
///
/// Returns `None` on error. If the first byte is not a hex digit, the second
/// is not read.
pub fn hex2chr(s: &[u8]) -> Option<u8> {
    let hi = char::from(*s.first()?).to_digit(16)?;
    let lo = char::from(*s.get(1)?).to_digit(16)?;
    Some(((hi << 4) | lo) as u8)
}

/// Read `binary.len()` pairs of hexadecimal digits from `hex` and write the
/// values to `binary` (`hex_to_bytes`).
///
/// Returns `None` if `hex` is shorter than `2 * binary.len()` or a pair is
/// not hex digits. On error, earlier bytes may already have been written.
pub fn hex_to_bytes(binary: &mut [u8], hex: &[u8]) -> Option<()> {
    if hex.len() < binary.len().saturating_mul(2) {
        return None;
    }
    for (i, out) in binary.iter_mut().enumerate() {
        match (
            char::from(hex[2 * i]).to_digit(16),
            char::from(hex[2 * i + 1]).to_digit(16),
        ) {
            (Some(hi), Some(lo)) => *out = ((hi << 4) | lo) as u8,
            _ => return None,
        }
    }
    Some(())
}
