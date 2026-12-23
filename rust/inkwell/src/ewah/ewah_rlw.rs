//! Marker words ("running length words"), from `git/ewah/ewok_rlw.h`.
//!
//! An EWAH buffer is a sequence of groups. Each group starts with a marker
//! word, which describes:
//!
//! ```text
//! bit 0        the run bit: the value of every bit in the run
//! bits 1-32    the running length: how many all-0 or all-1 words come first
//! bits 33-63   the literal count: how many literal words follow the marker
//! ```
//!
//! A group stands for `running length` words of the run bit, then the
//! literal words stored after the marker, verbatim.

use super::Eword;

/// `RLW_RUNNING_BITS`: bits used by the running length.
pub const RLW_RUNNING_BITS: u32 = Eword::BITS / 2;
/// `RLW_LITERAL_BITS`: bits used by the literal count.
pub const RLW_LITERAL_BITS: u32 = Eword::BITS - 1 - RLW_RUNNING_BITS;
/// `RLW_LARGEST_RUNNING_COUNT`: the longest run one marker can hold, in words.
pub const RLW_LARGEST_RUNNING_COUNT: Eword = (1 << RLW_RUNNING_BITS) - 1;
/// `RLW_LARGEST_LITERAL_COUNT`: the most literal words one marker can hold.
pub const RLW_LARGEST_LITERAL_COUNT: Eword = (1 << RLW_LITERAL_BITS) - 1;

const RUNNING_LEN_MASK: Eword = RLW_LARGEST_RUNNING_COUNT << 1;
const RUNNING_LEN_PLUS_BIT: Eword = (1 << (RLW_RUNNING_BITS + 1)) - 1;

/// A marker word with run bit `run_bit`, a running length of `running_len`
/// words and no literal words.
///
/// # Arguments
///
/// * `run_bit`: the value of every bit in the run.
/// * `running_len`: the run's length in words; bits above
///   [`RLW_RUNNING_BITS`] are dropped, as in [`set_running_len`].
pub fn marker(run_bit: bool, running_len: Eword) -> Eword {
    let mut word = 0;
    set_run_bit(&mut word, run_bit);
    set_running_len(&mut word, running_len);
    word
}

/// The run bit of a marker word (`rlw_get_run_bit`).
///
/// # Arguments
///
/// * `word`: a marker word.
pub fn run_bit(word: Eword) -> bool {
    word & 1 != 0
}

/// Set the run bit of a marker word (`rlw_set_run_bit`).
///
/// # Arguments
///
/// * `word`: the marker word to change.
/// * `bit`: the new run bit.
pub fn set_run_bit(word: &mut Eword, bit: bool) {
    *word = *word & !1 | Eword::from(bit);
}

/// Flip the run bit of a marker word (`rlw_xor_run_bit`).
///
/// # Arguments
///
/// * `word`: the marker word to change.
pub fn xor_run_bit(word: &mut Eword) {
    *word ^= 1;
}

/// The running length of a marker word, in words (`rlw_get_running_len`).
///
/// # Arguments
///
/// * `word`: a marker word.
pub fn running_len(word: Eword) -> Eword {
    word >> 1 & RLW_LARGEST_RUNNING_COUNT
}

/// Set the running length of a marker word (`rlw_set_running_len`). Only
/// the low [`RLW_RUNNING_BITS`] bits of `len` are kept, as in git.
///
/// # Arguments
///
/// * `word`: the marker word to change.
/// * `len`: the new running length, in words.
pub fn set_running_len(word: &mut Eword, len: Eword) {
    *word = *word & !RUNNING_LEN_MASK | len << 1 & RUNNING_LEN_MASK;
}

/// The number of literal words that follow a marker word
/// (`rlw_get_literal_words`).
///
/// # Arguments
///
/// * `word`: a marker word.
pub fn literal_words(word: Eword) -> Eword {
    word >> (1 + RLW_RUNNING_BITS)
}

/// Set the literal count of a marker word (`rlw_set_literal_words`). Only
/// the low [`RLW_LITERAL_BITS`] bits of `count` are kept, as in git.
///
/// # Arguments
///
/// * `word`: the marker word to change.
/// * `count`: the new number of literal words.
pub fn set_literal_words(word: &mut Eword, count: Eword) {
    *word = *word & RUNNING_LEN_PLUS_BIT | count << (RLW_RUNNING_BITS + 1) & !RUNNING_LEN_PLUS_BIT;
}

/// The number of words a marker word's group stands for: its running length
/// plus its literal count (`rlw_size`).
///
/// # Arguments
///
/// * `word`: a marker word.
pub fn size(word: Eword) -> Eword {
    running_len(word) + literal_words(word)
}
